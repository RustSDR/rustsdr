//! Bluetooth LE popup spam and floods, from the `ble_device` events of this computer's Bluetooth
//! (each carries the device's hashed `key`, never its address, and the signature fields
//! `sdr_bluetooth::spam` adds: `families`, `payload_hash`, `ibeacon`, `eddystone`). Rolling
//! windows over the last seconds raise:
//! - a family burst: 8 popup adverts of one family (Apple proximity pairing, AirDrop, …, Samsung,
//!   Microsoft Swift Pair, Google Fast Pair) in 10 s from 3 or more devices (Swift Pair: 6 or more,
//!   as Windows PCs and accessories send it often); 25 is high;
//! - one device: 20 popup adverts of one family in 5 s from one device (an earbuds case being
//!   opened does this), medium at most; not for Swift Pair;
//! - the same payload from 3 or more devices, 4 adverts in 10 s: high;
//! - address churn: 40 different devices in 10 s;
//! - one name (3 characters or more) from 4 or more devices with 8 adverts in 10 s; 16 is high;
//! - a cloned iBeacon: one iBeacon identity from 3 or more devices with 4 adverts in 10 s: high;
//! - a beacon flood: 20 different iBeacon or Eddystone senders in 5 s, and 10 Eddystone ones.
//!
//! Rules and thresholds are Air Watch's (MIT, `docs/DETECTIONS.md`), tuned there against real false
//! alarms. Here an "advert" is one `ble_device` event; the operating system may merge repeated
//! adverts of a device, so counts of adverts can come out lower than the air carried, while counts
//! of devices hold. The cooldown and acknowledging are [`crate::alerts`].

use crate::alerts::Level;
use serde_json::Value;
use std::collections::{HashSet, VecDeque};

/// The longest window a rule looks back.
const WINDOW_S: f64 = 10.0;
/// Sightings kept at most (a flood must not grow memory without limit).
const KEEP: usize = 5000;

struct Seen {
    t: f64,
    key: String,
    /// Popup families (the ones that count as spam), with their labels.
    popup: Vec<(String, String)>,
    hash: Option<String>,
    name: Option<String>,
    ibeacon: Option<String>,
    eddystone: bool,
}

/// One rule firing: `rule` (Air Watch's alert type), the cooldown key, level and notice text.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub rule: &'static str,
    pub key: String,
    pub level: Level,
    pub text: String,
}

#[derive(Default)]
pub struct Watch {
    seen: VecDeque<Seen>,
}

/// The alert type per family group, so each vendor's spam is its own alert.
fn rule_of(family: &str) -> &'static str {
    match family {
        f if f.starts_with("apple_") => "ble_apple_spam",
        "samsung" => "ble_samsung_spam",
        "microsoft_swift_pair" => "ble_microsoft_spam",
        "google_fast_pair" => "ble_google_spam",
        _ => "ble_spam",
    }
}

impl Watch {
    /// Adds one `ble_device` event heard at `now` (seconds) and returns the rules it trips.
    pub fn add(&mut self, p: &Value, now: f64) -> Vec<Hit> {
        let Some(key) = p["key"].as_str().or(p["id"].as_str()) else { return Vec::new() };
        let text = |k: &str| p[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let popup = p["families"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["popup"] == true)
            .filter_map(|f| Some((f["family"].as_str()?.to_string(), f["label"].as_str().unwrap_or("").to_string())))
            .collect();
        let s = Seen { t: now, key: key.into(), popup, hash: text("payload_hash"), name: text("name"), ibeacon: text("ibeacon"), eddystone: p["eddystone"] == true };
        while self.seen.front().is_some_and(|x| now - x.t > WINDOW_S) || self.seen.len() >= KEEP {
            self.seen.pop_front();
        }
        self.seen.push_back(s);
        self.check(now)
    }

    /// The rules the newest sighting trips.
    fn check(&self, now: f64) -> Vec<Hit> {
        let Some(new) = self.seen.back() else { return Vec::new() };
        let within = |secs: f64| self.seen.iter().filter(move |x| now - x.t <= secs);
        // Adverts and distinct devices among the sightings that match.
        let count = |secs: f64, f: &dyn Fn(&Seen) -> bool| {
            let (mut n, mut keys) = (0, HashSet::new());
            for x in within(secs).filter(|x| f(x)) {
                n += 1;
                keys.insert(x.key.as_str());
            }
            (n, keys.len())
        };
        let mut out = Vec::new();
        let mut hit = |rule, key: String, level, text: String| out.push(Hit { rule, key, level, text });
        for (family, label) in &new.popup {
            let rule = rule_of(family);
            let swift = family == "microsoft_swift_pair";
            let (n, devices) = count(10.0, &|x| x.popup.iter().any(|(f, _)| f == family));
            if n >= 8 && devices >= if swift { 6 } else { 3 } {
                let level = if n >= 25 { Level::High } else { Level::Medium };
                hit(rule, format!("{rule} {family}"), level, format!("{label} popup spam: {n} adverts from {devices} devices in 10 s"));
            } else if !swift {
                let (n, _) = count(5.0, &|x| x.key == new.key && x.popup.iter().any(|(f, _)| f == family));
                if n >= 20 {
                    hit(rule, format!("{rule} {family} one"), Level::Medium, format!("{label}: {n} adverts in 5 s from one device (a device pairing, or a spammer; check it)"));
                }
            }
        }
        if let Some(h) = &new.hash {
            let (n, devices) = count(10.0, &|x| x.hash.as_ref() == Some(h));
            if n >= 4 && devices >= 3 {
                hit("ble_payload_replay", format!("ble_payload_replay {h}"), Level::High, format!("The same Bluetooth advert from {devices} devices ({n} in 10 s): one sender changing its address"));
            }
        }
        let (_, devices) = count(10.0, &|_| true);
        if devices >= 40 {
            hit("ble_address_churn", "ble_address_churn".into(), Level::Medium, format!("{devices} different Bluetooth devices in 10 s: addresses changing fast"));
        }
        if let Some(name) = new.name.as_ref().filter(|n| n.chars().count() >= 3) {
            let (n, devices) = count(10.0, &|x| x.name.as_ref() == Some(name));
            if n >= 8 && devices >= 4 {
                let level = if n >= 16 { Level::High } else { Level::Medium };
                hit("ble_name_spoof", format!("ble_name_spoof {name}"), level, format!("The name \u{201c}{name}\u{201d} from {devices} devices ({n} adverts in 10 s)"));
            }
        }
        // shortcut: a clone is the same UUID, major and minor (Air Watch keys on the UUID alone, which flags a venue's many beacons); key on the UUID if clones vary major/minor.
        if let Some(b) = &new.ibeacon {
            let (n, devices) = count(10.0, &|x| x.ibeacon.as_ref() == Some(b));
            if n >= 4 && devices >= 3 {
                hit("ble_ibeacon_clone", format!("ble_ibeacon_clone {b}"), Level::High, format!("One iBeacon (UUID, major, minor {b}) from {devices} devices: a cloned beacon"));
            }
        }
        if new.ibeacon.is_some() || new.eddystone {
            let (_, beacons) = count(5.0, &|x| x.ibeacon.is_some() || x.eddystone);
            if beacons >= 20 {
                hit("ble_beacon_flood", "ble_beacon_flood".into(), Level::Medium, format!("{beacons} different iBeacon or Eddystone senders in 5 s: a beacon flood"));
            }
            let (_, eddy) = count(5.0, &|x| x.eddystone);
            if new.eddystone && eddy >= 10 {
                hit("ble_eddystone_spam", "ble_eddystone_spam".into(), Level::Medium, format!("{eddy} different Eddystone senders in 5 s"));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn advert(key: &str, family: Option<(&str, bool)>, hash: &str) -> Value {
        let families = family.map_or(json!([]), |(f, popup)| json!([{ "family": f, "label": f, "popup": popup }]));
        json!({ "key": key, "families": families, "payload_hash": hash })
    }

    /// Feeds adverts 0.1 s apart and returns every rule that fired.
    fn feed(w: &mut Watch, adverts: impl IntoIterator<Item = Value>) -> Vec<Hit> {
        adverts.into_iter().enumerate().flat_map(|(i, a)| w.add(&a, i as f64 * 0.1)).collect()
    }

    fn rules(h: &[Hit]) -> Vec<(&'static str, Level)> {
        let mut v: Vec<_> = h.iter().map(|h| (h.rule, h.level)).collect();
        v.dedup();
        v
    }

    #[test]
    fn family_burst_from_rotating_addresses() {
        // A spammer: AirDrop adverts from a new address each time, each payload different.
        let mut w = Watch::default();
        let hits = feed(&mut w, (0..30).map(|i| advert(&format!("k{i}"), Some(("apple_airdrop", true)), &format!("h{i}"))));
        assert_eq!(rules(&hits), [("ble_apple_spam", Level::Medium), ("ble_apple_spam", Level::High)]);
        assert!(hits.iter().all(|h| !h.text.contains("k1")), "no device key in a notice");
    }

    #[test]
    fn swift_pair_needs_six_devices() {
        let mut w = Watch::default();
        // Three Windows PCs sending Swift Pair often: no alert (Air Watch's live false positive).
        let hits = feed(&mut w, (0..100).map(|i| advert(&format!("pc{}", i % 3), Some(("microsoft_swift_pair", true)), &format!("pc{}", i % 3))));
        assert!(hits.iter().all(|h| h.rule != "ble_microsoft_spam"), "{hits:?}");
        let mut w = Watch::default();
        let hits = feed(&mut w, (0..12).map(|i| advert(&format!("k{i}"), Some(("microsoft_swift_pair", true)), &format!("h{i}"))));
        assert!(hits.iter().any(|h| h.rule == "ble_microsoft_spam" && h.level == Level::Medium));
    }

    #[test]
    fn one_airpods_case_stays_medium() {
        let mut w = Watch::default();
        let hits = feed(&mut w, (0..60).map(|_| advert("case", Some(("apple_proximity_pairing", true)), "same")));
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|h| h.rule == "ble_apple_spam" && h.level == Level::Medium && h.key.ends_with(" one")), "{hits:?}");
    }

    #[test]
    fn payload_replay_name_and_beacons() {
        let mut w = Watch::default();
        let hits = feed(&mut w, (0..4).map(|i| advert(&format!("k{i}"), None, "replayed")));
        assert_eq!(rules(&hits), [("ble_payload_replay", Level::High)]);

        let mut w = Watch::default();
        let named = |i: usize| json!({ "key": format!("k{}", i % 4), "name": "Free WiFi", "payload_hash": format!("h{i}") });
        let hits = feed(&mut w, (0..16).map(named));
        assert_eq!(rules(&hits), [("ble_name_spoof", Level::Medium), ("ble_name_spoof", Level::High)]);
        // A short name is not counted.
        let mut w = Watch::default();
        assert!(feed(&mut w, (0..16).map(|i| json!({ "key": format!("k{i}"), "name": "TV" }))).is_empty());

        let mut w = Watch::default();
        let beacon = |i: usize| json!({ "key": format!("k{}", i % 3), "ibeacon": "aa 1 2", "payload_hash": format!("h{i}") });
        assert_eq!(rules(&feed(&mut w, (0..4).map(beacon))), [("ble_ibeacon_clone", Level::High)]);
        // A venue's beacons, each its own identity: not a clone.
        let mut w = Watch::default();
        assert!(feed(&mut w, (0..6).map(|i| json!({ "key": format!("k{i}"), "ibeacon": format!("aa 1 {i}") }))).is_empty());

        let mut w = Watch::default();
        let eddy = |i: usize| json!({ "key": format!("k{i}"), "eddystone": true, "payload_hash": format!("h{i}") });
        let hits = feed(&mut w, (0..20).map(eddy));
        assert_eq!(rules(&hits), [("ble_eddystone_spam", Level::Medium), ("ble_beacon_flood", Level::Medium), ("ble_eddystone_spam", Level::Medium)]);
    }

    #[test]
    fn churn_and_window() {
        let mut w = Watch::default();
        let hits = feed(&mut w, (0..40).map(|i| json!({ "key": format!("k{i}") })));
        assert_eq!(rules(&hits), [("ble_address_churn", Level::Medium)]);
        // Sightings older than the window drop out: 40 devices over a minute is not churn.
        let mut w = Watch::default();
        let hits: Vec<Hit> = (0..40).flat_map(|i| w.add(&json!({ "key": format!("k{i}") }), i as f64 * 1.5)).collect();
        assert!(hits.is_empty());
        // Adverts without a key are ignored.
        assert!(w.add(&json!({ "name": "x" }), 0.0).is_empty());
    }
}
