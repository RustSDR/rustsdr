//! Mode S / ADS-B message decoding, from the public standard (ICAO Annex 10 Vol IV,
//! RTCA DO-260B): CRC-24, downlink formats, ADS-B type codes, CPR position decoding.
//!
//! Comm-B registers (BDS 1,0 to 6,0), their plausibility checks and the ES formats for surface
//! position, airspeed, status, target state, operational status and TIS-B/ADS-R:
//! ported from rs1090 `crates/rs1090/src/decode/{commb.rs,tisb.rs,mod.rs,bds/*.rs}` (MIT,
//! © Xavier Olive) and pyModeS `src/pyModeS/decoder/bds/*.py` (GPL-3.0, © Junzi Sun); their
//! hex test vectors are used in the tests below.

/// Mode S CRC-24: remainder of the whole message (parity included) divided by the generator.
/// 0 for an intact DF17/18; the aircraft address for DF4/5/20/21 (address/parity overlay).
pub fn crc_remainder(bits: &[u8]) -> u32 {
    const POLY: u32 = 0xFFF409;
    let mut r: u32 = 0;
    for &b in bits {
        let top = (r >> 23) & 1;
        r = ((r << 1) | b as u32) & 0xFF_FFFF;
        if top == 1 {
            r ^= POLY;
        }
    }
    r
}

pub fn field(bits: &[u8], start: usize, len: usize) -> u32 {
    bits[start..start + len].iter().fold(0, |a, b| (a << 1) | *b as u32)
}

pub fn from_hex(hex: &str) -> Vec<u8> {
    hex.chars().flat_map(|c| {
        let v = c.to_digit(16).unwrap_or(0);
        (0..4).rev().map(move |b| ((v >> b) & 1) as u8)
    }).collect()
}

pub fn to_hex(bits: &[u8]) -> String {
    bits.chunks(4).map(|c| format!("{:X}", field(c, 0, c.len()))).collect()
}

/// Message length in bits for a downlink format.
pub fn len_for_df(df: u32) -> usize {
    if df >= 16 { 112 } else { 56 }
}

/// What one message says about one aircraft.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    pub icao: u32,
    /// The address is not an ICAO 24-bit address (TIS-B/ADS-R track number or anonymous address).
    pub non_icao: bool,
    /// "TIS-B" or "ADS-R" for DF18 messages relayed by a ground station.
    pub source: Option<&'static str>,
    pub callsign: Option<String>,
    pub altitude_ft: Option<i32>,
    pub squawk: Option<u16>,
    /// (odd frame?, lat_cpr, lon_cpr), 17-bit values.
    pub cpr: Option<(bool, u32, u32)>,
    /// `cpr` is a surface position (90° CPR zones).
    pub surface: bool,
    pub on_ground: Option<bool>,
    /// Airborne position type code and NIC supplement B, for the NIC.
    pub pos_tc: Option<(u32, bool)>,
    pub speed_kt: Option<f64>,
    pub track_deg: Option<f64>,
    pub vrate_fpm: Option<i32>,
    /// GNSS height minus barometric altitude, feet (from the velocity message). A large value is a
    /// GNSS-interference sign.
    pub gnss_baro_ft: Option<i32>,
    pub heading_deg: Option<f64>,
    pub ias_kt: Option<f64>,
    pub tas_kt: Option<f64>,
    pub mach: Option<f64>,
    pub roll_deg: Option<f64>,
    pub sel_alt_ft: Option<i32>,
    pub baro_hpa: Option<f64>,
    pub sel_heading_deg: Option<f64>,
    pub autopilot: Option<String>,
    /// Emergency state from TC 28; an empty string means "no emergency".
    pub emergency: Option<String>,
    pub acas_ra: Option<String>,
    pub wind_kt: Option<f64>,
    pub wind_deg: Option<f64>,
    pub temp_c: Option<f64>,
    pub adsb_version: Option<u8>,
    pub nic_a: Option<bool>,
    pub nac_p: Option<u8>,
    pub sil: Option<u8>,
    /// The Comm-B register this DF20/21 reply was read as.
    pub bds: Option<&'static str>,
    /// BDS 1,7 capability map (24 bits, BDS 0,5 first).
    pub caps: Option<u32>,
}

/// What is already known about an aircraft, to tell Comm-B registers apart.
#[derive(Debug, Clone, Copy, Default)]
pub struct Known {
    pub speed_kt: Option<f64>,
    pub track_deg: Option<f64>,
    pub heading_deg: Option<f64>,
    pub tas_kt: Option<f64>,
    pub ias_kt: Option<f64>,
    pub mach: Option<f64>,
    /// BDS 1,7 capability map, once seen twice the same.
    pub caps: Option<u32>,
}

/// The 13-bit altitude code (DF4/20, AC field) or 12-bit (ADS-B) with the Q bit; 25 ft steps only.
fn altitude(code: u32, bits13: bool) -> Option<i32> {
    let (q, n) = if bits13 {
        if code & 0x40 != 0 {
            return None; // metric
        }
        let q = code & 0x10 != 0;
        // Remove M (bit 6) and Q (bit 4).
        (q, ((code & 0x1F80) >> 2) | ((code & 0x20) >> 1) | (code & 0x0F))
    } else {
        let q = code & 0x10 != 0;
        (q, ((code & 0xFE0) >> 1) | (code & 0x0F))
    };
    (q && code != 0).then(|| n as i32 * 25 - 1000)
}

/// 13-bit identity (squawk) code → four octal digits as a number, e.g. 7700.
fn squawk(id: u32) -> u16 {
    let b = |i: u32| ((id >> (12 - i)) & 1) as u16;
    // Bit order: C1 A1 C2 A2 C4 A4 X B1 D1 B2 D2 B4 D4.
    let a = b(5) * 4 + b(3) * 2 + b(1);
    let bb = b(11) * 4 + b(9) * 2 + b(7);
    let c = b(4) * 4 + b(2) * 2 + b(0);
    let d = b(12) * 4 + b(10) * 2 + b(8);
    a * 1000 + bb * 100 + c * 10 + d
}

const CHARSET: &[u8; 64] = b"#ABCDEFGHIJKLMNOPQRSTUVWXYZ##### ###############0123456789######";

/// Decodes a message whose CRC was already checked. `icao` is the address (from the AA field
/// for DF11/17/18, or recovered from the parity for the others).
pub fn decode(bits: &[u8], icao: u32) -> Info {
    decode_with(bits, icao, &Known::default())
}

/// [`decode`], using what is known about the aircraft to read Comm-B replies.
pub fn decode_with(bits: &[u8], icao: u32, known: &Known) -> Info {
    let df = field(bits, 0, 5);
    let mut info = if matches!(df, 20 | 21) { commb(&bits[32..88], known).unwrap_or_default() } else { Info::default() };
    info.icao = icao;
    match df {
        4 | 20 => info.altitude_ft = altitude(field(bits, 19, 13), true),
        5 | 21 => info.squawk = Some(squawk(field(bits, 19, 13))),
        17 | 18 => extended_squitter(bits, &mut info),
        _ => {}
    }
    info
}

fn extended_squitter(bits: &[u8], info: &mut Info) {
    let me = &bits[32..88];
    let tc = field(me, 0, 5);
    // DF18 control field: 0/1 ADS-B from a non-transponder device, 2/3/5 TIS-B, 6 ADS-R.
    let cf = if field(bits, 0, 5) == 18 { field(bits, 5, 3) } else { 0 };
    info.source = match cf {
        2 | 3 | 5 => Some("TIS-B"),
        6 => Some("ADS-R"),
        _ => None,
    };
    // ICAO/Mode A flag of TIS-B and ADS-R: its place depends on the message.
    let imf_bit = match tc {
        5..=8 => Some(20),
        9..=18 | 20..=22 => Some(7),
        19 => Some(8),
        28 | 31 => Some(55),
        29 => Some(50),
        _ => None,
    };
    info.non_icao = cf == 1 || cf == 5 || (matches!(cf, 2 | 6) && imf_bit.is_some_and(|i| me[i] == 1));
    match cf {
        3 => {
            // Coarse TIS-B airborne position: its own layout, 12-bit CPR.
            info.non_icao = me[0] == 1;
            info.on_ground = Some(false);
            info.altitude_ft = altitude(field(me, 7, 12), false);
            info.track_deg = (me[19] == 1).then(|| field(me, 20, 5) as f64 * 360.0 / 32.0);
            info.speed_kt = match field(me, 25, 6) {
                0 => None,
                1 => Some(8.0),
                63 => Some(1968.0),
                n => Some(32.0 * (n as f64 - 1.0)),
            };
            info.cpr = Some((me[31] == 1, field(me, 32, 12) << 5, field(me, 44, 12) << 5));
            return;
        }
        4 | 7 => return, // management and reserved
        _ => {}
    }
    match tc {
        1..=4 => {
            let cs: String = (0..8).map(|i| CHARSET[field(me, 8 + 6 * i, 6) as usize] as char).collect();
            info.callsign = Some(cs.trim_end_matches([' ', '#']).replace('#', "").to_string());
        }
        5..=8 => {
            info.on_ground = Some(true);
            info.surface = true;
            info.speed_kt = movement(field(me, 5, 7));
            info.track_deg = (me[12] == 1).then(|| field(me, 13, 7) as f64 * 360.0 / 128.0);
            info.cpr = Some((me[21] == 1, field(me, 22, 17), field(me, 39, 17)));
        }
        9..=18 => {
            info.on_ground = Some(false);
            info.altitude_ft = altitude(field(me, 8, 12), false);
            info.cpr = Some((me[21] == 1, field(me, 22, 17), field(me, 39, 17)));
            // In TIS-B/ADS-R this bit is the IMF, not NIC supplement B.
            info.pos_tc = Some((tc, cf < 2 && me[7] == 1));
        }
        19 => {
            let sub = field(me, 5, 3);
            let k = if sub == 2 || sub == 4 { 4.0 } else { 1.0 };
            if sub == 1 || sub == 2 {
                let vew = field(me, 14, 10) as f64;
                let vns = field(me, 25, 10) as f64;
                if vew > 0.0 && vns > 0.0 {
                    let ew = (vew - 1.0) * k * if me[13] == 1 { -1.0 } else { 1.0 };
                    let ns = (vns - 1.0) * k * if me[24] == 1 { -1.0 } else { 1.0 };
                    info.speed_kt = Some(ew.hypot(ns));
                    info.track_deg = Some(ew.atan2(ns).to_degrees().rem_euclid(360.0));
                }
            } else if sub == 3 || sub == 4 {
                // Airspeed and heading instead of ground speed.
                info.heading_deg = (me[13] == 1).then(|| field(me, 14, 10) as f64 * 360.0 / 1024.0);
                let v = field(me, 25, 10);
                if v > 0 {
                    let kt = Some((v - 1) as f64 * k);
                    if me[24] == 1 { info.tas_kt = kt } else { info.ias_kt = kt }
                }
            }
            let vr = field(me, 37, 9) as i32;
            if (1..=4).contains(&sub) && vr > 0 {
                info.vrate_fpm = Some((vr - 1) * 64 * if me[36] == 1 { -1 } else { 1 });
            }
            // GNSS height minus barometric altitude (ME bits 49–56): sign then 7-bit 25 ft steps.
            let d = field(me, 49, 7) as i32;
            if (1..=4).contains(&sub) && d > 0 {
                info.gnss_baro_ft = Some((d - 1) * 25 * if me[48] == 1 { -1 } else { 1 });
            }
        }
        28 => match field(me, 5, 3) {
            1 => {
                info.squawk = Some(squawk(field(me, 11, 13)));
                info.emergency = Some(
                    ["", "general emergency", "medical", "minimum fuel", "no communications", "unlawful interference", "downed aircraft", "reserved"][field(me, 8, 3) as usize]
                        .into(),
                );
            }
            2 => {
                // ACAS RA broadcast: the BDS 3,0 layout after the subtype.
                let mut mb = me.to_vec();
                mb[..8].copy_from_slice(&[0, 0, 1, 1, 0, 0, 0, 0]);
                info.acas_ra = ra_text(&mb);
            }
            _ => {}
        },
        29 if field(me, 5, 2) == 1 => {
            // Target state and status (DO-260B).
            let alt = field(me, 9, 11);
            info.sel_alt_ft = (alt > 0).then(|| (alt as i32 - 1) * 32);
            let baro = field(me, 20, 9);
            info.baro_hpa = (baro > 0).then(|| 800.0 + (baro - 1) as f64 * 0.8);
            info.sel_heading_deg = (me[29] == 1).then(|| field(me, 30, 9) as f64 * 360.0 / 512.0);
            info.nac_p = Some(field(me, 39, 4) as u8);
            info.sil = Some(field(me, 44, 2) as u8);
            if me[46] == 1 {
                info.autopilot = Some(modes(&[(me[47], "autopilot"), (me[48], "VNAV"), (me[49], "altitude hold"), (me[51], "approach"), (me[53], "LNAV")]));
            }
        }
        31 if field(me, 5, 3) <= 1 => {
            // Operational status, airborne (0) or surface (1).
            info.adsb_version = Some(field(me, 40, 3) as u8);
            info.nic_a = Some(me[43] == 1);
            info.nac_p = Some(field(me, 44, 4) as u8);
            info.sil = Some(field(me, 50, 2) as u8);
        }
        _ => {}
    }
}

fn modes(flags: &[(u8, &str)]) -> String {
    let on: Vec<&str> = flags.iter().filter(|f| f.0 == 1).map(|f| f.1).collect();
    if on.is_empty() { "none".into() } else { on.join(", ") }
}

/// Surface movement code → ground speed (kt).
fn movement(m: u32) -> Option<f64> {
    let m = m as f64;
    Some(match m as u32 {
        1 => 0.0,
        2..=8 => 0.125 + (m - 2.0) * 0.125,
        9..=12 => 1.0 + (m - 9.0) * 0.25,
        13..=38 => 2.0 + (m - 13.0) * 0.5,
        39..=93 => 15.0 + (m - 39.0),
        94..=108 => 70.0 + (m - 94.0) * 2.0,
        109..=123 => 100.0 + (m - 109.0) * 5.0,
        124 => 175.0,
        _ => return None,
    })
}

/// Navigation integrity category of an airborne position (DO-260B), from its type code and the
/// NIC supplements A (operational status) and B (position message).
pub fn nic(tc: u32, a: bool, b: bool) -> Option<u8> {
    Some(match tc {
        9 | 20 => 11,
        10 | 21 => 10,
        11 => if a && b { 9 } else { 8 },
        12 => 7,
        13 => 6,
        14 => 5,
        15 => 4,
        16 => if a && b { 3 } else { 2 },
        17 => 1,
        18 | 22 => 0,
        _ => return None,
    })
}

/// `len` bits after a sign bit at `at` (sign and magnitude, as Comm-B registers send them).
fn signed(mb: &[u8], at: usize, len: usize) -> i32 {
    let v = field(mb, at + 1, len) as i32;
    if mb[at] == 1 { v - (1 << len) } else { v }
}

/// A status bit at `at` that is clear while the `len` value bits after it are not: not this register.
fn bad_status(mb: &[u8], at: usize, len: usize) -> bool {
    mb[at] == 0 && field(mb, at + 1, len) != 0
}

/// Text of an ACAS resolution advisory in the BDS 3,0 layout; `None` when no RA is reported.
fn ra_text(mb: &[u8]) -> Option<String> {
    let mut s = if mb[8] == 1 {
        let down = mb[10] == 1;
        let what = match (mb[14] == 1, down) {
            (true, true) => "descend",
            (true, false) => "climb",
            (false, true) => "don't climb",
            (false, false) => "don't descend",
        };
        let mut s = format!("{} {what}", if mb[9] == 1 { "corrective" } else { "preventive" });
        for (bit, t) in [(11, "increased rate"), (12, "reversal"), (13, "crossing")] {
            if mb[bit] == 1 {
                s += &format!(", {t}");
            }
        }
        s
    } else if mb[27] == 1 {
        "multiple threats".into()
    } else if mb[26] == 1 {
        "RA ended".into()
    } else {
        return None;
    };
    match field(mb, 28, 2) {
        1 => s += &format!(" · threat {:06X}", field(mb, 30, 24)),
        2 => {
            if let Some(a) = altitude(field(mb, 30, 13), true) {
                s += &format!(" · threat at {a} ft");
            }
            let (r, b) = (field(mb, 43, 7), field(mb, 50, 6));
            if r > 0 && b > 0 {
                s += &format!(", {:.1} NM, {}°", (r - 1) as f64 / 10.0, 6 * (b - 1) + 3);
            }
        }
        _ => {}
    }
    Some(s)
}

fn info(bds: &'static str) -> Info {
    Info { bds: Some(bds), ..Default::default() }
}

/// BDS 1,0 data link capability.
fn bds10(mb: &[u8]) -> Option<Info> {
    // Overlay capability goes with Mode S subnetwork version 5 or later.
    (field(mb, 0, 8) == 0x10 && field(mb, 9, 5) == 0 && (mb[14] == 1) == (field(mb, 16, 7) >= 5)).then(|| info("1,0"))
}

/// BDS 1,7 common usage GICB capability: which registers the transponder answers.
fn bds17(mb: &[u8]) -> Option<Info> {
    // BDS 2,0 is always supported; the last 32 bits are reserved.
    (mb[6] == 1 && field(mb, 24, 32) == 0).then(|| Info { caps: Some(field(mb, 0, 24)), ..info("1,7") })
}

/// BDS 2,0 aircraft identification.
fn bds20(mb: &[u8]) -> Option<Info> {
    let c: Vec<u8> = (0..8).map(|i| CHARSET[field(mb, 8 + 6 * i, 6) as usize]).collect();
    (field(mb, 0, 8) == 0x20 && !c.contains(&b'#')).then(|| Info { callsign: Some(String::from_utf8_lossy(&c).trim().to_string()), ..info("2,0") })
}

/// BDS 3,0 ACAS active resolution advisory.
fn bds30(mb: &[u8]) -> Option<Info> {
    (field(mb, 0, 8) == 0x30 && field(mb, 15, 7) < 48 && field(mb, 28, 2) != 3).then(|| Info { acas_ra: ra_text(mb), ..info("3,0") })
}

/// BDS 4,0 selected vertical intention.
fn bds40(mb: &[u8]) -> Option<Info> {
    if [(0, 12), (13, 12), (26, 12), (47, 3), (53, 2)].iter().any(|&(at, n)| bad_status(mb, at, n)) || field(mb, 39, 8) != 0 || field(mb, 51, 2) != 0 {
        return None;
    }
    let mcp = (mb[0] == 1).then(|| field(mb, 1, 12) as i32 * 16);
    let fms = (mb[13] == 1).then(|| field(mb, 14, 12) as i32 * 16);
    let baro = (mb[26] == 1).then(|| field(mb, 27, 12) as f64 * 0.1 + 800.0);
    if (mcp.is_none() && fms.is_none() && baro.is_none()) || mcp.max(fms).is_some_and(|a| a > 50_000) || baro.is_some_and(|b| b > 1200.0) {
        return None;
    }
    Some(Info {
        sel_alt_ft: mcp.or(fms),
        baro_hpa: baro,
        autopilot: (mb[47] == 1).then(|| modes(&[(mb[48], "VNAV"), (mb[49], "altitude hold"), (mb[50], "approach")])),
        ..info("4,0")
    })
}

/// BDS 4,4 meteorological routine air report.
fn bds44(mb: &[u8]) -> Option<Info> {
    // Turbulence is never filled in by airliners: a set status means another register.
    if field(mb, 0, 4) > 4 || mb[4] == 0 || mb[46] == 1 || [(34, 11), (46, 2), (49, 6)].iter().any(|&(at, n)| bad_status(mb, at, n)) {
        return None;
    }
    let (speed, dir, t) = (field(mb, 5, 9), field(mb, 14, 9), signed(mb, 23, 10));
    let temp = t as f64 * 0.25;
    (speed <= 250 && (-80.0..=60.0).contains(&temp) && (speed, dir, t) != (0, 0, 0))
        .then(|| Info { wind_kt: Some(speed as f64), wind_deg: Some(dir as f64 * 180.0 / 256.0), temp_c: Some(temp), ..info("4,4") })
}

/// BDS 5,0 track and turn report.
fn bds50(mb: &[u8]) -> Option<Info> {
    if [(0, 10), (11, 11), (23, 10), (34, 10), (45, 10)].iter().any(|&(at, n)| bad_status(mb, at, n)) {
        return None;
    }
    let roll = (mb[0] == 1).then(|| signed(mb, 1, 9) as f64 * 45.0 / 256.0);
    let track = (mb[11] == 1).then(|| (signed(mb, 12, 10) as f64 * 90.0 / 512.0).rem_euclid(360.0));
    let gs = (mb[23] == 1).then(|| field(mb, 24, 10) as f64 * 2.0);
    let rate = (mb[34] == 1).then(|| signed(mb, 35, 9) as f64 * 8.0 / 256.0);
    let tas = (mb[45] == 1).then(|| field(mb, 46, 10) as f64 * 2.0);
    let wrong_way = roll.zip(rate).is_some_and(|(r, t)| r.abs() > 5.0 && t.abs() > 0.3 && (r > 0.0) != (t > 0.0));
    let ok = roll.is_none_or(|r| r.abs() <= 35.0)
        && gs.is_none_or(|v| v <= 600.0)
        && tas.is_none_or(|v| v <= 600.0)
        && gs.zip(tas).is_none_or(|(g, t)| (g - t).abs() <= 200.0)
        && !wrong_way;
    ok.then(|| Info { roll_deg: roll, track_deg: track, speed_kt: gs, tas_kt: tas, ..info("5,0") })
}

/// BDS 6,0 heading and speed report.
fn bds60(mb: &[u8]) -> Option<Info> {
    if [(0, 11), (12, 10), (23, 10), (34, 10), (45, 10)].iter().any(|&(at, n)| bad_status(mb, at, n)) {
        return None;
    }
    let heading = (mb[0] == 1).then(|| (signed(mb, 1, 10) as f64 * 90.0 / 512.0).rem_euclid(360.0));
    let ias = (mb[12] == 1).then(|| field(mb, 13, 10) as f64);
    let mach = (mb[23] == 1).then(|| field(mb, 24, 10) as f64 * 2.048 / 512.0);
    let baro = (mb[34] == 1).then(|| signed(mb, 35, 9) * 32);
    let inertial = (mb[45] == 1).then(|| signed(mb, 46, 9) * 32);
    let ok = ias.is_none_or(|v| v <= 500.0)
        && mach.is_none_or(|m| m <= 1.0)
        && baro.is_none_or(|v| v.abs() <= 6000)
        && inertial.is_none_or(|v| v.abs() <= 6000)
        // IAS over Mach stays within these bounds at any altitude airliners fly.
        && ias.zip(mach).is_none_or(|(i, m)| m == 0.0 || (250.0..=800.0).contains(&(i / m)));
    ok.then(|| Info { heading_deg: heading, ias_kt: ias, mach, vrate_fpm: baro.or(inertial), ..info("6,0") })
}

/// Mean distance of a candidate's values from what is known, in units of a typical
/// disagreement (50 kt, 30°, Mach 0.1); `None` when nothing can be compared.
fn score(i: &Info, k: &Known) -> Option<f64> {
    let ang = |a: f64, b: f64| ((a - b).rem_euclid(360.0)).min((b - a).rem_euclid(360.0));
    let d = [
        i.speed_kt.zip(k.speed_kt).map(|(a, b)| (a - b).abs() / 50.0),
        i.track_deg.zip(k.track_deg).map(|(a, b)| ang(a, b) / 30.0),
        i.tas_kt.zip(k.tas_kt).map(|(a, b)| (a - b).abs() / 50.0),
        // Heading is near the track unless the crosswind is strong.
        i.heading_deg.zip(k.heading_deg.or(k.track_deg)).map(|(a, b)| ang(a, b) / 30.0),
        i.ias_kt.zip(k.ias_kt).map(|(a, b)| (a - b).abs() / 50.0),
        i.mach.zip(k.mach).map(|(a, b)| (a - b).abs() / 0.1),
    ];
    let d: Vec<f64> = d.into_iter().flatten().collect();
    (!d.is_empty()).then(|| d.iter().sum::<f64>() / d.len() as f64)
}

/// Reads a Comm-B reply (DF20/21 MB field). Replies carry no register number: registers with an
/// identifier byte are taken as they are; for the others every register whose status bits and
/// ranges fit is a candidate, the ones far from what is known about the aircraft are dropped, and
/// a reply is only read when one candidate is left or one fits clearly best.
pub fn commb(mb: &[u8], k: &Known) -> Option<Info> {
    if mb.iter().all(|&b| b == 0) {
        return None;
    }
    let id = match field(mb, 0, 8) {
        0x10 => bds10(mb),
        0x20 => bds20(mb),
        0x30 => bds30(mb),
        _ => None,
    };
    if id.is_some() {
        return id;
    }
    // Registers the aircraft said it does not answer (BDS 1,7 map, BDS 0,5 is bit 23).
    let answers = |i: u32| k.caps.is_none_or(|c| (c >> (23 - i)) & 1 == 1);
    let mut c: Vec<(Info, f64)> = [bds17(mb), bds40(mb).filter(|_| answers(8)), bds50(mb).filter(|_| answers(15)), bds60(mb).filter(|_| answers(23))]
        .into_iter()
        .flatten()
        .filter_map(|i| match score(&i, k) {
            Some(s) if s > 1.5 => None,
            s => Some((i, s.unwrap_or(f64::INFINITY))),
        })
        .collect();
    if c.is_empty() {
        // Meteorological reports look like many other replies: only when nothing else fits.
        return bds44(mb).filter(|_| answers(12));
    }
    c.sort_by(|a, b| a.1.total_cmp(&b.1));
    (c.len() == 1 || c[0].1 < c[1].1).then(|| c.swap_remove(0).0)
}

/// Number of longitude zones at a latitude (CPR "NL").
pub fn nl(lat: f64) -> f64 {
    let lat = lat.abs();
    if lat < 1e-9 {
        return 59.0;
    }
    if lat > 87.0 {
        return 1.0;
    }
    let nz = 15.0;
    let a = 1.0 - (std::f64::consts::PI / (2.0 * nz)).cos();
    let b = lat.to_radians().cos().powi(2);
    (2.0 * std::f64::consts::PI / (1.0 - a / b).acos()).floor()
}

const CPR_MAX: f64 = 131_072.0;

/// Global decode from an even and an odd frame; `odd_newer` picks which one the result is for.
pub fn cpr_global(even: (u32, u32), odd: (u32, u32), odd_newer: bool) -> Option<(f64, f64)> {
    let (lat_e, lon_e) = (even.0 as f64 / CPR_MAX, even.1 as f64 / CPR_MAX);
    let (lat_o, lon_o) = (odd.0 as f64 / CPR_MAX, odd.1 as f64 / CPR_MAX);
    let j = (59.0 * lat_e - 60.0 * lat_o + 0.5).floor();
    let fix = |l: f64| if l >= 270.0 { l - 360.0 } else { l };
    let lat_even = fix(360.0 / 60.0 * (j.rem_euclid(60.0) + lat_e));
    let lat_odd = fix(360.0 / 59.0 * (j.rem_euclid(59.0) + lat_o));
    if lat_even.abs() > 90.0 || lat_odd.abs() > 90.0 || nl(lat_even) != nl(lat_odd) {
        return None; // not a real latitude, or the two frames straddle a zone boundary
    }
    let (lat, ni, lon_cpr) = if odd_newer { (lat_odd, (nl(lat_odd) - 1.0).max(1.0), lon_o) } else { (lat_even, nl(lat_even).max(1.0), lon_e) };
    let m = (lon_e * (nl(lat) - 1.0) - lon_o * nl(lat) + 0.5).floor();
    let mut lon = 360.0 / ni * (m.rem_euclid(ni) + lon_cpr);
    if lon >= 180.0 {
        lon -= 360.0;
    }
    Some((lat, lon))
}

/// Local decode near a known reference position: within ~180 NM for airborne positions, ~45 NM for
/// `surface` ones (90° CPR zones).
pub fn cpr_local(odd: bool, cpr: (u32, u32), reference: (f64, f64), surface: bool) -> (f64, f64) {
    let span = if surface { 90.0 } else { 360.0 };
    let f = if odd { 1.0 } else { 0.0 };
    let (lat_c, lon_c) = (cpr.0 as f64 / CPR_MAX, cpr.1 as f64 / CPR_MAX);
    let dlat = span / (60.0 - f);
    let j = (reference.0 / dlat).floor() + (0.5 + reference.0.rem_euclid(dlat) / dlat - lat_c).floor();
    let lat = dlat * (j + lat_c);
    let dlon = span / (nl(lat) - f).max(1.0);
    let m = (reference.1 / dlon).floor() + (0.5 + reference.1.rem_euclid(dlon) / dlon - lon_c).floor();
    (lat, (dlon * (m + lon_c) + 180.0).rem_euclid(360.0) - 180.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Example messages from "The 1090 MHz Riddle" (J. Sun, 2nd ed.), widely used as references.
    #[test]
    fn identification() {
        let b = from_hex("8D4840D6202CC371C32CE0576098");
        assert_eq!(crc_remainder(&b), 0);
        let i = decode(&b, field(&b, 8, 24));
        assert_eq!(i.icao, 0x4840D6);
        assert_eq!(i.callsign.as_deref(), Some("KLM1023"));
    }

    #[test]
    fn airborne_position_global_and_local() {
        let e = from_hex("8D40621D58C382D690C8AC2863A7");
        let o = from_hex("8D40621D58C386435CC412692AD6");
        assert_eq!(crc_remainder(&e), 0);
        assert_eq!(crc_remainder(&o), 0);
        let (ie, io) = (decode(&e, 0x40621D), decode(&o, 0x40621D));
        assert_eq!(ie.altitude_ft, Some(38_000));
        let (_, ae, be) = ie.cpr.unwrap();
        let (odd, ao, bo) = io.cpr.unwrap();
        assert!(odd);
        let (lat, lon) = cpr_global((ae, be), (ao, bo), false).unwrap();
        assert!((lat - 52.2572).abs() < 1e-3 && (lon - 3.91937).abs() < 1e-3, "{lat} {lon}");
        let (lat2, lon2) = cpr_local(false, (ae, be), (52.258, 3.918), false);
        assert!((lat2 - 52.2572).abs() < 1e-3 && (lon2 - 3.91937).abs() < 1e-3, "{lat2} {lon2}");
    }

    #[test]
    fn cpr_edges() {
        // Even 0 with odd 0.67 maps both latitudes to ~120 degrees: no valid position.
        assert_eq!(cpr_global((0, 0), ((0.67 * CPR_MAX) as u32, 0), false), None);
        // Across the antimeridian a local decode wraps into [-180, 180).
        let b = crate::synth::position(1, 0.0, -179.5, 10_000, false);
        let (odd, la, lo) = decode(&b, 1).cpr.unwrap();
        let (lat, lon) = cpr_local(odd, (la, lo), (0.0, 179.5), false);
        assert!(lat.abs() < 1e-3 && (lon + 179.5).abs() < 1e-3, "{lat} {lon}");
    }

    #[test]
    fn velocity() {
        let b = from_hex("8D485020994409940838175B284F");
        assert_eq!(crc_remainder(&b), 0);
        let i = decode(&b, 0x485020);
        assert!((i.speed_kt.unwrap() - 159.2).abs() < 0.5, "{:?}", i.speed_kt);
        assert!((i.track_deg.unwrap() - 182.88).abs() < 0.1, "{:?}", i.track_deg);
        assert_eq!(i.vrate_fpm, Some(-832));
        assert_eq!(i.gnss_baro_ft, Some(550));
    }

    fn mb(hex: &str) -> Vec<u8> {
        from_hex(hex)[32..88].to_vec()
    }

    // Comm-B vectors from pyModeS `tests/test_bds_commb.py` (GPL-3.0).
    #[test]
    fn commb_registers() {
        let none = Known::default();
        let r = commb(&mb("A800178D10010080F50000D5893C"), &none).unwrap();
        assert_eq!(r.bds, Some("1,0"));
        let r = commb(&mb("A0000638FA81C10000000081A92F"), &none).unwrap();
        assert_eq!((r.bds, r.caps), (Some("1,7"), Some(0xFA81C1)));
        let r = commb(&mb("A000083E202CC371C31DE0AA1CCF"), &none).unwrap();
        assert_eq!(r.callsign.as_deref(), Some("KLM1017"));
        assert_eq!(commb(&mb("A0001838201584F23468207CDFA5"), &none).unwrap().callsign.as_deref(), Some("EXS2MF"));
        let r = commb(&mb("A000029C85E42F313000007047D3"), &none).unwrap();
        assert_eq!((r.bds, r.sel_alt_ft), (Some("4,0"), Some(3008)));
        assert!((r.baro_hpa.unwrap() - 1020.0).abs() < 0.05);
        let r = commb(&mb("A0001692185BD5CF400000DFC696"), &none).unwrap();
        assert_eq!((r.bds, r.wind_kt, r.temp_c), (Some("4,4"), Some(22.0), Some(-48.75)));
        assert!((r.wind_deg.unwrap() - 344.53).abs() < 0.01);
        // BDS 5,0 and 6,0 told apart by what ADS-B already said (track 114°, 438 kt; track 40°).
        let k50 = Known { speed_kt: Some(430.0), track_deg: Some(114.0), ..none };
        let r = commb(&mb("A000139381951536E024D4CCF6B5"), &k50).unwrap();
        assert_eq!((r.bds, r.speed_kt, r.tas_kt), (Some("5,0"), Some(438.0), Some(424.0)));
        assert!((r.roll_deg.unwrap() - 2.1).abs() < 0.1 && (r.track_deg.unwrap() - 114.258).abs() < 0.01);
        let k60 = Known { speed_kt: Some(260.0), track_deg: Some(40.0), ..none };
        let r = commb(&mb("A00004128F39F91A7E27C46ADC21"), &k60).unwrap();
        assert_eq!((r.bds, r.ias_kt, r.vrate_fpm), (Some("6,0"), Some(252.0), Some(-1920)));
        assert!((r.heading_deg.unwrap() - 42.715).abs() < 0.01 && (r.mach.unwrap() - 0.42).abs() < 0.005);
        // The 5,0 reply against a reference that does not fit is not read as 5,0.
        assert_ne!(commb(&mb("A000139381951536E024D4CCF6B5"), &k60).and_then(|r| r.bds), Some("5,0"));
        // A BDS 1,7 map without 5,0 rules it out.
        let caps = Known { caps: Some(0x020000), ..k50 };
        assert_ne!(commb(&mb("A000139381951536E024D4CCF6B5"), &caps).and_then(|r| r.bds), Some("5,0"));
        // ACAS RA: corrective climb, threat by address.
        let mut ra = from_hex("30C20000000000");
        ra[28..30].copy_from_slice(&[0, 1]);
        ra[30..54].copy_from_slice(&from_hex("ABCDEF"));
        assert_eq!(commb(&ra, &none).unwrap().acas_ra.as_deref(), Some("corrective climb · threat ABCDEF"));
        assert_eq!(commb(&[0; 56], &none), None);
    }

    // ES vectors from pyModeS `tests/test_bds{06,09,61,62}.py` (GPL-3.0) and rs1090 (MIT).
    #[test]
    fn extended_squitter_formats() {
        for (hex, kt) in [("8c3461cf398d60597b4ea434c4d7", Some(7.5)), ("8d3933203fcde2a84e39e1c6c5bc", Some(175.0)), ("8c3944f8400002acb23cda192b95", None)] {
            let b = from_hex(hex);
            assert_eq!(crc_remainder(&b), 0);
            let i = decode(&b, 0);
            assert_eq!((i.on_ground, i.surface, i.speed_kt), (Some(true), true, kt), "{hex}");
        }
        let i = decode(&from_hex("8DA05F219B06B6AF189400CBC33F"), 0);
        assert_eq!((i.tas_kt, i.vrate_fpm), (Some(375.0), Some(-2304)));
        assert!((i.heading_deg.unwrap() - 243.98).abs() < 0.01);
        let i = decode(&from_hex("8DA2C1B6E112B600000000760759"), 0);
        assert_eq!((i.squawk, i.emergency.as_deref()), (Some(6513), Some("")));
        let i = decode(&from_hex("8DA05629EA21485CBF3F8CADAEEB"), 0);
        assert_eq!(i.sel_alt_ft, Some(16992));
        assert!((i.baro_hpa.unwrap() - 1012.8).abs() < 0.01 && (i.sel_heading_deg.unwrap() - 66.8).abs() < 0.1);
        // Operational status, surface, version 2 (rs1090 bds65.rs).
        let i = decode(&from_hex("903a33fff90200040049001ea8e2"), 0);
        assert_eq!((i.adsb_version, i.nac_p, i.sil, i.source), (Some(2), Some(9), Some(0), None));
        assert_eq!(nic(11, true, true), Some(9));
    }

    // DF18 vectors from rs1090 `decode/mod.rs` and `cpr.rs` (MIT).
    #[test]
    fn tis_b_and_ads_r() {
        let i = decode(&from_hex("92484cb79051715c744a9e2c0213"), 0x484CB7);
        assert_eq!((i.source, i.non_icao), (Some("TIS-B"), false));
        let i = decode(&from_hex("924b1b2f910ff71cb1d97fed1fd8"), 0x4B1B2F);
        assert_eq!((i.source, i.non_icao, i.pos_tc.map(|p| p.1)), (Some("TIS-B"), true, Some(false)));
        // Coarse TIS-B: 15000 ft, track 90°, 448 kt; the pair decodes to (-84.25, 60).
        let e = decode(&from_hex("93abcdef8aa2141ef55d55a91ac8"), 0);
        let o = decode(&from_hex("93abcdef8aa2141f314aab1a4269"), 0);
        assert_eq!((e.altitude_ft, e.track_deg, e.speed_kt, e.non_icao), (Some(15000), Some(90.0), Some(448.0), true));
        let ((_, la, lo), (_, lb, lob)) = (e.cpr.unwrap(), o.cpr.unwrap());
        let (lat, lon) = cpr_global((la, lo), (lb, lob), true).unwrap();
        assert!((lat + 84.25).abs() < 0.01 && (lon - 60.0).abs() < 0.01, "{lat} {lon}");
        assert_eq!(decode(&from_hex("95c639eefbffffedd5fefb566d9b"), 0).source, Some("TIS-B"));
    }

    #[test]
    fn squawk_and_altitude_codes() {
        // 7700: A=7 B=7 C=0 D=0 → A4 A2 A1 B4 B2 B1 set.
        let id = (1 << (12 - 1)) | (1 << (12 - 3)) | (1 << (12 - 5)) | (1 << (12 - 7)) | (1 << (12 - 9)) | (1 << (12 - 11));
        assert_eq!(squawk(id), 7700);
        // 12-bit ADS-B altitude with Q=1: N = 1560 → 38 000 ft.
        assert_eq!(altitude(0xC38, false), Some(38_000));
    }
}
