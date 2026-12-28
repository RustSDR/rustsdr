//! AIS spoofing (item: GNSS interference map, the AIS part). A ship whose GNSS is spoofed or jammed
//! sends a position that cannot be real: between two reports it moves far faster than any ship can.
//! When several ships in one area do this at once it is an episode, shown on the map like the ADS-B
//! one (the Areas machinery is shared with `gnss`).
//!
//! Limits: this catches the impossible jump. Ships piling onto one exact spot, circling, or sitting
//! on land (other spoofing shapes) are not read yet, and neither is a lone glitching receiver — an
//! area needs two ships jumping at once.

use crate::gnss::{Areas, Episode};
use std::collections::BTreeMap;

/// Faster than this (knots) between two reports is not a real ship — the fastest ferries make ~45.
const MAX_KN: f64 = 80.0;
/// Ignore moves shorter than this (nautical miles): a ship at anchor wanders, and that is not a jump.
const MIN_JUMP_NM: f64 = 1.0;
/// This many distinct ships jumping at once in one area opens an episode (one is a decode glitch).
const MIN_SHIPS: usize = 2;
/// Keep at most this many ships' last positions.
const MAX_SHIPS: usize = 50_000;

/// One ship position report.
pub struct Report {
    pub mmsi: u32,
    pub lat: f64,
    pub lon: f64,
    pub now: f64,
}

pub struct Spoof {
    /// MMSI → (lat, lon, time) of its last report.
    last: BTreeMap<u32, (f64, f64, f64)>,
    areas: Areas,
}

impl Default for Spoof {
    fn default() -> Self {
        Self { last: BTreeMap::new(), areas: Areas::new(MIN_SHIPS) }
    }
}

/// Great-circle distance in nautical miles.
fn nm_between(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (r1, r2) = (lat1.to_radians(), lat2.to_radians());
    let (dlat, dlon) = ((lat2 - lat1).to_radians(), (lon2 - lon1).to_radians());
    let a = (dlat / 2.0).sin().powi(2) + r1.cos() * r2.cos() * (dlon / 2.0).sin().powi(2);
    // Earth radius 3440.065 nm.
    2.0 * 3440.065 * a.sqrt().asin()
}

impl Spoof {
    /// Feed one ship position report; flag the ship if it jumped impossibly far since its last one.
    pub fn observe(&mut self, r: &Report) {
        if let Some(&(plat, plon, pt)) = self.last.get(&r.mmsi) {
            let dt = r.now - pt;
            let nm = nm_between(plat, plon, r.lat, r.lon);
            if dt > 0.0 && nm > MIN_JUMP_NM && nm / (dt / 3600.0) > MAX_KN {
                self.areas.flag(&r.mmsi.to_string(), r.lat, r.lon, r.now);
            }
        }
        if self.last.len() >= MAX_SHIPS {
            self.last.clear();
        }
        self.last.insert(r.mmsi, (r.lat, r.lon, r.now));
    }

    pub fn tick(&mut self, now: f64) {
        self.areas.tick(now);
    }

    pub fn active(&self) -> Vec<Episode> {
        self.areas.active()
    }

    pub fn past(&self) -> &[Episode] {
        self.areas.past()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(mmsi: u32, lat: f64, lon: f64, now: f64) -> Report {
        Report { mmsi, lat, lon, now }
    }

    #[test]
    fn ships_teleporting_together_are_an_episode() {
        let mut s = Spoof::default();
        // Each ship's first report sets a baseline — no jump yet.
        s.observe(&r(1, 50.0, 8.0, 0.0));
        s.observe(&r(2, 50.0, 8.1, 0.0));
        assert!(s.active().is_empty());
        // One ship teleports ~70 nm in 10 s (thousands of knots): flagged, but one is not enough.
        s.observe(&r(1, 51.0, 9.0, 10.0));
        assert!(s.active().is_empty());
        // A second ship teleports into the same area: an episode opens.
        s.observe(&r(2, 51.1, 9.1, 12.0));
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.active()[0].peak, 2);
        // After the window it closes to history.
        s.tick(12.0 + 601.0);
        assert!(s.active().is_empty());
        assert_eq!(s.past().len(), 1);
    }

    #[test]
    fn a_normal_ship_speed_is_not_a_jump() {
        let mut s = Spoof::default();
        s.observe(&r(1, 50.0, 8.0, 0.0));
        // ~0.12 nm in 20 s ≈ 22 knots: an ordinary ship, not a jump.
        s.observe(&r(1, 50.002, 8.0, 20.0));
        s.observe(&r(2, 50.0, 8.0, 0.0));
        s.observe(&r(2, 50.002, 8.0, 20.0));
        assert!(s.active().is_empty());
    }
}
