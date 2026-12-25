//! MSi2500 "mini SDR" device plugin. Protocol in `msi`; this file adapts it to the `Device` port.
#![cfg_attr(target_arch = "wasm32", allow(unused))]

pub mod msi;

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// §1.1 ids that share the protocol (RSP1A/RSP2 excluded).
pub const IDS: &[(u16, u16)] = &[(0x1df7, 0x2500), (0x2040, 0xd300), (0x07ca, 0x8591), (0x04bb, 0x0537), (0x0511, 0x0037)];

/// Bulk mode is only known to be gap-free up to ~10 MS/s (spec open question 3). Only rates whose
/// sample clock is a whole or half multiple of the 48 MHz reference: at 1.536 and 2.048 MS/s the
/// fractional synthesiser puts a spur pair in the spectrum (±576 kHz at 2.048 MS/s, on every frequency).
pub const SAMPLE_RATES: [f64; 6] = [2e6, 3e6, 4e6, 5e6, 6e6, 8e6];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Tuner gain 0–102 dB (LNA + mixer + baseband).
    pub gain_db: Option<f32>,
    pub bias_tee: bool,
    /// Read-only.
    pub gains_db: Vec<f32>,
    pub has_auto_gain: bool,
    pub tuner: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { gain_db: Some(43.0), bias_tee: false, gains_db: (0..=102).map(|g| g as f32).collect(), has_auto_gain: false, tuner: "MSi001".into() }
    }
}

pub fn register(reg: &mut Registry) {
    reg.add_device(MsiPlugin);
}

pub struct MsiPlugin;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_usb::block_on;

    /// §1.3: 16 KiB bulk transfers (16 blocks), alternate setting 3; 32 in flight as libmirisdr
    /// does, so a busy moment on the reading side does not leave the bridge without buffers.
    const TRANSFERS: usize = 32;
    const TRANSFER_LEN: usize = 16 * 1024;

    pub fn list() -> Vec<(DeviceInfo, nusb::DeviceInfo)> {
        sdr_usb::list(IDS).into_iter().map(|d| (DeviceInfo { driver: "msi2500".into(), id: sdr_usb::device_id(&d), label: "Mini SDR (MSi2500)".into() }, d)).collect()
    }

    pub struct MsiDevice {
        pub info: DeviceInfo,
        pub dev: msi::Msi<sdr_usb::Usb>,
        /// `None` only while the pipe is rebuilt.
        pub bulk: Option<sdr_usb::BulkIn>,
        pub streaming: bool,
        /// Raw bytes not yet forming a whole block, then decoded samples not yet handed out.
        pub raw: Vec<u8>,
        pub samples: Vec<Complex32>,
        pub pos: usize,
        pub expected: Option<u32>,
        pub dropped: u64,
        pub settings: Settings,
        /// Stream restarts in a row after the device went quiet or stalled.
        pub restarts: u32,
        /// Pipe rebuilds in a row when restarting the stream was not enough.
        pub reopens: u32,
    }

    pub fn open(info: &DeviceInfo) -> Result<MsiDevice> {
        let (info, di) = list().into_iter().find(|(i, _)| i.id == info.id || info.id.is_empty()).ok_or_else(|| Error::NotFound("Mini SDR not connected".into()))?;
        // §6 step 2: without a reset the bridge sometimes ignores us after a previous session.
        let di = sdr_usb::reset(&di, IDS).map_err(Error::Device)?;
        let usb = sdr_usb::open(&di).map_err(Error::Device)?;
        usb.set_alt_setting(3).map_err(Error::Device)?;
        let bulk = usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN).map_err(Error::Device)?;
        let dev = block_on(msi::Msi::open(usb)).map_err(Error::Device)?;
        Ok(MsiDevice { info, dev, bulk: Some(bulk), streaming: false, raw: Vec::new(), samples: Vec::new(), pos: 0, expected: None, dropped: 0, settings: Settings::default(), restarts: 0, reopens: 0 })
    }

    impl MsiDevice {
        fn stop_stream(&mut self) {
            if self.streaming {
                self.bulk.as_mut().map(sdr_usb::BulkIn::stop);
                std::thread::sleep(std::time::Duration::from_millis(20));
                let _ = block_on(self.dev.stop());
                self.streaming = false;
                self.raw.clear();
                self.expected = None;
            }
        }

        /// Decode the next transfer into `samples`.
        pub fn refill(&mut self) -> Result<()> {
            if !self.streaming {
                self.bulk.as_mut().ok_or_else(|| Error::Device("the radio's data pipe is gone".into()))?.submit_all();
                block_on(self.dev.start()).map_err(Error::Device)?;
                self.streaming = true;
            }
            let Some(bulk) = self.bulk.as_mut() else { return Err(Error::Device("the radio's data pipe is gone".into())) };
            let chunk = match bulk.next_chunk() {
                Ok(c) => c,
                // The bridge sometimes goes quiet (after a rate change, a busy USB bus or a macOS
                // hiccup): stop and start the stream again before giving up on the radio.
                Err(_) if self.restarts < 2 => {
                    self.restarts += 1;
                    self.stop_stream();
                    return self.refill();
                }
                // After an overrun macOS can refuse to clear the endpoint: selecting the alternate
                // setting again makes it build the pipe anew.
                Err(_) if self.reopens < 3 => {
                    self.reopens += 1;
                    self.restarts = 0;
                    self.rebuild_pipe()?;
                    return self.refill();
                }
                Err(e) => return Err(Error::Device(e)),
            };
            self.raw.extend_from_slice(chunk);
            (self.restarts, self.reopens) = (0, 0);
            self.samples.clear();
            self.pos = 0;
            let whole = self.raw.len() / msi::BLOCK * msi::BLOCK;
            let fmt = self.dev.format;
            for block in self.raw[..whole].as_chunks::<{ msi::BLOCK }>().0 {
                let counter = msi::decode_block(fmt, block, &mut self.samples);
                if let Some(e) = self.expected {
                    self.dropped += counter.wrapping_sub(e) as u64;
                }
                self.expected = Some(counter.wrapping_add(fmt.pairs()));
            }
            self.raw.drain(..whole);
            Ok(())
        }
    }

    impl MsiDevice {
        /// Rebuild the bulk pipe on the interface we already hold (chip settings stay).
        fn rebuild_pipe(&mut self) -> Result<()> {
            self.bulk = None;
            (self.streaming, self.expected) = (false, None);
            self.raw.clear();
            let _ = block_on(self.dev.stop());
            let usb = self.dev.usb();
            let _ = usb.set_alt_setting(0);
            usb.set_alt_setting(3).map_err(Error::Device)?;
            self.bulk = Some(usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN).map_err(Error::Device)?);
            Ok(())
        }
    }

    impl Drop for MsiDevice {
        fn drop(&mut self) {
            self.stop_stream();
            let _ = block_on(self.dev.close());
        }
    }

    impl Device for MsiDevice {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        /// One transfer: 1024-byte blocks of at most 504 samples each.
        fn stale_after_retune(&self) -> usize {
            TRANSFER_LEN / 1024 * 504
        }
        fn sample_rate(&self) -> f64 {
            self.dev.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.stop_stream();
            block_on(self.dev.set_sample_rate(hz)).map_err(Error::InvalidArgument)
        }
        fn frequency(&self) -> f64 {
            self.dev.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            block_on(self.dev.set_frequency(hz)).map_err(Error::InvalidArgument)
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            let mut n = 0;
            while n < buf.len() {
                if self.pos >= self.samples.len() {
                    self.refill()?;
                    continue;
                }
                let take = (self.samples.len() - self.pos).min(buf.len() - n);
                buf[n..n + take].copy_from_slice(&self.samples[self.pos..self.pos + take]);
                n += take;
                self.pos += take;
            }
            Ok(n)
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            vec![msi::RANGE]
        }
        fn sample_rates(&self) -> Vec<f64> {
            SAMPLE_RATES.to_vec()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            let g = new.gain_db.ok_or_else(|| Error::InvalidArgument("this device has no automatic gain; choose a gain".into()))?;
            if !(0.0..=102.0).contains(&g) {
                return Err(Error::InvalidArgument("gain is 0–102 dB".into()));
            }
            self.dev.bias_tee = new.bias_tee;
            block_on(async {
                if new.bias_tee != self.settings.bias_tee {
                    self.dev.set_frequency(self.dev.freq).await?;
                }
                self.dev.set_gain(g.round() as u32).await
            })
            .map_err(Error::Device)?;
            self.settings.gain_db = Some(g.round());
            self.settings.bias_tee = new.bias_tee;
            Ok(())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DevicePlugin for MsiPlugin {
    fn id(&self) -> &'static str {
        "msi2500"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        native::list().into_iter().map(|(i, _)| i).collect()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(native::open(info)?))
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::connect;

/// Browser: "Connect a USB radio…" runs `connect`, which opens and sets up the Mini SDR over WebUSB
/// and leaves a task owning the driver. The plugin then hands out that device once.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use sdr_usb::{Link, UsbDevice};
    use std::sync::Mutex;

    const TRANSFERS: usize = 16;
    const TRANSFER_LEN: usize = 16 * 1024;
    /// Bytes kept while the app falls behind: about 0.5 s at 2 MS/s (1024-byte blocks of 252 pairs).
    const BUFFER: usize = 4 << 20;

    pub enum Cmd {
        Start,
        Freq(f64),
        Rate(f64),
        Gain(u32, bool),
    }

    pub struct WebMsi {
        info: DeviceInfo,
        link: Link<Cmd>,
        rate: f64,
        freq: f64,
        format: msi::Format,
        settings: Settings,
        started: bool,
        /// Reads in a row that found no bytes.
        empty: u32,
        bytes: Vec<u8>,
        samples: Vec<Complex32>,
        pos: usize,
    }

    /// Connected and set up, not opened yet.
    static READY: Mutex<Vec<WebMsi>> = Mutex::new(Vec::new());

    pub fn ready() -> Vec<DeviceInfo> {
        READY.lock().unwrap().iter().map(|d| d.info.clone()).collect()
    }

    pub fn take(id: &str) -> Result<WebMsi> {
        let mut ready = READY.lock().unwrap();
        let i = ready.iter().position(|d| d.info.id == id).ok_or_else(|| Error::NotFound("Mini SDR not connected: use “Connect a USB radio…” again".into()))?;
        Ok(ready.remove(i))
    }

    /// Opens a Mini SDR picked with `sdr_usb::request` and runs the same start-up as native.
    pub async fn connect(dev: UsbDevice) -> std::result::Result<DeviceInfo, String> {
        let id = sdr_usb::device_id(&dev);
        if dev.opened() {
            return match ready().into_iter().find(|i| i.id == id) {
                Some(info) => Ok(info),
                None => Err("This radio is already open in another source.".into()),
            };
        }
        let r = setup(&dev, id).await;
        if r.is_err() {
            sdr_usb::close(&dev).await;
        }
        r
    }

    async fn setup(dev: &UsbDevice, id: String) -> std::result::Result<DeviceInfo, String> {
        // §6 step 2: without a reset the bridge ignores us after an earlier session (it sent nothing).
        sdr_usb::reset(dev).await?;
        let usb = sdr_usb::open(dev).await?;
        usb.set_alt_setting(3).await?;
        let bulk = usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN)?;
        let mut m = msi::Msi::open(usb).await?;
        // The browser loses half of the 8 MB/s that 14-bit samples need at 2 MS/s; 8-bit ones are 4 MB/s.
        m.eight_bit = true;
        m.set_sample_rate(m.rate).await?;
        let info = DeviceInfo { driver: "msi2500".into(), id, label: "Mini SDR (MSi2500)".into() };
        let link = Link::with_unit(BUFFER, msi::BLOCK);
        let (rate, freq, format) = (m.rate, m.freq, m.format);
        sdr_usb::spawn(run(dev.clone(), m, bulk, link.clone()));
        let w = WebMsi { info: info.clone(), link, rate, freq, format, settings: Settings::default(), started: false, empty: 0, bytes: Vec::new(), samples: Vec::new(), pos: 0 };
        READY.lock().unwrap().push(w);
        Ok(info)
    }

    /// Owns the driver: applies commands in order until the device is dropped, then powers down.
    async fn run(dev: UsbDevice, mut m: msi::Msi<sdr_usb::Usb>, bulk: sdr_usb::BulkIn, link: Link<Cmd>) {
        let mut bulk = Some(bulk);
        while let Some(cmd) = link.recv().await {
            let r = match cmd {
                Cmd::Start => {
                    if let Some(b) = bulk.take() {
                        b.start(link.clone());
                    }
                    m.start().await
                }
                Cmd::Freq(hz) => m.set_frequency(hz).await,
                // §4.4: the stream stops for the change; reads already in flight wait meanwhile.
                // Before Start (a saved rate applied at open) it must not start: no reads are queued yet.
                Cmd::Rate(hz) => async {
                    let streaming = bulk.is_none();
                    if streaming {
                        m.stop().await?;
                    }
                    m.set_sample_rate(hz).await?;
                    if streaming { m.start().await } else { Ok(()) }
                }
                .await,
                Cmd::Gain(g, bias_tee) => async {
                    if bias_tee != m.bias_tee {
                        m.bias_tee = bias_tee;
                        m.set_frequency(m.freq).await?;
                    }
                    m.set_gain(g).await
                }
                .await,
            };
            if let Err(e) = r {
                link.fail(e);
            }
        }
        let _ = m.stop().await;
        let _ = m.close().await;
        sdr_usb::close(&dev).await;
    }

    impl Drop for WebMsi {
        fn drop(&mut self) {
            self.link.close();
        }
    }

    // shortcut: after a rate change, blocks already buffered in the old sample format decode
    // wrongly for a moment (about one transfer); drop them by counter if it shows.
    impl Device for WebMsi {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            if !(1.3e6..=10e6).contains(&hz) {
                return Err(Error::InvalidArgument(format!("{:.3} MS/s is outside 1.3–10 MS/s", hz / 1e6)));
            }
            let format = msi::Format::S8;
            let rate = msi::rate_regs(hz, format).2;
            if rate == self.rate {
                return Ok(());
            }
            (self.format, self.rate) = (format, rate);
            (self.samples, self.pos) = (Vec::new(), 0);
            self.link.send(Cmd::Rate(hz));
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            self.freq = hz;
            self.link.send(Cmd::Freq(hz));
            Ok(())
        }
        /// What has arrived so far (possibly nothing): the browser cannot wait.
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            if let Some(e) = self.link.take_error() {
                return Err(Error::Device(e));
            }
            if self.link.is_closed() {
                return Err(Error::Device("the Mini SDR was disconnected: connect it again".into()));
            }
            if !self.started {
                self.started = true;
                self.link.send(Cmd::Start);
            }
            if self.pos >= self.samples.len() {
                // Whole 1024-byte blocks only (the link keeps them aligned), about as many as asked for.
                let blocks = buf.len().div_ceil(self.format.pairs() as usize).max(1);
                self.link.take(blocks * msi::BLOCK, &mut self.bytes);
                self.empty = if self.bytes.is_empty() { self.empty + 1 } else { 0 };
                // About 5 s of empty reads (the page reads every 5 ms): say what the USB side saw.
                if self.empty == 1000 {
                    let s = self.link.stats();
                    return Err(Error::Device(format!(
                        "the Mini SDR stopped sending samples ({} USB reads came back, {} bytes). Unplug it, plug it in again and connect it again",
                        s.transfers, s.bytes
                    )));
                }
                (self.samples, self.pos) = (Vec::new(), 0);
                for block in self.bytes.as_chunks::<{ msi::BLOCK }>().0 {
                    msi::decode_block(self.format, block, &mut self.samples);
                }
            }
            let n = (self.samples.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.samples[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            vec![msi::RANGE]
        }
        fn sample_rates(&self) -> Vec<f64> {
            SAMPLE_RATES.to_vec()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            let g = new.gain_db.ok_or_else(|| Error::InvalidArgument("this device has no automatic gain; choose a gain".into()))?;
            if !(0.0..=102.0).contains(&g) {
                return Err(Error::InvalidArgument("gain is 0–102 dB".into()));
            }
            self.link.send(Cmd::Gain(g.round() as u32, new.bias_tee));
            self.settings.gain_db = Some(g.round());
            self.settings.bias_tee = new.bias_tee;
            Ok(())
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl DevicePlugin for MsiPlugin {
    fn id(&self) -> &'static str {
        "msi2500"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        web::ready()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(web::take(&info.id)?))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    /// `cargo test --release -p sdr-dev-msi2500 -- --ignored --nocapture` with the dongle plugged in.
    #[test]
    #[ignore]
    fn live_dongle_streams() {
        use sdr_core::Complex32;
        use sdr_plugin_api::DevicePlugin;
        let p = super::MsiPlugin;
        let list = p.enumerate();
        println!("found: {list:?}");
        let mut dev = p.open(list.first().expect("plug in the mini SDR")).unwrap();
        dev.set_frequency(100e6).unwrap();
        let rate = dev.sample_rate();
        let mut buf = vec![Complex32::default(); (rate / 10.0) as usize];
        let t = std::time::Instant::now();
        let (mut total, mut power, mut peak) = (0, 0.0f32, 0.0f32);
        while t.elapsed().as_secs_f64() < 3.0 {
            total += dev.read(&mut buf).unwrap();
            power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
            peak = buf.iter().map(|s| s.re.abs().max(s.im.abs())).fold(0.0, f32::max);
        }
        let achieved = total as f64 / t.elapsed().as_secs_f64();
        println!("rate {rate:.0} S/s, received {achieved:.0} S/s, mean power {power:.5}, peak {peak:.3}");
        assert!(achieved > rate * 0.95, "dropped samples");
        assert!(power > 1e-7, "all zeros?");
    }
}
