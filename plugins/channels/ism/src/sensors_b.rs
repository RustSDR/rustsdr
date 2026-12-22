//! More BBQ / meat, pool, soil, tank and fridge sensors, mostly rare or US models: Acurite 00986
//! fridge/freezer and 01185M grill thermometers, Apollo Ultrasonic Smart oil tank monitor, Arexx
//! Multilogger (IP-HA90, IP-TH78EXT, TSN-70E), EN2058 four-probe and Esun EN2053 two-probe BBQ
//! thermometers, Firstline FWS802 pool thermometer, Gasmate BA1008, Hanwell ML/RL4000 Radiologger (raw counts), Maverick ET-73,
//! ET-732/733, XR-30 and XR-50, Opus / Imagintronix XT300 soil sensor, Oria WA150KM, RF-T0912 grill
//! thermometer, Rosstech DCU-706 (Sundance / Jacuzzi spa), Sensible Living Mini-Plant, Springfield
//! PreciseTemp soil sensor, ThermoPro TP211B and TP28b, TS-FT002 tank level meter and the WT0122 /
//! WT0124 pool thermometer, Apollo Ultrasonic Standard / Tekelek TEK377 and Kingspan / Watchman
//! Plus oil tank monitors, and the Typhur Sync Gold meat probe (80 kbit/s FSK: the front end's
//! FSK path resolves chips down to 6 µs, so it needs a sample rate of about 1 MS/s or more).
//!
//! Each decoder slices the burst its own way and checks the frame's CRC, sum, xor or parity before
//! it accepts. The Maverick ET-73, ET-732/733 and XR-30 frames carry no check: they need identical
//! repeats in one burst. The Apollo Standard, Watchman Plus and Firstline frames carry no check
//! either and may come only once: they pass strict gates (fixed bits, timing windows, exact
//! lengths, plausible ranges) and carry `unchecked: true`.
//!
//! shortcut: the ET-732/733 and XR-30 decode only when the repeats arrive in one burst; the
//! Watchman Plus pulse timing and the Firstline layout are unconfirmed. Revisit all of them with
//! captures.

use crate::decoders::{Decoded, Proto, Timing::*, bytes, crc8, p, word};
use crate::weather::{
    ANY, Row, bcd, lfsr16, mc_zerobit, nibble_sum, nrz, out, ppm, pwm, r1, repeated, sum, take,
};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    // FSK.
    p(
        "apollo_smart",
        ANY,
        None,
        Any,
        Some(|p| apollo_smart(&nrz(p, 500.0))),
    ),
    p(
        "arexx_ml",
        ANY,
        None,
        Any,
        Some(|p| arexx_ml(&nrz(p, 208.0))),
    ),
    p("en2058", ANY, None, Any, Some(|p| en2058(&nrz(p, 100.0)))),
    p(
        "maverick_xr30",
        ANY,
        None,
        Any,
        Some(|p| maverick_xr30(&nrz(p, 360.0))),
    ),
    p(
        "maverick_xr50",
        ANY,
        None,
        Any,
        Some(|p| maverick_xr50(&nrz(p, 107.0))),
    ),
    p(
        "thermopro_tp211b",
        ANY,
        None,
        Any,
        Some(|p| thermopro_tp211b(&nrz(p, 105.0))),
    ),
    p(
        "thermopro_tp28b",
        ANY,
        None,
        Any,
        Some(|p| thermopro_tp28b(&nrz(p, 105.0))),
    ),
    p(
        "hanwell_ml4000",
        ANY,
        None,
        Pwm(1000, 2000),
        Some(hanwell_ml4000),
    ),
    p(
        "typhur_sync_gold",
        ANY,
        None,
        Any,
        Some(|p| typhur_sync_gold(&nrz(p, 12.5))),
    ),
    p(
        "apollo_standard",
        ANY,
        None,
        Any,
        Some(|p| apollo_standard(&nrz(p, 500.0))),
    ),
    // OOK.
    p(
        "acurite_986",
        ANY,
        None,
        Ppm(520, 880),
        Some(|p| acurite_986(&ppm(p, 520, 880))),
    ),
    p(
        "acurite_01185m",
        ANY,
        None,
        Pwm(840, 2070),
        Some(|p| acurite_01185m(&inv(pwm(p, 840, 2070, 6600, 3000)))),
    ),
    p(
        "esun_en2053",
        ANY,
        None,
        Ppm(1024, 2000),
        Some(|p| esun_en2053(&ppm(p, 1024, 2000))),
    ),
    p(
        "maverick_et73",
        ANY,
        None,
        Ppm(1050, 2050),
        Some(|p| maverick_et73(&ppm(p, 1050, 2050))),
    ),
    p(
        "maverick_et73x",
        ANY,
        None,
        Any,
        Some(|p| maverick_et73x(&mc_zerobit(p, 230, 4000))),
    ),
    p(
        "springfield",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| springfield(&ppm(p, 2000, 4000))),
    ),
    p(
        "ts_ft002",
        ANY,
        None,
        Ppm(464, 948),
        Some(|p| ts_ft002(&ppm(p, 464, 948))),
    ),
    p(
        "gasmate_ba1008",
        ANY,
        None,
        Ppm(536, 1668),
        Some(|p| gasmate_ba1008(&ppm(p, 536, 1668))),
    ),
    p(
        "wt0122",
        ANY,
        None,
        Pwm(680, 1850),
        Some(|p| wt0122(&pwm(p, 680, 1850, 10_000, 4000))),
    ),
    // Short marks 420–544 µs, long 930–1260 µs.
    p(
        "opus_xt300",
        ANY,
        None,
        Pwm(420, 1260),
        Some(|p| opus_xt300(&pwm(p, 420, 1260, 0, 10_000))),
    ),
    p(
        "rf_t0912",
        ANY,
        None,
        Pwm(252, 736),
        Some(|p| rf_t0912(&inv(pwm(p, 252, 736, 980, 5000)))),
    ),
    p(
        "oria_wa150km",
        ANY,
        None,
        Any,
        Some(|p| oria_wa150km(&pcm(p, 490, 1500))),
    ),
    p(
        "rosstech_dcu706",
        ANY,
        None,
        Any,
        Some(|p| rosstech_dcu706(&pcm(p, 200, 2000))),
    ),
    p(
        "sensible_living",
        ANY,
        None,
        Any,
        Some(|p| sensible_living(&pcm(p, 1000, 5000))),
    ),
    p("watchman_plus", ANY, None, Any, Some(watchman_plus)),
    p("firstline", ANY, None, Ppm(2115, 3750), Some(firstline)),
];

// ---------------------------------------------------------------------------------------------
// Slicers and checks

/// OOK PCM at `t` µs a bit: a mark is that many 1s, a gap that many 0s; a gap over `limit` ends
/// the row.
fn pcm(p: &[u32], t: u32, limit: u32) -> Vec<Row> {
    let n = |w: u32| ((w + t / 2) / t).max(1) as usize;
    let mut rows = vec![Row::new()];
    for c in p.chunks(2) {
        let r = rows.last_mut().unwrap();
        r.extend(std::iter::repeat_n(true, n(c[0])));
        match c.get(1) {
            Some(&g) if g <= limit => r.extend(std::iter::repeat_n(false, n(g))),
            _ => rows.push(Row::new()),
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

fn inv(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|r| r.into_iter().map(|b| !b).collect())
        .collect()
}

/// `n` Manchester bits from line bit `at`: each pair must differ and gives its half `k` (0 = the
/// first); bits past the row's end read as 0.
fn mc(row: &[bool], at: usize, n: usize, k: usize) -> Option<Row> {
    let bit = |i: usize| row.get(i).copied().unwrap_or(false);
    (0..n)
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
fn frames(rows: &[Row], pat: &[u8], bits: usize, n: usize) -> Vec<Vec<u8>> {
    rows.iter()
        .flat_map(|r| {
            hits(r, pat, bits)
                .filter(|at| at + 8 * n <= r.len())
                .map(|at| take(r, at, n))
        })
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn f_to_c(f: f64) -> f64 {
    (f - 32.0) / 1.8
}

fn xor(b: &[u8]) -> u8 {
    b.iter().fold(0, |a, x| a ^ x)
}

/// CRC-8 with bits LSB first (`poly` as written MSB first), init 0.
fn crc8le(data: &[u8], poly: u8) -> u8 {
    let poly = poly.reverse_bits();
    data.iter().fold(0u8, |mut c, &b| {
        c ^= b;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ poly } else { c >> 1 };
        }
        c
    })
}

/// CRC-16, MSB first.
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

/// CRC-16, LSB first (`poly` already reflected).
fn crc16lsb(data: &[u8], poly: u16, init: u16) -> u16 {
    data.iter().fold(init, |mut c, &b| {
        c ^= b as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ poly } else { c >> 1 };
        }
        c
    })
}

/// The first item that occurs at least `n` times.
fn twice<T: PartialEq>(v: &[T], n: usize) -> Option<&T> {
    v.iter().find(|x| v.iter().filter(|y| y == x).count() >= n)
}

// ---------------------------------------------------------------------------------------------
// FSK

/// Apollo Ultrasonic Smart oil tank monitor (433 MHz, 500 µs bits): after 5558, 64 Manchester bits
/// (01 = 1) `id 32 | status | counter 4, ? 3, D8 | D7–D0 | CRC-8` (poly 0x31, LSB first, over all
/// 8 bytes = 0). Status 0x40 rapid sending, 0x20 ≠ 0x10 warm enough, 0x04 battery ok. D = distance
/// to the oil surface in cm, 0 = no reading.
fn apollo_smart(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0x55, 0x58], 16).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let b = bytes(&mc(r, at, 64, 1)?);
            if crc8le(&b, 0x31) != 0 || b[..4] == [0; 4] {
                return None;
            }
            let dist = ((b[5] & 1) as u16) << 8 | b[6] as u16;
            let mut d = Decoded::new("apollo_smart", hex(&b[..4]))
                .value("battery_low", json!(b[4] & 4 == 0))
                .value(
                    "temperature_ok",
                    json!((b[4] & 0x10 != 0) != (b[4] & 0x20 != 0)),
                )
                .value("rapid", json!(b[4] & 0x40 != 0));
            if dist != 0 {
                d = d.value("distance_cm", json!(dist));
            }
            Some(d)
        })
}

/// Line bits paired from both phases into Manchester runs: each pair whose halves differ gives its
/// second half; any other pair ends the run.
fn mc_runs(lines: &[Row]) -> Vec<Row> {
    let mut out = Vec::new();
    for l in lines {
        for ph in 0..2.min(l.len()) {
            let mut run = Row::new();
            for c in l[ph..].as_chunks::<2>().0 {
                if c[0] != c[1] {
                    run.push(c[1]);
                } else if !run.is_empty() {
                    out.push(std::mem::take(&mut run));
                }
            }
            out.push(run);
        }
    }
    out.retain(|r| r.len() >= 64);
    out
}

/// Arexx Multilogger (433 MHz, Manchester at 2400 bit/s): after AAAA55 (inverted data), `length
/// 5–7 | id 16 LE | value 16 | … | CRC-8` (poly 0x31, LSB first, over `length` bytes). Length 5: id
/// 2xxx = 1/128 °C, id 4xx0 = SHT10 0.01 °C − 40, id 4xx1 = SHT10 humidity; length 6: MCP9808
/// (alert in the top 3 bits); length 7: 24-bit id, odd = humidity, even = temperature.
fn arexx_ml(lines: &[Row]) -> Option<Decoded> {
    let runs = mc_runs(lines);
    runs.iter()
        .flat_map(|r| hits(r, &[0xAA, 0xAA, 0x55], 24).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let b = take(r, at, 9);
            let n = b[0] as usize;
            if !(5..=7).contains(&n) || at + 8 * (n + 1) > r.len() || crc8le(&b[..n], 0x31) != b[n]
            {
                return None;
            }
            let sht_rh = |s: u16| {
                let s = s as i16 as f64;
                json!((-2.0468 + 0.0367 * s - 1.5955e-6 * s * s).round() as i32)
            };
            let (id, s) = if n == 7 {
                (
                    u32::from_le_bytes([b[1], b[2], b[3], 0]),
                    u16::from_be_bytes([b[5], b[6]]),
                )
            } else {
                (
                    u16::from_le_bytes([b[1], b[2]]) as u32,
                    u16::from_be_bytes([b[3], b[4]]),
                )
            };
            let d = Decoded::new("arexx_ml", format!("{id:06X}"));
            Some(match n {
                5 if id & 0xF000 == 0x2000 => d.value(
                    "temperature_c",
                    json!((s as i16 as f64 / 128.0 * 100.0).round() / 100.0),
                ),
                5 if id & 0xF001 == 0x4000 => d.value("temperature_c", r1(s as f64 * 0.01 - 40.0)),
                5 if id & 0xF001 == 0x4001 => d.value("humidity", sht_rh(s)),
                6 => d
                    .value("temperature_c", json!(((s << 3) as i16 / 128) as f64))
                    .value("alert", json!(s >> 13 & 7)),
                7 if id & 1 == 1 => d.value("humidity", sht_rh(s)),
                7 => d.value("temperature_c", r1(s as f64 * 0.01 - 40.0)),
                _ => d.value("raw", json!(format!("{s:04X}"))),
            })
        })
}

/// EN2058 four-probe thermometer (100 µs bits): after 15 ones and 15 zeros, `AA × 5 | CA CA | id 24 |
/// 4 × temperature 16 (0.1 °F + 90 °F) | AA | sum`, sum = 0x56 + the id and temperature bytes.
fn en2058(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0xFF, 0xFE, 0, 0], 30).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            if at + 160 > r.len() || take(r, at, 7) != [0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xCA, 0xCA] {
                return None;
            }
            let (id, t) = (take(r, at + 56, 3), take(r, at + 80, 10));
            if t[8] != 0xAA || 0x56u8.wrapping_add(sum(&id)).wrapping_add(sum(&t[..8])) != t[9] {
                return None;
            }
            let mut d = Decoded::new("en2058", hex(&id));
            for k in 0..4 {
                let raw = u16::from_be_bytes([t[2 * k], t[2 * k + 1]]) as f64;
                d = d.value(
                    &format!("probe_{}_c", k + 1),
                    r1(f_to_c((raw - 900.0) / 10.0)),
                );
            }
            Some(d)
        })
}

/// Shared by the Maverick ET-732/733 and XR-30: state, two probes (°C + 532) and the session id
/// (the digest xor the LFSR-16 digest 0x8810 of the 24 bits before it, under `key`).
fn maverick(name: &'static str, b: &[u8], digest: u16, key: u16, init: u8) -> Decoded {
    let flags = b[0] >> 4;
    let t1 = ((b[0] & 0xF) as i32) << 6 | (b[1] >> 2) as i32;
    let t2 = ((b[1] & 3) as i32) << 8 | b[2] as i32;
    let id = lfsr16(&b[..3], 0x8810, key) ^ digest;
    Decoded::new(name, format!("{id:04X}"))
        .value(
            "state",
            json!(if flags == init {
                "init".to_string()
            } else {
                flags.to_string()
            }),
        )
        .value("probe_1_c", json!(t1 - 532))
        .value("probe_2_c", json!(t2 - 532))
}

/// Maverick XR-30 (360 µs bits): after AAAAAA D391D391, `state 4 | T1 10 | T2 10 | digest 16`;
/// state 5 = init. No check: the frame must come twice in the burst.
fn maverick_xr30(rows: &[Row]) -> Option<Decoded> {
    let f = frames(rows, &[0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91], 56, 5);
    let b = twice(&f, 2)?;
    Some(maverick(
        "maverick_xr30",
        b,
        u16::from_be_bytes([b[3], b[4]]),
        0x0D42,
        5,
    ))
}

/// Maverick XR-50 (EU, 107 µs bits): after D2AA2DD4, `id 16 | 4 × (flags 4 | T12 | high 12 | low
/// 12) | CRC-8` (poly 0x31 over all 23 bytes = 0), 0.1 °C + 50 °C; flags F = no probe.
fn maverick_xr50(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xD2, 0xAA, 0x2D, 0xD4], 32, 23)
        .into_iter()
        .find_map(|b| {
            if crc8(&b, 0x31) != 0 || b.iter().all(|&x| x == 0) {
                return None;
            }
            let c = |raw: u16| r1((raw as f64 - 500.0) / 10.0);
            let mut d = Decoded::new("maverick_xr50", hex(&b[..2]));
            for (k, q) in b[2..22].chunks(5).enumerate() {
                let n = k + 1;
                if q[0] >> 4 != 0xF {
                    d = d.value(
                        &format!("probe_{n}_c"),
                        c(((q[0] & 0xF) as u16) << 8 | q[1] as u16),
                    );
                }
                d = d
                    .value(
                        &format!("probe_{n}_hi_c"),
                        c((q[2] as u16) << 4 | (q[3] >> 4) as u16),
                    )
                    .value(
                        &format!("probe_{n}_lo_c"),
                        c(((q[3] & 0xF) as u16) << 8 | q[4] as u16),
                    );
            }
            Some(d)
        })
}

/// Per-bit xor words of the ThermoPro TP211B check (bit 0 = byte 0's MSB).
const TP211B: [u16; 48] = [
    0xC881, 0xC441, 0xC221, 0xC111, 0xC089, 0xC045, 0xC023, 0xC010, 0xC01F, 0xC00E, 0x6007, 0x9002,
    0x4801, 0x8401, 0xE201, 0xD101, 0xDE01, 0xCF01, 0xC781, 0xC3C1, 0xC1E1, 0xC0F1, 0xC079, 0xC03D,
    0xC029, 0xC015, 0xC00B, 0xC004, 0x6002, 0x3001, 0xB801, 0xFC01, 0xE801, 0xD401, 0xCA01, 0xC501,
    0xC281, 0xC141, 0xC0A1, 0xC051, 0xC061, 0xC031, 0xC019, 0xC00D, 0xC007, 0xC002, 0x6001, 0x9001,
];

/// ThermoPro TP211B (915 MHz, 105 µs bits): after 552DD4, `id 24 | battery 4, T12 (0.1 °C + 50 °C) |
/// AA | check 16`: 0x411B xor the word of every set bit of bytes 0–5.
fn thermopro_tp211b(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0x55, 0x2D, 0xD4], 24, 8)
        .into_iter()
        .find_map(|b| {
            let chk = (0..48)
                .filter(|i| b[i / 8] >> (7 - i % 8) & 1 == 1)
                .fold(0x411B, |c, i| c ^ TP211B[i]);
            if b[5] != 0xAA
                || b[..5] == [0; 5]
                || b[..5] == [0xFF; 5]
                || chk != u16::from_be_bytes([b[6], b[7]])
            {
                return None;
            }
            let raw = ((b[3] & 0xF) as u16) << 8 | b[4] as u16;
            Some(out(
                "thermopro_tp211b",
                hex(&b[..3]),
                Some((raw as f64 - 500.0) / 10.0),
                None,
                Some(b[3] & 0x80 != 0),
            ))
        })
}

/// ThermoPro TP28b (915 MHz, 105 µs bits): after D2AA2DD4, six temperatures (BCD, low byte first:
/// `28 21` = 212.8 °C) for probe 1 and 2 (reading, high, low alarm), flags 16, id 16, sum of bytes 0–15.
fn thermopro_tp28b(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xD2, 0xAA, 0x2D, 0xD4], 32, 17)
        .into_iter()
        .find_map(|b| {
            if sum(&b[..16]) != b[16] || b.iter().all(|&x| x == 0) {
                return None;
            }
            let t = |k: usize| r1(bcd(b[2 * k + 1]) as f64 * 10.0 + bcd(b[2 * k]) as f64 / 10.0);
            let keys = [
                "probe_1_c",
                "probe_1_hi_c",
                "probe_1_lo_c",
                "probe_2_c",
                "probe_2_hi_c",
                "probe_2_lo_c",
            ];
            let d = keys.iter().enumerate().fold(
                Decoded::new("thermopro_tp28b", hex(&b[14..16])),
                |d, (k, key)| d.value(key, t(k)),
            );
            Some(d.value("flags", json!(format!("{:02X}{:02X}", b[12], b[13]))))
        })
}

/// Hanwell ML/RL4000 Radiologger (434.075 MHz, FSK PWM 1 / 2 ms, sync 3 ms; a short mark is 0): 40
/// bits after the sync, each byte LSB first, `id | H8 | T8 | h4 t4 | sum`. Only the 12-bit raw counts
/// are shown: the calibration lives in the base station.
fn hanwell_ml4000(p: &[u32]) -> Option<Decoded> {
    // Which FSK tone is the mark is not known: try both.
    [p, p.get(1..).unwrap_or_default()]
        .iter()
        .flat_map(|q| inv(pwm(q, 1000, 2000, 3000, 10_000)))
        .find_map(|r| {
            let b: Vec<u8> = take(&r, 0, 5).iter().map(|x| x.reverse_bits()).collect();
            if r.len() != 40 || b[..4] == [0; 4] || sum(&b[..4]) != b[4] {
                return None;
            }
            Some(
                Decoded::new("hanwell_ml4000", hex(&b[..1]))
                    .value(
                        "humidity_raw",
                        json!((b[1] as u16) << 4 | (b[3] >> 4) as u16),
                    )
                    .value(
                        "temperature_raw",
                        json!((b[2] as u16) << 4 | (b[3] & 0xF) as u16),
                    ),
            )
        })
}

/// Typhur Sync Gold meat probe (Dual / Quad, 13 µs bits): after AA 5754, `id 24 | ? | status (bit 3 =
/// in the base) | ? | T1–T5 16 LE (0.01 °C) | ambient 16 LE (0.1 °C) | battery 16 LE (10 mV) |
/// counter 16 | CRC-16` (poly 0x8005, init 0, of bytes 0–21, high byte first).
fn typhur_sync_gold(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0x57, 0x54], 24, 24)
        .into_iter()
        .find_map(|b| {
            if crc16(&b[..22], 0x8005, 0) != u16::from_be_bytes([b[22], b[23]]) || b[..3] == [0; 3]
            {
                return None;
            }
            let le = |k: usize| u16::from_le_bytes([b[k], b[k + 1]]) as f64;
            let d = (0..5).fold(Decoded::new("typhur_sync_gold", hex(&b[..3])), |d, k| {
                d.value(&format!("probe_{}_c", k + 1), json!(le(6 + 2 * k) / 100.0))
            });
            Some(
                d.value("ambient_c", r1(le(16) / 10.0))
                    .value("battery_v", json!(le(18) / 100.0))
                    .value("in_base", json!(b[4] & 8 != 0)),
            )
        })
}

/// Apollo Ultrasonic Standard, Tekelek TEK377E (433 MHz FSK) and Beckett Rocket TEK377A (915 MHz
/// OOK) oil tank monitors, 500 µs bits: after `…5555 5D` or `…5555 62` (the last two line bits are
/// the first Manchester pair), 32 Manchester bits (01 = 1, up to 8 zero bits more) `id 16 | flags
/// | D7–D0`; flags 0x01 binding (then the last byte is a countdown), 0x02 D8, 0x08 leak / theft
/// alarm, 0x84 always 0. D = distance to the oil surface in cm, at most 305. No check.
fn apollo_standard(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| {
            hits(r, &[0x55, 0x5D], 16)
                .chain(hits(r, &[0x55, 0x62], 16))
                .map(move |at| (r, at - 2))
        })
        .find_map(|(r, at)| {
            // A clipped Smart frame holds this sync too.
            if at >= 24
                && hits(&r[at - 24..at], &[0x55, 0x55, 0x58], 24)
                    .next()
                    .is_some()
            {
                return None;
            }
            let n = (0..41)
                .take_while(|&j| mc(r, at + 2 * j, 1, 1).is_some())
                .count();
            let bits = mc(r, at, n, 1)?;
            let b = take(&bits, 0, 5);
            if !(32..=40).contains(&n)
                || b[4] & 0xFE != 0
                || b[2] & 0x84 != 0
                || r.len() < at + 2 * n + 2
            {
                return None;
            }
            let mut d = Decoded::new("apollo_standard", hex(&b[..2]))
                .value("alarm", json!(b[2] & 8 != 0))
                .value("unchecked", json!(true));
            let dist = ((b[2] & 2) as u16) << 7 | b[3] as u16;
            if b[2] & 1 != 0 {
                d = d.cmd("binding").value("binding_countdown", json!(b[3]));
            } else if dist > 305 {
                return None;
            } else if dist != 0 {
                d = d.value("distance_cm", json!(dist));
            }
            Some(d)
        })
}

// ---------------------------------------------------------------------------------------------
// OOK

/// Acurite 00986 fridge / freezer thermometer: PPM 520 / 880 µs, 40 bits, each byte LSB first,
/// `T (°F, sign and magnitude) | id 16 | status | CRC-8` (poly 0x07, LSB first, of bytes 0–3). The
/// last bit is often lost, so a CRC that matches with its top bit set also counts. Status bit 0 =
/// sensor 2 (freezer), bit 1 = battery low.
fn acurite_986(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (39..=43).contains(&r.len()))
        .find_map(|r| {
            let raw = take(r, 0, 5);
            if raw[..3] == [0; 3] || raw[..3] == [0xFF; 3] {
                return None;
            }
            let b: Vec<u8> = raw.iter().map(|x| x.reverse_bits()).collect();
            let c = crc8le(&b[..4], 0x07);
            if c != b[4] && c != b[4] | 0x80 {
                return None;
            }
            let f = (b[0] & 0x7F) as f64 * if b[0] & 0x80 != 0 { -1.0 } else { 1.0 };
            Some(
                out(
                    "acurite_986",
                    hex(&b[1..3]),
                    Some(f_to_c(f)),
                    None,
                    Some(b[3] & 2 != 0),
                )
                .channel(if b[3] & 1 != 0 { "2F" } else { "1R" }),
            )
        })
}

/// Acurite 01185M grill / meat thermometer: PWM 840 / 2070 µs (long = 1), sync 6.6 ms, 56 bits sent
/// 8 times, each byte LSB first, `id | battery 1, channel 4 | meat 16 | ambient 16 | sum` (0.1 °F
/// + 90 °F; 200 or below and 7000 or above = no reading).
fn acurite_01185m(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 56).find_map(|r| {
        let b: Vec<u8> = take(r, 0, 7).iter().map(|x| x.reverse_bits()).collect();
        if b[..6] == [0; 6] || sum(&b[..6]) != b[6] {
            return None;
        }
        let t =
            |raw: u16| (200 < raw && raw < 7000).then(|| r1(f_to_c((raw as f64 - 900.0) / 10.0)));
        let mut d = Decoded::new("acurite_01185m", hex(&b[..1]))
            .channel(b[1] & 0xF)
            .value("battery_low", json!(b[1] & 0x80 != 0));
        for (k, raw) in [("temperature_c", [b[2], b[3]]), ("ambient_c", [b[4], b[5]])] {
            if let Some(v) = t(u16::from_be_bytes(raw)) {
                d = d.value(k, v);
            }
        }
        Some(d)
    })
}

/// Esun EN2053 two-probe BBQ thermometer: PPM 1024 / 2000 µs, 40 bits sent 9 times, `C0 | P1 12 | P2
/// 12 | check` (whole °F, 0xFD6 = no probe); check bits 0–2 = sum of bytes 0–3, bits 4–7 = 1 for each
/// of those bytes with an even number of ones.
fn esun_en2053(rows: &[Row]) -> Option<Decoded> {
    let b = take(repeated(rows, 2, 40).filter(|r| r.len() == 40)?, 0, 5);
    let chk = (0..4).fold(sum(&b[..4]) & 7, |c, i| {
        c | (b[i].count_ones().is_multiple_of(2) as u8) << (4 + i)
    });
    if b[0] != 0xC0 || chk != b[4] {
        return None;
    }
    let mut d = Decoded::new("esun_en2053", "-".into());
    for (k, raw) in [
        (1, (b[1] as u16) << 4 | (b[2] >> 4) as u16),
        (2, ((b[2] & 0xF) as u16) << 8 | b[3] as u16),
    ] {
        if raw != 0xFD6 {
            d = d.value(&format!("probe_{k}_c"), r1(f_to_c(raw as f64)));
        }
    }
    Some(d)
}

/// Maverick ET-73: PPM 1050 / 2050 µs, 48 bits sent 3+ times, `id | T1 12 | T2 12 | ? 16`, 0.1 °C
/// signed. No check: three identical rows.
fn maverick_et73(rows: &[Row]) -> Option<Decoded> {
    let b = take(repeated(rows, 3, 48).filter(|r| r.len() == 48)?, 0, 6);
    if b[..4] == [0; 4] || b[..4] == [0xFF; 4] {
        return None;
    }
    let t = |hi: u8, lo: u8| r1((i16::from_be_bytes([hi, lo]) >> 4) as f64 / 10.0);
    Some(
        Decoded::new("maverick_et73", hex(&b[..1]))
            .value("probe_1_c", t(b[1], b[2] & 0xF0))
            .value("probe_2_c", t(b[2] << 4 | b[3] >> 4, b[3] << 4)),
    )
}

/// Maverick ET-732 / ET-733: zero-bit Manchester at 230 µs, 104 bits (`55 66 6A …`) that are again
/// Manchester (01 = 1): `FA8 | state 4 | T1 10 | T2 10 | digest 16`; state 7 = init. No check: the
/// message must come twice in the burst.
fn maverick_et73x(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<&Row> = rows
        .iter()
        .filter(|r| r.len() == 104 && take(r, 0, 3) == [0x55, 0x66, 0x6A])
        .collect();
    let b = bytes(&mc(twice(&ok, 2)?, 0, 52, 1)?);
    let digest = ((b[4] & 0xF) as u16) << 12 | (b[5] as u16) << 4 | (b[6] >> 4) as u16;
    let p: Vec<u8> = (0..3).map(|i| b[1 + i] << 4 | b[2 + i] >> 4).collect();
    Some(maverick("maverick_et73x", &p, digest, 0xDD38, 7))
}

/// Springfield PreciseTemp soil sensor: PPM 2 / 4 ms, 36–37 bits sent 3+ times, `id | battery,
/// button, channel 2 | T12 (0.1 °C signed) | moisture (× 10 %) | check | ?`; the xor of nibbles 0–7 is 0.
fn springfield(rows: &[Row]) -> Option<Decoded> {
    let r: Vec<&[bool]> = rows
        .iter()
        .filter(|r| r.len() == 36 || r.len() == 37)
        .map(|r| &r[..36])
        .collect();
    let b = take(twice(&r, 3)?, 0, 5);
    let x = xor(&b[..4]);
    let t = (i16::from_be_bytes([b[1] << 4 | b[2] >> 4, b[2] << 4]) >> 4) as f64 / 10.0;
    let moist = (b[3] >> 4) * 10;
    if x >> 4 != x & 0xF
        || b[..4] == [0; 4]
        || b[..4] == [0xFF; 4]
        || !(-30.0..=70.0).contains(&t)
        || moist > 100
    {
        return None;
    }
    Some(
        out(
            "springfield",
            hex(&b[..1]),
            Some(t),
            None,
            Some(b[1] & 0x80 != 0),
        )
        .channel((b[1] >> 4 & 3) + 1)
        .value("moisture_pct", json!(moist))
        .value("button", json!(b[1] & 0x40 != 0)),
    )
}

/// TS-FT002 ultrasonic tank level meter: PPM 464 / 948 µs, 72 bits (the first one or two may be
/// lost), each byte LSB first, `FA | id | 11 | D (12 bits, cm; 0x5DC = none) | battery 4 | interval
/// 4 | T12 (0.1 °C + 40 °C; 0x3E8 = none) | ? | xor`: all 9 bytes xor to 0 as sent.
fn ts_ft002(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let pre: &[bool] = match r.len() {
            72 => &[],
            71 => &[false],
            70 => &[true, false],
            _ => return None,
        };
        let raw = take(&[pre, r].concat(), 0, 9);
        let b: Vec<u8> = raw.iter().map(|x| x.reverse_bits()).collect();
        if xor(&raw) != 0 || b[2] != 0x11 {
            return None;
        }
        let depth = (b[3] as u16) << 4 | (b[4] & 0xF) as u16;
        let temp = (b[6] as u16) << 4 | (b[5] & 0xF) as u16;
        let interval = match b[5] >> 4 {
            i if i & 7 == 7 => 5,
            i if i & 8 != 0 => 30,
            0 => 180,
            _ => 0,
        };
        let mut d = Decoded::new("ts_ft002", hex(&b[1..2]));
        if depth != 0x5DC {
            d = d.value("depth_cm", json!(depth));
        }
        if temp != 0x3E8 {
            d = d.value("temperature_c", r1((temp as f64 - 400.0) / 10.0));
        }
        Some(d.value("interval_s", json!(interval)))
    })
}

/// Gasmate BA1008 meat thermometer: PPM 536 / 1668 µs, 32 bits `F, ? sign H | T T (BCD whole °C) | ?
/// 12 | check` (no id); the nibbles sum to 0xC mod 16.
fn gasmate_ba1008(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 32).find_map(|r| {
        let b = take(r, 0, 4);
        if b[0] & 0xF8 != 0xF0 || nibble_sum(&b) & 0xF != 0xC || b[1] >> 4 > 9 || b[1] & 0xF > 9 {
            return None;
        }
        let t = (b[0] & 3) as i32 * 100 + bcd(b[1]);
        Some(out(
            "gasmate_ba1008",
            "-".into(),
            Some(if b[0] & 4 != 0 { -t } else { t } as f64),
            None,
            None,
        ))
    })
}

/// WT0122 / WT0124 pool thermometer: PWM 680 / 1850 µs (short = 1), 49 bits `5 | id 8 | T12 (0.1 °C,
/// 0x990 = 0 °C) | ? 2, channel 2, F | xor | sum | 1`; xor = bytes 0–3 xored, sum = their sum with
/// the carry added back, plus the xor byte.
fn wt0122(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| r.len() == 49 && r[48])
        .find_map(|r| {
            let b = take(r, 0, 6);
            let s = b[..4].iter().map(|&x| x as u16).sum::<u16>();
            if b[0] >> 4 != 5 || xor(&b[..4]) != b[4] || (s + (s >> 8) + b[4] as u16) as u8 != b[5]
            {
                return None;
            }
            let raw = ((b[1] & 0xF) as u16) << 8 | b[2] as u16;
            Some(
                out(
                    "wt0122",
                    hex(&[b[0] << 4 | b[1] >> 4]),
                    Some((raw as f64 - 2448.0) / 10.0),
                    None,
                    None,
                )
                .channel(b[3] >> 4 & 3),
            )
        })
}

/// Opus / Imagintronix XT300 (XH300) soil sensor: PWM (short mark = 1), 48 bits `FF | 010101 CC |
/// moisture % | T + 40 °C | ? | sum of bytes 1–4`.
fn opus_xt300(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 48).find_map(|r| {
        let b = take(r, 0, 6);
        if b[0] != 0xFF || b[1] & 0xFC != 0x54 || sum(&b[1..5]) != b[5] || b[2] > 101 || b[3] > 140
        {
            return None;
        }
        Some(
            out(
                "opus_xt300",
                "-".into(),
                Some(b[3] as f64 - 40.0),
                None,
                None,
            )
            .channel(b[1] & 3)
            .value("moisture_pct", json!(b[2])),
        )
    })
}

/// RF-T0912 grill thermometer (Yangzhou Fupond): PWM 252 / 736 µs (long = 1), sync 980 µs, 24 bits
/// sent 10 times, `T16 (whole °F, signed; −1029 = no probe) | sum of bytes 0–1` (not 0). Two
/// identical rows.
fn rf_t0912(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<Vec<u8>> = rows
        .iter()
        .filter(|r| r.len() == 24)
        .map(|r| take(r, 0, 3))
        .filter(|b| b[0].wrapping_add(b[1]) == b[2] && b[2] != 0)
        .collect();
    let b = twice(&ok, 2)?;
    let f = i16::from_be_bytes([b[0], b[1]]);
    let d = Decoded::new("rf_t0912", "-".into()).value("probe", json!(f != -1029));
    Some(if f == -1029 {
        d
    } else {
        d.value("temperature_c", r1(f_to_c(f as f64)))
    })
}

/// Oria WA150KM fridge / freezer thermometer: PCM 490 µs, a 227-bit row starting AAAAAA with 0x69
/// at byte 27; Manchester (10 = 1), then each byte LSB first: `FF FF FF | type | ? | channel | id |
/// tenths | BCD °C | sign 0x08 | ? | check | ? | 65`. Check: in the bytes as sent, the sum of nibbles
/// 7–21 (each bit-reversed) = nibbles 22 (low) and 23 (high), bit-reversed.
fn oria_wa150km(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (224..=232).contains(&r.len()))
        .find_map(|r| {
            let raw = take(r, 0, 28);
            if raw[..3] != [0xAA; 3] || raw[27] != 0x69 {
                return None;
            }
            let m = bytes(&mc(r, 0, 112, 0)?);
            let nib = |k: usize| {
                (if k.is_multiple_of(2) {
                    m[k / 2] >> 4
                } else {
                    m[k / 2] & 0xF
                })
                .reverse_bits()
                    >> 4
            };
            let chk = (7..22).map(nib).fold(0u8, |a, n| a.wrapping_add(n));
            if chk != nib(22) | nib(23) << 4 {
                return None;
            }
            let b: Vec<u8> = m.iter().map(|x| x.reverse_bits()).collect();
            let t = bcd(b[8]) as f64 + (b[7] >> 4) as f64 / 10.0;
            Some(
                out(
                    "oria_wa150km",
                    hex(&b[6..7]),
                    Some(if b[9] & 8 != 0 { -t } else { t }),
                    None,
                    None,
                )
                .channel((b[5] >> 4) + 1),
            )
        })
}

/// Rosstech DCU-706 spa controller (Sundance / Jacuzzi): PCM 200 µs, 5 UART bytes (start 1, 8 bits
/// MSB first, parity = 1 for an odd number of ones, stop 0) `type (BA data, 9A bond) | id 16 | water
/// °F | FF xor bytes 0–3`.
fn rosstech_dcu706(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (54..=300).contains(&r.len()))
        .find_map(|r| {
            let at = hits(r, &[0xDD, 0x40], 11)
                .chain(hits(r, &[0xCD, 0x00], 11))
                .map(|i| i - 11)
                .find(|&i| i + 54 <= r.len())?;
            let bit = |i: usize| r.get(i).copied().unwrap_or(false);
            let b: Vec<u8> = (0..5)
                .map(|k| {
                    let i = at + 11 * k;
                    let x = (1..9).fold(0u8, |a, j| a << 1 | bit(i + j) as u8);
                    (bit(i) && bit(i + 9) == (x.count_ones() % 2 == 1) && !bit(i + 10)).then_some(x)
                })
                .collect::<Option<_>>()?;
            if b[4] != 0xFF ^ xor(&b[..4]) {
                return None;
            }
            let d = Decoded::new("rosstech_dcu706", hex(&b[1..3]));
            Some(if b[0] == 0xBA {
                d.value("temperature_c", r1(f_to_c(b[3] as f64)))
            } else {
                d.cmd("bond")
            })
        })
}

/// RadioHead ASK 4-to-6 symbols (3 ones and 3 zeros each).
const RH_SYMBOLS: [u8; 16] = [
    0x0D, 0x0E, 0x13, 0x15, 0x16, 0x19, 0x1A, 0x1C, 0x23, 0x25, 0x26, 0x29, 0x2A, 0x2C, 0x32, 0x34,
];

/// Sensible Living Mini-Plant moisture sensor: RadioHead ASK at 1000 µs (PCM): after the training
/// bits and start symbol (`…5551CD`), bytes as two 6-bit symbols each sent LSB first, `length | house
/// | module 16 | type | count | alarms | value 16 | battery 16 (10 mV) | CRC-16` (X.25: poly 0x8408 LSB
/// first, init FFFF, inverted, low byte first).
fn sensible_living(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .flat_map(|r| hits(r, &[0x55, 0x55, 0x55, 0x51, 0xCD], 40).map(move |at| (r, at)))
        .find_map(|(r, at)| {
            let sym = |i: usize| {
                let s = (0..6).fold(0u8, |a, k| {
                    a | (r.get(i + k).copied().unwrap_or(false) as u8) << k
                });
                RH_SYMBOLS.iter().position(|&x| x == s).map(|n| n as u8)
            };
            let byte = |k: usize| Some(sym(at + 12 * k)? << 4 | sym(at + 12 * k + 6)?);
            let n = byte(0)? as usize;
            if !(13..=60).contains(&n) {
                return None;
            }
            let b: Vec<u8> = (0..n).map(byte).collect::<Option<_>>()?;
            if !crc16lsb(&b[..n - 2], 0x8408, 0xFFFF) != u16::from_le_bytes([b[n - 2], b[n - 1]]) {
                return None;
            }
            Some(
                Decoded::new("sensible_living", hex(&b[2..4]))
                    .channel(b[1])
                    .value("sensor_type", json!(b[4]))
                    .value("value", json!(u16::from_be_bytes([b[7], b[8]])))
                    .value("alarms", json!(b[6]))
                    .value(
                        "battery_mv",
                        json!(u16::from_be_bytes([b[9], b[10]]) as u32 * 10),
                    ),
            )
        })
}

/// Kingspan / Watchman Plus (Niveau) oil tank monitor, older probe type: OOK, ~800 µs chips, a bit
/// lasts 4 chips (~3.3 ms, 1) or 5 chips (~4.1 ms, 0); 64 bits `1 × 12, 0 | id 8, 10 | id 8, 10 |
/// id 8, 10 | level 4 (LSB first; 10 = full) | ? 3 | battery low | 10 | ? 11`. Serial = the 24 id
/// bits reversed as 8 octal digits. No check: the four `10` markers, the level and exact length.
fn watchman_plus(p: &[u32]) -> Option<Decoded> {
    // Bits by their period (mark + gap); the last mark's gap is the closing gap.
    let mut rows = vec![Row::new()];
    for c in p.chunks(2) {
        let t = c[0] + c.get(1).copied().unwrap_or(0);
        match t {
            2970..=3630 => rows.last_mut().unwrap().push(true),
            3700..=4520 => rows.last_mut().unwrap().push(false),
            _ => rows.push(Row::new()),
        }
    }
    rows.iter()
        .filter(|r| r.len() == 63 || r.len() == 64)
        .find_map(|r| {
            let f = |at: usize, n: usize| word(&r[at..at + n]) as u32;
            if f(0, 13) != 0x1FFE || [21, 31, 41, 51].iter().any(|&at| f(at, 2) != 0b10) {
                return None;
            }
            let level = (0..4).fold(0, |a, k| a | (r[43 + k] as u32) << k);
            if level > 10 {
                return None;
            }
            let id = (f(13, 8) << 16 | f(23, 8) << 8 | f(33, 8)).reverse_bits() >> 8;
            let serial: String = (0..8)
                .rev()
                .map(|n| char::from(b'0' + (id >> (3 * n) & 7) as u8))
                .collect();
            Some(
                Decoded::new("watchman_plus", serial)
                    .value(
                        "level",
                        json!(if level == 10 {
                            "F".to_string()
                        } else {
                            level.to_string()
                        }),
                    )
                    .value("battery_low", json!(r[50]))
                    .value("unchecked", json!(true)),
            )
        })
}

/// Firstline FWS802 pool thermometer: PPM, marks under 540 µs, gap 1830–2400 µs = 0, 3420–4080 µs
/// = 1; 32 bits sent at least twice; temperature in bits 0–11 (bit 11 = minus, tenths), id = bits
/// 2–13, bit 15 = battery low. The layout is unconfirmed and has no check: two identical rows and
/// −40…60 °C.
fn firstline(p: &[u32]) -> Option<Decoded> {
    let mut rows = vec![Row::new()];
    for c in p.chunks(2) {
        match (c[0], c.get(1).copied().unwrap_or(0)) {
            (..540, 1830..=2400) => rows.last_mut().unwrap().push(false),
            (..540, 3420..=4080) => rows.last_mut().unwrap().push(true),
            _ => rows.push(Row::new()),
        }
    }
    let ok: Vec<&Row> = rows.iter().filter(|r| r.len() == 32).collect();
    let s = word(twice(&ok, 2)?) as u32;
    let t = (s & 0x7FF) as f64 / 10.0 * if s & 0x800 != 0 { -1.0 } else { 1.0 };
    if !(-40.0..=60.0).contains(&t) {
        return None;
    }
    Some(
        out(
            "firstline",
            format!("{:03X}", s >> 2 & 0xFFF),
            Some(t),
            None,
            Some(s & 0x8000 != 0),
        )
        .value("unchecked", json!(true)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::route;
    use crate::tpms::synth::{bits, mca, pulses};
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

    fn bitrow(b: &[u8], n: usize) -> Row {
        bits(b)[..n].to_vec()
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

    #[test]
    fn apollo_smart_example() {
        // Example message: id 5558BD01, rapid, 97 cm.
        let r = crate::weather::tests::row("5555589999996a6559aaa99996a55696a9a5963c", 158);
        let d = got(&pulses(&r, 500), "apollo_smart");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "distance_cm"),
                val(&d, "rapid"),
                val(&d, "battery_low")
            ),
            ("5558BD01", json!(97), json!(true), json!(false))
        );
        let mut bad = r;
        bad[100] = !bad[100];
        bad[101] = !bad[101];
        not(&pulses(&bad, 500), "apollo_smart");
    }

    #[test]
    fn arexx_examples() {
        // Example messages (Manchester data before the inversion).
        let burst = |h: &str| {
            let mut l = mca(&bits(&hb(h)));
            l.extend([true, false, true, false]);
            pulses(&l, 208)
        };
        let d = got(&burst("55555555aa f8 71fe fedf f777 5b a4 ff"), "arexx_ml");
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c")),
            ("01018E", json!(-18.2))
        );
        let d = got(
            &burst("55555555aa fa 15b2 e90f 6c ff faf7 7b1c e3"),
            "arexx_ml",
        );
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c")),
            ("004DEA", json!(18.7))
        );
        not(
            &burst("55555555aa fa 15b2 e90f 6d ff faf7 7b1c e3"),
            "arexx_ml",
        );
    }

    #[test]
    fn en2058_frame() {
        // Built from the layout: id 123456, probes 70, 100.5, 32 and 212 °F.
        let mut b = hb("aaaaaaaaaacaca 123456");
        for f in [70.0, 100.5, 32.0, 212.0] {
            b.extend((((f + 90.0) * 10.0) as u16).to_be_bytes());
        }
        b.push(0xAA);
        b.push(0x56u8.wrapping_add(sum(&b[7..18])));
        b.extend([0, 1, 2, 3, 4, 5, 6, 7]);
        let mut l: Row = bitrow(&[0xFF, 0xFE, 0, 0], 30);
        l.extend(bits(&b));
        let d = got(&pulses(&l, 100), "en2058");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "probe_1_c"),
                val(&d, "probe_3_c"),
                val(&d, "probe_4_c")
            ),
            ("123456", json!(21.1), json!(0.0), json!(100.0))
        );
        let mut bad = l;
        bad[130] = !bad[130];
        not(&pulses(&bad, 100), "en2058");
    }

    #[test]
    fn maverick_xr30_repeats() {
        // Built from the layout: state 0, 25 and 180 °C, session id 0x1234.
        let (t1, t2) = (25 + 532u32, 180 + 532u32);
        let p = [
            (t1 >> 6) as u8,
            ((t1 & 0x3F) << 2 | t2 >> 8) as u8,
            t2 as u8,
        ];
        let dg = lfsr16(&p, 0x8810, 0x0D42) ^ 0x1234;
        let msg = [
            hb("aaaaaaaad391d391"),
            p.to_vec(),
            dg.to_be_bytes().to_vec(),
            vec![0],
        ]
        .concat();
        let d = got(
            &pulses(&bits(&[msg.clone(), msg.clone()].concat()), 360),
            "maverick_xr30",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "probe_1_c"),
                val(&d, "probe_2_c"),
                val(&d, "state")
            ),
            ("1234", json!(25), json!(180), json!("0"))
        );
        not(&pulses(&bits(&msg), 360), "maverick_xr30");
    }

    #[test]
    fn maverick_xr50_examples() {
        let ex = |h: &str| pulses(&bits(&hb(h)), 107);
        let d = got(
            &ex("555555555555555a5545ba8100de0008343e9e001234821e000b543e9e0014a0ce4d401555400000"),
            "maverick_xr50",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "probe_1_c"),
                val(&d, "probe_2_hi_c"),
                val(&d, "probe_2_lo_c")
            ),
            ("0806", Value::Null, json!(183.0), json!(54.0))
        );
        // Built from the layout: probe 1 in range at 61.5 °C.
        let mut b = hb("0806 c4 5b 41 a1 f4 f0 00 41 a3 e8 f0 00 41 a3 e8 f0 00 41 a3 e8");
        b.push(crc8(&b, 0x31));
        let d = got(&fsk("aaaaaaaad2aa2dd4", &b, 107), "maverick_xr50");
        assert_eq!(val(&d, "probe_1_c"), json!(61.5));
        b[3] ^= 1;
        not(&fsk("aaaaaaaad2aa2dd4", &b, 107), "maverick_xr50");
    }

    #[test]
    fn thermopro_tp211b_examples() {
        let d = got(
            &fsk("aaaaaa552dd4", &hb("011ed6036caa14ff"), 105),
            "thermopro_tp211b",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("011ED6", json!(37.6), json!(false))
        );
        let d = got(
            &fsk("aaaaaa552dd4", &hb("011ed602faaac41e"), 105),
            "thermopro_tp211b",
        );
        assert_eq!(val(&d, "temperature_c"), json!(26.2));
        not(
            &fsk("aaaaaa552dd4", &hb("011ed602fbaac41e"), 105),
            "thermopro_tp211b",
        );
    }

    #[test]
    fn thermopro_tp28b_examples() {
        let ex = |h: &str| fsk("aaaaaad2aa2dd4", &hb(h), 105);
        let d = got(
            &ex("2802 0626 0000 2802 1107 0000 a290 6d70 a702 000000000000 aaaa"),
            "thermopro_tp28b",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "probe_1_c"),
                val(&d, "probe_1_hi_c"),
                val(&d, "probe_2_hi_c")
            ),
            ("6D70", json!(22.8), json!(260.6), json!(71.1))
        );
        let d = got(
            &ex("2217 0626 0000 3102 1107 0000 a290 6d70 bf02 000000000000 aaaa"),
            "thermopro_tp28b",
        );
        assert_eq!(val(&d, "probe_1_c"), json!(172.2));
        not(
            &ex("2217 0626 0000 3102 1107 0000 a290 6d70 be02 000000000000 aaaa"),
            "thermopro_tp28b",
        );
    }

    #[test]
    fn hanwell_frame() {
        // Built from the layout: id 0x2A, raw humidity 0x5A3, temperature 0x7C1.
        let mut b = vec![0x2A, 0x5A, 0x7C, 0x31];
        b.push(sum(&b));
        let r: Row = bits(&b.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>());
        let pre: Vec<u32> = [1000; 48].into_iter().chain([3000, 1000]).collect();
        let train = pwm_train(
            std::slice::from_ref(&r),
            [2000, 1000],
            [1000, 2000],
            &pre,
            1000,
        );
        let d = got(&train, "hanwell_ml4000");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "humidity_raw"),
                val(&d, "temperature_raw")
            ),
            ("2A", json!(0x5A3), json!(0x7C1))
        );
        let mut bad = r;
        bad[20] = !bad[20];
        not(
            &pwm_train(&[bad], [2000, 1000], [1000, 2000], &pre, 1000),
            "hanwell_ml4000",
        );
    }

    /// Acurite 986 packets: 2 short and 4 long sync pulses, then 40 bits, back to back.
    fn acurite_986_train(b: &[u8], n: usize) -> Vec<u32> {
        let raw: Vec<u8> = b.iter().map(|x| x.reverse_bits()).collect();
        let mut p = Vec::new();
        for _ in 0..n {
            p.extend([216, 276, 216, 276]);
            (0..4).for_each(|_| p.extend([1600, 1560]));
            bits(&raw)
                .iter()
                .for_each(|&x| p.extend([220, if x { 880 } else { 520 }]));
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    #[test]
    fn acurite_986_frames() {
        // Built from the layout: freezer sensor, −5 °F, battery low.
        let mut b = vec![0x85, 0x12, 0x34, 0x03];
        b.push(crc8le(&b, 0x07));
        let d = got(&acurite_986_train(&b, 2), "acurite_986");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "battery_low")
            ),
            ("1234", Some("2F"), json!(-20.6), json!(true))
        );
        b[4] ^= 0x10;
        not(&acurite_986_train(&b, 2), "acurite_986");
    }

    #[test]
    fn acurite_01185m_frame() {
        // Built from the layout: id 0x5C, channel 6, meat 100 °F, ambient unplugged (0x1B58).
        let mut b = vec![0x5C, 0x06, 0x07, 0x6C, 0x1B, 0x58];
        b.push(sum(&b));
        let r = bits(&b.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>());
        let train = |r: &Row| {
            pwm_train(
                &vec![r.clone(); 8],
                [2070, 800],
                [840, 2028],
                &[6600, 4080],
                2028,
            )
        };
        let d = got(&train(&r), "acurite_01185m");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "ambient_c")
            ),
            ("5C", Some("6"), json!(37.8), Value::Null)
        );
        let mut bad = r;
        bad[30] = !bad[30];
        not(&train(&bad), "acurite_01185m");
    }

    #[test]
    fn esun_en2053_frame() {
        // Built from the layout: probe 1 at 212 °F, probe 2 unplugged.
        let mut b = vec![0xC0, 0x0D, 0x4F, 0xD6];
        let chk = (0..4).fold(sum(&b) & 7, |c, i| {
            c | (b[i].count_ones().is_multiple_of(2) as u8) << (4 + i)
        });
        b.push(chk);
        let d = got(
            &ppm_train(&vec![bits(&b); 9], 436, 1024, 2000, 3952),
            "esun_en2053",
        );
        assert_eq!(
            (val(&d, "probe_1_c"), val(&d, "probe_2_c")),
            (json!(100.0), Value::Null)
        );
        b[4] ^= 0x80;
        not(
            &ppm_train(&vec![bits(&b); 9], 436, 1024, 2000, 3952),
            "esun_en2053",
        );
    }

    #[test]
    fn maverick_et73_example() {
        let r = bits(&hb("680001 0b90fc"));
        let d = got(
            &ppm_train(&vec![r.clone(); 4], 500, 1050, 2050, 4050),
            "maverick_et73",
        );
        assert_eq!(
            (d.id.as_str(), val(&d, "probe_1_c"), val(&d, "probe_2_c")),
            ("68", json!(0.0), json!(26.7))
        );
        not(
            &ppm_train(&vec![r; 2], 500, 1050, 2050, 4050),
            "maverick_et73",
        );
    }

    #[test]
    fn maverick_et73x_repeats() {
        // Built from the layout: state 2, 21 and 140 °C, session id 0xBEEF.
        let (t1, t2) = (21 + 532u64, 140 + 532u64);
        let p = 2 << 20 | t1 << 10 | t2;
        let pb = [(p >> 16) as u8, (p >> 8) as u8, p as u8];
        let dg = (lfsr16(&pb, 0x8810, 0xDD38) ^ 0xBEEF) as u64;
        let data = (0xFA8u64 << 40 | p << 16 | dg) << 12;
        // Inner Manchester (1 = 01), then the zero-bit line (1 = 10).
        let inner: Row = bits(&data.to_be_bytes())[..52]
            .iter()
            .flat_map(|&x| [!x, x])
            .collect();
        let msg = |n: usize| {
            let mut p = Vec::new();
            for _ in 0..n {
                (0..8).for_each(|_| p.extend([230, 5000]));
                let mut q = pulses(&mca(&inner), 230);
                *q.last_mut().unwrap() = 5000;
                p.extend(q);
            }
            *p.last_mut().unwrap() = 10_000;
            p
        };
        let d = got(&msg(4), "maverick_et73x");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "probe_1_c"),
                val(&d, "probe_2_c"),
                val(&d, "state")
            ),
            ("BEEF", json!(21), json!(140), json!("2"))
        );
        not(&msg(1), "maverick_et73x");
    }

    #[test]
    fn springfield_frames() {
        // Built from the layout: id 0x5A, channel 2, 21.5 °C, 60 %.
        let mut b = vec![0x5A, 0x10, 0xD7, 0x60, 0x00];
        b[3] |= xor(&b[..4]) >> 4 ^ xor(&b[..4]) & 0xF;
        let rows = |b: &[u8]| [bitrow(b, 37), bitrow(b, 37), bitrow(b, 37), bitrow(b, 36)];
        let d = got(&ppm_train(&rows(&b), 500, 2000, 4000, 9000), "springfield");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "moisture_pct")
            ),
            ("5A", Some("2"), json!(21.5), json!(60))
        );
        b[3] ^= 1;
        not(&ppm_train(&rows(&b), 500, 2000, 4000, 9000), "springfield");
    }

    #[test]
    fn ts_ft002_frame() {
        // Built from the layout: id 0x42, 150 cm, 21.5 °C, every 180 s.
        let l: [u8; 8] = [0xFA, 0x42, 0x11, 150 >> 4, 150 & 0xF, 0x7, 0x26, 0];
        let mut raw: Vec<u8> = l.iter().map(|x| x.reverse_bits()).collect();
        raw.push(xor(&raw));
        let d = got(
            &ppm_train(&vec![bits(&raw); 2], 500, 464, 948, 1876),
            "ts_ft002",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "depth_cm"),
                val(&d, "temperature_c"),
                val(&d, "interval_s")
            ),
            ("42", json!(150), json!(21.5), json!(180))
        );
        // The first bit lost.
        got(
            &ppm_train(&[bits(&raw)[1..].to_vec()], 500, 464, 948, 1876),
            "ts_ft002",
        );
        raw[3] ^= 1;
        not(
            &ppm_train(&vec![bits(&raw); 2], 500, 464, 948, 1876),
            "ts_ft002",
        );
    }

    #[test]
    fn gasmate_examples() {
        for (h, t) in [("F4040BFB", -4.0), ("F4100BEF", -10.0), ("F0230FDC", 23.0)] {
            let d = got(
                &ppm_train(&[bits(&hb(h))], 500, 536, 1668, 10_000),
                "gasmate_ba1008",
            );
            assert_eq!(val(&d, "temperature_c"), json!(t));
        }
        not(
            &ppm_train(&[bits(&hb("F0230FDD"))], 500, 536, 1668, 10_000),
            "gasmate_ba1008",
        );
    }

    #[test]
    fn wt0122_example() {
        // Example row: 26.6 °C, channel 1.
        let r = bitrow(&hb("5eba9a9fe13480"), 49);
        let train = |r: &Row| {
            pwm_train(
                &vec![r.clone(); 2],
                [680, 1850],
                [1850, 680],
                &[9000, 1000],
                1850,
            )
        };
        let d = got(&train(&r), "wt0122");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c")
            ),
            ("EB", Some("1"), json!(26.6))
        );
        let mut bad = r;
        bad[20] = !bad[20];
        not(&train(&bad), "wt0122");
    }

    #[test]
    fn opus_xt300_frame() {
        // Built from the layout (timing from a capture): channel 2, 45 %, 20 °C.
        let mut b = vec![0xFF, 0x56, 45, 60, 0xFF];
        b.push(sum(&b[1..]));
        let train = |b: &[u8]| pwm_train(&[bits(b)], [420, 870], [1260, 870], &[], 870);
        let d = got(&train(&b), "opus_xt300");
        assert_eq!(
            (
                d.channel.as_deref(),
                val(&d, "moisture_pct"),
                val(&d, "temperature_c")
            ),
            (Some("2"), json!(45), json!(20.0))
        );
        b[5] ^= 1;
        not(&train(&b), "opus_xt300");
    }

    #[test]
    fn rf_t0912_frames() {
        let row = |f: i16, s: u8| {
            let [h, l] = f.to_be_bytes();
            bits(&[h, l, h.wrapping_add(l).wrapping_add(s)])
        };
        let train = |r: Row| pwm_train(&vec![r; 10], [736, 252], [252, 736], &[980, 736], 1000);
        let d = got(&train(row(200, 0)), "rf_t0912");
        assert_eq!(val(&d, "temperature_c"), json!(93.3));
        let d = got(&train(row(-1029, 0)), "rf_t0912");
        assert_eq!(
            (val(&d, "probe"), val(&d, "temperature_c")),
            (json!(false), Value::Null)
        );
        not(&train(row(200, 1)), "rf_t0912");
    }

    /// An Oria frame (layout bytes) as the line bits it is sent as, its check filled in.
    fn oria_line(b: &[u8; 14]) -> Row {
        let mut m: Vec<u8> = b.iter().map(|x| x.reverse_bits()).collect();
        let nib = |m: &[u8], k: usize| {
            (if k.is_multiple_of(2) {
                m[k / 2] >> 4
            } else {
                m[k / 2] & 0xF
            })
            .reverse_bits()
                >> 4
        };
        let chk = (7..22)
            .map(|k| nib(&m, k))
            .fold(0u8, |a, n| a.wrapping_add(n));
        m[11] = (chk & 0xF).reverse_bits() | (chk >> 4).reverse_bits() >> 4;
        let mut l: Row = bits(&m).iter().flat_map(|&x| [x, !x]).collect();
        l.extend([true, false, true]);
        l
    }

    #[test]
    fn oria_frame() {
        // Built from the layout: channel 2, id 0x5D, −18.4 °C.
        let b = [
            0xFF, 0xFF, 0xFF, 0x20, 0, 0x10, 0x5D, 0x40, 0x18, 0x08, 0, 0, 0, 0x65,
        ];
        let d = got(&pulses(&oria_line(&b), 490), "oria_wa150km");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c")
            ),
            ("5D", Some("2"), json!(-18.4))
        );
        // One data bit of the reading flipped, Manchester still valid.
        let mut bad = oria_line(&b);
        bad[130] = !bad[130];
        bad[131] = !bad[131];
        not(&pulses(&bad, 490), "oria_wa150km");
    }

    #[test]
    fn rosstech_frame() {
        // Built from the layout: id 0x1234, water 100 °F.
        let mut b = vec![0xBA, 0x12, 0x34, 100];
        b.push(0xFF ^ xor(&b));
        let uart = |b: &[u8]| -> Row {
            b.iter()
                .flat_map(|&x| {
                    [vec![true], bits(&[x]), vec![x.count_ones() % 2 == 1, false]].concat()
                })
                .collect()
        };
        let d = got(&pulses(&uart(&b), 200), "rosstech_dcu706");
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c")),
            ("1234", json!(37.8))
        );
        b[3] ^= 1;
        not(&pulses(&uart(&b), 200), "rosstech_dcu706");
    }

    #[test]
    fn sensible_living_frame() {
        // Built from the layout: house 7, module 0x0102, value 345, 3.0 V.
        let b = vec![13, 7, 1, 2, 1, 1, 0, 0x01, 0x59, 0x01, 0x2C];
        let crc = !crc16lsb(&b, 0x8408, 0xFFFF);
        let burst = |b: &[u8]| {
            let sym = |n: u8| (0..6).map(move |k| RH_SYMBOLS[n as usize] >> k & 1 == 1);
            let mut l = bits(&hb("5555555551cd"));
            for &x in [b, &crc.to_le_bytes()].concat().iter() {
                l.extend(sym(x >> 4).chain(sym(x & 0xF)));
            }
            l.extend([true, false]);
            pulses(&l, 1000)
        };
        let d = got(&burst(&b), "sensible_living");
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "value"),
                val(&d, "battery_mv")
            ),
            ("0102", Some("7"), json!(345), json!(3000))
        );
        let mut bad = b;
        bad[8] ^= 1;
        not(&burst(&bad), "sensible_living");
    }

    fn typhur_frame(b: &mut Vec<u8>) {
        let crc = crc16(b, 0x8005, 0);
        b.extend(crc.to_be_bytes());
    }

    #[test]
    fn typhur_sync_gold_frame() {
        // Built from the layout: probes 65.5 … 69.5 °C, ambient 105.0 °C, 3.8 V, in the base.
        let mut b = vec![0xA1, 0xB2, 0xC3, 0, 0x08, 0];
        for t in [6550u16, 6650, 6750, 6850, 6950, 1050, 380, 1] {
            b.extend(t.to_le_bytes());
        }
        typhur_frame(&mut b);
        let burst = fsk("aaaaaaaaaaaaaaaa5754", &b, 13);
        let d = got(&burst, "typhur_sync_gold");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "probe_1_c"),
                val(&d, "probe_5_c"),
                val(&d, "ambient_c")
            ),
            ("A1B2C3", json!(65.5), json!(69.5), json!(105.0))
        );
        assert_eq!(
            (val(&d, "battery_v"), val(&d, "in_base")),
            (json!(3.8), json!(true))
        );
        // Through the RF front end at 2.4 MS/s: 13 µs FSK chips survive.
        let rate = 2_400_000.0;
        let iq =
            crate::frontend::tests::render(std::slice::from_ref(&burst), rate, true, 0.0, 0.01);
        let mut fe = crate::frontend::FrontEnd::new(rate, 25, 10_000);
        let mut out = Vec::new();
        fe.process(&iq, &mut out);
        assert!(
            out.iter()
                .any(|x| x.fsk && dec(&x.pulses).is_some_and(|d| d.protocol == "typhur_sync_gold")),
            "{out:?}"
        );
        b[10] ^= 1;
        not(&fsk("aaaaaaaaaaaaaaaa5754", &b, 13), "typhur_sync_gold");
    }

    #[test]
    fn apollo_standard_examples() {
        let ex = |s: &str| {
            let l: Row = s
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| c == '1')
                .collect();
            pulses(&l, 500)
        };
        let a = "010101 01010101 01010111 01101001 10011010 10101001 10100101 10011010 01101010 10011001 10011010 0000";
        let d = got(&ex(a), "apollo_standard");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "distance_cm"),
                val(&d, "alarm"),
                val(&d, "unchecked")
            ),
            ("9413", json!(84), json!(true), json!(true))
        );
        let d = got(
            &ex(
                "010101 01010101 01011000 10011010 01010110 01101010 10101010 10100101 01101010 10100110 10101001 1111",
            ),
            "apollo_standard",
        );
        assert_eq!((d.id.as_str(), val(&d, "distance_cm")), ("4E80", json!(33)));
        // A broken Manchester pair inside the frame.
        not(
            &ex(&a.replacen("10100101", "10100001", 1)),
            "apollo_standard",
        );
    }

    /// A Watchman Plus frame for the printed serial: bit 1 = 4 chips, 0 = 5 chips (800 µs).
    fn watchman_train(serial: &str, level: u32, marker: [bool; 2]) -> Vec<u32> {
        let id = (u32::from_str_radix(serial, 8).unwrap() << 8).reverse_bits();
        let mut r: Row = [true; 12].into_iter().chain([false]).collect();
        for k in 0..3 {
            r.extend(crate::decoders::synth::bits_of(
                (id >> (16 - 8 * k)) as u64 & 0xFF,
                8,
            ));
            r.extend(if k == 2 { marker } else { [true, false] });
        }
        r.extend((0..4).map(|k| level >> k & 1 == 1));
        r.extend([false, false, false, true, true, false]);
        r.extend([false; 11]);
        let mut p: Vec<u32> = r
            .iter()
            .flat_map(|&x| if x { [2500, 800] } else { [3300, 800] })
            .collect();
        *p.last_mut().unwrap() = 10_000;
        p
    }

    #[test]
    fn watchman_plus_frame() {
        let d = got(
            &watchman_train("05073745", 7, [true, false]),
            "watchman_plus",
        );
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "level"),
                val(&d, "battery_low"),
                val(&d, "unchecked")
            ),
            ("05073745", json!("7"), json!(true), json!(true))
        );
        let d = got(
            &watchman_train("00735316", 10, [true, false]),
            "watchman_plus",
        );
        assert_eq!((d.id.as_str(), val(&d, "level")), ("00735316", json!("F")));
        not(
            &watchman_train("05073745", 7, [true, true]),
            "watchman_plus",
        );
        not(
            &watchman_train("05073745", 12, [true, false]),
            "watchman_plus",
        );
    }

    #[test]
    fn firstline_rows() {
        // Synthetic stream 0x00000801: id 0x200, −0.1 °C.
        let train =
            |s: u32, n: usize| ppm_train(&vec![bits(&s.to_be_bytes()); n], 400, 2100, 3750, 8000);
        let d = got(&train(0x0000_0801, 2), "firstline");
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "battery_low"),
                val(&d, "unchecked")
            ),
            ("200", json!(-0.1), json!(false), json!(true))
        );
        not(&train(0x0000_0801, 1), "firstline");
        not(&train(0x0000_07FF, 2), "firstline");
    }
}
