//! Doppler curve physics, with emission-time kinematics: the frequency heard at observation time
//! t_obs was produced at emission time t_e where t_obs = t_e + r(t_e)/c, and the shift is set by the
//! range rate at t_e.
// Ported from dopplertrack (doppler.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::geo::{P3, dist};

/// Speed of sound in air (m/s) at a temperature.
pub fn speed_of_sound(temp_c: f64) -> f64 {
    331.3 * (1.0 + temp_c / 273.15).sqrt()
}

/// The speed of sound at 15 °C, the default everywhere.
pub fn default_c() -> f64 {
    speed_of_sound(15.0)
}

/// Frequency heard from a source of rest frequency f0 with range rate dr/dt (positive = receding).
pub fn observed_frequency(f0: f64, range_rate: f64, c: f64) -> f64 {
    f0 * c / (c + range_rate)
}

/// Observation-time offsets and frequency ratios f/f0 of a straight constant-speed pass at speed
/// `v` and CPA slant distance `d`, relative to the emission-time CPA, over ±`span` s in `n` steps.
pub fn shape(v: f64, d: f64, c: f64, span: f64, n: usize) -> (Vec<f64>, Vec<f64>) {
    crate::linspace(-span, span, n)
        .into_iter()
        .map(|tau| {
            let r = (d * d + (v * tau).powi(2)).sqrt();
            (tau + r / c, c / (c + v * v * tau / r))
        })
        .unzip()
}

/// Frequency heard at each of `t_obs` from a straight pass of rest frequency `f0`, speed `v`, CPA
/// slant distance `d` and emission-time CPA `t_cpa_emit`; NaN outside ±600 s of emission time.
pub fn ideal_curve(t_obs: &[f64], f0: f64, v: f64, d: f64, t_cpa_emit: f64, c: f64) -> Vec<f64> {
    let (dto, ratio) = shape(v, d, c, 600.0, 4001);
    let tobs: Vec<f64> = dto.iter().map(|x| x + t_cpa_emit).collect();
    let f: Vec<f64> = ratio.iter().map(|r| f0 * r).collect();
    t_obs.iter().map(|&t| interp(t, &tobs, &f)).collect()
}

/// (f0, v) from the approach and recede asymptotes: f_pre = f0 c/(c-v), f_post = f0 c/(c+v).
pub fn from_endpoints(f_pre: f64, f_post: f64, c: f64) -> (f64, f64) {
    let v = c * (f_pre - f_post) / (f_pre + f_post);
    (f_pre * (c - v) / c, v)
}

/// What a stationary observer at `obs` hears from a sampled trajectory: observation times and the
/// frequency ratio f/f0 at each emission time `t_e`.
pub fn curve_from_trajectory(t_e: &[f64], pos: &[P3], obs: P3, c: f64) -> (Vec<f64>, Vec<f64>) {
    let r: Vec<f64> = pos.iter().map(|p| dist(*p, obs)).collect();
    let rr = gradient(&r, t_e);
    let t_obs = t_e.iter().zip(&r).map(|(t, r)| t + r / c).collect();
    (t_obs, rr.iter().map(|&x| observed_frequency(1.0, x, c)).collect())
}

/// Linear interpolation of (xp, fp) at x, xp ascending; NaN outside [xp[0], xp[last]].
pub fn interp(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    let n = xp.len();
    if n == 0 || !(x >= xp[0] && x <= xp[n - 1]) {
        return f64::NAN;
    }
    let i = xp.partition_point(|&v| v <= x);
    if i >= n {
        return fp[n - 1];
    }
    let (x0, x1) = (xp[i - 1], xp[i]);
    let w = if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.0 };
    fp[i - 1] + (fp[i] - fp[i - 1]) * w
}

/// dy/dx as numpy's gradient: second-order central differences inside, one-sided at the ends.
pub fn gradient(y: &[f64], x: &[f64]) -> Vec<f64> {
    let n = y.len();
    if n < 2 {
        return vec![0.0; n];
    }
    (0..n)
        .map(|i| {
            if i == 0 {
                (y[1] - y[0]) / (x[1] - x[0])
            } else if i == n - 1 {
                (y[n - 1] - y[n - 2]) / (x[n - 1] - x[n - 2])
            } else {
                let (hs, hd) = (x[i] - x[i - 1], x[i + 1] - x[i]);
                (hs * hs * y[i + 1] + (hd * hd - hs * hs) * y[i] - hd * hd * y[i - 1]) / (hs * hd * (hd + hs))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ideal_curve_matches_a_sampled_straight_trajectory() {
        let c = 340.0;
        let (v, d, t0) = (100.0, 2000.0, 1000.0);
        let t: Vec<f64> = (0..2000).map(|i| i as f64).collect();
        let pos: Vec<P3> = t.iter().map(|&t| [v * (t - t0), 0.0, d]).collect();
        let (to, ratio) = curve_from_trajectory(&t, &pos, [0.0; 3], c);
        let ideal = ideal_curve(&to[900..1100], 1.0, v, d, t0, c);
        for (a, b) in ideal.iter().zip(&ratio[900..1100]) {
            assert!((a - b).abs() < 1e-3, "{a} {b}");
        }
        // heard CPA: emission CPA plus d/c, where the ratio crosses 1
        let k = ratio.iter().position(|&r| r < 1.0).unwrap();
        assert!((to[k] - (t0 + d / c)).abs() < 1.5);
        let (f0, vv) = from_endpoints(120.0 * c / (c - v), 120.0 * c / (c + v), c);
        assert!((f0 - 120.0).abs() < 1e-9 && (vv - v).abs() < 1e-9);
    }

    #[test]
    fn interp_is_nan_outside() {
        let xp = [0.0, 1.0, 2.0];
        let fp = [0.0, 10.0, 30.0];
        assert_eq!(interp(1.5, &xp, &fp), 20.0);
        assert_eq!(interp(2.0, &xp, &fp), 30.0);
        assert!(interp(-0.1, &xp, &fp).is_nan() && interp(f64::NAN, &xp, &fp).is_nan());
    }
}
