//! Activity monitor: find signals in each wideband sweep and follow them across sweeps, so one
//! transmission becomes one log entry with its start, last-seen time and peak.

use crate::classify::Hint;
use crate::sweep::Row;

/// A signal seen in one or more sweeps.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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
    /// Beside each of `active`: what was detected of it since its extent was last redrawn.
    recent: Vec<Recent>,
}

/// A signal's detections since `since`, (lo Hz, hi Hz, peak dB) each: those that joined it, and
/// those that spanned its centre and another's.
struct Recent {
    since: f64,
    joined: Vec<(f64, f64, f32)>,
    bridged: Vec<(f64, f64, f32)>,
}

impl Recent {
    /// The connected stretch of `dets` with the strongest bin, if there are any.
    fn strongest_piece(mut dets: Vec<(f64, f64, f32)>) -> Option<(f64, f64)> {
        dets.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut pieces: Vec<(f64, f64, f32)> = Vec::new();
        for (lo, hi, db) in dets {
            match pieces.last_mut() {
                Some(p) if lo <= p.1 => (p.1, p.2) = (p.1.max(hi), p.2.max(db)),
                _ => pieces.push((lo, hi, db)),
            }
        }
        pieces.into_iter().max_by(|a, b| a.2.total_cmp(&b.2)).map(|p| (p.0, p.1))
    }
}

impl Tracker {
    pub fn new(threshold_db: f32, gap_s: f64) -> Self {
        Self { threshold_db, gap_s, sweep_floor: false, active: Vec::new(), recent: Vec::new() }
    }

    /// Feeds one sweep taken at `t_s`; returns the signals that ended. A detection joins the
    /// overlapping signal with the nearest centre and widens it; one that spans the centres of two
    /// or more (a moment where neighbours' skirts touch) refreshes them without merging them.
    /// Every `gap_s` a signal's extent is redrawn as the union of what joined it since, keeping
    /// only the connected stretch with the strongest bin: a wandering FM station keeps its full
    /// width and steady centre, and a one-off wide detection (or two signals it took in) lets go.
    /// A signal spanned together with others more often than it was seen on its own was a piece of
    /// one wider signal (an FM station first seen as fragments): it takes in the others it covers.
    pub fn update(&mut self, rows: &[Row], t_s: f64) -> Vec<Signal> {
        self.update_floored(rows, &floors(rows), t_s)
    }

    /// [`Tracker::update`] with each hop's floor given ([`floors`]).
    pub fn update_floored(&mut self, rows: &[Row], floors: &[f32], t_s: f64) -> Vec<Signal> {
        for d in detect_floored(rows, floors, self.threshold_db, t_s, self.sweep_floor) {
            let spans = |s: &Signal| (d.lo_hz..=d.hi_hz).contains(&s.center_hz());
            if self.active.iter().filter(|s| spans(s)).count() >= 2 {
                for (s, r) in self.active.iter_mut().zip(&mut self.recent).filter(|(s, _)| spans(s)) {
                    s.last_s = t_s;
                    r.bridged.push((d.lo_hz, d.hi_hz, d.peak_db));
                }
                continue;
            }
            let near = |(s, _): &(&mut Signal, &mut Recent)| (s.center_hz() - d.center_hz()).abs();
            match self.active.iter_mut().zip(&mut self.recent).filter(|(s, _)| d.lo_hz < s.hi_hz && d.hi_hz > s.lo_hz).min_by(|a, b| near(a).total_cmp(&near(b))) {
                Some((s, r)) => {
                    r.joined.push((d.lo_hz, d.hi_hz, d.peak_db));
                    s.lo_hz = s.lo_hz.min(d.lo_hz);
                    s.hi_hz = s.hi_hz.max(d.hi_hz);
                    s.peak_db = s.peak_db.max(d.peak_db);
                    s.last_s = t_s;
                }
                None => {
                    self.recent.push(Recent { since: t_s, joined: Vec::new(), bridged: Vec::new() });
                    self.active.push(d);
                }
            }
        }
        let mut whole = Vec::new();
        for (k, (s, r)) in self.active.iter_mut().zip(&mut self.recent).enumerate() {
            if t_s - r.since < self.gap_s {
                continue;
            }
            let (joined, bridged) = (std::mem::take(&mut r.joined), std::mem::take(&mut r.bridged));
            let part = bridged.len() > joined.len();
            if let Some((lo, hi)) = Recent::strongest_piece(if part { [joined, bridged].concat() } else { joined }) {
                (s.lo_hz, s.hi_hz, r.since) = (lo, hi, t_s);
                if part {
                    whole.push(k);
                }
            }
        }
        let mut gone = vec![false; self.active.len()];
        for k in whole {
            if gone[k] {
                continue;
            }
            let span = self.active[k].lo_hz..=self.active[k].hi_hz;
            let inside: Vec<usize> = (0..self.active.len()).filter(|&j| j != k && !gone[j] && span.contains(&self.active[j].center_hz())).collect();
            for j in inside {
                gone[j] = true;
                let s = self.active[j].clone();
                let w = &mut self.active[k];
                (w.start_s, w.last_s, w.peak_db) = (w.start_s.min(s.start_s), w.last_s.max(s.last_s), w.peak_db.max(s.peak_db));
            }
        }
        let gap = self.gap_s;
        let (ended, active): (Vec<_>, Vec<_>) = std::mem::take(&mut self.active).into_iter().zip(std::mem::take(&mut self.recent)).zip(gone).filter(|(_, g)| !g).map(|(x, _)| x).partition(|(s, _)| t_s - s.last_s > gap);
        (self.active, self.recent) = active.into_iter().unzip();
        ended.into_iter().map(|(s, _)| s).collect()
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
        self.recent.clear();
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
    fn a_one_off_wide_detection_narrows_again() {
        let mut seed = 9;
        let mut tr = Tracker::new(10.0, 3.0);
        for t in 0..10 {
            // First one smeared sweep across both, then a weak carrier and a strong one inside it.
            let on: &[_] = if t == 0 { &[(20, 40, -50.0)] } else { &[(22, 3, -70.0), (40, 10, -50.0)] };
            tr.update(&sweep(on, &mut seed), t as f64);
        }
        let got: Vec<_> = tr.finish().iter().map(|s| (s.center_hz(), s.width_hz(), s.start_s)).collect();
        assert_eq!(got, [(100e6 + 44.5 * STEP, 10.0 * STEP, 0.0), (100e6 + 23.0 * STEP, 3.0 * STEP, 4.0)]);
    }

    #[test]
    fn a_wandering_signal_keeps_its_full_width_and_centre() {
        let mut seed = 11;
        let mut tr = Tracker::new(10.0, 3.0);
        for t in 0..13 {
            // Each sweep sees one side of it: bins 30–41, then 38–49.
            tr.update(&sweep(&[(if t % 2 == 0 { 30 } else { 38 }, 12, -50.0)], &mut seed), t as f64);
            if t > 0 {
                let s = tr.active();
                assert_eq!(s.len(), 1, "{s:?}");
                assert_eq!((s[0].center_hz(), s[0].width_hz()), (100e6 + 39.5 * STEP, 20.0 * STEP), "at {t}");
            }
        }
    }

    #[test]
    fn a_signal_first_seen_in_pieces_becomes_one() {
        let mut seed = 13;
        let mut tr = Tracker::new(10.0, 3.0);
        for t in 0..8 {
            // First an FM station's skirt and middle as three pieces, then the whole of it.
            let on: &[_] = if t == 0 { &[(30, 4, -60.0), (36, 4, -50.0), (42, 4, -60.0)] } else { &[(30, 16, -50.0)] };
            tr.update(&sweep(on, &mut seed), t as f64);
        }
        let got: Vec<_> = tr.finish().iter().map(|s| (s.center_hz(), s.width_hz(), s.start_s)).collect();
        assert_eq!(got, [(100e6 + 37.5 * STEP, 16.0 * STEP, 0.0)]);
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
