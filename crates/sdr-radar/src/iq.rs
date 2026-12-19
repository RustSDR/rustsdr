//! I/Q balance. A receiver whose I and Q paths differ a little in gain or are not exactly 90° apart
//! turns every signal at +f into a faint copy at −f, so one echo shows as a mover both coming closer
//! and moving away. The fix is the classical Gram–Schmidt orthogonalisation of the two paths from
//! their own statistics (no test signal): remove the mean, give I and Q equal power, and take out
//! the part of Q that follows I.

use sdr_core::Complex32;

/// Balances `z` in place from its own second-order statistics.
pub fn balance(z: &mut [Complex32]) {
    let n = z.len();
    if n < 2 {
        return;
    }
    let mean = z.iter().fold(Complex32::new(0.0, 0.0), |a, &b| a + b) / n as f32;
    let (mut ii, mut qq, mut iq) = (0f64, 0f64, 0f64);
    for v in z.iter_mut() {
        *v -= mean;
        ii += (v.re as f64).powi(2);
        qq += (v.im as f64).powi(2);
        iq += v.re as f64 * v.im as f64;
    }
    if ii <= 0.0 || qq <= 0.0 {
        return;
    }
    // Q minus its projection on I, then both scaled to I's level.
    let k = iq / ii;
    let q_rest = qq - k * iq;
    if q_rest <= 0.0 {
        return;
    }
    let g = (ii / q_rest).sqrt();
    for v in z.iter_mut() {
        let q = (v.im as f64 - k * v.re as f64) * g;
        v.im = q as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Power at `hz` (a one-bin DFT), relative to the total.
    fn power_at(z: &[Complex32], hz: f64, fs: f64) -> f64 {
        let s = z.iter().enumerate().fold((0f64, 0f64), |a, (i, v)| {
            let (sin, cos) = (-TAU * hz * i as f64 / fs).sin_cos();
            (a.0 + v.re as f64 * cos - v.im as f64 * sin, a.1 + v.re as f64 * sin + v.im as f64 * cos)
        });
        (s.0 * s.0 + s.1 * s.1) / (z.len() as f64).powi(2)
    }

    #[test]
    fn an_unbalanced_tone_loses_its_mirror() {
        // A tone at +1 kHz through I/Q paths 10 % apart in gain and 5° off square: a mirror about
        // 25 dB down at −1 kHz.
        let (fs, f, n) = (100e3, 1e3, 10_000);
        let (gain, skew) = (1.1f64, 5f64.to_radians());
        let mut z: Vec<Complex32> = (0..n)
            .map(|i| {
                let ph = TAU * f * i as f64 / fs;
                Complex32::new(ph.cos() as f32, (gain * (ph + skew).sin()) as f32)
            })
            .collect();
        let image = |z: &[Complex32]| 10.0 * (power_at(z, -f, fs) / power_at(z, f, fs)).log10();
        assert!(image(&z) > -30.0, "{}", image(&z));
        balance(&mut z);
        assert!(image(&z) < -60.0, "{}", image(&z));
    }
}
