//! Room sweep: sweep the bands covert transmitters use, name each signal (expected service or
//! "look closer" with reasons), and keep a place's normal picture to compare later sweeps with.
//! Receive only: frequencies, levels and kinds; no content and no device identities.

use crate::activity::{detect, noise_floor};
use crate::classify::{Hint, Label};
use crate::sweep::Row;
use serde::{Deserialize, Serialize};
use sdr_catalog::Span;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Bands a room sweep covers (config/room-sweep-bands.json): (what hides there, from Hz, to Hz).
/// Used like the array it was: `BANDS.iter()`, `BANDS.len()`, `for (name, lo, hi) in BANDS`.
pub const BANDS: Bands = Bands;

/// The room-sweep bands, read once (user changes apply at the next start).
#[derive(Clone, Copy, Debug)]
pub struct Bands;

impl Bands {
    pub fn iter(self) -> std::slice::Iter<'static, (&'static str, f64, f64)> {
        static ALL: OnceLock<Vec<(&'static str, f64, f64)>> = OnceLock::new();
        static SPANS: OnceLock<Vec<Span>> = OnceLock::new();
        ALL.get_or_init(|| table(&SPANS, "room-sweep-bands").iter().map(|s| (s.name.as_str(), s.lo_hz, s.hi_hz)).collect()).iter()
    }
    pub fn len(self) -> usize {
        self.iter().len()
    }
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

impl IntoIterator for Bands {
    type Item = (&'static str, f64, f64);
    type IntoIter = std::iter::Copied<std::slice::Iter<'static, (&'static str, f64, f64)>>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter().copied()
    }
}

fn table(cell: &'static OnceLock<Vec<Span>>, name: &str) -> &'static [Span] {
    cell.get_or_init(|| sdr_catalog::load_once(name))
}

/// dB above the noise floor that counts as a signal.
pub const THRESHOLD_DB: f32 = 10.0;
/// Width of the occupancy bins kept for a place's normal picture.
pub const BIN_HZ: f64 = 100e3;

/// Expected users (config/room-sweep-expected.json). Steady services send all the time; in the
/// others a carrier that never stops is odd.
fn expected() -> &'static [Span] {
    static T: OnceLock<Vec<Span>> = OnceLock::new();
    table(&T, "room-sweep-expected")
}

/// Bands where any signal deserves a look, `name` saying why (config/room-sweep-suspect.json).
fn suspect() -> &'static [Span] {
    static T: OnceLock<Vec<Span>> = OnceLock::new();
    table(&T, "room-sweep-suspect")
}

/// A signal seen in one or more passes of a sweep.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub lo_hz: f64,
    pub hi_hz: f64,
    pub peak_db: f32,
    /// Peak above the band's noise floor, dB.
    pub above_db: f32,
    /// Index into [`BANDS`].
    pub band: usize,
    /// First and last pass it was seen in, and in how many passes.
    pub first_pass: u32,
    pub last_pass: u32,
    pub passes: u32,
    /// What [`crate::classify`] made of a snippet of it, if it was looked at.
    pub hint: Option<Hint>,
}

impl Seen {
    pub fn center_hz(&self) -> f64 {
        (self.lo_hz + self.hi_hz) / 2.0
    }
    pub fn width_hz(&self) -> f64 {
        self.hi_hz - self.lo_hz
    }
}

/// One band's part of a [`Found`] after a sweep of it: its signals, passes and the bins it swept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BandUpdate {
    band: usize,
    signals: Vec<Seen>,
    passes: u32,
    bins: Vec<(u64, Vec<(f32, bool)>)>,
}

/// What a sweep found so far.
#[derive(Clone, Debug)]
pub struct Found {
    pub signals: Vec<Seen>,
    /// Passes done per band.
    pub passes: Vec<u32>,
    /// Per 100 kHz bin (Hz / [`BIN_HZ`]): its strongest level and whether it was busy, per pass.
    pub bins: BTreeMap<u64, Vec<(f32, bool)>>,
}

impl Default for Found {
    fn default() -> Self {
        Self { signals: Vec::new(), passes: vec![0; BANDS.len()], bins: BTreeMap::new() }
    }
}

impl Found {
    /// Adds one sweep of band `band` (rows from [`crate::sweep::Sweeper::sweep`]); returns the
    /// indices of the signals not seen before. Signals stay sorted by band and frequency.
    pub fn add(&mut self, band: usize, rows: &[Row]) -> Vec<usize> {
        let pass = self.passes[band];
        self.passes[band] += 1;
        let floor = noise_floor(&rows.iter().flat_map(|r| r.values.iter().copied()).collect::<Vec<_>>());
        // This band's signals: together, sorted and not overlapping (the merge below keeps them so).
        let (at, end) = (self.signals.partition_point(|s| s.band < band), self.signals.partition_point(|s| s.band <= band));
        for d in detect(rows, THRESHOLD_DB, 0.0) {
            let above = d.peak_db - floor;
            let mine = &mut self.signals[at..end];
            let first = mine.partition_point(|s| s.hi_hz < d.lo_hz);
            match mine.get_mut(first).filter(|s| s.lo_hz <= d.hi_hz) {
                Some(s) => {
                    (s.lo_hz, s.hi_hz) = (s.lo_hz.min(d.lo_hz), s.hi_hz.max(d.hi_hz));
                    (s.peak_db, s.above_db) = (s.peak_db.max(d.peak_db), s.above_db.max(above));
                    if s.last_pass != pass {
                        (s.passes, s.last_pass) = (s.passes + 1, pass);
                    }
                }
                None => {
                    let (lo_hz, hi_hz, peak_db) = (d.lo_hz, d.hi_hz, d.peak_db);
                    self.signals.push(Seen { lo_hz, hi_hz, peak_db, above_db: above, band, first_pass: pass, last_pass: pass, passes: 1, hint: None });
                }
            }
        }
        // Pieces of one wide signal, seen apart at first, join up once a pass sees it whole.
        self.signals.sort_by(|a, b| a.band.cmp(&b.band).then(a.lo_hz.total_cmp(&b.lo_hz)));
        let mut merged: Vec<Seen> = Vec::new();
        for s in std::mem::take(&mut self.signals) {
            match merged.last_mut() {
                Some(m) if m.band == s.band && s.lo_hz <= m.hi_hz => {
                    (m.hi_hz, m.peak_db, m.above_db) = (m.hi_hz.max(s.hi_hz), m.peak_db.max(s.peak_db), m.above_db.max(s.above_db));
                    (m.first_pass, m.last_pass, m.passes) = (m.first_pass.min(s.first_pass), m.last_pass.max(s.last_pass), m.passes.max(s.passes));
                    m.hint = m.hint.take().or(s.hint);
                }
                _ => merged.push(s),
            }
        }
        self.signals = merged;
        let mut now = BTreeMap::<u64, (f32, bool)>::new();
        for r in rows {
            let limit = noise_floor(&r.values) + THRESHOLD_DB;
            for (k, &v) in r.values.iter().enumerate() {
                let b = now.entry(((r.start_hz + k as f64 * r.step_hz) / BIN_HZ) as u64).or_insert((f32::NEG_INFINITY, false));
                *b = (b.0.max(v), b.1 || v > limit);
            }
        }
        for (k, v) in now {
            self.bins.entry(k).or_default().push(v);
        }
        (0..self.signals.len()).filter(|&i| self.signals[i].first_pass == pass).collect()
    }

    /// What the last [`Found::add`] of `band` (with these `rows`) changed, for [`Found::apply`] on a copy.
    pub fn update(&self, band: usize, rows: &[Row]) -> BandUpdate {
        let key = |hz: f64| (hz / BIN_HZ) as u64;
        let lo = rows.first().map_or(0, |r| key(r.start_hz));
        let hi = rows.last().map_or(0, |r| key(r.start_hz + r.values.len() as f64 * r.step_hz));
        BandUpdate {
            band,
            signals: self.signals.iter().filter(|s| s.band == band).cloned().collect(),
            passes: self.passes[band],
            bins: self.bins.range(lo..=hi).map(|(k, v)| (*k, v.clone())).collect(),
        }
    }

    /// Brings a copy up to date with a [`BandUpdate`].
    pub fn apply(&mut self, c: BandUpdate) {
        self.passes[c.band] = c.passes;
        let (at, end) = (self.signals.partition_point(|s| s.band < c.band), self.signals.partition_point(|s| s.band <= c.band));
        self.signals.splice(at..end, c.signals);
        self.bins.extend(c.bins);
    }

    /// [`name`] for signal `i`.
    pub fn name(&self, i: usize) -> Verdict {
        let s = &self.signals[i];
        name(s, self.passes[s.band])
    }
}

/// Normal here (an expected service), or look closer and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub normal: bool,
    pub service: Option<&'static str>,
    pub reasons: Vec<String>,
    /// How odd it is, for sorting: 3 a steady carrier in an odd band, 2 no expected service, 1 other, 0 normal.
    pub rank: u8,
}

/// Names a signal seen in a band swept `band_passes` times.
pub fn name(s: &Seen, band_passes: u32) -> Verdict {
    let hz = s.center_hz();
    let continuous = s.passes >= 2 && s.passes + s.first_pass >= band_passes;
    let mut v = Verdict { normal: false, service: None, reasons: Vec::new(), rank: 1 };
    if let Some(b) = suspect().iter().find(|b| (b.lo_hz..b.hi_hz).contains(&hz)) {
        v.reasons.push(b.name.clone());
    } else if let Some(b) = expected().iter().find(|b| (b.lo_hz..b.hi_hz).contains(&hz)) {
        let service = b.name.as_str();
        v.service = Some(service);
        if b.steady || !continuous {
            (v.normal, v.rank) = (true, 0);
            return v;
        }
        v.reasons.push(format!("continuous carrier in the {service} band, where users send only briefly"));
    } else {
        v.reasons.push("not a service expected here".into());
        v.rank = 2;
        if continuous {
            v.reasons.push("continuous carrier in an odd band".into());
            v.rank = 3;
        }
    }
    // Absent from 2 or more passes, then there in 2 or more: one pass alone is noise or a burst.
    if s.first_pass >= 2 && s.passes >= 2 {
        v.reasons.push("appeared during the sweep".into());
    }
    match &s.hint {
        Some(h) if h.label != Label::Unknown => v.reasons.push(format!("looks like {}", h.label.text())),
        Some(_) => v.reasons.push("unknown kind".into()),
        None => {}
    }
    if s.above_db >= 40.0 {
        v.reasons.push("very strong: probably close by".into());
    }
    v
}

/// Bluetooth kinds that are trackers (look closer).
pub const TRACKERS: [&str; 3] = ["Tile tracker", "Samsung SmartTag", "Apple Find My beacon (AirTag or a lost device)"];

/// The kind of a `ble_device` event (`sdr-bluetooth`), for counting: never the device itself.
/// IDs checked against public sources: Tile 0xFEED (activated) and 0xFEEC (shipping
/// mode) per Nordic's nRF5 SDK Tile library; Samsung SmartTag service 0xFD5A (community
/// reverse-engineering, no official Samsung document); Apple Find My = company 0x004C, type 0x12
/// (offline-finding papers, confirmed by Apple to their authors).
pub fn ble_kind(p: &Value) -> &'static str {
    let has = |u: &str| p["services"].as_array().is_some_and(|s| s.iter().any(|x| x == u));
    if has("UUID 0xFEED") || has("UUID 0xFEEC") {
        TRACKERS[0]
    } else if has("UUID 0xFD5A") {
        TRACKERS[1]
    } else if p["apple_type"] == 0x12 {
        TRACKERS[2]
    } else if p["remote_id"] == true {
        "drone Remote ID"
    } else if p["company"] == "company 0x004C" {
        "Apple device"
    } else if p["name"].is_null() && p["rssi_dbm"].as_i64().is_some_and(|r| r > -60) {
        "unnamed device close by"
    } else {
        "other Bluetooth device"
    }
}

/// A place's normal RF picture, saved as JSON. Frequencies, levels, kinds and counts only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Baseline {
    pub saved_unix: f64,
    /// Per 100 kHz bin: (start Hz, median dB, max dB, busy share 0..1).
    pub bins: Vec<(f64, f32, f32, f32)>,
    pub signals: Vec<Known>,
    /// Bluetooth kind → devices heard.
    pub bluetooth: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub center_hz: f64,
    pub width_hz: f64,
    /// Service or kind ("FM broadcast", "unknown").
    pub class: String,
    pub level_db: f32,
}

/// How a sweep differs from a place's normal.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Signal `i` of the sweep is new.
    New(usize),
    /// Signal `i` is this many dB stronger than normal.
    Stronger(usize, f32),
    /// A Bluetooth kind not heard before (or more of it), and how many now.
    Bluetooth(String, u32),
}

impl Baseline {
    pub fn new(found: &Found, bluetooth: BTreeMap<String, u32>, saved_unix: f64) -> Self {
        let bins = found
            .bins
            .iter()
            .map(|(&k, v)| {
                let mut l: Vec<f32> = v.iter().map(|x| x.0).collect();
                l.sort_by(f32::total_cmp);
                let busy = v.iter().filter(|x| x.1).count() as f32 / v.len() as f32;
                (k as f64 * BIN_HZ, l[l.len() / 2], l[l.len() - 1], busy)
            })
            .collect();
        let signals = (0..found.signals.len())
            .map(|i| {
                let s = &found.signals[i];
                let hint = s.hint.as_ref().map(|h| h.label.text());
                let class = found.name(i).service.or(hint).unwrap_or("unknown");
                Known { center_hz: s.center_hz(), width_hz: s.width_hz(), class: class.into(), level_db: s.peak_db }
            })
            .collect();
        Self { saved_unix, bins, signals, bluetooth }
    }

    /// New signals, known ones 10 dB or more stronger, and new Bluetooth kinds.
    /// Per 100 kHz bin swept now and in the normal picture: (start Hz, dB its strongest now is
    /// above its strongest then). Positive = louder than normal.
    pub fn bin_changes(&self, found: &Found) -> Vec<(f64, f32)> {
        self.bins
            .iter()
            .filter_map(|&(start, _, max, _)| {
                let now = found.bins.get(&((start / BIN_HZ).round() as u64))?.iter().map(|b| b.0).reduce(f32::max)?;
                Some((start, now - max))
            })
            .collect()
    }

    pub fn compare(&self, found: &Found, bluetooth: &BTreeMap<String, u32>) -> Vec<Change> {
        let mut out = Vec::new();
        for (i, s) in found.signals.iter().enumerate() {
            let known = self.signals.iter().filter(|k| {
                let half = k.width_hz / 2.0 + BIN_HZ / 10.0;
                s.lo_hz <= k.center_hz + half && s.hi_hz >= k.center_hz - half
            });
            match known.map(|k| k.level_db).reduce(f32::max) {
                None => out.push(Change::New(i)),
                Some(l) if s.peak_db - l >= 10.0 => out.push(Change::Stronger(i, s.peak_db - l)),
                Some(_) => {}
            }
        }
        for (kind, &n) in bluetooth {
            if n > self.bluetooth.get(kind).copied().unwrap_or(0) {
                out.push(Change::Bluetooth(kind.clone(), n));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use web_time::SystemTime;

    /// One hop of 400 bins of 5 kHz from `start`, noise at -100 dB with `carriers` (Hz, dB).
    fn rows(start: f64, carriers: &[(f64, f32)]) -> Vec<Row> {
        let mut v: Vec<f32> = (0..400).map(|k| -100.0 + (k % 3) as f32).collect();
        for &(hz, db) in carriers {
            v[((hz - start) / 5e3).round() as usize] = db;
        }
        vec![Row { start_hz: start, step_hz: 5e3, values: v, samples: 0, started: SystemTime::UNIX_EPOCH, ended: SystemTime::UNIX_EPOCH }]
    }

    fn sweep(passes: &[&[(f64, f32)]]) -> Found {
        let mut f = Found::default();
        for c in passes {
            f.add(0, &rows(141e6, c));
        }
        f
    }

    fn at(f: &Found, mhz: f64) -> usize {
        f.signals.iter().position(|s| (s.center_hz() - mhz * 1e6).abs() < 10e3).expect("found")
    }

    /// A copy kept up to date with each band's update equals the whole result.
    #[test]
    fn band_updates_rebuild_the_result() {
        assert!(BANDS.len() >= 3);
        let (mut all, mut copy) = (Found::default(), Found::default());
        type Pass = (usize, f64, &'static [(f64, f32)]);
        let passes: [Pass; 5] = [
            (1, 400e6, &[(400.5e6, -60.0)]),
            (0, 141e6, &[(141.5e6, -60.0), (142.0e6, -55.0)]),
            (2, 860e6, &[]),
            (0, 141e6, &[(141.5e6, -62.0), (142.6e6, -50.0)]),
            (1, 400e6, &[(400.5e6, -58.0), (401.0e6, -70.0)]),
        ];
        for (band, start, carriers) in passes {
            let r = rows(start, carriers);
            all.add(band, &r);
            copy.apply(all.update(band, &r));
            assert_eq!((&copy.signals, &copy.passes, &copy.bins), (&all.signals, &all.passes, &all.bins));
        }
        assert_eq!(all.signals.len(), 5);
    }

    #[test]
    fn naming() {
        // FM broadcast is normal even though it never stops; a steady narrow carrier at 142.35 MHz is not.
        let fm = Seen { lo_hz: 98.0e6, hi_hz: 98.2e6, peak_db: -40.0, above_db: 50.0, band: 0, first_pass: 0, last_pass: 2, passes: 3, hint: None };
        assert_eq!(name(&fm, 3), Verdict { normal: true, service: Some("FM broadcast"), reasons: vec![], rank: 0 });

        let bug3 = [(142.35e6, -60.0)];
        let both = [(142.35e6, -60.0), (141.5e6, -70.0)];
        let f = sweep(&[&bug3, &bug3, &both, &both, &bug3]);
        let bug = f.name(at(&f, 142.35));
        assert!(!bug.normal && bug.reasons.contains(&"continuous carrier in an odd band".to_string()), "{bug:?}");
        // Seen in passes 3 and 4 of 5: odd band but not continuous; appeared during the sweep.
        let late = f.name(at(&f, 141.5));
        assert!(!late.normal && late.reasons.iter().any(|r| r == "appeared during the sweep"), "{late:?}");
        assert!(!late.reasons.iter().any(|r| r.starts_with("continuous")), "{late:?}");

        // In the 433 MHz ISM band: a burst is normal, a carrier that never stops is not.
        let ism = |passes| Seen { lo_hz: 433.9e6, hi_hz: 433.94e6, peak_db: -50.0, above_db: 30.0, band: 0, first_pass: 0, last_pass: passes - 1, passes, hint: None };
        assert!(name(&ism(1), 4).normal);
        assert!(!name(&ism(4), 4).normal);
        // Anything in the GSM uplink is worth a look.
        let up = Seen { lo_hz: 902e6, hi_hz: 902.2e6, band: 2, ..fm };
        assert!(!name(&up, 3).normal);
    }

    /// "Appeared" needs 2 passes without it, then 2 with it: not a one-pass blip, not an early start.
    #[test]
    fn appeared_needs_two_passes_each_way() {
        let appeared = |f: &Found| f.name(at(f, 141.5)).reasons.iter().any(|r| r == "appeared during the sweep");
        let bug: &[(f64, f32)] = &[(142.35e6, -60.0)];
        let both: &[(f64, f32)] = &[(142.35e6, -60.0), (141.5e6, -70.0)];
        assert!(!appeared(&sweep(&[bug, bug, both, bug, bug])), "one pass");
        assert!(!appeared(&sweep(&[bug, both, both, bug, bug])), "only one pass without it");
        assert!(appeared(&sweep(&[bug, bug, both, bug, both])), "two without, then two with");
    }

    #[test]
    fn baseline_diff() {
        let normal = sweep(&[&[(142.35e6, -60.0), (141.5e6, -70.0)], &[(142.35e6, -60.0)]]);
        let bt = BTreeMap::from([("Apple device".to_string(), 2)]);
        let base = Baseline::new(&normal, bt.clone(), 1_700_000_000.0);
        assert_eq!(base.signals.len(), 2);
        assert!(base.bins.iter().any(|b| (b.0 - 142.3e6).abs() < 1.0 && b.2 == -60.0 && b.3 == 1.0), "{:?}", &base.bins[..3]);
        let back: Baseline = serde_json::from_str(&serde_json::to_string(&base).unwrap()).unwrap();
        assert_eq!(back, base);

        // Same signals: no change. A new one and one 15 dB stronger are flagged; so is a tracker.
        assert!(base.compare(&sweep(&[&[(142.35e6, -60.0)]]), &bt).is_empty());
        let now = sweep(&[&[(142.35e6, -45.0), (141.5e6, -70.0), (141.8e6, -65.0)]]);
        let more = BTreeMap::from([("Apple device".to_string(), 1), (TRACKERS[0].to_string(), 1)]);
        let changes = base.compare(&now, &more);
        assert_eq!(
            changes,
            vec![Change::New(at(&now, 141.8)), Change::Stronger(at(&now, 142.35), 15.0), Change::Bluetooth(TRACKERS[0].into(), 1)],
        );
        // The strip: the 142.3 MHz bin is 15 dB above its normal peak.
        let strip = base.bin_changes(&now);
        let d = strip.iter().find(|b| (b.0 - 142.3e6).abs() < 1.0).expect("142.3 MHz bin").1;
        assert!((d - 15.0).abs() < 0.01, "{d}");
    }

    #[test]
    fn bluetooth_kinds() {
        let k = |v: Value| ble_kind(&v);
        assert_eq!(k(serde_json::json!({"services": ["UUID 0xFEED"]})), "Tile tracker");
        assert_eq!(k(serde_json::json!({"company": "company 0x004C", "apple_type": 0x12})), TRACKERS[2]);
        assert_eq!(k(serde_json::json!({"company": "company 0x004C", "apple_type": 0x10})), "Apple device");
        assert_eq!(k(serde_json::json!({"name": "Speaker", "rssi_dbm": -40})), "other Bluetooth device");
        assert_eq!(k(serde_json::json!({"rssi_dbm": -40})), "unnamed device close by");
    }
}
