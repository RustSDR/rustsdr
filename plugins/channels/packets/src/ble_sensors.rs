//! Sensor readings carried in Bluetooth LE adverts: the open BTHome format (v1 and v2), Xiaomi
//! MiBeacon frames (objects in `ble_sensors_mi`), Qingping records, the ATC1441 / PVVX custom
//! firmware layouts for reflashed Telink thermometers, b-parasite and the pink MiFlora.
//!
//! The Qingping product ids and records follow qingping-ble (github.com/Bluetooth-Devices/
//! qingping-ble), MIT, © the qingping-ble authors; see THIRD_PARTY.md.
//!
//! Several formats carry the sender's MAC inside the payload; it is skipped, never reported.
//! Encrypted payloads report the model and `"encrypted": true` only, unless the owner entered the
//! device's key: then MiBeacon v4/v5 and BTHome v2 (AES-CCM) and Victron (AES-CTR) are decrypted.
//!
//! Adding a model: write one `fn(&Adv) -> Option<(&'static str, Values)>` and list it in
//! [`DECODERS`]; the first one that returns `Some` wins.

use serde_json::{Map, Value, json};

pub type Values = Map<String, Value>;

/// One advert's parts a decoder may look at.
pub struct Adv<'a> {
    /// Service data (AD type 0x16): 16-bit UUID and the bytes after it.
    pub service: &'a [(u16, &'a [u8])],
    /// Manufacturer data (AD type 0xFF): company id and the bytes after it.
    pub mfg: Option<(u16, &'a [u8])>,
    pub name: Option<&'a str>,
    /// The key the owner entered for this sender: (its address as written, MSB first; the key).
    pub key: Option<([u8; 6], [u8; 16])>,
}

impl Adv<'_> {
    fn svc(&self, uuid: u16) -> Option<&[u8]> {
        self.service.iter().find(|s| s.0 == uuid).map(|s| s.1)
    }
    fn named(&self, prefix: &str) -> bool {
        self.name.is_some_and(|n| n.starts_with(prefix))
    }
}

type Decoder = fn(&Adv) -> Option<(&'static str, Values)>;

const DECODERS: &[Decoder] = &[
    bthome_v2,
    bthome_v1,
    mibeacon,
    qingping,
    telink_181a,
    b_parasite,
    miflora_fd50,
];

/// The sensor model and its readings, when the advert carries a known format.
pub fn decode(
    service_data: &[(u16, &[u8])],
    manufacturer: Option<(u16, &[u8])>,
    name: Option<&str>,
) -> Option<(&'static str, Values)> {
    decode_keyed(service_data, manufacturer.as_slice(), name, None)
}

/// [`decode`] with every manufacturer record of the advert and the key the owner entered for this
/// sender, if any. Each decoder in turn is shown each record, so a sensor's record is read even
/// when another one (an Apple iBeacon, say) comes before or after it.
pub fn decode_keyed(
    service_data: &[(u16, &[u8])],
    manufacturer: &[(u16, &[u8])],
    name: Option<&str>,
    key: Option<([u8; 6], [u8; 16])>,
) -> Option<(&'static str, Values)> {
    let advs: Vec<Adv> = if manufacturer.is_empty() { vec![None] } else { manufacturer.iter().copied().map(Some).collect() }
        .into_iter()
        .map(|mfg| Adv {
            service: service_data,
            mfg,
            name,
            key,
        })
        .collect();
    DECODERS
        .iter()
        .chain(crate::ble_sensors_b::DECODERS_B)
        .chain(crate::ble_sensors_d::DECODERS_D)
        .chain(crate::ble_sensors_c::DECODERS_C)
        .find_map(|d| advs.iter().find_map(|a| d(a)))
}

fn u16le(s: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*s.get(i)?, *s.get(i + 1)?]))
}
fn i16le(s: &[u8], i: usize) -> Option<i16> {
    u16le(s, i).map(|v| v as i16)
}
fn u16be(s: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*s.get(i)?, *s.get(i + 1)?]))
}
/// Little-endian unsigned integer of any width up to 8 bytes.
fn uint(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, &x| a << 8 | x as u64)
}
fn sint(b: &[u8]) -> i64 {
    let n = b.len() as u32 * 8;
    let v = uint(b) as i64;
    if (1..64).contains(&n) && v >> (n - 1) & 1 == 1 {
        v - (1 << n)
    } else {
        v
    }
}
fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}
fn put(m: &mut Values, k: &str, v: impl Into<Value>) {
    m.insert(k.into(), v.into());
}
fn encrypted() -> Values {
    let mut m = Values::new();
    put(&mut m, "encrypted", true);
    m
}

// --- BTHome (bthome.io) ---

/// Object id, values key ("" = not shown), size in bytes, signed, divisor (0 = on/off).
#[rustfmt::skip]
const BTHOME: &[(u8, &str, usize, bool, f64)] = &[
    (0x00, "", 1, false, 1.0), // packet id
    (0x01, "battery_pct", 1, false, 1.0),
    (0x02, "temperature_c", 2, true, 100.0),
    (0x03, "humidity", 2, false, 100.0),
    (0x04, "pressure_hpa", 3, false, 100.0),
    (0x05, "illuminance_lux", 3, false, 100.0),
    (0x06, "weight_kg", 2, false, 100.0),
    (0x07, "weight_lb", 2, false, 100.0),
    (0x08, "dew_point_c", 2, true, 100.0),
    (0x09, "count", 1, false, 1.0),
    (0x0A, "energy_kwh", 3, false, 1000.0),
    (0x0B, "power_w", 3, false, 100.0),
    (0x0C, "voltage_v", 2, false, 1000.0),
    (0x0D, "pm2_5_ug_m3", 2, false, 1.0),
    (0x0E, "pm10_ug_m3", 2, false, 1.0),
    (0x0F, "generic", 1, false, 0.0),
    (0x10, "power_on", 1, false, 0.0),
    (0x11, "open", 1, false, 0.0),
    (0x12, "co2_ppm", 2, false, 1.0),
    (0x13, "tvoc_ug_m3", 2, false, 1.0),
    (0x14, "moisture_pct", 2, false, 100.0),
    (0x15, "battery_low", 1, false, 0.0),
    (0x16, "battery_charging", 1, false, 0.0),
    (0x17, "carbon_monoxide", 1, false, 0.0),
    (0x18, "cold", 1, false, 0.0),
    (0x19, "connected", 1, false, 0.0),
    (0x1A, "door_open", 1, false, 0.0),
    (0x1B, "garage_door_open", 1, false, 0.0),
    (0x1C, "gas_detected", 1, false, 0.0),
    (0x1D, "heat", 1, false, 0.0),
    (0x1E, "light", 1, false, 0.0),
    (0x1F, "unlocked", 1, false, 0.0),
    (0x20, "wet", 1, false, 0.0),
    (0x21, "motion", 1, false, 0.0),
    (0x22, "moving", 1, false, 0.0),
    (0x23, "occupied", 1, false, 0.0),
    (0x24, "plugged_in", 1, false, 0.0),
    (0x25, "present", 1, false, 0.0),
    (0x26, "problem", 1, false, 0.0),
    (0x27, "running", 1, false, 0.0),
    (0x28, "safety", 1, false, 0.0),
    (0x29, "smoke", 1, false, 0.0),
    (0x2A, "sound", 1, false, 0.0),
    (0x2B, "tamper", 1, false, 0.0),
    (0x2C, "vibration", 1, false, 0.0),
    (0x2D, "window_open", 1, false, 0.0),
    (0x2E, "humidity", 1, false, 1.0),
    (0x2F, "moisture_pct", 1, false, 1.0),
    (0x3D, "count", 2, false, 1.0),
    (0x3E, "count", 4, false, 1.0),
    (0x3F, "rotation_deg", 2, true, 10.0),
    (0x40, "distance_mm", 2, false, 1.0),
    (0x41, "distance_m", 2, false, 10.0),
    (0x42, "duration_s", 3, false, 1000.0),
    (0x43, "current_a", 2, false, 1000.0),
    (0x44, "speed_m_s", 2, false, 100.0),
    (0x45, "temperature_c", 2, true, 10.0),
    (0x46, "uv", 1, false, 10.0),
    (0x47, "volume_l", 2, false, 10.0),
    (0x48, "volume_ml", 2, false, 1.0),
    (0x49, "flow_m3_h", 2, false, 1000.0),
    (0x4A, "voltage_v", 2, false, 10.0),
    (0x4B, "gas_m3", 3, false, 1000.0),
    (0x4C, "gas_m3", 4, false, 1000.0),
    (0x4D, "energy_kwh", 4, false, 1000.0),
    (0x4E, "volume_l", 4, false, 1000.0),
    (0x4F, "water_l", 4, false, 1000.0),
    (0x50, "timestamp", 4, false, 1.0),
    (0x51, "acceleration_m_s2", 2, false, 1000.0),
    (0x52, "gyroscope_deg_s", 2, false, 1000.0),
    (0x55, "volume_storage_l", 4, false, 1000.0),
    (0x56, "conductivity_us_cm", 2, false, 1.0),
    (0x57, "temperature_c", 1, true, 1.0),
    (0x59, "count", 1, true, 1.0),
    (0x5A, "count", 2, true, 1.0),
    (0x5B, "count", 4, true, 1.0),
    (0x5C, "power_w", 4, true, 100.0),
    (0x5D, "current_a", 2, true, 1000.0),
    (0x5E, "direction_deg", 2, false, 100.0),
    (0x5F, "precipitation_mm", 2, false, 10.0),
    (0x60, "channel", 1, false, 1.0),
    (0x61, "rotational_speed_rpm", 2, false, 1.0),
    (0x62, "speed_m_s", 4, true, 1_000_000.0),
    (0x63, "acceleration_m_s2", 4, true, 1_000_000.0),
    (0x64, "light_level", 1, false, 1.0),
    (0x65, "settings_revision", 1, false, 1.0),
    (0x66, "frequency_hz", 2, false, 100.0),
    (0x67, "progress_pct", 1, false, 1.0),
    (0xF0, "device_type_id", 2, false, 1.0),
];

fn button_event(v: u8) -> Value {
    match v {
        0x00 => "none".into(),
        0x01 => "press".into(),
        0x02 => "double_press".into(),
        0x03 => "triple_press".into(),
        0x04 => "long_press".into(),
        0x05 => "long_double_press".into(),
        0x06 => "long_triple_press".into(),
        0x80 => "hold_press".into(),
        0xFE => "hold".into(),
        _ => v.into(),
    }
}

/// Adds a reading; a repeated key (four buttons, two temperatures) becomes key_2, key_3, …
fn add(m: &mut Values, k: &str, v: Value) {
    if k.is_empty() {
        return;
    }
    let key = (1..)
        .map(|i| {
            if i == 1 {
                k.to_string()
            } else {
                format!("{k}_{i}")
            }
        })
        .find(|k| !m.contains_key(k))
        .unwrap();
    m.insert(key, v);
}

fn scaled(raw: i64, div: f64) -> Value {
    if div == 0.0 {
        json!(raw != 0)
    } else if div == 1.0 {
        json!(raw)
    } else {
        json!(raw as f64 / div)
    }
}

/// BTHome v2 objects (after the device-info byte). Stops at an unknown id, whose size is unknown.
fn bthome_objects(mut s: &[u8]) -> Values {
    let mut m = Values::new();
    while let [id, rest @ ..] = s {
        let n = match id {
            0x3A => {
                let Some(&b) = rest.first() else { break };
                add(&mut m, "button", button_event(b));
                1
            }
            0x3C => {
                let [ev, steps, ..] = rest else { break };
                let v = match ev {
                    1 => -(*steps as i64),
                    2 => *steps as i64,
                    _ => 0,
                };
                add(&mut m, "dimmer_steps", json!(v));
                2
            }
            0x58 => {
                let Some(&b) = rest.first() else { break };
                add(&mut m, "temperature_c", json!(r2(b as i8 as f64 * 0.35)));
                1
            }
            // Text and raw bytes: a length byte, then the data.
            0x53 | 0x54 => {
                let Some(&l) = rest.first() else { break };
                let l = l as usize + 1;
                if *id == 0x53
                    && let Some(t) = rest.get(1..l)
                {
                    add(&mut m, "text", String::from_utf8_lossy(t).into());
                }
                l
            }
            // Firmware version, stored lowest part first.
            0xF1 | 0xF2 => {
                let n = if *id == 0xF1 { 4 } else { 3 };
                let Some(b) = rest.get(..n) else { break };
                let v: Vec<String> = b.iter().rev().map(u8::to_string).collect();
                add(&mut m, "firmware", v.join(".").into());
                n
            }
            _ => {
                let Some(&(_, k, n, signed, div)) = BTHOME.iter().find(|o| o.0 == *id) else {
                    break;
                };
                let Some(b) = rest.get(..n) else { break };
                let raw = if signed { sint(b) } else { uint(b) as i64 };
                add(&mut m, k, scaled(raw, div));
                n
            }
        };
        s = rest.get(n..).unwrap_or(&[]);
    }
    m
}

/// The model of a BTHome sender: from its name, else from Shelly's manufacturer data.
fn bthome_model(a: &Adv) -> &'static str {
    const NAMES: &[(&str, &str)] = &[
        ("SBBT-002", "shelly_blu_button1"),
        ("SBBT-", "shelly_blu_switch4"),
        ("SBDW-", "shelly_blu_door_window"),
        ("SBHT-", "shelly_blu_ht"),
        ("SBMO-", "shelly_blu_motion"),
        ("ATC", "xiaomi_lywsd03mmc_pvvx"),
        ("THB1", "tuya_thb1"),
        ("BTH01", "tuya_bth01"),
        ("TH05F", "tuya_th05f"),
        ("asensor_", "april_brother_n07"),
        ("prst", "b_parasite_v2"),
    ];
    if let Some(&(_, m)) = NAMES.iter().find(|(p, _)| a.named(p)) {
        return m;
    }
    // Shelly (company 0x0BA9): flags record, then 0x0B and a 16-bit model id.
    match a.mfg {
        Some((0x0BA9, m)) if m.get(3) == Some(&0x0B) => match u16le(m, 4) {
            Some(1) => "shelly_blu_button1",
            Some(2) => "shelly_blu_door_window",
            Some(3) => "shelly_blu_ht",
            Some(5) => "shelly_blu_motion",
            Some(7) => "shelly_blu_switch4",
            _ => "bthome",
        },
        _ => "bthome",
    }
}

/// BTHome v2 (UUID 0xFCD2): device-info byte (bit 0 encrypted, bits 5–7 version 2), then objects.
fn bthome_v2(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a.svc(0xFCD2)?;
    let info = *s.first()?;
    if info >> 5 != 2 {
        return None;
    }
    let model = bthome_model(a);
    if info & 1 != 0 {
        return Some((
            model,
            bthome_open(a, s).map_or_else(encrypted, |p| bthome_objects(&p)),
        ));
    }
    Some((model, bthome_objects(&s[1..])))
}

/// BTHome v2 encrypted (bthome.io/encryption): info byte, ciphertext, counter (4, LE), MIC (4).
/// AES-CCM, nonce = MAC (as written) + UUID FCD2 (LE) + info byte + counter, no AAD.
fn bthome_open(a: &Adv, s: &[u8]) -> Option<Vec<u8>> {
    let (mac, key) = a.key?;
    let n = s.len().checked_sub(8).filter(|&n| n > 1)?;
    let nonce = [&mac[..], &[0xD2, 0xFC, s[0]], &s[n..n + 4]].concat();
    crate::zwave_sec::ccm_open(&key, &nonce, &[], &s[1..n], &s[n + 4..])
}

/// BTHome v1: UUID 0x181C plain, 0x181E encrypted. Each object: header (bits 5–7 format: 0
/// unsigned, 1 signed; bits 0–4 size including the id), object id, value.
fn bthome_v1(a: &Adv) -> Option<(&'static str, Values)> {
    if a.svc(0x181E).is_some() {
        return Some(("bthome", encrypted()));
    }
    let mut s = a.svc(0x181C)?;
    let mut m = Values::new();
    while let [h, rest @ ..] = s {
        let n = (h & 0x1F) as usize;
        let Some([id, b @ ..]) = rest.get(..n) else {
            break;
        };
        let entry = BTHOME.iter().find(|o| o.0 == *id);
        if let Some(&(_, k, _, _, div)) = entry
            && h >> 5 <= 1
            && !b.is_empty()
        {
            let raw = if h >> 5 == 1 { sint(b) } else { uint(b) as i64 };
            add(&mut m, k, scaled(raw, div));
        }
        s = &rest[n..];
    }
    (!m.is_empty()).then_some(("bthome", m))
}

// --- Xiaomi MiBeacon (UUID 0xFE95) ---

/// Frame control (LE): bit 3 encrypted, 4 MAC present, 5 capability byte present, 6 object
/// present. Then product id, frame counter, [MAC reversed], [capability], objects (id LE, size, value).
fn mibeacon(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a.svc(0xFE95)?;
    let fc = u16le(s, 0)?;
    let product = u16le(s, 2)?;
    let known = crate::ble_sensors_mi::model(product);
    let model = known.unwrap_or("xiaomi_mibeacon");
    // Where the objects start: after [MAC] and [capability; bit 5: two I/O capability bytes].
    let mac = 5 + if fc & 0x10 != 0 { 6 } else { 0 };
    let at = if fc & 0x20 == 0 {
        Some(mac)
    } else {
        s.get(mac)
            .map(|c| mac + 1 + if c & 0x20 != 0 { 2 } else { 0 })
    };
    if fc & 0x08 != 0 {
        let p = at.and_then(|i| mibeacon_open(a, s, fc, i));
        return Some((
            model,
            p.map_or_else(encrypted, |p| crate::ble_sensors_mi::objects(product, &p)),
        ));
    }
    let i = at?;
    let mut m = Values::new();
    if fc & 0x40 != 0 {
        m = crate::ble_sensors_mi::objects(product, &s[i.min(s.len())..]);
    }
    (known.is_some() || !m.is_empty()).then_some((model, m))
}

/// MiBeacon v4/v5 encrypted objects (frame version, bits 12–15, at least 4): after the plain
/// header come the ciphertext, a 3-byte extended counter and a 4-byte tag. AES-CCM, nonce = MAC
/// (air order, LSB first) + product id + frame counter + extended counter, AAD = 0x11.
fn mibeacon_open(a: &Adv, s: &[u8], fc: u16, at: usize) -> Option<Vec<u8>> {
    let (mac, key) = a.key?;
    let n = s
        .len()
        .checked_sub(7)
        .filter(|&n| fc >> 12 >= 4 && fc & 0x40 != 0 && n > at)?;
    let mut nonce: Vec<u8> = mac.iter().rev().copied().collect();
    nonce.extend(&s[2..5]);
    nonce.extend(&s[n..n + 3]);
    crate::zwave_sec::ccm_open(&key, &nonce, &[0x11], &s[at..n], &s[n + 3..])
}

// --- Qingping (UUID 0xFDCD) ---

/// Product ids and records as qingping-ble (MIT) reads them.
fn qingping_model(product: u8) -> &'static str {
    match product {
        0x04 => "qingping_cgh1",
        0x01 | 0x07 | 0x16 => "qingping_cgg1",
        0x09 => "qingping_cgp1w",
        0x0C => "qingping_cgd1",
        0x0E | 0x24 => "qingping_cgdn1",
        0x0F => "qingping_cgm1",
        0x10 => "qingping_cgdk2",
        0x12 => "qingping_cgpr1",
        0x15 => "qingping_cgf1w",
        0x18 | 0x26 => "qingping_cgp23w",
        0x1E => "qingping_cgc1",
        0x33 | 0x5D => "qingping_cgp22c",
        0x4F => "qingping_cgg3",
        0x52 | 0x62 => "qingping_cgr1pc",
        _ => "qingping",
    }
}

/// Flags (bit 6: event frame), product id, MAC reversed (skipped), then records: type, size,
/// value. Door state 0 open, 1 closed, 2 left open. Battery 0xFF means mains powered.
fn qingping(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a.svc(0xFDCD)?;
    let product = *s.get(1)?;
    let mut m = Values::new();
    let mut last = None;
    let mut i = 8;
    while let (Some(&t), Some(&n)) = (s.get(i), s.get(i + 1))
        && let Some(v) = s.get(i + 2..i + 2 + n as usize)
    {
        let tenths = |k| u16le(v, k).map(|x| x as f64 / 10.0);
        match (t, n) {
            (0x01, 4) => {
                put(
                    &mut m,
                    "temperature_c",
                    i16le(v, 0).map(|x| x as f64 / 10.0),
                );
                put(&mut m, "humidity", tenths(2));
            }
            (0x02, 1) => put(&mut m, "battery_pct", if v[0] == 0xFF { 100 } else { v[0] }),
            (0x04, 1) => {
                put(&mut m, "open", v[0] != 1);
                put(&mut m, "left_open", v[0] == 2);
            }
            (0x07, 2) => put(&mut m, "pressure_hpa", tenths(0)),
            (0x08, 4) => {
                put(&mut m, "motion", v[0] != 0);
                // In an event frame the last three bytes are not the light level.
                if s[0] & 0x40 == 0 {
                    put(&mut m, "illuminance_lux", uint(&v[1..]));
                }
            }
            (0x11, 1) => put(&mut m, "light", v[0] != 0),
            (0x15, 2) => put(&mut m, "voc_index", u16le(v, 0)),
            (0x19, 1) => put(&mut m, "noise_db", v[0]),
            (0x09, 4) => put(&mut m, "illuminance_lux", uint(v)),
            (0x12, 4) => {
                put(&mut m, "pm2_5_ug_m3", u16le(v, 0));
                put(&mut m, "pm10_ug_m3", u16le(v, 2));
            }
            (0x13, 2) => put(&mut m, "co2_ppm", u16le(v, 0)),
            _ => {}
        }
        last = Some((t, v));
        i += 2 + n as usize;
    }
    // The contact sensor's long frame ends with a one-byte 0x0F record: 0 = open.
    if product == 0x04
        && !m.contains_key("open")
        && let Some((0x0F, [b])) = last
    {
        put(&mut m, "open", *b == 0);
    }
    (!m.is_empty()).then_some((qingping_model(product), m))
}

// --- UUID 0x181A: ATC1441 / PVVX custom firmware, b-parasite ---

/// Custom firmware model from the name (or the Xiaomi OUI A4:C1:38 in the payload's MAC).
fn telink_model(a: &Adv, oui: bool, pvvx: bool) -> Option<&'static str> {
    const M: [[&str; 3]; 2] = [
        [
            "xiaomi_lywsd03mmc_atc",
            "qingping_cgg1_atc",
            "qingping_cgdk2_atc",
        ],
        [
            "xiaomi_lywsd03mmc_pvvx",
            "qingping_cgg1_pvvx",
            "qingping_cgdk2_pvvx",
        ],
    ];
    let k = if a.named("CGG") {
        1
    } else if a.named("CGD") {
        2
    } else if oui || a.named("ATC") {
        0
    } else {
        return None;
    };
    Some(M[pvvx as usize][k])
}

/// ATC1441 (13 bytes, big-endian): MAC, temperature /10, humidity, battery, mV, counter.
/// PVVX (15 bytes, little-endian): MAC reversed, temperature /100, humidity /100, mV, battery,
/// counter, flags. Encrypted: 8 (ATC1441) or 11 (PVVX) bytes.
fn telink_181a(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a.svc(0x181A)?;
    let mut m = Values::new();
    match s.len() {
        13 => {
            let model = telink_model(a, s[..3] == [0xA4, 0xC1, 0x38], false)?;
            put(&mut m, "temperature_c", u16be(s, 6)? as i16 as f64 / 10.0);
            put(&mut m, "humidity", s[8]);
            put(&mut m, "battery_pct", s[9]);
            put(&mut m, "voltage_v", u16be(s, 10)? as f64 / 1000.0);
            Some((model, m))
        }
        15 => {
            let model = telink_model(a, s[3..6] == [0x38, 0xC1, 0xA4], true)?;
            put(&mut m, "temperature_c", i16le(s, 6)? as f64 / 100.0);
            put(&mut m, "humidity", u16le(s, 8)? as f64 / 100.0);
            put(&mut m, "voltage_v", u16le(s, 10)? as f64 / 1000.0);
            put(&mut m, "battery_pct", s[12]);
            Some((model, m))
        }
        8 | 11 => Some((telink_model(a, false, s.len() == 11)?, encrypted())),
        _ => None,
    }
}

/// b-parasite v1 (16+ bytes): S[0] high nibble protocol version (1: temperature /1000, 2:
/// /100), bit 0 lux present; then counter, mV, temperature, humidity and moisture as
/// fractions of 65535, MAC (skipped), lux. All big-endian.
fn b_parasite(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a.svc(0x181A)?;
    let ver = s.first()? >> 4;
    if s.len() < 16 || !(1..=2).contains(&ver) {
        return None;
    }
    let mut m = Values::new();
    let t = u16be(s, 4)? as i16 as f64;
    put(
        &mut m,
        "temperature_c",
        if ver == 1 { t / 1000.0 } else { t / 100.0 },
    );
    put(&mut m, "humidity", r2(u16be(s, 6)? as f64 / 655.35));
    put(&mut m, "moisture_pct", r2(u16be(s, 8)? as f64 / 655.35));
    put(&mut m, "voltage_v", u16be(s, 2)? as f64 / 1000.0);
    if s[0] & 1 != 0 {
        put(&mut m, "illuminance_lux", u16be(s, 16)?);
    }
    Some(("b_parasite", m))
}

/// MiFlora HHCCJCY10 (UUID 0xFD50, 9 bytes, big-endian): moisture, temperature /10, lux (24-bit),
/// battery, conductivity.
fn miflora_fd50(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a.svc(0xFD50).filter(|s| s.len() == 9)?;
    let mut m = Values::new();
    put(&mut m, "moisture_pct", s[0]);
    put(&mut m, "temperature_c", u16be(s, 1)? as i16 as f64 / 10.0);
    put(
        &mut m,
        "illuminance_lux",
        u32::from_be_bytes([0, s[3], s[4], s[5]]),
    );
    put(&mut m, "battery_pct", s[6]);
    put(&mut m, "conductivity_us_cm", u16be(s, 7)?);
    Some(("xiaomi_miflora_hhccjcy10", m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    fn with(uuid: u16, name: Option<&str>, mfg: Option<&str>, svc: &str) -> (&'static str, Value) {
        let s = bytes(svc);
        let m = mfg.map(bytes);
        let r = decode(&[(uuid, &s[..])], m.as_deref().map(|m| (0x0BA9, m)), name)
            .unwrap_or_else(|| panic!("{svc} not decoded"));
        (r.0, Value::Object(r.1))
    }

    fn none(uuid: u16, svc: &str) -> bool {
        decode(&[(uuid, &bytes(svc)[..])], None, None).is_none()
    }

    fn run(uuid: u16, name: &str, svc: &str) -> (&'static str, Value) {
        with(uuid, (!name.is_empty()).then_some(name), None, svc)
    }

    #[test]
    fn atc1441() {
        let (m, v) = run(0x181A, "ATC_800021", "a4c138d5d49801453e510b7b62");
        assert_eq!(m, "xiaomi_lywsd03mmc_atc");
        assert_eq!(
            v,
            json!({"temperature_c": 32.5, "humidity": 62, "battery_pct": 81, "voltage_v": 2.939})
        );
        let (m, v) = run(0x181A, "CGG_1233DC", "582d341233dc00e03e490b2c2e");
        assert_eq!(m, "qingping_cgg1_atc");
        assert_eq!(
            (v["temperature_c"].as_f64(), v["voltage_v"].as_f64()),
            (Some(22.4), Some(2.86))
        );
        let (m, v) = run(0x181A, "CGDK2_1233DC", "2d34121ee5ff00e62b640b71c0");
        assert_eq!(m, "qingping_cgdk2_atc");
        assert_eq!(
            (v["temperature_c"].as_f64(), v["humidity"].as_u64()),
            (Some(23.0), Some(43))
        );
        // No name and no Xiaomi OUI: not claimed.
        assert!(none(0x181A, "112233d5d49801453e510b7b62"));
    }

    #[test]
    fn pvvx() {
        let (m, v) = run(0x181A, "ATC_800021", "5601cf38c1a44008bd13470c64cc0f");
        assert_eq!(m, "xiaomi_lywsd03mmc_pvvx");
        assert_eq!(
            v,
            json!({"temperature_c": 21.12, "humidity": 50.53, "voltage_v": 3.143, "battery_pct": 100})
        );
        let (m, v) = run(0x181A, "CGG_1233DC", "dc3312342d582f09aa173d0b4b7c05");
        assert_eq!(m, "qingping_cgg1_pvvx");
        assert_eq!(
            (v["humidity"].as_f64(), v["battery_pct"].as_u64()),
            (Some(60.58), Some(75))
        );
        let (m, v) = run(0x181A, "CGDK2_1233DC", "ffe51e12342df8080611920b649905");
        assert_eq!(m, "qingping_cgdk2_pvvx");
        assert_eq!(
            (v["temperature_c"].as_f64(), v["voltage_v"].as_f64()),
            (Some(22.96), Some(2.962))
        );
        // Encrypted frame: model only.
        let (m, v) = run(0x181A, "ATC_89DF88", "0102030405060708090a0b");
        assert_eq!(
            (m, v),
            ("xiaomi_lywsd03mmc_pvvx", json!({"encrypted": true}))
        );
    }

    #[test]
    fn bthome_v2_newest_objects() {
        // 0x66 frequency 50.00 Hz, 0x67 progress 42 %, 0x62 speed -1.5 m/s (sint32, 1e-6).
        let (m, v) = run(0xFCD2, "", "40668813672a62a01ce9ff");
        assert_eq!(m, "bthome");
        assert_eq!(
            v,
            json!({"frequency_hz": 50.0, "progress_pct": 42, "speed_m_s": -1.5})
        );
    }

    #[test]
    fn bthome_v2_thermometers() {
        let (m, v) = run(0xFCD2, "THB1-3F9E5D", "4000ef014a02020703b8170cbc0a");
        assert_eq!(m, "tuya_thb1");
        assert_eq!(
            v,
            json!({"battery_pct": 74, "temperature_c": 17.94, "humidity": 60.72, "voltage_v": 2.748})
        );
        let (m, v) = run(0xFCD2, "BTH01-DDEEFF", "400015016402ee0903020f0c280c");
        assert_eq!(
            (m, v["temperature_c"].as_f64(), v["humidity"].as_f64()),
            ("tuya_bth01", Some(25.42), Some(38.42))
        );
        let (m, v) = run(0xFCD2, "ATC_112233", "4000840164021f0803141c");
        assert_eq!(m, "xiaomi_lywsd03mmc_pvvx");
        assert_eq!(
            v,
            json!({"battery_pct": 100, "temperature_c": 20.79, "humidity": 71.88})
        );
        let (_, v) = run(0xFCD2, "ATC_112233", "4000810cda0b10011101");
        assert_eq!(
            v,
            json!({"voltage_v": 3.034, "power_on": true, "open": true})
        );
        let (m, v) = run(0xFCD2, "asensor_7F7F", "4000100164029309038612");
        assert_eq!(
            (m, v["temperature_c"].as_f64(), v["humidity"].as_f64()),
            ("april_brother_n07", Some(24.51), Some(47.42))
        );
        let (m, v) = run(0xFCD2, "prst", "40016402d00a050000000cc80b2e492f42");
        assert_eq!(m, "b_parasite_v2");
        assert_eq!(
            v,
            json!({"battery_pct": 100, "temperature_c": 27.68, "illuminance_lux": 0.0,
                   "voltage_v": 3.016, "humidity": 73, "moisture_pct": 66})
        );
    }

    #[test]
    fn bthome_v2_shelly() {
        let mfg = "0109000b01000accbbaa6e02bc";
        let (m, v) = with(0xFCD2, Some("SBBT-002C"), Some(mfg), "40001d01643a01");
        assert_eq!(
            (m, v),
            (
                "shelly_blu_button1",
                json!({"battery_pct": 100, "button": "press"})
            )
        );
        let (m, v) = run(0xFCD2, "SBBT-EU", "44001d01643a013a003a003a00");
        assert_eq!(m, "shelly_blu_switch4");
        assert_eq!(
            v,
            json!({"battery_pct": 100, "button": "press", "button_2": "none", "button_3": "none", "button_4": "none"})
        );
        let (m, v) = run(0xFCD2, "SBDW-002C", "44005d016405fc21002d013f9601");
        assert_eq!(m, "shelly_blu_door_window");
        assert_eq!(
            v,
            json!({"battery_pct": 100, "illuminance_lux": 87.0, "window_open": true, "rotation_deg": 40.6})
        );
        // No name: the model id in Shelly's manufacturer data.
        let (m, v) = with(
            0xFCD2,
            None,
            Some("0101000b02000accbbaaf52e3c"),
            "440056016405e406012d003f0000",
        );
        assert_eq!(
            (m, &v["window_open"], v["illuminance_lux"].as_f64()),
            ("shelly_blu_door_window", &json!(false), Some(673.0))
        );
        let (m, v) = run(0xFCD2, "SBHT-003C", "44004e01642e3f3a0145df00");
        assert_eq!(m, "shelly_blu_ht");
        assert_eq!(
            v,
            json!({"battery_pct": 100, "humidity": 63, "button": "press", "temperature_c": 22.3})
        );
        let (m, v) = run(0xFCD2, "SBMO-003Z", "4400020164059033002101");
        assert_eq!(m, "shelly_blu_motion");
        assert_eq!(
            v,
            json!({"battery_pct": 100, "illuminance_lux": 132.0, "motion": true})
        );
    }

    #[test]
    fn bthome_v2_table_and_encrypted() {
        // Pressure, count, CO2, dimmer left 3 steps, firmware 1.2.3, temperature ×0.35, text.
        let (m, v) = run(0xFCD2, "", "4004ca8901092a1204043c0103f203020158f053026869");
        assert_eq!(m, "bthome");
        assert_eq!(
            v,
            json!({"pressure_hpa": 1008.1, "count": 42, "co2_ppm": 1028, "dimmer_steps": -3,
                   "firmware": "1.2.3", "temperature_c": -5.6, "text": "hi"})
        );
        let (m, v) = run(0xFCD2, "SBHT-003C", "41a1b2c3d4e5f60708090a0b0c");
        assert_eq!((m, v), ("shelly_blu_ht", json!({"encrypted": true})));
        // Version 1 in the device-info byte is not BTHome v2.
        assert!(none(0xFCD2, "200164"));
    }

    #[test]
    fn bthome_v1() {
        let (m, v) = run(0x181C, "", "2302ca090303bf13");
        assert_eq!(
            (m, v),
            ("bthome", json!({"temperature_c": 25.06, "humidity": 50.55}))
        );
        let (_, v) = run(0x181E, "", "a1b2c3d4");
        assert_eq!(v, json!({"encrypted": true}));
    }

    #[test]
    fn mibeacon() {
        let (m, v) = run(0xFE95, "", "5020aa0137dfaa33342d580d100404016602");
        assert_eq!(
            (m, v),
            (
                "xiaomi_lywsdcgq",
                json!({"temperature_c": 26.0, "humidity": 61.4})
            )
        );
        let (_, v) = run(0xFE95, "", "5020aa018ddfaa33342d580610026602");
        assert_eq!(v, json!({"humidity": 61.4}));
        let (m, v) = run(0xFE95, "", "712098004a63b6658d7cc40d071003f32600");
        assert_eq!(
            (m, v),
            ("xiaomi_miflora_hhccjcy01", json!({"illuminance_lux": 9971}))
        );
        let (_, v) = run(0xFE95, "", "712098005763b6658d7cc40d0810011e");
        assert_eq!(v, json!({"moisture_pct": 30}));
        let (m, v) = run(0xFE95, "", "70205b0475ffeeddccbbaa090410020001");
        assert_eq!((m, v), ("xiaomi_lywsd02", json!({"temperature_c": 25.6})));
        let (_, v) = run(0xFE95, "", "70205b04dcffeeddccbbaa09061002b202");
        assert_eq!(v, json!({"humidity": 69.0}));
        let (m, v) = run(
            0xFE95,
            "Qingping Temp & RH",
            "5058480b5ddc3312342d580d1004ed005b02",
        );
        assert_eq!(
            (m, v),
            (
                "qingping_cgg1",
                json!({"temperature_c": 23.7, "humidity": 60.3})
            )
        );
        let (_, v) = run(0xFE95, "", "5058480b70dc3312342d580a100148");
        assert_eq!(v, json!({"battery_pct": 72}));
        let (m, v) = run(0xFE95, "", "4030dd031d0300010100");
        assert_eq!((m, v), ("xiaomi_mue4094rt", json!({"motion": true})));
        let (m, v) = run(0xFE95, "", "5020df02383a5c014357480a10015e");
        assert_eq!((m, v), ("xiaomi_jqjcy01ym", json!({"battery_pct": 94})));
        let (_, v) = run(0xFE95, "", "5020df02283a5c014357480610025302");
        assert_eq!(v, json!({"humidity": 59.5}));
        let (m, v) = run(0xFE95, "", "71205d0183d20c6d8d7cc40d08100103");
        assert_eq!(
            (m, v),
            ("xiaomi_ropot_hhccpot002", json!({"moisture_pct": 3}))
        );
        let (_, v) = run(0xFE95, "", "71205d0188ffeeddccbbaa0d0910020100");
        assert_eq!(v, json!({"conductivity_us_cm": 1}));
        // Encrypted (frame control bit 3): model only.
        let (m, v) = run(0xFE95, "", "58585b050aaabbccddeeff01020304050607");
        assert_eq!((m, v), ("xiaomi_lywsd03mmc", json!({"encrypted": true})));
        // Unknown product, no object: nothing.
        assert!(none(0xFE95, "1020ffff01aabbccddeeff"));
    }

    #[test]
    fn qingping() {
        let (m, v) = run(0xFDCD, "", "080caffd50342d5801040a017f0202012a");
        assert_eq!(
            (m, v),
            (
                "qingping_cgd1",
                json!({"temperature_c": 26.6, "humidity": 63.9, "battery_pct": 42})
            )
        );
        let (m, v) = run(0xFDCD, "", "8810ffeeddccbbaa0104e8008f0302014d");
        assert_eq!(
            (m, v),
            (
                "qingping_cgdk2",
                json!({"temperature_c": 23.2, "humidity": 91.1, "battery_pct": 77})
            )
        );
        let (m, v) = run(
            0xFDCD,
            "",
            "080eaabbccddeeff010422014c011204710072001302ed03",
        );
        assert_eq!(m, "qingping_cgdn1");
        assert_eq!(
            v,
            json!({"temperature_c": 29.0, "humidity": 33.2, "pm2_5_ug_m3": 113, "pm10_ug_m3": 114, "co2_ppm": 1005})
        );
        // qingping-ble's test adverts: CGR1PC noise, VOC and light; CGPR1 event and light.
        let (m, v) = run(0xFDCD, "", "0852a44085342d580104fe003f020201ff190137");
        let want = json!({"temperature_c": 25.4, "humidity": 57.5, "battery_pct": 100, "noise_db": 55});
        assert_eq!((m, v), ("qingping_cgr1pc", want));
        let (_, v) = run(0xFDCD, "", "0852a44085342d5815029e00090481020000");
        assert_eq!(v, json!({"voc_index": 158, "illuminance_lux": 641}));
        let (_, v) = run(0xFDCD, "", "4812005e60342d5808040127140f0163");
        assert_eq!(v, json!({"motion": true}));
        let (m, v) = run(0xFDCD, "", "0812cdd560342d58110101");
        assert_eq!((m, v), ("qingping_cgpr1", json!({"light": true})));
        assert!(none(0xFDCD, "0812cdd560342d58"));
        let (m, v) = run(0xFDCD, "", "0804ffeeddccbbaa0201600f012b0f0100");
        assert_eq!((m, &v["open"]), ("qingping_cgh1", &json!(true)));
        let (_, v) = run(0xFDCD, "", "0804751060342d580201600f01420f0101");
        assert_eq!(v["open"], false);
        let (m, v) = run(0xFDCD, "", "0809ffeeddccbbaa01040801870207024f2702015c");
        assert_eq!(m, "qingping_cgp1w");
        assert_eq!(
            v,
            json!({"temperature_c": 26.4, "humidity": 64.7, "pressure_hpa": 1006.3, "battery_pct": 92})
        );
        let (m, v) = run(0xFDCD, "", "8818ffeeddccbbaa0104e800dc0102015e07025a27");
        assert_eq!(
            (m, v["pressure_hpa"].as_f64(), v["battery_pct"].as_u64()),
            ("qingping_cgp23w", Some(1007.4), Some(94))
        );
        let (m, v) = run(0xFDCD, "", "0a5dffeeddccbbaa0104ff00af0102016413024702");
        assert_eq!(
            (m, v["co2_ppm"].as_u64(), v["temperature_c"].as_f64()),
            ("qingping_cgp22c", Some(583), Some(25.5))
        );
        let (m, v) = run(0xFDCD, "", "8812ffeeddccbbaa0201640f01c4090405020000");
        assert_eq!(
            (m, v),
            (
                "qingping_cgpr1",
                json!({"battery_pct": 100, "illuminance_lux": 517})
            )
        );
        let (m, v) = run(0xFDCD, "", "0807ffeeddccbbaa0104f4ff2c01020155");
        assert_eq!(
            (m, v),
            (
                "qingping_cgg1",
                json!({"temperature_c": -1.2, "humidity": 30.0, "battery_pct": 85})
            )
        );
    }

    #[test]
    fn b_parasite_and_miflora_fd50() {
        let (m, v) = run(0x181A, "", "10c30c1c6400e6667fffaabbccddeeff");
        assert_eq!(m, "b_parasite");
        assert_eq!(
            v,
            json!({"temperature_c": 25.6, "humidity": 90.0, "moisture_pct": 50.0, "voltage_v": 3.1})
        );
        let (_, v) = run(0x181A, "", "11c30b8658aca6666b85aabbccddeeff30d4");
        assert_eq!(
            v,
            json!({"temperature_c": 22.7, "humidity": 65.0, "moisture_pct": 42.0, "voltage_v": 2.95, "illuminance_lux": 12500})
        );
        let (m, v) = run(0xFD50, "", "0e006e0134a428005b");
        assert_eq!(m, "xiaomi_miflora_hhccjcy10");
        assert_eq!(
            v,
            json!({"moisture_pct": 14, "temperature_c": 11.0, "illuminance_lux": 79012, "battery_pct": 40, "conductivity_us_cm": 91})
        );
        let (_, v) = run(0xFD50, "", "620000000047640000");
        assert_eq!(v["illuminance_lux"], 71);
    }

    #[test]
    fn unknown_payloads() {
        assert!(decode(&[(0x1234, &[1, 2, 3][..])], None, Some("ATC_1")).is_none());
        assert!(none(0xFD50, "010203"));
        assert!(none(0xFDCD, "0807ffeeddccbbaa"));
        assert!(decode(&[], Some((0x0BA9, &[1, 2, 3][..])), None).is_none());
    }

    /// Decodes service data with the owner's key for the sender `mac` (as written).
    fn keyed(uuid: u16, svc: &str, mac: &str, key: &str) -> (&'static str, Value) {
        let k = Some((
            bytes(mac).try_into().unwrap(),
            bytes(key).try_into().unwrap(),
        ));
        let r = decode_keyed(&[(uuid, &bytes(svc)[..])], &[], None, k).unwrap();
        (r.0, Value::Object(r.1))
    }

    /// Flips one bit of the last byte (the tag's).
    fn tamper(h: &str) -> String {
        let mut b = bytes(h);
        *b.last_mut().unwrap() ^= 1;
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// The worked example on bthome.io/encryption: 25.06 °C, 50.55 %.
    #[test]
    fn bthome_v2_encrypted_with_key() {
        let (svc, mac) = ("41e445f3c9962b332211006c7c4519", "5448E68F80A5");
        let key = "231d39c1d7cc1ab1aee224cd096db932";
        let (m, v) = keyed(0xFCD2, svc, mac, key);
        assert_eq!(
            (m, v),
            ("bthome", json!({"temperature_c": 25.06, "humidity": 50.55}))
        );
        let enc = ("bthome", json!({"encrypted": true}));
        assert_eq!(
            keyed(0xFCD2, svc, mac, "231d39c1d7cc1ab1aee224cd096db933"),
            enc
        );
        assert_eq!(keyed(0xFCD2, &tamper(svc), mac, key), enc);
        // Another sender's address gives another nonce.
        assert_eq!(keyed(0xFCD2, svc, "5448E68F80A6", key), enc);
        assert_eq!(keyed(0xFCD2, "41e445f3", mac, key), enc);
    }

    /// MiBeacon v5 adverts from public integration tests: LYWSD03MMC humidity 46.7 %, CGDK2 22.6 °C.
    #[test]
    fn mibeacon_encrypted_with_key() {
        let lywsd = "58585b0550f4830238c1a495ef58763c26000097e2abb5";
        let key = "e9ea895fac7cca6d30532432a516f3a8";
        let (m, v) = keyed(0xFE95, lywsd, "A4C1380283F4", key);
        assert_eq!((m, v), ("xiaomi_lywsd03mmc", json!({"humidity": 46.7})));
        let cgdk2 = "58586f0607892012342d585f176dd54f0200002fa453fa";
        let (_, v) = keyed(
            0xFE95,
            cgdk2,
            "582D34122089",
            "a3bfe9853dd85a620debe3620caaa351",
        );
        assert_eq!(v, json!({"temperature_c": 22.6}));
        let enc = ("xiaomi_lywsd03mmc", json!({"encrypted": true}));
        assert_eq!(
            keyed(
                0xFE95,
                lywsd,
                "A4C1380283F4",
                "814aac74c4f17b6c1581e1ab87816b99"
            ),
            enc
        );
        assert_eq!(keyed(0xFE95, &tamper(lywsd), "A4C1380283F4", key), enc);
        assert_eq!(keyed(0xFE95, &lywsd[..30], "A4C1380283F4", key), enc);
    }

    #[test]
    fn ccm_matches_sp800_38c_example_1() {
        // SP 800-38C Appendix C.1: 7-byte nonce, 4-byte tag, 8 bytes of AAD.
        let b = |h: &str| bytes(h);
        let key: [u8; 16] = b("404142434445464748494a4b4c4d4e4f").try_into().unwrap();
        let pt = crate::zwave_sec::ccm_open(
            &key,
            &b("10111213141516"),
            &b("0001020304050607"),
            &b("7162015b"),
            &b("4dac255d"),
        );
        assert_eq!(pt, Some(b("20212223")));
    }
}
