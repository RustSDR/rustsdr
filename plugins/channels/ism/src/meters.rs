//! Utility meters outside Wireless M-Bus. 902–928 MHz (North America): Itron ERT SCM, SCM+ and
//! IDM, Neptune R900, Badger ORION and ORION Endpoint, Mueller Hot Rod, Arad / Master Meter
//! Dialog3G, Elster / Honeywell R2S and REXU, Landis+Gyr Gridstream. 868 MHz: Apator Metra E-ITN 30
//! and E-RM 30, Flowis. Receive only.
//!
//! The ID is the meter's own number as the frame gives it, as for Wireless M-Bus meters. Values:
//! `consumption` (the meter's own count, unit set by the utility), `volume_m3`, `volume_gal`,
//! `meter_type`, `leak`, tamper and status flags. Every decoder checks the frame's CRC or digest
//! before it accepts; the Neptune R900 has none, but each of its 42 symbols must be one of six code
//! words. Encrypted frames (Elster class 0x56, Gridstream CI 0x52) show the addresses and
//! `encrypted` only.
//!
//! shortcut: the ORION Endpoint GIF2020 (5 µs a bit) is too fast for the front end (the packet
//! channel `badger_orion` reads it); IDM and NetIDM frames cannot be told apart, so both show the
//! IDM fields; Arad digests with bit errors are
//! rejected, not repaired; Elster neighbour tables and hour counters, the Gridstream WAN fields and
//! the IDM interval lists are left out. Silver Spring mesh frames are not decoded (their scrambler
//! seed would have to be searched).

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p, word};
use crate::tpms::line;
use crate::weather::{Row, after, nrz, take};
use sdr_dsp::crc::{crc16, crc16_bits, crc16_lsb};
use serde_json::json;

/// ERT IDM frames run to about 1100 pulses.
const ALL: &[(usize, usize)] = &[(20, 2048)];

/// Tried after all the other protocols.
pub static PROTOCOLS: &[Proto] = &[
    p("ert_scm", ALL, None, Any, Some(ert_scm)),
    p("ert_scmplus", ALL, None, Any, Some(ert_scmplus)),
    p("ert_idm", ALL, None, Any, Some(ert_idm)),
    p("neptune_r900", ALL, None, Any, Some(neptune_r900)),
    p(
        "mueller_hotrod",
        ALL,
        None,
        Any,
        Some(|p| mueller_hotrod(&nrz(p, 26.0))),
    ),
    p(
        "badger_orion",
        ALL,
        None,
        Any,
        Some(|p| badger_orion(&nrz(p, 10.0))),
    ),
    p(
        "badger_orion_endpoint",
        ALL,
        None,
        Any,
        Some(|p| orion_endpoint(&nrz(p, 10.0))),
    ),
    p(
        "apator_eitn30",
        ALL,
        None,
        Any,
        Some(|p| apator(&nrz(p, 25.0), 0x11)),
    ),
    p(
        "apator_erm30",
        ALL,
        None,
        Any,
        Some(|p| apator(&nrz(p, 25.0), 0x13)),
    ),
    p("flowis", ALL, None, Any, Some(|p| flowis(&nrz(p, 10.0)))),
    p("arad_dialog3g", ALL, None, Any, Some(arad_dialog3g)),
    p("elster_r2s", ALL, None, Any, Some(elster_r2s)),
    p("gridstream", ALL, None, Any, Some(gridstream)),
];

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn le(b: &[u8]) -> u32 {
    b.iter().rev().fold(0, |a, &x| a << 8 | x as u32)
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0, |a, &x| a << 8 | x as u32)
}

/// The fixed IBM (PN9) whitening sequence that Apator and Badger XOR over their frames.
const PN9: [u8; 23] = [
    0xFF, 0xE1, 0x1D, 0x9A, 0xED, 0x85, 0x33, 0x24, 0xEA, 0x7A, 0xD2, 0x39, 0x70, 0x97, 0x57, 0x0A,
    0x54, 0x7D, 0x2D, 0xD8, 0x6D, 0x0D, 0xBA,
];

/// Manchester data after the first `n` bits of `sync` (a 1 is sent high then low): the burst's
/// line at `half_us` a chip in both polarities, the sync found as chips, data up to the first
/// invalid chip pair.
fn mc_after(p: &[u32], half_us: f64, sync: &[u8], n: usize) -> Vec<Row> {
    let want: Row = (0..n)
        .flat_map(|i| {
            let b = sync[i / 8] >> (7 - i % 8) & 1 == 1;
            [b, !b]
        })
        .collect();
    nrz(p, half_us)
        .into_iter()
        .filter_map(|l| {
            let at = l.windows(want.len()).position(|w| w == want.as_slice())? + want.len();
            Some(
                l[at..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .take_while(|c| c[0] != c[1])
                    .map(|c| c[0])
                    .collect(),
            )
        })
        .collect()
}

/// ERT endpoint type (low nibble) → what the meter measures.
fn ert_kind(t: u8) -> &'static str {
    match t & 15 {
        4 | 5 | 7 | 8 => "electric",
        0 | 1 | 2 | 9 | 12 => "gas",
        3 | 11 | 13 => "water",
        _ => "unknown",
    }
}

/// Itron ERT SCM, 912–920 MHz OOK Manchester (half-bit 30 µs): 21-bit preamble 1F2A60, then ID
/// high 2 bits, reserved, physical tamper 2, ERT type 4, encoder tamper 2, consumption 24, ID low
/// 24, CRC-16 (0x6F63, init 0) over all of it = 0.
fn ert_scm(p: &[u32]) -> Option<Decoded> {
    mc_after(p, 30.0, &[0xF9, 0x53, 0x00], 21)
        .iter()
        .find_map(|d| {
            let d = d.get(..75)?;
            if crc16_bits(d.iter().copied(), 0x6F63, 0) != 0 || !d[..59].contains(&true) {
                return None;
            }
            let f = |at: usize, n: usize| word(&d[at..at + n]);
            let t = f(5, 4) as u8;
            Some(
                Decoded::new("ert_scm", (f(0, 2) << 24 | f(35, 24)).to_string())
                    .value("meter_type", json!(ert_kind(t)))
                    .value("ert_type", json!(t))
                    .value("consumption", json!(f(11, 24)))
                    .value("physical_tamper", json!(f(3, 2)))
                    .value("encoder_tamper", json!(f(9, 2))),
            )
        })
}

/// Itron ERT SCM+, 912.6 MHz OOK Manchester (half-bit 30 µs): sync 16A3, protocol 1E, endpoint
/// type, endpoint ID 32, consumption 32, tamper 16, CRC-16 (0x1021, init 0x0971) from the protocol
/// byte on.
fn ert_scmplus(p: &[u32]) -> Option<Decoded> {
    mc_after(p, 30.0, &[0x16, 0xA3, 0x1E], 24)
        .iter()
        .find_map(|d| {
            if d.len() < 104 {
                return None;
            }
            let mut b = vec![0x1E];
            b.extend(take(d, 0, 13));
            if crc16(&b[..12], 0x1021, 0x0971) != be(&b[12..14]) as u16 {
                return None;
            }
            Some(
                Decoded::new("ert_scmplus", be(&b[2..6]).to_string())
                    .value("meter_type", json!(ert_kind(b[1])))
                    .value("ert_type", json!(b[1]))
                    .value("consumption", json!(be(&b[6..10])))
                    .value("tamper", json!(format!("{:04X}", be(&b[10..12])))),
            )
        })
}

/// Itron ERT IDM (and NetIDM, same frame), 912.6 MHz OOK Manchester (half-bit 30 µs): sync 16A31C,
/// then 87 bytes; endpoint type at byte 6, ID 32 at 7, interval count at 11, last consumption 32 at
/// 27 (from the sync), CRC-16 (0x1021, init 0xD895) over bytes 2–87.
fn ert_idm(p: &[u32]) -> Option<Decoded> {
    mc_after(p, 30.0, &[0x16, 0xA3, 0x1C], 24)
        .iter()
        .find_map(|d| {
            if d.len() < 87 * 8 {
                return None;
            }
            let mut b = vec![0x16, 0xA3, 0x1C];
            b.extend(take(d, 0, 87));
            if crc16(&b[2..88], 0x1021, 0xD895) != be(&b[88..90]) as u16 {
                return None;
            }
            Some(
                Decoded::new("ert_idm", be(&b[7..11]).to_string())
                    .value("meter_type", json!(ert_kind(b[6])))
                    .value("ert_type", json!(b[6]))
                    .value("consumption", json!(be(&b[27..31])))
                    .value("interval_count", json!(b[11])),
            )
        })
}

/// Neptune R900 (E-CODER), 915 MHz OOK, 30 µs a chip (mark = 1): preamble and sync 555555A9666965
/// (with the idle chip before the first mark), then 21 symbols of 8 chips, each two base-6 digits
/// (0011 0101 0110 1100 1010 1001 = 0–5) giving 5 bits: ID 32, ?4, meter type 4, ?3, no-use class
/// 3, backflow 2, consumption 24, wrap 3 (consumption bits 24–26), leak class 3, leak now 2, 24
/// more bits. No check beyond the code words.
fn neptune_r900(p: &[u32]) -> Option<Decoded> {
    let l = line(p, 30.0, false)?;
    let at = after(&l, &[0x55, 0x55, 0x55, 0xA9, 0x66, 0x69, 0x65], 56)
        .filter(|&a| a + 168 <= l.len())?;
    let digit = |n: u8| [0x3, 0x5, 0x6, 0xC, 0xA, 0x9].iter().position(|&c| c == n);
    let mut bits = Row::new();
    for c in take(&l, at, 21) {
        let v = digit(c >> 4)? * 6 + digit(c & 15)?;
        if v >= 32 {
            return None;
        }
        bits.extend((0..5).rev().map(|i| v >> i & 1 == 1));
    }
    let b = take(&bits, 0, 13);
    Some(
        Decoded::new("neptune_r900", be(&b[..4]).to_string())
            .value("meter_type", json!(b[4] & 15))
            .value(
                "consumption",
                json!(((b[9] >> 5) as u32) << 24 | be(&b[6..9])),
            )
            .value("no_use_class", json!(b[5] >> 2 & 7))
            .value("backflow", json!(b[5] & 3))
            .value("leak_class", json!(b[9] >> 2 & 7))
            .value("leak_now", json!(b[9] & 3)),
    )
}

/// Mueller Hot Rod (v1 and v2), 915 MHz FSK NRZ 26 µs: sync FEB100, ID 32, volume 7 BCD digits (US
/// gallons), flags 4, CRC-8 (0x07, init 0) ^ 0x55 over the 8 bytes before it.
fn mueller_hotrod(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xFE, 0xB1, 0x00], 24).filter(|&a| a + 72 <= r.len())?;
        let b = take(r, at, 9);
        if crc8(&b[..8], 0x07) ^ 0x55 != b[8] {
            return None;
        }
        let digits: Vec<u8> = b[4..8]
            .iter()
            .flat_map(|&x| [x >> 4, x & 15])
            .take(7)
            .collect();
        if digits.iter().any(|&d| d > 9) {
            return None;
        }
        let gal = digits.iter().fold(0u32, |a, &d| a * 10 + d as u32);
        Some(
            Decoded::new("mueller_hotrod", hex(&b[..4]))
                .value("volume_gal", json!(gal))
                .value("flags", json!(b[7] & 15)),
        )
    })
}

/// Badger ORION (GIF2006B), 916.45 MHz FSK NRZ 10 µs: sync 543D, then 10 bytes in the 3-out-of-6
/// code of Wireless M-Bus mode T: ID 24 LE, flags, volume 24 LE (gallons), flags, CRC-16
/// (0x3D65, init 0, inverted).
fn badger_orion(rows: &[Row]) -> Option<Decoded> {
    const SIX: [u64; 16] = [
        0x16, 0x0D, 0x0E, 0x0B, 0x1C, 0x19, 0x1A, 0x13, 0x2C, 0x25, 0x26, 0x23, 0x34, 0x31, 0x32,
        0x29,
    ];
    rows.iter().find_map(|r| {
        let at = after(r, &[0x54, 0x3D], 16).filter(|&a| a + 120 <= r.len())?;
        let nib = |k: usize| {
            SIX.iter()
                .position(|&c| c == word(&r[at + 6 * k..at + 6 * k + 6]))
                .map(|n| n as u8)
        };
        let b = (0..10)
            .map(|i| Some(nib(2 * i)? << 4 | nib(2 * i + 1)?))
            .collect::<Option<Vec<u8>>>()?;
        if !crc16(&b[..8], 0x3D65, 0) != be(&b[8..10]) as u16 {
            return None;
        }
        Some(
            Decoded::new("badger_orion", le(&b[..3]).to_string())
                .value("volume_gal", json!(le(&b[4..7])))
                .value("flags_1", json!(b[3]))
                .value("flags_2", json!(b[7])),
        )
    })
}

/// Badger ORION Endpoint (GIF2014W-OSE), 904–925 MHz hopping, FSK NRZ 10 µs: AAAAEC62EC62, then 23
/// bytes XOR PN9: length 0x14, 4 zero bytes, serial 32 LE, flags 24 (bit 5 of the middle byte =
/// leak), reading 32 LE and the reading at the day's start 32 LE (×10 gallons), 0x10, CRC-16
/// (0x8005, init FFFF) over all 23 = 0. The serial range tells the endpoint model.
fn orion_endpoint(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at =
            after(r, &[0xAA, 0xAA, 0xEC, 0x62, 0xEC, 0x62], 48).filter(|&a| a + 184 <= r.len())?;
        let b: Vec<u8> = take(r, at, 23)
            .iter()
            .zip(PN9)
            .map(|(x, k)| x ^ k)
            .collect();
        if crc16(&b, 0x8005, 0xFFFF) != 0 {
            return None;
        }
        let id = le(&b[5..9]);
        let model = match id / 1_000_000 {
            30..=59 => "ME or SE",
            60..=69 => "Mobile M",
            70..=89 => "Classic (CE)",
            110..=119 => "LTE",
            120..=129 => "LTE-M or LTE-MS",
            130..=139 => "C or CS",
            140..=148 => "HLA",
            149 => "HLC",
            150..=159 => "HLB",
            160..=169 => "HLD",
            170..=179 => "HLFX",
            180..=189 => "HLG",
            _ => "unknown",
        };
        let d = Decoded::new("badger_orion_endpoint", id.to_string())
            .value("model", json!(model))
            .value("volume_gal", json!(le(&b[12..16]) as u64 * 10))
            .value("leak", json!(b[10] & 0x20 != 0));
        let day = le(&b[16..20]);
        Some(if day != 0 {
            d.value("day_start_gal", json!(day as u64 * 10))
        } else {
            d
        })
    })
}

/// Apator Metra E-ITN 30 heat cost allocator (`len` 0x11) and E-RM 30 water meter (0x13), 868 MHz
/// FSK NRZ 25 µs: AAAA699A, then XOR PN9: length, `len` bytes, CRC-16 (0x8005, init FFFF) over
/// length and payload; then each payload nibble through a fixed table. ID 32 LE ^ 0x38000000 (E-ITN)
/// or ^ 0x30000000 (E-RM). E-ITN: last year's units LE16 at 4, current units LE16 at 10, date at 12.
/// E-RM: volume (LE32 & 0x0FFFFFFF) >> 3 litres at 4, date at 15. Dates: year−2000 7, month 4, day 5.
fn apator(rows: &[Row], len: usize) -> Option<Decoded> {
    const NIB: [u8; 16] = [
        0x0, 0x7, 0xF, 0x9, 0xE, 0xD, 0x3, 0x4, 0x2, 0x6, 0xC, 0xB, 0x1, 0x8, 0xA, 0x5,
    ];
    rows.iter().find_map(|r| {
        let at =
            after(r, &[0xAA, 0xAA, 0x69, 0x9A], 32).filter(|&a| a + 8 * (len + 3) <= r.len())?;
        let f: Vec<u8> = take(r, at, len + 3)
            .iter()
            .zip(PN9)
            .map(|(x, k)| x ^ k)
            .collect();
        if f[0] as usize != len || crc16(&f[..len + 1], 0x8005, 0xFFFF) != be(&f[len + 1..]) as u16
        {
            return None;
        }
        let p: Vec<u8> = f[1..=len]
            .iter()
            .map(|&x| NIB[(x >> 4) as usize] << 4 | NIB[(x & 15) as usize])
            .collect();
        let date = |i: usize| {
            let v = le(&p[i..i + 2]);
            json!(format!(
                "{}-{:02}-{:02}",
                2000 + (v >> 9),
                v >> 5 & 15,
                v & 31
            ))
        };
        Some(if len == 0x11 {
            Decoded::new("apator_eitn30", format!("{:09}", le(&p[..4]) ^ 0x3800_0000))
                .value("units", json!(le(&p[10..12])))
                .value("units_last_year", json!(le(&p[4..6])))
                .value("date", date(12))
        } else {
            Decoded::new("apator_erm30", format!("{:09}", le(&p[..4]) ^ 0x3000_0000))
                .value(
                    "volume_m3",
                    json!(((le(&p[4..8]) & 0x0FFF_FFFF) >> 3) as f64 / 1000.0),
                )
                .value("date", date(15))
        })
    })
}

/// Flowis water meter, 868 MHz FSK NRZ 10 µs: AAAA D391D391, length, then length bytes and a
/// CRC-16 (0x8005, init FFFF) over length and payload. Type 1: ID 32 LE at 2, device time packed in
/// bytes 7–10 (seconds 6, minutes 6, hours 5, day 5, month 4, year−2000 6, LSB first), volume 24
/// LE litres at 11, backflow at 14, alarm at 15.
fn flowis(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91], 48)?;
        let len = take(r, at, 1)[0] as usize;
        if len < 15 || at + 8 * (len + 3) > r.len() {
            return None;
        }
        let b = take(r, at, len + 3);
        if b[1] != 1 || crc16(&b[..len + 1], 0x8005, 0xFFFF) != be(&b[len + 1..]) as u16 {
            return None;
        }
        let t = le(&b[7..11]);
        let time = format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}",
            2000 + (t >> 26),
            t >> 22 & 15,
            t >> 17 & 31,
            t >> 12 & 31,
            t >> 6 & 63,
            t & 63
        );
        Some(
            Decoded::new("flowis", le(&b[2..6]).to_string())
                .value("volume_m3", json!(le(&b[11..14]) as f64 / 1000.0))
                .value("device_time", json!(time))
                .value("backflow", json!(b[14]))
                .value("alarm", json!(b[15])),
        )
    })
}

/// The per-bit keys of the Arad digest: a 40-bit LFSR rolled left (taps at bits 39, 31 and 23),
/// 0x3037889DD8 for the last of the 88 payload bits, running back to the first.
fn arad_keys() -> [u64; 88] {
    let mut k = [0u64; 88];
    let mut key = 0x30_3788_9DD8u64;
    for i in (0..88).rev() {
        k[i] = key;
        let mut next = key << 1 & 0xFF_FFFF_FFFF;
        for (bit, gen_) in [
            (39, 0x00_0140_13F8u64),
            (31, 0x20_1080_D890),
            (23, 0x00_018F_36C8),
        ] {
            if key >> bit & 1 == 1 {
                next ^= gen_;
            }
        }
        key = next;
    }
    k
}

/// Arad / Master Meter Dialog3G, 915 MHz FSK Manchester (half-bit 8.4 µs), every 30 s: sync
/// 3E690AEC7AC8, then flags (bit 5 = leak), serial 24 LE, serial suffix, unit flags, counter 24 LE,
/// 2 more bytes, a 40-bit digest (XOR of the key of every set payload bit) and a trailer. Unit:
/// suffix 0 with flags 0 or 0x40 = 0.01 m³, suffix 0x27 with flags 0 = 0.1 US gallon, else 0.1 m³.
fn arad_dialog3g(p: &[u32]) -> Option<Decoded> {
    mc_after(p, 8.4, &[0x0A, 0xEC, 0x7A, 0xC8], 32)
        .iter()
        .find_map(|d| {
            if d.len() < 128 {
                return None;
            }
            let b = take(d, 0, 16);
            let keys = arad_keys();
            let sum = (0..88)
                .filter(|&i| b[i / 8] >> (7 - i % 8) & 1 == 1)
                .fold(0, |a, i| a ^ keys[i]);
            if sum != be(&b[11..15]) as u64 * 256 + b[15] as u64 {
                return None;
            }
            let n = le(&b[6..9]) as f64;
            let d = Decoded::new("arad_dialog3g", le(&b[1..4]).to_string())
                .value("leak", json!(b[0] & 0x20 != 0))
                .value("serial_suffix", json!(b[4]));
            Some(match (b[4], b[5]) {
                (0, 0 | 0x40) => d.value("volume_m3", json!((n * 0.01 * 100.0).round() / 100.0)),
                (0x27, 0) => d.value("volume_gal", json!((n * 0.1 * 10.0).round() / 10.0)),
                _ => d.value("volume_m3", json!((n * 0.1 * 10.0).round() / 10.0)),
            })
        })
}

/// Bit offsets around the end of the first preamble-like stretch (`run` bits alike in `same`, else
/// alternating), where a frame may start: from 40 bits before its end to 64 after.
fn starts(r: &[bool], same: bool) -> std::ops::Range<usize> {
    let mut n = 0;
    for i in 1..r.len() {
        n = if (r[i] == r[i - 1]) == same { n + 1 } else { 0 };
        if n >= 16 && (i + 1 == r.len() || (r[i + 1] == r[i]) != same) {
            return i.saturating_sub(40)..(i + 64).min(r.len());
        }
    }
    0..0
}

/// Elster / Honeywell R2S and REXU electricity meters, 902–928 MHz hopping. Type 1: FSK Manchester
/// (half-bit 28 µs), bytes XOR 0x55: length (counting itself), flags, source 32, destination 32,
/// data, CRC-16/X-25 low byte first. Type 2: FSK NRZ 7 µs, bytes XOR 0xAA: length 16, ?, source 32,
/// destination 32, ?, data (class at byte 16: 0x56 encrypted), CRC-16/X-25 over `length` bytes.
/// The frame start is found by its check near the end of the preamble. Source bit 31 = mesh relay.
fn elster_r2s(p: &[u32]) -> Option<Decoded> {
    let x25 = |b: &[u8], n: usize| !crc16_lsb(&b[..n], 0x8408, 0xFFFF) == le(&b[n..n + 2]) as u16;
    for l in nrz(p, 28.0) {
        for phase in 0..2 {
            for s in l[phase..].as_chunks::<2>().0.split(|c| c[0] == c[1]) {
                let r: Row = s.iter().map(|c| c[0]).collect();
                for at in starts(&r, true) {
                    let len = (take(&r, at, 1)[0] ^ 0x55) as usize;
                    if !(9..=200).contains(&len) || at + 8 * (len + 2) > r.len() {
                        continue;
                    }
                    let b: Vec<u8> = take(&r, at, len + 2).iter().map(|x| x ^ 0x55).collect();
                    if x25(&b, len) {
                        return Some(elster_out(&b, len, false));
                    }
                }
            }
        }
    }
    for r in nrz(p, 7.0) {
        for at in starts(&r, false) {
            let len = (be(&take(&r, at, 2)) ^ 0xAAAA) as usize;
            if !(12..=200).contains(&len) || at + 8 * (len + 2) > r.len() {
                continue;
            }
            let b: Vec<u8> = take(&r, at, len + 2).iter().map(|x| x ^ 0xAA).collect();
            if x25(&b, len) {
                return Some(elster_out(&b, len, true));
            }
        }
    }
    None
}

fn elster_out(b: &[u8], len: usize, type2: bool) -> Decoded {
    let a = if type2 { 3 } else { 2 };
    let src = be(&b[a..a + 4]);
    let d = Decoded::new("elster_r2s", src.to_string())
        .value("collector", json!(be(&b[a + 4..a + 8]).to_string()))
        .value("mesh", json!(src >> 31 == 1));
    if type2 {
        let class = (src >> 31 == 0 && len > 16).then(|| b[16]);
        return match class {
            Some(0x56) => d.value("encrypted", json!(true)),
            Some(c) => d.value("class", json!(c)),
            None => d,
        };
    }
    if len == 40 && b[1] == 0x08 && be(&b[6..10]) == 0 {
        return d.cmd("beacon");
    }
    // Hourly use: a 0x33-byte sub-command 0xCE at byte 16 (plain meter reports only).
    if src >> 31 == 0 && len >= 17 + 0x33 && b[16] == 0x33 && b[18] == 0xCE {
        let c = &b[17..17 + 0x33];
        let n = (c[9] as usize).min(17);
        let h: Vec<f64> = (0..n)
            .map(|i| be(&c[10 + 2 * i..12 + 2 * i]) as f64 / 100.0)
            .collect();
        return d.value("hourly_kwh", json!(h));
    }
    d
}

/// Landis+Gyr Gridstream, 902–928 MHz FSK NRZ at 9.6, 19.2 or 38.4 kbit/s: AAAA and sync 005FF
/// (v4, 36 bits) or 007FF8 (v5, 37 bits), then UART bytes (start bit, 8 data bits LSB first, stop
/// bit): 0x2A, subtype (0x55, 0xD2, 0xD5), length (8 bits for 0xD2, else 16), CI, payload, CRC-16
/// (0x1021) whose initial value is the utility's network. 0xD2 with CI 0x52 is AES-encrypted.
fn gridstream(p: &[u32]) -> Option<Decoded> {
    const NETWORKS: [(u16, &str); 16] = [
        (0xE623, "Evergy Missouri West"),
        (0x5FD6, "Oncor"),
        (0xD553, "Austin Energy"),
        (0x45F8, "CoServ"),
        (0x62C1, "Hydro-Québec"),
        (0x23D1, "Seattle City Light"),
        (0x2C22, "Southern California Edison"),
        (0x142A, "Puget Sound Energy"),
        (0x47F7, "PPL Electric"),
        (0x22C6, "PSEG Long Island"),
        (0x8819, "Alameda Municipal Power"),
        (0x4E2D, "We Energies"),
        (0x1D65, "APS"),
        (0xB9A9, "Coles-Moultrie Electric Co-op"),
        (0xD1FF, "PSEG New Jersey"),
        (0xBA1F, "United Cooperative Services"),
    ];
    for t in [104.0, 52.0, 22.0] {
        for r in nrz(p, t) {
            let Some(mut i) = after(&r, &[0xAA, 0xAA, 0x00, 0x5F, 0xF0], 36)
                .or_else(|| after(&r, &[0xAA, 0xAA, 0x00, 0x7F, 0xF8], 37))
            else {
                continue;
            };
            let mut b = Vec::new();
            while i + 10 <= r.len() && !r[i] && r[i + 9] {
                b.push((1..9).rev().fold(0u8, |a, k| a << 1 | r[i + k] as u8));
                i += 10;
            }
            if b.len() < 5 || b[0] != 0x2A {
                continue;
            }
            let short = b[1] == 0xD2;
            let (len, at) = if short {
                (b[2] as usize, 3)
            } else {
                (be(&b[2..4]) as usize, 4)
            };
            if short && b[3] == 0x52 {
                return Some(
                    Decoded::new("gridstream", String::new()).value("encrypted", json!(true)),
                );
            }
            if len < 3 || b.len() < at + len {
                continue;
            }
            let crc = be(&b[at + len - 2..at + len]) as u16;
            let Some((net, name)) = NETWORKS
                .iter()
                .find(|n| crc16(&b[at..at + len - 2], 0x1021, n.0) == crc)
            else {
                continue;
            };
            let (id, uptime) = match b[1] {
                0x55 if len >= 24 => (hex(&b[24..28]), Some(be(&b[18..22]))),
                0xD5 if len >= 9 => (hex(&b[9..13]), (len == 0x47).then(|| be(&b[22..26]))),
                _ => (String::new(), None),
            };
            let d = Decoded::new("gridstream", id)
                .value("network", json!(format!("{net:04X}")))
                .value("utility", json!(name))
                .value("subtype", json!(b[1]));
            return Some(match uptime {
                Some(u) => d.value("uptime_s", json!(u)),
                None => d,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::route;
    use crate::tpms::synth::{bits, mca, pulses};
    use crate::weather::tests::row;
    use serde_json::Value;

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn is(p: &[u32], proto: &str) -> Decoded {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {proto}"));
        assert_eq!(d.protocol, proto);
        d
    }

    fn not(p: &[u32], proto: &str) {
        assert!(
            dec(p).is_none_or(|d| d.protocol != proto),
            "{proto} accepted a bad frame"
        );
    }

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    /// FSK NRZ pulses of `bytes` at `t` µs a bit.
    fn fsk(bytes: &[u8], t: u32) -> Vec<u32> {
        pulses(&bits(bytes), t)
    }

    /// OOK Manchester pulses of `bits` (preceded by a few zero bits) at 30 µs a half-bit.
    fn ert(b: &[bool]) -> Vec<u32> {
        let mut l = vec![false; 4];
        l.extend(b);
        pulses(&mca(&l), 30)
    }

    fn scm_bits(id: u32, t: u64, cons: u64, bad: bool) -> Vec<bool> {
        use crate::decoders::synth::bits_of;
        let mut d = bits_of(id as u64 >> 24, 2);
        d.extend(bits_of(0, 3));
        d.extend(bits_of(t, 4));
        d.extend(bits_of(0, 2));
        d.extend(bits_of(cons, 24));
        d.extend(bits_of(id as u64 & 0xFF_FFFF, 24));
        // Five zero bits ahead make 80 bits, which the CRC (initial 0) does not notice.
        let mut padded = vec![false; 5];
        padded.extend(&d);
        let c = crc16(&take(&padded, 0, 8)[..8], 0x6F63, 0);
        d.extend(bits_of(c as u64, 16));
        d[20] ^= bad;
        let mut f = bits_of(0x1F2A60, 21);
        f.extend(d);
        f
    }

    #[test]
    fn ert_scm_frame() {
        let d = is(&ert(&scm_bits(0x2AB_CDEF, 7, 123_456, false)), "ert_scm");
        assert_eq!(d.id, 0x2AB_CDEFu32.to_string());
        assert_eq!(
            (val(&d, "meter_type"), val(&d, "consumption")),
            (json!("electric"), json!(123_456))
        );
        not(&ert(&scm_bits(0x2AB_CDEF, 7, 123_456, true)), "ert_scm");
    }

    fn scmplus(bad: bool) -> Vec<u32> {
        let mut b = vec![
            0x1E, 0xAB, 0x04, 0x10, 0xD3, 0x5B, 0x00, 0x00, 0x1A, 0xE3, 0x49, 0x00,
        ];
        b.extend(crc16(&b, 0x1021, 0x0971).to_be_bytes());
        b[5] ^= bad as u8;
        let mut f = vec![0x16, 0xA3];
        f.extend(b);
        ert(&bits(&f))
    }

    #[test]
    fn ert_scmplus_frame() {
        let d = is(&scmplus(false), "ert_scmplus");
        assert_eq!(
            (d.id.as_str(), val(&d, "consumption"), val(&d, "meter_type")),
            ("68211547", json!(6883), json!("water"))
        );
        not(&scmplus(true), "ert_scmplus");
    }

    fn idm(bad: bool) -> Vec<u32> {
        let mut b = vec![
            0x16, 0xA3, 0x1C, 0x5C, 0xC6, 0x04, 0x07, 0x00, 0xAC, 0x17, 0x1D, 0xF6,
        ];
        b.resize(27, 0x11);
        b.extend(339_972u32.to_be_bytes());
        b.resize(88, 0x22);
        b.extend(crc16(&b[2..], 0x1021, 0xD895).to_be_bytes());
        b[40] ^= bad as u8;
        ert(&bits(&b))
    }

    #[test]
    fn ert_idm_frame() {
        let p = idm(false);
        // Longer than the front end's old 1024-pulse limit.
        assert!(p.len() > 1024, "{}", p.len());
        let d = is(&p, "ert_idm");
        assert_eq!(
            (d.id.as_str(), val(&d, "consumption"), val(&d, "meter_type")),
            ("11278109", json!(339_972), json!("electric"))
        );
        not(&idm(true), "ert_idm");
    }

    /// The whole receiver at 2.4 MS/s: an IDM burst (1100 pulses at 30 µs) in one piece.
    #[test]
    fn ert_idm_through_rf() {
        use crate::IsmPlugin;
        use sdr_core::Complex32;
        use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
        let rate = 2_400_000.0;
        let mut ch = IsmPlugin.create(Value::Null, rate).unwrap();
        let mut iq = crate::frontend::tests::render(&[idm(false)], rate, false, 50_000.0, 0.03);
        iq.extend(vec![Complex32::default(); (rate * 0.6) as usize]);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        let got: Vec<&Value> = out
            .events
            .iter()
            .filter(|e| e.kind == "ism")
            .map(|e| &e.payload)
            .collect();
        assert_eq!(
            got.len(),
            1,
            "{:?}",
            out.events.iter().map(|e| &e.kind).collect::<Vec<_>>()
        );
        assert_eq!(
            (got[0]["protocol"].as_str(), got[0]["id"].as_str()),
            (Some("ert_idm"), Some("11278109"))
        );
    }

    fn r900(fields: &[u8; 13], bad: bool) -> Vec<u32> {
        const CODE: [u8; 6] = [0x3, 0x5, 0x6, 0xC, 0xA, 0x9];
        let mut l = bits(&[0x55, 0x55, 0x55, 0xA9, 0x66, 0x69, 0x65]);
        let all = bits(fields);
        for k in 0..21 {
            let v = all.get(5 * k..5 * k + 5).map_or(0, word) as usize;
            let byte = CODE[v / 6] << 4 | if bad && k == 9 { 0xF } else { CODE[v % 6] };
            l.extend(bits(&[byte]));
        }
        // The idle chip before the first mark is part of the pattern.
        pulses(&l[1..], 30)
    }

    #[test]
    fn neptune_r900_frame() {
        let f = [
            0x5A, 0x3C, 0x1E, 0x0F, 0x0E, 0x0A, 0x01, 0x23, 0x45, 0x06, 0, 0, 0,
        ];
        let d = is(&r900(&f, false), "neptune_r900");
        assert_eq!(d.id, 0x5A3C_1E0Fu32.to_string());
        assert_eq!(
            (
                val(&d, "consumption"),
                val(&d, "backflow"),
                val(&d, "leak_class"),
                val(&d, "leak_now")
            ),
            (json!(0x01_2345), json!(2), json!(1), json!(2))
        );
        not(&r900(&f, true), "neptune_r900");
    }

    #[test]
    fn mueller_hotrod_examples() {
        // Rows heard from a Hot Rod v2: ID 14426616, 497890 gallons; the last with a flipped bit.
        let d = mueller_hotrod(&[row("ffffffffffd62002884cc2c092f1201f80", 136)]).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "volume_gal")),
            ("14426616", json!(497_890))
        );
        let d = mueller_hotrod(&[row("000002aabfac40051099858125e54015c0", 134)]).unwrap();
        assert_eq!(val(&d, "volume_gal"), json!(497_950));
        assert!(mueller_hotrod(&[row("ffffffffffd62002884cc2c092f1211f80", 136)]).is_none());
        // The same reading through the router.
        let mut b = vec![0x14, 0x42, 0x66, 0x16, 0x04, 0x97, 0x89, 0x00];
        b.push(crc8(&b, 7) ^ 0x55);
        let mut f = vec![0xAA, 0xAA, 0xAA, 0xFE, 0xB1, 0x00];
        f.extend(b);
        f.push(0x0F);
        assert_eq!(is(&fsk(&f, 26), "mueller_hotrod").id, "14426616");
    }

    fn orion(bad: bool) -> Vec<u32> {
        const SIX: [u8; 16] = [
            0x16, 0x0D, 0x0E, 0x0B, 0x1C, 0x19, 0x1A, 0x13, 0x2C, 0x25, 0x26, 0x23, 0x34, 0x31,
            0x32, 0x29,
        ];
        let mut b = vec![0x39, 0x30, 0x00, 0x00, 0xD2, 0x04, 0x00, 0x80];
        b.extend((!crc16(&b, 0x3D65, 0)).to_be_bytes());
        b[4] ^= bad as u8;
        let mut l = bits(&[0x55, 0x55, 0x55, 0x54, 0x3D]);
        for x in b {
            for n in [x >> 4, x & 15] {
                l.extend(&bits(&[SIX[n as usize]])[2..]);
            }
        }
        l.extend(bits(&[0x55]));
        pulses(&l, 10)
    }

    #[test]
    fn badger_orion_frame() {
        let d = is(&orion(false), "badger_orion");
        assert_eq!(
            (d.id.as_str(), val(&d, "volume_gal")),
            ("12345", json!(1234))
        );
        not(&orion(true), "badger_orion");
    }

    #[test]
    fn badger_orion_endpoint_examples() {
        // Two frames heard from GIF2014W-OSE endpoints, after the AAAAEC62EC62 sync.
        let r = |h: &str| row(&format!("aaaaec62ec62{h}"), 48 + 184);
        let d = orion_endpoint(&[r("ebe11d9aed6d4a4de871933a7823570aaece2dd87d3f4e")]).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "model")),
            ("40466920", json!("ME or SE"))
        );
        assert_eq!(
            (
                val(&d, "volume_gal"),
                val(&d, "day_start_gal"),
                val(&d, "leak")
            ),
            (json!(460_880), json!(460_740), json!(false))
        );
        let d = orion_endpoint(&[r("ebe11d9aed5f997ce87192314262140ab3956ed87d597e")]).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "volume_gal")),
            ("39365338", json!(44_536_820))
        );
        assert!(orion_endpoint(&[r("ebe11d9aed6d4a4de871933a7823570aaece2dd87d3f4f")]).is_none());
        let mut f = vec![0xAA, 0xAA, 0xAA, 0xAA, 0xEC, 0x62, 0xEC, 0x62];
        f.extend([
            0xEB, 0xE1, 0x1D, 0x9A, 0xED, 0x6D, 0x4A, 0x4D, 0xE8, 0x71, 0x93, 0x3A, 0x78, 0x23,
            0x57, 0x0A, 0xAE, 0xCE, 0x2D, 0xD8, 0x7D, 0x3F, 0x4E, 0x00,
        ]);
        assert_eq!(is(&fsk(&f, 10), "badger_orion_endpoint").id, "40466920");
    }

    #[test]
    fn apator_examples() {
        // E-ITN 30 frames after AAAA699A: the second is clean (520 units, last year 2605), the
        // first has a bit error in its CRC.
        let r = |h: &str| row(&format!("aaaa699a{h}"), 32 + 160);
        let d = apator(&[r("eec25edb8e003d1584cadf3478f9300a82bdf557")], 0x11).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("apator_eitn30", "031975929"));
        assert_eq!(
            (val(&d, "units"), val(&d, "units_last_year")),
            (json!(520), json!(2605))
        );
        assert!(val(&d, "date").as_str().unwrap().ends_with("-01-26"));
        assert!(apator(&[r("eec25edb8e003d1584cadf3678f930c1f7bdc6ec")], 0x11).is_none());
        assert!(apator(&[r("eec25edb8e003d1584cadf3478f9300a82bdf557")], 0x13).is_none());
        let mut f = vec![0xAA, 0xAA, 0xAA, 0xAA, 0x69, 0x9A];
        f.extend([
            0xEE, 0xC2, 0x5E, 0xDB, 0x8E, 0x00, 0x3D, 0x15, 0x84, 0xCA, 0x1F, 0xFC, 0x78, 0xFC,
            0x30, 0x64, 0x8C, 0xBD, 0x91, 0xBC, 0x55,
        ]);
        assert_eq!(val(&is(&fsk(&f, 25), "apator_eitn30"), "units"), json!(541));
    }

    /// An E-RM 30 frame: payload nibbles through the inverse table, then length, CRC and PN9.
    fn erm30(litres: u32, bad: bool) -> Vec<u32> {
        const NIB: [u8; 16] = [
            0x0, 0x7, 0xF, 0x9, 0xE, 0xD, 0x3, 0x4, 0x2, 0x6, 0xC, 0xB, 0x1, 0x8, 0xA, 0x5,
        ];
        let enc = |v: u8| NIB.iter().position(|&n| n == v).unwrap() as u8;
        let mut p = (0x3000_0000u32 ^ 12_345_678).to_le_bytes().to_vec();
        p.extend((litres << 3).to_le_bytes());
        p.resize(15, 0);
        p.extend(((26u32 << 9) | (3 << 5) | 14).to_le_bytes()[..2].iter());
        p.resize(19, 0);
        let mut f = vec![0x13];
        f.extend(p.iter().map(|&x| enc(x >> 4) << 4 | enc(x & 15)));
        f.extend(crc16(&f, 0x8005, 0xFFFF).to_be_bytes());
        f[3] ^= bad as u8;
        let mut air = vec![0xAA, 0xAA, 0xAA, 0x69, 0x9A];
        air.extend(f.iter().zip(PN9).map(|(x, k)| x ^ k));
        air.push(0x55);
        fsk(&air, 25)
    }

    #[test]
    fn apator_erm30_frame() {
        let d = is(&erm30(123_456, false), "apator_erm30");
        assert_eq!(
            (d.id.as_str(), val(&d, "volume_m3")),
            ("012345678", json!(123.456))
        );
        assert!(val(&d, "date").as_str().unwrap().ends_with("-03-14"));
        not(&erm30(123_456, true), "apator_erm30");
    }

    fn flowis_frame(bad: bool) -> Vec<u32> {
        // Device time packed LSB first: s 6, min 6, h 5, day 5, month 4, year−2000 6.
        let t: u32 = 15 | 30 << 6 | 8 << 12 | 17 << 17 | 5 << 22 | 26 << 26;
        let mut b = vec![0x15, 0x01];
        b.extend(87_654_321u32.to_le_bytes());
        b.push(0);
        b.extend(t.to_le_bytes());
        b.extend(&12_345u32.to_le_bytes()[..3]);
        b.extend([0, 1]);
        b.resize(0x16, 0);
        b.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        b[12] ^= bad as u8;
        let mut f = vec![0xAA, 0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91];
        f.extend(b);
        f.push(0x55);
        fsk(&f, 10)
    }

    #[test]
    fn flowis_type_1() {
        let d = is(&flowis_frame(false), "flowis");
        assert_eq!(
            (d.id.as_str(), val(&d, "volume_m3"), val(&d, "alarm")),
            ("87654321", json!(12.345), json!(1))
        );
        assert!(
            val(&d, "device_time")
                .as_str()
                .unwrap()
                .ends_with("-05-17T08:30:15")
        );
        not(&flowis_frame(true), "flowis");
    }

    fn arad(hex_: &str) -> Vec<u32> {
        let b: Vec<u8> = (0..hex_.len() / 2)
            .map(|i| u8::from_str_radix(&hex_[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        // On air the other FSK tone: the decoder tries both.
        let l: Vec<bool> = mca(&bits(&b)).iter().map(|c| !c).collect();
        pulses(&l, 8)
    }

    #[test]
    fn arad_dialog3g_example() {
        // A Dialog3G frame heard on the air: serial 3077959, 95.67 m³, no leak.
        let s = "000000003e690aec7ac84b47f72e00405f2500000c9ec5cb5538f8";
        let d = is(&arad(s), "arad_dialog3g");
        assert_eq!(
            (d.id.as_str(), val(&d, "volume_m3"), val(&d, "leak")),
            ("3077959", json!(95.67), json!(false))
        );
        not(&arad(&s.replace("5f25", "5f24")), "arad_dialog3g");
    }

    fn x25(b: &mut Vec<u8>) {
        let c = !crc16_lsb(b, 0x8408, 0xFFFF);
        b.extend(c.to_le_bytes());
    }

    fn elster1(len: u8, flags: u8, dst: u32, bad: bool) -> Vec<u32> {
        let mut b = vec![len, flags];
        b.extend(0x0012_D687u32.to_be_bytes());
        b.extend(dst.to_be_bytes());
        b.resize(len as usize, 0x5A);
        x25(&mut b);
        b[7] ^= bad as u8;
        let mut d = vec![0xFF; 6];
        d.extend([0x00, 0x33]);
        d.extend(b.iter().map(|x| x ^ 0x55));
        d.push(0xFF);
        pulses(&mca(&bits(&d)), 28)
    }

    #[test]
    fn elster_type_1_beacon() {
        let d = is(&elster1(40, 0x08, 0, false), "elster_r2s");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), val(&d, "mesh")),
            ("1234567", Some("beacon"), json!(false))
        );
        let d = is(&elster1(28, 0, 7_654_321, false), "elster_r2s");
        assert_eq!(
            (d.cmd.as_deref(), val(&d, "collector")),
            (None, json!("7654321"))
        );
        not(&elster1(28, 0, 7_654_321, true), "elster_r2s");
    }

    fn elster2(class: u8, bad: bool) -> Vec<u32> {
        let mut b = vec![0x00, 38, 0x01];
        b.extend(0x0012_D687u32.to_be_bytes());
        b.extend(0x0074_CBB1u32.to_be_bytes());
        b.extend([0x09, 0, 0, 0, 0, class]);
        b.resize(38, 0x3C);
        x25(&mut b);
        b[20] ^= bad as u8;
        let mut d = vec![0xAA; 6];
        d.extend(b.iter().map(|x| x ^ 0xAA));
        d.push(0x00);
        fsk(&d, 7)
    }

    #[test]
    fn elster_type_2_encrypted() {
        let d = is(&elster2(0x56, false), "elster_r2s");
        assert_eq!(
            (d.id.as_str(), val(&d, "encrypted")),
            ("1234567", json!(true))
        );
        not(&elster2(0x56, true), "elster_r2s");
    }

    fn gridstream_frame(t: u32, init: u16, bad: bool) -> Vec<u32> {
        let mut b = vec![0x2A, 0xD5, 0x00, 0x13, 0x21];
        b.extend([0xA1, 0xB2, 0xC3, 0xD4, 0x12, 0x34, 0x56, 0x78]);
        b.resize(4 + 0x13 - 2, 0x44);
        let c = crc16(&b[4..], 0x1021, init);
        b.extend(c.to_be_bytes());
        b[10] ^= bad as u8;
        let mut l = bits(&[0xAA, 0xAA, 0xAA, 0xAA, 0x00, 0x5F, 0xF0]);
        l.truncate(52);
        for x in b {
            l.push(false);
            l.extend((0..8).map(|k| x >> k & 1 == 1));
            l.push(true);
        }
        l.extend([true, false, true, false]);
        pulses(&l, t)
    }

    #[test]
    fn gridstream_d5() {
        let d = is(&gridstream_frame(104, 0x142A, false), "gridstream");
        assert_eq!(
            (d.id.as_str(), val(&d, "utility")),
            ("12345678", json!("Puget Sound Energy"))
        );
        assert_eq!(
            is(&gridstream_frame(22, 0x5FD6, false), "gridstream").id,
            "12345678"
        );
        not(&gridstream_frame(52, 0x142A, true), "gridstream");
        not(&gridstream_frame(52, 0x1234, false), "gridstream");
    }
}
