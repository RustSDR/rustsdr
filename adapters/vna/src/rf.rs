//! What an antenna analyser shows, from textbook transmission-line formulas: impedance, SWR, return
//! loss, the series L or C, Q; resonance and SWR bandwidth; cable loss from an open-ended cable;
//! time domain (bandpass TDR) for cable length and faults; one-port short/open/load calibration
//! (the three-term error model); Touchstone and CSV files. Reference impedance 50 Ω.
//
// The .s2p layout with S12 and S22 written as 0 follows NanoVNA Saver src/NanoVNASaver/Touchstone.py and
// Windows/Files.py (GPL-3.0-or-later), © 2019, 2020 Rune B. Broberg, © 2020, 2021 NanoVNA-Saver Authors.

use super::{C64, Point, Span};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const Z0: f64 = 50.0;
/// Speed of light, m/s.
pub const C0: f64 = 299_792_458.0;

/// Impedance from a reflection coefficient.
pub fn z(g: C64) -> C64 {
    Z0 * (1.0 + g) / (1.0 - g)
}

/// Reflection coefficient of an impedance.
pub fn gamma(z: C64) -> C64 {
    (z - Z0) / (z + Z0)
}

pub fn swr(g: C64) -> f64 {
    let m = g.norm();
    if m >= 1.0 { f64::INFINITY } else { (1.0 + m) / (1.0 - m) }
}

/// Return loss, dB (positive: 20 dB means a hundredth of the power comes back).
pub fn return_loss_db(g: C64) -> f64 {
    -20.0 * g.norm().log10()
}

/// One-way loss of a cable whose far end is open (or shorted): half the return loss.
pub fn cable_loss_db(g: C64) -> f64 {
    return_loss_db(g) / 2.0
}

/// The series inductance (H, positive) or capacitance (F, negative) that gives impedance `z`'s
/// reactance at `hz`.
pub fn series_lc(z: C64, hz: f64) -> f64 {
    let w = 2.0 * PI * hz;
    if z.im >= 0.0 { z.im / w } else { 1.0 / (w * z.im) }
}

/// Q of the series equivalent: |X| / R.
pub fn q(z: C64) -> f64 {
    z.im.abs() / z.re.max(1e-12)
}

/// A reflection `g` seen through `metres` of line with velocity factor `vf` and `loss_db` one way.
pub fn line(g: C64, hz: f64, metres: f64, vf: f64, loss_db: f64) -> C64 {
    let beta = 2.0 * PI * hz / (C0 * vf);
    g * 10f64.powf(-2.0 * loss_db / 20.0) * C64::from_polar(1.0, -2.0 * beta * metres)
}

/// Index of the lowest SWR.
pub fn min_swr(p: &[Point]) -> Option<usize> {
    (0..p.len()).min_by(|&a, &b| p[a].s11.norm().total_cmp(&p[b].s11.norm()))
}

/// The resonant frequency: where the reactance crosses zero going up (a series resonance; going
/// down is a parallel one), the crossing nearest the lowest SWR.
pub fn resonance(p: &[Point]) -> Option<f64> {
    let best = p[min_swr(p)?].hz;
    p.windows(2)
        .filter_map(|w| {
            let (xa, xb) = (z(w[0].s11).im, z(w[1].s11).im);
            (xa < 0.0 && xb >= 0.0).then(|| w[0].hz + (w[1].hz - w[0].hz) * (-xa / (xb - xa)))
        })
        .min_by(|a, b| (a - best).abs().total_cmp(&(b - best).abs()))
}

/// The band around the lowest SWR where the SWR stays at or below `limit` (edges interpolated);
/// `None` when even the lowest is above it. A band that runs off the sweep ends at its edge.
pub fn swr_band(p: &[Point], limit: f64) -> Option<(f64, f64)> {
    let m = min_swr(p)?;
    let s = |i: usize| swr(p[i].s11);
    if s(m) > limit {
        return None;
    }
    let edge = |i: usize, j: usize| {
        let (a, b) = (s(i), s(j).min(1e9));
        p[i].hz + (p[j].hz - p[i].hz) * ((limit - a) / (b - a)).clamp(0.0, 1.0)
    };
    let lo = (0..m).rev().find(|&i| s(i) > limit).map_or(p[0].hz, |i| edge(i + 1, i));
    let hi = (m + 1..p.len()).find(|&i| s(i) > limit).map_or(p[p.len() - 1].hz, |i| edge(i - 1, i));
    Some((lo, hi))
}

/// Time domain: the reflection along the cable (bandpass, Hann window), level 1 for a full
/// reflection, in `bins` steps from 0 to `max_m` metres or to where it starts to repeat
/// ([`tdr_repeat_m`]), whichever is nearer. Distances use the velocity factor `vf`.
pub struct Tdr {
    pub metres: Vec<f64>,
    pub level: Vec<f64>,
}

/// Where the TDR repeats: c·vf / (2·step).
pub fn tdr_repeat_m(p: &[Point], vf: f64) -> f64 {
    let n = p.len().max(2);
    let df = (p.last().map_or(0.0, |l| l.hz) - p.first().map_or(0.0, |f| f.hz)) / (n - 1) as f64;
    C0 * vf / 2.0 / df.max(1.0)
}

pub fn tdr(p: &[Point], vf: f64, max_m: f64, bins: usize) -> Tdr {
    let n = p.len();
    if n < 3 {
        return Tdr { metres: Vec::new(), level: Vec::new() };
    }
    let w: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / (n - 1) as f64).cos()).collect();
    let sum: f64 = w.iter().sum();
    let t_max = 2.0 * tdr_repeat_m(p, vf).min(max_m) / (C0 * vf);
    let (metres, level) = (0..bins)
        .map(|k| {
            let t = t_max * k as f64 / bins as f64;
            let h: C64 = p.iter().zip(&w).map(|(pt, wi)| pt.s11 * *wi * C64::from_polar(1.0, 2.0 * PI * pt.hz * t)).sum();
            (C0 * vf * t / 2.0, h.norm() / sum)
        })
        .unzip();
    Tdr { metres, level }
}

/// The reflections in a TDR, strongest first: (metres, level) of the peaks at least a quarter of
/// the strongest, at most 5, each refined between its bins.
pub fn tdr_peaks(t: &Tdr) -> Vec<(f64, f64)> {
    let l = &t.level;
    let top = l.iter().copied().fold(0.0, f64::max);
    let mut out: Vec<(f64, f64)> = (0..l.len())
        .filter(|&i| {
            let (a, b) = (if i > 0 { l[i - 1] } else { 0.0 }, l.get(i + 1).copied().unwrap_or(0.0));
            l[i] >= 0.25 * top && l[i] > 0.0 && l[i] >= a && l[i] > b
        })
        .map(|i| {
            let (a, b, c) = (if i > 0 { l[i - 1] } else { l[i] }, l[i], l.get(i + 1).copied().unwrap_or(l[i]));
            let d = a - 2.0 * b + c;
            let off = if d.abs() > 1e-12 { (0.5 * (a - c) / d).clamp(-0.5, 0.5) } else { 0.0 };
            let step = t.metres.get(1).map_or(0.0, |m| m - t.metres[0]);
            ((t.metres[i] + off * step).max(0.0), b)
        })
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(5);
    out
}

/// One-port calibration from a short, an open and a load measured on the same span, for an
/// error box that is the same on every sweep (it also works on top of the device's own calibration).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sol {
    pub span: Span,
    pub short: Vec<C64>,
    pub open: Vec<C64>,
    pub load: Vec<C64>,
}

impl Sol {
    /// The error terms at point `i`: directivity e00, source match e11, tracking e10·e01.
    fn terms(&self, i: usize) -> (C64, C64, C64) {
        let e00 = self.load[i];
        let (o, s) = (self.open[i] - e00, self.short[i] - e00);
        let e11 = (o + s) / (o - s);
        (e00, e11, o * (1.0 - e11))
    }

    /// The true reflection behind a measured one at point `i`.
    pub fn correct(&self, i: usize, measured: C64) -> C64 {
        let (e00, e11, t) = self.terms(i);
        let d = measured - e00;
        d / (t + e11 * d)
    }

    pub fn fits(&self, span: &Span) -> bool {
        self.span == *span && [&self.short, &self.open, &self.load].iter().all(|v| v.len() == span.points)
    }
}

/// A Touchstone 1.1 file (`# HZ S RI R 50`): S11 only (.s1p), or S11 and S21 with S12 and S22 as 0,
/// as the analyser does not measure them (.s2p).
pub fn touchstone(p: &[Point], two_port: bool) -> String {
    let mut s = String::from("! RustSDR antenna analyser\n");
    if two_port {
        s += "! S12 and S22 are not measured and written as 0\n";
    }
    s += "# HZ S RI R 50\n";
    for pt in p {
        s += &format!("{} {} {}", pt.hz, pt.s11.re, pt.s11.im);
        if two_port {
            let t = pt.s21.unwrap_or_default();
            s += &format!(" {} {} 0 0 0 0", t.re, t.im);
        }
        s += "\n";
    }
    s
}

/// A CSV of every point with what the charts show.
pub fn csv(p: &[Point]) -> String {
    let mut s = String::from("frequency_hz,s11_re,s11_im,swr,return_loss_db,r_ohm,x_ohm,s21_re,s21_im\n");
    for pt in p {
        let zz = z(pt.s11);
        let (a, b) = pt.s21.map_or((String::new(), String::new()), |t| (t.re.to_string(), t.im.to_string()));
        s += &format!("{},{},{},{:.4},{:.3},{:.3},{:.3},{a},{b}\n", pt.hz, pt.s11.re, pt.s11.im, swr(pt.s11), return_loss_db(pt.s11), zz.re, zz.im);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol, "{a} vs {b}");
    }

    fn pts(lo: f64, hi: f64, n: usize, g: impl Fn(f64) -> C64) -> Vec<Point> {
        (0..n).map(|i| lo + (hi - lo) * i as f64 / (n - 1) as f64).map(|hz| Point { hz, s11: g(hz), s21: None }).collect()
    }

    #[test]
    fn known_loads() {
        let g = gamma(C64::new(100.0, 0.0));
        near(g.re, 1.0 / 3.0, 1e-12);
        near(swr(g), 2.0, 1e-12);
        near(return_loss_db(g), 9.542, 1e-3);
        near(swr(gamma(C64::new(25.0, 0.0))), 2.0, 1e-12);
        near(swr(gamma(C64::new(50.0, 50.0))), 2.618, 1e-3);
        assert_eq!(swr(gamma(C64::new(50.0, 0.0))), 1.0);
        assert!(swr(C64::new(-1.0, 0.0)).is_infinite());
        let zz = z(gamma(C64::new(30.0, -20.0)));
        near(zz.re, 30.0, 1e-9);
        near(zz.im, -20.0, 1e-9);
        // 1 µH is +62.83 Ω at 10 MHz; 1 nF is −159.15 Ω at 1 MHz.
        near(series_lc(C64::new(50.0, 62.832), 10e6), 1e-6, 1e-10);
        near(series_lc(C64::new(50.0, -159.155), 1e6), -1e-9, 1e-13);
        near(q(C64::new(10.0, 63.0)), 6.3, 1e-9);
        // An open cable with 1 dB loss each way comes back 2 dB down.
        near(cable_loss_db(line(C64::new(1.0, 0.0), 7e6, 20.0, 0.66, 1.0)), 1.0, 1e-9);
    }

    #[test]
    fn quarter_wave_open_stub_is_a_short() {
        // 5 m of line, velocity 0.66: a quarter wave at c·0.66/(4·5) = 9.893 MHz, where it looks like a short.
        let f0 = C0 * 0.66 / 20.0;
        let p = pts(5e6, 15e6, 401, |hz| line(C64::new(1.0, 0.0), hz, 5.0, 0.66, 0.0));
        let r = resonance(&p).unwrap();
        near(r, f0, 1e3);
        let zz = z(line(C64::new(1.0, 0.0), f0, 5.0, 0.66, 0.0));
        assert!(zz.norm() < 1e-6, "{zz}");
    }

    #[test]
    fn dipole_resonance_and_bandwidth() {
        // The antenna calculator's worked example: Za 625.8 Ω, R 73 Ω on 50 Ω gives SWR 2 at ±3.66 %
        // of f0 (a 1.5:1 band does not exist: 73 Ω alone is 1.46).
        let za = 120.0 * ((1.0f64 / 0.002).ln() - 1.0);
        let p = pts(130e6, 160e6, 601, |hz| gamma(C64::new(73.0, za * PI / 2.0 * (hz / 145e6 - 1.0))));
        near(resonance(&p).unwrap(), 145e6, 1e3);
        near(swr(p[min_swr(&p).unwrap()].s11), 1.46, 1e-3);
        let (lo, hi) = swr_band(&p, 2.0).unwrap();
        near(lo, 145e6 * (1.0 - 0.0366), 0.1e6);
        near(hi, 145e6 * (1.0 + 0.0366), 0.1e6);
        assert!(swr_band(&p, 1.4).is_none());
        // A band wider than the sweep ends at the sweep's edges.
        let narrow = &p[290..310];
        assert_eq!(swr_band(narrow, 2.0), Some((narrow[0].hz, narrow[19].hz)));
    }

    #[test]
    fn tdr_finds_the_cable_end() {
        // 10 m of coax (velocity 0.66), open far end; a 50 Ω cable shows nothing before it.
        let p = pts(1e6, 200e6, 401, |hz| line(C64::new(1.0, 0.0), hz, 10.0, 0.66, 0.2));
        let t = tdr(&p, 0.66, f64::INFINITY, 1024);
        let peaks = tdr_peaks(&t);
        near(peaks[0].0, 10.0, 0.25);
        assert!(peaks[0].1 > 0.9 && peaks[0].1 < 1.0, "{peaks:?}");
        // Repeats after c·vf/(2·Δf): about 199 m here.
        near(tdr_repeat_m(&p, 0.66), C0 * 0.66 / 2.0 / (199e6 / 400.0), 1e-6);
        near(*t.metres.last().unwrap(), tdr_repeat_m(&p, 0.66) * 1023.0 / 1024.0, 1e-6);
        // Only the first 20 m, finer: the same end.
        near(tdr_peaks(&tdr(&p, 0.66, 20.0, 256))[0].0, 10.0, 0.25);
        // A matched load has no reflection; a half-reflecting fault at 4 m shows there too.
        let p = pts(1e6, 200e6, 401, |hz| line(C64::new(0.5, 0.0), hz, 4.0, 0.66, 0.0));
        let peaks = tdr_peaks(&tdr(&p, 0.66, f64::INFINITY, 1024));
        near(peaks[0].0, 4.0, 0.25);
        near(peaks[0].1, 0.5, 0.05);
        assert!(tdr_peaks(&tdr(&pts(1e6, 2e6, 2, |_| C64::new(0.0, 0.0)), 0.66, 100.0, 64)).is_empty());
    }

    #[test]
    fn sol_recovers_a_known_load() {
        // An error box: directivity, source match and tracking.
        let (e00, e11, t) = (C64::new(0.1, 0.05), C64::new(0.2, -0.1), C64::from_polar(0.8, 0.5));
        let measure = |g: C64| e00 + t * g / (1.0 - e11 * g);
        let span = Span { start_hz: 1_000_000, stop_hz: 2_000_000, points: 1 };
        let cal = Sol { span, short: vec![measure(C64::new(-1.0, 0.0))], open: vec![measure(C64::new(1.0, 0.0))], load: vec![measure(C64::new(0.0, 0.0))] };
        let truth = gamma(C64::new(100.0, 0.0));
        let got = cal.correct(0, measure(truth));
        assert!((got - truth).norm() < 1e-12, "{got}");
        near(z(got).re, 100.0, 1e-9);
        let g = cal.correct(0, measure(C64::new(0.3, -0.4)));
        assert!((g - C64::new(0.3, -0.4)).norm() < 1e-12);
        assert!(cal.fits(&span));
        assert!(!cal.fits(&Span { points: 2, ..span }));
    }

    #[test]
    fn touchstone_and_csv() {
        let p = vec![
            Point { hz: 1e6, s11: C64::new(0.5, -0.25), s21: Some(C64::new(0.001, 0.0)) },
            Point { hz: 2e6, s11: C64::new(0.0, 0.0), s21: Some(C64::new(0.0, 0.002)) },
        ];
        assert_eq!(touchstone(&p, false), "! RustSDR antenna analyser\n# HZ S RI R 50\n1000000 0.5 -0.25\n2000000 0 0\n");
        assert_eq!(
            touchstone(&p, true),
            "! RustSDR antenna analyser\n! S12 and S22 are not measured and written as 0\n# HZ S RI R 50\n1000000 0.5 -0.25 0.001 0 0 0 0 0\n2000000 0 0 0 0.002 0 0 0 0\n"
        );
        let c = csv(&p);
        assert!(c.starts_with("frequency_hz,"));
        assert_eq!(c.lines().nth(2).unwrap(), "2000000,0,0,1.0000,inf,50.000,0.000,0,0.002");
    }
}
