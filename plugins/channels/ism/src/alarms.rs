//! Alarm sensors, doorbells, motion detectors, smoke alarms and water-leak sensors: 868 MHz FSK
//! (Bresser leak, Cavius, Fine Offset / Ecowitt WH55), 433 MHz OOK (Elro DB286A, generic 433.3 MHz
//! motion, Honeywell ActivLink, Risco Agility, Visonic PowerCode, Yale HSA, DSC, Govee H5054 /
//! B5023, X10 Security, SimpliSafe) and the US 318–345 MHz sensors (Honeywell 5800 / 2GIG,
//! Interlogix, Jasco, Vivint, Chamberlain CWPIRC).
//!
//! Each decoder checks the frame's CRC, sum or parity; the ones without (Elro, generic motion) need
//! the row repeated in the burst. Only fixed fields are shown: rolling counters, sequence numbers,
//! encrypted or keyed parts and keypad PIN frames are never decoded or kept, and the replayable
//! arm/disarm codes of the generic motion kit are not shown.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use crate::tpms::line;
use crate::weather::{ANY, Row, after, mc_zerobit, nrz, ppm, pwm, take};
use sdr_dsp::crc::crc16;
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p("bresser_leakage", ANY, None, Any, Some(bresser_leakage)),
    p("cavius_door", ANY, None, Any, Some(cavius_door)),
    p("cavius", ANY, None, Any, Some(cavius)),
    p("fineoffset_wh55", ANY, None, Any, Some(fineoffset_wh55)),
    p("simplisafe_gen3", ANY, None, Any, Some(simplisafe_gen3)),
    p(
        "chamberlain_cwpirc",
        ANY,
        None,
        Any,
        Some(chamberlain_cwpirc),
    ),
    p("risco_agility", ANY, None, Any, Some(risco_agility)),
    p(
        "honeywell_security",
        ANY,
        None,
        Any,
        Some(honeywell_security),
    ),
    p("jasco", ANY, None, Any, Some(jasco)),
    p(
        "vivint",
        ANY,
        None,
        Any,
        Some(|p| vivint(&mc_zerobit(p, 150, 450))),
    ),
    p(
        "honeywell_activlink",
        ANY,
        None,
        Pwm(175, 340),
        Some(|p| honeywell_activlink(&inv(pwm(p, 175, 340, 500, u32::MAX)))),
    ),
    p(
        "visonic_powercode",
        ANY,
        None,
        Pwm(400, 800),
        Some(|p| visonic_powercode(&pwm(p, 400, 800, 0, 900))),
    ),
    p(
        "yale_hsa",
        ANY,
        None,
        Pwm(850, 1460),
        Some(|p| yale_hsa(&pwm(p, 850, 1460, 5380, u32::MAX))),
    ),
    p(
        "govee",
        ANY,
        None,
        Pwm(440, 940),
        Some(|p| govee(&inv(pwm(p, 440, 940, 0, 900)))),
    ),
    p(
        "govee_h5054",
        ANY,
        None,
        Pwm(440, 940),
        Some(|p| govee_h5054(&inv(pwm(p, 440, 940, 0, 900)))),
    ),
    p(
        "elro_db286a",
        ANY,
        None,
        Pwm(456, 1448),
        Some(|p| elro_db286a(&pwm(p, 456, 1448, 0, 2000))),
    ),
    p(
        "generic_motion",
        ANY,
        None,
        Pwm(888, 1558),
        Some(|p| generic_motion(&pwm(p, 888, 1558, 2454, 1200))),
    ),
    p("dsc_security", ANY, None, Any, Some(dsc_security)),
    p(
        "x10_security",
        ANY,
        None,
        Ppm(562, 1687),
        Some(|p| x10_security(&ppm(p, 562, 1687))),
    ),
    p(
        "interlogix",
        ANY,
        None,
        Ppm(122, 244),
        Some(|p| interlogix(&ppm(p, 122, 244))),
    ),
    p("simplisafe", ANY, None, Any, Some(simplisafe)),
];

// ---------------------------------------------------------------------------------------------
// Helpers

fn inv(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|r| r.into_iter().map(|x| !x).collect())
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0, |a, &x| a << 8 | x as u32)
}

/// A row of exactly `len` bits that occurs at least `n` times.
fn rep(rows: &[Row], n: usize, len: usize) -> Option<&Row> {
    rows.iter()
        .find(|r| r.len() == len && rows.iter().filter(|x| x == r).count() >= n)
}

/// The bit positions just after every match of the first `bits` bits of `pat`.
fn ends(row: &[bool], pat: &[u8], bits: usize) -> Vec<usize> {
    let want: Row = (0..bits)
        .map(|i| pat[i / 8] >> (7 - i % 8) & 1 == 1)
        .collect();
    (bits..=row.len())
        .filter(|&e| row[e - bits..e] == want[..])
        .collect()
}

/// `n` Manchester bits from line bit `at`, each the second half of its pair (01 = 1, 10 = 0).
fn manchester(l: &[bool], at: usize, n: usize) -> Option<Row> {
    let c = l.get(at..at + 2 * n)?;
    c.as_chunks::<2>()
        .0
        .iter()
        .map(|c| (c[0] != c[1]).then_some(c[1]))
        .collect()
}

/// `n` differential Manchester bits from line bit `at`: every cell starts with a change, a change
/// mid-cell is 0, none is 1.
fn diff_manchester(l: &[bool], at: usize, n: usize) -> Option<Row> {
    (0..n)
        .map(|k| {
            let i = at + 2 * k;
            (i > 0 && i + 1 < l.len() && l[i] != l[i - 1]).then(|| l[i] == l[i + 1])
        })
        .collect()
}

/// Reflected CRC-8 (`poly` and `init` given unreflected), no final XOR.
fn crc8le(data: &[u8], poly: u8, init: u8) -> u8 {
    let poly = poly.reverse_bits();
    data.iter().fold(init.reverse_bits(), |mut c, &b| {
        c ^= b;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ poly } else { c >> 1 };
        }
        c
    })
}

fn xor(b: &[u8]) -> u8 {
    b.iter().fold(0, |a, x| a ^ x)
}

fn flag(d: Decoded, k: &str, v: bool) -> Decoded {
    d.value(k, json!(v))
}

// ---------------------------------------------------------------------------------------------
// 868 MHz FSK

/// Bresser water leakage sensor 7009975: NRZ 124 µs, after AA AA 2D D4: CRC-16/XMODEM of bytes
/// 2–6 in bytes 0–1, ID 32, type 4 (= 5) | startup | channel 3 (≠ 0), alarm | no-alarm (its
/// inverse) | battery 2 (0 = low).
fn bresser_leakage(p: &[u32]) -> Option<Decoded> {
    nrz(p, 124.0).iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xAA, 0x2D, 0xD4], 32)?;
        if r.len() < at + 18 * 8 {
            return None;
        }
        let b = take(r, at, 8);
        let (alarm, no_alarm) = (b[7] & 0x80 != 0, b[7] & 0x40 != 0);
        if crc16(&b[2..7], 0x1021, 0) != (b[0] as u16) << 8 | b[1] as u16
            || b[6] >> 4 != 5
            || b[6] & 7 == 0
            || alarm == no_alarm
        {
            return None;
        }
        let d = Decoded::new("bresser_leakage", hex(&b[2..6])).channel(b[6] & 7);
        Some(flag(
            flag(d, "water", alarm),
            "battery_low",
            b[7] & 0x30 == 0,
        ))
    })
}

/// Cavius door/window sensor, 868.7 MHz: NRZ 415 µs, after AA AA AA D3 15 27: counter (not
/// shown), ID 48, state 0x25 open / 0x24 closed, CRC-8 (0x07) of the 8 bytes before it.
fn cavius_door(p: &[u32]) -> Option<Decoded> {
    nrz(p, 415.0).iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xAA, 0xAA, 0xD3, 0x15, 0x27], 48)?;
        let b = take(r, at, 9);
        let open = match b[7] {
            0x25 => true,
            0x24 => false,
            _ => return None,
        };
        (r.len() >= at + 72 && crc8(&b[..8], 0x07) == b[8]).then(|| {
            let d = Decoded::new("cavius_door", hex(&b[1..7]));
            flag(d.cmd(if open { "open" } else { "closed" }), "open", open)
        })
    })
}

/// Cavius smoke, heat and water alarms, 869.67 MHz: line bits at 206 µs, sync word "Cavi", then
/// Manchester (10 = 1) bytes: network ID 32, message, its inverse, CRC-8/MAXIM (bytes 0–6 check to
/// 0), sender ID 32. Message bits: 0x80 pairing, 0x40 test, 0x20 fire alarm, 0x10 warning / water,
/// 0x08 battery low, 0x04 muted.
fn cavius(p: &[u32]) -> Option<Decoded> {
    nrz(p, 206.0).iter().find_map(|l| {
        let at = after(l, b"Cavi", 32)?;
        let m: Row = manchester(l, at, 88)?.into_iter().map(|x| !x).collect();
        let b = take(&m, 0, 11);
        if crc8le(&b[..7], 0x31, 0) != 0 {
            return None;
        }
        let m = b[4] & !0x08;
        let cmd = match m {
            0x80 => "pairing".into(),
            0x40 => "test".into(),
            0x20 => "fire_alarm".into(),
            0x10 => "warning".into(),
            0x04 => "muted".into(),
            _ => format!("{m:02X}"),
        };
        let d = Decoded::new("cavius", hex(&b[7..11]))
            .cmd(cmd)
            .value("net_id", json!(hex(&b[..4])));
        let d = flag(flag(d, "alarm", m & 0x20 != 0), "water", m & 0x10 != 0);
        Some(flag(
            flag(d, "test", m & 0x40 != 0),
            "battery_low",
            b[4] & 0x08 != 0,
        ))
    })
}

/// Fine Offset / Ecowitt WH55 water leak sensor: NRZ 60 µs, after AA 2D D4: family 0x55, flags 2,
/// channel 2, ID 20, battery in fifths, raw reading 16, sensitivity, alarm, 6 bits, CRC-8 (0x31)
/// over the 9 bytes checking to 0.
fn fineoffset_wh55(p: &[u32]) -> Option<Decoded> {
    nrz(p, 60.0).iter().find_map(|r| {
        let at = after(r, &[0xAA, 0x2D, 0xD4, 0x55], 32)? - 8;
        let b = take(r, at, 9);
        if r.len() < at + 72 || crc8(&b, 0x31) != 0 {
            return None;
        }
        let id = (b[1] as u32 & 0xF) << 16 | (b[2] as u32) << 8 | b[3] as u32;
        let d = Decoded::new("fineoffset_wh55", format!("{id:05X}"))
            .channel(((b[1] >> 4) & 3) + 1)
            .value("battery_pct", json!(b[4] as u32 * 20))
            .value("raw", json!((b[5] as u32) << 8 | b[6] as u32));
        let d = flag(d, "water", b[7] & 0x40 != 0);
        Some(flag(
            flag(d, "high_sensitivity", b[7] & 0x80 != 0),
            "battery_low",
            b[4] <= 1,
        ))
    })
}

// ---------------------------------------------------------------------------------------------
// US FSK

/// SimpliSafe gen 3, 433.9 MHz: NRZ 208 µs, after sync 930B 51DE: length (21, 22 or 24), type,
/// ID 32, then a counter, a MAC and an encrypted part (none shown), CRC-16 (0x8005, init 0xFFFF)
/// over length + 3 bytes checking to 0. Length/type 21/1 = arm, 24/1 = disarm, 22/2 = sensor.
fn simplisafe_gen3(p: &[u32]) -> Option<Decoded> {
    nrz(p, 208.0).iter().find_map(|r| {
        let at = after(r, &[0x93, 0x0B, 0x51, 0xDE], 32)?;
        let b = take(r, at, 27);
        let n = b[0] as usize + 3;
        if ![0x15, 0x16, 0x18].contains(&b[0])
            || r.len() < at + n * 8
            || crc16(&b[..n], 0x8005, 0xFFFF) != 0
        {
            return None;
        }
        let cmd = match (b[0], b[1]) {
            (0x15, 0x01) => "arm".into(),
            (0x18, 0x01) => "disarm".into(),
            (0x16, 0x02) => "sensor".into(),
            (l, t) => format!("{l:02X}{t:02X}"),
        };
        Some(Decoded::new("simplisafe_gen3", hex(&b[2..6])).cmd(cmd))
    })
}

/// One 40-bit half of a Chamberlain CWPIRC frame → its 20-bit fixed part: an order nibble and an
/// invert nibble pick how the three interleaved 10-bit words are swapped and inverted; the rolling
/// trits (2-bit digits, 3 is invalid) are only checked, never kept.
fn cwpirc_half(h: &[u8]) -> Option<u32> {
    let h40 = h.iter().fold(0u64, |a, &x| a << 8 | x as u64);
    let oi = (h40 >> 30) as u8;
    let mut x = h40 as u32 & 0x3FFF_FFFF;
    let mut w = [0u32; 3];
    for i in 0..10 {
        for k in (0..3).rev() {
            w[k] |= (x & 1) << i;
            x >>= 1;
        }
    }
    let flip: [bool; 3] = match oi & 0xF {
        0x0 => [true, true, false],
        0x1 => [false, true, false],
        0x2 => [false, false, true],
        0x4 => [true, true, true],
        0x5 | 0xA => [true, false, true],
        0x6 => [false, true, true],
        0x8 => [true, false, false],
        0x9 => [false, false, false],
        _ => return None,
    };
    for k in 0..3 {
        if flip[k] {
            w[k] = !w[k] & 0x3FF;
        }
    }
    let o: [usize; 3] = match oi >> 4 {
        0x6 | 0x9 => [2, 1, 0],
        0x8 | 0x4 => [1, 2, 0],
        0x1 => [2, 0, 1],
        0x0 => [0, 2, 1],
        0x5 => [1, 0, 2],
        0x2 | 0xA => [0, 1, 2],
        _ => return None,
    };
    let trits_ok = (0..4).all(|i| oi >> (6 - 2 * i) & 3 != 3)
        && (0..5).all(|i| w[o[2]] >> (8 - 2 * i) & 3 != 3);
    trits_ok.then(|| w[o[0]] << 10 | w[o[1]])
}

/// Chamberlain CWPIRC motion sensor: NRZ 25 µs, after 55 2D D4 (allowing a few bits' slip): 0x00,
/// half 0, 0x01, half 1, CRC-16/XMODEM over the 14 bytes checking to 0. ID = the 40-bit fixed part
/// without bit 5, which is the low-battery flag.
fn chamberlain_cwpirc(p: &[u32]) -> Option<Decoded> {
    nrz(p, 25.0).iter().find_map(|r| {
        let at = after(r, &[0x55, 0x2D, 0xD4], 24)?;
        let b = (0..=4)
            .filter(|s| r.len() >= at + s + 112)
            .map(|s| take(r, at + s, 14))
            .find(|b| b[0] == 0 && b[6] == 1 && crc16(b, 0x1021, 0) == 0)?;
        let fixed = (cwpirc_half(&b[1..6])? as u64) << 20 | cwpirc_half(&b[7..12])? as u64;
        let d = Decoded::new("chamberlain_cwpirc", format!("{:010X}", fixed & !0x20));
        Some(flag(d, "battery_low", fixed & 0x20 != 0))
    })
}

// ---------------------------------------------------------------------------------------------
// OOK, line-coded

/// Risco Agility 2-way PIR / PET detector (RWX95P): OOK line bits at 175 µs, after 55 5A,
/// differential Manchester: FF 60, flags, a counter (not shown), ID 24, 28 0C, flags, state,
/// CRC-16 (0x8005, init 0x8181) over the 16 bytes checking to 0. Bit-reversed state byte: Gray-coded
/// low nibble (bit 2 tamper, bit 1 motion), Gray-coded high nibble bit 3 = battery low.
fn risco_agility(p: &[u32]) -> Option<Decoded> {
    let gray = |mut n: u8| {
        let mut g = n;
        while n > 1 {
            n >>= 1;
            g ^= n;
        }
        g
    };
    let l = line(p, 175.0, false)?;
    ends(&l, &[0x55, 0x5A], 16).into_iter().find_map(|at| {
        let b = take(&diff_manchester(&l, at, 128)?, 0, 16);
        if crc16(&b, 0x8005, 0x8181) != 0 || b[0] != 0xFF || b[1] != 0x60 {
            return None;
        }
        let s = b[12].reverse_bits();
        let d = Decoded::new("risco_agility", hex(&b[6..9]));
        let d = flag(
            flag(d, "tamper", gray(s & 0xF) & 4 != 0),
            "motion",
            gray(s & 0xF) & 2 != 0,
        );
        Some(flag(d, "battery_low", gray(s >> 4) & 8 != 0))
    })
}

/// Honeywell / Ademco 5800 (5811 etc.), 2GIG DW10/DW11, RE208, 345 MHz: OOK line bits at 136 µs,
/// after the raw 55 55 56, Manchester (01 = 1): channel 4, ID 20, event, CRC-16 of the 4 bytes
/// (0x8050 for channels 2, 4, 9, A, C; else 0x8005). Event bits: 0x80 open, 0x40 tamper, 0x10 alarm,
/// 0x08 battery low, 0x04 heartbeat.
fn honeywell_security(p: &[u32]) -> Option<Decoded> {
    let l = line(p, 136.0, false)?;
    ends(&l, &[0x55, 0x55, 0x56], 24)
        .into_iter()
        .find_map(|at| {
            let b = take(&manchester(&l, at, 48)?, 0, 6);
            let ch = b[0] >> 4;
            let poly = if [2, 4, 9, 0xA, 0xC].contains(&ch) {
                0x8050
            } else {
                0x8005
            };
            if be(&b[..3]) & 0xF_FFFF == 0 && b[4] == 0 && b[5] == 0
                || crc16(&b[..4], poly, 0) != (b[4] as u16) << 8 | b[5] as u16
            {
                return None;
            }
            let e = b[3];
            let d = Decoded::new(
                "honeywell_security",
                format!("{:05X}", be(&b[..3]) & 0xF_FFFF),
            )
            .channel(format!("{ch:X}"));
            let d = flag(flag(d, "open", e & 0x80 != 0), "tamper", e & 0x40 != 0);
            let d = flag(
                flag(d, "alarm", e & 0x10 != 0),
                "battery_low",
                e & 0x08 != 0,
            );
            Some(flag(d, "heartbeat", e & 0x04 != 0))
        })
}

/// Jasco / GE Choice Alert, 318 MHz: OOK line bits at 250 µs, after the raw FC 0C, 32 Manchester
/// bits (01 = 1): ID 16, status, and a byte making the XOR of all four 0. Closed when the status
/// has all of 0xEF set.
fn jasco(p: &[u32]) -> Option<Decoded> {
    let l = line(p, 250.0, false)?;
    ends(&l, &[0xFC, 0x0C], 16).into_iter().find_map(|at| {
        let b = take(&manchester(&l, at, 32)?, 0, 4);
        if xor(&b) != 0 || b[..2] == [0, 0] {
            return None;
        }
        let open = b[2] & 0xEF != 0xEF;
        let d = Decoded::new("jasco", hex(&b[..2])).cmd(if open { "open" } else { "closed" });
        Some(flag(d, "open", open))
    })
}

/// Vivint, 345 MHz: Manchester rows (150 µs half bits), inverted, after 12 bits of FFFE: type, 16
/// bits (counter or battery), status (keyed, not shown), ID 32, CRC-16 (0x8050). Types 0x72–0x7A
/// pack a 12-bit check (CRC of bytes 0–7 and the high nibble of byte 8, top 12 bits) in the rest of
/// bytes 8–9; others (0xD0 start-up) carry the full CRC of bytes 0–7. The ID shows as the printed
/// TXID: high 12 bits and low 20 bits in decimal.
fn vivint(rows: &[Row]) -> Option<Decoded> {
    inv(rows.to_vec()).iter().find_map(|r| {
        let at = after(r, &[0xFF, 0xE0], 12)?;
        let b = take(r, at, 10);
        let id = be(&b[4..8]);
        if r.len() < at + 80 || id == 0 || id == u32::MAX {
            return None;
        }
        let ok = if (0x72..=0x7A).contains(&b[0]) {
            let mut c = b[..9].to_vec();
            c[8] &= 0xF0;
            crc16(&c, 0x8050, 0) >> 4 == (b[8] as u16 & 0xF) << 8 | b[9] as u16
        } else {
            crc16(&b[..8], 0x8050, 0) == (b[8] as u16) << 8 | b[9] as u16
        };
        if !ok {
            return None;
        }
        let cmd = match b[0] {
            0x7A => "door".into(),
            0x74 => "motion".into(),
            0x79 => "glass_break".into(),
            0x72 => "heartbeat".into(),
            0xD0 => "startup".into(),
            t => format!("{t:02X}"),
        };
        let mut d =
            Decoded::new("vivint", format!("{:04}-{:07}", id >> 20, id & 0xF_FFFF)).cmd(cmd);
        if b[0] == 0xD0 {
            let model = match b[2] {
                0x0A => "V-PIR2".into(),
                0x0F => "V-DW21R".into(),
                0x14 => "V-GB2".into(),
                0x18 => "V-DW11".into(),
                k => format!("{k:02X}"),
            };
            d = d
                .value("model", json!(model))
                .value("battery_level", json!((b[1] as u32) << 8 | b[3] as u32));
        }
        Some(d)
    })
}

/// DSC security contacts, motion, smoke, CO and water sensors (WS4975, WS4945, EV-DW4927, WS4904P):
/// an ≥ 1.5 ms carrier preamble, then return-to-zero bits of 500 µs (WS4945: 1072 µs), a 1 being a
/// half-bit mark. 48 bits: four 1s, then a 1 before every further 8 data bits (bits 12, 21, 30, 39),
/// carrying status, ESN 24 and a reflected CRC-8 (0xF5, init 0x3D) checking to 0. Status: 0x02
/// closed, 0x40 heartbeat, 0x08 battery low, tamper = 0x10 set or 0x01 clear.
fn dsc_security(p: &[u32]) -> Option<Decoded> {
    let mut t = 0;
    let marks: Vec<(u32, u32)> = p
        .chunks(2)
        .map(|c| {
            let s = t;
            t += c.iter().sum::<u32>();
            (s, c[0])
        })
        .collect();
    (0..marks.len())
        .filter(|&i| marks[i].1 >= 1500)
        .find_map(|i| {
            let data: Vec<_> = marks[i + 1..].iter().take_while(|m| m.1 < 1500).collect();
            let (s0, w0) = **data.first()?;
            let bit = if w0 < 400 { 500 } else { 1072 };
            let mut bits = [false; 48];
            for &&(s, w) in &data {
                let k = ((s - s0) as f64 / bit as f64).round() as usize;
                if k >= 48
                    || w.abs_diff(bit / 2) > bit / 4
                    || (s - s0).abs_diff(k as u32 * bit) > bit / 4
                {
                    return None;
                }
                bits[k] = true;
            }
            if [0, 1, 2, 3, 12, 21, 30, 39].iter().any(|&k| !bits[k]) {
                return None;
            }
            let data_bits: Row = (4..48)
                .filter(|k| ![12, 21, 30, 39].contains(k))
                .map(|k| bits[k])
                .collect();
            let b = take(&data_bits, 0, 5);
            if b[..4] == [0xFF; 4] || crc8le(&b, 0xF5, 0x3D) != 0 {
                return None;
            }
            let s = b[0];
            let d = Decoded::new("dsc_security", hex(&b[1..4])).cmd(if s & 0x40 != 0 {
                "heartbeat"
            } else {
                "event"
            });
            let d = flag(
                flag(d, "open", s & 0x02 == 0),
                "tamper",
                s & 0x01 == 0 || s & 0x10 != 0,
            );
            Some(flag(d, "battery_low", s & 0x08 != 0))
        })
}

// ---------------------------------------------------------------------------------------------
// OOK, pulse-width / pulse-position rows

/// Honeywell ActivLink doorbells, PIR and door/window contacts (RCWL300A/330A, Series 3/5/9, Decor),
/// 868 / 916.8 MHz: ≥ 4 equal inverted 48-bit PWM rows (175 / 340 µs, 500 µs sync), even parity.
/// ID 20, type (1 PIR, 2 doorbell, 5 contact), alert level, open/closed bits (both: tamper), secret
/// knock (doorbell) or tamper (contact), relay, battery low.
fn honeywell_activlink(rows: &[Row]) -> Option<Decoded> {
    let r = rep(rows, 4, 48)?;
    let b = take(r, 0, 6);
    let all = |v: u8| [b[0], b[2], b[4], b[5]].iter().all(|&x| x == v);
    if r.iter().filter(|&&x| x).count() % 2 != 0 || all(0) || all(0xFF) {
        return None;
    }
    let id = be(&b[..3]) >> 4;
    let kind = (b[3] >> 4) & 7;
    let d = Decoded::new("honeywell_activlink", format!("{id:05X}")).cmd(match kind {
        1 => "motion".into(),
        2 => "doorbell".into(),
        5 => "contact".into(),
        k => k.to_string(),
    });
    let d = d.value(
        "alert",
        json!(["normal", "high", "high", "full"][(b[4] & 3) as usize]),
    );
    let d = flag(d, "battery_low", b[5] & 0x02 != 0);
    let d = match kind {
        1 => flag(d, "motion", true),
        2 => flag(flag(d, "button", true), "secret_knock", b[5] & 0x10 != 0),
        5 => {
            let (opened, closed) = (b[5] & 0x20 != 0, b[5] & 0x40 != 0);
            let d = flag(d, "tamper", b[5] & 0x10 != 0 || opened == closed);
            if opened != closed {
                flag(d, "open", opened)
            } else {
                d
            }
        }
        _ => d,
    };
    Some(d)
}

/// Visonic PowerCode (MCT-302 etc.): ≥ 2 equal 37-bit PWM rows (400 / 800 µs): a start bit, ID 24,
/// data, a nibble making the XOR of all nibbles 0. Data bits: 0x80 tamper, 0x40 alarm, 0x20 battery
/// low, 0x04 supervision (heartbeat).
fn visonic_powercode(rows: &[Row]) -> Option<Decoded> {
    let b = take(rep(rows, 2, 37)?, 1, 5);
    let x = xor(&b);
    if b.iter().all(|&v| v == 0) || x >> 4 != x & 0xF {
        return None;
    }
    let d = Decoded::new("visonic_powercode", hex(&b[..3]));
    let d = flag(
        flag(d, "tamper", b[3] & 0x80 != 0),
        "alarm",
        b[3] & 0x40 != 0,
    );
    Some(flag(
        flag(d, "battery_low", b[3] & 0x20 != 0),
        "heartbeat",
        b[3] & 0x04 != 0,
    ))
}

/// Yale HSA / YES-Alarmkit: six 13-bit PWM rows (850 / 1460 µs, 5.4 ms sync), each 0101, an
/// end-of-message bit (set only on the sixth) and a byte: ID 16, type, state, event, and a byte
/// making the sum 0. Types 0xAC/0xAD contact, 0x15 PIR; events 1 trigger, 3 binding, 4 tamper. Fobs
/// and keypads show their ID and type only.
fn yale_hsa(rows: &[Row]) -> Option<Decoded> {
    rows.windows(6).find_map(|w| {
        let mut b = [0u8; 6];
        for (k, r) in w.iter().enumerate() {
            if r.len() != 13 || r[..4] != [false, true, false, true] || r[4] != (k == 5) {
                return None;
            }
            b[k] = take(r, 5, 1)[0];
        }
        if b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) != 0 {
            return None;
        }
        let d = Decoded::new("yale_hsa", hex(&b[..2]));
        let (kind, trigger) = match b[2] {
            0xAC | 0xAD => ("contact", "open"),
            0x15 => ("pir", "motion"),
            t => return Some(d.channel(format!("{t:02X}"))),
        };
        let d = d
            .channel(kind)
            .value("state", json!(format!("{:02X}", b[3])));
        Some(match b[4] {
            1 => flag(d.cmd(trigger), trigger, true),
            3 => d.cmd("binding"),
            4 => flag(d.cmd("tamper"), "tamper", true),
            e => d.cmd(format!("{e:02X}")),
        })
    })
}

/// Govee H5054 water leak (older boards) and B5023 door contact: ≥ 3 equal inverted 48-bit PWM rows
/// (440 / 940 µs): ID 16, event 12 bits, data, last byte 101PPPP1 with PPPP = the XOR of bytes 0–4
/// folded to a nibble. Events 0xAFA button, 0xBFB leak, 0xDFD heartbeat, 0xE7F open, nibble 0xC
/// battery (byte 3 in %).
fn govee(rows: &[Row]) -> Option<Decoded> {
    let b = take(rep(rows, 3, 48)?, 0, 6);
    let x = xor(&b[..5]);
    let event = ((b[2] as u32) << 8 | b[3] as u32) & 0xFFF;
    if b[..2] == [0xFF; 2]
        || b[2..4] == [0xFF; 2]
        || b[5] & 0xE1 != 0xA1
        || (b[5] >> 1) & 0xF != x >> 4 ^ x & 0xF
    {
        return None;
    }
    let d = Decoded::new("govee", hex(&b[..2]));
    Some(match event {
        0xAFA => flag(d.cmd("button"), "button", true),
        0xBFB => flag(d.cmd("leak"), "water", true),
        _ if b[2] & 0xF == 0xC => d.cmd("battery").value("battery_pct", json!(b[3])),
        0xDFD => d.cmd("heartbeat"),
        0xE7F => flag(d.cmd("open"), "open", true),
        e => d.cmd(format!("{e:03X}")),
    })
}

/// Govee H5054 water leak (newer boards): ≥ 3 equal inverted 48-bit PWM
/// rows: ID 16, a nibble, event (0 button, 1 battery % in the next byte, 2 leak), data, and a
/// CRC-16 (0x1021, init 0x1D0F) checking to 0.
fn govee_h5054(rows: &[Row]) -> Option<Decoded> {
    let b = take(rep(rows, 3, 48)?, 0, 6);
    if crc16(&b, 0x1021, 0x1D0F) != 0 {
        return None;
    }
    let d = Decoded::new("govee_h5054", hex(&b[..2]));
    Some(match b[2] & 0xF {
        0 => flag(d.cmd("button"), "button", true),
        1 => d.cmd("battery").value("battery_pct", json!(b[3])),
        2 => flag(d.cmd("leak"), "water", true),
        e => d.cmd(format!("{e:X}")),
    })
}

/// Elro DB286A doorbell: ≥ 5 equal 33-bit PWM rows (456 / 1448 µs); no check, so the repeats
/// stand in for one. ID = the first 32 bits (a bell alternates between two codes).
fn elro_db286a(rows: &[Row]) -> Option<Decoded> {
    let b = take(rep(rows, 5, 33)?, 0, 4);
    (b != [0; 4] && b != [0xFF; 4]).then(|| {
        flag(
            Decoded::new("elro_db286a", hex(&b)).cmd("ring"),
            "button",
            true,
        )
    })
}

/// Generic 433.3 MHz motion sensor / alarm kit: ≥ 3 equal 20-bit PWM rows (888 / 1332 µs marks
/// as 1 / 0; the alternate-rate rows read as all zeros and are dropped). Codes 0x800A2, 0x800C2,
/// 0x800E2 motion, 0x80008 a 15-minute ping; the arm (0x80042) and disarm (0x80002) codes are
/// replayable, so only the command is shown.
fn generic_motion(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<Row> = rows
        .iter()
        .filter(|r| {
            let b = take(r, 8, 2);
            r.len() == 20 && b != [0, 0] && b != [0xFF, 0xF0]
        })
        .cloned()
        .collect();
    let code = take(rep(&ok, 3, 20)?, 0, 3);
    let code = be(&code) >> 4;
    let d = |id: String| Decoded::new("generic_motion", id);
    Some(match code {
        0x80042 => d("-".into()).cmd("arm"),
        0x80002 => d("-".into()).cmd("disarm"),
        0x80008 => d(format!("{code:05X}")).cmd("ping"),
        0x800A2 | 0x800C2 | 0x800E2 => flag(d(format!("{code:05X}")).cmd("motion"), "motion", true),
        _ => d(format!("{code:05X}")),
    })
}

/// X10 Security (DS10/DS18 door, MS10/MS18 motion, KR15/KR18 fobs, SH624), 310 / 433 MHz: a 9 ms
/// sync, then 41 PPM bits (562 µs marks, 562 / 1687 µs gaps = 0 / 1): ID 8, ID ^ 0x0F, code,
/// ~code, ID 8, and even parity over all 41 bits. Code bit 0 battery low; 0x80 closed, 0x40
/// tamper, 0x0C motion, 0x8C motion ready, fob commands 0x06 / 0x86 / 0x82 arm and disarm, 0x26 /
/// 0x88 / 0x98 panic, 0x42 / 0xC2 / 0x46 / 0xC6 lights A / B on / off.
fn x10_security(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (41..=42).contains(&r.len()))
        .find_map(|r| {
            let b = take(r, 0, 5);
            if b[0] ^ b[1] != 0x0F
                || b[2] ^ b[3] != 0xFF
                || r[..41].iter().filter(|&&x| x).count() % 2 != 0
            {
                return None;
            }
            let c = b[2] & 0xFE;
            let d = Decoded::new("x10_security", hex(&[b[0], b[4]]));
            let d = flag(d, "battery_low", b[2] & 1 != 0);
            Some(match c {
                0x00 | 0x04 | 0x40 | 0x44 | 0x80 | 0x84 | 0xC0 | 0xC4 => {
                    let open = c & 0x80 == 0;
                    flag(
                        flag(d.cmd(if open { "open" } else { "closed" }), "open", open),
                        "tamper",
                        c & 0x40 != 0,
                    )
                }
                0x0C | 0x4C => flag(
                    flag(d.cmd("motion"), "motion", true),
                    "tamper",
                    c & 0x40 != 0,
                ),
                0x8C | 0xCC => flag(d.cmd("motion_ready"), "tamper", c & 0x40 != 0),
                0x06 => d.cmd("arm"),
                0x86 | 0x82 => d.cmd("disarm"),
                0x26 | 0x88 | 0x98 => flag(d.cmd("panic"), "alarm", true),
                0x42 => d.cmd("lights_a_on"),
                0xC2 => d.cmd("lights_a_off"),
                0x46 => d.cmd("lights_b_on"),
                0xC6 => d.cmd("lights_b_off"),
                _ => d.cmd(format!("{:02X}", b[2])),
            })
        })
}

/// Interlogix / GE / UTC security sensors, ELK-319DWM, Alula RE101, 319.5 MHz: one 57–64 bit PPM
/// row (122 / 244 µs gaps = 0 / 1); after the 0000 0001 end of the preamble, 46 bits: three
/// bit-reversed bytes of serial (its first nibble the device type: A contact, F keyfob, 4 motion,
/// 6 heat, 9 glass break), status, and two parity bits making the XOR of the first 40 bits folded
/// to 2 bits, XORed with them, 11. Status: battery low and five input states; a keyfob sends its
/// button there instead.
fn interlogix(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (57..=64).contains(&r.len()))
        .find_map(|r| {
            let at = after(r, &[0x01], 8)?;
            if r.len() < at + 46 {
                return None;
            }
            let mut m = take(r, at, 6);
            m[5] &= 0xFC;
            let x = xor(&m[..5]);
            let x = (x >> 4) ^ (x & 0xF);
            if m[..3] == [0; 3]
                || m[..3] == [0xFF; 3]
                || m[3..] == [0; 3]
                || m[3..] == [0xFF, 0xFF, 0xFC]
                || (x >> 2) ^ (x & 3) ^ (m[5] >> 6) != 3
            {
                return None;
            }
            let serial = [m[2], m[1], m[0]].map(u8::reverse_bits);
            let kind = match serial[0] >> 4 {
                0xA => "contact",
                0xF => "keyfob",
                0x4 => "motion",
                0x6 => "heat",
                0x9 => "glass_break",
                _ => return None,
            };
            let d = Decoded::new("interlogix", hex(&serial)).channel(kind);
            if kind == "keyfob" {
                let button = match m[3] & 0xE {
                    0x4 => 1,
                    0x8 => 2,
                    0xC => 3,
                    0x2 => 4,
                    0xA => 5,
                    _ => 0,
                };
                return Some(d.cmd(button).value("button", json!(button)));
            }
            let mut d = flag(d, "battery_low", m[3] & 0x10 != 0);
            for (k, (byte, mask)) in [(3, 0x04), (3, 0x01), (4, 0x40), (4, 0x10), (4, 0x04)]
                .into_iter()
                .enumerate()
            {
                d = flag(d, &format!("switch{}_open", k + 1), m[byte] & mask != 0);
            }
            Some(d)
        })
}

/// SimpliSafe sensors (v2), 433.92 MHz: every mark and gap is a bit (≈ 500 µs = 1, ≈ 1000 µs = 0),
/// rows of ≥ 90 bits sent twice, inverted on air, bytes LSB first. Raw CC 5F, then type: 0x88 a
/// sensor (92 bits: ID 5 ASCII characters, a sequence number (not shown), state 1 open / 2 closed /
/// 3 alarm off, and their sum). Keypad PIN and keypad command frames are not decoded.
fn simplisafe(p: &[u32]) -> Option<Decoded> {
    let mut rows = vec![Row::new()];
    for &w in p {
        match w {
            350..=650 => rows.last_mut().unwrap().push(true),
            850..=1150 => rows.last_mut().unwrap().push(false),
            _ => rows.push(Row::new()),
        }
    }
    let r = rows
        .iter()
        .find(|r| r.len() >= 90 && rows.iter().filter(|x| x == r).count() >= 2)?;
    let raw = take(r, 0, 12);
    if raw[..2] != [0xCC, 0x5F] || r.len() != 92 || !raw[2] != 0x88 {
        return None;
    }
    let b: Vec<u8> = raw.iter().map(|x| (!x).reverse_bits()).collect();
    let (seq, state) = (b[8], b[9]);
    let id: String = b[3..8].iter().map(|&c| c as char).collect();
    if seq.wrapping_add(state) != b[10] || !id.chars().all(|c| c.is_ascii_graphic()) {
        return None;
    }
    let d = Decoded::new("simplisafe", id);
    Some(match state {
        1 => flag(d.cmd("open"), "open", true),
        2 => flag(d.cmd("closed"), "open", false),
        3 => d.cmd("alarm_off"),
        s => d.cmd(s),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{route, synth::bits_of, tests::END};
    use crate::tpms::synth::{bits, dmc, mca, pulses};
    use crate::weather::tests::row;
    use serde_json::Value;

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    fn hexb(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    /// PWM rows: (mark, gap) per 1 and per 0, an optional (mark, gap) sync before each row, `sep`
    /// after each row.
    fn pwm_train(
        rows: &[Row],
        one: (u32, u32),
        zero: (u32, u32),
        sync: Option<(u32, u32)>,
        sep: u32,
    ) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            if let Some((m, g)) = sync {
                p.extend([m, g]);
            }
            for &x in r {
                let (m, g) = if x { one } else { zero };
                p.extend([m, g]);
            }
            *p.last_mut().unwrap() = sep;
        }
        *p.last_mut().unwrap() = END;
        p
    }

    fn rows_of(r: &Row, n: usize) -> Vec<Row> {
        vec![r.clone(); n]
    }

    /// An FSK burst: line bits as levels at `t` µs.
    fn fsk(b: &[u8], t: u32) -> Vec<u32> {
        let mut l = bits(b);
        l.extend([false; 8]);
        pulses(&l, t)
    }

    #[test]
    fn bresser_leakage_examples() {
        let pre = "AAAAAA2DD4";
        let tail = "00000000000000000003FFFFFFFFFFFFFFFFFF";
        let d = dec(&fsk(&hexb(&format!("{pre}C770359704085770{tail}")), 124)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("bresser_leakage", "35970408", Some("7"))
        );
        assert_eq!(
            (val(&d, "water"), val(&d, "battery_low")),
            (json!(false), json!(false))
        );
        let d = dec(&fsk(&hexb(&format!("{pre}A6FB8002528859B0{tail}")), 124)).unwrap();
        assert_eq!(
            (d.channel.as_deref(), val(&d, "water")),
            (Some("1"), json!(true))
        );
        let d = dec(&fsk(&hexb(&format!("{pre}719C548172095140{tail}")), 124)).unwrap();
        assert_eq!(val(&d, "battery_low"), json!(true));
        assert!(
            dec(&fsk(&hexb(&format!("{pre}C770359804085770{tail}")), 124))
                .is_none_or(|d| d.protocol != "bresser_leakage")
        );
        assert!(
            dec(&fsk(&hexb(&format!("{pre}C770359704085870{tail}")), 124))
                .is_none_or(|d| d.protocol != "bresser_leakage")
        );
    }

    #[test]
    fn cavius_door_frame() {
        let mut b = vec![0x07, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x25];
        b.push(crc8(&b, 0x07));
        let frame = |b: &[u8]| {
            fsk(
                &[&[0xAA, 0xAA, 0xAA, 0xAA, 0xD3, 0x15, 0x27][..], b].concat(),
                415,
            )
        };
        let d = dec(&frame(&b)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref(), val(&d, "open")),
            ("cavius_door", "112233445566", Some("open"), json!(true))
        );
        b[8] ^= 1;
        assert!(dec(&frame(&b)).is_none());
    }

    #[test]
    fn cavius_alarm_frame() {
        let frame = |m: u8, bad: bool| {
            let mut b = vec![0xDE, 0xAD, 0xBE, 0xEF, m, !m];
            b.push(crc8le(&b, 0x31, 0) ^ bad as u8);
            b.extend([0x01, 0x02, 0x03, 0x04]);
            let mut l = bits(&[0xAA, 0xAA, 0xAA, 0xAA]);
            l.extend(bits(b"Cavi"));
            l.extend(mca(&bits(&b)));
            l.extend([false; 8]);
            pulses(&l, 206)
        };
        let d = dec(&frame(0x28, false)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("cavius", "01020304", Some("fire_alarm"))
        );
        assert_eq!(
            (val(&d, "alarm"), val(&d, "battery_low"), val(&d, "net_id")),
            (json!(true), json!(true), json!("DEADBEEF"))
        );
        assert!(dec(&frame(0x28, true)).is_none());
    }

    #[test]
    fn fineoffset_wh55_example() {
        let b = hexb("aa aa aa 2d d4 55 30 cf 55 04 02 89 be ae a4 20 10");
        // Same preamble, length and CRC as the TFA 30.3151 (WH1050 FSK), which is routed first.
        assert_eq!(dec(&fsk(&b, 60)).unwrap().protocol, "fineoffset_wh1050");
        let d = route(
            &fsk(&b, 60),
            &["fineoffset_wh1050".into()],
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("fineoffset_wh55", "0CF55", Some("4"))
        );
        assert_eq!(
            (val(&d, "battery_pct"), val(&d, "water"), val(&d, "raw")),
            (json!(80), json!(false), json!(0x0289))
        );
        let mut bad = b;
        bad[10] ^= 0x10;
        assert!(fineoffset_wh55(&fsk(&bad, 60)).is_none());
        // An ID byte above 100 cannot be the weather station's humidity: the leak sensor wins.
        let mut f = vec![0x55, 0x30, 0xCF, 0xC5, 0x04, 0x02, 0x89, 0xBE];
        f.push(crc8(&f, 0x31));
        let b = [&hexb("aa aa aa 2d d4")[..], &f, &hexb("a4 20 10")].concat();
        let d = dec(&fsk(&b, 60)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("fineoffset_wh55", "0CFC5"));
    }

    #[test]
    fn simplisafe_gen3_examples() {
        let r = row(
            "55555554985a8ef0b01004fa89af407800c32b888bff61098d3627bdd5d369ca1800000000",
            296,
        );
        let d = dec(&pulses(&r, 208)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("simplisafe_gen3", "009F5135", Some("sensor"))
        );
        assert!(d.values.is_empty());
        let mut bad = r;
        bad[200] = !bad[200];
        assert!(dec(&pulses(&bad, 208)).is_none());
    }

    /// One CWPIRC half with order 0 / invert 9 (no inversion; words 0, 2, 1): fixed = a << 10 | b.
    fn cwpirc_encode(a: u32, b: u32) -> [u8; 5] {
        let w = [a, 0, b];
        let mut x = 0u64;
        for i in 0..10 {
            for (k, &v) in w.iter().rev().enumerate() {
                x |= ((v >> i & 1) as u64) << (3 * i + k);
            }
        }
        let h = 0x09u64 << 30 | x;
        let v = h.to_be_bytes();
        [v[3], v[4], v[5], v[6], v[7]]
    }

    #[test]
    fn chamberlain_cwpirc_fixed_part() {
        let frame = |fixed: u64, bad: bool| {
            let mut b = vec![0];
            b.extend(cwpirc_encode(
                (fixed >> 30) as u32 & 0x3FF,
                (fixed >> 20) as u32 & 0x3FF,
            ));
            b.push(1);
            b.extend(cwpirc_encode(
                (fixed >> 10) as u32 & 0x3FF,
                fixed as u32 & 0x3FF,
            ));
            let c = crc16(&b, 0x1021, 0) ^ bad as u16;
            b.extend(c.to_be_bytes());
            fsk(
                &[&[0x55, 0x55, 0x55, 0x55, 0x2D, 0xD4][..], &b].concat(),
                25,
            )
        };
        let d = dec(&frame(0x12_3456_78AB, false)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "battery_low")),
            ("chamberlain_cwpirc", "123456788B", json!(true))
        );
        assert!(dec(&frame(0x12_3456_78AB, true)).is_none());
    }

    #[test]
    fn risco_agility_example() {
        let frame = |b: &[u8]| {
            let mut l = bits(&[0x55, 0x55, 0x55, 0x5A]);
            l.extend(dmc(&bits(b), false));
            l.extend([false; 8]);
            pulses(&l, 175)
        };
        let b = hexb("ff 60 01 e1 9c b6 01 74 fe 28 0c 60 60 00 50 be");
        let d = dec(&frame(&b)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("risco_agility", "0174FE"));
        assert_eq!(
            (val(&d, "tamper"), val(&d, "motion"), val(&d, "battery_low")),
            (json!(true), json!(false), json!(false))
        );
        let mut bad = b;
        bad[12] ^= 0x01;
        assert!(dec(&frame(&bad)).is_none());
    }

    /// Raw-line preamble, then data as Manchester with 01 = 1.
    fn mc_b_frame(pre: &[u8], data: &[u8], t: u32) -> Vec<u32> {
        let mut l = bits(&[0x80]);
        l.extend(bits(pre));
        l.extend(mca(&bits(data).iter().map(|b| !b).collect::<Vec<_>>()));
        l.extend([false; 8]);
        pulses(&l, t)
    }

    #[test]
    fn honeywell_security_frame() {
        let frame = |ch: u8, e: u8, poly: u16| {
            let mut b = vec![ch << 4 | 0x0A, 0xBC, 0xDE, e];
            b.extend(crc16(&b, poly, 0).to_be_bytes());
            mc_b_frame(&[0x55, 0x55, 0x55, 0x55, 0x56], &b, 136)
        };
        let d = dec(&frame(8, 0x88, 0x8005)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("honeywell_security", "ABCDE", Some("8"))
        );
        assert_eq!(
            (val(&d, "open"), val(&d, "battery_low"), val(&d, "tamper")),
            (json!(true), json!(true), json!(false))
        );
        let d = dec(&frame(2, 0x04, 0x8050)).unwrap();
        assert_eq!(
            (d.channel.as_deref(), val(&d, "heartbeat")),
            (Some("2"), json!(true))
        );
        assert!(dec(&frame(2, 0x04, 0x8005)).is_none());
    }

    #[test]
    fn jasco_frame() {
        let d = dec(&mc_b_frame(
            &[0xFC, 0x0C],
            &[0x12, 0x34, 0xEF, 0x12 ^ 0x34 ^ 0xEF],
            250,
        ))
        .unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("jasco", "1234", Some("closed"))
        );
        assert!(dec(&mc_b_frame(&[0xFC, 0x0C], &[0x12, 0x34, 0xEF, 0x00], 250)).is_none());
    }

    /// Manchester, zero-bit style (1 = high then low), `t` µs half bits, from the first rise.
    fn mc_train(r: &[bool], t: u32) -> Vec<u32> {
        let levels: Vec<bool> = r
            .iter()
            .flat_map(|&x| [x, !x])
            .skip_while(|&l| !l)
            .collect();
        let mut p: Vec<u32> = levels
            .chunk_by(|a, b| a == b)
            .map(|c| c.len() as u32 * t)
            .collect();
        if p.len() % 2 == 1 {
            p.push(0);
        }
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn vivint_txid_and_types() {
        let frame = |b: &[u8]| {
            let r: Row = bits(&[&[0xFF, 0xFE][..], b].concat())
                .into_iter()
                .map(|x| !x)
                .collect();
            mc_train(&r, 150)
        };
        let mut b = vec![0xD0, 0x01, 0x0F, 0x23, 0x01, 0x37, 0xBE, 0xDA];
        b.extend(crc16(&b, 0x8050, 0).to_be_bytes());
        let d = dec(&frame(&b)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("vivint", "0019-0507610", Some("startup"))
        );
        assert_eq!(
            (val(&d, "model"), val(&d, "battery_level")),
            (json!("V-DW21R"), json!(0x0123))
        );
        let mut b = vec![0x7A, 0x00, 0x05, 0x5C, 0x01, 0x37, 0xBE, 0xDA, 0x30];
        let c = crc16(&b, 0x8050, 0) >> 4;
        b[8] |= (c >> 8) as u8;
        b.push(c as u8);
        let d = dec(&frame(&b)).unwrap();
        assert_eq!(
            (d.cmd.as_deref(), d.values.is_empty()),
            (Some("door"), true)
        );
        b[9] ^= 1;
        assert!(dec(&frame(&b)).is_none());
    }

    #[test]
    fn dsc_security_frame() {
        let frame = |status: u8, esn: u32, bit: u32, bad: bool| {
            let mut b = vec![status, (esn >> 16) as u8, (esn >> 8) as u8, esn as u8];
            b.push(crc8le(&b, 0xF5, 0x3D) ^ bad as u8);
            let d = bits(&b);
            let mut row = vec![true; 4];
            for (k, &x) in d.iter().enumerate() {
                if (8..40).contains(&k) && k % 8 == 0 {
                    row.push(true);
                }
                row.push(x);
            }
            let mut l = vec![true; 10];
            l.extend(row.iter().flat_map(|&x| [false, x]));
            pulses(&l, bit / 2)
        };
        let d = dec(&frame(0xA3, 0x2A1B3C, 500, false)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("dsc_security", "2A1B3C", Some("event"))
        );
        assert_eq!(
            (val(&d, "open"), val(&d, "tamper"), val(&d, "battery_low")),
            (json!(false), json!(false), json!(false))
        );
        let d = dec(&frame(0xC8, 0x512340, 1072, false)).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                d.cmd.as_deref(),
                val(&d, "battery_low"),
                val(&d, "tamper")
            ),
            ("512340", Some("heartbeat"), json!(true), json!(true))
        );
        assert!(dec(&frame(0xA3, 0x2A1B3C, 500, true)).is_none());
    }

    #[test]
    fn honeywell_activlink_rows() {
        let frame = |b: [u8; 6]| {
            let r = bits(&b);
            // On air inverted: a data 1 is the long mark.
            pwm_train(
                &rows_of(&r, 5),
                (340, 200),
                (175, 360),
                Some((500, 300)),
                300,
            )
        };
        let mut b = [0xAB, 0xCD, 0xE0, 0x50, 0x00, 0x22];
        b[5] |= (bits(&b).iter().filter(|&&x| x).count() % 2) as u8;
        let d = dec(&frame(b)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("honeywell_activlink", "ABCDE", Some("contact"))
        );
        assert_eq!(
            (val(&d, "open"), val(&d, "battery_low"), val(&d, "tamper")),
            (json!(true), json!(true), json!(false))
        );
        b[5] ^= 1;
        assert!(dec(&frame(b)).is_none());
    }

    #[test]
    fn visonic_powercode_examples() {
        let frame = |s: &str| {
            let r: Row = s
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| c == '1')
                .collect();
            pwm_train(&rows_of(&r, 3), (400, 800), (800, 400), None, 3000)
        };
        let d = dec(&frame("1 01101111 01000111 01110000 10001100 1001")).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "tamper"),
                val(&d, "alarm")
            ),
            ("visonic_powercode", "6F4770", json!(true), json!(false))
        );
        let d = dec(&frame("1 01101111 01000111 01110000 01001100 0101")).unwrap();
        assert_eq!(
            (val(&d, "tamper"), val(&d, "alarm")),
            (json!(false), json!(true))
        );
        assert!(dec(&frame("1 01101111 01000111 01110000 01001100 0100")).is_none());
    }

    #[test]
    fn yale_hsa_message() {
        let frame = |b: [u8; 5], fix: u8| {
            let mut m = b.to_vec();
            m.push(0u8.wrapping_sub(m.iter().fold(0u8, |a, &x| a.wrapping_add(x))) ^ fix);
            let rows: Vec<Row> = m
                .iter()
                .enumerate()
                .map(|(k, &x)| [bits_of(0b0101, 4), vec![k == 5], bits_of(x as u64, 8)].concat())
                .collect();
            pwm_train(&rows, (850, 978), (1460, 368), Some((5380, 1000)), 368)
        };
        let d = dec(&frame([0x12, 0x34, 0xAC, 0x10, 0x01], 0)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                d.cmd.as_deref()
            ),
            ("yale_hsa", "1234", Some("contact"), Some("open"))
        );
        let d = dec(&frame([0x12, 0x35, 0x15, 0x30, 0x04], 0)).unwrap();
        assert_eq!(
            (d.channel.as_deref(), val(&d, "tamper")),
            (Some("pir"), json!(true))
        );
        // A keypad: ID and type only.
        let d = dec(&frame([0x12, 0x36, 0x42, 0x55, 0x07], 0)).unwrap();
        assert_eq!(
            (d.channel.as_deref(), d.cmd.as_deref(), d.values.is_empty()),
            (Some("42"), None, true)
        );
        assert!(dec(&frame([0x12, 0x34, 0xAC, 0x10, 0x01], 1)).is_none());
    }

    fn govee_train(b: &[u8]) -> Vec<u32> {
        // On air inverted: a data 1 is the long mark.
        pwm_train(&rows_of(&bits(b), 4), (940, 500), (440, 500), None, 3000)
    }

    #[test]
    fn govee_examples() {
        let d = dec(&govee_train(&[0x6F, 0x3A, 0xFA, 0xFA, 0xF8, 0xAF])).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("govee", "6F3A", Some("button"))
        );
        let d = dec(&govee_train(&[0x23, 0x03, 0xFC, 0x4D, 0xFC, 0xB7])).unwrap();
        assert_eq!(
            (d.cmd.as_deref(), val(&d, "battery_pct")),
            (Some("battery"), json!(0x4D))
        );
        assert!(dec(&govee_train(&[0x6F, 0x3A, 0xFA, 0xFA, 0xF8, 0xAD])).is_none());
        let mut b = vec![0x12, 0x34, 0x32, 0x00];
        b.extend(crc16(&b, 0x1021, 0x1D0F).to_be_bytes());
        let d = dec(&govee_train(&b)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.cmd.as_deref(),
                val(&d, "water")
            ),
            ("govee_h5054", "1234", Some("leak"), json!(true))
        );
        b[3] = 1;
        assert!(dec(&govee_train(&b)).is_none());
    }

    #[test]
    fn elro_db286a_example() {
        let r = row("37f62a6c80", 33);
        let train = |n| pwm_train(&rows_of(&r, n), (456, 1540), (1448, 544), None, 7016);
        let d = dec(&train(6)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("elro_db286a", "37F62A6C", Some("ring"))
        );
        assert!(dec(&train(4)).is_none_or(|d| d.protocol != "elro_db286a"));
    }

    #[test]
    fn generic_motion_codes() {
        let train = |code: u64, n: usize| {
            let r = bits_of(code, 20);
            let mut p = vec![8000, 1672];
            p.extend(pwm_train(
                &rows_of(&r, n),
                (888, 920),
                (1332, 472),
                None,
                1672,
            ));
            p
        };
        let d = dec(&train(0x800A2, 4)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.cmd.as_deref(),
                val(&d, "motion")
            ),
            ("generic_motion", "800A2", Some("motion"), json!(true))
        );
        let d = dec(&train(0x80042, 4)).unwrap();
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("-", Some("arm")));
        assert!(dec(&train(0x800A2, 2)).is_none_or(|d| d.protocol != "generic_motion"));
    }

    fn x10_sec_train(b: [u8; 5], flip: bool) -> Vec<u32> {
        let mut r = bits(&b);
        r.push(r.iter().filter(|&&x| x).count() % 2 == 1);
        if flip {
            r[40] = !r[40];
        }
        let mut p = vec![9000, 4500];
        for x in r {
            p.extend([562, if x { 1687 } else { 562 }]);
        }
        p.extend([562, END]);
        p
    }

    #[test]
    fn x10_security_events() {
        let d = dec(&x10_sec_train([0x3C, 0x33, 0x81, 0x7E, 0x5A], false)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            ("x10_security", "3C5A", Some("closed"))
        );
        assert_eq!(
            (val(&d, "open"), val(&d, "battery_low")),
            (json!(false), json!(true))
        );
        let d = dec(&x10_sec_train([0x3C, 0x33, 0x0C, 0xF3, 0x5A], false)).unwrap();
        assert_eq!(
            (d.cmd.as_deref(), val(&d, "motion")),
            (Some("motion"), json!(true))
        );
        assert!(dec(&x10_sec_train([0x3C, 0x33, 0x81, 0x7E, 0x5A], true)).is_none());
    }

    fn interlogix_train(serial: [u8; 3], status: [u8; 2], bad: bool) -> Vec<u32> {
        let mut m: Vec<u8> = [serial[2], serial[1], serial[0]]
            .map(u8::reverse_bits)
            .to_vec();
        m.extend(status);
        let x = xor(&m);
        let x = (x >> 4) ^ (x & 0xF);
        let par = ((x >> 2) ^ (x & 3) ^ 3) ^ bad as u8;
        let mut r = vec![false; 12];
        r.push(true);
        r.extend(bits(&m));
        r.extend([par >> 1 == 1, par & 1 == 1, false, true, false, true]);
        let mut p = vec![976, 122];
        for x in r {
            p.extend([122, if x { 244 } else { 122 }]);
        }
        p.extend([122, END]);
        p
    }

    #[test]
    fn interlogix_contact_and_keyfob() {
        let d = dec(&interlogix_train([0xA1, 0x23, 0x45], [0x14, 0x40], false)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("interlogix", "A12345", Some("contact"))
        );
        assert_eq!(
            (
                val(&d, "battery_low"),
                val(&d, "switch1_open"),
                val(&d, "switch3_open"),
                val(&d, "switch2_open")
            ),
            (json!(true), json!(true), json!(true), json!(false))
        );
        let d = dec(&interlogix_train([0xF0, 0x0B, 0x2C], [0x08, 0x00], false)).unwrap();
        assert_eq!(
            (d.channel.as_deref(), d.cmd.as_deref()),
            (Some("keyfob"), Some("2"))
        );
        assert!(dec(&interlogix_train([0xA1, 0x23, 0x45], [0x14, 0x40], true)).is_none());
    }

    fn simplisafe_train(kind: u8, id: &[u8; 5], seq: u8, state: u8, sum: u8) -> Vec<u32> {
        let mut raw = vec![0xCC, 0x5F, !kind];
        raw.extend(
            id.iter()
                .chain(&[seq, state, sum, 0x00])
                .map(|x| !x.reverse_bits()),
        );
        let r = &bits(&raw)[..92];
        let mut p: Vec<u32> = Vec::new();
        for _ in 0..2 {
            p.extend(r.iter().map(|&x| if x { 500 } else { 1000 }));
            p.push(1600);
        }
        if p.len() % 2 == 1 {
            p.push(END);
        } else {
            p.extend([1600, END]);
        }
        p
    }

    #[test]
    fn simplisafe_sensor_and_no_pin() {
        let d = dec(&simplisafe_train(0x88, b"AB12C", 9, 1, 10)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref(), val(&d, "open")),
            ("simplisafe", "AB12C", Some("open"), json!(true))
        );
        assert!(dec(&simplisafe_train(0x88, b"AB12C", 9, 1, 11)).is_none());
        // A keypad PIN frame is never decoded.
        assert!(dec(&simplisafe_train(0x66, b"AB12C", 9, 0x34, 0x12)).is_none());
    }
}
