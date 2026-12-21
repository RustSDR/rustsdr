//! Delay and phase of one channel against the reference channel, from the peak of their
//! cross-correlation (FFT, zero-padded so every lag within ±n is linear, not circular).

use rustfft::FftPlanner;
use sdr_core::Complex32;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Estimate {
    /// Integer lag: `other[k + delay]` matches `reference[k]` (positive = `other` is late).
    pub delay: isize,
    /// Sub-sample part of the delay (parabolic fit to the peak), −0.5..0.5. Across frequency this
    /// is the linear phase slope between the channels.
    pub frac: f32,
    /// Phase of `other` relative to `reference` at the peak, radians.
    pub phase_rad: f32,
    /// Normalised peak, 0..1: 1 = identical signals, ~0 = unrelated.
    pub coherence: f32,
}

pub fn estimate(reference: &[Complex32], other: &[Complex32]) -> Estimate {
    estimate_each(reference, &[other])[0]
}

/// [`estimate`] for each of `others` against one reference, whose FFT is taken once. All are cut
/// to the shortest length.
pub fn estimate_each(reference: &[Complex32], others: &[&[Complex32]]) -> Vec<Estimate> {
    let n = others.iter().map(|o| o.len()).fold(reference.len(), usize::min);
    if n == 0 {
        return vec![Estimate::default(); others.len()];
    }
    let size = (2 * n).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let (fwd, inv) = (
        planner.plan_fft_forward(size),
        planner.plan_fft_inverse(size),
    );
    let pad = |x: &[Complex32]| {
        let mut v = x[..n].to_vec();
        v.resize(size, Complex32::default());
        v
    };
    let energy = |x: &[Complex32]| x[..n].iter().map(|z| z.norm_sqr()).sum::<f32>();
    let mut r = pad(reference);
    fwd.process(&mut r);
    let ref_energy = energy(reference);
    others
        .iter()
        .map(|other| {
            let mut o = pad(other);
            fwd.process(&mut o);
            for (oi, ri) in o.iter_mut().zip(&r) {
                *oi *= ri.conj();
            }
            inv.process(&mut o); // o[l] = Σ other[k + l] · reference*[k], negative l wrapped to the end
            let (best, _) = o
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.norm_sqr().total_cmp(&b.1.norm_sqr()))
                .expect("non-empty");
            let at = |i: isize| o[i.rem_euclid(size as isize) as usize].norm();
            let delay = if best >= size / 2 {
                best as isize - size as isize
            } else {
                best as isize
            };
            let (a, b, c) = (at(delay - 1), at(delay), at(delay + 1));
            let den = a - 2.0 * b + c;
            let frac = if den.abs() > 0.0 {
                (0.5 * (a - c) / den).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let norm = (ref_energy * energy(other)).sqrt() * size as f32;
            Estimate {
                delay,
                frac,
                phase_rad: o[best].arg(),
                coherence: if norm > 0.0 {
                    o[best].norm() / norm
                } else {
                    0.0
                },
            }
        })
        .collect()
}

/// Residual delay, phase spread and phase drift of one channel over repeated estimates
/// (`rustsdr test --coherent`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stability {
    /// Largest |delay + frac| seen after alignment, samples.
    pub max_residual_delay: f32,
    /// Max − min of the unwrapped phase, degrees.
    pub phase_spread_deg: f32,
    /// Least-squares slope of the unwrapped phase, degrees per minute.
    pub drift_deg_per_min: f32,
    pub min_coherence: f32,
}

/// `series`: (seconds, estimate) for one channel, in time order.
pub fn stability(series: &[(f64, Estimate)]) -> Stability {
    let mut phase: Vec<f64> = Vec::with_capacity(series.len());
    for (_, e) in series {
        let p = e.phase_rad as f64;
        let unwrapped = match phase.last() {
            Some(&last) => {
                last + (p - last + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU)
                    - std::f64::consts::PI
            }
            None => p,
        };
        phase.push(unwrapped);
    }
    let n = series.len() as f64;
    let (mt, mp) = (
        series.iter().map(|s| s.0).sum::<f64>() / n,
        phase.iter().sum::<f64>() / n,
    );
    let (mut num, mut den) = (0.0, 0.0);
    for ((t, _), p) in series.iter().zip(&phase) {
        num += (t - mt) * (p - mp);
        den += (t - mt).powi(2);
    }
    let slope = if den > 0.0 { num / den } else { 0.0 };
    let (lo, hi) = phase
        .iter()
        .fold((f64::MAX, f64::MIN), |(l, h), p| (l.min(*p), h.max(*p)));
    Stability {
        max_residual_delay: series
            .iter()
            .map(|(_, e)| (e.delay as f32 + e.frac).abs())
            .fold(0.0, f32::max),
        phase_spread_deg: if series.is_empty() {
            0.0
        } else {
            (hi - lo).to_degrees() as f32
        },
        drift_deg_per_min: (slope * 60.0).to_degrees() as f32,
        min_coherence: series.iter().map(|(_, e)| e.coherence).fold(1.0, f32::min),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::noise;

    #[test]
    fn recovers_offset_and_phase() {
        let x = noise(1, 30_000);
        for (lag, ph) in [(0isize, 0.3f32), (17, -2.0), (-250, 1.0), (4000, 3.0)] {
            // other[k] = x[k - lag] · e^{jφ} (other late by `lag`)
            let other: Vec<Complex32> = (0..16_000)
                .map(|k| x[(k as isize - lag + 5000) as usize] * Complex32::from_polar(1.0, ph))
                .collect();
            let e = estimate(&x[5000..21_000], &other);
            assert_eq!(e.delay, lag);
            assert!((e.phase_rad - ph).abs() < 1e-3, "{e:?}");
            assert!(e.frac.abs() < 0.05, "{e:?}");
            let overlap = 1.0 - lag.unsigned_abs() as f32 / 16_000.0;
            assert!((e.coherence - overlap).abs() < 0.02, "{e:?}");
        }
    }

    #[test]
    fn each_against_one_reference_matches_one_at_a_time() {
        let x: Vec<Complex32> = (0..4096).map(|k| Complex32::from_polar(1.0, (k * k % 977) as f32 * 0.37)).collect();
        let late: Vec<Complex32> = x[7..].iter().map(|z| z * Complex32::from_polar(1.0, 0.8)).collect();
        let early: Vec<Complex32> = std::iter::repeat_n(Complex32::default(), 3).chain(x.iter().copied()).collect();
        let each = estimate_each(&x, &[&x, &late, &early]);
        let m = late.len(); // all are cut to the shortest
        assert_eq!(each, [estimate(&x[..m], &x[..m]), estimate(&x[..m], &late), estimate(&x[..m], &early[..m])]);
        assert_eq!((each[0].delay, each[1].delay, each[2].delay), (0, -7, 3));
    }

    #[test]
    fn drift_statistics() {
        // 10°/min drift, sampled every 10 s for 2 min, crossing the ±180° wrap.
        let series: Vec<(f64, Estimate)> = (0..13)
            .map(|i| {
                let t = i as f64 * 10.0;
                let deg = 175.0 + t / 6.0;
                let wrapped = (deg + 180.0f64).rem_euclid(360.0) - 180.0;
                (
                    t,
                    Estimate {
                        delay: 0,
                        frac: 0.1,
                        phase_rad: wrapped.to_radians() as f32,
                        coherence: 0.95,
                    },
                )
            })
            .collect();
        let s = stability(&series);
        assert!((s.drift_deg_per_min - 10.0).abs() < 0.01, "{s:?}");
        assert!((s.phase_spread_deg - 20.0).abs() < 0.01, "{s:?}");
        assert!((s.max_residual_delay - 0.1).abs() < 1e-6);
        assert_eq!(s.min_coherence, 0.95);
    }
}
