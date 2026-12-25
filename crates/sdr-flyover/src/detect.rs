//! Finding the flyovers in a whole recording: the coarse grid search of [`crate::fit`] in a
//! sliding window, local maxima in time merged and refined, and each event's share of broadband
//! burst (a passing train or truck sweeps like an aircraft).
// Ported from dopplertrack (tracks.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::audio::Spectrogram;
use crate::fit::{Band, EventFit, FitOpts, GridOpts, Objective, fit_event, grid_search};
use crate::{arange, geomspace};

#[derive(Clone, Debug)]
pub struct DetectOpts {
    pub window_s: f64,
    pub step_s: f64,
    pub top: usize,
    pub per_window: usize,
    pub min_sep_s: f64,
    /// Refine the best candidates with a local grid search and Nelder-Mead.
    pub refine: bool,
}

impl Default for DetectOpts {
    fn default() -> Self {
        Self { window_s: 240.0, step_s: 120.0, top: 20, per_window: 3, min_sep_s: 60.0, refine: true }
    }
}

/// Doppler-shaped curves whose fundamental lies in the band, best first.
pub fn detect_events(sp: &Spectrogram, band: &Band, c: f64, o: &DetectOpts) -> Vec<EventFit> {
    if sp.nt < 2 {
        return Vec::new();
    }
    let (t_first, t_last) = (sp.t0, sp.t_last());
    let starts = arange(t_first, (t_last - o.window_s).max(t_first) + 1e-9, o.step_s);
    let (lo, hi) = band.crop_range();
    let g = GridOpts {
        v: band.speeds(true),
        d: geomspace(400.0, 9000.0, 10),
        f0_step: 2.0 / band.harmonics.first as f64,
        t0_step: 2.0,
        n_curve: 80,
        ..GridOpts::fit(band, Objective::Contrast)
    };
    // (score, f0, v, d, t0) of up to per_window local maxima per window
    let per_window: Vec<Vec<[f64; 5]>> = crate::par_map(&starts, |&t| {
        let t1 = (t + o.window_s).min(t_last);
        let win = sp.crop(t - 30.0, t1 + 30.0, lo.max(sp.f0), hi.min(sp.f_last())).local_whiten(0.0);
        let (t0s, bs, bp) = grid_search(&win, t, t1, band, c, &g);
        let mut order: Vec<usize> = (0..bs.len()).collect();
        order.sort_by(|&a, &b| bs[b].total_cmp(&bs[a]));
        let mut out: Vec<[f64; 5]> = Vec::new();
        for i in order {
            if out.len() >= o.per_window {
                break;
            }
            if bs[i].is_finite() && out.iter().all(|x| (t0s[i] - x[4]).abs() >= o.min_sep_s) {
                out.push([bs[i], bp[i][0], bp[i][1], bp[i][2], t0s[i]]);
            }
        }
        out
    });
    let mut cands: Vec<[f64; 5]> = per_window.into_iter().flatten().collect();
    cands.sort_by(|a, b| b[0].total_cmp(&a[0]));
    let want = if o.refine { 2 * o.top } else { o.top };
    let mut keep: Vec<[f64; 5]> = Vec::new();
    for x in cands {
        if keep.len() >= want {
            break;
        }
        // a quarter of the separation here, the full one after refining: on the coarse grid a
        // partial fit next to a slow pass can outscore the pass itself and would hide it
        if keep.iter().all(|k| (x[4] - k[4]).abs() >= o.min_sep_s / 4.0) {
            keep.push(x);
        }
    }
    let fo = FitOpts { v_bounds: (if band.rotor() { 10.0 } else { 35.0 }, 200.0), d_bounds: (200.0, 15000.0), ..Default::default() };
    let mut out: Vec<EventFit> = crate::par_map(&keep, |&[score, f0, v, d, t0]| {
        if o.refine {
            let fo = FitOpts { init: Some([f0, v, d, t0]), ..fo.clone() };
            fit_event(sp, (t0 - 120.0).max(t_first), (t0 + 120.0).min(t_last), band, c, &fo)
        } else {
            EventFit { t_cpa: t0 + d / c, t_cpa_emit: t0, f0, v, d, t_start: t0 - 120.0, t_end: t0 + 120.0, score, f_pre: f0 * c / (c - v), f_post: f0 * c / (c + v), burst: 0.0 }
        }
    });
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    // refined fits can converge onto the same event; keep the best
    let mut fin: Vec<EventFit> = Vec::new();
    for e in out {
        if fin.len() >= o.top {
            break;
        }
        if fin.iter().all(|f| (e.t_cpa - f.t_cpa).abs() >= o.min_sep_s) {
            fin.push(e);
        }
    }
    let mask = burst_mask(sp, 10.0, 3.0);
    for e in &mut fin {
        e.burst = burst_fraction(&mask, sp, e.t_cpa, 90.0);
    }
    fin
}

/// Frames where the whole band is loud at once: the median over frequency, smoothed over
/// `smooth_s`, more than `n_sigma` robust sigmas above its median.
pub fn burst_mask(sp: &Spectrogram, smooth_s: f64, n_sigma: f64) -> Vec<bool> {
    let l: Vec<f64> = (0..sp.nt).map(|i| crate::median(&mut sp.frame(i).to_vec()) as f64).collect();
    let k = ((smooth_s / sp.dt).round() as usize).max(1);
    // np.convolve(l, ones(k)/k, "same")
    let off = (k - 1) / 2;
    let ls: Vec<f64> = (0..l.len())
        .map(|i| {
            let (a, b) = ((i + off + 1).saturating_sub(k), (i + off + 1).min(l.len()));
            l[a..b].iter().sum::<f64>() / k as f64
        })
        .collect();
    let mut sorted = ls.clone();
    sorted.sort_by(f64::total_cmp);
    let q = |p: f64| {
        let x = p * (sorted.len() - 1) as f64;
        let i = x.floor() as usize;
        let j = (i + 1).min(sorted.len() - 1);
        sorted[i] + (sorted[j] - sorted[i]) * (x - i as f64)
    };
    let sig = (q(0.84) - q(0.16)) / 2.0;
    let thr = q(0.5) + n_sigma * sig;
    ls.into_iter().map(|v| v > thr).collect()
}

/// Share of the frames within ±`half_s` of `t_cpa` that are burst.
pub fn burst_fraction(mask: &[bool], sp: &Spectrogram, t_cpa: f64, half_s: f64) -> f64 {
    let sel: Vec<bool> = mask.iter().enumerate().filter(|(i, _)| (sp.t(*i) - t_cpa).abs() <= half_s).map(|(_, &m)| m).collect();
    if sel.is_empty() { 0.0 } else { sel.iter().filter(|&&m| m).count() as f64 / sel.len() as f64 }
}
