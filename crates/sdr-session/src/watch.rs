//! Watch lists' history: per watched range, rollups at 1 s, 1 min and 1 h (busy share, peak and
//! mean level, transmissions), kept in memory with a bounded size, and an alert once a range has
//! stayed active long enough; the usual busy share for an hour of the week and a week grid; and
//! the rows on disk ([`disk`]). Frequencies and levels only.

use crate::sweep::Row;
use std::collections::VecDeque;

/// Rollup periods (seconds) and how many of each are kept: 1 s for 15 min, 1 min for a day, 1 h for 30 days.
pub const PERIODS: [(f64, usize); 3] = [(1.0, 900), (60.0, 1440), (3600.0, 720)];

/// What one range did in one period.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rollup {
    /// Period start, Unix seconds (a multiple of the period).
    pub start_s: f64,
    /// Sweeps that covered the range, and how many of them found it active.
    pub sweeps: u32,
    pub busy: u32,
    /// Strongest level seen, and the sum of each sweep's level (for the mean), dB.
    pub peak_db: f32,
    pub sum_db: f32,
    /// Transmissions that started in this period.
    pub transmissions: u32,
}

pub const CSV_HEADER: &str = "item,period_s,start_unix,sweeps,busy_sweeps,busy_pct,peak_db,mean_db,transmissions";

impl Rollup {
    pub fn busy_share(&self) -> f32 {
        self.busy as f32 / self.sweeps.max(1) as f32
    }
    pub fn mean_db(&self) -> f32 {
        self.sum_db / self.sweeps.max(1) as f32
    }
    fn merge(&mut self, o: &Rollup) {
        self.sweeps += o.sweeps;
        self.busy += o.busy;
        self.peak_db = self.peak_db.max(o.peak_db);
        self.sum_db += o.sum_db;
        self.transmissions += o.transmissions;
    }

    /// One [`CSV_HEADER`] line; commas and quotes in `item` become spaces.
    pub fn csv(&self, item: &str, period_s: f64) -> String {
        format!(
            "{},{period_s},{},{},{},{:.1},{:.1},{:.1},{}",
            item.replace([',', '"', '\n', '\r'], " "),
            self.start_s,
            self.sweeps,
            self.busy,
            100.0 * self.busy_share(),
            self.peak_db,
            self.mean_db(),
            self.transmissions
        )
    }

    /// Reads a [`Rollup::csv`] line back: (item, period, rollup).
    pub fn parse_csv(line: &str) -> Option<(String, f64, Rollup)> {
        let f: Vec<&str> = line.trim().split(',').collect();
        let [item, period, start, sweeps, busy, _, peak, mean, tx] = f[..] else {
            return None;
        };
        let sweeps: u32 = sweeps.parse().ok()?;
        let r = Rollup {
            start_s: start.parse().ok()?,
            sweeps,
            busy: busy.parse().ok()?,
            peak_db: peak.parse().ok()?,
            sum_db: mean.parse::<f32>().ok()? * sweeps as f32,
            transmissions: tx.parse().ok()?,
        };
        Some((item.to_string(), period.parse().ok()?, r))
    }
}

/// Each range's level (strongest bin, dB) in one sweep, and whether it was active: a bin more than
/// `threshold_db` above its hop's noise floor. `None` where the sweep does not reach the range. A
/// range narrower than a bin (one channel, `lo == hi`) takes the bin it falls in.
pub fn measure(rows: &[Row], ranges: &[(f64, f64)], threshold_db: f32) -> Vec<Option<(f32, bool)>> {
    measure_floored(rows, &crate::activity::floors(rows), ranges, threshold_db)
}

/// [`measure`] with each hop's floor given ([`crate::activity::floors`]).
pub fn measure_floored(rows: &[Row], floors: &[f32], ranges: &[(f64, f64)], threshold_db: f32) -> Vec<Option<(f32, bool)>> {
    let mut out = vec![None; ranges.len()];
    for (r, floor) in rows.iter().zip(floors) {
        let limit = floor + threshold_db;
        // Bin k spans start + (k ± 0.5) step.
        let bin = |hz: f64| ((hz - r.start_hz) / r.step_hz + 0.5).floor();
        for (o, &(lo, hi)) in out.iter_mut().zip(ranges) {
            let (a, b) = (bin(lo).max(0.0) as usize, (bin(hi) + 1.0).clamp(0.0, r.values.len() as f64) as usize);
            for &v in r.values.get(a..b).unwrap_or(&[]) {
                let (level, active) = o.get_or_insert((v, false));
                *level = level.max(v);
                *active |= v > limit;
            }
        }
    }
    out
}

/// One range's rollups at each of [`PERIODS`], oldest first.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub levels: [VecDeque<Rollup>; 3],
    on_since: Option<f64>,
    /// Last time the range was active.
    last_on: f64,
    alerted: bool,
}

/// A transmission ends once its range has been quiet for longer than this (the Tracker's gap), so
/// a signal that flickers between sweeps counts once.
pub const GAP_S: f64 = 3.0;

impl History {
    /// Adds one sweep's measurement taken at `t_s`; returns, per period, the rollup this closed.
    pub fn add(&mut self, t_s: f64, level_db: f32, active: bool) -> [Option<Rollup>; 3] {
        if active {
            self.last_on = t_s;
        }
        let started = active && self.on_since.is_none();
        if !active && t_s - self.last_on > GAP_S {
            (self.on_since, self.alerted) = (None, false);
        } else if started {
            self.on_since = Some(t_s);
        }
        let r = Rollup { start_s: t_s, sweeps: 1, busy: active as u32, peak_db: level_db, sum_db: level_db, transmissions: started as u32 };
        [0, 1, 2].map(|i| self.fold(i, r))
    }

    /// Merges `r` into period `level` (its start is aligned to the period); returns the rollup it closed.
    pub fn fold(&mut self, level: usize, mut r: Rollup) -> Option<Rollup> {
        let (period, keep) = PERIODS[level];
        r.start_s = (r.start_s / period).floor() * period;
        let q = &mut self.levels[level];
        match q.back_mut() {
            Some(b) if b.start_s == r.start_s => {
                b.merge(&r);
                None
            }
            _ => {
                let closed = q.back().copied();
                q.push_back(r);
                if q.len() > keep {
                    q.pop_front();
                }
                closed
            }
        }
    }

    /// True once per active stretch, when the range has been active for at least `min_s` by `t_s`.
    pub fn alert(&mut self, t_s: f64, min_s: f64) -> bool {
        let due = !self.alerted && self.on_since.is_some_and(|s| t_s - s >= min_s);
        self.alerted |= due;
        due
    }
}

/// 1 s peaks averaged by [`smoothed`]: the mean of this many.
pub const SMOOTH: usize = 5;

/// The smoothed peak level per second: each 1 s rollup's peak averaged with up to [`SMOOTH`] - 1
/// before it, as (period start, dB), oldest first.
pub fn smoothed(h: &History) -> Vec<(f64, f32)> {
    let q: Vec<&Rollup> = h.levels[0].iter().collect();
    (0..q.len())
        .map(|i| {
            let w = &q[i.saturating_sub(SMOOTH - 1)..=i];
            (q[i].start_s, w.iter().map(|r| r.peak_db).sum::<f32>() / w.len() as f32)
        })
        .collect()
}

/// Smoothed peak now minus `secs` ago (or the oldest kept): > 0 is stronger.
pub fn change_db(h: &History, secs: f64) -> Option<f32> {
    let s = smoothed(h);
    let &(t, now) = s.last()?;
    let &(_, then) = s.iter().find(|p| p.0 >= t - secs)?;
    Some(now - then)
}

/// Alert rule: the smoothed 1 s peak level rose by at least `db` within the last `over_s` seconds
/// and the range is active now (above its floor). Something getting closer, e.g. a TETRA radio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rising {
    pub db: f32,
    pub over_s: f64,
    armed: bool,
}

impl Rising {
    pub fn new(db: f32, over_s: f64) -> Self {
        Self { db, over_s, armed: true }
    }

    /// The rise in dB, once per rise: it re-arms when the rise falls below half of `db`.
    pub fn check(&mut self, h: &History) -> Option<f32> {
        let s = smoothed(h);
        let &(t, now) = s.last()?;
        let low = s.iter().filter(|p| p.0 >= t - self.over_s).map(|p| p.1).fold(f32::INFINITY, f32::min);
        let rise = now - low;
        if rise < self.db / 2.0 {
            self.armed = true;
        }
        let active = h.levels[0].back().is_some_and(|r| r.busy > 0);
        let fire = self.armed && active && rise >= self.db;
        self.armed &= !fire;
        fire.then_some(rise)
    }
}

const HOUR: f64 = 3600.0;
const WEEK: f64 = 7.0 * 86_400.0;

/// The usual busy share for the hour holding `t_s`: the mean of the same hour of the week in the
/// earlier weeks kept (1 h rollups). `None` before a week of history.
pub fn usual(h: &History, t_s: f64) -> Option<f32> {
    let hour = (t_s / HOUR).floor() * HOUR;
    let v: Vec<f32> = h.levels[2].iter().filter(|r| r.start_s < hour && (hour - r.start_s) % WEEK == 0.0).map(Rollup::busy_share).collect();
    (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
}

/// Busier than usual: from 5 minutes into the hour, this hour's busy share so far is at least
/// twice the [`usual`] and 10 points above it. (now, usual).
pub fn busier(h: &History, t_s: f64) -> Option<(f32, f32)> {
    let hour = (t_s / HOUR).floor() * HOUR;
    let now = h.levels[2].back().filter(|r| r.start_s == hour && t_s - hour >= 300.0)?.busy_share();
    let usual = usual(h, t_s)?;
    (now >= 2.0 * usual && now - usual >= 0.1).then_some((now, usual))
}

/// Mean busy share per weekday (Monday first) and hour of the day, from the 1 h rollups, in a
/// time zone `tz_s(t)` seconds east of UTC at Unix time `t` (so daylight saving moves with each
/// rollup). `None` where nothing was kept.
pub fn week_grid(h: &History, tz_s: impl Fn(f64) -> f64) -> [[Option<f32>; 24]; 7] {
    let mut sum = [[(0.0f32, 0u32); 24]; 7];
    for r in &h.levels[2] {
        let t = r.start_s + tz_s(r.start_s);
        // 1970-01-01 was a Thursday.
        let day = ((t / 86_400.0).floor() as i64 + 3).rem_euclid(7) as usize;
        let hour = ((t / HOUR).floor() as i64).rem_euclid(24) as usize;
        let c = &mut sum[day][hour];
        (c.0, c.1) = (c.0 + r.busy_share(), c.1 + 1);
    }
    sum.map(|d| d.map(|(s, n)| (n > 0).then(|| s / n as f32)))
}

/// Rollups on disk, in a folder per watched range: 1 s rows as they close, thinned into 1 min
/// rows after 7 days and those into 1 h rows after 90 days; 1 h rows stay. One file per level and
/// stretch (`s<n>.bin`: day n, `m<n>.bin`: 30 days, `h<n>.bin`: 365 days), each row 20 bytes.
pub mod disk {
    use super::{PERIODS, Rollup};
    use std::io::Write;
    use std::path::Path;

    /// File prefix, seconds per file, and seconds a row is kept at this level.
    const LEVELS: [(&str, f64, f64); 3] = [("s", 86_400.0, 7.0 * 86_400.0), ("m", 30.0 * 86_400.0, 90.0 * 86_400.0), ("h", 365.0 * 86_400.0, f64::INFINITY)];
    const ROW: usize = 20;

    /// Start (u32 Unix s), sweeps, busy sweeps, transmissions (u32 each), peak and mean dB (i16,
    /// tenths), little-endian.
    fn encode(r: &Rollup) -> [u8; ROW] {
        let mut b = [0u8; ROW];
        let tenths = |db: f32| ((db * 10.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16).to_le_bytes();
        b[0..4].copy_from_slice(&(r.start_s as u32).to_le_bytes());
        b[4..8].copy_from_slice(&r.sweeps.to_le_bytes());
        b[8..12].copy_from_slice(&r.busy.to_le_bytes());
        b[12..16].copy_from_slice(&r.transmissions.to_le_bytes());
        b[16..18].copy_from_slice(&tenths(r.peak_db));
        b[18..20].copy_from_slice(&tenths(r.mean_db()));
        b
    }

    fn decode(b: &[u8; ROW]) -> Rollup {
        let u = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let db = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as f32 / 10.0;
        let sweeps = u(4);
        Rollup { start_s: u(0) as f64, sweeps, busy: u(8), transmissions: u(12), peak_db: db(16), sum_db: db(18) * sweeps as f32 }
    }

    /// Appends `rows` (all of `level`) to their files in `dir`.
    pub fn append(dir: &Path, level: usize, rows: &[Rollup]) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let (prefix, per_file, _) = LEVELS[level];
        for chunk in rows.chunk_by(|a, b| (a.start_s / per_file).floor() == (b.start_s / per_file).floor()) {
            let path = dir.join(format!("{prefix}{}.bin", (chunk[0].start_s / per_file).floor() as u64));
            let bytes: Vec<u8> = chunk.iter().flat_map(encode).collect();
            std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(&bytes)?;
        }
        Ok(())
    }

    /// The files of `level` in `dir`: (stretch number, path), oldest first.
    fn files(dir: &Path, level: usize) -> Vec<(u64, std::path::PathBuf)> {
        let prefix = LEVELS[level].0;
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.strip_prefix(prefix)?.strip_suffix(".bin")?.parse().ok()?, e.path())))
            .collect();
        v.sort();
        v
    }

    fn read(path: &Path) -> Vec<Rollup> {
        std::fs::read(path).unwrap_or_default().as_chunks::<ROW>().0.iter().map(decode).collect()
    }

    /// Thins the rows past their level's keep time at `now_s`: each such file is rolled up into
    /// the next level's period, appended there, and deleted.
    pub fn thin(dir: &Path, now_s: f64) -> std::io::Result<()> {
        for level in 0..2 {
            let (_, per_file, keep) = LEVELS[level];
            let period = PERIODS[level + 1].0;
            for (_, path) in files(dir, level).into_iter().filter(|(n, _)| (*n + 1) as f64 * per_file + keep <= now_s) {
                let mut up: Vec<Rollup> = Vec::new();
                for mut r in read(&path) {
                    r.start_s = (r.start_s / period).floor() * period;
                    match up.iter_mut().find(|u| u.start_s == r.start_s) {
                        Some(u) => u.merge(&r),
                        None => up.push(r),
                    }
                }
                up.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
                append(dir, level + 1, &up)?;
                std::fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    /// Every row in `dir` as (level, rollup), oldest first.
    pub fn load(dir: &Path) -> Vec<(usize, Rollup)> {
        let mut all: Vec<(usize, Rollup)> = (0..3).flat_map(|l| files(dir, l).into_iter().flat_map(move |(_, p)| read(&p).into_iter().map(move |r| (l, r)))).collect();
        all.sort_by(|a, b| a.1.start_s.total_cmp(&b.1.start_s));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use web_time::SystemTime;

    #[test]
    fn rollups_per_period() {
        let mut h = History::default();
        let mut closed = Vec::new();
        // Two sweeps a second for 3 minutes; active from 30 s to 90 s, quiet otherwise.
        for k in 0..360 {
            let t = 1_000_020.0 + k as f64 * 0.5; // 1_000_020 is a whole minute
            let on = (30.0..90.0).contains(&(k as f64 * 0.5));
            closed.extend(h.add(t, if on { -40.0 } else { -90.0 }, on)[1]);
        }
        let m = &h.levels[1];
        assert_eq!(m.len(), 3);
        assert_eq!(closed, m.iter().take(2).copied().collect::<Vec<_>>());
        assert_eq!((m[0].start_s, m[0].sweeps, m[0].busy, m[0].transmissions, m[0].peak_db), (1_000_020.0, 120, 60, 1, -40.0));
        assert_eq!((m[0].busy_share(), m[0].mean_db()), (0.5, -65.0));
        assert_eq!((m[1].busy, m[1].transmissions, m[2].busy), (60, 0, 0));
        assert_eq!(h.levels[0].len(), 180);
        assert_eq!(h.levels[0][0].sweeps, 2);
        assert_eq!(h.levels[2].len(), 1);
        assert_eq!((h.levels[2][0].sweeps, h.levels[2][0].busy, h.levels[2][0].transmissions), (360, 120, 1));
    }

    #[test]
    fn bounded() {
        let mut h = History::default();
        for t in 0..2000 {
            h.add(t as f64, -90.0, false);
        }
        assert_eq!(h.levels[0].len(), PERIODS[0].1);
        assert_eq!(h.levels[0][0].start_s, 1100.0);
    }

    #[test]
    fn alert_after_min_duration_once_per_stretch() {
        let mut h = History::default();
        let fired: Vec<i32> = (0..20)
            .filter(|&t| {
                // Quiet 4 s after 8 (past the gap), 2 s after 13 (within it).
                let on = (2..8).contains(&t) || (12..14).contains(&t) || t >= 16;
                h.add(t as f64, -50.0, on);
                h.alert(t as f64, 3.0)
            })
            .collect();
        assert_eq!(fired, [5, 15]);
    }

    #[test]
    fn a_short_gap_does_not_end_a_transmission() {
        let mut h = History::default();
        // On 0–4, quiet 5–6 (within the gap), on 7–9, quiet 10–14 (past it), on 15.
        for t in 0..16 {
            h.add(1_000_020.0 + t as f64, -50.0, t <= 4 || (7..=9).contains(&t) || t == 15);
        }
        assert_eq!(h.levels[1][0].transmissions, 2);
    }

    /// One 1 h rollup at `start` with this busy share (of 100 sweeps).
    fn hour(h: &mut History, start: f64, share: f32) {
        let busy = (share * 100.0) as u32;
        h.fold(2, Rollup { start_s: start, sweeps: 100, busy, peak_db: -50.0, sum_db: -5000.0, transmissions: 0 });
    }

    #[test]
    fn busier_than_the_same_hour_in_earlier_weeks() {
        // Monday 1970-01-05 10:00 UTC, and three weeks of hours before it: 10 % busy at that
        // hour of the week, 90 % at every other hour (they must not count).
        let now = 4.0 * 86_400.0 + 21.0 * 86_400.0 + 10.0 * HOUR;
        let mut h = History::default();
        let mut t = now - 3.0 * WEEK;
        while t < now {
            hour(&mut h, t, if (now - t) % WEEK == 0.0 { 0.1 } else { 0.9 });
            t += HOUR;
        }
        assert!((usual(&h, now + 600.0).unwrap() - 0.1).abs() < 1e-6);
        assert_eq!(usual(&h, now - 3.0 * WEEK), None, "no earlier week");
        // This hour 40 % busy: busier, but only from 5 minutes in; 15 % is not.
        hour(&mut h, now, 0.4);
        assert_eq!(busier(&h, now + 200.0), None);
        let (a, b) = busier(&h, now + 600.0).unwrap();
        assert!((a - 0.4).abs() < 1e-6 && (b - 0.1).abs() < 1e-6);
        let mut q = History::default();
        hour(&mut q, now - WEEK, 0.1);
        hour(&mut q, now, 0.15);
        assert_eq!(busier(&q, now + 600.0), None);
    }

    #[test]
    fn week_grid_by_local_weekday_and_hour() {
        let mut h = History::default();
        // Monday 1970-01-05 23:00 UTC is Tuesday 01:00 at UTC+2.
        let mon23 = 4.0 * 86_400.0 + 23.0 * HOUR;
        hour(&mut h, mon23, 0.5);
        hour(&mut h, mon23 + WEEK, 0.3);
        let utc = week_grid(&h, |_| 0.0);
        assert!((utc[0][23].unwrap() - 0.4).abs() < 1e-6);
        assert_eq!(utc.iter().flatten().filter(|c| c.is_some()).count(), 1);
        assert!(week_grid(&h, |_| 2.0 * HOUR)[1][1].is_some());
    }

    #[test]
    fn week_grid_follows_daylight_saving_per_rollup() {
        // 01:00 local both weeks: UTC+2 the first (summer), UTC+1 the next (winter).
        let mut h = History::default();
        let mon23 = 4.0 * 86_400.0 + 23.0 * HOUR;
        hour(&mut h, mon23, 0.5);
        hour(&mut h, mon23 + WEEK + HOUR, 0.3);
        let g = week_grid(&h, |t| if t < mon23 + 86_400.0 { 2.0 * HOUR } else { HOUR });
        assert!((g[1][1].unwrap() - 0.4).abs() < 1e-6);
        assert_eq!(g.iter().flatten().filter(|c| c.is_some()).count(), 1);
    }

    #[test]
    fn disk_rows_thin_into_minutes_then_hours() {
        let dir = std::env::temp_dir().join(format!("rustsdr-watch-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = 86_400.0;
        // 1 s rows for two minutes on day 100, and one second on day 110.
        let secs: Vec<Rollup> = (0..120).map(|k| Rollup { start_s: 100.0 * day + k as f64, sweeps: 2, busy: (k < 30) as u32 * 2, peak_db: -40.0 - k as f32 / 10.0, sum_db: -160.0, transmissions: (k == 0) as u32 }).collect();
        disk::append(&dir, 0, &secs).unwrap();
        disk::append(&dir, 0, &[Rollup { start_s: 110.0 * day, ..secs[0] }]).unwrap();
        let round = disk::load(&dir);
        assert_eq!(round.len(), 121);
        assert_eq!((round[5].0, round[5].1), (0, secs[5]));
        // Day 100's file is kept 7 days after it ends: on day 108 it becomes two 1 min rows; day 110 stays.
        disk::thin(&dir, 108.0 * day - 1.0).unwrap();
        assert_eq!(disk::load(&dir).len(), 121);
        disk::thin(&dir, 108.0 * day).unwrap();
        let rows = disk::load(&dir);
        assert_eq!(rows.iter().map(|r| (r.0, r.1.start_s)).collect::<Vec<_>>(), [(1, 100.0 * day), (1, 100.0 * day + 60.0), (0, 110.0 * day)]);
        let m = rows[0].1;
        assert_eq!((m.sweeps, m.busy, m.transmissions, m.peak_db, m.mean_db()), (120, 60, 1, -40.0, -80.0));
        // 90 days after its 30-day stretch (days 90–119) ends, the minutes become one hour; the
        // second on day 110 is thinned into minutes on the way. Hours are never deleted.
        disk::thin(&dir, 210.0 * day).unwrap();
        let rows = disk::load(&dir);
        assert_eq!(rows.iter().map(|r| (r.0, r.1.start_s)).collect::<Vec<_>>(), [(2, 100.0 * day), (2, 110.0 * day)]);
        assert_eq!((rows[0].1.sweeps, rows[0].1.busy), (240, 60));
        disk::thin(&dir, 1e10).unwrap();
        assert_eq!(disk::load(&dir).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Per second for 240 s: level from `level(t)`, active when `on`; the times the rule fired.
    fn rising_fires(level: impl Fn(f64) -> f32, on: bool) -> Vec<i32> {
        let (mut h, mut rule) = (History::default(), Rising::new(10.0, 60.0));
        (0..240)
            .filter(|&t| {
                h.add(1_000_000.0 + t as f64, level(t as f64), on);
                rule.check(&h).is_some()
            })
            .collect()
    }

    #[test]
    fn rising_rule() {
        // Steady (with ±2 dB wobble): never.
        assert!(rising_fires(|t| -60.0 + 2.0 * (t * 0.7).sin() as f32, true).is_empty());
        // 0.5 dB/s from 30 s for a minute: once, ~20 s plus the smoothing after it starts.
        let ramp = |t: f64| -80.0 + 0.5 * (t.clamp(30.0, 90.0) - 30.0) as f32;
        let fired = rising_fires(ramp, true);
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert!((50..=56).contains(&fired[0]), "{fired:?}");
        // The same ramp below the floor (not active): never.
        assert!(rising_fires(ramp, false).is_empty());
        // Up, back down, up again: twice.
        let twice = |t: f64| -80.0 + 0.5 * (t % 120.0).min(60.0) as f32;
        assert_eq!(rising_fires(twice, true).len(), 2);
        let mut h = History::default();
        (0..30).for_each(|t| _ = h.add(t as f64, -80.0 + t as f32, true));
        assert!((change_db(&h, 10.0).unwrap() - 10.0).abs() < 1e-3);
    }

    #[test]
    fn csv_round_trip() {
        let r = Rollup { start_s: 1_700_000_040.0, sweeps: 10, busy: 3, peak_db: -41.5, sum_db: -800.0, transmissions: 2 };
        let line = r.csv("PMR, ch 1", 60.0);
        assert_eq!(line, "PMR  ch 1,60,1700000040,10,3,30.0,-41.5,-80.0,2");
        assert_eq!(Rollup::parse_csv(&line), Some(("PMR  ch 1".into(), 60.0, r)));
        assert_eq!(Rollup::parse_csv(CSV_HEADER), None);
    }

    #[test]
    fn measure_ranges_and_channels() {
        let row = |start_hz: f64, values: Vec<f32>| Row { start_hz, step_hz: 1e3, values, samples: 0, started: SystemTime::UNIX_EPOCH, ended: SystemTime::UNIX_EPOCH };
        let mut a = vec![-100.0; 10];
        a[3] = -60.0;
        let rows = [row(100e6, a), row(100.01e6, vec![-100.0; 10])];
        let m = measure(&rows, &[(100.0029e6, 100.0031e6), (100.003e6, 100.003e6), (100.0045e6, 100.012e6), (99e6, 99.5e6), (100.0026e6, 100.0026e6)], 10.0);
        assert_eq!(m, [Some((-60.0, true)), Some((-60.0, true)), Some((-100.0, false)), None, Some((-60.0, true))]);
    }
}
