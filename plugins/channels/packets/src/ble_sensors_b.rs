//! More sensor models in Bluetooth LE adverts: Govee thermometers, BBQ probes and air monitors,
//! Inkbird thermometers and iBBQ probes, SwitchBot (in `ble_sensors_sb`), and Victron Energy's
//! encrypted instant readout (the header only, or the readings with the key the owner entered).
//!
//! Indexes in the comments count the manufacturer data from its first byte, the company id
//! included (`M[0..2]`), because several makers put readings where the company id belongs.
//! MACs carried in payloads are skipped, never reported.
//!
//! The Govee layouts are ported from govee-ble (Apache-2.0) and the Inkbird ones from
//! inkbird-ble (MIT), both github.com/Bluetooth-Devices, © their authors; see THIRD_PARTY.md.

use crate::ble_sensors::{Adv, Values};
use serde_json::Value;

type Decoder = fn(&Adv) -> Option<(&'static str, Values)>;

/// Tried after the list in `ble_sensors`; the first `Some` wins.
pub(crate) const DECODERS_B: &[Decoder] = &[
    govee_h5055,
    govee,
    inkbird_18,
    inkbird_iam_t2,
    inkbird_ibs_th,
    inkbird_ibbq,
    crate::ble_sensors_sb::switchbot,
    victron,
];

/// Manufacturer data with the company id put back in front (little-endian, as sent).
fn mfg(a: &Adv) -> Option<Vec<u8>> {
    let (cid, d) = a.mfg?;
    Some([&cid.to_le_bytes()[..], d].concat())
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

/// Probe n's alarm keys: alarm_c, alarm_c_2, … (and low_alarm_c, …).
fn alarm(low: bool, n: usize) -> String {
    let k = if low { "low_alarm_c" } else { "alarm_c" };
    if n == 1 { k.into() } else { format!("{k}_{n}") }
}

/// Probe temperature and alarm (BE, /100); negative = unplugged or unset, not reported.
fn govee_probe(v: &mut Values, d: &[u8], i: usize, n: usize, low_at: Option<usize>) {
    let at = |j: usize| i16::from_be_bytes([d[j], d[j + 1]]);
    if at(i) >= 0 {
        put(v, &probe(n), at(i) as f64 / 100.0);
    }
    if at(i + 2) >= 0 {
        put(v, &alarm(false, n), at(i + 2) as f64 / 100.0);
    }
    if let Some(j) = low_at.filter(|&j| at(j) >= 0) {
        put(v, &alarm(true, n), at(j) as f64 / 100.0);
    }
}

/// Packed temperature/humidity (3 bytes BE) and battery (bit 7 = sensor error), as the H5072,
/// H5075 and H510x send it; readings outside -40..100 °C or flagged are left out.
fn govee_packed(v: &mut Values, d: &[u8], suffix: &str, hum: bool) {
    let mut t = Values::new();
    govee_th(&mut t, be(&d[..3]), 1 << 23, 1, true);
    let c = t["temperature_c"].as_f64().unwrap_or(0.0);
    if d[3] & 0x80 == 0 && (-40.0..=100.0).contains(&c) {
        put(v, &format!("temperature_c{suffix}"), c);
        if hum {
            put(v, &format!("humidity{suffix}"), t["humidity"].clone());
        }
    }
    put(v, &format!("battery_pct{suffix}"), d[3] & 0x7F);
}

/// s16 LE temperature /100, u16 LE humidity /100, battery.
fn govee_le(d: &[u8]) -> Values {
    let mut v = Values::new();
    put(&mut v, "temperature_c", le16(d, 0) as i16 as f64 / 100.0);
    put(&mut v, "humidity", le16(d, 2) as f64 / 100.0);
    put(&mut v, "battery_pct", d[4]);
    v
}

/// Govee H5121–H5126 and H5130 security sensors and buttons, 24 bytes: a 4-byte time d[2..6],
/// 16 scrambled bytes d[6..22] and their CRC-16 (0x1021, start 0x1D0F, BE) d[22..24]. The
/// scrambling is fixed obfuscation, not an owner's secret: the AES-128 key is the packet's own
/// time field followed by zeros, applied to the byte-reversed block (as govee-ble does), the
/// same kind of thing as whitening. Unscrambled: model id p[2], battery p[4], state p[5].
fn govee_h512x(d: &[u8], name: &str) -> Option<(&'static str, Values)> {
    use aes::cipher::{Array, BlockCipherDecrypt, KeyInit};
    let mut crc = 0x1D0Fu16;
    for &b in &d[6..22] {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 };
        }
    }
    if crc != u16::from_be_bytes([d[22], d[23]]) {
        return None;
    }
    let mut key = [0u8; 16];
    key[12..].copy_from_slice(&d[2..6]);
    key[12..].reverse();
    let mut block: [u8; 16] = std::array::from_fn(|i| d[21 - i]);
    let mut b = Array::from(block);
    aes::Aes128::new(&key.into()).decrypt_block(&mut b);
    block = b.into();
    block.reverse();
    let id = block[2];
    let is = |n: &str, i: u8| name.contains(n) || id == i;
    let model = if is("GV5121", 3) {
        "govee_h5121"
    } else if is("GV5122", 8) {
        "govee_h5122"
    } else if is("GV5123", 2) {
        "govee_h5123"
    } else if is("GV5124", 9) {
        "govee_h5124"
    } else if is("GV5125", 10) {
        "govee_h5125"
    } else if is("GV5126", 11) {
        "govee_h5126"
    } else if is("GV5130", 13) {
        "govee_h5130"
    } else {
        return None;
    };
    let s = block[5];
    let mut v = Values::new();
    put(&mut v, "battery_pct", block[4]);
    match model {
        "govee_h5121" => put(&mut v, "motion", s == 1),
        "govee_h5123" => put(&mut v, "open", s == 2),
        "govee_h5124" => put(&mut v, "vibration", s == 1),
        "govee_h5130" => {
            put(&mut v, "button", s & 0x10 != 0);
            if s != 0x10 {
                put(&mut v, "present", s & 1 != 0);
            }
        }
        _ => put(&mut v, "button", s),
    }
    Some((model, v))
}

/// Govee thermometers, hygrometers, air monitors and meat probes, told apart by the length of
/// the manufacturer data (after the company id), the company id and the name, in the order
/// govee-ble tries them.
fn govee(a: &Adv) -> Option<(&'static str, Values)> {
    let (cid, mut d) = a.mfg.filter(|m| m.0 != 0x004C)?;
    // An iBeacon ("INTELLI_ROCKS") appended to the data is cut off.
    if d.len() > 25 && d.windows(13).any(|w| w == b"INTELLI_ROCKS") {
        d = &d[..d.len() - 25];
    }
    let name = a.name.unwrap_or("");
    let has = |s: &str| name.contains(s);
    if d.len() == 24 {
        return govee_h512x(d, name);
    }
    let mut v = Values::new();
    let model = match d.len() {
        6 if (d.starts_with(&[0xEC, 0, 1, 1]) || d.starts_with(&[0xEC, 0, 2, 1]))
            && (has("H5127") || [0x8803, 0x8843].contains(&cid)) =>
        {
            put(&mut v, "present", d[4] == 1);
            put(&mut v, "motion", d[5] == 0x11);
            "govee_h5127"
        }
        6 if has("H5072") || has("H5075") || has("H5129") || cid == 0xEC88 => {
            govee_packed(&mut v, &d[1..5], "", true);
            match () {
                _ if has("H5072") => "govee_h5072",
                _ if has("H5075") => "govee_h5075",
                _ if has("H5129") => "govee_h5129",
                _ => "govee_h5072_h5075",
            }
        }
        8 if has("GV5112") || has("H5112") => {
            let suffix = match d[7] {
                65 => "",
                130 => "_2",
                _ => return None,
            };
            govee_packed(&mut v, &d[2..6], suffix, suffix.is_empty());
            if suffix == "_2" {
                v.remove("battery_pct_2");
                put(&mut v, "battery_pct", d[5] & 0x7F);
            }
            "govee_h5112"
        }
        8 if has("5140") => {
            (cid == 0x0001 && d.starts_with(&[1, 1])).then_some(())?;
            govee_th(&mut v, be(&d[2..5]), 1 << 23, 1, true);
            put(&mut v, "co2_ppm", be(&d[5..7]));
            "govee_h5140"
        }
        6 | 8 => {
            const NAMES: &[(&str, &str)] = &[
                ("H5108", "govee_h5108"),
                ("H5100", "govee_h5100"),
                ("H5101", "govee_h5101"),
                ("H5102", "govee_h5102"),
                ("H5103", "govee_h5103"),
                ("H5104", "govee_h5104"),
                ("H5105", "govee_h5105"),
                ("H5174", "govee_h5174"),
                ("H5177", "govee_h5177"),
                ("H5110", "govee_h5110"),
                ("GV5179", "govee_h5179"),
                ("GV5108", "govee_h5108"),
            ];
            let named = NAMES.iter().find(|(p, _)| has(p)).map(|n| n.1);
            let model = match named {
                Some(m) if cid == 0x0001 => m,
                None if cid == 0x0001 && d.len() == 8 => "govee_h5108",
                _ if d.len() == 6 && has("H5106") && cid == 0x0001 => {
                    let pm = govee_th(&mut v, be(&d[2..6]), 1 << 31, 1000, true);
                    put(&mut v, "pm2_5_ug_m3", pm);
                    return Some(("govee_h5106", v));
                }
                _ => return None,
            };
            // The H5108 is a thermometer only.
            govee_packed(&mut v, &d[2..6], "", model != "govee_h5108");
            model
        }
        7 if has("H5074") || cid == 0xEC88 => {
            v = govee_le(&d[1..6]);
            "govee_h5074"
        }
        9 if cid == 0xEC88 || has("H5051") || has("H5052") || has("H5071") => {
            v = govee_le(&d[1..6]);
            match () {
                _ if has("H5071") => "govee_h5071",
                _ if has("H5052") => "govee_h5052",
                _ => "govee_h5051",
            }
        }
        9 if has("H5178") || has("B5178") || cid == 0x0001 => {
            let suffix = match d[2] {
                0 => "",
                1 => "_2",
                _ => return None,
            };
            govee_packed(&mut v, &d[3..7], suffix, true);
            "govee_h5178"
        }
        9 if has("H5179") || cid == 0x8801 => {
            v = govee_le(&d[4..9]);
            "govee_h5179"
        }
        14 if has("H5181") || [63585, 14474, 59970, 43682, 53579].contains(&cid) => {
            govee_probe(&mut v, d, 8, 1, None);
            "govee_h5181"
        }
        14 if has("H5183") || [26589, 57391, 63391].contains(&cid) => {
            govee_probe(&mut v, d, 8, 1, None);
            "govee_h5183"
        }
        17 if has("H5182") || cid == 10032 => {
            govee_probe(&mut v, d, 8, 1, None);
            govee_probe(&mut v, d, 13, 2, None);
            "govee_h5182"
        }
        17 if has("H5184") || cid == 6966 => {
            let n = match d[6] {
                1 | 65 | 129 | 193 => 1,
                2 | 66 | 130 | 194 => 3,
                _ => return None,
            };
            govee_probe(&mut v, d, 8, n, None);
            govee_probe(&mut v, d, 13, n + 1, None);
            "govee_h5184"
        }
        20 if has("H5185") || [18994, 818, 19506].contains(&cid) => {
            govee_probe(&mut v, d, 8, 1, None);
            govee_probe(&mut v, d, 14, 2, None);
            "govee_h5185"
        }
        20 if has("H5191") || cid == 44131 => {
            govee_probe(&mut v, d, 8, 1, None);
            put(&mut v, "ambient_c", i16::from_be_bytes([d[14], d[15]]) as f64 / 100.0);
            "govee_h5191"
        }
        20 if has("H5198") || cid == 12322 => {
            let n = match d[6] {
                1 | 65 | 129 | 193 => 1,
                2 | 66 | 130 | 194 => 3,
                _ => return None,
            };
            govee_probe(&mut v, d, 8, n, Some(12));
            govee_probe(&mut v, d, 14, n + 1, Some(18));
            "govee_h5198"
        }
        _ => return None,
    };
    Some((model, v))
}

// --- Inkbird (no company id: the data starts at M[0]) ---

/// The 18-byte models (IBS-P02B pool thermometer, ITH-11-B, ITH-13-B, ITH-21-B, and unnamed
/// ones with company 0x2449 and three zero bytes at the end): temperature M[6..8] (LE /10),
/// humidity M[8..10] (/10, 0 = none), battery M[10]. The P02B adds M[11] bit 0 display unit
/// (1 = °F) and M[13] bit 4 battery low.
fn inkbird_18(a: &Adv) -> Option<(&'static str, Values)> {
    const NAMES: &[(&str, &str)] = &[
        ("ibs-p02b", "inkbird_ibs_p02b"),
        ("ith-11-b", "inkbird_ith_11_b"),
        ("ith-13-b", "inkbird_ith_13_b"),
        ("ith-21-b", "inkbird_ith_21_b"),
    ];
    let name = a.name.unwrap_or("").to_ascii_lowercase();
    let m = mfg(a).filter(|m| m.len() == 18)?;
    let model = match NAMES.iter().find(|n| n.0 == name) {
        Some(n) => n.1,
        None if m[..2] == [0x49, 0x24] && m[15..] == [0, 0, 0] => "inkbird",
        None => return None,
    };
    let h = le16(&m, 8) as f64 / 10.0;
    if h > 100.0 || m[10] > 100 && model != "inkbird_ibs_p02b" {
        return None;
    }
    let mut v = Values::new();
    put(&mut v, "temperature_c", le16(&m, 6) as i16 as f64 / 10.0);
    if h != 0.0 {
        put(&mut v, "humidity", h);
    }
    if model == "inkbird_ibs_p02b" {
        put(&mut v, "battery_pct", m[10] as i8);
        put(&mut v, "battery_low", m[13] & 0x10 != 0);
        put(&mut v, "display_unit", if m[11] & 1 != 0 { "F" } else { "C" });
    } else {
        put(&mut v, "battery_pct", m[10]);
    }
    Some((model, v))
}

/// IAM-T2 air monitor, company 0x3254, 17 bytes starting 54 32 00 62 (its MAC, skipped): status
/// M[9] (bit 1 = °F), temperature M[10..12] (s16 BE /10), humidity M[12..14] (BE /10), CO2
/// M[14..16] (BE ppm). The battery byte's meaning is not known, so it is not shown.
fn inkbird_iam_t2(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() == 17 && m[..4] == [0x54, 0x32, 0x00, 0x62])?;
    let raw = i16::from_be_bytes([m[10], m[11]]) as f64 / 10.0;
    let t = if m[9] & 2 != 0 { (raw - 32.0) * 5.0 / 9.0 } else { raw };
    let h = be(&m[12..14]) as f64 / 10.0;
    let co2 = be(&m[14..16]);
    if h > 100.0 || t.abs() > 200.0 || co2 > 40000 {
        return None;
    }
    let mut v = Values::new();
    put(&mut v, "temperature_c", (t * 100.0).round() / 100.0);
    put(&mut v, "humidity", h);
    put(&mut v, "co2_ppm", co2);
    Some(("inkbird_iam_t2", v))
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

/// iBBQ probes (iBBQ-1, IBT-2X, IBT-4X, IBT-6XS, Tenergy Solis-6): 00 00 00 00 (01 00 00 00 on
/// some IBT-2X), MAC M[4..10] (skipped), then 1/2/4/6 probes (LE /10 °C, high byte ff = unplugged).
/// The device name gates it: the advert's own address is not passed in to check against M[4..10].
fn inkbird_ibbq(a: &Adv) -> Option<(&'static str, Values)> {
    if !named(a, "iBBQ") && !named(a, "xBBQ") {
        return None;
    }
    let m = mfg(a)?;
    let model = match (m.len(), m.get(..4)?) {
        (12, [0, 0, 0, 0]) => "inkbird_ibbq_1",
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

// --- Victron Energy instant readout (manufacturer 0x02E1) ---

/// Always AES-CTR encrypted with a per-device key. Plaintext header: M[2] = 0x10, product id
/// M[4..6] (LE), record type M[6], nonce M[7..9] (LE), the key's first byte M[9]; the record
/// follows. Without the owner's key (or with another one) only the header is shown.
fn victron(a: &Adv) -> Option<(&'static str, Values)> {
    let m = mfg(a).filter(|m| m.len() >= 20 && m[..3] == [0xE1, 0x02, 0x10])?;
    let model = match m[6] {
        0x01 => "victron_solar_charger",
        0x02 => "victron_battery_monitor",
        0x03 => "victron_inverter",
        0x04 => "victron_dc_dc_converter",
        0x05 => "victron_smart_lithium",
        0x08 => "victron_ac_charger",
        0x09 => "victron_battery_protect",
        0x0A => "victron_lynx_smart_bms",
        0x0B => "victron_multi_rs",
        0x0C => "victron_ve_bus",
        0x0D => "victron_dc_energy_meter",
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
// shortcut: the Multi RS calls 247 "auto equalize" and 249 "load detect"; split per record type
// if its users ask.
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
        8 => "passthru".into(),
        9 => "inverting".into(),
        10 => "assisting".into(),
        11 => "power supply".into(),
        244 => "sustain".into(),
        245 => "starting up".into(),
        246 => "repeated absorption".into(),
        247 => "recondition".into(),
        248 => "battery safe".into(),
        249 => "active".into(),
        250 => "blocked".into(),
        251 => "test".into(),
        252 => "external control".into(),
        _ => s.into(),
    }
}

/// Battery temperature in whole degrees from -40, 0x7F not available.
fn victron_temp(v: &mut Values, t: Option<u64>) {
    if let Some(t) = t.filter(|&t| t != 0x7F) {
        put(v, "temperature_c", t as i64 - 40);
    }
}

/// Which AC input a Multi RS or VE.Bus device runs from.
fn victron_ac_in(i: u64) -> &'static str {
    ["AC in 1", "AC in 2", "not connected"][i as usize]
}

fn victron_balancer(b: u64) -> Value {
    match b {
        0 => "unknown".into(),
        1 => "balanced".into(),
        2 => "balancing".into(),
        3 => "imbalance".into(),
        _ => b.into(),
    }
}

/// What a DC energy meter measures: negative types are sources, positive ones loads.
fn victron_meter(t: i16) -> Value {
    match t {
        -9 => "solar charger".into(),
        -8 => "wind charger".into(),
        -7 => "shaft generator".into(),
        -6 => "alternator".into(),
        -5 => "fuel cell".into(),
        -4 => "water generator".into(),
        -3 => "DC-DC charger".into(),
        -2 => "AC charger".into(),
        -1 => "generic source".into(),
        1 => "generic load".into(),
        2 => "electric drive".into(),
        3 => "fridge".into(),
        4 => "water pump".into(),
        5 => "bilge pump".into(),
        6 => "DC system".into(),
        7 => "inverter".into(),
        8 => "water heater".into(),
        _ => t.into(),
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
        // The DC energy meter shares the battery monitor's voltage, alarm, aux input and current;
        // its first field is the meter type, and it has no midpoint input.
        0x02 | 0x0D => {
            let (volt, amp) = if ty == 0x02 {
                f(v, 0, 16, false, 1.0, "time_to_go_min");
                ("battery_voltage_v", "battery_current_a")
            } else {
                if let Some(t) = raw(0, 16) {
                    put(v, "meter_type", victron_meter(t as u16 as i16));
                }
                ("voltage_v", "current_a")
            };
            f(v, 16, 16, true, 0.01, volt);
            // Aux input 0: starter voltage, 1: midpoint voltage, 2: temperature (0.01 K), 3: none.
            match raw(64, 2) {
                Some(0) => f(v, 48, 16, true, 0.01, "starter_voltage_v"),
                Some(1) if ty == 0x02 => f(v, 48, 16, false, 0.01, "midpoint_voltage_v"),
                Some(2) => {
                    if let Some(t) = raw(48, 16).filter(|&t| t != 0xFFFF) {
                        put(v, "temperature_c", ((t as f64 - 27315.0).round()) / 100.0);
                    }
                }
                _ => {}
            }
            // The 22-bit current's NA value is all ones.
            if raw(66, 22).is_some_and(|r| r != 0x3F_FFFF) {
                f(v, 66, 22, true, 0.001, amp);
            }
            if ty == 0x02 {
                f(v, 88, 20, false, -0.1, "consumed_ah");
                f(v, 108, 10, false, 0.1, "battery_pct");
            }
        }
        0x03 => {
            f(v, 24, 16, true, 0.01, "battery_voltage_v");
            f(v, 40, 16, false, 1.0, "ac_power_va");
            f(v, 56, 15, false, 0.01, "ac_voltage_v");
            f(v, 71, 11, false, 0.1, "ac_current_a");
        }
        0x05 => {
            for (at, n, k) in [(0, 32, "bms_flags"), (32, 16, "error_flags")] {
                if let Some(r) = raw(at, n) {
                    put(v, k, r);
                }
            }
            // 0 is below 2.61 V, 0x7E above 3.85 V, 0x7F not available.
            // shortcut: out-of-range cells are left out, add a range flag if anyone needs them.
            for n in 0..8 {
                if let Some(c) = raw(48 + 7 * n, 7).filter(|c| (1..0x7E).contains(c)) {
                    put(v, &format!("cell_{}_voltage_v", n + 1), (260 + c) as f64 / 100.0);
                }
            }
            f(v, 104, 12, false, 0.01, "battery_voltage_v");
            if let Some(b) = raw(116, 4).filter(|&b| b != 0xF) {
                put(v, "balancer", victron_balancer(b));
            }
            victron_temp(v, raw(120, 7));
        }
        0x0A => {
            if let Some(e) = raw(0, 8) {
                put(v, "error_flags", e);
            }
            f(v, 8, 16, false, 1.0, "time_to_go_min");
            f(v, 24, 16, true, 0.01, "battery_voltage_v");
            f(v, 40, 16, true, 0.1, "battery_current_a");
            for (at, n, k) in [(56, 16, "io_status"), (72, 18, "alarm_flags")] {
                if let Some(r) = raw(at, n) {
                    put(v, k, r);
                }
            }
            f(v, 90, 10, false, 0.1, "battery_pct");
            // Counted up from zero here, where the battery monitor sends it negative.
            f(v, 100, 20, false, 0.1, "consumed_ah");
            victron_temp(v, raw(120, 7));
        }
        // Multi RS and VE.Bus: battery current and voltage, then the active AC input and its
        // power; the Multi RS's powers are 16 bits, VE.Bus's 19.
        0x0B | 0x0C => {
            f(v, 16, 16, true, 0.1, "battery_current_a");
            f(v, 32, 14, false, 0.01, "battery_voltage_v");
            if let Some(i) = raw(46, 2).filter(|&i| i != 3) {
                put(v, "ac_in", victron_ac_in(i));
            }
            let n = if ty == 0x0B { 16 } else { 19 };
            f(v, 48, n, true, 1.0, "ac_in_power_w");
            f(v, 48 + n, n, true, 1.0, "ac_out_power_w");
            if ty == 0x0B {
                f(v, 80, 16, false, 1.0, "pv_power_w");
                f(v, 96, 16, false, 0.01, "yield_today_kwh");
            } else {
                if let Some(a) = raw(86, 2).filter(|&a| a != 3) {
                    put(v, "alarm", ["none", "warning", "alarm"][a as usize]);
                }
                victron_temp(v, raw(88, 7));
                f(v, 95, 7, false, 1.0, "battery_pct");
            }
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
            victron_temp(v, raw(88, 7));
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
    // Device state and error code: 8 bits each, first. The battery monitor, Smart Lithium, Lynx
    // BMS and DC energy meter have neither, the inverter its alarm in the error code's place, and
    // the Battery Protect its output state between them.
    let (state, err_at) = match ty {
        0x02 | 0x05 | 0x0A | 0x0D => (false, None),
        0x03 => (true, None),
        0x09 => (true, Some(16)),
        _ => (true, Some(8)),
    };
    if let Some(s) = raw(0, 8).filter(|&s| state && s != 0xFF) {
        put(v, "state", victron_state(s));
    }
    if let Some(o) = raw(8, 8).filter(|&o| ty == 0x09 && o != 0xFF) {
        put(v, "output_on", o == 1);
    }
    if let Some(e) = err_at.and_then(|at| raw(at, 8)).filter(|&e| e != 0xFF) {
        put(v, "error_code", e);
    }
    let alarm = match ty {
        0x02 | 0x0D => Some(32),
        0x03 => Some(8),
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

    /// govee-ble's H5121 motion and H5123 window adverts, and one with a broken CRC.
    #[test]
    fn govee_security_sensors() {
        let r = ok("GV5121195A", "88ef59940000f0b91937ae50b6372c866ac2f3d061e717c02cef", "");
        assert_eq!(r, ("govee_h5121", json!({"battery_pct": 100, "motion": true})));
        let r = ok("GV51230B3D", "88ef3dec0000de4377d55e55f991496e36bdc67f8b2c27067497", "");
        assert_eq!(r, ("govee_h5123", json!({"battery_pct": 100, "open": true})));
        let r = ok("GV51230B3D", "88ef3dec000159db6bd9bed7aff72a26aa4bd72dfa94573e5be9", "");
        assert_eq!(r.1["open"], false);
        assert!(dec("GV5121195A", "88ef59940000f0b91937ae50b6372c866ac2f3d061e717c00000", "").is_none());
    }

    /// Adverts from govee-ble's tests (company id first, little-endian).
    #[test]
    fn govee_library_vectors() {
        let intelli = "4c000215494e54454c4c495f524f434b535f48575075f2ff0c";
        let cases = [
            ("", "88ec00ba0af90f63020101".to_string(), "govee_h5051",
                json!({"temperature_c": 27.46, "humidity": 40.89, "battery_pct": 99})),
            ("GVH5075_2762", format!("88ec000341c26400{intelli}"), "govee_h5075",
                json!({"temperature_c": 21.3, "humidity": 44.2, "battery_pct": 100})),
            ("Govee_ABCD", "88ec00034db26400".to_string(), "govee_h5072_h5075",
                json!({"temperature_c": 21.6, "humidity": 49.8, "battery_pct": 100})),
            ("GVH5103_5A4E", format!("0100010103513e64{intelli}"), "govee_h5103",
                json!({"temperature_c": 21.7, "humidity": 40.6, "battery_pct": 100})),
            ("GVH5110_2EC8", "01000101038efe64".to_string(), "govee_h5110",
                json!({"temperature_c": 23.3, "humidity": 21.4, "battery_pct": 100})),
            ("GVH51275E3F", "0388ec0001010111".to_string(), "govee_h5127", json!({"present": true, "motion": true})),
            ("B51782BC8", "0100010101002af7640003".to_string(), "govee_h5178",
                json!({"temperature_c_2": 1.0, "humidity_2": 99.9, "battery_pct_2": 100})),
            ("Govee_H5179_3CD5", "0188ec0001010a0aa40664".to_string(), "govee_h5179",
                json!({"temperature_c": 25.7, "humidity": 17.0, "battery_pct": 100})),
            ("GV5112AC3D", "01000101033d70640041".to_string(), "govee_h5112",
                json!({"temperature_c": 21.2, "humidity": 33.6, "battery_pct": 100})),
            ("GVH5181_2EC8", format!("8a38d801000101e4018608981d100000{intelli}"), "govee_h5181",
                json!({"temperature_c": 22.0, "alarm_c": 74.4})),
            ("", format!("30276301000101e40101ffff120301ffff0000{intelli}"), "govee_h5182",
                json!({"alarm_c": 46.11, "alarm_c_2": 0.0})),
            ("GVH5183_2EC8", format!("ddb7ef01000101e401800834ffff0000{intelli}"), "govee_h5183",
                json!({"temperature_c": 21.0})),
            ("GVH5184_XXXX", "361b2001000101e402860bb8ffff860b54ffff".to_string(), "govee_h5184",
                json!({"temperature_c_3": 30.0, "temperature_c_4": 29.0})),
            ("GVH5185_2EC8", format!("324a8701000101e4c1660834ffffffff0834ffffffff{intelli}"), "govee_h5185",
                json!({"temperature_c": 21.0, "temperature_c_2": 21.0})),
            ("GVH5191_AC3D", "63ac83010001014c5d040fa01324ffff0af0ffffffff".to_string(), "govee_h5191",
                json!({"temperature_c": 40.0, "alarm_c": 49.0, "ambient_c": 28.0})),
            ("", "22306c01000101a4c20f0e10ffffffff08fcffffffff".to_string(), "govee_h5198",
                json!({"temperature_c_3": 36.0, "temperature_c_4": 23.0})),
        ];
        for (name, mfg, model, want) in cases {
            assert_eq!(ok(name, &mfg, ""), (model, want), "{name} {mfg}");
        }
        // Unknown probe numbers.
        assert!(dec("GV5112AC3D", "01000101034928640099", "").is_none());
        assert!(dec("", "22306c01000101a3d40f0bb8ffffffff0960ffffffff", "").is_none());
    }

    /// Adverts from inkbird-ble's tests.
    #[test]
    fn inkbird_ith_and_iam_t2() {
        let r = ok("ITH-21-B", "492407110098d80013026401900400000000", "");
        let want = json!({"temperature_c": 21.6, "humidity": 53.1, "battery_pct": 100});
        assert_eq!(r, ("inkbird_ith_21_b", want));
        let r = ok("ITH-11-B", "49240812005efeff48036400640800000000", "");
        assert_eq!((r.0, &r.1["temperature_c"], &r.1["humidity"]), ("inkbird_ith_11_b", &json!(-0.2), &json!(84.0)));
        // Humidity out of range: a corrupt advert.
        assert!(dec("ITH-11-B", "49240812005e0000ffff6400640800000000", "").is_none());
        let r = ok("Ink@IAM-T2", "5432006200a13e29bed4011a0227026791", "");
        let want = json!({"temperature_c": 28.2, "humidity": 55.1, "co2_ppm": 615});
        assert_eq!(r, ("inkbird_iam_t2", want));
        assert!(dec("", "5432006300a13e29bed4011a0227026791", "").is_none());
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
                    "light_level": 1, "battery_pct": 60})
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
                json!({"open": false, "motion": true, "light": true, "button_count": 0, "battery_pct": 92})
            )
        );
        let (_, v) = ok("", "", "6480d7020000000000");
        assert_eq!(
            v,
            json!({"open": true, "motion": false, "light": false, "button_count": 0, "battery_pct": 87})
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
        let r = crate::ble_sensors::decode_keyed(&[], &[(0x02E1, &m[..])], None, k).unwrap();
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

    /// Adverts, keys and expected values from victron-ble's tests.
    #[test]
    fn victron_dc_meter_multi_rs_ve_bus() {
        let r = victron_keyed(
            "100289a30d787fafde83ccec982199fd815286",
            "aff4d0995b7d1e176c0c33ecb9e70dcd",
        );
        let want = json!({"product_id": "A389", "record_type": 13, "meter_type": "DC-DC charger",
            "voltage_v": 12.52, "alarm_reason": 0, "starter_voltage_v": -0.01, "current_a": 0.0});
        assert_eq!(r, ("victron_dc_energy_meter", want));
        let r = victron_keyed(
            "100043a40bf4e434af0e46c3b8eb68e08e616993f70c",
            "346c410e8c824dd723c0f5b13b9eabc8",
        );
        let want = json!({"product_id": "A443", "record_type": 11, "state": "inverting",
            "error_code": 0, "battery_current_a": -12.8, "battery_voltage_v": 51.71,
            "ac_in": "not connected", "ac_in_power_w": 0.0, "ac_out_power_w": 722.0,
            "pv_power_w": 0.0, "yield_today_kwh": 5.32});
        assert_eq!(r, ("victron_multi_rs", want));
        let r = victron_keyed(
            "100380270c1252dad26f0b8eb39162074d140df410",
            "da3f5fa2860cb1cf86ba7a6d1d16b9dd",
        );
        let want = json!({"product_id": "2780", "record_type": 12, "state": "float",
            "error_code": 0, "alarm": "none", "battery_voltage_v": 14.45,
            "battery_current_a": 23.2, "ac_in": "AC in 1", "ac_in_power_w": 1459.0,
            "ac_out_power_w": 1046.0, "temperature_c": 32});
        assert_eq!(r, ("victron_ve_bus", want));
    }

    /// A decrypted record of type `ty` read on its own.
    fn victron_plain(ty: u8, rec: &str) -> Value {
        let mut v = super::Values::new();
        super::victron_record(&mut v, ty, &bytes(rec));
        Value::Object(v)
    }

    /// Smart Lithium and Lynx Smart BMS: decrypted records and values from victron-ble's
    /// tests; the inverter (no published record) built from its layout: inverting, 12.80 V,
    /// 250 VA, 230.00 V, 1.1 A.
    #[test]
    fn victron_smart_lithium_lynx_inverter() {
        let want = json!({"bms_flags": 100663296, "error_flags": 0, "cell_1_voltage_v": 3.31,
            "cell_2_voltage_v": 3.31, "cell_3_voltage_v": 3.31, "cell_4_voltage_v": 3.31,
            "battery_voltage_v": 13.24, "balancer": "imbalance", "temperature_c": 13});
        assert_eq!(victron_plain(5, "000000060000c7e3f1f8ffffff2c35b5"), want);
        let want = json!({"error_flags": 0, "time_to_go_min": 14400.0, "battery_voltage_v": 26.99,
            "battery_current_a": -0.6, "io_status": 5525, "alarm_flags": 5205, "battery_pct": 99.5,
            "consumed_ah": 4.4});
        assert_eq!(victron_plain(0x0A, "0040388b0afaff951555148ccf0200ff"), want);
        let want = json!({"state": "inverting", "alarm_reason": 0, "battery_voltage_v": 12.8,
            "ac_power_va": 250.0, "ac_voltage_v": 230.0, "ac_current_a": 1.1});
        assert_eq!(victron_plain(3, "0900000005fa00d8d90500"), want);
    }

    #[test]
    fn unknown_payloads() {
        assert!(dec("", "", "").is_none());
        assert!(dec("", "ffff0102030405", "").is_none());
        assert!(dec("Unknown", "0100010103590e64", "").is_none());
        assert!(dec("", "", "ff0064").is_none());
    }
}
