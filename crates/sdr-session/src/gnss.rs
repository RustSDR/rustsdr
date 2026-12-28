//! GNSS interference from ADS-B (item: GNSS interference map). An aircraft flying through a jammed
//! or spoofed area reports a degraded position: a low navigation integrity category (NIC), because
//! its own satellite receiver cannot get a trustworthy fix. One aircraft with a low NIC means
//! little — an old transponder, a moment in a turn — but several at once in the same area is the
//! sign of interference. Each run of such readings in one area is an episode, with a start and an
//! end, to show on the map.
//!
//! Limits: this catches a position that is still sent but degraded (spoofing, partial jamming).
//! Full jamming, where the aircraft sends no position at all, shows only as aircraft going quiet,
//! which this does not measure. NACp (accuracy) is not read yet, only NIC (integrity).

use std::collections::BTreeMap;

/// ~50 km cell (0.5°); interference covers a wide area. shortcut: fixed in degrees, so a cell is
/// narrower east–west near the poles; make it span-based if that ever matters.
const CELL_DEG: f64 = 0.5;
/// A flagged reading counts as current for this long.
const WINDOW_S: f64 = 600.0;
/// Keep at most this many ended episodes.
const MAX_PAST: usize = 200;
/// Keep at most this many live cells (drops the whole map if a bad feed floods it).
const MAX_CELLS: usize = 20_000;

/// One aircraft's position-quality reading. A low integrity (NIC) or a low accuracy (NACp) both
/// mean a degraded GNSS fix.
pub struct Report {
    pub icao: String,
    pub lat: f64,
    pub lon: f64,
    pub nic: u8,
    pub nacp: Option<u8>,
    pub now: f64,
}

/// An area where several senders reported a bad position at once.
#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub lat: f64,
    pub lon: f64,
    pub start: f64,
    pub last: f64,
    /// Most senders flagged at once while it was open.
    pub peak: usize,
}

#[derive(Default)]
struct Cell {
    /// Sender id → when it was last flagged here, within the window.
    flagged: BTreeMap<String, f64>,
    open: Option<Episode>,
}

fn key(lat: f64, lon: f64) -> (i32, i32) {
    ((lat / CELL_DEG).floor() as i32, (lon / CELL_DEG).floor() as i32)
}

fn centre(k: (i32, i32)) -> (f64, f64) {
    ((k.0 as f64 + 0.5) * CELL_DEG, (k.1 as f64 + 0.5) * CELL_DEG)
}

/// Senders reporting a bad position, grouped into ~50 km areas: an area with at least `min` distinct
/// senders flagged at once is an episode, with a start and an end. Shared by the ADS-B and AIS
/// detectors, which differ only in what counts as "bad".
pub struct Areas {
    min: usize,
    cells: BTreeMap<(i32, i32), Cell>,
    past: Vec<Episode>,
}

impl Areas {
    pub fn new(min: usize) -> Self {
        Self { min, cells: BTreeMap::new(), past: Vec::new() }
    }

    /// Record that sender `id` reported a bad position at (`lat`, `lon`) at `now`.
    pub fn flag(&mut self, id: &str, lat: f64, lon: f64, now: f64) {
        if self.cells.len() >= MAX_CELLS {
            self.cells.clear();
        }
        let k = key(lat, lon);
        let cell = self.cells.entry(k).or_default();
        cell.flagged.insert(id.to_string(), now);
        cell.flagged.retain(|_, t| now - *t <= WINDOW_S);
        let n = cell.flagged.len();
        if n >= self.min {
            let (lat, lon) = centre(k);
            let ep = cell.open.get_or_insert(Episode { lat, lon, start: now, last: now, peak: 0 });
            ep.last = now;
            ep.peak = ep.peak.max(n);
        }
    }

    /// Close episodes in cells that have gone quiet or dropped below the threshold, and forget stale
    /// readings. Call it now and then with the current time.
    pub fn tick(&mut self, now: f64) {
        let (min, mut ended) = (self.min, Vec::new());
        self.cells.retain(|_, cell| {
            cell.flagged.retain(|_, t| now - *t <= WINDOW_S);
            if cell.flagged.len() < min
                && let Some(ep) = cell.open.take()
            {
                ended.push(ep);
            }
            !cell.flagged.is_empty() || cell.open.is_some()
        });
        self.past.append(&mut ended);
        if self.past.len() > MAX_PAST {
            let cut = self.past.len() - MAX_PAST;
            self.past.drain(..cut);
        }
    }

    /// Episodes happening now.
    pub fn active(&self) -> Vec<Episode> {
        self.cells.values().filter_map(|c| c.open.clone()).collect()
    }

    /// Episodes that have ended, oldest first.
    pub fn past(&self) -> &[Episode] {
        &self.past
    }
}

/// GNSS interference from ADS-B: an area where several aircraft report a degraded position at once.
pub struct Interference {
    /// NIC at or below this is a degraded position (from Settings).
    bad_nic: u8,
    areas: Areas,
}

impl Default for Interference {
    fn default() -> Self {
        Self { bad_nic: 4, areas: Areas::new(3) }
    }
}

impl Interference {
    /// Set the NIC threshold for a degraded position (Settings).
    pub fn set_threshold(&mut self, bad_nic: u8) {
        self.bad_nic = bad_nic;
    }

    /// Feed one aircraft position-quality reading. Only degraded ones matter — a low integrity (NIC)
    /// or a low accuracy (NACp).
    pub fn observe(&mut self, r: &Report) {
        if r.nic <= self.bad_nic || r.nacp.is_some_and(|n| n <= self.bad_nic) {
            self.areas.flag(&r.icao, r.lat, r.lon, r.now);
        }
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

    fn r(icao: &str, lat: f64, lon: f64, nic: u8, now: f64) -> Report {
        Report { icao: icao.into(), lat, lon, nic, nacp: None, now }
    }

    #[test]
    fn several_degraded_aircraft_in_one_area_are_an_episode() {
        let mut gi = Interference::default();
        // Two degraded aircraft is not enough.
        gi.observe(&r("A", 50.1, 8.1, 0, 0.0));
        gi.observe(&r("B", 50.2, 8.2, 1, 1.0));
        assert!(gi.active().is_empty());
        // A good-NIC aircraft in the same cell is ignored.
        gi.observe(&r("G", 50.15, 8.15, 9, 2.0));
        assert!(gi.active().is_empty());
        // The third opens an episode; a fourth raises the peak.
        gi.observe(&r("C", 50.3, 8.3, 2, 3.0));
        gi.observe(&r("D", 50.4, 8.4, 0, 4.0));
        let active = gi.active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].peak, 4);
        assert_eq!((active[0].lat, active[0].lon), centre(key(50.1, 8.1)));
        // After the window with no more readings, it closes to history.
        gi.tick(4.0 + WINDOW_S + 1.0);
        assert!(gi.active().is_empty());
        assert_eq!(gi.past().len(), 1);
        assert_eq!(gi.past()[0].peak, 4);
    }

    #[test]
    fn a_low_nacp_also_counts_as_degraded() {
        let mut gi = Interference::default();
        // Good integrity but poor accuracy (NACp) still flags.
        for (i, icao) in ["A", "B", "C"].iter().enumerate() {
            gi.observe(&Report { icao: (*icao).into(), lat: 50.1, lon: 8.1, nic: 9, nacp: Some(1), now: i as f64 });
        }
        assert_eq!(gi.active().len(), 1);
    }

    #[test]
    fn a_far_apart_cell_is_separate() {
        let mut gi = Interference::default();
        for (i, icao) in ["A", "B", "C"].iter().enumerate() {
            gi.observe(&r(icao, 50.1, 8.1, 0, i as f64));
        }
        // A degraded aircraft two cells away does not join the episode.
        gi.observe(&r("Z", 51.5, 9.9, 0, 3.0));
        assert_eq!(gi.active().len(), 1);
    }
}
