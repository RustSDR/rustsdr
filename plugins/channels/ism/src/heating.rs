//! Heating, thermostats, fans and fireplaces. 868 MHz: Vaillant calorMatic VRT 340f, Danfoss CFR,
//! Delta Dore X3D, Eberle Instat 868-r1, Honeywell CM921 / evohome, Watts Vision. 433.92 MHz: Watts
//! WFHT-LCD-RF and WFHT-RF, Celsia CZC1, the universal 24 V fan controller. 303–315 MHz: Martec MPLCD
//! and Regency ceiling-fan remotes, SmartFire Proflame 2 fireplace remotes.
//!
//! Values: `temperature_c`, `setpoint_c`, `valve_pct` (heat demand), `mode`, `fan_speed`, `light`,
//! `battery_low`. Message counters and rolling codes (Danfoss, Delta Dore, the Eberle on/off code,
//! the 24 V fan remote) are never shown.
//!
//! shortcut: Delta Dore X2D (868 MHz OOK) is listed for identification only, as its frame has no
//! check to confirm a layout; decode it once a capture does. Delta Dore X3D register payloads and
//! the Honeywell domain/parameter messages show the command only.

use crate::decoders::{Decoded, Proto, Timing::*, bytes, crc8, p, synth::bits_of, word};
use crate::tpms::line;
use crate::weather::{
    ANY, Row, after, crc8i, dmc, mc_zerobit, nibble_sum, nrz, pwm, r1, repeated, sum, take,
};
use sdr_dsp::crc::{crc16, crc16_lsb};
use serde_json::{Value, json};

pub static PROTOCOLS: &[Proto] = &[
    p("vaillant_vrt340f", ANY, None, Any, Some(vaillant_vrt340f)),
    p("danfoss_cfr", ANY, None, Any, Some(danfoss_cfr)),
    p("deltadore_x3d", ANY, None, Any, Some(deltadore_x3d)),
    p("eberle_instat868", ANY, None, Any, Some(eberle_instat868)),
    p("honeywell_cm921", ANY, None, Any, Some(honeywell_cm921)),
    p("watts_vision", ANY, None, Any, Some(watts_vision)),
    p("watts_wfht_lcd", ANY, None, Any, Some(watts_wfht_lcd)),
    p("watts_wfht", ANY, None, Pwm(260, 600), Some(watts_wfht)),
    p("celsia_czc1", ANY, None, Any, Some(celsia_czc1)),
    p("martec_mplcd", ANY, None, Pwm(292, 648), Some(martec_mplcd)),
    p("regency_fan", ANY, None, Pwm(450, 970), Some(regency_fan)),
    p("proflame2", ANY, None, Any, Some(proflame2)),
    p("unifan_24v", ANY, None, Pwm(256, 756), Some(unifan_24v)),
    // Identify only (see the shortcut note at the top).
    p("x2d", &[(100, 290)], None, Any, None),
];

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Bytes from bits sent LSB first (a short last chunk fills the low bits).
fn lsb_bytes(bits: &[bool]) -> Vec<u8> {
    bits.chunks(8)
        .map(|c| c.iter().rev().fold(0, |a, &x| a << 1 | x as u8))
        .collect()
}

/// The bit position just after every match of the `n`-bit pattern `pat`.
fn hits(r: &[bool], pat: u64, n: usize) -> impl Iterator<Item = usize> + '_ {
    let want = bits_of(pat, n);
    (n..=r.len()).filter(move |&e| r[e - n..e] == want[..])
}

/// Tenths of a degree Fahrenheit → °C.
fn f10_to_c(raw: i16) -> Value {
    r1((raw as f64 / 10.0 - 32.0) / 1.8)
}

/// Vaillant calorMatic VRT 340f, 868 MHz OOK differential Manchester (half-bit 836 µs), a 0 dropped
/// after five 1s, bytes LSB first: 00 00 7E, ID 16, 4 constant/repeat bytes, water (bit 3 clear =
/// pre-heat on), heating (bit 7 two-point mode, bits 6–0 target water °C), battery, then a 16-bit
/// check: sum of the bytes from the ID on + check = 0. A 168-bit frame is the RF-detect message.
fn vaillant_vrt340f(p: &[u32]) -> Option<Decoded> {
    dmc(p, 836, 1648, 120, 4000).iter().find_map(|r| {
        let (mut bits, mut ones) = (Vec::with_capacity(r.len()), 0);
        for &x in r {
            if x || ones != 5 {
                bits.push(x);
            }
            ones = if x { ones + 1 } else { 0 };
        }
        let end = match bits.len() {
            128..=131 => 12,
            168..=171 => 17,
            _ => return None,
        };
        let b = lsb_bytes(&bits);
        let s = b[3..end]
            .iter()
            .fold(0u16, |a, &x| a.wrapping_add(x as u16));
        if b[..3] != [0, 0, 0x7E]
            || s.wrapping_add(u16::from_be_bytes([b[end], b[end + 1]])) != 0
            || s == 0
        {
            return None;
        }
        if end == 17 {
            return Some(Decoded::new("vaillant_vrt340f", hex(&b[11..13])).cmd("RF detect"));
        }
        let mode = match b[10] {
            0 => "off",
            x if x & 0x80 != 0 => "2-point",
            _ => "analogue",
        };
        Some(
            Decoded::new("vaillant_vrt340f", hex(&b[3..5]))
                .value("mode", json!(mode))
                .value("setpoint_c", json!(b[10] & 0x7F))
                .value("water_preheat", json!(b[9] & 8 == 0))
                .value("battery_low", json!(b[11] != 0)),
        )
    })
}

/// Danfoss CFR thermostat, FSK NRZ 100 µs: AA… preamble, then 21 nibbles each sent as a 6-bit
/// code (the frame starts E 0 2 = 36 5C…). After the leading E: 02, ID 16, counter and switch
/// (2 day, 4 timer, 8 night), temperature and setpoint (fraction byte /256, then whole °C), CRC-16
/// (0x1021, init 0) over the 8 bytes before it. The counter is not shown.
fn danfoss_cfr(p: &[u32]) -> Option<Decoded> {
    // The 6-bit code of nibble n.
    const SIX: [u64; 16] = [
        0x25, 0x29, 0x32, 0x0E, 0x13, 0x2A, 0x1A, 0x26, 0x34, 0x19, 0x15, 0x31, 0x2C, 0x0B, 0x0D,
        0x16,
    ];
    nrz(p, 100.0).iter().find_map(|r| {
        let at = after(r, &[0x36, 0x5C], 16)? - 10;
        let nib = |k: usize| {
            r.get(at + 6 * k..at + 6 * k + 6)
                .and_then(|s| SIX.iter().position(|&c| c == word(s)))
        };
        let b = (0..10)
            .map(|n| Some((nib(2 * n)? << 4 | nib(2 * n + 1)?) as u8))
            .collect::<Option<Vec<u8>>>()?;
        if b[0] != 0x02 || crc16(&b[..8], 0x1021, 0) != u16::from_be_bytes([b[8], b[9]]) {
            return None;
        }
        let c = |whole: u8, frac: u8| {
            json!(((whole as f64 + frac as f64 / 256.0) * 100.0).round() / 100.0)
        };
        let d = Decoded::new("danfoss_cfr", hex(&b[1..3]))
            .value("temperature_c", c(b[5], b[4]))
            .value("setpoint_c", c(b[7], b[6]));
        Some(match b[3] & 0xF {
            2 => d.value("mode", json!("day")),
            4 => d.value("mode", json!("timer")),
            8 => d.value("mode", json!("night")),
            _ => d,
        })
    })
}

/// The SX1211's data whitening: PN9 (x⁹ + x⁵ + 1, all ones at the start), each key byte reversed.
fn sx1211_whiten(buf: &mut [u8]) {
    let mut s: u16 = 0x1FF;
    for b in buf {
        *b ^= (s as u8).reverse_bits();
        for _ in 0..8 {
            s = s >> 1 | ((s ^ s >> 5) & 1) << 8;
        }
    }
}

/// Delta Dore X3D thermostats, actors and window sensors, 868.95 MHz FSK NRZ 25 µs: AA AA AA AA,
/// sync 81 69 96 7E, then whitened: length (counting itself), FF, message number, type (0 window
/// sensor, 1 standard, 2 pairing, 3 actor beacon), header length and flags (0x20 = no payload), the
/// thermostat's 24-bit ID (LE), network, 3 flag bytes (the 2nd: window 0x41 opened / 0x01 closed;
/// the 3rd = 0x08: temperature type (1 = outdoor) and LE i16 /100 °C follow), …, CRC-16 (0x1021,
/// init 0) over everything before it. Message numbers and IDs are not shown.
fn deltadore_x3d(p: &[u32]) -> Option<Decoded> {
    nrz(p, 25.0).iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xAA, 0x81, 0x69, 0x96, 0x7E], 48)?;
        let mut n = take(r, at, 1);
        sx1211_whiten(&mut n);
        let n = n[0] as usize;
        // The last byte's trailing zeros may merge into the idle after the burst.
        if !(17..=64).contains(&n) || at + 8 * (n - 1) > r.len() {
            return None;
        }
        let mut f = take(r, at, n);
        sx1211_whiten(&mut f);
        if f[1] != 0xFF || crc16(&f[..n - 2], 0x1021, 0) != u16::from_be_bytes([f[n - 2], f[n - 1]])
        {
            return None;
        }
        let kind = ["window sensor", "standard", "pairing", "beacon"]
            .get(f[3] as usize)
            .copied()
            .unwrap_or("other");
        let mut d = Decoded::new(
            "deltadore_x3d",
            format!("{:06X}", u32::from_le_bytes([f[5], f[6], f[7], 0])),
        )
        .cmd(kind);
        if f[11] == 0x08 && n >= 20 {
            let key = if f[12] == 1 {
                "outdoor_temperature_c"
            } else {
                "temperature_c"
            };
            d = d.value(key, r1(i16::from_le_bytes([f[13], f[14]]) as f64 / 100.0));
        }
        if f[4] & 0x20 != 0 {
            match f[10] {
                0x41 => d = d.value("window", json!("open")),
                0x01 => d = d.value("window", json!("closed")),
                _ => {}
            }
        }
        Some(d)
    })
}

/// Eberle Instat 868-r1 floor-heating remote, 868 MHz FSK NRZ 400 µs: a fixed 30-bit start (…0F E0
/// 3), then 25 differential-Manchester bits (a cell edge always, a mid-cell edge = 0): a lead bit and
/// 24 data bits whose 6 nibbles, each read LSB first, sum to B (mod 16). Gray-decoded (running XOR)
/// and inverted, the data is ID 12, action, data, check; the action code depends on the ID's parity.
/// The on/off data nibble is a rolling code and is not shown.
fn eberle_instat868(p: &[u32]) -> Option<Decoded> {
    nrz(p, 400.0).iter().find_map(|r| {
        hits(r, 0x3F80C, 22).find_map(|at| {
            let c = r.get(at..at + 50)?;
            let mut d = Vec::with_capacity(25);
            for (k, cell) in c.chunks(2).enumerate() {
                if k > 0 && cell[0] == c[2 * k - 1] {
                    return None;
                }
                d.push(cell[0] == cell[1]);
            }
            let d = &d[1..];
            let check: u32 = lsb_bytes(d).iter().map(|&x| nibble_sum(&[x])).sum();
            if check & 0xF != 0xB {
                return None;
            }
            let mut acc = false;
            let g: Vec<bool> = d
                .iter()
                .map(|&x| {
                    acc ^= x;
                    !acc
                })
                .collect();
            let (id, action) = (word(&g[..12]), word(&g[12..16]));
            let odd = id & 1 == 1;
            let cmd = [
                ("learn", 0x3, 0xC),
                ("reset", 0xB, 0x4),
                ("on", 0xE, 0x1),
                ("off", 0x5, 0xA),
            ]
            .iter()
            .find(|c| action == if odd { c.1 } else { c.2 })?
            .0;
            Some(Decoded::new("eberle_instat868", format!("{id:03X}")).cmd(cmd))
        })
    })
}

/// Honeywell CM921 / evohome (RAMSES-II), 868.3 MHz FSK NRZ 26 µs: UART-framed bytes (start 0, 8 bits
/// LSB first, stop 1) 55 FF 00 33 55 53, the message Manchester-coded (01 = 1), then 35 55…. Message:
/// header (0x14: 1 device ID, 0x10/0x18/0x1C/0x3C: 2), 3-byte device IDs, command 16, payload length,
/// payload, and a byte that makes the sum of all bytes 0. Shown: 0x2309 zone setpoint and 0x30C9 zone
/// temperature (/100 °C), 0x3150 heat demand (/2 %); other commands by number.
fn honeywell_cm921(p: &[u32]) -> Option<Decoded> {
    nrz(p, 26.0).iter().find_map(|r| {
        let mut at = after(r, &[0x55, 0x5F, 0xF0, 0x04], 30)?;
        let mut u = Vec::new();
        while let Some(f) = r.get(at..at + 10).filter(|f| !f[0] && f[9]) {
            u.push(lsb_bytes(&f[1..9])[0]);
            at += 10;
        }
        let end = u.iter().rposition(|&x| x != 0x55)?;
        if u.len() < 4
            || u[..3] != [0x33, 0x55, 0x53]
            || u[end] != 0x35
            || end + 1 == u.len()
            || (end - 3) % 2 != 0
        {
            return None;
        }
        let chips: Vec<bool> = u[3..end]
            .iter()
            .flat_map(|&x| bits_of(x as u64, 8))
            .collect();
        let k = bytes(
            &chips
                .chunks(2)
                .map(|c| (c[0] != c[1]).then_some(c[1]))
                .collect::<Option<Vec<bool>>>()?,
        );
        if k.len() < 7 || sum(&k) != 0 {
            return None;
        }
        let ids = match k[0] {
            0x14 => 1,
            0x10 | 0x18 | 0x1C | 0x3C => 2,
            _ => return None,
        };
        let c = 1 + 3 * ids;
        let (cmd, n) = (
            u16::from_be_bytes([*k.get(c)?, *k.get(c + 1)?]),
            *k.get(c + 2)? as usize,
        );
        let pl = k.get(c + 3..c + 3 + n).filter(|_| c + 3 + n < k.len())?;
        let be = |i: usize| i16::from_be_bytes([pl[i], pl[i + 1]]);
        let d = Decoded::new("honeywell_cm921", hex(&k[1..4]));
        Some(match (cmd, n) {
            (0x2309, 3) if be(1) < 0x7EFF => d
                .cmd("setpoint")
                .channel(pl[0])
                .value("setpoint_c", json!(be(1) as f64 / 100.0)),
            (0x2309, 3) => d.cmd("setpoint").channel(pl[0]),
            (0x30C9, 3..) if n % 3 == 0 && be(1) != 0x7FFF => d
                .cmd("temperature")
                .channel(pl[0])
                .value("temperature_c", json!(be(1) as f64 / 100.0)),
            (0x3150, 2) => d
                .cmd("heat demand")
                .channel(pl[0])
                .value("valve_pct", json!(pl[1] as f64 / 2.0)),
            _ => d.cmd(format!("{cmd:04X}")),
        })
    })
}

/// Watts Vision thermostats, 868.3 MHz FSK NRZ 26 µs: AA, sync D391 D391, length (0x14 or 0x22),
/// source ID 32, C6, destination 32, records (tag, then (tag >> 6) + 1 value bytes; 0 ends), CRC-16/
/// MODBUS (LE) over ID…records, CRC-16 (0x8005, init FFFF, BE) over length…MODBUS CRC. Records 0x4B
/// temperature and 0x8A setpoint + mode, in BE tenths °F (0x084C = no reading).
fn watts_vision(p: &[u32]) -> Option<Decoded> {
    const MODES: [(u8, &str); 8] = [
        (0, "comfort"),
        (1, "off"),
        (2, "anti-freeze"),
        (3, "eco"),
        (4, "boost"),
        (8, "auto"),
        (0x0B, "auto"),
        (0x10, "manual"),
    ];
    nrz(p, 26.0).iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xD3, 0x91, 0xD3, 0x91], 40)?;
        let n = take(r, at, 1)[0] as usize;
        if (n != 0x14 && n != 0x22) || at + 8 * (n + 2) > r.len() {
            return None;
        }
        let b = take(r, at, n + 3);
        if crc16_lsb(&b[1..n - 1], 0xA001, 0xFFFF) != u16::from_le_bytes([b[n - 1], b[n]])
            || crc16(&b[..=n], 0x8005, 0xFFFF) != u16::from_be_bytes([b[n + 1], b[n + 2]])
            || b[5] != 0xC6
        {
            return None;
        }
        let mut d = Decoded::new("watts_vision", hex(&b[1..5]));
        let mut i = 10;
        while i < n - 1 && b[i] != 0 {
            let len = (b[i] >> 6) as usize + 1;
            if i + 1 + len > n - 1 {
                break;
            }
            let (v, t) = (&b[i + 1..], i16::from_be_bytes([b[i + 1], b[i + 2]]));
            match b[i] {
                0x4B if t != 0x084C => d = d.value("temperature_c", f10_to_c(t)),
                0x8A => {
                    if t != 0x084C {
                        d = d.value("setpoint_c", f10_to_c(t));
                    }
                    if let Some((_, m)) = MODES.iter().find(|m| m.0 == v[2]) {
                        d = d.value("mode", json!(m));
                    }
                }
                _ => {}
            }
            i += 1 + len;
        }
        Some(d)
    })
}

/// Watts WFHT-LCD-RF / WFHC-MASTER H&C-RF underfloor thermostats, 433.92 MHz OOK zero-bit Manchester
/// (half-bit 460 µs): 2AAAAAAA, sync D391 D391, 0D FF FF FE, mode (bit 1 heat, bit 0 pairing, others
/// 0), ID 24, temperature and setpoint (BE /10 °C), call for heat (0 / 100), CRC-8 (0xE6) over the 12
/// bytes from 0D ^ BE ^ call for heat, CRC-16 (0x8005, init FFFF) over the 14 bytes before it.
fn watts_wfht_lcd(p: &[u32]) -> Option<Decoded> {
    // A two-half-bit gap (≈ 920 µs) is data: only a longer one ends the row.
    mc_zerobit(p, 460, 1200).iter().find_map(|r| {
        let at = after(r, &[0xD3, 0x91, 0xD3, 0x91], 32).filter(|&a| a + 128 <= r.len())?;
        let b = take(r, at, 16);
        if b[..4] != [0x0D, 0xFF, 0xFF, 0xFE]
            || b[4] & 0xFC != 0
            || b[5..8] == [0, 0, 0]
            || crc8(&b[..12], 0xE6) ^ 0xBE ^ b[12] != b[13]
            || crc16(&b[..14], 0x8005, 0xFFFF) != u16::from_be_bytes([b[14], b[15]])
        {
            return None;
        }
        let t = |i: usize| r1(i16::from_be_bytes([b[i], b[i + 1]]) as f64 / 10.0);
        let d = Decoded::new("watts_wfht_lcd", hex(&b[5..8]))
            .value("temperature_c", t(8))
            .value("setpoint_c", t(10))
            .value("mode", json!(if b[4] & 2 != 0 { "heat" } else { "cool" }))
            .value("valve_pct", json!(if b[12] == 0x64 { 100 } else { 0 }));
        Some(if b[4] & 1 != 0 { d.cmd("pairing") } else { d })
    })
}

/// Watts WFHT-RF thermostat (older generation), OOK PWM after a ≈ 6 ms lead-in: 54 bits, a 600 µs
/// mark = 1 (260 µs = 0): A5, then LSB first ID 16, flags 4 (bit 0 pairing), temperature 9 and
/// setpoint 9 (/10 °C), and the 8-bit sum of those fields' bytes.
fn watts_wfht(p: &[u32]) -> Option<Decoded> {
    pwm(p, 260, 600, 6000, 900)
        .iter()
        .filter(|r| r.len() == 54)
        .find_map(|r| {
            let bits: Row = r.iter().map(|&x| !x).collect();
            let f = |a: usize, b: usize| lsb_bytes(&bits[a..b]);
            let (id, flags, temp, setp) = (f(8, 24), f(24, 28), f(28, 37), f(37, 46));
            let all = [&id[..], &flags, &temp, &setp].concat();
            if word(&bits[..8]) != 0xA5 || sum(&all) != f(46, 54)[0] || all.iter().all(|&x| x == 0)
            {
                return None;
            }
            let v = |x: &[u8]| u16::from_le_bytes([x[0], x[1]]);
            let d = Decoded::new("watts_wfht", format!("{:04X}", v(&id)))
                .value("temperature_c", r1(v(&temp) as f64 / 10.0))
                .value("setpoint_c", r1(v(&setp) as f64 / 10.0));
            Some(if flags[0] & 1 != 0 {
                d.cmd("pairing")
            } else {
                d
            })
        })
}

/// Celsia CZC1 heater thermostat, 433.92 MHz OOK NRZ 1220 µs: CC… preamble, 55555555, then each
/// bit pair sent as a byte (55 = 00, 5A = 01, A5 = 10, AA = 11) up to F0. Command: ID 16, F0, heat
/// level (bit-reversed, 0–255), CRC-8; pairing: ID 16, 00, CRC-8 (0x31, init D7; 0 over all bytes).
fn celsia_czc1(p: &[u32]) -> Option<Decoded> {
    let r = line(p, 1220.0, false)?;
    hits(&r, 0xCCCC_CCCC_5555_5555, 64).find_map(|at| {
        let mut pairs = Vec::new();
        for c in r[at..].as_chunks::<8>().0 {
            pairs.push(match word(c) {
                0x55 => 0u8,
                0x5A => 1,
                0xA5 => 2,
                0xAA => 3,
                0xF0 => break,
                _ => return None,
            });
        }
        let d: Vec<u8> = pairs
            .chunks(4)
            .map(|c| c.iter().fold(0, |a, &x| a << 2 | x))
            .collect();
        let command = match (pairs.len(), d.get(2)) {
            (20, Some(0xF0)) => true,
            (16, Some(0x00)) => false,
            _ => return None,
        };
        if crc8i(&d, 0x31, 0xD7) != 0 {
            return None;
        }
        let o = Decoded::new("celsia_czc1", hex(&d[..2]));
        Some(if command {
            o.value("heat_level", json!(d[3].reverse_bits()))
        } else {
            o.cmd("pairing")
        })
    })
}

/// Martec MPLCD ceiling-fan remote, OOK PWM (292 µs mark = 1, 648 µs = 0), 22 bits sent at least
/// twice: 1000, channel 4 (inverted, LSB first), dimmer 7 (0 off, 1 full … 41), fan speed 2 (0 off,
/// 1 high, 2 medium, 3 low), 1 unknown, check = nibble sum of bits 1–16 (mod 16).
fn martec_mplcd(p: &[u32]) -> Option<Decoded> {
    let rows = pwm(p, 292, 648, 0, 850);
    let r = repeated(&rows, 2, 22).filter(|r| r.len() == 22)?;
    let b = bytes(&r[1..17]);
    let dim = word(&r[8..15]);
    if word(&r[..4]) != 0x8
        || b == [0, 0]
        || dim > 41
        || nibble_sum(&b) & 0xF != word(&r[18..22]) as u32
    {
        return None;
    }
    let ch = (0..4).fold(0u8, |a, i| a | (!r[4 + i] as u8) << i);
    Some(
        Decoded::new("martec_mplcd", ch.to_string())
            .value("light", json!(if dim == 0 { 0 } else { 42 - dim }))
            .value(
                "fan_speed",
                json!(["off", "high", "medium", "low"][word(&r[15..17]) as usize]),
            ),
    )
}

/// Regency ceiling-fan remote, 303.9 MHz OOK PWM: a 576 µs start mark, then 20 bits (970 µs mark =
/// 1, 450 µs = 0) sent 4 or more times, LSB first: channel 4 (inverted), command 4, value 8, check
/// 4 = nibble sum of the first two bytes. Commands: 1 stop, 2 fan speed 1–7, 4 light 0–C3, 5 light
/// delay, 6 direction (07 / 83).
fn regency_fan(p: &[u32]) -> Option<Decoded> {
    let rows: Vec<Row> = pwm(p, 580, 976, 0, 8000)
        .into_iter()
        .map(|r| r.into_iter().map(|x| !x).collect())
        .collect();
    let r = repeated(&rows, 4, 21).filter(|r| r.len() == 21)?;
    let b = lsb_bytes(&r[1..]);
    if nibble_sum(&b[..2]) & 0xF != b[2] as u32 {
        return None;
    }
    let (cmd, v) = (b[0] >> 4, b[1]);
    let d = Decoded::new("regency_fan", (!b[0] & 0xF).to_string());
    Some(match cmd {
        1 => d.cmd("stop"),
        2 if (1..=7).contains(&v) => d.cmd("fan speed").value("fan_speed", json!(v)),
        4 if v <= 0xC3 => d.cmd("light").value("light", json!(v)),
        5 if v <= 1 => d.cmd("light delay").value("light_delay", json!(v == 1)),
        6 if v == 0x07 || v == 0x83 => d.cmd("direction").value(
            "direction",
            json!(if v == 0x07 {
                "clockwise"
            } else {
                "counter-clockwise"
            }),
        ),
        _ => return None,
    })
}

/// SmartFire Proflame 2 fireplace remote, 314.97 MHz OOK NRZ 417 µs: 7 words of 26 chips: sync 11,
/// then 11 bits (10 = 1, 01 = 0): 1, 8 data bits, pad (1 in the first word only), even parity over
/// data + pad, 1. Data: serial 24, command 1 (pilot, light 0–7, thermostat, power), command 2
/// (front, fan 0–7, aux, flame 0–7), 2 bytes not checked.
fn proflame2(p: &[u32]) -> Option<Decoded> {
    let l = line(p, 417.0, false)?;
    l.windows(182).find_map(|w| {
        let mut b = [0u8; 7];
        for (f, c) in w.chunks(26).enumerate() {
            if c[..4] != [true, true, true, false] {
                return None;
            }
            let bits = c[4..]
                .chunks(2)
                .map(|x| (x[0] != x[1]).then_some(x[0]))
                .collect::<Option<Vec<bool>>>()?;
            let (data, pad, par) = (word(&bits[..8]) as u8, bits[8], bits[9]);
            if pad != (f == 0) || (data.count_ones() % 2 == 1) ^ pad ^ par || !bits[10] {
                return None;
            }
            b[f] = data;
        }
        let bit = |x: u8, i: u8| json!(x >> i & 1 == 1);
        Some(
            Decoded::new("proflame2", hex(&b[..3]))
                .cmd(if b[3] & 1 == 1 { "on" } else { "off" })
                .value("flame", json!(b[4] & 7))
                .value("fan_speed", json!(b[4] >> 4 & 7))
                .value("light", json!(b[3] >> 4 & 7))
                .value("pilot", bit(b[3], 7))
                .value("thermostat", bit(b[3], 1))
                .value("front", bit(b[4], 7))
                .value("aux", bit(b[4], 3)),
        )
    })
}

/// Universal reversible 24 V fan controller remote, 433.92 MHz OOK PWM (256 µs mark = 1, 756 µs =
/// 0) after a 3.6 ms mark: 33 bits sent 3 or more times: address 20, button 5, counter 3, check 4
/// (the XOR of the 4 bytes, folded to a nibble, is A), 1. The counter is not shown.
fn unifan_24v(p: &[u32]) -> Option<Decoded> {
    let rows = pwm(p, 256, 756, 3616, 8000);
    let r = repeated(&rows, 3, 33).filter(|r| r.len() == 33)?;
    let x = bytes(&r[..32]).iter().fold(0, |a, &v| a ^ v);
    if !r[32] || (x >> 4) ^ (x & 0xF) != 0xA {
        return None;
    }
    let button = word(&r[20..25]);
    let cmd = match button {
        0x19 => "all off".into(),
        0x17 => "light".into(),
        0x1B => "forward".into(),
        0x0E => "reverse".into(),
        0x0A => "fan".into(),
        0x09 => "fan off".into(),
        0x0F => "speed 1".into(),
        0x0D => "speed 2".into(),
        0x03 => "speed 3".into(),
        0x15 => "speed 4".into(),
        0x10 => "speed 5".into(),
        0x13 => "speed 6".into(),
        0x1D => "timer 1 h".into(),
        0x16 => "timer 2 h".into(),
        0x06 => "timer 3 h".into(),
        b => format!("{b:02X}"),
    };
    Some(Decoded::new("unifan_24v", format!("{:05X}", word(&r[..20]))).cmd(cmd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{route, synth::pwm as pwm_frame, tests::END};
    use crate::tpms::synth::{bits, dmc as dmc_line, pulses};
    use crate::weather::tests::row;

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

    fn lsb_bits(b: &[u8]) -> Vec<bool> {
        b.iter()
            .flat_map(|&x| (0..8).map(move |i| x >> i & 1 == 1))
            .collect()
    }

    fn vaillant_frame(b: &[u8]) -> Vec<u32> {
        let (mut l, mut ones) = (Vec::new(), 0);
        for (i, &x) in lsb_bits(b).iter().enumerate() {
            l.push(x);
            ones = if x { ones + 1 } else { 0 };
            if i >= 24 && ones == 5 {
                l.push(false);
                ones = 0;
            }
        }
        let mut p: Vec<u32> = l
            .iter()
            .flat_map(|&x| if x { vec![836, 836] } else { vec![1648] })
            .collect();
        if p.len().is_multiple_of(2) {
            p.push(1648);
        }
        p.push(END);
        p
    }

    #[test]
    fn vaillant_example() {
        let mut b = [
            0x00, 0x00, 0x7E, 0x6D, 0xF6, 0x00, 0x20, 0x00, 0x00, 0x80, 0xB4, 0x00, 0xFD, 0x49,
            0xFF, 0x00,
        ];
        let d = is(&vaillant_frame(&b), "vaillant_vrt340f");
        assert_eq!(d.id, "6DF6");
        assert_eq!(
            (
                val(&d, "mode"),
                val(&d, "setpoint_c"),
                val(&d, "water_preheat"),
                val(&d, "battery_low")
            ),
            (json!("2-point"), json!(52), json!(true), json!(false))
        );
        b[10] = 0xB5;
        not(&vaillant_frame(&b), "vaillant_vrt340f");
    }

    #[test]
    fn danfoss_example() {
        let hex = "2aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa365ca9a6936c4da6a96a6b294f1972b2";
        let d = is(&pulses(&row(hex, 256), 100), "danfoss_cfr");
        assert_eq!(d.id, "111E");
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "setpoint_c"),
                val(&d, "mode")
            ),
            (json!(22.4), json!(20.48), json!("timer"))
        );
        not(
            &pulses(&row(&hex.replace("4f1972", "4f1974"), 256), 100),
            "danfoss_cfr",
        );
    }

    fn x3d_frame(mut f: Vec<u8>, bad: bool) -> Vec<u32> {
        f.insert(0, f.len() as u8 + 3);
        f.extend(crc16(&f, 0x1021, 0).to_be_bytes());
        f[5] ^= bad as u8;
        sx1211_whiten(&mut f);
        let mut b = vec![0xAA, 0xAA, 0xAA, 0xAA, 0x81, 0x69, 0x96, 0x7E];
        b.extend(f);
        pulses(&bits(&b), 25)
    }

    #[test]
    fn deltadore_x3d_frames() {
        // Thermostat: standard message with the indoor temperature 20.50 °C.
        let t = vec![
            0xFF, 0x05, 0x01, 0x0E, 0x56, 0x34, 0x12, 0x01, 0x00, 0x00, 0x08, 0x00, 0x02, 0x08,
            0x34, 0x12, 0x00, 0x00,
        ];
        let d = is(&x3d_frame(t.clone(), false), "deltadore_x3d");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), val(&d, "temperature_c")),
            ("123456", Some("standard"), json!(20.5))
        );
        // Window sensor, no payload: opened.
        let w = vec![
            0xFF, 0x06, 0x00, 0x2B, 0x56, 0x34, 0x12, 0x01, 0x00, 0x41, 0x00, 0x34, 0x12, 0x00,
            0x00,
        ];
        let d = is(&x3d_frame(w, false), "deltadore_x3d");
        assert_eq!(
            (d.cmd.as_deref(), val(&d, "window")),
            (Some("window sensor"), json!("open"))
        );
        not(&x3d_frame(t, true), "deltadore_x3d");
    }

    /// The 24 raw data bits whose Gray decode, inverted, is `v`.
    fn eberle_data(v: u32) -> Vec<bool> {
        let g = bits_of(v as u64, 24);
        (0..24)
            .map(|i| if i == 0 { !g[0] } else { g[i] ^ g[i - 1] })
            .collect()
    }

    fn eberle_frame(v: u32) -> Vec<u32> {
        let mut d = vec![false];
        d.extend(eberle_data(v));
        let mut l = Vec::new();
        for _ in 0..3 {
            l.extend(bits_of(0x3F80C, 30));
            l.extend(dmc_line(&d, false));
            l.extend([false; 8]);
        }
        pulses(&l, 400)
    }

    #[test]
    fn eberle_on_command() {
        // ID 2A5 (odd), On (E), rolling nibble 7, then the check nibble that makes the sum B.
        let v = |c: u32| 0x2A5 << 12 | 0xE << 8 | 0x7 << 4 | c;
        let ok = |c: u32| {
            lsb_bytes(&eberle_data(v(c)))
                .iter()
                .map(|&x| nibble_sum(&[x]))
                .sum::<u32>()
                & 0xF
                == 0xB
        };
        let c = (0..16).find(|&c| ok(c)).unwrap();
        let d = is(&eberle_frame(v(c)), "eberle_instat868");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), d.values.len()),
            ("2A5", Some("on"), 0)
        );
        not(&eberle_frame(v(c ^ 1)), "eberle_instat868");
    }

    fn cm921_frame(msg: &[u8]) -> Vec<u32> {
        let chips: Vec<bool> = bits(msg).iter().flat_map(|&b| [!b, b]).collect();
        let mut u = vec![0x55, 0x55, 0x55, 0xFF, 0x00, 0x33, 0x55, 0x53];
        u.extend(bytes(&chips));
        u.extend([0x35, 0x55, 0x55]);
        let l: Vec<bool> = u
            .iter()
            .flat_map(|&x| {
                std::iter::once(false)
                    .chain((0..8).map(move |i| x >> i & 1 == 1))
                    .chain([true])
            })
            .collect();
        pulses(&l, 26)
    }

    #[test]
    fn honeywell_cm921_messages() {
        // Heat demand: zone 0 at 0xC6 / 200.
        let d = is(
            &cm921_frame(
                &row("1828ad9a884dd331500200c688", 104)
                    .chunks(8)
                    .map(word)
                    .map(|x| x as u8)
                    .collect::<Vec<_>>(),
            ),
            "honeywell_cm921",
        );
        assert_eq!(
            (
                d.id.as_str(),
                d.cmd.as_deref(),
                d.channel.as_deref(),
                val(&d, "valve_pct")
            ),
            ("28AD9A", Some("heat demand"), Some("0"), json!(99.0))
        );
        // Setpoint while binding (7EFF): no value.
        let d = is(
            &cm921_frame(&[
                0x14, 0x32, 0x55, 0xC1, 0x23, 0x09, 0x03, 0x01, 0x7E, 0xFF, 0xF7,
            ]),
            "honeywell_cm921",
        );
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), val(&d, "setpoint_c")),
            ("3255C1", Some("setpoint"), Value::Null)
        );
        let mut m = vec![0x14, 0x32, 0x55, 0xC1, 0x23, 0x09, 0x03, 0x01, 0x08, 0x34];
        m.push(0u8.wrapping_sub(sum(&m)));
        assert_eq!(
            val(&is(&cm921_frame(&m), "honeywell_cm921"), "setpoint_c"),
            json!(21.0)
        );
        m[10] ^= 1;
        not(&cm921_frame(&m), "honeywell_cm921");
    }

    fn watts_vision_frame(records: &[u8], bad: bool) -> Vec<u32> {
        let mut b = vec![0x22, 0xD0, 0x37, 0x46, 0x54, 0xC6, 0x01, 0x02, 0x03, 0x04];
        b.extend(records);
        b.extend(crc16_lsb(&b[1..], 0xA001, 0xFFFF).to_le_bytes());
        b.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        b[12] ^= bad as u8;
        let mut f = vec![0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91];
        f.extend(b);
        pulses(&bits(&f), 26)
    }

    #[test]
    fn watts_vision_status() {
        // 72.0 °F measured, 64.4 °F in the ECO bank, setpoint range 5–30 °C, no diagnostics, no floor
        // limits, slot 4, flags 0.
        let r = [
            0x4B, 0x02, 0xD0, 0x8A, 0x02, 0x84, 0x03, 0x8E, 0x05, 0x1E, 0x03, 0x4C, 0x00, 0x00,
            0xCC, 0x00, 0x00, 0x00, 0x00, 0x03, 0x04, 0x3B, 0x00,
        ];
        let d = is(&watts_vision_frame(&r, false), "watts_vision");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "setpoint_c"),
                val(&d, "mode")
            ),
            ("D0374654", json!(22.2), json!(18.0), json!("eco"))
        );
        not(&watts_vision_frame(&r, true), "watts_vision");
    }

    fn watts_lcd_frame(mut b: Vec<u8>) -> Vec<u32> {
        b.push(crc8(&b[..12], 0xE6) ^ 0xBE ^ b[12]);
        b.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        let mut f = vec![0x2A, 0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91];
        f.extend(b);
        pulses(
            &bits(&f).iter().flat_map(|&x| [x, !x]).collect::<Vec<_>>(),
            460,
        )
    }

    #[test]
    fn watts_wfht_lcd_frame() {
        let b = vec![
            0x0D, 0xFF, 0xFF, 0xFE, 0x02, 0xA1, 0xB2, 0xC3, 0x00, 0xD7, 0x00, 0xDC, 0x64,
        ];
        let d = is(&watts_lcd_frame(b.clone()), "watts_wfht_lcd");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("A1B2C3", None));
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "setpoint_c"),
                val(&d, "mode"),
                val(&d, "valve_pct")
            ),
            (json!(21.5), json!(22.0), json!("heat"), json!(100))
        );
        let mut bad = b;
        bad[4] = 0x06;
        not(&watts_lcd_frame(bad), "watts_wfht_lcd");
    }

    fn watts_old_frame(hex: &str) -> Vec<u32> {
        let mut p = vec![6000];
        for b in row(hex, 54) {
            p.extend(if b { [600, 260] } else { [260, 600] });
        }
        p.push(END);
        p
    }

    #[test]
    fn watts_wfht_example() {
        let d = is(&watts_old_frame("5ab24971f79994"), "watts_wfht");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("6DB2", Some("pairing")));
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "setpoint_c")),
            (json!(26.3), json!(30.4))
        );
        is(&watts_old_frame("5ab249f68f998c"), "watts_wfht");
        not(&watts_old_frame("5ab24971f79894"), "watts_wfht");
    }

    fn celsia_frame(d: &[u8], bad: bool) -> Vec<u32> {
        let mut d = d.to_vec();
        d.push(crc8i(&d, 0x31, 0xD7) ^ bad as u8);
        let mut b = vec![0xCC; 5];
        b.extend([0x55; 4]);
        for x in d {
            b.extend(
                (0..4)
                    .rev()
                    .map(|i| [0x55, 0x5A, 0xA5, 0xAA][(x >> (2 * i) & 3) as usize]),
            );
        }
        b.push(0xF0);
        pulses(&bits(&b), 1220)
    }

    #[test]
    fn celsia_command_and_pairing() {
        let d = is(
            &celsia_frame(&[0x12, 0x34, 0xF0, 0x01], false),
            "celsia_czc1",
        );
        assert_eq!((d.id.as_str(), val(&d, "heat_level")), ("1234", json!(128)));
        assert_eq!(
            is(&celsia_frame(&[0x12, 0x34, 0x00], false), "celsia_czc1")
                .cmd
                .as_deref(),
            Some("pairing")
        );
        not(
            &celsia_frame(&[0x12, 0x34, 0xF0, 0x01], true),
            "celsia_czc1",
        );
    }

    fn martec_frame(ch: u8, dim: u64, speed: u64, repeats: usize, bad: bool) -> Vec<u32> {
        let mut r = bits_of(0x8, 4);
        r.extend((0..4).map(|i| ch >> i & 1 == 0));
        r.extend(bits_of(dim, 7));
        r.extend(bits_of(speed, 2));
        r.push(false);
        let c = nibble_sum(&bytes(&r[1..17])) & 0xF;
        r.extend(bits_of((c ^ bad as u32) as u64, 4));
        let inv: Vec<bool> = r.iter().map(|&x| !x).collect();
        let mut p = pwm_frame(&inv, 292, 648, 5000).repeat(repeats);
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn martec_fan_remote() {
        let d = is(&martec_frame(5, 1, 2, 3, false), "martec_mplcd");
        assert_eq!(
            (d.id.as_str(), val(&d, "light"), val(&d, "fan_speed")),
            ("5", json!(41), json!("medium"))
        );
        not(&martec_frame(5, 1, 2, 1, false), "martec_mplcd");
        not(&martec_frame(5, 1, 2, 3, true), "martec_mplcd");
    }

    fn regency_frame(b: [u8; 3], repeats: usize) -> Vec<u32> {
        let mut r = vec![false];
        r.extend(lsb_bits(&b[..2]));
        r.extend((0..4).map(|i| b[2] >> i & 1 == 1));
        let mut one: Vec<u32> = r
            .iter()
            .enumerate()
            .flat_map(|(k, &x)| {
                [
                    if k == 0 {
                        576
                    } else if x {
                        970
                    } else {
                        450
                    },
                    600,
                ]
            })
            .collect();
        *one.last_mut().unwrap() = 9000;
        let mut p = one.repeat(repeats);
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn regency_fan_speed() {
        // Command 2 (fan speed 3), channel 9 (sent inverted as 6).
        let b = [0x26, 0x03, ((2 + 6 + 3) & 0xF) as u8];
        let d = is(&regency_frame(b, 5), "regency_fan");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), val(&d, "fan_speed")),
            ("9", Some("fan speed"), json!(3))
        );
        not(&regency_frame(b, 3), "regency_fan");
        not(&regency_frame([0x26, 0x03, 0x0C], 5), "regency_fan");
    }

    fn proflame_frame(b: [u8; 7], bad: bool) -> Vec<u32> {
        let mut l = Vec::new();
        for _ in 0..5 {
            for (f, &x) in b.iter().enumerate() {
                let pad = f == 0;
                let par = (x.count_ones() % 2 == 1) ^ pad ^ (bad && f == 4);
                let mut w = vec![true];
                w.extend(bits_of(x as u64, 8));
                w.extend([pad, par, true]);
                l.extend([true, true]);
                l.extend(w.iter().flat_map(|&x| [x, !x]));
            }
            l.extend([false; 12]);
        }
        pulses(&l, 417)
    }

    #[test]
    fn proflame2_remote() {
        let b = [0x12, 0x34, 0x56, 0xB1, 0x25, 0xAA, 0x55];
        let d = is(&proflame_frame(b, false), "proflame2");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("123456", Some("on")));
        assert_eq!(
            (
                val(&d, "flame"),
                val(&d, "fan_speed"),
                val(&d, "light"),
                val(&d, "pilot")
            ),
            (json!(5), json!(2), json!(3), json!(true))
        );
        not(&proflame_frame(b, true), "proflame2");
    }

    fn unifan_frame(addr: u64, button: u64, counter: u64, repeats: usize, bad: bool) -> Vec<u32> {
        let mut r = bits_of(addr << 12 | button << 7 | counter << 4, 32);
        let x = bytes(&r).iter().fold(0, |a, &v| a ^ v);
        let c = (x >> 4) ^ (x & 0xF) ^ 0xA ^ bad as u8;
        r.truncate(28);
        r.extend(bits_of(c as u64, 4));
        r.push(true);
        let inv: Vec<bool> = r.iter().map(|&x| !x).collect();
        let mut p = vec![3616, 800];
        p.extend(pwm_frame(&inv, 256, 756, 8200).repeat(repeats));
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn unifan_remote() {
        let d = is(&unifan_frame(0xABCDE, 0x1B, 5, 7, false), "unifan_24v");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), d.values.len()),
            ("ABCDE", Some("forward"), 0)
        );
        not(&unifan_frame(0xABCDE, 0x1B, 5, 2, false), "unifan_24v");
        not(&unifan_frame(0xABCDE, 0x1B, 5, 7, true), "unifan_24v");
    }
}
