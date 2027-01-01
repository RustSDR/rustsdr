//! Domain layer. Everything else depends on this crate; it depends on nothing in the app.

pub mod iq;
pub mod tx;
use serde::{Deserialize, Serialize};
use std::fmt;

pub use num_complex::Complex32;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Device(String),
    InvalidArgument(String),
    NotFound(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Device(m) => write!(f, "device error: {m}"),
            Error::InvalidArgument(m) => write!(f, "invalid argument: {m}"),
            Error::NotFound(m) => write!(f, "not found: {m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// Id of the device plugin that can open it, e.g. "rtlsdr".
    pub driver: String,
    /// Driver-specific id (serial number, path, url).
    pub id: String,
    pub label: String,
}

/// Port: a receiving SDR device. Implemented by device plugins (adapters).
pub trait Device: Send {
    fn info(&self) -> &DeviceInfo;
    fn sample_rate(&self) -> f64;
    fn set_sample_rate(&mut self, hz: f64) -> Result<()>;
    fn frequency(&self) -> f64;
    fn set_frequency(&mut self, hz: f64) -> Result<()>;
    /// Fill `buf` with IQ samples; returns how many were written.
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize>;
    /// Samples a read may still return from before the last retune: the USB transfer the driver
    /// was filling when it retuned. A sweep throws them away (and what arrived while retuning).
    fn stale_after_retune(&self) -> usize {
        0
    }
    /// Sample rates the user can choose from; empty means fixed.
    fn sample_rates(&self) -> Vec<f64> {
        Vec::new()
    }
    /// Driver-specific settings (gain, ppm, bias tee, …) as JSON; `Null` if none.
    fn settings(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
    fn set_settings(&mut self, _settings: serde_json::Value) -> Result<()> {
        Err(Error::InvalidArgument("this device has no settings".into()))
    }
    /// Where it can tune, Hz, lowest first (several for a tuner with gaps, and they can change
    /// with its settings, e.g. direct sampling); empty if not known.
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        Vec::new()
    }
    /// Samples in one block of a firmware sweep (the HackRF's), 0 if the radio has none: a sweep
    /// then retunes it hop by hop.
    fn sweep_block(&self) -> usize {
        0
    }
    /// Starts a firmware sweep: the radio steps itself through `first_hz + k * step_hz` for
    /// `k in 0..hops`, `blocks` blocks at each, and starts over. It may round to whole hertz.
    fn start_sweep(&mut self, _first_hz: f64, _step_hz: f64, _hops: usize, _blocks: usize) -> Result<()> {
        Err(Error::InvalidArgument("this radio has no firmware sweep".into()))
    }
    /// The next block of a running firmware sweep into `buf` (at least [`Device::sweep_block`]
    /// long): its centre frequency, Hz. May belong to a step past the last hop.
    fn read_sweep(&mut self, _buf: &mut [Complex32]) -> Result<f64> {
        Err(Error::InvalidArgument("this radio has no firmware sweep".into()))
    }
    /// Ends a firmware sweep: back to plain reception at [`Device::frequency`]. Reading or
    /// retuning also ends it.
    fn stop_sweep(&mut self) -> Result<()> {
        Ok(())
    }
    /// Hardware DVB-T: switch to the radio's own DVB-T demodulator on channel centre `hz` (Hz) at
    /// `bw_mhz` MHz (6, 7 or 8). After this the radio yields MPEG-TS bytes through
    /// [`Device::read_ts`] instead of IQ. Only an RTL2832U with an FC0013 tuner supports it.
    fn dvbt_configure(&mut self, _hz: f64, _bw_mhz: u8) -> Result<()> {
        Err(Error::InvalidArgument("this radio has no hardware DVB-T mode".into()))
    }
    /// Appends one block of MPEG-TS from hardware DVB-T mode to `out`; returns the bytes added.
    fn read_ts(&mut self, _out: &mut Vec<u8>) -> Result<usize> {
        Err(Error::InvalidArgument("this radio has no hardware DVB-T mode".into()))
    }
}

/// RustSDR's per-user settings folder, the same for the app and the command line; `rustsdr-NAME` for
/// a named app instance (`sdr-app --instance NAME`).
pub fn config_dir(instance: Option<&str>) -> Option<std::path::PathBuf> {
    let home = std::env::home_dir()?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(Into::into).unwrap_or(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(Into::into).unwrap_or(home.join(".config"))
    };
    Some(base.join(instance.map_or_else(|| "rustsdr".to_string(), |n| format!("rustsdr-{n}"))))
}

/// "4.625 MHz", "12.5 kHz", "300 Hz": as few digits as the value needs.
pub fn format_hz(hz: f64) -> String {
    let (v, unit) = match hz.abs() {
        a if a >= 1e9 => (hz / 1e9, "GHz"),
        a if a >= 1e6 => (hz / 1e6, "MHz"),
        a if a >= 1e3 => (hz / 1e3, "kHz"),
        _ => (hz, "Hz"),
    };
    let s = format!("{v:.6}");
    format!("{} {unit}", s.trim_end_matches('0').trim_end_matches('.'))
}

/// "26.3–1766 MHz", "0.5–28.8 and 26.3–1766 MHz".
pub fn describe_ranges(ranges: &[(f64, f64)]) -> String {
    let mhz = |hz: f64| format!("{}", (hz / 1e3).round() / 1e3);
    let parts: Vec<String> = ranges.iter().map(|&(lo, hi)| format!("{}–{}", mhz(lo), mhz(hi))).collect();
    match parts.split_last() {
        None => String::new(),
        Some((last, [])) => format!("{last} MHz"),
        Some((last, rest)) => format!("{} and {last} MHz", rest.join(", ")),
    }
}

/// Whether `dev` can tune to `hz`; if not, an error that says its range. Unknown ranges pass.
pub fn check_frequency(dev: &dyn Device, hz: f64) -> Result<()> {
    let r = dev.frequency_ranges();
    if r.is_empty() || r.iter().any(|&(lo, hi)| (lo..=hi).contains(&hz)) {
        return Ok(());
    }
    Err(Error::InvalidArgument(format!(
        "{} MHz is not possible on {}: it receives {}",
        (hz / 1e3).round() / 1e3,
        if dev.info().label.is_empty() { "this radio" } else { &dev.info().label },
        describe_ranges(&r)
    )))
}

/// A narrow receiver, as it describes itself in `settings()["narrow"]`: a radio whose IQ is only
/// its own few kHz of audio (the ATS-Mini), which tunes in its own time and has its own signal
/// meter. Tools that need a wide view of the band step its dial instead, or are off. It takes
/// the write-only `{"narrow": {"set_mode": "USB"}}` (LSB, USB, AM or FM; null: each band's usual
/// mode), which its later tunes keep. Its settings may also say its `"mode"` now and
/// `"demodulated": true` (its IQ is sound it demodulated itself: receivers play it as it comes).
#[derive(Clone, Debug, PartialEq)]
pub struct Narrow {
    /// The part of the IQ that is real, relative to the dial, Hz: 0 to 3000 in USB, −3000 to 0 in LSB.
    pub passband_hz: (f64, f64),
    /// Still on its way to the dial (or mode) last asked for.
    pub tuning: bool,
    /// It can be tuned from here; `false`: its dial is set by hand (the remote does not answer).
    pub tunable: bool,
    /// Its signal meter (the ATS-Mini: RSSI, dBµV) and signal-to-noise ratio, dB.
    pub level_db: Option<f64>,
    pub snr_db: Option<f64>,
}

impl Narrow {
    /// Seconds a narrow radio may take to arrive at a dial before a tool gives up on it.
    pub const ARRIVE_S: f64 = 20.0;
    /// Seconds after it arrived while its audio from before still drains (sound card, filters).
    pub const SETTLE_S: f64 = 0.5;

    /// The description in a device's settings (`settings()["narrow"]`), if it has one.
    pub fn of(settings: &serde_json::Value) -> Option<Narrow> {
        let n = settings.get("narrow")?;
        let pb = n["passband_hz"].as_array()?;
        let (lo, hi) = (pb.first()?.as_f64()?, pb.get(1)?.as_f64()?);
        (hi > lo).then(|| Narrow { passband_hz: (lo, hi), tuning: n["tuning"] == true, tunable: n["tunable"] != false, level_db: n["level_db"].as_f64(), snr_db: n["snr_db"].as_f64() })
    }

    pub fn width(&self) -> f64 {
        self.passband_hz.1 - self.passband_hz.0
    }
}

/// Decorator: refuses a frequency the radio cannot tune to before the radio is touched (some
/// drivers drop the stream on a failed tune), with an error that says its range. The second
/// field is "no limits": the device setting `{"no_limits": true}` lets every frequency through
/// to the driver (many tuners work past their stated range).
pub struct InRange(pub Box<dyn Device>, pub bool);

impl Device for InRange {
    fn info(&self) -> &DeviceInfo {
        self.0.info()
    }
    fn sample_rate(&self) -> f64 {
        self.0.sample_rate()
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        self.0.set_sample_rate(hz)
    }
    fn frequency(&self) -> f64 {
        self.0.frequency()
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        if !self.1 {
            check_frequency(&*self.0, hz)?;
        }
        self.0.set_frequency(hz)
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.0.read(buf)
    }
    fn dvbt_configure(&mut self, hz: f64, bw_mhz: u8) -> Result<()> {
        self.0.dvbt_configure(hz, bw_mhz)
    }
    fn read_ts(&mut self, out: &mut Vec<u8>) -> Result<usize> {
        self.0.read_ts(out)
    }
    fn sample_rates(&self) -> Vec<f64> {
        self.0.sample_rates()
    }
    fn settings(&self) -> serde_json::Value {
        self.0.settings()
    }
    fn set_settings(&mut self, mut settings: serde_json::Value) -> Result<()> {
        if let Some(m) = settings.as_object_mut()
            && let Some(v) = m.remove("no_limits")
        {
            self.1 = v.as_bool().unwrap_or(false);
            if m.is_empty() {
                return Ok(());
            }
        }
        self.0.set_settings(settings)
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        self.0.frequency_ranges()
    }
    fn stale_after_retune(&self) -> usize {
        self.0.stale_after_retune()
    }
    fn sweep_block(&self) -> usize {
        self.0.sweep_block()
    }
    fn start_sweep(&mut self, first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> Result<()> {
        if !self.1 {
            check_frequency(&*self.0, first_hz)?;
            check_frequency(&*self.0, first_hz + (hops.max(1) - 1) as f64 * step_hz)?;
        }
        self.0.start_sweep(first_hz, step_hz, hops, blocks)
    }
    fn read_sweep(&mut self, buf: &mut [Complex32]) -> Result<f64> {
        self.0.read_sweep(buf)
    }
    fn stop_sweep(&mut self) -> Result<()> {
        self.0.stop_sweep()
    }
}

/// Port: N phase-coherent receivers on one clock (KrakenSDR, clock-shared RTL-SDRs), for passive
/// radar and direction finding. Separate from `Device`, which stays single-channel.
pub trait MultiDevice: Send {
    fn channels(&self) -> usize;
    fn sample_rate(&self) -> f64;
    fn frequency(&self) -> f64;
    /// Retunes every channel (and recalibrates, so alignment holds after the PLLs relock).
    fn set_frequency(&mut self, hz: f64) -> Result<()>;
    /// Fills every `bufs[c]` (all the same length) with samples taken at the same instants,
    /// sample-aligned and phase-corrected to channel 0; returns how many per channel.
    fn read(&mut self, bufs: &mut [&mut [Complex32]]) -> Result<usize>;
    /// Per-channel sample offset, phase and coherence as JSON; `Null` if not calibrated.
    fn calibration(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
}

/// Decoded output from a plugin, e.g. an ADS-B frame or a JS8 message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginEvent {
    /// Channel instance id that produced it.
    pub source: u32,
    pub kind: String,
    pub payload: serde_json::Value,
}

/// Frontend → session. The same enum is used by the egui UI, the REST API and the web-worker boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// Ask every device plugin what it can see; answered with `Event::Devices`.
    ListDevices,
    OpenDevice {
        driver: String,
        id: String,
    },
    CloseDevice,
    /// Start or stop pulling samples from the device.
    SetRunning(bool),
    SetFrequency {
        hz: f64,
    },
    SetSampleRate {
        hz: f64,
    },
    AddChannel {
        plugin: String,
        offset_hz: f64,
        settings: serde_json::Value,
    },
    RemoveChannel {
        id: u32,
    },
    SetChannelOffset {
        id: u32,
        offset_hz: f64,
    },
    SetChannelSettings {
        id: u32,
        settings: serde_json::Value,
    },
    SetFftSize(usize),
    SetDeviceSettings(serde_json::Value),
    /// How the spectrum frames are made: window, overlap, frame rate and how FFTs combine.
    SetSpectrumOptions(SpectrumOptions),
}

/// FFT window of the spectrum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FftWindow {
    #[default]
    BlackmanHarris,
    Hann,
    Hamming,
    Blackman,
    FlatTop,
    Rectangular,
}

impl FftWindow {
    pub const ALL: [FftWindow; 6] = [Self::BlackmanHarris, Self::Hann, Self::Hamming, Self::Blackman, Self::FlatTop, Self::Rectangular];

    /// Cosine-sum terms a0, a1, … of w(x) = a0 − a1 cos x + a2 cos 2x − …
    pub fn cosine_terms(self) -> &'static [f64] {
        match self {
            Self::BlackmanHarris => &[0.35875, 0.48829, 0.14128, 0.01168],
            Self::Hann => &[0.5, 0.5],
            Self::Hamming => &[0.54, 0.46],
            Self::Blackman => &[0.42, 0.5, 0.08],
            Self::FlatTop => &[0.21557895, 0.41663158, 0.277263158, 0.083578947, 0.006947368],
            Self::Rectangular => &[1.0],
        }
    }
}

/// How the FFTs taken between two spectrum frames make the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrameCombine {
    /// Only the newest FFT (the least work).
    #[default]
    Latest,
    /// The mean power of all of them: smoother noise.
    Mean,
    /// The highest power of all of them: short bursts between frames stay visible.
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpectrumOptions {
    pub window: FftWindow,
    /// Share of each FFT that overlaps the one before, 0 to 0.9.
    pub overlap: f32,
    /// Frames per second, 1 to 60.
    pub fps: f32,
    pub combine: FrameCombine,
}

impl Default for SpectrumOptions {
    fn default() -> Self {
        Self { window: FftWindow::BlackmanHarris, overlap: 0.0, fps: 25.0, combine: FrameCombine::Latest }
    }
}

/// Session → frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Devices(Vec<DeviceInfo>),
    DeviceOpened(DeviceInfo),
    DeviceClosed,
    Running(bool),
    /// What the open device offers: selectable sample rates, its current settings, and where it
    /// can tune (Hz; empty if not known).
    DeviceCaps {
        sample_rates: Vec<f64>,
        settings: serde_json::Value,
        #[serde(default)]
        frequency_ranges: Vec<(f64, f64)>,
    },
    FrequencyChanged {
        hz: f64,
    },
    SampleRateChanged {
        hz: f64,
    },
    ChannelAdded {
        id: u32,
        plugin: String,
        offset_hz: f64,
        settings: serde_json::Value,
    },
    ChannelOffset {
        id: u32,
        offset_hz: f64,
    },
    ChannelRemoved {
        id: u32,
    },
    ChannelSettings {
        id: u32,
        settings: serde_json::Value,
    },
    Plugin(PluginEvent),
    /// How hard the radio's converter is driven, about twice a second: its strongest sample in dBFS
    /// (0 = full scale) and the share of samples at full scale (clipped: the gain is too high).
    InputLevel {
        peak_dbfs: f32,
        clipped: f32,
    },
    /// Power spectrum in dB across the device bandwidth, lowest frequency first.
    Spectrum {
        center_hz: f64,
        sample_rate: f64,
        db: Vec<f32>,
    },
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_narrow_radio_describes_itself() {
        let s = json!({ "live": true, "narrow": { "passband_hz": [-3000.0, 0.0], "tuning": true, "level_db": 21, "snr_db": null } });
        let n = Narrow::of(&s).unwrap();
        assert_eq!((n.passband_hz, n.tuning, n.tunable, n.level_db, n.snr_db, n.width()), ((-3000.0, 0.0), true, true, Some(21.0), None, 3000.0));
        assert!(!Narrow::of(&json!({ "narrow": { "passband_hz": [0, 3000], "tunable": false } })).unwrap().tunable);
        // A wideband radio, or a passband that makes no sense.
        assert_eq!(Narrow::of(&json!({ "gain": 30 })), None);
        assert_eq!(Narrow::of(&json!({ "narrow": { "passband_hz": [3000.0, 0.0] } })), None);
        assert_eq!(Narrow::of(&serde_json::Value::Null), None);
    }
}
