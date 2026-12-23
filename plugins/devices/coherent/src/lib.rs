//! Several RTL-SDRs on one clock as one multi-channel receiver (`sdr_core::MultiDevice`).
//!
//! Two modes:
//! - **coherent**: every channel on the same frequency, sample-aligned and phase-corrected to
//!   channel 0 (passive radar, direction finding);
//! - **synchronised**: channels are sample-aligned on a common sync signal, then each retunes to
//!   its own frequency and gain (wide coverage, uplink + downlink); phases are not meaningful.
//!
//! Alignment: tune every channel to the sync frequency, switch the KrakenSDR noise source on (or,
//! without one, use a strong broadcast signal there), cross-correlate each channel with channel 0
//! (`align::estimate`), drop samples to cancel the integer delays, then retune. Calibration runs at
//! open, after every retune, on request, and after a read stall long enough to overflow the USB
//! buffers. Sources and hardware facts: docs/specs/radar.md.

pub mod align;
pub mod synth;
pub mod transfer;

pub use align::{Estimate, Stability, estimate, estimate_each, stability};
use sdr_core::{Complex32, Device, DeviceInfo, Error, MultiDevice, Result};
use sdr_plugin_api::DevicePlugin;
use serde::Serialize;
use std::time::Instant;

/// KrakenSDR tuners' EEPROM serial numbers, CH0..CH4 (KrakenSDR wiki, troubleshooting page).
pub const KRAKEN_SERIALS: [&str; 5] = ["1000", "1001", "1002", "1003", "1004"];

/// Samples per channel cross-correlated per calibration step (~55 ms at 2.4 MS/s).
pub const CAL_LEN: usize = 1 << 17;

/// Samples still queued in the RTL-SDR driver's USB transfers (16 × 64 KiB of 8-bit I/Q); after a
/// retune or noise-source switch these are stale and are read past.
const USB_QUEUE: usize = 16 * 64 * 1024 / 2;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Coherent,
    Synchronised,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Device ids (serials, or `usbB-P` port ids from `rustsdr devices`); channel 0 first.
    pub ids: Vec<String>,
    pub rate: f64,
    /// One frequency (coherent) or one per channel (synchronised).
    pub freqs: Vec<f64>,
    /// Tuner gain in dB (`None` = auto): one for all channels, or one per channel.
    pub gains: Vec<Option<f32>>,
    /// Where to align when not on the working frequency, e.g. a DVB-T, DAB or GSM downlink.
    pub sync_hz: Option<f64>,
    /// Id of the tuner whose GPIO 0 switches the noise source (KrakenSDR).
    pub noise: Option<String>,
}

impl Config {
    /// "kraken" (the five KrakenSDR tuners, noise source on) or a comma-separated id list.
    pub fn parse_ids(spec: &str) -> (Vec<String>, Option<String>) {
        if spec.eq_ignore_ascii_case("kraken") {
            // shortcut: the KrakenSDR docs say GPIO 0 drives the noise source but not on which of the five RTL2832Us; we assume CH0 (serial 1000). If calibration reports no coherence on a KrakenSDR, try `noise=<other serial>` per channel.
            (
                KRAKEN_SERIALS.map(String::from).to_vec(),
                Some(KRAKEN_SERIALS[0].into()),
            )
        } else {
            (
                spec.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                None,
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChannelCal {
    pub id: String,
    pub frequency: f64,
    /// Samples dropped from this channel's stream at calibration to line it up.
    pub skipped: usize,
    /// Measured against channel 0 after alignment (delay should be 0).
    pub check: Estimate,
    /// Phase correction applied in coherent mode, radians.
    pub phase_rad: f32,
}

pub struct Coherent {
    devs: Vec<Box<dyn Device>>,
    ids: Vec<String>,
    mode: Mode,
    freqs: Vec<f64>,
    sync_hz: Option<f64>,
    noise: Option<usize>,
    cal: Vec<ChannelCal>,
    rot: Vec<Complex32>,
    /// Samples per channel per estimate (tests use fewer).
    pub cal_len: usize,
    /// A read gap longer than this means the USB queue overflowed: recalibrate. `None` = never.
    pub stall_s: Option<f64>,
    last_read: Option<Instant>,
    /// Calibrations triggered by read stalls.
    pub resyncs: u32,
}

/// Opens and calibrates real RTL-SDRs.
pub fn open(cfg: &Config) -> Result<Coherent> {
    let plugin = sdr_dev_rtlsdr::RtlSdrPlugin;
    let mut devs = Vec::new();
    for (c, id) in cfg.ids.iter().enumerate() {
        let info = DeviceInfo {
            driver: "rtlsdr".into(),
            id: id.clone(),
            label: String::new(),
        };
        let mut d = plugin
            .open(&info)
            .map_err(|e| Error::Device(format!("{id}: {e}")))?;
        if d.info().id != *id {
            return Err(Error::NotFound(format!("RTL-SDR {id} is not connected")));
        }
        d.set_sample_rate(cfg.rate)?;
        let gain = cfg.gains.get(c).or(cfg.gains.first()).copied().flatten();
        let mut s = d.settings();
        s["gain_db"] = serde_json::json!(gain);
        s["dither"] = false.into(); // with dither on, the phase between sticks drifts (Feng et al., URSI)
        d.set_settings(s)?;
        devs.push(d);
    }
    let noise = cfg.noise.as_ref().map(|n| {
        cfg.ids.iter().position(|i| i == n).ok_or_else(|| {
            Error::InvalidArgument(format!("noise-source tuner {n} is not in the channel list"))
        })
    });
    let mut c = Coherent::new(devs, cfg.freqs.clone(), cfg.sync_hz, noise.transpose()?)?;
    // 16 × 64 KiB transfers hold ~220 ms at 2.4 MS/s; allow most of it.
    c.stall_s = Some(0.15 * 2.4e6 / cfg.rate);
    c.calibrate()?;
    Ok(c)
}

impl Coherent {
    /// Wraps already-open devices at a common sample rate. Call `calibrate` before reading.
    pub fn new(
        devs: Vec<Box<dyn Device>>,
        freqs: Vec<f64>,
        sync_hz: Option<f64>,
        noise: Option<usize>,
    ) -> Result<Self> {
        let n = devs.len();
        if n < 2 {
            return Err(Error::InvalidArgument(
                "a coherent receiver needs at least two channels".into(),
            ));
        }
        let mode = match freqs.len() {
            1 => Mode::Coherent,
            k if k == n => Mode::Synchronised,
            _ => {
                return Err(Error::InvalidArgument(format!(
                    "give one frequency, or one per channel ({n})"
                )));
            }
        };
        if devs
            .iter()
            .any(|d| d.sample_rate() != devs[0].sample_rate())
        {
            return Err(Error::InvalidArgument(
                "all channels need the same sample rate".into(),
            ));
        }
        let ids = devs.iter().map(|d| d.info().id.clone()).collect();
        Ok(Self {
            devs,
            ids,
            mode,
            freqs,
            sync_hz,
            noise,
            cal: Vec::new(),
            rot: vec![Complex32::new(1.0, 0.0); n],
            cal_len: CAL_LEN,
            stall_s: None,
            last_read: None,
            resyncs: 0,
        })
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn frequencies(&self) -> Vec<f64> {
        self.devs.iter().map(|d| d.frequency()).collect()
    }

    pub fn calibration_state(&self) -> &[ChannelCal] {
        &self.cal
    }

    fn target(&self, c: usize) -> f64 {
        self.freqs[if self.mode == Mode::Coherent { 0 } else { c }]
    }

    fn set_noise(&mut self, on: bool) -> Result<()> {
        if let Some(k) = self.noise {
            // GPIO 0 is the RTL driver's bias-tee pin; on a KrakenSDR it switches the noise source.
            let mut s = self.devs[k].settings();
            s["bias_tee"] = on.into();
            self.devs[k].set_settings(s)?;
        }
        Ok(())
    }

    /// Reads `n` samples from channel `c` without alignment or correction.
    fn raw(&mut self, c: usize, n: usize) -> Result<Vec<Complex32>> {
        let mut v = vec![Complex32::default(); n];
        let mut got = 0;
        while got < n {
            let k = self.devs[c].read(&mut v[got..])?;
            if k == 0 {
                return Err(Error::Device(format!(
                    "channel {c} stopped delivering samples"
                )));
            }
            got += k;
        }
        Ok(v)
    }

    /// Reads past stale samples after a retune or noise-source switch, on every channel alike.
    fn settle(&mut self) -> Result<()> {
        let n = USB_QUEUE + (self.devs[0].sample_rate() / 20.0) as usize;
        for c in 0..self.devs.len() {
            self.raw(c, n)?;
        }
        Ok(())
    }

    fn tune(&mut self, f: impl Fn(&Self, usize) -> f64) -> Result<bool> {
        let mut changed = false;
        for c in 0..self.devs.len() {
            let hz = f(self, c);
            if self.devs[c].frequency() != hz {
                self.devs[c].set_frequency(hz)?;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// Estimates every channel against channel 0 on the aligned (uncorrected) stream, with the
    /// noise source on if there is one, else on the on-air signal (`rustsdr test --coherent`).
    pub fn measure(&mut self) -> Result<Vec<Estimate>> {
        if self.noise.is_none() {
            return self.estimate_all();
        }
        self.set_noise(true)?;
        self.settle()?;
        let est = self.estimate_all();
        self.set_noise(false)?;
        self.settle()?;
        est
    }

    fn estimate_all(&mut self) -> Result<Vec<Estimate>> {
        let blocks: Vec<_> = (0..self.devs.len())
            .map(|c| self.raw(c, self.cal_len))
            .collect::<Result<_>>()?;
        let all: Vec<&[Complex32]> = blocks.iter().map(|b| b.as_slice()).collect();
        Ok(estimate_each(&blocks[0], &all))
    }

    /// Sync-then-retune; see the module docs. Returns the per-channel result.
    pub fn calibrate(&mut self) -> Result<&[ChannelCal]> {
        let sync = self.sync_hz.unwrap_or(self.freqs[0]);
        self.tune(|_, _| sync)?;
        self.set_noise(true)?;
        self.settle()?;
        let raw: Vec<_> = (0..self.devs.len())
            .map(|c| self.raw(c, self.cal_len))
            .collect::<Result<_>>()?;
        let all: Vec<&[Complex32]> = raw.iter().map(|b| b.as_slice()).collect();
        let delays: Vec<isize> = estimate_each(&raw[0], &all).iter().map(|e| e.delay).collect();
        let first = *delays.iter().min().expect("channels");
        let skipped: Vec<usize> = delays.iter().map(|d| (d - first) as usize).collect();
        for (c, &k) in skipped.iter().enumerate() {
            self.raw(c, k)?;
        }
        let mut check = self.estimate_all()?;
        if self.tune(|s, c| s.target(c))? {
            self.settle()?;
            if self.mode == Mode::Coherent {
                // The tuner PLLs relocked: phases changed, delays did not.
                check = self.estimate_all()?;
            }
        }
        self.set_noise(false)?;
        if self.noise.is_some() {
            self.settle()?;
        }
        let coherent = self.mode == Mode::Coherent;
        self.rot = check
            .iter()
            .map(|e| {
                if coherent {
                    Complex32::from_polar(1.0, -e.phase_rad)
                } else {
                    Complex32::new(1.0, 0.0)
                }
            })
            .collect();
        self.cal = (0..self.devs.len())
            .map(|c| ChannelCal {
                id: self.ids[c].clone(),
                frequency: self.devs[c].frequency(),
                skipped: skipped[c],
                check: check[c],
                phase_rad: if coherent { check[c].phase_rad } else { 0.0 },
            })
            .collect();
        self.last_read = None;
        Ok(&self.cal)
    }

    /// Synchronised mode: new per-channel frequencies (recalibrates).
    pub fn set_frequencies(&mut self, freqs: Vec<f64>) -> Result<()> {
        if freqs.len() != self.devs.len() {
            return Err(Error::InvalidArgument("one frequency per channel".into()));
        }
        self.freqs = freqs;
        self.mode = Mode::Synchronised;
        self.calibrate().map(drop)
    }
}

impl MultiDevice for Coherent {
    fn channels(&self) -> usize {
        self.devs.len()
    }
    fn sample_rate(&self) -> f64 {
        self.devs[0].sample_rate()
    }
    fn frequency(&self) -> f64 {
        self.devs[0].frequency()
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.freqs = vec![hz];
        self.mode = Mode::Coherent;
        self.calibrate().map(drop)
    }
    fn read(&mut self, bufs: &mut [&mut [Complex32]]) -> Result<usize> {
        let n = bufs.iter().map(|b| b.len()).min().unwrap_or(0);
        if bufs.len() != self.devs.len() {
            return Err(Error::InvalidArgument(format!(
                "{} buffers for {} channels",
                bufs.len(),
                self.devs.len()
            )));
        }
        // shortcut: a stall is the only overflow sign the RTL2832U gives us (no sample counter); dropped USB packets without a stall go unnoticed until `rustsdr test --coherent` shows the delay.
        if let (Some(limit), Some(t)) = (self.stall_s, self.last_read)
            && t.elapsed().as_secs_f64() > limit
        {
            self.resyncs += 1;
            self.calibrate()?;
        }
        for (c, b) in bufs.iter_mut().enumerate() {
            let mut got = 0;
            while got < n {
                let k = self.devs[c].read(&mut b[got..n])?;
                if k == 0 {
                    return Err(Error::Device(format!(
                        "channel {c} stopped delivering samples"
                    )));
                }
                got += k;
            }
            if self.rot[c] != Complex32::new(1.0, 0.0) {
                b[..n].iter_mut().for_each(|s| *s *= self.rot[c]);
            }
        }
        self.last_read = Some(Instant::now());
        Ok(n)
    }
    fn calibration(&self) -> serde_json::Value {
        if self.cal.is_empty() {
            return serde_json::Value::Null;
        }
        serde_json::json!({ "mode": self.mode, "channels": self.cal, "resyncs": self.resyncs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth::Scene;

    fn read_all(c: &mut Coherent, n: usize) -> Vec<Vec<Complex32>> {
        let mut v = vec![vec![Complex32::default(); n]; c.channels()];
        let mut refs: Vec<&mut [Complex32]> = v.iter_mut().map(|b| b.as_mut_slice()).collect();
        assert_eq!(c.read(&mut refs).unwrap(), n);
        v
    }

    #[test]
    fn noise_source_alignment_recovers_offset_and_phase() {
        // Channel c's stream starts `start[c]` samples into the shared signal, rotated by `phase[c]`.
        let scene = Scene::new(7);
        let (start, phase) = ([1000u64, 1007, 993], [0.4f32, -1.2, 2.5]);
        let devs = (0..3)
            .map(|c| scene.device(c, start[c], phase[c]))
            .collect();
        let mut c = Coherent::new(devs, vec![100e6], None, Some(0)).unwrap();
        c.cal_len = 1 << 13;
        let cal = c.calibrate().unwrap().to_vec();
        // Delay of channel c vs 0 is start[0] − start[c]: [0, −7, 7] → skip [7, 0, 14].
        assert_eq!(
            cal.iter().map(|c| c.skipped).collect::<Vec<_>>(),
            [7, 0, 14]
        );
        for (k, ch) in cal.iter().enumerate() {
            assert_eq!(ch.check.delay, 0);
            assert!(ch.check.coherence > 0.95, "{ch:?}");
            let want = (phase[k] - phase[0] + 3.0 * std::f32::consts::PI)
                .rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI;
            assert!(
                (ch.phase_rad - want).abs() < 0.01,
                "{k}: {} vs {want}",
                ch.phase_rad
            );
        }
        assert!(!scene.noise_on(), "noise source switched off again");
        // The noise source is off now, but the scene also shares a weak "on-air" signal: the
        // corrected channels agree sample for sample and in phase.
        let v = read_all(&mut c, 1 << 14);
        for ch in &v[1..] {
            let e = estimate(&v[0], ch);
            assert_eq!(e.delay, 0);
            assert!(e.phase_rad.abs() < 0.1, "{e:?}");
        }
        assert_eq!(c.calibration()["mode"], "coherent");
    }

    #[test]
    fn synchronised_mode_syncs_then_retunes() {
        // No noise source: the scene's shared signal is only on 600 MHz (a DVB-T-like sync);
        // elsewhere each channel hears its own noise plus a weaker common signal.
        let scene = Scene::new(9).sync_only_at(600e6);
        let (start, phase) = ([500u64, 530, 470], [0.0f32, 1.0, -1.0]);
        let devs = (0..3)
            .map(|c| scene.device(c, start[c], phase[c]))
            .collect();
        let mut c = Coherent::new(devs, vec![100e6, 145e6, 435e6], Some(600e6), None).unwrap();
        c.cal_len = 1 << 13;
        let cal = c.calibrate().unwrap().to_vec();
        assert_eq!(
            cal.iter().map(|c| c.skipped).collect::<Vec<_>>(),
            [30, 0, 60]
        );
        assert_eq!(c.frequencies(), [100e6, 145e6, 435e6]);
        assert!(
            cal.iter()
                .all(|c| c.phase_rad == 0.0 && c.check.coherence > 0.9)
        );
        // Still aligned after the retune: the weak common component lines up at lag 0.
        let v = read_all(&mut c, 1 << 14);
        for ch in &v[1..] {
            assert_eq!(estimate(&v[0], ch).delay, 0);
        }
        assert_eq!(c.calibration()["mode"], "synchronised");
    }

    #[test]
    fn rejects_mismatched_frequencies() {
        let scene = Scene::new(1);
        let devs = (0..3).map(|c| scene.device(c, 0, 0.0)).collect();
        assert!(Coherent::new(devs, vec![1e6, 2e6], None, None).is_err());
    }
}
