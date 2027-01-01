//! What one advertisement says for the popup-spam and flood watch: its popup families (by company
//! and Apple advert type), a hash of its payload without the address, an iBeacon identity and
//! whether it is an Eddystone beacon. The rules over time are in `sdr_session::blespam`.
//!
//! The families and the payload hash are ported from Air Watch, `airwatch/ble/signatures.py`
//! (<https://github.com/Amarprojunior125/airwatch>, MIT): Copyright (c) 2026 Air Watch
//! contributors. Permission is hereby granted, free of charge, to any person obtaining a copy of
//! this software and associated documentation files (the "Software"), to deal in the Software
//! without restriction, including without limitation the rights to use, copy, modify, merge,
//! publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to
//! whom the Software is furnished to do so, subject to the following conditions: The above
//! copyright notice and this permission notice shall be included in all copies or substantial
//! portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
//! EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR
//! A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE
//! LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
//! IN THE SOFTWARE.

use crate::classify::Advert;
use serde_json::{Value, json};

const APPLE: u16 = 0x004C;
const EDDYSTONE: u16 = 0xFEAA;
const FAST_PAIR: u16 = 0xFE2C;

/// Apple advert types: family, label, and whether it raises a popup on a nearby phone.
const APPLE_TYPES: &[(u8, &str, &str, bool)] = &[
    (0x02, "apple_ibeacon", "Apple iBeacon", false),
    (0x05, "apple_airdrop", "Apple AirDrop", true),
    (0x07, "apple_proximity_pairing", "Apple proximity pairing", true),
    (0x09, "apple_airplay", "Apple AirPlay", true),
    (0x0B, "apple_magic_switch", "Apple Magic Switch", true),
    (0x0C, "apple_handoff", "Apple Handoff", true),
    (0x0D, "apple_device_action", "Apple device action", true),
    (0x0E, "apple_tethering_target", "Apple tethering target", true),
    (0x0F, "apple_tethering_source", "Apple tethering source", true),
    (0x10, "apple_nearby_action", "Apple Nearby Action", true),
    (0x12, "apple_findmy", "Apple Find My", false),
];

/// The families an advert belongs to, as `{family, label, popup}`.
pub fn families(a: &Advert) -> Vec<Value> {
    let mut out = Vec::new();
    let mut add = |family: &str, label: &str, popup: bool| out.push(json!({ "family": family, "label": label, "popup": popup }));
    if let Some(d) = a.manufacturer.get(&APPLE) {
        match d.first().and_then(|t| APPLE_TYPES.iter().find(|x| x.0 == *t)) {
            Some(&(_, family, label, popup)) => add(family, label, popup),
            None => add("apple_continuity", &d.first().map_or("Apple Continuity".into(), |t| format!("Apple Continuity (type 0x{t:02X})")), true),
        }
    }
    if a.manufacturer.contains_key(&0x0075) {
        add("samsung", "Samsung proximity advertisement", true);
    }
    if a.manufacturer.contains_key(&0x0006) {
        add("microsoft_swift_pair", "Microsoft Swift Pair", true);
    }
    let has = |u: u16| a.services.contains(&u) || a.service_data.contains_key(&u);
    if a.manufacturer.contains_key(&0x00E0) || has(FAST_PAIR) {
        add("google_fast_pair", "Google Fast Pair", true);
    }
    if has(EDDYSTONE) {
        add("eddystone", "Eddystone beacon", false);
    }
    out
}

/// A hash of the advert's maker data, service data, services and lower-case name (never the
/// address or the signal), so one payload replayed from many addresses shows; `None` when empty.
pub fn payload_hash(a: &Advert) -> Option<String> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut sorted = |m: &std::collections::HashMap<u16, Vec<u8>>, tag: u8| {
        let mut v: Vec<_> = m.iter().collect();
        v.sort_by_key(|(k, _)| **k);
        for (k, d) in v {
            parts.push([&[tag][..], &k.to_le_bytes(), d].concat());
        }
    };
    sorted(&a.manufacturer, b'M');
    sorted(&a.service_data, b'S');
    let mut services = a.services.clone();
    services.sort_unstable();
    parts.extend(services.iter().map(|u| [&b"U"[..], &u.to_le_bytes()].concat()));
    if let Some(n) = a.name.as_deref().filter(|n| !n.is_empty()) {
        parts.push([&b"N"[..], n.to_lowercase().as_bytes()].concat());
    }
    if parts.is_empty() {
        return None;
    }
    // FNV-1a, as the device keys.
    let h = parts.join(&b'|').iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01B3));
    Some(format!("{h:016x}"))
}

/// An iBeacon's identity (UUID, major, minor) from Apple's type 0x02 with length 0x15.
pub fn ibeacon(a: &Advert) -> Option<String> {
    let d = a.manufacturer.get(&APPLE).filter(|d| d.len() >= 23 && d[0] == 0x02 && d[1] == 0x15)?;
    let uuid: String = d[2..18].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("{uuid} {} {}", u16::from_be_bytes([d[18], d[19]]), u16::from_be_bytes([d[20], d[21]])))
}

/// Adds `families`, `payload_hash`, `ibeacon` and `eddystone` to a `ble_device` event.
pub fn annotate(p: &mut Value, a: &Advert) {
    let fam = families(a);
    p["eddystone"] = json!(fam.iter().any(|f| f["family"] == "eddystone"));
    p["families"] = Value::Array(fam);
    p["payload_hash"] = json!(payload_hash(a));
    p["ibeacon"] = json!(ibeacon(a));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mfr(c: u16, d: &[u8]) -> Advert {
        Advert { manufacturer: [(c, d.to_vec())].into(), ..Default::default() }
    }

    fn fams(a: &Advert) -> Vec<(String, bool)> {
        families(a).iter().map(|f| (f["family"].as_str().unwrap().to_string(), f["popup"] == true)).collect()
    }

    #[test]
    fn families_by_company_and_apple_type() {
        assert_eq!(fams(&mfr(APPLE, &[0x07, 0x19, 0x01])), [("apple_proximity_pairing".into(), true)]);
        assert_eq!(fams(&mfr(APPLE, &[0x05])), [("apple_airdrop".into(), true)]);
        assert_eq!(fams(&mfr(APPLE, &[0x12, 0x19])), [("apple_findmy".into(), false)]);
        assert_eq!(families(&mfr(APPLE, &[0x42]))[0]["label"], "Apple Continuity (type 0x42)");
        assert_eq!(fams(&mfr(0x0075, &[1])), [("samsung".into(), true)]);
        assert_eq!(fams(&mfr(0x0006, &[3, 0, 0x80])), [("microsoft_swift_pair".into(), true)]);
        assert_eq!(fams(&mfr(0x00E0, &[0])), [("google_fast_pair".into(), true)]);
        let fp = Advert { service_data: [(FAST_PAIR, vec![0x00, 0x01, 0x02])].into(), ..Default::default() };
        assert_eq!(fams(&fp), [("google_fast_pair".into(), true)]);
        let ed = Advert { services: vec![EDDYSTONE], ..Default::default() };
        assert_eq!(fams(&ed), [("eddystone".into(), false)]);
        assert!(families(&mfr(0x0059, &[1])).is_empty());
    }

    #[test]
    fn payload_hash_ignores_order_and_case_not_content() {
        let a = Advert { name: Some("Buds".into()), services: vec![0x180F, 0x1812], manufacturer: [(0x0075, vec![1, 2]), (APPLE, vec![7])].into(), ..Default::default() };
        let b = Advert { name: Some("BUDS".into()), services: vec![0x1812, 0x180F], ..a.clone() };
        assert_eq!(payload_hash(&a), payload_hash(&b));
        let c = Advert { manufacturer: [(0x0075, vec![1, 3]), (APPLE, vec![7])].into(), ..a.clone() };
        assert_ne!(payload_hash(&a), payload_hash(&c));
        assert_eq!(payload_hash(&Advert::default()), None);
    }

    #[test]
    fn ibeacon_identity() {
        let mut d = vec![0x02, 0x15];
        d.extend(1..=16u8);
        d.extend([0x00, 0x07, 0x01, 0x00, 0xC5]);
        let mut p = json!({});
        annotate(&mut p, &mfr(APPLE, &d));
        assert_eq!(p["ibeacon"], "0102030405060708090a0b0c0d0e0f10 7 256");
        assert_eq!(p["families"][0]["family"], "apple_ibeacon");
        assert_eq!((p["eddystone"].as_bool(), p["payload_hash"].as_str().map(str::len)), (Some(false), Some(16)));
        assert_eq!(ibeacon(&mfr(APPLE, &[0x02, 0x15, 1])), None);
    }
}
