//! MSi2500 "mini SDR" device plugin. Protocol in `msi`; this file adapts it to the `Device` port.
#![cfg_attr(target_arch = "wasm32", allow(unused))]

pub mod msi;

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// §1.1 ids that share the protocol (RSP1A/RSP2 excluded).
pub const IDS: &[(u16, u16)] = &[(0x1df7, 0x2500), (0x2040, 0xd300), (0x07ca, 0x8591), (0x04bb, 0x0537), (0x0511, 0x0037)];

/// Bulk mode is only known to be gap-free up to ~10 MS/s (spec open question 3).
pub const SAMPLE_RATES: [f64; 8] = [1.536e6, 2e6, 2.048e6, 3e6, 4e6, 5e6, 6e6, 8e6];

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
impl DevicePlugin for MsiPlugin {
    fn id(&self) -> &'static str {
        "msi2500"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device("The mini SDR in the browser is not supported yet".into()))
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
