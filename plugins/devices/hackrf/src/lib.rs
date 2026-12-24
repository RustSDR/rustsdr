//! HackRF device plugin. Protocol in `hackrf`; this file adapts it to the `Device` port:
//! blocking over nusb natively, and in the browser through a task that owns the driver (`web`).
//! Transmit (desktop only) is in `tx`.

pub mod hackrf;
#[cfg(not(target_arch = "wasm32"))]
pub mod tx;

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// libhackrf USB IDs: Jawbreaker, HackRF One, rad1o.
pub const IDS: &[(u16, u16)] = &[(0x1d50, 0x604b), (0x1d50, 0x6089), (0x1d50, 0xcc15)];

pub const SAMPLE_RATES: [f64; 8] = [2e6, 4e6, 5e6, 8e6, 10e6, 12.5e6, 16e6, 20e6];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// RF LNA gain, 0–40 dB in 8 dB steps.
    pub lna_db: u32,
    /// Baseband gain, 0–62 dB in 2 dB steps.
    pub vga_db: u32,
    /// +14 dB RF amplifier.
    pub amp: bool,
    /// 3.3 V on the antenna port.
    pub bias_tee: bool,
    /// Baseband (anti-alias) filter, Hz; `None` = 75 % of the sample rate.
    pub bandwidth_hz: Option<f64>,
    /// Read-only: board and firmware.
    pub tuner: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { lna_db: 16, vga_db: 20, amp: false, bias_tee: false, bandwidth_hz: None, tuner: String::new() }
    }
}

/// 262 144-byte transfers as in libhackrf. On the desktop 64 stay queued (16 MB ≈ 0.8 s at
/// 10 MS/s), so a decoder that is busy for a few hundred ms loses no samples (8, ≈ 100 ms, lost
/// 44 % to the DVB-T search); the browser keeps 8.
const TRANSFERS: usize = if cfg!(target_arch = "wasm32") { 8 } else { 64 };
const TRANSFER_LEN: usize = 262_144;

fn label(product: Option<&str>, serial: Option<&str>) -> String {
    let name = product.unwrap_or("HackRF").to_string();
    match serial {
        // Serials are 32 hex digits; the tail is what users recognise.
        Some(s) if s.len() > 8 => format!("{name} · SN …{}", &s[s.len() - 8..]),
        _ => name,
    }
}

/// After `HackRf::open`: 4 MS/s, 100 MHz, default gains, amplifier off. Returns the settings to show.
async fn start<U: sdr_usb::Control>(dev: &mut hackrf::HackRf<U>) -> hackrf::Result<Settings> {
    let settings = Settings { tuner: format!("{} · firmware {}", hackrf::board_name(dev.board), dev.version), ..Default::default() };
    dev.set_sample_rate(4e6).await?;
    dev.set_frequency(100e6).await?;
    dev.set_lna_gain(settings.lna_db).await?;
    dev.set_vga_gain(settings.vga_db).await?;
    dev.set_amp(false).await?;
    Ok(settings)
}

fn check(new: &Settings) -> Result<()> {
    if new.lna_db > 40 || new.vga_db > 62 {
        return Err(Error::InvalidArgument("LNA gain is 0–40 dB and baseband gain 0–62 dB".into()));
    }
    if new.bandwidth_hz.is_some_and(|b| !(1.75e6..=28e6).contains(&b)) {
        return Err(Error::InvalidArgument("the HackRF's baseband filter is 1.75–28 MHz".into()));
    }
    Ok(())
}

/// Sends what changed from `old` to `new` to the HackRF.
async fn apply<U: sdr_usb::Control>(d: &mut hackrf::HackRf<U>, old: &Settings, new: &Settings) -> hackrf::Result<()> {
    if new.lna_db != old.lna_db {
        d.set_lna_gain(new.lna_db).await?;
    }
    if new.vga_db != old.vga_db {
        d.set_vga_gain(new.vga_db).await?;
    }
    if new.amp != old.amp {
        d.set_amp(new.amp).await?;
    }
    if new.bias_tee != old.bias_tee {
        d.set_antenna_power(new.bias_tee).await?;
    }
    if new.bandwidth_hz != old.bandwidth_hz {
        d.set_bandwidth(new.bandwidth_hz).await?;
    }
    Ok(())
}

/// The new settings as the hardware rounds them, keeping the read-only board name.
fn merged(old: &Settings, new: Settings) -> Settings {
    Settings { lna_db: new.lna_db & !7, vga_db: new.vga_db & !1, tuner: old.tuner.clone(), ..new }
}

/// Signed 8-bit I/Q. Returns how many samples it wrote.
fn cs8(bytes: &[u8], out: &mut [Complex32]) -> usize {
    let mut n = 0;
    for (s, iq) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *s = Complex32::new(iq[0] as i8 as f32 / 128.0, iq[1] as i8 as f32 / 128.0);
        n += 1;
    }
    n
}

pub fn register(reg: &mut Registry) {
    reg.add_device(HackRfPlugin);
}

pub struct HackRfPlugin;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_usb::block_on;

    pub fn list() -> Vec<(DeviceInfo, nusb::DeviceInfo)> {
        sdr_usb::list(IDS)
            .into_iter()
            .map(|d| {
                let label = label(d.product_string(), d.serial_number());
                (DeviceInfo { driver: "hackrf".into(), id: sdr_usb::device_id(&d), label }, d)
            })
            .collect()
    }

    pub struct HackRfDevice {
        pub info: DeviceInfo,
        pub dev: hackrf::HackRf<sdr_usb::Usb>,
        pub bulk: sdr_usb::BulkIn,
        pub pending: Vec<u8>,
        pub pos: usize,
        pub settings: Settings,
        /// While a firmware sweep runs: the offset its block headers leave out.
        pub sweep: Option<u32>,
    }

    pub fn open(info: &DeviceInfo) -> Result<HackRfDevice> {
        let (info, di) = list().into_iter().find(|(i, _)| i.id == info.id || info.id.is_empty()).ok_or_else(|| Error::NotFound("HackRF not connected".into()))?;
        let usb = sdr_usb::open(&di).map_err(Error::Device)?;
        let bulk = usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN).map_err(Error::Device)?;
        let mut dev = block_on(hackrf::HackRf::open(usb)).map_err(Error::Device)?;
        let settings = block_on(start(&mut dev)).map_err(Error::Device)?;
        Ok(HackRfDevice { info, dev, bulk, pending: Vec::new(), pos: 0, settings, sweep: None })
    }

    impl HackRfDevice {
        pub fn next_bytes(&mut self) -> Result<()> {
            if !self.bulk.is_streaming() {
                block_on(self.dev.set_mode(hackrf::MODE_RECEIVE)).map_err(Error::Device)?;
            }
            let chunk = self.bulk.next_chunk().map_err(Error::Device)?;
            self.pending.clear();
            self.pending.extend_from_slice(chunk);
            self.pos = 0;
            Ok(())
        }

        /// Drops what is in flight, so no block from before reaches the next read.
        fn flush(&mut self) {
            self.bulk.stop();
            self.pending.clear();
            self.pos = 0;
        }

        pub fn start_sweep(&mut self, sweep: &hackrf::Sweep) -> Result<()> {
            self.flush();
            self.sweep = None;
            block_on(self.dev.start_sweep(sweep)).map_err(Error::InvalidArgument)?;
            self.sweep = Some(sweep.offset);
            self.bulk.submit_all();
            Ok(())
        }

        /// Back to plain reception at the frequency it had: the next read starts it.
        pub fn stop_sweep(&mut self) -> Result<()> {
            if self.sweep.take().is_some() {
                self.flush();
                block_on(self.dev.set_mode(hackrf::MODE_OFF)).map_err(Error::Device)?;
                block_on(self.dev.set_frequency(self.dev.freq)).map_err(Error::Device)?;
            }
            Ok(())
        }

        /// The next tagged block into `buf`: its centre, Hz.
        pub fn read_sweep(&mut self, buf: &mut [Complex32]) -> Result<f64> {
            let offset = self.sweep.ok_or_else(|| Error::InvalidArgument("no HackRF sweep is running".into()))?;
            loop {
                let end = self.pos + hackrf::SWEEP_BLOCK;
                if end > self.pending.len() {
                    self.next_bytes()?;
                    continue;
                }
                let block = &self.pending[end - hackrf::SWEEP_BLOCK..end];
                self.pos = end;
                if let Some((hz, iq)) = hackrf::sweep_block(block, offset) {
                    cs8(iq, buf);
                    return Ok(hz as f64);
                }
            }
        }
    }

    impl Drop for HackRfDevice {
        fn drop(&mut self) {
            self.bulk.stop();
            let _ = block_on(self.dev.close());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DevicePlugin for HackRfPlugin {
    fn id(&self) -> &'static str {
        "hackrf"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        native::list().into_iter().map(|(i, _)| i).collect()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(native::open(info)?))
    }
    /// Four transfers in flight, as libhackrf keeps.
    fn open_tx(&self, info: &DeviceInfo) -> Result<Box<dyn sdr_plugin_api::TxDevice>> {
        let (info, di) = native::list().into_iter().find(|(i, _)| i.id == info.id || info.id.is_empty()).ok_or_else(|| Error::NotFound("HackRF not connected".into()))?;
        let usb = sdr_usb::open(&di).map_err(|e| Error::Device(format!("{e} (a receiver using this HackRF must stop first)")))?;
        let out = usb.bulk_out(hackrf::TX_ENDPOINT, 4, TRANSFER_LEN).map_err(Error::Device)?;
        let dev = sdr_usb::block_on(hackrf::HackRf::open(usb)).map_err(Error::Device)?;
        Ok(Box::new(tx::HackRfTx::new(info, dev, out)))
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::connect;

// shortcut: the browser build has no HackRF transmit (`open_tx` refuses); see sdr-usb's web side.
/// Browser: "Connect a USB radio…" runs `connect`, which opens and sets up the HackRF over WebUSB and
/// leaves a task owning the driver. The plugin then hands out that device once.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use sdr_usb::{Link, UsbDevice};
    use std::sync::Mutex;

    /// Samples kept while the app falls behind: ~0.25 s at 4 MS/s.
    const BUFFER: usize = 2 << 20;

    pub enum Cmd {
        Start,
        Freq(f64),
        Rate(f64),
        Settings(Box<(Settings, Settings)>),
    }

    pub struct WebHackRf {
        info: DeviceInfo,
        link: Link<Cmd>,
        rate: f64,
        freq: f64,
        settings: Settings,
        started: bool,
        bytes: Vec<u8>,
    }

    /// Connected and set up, not opened yet.
    static READY: Mutex<Vec<WebHackRf>> = Mutex::new(Vec::new());

    pub fn ready() -> Vec<DeviceInfo> {
        READY.lock().unwrap().iter().map(|d| d.info.clone()).collect()
    }

    pub fn take(id: &str) -> Result<WebHackRf> {
        let mut ready = READY.lock().unwrap();
        let i = ready
            .iter()
            .position(|d| d.info.id == id)
            .ok_or_else(|| Error::NotFound("HackRF not connected: use “Connect a USB radio…” again".into()))?;
        Ok(ready.remove(i))
    }

    /// Opens a HackRF picked with `sdr_usb::request` and runs the same start-up as native.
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
        let usb = sdr_usb::open(dev).await?;
        let bulk = usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN)?;
        let mut hrf = hackrf::HackRf::open(usb).await?;
        let settings = start(&mut hrf).await?;
        let info = DeviceInfo { driver: "hackrf".into(), id, label: label(dev.product_name().as_deref(), dev.serial_number().as_deref()) };
        let link = Link::new(BUFFER);
        let (rate, freq) = (hrf.rate, hrf.freq);
        sdr_usb::spawn(run(dev.clone(), hrf, bulk, link.clone()));
        READY.lock().unwrap().push(WebHackRf { info: info.clone(), link, rate, freq, settings, started: false, bytes: Vec::new() });
        Ok(info)
    }

    /// Owns the driver: applies commands in order until the device is dropped, then turns it off.
    async fn run(dev: UsbDevice, mut hrf: hackrf::HackRf<sdr_usb::Usb>, bulk: sdr_usb::BulkIn, link: Link<Cmd>) {
        let mut bulk = Some(bulk);
        while let Some(cmd) = link.recv().await {
            let r = match cmd {
                Cmd::Start => hrf.set_mode(hackrf::MODE_RECEIVE).await.map(|()| {
                    if let Some(b) = bulk.take() {
                        b.start(link.clone());
                    }
                }),
                Cmd::Freq(hz) => hrf.set_frequency(hz).await,
                Cmd::Rate(hz) => hrf.set_sample_rate(hz).await,
                Cmd::Settings(s) => apply(&mut hrf, &s.0, &s.1).await,
            };
            if let Err(e) = r {
                link.fail(e);
            }
        }
        let _ = hrf.close().await;
        sdr_usb::close(&dev).await;
    }

    impl Drop for WebHackRf {
        fn drop(&mut self) {
            self.link.close();
        }
    }

    // shortcut: settings run after the call returns, so their errors come back from the next `read`
    // and stop the source; Start resumes. Rate and frequency are checked up front.
    impl Device for WebHackRf {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.rate = hackrf::actual_rate(hz).map_err(Error::InvalidArgument)?;
            self.link.send(Cmd::Rate(hz));
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            hackrf::check_frequency(hz).map_err(Error::InvalidArgument)?;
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
                return Err(Error::Device("the HackRF was disconnected: connect it again".into()));
            }
            if !self.started {
                self.started = true;
                self.link.send(Cmd::Start);
            }
            self.link.take(buf.len() * 2, &mut self.bytes);
            Ok(cs8(&self.bytes, buf))
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        vec![hackrf::RANGE]
    }
    fn sample_rates(&self) -> Vec<f64> {
            SAMPLE_RATES.to_vec()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            check(&new)?;
            self.link.send(Cmd::Settings(Box::new((self.settings.clone(), new.clone()))));
            self.settings = merged(&self.settings, new);
            Ok(())
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl DevicePlugin for HackRfPlugin {
    fn id(&self) -> &'static str {
        "hackrf"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        web::ready()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(web::take(&info.id)?))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Device for native::HackRfDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    /// One transfer of 8-bit I/Q pairs.
    fn stale_after_retune(&self) -> usize {
        TRANSFER_LEN / 2
    }
    fn sample_rate(&self) -> f64 {
        self.dev.rate
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        sdr_usb::block_on(self.dev.set_sample_rate(hz)).map_err(Error::InvalidArgument)
    }
    fn frequency(&self) -> f64 {
        self.dev.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.stop_sweep()?;
        sdr_usb::block_on(self.dev.set_frequency(hz)).map_err(Error::InvalidArgument)
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.stop_sweep()?;
        let mut n = 0;
        while n < buf.len() {
            if self.pos + 2 > self.pending.len() {
                self.next_bytes()?;
                continue;
            }
            let take = cs8(&self.pending[self.pos..], &mut buf[n..]);
            n += take;
            self.pos += take * 2;
        }
        Ok(n)
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        vec![hackrf::RANGE]
    }
    fn sample_rates(&self) -> Vec<f64> {
        SAMPLE_RATES.to_vec()
    }
    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).expect("settings serialize")
    }
    fn set_settings(&mut self, v: Value) -> Result<()> {
        let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        check(&new)?;
        sdr_usb::block_on(apply(&mut self.dev, &self.settings, &new)).map_err(Error::Device)?;
        self.settings = merged(&self.settings, new);
        Ok(())
    }
    fn sweep_block(&self) -> usize {
        hackrf::SWEEP_SAMPLES
    }
    fn start_sweep(&mut self, first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> Result<()> {
        let sweep = hackrf::Sweep::new(first_hz, step_hz, hops, blocks).map_err(Error::InvalidArgument)?;
        native::HackRfDevice::start_sweep(self, &sweep)
    }
    fn read_sweep(&mut self, buf: &mut [Complex32]) -> Result<f64> {
        native::HackRfDevice::read_sweep(self, buf)
    }
    fn stop_sweep(&mut self) -> Result<()> {
        native::HackRfDevice::stop_sweep(self)
    }
}

/// Native and browser run these same steps over their own transport; the recording fake stands in for both.
#[cfg(test)]
mod shared_tests {
    use super::*;
    use hackrf::tests::Fake;

    #[test]
    fn start_then_only_changed_settings_reach_the_board() {
        let mut h = pollster::block_on(hackrf::HackRf::open(Fake::default())).unwrap();
        let s = pollster::block_on(start(&mut h)).unwrap();
        assert_eq!((s.tuner.as_str(), h.rate, h.freq), ("HackRF One · firmware 2024.02.1", 4e6, 100e6));
        assert_eq!(hackrf::actual_rate(4e6), Ok(h.rate));
        h.usb_mut().0.clear();
        pollster::block_on(apply(&mut h, &s, &s)).unwrap();
        assert!(h.usb_mut().0.is_empty());
        let new = Settings { amp: true, bias_tee: true, ..s.clone() };
        pollster::block_on(apply(&mut h, &s, &new)).unwrap();
        assert_eq!(h.usb_mut().0, [(17, 1, 0, vec![]), (23, 1, 0, vec![])]); // AMP_ENABLE, ANTENNA_ENABLE
        assert_eq!(merged(&s, Settings { lna_db: 21, vga_db: 33, ..new }).lna_db, 16);
        assert!(check(&Settings { vga_db: 64, ..s }).is_err());
        assert!(hackrf::check_frequency(7e9).is_err());
    }

    /// With a HackRF plugged in: a firmware sweep of 2400–2500 MHz tags blocks with the five
    /// centres asked for (plus none other), and plain reception works again after it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "needs a HackRF"]
    fn live_firmware_sweep() {
        let mut d = HackRfPlugin.open(&DeviceInfo { driver: "hackrf".into(), id: String::new(), label: String::new() }).unwrap();
        d.set_sample_rate(20e6).unwrap();
        d.start_sweep(2410e6, 20e6, 5, 1).unwrap();
        let mut buf = vec![Complex32::default(); d.sweep_block()];
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..200 {
            seen.insert(d.read_sweep(&mut buf).unwrap() as u64);
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [2_410_000_000, 2_430_000_000, 2_450_000_000, 2_470_000_000, 2_490_000_000]);
        d.stop_sweep().unwrap();
        assert_eq!(d.read(&mut buf).unwrap(), buf.len());
    }

    #[test]
    fn cs8_is_signed() {
        let mut out = [Complex32::default(); 2];
        assert_eq!(cs8(&[0x80, 0x7f, 0, 1, 2], &mut out), 2);
        assert_eq!(out[0], Complex32::new(-1.0, 127.0 / 128.0));
    }
}
