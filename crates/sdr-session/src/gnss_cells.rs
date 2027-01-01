//! GNSS interference cells (item: GNSS interference map, the cells). Aircraft, ships and stations
//! are counted per Map coverage cell (the coverage heat map's 0.05° grid) per hour and per day, with
//! how many of them the detectors ([`crate::gnss`], [`crate::ais_spoof`], [`crate::gnss_health`])
//! found degraded, and a level from that share. Closed periods go to a file ring ([`disk`]) that
//! keeps a set number of days, so a node can run for months.

use std::collections::BTreeMap;

/// The Map's coverage heat-map cell, degrees (~5 km).
pub const CELL_DEG: f64 = 0.05;
pub const HOUR: i64 = 3_600;
pub const DAY: i64 = 86_400;
const PERIODS: [i64; 2] = [HOUR, DAY];
/// Most sender-in-cell entries held for the open periods together. shortcut: past it, new senders
/// go uncounted until the period closes; raise it if real traffic ever reaches it.
const MAX_OPEN: usize = 200_000;

/// What sent the position: an aircraft (ADS-B), a ship (AIS) or a receiving station's own GNSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Aircraft = 0,
    Ship = 1,
    Station = 2,
}

/// How bad a cell is: no degraded sender, some, or much (at least two and half of all senders).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    None,
    Some,
    Much,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Some => "some",
            Level::Much => "much",
        }
    }
}

/// One cell in one hour or day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    /// Period start, Unix seconds, and its length ([`HOUR`] or [`DAY`]).
    pub start: i64,
    pub period: i64,
    /// Cell index: the south-west corner is (lat, lon) × [`CELL_DEG`].
    pub lat: i32,
    pub lon: i32,
    /// Distinct senders seen, and how many of them were degraded at least once, by [`Kind`].
    pub seen: [u32; 3],
    pub bad: [u32; 3],
}

impl Cell {
    /// Degraded senders over all senders, 0..1.
    pub fn share(&self) -> f64 {
        self.bad.iter().sum::<u32>() as f64 / self.seen.iter().sum::<u32>().max(1) as f64
    }

    pub fn level(&self) -> Level {
        let bad: u32 = self.bad.iter().sum();
        if bad == 0 {
            Level::None
        } else if bad >= 2 && self.share() >= 0.5 {
            Level::Much
        } else {
            Level::Some
        }
    }

    /// South-west and north-east corners, (lat, lon) degrees.
    pub fn corners(&self) -> ((f64, f64), (f64, f64)) {
        let sw = (self.lat as f64 * CELL_DEG, self.lon as f64 * CELL_DEG);
        (sw, (sw.0 + CELL_DEG, sw.1 + CELL_DEG))
    }

    /// Whether the period overlaps [`from`, `to`) (Unix seconds).
    pub fn overlaps(&self, from: i64, to: i64) -> bool {
        self.start < to && self.start + self.period > from
    }

    /// Whether the cell's centre lies in a west, south, east, north box (degrees).
    pub fn within(&self, [w, s, e, n]: [f64; 4]) -> bool {
        let ((la0, lo0), (la1, lo1)) = self.corners();
        let (lat, lon) = ((la0 + la1) / 2.0, (lo0 + lo1) / 2.0);
        (s..=n).contains(&lat) && (w..=e).contains(&lon)
    }
}

fn key(lat: f64, lon: f64) -> (i32, i32) {
    ((lat / CELL_DEG).floor() as i32, (lon / CELL_DEG).floor() as i32)
}

/// One open period: per cell, each sender and whether it was degraded.
struct Open {
    start: i64,
    cells: BTreeMap<(i32, i32), BTreeMap<(Kind, String), bool>>,
}

impl Open {
    fn tally(&self, period: i64) -> Vec<Cell> {
        self.cells
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(&(lat, lon), senders)| {
                let mut c = Cell { start: self.start, period, lat, lon, ..Default::default() };
                for (&(kind, _), &bad) in senders {
                    c.seen[kind as usize] += 1;
                    c.bad[kind as usize] += bad as u32;
                }
                c
            })
            .collect()
    }

    fn entries(&self) -> usize {
        self.cells.values().map(BTreeMap::len).sum()
    }
}

/// Most closed cells held until [`Cells::take_closed`] (a caller that never stores them, such as the
/// browser build, loses the oldest).
const MAX_CLOSED: usize = 100_000;

/// The open hour and day, counting senders per cell.
#[derive(Default)]
pub struct Cells {
    open: [Option<Open>; 2],
    entries: usize,
    closed: Vec<Cell>,
}

impl Cells {
    /// Count sender `id` of `kind` at (`lat`, `lon`) at Unix time `now`, degraded or not.
    pub fn observe(&mut self, kind: Kind, id: &str, lat: f64, lon: f64, bad: bool, now: f64) {
        self.close(now);
        if !(lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)) {
            return;
        }
        let k = key(lat, lon);
        let t = now.floor() as i64;
        let Self { open, entries, .. } = self;
        for (slot, p) in open.iter_mut().zip(PERIODS) {
            let o = slot.get_or_insert_with(|| Open { start: t.div_euclid(p) * p, cells: BTreeMap::new() });
            let senders = o.cells.entry(k).or_default();
            match senders.get_mut(&(kind, id.to_string())) {
                Some(b) => *b |= bad,
                None if *entries < MAX_OPEN => {
                    senders.insert((kind, id.to_string()), bad);
                    *entries += 1;
                }
                None => {}
            }
        }
    }

    fn close(&mut self, now: f64) {
        for (slot, p) in self.open.iter_mut().zip(PERIODS) {
            if slot.as_ref().is_some_and(|o| (o.start + p) as f64 <= now)
                && let Some(o) = slot.take()
            {
                self.entries -= o.entries();
                self.closed.extend(o.tally(p));
            }
        }
        if self.closed.len() > MAX_CLOSED {
            self.closed.drain(..self.closed.len() - MAX_CLOSED);
        }
    }

    /// Close the periods that ended by Unix time `now` and hand over every closed cell not yet taken
    /// (for the file ring).
    pub fn take_closed(&mut self, now: f64) -> Vec<Cell> {
        self.close(now);
        std::mem::take(&mut self.closed)
    }

    /// The open hour's and day's cells so far.
    pub fn current(&self) -> Vec<Cell> {
        self.open.iter().zip(PERIODS).filter_map(|(o, p)| o.as_ref().map(|o| o.tally(p))).flatten().collect()
    }
}

/// The file ring: one file of fixed-size rows per UTC day, the oldest deleted past the days kept.
pub mod disk {
    use super::{Cell, DAY, HOUR};
    use std::io::Write;
    use std::path::{Path, PathBuf};

    /// Start (u32 Unix s), period (u8: 0 hour, 1 day), cell lat and lon (i16), seen and bad by kind
    /// (3 × u16 each, saturating), little-endian.
    const ROW: usize = 21;

    fn encode(c: &Cell) -> [u8; ROW] {
        let mut b = [0u8; ROW];
        b[0..4].copy_from_slice(&(c.start as u32).to_le_bytes());
        b[4] = (c.period == DAY) as u8;
        b[5..7].copy_from_slice(&(c.lat as i16).to_le_bytes());
        b[7..9].copy_from_slice(&(c.lon as i16).to_le_bytes());
        for (i, n) in c.seen.iter().chain(&c.bad).enumerate() {
            b[9 + 2 * i..11 + 2 * i].copy_from_slice(&((*n).min(u16::MAX as u32) as u16).to_le_bytes());
        }
        b
    }

    fn decode(b: &[u8; ROW]) -> Cell {
        let u = |i: usize| u16::from_le_bytes([b[9 + 2 * i], b[10 + 2 * i]]) as u32;
        Cell {
            start: u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64,
            period: if b[4] == 1 { DAY } else { HOUR },
            lat: i16::from_le_bytes([b[5], b[6]]) as i32,
            lon: i16::from_le_bytes([b[7], b[8]]) as i32,
            seen: [u(0), u(1), u(2)],
            bad: [u(3), u(4), u(5)],
        }
    }

    /// The day files in `dir`: (day number, path), oldest first.
    fn files(dir: &Path) -> Vec<(i64, PathBuf)> {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.strip_prefix('c')?.strip_suffix(".bin")?.parse().ok()?, e.path())))
            .collect();
        v.sort();
        v
    }

    /// Append closed cells to their day's file in `dir`.
    pub fn append(dir: &Path, cells: &[Cell]) -> std::io::Result<()> {
        if cells.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(dir)?;
        let mut cells = cells.to_vec();
        cells.sort_by_key(|c| c.start);
        for chunk in cells.chunk_by(|a, b| a.start.div_euclid(DAY) == b.start.div_euclid(DAY)) {
            let path = dir.join(format!("c{}.bin", chunk[0].start.div_euclid(DAY)));
            let bytes: Vec<u8> = chunk.iter().flat_map(encode).collect();
            std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(&bytes)?;
        }
        Ok(())
    }

    /// Delete day files older than `keep_days` days before Unix time `now`.
    pub fn prune(dir: &Path, now: f64, keep_days: u32) -> std::io::Result<()> {
        let today = (now.floor() as i64).div_euclid(DAY);
        for (day, path) in files(dir) {
            if day + keep_days as i64 <= today {
                std::fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    /// Cells kept in `dir` whose period overlaps [`from`, `to`) (Unix seconds).
    pub fn load(dir: &Path, from: i64, to: i64) -> Vec<Cell> {
        files(dir)
            .into_iter()
            .filter(|(day, _)| day * DAY < to && (day + 1) * DAY > from)
            .flat_map(|(_, p)| std::fs::read(p).unwrap_or_default().as_chunks::<ROW>().0.iter().map(decode).collect::<Vec<_>>())
            .filter(|c| c.overlaps(from, to))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: f64 = 1_700_000_000.0 - 1_700_000_000.0 % 86_400.0;

    #[test]
    fn senders_are_counted_once_per_cell_and_degraded_once_is_degraded() {
        let mut c = Cells::default();
        // One aircraft seen three times, degraded once; a second aircraft fine; a ship degraded.
        c.observe(Kind::Aircraft, "A", 50.01, 8.01, false, T0);
        c.observe(Kind::Aircraft, "A", 50.02, 8.02, true, T0 + 10.0);
        c.observe(Kind::Aircraft, "A", 50.03, 8.03, false, T0 + 20.0);
        c.observe(Kind::Aircraft, "B", 50.04, 8.04, false, T0 + 30.0);
        c.observe(Kind::Ship, "1", 50.01, 8.04, true, T0 + 40.0);
        let hour: Vec<Cell> = c.current().into_iter().filter(|x| x.period == HOUR).collect();
        assert_eq!(hour.len(), 1);
        assert_eq!(hour[0].seen, [2, 1, 0]);
        assert_eq!(hour[0].bad, [1, 1, 0]);
        assert_eq!(hour[0].level(), Level::Much);
        // A different cell is separate.
        c.observe(Kind::Station, "me", 51.0, 9.0, false, T0 + 50.0);
        assert_eq!(c.current().iter().filter(|x| x.period == HOUR).count(), 2);
    }

    #[test]
    fn levels_follow_the_share() {
        let cell = |seen: u32, bad: u32| Cell { seen: [seen, 0, 0], bad: [bad, 0, 0], ..Default::default() };
        assert_eq!(cell(5, 0).level(), Level::None);
        // One old transponder among many is "some"; so is a lone degraded sender.
        assert_eq!(cell(10, 1).level(), Level::Some);
        assert_eq!(cell(1, 1).level(), Level::Some);
        assert_eq!(cell(4, 2).level(), Level::Much);
        assert_eq!(cell(10, 4).level(), Level::Some);
    }

    #[test]
    fn the_hour_closes_when_the_next_begins_and_the_day_stays_open() {
        let mut c = Cells::default();
        c.observe(Kind::Aircraft, "A", 50.0, 8.0, true, T0 + 100.0);
        assert!(c.take_closed(T0 + 200.0).is_empty());
        c.observe(Kind::Aircraft, "B", 50.0, 8.0, false, T0 + 3_700.0);
        let closed = c.take_closed(T0 + 3_700.0);
        assert_eq!(closed.len(), 1);
        assert_eq!((closed[0].start, closed[0].period, closed[0].seen[0]), (T0 as i64, HOUR, 1));
        // The day holds both.
        let day: Vec<Cell> = c.current().into_iter().filter(|x| x.period == DAY).collect();
        assert_eq!(day[0].seen[0], 2);
        let closed = c.take_closed(T0 + 86_400.0);
        assert_eq!(closed.len(), 2);
        assert!(c.current().is_empty());
        assert_eq!(c.entries, 0);
    }

    #[test]
    fn the_file_ring_keeps_the_days_asked_for() {
        let dir = std::env::temp_dir().join(format!("rustsdr-gnss-cells-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = T0 as i64;
        let a = Cell { start: t, period: HOUR, lat: 1000, lon: -160, seen: [3, 2, 1], bad: [1, 0, 1] };
        let b = Cell { start: t + 5 * DAY, period: DAY, lat: -5, lon: 7, seen: [70_000, 0, 0], bad: [0, 0, 0] };
        disk::append(&dir, &[b, a]).unwrap();
        let all = disk::load(&dir, 0, i64::MAX);
        assert_eq!(all.len(), 2);
        assert!(all.contains(&a));
        // Counts past u16 saturate.
        assert_eq!(all.iter().find(|c| c.period == DAY).unwrap().seen[0], u16::MAX as u32);
        assert_eq!(disk::load(&dir, t + HOUR, t + 2 * HOUR), vec![]);
        // Three days kept on day 5: day 0's file goes.
        disk::prune(&dir, (t + 5 * DAY) as f64, 3).unwrap();
        assert_eq!(disk::load(&dir, 0, i64::MAX).len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_box_and_a_time_range_select_cells() {
        let c = Cell { start: 3_600, period: HOUR, lat: 1000, lon: 160, ..Default::default() };
        assert!(c.within([7.0, 49.0, 9.0, 51.0]));
        assert!(!c.within([9.0, 49.0, 10.0, 51.0]));
        assert!(c.overlaps(0, 3_601));
        assert!(!c.overlaps(7_200, 9_000));
    }
}
