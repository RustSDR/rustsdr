//! FM broadcast stereo (pilot-tone system, ITU-R BS.450): the multiplex signal is
//! M + S·sin(2θ) + pilot·sin(θ), with M = (L+R)/2, S = (L−R)/2, a 19 kHz pilot at ~8–10 %
//! deviation and the 38 kHz subcarrier phase-locked to twice the pilot phase.
//! A PLL locks to the pilot; S is recovered by multiplying with 2·sin(2θ) (the caller low-passes,
//! e.g. in its audio resampler). Weak or noisy pilots switch to mono.

use crate::audio::Biquad;
use std::f32::consts::TAU;

const PILOT_HZ: f64 = 19_000.0;
/// Pilot amplitude at the nominal 9 % injection, with the MPX scaled so 75 kHz deviation = 1.0.
const PILOT_NOMINAL: f32 = 0.09;

pub struct StereoDecoder {
    bpf: Biquad,
    phase: f32,
    freq: f32,
    f0: f32,
    df: f32,
    alpha: f32,
    beta: f32,
    lp: f32,
    /// Low-passed in-phase and total pilot-band power.
    i: f32,
    band_power: f32,
    locked: bool,
}

impl StereoDecoder {
    pub fn new(sample_rate: f64) -> Self {
        // Loop natural frequency 20 Hz; the detector gain is pilot/2.
        let wn = std::f64::consts::TAU * 20.0 / sample_rate;
        let k = PILOT_NOMINAL as f64 / 2.0;
        let f0 = (std::f64::consts::TAU * PILOT_HZ / sample_rate) as f32;
        Self {
            bpf: Biquad::bandpass(sample_rate, PILOT_HZ, 10.0),
            phase: 0.0,
            freq: f0,
            f0,
            df: (std::f64::consts::TAU * 20.0 / sample_rate) as f32,
            alpha: (2.0 * 0.707 * wn / k) as f32,
            beta: (wn * wn / k) as f32,
            lp: (1.0 / (sample_rate * 0.05)) as f32,
            i: 0.0,
            band_power: 0.0,
            locked: false,
        }
    }

    /// True while a clean pilot is present (stereo output is meaningful).
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Pilot amplitude estimate (MPX units, 75 kHz deviation = 1.0).
    pub fn pilot(&self) -> f32 {
        2.0 * self.i
    }

    /// Splits `mpx` into the sum signal (pilot removed) and the demodulated, not yet low-passed
    /// difference signal. Both are appended, one sample per input sample.
    pub fn process(&mut self, mpx: &[f32], sum: &mut Vec<f32>, diff: &mut Vec<f32>) {
        for &x in mpx {
            let p = self.bpf.run(x);
            let (s, c) = self.phase.sin_cos();
            // p = a·sin(θp): p·cos θ ≈ (a/2)·sin(θp − θ), p·sin θ ≈ a/2 when locked.
            let err = p * c;
            self.i += (p * s - self.i) * self.lp;
            self.band_power += (p * p - self.band_power) * self.lp;
            self.freq = (self.freq + self.beta * err).clamp(self.f0 - self.df, self.f0 + self.df);
            self.phase += self.freq + self.alpha * err;
            if self.phase > TAU {
                self.phase -= TAU;
            }
            let m = x - 2.0 * self.i * s;
            sum.push(m);
            // 2·sin(2θ) = 4·sin θ·cos θ.
            diff.push(m * 4.0 * s * c);
        }
        // Pilot power a²/2 must dominate its band; hysteresis keeps it from flapping.
        let a = self.pilot();
        let clean = a * a / 2.0 / self.band_power.max(1e-12);
        self.locked = if self.locked {
            a > 0.03 && clean > 0.4
        } else {
            a > 0.04 && clean > 0.6
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tone(t: f64, f: f64) -> f64 {
        (TAU * f * t).sin()
    }

    /// Runs the decoder over 0.5 s of MPX and returns (locked, sum, diff) after low-passing by a
    /// crude moving average (enough to measure 1–2 kHz tones).
    fn run(pilot: f64, noise: f32) -> (bool, f64, f64, f64, f64) {
        let rate = 250_000.0;
        let mut x = 0x1234_5678u32;
        let mpx: Vec<f32> = (0..125_000)
            .map(|i| {
                let t = i as f64 / rate;
                let (l, r) = (tone(t, 1000.0), tone(t, 2000.0));
                let pil = pilot * (TAU * 19_000.0 * t + 0.3).sin();
                let sub = (2.0 * (TAU * 19_000.0 * t + 0.3)).sin();
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = noise * (x as f32 / u32::MAX as f32 - 0.5);
                (0.45 * ((l + r) / 2.0 + (l - r) / 2.0 * sub) + pil) as f32 + n
            })
            .collect();
        let mut d = StereoDecoder::new(rate);
        let (mut sum, mut diff) = (Vec::new(), Vec::new());
        for c in mpx.chunks(4000) {
            d.process(c, &mut sum, &mut diff);
        }
        // Single-bin DFTs of L = M+S and R = M−S over the second half.
        let level = |f: f64, sign: f32| {
            let (mut re, mut im) = (0.0, 0.0);
            let n = sum.len() / 2;
            for i in n..sum.len() {
                let v = (sum[i] + sign * diff[i]) as f64;
                let ph = TAU * f * i as f64 / rate;
                re += v * ph.cos();
                im += v * ph.sin();
            }
            2.0 * (re * re + im * im).sqrt() / n as f64
        };
        (
            d.locked(),
            level(1000.0, 1.0),
            level(2000.0, 1.0),
            level(1000.0, -1.0),
            level(2000.0, -1.0),
        )
    }

    #[test]
    fn separates_left_and_right() {
        let (locked, l1, l2, r1, r2) = run(0.09, 0.0);
        assert!(locked);
        // L carries only 1 kHz, R only 2 kHz (0.45 amplitude each): ≥ 30 dB separation.
        assert!(
            (l1 - 0.45).abs() < 0.03 && (r2 - 0.45).abs() < 0.03,
            "{l1} {r2}"
        );
        assert!(l2 < 0.015 && r1 < 0.015, "crosstalk {l2} {r1}");
    }

    #[test]
    fn falls_back_to_mono_without_a_clean_pilot() {
        assert!(!run(0.0, 0.0).0);
        assert!(
            !run(0.09, 4.0).0,
            "pilot buried in noise must not count as stereo"
        );
    }
}
