//! Watch lists' history: per watched range, rollups at 1 s, 1 min and 1 h (busy share, peak and
//! mean level, transmissions), kept in memory with a bounded size, and an alert once a range has
//! stayed active long enough. Frequencies and levels only.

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
    alerted: bool,
}

impl History {
    /// Adds one sweep's measurement taken at `t_s`; returns, per period, the rollup this closed.
    // shortcut: one quiet sweep ends a transmission (no gap like the Tracker's), so a flickering signal counts several; add a gap if real bands need it.
    pub fn add(&mut self, t_s: f64, level_db: f32, active: bool) -> [Option<Rollup>; 3] {
        let started = active && self.on_since.is_none();
        if !active {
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
                let on = (2..8).contains(&t) || (10..11).contains(&t) || t >= 14;
                h.add(t as f64, -50.0, on);
                h.alert(t as f64, 3.0)
            })
            .collect();
        assert_eq!(fired, [5, 17]);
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
