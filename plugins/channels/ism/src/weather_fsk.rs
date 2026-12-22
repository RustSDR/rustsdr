//! More weather, lightning and air-quality sensors, mostly 868 MHz FSK: Bresser lightning, the
//! Emax W6 family (Altronics, Optex, Infactory, Newentor, Otio, Orium, Protmex, Jula Marquant,
//! TechniSat iMeteo X6, Auriol HG11911, LaCrosse WS6262), Vevor 7-in-1, Netatmo outdoor and wind,
//! TFA 30.3196, TFA KlimaLogg Pro, TFA WeatherHub wind (30.3307), TFA ID+ (30.390x), AOK / Holman
//! WS5029 / Renkforce AOK-5056, ELV WS 2000 (OOK), Fine Offset / Ecowitt WH43, WH45, WH46, WS80,
//! WS85, WS90, WH0290/WH41, WH25/WH32, WH57 and WN34/WN38, LaCrosse TX34-IT, LaCrosse View
//! (LTV-R1/R3/W1, TFA 30.3802), LaCrosse WS6868 sensors and ThermoPro TX-7B.
//!
//! Each decoder slices the burst at its bit rate (FSK PCM through [`nrz`]), finds its sync word
//! and checks the frame's CRC, digest or sum before it accepts. TFA 30.3196 frames carry no check,
//! so that decoder needs the same frame twice in one burst.
//!
//! shortcut: the LaCrosse TX231RW wind/rain fields and the other TFA WeatherHub sensor types are
//! not known, so those frames show only their ID, channel and battery (or nothing); add them when
//! their layout is known.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use crate::weather::{ANY, Row, lfsr8_reflect, lfsr16, nrz, out, pwm, r1, sum, take, wind};
use serde_json::json;

/// Tried after all the other protocols.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "bresser_lightning",
        ANY,
        None,
        Any,
        Some(|p| bresser_lightning(&nrz(p, 124.0))),
    ),
    // Before Emax: same sync, but only Vevor frames start AA 00.
    p(
        "vevor_7in1",
        ANY,
        None,
        Any,
        Some(|p| vevor_7in1(&nrz(p, 87.0))),
    ),
    p("emax_w6", ANY, None, Any, Some(|p| emax_w6(&nrz(p, 90.0)))),
    p("netatmo", ANY, None, Any, Some(|p| netatmo(&nrz(p, 10.0)))),
    p("tfa_30_3196", ANY, None, Any, Some(tfa_30_3196)),
    p("tfa_klimalogg", ANY, None, Any, Some(tfa_klimalogg)),
    p("tfa_30_3307", ANY, None, Any, Some(tfa_30_3307)),
    p(
        "tfa_id_plus",
        ANY,
        None,
        Any,
        Some(|p| tfa_id_plus(&nrz(p, 61.0))),
    ),
    p(
        "aok_ws5029",
        ANY,
        None,
        Any,
        Some(|p| aok_ws5029(&nrz(p, 100.0))),
    ),
    p(
        "elv_ws2000",
        ANY,
        None,
        Pwm(366, 854),
        Some(|p| elv_ws2000(&pwm(p, 366, 854, 0, 1500))),
    ),
    p(
        "fineoffset_wh43",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh43(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_wh45",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh45(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_wh46",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh46(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_ws80",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_ws80(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_ws85",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_ws85(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_ws90",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_ws90(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_wh0290",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh0290(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_wh25",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh25(&nrz(p, 58.0))),
    ),
    p(
        "fineoffset_wh57",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wh57(&nrz(p, 56.0))),
    ),
    p(
        "fineoffset_wn34",
        ANY,
        None,
        Any,
        Some(|p| fineoffset_wn34(&nrz(p, 58.0))),
    ),
    p(
        "lacrosse_tx34",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_tx34(&nrz(p, 58.0))),
    ),
    p(
        "lacrosse_view",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_view(&nrz(p, 104.0))),
    ),
    p(
        "lacrosse_ws6868",
        ANY,
        None,
        Any,
        Some(|p| lacrosse_ws6868(&nrz(p, 58.0))),
    ),
    p(
        "thermopro_tx7b",
        ANY,
        None,
        Any,
        Some(|p| thermopro_tx7b(&nrz(p, 108.0))),
    ),
];

// ---------------------------------------------------------------------------------------------
// Helpers

/// Bit positions just after each match of the first `bits` bits of `pat`.
fn syncs<'a>(r: &'a [bool], pat: &[u8], bits: usize) -> impl Iterator<Item = usize> + 'a {
    let want: Row = (0..bits)
        .map(|i| pat[i / 8] >> (7 - i % 8) & 1 == 1)
        .collect();
    r.windows(bits)
        .enumerate()
        .filter(move |(_, w)| *w == want.as_slice())
        .map(move |(i, _)| i + bits)
}

/// Every sync match in every row, as (row, bit after the sync).
fn hits<'a>(
    rows: &'a [Row],
    pat: &'a [u8],
    bits: usize,
) -> impl Iterator<Item = (&'a Row, usize)> + 'a {
    rows.iter()
        .flat_map(move |r| syncs(r, pat, bits).map(move |at| (r, at)))
}

/// `n` bytes after every sync match that the row holds (up to its last byte, which may end in the
/// closing gap).
fn frames<'a>(
    rows: &'a [Row],
    pat: &'a [u8],
    bits: usize,
    n: usize,
) -> impl Iterator<Item = Vec<u8>> + 'a {
    hits(rows, pat, bits)
        .filter(move |(r, at)| at + 8 * n <= r.len() + 8)
        .map(move |(r, at)| take(r, at, n))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

pub(crate) fn crc16(data: &[u8], poly: u16, init: u16) -> u16 {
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

/// CRC-32 (0x04C11DB7), MSB first, no final xor.
fn crc32(data: &[u8], init: u32) -> u32 {
    data.iter().fold(init, |mut c, &b| {
        c ^= (b as u32) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 {
                c << 1 ^ 0x04C1_1DB7
            } else {
                c << 1
            };
        }
        c
    })
}

/// The common reflected CRC-32 (init and final xor all ones).
fn crc32_reflected(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                c >> 1 ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
        c
    })
}

/// LFSR digest over the bytes last to first, bits MSB first; the key shifts right (xor `gen_` when
/// a 1 drops out).
fn lfsr8_rev(data: &[u8], gen_: u8, mut key: u8) -> u8 {
    let mut s = 0;
    for &d in data.iter().rev() {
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

/// Manchester pairs: an unequal pair gives its bit `k` (0 = first half), an equal pair ends the row.
fn manchester(l: &[bool], k: usize) -> Vec<Row> {
    let mut rows = vec![Row::new()];
    for c in l.as_chunks::<2>().0 {
        if c[0] != c[1] {
            rows.last_mut().unwrap().push(c[k]);
        } else if !rows.last().unwrap().is_empty() {
            rows.push(Row::new());
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

fn f_to_c(f: f64) -> f64 {
    (f - 32.0) / 1.8
}

// ---------------------------------------------------------------------------------------------
// Bresser, Emax, Vevor, Netatmo

/// Bresser lightning sensor 7009976: after AAAA 2DD4, 10 bytes whitened with 0xAA (type, startup
/// and channel in byte 6 and the battery bit are sent plain). LFSR-16 digest (0x8810, key 0xABF9)
/// of bytes 2–9, xor 0x899E, in bytes 0–1. Strike count in 3 BCD-like digits, storm distance km.
fn bresser_lightning(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0xAA, 0x2D, 0xD4], 32, 10).find_map(|raw| {
        if raw[6] >> 4 != 9 || raw[6] & 7 != 0 {
            return None;
        }
        let b: Vec<u8> = raw.iter().map(|x| x ^ 0xAA).collect();
        if ((b[0] as u16) << 8 | b[1] as u16) ^ lfsr16(&b[2..10], 0x8810, 0xABF9) != 0x899E {
            return None;
        }
        let count = (b[4] >> 4) as u32 * 100 + (b[4] & 0xF) as u32 * 10 + (b[5] >> 4) as u32;
        Some(
            Decoded::new("bresser_lightning", hex(&b[2..4]))
                .value("battery_low", json!(raw[5] & 8 != 0))
                .value("startup", json!(raw[6] & 8 == 0))
                .value("strike_count", json!(count))
                .value("storm_dist_km", json!(b[7])),
        )
    })
}

/// Vevor 7-in-1 (Fujian Youtong YT60231/YT60234): after AAAA CACA54, `AA 00 II II BF TT TT HH WW WW
/// GG 0D DD RR RR UU LL LL xx SS`, byte sum of 0–18 in 19. Most readings carry an offset of 0x101.
fn vevor_7in1(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0xAA, 0xCA, 0xCA, 0x54], 40, 20).find_map(|b| {
        if b[0] != 0xAA || b[1] != 0 || sum(&b[..19]) != b[19] {
            return None;
        }
        let w = |i: usize| ((b[i] as i32) << 8 | b[i + 1] as i32) - 257;
        let lux = w(16);
        let lux = if lux & 0x8000 != 0 {
            (lux & 0x7FFF) * 10
        } else {
            lux
        };
        let temp = (((b[5] as i32) << 8 | b[6] as i32) - 500) as f64 / 10.0;
        let dir = (((b[11] & 0xF) as i32) << 8 | b[12] as i32) - 257;
        let d = out(
            "vevor_7in1",
            hex(&b[2..4]),
            Some(temp),
            Some(b[7] as i32),
            Some(b[4] & 0x80 != 0),
        );
        // Wind in km/h: average raw / 8.333, gust raw / 1.25.
        Some(
            wind(
                d,
                Some(w(8) as f64 / 8.333 / 3.6),
                Some(b[10] as f64 / 1.25 / 3.6),
                Some(dir as f64),
            )
            .value("rain_mm", r1(w(13) as f64 * 0.233))
            .value("uvi", json!((b[15] & 0x1F) as i32 - 1))
            .value("light_lux", json!(lux)),
        )
    })
}

/// Emax W6 family: after AAAA CACA54, 32 bytes `AA KC II IF …`, byte sum of 0–30 in 31 (less 0x9A
/// for subtype 3 sensors). K = 0xA: thermo-hygro sensor, temperature in °F (subtype 1) or °C
/// (subtype 3); K = 0: station, every byte sent + 1, layout told by byte 29 and bytes 14–15.
fn emax_w6(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0xAA, 0xCA, 0xCA, 0x54], 40, 32).find_map(|b| {
        let (kind, sub) = (b[1] >> 4, b[3] & 3);
        let s = sum(&b[..31]);
        if b[31]
            != if kind != 0 && sub == 3 {
                s.wrapping_sub(0x9A)
            } else {
                s
            }
        {
            return None;
        }
        let id = format!("{:03X}", (b[2] as u16) << 4 | (b[3] >> 4) as u16);
        let low = Some(b[3] & 8 != 0);
        let d = if kind != 0 {
            let raw = ((b[4] & 0xF) as i32) << 8 | (b[5] & 0xF0) as i32 | (b[6] & 0xF) as i32;
            let t = match sub {
                1 => f_to_c((raw - 900) as f64 / 10.0),
                3 => (raw - 500) as f64 / 10.0,
                _ => return None,
            };
            out("emax_w6", id, Some(t), Some(b[7] as i32), low)
        } else {
            let v = |i: usize| b[i].wrapping_sub(1);
            let v16 = |i: usize| (v(i) as i32) << 8 | v(i + 1) as i32;
            let raw = ((b[4] & 0xF) as i32) << 8 | b[5] as i32;
            // (LaCrosse WS6262 = Celsius, gust; with UV and light)
            let (celsius, gust, uv) = match b[29] {
                0x17 => (false, false, v(13) >> 6 != 3), // tag 3: TechniSat iMeteo X6, no UV or light
                0x16 if b[14] == 1 && b[15] == 1 => (false, true, false), // EM3551H
                0x16 => (true, true, true),
                _ => return None,
            };
            let t = if celsius {
                (raw - 500) as f64 / 10.0
            } else {
                f_to_c((raw - 900) as f64 / 10.0)
            };
            let dir = ((v(9) & 0xF) as i32) << 8 | v(10) as i32;
            let mut d = wind(
                out("emax_w6", id, Some(t), Some(b[6] as i32), low),
                Some(v16(7) as f64 * 0.2 / 3.6),
                gust.then(|| b[16] as f64 / 1.5 / 3.6),
                Some(dir as f64),
            )
            .value("rain_mm", r1(v16(11) as f64 * 0.2));
            if uv {
                let l = ((v(14) & 0x7F) as u32) << 8 | v(15) as u32;
                d = d.value("uvi", json!(v(13) & 0x1F)).value(
                    "light_lux",
                    json!(if v(14) & 0x80 != 0 { l * 10 } else { l }),
                );
            }
            d
        };
        Some(d.channel(b[1] & 0xF))
    })
}

/// Netatmo outdoor module and anemometer (868.95 MHz, ~97.6 kbit/s): after AAAA E712, `LL` + `LL`
/// bytes + CRC-16 (0x8005, init 0xFFFF). ID bytes 1–4, base station signal byte 6 (dB). LL 0x19:
/// thermo-hygro, LL 0x31: wind from two pairs of ultrasonic components at 315° and 45°.
fn netatmo(rows: &[Row]) -> Option<Decoded> {
    hits(rows, &[0xAA, 0xAA, 0xE7, 0x12], 32).find_map(|(r, at)| {
        let n = take(r, at, 1)[0] as usize;
        let b = take(r, at, n + 3);
        if n < 6
            || at + 8 * (n + 3) > r.len() + 8
            || crc16(&b[..=n], 0x8005, 0xFFFF) != (b[n + 1] as u16) << 8 | b[n + 2] as u16
        {
            return None;
        }
        let le = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as f64;
        let d = Decoded::new("netatmo", hex(&b[1..5])).value("signal_db", json!(b[6] as i8));
        Some(match n {
            0x19 => out(
                "netatmo",
                hex(&b[1..5]),
                Some(le(22) / 10.0),
                Some(b[25] as i32),
                None,
            )
            .value("signal_db", json!(b[6] as i8))
            .value(
                "battery_mv",
                json!(u16::from_le_bytes([b[7], b[8]]) as u32 * 2),
            )
            .value("model", json!("TH")),
            0x31 => {
                let (w315, w45) = (le(25) + le(27), le(29) + le(31));
                let dir = (w45.atan2(w315).to_degrees() + 315.0) as i32 % 360;
                wind(
                    d,
                    Some(w45.hypot(w315) * 0.05 / 3.6),
                    None,
                    Some(dir as f64),
                )
                .value("battery_mv", json!(u16::from_le_bytes([b[7], b[8]])))
                .value("model", json!("wind"))
            }
            8 => d.value("model", json!("base")),
            _ => d.value("model", json!("status")),
        })
    })
}

// ---------------------------------------------------------------------------------------------
// TFA

/// TFA 30.3196 (868.33 MHz): Manchester twice over at 245 µs half-bits, 4 copies a burst. After
/// the second layer, preamble 0xFFF then `A8 ?C TT BH DD DD`: channel, temperature 0.1 °C + 40,
/// battery, humidity; the last word is a device digest, not a check, so a frame must come twice.
fn tfa_30_3196(p: &[u32]) -> Option<Decoded> {
    let mut seen = Vec::new();
    for inv in [false, true] {
        let Some(l) = crate::tpms::line(p, 245.0, inv) else {
            break;
        };
        for off in 0..2 {
            for r in manchester(&l[off..], 0) {
                for at in syncs(&r, &[0x55, 0x56], 16) {
                    // The 16-bit match holds 12 preamble bits and the first 4 data bits.
                    let Some(m) = r.get(at - 4..at + 92) else {
                        continue;
                    };
                    if let [d] = manchester(m, 1).as_slice()
                        && d.len() == 48
                    {
                        seen.push(take(d, 0, 6));
                    }
                }
            }
        }
    }
    let b = seen
        .iter()
        .find(|b| b[0] == 0xA8 && seen.iter().filter(|x| x == b).count() >= 2)?;
    let t = ((b[1] & 0xF) as i32) << 8 | b[2] as i32;
    let hum = (b[3] & 0x7F) as i32;
    if t > 1000 || hum > 100 {
        return None;
    }
    let id = lfsr16(&b[..4], 0x8810, 0x22D0) ^ ((b[4] as u16) << 8 | b[5] as u16);
    Some(
        out(
            "tfa_30_3196",
            format!("{id:04X}"),
            Some((t - 400) as f64 / 10.0),
            Some(hum),
            Some(b[3] & 0x80 != 0),
        )
        .channel((b[1] >> 4) + 1),
    )
}

/// TFA KlimaLogg Pro 30.3180.IT / 30.3181.IT: ~38.4 kbit/s, every byte sent LSB first. After sync
/// 2DD4, `II II sT TT HH BB SS 56 CC`, CRC-8 (0x31) over all nine = 0; BCD temperature 0.1 °C + 40.
/// The line coding is tried as NRZ and as NRZ-S, either polarity; the CRC picks.
fn tfa_klimalogg(p: &[u32]) -> Option<Decoded> {
    let l = crate::tpms::line(p, 26.0, false)?;
    let s: Row = l.windows(2).map(|w| w[0] == w[1]).collect();
    [l, s]
        .into_iter()
        .flat_map(|r| [r.iter().map(|x| !x).collect(), r])
        .find_map(|r: Row| {
            syncs(&r, &[0xB4, 0x2B], 16).find_map(|at| {
                let b: Vec<u8> = take(&r, at, 9).iter().map(|x| x.reverse_bits()).collect();
                if b[7] != 0x56 || crc8(&b, 0x31) != 0 {
                    return None;
                }
                let t =
                    (b[2] & 0xF) as i32 * 100 + (b[3] >> 4) as i32 * 10 + (b[3] & 0xF) as i32 - 400;
                let h = b[4] & 0x7F;
                let id = ((b[0] & 0x7F) as u16) << 8 | b[1] as u16;
                // 0x6A: no humidity sensor (30.3181) or saturated.
                Some(out(
                    "tfa_klimalogg",
                    format!("{id:04X}"),
                    Some(t as f64 / 10.0),
                    (h != 0x6A).then_some(h as i32),
                    Some(b[5] & 0x80 != 0),
                ))
            })
        })
}

/// TFA 30.3307.02 WeatherHub wind sensor: the carrier stays on with ~30 µs dips; each dip is a 0
/// and the high time around it a run of 1s at 167 µs a bit. The bits are G3RUH-scrambled
/// (x^17 + x^12); after sync 4B2DD42B (bytes LSB first): `LL`, type 0x0B + 5 ID bytes, 3-byte
/// sequence, six 4-byte readings (latest first), CRC-32 (init 0xE7720AE4) of bytes 0 to LL − 5 in
/// bytes LL − 4 to LL − 1. Reading: direction nibble × 22.5°, speed and gust 9 bits in 0.1 m/s.
fn tfa_30_3307(p: &[u32]) -> Option<Decoded> {
    // Whether the dip's own slot counts in the high run's length is not stated; the CRC picks.
    [false, true].into_iter().find_map(|with_dip| {
        let mut raw = Row::new();
        for c in p.as_chunks::<2>().0 {
            let dip = c[1] <= 100;
            let ones = if with_dip && dip {
                (((c[0] + c[1]) as f64 / 167.0).round() as usize).saturating_sub(1)
            } else {
                (c[0] as f64 / 167.0).round() as usize
            };
            raw.extend(std::iter::repeat_n(true, ones.min(64)));
            if !dip {
                break;
            }
            raw.push(false);
        }
        let d: Row = (0..raw.len())
            .map(|i| raw[i] ^ (i >= 12 && raw[i - 12]) ^ (i >= 17 && raw[i - 17]))
            .collect();
        syncs(&d, &[0xD2, 0xB4, 0x2B, 0xD4], 32).find_map(|at| {
            let f: Vec<u8> = take(&d, at, 44).iter().map(|x| x.reverse_bits()).collect();
            let n = f[0] as usize;
            if !(18..=44).contains(&n)
                || f[1] != 0x0B
                || crc32(&f[..n - 4], 0xE772_0AE4)
                    != u32::from_be_bytes(f[n - 4..n].try_into().ok()?)
            {
                return None;
            }
            let v = u32::from_be_bytes(f[10..14].try_into().ok()?);
            let nine = |lo: u32, hi: u32| ((v >> lo & 0xFF) + 256 * (v >> hi & 1)) as f64 / 10.0;
            Some(wind(
                Decoded::new("tfa_30_3307", hex(&f[1..7])),
                Some(nine(16, 25)),
                Some(nine(8, 24)),
                Some((v >> 28) as f64 * 22.5),
            ))
        })
    })
}

/// TFA ID+ 30.3901/3902/3905/3906/3908 (868.025 MHz): after sync 4B2DD42B, `LL` (24, 30 or 36,
/// through the CRC), 4-byte ID (first = model A5/A3/A4/A6/A0), status (bit 3 battery low),
/// 16-bit counter, the current and two older readings (16-bit LE, 0.1 °C / 0.1 %), CRC-32 LE.
fn tfa_id_plus(rows: &[Row]) -> Option<Decoded> {
    hits(rows, &[0x4B, 0x2D, 0xD4, 0x2B], 32).find_map(|(r, at)| {
        let n = take(r, at, 1)[0] as usize;
        if ![24, 30, 36].contains(&n) || at + 8 * n > r.len() + 8 {
            return None;
        }
        let f = take(r, at, n);
        if crc32_reflected(&f[..n - 4]) != u32::from_le_bytes(f[n - 4..].try_into().ok()?)
            || f[1..5] == [0; 4]
        {
            return None;
        }
        let le = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]);
        // Temperatures are 11-bit signed (12-bit on the 30.3905).
        let s = |i: usize, bits: u32| ((le(i) << (16 - bits)) as i16 >> (16 - bits)) as f64 / 10.0;
        let (model, temp, hum, ext) = match (f[1], n) {
            (0xA0, 30) => ("30.3908", s(8, 11), Some(le(10)), None),
            (0xA6, 30) => ("30.3906", s(8, 11), Some(le(10)), None),
            (0xA3, 30) => ("30.3902", s(8, 11), None, Some(s(10, 11))),
            (0xA4, 36) => ("30.3905", s(8, 12), Some(le(10)), Some(s(12, 12))),
            (0xA5, 24) => ("30.3901", s(8, 11), None, None),
            _ => return None,
        };
        let mut d = Decoded::new("tfa_id_plus", hex(&f[1..5]))
            .value("model", json!(model))
            .value("temperature_c", r1(temp))
            .value("battery_low", json!(f[5] & 8 != 0));
        if let Some(h) = hum {
            d = d.value("humidity", r1(h as f64 / 10.0));
        }
        if let Some(e) = ext {
            d = d.value("temperature_ext_c", r1(e));
        }
        Some(d)
    })
}

// ---------------------------------------------------------------------------------------------
// AOK, ELV

/// AOK weather stations (Holman iWeather WS5029, Renkforce AOK-5056, Optex SM-018): 100 µs bits;
/// after AAAAAA 98F3A5, `II II TT TH HR RR WW D…` and a check byte 12: the xor of bytes 0–11 through
/// a reflected LFSR digest (gen 0, key 0x31). Models with UV and light count rain in 1 mm, the
/// others in 0.79 mm; told apart by the UV, light and counter fields being all zero.
fn aok_ws5029(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0xAA, 0xAA, 0x98, 0xF3, 0xA5], 48, 13).find_map(|b| {
        if lfsr8_reflect(&[b[..12].iter().fold(0, |a, &x| a ^ x)], 0, 0x31) != b[12] {
            return None;
        }
        let t = (((b[2] as u16) << 8 | (b[3] & 0xF0) as u16) as i16 >> 4) as f64 / 10.0;
        let hum = ((b[3] & 0xF) << 4 | b[4] >> 4) as i32;
        let rain = (((b[4] & 0xF) as u16) << 8 | b[5] as u16) as f64;
        let lux = ((b[8] & 0x7F) as u32) << 10 | (b[9] as u32) << 2 | (b[10] >> 6) as u32;
        let uv = (b[7] & 7) << 1 | b[8] >> 7;
        let plain = lux == 0 && uv == 0 && b[10] & 0xF == 0 && b[11] == 0;
        let d = out(
            "aok_ws5029",
            hex(&b[..2]),
            Some(t),
            Some(hum),
            (!plain).then_some(b[10] & 0x30 != 0),
        );
        let d = wind(
            d,
            Some(b[6] as f64 / 3.6),
            None,
            Some((b[7] >> 4) as f64 * 22.5),
        );
        Some(if plain {
            d.value("model", json!("WS5029"))
                .value("rain_mm", r1(rain * 0.79))
        } else {
            d.value("model", json!("AOK-5056"))
                .value("rain_mm", r1(rain))
                .value("uvi", json!(uv))
                .value("light_lux", json!(lux))
        })
    })
}

/// ELV WS 2000 sensors (OOK PWM, 1220 µs bits, a short mark = 1): at least 6 zeros and a 1, then
/// nibbles LSB first, each followed by a 1: type, `[5, 8, 5, 8, 12, 9, 8, 14][type]` nibbles up to
/// and including a check nibble that makes the xor of all 0, then a sum nibble (all + 5). BCD
/// readings; values shown for thermo-hygro (1), thermo-hygro-baro (4) and KS200/KS300 (7).
fn elv_ws2000(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let start = (6..r.len()).find(|&i| r[i] && r[i - 6..i].iter().all(|&x| !x))? + 1;
        let nib = |k: usize, stop: bool| {
            let s = r.get(start + 5 * k..start + 5 * k + 4 + stop as usize)?;
            (!stop || s[4]).then(|| (0..4).fold(0u8, |a, i| a | (s[i] as u8) << i))
        };
        let ty = nib(0, true)?;
        let len = *[5, 8, 5, 8, 12, 9, 8, 14].get(ty as usize)?;
        let d: Vec<u8> = (0..=len).map(|k| nib(k, true)).collect::<Option<_>>()?;
        let total: u32 = d.iter().map(|&x| x as u32).sum();
        if d.iter().fold(0, |a, x| a ^ x) != 0 || nib(len + 1, false)? as u32 != (total + 5) & 0xF {
            return None;
        }
        let n = |i: usize| d[i] as f64;
        let temp = if d[1] & 8 != 0 { -1.0 } else { 1.0 } * (n(4) * 10.0 + n(3) + n(2) / 10.0);
        let x = Decoded::new("elv_ws2000", (d[1] & 7).to_string()).value("sensor_type", json!(ty));
        Some(match ty {
            1 | 4 => {
                let x = x
                    .value("temperature_c", r1(temp))
                    .value("humidity", r1(n(7) * 10.0 + n(6) + n(5) / 10.0));
                if ty == 4 {
                    x.value(
                        "pressure_hpa",
                        json!(200 + d[10] as u32 * 100 + d[9] as u32 * 10 + d[8] as u32),
                    )
                } else {
                    x
                }
            }
            7 => {
                let rain =
                    ((d[12] as u32) << 8 | (d[11] as u32) << 4 | d[10] as u32) as f64 * 0.295;
                wind(
                    x.value("temperature_c", r1(temp))
                        .value("humidity", json!(d[6] * 10 + d[5])),
                    Some((n(9) * 10.0 + n(8) + n(7) / 10.0) / 3.6),
                    None,
                    None,
                )
                .value("rain_mm", r1(rain))
                .value("raining", json!(d[1] & 2 != 0))
            }
            _ => x,
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Fine Offset / Ecowitt (58 µs FSK, sync AA 2DD4, CRC-8 0x31 and a byte sum)

/// The frame after AA 2DD4 whose first byte is in `types`, with the CRC-8 (0x31) of bytes 0..k in
/// byte k and the sum of bytes 0..=k in byte k + 1.
fn fo(rows: &[Row], types: &[u8], k: usize) -> Option<Vec<u8>> {
    frames(rows, &[0xAA, 0x2D, 0xD4], 24, k + 2)
        .find(|b| types.contains(&b[0]) && crc8(&b[..k], 0x31) == b[k] && sum(&b[..=k]) == b[k + 1])
}

/// PM2.5 and PM10 (14 bits each, 0.1 µg/m³) from bytes `at` and `at + 2`, with the battery bars
/// (0–5, 6 = external power) in their top bits.
fn pm(d: Decoded, b: &[u8], at: usize) -> Decoded {
    let v = |i: usize| (((b[i] & 0x3F) as u16) << 8 | b[i + 1] as u16) as f64 / 10.0;
    let bars = (b[at] & 0x40) >> 4 | b[at + 2] >> 6;
    let d = d
        .value("pm2_5_ug_m3", r1(v(at)))
        .value("pm10_ug_m3", r1(v(at + 2)));
    if bars == 6 {
        d.value("external_power", json!(true))
    } else {
        d.value("battery_low", json!(bars <= 1))
    }
}

/// WH45 / WH46: `YY II II II 0T TT HH` + PM from byte 7 + CO2 in bytes 11–12.
fn co2(proto: &'static str, b: &[u8]) -> Decoded {
    let t = (((b[4] & 7) as i32) << 8 | b[5] as i32) - 400;
    pm(
        out(
            proto,
            hex(&b[1..4]),
            Some(t as f64 / 10.0),
            Some(b[6] as i32),
            None,
        ),
        b,
        7,
    )
    .value("co2_ppm", json!((b[11] as u16) << 8 | b[12] as u16))
}

/// Wind average, direction and gust from their low bytes `w`, ninth bits in `f` (0x10, 0x20,
/// 0x40); 0x1FF = none.
fn fo_wind(d: Decoded, f: u8, w: &[u8]) -> Decoded {
    let [avg, dir, gust] = [(0x10, w[0]), (0x20, w[1]), (0x40, w[2])].map(|(m, lo)| {
        Some(if f & m != 0 { 256 } else { 0 } + lo as u16)
            .filter(|&x| x != 0x1FF)
            .map(f64::from)
    });
    wind(d, avg.map(|x| x / 10.0), gust.map(|x| x / 10.0), dir)
}

/// WS80 / WS90 bytes 1–13: ID, light (10 lux), battery (20 mV), flags, temperature, humidity,
/// wind, UV.
fn ws80_common(proto: &'static str, b: &[u8]) -> Decoded {
    let t = ((b[7] & 3) as i32) << 8 | b[8] as i32;
    let light = (b[4] as u32) << 8 | b[5] as u32;
    let mut d = out(
        proto,
        hex(&b[1..4]),
        (t != 0x3FF).then_some((t - 400) as f64 / 10.0),
        (b[9] != 0xFF).then_some(b[9] as i32),
        None,
    )
    .value("battery_mv", json!(b[6] as u32 * 20));
    d = fo_wind(d, b[7], &b[10..13]);
    if b[13] != 0xFF {
        d = d.value("uvi", r1(b[13] as f64 / 10.0));
    }
    if light != 0xFFFF {
        d = d.value("light_lux", json!(light * 10));
    }
    d
}

/// Piezo rain (0.1 mm in `at`, `at + 1`), rain-start flag and supercap voltage.
fn piezo(d: Decoded, b: &[u8], at: usize, start: usize, cap: usize) -> Decoded {
    d.value(
        "rain_mm",
        r1(((b[at] as u16) << 8 | b[at + 1] as u16) as f64 / 10.0),
    )
    .value("raining", json!(b[start] & 0x10 != 0))
    .value("supercap_v", r1((b[cap] & 0x3F) as f64 / 10.0))
}

/// WH43 PM2.5 sensor: `43 II II II ?P PP ?A AA CC SS`.
fn fineoffset_wh43(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x43], 8)?;
    Some(pm(Decoded::new("fineoffset_wh43", hex(&b[1..4])), &b, 4))
}

/// WH0290 / WH41 / Ambient and Misol PM25: `41 II ?P PP ?A AA CC SS` (family 0x41 or 0x42).
fn fineoffset_wh0290(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x41, 0x42], 6)?;
    Some(pm(Decoded::new("fineoffset_wh0290", hex(&b[1..2])), &b, 2))
}

/// WH45 / WH0295 / Froggit DP250: PM2.5, PM10, CO2, temperature and humidity.
fn fineoffset_wh45(rows: &[Row]) -> Option<Decoded> {
    Some(co2("fineoffset_wh45", &fo(rows, &[0x45], 13)?))
}

/// WH46: as WH45 plus PM1 and PM4 (0.1 µg/m³, bytes 13–16).
fn fineoffset_wh46(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x46], 19)?;
    let w = |i: usize| ((b[i] as u16) << 8 | b[i + 1] as u16) as f64 / 10.0;
    Some(
        co2("fineoffset_wh46", &b)
            .value("pm1_ug_m3", r1(w(13)))
            .value("pm4_ug_m3", r1(w(15))),
    )
}

/// WS80 ultrasonic array: 18 bytes, type 0x80.
fn fineoffset_ws80(rows: &[Row]) -> Option<Decoded> {
    Some(ws80_common("fineoffset_ws80", &fo(rows, &[0x80], 16)?))
}

/// WS90: the WS80 fields, pressure (hPa, 0x3FFF none) in bytes 14–15, piezo rain; 32 bytes.
fn fineoffset_ws90(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x90], 30)?;
    let pr = (b[14] as u16) << 8 | b[15] as u16;
    let d = piezo(ws80_common("fineoffset_ws90", &b), &b, 19, 16, 21);
    Some(if pr != 0x3FFF {
        d.value("pressure_hpa", json!(pr))
    } else {
        d
    })
}

/// WS85 ultrasonic wind + piezo rain: `85 II II II BB FF ?? WW DD GG …`, 28 bytes.
fn fineoffset_ws85(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x85], 26)?;
    let mv = b[4] as u32 * 20;
    let d = Decoded::new("fineoffset_ws85", hex(&b[1..4]))
        .value("battery_mv", json!(mv))
        .value("battery_low", json!(mv <= 2400));
    Some(piezo(fo_wind(d, b[5], &b[7..10]), &b, 15, 12, 17))
}

/// WH57 / WH31L lightning sensor: `57 SI II II FF KK CC XX AA` — state, 20-bit ID, battery level
/// (0–2), storm distance (km, 63 = none), strike count.
fn fineoffset_wh57(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x57], 7)?;
    let state = match b[1] >> 4 {
        0 => "reset",
        1 => "interference",
        4 => "noise",
        8 => "strike",
        _ => "unknown",
    };
    let d = Decoded::new(
        "fineoffset_wh57",
        format!("{:01X}{}", b[1] & 0xF, hex(&b[2..4])),
    )
    .value("state", json!(state))
    .value("strike_count", json!(b[6]))
    .value("battery_low", json!(b[4] & 6 == 0));
    Some(if b[5] & 0x3F != 63 {
        d.value("storm_dist_km", json!(b[5] & 0x3F))
    } else {
        d
    })
}

/// WN34 / WN38 / Froggit DP150 / DP35 probes: `34 II II II ST TT BB XX AA`, 12-bit signed
/// temperature in 0.1 °C (+ 40 °C offset unless subtype 4), battery in 20 mV.
fn fineoffset_wn34(rows: &[Row]) -> Option<Decoded> {
    let b = fo(rows, &[0x34, 0x38], 7)?;
    let sub = b[4] >> 4;
    let raw = (((b[4] & 0xF) as u16) << 12 | (b[5] as u16) << 4) as i16 >> 4;
    let t = raw as f64 / 10.0 - if sub == 4 { 0.0 } else { 40.0 };
    let mv = (b[6] & 0x7F) as u32 * 20;
    let model = match (b[0], sub) {
        (0x38, _) => "WN38",
        (_, 4) => "WN34D",
        _ => "WN34",
    };
    Some(
        out(
            "fineoffset_wn34",
            hex(&b[1..4]),
            Some(t),
            None,
            Some(mv <= 1200),
        )
        .value("battery_mv", json!(mv))
        .value("model", json!(model)),
    )
}

/// WH25 / WH32 / WH32B / WN32B indoor sensors: `MI IT TT HH PP PP CC XX`, M = 0xE (0xD: WH32
/// without barometer); byte sum of 0–5 in 6, and on the WH25 their xor (nibbles swapped) in 7.
fn fineoffset_wh25(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xAA, 0x2D, 0xD4], 24, 8).find_map(|b| {
        let ty = b[0] >> 4;
        if (ty != 0xE && ty != 0xD) || sum(&b[..6]) != b[6] {
            return None;
        }
        let xor = b[..6].iter().fold(0u8, |a, x| a ^ x).rotate_left(4);
        let model = match (ty, xor == b[7]) {
            (0xD, _) => "WH32",
            (_, true) => "WH25",
            _ => "WH32B",
        };
        let t = (((b[1] & 3) as i32) << 8 | b[2] as i32) - 400;
        let pr = (b[4] as u16) << 8 | b[5] as u16;
        let d = out(
            "fineoffset_wh25",
            format!("{:02X}", b[0] << 4 | b[1] >> 4),
            Some(t as f64 / 10.0),
            Some(b[3] as i32),
            Some(b[1] & 8 != 0),
        )
        .value("model", json!(model));
        Some(if ty == 0xE && pr != 0xFFFF {
            d.value("pressure_hpa", r1(pr as f64 / 10.0))
        } else {
            d
        })
    })
}

// ---------------------------------------------------------------------------------------------
// LaCrosse, ThermoPro

/// LaCrosse TX34-IT rain gauge: the IT+ frame (`…A 2DD4`, `MMMM IIII | II N W 0000 | RAIN16 |
/// CRC-8 0x31`) with model 5; rain = tips × 0.222 mm.
fn lacrosse_tx34(rows: &[Row]) -> Option<Decoded> {
    hits(rows, &[0xA2, 0xDD, 0x45], 24).find_map(|(r, at)| {
        let b = take(r, at - 4, 5);
        if crc8(&b[..4], 0x31) != b[4] {
            return None;
        }
        let id = (b[0] & 0xF) << 2 | b[1] >> 6;
        Some(
            Decoded::new("lacrosse_tx34", format!("{id:02X}"))
                .value("battery_low", json!(b[1] & 0x10 != 0))
                .value("new_battery", json!(b[1] & 0x20 != 0))
                .value(
                    "rain_mm",
                    r1(((b[2] as u16) << 8 | b[3] as u16) as f64 * 0.222),
                ),
        )
    })
}

/// LaCrosse View LTV-R1 / LTV-R3 / TFA 30.3802.02 rain and LTV-W1/W2 wind (104 µs bits): after
/// D2AA 2DD4, `ID24 F8` then rain `HH ^AA LL` in 0.25 mm and a CRC-8 (0x31) over 8 bytes (R1), two
/// rain counters and a CRC over 11 (R3), or `AAAAAA` + 12-bit wind (0.1 km/h) + `AAA` + CRC (W1).
/// The whitened middle rain byte (AA at zero) never has a low nibble of 0 or 1; in the LTV-TH3,
/// WR1 and Breeze Pro frames of the same shape that nibble tops a humidity or direction, so it is.
fn lacrosse_view(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0xD2, 0xAA, 0x2D, 0xD4], 32, 11).find_map(|b| {
        let crc11 = crc8(&b[..11], 0x31) == 0;
        let whitened = |x: u8| x & 0xF > 1;
        let model = if crc11 && b[4..7] == [0xAA; 3] && b[8] & 0xF == 0xA && b[9] == 0xAA {
            "W1"
        } else if crc11 && b[10] != 0 && whitened(b[5]) && whitened(b[8]) {
            "R3"
        } else if crc8(&b[..8], 0x31) == 0 && b[10] == 0 && whitened(b[5]) {
            "R1"
        } else {
            return None;
        };
        if b[..3] == [0; 3] {
            return None;
        }
        let d = Decoded::new("lacrosse_view", hex(&b[..3]))
            .value("model", json!(model))
            .value("battery_low", json!(b[3] & 0x80 != 0));
        Some(if model == "W1" {
            wind(
                d,
                Some(((b[7] as u16) << 4 | (b[8] >> 4) as u16) as f64 / 36.0),
                None,
                None,
            )
        } else {
            d.value(
                "rain_mm",
                json!(
                    (((b[5] ^ 0xAA) as u32) << 16 | (b[4] as u32) << 8 | b[6] as u32) as f64 * 0.25
                ),
            )
        })
    })
}

/// LaCrosse WS6868 sensors: after D2AA 2DD4, `ID24 | B T CC NNN ?`; TX232TH-LCD: temperature
/// (12 bits, 0.1 °C + 50), humidity (12 bits) and a CRC-8 (0x31) over 7 bytes; TX231RW: 6 bytes
/// whose fields are not known, a CRC-8 over 10 and the sum of 11.
fn lacrosse_ws6868(rows: &[Row]) -> Option<Decoded> {
    hits(rows, &[0xD2, 0xAA, 0x2D, 0xD4], 32).find_map(|(r, at)| {
        let b = take(r, at, 12);
        let d = Decoded::new("lacrosse_ws6868", hex(&b[..3]))
            .channel((b[3] >> 4 & 3) + 1)
            .value("battery_low", json!(b[3] & 0x80 != 0));
        if at + 64 <= r.len() + 8 && crc8(&b[..7], 0x31) == b[7] {
            let t = ((b[4] as i32) << 4 | (b[5] >> 4) as i32) - 500;
            let h = ((b[5] & 0xF) as i32) << 8 | b[6] as i32;
            Some(
                d.value("model", json!("TX232TH"))
                    .value("temperature_c", r1(t as f64 / 10.0))
                    .value("humidity", json!(h)),
            )
        } else if at + 96 <= r.len() + 8 && crc8(&b[..10], 0x31) == b[10] && sum(&b[..11]) == b[11]
        {
            Some(d.value("model", json!("TX231RW")))
        } else {
            None
        }
    })
}

/// ThermoPro TX-7B (108 µs bits): after 552DD4, `II BXCC TT TH HH AA 55 AA CC`: battery, button,
/// channel, temperature 0.1 °C + 40, humidity; LFSR digest (0x98, key 0x25, bytes last first).
fn thermopro_tx7b(rows: &[Row]) -> Option<Decoded> {
    frames(rows, &[0x55, 0x2D, 0xD4], 24, 9).find_map(|b| {
        if b[5..8] != [0xAA, 0x55, 0xAA] || lfsr8_rev(&b[..8], 0x98, 0x25) != b[8] {
            return None;
        }
        let t = ((b[2] as i32) << 4 | (b[3] >> 4) as i32) - 400;
        Some(
            out(
                "thermopro_tx7b",
                format!("{:02X}", b[0]),
                Some(t as f64 / 10.0),
                Some(b[4] as i32),
                Some(b[1] & 0x80 != 0),
            )
            .channel((b[1] >> 4 & 3) + 1)
            .value("button", json!(b[1] & 0x40 != 0)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn bytes(h: &str) -> Vec<u8> {
        let h: String = h.split_whitespace().collect();
        (0..h.len() / 2)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    fn bits(b: &[u8]) -> Row {
        b.iter()
            .flat_map(|x| (0..8).rev().map(move |i| x >> i & 1 == 1))
            .collect()
    }

    /// One row: the bytes of `h` (spaces ignored), MSB first.
    fn row(h: &str) -> Vec<Row> {
        vec![bits(&bytes(h))]
    }

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    /// Pulse train for line bits at `t` µs a bit (the first bit must be a 1).
    fn pulses(l: &[bool], t: f64) -> Vec<u32> {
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

    fn decode(name: &str, p: &[u32]) -> Option<Decoded> {
        PROTOCOLS
            .iter()
            .find(|x| x.name == name)
            .unwrap()
            .decode
            .unwrap()(p)
    }

    /// A byte frame as an FSK burst: preamble, sync, frame, a short tail.
    fn burst(pre: &str, frame: &[u8], t: f64) -> Vec<u32> {
        let mut l = bits(&bytes(pre));
        l.extend(bits(frame));
        l.extend([false, true, false, true]);
        pulses(&l, t)
    }

    #[test]
    fn bresser_lightning_frame() {
        // Built from the layout: id 0x1234, 105 strikes, 12 km, startup.
        let mut b = vec![0, 0, 0x12, 0x34, 0x10, 0x50, 0x90 ^ 0xAA, 12, 0, 0];
        let dg = lfsr16(&b[2..10], 0x8810, 0xABF9) ^ 0x899E;
        b[..2].copy_from_slice(&dg.to_be_bytes());
        let raw: Vec<u8> = b.iter().map(|x| x ^ 0xAA).collect();
        let d = decode("bresser_lightning", &burst("aaaaaaaa2dd4", &raw, 124.0)).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "strike_count"),
                val(&d, "storm_dist_km"),
                val(&d, "startup")
            ),
            ("1234", json!(105), json!(12), json!(true))
        );
        let mut bad = raw;
        bad[8] ^= 1;
        assert!(decode("bresser_lightning", &burst("aaaaaaaa2dd4", &bad, 124.0)).is_none());
    }

    #[test]
    fn vevor_example() {
        let f = bytes("AA 00 f8 f7 9d 02 e3 32 01 0e 03 02 0b 01 38 02 39 7a 86 e0 87");
        let d = vevor_7in1(&[bits(&[bytes("aaaaaacaca54"), f.clone()].concat())]).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            ("F8F7", json!(23.9), json!(50), json!(true))
        );
        assert_eq!(
            (
                val(&d, "wind_dir_deg"),
                val(&d, "rain_mm"),
                val(&d, "uvi"),
                val(&d, "light_lux")
            ),
            (json!(266.0), json!(12.8), json!(1), json!(14457))
        );
        let mut bad = f;
        bad[7] ^= 1;
        assert!(vevor_7in1(&[bits(&[bytes("aaaaaacaca54"), bad].concat())]).is_none());
    }

    #[test]
    fn emax_examples() {
        // Thermo-hygro sensor in °F: channel 1, 81.7 °F, 59 %.
        let th = format!("AA A1 6E 95 A6 BA A5 3B {} D4", "AA ".repeat(23));
        let d = emax_w6(&row(&format!("aaaaaacaca54 {th}"))).unwrap();
        assert_eq!(
            (d.id.as_str(), d.channel.as_deref(), val(&d, "humidity")),
            ("6E9", Some("1"), json!(59))
        );
        assert_eq!(val(&d, "temperature_c"), json!(27.6));
        // Station: 66.7 °F, 66 %, 128°, 4.2 mm.
        let st = "aa 04 59 41 06 1f 42 01 01 01 81 01 16 01 01 01 04 05 06 07 08 09 10 11 12 13 14 15 16 17 9d ad 9e";
        let d = decode("emax_w6", &burst("aaaaaaaacaca54", &bytes(st), 90.0)).unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "wind_dir_deg"),
                val(&d, "rain_mm")
            ),
            (json!(19.3), json!(66), json!(128.0), json!(4.2))
        );
        assert!(
            emax_w6(&row(&format!(
                "aaaaaacaca54 {}",
                st.replace("9d ad", "9d ae")
            )))
            .is_none()
        );
    }

    #[test]
    fn netatmo_examples() {
        let th = "aaaae712 19 01 5a 91 02 7d ad 57 0d 00 00 00 00 00 00 00 00 35 00 00 00 00 76 00 01 58 69 3c";
        let d = netatmo(&row(th)).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")),
            ("015A9102", json!(11.8), json!(88))
        );
        assert_eq!(
            (val(&d, "battery_mv"), val(&d, "signal_db")),
            (json!(6830), json!(-83))
        );
        let w = netatmo(&row("aaaae712 31015a910300bf161800000000000000001b000000000000022900e4ffd2fff0ff118e1f2a008e1f2a0067ae2900c4af2900a152")).unwrap();
        assert_eq!(
            (val(&w, "model"), val(&w, "battery_mv")),
            (json!("wind"), json!(6166))
        );
        assert!(netatmo(&row(&th.replace("3c", "3d"))).is_none());
    }

    /// Line bits for the TFA 30.3196: data → second Manchester layer after a 0xFFF preamble → first
    /// layer (a bit is its first half) → four copies with gaps.
    fn tfa_3196_line(b: &[u8]) -> Row {
        let mut l1: Row = [false, true].repeat(6);
        l1.extend(bits(b).iter().flat_map(|&x| [!x, x]));
        let one: Row = [true, false]
            .repeat(32)
            .into_iter()
            .chain(l1.iter().flat_map(|&x| [x, !x]))
            .collect();
        let mut l = Row::new();
        for _ in 0..4 {
            l.extend(&one);
            l.extend([false; 20]);
        }
        l
    }

    #[test]
    fn tfa_30_3196_example() {
        let b = bytes("a8 21 fa 5b 38 54");
        let d = tfa_30_3196(&pulses(&tfa_3196_line(&b), 245.0)).unwrap();
        assert_eq!(
            (
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_low")
            ),
            (Some("3"), json!(10.6), json!(91), json!(false))
        );
        let d2 = tfa_30_3196(&pulses(&tfa_3196_line(&bytes("a8 22 22 5e 90 48")), 245.0)).unwrap();
        assert_eq!(
            (
                val(&d2, "temperature_c"),
                val(&d2, "humidity"),
                d2.id == d.id
            ),
            (json!(14.6), json!(94), true)
        );
        // One copy only: no check in the frame, so no decode.
        let one = tfa_3196_line(&b);
        assert!(tfa_30_3196(&pulses(&one[..one.len() / 4], 245.0)).is_none());
    }

    #[test]
    fn klimalogg_frame() {
        // Built from the layout: id 0x1234, 21.5 °C (615 BCD), 48 %, sent LSB first after 2DD4.
        let mut b = vec![0x92, 0x34, 0x86, 0x15, 48, 0x60, 0x30, 0x56];
        b.push(crc8(&b, 0x31));
        let air: Vec<u8> = [0xAA, 0xAA, 0x2D, 0xD4]
            .into_iter()
            .chain(b.iter().copied())
            .map(u8::reverse_bits)
            .collect();
        let mut l = vec![true; 2];
        l.extend(bits(&air));
        let d = tfa_klimalogg(&pulses(&l, 26.0)).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")),
            ("1234", json!(21.5), json!(48))
        );
        // NRZ-S on air (a 0 is a change): the same frame.
        let mut level = true;
        let mut s = vec![true; 2];
        for x in bits(&air) {
            level ^= !x;
            s.push(level);
        }
        assert_eq!(tfa_klimalogg(&pulses(&s, 26.0)).unwrap().id, "1234");
        b[8] ^= 1;
        let bad: Vec<u8> = [0xAA, 0xAA, 0x2D, 0xD4]
            .into_iter()
            .chain(b)
            .map(u8::reverse_bits)
            .collect();
        assert!(tfa_klimalogg(&pulses(&[vec![true; 2], bits(&bad)].concat(), 26.0)).is_none());
    }

    /// The TFA WeatherHub raw pulses for a descrambled bit stream: scramble, then every 0 a 30 µs dip
    /// closing its 167 µs slot.
    fn weatherhub(d: &[bool]) -> Vec<u32> {
        let mut r = Row::new();
        for i in 0..d.len() {
            let x = d[i] ^ (i >= 12 && r[i - 12]) ^ (i >= 17 && r[i - 17]);
            r.push(x);
        }
        let mut p = Vec::new();
        let mut ones = 0;
        for x in r {
            if x {
                ones += 1;
            } else {
                p.extend([(ones + 1) * 167 - 30, 30]);
                ones = 0;
            }
        }
        p.extend([ones.max(1) * 167, 5000]);
        p
    }

    #[test]
    fn tfa_30_3307_frame() {
        // Built from the layout: wind sensor 0B1122334455, latest reading 90°, 3.4 m/s, gust 27.6 m/s.
        let mut f = vec![38, 0x0B, 0x11, 0x22, 0x33, 0x44, 0x55, 0, 0, 7];
        f.extend([0x41, 0x22, 0x14, 0x05]);
        f.extend([0; 20]);
        f.extend(crc32(&f, 0xE772_0AE4).to_be_bytes());
        let lsb = |b: &[u8]| bits(&b.iter().map(|x| x.reverse_bits()).collect::<Vec<_>>());
        let stream: Row = [
            [true, false].repeat(24),
            lsb(&[0x4B, 0x2D, 0xD4, 0x2B]),
            lsb(&f),
            vec![false; 8],
        ]
        .concat();
        let d = tfa_30_3307(&weatherhub(&stream)).unwrap();
        assert_eq!(d.id, "0B1122334455");
        assert_eq!(
            (
                val(&d, "wind_dir_deg"),
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_max_m_s")
            ),
            (json!(90.0), json!(3.4), json!(27.6))
        );
        f[12] ^= 1;
        let stream: Row = [
            [true, false].repeat(24),
            lsb(&[0x4B, 0x2D, 0xD4, 0x2B]),
            lsb(&f),
            vec![false; 8],
        ]
        .concat();
        assert!(tfa_30_3307(&weatherhub(&stream)).is_none());
    }

    #[test]
    fn tfa_id_plus_frame() {
        // Built from the layout: ID-A4 (30.3905), 21.3 °C, 45.6 %, external −5.2 °C, battery low.
        let mut f = vec![36, 0xA4, 0x01, 0x02, 0x03, 0x08, 5, 0];
        for _ in 0..3 {
            f.extend(213u16.to_le_bytes());
            f.extend(456u16.to_le_bytes());
            f.extend(((-52i16) as u16 & 0xFFF).to_le_bytes());
            f.extend([0, 0]);
        }
        f.extend(crc32_reflected(&f).to_le_bytes());
        let d = decode("tfa_id_plus", &burst("aaaaaaaa4b2dd42b", &f, 61.0)).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "model"), val(&d, "battery_low")),
            ("A4010203", json!("30.3905"), json!(true))
        );
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "temperature_ext_c")
            ),
            (json!(21.3), json!(45.6), json!(-5.2))
        );
        f[9] ^= 1;
        assert!(decode("tfa_id_plus", &burst("aaaaaaaa4b2dd42b", &f, 61.0)).is_none());
    }

    #[test]
    fn aok_frame() {
        // Built from the layout: station 0xBEEF, −3.5 °C, 77 %, 12 km/h east, AOK-5056 with UV 5.
        let mut b = vec![
            0xBE, 0xEF, 0xFD, 0xD4, 0xD0, 0x2A, 12, 0x42, 0x80, 0x10, 0x05, 0x07,
        ];
        b.push(lfsr8_reflect(&[b.iter().fold(0, |a, x| a ^ x)], 0, 0x31));
        b.extend([0x0D, 0, 0, 0, 0]);
        let d = decode("aok_ws5029", &burst("aaaaaaaaaaaa98f3a5", &b, 100.0)).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "model")
            ),
            ("BEEF", json!(-3.5), json!(77), json!("AOK-5056"))
        );
        assert_eq!(
            (val(&d, "wind_dir_deg"), val(&d, "uvi"), val(&d, "rain_mm")),
            (json!(90.0), json!(5), json!(42.0))
        );
        b[3] ^= 0x10;
        assert!(decode("aok_ws5029", &burst("aaaaaaaaaaaa98f3a5", &b, 100.0)).is_none());
    }

    /// ELV WS 2000 OOK pulses: 10 zeros and a 1, nibbles LSB first each with a 1, the sum nibble.
    fn elv(nibs: &[u8], sum_fix: u8) -> Vec<u32> {
        let mut b = vec![false; 10];
        b.push(true);
        for &n in nibs {
            b.extend((0..4).map(|i| n >> i & 1 == 1));
            b.push(true);
        }
        let s = (nibs.iter().map(|&x| x as u32).sum::<u32>() + 5) as u8 & 0xF ^ sum_fix;
        b.extend((0..4).map(|i| s >> i & 1 == 1));
        let mut p: Vec<u32> = b
            .iter()
            .flat_map(|&x| if x { [366, 854] } else { [854, 366] })
            .collect();
        *p.last_mut().unwrap() = 5000;
        p
    }

    #[test]
    fn elv_ws2000_frame() {
        // Built from the layout: thermo-hygro (type 1), address 3, 21.4 °C, 56.0 %.
        let mut n = vec![1, 3, 4, 1, 2, 0, 6, 5];
        n.push(n.iter().fold(0, |a, x| a ^ x));
        let d = decode("elv_ws2000", &elv(&n, 0)).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")),
            ("3", json!(21.4), json!(56.0))
        );
        assert!(decode("elv_ws2000", &elv(&n, 1)).is_none());
    }

    #[test]
    fn fineoffset_air_quality_examples() {
        // Built from the layout: id CCCCCC, PM2.5 41.0, PM10 43.0, 5 battery bars.
        let mut b = bytes("43 cc cc cc 41 9a 41 ae");
        b.push(crc8(&b, 0x31));
        b.push(sum(&b));
        let d = fineoffset_wh43(&[bits(&[bytes("aa2dd4"), b.clone()].concat())]).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "pm2_5_ug_m3"),
                val(&d, "pm10_ug_m3"),
                val(&d, "battery_low")
            ),
            ("CCCCCC", json!(41.0), json!(43.0), json!(false))
        );
        b[9] ^= 1;
        assert!(fineoffset_wh43(&[bits(&[bytes("aa2dd4"), b].concat())]).is_none());
        let d = fineoffset_wh0290(&row("aa2dd4 42 cc 41 9a 41 ae c1 99")).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "pm2_5_ug_m3"), val(&d, "pm10_ug_m3")),
            ("CC", json!(41.0), json!(43.0))
        );
        let wh45 = "45 00 36 60 02 7e 36 40 23 00 29 02 29 07 4f";
        let d = decode(
            "fineoffset_wh45",
            &burst("aaaaaaaa2dd4", &bytes(wh45), 58.0),
        )
        .unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "co2_ppm")
            ),
            (json!(23.8), json!(54), json!(553))
        );
        assert_eq!(
            (val(&d, "pm2_5_ug_m3"), val(&d, "pm10_ug_m3")),
            (json!(3.5), json!(4.1))
        );
        assert!(fineoffset_wh45(&row(&format!("aa2dd4 {}", wh45.replace("4f", "4e")))).is_none());
        let d = fineoffset_wh46(&row(
            "aa2dd4 46 00 27 f1 02 b5 33 40 32 40 39 03 0b 00 2a 00 36 01 90 e4 16",
        ))
        .unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "co2_ppm"),
                val(&d, "pm1_ug_m3"),
                val(&d, "pm4_ug_m3")
            ),
            (json!(29.3), json!(779), json!(4.2), json!(5.4))
        );
        assert!(
            fineoffset_wh46(&row(
                "aa2dd4 46 00 27 f1 02 b5 33 40 32 40 39 03 0b 00 2a 00 36 01 90 e4 17"
            ))
            .is_none()
        );
        // Raw row, sync not byte aligned: id 151, PM2.5 9 µg/m³.
        let d =
            fineoffset_wh0290(&row("55 55 55 55 55 51 6e a2 0c ba 02 d0 03 25 13 c0 00")).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "pm2_5_ug_m3").as_f64().unwrap().floor()
            ),
            ("97", 9.0)
        );
        assert!(
            fineoffset_wh0290(&row("55 55 55 55 55 51 6e a2 0c ba 02 d0 03 25 13 d0 00")).is_none()
        );
    }

    #[test]
    fn fineoffset_wind_examples() {
        let d = fineoffset_ws80(&row(
            "aa2dd4 80 0a 00 3b 00 00 88 8a 59 38 18 6d 1c 00 ff ff d8 df",
        ))
        .unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "battery_mv")
            ),
            ("0A003B", json!(20.1), json!(56), json!(2720))
        );
        assert_eq!(
            (
                val(&d, "wind_avg_m_s"),
                val(&d, "wind_max_m_s"),
                val(&d, "wind_dir_deg")
            ),
            (json!(2.4), json!(2.8), json!(109.0))
        );
        assert!(
            fineoffset_ws80(&row(
                "aa2dd4 80 0a 00 3b 00 00 88 8a 59 38 18 6d 1c 00 ff ff d8 de"
            ))
            .is_none()
        );
        let ws90 = "aaaa2dd4 90 00 34 2b 00 77 a4 82 62 39 00 3e 00 00 3f ff 20 00 ba 00 00 26 02 00 ff 9f f8 00 00 82 92 4f";
        let d = fineoffset_ws90(&row(ws90)).unwrap();
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "light_lux"),
                val(&d, "supercap_v")
            ),
            (json!(21.0), json!(57), json!(1190), json!(3.8))
        );
        assert_eq!(
            (val(&d, "pressure_hpa"), val(&d, "rain_mm")),
            (Value::Null, json!(0.0))
        );
        assert!(fineoffset_ws90(&row(&ws90.replace("4f", "4e"))).is_none());
        let ws85 = "aaaa2dd4 85 00 28 EB 87 82 6F 00 83 00 3F FF 00 00 00 00 00 0B 00 00 FF EF FD 00 00 6B DD 0F 00 00 00";
        let d = fineoffset_ws85(&row(ws85)).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "battery_mv"),
                val(&d, "wind_dir_deg"),
                val(&d, "supercap_v")
            ),
            ("0028EB", json!(2700), json!(131.0), json!(1.1))
        );
        assert!(fineoffset_ws85(&row(&ws85.replace("DD 0F", "DD 0E"))).is_none());
    }

    #[test]
    fn fineoffset_other_examples() {
        let d = fineoffset_wh25(&row("aa2dd4 e5 02 72 28 27 21 c9 bb aa")).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "model"),
                val(&d, "temperature_c"),
                val(&d, "humidity"),
                val(&d, "pressure_hpa")
            ),
            ("50", json!("WH25"), json!(22.6), json!(40), json!(1001.7))
        );
        assert!(fineoffset_wh25(&row("aa2dd4 e5 02 72 28 27 21 ca bb aa")).is_none());
        // Raw row: strike at 1 km, one strike, full battery.
        let d = fineoffset_wh57(&row(
            "aa aa aa aa aa a2 dd 45 78 10 5c 80 58 10 1d f0 b8 10",
        ))
        .unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                val(&d, "state"),
                val(&d, "storm_dist_km"),
                val(&d, "strike_count"),
                val(&d, "battery_low")
            ),
            ("105C8", json!("strike"), json!(1), json!(1), json!(false))
        );
        assert!(
            fineoffset_wh57(&row(
                "aa aa aa aa aa a2 dd 45 78 10 5c 80 58 10 1c f0 b8 10"
            ))
            .is_none()
        );
        let d = fineoffset_wn34(&row("aa2dd4 34 00 29 65 02 85 44 66 f3 20 10")).unwrap();
        assert_eq!(
            (
                val(&d, "model"),
                val(&d, "temperature_c"),
                val(&d, "battery_mv")
            ),
            (json!("WN34"), json!(24.5), json!(1360))
        );
        let d = fineoffset_wn34(&row("aa2dd4 38 00 28 85 40 f5 41 4c a7")).unwrap();
        assert_eq!(
            (val(&d, "model"), val(&d, "temperature_c")),
            (json!("WN38"), json!(24.5))
        );
        assert!(fineoffset_wn34(&row("aa2dd4 38 00 28 85 40 f5 41 4c a8")).is_none());
    }

    #[test]
    fn lacrosse_tx34_frame() {
        // Built from the layout: model 5, id 0x2A, weak battery, 100 tips.
        let mut b = vec![0x5A, 0x90, 0x00, 100];
        b.push(crc8(&b, 0x31));
        let d = decode("lacrosse_tx34", &burst("aaaaaa2dd4", &b, 58.0)).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "battery_low"), val(&d, "rain_mm")),
            ("2A", json!(true), json!(22.2))
        );
        b[4] ^= 1;
        assert!(decode("lacrosse_tx34", &burst("aaaaaa2dd4", &b, 58.0)).is_none());
        // A TX29 (model 9) is not a rain gauge.
        let mut t = vec![0x9A, 0x90, 0x00, 100];
        t.push(crc8(&t, 0x31));
        assert!(decode("lacrosse_tx34", &burst("aaaaaa2dd4", &t, 58.0)).is_none());
    }

    #[test]
    fn lacrosse_view_examples() {
        let d = lacrosse_view(&row(
            "aaaaaaaad2aa2dd4 380322 0e 00aa14 6a 93 00 00 00 00 00 00",
        ))
        .unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "model"), val(&d, "rain_mm")),
            ("380322", json!("R1"), json!(5.0))
        );
        let d = lacrosse_view(&row(
            "aaaaaaaad2aa2dd4 71061d 42 00aa00 00aa00 c6 00 00 00 00",
        ))
        .unwrap();
        assert_eq!(
            (val(&d, "model"), val(&d, "rain_mm")),
            (json!("R3"), json!(0.0))
        );
        assert!(lacrosse_view(&row("aaaaaaaad2aa2dd4 72b9f2 06 01aa25 01aa25 06 00 00")).is_some());
        let d = lacrosse_view(&row(
            "aaaaaaaad2aa2dd4 0fb220 0e aaaaaa 07f aaa fe 00000000000000",
        ))
        .unwrap();
        assert_eq!(
            (val(&d, "model"), val(&d, "wind_avg_m_s")),
            (json!("W1"), json!(3.5))
        );
        assert!(
            lacrosse_view(&row(
                "aaaaaaaad2aa2dd4 380322 0e 00aa14 6b 93 00 00 00 00 00 00"
            ))
            .is_none()
        );
    }

    #[test]
    fn lacrosse_ws6868_frame() {
        // Built from the layout: TX232TH id 0xABCDEF, channel 2, 21.7 °C, 63 %.
        let mut b = vec![
            0xAB,
            0xCD,
            0xEF,
            0x14,
            (717 >> 4) as u8,
            ((717 & 0xF) << 4) as u8,
            63,
        ];
        b.push(crc8(&b, 0x31));
        let d = decode("lacrosse_ws6868", &burst("aaaaaad2aa2dd4", &b, 58.0)).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("ABCDEF", Some("2"), json!(21.7), json!(63))
        );
        b[6] ^= 1;
        assert!(decode("lacrosse_ws6868", &burst("aaaaaad2aa2dd4", &b, 58.0)).is_none());
    }

    #[test]
    fn thermopro_tx7b_example() {
        let d = thermopro_tx7b(&row("d2552dd4 e8 00 29 30 17 aa 55 aa 83 d2 d2")).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                val(&d, "temperature_c"),
                val(&d, "humidity")
            ),
            ("E8", Some("1"), json!(25.9), json!(23))
        );
        assert!(thermopro_tx7b(&row("d2552dd4 e8 00 29 30 17 aa 55 aa 84 d2 d2")).is_none());
    }
}
