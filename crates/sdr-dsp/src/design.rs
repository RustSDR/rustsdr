//! FIR filter design from a spec (band edges, transition width, passband ripple, stopband
//! attenuation): windowed sinc (Hamming, Hann, Blackman, Kaiser) and equiripple (Parks–McClellan:
//! the Remez exchange on a dense frequency grid, written from the textbook algorithm). Filters are
//! linear phase with an odd number of real taps. Frequencies are fractions of the sample rate (0..0.5).

use crate::ln_i0;
use std::f64::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Band {
    LowPass,
    HighPass,
    BandPass,
    BandReject,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Equiripple,
    Kaiser,
    Hamming,
    Hann,
    Blackman,
}

/// What the filter must do. `f1` is the cutoff (low-pass, high-pass) or the low edge, `f2` the high
/// edge (band-pass, band-reject); each sits in the middle of a transition band `transition` wide.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub band: Band,
    pub f1: f64,
    pub f2: f64,
    pub transition: f64,
    /// Peak-to-peak passband ripple (dB).
    pub ripple_db: f64,
    /// Stopband attenuation below the passband (dB).
    pub atten_db: f64,
}

/// The most taps a design may have.
pub const MAX_TAPS: usize = 4095;

/// The bands as (from, to, gain): pass bands gain 1, stop bands 0.
fn bands(s: &Spec) -> Result<Vec<(f64, f64, f64)>, String> {
    let h = s.transition / 2.0;
    let b = match s.band {
        Band::LowPass => vec![(0.0, s.f1 - h, 1.0), (s.f1 + h, 0.5, 0.0)],
        Band::HighPass => vec![(0.0, s.f1 - h, 0.0), (s.f1 + h, 0.5, 1.0)],
        Band::BandPass => vec![(0.0, s.f1 - h, 0.0), (s.f1 + h, s.f2 - h, 1.0), (s.f2 + h, 0.5, 0.0)],
        Band::BandReject => vec![(0.0, s.f1 - h, 1.0), (s.f1 + h, s.f2 - h, 0.0), (s.f2 + h, 0.5, 1.0)],
    };
    if s.transition <= 0.0 || b.iter().any(|&(lo, hi, _)| lo >= hi || lo < 0.0 || hi > 0.5) {
        return Err("the edges and transition bands must fit between 0 and half the rate, in order".into());
    }
    Ok(b)
}

/// Passband and stopband deviations (linear) of a spec.
fn deviations(s: &Spec) -> (f64, f64) {
    let r = 10f64.powf(s.ripple_db.max(1e-4) / 20.0);
    ((r - 1.0) / (r + 1.0), 10f64.powf(-s.atten_db.max(1.0) / 20.0))
}

/// Kaiser's β for an attenuation of `atten_db`.
pub fn kaiser_beta(atten_db: f64) -> f64 {
    if atten_db > 50.0 {
        0.1102 * (atten_db - 8.7)
    } else if atten_db > 21.0 {
        0.5842 * (atten_db - 21.0).powf(0.4) + 0.07886 * (atten_db - 21.0)
    } else {
        0.0
    }
}

/// The usual first guess of the length (odd): Kaiser's formula for the windows, Herrmann's for
/// equiripple; the fixed windows by their main-lobe width.
pub fn estimate_taps(s: &Spec, m: Method) -> usize {
    let (dp, ds) = deviations(s);
    let tw = s.transition.max(1e-6);
    let n = match m {
        Method::Equiripple => (-20.0 * (dp * ds).sqrt().log10() - 13.0) / (14.6 * tw) + 1.0,
        Method::Kaiser => (s.atten_db - 7.95) / (14.36 * tw) + 1.0,
        Method::Hamming => 3.3 / tw,
        Method::Hann => 3.1 / tw,
        Method::Blackman => 5.5 / tw,
    };
    (n.ceil().max(3.0) as usize).min(MAX_TAPS) | 1
}

/// Designs the filter. `taps` 0 picks the fewest that meet the spec (equiripple and Kaiser are
/// lengthened until they do, up to `MAX_TAPS`; the fixed windows take the estimate).
pub fn design(s: &Spec, m: Method, taps: usize) -> Result<Vec<f32>, String> {
    let bands = bands(s)?;
    let one = |n: usize| match m {
        Method::Equiripple => {
            let (dp, ds) = deviations(s);
            let b: Vec<(f64, f64, f64, f64)> = bands.iter().map(|&(lo, hi, g)| (lo, hi, g, if g > 0.0 { 1.0 } else { dp / ds })).collect();
            remez(n, &b)
        }
        _ => windowed(s, &bands, n, m),
    };
    if taps > 0 {
        return Ok(one(taps.clamp(3, MAX_TAPS) | 1));
    }
    let mut n = estimate_taps(s, m);
    loop {
        let h = one(n);
        let (ripple, atten) = measure(s, &h);
        let iterate = matches!(m, Method::Equiripple | Method::Kaiser);
        if !iterate || (ripple <= s.ripple_db && atten >= s.atten_db) || n >= MAX_TAPS {
            return Ok(h);
        }
        n = (n + (n / 32).max(1) * 2).min(MAX_TAPS) | 1;
    }
}

/// Ideal response (a sum of sincs) times the window, scaled to gain 1 in the middle of the first
/// pass band.
fn windowed(s: &Spec, bands: &[(f64, f64, f64)], n: usize, m: Method) -> Vec<f32> {
    let mid = (n - 1) as f64 / 2.0;
    let lp = |fc: f64, x: f64| if x == 0.0 { 2.0 * fc } else { (TAU * fc * x).sin() / (PI * x) };
    let beta = kaiser_beta(s.atten_db);
    let i0b = ln_i0(beta);
    let h: Vec<f64> = (0..n)
        .map(|i| {
            let x = i as f64 - mid;
            let delta = if x == 0.0 { 1.0 } else { 0.0 };
            let ideal = match s.band {
                Band::LowPass => lp(s.f1, x),
                Band::HighPass => delta - lp(s.f1, x),
                Band::BandPass => lp(s.f2, x) - lp(s.f1, x),
                Band::BandReject => delta - lp(s.f2, x) + lp(s.f1, x),
            };
            let c = |k: f64| (k * TAU * i as f64 / (n - 1).max(1) as f64).cos();
            let w = match m {
                Method::Hamming => 0.54 - 0.46 * c(1.0),
                Method::Hann => 0.5 - 0.5 * c(1.0),
                Method::Blackman => 0.42 - 0.5 * c(1.0) + 0.08 * c(2.0),
                _ => {
                    let r = x / mid.max(1.0);
                    (ln_i0(beta * (1.0 - r * r).max(0.0).sqrt()) - i0b).exp()
                }
            };
            ideal * w
        })
        .collect();
    let pass = bands.iter().find(|b| b.2 > 0.0).map_or(0.0, |b| (b.0 + b.1) / 2.0);
    let g = gain(&h, pass).max(1e-12);
    h.iter().map(|t| (t / g) as f32).collect()
}

/// |H(f)| of real taps.
fn gain<T: Copy + Into<f64>>(h: &[T], f: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &t) in h.iter().enumerate() {
        let (s, c) = (TAU * f * n as f64).sin_cos();
        re += t.into() * c;
        im -= t.into() * s;
    }
    re.hypot(im)
}

/// The magnitude response in dB at `points` frequencies from 0 to half the rate.
pub fn response_db(h: &[f32], points: usize) -> Vec<f32> {
    (0..points).map(|k| (20.0 * gain(h, 0.5 * k as f64 / (points - 1).max(1) as f64).max(1e-9).log10()) as f32).collect()
}

/// The filter's peak-to-peak passband ripple and its worst stopband attenuation (dB, below the
/// nominal gain of 1), over a dense grid of the spec's bands.
pub fn measure(s: &Spec, h: &[f32]) -> (f64, f64) {
    let Ok(bands) = bands(s) else { return (f64::INFINITY, 0.0) };
    let (mut lo, mut hi, mut stop) = (f64::INFINITY, 0.0f64, 0.0f64);
    for (a, b, g) in bands {
        let n = ((b - a) * 8192.0).ceil() as usize + 1;
        for k in 0..n {
            let v = gain(h, a + (b - a) * k as f64 / (n - 1).max(1) as f64);
            if g > 0.0 {
                (lo, hi) = (lo.min(v), hi.max(v));
            } else {
                stop = stop.max(v);
            }
        }
    }
    (20.0 * (hi / lo.max(1e-12)).log10(), -20.0 * stop.max(1e-12).log10())
}

/// Parks–McClellan: the type I (odd length, symmetric) filter of `n` taps whose weighted error
/// against the bands (from, to, gain, weight) is smallest at its worst. The amplitude is a cosine
/// polynomial A(ω) = Σ a_k cos kω, k < r; the Remez exchange moves r + 1 extremal frequencies
/// until the error alternates with equal size on them, computing δ and A in barycentric form.
fn remez(n: usize, bands: &[(f64, f64, f64, f64)]) -> Vec<f32> {
    let m = (n - 1) / 2;
    let r = m + 1;
    // The dense grid: (x = cos ω, wanted gain, weight), 16 points per extremal.
    let step = 0.5 / (16 * r) as f64;
    let mut grid: Vec<(f64, f64, f64)> = Vec::new();
    for &(lo, hi, g, w) in bands {
        let k = ((hi - lo) / step).ceil().max(1.0) as usize;
        grid.extend((0..=k).map(|i| ((TAU * (lo + (hi - lo) * i as f64 / k as f64)).cos(), g, w)));
    }
    // Band edges always stay candidates for an extremum.
    let mut edges = vec![false; grid.len()];
    let mut at = 0;
    for &(lo, hi, ..) in bands {
        let k = ((hi - lo) / step).ceil().max(1.0) as usize;
        edges[at] = true;
        edges[at + k] = true;
        at += k + 1;
    }
    let g = grid.len();
    let mut ext: Vec<usize> = (0..=r).map(|i| i * (g - 1) / r).collect();
    let mut interp = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..100 {
        let x: Vec<f64> = ext.iter().map(|&i| grid[i].0).collect();
        let b = bary(&x);
        let (mut num, mut den) = (0.0, 0.0);
        for (i, &e) in ext.iter().enumerate() {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            num += b[i] * grid[e].1;
            den += sign * b[i] / grid[e].2;
        }
        let delta = num / den;
        // Interpolate A through the first r extremals at D − (−1)^i δ / W.
        let xs = x[..r].to_vec();
        let c: Vec<f64> = (0..r).map(|i| grid[ext[i]].1 - if i % 2 == 0 { 1.0 } else { -1.0 } * delta / grid[ext[i]].2).collect();
        let d = bary(&xs);
        let err: Vec<f64> = grid.iter().map(|&(xg, dg, wg)| wg * (dg - eval(&xs, &c, &d, xg))).collect();
        interp = (xs, c, d);
        // New extremal set: local extrema at least |δ| big, alternating in sign, r + 1 of them.
        let mut cand: Vec<usize> = (0..g)
            .filter(|&k| {
                let e = err[k];
                let ge = |j: Option<&f64>| j.is_none_or(|&o| if e > 0.0 { e >= o } else { e <= o });
                (edges[k] || (ge(k.checked_sub(1).map(|j| &err[j])) && ge(err.get(k + 1)))) && e.abs() >= delta.abs() * (1.0 - 1e-9)
            })
            .collect();
        let mut alt: Vec<usize> = Vec::new();
        for k in cand.drain(..) {
            match alt.last() {
                Some(&l) if (err[l] > 0.0) == (err[k] > 0.0) => {
                    if err[k].abs() > err[l].abs() {
                        *alt.last_mut().unwrap() = k;
                    }
                }
                _ => alt.push(k),
            }
        }
        while alt.len() > r + 1 {
            if err[alt[0]].abs() < err[alt[alt.len() - 1]].abs() {
                alt.remove(0);
            } else {
                alt.pop();
            }
        }
        if alt.len() < r + 1 || alt == ext {
            break;
        }
        let worst = err.iter().fold(0.0f64, |a, e| a.max(e.abs()));
        ext = alt;
        if worst - delta.abs() <= 1e-9 * delta.abs().max(1e-300) {
            break;
        }
    }
    // Frequency sampling of A at the n points k/n gives the taps exactly (A has degree m).
    let (xs, c, d) = interp;
    let a: Vec<f64> = (0..=m).map(|k| eval(&xs, &c, &d, (TAU * k as f64 / n as f64).cos())).collect();
    (0..n)
        .map(|i| {
            let t = i as f64 - m as f64;
            let s: f64 = (1..=m).map(|k| 2.0 * a[k] * (TAU * k as f64 * t / n as f64).cos()).sum();
            ((a[0] + s) / n as f64) as f32
        })
        .collect()
}

/// Barycentric weights 1 / Π (x_i − x_j), computed in logs (each factor doubled, which keeps
/// Chebyshev-like sets near 1) and scaled by a common factor, which cancels where they are used.
fn bary(x: &[f64]) -> Vec<f64> {
    let logs: Vec<(f64, f64)> = (0..x.len())
        .map(|i| {
            let (mut l, mut sign) = (0.0, 1.0);
            for j in (0..x.len()).filter(|&j| j != i) {
                let d = 2.0 * (x[i] - x[j]);
                sign *= d.signum();
                l -= d.abs().max(1e-300).ln();
            }
            (l, sign)
        })
        .collect();
    let top = logs.iter().fold(f64::MIN, |a, l| a.max(l.0));
    logs.iter().map(|&(l, s)| s * (l - top).exp()).collect()
}

/// Barycentric interpolation through (x_i, c_i) with weights `d`.
fn eval(x: &[f64], c: &[f64], d: &[f64], at: f64) -> f64 {
    let (mut num, mut den) = (0.0, 0.0);
    for i in 0..x.len() {
        let dx = at - x[i];
        if dx.abs() < 1e-14 {
            return c[i];
        }
        num += d[i] * c[i] / dx;
        den += d[i] / dx;
    }
    num / den
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lp() -> Spec {
        Spec { band: Band::LowPass, f1: 0.125, f2: 0.0, transition: 0.05, ripple_db: 0.5, atten_db: 60.0 }
    }

    /// Equiripple meets the spec close to Herrmann's estimate, and is shorter than Kaiser.
    #[test]
    fn equiripple_meets_the_spec() {
        let s = lp();
        let h = design(&s, Method::Equiripple, 0).unwrap();
        let (ripple, atten) = measure(&s, &h);
        assert!(ripple <= 0.5 && atten >= 60.0, "{} taps: ripple {ripple:.3} dB, attenuation {atten:.1} dB", h.len());
        assert!(h.len() <= estimate_taps(&s, Method::Equiripple) + 8, "{} taps", h.len());
        let k = design(&s, Method::Kaiser, 0).unwrap();
        let (kr, ka) = measure(&s, &k);
        assert!(kr <= 0.5 && ka >= 60.0, "Kaiser {} taps: {kr:.3} dB, {ka:.1} dB", k.len());
        assert!(h.len() < k.len(), "equiripple {} taps, Kaiser {}", h.len(), k.len());
        // Linear phase: symmetric taps.
        assert!(h.iter().zip(h.iter().rev()).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    /// Equal ripple: the stopband peaks of a fixed-length design are all about as high.
    #[test]
    fn equiripple_ripples_are_equal() {
        let s = lp();
        let h = design(&s, Method::Equiripple, 51).unwrap();
        let db = response_db(&h, 4097);
        let stop: Vec<f32> = db[(0.15 * 2.0 * 4096.0) as usize..].to_vec();
        let peaks: Vec<f32> = (1..stop.len() - 1).filter(|&i| stop[i] > stop[i - 1] && stop[i] >= stop[i + 1]).map(|i| stop[i]).collect();
        let (lo, hi) = peaks.iter().fold((f32::MAX, f32::MIN), |(a, b), &p| (a.min(p), b.max(p)));
        assert!(peaks.len() >= 8 && hi - lo < 0.5, "{peaks:?}");
    }

    #[test]
    fn band_pass_high_pass_and_band_reject() {
        for band in [Band::HighPass, Band::BandPass, Band::BandReject] {
            let s = Spec { band, f1: 0.15, f2: 0.3, transition: 0.04, ripple_db: 1.0, atten_db: 50.0 };
            for m in [Method::Equiripple, Method::Kaiser] {
                let h = design(&s, m, 0).unwrap();
                let (ripple, atten) = measure(&s, &h);
                assert!(ripple <= 1.0 && atten >= 50.0, "{band:?} {m:?} {} taps: {ripple:.3} dB, {atten:.1} dB", h.len());
            }
        }
        // The fixed windows reach their own attenuation: Hamming about 53 dB, Blackman about 74.
        let s = Spec { atten_db: 50.0, ..lp() };
        assert!(measure(&s, &design(&s, Method::Hamming, 0).unwrap()).1 > 45.0);
        assert!(measure(&s, &design(&s, Method::Blackman, 0).unwrap()).1 > 70.0);
    }

    #[test]
    fn rejects_edges_out_of_order() {
        let s = Spec { band: Band::BandPass, f1: 0.3, f2: 0.2, ..lp() };
        assert!(design(&s, Method::Equiripple, 0).is_err());
        assert!(design(&Spec { f1: 0.49, ..lp() }, Method::Kaiser, 0).is_err());
    }
}
