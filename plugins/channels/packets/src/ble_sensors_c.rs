//! Still more sensor models in Bluetooth LE adverts: Aranet (4, 2, Radiation, Radon), RuuviTag
//! and Ruuvi Air, ThermoBeacon, ThermoPro, April Brother, Blue Maestro, Jaalee, Mopeka, Onset
//! HOBO, Oria / SensorPro, Otodata, Sensirion, Sensor Easy, SensorPush, Chef iQ, Moat, Kegtron,
//! OKOK scales, AirPods battery levels, the Apple Watch lock state, the Battery Service
//! level, sensor beacons (KKM, MikroTik, Mokosmart, Radioland, Feasycom, HolyIoT) and tracker tags.
//!
//! Indexes in the comments count the manufacturer data from its first byte, the company id
//! included (`M[0..2]`). Beacons and trackers report only their kind, battery and sensor
//! readings: never a MAC, beacon UUID/major/minor, serial or key, since those follow a person.
//!
//! Parts are ported from libraries under MIT (Apache-2.0 for okokscale.py), © their authors,
//! see THIRD_PARTY.md: thermopro-ble, ruuvitag-ble, bluemaestro-ble, thermobeacon-ble,
//! mopeka-iot-ble, sensorpush-ble, sensorpro-ble, sensirion-ble, kegtron-ble, moat-ble
//! (github.com/Bluetooth-Devices), Aranet4-Python (Anrijs), chefiq-ble (Invader444) and
//! okokscale.py (rrooggiieerr).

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
    chefiq,
    moat_s2,
    kegtron,
    okok_scale,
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

/// Aranet (company 0x0702; ported from Aranet4-Python, MIT). Readings are only sent with "Smart
/// Home integration" on (flag bit 5). Aranet4: 22 bytes, flags M[2], CO2 M[10], temperature
/// M[12] /20, pressure M[14] /10, humidity M[16], battery M[17], status colour M[18], interval
/// M[19], age M[21]. Aranet2 (M[2] = 1), Aranet Radiation (2) and Aranet Radon (3): 24 bytes,
/// flags M[3]; battery M[19], interval M[21], age M[23]. A reading with its top bit set (radon
/// ≥ 0x1F00) is an error and left out.
fn aranet4(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 9 && m[..2] == [0x02, 0x07])?;
    let named4 = a.name.is_some_and(|n| n.starts_with("Aranet4"));
    let other = a.name.is_some_and(|n| ["Aranet2", "Aranet\u{2622}", "AranetRn"].iter().any(|p| n.starts_with(p)));
    let a4 = named4 || !other && m.len() == 24;
    let (model, flags, d) = match (a4, m[2], m.len()) {
        (true, _, 24) => ("aranet4", m[2], &m[1..]),
        (false, 1, 26) => ("aranet2", m[3], &m[2..]),
        (false, 2, 26) => ("aranet_radiation", m[3], &m[2..]),
        (false, 3, 26) => ("aranet_radon", m[3], &m[2..]),
        _ => return None,
    };
    if flags & 0x20 == 0 {
        return None;
    }
    // d is the library's layout: d[0] is the device type (0 for the Aranet4).
    let mut v = Values::new();
    let ok15 = |i: usize| le(d, i) >> 15 == 0;
    let temp = |v: &mut Values, i: usize| {
        if le(d, i) >> 14 & 1 == 0 {
            put(v, "temperature_c", r(le(d, i) as f64 * 0.05, 1));
        }
    };
    match model {
        "aranet4" => {
            if ok15(9) {
                put(&mut v, "co2_ppm", le(d, 9));
            }
            temp(&mut v, 11);
            if ok15(13) {
                put(&mut v, "pressure_hpa", r(le(d, 13) as f64 * 0.1, 1));
            }
            put(&mut v, "humidity", d[15]);
        }
        "aranet_radiation" => {
            let total = u32::from_le_bytes([d[6], d[7], d[8], d[9]]);
            if total >> 31 == 0 {
                put(&mut v, "dose_total_msv", r(total as f64 / 1e6, 4));
            }
            put(&mut v, "dose_duration_s", u32::from_le_bytes([d[10], d[11], d[12], d[13]]));
            if ok15(14) {
                put(&mut v, "dose_rate_usv_h", r(le(d, 14) as f64 / 1000.0, 3));
            }
        }
        _ => {
            let radon = model == "aranet_radon";
            if radon && le(d, 8) < 0x1F00 {
                put(&mut v, "radon_bq_m3", le(d, 8));
            }
            // The AranetRn1 has no temperature or humidity sensor and sends 0.
            let rn1 = radon && a.name.is_some_and(|n| n.starts_with("AranetRn1"));
            if !rn1 && !(radon && le(d, 10) == 0) {
                temp(&mut v, 10);
            }
            if radon && ok15(12) {
                put(&mut v, "pressure_hpa", r(le(d, 12) as f64 * 0.1, 1));
            }
            if ok15(14) && !rn1 && !(radon && le(d, 14) == 0) {
                put(&mut v, "humidity", r(le(d, 14) as f64 * 0.1, 1));
            }
        }
    }
    let at = if model == "aranet4" { 16 } else { 17 }; // battery, status, interval, age
    put(&mut v, "battery_pct", d[at] & 0x7F);
    if model != "aranet_radiation" {
        let colour = ["error", "green", "yellow", "red"].get(d[at + 1] as usize);
        if model == "aranet2" {
            let st = ["off", "under", "over", "-"];
            put(&mut v, "humidity_alert", st[(d[at + 1] & 3) as usize]);
            put(&mut v, "temperature_alert", st[(d[at + 1] >> 2 & 3) as usize]);
        } else if let Some(c) = colour {
            put(&mut v, "status", *c);
        }
    }
    put(&mut v, "interval_s", le(d, at + 2));
    put(&mut v, "age_s", le(d, at + 4));
    Some((model, v))
}

/// Ruuvi Air indoor air quality score (0–100) from CO2 and PM2.5, as ruuvitag-ble computes it.
fn ruuvi_iaqs(co2: Option<u16>, pm25: Option<f64>) -> Option<u8> {
    let c = (co2?.clamp(420, 2300) - 420) as f64 * 100.0 / 1880.0;
    let p = pm25?.clamp(0.0, 60.0) * 100.0 / 60.0;
    Some((100.0 - c.hypot(p)).round().clamp(0.0, 100.0) as u8)
}

/// Ruuvi Air formats 6 (20 bytes) and E1 (40 bytes, an extended advert): all ones marks a
/// missing reading; VOC, NOx and (format 6) sound are 9-bit, their low bit in the flags byte.
fn ruuvi_air(v: &mut Values, m: &[u8], e1: bool) {
    let ok = |i: usize| be(m, i) != 0xFFFF;
    let flags = m[if e1 { 30 } else { 18 }];
    if be(m, 3) != 0x8000 {
        put(v, "temperature_c", r(be(m, 3) as i16 as f64 * 0.005, 3));
    }
    if ok(5) {
        put(v, "humidity", r(be(m, 5) as f64 / 400.0, 3));
    }
    if ok(7) {
        put(v, "pressure_hpa", (be(m, 7) as f64 + 50_000.0) / 100.0);
    }
    let pm_at: &[(&str, usize)] = if e1 {
        &[("pm1_ug_m3", 9), ("pm2_5_ug_m3", 11), ("pm4_ug_m3", 13), ("pm10_ug_m3", 15)]
    } else {
        &[("pm2_5_ug_m3", 9)]
    };
    for &(k, i) in pm_at {
        if ok(i) {
            put(v, k, r(be(m, i) as f64 / 10.0, 1));
        }
    }
    let co2_at = if e1 { 17 } else { 11 };
    let co2 = ok(co2_at).then(|| be(m, co2_at));
    if let Some(c) = co2 {
        put(v, "co2_ppm", c);
    }
    let nine = |i: usize, bit: u8| {
        let x = (m[i] as u16) << 1 | (flags & bit != 0) as u16;
        (x != 511).then_some(x)
    };
    let at = if e1 { 19 } else { 13 };
    if let Some(x) = nine(at, 0x40) {
        put(v, "voc_index", x);
    }
    if let Some(x) = nine(at + 1, 0x80) {
        put(v, "nox_index", x);
    }
    if e1 {
        let l = m[21..24].iter().fold(0u32, |a, &x| a << 8 | x as u32);
        if l != 0xFF_FFFF {
            put(v, "illuminance_lux", r(l as f64 / 100.0, 2));
        }
        put(v, "calibrating", flags & 1 != 0);
    } else {
        match m[15] {
            0xFF => {}
            0 => put(v, "illuminance_lux", 0),
            x => {
                let lux = (x as f64 * 65536f64.ln() / 254.0).exp() - 1.0;
                put(v, "illuminance_lux", lux.round() as u32);
            }
        }
        if let Some(x) = nine(16, 0x10) {
            put(v, "sound_db", r(x as f64 / 5.0 + 18.0, 2));
        }
    }
    let pm25 = v.get("pm2_5_ug_m3").and_then(Value::as_f64);
    if let Some(q) = ruuvi_iaqs(co2, pm25) {
        put(v, "air_quality", q);
    }
}

/// RuuviTag, company 0x0499: data format 3 (16 bytes) and 5 (26 bytes, ends with the MAC, which
/// is skipped). Acceleration is sent in milli-g. Format 5 marks a missing reading with all ones
/// (or 0x8000 for signed fields). Ruuvi Air: formats 6 and E1 (ported from ruuvitag-ble, MIT).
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
        (6, 22) | (0xE1, 42) => {
            ruuvi_air(&mut v, &m, m[2] == 0xE1);
            return Some(("ruuvi_air", v));
        }
        _ => return None,
    }
    Some(("ruuvitag", v))
}

/// Probe n's key for `base` (temperature_c, ambient_c, battery_pct, …): base, base_2, …
fn nth(base: &str, n: u8) -> String {
    if n <= 1 { base.into() } else { format!("{base}_{n}") }
}

/// TP96x / TP97x probe battery from its voltage (mV), as thermopro-ble estimates it.
fn tp96_battery(mv: u16) -> f64 {
    let p = 52.317286 * (mv as f64 / 273.624277936 - 8.76485439394).tanh() + 51.06925;
    r(p.clamp(0.0, 100.0), 2)
}

/// ThermoPro, by name. TP34x/35x/39x/59x: M[0..2] is not a company id; temperature M[1] s16 LE
/// /10, humidity M[3], battery M[4] bits 0–1 (0 low, 1 half, 2 full). TempSpike TP96x (7 or 13
/// bytes): probe M[0], internal and ambient (LE, +30 offset), battery mV. TP97x (23 bytes):
/// probe, ambient and tip/centre/end (f32) in °F with a 54 offset.
fn thermopro(a: &Adv) -> Option<(&'static str, Values)> {
    const NAMES: &[(&str, &str)] = &[
        ("TP350", "thermopro_tp350"),
        ("TP357", "thermopro_tp357"),
        ("TP358", "thermopro_tp358"),
        ("TP359", "thermopro_tp359"),
        ("TP393", "thermopro_tp393"),
        ("TP34", "thermopro_tp34x"),
        ("TP35", "thermopro_tp35x"),
        ("TP39", "thermopro_tp39x"),
        ("TP59", "thermopro_tp59x"),
        ("TP96", "thermopro_tp96x"),
        ("TP97", "thermopro_tp97x"),
    ];
    let model = NAMES.iter().find(|(n, _)| named(a, n))?.1;
    let m = mfg(a)?;
    let f_to_c = |f: f64| r((f - 54.0 - 32.0) * 5.0 / 9.0, 1);
    let mut v = Values::new();
    match m.len() {
        23 if model == "thermopro_tp97x" => {
            let n = m[0] + 1;
            put(&mut v, &nth("ambient_c", n), f_to_c(le(&m, 1) as f64).trunc());
            put(&mut v, &nth("battery_pct", n), tp96_battery(le(&m, 3)));
            for (k, i) in [("temperature_c", 5), ("center_c", 9), ("end_c", 13)] {
                let f = f32::from_le_bytes([m[i], m[i + 1], m[i + 2], m[i + 3]]) as f64;
                put(&mut v, &nth(k, n), f_to_c(f));
            }
        }
        7 | 13 if model.starts_with("thermopro_tp9") => {
            let n = m[0] + 1;
            put(&mut v, &nth("temperature_c", n), le(&m, 1) as i32 - 30);
            put(&mut v, &nth("ambient_c", n), le(&m, 5) as i32 - 30);
            put(&mut v, &nth("battery_pct", n), tp96_battery(le(&m, 3)));
        }
        6.. if !model.starts_with("thermopro_tp9") && m[0] == 0xC2 => {
            if let Some(b) = [1, 50, 100].get((m[4] & 3) as usize) {
                put(&mut v, "battery_pct", *b);
            }
            if m[1..4] != [0xFF; 3] {
                put(&mut v, "temperature_c", le(&m, 1) as i16 as f64 / 10.0);
                put(&mut v, "humidity", m[3]);
            }
        }
        _ => return None,
    }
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

/// Blue Maestro (as bluemaestro-ble, MIT, reads it), company 0x0133: M[2] = layout version,
/// battery M[3]. Classic layouts: BE values /10 from M[8] (temperature, then humidity and dew
/// point, or humidity and pressure). Maxi layouts (41–43): LE values /100 from M[17]
/// (temperature, humidity, then pressure as 32 bits); their dew point is computed.
fn bluemaestro(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 3 && m[..2] == [0x33, 0x01])?;
    let (model, need) = match m[2] {
        8 => ("bluemaestro_temperature_v8", 10),
        0x0D => ("bluemaestro_tempo_disc_1in1", 10),
        0x16 | 0x17 => ("bluemaestro_tempo_disc_3in1", 14),
        0x1B => ("bluemaestro_tempo_disc_4in1", 14),
        41 => ("bluemaestro_tempo_disc_maxi_t", 19),
        42 => ("bluemaestro_tempo_disc_maxi_thd", 21),
        43 => ("bluemaestro_tempo_disc_maxi_thpd", 25),
        _ => return None,
    };
    if m.len() < need {
        return None;
    }
    let mut v = Values::new();
    put(&mut v, "battery_pct", m[3]);
    if m[2] >= 41 {
        let t = le(&m, 17) as i16 as f64 / 100.0;
        put(&mut v, "temperature_c", t);
        if m[2] >= 42 {
            let h = le(&m, 19) as i16 as f64 / 100.0;
            put(&mut v, "humidity", h);
            if h > 0.0 && h <= 100.0 && t != -243.5 {
                let al = (h / 100.0).ln() + 17.67 * t / (t + 243.5);
                put(&mut v, "dew_point_c", (243.5 * al / (17.67 - al) * 100.0 + 0.5).floor() / 100.0);
            }
        }
        if m[2] == 43 {
            put(&mut v, "pressure_hpa", i32::from_le_bytes([m[21], m[22], m[23], m[24]]) as f64 / 100.0);
        }
        return Some((model, v));
    }
    let d = |i| be(&m, i) as i16 as f64 / 10.0;
    put(&mut v, "temperature_c", d(8));
    if need == 14 {
        put(&mut v, "humidity", be(&m, 10) as f64 / 10.0);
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

/// Oria / SensorPro T201 / T301 (as sensorpro-ble, MIT, reads them): M[0..2] = 55 AA (not a
/// company id), M[2] = 01, M[3] = 01 (T201) or 05 (T301), MAC M[4..10] skipped (it starts
/// A4 C1); voltage M[10], temp M[12] and humidity M[14] (BE /100), battery M[16]. Accepted by
/// name, or unnamed when that MAC prefix is there.
fn oria(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 17 && m[..2] == [0x55, 0xAA])?;
    let oui = m[2] == 1 && m[4..6] == [0xA4, 0xC1];
    let model = if named(a, "T201") || oui && m[3] == 1 {
        "oria_t201"
    } else if named(a, "T301") || oui && m[3] == 5 {
        "oria_t301"
    } else {
        return None;
    };
    let mut v = Values::new();
    put(&mut v, "voltage_v", be(&m, 10) as f64 / 100.0);
    put(&mut v, "temperature_c", be(&m, 12) as i16 as f64 / 100.0);
    put(&mut v, "humidity", be(&m, 14) as f64 / 100.0);
    put(&mut v, "battery_pct", m[16]);
    Some((model, v))
}

/// Sensirion gadgets (as sensirion-ble, MIT, reads them), company 0x06D5: M[3] = sample type
/// (04 SHT3x T+RH, 06 SHT4x T+RH, 08 / 0A T+RH+CO2), device id M[4..6] skipped; raw sensor
/// words LE from M[6].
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
        0x04 => {
            put(&mut v, "temperature_c", r(le(&m, 6) as f64 * 175.0 / 65535.0 - 45.0, 1));
            put(&mut v, "humidity", r(rh * 100.0, 1));
            Some(("sensirion_sht3x", v))
        }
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

/// ThermoBeacon (Brifit, SensorBlue; as thermobeacon-ble, MIT, reads it): M[0..2] =
/// 10/11/14/15/18/1B/30 00 (a model code, not a company id), M[3] bit 7 button, MAC M[4..10]
/// skipped. 20 bytes: voltage M[10] (mV), temp M[12], humidity M[14] (s16 LE /16). 22 bytes:
/// maximum M[10] and minimum M[16] temperature.
fn thermobeacon(a: &Adv) -> Option<(&'static str, Values)> {
    const IDS: [u8; 7] = [0x10, 0x11, 0x14, 0x15, 0x18, 0x1B, 0x30];
    let m = mfg(a).filter(|m| m.len() >= 4 && m[1] == 0 && IDS.contains(&m[0]))?;
    let t = |i| le(&m, i) as i16 as f64 / 16.0;
    let mut v = Values::new();
    match m.len() {
        20 => {
            if !(0.0..=100.0).contains(&t(14)) || t(12) > 100.0 {
                return None;
            }
            put(&mut v, "temperature_c", t(12));
            put(&mut v, "humidity", t(14));
            let mv = le(&m, 10) as f64;
            put(&mut v, "voltage_v", mv / 1000.0);
            let pct = match mv {
                3000.0.. => 100.0,
                2600.0.. => 60.0 + (mv - 2600.0) * 0.1,
                2500.0.. => 40.0 + (mv - 2500.0) * 0.2,
                2450.0.. => 20.0 + (mv - 2450.0) * 0.4,
                _ => 0.0,
            };
            put(&mut v, "battery_pct", pct.round());
            put(&mut v, "button", m[3] & 0x80 != 0);
        }
        22 => {
            put(&mut v, "temperature_max_c", t(10));
            put(&mut v, "temperature_min_c", t(16));
        }
        _ => return None,
    }
    Some(("thermobeacon", v))
}

/// Mopeka tank sensors (as mopeka-iot-ble, MIT, reads them), company 0x0059, 12 bytes: model
/// M[2], battery M[3] (/32 V), temp M[4] bits 0–6 (−40 offset), bit 7 button, raw echo M[5]
/// (14 bits LE) and read quality M[6] bits 7–6, tilt M[10..12]. The tank's contents are not in
/// the advert: the Pro Check H2O is read as water, every other model as propane.
fn mopeka(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 12 && m[..2] == [0x59, 0x00])?;
    let model = match m[2] {
        3 => "mopeka_pro_check",
        4 => "mopeka_pro_200",
        5 => "mopeka_pro_check_h2o",
        6 => "mopeka_lippert_bottlecheck",
        8 | 9 => "mopeka_pro_plus",
        10 | 11 => "mopeka_td40",
        12 => "mopeka_pro_check_universal",
        18 => "mopeka_pro_200b",
        _ => return None,
    };
    let t = (m[4] & 0x7F) as f64;
    let volt = m[3] as f64 / 32.0;
    // Temperature-dependent scale from the raw echo reading to millimetres.
    let (c0, c1, c2) = if m[2] == 5 {
        (0.600592, 0.003124, -1.368e-5)
    } else {
        (0.573045, -0.002822, -5.35e-6)
    };
    let quality = m[6] >> 6;
    let mut v = Values::new();
    put(&mut v, "temperature_c", t - 40.0);
    if quality >= 1 {
        let mm = (le(&m, 5) & 0x3FFF) as f64 * (c0 + c1 * t + c2 * t * t);
        put(&mut v, "level_mm", mm.trunc());
    }
    put(&mut v, "read_quality_pct", (quality as f64 / 3.0 * 100.0).round());
    put(&mut v, "button", m[4] & 0x80 != 0);
    put(&mut v, "voltage_v", volt);
    put(
        &mut v,
        "battery_pct",
        r(((volt - 2.2) / 0.65 * 100.0).clamp(0.0, 100.0), 1),
    );
    put(&mut v, "position_x", m[10]);
    put(&mut v, "position_y", m[11]);
    Some((model, v))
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

/// SensorPush (as sensorpush-ble, MIT, reads it). HT.w (5 bytes, M[0] = 04) and HTP.xw (7
/// bytes, M[0] = 00): the readings are the digits of one LE integer M[1..] in mixed radix: temp
/// (66001 or 72001 steps of 0.0025 °C from −40), humidity (40001 steps of 0.0025 %), pressure
/// (95001 Pa steps from 30000 Pa). TC.x (named, M[0] = 08): 32001 steps of 0.0625 °C from
/// −200. The old HT1 (named "s", 4 bytes): 12-bit humidity and 14-bit temperature, SHT21-style.
fn sensorpush(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a)?;
    let mut v = Values::new();
    if a.name == Some("s") && m.len() == 4 && (m[3] & 0x7C) >> 2 == 1 {
        let h = (m[0] as u32 | (m[1] as u32 & 0x0F) << 8) as f64;
        let t = (m[1] as u32 >> 4 | (m[2] as u32) << 4 | (m[3] as u32 & 3) << 12) as f64;
        put(&mut v, "temperature_c", r(-46.85 + 175.72 * t / 16384.0, 2));
        put(&mut v, "humidity", r((-6.0 + 125.0 * h / 4096.0).clamp(0.0, 100.0), 2));
        return Some(("sensorpush_ht1", v));
    }
    if m.len() >= 4 && m[0] == 0x08 && a.name.is_some_and(|n| n.contains("TC")) {
        let x = uint_le(&m[1..]) % 32_001;
        put(&mut v, "temperature_c", r(x as f64 * 0.0625 - 200.0, 2));
        return Some(("sensorpush_tc", v));
    }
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
    put(
        &mut v,
        "temperature_c",
        r((x % t_steps) as f64 * 0.0025 - 40.0, 2),
    );
    put(
        &mut v,
        "humidity",
        r((x / t_steps % 40_001) as f64 * 0.0025, 2),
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

/// Chef iQ CQ60 probe (as chefiq-ble, MIT, reads it), company 0x05CD, at most 18 bytes: M[2]
/// low nibble packet type (1 temperatures, 3 status), M[3] high nibble protocol major.
/// Temperatures are s16 LE /10 °C, −40 to 600 (32000 and up = no reading). Major 2/3: MAC
/// M[4..10] (skipped), battery M[10] (3 only), chip M[11], food M[12], ambient M[14]. Major 4:
/// battery M[4], chip M[5], ambient M[6], food M[8], tips M[10..16]. Major 5: ambient M[4],
/// food M[6], tips M[8..16]; its status packet has battery M[10] and chip M[11].
fn chefiq(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| (4..=20).contains(&m.len()) && m[..2] == [0xCD, 0x05])?;
    let major = m[3] >> 4;
    let mut v = Values::new();
    let temp = |i: usize| le(&m, i) as i16 as f64 / 10.0;
    let ok_t = |i: usize| le(&m, i) as i16 >= 32000 || (-40.0..=600.0).contains(&temp(i));
    let (battery, chip, temps): (Option<usize>, Option<usize>, &[(&str, usize)]) = match (m[2] & 0x0F, major) {
        (1, 2 | 3) => (
            (major == 3).then_some(10),
            Some(11),
            &[("food_c", 12), ("ambient_c", 14)],
        ),
        (1, 4) => (
            Some(4),
            Some(5),
            &[("ambient_c", 6), ("food_c", 8), ("tip_1_c", 10), ("tip_2_c", 12), ("tip_3_c", 14)],
        ),
        (1, 5) => (
            None,
            None,
            &[("ambient_c", 4), ("food_c", 6), ("tip_1_c", 8), ("tip_2_c", 10), ("tip_3_c", 12), ("tip_4_c", 14)],
        ),
        (3, 5..) if m.len() >= 12 => (Some(10), Some(11), &[]),
        _ => return None,
    };
    if temps.iter().any(|&(_, i)| m.len() < i + 2 || !ok_t(i)) {
        return None;
    }
    if let Some(i) = battery {
        put(&mut v, "battery_pct", m[i]);
    }
    if let Some(i) = chip {
        put(&mut v, "chip_c", m[i]);
    }
    for &(k, i) in temps {
        if (-40.0..=600.0).contains(&temp(i)) {
            put(&mut v, k, temp(i));
        }
    }
    Some(("chefiq_cq60", v))
}

/// Moat S2 (as moat-ble, MIT, reads it), named "Moat_S2", service data 0x1000: temperature
/// S[10] and humidity S[12] (LE, SHT-style), battery S[14] mV.
fn moat_s2(a: &Adv) -> Option<(&'static str, Values)> {
    if !a.name?.to_ascii_lowercase().contains("moat_s2") {
        return None;
    }
    let s = svc(a, 0x1000).filter(|s| s.len() >= 16)?;
    let mv = le(s, 14) as f64;
    let pct = match mv {
        3000.0.. => 100.0,
        2900.0.. => 42.0 + (mv - 2900.0) * 0.58,
        2740.0.. => 18.0 + (mv - 2740.0) * 0.15,
        2440.0.. => 6.0 + (mv - 2440.0) * 0.04,
        2100.0.. => (mv - 2100.0) * 6.0 / 340.0,
        _ => 0.0,
    };
    let mut v = Values::new();
    put(&mut v, "temperature_c", r(-46.85 + 175.72 * le(s, 10) as f64 / 65536.0, 3));
    put(&mut v, "humidity", r(-6.0 + 125.0 * le(s, 12) as f64 / 65536.0, 3));
    put(&mut v, "voltage_v", mv / 1000.0);
    put(&mut v, "battery_pct", r(pct, 1));
    Some(("moat_s2", v))
}

/// Kegtron KT-100 / KT-200 keg monitor (as kegtron-ble, MIT, reads it), company 0xFFFF, 29
/// bytes: keg size M[2], start volume M[4], dispensed M[6] (BE mL), port M[8] (bit 6 two-port
/// model, bit 4 second port, bit 0 configured). The port's user-given label M[9..29] is not
/// shown.
fn kegtron(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 29 && m[..2] == [0xFF, 0xFF])?;
    let p = m[8];
    let dual = p & 0x40 != 0;
    let mut v = Values::new();
    if dual {
        put(&mut v, "port", if p & 0x10 != 0 { 2 } else { 1 });
    }
    let size = be(&m, 2);
    put(&mut v, "keg_size_l", size as f64 / 1000.0);
    let kind = match size {
        9464 => "half corny (2.5 gal)",
        18927 => "corny (5.0 gal)",
        19550 | 19558 | 19711 => "1/6 barrel (5.167 gal)",
        20000 => "20 L (5.283 gal)",
        20457 => "pin (5.404 gal)",
        29337 => "1/4 barrel (7.75 gal)",
        40915 => "firkin (10.809 gal)",
        50000 => "50 L (13.209 gal)",
        58674 => "1/2 barrel (15.5 gal)",
        _ => "other",
    };
    put(&mut v, "keg_type", kind);
    put(&mut v, "volume_start_l", be(&m, 4) as f64 / 1000.0);
    put(&mut v, "volume_dispensed_l", be(&m, 6) as f64 / 1000.0);
    put(&mut v, "configured", p & 1 != 0);
    Some((if dual { "kegtron_kt200" } else { "kegtron_kt100" }, v))
}

/// OKOK scales (as okokscale.py, Apache-2.0, reads them); `d` is the data after the 2-byte id.
/// Id CA 11, 23 bytes: XOR check d[16] (from CA ^ 11), d[1] bit 0 final, weight d[3..5] BE,
/// d[9] bits 1–2 divisor, bits 3–4 unit. Id CA 20, 19 bytes: XOR check d[12] (from 20, over 11
/// or 12 bytes), d[6] bit 0 final (else nothing), bit 2 /100, weight d[8..10] BE, impedance
/// d[10..12] BE /10. Id FF F0, 18 bytes: weight d[2..4] LE /10. Id ?? C0, 13 bytes: weight
/// d[0..2] BE, d[2] bit 7 encrypted, d[6] bit 0 final and the divisor/unit bits. The scale's
/// MAC that follows in most forms is skipped. Pounds and stones are shown in kg.
fn okok_scale(a: &Adv) -> Option<(&'static str, Values)> {
    let (cid, d) = a.mfg?;
    let mut v = Values::new();
    // Divisor and unit from a properties byte; st:lb is msb stones + lsb pounds.
    let weigh = |msb: u8, lsb: u8, props: u8| {
        let div = match props >> 1 & 3 {
            1 => 1.0,
            2 => 100.0,
            _ => 10.0,
        };
        let raw = (msb as u16) << 8 | lsb as u16;
        match props >> 3 & 3 {
            0 => raw as f64 / div,
            1 => raw as f64 / div / 2.0,
            2 => raw as f64 / div * 0.45359237,
            _ => (lsb as f64 / div + msb as f64 * 14.0) * 0.45359237,
        }
    };
    let kg = match cid {
        0x11CA if d.len() == 23 => {
            if d[..16].iter().fold(0xCA ^ 0x11, |x, b| x ^ b) != d[16] {
                return None;
            }
            put(&mut v, "stabilized", d[1] & 1 != 0);
            weigh(d[3], d[4], d[9])
        }
        0x20CA if d.len() == 19 => {
            let x11 = d[..11].iter().fold(0x20, |x, b| x ^ b);
            if d[12] != x11 && d[12] != x11 ^ d[11] || d[6] & 1 == 0 {
                return None;
            }
            put(&mut v, "impedance_ohm", be(d, 10) as f64 / 10.0);
            be(d, 8) as f64 / if d[6] & 4 != 0 { 100.0 } else { 10.0 }
        }
        0xF0FF if d.len() == 18 => le(d, 2) as f64 / 10.0,
        c if c & 0xFF == 0xC0 && d.len() == 13 && d[2] & 0x80 == 0 && be(d, 0) != 0 => {
            put(&mut v, "stabilized", d[6] & 1 != 0);
            weigh(d[0], d[1], d[6])
        }
        _ => return None,
    };
    if !(0.0..=300.0).contains(&kg) {
        return None;
    }
    put(&mut v, "weight_kg", r(kg, 2));
    Some(("okok_scale", v))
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
            "humidity": 19, "battery_pct": 98, "status": "green", "interval_s": 300, "age_s": 140});
        assert_eq!(r, ("aranet4", want));
        // Aranet4-Python's test adverts: Aranet2, Aranet Radiation, Aranet Radon.
        let r = ok("Aranet4 12345", "0207210503010005000143049f018b27350c023c00100055", &[]);
        let want = json!({"co2_ppm": 1091, "temperature_c": 20.8, "pressure_hpa": 1012.3,
            "humidity": 53, "battery_pct": 12, "status": "yellow", "interval_s": 60, "age_s": 16});
        assert_eq!(r, ("aranet4", want));
        let r = ok("Aranet2 278F8", "020701210404010000000000990100000a02003b097800520064", &[]);
        let want = json!({"temperature_c": 20.5, "humidity": 52.2, "battery_pct": 59,
            "humidity_alert": "under", "temperature_alert": "over", "interval_s": 120, "age_s": 82});
        assert_eq!(r, ("aranet2", want));
        // Integration flag off: no readings.
        assert!(dec("Aranet2 278F8", "020701010404010000000000990100000a02003b007800520064", &[]).is_none());
        let r = ok("Aranet\u{2622} 27DB3", "0207022126040100d03300006c60060082000063002c01580072", &[]);
        let want = json!({"dose_total_msv": 0.0133, "dose_duration_s": 417900,
            "dose_rate_usv_h": 0.13, "battery_pct": 99, "interval_s": 300, "age_s": 88});
        assert_eq!(r, ("aranet_radiation", want));
        let r = ok("AranetRn+ 298C9", "020703210406010000000700fe01c927ce010064015802f60108", &[]);
        let want = json!({"radon_bq_m3": 7, "temperature_c": 25.5, "pressure_hpa": 1018.5,
            "humidity": 46.2, "battery_pct": 100, "status": "green", "interval_s": 600, "age_s": 502});
        assert_eq!(r, ("aranet_radon", want));
        let r = ok("AranetRn1 298C9", "0207032104060100000007000000c92700000064015802f60108", &[]);
        assert!(r.1.get("temperature_c").is_none() && r.1.get("humidity").is_none());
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
        // Ruuvi Air, from ruuvitag-ble's tests: format 6 and format E1.
        let r = ok("", "990406144E40F8C915000602193200A34BBDC0FF00FF", &[]);
        let want = json!({"temperature_c": 25.99, "humidity": 41.58, "pressure_hpa": 1014.77,
            "pm2_5_ug_m3": 0.6, "co2_ppm": 537, "voc_index": 101, "nox_index": 1,
            "illuminance_lux": 1232, "sound_db": 48.0, "air_quality": 94});
        assert_eq!(r, ("ruuvi_air", want));
        let e1 = "9904E1170C5668C79E0065007004BD11CA00C90A0213E0AC000000DECDEE110000000000CBB8334C884F";
        let r = ok("", e1, &[]);
        let want = json!({"temperature_c": 29.5, "humidity": 55.3, "pressure_hpa": 1011.02,
            "pm1_ug_m3": 10.1, "pm2_5_ug_m3": 11.2, "pm4_ug_m3": 121.3, "pm10_ug_m3": 455.4,
            "co2_ppm": 201, "voc_index": 20, "nox_index": 4, "illuminance_lux": 13027.0,
            "calibrating": true, "air_quality": 81});
        assert_eq!(r, ("ruuvi_air", want));
    }

    #[test]
    fn thermobeacon() {
        let r = ok("", "100000001a110000f770580cf5016c0443090000", &[]);
        let want = json!({"temperature_c": 31.3125, "humidity": 70.75, "voltage_v": 3.16,
            "battery_pct": 100.0, "button": false});
        assert_eq!(r, ("thermobeacon", want));
        let r = ok("", "11000000ae0a000023dcb80b92017c03cdbb0300", &[]);
        assert_eq!(r.1["temperature_c"], 25.125);
        assert_eq!(r.1["humidity"], 55.75);
        assert!(dec("", "100000001a110000f770580cf501", &[]).is_none());
        // thermobeacon-ble's test advert for model 0x30.
        let r = ok("", "300000008b0100005d44d60b5901590344000c00", &[]);
        let want = json!({"temperature_c": 21.5625, "humidity": 53.5625, "voltage_v": 3.03,
            "battery_pct": 100.0, "button": false});
        assert_eq!(r, ("thermobeacon", want));
    }

    #[test]
    fn thermopro() {
        let r = ok("TP357", "c2100147022c", &[]);
        let want = json!({"temperature_c": 27.2, "humidity": 71, "battery_pct": 100});
        assert_eq!(r, ("thermopro_tp357", want));
        // thermopro-ble's test adverts: TP59 low battery, TP349 (its address after the frame),
        // TP960R and TP962R probes, TP972S with tip, centre and end.
        let r = ok("TP59 (6906)", "c2da0031002c", &[]);
        let want = json!({"temperature_c": 21.8, "humidity": 49, "battery_pct": 1});
        assert_eq!(r, ("thermopro_tp59x", want));
        let r = ok("TP349", "c2f80038223b01e1254a74adc4", &[]);
        assert_eq!(r.1["temperature_c"], 24.8);
        let r = ok("TP960R (0000)", "003a0030083800", &[]);
        assert_eq!((r.0, &r.1["temperature_c"], &r.1["ambient_c"]), ("thermopro_tp96x", &json!(28), &json!(26)));
        assert_eq!(r.1["battery_pct"].as_f64().map(f64::round), Some(9.0));
        let r = ok("TP962R (0000)", "0137003b0b3700", &[]);
        let want = json!({"temperature_c_2": 25, "ambient_c_2": 25, "battery_pct_2": 100.0});
        assert_eq!(r.1, want);
        let r = ok("TP972S", "0072006a0a33d3b8420040ae426606ae426c54737744f8", &[]);
        assert_eq!(
            (&r.1["temperature_c"], &r.1["center_c"], &r.1["end_c"], &r.1["ambient_c"]),
            (&json!(3.6), &json!(0.6), &json!(0.6), &json!(15.0))
        );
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
        // bluemaestro-ble's golden vectors: v8 and the Maxi layouts.
        let r = ok("", "330108570000000000f2", &[]);
        let want = json!({"battery_pct": 87, "temperature_c": 24.2});
        assert_eq!(r, ("bluemaestro_temperature_v8", want));
        let r = ok("", "33012b570000000000000000000000000074097413cd8b0100", &[]);
        let want = json!({"battery_pct": 87, "temperature_c": 24.2, "humidity": 49.8,
            "dew_point_c": 13.07, "pressure_hpa": 1013.25});
        assert_eq!(r, ("bluemaestro_tempo_disc_maxi_thpd", want));
        // Truncated Maxi THD.
        assert!(dec("", "33012a5700000000000000000000000000740974", &[]).is_none());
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
        let want = json!({"temperature_c": 25.0, "level_mm": 154.0, "read_quality_pct": 100.0,
            "button": false, "voltage_v": 2.90625, "battery_pct": 100.0, "position_x": 3,
            "position_y": 35});
        assert_eq!(r, ("mopeka_pro_check", want));
        let r = ok("Standard", "5900035b41a4c650a8cc801b", &[]);
        assert_eq!(r.1["level_mm"], 623.0);
        assert_eq!(r.1["battery_pct"], 99.0);
        assert!(dec("", "5900075d41a4c150a8cc0323", &[]).is_none());
        // mopeka-iot-ble's test adverts: Pro Plus installed, Pro-200B, Pro Plus with no reading.
        let r = ok("", "5900087043b6c3e0f509fae3", &[]);
        let want = json!({"temperature_c": 27.0, "level_mm": 341.0, "read_quality_pct": 100.0,
            "button": false, "voltage_v": 3.5, "battery_pct": 100.0, "position_x": 250,
            "position_y": 227});
        assert_eq!(r, ("mopeka_pro_plus", want));
        let r = ok("", "5900125f3178c7cce52ba83f", &[]);
        assert_eq!((r.0, &r.1["level_mm"], &r.1["temperature_c"]), ("mopeka_pro_200b", &json!(806.0), &json!(9.0)));
        let r = ok("", "59000872460030e0f509f0d8", &[]);
        assert!(r.1.get("level_mm").is_none());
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
        let want = json!({"temperature_c": 25.89, "humidity": 43.36, "battery_pct": 100,
            "voltage_v": 2.63});
        assert_eq!(r, ("oria_t201", want));
        let r = ok("T301", "55aa0105aabbccddeeff01070a0015e0630001", &[]);
        let want = json!({"temperature_c": 25.6, "humidity": 56.0, "battery_pct": 99,
            "voltage_v": 2.63});
        assert_eq!(r, ("oria_t301", want));
        assert!(dec("T201", "55aa0101a4c13874", &[]).is_none());
        // sensorpro-ble's T301 advert, unnamed.
        let r = ok("", "55aa0105a4c1381a577601070956170c610001", &[]);
        let want = json!({"voltage_v": 2.63, "temperature_c": 23.9, "humidity": 59.0, "battery_pct": 97});
        assert_eq!(r, ("oria_t301", want));
        assert!(dec("", "55aa0105aabbccddeeff01070a0015e0630001", &[]).is_none());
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
        // Type 4 (SHT3x): sensirion-ble has no test advert for it; same words as above.
        let r = ok("SHT3X", "d5060004e2e7036a1c65", &[]);
        let want = json!({"temperature_c": 27.5, "humidity": 39.5});
        assert_eq!(r, ("sensirion_sht3x", want));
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
        let want = json!({"temperature_c": 27.69, "humidity": 36.53});
        assert_eq!(r, ("sensorpush_ht", want));
        let r = ok("", "0089e456bea6b4", &[]);
        let want = json!({"temperature_c": 22.66, "humidity": 46.07, "pressure_hpa": 989.65});
        assert_eq!(r, ("sensorpush_htp", want));
        // sensorpush-ble's test adverts: HT1 and TC.x.
        let r = ok("s", "34486205", &[]);
        assert_eq!(r, ("sensorpush_ht1", json!({"temperature_c": 13.94, "humidity": 58.09})));
        let r = ok("SensorPush TC.x EEFF", "08f90d0000", &[]);
        assert_eq!(r, ("sensorpush_tc", json!({"temperature_c": 23.56})));
        assert!(dec("", "08f90d0000", &[]).is_none());
        // Beyond the humidity digit's range: not a SensorPush frame.
        assert!(dec("", "04ffffffff", &[]).is_none());
    }

    /// Adverts from the chefiq-ble, moat-ble, kegtron-ble and okokscale.py tests.
    #[test]
    fn chefiq_moat_kegtron_okok() {
        let r = ok("CQ60", "cd05015024012b0135012e012b0130012401315a", &[]);
        let want = json!({"ambient_c": 29.2, "food_c": 29.9, "tip_1_c": 30.9, "tip_2_c": 30.2,
            "tip_3_c": 29.9, "tip_4_c": 30.4});
        assert_eq!(r, ("chefiq_cq60", want));
        let r = ok("CQ60", "cd050350c91465ca079a64201e010301007ac4", &[]);
        assert_eq!(r.1, json!({"battery_pct": 100, "chip_c": 32}));
        let r = ok("CQ60", "cd050140551efa00580290019a01a401fa00", &[]);
        assert_eq!((&r.1["battery_pct"], &r.1["food_c"], &r.1["tip_3_c"]), (&json!(85), &json!(60.0), &json!(42.0)));
        let r = ok("CQ60", "cd050130c91465ca079a5a212602dc00dc00", &[]);
        let want = json!({"battery_pct": 90, "chip_c": 33, "food_c": 55.0, "ambient_c": 22.0});
        assert_eq!(r, ("chefiq_cq60", want));
        // An Inkbird whose temperature reads as the Chef iQ company id is not a probe.
        assert!(dec("", "cd05101a0003b94008", &[]).is_none_or(|r| r.0 != "chefiq_cq60"));
        let r = ok("Moat_S2", "", &[(0x1000, "df79e3a612b31153db62fc627071f50bffff")]);
        let want = json!({"temperature_c": 21.093, "humidity": 49.389, "voltage_v": 3.061,
            "battery_pct": 100.0});
        assert_eq!(r, ("moat_s2", want));
        let r = ok("", "ffff49ef138802e20153696e676c6520506f7274000000000000000000", &[]);
        let want = json!({"keg_size_l": 18.927, "keg_type": "corny (5.0 gal)",
            "volume_start_l": 5.0, "volume_dispensed_l": 0.738, "configured": true});
        assert_eq!(r, ("kegtron_kt100", want));
        let r = ok("", "ffffe6323a9802e251326e6420506f7274000000000000000000000000", &[]);
        assert_eq!((r.0, &r.1["port"], &r.1["keg_size_l"]), ("kegtron_kt200", &json!(2), &json!(58.93)));
        let r = ok("", "fff002045403000000000000000050fb19012345", &[]);
        assert_eq!(r, ("okok_scale", json!({"weight_kg": 85.2})));
        let r = ok("", "ca200b41af2f8101051b14be1770c9ed6737a1a873", &[]);
        assert_eq!(r, ("okok_scale", json!({"weight_kg": 53.1, "impedance_ohm": 600.0})));
        let r = ok("", "c02b064817700a013180f416abcdef", &[]);
        assert_eq!(r, ("okok_scale", json!({"weight_kg": 72.94, "stabilized": true})));
        // V20 with a broken check.
        assert!(dec("", "ca200b41af2f8101051b14be1770c8ed6737a1a873", &[]).is_none());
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
