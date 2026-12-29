//! Privacy-safe presence counter: how many distinct radio devices are around (tyre-pressure sensors,
//! weather sensors, remotes, ships, aircraft), never which ones. It reads the IDs the decoders
//! already emit and keeps only counts.
//!
//! Privacy rules (do not weaken them):
//! - An ID is only ever used as `SHA-256(daily_salt || source_kind || id)`, truncated to 128 bits.
//! - The salt is 32 random bytes made at start and replaced at every UTC midnight, so the same
//!   device gets an unrelated hash the next day. It is never written to disk, logged or returned.
//! - The hashes live only in memory, in the open minute, hour and UTC-day windows, and are dropped
//!   when their window rolls. Nothing survives midnight.
//! - The only output is counts: distinct devices per minute and per hour by [`Kind`], how many of
//!   this hour's devices are new today and how many were heard earlier today, a 24-slot hour-of-day
//!   profile per kind and a 4-slot season profile per kind (counts of each finished hour's devices,
//!   so the daily and the yearly pattern of each device type show). The profiles hold counts only,
//!   never an ID or hash.
//! - No raw ID or hash is stored, exported, sent or shown. There is no per-device timeline and no
//!   way to follow one device: the hash type is private and every public method returns counts.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};

/// What sort of device a count is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tpms,
    Weather,
    OtherIsm,
    Ship,
    Aircraft,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Tpms,
        Kind::Weather,
        Kind::OtherIsm,
        Kind::Ship,
        Kind::Aircraft,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Tpms => "TPMS (tyre sensors)",
            Kind::Weather => "weather sensor",
            Kind::OtherIsm => "other ISM",
            Kind::Ship => "ship (AIS)",
            Kind::Aircraft => "aircraft (ADS-B)",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Kind::Tpms => "tpms",
            Kind::Weather => "weather",
            Kind::OtherIsm => "other_ism",
            Kind::Ship => "ships",
            Kind::Aircraft => "aircraft",
        }
    }
}

/// Counts per [`Kind`], indexed by `Kind as usize`.
pub type PerKind = [u32; Kind::ALL.len()];

/// The counter's whole output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Distinct devices heard in the current minute.
    pub minute: PerKind,
    /// Distinct devices heard in the current hour.
    pub hour: PerKind,
    /// Of this hour's devices: first heard today in this hour.
    pub new_this_hour: u32,
    /// Of this hour's devices: also heard in an earlier hour today.
    pub seen_earlier_today: u32,
}

/// Finished minutes kept for the history.
pub const HISTORY_MINUTES: usize = 60;

/// Devices kept per window (about 2 MB); past it, further new devices that window are not counted.
const MAX_DEVICES: usize = 100_000;

/// Truncated salted hash of one device. Private: no API hands one out.
type Tag = [u8; 16];

pub struct Presence {
    new_salt: Box<dyn FnMut() -> [u8; 32] + Send>,
    salt: [u8; 32],
    /// Current minute / hour / day, in whole units since the Unix epoch (UTC).
    minute: u64,
    hour: u64,
    day: u64,
    this_minute: HashMap<Tag, Kind>,
    this_hour: HashMap<Tag, Kind>,
    /// Devices heard today before this hour.
    earlier_today: HashSet<Tag>,
    /// Distinct devices per kind in each finished minute of the last hour, oldest first.
    history: VecDeque<PerKind>,
    /// Devices per kind summed into each hour of the UTC day (0…23) as hours finish; counts only.
    hourly: [PerKind; 24],
    /// Devices per kind summed into each season ([`SEASONS`]) as hours finish; counts only. Useful
    /// only on a receiver left running across months.
    seasonal: [PerKind; 4],
}

/// The four season slots, by month, named without a hemisphere.
pub const SEASONS: [&str; 4] = ["Dec–Feb", "Mar–May", "Jun–Aug", "Sep–Nov"];

/// Calendar month (1…12, UTC) of a day counted from the Unix epoch (Howard Hinnant's civil date).
fn month_of(day: u64) -> u32 {
    let z = day as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    (if mp < 10 { mp + 3 } else { mp - 9 }) as u32
}

/// Which of [`SEASONS`] a day falls in.
fn season(day: u64) -> usize {
    match month_of(day) {
        12 | 1 | 2 => 0,
        3..=5 => 1,
        6..=8 => 2,
        _ => 3,
    }
}

impl Presence {
    /// `new_salt` must return 32 fresh random bytes on each call; `now` is Unix seconds (UTC).
    pub fn new(now: u64, mut new_salt: Box<dyn FnMut() -> [u8; 32] + Send>) -> Self {
        Self {
            salt: new_salt(),
            new_salt,
            minute: now / 60,
            hour: now / 3600,
            day: now / 86_400,
            this_minute: HashMap::new(),
            this_hour: HashMap::new(),
            earlier_today: HashSet::new(),
            history: VecDeque::new(),
            hourly: [PerKind::default(); 24],
            seasonal: [PerKind::default(); 4],
        }
    }

    /// Counts the device a decoded event (`kind`, `payload`) came from, if it names one.
    pub fn observe(&mut self, now: u64, kind: &str, payload: &Value) {
        self.roll(now);
        let Some((k, source, id)) = device(kind, payload) else {
            return;
        };
        let tag: Tag = Sha256::new()
            .chain_update(self.salt)
            .chain_update(source.as_bytes())
            .chain_update([0])
            .chain_update(id.as_bytes())
            .finalize()[..16]
            .try_into()
            .unwrap();
        if self.this_hour.len() >= MAX_DEVICES && !self.this_hour.contains_key(&tag) {
            return;
        }
        self.this_minute.insert(tag, k);
        self.this_hour.insert(tag, k);
    }

    pub fn counts(&mut self, now: u64) -> Counts {
        self.roll(now);
        let mut c = Counts::default();
        for k in self.this_minute.values() {
            c.minute[*k as usize] += 1;
        }
        for (t, k) in &self.this_hour {
            c.hour[*k as usize] += 1;
            if self.earlier_today.contains(t) {
                c.seen_earlier_today += 1;
            } else {
                c.new_this_hour += 1;
            }
        }
        c
    }

    /// Distinct devices per kind in each finished minute of the last hour, oldest first (as of the
    /// last `observe` or `counts`).
    pub fn history(&self) -> &VecDeque<PerKind> {
        &self.history
    }

    /// Devices per kind summed into each hour of the UTC day (0…23), from the hours that have
    /// finished so far. Counts only; the current, unfinished hour is not in it yet.
    pub fn hourly_profile(&self) -> &[PerKind; 24] {
        &self.hourly
    }

    /// Devices per kind summed into each season ([`SEASONS`]), from the hours that have finished so
    /// far. Counts only; fills in only on a receiver left running across months.
    pub fn seasonal_profile(&self) -> &[PerKind; 4] {
        &self.seasonal
    }

    /// The `presence` event payload: the minute that just finished and this hour, per kind (kinds
    /// with nothing heard are left out), plus new / earlier today. Numbers only.
    pub fn minute_report(&mut self, now: u64) -> Value {
        let c = self.counts(now);
        let last = self.history.back().copied().unwrap_or_default();
        let mut m = Map::new();
        for k in Kind::ALL {
            let (a, b) = (last[k as usize], c.hour[k as usize]);
            if a + b > 0 {
                m.insert(format!("minute_{}", k.key()), a.into());
                m.insert(format!("hour_{}", k.key()), b.into());
            }
        }
        m.insert("new_this_hour".into(), c.new_this_hour.into());
        m.insert("seen_earlier_today".into(), c.seen_earlier_today.into());
        Value::Object(m)
    }

    /// Closes the windows `now` has left; a clock that steps back keeps the current windows.
    fn roll(&mut self, now: u64) {
        let minute = now / 60;
        if minute <= self.minute {
            return;
        }
        let mut done = PerKind::default();
        for k in self.this_minute.values() {
            done[*k as usize] += 1;
        }
        self.history.push_back(done);
        let skipped = (minute - self.minute - 1).min(HISTORY_MINUTES as u64);
        self.history
            .extend(std::iter::repeat_n(PerKind::default(), skipped as usize));
        while self.history.len() > HISTORY_MINUTES {
            self.history.pop_front();
        }
        self.minute = minute;
        self.this_minute = HashMap::new();
        if now / 3600 != self.hour {
            // Add the finished hour's distinct devices to its hour-of-day and season slots before
            // they are drained.
            let slot = (self.hour % 24) as usize;
            let season = season(self.hour / 24);
            for k in self.this_hour.values() {
                self.hourly[slot][*k as usize] = self.hourly[slot][*k as usize].saturating_add(1);
                self.seasonal[season][*k as usize] = self.seasonal[season][*k as usize].saturating_add(1);
            }
            self.hour = now / 3600;
            let room = MAX_DEVICES.saturating_sub(self.earlier_today.len());
            self.earlier_today
                .extend(std::mem::take(&mut self.this_hour).into_keys().take(room));
        }
        if now / 86_400 != self.day {
            self.day = now / 86_400;
            self.earlier_today = HashSet::new();
            self.salt = (self.new_salt)();
        }
    }
}

/// The device a decoded event came from: (kind, source, ID). Never leaves this module.
fn device(kind: &str, p: &Value) -> Option<(Kind, String, String)> {
    match kind {
        "ism" => {
            let proto = p["protocol"].as_str()?;
            let id = p["id"].as_str().filter(|s| !s.is_empty())?;
            let v = &p["values"];
            // Tyre sensors are the ISM decoder's `tpms_…` protocols.
            let k = if proto.starts_with("tpms_") {
                Kind::Tpms
            } else if v.get("temperature_c").is_some() || v.get("humidity").is_some() {
                Kind::Weather
            } else {
                Kind::OtherIsm
            };
            Some((k, format!("ism/{proto}"), id.into()))
        }
        "ais" => {
            let mmsi = p["mmsi"].as_u64().filter(|m| *m != 0)?;
            Some((Kind::Ship, "ais".into(), mmsi.to_string()))
        }
        "aircraft" if p["gone"] != true => {
            let icao = p["icao"].as_str().filter(|s| !s.is_empty())?;
            Some((Kind::Aircraft, "adsb".into(), icao.into()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// A salt source giving 0x01…, 0x02…, … so salt changes are visible.
    fn counter() -> (Presence, Arc<AtomicU8>) {
        let n = Arc::new(AtomicU8::new(0));
        let m = n.clone();
        let p = Presence::new(
            T0,
            Box::new(move || [m.fetch_add(1, Ordering::Relaxed) + 1; 32]),
        );
        (p, n)
    }

    /// 2026-12-11 00:00:00 UTC.
    const T0: u64 = 1_796_947_200;

    fn ism(proto: &str, id: &str, values: Value) -> Value {
        json!({ "protocol": proto, "id": id, "values": values, "rssi_db": -40.0 })
    }

    fn weather(id: &str) -> Value {
        ism("alecto_v3", id, json!({ "temperature_c": 21.5 }))
    }

    #[test]
    fn same_id_within_a_day_counts_once() {
        let (mut p, _) = counter();
        for s in [0, 10, 20, 30] {
            p.observe(T0 + 3600 + s, "ism", &weather("42"));
        }
        let c = p.counts(T0 + 3600 + 40);
        assert_eq!(c.minute[Kind::Weather as usize], 1);
        assert_eq!(c.hour[Kind::Weather as usize], 1);
        // Heard again two hours later: still one device today, now "seen earlier".
        p.observe(T0 + 3 * 3600, "ism", &weather("42"));
        let c = p.counts(T0 + 3 * 3600);
        assert_eq!((c.new_this_hour, c.seen_earlier_today), (0, 1));
        // A second device that hour is new.
        p.observe(T0 + 3 * 3600 + 5, "ism", &weather("43"));
        let c = p.counts(T0 + 3 * 3600 + 5);
        assert_eq!((c.new_this_hour, c.seen_earlier_today), (1, 1));
    }

    #[test]
    fn salt_changes_at_utc_midnight_and_unlinks_ids() {
        let (mut p, salts) = counter();
        p.observe(T0 + 86_000, "ism", &weather("42"));
        let before: Vec<Tag> = p.this_hour.keys().copied().collect();
        assert_eq!(salts.load(Ordering::Relaxed), 1);
        p.observe(T0 + 86_400 + 1, "ism", &weather("42"));
        assert_eq!(salts.load(Ordering::Relaxed), 2, "new salt after midnight");
        let after: Vec<Tag> = p.this_hour.keys().copied().collect();
        assert_eq!((before.len(), after.len()), (1, 1));
        assert_ne!(before, after, "same ID must hash differently on a new day");
        assert!(p.earlier_today.is_empty(), "yesterday's hashes are gone");
        let c = p.counts(T0 + 86_400 + 2);
        assert_eq!((c.new_this_hour, c.seen_earlier_today), (1, 0));
    }

    #[test]
    fn windows_roll_and_drop_old_hashes() {
        let (mut p, _) = counter();
        p.observe(T0 + 5, "ism", &weather("1"));
        p.observe(T0 + 6, "ais", &json!({ "mmsi": 219000001 }));
        assert_eq!(p.this_minute.len(), 2);
        // Next minute: the minute set is emptied, its counts go to the history.
        let c = p.counts(T0 + 65);
        assert_eq!(c.minute, PerKind::default());
        assert_eq!(c.hour[Kind::Ship as usize], 1);
        assert!(p.this_minute.is_empty());
        assert_eq!(p.history().back().unwrap()[Kind::Ship as usize], 1);
        // Next hour: the hour set moves to "earlier today", the history keeps 60 minutes.
        let c = p.counts(T0 + 3600 + 1);
        assert_eq!(c.hour, PerKind::default());
        assert!(p.this_hour.is_empty());
        assert_eq!(p.earlier_today.len(), 2);
        assert_eq!(p.history().len(), HISTORY_MINUTES);
        // A clock stepping back keeps the windows.
        p.observe(T0 + 3600 - 100, "ism", &weather("9"));
        assert_eq!(p.counts(T0 + 3600 + 2).hour[Kind::Weather as usize], 1);
    }

    #[test]
    fn counts_by_kind() {
        let (mut p, _) = counter();
        let t = T0 + 100;
        p.observe(t, "ism", &weather("1"));
        p.observe(
            t,
            "ism",
            &ism("conrad_pool", "0033", json!({ "temperature_c": 28.1 })),
        );
        p.observe(t, "ism", &ism("newkaku", "0123456", json!({})));
        p.observe(t, "ism", &ism("ev1527", "A5C3E", json!({})));
        p.observe(t, "ism", &ism("ev1527", "A5C3E", json!({}))); // a repeat
        p.observe(
            t,
            "ism",
            &ism("tpms_x", "DEADBEEF", json!({ "pressure_kpa": 230 })),
        );
        p.observe(t, "ais", &json!({ "mmsi": 219000001 }));
        p.observe(t, "aircraft", &json!({ "icao": "4B1805" }));
        p.observe(t, "aircraft", &json!({ "icao": "45AC2D", "gone": true }));
        p.observe(t, "ism_raw", &json!({ "pulses_us": [1, 2] }));
        p.observe(t, "aprs", &json!({ "from": "OZ1ABC" }));
        let c = p.counts(t);
        assert_eq!(c.minute, [1, 2, 2, 1, 1]);
        assert_eq!(c.hour, c.minute);
        // Same ID from two protocols is two devices.
        p.observe(t, "ism", &ism("newkaku", "A5C3E", json!({})));
        assert_eq!(p.counts(t).hour[Kind::OtherIsm as usize], 3);
        // A weather station that reports air pressure is not a tyre.
        p.observe(t, "ism", &ism("baro_x", "77", json!({ "pressure_kpa": 101.3, "temperature_c": 4.0 })));
        assert_eq!(p.counts(t).hour[Kind::Weather as usize], 3);
    }

    #[test]
    fn hour_of_day_profile_fills_as_hours_finish() {
        let (mut p, _) = counter();
        // Two weather devices in hour 0 (T0 is 00:00 UTC), then an event in hour 1 rolls hour 0.
        p.observe(T0 + 10, "ism", &weather("1"));
        p.observe(T0 + 20, "ism", &weather("2"));
        p.observe(T0 + 3700, "ais", &json!({ "mmsi": 219000001 }));
        assert_eq!(p.hourly_profile()[0][Kind::Weather as usize], 2);
        // Hour 1 has not finished, so its ship is not in the profile yet.
        assert_eq!(p.hourly_profile()[1][Kind::Ship as usize], 0);
        // An event in hour 2 finishes hour 1: its one ship lands in slot 1.
        p.observe(T0 + 7300, "ism", &weather("3"));
        assert_eq!(p.hourly_profile()[1][Kind::Ship as usize], 1);
        assert_eq!(p.hourly_profile()[0][Kind::Weather as usize], 2);
    }

    #[test]
    fn months_and_seasons_map_correctly() {
        assert_eq!(month_of(0), 1); // the epoch day is in January
        assert_eq!((season(0), season(T0 / 86_400)), (0, 0)); // January and T0's December both winter
        // A midsummer timestamp (month 7), to check a non-winter season.
        let jul = 1_782_950_400_u64 / 86_400;
        assert_eq!((month_of(jul), season(jul)), (7, 2));
    }

    #[test]
    fn season_profile_fills_as_hours_finish() {
        let (mut p, _) = counter();
        // Two weather devices in the first hour (December, T0), then an event in the next hour rolls
        // it: the two devices land in the Dec–Feb season slot.
        p.observe(T0 + 10, "ism", &weather("1"));
        p.observe(T0 + 20, "ism", &weather("2"));
        p.observe(T0 + 3700, "ais", &json!({ "mmsi": 219000001 }));
        assert_eq!(p.seasonal_profile()[0][Kind::Weather as usize], 2);
        assert_eq!(p.seasonal_profile()[2][Kind::Weather as usize], 0); // nothing in summer
    }

    #[test]
    fn a_crowd_is_capped_per_window() {
        let (mut p, _) = counter();
        for i in 0..MAX_DEVICES + 10 {
            p.observe(T0 + 10, "ais", &json!({ "mmsi": 200_000_000 + i }));
        }
        assert_eq!(p.this_hour.len(), MAX_DEVICES);
        p.observe(T0 + 3601, "ais", &json!({ "mmsi": 1 }));
        assert_eq!(p.earlier_today.len(), MAX_DEVICES);
    }

    #[test]
    fn report_holds_only_counts() {
        let (mut p, _) = counter();
        p.observe(T0 + 10, "ism", &weather("42"));
        p.observe(T0 + 10, "aircraft", &json!({ "icao": "4B1805" }));
        let r = p.minute_report(T0 + 61);
        assert_eq!(
            r,
            json!({ "minute_weather": 1, "hour_weather": 1, "minute_aircraft": 1, "hour_aircraft": 1,
                    "new_this_hour": 2, "seen_earlier_today": 0 })
        );
        let text = r.to_string();
        assert!(!text.contains("42") && !text.contains("4B1805"), "{text}");
        assert!(r.as_object().unwrap().values().all(Value::is_u64));
    }
}
