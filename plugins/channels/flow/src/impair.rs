//! Channel impairments, as GNU Radio's channel model makes them: added noise, a frequency offset
//! that may drift, a sample-clock offset, IQ gain and phase imbalance with DC offset, and
//! multipath as a tapped delay line. They spoil a clean test signal on purpose, so a receiver
//! graph can be tried against what a real channel and a cheap radio do. Nothing is transmitted.

use crate::blocks::Block;
use crate::stream::Rng;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_dsp::Fir;
use sdr_plugin_api::ChannelOutput;
use std::f64::consts::TAU;

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "add_noise" => (Box::new(AddNoise { amp: 10f32.powf(n("level_db") as f32 / 20.0), rng: Rng::default() }), rate),
        "freq_offset" => {
            let (f, drift) = (n("freq_hz") / rate, n("drift_hz_s") / (rate * rate));
            (Box::new(FreqOffset { f, drift, phase: 0.0 }), rate)
        }
        "rate_offset" => {
            // Kept to ±10 %: a step of 0 or less would never move on.
            let step = 1.0 + n("ppm").clamp(-1e5, 1e5) * 1e-6;
            (Box::new(RateOffset { step, t: 1.0, hist: vec![Complex32::default(); 1] }), rate)
        }
        "iq_imbalance" => {
            let phi = n("phase_deg").to_radians() as f32;
            let i = IqImbalance { g: 10f32.powf(n("gain_db") as f32 / 20.0), cos: phi.cos(), sin: phi.sin(), dc: Complex32::new(n("dc_i") as f32, n("dc_q") as f32) };
            (Box::new(i), rate)
        }
        "multipath" => {
            let bad = || format!("{}: the taps are complex numbers (1, 0, 0.5, -0.2+0.3j …) with commas between them", spec.id);
            let taps = crate::digital::list(&spec.text("taps"), |s| s.replace(' ', "").parse::<Complex32>().ok()).ok_or_else(bad)?;
            if taps.len() > 4096 {
                return Err(format!("{}: at most 4096 taps", spec.id));
            }
            (Box::new(Multipath(Fir::new(taps))), rate)
        }
        _ => return crate::ofdm::make(spec, rate),
    };
    Ok(b)
}

/// Adds complex Gaussian noise of a set RMS level (dBFS: 0 is as strong as a full-scale carrier).
struct AddNoise {
    amp: f32,
    rng: Rng,
}
impl Block for AddNoise {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(ins[0].c.iter().map(|&s| s + self.rng.gauss() * self.amp));
    }
}

/// Mixes by a frequency that moves `drift` cycles a sample every sample (a linear drift).
struct FreqOffset {
    f: f64,
    drift: f64,
    phase: f64,
}
impl Block for FreqOffset {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].c {
            outs[0].c.push(s * Complex32::from_polar(1.0, (TAU * self.phase) as f32));
            self.phase = (self.phase + self.f).rem_euclid(1.0);
            self.f += self.drift;
        }
    }
}

/// Reads the input `step` samples apart (4-point Lagrange interpolation), as a receiver whose
/// sample clock is off by that much sees the signal: a clock fast by 100 ppm gives 0.01 % fewer
/// samples and every tone and symbol rate 0.01 % higher. The rate stays the nominal one.
struct RateOffset {
    step: f64,
    /// Where the next output falls, in samples from the start of `hist`.
    t: f64,
    hist: Vec<Complex32>,
}
impl Block for RateOffset {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.hist.extend_from_slice(&ins[0].c);
        let h = &self.hist;
        while (self.t as usize) + 2 < h.len() {
            let (i, mu) = (self.t as usize, self.t.fract() as f32);
            let c = [-mu * (mu - 1.0) * (mu - 2.0) / 6.0, (mu + 1.0) * (mu - 1.0) * (mu - 2.0) / 2.0, -(mu + 1.0) * mu * (mu - 2.0) / 2.0, (mu + 1.0) * mu * (mu - 1.0) / 6.0];
            outs[0].c.push((0..4).map(|k| h[i + k - 1] * c[k]).sum());
            self.t += self.step;
        }
        // Keep the sample before the next output's for its interpolation.
        let keep = (self.t as usize).saturating_sub(1).min(self.hist.len());
        self.hist.drain(..keep);
        self.t -= keep as f64;
    }
}

/// Q scaled by `g` and turned towards I by φ (I + j·g·(Q cos φ + I sin φ)), then a DC offset: the
/// faults of a cheap mixer, which put a mirror image of each signal on the other side of 0 Hz.
struct IqImbalance {
    g: f32,
    cos: f32,
    sin: f32,
    dc: Complex32,
}
impl Block for IqImbalance {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(ins[0].c.iter().map(|s| Complex32::new(s.re, self.g * (s.im * self.cos + s.re * self.sin)) + self.dc));
    }
}

/// A tapped delay line: the sum of copies of the input, each late by its tap's place and scaled
/// (and turned) by its value.
struct Multipath(Fir);
impl Block for Multipath {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend_from_slice(&ins[0].c);
        self.0.process(&mut outs[0].c);
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{cplx, runs, spec};
    use num_complex::Complex32;
    use serde_json::json;
    use std::f32::consts::TAU;

    fn tone(f: f32, rate: f32, n: usize) -> Vec<Complex32> {
        (0..n).map(|i| Complex32::from_polar(1.0, TAU * f * i as f32 / rate)).collect()
    }

    /// Runs `kind` on `x` in uneven pieces, so state carried between runs is tested too.
    fn run(kind: &str, p: serde_json::Value, rate: f64, x: &[Complex32]) -> Vec<Complex32> {
        let pieces: Vec<Vec<crate::Buf>> = x.chunks(777).map(|c| vec![cplx(c)]).collect();
        let ins: Vec<&[crate::Buf]> = pieces.iter().map(|v| v.as_slice()).collect();
        runs(kind, p, rate, &ins).into_iter().flat_map(|mut o| o.remove(0).c).collect()
    }

    /// The mean turn a sample of `x`, in Hz at `rate` (summed in f64: f32 drifts over a long run).
    fn freq(x: &[Complex32], rate: f32) -> f32 {
        (x.windows(2).map(|w| (w[1] * w[0].conj()).arg() as f64).sum::<f64>() / (x.len() - 1) as f64) as f32 * rate / TAU
    }

    /// |⟨x, e^{jωt}⟩|² / n²: the power of the tone at `f` in `x`.
    fn power_at(x: &[Complex32], f: f32, rate: f32) -> f32 {
        let c: Complex32 = x.iter().enumerate().map(|(i, &s)| s * Complex32::from_polar(1.0, -TAU * f * i as f32 / rate)).sum();
        (c / x.len() as f32).norm_sqr()
    }

    #[test]
    fn add_noise_at_its_level() {
        let x = vec![Complex32::default(); 48_000];
        let y = run("add_noise", json!({ "level_db": -20 }), 48e3, &x);
        let p = y.iter().map(|s| s.norm_sqr()).sum::<f32>() / y.len() as f32;
        assert!((10.0 * p.log10() + 20.0).abs() < 0.2, "{p}");
        // The signal itself goes through.
        let one = run("add_noise", json!({ "level_db": -60 }), 48e3, &[Complex32::new(1.0, 0.0); 100]);
        assert!(one.iter().all(|s| (s - Complex32::new(1.0, 0.0)).norm() < 0.01));
    }

    #[test]
    fn frequency_offset_and_drift() {
        let rate = 48_000.0;
        let x = vec![Complex32::new(1.0, 0.0); 48_000];
        let y = run("freq_offset", json!({ "freq_hz": 1_000 }), rate as f64, &x);
        assert!((freq(&y, rate) - 1_000.0).abs() < 0.5);
        // 200 Hz a second: after 1 s the carrier sits 200 Hz higher than at the start.
        let y = run("freq_offset", json!({ "freq_hz": -500, "drift_hz_s": 200 }), rate as f64, &x);
        assert!((freq(&y[..480], rate) + 499.0).abs() < 1.0, "{}", freq(&y[..480], rate));
        assert!((freq(&y[47_520..], rate) + 301.0).abs() < 1.0, "{}", freq(&y[47_520..], rate));
    }

    #[test]
    fn sample_rate_offset_stretches_the_signal() {
        let rate = 48_000.0;
        let x = tone(5_000.0, rate, 96_000);
        let y = run("rate_offset", json!({ "ppm": 1_000 }), rate as f64, &x);
        // 0.1 % fast: 0.1 % fewer samples, the tone 0.1 % higher, its shape kept.
        assert!((y.len() as f32 - 96_000.0 / 1.001).abs() < 4.0, "{}", y.len());
        assert!((freq(&y, rate) - 5_005.0).abs() < 0.2, "{}", freq(&y, rate));
        assert!(y[10..].iter().all(|s| (s.norm() - 1.0).abs() < 0.02));
        // 0 ppm passes the samples through unchanged (all but the last two, kept for the next run).
        let same = run("rate_offset", json!({ "ppm": 0 }), rate as f64, &x);
        assert_eq!(same.len(), x.len() - 2);
        assert!(same.iter().zip(&x).all(|(a, b)| (a - b).norm() < 1e-4), "{:?} {:?}", &same[..3], &x[..3]);
    }

    #[test]
    fn iq_imbalance_mirrors_by_the_textbook_ratio() {
        let rate = 48_000.0;
        let x = tone(3_000.0, rate, 48_000);
        let y = run("iq_imbalance", json!({ "gain_db": 1, "phase_deg": 5, "dc_i": 0.1, "dc_q": -0.05 }), rate as f64, &x);
        let (g, phi) = (10f32.powf(1.0 / 20.0), 5f32.to_radians());
        let want = (Complex32::new(1.0, 0.0) + Complex32::from_polar(g, phi)).norm_sqr() / (Complex32::new(1.0, 0.0) - Complex32::from_polar(g, phi)).norm_sqr();
        let got = power_at(&y, 3_000.0, rate) / power_at(&y, -3_000.0, rate);
        assert!((10.0 * (got / want).log10()).abs() < 0.2, "{got} {want}");
        let mean: Complex32 = y.iter().sum::<Complex32>() / y.len() as f32;
        assert!((mean - Complex32::new(0.1, -0.05)).norm() < 1e-3, "{mean}");
    }

    #[test]
    fn multipath_adds_late_copies() {
        let mut x = vec![Complex32::default(); 10];
        x[0] = Complex32::new(1.0, 0.0);
        let y = run("multipath", json!({ "taps": "1, 0, 0, 0.5-0.5j" }), 48e3, &x);
        assert_eq!(y[0], Complex32::new(1.0, 0.0));
        assert_eq!(y[3], Complex32::new(0.5, -0.5));
        assert!(y.iter().enumerate().all(|(i, s)| i == 0 || i == 3 || s.norm() < 1e-6));
        assert!(crate::blocks::make(&spec("multipath", json!({ "taps": "1, x" })), 48e3).is_err());
    }
}
