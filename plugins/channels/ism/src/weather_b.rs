//! 433 MHz weather sensors, batch B: Alecto V1 (WS3500/WS4500, Ventus W155/W044, Unitec W186-F),
//! Ambient Weather F007TH / F012TH (TFA 30.3208.02, SwitchDoc F016TH), Eurochron TH, Globaltronics
//! GT-WT-02 / Auriol YJ-T12, LaCrosse TX-3/TX-4/TX-6U/TX-7U (TFA 30.3120.90 / 30.3121), LaCrosse
//! WS-2310 / WS-3600, Oregon Scientific SL109H, Acurite 609TXC, the Acurite tower family (592TXR,
//! 5-in-1, 3-in-1, Atlas, 6045M lightning, 515 fridge, 1190 leak, 899 rain), FT-004-B, the older
//! PWM Holman WS5029 / BIOWIN 270208 and RF-tech (INFRA 217S34).
//!
//! Each decoder checks the frame's sum, parity or digest; the three without one (Eurochron, FT-004-B,
//! RF-tech) need identical repeats, their constant bits and plausible readings. They reuse the slicers
//! in [`crate::weather`].
//!
//! shortcut: Inovalley kw9015b / TFA 30.3161 frames carry the TFA Twin Plus check and are taken by
//! `tfa_twin_plus`; LaCrosse WS7000 frames are the ELV WS 2000 protocol (`elv_ws2000`). Krippl,
//! Marimex, Alecto V5 / 1300, Biowin, Tunex, Mebus and the 136-pulse TFA stay identify-only: their
//! layouts have no check and no second source. Add them when a capture confirms the layout.

use crate::decoders::{Decoded, Proto, Timing::*, p};
use crate::weather::{
    ANY, Row, bcd, mc_zerobit, nibble_sum, out, ppm, pwm, r1, repeated, sum, take, temp12, wind,
};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "alecto_v1",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| alecto_v1(&ppm(p, 2000, 4000))),
    ),
    p(
        "f007",
        ANY,
        None,
        Any,
        Some(|p| f007(&mc_zerobit(p, 500, 2400))),
    ),
    p(
        "eurochron",
        ANY,
        None,
        Ppm(1016, 2024),
        Some(|p| eurochron(&ppm(p, 1016, 2024))),
    ),
    p(
        "globaltronics",
        ANY,
        None,
        Ppm(2500, 5000),
        Some(|p| globaltronics(&ppm(p, 2500, 5000))),
    ),
    p(
        "lacrosse_v4b",
        ANY,
        None,
        Pwm(550, 1400),
        Some(|p| lacrosse_tx(&pwm(p, 550, 1400, 0, 3000))),
    ),
    p(
        "lacrosse_v2",
        ANY,
        None,
        Pwm(368, 1464),
        Some(|p| lacrosse_ws(&pwm(p, 368, 1464, 0, 3000))),
    ),
    p(
        "sl109",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| sl109(&ppm(p, 2000, 4000))),
    ),
    p(
        "acurite_v3",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| acurite_609(&ppm(p, 1000, 2000))),
    ),
    p(
        "acurite_899",
        ANY,
        None,
        Pwm(220, 408),
        Some(|p| acurite_txr(p, true)),
    ),
    p(
        "acurite",
        ANY,
        None,
        Pwm(220, 408),
        Some(|p| acurite_txr(p, false)),
    ),
    p(
        "ft004",
        ANY,
        None,
        Ppm(1956, 3900),
        Some(|p| ft004(&ppm(p, 1956, 3900))),
    ),
    p(
        "wh5029",
        ANY,
        None,
        Pwm(488, 976),
        Some(|p| wh5029(&inv(pwm(p, 488, 976, 0, 2000)))),
    ),
    // Before RF-tech: the same 24-bit PPM shape, but it needs nine rows and a plausible reading.
    p(
        "generic_temperature",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| crate::weather_d::generic_temperature(&ppm(p, 2000, 4000))),
    ),
    p(
        "rftech",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| rftech(&ppm(p, 2000, 4000))),
    ),
];

fn inv(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|r| r.into_iter().map(|x| !x).collect())
        .collect()
}

fn f_to_c(f: f64) -> f64 {
    (f - 32.0) * 5.0 / 9.0
}

/// The row's 4-bit groups, MSB first.
fn nibbles(r: &[bool]) -> Vec<u8> {
    r.as_chunks::<4>()
        .0
        .iter()
        .map(|c| c.iter().fold(0, |a, &x| a << 1 | x as u8))
        .collect()
}

/// LFSR digest: bytes first to last, bits MSB first, the key shifts right (xor `gen_` when a 1 drops out).
fn lfsr8(data: &[u8], gen_: u8, mut key: u8) -> u8 {
    let mut s = 0;
    for &d in data {
        for i in (0..8).rev() {
            if d >> i & 1 == 1 {
                s ^= key;
            }
            key = if key & 1 == 1 {
                key >> 1 ^ gen_
            } else {
                key >> 1
            };
        }
    }
    s
}

/// Alecto V1 / Ventus / Unitec W186-F: 36-bit PPM rows (2 / 4 ms gaps) between 9 ms syncs, bytes
/// sent LSB first. `II [B MM P x] ... C`: checksum = 0xF − nibble sum (rain: + 7), bit-reversed.
/// Message type 3 is wind or rain, else temperature (12 bit signed, 0.1 °C) and BCD humidity.
fn alecto_v1(rows: &[Row]) -> Option<Decoded> {
    let ok = |r: &Row| {
        let b = take(r, 0, 5);
        let rb: Vec<u8> = b[..4].iter().map(|x| x.reverse_bits()).collect();
        let s = nibble_sum(&rb) as i32;
        let c = if b[1] & 0x7F == 0x6C { s + 7 } else { 0xF - s };
        r.len() == 36
            && b[0] != 0
            && b[1] != 0
            && (((c & 0xF) as u8) << 4).reverse_bits() == b[4] >> 4
    };
    let good: Vec<Row> = rows.iter().filter(|r| ok(r)).cloned().collect();
    let msgs: Vec<Vec<u8>> = good
        .iter()
        .filter(|r| good.iter().filter(|x| x == r).count() >= 3)
        .map(|r| take(r, 0, 4))
        .collect();
    let b = msgs.first()?;
    let rev = |x: u8| x.reverse_bits();
    let d = Decoded::new("alecto_v1", format!("{:02X}", rev(b[0])))
        .channel((b[0] & 0xC) >> 2)
        .value("battery_low", json!(b[1] >> 7 == 1));
    if b[1] & 0x60 != 0x60 {
        let t = (((rev(b[2]) as i16) << 8 | (rev(b[1]) & 0xF0) as i16) >> 4) as f64 / 10.0;
        let hum = bcd(rev(b[3]));
        return (hum <= 100).then(|| {
            d.value("temperature_c", r1(t))
                .value("humidity", json!(hum))
        });
    }
    if b[1] & 0xF == 0xC {
        let rain = ((rev(b[3]) as u32) << 8 | rev(b[2]) as u32) as f64 * 0.25;
        return Some(d.value("rain_mm", r1(rain)));
    }
    // Wind sensors alternate a speed message and a gust + direction message.
    let avg = msgs
        .iter()
        .find(|m| m[1] & 0xE == 0x8 && m[2] == 0)
        .map(|m| rev(m[3]) as f64 * 0.2);
    let gust = msgs.iter().find(|m| m[1] & 0xE == 0xE);
    if avg.is_none() && gust.is_none() {
        return None;
    }
    let dir = gust.map(|m| ((rev(m[2]) as u32) << 1 | (m[1] & 1) as u32) as f64);
    Some(wind(d, avg, gust.map(|m| rev(m[3]) as f64 * 0.2), dir))
}

/// Ambient Weather F007TH / F012TH, TFA 30.3208.02, SwitchDoc F016TH: Manchester 500 µs, after the
/// 12-bit preamble 0x014 (or 0xFD4) and 4 more bits, `xM II [B CCC TTTT] TT HH KK`, K = LFSR digest
/// (0x98, key 0x3E) of five bytes xor 0x64; temperature in 0.1 °F + 40 °F.
fn f007(rows: &[Row]) -> Option<Decoded> {
    let pre = [
        [
            false, false, false, false, false, false, false, true, false, true, false, false,
        ],
        [
            true, true, true, true, true, true, false, true, false, true, false, false,
        ],
    ];
    rows.iter().find_map(|r| {
        (0..r.len().saturating_sub(55))
            .filter(|&i| pre.iter().any(|p| r[i..i + 12] == *p))
            .find_map(|i| {
                let b = take(r, i + 8, 6);
                let f = ((((b[2] & 0xF) as i32) << 8 | b[3] as i32) - 400) as f64 / 10.0;
                if lfsr8(&b[..5], 0x98, 0x3E) ^ 0x64 != b[5]
                    || b[4] > 100
                    || !(-40.0..344.0).contains(&f)
                {
                    return None;
                }
                let d = out(
                    "f007",
                    format!("{:02X}", b[1]),
                    Some(f_to_c(f)),
                    Some(b[4] as i32),
                    Some(b[2] >> 7 == 1),
                );
                Some(d.channel((b[2] >> 4 & 7) + 1))
            })
    })
}

/// Eurochron TH: 36-bit PPM rows (1 / 2 ms) sent at least three times, `II [B 00 P 0000] HH TTT`.
/// No check: the repeats, the zero bits and the ranges.
fn eurochron(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 36).filter(|r| r.len() == 36)?;
    let b = take(r, 0, 5);
    let t = (((b[3] as i16) << 8 | (b[4] & 0xF0) as i16) >> 4) as f64 / 10.0;
    if b[1] & 0x6F != 0 || b[2] > 100 || !(-40.0..=70.0).contains(&t) {
        return None;
    }
    let d = out(
        "eurochron",
        format!("{:02X}", b[0]),
        Some(t),
        Some(b[2] as i32),
        Some(b[1] >> 7 == 1),
    );
    Some(d.value("button", json!(b[1] >> 4 & 1 == 1)))
}

/// Globaltronics GT-WT-02, Auriol YJ-T12 (two more leading bits): 37-bit PPM rows (2.5 / 5 ms or
/// 2 / 4 ms), `II [B M CC] TTT HHHHHHH SSSSSS`, S = the nibble sum of the first 31 bits mod 64.
/// Humidity 10 and 110 mean below and above the range.
fn globaltronics(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = match r.len() {
            37 => 0,
            39 => 2,
            _ => return None,
        };
        let b = take(r, at, 5);
        let s = nibble_sum(&b[..3]) + (b[3] >> 4) as u32 + (b[3] & 0xE) as u32;
        let (ch, t, hum) = (b[1] >> 4 & 3, temp12(&b), b[3] >> 1);
        if b.iter().all(|&x| x == 0)
            || s & 0x3F != ((b[3] & 1) << 5 | b[4] >> 3) as u32
            || ch > 2
            || !(-20.0..=60.0).contains(&t)
        {
            return None;
        }
        if hum != 10 && hum != 110 && !(20..=90).contains(&hum) {
            return None;
        }
        let hum = (20..=90).contains(&hum).then_some(hum as i32);
        let d = out(
            "globaltronics",
            format!("{:02X}", b[0]),
            Some(t),
            hum,
            Some(b[1] >> 7 == 1),
        );
        Some(d.channel(ch + 1).value("button", json!(b[1] >> 6 & 1 == 1)))
    })
}

/// LaCrosse TX-3/TX-4/TX-6U/TX-7U, TFA 30.3120.90 / 30.3121: PWM 550 / 1400 µs marks (short = 1),
/// 44 bits = 11 nibbles `0 A T I I' V V V v v S`: S = nibble sum, even parity over V V V and the
/// last bit of I', v v = the first two V again. Type 0: BCD 0.1 °C + 50 °C; type E: humidity.
fn lacrosse_tx(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 44).find_map(|r| {
        let n = nibbles(r);
        let ones = n[5..8].iter().map(|x| x.count_ones()).sum::<u32>() + (n[4] & 1) as u32;
        let s = n[..10].iter().map(|&x| x as u32).sum::<u32>() & 0xF;
        if n[0] != 0
            || n[1] != 0xA
            || s != n[10] as u32
            || !ones.is_multiple_of(2)
            || n[5] != n[8]
            || n[6] != n[9]
        {
            return None;
        }
        let v = n[5] as f64 * 10.0 + n[6] as f64 + n[7] as f64 / 10.0;
        let d = Decoded::new("lacrosse_v4b", format!("{:02X}", n[3] << 3 | n[4] >> 1));
        match n[2] {
            0 => Some(d.value("temperature_c", r1(v - 50.0))),
            0xE if (n[5], n[6], n[7]) != (0, 0xF, 0xF) => Some(d.value("humidity", r1(v))),
            _ => None,
        }
    })
}

/// LaCrosse WS-2310 / WS-3600: PWM 368 / 1464 µs marks (short = 1), 52 bits = 13 nibbles `0 M T I
/// I F F V V V ~V ~V S`: M = 9 (WS-2310) or 6 (WS-3600), S = nibble sum, odd parity over bit 9 and
/// bits 27–39. Types: 0 temperature BCD (0.1 °C − 30 / − 40), 1 humidity BCD, 2 rain (0.518 mm),
/// 3 wind / 7 gust (0.1 m/s, 22.5° steps).
fn lacrosse_ws(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 52).find_map(|r| {
        let n = nibbles(r);
        let par = (r[9] as u32 + r[27..=39].iter().filter(|&&x| x).count() as u32) % 2;
        let s = n[..12].iter().map(|&x| x as u32).sum::<u32>() & 0xF;
        if n[0] != 0
            || (n[1] != 9 && n[1] != 6)
            || n[7] != n[10] ^ 0xF
            || n[8] != n[11] ^ 0xF
            || par != 1
            || s != n[12] as u32
        {
            return None;
        }
        let model = if n[1] == 6 { "WS-3600" } else { "WS-2310" };
        let d = Decoded::new("lacrosse_v2", format!("{:02X}", n[3] << 4 | n[4]))
            .value("model", json!(model));
        let (v1, v2, v3) = (n[7] as i32, n[8] as i32, n[9] as i32);
        match (n[2] >> 1 & 4) | (n[2] & 3) {
            0 => {
                let off = if n[1] == 6 { 400 } else { 300 };
                Some(d.value(
                    "temperature_c",
                    r1((v1 * 100 + v2 * 10 + v3 - off) as f64 / 10.0),
                ))
            }
            1 if (v1, v2) != (0xA, 0xA) => Some(d.value("humidity", json!(v1 * 10 + v2))),
            2 => Some(d.value("rain_mm", r1((v1 * 256 + v2 * 16 + v3) as f64 * 0.518))),
            k @ (3 | 7) if (v1, v2) != (0xF, 0xE) => {
                let speed = Some((v1 * 16 + v2) as f64 / 10.0);
                let (avg, gust) = if k == 3 { (speed, None) } else { (None, speed) };
                Some(wind(d, avg, gust, Some(v3 as f64 * 22.5)))
            }
            _ => None,
        }
    })
}

/// Oregon Scientific SL109H: 38-bit PPM rows (2 / 4 ms) sent at least twice, `AAAA CC HHHHHHHH
/// TTT SSSS IIIIIIII`: A = nibble sum of the 36 bits after it, channel code 1, 2 or 0 (= 3), BCD
/// humidity, temperature 12 bit signed in 0.1 °C.
fn sl109(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 38).filter(|r| r.len() == 38)?;
    let chk = take(r, 0, 1)[0] >> 4;
    let mut b = take(r, 2, 5);
    b[0] &= 0x3F;
    let code = b[0] >> 4;
    let t = temp12(&b);
    if (chk == 0 && b[..3].iter().all(|&x| x == 0))
        || nibble_sum(&b) & 0xF != chk as u32
        || code == 3
    {
        return None;
    }
    if b[0] & 0xF > 9 || b[1] >> 4 > 9 || !(-20.0..=60.0).contains(&t) {
        return None;
    }
    let hum = (b[0] & 0xF) as i32 * 10 + (b[1] >> 4) as i32;
    let d = out(
        "sl109",
        format!("{:02X}", (b[3] & 0xF) << 4 | b[4] >> 4),
        Some(t),
        Some(hum),
        None,
    );
    Some(
        d.channel(if code == 0 { 3 } else { code })
            .value("status", json!(b[3] >> 4)),
    )
}

/// Acurite 609TXC: 40-bit PPM rows (1 / 2 ms), `II [S TTT] HH CC`, C = sum of the four bytes;
/// status bit 3 = battery low, temperature 12 bit signed in 0.1 °C.
fn acurite_609(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 40).find_map(|r| {
        let b = take(r, 0, 5);
        let t = temp12(&b);
        let s: u32 = b[..4].iter().map(|&x| x as u32).sum();
        if s == 0 || s & 0xFF != b[4] as u32 || b[3] > 100 || !(-40.0..=70.0).contains(&t) {
            return None;
        }
        Some(out(
            "acurite_v3",
            format!("{:02X}", b[0]),
            Some(t),
            Some(b[3] as i32),
            Some(b[1] & 0x80 != 0),
        ))
    })
}

/// The Acurite 5-in-1 wind direction codes, in 22.5° steps.
const DIR_5N1: [u8; 16] = [14, 11, 13, 12, 15, 10, 0, 9, 3, 6, 4, 5, 2, 7, 1, 8];

/// Acurite tower family: PWM 220 / 408 µs marks (inverted: long = 1) after four 620 µs syncs.
/// `[CC IIIIII] II [p B TTTTTT] … KK`: message type T sets the length (6–10 bytes), K = sum of the
/// bytes before, the bytes from 2 to the one before K together have even parity (not the 3-in-1);
/// channel 11 = A, 10 = B, 00 = C (01 invalid). `rain` picks the 899 rain gauge (type 0x30) only.
fn acurite_txr(p: &[u32], rain: bool) -> Option<Decoded> {
    inv(pwm(p, 220, 408, 620, 500)).iter().find_map(|r| {
        let n = r.len() / 8;
        let b = take(r, 0, n);
        if !(6..=10).contains(&n) || b[0] >> 6 == 1 || (b[2] & 0x3F == 0x30) != rain {
            return None;
        }
        let ty = b[2] & 0x3F;
        let len = match ty {
            0x08 | 0x09 => 6,
            0x01 | 0x04 => 7,
            0x05..=0x07 | 0x20 | 0x30 | 0x31 | 0x38 => 8,
            0x2F => 9,
            0x25..=0x27 => 10,
            _ => return None,
        };
        if n < len {
            return None;
        }
        let par = b[2..len - 1].iter().fold(0, |a, x| a ^ x).count_ones() % 2;
        if sum(&b[..len - 1]) != b[len - 1] || (ty != 0x20 && par != 0) {
            return None;
        }
        acurite_msg(&b, ty)
    })
}

fn acurite_msg(b: &[u8], ty: u8) -> Option<Decoded> {
    let ch = ["C", "E", "B", "A"][(b[0] >> 6) as usize];
    let id14 = format!("{:04X}", ((b[0] & 0x3F) as u16) << 8 | b[1] as u16);
    let low = b[2] & 0x40 == 0;
    let x14 = |hi: u8, lo: u8| ((hi & 0x7F) as i32) << 7 | (lo & 0x7F) as i32;
    let f_ok = |f: f64| (-40.0..=158.0).contains(&f);
    let mph = 0.44704;
    let name = if ty == 0x30 { "acurite_899" } else { "acurite" };
    let d = |id: String, model: &str| {
        Decoded::new(name, id)
            .channel(ch)
            .value("model", json!(model))
            .value("battery_low", json!(low))
    };
    match ty {
        0x04 => {
            let hum = (b[3] & 0x7F) as i32;
            let t = (x14(b[4], b[5]) - 1000) as f64 / 10.0;
            if (hum > 100 && hum != 127) || !(-40.0..=70.0).contains(&t) {
                return None;
            }
            let d = d(id14, "tower").value("temperature_c", r1(t));
            Some(if hum == 127 {
                d
            } else {
                d.value("humidity", json!(hum))
            })
        }
        0x01 => Some(d(id14, "1190 leak").value("leak", json!(b[3] & 0x10 != 0))),
        0x08 | 0x09 => {
            let f = (x14(b[3], b[4]) - 1480) as f64 / 10.0;
            let model = if ty == 0x08 {
                "515 refrigerator"
            } else {
                "515 freezer"
            };
            f_ok(f).then(|| d(id14, model).value("temperature_c", r1(f_to_c(f))))
        }
        0x30 => Some(d(id14, "899 rain").value("rain_mm", r1(x14(b[5], b[6]) as f64 * 0.254))),
        0x20 => {
            let hum = (b[3] & 0x7F) as i32;
            let f = (((b[4] & 0x1F) as i32) << 7 | (b[5] & 0x7F) as i32) as f64 / 10.0 - 148.0;
            (hum <= 100 && f_ok(f)).then(|| {
                let d = d(id14, "3-in-1")
                    .value("temperature_c", r1(f_to_c(f)))
                    .value("humidity", json!(hum));
                wind(d, Some((b[6] & 0x7F) as f64 * mph), None, None)
            })
        }
        0x31 | 0x38 => {
            let d = d(
                format!("{:03X}", ((b[0] & 0x0F) as u16) << 8 | b[1] as u16),
                "5-in-1",
            );
            let raw = ((b[3] & 0x1F) as u32) << 3 | ((b[4] & 0x70) >> 4) as u32;
            let avg = if raw > 0 {
                (raw as f64 * 0.8278 + 1.0) / 3.6
            } else {
                0.0
            };
            if ty == 0x31 {
                let dir = DIR_5N1[(b[4] & 0xF) as usize] as f64 * 22.5;
                return Some(
                    wind(d, Some(avg), None, Some(dir))
                        .value("rain_mm", r1(x14(b[5], b[6]) as f64 * 0.254)),
                );
            }
            let f = ((((b[4] & 0xF) as i32) << 7 | (b[5] & 0x7F) as i32) - 400) as f64 / 10.0;
            let hum = (b[6] & 0x7F) as i32;
            (f <= 158.0 && hum <= 100).then(|| {
                wind(
                    d.value("temperature_c", r1(f_to_c(f)))
                        .value("humidity", json!(hum)),
                    Some(avg),
                    None,
                    None,
                )
            })
        }
        0x2F => {
            let hum = (b[3] & 0x7F) as i32;
            let f = (((b[4] & 0x1F) as i32) << 7 | (b[5] & 0x7F) as i32) as f64 / 10.0 - 148.0;
            (hum <= 100 && f_ok(f)).then(|| {
                d(id14, "6045M lightning")
                    .value("temperature_c", r1(f_to_c(f)))
                    .value("humidity", json!(hum))
                    .value(
                        "strike_count",
                        json!((b[6] & 0x7F) << 1 | (b[7] & 0x40) >> 6),
                    )
                    .value("storm_dist_km", r1((b[7] & 0x1F) as f64 * 1.609))
                    .value("active", json!(b[4] & 0x40 != 0))
                    .value("interference", json!(b[7] & 0x20 != 0))
            })
        }
        _ => {
            // Atlas 7-in-1: 0x05–0x07, with the lightning sensor 0x25–0x27.
            let wmph = ((b[3] & 0x7F) as u32) << 1 | ((b[4] & 0x40) >> 6) as u32;
            if wmph > 200 {
                return None;
            }
            let d = wind(
                d(
                    format!("{:03X}", ((b[0] & 3) as u16) << 8 | b[1] as u16),
                    "Atlas",
                ),
                Some(wmph as f64 * mph),
                None,
                None,
            );
            let d = match ty & 0xF {
                5 => {
                    let f =
                        ((((b[4] & 0xF) as i32) << 7 | (b[5] & 0x7F) as i32) - 400) as f64 / 10.0;
                    let hum = (b[6] & 0x7F) as i32;
                    if f > 158.0 || hum > 100 {
                        return None;
                    }
                    d.value("temperature_c", r1(f_to_c(f)))
                        .value("humidity", json!(hum))
                }
                6 => {
                    let dir = ((b[4] & 0x1F) as u32) << 5 | ((b[5] & 0x7C) >> 2) as u32;
                    if dir > 360 {
                        return None;
                    }
                    let rain = (((b[5] & 3) as u32) << 7 | (b[6] & 0x7F) as u32) as f64 * 0.254;
                    d.value("wind_dir_deg", r1(dir as f64))
                        .value("rain_mm", r1(rain))
                }
                _ => {
                    let lux = x14(b[5], b[6]);
                    if lux > 12000 {
                        return None;
                    }
                    d.value("uvi", json!(b[4] & 0xF))
                        .value("light_lux", json!(lux * 10))
                }
            };
            Some(if ty & 0x20 != 0 {
                d.value(
                    "strike_count",
                    json!(((b[7] & 0x7F) as u32) << 2 | ((b[8] & 0x60) >> 5) as u32),
                )
                .value("storm_dist_km", r1((b[8] & 0x1F) as f64 * 1.609))
            } else {
                d
            })
        }
    }
}

/// FT-004-B thermometer: PPM 1956 / 3900 µs, one 137- or 138-bit row holding a 46-bit frame three
/// times; bytes LSB first, `F4 ?? ?? TT [????? TTT]`, temperature 11 bit × 0.05 − 40 °C. No check:
/// two copies must match and the first byte be 0xF4.
fn ft004(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| r.len() == 137 || r.len() == 138)
        .find_map(|r| {
            let c: Vec<&[bool]> = (0..3).map(|k| &r[46 * k..46 * k + 45]).collect();
            let copy = if c[0] == c[1] || c[0] == c[2] {
                c[0]
            } else if c[1] == c[2] {
                c[1]
            } else {
                return None;
            };
            let m: Vec<u8> = take(copy, 0, 5).iter().map(|x| x.reverse_bits()).collect();
            let raw = ((m[4] & 7) as u32) << 8 | m[3] as u32;
            (m[0] == 0xF4).then(|| {
                out(
                    "ft004",
                    "0".into(),
                    Some(raw as f64 * 0.05 - 40.0),
                    None,
                    None,
                )
            })
        })
}

/// Holman WS5029 (older PWM, FSK or OOK), BIOWIN / 2measure 270208: PWM 488 / 976 µs (inverted),
/// 96-bit rows sent at least three times, `AA A5 98 II [B TTT] HH RR [R W] [W D] SS 00`: S = the xor
/// of the even bytes (shifted and folded with key 0x18) and the odd bytes; rain 0.79 mm a count,
/// wind in km/h, direction in 22.5° steps.
fn wh5029(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 96).filter(|r| r.len() == 96)?;
    let b = take(r, 0, 11);
    let even = b[..10].iter().step_by(2).fold(0u8, |a, x| a ^ x);
    let odd = b[1..10].iter().step_by(2).fold(0u8, |a, x| a ^ x);
    if b[..3] != [0xAA, 0xA5, 0x98] || even ^ odd ^ even << 4 ^ even << 5 != b[10] {
        return None;
    }
    let rain = ((b[7] as u32) << 4 | (b[8] >> 4) as u32) as f64 * 0.79;
    let kmh = (((b[8] & 0xF) as u32) << 4 | (b[9] >> 4) as u32) as f64;
    let d = out(
        "wh5029",
        format!("{:02X}", b[3]),
        Some(temp12(&b[3..])),
        Some(b[6] as i32),
        Some(b[4] & 0x80 != 0),
    );
    Some(
        wind(d, Some(kmh / 3.6), None, Some((b[9] & 0xF) as f64 * 22.5)).value("rain_mm", r1(rain)),
    )
}

/// RF-tech / INFRA 217S34: 24-bit PPM rows (2 / 4 ms) sent at least three times, `II [S TTTTTTT]
/// [F K 00 tttt]`: whole degrees with a sign bit, then tenths; F = fresh battery, K = button.
fn rftech(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 24).filter(|r| r.len() == 24)?;
    let b = take(r, 0, 3);
    let t = (b[1] & 0x7F) as f64 + (b[2] & 0xF) as f64 / 10.0;
    if b[2] & 0xF > 9 || t > 80.0 {
        return None;
    }
    let t = if b[1] & 0x80 != 0 { -t } else { t };
    let d = out(
        "rftech",
        format!("{:02X}", b[0]),
        Some(t),
        None,
        Some(b[2] & 0x80 == 0),
    );
    Some(d.value("button", json!(b[2] & 0x60 != 0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::route;
    use crate::weather::tests::row;
    use serde_json::Value;

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// PPM: a `mark` then a gap of `zero` or `one` per bit; `sep` closes each row.
    fn ppm_train(rows: &[Row], mark: u32, zero: u32, one: u32, sep: u32) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            for &x in r {
                p.extend([mark, if x { one } else { zero }]);
            }
            p.extend([mark, sep]);
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    /// PWM: mark `one` or `zero`, then `gap`, per bit; `sync` marks before each row, `sep` after it.
    fn pwm_train(
        rows: &[Row],
        one: u32,
        zero: u32,
        gap: u32,
        sync: &[(u32, u32)],
        sep: u32,
    ) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            for &(m, g) in sync {
                p.extend([m, g]);
            }
            for &x in r {
                p.extend([if x { one } else { zero }, gap]);
            }
            *p.last_mut().unwrap() = sep;
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    fn rep(r: Row, n: usize) -> Vec<Row> {
        vec![r; n]
    }

    #[test]
    fn alecto_v1_captures() {
        // Two captured frames: thermo-hygro 23.7 °C 38 %, and a rain gauge.
        let d = dec(&ppm_train(
            &rep(row("368b701c60", 36), 4),
            400,
            1950,
            4000,
            9000,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            (
                "alecto_v1",
                "6C",
                Some("1"),
                json!(23.7),
                json!(38),
                json!(true)
            )
        );
        let d = dec(&ppm_train(
            &rep(row("616cab2020", 36), 4),
            400,
            1950,
            4000,
            9000,
        ))
        .unwrap();
        assert_eq!(
            (d.protocol, val(&d, "rain_mm")),
            ("alecto_v1", json!(309.3))
        );
        // Checksum nibble wrong.
        assert!(alecto_v1(&rep(row("368b701c70", 36), 4)).is_none());
    }

    #[test]
    fn alecto_v1_wind() {
        // Speed message (type 3, 1000, byte 2 zero) then gust + direction message (111D).
        let mk = |b1: u8, b2: u8, b3: u8| {
            let rb = [0x04u8.reverse_bits(), b1, b2, b3];
            let s = nibble_sum(&rb.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>()) as i32;
            let c = ((((0xF - s) & 0xF) as u8) << 4).reverse_bits() << 4;
            row(&hex(&[rb[0], rb[1], rb[2], rb[3], c]), 36)
        };
        let speed = mk(0x68, 0, 25u8.reverse_bits());
        let gust = mk(0x6E, 90u8.reverse_bits(), 40u8.reverse_bits());
        let rows = [rep(speed, 4), rep(gust, 4)].concat();
        let d = alecto_v1(&rows).unwrap();
        assert_eq!(
            (
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_max_m_s"),
                val(&d, "wind_dir_deg")
            ),
            (json!(5.0), json!(8.0), json!(180.0))
        );
    }

    /// Manchester (1 = high then low), 500 µs half bits, from the first rising edge.
    fn mc_train(r: &[bool]) -> Vec<u32> {
        let levels: Vec<bool> = r
            .iter()
            .flat_map(|&x| [x, !x])
            .skip_while(|&l| !l)
            .collect();
        let mut p: Vec<u32> = levels
            .chunk_by(|a, b| a == b)
            .map(|c| c.len() as u32 * 500)
            .collect();
        if p.len() % 2 == 1 {
            p.push(0);
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    #[test]
    fn f007_frame() {
        // Channel 2, id 0x5A, 72.5 °F (raw 1125), 45 %.
        let mut b = vec![0x45, 0x5A, 0x14, 0x65, 45];
        b.push(lfsr8(&b, 0x98, 0x3E) ^ 0x64);
        let one = row(&format!("01{}", hex(&b)), 56);
        let r: Row = [one.clone(), one.clone(), one].concat();
        let d = dec(&mc_train(&r)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("f007", "5A", Some("2"), json!(22.5), json!(45))
        );
        b[5] ^= 1;
        assert!(f007(&[row(&format!("01{}", hex(&b)), 56)]).is_none());
    }

    #[test]
    fn eurochron_frame() {
        // id 0x5C, button, 41 %, −3.5 °C.
        let r = row("5c1029fdd0", 36);
        let d = dec(&ppm_train(&rep(r, 3), 500, 1016, 2024, 8000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "button")
            ),
            ("eurochron", "5C", json!(-3.5), json!(41), json!(true))
        );
        assert!(eurochron(&rep(row("5c1129fdd0", 36), 3)).is_none());
        assert!(eurochron(&rep(row("5c1029fdd0", 36), 2)).is_none());
    }

    #[test]
    fn globaltronics_examples() {
        let d = dec(&ppm_train(
            &rep(row("3400ed4760", 37), 2),
            500,
            2000,
            4000,
            9000,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("globaltronics", "34", Some("1"), json!(23.7), json!(35))
        );
        let d = globaltronics(&[row("348f871590", 37)]).unwrap();
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(-12.1), Value::Null)
        );
        assert!(globaltronics(&[row("3400ed4768", 37)]).is_none());
    }

    #[test]
    fn lacrosse_tx_captures() {
        // Captured TX frames: 18.7 °C, and 56 % humidity.
        let d = dec(&pwm_train(
            &[row("0a0e468768f0", 44)],
            550,
            1400,
            1000,
            &[],
            30_000,
        ))
        .unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "temperature_c")),
            ("lacrosse_v4b", "72", json!(18.7))
        );
        let d = lacrosse_tx(&[row("0ae465605680", 44)]).unwrap();
        assert_eq!(val(&d, "humidity"), json!(56.0));
        assert!(lacrosse_tx(&[row("0a0e468768e0", 44)]).is_none());
    }

    #[test]
    fn lacrosse_ws_captures() {
        // Captured WS-2310 frames.
        let bits = |s: &str| -> Row { s.chars().map(|c| c == '1').collect() };
        let h = bits("0000100101010110011001011110100010001001011101110100");
        let d = dec(&pwm_train(
            std::slice::from_ref(&h),
            225,
            1325,
            1275,
            &[],
            8000,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "humidity"),
                val(&d, "model")
            ),
            ("lacrosse_v2", "66", json!(88), json!("WS-2310"))
        );
        let w =
            lacrosse_ws(&[bits("0000100100110110011001011110000000001101111111110110")]).unwrap();
        assert_eq!(
            (val(&w, "wind_avg_m_s"), val(&w, "wind_dir_deg")),
            (json!(0.0), json!(292.5))
        );
        let mut bad = h;
        bad[51] = !bad[51];
        assert!(lacrosse_ws(&[bad]).is_none());
    }

    #[test]
    fn sl109_frame() {
        // Channel 1, 55 %, 21.3 °C, status 0, id 0xA7: sum of the nibbles after the check.
        let body: u64 = 1 << 32 | 0x55 << 24 | 213 << 12 | 0xA7;
        let chk = (0..9).map(|i| (body >> (4 * i)) & 0xF).sum::<u64>() & 0xF;
        let r = row(&format!("{:010x}", (chk << 34 | body) << 2), 38);
        let d = dec(&ppm_train(&rep(r.clone(), 2), 500, 2000, 4000, 8900)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("sl109", "A7", Some("1"), json!(21.3), json!(55))
        );
        let mut bad = r;
        bad[37] = !bad[37];
        assert!(sl109(&rep(bad, 2)).is_none());
    }

    #[test]
    fn acurite_609_frame() {
        // id 0x5A, status 2, 22.5 °C, 48 %.
        let mut b = vec![0x5A, 0x20, 0xE1, 48];
        b.push(sum(&b));
        let d = dec(&ppm_train(&[row(&hex(&b), 40)], 500, 1000, 2000, 3000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            ("acurite_v3", "5A", json!(22.5), json!(48), json!(false))
        );
        b[4] ^= 1;
        assert!(acurite_609(&[row(&hex(&b), 40)]).is_none());
    }

    /// Gives bytes 2.. even parity through their bit 7, then appends the sum byte.
    fn txr(mut b: Vec<u8>) -> Vec<u8> {
        let n = b.len();
        for x in &mut b[2..n] {
            if x.count_ones() % 2 == 1 {
                *x ^= 0x80;
            }
        }
        b.push(sum(&b));
        b
    }

    fn txr_train(b: &[u8]) -> Vec<u32> {
        let r: Row = row(&hex(b), b.len() * 8).into_iter().map(|x| !x).collect();
        pwm_train(&rep(r, 3), 220, 408, 300, &[(620, 596); 4], 2200)
    }

    #[test]
    fn acurite_tower_frame() {
        // Channel A, id 0x1234, battery OK, 45 %, 21.5 °C (1215).
        let b = txr(vec![
            0xD2,
            0x34,
            0x44,
            45,
            (1215 >> 7) as u8,
            (1215 & 0x7F) as u8,
        ]);
        let d = dec(&txr_train(&b)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            (
                "acurite",
                "1234",
                Some("A"),
                json!(21.5),
                json!(45),
                json!(false)
            )
        );
        let mut bad = b;
        bad[6] ^= 1;
        assert!(dec(&txr_train(&bad)).is_none_or(|d| d.protocol != "acurite"));
    }

    #[test]
    fn acurite_899_and_5n1_frames() {
        // 899: channel B, 100 tips = 25.4 mm.
        let b = txr(vec![0x81, 0x02, 0x70, 0, 0, 0, 100]);
        let d = dec(&txr_train(&b)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "rain_mm")
            ),
            ("acurite_899", "0102", Some("B"), json!(25.4))
        );
        // 5-in-1 0x38: wind raw 0, 68.0 °F (raw 1080), 52 %.
        let b = txr(vec![
            0xC3,
            0x21,
            0x78,
            0x00,
            (1080 >> 7) as u8,
            (1080 & 0x7F) as u8,
            52,
        ]);
        let d = acurite_txr(&txr_train(&b), false).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "wind_avg_m_s")
            ),
            ("321", json!(20.0), json!(52), json!(0.0))
        );
        // 1190 leak detector, wet.
        let d = acurite_txr(&txr_train(&txr(vec![0x01, 0x05, 0x41, 0x10, 0, 0])), false).unwrap();
        assert_eq!(
            (val(&d, "leak"), d.channel.as_deref()),
            (json!(true), Some("C"))
        );
    }

    #[test]
    fn ft004_example() {
        // Reference row: 12.7 °C.
        let r = row("2fcf247821c8bf3c91e08722fcf247821c80", 137);
        let d = dec(&ppm_train(
            std::slice::from_ref(&r),
            500,
            1956,
            3900,
            10_000,
        ))
        .unwrap();
        assert_eq!(
            (d.protocol, val(&d, "temperature_c")),
            ("ft004", json!(12.7))
        );
        let mut bad = r;
        bad[10] = !bad[10];
        bad[66] = !bad[66];
        assert!(ft004(&[bad]).is_none());
    }

    #[test]
    fn wh5029_frame() {
        // id 0x3C, 18.3 °C, 64 %, rain 10 counts, 12 km/h from 90°.
        let mut b = vec![0xAA, 0xA5, 0x98, 0x3C, 0x00, 183, 64, 0x00, 0xA0, 0xC4];
        let even = b.iter().step_by(2).fold(0u8, |a, x| a ^ x);
        let odd = b[1..].iter().step_by(2).fold(0u8, |a, x| a ^ x);
        b.extend([even ^ odd ^ even << 4 ^ even << 5, 0x00]);
        let r: Row = row(&hex(&b), 96).into_iter().map(|x| !x).collect();
        let d = dec(&pwm_train(&rep(r, 3), 488, 976, 500, &[], 4000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "rain_mm"),
                val(&d, "wind_dir_deg")
            ),
            (
                "wh5029",
                "3C",
                json!(18.3),
                json!(64),
                json!(7.9),
                json!(90.0)
            )
        );
        assert_eq!(val(&d, "wind_avg_m_s"), json!(3.3));
        b[10] ^= 1;
        assert!(wh5029(&rep(row(&hex(&b), 96), 3)).is_none());
    }

    #[test]
    fn rftech_examples() {
        let d = dec(&ppm_train(
            &rep(row("ad1809", 24), 3),
            500,
            2000,
            4000,
            9000,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("rftech", "AD", json!(24.9), json!(true))
        );
        let d = rftech(&rep(row("c516c5", 24), 3)).unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "battery_low"),
                val(&d, "button")
            ),
            (json!(22.5), json!(false), json!(true))
        );
        assert!(rftech(&rep(row("ad1809", 24), 2)).is_none());
        assert!(rftech(&rep(row("ad180c", 24), 3)).is_none());
    }
}
