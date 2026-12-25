//! Fitting the ideal straight-pass Doppler curve (f0, speed, CPA distance, CPA time) to the
//! brightest Doppler-shaped ridge in a window: a coarse grid search, then Nelder-Mead.
// Ported from dopplertrack (tracks.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::audio::Spectrogram;
use crate::doppler::{gradient, ideal_curve, interp, shape};
use crate::{arange, geomspace, linspace};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// One measured flyover, with the same fields (and JSON) as the event files of the method's
/// reference implementation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventFit {
    /// Heard CPA time in the recording, s (observation time of the f0 crossing).
    pub t_cpa: f64,
    /// Emission-time CPA (t_cpa − d/c).
    pub t_cpa_emit: f64,
    /// Rest fundamental, Hz.
    pub f0: f64,
    /// Speed, m/s.
    pub v: f64,
    /// CPA slant distance, m.
    pub d: f64,
    pub t_start: f64,
    pub t_end: f64,
    /// Score of the fit (mean whitened dB along the curve, or the contrast detect uses).
    pub score: f64,
    pub f_pre: f64,
    pub f_post: f64,
    /// Share of the 3 minutes around t_cpa that is a broadband burst (a train, a truck).
    #[serde(default)]
    pub burst: f64,
}

/// One event (an object) or several (a list) from JSON.
pub fn read_events(json: &str) -> Result<Vec<EventFit>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("event JSON: {e}"))?;
    let one = |v: serde_json::Value| serde_json::from_value::<EventFit>(v).map_err(|e| format!("event JSON: {e}"));
    match v {
        serde_json::Value::Array(a) => a.into_iter().map(one).collect(),
        v => Ok(vec![one(v)?]),
    }
}

pub fn write_event(e: &EventFit) -> String {
    serde_json::to_string_pretty(e).unwrap_or_default()
}

pub fn write_events(e: &[EventFit]) -> String {
    serde_json::to_string_pretty(e).unwrap_or_default()
}

/// Which harmonics of the fundamental a curve is scored on: `first ..= first + count − 1`.
/// Propellers: 1 (the fundamental) or 1–2. Helicopter rotors have a 10–30 Hz blade-pass
/// fundamental below the band, so their harmonics 4–11 are scored instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Harmonics {
    pub first: u32,
    pub count: u32,
}

impl Harmonics {
    pub const ONE: Harmonics = Harmonics { first: 1, count: 1 };
    pub const ROTOR: Harmonics = Harmonics { first: 4, count: 8 };

    /// The fundamental and the next `n − 1` harmonics.
    pub fn up_to(n: u32) -> Harmonics {
        Harmonics { first: 1, count: n.max(1) }
    }

    pub fn last(&self) -> u32 {
        self.first + self.count - 1
    }

    pub fn iter(&self) -> impl Iterator<Item = f64> + Clone + use<> {
        (self.first..=self.last()).map(f64::from)
    }
}

impl Default for Harmonics {
    fn default() -> Self {
        Self::ONE
    }
}

impl std::str::FromStr for Harmonics {
    type Err = String;
    /// "2" (the fundamental and the second harmonic) or "4-11".
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("harmonics {s:?}: give a count like 2 or a range like 4-11");
        let num = |x: &str| x.trim().parse::<u32>().ok().filter(|&n| (1..=40).contains(&n)).ok_or_else(bad);
        match s.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (num(a)?, num(b)?);
                (b >= a).then_some(Harmonics { first: a, count: b - a + 1 }).ok_or_else(bad)
            }
            None => Ok(Harmonics::up_to(num(s)?)),
        }
    }
}

impl std::fmt::Display for Harmonics {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.first == 1 { write!(f, "{}", self.count) } else { write!(f, "{}-{}", self.first, self.last()) }
    }
}

/// The range of fundamentals to look for, and on which harmonics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub f_lo: f64,
    pub f_hi: f64,
    pub harmonics: Harmonics,
}

impl Band {
    pub fn prop(f_lo: f64, f_hi: f64, harmonics: u32) -> Band {
        Band { f_lo, f_hi, harmonics: Harmonics::up_to(harmonics) }
    }

    /// Helicopter main-rotor blade pass: 10–30 Hz, scored on harmonics 4–11.
    pub fn helicopter() -> Band {
        Band { f_lo: 10.0, f_hi: 30.0, harmonics: Harmonics::ROTOR }
    }

    /// A rotor band (fundamental below the spectrogram): slower speeds and a finer f0 grid.
    pub fn rotor(&self) -> bool {
        self.harmonics.first > 1
    }

    /// Frequency range of the spectrogram the curves of this band can reach, with margin.
    pub(crate) fn crop_range(&self) -> (f64, f64) {
        let pad = 0.3 * (self.f_hi - self.f_lo);
        let first = self.harmonics.first as f64;
        ((self.f_lo - pad) * first, self.f_hi * self.harmonics.last() as f64 + pad * first)
    }

    pub(crate) fn speeds(&self, detect: bool) -> Vec<f64> {
        match (self.rotor(), detect) {
            (true, _) => arange(10.0, 100.0, 6.0),
            (false, true) => arange(40.0, 170.0, 13.0),
            (false, false) => arange(30.0, 170.0, 10.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Objective {
    /// Sweep-weighted ridge contrast: ignores broadband bursts and steady tones (what detect uses).
    #[default]
    Contrast,
    /// Plain mean brightness under the curve (what a hand-chosen `fit` window uses).
    Brightness,
}

/// Sideband offset of the contrast, as a fraction of frequency.
const CONTRAST_DF: f64 = 0.04;
/// Weight of the flat tails of a curve relative to its steepest part.
const SWEEP_FLOOR: f64 = 0.15;

/// |d ratio / dt| normalised to a peak of 1, plus [`SWEEP_FLOOR`]: the sweeping part of a Doppler
/// curve carries the information; flat asymptotes also fit any steady tone.
fn sweep_weights(ratio: &[f64], t: &[f64]) -> Vec<f64> {
    let g: Vec<f64> = gradient(ratio, t).into_iter().map(|x| if x.is_finite() { x.abs() } else { 0.0 }).collect();
    let peak = g.iter().copied().fold(0.0, f64::max).max(1e-12);
    g.into_iter().map(|x| x / peak + SWEEP_FLOOR).collect()
}

/// Brightness on the curve minus the mean of two sidebands: a broadband burst is as bright off
/// the curve as on it and scores about 0.
fn contrast(sp: &Spectrogram, t: f64, f: f64) -> f64 {
    (sp.sample(t, f) - 0.5 * (sp.sample(t, f * (1.0 + CONTRAST_DF)) + sp.sample(t, f * (1.0 - CONTRAST_DF)))) as f64
}

/// Maximum over `size` neighbouring bins in each frame, so a grid curve a hertz or two off a
/// narrow ridge still scores.
fn max_filter_f(sp: &Spectrogram, size: usize) -> Spectrogram {
    let h = size / 2;
    let mut out = sp.clone();
    for i in 0..sp.nt {
        let row = sp.frame(i);
        for j in 0..sp.nf {
            out.s[i * sp.nf + j] = row[j.saturating_sub(h)..(j + h + 1).min(sp.nf)].iter().copied().fold(f32::NEG_INFINITY, f32::max);
        }
    }
    out
}

pub(crate) struct GridOpts {
    pub v: Vec<f64>,
    pub d: Vec<f64>,
    pub f0_step: f64,
    pub t0_step: f64,
    pub n_curve: usize,
    pub t0_range: Option<(f64, f64)>,
    pub f0_range: Option<(f64, f64)>,
    pub fat_bins: usize,
    pub objective: Objective,
}

impl GridOpts {
    pub(crate) fn fit(band: &Band, objective: Objective) -> Self {
        GridOpts {
            v: band.speeds(false),
            d: geomspace(300.0, 9000.0, 14),
            f0_step: 1.0 / band.harmonics.first as f64,
            t0_step: 1.0,
            n_curve: 120,
            t0_range: None,
            f0_range: None,
            fat_bins: 5,
            objective,
        }
    }
}

/// The best (score, [f0, v, d]) per searched emission-CPA time; returns (t0s, scores, params).
pub(crate) fn grid_search(sp: &Spectrogram, t_start: f64, t_end: f64, band: &Band, c: f64, o: &GridOpts) -> (Vec<f64>, Vec<f64>, Vec<[f64; 3]>) {
    let is_contrast = o.objective == Objective::Contrast;
    let sp: Cow<Spectrogram> = if is_contrast && o.fat_bins > 1 { Cow::Owned(max_filter_f(sp, o.fat_bins)) } else { Cow::Borrowed(sp) };
    let (fa, fb) = o.f0_range.unwrap_or((band.f_lo * 1.15, band.f_hi * 0.85));
    let f0s = arange(fa, fb, o.f0_step);
    let (ta, tb) = o.t0_range.unwrap_or((t_start, t_end));
    let t0s = arange(ta, tb, o.t0_step);
    let tq = linspace(t_start, t_end, o.n_curve);
    let sq = sp.time_sampled(&tq);
    let nf = sp.nf;
    let hs: Vec<f64> = band.harmonics.iter().collect();
    let mut bs = vec![f64::NEG_INFINITY; t0s.len()];
    let mut bp = vec![[0.0; 3]; t0s.len()];
    let mut total = vec![0.0f64; f0s.len()];
    let mut rat = vec![0.0; tq.len()];
    for &v in &o.v {
        for &d in &o.d {
            let (dto, ratio) = shape(v, d, c, 400.0, 161);
            for (i, &t0) in t0s.iter().enumerate() {
                rat.iter_mut().zip(&tq).for_each(|(r, t)| *r = interp(t - t0, &dto, &ratio));
                if rat.iter().all(|r| r.is_nan()) {
                    continue;
                }
                let w: Vec<f64> = if is_contrast {
                    sweep_weights(&rat, &tq).into_iter().zip(&rat).map(|(w, r)| if r.is_nan() { 0.0 } else { w }).collect()
                } else {
                    vec![1.0; tq.len()] // samples past the curve's span count as zero
                };
                let wsum = w.iter().sum::<f64>().max(1e-12);
                total.fill(0.0);
                for (k, (&r, &wk)) in rat.iter().zip(&w).enumerate() {
                    if r.is_nan() || wk == 0.0 {
                        continue;
                    }
                    let row = &sq[k * nf..(k + 1) * nf];
                    for &h in &hs {
                        let base = h * r;
                        for (acc, &f0) in total.iter_mut().zip(&f0s) {
                            let f = base * f0;
                            let val = if is_contrast {
                                sp.row_at(row, f) - 0.5 * (sp.row_at(row, f * (1.0 + CONTRAST_DF)) + sp.row_at(row, f * (1.0 - CONTRAST_DF)))
                            } else {
                                sp.row_at(row, f)
                            };
                            *acc += wk * val as f64;
                        }
                    }
                }
                if let Some((j, &sc)) = total.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) {
                    let sc = sc / wsum / hs.len() as f64;
                    if sc > bs[i] {
                        bs[i] = sc;
                        bp[i] = [f0s[j], v, d];
                    }
                }
            }
        }
    }
    (t0s, bs, bp)
}

#[derive(Clone, Debug)]
pub struct FitOpts {
    /// (f0, v, d, t0_emit) to narrow the grid search to around: CPA times within 30 s, with the
    /// full speed, distance and fundamental grids (the coarse detect grid often gets the heard
    /// pre-pass tone right but splits it wrongly into fundamental and speed, so a fundamental
    /// window of ±12 Hz as in the original can miss the pass).
    pub init: Option<[f64; 4]>,
    pub v_bounds: (f64, f64),
    pub d_bounds: (f64, f64),
    pub objective: Objective,
}

impl Default for FitOpts {
    fn default() -> Self {
        Self { init: None, v_bounds: (10.0, 300.0), d_bounds: (100.0, 30000.0), objective: Objective::Contrast }
    }
}

/// Fits (f0, v, d, t_cpa) to the brightest Doppler-shaped curve in [t_start, t_end] whose
/// fundamental lies in the band.
pub fn fit_event(sp: &Spectrogram, t_start: f64, t_end: f64, band: &Band, c: f64, o: &FitOpts) -> EventFit {
    let (lo, hi) = band.crop_range();
    let win = sp.crop(t_start - 30.0, t_end + 30.0, lo.max(sp.f0), hi.min(sp.f_last())).local_whiten(0.0);
    let mut g = GridOpts::fit(band, o.objective);
    if let Some([_, _, _, t0]) = o.init {
        g.t0_range = Some((t0 - 30.0, t0 + 30.0));
    }
    let (t0s, bs, bp) = grid_search(&win, t_start, t_end, band, c, &g);
    let i = (0..bs.len()).max_by(|&a, &b| bs[a].total_cmp(&bs[b])).unwrap_or(0);
    let [f0, v, d] = bp.get(i).copied().unwrap_or([(band.f_lo + band.f_hi) / 2.0, 80.0, 2000.0]);
    let t0 = t0s.get(i).copied().unwrap_or((t_start + t_end) / 2.0);
    let tt = linspace(t_start, t_end, 400);
    let hs: Vec<f64> = band.harmonics.iter().collect();
    let neg = |p: &[f64; 4]| -> f64 {
        let [f0, v, d, t0] = *p;
        if !(o.v_bounds.0 < v && v < o.v_bounds.1 && o.d_bounds.0 < d && d < o.d_bounds.1) {
            return 1e3;
        }
        let base = ideal_curve(&tt, f0, v, d, t0, c);
        if o.objective == Objective::Brightness {
            let s: f64 = hs.iter().map(|h| tt.iter().zip(&base).map(|(&t, &f)| win.sample(t, h * f) as f64).sum::<f64>() / tt.len() as f64).sum();
            return -s / hs.len() as f64;
        }
        let ratio: Vec<f64> = base.iter().map(|f| f / f0).collect();
        let w = sweep_weights(&ratio, &tt);
        let wsum: f64 = w.iter().sum();
        let s: f64 = hs.iter().map(|h| tt.iter().zip(&base).zip(&w).map(|((&t, &f), &w)| w * contrast(&win, t, h * f)).sum::<f64>() / wsum).sum();
        -s / hs.len() as f64
    };
    let x = [f0, v, d, t0];
    let simplex = [x, [f0 + 2.0, v, d, t0], [f0, v + 10.0, d, t0], [f0, v, d * 1.3, t0], [f0, v, d, t0 + 2.0]];
    let ([f0, v, d, t0], fun) = nelder_mead(neg, simplex, 1e-2, 1e-4, 4000);
    EventFit { t_cpa: t0 + d / c, t_cpa_emit: t0, f0, v, d, t_start, t_end, score: -fun, f_pre: f0 * c / (c - v), f_post: f0 * c / (c + v), burst: 0.0 }
}

/// Nelder-Mead minimisation from an initial simplex (reflection 1, expansion 2, contraction and
/// shrink 0.5); stops when the simplex is within `xatol` and its values within `fatol`.
pub(crate) fn nelder_mead<const N: usize, const M: usize>(f: impl Fn(&[f64; N]) -> f64, simplex: [[f64; N]; M], xatol: f64, fatol: f64, maxiter: usize) -> ([f64; N], f64) {
    let mut sim: Vec<([f64; N], f64)> = simplex.into_iter().map(|x| (x, f(&x))).collect();
    let by_value = |a: &([f64; N], f64), b: &([f64; N], f64)| a.1.total_cmp(&b.1);
    sim.sort_by(by_value);
    let lerp = |a: &[f64; N], b: &[f64; N], t: f64| -> [f64; N] { std::array::from_fn(|k| (1.0 + t) * a[k] - t * b[k]) };
    for _ in 0..maxiter {
        let x_spread = sim[1..].iter().flat_map(|(x, _)| x.iter().zip(&sim[0].0).map(|(a, b)| (a - b).abs())).fold(0.0, f64::max);
        let f_spread = sim[1..].iter().map(|(_, v)| (v - sim[0].1).abs()).fold(0.0, f64::max);
        if x_spread <= xatol && f_spread <= fatol {
            break;
        }
        let n = sim.len() - 1;
        let xbar: [f64; N] = std::array::from_fn(|k| sim[..n].iter().map(|(x, _)| x[k]).sum::<f64>() / n as f64);
        let worst = sim[n].0;
        let xr = lerp(&xbar, &worst, 1.0);
        let fxr = f(&xr);
        let mut shrink = false;
        if fxr < sim[0].1 {
            let xe = lerp(&xbar, &worst, 2.0);
            let fxe = f(&xe);
            sim[n] = if fxe < fxr { (xe, fxe) } else { (xr, fxr) };
        } else if fxr < sim[n - 1].1 {
            sim[n] = (xr, fxr);
        } else if fxr < sim[n].1 {
            let xc = lerp(&xbar, &worst, 0.5);
            let fxc = f(&xc);
            if fxc <= fxr { sim[n] = (xc, fxc) } else { shrink = true }
        } else {
            let xcc = lerp(&xbar, &worst, -0.5);
            let fxcc = f(&xcc);
            if fxcc < sim[n].1 { sim[n] = (xcc, fxcc) } else { shrink = true }
        }
        if shrink {
            let best = sim[0].0;
            for s in sim.iter_mut().skip(1) {
                s.0 = std::array::from_fn(|k| best[k] + 0.5 * (s.0[k] - best[k]));
                s.1 = f(&s.0);
            }
        }
        sim.sort_by(by_value);
    }
    sim[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nelder_mead_finds_a_quadratic_minimum() {
        let f = |p: &[f64; 2]| (p[0] - 3.0).powi(2) + 10.0 * (p[1] + 1.0).powi(2);
        let (x, v) = nelder_mead(f, [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], 1e-6, 1e-10, 4000);
        assert!((x[0] - 3.0).abs() < 1e-4 && (x[1] + 1.0).abs() < 1e-4 && v < 1e-8);
    }

    #[test]
    fn harmonics_parse_and_events_round_trip() {
        assert_eq!("2".parse::<Harmonics>().unwrap(), Harmonics { first: 1, count: 2 });
        assert_eq!("4-11".parse::<Harmonics>().unwrap(), Harmonics::ROTOR);
        assert_eq!(Harmonics::ROTOR.to_string(), "4-11");
        assert!("0".parse::<Harmonics>().is_err() && "5-3".parse::<Harmonics>().is_err() && "x".parse::<Harmonics>().is_err());
        // an event file of the reference implementation (no burst field) reads, and writes back the same
        let src = r#"{"t_cpa": 2155.9586554881744, "t_cpa_emit": 2137.0518980548077, "f0": 112.62214600603563,
            "v": 139.8948109647891, "d": 6433.498407857133, "t_start": 2090.0, "t_end": 2200.0,
            "score": 16.468034166542115, "f_pre": 191.24891830041145, "f_post": 79.81031397401952}"#;
        let ev = read_events(src).unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].burst, 0.0);
        assert_eq!(read_events(&write_event(&ev[0])).unwrap(), ev);
        assert_eq!(read_events(&write_events(&[ev[0].clone(), ev[0].clone()])).unwrap().len(), 2);
        assert!(read_events(r#"{"t_cpa": 1}"#).is_err() && read_events("nope").is_err());
    }
}
