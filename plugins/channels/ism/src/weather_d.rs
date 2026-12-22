//! Weather sensors, batch D (rare and US models): Acurite 00275RM / 00276RM, 590TX, 606TX and 896
//! rain gauge, Atech WS-308, Companion WTR001, Digitech XC-0324 / Ambient Weather FT005TH, Geevon
//! TX16-3 and TX19-1, a generic 24-bit thermometer, Hyundai WS SENZOR, Missil ML0757, the Oregon
//! Scientific RTGR328N radio-clock message, Philips AJ3650 / AJ260 and AJ7010, Thermor A6N 132TX
//! and DG950, WallarGe CLTX001, WG-PB12V1, WS2032, and on 915 MHz FSK the LaCrosse TX22U-IT /
//! TX31U-IT, LaCrosse View LTV-TH3 / TH2 / TH2i, LTV-WR1 and LTV-WSDTH01 Breeze Pro, Oregon
//! Scientific WMR500 and Sharp SPC775.
//!
//! Each decoder checks the frame's CRC, digest, sum or parity; the generic thermometer, Hyundai WS,
//! Missil ML0757 and the Acurite 896 rain gauge carry none, so they need identical repeats, their
//! constant bits and plausible readings.
//!
//! shortcut: values whose scaling the protocol facts disagree on or only guess are left out: the
//! TX22U / TX31U wind speeds, the Philips AJ7010 temperature (shown as its raw ADC value), the
//! WMR500 temperature, the LTV-WR1 rain counters, the WS2032 rain scale (shown as a tip count).
//! Alecto V4 is identify-only (no stated frame). Add them when a capture settles the scaling.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use crate::weather::{
    ANY, Row, after, crc8i, lfsr8_reflect, mc_zerobit, nrz, os_checksum, out, ppm, pwm, r1,
    reflect_nibbles, repeated, sum, take, temp12, wind,
};
use crate::weather_a::{clock, crc4, inv};
use crate::weather_fsk::crc16;
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "acurite_00275rm",
        ANY,
        None,
        Pwm(232, 420),
        Some(|p| acurite_00275rm(&inv(pwm(p, 232, 420, 632, 520)))),
    ),
    p(
        "acurite_590tx",
        ANY,
        None,
        Ppm(500, 1500),
        Some(|p| acurite_590tx(&ppm(p, 500, 1500))),
    ),
    p(
        "acurite_606tx",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| acurite_606tx(&ppm(p, 2000, 4000))),
    ),
    p(
        "acurite_896",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| acurite_896(&ppm(p, 1000, 2000))),
    ),
    p("atech_ws308", ANY, None, Any, Some(atech_ws308)),
    p(
        "companion_wtr001",
        ANY,
        None,
        Pwm(732, 2196),
        Some(|p| companion_wtr001(&inv(pwm_sync(p, 732, 2196, 1464, 4000)))),
    ),
    p(
        "digitech_xc0324",
        ANY,
        None,
        Ppm(520, 1000),
        Some(|p| digitech_xc0324(&ppm(p, 520, 1000))),
    ),
    p(
        "geevon_tx16",
        ANY,
        None,
        Pwm(250, 500),
        Some(|p| geevon(&inv(pwm(p, 250, 500, 750, 625)), false)),
    ),
    p(
        "geevon_tx19",
        ANY,
        None,
        Pwm(250, 500),
        Some(|p| geevon(&inv(pwm(p, 250, 500, 750, 625)), true)),
    ),
    // `generic_temperature` routes from `weather_b`, ahead of RF-tech.
    // 23 rows of 24 bits: longer than `ANY` allows.
    p(
        "hyundai_ws",
        &[(20, 1400)],
        None,
        Ppm(1000, 2000),
        Some(|p| hyundai_ws(&ppm(p, 1000, 2000))),
    ),
    p(
        "missil_ml0757",
        ANY,
        None,
        Ppm(975, 1950),
        Some(|p| missil_ml0757(&ppm(p, 975, 1950))),
    ),
    p(
        "oregon_clock",
        ANY,
        None,
        Any,
        Some(|p| oregon_clock(&mc_zerobit(p, 440, 2400))),
    ),
    p(
        "philips_aj3650",
        ANY,
        None,
        Pwm(2000, 6000),
        Some(|p| philips_aj3650(&inv(pwm(p, 2000, 6000, 0, 10_000)))),
    ),
    p(
        "philips_aj7010",
        ANY,
        None,
        Pwm(2000, 6000),
        Some(|p| philips_aj7010(&inv(pwm_sync(p, 2000, 6000, 1000, 10_000)))),
    ),
    p(
        "thermor_a6n_132tx",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| thermor_a6n_132tx(&ppm(p, 1000, 2000))),
    ),
    p(
        "thermor_dg950",
        ANY,
        None,
        Pwm(680, 2100),
        Some(|p| thermor_dg950(&pwm_sync(p, 680, 2100, 1438, 3000))),
    ),
    p(
        "wallarge_cltx001",
        ANY,
        None,
        Pwm(250, 500),
        Some(|p| wallarge_cltx001(&inv(pwm(p, 250, 500, 0, 650)))),
    ),
    p(
        "wg_pb12v1",
        ANY,
        None,
        Pwm(564, 1476),
        Some(|p| wg_pb12v1(&pwm(p, 564, 1476, 0, 2000))),
    ),
    p(
        "ws2032",
        ANY,
        None,
        Pwm(500, 1000),
        Some(|p| ws2032(&inv(pwm(p, 500, 1000, 0, 750)))),
    ),
    // 915 MHz FSK.
    p(
        "lacrosse_tx22u",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_tx22u(&nrz(p, 116.0))),
    ),
    p(
        "lacrosse_th",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_th(&nrz(p, 104.0))),
    ),
    p(
        "lacrosse_wr1",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_wr1(&nrz(p, 104.0), false)),
    ),
    p(
        "lacrosse_breezepro",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_wr1(&nrz(p, 107.0), true)),
    ),
    p(
        "oregon_wmr500",
        ANY,
        None,
        Any,
        Some(|p| oregon_wmr500(&nrz(p, 26.0))),
    ),
    // shortcut: only the polarity where the higher tone is the mark; add the other if a capture needs it.
    p(
        "sharp_spc775",
        ANY,
        None,
        Pwm(225, 425),
        Some(|p| sharp_spc775(&inv(pwm(p, 225, 425, 0, 2900)))),
    ),
    // Identify only (see the shortcut note at the top).
    p("alecto_v4", &[(74, 78)], None, Any, None),
];

// ---------------------------------------------------------------------------------------------
// Helpers

/// OOK PWM with a sync mark between the bit marks: each mark reads as the nearest of `short` (1),
/// `long` (0) and `sync`; a sync mark, a mark more than a third off, or a gap over `gap_limit`
/// ends the row.
fn pwm_sync(p: &[u32], short: u32, long: u32, sync: u32, gap_limit: u32) -> Vec<Row> {
    let mut rows = vec![Row::new()];
    for &[m, g] in p.as_chunks::<2>().0 {
        let near = [short, long, sync]
            .into_iter()
            .min_by_key(|&x| m.abs_diff(x))
            .unwrap();
        if near != sync && m.abs_diff(near) * 3 <= near {
            rows.last_mut().unwrap().push(near == short);
        } else {
            rows.push(Row::new());
        }
        if g > gap_limit {
            rows.push(Row::new());
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// LFSR digest, data MSB first, key shifted right (the 8-bit form of `weather::lfsr16`).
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

/// CRC-16, LSB first (reflected), no final xor.
fn crc16_lsb(data: &[u8], poly: u16, init: u16) -> u16 {
    data.iter().fold(init, |mut c, &b| {
        c ^= b as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ poly } else { c >> 1 };
        }
        c
    })
}

fn xor(b: &[u8]) -> u8 {
    b.iter().fold(0, |a, x| a ^ x)
}

fn odd(x: u8) -> bool {
    x.count_ones() % 2 == 1
}

/// The first row of exactly `bits` bits that occurs at least `n` times.
fn rows_of(rows: &[Row], n: usize, bits: usize) -> Option<&Row> {
    repeated(rows, n, bits).filter(|r| r.len() == bits)
}

// ---------------------------------------------------------------------------------------------
// 433 MHz OOK

/// Acurite 00275RM / 00276RM room monitor: PWM 232 / 420 µs (inverted: long = 1) after a 632 µs
/// sync, three 88-bit rows, CRC-16 LSB first (poly 0xB2, init 0xD0) over all 11 bytes = 0. `II II
/// BM II TT TP HH HW WW HH ..`: ID 24 (bytes 0, 1, 3), battery ok b2.6, model b2.0, temperature
/// 12 b (0.1 °C + 100), probe P (1 water, 2 soil temperature, 3 temperature + humidity).
fn acurite_00275rm(rows: &[Row]) -> Option<Decoded> {
    let r88: Vec<&Row> = rows.iter().filter(|r| r.len() == 88).collect();
    // Three repeats vote bit by bit when none of them is clean.
    let vote: Option<Row> = (r88.len() == 3).then(|| {
        (0..88)
            .map(|i| r88.iter().filter(|r| r[i]).count() >= 2)
            .collect()
    });
    r88.into_iter().chain(vote.as_ref()).find_map(|r| {
        let b = take(r, 0, 11);
        if crc16_lsb(&b, 0xB2, 0xD0) != 0 || b.iter().all(|&x| x == 0) {
            return None;
        }
        let id = format!("{:02X}{:02X}{:02X}", b[0], b[1], b[3]);
        let t = (((b[4] as i32) << 4 | (b[5] >> 4) as i32) - 1000) as f64 / 10.0;
        let hum = ((b[6] & 0x1F) << 2 | b[7] >> 6) as i32;
        let pt = (((b[7] & 0xF) as i32) << 8 | b[8] as i32) - 1000;
        let model = if b[2] & 1 == 1 { "00275RM" } else { "00276RM" };
        let d = out(
            "acurite_00275rm",
            id,
            Some(t),
            Some(hum),
            Some(b[2] & 0x40 == 0),
        )
        .value("model", json!(model));
        Some(match b[5] & 3 {
            1 => d.value("water", json!(b[7] & 0xF == 0xF)),
            2 => d.value("temperature2_c", r1(pt as f64 / 10.0)),
            3 => d
                .value("temperature2_c", r1(pt as f64 / 10.0))
                .value("humidity2", json!(b[9] & 0x7F)),
            _ => d,
        })
    })
}

/// Acurite 590TX: PPM 500 / 1500 µs, a 25-bit row sent at least three times, odd parity over its
/// first 10 bits. `IIIIIIIB PPCCVVVV VVVVVVVV x`: ID, battery ok, channel; a value of 0–100 is
/// humidity, any other the temperature in 0.1 °C + 50 °C.
fn acurite_590tx(rows: &[Row]) -> Option<Decoded> {
    let b = take(rows_of(rows, 3, 25)?, 0, 3);
    if b == [0; 3] || !odd(b[0] ^ b[1] >> 6) {
        return None;
    }
    let v = (((b[1] as i16) << 12 | (b[2] as i16) << 4) >> 4) as i32;
    let d = Decoded::new("acurite_590tx", format!("{:02X}", b[0] & 0xFE))
        .channel(b[1] >> 4 & 3)
        .value("battery_low", json!(b[0] & 1 == 0));
    Some(if (0..=100).contains(&v) {
        d.value("humidity", json!(v))
    } else {
        d.value("temperature_c", r1((v - 500) as f64 / 10.0))
    })
}

/// Acurite 606TX: PPM 2000 / 4000 µs, a 32-bit row sent six times, `II BxTT TT DD`: ID, battery
/// ok, temperature 12 b signed (0.1 °C), LFSR digest (0x98, key 0xF1) of the first three bytes.
fn acurite_606tx(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 32).filter(|r| r.len() <= 33)?;
    let b = take(r, 0, 5);
    if b[4] != 0 || b[..4] == [0; 4] || lfsr8(&b[..3], 0x98, 0xF1) != b[3] {
        return None;
    }
    let t = temp12(&b);
    (-40.0..=70.0).contains(&t).then(|| {
        out(
            "acurite_606tx",
            format!("{:02X}", b[0]),
            Some(t),
            None,
            Some(b[1] & 0x80 == 0),
        )
    })
}

/// Acurite 896 rain gauge: PPM 1000 / 2000 µs, 24-bit rows sent about 16 times, `II xR RR`: ID and
/// a 12-bit count of 0.5 mm bucket tips. No check: at least 12 rows, three identical, and
/// fewer than 20 (Hyundai WS sends 23 rows of the same shape).
fn acurite_896(rows: &[Row]) -> Option<Decoded> {
    if !(12..20).contains(&rows.len()) {
        return None;
    }
    let r = repeated(rows, 3, 24).filter(|r| r.len() <= 40)?;
    let b = take(r, 0, 5);
    if b[..3].contains(&0) || b[3] != 0 || b[4] != 0 {
        return None;
    }
    let tips = ((b[1] & 0xF) as u32) << 8 | b[2] as u32;
    Some(
        Decoded::new("acurite_896", format!("{:02X}", b[0]))
            .value("rain_mm", r1(tips as f64 * 0.5)),
    )
}

/// Atech WS-308: return-to-zero pulses of about 1600 µs in an 1832 µs bit time; one pulse then an
/// empty bit time is 0, three pulses then an empty bit time is 1. 28 bits after a preamble row:
/// `0C | xxSx | BCD tens, units, tenths (°C) | nibble XOR`, all seven nibbles XOR to 0.
fn atech_ws308(p: &[u32]) -> Option<Decoded> {
    let (mut rows, mut n) = (vec![Row::new()], 0);
    for &[m, g] in p.as_chunks::<2>().0 {
        if !(1100..=2100).contains(&m) {
            rows.push(Row::new());
            n = 0;
            continue;
        }
        n += 1;
        if g < 1000 {
            continue;
        }
        if g <= 2800 && (n == 1 || n == 3) {
            rows.last_mut().unwrap().push(n == 3);
        } else {
            rows.push(Row::new());
        }
        n = 0;
    }
    rows.iter()
        .filter(|r| (28..=29).contains(&r.len()))
        .find_map(|r| {
            let b = take(r, 0, 4);
            let x = xor(&b[..3]) ^ b[3] & 0xF0;
            let d = [b[1] & 0xF, b[2] >> 4, b[2] & 0xF];
            if x >> 4 != x & 0xF || d.iter().any(|&v| v > 9) {
                return None;
            }
            let t = (d[0] as f64 * 100.0 + d[1] as f64 * 10.0 + d[2] as f64) / 10.0;
            let t = if b[1] & 0x20 != 0 { -t } else { t };
            Some(out(
                "atech_ws308",
                format!("{:02X}", b[0]),
                Some(t),
                None,
                None,
            ))
        })
}

/// Companion WTR001: PWM 732 / 2196 µs in a 2928 µs period (inverted: long = 1), five 14-bit
/// packets between 1464 µs syncs, odd parity over all 14 bits, bit 5 always 0. Tenths = bits 4…0
/// − 10, whole degrees = bits 12, 7, 6, 11, 10, 9, 8; temperature = whole + tenths − 41 °C. No ID.
fn companion_wtr001(rows: &[Row]) -> Option<Decoded> {
    let r = rows_of(rows, 3, 14)?;
    let at = |i: &[usize]| i.iter().fold(0, |a, &k| a << 1 | r[k] as i32);
    let tenths = at(&[4, 3, 2, 1, 0]) - 10;
    let whole = at(&[12, 7, 6, 11, 10, 9, 8]);
    if r[5] || r.iter().filter(|&&x| x).count() % 2 == 0 || !(0..=9).contains(&tenths) {
        return None;
    }
    (11..=111).contains(&whole).then(|| {
        let t = whole as f64 + tenths as f64 / 10.0 - 41.0;
        out("companion_wtr001", "-".into(), Some(t), None, None)
    })
}

/// Digitech XC-0324 / Ambient Weather FT005TH: PPM 520 / 1000 µs gaps, the 48-bit message three
/// times in one row. `5F II TT xT HH XX`: preamble, ID, temperature 12 b LSB first (0.1 °C + 40),
/// humidity LSB first; all six bytes XOR to 0.
fn digitech_xc0324(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        (0..(r.len() + 1).saturating_sub(48)).find_map(|i| {
            let b = take(r, i, 6);
            if b[0] != 0x5F || xor(&b) != 0 {
                return None;
            }
            let raw = ((b[3].reverse_bits() & 0xF) as i32) << 8 | b[2].reverse_bits() as i32;
            let t = (raw - 400) as f64 / 10.0;
            let h = b[4].reverse_bits() as i32;
            (h <= 100 && (-40.0..=70.0).contains(&t)).then(|| {
                out(
                    "digitech_xc0324",
                    format!("{:02X}", b[1]),
                    Some(t),
                    Some(h),
                    None,
                )
            })
        })
    })
}

/// Geevon TX16-3 and TX19-1: PWM 250 / 500 µs (inverted: long = 1) after 750 µs syncs, 73-bit
/// rows `II BxCC.... TT T0 HH AA 55 AA KK`: battery low, channel, temperature 12 b (0.1 °C + 50),
/// humidity. TX16-3: CRC-8 (0x31, init 0x7B) over all 9 bytes = 0; TX19-1: LFSR digest (0x98, key
/// 0x25) of the first 8 bytes, taken last to first, in byte 8.
fn geevon(rows: &[Row], tx19: bool) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 73).find_map(|r| {
        let b = take(r, 0, 9);
        let ok = if tx19 {
            lfsr8(
                &b[..8].iter().rev().copied().collect::<Vec<_>>(),
                0x98,
                0x25,
            ) == b[8]
        } else {
            crc8i(&b, 0x31, 0x7B) == 0
        };
        if b[5..8] != [0xAA, 0x55, 0xAA] || !ok {
            return None;
        }
        let t = (((b[2] as i32) << 4 | (b[3] >> 4) as i32) - 500) as f64 / 10.0;
        let name = if tx19 { "geevon_tx19" } else { "geevon_tx16" };
        Some(
            out(
                name,
                format!("{:02X}", b[0]),
                Some(t),
                Some(b[4] as i32),
                Some(b[1] & 0x80 != 0),
            )
            .channel((b[1] >> 4 & 3) + 1),
        )
    })
}

/// Generic thermometer: PPM 2000 / 4000 µs, ten 24-bit rows `II BBTTTTTT TTTTTTTT` (ID, two
/// unknown bits, temperature 14 b of which the top 12 are used, signed, 0.1 °C). No check: nine
/// 24-bit rows, five identical, not all 0 or all 1, a plausible temperature.
pub(crate) fn generic_temperature(rows: &[Row]) -> Option<Decoded> {
    if rows.iter().filter(|r| r.len() == 24).count() < 9 {
        return None;
    }
    let b = take(rows_of(rows, 5, 24)?, 0, 3);
    if b == [0; 3] || b == [0xFF; 3] {
        return None;
    }
    let t = ((((b[1] & 0x3F) as i16) << 10 | (b[2] as i16) << 2) >> 4) as f64 / 10.0;
    (-40.0..=70.0).contains(&t).then(|| {
        out(
            "generic_temperature",
            format!("{:02X}", b[0]),
            Some(t),
            None,
            None,
        )
    })
}

/// Hyundai WS SENZOR: PPM 1000 / 2000 µs, a 24-bit row sent 23 times, `TTTTTTTT TTTTBSCC IIIIIIII`:
/// temperature 12 b signed (0.1 °C), battery ok, startup, channel, ID. No check: 20 rows or more
/// (see `acurite_896`), four identical, not all 0 or all 1.
fn hyundai_ws(rows: &[Row]) -> Option<Decoded> {
    if rows.len() < 20 {
        return None;
    }
    let b = take(rows_of(rows, 4, 24)?, 0, 3);
    if b == [0; 3] || b == [0xFF; 3] {
        return None;
    }
    let t = (((b[0] as i16) << 8 | (b[1] & 0xF0) as i16) >> 4) as f64 / 10.0;
    (-40.0..=70.0).contains(&t).then(|| {
        out(
            "hyundai_ws",
            format!("{:02X}", b[2]),
            Some(t),
            None,
            Some(b[1] & 8 == 0),
        )
        .channel((b[1] & 3) + 1)
    })
}

/// Missil ML0757: PPM 975 / 1950 µs, 40-bit rows sent nine times, `II BxxxxRxx FFF GG F`: ID,
/// battery low, R = rain/wind message; field 12 b is the temperature (signed, 0.1 °C) or the rain
/// count (0.45 mm); field 8 b the wind (00 = 0, 80 = 1.4, C0 = 2.8, else (v + 2) × 1.4 km/h).
/// No check: five identical rows ending in the constant nibble F.
fn missil_ml0757(rows: &[Row]) -> Option<Decoded> {
    let b = take(rows_of(rows, 5, 40)?, 0, 5);
    if b[4] & 0xF != 0xF {
        return None;
    }
    let f12 = (b[2] as i32) << 4 | (b[3] >> 4) as i32;
    let f8 = (b[3] & 0xF) << 4 | b[4] >> 4;
    let d = out(
        "missil_ml0757",
        format!("{:02X}", b[0]),
        None,
        None,
        Some(b[1] & 0x80 != 0),
    );
    if b[1] & 4 == 0 {
        let t = temp12(&[0, (f12 >> 8) as u8, f12 as u8]);
        return (-40.0..=70.0)
            .contains(&t)
            .then(|| d.value("temperature_c", r1(t)));
    }
    let kmh = match f8 {
        0 => 0.0,
        0x80 => 1.4,
        0xC0 => 2.8,
        v => (v as f64 + 2.0) * 1.4,
    };
    Some(wind(
        d.value("rain_mm", r1(f12 as f64 * 0.45)),
        Some(kmh / 3.6),
        None,
        None,
    ))
}

/// Oregon Scientific RTGR328N radio-clock message (v2.1 framing as in `weather::oregon`, sensor
/// ID 8CE3 or 8AE3, 100 bits, nibble sum over 21 nibbles): channel, rolling ID, battery, BCD
/// seconds, minutes, hours, day, month and year.
fn oregon_clock(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let b = take(r, 0, 7);
        if b[1] != b[2] || (b[1] != 0x55 && b[1] != 0xAA) {
            return None;
        }
        let sync = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
        let k = (0..8).find(|&i| {
            let m = sync & (0xFFFF_0000 >> i);
            m == 0x5599_0000 >> i || m == 0xAA99_0000 >> i
        })?;
        let bits: Row = r
            .get(k + 40..)?
            .as_chunks::<2>()
            .0
            .iter()
            .take_while(|c| c[0] != c[1])
            .take(101)
            .map(|c| c[1])
            .collect();
        let mut m = take(&bits, 0, 13);
        reflect_nibbles(&mut m);
        let sid = (m[0] as u16) << 8 | m[1] as u16;
        if bits.len() != 100 || !(sid == 0x8CE3 || sid == 0x8AE3) || !os_checksum(&m, 21) {
            return None;
        }
        let bcd = |x: u8| {
            ((x & 0xF) <= 9 && (x >> 4) <= 9).then_some((x & 0xF) as i32 * 10 + (x >> 4) as i32)
        };
        let (s, mi, h, day, y) = (bcd(m[4])?, bcd(m[5])?, bcd(m[6])?, bcd(m[7])?, bcd(m[9])?);
        let mo = (m[8] >> 4) as i32;
        if s > 59 || mi > 59 || h > 23 || !(1..=31).contains(&day) || !(1..=12).contains(&mo) {
            return None;
        }
        let ch = match m[2] >> 4 {
            4 => 3,
            c => c,
        };
        Some(
            Decoded::new(
                "oregon_clock",
                format!("{:02X}", (m[2] & 0xF) | (m[3] & 0xF0)),
            )
            .channel(ch)
            .value("model", json!("RTGR328N"))
            .value("battery_low", json!(m[3] >> 2 & 1 == 1))
            .value("radio_clock", clock(y, mo, day, h, mi, s)),
        )
    })
}

/// Philips AJ3650 / AJ260: PWM 2000 / 6000 µs (inverted: long = 1), three 32-bit packets 29 ms
/// apart, each after a 0000 nibble (the first after two). `0001CCCC TTTTTTTT TT000000 0B0?KKKK`:
/// channel code (0 = 2, 2 = 1, 4 = 3), temperature 10 b (0.1 °C + 50), battery low, CRC-4 (poly 9,
/// init 1) over the 4 bytes = 0.
fn philips_aj3650(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| r.len() == 36 || r.len() == 40)
        .find_map(|r| {
            let (lead, pk) = r.split_at(r.len() - 32);
            let b = take(pk, 0, 4);
            let ch = match b[0] & 0xF {
                0 => 2,
                2 => 1,
                4 => 3,
                _ => return None,
            };
            if lead.contains(&true)
                || b[0] >> 4 != 1
                || b[2] & 0x3F != 0
                || b[3] & 0xA0 != 0
                || crc4(&b, 9, 1) != 0
            {
                return None;
            }
            let t = (((b[1] as i32) << 2 | (b[2] >> 6) as i32) - 500) as f64 / 10.0;
            Some(
                out(
                    "philips_aj3650",
                    ch.to_string(),
                    Some(t),
                    None,
                    Some(b[3] & 0x40 != 0),
                )
                .channel(ch),
            )
        })
}

/// Philips AJ7010: three 1000 µs syncs, then 40 bits PWM 2000 / 6000 µs (inverted: long = 1),
/// sent three times: `00 CC tt TT XX`, channel code 5A = 1, 45 = 2, 36 = 3; all five bytes XOR to
/// 0, or (every other packet) the first three XOR to byte 4. The 14-bit ADC value's conversion
/// to °C is not known, so it is shown raw.
fn philips_aj7010(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 40).find_map(|r| {
        let b = take(r, 0, 5);
        let ch = match b[1] {
            0x5A => 1,
            0x45 => 2,
            0x36 => 3,
            _ => return None,
        };
        if b[0] != 0 || (xor(&b) != 0 && xor(&b[..3]) != b[4]) {
            return None;
        }
        let raw = ((b[3] & 0x3F) as u16) << 8 | b[2] as u16;
        Some(
            Decoded::new("philips_aj7010", ch.to_string())
                .channel(ch)
                .value("temperature_raw", json!(raw)),
        )
    })
}

/// Thermor A6N 132TX: PPM 1000 / 2000 µs, a 32-bit row sent 11 times (five identical needed):
/// `IIIICC.. TTTTTTTT TTTTTTTT KKKKKKKK`, temperature 16 b in 0.1 °C. Check: low nibble = sum of
/// the low nibbles; high nibble for ID 4 = (sum of high nibbles + carry) & 1, for other IDs the
/// parity of the low nibbles of bytes 0–1 and of byte 2, then (2 + high sum & 1) ^ carry.
fn thermor_a6n_132tx(rows: &[Row]) -> Option<Decoded> {
    if rows.len() < 5 {
        return None;
    }
    let b = take(rows_of(rows, 5, 32)?, 0, 4);
    let raw = (b[1] as u16) << 8 | b[2] as u16;
    let lo: u8 = b[..3].iter().map(|x| x & 0xF).sum();
    let hi: u8 = b[..3].iter().map(|x| x >> 4).sum();
    let (carry, id) = (lo >> 4, b[0] >> 4);
    let want_hi = if id == 4 {
        (hi + carry) & 1
    } else {
        ((odd(b[0] & 0xF) ^ odd(b[1] & 0xF) ^ odd(b[2])) as u8) << 3 | ((2 + (hi & 1)) ^ carry)
    };
    (raw <= 2500 && lo & 0xF == b[3] & 0xF && b[3] >> 4 == want_hi).then(|| {
        out(
            "thermor_a6n_132tx",
            id.to_string(),
            Some(raw as f64 / 10.0),
            None,
            None,
        )
        .channel(b[0] >> 2 & 3)
    })
}

/// Wind direction per code, degrees.
const DG950_DIR: [u16; 16] = [
    157, 45, 135, 67, 180, 22, 112, 90, 225, 337, 247, 315, 202, 0, 270, 292,
];

/// Thermor DG950: 96 sync marks of 1438 µs, then 13 rows of a 0 start bit and 8 bits, PWM 680 /
/// 2100 µs, bytes LSB first. `~ID | T | ~R | K | D D | ~W ~W ~C | ~S | t | . | ~R+7`: temperature T
/// − 195 + (t − 245) / 10 °C with T + t + 1 = K; rain rate ~R in 0.1 mm/h, repeated + 7 in byte
/// 12; wind direction code twice (FF = none); wind raw ~W (16 b) and coefficient ~C, ~S = their
/// sum. Pairing: ID FF and the new ID in most bytes.
fn thermor_dg950(rows: &[Row]) -> Option<Decoded> {
    if rows.len() != 13 || rows.iter().any(|r| r.len() != 9 || r[0]) {
        return None;
    }
    let b: Vec<u8> = rows
        .iter()
        .map(|r| take(r, 1, 1)[0].reverse_bits())
        .collect();
    if b[0] == 0xFF && [2, 4, 5, 6, 7, 8, 10].iter().all(|&i| b[i] == b[1]) {
        return Some(Decoded::new("thermor_dg950", format!("{:02X}", !b[1])).cmd("pairing"));
    }
    let rain = !b[2] as i32;
    let dir_ok = b[4] == b[5] || b[4] == 0xFF || b[5] == 0xFF;
    let wsum = (!b[6]).wrapping_add(!b[7]).wrapping_add(!b[8]);
    if (b[1] as u16 + b[10] as u16) % 256 + 1 != b[3] as u16
        || rain != !b[12] as i32 - 7
        || !dir_ok
        || wsum != !b[9]
    {
        return None;
    }
    let t = b[1] as f64 - 195.0 + (b[10] as f64 - 245.0) / 10.0;
    let dir = (b[4] != 0xFF && b[5] != 0xFF).then(|| DG950_DIR[(b[4] & 0xF) as usize] as f64);
    let avg = (b[8] != 0xFF).then(|| {
        let raw = (!b[6]) as f64 + (!b[7]) as f64 * 256.0;
        let ratio = if raw < 256.0 {
            0.155 - raw * 0.0001746
        } else {
            0.11
        };
        (ratio * (raw - (!b[8]) as f64 + 45.0)).max(0.0) / 3.6
    });
    let d = out(
        "thermor_dg950",
        format!("{:02X}", !b[0]),
        Some(t),
        None,
        None,
    )
    .value("rain_rate_mm_h", r1(rain as f64 / 10.0));
    Some(wind(d, avg, None, dir))
}

/// WallarGe CLTX001: PWM 250 / 500 µs (inverted: long = 1), 56-bit rows sent five times: `IIII 00
/// BMCCTTTT TTTTTTTT PPPPP000 SS`: ID 16 b, battery low, test mode, channel A–D, temperature 12 b
/// signed (0.1 °C); bit 7−n of P = 1 when byte n has even parity, S = sum of bytes 0–4.
fn wallarge_cltx001(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 56).find_map(|r| {
        let b = take(r, 0, 7);
        let par = (0..5).all(|n| (b[5] >> (7 - n) & 1 == 1) != odd(b[n]));
        if sum(&b[..5]) != b[6] || b[5] & 7 != 0 || !par {
            return None;
        }
        let ch = ["A", "B", "C", "D"][(b[3] >> 4 & 3) as usize];
        Some(
            out(
                "wallarge_cltx001",
                format!("{:02X}{:02X}", b[0], b[1]),
                Some(temp12(&b[2..])),
                None,
                Some(b[3] & 0x80 != 0),
            )
            .channel(ch),
        )
    })
}

/// WG-PB12V1 probe (a Fine Offset WH2 relative): PWM 564 / 1476 µs, `FF 3T TT xI FF KK`:
/// temperature 12 b (0.1 °C + 40), ID 5 b, humidity always FF, CRC-8 (0x31) of bytes 1–4.
fn wg_pb12v1(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() >= 48).find_map(|r| {
        let b = take(r, 0, 6);
        if b[0] != 0xFF || b[1] >> 4 != 3 || b[4] != 0xFF || crc8(&b[1..5], 0x31) != b[5] {
            return None;
        }
        let t = ((((b[1] & 0xF) as i32) << 8 | b[2] as i32) - 400) as f64 / 10.0;
        Some(out(
            "wg_pb12v1",
            format!("{:02X}", b[3] & 0x1F),
            Some(t),
            None,
            None,
        ))
    })
}

/// WS2032 (Fine Offset): PWM 500 / 1000 µs (inverted), 113-bit rows sent at least twice; after
/// the preamble F5: `II II FB DT TT HH AA GG RR RR RR SS KK`: ID, battery low, wind direction
/// × 22.5°, temperature sign + 11 b (0.1 °C), humidity, wind average and gust × 0.43 m/s, a 24-bit
/// rain tip count; S = sum of bytes 0–11, CRC-8 (0x31) over all 14 = 0.
fn ws2032(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 112)?;
    let at = after(r, &[0xF5], 8)? - 8;
    let b = take(r, at, 14);
    if at + 112 > r.len() || b[..12] == [0; 12] || sum(&b[..12]) != b[12] || crc8(&b, 0x31) != 0 {
        return None;
    }
    let t = (((b[4] & 7) as i32) << 8 | b[5] as i32) as f64 / 10.0;
    let t = if b[4] & 8 != 0 { -t } else { t };
    let d = out(
        "ws2032",
        format!("{:02X}{:02X}", b[1], b[2]),
        Some(t),
        Some(b[6] as i32),
        Some(b[3] & 1 != 0),
    )
    .value(
        "rain_count",
        json!((b[9] as u32) << 16 | (b[10] as u32) << 8 | b[11] as u32),
    );
    Some(wind(
        d,
        Some(b[7] as f64 * 0.43),
        Some(b[8] as f64 * 0.43),
        Some((b[4] >> 4) as f64 * 22.5),
    ))
}

// ---------------------------------------------------------------------------------------------
// 915 MHz FSK

/// LaCrosse TX22U-IT (WS-1611-IT) and TX31U-IT (WS-1910TWC-IT): NRZ at 116 µs (an OOK variant at
/// 120 µs, inverted), after AAAA 2DD4: `II | xNBx xCCC | n × (type 4 b + 12 b) | CRC-8 (0x31)` with
/// n = C quartets: 0 temperature BCD (0.1 °C + 40), 1 humidity BCD, 2 rain count × 0.518 mm,
/// 3 wind direction × 22.5° (+ speed), 4 gust. N = no wind/rain sensor, B = battery low.
fn lacrosse_tx22u(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xAA, 0x2D, 0xD4], 32)?;
        let b = take(r, at, 13);
        let n = (b[1] & 7) as usize;
        if !(1..=5).contains(&n)
            || at + 8 * (3 + 2 * n) > r.len() + 8
            || crc8(&b[..2 + 2 * n], 0x31) != b[2 + 2 * n]
        {
            return None;
        }
        let ext = b[1] & 0x10 == 0;
        let mut d = Decoded::new("lacrosse_tx22u", format!("{:02X}", b[0]))
            .value("battery_low", json!(b[1] & 8 != 0));
        for q in b[2..2 + 2 * n].chunks(2) {
            let v = ((q[0] & 0xF) as u32) << 8 | q[1] as u32;
            let dig = [q[0] & 0xF, q[1] >> 4, q[1] & 0xF];
            let bcd = dig
                .iter()
                .all(|&x| x <= 9)
                .then(|| dig.iter().fold(0, |a, &x| a * 10 + x as i32));
            d = match q[0] >> 4 {
                0 => d.value("temperature_c", r1((bcd? - 400) as f64 / 10.0)),
                1 => d.value("humidity", json!(bcd?)),
                2 if ext => d.value("rain_mm", r1(v as f64 * 0.518)),
                3 if ext => wind(d, None, None, Some((q[0] & 0xF) as f64 * 22.5)),
                2..=4 => d,
                _ => return None,
            };
        }
        Some(d)
    })
}

/// LaCrosse View LTV-TH3 (104 µs), LTV-TH2 / TH2i (107 µs): after D2AA 2DD4, `ID24 | BRxx SSSx |
/// TTT HHH | CRC-8`: battery low, retransmit, sequence, temperature 12 b (0.1 °C + 40), humidity
/// 12 b; CRC-8 (0x31) over the 8 bytes = 0 with init 00 (TH3), AC (TH2) or B2 (TH2i).
fn lacrosse_th(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xD2, 0xAA, 0x2D, 0xD4], 32)?;
        let b = take(r, at, 8);
        if at + 64 > r.len() + 8
            || ![0, 0xAC, 0xB2].iter().any(|&i| crc8i(&b, 0x31, i) == 0)
            || b[..3] == [0; 3]
        {
            return None;
        }
        let t = (((b[4] as i32) << 4 | (b[5] >> 4) as i32) - 400) as f64 / 10.0;
        let h = ((b[5] & 0xF) as i32) << 8 | b[6] as i32;
        (h <= 100 && (-50.0..=70.0).contains(&t)).then(|| {
            out(
                "lacrosse_th",
                format!("{:02X}{:02X}{:02X}", b[0], b[1], b[2]),
                Some(t),
                Some(h),
                Some(b[3] & 0x80 != 0),
            )
        })
    })
}

/// LaCrosse View LTV-WR1 wind/rain and LTV-WSDTH01 Breeze Pro (NRZ 104 / 107 µs): after D2AA 2DD4,
/// 11 bytes `ID24 | xxxx SSSx | …` and a CRC-8 (0x31) over all 11 = 0. WR1: wind 12 b (0.1 km/h),
/// direction 12 b, two rain counters (meaning unknown); Breeze Pro: temperature 12 b (0.1 °C + 40),
/// humidity 12 b, then wind and direction. Same frame shape: the WR1 sends under 200 line bits,
/// the Breeze Pro (longer warm-up and trailer) more.
fn lacrosse_wr1(rows: &[Row], breeze: bool) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (r.len() >= 200) == breeze)
        .find_map(|r| {
            let at = after(r, &[0xD2, 0xAA, 0x2D, 0xD4], 32)?;
            let b = take(r, at, 11);
            if at + 88 > r.len() + 8 || crc8(&b, 0x31) != 0 || b[..3] == [0; 3] {
                return None;
            }
            let x12 = |i: usize| {
                (
                    (b[i] as i32) << 4 | (b[i + 1] >> 4) as i32,
                    ((b[i + 1] & 0xF) as i32) << 8 | b[i + 2] as i32,
                )
            };
            let id = format!("{:02X}{:02X}{:02X}", b[0], b[1], b[2]);
            let (spd, dir, d) = if breeze {
                let (t, h) = x12(4);
                let t = (t - 400) as f64 / 10.0;
                if h > 100 || !(-40.0..=70.0).contains(&t) {
                    return None;
                }
                let (s, dir) = x12(7);
                (
                    s,
                    dir,
                    out("lacrosse_breezepro", id, Some(t), Some(h), None),
                )
            } else {
                let (s, dir) = x12(4);
                (s, dir, Decoded::new("lacrosse_wr1", id))
            };
            (spd <= 2000 && dir <= 360)
                .then(|| wind(d, Some(spd as f64 / 36.0), None, Some(dir as f64)))
        })
}

/// Oregon Scientific WMR500: NRZ at 26 µs; after 55 2C 6E 2C 6E (inverted levels), `LEN FE TY 25 1D
/// F9 DD DF ID16 …` with LEN 14 (17 bytes, CRC-16 0x8005 init 4ED0) or 25 (28 bytes, init 1A4C) in
/// the last two. The long message holds the humidity (208 − byte 16).
fn oregon_wmr500(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0x55, 0x2C, 0x6E, 0x2C, 0x6E], 40)?;
        let b = take(r, at, 28);
        let (n, init) = match b[0] {
            14 => (17, 0x4ED0),
            25 => (28, 0x1A4C),
            _ => return None,
        };
        let crc = (b[n - 2] as u16) << 8 | b[n - 1] as u16;
        if at + 8 * n > r.len() + 8
            || b[1] != 0xFE
            || b[3..8] != [0x25, 0x1D, 0xF9, 0xDD, 0xDF]
            || crc16(&b[..n - 2], 0x8005, init) != crc
        {
            return None;
        }
        let d = Decoded::new("oregon_wmr500", format!("{:02X}{:02X}", b[8], b[9]));
        let h = 208 - b[16] as i32;
        match n {
            28 if (0..=100).contains(&h) => Some(d.value("humidity", json!(h))),
            28 => None,
            _ => Some(d),
        }
    })
}

/// Sharp SPC775 (917.2 MHz): FSK PWM 225 / 425 µs in a 725 µs symbol (inverted: long = 1), three
/// 48-bit rows `A5 II BxxxTTTT TTTTTTTT HH KK`: ID, battery low, temperature 12 b signed (0.1 °C),
/// humidity; K = reflected LFSR digest (0x31, key 0x31) of the XOR of bytes 0–4.
fn sharp_spc775(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 48)?;
    let at = after(r, &[0xA5], 8)? - 8;
    let b = take(r, at, 6);
    if at + 48 > r.len() || lfsr8_reflect(&[xor(&b[..5])], 0x31, 0x31) != b[5] || b[4] > 100 {
        return None;
    }
    Some(out(
        "sharp_spc775",
        format!("{:02X}", b[1]),
        Some(temp12(&b[1..])),
        Some(b[4] as i32),
        Some(b[2] & 0x80 != 0),
    ))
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

    fn bits(b: &[u8]) -> Row {
        b.iter()
            .flat_map(|x| (0..8).rev().map(move |i| x >> i & 1 == 1))
            .collect()
    }

    fn not(r: &[bool]) -> Row {
        r.iter().map(|x| !x).collect()
    }

    /// PPM: a `mark` then a gap of `zero` or `one` per bit; `sep` after each row.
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

    /// PWM: mark `one` or `zero`, the rest of `period` as gap; `sync` before each row, `sep` after it.
    fn pwm_train(
        rows: &[Row],
        one: u32,
        zero: u32,
        period: u32,
        sync: &[(u32, u32)],
        sep: u32,
    ) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            for &(m, g) in sync {
                p.extend([m, g]);
            }
            for &x in r {
                let m = if x { one } else { zero };
                p.extend([m, period - m]);
            }
            *p.last_mut().unwrap() = sep;
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    /// Line bits at `t` µs as an FSK burst (the first bit must be a 1).
    fn fsk(pre: &[u8], frame: &[u8], post: &[u8], t: f64) -> Vec<u32> {
        let mut l = bits(pre);
        l.extend(bits(frame));
        l.extend(bits(post));
        l.extend([false, true, false, true]);
        let mut p: Vec<u32> = l
            .chunk_by(|a, b| a == b)
            .map(|r| (r.len() as f64 * t).round() as u32)
            .collect();
        if p.len() % 2 == 1 {
            p.push(0);
        }
        *p.last_mut().unwrap() += 20 * t as u32;
        p
    }

    fn crc16_lsb_append(b: &mut Vec<u8>) {
        let c = crc16_lsb(b, 0xB2, 0xD0);
        b.extend(c.to_le_bytes());
    }

    #[test]
    fn acurite_00275rm_frame() {
        // Built from the layout: id 0x123456, battery ok, 00275RM, 22.5 °C, 45 %, soil probe 18.0 °C.
        let t = 1225u16;
        let pt = 1180u16;
        let mut b = vec![
            0x12,
            0x34,
            0x41,
            0x56,
            (t >> 4) as u8,
            ((t & 0xF) << 4) as u8 | 2,
            45 >> 2,
            ((45 & 3) << 6) as u8 | (pt >> 8) as u8,
            pt as u8,
        ];
        crc16_lsb_append(&mut b);
        let raw = not(&bits(&b));
        let p = pwm_train(&vec![raw.clone(); 3], 232, 420, 616, &[(632, 592)], 592);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "model")),
            ("acurite_00275rm", "123456", json!("00275RM"))
        );
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "temperature2_c"),
                val(&d, "battery_low")
            ),
            (json!(22.5), json!(45), json!(18.0), json!(false))
        );
        let mut bad = raw;
        bad[40] = !bad[40];
        assert!(
            acurite_00275rm(&inv(pwm(
                &pwm_train(&[bad], 232, 420, 616, &[(632, 592)], 592),
                232,
                420,
                632,
                520
            )))
            .is_none()
        );
    }

    #[test]
    fn acurite_590tx_frame() {
        // Built from the layout: id 0xA4, battery ok, channel 1, 21.3 °C; 10 leading bits have odd parity.
        let v = 713u16;
        let mut b = [0xA5, 0x10 | (v >> 8) as u8, v as u8];
        if !odd(b[0] ^ b[1] >> 6) {
            b[1] ^= 0x40;
        }
        let mut r = bits(&b);
        r.push(false);
        let p = ppm_train(&vec![r.clone(); 4], 500, 500, 1500, 3000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("acurite_590tx", "A4", Some("1"))
        );
        assert_eq!(val(&d, "temperature_c"), json!(21.3));
        r[3] = !r[3];
        assert!(acurite_590tx(&vec![r; 4]).is_none());
    }

    #[test]
    fn acurite_606tx_frame() {
        // Built from the layout: id 0x5C, battery ok, -3.2 °C.
        let mut b = vec![0x5C, 0x80 | 0xF, 0xE0];
        b.push(lfsr8(&b, 0x98, 0xF1));
        let p = ppm_train(&vec![bits(&b); 6], 500, 2000, 4000, 9000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "temperature_c")),
            ("acurite_606tx", "5C", json!(-3.2))
        );
        b[3] ^= 1;
        assert!(acurite_606tx(&vec![bits(&b); 6]).is_none());
    }

    #[test]
    fn acurite_896_frame() {
        // Built from the layout: id 0x3B, 41 tips = 20.5 mm.
        let r = bits(&[0x3B, 0x80, 41]);
        let p = ppm_train(&vec![r.clone(); 16], 500, 1000, 2000, 4000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "rain_mm")),
            ("acurite_896", "3B", json!(20.5))
        );
        assert!(acurite_896(&vec![r; 8]).is_none());
    }

    #[test]
    fn atech_ws308_example() {
        // The documented rows: preamble {9}ff0, data {71}aaeeaaaabbaabaaaec = 18.4 °C.
        let mut rz = vec![true; 8];
        rz.push(false);
        let pre_end = rz.len();
        rz.extend(row("aaeeaaaabbaabaaaec", 71));
        let mut p = Vec::new();
        for (i, &x) in rz.iter().enumerate() {
            if x {
                p.extend([1600, 232]);
            } else if i == pre_end - 1 {
                *p.last_mut().unwrap() = 3000;
            } else {
                *p.last_mut().unwrap() += 1832;
            }
        }
        *p.last_mut().unwrap() = 10_000;
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "temperature_c")),
            ("atech_ws308", "0C", json!(18.4))
        );
        p[2 * 12 + 1] = 2064;
        assert!(atech_ws308(&p).is_none());
    }

    #[test]
    fn companion_wtr001_frame() {
        // Built from the layout: whole 62, tenths 7 → 21.7 °C.
        let (whole, tenths) = (62u32, 17u32);
        let mut r = vec![false; 14];
        for (i, x) in r.iter_mut().take(5).enumerate() {
            *x = tenths >> i & 1 == 1;
        }
        for (k, &i) in [8, 9, 10, 11, 6, 7, 12].iter().enumerate() {
            r[i] = whole >> k & 1 == 1;
        }
        r[13] = r.iter().filter(|&&x| x).count() % 2 == 0;
        let p = pwm_train(&vec![r.clone(); 5], 2196, 732, 2928, &[(1464, 1464)], 1464);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, val(&d, "temperature_c")),
            ("companion_wtr001", json!(21.7))
        );
        r[13] = !r[13];
        assert!(companion_wtr001(&vec![r; 5]).is_none());
    }

    #[test]
    fn digitech_xc0324_frame() {
        // Built from the layout: id 0x2C, 23.4 °C (634), 55 %.
        let raw = 634u16;
        let mut b = vec![
            0x5F,
            0x2C,
            (raw as u8).reverse_bits(),
            ((raw >> 8) as u8).reverse_bits(),
            55u8.reverse_bits(),
        ];
        b.push(xor(&b));
        let mut r = Vec::new();
        for _ in 0..3 {
            r.extend(bits(&b));
            r.extend([false, false]);
        }
        let mut p = ppm_train(&[r], 400, 520, 1000, 10_000);
        let d = dec(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("digitech_xc0324", "2C"));
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(23.4), json!(55))
        );
        for k in [3, 53, 103] {
            p[2 * (k + 8) + 1] = if p[2 * (k + 8) + 1] > 700 { 520 } else { 1000 };
        }
        assert!(digitech_xc0324(&ppm(&p, 520, 1000)).is_none());
    }

    #[test]
    fn geevon_examples() {
        // TX16-3 documented packets (id 0xF4, channel 1, 18.4 °C, 57 % for the first); sent
        // inverted, 73 bits.
        let r = not(&row("f4002ac039aa55aa11", 73));
        let p = pwm_train(&vec![r.clone(); 5], 250, 500, 750, &[(750, 750)], 750);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("geevon_tx16", "F4", Some("1"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(18.4), json!(57))
        );
        for h in [
            "f4002ab039aa55aa54",
            "f4002aa039aa55aa28",
            "f4002a9039aa55aaac",
        ] {
            assert!(geevon(&[row(h, 73)], false).is_some(), "{h}");
        }
        assert!(geevon(&[row("f4002ac039aa55aa12", 73)], false).is_none());
        // TX19-1 documented raw rows: id 138, channel 1, 25.5 °C, 81 % for the first.
        let r = row("75ffd0cfae55aa554c8", 73);
        let p = pwm_train(&vec![r; 5], 250, 500, 750, &[(750, 750)], 750);
        let d = dec(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("geevon_tx19", "8A"));
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(25.5), json!(81))
        );
        for h in [
            "75ffd20fac55aa55978",
            "75ffd28fa955aa551e8",
            "75ffd31fa755aa55538",
            "75ffd32fa455aa552e8",
            "75ffd2efa555aa55908",
            "75ffd2cfa555aa55688",
        ] {
            assert!(geevon(&[not(&row(h, 73))], true).is_some(), "{h}");
        }
        assert!(geevon(&[not(&row("75ffd0cfae55aa554d8", 73))], true).is_none());
    }

    #[test]
    fn generic_temperature_frame() {
        // Built from the layout: id 0x77, 19.6 °C (196 << 2 in the 14-bit field). The frame also
        // fits `rftech`; this decoder routes ahead of it.
        let v = 196u16 << 2;
        let r = bits(&[0x77, (v >> 8) as u8 & 0x3F, v as u8]);
        let p = ppm_train(&vec![r.clone(); 10], 500, 2000, 4000, 9000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "temperature_c")),
            ("generic_temperature", "77", json!(19.6))
        );
        assert!(generic_temperature(&vec![r; 4]).is_none());
    }

    #[test]
    fn hyundai_ws_frame() {
        // Built from the layout: -5.5 °C, battery ok, channel 2, id 0x9E.
        let v = (-55i16 << 4) as u16;
        let r = bits(&[(v >> 8) as u8, (v as u8 & 0xF0) | 0x8 | 1, 0x9E]);
        let p = ppm_train(&vec![r.clone(); 23], 224, 1032, 1992, 4016);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("hyundai_ws", "9E", Some("2"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "battery_low")),
            (json!(-5.5), json!(false))
        );
        assert!(hyundai_ws(&vec![r; 12]).is_none());
    }

    #[test]
    fn missil_ml0757_frames() {
        // Built from the layout: id 0x41, 12.3 °C; then rain 10 × 0.45 mm, wind 0x80 = 1.4 km/h.
        let r = bits(&[0x41, 0x00, 0x07, 0xB0, 0x0F]);
        let p = ppm_train(&vec![r; 9], 500, 975, 1950, 4000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "temperature_c")),
            ("missil_ml0757", "41", json!(12.3))
        );
        let r = bits(&[0x41, 0x04, 0x00, 0xA8, 0x0F]);
        let d = missil_ml0757(&vec![r; 9]).unwrap();
        assert_eq!(
            (val(&d, "rain_mm"), val(&d, "wind_avg_m_s")),
            (json!(4.5), json!(0.4))
        );
        assert!(missil_ml0757(&vec![bits(&[0x41, 0x04, 0x00, 0xA8, 0x0E]); 9]).is_none());
    }

    #[test]
    fn oregon_clock_frame() {
        // Built from the layout (nibbles after reflection): 8CE3, channel 1, id 0x5A, 12:34:56 on
        // day 7 of month 8.
        let mut m = vec![
            0x8C, 0xE3, 0x1A, 0x50, 0x65, 0x43, 0x21, 0x70, 0x80, 0x42, 0x00, 0x00, 0x00,
        ];
        let s = (0..20)
            .map(|i| (m[i / 2] >> (4 * (1 - i % 2)) & 0xF) as u32)
            .sum::<u32>()
            + (m[10] >> 4) as u32;
        m[10] |= (s & 0xF) as u8;
        m[11] = (s & 0xF0) as u8;
        assert!(os_checksum(&m, 21));
        reflect_nibbles(&mut m);
        let mut r = bits(&[0x00, 0x55, 0x55, 0x55, 0x99]);
        for x in bits(&m).into_iter().take(100) {
            r.extend([!x, x]);
        }
        let d = oregon_clock(&[r.clone()]).unwrap();
        assert_eq!((d.id.as_str(), d.channel.as_deref()), ("5A", Some("1")));
        assert!(
            val(&d, "radio_clock")
                .as_str()
                .unwrap()
                .ends_with("-08-07T12:34:56")
        );
        let k = 40 + 2 * 30;
        r[k] = !r[k];
        r[k + 1] = !r[k + 1];
        assert!(oregon_clock(&[r]).is_none());
    }

    #[test]
    fn philips_aj3650_frame() {
        // Built from the layout: channel code 2 (= 1), 21.0 °C (710), battery ok, unknown bit set.
        // The first packet (eight 0 bits before the data) is also the `conrad_pool` frame, which
        // routes first; the two repeats (four 0 bits) come here.
        let mut b = vec![0x12, (710u16 >> 2) as u8, ((710 & 3) << 6) as u8, 0x10];
        b[3] |= (0..16)
            .find(|&k| crc4(&[b[0], b[1], b[2], b[3] | k], 9, 1) == 0)
            .unwrap();
        let mut r = vec![false; 4];
        r.extend(bits(&b));
        let p = pwm_train(&[r.clone()], 6000, 2000, 8000, &[], 29_000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.channel.as_deref(), val(&d, "temperature_c")),
            ("philips_aj3650", Some("1"), json!(21.0))
        );
        r[20] = !r[20];
        assert!(philips_aj3650(&[r]).is_none());
    }

    #[test]
    fn philips_aj7010_examples() {
        // The documented rows (channel 2, 1, 1, 2, 3).
        let rows = [
            "004522294e",
            "005a7c290f",
            "005a052679",
            "00451e267d",
            "0036e325f0",
        ];
        for (h, ch) in rows.iter().zip(["2", "1", "1", "2", "3"]) {
            let r = row(h, 40);
            let p = pwm_train(&[r], 6000, 2000, 8000, &[(1000, 1000); 3], 10_000);
            let d = dec(&p).unwrap();
            assert_eq!(
                (d.protocol, d.channel.as_deref()),
                ("philips_aj7010", Some(ch)),
                "{h}"
            );
        }
        assert_eq!(
            val(
                &philips_aj7010(&[row(rows[0], 40)]).unwrap(),
                "temperature_raw"
            ),
            json!(0x2922)
        );
        assert!(philips_aj7010(&[row("004522294f", 40)]).is_none());
    }

    #[test]
    fn thermor_a6n_132tx_examples() {
        // The documented frames and temperatures.
        for (h, t) in [
            ("3c017f3c", 38.3),
            ("3c0188a5", 39.2),
            ("3c0190ad", 40.0),
            ("50010cbd", 26.8),
            ("500203b5", 51.5),
            ("4c017f0c", 38.3),
        ] {
            let p = ppm_train(&vec![row(h, 32); 11], 500, 1000, 2000, 4000);
            let d = dec(&p).unwrap();
            assert_eq!(
                (d.protocol, val(&d, "temperature_c")),
                ("thermor_a6n_132tx", json!(t)),
                "{h}"
            );
        }
        assert!(thermor_a6n_132tx(&vec![row("3c017f3d", 32); 11]).is_none());
    }

    #[test]
    fn thermor_dg950_example() {
        // The documented rows: 20.9 °C, no rain, wind from 202°, wind raw 22 / coefficient 45.
        let hex = [
            "0c0", "758", "7f8", "358", "1f0", "1f0", "4b8", "7f8", "258", "1e8", "3f8", "0f8",
            "0f8",
        ];
        let rows: Vec<Row> = hex.iter().map(|h| row(&format!("{h}0"), 9)).collect();
        let mut p: Vec<u32> = [1438, 1438].repeat(96);
        for r in &rows {
            *p.last_mut().unwrap() = 4000;
            for &x in r {
                let m = if x { 680 } else { 2100 };
                p.extend([m, 2800 - m]);
            }
        }
        *p.last_mut().unwrap() = 10_000;
        let d = dec(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("thermor_dg950", "E7"));
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "rain_rate_mm_h"),
                val(&d, "wind_dir_deg"),
                val(&d, "wind_avg_m_s")
            ),
            (json!(20.9), json!(0.0), json!(202.0), json!(0.9))
        );
        let mut bad = rows;
        bad[10][8] = !bad[10][8];
        assert!(thermor_dg950(&bad).is_none());
    }

    #[test]
    fn wallarge_cltx001_frame() {
        // Built from the layout: id 0xBEEF, channel B, -4.2 °C, battery ok.
        let v = (-42i16) as u16 & 0xFFF;
        let mut b = vec![0xBE, 0xEF, 0x00, 0x10 | (v >> 8) as u8, v as u8];
        b.push((0..5).fold(0, |a, n| a | ((!odd(b[n])) as u8) << (7 - n)));
        b.push(sum(&b[..5]));
        let raw = not(&bits(&b));
        let p = pwm_train(&vec![raw; 5], 250, 500, 750, &[], 750);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("wallarge_cltx001", "BEEF", Some("B"))
        );
        assert_eq!(val(&d, "temperature_c"), json!(-4.2));
        b[5] ^= 0x80;
        assert!(wallarge_cltx001(&[bits(&b)]).is_none());
    }

    #[test]
    fn wg_pb12v1_example() {
        // The documented reading: raw 0x25D = 605 → 20.5 °C; id 0x0B.
        let mut b = vec![0xFF, 0x32, 0x5D, 0x0B, 0xFF];
        b.push(crc8(&b[1..5], 0x31));
        let d = dec(&pwm_train(&[bits(&b)], 564, 1476, 2040, &[], 3000)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "temperature_c")),
            ("wg_pb12v1", "0B", json!(20.5))
        );
        b[5] ^= 1;
        assert!(wg_pb12v1(&[bits(&b)]).is_none());
    }

    #[test]
    fn ws2032_frame() {
        // Built from the layout: id 0x1234, battery ok, wind from 90°, -1.5 °C, 70 %, 3 / 7 × 0.43 m/s, 17 tips.
        let mut b = vec![0xF5, 0x12, 0x34, 0x00, 0x48, 15, 70, 3, 7, 0, 0, 17];
        b.push(sum(&b));
        b.push(crc8(&b, 0x31));
        let mut r = bits(&b);
        r.push(false);
        let raw = not(&r);
        // Marks 500 / 1000 µs, each followed by a fixed 484 µs gap.
        let mut p: Vec<u32> = [&raw, &raw, &raw]
            .iter()
            .flat_map(|r| {
                r.iter()
                    .flat_map(|&x| [if x { 500 } else { 1000 }, 484])
                    .chain([2000, 4000])
            })
            .collect();
        *p.last_mut().unwrap() = 10_000;
        let d = dec(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("ws2032", "1234"));
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "wind_dir_deg"),
                val(&d, "wind_max_m_s"),
                val(&d, "rain_count")
            ),
            (json!(-1.5), json!(70), json!(90.0), json!(3.0), json!(17))
        );
        b[13] ^= 1;
        assert!(ws2032(&vec![bits(&b); 2]).is_none());
    }

    #[test]
    fn lacrosse_tx22u_examples() {
        // The documented frames: full packet (17.2 °C, 58 %, no rain, 180°) and a short one (8.9 °C, 14.5 mm).
        let b = [
            0xa2, 0xa5, 0x05, 0x72, 0x10, 0x58, 0x20, 0x00, 0x38, 0x00, 0x40, 0x00, 0xfc, 0x00,
            0x00,
        ];
        let d = dec(&fsk(&[0xAA, 0xAA, 0x2D, 0xD4], &b, &[], 116.0)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("lacrosse_tx22u", "A2"));
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "rain_mm"),
                val(&d, "wind_dir_deg")
            ),
            (json!(17.2), json!(58), json!(0.0), json!(180.0))
        );
        let b = [0xa2, 0x82, 0x04, 0x89, 0x20, 0x1c, 0x70, 0x00, 0x00];
        let d =
            lacrosse_tx22u(&nrz(&fsk(&[0xAA, 0xAA, 0x2D, 0xD4], &b, &[], 116.0), 116.0)).unwrap();
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "rain_mm")),
            (json!(8.9), json!(14.5))
        );
        let b = [0xa2, 0x82, 0x04, 0x89, 0x20, 0x1c, 0x71, 0x00, 0x00];
        assert!(
            lacrosse_tx22u(&nrz(&fsk(&[0xAA, 0xAA, 0x2D, 0xD4], &b, &[], 116.0), 116.0)).is_none()
        );
    }

    #[test]
    fn lacrosse_th_frame() {
        // Built from the layout: TH2 (CRC init AC), id 0x1A2B3C, 21.5 °C, 48 %, trailer D2D2.
        let t = 615u16;
        let mut b = vec![
            0x1A,
            0x2B,
            0x3C,
            0x04,
            (t >> 4) as u8,
            ((t & 0xF) << 4) as u8,
            48,
        ];
        b.push(crc8i(&b, 0x31, 0xAC));
        let p = fsk(
            &[0xAA, 0xAA, 0xD2, 0xAA, 0x2D, 0xD4],
            &b,
            &[0xD2, 0xD2, 0xD2],
            107.0,
        );
        let d = dec(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("lacrosse_th", "1A2B3C"));
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(21.5), json!(48))
        );
        // TH3 (CRC init 0) with a zero trailer: the shape of a `lacrosse_view` R1 frame.
        let mut t3 = b[..7].to_vec();
        t3.push(crc8(&t3, 0x31));
        let p = fsk(&[0xAA, 0xD2, 0xAA, 0x2D, 0xD4], &t3, &[0; 4], 104.0);
        assert_eq!(dec(&p).unwrap().protocol, "lacrosse_th");
        b[7] ^= 1;
        assert!(
            lacrosse_th(&nrz(
                &fsk(&[0xAA, 0xD2, 0xAA, 0x2D, 0xD4], &b, &[0xD2, 0xD2], 104.0),
                104.0
            ))
            .is_none()
        );
    }

    #[test]
    fn lacrosse_wr1_and_breezepro_frames() {
        // Built from the layouts. WR1: id 0x0A0B0C, 12.6 km/h from 270°. Breeze Pro: 18.4 °C,
        // 62 %, 7.2 km/h from 45°. Both have the shape of `lacrosse_view` R3 frames (which route
        // first) but not its whitened rain byte.
        let mut b = vec![0x0A, 0x0B, 0x0C, 0x02, 0x07, 0xE1, 0x0E, 0x00, 0x00, 0x00];
        b.push(crc8(&b, 0x31));
        let p = fsk(&[0xAA, 0xD2, 0xAA, 0x2D, 0xD4], &b, &[], 104.0);
        assert_eq!(dec(&p).unwrap().protocol, "lacrosse_wr1");
        let d = lacrosse_wr1(&nrz(&p, 104.0), false).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_dir_deg")
            ),
            ("0A0B0C", json!(3.5), json!(270.0))
        );
        assert!(lacrosse_wr1(&nrz(&p, 104.0), true).is_none());
        let t = 584u16;
        let mut b = vec![
            0x0A,
            0x0B,
            0x0C,
            0x02,
            (t >> 4) as u8,
            ((t & 0xF) << 4) as u8,
            62,
            0x04,
            0x80,
            45,
        ];
        b.push(crc8(&b, 0x31));
        let p = fsk(
            &[0xAA; 7]
                .iter()
                .chain(&[0xD2, 0xAA, 0x2D, 0xD4])
                .copied()
                .collect::<Vec<_>>(),
            &b,
            &[0xD2, 0xD2, 0xD2, 0x00, 0xD2, 0xD2],
            107.0,
        );
        assert_eq!(dec(&p).unwrap().protocol, "lacrosse_breezepro");
        let d = lacrosse_wr1(&nrz(&p, 107.0), true).unwrap();
        assert_eq!(
            (d.protocol, val(&d, "temperature_c"), val(&d, "humidity")),
            ("lacrosse_breezepro", json!(18.4), json!(62))
        );
        assert_eq!(
            (val(&d, "wind_avg_m_s"), val(&d, "wind_dir_deg")),
            (json!(2.0), json!(45.0))
        );
        b[10] ^= 1;
        assert!(
            lacrosse_wr1(
                &nrz(&fsk(&[0xAA, 0xD2, 0xAA, 0x2D, 0xD4], &b, &[], 104.0), 104.0),
                false
            )
            .is_none()
        );
    }

    #[test]
    fn oregon_wmr500_frame() {
        // Built from the layout: long message, id 0x4C21, humidity 208 − 150 = 58 %.
        let mut b = vec![
            25, 0xFE, 0x07, 0x25, 0x1D, 0xF9, 0xDD, 0xDF, 0x4C, 0x21, 0x00, 0xC6, 0x00, 0x4F, 0xB0,
            0x00, 150,
        ];
        b.resize(26, 0x11);
        b.extend(crc16(&b, 0x8005, 0x1A4C).to_be_bytes());
        let p = fsk(&[0xAA, 0x55, 0x2C, 0x6E, 0x2C, 0x6E], &b, &[], 26.0);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "humidity")),
            ("oregon_wmr500", "4C21", json!(58))
        );
        b[27] ^= 1;
        assert!(
            oregon_wmr500(&nrz(
                &fsk(&[0xAA, 0x55, 0x2C, 0x6E, 0x2C, 0x6E], &b, &[], 26.0),
                26.0
            ))
            .is_none()
        );
    }

    #[test]
    fn sharp_spc775_frame() {
        // Built from the layout: id 0x6D, battery ok, 23.7 °C, 41 %.
        let mut b = vec![0xA5, 0x6D, 0x00, 237, 41];
        b.push(lfsr8_reflect(&[xor(&b)], 0x31, 0x31));
        let p = pwm_train(
            &vec![bits(&b); 3],
            425,
            225,
            725,
            &[(3900, 800), (2400, 2400)],
            3000,
        );
        let d = dec(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("sharp_spc775", "6D"));
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(23.7), json!(41))
        );
        b[5] ^= 1;
        assert!(sharp_spc775(&vec![bits(&b); 3]).is_none());
    }
}
