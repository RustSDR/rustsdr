//! Frequency converter in front of the radio (an LNB or an up/down-converter): the radio tunes
//! `f - converter_hz` and every frequency shown is the real one. Kept as the device setting
//! `converter_hz`, so it is saved per radio like the clock correction.
//!
//! Also the input corrections every radio gets, kept as device settings the same way:
//! `swap_iq` (mirrors the spectrum), `dc_block` (removes the spike at the centre), `iq_balance`
//! (removes the mirror image of each signal, and DC), `decimation` (1, 2, 4 … 64: a narrower view
//! from the same radio rate), `fine_ppm` (a fractional clock correction, same sign as an
//! RTL-SDR's `ppm`, on top of the radio's own: the tuning and the sample rate both follow it) and
//! `offset_hz` (offset tuning: the radio tunes this far beside the centre and the samples are
//! shifted back, so the radio's DC spike moves off the centre; at most a quarter of the rate).

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_dsp::{Decimator, Nco};
use sdr_dsp::filter::IqBalance;
use serde_json::{Value, json};

/// The largest user decimation.
const MAX_DECIMATION: usize = 64;
/// DC and IQ balance average over this long.
const TAU_S: f64 = 0.05;

pub struct Converter {
    inner: Box<dyn Device>,
    /// Real frequency minus the radio's frequency: +9.75e9 for a 9750 MHz LNB, -125e6 for a
    /// 125 MHz up-converter.
    lo: f64,
    swap: bool,
    dc: Option<Complex32>,
    balance: Option<IqBalance>,
    decim: Decimator,
    /// Fractional clock correction, ppm.
    ppm: f64,
    /// Offset tuning, Hz: the radio sits this far above the centre shown.
    offset: f64,
    /// Shifts the samples back by `offset`.
    nco: Nco,
    scratch: Vec<Complex32>,
    /// Decimated samples not yet handed out.
    pending: Vec<Complex32>,
}

impl Converter {
    pub fn new(inner: Box<dyn Device>) -> Self {
        Self { inner, lo: 0.0, swap: false, dc: None, balance: None, decim: Decimator::new(1), ppm: 0.0, offset: 0.0, nco: Nco::new(0.0, 1.0), scratch: Vec::new(), pending: Vec::new() }
    }

    /// Real frequency (and real rate) per hertz the radio is told: its clock runs `ppm` fast.
    /// The rate is reported as it really is rather than resampled to the round one.
    fn k(&self) -> f64 {
        1.0 + self.ppm * 1e-6
    }

    /// The radio's rate as it really runs.
    fn radio_rate(&self) -> f64 {
        self.inner.sample_rate() * self.k()
    }

    /// The rate to ask the radio for so that the view gets `hz`: snapped to one the radio lists
    /// when the clock correction is all that separates them.
    fn told_rate(&self, hz: f64) -> f64 {
        let raw = hz * self.d() as f64 / self.k();
        self.inner.sample_rates().into_iter().find(|r| (r - raw).abs() <= r * 1.001e-3).unwrap_or(raw)
    }

    /// Points the shift at `offset` for the current rate and clock.
    fn retune_nco(&mut self) {
        self.nco.set_freq(-self.offset, self.radio_rate().max(1.0));
    }

    fn d(&self) -> usize {
        self.decim.factor()
    }

    fn tau(&self) -> f32 {
        (self.inner.sample_rate() * TAU_S) as f32
    }

    /// Swap, DC and balance, at the radio's own rate.
    fn correct(&mut self, buf: &mut [Complex32]) {
        if self.swap {
            buf.iter_mut().for_each(|z| *z = Complex32::new(z.im, z.re));
        }
        if let Some(m) = &mut self.dc {
            let a = 1.0 / (self.inner.sample_rate() * TAU_S).max(1.0) as f32;
            for z in buf.iter_mut() {
                *m += (*z - *m) * a;
                *z -= *m;
            }
        }
        if let Some(b) = &mut self.balance {
            b.process(buf);
        }
        if self.offset != 0.0 {
            self.nco.mix(buf);
        }
    }

    /// Starts the decimator (and the averages) over: a new rate or factor.
    fn restart(&mut self, factor: usize) {
        self.decim = Decimator::new(factor);
        self.pending.clear();
        let tau = self.tau();
        self.dc = self.dc.map(|_| Complex32::default());
        self.balance = self.balance.as_ref().map(|_| IqBalance::new(tau));
        self.retune_nco();
    }
}

impl Device for Converter {
    fn info(&self) -> &DeviceInfo {
        self.inner.info()
    }
    fn sample_rate(&self) -> f64 {
        self.radio_rate() / self.d() as f64
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        let told = self.told_rate(hz);
        if self.offset.abs() > told / 4.0 {
            return Err(Error::InvalidArgument(format!("offset tuning ({} kHz) must stay within a quarter of the radio's rate; lower it first", self.offset / 1e3)));
        }
        self.inner.set_sample_rate(told)?;
        self.restart(self.d());
        Ok(())
    }
    fn frequency(&self) -> f64 {
        self.inner.frequency() * self.k() + self.lo - self.offset
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.inner.set_frequency((hz + self.offset - self.lo) / self.k())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        if self.d() == 1 {
            let n = self.inner.read(buf)?;
            self.correct(&mut buf[..n]);
            return Ok(n);
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.resize(buf.len() * self.d(), Complex32::default());
        let n = self.inner.read(&mut scratch);
        if let Ok(n) = n {
            self.correct(&mut scratch[..n]);
            self.decim.process(&scratch[..n], &mut self.pending);
        }
        self.scratch = scratch;
        n?;
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
    fn dvbt_configure(&mut self, hz: f64, bw_mhz: u8) -> Result<()> {
        // Hardware DVB-T bypasses the IQ-domain conversion: tune the chip straight to the channel.
        self.inner.dvbt_configure(hz, bw_mhz)
    }
    fn read_ts(&mut self, out: &mut Vec<u8>) -> Result<usize> {
        self.inner.read_ts(out)
    }
    fn sample_rates(&self) -> Vec<f64> {
        self.inner.sample_rates().into_iter().map(|r| r * self.k() / self.d() as f64).collect()
    }
    fn stale_after_retune(&self) -> usize {
        self.inner.stale_after_retune().div_ceil(self.d())
    }
    fn sweep_block(&self) -> usize {
        // A firmware sweep's blocks come at the radio's rate: decimated, sweep hop by hop.
        if self.d() == 1 { self.inner.sweep_block() } else { 0 }
    }
    fn start_sweep(&mut self, first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> Result<()> {
        self.inner.start_sweep((first_hz - self.lo) / self.k(), step_hz / self.k(), hops, blocks)
    }
    fn read_sweep(&mut self, buf: &mut [Complex32]) -> Result<f64> {
        Ok(self.inner.read_sweep(buf)? * self.k() + self.lo)
    }
    fn stop_sweep(&mut self) -> Result<()> {
        self.inner.stop_sweep()
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        let (k, shift) = (self.k(), self.lo - self.offset);
        self.inner.frequency_ranges().into_iter().map(|(lo, hi)| ((lo * k + shift).max(0.0), hi * k + shift)).filter(|(lo, hi)| hi > lo).collect()
    }
    fn settings(&self) -> Value {
        let mut s = match self.inner.settings() {
            Value::Object(m) => Value::Object(m),
            _ => json!({}),
        };
        s["converter_hz"] = json!(self.lo);
        s["swap_iq"] = json!(self.swap);
        s["dc_block"] = json!(self.dc.is_some());
        s["iq_balance"] = json!(self.balance.is_some());
        s["decimation"] = json!(self.d());
        s["fine_ppm"] = json!(self.ppm);
        s["offset_hz"] = json!(self.offset);
        s
    }
    fn set_settings(&mut self, mut settings: Value) -> Result<()> {
        let mut take = |k: &str| settings.as_object_mut().and_then(|m| m.remove(k));
        let (lo, swap, dc, balance, decim, ppm, offset) = (take("converter_hz"), take("swap_iq"), take("dc_block"), take("iq_balance"), take("decimation"), take("fine_ppm"), take("offset_hz"));
        let decim = match decim.map(|v| v.as_u64().map(|d| d as usize)) {
            Some(Some(d)) if d.is_power_of_two() && d <= MAX_DECIMATION => Some(d),
            Some(_) => return Err(Error::InvalidArgument(format!("decimation must be 1, 2, 4 … {MAX_DECIMATION}"))),
            None => None,
        };
        let ppm = ppm.map(|v| v.as_f64().filter(|p| p.abs() <= 1000.0).ok_or_else(|| Error::InvalidArgument("fine_ppm must be within ±1000".into()))).transpose()?;
        let quarter = self.inner.sample_rate() / 4.0;
        let offset = offset
            .map(|v| v.as_f64().filter(|o| o.abs() <= quarter).ok_or_else(|| Error::InvalidArgument(format!("offset tuning must be within ±{} kHz (a quarter of the radio's rate)", (quarter / 1e3).floor()))))
            .transpose()?;
        match &settings {
            Value::Object(m) if m.is_empty() => {}
            Value::Null => {}
            _ => self.inner.set_settings(settings)?,
        }
        // The radio keeps its own frequency; only what is shown moves with the converter or ppm.
        if let Some(lo) = lo.and_then(|v| v.as_f64()) {
            self.lo = lo;
        }
        // The radio moves so the centre shown stays put; the shift follows the rate and clock.
        let centre = self.frequency();
        if let Some(p) = ppm {
            self.ppm = p;
        }
        if let Some(o) = offset.filter(|o| *o != self.offset) {
            self.offset = o;
            self.inner.set_frequency((centre + o - self.lo) / self.k())?;
        }
        self.retune_nco();
        if let Some(on) = swap.and_then(|v| v.as_bool()) {
            self.swap = on;
        }
        let tau = self.tau();
        if let Some(on) = dc.and_then(|v| v.as_bool()).filter(|&on| on != self.dc.is_some()) {
            self.dc = on.then(Complex32::default);
        }
        if let Some(on) = balance.and_then(|v| v.as_bool()).filter(|&on| on != self.balance.is_some()) {
            self.balance = on.then(|| IqBalance::new(tau));
        }
        if let Some(d) = decim.filter(|&d| d != self.d()) {
            self.restart(d);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(f64);
    impl Device for Fake {
        fn info(&self) -> &DeviceInfo {
            unimplemented!()
        }
        fn sample_rate(&self) -> f64 {
            1e6
        }
        fn set_sample_rate(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.0
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            self.0 = hz;
            Ok(())
        }
        fn read(&mut self, _: &mut [Complex32]) -> Result<usize> {
            Ok(0)
        }
    }

    #[test]
    fn lnb_shifts_tuning_and_display() {
        let mut c = Converter::new(Box::new(Fake(739.5e6)));
        // A settings-less radio accepts the converter alone.
        c.set_settings(json!({ "converter_hz": 9_750e6 })).unwrap();
        assert_eq!(c.frequency(), 10_489.5e6);
        c.set_frequency(10_489.55e6).unwrap();
        assert_eq!(c.inner.frequency(), 739.55e6);
        assert_eq!(c.settings()["converter_hz"], 9_750e6);
        assert!(c.set_settings(json!({ "ppm": 3 })).is_err(), "other keys still reach the radio");
    }

    /// A radio with a tone at `tone` (cycles per sample), Q at `gain` × I's level and `phase`
    /// radians off, plus `dc`.
    struct Tone {
        rate: f64,
        n: u64,
        tone: f64,
        gain: f64,
        phase: f64,
        dc: Complex32,
    }
    impl Device for Tone {
        fn info(&self) -> &DeviceInfo {
            unimplemented!()
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.rate = hz;
            Ok(())
        }
        fn frequency(&self) -> f64 {
            100e6
        }
        fn set_frequency(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            for z in buf.iter_mut() {
                let p = std::f64::consts::TAU * self.tone * self.n as f64;
                *z = Complex32::new(p.cos() as f32, (self.gain * (p + self.phase).sin()) as f32) + self.dc;
                self.n += 1;
            }
            Ok(buf.len())
        }
        fn sample_rates(&self) -> Vec<f64> {
            vec![1e6, 2e6]
        }
    }

    fn tone(t: f64, gain: f64, phase: f64, dc: Complex32) -> Converter {
        Converter::new(Box::new(Tone { rate: 1e6, n: 0, tone: t, gain, phase, dc }))
    }

    /// Reads `n` samples after letting the averages settle for a second.
    fn settled(c: &mut Converter, n: usize) -> Vec<Complex32> {
        let mut buf = vec![Complex32::default(); 10_000];
        for _ in 0..100 {
            c.read(&mut buf).unwrap();
        }
        let mut out = vec![Complex32::default(); n];
        let got = c.read(&mut out).unwrap();
        out.truncate(got);
        out
    }

    /// Power of the component at `f` cycles per sample.
    fn power_at(x: &[Complex32], f: f64) -> f64 {
        let s: Complex32 = x.iter().enumerate().map(|(i, z)| z * Complex32::from_polar(1.0, (-std::f64::consts::TAU * f * i as f64) as f32)).sum();
        (s.norm() / x.len() as f32).powi(2) as f64
    }

    #[test]
    fn dc_block_takes_the_offset_out() {
        let dc = Complex32::new(0.3, -0.2);
        let mut c = tone(0.01, 1.0, 0.0, dc);
        let mean = |x: &[Complex32]| x.iter().sum::<Complex32>() / x.len() as f32;
        assert!((mean(&settled(&mut c, 10_000)) - dc).norm() < 1e-3);
        c.set_settings(json!({ "dc_block": true })).unwrap();
        assert_eq!(c.settings()["dc_block"], true);
        let level = mean(&settled(&mut c, 10_000)).norm();
        assert!(level < 2e-3, "DC left: {level}");
    }

    #[test]
    fn iq_balance_rejects_the_image() {
        let f = 0.05;
        // 10 % gain and 5 degrees phase error: the image sits about 25 dB down.
        let mut c = tone(f, 1.1, 5f64.to_radians(), Complex32::default());
        let rejection = |x: &[Complex32]| 10.0 * (power_at(x, f) / power_at(x, -f)).log10();
        let before = rejection(&settled(&mut c, 10_000));
        assert!((20.0..30.0).contains(&before), "{before} dB");
        c.set_settings(json!({ "iq_balance": true })).unwrap();
        let after = rejection(&settled(&mut c, 10_000));
        assert!(after > 50.0, "image rejection {after} dB");
    }

    #[test]
    fn swap_mirrors_the_spectrum() {
        let mut c = tone(0.05, 1.0, 0.0, Complex32::default());
        c.set_settings(json!({ "swap_iq": true })).unwrap();
        let x = settled(&mut c, 1000);
        assert!(power_at(&x, -0.05) > 0.9 && power_at(&x, 0.05) < 1e-4);
    }

    #[test]
    fn decimation_narrows_the_view() {
        let mut c = tone(0.05, 1.0, 0.0, Complex32::default());
        assert!(c.set_settings(json!({ "decimation": 3 })).is_err());
        c.set_settings(json!({ "decimation": 4 })).unwrap();
        assert_eq!((c.sample_rate(), c.sample_rates()), (250e3, vec![250e3, 500e3]));
        c.set_sample_rate(500e3).unwrap();
        assert_eq!(c.inner.sample_rate(), 2e6);
        // 50 kHz of 2 MS/s is a tenth of the 500 kS/s left after decimation.
        let x = settled(&mut c, 1000);
        assert_eq!(x.len(), 1000);
        assert!(power_at(&x, 0.2) > 0.9, "{}", power_at(&x, 0.2));
    }

    #[test]
    fn fine_ppm_corrects_the_tuning() {
        let mut c = Converter::new(Box::new(Fake(100e6)));
        c.set_settings(json!({ "fine_ppm": 2.5 })).unwrap();
        assert_eq!(c.frequency(), 100e6 * (1.0 + 2.5e-6));
        c.set_frequency(433.92e6).unwrap();
        assert!((c.frequency() - 433.92e6).abs() < 1e-3);
        assert!((c.inner.frequency() - 433.92e6 / (1.0 + 2.5e-6)).abs() < 1e-3);
        assert!(c.set_settings(json!({ "fine_ppm": 5000.0 })).is_err());
    }

    #[test]
    fn fine_ppm_corrects_the_sample_rate() {
        let mut c = tone(0.05, 1.0, 0.0, Complex32::default());
        c.set_settings(json!({ "fine_ppm": -20.0 })).unwrap();
        let k = 1.0 - 20e-6;
        assert_eq!(c.sample_rate(), 1e6 * k);
        assert_eq!(c.sample_rates(), vec![1e6 * k, 2e6 * k]);
        // A listed rate reaches the radio as the round one it knows.
        c.set_sample_rate(2e6 * k).unwrap();
        assert_eq!(c.inner.sample_rate(), 2e6);
        c.set_sample_rate(1.5e6).unwrap();
        assert!((c.inner.sample_rate() - 1.5e6 / k).abs() < 1e-6);
    }

    #[test]
    fn offset_tuning_moves_the_radio_not_the_view() {
        let mut c = Converter::new(Box::new(Fake(100e6)));
        c.set_settings(json!({ "offset_hz": 200e3 })).unwrap();
        assert_eq!((c.frequency(), c.inner.frequency()), (100e6, 100.2e6));
        c.set_frequency(144e6).unwrap();
        assert_eq!((c.frequency(), c.inner.frequency()), (144e6, 144.2e6));
        assert!(c.set_settings(json!({ "offset_hz": 300e3 })).is_err(), "more than a quarter of 1 MS/s");
        c.set_settings(json!({ "offset_hz": 0.0 })).unwrap();
        assert_eq!(c.inner.frequency(), 144e6);

        // The radio sits 100 kHz up: a signal at the centre comes in at -100 kHz and is shifted back
        // to 0, and the radio's DC (at its own centre) moves to +100 kHz.
        let mut c = tone(-0.1, 1.0, 0.0, Complex32::new(0.5, 0.0));
        c.set_settings(json!({ "offset_hz": 100e3 })).unwrap();
        let x = settled(&mut c, 1000);
        assert!(power_at(&x, 0.0) > 0.9 && power_at(&x, 0.1) > 0.2, "{} {}", power_at(&x, 0.0), power_at(&x, 0.1));
    }
}
