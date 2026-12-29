//! RTL-SDR device plugin. Driver logic in `rtl` (async, from the clean-room spec);
//! this file adapts it to the synchronous `Device` port: blocking over nusb natively, and in the
//! browser through a task that owns the driver and talks WebUSB (`web`).

pub mod calc;
pub mod dvbt;
pub mod e4k;
pub mod fc0012;
pub mod fc0013;
pub mod fc2580;
pub mod rtl;

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// §1.1 of the spec: (VID, PID) pairs.
pub const IDS: &[(u16, u16)] = &[
    (0x0bda, 0x2832),
    (0x0bda, 0x2838),
    (0x0413, 0x6680),
    (0x0413, 0x6f0f),
    (0x0458, 0x707f),
    (0x0ccd, 0x00a9),
    (0x0ccd, 0x00b3),
    (0x0ccd, 0x00b4),
    (0x0ccd, 0x00b5),
    (0x0ccd, 0x00b7),
    (0x0ccd, 0x00b8),
    (0x0ccd, 0x00b9),
    (0x0ccd, 0x00c0),
    (0x0ccd, 0x00c6),
    (0x0ccd, 0x00d3),
    (0x0ccd, 0x00d7),
    (0x0ccd, 0x00e0),
    (0x1554, 0x5020),
    (0x15f4, 0x0131),
    (0x15f4, 0x0133),
    (0x185b, 0x0620),
    (0x185b, 0x0650),
    (0x185b, 0x0680),
    (0x1b80, 0xd393),
    (0x1b80, 0xd394),
    (0x1b80, 0xd395),
    (0x1b80, 0xd397),
    (0x1b80, 0xd398),
    (0x1b80, 0xd39d),
    (0x1b80, 0xd3a4),
    (0x1b80, 0xd3a8),
    (0x1b80, 0xd3af),
    (0x1b80, 0xd3b0),
    (0x1d19, 0x1101),
    (0x1d19, 0x1102),
    (0x1d19, 0x1103),
    (0x1d19, 0x1104),
    (0x1f4d, 0xa803),
    (0x1f4d, 0xb803),
    (0x1f4d, 0xc803),
    (0x1f4d, 0xd286),
    (0x1f4d, 0xd803),
];

pub const SAMPLE_RATES: [f64; 9] = [
    250_000.0,
    1_024_000.0,
    1_400_000.0,
    1_800_000.0,
    1_920_000.0,
    2_048_000.0,
    2_400_000.0,
    2_560_000.0,
    3_200_000.0,
];

/// User-facing settings (sent as JSON through `Command::SetDeviceSettings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Tuner gain in dB; `None` = automatic.
    pub gain_db: Option<f32>,
    pub ppm: i32,
    pub bias_tee: bool,
    pub digital_agc: bool,
    /// R820T/R828D PLL dither; off for coherent receivers (phase stays put).
    pub dither: bool,
    /// 0 = off, 1 = I branch, 2 = Q branch (HF on RTL-SDR Blog V3).
    pub direct_sampling: u8,
    /// The tuner's IF filter, Hz (R820T/R828D, E4000); `None` = as wide as the sample rate.
    pub bandwidth_hz: Option<f64>,
    /// Read-only: gains the tuner offers, in dB.
    pub gains_db: Vec<f32>,
    /// Read-only: detected tuner.
    pub tuner: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            gain_db: None,
            ppm: 0,
            bias_tee: false,
            digital_agc: false,
            dither: true,
            direct_sampling: 0,
            bandwidth_hz: None,
            gains_db: calc::GAINS.iter().map(|g| *g as f32 / 10.0).collect(),
            tuner: String::new(),
        }
    }
}

/// Where the stick can tune, Hz: 0.5–28.8 MHz in direct sampling, else the tuner's range as this
/// driver accepts it (an R82xx LO locks 27.66–1770 MHz, so with the smallest IF, 1.45 MHz, it
/// reaches 26.3–1766 MHz at every sample rate; RTL-SDR Blog V4 sticks convert HF up from 0.5 MHz;
/// an FC2580 receives 146–308 and 438–924 MHz: on a real stick nothing came in at 100 MHz, at
/// 392 MHz or at 1090 MHz). `tuner` as in [`Settings::tuner`]; empty when the tuner is unknown.
pub fn frequency_ranges(tuner: &str, blog: bool, direct_sampling: u8) -> Vec<(f64, f64)> {
    if direct_sampling != 0 {
        return vec![(0.5e6, 28.8e6)];
    }
    match tuner {
        "R820T" | "R828D" if blog => vec![(0.5e6, 1766e6)],
        "R820T" | "R828D" => vec![(26.3e6, 1766e6)],
        "E4000" => vec![(50e6, 2200e6)],
        "Fc0012" => vec![(13.5e6, 948.6e6)],
        "Fc0013" => vec![(13.4e6, 1897e6)],
        "Fc2580" => vec![(146e6, 308e6), (438e6, 924e6)],
        _ => Vec::new(),
    }
}

/// The gains a tuner offers, dB, as librtlsdr's `rtlsdr_get_tuner_gains` lists them (none for the
/// FC2580, which has no gain control: the app hides the slider). `tuner` as in [`Settings::tuner`].
pub fn tuner_gains(tuner: &str) -> Vec<f32> {
    let tenths: &[i32] = match tuner {
        "R820T" | "R828D" => &calc::GAINS,
        "E4000" => &e4k::GAINS,
        "Fc0012" => &fc0012::GAINS,
        "Fc0013" => &fc0013::GAINS,
        _ => &[],
    };
    tenths.iter().map(|g| *g as f32 / 10.0).collect()
}

/// 16 transfers of 64 KiB: ~14 ms of samples each at 2.4 MS/s, ~200 ms buffered in total.
const TRANSFERS: usize = 16;
const TRANSFER_LEN: usize = 64 * 1024;

/// "RTL-SDR" (RTL-SDR Blog sticks: with their model) and the serial number.
fn label(manufacturer: Option<&str>, product: Option<&str>, serial: Option<&str>) -> String {
    let name = match (manufacturer, product) {
        (Some("RTLSDRBlog"), Some(p)) => format!("RTL-SDR {p}"),
        _ => "RTL-SDR".to_string(),
    };
    match serial {
        Some(s) if !s.is_empty() => format!("{name} · SN {s}"),
        _ => name,
    }
}

/// After `Rtl::open`: 2.048 MS/s, 100 MHz, automatic gain. Returns the settings to show.
async fn start<U: rtl::Usb>(rtl: &mut rtl::Rtl<U>) -> rtl::Result<Settings> {
    rtl.set_sample_rate(2_048_000.0).await?;
    rtl.set_frequency(100_000_000.0).await?;
    rtl.set_gain(None).await?;
    // §11.3: GPIO 0 keeps its level while powered, so match the settings' "off" after a crash or another app.
    rtl.set_bias_tee(false).await?;
    let mut settings = Settings {
        tuner: format!("{:?}", rtl.tuner),
        direct_sampling: rtl.direct_sampling,
        ..Default::default()
    };
    settings.gains_db = tuner_gains(&settings.tuner);
    Ok(settings)
}

fn check(old: &Settings, new: &Settings) -> Result<()> {
    if !(-1000..=1000).contains(&new.ppm) || new.direct_sampling > 2 {
        return Err(Error::InvalidArgument(
            "ppm must be within ±1000 and direct sampling 0–2".into(),
        ));
    }
    if new.bandwidth_hz.is_some_and(|b| !(200e3..=8e6).contains(&b)) {
        return Err(Error::InvalidArgument("the tuner filter is 0.2–8 MHz".into()));
    }
    // The browser applies settings later, so refuse here what `set_direct_sampling` would.
    if old.tuner == format!("{:?}", rtl::Tuner::Unknown) && new.direct_sampling == 0 {
        return Err(Error::InvalidArgument(
            "no supported tuner was found; this stick only receives in direct sampling (1 or 2)".into(),
        ));
    }
    Ok(())
}

/// Sends what changed from `old` to `new` to the stick.
async fn apply<U: rtl::Usb>(r: &mut rtl::Rtl<U>, old: &Settings, new: &Settings) -> rtl::Result<()> {
    if new.direct_sampling != old.direct_sampling {
        r.set_direct_sampling(new.direct_sampling).await?;
    }
    if new.gain_db != old.gain_db || new.direct_sampling != old.direct_sampling {
        r.set_gain(new.gain_db.map(|g| (g * 10.0).round() as i32))
            .await?;
    }
    if new.ppm != old.ppm {
        r.set_ppm(new.ppm).await?;
    }
    if new.bias_tee != old.bias_tee {
        r.set_bias_tee(new.bias_tee).await?;
    }
    if new.dither != old.dither {
        r.set_dither(new.dither).await?;
    }
    if new.digital_agc != old.digital_agc {
        r.set_digital_agc(new.digital_agc).await?;
    }
    if new.bandwidth_hz != old.bandwidth_hz {
        r.set_bandwidth(new.bandwidth_hz).await?;
    }
    Ok(())
}

/// The new settings, keeping the read-only fields of the old ones.
fn merged(old: &Settings, new: Settings) -> Settings {
    Settings {
        gains_db: old.gains_db.clone(),
        tuner: old.tuner.clone(),
        ..new
    }
}

/// §1.3: unsigned 8-bit I/Q, zero at 127.5. Returns how many samples it wrote.
fn cu8(bytes: &[u8], out: &mut [Complex32]) -> usize {
    let mut n = 0;
    for (s, iq) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *s = sdr_core::iq::decode_cu8(*iq);
        n += 1;
    }
    n
}

pub fn register(reg: &mut Registry) {
    reg.add_device(RtlSdrPlugin);
}

pub struct RtlSdrPlugin;

#[cfg(not(target_arch = "wasm32"))]
pub use native::diagnose;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_usb::block_on;

    pub fn list() -> Vec<(DeviceInfo, nusb::DeviceInfo)> {
        sdr_usb::list(IDS)
            .into_iter()
            .map(|d| {
                let label = label(d.manufacturer_string(), d.product_string(), d.serial_number());
                (
                    DeviceInfo {
                        driver: "rtlsdr".into(),
                        id: sdr_usb::device_id(&d),
                        label,
                    },
                    d,
                )
            })
            .collect()
    }

    /// Markdown lines for `rustsdr diagnose`: which tuner, and if it is not supported, what answers on
    /// the tuner's I2C bus.
    pub fn diagnose(di: &nusb::DeviceInfo) -> String {
        use std::fmt::Write;
        let m = di.manufacturer_string().unwrap_or_default().to_string();
        let p = di.product_string().unwrap_or_default().to_string();
        let open =
            || sdr_usb::open(di).map_err(|e| format!("- Could not open it for probing: {e}\n"));
        let usb = match open() {
            Ok(u) => u,
            Err(e) => return e,
        };
        let mut out = match block_on(rtl::Rtl::open(usb, &m, &p)) {
            Ok(r) if r.tuner == rtl::Tuner::Unknown => "- RTL2832U probe: no known tuner answered; RustSDR can only use it for HF through direct sampling.\n".into(),
            Ok(r) => format!("- RTL2832U probe: tuner {:?}, supported.\n", r.tuner),
            Err(e) => format!("- RTL2832U probe: opening it failed: {e}\n"),
        };
        let usb = match open() {
            Ok(u) => u,
            Err(e) => return out + &e,
        };
        match block_on(rtl::Rtl::probe_i2c(usb, &m, &p)) {
            Err(e) => {
                let _ = writeln!(out, "- I2C scan failed: {e}");
            }
            Ok(scans) => {
                out += "- Chip IDs RustSDR checks (8-bit I2C address, register = value): E4000 0xC8 r02=0x40; FC0013 0xC6 r00=0xA3; FC0012 0xC6 r00=0xA1; \
                        R820T 0x34 r00=0x69 (read back bit-reversed: 0x96); R828D 0x74 r00=0x69; FC2580 0xAC r01&0x7F=0x56 (after the GPIO 4 pulse).\n";
                out += "- Not tuners: 0xA0 is normally the stick's EEPROM (starts 28 32, then VID and PID little-endian), 0x20 the RTL2832U demodulator itself.\n";
                for (scan, when) in scans.iter().zip(["before", "after"]) {
                    let _ = writeln!(
                        out,
                        "- I2C devices behind the demod's repeater, {when} the GPIO 4 reset pulse (pointer set to 0, then 16 bytes read):"
                    );
                    if when == "after" && scan == &scans[0] {
                        out += "  - the same as before\n";
                        continue;
                    }
                    if scan.is_empty() {
                        out += "  - none answered\n";
                    }
                    for (addr, bytes) in scan {
                        let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
                        let _ = writeln!(
                            out,
                            "  - 0x{addr:02X} (7-bit 0x{:02X}): {}",
                            addr >> 1,
                            hex.join(" ")
                        );
                    }
                }
            }
        }
        out
    }

    pub struct RtlDevice {
        pub info: DeviceInfo,
        pub rtl: rtl::Rtl<sdr_usb::Usb>,
        pub bulk: sdr_usb::BulkIn,
        pub pending: Vec<u8>,
        pub pos: usize,
        pub settings: Settings,
        /// Chunks read so far, and how many checks in a row found the stream repeating.
        pub chunks: u64,
        pub stuck: u8,
    }

    pub fn open(info: &DeviceInfo) -> Result<RtlDevice> {
        let (info, di) = list()
            .into_iter()
            .find(|(i, _)| i.id == info.id || info.id.is_empty())
            .ok_or_else(|| Error::NotFound("RTL-SDR not connected".into()))?;
        let usb = sdr_usb::open(&di).map_err(Error::Device)?;
        let bulk = usb
            .bulk_in(0x81, TRANSFERS, TRANSFER_LEN)
            .map_err(Error::Device)?;
        let manufacturer = di.manufacturer_string().unwrap_or_default().to_string();
        let product = di.product_string().unwrap_or_default().to_string();
        let mut rtl =
            block_on(rtl::Rtl::open(usb, &manufacturer, &product)).map_err(Error::Device)?;
        let settings = block_on(start(&mut rtl)).map_err(Error::Device)?;
        Ok(RtlDevice {
            info,
            rtl,
            bulk,
            pending: Vec::new(),
            pos: 0,
            settings,
            chunks: 0,
            stuck: 0,
        })
    }

    impl RtlDevice {
        /// Next chunk of raw bytes from the bulk endpoint.
        pub fn next_bytes(&mut self) -> Result<()> {
            if !self.bulk.is_streaming() {
                block_on(self.rtl.reset_buffer()).map_err(Error::Device)?;
            }
            let chunk = self.bulk.next_chunk().map_err(Error::Device)?;
            // A stick can get stuck replaying one block of samples (seen after being stopped
            // mid-stream); it looks like noise but is not radio. Check about once a second.
            self.chunks += 1;
            if self.chunks.is_multiple_of(64) {
                self.stuck = if super::repeats(chunk) {
                    self.stuck + 1
                } else {
                    0
                };
                if self.stuck >= 2 {
                    return Err(Error::Device("the RTL-SDR keeps sending the same samples over and over instead of radio: unplug it, wait 5 seconds and plug it back in".into()));
                }
            }
            self.pending.clear();
            self.pending.extend_from_slice(chunk);
            self.pos = 0;
            Ok(())
        }
    }

    impl Drop for RtlDevice {
        fn drop(&mut self) {
            self.bulk.stop();
            let _ = block_on(self.rtl.close());
        }
    }
}

/// Hardware DVB-T smoke path: puts the stick's RTL2832U into hardware DVB-T mode on channel centre
/// `f_rf` (Hz) at bandwidth `bw`, then streams its MPEG-TS off the bulk endpoint into `out` until
/// `max_bytes` have been written. The resulting `.ts` plays in VLC/ffplay. FC0013 only. This is a
/// standalone capture, not a `Device` (the chip emits transport stream, not IQ); the live UI/player
/// wiring comes later. HARDWARE-ONLY — there is no way to exercise it without a stick.
#[cfg(not(target_arch = "wasm32"))]
pub fn dvbt_capture(
    info: &DeviceInfo,
    f_rf: f64,
    bw: dvbt::Bandwidth,
    out: &std::path::Path,
    max_bytes: usize,
) -> Result<usize> {
    use std::io::Write;
    let io = |e: std::io::Error| Error::Device(e.to_string());
    let mut dev = native::open(info)?;
    sdr_usb::block_on(dev.rtl.dvbt_configure(f_rf, bw)).map_err(Error::Device)?;
    sdr_usb::block_on(dev.rtl.reset_buffer()).map_err(Error::Device)?;
    let mut file = std::fs::File::create(out).map_err(io)?;
    let mut total = 0;
    while total < max_bytes {
        let chunk = dev.bulk.next_chunk().map_err(Error::Device)?;
        file.write_all(chunk).map_err(io)?;
        total += chunk.len();
    }
    Ok(total)
}

/// Live hardware DVB-T: puts the first connected RTL2832U+FC0013 stick into hardware DVB-T mode on
/// channel centre `f_rf` (Hz) at bandwidth `bw`, then pumps its MPEG-TS into `sink` (e.g. a video
/// player's stdin) until `stop` is set or the sink/stream errors. The caller hands the stick over
/// first (the chip can't do IQ and TS at once); this retries the open for a few seconds while that
/// happens. FC0013 only. HARDWARE-ONLY — untestable without a stick.
#[cfg(not(target_arch = "wasm32"))]
pub fn dvbt_stream(
    f_rf: f64,
    bw: dvbt::Bandwidth,
    sink: &mut dyn std::io::Write,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<()> {
    use std::sync::atomic::Ordering;
    let info = native::list()
        .into_iter()
        .next()
        .map(|(i, _)| i)
        .ok_or_else(|| Error::NotFound("RTL-SDR not connected".into()))?;
    let mut dev = None;
    for _ in 0..25 {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match native::open(&info) {
            Ok(d) => {
                dev = Some(d);
                break;
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(200)),
        }
    }
    let mut dev = dev.ok_or_else(|| Error::Device("RTL-SDR is busy — stop the SDR, then try again".into()))?;
    sdr_usb::block_on(dev.rtl.dvbt_configure(f_rf, bw)).map_err(Error::Device)?;
    sdr_usb::block_on(dev.rtl.reset_buffer()).map_err(Error::Device)?;
    while !stop.load(Ordering::Relaxed) {
        let chunk = dev.bulk.next_chunk().map_err(Error::Device)?;
        sink.write_all(chunk).map_err(|e| Error::Device(e.to_string()))?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
impl DevicePlugin for RtlSdrPlugin {
    fn id(&self) -> &'static str {
        "rtlsdr"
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

/// Browser: "Connect a USB radio…" runs `connect`, which opens and sets up the stick over WebUSB and
/// leaves a task owning the driver. The plugin then hands out that device once.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use sdr_usb::{Link, UsbDevice};
    use std::sync::Mutex;

    /// Samples kept while the app falls behind: ~0.4 s at 2.4 MS/s.
    const BUFFER: usize = 2 << 20;

    pub enum Cmd {
        Start,
        Freq(f64),
        Rate(f64),
        Settings(Box<(Settings, Settings)>),
    }

    pub struct WebRtl {
        info: DeviceInfo,
        link: Link<Cmd>,
        rate: f64,
        freq: f64,
        settings: Settings,
        started: bool,
        bytes: Vec<u8>,
    }

    /// Connected and set up, not opened yet.
    static READY: Mutex<Vec<WebRtl>> = Mutex::new(Vec::new());

    pub fn ready() -> Vec<DeviceInfo> {
        READY.lock().unwrap().iter().map(|d| d.info.clone()).collect()
    }

    pub fn take(id: &str) -> Result<WebRtl> {
        let mut ready = READY.lock().unwrap();
        let i = ready.iter().position(|d| d.info.id == id).ok_or_else(|| {
            Error::NotFound("RTL-SDR not connected: use “Connect a USB radio…” again".into())
        })?;
        Ok(ready.remove(i))
    }

    /// Opens a stick picked with `sdr_usb::request` and runs the same start-up as native.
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
        let (m, p, sn) = (dev.manufacturer_name(), dev.product_name(), dev.serial_number());
        let mut rtl = rtl::Rtl::open(usb, m.as_deref().unwrap_or_default(), p.as_deref().unwrap_or_default()).await?;
        let settings = start(&mut rtl).await?;
        let info = DeviceInfo {
            driver: "rtlsdr".into(),
            id,
            label: label(m.as_deref(), p.as_deref(), sn.as_deref()),
        };
        let link = Link::new(BUFFER);
        let (rate, freq) = (rtl.rate, rtl.freq);
        sdr_usb::spawn(run(dev.clone(), rtl, bulk, link.clone()));
        READY.lock().unwrap().push(WebRtl { info: info.clone(), link, rate, freq, settings, started: false, bytes: Vec::new() });
        Ok(info)
    }

    /// Owns the driver: applies commands in order until the device is dropped, then powers down.
    async fn run(dev: UsbDevice, mut rtl: rtl::Rtl<sdr_usb::Usb>, bulk: sdr_usb::BulkIn, link: Link<Cmd>) {
        let mut bulk = Some(bulk);
        while let Some(cmd) = link.recv().await {
            let r = match cmd {
                Cmd::Start => rtl.reset_buffer().await.map(|()| {
                    if let Some(b) = bulk.take() {
                        b.start(link.clone());
                    }
                }),
                Cmd::Freq(hz) => rtl.set_frequency(hz).await,
                Cmd::Rate(hz) => rtl.set_sample_rate(hz).await.map(drop),
                Cmd::Settings(s) => apply(&mut rtl, &s.0, &s.1).await,
            };
            if let Err(e) = r {
                link.fail(e);
            }
        }
        let _ = rtl.close().await;
        sdr_usb::close(&dev).await;
    }

    impl Drop for WebRtl {
        fn drop(&mut self) {
            self.link.close();
        }
    }

    // shortcut: tuning and settings run after the call returns, so their errors (e.g. a frequency
    // the tuner cannot reach) come back from the next `read` and stop the source; Start resumes.
    impl Device for WebRtl {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.rate = rtl::actual_rate(hz).map_err(Error::InvalidArgument)?;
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
                return Err(Error::Device("the RTL-SDR was disconnected: connect it again".into()));
            }
            if !self.started {
                self.started = true;
                self.link.send(Cmd::Start);
            }
            self.link.take(buf.len() * 2, &mut self.bytes);
            Ok(cu8(&self.bytes, buf))
        }
        fn sample_rates(&self) -> Vec<f64> {
            SAMPLE_RATES.to_vec()
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            // The driver runs in a task here; the label carries the model ("RTL-SDR Blog V4").
            frequency_ranges(&self.settings.tuner, self.info.label.starts_with("RTL-SDR Blog V4"), self.settings.direct_sampling)
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings =
                serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            check(&self.settings, &new)?;
            self.link.send(Cmd::Settings(Box::new((self.settings.clone(), new.clone()))));
            self.settings = merged(&self.settings, new);
            Ok(())
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl DevicePlugin for RtlSdrPlugin {
    fn id(&self) -> &'static str {
        "rtlsdr"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        web::ready()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(web::take(&info.id)?))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Device for native::RtlDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    /// One transfer of 8-bit I/Q pairs.
    fn stale_after_retune(&self) -> usize {
        TRANSFER_LEN / 2
    }
    fn sample_rate(&self) -> f64 {
        self.rtl.rate
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        sdr_usb::block_on(self.rtl.set_sample_rate(hz))
            .map(drop)
            .map_err(Error::InvalidArgument)
    }
    fn frequency(&self) -> f64 {
        self.rtl.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        sdr_usb::block_on(self.rtl.set_frequency(hz)).map_err(Error::InvalidArgument)
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let mut n = 0;
        while n < buf.len() {
            if self.pos + 2 > self.pending.len() {
                self.next_bytes()?;
                continue;
            }
            let take = cu8(&self.pending[self.pos..], &mut buf[n..]);
            n += take;
            self.pos += take * 2;
        }
        Ok(n)
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        frequency_ranges(&format!("{:?}", self.rtl.tuner), self.rtl.model != rtl::Model::Generic, self.rtl.direct_sampling)
    }
    fn sample_rates(&self) -> Vec<f64> {
        SAMPLE_RATES.to_vec()
    }
    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).expect("settings serialize")
    }
    fn set_settings(&mut self, v: Value) -> Result<()> {
        let new: Settings =
            serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        check(&self.settings, &new)?;
        sdr_usb::block_on(apply(&mut self.rtl, &self.settings, &new)).map_err(Error::Device)?;
        self.settings = merged(&self.settings, new);
        Ok(())
    }
}

/// True when the chunk's first 256 bytes come back later in the same chunk at an I/Q boundary.
/// Live samples never repeat that exactly, even at low gain; a constant block is not counted.
#[cfg(not(target_arch = "wasm32"))]
fn repeats(chunk: &[u8]) -> bool {
    const W: usize = 256;
    let Some(head) = chunk.get(..W) else {
        return false;
    };
    if head.iter().all(|b| *b == head[0]) {
        return false;
    }
    // A replayed block repeats after thousands of bytes. A short period is a real tone locked to
    // the stick's own crystal (its spurs) with noise below one step: radio, not a stuck stick.
    const SHORTEST: usize = 1024;
    (2..chunk.len().saturating_sub(W))
        .step_by(2)
        .find(|&i| chunk[i] == head[0] && chunk[i..i + W] == *head)
        .is_some_and(|i| i >= SHORTEST)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod repeat_tests {
    #[test]
    fn finds_a_replayed_block_only() {
        let mut x = 12345u32;
        let mut noise = || {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (127 + (x >> 16) % 3) as u8 // weak, low-gain style samples: 127..=129
        };
        let live: Vec<u8> = (0..65_536).map(|_| noise()).collect();
        assert!(!super::repeats(&live));
        let block: Vec<u8> = live[..3760].to_vec();
        let stuck: Vec<u8> = block.iter().cycle().take(65_536).copied().collect();
        assert!(super::repeats(&stuck));
        assert!(!super::repeats(&[127u8; 65_536]));
        // A clean tone at an exact fraction of the sample rate (a crystal spur): a short period.
        let tone: Vec<u8> = (0..32_768)
            .flat_map(|n| {
                let p = std::f64::consts::TAU * n as f64 / 9.0;
                [(127.5 + 60.0 * p.cos()) as u8, (127.5 + 60.0 * p.sin()) as u8]
            })
            .collect();
        assert!(!super::repeats(&tone));
    }
}

/// Native and browser run these same steps over their own transport; the recording fake stands in for both.
#[cfg(test)]
mod shared_tests {
    use super::*;
    use rtl::tests::FakeUsb;

    #[test]
    fn start_then_only_changed_settings_reach_the_stick() {
        let mut rtl = pollster::block_on(rtl::Rtl::open(FakeUsb::default(), "Realtek", "RTL2838UHIDIR")).unwrap();
        let s = pollster::block_on(start(&mut rtl)).unwrap();
        assert_eq!((s.tuner.as_str(), rtl.rate, rtl.freq), ("R820T", 2_048_000.0, 100e6));
        assert_eq!(rtl::actual_rate(2_048_000.0), Ok(rtl.rate));
        assert!(rtl.usb_mut().writes.contains(&(0x3001, 0x0210, vec![0x00])), "bias tee off at start");
        rtl.usb_mut().writes.clear();
        pollster::block_on(apply(&mut rtl, &s, &s)).unwrap();
        assert!(rtl.usb_mut().writes.is_empty());
        let new = Settings { bias_tee: true, ..s.clone() };
        pollster::block_on(apply(&mut rtl, &s, &new)).unwrap();
        // §10.3: GPIO 0 as output, then high; nothing else.
        assert_eq!(rtl.usb_mut().writes, [(0x3004, 0x0210, vec![0x00]), (0x3003, 0x0210, vec![0x01]), (0x3001, 0x0210, vec![0x01])]);
        assert_eq!(merged(&s, Settings { tuner: String::new(), ..new }).tuner, "R820T");
        assert!(check(&s, &Settings { ppm: 2000, ..s.clone() }).is_err());
        assert!(check(&s, &Settings { bandwidth_hz: Some(20e6), ..s.clone() }).is_err());
        assert!(check(&s, &Settings { bandwidth_hz: Some(1.5e6), ..s.clone() }).is_ok());
        let unknown = Settings { tuner: "Unknown".into(), direct_sampling: 1, ..s.clone() };
        assert!(check(&unknown, &Settings { direct_sampling: 0, ..s }).is_err());
    }

    /// librtlsdr's `rtlsdr_get_tuner_gains` lists, also what an rtl_tcp client offers.
    #[test]
    fn gains_per_tuner() {
        let len = |t| tuner_gains(t).len();
        assert_eq!([len("R820T"), len("E4000"), len("Fc0012"), len("Fc0013"), len("Fc2580"), len("Unknown")], [29, 14, 5, 23, 0, 0]);
        assert_eq!((tuner_gains("E4000")[13], tuner_gains("Fc0012")[0]), (42.0, -9.9));
    }

    #[test]
    fn cu8_centres_on_127_5() {
        let mut out = [Complex32::default(); 4];
        assert_eq!(cu8(&[0, 255, 127, 128, 9], &mut out), 2);
        assert_eq!(out[0], Complex32::new(-1.0, 1.0));
        assert!(out[1].re < 0.0 && out[1].im > 0.0);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    /// Run with the dongle plugged in: `cargo test -p sdr-dev-rtlsdr -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_dongle_streams_without_drops() {
        use sdr_core::Complex32;
        use sdr_plugin_api::DevicePlugin;
        let plugin = super::RtlSdrPlugin;
        let list = plugin.enumerate();
        println!("found: {list:?}");
        let mut dev = plugin
            .open(list.first().expect("plug in an RTL-SDR"))
            .unwrap();
        println!("tuner: {}", dev.settings()["tuner"]);
        dev.set_frequency(100e6).unwrap();
        let rate = dev.sample_rate();
        let mut buf = vec![Complex32::default(); (rate / 10.0) as usize];
        let t = std::time::Instant::now();
        let mut total = 0;
        let mut power = 0.0;
        while t.elapsed().as_secs_f64() < 3.0 {
            total += dev.read(&mut buf).unwrap();
            power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
        }
        let achieved = total as f64 / t.elapsed().as_secs_f64();
        println!("rate {rate} S/s, received {achieved:.0} S/s, mean power {power:.4}");
        assert!(
            achieved > rate * 0.97,
            "dropped samples: {achieved} < {rate}"
        );
        assert!(power > 1e-5, "all zeros?");
    }

    /// Run with an RTL2832U + FC0013 stick on a live DVB-T transmitter, picking a multiplex in your
    /// area (defaults to 474 MHz / 8 MHz):
    /// `RUSTSDR_DVBT_HZ=482000000 RUSTSDR_DVBT_BW=8 cargo test -p sdr-dev-rtlsdr dvbt_capture_to_file -- --ignored --nocapture`.
    /// Then play the written `.ts` in VLC.
    #[test]
    #[ignore]
    fn dvbt_capture_to_file() {
        use sdr_plugin_api::DevicePlugin;
        let hz = std::env::var("RUSTSDR_DVBT_HZ").ok().and_then(|s| s.parse().ok()).unwrap_or(474e6);
        let bw = match std::env::var("RUSTSDR_DVBT_BW").as_deref() {
            Ok("6") => super::dvbt::Bandwidth::B6,
            Ok("7") => super::dvbt::Bandwidth::B7,
            _ => super::dvbt::Bandwidth::B8,
        };
        let list = super::RtlSdrPlugin.enumerate();
        let info = list.first().expect("plug in an RTL-SDR (FC0013)");
        let path = std::env::temp_dir().join("rustsdr-dvbt.ts");
        println!("capturing {hz} Hz, {bw:?} -> {}", path.display());
        let n = super::dvbt_capture(info, hz, bw, &path, 4 << 20).unwrap();
        println!("wrote {n} bytes");
        let data = std::fs::read(&path).unwrap();
        assert!(data.contains(&0x47), "no MPEG-TS sync byte (0x47) — no lock?");
    }
}
