//! Cell towers estimated from your own scans (item: cell map, NetMonster-like). A mobile cell heard
//! at several places, each with a signal level, points back to its tower: you are closest where it
//! is strongest. This keeps the places a cell was heard and estimates the tower as the signal-
//! weighted centre of them, and reads and writes the list as CSV so scans can be shared or merged.
//!
//! shortcut: the estimate is a signal-weighted centre of the places heard, not a path-loss
//! trilateration — enough to drop a tower on the map from a handful of places, but biased toward
//! where you happened to stand; replace with a least-squares path-loss fit if more accuracy matters.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Keep at most this many places per cell (the most recent).
const MAX_OBS: usize = 64;
/// Keep at most this many cells.
const MAX_CELLS: usize = 50_000;

#[derive(Clone, Serialize, Deserialize)]
struct Obs {
    lat: f64,
    lon: f64,
    level_db: f64,
    t: f64,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Towers {
    /// Cell key (e.g. "LTE B20 EARFCN3200 PCI77") → the places it was heard.
    seen: BTreeMap<String, Vec<Obs>>,
}

/// One estimated tower.
pub struct Tower {
    pub key: String,
    pub lat: f64,
    pub lon: f64,
    /// How many places the cell was heard (confidence; one place is just that place).
    pub places: usize,
    /// Its strongest level (dB).
    pub best_db: f64,
}

/// Signal-weighted centre of the places: stronger places (linear power) pull the estimate toward
/// them, which is where the tower is.
fn estimate(obs: &[Obs]) -> Option<(f64, f64, f64)> {
    let mut sw = 0.0;
    let (mut slat, mut slon, mut best) = (0.0, 0.0, f64::NEG_INFINITY);
    for o in obs {
        let w = 10f64.powf(o.level_db / 10.0); // dB → linear power.
        sw += w;
        slat += w * o.lat;
        slon += w * o.lon;
        best = best.max(o.level_db);
    }
    (sw > 0.0).then(|| (slat / sw, slon / sw, best))
}

impl Towers {
    /// Record that cell `key` was heard at (`lat`, `lon`) at level `level_db`, at time `now`.
    pub fn observe(&mut self, key: &str, lat: f64, lon: f64, level_db: f64, now: f64) {
        if self.seen.len() >= MAX_CELLS && !self.seen.contains_key(key) {
            return;
        }
        let obs = self.seen.entry(key.to_string()).or_default();
        obs.push(Obs { lat, lon, level_db, t: now });
        if obs.len() > MAX_OBS {
            let cut = obs.len() - MAX_OBS;
            obs.drain(..cut);
        }
    }

    /// The estimated towers, most places first.
    pub fn towers(&self) -> Vec<Tower> {
        let mut out: Vec<Tower> = self
            .seen
            .iter()
            .filter_map(|(key, obs)| {
                estimate(obs).map(|(lat, lon, best_db)| Tower { key: key.clone(), lat, lon, places: obs.len(), best_db })
            })
            .collect();
        out.sort_by(|a, b| b.places.cmp(&a.places).then_with(|| a.key.cmp(&b.key)));
        out
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }

    /// The estimated towers as CSV: key, latitude, longitude, places heard, best level (dB).
    pub fn to_csv(&self) -> String {
        let mut s = String::from("cell,lat,lon,places,best_db\n");
        for t in self.towers() {
            // Quote the key (it has spaces, never a comma or quote in our keys).
            let _ = writeln!(s, "\"{}\",{:.6},{:.6},{},{:.1}", t.key, t.lat, t.lon, t.places, t.best_db);
        }
        s
    }

    /// Merge a CSV written by `to_csv` (another device's scans), each row as one observation at its
    /// estimated place. Returns how many rows were read. Unknown or malformed rows are skipped.
    pub fn import_csv(&mut self, text: &str) -> usize {
        let mut n = 0;
        for line in text.lines().skip(1) {
            // key may be quoted and contain commas-free spaces; split from the right for the 4 numbers.
            let parts: Vec<&str> = line.rsplitn(5, ',').collect(); // [best_db, places, lon, lat, key]
            if parts.len() != 5 {
                continue;
            }
            let (Ok(best_db), Ok(lat), Ok(lon)) = (parts[0].trim().parse::<f64>(), parts[3].trim().parse::<f64>(), parts[2].trim().parse::<f64>()) else {
                continue;
            };
            let key = parts[4].trim().trim_matches('"');
            if key.is_empty() || !lat.is_finite() || !lon.is_finite() {
                continue;
            }
            self.observe(key, lat, lon, best_db, 0.0);
            n += 1;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_leans_toward_the_strong_place() {
        let mut t = Towers::default();
        // Heard weakly far west, strongly in the east: the tower is estimated near the east.
        t.observe("LTE B20 PCI77", 50.0, 8.0, -110.0, 0.0);
        t.observe("LTE B20 PCI77", 50.0, 9.0, -70.0, 1.0);
        let est = &t.towers()[0];
        assert_eq!(est.places, 2);
        assert!((est.best_db - -70.0).abs() < 1e-9);
        assert!(est.lon > 8.9, "pulled east toward the strong place: {}", est.lon);
    }

    #[test]
    fn csv_round_trips() {
        let mut t = Towers::default();
        t.observe("LTE B20 PCI77", 50.0, 8.0, -80.0, 0.0);
        t.observe("NR n78 PCI333", 51.5, 9.25, -95.5, 0.0);
        let csv = t.to_csv();
        let mut back = Towers::default();
        assert_eq!(back.import_csv(&csv), 2);
        let (a, b) = (&t.towers(), &back.towers());
        assert_eq!(a.len(), b.len());
        // The imported estimate matches the exported one to the CSV's precision.
        for (x, y) in a.iter().zip(b) {
            assert_eq!(x.key, y.key);
            assert!((x.lat - y.lat).abs() < 1e-5 && (x.lon - y.lon).abs() < 1e-5);
        }
    }
}
