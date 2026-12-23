//! Where heard: for each decoded fixed station (GSM and TETRA cells, repeaters the digital-voice
//! survey found, VOR beacons, weather sensors and meters), this station's own position (the GNSS
//! decoder's fix, else the location typed in Settings) where it was heard strongest, drawn on the
//! Map. Only those kinds are kept: never phones, trackers, tyre sensors, remotes or anything else
//! that moves with a person.

use crate::app::App;
use serde_json::Value;
use std::collections::BTreeMap;

/// Stations kept; past it the one heard longest ago goes.
// shortcut: kept in the settings file, so the list stays small; a file of its own if more are wanted.
const MAX: usize = 500;
/// A GNSS fix older than this is not used (the location typed in Settings is).
const FIX_S: f64 = 600.0;

/// Where a fixed station was heard strongest.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Heard {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// The strongest level, dB (as the decoder or receiver measures it).
    pub db: f32,
    /// Unix time it was heard that strong (not every hearing: the settings would be rewritten all the time).
    pub unix: f64,
}

/// The fixed station an event describes, as (key, name); `None` for anything else.
pub(crate) fn fixed_station(kind: &str, p: &Value) -> Option<(String, String)> {
    let s = |k: &str| p[k].as_str().map(str::to_string).or_else(|| p[k].as_u64().map(|v| v.to_string()));
    let cell = |net: &str| {
        let (mcc, mnc) = (s("mcc")?, s("mnc")?);
        let id = s("cid").map_or_else(|| format!("LA {}", s("la").or(s("lac")).unwrap_or_default()), |c| format!("LAC {} CID {c}", s("lac").unwrap_or_default()));
        Some(format!("{net} cell {mcc}-{mnc} {id}"))
    };
    let name = match kind {
        "gsm" | "cell" => cell("GSM")?,
        "tetra_cell" => cell("TETRA")?,
        "vor" => format!("VOR {}", s("ident").filter(|i| !i.is_empty())?),
        "wmbus" | "badger_orion" => {
            if p["crc_ok"] == false {
                return None;
            }
            format!("Meter {} {}", s("manufacturer").or(s("protocol")).unwrap_or_default(), s("id").or(s("meter_id"))?)
        }
        "ism" => {
            let (protocol, values) = (p["protocol"].as_str()?, p["values"].as_object()?);
            // Tyre sensors ride on cars; remotes and tags in pockets.
            if protocol.starts_with("tpms") {
                return None;
            }
            let weather = ["temperature", "humidity", "rain", "wind", "pressure", "uv", "lux"];
            let meter = ["energy", "power_w", "gas", "water", "volume", "consumption"];
            let what = if values.keys().any(|k| weather.iter().any(|w| k.starts_with(w))) {
                "Weather sensor"
            } else if values.keys().any(|k| meter.iter().any(|m| k.starts_with(m))) {
                "Meter"
            } else {
                return None;
            };
            let ch = s("channel").map_or(String::new(), |c| format!(" ch {c}"));
            format!("{what} {protocol} {}{ch}", s("id")?)
        }
        _ => return None,
    };
    Some((format!("{kind}:{name}"), name))
}

/// Notes `db` heard at `pos`: kept when it is the station's strongest. The oldest goes past `MAX`.
pub(crate) fn note(list: &mut BTreeMap<String, Heard>, key: String, name: String, pos: (f64, f64), db: f32, unix: f64) {
    match list.get(&key) {
        Some(h) if db <= h.db => {}
        _ => {
            list.insert(key, Heard { name, lat: pos.0, lon: pos.1, db, unix });
            if list.len() > MAX
                && let Some(old) = list.iter().min_by(|a, b| a.1.unix.total_cmp(&b.1.unix)).map(|(k, _)| k.clone())
            {
                list.remove(&old);
            }
        }
    }
}

impl App {
    /// This station's position: a recent GNSS fix, else the location typed in Settings.
    fn station_position(&self) -> Option<(f64, f64)> {
        let fix = self.rig.dec.stations.get("gnss fix").filter(|s| self.now - s.seen < FIX_S);
        fix.and_then(|s| Some((s.lat?, s.lon?))).or(self.prefs.location)
    }

    /// A decoded event: a fixed station's level noted with this station's position. The level is
    /// the event's own (`rssi_db`, `power_db`), else the decoder's receiver's.
    pub(crate) fn heard_event(&mut self, kind: &str, p: &Value) {
        let Some((key, name)) = fixed_station(kind, p) else { return };
        let Some(pos) = self.station_position() else { return };
        let receiver = self.rig.dec.vfo.and_then(|v| self.rig.channels.iter().find(|c| c.id == v)).map(|c| c.level_db);
        let Some(db) = p["rssi_db"].as_f64().or(p["power_db"].as_f64()).map(|v| v as f32).or(receiver) else { return };
        note(&mut self.prefs.where_heard, key, name, pos, db, super::decoders::unix_now());
    }

    /// Repeaters from the digital-voice survey: carriers heard in two passes or more.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn heard_survey(&mut self, found: &[sdr_session::survey::Found]) {
        let Some(pos) = self.station_position() else { return };
        let now = super::decoders::unix_now();
        for f in found.iter().filter(|f| f.seen >= 2 && !f.what.is_empty()) {
            let code = if f.code.is_empty() { String::new() } else { format!(" {}", f.code) };
            let name = format!("Repeater {} {:.5} MHz{code}", f.what, f.hz / 1e6);
            note(&mut self.prefs.where_heard, format!("survey:{name}"), name, pos, f.peak_db, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_fixed_stations() {
        let gsm = json!({ "mcc": 238, "mnc": 1, "lac": 101, "cid": 2002, "power_db": -40.0 });
        assert_eq!(fixed_station("gsm", &gsm).unwrap().1, "GSM cell 238-1 LAC 101 CID 2002");
        let tetra = json!({ "mcc": 238, "mnc": 9, "la": 12 });
        assert_eq!(fixed_station("tetra_cell", &tetra).unwrap().1, "TETRA cell 238-9 LA 12");
        let weather = json!({ "protocol": "acurite_tower", "id": 1234, "channel": "A", "values": { "temperature_c": 4.2 } });
        assert_eq!(fixed_station("ism", &weather).unwrap().1, "Weather sensor acurite_tower 1234 ch A");
        let meter = json!({ "protocol": "wmbus", "manufacturer": "KAM", "id": "12345678", "crc_ok": true });
        assert_eq!(fixed_station("wmbus", &meter).unwrap().1, "Meter KAM 12345678");
        // Tyre sensors, remotes, Bluetooth, failed checks and people's radios are never kept.
        assert!(fixed_station("ism", &json!({ "protocol": "tpms_toyota", "id": 1, "values": { "temperature_c": 20 } })).is_none());
        assert!(fixed_station("ism", &json!({ "protocol": "nexa", "id": 1, "cmd": "on", "values": {} })).is_none());
        assert!(fixed_station("ble_adv", &json!({ "protocol": "BLE", "id": "device #1", "values": { "temperature_c": 20 } })).is_none());
        assert!(fixed_station("wmbus", &json!({ "id": "1", "crc_ok": false })).is_none());
        assert!(fixed_station("digital", &json!({ "protocol": "DMR", "src": 2380001 })).is_none());
        assert!(fixed_station("gsm", &json!({ "lac": 1 })).is_none());
    }

    #[test]
    fn strongest_position_is_kept() {
        let mut l = BTreeMap::new();
        note(&mut l, "k".into(), "A".into(), (55.0, 12.0), -60.0, 1.0);
        note(&mut l, "k".into(), "A".into(), (55.1, 12.1), -40.0, 2.0);
        note(&mut l, "k".into(), "A".into(), (55.2, 12.2), -70.0, 3.0);
        let h = &l["k"];
        assert_eq!((h.lat, h.lon, h.db, h.unix), (55.1, 12.1, -40.0, 2.0));
        for i in 0..MAX + 5 {
            note(&mut l, format!("n{i}"), "B".into(), (0.0, 0.0), -50.0, 10.0 + i as f64);
        }
        assert_eq!(l.len(), MAX);
        assert!(!l.contains_key("k") && !l.contains_key("n4") && l.contains_key("n5"));
    }
}
