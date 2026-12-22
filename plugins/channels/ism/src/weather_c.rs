//! 433 MHz weather sensors, batch C: Ambient Weather TX-8300 / TFA 30.3211.02, Baldr / RainPoint
//! rain gauge and E0666TH thermo-hygrometer, EMOS E6016 rain gauge, EMOS E6016 station / E6018
//! thermo-hygrometer, Emos TTX201 / IROX ETS69, Eurochron EFTH-800, Globaltronics GT-WT-03, Inkbird
//! ITH-20R / IBS-P01R (FSK), Oregon Scientific v1, RainPoint HCS012ARF, Sainlogic / Gevanti SA8,
//! Shenzhen Wale WL-TH6R, Telldus FT0385R, ThermoPro TX-2C, Vauno EN8822C / ESUN T21 / Auriol AFT 77
//! A1 and WT450 / WT260H / WT405H (UPM/Esic).
//!
//! Each decoder checks the frame's CRC, sum or parity; the three without one (Baldr rain gauge and
//! thermo-hygrometer, ThermoPro TX-2C) need identical repeats, their constant bits and plausible
//! readings. Esperanza EWS-103 and Kedsum / Pearl NC-7415 frames are the Conrad S3318P frame
//! (`conrad_s3318p`), WEC-2103 / Tchibo 602012 frames the inFactory frame (`infactory`).
//!
//! shortcut: the radio-clock messages (EMOS E6016, TTX201 / ETS69, EFTH-800) are not decoded. Auriol
//! V2, Renkforce E_TA and Viking stay identify-only: no stated layout, or a layout with no check
//! and no second source. Add them when a capture confirms the layout.

use crate::decoders::{Decoded, Proto, Timing::*, p};
use crate::weather::{
    ANY, Row, after, bcd, crc8i, dmc, mc_zerobit, nibble_sum, nrz, out, ppm, pwm, r1, repeated,
    sum, take, temp12, wind,
};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "ambientweather_tx8300",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(ambientweather_tx8300),
    ),
    p(
        "emos_e6016_rain",
        ANY,
        None,
        Pwm(300, 800),
        Some(|p| emos_e6016_rain(&pwm(p, 300, 800, 0, 1000))),
    ),
    p(
        "emos_e6016",
        ANY,
        None,
        Pwm(280, 796),
        Some(|p| emos_e6016(&pwm(p, 280, 796, 1836, 3000))),
    ),
    p(
        "emos_ttx201",
        ANY,
        None,
        Any,
        Some(|p| emos_ttx201(&mc_zerobit(p, 510, 1700))),
    ),
    p(
        "eurochron_efth800",
        ANY,
        None,
        Pwm(250, 500),
        Some(|p| eurochron_efth800(&inv(pwm(p, 250, 500, 750, 900)))),
    ),
    p(
        "gt_wt_03",
        ANY,
        None,
        Pwm(256, 625),
        Some(|p| gt_wt_03(&inv(pwm(p, 256, 625, 855, 1000)))),
    ),
    p(
        "inkbird_ith20r",
        ANY,
        None,
        Any,
        Some(|p| inkbird_ith20r(&nrz(p, 100.0))),
    ),
    p("oregon_v1", ANY, None, Any, Some(oregon_v1)),
    p(
        "rainpoint_hcs012arf",
        ANY,
        None,
        Any,
        Some(rainpoint_hcs012arf),
    ),
    p("sainlogic_sa8", ANY, None, Any, Some(sainlogic_sa8)),
    p(
        "wale_wl_th6r",
        ANY,
        None,
        Pwm(365, 605),
        Some(|p| wale_wl_th6r(&inv(pwm(p, 365, 605, 0, 780)))),
    ),
    p(
        "telldus_ft0385r",
        ANY,
        None,
        Any,
        Some(|p| telldus_ft0385r(&mc_zerobit(p, 500, 2400))),
    ),
    p(
        "vauno_en8822c",
        ANY,
        None,
        Ppm(2000, 4000),
        Some(|p| vauno_en8822c(&ppm(p, 2000, 4000))),
    ),
    p(
        "upm_esic",
        ANY,
        None,
        Any,
        Some(|p| wt450(&dmc(p, 976, 1952, 300, 18_000))),
    ),
    p(
        "thermopro_tx2c",
        ANY,
        None,
        Ppm(1958, 3825),
        Some(|p| thermopro_tx2c(&ppm(p, 1958, 3825))),
    ),
    p(
        "baldr_therm",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| baldr_therm(&ppm(p, 1000, 2000))),
    ),
    p(
        "baldr_rain",
        ANY,
        None,
        Ppm(1000, 2000),
        Some(|p| baldr_rain(&ppm(p, 1000, 2000))),
    ),
    // Identify only (see the shortcut note at the top).
    p("auriol_v2", &[(74, 74)], None, Any, None),
    p("renkforce_et", &[(74, 74)], None, Ppm(960, 1740), None),
    p("viking", &[(284, 286)], None, Any, None),
];

fn inv(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|r| r.into_iter().map(|x| !x).collect())
        .collect()
}

fn f_to_c(f: f64) -> f64 {
    (f - 32.0) * 5.0 / 9.0
}

/// The first row of `bits` to `bits + extra` bits whose first `bits` bits occur in at least `n` such rows.
fn repeated_prefix(rows: &[Row], n: usize, bits: usize, extra: usize) -> Option<&Row> {
    let ok: Vec<&Row> = rows
        .iter()
        .filter(|r| (bits..=bits + extra).contains(&r.len()))
        .collect();
    ok.iter()
        .find(|r| ok.iter().filter(|x| x[..bits] == r[..bits]).count() >= n)
        .copied()
}

/// CRC-16, LSB first (reflected polynomial).
fn crc16_lsb(data: &[u8], poly: u16, init: u16) -> u16 {
    data.iter().fold(init, |mut c, &b| {
        c ^= b as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ poly } else { c >> 1 };
        }
        c
    })
}

fn le16(lo: u8, hi: u8) -> u16 {
    (hi as u16) << 8 | lo as u16
}

/// Ambient Weather TX-8300 / TFA 30.3211.02: 74-bit PPM rows (1936 / 3888 µs gaps), a 2-bit counter,
/// `HH ??CCNIII IIIITTTT ttttuuuu` (BCD humidity and temperature), the same 4 bytes inverted, then
/// a nibble checksum: `!Σnibbles` and `!Σ(nibble & 5)`. Above 79 % the first data gap is 5.8 ms.
fn ambientweather_tx8300(p: &[u32]) -> Option<Decoded> {
    let q: Vec<u32> = p
        .iter()
        .map(|&w| if (5000..6500).contains(&w) { 4000 } else { w })
        .collect();
    ppm(&q, 2000, 4000)
        .iter()
        .filter(|r| r.len() == 74)
        .find_map(|r| {
            let mut b = take(r, 2, 9);
            for x in &mut b[4..8] {
                *x = !*x;
            }
            b[0] = b[0] & 0x7F | b[4] & 0x80;
            let x = nibble_sum(&b[..4]);
            let y: u32 = b[..4]
                .iter()
                .map(|&v| (v & 5) as u32 + (v >> 4 & 5) as u32)
                .sum();
            let chk = ((!x & 0xF) << 4 | (!y & 0xF)) as u8;
            if b[..4] != b[4..8] || chk != b[8] || b[2] & 0xF > 9 || b[3] >> 4 > 9 || b[3] & 0xF > 9
            {
                return None;
            }
            let t = (b[2] & 0xF) as f64 * 10.0 + (b[3] >> 4) as f64 + (b[3] & 0xF) as f64 / 10.0;
            let t = if b[1] & 8 != 0 { -t } else { t };
            let hum = (b[0] >> 4 <= 9 && b[0] & 0xF <= 9).then(|| bcd(b[0]));
            let id = (b[1] & 7) << 4 | b[2] >> 4;
            Some(
                out(
                    "ambientweather_tx8300",
                    format!("{id:02X}"),
                    Some(t),
                    hum,
                    None,
                )
                .channel(b[1] >> 4 & 3),
            )
        })
}

/// EMOS E6016 rain gauge: PWM 300 / 800 µs, 72–73-bit rows sent three times or more, `555A75` before
/// inversion, then `II BU UU UR RR XX`: R × 0.7 mm, X = sum of the bytes before.
fn emos_e6016_rain(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<Row> = rows
        .iter()
        .filter(|r| (72..=73).contains(&r.len()))
        .cloned()
        .collect();
    let r = repeated(&ok, 3, 72)?;
    if take(r, 0, 3) != [0x55, 0x5A, 0x75] {
        return None;
    }
    let b: Vec<u8> = take(r, 0, 9).iter().map(|x| !x).collect();
    if sum(&b[..8]) != b[8] {
        return None;
    }
    let rain = (((b[6] & 0xF) as u32) << 8 | b[7] as u32) as f64 * 0.7;
    Some(
        out(
            "emos_e6016_rain",
            format!("{:02X}", b[3]),
            None,
            None,
            Some(b[4] >> 6 == 0),
        )
        .value("rain_mm", r1(rain)),
    )
}

/// EMOS E6016 station (with wind and a radio clock) / E6018 thermo-hygrometer: PWM 280 / 796 µs,
/// 120-bit rows after 1836 µs syncs, `555A7C` before inversion, then `II VK KK KK KK CT TT HH SS DF
/// XX RR`: V = 2 for the E6016, temperature 12 bit signed in 0.1 °C, wind S × 0.295 m/s, D × 22.5°,
/// X = sum of the bytes before, R a repeat counter.
fn emos_e6016(rows: &[Row]) -> Option<Decoded> {
    let r = repeated_prefix(rows, 3, 112, 8).filter(|r| r.len() == 120)?;
    if take(r, 0, 3) != [0x55, 0x5A, 0x7C] {
        return None;
    }
    let b: Vec<u8> = take(r, 0, 14).iter().map(|x| !x).collect();
    if sum(&b[..13]) != b[13] {
        return None;
    }
    let d = out(
        "emos_e6016",
        format!("{:02X}", b[3]),
        Some(temp12(&b[7..10])),
        Some(b[10] as i32),
        Some(b[12] >> 2 & 1 == 0),
    )
    .channel((b[8] >> 4 & 3) + 1);
    // The E6018 sends no wind.
    Some(if b[4] >> 6 == 2 {
        wind(
            d,
            Some(b[11] as f64 * 0.295),
            None,
            Some((b[12] >> 4) as f64 * 22.5),
        )
    } else {
        d
    })
}

/// Emos TTX201 / IROX ETS69: Manchester (510 µs half-bit), 54- or 50-bit packets, `00 00KKKKKK
/// IIIIIIII StttBCCC 0XXXTTTT TTTTTTTT MMMMMMMM`: K = sum of the nibbles from I to T (6 bit),
/// t = type (0 temperature, 5 radio clock), temperature 12 bit signed in 0.1 °C.
fn emos_ttx201(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| r.len() == 50 || r.len() == 54)
        .find_map(|r| {
            let b = take(r, 2, 6);
            let s = nibble_sum(&b[1..6]);
            if r[..4].iter().any(|&x| x)
                || s == 0
                || (b[0] & 0x3F) as u32 != s & 0x3F
                || b[2] & 0x70 != 0
            {
                return None;
            }
            Some(
                out(
                    "emos_ttx201",
                    format!("{:02X}", b[1]),
                    Some(temp12(&b[2..5])),
                    None,
                    Some(b[2] & 8 != 0),
                )
                .channel((b[2] & 7) + 1),
            )
        })
}

/// Eurochron EFTH-800: PWM 250 / 500 µs after four 750 µs syncs, 48-bit rows inverted and sent twice,
/// `?ccc iiii iiii iiii bntt tttt tttt ???? hhhh hhhh xxxx xxxx`: temperature 10 bit signed in
/// 0.1 °C, humidity BCD, CRC-8 (0x31) over all six bytes = 0.
fn eurochron_efth800(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<Row> = rows.iter().filter(|r| r.len() <= 49).cloned().collect();
    let r = repeated(&ok, 2, 48)?;
    let b = take(r, 0, 6);
    if b[..5].iter().all(|&x| x == 0) || crate::decoders::crc8(&b, 0x31) != 0 {
        return None;
    }
    let t = (((b[2] as u16 & 0x3F) << 10 | (b[3] as u16 & 0xF0) << 2) as i16 >> 6) as f64 / 10.0;
    let id = ((b[0] & 0xF) as u16) << 8 | b[1] as u16;
    Some(
        out(
            "eurochron_efth800",
            format!("{id:03X}"),
            Some(t),
            Some(bcd(b[4])),
            Some(b[2] >> 7 == 1),
        )
        .channel((b[0] >> 4 & 7) + 1),
    )
}

/// Globaltronics GT-WT-03: PWM 256 / 625 µs after 855 µs syncs, 41-bit rows inverted, `II HH BMCC
/// TTT XX`: temperature 12 bit signed in 0.1 °C, humidity 10 = LL, 110 = HH. X: per byte, xor a key
/// (0x3100 shifted right once per bit, low byte) for every set bit, then xor 0x2D.
fn gt_wt_03(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 41).find_map(|r| {
        let b = take(r, 0, 5);
        let chk = b[..4].iter().fold(0u8, |s, &x| {
            (0..8).fold(s, |s, i| {
                if x >> (7 - i) & 1 == 1 {
                    s ^ (0x3100u16 >> i) as u8
                } else {
                    s
                }
            })
        });
        let t = temp12(&b[1..4]);
        let h = b[1] as i32;
        if b.iter().all(|&x| x == 0)
            || chk ^ b[4] ^ 0x2D != 0
            || !(-50.1..=70.1).contains(&t)
            || (h != 10 && h != 110 && !(20..=95).contains(&h))
        {
            return None;
        }
        let hum = match h {
            10 => 0,
            110 => 100,
            h => h,
        };
        Some(
            out(
                "gt_wt_03",
                format!("{:02X}", b[0]),
                Some(t),
                Some(hum),
                Some(b[2] >> 7 == 1),
            )
            .channel((b[2] >> 4 & 3) + 1)
            .value("button", json!(b[2] >> 6 & 1 == 1)),
        )
    })
}

/// Inkbird ITH-20R / IBS-P01R: FSK NRZ at 100 µs, after AAAAAA 2DD4 `D3910F SS NN VVVV BB IIII TTTT
/// EEEE HHHH CCCC` (16-bit fields little-endian): battery %, sensor count (2 = external probe), 0.1 °C
/// temperatures (external 0x0514 = none), humidity in 0.1 %, CRC-16 (0x8005 reflected, init 0x2F61).
fn inkbird_ith20r(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0xAA, 0xAA, 0xAA, 0x2D, 0xD4], 40)?;
        let b = take(r, at, 18);
        if at + 18 * 8 > r.len() || crc16_lsb(&b[..16], 0xA001, 0x86F4) != le16(b[16], b[17]) {
            return None;
        }
        let ext = le16(b[12], b[13]);
        let mut d = out(
            "inkbird_ith20r",
            format!("{:04X}", le16(b[8], b[9])),
            Some(le16(b[10], b[11]) as i16 as f64 / 10.0),
            None,
            None,
        )
        .value("humidity", r1(le16(b[14], b[15]) as f64 / 10.0))
        .value("battery_pct", json!(b[7]));
        if ext != 0x0514 {
            d = d.value("temperature_ext_c", r1(ext as i16 as f64 / 10.0));
        }
        Some(d)
    })
}

/// Oregon Scientific v1: Manchester at 1465 µs half-bits after 12 preamble pulses and a 5.8 ms sync;
/// 32 bits, each byte LSB first, as nibbles `I C T T T F S S`: temperature BCD in 0.1 °C, F bit 1 =
/// negative, bit 3 = battery low; S = sum of the first three bytes with end-around carry.
fn oregon_v1(p: &[u32]) -> Option<Decoded> {
    let r = osv1(p)?;
    let b: Vec<u8> = take(&r, 0, 4).iter().map(|x| x.reverse_bits()).collect();
    let n: Vec<u8> = b.iter().flat_map(|&x| [x & 0xF, x >> 4]).collect();
    let cs: u32 = b[..3].iter().map(|&x| x as u32).sum();
    let fold = ((cs & 0xFF) + (cs >> 8)) as u8;
    // Some sensors add one only past 0x180.
    let alt = (if cs > 0x180 { cs + 1 } else { cs } & 0xFF) as u8;
    if r.len() != 32 || b[3] == 0 || (b[3] != fold && b[3] != alt) || n[2..5].iter().any(|&x| x > 9)
    {
        return None;
    }
    let t = n[4] as f64 * 10.0 + n[3] as f64 + n[2] as f64 / 10.0;
    let t = if n[5] & 2 != 0 { -t } else { t };
    Some(
        out(
            "oregon_v1",
            format!("{:X}", n[0]),
            Some(t),
            None,
            Some(n[5] & 8 != 0),
        )
        .channel((n[1] >> 2 & 3) + 1),
    )
}

/// The OSv1 slicer: after the sync, each mark is one or two half-bits high, each gap one or two low;
/// a bit is the level of its first half. A sync gap longer than the sync mark holds a 0's first half.
fn osv1(p: &[u32]) -> Option<Row> {
    const HALF: u32 = 1465;
    let pairs = p.as_chunks::<2>().0;
    let s = pairs
        .iter()
        .position(|c| c[0] >= 3 * HALF && c[1] >= 3 * HALF)?;
    if s < 12 {
        return None;
    }
    let mut halves = Vec::new();
    if pairs[s][1] > pairs[s][0] {
        halves.push(false);
    }
    let n = |w: u32| 1 + (w > HALF * 3 / 2) as usize;
    for (k, c) in pairs.iter().enumerate().skip(s + 1) {
        halves.extend(std::iter::repeat_n(true, n(c[0])));
        if k + 1 == pairs.len() || c[1] > 14_000 {
            break;
        }
        halves.extend(std::iter::repeat_n(false, n(c[1])));
    }
    Some(halves.into_iter().step_by(2).collect())
}

/// RainPoint HCS012ARF rain gauge: OOK PCM at 320 µs, ten Manchester packets (pauses > 700 µs),
/// inverted, bytes LSB first: `A5 IIIIIIII FF FF RRRR SS` (little-endian), F bit 1 = battery low,
/// rain in 0.1 mm, S = sum of the bytes between A5 and S.
fn rainpoint_hcs012arf(p: &[u32]) -> Option<Decoded> {
    let mut start = 0;
    for i in (1..p.len()).step_by(2) {
        if p[i] <= 700 {
            continue;
        }
        let seg = &p[start..=i];
        start = i + 1;
        let Some(l) = crate::tpms::line(seg, 320.0, false) else {
            continue;
        };
        let bits: Row = l[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .take_while(|c| c[0] != c[1])
            .map(|c| c[0])
            .take(80)
            .collect();
        if bits.len() < 80 {
            continue;
        }
        let b: Vec<u8> = take(&bits, 0, 10)
            .iter()
            .map(|x| x.reverse_bits())
            .collect();
        if b[0] != 0xA5 || sum(&b[1..9]) != b[9] {
            continue;
        }
        let id = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
        return Some(
            out(
                "rainpoint_hcs012arf",
                format!("{id:08X}"),
                None,
                None,
                Some(b[5] & 2 != 0),
            )
            .value("rain_mm", r1(le16(b[7], b[8]) as f64 / 10.0)),
        );
    }
    None
}

/// Sainlogic / Gevanti SA8 station: OOK PCM at 200 µs, after FC95 41 UART (8N1, LSB first) bytes
/// `465424 IIIIIIIIIIII ?? ?? ?? CCCC ?? TTTT HH 00×5 GGGG WWWW DDDD RRRR ?? BBBB XXXX` (16-bit
/// fields little-endian): temperature 0.1 °C, gust and average 0.01 m/s, rain × 0.42893617 mm, B
/// bit 4 = battery ok; X = CRC-16 (0x8005 reflected, init 0xFFFF) of the bytes after 465424, high
/// byte first.
fn sainlogic_sa8(p: &[u32]) -> Option<Decoded> {
    let l = crate::tpms::line(p, 200.0, false)?;
    let at = after(&l, &[0xFC, 0x95], 16)?;
    let b = (0..41)
        .map(|k| {
            let c = l.get(at + 10 * k..at + 10 * k + 10)?;
            (!c[0] && c[9]).then(|| c[1..9].iter().rev().fold(0u8, |a, &x| a << 1 | x as u8))
        })
        .collect::<Option<Vec<u8>>>()?;
    if crc16_lsb(&b[3..39], 0xA001, 0xFFFF) != le16(b[40], b[39]) {
        return None;
    }
    let id: String = [4, 3, 6, 5, 8, 7]
        .iter()
        .map(|&i| format!("{:02X}", b[i]))
        .collect();
    let d = out(
        "sainlogic_sa8",
        id,
        Some(le16(b[19], b[20]) as i16 as f64 / 10.0),
        Some(b[21] as i32),
        Some(b[38] & 0x10 == 0),
    );
    let (gust, avg) = (
        le16(b[27], b[28]) as f64 / 100.0,
        le16(b[29], b[30]) as f64 / 100.0,
    );
    Some(
        wind(d, Some(avg), Some(gust), Some(le16(b[31], b[32]) as f64))
            .value("rain_mm", r1(le16(b[33], b[34]) as f64 * 0.428_936_17)),
    )
}

/// Shenzhen Wale WL-TH6R (Tuya WL-TH16-R, WSD024-W-433): PWM 365 / 605 µs, 72-bit rows inverted and
/// sent five times; bytes 0–6 xor byte 7: `IIIIII TTTT HH BB PC MM`: temperature int16 in 0.1 °C,
/// battery %, M = 0xA5 ^ xor ^ low and high byte of the sum of bytes 0–6.
fn wale_wl_th6r(rows: &[Row]) -> Option<Decoded> {
    let r = repeated_prefix(rows, 2, 72, 1)?;
    let mut b = take(r, 0, 9);
    let w = b[7];
    for x in &mut b[..7] {
        *x ^= w;
    }
    let x = b[..7].iter().fold(0, |a, &v| a ^ v);
    let s: u16 = b[..7].iter().map(|&v| v as u16).sum();
    let t = ((b[3] as u16) << 8 | b[4] as u16) as i16 as f64 / 10.0;
    if b[8] != 0xA5 ^ x ^ s as u8 ^ (s >> 8) as u8 || !(-20.0..=60.0).contains(&t) || b[5] > 127 {
        return None;
    }
    let id = format!("{:02X}{:02X}{:02X}", b[0], b[1], b[2]);
    Some(
        out(
            "wale_wl_th6r",
            id,
            Some(t),
            Some(b[5] as i32),
            Some(b[6] < 20),
        )
        .value("battery_pct", json!(b[6])),
    )
}

/// Telldus FT0385R (indoor relay of the FT020T / Cotech 36-7959 outdoor unit): Manchester (500 µs
/// half-bit), after the preamble 0 0001 0100, 37 bytes with a CRC-8 (0x31, init 0xC0) that sums to 0:
/// 9-bit wind average / gust (0.1 m/s) and direction, rain total (0.1 mm), outdoor and indoor
/// temperature (12 bit, 0.1 °F + 40 °F) and humidity, pressure (0.1 hPa). 0x7FB = outdoor unit lost.
fn telldus_ft0385r(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0x14, 0xE0], 9)? - 1;
        let b = take(r, at, 37);
        if at + 296 > r.len() || crc8i(&b, 0x31, 0xC0) != 0 {
            return None;
        }
        let w = |msb: u8, lo: u8| ((b[2] >> msb & 1) as u32) << 8 | lo as u32;
        let t_in = ((b[24] >> 4) as u32) << 8 | b[27] as u32;
        let t_out = ((b[24] & 0xF) as u32) << 8 | b[25] as u32;
        let f = |raw: u32| f_to_c((raw as f64 - 400.0) / 10.0);
        let mut d = Decoded::new(
            "telldus_ft0385r",
            format!("{:02X}", (b[0] & 0xF) << 4 | b[1] >> 4),
        )
        .value("temperature_indoor_c", r1(f(t_in)))
        .value("humidity_indoor", json!(b[28]))
        .value("pressure_hpa", r1(le16(b[30], b[29]) as f64 / 10.0));
        if t_out != 0x7FB {
            d = d
                .value("temperature_c", r1(f(t_out)))
                .value("humidity", json!(b[26]));
            d = wind(
                d,
                Some(w(0, b[3]) as f64 / 10.0),
                Some(w(1, b[4]) as f64 / 10.0),
                Some(w(2, b[5]) as f64),
            )
            .value("rain_mm", r1(le16(b[21], b[20]) as f64 / 10.0));
        }
        Some(d)
    })
}

/// Vauno EN8822C / ESUN T21 / Auriol AFT 77 A1: 42-bit PPM rows (2 / 4 ms) sent four times or more,
/// `II B?CC TTT HHHHHHHF FFFB XXXXXX`: temperature 12 bit signed in 0.1 °C, X = sum of the nine
/// nibbles before (6 bit).
fn vauno_en8822c(rows: &[Row]) -> Option<Decoded> {
    let r = repeated_prefix(rows, 4, 42, 1)?;
    let b = take(r, 0, 6);
    let s = nibble_sum(&b[..4]) + (b[4] >> 4) as u32;
    if s == 0 || s & 0x3F != ((b[4] & 0xF) << 2 | b[5] >> 6) as u32 {
        return None;
    }
    Some(
        out(
            "vauno_en8822c",
            format!("{:02X}", b[0]),
            Some(temp12(&b)),
            Some((b[3] >> 1) as i32),
            Some(b[4] & 0x10 != 0),
        )
        .channel((b[1] >> 4 & 3) + 1),
    )
}

/// WT450 / WT260H / WT405H (UPM/Esic, Emos, Mandolyn): differential Manchester at 1952 µs a bit,
/// 36 bits `C HHHH CC?B hhh hhhh TTTTTTTT tttt SS PP`: house code, humidity 7 bit, temperature
/// whole + 50 °C and sixteenths, two parity bits (all bytes xor-folded to 2 bits = 0).
fn wt450(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let mut r = r.clone();
        // A trailing low 0 merges into the closing gap.
        if r.len() == 35 {
            r.push(false);
        }
        let b = take(&r, 0, 5);
        let x = b.iter().fold(0, |a, &v| a ^ v);
        let x = x ^ x >> 4;
        let hum = (b[1] & 7) << 4 | b[2] >> 4;
        let t = ((b[2] & 0xF) << 4 | b[3] >> 4) as f64 - 50.0 + (b[3] & 0xF) as f64 / 16.0;
        if r.len() != 36
            || b[0] >> 4 != 0xC
            || (x ^ x >> 2) & 3 != 0
            || hum > 100
            || !(-35.0..=75.0).contains(&t)
        {
            return None;
        }
        Some(
            out(
                "upm_esic",
                format!("{:X}", b[0] & 0xF),
                Some(t),
                Some(hum as i32),
                Some(b[1] & 8 != 0),
            )
            .channel((b[1] >> 6) + 1),
        )
    })
}

/// ThermoPro TX-2C: Prologue-like 45-bit PPM rows (1958 / 3825 µs) sent four times or more, `[type 9
/// or 5] [id 8] [B b CC] [temp12] [humidity 8, 0x0A = none]` and 12 zero bits. No check.
fn thermopro_tx2c(rows: &[Row]) -> Option<Decoded> {
    let r = repeated(rows, 4, 36).filter(|r| r.len() <= 45)?;
    let b = take(r, 0, 6);
    let blank = b[..4].iter().all(|&x| x == 0) || b[..4].iter().all(|&x| x == 0xFF);
    if blank || ![5, 6, 9].contains(&(b[0] >> 4)) || b[4] & 0xF != 0 || b[5] != 0 {
        return None;
    }
    let hum = (b[3] & 0xF) << 4 | b[4] >> 4;
    let t = temp12(&[0, b[2] >> 4, b[2] << 4 | b[3] >> 4]);
    if hum > 100 && hum != 0x0A {
        return None;
    }
    let d = out(
        "thermopro_tx2c",
        format!("{:02X}", b[0] << 4 | b[1] >> 4),
        Some(t),
        (hum != 0x0A).then_some(hum as i32),
        Some(b[1] & 8 != 0),
    );
    Some(
        d.channel((b[1] & 3) + 1)
            .value("button", json!(b[1] & 4 != 0)),
    )
}

/// Baldr E0666TH: 64-bit PPM rows (1 / 2 ms) sent eight times, `II FT TT fH H0 00 0S JJ`: id I + J,
/// F = battery ok, 0, channel; temperature 12 bit signed in 0.1 °C; f = 0xF. No check: six repeats
/// (a burst holds at most seven) and the constant bits.
fn baldr_therm(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<Row> = rows.iter().filter(|r| r.len() <= 65).cloned().collect();
    let b = take(repeated(&ok, 6, 64)?, 0, 8);
    if b[1] & 0x40 != 0 || b[3] >> 4 != 0xF || b[4] & 0xF != 0 || b[5] != 0 || b[6] & 0xF7 != 0 {
        return None;
    }
    let hum = (b[3] << 4 | b[4] >> 4) as i32;
    (hum <= 100).then(|| {
        out(
            "baldr_therm",
            format!("{:02X}{:02X}", b[0], b[7]),
            Some(temp12(&b)),
            Some(hum),
            Some(b[1] & 0x80 == 0),
        )
        .channel((b[1] >> 4 & 3) + 1)
    })
}

/// Baldr / RainPoint rain gauge: 36-bit PPM rows (1 / 2 ms) sent 13 times, `III F RRRRR`: rain in
/// 0.001 inch. No check: three repeats, not all 0 or all 1, flags 0 or 8.
fn baldr_rain(rows: &[Row]) -> Option<Decoded> {
    let ok: Vec<Row> = rows.iter().filter(|r| r.len() <= 37).cloned().collect();
    let b = take(repeated(&ok, 3, 36)?, 0, 5);
    if (b[0] == 0 && b[2] == 0 && b[3] == 0) || (b[0] == 0xFF && b[2] == 0xFF && b[3] == 0xFF) {
        return None;
    }
    // Only flags 0 and 8 are known; this keeps other 36-bit frames out.
    if b[1] & 7 != 0 {
        return None;
    }
    let id = (b[0] as u16) << 4 | (b[1] >> 4) as u16;
    let rain = ((b[2] as u32) << 12 | (b[3] as u32) << 4 | (b[4] >> 4) as u32) as f64 * 0.0254;
    Some(Decoded::new("baldr_rain", format!("{id:03X}")).value("rain_mm", r1(rain)))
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

    /// PPM: a 500 µs mark then a gap of `zero` or `one` per bit; `sep` closes each row.
    fn ppm_train(rows: &[Row], zero: u32, one: u32, sep: u32) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            for &x in r {
                p.extend([500, if x { one } else { zero }]);
            }
            p.extend([500, sep]);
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

    /// Levels at `t` µs each as marks and gaps, from the first high level, then a 10 ms gap.
    fn levels(l: &[bool], t: u32) -> Vec<u32> {
        let from = l.iter().position(|&x| x).unwrap();
        let mut p: Vec<u32> = Vec::new();
        for (i, &x) in l[from..].iter().enumerate() {
            if i > 0 && x == l[from + i - 1] {
                *p.last_mut().unwrap() += t;
            } else {
                p.push(t);
            }
        }
        if p.len() % 2 == 1 {
            p.push(10_000);
        } else {
            *p.last_mut().unwrap() = 10_000;
        }
        p
    }

    /// Manchester halves: bit 1 = high then low (`one_first`) or the other way round.
    fn manchester(r: &[bool], one_first: bool) -> Row {
        r.iter()
            .flat_map(|&x| [x == one_first, x != one_first])
            .collect()
    }

    #[test]
    fn ambientweather_tx8300_frame() {
        // Built from the layout: 56 %, channel 1, id 0x2A, 23.4 °C.
        let mut b = vec![0x56, 0x12, 0xA2, 0x34];
        let x = nibble_sum(&b);
        let y: u32 = b
            .iter()
            .map(|&v| (v & 5) as u32 + (v >> 4 & 5) as u32)
            .sum();
        b.extend(b.clone().iter().map(|v| !v));
        b.push(((!x & 0xF) << 4 | (!y & 0xF)) as u8);
        let mut r = vec![false, true];
        r.extend(bits(&b));
        let mut p = ppm_train(&[r], 1936, 3888, 10_000);
        p.iter_mut().step_by(2).for_each(|m| *m = 1970);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("ambientweather_tx8300", "2A", Some("1"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(23.4), json!(56))
        );
        p[2 * 40 + 1] = if p[2 * 40 + 1] > 3000 { 1936 } else { 3888 };
        assert!(ambientweather_tx8300(&p).is_none());
    }

    #[test]
    fn emos_e6016_rain_example() {
        // The documented raw row: id 0x34, battery ok, rain count 0.
        let r = row("555a75cb13cfffffd60", 73);
        let p = pwm_train(&vec![r.clone(); 3], 300, 800, 1100, &[], 2000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "rain_mm")),
            ("emos_e6016_rain", "34", json!(0.0))
        );
        let mut bad = r;
        bad[70] = !bad[70];
        assert!(emos_e6016_rain(&vec![bad; 3]).is_none());
    }

    #[test]
    fn emos_e6016_example() {
        // The documented rows (repeat counter in the last byte): id 255, channel 1, 20.1 °C, 37 %, 225°.
        let rows: Vec<Row> = (0..4)
            .map(|i| {
                row(
                    &format!("555a7c006aa560e73f36daff5d38{:02x}", 0xFF - i),
                    120,
                )
            })
            .collect();
        let p = pwm_train(&rows, 280, 796, 1076, &[(1836, 800)], 1000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("emos_e6016", "FF", Some("1"))
        );
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "wind_dir_deg")
            ),
            (json!(20.1), json!(37), json!(225.0))
        );
        let mut bad = rows.clone();
        bad.iter_mut().for_each(|r| r[60] = !r[60]);
        assert!(emos_e6016(&bad).is_none());
    }

    #[test]
    fn emos_ttx201_example() {
        // The documented packet: id 194, channel 1, 26.4 °C.
        let r = row("0730800042053c", 54);
        let d = dec(&levels(&manchester(&r, true), 510)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c")
            ),
            ("emos_ttx201", "C2", Some("1"), json!(26.4))
        );
        let mut bad = r;
        bad[40] = !bad[40];
        assert!(emos_ttx201(&[bad]).is_none());
    }

    #[test]
    fn eurochron_efth800_example() {
        // A documented row: channel 6, id 0x4E0, 19.6 °C, 49 %.
        let r = row("ab1fb3b7b6be80", 49);
        let sync = [(750, 720); 4];
        let d = dec(&pwm_train(
            &[r.clone(), r.clone()],
            250,
            500,
            730,
            &sync,
            4900,
        ))
        .unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("eurochron_efth800", "4E0", Some("6"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(19.6), json!(49))
        );
        let mut bad = r;
        bad[20] = !bad[20];
        assert!(eurochron_efth800(&inv(vec![bad.clone(), bad])).is_none());
    }

    #[test]
    fn gt_wt_03_example() {
        // The documented row: channel 1, 26.1 °C, 48 %, button pressed.
        let r = row("17cfbefa6a80", 41);
        let p = pwm_train(&vec![r.clone(); 3], 256, 625, 880, &[(855, 600)], 1000);
        let d = dec(&p).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("gt_wt_03", Some("1"), json!(26.1), json!(48))
        );
        assert_eq!(val(&d, "button"), json!(true));
        let mut bad = r;
        bad[30] = !bad[30];
        assert!(gt_wt_03(&inv(vec![bad])).is_none());
    }

    #[test]
    fn inkbird_ith20r_frame() {
        // The documented field values with their CRC: id 0x21A2, 21.4 °C, probe 24.4 °C, 46.7 %, 88 %.
        let mut m = vec![
            0xD3, 0x91, 0x0F, 0x00, 0x02, 0x03, 0x01, 0x58, 0xA2, 0x21, 0xD6, 0x00, 0xF4, 0x00,
            0xD3, 0x01,
        ];
        m.extend(crc16_lsb(&m, 0xA001, 0x86F4).to_le_bytes());
        m.push(0);
        let mut b = vec![0xAA; 8];
        b.extend([0x2D, 0xD4]);
        b.extend(&m);
        let d = dec(&levels(&bits(&b), 100)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "temperature_ext_c")
            ),
            ("inkbird_ith20r", "21A2", json!(21.4), json!(24.4))
        );
        assert_eq!(
            (val(&d, "humidity"), val(&d, "battery_pct")),
            (json!(46.7), json!(88))
        );
        let n = b.len();
        b[n - 5] ^= 1;
        assert!(inkbird_ith20r(&nrz(&levels(&bits(&b), 100), 100.0)).is_none());
    }

    /// An OSv1 burst: 12 preamble pulses, the sync, then the 32 bits (bytes LSB first on air).
    fn osv1_train(n: [u8; 6]) -> Vec<u32> {
        let mut b: Vec<u8> = (0..3).map(|i| n[2 * i] | n[2 * i + 1] << 4).collect();
        let cs: u32 = b.iter().map(|&x| x as u32).sum();
        b.push(((cs & 0xFF) + (cs >> 8)) as u8);
        let r = bits(&b.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>());
        let mut p: Vec<u32> = [1465; 23].to_vec();
        p.extend([4200, 5780, if r[0] { 5200 } else { 5200 + 1465 }]);
        let h = manchester(&r, true);
        p.extend(levels(&h, 1465));
        p
    }

    #[test]
    fn oregon_v1_frame() {
        // Built from the layout: id 5, channel 2, -23.4 °C, battery ok.
        let d = dec(&osv1_train([5, 4, 4, 3, 2, 2])).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("oregon_v1", "5", Some("2"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "battery_low")),
            (json!(-23.4), json!(false))
        );
        // Starting with a 0 bit, which hides in the sync gap: id 6, 7.1 °C.
        let d = oregon_v1(&osv1_train([6, 0, 1, 7, 0, 0])).unwrap();
        assert_eq!((d.id.as_str(), val(&d, "temperature_c")), ("6", json!(7.1)));
        let mut p = osv1_train([5, 4, 4, 3, 2, 2]);
        let k = p.len() - 6;
        p[k] = if p[k] > 2000 { 1465 } else { 2930 };
        assert!(oregon_v1(&p).is_none());
    }

    #[test]
    fn rainpoint_hcs012arf_example() {
        // The documented packet (battery just inserted), sent twice.
        let b: [u8; 10] = [0xA5, 0x08, 0x54, 0x03, 0x04, 0x61, 0x03, 0x00, 0x00, 0xC7];
        let r = bits(&b.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>());
        let mut one = levels(&manchester(&r, true), 320);
        *one.last_mut().unwrap() = 900;
        let p = [one.clone(), one].concat();
        let d = dec(&p).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "rain_mm")),
            ("rainpoint_hcs012arf", "04035408", json!(0.0))
        );
        let mut bad = b;
        bad[7] = 1;
        let r = bits(&bad.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>());
        assert!(rainpoint_hcs012arf(&levels(&manchester(&r, true), 320)).is_none());
    }

    fn sa8_train(b: &[u8]) -> Vec<u32> {
        let mut l = bits(&[0xFC, 0x95]);
        for &x in b {
            l.push(false);
            l.extend((0..8).map(|i| x >> i & 1 == 1));
            l.push(true);
        }
        l.push(false);
        levels(&l, 200)
    }

    #[test]
    fn sainlogic_sa8_example() {
        // The documented message: 11.1 °C, 61 %, gust 1.8 m/s, average 1.26 m/s, 65°.
        let mut b = vec![
            0x46, 0x54, 0x24, 0xcd, 0xab, 0x26, 0x0c, 0xd0, 0xbd, 0xc3, 0x75, 0x39, 0xe3, 0x39,
            0xe3, 0xe8, 0x44, 0xf3, 0x00, 0x6f, 0x00, 0x3d, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb4,
            0x00, 0x7e, 0x00, 0x41, 0x00, 0x53, 0x00, 0x00, 0x00, 0xf1, 0x10, 0x17, 0x1d,
        ];
        let d = dec(&sa8_train(&b)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str()),
            ("sainlogic_sa8", "ABCD0C26BDD0")
        );
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            (json!(11.1), json!(61), json!(false))
        );
        assert_eq!(
            (
                val(&d, "wind_max_m_s"),
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_dir_deg")
            ),
            (json!(1.8), json!(1.3), json!(65.0))
        );
        assert_eq!(val(&d, "rain_mm"), json!(35.6));
        b[19] = 0x70;
        assert!(sainlogic_sa8(&sa8_train(&b)).is_none());
    }

    fn wale_row(d: [u8; 7], white: u8) -> Row {
        let x = d.iter().fold(0, |a, &v| a ^ v);
        let s: u16 = d.iter().map(|&v| v as u16).sum();
        let mut b: Vec<u8> = d.iter().map(|v| v ^ white).collect();
        b.extend([white, 0xA5 ^ x ^ s as u8 ^ (s >> 8) as u8]);
        bits(&b.iter().map(|v| !v).collect::<Vec<_>>())
    }

    #[test]
    fn wale_wl_th6r_frame() {
        // Built from the layout: id 0x12AB34, 21.5 °C, 47 %, battery 85 %.
        let r = wale_row([0x12, 0xAB, 0x34, 0x00, 215, 47, 85], 0x5C);
        let mut p = Vec::new();
        for _ in 0..2 {
            for &x in &r {
                p.extend(if x { [365, 605] } else { [605, 365] });
            }
            p.extend([275, 3200]);
        }
        let d = dec(&p).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("wale_wl_th6r", "12AB34", json!(21.5), json!(47))
        );
        assert_eq!(
            (val(&d, "battery_pct"), val(&d, "battery_low")),
            (json!(85), json!(false))
        );
        let mut bad = r;
        bad[70] = !bad[70];
        assert!(wale_wl_th6r(&inv(vec![bad.clone(), bad])).is_none());
    }

    #[test]
    fn telldus_ft0385r_example() {
        // The documented message: wind 1.2 / 2.3 m/s from 43°, 463.5 mm, 47.8 °F 76 % outside,
        // 77.0 °F 35 % inside, 1005.7 hPa.
        let msg = row(
            "e123000c172b0b5a0934000000000003001b0390121b121b436e4c9223274928c8fffafa4b",
            296,
        );
        let r = [
            vec![false, false, false, true, false, true, false, false],
            msg.clone(),
        ]
        .concat();
        let d = dec(&levels(&manchester(&r, true), 500)).unwrap();
        assert_eq!(d.protocol, "telldus_ft0385r");
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "temperature_indoor_c")
            ),
            (json!(8.8), json!(76), json!(25.0))
        );
        assert_eq!(
            (
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_max_m_s"),
                val(&d, "wind_dir_deg")
            ),
            (json!(1.2), json!(2.3), json!(43.0))
        );
        assert_eq!(
            (val(&d, "rain_mm"), val(&d, "pressure_hpa")),
            (json!(463.5), json!(1005.7))
        );
        // Outdoor unit lost: indoor readings only.
        let lost = row(
            "e0737ffbfbfbfbfbfbfbfffbfffb3ffbfffbfffbfffbfffb47fb7b6c26270a2793fffbfb97",
            296,
        );
        let d = telldus_ft0385r(&[[r[..8].to_vec(), lost].concat()]).unwrap();
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity_indoor")),
            (Value::Null, json!(38))
        );
        let mut bad = r;
        bad[100] = !bad[100];
        assert!(telldus_ft0385r(&[bad]).is_none());
    }

    #[test]
    fn vauno_en8822c_example() {
        // The documented row: id 175, channel 1, 62 %, raw temperature 0xFA2 = -9.4 °C.
        let r = row("af0fa27c01c0", 42);
        let d = dec(&ppm_train(&vec![r.clone(); 4], 2000, 4000, 9000)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("vauno_en8822c", "AF", Some("1"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(-9.4), json!(62))
        );
        let mut bad = r;
        bad[41] = !bad[41];
        assert!(vauno_en8822c(&vec![bad; 4]).is_none());
    }

    #[test]
    fn wt450_example() {
        // The documented row: house 1, channel 1, 56 %, 9.1875 °C.
        let r = row("c13383b310", 36);
        let mut l = Vec::new();
        let mut level = false;
        for &x in &r {
            level = !level;
            l.push(level);
            if x {
                level = !level;
            }
            l.push(level);
        }
        let d = dec(&levels(&l, 976)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("upm_esic", "1", Some("1"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(9.2), json!(56))
        );
        let mut bad = r;
        bad[20] = !bad[20];
        assert!(wt450(&[bad]).is_none());
    }

    #[test]
    fn thermopro_tx2c_example() {
        // The documented rows: id 0x50, channel 1, -0.2 °C, no humidity sensor.
        let r = row("9500ffe0a000", 45);
        let d = dec(&ppm_train(&vec![r.clone(); 7], 1958, 3825, 8000)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("thermopro_tx2c", "50", Some("1"))
        );
        assert_eq!(
            (val(&d, "temperature_c"), val(&d, "humidity")),
            (json!(-0.2), Value::Null)
        );
        assert!(
            thermopro_tx2c(&vec![r.clone(); 3]).is_none(),
            "needs four repeats"
        );
        let mut bad = r;
        bad[44] = true;
        assert!(thermopro_tx2c(&vec![bad; 7]).is_none());
    }

    #[test]
    fn baldr_therm_example() {
        // A documented row: channel 1, 28.3 °C, 44 %.
        let r = row("60811bf2c0000800", 64);
        let d = dec(&ppm_train(&vec![r.clone(); 7], 1000, 2000, 4000)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("baldr_therm", "6000", Some("1"))
        );
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            (json!(28.3), json!(44), json!(false))
        );
        assert!(
            baldr_therm(&vec![r.clone(); 5]).is_none(),
            "needs six repeats"
        );
        let mut bad = r;
        bad[40] = true;
        assert!(baldr_therm(&vec![bad; 7]).is_none());
    }

    #[test]
    fn baldr_rain_example() {
        // Documented rows: 0.039 and 0.207 inch.
        for (hex, mm) in [("75b000027", 1.0), ("75b8000cf", 5.3)] {
            let r = row(&format!("{hex}0"), 36);
            let d = dec(&ppm_train(&vec![r.clone(); 3], 1000, 2000, 4000)).unwrap();
            assert_eq!(
                (d.protocol, d.id.as_str(), val(&d, "rain_mm")),
                ("baldr_rain", "75B", json!(mm))
            );
            assert!(baldr_rain(&vec![r; 2]).is_none(), "needs three repeats");
        }
        assert!(baldr_rain(&vec![row("ff0ffffff0", 36); 3]).is_none());
    }

    #[test]
    fn same_frame_families_decode_as_their_twins() {
        // Esperanza EWS-103 (documented rows): the Conrad S3318P frame, 74 %,
        // raw temperature 0x59F = 53.9 °F.
        let r = row("0053e5690200", 42);
        let d = dec(&ppm_train(&vec![r; 6], 2000, 4000, 9000)).unwrap();
        assert_eq!(
            (d.protocol, val(&d, "temperature_c"), val(&d, "humidity")),
            ("conrad_s3318p", json!(12.2), json!(74))
        );
        // WEC-2103 (documented row): the inFactory frame, 81.7 °F, 96 %, channel 1.
        let r = row("f2906b596180", 42);
        let d = dec(&ppm_train(&vec![r; 6], 1900, 3800, 9000)).unwrap();
        assert_eq!(
            (
                d.protocol,
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("infactory", Some("1"), json!(27.6), json!(96))
        );
    }
}
