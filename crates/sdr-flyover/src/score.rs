//! Scoring a candidate observer: the exact Doppler curve it would hear from a real trajectory,
//! placed on the recording's clock, and the brightness under it in the event's window.
// Ported from dopplertrack (score.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::audio::Spectrogram;
use crate::doppler::{curve_from_trajectory, interp};
use crate::fit::{EventFit, Harmonics};
use crate::geo::P3;
use crate::tracks::Segment;

/// Time shifts (s) and fundamental scales swept for event 1's placement: both are measurements.
pub fn shifts() -> Vec<f64> {
    (0..=32).map(|i| -8.0 + 0.5 * i as f64).collect()
}

pub fn f0_scales() -> Vec<f64> {
    (0..=20).map(|i| 0.95 + 0.005 * i as f64).collect()
}

/// Query points along an event's fit window.
const N_QUERY: usize = 160;

/// One event's whitened window, sampled once at the query times.
pub struct EventWindow {
    pub fit: EventFit,
    pub harmonics: Harmonics,
    sp: Spectrogram,
    tq: Vec<f64>,
    /// The window at the query times, `N_QUERY × nf`.
    sq: Vec<f32>,
}

impl EventWindow {
    pub fn new(sp: &Spectrogram, fit: &EventFit, harmonics: Harmonics) -> EventWindow {
        let pad = 40.0;
        let (lo, hi) = (fit.f_post * 0.8 * harmonics.first as f64, fit.f_pre * 1.25 * harmonics.last() as f64);
        let w = sp.crop(fit.t_start - pad, fit.t_end + pad, lo.max(sp.f0), hi.min(sp.f_last())).local_whiten(0.0);
        let tq = crate::linspace(fit.t_start, fit.t_end, N_QUERY);
        let sq = w.time_sampled(&tq);
        EventWindow { fit: fit.clone(), harmonics, sp: w, tq, sq }
    }

    /// Scores for every (shift, f0 scale), `shifts.len() × f0_scales.len()` row-major: the
    /// brightness summed along the curve over the whole fit window divided by the number of query
    /// points, so parts of the window the modelled curve does not cover count as zero (a flight
    /// that explains half the sweep earns half the score). `t_audio` must be ascending.
    pub fn sweep_scores(&self, t_audio: &[f64], ratio: &[f64], shifts: &[f64], f0_scales: &[f64]) -> Vec<f64> {
        let (xp, fp): (Vec<f64>, Vec<f64>) = t_audio.iter().zip(ratio).filter(|(_, r)| r.is_finite()).map(|(t, r)| (*t, *r)).unzip();
        let nf = self.sp.nf;
        let hs: Vec<f64> = self.harmonics.iter().collect();
        let mut total = vec![0.0; shifts.len() * f0_scales.len()];
        let mut rat = vec![0.0; N_QUERY];
        for (s, &sh) in shifts.iter().enumerate() {
            rat.iter_mut().zip(&self.tq).for_each(|(r, t)| *r = interp(t - sh, &xp, &fp));
            if rat.iter().filter(|r| r.is_finite()).count() < 10 {
                continue;
            }
            for (k, &scale) in f0_scales.iter().enumerate() {
                let mut acc = 0.0f64;
                for (n, &r) in rat.iter().enumerate() {
                    if !r.is_finite() {
                        continue;
                    }
                    let row = &self.sq[n * nf..(n + 1) * nf];
                    let f = self.fit.f0 * scale * r;
                    acc += hs.iter().map(|h| self.sp.row_at(row, h * f) as f64).sum::<f64>();
                }
                total[s * f0_scales.len() + k] = acc / N_QUERY as f64 / hs.len() as f64;
            }
        }
        total
    }

    /// Unix emission times of a segment that can be heard inside this window for a recording
    /// clock `t0_map` (audio = unix + t0_map), with room for the shifts and the sound's travel.
    fn emission_span(&self, t0_map: f64) -> (f64, f64) {
        (self.fit.t_start - t0_map - 8.0 - 150.0, self.fit.t_end - t0_map + 8.0 + 5.0)
    }

    /// The curve an observer at `obs` hears from `seg` within this window: (audio times, f/f0).
    pub fn modelled_curve(&self, seg: &Segment, obs: P3, t0_map: f64, c: f64) -> (Vec<f64>, Vec<f64>) {
        let (a, b) = self.emission_span(t0_map);
        let w = seg.window(a, b);
        let (to, ratio) = curve_from_trajectory(&seg.t[w.clone()], &seg.pos[w], obs, c);
        (to.into_iter().map(|t| t + t0_map).collect(), ratio)
    }

    /// Best score over the given shifts and the f0 scales.
    pub fn best(&self, seg: &Segment, obs: P3, t0_map: f64, shifts: &[f64], c: f64) -> (f64, f64) {
        let (to, r) = self.modelled_curve(seg, obs, t0_map, c);
        let scales = f0_scales();
        let sc = self.sweep_scores(&to, &r, shifts, &scales);
        // the first maximum, as numpy's argmax
        let (i, v) = sc.iter().enumerate().fold((0, f64::NEG_INFINITY), |b, (i, &v)| if v > b.1 { (i, v) } else { b });
        (v, shifts.get(i / scales.len()).copied().unwrap_or(0.0))
    }
}

/// Two-event locked scoring: event 1 swept over shifts and f0 scales, event 2 placed with the same
/// shift, so its timing relative to event 1 is fixed by the flight geometry alone. `t_heard1` is
/// the modelled heard CPA of event 1 (unix), which maps the recording's clock.
/// Returns (total, s1, s2, shift).
pub fn locked_score(w1: &EventWindow, w2: &EventWindow, seg1: &Segment, seg2: &Segment, obs: P3, t_heard1: f64, c: f64) -> (f64, f64, f64, f64) {
    let t0_map = w1.fit.t_cpa - t_heard1;
    let (s1, sh) = w1.best(seg1, obs, t0_map, &shifts(), c);
    let (s2, _) = w2.best(seg2, obs, t0_map, &[sh], c);
    (s1 + s2, s1, s2, sh)
}

/// One event with a known time: the swept score and its shift.
pub fn single_score(w: &EventWindow, seg: &Segment, obs: P3, t_heard: f64, c: f64) -> (f64, f64) {
    w.best(seg, obs, w.fit.t_cpa - t_heard, &shifts(), c)
}
