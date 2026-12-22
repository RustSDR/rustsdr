//! Remote controls, wall switches and sockets (433 MHz; X10 also 310 MHz). Every frame here
//! carries its own check (a lookup nibble, parity and a 4-bit check, complement bytes, a byte sum,
//! or a 16-of-256 symbol table), so one frame is enough to decode.

use crate::decoders::{Decoded, Proto, Timing::*, bytes, p, word};
use serde_json::json;

pub static PROTOCOLS: &[Proto] = &[
    p(
        "silvercrest",
        &[(62, 66)],
        None,
        Pwm(264, 744),
        Some(silvercrest),
    ),
    p(
        "x10",
        &[(66, 69), (84, 86)],
        None,
        Ppm(562, 1687),
        Some(x10),
    ),
    p(
        "lightwave",
        &[(144, 144)],
        None,
        Ppm(250, 1250),
        Some(lightwave),
    ),
    p(
        "ningbo",
        &[(132, 132)],
        Some((1980, 3630)),
        Pwm(330, 900),
        Some(ningbo),
    ),
    p("funkbus", &[(50, 100)], None, Any, Some(funkbus)),
];

/// SilverCrest (Lidl) remote: 33 PWM bits (short mark ≈ 264 µs = 1, long ≈ 744 µs = 0), bytes
/// 0–1 fixed 0x7C 0x26, button = low nibble of byte 2, low nibble of byte 3 = its table copy.
fn silvercrest(p: &[u32]) -> Option<Decoded> {
    const COPY: [u8; 16] = [2, 3, 0, 1, 4, 5, 7, 6, 0xC, 0xD, 0xF, 0xE, 8, 9, 0xB, 0xA];
    if p.len() != 66 || p[1..64].iter().step_by(2).any(|&g| g > 1500) {
        return None;
    }
    let bits = p
        .iter()
        .step_by(2)
        .map(|&m| match m {
            120..=500 => Some(true),
            501..=1100 => Some(false),
            _ => None,
        })
        .collect::<Option<Vec<bool>>>()?;
    let b = bytes(&bits[..32]);
    let button = b[2] & 0xF;
    (b[0] == 0x7C && b[1] == 0x26 && b[3] & 0xF == COPY[button as usize])
        .then(|| Decoded::new("silvercrest", "7C26".into()).channel(button))
}

/// X10 RF: optional sync (≈ 9 ms mark, 4.5 ms gap), 32 bits by the gap after each ≈ 562 µs mark
/// (≈ 562 µs = 0, ≈ 1687 µs = 1), a stop mark. Byte 1 = !byte 0, byte 3 = !byte 2, bits 0x0B of
/// byte 0 and 0x07 of byte 2 are 0. House from byte 0 bits 7–4, unit from byte 0 bit 2 and byte 2
/// bits 6, 3, 4; byte 2 bit 5 = off; byte 2 bit 7 = a house-wide command.
fn x10(p: &[u32]) -> Option<Decoded> {
    let d = match p.len() {
        68 if (6000..=12_000).contains(&p[0]) && (3000..=6000).contains(&p[1]) => &p[2..],
        66 => p,
        _ => return None,
    };
    let mark = |m: u32| (250..=1000).contains(&m);
    let mut v = 0u32;
    for k in 0..32 {
        if !mark(d[2 * k]) {
            return None;
        }
        v = v << 1
            | match d[2 * k + 1] {
                250..=1000 => 0,
                1200..=2300 => 1,
                _ => return None,
            };
    }
    let b = v.to_be_bytes();
    if !mark(d[64])
        || b[0] ^ b[1] != 0xFF
        || b[2] ^ b[3] != 0xFF
        || b[0] & 0x0B != 0
        || b[2] & 0x07 != 0
    {
        return None;
    }
    let bit = |x: u8, i: u8| (x >> i) & 1;
    let (h7, h6, h5, h4) = (bit(b[0], 7), bit(b[0], 6), bit(b[0], 5), bit(b[0], 4));
    let house = (h7 ^ h6 ^ 1) << 3 | (h6 ^ 1) << 2 | (h6 ^ h5) << 1 | h4;
    let d = Decoded::new("x10", ((b'A' + house) as char).to_string());
    if b[2] & 0x80 != 0 {
        return Some(d.cmd(match b[2] {
            0x98 => "DIM".into(),
            0x88 => "BRIGHT".into(),
            0x90 => "ALLON".into(),
            0x80 => "ALLOFF".into(),
            x => format!("{x:02X}"),
        }));
    }
    let unit = (bit(b[0], 2) << 3 | bit(b[2], 6) << 2 | bit(b[2], 3) << 1 | bit(b[2], 4)) + 1;
    Some(
        d.channel(unit)
            .cmd(if b[2] & 0x20 == 0 { "ON" } else { "OFF" }),
    )
}

/// LightwaveRF: 72 marks of ≈ 250 µs; each gap but the last gives a 1, a long one (≈ 1250 µs) a 1
/// then a 0. The 91 bits are a start 1 and ten groups of (delimiter 1, byte); each byte is one of
/// 16 codes and stands for a nibble. Nibbles: parameter 2, sub-unit, command, ID 6.
fn lightwave(p: &[u32]) -> Option<Decoded> {
    const CODES: [u8; 16] = [
        0xF6, 0xEE, 0xED, 0xEB, 0xDE, 0xDD, 0xDB, 0xBE, 0xBD, 0xBB, 0xB7, 0x7E, 0x7D, 0x7B, 0x77,
        0x6F,
    ];
    if p.len() != 144 || p.iter().step_by(2).any(|&m| !(100..=600).contains(&m)) {
        return None;
    }
    let mut bits = Vec::with_capacity(91);
    for &g in p[1..143].iter().step_by(2) {
        bits.push(true);
        match g {
            100..=600 => {}
            900..=1700 => bits.push(false),
            _ => return None,
        }
    }
    if bits.len() != 91 || !bits[0] {
        return None;
    }
    let mut n = [0u8; 10];
    for (k, g) in bits[1..].chunks(9).enumerate() {
        if !g[0] {
            return None;
        }
        n[k] = CODES.iter().position(|&c| c as u64 == word(&g[1..]))? as u8;
    }
    let id = n[4..].iter().fold(0u32, |a, &x| a << 4 | x as u32);
    Some(
        Decoded::new("lightwave", format!("{id:06X}"))
            .channel(n[2])
            .cmd(n[3])
            .value("parameter", json!(n[0] << 4 | n[1])),
    )
}

/// Ningbo switch: sync pair (both ≈ 2–3.6 ms), 64 PWM bits (≈ 330 / 900 µs marks), a stop mark.
/// Bytes: 0xFF 0xFF, ID 2, switch, 2 more, byte 7 = sum of bytes 3–6. Which mark is 1 is not
/// stated: the 0xFF preamble picks it. Switch bit 7 = all, bit 6 = on, else off.
fn ningbo(p: &[u32]) -> Option<Decoded> {
    if p.len() != 132 || !(1980..=3630).contains(&p[1]) {
        return None;
    }
    let d = &p[2..131];
    if d.iter().any(|&x| !(120..=1300).contains(&x)) {
        return None;
    }
    let mut b = bytes(
        &d.iter()
            .step_by(2)
            .take(64)
            .map(|&m| m > 615)
            .collect::<Vec<_>>(),
    );
    if b[0] == 0 && b[1] == 0 {
        b.iter_mut().for_each(|x| *x = !*x);
    }
    let sum = b[3..7].iter().fold(0u8, |a, &x| a.wrapping_add(x));
    if b[0] != 0xFF || b[1] != 0xFF || sum != b[7] {
        return None;
    }
    let cmd = match b[4] {
        x if x & 0x80 != 0 => "ALL",
        x if x & 0x40 != 0 => "ON",
        _ => "OFF",
    };
    Some(
        Decoded::new("ningbo", format!("{:02X}{:02X}", b[2], b[3]))
            .channel(format!("{:02X}", b[4]))
            .cmd(cmd),
    )
}

/// Funkbus / Instafunk (Insta, Berker, Gira, Jung), 433.42 MHz: an ≈ 4 ms sync level, then 48
/// bits of differential Manchester (1000 µs cell: one long level = 0, two short = 1), fields LSB
/// first: type 4 (= 4), subtype 4 (= 3), serial 20, 2 unknown, battery low, 2 unknown, button 3,
/// group 2 (3 = scene), 1 unknown, action 2 (stop/off/on/scene), repeat, long press, parity of
/// bits 0–42, then a 4-bit check (MSB first) from the XOR of bits 0–42 packed in bytes.
fn funkbus(p: &[u32]) -> Option<Decoded> {
    let mut i = p
        .iter()
        .take(4)
        .rposition(|&x| (3000..=5000).contains(&x))
        .map_or(0, |s| s + 1);
    let mut bits = Vec::with_capacity(48);
    while bits.len() < 48 {
        let last = bits.len() == 47;
        match *p.get(i)? {
            200..=749 => match p.get(i + 1) {
                Some(200..=749) => i += 2,
                // A final 1 whose second half runs into the closing gap.
                Some(&y) if last && y >= 1700 => i += 1,
                _ => return None,
            },
            750..=1300 => i += 1,
            // A final 0 that is the closing gap itself.
            x if last && x >= 1700 => {
                bits.push(false);
                continue;
            }
            _ => return None,
        }
        bits.push(p[i - 1] < 750);
    }
    let field = |s: usize, n: usize| (0..n).fold(0u32, |a, k| a | (bits[s + k] as u32) << k);
    if field(0, 4) != 4 || field(4, 4) != 3 {
        return None;
    }
    let mut head = bits[..43].to_vec();
    head.resize(48, false);
    let x = bytes(&head).iter().fold(0u8, |a, &b| a ^ b);
    let n = (x >> 4) ^ (x & 0xF);
    let check = [(8, 0x8C), (4, 0x32), (2, 0xC8), (1, 0x23)]
        .iter()
        .filter(|&&(bit, _)| n & bit != 0)
        .fold(0u8, |a, &(_, m)| a ^ m)
        & 0xF;
    if bits[43] != (x.count_ones() % 2 == 1) || word(&bits[44..48]) as u8 != check {
        return None;
    }
    Some(
        Decoded::new("funkbus", format!("{:05X}", field(8, 20)))
            .channel(field(33, 3))
            .cmd(["STOP", "OFF", "ON", "SCENE"][field(39, 2) as usize])
            .value("group", json!(field(36, 2)))
            .value("battery_low", json!(bits[30]))
            .value("long_press", json!(bits[42])),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{route, synth::bits_of, tests::END};

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn fields(d: &Decoded) -> (&str, &str, Option<&str>, Option<&str>) {
        (d.protocol, &d.id, d.channel.as_deref(), d.cmd.as_deref())
    }

    fn silvercrest_frame(b: [u8; 4]) -> Vec<u32> {
        let mut bits = bits_of(u32::from_be_bytes(b) as u64, 32);
        bits.push(true);
        let mut p: Vec<u32> = bits
            .iter()
            .flat_map(|&x| if x { [264, 744] } else { [744, 264] })
            .collect();
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn silvercrest_button_and_its_copy() {
        let d = dec(&silvercrest_frame([0x7C, 0x26, 0x05, 0x05])).unwrap();
        assert_eq!(fields(&d), ("silvercrest", "7C26", Some("5"), None));
        let d = dec(&silvercrest_frame([0x7C, 0x26, 0x3A, 0x9F])).unwrap();
        assert_eq!(d.channel.as_deref(), Some("10"));
        assert!(dec(&silvercrest_frame([0x7C, 0x26, 0x05, 0x04])).is_none());
        assert!(dec(&silvercrest_frame([0x7C, 0x27, 0x05, 0x05])).is_none());
    }

    fn x10_frame(code: u32) -> Vec<u32> {
        let mut p = vec![9000, 4500];
        for b in bits_of(code as u64, 32) {
            p.extend([562, if b { 1687 } else { 562 }]);
        }
        p.extend([562, END]);
        p
    }

    #[test]
    fn x10_house_unit_and_command() {
        let d = dec(&x10_frame(0x609F_00FF)).unwrap();
        assert_eq!(fields(&d), ("x10", "A", Some("1"), Some("ON")));
        let d = dec(&x10_frame(0x708F_7887)).unwrap();
        assert_eq!(fields(&d), ("x10", "B", Some("8"), Some("OFF")));
        let d = dec(&x10_frame(0x00FF_9867)).unwrap();
        assert_eq!(fields(&d), ("x10", "M", None, Some("DIM")));
        // Without the sync pair.
        let d = dec(&x10_frame(0x609F_40BF)[2..]).unwrap();
        assert_eq!(fields(&d), ("x10", "A", Some("5"), Some("ON")));
        // Broken complement, then a fixed bit set.
        assert!(dec(&x10_frame(0x609F_00FE)).is_none());
        assert!(dec(&x10_frame(0x619E_00FF)).is_none());
    }

    const LW: [u8; 16] = [
        0xF6, 0xEE, 0xED, 0xEB, 0xDE, 0xDD, 0xDB, 0xBE, 0xBD, 0xBB, 0xB7, 0x7E, 0x7D, 0x7B, 0x77,
        0x6F,
    ];

    fn lightwave_frame(nibbles: [u8; 10]) -> Vec<u32> {
        let mut bits = vec![true];
        for n in nibbles {
            bits.push(true);
            bits.extend(bits_of(LW[n as usize] as u64, 8));
        }
        bits.push(true);
        let mut p = Vec::new();
        for (i, &b) in bits.iter().enumerate() {
            if b {
                p.extend([
                    250,
                    if bits.get(i + 1) == Some(&false) {
                        1250
                    } else {
                        250
                    },
                ]);
            }
        }
        *p.last_mut().unwrap() = END;
        p
    }

    #[test]
    fn lightwave_nibble_table() {
        let d = dec(&lightwave_frame([
            5, 0xA, 3, 1, 0xA, 0xB, 0xC, 0xD, 0xE, 0xF,
        ]))
        .unwrap();
        assert_eq!(fields(&d), ("lightwave", "ABCDEF", Some("3"), Some("1")));
        assert_eq!(d.values["parameter"].as_u64(), Some(0x5A));
        // A short gap where a long one belongs breaks the count and the table.
        let mut bad = lightwave_frame([0; 10]);
        let i = bad.iter().position(|&g| g == 1250).unwrap();
        bad[i] = 250;
        assert!(dec(&bad).is_none());
    }

    fn ningbo_frame(b: [u8; 8], one_long: bool) -> Vec<u32> {
        let mut p = vec![2500, 2500];
        for x in bits_of(u64::from_be_bytes(b), 64) {
            p.extend(if x == one_long {
                [900, 330]
            } else {
                [330, 900]
            });
        }
        p.extend([330, END]);
        p
    }

    #[test]
    fn ningbo_preamble_and_sum() {
        let b = [0xFF, 0xFF, 0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0x2E];
        for one_long in [true, false] {
            let d = dec(&ningbo_frame(b, one_long)).unwrap();
            assert_eq!(fields(&d), ("ningbo", "A1B2", Some("C3"), Some("ALL")));
        }
        let d = dec(&ningbo_frame(
            [0xFF, 0xFF, 0x12, 0x34, 0x40, 0, 0, 0x74],
            true,
        ))
        .unwrap();
        assert_eq!(d.cmd.as_deref(), Some("ON"));
        assert!(
            dec(&ningbo_frame(
                [0xFF, 0xFF, 0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0x2F],
                true
            ))
            .is_none()
        );
    }

    /// Fields LSB first; parity and check filled in. `flip` corrupts one bit after the check.
    fn funkbus_frame(
        serial: u32,
        button: u32,
        group: u32,
        action: u32,
        battery_low: bool,
        flip: Option<usize>,
    ) -> Vec<u32> {
        let mut bits = vec![false; 48];
        let mut put =
            |s: usize, n: usize, v: u32| (0..n).for_each(|k| bits[s + k] = (v >> k) & 1 == 1);
        put(0, 4, 4);
        put(4, 4, 3);
        put(8, 20, serial);
        put(30, 1, battery_low as u32);
        put(33, 3, button);
        put(36, 2, group);
        put(39, 2, action);
        let mut head = bits[..43].to_vec();
        head.resize(48, false);
        let x = bytes(&head).iter().fold(0u8, |a, &b| a ^ b);
        let n = (x >> 4) ^ (x & 0xF);
        let c = [(8, 0x8C), (4, 0x32), (2, 0xC8), (1, 0x23)]
            .iter()
            .filter(|&&(b, _)| n & b != 0)
            .fold(0u8, |a, &(_, m)| a ^ m);
        bits[43] = x.count_ones() % 2 == 1;
        bits[44..].copy_from_slice(&bits_of(c as u64 & 0xF, 4));
        if let Some(k) = flip {
            bits[k] ^= true;
        }
        let mut p = vec![4000];
        for b in bits {
            p.extend_from_slice(if b { &[500, 500][..] } else { &[1000][..] });
        }
        if p.len() % 2 == 1 {
            p.push(END);
        } else {
            *p.last_mut().unwrap() = END;
        }
        p
    }

    #[test]
    fn funkbus_parity_and_check() {
        for (serial, button, group, action, bat) in [
            (0xABCDE, 5, 1, 2, false),
            (0x12345, 0, 3, 3, true),
            (0x00F0F, 7, 0, 1, false),
        ] {
            let d = dec(&funkbus_frame(serial, button, group, action, bat, None)).unwrap();
            let cmd = ["STOP", "OFF", "ON", "SCENE"][action as usize];
            assert_eq!(
                fields(&d),
                (
                    "funkbus",
                    format!("{serial:05X}").as_str(),
                    Some(button.to_string().as_str()),
                    Some(cmd)
                )
            );
            assert_eq!(
                (
                    d.values["group"].as_u64(),
                    d.values["battery_low"].as_bool()
                ),
                (Some(group as u64), Some(bat))
            );
        }
        for k in [9, 30, 43, 46] {
            assert!(
                dec(&funkbus_frame(0xABCDE, 5, 1, 2, false, Some(k))).is_none(),
                "bit {k}"
            );
        }
    }
}
