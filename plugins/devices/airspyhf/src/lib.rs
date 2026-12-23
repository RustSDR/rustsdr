//! Airspy HF+ device plugin (receive). Protocol and sample conversion in `airspyhf`; this file
//! adapts it to the `Device` port: blocking over nusb natively, and in the browser through a task
//! that owns the driver (`web`).

pub mod airspyhf;

use airspyhf::Converter;
use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// libairspyhf's USB id.
pub const IDS: &[(u16, u16)] = &[(0x03eb, 0x800c)];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Minus the attenuation, dB (0 = none); `None` = the radio's own AGC.
    pub gain_db: Option<f64>,
    /// The preamp in front of the HF input.
    pub lna: bool,
    pub bias_tee: bool,
    /// Read-only: the attenuator steps as gains, lowest first.
    pub gains_db: Vec<f64>,
    pub has_auto_gain: bool,
    pub tuner: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { gain_db: None, lna: false, bias_tee: false, gains_db: vec![0.0], has_auto_gain: true, tuner: String::new() }
    }
}

/// 1024 · 4 samples a transfer as libairspyhf; 16 of them ≈ 85 ms at 768 kS/s.
const TRANSFERS: usize = 16;
const TRANSFER_LEN: usize = 4096 * 4;

fn label(product: Option<&str>, serial: Option<&str>) -> String {
    let name = product.filter(|p| !p.is_empty()).unwrap_or("Airspy HF+").to_string();
    match serial {
        Some(s) if s.len() > 8 => format!("{name} · SN …{}", &s[s.len() - 8..]),
        _ => name,
    }
}

/// After `AirspyHf::open`: the firmware's first rate, 7.1 MHz, AGC on, LNA off.
async fn start<U: sdr_usb::Control>(dev: &mut airspyhf::AirspyHf<U>) -> airspyhf::Result<Settings> {
    let mut gains_db: Vec<f64> = dev.att_steps.iter().map(|a| -a).collect();
    gains_db.sort_by(f64::total_cmp);
    let settings = Settings { tuner: format!("firmware {}", dev.version), gains_db, ..Default::default() };
    dev.set_sample_rate(dev.rates[0]).await?;
    dev.set_frequency(7.1e6).await?;
    apply_gain(dev, settings.gain_db).await?;
    dev.set_lna(false).await?;
    Ok(settings)
}

async fn apply_gain<U: sdr_usb::Control>(d: &mut airspyhf::AirspyHf<U>, g: Option<f64>) -> airspyhf::Result<Option<f64>> {
    match g {
        None => d.set_agc(true).await.map(|()| None),
        Some(g) => {
            d.set_agc(false).await?;
            Ok(Some(-d.set_attenuation(-g).await?))
        }
    }
}

fn check(new: &Settings, old: &Settings) -> Result<()> {
    let lowest = old.gains_db.first().copied().unwrap_or(0.0);
    if new.gain_db.is_some_and(|g| !(lowest - 0.01..=0.01).contains(&g)) {
        return Err(Error::InvalidArgument(format!("the Airspy HF+'s gain is {lowest}–0 dB (its attenuator)")));
    }
    Ok(())
}

/// Sends what changed from `old` to `new`; returns the gain the attenuator took.
async fn apply<U: sdr_usb::Control>(d: &mut airspyhf::AirspyHf<U>, old: &Settings, new: &Settings) -> airspyhf::Result<Option<f64>> {
    let mut gain = new.gain_db;
    if new.gain_db != old.gain_db {
        gain = apply_gain(d, new.gain_db).await?;
    }
    if new.lna != old.lna {
        d.set_lna(new.lna).await?;
    }
    if new.bias_tee != old.bias_tee {
        d.set_bias_tee(new.bias_tee).await?;
    }
    Ok(gain)
}

/// The new settings with the gain the attenuator took (the nearest step at or below), keeping the read-only fields.
fn merged(old: &Settings, new: Settings) -> Settings {
    let gain_db = new.gain_db.map(|g| old.gains_db.iter().rev().copied().find(|s| *s <= g + 0.01).unwrap_or(old.gains_db[0]));
    Settings { gain_db, gains_db: old.gains_db.clone(), has_auto_gain: true, tuner: old.tuner.clone(), ..new }
}

pub fn register(reg: &mut Registry) {
    reg.add_device(AirspyHfPlugin);
}

pub struct AirspyHfPlugin;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_usb::block_on;

    pub fn list() -> Vec<(DeviceInfo, nusb::DeviceInfo)> {
        sdr_usb::list(IDS)
            .into_iter()
            .map(|d| {
                let label = label(d.product_string(), d.serial_number());
                (DeviceInfo { driver: "airspyhf".into(), id: sdr_usb::device_id(&d), label }, d)
            })
            .collect()
    }

    pub struct AirspyHfDevice {
        pub info: DeviceInfo,
        pub dev: airspyhf::AirspyHf<sdr_usb::Usb>,
        pub bulk: sdr_usb::BulkIn,
        pub conv: Converter,
        pub pending: Vec<Complex32>,
        pub pos: usize,
        pub settings: Settings,
    }

    pub fn open(info: &DeviceInfo) -> Result<AirspyHfDevice> {
        let (info, di) = list().into_iter().find(|(i, _)| i.id == info.id || info.id.is_empty()).ok_or_else(|| Error::NotFound("Airspy HF+ not connected".into()))?;
        let usb = sdr_usb::open(&di).map_err(Error::Device)?;
        let bulk = usb.bulk_in(0x81, TRANSFERS, TRANSFER_LEN).map_err(Error::Device)?;
        let mut dev = block_on(airspyhf::AirspyHf::open(usb)).map_err(Error::Device)?;
        let settings = block_on(start(&mut dev)).map_err(Error::Device)?;
        Ok(AirspyHfDevice { info, dev, bulk, conv: Converter::new(), pending: Vec::new(), pos: 0, settings })
    }

    impl AirspyHfDevice {
        fn next_samples(&mut self) -> Result<()> {
            if !self.bulk.is_streaming() {
                block_on(self.dev.set_mode(airspyhf::MODE_ON)).map_err(Error::Device)?;
            }
            let chunk = self.bulk.next_chunk().map_err(Error::Device)?;
            self.pending.clear();
            self.conv.push(chunk, self.dev.gain, self.dev.shift, self.dev.rate, &mut self.pending);
            self.pos = 0;
            Ok(())
        }
    }

    impl Drop for AirspyHfDevice {
        fn drop(&mut self) {
            self.bulk.stop();
            let _ = block_on(self.dev.close());
        }
    }

    impl Device for AirspyHfDevice {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn stale_after_retune(&self) -> usize {
            TRANSFER_LEN / 4
        }
        fn sample_rate(&self) -> f64 {
            self.dev.rate
        }
        /// The receiver stops for the change; the next read starts it again.
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.dev.check_rate(hz).map_err(Error::InvalidArgument)?;
            self.bulk.stop();
            self.pending.clear();
            block_on(self.dev.set_mode(airspyhf::MODE_OFF)).map_err(Error::Device)?;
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
            airspyhf::RANGES.to_vec()
        }
        fn sample_rates(&self) -> Vec<f64> {
            self.dev.rates.clone()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            check(&new, &self.settings)?;
            block_on(apply(&mut self.dev, &self.settings, &new)).map_err(Error::Device)?;
            self.settings = merged(&self.settings, new);
            Ok(())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DevicePlugin for AirspyHfPlugin {
    fn id(&self) -> &'static str {
        "airspyhf"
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

/// Browser: "Connect a USB radio…" runs `connect`, which opens and sets up the HF+ over WebUSB and
/// leaves a task owning the driver. The plugin then hands out that device once.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use sdr_usb::{Link, UsbDevice};
    use std::sync::{Arc, Mutex};

    /// Bytes kept while the app falls behind: ~0.7 s at 768 kS/s.
    const BUFFER: usize = 2 << 20;

    pub enum Cmd {
        Start,
        Freq(f64),
        Rate(f64),
        Settings(Box<(Settings, Settings)>),
    }

    /// What the samples need from the driver: filter gain and fine shift, as the task last set them.
    #[derive(Clone, Copy)]
    struct Tune {
        gain: f32,
        shift: f64,
        rate: f64,
    }

    pub struct WebAirspyHf {
        info: DeviceInfo,
        link: Link<Cmd>,
        tune: Arc<Mutex<Tune>>,
        rates: Vec<f64>,
        rate: f64,
        freq: f64,
        settings: Settings,
        started: bool,
        bytes: Vec<u8>,
        conv: Converter,
        iq: Vec<Complex32>,
    }

    static READY: Mutex<Vec<WebAirspyHf>> = Mutex::new(Vec::new());

    pub fn ready() -> Vec<DeviceInfo> {
        READY.lock().unwrap().iter().map(|d| d.info.clone()).collect()
    }

    pub fn take(id: &str) -> Result<WebAirspyHf> {
        let mut ready = READY.lock().unwrap();
        let i = ready.iter().position(|d| d.info.id == id).ok_or_else(|| Error::NotFound("Airspy HF+ not connected: use “Connect a USB radio…” again".into()))?;
        Ok(ready.remove(i))
    }

    /// Opens an HF+ picked with `sdr_usb::request` and runs the same start-up as native.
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
        let mut h = airspyhf::AirspyHf::open(usb).await?;
        let settings = start(&mut h).await?;
        let info = DeviceInfo { driver: "airspyhf".into(), id, label: label(dev.product_name().as_deref(), dev.serial_number().as_deref()) };
        let link = Link::new(BUFFER);
        let tune = Arc::new(Mutex::new(Tune { gain: h.gain, shift: h.shift, rate: h.rate }));
        let (rates, rate, freq) = (h.rates.clone(), h.rate, h.freq);
        sdr_usb::spawn(run(dev.clone(), h, bulk, link.clone(), tune.clone()));
        let d = WebAirspyHf { info: info.clone(), link, tune, rates, rate, freq, settings, started: false, bytes: Vec::new(), conv: Converter::new(), iq: Vec::new() };
        READY.lock().unwrap().push(d);
        Ok(info)
    }

    async fn run(dev: UsbDevice, mut h: airspyhf::AirspyHf<sdr_usb::Usb>, bulk: sdr_usb::BulkIn, link: Link<Cmd>, tune: Arc<Mutex<Tune>>) {
        let mut bulk = Some(bulk);
        while let Some(cmd) = link.recv().await {
            let r = match cmd {
                Cmd::Start => h.set_mode(airspyhf::MODE_ON).await.map(|()| {
                    if let Some(b) = bulk.take() {
                        b.start(link.clone());
                    }
                }),
                Cmd::Freq(hz) => h.set_frequency(hz).await,
                Cmd::Rate(hz) => async {
                    h.set_mode(airspyhf::MODE_OFF).await?;
                    h.set_sample_rate(hz).await?;
                    if bulk.is_none() {
                        h.set_mode(airspyhf::MODE_ON).await?;
                    }
                    Ok(())
                }
                .await,
                Cmd::Settings(s) => apply(&mut h, &s.0, &s.1).await.map(drop),
            };
            *tune.lock().unwrap() = Tune { gain: h.gain, shift: h.shift, rate: h.rate };
            if let Err(e) = r {
                link.fail(e);
            }
        }
        let _ = h.close().await;
        sdr_usb::close(&dev).await;
    }

    impl Drop for WebAirspyHf {
        fn drop(&mut self) {
            self.link.close();
        }
    }

    // shortcut: settings run after the call returns, so their errors come back from the next `read`
    // and stop the source; Start resumes. Rate and frequency are checked up front. Samples already
    // queued at a retune get the new fine shift.
    impl Device for WebAirspyHf {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            let r = self.rates.iter().copied().find(|r| (r - hz).abs() < 1.0).ok_or_else(|| Error::InvalidArgument("this Airspy HF+ does not offer that rate".into()))?;
            self.rate = r;
            self.link.send(Cmd::Rate(r));
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            airspyhf::check_frequency(hz).map_err(Error::InvalidArgument)?;
            self.freq = hz;
            self.link.send(Cmd::Freq(hz));
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            if let Some(e) = self.link.take_error() {
                return Err(Error::Device(e));
            }
            if self.link.is_closed() {
                return Err(Error::Device("the Airspy HF+ was disconnected: connect it again".into()));
            }
            if !self.started {
                self.started = true;
                self.link.send(Cmd::Start);
            }
            self.link.take(buf.len() * 4, &mut self.bytes);
            let t = *self.tune.lock().unwrap();
            self.iq.clear();
            self.conv.push(&self.bytes, t.gain, t.shift, t.rate, &mut self.iq);
            let n = self.iq.len().min(buf.len());
            buf[..n].copy_from_slice(&self.iq[..n]);
            Ok(n)
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            airspyhf::RANGES.to_vec()
        }
        fn sample_rates(&self) -> Vec<f64> {
            self.rates.clone()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            check(&new, &self.settings)?;
            self.link.send(Cmd::Settings(Box::new((self.settings.clone(), new.clone()))));
            self.settings = merged(&self.settings, new);
            Ok(())
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl DevicePlugin for AirspyHfPlugin {
    fn id(&self) -> &'static str {
        "airspyhf"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        web::ready()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(web::take(&info.id)?))
    }
}

#[cfg(test)]
mod shared_tests {
    use super::*;
    use airspyhf::tests::Fake;

    #[test]
    fn start_then_only_changed_settings_reach_the_board() {
        let mut h = pollster::block_on(airspyhf::AirspyHf::open(Fake::default())).unwrap();
        let s = pollster::block_on(start(&mut h)).unwrap();
        assert_eq!((s.tuner.as_str(), s.gains_db.clone(), h.rate, h.freq), ("firmware R3.0.7-CD", vec![-6.0, 0.0], 768e3, 7.1e6));
        h.usb_mut().0.clear();
        pollster::block_on(apply(&mut h, &s, &s)).unwrap();
        assert!(h.usb_mut().0.is_empty());
        let new = Settings { gain_db: Some(-4.0), lna: true, bias_tee: true, ..s.clone() };
        assert_eq!(pollster::block_on(apply(&mut h, &s, &new)).unwrap(), Some(-6.0));
        // AGC off, attenuator step 1 (6 dB), LNA on, bias tee on.
        assert_eq!(h.usb_mut().0, [(10, 0, 0, vec![]), (12, 1, 0, vec![]), (13, 1, 0, vec![]), (22, 1, 0, vec![])]);
        assert_eq!(merged(&s, new.clone()).gain_db, Some(-6.0));
        assert!(check(&Settings { gain_db: Some(-7.0), ..s.clone() }, &s).is_err());
        assert!(check(&Settings { gain_db: Some(3.0), ..s.clone() }, &s).is_err());
        assert!(check(&new, &s).is_ok());
    }

    /// Run with an Airspy HF+ plugged in: `cargo test --release -p sdr-dev-airspyhf -- --ignored --nocapture`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "needs an Airspy HF+"]
    fn live_airspyhf_streams() {
        let plugin = AirspyHfPlugin;
        let list = plugin.enumerate();
        println!("found: {list:?}");
        let mut dev = plugin.open(list.first().expect("plug in an Airspy HF+")).unwrap();
        println!("{} · rates {:?}", dev.settings()["tuner"], dev.sample_rates());
        dev.set_frequency(7.1e6).unwrap();
        let rate = dev.sample_rate();
        let mut buf = vec![Complex32::default(); (rate / 10.0) as usize];
        let t = std::time::Instant::now();
        let (mut total, mut power) = (0, 0.0);
        while t.elapsed().as_secs_f64() < 3.0 {
            total += dev.read(&mut buf).unwrap();
            power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
        }
        let achieved = total as f64 / t.elapsed().as_secs_f64();
        println!("rate {rate} S/s, received {achieved:.0} S/s, mean power {power:.8}");
        assert!(achieved > rate * 0.97, "dropped samples: {achieved} < {rate}");
        assert!(power > 1e-9, "all zeros?");
    }
}
