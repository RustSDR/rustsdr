//! Weather sensors with their field layouts and checks: the 868 MHz FSK families (LaCrosse IT+,
//! Bresser 5/6/7-in-1, Fine Offset/Ecowitt WH1080, WH24/WH65, WH31E/WH31B/WH40) and the common
//! 433 MHz OOK ones (Oregon Scientific v2.1/v3, Hideki/Cresta, Prologue, TFA, Auriol, Rubicson,
//! Nexus, LaCrosse TX141 and TX141W).
//!
//! Ported from rtl_433 `src/devices/` (GPL-2.0-or-later, © Benjamin Larsson and the rtl_433
//! authors; per file: lacrosse_tx35.c, lacrosse_tx141x.c © Robert Fraczkiewicz, bresser_5in1.c
//! © Daniel Krueger and Christian W. Zuckschwerdt, bresser_6in1.c, bresser_7in1.c,
//! ambientweather_wh31e.c and auriol_hg02832.c © Christian W. Zuckschwerdt, fineoffset.c © Tommy
//! Vestermark, fineoffset_wh1080.c © Nicola Quiriti, oregon_scientific.c © Helge Weissig, Denis
//! Bodor, Tommy Vestermark, Karl Lattimer et al., hideki.c, nexus.c, rubicson.c,
//! tfa_twin_plus_30.3049.c, tfa_pool_thermometer.c © Alexandre Coffignal, auriol_afw2a1.c,
//! auriol_ahfl.c © Benjamin Larsson, auriol_aft77b2.c © P. Tellenbach), partly through the Rust
//! ports in CasualArclamp/DecLAB `crates/declab-ism` (GPL-3.0, © CasualArclamp). The Prologue
//! layout is checked against the example messages in RFD-FHEM/RFFHEM (GPL-3.0).
//!
//! The slicers turn a pulse train into rows of bits the way rtl_433's do (NRZ for FSK; PPM, PWM,
//! Manchester and differential Manchester for OOK); each decoder then searches its preamble and
//! checks its CRC, sum or repeats before it accepts. Values: `temperature_c`, `humidity`,
//! `battery_low`, `wind_avg_m_s`, `wind_max_m_s`, `wind_dir_deg`, `rain_mm`, and a few more.
//!
//! shortcut: of these families only the weather readings are decoded; the Bresser air-quality,
//! Fine Offset WH25/WH51 and Oregon energy-meter messages and the radio-clock messages are not.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use serde_json::{Value, json};

pub(crate) type Row = Vec<bool>;

/// Accepts any burst long enough to hold a frame; the decoders do the rest.
pub(crate) const ANY: &[(usize, usize)] = &[(20, 1024)];

/// Full decoders, tried after the others in `decoders::PROTOCOLS`.
pub static PROTOCOLS: &[Proto] = &[
    // 868 MHz FSK.
    p("lacrosse_it", ANY, None, Any, Some(lacrosse_it)),
    p("bresser_5in1", ANY, None, Any, Some(|p| bresser_5in1(&nrz(p, 124.0)))),
    p("bresser_6in1", ANY, None, Any, Some(|p| bresser_6in1(&nrz(p, 124.0)))),
    p("bresser_7in1", ANY, None, Any, Some(|p| bresser_7in1(&nrz(p, 124.0)))),
    p("fineoffset_wh24", ANY, None, Any, Some(|p| fineoffset_wh24(&nrz(p, 58.0)))),
    p("ecowitt_wh31", ANY, None, Any, Some(|p| ecowitt_wh31(&nrz(p, 56.0)))),
    p("fineoffset_wh1080", ANY, None, Any, Some(fineoffset_wh1080)),
    // 433 MHz OOK.
    p("oregon", ANY, None, Any, Some(|p| oregon(&mc_zerobit(p, 440, 2400)))),
    p("cresta", ANY, None, Any, Some(|p| hideki(&dmc(p, 520, 1040, 240, 4000)))),
    p("lacrosse_tx141", ANY, None, Pwm(208, 417), Some(|p| lacrosse_tx141(&pwm(p, 208, 417, 833, 625)))),
    p("rubicson", ANY, None, Ppm(1000, 2000), Some(|p| rubicson(&ppm(p, 1000, 2000)))),
    p("nexus", ANY, None, Ppm(1000, 2000), Some(|p| nexus(&ppm(p, 1000, 2000)))),
    p("prologue", ANY, None, Ppm(2000, 4000), Some(|p| prologue(&ppm(p, 2000, 4000)))),
    p("tfa_twin_plus", ANY, None, Ppm(2000, 4000), Some(|p| tfa_twin_plus(&ppm(p, 2000, 4000)))),
    p("tfa_pool", ANY, None, Ppm(2000, 4600), Some(|p| tfa_pool(&ppm(p, 2000, 4600)))),
    p("auriol_hg02832", ANY, None, Pwm(252, 612), Some(|p| auriol_hg02832(&pwm(p, 252, 612, 860, 750)))),
    p("auriol_afw2a1", ANY, None, Ppm(576, 1536), Some(|p| auriol_afw2a1(&ppm(p, 576, 1536)))),
    p("auriol_ahfl", ANY, None, Ppm(2100, 4150), Some(|p| auriol_ahfl(&ppm(p, 2100, 4150)))),
    p("auriol_aft77b2", ANY, None, Ppm(500, 920), Some(|p| auriol_aft77b2(&ppm(p, 500, 920)))),
];

// ---------------------------------------------------------------------------------------------
// Slicers: pulse train (µs: mark, gap, …, closing gap) → rows of bits

/// FSK NRZ at about `t` µs a bit, in both polarities (which tone is the mark is not known).
pub(crate) fn nrz(p: &[u32], t: f64) -> Vec<Row> {
    [false, true].into_iter().filter_map(|inv| crate::tpms::line(p, t, inv)).collect()
}

/// OOK PPM: a gap near `short` is 0, near `long` is 1; any other gap ends the row.
pub(crate) fn ppm(p: &[u32], short: u32, long: u32) -> Vec<Row> {
    let mid = (short + long) / 2;
    let mut rows = vec![Row::new()];
    for &g in p.iter().skip(1).step_by(2) {
        match g {
            g if g * 2 > short && g < mid => rows.last_mut().unwrap().push(false),
            g if g >= mid && g < long + (long - short) / 2 => rows.last_mut().unwrap().push(true),
            _ => rows.push(Row::new()),
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// OOK PWM: a mark near `short` is 1, near `long` is 0; a mark near `sync`, any other mark or a
/// gap over `gap_limit` ends the row.
pub(crate) fn pwm(p: &[u32], short: u32, long: u32, sync: u32, gap_limit: u32) -> Vec<Row> {
    let mid = (short + long) / 2;
    let mut rows = vec![Row::new()];
    for &[m, g] in p.as_chunks::<2>().0 {
        match m {
            m if m * 2 > short && m < mid => rows.last_mut().unwrap().push(true),
            m if m >= mid && m < long + (sync.max(long + (long - short)) - long) / 2 => {
                rows.last_mut().unwrap().push(false)
            }
            _ => rows.push(Row::new()),
        }
        if g > gap_limit {
            rows.push(Row::new());
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// OOK Manchester with an implied leading 0 (rtl_433's zero-bit slicer): an edge more than 1.5
/// half-bits after the last data edge is data, falling = 1, rising = 0; a gap over `reset` ends the row.
pub(crate) fn mc_zerobit(p: &[u32], short: u32, reset: u32) -> Vec<Row> {
    let (lim, mut rows, mut row, mut since) = (short * 3 / 2, Vec::new(), vec![false], 0);
    for c in p.as_chunks::<2>().0 {
        if c[0] + since > lim {
            row.push(true);
            since = 0;
        } else {
            since += c[0];
        }
        if c[1] > reset {
            rows.push(std::mem::replace(&mut row, vec![false]));
            since = 0;
        } else if c[1] + since > lim {
            row.push(false);
            since = 0;
        } else {
            since += c[1];
        }
    }
    rows.push(row);
    rows.retain(|r| r.len() > 1);
    rows
}

/// OOK differential Manchester: a full-bit mark or gap is 0, two half-bit ones are 1; anything
/// else ends the row.
pub(crate) fn dmc(p: &[u32], short: u32, long: u32, tol: u32, reset: u32) -> Vec<Row> {
    let near = |w: u32, n: u32| w.abs_diff(n) < tol;
    let (mut rows, mut i) = (vec![Row::new()], 0);
    while i < p.len() {
        if near(p[i], short) {
            rows.last_mut().unwrap().push(true);
            i += 1;
            if i < p.len() && !near(p[i], short) && p[i] + tol < reset {
                rows.push(Row::new());
            } else if i < p.len() && !near(p[i], short) {
                continue;
            }
        } else if near(p[i], long) {
            rows.last_mut().unwrap().push(false);
        } else {
            rows.push(Row::new());
        }
        i += 1;
    }
    rows.retain(|r| !r.is_empty());
    rows
}

// ---------------------------------------------------------------------------------------------
// Bit helpers (rtl_433's bitbuffer and bit_util)

/// `n` bytes from bit `at`, MSB first; bits past the row's end read as 0.
pub(crate) fn take(row: &[bool], at: usize, n: usize) -> Vec<u8> {
    (0..n)
        .map(|k| (0..8).fold(0u8, |a, i| a << 1 | row.get(at + 8 * k + i).copied().unwrap_or(false) as u8))
        .collect()
}

/// The bit position just after the first match of the first `bits` bits of `pat`.
pub(crate) fn after(row: &[bool], pat: &[u8], bits: usize) -> Option<usize> {
    let want: Row = (0..bits).map(|i| pat[i / 8] >> (7 - i % 8) & 1 == 1).collect();
    row.windows(bits).position(|w| w == want.as_slice()).map(|i| i + bits)
}

/// The first row of at least `min_bits` bits that occurs at least `n` times.
pub(crate) fn repeated(rows: &[Row], n: usize, min_bits: usize) -> Option<&Row> {
    rows.iter().find(|r| r.len() >= min_bits && rows.iter().filter(|x| x == r).count() >= n)
}

pub(crate) fn crc8i(data: &[u8], poly: u8, init: u8) -> u8 {
    let mut b = data.to_vec();
    if let Some(x) = b.first_mut() {
        *x ^= init;
    }
    crc8(&b, poly)
}

pub(crate) fn sum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |a, &x| a.wrapping_add(x))
}

pub(crate) fn nibble_sum(data: &[u8]) -> u32 {
    data.iter().map(|&x| (x >> 4) as u32 + (x & 0xF) as u32).sum()
}

/// rtl_433's `lfsr_digest16`: key shifts right, data MSB first.
pub(crate) fn lfsr16(data: &[u8], gen_: u16, mut key: u16) -> u16 {
    let mut s = 0;
    for &d in data {
        for i in (0..8).rev() {
            if d >> i & 1 == 1 {
                s ^= key;
            }
            key = if key & 1 == 1 { key >> 1 ^ gen_ } else { key >> 1 };
        }
    }
    s
}

/// rtl_433's `lfsr_digest8_reflect`: bytes last to first, bits LSB first, key shifts left.
pub(crate) fn lfsr8_reflect(data: &[u8], gen_: u8, mut key: u8) -> u8 {
    let mut s = 0;
    for &d in data.iter().rev() {
        for i in 0..8 {
            if d >> i & 1 == 1 {
                s ^= key;
            }
            key = if key & 0x80 != 0 { key << 1 ^ gen_ } else { key << 1 };
        }
    }
    s
}

pub(crate) fn bcd(b: u8) -> i32 {
    (b >> 4) as i32 * 10 + (b & 0xF) as i32
}

// ---------------------------------------------------------------------------------------------
// Shared building blocks: checks and units (Manchester for OOK pulse trains: `mc_zerobit`, `dmc`)

/// CRC-16, MSB first, no final XOR (the 868 MHz FSK sensors and the 2.4 GHz links use it).
pub(crate) use sdr_dsp::crc::crc16;

/// XOR of all bytes (a frame whose last byte is the XOR of the others gives 0 over all of them).
pub(crate) fn xor(b: &[u8]) -> u8 {
    b.iter().fold(0, |a, x| a ^ x)
}

/// True for an odd number of 1 bits: an even-parity bit over `x` must equal this.
pub(crate) fn odd(x: impl Into<u64>) -> bool {
    x.into().count_ones() % 2 == 1
}

/// °F → °C.
pub(crate) fn f_to_c(f: f64) -> f64 {
    (f - 32.0) / 1.8
}

/// A 16-point compass step (0 = N, 4 = E, only the low nibble counts) in degrees.
pub(crate) fn compass16(step: u8) -> f64 {
    (step & 0xF) as f64 * 22.5
}

/// Tenths, rounded as shown.
pub(crate) fn r1(x: f64) -> Value {
    json!((x * 10.0).round() / 10.0)
}

/// A decode with the readings every weather sensor has.
pub(crate) fn out(proto: &'static str, id: String, temp: Option<f64>, hum: Option<i32>, battery_low: Option<bool>) -> Decoded {
    let mut d = Decoded::new(proto, id);
    if let Some(t) = temp {
        d = d.value("temperature_c", r1(t));
    }
    if let Some(h) = hum {
        d = d.value("humidity", json!(h));
    }
    if let Some(b) = battery_low {
        d = d.value("battery_low", json!(b));
    }
    d
}

pub(crate) fn wind(d: Decoded, avg: Option<f64>, max: Option<f64>, dir: Option<f64>) -> Decoded {
    let mut d = d;
    for (k, v) in [("wind_avg_m_s", avg), ("wind_max_m_s", max), ("wind_dir_deg", dir)] {
        if let Some(v) = v {
            d = d.value(k, r1(v));
        }
    }
    d
}

// ---------------------------------------------------------------------------------------------
// 868 MHz FSK

/// LaCrosse IT+ (TX29-IT, TX35DTH-IT, TFA 30.3155/30.3159): NRZ at 55 µs (TX29) or 105 µs (TX35);
/// after `…a` + sync 2DD4, `MMMM IIII | II N x TTTT | TTTT TTTT | B HHHHHHH | CRC-8 (0x31)`.
/// Model 9, temperature BCD in 0.1 °C + 40, humidity 0x6A = none, N = new battery.
fn lacrosse_it(p: &[u32]) -> Option<Decoded> {
    [55.0, 105.0].into_iter().find_map(|t| lacrosse_it_rows(&nrz(p, t)))
}

fn lacrosse_it_rows(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xA2, 0xDD, 0x49], 24)? - 4;
        let b = take(r, at, 5);
        if crc8(&b[..4], 0x31) != b[4] {
            return None;
        }
        let mut id = (b[0] & 0x0F) << 2 | b[1] >> 6;
        let t = 10.0 * (b[1] & 0x0F) as f64 + (b[2] >> 4) as f64 + 0.1 * (b[2] & 0x0F) as f64 - 40.0;
        let hum = b[3] & 0x7F;
        if hum == 0x7D {
            id += 0x40; // the TX25U's probe channel
        }
        let hum = (hum != 0x6A && hum != 0x7D).then_some(hum as i32);
        Some(out("lacrosse_it", format!("{id:02X}"), Some(t), hum, Some(b[3] >> 7 == 1)).value("new_battery", json!(b[1] >> 5 & 1 == 1)))
    })
}

/// Bresser 5-in-1: after AAAAAA 2DD4, 26 bytes whose first 13 are the inverse of the last 13.
/// Second half: `uu II sS GG DG WW W TT T HH RR RR Bt` (BCD readings; type 0x39–0x3B = rain gauge).
fn bresser_5in1(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let b = take(r, after(r, &[0xAA, 0xAA, 0xAA, 0x2D, 0xD4], 40)?, 26);
        if (0..13).any(|i| b[i] ^ b[i + 13] != 0xFF) {
            return None;
        }
        let mut t = (b[20] & 0xF) as i32 + (b[20] >> 4) as i32 * 10 + (b[21] & 0xF) as i32 * 100;
        if b[25] & 0xF != 0 {
            t = -t;
        }
        let temp = (b[20] & 0xF <= 9).then_some(t as f64 / 10.0);
        let hum = (b[22] & 0xF <= 9).then_some(bcd(b[22]));
        let mut rain = (bcd(b[23]) + bcd(b[24]) * 100) as f64 / 10.0;
        let low = b[25] & 0x80 != 0;
        if (0x39..=0x3B).contains(&(b[15] & 0x7F)) {
            rain *= 2.5; // Bresser Professional Rain Gauge
            return Some(out("bresser_5in1", format!("{:02X}", b[14]), temp, None, Some(low)).value("rain_mm", r1(rain)));
        }
        let gust = (((b[17] & 0xF) as i32) << 8 | b[16] as i32) as f64 / 10.0;
        let avg = (bcd(b[18]) + (b[19] & 0xF) as i32 * 100) as f64 / 10.0;
        let dir = (b[17] >> 4) as f64 * 22.5;
        Some(wind(out("bresser_5in1", format!("{:02X}", b[14]), temp, hum, Some(low)), Some(avg), Some(gust), Some(dir)).value("rain_mm", r1(rain)))
    })
}

/// Bresser 6-in-1 family (also the 7-in-1 indoor part, new 5-in-1, 3-in-1 wind gauge, soil,
/// thermo-hygro and pool sensors): after AA 2DD4, 18 bytes. LFSR-16 digest (0x8810, key 0x5412) of
/// bytes 2–16 in bytes 0–1, bytes 2–17 add to 0xFF. ID 32 b, type/startup/channel, inverted BCD
/// wind, then temperature + humidity or (rain flag) an inverted BCD rain counter.
fn bresser_6in1(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let mut b = take(r, after(r, &[0xAA, 0xAA, 0x2D, 0xD4], 32)?, 18);
        if (b[0] as u16) << 8 | b[1] as u16 != lfsr16(&b[2..17], 0x8810, 0x5412) || sum(&b[2..18]) != 0xFF {
            return None;
        }
        let id = format!("{:02X}{:02X}{:02X}{:02X}", b[2], b[3], b[4], b[5]);
        let s_type = b[6] >> 4;
        let temp_ok = b[12] <= 0x99 && b[13] & 0xF0 <= 0x90;
        let traw = (b[12] >> 4) as i32 * 100 + (b[12] & 0xF) as i32 * 10 + (b[13] >> 4) as i32;
        let mut temp = if b[13] >> 3 & 1 == 1 { (traw - 1000) as f64 / 10.0 } else { traw as f64 / 10.0 };
        if temp < -50.0 {
            temp = -traw as f64 / 10.0; // 3-in-1 wind gauge
        }
        let hum = bcd(b[14]);
        let rain_ok = b[16] & 1 != 0;
        for x in &mut b[7..10] {
            *x ^= 0xFF;
        }
        let wind_ok = b[7] <= 0x99 && b[8] <= 0x99 && b[9] <= 0x99 && s_type != 2 && s_type != 4;
        let gust = ((b[7] >> 4) as i32 * 100 + (b[7] & 0xF) as i32 * 10 + (b[8] >> 4) as i32) as f64 / 10.0;
        let avg = ((b[9] >> 4) as i32 * 100 + (b[9] & 0xF) as i32 * 10 + (b[8] & 0xF) as i32) as f64 / 10.0;
        let dir = ((b[10] >> 4) as i32 * 100 + (b[10] & 0xF) as i32 * 10 + (b[11] >> 4) as i32) as f64;
        let rain = (bcd(!b[12]) * 10000 + bcd(!b[13]) * 100 + bcd(!b[14])) as f64 / 10.0;
        // Soil sensors send moisture as a 1–16 step in the humidity field.
        let soil = s_type == 4 && temp_ok && (1..=16).contains(&hum);
        let mut d = out(
            "bresser_6in1",
            id,
            temp_ok.then_some(temp),
            (temp_ok && !soil).then_some(hum),
            (!rain_ok).then_some(b[13] >> 1 & 1 == 0),
        )
        .channel(b[6] & 7)
        .value("sensor_type", json!(s_type));
        if soil {
            d = d.value("moisture", json!([0, 7, 13, 20, 27, 33, 40, 47, 53, 60, 67, 73, 80, 87, 93, 99][hum as usize - 1]));
        }
        if wind_ok {
            d = wind(d, Some(avg), Some(gust), Some(dir));
        }
        if rain_ok {
            d = d.value("rain_mm", r1(rain));
        }
        Some(d)
    })
}

/// Bresser 7-in-1 (also 3-in-1 and 8-in-1 stations): after AAAAAA 2DD4, 25 bytes whitened with
/// 0xAA; LFSR-16 digest (0x8810, key 0xBA95) of bytes 2–24, xor 0x6DF1, in bytes 0–1. BCD readings.
fn bresser_7in1(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let mut b = take(r, after(r, &[0xAA, 0xAA, 0xAA, 0x2D, 0xD4], 40)?, 25);
        if b[21] == 0 {
            return None;
        }
        let (s_type, chan) = (b[6] >> 4, b[6] & 7);
        for x in &mut b {
            *x ^= 0xAA;
        }
        if ((b[0] as u16) << 8 | b[1] as u16) ^ lfsr16(&b[2..25], 0x8810, 0xBA95) != 0x6DF1 || ![1, 12, 13].contains(&s_type) {
            return None;
        }
        let (hi, lo) = (|x: u8| (x >> 4) as i32, |x: u8| (x & 0xF) as i32);
        let traw = hi(b[14]) * 100 + lo(b[14]) * 10 + hi(b[15]);
        let temp = if traw > 600 { traw - 1000 } else { traw } as f64 / 10.0;
        let rain = (bcd(b[10]) * 10000 + bcd(b[11]) * 100 + bcd(b[12])) as f64 / 10.0;
        let mut d = out("bresser_7in1", format!("{:02X}{:02X}", b[2], b[3]), Some(temp), Some(bcd(b[16])), Some(b[15] & 6 == 6))
            .channel(chan)
            .value("rain_mm", r1(rain));
        if s_type != 12 {
            // The 3-in-1 has no wind, light or UV.
            let dir = (hi(b[4]) * 100 + lo(b[4]) * 10 + hi(b[5])) as f64;
            let gust = (hi(b[7]) * 100 + lo(b[7]) * 10 + hi(b[8])) as f64 / 10.0;
            let avg = (lo(b[8]) * 100 + hi(b[9]) * 10 + lo(b[9])) as f64 / 10.0;
            let lux = bcd(b[17]) * 10000 + bcd(b[18]) * 100 + bcd(b[19]);
            let uv = (hi(b[20]) * 100 + lo(b[20]) * 10 + hi(b[21])) as f64 / 10.0;
            d = wind(d, Some(avg), Some(gust), Some(dir)).value("light_lux", json!(lux)).value("uvi", r1(uv));
        }
        Some(d)
    })
}

/// Fine Offset WH24 / WH65 / Misol WS2320 / Ecowitt WS69 outdoor unit: after AA 2DD4,
/// `24 II DD VT TT HH WW GG RR RR UU UU LL LL LL CC BB`, CRC-8 (0x31) over bytes 0–15 and their sum
/// in byte 16. The WH65 sends a longer postamble and has other wind and rain factors.
fn fineoffset_wh24(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xAA, 0x2D, 0xD4], 24)?;
        let b = take(r, at, 17);
        if b[0] != 0x24 || crc8(&b[..16], 0x31) != 0 || sum(&b[..16]) != b[16] {
            return None;
        }
        // As rtl_433 tells them apart: the WH65 sends a longer preamble and ~12 bits after the
        // message, the WH24 ~3 (the row ends at its last mark).
        let end = r.iter().rposition(|&x| x).unwrap_or(0) + 1;
        let wh24 = end < at + 17 * 8 + 8 && at < 61;
        let (wind_f, rain_f) = if wh24 { (1.12, 0.3) } else { (0.51, 0.254) };
        let dir = b[2] as i32 | ((b[3] & 0x80) as i32) << 1;
        let traw = ((b[3] & 7) as i32) << 8 | b[4] as i32;
        let speed = b[6] as i32 | ((b[3] & 0x10) as i32) << 4;
        let uv = (b[10] as i32) << 8 | b[11] as i32;
        let light = (b[12] as i32) << 16 | (b[13] as i32) << 8 | b[14] as i32;
        let mut d = out(
            "fineoffset_wh24",
            format!("{:02X}", b[1]),
            (traw != 0x7FF).then_some((traw - 400) as f64 / 10.0),
            (b[5] != 0xFF).then_some(b[5] as i32),
            Some(b[3] & 8 != 0),
        )
        .value("model", json!(if wh24 { "WH24" } else { "WH65" }));
        d = wind(
            d,
            (speed != 0x1FF).then_some(speed as f64 / 8.0 * wind_f),
            (b[7] != 0xFF).then_some(b[7] as f64 * wind_f),
            (dir != 0x1FF).then_some(dir as f64),
        )
        .value("rain_mm", r1(((b[8] as i32) << 8 | b[9] as i32) as f64 * rain_f));
        if uv != 0xFFFF {
            let uvi = [432, 851, 1210, 1570, 2017, 2450, 2761, 3100, 3512, 3918, 4277, 4650, 5029].iter().take_while(|&&x| x < uv).count();
            d = d.value("uvi", json!(uvi));
        }
        if light != 0xFF_FFFF {
            d = d.value("light_lux", r1(light as f64 / 10.0));
        }
        Some(d)
    })
}

/// Ecowitt / Ambient Weather WH31E, WH31B (thermo-hygro, type 0x30/0x37) and WH40 (rain, 0x40):
/// after AA 2DD4, CRC-8 (0x31) and an add-sum. WH31: `YY II CT TT HH XX AA`, C = `1CCC0B..`,
/// temperature 10 b in 0.1 °C + 40 °C.
fn ecowitt_wh31(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let b = take(r, after(r, &[0xAA, 0x2D, 0xD4], 24)?, 10);
        let ok = |n: usize| crc8(&b[..n], 0x31) == 0 && sum(&b[..n]) == b[n];
        match b[0] {
            0x30 | 0x37 if ok(6) => {
                let t = (((b[2] & 3) as i32) << 8 | b[3] as i32) - 400;
                Some(out("ecowitt_wh31", format!("{:02X}", b[1]), Some(t as f64 / 10.0), Some(b[4] as i32), Some(b[2] & 4 != 0)).channel((b[2] >> 4 & 7) + 1))
            }
            0x40 if ok(8) => {
                let id = ((b[1] & 0xF) as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32;
                let volts = (b[4] & 0x1F) as f64 / 10.0;
                let rain = ((b[5] as i32) << 8 | b[6] as i32) as f64 / 10.0;
                let d = Decoded::new("ecowitt_wh31", format!("{id:05X}")).value("model", json!("WH40")).value("rain_mm", r1(rain));
                // 0.9 V is empty.
                Some(if volts > 0.0 { d.value("battery_low", json!(volts <= 0.9)) } else { d })
            }
            _ => None,
        }
    })
}

/// Fine Offset WH1080 / WH3080 and their rebrands (Froggit, Renkforce, …): FSK NRZ at 58 µs after
/// AA 2DD4 (868 MHz) or OOK PWM 544 / 1524 µs after an 0xFF preamble (433 MHz). `ff FI IT TT HH SS
/// GG ?R RR BD CC`, CRC-8 (0x31, init 0xFF) over all; F = 0xA is a weather message.
fn fineoffset_wh1080(p: &[u32]) -> Option<Decoded> {
    let fsk = nrz(p, 58.0).iter().find_map(|r| {
        let mut b = take(r, after(r, &[0xAA, 0x2D, 0xD4], 24)? - 8, 11);
        b[0] = 0xFF;
        Some((b, true))
    });
    let ook = || {
        pwm(p, 544, 1524, 0, 2800).iter().find_map(|r| match r.len() {
            88..100 => Some(take(r, 0, 11)),
            // Seven preamble bits.
            87 => Some([vec![0xFF], take(r, 7, 10)].concat()),
            _ => None,
        })
    };
    let (b, fsk) = fsk.filter(|(b, _)| crc8i(b, 0x31, 0xFF) == 0).or_else(|| ook().map(|b| (b, false)))?;
    if b[0] != 0xFF || crc8i(&b, 0x31, 0xFF) != 0 || b[1] >> 4 != 0xA {
        return None;
    }
    let temp = if fsk {
        let raw = ((b[2] & 0xF) as i32) << 8 | b[3] as i32;
        if raw & 0x800 != 0 { -(raw & 0x7FF) } else { raw }
    } else {
        (((b[2] & 3) as i32) << 8 | b[3] as i32) - 400
    } as f64
        / 10.0;
    let id = (b[1] << 4) | (b[2] >> 4);
    let dir = [0, 23, 45, 68, 90, 113, 135, 158, 180, 203, 225, 248, 270, 293, 315, 338][(b[9] & 0xF) as usize];
    let d = out("fineoffset_wh1080", format!("{id:02X}"), Some(temp), Some(b[4] as i32), Some(b[9] >> 4 == 1));
    let rain = (((b[7] & 0xF) as i32) << 8 | b[8] as i32) as f64 * 0.3;
    Some(wind(d, Some(b[5] as f64 * 0.34), Some(b[6] as f64 * 0.34), Some(dir as f64)).value("rain_mm", r1(rain)))
}

// ---------------------------------------------------------------------------------------------
// 433 MHz OOK

/// Oregon Scientific v2.1 and v3 (Manchester, 1024 Hz): sensor ID 16 b, channel 4 b, rolling
/// device ID 8 b, flags (battery low = bit 2), BCD readings, and a sum-of-nibbles checksum. v2.1
/// sends every bit twice (inverted), after 0x55 / 0xAA preamble bytes and the sync nibble 0xA.
fn oregon(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| oregon_v21(r).or_else(|| oregon_v3(r)))
}

/// Nibbles reversed (LSB first on air).
pub(crate) fn reflect_nibbles(b: &mut [u8]) {
    for x in b {
        *x = (x.reverse_bits() >> 4) | (x.reverse_bits() << 4);
    }
}

/// Sum of the nibbles before `idx` equals the byte at nibble `idx` (its nibbles swapped).
pub(crate) fn os_checksum(m: &[u8], idx: usize) -> bool {
    let mut s: u32 = (0..idx - 1).step_by(2).map(|i| (m[i >> 1] >> 4) as u32 + (m[i >> 1] & 0xF) as u32).sum();
    let chk = if idx & 1 == 1 {
        s += (m[idx >> 1] >> 4) as u32;
        (m[idx >> 1] & 0xF) | (m[(idx + 1) >> 1] & 0xF0)
    } else {
        (m[idx >> 1] >> 4) | (m[idx >> 1] & 0xF) << 4
    };
    s & 0xFF == chk as u32
}

fn os_temp(m: &[u8]) -> f64 {
    let t = ((m[5] >> 4) as f64 * 100.0 + (m[4] & 0xF) as f64 * 10.0 + (m[4] >> 4) as f64) / 10.0 + (m[5] & 7) as f64 * 100.0;
    if m[5] & 8 != 0 { -t } else { t }
}

fn os_hum(m: &[u8]) -> i32 {
    (m[6] & 0xF) as i32 * 10 + (m[6] >> 4) as i32
}

fn os_out(model: &str, m: &[u8]) -> Decoded {
    let id = (m[2] & 0xF) | (m[3] & 0xF0);
    Decoded::new("oregon", format!("{id:02X}"))
        .channel(m[2] >> 4)
        .value("model", json!(model))
        .value("battery_low", json!(m[3] >> 2 & 1 == 1))
}

fn oregon_v21(r: &[bool]) -> Option<Decoded> {
    let b = take(r, 0, 7);
    if !((b[1] == 0x55 && b[2] == 0x55) || (b[1] == 0xAA && b[2] == 0xAA)) {
        return None;
    }
    let sync = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
    let k = (0..8).find(|&i| {
        let m = sync & (0xFFFF_0000 >> i);
        m == 0x5599_0000 >> i || m == 0xAA99_0000 >> i
    })?;
    let bits: Row = r.get(k + 40..)?.as_chunks::<2>().0.iter().take_while(|c| c[0] != c[1]).take(173).map(|c| c[1]).collect();
    let n = bits.len();
    let mut m = take(&bits, 0, 22);
    reflect_nibbles(&mut m);
    let sid = (m[0] as u16) << 8 | m[1] as u16;
    let v = |bits: usize, idx: usize| n == bits && os_checksum(&m, idx);
    let th = |model: &str| Some(os_out(model, &m).value("temperature_c", r1(os_temp(&m))).value("humidity", json!(os_hum(&m))));
    let t = |model: &str| Some(os_out(model, &m).value("temperature_c", r1(os_temp(&m))));
    match sid {
        0x1D20 if v(68, 15) => th("THGR228N"),
        0x1D20 if v(76, 15) => th("THGR122N"),
        0x1D30 if v(68, 15) || v(76, 15) => th("THGR968"),
        0x5D60 if v(92, 19) => th("BHTR968").map(|d| d.value("pressure_hpa", json!(((m[7] & 0xF) | (m[8] & 0xF0)) as i32 + 856))),
        0x5D50 if v(84, 19) => th("BTHR918").map(|d| d.value("pressure_hpa", json!(((m[7] & 0xF) | (m[8] & 0xF0)) as i32 + 795))),
        0x5D53 if v(92, 19) => th("BTHGN129").map(|d| {
            d.value("pressure_hpa", json!(((m[7] & 0xF) | (m[8] & 0xF0)) as i32 * 2 + (m[8] & 1) as i32 + 600))
        }),
        0x3D00 if v(94, 17) => {
            let dir = (m[4] & 0xF) as f64 * 10.0 + (m[4] >> 4) as f64 + (m[5] >> 4) as f64 * 100.0;
            let avg = (m[7] >> 4) as f64 / 10.0 + (m[7] & 0xF) as f64 + (m[8] >> 4) as f64 / 10.0;
            let gust = (m[5] & 0xF) as f64 / 10.0 + (m[6] >> 4) as f64 + (m[6] & 0xF) as f64 / 10.0;
            Some(wind(os_out("WGR968", &m), Some(avg), Some(gust), Some(dir)))
        }
        0x2D10 if v(80, 16) => {
            let total = ((m[7] & 0xF) as f64 * 10000.0
                + (m[7] >> 4) as f64 * 1000.0
                + (m[6] & 0xF) as f64 * 100.0
                + (m[6] >> 4) as f64 * 10.0
                + (m[5] & 0xF) as f64)
                / 10.0;
            Some(os_out("RGR968", &m).value("rain_mm", r1(total)))
        }
        0xEC40 if v(76, 12) => t("THR228N"),
        0xEC40 if v(64, 12) => {
            let temp = os_temp(&m);
            ((m[5] >> 4) <= 9 && (m[4] & 0xF) <= 9 && (m[4] >> 4) <= 9 && (-50.0..=70.0).contains(&temp)).then(|| t("THN132N"))?
        }
        _ if sid & 0x0FFF == 0x0CC3 && v(80, 15) => th("RTGN129"),
        _ if sid & 0x0FFF == 0x0CC3 && v(76, 15) => th("RTGN318"),
        0xDCC3 | 0xCCC3 | 0xBCC3 | 0xACC3 | 0x9CC3 if v(173, 15) => th("RTGR328N"),
        0xCC23 if v(173, 15) => th("THGR328N"),
        _ if (sid == 0xCC43 || sid & 0x0FFF == 0x0CD3) && v(68, 12) => t(if sid == 0xCC43 { "THN129" } else { "RTHN129" }),
        0xEC70 if v(148, 12) && (m[4] >> 4) <= 9 && (m[4] & 0xF) <= 9 => {
            Some(os_out("UVR128", &m).value("uvi", json!((m[4] & 0xF) as i32 * 10 + (m[4] >> 4) as i32)))
        }
        _ => None,
    }
}

fn oregon_v3(r: &[bool]) -> Option<Decoded> {
    let b = take(r, 0, 3);
    if !((b[0] & 0xF == 0xF && b[1] == 0xFF && b[2] & 0xC0 == 0xC0) || (b[0] & 0xF == 0 && b[1] == 0 && b[2] & 0xC0 == 0)) {
        return None;
    }
    let at = after(r, &[0x00, 0x05], 16).or_else(|| after(r, &[0xFF, 0xF5], 16))?;
    if r.len() < at + 7 * 8 {
        return None;
    }
    let mut m = take(r, at, 44);
    reflect_nibbles(&mut m);
    let sid = (m[0] as u16) << 8 | m[1] as u16;
    let digits_ok = |idx: &[(usize, bool)]| idx.iter().all(|&(i, hi)| if hi { m[i] >> 4 } else { m[i] & 0xF } <= 9);
    match sid {
        _ if (sid & 0xF0FF == 0xF024 || sid == 0xF8B4) && os_checksum(&m, 15) => {
            let temp = os_temp(&m);
            (digits_ok(&[(5, true), (4, false), (4, true), (6, false), (6, true)]) && (-50.0..=70.0).contains(&temp)).then(|| {
                os_out("THGR810", &m).value("temperature_c", r1(temp)).value("humidity", json!(os_hum(&m)))
            })
        }
        0xC844 if os_checksum(&m, 12) => Some(os_out("THN802", &m).value("temperature_c", r1(os_temp(&m)))),
        0xD874 if os_checksum(&m, 13) => Some(os_out("UV800", &m).value("uvi", json!((m[4] & 0xF) as i32 * 10 + (m[4] >> 4) as i32))),
        0x2914 | 0x2D14 if os_checksum(&m, 18) => {
            let ok = sid == 0x2D14 || (4..=8).all(|i| m[i] >> 4 <= 9 && m[i] & 0xF <= 9);
            let rate = ((m[5] & 0xF) as f64 * 1000.0 + (m[5] >> 4) as f64 * 100.0 + (m[4] & 0xF) as f64 * 10.0 + (m[4] >> 4) as f64) / 100.0;
            let total = (m[8] & 0xF) as f64 * 100.0
                + (m[8] >> 4) as f64 * 10.0
                + (m[7] & 0xF) as f64
                + (m[7] >> 4) as f64 / 10.0
                + (m[6] & 0xF) as f64 / 100.0
                + (m[6] >> 4) as f64 / 1000.0;
            // In inches (rtl_433: rain_rate_in_h, rain_in).
            ok.then(|| os_out("PCR800", &m).value("rain_mm", r1(total * 25.4)).value("rain_rate_mm_h", r1(rate * 25.4)))
        }
        0x1984 | 0x1994 if os_checksum(&m, 17) => {
            let gust = (m[5] & 0xF) as f64 / 10.0 + (m[6] >> 4) as f64 + (m[6] & 0xF) as f64 * 10.0;
            let avg = (m[7] >> 4) as f64 / 10.0 + (m[7] & 0xF) as f64 + (m[8] >> 4) as f64 * 10.0;
            let ok = digits_ok(&[(5, false), (6, true), (6, false), (7, true), (7, false), (8, true)]) && gust <= 56.0 && avg <= 56.0;
            ok.then(|| wind(os_out("WGR800", &m), Some(avg), Some(gust), Some((m[4] >> 4) as f64 * 22.5)))
        }
        _ => None,
    }
}

/// Hideki / Cresta (TS04, Bresser 5CH, rain, wind): differential Manchester, bits inverted, every
/// byte followed by an even parity bit; the payload xors to 0 and has a CRC-8 (poly 0x07); bytes
/// LSB first. Byte 0: channel and the sensor's random ID.
fn hideki(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let n = (r.len() + 4) / 9;
        if ![8, 9, 10, 14].contains(&n) {
            return None;
        }
        let head = take(r, 0, 2);
        let mut sync = (head[0] as u32) << 1 | (head[1] >> 7) as u32;
        let start = (0..4).find(|_| {
            let hit = sync == 0x0D;
            sync >>= 1;
            hit
        })
        .map(|i| 9 - i)?;
        let inv: Row = r.iter().map(|&x| !x).collect();
        let mut pk = Vec::new();
        for i in 0..n - 1 {
            let at = start + 9 * i;
            let x = take(&inv, at, 1)[0];
            if inv.get(at + 8).copied().unwrap_or(false) != (x.count_ones() % 2 == 1) {
                return None;
            }
            pk.push(x);
        }
        if pk[..pk.len() - 1].iter().fold(0, |a, &x| a ^ x) != 0 || crc8(&pk, 0x07) != 0 {
            return None;
        }
        let pk: Vec<u8> = pk.iter().map(|x| x.reverse_bits()).collect();
        if ((pk[1] >> 1) & 0x1F) as usize + 2 != n - 1 {
            return None;
        }
        let mut ch = (pk[0] >> 5) & 0xF;
        if ch >= 5 {
            ch -= 1;
        }
        let id = format!("{:X}", pk[0] & 0xF);
        let mut t = (pk[4] & 0xF) as i32 * 100 + bcd(pk[3]);
        if pk[4] >> 7 == 0 {
            t = -t;
        }
        let low = pk[4] >> 6 & 1 == 0;
        let d = |model: &str| Decoded::new("cresta", id.clone()).channel(ch).value("model", json!(model));
        Some(match n {
            10 => d("TS04").value("temperature_c", r1(t as f64 / 10.0)).value("humidity", json!(bcd(pk[5]))).value("battery_low", json!(low)),
            8 => d("temperature").value("temperature_c", r1(t as f64 / 10.0)).value("battery_low", json!(low)),
            9 => {
                let rain = ((pk[4] as u32) << 8 | pk[3] as u32) as f64 * 0.7;
                d("rain").value("rain_mm", r1(rain)).value("battery_low", json!(pk[1] >> 6 & 1 == 0))
            }
            _ => {
                const DIR: [i32; 16] = [0, 15, 13, 14, 9, 10, 12, 11, 1, 2, 4, 3, 8, 7, 5, 6];
                let mph = 0.44704;
                let avg = ((pk[8] & 0xF) as i32 * 100 + bcd(pk[7])) as f64 / 10.0 * mph;
                let gust = ((pk[9] >> 4) as i32 * 100 + (pk[9] & 0xF) as i32 * 10 + (pk[8] >> 4) as i32) as f64 / 10.0 * mph;
                let dir = DIR[(pk[10] >> 4) as usize] as f64 * 22.5;
                wind(d("wind").value("temperature_c", r1(t as f64 / 10.0)).value("battery_low", json!(low)), Some(avg), Some(gust), Some(dir))
            }
        })
    })
}

/// LaCrosse TX141TH-Bv2 / TFA 30.3221.02 / 30.3249.02 and the TX141-Bv2/Bv3 thermometers: PWM
/// 208 / 417 µs (inverted: long = 1) after 833 µs syncs, sent up to 12 times. TH: `[id] [B T CC
/// temp12] [hum] [LFSR digest 0x31 / 0xF4]`, temperature in 0.1 °C + 50 °C. The plain thermometers
/// have no check: their row must repeat. The TX141W / TX145wsdth wind and thermo-hygro sensor sends
/// 65-bit rows with a CRC-8 (0x31) and a 4-bit message type.
fn lacrosse_tx141(rows: &[Row]) -> Option<Decoded> {
    let rows: Vec<Row> = rows.iter().map(|r| r.iter().map(|&x| !x).collect()).collect();
    // TX141W / TX145wsdth: 65 bits, `00001 ID19 B T CC TYPE4 VALUE12 VALUE12 CRC-8`.
    let w = rows.iter().filter(|r| r.len() >= 64).map(|r| take(r, 0, 8)).find(|b| b[0] >> 3 == 1 && crc8(b, 0x31) == 0);
    if let Some(b) = w {
        let id = ((b[0] & 7) as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        let (v1, v2) = ((b[4] as i32) << 4 | (b[5] >> 4) as i32, ((b[5] & 0xF) as i32) << 8 | b[6] as i32);
        let d = Decoded::new("lacrosse_tx141", format!("{id:05X}")).channel(b[3] >> 4 & 3).value("battery_low", json!(b[3] >> 7 == 1));
        return match b[3] & 0xF {
            1 => Some(d.value("temperature_c", r1((v1 - 500) as f64 / 10.0)).value("humidity", json!(v2))),
            2 => Some(wind(d, Some(v1 as f64 / 36.0), None, Some(v2 as f64))),
            _ => None,
        };
    }
    let digest_ok = |r: &Row| (40..=41).contains(&r.len()) && {
        let b = take(r, 0, 5);
        lfsr8_reflect(&b[..4], 0x31, 0xF4) == b[4]
    };
    let r = rows.iter().find(|r| digest_ok(r)).or_else(|| repeated(&rows, if rows.len() > 5 { 5 } else { 3 }, 32).filter(|r| r.len() < 40))?;
    let b = take(r, 0, 5);
    let th = r.len() >= 40;
    let t = ((((b[1] & 0xF) as i32) << 8 | b[2] as i32) - 500) as f64 / 10.0;
    let hum = th.then_some(b[3] as i32);
    if b[0] == 0 || hum.is_some_and(|h| h == 0 || h > 100) || !(-40.0..=140.0).contains(&t) {
        return None;
    }
    // TX141-Bv2/Bv3: the bit means battery OK.
    let low = (b[1] >> 7 == 1) == th;
    let d = out("lacrosse_tx141", format!("{:02X}", b[0]), Some(t), hum, Some(low));
    Some(if r.len() == 32 { d } else { d.channel(b[1] >> 4 & 3) })
}

/// 36-bit PPM sensors share `[id 8] [B ? CC] [temp 12, signed, 0.1 °C]`: rows of 36 or 37 bits as bytes.
fn rows36(rows: &[Row], n: usize, max_bits: usize) -> Option<Vec<u8>> {
    let r = repeated(rows, n, 36).filter(|r| r.len() <= max_bits)?;
    Some(take(r, 0, 5))
}

pub(crate) fn temp12(b: &[u8]) -> f64 {
    (((b[1] as i16) << 12 | (b[2] as i16) << 4) >> 4) as f64 / 10.0
}

/// Rubicson / TFA 30.3197 / inFactory PT-310: 36-bit PPM rows sent 12 times, `[id] [B 0 CC]
/// [temp12] [F] [CRC-8 0x31 init 0x6C]`.
fn rubicson(rows: &[Row]) -> Option<Decoded> {
    let b = rows36(rows, 3, 38)?;
    (b[3] & 0xF0 == 0xF0 && rubicson_crc(&b)).then(|| out("rubicson", format!("{:02X}", b[0]), Some(temp12(&b)), None, Some(b[1] & 0x80 == 0)).channel((b[1] >> 4 & 3) + 1))
}

fn rubicson_crc(b: &[u8]) -> bool {
    crc8i(&[b[0], b[1], b[2], b[3] & 0xF0, (b[3] & 0xF) << 4 | b[4] >> 4], 0x31, 0x6C) == 0
}

/// Nexus / FreeTec NC-7345 / TFA 30.3209 / Solight TE82S: 36-bit PPM rows sent 12 times, `[id]
/// [B T CC] [temp12] [F] [humidity 8]`. No check besides the constant nibble and the repeats.
fn nexus(rows: &[Row]) -> Option<Decoded> {
    let b = rows36(rows, 3, 37)?;
    let hum = ((b[3] & 0xF) << 4 | b[4] >> 4) as i32;
    let bad = (b[0] == 0 && b[2] == 0 && b[3] == 0) || (b[0] == 0xFF && b[2] == 0xFF && b[3] == 0xFF);
    if b[3] & 0xF0 != 0xF0 || bad || b[1] & 0x30 == 0x30 || rubicson_crc(&b) || hum > 100 {
        return None;
    }
    let d = out("nexus", format!("{:02X}", b[0]), Some(temp12(&b)), (hum != 0).then_some(hum), Some(b[1] & 0x80 == 0));
    Some(d.channel((b[1] >> 4 & 3) + 1))
}

/// Prologue / FreeTec NC-7104 / Pearl NC-7159: 36-bit PPM rows (2 / 4 ms gaps) sent 7 times after a
/// 9 ms sync: `[type 9 or 5] [id 8] [B b CC] [temp12] [humidity 8, 0xCC = none]`. No check: the row
/// must repeat four times.
fn prologue(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 4, 36).filter(|r| r.len() <= 37)?;
    let b = take(r, 0, 5);
    if b[0] >> 4 != 9 && b[0] >> 4 != 5 {
        return None;
    }
    let id = b[0] << 4 | b[1] >> 4;
    let t = (((b[2] as i16) << 8 | (b[3] as i16 & 0xF0)) >> 4) as f64 / 10.0;
    let hum = (b[3] & 0xF) << 4 | b[4] >> 4;
    // An Alecto V1 frame can look like this one: its humidity field is BCD.
    if hum > 100 && hum != 0xCC {
        return None;
    }
    let d = out("prologue", format!("{id:02X}"), Some(t), (hum != 0xCC).then_some(hum as i32), Some(b[1] & 8 == 0));
    Some(d.channel((b[1] & 3) + 1).value("button", json!(b[1] & 4 != 0)))
}

/// TFA Twin Plus 30.3049 / Conrad KW9010 / Ea2 BL999: 36-bit PPM rows (2 / 4 ms), LSB first, the
/// last nibble the sum of the eight before.
fn tfa_twin_plus(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 2, 36).filter(|r| r.len() == 36)?;
    let b = take(r, 0, 5);
    let rb: Vec<u8> = b.iter().map(|x| x.reverse_bits()).collect();
    if b.iter().all(|&x| x == 0) || nibble_sum(&rb[..4]) & 0xF != (rb[4] & 0xF) as u32 {
        return None;
    }
    let t = ((rb[2] & 0x1F) as i32) << 4 | (rb[1] >> 4) as i32;
    let t = if b[2] & 7 != 0 { t - 512 } else { t } as f64 / 10.0;
    let id = (rb[0] & 0xF) | (rb[0] & 0xC0) >> 2;
    let d = out("tfa_twin_plus", format!("{id:02X}"), Some(t), Some((rb[3] & 0x7F) as i32 - 28), Some(b[1] >> 7 == 1));
    Some(d.channel(b[0] >> 2 & 3))
}

/// TFA pool thermometer 30.3160: 28-bit PPM rows (2 / 4.6 ms) sent 10 times, `CCCC IIIIIIII
/// TTTTTTTTTTTT DD B F`, C = nibble sum − 1.
fn tfa_pool(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 7, 28).filter(|r| r.len() == 28)?;
    let b = take(r, 0, 4);
    let chk = nibble_sum(&b[1..3]) + (b[0] & 0xF) as u32 + (b[3] >> 4) as u32;
    if (chk.wrapping_sub(1)) & 0xF != (b[0] >> 4) as u32 {
        return None;
    }
    let raw = ((b[1] & 0xF) as i32) << 8 | b[2] as i32;
    let t = if raw > 2048 { raw - 4096 } else { raw } as f64 / 10.0;
    let d = out("tfa_pool", format!("{:02X}", (b[0] & 0xF) << 4 | b[1] >> 4), Some(t), None, Some(b[3] & 0x20 == 0));
    Some(d.channel(b[3] >> 6))
}

/// Auriol HG02832 / HG05124A-DCF / Rubicson 48957: PWM 252 / 612 µs after 860 µs syncs, 40 bits
/// inverted, `II HH F TTT CC`; check: CRC-8 (0x31, init 0x53) of the xor of bytes 0–3.
fn auriol_hg02832(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 40).find_map(|r| {
        let b: Vec<u8> = take(r, 0, 5).iter().map(|x| !x).collect();
        if crc8i(&[b[0] ^ b[1] ^ b[2] ^ b[3]], 0x31, 0x53) != b[4] {
            return None;
        }
        let d = out("auriol_hg02832", format!("{:02X}", b[0]), Some(temp12(&[0, b[2], b[3]])), Some(b[1] as i32), Some(b[2] >> 7 == 1));
        Some(d.channel((b[2] >> 4 & 3) + 1))
    })
}

/// Auriol AFW 2 A1: 36-bit PPM rows sent 12 times, `[id] [B b CC] [temp12] [A] [humidity 8]`.
fn auriol_afw2a1(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 12, 36)?;
    let b = take(r, 0, 5);
    let (t, hum) = (temp12(&b), ((b[3] & 0xF) << 4 | b[4] >> 4) as i32);
    if b[3] >> 4 != 0xA || hum > 100 || !(-51.1..=76.7).contains(&t) {
        return None;
    }
    Some(out("auriol_afw2a1", format!("{:02X}", b[0]), Some(t), Some(hum), Some(b[1] >> 7 == 0)).channel((b[1] >> 4 & 3) + 1))
}

/// Auriol AHFL 433B2: 42-bit PPM rows (2.1 / 4.15 ms), `II [B X CC] TTT HH(7)0 4 SS(6)`, S = sum
/// of the nine nibbles before.
fn auriol_ahfl(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 42).find_map(|r| {
        let b = take(r, 0, 6);
        let chk = (((b[4] & 0xF) << 2) | b[5] >> 6) as u32;
        if b[4] & 0xF0 != 0x40 || b[3] & 1 != 0 || (nibble_sum(&b[..4]) + (b[4] >> 4) as u32) & 0x3F != chk {
            return None;
        }
        Some(out("auriol_ahfl", format!("{:02X}", b[0]), Some(temp12(&b)), Some((b[3] >> 1) as i32), Some(b[1] >> 7 == 0)).channel((b[1] >> 4 & 3) + 1))
    })
}

/// Auriol AFT 77 B2: 68-bit PPM rows, prefix 0xA, then `5 C II 0 F S TTT 0 0 SS LL`: temperature
/// BCD in 0.1 °C, an add-sum and a reflected LFSR digest (0x83, key 0xEC).
fn auriol_aft77b2(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 68).find_map(|r| {
        let raw = take(r, 0, 9);
        let f = take(r, 4, 8);
        let lfsr = f[..6].iter().fold((0u8, 0xECu8), |(mut s, mut key), &x| {
            for i in (0..8).rev() {
                if x >> i & 1 == 1 {
                    s ^= key;
                }
                key = if key & 1 == 1 { key >> 1 ^ 0x83 } else { key >> 1 };
            }
            (s, key)
        });
        if raw[0] != 0xA5 || sum(&f[..6]) != f[6] || lfsr.0 != f[7] {
            return None;
        }
        let mut t = (raw[4] >> 4) as i32 * 100 + (raw[4] & 0xF) as i32 * 10 + (raw[5] >> 4) as i32;
        if raw[3] & 8 != 0 {
            t = -t;
        }
        Some(out("auriol_aft77b2", format!("{:02X}", f[1]), Some(t as f64 / 10.0), None, None))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// rtl_433's `{bits}hex` row notation.
    pub fn row(hex: &str, bits: usize) -> Row {
        let v: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        (0..bits).map(|i| v.get(i / 8).is_some_and(|x| x >> (7 - i % 8) & 1 == 1)).collect()
    }

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    #[test]
    fn building_blocks() {
        assert_eq!((xor(&[0x12, 0x34, 0x26]), xor(&[0x12, 0x34, 0x27])), (0, 1));
        assert_eq!((odd(0b1011u8), odd(0b1001u8), odd(u64::MAX)), (true, false, false));
        assert_eq!((f_to_c(212.0), r1(f_to_c(70.0))), (100.0, json!(21.1)));
        assert_eq!((compass16(4), compass16(0x1F)), (90.0, 337.5));
        assert_eq!(crc16(b"123456789", 0x1021, 0), 0x31C3);
        assert_eq!(bcd(0x47), 47);
    }

    #[test]
    fn lacrosse_it_example() {
        // rtl_433 lacrosse_tx35.c: TX29 id 10, 4.8 °C, no humidity sensor.
        let d = lacrosse_it_rows(&[row("aa2dd49284486aec", 64)]).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")), ("0A", json!(4.8), Value::Null));
        assert!(lacrosse_it_rows(&[row("aa2dd49284486aed", 64)]).is_none());
    }

    #[test]
    fn bresser_5in1_example() {
        // rtl_433 bresser_5in1.c comment, the message after the preamble.
        let r = row("aaaaaa2dd4ee937ff7bffbef9efeaebfffff116c8008400410610151400000", 248);
        let d = bresser_5in1(&[r]).unwrap();
        assert_eq!(d.id, "6C");
        assert_eq!((val(&d, "temperature_c"), val(&d, "humidity")), (json!(16.1), json!(51)));
        assert_eq!((val(&d, "wind_max_m_s"), val(&d, "wind_avg_m_s"), val(&d, "wind_dir_deg")), (json!(0.8), json!(0.4), json!(90.0)));
        assert_eq!((val(&d, "rain_mm"), val(&d, "battery_low")), (json!(4.0), json!(false)));
    }

    #[test]
    fn bresser_6in1_example() {
        // rtl_433 bresser_6in1.c comment: 11.8 °C, 81 %, gust 5.7 m/s, average 4.0 m/s.
        let r = row("aaaa2dd45eaa188002c318fa8ffb2768118481fff07200", 184);
        let d = bresser_6in1(std::slice::from_ref(&r)).unwrap();
        assert_eq!((d.id.as_str(), d.channel.as_deref()), ("188002C3", Some("0")));
        assert_eq!((val(&d, "temperature_c"), val(&d, "humidity")), (json!(11.8), json!(81)));
        assert_eq!((val(&d, "wind_avg_m_s"), val(&d, "wind_max_m_s")), (json!(4.0), json!(5.7)));
        // The raw row as rtl_433 printed it, preamble unaligned: 3.0 °C, 95 %.
        let d = bresser_6in1(&[row("55555555545ba999263100058631fffffe66d006092bffe0cff8", 205)]).unwrap();
        assert_eq!((val(&d, "temperature_c"), val(&d, "humidity")), (json!(3.0), json!(95)));
        let mut bad = r;
        bad[100] = !bad[100];
        assert!(bresser_6in1(&[bad]).is_none());
    }

    #[test]
    fn bresser_7in1_example() {
        // rtl_433 bresser_7in1.c comment (bytes after the sync), 0.08 klx.
        let r = row("aaaaaa2dd410b8b4a5a3ca10aaaaaaaaaaaaaa8bcacbaaaa2aaaaaaaaaaa0000000000000000", 302);
        let d = bresser_7in1(&[r]).unwrap();
        assert_eq!(val(&d, "light_lux"), json!(80));
        assert!(d.values.contains_key("temperature_c") && d.values.contains_key("wind_avg_m_s"));
    }

    #[test]
    fn fineoffset_wh24_example() {
        // rtl_433 fineoffset.c comment: id 191, 11.8 °C, 78 %, 266°, 1.12 / 2.24 m/s, 22.2 mm.
        let r = row("aaaaaaaaaa2dd424bf0ae2064e0802004a00010000008f0720", 195);
        let d = fineoffset_wh24(&[r]).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "model")), ("BF", json!("WH24")));
        assert_eq!((val(&d, "temperature_c"), val(&d, "humidity"), val(&d, "wind_dir_deg")), (json!(11.8), json!(78), json!(266.0)));
        assert_eq!((val(&d, "wind_avg_m_s"), val(&d, "wind_max_m_s"), val(&d, "rain_mm")), (json!(1.1), json!(2.2), json!(22.2)));
    }

    #[test]
    fn ecowitt_wh31_frame() {
        // Built from the layout: type 0x30, id 0x9A, channel 2, 23.0 °C, 56 %.
        let mut b = vec![0x30, 0x9A, 0x90 | 2, (630 & 0xFF) as u8, 56];
        b[2] |= (630 >> 8) as u8;
        b.push(crc8(&b, 0x31));
        b.push(sum(&b));
        let hex: String = ["aaaa2dd4".to_string(), b.iter().map(|x| format!("{x:02x}")).collect()].concat();
        let d = ecowitt_wh31(&[row(&hex, hex.len() * 4)]).unwrap();
        assert_eq!((d.id.as_str(), d.channel.as_deref(), val(&d, "temperature_c"), val(&d, "humidity")), ("9A", Some("2"), json!(23.0), json!(56)));
    }

    #[test]
    fn oregon_checksum_and_temperature() {
        // THN132N-style nibbles (after reflection): EC40 channel 1, id 0x5B, battery ok, -12.3 °C.
        let mut m = vec![0xEC, 0x40, 0x1B, 0x50, 0x32, 0x18, 0x00, 0x00];
        let s = nibble_sum(&m[..6]) & 0xFF;
        m[6] = ((s & 0xF) << 4 | s >> 4) as u8;
        assert!(os_checksum(&m, 12));
        assert_eq!(os_temp(&m), -12.3);
        m[6] ^= 1;
        assert!(!os_checksum(&m, 12));
    }

    #[test]
    fn hideki_ts04_frame() {
        // TS04: channel 1, id 4, 24.1 °C, 65 %, battery ok; bytes LSB first, then parity and inversion.
        let mut pk: Vec<u8> = vec![0x24, 7 << 1, 0x00, 0x41, 0xC2, 0x65, 0x00];
        let x = pk.iter().fold(0, |a, &b| a ^ b);
        pk.push(x);
        let mut raw: Vec<u8> = pk.iter().map(|b| b.reverse_bits()).collect();
        raw.push(crc8(&raw, 0x07));
        let mut bits: Row = vec![false, false, false, false, false, true, true, false, true];
        for b in raw {
            let bb: Row = (0..8).rev().map(|i| b >> i & 1 == 1).collect();
            let par = b.count_ones() % 2 == 1;
            bits.extend(bb.iter().map(|&x| !x));
            bits.push(!par);
        }
        let d = hideki(&[bits]).unwrap();
        assert_eq!((d.id.as_str(), d.channel.as_deref()), ("4", Some("1")));
        assert_eq!((val(&d, "temperature_c"), val(&d, "humidity"), val(&d, "battery_low")), (json!(24.1), json!(65), json!(false)));
    }

    #[test]
    fn tx141th_digest() {
        // DecLAB's TX141TH-Bv2 sample as sent (inverted): id 0x5C, channel 0, 22.3 °C, 48 %.
        let r = row("a3fd2ccf9f", 40);
        let d = lacrosse_tx141(&[r.clone(), r]).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")), ("5C", json!(22.3), json!(48)));
    }

    #[test]
    fn rubicson_and_nexus_share_the_layout() {
        // Rubicson: id 0x2D, channel 1, battery ok, 23.8 °C, CRC.
        let mut b = [0x2D, 0x80, 0xEE, 0xF0, 0x00];
        let c = crc8i(&[b[0], b[1], b[2], 0xF0], 0x31, 0x6C);
        b[3] |= c >> 4;
        b[4] = c << 4;
        let r = row(&b.iter().map(|x| format!("{x:02x}")).collect::<String>(), 36);
        let d = rubicson(&[r.clone(), r.clone(), r.clone()]).unwrap();
        assert_eq!((d.id.as_str(), d.channel.as_deref(), val(&d, "temperature_c")), ("2D", Some("1"), json!(23.8)));
        assert!(nexus(&[r.clone(), r.clone(), r]).is_none());
        // Nexus: id 0x5E, channel 1, 28.6 °C, 25 %.
        let r = row("5e811ef190", 36);
        let d = nexus(&[r.clone(), r.clone(), r.clone()]).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")), ("5E", json!(28.6), json!(25)));
        assert!(nexus(&[r.clone(), r]).is_none(), "needs three repeats");
    }

    #[test]
    fn prologue_rffhem_example() {
        // RFFHEM SD_ProtocolData.pm: "Prologue | Id:145 Ch:0 T: 2.6, Bat:ok" (their ID is type and id).
        let bits = "100100010110000000000001101000001010";
        let r: Row = bits.chars().map(|c| c == '1').collect();
        let d = prologue(&vec![r; 4]).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "temperature_c")), ("16", json!(2.6)));
    }

    #[test]
    fn auriol_hg02832_check() {
        // id 0x22, 92 %, channel 2, 18.4 °C.
        let b = [0x22u8, 92, 0x10, 184, 0];
        let chk = crc8i(&[b[0] ^ b[1] ^ b[2] ^ b[3]], 0x31, 0x53);
        let hex: String = [b[0], b[1], b[2], b[3], chk].iter().map(|x| format!("{:02x}", !x)).collect();
        let d = auriol_hg02832(&[row(&hex, 40)]).unwrap();
        assert_eq!((d.id.as_str(), d.channel.as_deref(), val(&d, "temperature_c"), val(&d, "humidity")), ("22", Some("2"), json!(18.4), json!(92)));
    }

    #[test]
    fn slicers() {
        // PPM: 1 ms = 0, 2 ms = 1, 4 ms ends the row.
        let p = [500, 1000, 500, 2000, 500, 4000, 500, 1000, 500, 7000];
        assert_eq!(ppm(&p, 1000, 2000), vec![vec![false, true], vec![false]]);
        // PWM: short mark = 1, sync mark starts a new row.
        let p = [208, 417, 417, 208, 833, 833, 208, 417, 208, 7000];
        assert_eq!(pwm(&p, 208, 417, 833, 625), vec![vec![true, false], vec![true, true]]);
        // Differential Manchester: two halves = 1, a whole bit = 0.
        let p = [520, 520, 1040, 520, 520, 7000];
        assert_eq!(dmc(&p, 520, 1040, 240, 4000), vec![vec![true, false, true]]);
    }
}
