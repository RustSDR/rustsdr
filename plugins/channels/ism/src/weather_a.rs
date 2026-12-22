//! More 433 MHz weather sensors (and the 868 MHz TFA 30.3151): Auriol 4-LD5661 and HG04641A,
//! Bresser ST1005H and 3CH, Calibeur RF-104, Conrad S3318P, Cotech 36-7900 / 36-7959 / FT0203,
//! Ecowitt WH53, Fine Offset WH2A / WH5 / WH0530 / WH1050 and the WH1080 clock and WH3080 UV/light
//! messages, inFactory, Schou 72543 and TFA Drop.
//!
//! Each decoder checks the frame's CRC, sum or parity; the two without one (Auriol 4-LD5661, Cotech
//! 36-7900) need repeated identical rows and their constant bits. They reuse the slicers in
//! [`crate::weather`].

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use crate::weather::{
    ANY, Row, after, bcd, crc8i, lfsr8_reflect, mc_zerobit, nibble_sum, nrz, out, ppm, pwm, r1,
    repeated, sum, take, temp12, wind,
};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "auriol_4ld5661",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| auriol_4ld5661(&ppm(p, 1000, 2000))),
    ),
    p(
        "auriol_hg04641a",
        ANY,
        None,
        Ppm(980, 1976),
        Some(|p| auriol_hg04641a(&ppm(p, 980, 1976))),
    ),
    p(
        "bresser_st1005h",
        ANY,
        None,
        Ppm(2500, 4500),
        Some(|p| bresser_st1005h(&ppm(p, 2500, 4500))),
    ),
    p(
        "bresser_3ch",
        ANY,
        None,
        Pwm(250, 500),
        Some(|p| bresser_3ch(&inv(pwm(p, 250, 500, 750, 625)))),
    ),
    p(
        "calibeur_rf104",
        ANY,
        None,
        Pwm(760, 2240),
        Some(calibeur_rf104),
    ),
    p(
        "conrad_s3318p",
        ANY,
        None,
        Ppm(1900, 3800),
        Some(|p| conrad_s3318p(&ppm(p, 1900, 3800))),
    ),
    p(
        "infactory",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| infactory(&ppm(p, 2000, 4000))),
    ),
    p(
        "cotech_36_7900",
        &[(960, 2048)],
        None,
        Ppm(1000, 2000),
        Some(|p| cotech_36_7900(&ppm(p, 1000, 2000))),
    ),
    p(
        "cotech_36_7959",
        ANY,
        None,
        Any,
        Some(|p| cotech_36_7959(&mc_zerobit(p, 500, 1200))),
    ),
    p(
        "cotech_ft0203",
        ANY,
        None,
        Any,
        Some(|p| cotech_ft0203(&mc_zerobit(p, 500, 1200))),
    ),
    p(
        "ecowitt_wh53",
        ANY,
        None,
        Pwm(500, 1480),
        Some(|p| ecowitt_wh53(&pwm(p, 500, 1480, 0, 1500))),
    ),
    p(
        "fineoffset",
        ANY,
        None,
        Pwm(500, 1500),
        Some(|p| fineoffset_wh2a(&pwm(p, 500, 1500, 0, 1400))),
    ),
    p(
        "fineoffset_wh0530",
        ANY,
        None,
        Pwm(504, 1480),
        Some(|p| fineoffset_wh0530(&pwm(p, 504, 1480, 0, 1400))),
    ),
    p(
        "fineoffset_wh1050",
        ANY,
        None,
        Pwm(544, 1524),
        Some(fineoffset_wh1050),
    ),
    p(
        "fineoffset_wh1080_clock",
        ANY,
        None,
        Pwm(544, 1524),
        Some(fineoffset_wh1080_clock),
    ),
    p(
        "fineoffset_wh3080_uv",
        ANY,
        None,
        Pwm(544, 1524),
        Some(|p| fineoffset_wh3080_uv(&pwm(p, 544, 1524, 0, 2800))),
    ),
    p(
        "schou_72543",
        ANY,
        None,
        Pwm(972, 2680),
        Some(|p| schou_72543(&pwm(p, 972, 2680, 7328, 2712))),
    ),
    p(
        "tfa_drop",
        ANY,
        None,
        Pwm(255, 510),
        Some(|p| tfa_drop(&inv(pwm(p, 255, 510, 750, 1300)))),
    ),
];

pub(crate) fn inv(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|r| r.into_iter().map(|x| !x).collect())
        .collect()
}

fn f_to_c(f: f64) -> f64 {
    (f - 32.0) * 5.0 / 9.0
}

/// CRC-4, MSB first, over whole bytes.
pub(crate) fn crc4(data: &[u8], poly: u8, init: u8) -> u8 {
    let mut r = init << 4;
    for &x in data {
        r ^= x;
        for _ in 0..8 {
            r = if r & 0x80 != 0 {
                r << 1 ^ poly << 4
            } else {
                r << 1
            };
        }
    }
    r >> 4
}

/// A value from scattered bits: `at[0]` is its bit 0.
fn lsb(r: &[bool], at: &[usize]) -> u32 {
    at.iter().rev().fold(0, |a, &i| a << 1 | r[i] as u32)
}

/// The first `n` bits are all 1.
fn ones(r: &[bool], n: usize) -> bool {
    r.len() >= n && r[..n].iter().all(|&x| x)
}

pub(crate) fn clock(y: i32, mo: i32, d: i32, h: i32, mi: i32, s: i32) -> serde_json::Value {
    json!(format!(
        "{:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}",
        2000 + y
    ))
}

/// Auriol 4-LD5661 / 4-LD5972 / 4-LD6313, Sempre 4-AH0423-4 (temperature and rain): 52-bit PPM rows
/// (1 / 2 ms), `II [B 0 CC] TTT F0 RRRRR`. No check: the row must repeat and byte 3 be 0xF0.
fn auriol_4ld5661(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 52).filter(|r| r.len() == 52)?;
    let b = take(r, 0, 7);
    if b[3] != 0xF0 || b[1] & 0x40 != 0 {
        return None;
    }
    let tips = (b[4] as u32) << 12 | (b[5] as u32) << 4 | (b[6] >> 4) as u32;
    // The bucket holds about 1 mm of rain (the console counts 0.3 or 0.242 mm a tip).
    let d = out(
        "auriol_4ld5661",
        format!("{:02X}", b[0]),
        Some(temp12(&b)),
        None,
        Some(b[1] & 0x80 == 0),
    );
    Some(d.channel(b[1] >> 4 & 3).value("rain_mm", r1(tips as f64)))
}

/// Auriol HG04641A: 36-bit PPM rows (0.98 / 1.98 ms) sent four times, `IIII F TTT C`: flags `B001`,
/// C = sum of the eight nibbles before. The check is weak, so also −40…60 °C.
fn auriol_hg04641a(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 36).filter(|r| r.len() <= 37)?;
    let b = take(r, 0, 5);
    let (flags, t) = (b[2] >> 4, temp12(&b[1..]));
    if nibble_sum(&b[..4]) & 0xF != (b[4] >> 4) as u32
        || flags & 7 != 1
        || !(-40.0..=60.0).contains(&t)
    {
        return None;
    }
    Some(out(
        "auriol_hg04641a",
        format!("{:02X}{:02X}", b[0], b[1]),
        Some(t),
        None,
        Some(flags & 8 != 0),
    ))
}

/// Bresser ST1005H / Explore Scientific 3CH thermo-hygro: 38-bit PPM rows (2.5 / 4.5 ms), `0 II [B b
/// CC] TTT HHHHHHH SSSSSS`, S = the nibble sum of the 32 bits after the leading 0 (last bit cleared).
fn bresser_st1005h(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 38).filter(|r| r.len() == 38 && !r[0])?;
    let mut m = take(r, 1, 4);
    m[3] &= 0xFE;
    let s = nibble_sum(&m);
    let (ch, hum, t) = ((m[1] >> 4 & 3) + 1, m[3] >> 1, temp12(&m));
    if s == 0
        || s & 0x3F != (take(r, 32, 1)[0] >> 2) as u32
        || ch > 3
        || hum > 110
        || !(-30.0..=160.0).contains(&t)
    {
        return None;
    }
    let d = out(
        "bresser_st1005h",
        format!("{:02X}", m[0]),
        Some(t),
        Some(hum as i32),
        Some(m[1] >> 7 == 1),
    );
    Some(d.channel(ch).value("button", json!(m[1] >> 6 & 1 == 1)))
}

/// Bresser Thermo-/Hygro-Sensor 3CH, Renkforce DM-7511: PWM 250 / 500 µs (long = 1) after four
/// 750 µs syncs, 40 bits `II [B t CC] TTT HH SS`, S = sum of the four bytes; temperature in 0.1 °F
/// + 90 °F.
fn bresser_3ch(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 40).filter(|r| r.len() <= 42)?;
    let b = take(r, 0, 5);
    let ch = b[1] >> 4 & 3;
    let f = ((((b[1] & 0xF) as i32) << 8 | b[2] as i32) - 900) as f64 / 10.0;
    if sum(&b[..4]) != b[4] || ch == 0 || b[3] > 100 || !(-20.0..=160.0).contains(&f) {
        return None;
    }
    let d = out(
        "bresser_3ch",
        format!("{:02X}", b[0]),
        Some(f_to_c(f)),
        Some(b[3] as i32),
        Some(b[1] >> 7 == 1),
    );
    Some(d.channel(ch))
}

/// Calibeur RF-104 (Biltema 84-056): PWM 760 / 2240 µs marks (long = 1) at a 2.96 ms period, 21-bit
/// rows between 1560 µs start marks, odd parity, two rows in a row the same. Bits LSB first:
/// `f0..f5 t4 t5 t0..t3 t6 p h5 h6 h0..h4`, f = channel × 10 + tenths, t = whole degrees + 41.
fn calibeur_rf104(p: &[u32]) -> Option<Decoded> {
    let mut rows = vec![Row::new()];
    for &[m, g] in p.as_chunks::<2>().0 {
        match m {
            380..1160 => rows.last_mut().unwrap().push(false),
            1900..3000 => rows.last_mut().unwrap().push(true),
            _ => rows.push(Row::new()),
        }
        if g > 3200 {
            rows.push(Row::new());
        }
    }
    rows.retain(|r| !r.is_empty());
    let r = &rows.windows(2).find(|w| w[0].len() == 21 && w[0] == w[1])?[0];
    let n = r.iter().filter(|&&x| x).count();
    let (f, t, h) = (
        lsb(r, &[0, 1, 2, 3, 4, 5]),
        lsb(r, &[8, 9, 10, 11, 6, 7, 12]),
        lsb(r, &[16, 17, 18, 19, 20, 14, 15]),
    );
    if n % 2 == 0 || n == 21 || f >= 30 || h > 100 {
        return None;
    }
    let temp = t as f64 - 41.0 + (f % 10) as f64 / 10.0;
    Some(
        out(
            "calibeur_rf104",
            (f / 10).to_string(),
            Some(temp),
            Some(h as i32),
            None,
        )
        .channel(f / 10),
    )
}

/// Conrad S3318P, Pearl NC-5849-913, ORIA WA50 ST389: 42-bit PPM rows (1.9 / 3.8 ms) sent six times,
/// `00 II [?? CC] T T T HH [W B ??] X`: temperature nibbles low to high in 0.1 °F + 90 °F, humidity
/// nibbles swapped, X = CRC-4 (0x3) of the four bytes xor the nibble before it.
fn conrad_s3318p(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 4, 42).filter(|r| r.len() == 42)?;
    let b = take(r, 2, 5);
    if b[..4].iter().all(|&x| x == 0) || crc4(&b[..4], 3, 0) ^ (b[4] >> 4) != b[4] & 0xF {
        return None;
    }
    let raw = ((b[2] & 0xF) as i32) << 8 | (b[2] & 0xF0) as i32 | (b[1] & 0xF) as i32;
    let d = out(
        "conrad_s3318p",
        format!("{:02X}", b[0]),
        Some(f_to_c((raw - 900) as f64 / 10.0)),
        Some(b[3].rotate_left(4) as i32),
        Some(b[4] & 0x40 != 0),
    );
    Some(
        d.channel((b[1] >> 4 & 3) + 1)
            .value("button", json!(b[4] >> 7 == 1)),
    )
}

/// inFactory NC-3982-913 / NX-5817-902, nor-tec 73383, DAY 73365, Tchibo NC-3982-675: 40–42-bit PPM
/// rows (2 / 4 ms), `II [CRC b B ??] TTT HH [?? CC]`: temperature in 0.1 °F + 90 °F, humidity BCD
/// (A0 = 100 %). The CRC-4 (0x3) covers the four bytes with the channel nibble in its place, xor the
/// last nibble.
fn infactory(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (40..=42).contains(&r.len()))
        .find_map(|r| {
            let b = take(r, 0, 5);
            let (ch, hum) = (b[4] & 3, (b[3] & 0xF) as i32 * 10 + (b[4] >> 4) as i32);
            let m = [b[0], (b[1] & 0xF) | (b[4] & 0xF) << 4, b[2], b[3]];
            if ch == 0 || hum > 100 || b[4] >> 4 > 9 || crc4(&m, 3, 0) ^ (b[4] >> 4) != b[1] >> 4 {
                return None;
            }
            let f = (((b[2] as i32) << 4 | (b[3] >> 4) as i32) - 900) as f64 / 10.0;
            let d = out(
                "infactory",
                format!("{:02X}", b[0]),
                Some(f_to_c(f)),
                Some(hum),
                Some(b[1] >> 2 & 1 == 1),
            );
            Some(d.channel(ch).value("button", json!(b[1] >> 3 & 1 == 1)))
        })
}

/// Cotech 36-7900 rain gauge: 60-bit PPM rows (1 / 2 ms) sent about 13 times, `AB8 TTT 000000 RRR`.
/// No check: eight repeats, the marker and the zero bytes. The rain count's mm scale is not known.
fn cotech_36_7900(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 8, 60).filter(|r| r.len() == 60)?;
    let b = take(r, 0, 8);
    if b[0] != 0xAB || b[1] >> 4 != 8 || b[3..6] != [0, 0, 0] {
        return None;
    }
    let count = (b[6] as u32) << 4 | (b[7] >> 4) as u32;
    Some(
        out("cotech_36_7900", "AB8".into(), Some(temp12(&b)), None, None)
            .value("rain_counter", json!(count)),
    )
}

/// Cotech 36-7959, SwitchDoc FT020T, Sainlogic WS019T / FT0300, Ragova FT-0310, NicetyMeter 0366:
/// Manchester 500 µs, 112 bits after the 12-bit preamble 014, CRC-8 (0x31, init 0xC0).
/// `?I I[B D G A] AA GG DD ?R RR [L ? TTT] HH LL LL UU CC`: the flag bits are the 9th bits of wind
/// direction, gust and average; temperature in 0.1 °F + 40 °F.
fn cotech_36_7959(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0x01, 0x40], 12)?;
        let b = take(r, at, 14);
        if r.len() < at + 112 || crc8i(&b, 0x31, 0xC0) != 0 {
            return None;
        }
        let hi = |bit: u8| ((b[1] >> bit & 1) as u32) << 8;
        let f = ((((b[7] & 0xF) as i32) << 8 | b[8] as i32) - 400) as f64 / 10.0;
        let rain = (((b[5] & 0xF) as u32) << 8 | b[6] as u32) as f64 / 10.0;
        let d = out(
            "cotech_36_7959",
            format!("{:02X}", (b[0] & 0xF) << 4 | b[1] >> 4),
            Some(f_to_c(f)),
            Some(b[9] as i32),
            Some(b[1] & 8 != 0),
        );
        let avg = (hi(0) | b[2] as u32) as f64 / 10.0;
        let gust = (hi(1) | b[3] as u32) as f64 / 10.0;
        let mut d = wind(d, Some(avg), Some(gust), Some((hi(2) | b[4] as u32) as f64))
            .value("rain_mm", r1(rain));
        // Models without the light sensor send UV 0xFB.
        if b[12] <= 150 {
            let lux = ((b[7] & 0x80) as u32) << 9 | (b[10] as u32) << 8 | b[11] as u32;
            d = d
                .value("light_lux", json!(lux))
                .value("uvi", r1(b[12] as f64 / 10.0));
        }
        Some(d)
    })
}

/// Cotech FT0203 / 18-3676 anemometer: Manchester 500 µs, 9 bytes anywhere in the row, `14 II
/// [I B ? D G A] AA GG DD FF FF CC`, CRC-8 (0x31, init 0xC0); B = battery OK.
fn cotech_ft0203(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        (0..(r.len() + 1).saturating_sub(72)).find_map(|at| {
            let b = take(r, at, 9);
            if b[0] != 0x14 || b[6] != 0xFF || b[7] != 0xFF || crc8i(&b, 0x31, 0xC0) != 0 {
                return None;
            }
            let hi = |bit: u8| ((b[2] >> bit & 1) as u32) << 8;
            let id = (b[1] as u32) << 3 | (b[2] >> 5) as u32;
            let d = Decoded::new("cotech_ft0203", format!("{id:03X}"))
                .value("battery_low", json!(b[2] >> 4 & 1 == 0));
            let avg = (hi(0) | b[3] as u32) as f64 / 10.0;
            let gust = (hi(1) | b[4] as u32) as f64 / 10.0;
            Some(wind(
                d,
                Some(avg),
                Some(gust),
                Some((hi(2) | b[5] as u32) as f64),
            ))
        })
    })
}

/// Ecowitt WH53 / WH0280 / WH0281A thermometer: PWM 500 / 1480 µs, seven 1s, then `53 II [00 CC 00
/// TT] TT FF CC`, CRC-8 (0x31) over the six bytes; temperature 10 bits in 0.1 °C + 40 °C.
fn ecowitt_wh53(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xF5, 0x30], 12)? - 8;
        let b = take(r, at, 6);
        let ch = (b[2] >> 4) + 1;
        if r.len() < at + 48 || crc8(&b, 0x31) != 0 || ch > 3 || b[2] & 0xC != 0 || b[4] != 0xFF {
            return None;
        }
        let t = ((((b[2] & 3) as i32) << 8 | b[3] as i32) - 400) as f64 / 10.0;
        Some(out("ecowitt_wh53", format!("{:02X}", b[1]), Some(t), None, None).channel(ch))
    })
}

/// Fine Offset WH2A, WH5 and TFA 30.3225.10: PWM 500 / 1500 µs, seven 1s, then `4I IT TT HH CC
/// [SS]`, CRC-8 (0x31) of four bytes. 55 bits: WH2A (temperature sign and magnitude) or, with
/// humidity 0xFF, the TFA (offset 40 °C, top bit battery low, plus a sum byte). 47 bits: WH5
/// (offset 40 °C). The 48-bit WH2 is `alecto_v3`.
fn fineoffset_wh2a(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| r.len() == 47 || r.len() == 55)
        .find_map(|r| {
            let b = take(r, 7, 6);
            if !ones(r, 7) || b[0] >> 4 != 4 || crc8(&b[..4], 0x31) != b[4] {
                return None;
            }
            let id = format!("{:02X}", (b[0] & 0xF) << 4 | b[1] >> 4);
            let raw = ((b[1] & 0xF) as i32) << 8 | b[2] as i32;
            let (model, d) = if r.len() == 47 {
                let t = (raw - 400) as f64 / 10.0;
                if !(-40.0..=60.0).contains(&t) {
                    return None;
                }
                (
                    "WH5",
                    out("fineoffset", id, Some(t), Some(b[3] as i32), None),
                )
            } else if b[3] == 0xFF {
                if sum(&b[..5]) != b[5] {
                    return None;
                }
                (
                    "TFA 30.3225",
                    out(
                        "fineoffset",
                        id,
                        Some(((raw & 0x7FF) - 400) as f64 / 10.0),
                        None,
                        Some(raw & 0x800 != 0),
                    ),
                )
            } else {
                let t = if raw & 0x800 != 0 {
                    -(raw & 0x7FF)
                } else {
                    raw
                };
                (
                    "WH2A",
                    out(
                        "fineoffset",
                        id,
                        Some(t as f64 / 10.0),
                        Some(b[3] as i32),
                        None,
                    ),
                )
            };
            Some(d.value("model", json!(model)))
        })
}

/// Fine Offset WH0530, Agimex Rosenborg 35926 and Alecto WS-1200 v1 / v2 (temperature and rain):
/// PWM 504 / 1480 µs, seven 1s, then `3I IT TT RR RR ?? CC [SS DD DD DD]`, CRC-8 (0x31) of seven
/// bytes, then (WH0530, v2) their sum; temperature 11 bits in 0.1 °C + 40 °C, rain 0.3 mm a tip
/// (LSB first). The WS-1200 v2 also sends its DCF77 clock: type 0x52, CRC of ten bytes and their sum.
fn fineoffset_wh0530(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| matches!(r.len(), 63 | 71 | 95) && ones(r, 7))
        .find_map(|r| {
            let n = (r.len() - 7) / 8;
            let b = take(r, 7, n);
            if n == 11 && b[0] & 0x7F == 0x52 {
                let ok = crc8(&b[..10], 0x31) == 0 && sum(&b[..10]) == b[10];
                let x = |i: usize| bcd(b[i]);
                return ok.then(|| {
                    Decoded::new("fineoffset_wh0530", format!("{:02X}", b[1]))
                        .value("model", json!("WS-1200 v2"))
                        .value("battery_low", json!(b[2] >> 7 == 1))
                        .value("radio_clock", clock(x(4), x(5), x(6), x(7), x(8), x(9)))
                });
            }
            if b[0] >> 4 != 3 || crc8(&b[..7], 0x31) != 0 || (n > 7 && sum(&b[..7]) != b[7]) {
                return None;
            }
            let t = ((((b[1] & 7) as i32) << 8 | b[2] as i32) - 400) as f64 / 10.0;
            let rain = ((b[4] as u32) << 8 | b[3] as u32) as f64 * 0.3;
            let model = [("WS-1200 v1", 7), ("WH0530", 8), ("WS-1200 v2", 11)]
                .iter()
                .find(|m| m.1 == n)?
                .0;
            let d = out(
                "fineoffset_wh0530",
                format!("{:02X}", (b[0] & 0xF) << 4 | b[1] >> 4),
                Some(t),
                None,
                Some(b[1] & 8 != 0),
            );
            Some(d.value("rain_mm", r1(rain)).value("model", json!(model)))
        })
}

/// Fine Offset WH1050 / TFA Stratos 35.1077 (OOK PWM 544 / 1524 µs after 0xFF or seven 1s) and TFA
/// 30.3151 (868 MHz FSK NRZ 60 µs after AA2DD4): 9 bytes `TI I[S B TT] TT HH AA GG RR RR CC`,
/// CRC-8 (0x31). Type 5 is the weather (OOK: 0.1 °C + 40 °C, rain 0.3 mm; FSK: signed, 0.5 mm),
/// type 6 the DCF77 clock.
fn fineoffset_wh1050(p: &[u32]) -> Option<Decoded> {
    let ook = pwm(p, 544, 1524, 0, 5000).into_iter().find_map(|r| {
        let at = match r.len() {
            80 if ones(&r, 8) => 8,
            79 if ones(&r, 7) && !r[7] => 7,
            _ => return None,
        };
        let b = take(&r, at, 9);
        (crc8(&b, 0x31) == 0).then_some(b)
    });
    if let Some(b) = ook {
        return wh1050_msg(&b, false);
    }
    nrz(p, 60.0).iter().find_map(|r| {
        // The FSK sensor repeats its message in one row.
        let mut start = 0;
        while let Some(a) = after(&r[start..], &[0xAA, 0x2D, 0xD4], 24) {
            start += a;
            let b = take(r, start, 9);
            if r.len() >= start + 72 && crc8(&b, 0x31) == 0 {
                return wh1050_msg(&b, true);
            }
        }
        None
    })
}

fn wh1050_msg(b: &[u8], fsk: bool) -> Option<Decoded> {
    // A WH55 leak sensor's frame (family 0x55, same length and CRC) whose ID byte is no humidity.
    if fsk && b[0] == 0x55 && b[3] > 100 {
        return None;
    }
    let id = format!("{:02X}", b[0] << 4 | b[1] >> 4);
    let low = b[1] & 4 != 0;
    match b[0] >> 4 {
        5 => {
            let raw = ((b[1] & 3) as i32) << 8 | b[2] as i32;
            let (t, tip) = match fsk {
                false => ((raw - 400) as f64 / 10.0, 0.3),
                true if b[1] & 8 != 0 => (-raw as f64 / 10.0, 0.5),
                true => (raw as f64 / 10.0, 0.5),
            };
            let d = out(
                "fineoffset_wh1050",
                id,
                Some(t),
                Some(b[3] as i32),
                Some(low),
            );
            let rain = ((b[6] as u32) << 8 | b[7] as u32) as f64 * tip;
            Some(
                wind(d, Some(b[4] as f64 * 0.34), Some(b[5] as f64 * 0.34), None)
                    .value("rain_mm", r1(rain)),
            )
        }
        6 => {
            let h = (b[2] >> 4 & 3) as i32 * 10 + (b[2] & 0xF) as i32;
            let mo = (b[6] >> 4 & 1) as i32 * 10 + (b[6] & 0xF) as i32;
            let c = clock(bcd(b[5]), mo, bcd(b[7]), h, bcd(b[3]), bcd(b[4]));
            Some(
                Decoded::new("fineoffset_wh1050", id)
                    .value("battery_low", json!(low))
                    .value("radio_clock", c),
            )
        }
        _ => None,
    }
}

/// The 11-byte WH1080 / WH3080 messages (`ff` first), from OOK PWM 544 / 1524 µs rows of 88–99 bits
/// or 87 (seven 1s), or from 868 MHz FSK NRZ 58 µs after AA2DD4.
fn wh1080_messages(p: &[u32]) -> Vec<Vec<u8>> {
    let fsk = nrz(p, 58.0).into_iter().filter_map(|r| {
        let at = after(&r, &[0xAA, 0x2D, 0xD4], 24)?;
        (r.len() >= at + 80).then(|| [vec![0xFF], take(&r, at, 10)].concat())
    });
    let ook = pwm(p, 544, 1524, 0, 2800)
        .into_iter()
        .filter_map(|r| match r.len() {
            88..100 => Some(take(&r, 0, 11)),
            87 if ones(&r, 7) => Some([vec![0xFF], take(&r, 7, 10)].concat()),
            _ => None,
        });
    fsk.chain(ook).collect()
}

/// Fine Offset WH1080 / WH3080 clock message: type 0xB, CRC-8 (0x31, init 0xFF) over the 11 bytes,
/// `ff BI IS HH MM SS YY MM DD ?? CC` in BCD; S = 10 for DCF77, else WWVB or MSF.
fn fineoffset_wh1080_clock(p: &[u32]) -> Option<Decoded> {
    wh1080_messages(p).into_iter().find_map(|b| {
        if b[0] != 0xFF || b[1] >> 4 != 0xB || crc8i(&b, 0x31, 0xFF) != 0 {
            return None;
        }
        let h = (b[3] >> 4 & 3) as i32 * 10 + (b[3] & 0xF) as i32;
        let mo = (b[7] >> 4 & 1) as i32 * 10 + (b[7] & 0xF) as i32;
        let source = if b[2] & 0xF == 10 {
            "DCF77"
        } else {
            "WWVB/MSF"
        };
        Some(
            Decoded::new(
                "fineoffset_wh1080_clock",
                format!("{:02X}", b[1] << 4 | b[2] >> 4),
            )
            .value(
                "radio_clock",
                clock(bcd(b[6]), mo, bcd(b[8]), h, bcd(b[4]), bcd(b[5])),
            )
            .value("clock_source", json!(source)),
        )
    })
}

/// Fine Offset WH3080 UV and light message: OOK PWM 544 / 1524 µs, 64 bits (or 63: seven 1s),
/// `ff 7I IU SS LL LL LL CC`, CRC-8 (0x31, init 0xFF); S = 85 when the sensor is fine, light in 0.1 lux.
fn fineoffset_wh3080_uv(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let b = match r.len() {
            64 => take(r, 0, 8),
            63 if ones(r, 7) => [vec![0xFF], take(r, 7, 7)].concat(),
            _ => return None,
        };
        if b[0] != 0xFF || b[1] >> 4 != 7 || crc8i(&b, 0x31, 0xFF) != 0 {
            return None;
        }
        let light = (b[4] as u32) << 16 | (b[5] as u32) << 8 | b[6] as u32;
        Some(
            Decoded::new(
                "fineoffset_wh3080_uv",
                format!("{:02X}", b[1] << 4 | b[2] >> 4),
            )
            .value("uvi", json!(b[2] & 0xF))
            .value("light_lux", r1(light as f64 / 10.0))
            .value("sensor_ok", json!(b[3] == 85)),
        )
    })
}

/// Schou 72543 DAY rain gauge, Motonet MTX, Jula MarQuant, TFA 30.3252.01 / 47.3006.01, ADE WS1907:
/// PWM 972 / 2680 µs rows after 7.3 ms syncs, two alike in their first 64 bits: `IIII [B R 0 0]
/// CCC RR RR TT TT SS` (LSB first), S = sum of the seven bytes; rain 0.1 mm, temperature 0.1 °F + 90 °F.
fn schou_72543(rows: &[Row]) -> Option<Decoded> {
    let long: Vec<&Row> = rows.iter().filter(|r| r.len() >= 64).collect();
    let r = long
        .iter()
        .find(|r| long.iter().filter(|x| x[..64] == r[..64]).count() >= 2)?;
    let b = take(r, 0, 8);
    let s: u32 = b[..7].iter().map(|&x| x as u32).sum();
    if s == 0 || s & 0xFF != b[7] as u32 {
        return None;
    }
    let rain = ((b[4] as u32) << 8 | b[3] as u32) as f64 / 10.0;
    let f = (((b[6] as i32) << 8 | b[5] as i32) - 900) as f64 / 10.0;
    let d = out(
        "schou_72543",
        format!("{:02X}{:02X}", b[0], b[1]),
        Some(f_to_c(f)),
        None,
        Some(b[2] & 0x80 != 0),
    );
    Some(d.value("rain_mm", r1(rain)))
}

/// TFA Drop 30.3233.01 rain gauge: PWM 255 / 510 µs (long = 1) after 750 µs syncs, 66-bit rows sent
/// at least twice, `3I IIII [B R ??] rr AA RR KK`: a reflected LFSR digest (0x31, key 0xF4) of seven
/// bytes in K; the tip counter `Rr` starts at 0xFFF6, 0.254 mm a tip.
fn tfa_drop(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 66).filter(|r| r.len() <= 82)?;
    let b = take(r, 0, 8);
    if b[0] >> 4 != 3 || lfsr8_reflect(&b[..7], 0x31, 0xF4) != b[7] {
        return None;
    }
    let id = ((b[0] & 0xF) as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
    let tips = ((b[6] as u16) << 8 | b[4] as u16).wrapping_add(10);
    Some(
        Decoded::new("tfa_drop", format!("{id:05X}"))
            .value("battery_low", json!(b[3] & 0x80 != 0))
            .value("rain_mm", r1(tips as f64 * 0.254)),
    )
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

    fn bits(s: &str) -> Row {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c == '1')
            .collect()
    }

    fn hex_row(b: &[u8], n: usize) -> Row {
        row(&b.iter().map(|x| format!("{x:02x}")).collect::<String>(), n)
    }

    /// PPM: a `mark` then a gap of `zero` or `one` per bit, `sep` after each row.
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

    /// PWM: mark `one` or `zero` per bit, then its gap; `sync` (mark, gap) before each row.
    fn pwm_train(
        rows: &[Row],
        (one, gap1): (u32, u32),
        (zero, gap0): (u32, u32),
        sync: Option<(u32, u32)>,
        sep: u32,
    ) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            if let Some((m, g)) = sync {
                p.extend([m, g]);
            }
            for &x in r {
                p.extend(if x { [one, gap1] } else { [zero, gap0] });
            }
            *p.last_mut().unwrap() = sep;
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    /// Manchester (1 = high then low), 500 µs half bits, starting at the first rising edge.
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
    fn auriol_4ld5661_example() {
        let r = row("1a8088f0001450", 52);
        let d = dec(&ppm_train(&[r.clone(), r.clone()], 500, 1000, 2000, 4000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "rain_mm"),
                val(&d, "battery_low")
            ),
            (
                "auriol_4ld5661",
                "1A",
                json!(13.6),
                json!(325.0),
                json!(false)
            )
        );
        assert!(
            auriol_4ld5661(std::slice::from_ref(&r)).is_none(),
            "needs a repeat"
        );
        let bad = row("1a8088f1001450", 52);
        assert!(auriol_4ld5661(&[bad.clone(), bad]).is_none());
    }

    #[test]
    fn auriol_hg04641a_frame() {
        // id 0x4C2D, flags 0001, -14.1 °C.
        let mut b = [0x4C, 0x2D, 0x1F, 0x73, 0];
        b[4] = ((nibble_sum(&b[..4]) & 0xF) << 4) as u8;
        let r = hex_row(&b, 36);
        let d = dec(&ppm_train(&vec![r; 4], 510, 980, 1976, 4000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("auriol_hg04641a", "4C2D", json!(-14.1), json!(false))
        );
        b[4] ^= 0x10;
        assert!(auriol_hg04641a(&vec![hex_row(&b, 36); 4]).is_none());
    }

    #[test]
    fn bresser_st1005h_examples() {
        let r = bits("0 01111101 0 0 00 000010110001 1000110 110100");
        let d = dec(&ppm_train(&vec![r; 3], 500, 2500, 4500, 9000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("bresser_st1005h", "7D", Some("1"), json!(17.7), json!(70))
        );
        let d = bresser_st1005h(&vec![
            bits("0 11000010 0 1 00 111101011100 1010011 000010");
            3
        ])
        .unwrap();
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(-16.4), json!(83))
        );
        assert!(
            bresser_st1005h(&vec![
                bits("0 01111101 0 0 00 000010110001 1000110 110101");
                3
            ])
            .is_none()
        );
    }

    #[test]
    fn bresser_3ch_frame() {
        // id 0x5A, channel 2, 71.6 °F (22.0 °C), 48 %; sent inverted.
        let raw = 716 + 900;
        let mut b = [0x5A, 0x20 | (raw >> 8) as u8, raw as u8, 48, 0];
        b[4] = sum(&b[..4]);
        let r: Row = hex_row(&b, 40).into_iter().map(|x| !x).collect();
        let d = dec(&pwm_train(
            &vec![r; 4],
            (250, 500),
            (500, 250),
            Some((750, 750)),
            750,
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
            ("bresser_3ch", "5A", Some("2"), json!(22.0), json!(48))
        );
        b[4] ^= 1;
        assert!(bresser_3ch(&vec![hex_row(&b, 40); 3]).is_none());
    }

    #[test]
    fn calibeur_rf104_frame() {
        // Channel 1, 21.4 °C (f = 14, t = 62), 55 %, odd parity.
        let (f, t, h) = (14u32, 62u32, 55u32);
        let mut r = vec![false; 21];
        let put = |r: &mut Row, v: u32, at: &[usize]| {
            at.iter()
                .enumerate()
                .for_each(|(k, &i)| r[i] = v >> k & 1 == 1)
        };
        put(&mut r, f, &[0, 1, 2, 3, 4, 5]);
        put(&mut r, t, &[8, 9, 10, 11, 6, 7, 12]);
        put(&mut r, h, &[16, 17, 18, 19, 20, 14, 15]);
        r[13] = r.iter().filter(|&&x| x).count() % 2 == 0;
        let mut p = vec![];
        for _ in 0..5 {
            p.extend([1560, 1400]);
            p.extend(
                r.iter()
                    .flat_map(|&x| if x { [2240, 720] } else { [760, 2200] }),
            );
        }
        p.extend([1560, 10_000]);
        let d = dec(&p).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("calibeur_rf104", "1", json!(21.4), json!(55))
        );
        r[13] = !r[13];
        let p: Vec<u32> = [r.clone(), r]
            .iter()
            .flat_map(|r| {
                [1560, 1400].into_iter().chain(
                    r.iter()
                        .flat_map(|&x| if x { [2240, 720] } else { [760, 2200] }),
                )
            })
            .chain([1560, 10_000])
            .collect();
        assert!(calibeur_rf104(&p).is_none());
    }

    #[test]
    fn conrad_s3318p_example() {
        // The published example after its two leading zero bits: 23.2 °C, 46 %.
        let r = [vec![false, false], row("041566e2a1", 40)].concat();
        let d = dec(&ppm_train(&vec![r.clone(); 6], 500, 1900, 3800, 8000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("conrad_s3318p", "04", json!(23.2), json!(46))
        );
        let bad = [vec![false, false], row("041566e2a2", 40)].concat();
        assert!(conrad_s3318p(&vec![bad; 6]).is_none());
    }

    #[test]
    fn infactory_examples() {
        let d = dec(&ppm_train(
            &[row("0f305ce761", 40)],
            500,
            2000,
            4000,
            10_000,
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
            ("infactory", "0F", Some("1"), json!(14.8), json!(76))
        );
        let d = infactory(&[row("741068f42100", 42)]).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")),
            ("74", json!(25.5), json!(42))
        );
        assert!(infactory(&[row("0f305ce861", 40)]).is_none());
    }

    #[test]
    fn cotech_36_7900_frame() {
        // 21.5 °C, rain count 0x123.
        let r = row("ab80d70000001230", 60);
        let d = dec(&ppm_train(&vec![r.clone(); 13], 500, 1000, 2000, 3700)).unwrap();
        assert_eq!(
            (
                d.protocol,
                val(&d, "temperature_c"),
                val(&d, "rain_counter")
            ),
            ("cotech_36_7900", json!(21.5), json!(0x123))
        );
        assert!(cotech_36_7900(&vec![r; 7]).is_none(), "needs eight repeats");
        assert!(cotech_36_7900(&vec![row("ab80d70000010123", 60); 13]).is_none());
    }

    #[test]
    fn cotech_36_7959_example() {
        let r = row("014c6880000e80000846d20fffbfb390", 124);
        let d = dec(&mc_train(&r)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "rain_mm"),
                val(&d, "humidity"),
                val(&d, "light_lux")
            ),
            ("cotech_36_7959", "68", json!(0.0), json!(32), Value::Null)
        );
        assert_eq!(val(&d, "temperature_c"), json!(22.9));
        assert!(cotech_36_7959(&[row("014c6880000e80000846d20fffbfb380", 124)]).is_none());
    }

    #[test]
    fn cotech_ft0203_frame() {
        // id 0x2A5, battery OK, 3.4 / 5.6 m/s from 270°.
        let mut b = vec![0x14, 0x54, 0xB4, 34, 56, 14, 0xFF, 0xFF, 0];
        b[8] = (0..=255u8)
            .find(|&c| crc8i(&[&b[..8], &[c]].concat(), 0x31, 0xC0) == 0)
            .unwrap();
        let r = [vec![false, true, false], hex_row(&b, 72), vec![false]].concat();
        let d = dec(&mc_train(&r)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "battery_low")),
            ("cotech_ft0203", "2A5", json!(false))
        );
        assert_eq!(
            (
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_max_m_s"),
                val(&d, "wind_dir_deg")
            ),
            (json!(3.4), json!(5.6), json!(270.0))
        );
        let mut bad = b.clone();
        bad[3] ^= 1;
        assert!(cotech_ft0203(&[hex_row(&bad, 72)]).is_none());
    }

    #[test]
    fn ecowitt_wh53_frame() {
        // id 0xC3, channel 2, -5.5 °C.
        let raw = 345u32;
        let mut b = vec![0x53, 0xC3, 0x10 | (raw >> 8) as u8, raw as u8, 0xFF];
        b.push(crc8(&b, 0x31));
        let r = [vec![true; 7], hex_row(&b, 48)].concat();
        let d = dec(&pwm_train(
            std::slice::from_ref(&r),
            (500, 960),
            (1480, 960),
            None,
            10_000,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c")
            ),
            ("ecowitt_wh53", "C3", Some("2"), json!(-5.5))
        );
        let mut bad = r;
        bad[30] = !bad[30];
        assert!(ecowitt_wh53(&[bad]).is_none());
    }

    fn fo_frame(pre: usize, b: &[u8]) -> Vec<u32> {
        let r = [vec![true; pre], hex_row(b, b.len() * 8)].concat();
        pwm_train(&[r], (544, 1036), (1524, 1036), None, 10_000)
    }

    #[test]
    fn fineoffset_wh5_wh2a_tfa() {
        // WH5: id 0x5B, 21.3 °C (offset), 61 %: no longer read as signed by alecto_v3.
        let mut b = vec![0x45, 0xB0 | (613 >> 8) as u8, 613u32 as u8, 61];
        b.push(crc8(&b, 0x31));
        let d = dec(&fo_frame(7, &b)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "model")
            ),
            ("fineoffset", "5B", json!(21.3), json!("WH5"))
        );
        // WH2A: -3.2 °C, 80 %.
        let mut b = vec![0x45, 0xB8, 32, 80];
        b.push(crc8(&b, 0x31));
        b.push(sum(&b));
        let d = dec(&fo_frame(7, &b)).unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "model")
            ),
            (json!(-3.2), json!(80), json!("WH2A"))
        );
        // TFA 30.3225: battery low, 12.0 °C.
        let raw = 0x800 | 520;
        let mut b = vec![0x45, 0xB0 | (raw >> 8) as u8, raw as u8, 0xFF];
        b.push(crc8(&b, 0x31));
        b.push(sum(&b));
        let d = dec(&fo_frame(7, &b)).unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "battery_low"),
                val(&d, "model")
            ),
            (json!(12.0), json!(true), json!("TFA 30.3225"))
        );
        b[5] ^= 1;
        assert!(fineoffset_wh2a(&[[vec![true; 7], hex_row(&b, 48)].concat()]).is_none());
    }

    #[test]
    fn fineoffset_wh0530_example() {
        let b = [0x38, 0xa2, 0x8f, 0x02, 0x00, 0xff, 0xe7, 0x51];
        let d = dec(&fo_frame(7, &b)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "rain_mm"),
                val(&d, "model")
            ),
            (
                "fineoffset_wh0530",
                "8A",
                json!(25.5),
                json!(0.6),
                json!("WH0530")
            )
        );
        let mut bad = b;
        bad[7] ^= 1;
        assert!(fineoffset_wh0530(&[[vec![true; 7], hex_row(&bad, 64)].concat()]).is_none());
    }

    #[test]
    fn fineoffset_wh1050_examples() {
        let w = [0x5f, 0x51, 0x93, 0x48, 0x00, 0x00, 0x12, 0x46, 0xaa];
        let d = dec(&fo_frame(8, &w)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "rain_mm")
            ),
            (
                "fineoffset_wh1050",
                "F5",
                json!(0.3),
                json!(72),
                json!(1403.4)
            )
        );
        // The clock example as printed fails its CRC: the same fields with the CRC recomputed.
        let mut t = vec![0x69, 0x0a, 0x96, 0x02, 0x41, 0x23, 0x43, 0x27];
        t.push(crc8(&t, 0x31));
        let d = fineoffset_wh1050(&fo_frame(7, &t)).unwrap();
        assert!(
            val(&d, "radio_clock")
                .as_str()
                .unwrap()
                .ends_with("T16:02:41")
        );
        let mut bad = w;
        bad[8] ^= 1;
        assert!(fineoffset_wh1050(&fo_frame(8, &bad)).is_none());
    }

    #[test]
    fn fineoffset_wh1080_clock_and_uv() {
        // Clock: id 0x12, DCF77, 09:45:30.
        let mut b = vec![0xFF, 0xB1, 0x2A, 0x09, 0x45, 0x30, 0x24, 0x06, 0x15, 0x00];
        b.push(crc8(&b[1..], 0x31));
        let d = dec(&fo_frame(0, &b)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "clock_source")),
            ("fineoffset_wh1080_clock", "12", json!("DCF77"))
        );
        assert!(
            val(&d, "radio_clock")
                .as_str()
                .unwrap()
                .ends_with("-06-15T09:45:30")
        );
        // UV/light: id 0x12, UV 3, 1234.5 lux, seven preamble bits.
        let mut b = vec![0x71, 0x23, 85, 0x00, 0x30, 0x39];
        b.push(crc8(&b, 0x31));
        let d = dec(&fo_frame(7, &b)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "uvi"),
                val(&d, "light_lux")
            ),
            ("fineoffset_wh3080_uv", "12", json!(3), json!(1234.5))
        );
        b[6] ^= 1;
        assert!(dec(&fo_frame(7, &b)).is_none_or(|d| d.protocol != "fineoffset_wh3080_uv"));
    }

    #[test]
    fn schou_72543_example() {
        let r = row("a1f88cf6ff35065500", 65);
        let d = dec(&pwm_train(
            &vec![r.clone(); 3],
            (972, 1000),
            (2680, 1000),
            Some((7328, 1000)),
            1000,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "rain_mm"),
                val(&d, "temperature_c")
            ),
            ("schou_72543", "A1F8", json!(6552.6), json!(20.5))
        );
        let bad = row("a1f88cf6ff35065600", 65);
        assert!(schou_72543(&[bad.clone(), bad]).is_none());
    }

    #[test]
    fn tfa_drop_examples() {
        // As sent (short mark = 1); the decoder inverts.
        let r = row("c240aaff09550021c0", 66);
        let d = dec(&pwm_train(
            &[r.clone(), r.clone()],
            (255, 510),
            (510, 255),
            Some((750, 750)),
            750,
        ))
        .unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "rain_mm"),
                val(&d, "battery_low")
            ),
            ("tfa_drop", "DBF55", json!(0.0), json!(false))
        );
        let r = row("c212b7f9035500e5c0", 66);
        let d = tfa_drop(&inv(vec![r.clone(), r])).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "rain_mm")), ("DED48", json!(1.5)));
        let bad = row("c212b7f9035500e4c0", 66);
        assert!(tfa_drop(&inv(vec![bad.clone(), bad])).is_none());
    }
}
