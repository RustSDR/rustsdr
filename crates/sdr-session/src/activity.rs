//! Activity monitor: find signals in each wideband sweep and follow them across sweeps, so one
//! transmission becomes one log entry with its start, last-seen time and peak.

use crate::classify::Hint;
use crate::sweep::Row;

/// A signal seen in one or more sweeps.
#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    /// Lowest and highest frequency covered (bin edges), Hz.
    pub lo_hz: f64,
    pub hi_hz: f64,
    /// Strongest bin seen, dB.
    pub peak_db: f32,
    /// First and last sweep it was seen in, seconds (the caller's clock; the CLI uses Unix time).
    pub start_s: f64,
    pub last_s: f64,
    /// Drone-links mode: what [`crate::classify`] made of it (`None` otherwise or not yet).
    pub hint: Option<Hint>,
}

impl Signal {
    pub fn center_hz(&self) -> f64 {
        (self.lo_hz + self.hi_hz) / 2.0
    }
    pub fn width_hz(&self) -> f64 {
        self.hi_hz - self.lo_hz
    }
    pub fn duration_s(&self) -> f64 {
        self.last_s - self.start_s
    }
}

/// Noise floor of one hop: the 20th percentile of its bins, so signals filling most of a hop still leave noise to measure.
pub fn noise_floor(values: &[f32]) -> f32 {
    if values.is_empty() {
        return f32::NEG_INFINITY;
    }
    // The value a fifth of the way up, found in linear time (a full sort was most of a sweep's cost).
    let mut v = values.to_vec();
    *v.select_nth_unstable_by(values.len() / 5, f32::total_cmp).1
}

/// Each hop's [`noise_floor`]: work it out once per sweep and pass it to [`Tracker::update_floored`]
/// and [`crate::watch::measure_floored`].
pub fn floors(rows: &[Row]) -> Vec<f32> {
    rows.iter().map(|r| noise_floor(&r.values)).collect()
}

/// Signals in one sweep (rows in dB, lowest frequency first, as [`crate::sweep::Sweeper::sweep`]
/// returns them): bins more than `threshold_db` above their hop's floor, neighbours merged. Hops
/// tile the range without gaps, so a signal across a hop boundary comes out once.
pub fn detect(rows: &[Row], threshold_db: f32, t_s: f64) -> Vec<Signal> {
    detect_with(rows, threshold_db, t_s, false)
}

/// [`detect`], optionally with one noise floor for the whole sweep (`sweep_floor`), so a signal
/// wider than a hop (FPV video, OFDM links) is not lost in the hops it fills; then a hop's floor
/// still counts when it is lower (gain ripple between hops).
pub fn detect_with(rows: &[Row], threshold_db: f32, t_s: f64, sweep_floor: bool) -> Vec<Signal> {
    detect_floored(rows, &floors(rows), threshold_db, t_s, sweep_floor)
}

/// [`detect_with`] with each hop's floor given.
fn detect_floored(rows: &[Row], floors: &[f32], threshold_db: f32, t_s: f64, sweep_floor: bool) -> Vec<Signal> {
    let mut found = Vec::new();
    let mut open: Option<Signal> = None;
    let all = if sweep_floor { noise_floor(&rows.iter().flat_map(|r| r.values.iter().copied()).collect::<Vec<_>>()) } else { f32::INFINITY };
    for (r, floor) in rows.iter().zip(floors) {
        let limit = floor.min(all) + threshold_db;
        for (k, &v) in r.values.iter().enumerate() {
            if v <= limit {
                found.extend(open.take());
                continue;
            }
            let lo = r.start_hz + (k as f64 - 0.5) * r.step_hz;
            let s = open.get_or_insert(Signal { lo_hz: lo, hi_hz: lo, peak_db: v, start_s: t_s, last_s: t_s, hint: None });
            s.hi_hz = lo + r.step_hz;
            s.peak_db = s.peak_db.max(v);
        }
    }
    found.extend(open);
    found
}

/// Follows signals across sweeps. A signal ends once it has not been seen for more than `gap_s`.
pub struct Tracker {
    pub threshold_db: f32,
    pub gap_s: f64,
    /// One noise floor per sweep (see [`detect_with`]); the drone-links mode sets it.
    pub sweep_floor: bool,
    active: Vec<Signal>,
}

impl Tracker {
    pub fn new(threshold_db: f32, gap_s: f64) -> Self {
        Self { threshold_db, gap_s, sweep_floor: false, active: Vec::new() }
    }

    /// Feeds one sweep taken at `t_s`; returns the signals that ended. A detection joins the
    /// overlapping signal with the nearest centre and widens it; one that spans the centres of two
    /// or more (a moment where neighbours' skirts touch) refreshes them without merging them.
    pub fn update(&mut self, rows: &[Row], t_s: f64) -> Vec<Signal> {
        self.update_floored(rows, &floors(rows), t_s)
    }

    /// [`Tracker::update`] with each hop's floor given ([`floors`]).
    pub fn update_floored(&mut self, rows: &[Row], floors: &[f32], t_s: f64) -> Vec<Signal> {
        for d in detect_floored(rows, floors, self.threshold_db, t_s, self.sweep_floor) {
            let spans = |s: &Signal| (d.lo_hz..=d.hi_hz).contains(&s.center_hz());
            if self.active.iter().filter(|s| spans(s)).count() >= 2 {
                for s in self.active.iter_mut().filter(|s| spans(s)) {
                    s.last_s = t_s;
                }
                continue;
            }
            let near = |s: &&mut Signal| (s.center_hz() - d.center_hz()).abs();
            match self.active.iter_mut().filter(|s| d.lo_hz < s.hi_hz && d.hi_hz > s.lo_hz).min_by(|a, b| near(a).total_cmp(&near(b))) {
                Some(s) => {
                    s.lo_hz = s.lo_hz.min(d.lo_hz);
                    s.hi_hz = s.hi_hz.max(d.hi_hz);
                    s.peak_db = s.peak_db.max(d.peak_db);
                    s.last_s = t_s;
                }
                None => self.active.push(d),
            }
        }
        let (ended, active) = std::mem::take(&mut self.active).into_iter().partition(|s| t_s - s.last_s > self.gap_s);
        self.active = active;
        ended
    }

    /// Signals going on now, oldest first.
    pub fn active(&self) -> &[Signal] {
        &self.active
    }

    /// For labelling the signals going on ([`crate::classify::Links`]).
    pub fn active_mut(&mut self) -> &mut [Signal] {
        &mut self.active
    }

    /// Ends every signal (monitoring stopped).
    pub fn finish(&mut self) -> Vec<Signal> {
        std::mem::take(&mut self.active)
    }
}

/// Drone-links band presets (config/drone-bands.json, read once): (short name for the CLI, label,
/// from Hz, to Hz).
pub fn drone_bands() -> &'static [(&'static str, &'static str, f64, f64)] {
    static ALL: std::sync::OnceLock<Vec<(&'static str, &'static str, f64, f64)>> = std::sync::OnceLock::new();
    static BANDS: std::sync::OnceLock<Vec<sdr_catalog::DroneBand>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let bands = BANDS.get_or_init(|| sdr_catalog::load_once("drone-bands"));
        bands.iter().map(|b| (b.id.as_str(), b.name.as_str(), b.lo_hz, b.hi_hz)).collect()
    })
}

/// Highest frequency and sample rate of the radios we know, by driver.
fn reach(driver: &str) -> Option<(f64, f64)> {
    match driver {
        "rtlsdr" | "rtltcp" => Some((1.766e9, 2.4e6)),
        "hackrf" => Some((6e9, 20e6)),
        "demo" => Some((6e9, 3.2e6)),
        _ => None,
    }
}

/// Why `driver` at `rate` cannot cover a band up to `to` Hz well for drone links, if it cannot.
pub fn drone_band_warning(driver: &str, rate: f64, to: f64) -> Option<String> {
    let (max_hz, max_rate) = reach(driver)?;
    if to > max_hz {
        return Some(format!("This radio tunes only up to {:.2} GHz; {:.2} GHz needs a HackRF (up to 6 GHz).", max_hz / 1e9, to / 1e9));
    }
    if to > 2e9 && rate < 10e6 {
        let how = if max_rate >= 10e6 { "set the sample rate to 20 MS/s" } else { "a HackRF at 20 MS/s does" };
        return Some(format!(
            "At {:.1} MS/s the wide video and Wi-Fi links (10–40 MHz) are seen in slices only, so their labels are weaker; {how}.",
            rate / 1e6
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_floor_is_the_fifth_percentile() {
        let v: Vec<f32> = (0..1000).map(|i| ((i * 7919) % 1000) as f32).collect();
        let mut sorted = v.clone();
        sorted.sort_by(f32::total_cmp);
        assert_eq!(noise_floor(&v), sorted[200]);
        assert_eq!(noise_floor(&[]), f32::NEG_INFINITY);
        assert_eq!(noise_floor(&[3.0]), 3.0);
    }
    use web_time::SystemTime;

    const STEP: f64 = 1e3;

    /// Averaged noise around -100 dB (mean of 16 exponential power values, like a swept hop).
    fn noise(n: usize, seed: &mut u64) -> Vec<f32> {
        (0..n)
            .map(|_| {
                let p: f64 = (0..16)
                    .map(|_| {
                        *seed ^= *seed << 13;
                        *seed ^= *seed >> 7;
                        *seed ^= *seed << 17;
                        -(((*seed >> 11) as f64 + 1.0) / (1u64 << 53) as f64).ln()
                    })
                    .sum::<f64>()
                    / 16.0;
                (10.0 * p.log10()) as f32 - 100.0
            })
            .collect()
    }

    /// Two hops of 100 bins from 100 MHz; `carriers` are (first bin of the sweep, bins, dB).
    fn sweep(carriers: &[(usize, usize, f32)], seed: &mut u64) -> Vec<Row> {
        let mut all = noise(200, seed);
        for &(at, n, db) in carriers {
            all[at..at + n].iter_mut().for_each(|v| *v = db);
        }
        all.chunks(100)
            .enumerate()
            .map(|(i, v)| Row { start_hz: 100e6 + i as f64 * 100.0 * STEP, step_hz: STEP, values: v.to_vec(), samples: 0, started: SystemTime::UNIX_EPOCH, ended: SystemTime::UNIX_EPOCH })
            .collect()
    }

    #[test]
    fn two_carriers_one_stops() {
        let mut seed = 1;
        let mut tr = Tracker::new(10.0, 3.0);
        let mut log = Vec::new();
        for t in 0..=20 {
            let mut on = Vec::new();
            if (1..=10).contains(&t) {
                on.push((10, 3, -60.0 - t as f32)); // peak -61 dB at t = 1
            }
            if (3..=5).contains(&t) {
                on.push((40, 2, -70.0));
            }
            for s in tr.update(&sweep(&on, &mut seed), t as f64) {
                log.push((t, s));
            }
        }
        assert!(tr.finish().is_empty());
        assert_eq!(log.len(), 2, "{log:?}");
        let (t, b) = &log[0];
        assert_eq!((*t, b.start_s, b.duration_s(), b.peak_db), (9, 3.0, 2.0, -70.0));
        assert_eq!((b.center_hz(), b.width_hz()), (100e6 + 40.5 * STEP, 2.0 * STEP));
        let (t, a) = &log[1];
        assert_eq!((*t, a.start_s, a.duration_s(), a.peak_db), (14, 1.0, 9.0, -61.0));
        assert_eq!((a.center_hz(), a.width_hz()), (100e6 + 11.0 * STEP, 3.0 * STEP));
    }

    #[test]
    fn neighbours_whose_skirts_touch_stay_apart() {
        let mut seed = 5;
        let mut tr = Tracker::new(10.0, 3.0);
        for t in 0..10 {
            // A wide station and a narrow neighbour; at t = 4 one sweep fills the gap between them.
            let mut on = vec![(20, 10, -50.0), (40, 2, -60.0)];
            if t == 4 {
                on.push((30, 10, -55.0));
            }
            tr.update(&sweep(&on, &mut seed), t as f64);
        }
        let mut got = tr.finish();
        got.sort_by(|a, b| a.lo_hz.total_cmp(&b.lo_hz));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].center_hz(), got[1].center_hz()), (100e6 + 24.5 * STEP, 100e6 + 40.5 * STEP));
    }

    #[test]
    fn noise_alone_finds_nothing() {
        let mut seed = 7;
        let mut tr = Tracker::new(10.0, 3.0);
        for t in 0..200 {
            assert!(tr.update(&sweep(&[], &mut seed), t as f64).is_empty());
            assert!(tr.active().is_empty());
        }
    }

    #[test]
    fn signal_across_a_hop_boundary_is_one() {
        let mut seed = 3;
        let mut tr = Tracker::new(10.0, 3.0);
        for t in 0..5 {
            tr.update(&sweep(&[(98, 4, -50.0)], &mut seed), t as f64);
        }
        let got = tr.finish();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!((got[0].center_hz(), got[0].width_hz(), got[0].duration_s()), (100e6 + 99.5 * STEP, 4.0 * STEP, 4.0));
    }
}
