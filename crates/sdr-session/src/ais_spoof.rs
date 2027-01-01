//! AIS spoofing (item: GNSS interference map, the AIS part). A ship whose GNSS is spoofed or jammed
//! sends a position that cannot be real: between two reports it moves far faster than any ship can.
//! When several ships in one area do this at once it is an episode, shown on the map like the ADS-B
//! one (the Areas machinery is shared with `gnss`).
//!
//! Four shapes are read: the impossible jump, a pile-up — many ships reporting the exact same point
//! (a spoofer forcing every receiver onto one coordinate) — circling in place (a track that loops
//! without going anywhere), and sitting on land (from a coarse coastline the app downloads on
//! request, [`crate::landmask`]). All open an episode shown on the map the same way. Limits: a lone
//! glitching receiver is not read — an area needs two ships, a pile needs five; one ship circling
//! (common for fishing or waiting) or near the shore (where the coarse coastline rounds onto land)
//! only counts with others.

use crate::gnss::{Areas, Episode};
use crate::landmask::Land;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

/// Faster than this (knots) between two reports is not a real ship — the fastest ferries make ~45.
const MAX_KN: f64 = 80.0;
/// Ignore moves shorter than this (nautical miles): a ship at anchor wanders, and that is not a jump.
const MIN_JUMP_NM: f64 = 1.0;
/// This many distinct ships jumping at once in one area opens an episode (one is a decode glitch).
const MIN_SHIPS: usize = 2;
/// Keep at most this many ships' last positions.
const MAX_SHIPS: usize = 50_000;
/// A ~10 m grid cell, fine enough that distinct real vessels never share one — only spoofed ships
/// reporting the identical coordinate do.
const FINE_DEG: f64 = 0.0001;
/// This many distinct ships on one ~10 m cell is a pile-up, not a dock.
/// shortcut: a fixed cell size; a spoof that scatters the pile over tens of metres slips through.
const PILE_SHIPS: usize = 5;
/// Recent positions kept per ship, to see a circle.
const TRACK_LEN: usize = 16;
/// Keep a track point only when the ship has moved this far (nautical miles) from the last one, so a
/// short window of points spans enough of the circle to see the turn (not a dense same-spot cluster).
const STEP_NM: f64 = 0.05;
/// Total absolute heading change over the track for a loop (three quarters, to tell a loop from one
/// course change). shortcut: with the step above this catches circles up to ~0.13 nm radius; a wider
/// circle sweeps too slowly across the window.
const CIRCLE_TURN_DEG: f64 = 270.0;
/// Net displacement under this (nautical miles) means it stayed in place.
const CIRCLE_NET_NM: f64 = 1.0;
/// But the path must be at least this long, so jitter at anchor is not a circle.
const CIRCLE_PATH_NM: f64 = 0.5;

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
    /// Fine cell → the ships currently reporting that exact point, for the pile-up check.
    pile: BTreeMap<(i64, i64), BTreeSet<u32>>,
    /// MMSI → its recent positions, for the circling check.
    tracks: BTreeMap<u32, VecDeque<(f64, f64)>>,
    /// Coarse coastline for the land-stranding check; `None` until the app downloads it.
    land: Option<Arc<Land>>,
    areas: Areas,
}

impl Default for Spoof {
    fn default() -> Self {
        Self { last: BTreeMap::new(), pile: BTreeMap::new(), tracks: BTreeMap::new(), land: None, areas: Areas::new(MIN_SHIPS) }
    }
}

/// The ~10 m cell a position falls in.
fn fine_cell(lat: f64, lon: f64) -> (i64, i64) {
    ((lat / FINE_DEG).round() as i64, (lon / FINE_DEG).round() as i64)
}

/// Initial bearing from one point to another, degrees.
fn bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dl = (lon2 - lon1).to_radians();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    y.atan2(x).to_degrees()
}

/// Signed smallest difference between two bearings, in (−180, 180].
fn turn(a: f64, b: f64) -> f64 {
    (b - a + 540.0).rem_euclid(360.0) - 180.0
}

/// Whether a track loops in place: it turns through a full loop and a half but ends near where it
/// began, after travelling a real distance.
fn circling(track: &VecDeque<(f64, f64)>) -> bool {
    if track.len() < TRACK_LEN {
        return false;
    }
    let pts: Vec<_> = track.iter().collect();
    let legs: Vec<(f64, f64)> = pts.windows(2).map(|w| (bearing(w[0].0, w[0].1, w[1].0, w[1].1), nm_between(w[0].0, w[0].1, w[1].0, w[1].1))).collect();
    let path: f64 = legs.iter().map(|l| l.1).sum();
    let swept: f64 = legs.windows(2).map(|w| turn(w[0].0, w[1].0).abs()).sum();
    let (f, l) = (pts[0], pts[pts.len() - 1]);
    let net = nm_between(f.0, f.1, l.0, l.1);
    swept >= CIRCLE_TURN_DEG && net < CIRCLE_NET_NM && path > CIRCLE_PATH_NM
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
    /// Feed one ship position report; flag the ship if it jumped impossibly far since its last one,
    /// circles in place, piles up on one point or sits on land. Returns whether this report was flagged.
    pub fn observe(&mut self, r: &Report) -> bool {
        let mut bad = false;
        if let Some(&(plat, plon, pt)) = self.last.get(&r.mmsi) {
            let dt = r.now - pt;
            let nm = nm_between(plat, plon, r.lat, r.lon);
            if dt > 0.0 && nm > MIN_JUMP_NM && nm / (dt / 3600.0) > MAX_KN {
                self.areas.flag(&r.mmsi.to_string(), r.lat, r.lon, r.now);
                bad = true;
            }
            // The ship left its old fine cell.
            let old = fine_cell(plat, plon);
            if let Some(set) = self.pile.get_mut(&old) {
                set.remove(&r.mmsi);
                if set.is_empty() {
                    self.pile.remove(&old);
                }
            }
        }
        if self.last.len() >= MAX_SHIPS {
            self.last.clear();
            self.pile.clear();
            self.tracks.clear();
        }
        self.last.insert(r.mmsi, (r.lat, r.lon, r.now));
        // Circling: a track that loops without going anywhere. Keep points spaced by distance.
        let track = self.tracks.entry(r.mmsi).or_default();
        if track.back().is_none_or(|&(la, lo)| nm_between(la, lo, r.lat, r.lon) >= STEP_NM) {
            track.push_back((r.lat, r.lon));
            while track.len() > TRACK_LEN {
                track.pop_front();
            }
        }
        if circling(track) {
            self.areas.flag(&r.mmsi.to_string(), r.lat, r.lon, r.now);
            bad = true;
        }
        // Pile-up: too many distinct ships on one exact point.
        let set = self.pile.entry(fine_cell(r.lat, r.lon)).or_default();
        set.insert(r.mmsi);
        if set.len() >= PILE_SHIPS {
            let ids: Vec<u32> = set.iter().copied().collect();
            for m in ids {
                self.areas.flag(&m.to_string(), r.lat, r.lon, r.now);
            }
            bad = true;
        }
        // Land-stranding: a ship reporting a position on land. The two-ship threshold suppresses a
        // lone near-shore false positive from the coarse coastline.
        if self.land.as_ref().is_some_and(|l| l.on_land(r.lat, r.lon)) {
            self.areas.flag(&r.mmsi.to_string(), r.lat, r.lon, r.now);
            bad = true;
        }
        bad
    }

    /// Give the land-stranding check a coastline (or take it away with `None`).
    pub fn set_land(&mut self, land: Option<Arc<Land>>) {
        self.land = land;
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
    fn ships_piling_on_one_spot_are_an_episode() {
        let mut s = Spoof::default();
        // Five different ships all report the identical point: a pile-up.
        for m in 1..=5 {
            s.observe(&r(m, 50.0, 8.0, 0.0));
        }
        assert_eq!(s.active().len(), 1);
        assert!(s.active()[0].peak >= 5);
    }

    #[test]
    fn ships_spread_over_a_dock_are_not_a_pile() {
        let mut s = Spoof::default();
        // Five ships each ~30 m apart (different fine cells): a normal berth, not a pile.
        for m in 1..=5 {
            s.observe(&r(m, 50.0 + f64::from(m) * 0.0003, 8.0, 0.0));
        }
        assert!(s.active().is_empty());
    }

    #[test]
    fn a_looping_track_is_circling_and_a_straight_one_is_not() {
        // A full circle of radius 0.1 nm, 16 points.
        let rad = 0.1 / 60.0; // 0.1 nm in degrees of latitude
        let loop_: VecDeque<(f64, f64)> = (0..TRACK_LEN)
            .map(|k| {
                let a = k as f64 * std::f64::consts::TAU / TRACK_LEN as f64;
                (40.0 + rad * a.cos(), 10.0 + rad * a.sin())
            })
            .collect();
        assert!(circling(&loop_), "a full loop is circling");
        // A straight line of the same length is not.
        let line: VecDeque<(f64, f64)> = (0..TRACK_LEN).map(|k| (40.0 + k as f64 * 0.001, 10.0)).collect();
        assert!(!circling(&line));
    }

    #[test]
    fn ships_reporting_on_land_are_an_episode() {
        // A land square over 0..10° (lon/lat).
        let gj = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]}}]}"#;
        let mut s = Spoof::default();
        s.set_land(Some(std::sync::Arc::new(Land::from_geojson(gj).unwrap())));
        // One ship on land is not enough (a lone near-shore glitch).
        s.observe(&r(1, 5.0, 5.0, 0.0));
        assert!(s.active().is_empty());
        // A second ship on land in the same area opens an episode; a ship at sea does not.
        s.observe(&r(2, 5.1, 5.1, 1.0));
        s.observe(&r(3, 50.0, 50.0, 1.0));
        assert_eq!(s.active().len(), 1);
        assert!(s.active()[0].peak >= 2);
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
