//! Group remote-control button presses into households (arXiv 2609.27803, time patterns of sub-GHz
//! devices). The ISM decoder already collapses a press's burst of repeats into one event, so each
//! event this sees is one press. Remotes whose presses fall around the same times again and again
//! are used by one household.
//!
//! A second grouping looks at *when* in the day each remote is used, not who is used alongside it:
//! remotes with a similar daily rhythm ([`Remotes::by_schedule`], DBSCAN over each remote's
//! hour-of-day profile) may belong together even when their presses do not fall in the same minutes.
//! It is coarser than the co-occurrence grouping and shares the confound that two unrelated
//! households keeping the same hours look alike, so it is shown as "a similar daily rhythm", not as a
//! certain household.
//!
//! Within a session only, and a heuristic: the IDs are the ISM decoder's per-run codes, and the
//! caller feeds only command-only devices (a reading-carrying sensor is not a remote). Counts and
//! groupings only — no ID is shown in the clear, exactly as the vehicle grouping.

use crate::vehicles::components;
use std::collections::HashMap;

/// Two events of one remote within this many seconds are the same press (guards a rare double-emit).
const COLLAPSE_S: f64 = 3.0;
/// Two remotes pressed within this many seconds of each other count as used together.
const WINDOW_S: f64 = 120.0;
/// A pair must be pressed together this many times before it joins one household.
const MIN_TOGETHER: u32 = 3;
/// A remote needs at least this many presses before its hour-of-day profile is clustered, so a
/// handful of presses does not make a confident rhythm.
const MIN_PRESSES_FOR_RHYTHM: u32 = 8;
/// DBSCAN: two smoothed hour profiles within this L1 distance (0…2) are neighbours.
const RHYTHM_EPS: f64 = 0.6;
/// DBSCAN: a rhythm cluster needs at least this many remotes.
const RHYTHM_MIN_PTS: usize = 2;
/// Caps so a busy band cannot grow the maps without bound.
const MAX_IDS: usize = 4000;
const MAX_PAIRS: usize = 50_000;

#[derive(Default)]
pub struct Remotes {
    /// Remote ID → how many presses (button actions) it has made.
    presses: HashMap<String, u32>,
    /// Remote ID → time of its last press, for the co-occurrence grouping and the collapse guard.
    recent: HashMap<String, f64>,
    /// Remote ID → presses per hour of the day (local), for the rhythm clustering.
    hours: HashMap<String, [u32; 24]>,
    /// Unordered pair of IDs (smaller first) → how many times pressed together.
    pairs: HashMap<(String, String), u32>,
}

impl Remotes {
    /// One remote-control press of `id` at `now` (seconds, any steady clock) in local hour-of-day
    /// `hour` (0…23).
    pub fn heard(&mut self, id: &str, now: f64, hour: u8) {
        // A second event within the collapse window is the same press.
        if self.recent.get(id).is_some_and(|&t| (now - t).abs() < COLLAPSE_S) {
            return;
        }
        if self.recent.len() >= MAX_IDS && !self.recent.contains_key(id) {
            return;
        }
        *self.presses.entry(id.to_string()).or_default() += 1;
        self.hours.entry(id.to_string()).or_default()[(hour % 24) as usize] += 1;
        self.recent.retain(|_, t| now - *t <= WINDOW_S);
        for (other, &t) in &self.recent {
            if other != id && (now - t).abs() <= WINDOW_S {
                let pair = if id < other.as_str() {
                    (id.to_string(), other.clone())
                } else {
                    (other.clone(), id.to_string())
                };
                *self.pairs.entry(pair).or_default() += 1;
            }
        }
        self.recent.insert(id.to_string(), now);
        if self.pairs.len() > MAX_PAIRS {
            self.pairs.retain(|_, n| *n > 1);
        }
    }

    /// How many presses `id` has made this session.
    pub fn presses(&self, id: &str) -> u32 {
        self.presses.get(id).copied().unwrap_or(0)
    }

    /// Households: remotes pressed around the same times again and again, each a sorted group of two
    /// or more IDs.
    pub fn households(&self) -> Vec<Vec<String>> {
        components(&self.pairs, MIN_TOGETHER)
    }

    /// Remotes with a similar daily rhythm: DBSCAN over each remote's smoothed, normalised
    /// hour-of-day profile, each a sorted group of two or more IDs. Coarser than [`households`] and
    /// subject to the shared-schedule confound; present it as a rhythm, not a certain household.
    pub fn by_schedule(&self) -> Vec<Vec<String>> {
        let mut ids: Vec<&String> = Vec::new();
        let mut profiles: Vec<[f64; 24]> = Vec::new();
        for (id, h) in &self.hours {
            if self.presses.get(id).copied().unwrap_or(0) >= MIN_PRESSES_FOR_RHYTHM {
                ids.push(id);
                profiles.push(smooth_profile(h));
            }
        }
        let mut out: Vec<Vec<String>> = dbscan(&profiles, RHYTHM_EPS, RHYTHM_MIN_PTS)
            .into_iter()
            .map(|c| {
                let mut g: Vec<String> = c.into_iter().map(|i| ids[i].clone()).collect();
                g.sort();
                g
            })
            .collect();
        out.sort();
        out
    }
}

/// An hour-of-day histogram blurred over neighbouring hours (circular) and normalised to sum 1, so
/// two remotes used an hour apart read as similar rather than as unrelated.
fn smooth_profile(h: &[u32; 24]) -> [f64; 24] {
    const K: [f64; 5] = [0.25, 0.5, 1.0, 0.5, 0.25]; // weights for −2…+2 hours
    let mut p = [0.0f64; 24];
    for (i, slot) in p.iter_mut().enumerate() {
        *slot = (0..5).map(|j| h[(i + 24 + j - 2) % 24] as f64 * K[j]).sum();
    }
    let sum: f64 = p.iter().sum();
    if sum > 0.0 {
        for v in &mut p {
            *v /= sum;
        }
    }
    p
}

/// DBSCAN over L1 distance between profiles, returning the index groups of each cluster (noise
/// points are left out). Standard algorithm; `min_pts` counts the point itself.
fn dbscan(pts: &[[f64; 24]], eps: f64, min_pts: usize) -> Vec<Vec<usize>> {
    let n = pts.len();
    let dist = |a: &[f64; 24], b: &[f64; 24]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f64>();
    let region = |i: usize| (0..n).filter(|&j| dist(&pts[i], &pts[j]) <= eps).collect::<Vec<usize>>();
    const UNVISITED: i32 = -2;
    const NOISE: i32 = -1;
    let mut cid = vec![UNVISITED; n];
    let mut clusters = 0;
    for i in 0..n {
        if cid[i] != UNVISITED {
            continue;
        }
        let mut nb = region(i);
        if nb.len() < min_pts {
            cid[i] = NOISE;
            continue;
        }
        let c = clusters;
        clusters += 1;
        cid[i] = c;
        let mut k = 0;
        while k < nb.len() {
            let j = nb[k];
            k += 1;
            if cid[j] == NOISE {
                cid[j] = c; // a border point
            }
            if cid[j] != UNVISITED {
                continue;
            }
            cid[j] = c;
            let jn = region(j);
            if jn.len() >= min_pts {
                nb.extend(jn);
            }
        }
    }
    let mut out = vec![Vec::new(); clusters.max(0) as usize];
    for (i, &c) in cid.iter().enumerate() {
        if c >= 0 {
            out[c as usize].push(i);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_within_the_window_are_one_press() {
        let mut r = Remotes::default();
        r.heard("fob", 0.0, 8);
        r.heard("fob", 1.0, 8); // within the collapse window: still one press
        assert_eq!(r.presses("fob"), 1);
        r.heard("fob", 10.0, 8); // a separate press
        assert_eq!(r.presses("fob"), 2);
    }

    #[test]
    fn remotes_pressed_together_group_into_a_household() {
        let mut r = Remotes::default();
        // Two remotes pressed together on four occasions; a lone remote elsewhere.
        for round in 0..4 {
            let base = f64::from(round) * 1000.0;
            r.heard("door", base, 8);
            r.heard("gate", base + 5.0, 8); // within WINDOW_S of "door"
            r.heard("lone", base + 500.0, 8); // far from the pair
        }
        let h = r.households();
        assert_eq!(h, vec![vec!["door".to_string(), "gate".to_string()]], "{h:?}");
        assert!(!h.iter().flatten().any(|id| id == "lone"));
    }

    #[test]
    fn remotes_with_a_similar_daily_rhythm_cluster() {
        let mut r = Remotes::default();
        // "a" and "b" are used mornings an hour apart; "c" is used at night. Presses are spaced so
        // none collapse. The hour-of-day is independent of the (steady) press time here.
        for i in 0..10 {
            let t = f64::from(i) * 100.0;
            r.heard("a", t, if i % 2 == 0 { 7 } else { 8 });
            r.heard("b", t + 10.0, if i % 2 == 0 { 8 } else { 9 });
            r.heard("c", t + 20.0, if i % 2 == 0 { 22 } else { 23 });
        }
        // The two morning remotes share a rhythm; the night remote is on its own.
        assert_eq!(r.by_schedule(), vec![vec!["a".to_string(), "b".to_string()]], "{:?}", r.by_schedule());
    }
}
