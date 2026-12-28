//! Group remote-control button presses into households (arXiv 2609.27803, time patterns of sub-GHz
//! devices). The ISM decoder already collapses a press's burst of repeats into one event, so each
//! event this sees is one press. Remotes whose presses fall around the same times again and again
//! are used by one household.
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
/// Caps so a busy band cannot grow the maps without bound.
const MAX_IDS: usize = 4000;
const MAX_PAIRS: usize = 50_000;

#[derive(Default)]
pub struct Remotes {
    /// Remote ID → how many presses (button actions) it has made.
    presses: HashMap<String, u32>,
    /// Remote ID → time of its last press, for the co-occurrence grouping and the collapse guard.
    recent: HashMap<String, f64>,
    /// Unordered pair of IDs (smaller first) → how many times pressed together.
    pairs: HashMap<(String, String), u32>,
}

impl Remotes {
    /// One remote-control press of `id` at `now` (seconds).
    pub fn heard(&mut self, id: &str, now: f64) {
        // A second event within the collapse window is the same press.
        if self.recent.get(id).is_some_and(|&t| (now - t).abs() < COLLAPSE_S) {
            return;
        }
        if self.recent.len() >= MAX_IDS && !self.recent.contains_key(id) {
            return;
        }
        *self.presses.entry(id.to_string()).or_default() += 1;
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_within_the_window_are_one_press() {
        let mut r = Remotes::default();
        r.heard("fob", 0.0);
        r.heard("fob", 1.0); // within the collapse window: still one press
        assert_eq!(r.presses("fob"), 1);
        r.heard("fob", 10.0); // a separate press
        assert_eq!(r.presses("fob"), 2);
    }

    #[test]
    fn remotes_pressed_together_group_into_a_household() {
        let mut r = Remotes::default();
        // Two remotes pressed together on four occasions; a lone remote elsewhere.
        for round in 0..4 {
            let base = f64::from(round) * 1000.0;
            r.heard("door", base);
            r.heard("gate", base + 5.0); // within WINDOW_S of "door"
            r.heard("lone", base + 500.0); // far from the pair
        }
        let h = r.households();
        assert_eq!(h, vec![vec!["door".to_string(), "gate".to_string()]], "{h:?}");
        assert!(!h.iter().flatten().any(|id| id == "lone"));
    }
}
