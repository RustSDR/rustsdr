//! Location data carried as packet data: IPv4/UDP (full or DMR-compressed, TS 102 361-3), the
//! Motorola LRRP position report (UDP port 4001), the ETSI LIP short and long location reports
//! (UDP port 5017), and the ETSI short NMEA report of a DMR Tier III UDT (TS 102 361-4 B.3.6).
//! Protocol-independent: P25's port 49198 reports can reuse [`lrrp`].
//!
//! The LRRP token table and the LIP report layouts are ported from SDRTrunk
//! `module/decode/ip/mototrbo/lrrp/token/*` and `module/decode/tetra/message/sds/lip/*`
//! (GPL-3.0-or-later, © Dennis Sheirer); their unit tests became the tests below.

use crate::Gps;

/// What a location message said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub what: String,
    pub gps: Option<Gps>,
    pub heading_deg: Option<f32>,
    pub speed_raw: Option<u16>,
    /// UTC, "YYYY-MM-DD hh:mm:ss" or "hh:mm:ss".
    pub time: Option<String>,
}

/// UDP ports of MOTOTRBO and ETSI data services (TS 102 361-3, vendor documentation).
pub fn port_name(port: u16) -> Option<&'static str> {
    Some(match port {
        4001 => "location (LRRP)",
        4004 => "XCMP",
        4005 => "registration (ARS)",
        4007 => "text message (TMS)",
        4008 => "telemetry",
        4009 => "over-the-air programming",
        4012 => "battery management",
        4013 => "job tickets",
        5016 => "ETSI text",
        5017 => "ETSI location (LIP)",
        49198 => "P25 location",
        _ => return None,
    })
}

/// A full IPv4 header (no options) + UDP: (source port, destination port, payload).
pub fn ipv4_udp(b: &[u8]) -> Option<(u16, u16, &[u8])> {
    let ihl = (*b.first()? & 15) as usize * 4;
    if b[0] >> 4 != 4 || ihl < 20 || b.len() < ihl + 8 || b[9] != 17 {
        return None;
    }
    let total = (u16::from_be_bytes([b[2], b[3]]) as usize).min(b.len());
    let u = &b[ihl..total.max(ihl + 8)];
    Some((
        u16::from_be_bytes([u[0], u[1]]),
        u16::from_be_bytes([u[2], u[3]]),
        &u[8..],
    ))
}

/// DMR UDP/IPv4 compressed header (SAP 3, TS 102 361-3 §7.2.3): (source port, destination
/// port, payload).
pub fn compressed_udp(b: &[u8]) -> Option<(u16, u16, &[u8])> {
    let port = |id: u8| match id {
        1 => Some(5016),
        2 => Some(5017),
        _ => None,
    };
    let (spid, dpid) = (*b.get(3)? & 0x7F, *b.get(4)? & 0x7F);
    let mut at = 5;
    let mut next = |id: u8| {
        if id == 0 {
            let p = u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]);
            at += 2;
            Some(p)
        } else {
            // Manufacturer IDs (0x5F–0x7F) have no public port: report them as 0.
            Some(port(id).unwrap_or(0))
        }
    };
    let (sp, dp) = (next(spid)?, next(dpid)?);
    Some((sp, dp, &b[at..]))
}

fn lat_of(v: u32) -> f64 {
    let m = (v & 0x7FFF_FFFF) as f64 * 180.0 / 4_294_967_296.0;
    if v >> 31 == 1 { -m } else { m }
}

fn lon_of(v: u32) -> f64 {
    v as i32 as f64 * 360.0 / 4_294_967_296.0
}

/// A 7-bit varint (high bit = more octets follow, most significant group first): (value, octets).
fn varint(b: &[u8]) -> Option<(u32, usize)> {
    let mut v = 0u32;
    for (k, &c) in b.iter().take(5).enumerate() {
        v = v << 7 | (c & 0x7F) as u32;
        if c & 0x80 == 0 {
            return Some((v, k + 1));
        }
    }
    None
}

/// A Motorola LRRP message (UDP 4001): type, length, tokens. Token IDs and lengths as SDRTrunk's
/// `lrrp/token` classes read them; an unknown response token stops the parse (its length is not
/// known) and what was read so far is kept.
pub fn lrrp(b: &[u8]) -> Option<Report> {
    let (&ty, &len) = (b.first()?, b.get(1)?);
    let end = (2 + len as usize).min(b.len());
    let mut r = Report {
        what: match ty {
            0x04 | 0x05 => "LRRP location request",
            0x07 => "LRRP location",
            0x09 => "LRRP periodic reports requested",
            0x0B => "LRRP periodic reports accepted",
            0x0D => "LRRP periodic location",
            0x0F => "LRRP periodic reports stopped (request)",
            0x11 => "LRRP periodic reports stopped",
            0x14 | 0x15 => "LRRP protocol version",
            _ => "LRRP message",
        }
        .into(),
        ..Default::default()
    };
    let mut i = 2;
    // Requests (from the dispatcher; also unknown types): parameters, and one-octet flags naming
    // the fields wanted.
    if !matches!(ty, 0x07 | 0x0B | 0x0D | 0x11 | 0x15) {
        while i < end {
            let t = b[i];
            i += 1;
            match t {
                0x22 => i += 1 + *b.get(i)? as usize,
                0x31 | 0x78 | 0x42 | 0x44 => {
                    let (v, n) = varint(b.get(i..end)?)?;
                    i += n;
                    match t {
                        0x31 => r.what += &format!(" · every {v} s"),
                        0x78 => r.what += &format!(" · every {v} m"),
                        _ => {}
                    }
                }
                0x4A => {
                    r.what += match *b.get(i)? {
                        0x02 => " · on emergency",
                        0x42 => " · on a pin change",
                        0x50 => " · on PTT",
                        0x51 => " · on PTT or emergency",
                        _ => " · on a trigger",
                    };
                    i += 1;
                }
                0x61 | 0x73 => i += 1,
                _ => {}
            }
        }
        return Some(r);
    }
    let u32at =
        |i: usize| -> Option<u32> { Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?)) };
    while i < end {
        let t = b[i];
        i += 1;
        let n = match t {
            0x22 => 1 + *b.get(i)? as usize,
            0x23 | 0x36 | 0x56 => 1,
            0x34 => 5,
            0x37 => {
                if b.get(i)? & 0x80 != 0 {
                    2
                } else {
                    1
                }
            }
            0x38 | 0x3A | 0x50 | 0x52 | 0x54 | 0x57 | 0x62 | 0x64 => 0,
            // Circle-2d (radius 2), point-2d, point-3d (altitude 3), circle-3d (radius, altitude
            // and its accuracy 2 each, then one octet).
            0x51 => 10,
            0x66 => 8,
            0x69 => 11,
            0x55 => 15,
            0x6C => 2,
            _ => break,
        };
        let v = b.get(i..i + n)?;
        match t {
            0x34 => {
                let x = v.iter().fold(0u64, |a, &c| a << 8 | c as u64);
                r.time = Some(format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    x >> 26,
                    x >> 22 & 15,
                    x >> 17 & 31,
                    x >> 12 & 31,
                    x >> 6 & 63,
                    x & 63
                ));
            }
            0x37 => {
                let code = if n == 2 {
                    (u16::from_be_bytes([v[0], v[1]]) & 0x7FFF) as u32
                } else {
                    v[0] as u32
                };
                if code != 0 {
                    r.what = format!(
                        "{} · {}",
                        r.what,
                        match code {
                            0x0A => "invalid command".into(),
                            0x0F => "unknown error".into(),
                            0x10 => "no GPS fix".into(),
                            0x16 => "duplicate request".into(),
                            0x200 => "GPS initialising".into(),
                            c => format!("result {c:#x}"),
                        }
                    );
                }
            }
            0x51 | 0x55 | 0x66 | 0x69 => {
                let (la, lo) = (lat_of(u32at(i)?), lon_of(u32at(i + 4)?));
                if la.abs() <= 90.0 && lo.abs() <= 180.0 {
                    r.gps = Some(Gps { lat: la, lon: lo });
                }
            }
            0x56 => r.heading_deg = Some(v[0] as f32 * 2.0),
            // Hundredths of a mile per hour.
            0x6C => r.speed_raw = Some(u16::from_be_bytes([v[0], v[1]])),
            _ => {}
        }
        i += n;
    }
    Some(r)
}

/// An ETSI LIP short or long location report (TS 100 392-18-1) as carried on UDP 5017: the PDU
/// starts at its 2-bit type, with no protocol identifier octet. As SDRTrunk's
/// `LipShortLocationReport` and `LipLongLocationReport` read it, up to the velocity.
pub fn lip(b: &[u8]) -> Option<Report> {
    let mut at = 0;
    let mut rd = |n: usize| -> Option<u32> {
        let v = (at..at + n).try_fold(0u32, |v, i| {
            Some(v << 1 | (b.get(i / 8)? >> (7 - i % 8) & 1) as u32)
        });
        at += n;
        v
    };
    let signed = |v: u32, n: u32| ((v << (32 - n)) as i32 >> (32 - n)) as f64;
    let lon_lat = |lo: u32, la: u32| Gps {
        lat: signed(la, 24) * 180.0 / (1 << 24) as f64,
        lon: signed(lo, 25) * 360.0 / (1 << 25) as f64,
    };
    let kmh = |v: u32| {
        if v <= 28 {
            v as f64
        } else {
            16.0 * 1.038f64.powi(v as i32 - 13)
        }
    };
    let mut r = Report::default();
    let (mut speed, mut heading) = (None, None);
    match rd(2)? {
        0 => {
            r.what = "LIP short location report".into();
            rd(2)?; // time elapsed
            let (lo, la, err) = (rd(25)?, rd(24)?, rd(3)?);
            let (v, dir) = (rd(7)?, rd(4)?);
            if err != 7 {
                r.gps = Some(lon_lat(lo, la));
            }
            if v != 127 {
                (speed, heading) = (Some(v), Some(dir as f32 * 22.5));
            }
        }
        1 if rd(4)? == 3 => {
            r.what = "LIP long location report".into();
            match rd(2)? {
                0 => {}
                1 => _ = rd(2)?,
                2 => {
                    let (d, h, m, s) = (rd(5)?, rd(5)?, rd(6)?, rd(6)?);
                    r.time = Some(format!("{h:02}:{m:02}:{s:02}"));
                    r.what += &format!(" · day {d}");
                }
                _ => return Some(r),
            }
            let shape = rd(4)?;
            if shape == 0 || shape > 10 {
                return Some(r);
            }
            let (Some(lo), Some(la)) = (rd(25), rd(24)) else {
                return Some(r);
            };
            r.gps = Some(lon_lat(lo, la));
            // Fields after the position, by shape: uncertainty 6, ellipse 6+6+8, altitude 1+11,
            // altitude accuracy 3, confidence 3, arc 16+16+8+8, position error 3.
            let skip = match shape {
                1 => 0,
                2 => 6,
                3 => 6 + 6 + 8 + 3,
                4 => 12,
                5 => 6 + 12,
                6 => 6 + 6 + 8 + 12 + 3,
                7 => 6 + 12 + 3,
                8 => 6 + 6 + 8 + 12 + 3 + 3,
                9 => 16 + 16 + 8 + 8 + 3,
                _ => 3,
            };
            if rd(skip).is_none() {
                return Some(r);
            }
            let ty = rd(3).unwrap_or(0);
            if ty != 0 {
                let unc = matches!(ty, 2 | 4 | 6 | 7);
                let v = rd(7)?;
                speed = (v != 127).then_some(v);
                rd(if unc { 3 } else { 0 })?;
                if matches!(ty, 3 | 4 | 7) {
                    rd(8 + if unc { 3 } else { 0 })?;
                }
                if ty >= 5 {
                    heading = Some(rd(8)? as f32 * 360.0 / 256.0);
                }
            }
        }
        _ => return None,
    }
    if let Some(v) = speed {
        r.what += &format!(" · {:.0} km/h", kmh(v));
        (r.speed_raw, r.heading_deg) = (Some(v as u16), heading);
    }
    Some(r)
}

/// ETSI short (UAB 0) or long (UAB 1) NMEA location from a UDT's first appended block.
pub fn nmea_udt(b: &[u8]) -> Option<Report> {
    let v = b.get(..10)?.iter().fold(0u128, |a, &c| a << 8 | c as u128);
    let f = |at: u32, n: u32| (v >> (80 - at - n) & ((1 << n) - 1)) as u32;
    let (enc, north, east, valid) = (f(0, 1), f(1, 1), f(2, 1), f(3, 1));
    let deg = |d: u32, m: u32, mf: u32| d as f64 + (m as f64 + mf as f64 / 10_000.0) / 60.0;
    let lat = deg(f(11, 7), f(18, 6), f(24, 14)) * if north == 1 { 1.0 } else { -1.0 };
    let lon = deg(f(38, 8), f(46, 6), f(52, 14)) * if east == 1 { 1.0 } else { -1.0 };
    let speed = f(4, 7);
    let mut r = Report {
        what: "NMEA location".into(),
        speed_raw: Some(speed as u16),
        time: Some(format!(
            "{:02}:{:02}:{:02}",
            f(66, 5),
            f(71, 6),
            f(77, 3) * 10
        )),
        ..Default::default()
    };
    if enc == 1 {
        r.what = "NMEA location (encrypted)".into();
    } else if valid == 1 && lat.abs() <= 90.0 && lon.abs() <= 180.0 {
        r.gps = Some(Gps { lat, lon });
        r.what = format!("NMEA location · {speed} kn");
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const L1: [u8; 27] = [
        0x07, 0x19, 0x22, 0x03, 0x00, 0x00, 0x01, 0x34, 0x1F, 0xAB, 0x1A, 0xA3, 0xDE, 0x66, 0x4F,
        0x2F, 0x0C, 0xA5, 0x08, 0xEF, 0xFD, 0x3C, 0x56, 0x2D, 0x6C, 0x01, 0x2C,
    ];

    #[test]
    fn l1_lrrp_location() {
        let r = lrrp(&L1).unwrap();
        let g = r.gps.unwrap();
        assert!(
            (g.lat - 55.6761).abs() < 1e-6 && (g.lon - 12.5683).abs() < 1e-6,
            "{g:?}"
        );
        assert_eq!(r.time.as_deref(), Some("2026-12-13 10:15:30"));
        assert_eq!((r.heading_deg, r.speed_raw), (Some(90.0), Some(0x012C)));
        assert_eq!(r.what, "LRRP location");
    }

    #[test]
    fn l2_ipv4_udp_and_l4_compressed_header() {
        let mut ip = vec![
            0x45, 0x00, 0x00, 0x37, 0x00, 0x01, 0x00, 0x00, 0x40, 0x11, 0x10, 0xE9, 0x0C, 0x24,
            0x51, 0x45, 0x0C, 0x00, 0x00, 0x64, 0x0F, 0xA1, 0x0F, 0xA1, 0x00, 0x23, 0x00, 0x00,
        ];
        ip.extend(L1);
        assert_eq!(ipv4_udp(&ip), Some((4001, 4001, &L1[..])));
        let mut c = vec![0x00, 0x01, 0x00, 0x00, 0x00, 0x0F, 0xA1, 0x0F, 0xA1];
        c.extend(L1);
        assert_eq!(compressed_udp(&c), Some((4001, 4001, &L1[..])));
        assert_eq!(
            compressed_udp(&[0, 1, 0, 1, 2]),
            Some((5016, 5017, &[][..]))
        );
    }

    #[test]
    fn l5_short_nmea() {
        let r = nmea_udt(&[0x71, 0x4D, 0xE8, 0x58, 0x70, 0x32, 0x20, 0xF5, 0x14, 0x7B]).unwrap();
        let g = r.gps.unwrap();
        assert!(
            (g.lat - 55.6761).abs() < 1e-6 && (g.lon - 12.5683).abs() < 1e-6,
            "{g:?}"
        );
        assert_eq!(
            (r.speed_raw, r.time.as_deref()),
            (Some(10), Some("10:15:30"))
        );
    }

    fn hex(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    /// SDRTrunk `LRRPPacketTest`: two triggered location start requests captured on air.
    #[test]
    fn lrrp_requests_from_sdrtrunk() {
        let r = lrrp(&hex("09112203FFFFEE524464429C10625734318458")).unwrap();
        assert_eq!(r.what, "LRRP periodic reports requested · every 600 s");
        let r = lrrp(&hex("09102203FFFF02524464429C106257344A02")).unwrap();
        assert_eq!(r.what, "LRRP periodic reports requested · on emergency");
        // The same body under a response type: no position is made up.
        let r = lrrp(&hex("07102203FFFF02524464429C106257344A02")).unwrap();
        assert_eq!(r.gps, None);
    }

    /// Bits MSB first, as (value, width) fields.
    fn pack(fields: &[(u32, usize)]) -> Vec<u8> {
        let bits: Vec<u8> = fields
            .iter()
            .flat_map(|&(v, n)| (0..n).rev().map(move |k| (v >> k & 1) as u8))
            .collect();
        bits.chunks(8)
            .map(|c| c.iter().enumerate().fold(0, |a, (k, &b)| a | b << (7 - k)))
            .collect()
    }

    const LAT: f64 = -33.8568;
    const LON: f64 = 151.2153;
    fn lat24() -> u32 {
        (LAT * (1 << 24) as f64 / 180.0).round() as i32 as u32 & 0xFF_FFFF
    }
    fn lon25() -> u32 {
        (LON * (1 << 25) as f64 / 360.0).round() as i32 as u32 & 0x1FF_FFFF
    }

    /// SDRTrunk `LipTest`, without the TETRA protocol identifier octet (UDP 5017 carries none).
    #[test]
    fn lip_short_report() {
        let short = |err| {
            pack(&[
                (0, 2),
                (0, 2),
                (lon25(), 25),
                (lat24(), 24),
                (err, 3),
                (38, 7),
                (4, 4),
                (0, 1),
                (3, 8),
            ])
        };
        let r = lip(&short(1)).unwrap();
        let g = r.gps.unwrap();
        assert!(
            (g.lat - LAT).abs() < 2e-5 && (g.lon - LON).abs() < 2e-5,
            "{g:?}"
        );
        assert_eq!((r.heading_deg, r.speed_raw), (Some(90.0), Some(38)));
        assert_eq!(r.what, "LIP short location report · 41 km/h");
        assert_eq!(lip(&short(7)).unwrap().gps, None);
    }

    #[test]
    fn lip_long_report() {
        let b = pack(&[
            (1, 2),
            (3, 4),
            (2, 2),
            (9, 5),
            (14, 5),
            (5, 6),
            (30, 6),
            (5, 4),
            (lon25(), 25),
            (lat24(), 24),
            (10, 6),
            (0, 1),
            (1201, 11),
            (5, 3),
            (20, 7),
            (64, 8),
            (1, 1),
            (0, 1),
            (2, 8),
        ]);
        let r = lip(&b).unwrap();
        let g = r.gps.unwrap();
        assert!(
            (g.lat - LAT).abs() < 2e-5 && (g.lon - LON).abs() < 2e-5,
            "{g:?}"
        );
        assert_eq!((r.heading_deg, r.speed_raw), (Some(90.0), Some(20)));
        assert_eq!(r.time.as_deref(), Some("14:05:30"));
        assert_eq!(r.what, "LIP long location report · day 9 · 20 km/h");
        // Cut inside the latitude: no position; no shape: none either.
        let cut = pack(&[
            (1, 2),
            (3, 4),
            (1, 2),
            (0, 2),
            (1, 4),
            (lon25(), 25),
            (lat24() >> 14, 10),
        ]);
        assert_eq!(lip(&cut).unwrap().gps, None);
        let none = pack(&[
            (1, 2),
            (3, 4),
            (0, 2),
            (0, 4),
            (0, 3),
            (0, 1),
            (0, 1),
            (0, 8),
        ]);
        assert_eq!(lip(&none).unwrap().gps, None);
    }

    #[test]
    fn requests_and_unknown_tokens_do_not_invent_positions() {
        assert_eq!(lrrp(&[0x05, 0x03, 0x22, 0x01, 0x07]).unwrap().gps, None);
        let r = lrrp(&[0x07, 0x04, 0x22, 0x01, 0x07, 0x99]).unwrap();
        assert_eq!(r.gps, None);
        assert!(lrrp(&[0x07]).is_none());
    }
}
