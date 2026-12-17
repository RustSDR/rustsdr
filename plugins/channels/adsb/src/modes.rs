//! Mode S / ADS-B message decoding, from the public standard (ICAO Annex 10 Vol IV,
//! RTCA DO-260B): CRC-24, downlink formats, ADS-B type codes, CPR position decoding.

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
    pub callsign: Option<String>,
    pub altitude_ft: Option<i32>,
    pub squawk: Option<u16>,
    /// (odd frame?, lat_cpr, lon_cpr), 17-bit values.
    pub cpr: Option<(bool, u32, u32)>,
    pub speed_kt: Option<f64>,
    pub track_deg: Option<f64>,
    pub vrate_fpm: Option<i32>,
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
    let df = field(bits, 0, 5);
    let mut info = Info { icao, ..Default::default() };
    match df {
        4 | 20 => info.altitude_ft = altitude(field(bits, 19, 13), true),
        5 | 21 => info.squawk = Some(squawk(field(bits, 19, 13))),
        17 | 18 => {
            let me = &bits[32..88];
            match field(me, 0, 5) {
                1..=4 => {
                    let cs: String = (0..8).map(|i| CHARSET[field(me, 8 + 6 * i, 6) as usize] as char).collect();
                    info.callsign = Some(cs.trim_end_matches([' ', '#']).replace('#', "").to_string());
                }
                9..=18 => {
                    info.altitude_ft = altitude(field(me, 8, 12), false);
                    info.cpr = Some((me[21] == 1, field(me, 22, 17), field(me, 39, 17)));
                }
                19 => {
                    let sub = field(me, 5, 3);
                    if sub == 1 || sub == 2 {
                        let k = if sub == 2 { 4.0 } else { 1.0 };
                        let vew = field(me, 14, 10) as f64;
                        let vns = field(me, 25, 10) as f64;
                        if vew > 0.0 && vns > 0.0 {
                            let ew = (vew - 1.0) * k * if me[13] == 1 { -1.0 } else { 1.0 };
                            let ns = (vns - 1.0) * k * if me[24] == 1 { -1.0 } else { 1.0 };
                            info.speed_kt = Some(ew.hypot(ns));
                            info.track_deg = Some(ew.atan2(ns).to_degrees().rem_euclid(360.0));
                        }
                    }
                    let vr = field(me, 37, 9) as i32;
                    if vr > 0 {
                        info.vrate_fpm = Some((vr - 1) * 64 * if me[36] == 1 { -1 } else { 1 });
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    info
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

/// Local decode near a known reference position (valid within ~180 NM).
pub fn cpr_local(odd: bool, cpr: (u32, u32), reference: (f64, f64)) -> (f64, f64) {
    let f = if odd { 1.0 } else { 0.0 };
    let (lat_c, lon_c) = (cpr.0 as f64 / CPR_MAX, cpr.1 as f64 / CPR_MAX);
    let dlat = 360.0 / (60.0 - f);
    let j = (reference.0 / dlat).floor() + (0.5 + reference.0.rem_euclid(dlat) / dlat - lat_c).floor();
    let lat = dlat * (j + lat_c);
    let dlon = 360.0 / (nl(lat) - f).max(1.0);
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
        let (lat2, lon2) = cpr_local(false, (ae, be), (52.258, 3.918));
        assert!((lat2 - 52.2572).abs() < 1e-3 && (lon2 - 3.91937).abs() < 1e-3, "{lat2} {lon2}");
    }

    #[test]
    fn cpr_edges() {
        // Even 0 with odd 0.67 maps both latitudes to ~120 degrees: no valid position.
        assert_eq!(cpr_global((0, 0), ((0.67 * CPR_MAX) as u32, 0), false), None);
        // Across the antimeridian a local decode wraps into [-180, 180).
        let b = crate::synth::position(1, 0.0, -179.5, 10_000, false);
        let (odd, la, lo) = decode(&b, 1).cpr.unwrap();
        let (lat, lon) = cpr_local(odd, (la, lo), (0.0, 179.5));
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
