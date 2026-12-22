//! Home Assistant MQTT discovery for decoded devices: which devices may be sent, their topics,
//! the retained discovery configs (sensors, binary sensors, device triggers), the value table,
//! the discovery window, allow and deny lists, re-linking after a battery change, and "Forget".
//! Pure: no network and no clock (the caller passes `now` in seconds).
//!
//! Topics: readings as JSON on `<prefix>/<protocol>/<channel>/<id>`, button presses as plain text
//! on `…/action`, the station's `online`/`offline` (MQTT last will) on `<prefix>/status`, configs on
//! `homeassistant/<component>/<unique_id>/config`.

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

/// Words in a model or protocol name that mean the device goes with a person: trackers, phones,
/// wearables, body scales, toothbrushes, a car's tyres, beacons.
const PERSONAL_WORDS: [&str; 21] = [
    "tracker", "tag", "gtag", "airpods", "watch", "ticwatch", "band", "polar", "h10", "scale", "skale", "toothbrush",
    "tpms", "xoss", "nyon", "ibeacon", "teltonika", "fmt100", "phone", "drone", "remote_id",
];
/// Readings about a body.
const PERSONAL_KEYS: [&str; 6] = ["heart", "weight", "impedance", "steps", "bmi", "body"];

fn personal(name: &str) -> bool {
    let s = slug(name);
    s.split('_').any(|w| PERSONAL_WORDS.contains(&w)) || s.contains("remote_id")
}

/// The device an event describes, or `None` when it must not be sent: a failed check, a kind
/// other than the five device decoders, anything that goes with a person, encrypted readings, a
/// Bluetooth advert without a sensor model and readings (or without the stable hash
/// `stable_id`), and events with neither readings nor a command.
pub fn device(kind: &str, p: &Value, stable_id: Option<&str>) -> Option<Device> {
    if p["crc_ok"] == false {
        return None;
    }
    let protocol = p["protocol"].as_str()?;
    let model = p["model"].as_str().unwrap_or(protocol);
    if personal(protocol) || personal(model) {
        return None;
    }
    let mut values = match kind {
        "wmbus" => meter_values(p),
        "ism" | "zwave" | "zigbee" | "ble_adv" => p["values"].as_object().cloned().unwrap_or_default(),
        _ => return None,
    };
    if values.get("encrypted") == Some(&Value::Bool(true)) || p["encrypted"] == true && p["decrypted"] != true {
        return None;
    }
    values.retain(|_, v| v.is_number() || v.is_boolean() || v.as_str().is_some_and(|s| !s.is_empty()));
    if values.keys().any(|k| PERSONAL_KEYS.contains(&k.split('_').next().unwrap_or(""))) {
        return None;
    }
    let cmd = p["cmd"].as_str().filter(|c| !c.is_empty()).map(str::to_string);
    if values.is_empty() && cmd.is_none() {
        return None;
    }
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let (id, channel, name) = if kind == "ble_adv" {
        // The advert's own "id" is a per-session label; only the salted hash is stable.
        let id = stable_id.filter(|s| !s.is_empty())?.to_string();
        let name = format!("{model} {}", id.chars().take(4).collect::<String>());
        (id, "0".to_string(), name)
    } else {
        let id = text(&p["id"]);
        // Only 433/868 MHz devices have a channel switch; others' "channel" is a radio channel.
        let ch = p["channel"].clone();
        let channel = if kind == "ism" && !ch.is_null() { slug(&text(&ch)) } else { "0".into() };
        let name = if channel == "0" { format!("{model} {id}") } else { format!("{model} {id} ch {}", text(&ch)) };
        (id, channel, name)
    };
    Some(Device {
        key: format!("{}/{channel}/{}", slug(protocol), slug(&id)),
        name,
        manufacturer: p["manufacturer"].as_str().unwrap_or(protocol).to_string(),
        model: model.to_string(),
        values,
        cmd,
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
const UNITS: [(&str, &str, &str); 39] = [
    ("_ug_m3", "µg/m³", ""),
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
    ("_m3", "m³", "volume"),
    ("_min", "min", "duration"),
    ("_s", "s", "duration"),
    ("_h", "h", "duration"),
    ("_km", "km", "distance"),
    ("_cm", "cm", "distance"),
    ("_mm", "mm", "distance"),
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
        "wet" => "moisture",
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
        let Some(d) = device(kind, p, stable_id) else { return Vec::new() };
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
                // Text readings (a mode, a button event): no unit and no state class.
                _ => "sensor",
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
        // An advert without a sensor model, and an encrypted one, are never sent.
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
    fn people_are_never_sent() {
        let mut b = bridge();
        b.open_window(0.0);
        for (kind, p) in [
            ("ble_adv", json!({ "protocol": "BLE", "model": "itag_tracker", "values": { "battery_pct": 80 } })),
            ("ble_adv", json!({ "protocol": "BLE", "model": "polar_h10", "values": { "heart_rate_bpm": 72 } })),
            ("ble_adv", json!({ "protocol": "BLE", "model": "xiaomi_scale", "values": { "weight_kg": 70.1 } })),
            ("ble_adv", json!({ "protocol": "BLE", "model": "bthome", "values": { "weight_kg": 70.1 } })),
            ("ism", json!({ "protocol": "tpms_toyota", "id": "1A2B3C", "values": { "pressure_kpa": 230 } })),
            ("remote_id", json!({ "protocol": "Remote ID", "id": "X", "values": { "altitude_m": 50 } })),
            ("adsb", json!({ "protocol": "ADS-B", "id": "4CA123", "values": { "altitude_ft": 3000 } })),
            ("ism", json!({ "protocol": "Nexus-TH", "id": "1", "crc_ok": false, "values": { "temperature_c": 3 } })),
        ] {
            assert!(b.on_event(kind, &p, Some("cafe"), 1.0).is_empty(), "{p}");
        }
        assert!(b.held.is_empty() && b.devices.is_empty());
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
