//! Group tyre-pressure sensors heard together into vehicles (arXiv 2609.27803, time patterns of
//! sub-GHz devices): a car carries several TPMS sensors that transmit around the same times, so
//! sensor IDs heard close together again and again are one vehicle.
//!
//! Within a session only. The TPMS decoder hashes a sensor ID with a key that is new every run and
//! never stored, so the IDs here are stable only while the receiver runs; a vehicle cannot be
//! followed from one session to the next, and a follower warning across places would need that
//! privacy choice revisited.

use std::collections::{HashMap, HashSet};

/// Two sensors heard within this many seconds of each other count as heard together.
const WINDOW_S: f64 = 20.0;
/// A pair must be heard together this many times before it joins one vehicle, so a car passing once
/// or a stray coincidence does not make a group. shortcut: a fixed count; a busy road might want
/// more and a quiet one fewer — make it a setting if the grouping is noisy in practice.
const MIN_TOGETHER: u32 = 3;
/// Caps so a busy road cannot grow the maps without bound.
const MAX_IDS: usize = 4000;
const MAX_PAIRS: usize = 50_000;

#[derive(Default)]
pub struct Vehicles {
    /// Sensor ID → when it was last heard (seconds).
    last: HashMap<String, f64>,
    /// Unordered pair of IDs (smaller first) → how many times heard together.
    pairs: HashMap<(String, String), u32>,
}

impl Vehicles {
    /// A tyre sensor `id` heard at `now` (seconds): count it as heard together with every other
    /// sensor seen within the window.
    pub fn heard(&mut self, id: &str, now: f64) {
        self.last.retain(|_, t| now - *t <= WINDOW_S);
        if self.last.len() >= MAX_IDS && !self.last.contains_key(id) {
            return;
        }
        for (other, &t) in &self.last {
            if other != id && (now - t).abs() <= WINDOW_S {
                let pair = if id < other.as_str() {
                    (id.to_string(), other.clone())
                } else {
                    (other.clone(), id.to_string())
                };
                *self.pairs.entry(pair).or_default() += 1;
            }
        }
        self.last.insert(id.to_string(), now);
        if self.pairs.len() > MAX_PAIRS {
            // shortcut: when the map is large, forget pairs heard together only once.
            self.pairs.retain(|_, n| *n > 1);
        }
    }

    /// The vehicles found so far: each a sorted group of sensor IDs heard together often — a
    /// connected component of the pairs seen at least [`MIN_TOGETHER`] times. Groups are of two or
    /// more sensors; a lone sensor is not a vehicle.
    pub fn groups(&self) -> Vec<Vec<String>> {
        components(&self.pairs, MIN_TOGETHER)
    }
}

/// Connected components of IDs linked by a pair seen at least `min` times — each a sorted group of
/// two or more. Shared by [`Vehicles`] and the remote-control household grouping.
pub(crate) fn components(pairs: &HashMap<(String, String), u32>, min: u32) -> Vec<Vec<String>> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for ((a, b), n) in pairs {
        if *n >= min {
            adj.entry(a).or_default().push(b);
            adj.entry(b).or_default().push(a);
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<Vec<String>> = Vec::new();
    for &start in adj.keys() {
        if seen.contains(start) {
            continue;
        }
        let mut comp = Vec::new();
        let mut stack = vec![start];
        while let Some(x) = stack.pop() {
            if !seen.insert(x) {
                continue;
            }
            comp.push(x.to_string());
            stack.extend(adj.get(x).into_iter().flatten().copied());
        }
        comp.sort();
        out.push(comp);
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensors_heard_together_group_into_vehicles() {
        let mut v = Vehicles::default();
        // Two cars pass four times each; a1..a4 are one car, b1,b2 another. c1 is a lone sensor.
        for pass in 0..4 {
            let base = pass as f64 * 200.0;
            for (i, id) in ["a1", "a2", "a3", "a4"].iter().enumerate() {
                v.heard(id, base + i as f64); // all within the window of each other
            }
            for (i, id) in ["b1", "b2"].iter().enumerate() {
                v.heard(id, base + 50.0 + i as f64);
            }
            v.heard("c1", base + 90.0); // well clear of the b-car's window
        }
        let g = v.groups();
        assert_eq!(g, vec![vec!["a1", "a2", "a3", "a4"], vec!["b1", "b2"]], "{g:?}");
        // The lone sensor is in no group.
        assert!(!g.iter().flatten().any(|id| id == "c1"));
    }

    #[test]
    fn a_single_coincidence_is_not_a_vehicle() {
        let mut v = Vehicles::default();
        // x and y heard together once (under MIN_TOGETHER): not a group.
        v.heard("x", 0.0);
        v.heard("y", 1.0);
        assert!(v.groups().is_empty());
        // Sensors far apart in time never pair.
        v.heard("z", 1000.0);
        assert!(v.groups().is_empty());
    }
}
