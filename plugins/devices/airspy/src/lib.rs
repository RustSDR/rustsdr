//! Airspy R2 / Mini device plugin (receive). Protocol and IQ conversion in `airspy`; this file
//! adapts it to the `Device` port: blocking over nusb natively, and in the browser through a task
//! that owns the driver (`web`).

pub mod airspy;

use airspy::Converter;
use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// libairspy's USB id (R2 and Mini share it).
pub const IDS: &[(u16, u16)] = &[(0x1d50, 0x60a1)];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// One of libairspy's 22 linearity gain steps (0–21, LNA + mixer + IF together); `None` = the
    /// tuner's own LNA and mixer AGC.
    // shortcut: the steps are shown as dB but are table rows, not measured dB; calibrate on a radio.
    pub gain_db: Option<f64>,
    pub bias_tee: bool,
    /// Read-only.
    pub gains_db: Vec<f64>,
    pub has_auto_gain: bool,
    pub tuner: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { gain_db: Some(12.0), bias_tee: false, gains_db: (0..airspy::GAIN_STEPS).map(f64::from).collect(), has_auto_gain: true, tuner: String::new() }
    }
}

/// Transfers of 147 456 bytes as libairspy uses with packing (a whole number of 12-byte groups and
/// 512-byte USB packets); 16 of them ≈ 120 ms at 10 MS/s.
const TRANSFERS: usize = 16;
const TRANSFER_LEN: usize = 147_456;
/// IF gain while the tuner's AGC runs (airspy_rx's default).
const AGC_VGA: u8 = 5;

fn label(product: Option<&str>, serial: Option<&str>) -> String {
    let name = match product {
        Some(p) if !p.eq_ignore_ascii_case("airspy") && !p.is_empty() => p.to_string(),
        _ => "Airspy".to_string(),
    };
    match serial {
        // "AIRSPY SN:" and 16 hex digits; the tail is what users recognise.
        Some(s) if s.len() > 8 => format!("{name} · SN …{}", &s[s.len() - 8..]),
        _ => name,
    }
}

/// After `Airspy::open`: the lower of the firmware's rates, 100 MHz, default gain, packing as asked.
async fn start<U: sdr_usb::Control>(dev: &mut airspy::Airspy<U>, packed: bool) -> airspy::Result<Settings> {
    let settings = Settings { tuner: format!("R820T · firmware {}", dev.version), ..Default::default() };
    let rate = dev.rates.iter().copied().fold(f64::INFINITY, f64::min);
    dev.set_sample_rate(rate).await?;
    dev.set_packing(packed).await?;
    dev.set_frequency(100e6).await?;
    apply_gain(dev, settings.gain_db).await?;
    Ok(settings)
}

async fn apply_gain<U: sdr_usb::Control>(d: &mut airspy::Airspy<U>, g: Option<f64>) -> airspy::Result<()> {
    match g {
        Some(g) => d.set_gain_step(g.round() as u8, false).await,
        None => {
            d.set_agc(true).await?;
            d.set_vga(AGC_VGA).await
        }
    }
}

fn check(new: &Settings) -> Result<()> {
    if new.gain_db.is_some_and(|g| !(0.0..=21.0).contains(&g)) {
        return Err(Error::InvalidArgument("the Airspy's gain steps are 0–21".into()));
    }
    Ok(())
}

/// Sends what changed from `old` to `new`.
async fn apply<U: sdr_usb::Control>(d: &mut airspy::Airspy<U>, old: &Settings, new: &Settings) -> airspy::Result<()> {
    if new.gain_db != old.gain_db {
        apply_gain(d, new.gain_db).await?;
    }
    if new.bias_tee != old.bias_tee {
        d.set_bias_tee(new.bias_tee).await?;
    }
    Ok(())
}

/// The new settings as the hardware rounds them, keeping the read-only fields.
fn merged(old: &Settings, new: Settings) -> Settings {
    Settings { gain_db: new.gain_db.map(f64::round), gains_db: old.gains_db.clone(), has_auto_gain: true, tuner: old.tuner.clone(), ..new }
}

pub fn register(reg: &mut Registry) {
    reg.add_device(AirspyPlugin);
}

pub struct AirspyPlugin;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_usb::block_on;

    pub fn list() -> Vec<(DeviceInfo, nusb::DeviceInfo)> {
        sdr_usb::list(IDS)
            .into_iter()
            .map(|d| {
                let label = label(d.product_string(), d.serial_number());
                (DeviceInfo { driver: "airspy".into(), id: sdr_usb::device_id(&d), label }, d)
            })
            .collect()
    }

    pub struct AirspyDevice {
        pub info: DeviceInfo,
        pub dev: airspy::Airspy<sdr_usb::Usb>,
        pub bulk: sdr_usb::BulkIn,
        pub conv: Converter,
        pub pending: Vec<Complex32>,
        pub pos: usize,
        pub settings: Settings,
    }

    pub fn open(info: &DeviceInfo) -> Result<AirspyDevice> {
        let (info, di) = list().into_iter().find(|(i, _)| i.id == info.id || info.id.is_empty()).ok_or_else(|| Error::NotFound("Airspy not connected".into()))?;
        let usb = sdr_usb::open(&di).map_err(Error::Device)?;
        let bulk = usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN).map_err(Error::Device)?;
        let mut dev = block_on(airspy::Airspy::open(usb)).map_err(Error::Device)?;
        // Packed samples: a quarter less USB traffic (10 MS/s is 30 instead of 40 MB/s).
        let settings = block_on(start(&mut dev, true)).map_err(Error::Device)?;
        Ok(AirspyDevice { info, dev, bulk, conv: Converter::new(true), pending: Vec::new(), pos: 0, settings })
    }

    impl AirspyDevice {
        fn next_samples(&mut self) -> Result<()> {
            if !self.bulk.is_streaming() {
                self.conv.reset();
                block_on(self.dev.set_mode(airspy::MODE_RX)).map_err(Error::Device)?;
            }
            let chunk = self.bulk.next_chunk().map_err(Error::Device)?;
            self.pending.clear();
            self.conv.push(chunk, &mut self.pending);
            self.pos = 0;
            Ok(())
        }
    }

    impl Drop for AirspyDevice {
        fn drop(&mut self) {
            self.bulk.stop();
            let _ = block_on(self.dev.close());
        }
    }

    impl Device for AirspyDevice {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        /// One transfer: 8 packed samples per 12 bytes, two real samples per IQ sample.
        fn stale_after_retune(&self) -> usize {
            TRANSFER_LEN * 2 / 3 / 2
        }
        fn sample_rate(&self) -> f64 {
            self.dev.rate
        }
        /// The receiver stops for the change; the next read starts it again.
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.dev.rate_index(hz).map_err(Error::InvalidArgument)?;
            self.bulk.stop();
            self.pending.clear();
            block_on(self.dev.set_mode(airspy::MODE_OFF)).map_err(Error::Device)?;
            block_on(self.dev.set_sample_rate(hz)).map_err(Error::Device)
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
                if self.pos >= self.pending.len() {
                    self.next_samples()?;
                    continue;
                }
                let take = (buf.len() - n).min(self.pending.len() - self.pos);
                buf[n..n + take].copy_from_slice(&self.pending[self.pos..self.pos + take]);
                (n, self.pos) = (n + take, self.pos + take);
            }
            Ok(n)
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            vec![airspy::RANGE]
        }
        fn sample_rates(&self) -> Vec<f64> {
            self.dev.rates.clone()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            check(&new)?;
            block_on(apply(&mut self.dev, &self.settings, &new)).map_err(Error::Device)?;
            self.settings = merged(&self.settings, new);
            Ok(())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DevicePlugin for AirspyPlugin {
    fn id(&self) -> &'static str {
        "airspy"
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

/// Browser: "Connect a USB radio…" runs `connect`, which opens and sets up the Airspy over WebUSB
/// and leaves a task owning the driver. The plugin then hands out that device once.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use sdr_usb::{Link, UsbDevice};
    use std::sync::Mutex;

    /// Bytes kept while the app falls behind: ~0.2 s at 2.5 MS/s (16-bit real samples).
    const BUFFER: usize = 4 << 20;

    pub enum Cmd {
        Start,
        Freq(f64),
        Rate(f64),
        Settings(Box<(Settings, Settings)>),
    }

    pub struct WebAirspy {
        info: DeviceInfo,
        link: Link<Cmd>,
        rates: Vec<f64>,
        rate: f64,
        freq: f64,
        settings: Settings,
        started: bool,
        bytes: Vec<u8>,
        conv: Converter,
        iq: Vec<Complex32>,
    }

    /// Connected and set up, not opened yet.
    static READY: Mutex<Vec<WebAirspy>> = Mutex::new(Vec::new());

    pub fn ready() -> Vec<DeviceInfo> {
        READY.lock().unwrap().iter().map(|d| d.info.clone()).collect()
    }

    pub fn take(id: &str) -> Result<WebAirspy> {
        let mut ready = READY.lock().unwrap();
        let i = ready.iter().position(|d| d.info.id == id).ok_or_else(|| Error::NotFound("Airspy not connected: use “Connect a USB radio…” again".into()))?;
        Ok(ready.remove(i))
    }

    /// Opens an Airspy picked with `sdr_usb::request` and runs the same start-up as native.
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
        let mut a = airspy::Airspy::open(usb).await?;
        // 16-bit samples: the link drops whole 4-byte units when the page falls behind, which would
        // tear 12-byte packed groups apart.
        let settings = start(&mut a, false).await?;
        let info = DeviceInfo { driver: "airspy".into(), id, label: label(dev.product_name().as_deref(), dev.serial_number().as_deref()) };
        let link = Link::new(BUFFER);
        let (rates, rate, freq) = (a.rates.clone(), a.rate, a.freq);
        sdr_usb::spawn(run(dev.clone(), a, bulk, link.clone()));
        let d = WebAirspy { info: info.clone(), link, rates, rate, freq, settings, started: false, bytes: Vec::new(), conv: Converter::new(false), iq: Vec::new() };
        READY.lock().unwrap().push(d);
        Ok(info)
    }

    /// Owns the driver: applies commands in order until the device is dropped, then turns it off.
    async fn run(dev: UsbDevice, mut a: airspy::Airspy<sdr_usb::Usb>, bulk: sdr_usb::BulkIn, link: Link<Cmd>) {
        let mut bulk = Some(bulk);
        while let Some(cmd) = link.recv().await {
            let r = match cmd {
                Cmd::Start => a.set_mode(airspy::MODE_RX).await.map(|()| {
                    if let Some(b) = bulk.take() {
                        b.start(link.clone());
                    }
                }),
                Cmd::Freq(hz) => a.set_frequency(hz).await,
                // The receiver stops for the change, as natively.
                Cmd::Rate(hz) => async {
                    a.set_mode(airspy::MODE_OFF).await?;
                    a.set_sample_rate(hz).await?;
                    if bulk.is_none() {
                        a.set_mode(airspy::MODE_RX).await?;
                    }
                    Ok(())
                }
                .await,
                Cmd::Settings(s) => apply(&mut a, &s.0, &s.1).await,
            };
            if let Err(e) = r {
                link.fail(e);
            }
        }
        let _ = a.close().await;
        sdr_usb::close(&dev).await;
    }

    impl Drop for WebAirspy {
        fn drop(&mut self) {
            self.link.close();
        }
    }

    // shortcut: settings run after the call returns, so their errors come back from the next `read`
    // and stop the source; Start resumes. Rate and frequency are checked up front.
    impl Device for WebAirspy {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            let r = self.rates.iter().copied().find(|r| (r - hz).abs() < 1.0).ok_or_else(|| Error::InvalidArgument("this Airspy does not offer that rate".into()))?;
            self.rate = r;
            self.link.send(Cmd::Rate(r));
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            airspy::check_frequency(hz).map_err(Error::InvalidArgument)?;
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
                return Err(Error::Device("the Airspy was disconnected: connect it again".into()));
            }
            if !self.started {
                self.started = true;
                self.link.send(Cmd::Start);
            }
            // Two 16-bit real samples per IQ sample.
            self.link.take(buf.len() * 4, &mut self.bytes);
            self.iq.clear();
            self.conv.push(&self.bytes, &mut self.iq);
            let n = self.iq.len().min(buf.len());
            buf[..n].copy_from_slice(&self.iq[..n]);
            Ok(n)
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            vec![airspy::RANGE]
        }
        fn sample_rates(&self) -> Vec<f64> {
            self.rates.clone()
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
impl DevicePlugin for AirspyPlugin {
    fn id(&self) -> &'static str {
        "airspy"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        web::ready()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(web::take(&info.id)?))
    }
}

/// Native and browser run these same steps over their own transport; the recording fake stands in for both.
#[cfg(test)]
mod shared_tests {
    use super::*;
    use airspy::tests::Fake;

    #[test]
    fn start_then_only_changed_settings_reach_the_board() {
        let mut a = pollster::block_on(airspy::Airspy::open(Fake::default())).unwrap();
        let s = pollster::block_on(start(&mut a, true)).unwrap();
        assert_eq!((s.tuner.as_str(), a.rate, a.freq, a.packed), ("R820T · firmware AirSpy NOS v1.0.0-rc10", 2.5e6, 100e6, true));
        a.usb_mut().0.clear();
        pollster::block_on(apply(&mut a, &s, &s)).unwrap();
        assert!(a.usb_mut().0.is_empty());
        let new = Settings { gain_db: None, bias_tee: true, ..s.clone() };
        pollster::block_on(apply(&mut a, &s, &new)).unwrap();
        // LNA and mixer AGC on, IF gain 5, then GPIO 1/13 high.
        let sent: Vec<(u8, u16, u16)> = a.usb_mut().0.iter().map(|r| (r.0, r.1, r.2)).collect();
        assert_eq!(sent, [(17, 0, 1), (18, 0, 1), (16, 0, 5), (21, 1, 0x2D)]);
        assert_eq!(merged(&s, Settings { gain_db: Some(7.4), ..new }).gain_db, Some(7.0));
        assert!(check(&Settings { gain_db: Some(22.0), ..s.clone() }).is_err());
        assert!(check(&s).is_ok());
    }

    #[test]
    fn labels() {
        assert_eq!(label(Some("AIRSPY"), Some("AIRSPY SN:A74068C82F531693")), "Airspy · SN …2F531693");
        assert_eq!(label(None, None), "Airspy");
    }

    /// Run with an Airspy R2 or Mini plugged in: `cargo test --release -p sdr-dev-airspy -- --ignored --nocapture`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "needs an Airspy"]
    fn live_airspy_streams() {
        let plugin = AirspyPlugin;
        let list = plugin.enumerate();
        println!("found: {list:?}");
        let mut dev = plugin.open(list.first().expect("plug in an Airspy")).unwrap();
        println!("{} · rates {:?}", dev.settings()["tuner"], dev.sample_rates());
        dev.set_frequency(100e6).unwrap();
        let rate = dev.sample_rate();
        let mut buf = vec![Complex32::default(); (rate / 10.0) as usize];
        let t = std::time::Instant::now();
        let (mut total, mut power) = (0, 0.0);
        while t.elapsed().as_secs_f64() < 3.0 {
            total += dev.read(&mut buf).unwrap();
            power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
        }
        let achieved = total as f64 / t.elapsed().as_secs_f64();
        println!("rate {rate} S/s, received {achieved:.0} S/s, mean power {power:.6}");
        assert!(achieved > rate * 0.97, "dropped samples: {achieved} < {rate}");
        assert!(power > 1e-7, "all zeros?");
    }
}
