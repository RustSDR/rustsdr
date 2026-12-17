//! Data records (EN 13757-3 coding as profiled by OMS): DIF/DIFE, VIF/VIFE, the data, and one
//! line of text per record. docs/specs/wmbus-application.md §5 and §6.1.

use super::app::{device_type, manufacturer};
use crate::hex;
use serde_json::{Map, Value, json};

/// Duration units of the nn bits: seconds, minutes, hours, days.
const T: [&str; 4] = ["s", "min", "h", "days"];
/// Duration units of the pp bits (FD 0x68–0x6F): hours, days, months, years.
const P: [&str; 4] = ["h", "days", "months", "years"];

#[derive(Clone, Copy)]
enum Unit {
    Wh,
    J,
    W,
    Jh,
    Fixed(&'static str),
}

#[derive(Clone, Copy)]
enum Kind {
    /// Data × 10^exp in the unit.
    Num(Unit, i32),
    Count,
    Dur(&'static str),
    /// Type G, F, J or I by length.
    Date,
    /// Number or text (identifiers, versions): BCD keeps its digits.
    Id,
    /// Bit fields.
    Hex,
    /// Never shown: access codes, passwords, keys.
    Secret(&'static str),
    Medium,
    Maker,
    Ident,
    Raw,
}
use Kind::*;
use Unit::*;

fn primary(v: u8) -> (String, Kind) {
    let (n, nn) = ((v & 7) as i32, (v & 3) as i32);
    let t = T[nn as usize];
    let (l, k) = match v {
        0x00..=0x07 => ("Energy", Num(Wh, n - 3)),
        0x08..=0x0F => ("Energy", Num(J, n)),
        0x10..=0x17 => ("Volume", Num(Fixed("m³"), n - 6)),
        0x18..=0x1F => ("Mass", Num(Fixed("kg"), n - 3)),
        0x20..=0x23 => ("On time", Dur(t)),
        0x24..=0x27 => ("Operating time", Dur(t)),
        0x28..=0x2F => ("Power", Num(W, n - 3)),
        0x30..=0x37 => ("Power", Num(Jh, n)),
        0x38..=0x3F => ("Volume flow", Num(Fixed("m³/h"), n - 6)),
        0x40..=0x47 => ("Volume flow", Num(Fixed("m³/min"), n - 7)),
        0x48..=0x4F => ("Volume flow", Num(Fixed("m³/s"), n - 9)),
        0x50..=0x57 => ("Mass flow", Num(Fixed("kg/h"), n - 3)),
        0x58..=0x5B => ("Flow temperature", Num(Fixed("°C"), nn - 3)),
        0x5C..=0x5F => ("Return temperature", Num(Fixed("°C"), nn - 3)),
        0x60..=0x63 => ("Temperature difference", Num(Fixed("K"), nn - 3)),
        0x64..=0x67 => ("External temperature", Num(Fixed("°C"), nn - 3)),
        0x68..=0x6B => ("Pressure", Num(Fixed("bar"), nn - 3)),
        0x6C => ("Date", Date),
        0x6D => ("Date and time", Date),
        0x6E => ("Heat cost units", Num(Fixed(""), 0)),
        0x70..=0x73 => ("Averaging duration", Dur(t)),
        0x74..=0x77 => ("Actuality duration", Dur(t)),
        0x78 => ("Fabrication number", Id),
        0x79 => ("Identification", Ident),
        0x7A => ("Bus address", Count),
        _ => return (format!("Reserved VIF 0x{v:02X}"), Raw),
    };
    (l.into(), k)
}

/// First extension table (VIF 0xFB, then this code).
fn fb(c: u8) -> (String, Kind) {
    let (n, nn) = ((c & 1) as i32, (c & 3) as i32);
    let (l, k) = match c {
        0x00..=0x01 => ("Energy", Num(Wh, n + 5)),
        0x02..=0x03 => ("Reactive energy", Num(Fixed("kvarh"), n)),
        0x08..=0x09 => ("Energy", Num(J, n + 8)),
        0x0C..=0x0F => ("Energy", Num(Fixed("Mcal"), nn - 1)),
        0x10..=0x11 => ("Volume", Num(Fixed("m³"), n + 2)),
        0x14..=0x17 => ("Reactive power", Num(Fixed("kvar"), nn - 3)),
        0x18..=0x19 => ("Mass", Num(Fixed("t"), n + 2)),
        0x1A..=0x1B => ("Relative humidity", Num(Fixed("%"), n - 1)),
        0x21 => ("Volume", Num(Fixed("ft³"), -1)),
        0x22 => ("Volume", Num(Fixed("US gal"), -1)),
        0x23 => ("Volume", Num(Fixed("US gal"), 0)),
        0x24 => ("Volume flow", Num(Fixed("US gal/min"), -3)),
        0x25 => ("Volume flow", Num(Fixed("US gal/min"), 0)),
        0x26 => ("Volume flow", Num(Fixed("US gal/h"), 0)),
        0x28..=0x29 => ("Power", Num(W, n + 5)),
        0x2A => ("Phase angle U-U", Num(Fixed("°"), -1)),
        0x2B => ("Phase angle U-I", Num(Fixed("°"), -1)),
        0x2C..=0x2F => ("Frequency", Num(Fixed("Hz"), nn - 3)),
        0x30..=0x31 => ("Power", Num(Jh, n + 8)),
        0x58..=0x5B => ("Flow temperature", Num(Fixed("°F"), nn - 3)),
        0x5C..=0x5F => ("Return temperature", Num(Fixed("°F"), nn - 3)),
        0x60..=0x63 => ("Temperature difference", Num(Fixed("°F"), nn - 3)),
        0x64..=0x67 => ("External temperature", Num(Fixed("°F"), nn - 3)),
        0x70..=0x73 => ("Cold/warm temperature limit", Num(Fixed("°F"), nn - 3)),
        0x74..=0x77 => ("Cold/warm temperature limit", Num(Fixed("°C"), nn - 3)),
        0x78..=0x7F => ("Cumulative count of max power", Num(W, (c & 7) as i32 - 3)),
        _ => return (format!("Extension FB 0x{c:02X}"), Raw),
    };
    (l.into(), k)
}

/// Second extension table (VIF 0xFD, then this code).
fn fd(c: u8) -> (String, Kind) {
    let (n, nn) = ((c & 1) as usize, (c & 3) as usize);
    let (l, k) = match c {
        0x00..=0x03 => ("Credit", Num(Fixed("currency units"), nn as i32 - 3)),
        0x04..=0x07 => ("Debit", Num(Fixed("currency units"), nn as i32 - 3)),
        0x08 => ("Access number", Count),
        0x09 => ("Medium", Medium),
        0x0A => ("Manufacturer", Maker),
        0x0B => ("Parameter set identification", Id),
        0x0C => ("Model / version", Id),
        0x0D => ("Hardware version", Id),
        0x0E => ("Firmware version", Id),
        0x0F => ("Software version", Id),
        0x10 => ("Customer location", Id),
        0x11 => ("Customer", Id),
        0x12 => ("Access code user", Secret("(access code present)")),
        0x13 => ("Access code operator", Secret("(access code present)")),
        0x14 => (
            "Access code system operator",
            Secret("(access code present)"),
        ),
        0x15 => ("Access code developer", Secret("(access code present)")),
        0x16 => ("Password", Secret("(password present)")),
        0x17 => ("Error flags", Hex),
        0x18 => ("Error mask", Hex),
        0x19 => ("Security key", Secret("(present)")),
        0x1A => ("Digital output", Hex),
        0x1B => ("Digital input", Hex),
        0x1C => ("Baud rate", Num(Fixed("baud"), 0)),
        0x1D => ("Response delay time", Num(Fixed("bit times"), 0)),
        0x1E => ("Retry", Count),
        0x1F => ("Disconnector control state", Hex),
        0x20 => ("First storage number for cyclic storage", Count),
        0x21 => ("Last storage number for cyclic storage", Count),
        0x22 => ("Size of storage block", Count),
        0x23 => ("Descriptor for tariff and subunit", Hex),
        0x24..=0x27 => ("Storage interval", Dur(T[nn])),
        0x28 => ("Storage interval", Dur("months")),
        0x29 => ("Storage interval", Dur("years")),
        0x2A => ("Operator-specific data", Raw),
        0x2C..=0x2F => ("Duration since last readout", Dur(T[nn])),
        0x30 => ("Start of tariff", Date),
        0x31..=0x33 => ("Duration of tariff", Dur(T[nn])),
        0x34..=0x37 => ("Period of tariff", Dur(T[nn])),
        0x38 => ("Period of tariff", Dur("months")),
        0x39 => ("Period of tariff", Dur("years")),
        0x3A => ("Dimensionless", Num(Fixed(""), 0)),
        0x3C..=0x3D => ("Period of nominal transmission", Dur(T[n])),
        0x40..=0x4F => ("Voltage", Num(Fixed("V"), (c & 15) as i32 - 9)),
        0x50..=0x5F => ("Current", Num(Fixed("A"), (c & 15) as i32 - 12)),
        0x60 => ("Reset counter", Count),
        0x61 => ("Cumulation counter", Count),
        0x62 => ("Control signal", Hex),
        0x63 => ("Day of week", Count),
        0x64 => ("Week number", Count),
        0x65 => ("Time point of day change", Count),
        0x66 => ("State of parameter activation", Hex),
        0x67 => ("Special supplier information", Hex),
        0x68..=0x6B => ("Duration since last cumulation", Dur(P[nn])),
        0x6C..=0x6F => ("Operating time battery", Dur(P[nn])),
        0x70 => ("Date and time of battery change", Date),
        0x71 => ("Reception level", Num(Fixed("dBm"), 0)),
        0x74 => ("Remaining battery lifetime", Dur("days")),
        // Unverified meanings (spec §5.4).
        0x75 => ("Number of times the meter was stopped", Count),
        0x76 => ("Manufacturer-specific protocol data", Raw),
        _ => return (format!("Extension FD 0x{c:02X}"), Raw),
    };
    (l.into(), k)
}

/// Third-level table "FD FD xx" (OMS Annex B).
fn fdfd(c: u8) -> (String, Kind) {
    let n = (c & 1) as i32;
    const PARTICLES: [&str; 4] = [
        "Particles",
        "Particles PM1",
        "Particles PM2.5",
        "Particles PM10",
    ];
    const COUNTS: [&str; 9] = [
        "Removals",
        "Test-button presses",
        "Alarms",
        "Mute presses",
        "Obstacle detections",
        "Smoke entry blocked",
        "Smoke chamber defects",
        "Self-test failures",
        "Sounder defects",
    ];
    const STATUS: [&str; 5] = [
        "Pressure sensor status",
        "Smoke alarm status",
        "CO alarm status",
        "Heat alarm status",
        "Door/window status",
    ];
    let (l, k) = match c {
        0x00 => ("Currently selected application", Hex),
        0x02 => ("Remaining battery lifetime", Dur("months")),
        0x10..=0x11 => ("CO₂ content", Num(Fixed("ppm"), n)),
        0x12..=0x13 => ("CO content", Num(Fixed("ppm"), n)),
        0x14..=0x15 => ("Volatile organic compounds", Num(Fixed("ppb"), n)),
        0x16 => ("Volatile organic compounds", Num(Fixed("µg/m³"), 0)),
        0x17..=0x1A => (PARTICLES[c as usize - 0x17], Num(Fixed("µg/m³"), 0)),
        0x1B..=0x1E => (PARTICLES[c as usize - 0x1B], Num(Fixed("×10⁵/m³"), 0)),
        0x1F => ("Illuminance", Num(Fixed("lx"), 0)),
        0x20 => ("Luminous intensity", Num(Fixed("cd"), 0)),
        0x21 => ("Radiant flux density", Num(Fixed("W/m²"), 0)),
        0x22 => ("Wind speed", Num(Fixed("m/s"), 0)),
        0x23 => ("Rainfall", Num(Fixed("l/m²"), 0)),
        0x24 => ("Sound level", Num(Fixed("dB(A)"), 0)),
        0x25 => ("Turbidity", Num(Fixed("FNU"), 0)),
        0x27 => ("pH", Num(Fixed("pH"), -1)),
        0x2C..=0x34 => (COUNTS[c as usize - 0x2C], Count),
        0x38 => ("Battery status", Num(Fixed("%"), 0)),
        0x39 => ("Smoke chamber contamination", Num(Fixed("%"), 0)),
        0x3A..=0x3B => ("Distance", Num(Fixed("mm"), n)),
        0x3E => ("Moisture level", Num(Fixed("%"), 0)),
        0x40..=0x44 => (STATUS[c as usize - 0x40], Hex),
        _ => return (format!("Extension FD FD 0x{c:02X}"), Raw),
    };
    (l.into(), k)
}

/// Record error codes (VIFE 0x00–0x1F).
fn record_error(c: u8) -> String {
    match c {
        0x00 => "none",
        0x01 => "too many DIFEs",
        0x02 => "storage number not implemented",
        0x03 => "unit number not implemented",
        0x04 => "tariff number not implemented",
        0x05 => "function not implemented",
        0x06 => "data class not implemented",
        0x07 => "data size not implemented",
        0x0B => "too many VIFEs",
        0x0C => "illegal VIF group",
        0x0D => "illegal VIF exponent",
        0x0E => "VIF/DIF mismatch",
        0x0F => "unimplemented action",
        0x15 => "no data available",
        0x16 => "data overflow",
        0x17 => "data underflow",
        0x18 => "data error",
        0x1C => "premature end of record",
        _ => return format!("reserved 0x{c:02X}"),
    }
    .into()
}

enum Data<'a> {
    Empty,
    Int(&'a [u8]),
    Float(f32),
    Bcd(&'a [u8], bool),
    Text(String),
    /// Binary or float LVAR data, shown from the raw bytes.
    Bin,
}

impl Data<'_> {
    /// The integer value (BCD read as decimal); `None` for text, binary, float, empty and invalid BCD.
    fn int(&self, unsigned: bool) -> Option<i128> {
        match self {
            Data::Int(b) => {
                let u = b.iter().rev().fold(0i128, |a, &x| (a << 8) | x as i128);
                let bits = 8 * b.len();
                Some(if !unsigned && u >> (bits - 1) & 1 == 1 {
                    u - (1i128 << bits)
                } else {
                    u
                })
            }
            Data::Bcd(b, neg) => bcd(b).map(|(v, _)| if *neg { -v } else { v }),
            _ => None,
        }
    }
}

/// Packed BCD, least significant byte first: (value, digits). An F in the most significant
/// nibble means negative (spec §5.2; unverified against tens complement).
fn bcd(b: &[u8]) -> Option<(i128, String)> {
    let mut digits = String::new();
    let mut neg = false;
    for (k, n) in b.iter().rev().flat_map(|x| [x >> 4, x & 15]).enumerate() {
        match n {
            0..=9 => digits.push((b'0' + n) as char),
            0xF if k == 0 => neg = true,
            _ => return None,
        }
    }
    let v: i128 = digits.parse().unwrap_or(0);
    Some(if neg {
        (-v, format!("-{digits}"))
    } else {
        (v, digits)
    })
}

/// Bytes as "0x…", most significant first (bit fields).
fn hex_msb(b: &[u8]) -> String {
    format!(
        "0x{}",
        b.iter()
            .rev()
            .map(|x| format!("{x:02X}"))
            .collect::<String>()
    )
}

/// Bytes in transmit order, spaced.
fn spaced(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn year(y: u8, hy: u8) -> u32 {
    match (hy, y) {
        (1.., _) => 1900 + 100 * hy as u32 + y as u32,
        (_, 0..81) => 2000 + y as u32,
        _ => 1900 + y as u32,
    }
}

/// Type G (date).
fn date_g(b: &[u8]) -> String {
    let v = u16::from_le_bytes([b[0], b[1]]);
    let (day, month, y) = (v & 31, v >> 8 & 15, (v >> 5 & 7) | (v >> 12 & 15) << 3);
    if day == 0 || month == 0 || month > 12 || v == 0xFFFF {
        return "date not set".into();
    }
    format!("{}-{month:02}-{day:02}", year(y as u8, 0))
}

/// Type F (date and time).
fn date_f(b: &[u8]) -> String {
    let (min, hour, hy) = (b[0] & 63, b[1] & 31, b[1] >> 5 & 3);
    let (day, month, y) = (b[2] & 31, b[3] & 15, (b[2] >> 5) | (b[3] >> 4) << 3);
    if day == 0 || month == 0 || month > 12 || b.iter().all(|&x| x == 0xFF) {
        return "date not set".into();
    }
    let mut s = format!("{}-{month:02}-{day:02} {hour:02}:{min:02}", year(y, hy));
    if b[1] & 0x80 != 0 {
        s += " summer time";
    }
    if b[0] & 0x80 != 0 {
        s += " (invalid)";
    }
    s
}

fn date(b: &[u8]) -> Option<String> {
    Some(match b.len() {
        2 => date_g(b),
        4 => date_f(b),
        // Types J and I are unverified (spec §5.2).
        3 => format!("{:02}:{:02}:{:02}", b[2] & 31, b[1] & 63, b[0] & 63),
        6 => format!("{} ? ({})", date_f(&b[1..5]), spaced(b)),
        _ => return None,
    })
}

/// Display unit and its power of ten for a value whose 10-log is `mag` (`None` for 0), with
/// resolution 10^`res`: the largest unit whose integer part is not 0 and that needs at most
/// 3 decimals (so "12345.678 MWh", not "12.345678 GWh").
fn pick(u: Unit, mag: Option<i32>, res: Option<i32>) -> (i32, &'static str) {
    let list: &[(i32, &str)] = match u {
        Wh => &[(3, "kWh"), (6, "MWh"), (9, "GWh")],
        J => &[(3, "kJ"), (6, "MJ"), (9, "GJ")],
        W => &[(0, "W"), (3, "kW"), (6, "MW")],
        Jh => &[(3, "kJ/h"), (6, "MJ/h"), (9, "GJ/h")],
        Fixed(s) => return (0, s),
    };
    list.iter()
        .rev()
        .find(|(p, _)| mag.is_some_and(|m| m >= *p) && res.is_none_or(|e| p - e <= 3))
        .copied()
        .unwrap_or(list[0])
}

/// n × 10^s exactly, with -s decimals when s < 0.
fn decimal(n: i128, s: i32) -> String {
    if s >= 0 {
        return n
            .checked_mul(10i128.checked_pow(s as u32).unwrap_or(0))
            .filter(|&v| v != 0 || n == 0)
            .map_or_else(|| format!("{}e{s}", n), |v| v.to_string());
    }
    let d = (-s) as usize;
    let digits = format!("{:0>w$}", n.unsigned_abs(), w = d + 1);
    let (a, b) = digits.split_at(digits.len() - d);
    format!("{}{a}.{b}", if n < 0 { "-" } else { "" })
}

fn float_text(v: f64) -> String {
    format!("{}", (v * 1e6).round() / 1e6)
}

/// What a record's VIFEs add.
struct Mods {
    quals: Vec<String>,
    suffix: String,
    exp: i32,
    add: Option<f64>,
    unsigned: bool,
    mfr: bool,
}

/// The value as (JSON value, unit, text).
fn show(kind: Kind, data: &Data, raw: &[u8], m: &Mods) -> (Value, String, String) {
    let int = data.int(m.unsigned);
    let text = |s: String| (json!(s), String::new(), s);
    if let Secret(t) = kind {
        return (Value::Null, String::new(), t.into());
    }
    if m.mfr {
        return text(format!("(manufacturer-specific): {}", spaced(raw)));
    }
    match (kind, data) {
        (_, Data::Empty) => (Value::Null, String::new(), String::new()),
        (_, Data::Text(t)) => text(t.clone()),
        (Raw, _) => text(spaced(raw)),
        (_, Data::Bcd(..)) if int.is_none() => text(format!("invalid BCD {}", hex_msb(raw))),
        (Num(u, e), _) => {
            let e = e + m.exp;
            let f = match (data, int, m.add) {
                (Data::Float(f), _, a) => *f as f64 + a.unwrap_or(0.0),
                (_, Some(n), Some(a)) => n as f64 + a,
                (_, Some(n), None) => {
                    let mag = (n != 0).then(|| n.unsigned_abs().to_string().len() as i32 - 1 + e);
                    let (p, unit) = pick(u, mag, Some(e));
                    let s = decimal(n, e - p);
                    let unit = format!("{unit}{}", m.suffix);
                    return (
                        json!(s.parse::<f64>().unwrap_or(0.0)),
                        unit.clone(),
                        format!("{s} {unit}"),
                    );
                }
                _ => return text(hex_msb(raw)),
            };
            let v = f * 10f64.powi(e);
            let mag = (v != 0.0 && v.is_finite()).then(|| v.abs().log10().floor() as i32);
            let (p, unit) = pick(u, mag, None);
            let v = v / 10f64.powi(p);
            let unit = format!("{unit}{}", m.suffix);
            (json!(v), unit.clone(), format!("{} {unit}", float_text(v)))
        }
        (Count | Dur(_), _) => {
            let unit = if let Dur(w) = kind { w } else { "" };
            match (data, int) {
                (_, Some(n)) => (json!(n as f64), unit.into(), format!("{n} {unit}")),
                (Data::Float(f), _) => (
                    json!(f),
                    unit.into(),
                    format!("{} {unit}", float_text(*f as f64)),
                ),
                _ => text(hex_msb(raw)),
            }
        }
        (Date, Data::Int(b)) => text(date(b).unwrap_or_else(|| spaced(b))),
        (Medium, Data::Int([t])) => text(device_type(*t).into()),
        (Maker, Data::Int([a, b])) => text(manufacturer(u16::from_le_bytes([*a, *b]))),
        (Ident, Data::Int(b)) if b.len() == 8 => {
            let id = format!("{:02X}{:02X}{:02X}{:02X}", b[3], b[2], b[1], b[0]);
            let m = manufacturer(u16::from_le_bytes([b[4], b[5]]));
            text(format!("{m} {id} v{} {}", b[6], device_type(b[7])))
        }
        (Id | Ident, Data::Bcd(b, _)) => text(bcd(b).map(|x| x.1).unwrap_or_default()),
        (Id | Ident, Data::Int(_)) => {
            let n = data.int(true).unwrap_or(0);
            (json!(n as f64), String::new(), n.to_string())
        }
        (Id | Ident, Data::Float(f)) => (json!(f), String::new(), float_text(*f as f64)),
        _ => text(hex_msb(raw)),
    }
}

/// The records of an application data block, manufacturer data after them, and where the walk
/// had to stop.
#[derive(Default)]
pub struct Walk {
    pub records: Vec<Value>,
    /// Data after DIF 0x0F / 0x1F, and whether more records follow in the next message (0x1F).
    pub mfr: Option<(Vec<u8>, bool)>,
    /// "record parse error at byte N: why" and the bytes from there on.
    pub error: Option<(String, Vec<u8>)>,
}

pub fn walk(a: &[u8]) -> Walk {
    let mut w = Walk::default();
    let mut i = 0;
    while let Some(&dif) = a.get(i) {
        let why = match dif {
            0x2F => {
                i += 1;
                continue;
            }
            0x0F | 0x1F => {
                w.mfr = Some((a[i + 1..].to_vec(), dif == 0x1F));
                break;
            }
            0x7F => "global readout request",
            _ if dif & 0x0F == 0x0F => "reserved DIF",
            _ => match record(a, i) {
                Ok((r, next)) => {
                    w.records.push(r);
                    i = next;
                    continue;
                }
                Err(why) => why,
            },
        };
        w.error = Some((
            format!("record parse error at byte {i}: {why}"),
            a[i..].to_vec(),
        ));
        break;
    }
    w
}

/// One record from `start`: its JSON and where the next one starts.
fn record(a: &[u8], start: usize) -> Result<(Value, usize), &'static str> {
    let byte = |i: usize| a.get(i).copied().ok_or("record runs past the end");
    let mut i = start;
    let dif = byte(i)?;
    i += 1;
    let (mut storage, mut tariff, mut subunit) = ((dif >> 6 & 1) as u64, 0u64, 0u64);
    let mut ext = dif & 0x80 != 0;
    let mut k = 0;
    while ext {
        if k == 10 {
            return Err("more than 10 DIFEs");
        }
        let e = byte(i)?;
        i += 1;
        storage |= ((e & 15) as u64) << (1 + 4 * k);
        tariff |= ((e >> 4 & 3) as u64) << (2 * k);
        subunit |= ((e >> 6 & 1) as u64) << k;
        ext = e & 0x80 != 0;
        k += 1;
    }
    let vif = byte(i)?;
    i += 1;
    let mut vifes = Vec::new();
    let mut ext = vif & 0x80 != 0;
    while ext {
        if vifes.len() == 10 {
            return Err("more than 10 VIFEs");
        }
        let e = byte(i)?;
        i += 1;
        vifes.push(e);
        ext = e & 0x80 != 0;
    }
    let header = &a[start..i];
    // Plain-text unit: a length byte and the characters, last first, after the VIF and its
    // VIFEs (with VIFEs: unverified).
    let mut unit_text = String::new();
    if vif & 0x7F == 0x7C {
        let l = byte(i)? as usize;
        let t = a
            .get(i + 1..i + 1 + l)
            .ok_or("plain-text unit runs past the end")?;
        unit_text = t.iter().rev().map(|&c| c as char).collect();
        i += 1 + l;
    }
    let code = dif & 0x0F;
    let mut take = |n: usize| {
        let b = a.get(i..i + n).ok_or("data runs past the end");
        i += n;
        b
    };
    let (data, raw) = match code {
        0x0D => {
            let l = take(1)?[0];
            let n = match l {
                0x00..=0xBF => l,
                0xC0..=0xCF => l - 0xC0,
                0xD0..=0xDF => l - 0xD0,
                0xE0..=0xEF => l - 0xE0,
                0xF0..=0xFA => l - 0xF0,
                _ => return Err("reserved LVAR"),
            } as usize;
            let b = take(n)?;
            let d = match l {
                0x00..=0xBF => Data::Text(b.iter().rev().map(|&c| c as char).collect()),
                0xC0..=0xDF if n > 0 => Data::Bcd(b, l >= 0xD0),
                _ => Data::Bin,
            };
            (d, b)
        }
        _ => {
            let n = match code {
                0 | 8 => 0,
                1..=4 => code as usize,
                5 => 4,
                6 | 0x0E => 6,
                7 => 8,
                _ => (code - 8) as usize,
            };
            let b = take(n)?;
            let d = match code {
                0 | 8 => Data::Empty,
                5 => Data::Float(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                9..=0x0C | 0x0E => Data::Bcd(b, false),
                _ => Data::Int(b),
            };
            (d, b)
        }
    };

    // What the VIF says, and the VIFEs that follow its code byte(s).
    let first = vifes.first().map(|c| c & 0x7F);
    let (mut label, mut kind, rest, fd_code) = match (vif & 0x7F, first) {
        (0x7E, _) => return Err("readout selection (any VIF)"),
        (0x7B, Some(c)) => {
            let (l, k) = fb(c);
            (l, k, &vifes[1..], None)
        }
        (0x7D, Some(0x7D)) => {
            let (l, k) = fdfd(vifes.get(1).ok_or("FD FD without a code")? & 0x7F);
            (l, k, &vifes[2..], None)
        }
        (0x7D, Some(c)) => {
            let (l, k) = fd(c);
            (l, k, &vifes[1..], Some(c))
        }
        (0x7B | 0x7D, None) => return Err("extension VIF without a code"),
        (0x7C, _) => (String::new(), Num(Fixed(""), 0), &vifes[..], None),
        (0x7F, _) => {
            let t = format!(
                "Manufacturer-specific (VIF {}): {}",
                spaced(&header[header.len() - 1 - vifes.len()..]),
                spaced(raw)
            );
            return Ok((
                rec_json(
                    header,
                    storage,
                    tariff,
                    subunit,
                    dif,
                    "manufacturer-specific",
                    json!(spaced(raw)),
                    "",
                    t,
                    Some(raw),
                ),
                i,
            ));
        }
        (v, _) => {
            let (l, k) = primary(v);
            (l, k, &vifes[..], None)
        }
    };
    let quantity = label.to_lowercase();
    let mut m = Mods {
        quals: Vec::new(),
        suffix: String::new(),
        exp: 0,
        add: None,
        unsigned: false,
        mfr: false,
    };
    if !unit_text.is_empty() {
        m.suffix = unit_text.clone();
    }
    let ul = |b: u8| if b & 8 != 0 { "upper" } else { "lower" };
    let fl = |b: u8| if b & 4 != 0 { "last" } else { "first" };
    let be = |b: u8| if b & 1 != 0 { "end" } else { "begin" };
    let mut comb = false;
    for &e in rest {
        let e = e & 0x7F;
        if comb {
            comb = false;
            match e {
                0x01..=0x03 => m.quals.push(format!("phase L{e}")),
                0x04 => m.quals.push("neutral".into()),
                0x05 => m.quals.push("L1-L2".into()),
                0x06 => m.quals.push("L2-L3".into()),
                0x07 => m.quals.push("L3-L1".into()),
                0x0C => m.quals.push("delta".into()),
                0x10 => m.quals.push("absolute value".into()),
                0x11 => m.unsigned = true,
                _ => m.quals.push(format!("ext 0x{e:02X}")),
            }
            continue;
        }
        match e {
            0x1D if matches!(fd_code, Some(0x17 | 0x1F)) => label += " (standard)",
            0x00..=0x1F => m.quals.push(format!("[error: {}]", record_error(e))),
            0x20..=0x26 => {
                m.suffix +=
                    ["/s", "/min", "/h", "/d", "/week", "/month", "/year"][e as usize - 0x20]
            }
            0x27 => m.suffix += "/rev",
            0x28..=0x29 => m
                .quals
                .push(format!("increment per input pulse on channel {}", e & 1)),
            0x2A..=0x2B => m
                .quals
                .push(format!("increment per output pulse on channel {}", e & 1)),
            0x2C..=0x38 => {
                m.suffix += [
                    "/l", "/m³", "/kg", "/K", "/kWh", "/GJ", "/kW", "/(K·l)", "/V", "/A", "·s",
                    "·s/V", "·s/A",
                ][e as usize - 0x2C]
            }
            0x39 => {
                label = format!("Start of {}", label.to_lowercase());
                kind = Date;
            }
            0x3A => label += " (meter conditions)",
            0x3B => label += " (forward)",
            0x3C => label += " (backward)",
            0x3D => label += " (non-metric units)",
            0x3E => label += " (base conditions)",
            0x3F => label += " (?)",
            0x40 | 0x48 => m.quals.push(format!("{} limit", ul(e))),
            0x41 | 0x49 => {
                m.quals
                    .push(format!("number of exceeds of {} limit", ul(e)));
                kind = Count;
            }
            0x42 | 0x43 | 0x46 | 0x47 | 0x4A | 0x4B | 0x4E | 0x4F => {
                m.quals.push(format!(
                    "date of {} of {} {} limit exceed",
                    be(e),
                    fl(e),
                    ul(e)
                ));
                kind = Date;
            }
            0x50..=0x5F => {
                m.quals
                    .push(format!("duration of {} {} limit exceed", fl(e), ul(e)));
                kind = Dur(T[(e & 3) as usize]);
            }
            0x60..=0x67 => {
                m.quals.push(format!("duration of {}", fl(e)));
                kind = Dur(T[(e & 3) as usize]);
            }
            0x6A | 0x6B | 0x6E | 0x6F => {
                m.quals.push(format!("date of {} of {}", be(e), fl(e)));
                kind = Date;
            }
            0x70..=0x77 => m.exp += (e & 7) as i32 - 6,
            0x78..=0x7B => m.add = Some(10f64.powi((e & 3) as i32 - 3)),
            0x7C => comb = true,
            0x7D => m.exp += 3,
            0x7E => label += " (future)",
            0x7F => {
                m.mfr = true;
                break;
            }
            _ => m.quals.push(format!("VIFE 0x{e:02X}")),
        }
    }
    let function = ["instantaneous", "max", "min", "error"][(dif >> 4 & 3) as usize];
    let mut parts = vec![label];
    if function != "instantaneous" {
        parts.push(if function == "error" {
            "during error".into()
        } else {
            function.into()
        });
    }
    parts.append(&mut m.quals);
    if tariff != 0 {
        parts.push(format!("tariff {tariff}"));
    }
    if subunit != 0 {
        parts.push(format!("subunit {subunit}"));
    }
    let (value, unit, shown) = show(kind, &data, raw, &m);
    parts.push(shown.trim_end().to_string());
    let mut t = parts
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    match storage {
        0 => {}
        1 => t += " (due date)",
        8..=199 => t += &format!(" (history {storage})"),
        _ => t += &format!(" (storage {storage})"),
    }
    let hexish = matches!(kind, Hex | Raw) || m.mfr || matches!(data, Data::Bin);
    let quantity = if quantity.is_empty() {
        unit_text
    } else {
        quantity
    };
    Ok((
        rec_json(
            header,
            storage,
            tariff,
            subunit,
            dif,
            &quantity,
            value,
            &unit,
            t,
            hexish.then_some(raw),
        ),
        i,
    ))
}

#[allow(clippy::too_many_arguments)]
fn rec_json(
    header: &[u8],
    storage: u64,
    tariff: u64,
    subunit: u64,
    dif: u8,
    quantity: &str,
    value: Value,
    unit: &str,
    text: String,
    raw: Option<&[u8]>,
) -> Value {
    let mut r = Map::new();
    r.insert("quantity".into(), json!(quantity));
    r.insert("value".into(), value);
    r.insert("unit".into(), json!(unit));
    r.insert("text".into(), json!(text.trim_end()));
    r.insert("storage".into(), json!(storage));
    r.insert("tariff".into(), json!(tariff));
    r.insert("subunit".into(), json!(subunit));
    r.insert(
        "function".into(),
        json!(["instantaneous", "max", "min", "error"][(dif >> 4 & 3) as usize]),
    );
    r.insert("dif_vif".into(), json!(hex(header)));
    if let Some(b) = raw {
        r.insert("raw".into(), json!(hex(b)));
    }
    Value::Object(r)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn h(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(char::is_ascii_hexdigit).collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn texts(a: &[u8]) -> Vec<String> {
        walk(a)
            .records
            .iter()
            .map(|r| r["text"].as_str().unwrap().to_string())
            .collect()
    }

    /// Spec §7.6, each record alone.
    #[test]
    fn spec_records() {
        for (bytes, want) in [
            ("0C 14 27 04 85 02", "Volume 28504.27 m³"),
            ("04 6D 32 37 1F 15", "Date and time 2008-05-31 23:50"),
            ("02 FD 17 00 00", "Error flags 0x0000"),
            ("0B 6E 34 12 00", "Heat cost units 1234"),
            ("42 6C FE 04", "Date 2007-04-30 (due date)"),
            ("4B 6E 56 34 02", "Heat cost units 23456 (due date)"),
            ("0C FD 10 78 56 34 12", "Customer location 12345678"),
            ("03 13 15 31 00", "Volume 12.565 m³"),
            ("DA 02 3B 13 01", "Volume flow max 0.113 m³/h (storage 5)"),
            ("8B 60 04 37 18 02", "Energy tariff 2 subunit 1 218.37 kWh"),
            ("0C 78 04 03 02 01", "Fabrication number 01020304"),
            (
                "0D 78 0E 34 34 33 33 32 32 31 31 31 30 53 44 51 37",
                "Fabrication number 7QDS0111223344",
            ),
            ("02 FD 74 42 0E", "Remaining battery lifetime 3650 days"),
            ("05 2E 00 00 48 41", "Power 12.5 kW"),
            ("04 93 3C 2A 00 00 00", "Volume (backward) 0.042 m³"),
            ("02 FD 48 E4 08", "Voltage 227.6 V"),
            ("02 7C 03 49 55 23 05 00", "5 #UI"),
            (
                "04 FF 12 01 02 03 04",
                "Manufacturer-specific (VIF FF 12): 01 02 03 04",
            ),
            ("01 FD 1B 03", "Digital input 0x03"),
            ("8C 10 06 78 56 34 12", "Energy tariff 1 12345.678 MWh"),
            ("84 01 13 E8 03 00 00", "Volume 1.000 m³ (storage 2)"),
            (
                "04 6D B2 37 1F 15",
                "Date and time 2008-05-31 23:50 (invalid)",
            ),
            ("03 22 10 27 00", "On time 10000 h"),
            ("02 FB 00 E8 03", "Energy 100.0 MWh"),
            ("02 93 22 64 00", "Volume 0.100 m³/h"),
            ("02 FD 97 1D 00 00", "Error flags (standard) 0x0000"),
            // §7.7 and §7.4 extras.
            ("02 6C 41 3C", "Date 2026-12-01"),
            ("04 6D 05 2E 4D 3C", "Date and time 2026-12-13 14:05"),
            ("04 06 D7 11 00 00", "Energy 4.567 MWh"),
            ("04 03 39 30 00 00", "Energy 12.345 kWh"),
            ("03 2B E0 2E 00", "Power 12.000 kW"),
            ("02 61 6A 09", "Temperature difference 24.10 K"),
            ("02 FD 16 01 02", "Password (password present)"),
        ] {
            assert_eq!(texts(&h(bytes)), [want], "{bytes}");
        }
        // R18: the walker goes on after manufacturer-specific data.
        assert_eq!(texts(&h("04 FF 12 01 02 03 04 02 5A 29 02")).len(), 2);
        // R22: idle fillers, then manufacturer data.
        let w = walk(&h("2F 2F 0F 01 02 03"));
        assert!(w.records.is_empty());
        assert_eq!(w.mfr, Some((vec![1, 2, 3], false)));
        // R8–R10 in one stream.
        assert_eq!(
            texts(&h("03 13 15 31 00 DA 02 3B 13 01 8B 60 04 37 18 02")),
            [
                "Volume 12.565 m³",
                "Volume flow max 0.113 m³/h (storage 5)",
                "Energy tariff 2 subunit 1 218.37 kWh"
            ]
        );
        // Fields of R10.
        let r = &walk(&h("8B 60 04 37 18 02")).records[0];
        assert_eq!(
            (
                r["tariff"].as_u64(),
                r["subunit"].as_u64(),
                r["storage"].as_u64()
            ),
            (Some(2), Some(1), Some(0))
        );
        assert_eq!(
            (
                r["value"].as_f64(),
                r["unit"].as_str(),
                r["dif_vif"].as_str()
            ),
            (Some(218.37), Some("kWh"), Some("8B6004"))
        );
        // A password never shows its value.
        assert!(walk(&h("02 FD 16 01 02")).records[0].get("raw").is_none());
    }

    #[test]
    fn bad_records_stop_the_walk() {
        // Data running past the end keeps what came before.
        let w = walk(&h("02 5A 29 02 04 13 01 02"));
        assert_eq!(w.records.len(), 1);
        assert_eq!(
            w.error.unwrap().0,
            "record parse error at byte 4: data runs past the end"
        );
        // Invalid BCD and negative BCD.
        assert_eq!(
            texts(&h("0A 5A 3A 01")),
            ["Flow temperature invalid BCD 0x013A"]
        );
        assert_eq!(texts(&h("0A 5A 25 F1")), ["Flow temperature -12.5 °C"]);
        assert!(walk(&h("0D 13 FC")).error.is_some());
    }
}
