//! BBQ / meat, pool, soil, tank and other sensors on 433 / 868 MHz: Bresser air-quality sensors
//! (PM2.5/PM10 7009970, CO2 7009977, HCHO/VOC 7009978), Bresser SmartHome Garden soil sensor and
//! water timer (Baldr Homgar, RainPoint), Fine Offset / Ecowitt WH51 and WH52 soil sensors, TFA
//! Marbella pool and 14.1504.V2 grill thermometers, ThermoPro TP862b/TP863b, TP08/TP12/TP20, TP11
//! and TP828B/TP829B, Watchman Sonic and Sonic Advanced / Tekelek oil tank monitors (FSK); Florabest
//! FB-TH-1, Globaltronics Quigg GT-TMBBQ-05, Rubicson 48659 and 48942, Nexus / CRX / Prego sauna,
//! Burnhard BBQ, BM5-v2 car battery monitor, Homelead HG9901 soil sensor (Geevon, Royal
//! Gardineer, …), Baldr HCS528ARF pool thermometer, Amazon Basics meat thermometer and RainPoint
//! soil sensor (OOK).
//!
//! Each decoder slices the burst its own way, then checks the frame's CRC, digest, sum or parity
//! before it accepts. The Amazon Basics and Nexus sauna frames carry no check: they need identical
//! repeats, their constant bits and plausible readings.
//!
//! shortcut: the Beurer BG64 / BF100 scale stays identify-only (its layout is a guess with a fixed
//! check nibble and the weight in the ID field); ANT / ANT+ is 2.4 GHz, outside this channel. The
//! Watchman Sonic temperature formula is uncertain, so it is not shown. Of the Bresser garden
//! messages only the soil readings are decoded; the others show their message type. A soil
//! sensor's long wake-up preamble can push its frame past one burst's pulse limit and lose it.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use crate::weather::{ANY, Row, lfsr8_reflect, lfsr16, nibble_sum, nrz, out, pwm, r1, repeated, sum, take, f_to_c};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    // FSK.
    p(
        "bresser_air",
        ANY,
        None,
        Any,
        Some(|p| bresser_air(&nrz(p, 124.0))),
    ),
    p(
        "bresser_garden",
        ANY,
        None,
        Any,
        Some(|p| bresser_garden(&nrz_long(p, 50.0))),
    ),
    p(
        "fineoffset_wh51",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh51(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_wh52",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh52(&nrz(p, 58.0))),
    ),
    p(
        "tfa_marbella",
        ANY,
        None,
        Any,
        Some(|p| tfa_marbella(&nrz(p, 105.0))),
    ),
    p(
        "tfa_14_1504_v2",
        ANY,
        None,
        Any,
        Some(|p| tfa_14_1504_v2(&nrz(p, 360.0))),
    ),
    p(
        "thermopro_tp86xb",
        ANY,
        None,
        Any,
        Some(|p| thermopro_tp86xb(&nrz(p, 104.0))),
    ),
    p(
        "thermopro_tp82xb",
        ANY,
        None,
        Any,
        Some(|p| thermopro_tp82xb(&nrz(p, 102.0))),
    ),
    p(
        "oil_watchman",
        ANY,
        None,
        Any,
        Some(|p| oil_watchman(&nrz(p, 1000.0))),
    ),
    p(
        "oil_watchman_advanced",
        ANY,
        None,
        Any,
        Some(|p| oil_watchman_advanced(&nrz(p, 500.0))),
    ),
    // OOK.
    p(
        "florabest_fbth1",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| florabest(&ppm(p, 2000, 4000, 6000))),
    ),
    p(
        "gt_tmbbq05",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| gt_tmbbq05(&ppm(p, 2000, 4000, 4200))),
    ),
    p(
        "rubicson_48659",
        ANY,
        None,
        Ppm(940, 1900),
        Some(|p| rubicson_48659(&ppm(p, 940, 1900, 2000))),
    ),
    p(
        "nexus_sauna",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| nexus_sauna(&ppm(p, 1000, 2000, 3000))),
    ),
    p(
        "thermopro_tp11",
        ANY,
        None,
        Ppm(500, 1500),
        Some(|p| thermopro_tp11(&ppm(p, 500, 1500, 2000))),
    ),
    p(
        "thermopro_tp12",
        ANY,
        None,
        Ppm(500, 1500),
        Some(|p| thermopro_tp12(&ppm(p, 500, 1500, 2000))),
    ),
    p(
        "rubicson_48942",
        ANY,
        None,
        Pwm(240, 480),
        Some(|p| rubicson_48942(&inv(pwm(p, 280, 480, 730, 5000)))),
    ),
    p(
        "burnhard_bbq",
        ANY,
        None,
        Pwm(240, 484),
        Some(|p| burnhard_bbq(&inv(pwm(p, 240, 484, 840, 848)))),
    ),
    p(
        "bm5",
        ANY,
        None,
        Pwm(225, 675),
        Some(|p| bm5(&inv(pwm(p, 225, 675, 0, 3000)))),
    ),
    p(
        "homelead_hg9901",
        ANY,
        None,
        Pwm(432, 1228),
        Some(|p| homelead_hg9901(&inv(pwm(p, 432, 1228, 0, 2000)))),
    ),
    p(
        "baldr_hcs528arf",
        ANY,
        None,
        Any,
        Some(|p| baldr_hcs528arf(&pcm(p, 320, 700))),
    ),
    p("abmt", ANY, None, Any, Some(|p| abmt(&pcm(p, 550, 2000)))),
    p(
        "rainpoint_soil",
        ANY,
        None,
        Any,
        Some(|p| rainpoint_soil(&pcm(p, 500, 1500))),
    ),
];

// ---------------------------------------------------------------------------------------------
// Slicers and checks

/// OOK PPM: a gap within ±40 % of `short` is 0, of `long` is 1; a gap over `limit` or any other
/// gap ends the row.
fn ppm(p: &[u32], short: u32, long: u32, limit: u32) -> Vec<Row> {
    let near = |g: u32, w: u32| g.abs_diff(w) * 5 <= w * 2;
    let mut rows = vec![Row::new()];
    for &g in p.iter().skip(1).step_by(2) {
        match g {
            g if g <= limit && near(g, short) => rows.last_mut().unwrap().push(false),
            g if g <= limit && near(g, long) => rows.last_mut().unwrap().push(true),
            _ => rows.push(Row::new()),
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// OOK PCM at `t` µs a bit: a mark is that many 1s, a gap that many 0s; a gap over `limit` ends
/// the row.
fn pcm(p: &[u32], t: u32, limit: u32) -> Vec<Row> {
    let n = |w: u32| ((w + t / 2) / t).max(1) as usize;
    let mut rows = vec![Row::new()];
    for &[m, g] in p.as_chunks::<2>().0 {
        let r = rows.last_mut().unwrap();
        r.extend(std::iter::repeat_n(true, n(m)));
        if g > limit {
            rows.push(Row::new());
        } else {
            r.extend(std::iter::repeat_n(false, n(g)));
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// FSK NRZ like [`nrz`], at the clock fitted near `nominal` µs, but with no cap on a run's length:
/// Bresser garden frames end in up to 19 zero bytes before the CRC.
fn nrz_long(p: &[u32], nominal: f64) -> Vec<Row> {
    let Some((_, runs)) = p.split_last() else {
        return Vec::new();
    };
    let ones: Vec<f64> = runs
        .iter()
        .map(|&w| w as f64)
        .filter(|w| (w / nominal - 1.0).abs() < 0.4)
        .collect();
    let t = ones.iter().sum::<f64>() / ones.len().max(1) as f64;
    if ones.len() < 8 || (t / nominal - 1.0).abs() > 0.15 {
        return Vec::new();
    }
    [false, true]
        .map(|inv| {
            let mut l = vec![inv];
            for (i, &w) in runs.iter().enumerate() {
                l.extend(std::iter::repeat_n(
                    (i % 2 == 0) != inv,
                    ((w as f64 / t).round() as usize).max(1),
                ));
            }
            l
        })
        .into()
}

fn inv(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|r| r.into_iter().map(|b| !b).collect())
        .collect()
}

/// `n` Manchester bits from line bit `at`: each pair must differ and gives its half `k` (0 = the
/// first). Line bits before the row or past its end (lost in the gaps around it) read as 0.
fn mc(row: &[bool], at: isize, n: usize, k: usize) -> Option<Row> {
    let bit = |i: isize| {
        usize::try_from(i)
            .ok()
            .and_then(|i| row.get(i))
            .copied()
            .unwrap_or(false)
    };
    (0..n as isize)
        .map(|j| {
            let pair = [bit(at + 2 * j), bit(at + 2 * j + 1)];
            (pair[0] != pair[1]).then_some(pair[k])
        })
        .collect()
}

/// Bit positions just after each match of the first `bits` bits of `pat`.
fn hits<'a>(r: &'a [bool], pat: &[u8], bits: usize) -> impl Iterator<Item = usize> + 'a {
    let want: Row = (0..bits)
        .map(|i| pat[i / 8] >> (7 - i % 8) & 1 == 1)
        .collect();
    r.windows(bits)
        .enumerate()
        .filter(move |(_, w)| *w == want.as_slice())
        .map(move |(i, _)| i + bits)
}

/// `n` bytes after every match of the sync in every row that holds them all.
fn frames<'a>(
    rows: &'a [Row],
    pat: &'a [u8],
    bits: usize,
    n: usize,
) -> impl Iterator<Item = Vec<u8>> + 'a {
    rows.iter().flat_map(move |r| {
        hits(r, pat, bits)
            .filter(move |at| at + 8 * n <= r.len())
            .map(move |at| take(r, at, n))
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn crc16(data: &[u8], poly: u16, init: u16) -> u16 {
    data.iter().fold(init, |mut c, &b| {
        c ^= (b as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 {
                c << 1 ^ poly
            } else {
                c << 1
            };
        }
        c
    })
}

/// CRC-8 poly 0x31, init 0, bits LSB first.
fn crc8le(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |mut c, &b| {
        c ^= b;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0x8C } else { c >> 1 };
        }
        c
    })
}

/// LFSR digest over the bytes in order, bits MSB first; the key shifts right (xor `gen_` when a 1
/// drops out).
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

/// 12-bit raw reading in 0.1 °C + 50 °C.
fn c500(raw: u32) -> serde_json::Value {
    r1((raw as f64 - 500.0) / 10.0)
}

// ---------------------------------------------------------------------------------------------
// FSK

/// Bresser air-quality sensors (868 MHz, 124 µs bits): the Bresser 7-in-1 frame (after AAAAAA
/// 2DD4, 25 bytes whitened with 0xAA, LFSR-16 digest 0x8810 / key 0xBA95 xor 0x6DF1) with sensor
/// type 8 (PM2.5/PM10, BCD µg/m³), 10 (CO2, BCD ppm) or 11 (HCHO BCD ppb + VOC level 1–5). A
/// reading whose last digit is 0xF is still warming up and not shown.
fn bresser_air(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0xAA, 0xAA, 0xAA, 0x2D, 0xD4], 40).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let mut b = take(r, at, 25);
            let (s_type, chan) = (b[6] >> 4, b[6] & 7);
            if at + 21 * 8 >= r.len() || b[21] == 0 || ![8, 10, 11].contains(&s_type) {
                return None;
            }
            b.iter_mut().for_each(|x| *x ^= 0xAA);
            if u16::from_be_bytes([b[0], b[1]]) ^ lfsr16(&b[2..25], 0x8810, 0xBA95) != 0x6DF1 {
                return None;
            }
            let nib = |i: usize| (b[i / 2] >> (4 * (1 - i % 2)) & 0xF) as u32;
            let bcd4 = |i: usize| (i..i + 4).fold(0, |a, k| a * 10 + nib(k));
            let mut d = out(
                "bresser_air",
                hex(&b[2..4]),
                None,
                None,
                Some(b[15] & 6 == 6),
            )
            .channel(chan);
            let mut put = |k: &str, ok: bool, v: u32| {
                if ok {
                    d.values.insert(k.into(), json!(v));
                }
            };
            match s_type {
                8 => {
                    put("pm2_5_ug_m3", nib(21) != 0xF, bcd4(21));
                    put("pm10_ug_m3", nib(25) != 0xF, bcd4(25));
                }
                10 => put("co2_ppm", nib(11) != 0xF, bcd4(8)),
                _ => {
                    put("hcho_ppb", nib(11) != 0xF, bcd4(8));
                    put("voc_level", nib(45) != 0xF, nib(45));
                }
            }
            Some(d)
        })
}

/// Bresser SmartHome Garden (Baldr Homgar, RainPoint; 433 MHz, 50 µs bits): after AA F3E9105E51,
/// 33 bytes `target id LE32 | source id LE32 | counter | type | length | sub-message… | CRC-16`
/// (poly 0x1021, init 0xD636, over all 33 bytes = 0). The source id's top byte is the device class
/// (0x47 soil sensor, 0x1F water timer, 0x01 gateway). Soil readings (types 0x09, 0x0A relayed,
/// 0x03 direct): battery byte (0x10 = low), 0x88 + moisture %, 0x85 + temperature LE16 in 0.1 °F.
fn bresser_garden(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0xF3, 0xE9, 0x10, 0x5E, 0x51], 48, 33).find_map(|b| {
        if crc16(&b, 0x1021, 0xD636) != 0 || b[10] > 20 {
            return None;
        }
        let model = match b[7] {
            0x47 => "soil sensor",
            0x1F => "water timer",
            0x01 => "gateway",
            _ => "garden",
        };
        let (kind, len) = (b[9], b[10]);
        let d = Decoded::new("bresser_garden", hex(&[b[7], b[6], b[5], b[4]]))
            .value("model", json!(model));
        // Offset of the battery byte in the soil readings.
        let at = match (kind, len) {
            (0x09 | 0x0A, 9) => 14,
            (0x03, 7) => 12,
            (0x88, 3..) => return Some(d.value("moisture_pct", json!(b[13]))),
            _ => return Some(d.cmd(format!("type {kind:02X}"))),
        };
        if b[at + 1] != 0x88 || b[at + 3] != 0x85 {
            return None;
        }
        let t = i16::from_le_bytes([b[at + 4], b[at + 5]]) as f64 / 10.0;
        let mut d = d
            .value("moisture_pct", json!(b[at + 2]))
            .value("temperature_c", r1(f_to_c(t)))
            .value("battery_low", json!(b[at] & 0x10 != 0));
        if kind == 0x0A {
            d = d.value("soil_rssi", json!(b[13]));
        }
        Some(d)
    })
}

/// Fine Offset / Ecowitt WH51, SwitchDoc SM23 soil moisture (58 µs bits): after AA 2DD4, `51 II II
/// II TB YY MM ZA AA XX XX XX CC SS`: boost T, battery B in 0.1 V, moisture %, 9-bit AD value;
/// CRC-8 (0x31) over bytes 0–11 and their sum in byte 13.
fn fineoffset_wh51(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0x2D, 0xD4], 24, 14).find_map(|b| {
        (b[0] == 0x51 && sum(&b[..13]) == b[13] && crc8(&b[..12], 0x31) == b[12]).then(|| {
            Decoded::new("fineoffset_wh51", hex(&b[1..4]))
                .value("moisture_pct", json!(b[6]))
                .value("battery_v", r1((b[4] & 0x1F) as f64 / 10.0))
                .value("boost", json!(b[4] >> 5))
                .value("ad_raw", json!(((b[7] & 1) as u16) << 8 | b[8] as u16))
        })
    })
}

/// Fine Offset / Ecowitt WH52 soil moisture, temperature and conductivity (58 µs bits): after AA
/// 2DD4, 24 bytes starting 0xA2: id 24 b, retry 3 b + temperature 13 b (0.1 °C + 40 °C), moisture %,
/// EC 20 b / 25.6 µS/cm, battery byte 15 (×0.02 − 0.06 V); CRC-8 (0x31) over bytes 0–21, sum in 23.
fn fineoffset_wh52(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0x2D, 0xD4], 24, 24).find_map(|b| {
        (b[0] == 0xA2 && sum(&b[..23]) == b[23] && crc8(&b[..22], 0x31) == b[22]).then(|| {
            let t = (((b[4] & 0x1F) as u16) << 8 | b[5] as u16) as f64 / 10.0 - 40.0;
            let ec = ((b[8] & 0xF) as u32) << 16 | (b[9] as u32) << 8 | b[10] as u32;
            out("fineoffset_wh52", hex(&b[1..4]), Some(t), None, None)
                .value("moisture_pct", json!(b[6]))
                .value("conductivity_us_cm", json!((ec as f64 / 25.6).round()))
                .value(
                    "battery_v",
                    json!(((b[15] as f64 * 0.02 - 0.06) * 100.0).round() / 100.0),
                )
        })
    })
}

/// TFA Marbella pool thermometer 30.3238.06 (868 MHz, 105 µs bits): after AA 2DD4, `serial 24 |
/// flags (7 = battery low) | temperature 12 b (0.1 °C + 40 °C) | A | AA | digest`, the digest an
/// LFSR (0x31, key 0x31, reflected) over the 7 bytes before it.
fn tfa_marbella(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0x2D, 0xD4], 24, 8).find_map(|b| {
        (b[6] == 0xAA && lfsr8_reflect(&b[..7], 0x31, 0x31) == b[7]).then(|| {
            let t = (((b[4] as u16) << 4 | (b[5] >> 4) as u16) as f64 - 400.0) / 10.0;
            out(
                "tfa_marbella",
                hex(&b[..3]),
                Some(t),
                None,
                Some(b[3] & 0x80 != 0),
            )
        })
    })
}

/// TFA 14.1504.V2 (30.3254.01) grill thermometer (360 µs bits): after AAAA5C, `flags 4 | raw 10 +
/// 00 | FF | digest 16`; flags 0x2 = battery ok, 0x5 = resync (ignored); °C = raw − 532, raw 0x1C0 =
/// no probe. LFSR-16 digest (0x8810, key 0x0D42) of bytes 0–2, xor 0x16EB.
fn tfa_14_1504_v2(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0xAA, 0x5C], 24, 5).find_map(|b| {
        let flags = b[0] >> 4;
        if flags & 5 == 5
            || b[2] != 0xFF
            || lfsr16(&b[..3], 0x8810, 0x0D42) ^ 0x16EB != u16::from_be_bytes([b[3], b[4]])
        {
            return None;
        }
        let raw = ((b[0] & 0xF) as i32) << 6 | (b[1] >> 2) as i32;
        let t = (raw != 0x1C0).then_some((raw - 532) as f64);
        Some(
            out("tfa_14_1504_v2", "-".into(), t, None, Some(flags & 2 == 0))
                .value("probe", json!(t.is_some())),
        )
    })
}

/// ThermoPro TempSpike XR TP862b / TP863b (104 µs bits): after D2552DD4, `id | flags (6 docked, 4
/// white) | internal 12 b | ambient 12 b | booster 2 b … | battery bars | CRC | ~CRC`, both temperatures
/// in 0.1 °C + 50 °C; CRC-8 (0x07) of bytes 0–6 xor 0xDB, byte 8 shares no bit with it.
fn thermopro_tp86xb(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xD2, 0x55, 0x2D, 0xD4], 32, 9).find_map(|b| {
        if b[7] & b[8] != 0 || crc8(&b[..7], 0x07) ^ 0xDB != b[7] {
            return None;
        }
        let booster = b[5] & 0xC0 == 0xC0;
        let d = Decoded::new("thermopro_tp86xb", hex(&b[..1]))
            .value(
                "temperature_c",
                c500((b[2] as u32) << 4 | (b[3] >> 4) as u32),
            )
            .value("ambient_c", c500(((b[3] & 0xF) as u32) << 8 | b[4] as u32))
            .value("docked", json!(b[1] & 0x40 != 0))
            .value(
                "color",
                json!(if b[1] & 0x10 != 0 { "white" } else { "black" }),
            );
        Some(if booster {
            d.value("booster", json!(true))
                .value("battery_bars", json!(b[6] & 3))
        } else {
            d.value("battery_bars", json!(b[6] >> 4 & 3))
        })
    })
}

/// ThermoPro TP828B (2 probes with low/high targets, 12 bytes) and TP829B / TP829 (4 probes, 9
/// bytes), 102 µs bits after 552DD4: `id | unit, flags | 12-bit readings (0.1 °C + 50 °C; 0xEDD no
/// probe, 0xEAA no target) | digest`, an LFSR (0x98) over the bytes in reverse order: key 0x16 xor
/// 0xAC (TP828B) or key 0x55 (TP829B).
fn thermopro_tp82xb(rows: &[Row]) -> Option<Decoded> {
    let digest = |b: &[u8], key: u8| lfsr8(&b.iter().rev().copied().collect::<Vec<_>>(), 0x98, key);
    // Reading k: the three nibbles from nibble 4 + 3k.
    let reading = |b: &[u8], k: usize| {
        let nib = |i: usize| (b[i / 2] >> (4 * (1 - i % 2)) & 0xF) as u32;
        let raw = (4 + 3 * k..7 + 3 * k).fold(0, |a, i| a << 4 | nib(i));
        (raw != 0xEDD && raw != 0xEAA).then(|| c500(raw))
    };
    frames(rows, &[0x55, 0x2D, 0xD4], 24, 12).find_map(|b| {
        let (model, names): (&str, &[&str]) = if digest(&b[..11], 0x16) ^ 0xAC == b[11] {
            (
                "TP828B",
                &[
                    "probe_1_c",
                    "probe_1_lo_c",
                    "probe_1_hi_c",
                    "probe_2_c",
                    "probe_2_lo_c",
                    "probe_2_hi_c",
                ],
            )
        } else if b[5..9] != [0xAA, 0x55, 0xAA, 0x00] && digest(&b[..8], 0x55) == b[8] {
            (
                "TP829B",
                &["probe_1_c", "probe_2_c", "probe_3_c", "probe_4_c"],
            )
        } else {
            return None;
        };
        let mut d = Decoded::new("thermopro_tp82xb", hex(&b[..1])).value("model", json!(model));
        for (k, name) in names.iter().enumerate() {
            if let Some(v) = reading(&b, k) {
                d = d.value(name, v);
            }
        }
        Some(d)
    })
}

/// Watchman Sonic / Kingspan Watchman Sonic Plus oil tank monitor (Si4320, 1000 µs bits): after
/// 111000, 64 Manchester bits (01 = 1) `id 32 | flags | T6 D2 | D8 | CRC-8` and a postamble repeating
/// the last bit twice. CRC-8 (0x31, LSB first) over bytes 0–6. Flags 0x01 = binding (byte 6 is then
/// a countdown), 0x08 = leak / theft alarm; D = 10-bit distance to the oil surface in cm (0 = none).
fn oil_watchman(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0xE0], 6).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let bits = mc(r, at as isize, 64, 1)?;
            let b = take(&bits, 0, 8);
            let last = b[7] & 1 == 1;
            if r.get(at + 128..at + 130)? != [last, last] || crc8le(&b[..7]) != b[7] {
                return None;
            }
            let flags = b[4];
            let mut d =
                Decoded::new("oil_watchman", hex(&b[..4])).value("alarm", json!(flags & 8 != 0));
            let dist = ((b[5] & 3) as u16) << 8 | b[6] as u16;
            if flags & 1 != 0 {
                d = d.cmd("binding").value("binding_countdown", json!(b[6]));
            } else if dist != 0 {
                d = d.value("distance_cm", json!(dist));
            }
            Some(d)
        })
}

/// Watchman Sonic Advanced / Plus and Tekelek oil tank monitors (500 µs bits): after AAAAAA 2DD4,
/// `0E | model 0401 or 0106 | serial 24 | status | temperature (0.5 °C + 36 °C) | raw | r4 D12 |
/// version 4 × 4 b | CRC-16` (poly 0x8005, init 0, over the 15 bytes before it; some units send it one
/// bit late). D = distance to the oil surface in cm. Status 0xC0 sync, 0x80 calibrating, 0x98 normal.
fn oil_watchman_advanced(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0xAA, 0xAA, 0xAA, 0x2D, 0xD4, 0x0E], 48).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let at = at - 8;
            if at + 136 > r.len() {
                return None;
            }
            let b = take(r, at, 18);
            let crc = crc16(&b[..15], 0x8005, 0);
            let late = ((b[15] as u32) << 9 | (b[16] as u32) << 1 | (b[17] >> 7) as u32) as u16;
            if (crc != u16::from_be_bytes([b[15], b[16]]) && crc != late)
                || ![[4, 1], [1, 6]].contains(&[b[1], b[2]])
            {
                return None;
            }
            let serial = (b[3] as u32) << 16 | (b[4] as u32) << 8 | b[5] as u32;
            let status = match b[6] {
                0xC0 => "sync".into(),
                0x80 => "calibrating".into(),
                0x98 => "normal".into(),
                x => format!("{x:02X}"),
            };
            let version: Vec<String> = b[11..15].iter().map(|x| (x & 0xF).to_string()).collect();
            Some(
                Decoded::new("oil_watchman_advanced", serial.to_string())
                    .value(
                        "model",
                        json!(if b[1] == 4 {
                            "Watchman Sonic Advanced"
                        } else {
                            "Tekelek"
                        }),
                    )
                    .value("status", json!(status))
                    .value("temperature_c", r1((b[7] as f64 - 72.0) / 2.0))
                    .value(
                        "distance_cm",
                        json!(((b[9] & 0xF) as u16) << 8 | b[10] as u16),
                    )
                    .value("version", json!(version.join("."))),
            )
        })
}

// ---------------------------------------------------------------------------------------------
// OOK

/// Florabest FB-TH-1 BBQ thermometer (Lidl): PPM 2 / 4 ms, 30-bit rows sent ~9 times, `49 II
/// T13 x x P`: temperature in 0.1 °F + 90 °F; odd parity over all 30 bits.
fn florabest(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 30).filter(|r| r.len() == 30)?;
    let b = take(r, 0, 4);
    if b[0] != 0x49 || r.iter().filter(|&&x| x).count() % 2 != 1 {
        return None;
    }
    let raw = (b[2] as u16) << 5 | (b[3] >> 3) as u16;
    Some(out(
        "florabest_fbth1",
        hex(&b[..2]),
        Some(f_to_c(raw as f64 / 10.0 - 90.0)),
        None,
        None,
    ))
}

/// Globaltronics Quigg GT-TMBBQ-05 (Aldi): PPM 2 / 4 ms, 33-bit rows sent 8 times, `0 SSSSSSSS
/// tttttttt ssssssss TT?P cccc`: temperature t + T × 256 − 90 °F; even parity over the 7 nibbles
/// before `c`, `c` = their sum.
fn gt_tmbbq05(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 33).filter(|r| r.len() == 33)?;
    let b = take(r, 1, 4);
    let ones: u32 = b[..3].iter().map(|x| x.count_ones()).sum::<u32>() + (b[3] >> 4).count_ones();
    if b.iter().all(|&x| x == 0)
        || !ones.is_multiple_of(2)
        || (nibble_sum(&b[..3]) + (b[3] >> 4) as u32) & 0xF != (b[3] & 0xF) as u32
    {
        return None;
    }
    let f = (((b[3] & 0xC0) as i32) << 2 | b[1] as i32) - 90;
    Some(out(
        "gt_tmbbq05",
        hex(&[b[0], b[2]]),
        Some(f_to_c(f as f64)),
        None,
        None,
    ))
}

/// Rubicson 48659 meat thermometer: PPM 940 / 1900 µs, 32-bit rows sent 10+ times, `II 0UUU UXST
/// TT CC`: sign S, 10-bit temperature in °F; (byte 0 + 1 + 2 − 3) mod 256 = 0xA6.
fn rubicson_48659(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 32).filter(|r| r.len() <= 33)?;
    let b = take(r, 0, 4);
    if sum(&b[..3]).wrapping_sub(b[3]) != 0xA6 {
        return None;
    }
    let mag = ((b[1] & 3) as i32) << 8 | b[2] as i32;
    let f = if b[1] & 4 != 0 { -mag } else { mag };
    Some(out(
        "rubicson_48659",
        hex(&b[..1]),
        Some(f_to_c(f as f64)),
        None,
        None,
    ))
}

/// Nexus / CRX / Prego sauna thermometer: PPM 1 / 2 ms, 36-bit rows sent 6 times, `[id 8] [B T 11]
/// [1111] [temp 16, signed, 0.1 °C] [0001]`. No check: constant bits, channel 4, the repeats and a
/// plausible temperature.
fn nexus_sauna(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 3, 36).filter(|r| r.len() <= 37)?;
    let b = take(r, 0, 5);
    let t = i16::from_be_bytes([b[2], b[3]]) as f64 / 10.0;
    let junk = b[0] == 0 || (b[0] == 0xFF && b[2] == 0xFF && b[3] == 0xFF);
    if b[1] & 0x3F != 0x3F || b[4] >> 4 != 1 || junk || !(-50.0..=150.0).contains(&t) {
        return None;
    }
    Some(
        out(
            "nexus_sauna",
            hex(&b[..1]),
            Some(t),
            None,
            Some(b[1] & 0x80 == 0),
        )
        .channel(4),
    )
}

/// ThermoPro TP11: PPM 500 / 1500 µs, 32/33-bit rows sent 4 times, `id 12 | temperature 12 (0.1 °C
/// + 20 °C) | digest`, an LFSR (0x51, key 0x04, reflected) of bytes 0–2.
fn thermopro_tp11(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 32).filter(|r| r.len() <= 33)?;
    let b = take(r, 0, 4);
    if b.iter().all(|&x| x == 0)
        || b.iter().all(|&x| x == 0xFF)
        || lfsr8_reflect(&b[..3], 0x51, 0x04) != b[3]
    {
        return None;
    }
    let raw = ((b[1] & 0xF) as i32) << 8 | b[2] as i32;
    Some(out(
        "thermopro_tp11",
        format!("{:03X}", (b[0] as u16) << 4 | (b[1] >> 4) as u16),
        Some((raw - 200) as f64 / 10.0),
        None,
        None,
    ))
}

/// ThermoPro TP08 / TP12 / TP20 two-probe thermometer: PPM 500 / 1500 µs, 41-bit rows sent 2–16
/// times, `id | t1 low | t1 high, t2 high | t2 low | digest` (0.1 °C + 20 °C; probe 1 food, probe 2
/// BBQ), an LFSR (0x51, key 0x04, reflected) of bytes 0–3.
fn thermopro_tp12(rows: &[Row]) -> Option<Decoded> {
    let r = rows.iter().find(|r| {
        r.len() == 41
            && rows
                .iter()
                .filter(|x| x.len() >= 40 && x[..40] == r[..40])
                .count()
                >= 2
    })?;
    let b = take(r, 0, 5);
    if b[..4].iter().all(|&x| x == 0) || lfsr8_reflect(&b[..4], 0x51, 0x04) != b[4] {
        return None;
    }
    let t = |hi: u8, lo: u8| r1((((hi as i32) << 8 | lo as i32) - 200) as f64 / 10.0);
    Some(
        Decoded::new("thermopro_tp12", hex(&b[..1]))
            .value("probe_1_c", t(b[2] >> 4, b[1]))
            .value("probe_2_c", t(b[2] & 0xF, b[3])),
    )
}

/// Rubicson pool thermometer 48942: PWM 240 / 480 µs (long = 1) after 730 µs syncs, 41 bits sent
/// twice, `CCCC RRRRRRRRRR 10 B TTTTTTTTTTT 0000 XXXXXXXX 0`: channel + 1, random id, battery low,
/// temperature in 0.1 °C + 102.4 °C, CRC-8 (0x31) of bytes 0–3.
fn rubicson_48942(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 41).filter(|r| r.len() == 41)?;
    let b = take(r, 0, 6);
    if b[3] & 0xF != 0
        || b[5] != 0
        || (b[0] == 0 && b[2] == 0 && b[4] == 0)
        || crc8(&b[..4], 0x31) != b[4]
    {
        return None;
    }
    let id = ((b[0] & 0xF) as u16) << 6 | (b[1] >> 2) as u16;
    let raw = ((b[2] & 0x7F) as i32) << 4 | (b[3] >> 4) as i32;
    Some(
        out(
            "rubicson_48942",
            format!("{id:03X}"),
            Some((raw - 1024) as f64 / 10.0),
            None,
            Some(b[2] & 0x80 != 0),
        )
        .channel((b[0] >> 4) + 1),
    )
}

/// Burnhard BBQ thermometer: PWM 240 / 484 µs (long = 1) after 840 µs syncs, 80-bit rows, `AA SD
/// 00 MM SS mt XX XY YY CC`: id, flags (7 temperature alarm, 6 timer alarm, 4 timer on), probe,
/// timer BCD mm:ss, meat and doneness, setpoint X and temperature Y in 0.1 °C + 50 °C (0 = no
/// probe); LFSR digest (0x31, key 0xF4, reflected) of bytes 0–8.
fn burnhard_bbq(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (80..=81).contains(&r.len()))
        .find_map(|r| {
            let b = take(r, 0, 10);
            if (b[0] == 0 && b[9] == 0) || lfsr8_reflect(&b[..9], 0x31, 0xF4) != b[9] {
                return None;
            }
            let meat = [
                "free", "beef", "veal", "pork", "chicken", "lamb", "fish", "ham",
            ];
            let taste = ["rare", "medium rare", "medium", "medium well", "well done"];
            let temp = ((b[7] & 0xF0) as u32) << 4 | b[8] as u32;
            let mut d = Decoded::new("burnhard_bbq", hex(&b[..1]))
                .channel(b[1] & 7)
                .value("setpoint_c", c500(((b[7] & 0xF) as u32) << 8 | b[6] as u32))
                .value("timer", json!(format!("{:02x}:{:02x}", b[3], b[4] & 0x7F)))
                .value("timer_active", json!(b[1] & 0x10 != 0))
                .value("temperature_alarm", json!(b[1] & 0x80 != 0))
                .value("timer_alarm", json!(b[1] & 0x40 != 0));
            if temp != 0 {
                d = d.value("temperature_c", c500(temp));
            }
            if let Some(m) = meat.get((b[5] >> 4) as usize) {
                d = d.value("meat", json!(m));
            }
            if let Some(t) = taste.get((b[5] & 0xF) as usize) {
                d = d.value("doneness", json!(t));
            }
            Some(d)
        })
}

/// BM5-v2 12 V car battery monitor (Ancel BM200, Quicklynks BM5-D): PWM 225 / 675 µs (long = 1),
/// 88 bits after a double-rate preamble, `id 24 | health 7 C | charge 7 c | temperature 7 sign |
/// V LE16 | start V LE16 | sum` (volts × 1600); byte 10 = sum of bytes 0–9. Health and charge 0–100
/// %, C / c = charging / cranking error.
fn bm5(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() >= 88).find_map(|r| {
        let b = take(r, r.len() - 88, 11);
        let v = |k: usize| u16::from_le_bytes([b[k], b[k + 1]]) as f64 * 0.000625;
        let (soh, soc, volts, start) = (b[3] >> 1, b[4] >> 1, v(6), v(8));
        if (b[0] == 0 && b[1] == 0 && b[2] == 0 && b[10] == 0)
            || sum(&b[..10]) != b[10]
            || soh > 100
            || soc > 100
            || volts > 20.0
            || start > 20.0
        {
            return None;
        }
        let t = (b[5] >> 1) as f64 * if b[5] & 1 == 1 { -1.0 } else { 1.0 };
        let two = |x: f64| json!((x * 100.0).round() / 100.0);
        Some(
            out("bm5", hex(&b[..3]), Some(t), None, None)
                .value("battery_v", two(volts))
                .value("start_v", two(start))
                .value("health_pct", json!(soh))
                .value("charge_pct", json!(soc))
                .value("charging_error", json!(b[3] & 1 == 1))
                .value("cranking_error", json!(b[4] & 1 == 1)),
        )
    })
}

/// Homelead HG9901 soil sensor (Geevon T23033, Dr.Meter, Royal Gardineer ZX8859, Reyke, Vodeson…):
/// PWM 432 / 1228 µs (long = 1), 65-bit rows, `AA55 IIII MM ST QBL C…`: id, moisture %, sign +
/// 7-bit °C, sequence 2 b, battery level 2 b (1–3), light level 4 b (0–8); C = the sum of the 14
/// nibbles before it.
fn homelead_hg9901(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (65..=73).contains(&r.len()))
        .find_map(|r| {
            let at = hits(r, &[0xAA, 0x55], 16).next()? - 16;
            if at + 65 > r.len() {
                return None;
            }
            let b = take(r, at, 8);
            if nibble_sum(&b[..7]) & 0xF != (b[7] >> 4) as u32 || b[4] > 100 || b[6] & 0xF > 8 {
                return None;
            }
            let t = (b[5] & 0x7F) as f64 * if b[5] & 0x80 != 0 { -1.0 } else { 1.0 };
            Some(
                out("homelead_hg9901", hex(&b[2..4]), Some(t), None, None)
                    .value("moisture_pct", json!(b[4]))
                    .value("battery_level", json!(b[6] >> 4 & 3))
                    .value("light_level", json!(b[6] & 0xF)),
            )
        })
}

/// Baldr HCS528ARF pool thermometer: OOK PCM 320 µs carrying Manchester (10 = 1), 88 bits, each
/// byte LSB first: `A5 | id LE32 | flags (1 = battery low) | FF | temperature LE12 (0.1 °F) … | sum`,
/// the sum of bytes 1–9.
fn baldr_hcs528arf(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (170..=181).contains(&r.len()))
        .find_map(|r| {
            let b: Vec<u8> = take(&mc(r, 0, 88, 0)?, 0, 11)
                .iter()
                .map(|x| x.reverse_bits())
                .collect();
            if b[0] != 0xA5 || sum(&b[1..10]) != b[10] {
                return None;
            }
            let f = (((b[8] & 0xF) as u16) << 8 | b[7] as u16) as f64 / 10.0;
            Some(out(
                "baldr_hcs528arf",
                hex(&[b[4], b[3], b[2], b[1]]),
                Some(f_to_c(f)),
                None,
                Some(b[5] & 2 != 0),
            ))
        })
}

/// Amazon Basics meat thermometer: OOK PCM 550 µs carrying Manchester (10 = 1), 48 bits sent 4+
/// times, `II 00 UU TT T0 FF` (the line bits of `0 FF` are the sync 55AAAA): random id, temperature
/// BCD in °C. No check: the repeats and the constant bytes.
fn abmt(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 4, 90).filter(|r| r.len() <= 120)?;
    // The sync's last line bit is a 0 that the closing gap swallows: match the first 23.
    let at = hits(r, &[0x55, 0xAA, 0xAA], 23).next()? as isize - 23 - 72;
    let b = take(&mc(r, at, 48, 0)?, 0, 6);
    let digit_ok = [b[3] >> 4, b[3] & 0xF, b[4] >> 4].iter().all(|&x| x <= 9);
    if b[1] != 0 || b[5] != 0xFF || !digit_ok {
        return None;
    }
    let t = ((b[3] >> 4) * 100 + (b[3] & 0xF) * 10 + (b[4] >> 4)) as f64;
    Some(out("abmt", hex(&b[..1]), Some(t), None, None))
}

/// RainPoint soil temperature / moisture sensor: OOK PCM 500 µs carrying Manchester (10 = 1) after
/// the preamble AAA9, 12 bytes, each LSB first: `AA 81 | id 16 | channel code (9F, B1, B7 = 1–3) |
/// ? ? | °C (signed) | moisture % | ? | sum | 15`, the sum of the 20 nibbles before it.
fn rainpoint_soil(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0xAA, 0xA9], 16).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let b: Vec<u8> = take(&mc(r, at as isize - 2, 96, 0)?, 0, 12)
                .iter()
                .map(|x| x.reverse_bits())
                .collect();
            // The leading AA: a run of alternating chips (another device's preamble) reads as
            // all-zero bytes, whose sum checks.
            if b[0] != 0xAA || nibble_sum(&b[..10]) & 0xFF != b[10] as u32 || b[8] > 100 {
                return None;
            }
            let d = out(
                "rainpoint_soil",
                hex(&b[2..4]),
                Some(b[7] as i8 as f64),
                None,
                None,
            )
            .value("moisture_pct", json!(b[8]));
            Some(match b[4] {
                0x9F => d.channel(1),
                0xB1 => d.channel(2),
                0xB7 => d.channel(3),
                _ => d,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::route;
    use crate::tpms::synth::{bits, pulses};
    use crate::weather::tests::row;
    use serde_json::Value;

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    /// Decodes through the router and checks the protocol.
    fn got(p: &[u32], proto: &str) -> Decoded {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {proto}"));
        assert_eq!(d.protocol, proto, "{d:?}");
        d
    }

    /// No decode, or not by `proto`.
    fn not(p: &[u32], proto: &str) {
        assert!(dec(p).is_none_or(|d| d.protocol != proto));
    }

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    fn hb(h: &str) -> Vec<u8> {
        let h: String = h.split_whitespace().collect();
        (0..h.len() / 2)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    /// An FSK burst: preamble + sync `pre`, then the frame and a short tail, at `t` µs a bit.
    fn fsk(pre: &str, frame: &[u8], t: u32) -> Vec<u32> {
        let mut l = bits(&hb(pre));
        l.extend(bits(frame));
        l.extend([false, true, false, true]);
        pulses(&l, t)
    }

    /// OOK PPM rows: `mark` then a gap of `zero` or `one` per bit, a mark and `sep` after each row.
    fn ppm_train(rows: &[Row], mark: u32, zero: u32, one: u32, sep: u32) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            r.iter()
                .for_each(|&x| p.extend([mark, if x { one } else { zero }]));
            p.extend([mark, sep]);
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    /// OOK PWM rows: (mark, gap) `one` or `zero` per bit, each row after the pulses `pre`; `sep`
    /// ends each row.
    fn pwm_train(rows: &[Row], one: [u32; 2], zero: [u32; 2], pre: &[u32], sep: u32) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            p.extend(pre);
            r.iter().for_each(|&x| p.extend(if x { one } else { zero }));
            *p.last_mut().unwrap() = sep;
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    /// OOK PCM rows of line bits at `t` µs, `sep` between rows.
    fn pcm_train(rows: &[Row], t: u32, sep: u32) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            let mut q = pulses(r, t);
            *q.last_mut().unwrap() = sep;
            p.extend(q);
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    /// Manchester line bits, the data bit first (1 = 10).
    fn mc10(b: &[bool]) -> Row {
        b.iter().flat_map(|&x| [x, !x]).collect()
    }

    #[test]
    fn bresser_air_quality() {
        // CO2 and HCHO/VOC example messages, de-whitened.
        let white = |h: &str| hb(h).iter().map(|x| x ^ 0xAA).collect::<Vec<_>>();
        let co2 = white("701c 7d28 0673 0b073007300730000000000000000043300000");
        let d = got(&fsk("aaaaaa2dd4", &co2, 124), "bresser_air");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "co2_ppm"),
                val(&d, "battery_low")
            ),
            ("7D28", Some("1"), json!(673), json!(false))
        );
        let d = got(
            &fsk(
                "aaaaaa2dd4",
                &white("9587 6e0f 0005 1b00020002000200000000000000004354 0000"),
                124,
            ),
            "bresser_air",
        );
        assert_eq!(
            (val(&d, "hcho_ppb"), val(&d, "voc_level")),
            (json!(5), json!(4))
        );
        // PM sensor, built from the layout: 12 and 25 µg/m³.
        let mut b = hb("0000 1234 0000 2b00 0000 0001 2002 5000 0000 0000 0043 0000 00");
        let dg = lfsr16(&b[2..25], 0x8810, 0xBA95) ^ 0x6DF1;
        b[..2].copy_from_slice(&dg.to_be_bytes());
        let raw: Vec<u8> = b.iter().map(|x| x ^ 0xAA).collect();
        let d = got(&fsk("aaaaaa2dd4", &raw, 124), "bresser_air");
        assert_eq!(
            (d.id.as_str(), val(&d, "pm2_5_ug_m3"), val(&d, "pm10_ug_m3")),
            ("1234", json!(12), json!(25))
        );
        let mut bad = co2;
        bad[5] ^= 1;
        not(&fsk("aaaaaa2dd4", &bad, 124), "bresser_air");
    }

    #[test]
    fn bresser_garden_frames() {
        // Real frames: soil telemetry, its relay by the water timer, an ack.
        let pad = |h: &str, crc: &str| [hb(h), vec![0; 31 - hb(h).len()], hb(crc)].concat();
        let soil = pad(
            "9c0d001f b5050047 0f 09 09 0e 06 00 08 88 2f 85 94 02",
            "12c5",
        );
        let d = got(&fsk("aaaaaaaaf3e9105e51", &soil, 50), "bresser_garden");
        assert_eq!(
            (d.id.as_str(), val(&d, "model"), val(&d, "moisture_pct")),
            ("470005B5", json!("soil sensor"), json!(47))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "battery_low")),
            (json!(18.9), json!(false))
        );
        let relay = pad(
            "c20e0001 9c0d001f 23 0a 09 06 06 17 08 88 2f 85 94 02",
            "5ac0",
        );
        let d = got(&fsk("aaaaaaaaf3e9105e51", &relay, 50), "bresser_garden");
        assert_eq!(
            (d.id.as_str(), val(&d, "soil_rssi"), val(&d, "moisture_pct")),
            ("1F000D9C", json!(23), json!(47))
        );
        let d = got(
            &fsk(
                "aaaaaaaaf3e9105e51",
                &pad("9c0d001f c20e0001 23 8a 01 00", "39d0"),
                50,
            ),
            "bresser_garden",
        );
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref()),
            ("01000EC2", Some("type 8A"))
        );
        let mut bad = soil;
        bad[16] ^= 1;
        not(&fsk("aaaaaaaaf3e9105e51", &bad, 50), "bresser_garden");
    }

    #[test]
    fn fineoffset_soil_sensors() {
        // WH51 example message: id 006B58, 36 %, 1.4 V.
        let wh51 = hb("51006b586e7f24f8d2ffffff3c28");
        let d = got(&fsk("aaaaaa2dd4", &wh51, 58), "fineoffset_wh51");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "moisture_pct"),
                val(&d, "battery_v"),
                val(&d, "ad_raw")
            ),
            ("006B58", json!(36), json!(1.4), json!(210))
        );
        let mut bad = wh51;
        bad[6] ^= 1;
        not(&fsk("aaaaaa2dd4", &bad, 58), "fineoffset_wh51");
        // WH52, built from the layout: 21.5 °C, 42 %, 1000 µS/cm, 1.58 V.
        let mut b = hb("a2112233 0267 2a 00 006400 06 000000 52 000000000000");
        b.push(crc8(&b, 0x31));
        b.push(sum(&b));
        let d = got(&fsk("aaaaaa2dd4", &b, 58), "fineoffset_wh52");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "moisture_pct")
            ),
            ("112233", json!(21.5), json!(42))
        );
        assert_eq!(
            (val(&d, "conductivity_us_cm"), val(&d, "battery_v")),
            (json!(1000.0), json!(1.58))
        );
        b[23] ^= 1;
        not(&fsk("aaaaaa2dd4", &b, 58), "fineoffset_wh52");
    }

    #[test]
    fn tfa_pool_and_grill() {
        // Marbella example (the digest computed): serial 683F16, 39.3 °C.
        let mut b = hb("683f160a319aaa");
        b.push(lfsr8_reflect(&b, 0x31, 0x31));
        let d = got(&fsk("aaaa2dd4", &b, 105), "tfa_marbella");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("683F16", json!(39.3), json!(false))
        );
        b[7] ^= 1;
        not(&fsk("aaaa2dd4", &b, 105), "tfa_marbella");
        // 14.1504.V2 examples: 20 °C; no probe.
        let d = got(&fsk("aaaaaa5c", &hb("28a0ffce69"), 360), "tfa_14_1504_v2");
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "battery_low")),
            (json!(20.0), json!(false))
        );
        let d = got(&fsk("aaaaaa5c", &hb("2700ffb791"), 360), "tfa_14_1504_v2");
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "probe")),
            (Value::Null, json!(false))
        );
        not(&fsk("aaaaaa5c", &hb("28a0ffce68"), 360), "tfa_14_1504_v2");
    }

    #[test]
    fn thermopro_fsk_probes() {
        // TP862b example: a probe, 20.0 °C inside, 20.9 °C ambient; and its booster's frame.
        let d = got(
            &fsk("aaaad2552dd4", &hb("9c9a2bc2c50b1fa857"), 104),
            "thermopro_tp86xb",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "ambient_c"),
                val(&d, "battery_bars")
            ),
            ("9C", json!(20.0), json!(20.9), json!(1))
        );
        assert_eq!(
            val(
                &got(
                    &fsk("aaaad2552dd4", &hb("9c9a2bc2c5cb116f00"), 104),
                    "thermopro_tp86xb"
                ),
                "booster"
            ),
            json!(true)
        );
        not(
            &fsk("aaaad2552dd4", &hb("9c9a2bc2c50b1fa957"), 104),
            "thermopro_tp86xb",
        );
        // TP828B and TP829B examples (with their d2 trailers).
        let d = got(
            &fsk(
                "aaaad2552dd4",
                &hb("772c2eceaa4f3eddeaa4d7b2d2d2d2d2d2"),
                102,
            ),
            "thermopro_tp82xb",
        );
        assert_eq!(
            (
                val(&d, "model"),
                val(&d, "probe_1_c"),
                val(&d, "probe_1_lo_c"),
                val(&d, "probe_1_hi_c")
            ),
            (json!("TP828B"), json!(24.8), Value::Null, json!(76.7))
        );
        assert_eq!(
            (val(&d, "probe_2_c"), val(&d, "probe_2_hi_c")),
            (Value::Null, json!(73.9))
        );
        let d = got(
            &fsk("aaaad2552dd4", &hb("082f2efeddeddedde8d2d2d2d2d2"), 102),
            "thermopro_tp82xb",
        );
        assert_eq!(
            (val(&d, "model"), val(&d, "probe_1_c"), val(&d, "probe_2_c")),
            (json!("TP829B"), json!(25.1), Value::Null)
        );
        not(
            &fsk("aaaad2552dd4", &hb("082f2efeddeddedde9d2d2d2d2d2"), 102),
            "thermopro_tp82xb",
        );
    }

    #[test]
    fn oil_tank_monitors() {
        // Watchman Sonic, built from the layout: 123 cm; Manchester 01 = 1 after 111000.
        let mut b = vec![0x12, 0x34, 0x56, 0x78, 0x00, 0x50, 123];
        b.push(crc8le(&b));
        let frame = |b: &[u8]| {
            let mut l = [true, false].repeat(8);
            l.extend([true, true, true, false, false, false]);
            l.extend(bits(b).iter().flat_map(|&x| [!x, x]));
            l.extend([b[7] & 1 == 1; 2]);
            l.extend([false, true, false, true]);
            pulses(&l, 1000)
        };
        let d = got(&frame(&b), "oil_watchman");
        assert_eq!(
            (d.id.as_str(), val(&d, "distance_cm"), val(&d, "alarm")),
            ("12345678", json!(123), json!(false))
        );
        b[6] ^= 1;
        not(&frame(&b), "oil_watchman");
        // Sonic Advanced example, with its CRC in place and one bit late.
        for crc in ["7661", "3b3080"] {
            let d = got(
                &fsk(
                    "aaaaaaaaaa2dd4",
                    &hb(&format!("0e040153b5cb906389806701070300{crc}")),
                    500,
                ),
                "oil_watchman_advanced",
            );
            assert_eq!(
                (
                    d.id.as_str(),
                    val(&d, "distance_cm"),
                    val(&d, "temperature_c"),
                    val(&d, "version")
                ),
                ("5486027", json!(103), json!(13.5), json!("1.7.3.0"))
            );
        }
        not(
            &fsk(
                "aaaaaaaaaa2dd4",
                &hb("0e040153b5cb906389806701070300 7662"),
                500,
            ),
            "oil_watchman_advanced",
        );
    }

    #[test]
    fn ppm_bbq_and_sauna_thermometers() {
        // Florabest, built from the layout: id 4909, 160.0 °F, odd parity.
        let raw = 2500u32;
        let mut r = row(
            &format!("4909{:02x}{:02x}", raw >> 5, (raw & 0x1F) << 3),
            30,
        );
        r[29] = r.iter().filter(|&&x| x).count() % 2 == 0;
        let d = got(
            &ppm_train(&vec![r.clone(); 5], 500, 2000, 4000, 9000),
            "florabest_fbth1",
        );
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c")),
            ("4909", json!(71.1))
        );
        r[29] = !r[29];
        not(
            &ppm_train(&vec![r; 5], 500, 2000, 4000, 9000),
            "florabest_fbth1",
        );
        // GT-TMBBQ-05 example: 507 °F.
        let r: Row = "001001001010101010111100110010000"
            .chars()
            .map(|c| c == '1')
            .collect();
        let d = got(
            &ppm_train(&vec![r.clone(); 6], 500, 2000, 4000, 8000),
            "gt_tmbbq05",
        );
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c")),
            ("4979", json!(263.9))
        );
        let mut bad = r;
        bad[12] = !bad[12];
        not(
            &ppm_train(&vec![bad; 6], 500, 2000, 4000, 8000),
            "gt_tmbbq05",
        );
        // Rubicson 48659 examples: 50 °C and 25 °C.
        for (h, t) in [("01507a25", 50.0), ("0b684d1a", 25.0)] {
            let d = got(
                &ppm_train(&vec![row(h, 32); 10], 500, 940, 1900, 3500),
                "rubicson_48659",
            );
            assert_eq!(val(&d, "temperature_c"), json!(t));
        }
        not(
            &ppm_train(&vec![row("01507a26", 32); 10], 500, 940, 1900, 3500),
            "rubicson_48659",
        );
        // Nexus sauna, built from the layout: id 5A, battery ok, channel 4, 85.3 °C.
        let r = row("5abf035510", 36);
        let d = got(
            &ppm_train(&vec![r; 6], 500, 1000, 2000, 4000),
            "nexus_sauna",
        );
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("5A", Some("4"), json!(85.3), json!(false))
        );
        not(
            &ppm_train(&[row("5abf035500", 36)], 500, 1000, 2000, 4000),
            "nexus_sauna",
        );
        not(
            &ppm_train(&vec![row("5abf035500", 36); 6], 500, 1000, 2000, 4000),
            "nexus_sauna",
        );
    }

    #[test]
    fn thermopro_ook_thermometers() {
        // TP11 example: 14.3 °C; TP12 example: 42.7 °C and 24.3 °C.
        let d = got(
            &ppm_train(&vec![row("db4157c280", 33); 4], 500, 500, 1500, 3500),
            "thermopro_tp11",
        );
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c")),
            ("DB4", json!(14.3))
        );
        not(
            &ppm_train(&vec![row("db4157c380", 33); 4], 500, 500, 1500, 3500),
            "thermopro_tp11",
        );
        let d = got(
            &ppm_train(&vec![row("387321bb8180", 41); 5], 500, 500, 1500, 3500),
            "thermopro_tp12",
        );
        assert_eq!(
            (d.id.as_str(), val(&d, "probe_1_c"), val(&d, "probe_2_c")),
            ("38", json!(42.7), json!(24.3))
        );
        not(
            &ppm_train(&vec![row("387321bb8280", 41); 5], 500, 500, 1500, 3500),
            "thermopro_tp12",
        );
    }

    #[test]
    fn pwm_sensors() {
        // Rubicson 48942 example: channel 8, 23.0 °C (1 = 480 µs mark), after preamble and syncs.
        let pre = [
            480, 980, 480, 980, 480, 3880, 730, 730, 730, 730, 730, 730, 730, 730,
        ];
        let train = |h: &str| pwm_train(&vec![row(h, 41); 2], [480, 240], [240, 480], &pre, 5800);
        let d = got(&train("71ba4e60ba00"), "rubicson_48942");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("06E", Some("8"), json!(23.0), json!(false))
        );
        not(&train("71ba4e60bb00"), "rubicson_48942");
        // Burnhard example: probe 2, 24.1 °C, set 80.0 °C, timer 90:52, chicken well done.
        let train = |h: &str| {
            pwm_train(
                &vec![row(h, 81); 3],
                [484, 240],
                [240, 484],
                &[840, 484],
                900,
            )
        };
        let d = got(&train("1f22009052441425e51e80"), "burnhard_bbq");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "setpoint_c")
            ),
            ("1F", Some("2"), json!(24.1), json!(80.0))
        );
        assert_eq!(
            (val(&d, "timer"), val(&d, "meat"), val(&d, "doneness")),
            (json!("90:52"), json!("chicken"), json!("well done"))
        );
        not(&train("1f22009052441425e51f80"), "burnhard_bbq");
        // BM5, built from the layout: 12.65 V, start 10.5 V, health 95 %, charge 80 %, 21 °C.
        let mut b = hb("123456 be a0 2a 104f a041");
        b.push(sum(&b));
        let train = |b: &[u8]| {
            pwm_train(
                &[row(&hex(b), 88)],
                [675, 225],
                [225, 675],
                &[900, 120, 120, 120, 120, 120, 120, 3500],
                6000,
            )
        };
        let d = got(&train(&b), "bm5");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "battery_v"),
                val(&d, "start_v"),
                val(&d, "temperature_c")
            ),
            ("123456", json!(12.65), json!(10.5), json!(21.0))
        );
        assert_eq!(
            (val(&d, "health_pct"), val(&d, "charge_pct")),
            (json!(95), json!(80))
        );
        b[10] ^= 1;
        not(&train(&b), "bm5");
        // Homelead HG9901 example (inverted bits): id 13FD, 0 %, 22 °C, battery level 3.
        let train = |h: &str| pwm_train(&vec![row(h, 65); 3], [1228, 230], [432, 1000], &[], 3700);
        let d = got(&train("aa5513fd0016308000"), "homelead_hg9901");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "moisture_pct"),
                val(&d, "temperature_c"),
                val(&d, "battery_level")
            ),
            ("13FD", json!(0), json!(22.0), json!(3))
        );
        not(&train("aa5513fd0016309000"), "homelead_hg9901");
    }

    #[test]
    fn pcm_manchester_sensors() {
        // Baldr HCS528ARF example: id 0506A409, 69.9 °F.
        let r = row("9966965559666955995595569555a6a66555aaaa69aa8", 177);
        let d = got(&pcm_train(&vec![r; 4], 320, 1000), "baldr_hcs528arf");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("0506A409", json!(21.1), json!(false))
        );
        not(
            &pcm_train(
                &vec![row("9966965559666955995595569555a6a66555aaaa699a8", 177); 4],
                320,
                1000,
            ),
            "baldr_hcs528arf",
        );
        // Amazon Basics example: id E4, 14 °C; an id starting with a 0 bit loses that line bit.
        for (h, id) in [("e400a30140ff", "E4"), ("6400a30140ff", "64")] {
            let d = got(&pcm_train(&vec![mc10(&bits(&hb(h))); 4], 550, 3000), "abmt");
            assert_eq!((d.id.as_str(), val(&d, "temperature_c")), (id, json!(14.0)));
        }
        not(
            &pcm_train(&vec![mc10(&bits(&hb("e400a30140ff"))); 3], 550, 3000),
            "abmt",
        );
        // RainPoint example (bytes as sent are bit-reversed): channel 2, 18 °C, 8 %.
        let frame = |h: &str| {
            let mut l = bits(&hb("aaaaaa"));
            l.extend([true, false, true, false, true, false]);
            l.extend(mc10(&bits(
                &hb(h).iter().map(|x| x.reverse_bits()).collect::<Vec<_>>(),
            )));
            pcm_train(&[l], 500, 3000)
        };
        let d = got(&frame("aa81f703b104001208005115"), "rainpoint_soil");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "moisture_pct")
            ),
            ("F703", Some("2"), json!(18.0), json!(8))
        );
        not(&frame("aa81f703b104001208005215"), "rainpoint_soil");
        // A Z-Wave 9.6 kbit/s frame heard at 868.4 MHz: chips of 52–104 µs each read as one
        // 500 µs chip, with a 1 ms gap before and after.
        let zwave: Vec<u32> = [&[104; 227][..], &[980], &[104; 393], &[984, 104, 10_000]].concat();
        assert!(rainpoint_soil(&pcm(&zwave, 500, 1500)).is_none());
    }
}
