//! Blinds, shutters, awnings, gates and garage doors: Somfy RTS (433.42 MHz), BOFU / Markisol
//! curtain motors and Cardin S466 (27.195 MHz) remotes, Linear Megacode (318 MHz), RojaFlex
//! (433.92 MHz FSK), Somfy io-homecontrol and Elero (868 MHz FSK).
//!
//! Rolling and keyed parts stay unread: Somfy RTS shows the address and the button, never the
//! rolling counter or the key byte; io-homecontrol and Elero leave out their counters and the
//! io-homecontrol MAC.

use crate::decoders::{Decoded, Proto, Timing::*, bytes, p, synth::bits_of};
use crate::tpms::line;
use crate::weather::ANY;
use sdr_dsp::crc::{crc16, crc16_lsb};
use serde_json::json;

pub static PROTOCOLS: &[Proto] = &[
    p(
        "rts",
        &[(60, 200), (290, 290), (511, 511)],
        None,
        Any,
        Some(rts),
    ),
    p(
        "bofu_motor",
        &[(82, 86)],
        None,
        Pwm(368, 704),
        Some(bofu_motor),
    ),
    p(
        "cardin_s466",
        &[(100, 1024)],
        Some((5000, 7500)),
        Pwm(730, 1400),
        Some(cardin_s466),
    ),
    p("megacode", &[(48, 48)], None, Any, Some(megacode)),
    p("rojaflex", ANY, None, Any, Some(rojaflex)),
    p("somfy_iohc", ANY, None, Any, Some(somfy_iohc)),
    p("elero", ANY, None, Any, Some(elero)),
];

/// The line position just after the first match of the `n`-bit pattern `pat`.
fn after(l: &[bool], pat: u64, n: usize) -> Option<usize> {
    let want = bits_of(pat, n);
    l.windows(n)
        .position(|w| w == want.as_slice())
        .map(|i| i + n)
}

/// Whole bytes of the line from `at`.
fn bytes_from(l: &[bool], at: usize) -> Vec<u8> {
    let n = l.len().saturating_sub(at) / 8 * 8;
    bytes(&l[at..at + n])
}

/// Somfy RTS, 433.42 MHz: 604 µs half-bits; hardware sync (4 T mark, 4 T gap, repeated), a
/// software sync mark of ≈ 8 T and a T gap, then 56 Manchester bits (gap→mark = 1). Each byte is
/// XORed with the byte sent before it. Plain bytes: key, command (high nibble) and check (low),
/// rolling counter 2, address 3 (little endian). The nibbles of all 7 XOR to 0. Somfy Telis remotes
/// send this frame; Keytis remotes add 24 bits after it, which are not read.
fn rts(p: &[u32]) -> Option<Decoded> {
    const CMD: [&str; 11] = [
        "0",
        "MY",
        "UP",
        "MY+UP",
        "DOWN",
        "MY+DOWN",
        "UP+DOWN",
        "MY+UP+DOWN",
        "PROG",
        "SUN+FLAG",
        "FLAG",
    ];
    let i = (2..p.len())
        .step_by(2)
        .find(|&i| (4000..=5600).contains(&p[i]) && (1800..=3000).contains(&p[i - 1]))?;
    let l = line(&p[i..], 604.0, false)?;
    let n = l[1..].iter().position(|&b| !b)?;
    if !(7..=9).contains(&n) {
        return None;
    }
    let bits = l
        .get(n + 2..n + 2 + 112)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| (c[0] != c[1]).then_some(c[1]))
        .collect::<Option<Vec<bool>>>()?;
    let mut b = bytes(&bits);
    for k in (1..7).rev() {
        b[k] ^= b[k - 1];
    }
    let x = b.iter().fold(0, |a, &v| a ^ v);
    if (x >> 4) ^ (x & 0xF) != 0 {
        return None;
    }
    let cmd = match b[1] >> 4 {
        // A few remotes send command 0xF with the button in the key byte's low nibble.
        0xF => match b[0] & 0xF {
            5 => "STOP".into(),
            6 => "UP".into(),
            8 => "DOWN".into(),
            12 => "PROG".into(),
            x => format!("F{x:X}"),
        },
        c => CMD
            .get(c as usize)
            .map_or_else(|| c.to_string(), |s| s.to_string()),
    };
    Some(Decoded::new("rts", format!("{:02X}{:02X}{:02X}", b[6], b[5], b[4])).cmd(cmd))
}

/// BOFU / Markisol / E-Motion / Rollerhouse curtain motors, 433.92 MHz: header (≈ 4.9 ms mark,
/// 2.5 ms gap), a ≈ 1.65 ms mark and ≈ 315 µs gap, then 40 PWM bits (≈ 670 µs mark = 1, ≈ 350 µs =
/// 0), each byte LSB first. The 5 bytes sum to 1. Address 16, then channel (byte 2 low nibble),
/// zone and command bits spread over bytes 2 and 3.
fn bofu_motor(p: &[u32]) -> Option<Decoded> {
    let i = p.len().checked_sub(82)?;
    if !(1300..=2000).contains(&p[i]) || !(150..=500).contains(&p[i + 1]) {
        return None;
    }
    let mut bits = Vec::with_capacity(40);
    for (k, &[m, g]) in p[i + 2..].as_chunks::<2>().0.iter().enumerate() {
        let last = k == 39;
        bits.push(match m {
            200..=500 if last || (450..=900).contains(&g) => false,
            520..=900 if last || (150..=500).contains(&g) => true,
            _ => return None,
        });
    }
    let b: Vec<u8> = bits
        .chunks(8)
        .map(|c| c.iter().rev().fold(0u8, |a, &x| a << 1 | x as u8))
        .collect();
    if b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) != 1 {
        return None;
    }
    let control = (b[2] >> 4) & !2 | (b[3] & 0x10) >> 3;
    let zone = ((b[2] & 0x20) >> 5) + ((b[3] & 0x80) >> 6) + 1;
    let cmd = match control {
        0 | 13 => "LIMIT".into(),
        1 => "DOWN".into(),
        3 => "H-DOWN".into(),
        4 => "CONFIRM".into(),
        5 => "STOP".into(),
        12 => "UP".into(),
        14 => "H-UP".into(),
        x => x.to_string(),
    };
    Some(
        Decoded::new("bofu_motor", format!("{:02X}{:02X}", b[0], b[1]))
            .channel(b[2] & 0xF)
            .cmd(cmd)
            .value("zone", json!(zone)),
    )
}

/// Cardin S466-TX2, 27.195 MHz: a ≈ 6.15 ms sync mark, then 24 PWM bits (≈ 730 µs mark = 1,
/// ≈ 1400 µs = 0), repeated while the button is held. Nine tri-state DIP switches, each a bit pair
/// (off, on = 'o', both = '+'; the second alone is invalid), and the right button's two switches
/// in the low nibble of byte 2 (3, 6, 9 or 12). No check: two identical frames are needed.
fn cardin_s466(p: &[u32]) -> Option<Decoded> {
    let mut frames = Vec::new();
    let (mut v, mut n, mut synced) = (0u32, 0, false);
    for &[m, _] in p.as_chunks::<2>().0 {
        match m {
            5000..=7500 => {
                if synced && n == 24 {
                    frames.push(v);
                }
                (v, n, synced) = (0, 0, true);
            }
            500..=1000 if synced => (v, n) = (v << 1 | 1, n + 1),
            1100..=1800 if synced => (v, n) = (v << 1, n + 1),
            _ => synced = false,
        }
    }
    if synced && n == 24 {
        frames.push(v);
    }
    let v = *frames
        .iter()
        .find(|&&v| frames.iter().filter(|&&x| x == v).count() >= 2)?;
    let [_, b0, b1, b2] = v.to_be_bytes();
    let pairs: Vec<(bool, bool)> = [3, 4, 5, 6, 7]
        .iter()
        .map(|&k| (b0 >> k & 1 == 1, b1 >> k & 1 == 1))
        .chain([(b2 & 0x80 != 0, b2 & 0x40 != 0)])
        .chain(
            [0, 1, 2]
                .iter()
                .map(|&k| (b0 >> k & 1 == 1, b1 >> k & 1 == 1)),
        )
        .collect();
    if ![3, 6, 9, 12].contains(&(b2 & 0x3F)) || pairs.iter().any(|&(a, b)| !a && b) {
        return None;
    }
    let dip: String = pairs
        .iter()
        .map(|&(a, b)| match (a, b) {
            (false, _) => '-',
            (true, false) => 'o',
            (true, true) => '+',
        })
        .collect();
    let button = ["11R", "10R", "01R", "00L"][(b2 & 0xF) as usize / 3 - 1];
    Some(Decoded::new("cardin_s466", dip).cmd(button))
}

/// Linear Megacode, 318 MHz: 24 slots of 6 ms, MSB first, each with one ≈ 1 ms pulse, early in the
/// slot for 0, late for 1 (the first bit is always 1). Pulse spacings are 3, 6 or 9 ms, and the
/// slot grid must hold for all 24 pulses. Facility = bits 22–19, ID = bits 18–3, button = bits 2–0.
fn megacode(p: &[u32]) -> Option<Decoded> {
    let (mut at, mut v) = (0u32, 0u32);
    for k in 0..24 {
        if !(700..=1300).contains(&p[2 * k]) {
            return None;
        }
        if k > 0 {
            let d = p[2 * k - 2] + p[2 * k - 1];
            let ms = (d + 500) / 1000;
            if ![3, 6, 9].contains(&ms) || d.abs_diff(ms * 1000) > 400 {
                return None;
            }
            at += ms;
        }
        // The first pulse sits 4 ms into its slot.
        if (at + 4) / 6 != k as u32 {
            return None;
        }
        v = v << 1 | ((at + 4) % 6 > 2) as u32;
    }
    if v >> 23 != 1 {
        return None;
    }
    Some(
        Decoded::new("megacode", ((v >> 3) & 0xFFFF).to_string())
            .channel(v & 7)
            .value("facility", json!((v >> 19) & 0xF)),
    )
}

/// RojaFlex shutters and remotes, 433.92 MHz FSK, 100 µs NRZ: preamble AA…, sync D391D391, then
/// length (8), ID 28 bits, channel 4, command, value, token, sum of the 7 bytes after the length,
/// and from remotes (not from the bridge) a CRC-16 (0x8005, init 0xFFFF) over those 9 bytes.
fn rojaflex(p: &[u32]) -> Option<Decoded> {
    [false, true].into_iter().find_map(|inv| {
        let l = line(p, 100.0, inv)?;
        let at = after(&l, 0xAAAA_D391_D391, 48)?;
        let b = bytes_from(&l, at);
        let sum = b.get(1..8)?.iter().fold(0u8, |a, &x| a.wrapping_add(x));
        if b[0] != 0x08 || sum != b[8] {
            return None;
        }
        let crc =
            b.len() >= 11 && crc16(&b[..9], 0x8005, 0xFFFF) == u16::from_be_bytes([b[9], b[10]]);
        let id =
            (b[1] as u32) << 20 | (b[2] as u32) << 12 | (b[3] as u32) << 4 | (b[4] >> 4) as u32;
        let cmd = match b[5] {
            0x0A => "STOP".into(),
            0x1A => "UP".into(),
            0x8A => "DOWN".into(),
            0x9A => "SAVE/UNSAVE".into(),
            0xDA => "GO SAVED".into(),
            0xEA => "REQUEST STATUS".into(),
            x @ (0x85 | 0x95 | 0xA5 | 0xB5 | 0xC5 | 0xD5) => {
                format!("POSITION {}%", (x - 0x85) / 0x10 * 20)
            }
            x => format!("{x:02X}"),
        };
        let device = match (b[5] & 0xF, crc) {
            (5, _) => "shutter",
            (0xA, true) => "remote",
            (0xA, false) => "bridge",
            _ => "other",
        };
        Some(
            Decoded::new("rojaflex", format!("{id:07X}"))
                .channel(b[4] & 0xF)
                .cmd(cmd)
                .value("device", json!(device)),
        )
    })
}

/// Somfy io-homecontrol (Velux and others), 868 MHz FSK, 26 µs bits, every byte UART 8N1 (LSB
/// first): preamble 55…, sync FF33, control 1 (end, start, one-way mode, length 5), control 2,
/// destination 24, source 24, command, data, in one-way mode a 16-bit counter and a 48-bit MAC,
/// then a reflected CRC-16 (0x1021, init 0) over all of it. Counter and MAC are not shown.
fn somfy_iohc(p: &[u32]) -> Option<Decoded> {
    [false, true].into_iter().find_map(|inv| {
        let l = line(p, 26.0, inv)?;
        let mut k = after(&l, 0x57_FD99, 24)?;
        let mut b = Vec::new();
        while b.len() < 34 && k + 10 <= l.len() && !l[k] && l[k + 9] {
            b.push((0..8).fold(0u8, |a, j| a | (l[k + 1 + j] as u8) << j));
            k += 10;
        }
        let n = (*b.first()? & 0x1F) as usize;
        if n < 8 || b.len() < n + 3 || crc16_lsb(&b[..n + 3], 0x8408, 0) != 0 {
            return None;
        }
        let mut data = n - 8;
        if b[0] & 0x20 != 0 && data >= 8 {
            data -= 8;
        }
        let hex = |s: &[u8]| s.iter().map(|x| format!("{x:02X}")).collect::<String>();
        Some(
            Decoded::new("somfy_iohc", hex(&b[5..8]))
                .cmd(format!("{:02X}", b[8]))
                .value("destination", json!(hex(&b[2..5])))
                .value("data", json!(hex(&b[9..9 + data]))),
        )
    })
}

/// The CC1101-style PN9 whitening sequence (x⁹ + x⁵ + 1, all ones at the start), XORed in place.
fn pn9(buf: &mut [u8]) {
    let mut s: u16 = 0x1FF;
    for b in buf {
        *b ^= s as u8;
        for _ in 0..8 {
            s = s >> 1 | ((s ^ s >> 5) & 1) << 8;
        }
    }
}

/// Elero's fixed command obfuscation (no key): nibble table, nibble-wise subtraction of a falling
/// constant from bytes 0–1, XOR of every byte pair with bytes 0–1, the same with another constant
/// on bytes 2–7. Byte 2 of the result is the command.
fn elero_command(mut m: [u8; 8]) -> u8 {
    const T: [u8; 16] = [10, 3, 1, 12, 13, 7, 15, 6, 0, 8, 11, 14, 9, 2, 5, 4];
    let sub = |x: u8, k: u8| (x & 0xF0).wrapping_sub(k & 0xF0) | (x.wrapping_sub(k) & 0xF);
    for x in &mut m {
        *x = T[(*x >> 4) as usize] << 4 | T[(*x & 0xF) as usize];
    }
    for (x, k) in m[..2].iter_mut().zip([0xFE, 0xDC]) {
        *x = sub(*x, k);
    }
    let (x0, x1) = (m[0], m[1]);
    for c in m.as_chunks_mut::<2>().0 {
        c[0] ^= x0;
        c[1] ^= x1;
    }
    let mut k = 0xBAu8;
    for x in &mut m[2..] {
        *x = sub(*x, k);
        k = k.wrapping_sub(0x22);
    }
    m[2]
}

/// Elero blind and awning remotes, 868.3 MHz FSK, 13 µs bits: preamble 55…, a 31-bit sync
/// (A723A723 without its last bit), then PN9-whitened: length, counter, 5 constant bytes, channel,
/// the remote's 24-bit address 3 times, destination count and list, 2 bytes, the 8-byte command
/// block, CRC-16 (0x8005, init 0xFFFF) over everything before it. The counter is not shown.
fn elero(p: &[u32]) -> Option<Decoded> {
    [false, true].into_iter().find_map(|inv| {
        let l = line(p, 13.0, inv)?;
        let mut f = bytes_from(&l, after(&l, 0xA723_A723 >> 1, 31)?);
        f.truncate(40);
        pn9(&mut f);
        let total = *f.first()? as usize + 3;
        if f.len() < total || total < 19 {
            return None;
        }
        let nd = f[16] as usize;
        if crc16(&f[..total - 2], 0x8005, 0xFFFF)
            != u16::from_be_bytes([f[total - 2], f[total - 1]])
            || 17 + nd + 2 + 8 + 2 > total
        {
            return None;
        }
        let cmd = match elero_command(f[19 + nd..27 + nd].try_into().ok()?) {
            0x20 => "UP".into(),
            0x10 => "STOP".into(),
            0x40 => "DOWN".into(),
            x => format!("{x:02X}"),
        };
        let dst: String = f[17..17 + nd].iter().map(|x| format!("{x:02X}")).collect();
        Some(
            Decoded::new("elero", format!("{:02X}{:02X}{:02X}", f[7], f[8], f[9]))
                .channel(dst)
                .cmd(cmd),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{route, tests::END};
    use crate::tpms::synth::{bits, pulses};

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn fields(d: &Decoded) -> (&str, &str, Option<&str>, Option<&str>) {
        (d.protocol, &d.id, d.channel.as_deref(), d.cmd.as_deref())
    }

    /// An RTS frame (repeat preamble) from its plain bytes, check nibble filled in.
    fn rts_frame(mut b: [u8; 7], bad_check: bool) -> Vec<u32> {
        b[1] &= 0xF0;
        let x = b.iter().fold(0, |a, &v| a ^ v);
        b[1] |= ((x >> 4) ^ (x & 0xF)) ^ bad_check as u8;
        for k in 1..7 {
            b[k] ^= b[k - 1];
        }
        let mut l = Vec::new();
        for _ in 0..7 {
            l.extend([true, true, true, true, false, false, false, false]);
        }
        l.extend([true; 8]);
        l.push(false);
        for x in bits(&b) {
            l.extend([!x, x]);
        }
        l.push(false);
        let mut p = pulses(&l, 604);
        *p.last_mut().unwrap() = END;
        p
    }

    /// `rts_frame` with more bytes after the 7 (Somfy Keytis sends 10).
    fn rts_frame_ext(b: [u8; 7], more: &[u8]) -> Vec<u32> {
        let mut x = b;
        x[1] &= 0xF0;
        let c = x.iter().fold(0, |a, &v| a ^ v);
        x[1] |= (c >> 4) ^ (c & 0xF);
        for k in 1..7 {
            x[k] ^= x[k - 1];
        }
        let mut l = [true, true, true, true, false, false, false, false].repeat(7);
        l.extend([true; 8]);
        l.push(false);
        for v in bits(&[&x[..], more].concat()) {
            l.extend([!v, v]);
        }
        l.push(false);
        let mut p = pulses(&l, 604);
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn keytis_80_bit_frames_read_as_rts() {
        // Somfy Keytis sends 24 more bits after the 56-bit RTS frame (> 140 pulses); the RTS part decodes.
        let p = rts_frame_ext([0xA7, 0x40, 0x00, 0x2A, 0x2A, 0x60, 0x1A], &[0x5A, 0xC3, 0x0F]);
        assert!(p.len() > 140);
        assert_eq!(fields(&dec(&p).unwrap()), ("rts", "1A602A", None, Some("DOWN")));
    }

    #[test]
    fn rts_address_and_button_only() {
        // A real remote: address 2A8265, key 0x95 with command 0xF → Stop.
        let d = dec(&rts_frame(
            [0x95, 0xF0, 0x12, 0x34, 0x65, 0x82, 0x2A],
            false,
        ))
        .unwrap();
        assert_eq!(fields(&d), ("rts", "2A8265", None, Some("STOP")));
        assert!(d.values.is_empty());
        let d = dec(&rts_frame(
            [0xA7, 0x40, 0x00, 0x2A, 0x2A, 0x60, 0x1A],
            false,
        ))
        .unwrap();
        assert_eq!(fields(&d), ("rts", "1A602A", None, Some("DOWN")));
        // A wrong check nibble.
        assert!(dec(&rts_frame([0xA7, 0x40, 0x00, 0x2A, 0x2A, 0x60, 0x1A], true)).is_none());
    }

    /// A BOFU frame from its 5 bytes (sum fixed so they add up to 1), with the header.
    fn bofu_frame(mut b: [u8; 5]) -> Vec<u32> {
        b[4] = 1u8.wrapping_sub(b[..4].iter().fold(0u8, |a, &x| a.wrapping_add(x)));
        let mut p = vec![4886, 2470, 1647, 315];
        for x in b {
            for k in 0..8 {
                p.extend(if x >> k & 1 == 1 {
                    [670, 320]
                } else {
                    [348, 642]
                });
            }
        }
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn bofu_motor_sum() {
        let d = dec(&bofu_frame([0x12, 0x34, 0x11, 0x81, 0])).unwrap();
        assert_eq!(fields(&d), ("bofu_motor", "1234", Some("1"), Some("DOWN")));
        assert_eq!(d.values["zone"].as_u64(), Some(3));
        let d = dec(&bofu_frame([0xAB, 0xCD, 0xC5, 0x01, 0])).unwrap();
        assert_eq!(fields(&d), ("bofu_motor", "ABCD", Some("5"), Some("UP")));
        // Without the header, as a repeat split off at its gap.
        assert_eq!(
            dec(&bofu_frame([0xAB, 0xCD, 0xC5, 0x01, 0])[2..])
                .unwrap()
                .protocol,
            "bofu_motor"
        );
        let mut p = bofu_frame([0x12, 0x34, 0x11, 0x81, 0]);
        p.swap(4, 5);
        assert!(dec(&p).is_none());
    }

    fn cardin_frames(v: u32, n: usize) -> Vec<u32> {
        let mut p = Vec::new();
        for _ in 0..n {
            p.extend([6150, 1412]);
            p.extend(
                bits_of(v as u64, 24)
                    .iter()
                    .flat_map(|&b| [if b { 730 } else { 1412 }, 1000]),
            );
        }
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn cardin_dip_switches_twice() {
        // DIP 1 on, DIP 2 mid, DIP 6 on, the rest off; right button 10R.
        let v = 0b0001_1000 << 16 | 0b0000_1000 << 8 | 0b1100_0110;
        let d = dec(&cardin_frames(v, 3)).unwrap();
        assert_eq!(fields(&d), ("cardin_s466", "+o---+---", None, Some("10R")));
        // One frame is not enough; an invalid switch pair is rejected.
        assert!(dec(&cardin_frames(v, 1)).is_none());
        assert!(dec(&cardin_frames(v | 0x20 << 8, 3)).is_none_or(|d| d.protocol != "cardin_s466"));
        assert!(
            dec(&cardin_frames(v & !0x3F | 0x05, 3)).is_none_or(|d| d.protocol != "cardin_s466")
        );
    }

    fn megacode_frame(raw: u32) -> Vec<u32> {
        let at: Vec<u32> = (0..24)
            .map(|k| 6 * k + (if raw >> (23 - k) & 1 == 1 { 4 } else { 1 }) - 4)
            .collect();
        let mut p = Vec::new();
        for k in 0..24 {
            p.push(1000);
            p.push(at.get(k + 1).map_or(END, |&n| (n - at[k]) * 1000 - 1000));
        }
        p
    }

    #[test]
    fn megacode_slot_grid() {
        let d = dec(&megacode_frame(0x8DF78A)).unwrap();
        assert_eq!(fields(&d), ("megacode", "48881", Some("2"), None));
        assert_eq!(d.values["facility"].as_u64(), Some(1));
        // A pulse off the grid.
        let mut p = megacode_frame(0x8DF78A);
        p[9] += 1500;
        assert!(dec(&p).is_none());
    }

    fn fsk(line_bits: Vec<bool>, t: u32) -> Vec<u32> {
        let mut l = [false, true].repeat(16);
        l.extend(line_bits);
        pulses(&l, t)
    }

    fn rojaflex_frame(b: &[u8]) -> Vec<u32> {
        let mut f = vec![0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91];
        f.extend(b);
        let mut l = bits(&f);
        l.push(true);
        fsk(l, 100)
    }

    #[test]
    fn rojaflex_sum_and_crc() {
        let mut b = vec![0x08, 0x12, 0x34, 0x56, 0x73, 0x1A, 0x01, 0x1A, 0];
        b[8] = b[1..8].iter().fold(0u8, |a, &x| a.wrapping_add(x));
        let mut with = b.clone();
        with.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        let d = dec(&rojaflex_frame(&with)).unwrap();
        assert_eq!(fields(&d), ("rojaflex", "1234567", Some("3"), Some("UP")));
        assert_eq!(d.values["device"].as_str(), Some("remote"));
        // From the bridge: no CRC.
        assert_eq!(
            dec(&rojaflex_frame(&b)).unwrap().values["device"].as_str(),
            Some("bridge")
        );
        b[8] ^= 1;
        assert!(dec(&rojaflex_frame(&b)).is_none());
    }

    fn iohc_frame(hex: &str) -> Vec<u32> {
        let b: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let mut l = Vec::new();
        for x in b {
            l.push(false);
            l.extend((0..8).map(|j| x >> j & 1 == 1));
            l.push(true);
        }
        fsk(l, 26)
    }

    #[test]
    fn somfy_iohc_addresses_command_data() {
        let d = dec(&iohc_frame(
            "ff33f62000003fdacdea000161000000000bddfd8ef56f15adaa1e",
        ))
        .unwrap();
        assert_eq!(fields(&d), ("somfy_iohc", "DACDEA", None, Some("00")));
        assert_eq!(d.values["destination"].as_str(), Some("00003F"));
        assert_eq!(d.values["data"].as_str(), Some("016100000000"));
        let d = dec(&iohc_frame(
            "ff33f80000007fe1f573000161d40080c800000d6c2c3a3123e6ab7f1e",
        ))
        .unwrap();
        assert_eq!(d.id, "E1F573");
        assert_eq!(d.values["data"].as_str(), Some("0161D40080C80000"));
        assert_eq!(d.values.len(), 2);
        // A changed CRC byte.
        assert!(
            dec(&iohc_frame(
                "ff33f62000003fdacdea000161000000000bddfd8ef56f15adaa1f"
            ))
            .is_none()
        );
    }

    #[test]
    fn pn9_sequence() {
        let mut b = [0u8; 8];
        pn9(&mut b);
        assert_eq!(b, [0xFF, 0xE1, 0x1D, 0x9A, 0xED, 0x85, 0x33, 0x24]);
    }

    /// The command block for `cmd` (the inverse of `elero_command`, test only).
    fn elero_block(cmd: u8, x0: u8, x1: u8) -> [u8; 8] {
        const T: [u8; 16] = [10, 3, 1, 12, 13, 7, 15, 6, 0, 8, 11, 14, 9, 2, 5, 4];
        let inv = |n: u8| T.iter().position(|&t| t == n).unwrap() as u8;
        let add = |x: u8, k: u8| (x & 0xF0).wrapping_add(k & 0xF0) | (x.wrapping_add(k) & 0xF);
        let mut m = [0, 0, cmd, 0, 0, 0, 0, 0];
        let mut k = 0xBAu8;
        for x in &mut m[2..] {
            *x = add(*x, k);
            k = k.wrapping_sub(0x22);
        }
        for c in m.chunks_mut(2) {
            c[0] ^= x0;
            c[1] ^= x1;
        }
        m[0] = add(m[0], 0xFE);
        m[1] = add(m[1], 0xDC);
        m.map(|x| inv(x >> 4) << 4 | inv(x & 0xF))
    }

    fn elero_frame(src: u32, dst: &[u8], cmd: u8, flip: bool) -> Vec<u32> {
        let s = &src.to_be_bytes()[1..];
        let mut f = vec![0, 0x42, 0x45, 0x10, 0x05, 0x01, dst[0]];
        (0..3).for_each(|_| f.extend(s));
        f.push(dst.len() as u8);
        f.extend(dst);
        f.extend([0x00, 0x03]);
        f.extend(elero_block(cmd, 0x5C, 0xA3));
        f[0] = (f.len() - 1) as u8;
        f.extend(crc16(&f, 0x8005, 0xFFFF).to_be_bytes());
        if flip {
            f[3] ^= 4;
        }
        pn9(&mut f);
        let mut l = bits(&[0xA7, 0x23, 0xA7, 0x23]);
        l.pop();
        l.extend(bits(&f));
        l.push(true);
        fsk(l, 13)
    }

    #[test]
    fn elero_crc_and_command() {
        let d = dec(&elero_frame(0xA1B2C3, &[0x11], 0x20, false)).unwrap();
        assert_eq!(fields(&d), ("elero", "A1B2C3", Some("11"), Some("UP")));
        let d = dec(&elero_frame(0x010203, &[0x11, 0x22, 0x03], 0x40, false)).unwrap();
        assert_eq!(
            fields(&d),
            ("elero", "010203", Some("112203"), Some("DOWN"))
        );
        assert!(dec(&elero_frame(0xA1B2C3, &[0x11], 0x10, true)).is_none());
    }
}
