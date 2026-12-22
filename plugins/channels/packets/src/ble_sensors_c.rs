//! Still more sensor models in Bluetooth LE adverts: Aranet4, RuuviTag, ThermoBeacon, ThermoPro,
//! April Brother, Blue Maestro, Jaalee, Mopeka, Onset HOBO, Oria, Otodata, Sensirion, Sensor
//! Easy, SensorPush, AirPods battery levels, the Apple Watch lock state, the Battery Service
//! level, sensor beacons (KKM, MikroTik, Mokosmart, Radioland, Feasycom, HolyIoT) and tracker tags.
//!
//! Indexes in the comments count the manufacturer data from its first byte, the company id
//! included (`M[0..2]`). Beacons and trackers report only their kind, battery and sensor
//! readings: never a MAC, beacon UUID/major/minor, serial or key, since those follow a person.

use crate::ble_sensors::{Adv, Values};
use serde_json::Value;

type Decoder = fn(&Adv) -> Option<(&'static str, Values)>;

/// Tried after `DECODERS_B`; the first `Some` wins. Specific gates first, loose ones and the
/// generic Battery Service / iBeacon readers last.
pub(crate) const DECODERS_C: &[Decoder] = &[
    aranet4,
    ruuvitag,
    thermopro,
    april_brother_n03,
    bluemaestro,
    jaalee,
    april_brother_abtemp,
    holyiot,
    rdl52832,
    oria,
    otodata,
    sensirion,
    sensor_easy,
    airpods,
    apple_watch,
    kkm,
    mikrotik,
    mokosmart,
    beaconx_pro,
    feasycom,
    tracker,
    thermobeacon,
    mopeka,
    hobo_mx2001,
    sensorpush,
    battery_service,
    ibeacon,
];

const IBEACON: [u8; 4] = [0x4C, 0x00, 0x02, 0x15];
const ACCEL: [&str; 3] = ["accel_x", "accel_y", "accel_z"];

/// Manufacturer data with the company id put back in front (little-endian, as sent).
fn mfg(a: &Adv) -> Option<Vec<u8>> {
    let (cid, d) = a.mfg?;
    Some([&cid.to_le_bytes()[..], d].concat())
}
fn ibeacon_mfg(a: &Adv, len: usize) -> Option<Vec<u8>> {
    mfg(a).filter(|m| m.len() == len && m[..4] == IBEACON)
}
fn svc<'a>(a: &Adv<'a>, uuid: u16) -> Option<&'a [u8]> {
    a.service.iter().find(|s| s.0 == uuid).map(|s| s.1)
}
fn named(a: &Adv, prefix: &str) -> bool {
    a.name.is_some_and(|n| n.starts_with(prefix))
}
fn le(m: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([m[i], m[i + 1]])
}
fn be(m: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([m[i], m[i + 1]])
}
fn uint_le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, &x| a << 8 | x as u64)
}
fn r(x: f64, decimals: i32) -> f64 {
    let p = 10f64.powi(decimals);
    (x * p).round() / p
}
fn put(m: &mut Values, k: &str, v: impl Into<Value>) {
    m.insert(k.into(), v.into());
}
/// Three axes as signed 16-bit big-endian values from `at`, each scaled by `f`.
fn accel(v: &mut Values, s: &[u8], at: usize, suffix: &str, f: impl Fn(i16) -> f64) {
    for (n, k) in ACCEL.iter().enumerate() {
        put(v, &format!("{k}{suffix}"), f(be(s, at + 2 * n) as i16));
    }
}

// --- Thermometers and air sensors ---

/// Aranet4: company 0x0702, 24 bytes; CO2 M[10], temp M[12] /20, pressure M[14] /10 (LE),
/// humidity M[16], battery M[17].
fn aranet4(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 24 && m[..2] == [0x02, 0x07])?;
    let mut v = Values::new();
    put(&mut v, "co2_ppm", le(&m, 10));
    put(&mut v, "temperature_c", le(&m, 12) as i16 as f64 / 20.0);
    put(&mut v, "pressure_hpa", le(&m, 14) as f64 / 10.0);
    put(&mut v, "humidity", m[16]);
    put(&mut v, "battery_pct", m[17] & 0x7F);
    Some(("aranet4", v))
}

/// RuuviTag, company 0x0499: data format 3 (16 bytes) and 5 (26 bytes, ends with the MAC, which
/// is skipped). Acceleration is sent in milli-g. Format 5 marks a missing reading with all ones
/// (or 0x8000 for signed fields).
fn ruuvitag(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 3 && m[..2] == [0x99, 0x04])?;
    let mut v = Values::new();
    let g = |x: i16| x as f64 / 1000.0;
    match (m[2], m.len()) {
        (3, 16) => {
            put(&mut v, "humidity", m[3] as f64 / 2.0);
            // Sign bit + whole degrees, then hundredths.
            let t = (m[4] & 0x7F) as f64 + m[5] as f64 / 100.0;
            put(
                &mut v,
                "temperature_c",
                r(if m[4] & 0x80 != 0 { -t } else { t }, 2),
            );
            put(
                &mut v,
                "pressure_hpa",
                (be(&m, 6) as f64 + 50_000.0) / 100.0,
            );
            accel(&mut v, &m, 8, "_g", g);
            put(&mut v, "voltage_v", be(&m, 14) as f64 / 1000.0);
        }
        (5, 26) => {
            if be(&m, 3) != 0x8000 {
                put(
                    &mut v,
                    "temperature_c",
                    r(be(&m, 3) as i16 as f64 * 0.005, 3),
                );
            }
            if be(&m, 5) != 0xFFFF {
                put(&mut v, "humidity", r(be(&m, 5) as f64 / 400.0, 4));
            }
            if be(&m, 7) != 0xFFFF {
                put(
                    &mut v,
                    "pressure_hpa",
                    (be(&m, 7) as f64 + 50_000.0) / 100.0,
                );
            }
            if (0..3).all(|n| be(&m, 9 + 2 * n) != 0x8000) {
                accel(&mut v, &m, 9, "_g", g);
            }
            // 11 bits battery (mV above 1600), 5 bits TX power (2 dBm steps above -40).
            let p = be(&m, 15);
            if p >> 5 != 0x7FF {
                put(&mut v, "voltage_v", ((p >> 5) as f64 + 1600.0) / 1000.0);
            }
            if p & 0x1F != 0x1F {
                put(&mut v, "tx_power_dbm", (p & 0x1F) as i32 * 2 - 40);
            }
            if m[17] != 0xFF {
                put(&mut v, "movement_count", m[17]);
            }
        }
        _ => return None,
    }
    Some(("ruuvitag", v))
}

/// ThermoPro TP35x / TP393, named: M[0] is 0xC2 (not a company id); temp M[1] s16 LE /10,
/// humidity M[3]; M[4] bit 1 set = battery fine.
fn thermopro(a: &Adv) -> Option<(&'static str, Values)> {
    const NAMES: &[(&str, &str)] = &[
        ("TP350", "thermopro_tp350"),
        ("TP357", "thermopro_tp357"),
        ("TP358", "thermopro_tp358"),
        ("TP359", "thermopro_tp359"),
        ("TP393", "thermopro_tp393"),
    ];
    let model = NAMES.iter().find(|(n, _)| named(a, n))?.1;
    let m = mfg(a).filter(|m| m.len() >= 6 && m[0] == 0xC2)?;
    let mut v = Values::new();
    put(&mut v, "temperature_c", le(&m, 1) as i16 as f64 / 10.0);
    put(&mut v, "humidity", m[3]);
    put(&mut v, "battery_low", m[4] & 0x02 == 0);
    Some((model, v))
}

/// April Brother N03: 15 bytes of service data starting AB 03; MAC S[2..8] skipped; battery S[8],
/// temp S[9] /8, humidity S[11] /2, light S[13] (LE).
fn april_brother_n03(a: &Adv) -> Option<(&'static str, Values)> {
    let s = a
        .service
        .iter()
        .map(|s| s.1)
        .find(|s| s.len() == 15 && s[..2] == [0xAB, 0x03])?;
    let mut v = Values::new();
    put(&mut v, "battery_pct", s[8]);
    put(&mut v, "temperature_c", le(s, 9) as i16 as f64 / 8.0);
    put(&mut v, "humidity", le(s, 11) as f64 / 2.0);
    put(&mut v, "illuminance_lux", le(s, 13));
    Some(("april_brother_n03", v))
}

/// Blue Maestro Tempo Disc, company 0x0133: M[2] = layout version, battery M[3], then BE values
/// /10 from M[8]: temp, and for the 16-byte forms humidity and dew point (3in1) or pressure (4in1).
fn bluemaestro(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 3 && m[..2] == [0x33, 0x01])?;
    let model = match (m[2], m.len()) {
        (0x0D, 12) => "bluemaestro_tempo_disc_1in1",
        (0x16 | 0x17, 16) => "bluemaestro_tempo_disc_3in1",
        (0x1B, 16) => "bluemaestro_tempo_disc_4in1",
        _ => return None,
    };
    let d = |i| be(&m, i) as i16 as f64 / 10.0;
    let mut v = Values::new();
    put(&mut v, "battery_pct", m[3]);
    put(&mut v, "temperature_c", d(8));
    if m.len() == 16 {
        put(&mut v, "humidity", d(10));
        if m[2] == 0x1B {
            put(&mut v, "pressure_hpa", be(&m, 12) as f64 / 10.0);
        } else {
            put(&mut v, "dew_point_c", d(12));
        }
    }
    Some((model, v))
}

/// Jaalee F525 / F51C: a 26-byte iBeacon whose UUID ends F5 25 / F5 1C; raw SHT readings in
/// major (temp) and minor (humidity), battery M[25].
fn jaalee(a: &Adv) -> Option<(&'static str, Values)> {
    let m = ibeacon_mfg(a, 26)?;
    let model = match [m[18], m[19]] {
        [0xF5, 0x25] => "jaalee_f525",
        [0xF5, 0x1C] => "jaalee_f51c",
        _ => return None,
    };
    let mut v = Values::new();
    put(
        &mut v,
        "temperature_c",
        r(be(&m, 20) as f64 * 175.0 / 65535.0 - 45.0, 2),
    );
    put(
        &mut v,
        "humidity",
        r(be(&m, 22) as f64 * 100.0 / 65535.0, 2),
    );
    put(&mut v, "battery_pct", m[25]);
    Some((model, v))
}

/// April Brother ABTemp: iBeacon with the maker's fixed UUID; battery M[22], temp M[23],
/// measured power M[24]. Major/minor are not shown.
fn april_brother_abtemp(a: &Adv) -> Option<(&'static str, Values)> {
    const UUID: [u8; 16] = [
        0xB5, 0xB1, 0x82, 0xC7, 0xEA, 0xB1, 0x49, 0x88, 0xAA, 0x99, 0xB5, 0xC1, 0x51, 0x70, 0x08,
        0xD9,
    ];
    let m = ibeacon_mfg(a, 25).filter(|m| m[4..20] == UUID)?;
    let mut v = Values::new();
    put(&mut v, "battery_pct", m[22]);
    put(&mut v, "temperature_c", m[23] as i8);
    put(&mut v, "tx_power_dbm", m[24] as i8);
    Some(("april_brother_abtemp", v))
}

/// Oria T201 / T301, named: M[0..2] = 55 AA (not a company id), MAC M[4..10] skipped; temp M[12]
/// and humidity M[14] (BE /100), battery M[16].
fn oria(a: &Adv) -> Option<(&'static str, Values)> {
    let model = if named(a, "T201") {
        "oria_t201"
    } else if named(a, "T301") {
        "oria_t301"
    } else {
        return None;
    };
    let m = mfg(a).filter(|m| m.len() >= 19 && m[..2] == [0x55, 0xAA])?;
    let mut v = Values::new();
    put(&mut v, "temperature_c", be(&m, 12) as i16 as f64 / 100.0);
    put(&mut v, "humidity", be(&m, 14) as f64 / 100.0);
    put(&mut v, "battery_pct", m[16]);
    Some((model, v))
}

/// Sensirion SHT4x gadget / MyCO2 (SCD4x), company 0x06D5: M[3] = sample type (06 T+RH,
/// 08 / 0A T+RH+CO2), device id M[4..6] skipped; raw sensor words LE from M[6].
fn sensirion(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 10 && m[..3] == [0xD5, 0x06, 0x00])?;
    let mut v = Values::new();
    put(
        &mut v,
        "temperature_c",
        r(le(&m, 6) as f64 * 175.0 / 65535.0 - 45.0, 2),
    );
    let rh = le(&m, 8) as f64 / 65535.0;
    match m[3] {
        0x06 => {
            put(&mut v, "humidity", r(rh * 125.0 - 6.0, 2));
            Some(("sensirion_sht4x", v))
        }
        0x08 | 0x0A if m.len() >= 12 => {
            put(&mut v, "humidity", r(rh * 100.0, 2));
            put(&mut v, "co2_ppm", le(&m, 10));
            Some(("sensirion_myco2", v))
        }
        _ => None,
    }
}

/// Sensor Easy: the name's second character on says the kind; readings are standard GATT
/// characteristics sent as service data (0x2A6E temp /100, 0x2A6F humidity, 0x2A06 contact);
/// supply voltage in company 0x0757 data, M[2] = F2, M[3] LE mV.
fn sensor_easy(a: &Adv) -> Option<(&'static str, Values)> {
    let n = a.name?.get(1..)?;
    let temp = svc(a, 0x2A6E).filter(|s| s.len() == 2).map(|s| le(s, 0));
    let mut v = Values::new();
    let model = if n.starts_with(" TPROBE") {
        put(&mut v, "temperature_c", temp? as i16 as f64 / 100.0);
        "sensoreasy_temp_probe"
    } else if n.starts_with(" T ") {
        let t = temp?;
        // 7FFF = no reading
        if t != 0x7FFF {
            put(&mut v, "temperature_c", t as i16 as f64 / 100.0);
        }
        "sensoreasy_temp"
    } else if n.starts_with(" RHT ") {
        if let Some(t) = temp {
            put(&mut v, "temperature_c", t as i16 as f64 / 100.0);
        }
        if let Some(&h) = svc(a, 0x2A6F)
            .filter(|s| s.len() == 1)
            .and_then(|s| s.first())
        {
            put(&mut v, "humidity", h as i8);
        }
        if v.is_empty() {
            return None;
        }
        "sensoreasy_rht"
    } else if n.starts_with(" MAG") {
        let s = svc(a, 0x2A06).filter(|s| s.len() == 2)?;
        put(&mut v, "open", s[0] & 1 == 0);
        "sensoreasy_mag"
    } else {
        return None;
    };
    if let Some(m) = mfg(a).filter(|m| m.len() == 5 && m[..3] == [0x57, 0x07, 0xF2]) {
        put(&mut v, "voltage_v", le(&m, 3) as f64 / 1000.0);
    }
    Some((model, v))
}

// --- Earbuds and watches (Apple, company 0x004C) ---

/// AirPods / Beats proximity pairing, 29 bytes: model M[5..7], colour M[11], battery nibbles in
/// M[8] (one per bud, 0–10 × 10 %, 15 = not reported) and M[9] low (case), charging bits in M[9]
/// high. M[7] bit 5 says which bud the high nibble belongs to. The rest is encrypted.
fn airpods(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 29 && m[..5] == [0x4C, 0x00, 0x07, 0x19, 0x01])?;
    let product = match [m[5], m[6]] {
        [0x02, 0x20] => "AirPods 1st gen.",
        [0x0F, 0x20] => "AirPods 2nd gen.",
        [0x0E, 0x20] => "AirPods Pro 1st gen.",
        [0x14, 0x20] => "AirPods Pro 2 Lightning",
        [0x24, 0x20] => "AirPods Pro 2 USB-C",
        [0x0A, 0x20] => "AirPods Max Lightning",
        [0x03, 0x20] => "Powerbeats3",
        [0x05, 0x20] => "BeatsX",
        [0x06, 0x20] => "Beats Solo3",
        _ => "",
    };
    let colour = match m[11] {
        0x00 => "white",
        0x01 => "black",
        0x02 => "red",
        0x03 => "blue",
        0x04 => "pink",
        0x05 => "gray",
        0x06 => "silver",
        0x07 => "gold",
        0x08 => "rose gold",
        0x09 => "space gray",
        0x0A => "dark blue",
        0x0B => "light blue",
        0x0C => "yellow",
        0x11 => "green",
        _ => "",
    };
    let mut v = Values::new();
    if !product.is_empty() {
        put(&mut v, "product", product);
    }
    if !colour.is_empty() {
        put(&mut v, "colour", colour);
    }
    let flip = m[7] & 0x20 != 0;
    let (hi, lo) = (m[8] >> 4, m[8] & 0x0F);
    let (right, left) = if flip { (hi, lo) } else { (lo, hi) };
    let mut pct = |k: &str, n: u8| {
        if n <= 10 {
            put(&mut v, k, n * 10);
        }
    };
    if [m[5], m[6]] == [0x0A, 0x20] {
        pct("battery_pct", right);
        return Some(("apple_airpods", v));
    }
    pct("battery_right_pct", right);
    pct("battery_left_pct", left);
    pct("battery_case_pct", m[9] & 0x0F);
    let c = m[9] >> 4;
    let (cr, cl) = if flip { (c & 2, c & 1) } else { (c & 1, c & 2) };
    put(&mut v, "charging_right", cr != 0);
    put(&mut v, "charging_left", cl != 0);
    put(&mut v, "charging_case", c & 4 != 0);
    Some(("apple_airpods", v))
}

/// Apple Watch nearby info, 9 bytes 4C 00 10 05: M[5] 98 = unlocked, 18 = locked.
fn apple_watch(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 9 && m[..4] == [0x4C, 0x00, 0x10, 0x05])?;
    let unlocked = match m[5] {
        0x98 => true,
        0x18 => false,
        _ => return None,
    };
    let mut v = Values::new();
    put(&mut v, "unlocked", unlocked);
    Some(("apple_watch", v))
}

// --- Sensor beacons ---

/// HolyIoT: an iBeacon plus 13 bytes of service data 0x5242 starting 41, battery S[1].
fn holyiot(a: &Adv) -> Option<(&'static str, Values)> {
    ibeacon_mfg(a, 25)?;
    let s = svc(a, 0x5242).filter(|s| s.len() == 13 && s[0] == 0x41)?;
    let mut v = Values::new();
    put(&mut v, "battery_pct", s[1] as i8);
    Some(("holyiot_beacon", v))
}

/// Radioland RDL52832, named, iBeacon plus 16+ bytes of service data: temp S[0] and humidity
/// S[2] (BE /256), then per axis a sign byte (01 = negative), whole g, tenths, hundredths.
fn rdl52832(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "RDL52832") {
        return None;
    }
    let m = ibeacon_mfg(a, 25)?;
    let s = a.service.iter().map(|s| s.1).find(|s| s.len() >= 16)?;
    let mut v = Values::new();
    put(&mut v, "temperature_c", be(s, 0) as i16 as f64 / 256.0);
    put(&mut v, "humidity", be(s, 2) as i16 as f64 / 256.0);
    for (n, k) in ACCEL.iter().enumerate() {
        let i = 4 + 4 * n;
        let g = s[i + 1] as f64 + s[i + 2] as f64 / 10.0 + s[i + 3] as f64 / 100.0;
        let g = if s[i] == 1 { -g } else { g };
        put(&mut v, &format!("{k}_m_s2"), r(g * 9.80665, 3));
    }
    put(&mut v, "tx_power_dbm", m[24] as i8);
    Some(("radioland_rdl52832", v))
}

/// KKM K6P / K9 and the BlueCharm sensor beacons: Eddystone service data with frame type 0x21;
/// S[2] = sensor mask (0x04 humidity, 0x08 acceleration), voltage S[3] (BE mV), temp S[5] and
/// humidity S[7] as signed whole + 1/256 fraction (shown to two decimals, truncated),
/// acceleration BE after them in the sender's raw units.
fn kkm(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0xFEAA).filter(|s| s.len() >= 3 && s[0] == 0x21)?;
    let model = match (s[1], s[2], s.len()) {
        (1, 0x07, 9) => "kkm_k6p",
        (1, 0x0F, 15) => "kkm_k9",
        (0 | 1, 0x0B, 13) => "kkm_sensor_beacon",
        _ => return None,
    };
    let fx = |i: usize| {
        r(
            s[i] as i8 as f64 + (s[i + 1] as f64 * 100.0 / 256.0).floor() / 100.0,
            2,
        )
    };
    let mut v = Values::new();
    put(&mut v, "voltage_v", be(s, 3) as f64 / 1000.0);
    put(&mut v, "temperature_c", fx(5));
    let mut at = 7;
    if s[2] & 0x04 != 0 {
        put(&mut v, "humidity", fx(7));
        at = 9;
    }
    if s[2] & 0x08 != 0 {
        accel(&mut v, s, at, "", |x| x as f64);
    }
    Some((model, v))
}

/// MikroTik TG-BT5, company 0x094F, version 1 unencrypted (M[2..4] = 01 00), 20 bytes:
/// acceleration M[6..12] and temp M[12] (s16 LE /256, g and °C), uptime M[14] (u32 LE, s),
/// event flags M[18], battery M[19].
fn mikrotik(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 20 && m[..4] == [0x4F, 0x09, 0x01, 0x00])?;
    let f = |i| le(&m, i) as i16 as f64 / 256.0;
    let mut v = Values::new();
    for (n, k) in ACCEL.iter().enumerate() {
        put(&mut v, &format!("{k}_g"), f(6 + 2 * n));
    }
    put(&mut v, "temperature_c", f(12));
    put(&mut v, "uptime_s", uint_le(&m[14..18]));
    for (bit, k) in [
        "reed",
        "tilt",
        "free_fall",
        "impact_x",
        "impact_y",
        "impact_z",
    ]
    .iter()
    .enumerate()
    {
        put(&mut v, k, m[18] >> bit & 1 == 1);
    }
    put(&mut v, "battery_pct", m[19] & 0x7F);
    Some(("mikrotik_tg_bt5", v))
}

/// Mokosmart beacon, service data 0xFF01: battery S[0], acceleration S[7..13] (BE).
fn mokosmart(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0xFF01).filter(|s| s.len() >= 13)?;
    let mut v = Values::new();
    put(&mut v, "battery_pct", s[0] as i8);
    accel(&mut v, s, 7, "_m_s2", |x| {
        r(x as f64 * 9.80665 / 10_000.0, 3)
    });
    Some(("mokosmart_beacon", v))
}

/// Mokosmart BeaconX Pro, service data 0xFEAB; S[0] = frame type: 40 info (voltage S[3]),
/// 60 acceleration (S[6..12], voltage S[12]), 70 temp S[3] and humidity S[5] (/10, voltage S[7]).
fn beaconx_pro(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0xFEAB)?;
    let mut v = Values::new();
    let volt_at = match (s.first()?, s.len()) {
        (0x40, 5..) => 3,
        (0x60, 14..) => {
            accel(&mut v, s, 6, "_m_s2", |x| {
                r(x as f64 * 9.80665 / 10_000.0, 3)
            });
            12
        }
        (0x70, 9..) => {
            put(&mut v, "temperature_c", be(s, 3) as i16 as f64 / 10.0);
            put(&mut v, "humidity", be(s, 5) as f64 / 10.0);
            7
        }
        _ => return None,
    };
    put(&mut v, "voltage_v", be(s, volt_at) as f64 / 1000.0);
    Some(("mokosmart_beaconx_pro", v))
}

/// Feasycom beacons, 11 bytes of service data 0xFFF0: model S[0], MAC S[4..10] skipped,
/// battery S[10] (0x65 = on external power).
fn feasycom(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0xFFF0).filter(|s| s.len() == 11)?;
    let product = match s[0] {
        0x15 => "BP102",
        0x19 => "BP109",
        0x1A => "BP103",
        0x1B => "BP104",
        0x1C => "BP201",
        0x1D => "BP106",
        0x1E => "BP101",
        0x24 => "BP120",
        0x27 => "BP108",
        0x28 => "BP108N",
        0x29 => "BP103B",
        0x46 => "BP104D",
        _ => return None,
    };
    let mut v = Values::new();
    put(&mut v, "product", product);
    put(&mut v, "plugged_in", s[10] == 0x65);
    if s[10] != 0x65 {
        put(&mut v, "battery_pct", s[10] & 0x7F);
    }
    Some(("feasycom_beacon", v))
}

// --- Trackers: kind (and battery level) only ---

fn tracker(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a);
    let ml = m.as_ref().map_or(0, Vec::len);
    let starts = |p: &[u8]| m.as_ref().is_some_and(|m| m.starts_with(p));
    let model = if a.name == Some("nut") {
        "nut_tracker"
    } else if named(a, "nutale") && svc(a, 0x0900).is_some_and(|s| s.len() == 12) {
        "nutale_tracker"
    } else if named(a, "iTAG") && ml >= 4 {
        "itag_tracker"
    } else if named(a, "Tag-It") && ml == 13 {
        "tagit_tracker"
    } else if ml == 12 && starts(&[0x80, 0x01, 0x02, 0x15, 0x12, 0x34]) {
        "gigaset_gtag"
    } else if named(a, "Nyon") && ml == 7 && starts(&[0xA6, 0x02]) {
        "bosch_nyon"
    } else if named(a, "FMT100_") {
        "teltonika_fmt100"
    } else if named(a, "TicWatch GTH") {
        "ticwatch_gth"
    } else {
        return None;
    };
    let mut v = Values::new();
    put(&mut v, "tracker", true);
    if let Some(&b) = svc(a, 0x180F)
        .and_then(|s| s.first())
        .filter(|&&b| b <= 100)
    {
        put(&mut v, "battery_pct", b);
    }
    Some((model, v))
}

// --- Loose gates: tried late ---

/// ThermoBeacon (Brifit, SensorBlue): M[0..2] = 10/11/15/18/1B 00 (a model code, not a company
/// id), MAC M[4..10] skipped. 20 bytes: voltage M[10] (mV), temp M[12], humidity M[14] (s16 LE
/// /16). 22 bytes: maximum M[10] and minimum M[16] temperature.
fn thermobeacon(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m[1] == 0 && [0x10, 0x11, 0x15, 0x18, 0x1B].contains(&m[0]))?;
    let t = |i| le(&m, i) as i16 as f64 / 16.0;
    let mut v = Values::new();
    match m.len() {
        20 => {
            if !(0.0..=100.0).contains(&t(14)) {
                return None;
            }
            put(&mut v, "temperature_c", t(12));
            put(&mut v, "humidity", t(14));
            put(&mut v, "voltage_v", le(&m, 10) as f64 / 1000.0);
        }
        22 => {
            put(&mut v, "temperature_max_c", t(10));
            put(&mut v, "temperature_min_c", t(16));
        }
        _ => return None,
    }
    Some(("thermobeacon", v))
}

/// Mopeka Pro Check tank level, company 0x0059 with M[2] = 03/06/0C, 12 bytes: battery M[3]
/// (/32 V), temp M[4] (−40 offset, bit 7 = synced), raw echo M[5] (14 bits LE) and read quality
/// M[6] bits 7–6, tilt M[10..12].
fn mopeka(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 12 && m[..2] == [0x59, 0x00])?;
    if ![0x03, 0x06, 0x0C].contains(&m[2]) {
        return None;
    }
    let t = (m[4] & 0x7F) as f64;
    let volt = (m[3] & 0x7F) as f64 / 32.0;
    // Temperature-dependent scale from the raw echo reading to millimetres.
    let scale = 0.573045 - 0.002822 * t - 5.35e-6 * t * t;
    let mut v = Values::new();
    put(&mut v, "temperature_c", t - 40.0);
    put(
        &mut v,
        "level_cm",
        r((le(&m, 5) & 0x3FFF) as f64 * scale / 10.0, 1),
    );
    put(&mut v, "read_quality", m[6] >> 6);
    put(&mut v, "synced", m[4] & 0x80 != 0);
    put(&mut v, "voltage_v", volt);
    put(
        &mut v,
        "battery_pct",
        ((volt - 2.2) / 0.65 * 100.0).clamp(0.0, 100.0).round(),
    );
    put(&mut v, "tilt_x", m[10] as i8);
    put(&mut v, "tilt_y", m[11] as i8);
    Some(("mopeka_pro", v))
}

/// Onset HOBO MX2001 water level, company 0x00C5, 22 bytes: level M[18] (f32 LE, metres).
fn hobo_mx2001(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 22 && m[..2] == [0xC5, 0x00])?;
    let l = f32::from_le_bytes([m[18], m[19], m[20], m[21]]) as f64 * 100.0;
    if !l.is_finite() {
        return None;
    }
    let mut v = Values::new();
    put(&mut v, "level_cm", r(l, 2));
    Some(("hobo_mx2001", v))
}

/// Otodata tank monitor, company 0x03B1: the 21-byte frame carries level M[11] (LE /100 %) and
/// status M[13]. The 24-byte frame only holds the serial and is not shown.
fn otodata(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 21 && m[..2] == [0xB1, 0x03])?;
    let mut v = Values::new();
    put(&mut v, "tank_level_pct", le(&m, 11) as f64 / 100.0);
    put(&mut v, "status", le(&m, 13));
    Some(("otodata_tank", v))
}

/// SensorPush HT.w (5 bytes, M[0] = 04) and HTP.xw (7 bytes, M[0] = 00): the readings are the
/// digits of one LE integer M[1..] in mixed radix: temp (66001 or 72001 steps of 0.0025 °C from
/// −40), humidity (40001 steps of 0.0025 %), pressure (95001 Pa steps from 30000 Pa).
fn sensorpush(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a)?;
    let (model, t_steps, pres) = match (m.len(), m[0]) {
        (5, 0x04) => ("sensorpush_ht", 66_001, false),
        (7, 0x00) => ("sensorpush_htp", 72_001, true),
        _ => return None,
    };
    let x = uint_le(&m[1..]);
    let top = t_steps * 40_001 * if pres { 95_001 } else { 1 };
    if x >= top {
        return None;
    }
    let mut v = Values::new();
    put(
        &mut v,
        "temperature_c",
        r((x % t_steps) as f64 * 0.0025 - 40.0, 4),
    );
    put(
        &mut v,
        "humidity",
        r((x / t_steps % 40_001) as f64 * 0.0025, 4),
    );
    if pres {
        put(
            &mut v,
            "pressure_hpa",
            (x / t_steps / 40_001 + 30_000) as f64 / 100.0,
        );
    }
    Some((model, v))
}

/// Battery Service (0x180F) sent as service data: the level byte.
fn battery_service(a: &Adv) -> Option<(&'static str, Values)> {
    let &b = svc(a, 0x180F)?.first().filter(|&&b| b <= 100)?;
    let mut v = Values::new();
    put(&mut v, "battery_pct", b);
    Some(("battery_service", v))
}

/// Any other iBeacon: only the last byte, the measured power at 1 m (negative), which some
/// beacons replace with their battery voltage in 0.1 V. UUID, major and minor are not shown.
fn ibeacon(a: &Adv) -> Option<(&'static str, Values)> {
    let p = ibeacon_mfg(a, 25)?[24] as i8;
    let mut v = Values::new();
    if p < 0 {
        put(&mut v, "tx_power_dbm", p);
    } else {
        put(&mut v, "voltage_v", p as f64 / 10.0);
    }
    Some(("ibeacon", v))
}

#[cfg(test)]
mod tests {
    use crate::ble_sensors::decode;
    use serde_json::{Value, json};

    fn bytes(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Decodes an advert given as name, full manufacturer data hex (company id first) and
    /// service data entries (UUID, hex).
    fn dec(name: &str, mfg: &str, svc: &[(u16, &str)]) -> Option<(&'static str, Value)> {
        let m = bytes(mfg);
        let s: Vec<(u16, Vec<u8>)> = svc.iter().map(|(u, h)| (*u, bytes(h))).collect();
        let sd: Vec<(u16, &[u8])> = s.iter().map(|(u, b)| (*u, &b[..])).collect();
        let mf = (m.len() >= 2).then(|| (u16::from_le_bytes([m[0], m[1]]), &m[2..]));
        let name = (!name.is_empty()).then_some(name);
        decode(&sd, mf, name).map(|(k, v)| (k, Value::Object(v)))
    }
    fn ok(name: &str, mfg: &str, svc: &[(u16, &str)]) -> (&'static str, Value) {
        dec(name, mfg, svc).unwrap_or_else(|| panic!("{name} {mfg} {svc:?} not decoded"))
    }

    #[test]
    fn aranet4() {
        let r = ok(
            "Aranet4",
            "0207210e0401000c0f016f030802681f1362012c018c00b9",
            &[],
        );
        let want = json!({"co2_ppm": 879, "temperature_c": 26.0, "pressure_hpa": 804.0,
            "humidity": 19, "battery_pct": 98});
        assert_eq!(r, ("aranet4", want));
        let r = ok(
            "Aranet4",
            "0207210e0401000c0f014c030e02601f1162012c01b10036",
            &[],
        );
        assert_eq!(r.1["temperature_c"], 26.3);
        assert_eq!(r.1["co2_ppm"], 844);
        assert!(dec("", "0207210e0401000c0f016f0308", &[]).is_none());
    }

    #[test]
    fn ruuvitag() {
        let r = ok("RuuviTag", "990403291A1ECE1EFC18F94202CA0B53", &[]);
        let want = json!({"humidity": 20.5, "temperature_c": 26.3, "pressure_hpa": 1027.66,
            "accel_x_g": -1.0, "accel_y_g": -1.726, "accel_z_g": 0.714, "voltage_v": 2.899});
        assert_eq!(r, ("ruuvitag", want));
        let r = ok(
            "",
            "99040512fc5394c37c0004fffc040cac364200cdcbb8334c884f",
            &[],
        );
        let want = json!({"temperature_c": 24.3, "humidity": 53.49, "pressure_hpa": 1000.44,
            "accel_x_g": 0.004, "accel_y_g": -0.004, "accel_z_g": 1.036, "voltage_v": 2.977,
            "tx_power_dbm": 4, "movement_count": 66});
        assert_eq!(r, ("ruuvitag", want));
        assert!(dec("", "990406291A1ECE1EFC18F94202CA0B53", &[]).is_none());
    }

    #[test]
    fn thermobeacon() {
        let r = ok("", "100000001a110000f770580cf5016c0443090000", &[]);
        let want = json!({"temperature_c": 31.3125, "humidity": 70.75, "voltage_v": 3.16});
        assert_eq!(r, ("thermobeacon", want));
        let r = ok("", "11000000ae0a000023dcb80b92017c03cdbb0300", &[]);
        assert_eq!(r.1["temperature_c"], 25.125);
        assert_eq!(r.1["humidity"], 55.75);
        assert!(dec("", "100000001a110000f770580cf501", &[]).is_none());
    }

    #[test]
    fn thermopro() {
        let r = ok("TP357", "c2100147022c", &[]);
        let want = json!({"temperature_c": 27.2, "humidity": 71, "battery_low": false});
        assert_eq!(r, ("thermopro_tp357", want));
        assert_eq!(ok("TP357", "c276014a022c", &[]).1["temperature_c"], 37.4);
        assert!(dec("TP357", "c210", &[]).is_none());
    }

    #[test]
    fn april_brother() {
        let r = ok("", "", &[(0x1234, "ab03aabbccddeeff64ebff7f005e01")]);
        let want = json!({"battery_pct": 100, "temperature_c": -2.625, "humidity": 63.5,
            "illuminance_lux": 350});
        assert_eq!(r, ("april_brother_n03", want));
        let r = ok(
            "ABTemp",
            "4c000215b5b182c7eab14988aa99b5c1517008d90001641ac5",
            &[],
        );
        let want = json!({"battery_pct": 100, "temperature_c": 26, "tx_power_dbm": -59});
        assert_eq!(r, ("april_brother_abtemp", want));
    }

    #[test]
    fn bluemaestro() {
        let r = ok("TempoDisc 1in1", "33010d6402580ad100fc0100", &[]);
        let want = json!({"battery_pct": 100, "temperature_c": 25.2});
        assert_eq!(r, ("bluemaestro_tempo_disc_1in1", want));
        let r = ok("TempoDisc 3in1", "330117560e10177000ef01b3006c0100", &[]);
        let want = json!({"battery_pct": 86, "temperature_c": 23.9, "humidity": 43.5,
            "dew_point_c": 10.8});
        assert_eq!(r, ("bluemaestro_tempo_disc_3in1", want));
        let r = ok("TempoDisc 4in1", "33011b3a0e10061e00df02f727970100", &[]);
        let want = json!({"battery_pct": 58, "temperature_c": 22.3, "humidity": 75.9,
            "pressure_hpa": 1013.5});
        assert_eq!(r, ("bluemaestro_tempo_disc_4in1", want));
        assert!(dec("", "33010e6402580ad100fc0100", &[]).is_none());
    }

    #[test]
    fn jaalee() {
        let m = "4c000215ebefd08370a247c89837e7b5634df52567f857becb64";
        let want = json!({"temperature_c": 26.07, "humidity": 34.27, "battery_pct": 100});
        assert_eq!(ok("", m, &[]), ("jaalee_f525", want));
        let r = ok(
            "",
            "4c000215ebefd08370a247c89837e7b5634df5257420591acb64",
            &[],
        );
        assert_eq!(r.1["temperature_c"], 34.38);
        assert_eq!(r.1["humidity"], 34.81);
    }

    #[test]
    fn mopeka() {
        let r = ok("Standard", "5900035d41a4c150a8cc0323", &[]);
        let want = json!({"temperature_c": 25.0, "level_cm": 15.4, "read_quality": 3,
            "synced": false, "voltage_v": 2.90625, "battery_pct": 100.0, "tilt_x": 3,
            "tilt_y": 35});
        assert_eq!(r, ("mopeka_pro", want));
        let r = ok("Standard", "5900035b41a4c650a8cc801b", &[]);
        assert_eq!(r.1["level_cm"], 62.4);
        assert_eq!(r.1["battery_pct"], 99.0);
        assert!(dec("", "5900055d41a4c150a8cc0323", &[]).is_none());
    }

    #[test]
    fn hobo_mx2001() {
        let r = ok("", "c5000740d54f01062402000008005231029e8708cb3d", &[]);
        assert_eq!(r, ("hobo_mx2001", json!({"level_cm": 9.91})));
        let r = ok("", "c5000740d54f01062402000008001229029d827f963e", &[]);
        assert_eq!(r.1["level_cm"], 29.39);
    }

    #[test]
    fn oria() {
        let r = ok("T201", "55aa0101a4c13874b08501070a1d10f064000100", &[]);
        let want = json!({"temperature_c": 25.89, "humidity": 43.36, "battery_pct": 100});
        assert_eq!(r, ("oria_t201", want));
        let r = ok("T301", "55aa0105aabbccddeeff01070a0015e0630001", &[]);
        let want = json!({"temperature_c": 25.6, "humidity": 56.0, "battery_pct": 99});
        assert_eq!(r, ("oria_t301", want));
        assert!(dec("T201", "55aa0101a4c13874", &[]).is_none());
    }

    #[test]
    fn otodata() {
        let r = ok("", "b1034f544f54454c45020010270000366e0f000000", &[]);
        assert_eq!(
            r,
            (
                "otodata_tank",
                json!({"tank_level_pct": 100.0, "status": 0})
            )
        );
        let r = ok("", "b1034f544f54454c4502006b260000366e0f000000", &[]);
        assert_eq!(r.1["tank_level_pct"], 98.35);
        // The serial-only frame is not shown.
        assert!(dec("", "b1034f544f54454c450200102700000000366e0f000000", &[]).is_none());
    }

    #[test]
    fn sensirion() {
        let r = ok("SHT4X", "d5060006e2e7036a1c65", &[]);
        let want = json!({"temperature_c": 27.47, "humidity": 43.37});
        assert_eq!(r, ("sensirion_sht4x", want));
        let r = ok("SCD4X", "d506000ae2e733339dc4e902", &[]);
        let want = json!({"temperature_c": -10.0, "humidity": 76.8, "co2_ppm": 745});
        assert_eq!(r, ("sensirion_myco2", want));
        assert!(dec("", "d5060007e2e7036a1c65", &[]).is_none());
    }

    #[test]
    fn sensor_easy() {
        let r = ok("P T EN 888444", "5707f2120c", &[(0x2A6E, "8308")]);
        let want = json!({"temperature_c": 21.79, "voltage_v": 3.09});
        assert_eq!(r, ("sensoreasy_temp", want));
        let r = ok("P TPROBE 000000", "5707f2e40b", &[(0x2A6E, "0c08")]);
        let want = json!({"temperature_c": 20.6, "voltage_v": 3.044});
        assert_eq!(r, ("sensoreasy_temp_probe", want));
        let r = ok("P RHT 88888B", "5707f2190c", &[(0x2A6F, "2f")]);
        assert_eq!(
            r,
            (
                "sensoreasy_rht",
                json!({"humidity": 47, "voltage_v": 3.097})
            )
        );
        let r = ok("P MAG CCCCCC", "5707f2070c", &[(0x2A06, "3b00")]);
        assert_eq!(
            r,
            ("sensoreasy_mag", json!({"open": false, "voltage_v": 3.079}))
        );
        assert!(dec("P MAG CCCCCC", "5707f2070c", &[]).is_none());
    }

    #[test]
    fn sensorpush() {
        let r = ok("", "04E9187D39", &[]);
        let want = json!({"temperature_c": 27.69, "humidity": 36.5325});
        assert_eq!(r, ("sensorpush_ht", want));
        let r = ok("", "0089e456bea6b4", &[]);
        let want = json!({"temperature_c": 22.6625, "humidity": 46.0675, "pressure_hpa": 989.65});
        assert_eq!(r, ("sensorpush_htp", want));
        // Beyond the humidity digit's range: not a SensorPush frame.
        assert!(dec("", "04ffffffff", &[]).is_none());
    }

    #[test]
    fn airpods() {
        let m = "4c000719010e2022f58f00000a7d9fff27234873d4305e0fed1b39e2b8";
        let want = json!({"product": "AirPods Pro 1st gen.", "colour": "white",
            "battery_left_pct": 50, "charging_right": false, "charging_left": false,
            "charging_case": false});
        assert_eq!(ok("AirPods", m, &[]), ("apple_airpods", want));
        let m = "4c000719010e2002f98f0000058de7929a3aa09ed6fbb010db935b056c";
        assert_eq!(ok("AirPods", m, &[]).1["battery_right_pct"], 90);
        assert!(dec("", "4c000719010e2022f58f", &[]).is_none());
    }

    #[test]
    fn apple_watch() {
        let r = ok("Watch", "4c0010050b182068dd", &[]);
        assert_eq!(r, ("apple_watch", json!({"unlocked": false})));
        assert_eq!(ok("Watch", "4c0010050b982068dd", &[]).1["unlocked"], true);
        assert!(dec("", "4c0010050b1a2068dd", &[]).is_none());
    }

    #[test]
    fn battery_service() {
        let r = ok("", "", &[(0x180F, "21")]);
        assert_eq!(r, ("battery_service", json!({"battery_pct": 33})));
        assert!(dec("", "", &[(0x180F, "")]).is_none());
    }

    #[test]
    fn ibeacon_shows_no_identifiers() {
        let r = ok(
            "BlueCharm",
            "4c000215426c7565436861726d426561636f6e730efe1355c5",
            &[],
        );
        assert_eq!(r, ("ibeacon", json!({"tx_power_dbm": -59})));
        let r = ok(
            "NRF51822",
            "4c000215fda50693a4e24fb1afcfc6eb07647825000100021a",
            &[],
        );
        assert_eq!(r, ("ibeacon", json!({"voltage_v": 2.6})));
    }

    #[test]
    fn trackers() {
        let t = json!({"tracker": true});
        assert_eq!(ok("nut", "12345678", &[]), ("nut_tracker", t.clone()));
        let s = [(0x0900, "aabbccddeeff160100010100")];
        assert_eq!(ok("nutale", "", &s), ("nutale_tracker", t.clone()));
        assert_eq!(ok("iTAG", "8afc23eb", &[]), ("itag_tracker", t.clone()));
        let r = ok("iTAG", "8afc23eb", &[(0x180F, "55")]);
        assert_eq!(r.1, json!({"tracker": true, "battery_pct": 85}));
        assert_eq!(
            ok("", "80010215123480c390ffbbc5", &[]),
            ("gigaset_gtag", t.clone())
        );
        assert_eq!(
            ok("Nyon-XXX", "a60210eb002500", &[]),
            ("bosch_nyon", t.clone())
        );
        assert_eq!(
            ok("FMT100_3498163_LE", "", &[]),
            ("teltonika_fmt100", t.clone())
        );
        let r = ok("TicWatch GTH Pro", "0000aabbccddeeff", &[]);
        assert_eq!(r, ("ticwatch_gth", t));
        assert!(dec("iTAG", "8afc", &[]).is_none());
    }

    #[test]
    fn feasycom() {
        let r = ok("", "", &[(0xFFF0, "27021992aabbccddeeff64")]);
        let want = json!({"product": "BP108", "plugged_in": false, "battery_pct": 100});
        assert_eq!(r, ("feasycom_beacon", want));
        let r = ok("", "", &[(0xFFF0, "29021992aabbccddeeff65")]);
        assert_eq!(r.1, json!({"product": "BP103B", "plugged_in": true}));
        assert!(dec("", "", &[(0xFFF0, "99021992aabbccddeeff64")]).is_none());
    }

    #[test]
    fn holyiot() {
        let m = "4c000215cde0598cbc284b89b3786039a1da9efc271b000ec9";
        let r = ok("Holy-IOT", m, &[(0x5242, "4164aabbccddeeff0405040000")]);
        assert_eq!(r, ("holyiot_beacon", json!({"battery_pct": 100})));
    }

    #[test]
    fn kkm() {
        let r = ok("", "", &[(0xFEAA, "2101070e5b154f2169")]);
        let want = json!({"voltage_v": 3.675, "temperature_c": 21.3, "humidity": 33.41});
        assert_eq!(r, ("kkm_k6p", want));
        let r = ok("", "", &[(0xFEAA, "21010f0e5befbb42d1ffc200000407")]);
        let want = json!({"voltage_v": 3.675, "temperature_c": -16.27, "humidity": 66.81,
            "accel_x": -62.0, "accel_y": 0.0, "accel_z": 1031.0});
        assert_eq!(r, ("kkm_k9", want));
        let r = ok("", "", &[(0xFEAA, "21010b0c1318000021fffdfc12")]);
        let want = json!({"voltage_v": 3.091, "temperature_c": 24.0, "accel_x": 33.0,
            "accel_y": -3.0, "accel_z": -1006.0});
        assert_eq!(r, ("kkm_sensor_beacon", want));
        // An Eddystone UID frame is not a sensor frame.
        assert!(dec("", "", &[(0xFEAA, "00e2010203040506070809")]).is_none());
    }

    #[test]
    fn mikrotik() {
        let r = ok(
            "TG-BT5-IN/-OUT",
            "4f090100cea6000000000200a01c91085700185f",
            &[],
        );
        let want = json!({"accel_x_g": 0.0, "accel_y_g": 0.0, "accel_z_g": 0.0078125,
            "temperature_c": 28.625, "uptime_s": 5703825, "reed": false, "tilt": false,
            "free_fall": false, "impact_x": true, "impact_y": true, "impact_z": false,
            "battery_pct": 95});
        assert_eq!(r, ("mikrotik_tg_bt5", want));
        let r = ok("", "4f0901009e11fffffeff0000a119e802000029e4", &[]);
        assert_eq!(r.1["reed"], true);
        assert_eq!(r.1["impact_z"], true);
        assert_eq!(r.1["battery_pct"], 100);
        assert!(dec("", "4f090101cea6000000000200a01c91085700185f", &[]).is_none());
    }

    #[test]
    fn mokosmart() {
        let r = ok("", "", &[(0xFF01, "64000000005085a000f0ffe003")]);
        let want = json!({"battery_pct": 100, "accel_x_m_s2": -24.101,
            "accel_y_m_s2": -3.767, "accel_z_m_s2": -8.031});
        assert_eq!(r, ("mokosmart_beacon", want));
        let r = ok("", "", &[(0xFEAB, "70000a011201ee0caf03def14635998a")]);
        let want = json!({"temperature_c": 27.4, "humidity": 49.4, "voltage_v": 3.247});
        assert_eq!(r, ("mokosmart_beaconx_pro", want));
        let r = ok(
            "",
            "",
            &[(0xFEAB, "60000a010007154039c0fa000bf901f40c93fe3487")],
        );
        let want = json!({"accel_x_m_s2": 5.335, "accel_y_m_s2": 14.498,
            "accel_z_m_s2": -1.506, "voltage_v": 3.065});
        assert_eq!(r, ("mokosmart_beaconx_pro", want));
        assert!(dec("", "", &[(0xFEAB, "7000")]).is_none());
    }

    #[test]
    fn rdl52832() {
        let m = "4c000215fda50693a4e24fb1afcfc6eb07647825270f270fd8";
        let r = ok(
            "RDL52832",
            m,
            &[(0x0318, "183a2f33010000020000000100000907")],
        );
        let want = json!({"temperature_c": 24.2265625, "humidity": 47.19921875,
            "accel_x_m_s2": -0.196, "accel_y_m_s2": 0.098, "accel_z_m_s2": 9.512,
            "tx_power_dbm": -40});
        assert_eq!(r, ("radioland_rdl52832", want));
        let m = "4c000215fda50693a4e24fb1afcfc6eb0764782500010002d8";
        let r = ok(
            "RDL52832",
            m,
            &[(0x0318, "194c3a39000001040000000901000908")],
        );
        assert_eq!(r.1["accel_x_m_s2"], 1.373);
        assert_eq!(r.1["accel_z_m_s2"], -9.611);
    }

    #[test]
    fn unknown_payloads() {
        assert!(dec("", "", &[]).is_none());
        assert!(dec("", "ffff0102030405", &[]).is_none());
        assert!(dec("", "", &[(0x1234, "0102")]).is_none());
        assert!(dec("T201", "", &[]).is_none());
    }
}
