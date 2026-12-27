//! C-QUAM (Motorola AM stereo) decoder.
//!
//! The transmitter sends L+R as the ordinary AM envelope and L−R as phase modulation, the phase
//! pre-distorted so a plain envelope detector still recovers L+R. A C-QUAM receiver locks a PLL to
//! the carrier, so that after rotation the in-phase part `i` and quadrature `q` carry
//!
//! ```text
//! i = A·(1+L+R)·cos φ,   q = A·(1+L+R)·sin φ,   φ = atan2(L−R, 1+L+R)
//! ```
//!
//! where `A` is the carrier amplitude. The envelope `√(i²+q²) = A·(1+L+R)` gives L+R (the mono
//! channel — this is what keeps the broadcast compatible with envelope detectors). The cos
//! correction `S = q/i · (envelope/A) = (1+L+R)·tan φ = L−R` undoes the pre-distortion to recover
//! the difference. A 25 Hz pilot in the L−R channel marks a stereo station; without it the decoder
//! outputs mono so plain AM is unaffected. Finally L = (M+S)/2, R = (M−S)/2.
//!
//! Implemented from the published method (NRSC-4-B US AM pre/de-emphasis and the C-QUAM
//! description in general DSP references), no decoder source copied.

use crate::audio::CarrierPll;
use num_complex::Complex32;
use std::f32::consts::TAU;

/// 25 Hz pilot correlation magnitude (≈ half the pilot amplitude in the recovered L−R) above/below
/// which the decoder calls a station stereo/mono. Tuned for the ~5% NRSC pilot injection.
const LOCK_ON: f32 = 0.02;
const LOCK_OFF: f32 = 0.012;

pub struct CquamDecoder {
    pll: CarrierPll,
    /// Smoothed envelope = carrier amplitude `A`.
    carrier: f32,
    /// Envelope smoothing coefficient (one-pole, `carrier_tau`).
    k: f32,
    /// 25 Hz pilot correlator: NCO phase/step and leaky-integrated complex amplitude.
    pilot_phase: f32,
    pilot_step: f32,
    pilot: Complex32,
    pilot_k: f32,
    /// Samples to wait before trusting the pilot, while the filters and carrier tracker settle.
    warmup: u32,
    locked: bool,
}

impl CquamDecoder {
    /// `carrier_tau_s` is the time constant of the carrier-amplitude tracker (match the AM AGC).
    pub fn new(rate: f64, carrier_tau_s: f64) -> Self {
        Self {
            // Narrow loop: it must lock to the average carrier only and leave the 25 Hz pilot and
            // the L−R phase swing in the quadrature (a wider loop would track and erase them).
            pll: CarrierPll::new(rate, 4.0, 500.0),
            carrier: 0.0,
            k: (1.0 / (rate * carrier_tau_s)) as f32,
            pilot_phase: 0.0,
            pilot_step: (TAU as f64 * 25.0 / rate) as f32,
            pilot: Complex32::new(0.0, 0.0),
            // ~0.2 s integration: narrow enough to reject programme audio, quick enough to follow a
            // station change.
            pilot_k: (1.0 / (rate * 0.2)) as f32,
            warmup: (rate * 0.3) as u32,
            locked: false,
        }
    }

    /// Decode one block of channel IQ (carrier near DC) into left (`l`) and right (`r`) audio,
    /// both at the input rate. Returns whether the 25 Hz stereo pilot is present; when it is not,
    /// both outputs carry the mono L+R. `iq` is rotated in place by the carrier PLL.
    pub fn process(&mut self, iq: &mut [Complex32], l: &mut Vec<f32>, r: &mut Vec<f32>) -> bool {
        self.pll.process(iq);
        for z in iq.iter() {
            let (i, q) = (z.re, z.im);
            let env = (i * i + q * q).sqrt();
            self.carrier = if self.carrier == 0.0 {
                env
            } else {
                self.carrier + (env - self.carrier) * self.k
            };
            let a = self.carrier.max(1e-9);
            let m = env / a - 1.0; // L+R
            // cos correction: L−R = (envelope/A)·tan φ. Skip it where the carrier is weak or in a
            // deep modulation null (i → 0), and clamp so a filter/PLL transient cannot blow up.
            let strong = i > 0.2 * a;
            let s = if strong {
                (q / i * (env / a)).clamp(-2.0, 2.0)
            } else {
                0.0
            }; // L−R (+ pilot)

            // 25 Hz pilot correlation on the difference channel. Hold it clean through the warmup
            // and ignore weak samples, so the acquisition transient cannot fake a pilot.
            let (sin, cos) = self.pilot_phase.sin_cos();
            self.pilot_phase = (self.pilot_phase + self.pilot_step).rem_euclid(TAU);
            if self.warmup > 0 {
                self.warmup -= 1;
                self.pilot = Complex32::new(0.0, 0.0);
            } else if strong {
                let corr = Complex32::new(s * cos, -s * sin);
                self.pilot += (corr - self.pilot) * self.pilot_k;
            }
            let mag = self.pilot.norm();
            self.locked =
                self.warmup == 0 && ((self.locked && mag > LOCK_OFF) || mag > LOCK_ON);

            if self.locked {
                l.push(0.5 * (m + s));
                r.push(0.5 * (m - s));
            } else {
                l.push(m);
                r.push(m);
            }
        }
        self.locked
    }

    pub fn locked(&self) -> bool {
        self.locked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU as TAU64;

    /// Strength of `freq` in `audio` (single-bin DFT), relative to a full-scale sine = 1.
    fn tone(audio: &[f32], rate: f64, freq: f64) -> f64 {
        let x = &audio[audio.len() / 2..];
        let (mut re, mut im) = (0.0, 0.0);
        for (n, s) in x.iter().enumerate() {
            let ph = TAU64 * freq * n as f64 / rate;
            re += *s as f64 * ph.cos();
            im += *s as f64 * ph.sin();
        }
        2.0 * (re * re + im * im).sqrt() / x.len() as f64
    }

    fn synth_cquam(rate: f64, n: usize, l_hz: f64, r_hz: f64, pilot: f64) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let t = i as f64 / rate;
                let l = 0.3 * (TAU64 * l_hz * t).sin();
                let r = 0.3 * (TAU64 * r_hz * t).sin();
                let m = l + r; // L+R
                let s = (l - r) + pilot * (TAU64 * 25.0 * t).sin(); // L−R with 25 Hz pilot
                let env = 1.0 + m; // stays positive (|m| < 1)
                let phi = s.atan2(1.0 + m);
                Complex32::from_polar(env as f32, phi as f32)
            })
            .collect()
    }

    #[test]
    fn cquam_recovers_left_and_right() {
        let rate = 48_000.0;
        let n = rate as usize * 2;
        let mut iq = synth_cquam(rate, n, 1000.0, 2000.0, 0.08);
        let (mut l, mut r) = (Vec::new(), Vec::new());
        let locked = CquamDecoder::new(rate, 0.1).process(&mut iq, &mut l, &mut r);
        assert!(locked, "pilot not detected");
        let (ll, lr) = (tone(&l, rate, 1000.0), tone(&l, rate, 2000.0));
        let (rl, rr) = (tone(&r, rate, 1000.0), tone(&r, rate, 2000.0));
        // Left carries 1 kHz, right carries 2 kHz, with good separation.
        assert!(ll > 0.1 && rr > 0.1, "weak channels L1k {ll} R2k {rr}");
        assert!(lr < 0.25 * ll, "crosstalk into left {lr} vs {ll}");
        assert!(rl < 0.25 * rr, "crosstalk into right {rl} vs {rr}");
    }

    #[test]
    fn mono_am_does_not_false_lock() {
        let rate = 48_000.0;
        let n = rate as usize * 2;
        // Plain AM: envelope only, no quadrature.
        let mut iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = i as f64 / rate;
                Complex32::new((1.0 + 0.5 * (TAU64 * 1000.0 * t).sin()) as f32, 0.0)
            })
            .collect();
        let (mut l, mut r) = (Vec::new(), Vec::new());
        let locked = CquamDecoder::new(rate, 0.1).process(&mut iq, &mut l, &mut r);
        assert!(!locked, "false stereo on mono AM");
        // Mono audio still comes through on the left.
        assert!(tone(&l, rate, 1000.0) > 0.1, "mono tone lost");
    }
}
