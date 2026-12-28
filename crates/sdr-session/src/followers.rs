//! Follower warning (arXiv 2609.27803, time patterns of sub-GHz devices): a tyre-sensor vehicle
//! heard at several of the user's places over time may be following them, like the Bluetooth
//! tracker detection. Opt-in, and only meaningful with the stable TPMS hash (the user's choice):
//! the sensor codes here keep one value across sessions so a car can be matched at different places.
//!
//! Stored: a coarse place cell and the last time per sensor, with a retention the user sets. No raw
//! sensor ID, address or exact position — the ID is the decoder's keyed hash and the place is a
//! ~1 km cell.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A position rounded to a ~1 km cell, so a place is coarse. shortcut: 0.01° (~1.1 km N–S); fine
/// enough to tell home from work, coarse enough not to pin a street. Widen it if that is too fine.
pub fn cell(lat: f64, lon: f64) -> String {
    format!("{:.2},{:.2}", (lat * 100.0).round() / 100.0, (lon * 100.0).round() / 100.0)
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Followers {
    /// Stable sensor code → place cell → last seen (Unix seconds).
    seen: BTreeMap<String, BTreeMap<String, f64>>,
}

impl Followers {
    /// Record a sensor `id` heard in place `cell` at `now`; then forget places (and the sensors left
    /// with none) last seen before `now - keep_s`.
    pub fn record(&mut self, id: &str, cell: String, now: f64, keep_s: f64) {
        self.seen.entry(id.to_string()).or_default().insert(cell, now);
        self.prune(now, keep_s);
    }

    /// Drop places last seen before `now - keep_s`, and any sensor then left with none.
    pub fn prune(&mut self, now: f64, keep_s: f64) {
        for places in self.seen.values_mut() {
            places.retain(|_, t| now - *t <= keep_s);
        }
        self.seen.retain(|_, places| !places.is_empty());
    }

    /// Sensors seen at two or more of the user's places — the follower candidates — each with its
    /// places, most places first.
    pub fn candidates(&self) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = self
            .seen
            .iter()
            .filter(|(_, p)| p.len() >= 2)
            .map(|(id, p)| (id.clone(), p.keys().cloned().collect()))
            .collect();
        out.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
        out
    }

    /// How many sensors are tracked (for the UI to say what is stored).
    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DAY: f64 = 86_400.0;

    #[test]
    fn a_sensor_at_two_places_is_a_follower() {
        let mut f = Followers::default();
        f.record("ABC", cell(40.0, 10.0), 0.0, 90.0 * DAY);
        assert!(f.candidates().is_empty(), "one place is not a follower");
        f.record("ABC", cell(40.5, 10.5), DAY, 90.0 * DAY);
        assert_eq!(f.candidates(), vec![("ABC".to_string(), vec![cell(40.0, 10.0), cell(40.5, 10.5)])]);
        // A second reading a few metres away rounds to the same cell, so it is not a new place.
        f.record("ABC", cell(40.001, 10.001), 2.0 * DAY, 90.0 * DAY);
        assert_eq!(f.candidates()[0].1.len(), 2);
    }

    #[test]
    fn old_sightings_are_forgotten() {
        let mut f = Followers::default();
        f.record("X", cell(1.0, 1.0), 0.0, 10.0 * DAY);
        f.record("X", cell(2.0, 2.0), 0.0, 10.0 * DAY);
        assert_eq!(f.candidates().len(), 1);
        f.prune(20.0 * DAY, 10.0 * DAY);
        assert!(f.candidates().is_empty() && f.is_empty(), "all pruned");
    }
}
