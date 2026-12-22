//! What a Bluetooth LE advertisement says about its device: a type with a confidence, the maker,
//! and whether it is a finder tag (AirTag and other Find My tags, Tile, SmartTag, Google Find My
//! Device tags, Chipolo) and if it says it is away from its owner. From the Bluetooth SIG's
//! assigned numbers and the trackers' published unwanted-tracking advertisement formats.

use std::collections::HashMap;

/// The parts of an advertisement classification needs.
#[derive(Default, Debug, Clone)]
pub struct Advert {
    pub name: Option<String>,
    /// 16-bit service UUIDs listed or carrying service data.
    pub services: Vec<u16>,
    /// Service data by 16-bit UUID.
    pub service_data: HashMap<u16, Vec<u8>>,
    /// Manufacturer data by company id.
    pub manufacturer: HashMap<u16, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    /// Phone, Computer, Audio, Wearable, Cycling, Health, Input, TV, Tracker, Drone, Smart home,
    /// Sensor, Car, Tool, or "Unknown".
    pub kind: &'static str,
    /// "High", "Medium" or "Low".
    pub confidence: &'static str,
    /// Why, in a few words ("Find My advert", "name contains Watch").
    pub why: String,
    /// The maker from the company id, if known.
    pub maker: Option<&'static str>,
    /// A finder tag: its system ("Find My", "Tile", "SmartTag", "Google Find My Device", "Chipolo").
    pub tracker: Option<&'static str>,
    /// The tag says it is away from its owner (Find My full key, Google unwanted-tracking mode);
    /// `None` when the system does not say.
    pub separated: Option<bool>,
}

/// Company identifiers (Bluetooth SIG assigned numbers) of common makers.
const COMPANIES: &[(u16, &str)] = &[
    (0x0006, "Microsoft"),
    (0x000F, "Broadcom"),
    (0x0059, "Nordic Semiconductor"),
    (0x004C, "Apple"),
    (0x0075, "Samsung"),
    (0x0087, "Garmin"),
    (0x009E, "Bose"),
    (0x00E0, "Google"),
    (0x012D, "Sony"),
    (0x0157, "Huami (Amazfit)"),
    (0x038F, "Xiaomi"),
    (0x0499, "Ruuvi"),
];

pub fn company(id: u16) -> Option<&'static str> {
    COMPANIES.iter().find(|c| c.0 == id).map(|c| c.1)
}

/// 16-bit service UUIDs that name a device type (GATT services and member UUIDs).
const SERVICES: &[(u16, &str, &str)] = &[
    (0xFFFA, "Drone", "Remote ID"),
    (0x180D, "Wearable", "heart rate service"),
    (0x1814, "Wearable", "running speed service"),
    (0x1816, "Cycling", "cycling speed and cadence service"),
    (0x1818, "Cycling", "cycling power service"),
    (0x1826, "Cycling", "fitness machine service"),
    (0x1808, "Health", "glucose service"),
    (0x1809, "Health", "thermometer service"),
    (0x1810, "Health", "blood pressure service"),
    (0x181D, "Health", "weight scale service"),
    (0x1812, "Input", "keyboard/mouse (HID) service"),
    (0x184E, "Audio", "LE Audio service"),
    (0x1850, "Audio", "LE Audio service"),
    (0x181A, "Sensor", "environmental sensing service"),
    (0xFE95, "Sensor", "Xiaomi home sensor"),
    (0x1827, "Smart home", "Bluetooth mesh"),
    (0x1828, "Smart home", "Bluetooth mesh"),
    (0xFFF6, "Smart home", "Matter setup"),
    (0xFE2C, "Audio", "Fast Pair accessory"),
];

/// Lower-case name fragments and the type they suggest.
const NAMES: &[(&str, &str)] = &[
    ("iphone", "Phone"),
    ("galaxy s", "Phone"),
    ("galaxy a", "Phone"),
    ("pixel", "Phone"),
    ("phone", "Phone"),
    ("macbook", "Computer"),
    ("imac", "Computer"),
    ("laptop", "Computer"),
    ("airpods", "Audio"),
    ("buds", "Audio"),
    ("beats", "Audio"),
    ("jbl", "Audio"),
    ("bose", "Audio"),
    ("wh-1000", "Audio"),
    ("wf-1000", "Audio"),
    ("headphone", "Audio"),
    ("speaker", "Audio"),
    ("soundbar", "Audio"),
    ("watch", "Wearable"),
    ("band", "Wearable"),
    ("fitbit", "Wearable"),
    ("garmin", "Wearable"),
    ("amazfit", "Wearable"),
    ("[tv]", "TV"),
    ("bravia", "TV"),
    (" tv", "TV"),
    ("keyboard", "Input"),
    ("mouse", "Input"),
    ("tesla", "Car"),
    ("flipper", "Tool"),
    ("hc-05", "Tool"),
    ("hc-06", "Tool"),
    ("tile", "Tracker"),
    ("smarttag", "Tracker"),
    ("chipolo", "Tracker"),
];

pub fn classify(a: &Advert) -> Class {
    let maker = a.manufacturer.keys().find_map(|c| company(*c));
    let class = |kind, confidence, why: &str| Class { kind, confidence, why: why.into(), maker, tracker: None, separated: None };
    let tag = |system, separated, why: &str| Class { tracker: Some(system), separated, ..class("Tracker", "High", why) };
    let has = |u: u16| a.services.contains(&u) || a.service_data.contains_key(&u);

    // Finder tags first: they matter most and say so plainly.
    if let Some(d) = a.manufacturer.get(&0x004C)
        && d.first() == Some(&0x12)
    {
        // Find My: a short advert near its owner, the full 25-byte public key when away.
        let away = d.get(1).map(|&len| len >= 0x19);
        return tag("Find My", away, if away == Some(true) { "Find My advert, away from its owner" } else { "Find My advert" });
    }
    if has(0xFEED) || has(0xFEEC) {
        return tag("Tile", None, "Tile service");
    }
    if has(0xFD5A) {
        return tag("SmartTag", None, "Samsung offline-finding service");
    }
    if let Some(d) = a.service_data.get(&0xFEAA)
        && matches!(d.first(), Some(0x40 | 0x41))
    {
        // Find My Device Network frames: 0x41 is the unwanted-tracking-protection mode.
        return tag("Google Find My Device", Some(d[0] == 0x41), "Find My Device Network frame");
    }
    if has(0xFE33) {
        return tag("Chipolo", None, "Chipolo service");
    }
    for &(u, kind, why) in SERVICES {
        if has(u) {
            return class(kind, "High", why);
        }
    }
    if let Some(d) = a.manufacturer.get(&0x004C) {
        // Apple's continuity advert types.
        match d.first() {
            Some(0x07) => return class("Audio", "High", "Apple proximity pairing (AirPods, Beats)"),
            Some(0x09) => return class("TV", "Medium", "AirPlay target"),
            Some(0x10 | 0x0C | 0x0F) => return class("Phone", "Medium", "Apple nearby/handoff advert (iPhone, iPad, Mac)"),
            _ => {}
        }
    }
    if a.manufacturer.contains_key(&0x0006) {
        return class("Computer", "Medium", "Microsoft advert (Windows PC, Swift Pair)");
    }
    if let Some(n) = &a.name {
        let lower = format!(" {}", n.to_lowercase());
        if let Some(&(frag, kind)) = NAMES.iter().find(|(f, _)| lower.contains(f)) {
            if kind == "Tracker" {
                return Class { tracker: Some("name"), ..class(kind, "Low", &format!("name contains {}", frag.trim())) };
            }
            let conf = if kind == "Tool" && frag == "flipper" { "High" } else { "Low" };
            return class(kind, conf, &format!("name contains {}", frag.trim()));
        }
    }
    match maker {
        Some("Garmin" | "Huami (Amazfit)") => class("Wearable", "Medium", "maker"),
        Some("Bose" | "Sony") => class("Audio", "Low", "maker"),
        Some("Ruuvi" | "Xiaomi") => class("Sensor", "Low", "maker"),
        Some("Samsung" | "Google" | "Apple") => class("Phone", "Low", "maker"),
        _ => class("Unknown", "Low", "nothing telling in the advert"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mfr(c: u16, d: &[u8]) -> Advert {
        Advert { manufacturer: [(c, d.to_vec())].into(), ..Default::default() }
    }

    #[test]
    fn finder_tags() {
        let away = classify(&mfr(0x004C, &[0x12, 0x19, 0x10]));
        assert_eq!((away.kind, away.tracker, away.separated), ("Tracker", Some("Find My"), Some(true)));
        assert_eq!(classify(&mfr(0x004C, &[0x12, 0x02, 0x00])).separated, Some(false));
        let tile = classify(&Advert { services: vec![0xFEED], ..Default::default() });
        assert_eq!(tile.tracker, Some("Tile"));
        let g = classify(&Advert { service_data: [(0xFEAA, vec![0x41, 1, 2])].into(), ..Default::default() });
        assert_eq!((g.tracker, g.separated), (Some("Google Find My Device"), Some(true)));
        // An Eddystone beacon on the same UUID is not a tag.
        let eddy = classify(&Advert { service_data: [(0xFEAA, vec![0x10, 0])].into(), ..Default::default() });
        assert_eq!(eddy.tracker, None);
        assert_eq!(classify(&Advert { services: vec![0xFD5A], ..Default::default() }).tracker, Some("SmartTag"));
    }

    #[test]
    fn types_by_service_maker_and_name() {
        let hr = classify(&Advert { services: vec![0x180F, 0x180D], ..Default::default() });
        assert_eq!((hr.kind, hr.confidence), ("Wearable", "High"));
        let pods = classify(&mfr(0x004C, &[0x07, 0x19]));
        assert_eq!((pods.kind, pods.maker), ("Audio", Some("Apple")));
        let named = classify(&Advert { name: Some("Lars's iPhone".into()), ..Default::default() });
        assert_eq!((named.kind, named.confidence), ("Phone", "Low"));
        assert_eq!(classify(&Advert { name: Some("Flipper Abc".into()), ..Default::default() }).confidence, "High");
        assert_eq!(classify(&Advert::default()).kind, "Unknown");
        assert_eq!(classify(&mfr(0x0087, &[1])).kind, "Wearable");
    }
}
