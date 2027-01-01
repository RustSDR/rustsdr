//! Home Assistant MQTT discovery for decoded devices: which devices may be sent, their topics,
//! the retained discovery configs (sensors, binary sensors, device triggers, device trackers for
//! aircraft and drones), the value table, the discovery window, allow and deny lists, re-linking
//! after a battery change, and "Forget".
//! Pure: no network and no clock (the caller passes `now` in seconds).
//!
//! Topics: readings as JSON on `<prefix>/<protocol>/<channel>/<id>`, button presses as plain text
//! on `…/action`, a tracker's position as JSON on `…/attributes`, the station's `online`/`offline`
//! (MQTT last will) on `<prefix>/status`, configs on `homeassistant/<component>/<unique_id>/config`.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A silent sensor turns unavailable in Home Assistant after this long.
pub const EXPIRE_AFTER_S: u64 = 3600;
/// How long new devices are announced after switching on (or "Announce new devices").
pub const WINDOW_S: f64 = 30.0 * 60.0;
/// A sent device not heard for this long may be re-linked to a new ID with its protocol and channel.
pub const SILENT_S: f64 = 5.0 * 60.0;

/// One MQTT message. Retained messages (configs, status) go at QoS 1, readings at QoS 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    pub topic: String,
    pub payload: String,
    pub retain: bool,
}

/// A decoded device as Home Assistant will see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// `<protocol>/<channel>/<id>`, each part reduced to `a-z0-9_`.
    pub key: String,
    pub name: String,
    pub manufacturer: String,
    pub model: String,
    /// Readings (numbers, flags, text), keyed as the decoders name them.
    pub values: Map<String, Value>,
    /// A remote's, doorbell's or button's command.
    pub cmd: Option<String>,
    /// An aircraft's or drone's position and facts: a `device_tracker` on Home Assistant's map.
    pub position: Option<Map<String, Value>>,
}

/// Lower-case `a-z0-9`, everything else one `_`; "0" when nothing is left.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_');
    if out.is_empty() { "0".into() } else { out.into() }
}

/// The device an event describes, or `None` when it must not be sent: a failed check, a kind
/// that is not a device decoder, encrypted readings, an event whose decoder gives only a session
/// label (Bluetooth, ANT, nRF24, 868 MHz home automation) without the stable hash `stable_id`, a Bluetooth advert that
/// names nothing (no model, local name or known vendor), and events with neither readings nor a
/// command. Bluetooth adverts also carry their level (`rssi_db`), so a tag or phone shows presence.
/// `ble_device` is the same advert heard by the computer's own Bluetooth adapter.
pub fn device(kind: &str, p: &Value, stable_id: Option<&str>) -> Option<Device> {
    if p["crc_ok"] == false {
        return None;
    }
    let protocol = p["protocol"].as_str()?;
    let ble = matches!(kind, "ble_adv" | "ble_device");
    let model = if ble {
        [&p["model"], &p["name"], &p["company"], &p["maker"]]
            .into_iter()
            .filter_map(Value::as_str)
            .find(|s| !s.is_empty() && !s.starts_with("company 0x"))?
    } else {
        p["model"].as_str().unwrap_or(protocol)
    };
    let mut values = match kind {
        "wmbus" => meter_values(p),
        "ism" | "zwave" | "zigbee" | "ble_adv" | "ble_device" | "ant" | "nrf24" => p["values"].as_object().cloned().unwrap_or_default(),
        // The ORION and home automation decoders put their readings at the top level.
        "badger_orion" => top_level(p, &["volume_gal", "day_start_gal", "leak"]),
        "homeauto" => top_level(p, &HOMEAUTO_KEYS),
        _ => return None,
    };
    if values.get("encrypted") == Some(&Value::Bool(true)) || p["encrypted"] == true && p["decrypted"] != true {
        return None;
    }
    if ble {
        // The computer's adapter names its level `rssi_dbm`.
        for (k, v) in [("rssi_db", &p["rssi_db"]), ("rssi_db", &p["rssi_dbm"]), ("tx_power_dbm", &p["tx_power_dbm"])] {
            if v.is_number() {
                values.insert(k.into(), v.clone());
            }
        }
    }
    values.retain(|_, v| v.is_number() || v.is_boolean() || v.as_str().is_some_and(|s| !s.is_empty()));
    // A Homematic button press is a command, as a 433 MHz remote's.
    let cmd = match p["button"].as_u64() {
        Some(n) if kind == "homeauto" => Some(format!("button {n}{}", if p["long_press"] == true { " long" } else { "" })),
        _ => p["cmd"].as_str().filter(|c| !c.is_empty()).map(str::to_string),
    };
    if values.is_empty() && cmd.is_none() {
        return None;
    }
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    // Only 433/868 MHz devices have a channel switch (others' "channel" is a radio channel); a
    // MySensors node's child sensors, a Homematic actor's channels and a KNX device's group
    // addresses are told apart the same way.
    let ch = match kind {
        "ism" => p["channel"].clone(),
        "nrf24" => p["sensor"].clone(),
        "homeauto" if !p["group"].is_null() => p["group"].clone(),
        "homeauto" => p["channel"].clone(),
        _ => Value::Null,
    };
    let channel = if ch.is_null() { "0".to_string() } else { slug(&text(&ch)) };
    let (id, name) = if ble || matches!(kind, "ant" | "nrf24" | "homeauto") {
        // The event's own "id" is a per-session label; only the salted hash is stable.
        let id = stable_id.filter(|s| !s.is_empty())?.to_string();
        let name = format!("{model} {}", id.chars().take(4).collect::<String>());
        (id, name)
    } else {
        (text(&p["id"]), format!("{model} {}", text(&p["id"])))
    };
    let name = if channel == "0" { name } else { format!("{name} ch {}", text(&ch)) };
    Some(Device {
        key: format!("{}/{channel}/{}", slug(protocol), slug(&id)),
        name,
        manufacturer: p["manufacturer"].as_str().unwrap_or(protocol).to_string(),
        model: model.to_string(),
        values,
        cmd,
        position: None,
    })
}

/// Readings of MAX!, Homematic, KNX RF and PCA 301 devices (`value`: a KNX group's).
const HOMEAUTO_KEYS: [&str; 15] = [
    "battery_low", "window_open", "setpoint_c", "mode", "temperature_c", "on", "valve_pct", "level_pct", "humidity_pct",
    "energy_wh", "energy_kwh", "power_w", "current_ma", "voltage_v", "value",
];

/// The named fields that are present, as readings.
fn top_level(p: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter().filter(|k| !p[**k].is_null()).map(|k| (k.to_string(), p[*k].clone())).collect()
}

/// Drops the empty fields of a tracker's attributes.
fn attrs(v: Value) -> Map<String, Value> {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.retain(|_, v| !v.is_null());
    m
}

/// An aircraft (the ADS-B decoder's `Aircraft` as JSON) as a map tracker, keyed by its ICAO
/// address (public by design); `None` without a position or for a TIS-B track ("~" address,
/// not the aircraft's own). Altitude in ft, speed in kt, heading in degrees.
pub fn aircraft(a: &Value) -> Option<Device> {
    let icao = a["icao"].as_str().filter(|s| !s.is_empty() && !s.starts_with('~'))?;
    let (lat, lon) = (a["lat"].as_f64()?, a["lon"].as_f64()?);
    let values = attrs(json!({ "altitude_ft": a["altitude_ft"], "speed_kt": a["speed_kt"] }));
    let heading = if a["track_deg"].is_null() { &a["heading_deg"] } else { &a["track_deg"] };
    let squawk = a["squawk"].as_u64().map(|s| format!("{s:04}"));
    let position = attrs(json!({ "latitude": lat, "longitude": lon, "altitude": a["altitude_ft"], "speed": a["speed_kt"],
        "heading": heading, "callsign": a["callsign"], "squawk": squawk, "icao": icao }));
    Some(Device {
        key: format!("adsb/0/{}", slug(icao)),
        name: format!("Aircraft {}", icao.to_uppercase()),
        manufacturer: "ADS-B".into(),
        model: "Aircraft".into(),
        values,
        cmd: None,
        position: Some(position),
    })
}

/// A radiosonde (the sonde decoder's frame) as a map tracker, keyed by model and serial (sent for
/// anyone to read); `None` without a serial or a position. Altitude in m, speeds in m/s, and the
/// weather it measures.
pub fn balloon(p: &Value) -> Option<Device> {
    let serial = p["serial"].as_str().filter(|s| !s.is_empty())?;
    let model = p["model"].as_str().unwrap_or("Sonde");
    let (lat, lon) = (p["lat"].as_f64()?, p["lon"].as_f64()?);
    let values = attrs(json!({ "altitude_m": p["alt_m"], "climb_m_s": p["climb_ms"], "temperature_c": p["temperature_c"],
        "humidity_pct": p["humidity_pct"], "pressure_hpa": p["pressure_hpa"], "battery_v": p["battery_v"] }));
    let position = attrs(json!({ "latitude": lat, "longitude": lon, "altitude": p["alt_m"], "speed": p["speed_ms"],
        "climb": p["climb_ms"], "frequency_mhz": p["freq_mhz"], "serial": serial }));
    Some(Device {
        key: format!("sonde/0/{}", slug(&format!("{model} {serial}"))),
        name: format!("{model} {serial}"),
        manufacturer: "Radiosonde".into(),
        model: model.into(),
        values,
        cmd: None,
        position: Some(position),
    })
}

/// A drone (its fields in the drone list, from Remote ID) as a map tracker, keyed by its UAS ID
/// (a serial number or registration, broadcast for exactly this); `None` before its Basic ID or a
/// position. The operator's position goes along only when the drone sent one (the caller rounds it).
pub fn drone(f: &Value) -> Option<Device> {
    let id = f["id"].as_str().filter(|s| !s.is_empty())?;
    let (lat, lon) = (f["lat"].as_f64()?, f["lon"].as_f64()?);
    if lat == 0.0 && lon == 0.0 {
        return None;
    }
    let alt = if f["alt_geo_m"].is_null() { &f["alt_baro_m"] } else { &f["alt_geo_m"] };
    let values = attrs(json!({ "altitude_m": alt, "height_m": f["height_m"], "speed_m_s": f["speed_mps"] }));
    let position = attrs(json!({ "latitude": lat, "longitude": lon, "altitude": alt, "speed": f["speed_mps"], "heading": f["track_deg"],
        "id": id, "ua_type": f["ua_type"], "operator_latitude": f["operator_lat"], "operator_longitude": f["operator_lon"] }));
    Some(Device {
        key: format!("remote_id/0/{}", slug(id)),
        name: format!("Drone {id}"),
        manufacturer: "Remote ID".into(),
        model: f["ua_type"].as_str().unwrap_or("Drone").into(),
        values,
        cmd: None,
        position: Some(position),
    })
}

/// A meter's current readings from its wM-Bus records, as value keys with a unit suffix:
/// "Volume" in m³ → `volume_m3` (`gas_m3` / `water_m3` on gas and water meters), energy in kWh,
/// power in W. Stored, tariff and sub-unit records are left out.
fn meter_values(p: &Value) -> Map<String, Value> {
    let mut m = Map::new();
    let kind = p["device_type"].as_str().unwrap_or("").to_lowercase();
    for r in p["records"].as_array().into_iter().flatten() {
        let (Some(q), Some(v)) = (r["quantity"].as_str(), r["value"].as_f64()) else { continue };
        if r["storage"] != 0 || r["tariff"] != 0 || r["subunit"] != 0 || r["function"] != "instantaneous" {
            continue;
        }
        let (suffix, k) = match r["unit"].as_str().unwrap_or("") {
            "m³" => ("m3", 1.0),
            "m³/h" => ("m3_h", 1.0),
            "Wh" => ("kwh", 1e-3),
            "kWh" => ("kwh", 1.0),
            "MWh" => ("kwh", 1e3),
            "GWh" => ("kwh", 1e6),
            "W" => ("w", 1.0),
            "kW" => ("w", 1e3),
            "MW" => ("w", 1e6),
            "°C" => ("c", 1.0),
            "bar" => ("bar", 1.0),
            _ => continue,
        };
        let mut q = slug(q);
        if q == "volume" && kind.contains("gas") {
            q = "gas".into();
        } else if q == "volume" && kind.contains("water") {
            q = "water".into();
        }
        m.entry(format!("{q}_{suffix}")).or_insert(json!(v * k));
    }
    m
}

/// Unit suffixes of value keys (the convention the app's value words use) → Home Assistant unit and
/// device class. Longer suffixes come before the shorter ones they end in.
const UNITS: [(&str, &str, &str); 50] = [
    ("_ug_m3", "µg/m³", ""),
    ("_bq_m3", "Bq/m³", ""),
    ("_usv_h", "µSv/h", ""),
    ("_msv", "mSv", ""),
    ("_m3_h", "m³/h", "volume_flow_rate"),
    ("_mm_h", "mm/h", "precipitation_intensity"),
    ("_us_cm", "µS/cm", "conductivity"),
    ("_m_s2", "m/s²", ""),
    ("_ms2", "m/s²", ""),
    ("_m_s", "m/s", "wind_speed"),
    ("_kpa", "kPa", "pressure"),
    ("_hpa", "hPa", "atmospheric_pressure"),
    ("_psi", "psi", "pressure"),
    ("_bar", "bar", "pressure"),
    ("_kwh", "kWh", "energy"),
    ("_va", "VA", "apparent_power"),
    ("_ma", "mA", "current"),
    ("_wh", "Wh", "energy"),
    ("_mv", "mV", "voltage"),
    ("_kw", "kW", "power"),
    ("_w", "W", "power"),
    ("_v", "V", "voltage"),
    ("_a", "A", "current"),
    ("_c", "°C", "temperature"),
    ("_f", "°F", "temperature"),
    ("_pct", "%", ""),
    ("_ppm", "ppm", ""),
    ("_lux", "lx", "illuminance"),
    ("_dbm", "dBm", "signal_strength"),
    ("_db", "dB", ""),
    ("_hz", "Hz", "frequency"),
    ("_kg", "kg", ""),
    ("_g", "g", ""),
    ("_ml", "mL", "volume_storage"),
    ("_l", "L", "volume_storage"),
    ("_gal", "gal", "water"),
    ("_m3", "m³", "volume"),
    ("_min", "min", "duration"),
    ("_s", "s", "duration"),
    ("_h", "h", "duration"),
    ("_km", "km", "distance"),
    ("_cm", "cm", "distance"),
    ("_mm", "mm", "distance"),
    ("_m", "m", "distance"),
    ("_ft", "ft", "distance"),
    ("_kt", "kn", "speed"),
    ("_bpm", "bpm", ""),
    ("_rpm", "rpm", ""),
    ("_deg", "°", ""),
    ("_ohm", "Ω", ""),
];

/// Home Assistant's unit, device class and state class for a numeric value key. Counters that
/// only grow (energy, gas, water, rain, meter volume) are `total_increasing`, the rest `measurement`.
pub fn ha_class(key: &str) -> (Option<&'static str>, Option<&'static str>, &'static str) {
    let key = unnumbered(key).0;
    let (unit, mut class) = match UNITS.iter().find(|(s, ..)| key.ends_with(s)) {
        Some(&(_, u, c)) => (Some(u), (!c.is_empty()).then_some(c)),
        None => (None, None),
    };
    let unit = if key == "humidity" || key.starts_with("humidity_") && !key.ends_with("_c") { Some("%") } else { unit };
    let by_name = [
        ("humidity", "humidity"),
        ("battery_pct", "battery"),
        ("moisture", "moisture"),
        ("co2_ppm", "carbon_dioxide"),
        ("pm2_5_ug_m3", "pm25"),
        ("pm10_ug_m3", "pm10"),
        ("pm1_ug_m3", "pm1"),
        ("tvoc_ug_m3", "volatile_organic_compounds"),
        ("rain_mm", "precipitation"),
        ("precipitation_mm", "precipitation"),
        ("gas_m3", "gas"),
        ("water_m3", "water"),
        ("water_l", "water"),
        ("speed_m_s", "speed"),
        ("rssi_db", "signal_strength"),
    ];
    if let Some((_, c)) = by_name.iter().find(|(k, _)| key == *k || matches!(*k, "humidity" | "moisture") && key.starts_with(k)) {
        class = Some(c);
    }
    let total = matches!(class, Some("energy" | "gas" | "water" | "precipitation" | "volume"));
    (unit, class, if total { "total_increasing" } else { "measurement" })
}

/// Device classes of on/off readings.
fn binary_class(key: &str) -> Option<&'static str> {
    Some(match key {
        "battery_low" => "battery",
        "door_open" | "open" | "reed" => "door",
        "window_open" => "window",
        "garage_door_open" => "garage_door",
        "motion" | "moving" => "motion",
        "occupied" | "present" => "occupancy",
        "wet" | "leak" => "moisture",
        "smoke" => "smoke",
        "tamper" => "tamper",
        "vibration" => "vibration",
        "gas_detected" => "gas",
        "carbon_monoxide" => "carbon_monoxide",
        "charging" | "battery_charging" => "battery_charging",
        "power_on" | "running" => "power",
        "unlocked" => "lock",
        "problem" | "alarm" => "problem",
        _ => return None,
    })
}

/// "temperature_c_2" → ("temperature_c", Some("2")): the second of several probes.
fn unnumbered(key: &str) -> (&str, Option<&str>) {
    match key.rsplit_once('_') {
        Some((base, n)) if !base.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (base, Some(n)),
        _ => (key, None),
    }
}

/// "temperature_c" → "Temperature", "wind_avg_m_s" → "Wind avg", "temperature_c_2" → "Temperature 2".
fn entity_name(key: &str) -> String {
    let (key, n) = unnumbered(key);
    let base = UNITS.iter().find_map(|(s, ..)| key.strip_suffix(s)).filter(|b| !b.is_empty()).unwrap_or(key);
    let mut s = base.replace('_', " ");
    if let Some(c) = s.get(..1) {
        s.replace_range(..1, &c.to_uppercase());
    }
    if let Some(n) = n {
        s = format!("{s} {n}");
    }
    s
}

/// Text readings whose decoder can give only these values, by protocol (as in the device key) and
/// reading: Home Assistant `enum` sensors that list their options. Other text stays plain text.
const OPTIONS: &[(&str, &str, &[&str])] = &[
    ("max", "mode", &["auto", "manual", "temporary", "boost"]),
    ("vaillant_vrt340f", "mode", &["off", "2-point", "analogue"]),
    ("danfoss_cfr", "mode", &["day", "timer", "night"]),
    ("watts_vision", "mode", &["comfort", "off", "anti-freeze", "eco", "boost", "auto", "manual"]),
    ("watts_wfht_lcd", "mode", &["heat", "cool"]),
    ("deltadore_x3d", "window", &["open", "closed"]),
];

/// The options of a text reading of the device `key`, when they are known.
fn options(key: &str, reading: &str) -> Option<&'static [&'static str]> {
    let protocol = key.split('/').next()?;
    OPTIONS.iter().find(|o| o.0 == protocol && o.1 == reading).map(|o| o.2)
}

/// Mark/gap pulse lengths (µs, mark first, the last entry the closing gap) → Home Assistant's
/// `radio_frequency` timings: the same lengths, gaps negative (Flipper `.sub` RAW convention).
pub fn signed_timings(pulses_us: &[u32]) -> Vec<i64> {
    pulses_us.iter().enumerate().map(|(i, &t)| if i % 2 == 1 { -(t as i64) } else { t as i64 }).collect()
}

/// A 433/868 MHz OOK burst (`ism_raw`, or a decoded `ism` event's burst) as a raw signal on
/// `<prefix>/rf/raw`, not retained; `None` for FSK bursts and events without pulses.
/// `frequency_hz` is where the burst was heard (the decoder's dial plus the burst's offset).
pub fn raw_signal(prefix: &str, p: &Value, frequency_hz: f64) -> Option<Msg> {
    if p["fsk"] == true {
        return None;
    }
    let pulses: Vec<u32> = p["pulses_us"].as_array()?.iter().filter_map(|v| v.as_u64()).map(|v| v.min(u32::MAX as u64) as u32).collect();
    if pulses.is_empty() {
        return None;
    }
    let mut m = json!({ "timings": signed_timings(&pulses), "frequency": frequency_hz.round() as i64, "modulation": "OOK" });
    if let Some(r) = p["rssi_db"].as_f64() {
        m["rssi_db"] = json!(r);
    }
    Some(Msg { topic: format!("{prefix}/rf/raw"), payload: m.to_string(), retain: false })
}

/// A decoded SAME/EAS alert header as an event on `<prefix>/same/alert`, not retained (an event,
/// not a device, like a radiosonde burst); `None` for the end-of-message and anything that is not
/// an alert. A SAME header is a public broadcast, so the whole decode goes out: event code and its
/// human-readable name, the affected FIPS areas, the valid period, issue time and sending station.
pub fn eas_alert(prefix: &str, p: &Value) -> Option<Msg> {
    if p["type"] != "alert" {
        return None;
    }
    let mut m = p.clone();
    m["kind"] = json!("same_alert");
    Some(Msg { topic: format!("{prefix}/same/alert"), payload: m.to_string(), retain: false })
}

/// An ACARS/VDL2/HFDL message whose text matched an alert keyword, as an event on
/// `<prefix>/acars/alert` (not retained). Carries the matched keyword and the whole decoded message.
pub fn acars_alert(prefix: &str, p: &Value, keyword: &str) -> Msg {
    let mut m = p.clone();
    m["kind"] = json!("acars_alert");
    m["keyword"] = json!(keyword);
    Msg { topic: format!("{prefix}/acars/alert"), payload: m.to_string(), retain: false }
}

/// A decode that matched a user's watch rule, as an event on `<prefix>/watch/hit` (not retained).
/// Carries the rule that fired, the decoded line and, when known, the frequency in Hz.
pub fn watch_hit(prefix: &str, rule: &str, line: &str, freq_hz: Option<f64>) -> Msg {
    let mut m = json!({ "kind": "watch_hit", "rule": rule, "line": line });
    if let Some(hz) = freq_hz {
        m["freq_hz"] = json!(hz.round());
    }
    Msg { topic: format!("{prefix}/watch/hit"), payload: m.to_string(), retain: false }
}

/// A band that reopened: FT8/FT4 stations heard again after a quiet spell, as an event on
/// `<prefix>/band/open` (not retained). Carries the band, the mode, how many stations were heard,
/// the hours of quiet, and the farthest station's call and distance when one alone triggered it.
pub fn band_open(prefix: &str, band: &str, mode: &str, stations: usize, quiet_h: f64, far: Option<(&str, f64)>) -> Msg {
    let mut m = json!({
        "kind": "band_open",
        "band": band,
        "mode": mode,
        "stations": stations,
        "quiet_h": (quiet_h * 10.0).round() / 10.0,
    });
    if let Some((call, km)) = far {
        m["far_call"] = json!(call);
        m["far_km"] = json!(km.round());
    }
    Msg { topic: format!("{prefix}/band/open"), payload: m.to_string(), retain: false }
}

/// An attack-watch alert (Bluetooth popup spam and floods) as an event on `<prefix>/alert`
/// (not retained): what fired (`rule`, e.g. `ble_apple_spam`), its level (info … critical) and
/// the notice text. Devices appear only as session numbers, never by address.
pub fn attack_alert(prefix: &str, rule: &str, level: &str, text: &str) -> Msg {
    let m = json!({ "kind": "attack_alert", "rule": rule, "level": level, "text": text });
    Msg { topic: format!("{prefix}/alert"), payload: m.to_string(), retain: false }
}

/// A drone or low aircraft entering a watch area drawn on the Map, as an event on
/// `<prefix>/area/enter` (not retained): the area, `what` (drone or aircraft), its name, position
/// and, for an aircraft, its altitude in feet.
pub fn area_enter(prefix: &str, area: &str, what: &str, name: &str, pos: (f64, f64), alt_ft: Option<f64>) -> Msg {
    let m = json!({ "kind": "area_enter", "area": area, "what": what, "name": name, "lat": pos.0, "lon": pos.1, "alt_ft": alt_ft });
    Msg { topic: format!("{prefix}/area/enter"), payload: m.to_string(), retain: false }
}

/// The bridge: what is kept between runs (prefix, station, sent, denied, re-linked devices) and,
/// skipped when saving, what this session has seen.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Bridge {
    /// Start of every reading topic.
    pub prefix: String,
    /// This station's unique ID (`rustsdr_` and random hex), the `via_device` of every device.
    pub station: String,
    /// Devices sent to Home Assistant: key → the config topics announced for it (for "Forget").
    pub devices: BTreeMap<String, BTreeSet<String>>,
    /// Devices never sent.
    pub denied: BTreeSet<String>,
    /// New key → the key it continues, after a battery change gave a sensor a new ID.
    pub links: BTreeMap<String, String>,
    /// New devices are announced until then.
    #[serde(skip)]
    window_until: f64,
    /// Config topics published since the broker connection came up.
    #[serde(skip)]
    sent: BTreeSet<String>,
    /// Devices heard but not sent (outside the discovery window): key → device, last heard.
    #[serde(skip)]
    pub held: BTreeMap<String, (Device, f64)>,
    /// When each sent device was last heard.
    #[serde(skip)]
    heard: BTreeMap<String, f64>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self {
            prefix: "rustsdr".into(),
            station: String::new(),
            devices: BTreeMap::new(),
            denied: BTreeSet::new(),
            links: BTreeMap::new(),
            window_until: f64::NEG_INFINITY,
            sent: BTreeSet::new(),
            held: BTreeMap::new(),
            heard: BTreeMap::new(),
        }
    }
}

impl Bridge {
    pub fn status_topic(&self) -> String {
        format!("{}/status", self.prefix)
    }

    /// New devices are announced for the next 30 minutes.
    pub fn open_window(&mut self, now: f64) {
        self.window_until = now + WINDOW_S;
    }

    /// Seconds the discovery window stays open, 0 when closed.
    pub fn window_left(&self, now: f64) -> f64 {
        (self.window_until - now).max(0.0)
    }

    /// After a (re)connect every config is published again the next time its device is heard.
    pub fn reconnected(&mut self) {
        self.sent.clear();
    }

    /// Published on every connect: the station as a device whose connectivity follows the last will,
    /// then `online` (retained).
    pub fn birth(&self) -> Vec<Msg> {
        let config = json!({
            "name": "Online",
            "unique_id": format!("{}_online", self.station),
            "state_topic": self.status_topic(),
            "payload_on": "online",
            "payload_off": "offline",
            "device_class": "connectivity",
            "device": {
                "identifiers": [self.station],
                "name": "RustSDR station",
                "manufacturer": "RustSDR",
                "model": "Receive-only SDR",
            },
        });
        vec![
            Msg { topic: format!("homeassistant/binary_sensor/{}/config", self.station), payload: config.to_string(), retain: true },
            Msg { topic: self.status_topic(), payload: "online".into(), retain: true },
        ]
    }

    /// A decoded event: its discovery configs (once per connection, for devices that are allowed or
    /// heard in the discovery window), then its readings and command. Nothing for anything else.
    pub fn on_event(&mut self, kind: &str, p: &Value, stable_id: Option<&str>, now: f64) -> Vec<Msg> {
        device(kind, p, stable_id).map_or_else(Vec::new, |d| self.send(d, now))
    }

    /// A device (from [`device`], [`aircraft`] or [`drone`]) through the same allow, deny and
    /// discovery-window rules: its configs once per connection, then its readings and command.
    pub fn send(&mut self, d: Device, now: f64) -> Vec<Msg> {
        let key = self.links.get(&d.key).cloned().unwrap_or_else(|| d.key.clone());
        if self.denied.contains(&key) {
            return Vec::new();
        }
        if !self.devices.contains_key(&key) {
            if now >= self.window_until {
                // shortcut: a busy band holds at most 500 devices for the list; the oldest goes first.
                if self.held.len() >= 500 && !self.held.contains_key(&key)
                    && let Some(old) = self.held.iter().min_by(|a, b| a.1.1.total_cmp(&b.1.1)).map(|(k, _)| k.clone())
                {
                    self.held.remove(&old);
                }
                self.held.insert(key, (d, now));
                return Vec::new();
            }
            self.devices.insert(key.clone(), BTreeSet::new());
        }
        self.held.remove(&key);
        self.heard.insert(key.clone(), now);
        let uid = format!("rustsdr_{}", key.replace('/', "_"));
        let base = format!("{}/{key}", self.prefix);
        let block = json!({
            "identifiers": [uid],
            "name": d.name,
            "manufacturer": d.manufacturer,
            "model": d.model,
            "via_device": self.station,
        });
        let mut configs = Vec::new();
        for (k, v) in &d.values {
            let mut c = json!({
                "name": entity_name(k),
                "unique_id": format!("{uid}_{}", slug(k)),
                "state_topic": base,
                "value_template": format!("{{{{ value_json['{k}'] }}}}"),
                "expire_after": EXPIRE_AFTER_S,
                "availability_topic": self.status_topic(),
                "device": block,
            });
            let component = match v {
                Value::Bool(_) => {
                    c["payload_on"] = json!("True");
                    c["payload_off"] = json!("False");
                    if let Some(dc) = binary_class(k) {
                        c["device_class"] = json!(dc);
                    }
                    "binary_sensor"
                }
                Value::Number(_) => {
                    let (unit, class, state) = ha_class(k);
                    if let Some(u) = unit {
                        c["unit_of_measurement"] = json!(u);
                    }
                    if let Some(dc) = class {
                        c["device_class"] = json!(dc);
                    }
                    c["state_class"] = json!(state);
                    "sensor"
                }
                // Text readings (a mode, a button event): no unit and no state class; an `enum`
                // when the decoder's values are known.
                _ => {
                    if let Some(o) = options(&d.key, k) {
                        c["device_class"] = json!("enum");
                        c["options"] = json!(o);
                    }
                    "sensor"
                }
            };
            configs.push((format!("homeassistant/{component}/{uid}_{}/config", slug(k)), c));
        }
        if let Some(cmd) = &d.cmd {
            let c = json!({
                "automation_type": "trigger",
                "topic": format!("{base}/action"),
                "type": "button_short_press",
                "subtype": cmd,
                "payload": cmd,
                "device": block,
            });
            configs.push((format!("homeassistant/device_automation/{uid}_{}/config", slug(cmd)), c));
        }
        if d.position.is_some() {
            let c = json!({
                "name": "Position",
                "unique_id": format!("{uid}_position"),
                "json_attributes_topic": format!("{base}/attributes"),
                "source_type": "gps",
                "availability_topic": self.status_topic(),
                "device": block,
            });
            configs.push((format!("homeassistant/device_tracker/{uid}_position/config"), c));
        }
        let mut out = Vec::new();
        let topics = self.devices.entry(key).or_default();
        for (topic, c) in configs {
            topics.insert(topic.clone());
            if self.sent.insert(topic.clone()) {
                out.push(Msg { topic, payload: c.to_string(), retain: true });
            }
        }
        if !d.values.is_empty() {
            out.push(Msg { topic: base.clone(), payload: Value::Object(d.values).to_string(), retain: false });
        }
        if let Some(cmd) = d.cmd {
            out.push(Msg { topic: format!("{base}/action"), payload: cmd, retain: false });
        }
        if let Some(pos) = d.position {
            out.push(Msg { topic: format!("{base}/attributes"), payload: Value::Object(pos).to_string(), retain: false });
        }
        out
    }

    /// Sends this held device from its next reading on, also outside the discovery window.
    pub fn allow(&mut self, key: &str) {
        self.denied.remove(key);
        self.held.remove(key);
        self.devices.entry(key.to_string()).or_default();
    }

    /// Removes the device from Home Assistant (an empty retained config for each of its entities)
    /// and stops sending it; heard again, it is held, or announced in a discovery window.
    pub fn forget(&mut self, key: &str) -> Vec<Msg> {
        self.heard.remove(key);
        self.links.retain(|new, old| new != key && old != key);
        let topics = self.devices.remove(key).unwrap_or_default();
        topics
            .into_iter()
            .map(|topic| {
                self.sent.remove(&topic);
                Msg { topic, payload: String::new(), retain: true }
            })
            .collect()
    }

    /// Forgets the device and never sends it again.
    pub fn deny(&mut self, key: &str) -> Vec<Msg> {
        self.held.remove(key);
        self.denied.insert(key.to_string());
        self.forget(key)
    }

    /// Sent devices a held one may continue: same protocol and channel, silent for a while
    /// (a battery change gives many sensors a new ID).
    pub fn relink_candidates(&self, held: &str, now: f64) -> Vec<String> {
        // Aircraft and drones keep their ID for life.
        if held.starts_with("adsb/") || held.starts_with("remote_id/") {
            return Vec::new();
        }
        let group = |k: &str| k.rsplit_once('/').map(|(g, _)| g.to_string());
        let Some(g) = group(held) else { return Vec::new() };
        self.devices
            .keys()
            .filter(|k| k.as_str() != held && group(k).as_ref() == Some(&g))
            .filter(|k| self.heard.get(*k).is_none_or(|t| now - t >= SILENT_S))
            .cloned()
            .collect()
    }

    /// From now on the held device `new` is sent as `old`: same entities and topics in Home Assistant.
    pub fn relink(&mut self, new: &str, old: &str) {
        self.held.remove(new);
        self.links.insert(new.to_string(), old.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> Bridge {
        Bridge { station: "rustsdr_ab12".into(), ..Bridge::default() }
    }

    #[test]
    fn attack_alert_message() {
        let m = attack_alert("rustsdr", "ble_apple_spam", "high", "Apple AirDrop popups from 9 devices");
        assert_eq!((m.topic.as_str(), m.retain), ("rustsdr/alert", false));
        let v: Value = serde_json::from_str(&m.payload).unwrap();
        assert_eq!(v, json!({ "kind": "attack_alert", "rule": "ble_apple_spam", "level": "high", "text": "Apple AirDrop popups from 9 devices" }));
    }

    #[test]
    fn area_enter_message() {
        let m = area_enter("rustsdr", "Field", "aircraft", "SAS123", (55.6, 12.6), Some(1500.0));
        assert_eq!((m.topic.as_str(), m.retain), ("rustsdr/area/enter", false));
        let v: Value = serde_json::from_str(&m.payload).unwrap();
        assert_eq!(v, json!({ "kind": "area_enter", "area": "Field", "what": "aircraft", "name": "SAS123", "lat": 55.6, "lon": 12.6, "alt_ft": 1500.0 }));
    }

    fn weather() -> Value {
        json!({ "protocol": "Nexus-TH", "id": "123", "channel": "1", "cmd": null,
                "values": { "temperature_c": 21.5, "humidity": 48, "battery_low": false }, "rssi_db": -40.0 })
    }

    fn config(m: &[Msg], topic: &str) -> Value {
        let msg = m.iter().find(|m| m.topic == topic).unwrap_or_else(|| panic!("no {topic} in {m:?}"));
        assert!(msg.retain);
        serde_json::from_str(&msg.payload).unwrap()
    }

    #[test]
    fn weather_sensor() {
        let mut b = bridge();
        b.open_window(0.0);
        let m = b.on_event("ism", &weather(), None, 10.0);
        let t = config(&m, "homeassistant/sensor/rustsdr_nexus_th_1_123_temperature_c/config");
        assert_eq!(t["state_topic"], "rustsdr/nexus_th/1/123");
        assert_eq!(t["value_template"], "{{ value_json['temperature_c'] }}");
        assert_eq!((t["device_class"].as_str(), t["unit_of_measurement"].as_str()), (Some("temperature"), Some("°C")));
        assert_eq!((t["state_class"].as_str(), t["expire_after"].as_u64()), (Some("measurement"), Some(EXPIRE_AFTER_S)));
        assert_eq!(t["name"], "Temperature");
        assert_eq!(t["availability_topic"], "rustsdr/status");
        assert_eq!(t["device"]["identifiers"][0], "rustsdr_nexus_th_1_123");
        assert_eq!(t["device"]["via_device"], "rustsdr_ab12");
        assert_eq!(t["device"]["name"], "Nexus-TH 123 ch 1");
        let h = config(&m, "homeassistant/sensor/rustsdr_nexus_th_1_123_humidity/config");
        assert_eq!((h["device_class"].as_str(), h["unit_of_measurement"].as_str()), (Some("humidity"), Some("%")));
        let bl = config(&m, "homeassistant/binary_sensor/rustsdr_nexus_th_1_123_battery_low/config");
        assert_eq!((bl["device_class"].as_str(), bl["payload_on"].as_str()), (Some("battery"), Some("True")));
        assert!(bl.get("state_class").is_none());
        let state = m.last().unwrap();
        assert_eq!((state.topic.as_str(), state.retain), ("rustsdr/nexus_th/1/123", false));
        assert_eq!(serde_json::from_str::<Value>(&state.payload).unwrap()["temperature_c"], 21.5);
        // Configs once per connection; readings every time.
        let again = b.on_event("ism", &weather(), None, 20.0);
        assert_eq!(again.len(), 1);
        b.reconnected();
        assert_eq!(b.on_event("ism", &weather(), None, 30.0).len(), 4);
    }

    #[test]
    fn value_table() {
        assert_eq!(ha_class("battery_pct"), (Some("%"), Some("battery"), "measurement"));
        assert_eq!(ha_class("power_w"), (Some("W"), Some("power"), "measurement"));
        assert_eq!(ha_class("energy_kwh"), (Some("kWh"), Some("energy"), "total_increasing"));
        // Radon and dose rate must not fall to the shorter m³ and hour suffixes.
        assert_eq!(ha_class("radon_bq_m3"), (Some("Bq/m³"), None, "measurement"));
        assert_eq!(ha_class("dose_rate_usv_h"), (Some("µSv/h"), None, "measurement"));
        assert_eq!(ha_class("rain_mm"), (Some("mm"), Some("precipitation"), "total_increasing"));
        assert_eq!(ha_class("rain_mm_h"), (Some("mm/h"), Some("precipitation_intensity"), "measurement"));
        assert_eq!(ha_class("wind_avg_m_s"), (Some("m/s"), Some("wind_speed"), "measurement"));
        assert_eq!(ha_class("co2_ppm"), (Some("ppm"), Some("carbon_dioxide"), "measurement"));
        assert_eq!(ha_class("pressure_hpa"), (Some("hPa"), Some("atmospheric_pressure"), "measurement"));
        assert_eq!(ha_class("accel_x_g"), (Some("g"), None, "measurement"));
        assert_eq!(ha_class("uv"), (None, None, "measurement"));
        assert_eq!(ha_class("temperature_c_2"), (Some("°C"), Some("temperature"), "measurement"));
        assert_eq!(ha_class("dimmer_steps"), (None, None, "measurement"));
        assert_eq!(entity_name("wind_avg_m_s"), "Wind avg");
        assert_eq!(entity_name("temperature_c_2"), "Temperature 2");
    }

    #[test]
    fn ble_sensor_by_hash() {
        let p = json!({ "protocol": "BLE", "id": "device #3", "channel": 37, "address": "random", "model": "bthome",
                        "values": { "temperature_c": 17.94, "battery_pct": 74 } });
        let mut b = bridge();
        b.open_window(0.0);
        // Without the stable hash (decoder started before MQTT was on) nothing goes out.
        assert!(b.on_event("ble_adv", &p, None, 1.0).is_empty());
        let m = b.on_event("ble_adv", &p, Some("3fa29c0d11e2b704"), 1.0);
        let c = config(&m, "homeassistant/sensor/rustsdr_ble_0_3fa29c0d11e2b704_battery_pct/config");
        assert_eq!(c["state_topic"], "rustsdr/ble/0/3fa29c0d11e2b704");
        assert_eq!(c["device"]["name"], "bthome 3fa2");
        let all: String = m.iter().map(|m| m.payload.clone()).collect();
        assert!(!all.contains("device #") && !all.contains("random"));
        // An advert that names nothing, and an encrypted one, are never sent.
        let plain = json!({ "protocol": "BLE", "id": "device #4", "summary": "ADV_IND · Apple" });
        assert!(b.on_event("ble_adv", &plain, Some("aa"), 2.0).is_empty());
        let enc = json!({ "protocol": "BLE", "model": "bthome", "values": { "encrypted": true } });
        assert!(b.on_event("ble_adv", &enc, Some("bb"), 2.0).is_empty());
    }

    #[test]
    fn remote_is_a_trigger() {
        let p = json!({ "protocol": "NewKaku", "id": "0x1A2B3C", "channel": "2", "cmd": "on", "values": {} });
        let mut b = bridge();
        b.open_window(0.0);
        let m = b.on_event("ism", &p, None, 1.0);
        let c = config(&m, "homeassistant/device_automation/rustsdr_newkaku_2_0x1a2b3c_on/config");
        assert_eq!(c["automation_type"], "trigger");
        assert_eq!((c["topic"].as_str(), c["payload"].as_str(), c["subtype"].as_str()), (Some("rustsdr/newkaku/2/0x1a2b3c/action"), Some("on"), Some("on")));
        assert!(!m.iter().any(|m| m.topic.contains("/sensor/")));
        assert_eq!(m.last().unwrap(), &Msg { topic: "rustsdr/newkaku/2/0x1a2b3c/action".into(), payload: "on".into(), retain: false });
    }

    #[test]
    fn personal_devices_are_sent() {
        let mut b = bridge();
        b.open_window(0.0);
        for (kind, p, key, value) in [
            ("ble_adv", json!({ "protocol": "BLE", "model": "itag_tracker", "values": { "tracker": true, "battery_pct": 80 } }), "ble/0/cafe", "battery_pct"),
            ("ble_adv", json!({ "protocol": "BLE", "model": "polar_h10", "values": { "heart_rate_bpm": 72 } }), "ble/0/cafe", "heart_rate_bpm"),
            ("ble_adv", json!({ "protocol": "BLE", "model": "xiaomi_scale", "values": { "weight_kg": 70.1, "impedance_ohm": 480 } }), "ble/0/cafe", "weight_kg"),
            ("ism", json!({ "protocol": "tpms_toyota", "id": "1A2B3C", "values": { "pressure_kpa": 230 } }), "tpms_toyota/0/1a2b3c", "pressure_kpa"),
        ] {
            let m = b.on_event(kind, &p, Some("cafe"), 1.0);
            let state = m.last().unwrap_or_else(|| panic!("{p} not sent"));
            assert_eq!(state.topic, format!("rustsdr/{key}"));
            assert!(serde_json::from_str::<Value>(&state.payload).unwrap()[value].is_number(), "{p}");
            b.forget(key);
        }
        let hr = config(&b.on_event("ble_adv", &json!({ "protocol": "BLE", "model": "polar_h10", "values": { "heart_rate_bpm": 72 } }), Some("cafe"), 2.0),
            "homeassistant/sensor/rustsdr_ble_0_cafe_heart_rate_bpm/config");
        assert_eq!((hr["name"].as_str(), hr["unit_of_measurement"].as_str()), (Some("Heart rate"), Some("bpm")));
        // A failed check and readings nobody has the key for are still refused.
        for p in [
            json!({ "protocol": "Nexus-TH", "id": "1", "crc_ok": false, "values": { "temperature_c": 3 } }),
            json!({ "protocol": "Nexus-TH", "id": "2", "encrypted": true, "values": { "temperature_c": 3 } }),
        ] {
            assert!(b.on_event("ism", &p, None, 3.0).is_empty(), "{p}");
        }
        let enc = json!({ "protocol": "BLE", "model": "bthome", "rssi_db": -60.0, "values": { "encrypted": true } });
        assert!(b.on_event("ble_adv", &enc, Some("bb"), 3.0).is_empty());
    }

    /// A phone, tag or watch without readings shows presence by its level, named by what the advert names.
    #[test]
    fn ble_presence() {
        let mut b = bridge();
        b.open_window(0.0);
        let phone = json!({ "protocol": "BLE", "id": "device #2", "company": "Apple", "rssi_db": -71.5, "tx_power_dbm": 12 });
        let m = b.on_event("ble_adv", &phone, Some("0badf00d11223344"), 1.0);
        let c = config(&m, "homeassistant/sensor/rustsdr_ble_0_0badf00d11223344_rssi_db/config");
        assert_eq!((c["device_class"].as_str(), c["unit_of_measurement"].as_str()), (Some("signal_strength"), Some("dB")));
        assert_eq!(c["device"]["name"], "Apple 0bad");
        assert_eq!(serde_json::from_str::<Value>(&m.last().unwrap().payload).unwrap(), json!({ "rssi_db": -71.5, "tx_power_dbm": 12 }));
        // An unknown vendor, or no stable hash, names nothing to send.
        let unknown = json!({ "protocol": "BLE", "company": "company 0x1234", "rssi_db": -60.0 });
        assert!(b.on_event("ble_adv", &unknown, Some("aa"), 2.0).is_empty());
        assert!(b.on_event("ble_adv", &phone, None, 2.0).is_empty());
        let named = json!({ "protocol": "BLE", "name": "Band 7", "rssi_db": -60.0 });
        assert_eq!(device("ble_adv", &named, Some("aa")).unwrap().name, "Band 7 aa");
    }

    /// ANT+ and MySensors go by the stable hash; ORION meters by their serial, readings at the top level.
    /// A text reading whose values the decoder lists is an `enum` sensor; other text stays plain.
    #[test]
    fn enum_text_readings() {
        let mut b = bridge();
        b.open_window(0.0);
        let max = json!({ "protocol": "MAX!", "id": "device #1", "crc_ok": true, "mode": "boost", "temperature_c": 20.3 });
        let m = b.on_event("homeauto", &max, Some("0a0b0c0d"), 1.0);
        let c = config(&m, "homeassistant/sensor/rustsdr_max_0_0a0b0c0d_mode/config");
        assert_eq!(c["device_class"], "enum");
        assert_eq!(c["options"], json!(["auto", "manual", "temporary", "boost"]));
        let other = json!({ "protocol": "KNX-RF", "id": "device #4", "crc_ok": true, "group": "1/2/3", "value": "on" });
        let m = b.on_event("homeauto", &other, Some("bb"), 1.0);
        let c = config(&m, "homeassistant/sensor/rustsdr_knx_rf_1_2_3_bb_value/config");
        assert!(c.get("device_class").is_none() && c.get("options").is_none(), "{c}");
    }

    /// The computer's own Bluetooth adapter: the same device rules, its level under `rssi_db`.
    #[test]
    fn computer_bluetooth() {
        let p = json!({ "protocol": "BLE", "id": "BT #3", "name": null, "maker": "Xiaomi", "company": "company 0x038F",
                        "model": "LYWSD03MMC", "values": { "temperature_c": 21.5 }, "rssi_dbm": -64 });
        let d = device("ble_device", &p, Some("00112233aabbccdd")).unwrap();
        assert_eq!((d.key.as_str(), d.name.as_str()), ("ble/0/00112233aabbccdd", "LYWSD03MMC 0011"));
        assert_eq!(Value::Object(d.values), json!({ "temperature_c": 21.5, "rssi_db": -64 }));
        assert!(device("ble_device", &p, None).is_none());
        let tag = json!({ "protocol": "BLE", "maker": "Tile", "company": "company 0x00C7", "rssi_dbm": -80 });
        assert_eq!(device("ble_device", &tag, Some("ff")).unwrap().name, "Tile ff");
        assert!(device("ble_device", &json!({ "protocol": "BLE", "company": "company 0x1234", "rssi_dbm": -80 }), Some("ff")).is_none());
    }

    #[test]
    fn more_kinds() {
        let ant = json!({ "protocol": "ANT+", "id": "device #1", "model": "heart rate monitor", "values": { "heart_rate_bpm": 64.0 } });
        let d = device("ant", &ant, Some("1234abcd")).unwrap();
        assert_eq!((d.key.as_str(), d.name.as_str()), ("ant/0/1234abcd", "heart rate monitor 1234"));
        assert!(device("ant", &ant, None).is_none());
        let mys = json!({ "protocol": "MySensors", "id": "device #3", "node": 5, "sensor": 1, "values": { "temperature_c": 19.5 } });
        let d = device("nrf24", &mys, Some("feedbeef")).unwrap();
        assert_eq!((d.key.as_str(), d.name.as_str()), ("mysensors/1/feedbeef", "MySensors feed ch 1"));
        // A keyboard's frames carry no readings.
        assert!(device("nrf24", &json!({ "protocol": "Logitech", "kind": "keyboard", "id": "device #1" }), Some("aa")).is_none());
        let orion = json!({ "protocol": "badger_orion_endpoint", "id": "75123456", "crc_ok": true, "model": "Classic (CE)",
                            "volume_gal": 123450, "leak": false, "summary": "Water meter" });
        let d = device("badger_orion", &orion, None).unwrap();
        assert_eq!(d.key, "badger_orion_endpoint/0/75123456");
        assert_eq!(Value::Object(d.values), json!({ "volume_gal": 123450, "leak": false }));
        assert_eq!(ha_class("volume_gal"), (Some("gal"), Some("water"), "total_increasing"));
        assert_eq!(binary_class("leak"), Some("moisture"));
        // MAX!, Homematic, KNX RF: by the stable hash; a button press is a trigger, a KNX group a channel.
        let max = json!({ "protocol": "MAX!", "id": "device #1", "to": "everyone", "crc_ok": true, "message": "radiator thermostat",
                          "mode": "auto", "valve_pct": 35, "setpoint_c": 21.5, "temperature_c": 20.3, "battery_low": true, "summary": "x" });
        let d = device("homeauto", &max, Some("0a0b0c0d")).unwrap();
        assert_eq!(d.key, "max/0/0a0b0c0d");
        assert_eq!(Value::Object(d.values), json!({ "mode": "auto", "valve_pct": 35, "setpoint_c": 21.5, "temperature_c": 20.3, "battery_low": true }));
        assert!(device("homeauto", &max, None).is_none());
        let button = json!({ "protocol": "Homematic", "id": "device #2", "crc_ok": true, "button": 3, "long_press": true, "battery_low": false });
        assert_eq!(device("homeauto", &button, Some("aa")).unwrap().cmd.as_deref(), Some("button 3 long"));
        let knx = json!({ "protocol": "KNX-RF", "id": "device #4", "crc_ok": true, "group": "1/2/3", "value": 21.5 });
        assert_eq!(device("homeauto", &knx, Some("bb")).unwrap().key, "knx_rf/1_2_3/bb");
        assert_eq!(ha_class("current_ma"), (Some("mA"), Some("current"), "measurement"));
        assert_eq!(ha_class("energy_wh"), (Some("Wh"), Some("energy"), "total_increasing"));
        // Remote ID comes from the drone list (see `drone`), not from single messages.
        assert!(device("remote_id", &json!({ "protocol": "Remote ID", "id": "X", "values": { "altitude_m": 50 } }), Some("aa")).is_none());
    }

    #[test]
    fn aircraft_tracker() {
        let a = json!({ "icao": "4ca123", "callsign": "EIN12A", "altitude_ft": 3000, "lat": 53.42, "lon": -6.27, "speed_kt": 180.0,
                        "track_deg": 280.0, "squawk": 1200, "on_ground": false });
        let mut b = bridge();
        b.open_window(0.0);
        let m = b.send(aircraft(&a).unwrap(), 1.0);
        let t = config(&m, "homeassistant/device_tracker/rustsdr_adsb_0_4ca123_position/config");
        assert_eq!((t["source_type"].as_str(), t["json_attributes_topic"].as_str()), (Some("gps"), Some("rustsdr/adsb/0/4ca123/attributes")));
        assert_eq!((t["unique_id"].as_str(), t["device"]["name"].as_str()), (Some("rustsdr_adsb_0_4ca123_position"), Some("Aircraft 4CA123")));
        let alt = config(&m, "homeassistant/sensor/rustsdr_adsb_0_4ca123_altitude_ft/config");
        assert_eq!(alt["unit_of_measurement"], "ft");
        assert_eq!(config(&m, "homeassistant/sensor/rustsdr_adsb_0_4ca123_speed_kt/config")["unit_of_measurement"], "kn");
        let attrs = m.iter().find(|m| m.topic == "rustsdr/adsb/0/4ca123/attributes").unwrap();
        assert!(!attrs.retain);
        assert_eq!(serde_json::from_str::<Value>(&attrs.payload).unwrap(), json!({ "latitude": 53.42, "longitude": -6.27, "altitude": 3000,
            "speed": 180.0, "heading": 280.0, "callsign": "EIN12A", "squawk": "1200", "icao": "4ca123" }));
        // Same allow/deny rules: denied, nothing goes out; no position or a TIS-B track, no tracker.
        _ = b.deny("adsb/0/4ca123");
        assert!(b.send(aircraft(&a).unwrap(), 2.0).is_empty());
        assert!(aircraft(&json!({ "icao": "4ca124", "altitude_ft": 3000 })).is_none());
        assert!(aircraft(&json!({ "icao": "~4ca125", "lat": 1.0, "lon": 1.0 })).is_none());
        assert!(b.relink_candidates("adsb/0/4ca126", 1e6).is_empty());
    }

    #[test]
    fn balloon_tracker() {
        let p = json!({ "model": "RS41", "serial": "V3920848", "lat": 55.1, "lon": 12.2, "alt_m": 15_000.0, "climb_ms": 5.1,
                        "speed_ms": 12.0, "temperature_c": -55.2, "humidity_pct": 12.0, "freq_mhz": 405.1 });
        let d = balloon(&p).unwrap();
        assert_eq!((d.key.as_str(), d.name.as_str(), d.model.as_str()), ("sonde/0/rs41_v3920848", "RS41 V3920848", "RS41"));
        assert_eq!((d.values["altitude_m"].as_f64(), d.values["temperature_c"].as_f64()), (Some(15_000.0), Some(-55.2)));
        assert!(d.values.get("pressure_hpa").is_none(), "unknown values are left out");
        assert_eq!(d.position.as_ref().unwrap()["frequency_mhz"], 405.1);
        assert!(balloon(&json!({ "model": "RS41", "serial": "V1", "alt_m": 1.0 })).is_none());
        assert!(balloon(&json!({ "model": "RS41", "serial": "", "lat": 1.0, "lon": 1.0 })).is_none());
    }

    #[test]
    fn eas_alert_event() {
        let p = json!({ "type": "alert", "event": "TOR", "event_name": "Tornado Warning", "originator": "WXR",
                        "areas": ["039173", "039051"], "valid_hours": 0, "valid_minutes": 30, "issued_utc": "17:37",
                        "station": "KCLE/NWS", "summary": "Tornado Warning (WXR) ..." });
        let m = eas_alert("rustsdr", &p).unwrap();
        assert_eq!((m.topic.as_str(), m.retain), ("rustsdr/same/alert", false));
        let v: Value = serde_json::from_str(&m.payload).unwrap();
        assert_eq!(v["kind"], "same_alert");
        assert_eq!(v["event"], "TOR");
        assert_eq!(v["event_name"], "Tornado Warning");
        assert_eq!(v["areas"], json!(["039173", "039051"]));
        assert_eq!(v["valid_minutes"], 30);
        assert_eq!(v["station"], "KCLE/NWS");
        // The end-of-message and non-alerts are not published.
        assert!(eas_alert("rustsdr", &json!({ "type": "eom" })).is_none());
    }

    #[test]
    fn acars_alert_event() {
        let p = json!({ "reg": "OY-RSA", "flight": "SK1234", "label": "H1", "text": "ENGINE FIRE WARNING" });
        let m = acars_alert("rustsdr", &p, "fire");
        assert_eq!((m.topic.as_str(), m.retain), ("rustsdr/acars/alert", false));
        let v: Value = serde_json::from_str(&m.payload).unwrap();
        assert_eq!((v["kind"].as_str(), v["keyword"].as_str()), (Some("acars_alert"), Some("fire")));
        assert_eq!((v["reg"].as_str(), v["text"].as_str()), (Some("OY-RSA"), Some("ENGINE FIRE WARNING")));
    }

    #[test]
    fn drone_tracker() {
        let f = json!({ "id": "1596F0000DEMO", "ua_type": "helicopter or multirotor", "lat": 55.68, "lon": 12.57, "alt_geo_m": 80.0,
                        "speed_mps": 4.5, "track_deg": 90.0, "source": "SDR", "device": "device #1" });
        let d = drone(&f).unwrap();
        assert_eq!((d.key.as_str(), d.name.as_str()), ("remote_id/0/1596f0000demo", "Drone 1596F0000DEMO"));
        assert_eq!(Value::Object(d.values.clone()), json!({ "altitude_m": 80.0, "speed_m_s": 4.5 }));
        let pos = d.position.unwrap();
        assert!(!pos.contains_key("operator_latitude") && !pos.contains_key("device"));
        let mut with_op = f.clone();
        (with_op["operator_lat"], with_op["operator_lon"]) = (json!(55.67), json!(12.56));
        assert_eq!(drone(&with_op).unwrap().position.unwrap()["operator_latitude"], 55.67);
        // Before its Basic ID, or without a position, a drone is not a tracker.
        assert!(drone(&json!({ "lat": 55.68, "lon": 12.57 })).is_none());
        assert!(drone(&json!({ "id": "X", "lat": 0.0, "lon": 0.0 })).is_none());
    }

    #[test]
    fn discovery_window() {
        let mut b = bridge();
        // Closed: a new device is only held for the list.
        assert!(b.on_event("ism", &weather(), None, 0.0).is_empty());
        assert!(b.held.contains_key("nexus_th/1/123"));
        b.open_window(100.0);
        assert_eq!(b.window_left(100.0 + WINDOW_S - 60.0), 60.0);
        assert!(!b.on_event("ism", &weather(), None, 200.0).is_empty());
        assert!(b.held.is_empty() && b.devices.contains_key("nexus_th/1/123"));
        // After the window: the device already sent keeps going, a new one is held.
        let late = 100.0 + WINDOW_S + 1.0;
        assert_eq!(b.window_left(late), 0.0);
        assert_eq!(b.on_event("ism", &weather(), None, late).len(), 1);
        let mut other = weather();
        other["id"] = json!("77");
        assert!(b.on_event("ism", &other, None, late).is_empty());
        // Allowed by hand, it is announced outside the window.
        b.allow("nexus_th/1/77");
        assert!(b.on_event("ism", &other, None, late + 1.0).iter().any(|m| m.retain));
        // Denied, nothing goes out even in a window.
        b.open_window(late);
        let mut third = weather();
        third["id"] = json!("88");
        _ = b.deny("nexus_th/1/88");
        assert!(b.on_event("ism", &third, None, late + 2.0).is_empty());
    }

    #[test]
    fn forget_empties_retained_configs() {
        let mut b = bridge();
        b.open_window(0.0);
        let sent: BTreeSet<String> = b.on_event("ism", &weather(), None, 1.0).into_iter().filter(|m| m.retain).map(|m| m.topic).collect();
        let gone = b.forget("nexus_th/1/123");
        assert_eq!(gone.iter().map(|m| m.topic.clone()).collect::<BTreeSet<_>>(), sent);
        assert!(gone.iter().all(|m| m.retain && m.payload.is_empty()));
        assert!(!b.devices.contains_key("nexus_th/1/123"));
        assert!(b.forget("nexus_th/1/123").is_empty());
        // Saved and loaded, the list of sent topics survives (so Forget works after a restart).
        b.on_event("ism", &weather(), None, 2.0);
        let back: Bridge = serde_json::from_str(&serde_json::to_string(&b).unwrap()).unwrap();
        assert_eq!(back.devices, b.devices);
        assert_eq!(back.window_left(3.0), 0.0);
    }

    #[test]
    fn relink_after_battery_change() {
        let mut b = bridge();
        b.open_window(0.0);
        b.on_event("ism", &weather(), None, 1.0);
        let mut fresh = weather();
        fresh["id"] = json!("200");
        b.window_until = 0.0;
        assert!(b.on_event("ism", &fresh, None, 2.0).is_empty());
        // The old sensor was heard just now: no candidate yet.
        assert!(b.relink_candidates("nexus_th/1/200", 2.0).is_empty());
        assert_eq!(b.relink_candidates("nexus_th/1/200", 1.0 + SILENT_S), ["nexus_th/1/123"]);
        // Another channel is not a candidate.
        assert!(b.relink_candidates("nexus_th/2/200", 1.0 + SILENT_S).is_empty());
        b.relink("nexus_th/1/200", "nexus_th/1/123");
        let m = b.on_event("ism", &fresh, None, 400.0);
        assert_eq!(m.last().unwrap().topic, "rustsdr/nexus_th/1/123");
        assert!(b.held.is_empty());
    }

    #[test]
    fn meter_records() {
        let p = json!({ "protocol": "wM-Bus T1", "id": "ABC 12345678", "device_type": "Gas meter", "manufacturer": "ABC",
            "encrypted": true, "decrypted": true, "records": [
            { "quantity": "Volume", "value": 28504.27, "unit": "m³", "storage": 0, "tariff": 0, "subunit": 0, "function": "instantaneous" },
            { "quantity": "Volume", "value": 28000.0, "unit": "m³", "storage": 1, "tariff": 0, "subunit": 0, "function": "instantaneous" },
            { "quantity": "Energy", "value": 4.5, "unit": "MWh", "storage": 0, "tariff": 0, "subunit": 0, "function": "instantaneous" },
            { "quantity": "Fabrication number", "value": "12345678", "unit": "", "storage": 0, "tariff": 0, "subunit": 0, "function": "instantaneous" },
        ]});
        let d = device("wmbus", &p, None).unwrap();
        assert_eq!(Value::Object(d.values), json!({ "gas_m3": 28504.27, "energy_kwh": 4500.0 }));
        assert_eq!(d.manufacturer, "ABC");
        // Still encrypted: nothing to send.
        let mut locked = p.clone();
        locked["decrypted"] = json!(false);
        assert!(device("wmbus", &locked, None).is_none());
    }

    #[test]
    fn raw_ook_signal() {
        assert_eq!(signed_timings(&[400, 1200, 400, 9000]), [400, -1200, 400, -9000]);
        let p = json!({ "pulses_us": [500, 1000, 500, 8000], "rssi_db": -42.5, "freq_hz": 12000.0, "fsk": false, "guess": [] });
        let m = raw_signal("rustsdr", &p, 433_932_000.4).unwrap();
        assert_eq!((m.topic.as_str(), m.retain), ("rustsdr/rf/raw", false));
        assert_eq!(serde_json::from_str::<Value>(&m.payload).unwrap(),
            json!({ "timings": [500, -1000, 500, -8000], "frequency": 433_932_000, "modulation": "OOK", "rssi_db": -42.5 }));
        // FSK bursts and events without pulses are not raw OOK signals.
        assert!(raw_signal("rustsdr", &json!({ "pulses_us": [500, 500], "fsk": true }), 868e6).is_none());
        assert!(raw_signal("rustsdr", &json!({ "protocol": "Nexus-TH" }), 433.92e6).is_none());
    }

    #[test]
    fn station_birth() {
        let m = bridge().birth();
        let c = config(&m, "homeassistant/binary_sensor/rustsdr_ab12/config");
        assert_eq!((c["state_topic"].as_str(), c["device_class"].as_str()), (Some("rustsdr/status"), Some("connectivity")));
        assert_eq!(m[1], Msg { topic: "rustsdr/status".into(), payload: "online".into(), retain: true });
        assert_eq!(slug("Nexus-TH"), "nexus_th");
        assert_eq!(slug("home 01234567 · node 3"), "home_01234567_node_3");
        assert_eq!(slug("--"), "0");
    }
}
