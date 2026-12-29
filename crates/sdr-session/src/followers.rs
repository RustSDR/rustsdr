//! Follower warning (arXiv 2609.27803, time patterns of sub-GHz devices): a tyre-sensor vehicle
//! heard at several of the user's places over time may be following them, like the Bluetooth
//! tracker detection. Opt-in, and only meaningful with the stable TPMS hash (the user's choice):
//! the sensor codes here keep one value across sessions so a car can be matched at different places.
//!
//! Stored: a coarse place cell and the last time per sensor, with a retention the user sets. No raw
//! sensor ID, address or exact position — the ID is the decoder's keyed hash and the place is a
//! ~1 km cell.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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

/// A follower warning grouped by vehicle: the sensor IDs that travel together and the places their
/// vehicle was heard at.
pub struct VehicleFollower {
    pub sensors: Vec<String>,
    pub places: Vec<String>,
}

/// Fold per-sensor follower candidates into per-vehicle warnings using this session's vehicle groups
/// (sensor IDs heard together — [`crate::vehicles`]). A vehicle that holds any candidate becomes one
/// warning naming all its sensors, with the union of those candidates' places; a candidate in no
/// known group stays on its own. Most places first.
pub fn by_vehicle(candidates: &[(String, Vec<String>)], groups: &[Vec<String>]) -> Vec<VehicleFollower> {
    let mut by_group: BTreeMap<usize, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut out: Vec<VehicleFollower> = Vec::new();
    for (sensor, places) in candidates {
        match groups.iter().position(|g| g.iter().any(|s| s == sensor)) {
            Some(gi) => {
                let e = by_group.entry(gi).or_default();
                e.0.extend(groups[gi].iter().cloned()); // name the whole vehicle, not just the hit
                e.1.extend(places.iter().cloned());
            }
            None => out.push(VehicleFollower { sensors: vec![sensor.clone()], places: places.clone() }),
        }
    }
    out.extend(by_group.into_values().map(|(s, p)| VehicleFollower { sensors: s.into_iter().collect(), places: p.into_iter().collect() }));
    out.sort_by(|a, b| b.places.len().cmp(&a.places.len()).then_with(|| a.sensors.cmp(&b.sensors)));
    out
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
    fn candidates_group_by_vehicle() {
        // Two sensors of one car are both followers; a third sensor is a lone follower.
        let cands = vec![
            ("a".to_string(), vec![cell(1.0, 1.0), cell(2.0, 2.0)]),
            ("b".to_string(), vec![cell(2.0, 2.0), cell(3.0, 3.0)]),
            ("c".to_string(), vec![cell(4.0, 4.0), cell(5.0, 5.0)]),
        ];
        let groups = vec![vec!["a".to_string(), "b".to_string(), "d".to_string()]];
        let v = by_vehicle(&cands, &groups);
        assert_eq!(v.len(), 2, "one vehicle (a,b,d) and the lone sensor c");
        // The vehicle names all its sensors and unions the places (three distinct cells).
        let car = v.iter().find(|f| f.sensors.len() > 1).unwrap();
        assert_eq!(car.sensors, vec!["a", "b", "d"]);
        assert_eq!(car.places.len(), 3);
        // The lone follower stays on its own.
        assert!(v.iter().any(|f| f.sensors == ["c"]));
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
