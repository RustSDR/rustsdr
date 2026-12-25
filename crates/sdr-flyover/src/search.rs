//! The search: start from the flights, not from a grid.
//!
//! Two events heard Δt apart at slant distances d1 and d2 mean the two aircraft were within
//! d1 + d2 of each other at emission times Δt apart (give or take the propagation delays). That is
//! a cheap join over the day's trajectories, and it leaves a few flight pairs, each with a small
//! lens of ground where both could have been heard. Ground points are laid only there (a 1 km
//! lattice, then 200 m where it passes), tested with exact CPA values, gates and a silence filter,
//! and scored by the brightness under the curves they would hear. A box restricts the join; one
//! event with a known time is the same lens stage on one flight; a known point is the lens stage
//! on one point. More flyovers rescore the best pairs on the same clock, and [`refine`] lays a
//! 50 m grid around one result.
// Ported from dopplertrack (search.py, pipeline.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::audio::Spectrogram;
use crate::fit::{EventFit, Harmonics};
use crate::geo::{Enu, P3, dist, dist2, ecef_to_geodetic, geodetic_to_ecef, haversine_m};
use crate::score::{EventWindow, locked_score, single_score};
use crate::tracks::{Segment, Track};
use std::collections::{BTreeSet, HashMap};

/// A day's tracks as 1 Hz segments, plus every segment sampled once per time bucket.
pub struct DayIndex {
    pub segs: Vec<Segment>,
    pub bucket_s: f64,
    b0: i64,
    /// Samples of bucket `b0 + k` are `samples[starts[k]..starts[k + 1]]`.
    starts: Vec<usize>,
    samples: Vec<Sample>,
    grids: Vec<CellGrid>,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    seg: u32,
    pos: P3,
    spd: f64,
}

/// Cell size of the per-bucket grids used for the "who is near" queries.
const GRID_M: f64 = 15_000.0;

/// Points hashed into cubes of `cell` metres; holds indices into the caller's points.
struct CellGrid {
    cell: f64,
    map: HashMap<[i64; 3], Vec<u32>>,
}

impl CellGrid {
    fn key(&self, p: P3) -> [i64; 3] {
        p.map(|v| (v / self.cell).floor() as i64)
    }

    fn new(cell: f64, items: impl Iterator<Item = (u32, P3)>) -> CellGrid {
        let mut g = CellGrid { cell, map: HashMap::new() };
        for (i, p) in items {
            let k = g.key(p);
            g.map.entry(k).or_default().push(i);
        }
        g
    }

    /// Calls `f` with every index whose point (from `pos`) lies within `r` of `p`.
    fn within(&self, p: P3, r: f64, pos: impl Fn(u32) -> P3, mut f: impl FnMut(u32)) {
        let n = (r / self.cell).ceil() as i64;
        let k = self.key(p);
        let r2 = r * r;
        for a in -n..=n {
            for b in -n..=n {
                for c in -n..=n {
                    if let Some(v) = self.map.get(&[k[0] + a, k[1] + b, k[2] + c]) {
                        v.iter().filter(|&&i| dist2(pos(i), p) <= r2).for_each(|&i| f(i));
                    }
                }
            }
        }
    }
}

impl DayIndex {
    pub fn build(tracks: &[Track], bucket_s: f64) -> DayIndex {
        let segs: Vec<Segment> = tracks.iter().flat_map(|t| t.segments(20)).collect();
        let mut tagged: Vec<(i64, Sample)> = Vec::new();
        for (si, s) in segs.iter().enumerate() {
            let (t0, tl) = (s.t[0], s.t[s.t.len() - 1]);
            let (ba, bb) = (((t0 - bucket_s / 2.0) / bucket_s).ceil() as i64, ((tl - bucket_s / 2.0) / bucket_s).floor() as i64);
            for b in ba..=bb {
                let j = ((b as f64 + 0.5) * bucket_s - t0).round();
                if j >= 0.0 && (j as usize) < s.t.len() {
                    let j = j as usize;
                    tagged.push((b, Sample { seg: si as u32, pos: s.pos[j], spd: s.speed[j] }));
                }
            }
        }
        tagged.sort_by_key(|x| x.0);
        let b0 = tagged.first().map_or(0, |x| x.0);
        let nb = tagged.last().map_or(0, |x| (x.0 - b0 + 1) as usize);
        let mut starts = vec![0usize; nb + 1];
        for (b, _) in &tagged {
            starts[(b - b0) as usize + 1] += 1;
        }
        for k in 0..nb {
            starts[k + 1] += starts[k];
        }
        let samples: Vec<Sample> = tagged.into_iter().map(|x| x.1).collect();
        let grids = (0..nb).map(|k| CellGrid::new(GRID_M, (starts[k]..starts[k + 1]).map(|i| (i as u32, samples[i].pos)))).collect();
        DayIndex { segs, bucket_s, b0, starts, samples, grids }
    }

    pub fn len(&self) -> usize {
        self.segs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    fn bucket(&self, b: i64) -> std::ops::Range<usize> {
        let k = b - self.b0;
        if k < 0 || k as usize + 1 >= self.starts.len() {
            return 0..0;
        }
        self.starts[k as usize]..self.starts[k as usize + 1]
    }

    /// Segments with a sample within `r` of `p` in buckets `ba ..= bb`.
    fn near_in(&self, p: P3, r: f64, ba: i64, bb: i64) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        for b in ba..=bb {
            let k = b - self.b0;
            if k < 0 || k as usize >= self.grids.len() {
                continue;
            }
            self.grids[k as usize].within(
                p,
                r,
                |i| self.samples[i as usize].pos,
                |i| {
                    out.insert(self.samples[i as usize].seg as usize);
                },
            );
        }
        out
    }

    /// Segments with a sample within `r` of `p` in the buckets around `t_unix`.
    pub fn near(&self, p: P3, t_unix: f64, r: f64) -> BTreeSet<usize> {
        let b = (t_unix / self.bucket_s).floor() as i64;
        self.near_in(p, r, b - 1, b + 1)
    }
}

/// A flight pair (or one flight, `seg2` None) the join allows, with the flight-1 buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub seg1: usize,
    pub seg2: Option<usize>,
    pub b_min: i64,
    pub b_max: i64,
}

/// Emission-time gap between the CPAs allowed by the heard gap ± tol and the distance gates:
/// t_cpa2 − t_cpa1 = dt_heard + (d1 − d2)/c.
fn lag_range(dt_heard: f64, d1: (f64, f64), d2: (f64, f64), c: f64, tol_s: f64) -> (f64, f64) {
    (dt_heard + (d1.0 - d2.1) / c - tol_s, dt_heard + (d1.1 - d2.0) / c + tol_s)
}

fn widen(v: (f64, f64), slack: f64) -> (f64, f64) {
    (v.0 * (1.0 - slack), v.1 * (1.0 + slack))
}

fn inside(x: f64, r: (f64, f64)) -> bool {
    x >= r.0 && x <= r.1
}

/// Flight pairs one observer could hear as event 1 then event 2: in some bucket flight 1 (speed in
/// v1) is within d1max + d2max of where flight 2 (speed in v2) is at the allowed lag. Only has to
/// be complete, not exact.
#[allow(clippy::too_many_arguments)]
pub fn pair_join(idx: &DayIndex, dt_heard: f64, v1: (f64, f64), d1: (f64, f64), v2: (f64, f64), d2: (f64, f64), tol_s: f64, c: f64, a_mask: Option<&[bool]>) -> Vec<Pair> {
    let w = idx.bucket_s;
    let (lo, hi) = lag_range(dt_heard, d1, d2, c, tol_s);
    let (v1g, v2g) = (widen(v1, 0.1), widen(v2, 0.1));
    let r = d1.1 + d2.1 + (v1g.1 + v2g.1) * w / 2.0;
    let is_a = |i: usize| inside(idx.samples[i].spd, v1g) && a_mask.is_none_or(|m| m[i]);
    let is_b = |i: usize| inside(idx.samples[i].spd, v2g);
    let mut b_grids: HashMap<i64, CellGrid> = HashMap::new();
    let mut found: HashMap<(usize, usize), (i64, i64)> = HashMap::new();
    for k in 0..idx.grids.len() as i64 {
        let b = idx.b0 + k;
        let a_idx: Vec<usize> = idx.bucket(b).filter(|&i| is_a(i)).collect();
        if a_idx.is_empty() {
            continue;
        }
        let tk = (b as f64 + 0.5) * w;
        let (kb_lo, kb_hi) = (((tk - w / 2.0 + lo) / w).floor() as i64, ((tk + w / 2.0 + hi) / w).floor() as i64);
        b_grids.retain(|&kb, _| kb >= kb_lo);
        for kb in kb_lo..=kb_hi {
            let g = b_grids.entry(kb).or_insert_with(|| CellGrid::new(r, idx.bucket(kb).filter(|&i| is_b(i)).map(|i| (i as u32, idx.samples[i].pos))));
            for &a in &a_idx {
                let s1 = idx.samples[a].seg as usize;
                g.within(
                    idx.samples[a].pos,
                    r,
                    |i| idx.samples[i as usize].pos,
                    |i| {
                        let s2 = idx.samples[i as usize].seg as usize;
                        if s1 != s2 {
                            let e = found.entry((s1, s2)).or_insert((b, b));
                            e.0 = e.0.min(b);
                            e.1 = e.1.max(b);
                        }
                    },
                );
            }
        }
    }
    let mut out: Vec<Pair> = found.into_iter().map(|((s1, s2), (a, b))| Pair { seg1: s1, seg2: Some(s2), b_min: a, b_max: b }).collect();
    out.sort_by_key(|p| (p.seg1, p.seg2));
    out
}

/// One event heard at a known unix time (± tol): every flight with a speed-gated sample in the
/// buckets its CPA could fall in.
pub fn single_join(idx: &DayIndex, t_heard: f64, v1: (f64, f64), d1: (f64, f64), tol_s: f64, c: f64, a_mask: Option<&[bool]>) -> Vec<Pair> {
    let w = idx.bucket_s;
    let v1g = widen(v1, 0.1);
    let (ba, bb) = (((t_heard - d1.1 / c - tol_s) / w).floor() as i64, ((t_heard + tol_s) / w).floor() as i64);
    let mut found: HashMap<usize, (i64, i64)> = HashMap::new();
    for b in ba..=bb {
        for i in idx.bucket(b).filter(|&i| inside(idx.samples[i].spd, v1g) && a_mask.is_none_or(|m| m[i])) {
            let e = found.entry(idx.samples[i].seg as usize).or_insert((b, b));
            e.0 = e.0.min(b);
            e.1 = e.1.max(b);
        }
    }
    let mut out: Vec<Pair> = found.into_iter().map(|(s, (a, b))| Pair { seg1: s, seg2: None, b_min: a, b_max: b }).collect();
    out.sort_by_key(|p| p.seg1);
    out
}

/// Closest approach of one trajectory window to a point: the nearest 1 Hz sample.
#[derive(Clone, Copy, Debug)]
struct Cpa {
    d: f64,
    t_heard: f64,
    v: f64,
    /// False when the nearest sample is the window's first or last (the true CPA is outside).
    interior: bool,
}

fn cpa(p: P3, seg: &Segment, w: &std::ops::Range<usize>, c: f64) -> Cpa {
    // shortcut: the nearest of every 8th sample, then the nearest within ±8 of it; a path passing
    // the point twice at nearly the same distance may give the other pass (search exhaustively if that matters)
    const K: usize = 8;
    let nearest = |r: &mut dyn Iterator<Item = usize>| r.map(|i| (dist2(seg.pos[i], p), i)).fold((f64::INFINITY, w.start), |b, x| if x.0 < b.0 { x } else { b });
    let (_, j0) = nearest(&mut w.clone().step_by(K));
    let (best, j) = nearest(&mut (j0.saturating_sub(K).max(w.start)..(j0 + K + 1).min(w.end)));
    let d = best.sqrt();
    Cpa { d, t_heard: seg.t[j] + d / c, v: seg.speed[j], interior: j > w.start && j + 1 < w.end }
}

/// A ground point to test: latitude, longitude, height and ECEF.
#[derive(Clone, Copy, Debug)]
pub struct GroundPoint {
    pub lat: f64,
    pub lon: f64,
    pub elev: f64,
    pub pos: P3,
}

impl GroundPoint {
    pub fn new(lat: f64, lon: f64, elev: f64) -> Self {
        GroundPoint { lat, lon, elev, pos: geodetic_to_ecef(lat, lon, elev) }
    }
}

#[derive(Clone, Debug)]
struct LensParams {
    /// Heard gap event 2 − event 1, or the one event's heard unix time.
    dt_heard: f64,
    v1: (f64, f64),
    d1: (f64, f64),
    v2: (f64, f64),
    d2: (f64, f64),
    tol_s: f64,
    c: f64,
    spacing_m: f64,
    coarse_m: f64,
    max_range_m: f64,
    silence_d_m: Option<f64>,
    elev_m: f64,
    single: bool,
    points: Option<Vec<GroundPoint>>,
}

const SILENCE_MARGIN_S: f64 = 40.0;
const PAD_S: f64 = 30.0;

impl LensParams {
    #[allow(clippy::too_many_arguments)]
    fn gates(&self, a: &Cpa, b: Option<&Cpa>, d1hi: f64, d2hi: f64, slack_d: f64, slack_t: f64, v_slack: f64) -> bool {
        let ok = a.interior && a.d >= self.d1.0 - slack_d && a.d <= d1hi + slack_d && inside(a.v, widen(self.v1, v_slack));
        match b {
            None => ok && (a.t_heard - self.dt_heard).abs() <= self.tol_s + slack_t,
            Some(b) => {
                ok && b.interior
                    && b.d >= self.d2.0 - slack_d
                    && b.d <= d2hi + slack_d
                    && inside(b.v, widen(self.v2, v_slack))
                    && (b.t_heard - a.t_heard - self.dt_heard).abs() <= self.tol_s + slack_t
            }
        }
    }
}

/// A (point, flight pair) that passed the gates.
#[derive(Clone, Debug)]
struct Cand {
    g: GroundPoint,
    seg1: usize,
    seg2: Option<usize>,
    a: Cpa,
    b: Option<Cpa>,
}

/// Ground points in the plane `frame` at (e, n), as ground points at height `elev`.
fn ground(frame: &Enu, en: &[(f64, f64)], elev: f64) -> Vec<GroundPoint> {
    en.iter()
        .map(|&(e, n)| {
            let p = frame.to_ecef([e, n, 0.0]);
            let (lat, lon, _) = ecef_to_geodetic(p[0], p[1], p[2]);
            GroundPoint::new(lat, lon, elev)
        })
        .collect()
}

fn lens_one(idx: &DayIndex, pair: &Pair, p: &LensParams) -> Vec<Cand> {
    let (w, c) = (idx.bucket_s, p.c);
    let s1 = &idx.segs[pair.seg1];
    let (t1a, t1b) = (pair.b_min as f64 * w - PAD_S, (pair.b_max + 1) as f64 * w + PAD_S);
    let w1 = s1.window(t1a, t1b);
    if w1.len() < 3 {
        return Vec::new();
    }
    let (d1hi, d2hi) = (p.d1.1.min(p.max_range_m), p.d2.1.min(p.max_range_m));
    let second = match pair.seg2 {
        Some(s) if !p.single => {
            let (lo, hi) = lag_range(p.dt_heard, p.d1, p.d2, c, p.tol_s);
            let w2 = idx.segs[s].window(t1a + lo - PAD_S, t1b + hi + PAD_S);
            if w2.len() < 3 {
                return Vec::new();
            }
            Some((&idx.segs[s], w2))
        }
        _ => None,
    };
    let cpa_both = |g: &GroundPoint| (cpa(g.pos, s1, &w1, c), second.as_ref().map(|(s, w2)| cpa(g.pos, s, w2, c)));
    let pts: Vec<GroundPoint> = match &p.points {
        Some(pts) => pts.clone(),
        None => {
            // coarse lattice in the tangent plane at the flight-1 window's centre, within d1hi of its ground track
            let n = w1.len() as f64;
            let ctr: P3 = std::array::from_fn(|k| s1.pos[w1.clone()].iter().map(|q| q[k]).sum::<f64>() / n);
            let (lat_c, lon_c, _) = ecef_to_geodetic(ctr[0], ctr[1], ctr[2]);
            let frame = Enu::new(lat_c, lon_c, 0.0);
            // every 5th sample: at most 5 · 300 m apart, covered by the lattice's 1 km margin
            let track: Vec<(f64, f64)> = s1.pos[w1.clone()]
                .iter()
                .step_by(5)
                .map(|q| {
                    let (la, lo, _) = ecef_to_geodetic(q[0], q[1], q[2]);
                    let e = frame.to_enu(geodetic_to_ecef(la, lo, 0.0));
                    (e[0], e[1])
                })
                .collect();
            let cm = p.coarse_m;
            let span = |k: fn(&(f64, f64)) -> f64| {
                let (a, b) = track.iter().map(k).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
                (((a - d1hi) / cm).floor() as i64)..=(((b + d1hi) / cm).ceil() as i64)
            };
            let reach2 = (d1hi + cm).powi(2);
            let coarse: Vec<(f64, f64)> = span(|q| q.0)
                .flat_map(|e| span(|q| q.1).map(move |n| (e as f64 * cm, n as f64 * cm)))
                .filter(|&(e, n)| track.iter().any(|&(x, y)| (x - e).powi(2) + (y - n).powi(2) <= reach2))
                .collect();
            if coarse.is_empty() {
                return Vec::new();
            }
            let sd = 0.75 * cm;
            let vmin = if p.single { p.v1.0 } else { p.v1.0.min(p.v2.0) };
            let st = sd * (1.0 / vmin.max(10.0) + 1.0 / c);
            let gc = ground(&frame, &coarse, 0.0);
            let pass: Vec<(f64, f64)> = coarse
                .iter()
                .zip(&gc)
                .filter(|(_, g)| {
                    let (a, b) = cpa_both(g);
                    p.gates(&a, b.as_ref(), d1hi, d2hi, sd, 2.0 * st, 0.1)
                })
                .map(|(en, _)| *en)
                .collect();
            if pass.is_empty() {
                return Vec::new();
            }
            // fine lattice around each surviving coarse cell
            let m = (cm / 2.0 / p.spacing_m).ceil() as i64;
            let sp = p.spacing_m;
            let keys: BTreeSet<(i64, i64)> = pass
                .iter()
                .flat_map(|&(e, n)| (-m..=m).flat_map(move |a| (-m..=m).map(move |b| (((e + a as f64 * sp) / sp).round() as i64, ((n + b as f64 * sp) / sp).round() as i64))))
                .collect();
            let fine: Vec<(f64, f64)> = keys.into_iter().map(|(a, b)| (a as f64 * sp, b as f64 * sp)).collect();
            ground(&frame, &fine, p.elev_m)
        }
    };
    let mut cands: Vec<Cand> = pts
        .into_iter()
        .filter_map(|g| {
            let (a, b) = cpa_both(&g);
            p.gates(&a, b.as_ref(), d1hi, d2hi, 0.0, 0.0, 0.0).then_some(Cand { g, seg1: pair.seg1, seg2: pair.seg2, a, b })
        })
        .collect();
    // silence: no other flight may pass within silence_d_m with its CPA heard between the events
    if let (Some(sil), Some(_), false) = (p.silence_d_m, pair.seg2, cands.is_empty()) {
        let mg = SILENCE_MARGIN_S;
        let ta = cands.iter().map(|x| x.a.t_heard).fold(f64::INFINITY, f64::min) + mg;
        let tb = cands.iter().filter_map(|x| x.b.map(|b| b.t_heard)).fold(f64::NEG_INFINITY, f64::max) - mg;
        if tb > ta {
            let n = cands.len() as f64;
            let ctr: P3 = std::array::from_fn(|k| cands.iter().map(|x| x.g.pos[k]).sum::<f64>() / n);
            let rad = cands.iter().map(|x| dist(x.g.pos, ctr)).fold(0.0, f64::max);
            let mut others = idx.near_in(ctr, rad + sil + 150.0 * w / 2.0, (ta / w).floor() as i64, (tb / w).floor() as i64);
            others.remove(&pair.seg1);
            if let Some(s) = pair.seg2 {
                others.remove(&s);
            }
            let mut bad = vec![false; cands.len()];
            for so in others {
                let s = &idx.segs[so];
                let wo = s.window(ta - 60.0, tb + 60.0);
                if wo.len() < 3 {
                    continue;
                }
                for (x, bad) in cands.iter().zip(bad.iter_mut()) {
                    let o = cpa(x.g.pos, s, &wo, c);
                    let hb = x.b.map_or(f64::NAN, |b| b.t_heard);
                    *bad |= o.interior && o.d <= sil && o.t_heard > x.a.t_heard + mg && o.t_heard < hb - mg;
                }
            }
            let mut bad = bad.into_iter();
            cands.retain(|_| !bad.next().unwrap_or(false));
        }
    }
    cands
}

/// One scored (point, flight pair). Single-event rows have `seg2` None and an empty `icao2`.
#[derive(Clone, Debug, PartialEq)]
pub struct ResultRow {
    pub lat: f64,
    pub lon: f64,
    pub elev: f64,
    pub seg1: usize,
    pub seg2: Option<usize>,
    pub icao1: String,
    pub icao2: String,
    pub t_heard1: f64,
    pub d1: f64,
    pub v1: f64,
    pub d2: f64,
    pub v2: f64,
    pub score: f64,
    pub s1: f64,
    pub s2: f64,
    pub shift: f64,
    /// The two-event score, once further events were added ([`rescore_with_extra`]).
    pub score12: Option<f64>,
    /// Scores of the further events and the flights they were matched to.
    pub extra: Vec<f64>,
    pub extra_icao: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SearchOpts {
    pub harmonics: [Harmonics; 2],
    /// Heard-gap tolerance, s (default 6; 30 for one event with a known time).
    pub tol_s: Option<f64>,
    /// Speed gate as a fraction of each event's fitted speed.
    pub v_tol: f64,
    /// Distance gate as multiples of each event's fitted CPA distance.
    pub d_tol: (f64, f64),
    pub silence_d_m: Option<f64>,
    pub max_range_m: f64,
    pub spacing_m: f64,
    pub coarse_m: f64,
    /// Observer height above the ellipsoid, m (no terrain model: one height for every point).
    pub elev_m: f64,
    pub c: f64,
    /// Only flights in (lat_min, lat_max, lon_min, lon_max).
    pub bbox: Option<[f64; 4]>,
    /// Score these known points instead of searching.
    pub points: Vec<(f64, f64)>,
    /// One event: its heard CPA time (unix).
    pub t_heard_unix: Option<f64>,
}

impl Default for SearchOpts {
    fn default() -> Self {
        SearchOpts {
            harmonics: [Harmonics::ONE; 2],
            tol_s: None,
            v_tol: 0.35,
            d_tol: (0.4, 2.5),
            silence_d_m: Some(6000.0),
            max_range_m: 12_000.0,
            spacing_m: 200.0,
            coarse_m: 1000.0,
            elev_m: 0.0,
            c: crate::doppler::default_c(),
            bbox: None,
            points: Vec::new(),
            t_heard_unix: None,
        }
    }
}

/// Join → lens candidates → scores; best first. `ev2` None needs `t_heard_unix`.
pub fn run_search(sp: &Spectrogram, ev1: &EventFit, ev2: Option<&EventFit>, idx: &DayIndex, o: &SearchOpts) -> Result<Vec<ResultRow>, String> {
    let c = o.c;
    let single = ev2.is_none();
    let t_known = o.t_heard_unix;
    if single && t_known.is_none() {
        return Err("one event needs its heard time".into());
    }
    let tol_s = o.tol_s.unwrap_or(if single { 30.0 } else { 6.0 });
    let gate = |e: &EventFit| ((e.v * (1.0 - o.v_tol), e.v * (1.0 + o.v_tol)), (e.d * o.d_tol.0, (e.d * o.d_tol.1).min(o.max_range_m)));
    let (v1, d1) = gate(ev1);
    let ((v2, d2), dt_heard) = match ev2 {
        Some(e2) => (gate(e2), e2.t_cpa - ev1.t_cpa),
        None => (((0.0, 0.0), (0.0, 0.0)), t_known.unwrap_or_default()),
    };
    let points: Option<Vec<GroundPoint>> = (!o.points.is_empty()).then(|| o.points.iter().map(|&(la, lo)| GroundPoint::new(la, lo, o.elev_m)).collect());
    let p = LensParams {
        dt_heard,
        v1,
        d1,
        v2,
        d2,
        tol_s,
        c,
        spacing_m: o.spacing_m,
        coarse_m: o.coarse_m,
        max_range_m: o.max_range_m,
        silence_d_m: o.silence_d_m,
        elev_m: o.elev_m,
        single,
        points,
    };
    let mut a_mask: Option<Vec<bool>> = None;
    if let Some(bb) = o.bbox {
        let (dla, dlo) = (d1.1 / 111_320.0, d1.1 / (111_320.0 * ((bb[0] + bb[1]) / 2.0).to_radians().cos()));
        a_mask = Some(
            idx.samples
                .iter()
                .map(|s| {
                    let (la, lo, _) = ecef_to_geodetic(s.pos[0], s.pos[1], s.pos[2]);
                    la >= bb[0] - dla && la <= bb[1] + dla && lo >= bb[2] - dlo && lo <= bb[3] + dlo
                })
                .collect(),
        );
    }
    if let Some(pts) = &p.points {
        let r2 = (d1.1 + 1500.0).powi(2);
        let m = a_mask.get_or_insert_with(|| vec![true; idx.samples.len()]);
        for (k, s) in idx.samples.iter().enumerate() {
            m[k] &= pts.iter().any(|g| dist2(g.pos, s.pos) <= r2);
        }
    }
    let pairs = if single { single_join(idx, dt_heard, v1, d1, tol_s, c, a_mask.as_deref()) } else { pair_join(idx, dt_heard, v1, d1, v2, d2, tol_s, c, a_mask.as_deref()) };
    let cands: Vec<Cand> = crate::par_map(&pairs, |pr| lens_one(idx, pr, &p)).into_iter().flatten().collect();
    if cands.is_empty() {
        return Ok(Vec::new());
    }
    let w1 = EventWindow::new(sp, ev1, o.harmonics[0]);
    let w2 = ev2.map(|e| EventWindow::new(sp, e, o.harmonics[1]));
    let chunks: Vec<&[Cand]> = cands.chunks(64).collect();
    let mut rows: Vec<ResultRow> = crate::par_map(&chunks, |ch| {
        ch.iter()
            .map(|x| {
                let s1 = &idx.segs[x.seg1];
                let (score, a, b, shift) = match (x.seg2, &w2) {
                    (Some(s2), Some(w2)) => locked_score(&w1, w2, s1, &idx.segs[s2], x.g.pos, x.a.t_heard, c),
                    _ => {
                        let (v, sh) = single_score(&w1, s1, x.g.pos, x.a.t_heard, c);
                        (v, v, 0.0, sh)
                    }
                };
                ResultRow {
                    lat: x.g.lat,
                    lon: x.g.lon,
                    elev: x.g.elev,
                    seg1: x.seg1,
                    seg2: x.seg2,
                    icao1: s1.icao.clone(),
                    icao2: x.seg2.map(|s| idx.segs[s].icao.clone()).unwrap_or_default(),
                    t_heard1: x.a.t_heard,
                    d1: x.a.d,
                    v1: x.a.v,
                    d2: x.b.map_or(f64::NAN, |b| b.d),
                    v2: x.b.map_or(f64::NAN, |b| b.v),
                    score,
                    s1: a,
                    s2: b,
                    shift,
                    score12: None,
                    extra: Vec::new(),
                    extra_icao: Vec::new(),
                }
            })
            .collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect();
    rows.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(rows)
}

/// The best row of each flight pair, best pair first.
pub fn best_per_pair(rows: &[ResultRow]) -> Vec<&ResultRow> {
    let mut sorted: Vec<&ResultRow> = rows.iter().collect();
    sorted.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = BTreeSet::new();
    sorted.into_iter().filter(|r| seen.insert((r.seg1, r.seg2))).collect()
}

/// Which flight an observer at `obs` hears as the event in window `w`, given the recording's
/// clock and event 1's shift: the best score among the flights within range then.
#[allow(clippy::too_many_arguments)]
pub fn pick_flight(idx: &DayIndex, w: &EventWindow, obs: P3, t0_map: f64, shift: f64, c: f64, max_range_m: f64, exclude: &[usize]) -> Option<(usize, f64)> {
    let t_unix = w.fit.t_cpa - t0_map;
    let mut best: Option<(usize, f64)> = None;
    for si in idx.near(obs, t_unix, max_range_m + 150.0 * idx.bucket_s) {
        if exclude.contains(&si) {
            continue;
        }
        let (sc, _) = w.best(&idx.segs[si], obs, t0_map, &[shift], c);
        if sc > best.map_or(0.0, |b| b.1) {
            best = Some((si, sc));
        }
    }
    best
}

/// Adds further measured events to the best `top_pairs` flight pairs: each event is matched to a
/// flight once, at the pair's best point, then scored at every point of the pair with that point's
/// own shift, so every event is on one clock. Returns those pairs' rows re-ranked by the sum.
#[allow(clippy::too_many_arguments)]
pub fn rescore_with_extra(
    sp: &Spectrogram,
    ev1: &EventFit,
    extra: &[(EventFit, Harmonics)],
    idx: &DayIndex,
    rows: &[ResultRow],
    top_pairs: usize,
    c: f64,
    max_range_m: f64,
) -> Vec<ResultRow> {
    let xw: Vec<EventWindow> = extra.iter().map(|(e, h)| EventWindow::new(sp, e, *h)).collect();
    let keys: BTreeSet<(usize, Option<usize>)> = best_per_pair(rows).into_iter().take(top_pairs).map(|r| (r.seg1, r.seg2)).collect();
    let groups: Vec<Vec<ResultRow>> = keys.iter().map(|k| rows.iter().filter(|r| (r.seg1, r.seg2) == *k).cloned().collect()).collect();
    let mut out: Vec<ResultRow> = crate::par_map(&groups, |g| {
        let Some(best) = g.iter().max_by(|a, b| a.score.total_cmp(&b.score)) else {
            return Vec::new();
        };
        let obs0 = geodetic_to_ecef(best.lat, best.lon, best.elev);
        let excl: Vec<usize> = std::iter::once(best.seg1).chain(best.seg2).collect();
        let chosen: Vec<Option<usize>> = xw.iter().map(|w| pick_flight(idx, w, obs0, ev1.t_cpa - best.t_heard1, best.shift, c, max_range_m, &excl).map(|x| x.0)).collect();
        g.iter()
            .map(|r| {
                let obs = geodetic_to_ecef(r.lat, r.lon, r.elev);
                let t0_map = ev1.t_cpa - r.t_heard1;
                let xs: Vec<f64> = xw.iter().zip(&chosen).map(|(w, si)| si.map_or(0.0, |si| w.best(&idx.segs[si], obs, t0_map, &[r.shift], c).0)).collect();
                let s12 = r.score12.unwrap_or(r.score);
                ResultRow {
                    score: s12 + xs.iter().sum::<f64>(),
                    score12: Some(s12),
                    extra: xs,
                    extra_icao: chosen.iter().map(|si| si.map(|s| idx.segs[s].icao.clone()).unwrap_or_default()).collect(),
                    ..r.clone()
                }
            })
            .collect()
    })
    .into_iter()
    .flatten()
    .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

#[derive(Clone, Debug)]
pub struct RefineOpts {
    pub spacing_m: f64,
    pub half_m: f64,
    pub harmonics: [Harmonics; 2],
    pub elev_m: f64,
    pub c: f64,
    pub max_range_m: f64,
}

impl Default for RefineOpts {
    fn default() -> Self {
        RefineOpts { spacing_m: 50.0, half_m: 400.0, harmonics: [Harmonics::ONE; 2], elev_m: 0.0, c: crate::doppler::default_c(), max_range_m: 12_000.0 }
    }
}

#[derive(Clone, Debug)]
pub struct FineRow {
    pub lat: f64,
    pub lon: f64,
    pub score: f64,
    pub s1: f64,
    pub s2: f64,
    pub extra: Vec<f64>,
    pub shift: f64,
}

#[derive(Clone, Debug)]
pub struct Refined {
    /// Best first.
    pub rows: Vec<FineRow>,
    /// Flights the extra events were matched to.
    pub extra_icao: Vec<String>,
    /// Radius around the peak holding the points within 2 % of its score: the error circle.
    pub spread_m: f64,
}

/// A fine grid around one result row of a two-event search, with further events on its clock.
pub fn refine(sp: &Spectrogram, ev1: &EventFit, ev2: &EventFit, idx: &DayIndex, row: &ResultRow, extra: &[(EventFit, Harmonics)], o: &RefineOpts) -> Result<Refined, String> {
    let c = o.c;
    let s2i = row.seg2.ok_or("refine needs a two-event result")?;
    let (seg1, seg2) = (idx.segs.get(row.seg1).ok_or("the result is not from this track file")?, idx.segs.get(s2i).ok_or("the result is not from this track file")?);
    let w1 = EventWindow::new(sp, ev1, o.harmonics[0]);
    let w2 = EventWindow::new(sp, ev2, o.harmonics[1]);
    let obs0 = geodetic_to_ecef(row.lat, row.lon, o.elev_m);
    let t0_map0 = ev1.t_cpa - row.t_heard1;
    let mut xsegs = Vec::new();
    let mut xwins = Vec::new();
    for (e, h) in extra {
        let w = EventWindow::new(sp, e, *h);
        let (k, _) = pick_flight(idx, &w, obs0, t0_map0, row.shift, c, o.max_range_m, &[])
            .ok_or_else(|| format!("no flight near the candidate at the time of the extra event at {:.0} s", e.t_cpa))?;
        xsegs.push(k);
        xwins.push(w);
    }
    let (dlat, dlon) = (o.half_m / 111_320.0, o.half_m / (111_320.0 * row.lat.to_radians().cos()));
    let (slat, slon) = (o.spacing_m / 111_320.0, o.spacing_m / (111_320.0 * row.lat.to_radians().cos()));
    let lats = crate::arange(row.lat - dlat, row.lat + dlat, slat);
    let lons = crate::arange(row.lon - dlon, row.lon + dlon, slon);
    let grid: Vec<(f64, f64)> = lats.iter().flat_map(|&la| lons.iter().map(move |&lo| (la, lo))).collect();
    let all = 0..seg1.t.len();
    let mut rows: Vec<FineRow> = crate::par_map(&grid, |&(lat, lon)| {
        let obs = geodetic_to_ecef(lat, lon, o.elev_m);
        let a = cpa(obs, seg1, &all, c);
        let (tot, s1, s2, sh) = locked_score(&w1, &w2, seg1, seg2, obs, a.t_heard, c);
        let t0_map = ev1.t_cpa - a.t_heard;
        let xs: Vec<f64> = xsegs.iter().zip(&xwins).map(|(&k, w)| w.best(&idx.segs[k], obs, t0_map, &[sh], c).0).collect();
        FineRow { lat, lon, score: tot + xs.iter().sum::<f64>(), s1, s2, extra: xs, shift: sh }
    });
    rows.sort_by(|a, b| b.score.total_cmp(&a.score));
    let peak = rows.first().ok_or("empty refine grid")?.clone();
    let spread_m = rows.iter().filter(|r| r.score >= peak.score - 0.02 * peak.score.abs()).map(|r| haversine_m(peak.lat, peak.lon, r.lat, r.lon)).fold(o.spacing_m, f64::max);
    Ok(Refined { rows, extra_icao: xsegs.iter().map(|&k| idx.segs[k].icao.clone()).collect(), spread_m })
}

const CSV_COLUMNS: [&str; 16] = ["lat", "lon", "elev", "seg1", "seg2", "icao1", "icao2", "t_heard1", "d1", "v1", "d2", "v2", "score", "s1", "s2", "shift"];

/// The result table as CSV (seg2 −1 for one event); extra events add score12, s3… and x_icao1….
pub fn to_csv(rows: &[ResultRow]) -> String {
    let nx = rows.iter().map(|r| r.extra.len()).max().unwrap_or(0);
    let mut head: Vec<String> = CSV_COLUMNS.iter().map(|s| s.to_string()).collect();
    if nx > 0 {
        head.push("score12".into());
        head.extend((0..nx).map(|k| format!("s{}", k + 3)));
        head.extend((0..nx).map(|k| format!("x_icao{}", k + 1)));
    }
    let mut out = head.join(",") + "\n";
    for r in rows {
        let mut f = vec![
            format!("{:.6}", r.lat),
            format!("{:.6}", r.lon),
            format!("{:.1}", r.elev),
            r.seg1.to_string(),
            r.seg2.map_or("-1".into(), |s| s.to_string()),
            r.icao1.clone(),
            r.icao2.clone(),
            format!("{:.3}", r.t_heard1),
            format!("{:.1}", r.d1),
            format!("{:.2}", r.v1),
            format!("{:.1}", r.d2),
            format!("{:.2}", r.v2),
            format!("{:.6}", r.score),
            format!("{:.6}", r.s1),
            format!("{:.6}", r.s2),
            format!("{}", r.shift),
        ];
        if nx > 0 {
            f.push(format!("{:.6}", r.score12.unwrap_or(r.score)));
            f.extend((0..nx).map(|k| format!("{:.6}", r.extra.get(k).copied().unwrap_or(0.0))));
            f.extend((0..nx).map(|k| r.extra_icao.get(k).cloned().unwrap_or_default()));
        }
        out += &(f.join(",") + "\n");
    }
    out
}

/// Reads a table [`to_csv`] wrote (the columns a refine needs at least).
pub fn from_csv(text: &str) -> Result<Vec<ResultRow>, String> {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().ok_or("empty results file")?.split(',').map(str::trim).collect();
    let col = |name: &str| head.iter().position(|h| *h == name).ok_or(format!("results file: no {name} column"));
    let ix: Vec<usize> = CSV_COLUMNS.iter().map(|n| col(n)).collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (n, l) in lines.enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let f: Vec<&str> = l.split(',').map(str::trim).collect();
        let bad = || format!("results file line {}: unreadable", n + 2);
        let num = |k: usize| f.get(ix[k]).and_then(|s| s.parse::<f64>().ok()).ok_or_else(bad);
        let text = |k: usize| f.get(ix[k]).map(|s| s.to_string()).ok_or_else(bad);
        let seg2 = num(4)?;
        out.push(ResultRow {
            lat: num(0)?,
            lon: num(1)?,
            elev: num(2)?,
            seg1: num(3)? as usize,
            seg2: (seg2 >= 0.0).then_some(seg2 as usize),
            icao1: text(5)?,
            icao2: text(6)?,
            t_heard1: num(7)?,
            d1: num(8)?,
            v1: num(9)?,
            d2: num(10)?,
            v2: num(11)?,
            score: num(12)?,
            s1: num(13)?,
            s2: num(14)?,
            shift: num(15)?,
            score12: None,
            extra: Vec::new(),
            extra_icao: Vec::new(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_csv_round_trip() {
        let r = ResultRow {
            lat: 40.5,
            lon: -73.25,
            elev: 0.0,
            seg1: 3,
            seg2: None,
            icao1: "abc123".into(),
            icao2: String::new(),
            t_heard1: 1_700_000_000.5,
            d1: 2500.0,
            v1: 60.5,
            d2: f64::NAN,
            v2: f64::NAN,
            score: 12.5,
            s1: 12.5,
            s2: 0.0,
            shift: -0.5,
            score12: None,
            extra: Vec::new(),
            extra_icao: Vec::new(),
        };
        let back = from_csv(&to_csv(std::slice::from_ref(&r))).unwrap();
        assert_eq!((back[0].seg1, back[0].seg2, back[0].icao1.as_str(), back[0].shift, back[0].score), (3, None, "abc123", -0.5, 12.5));
        assert!(from_csv("lat,lon\n1,2\n").is_err());
        assert_eq!(crate::score::f0_scales().len(), 21);
    }
}
