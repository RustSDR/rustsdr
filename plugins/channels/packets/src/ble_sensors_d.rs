//! Scales, health wearables, energy meters and other gadgets in Bluetooth LE adverts: Oral-B
//! toothbrushes, Mi Band, Xiaomi scales, Polar H10, XOSS X2, Skale, TPMS caps, BM2/BM6 battery
//! monitors, EcoFlow power stations, the iNode energy meter, the Oras shower meter and faucet,
//! NodOn NIU, Schneider Odace, UNI-T UT363, BeeWi door sensor, SmartDry, Tilt, RAPT Pill, eufy
//! scales and the Fjäråskupan cooker hood.
//!
//! Indexes in the comments count the manufacturer data from its first byte, the company id
//! included (`M[0..2]`). Health readings are shown as the reading only; MACs, serials, switch
//! ids and user/profile numbers inside payloads are never reported.
//!
//! Parts are ported from MIT-licensed libraries, © their authors, see THIRD_PARTY.md: oralb-ble
//! and tilt-ble (github.com/Bluetooth-Devices), eufylife-ble-client (bdr99), fjaraskupan
//! (elupus) and rapt-ble (sairon).

use crate::ble_sensors::{Adv, Values};
use serde_json::Value;

type Decoder = fn(&Adv) -> Option<(&'static str, Values)>;

/// Tried before `DECODERS_C`, whose generic iBeacon reader would otherwise take BM2, BM6 and
/// Tilt. Exact company id / UUID gates first; the loose ones (two-byte prefix and length only)
/// last, each with range checks.
pub(crate) const DECODERS_D: &[Decoder] = &[
    tilt,
    rapt,
    bm2,
    bm6,
    oralb,
    eufy_scale,
    fjaraskupan,
    mi_band,
    polar_h10,
    odace,
    xiaomi_body_scale,
    xiaomi_scale,
    ecoflow,
    ut363,
    amphiro,
    oras_faucet,
    inode_em,
    nodon_niu,
    smartdry,
    br_tpms,
    xoss_x2,
    skale,
    beewi_door,
    ble_tpms,
];

const IBEACON: [u8; 4] = [0x4C, 0x00, 0x02, 0x15];

/// Manufacturer data with the company id put back in front (little-endian, as sent).
fn mfg(a: &Adv) -> Option<Vec<u8>> {
    let (cid, d) = a.mfg?;
    Some([&cid.to_le_bytes()[..], d].concat())
}
/// Manufacturer data of exactly `len` bytes starting with `prefix`.
fn mfg_is(a: &Adv, len: usize, prefix: &[u8]) -> Option<Vec<u8>> {
    mfg(a).filter(|m| m.len() == len && m.starts_with(prefix))
}
fn svc<'a>(a: &Adv<'a>, uuid: u16) -> Option<&'a [u8]> {
    a.service.iter().find(|s| s.0 == uuid).map(|s| s.1)
}
fn le(m: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([m[i], m[i + 1]])
}
fn be(m: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([m[i], m[i + 1]])
}
fn le32(m: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([m[i], m[i + 1], m[i + 2], m[i + 3]])
}
fn f32le(m: &[u8], i: usize) -> f64 {
    f32::from_bits(le32(m, i)) as f64
}
fn r(x: f64, decimals: i32) -> f64 {
    let p = 10f64.powi(decimals);
    (x * p).round() / p
}
fn put(m: &mut Values, k: &str, v: impl Into<Value>) {
    m.insert(k.into(), v.into());
}
fn one(k: &str, v: impl Into<Value>) -> Values {
    let mut m = Values::new();
    put(&mut m, k, v);
    m
}

// --- iBeacon-shaped ---

/// Tilt hydrometer: iBeacon UUID A495BBx0-C5B1-4B44-B512-1370F02D74DE, x = colour. Major M[20]
/// is the temperature in °F, minor M[22] the specific gravity ×1000, M[24] the tx power. The
/// Tilt Pro sends ten times the resolution (°F ×10, gravity ×10000); as tilt-ble does, a
/// minor of 5000 or more marks it.
fn tilt(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 25, &[0x4C, 0x00, 0x02, 0x15, 0xA4, 0x95, 0xBB])?;
    const TAIL: [u8; 12] = [
        0xC5, 0xB1, 0x4B, 0x44, 0xB5, 0x12, 0x13, 0x70, 0xF0, 0x2D, 0x74, 0xDE,
    ];
    if m[8..20] != TAIL {
        return None;
    }
    const COLOURS: [&str; 8] = [
        "red", "green", "black", "purple", "orange", "blue", "yellow", "pink",
    ];
    let colour = (m[7] & 0x0F == 0)
        .then(|| COLOURS.get(((m[7] >> 4) as usize).checked_sub(1)?))
        .flatten()?;
    let pro = be(&m, 22) as i16 >= 5000;
    let (ts, gs) = if pro { (10.0, 10000.0) } else { (1.0, 1000.0) };
    let mut v = Values::new();
    put(&mut v, "color", *colour);
    let f = be(&m, 20) as i16 as f64 / ts;
    put(&mut v, "temperature_c", r((f - 32.0) * 5.0 / 9.0, 2));
    put(&mut v, "gravity", be(&m, 22) as f64 / gs);
    if m[24] & 0x80 != 0 {
        put(&mut v, "tx_power_dbm", m[24] as i8);
    }
    Some((if pro { "tilt_pro_hydrometer" } else { "tilt_hydrometer" }, v))
}

/// RAPT Pill hydrometer (as rapt-ble, MIT, reads it): manufacturer data "RAPT", 25 bytes, M[4]
/// version. Version 1 carries the Pill's MAC in M[5..11] (skipped); version 2 a gravity
/// velocity (points per day, f32 BE at M[7], valid when M[6] is set). Then temperature M[11]
/// (BE, K ×128), gravity M[13] (f32 BE, ×1000), battery M[23] (BE /256).
fn rapt(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 25, b"RAPT").filter(|m| matches!(m[4], 1 | 2))?;
    let f32be = |i: usize| f32::from_be_bytes([m[i], m[i + 1], m[i + 2], m[i + 3]]) as f64;
    let mut v = Values::new();
    put(&mut v, "temperature_c", r(be(&m, 11) as f64 / 128.0 - 273.15, 2));
    put(&mut v, "gravity", r(f32be(13) / 1000.0, 4));
    put(&mut v, "battery_pct", (be(&m, 23) as i16 as f64 / 256.0).round());
    if m[4] == 2 && m[6] != 0 {
        put(&mut v, "gravity_velocity", f32be(7));
    }
    Some(("rapt_pill", v))
}

/// BM2 car battery monitor: iBeacon UUID 655F83CA-AE16-A10A-702E-31F30D58DD82, battery M[24].
fn bm2(a: &Adv) -> Option<(&'static str, Values)> {
    const UUID: [u8; 16] = [
        0x65, 0x5F, 0x83, 0xCA, 0xAE, 0x16, 0xA1, 0x0A, 0x70, 0x2E, 0x31, 0xF3, 0x0D, 0x58, 0xDD,
        0x82,
    ];
    let m = mfg_is(a, 25, &IBEACON).filter(|m| m[4..20] == UUID && m[24] <= 100)?;
    Some(("bm2_battery_monitor", one("battery_pct", m[24])))
}

/// BM6 car battery monitor: iBeacon UUID 3BA29CD9-A42C-8948-56BA-DAF2606EF777, battery M[21].
fn bm6(a: &Adv) -> Option<(&'static str, Values)> {
    const UUID: [u8; 16] = [
        0x3B, 0xA2, 0x9C, 0xD9, 0xA4, 0x2C, 0x89, 0x48, 0x56, 0xBA, 0xDA, 0xF2, 0x60, 0x6E, 0xF7,
        0x77,
    ];
    let m = mfg_is(a, 25, &IBEACON).filter(|m| m[4..20] == UUID && m[21] <= 100)?;
    Some(("bm6_battery_monitor", one("battery_pct", m[21])))
}

// --- Health and personal care ---

/// Oral-B toothbrush (ported from oralb-ble, MIT), company 0x00DC, 11 or 13 bytes: model M[3],
/// state M[5], pressure and button flags M[6], brushing time M[7] min + M[8] s, mode M[9]
/// (iO and Smart Series number them differently), sector M[10]; the long form adds the sector
/// timer M[11] and the number of sectors M[12].
fn oralb(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| matches!(m.len(), 11 | 13) && m[..2] == [0xDC, 0x00])?;
    let model = match m[3] {
        0..=2 => "oralb_triumph_d36",
        32..=34 => "oralb_genius_d701",
        39..=41 => "oralb_smart_d700",
        48..=50 | 54 => "oralb_io_series",
        52 => "oralb_io_series_4",
        53 => "oralb_io_series_5",
        64..=70 => "oralb_smart_d21",
        80..=87 => "oralb_pro_d601",
        112..=114 | 117..=119 => "oralb_genius_x_d706",
        _ => "oralb_toothbrush",
    };
    let io = model.starts_with("oralb_io");
    let mut v = Values::new();
    let state = match m[5] {
        1 => "initialising",
        2 => "idle",
        3 => "running",
        4 => "charging",
        5 => "setup",
        6 => "flight menu",
        8 => "selection menu",
        9 => "off",
        10 => "post brushing statistics",
        113 => "final test",
        114 => "pcb test",
        115 => "sleeping",
        116 => "transport",
        _ => "unknown",
    };
    put(&mut v, "state", state);
    put(&mut v, "brushing", m[5] == 3);
    // Pressure byte: bit 3 power button, bit 2 button, bit 7 high pressure.
    let p = m[6];
    let pressure = if p & 8 != 0 {
        "power button pressed"
    } else if p & 4 != 0 {
        "button pressed"
    } else if p & 0x80 != 0 {
        "high"
    } else {
        "normal"
    };
    put(&mut v, "pressure", pressure);
    put(&mut v, "duration_s", m[7] as u32 * 60 + m[8] as u32);
    const SMART: [&str; 8] = [
        "off",
        "daily clean",
        "sensitive",
        "massage",
        "whitening",
        "deep clean",
        "tongue cleaning",
        "turbo",
    ];
    const IO: [&str; 12] = [
        "daily clean",
        "sensitive",
        "gum care",
        "whiten",
        "intense",
        "super sensitive",
        "tongue cleaning",
        "",
        "settings",
        "off",
        "",
        "smart adapt",
    ];
    let modes: &[&str] = if io { &IO } else { &SMART };
    if let Some(mode) = modes.get(m[9] as usize).filter(|x| !x.is_empty()) {
        put(&mut v, "mode", *mode);
    }
    // Sector 7 means the last one, i.e. the number of sectors (4 if not sent).
    let sector = match (m[10] & 7, m.get(12).map_or(0, |n| n & 7)) {
        (7, 0) => 4,
        (7, n) => n,
        (q, _) => q,
    };
    if m[5] == 3 && sector != 0 {
        put(&mut v, "sector", sector);
    }
    if m.len() == 13 {
        put(&mut v, "sector_timer_s", m[11]);
        put(&mut v, "sectors", m[12]);
    }
    Some((model, v))
}

/// eufy smart scales by name (ported from eufylife-ble-client, MIT); `d` is the manufacturer
/// data after the company id. T9130/T9150: weight d[12..14] (LE /100), d[10] 1 measuring, 5
/// final. T9146/T9147: 11-byte frame at d[4] (CF, XOR check last), weight at +3, +9 = 0 final,
/// 2 over the limit. T9148/T9149: frame at d[6] (CF), weight at +3, heart rate at +1 when +2
/// bits 6–7 are set, +9 = 0 final.
fn eufy_scale(a: &Adv) -> Option<(&'static str, Values)> {
    let (_, d) = a.mfg?;
    let model = a.name?.strip_prefix("eufy T91")?;
    let mut v = Values::new();
    let weight = match model {
        "30" | "50" if d.len() >= 18 && matches!(d[10], 1 | 5) => {
            put(&mut v, "stabilized", d[10] == 5);
            le(d, 12)
        }
        "46" | "47" if d.len() == 18 && d[4] == 0xCF => {
            let f = &d[4..15];
            if f[..10].iter().fold(0, |x, b| x ^ b) != f[10] {
                return None;
            }
            put(&mut v, "stabilized", f[9] == 0);
            put(&mut v, "overload", f[9] == 2);
            le(f, 3)
        }
        "48" | "49" if d.len() == 19 && d[6] == 0xCF => {
            let f = &d[6..];
            put(&mut v, "stabilized", f[9] == 0);
            if f[2] >> 6 == 3 && f[1] != 0 {
                put(&mut v, "heart_rate_bpm", f[1]);
            }
            le(f, 3)
        }
        _ => return None,
    };
    put(&mut v, "weight_kg", weight as f64 / 100.0);
    Some(("eufy_scale", v))
}

/// Fjäråskupan cooker hood (as fjaraskupan, MIT, reads it): manufacturer data "HOODFJAR" then
/// fan speed M[8], after-cooking fan speed M[9], M[10] bits light / after-cooking / periodic
/// venting, M[11] bits grease filter full / carbon filter full / carbon filter fitted, dim level
/// M[13] (0–100), periodic venting minutes M[14].
fn fjaraskupan(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 15 && m.starts_with(b"HOODFJAR"))?;
    let mut v = Values::new();
    put(&mut v, "fan_speed", m[8]);
    put(&mut v, "after_cooking_fan_speed", m[9]);
    put(&mut v, "light", m[10] & 1 != 0);
    put(&mut v, "after_cooking", m[10] & 2 != 0);
    put(&mut v, "periodic_venting", m[10] & 4 != 0);
    put(&mut v, "grease_filter_full", m[11] & 1 != 0);
    put(&mut v, "carbon_filter_full", m[11] & 2 != 0);
    put(&mut v, "carbon_filter", m[11] & 4 != 0);
    if m[13] <= 100 {
        put(&mut v, "dim_pct", m[13]);
    }
    if m[14] < 60 {
        put(&mut v, "periodic_venting_min", m[14]);
    }
    Some(("fjaraskupan_hood", v))
}

/// Xiaomi Mi Band / Amazfit, company 0x0157, 26 bytes (the wearer's MAC sits at M[20..26] and is
/// skipped): heart rate M[5] when M[2] = 02 and the reading is set; steps in service data 0xFEE0.
fn mi_band(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 26, &[0x57, 0x01])?;
    let mut v = Values::new();
    if m[2] == 0x02 && m[5] < 0xF0 {
        put(&mut v, "heart_rate_bpm", m[5]);
    }
    if let Some(s) = svc(a, 0xFEE0).filter(|s| s.len() == 4) {
        put(&mut v, "steps", le32(s, 0));
    }
    Some(("xiaomi_mi_band", v))
}

/// Polar H10 heart-rate strap, company 0x006B, 6 bytes: heart rate M[5].
fn polar_h10(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 6, &[0x6B, 0x00])?;
    Some(("polar_h10", one("heart_rate_bpm", m[5])))
}

/// Mi Body Composition Scale (XMTZC02HM/05HM), service 0x181B, 13 bytes: S[0] low nibble 2/6
/// (kg) or 3/7 (lb), bit 2 = object; S[1] high nibble 2 or A, low nibble 6 = impedance S[9] valid;
/// weight S[11] (LE, /200 kg or /100 lb).
fn xiaomi_body_scale(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0x181B).filter(|s| s.len() == 13 && [0x2, 0xA].contains(&(s[1] >> 4)))?;
    let (key, div) = match s[0] & 0x0B {
        0x02 => ("weight_kg", 200.0),
        0x03 => ("weight_lb", 100.0),
        _ => return None,
    };
    let mut v = scale_values(s[0] & 0x04 != 0, key, le(s, 11) as f64 / div);
    if s[1] & 0x0F == 6 {
        put(&mut v, "impedance_ohm", le(s, 9));
    }
    Some(("xiaomi_body_scale", v))
}

/// Mi Smart Scale (XMTZC01HM/04HM), service 0x181D, 10 bytes: S[0] = x2 (kg) or x3 (lb) with
/// high nibble 2/6/A/E, bit 6 = object; weight S[1] (LE, /200 kg or /100 lb).
fn xiaomi_scale(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0x181D).filter(|s| s.len() == 10 && s[0] & 0x30 == 0x20)?;
    let (key, div) = match s[0] & 0x0F {
        0x02 => ("weight_kg", 200.0),
        0x03 => ("weight_lb", 100.0),
        _ => return None,
    };
    let v = scale_values(s[0] & 0x40 != 0, key, le(s, 1) as f64 / div);
    Some(("xiaomi_scale", v))
}

fn scale_values(object: bool, key: &str, weight: f64) -> Values {
    let mut v = one("weighing_mode", if object { "object" } else { "person" });
    put(&mut v, key, r(weight, 3));
    v
}

/// XOSS X2 heart-rate sensor, M[0..2] = 04 FF, 6 bytes: battery M[3], heart rate M[5].
fn xoss_x2(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 6, &[0x04, 0xFF]).filter(|m| m[3] & 0x7F <= 100)?;
    let mut v = one("heart_rate_bpm", m[5]);
    put(&mut v, "battery_pct", m[3] & 0x7F);
    Some(("xoss_x2", v))
}

/// Atomax Skale I/II coffee scale, M[0..2] = EF 81, 6 bytes: weight M[2] (s16 LE, /10 g).
fn skale(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 6, &[0xEF, 0x81])?;
    Some((
        "atomax_skale",
        one("weight_g", le(&m, 2) as i16 as f64 / 10.0),
    ))
}

// --- Energy and water ---

/// EcoFlow power station, M[0..2] = B5 B5, 26 bytes: model code in the first three serial
/// characters M[3..6] (the rest of the serial is not shown), battery M[19].
fn ecoflow(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 26, &[0xB5, 0xB5])?;
    let model = match &m[3..6] {
        b"R60" => "RIVER 2",
        b"R61" => "RIVER 2 Max",
        b"R62" => "RIVER 2 Pro",
        b"R65" => "RIVER 3",
        b"R33" => "DELTA 2",
        _ => return None,
    };
    let mut v = one("model", model);
    put(&mut v, "battery_pct", m[19] & 0x7F);
    Some(("ecoflow_power_station", v))
}

/// iNode Energy Meter, M[0] = 90/92/94/96, M[1] = 82, 13 bytes: pulses per minute M[2],
/// pulse total M[4], pulses per unit in the low 14 bits of M[8] (all LE); bit 4 of M[9] picks
/// m³ over kWh; battery level in the high nibble of M[10]; low-battery flag M[0] bit 2.
fn inode_em(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 13 && m[1] == 0x82 && m[0] & 0xF9 == 0x90)?;
    let per_unit = (le(&m, 8) & 0x3FFF) as f64;
    if per_unit == 0.0 {
        return None;
    }
    let gas = m[9] & 0x10 != 0;
    let mut v = Values::new();
    let (rate, total) = if gas {
        ("flow_m3_h", "volume_m3")
    } else {
        ("power_kw", "energy_kwh")
    };
    put(&mut v, rate, r(le(&m, 2) as f64 * 60.0 / per_unit, 4));
    put(&mut v, total, r(le(&m, 4) as f64 / per_unit, 4));
    match m[10] >> 4 {
        0x1 | 0xC..=0xF => put(&mut v, "battery_pct", 100),
        n @ 2..=0xB => put(&mut v, "battery_pct", (n - 1) * 10),
        _ => {}
    }
    put(&mut v, "battery_low", m[0] & 0x04 != 0);
    Some(("inode_energy_meter", v))
}

/// Oras Hydractiva Digital (Amphiro) shower meter, M[0..2] = EE FA, 21 bytes: session M[2]
/// (u24), seconds M[5], litres M[10] (u24, /2560), °C M[13], kWh M[14] (/100); all BE.
fn amphiro(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 21, &[0xEE, 0xFA])?;
    let u24 = |i: usize| u32::from_be_bytes([0, m[i], m[i + 1], m[i + 2]]);
    let mut v = one("session", u24(2));
    put(&mut v, "duration_s", be(&m, 5));
    put(&mut v, "volume_l", r(u24(10) as f64 / 2560.0, 3));
    put(&mut v, "temperature_c", m[13]);
    put(&mut v, "energy_kwh", be(&m, 14) as f64 / 100.0);
    Some(("oras_hydractiva", v))
}

/// Oras smart faucet: company 0x0131, 20 bytes, battery
/// M[3], an ASCII serial M[5..15] (checked as printable, never shown) and zero/space padding.
fn oras_faucet(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 20, &[0x31, 0x01])?;
    let pad = m[2] == 0 && m[4] == 0 && m[15] == 0 && m[16..].iter().all(|&b| b == b' ');
    if !pad || !m[5..15].iter().all(u8::is_ascii_graphic) || m[3] & 0x7F > 100 {
        return None;
    }
    Some(("oras_faucet", one("battery_pct", m[3] & 0x7F)))
}

// --- Switches, buttons and other sensors ---

/// Schneider Electric Odace switch, M[0..4] = B6 02 8E 44, 12+ bytes: action M[11]. The switch
/// id M[7..10] is not shown.
fn odace(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 12 && m.starts_with(&[0xB6, 0x02, 0x8E, 0x44]))?;
    const ACTIONS: [&str; 11] = [
        "off",
        "on",
        "toggle",
        "dim_up",
        "dim_down",
        "up",
        "down",
        "stop",
        "scene_user",
        "scene_in",
        "scene_out",
    ];
    let action = ACTIONS.get(m[11] as usize)?;
    Some(("schneider_odace", one("action", *action)))
}

/// NodOn NIU button: 16 bytes of service data under UUID 0x0000: colour S[10..12], battery
/// S[12], button event S[15]. The leading bytes (address) are not shown.
fn nodon_niu(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0x0000).filter(|s| s.len() == 16 && s[10] == 0)?;
    const COLOURS: [&str; 6] = [
        "White",
        "TechBlue",
        "CozyGrey",
        "Wazabi",
        "Lagoon",
        "Softberry",
    ];
    let colour = COLOURS.get((s[11] as usize).checked_sub(2)?)?;
    let button: u8 = match s[15] {
        1 => 1,
        2 => 2,
        3 => 9,
        4 => 10,
        5 => 3,
        6 => 4,
        7 => 5,
        _ => return None,
    };
    let mut v = one("button", button);
    put(&mut v, "color", *colour);
    put(&mut v, "battery_pct", s[12] & 0x7F);
    Some(("nodon_niu", v))
}

/// UNI-T UT363 BT anemometer, M[0..2] = AA BB, 19 bytes, "M/S" at M[11]: wind speed as ASCII
/// text M[5..11].
fn ut363(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 19, &[0xAA, 0xBB]).filter(|m| &m[11..14] == b"M/S")?;
    let speed: f64 = std::str::from_utf8(&m[5..11]).ok()?.trim().parse().ok()?;
    Some(("unit_ut363", one("speed_m_s", speed)))
}

/// SmartDry laundry sensor, M[0..2] = AE 01, 14 bytes: temperature M[2] and humidity M[6]
/// (f32 LE), shake M[10], voltage M[12] (+2847 mV), awake M[13] bit 0.
fn smartdry(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg_is(a, 14, &[0xAE, 0x01])?;
    let (t, h) = (f32le(&m, 2), f32le(&m, 6));
    if !(-40.0..=100.0).contains(&t) || !(0.0..=100.0).contains(&h) {
        return None;
    }
    let mut v = one("temperature_c", r(t, 2));
    put(&mut v, "humidity", r(h, 2));
    put(&mut v, "shake", le(&m, 10));
    put(&mut v, "voltage_v", (m[12] as f64 + 2847.0) / 1000.0);
    put(&mut v, "awake", m[13] & 0x01 != 0);
    Some(("smartdry", v))
}

/// "BR" tyre pressure sensor, 7 bytes: voltage M[1] (/10), °C M[2], absolute pressure M[3]
/// (BE, /10 psi) shown as gauge bar.
fn br_tpms(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 7 && a.name.is_some_and(|n| n.starts_with("BR")))?;
    let mut v = one("temperature_c", m[2] as i8);
    put(
        &mut v,
        "pressure_bar",
        r((be(&m, 3) as f64 / 10.0 - 14.5) / 14.5, 3),
    );
    put(&mut v, "voltage_v", m[1] as i8 as f64 / 10.0);
    Some(("br_tpms", v))
}

/// Otio/BeeWi door and window sensor, 7 bytes with M[2..4] = 08 0C: open M[4] bit 0, battery
/// M[6].
fn beewi_door(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 7 && m[2..4] == [0x08, 0x0C] && m[4] <= 1)?;
    if m[6] > 100 {
        return None;
    }
    let mut v = one("open", m[4] == 1);
    put(&mut v, "battery_pct", m[6]);
    Some(("beewi_door", v))
}

/// Tyre pressure caps sold under many names, 18 bytes, M[0] = 00 and M[1] < 0x10: the cap's MAC
/// M[2..8] (skipped; its first byte's low nibble is the wheel number − 1), pressure M[8] (u32
/// LE, Pa), temperature M[12] (i32 LE, /100 °C), battery M[16], alarm M[17] bit 0. Loose gate:
/// tried last and range checked.
fn ble_tpms(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 18 && m[0] == 0 && m[1] < 0x10)?;
    let (pa, t) = (le32(&m, 8), le32(&m, 12) as i32);
    if pa > 2_000_000 || !(-6000..=15000).contains(&t) || m[16] > 100 {
        return None;
    }
    let mut v = one("wheel", (m[2] & 0x0F) + 1);
    put(&mut v, "pressure_bar", pa as f64 / 100_000.0);
    put(&mut v, "temperature_c", t as f64 / 100.0);
    put(&mut v, "battery_pct", m[16]);
    put(&mut v, "alarm", m[17] & 0x01 != 0);
    Some(("ble_tpms", v))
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

    /// Name, full manufacturer data hex (company id first) and service data (UUID, hex).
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
    fn oralb() {
        let r = ok("Oral-B", "dc0004710502360000000f0004", &[]);
        let want = json!({"state": "idle", "brushing": false, "mode": "off",
            "pressure": "button pressed", "duration_s": 0, "sector_timer_s": 0, "sectors": 4});
        assert_eq!(r, ("oralb_genius_x_d706", want));
        let r = ok("Oral-B", "dc000471050332010301030a04", &[]);
        let want = json!({"state": "running", "brushing": true, "mode": "daily clean",
            "sector": 3, "pressure": "normal", "duration_s": 63, "sector_timer_s": 10, "sectors": 4});
        assert_eq!(r, ("oralb_genius_x_d706", want));
        // oralb-ble's test adverts: Triumph D36 running in sector 1, iO Series idle.
        let r = ok("", "dc000201080300000001010004", &[]);
        assert_eq!((r.0, &r.1["sector"], &r.1["mode"]), ("oralb_triumph_d36", &json!(1), &json!("daily clean")));
        let r = ok("", "dc0006326b0272000001010004", &[]);
        let want = json!({"state": "idle", "brushing": false, "mode": "sensitive",
            "pressure": "normal", "duration_s": 0, "sector_timer_s": 0, "sectors": 4});
        assert_eq!(r, ("oralb_io_series", want));
        assert!(dec("", "dc000632", &[]).is_none());
    }

    #[test]
    fn mi_band_hides_the_mac() {
        let m = "57010202017dffffffffffffffffffffffffff02aabbccddeeff";
        assert_eq!(
            ok("", m, &[]),
            ("xiaomi_mi_band", json!({"heart_rate_bpm": 125}))
        );
        let r = ok("", m, &[(0xFEE0, "8d230000")]);
        assert_eq!(
            r,
            (
                "xiaomi_mi_band",
                json!({"heart_rate_bpm": 125, "steps": 9101})
            )
        );
    }

    #[test]
    fn xiaomi_body_scale() {
        let r = ok("", "", &[(0x181B, "0226e607020e10293af7019a38")]);
        let want = json!({"weighing_mode": "person", "weight_kg": 72.45, "impedance_ohm": 503});
        assert_eq!(r, ("xiaomi_body_scale", want));
        // Same frame in pounds (/100), no impedance.
        let r = ok("", "", &[(0x181B, "0322e607020e10293af7019a38")]);
        let want = json!({"weighing_mode": "person", "weight_lb": 144.9});
        assert_eq!(r, ("xiaomi_body_scale", want));
    }

    #[test]
    fn eufy_and_fjaraskupan() {
        // eufylife-ble-client has no advert tests; these follow its layouts.
        let r = ok("eufy T9148", "ffff000000000000cf48c05a1c0000000000ffffff", &[]);
        let want = json!({"stabilized": true, "heart_rate_bpm": 72, "weight_kg": 72.58});
        assert_eq!(r, ("eufy_scale", want));
        // T9146 with a bad XOR check.
        assert!(dec("eufy T9146", "ffff00000000cf00005a1c0000000000ff000000", &[]).is_none());
        let r = ok("eufy T9146", "ffff00000000cf00005a1c000000000089000000", &[]);
        let want = json!({"stabilized": true, "overload": false, "weight_kg": 72.58});
        assert_eq!(r, ("eufy_scale", want));
        // fjaraskupan's test advert.
        let r = ok("", "484f4f44464a415201020707003004", &[]);
        let want = json!({"fan_speed": 1, "after_cooking_fan_speed": 2, "light": true,
            "after_cooking": true, "periodic_venting": true, "grease_filter_full": true,
            "carbon_filter_full": true, "carbon_filter": true, "dim_pct": 48,
            "periodic_venting_min": 4});
        assert_eq!(r, ("fjaraskupan_hood", want));
    }

    #[test]
    fn xiaomi_scale() {
        let r = ok("", "", &[(0x181D, "223e30e607020e10293a")]);
        let want = json!({"weighing_mode": "person", "weight_kg": 61.75});
        assert_eq!(r, ("xiaomi_scale", want));
        assert!(dec("", "", &[(0x181D, "123e30e607020e10293a")]).is_none());
    }

    #[test]
    fn ble_tpms_hides_the_mac() {
        let r = ok("", "000180eacaddeefff46503007c0c00003300", &[]);
        let want = json!({"wheel": 1, "pressure_bar": 2.22708, "temperature_c": 31.96,
            "battery_pct": 51, "alarm": false});
        assert_eq!(r, ("ble_tpms", want));
        let r = ok("", "000182eacaddeeff11fc0300aa0600005300", &[]);
        let want = json!({"wheel": 3, "pressure_bar": 2.61137, "temperature_c": 17.06,
            "battery_pct": 83, "alarm": false});
        assert_eq!(r, ("ble_tpms", want));
        // Out-of-range pressure is not a tyre.
        assert!(dec("", "000180eacaddeefff4650380ffff00003300", &[]).is_none());
    }

    #[test]
    fn bm2_bm6() {
        let r = ok(
            "Battery Monitor",
            "4c000215655f83caae16a10a702e31f30d58dd82f644000064",
            &[],
        );
        assert_eq!(r, ("bm2_battery_monitor", json!({"battery_pct": 100})));
        let r = ok(
            "Battery Monitor",
            "4c0002153ba29cd9a42c894856badaf2606ef777114d0000cd",
            &[],
        );
        assert_eq!(r, ("bm6_battery_monitor", json!({"battery_pct": 77})));
    }

    #[test]
    fn ecoflow() {
        let r = ok(
            "",
            "b5b513523631314142433158595A313233343558000100003e08",
            &[],
        );
        assert_eq!(
            r,
            (
                "ecoflow_power_station",
                json!({"model": "RIVER 2 Max", "battery_pct": 88})
            )
        );
        let r = ok(
            "",
            "b5b513523333314142433158595A31323334354b000100003e08",
            &[],
        );
        assert_eq!(r.1, json!({"model": "DELTA 2", "battery_pct": 75}));
    }

    #[test]
    fn nodon_niu() {
        let r = ok("", "", &[(0x0000, "02599c37d90287a521520006635ab801")]);
        let want = json!({"button": 1, "color": "Lagoon", "battery_pct": 99});
        assert_eq!(r, ("nodon_niu", want));
        let r = ok("", "", &[(0x0000, "02599c37d90287a52152000663ee4b02")]);
        assert_eq!(r.1["button"], 2);
    }

    #[test]
    fn amphiro() {
        let r = ok(
            "Digital Hand Shower",
            "eefa0000240015000015001a0029000c194f000000",
            &[],
        );
        let want = json!({"session": 36, "duration_s": 21, "volume_l": 2.6,
            "temperature_c": 41, "energy_kwh": 0.12});
        assert_eq!(r, ("oras_hydractiva", want));
    }

    #[test]
    fn oras_faucet_hides_the_serial() {
        let r = ok(
            "Smart Faucet",
            "3101006400323131313030373933350020202020",
            &[],
        );
        assert_eq!(r, ("oras_faucet", json!({"battery_pct": 100})));
        let r = ok(
            "Smart Faucet",
            "31010048004142434445464748494a0020202020",
            &[],
        );
        assert_eq!(r, ("oras_faucet", json!({"battery_pct": 72})));
    }

    #[test]
    fn polar_h10() {
        let r = ok("Polar H10 75087320", "6b003b164446", &[]);
        assert_eq!(r, ("polar_h10", json!({"heart_rate_bpm": 70})));
        let r = ok("Polar H10 75087320", "6b002f166b68", &[]);
        assert_eq!(r.1, json!({"heart_rate_bpm": 104}));
    }

    #[test]
    fn odace_hides_the_switch_id() {
        for m in [
            "b6028e4401010042590001020000040000000000923995c4cc19",
            "b6028e4401010042590001020000040000000000232c37285846",
        ] {
            assert_eq!(
                ok("", m, &[]),
                ("schneider_odace", json!({"action": "toggle"}))
            );
        }
    }

    #[test]
    fn ut363() {
        let r = ok("UT363 BT", "aabb1005372020362e35384d2f533430800475", &[]);
        assert_eq!(r, ("unit_ut363", json!({"speed_m_s": 6.58})));
        let r = ok("UT363 BT", "aabb1005372020342e33304d2f533430800476", &[]);
        assert_eq!(r.1, json!({"speed_m_s": 4.3}));
    }

    #[test]
    fn skale() {
        let r = ok("Skale I/II", "ef81d70400ff", &[]);
        assert_eq!(r, ("atomax_skale", json!({"weight_g": 123.9})));
        assert_eq!(ok("Skale I/II", "ef81280100ff", &[]).1["weight_g"], 29.6);
    }

    #[test]
    fn br_tpms() {
        for m in ["401e1001a79692", "401e0f01a70ffa"] {
            let r = ok("BR_1234", m, &[]);
            assert_eq!(r.0, "br_tpms");
            assert_eq!(r.1["pressure_bar"], 1.917);
            assert_eq!(r.1["voltage_v"], 3.0);
        }
        assert_eq!(ok("BR_1234", "401e1001a79692", &[]).1["temperature_c"], 16);
        assert!(dec("XY_1234", "401e1001a79692", &[]).is_none());
    }

    #[test]
    fn inode_em() {
        let r = ok("electricity", "90826300f0cf0000c409820080", &[]);
        let want = json!({"power_kw": 2.376, "energy_kwh": 21.2928, "battery_pct": 70,
            "battery_low": false});
        assert_eq!(r, ("inode_energy_meter", want));
        let r = ok("electricity", "94826300f0cf0000c409260080", &[]);
        assert_eq!(r.1["battery_pct"], 10);
        assert_eq!(r.1["battery_low"], true);
    }

    #[test]
    fn beewi_door() {
        let r = ok("BSDOO", "0d00080c000664", &[]);
        assert_eq!(
            r,
            ("beewi_door", json!({"open": false, "battery_pct": 100}))
        );
        assert_eq!(ok("BSDOO", "0d00080c010664", &[]).1["open"], true);
    }

    #[test]
    fn smartdry() {
        let r = ok("Laundry Sensor", "ae0156d708420000c84252006907", &[]);
        let want = json!({"temperature_c": 34.21, "humidity": 100.0, "shake": 82,
            "voltage_v": 2.952, "awake": true});
        assert_eq!(r, ("smartdry", want));
        let r = ok("Laundry Sensor", "ae019bc8af4108d7c34208016807", &[]);
        assert_eq!(r.1["temperature_c"], 21.97);
        assert_eq!(r.1["humidity"], 97.92);
        assert_eq!(r.1["shake"], 264);
    }

    #[test]
    fn tilt() {
        let r = ok(
            "Tilt",
            "4c000215a495bb10c5b14b44b5121370f02d74de004403f8c5",
            &[],
        );
        let want = json!({"color": "red", "temperature_c": 20.0, "gravity": 1.016,
            "tx_power_dbm": -59});
        assert_eq!(r, ("tilt_hydrometer", want));
        // tilt-ble's Tilt Pro advert: 52.6 °F, gravity 1.0501.
        let r = ok("", "4c000215a495bb30c5b14b44b5121370f02d74de020e2905c5", &[]);
        let want = json!({"color": "black", "temperature_c": 11.44, "gravity": 1.0501,
            "tx_power_dbm": -59});
        assert_eq!(r, ("tilt_pro_hydrometer", want));
    }

    #[test]
    fn rapt() {
        // rapt-ble's test adverts, v1 (MAC skipped) and v2.
        let r = ok("", "524150540178e36d3cb994948b447cb9f63445026226772aac", &[]);
        let want = json!({"temperature_c": 23.94, "gravity": 1.0109, "battery_pct": 43.0});
        assert_eq!(r, ("rapt_pill", want));
        let r = ok("", "52415054020001c16d2614926b447f52c931c9022d29973f46", &[]);
        assert_eq!((&r.1["temperature_c"], &r.1["gravity"], &r.1["battery_pct"]), (&json!(19.69), &json!(1.0213), &json!(63.0)));
        assert!((r.1["gravity_velocity"].as_f64().unwrap() + 14.8218).abs() < 1e-3);
        assert!(dec("", "5241505464506c6c4731", &[]).is_none());
    }

    #[test]
    fn xoss_x2() {
        let r = ok("X2", "04ff0161063f", &[]);
        assert_eq!(
            r,
            ("xoss_x2", json!({"heart_rate_bpm": 63, "battery_pct": 97}))
        );
    }

    #[test]
    fn unknown_and_short_payloads() {
        // Right prefix, wrong length.
        for m in [
            "dc0004710502",
            "57010202017d",
            "6b003b1644",
            "b5b513523631",
            "eefa00002400",
            "aabb1005372020362e35384d2f53",
            "ef81d704",
            "04ff0161",
            "0d00080c0006",
            "ae0156d70842",
            "000180eacadd",
            "b6028e440101",
        ] {
            assert!(dec("", m, &[]).is_none(), "{m}");
        }
        // Unknown EcoFlow model code, unknown Odace action, unknown NodOn colour.
        assert!(
            dec(
                "",
                "b5b513583631314142433158595A313233343558000100003e08",
                &[]
            )
            .is_none()
        );
        assert!(dec("", "b6028e4401010042590001ff", &[]).is_none());
        assert!(dec("", "", &[(0x0000, "02599c37d90287a521520009635ab801")]).is_none());
        assert!(dec("", "", &[(0x181B, "0226e607")]).is_none());
        // Tilt with a different UUID tail falls through to the generic iBeacon reader.
        let r = dec(
            "",
            "4c000215a495bb10c5b14b44b5121370f02d74df004403f8c5",
            &[],
        );
        assert_ne!(r.map(|r| r.0), Some("tilt_hydrometer"));
    }
}
