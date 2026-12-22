//! More sensor models in Bluetooth LE adverts: Govee thermometers, BBQ probes and air monitors,
//! Inkbird thermometers and iBBQ probes, SwitchBot meters and switches, and Victron Energy's
//! encrypted instant readout (the header only, or the readings with the key the owner entered).
//!
//! Indexes in the comments count the manufacturer data from its first byte, the company id
//! included (`M[0..2]`), because several makers put readings where the company id belongs.
//! MACs carried in payloads are skipped, never reported.

use crate::ble_sensors::{Adv, Values};
use serde_json::Value;

type Decoder = fn(&Adv) -> Option<(&'static str, Values)>;

/// Tried after the list in `ble_sensors`; the first `Some` wins.
pub(crate) const DECODERS_B: &[Decoder] = &[
    govee_h5055,
    govee_h5075,
    govee_h5074,
    govee_h5179_old,
    govee_h510x,
    govee_h5106,
    govee_h5140,
    inkbird_ibs_p02b,
    inkbird_ibs_th,
    inkbird_ibbq,
    switchbot,
    victron,
];

/// Manufacturer data with the company id put back in front (little-endian, as sent).
fn mfg(a: &Adv) -> Option<Vec<u8>> {
    let (cid, d) = a.mfg?;
    Some([&cid.to_le_bytes()[..], d].concat())
}
fn svc<'a>(a: &Adv<'a>, uuid: u16) -> Option<&'a [u8]> {
    a.service.iter().find(|s| s.0 == uuid).map(|s| s.1)
}
fn named(a: &Adv, prefix: &str) -> bool {
    a.name.is_some_and(|n| n.starts_with(prefix))
}
fn le16(m: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([m[i], m[i + 1]])
}
fn be(m: &[u8]) -> u32 {
    m.iter().fold(0, |a, &x| a << 8 | x as u32)
}
fn put(m: &mut Values, k: &str, v: impl Into<Value>) {
    m.insert(k.into(), v.into());
}
/// Probe n's key: temperature_c, temperature_c_2, … (the numbering `ble_sensors` uses).
fn probe(n: usize) -> String {
    if n == 1 {
        "temperature_c".into()
    } else {
        format!("temperature_c_{n}")
    }
}

// --- Govee ---

/// Govee packs temperature and humidity into one integer, temp × 10000 + humidity × 10, with the
/// top bit as the sign of the temperature. `scale` is 1 for the 24-bit form, 1000 when three
/// more decimal digits (PM2.5) are appended.
fn govee_th(m: &mut Values, raw: u32, sign_bit: u32, scale: u32, hum: bool) -> u32 {
    let v = raw & !sign_bit;
    let sign = if raw & sign_bit != 0 { -1.0 } else { 1.0 };
    put(m, "temperature_c", sign * (v / scale / 1000) as f64 / 10.0);
    if hum {
        put(m, "humidity", (v / scale % 1000) as f64 / 10.0);
    }
    v % scale
}

/// H5055 BBQ, six probes: M[5] bits 7–6 select the probe pair this frame carries (1–2, 3–4,
/// 5–6); probes at M[7] and M[14] (LE, °C, ffff = unplugged); battery M[4].
fn govee_h5055(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a)?;
    let fits = m.len() == 22 && m[20..] == [0, 0] || named(a, "GVH5055") && m.len() >= 16;
    if !fits || ![0x06, 0x20, 0x22].contains(&m[6]) || m[5] >> 6 == 3 {
        return None;
    }
    let first = 1 + 2 * (m[5] >> 6) as usize;
    let mut v = Values::new();
    for (k, i) in [(first, 7), (first + 1, 14)] {
        if le16(&m, i) != 0xFFFF {
            put(&mut v, &probe(k), le16(&m, i));
        }
    }
    put(&mut v, "battery_pct", m[4] as i8);
    Some(("govee_h5055", v))
}

/// H5072 / H5075: company 0xEC88, packed temperature/humidity M[3..6] (BE), battery M[6].
fn govee_h5075(a: &Adv) -> Option<(&'static str, Values)> {
    let model = if named(a, "GVH5072") {
        "govee_h5072"
    } else if named(a, "GVH5075") {
        "govee_h5075"
    } else {
        return None;
    };
    let m = mfg(a).filter(|m| m.len() >= 8 && m[..2] == [0x88, 0xEC])?;
    let mut v = Values::new();
    govee_th(&mut v, be(&m[3..6]), 1 << 23, 1, true);
    put(&mut v, "battery_pct", m[6]);
    Some((model, v))
}

/// Temperature (s16 LE /100) and humidity (u16 LE /100) at M[i], battery at M[i + 4].
fn govee_le(m: &[u8], i: usize) -> Values {
    let mut v = Values::new();
    put(&mut v, "temperature_c", le16(m, i) as i16 as f64 / 100.0);
    put(&mut v, "humidity", le16(m, i + 2) as f64 / 100.0);
    put(&mut v, "battery_pct", m[i + 4]);
    v
}

/// H5074: company 0xEC88, readings from M[3].
fn govee_h5074(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "Govee_H5074") {
        return None;
    }
    let m = mfg(a).filter(|m| m.len() >= 9 && m[..2] == [0x88, 0xEC])?;
    Some(("govee_h5074", govee_le(&m, 3)))
}

/// H5179 with the older firmware: 11 bytes starting 01 88 EC, readings from M[6].
fn govee_h5179_old(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "Govee_H5179") {
        return None;
    }
    let m = mfg(a).filter(|m| m.len() == 11 && m[..3] == [0x01, 0x88, 0xEC])?;
    Some(("govee_h5179", govee_le(&m, 6)))
}

/// H5100 family and the newer H5179 firmware: company 0x0001, packed value M[4..7], battery M[7].
/// The H5108 is a thermometer only.
fn govee_h510x(a: &Adv) -> Option<(&'static str, Values)> {
    const NAMES: &[(&str, &str)] = &[
        ("GVH5100", "govee_h5100"),
        ("GVH5101", "govee_h5101"),
        ("GVH5102", "govee_h5102"),
        ("GVH5104", "govee_h5104"),
        ("GVH5105", "govee_h5105"),
        ("GVH5174", "govee_h5174"),
        ("GVH5177", "govee_h5177"),
        ("GV5108", "govee_h5108"),
        ("GV5179", "govee_h5179"),
    ];
    let &(_, model) = NAMES.iter().find(|(p, _)| named(a, p))?;
    let m = mfg(a).filter(|m| m.len() >= 8 && m[..2] == [0x01, 0x00])?;
    let mut v = Values::new();
    govee_th(&mut v, be(&m[4..7]), 1 << 23, 1, model != "govee_h5108");
    put(&mut v, "battery_pct", m[7]);
    Some((model, v))
}

/// H5106 air monitor: M[4..8] (BE) = temp × 10^7 + humidity × 10^4 + PM2.5 (µg/m³).
fn govee_h5106(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "GVH5106") {
        return None;
    }
    let m = mfg(a).filter(|m| m.len() >= 8 && m[..2] == [0x01, 0x00])?;
    let mut v = Values::new();
    let pm = govee_th(&mut v, be(&m[4..8]), 1 << 31, 1000, true);
    put(&mut v, "pm2_5_ug_m3", pm);
    Some(("govee_h5106", v))
}

/// H5140 CO2 monitor: M[0..4] = 01 00 01 01, packed value M[4..7], CO2 ppm M[7..9] (BE).
fn govee_h5140(a: &Adv) -> Option<(&'static str, Values)> {
    if !a.name.is_some_and(|n| n.contains("GV5140")) {
        return None;
    }
    let m = mfg(a).filter(|m| m.len() >= 10 && m[..4] == [0x01, 0x00, 0x01, 0x01])?;
    let mut v = Values::new();
    govee_th(&mut v, be(&m[4..7]), 1 << 23, 1, true);
    put(&mut v, "co2_ppm", be(&m[7..9]));
    Some(("govee_h5140", v))
}

// --- Inkbird (no company id: the data starts at M[0]) ---

/// IBS-P02B pool thermometer, 18 bytes: MAC M[0..6] (skipped), temperature M[6..8] (LE /10),
/// battery M[10], M[11] bit 0 display unit (1 = °F), M[13] bit 4 battery low.
fn inkbird_ibs_p02b(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "IBS-P02B") {
        return None;
    }
    let m = mfg(a).filter(|m| m.len() == 18)?;
    let mut v = Values::new();
    put(&mut v, "temperature_c", le16(&m, 6) as i16 as f64 / 10.0);
    put(&mut v, "battery_pct", m[10] as i8);
    put(&mut v, "battery_low", m[13] & 0x10 != 0);
    put(
        &mut v,
        "display_unit",
        if m[11] & 1 != 0 { "F" } else { "C" },
    );
    Some(("inkbird_ibs_p02b", v))
}

/// IBS-TH1 / TH2 / P01B / ITH-12S (names "sps", "tps"), 9 bytes: temperature M[0..2] (s16 LE
/// /100), humidity M[2..4] (/100; 0000 or ffff = none), M[4] low nibble external probe (sps),
/// battery M[7] (high nibble e or f = none).
fn inkbird_ibs_th(a: &Adv) -> Option<(&'static str, Values)> {
    let sps = named(a, "sps");
    if !sps && !named(a, "tps") {
        return None;
    }
    let m = mfg(a).filter(|m| m.len() == 9)?;
    let mut v = Values::new();
    put(&mut v, "temperature_c", le16(&m, 0) as i16 as f64 / 100.0);
    if sps {
        put(&mut v, "external_probe", m[4] & 0x0F != 0);
    }
    let h = le16(&m, 2);
    if h != 0 && h != 0xFFFF {
        put(&mut v, "humidity", h as f64 / 100.0);
    }
    if m[7] >> 4 < 0xE {
        put(&mut v, "battery_pct", m[7]);
    }
    Some(("inkbird_ibs_th", v))
}

/// iBBQ probes (IBT-2X, IBT-4X, IBT-6XS, Tenergy Solis-6): 00 00 00 00 (01 00 00 00 on some
/// IBT-2X), MAC M[4..10] (skipped), then 2/4/6 probes (LE /10 °C, high byte ff = unplugged).
/// The device name gates it: the advert's own address is not passed in to check against M[4..10].
fn inkbird_ibbq(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "iBBQ") && !named(a, "xBBQ") {
        return None;
    }
    let m = mfg(a)?;
    let model = match (m.len(), m.get(..4)?) {
        (14, [0 | 1, 0, 0, 0]) => "inkbird_ibt_2x",
        (18, [0, 0, 0, 0]) => "inkbird_ibt_4x",
        (22, [0, 0, 0, 0]) => "inkbird_ibt_6xs",
        _ => return None,
    };
    let mut v = Values::new();
    for (k, i) in (10..m.len()).step_by(2).enumerate() {
        if m[i + 1] != 0xFF {
            put(&mut v, &probe(k + 1), le16(&m, i) as i16 as f64 / 10.0);
        }
    }
    Some((model, v))
}

// --- SwitchBot (service data 0xFD3D / 0x0D00, manufacturer 0x0969) ---

/// Meter temperature: low nibble of `dec` tenths, `int` bits 0–6 whole degrees, bit 7 set = above 0.
fn sb_temp(v: &mut Values, dec: u8, int: u8, hum: u8) {
    let t = ((int & 0x7F) as u32 * 10 + (dec & 0x0F) as u32) as f64 / 10.0;
    put(v, "temperature_c", if int & 0x80 != 0 { t } else { -t });
    put(v, "humidity", hum & 0x7F);
}

/// S[0] is the device type, S[2] bits 0–6 the battery. Newer models put readings in the
/// manufacturer data after the MAC (`d` = M[2..]; d[0..6] MAC, skipped).
fn switchbot(a: &Adv) -> Option<(&'static str, Values)> {
    let s = svc(a, 0xFD3D).or_else(|| svc(a, 0x0D00)).unwrap_or(&[]);
    let d = a.mfg.filter(|m| m.0 == 0x0969).map_or(&[][..], |m| m.1);
    let mut v = Values::new();
    let meter_mfg = |v: &mut Values| {
        sb_temp(v, d[8], d[9], d[10]);
        if d.len() == 16 {
            put(v, "co2_ppm", be(&d[13..15]));
        }
    };
    let model = match (s.first(), s.len()) {
        (Some(&t @ (0x54 | 0x69)), 6) => {
            sb_temp(&mut v, s[3], s[4], s[5]);
            if t == 0x54 {
                "switchbot_meter"
            } else {
                "switchbot_meter_plus"
            }
        }
        (Some(0x77), 3) => {
            if d.len() == 12 {
                meter_mfg(&mut v);
            }
            "switchbot_outdoor_meter"
        }
        (Some(&t @ (0x34 | 0x35)), 3) if d.len() >= 13 => {
            meter_mfg(&mut v);
            if t == 0x35 {
                "switchbot_meter_pro_co2"
            } else {
                "switchbot_meter_pro"
            }
        }
        (Some(0x64), 9) => {
            if s[3] & 0x04 != 0 {
                put(&mut v, "open_timeout", true);
            }
            put(&mut v, "open", s[3] & 0x06 != 0);
            put(&mut v, "motion", s[1] & 0x40 != 0);
            put(&mut v, "light", s[3] & 1 != 0);
            "switchbot_contact"
        }
        (Some(0x73), 6) => {
            put(&mut v, "motion", s[1] & 0x40 != 0);
            put(&mut v, "light", s[5] & 0x02 != 0);
            put(&mut v, "led", s[5] & 0x20 != 0);
            let range = ["long", "middle", "short", "long"][(s[5] >> 2 & 3) as usize];
            put(&mut v, "sensing_distance", range);
            "switchbot_motion"
        }
        (Some(&t @ 0x63), 5 | 6) | (Some(&t @ 0x7B), 6) => {
            put(&mut v, "moving", s[3] & 0x80 != 0);
            put(&mut v, "position_pct", s[3] & 0x7F);
            put(&mut v, "calibrated", s[1] & 0x40 != 0);
            put(&mut v, "light_level", s[4] >> 4);
            if t == 0x63 {
                "switchbot_curtain"
            } else {
                "switchbot_curtain3"
            }
        }
        (Some(0x78), 3) if d.len() >= 10 => {
            // Tilt: 0 = horizontal (fully open), ±100 = closed up or down.
            let tilt = ((d[8] & 0x7F) as i32 - 50) * 2;
            put(&mut v, "open_pct", 100 - tilt.abs());
            if tilt != 0 {
                put(&mut v, "direction", if tilt > 0 { "up" } else { "down" });
            }
            put(&mut v, "moving", d[8] & 0x80 != 0);
            put(&mut v, "calibrated", d[7] & 1 != 0);
            put(&mut v, "light_level", d[7] >> 4);
            "switchbot_blind_tilt"
        }
        (Some(0x48), 3..) => {
            put(
                &mut v,
                "mode",
                if s[1] & 0x80 != 0 { "switch" } else { "press" },
            );
            put(&mut v, "on", s[1] & 0x40 == 0);
            "switchbot_bot"
        }
        // No service data in this advert: the name and the manufacturer data length.
        (None, _) if named(a, "WoIOSensorTH") && d.len() == 12 => {
            meter_mfg(&mut v);
            "switchbot_outdoor_meter"
        }
        (None, _) if named(a, "WoSensorTH") && d.len() == 11 => {
            meter_mfg(&mut v);
            "switchbot_meter"
        }
        _ => return None,
    };
    if s.len() >= 3 {
        put(&mut v, "battery_pct", s[2] & 0x7F);
    }
    Some((model, v))
}

// --- Victron Energy instant readout (manufacturer 0x02E1) ---

/// Always AES-CTR encrypted with a per-device key. Plaintext header: M[2] = 0x10, product id
/// M[4..6] (LE), record type M[6], nonce M[7..9] (LE), the key's first byte M[9]; the record
/// follows. Without the owner's key (or with another one) only the header is shown.
fn victron(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 20 && m[..3] == [0xE1, 0x02, 0x10])?;
    let model = match m[6] {
        0x01 => "victron_solar_charger",
        0x02 => "victron_battery_monitor",
        0x04 => "victron_dc_dc_converter",
        0x08 => "victron_ac_charger",
        0x09 => "victron_battery_protect",
        0x0F => "victron_orion_xs",
        _ => "victron",
    };
    let mut v = Values::new();
    put(&mut v, "product_id", format!("{:04X}", le16(&m, 4)));
    put(&mut v, "record_type", m[6]);
    match a.key.filter(|(_, k)| k[0] == m[9]) {
        Some((_, k)) => victron_record(&mut v, m[6], &victron_ctr(&k, [m[7], m[8]], &m[10..])),
        None => put(&mut v, "encrypted", true),
    }
    Some((model, v))
}

/// AES-128-CTR whose counter block is the 2-byte nonce followed by zeros, counting up as one
/// little-endian 128-bit number.
fn victron_ctr(k: &[u8; 16], nonce: [u8; 2], data: &[u8]) -> Vec<u8> {
    let n = u16::from_le_bytes(nonce) as u128;
    data.chunks(16)
        .zip(0u128..)
        .flat_map(|(blk, i)| {
            let ks = crate::zwave_sec::ecb(k, (n + i).to_le_bytes());
            blk.iter().zip(ks).map(|(a, b)| a ^ b).collect::<Vec<_>>()
        })
        .collect()
}

/// Victron's device state numbers (VE.Direct protocol, "State of operation").
fn victron_state(s: u64) -> Value {
    match s {
        0 => "off".into(),
        1 => "low power".into(),
        2 => "fault".into(),
        3 => "bulk".into(),
        4 => "absorption".into(),
        5 => "float".into(),
        6 => "storage".into(),
        7 => "equalize".into(),
        9 => "inverting".into(),
        11 => "power supply".into(),
        245 => "starting up".into(),
        246 => "repeated absorption".into(),
        247 => "recondition".into(),
        248 => "battery safe".into(),
        249 => "active".into(),
        252 => "external control".into(),
        _ => s.into(),
    }
}

/// Decrypted records, laid out as in Victron's "Extra manufacturer data" document: little-endian
/// bit fields from bit 0 of the decrypted bytes (the document's bit 32), each with a "not
/// available" value (all ones, or the largest positive for signed fields) that is left out.
/// A field past the end of the record is left out too: records may grow.
fn victron_record(v: &mut Values, ty: u8, p: &[u8]) {
    let raw = |at: usize, n: usize| -> Option<u64> {
        (at + n <= 8 * p.len()).then(|| {
            (at..at + n).fold(0, |a, b| a | ((p[b / 8] >> (b % 8) & 1) as u64) << (b - at))
        })
    };
    // (bit, width, signed, scale, key); NA = all ones (unsigned) or the largest positive (signed).
    let f = |v: &mut Values, at: usize, n: usize, signed: bool, scale: f64, k: &str| {
        let Some(r) = raw(at, n) else { return };
        let na = if signed {
            (1 << (n - 1)) - 1
        } else {
            (1 << n) - 1
        };
        if r == na {
            return;
        }
        let x = if signed && r >> (n - 1) == 1 {
            r as i64 - (1 << n)
        } else {
            r as i64
        };
        put(v, k, ((x as f64 * scale) * 1000.0).round() / 1000.0);
    };
    match ty {
        0x01 => {
            f(v, 16, 16, true, 0.01, "battery_voltage_v");
            f(v, 32, 16, true, 0.1, "battery_current_a");
            f(v, 48, 16, false, 0.01, "yield_today_kwh");
            f(v, 64, 16, false, 1.0, "pv_power_w");
            f(v, 80, 9, false, 0.1, "load_current_a");
        }
        0x02 => {
            f(v, 0, 16, false, 1.0, "time_to_go_min");
            f(v, 16, 16, true, 0.01, "battery_voltage_v");
            // Aux input 0: starter voltage, 1: midpoint voltage, 2: temperature (0.01 K), 3: none.
            match raw(64, 2) {
                Some(0) => f(v, 48, 16, true, 0.01, "starter_voltage_v"),
                Some(1) => f(v, 48, 16, false, 0.01, "midpoint_voltage_v"),
                Some(2) => {
                    if let Some(t) = raw(48, 16).filter(|&t| t != 0xFFFF) {
                        put(v, "temperature_c", ((t as f64 - 27315.0).round()) / 100.0);
                    }
                }
                _ => {}
            }
            // The 22-bit current's NA value is all ones.
            if raw(66, 22).is_some_and(|r| r != 0x3F_FFFF) {
                f(v, 66, 22, true, 0.001, "battery_current_a");
            }
            f(v, 88, 20, false, -0.1, "consumed_ah");
            f(v, 108, 10, false, 0.1, "battery_pct");
        }
        0x04 => {
            f(v, 16, 16, false, 0.01, "input_voltage_v");
            f(v, 32, 16, true, 0.01, "output_voltage_v");
        }
        0x08 => {
            for (n, at) in [16, 40, 64].into_iter().enumerate() {
                let sfx = if n == 0 {
                    String::new()
                } else {
                    format!("_{}", n + 1)
                };
                f(v, at, 13, false, 0.01, &format!("battery_voltage_v{sfx}"));
                f(
                    v,
                    at + 13,
                    11,
                    false,
                    0.1,
                    &format!("battery_current_a{sfx}"),
                );
            }
            if let Some(t) = raw(88, 7).filter(|&t| t != 0x7F) {
                put(v, "temperature_c", t as i64 - 40);
            }
            f(v, 95, 9, false, 0.1, "ac_current_a");
        }
        // The document numbers this record from bit 8, not 32: state is the first decrypted byte.
        0x09 => {
            f(v, 56, 16, true, 0.01, "input_voltage_v");
            f(v, 72, 16, false, 0.01, "output_voltage_v");
        }
        // Orion XS: the layout Victron posted on its community forum.
        0x0F => {
            f(v, 16, 16, true, 0.01, "output_voltage_v");
            f(v, 32, 16, true, 0.1, "output_current_a");
            f(v, 48, 16, false, 0.01, "input_voltage_v");
            f(v, 64, 16, false, 0.1, "input_current_a");
        }
        _ => return,
    }
    // Device state and error code: 8 bits each, first (the battery monitor has neither); the
    // Battery Protect has its output state between them.
    if ty != 0x02 {
        let (err_at, out) = if ty == 0x09 {
            (16, raw(8, 8))
        } else {
            (8, None)
        };
        if let Some(s) = raw(0, 8).filter(|&s| s != 0xFF) {
            put(v, "state", victron_state(s));
        }
        if let Some(o) = out.filter(|&o| o != 0xFF) {
            put(v, "output_on", o == 1);
        }
        if let Some(e) = raw(err_at, 8).filter(|&e| e != 0xFF) {
            put(v, "error_code", e);
        }
    }
    let alarm = match ty {
        0x02 => Some(32),
        0x09 => Some(24),
        _ => None,
    };
    if let Some(r) = alarm.and_then(|at| raw(at, 16)) {
        put(v, "alarm_reason", r);
    }
    let off = match ty {
        0x04 => Some(48),
        0x09 => Some(88),
        0x0F => Some(80),
        _ => None,
    };
    if let Some(r) = off.and_then(|at| raw(at, 32)) {
        put(v, "off_reason", r);
    }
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
    /// optional SwitchBot service data.
    fn dec(name: &str, mfg: &str, svc: &str) -> Option<(&'static str, Value)> {
        let m = bytes(mfg);
        let s = bytes(svc);
        let sd = [(0xFD3D, &s[..])];
        let sd = if svc.is_empty() { &[][..] } else { &sd[..] };
        let mf = (m.len() >= 2).then(|| (u16::from_le_bytes([m[0], m[1]]), &m[2..]));
        let name = (!name.is_empty()).then_some(name);
        decode(sd, mf, name).map(|(k, v)| (k, Value::Object(v)))
    }
    fn ok(name: &str, mfg: &str, svc: &str) -> (&'static str, Value) {
        dec(name, mfg, svc).unwrap_or_else(|| panic!("{name} {mfg} {svc} not decoded"))
    }

    #[test]
    fn govee_h5055() {
        let r = ok(
            "GVH5055",
            "cf040400461b061700ffff2c01067300ffff2c010000",
            "",
        );
        assert_eq!(
            r,
            (
                "govee_h5055",
                json!({"temperature_c": 23, "temperature_c_2": 115, "battery_pct": 70})
            )
        );
        let r = ok("GVH5055", "cf040400417f065600ffff2c01069100ffff2c01", "");
        assert_eq!(
            r.1,
            json!({"temperature_c_3": 86, "temperature_c_4": 145, "battery_pct": 65})
        );
        // Wrong frame type byte.
        assert!(
            dec(
                "GVH5055",
                "cf040400461b071700ffff2c01067300ffff2c010000",
                ""
            )
            .is_none()
        );
    }

    #[test]
    fn govee_h5075() {
        let r = ok("GVH5075_1234", "88ec000418ee6400", "");
        assert_eq!(
            r,
            (
                "govee_h5075",
                json!({"temperature_c": 26.8, "humidity": 52.6, "battery_pct": 100})
            )
        );
        // Sign bit set: -7.3 °C, 48.1 %.
        let (_, v) = ok("GVH5075_1234", "88ec00811f096400", "");
        assert_eq!(
            (v["temperature_c"].as_f64(), v["humidity"].as_f64()),
            (Some(-7.3), Some(48.1))
        );
        assert!(dec("GVH5075_1234", "88ec0004", "").is_none());
    }

    #[test]
    fn govee_h5074_and_old_h5179() {
        let r = ok("Govee_H5074_1234", "88ec00c408231d6402", "");
        assert_eq!(
            r,
            (
                "govee_h5074",
                json!({"temperature_c": 22.44, "humidity": 74.59, "battery_pct": 100})
            )
        );
        let r = ok("Govee_H5179_1234", "0188ec000101ee07581641", "");
        assert_eq!(
            r,
            (
                "govee_h5179",
                json!({"temperature_c": 20.3, "humidity": 57.2, "battery_pct": 65})
            )
        );
        assert!(dec("Govee_H5179_1234", "0188ec000101ee075816", "").is_none());
    }

    #[test]
    fn govee_h510x() {
        let r = ok("GVH5102_1234", "0100010103590e64", "");
        assert_eq!(
            r,
            (
                "govee_h5102",
                json!({"temperature_c": 21.9, "humidity": 40.6, "battery_pct": 100})
            )
        );
        let r = ok("GV5179_1763", "0100010103e5c664", "");
        assert_eq!(
            r,
            (
                "govee_h5179",
                json!({"temperature_c": 25.5, "humidity": 43.0, "battery_pct": 100})
            )
        );
        let r = ok("GV5108_0001", "0100010103e5c664", "");
        assert_eq!(
            r,
            (
                "govee_h5108",
                json!({"temperature_c": 25.5, "battery_pct": 100})
            )
        );
        // Without the name the bytes are not claimed.
        assert!(dec("", "0100010103590e64", "").is_none());
    }

    #[test]
    fn govee_h5106() {
        let r = ok("GVH5106_1234", "010001010ed2e431", "");
        assert_eq!(
            r,
            (
                "govee_h5106",
                json!({"temperature_c": 24.8, "humidity": 70.2, "pm2_5_ug_m3": 1})
            )
        );
        let (_, v) = ok("GVH5106_1234", "010001010deeaa6f", "");
        assert_eq!(
            v,
            json!({"temperature_c": 23.3, "humidity": 74.5, "pm2_5_ug_m3": 7})
        );
        assert!(dec("GVH5106_1234", "020001010deeaa6f", "").is_none());
    }

    #[test]
    fn govee_h5140() {
        let r = ok("GV5140_1234", "0100010103fcbf044c00", "");
        assert_eq!(
            r,
            (
                "govee_h5140",
                json!({"temperature_c": 26.1, "humidity": 31.1, "co2_ppm": 1100})
            )
        );
        let (_, v) = ok("GV5140_1234", "01000101025fd001f400", "");
        assert_eq!(
            v,
            json!({"temperature_c": 15.5, "humidity": 60.0, "co2_ppm": 500})
        );
        assert!(dec("GV5140_1234", "0100010203fcbf044c00", "").is_none());
    }

    #[test]
    fn inkbird_ibs_p02b() {
        let r = ok("IBS-P02B", "aabbccddeeffdd0000006400800000000000", "");
        assert_eq!(
            r,
            (
                "inkbird_ibs_p02b",
                json!({"temperature_c": 22.1, "battery_pct": 100, "battery_low": false, "display_unit": "C"})
            )
        );
        let (_, v) = ok("IBS-P02B", "aabbccddeefff30000003201800000000000", "");
        assert_eq!(
            v,
            json!({"temperature_c": 24.3, "battery_pct": 50, "battery_low": false, "display_unit": "F"})
        );
        assert!(dec("IBS-P02B", "aabbccddeefff300000032018000", "").is_none());
    }

    #[test]
    fn inkbird_ibs_th() {
        let r = ok("sps", "660a03150010805908", "");
        assert_eq!(
            r,
            (
                "inkbird_ibs_th",
                json!({"temperature_c": 26.62, "external_probe": false, "humidity": 53.79, "battery_pct": 89})
            )
        );
        let (_, v) = ok("sps", "f009fe1301ca893008", "");
        assert_eq!(
            v,
            json!({"temperature_c": 25.44, "external_probe": true, "humidity": 51.18, "battery_pct": 48})
        );
        assert!(dec("sps", "660a0315001080590800", "").is_none());
    }

    #[test]
    fn inkbird_ibbq() {
        let r = ok("iBBQ", "00000000a1b2c3d4e5f6e600e600", "");
        assert_eq!(
            r,
            (
                "inkbird_ibt_2x",
                json!({"temperature_c": 23.0, "temperature_c_2": 23.0})
            )
        );
        let r = ok("iBBQ", "00000000aabbccddeeff04010401fa00fa00", "");
        assert_eq!(
            r,
            (
                "inkbird_ibt_4x",
                json!({"temperature_c": 26.0, "temperature_c_2": 26.0, "temperature_c_3": 25.0, "temperature_c_4": 25.0})
            )
        );
        let r = ok("iBBQ", "00000000aabbccddeeffd200c800f6ffd200f6fff6ff", "");
        assert_eq!(
            r,
            (
                "inkbird_ibt_6xs",
                json!({"temperature_c": 21.0, "temperature_c_2": 20.0, "temperature_c_4": 21.0})
            )
        );
        // No iBBQ name, or a length that fits no model.
        assert!(dec("", "00000000a1b2c3d4e5f6e600e600", "").is_none());
        assert!(dec("iBBQ", "00000000a1b2c3d4e5f6e600e6", "").is_none());
    }

    #[test]
    fn switchbot_meters() {
        let r = ok("WoSensorTHP", "6909aabbccddeeff4a0109962f", "");
        assert_eq!(
            r,
            (
                "switchbot_meter",
                json!({"temperature_c": 22.9, "humidity": 47})
            )
        );
        let r = ok("WoIOSensorTH", "6909aabbccddeeff8b0305993200", "");
        assert_eq!(
            r,
            (
                "switchbot_outdoor_meter",
                json!({"temperature_c": 25.5, "humidity": 50})
            )
        );
        let r = ok(
            "Meter Pro CO2",
            "6909b0e9feddeeff0ce40896280004037d00",
            "350064",
        );
        assert_eq!(
            r,
            (
                "switchbot_meter_pro_co2",
                json!({"temperature_c": 22.8, "humidity": 40, "co2_ppm": 893, "battery_pct": 100})
            )
        );
        // Meter Plus in service data: 25.5 °C (bit 7 set), 50 %; then -3.2 °C.
        let r = ok("", "", "690064059932");
        assert_eq!(
            r,
            (
                "switchbot_meter_plus",
                json!({"temperature_c": 25.5, "humidity": 50, "battery_pct": 100})
            )
        );
        let (_, v) = ok("", "", "540064020332");
        assert_eq!(v["temperature_c"].as_f64(), Some(-3.2));
        assert!(dec("WoSensorTH", "6909aabbccddeeff4a01", "").is_none());
    }

    #[test]
    fn switchbot_blind_tilt() {
        let r = ok("WoBlindTilt", "6909aabbccddeeff0d275514", "78003c");
        assert_eq!(
            r,
            (
                "switchbot_blind_tilt",
                json!({"open_pct": 30, "direction": "up", "moving": false, "calibrated": true,
                    "light_level": 2, "battery_pct": 60})
            )
        );
        let (_, v) = ok("WoBlindTilt", "6909aabbccddeeffd5256414", "780048");
        assert_eq!((&v["open_pct"], &v["battery_pct"]), (&json!(0), &json!(72)));
        // Blind tilt needs the manufacturer data.
        assert!(dec("", "", "78003c").is_none());
    }

    #[test]
    fn switchbot_bot() {
        let r = ok("", "", "48d0db");
        assert_eq!(
            r,
            (
                "switchbot_bot",
                json!({"mode": "switch", "on": false, "battery_pct": 91})
            )
        );
        let (_, v) = ok("", "", "4890cc");
        assert_eq!(v, json!({"mode": "switch", "on": true, "battery_pct": 76}));
        assert!(dec("", "", "48d0").is_none());
    }

    #[test]
    fn switchbot_contact() {
        let r = ok("", "", "64c05c010000000000");
        assert_eq!(
            r,
            (
                "switchbot_contact",
                json!({"open": false, "motion": true, "light": true, "battery_pct": 92})
            )
        );
        let (_, v) = ok("", "", "6480d7020000000000");
        assert_eq!(
            v,
            json!({"open": true, "motion": false, "light": false, "battery_pct": 87})
        );
        assert!(dec("", "", "64c05c0100000000").is_none());
    }

    #[test]
    fn switchbot_curtain() {
        let r = ok("", "", "63c04c1970");
        assert_eq!(
            r,
            (
                "switchbot_curtain",
                json!({"moving": false, "position_pct": 25, "calibrated": true, "light_level": 7, "battery_pct": 76})
            )
        );
        let (_, v) = ok("", "", "63805599a0");
        assert_eq!(
            v,
            json!({"moving": true, "position_pct": 25, "calibrated": false, "light_level": 10, "battery_pct": 85})
        );
        assert!(dec("", "", "7bc04c1970").is_none());
    }

    #[test]
    fn switchbot_motion() {
        let r = ok("", "", "73b037000045");
        assert_eq!(
            r,
            (
                "switchbot_motion",
                json!({"motion": false, "light": false, "led": false, "sensing_distance": "middle", "battery_pct": 55})
            )
        );
        assert!(dec("", "", "73b0370000").is_none());
    }

    #[test]
    fn victron_header_only() {
        let r = ok("", "e1021000b0a309a82cdaf581a6631c3ddfccaa081fad4da6f4", "");
        assert_eq!(
            r,
            (
                "victron_battery_protect",
                json!({"product_id": "A3B0", "record_type": 9, "encrypted": true})
            )
        );
        let r = ok("", "e1021000f0a30f5f1f4079c9ab28f6e6be3a02d5842a6a0e", "");
        assert_eq!(r.0, "victron_orion_xs");
        // Too short, or not the instant-readout prefix.
        assert!(dec("", "e1021000b0a309a82cdaf581a663", "").is_none());
        assert!(dec("", "e1021100b0a309ffffda0000000000000000050a0008000000", "").is_none());
    }

    /// Victron advert (after the company id) decoded with `key`.
    fn victron_keyed(adv: &str, key: &str) -> (&'static str, Value) {
        let m = bytes(adv);
        let k = Some(([0; 6], bytes(key).try_into().unwrap()));
        let r = crate::ble_sensors::decode_keyed(&[], Some((0x02E1, &m[..])), None, k).unwrap();
        (r.0, Value::Object(r.1))
    }

    /// Adverts and keys from public integration tests of the instant readout; the values are
    /// those tests' expectations, field layouts from Victron's document.
    #[test]
    fn victron_with_key() {
        let shunt = "100289a302b040af925d09a4d89aa0128bdef48c6298a9";
        let key = "aff4d0995b7d1e176c0c33ecb9e70dcd";
        let r = victron_keyed(shunt, key);
        let want = json!({"product_id": "A389", "record_type": 2, "battery_voltage_v": 12.53,
            "alarm_reason": 0, "battery_current_a": 0.0, "consumed_ah": -50.0, "battery_pct": 50.0});
        assert_eq!(r, ("victron_battery_monitor", want));
        let r = victron_keyed(
            "100242a0016207adceb37b605d7e0ee21b24df5c",
            "adeccb947395801a4dd45a2eaa44bf17",
        );
        let want = json!({"product_id": "A042", "record_type": 1, "state": "absorption",
            "error_code": 0, "battery_voltage_v": 13.88, "battery_current_a": 1.4,
            "yield_today_kwh": 0.03, "pv_power_w": 19.0, "load_current_a": 0.0});
        assert_eq!(r, ("victron_solar_charger", want));
        let r = victron_keyed(
            "100030a308f926c1b5170a0d2280335bf12d5ed083",
            "c129cf8f75c3fe5a1655b481e205fb7d",
        );
        let want = json!({"product_id": "A330", "record_type": 8, "state": "storage",
            "error_code": 0, "battery_voltage_v": 13.49, "battery_current_a": 0.4,
            "temperature_c": 21});
        assert_eq!(r, ("victron_ac_charger", want));
        let r = victron_keyed(
            "1000c0a304121d64ca8d442b90bbdf6a8cba",
            "64ba49f1a8562e45197a8e1fe50d7658",
        );
        let want = json!({"product_id": "A3C0", "record_type": 4, "state": "off",
            "error_code": 0, "input_voltage_v": 13.15, "off_reason": 0x80});
        assert_eq!(r, ("victron_dc_dc_converter", want));
        let r = victron_keyed(
            "1080b0a3093523fadedea38b1af8bcbde91ca8b6dbb60e",
            "fac570d66380b797a5b7543758be00e4",
        );
        let want = json!({"product_id": "A3B0", "record_type": 9, "state": "active",
            "output_on": true, "error_code": 0, "alarm_reason": 0, "input_voltage_v": 13.07,
            "output_voltage_v": 13.07, "off_reason": 0});
        assert_eq!(r, ("victron_battery_protect", want));
        // A key whose first byte differs from the advert's: header only. A wrong key with the
        // right first byte cannot be told apart (CTR has no tag); its values are noise.
        let enc = json!({"product_id": "A389", "record_type": 2, "encrypted": true});
        let r = victron_keyed(shunt, "fff4d0995b7d1e176c0c33ecb9e70dcd");
        assert_eq!(r, ("victron_battery_monitor", enc));
    }

    /// Orion XS has no published advert: one built with a made-up key, 13.62 V / 8.1 A out,
    /// 12.95 V in (its current not available), bulk, off reason 1.
    #[test]
    fn victron_orion_xs_round_trip() {
        let key = [0x5Au8; 16];
        let mut rec = vec![
            3, 0, 0x52, 0x05, 0x51, 0x00, 0x0F, 0x05, 0xFF, 0xFF, 1, 0, 0, 0, 0xFF, 0xFF,
        ];
        rec = super::victron_ctr(&key, [0x34, 0x12], &rec);
        let mut adv = vec![0x10, 0x00, 0xF0, 0xA3, 0x0F, 0x34, 0x12, 0x5A];
        adv.extend(rec);
        let hex: String = adv.iter().map(|x| format!("{x:02x}")).collect();
        let r = victron_keyed(&hex, "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a");
        let want = json!({"product_id": "A3F0", "record_type": 15, "state": "bulk",
            "error_code": 0, "output_voltage_v": 13.62, "output_current_a": 8.1,
            "input_voltage_v": 12.95, "off_reason": 1});
        assert_eq!(r, ("victron_orion_xs", want));
    }

    #[test]
    fn unknown_payloads() {
        assert!(dec("", "", "").is_none());
        assert!(dec("", "ffff0102030405", "").is_none());
        assert!(dec("Unknown", "0100010103590e64", "").is_none());
        assert!(dec("", "", "ff0064").is_none());
    }
}
