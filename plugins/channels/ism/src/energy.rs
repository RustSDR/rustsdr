//! Energy monitors and power meters: Voltcraft EnergyCount 3000 (also Technoline Cost Control
//! RT-110, Velleman NETBESEM4, LaCrosse RS3620), CurrentCost TX / EnviR, Efergy e2 classic and
//! Efergy IR optical, ELV EM 1000, emonTx, ESIC EMT7110, Norgo NGE101, OWL CM160 and CM180, Revolt
//! NC-5462 and ZX-7717, Clipsal CMR113 Cent-a-meter, Eco-Eye SmartPV, EcoDHOME Smart Socket / MCEE
//! Solar transmitter, GEO minim+, Marlec Solar iBoost+, RFXMeter / RFXPower, ELV ESA 1000/2000 and
//! Gira EHZ.
//!
//! Each decoder slices the burst its own way, finds its sync and checks the frame's CRC, sum or
//! parity before it accepts; ELV EM 1000 also needs two equal copies and the Clipsal its two
//! copies equal. CurrentCost frames have no check: they need the long sync and 64 clean Manchester
//! bits. Values: `power_w`, `energy_kwh`, `current_a`, `voltage_v`, `battery_low`, a few more.
//!
//! shortcut: pulse-counting sensors (Efergy IR, Norgo, RFXMeter, ELV EM 1000) show raw counts or
//! the time between pulses, as the meter's impulses per kWh are not known here. The OWL CM180i
//! (frame check not known) and IKEA Sparsnäs (needs the sender ID from the battery sticker) are
//! not decoded.

use crate::decoders::{Decoded, Proto, Timing::*, p};
use crate::weather::{ANY, Row, after, dmc, mc_zerobit, nibble_sum, nrz, ppm, pwm, r1, sum, take};
use sdr_dsp::crc::{crc16, crc16_lsb};
use serde_json::{Value, json};

/// Tried after all the other protocols.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "voltcraft_ec3k",
        ANY,
        None,
        Any,
        Some(|p| ec3k(&nrz(p, 50.0))),
    ),
    p(
        "currentcost",
        ANY,
        None,
        Any,
        Some(|p| currentcost(&nrz(p, 250.0))),
    ),
    p("efergy_e2", ANY, None, Pwm(64, 136), Some(efergy_e2)),
    p(
        "efergy_optical",
        ANY,
        None,
        Pwm(64, 136),
        Some(efergy_optical),
    ),
    p(
        "elv_em1000",
        ANY,
        None,
        Ppm(500, 1000),
        Some(|p| elv_em1000(&ppm(p, 500, 1000))),
    ),
    p("emontx", ANY, None, Any, Some(|p| emontx(&nrz(p, 20.3)))),
    p(
        "esic_emt7110",
        ANY,
        None,
        Any,
        Some(|p| esic_emt7110(&nrz(p, 104.0))),
    ),
    p(
        "norgo_nge101",
        ANY,
        None,
        Any,
        Some(|p| norgo(&dmc(p, 486, 972, 120, 2100))),
    ),
    p(
        "owl_cm160",
        ANY,
        None,
        Any,
        Some(|p| owl_cm160(&mc_zerobit(p, 440, 2400))),
    ),
    p(
        "owl_cm180",
        ANY,
        None,
        Any,
        Some(|p| owl_cm180(&mc_zerobit(p, 440, 2400))),
    ),
    p(
        "revolt",
        ANY,
        None,
        Pwm(200, 320),
        Some(|p| revolt(&pwm(p, 200, 320, 10024, 272))),
    ),
    p(
        "revolt_zx7717",
        ANY,
        None,
        Any,
        Some(|p| revolt_zx7717(&mc_zerobit(p, 310, 900))),
    ),
    p("clipsal_cmr113", ANY, None, Any, Some(clipsal_cmr113)),
    p("ecoeye", ANY, None, Any, Some(|p| ecoeye(&nrz(p, 200.0)))),
    p(
        "ecodhome",
        ANY,
        None,
        Any,
        Some(|p| ecodhome(&nrz(p, 250.0))),
    ),
    p(
        "geo_minim",
        ANY,
        None,
        Any,
        Some(|p| geo_minim(&nrz(p, 24.0))),
    ),
    p(
        "marlec_iboost",
        ANY,
        None,
        Any,
        Some(|p| marlec(&nrz(p, 20.0))),
    ),
    p(
        "elv_esa",
        ANY,
        None,
        Any,
        Some(|p| esa(&mc_zerobit(p, 260, 3000), false)),
    ),
    p(
        "gira_ehz",
        ANY,
        None,
        Any,
        Some(|p| esa(&mc_zerobit(p, 260, 3000), true)),
    ),
    p(
        "rfxmeter",
        &[(98, 100)],
        None,
        Ppm(500, 1500),
        Some(|p| rfxmeter(&ppm(p, 500, 1500))),
    ),
];

// ---------------------------------------------------------------------------------------------
// Helpers

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Thousandths, rounded as shown.
fn r3(x: f64) -> Value {
    json!((x * 1000.0).round() / 1000.0)
}

/// The row holds `n` bytes from bit `at` (the last may end in the closing gap).
fn fits(r: &[bool], at: usize, n: usize) -> bool {
    at + 8 * n <= r.len() + 8
}

/// Each row holding `pat` (`bits` long), with the bit just after its first match.
fn after_sync<'a>(
    rows: &'a [Row],
    pat: &'a [u8],
    bits: usize,
) -> impl Iterator<Item = (&'a Row, usize)> + 'a {
    rows.iter()
        .filter_map(move |r| Some((r, after(r, pat, bits)?)))
}

// ---------------------------------------------------------------------------------------------
// 868 MHz FSK

/// Voltcraft EnergyCount 3000 / Technoline RT-110, 868.3 MHz FSK 50 µs: NRZI (no change = 1),
/// descrambled (x ^ x[-12] ^ x[-17]), HDLC (0x7E flags, a 0 stuffed after five 1s), 41 bytes LSB
/// first. CRC-16/IBM-SDLC (reflected 0x8408, init and final XOR 0xFFFF), low byte first. Nibbles:
/// id 1–4, energy Ws 24–30 (low 28 bits) and 67–70 (high 16), power 31–34 and peak 35–38 in 0.1 W;
/// nibbles 9–12, 17–23, 62–66 and 77 are 0.
fn ec3k(rows: &[Row]) -> Option<Decoded> {
    rows.iter().flat_map(|r| hdlc(r)).find_map(|b| {
        let nib = |at: usize, n: usize| {
            (at..at + n).fold(0u64, |a, i| {
                a << 4 | (b[i / 2] >> (4 - 4 * (i % 2)) & 0xF) as u64
            })
        };
        let crc = !(b[39] as u16 | (b[40] as u16) << 8);
        if nib(9, 4) | nib(17, 7) | nib(62, 5) | nib(77, 1) != 0
            || crc16_lsb(&b[..39], 0x8408, 0xFFFF) != crc
        {
            return None;
        }
        let ws = nib(67, 4) << 28 | nib(24, 7);
        Some(
            Decoded::new("voltcraft_ec3k", format!("{:04X}", nib(1, 4)))
                .value("power_w", r1(nib(31, 4) as f64 / 10.0))
                .value("power_max_w", r1(nib(35, 4) as f64 / 10.0))
                .value("energy_kwh", r3(ws as f64 / 3.6e6)),
        )
    })
}

/// Every 41-byte HDLC frame in the line (see [`ec3k`]).
fn hdlc(r: &[bool]) -> Vec<Vec<u8>> {
    let s: Vec<bool> = (0..r.len()).map(|i| i > 0 && r[i - 1] == r[i]).collect();
    let (mut out, mut ones, mut cur) = (Vec::new(), 0, None::<Row>);
    for i in 17..s.len() {
        if s[i] ^ s[i - 12] ^ s[i - 17] {
            ones += 1;
            if ones > 6 {
                cur = None;
            } else if let Some(c) = &mut cur {
                c.push(true);
            }
        } else {
            match ones {
                5 => {}
                6 => cur = Some(Row::new()),
                _ => cur.iter_mut().for_each(|c| c.push(false)),
            }
            ones = 0;
        }
        if let Some(c) = cur.take_if(|c| c.len() == 41 * 8) {
            out.push(
                c.chunks(8)
                    .map(|b| b.iter().rev().fold(0u8, |a, &x| a << 1 | x as u8))
                    .collect(),
            );
        }
    }
    out
}

/// CurrentCost TX / EnviR, 433.92 MHz FSK 250 µs: sync CC CC CC CE 91 5D (45 bits, TX) or 55 55
/// 55 55 A4 57 (47 bits, EnviR), then at least 64 Manchester bits. Type nibble 0: 12-bit id, three
/// channels of 15-bit watts (top bit = valid); type 4: id, sensor (2 electric, 3 gas, 4 water) and
/// a 32-bit pulse count.
fn currentcost(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let (at, envir) = match after(r, &[0x55, 0x55, 0x55, 0x55, 0xA4, 0x57], 48) {
            Some(a) => (a - 1, true),
            None => (after(r, &[0xCC, 0xCC, 0xCC, 0xCE, 0x91, 0x5D], 45)?, false),
        };
        let bits: Row = r[at..]
            .as_chunks::<2>()
            .0
            .iter()
            .take_while(|c| c[0] != c[1])
            .map(|c| c[1])
            .collect();
        if bits.len() < 64 {
            return None;
        }
        let b = take(&bits, 0, 8);
        let id = ((b[0] & 0xF) as u16) << 8 | b[1] as u16;
        let d = Decoded::new("currentcost", id.to_string())
            .value("model", json!(if envir { "EnviR" } else { "TX" }));
        match b[0] >> 4 {
            0 => Some(
                [("power_w", 2), ("power2_w", 4), ("power3_w", 6)]
                    .into_iter()
                    .fold(d, |d, (k, i)| {
                        if b[i] & 0x80 != 0 {
                            d.value(k, json!(((b[i] & 0x7F) as u16) << 8 | b[i + 1] as u16))
                        } else {
                            d
                        }
                    }),
            ),
            4 if (2..=4).contains(&b[3]) => Some(
                d.value(
                    "meter",
                    json!(["electric", "gas", "water"][b[3] as usize - 2]),
                )
                .value(
                    "pulses",
                    json!(u32::from_be_bytes([b[4], b[5], b[6], b[7]])),
                ),
            ),
            _ => None,
        }
    })
}

/// emonTx (JeeLib RF12 packet), 433/868 MHz FSK ≈ 20.3 µs: 2D, group D2, node (5 bits, top 3
/// zero), length 0x1A, then little endian: four CT powers (W, signed), Vrms (0.01 V), six
/// temperatures (0.1 °C, 3000 = none), a 32-bit pulse count; CRC-16 (reflected 0xA001, init
/// 0xFFFF) over group to pulses; postamble AA.
fn emontx(rows: &[Row]) -> Option<Decoded> {
    after_sync(rows, &[0x2D, 0xD2], 16).find_map(|(r, at)| {
        let at = at - 16;
        let b = take(r, at, 33);
        let w = |i: usize| u16::from_le_bytes([b[4 + 2 * i], b[5 + 2 * i]]);
        if !fits(r, at, 33)
            || b[2] & 0xE0 != 0
            || b[3] != 0x1A
            || b[32] != 0xAA
            || crc16_lsb(&b[1..30], 0xA001, 0xFFFF) != w(13)
        {
            return None;
        }
        let mut d = Decoded::new("emontx", format!("{:02X}", b[2] & 0x1F))
            .value("voltage_v", json!(w(4) as f64 / 100.0));
        for (i, k) in ["power_w", "power2_w", "power3_w", "power4_w"]
            .into_iter()
            .enumerate()
        {
            d = d.value(k, json!(w(i) as i16));
        }
        for i in (0..6).filter(|&i| w(5 + i) != 3000) {
            let k = if i == 0 {
                "temperature_c".to_string()
            } else {
                format!("temperature{}_c", i + 1)
            };
            d = d.value(&k, r1(w(5 + i) as i16 as f64 / 10.0));
        }
        Some(d.value("pulses", json!(w(11) as u32 | (w(12) as u32) << 16)))
    })
}

/// ESIC EMT7110, 868.28 MHz FSK 104 µs: after AA 2D D4, id 32 | pairing, connected, power 14
/// bits (0.5 W) | current mA 16 | voltage (x + 256) / 2 | 2 bits, energy 14 bits (0.01 kWh) |
/// check: all 12 bytes sum to 0.
fn esic_emt7110(rows: &[Row]) -> Option<Decoded> {
    after_sync(rows, &[0xAA, 0x2D, 0xD4], 24).find_map(|(r, at)| {
        let b = take(r, at, 12);
        if !fits(r, at, 12) || sum(&b) != 0 || b.iter().all(|&x| x == 0) {
            return None;
        }
        let u14 = |i: usize| (((b[i] & 0x3F) as u32) << 8 | b[i + 1] as u32) as f64;
        Some(
            Decoded::new("esic_emt7110", hex(&b[..4]))
                .value("power_w", json!(u14(4) / 2.0))
                .value(
                    "current_a",
                    json!(u16::from_be_bytes([b[6], b[7]]) as f64 / 1000.0),
                )
                .value("voltage_v", json!((b[8] as f64 + 256.0) / 2.0))
                .value("energy_kwh", json!(u14(9) / 100.0)),
        )
    })
}

/// Eco-Eye SmartPV, ~433.55–433.92 MHz FSK 200 µs: after AA 2D D4, solar current and grid
/// current (16 bits each, 0.01 A) and their byte sum. No id.
fn ecoeye(rows: &[Row]) -> Option<Decoded> {
    after_sync(rows, &[0xAA, 0x2D, 0xD4], 24).find_map(|(r, at)| {
        let b = take(r, at, 5);
        let amps = |i: usize| json!(u16::from_be_bytes([b[i], b[i + 1]]) as f64 / 100.0);
        (fits(r, at, 5) && b.iter().any(|&x| x != 0) && sum(&b[..4]) == b[4]).then(|| {
            Decoded::new("ecoeye", "-".into())
                .value("current_a", amps(2))
                .value("solar_current_a", amps(0))
        })
    })
}

/// EcoDHOME Smart Socket and MCEE Solar transmitter, FSK 250 µs: after AA AA 2D D4, id 32 | type
/// 16 | …. Socket (type 7700): subtype 16 (414B = power, LE16 watts), value 16, 0x53, byte sum.
/// Transmitter: bytes 0–8 sum + 0x35, then 55 00; type 3EB3 = power, each byte offset by 0x33.
fn ecodhome(rows: &[Row]) -> Option<Decoded> {
    after_sync(rows, &[0xAA, 0xAA, 0x2D, 0xD4], 32).find_map(|(r, at)| {
        let b = take(r, at, 12);
        if !fits(r, at, 12) {
            return None;
        }
        let d = Decoded::new("ecodhome", hex(&b[..4]));
        if b[4..6] == [0x77, 0x00] {
            (sum(&b[..11]) == b[11] && b[10] == 0x53).then(|| match b[6..8] {
                [0x41, 0x4B] => d.value("power_w", json!(u16::from_le_bytes([b[8], b[9]]))),
                _ => d,
            })
        } else {
            (sum(&b[..9]).wrapping_add(0x35) == b[9] && b[10] == 0x55 && b[11] == 0).then(
                || match b[4..6] {
                    [0x3E, 0xB3] => d.value(
                        "power_w",
                        json!(u16::from_le_bytes([
                            b[6].wrapping_sub(0x33),
                            b[7].wrapping_sub(0x33)
                        ])),
                    ),
                    _ => d,
                },
            )
        }
    })
}

/// GEO minim+, 868.29 MHz FSK 24 µs: after AA AA (or 55 55) 7B B9, id 24 | length (5 = CT sensor,
/// 42 = display) | data | CRC-16 (0x8005, init 0) over all before it. CT: apparent power 10 VA
/// steps (+5 VA if bit 6 of byte 4). Display: power 5 W steps, energy of the last 15 minutes.
fn geo_minim(rows: &[Row]) -> Option<Decoded> {
    after_sync(rows, &[0xAA, 0xAA, 0x7B, 0xB9], 32)
        .chain(after_sync(rows, &[0x55, 0x55, 0x7B, 0xB9], 32))
        .find_map(|(r, at)| {
            let n = 4 + take(r, at, 4)[3] as usize;
            let b = take(r, at, n + 2);
            if !matches!(n, 9 | 46)
                || !fits(r, at, n + 2)
                || crc16(&b[..n], 0x8005, 0) != u16::from_be_bytes([b[n], b[n + 1]])
            {
                return None;
            }
            let d = Decoded::new("geo_minim", hex(&b[..3]));
            Some(if n == 9 {
                let va =
                    10 * (b[5] as u32 | ((b[4] & 0xF) as u32) << 8) + 5 * (b[4] >> 6 & 1) as u32;
                d.value("model", json!("CT")).value("power_va", json!(va))
            } else {
                d.value("model", json!("display"))
                    .value(
                        "power_w",
                        json!(5 * (b[4] as u32 | ((b[5] & 0x7F) as u32) << 8)),
                    )
                    .value(
                        "energy_15min_wh",
                        json!(b[14] as u32 | ((b[15] & 7) as u32) << 8),
                    )
            })
        })
}

/// Marlec Solar iBoost+, 868.3 MHz FSK 20 µs: after AA AA D3 91 D3 91, length | payload | CRC-16
/// (0x8005, init 0xFFFF) over length and payload. Data frames (type 0x22 at byte 3): boost time
/// left (min) 6, tank hot 8, battery low 13, heating power (W, signed LE16) 17–18. No id.
fn marlec(rows: &[Row]) -> Option<Decoded> {
    after_sync(rows, &[0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91], 48).find_map(|(r, at)| {
        let n = take(r, at, 1)[0] as usize;
        let f = take(r, at, n + 3);
        if !(29..=105).contains(&n)
            || f[3] != 0x22
            || !fits(r, at, n + 3)
            || crc16(&f[..=n], 0x8005, 0xFFFF) != u16::from_be_bytes([f[n + 1], f[n + 2]])
        {
            return None;
        }
        Some(
            Decoded::new("marlec_iboost", "-".into())
                .value("power_w", json!(i16::from_le_bytes([f[17], f[18]])))
                .value("battery_low", json!(f[13] != 0))
                .value("tank_hot", json!(f[8] != 0))
                .value("boost_min", json!(f[6])),
        )
    })
}

// ---------------------------------------------------------------------------------------------
// 433 MHz FSK PWM (Efergy)

/// Efergy marks: 64 µs = 1, 136 µs = 0, 500 µs sync. Both tones are tried as the mark.
fn efergy_rows(p: &[u32]) -> Vec<Row> {
    [p, p.get(1..).unwrap_or_default()]
        .into_iter()
        .flat_map(|x| pwm(x, 64, 136, 500, 200))
        .collect()
}

/// Efergy e2 classic, ~433.55 MHz: 64–65 bits, 00 | id LE16 | learn, battery ok, interval |
/// current mantissa 16 | exponent | byte sum (all inverted if the first nibble is F). Current =
/// mantissa / 2^(15 − exponent).
fn efergy_e2(p: &[u32]) -> Option<Decoded> {
    efergy_rows(p)
        .iter()
        .filter(|r| (64..=65).contains(&r.len()))
        .find_map(|r| {
            let mut b = take(r, 0, 8);
            match b[0] >> 4 {
                0 => {}
                0xF => b.iter_mut().for_each(|x| *x = !*x),
                _ => return None,
            }
            let s: u32 = b[..7].iter().map(|&x| x as u32).sum();
            let exp = 15 - b[6] as i8 as i32;
            if s == 0
                || s as u8 != b[7]
                || b.iter().filter(|&&x| x == 0).count() > 5
                || !(7..=23).contains(&exp)
            {
                return None;
            }
            let amps = u16::from_be_bytes([b[4], b[5]]) as f64 / (1u32 << exp) as f64;
            Some(
                Decoded::new(
                    "efergy_e2",
                    format!("{:04X}", u16::from_le_bytes([b[1], b[2]])),
                )
                .value("current_a", json!((amps * 100.0).round() / 100.0))
                .value("battery_low", json!(b[3] & 0x40 == 0)),
            )
        })
}

/// Efergy IR optical, ~433.55 MHz: 96–100 bits, aligned to the first 0 (or F, inverted) nibble:
/// id 24 | mode (interval 30/60/90 s) | 4 zero bytes | pulse count | sample rate | CRC-16/XMODEM.
fn efergy_optical(p: &[u32]) -> Option<Decoded> {
    efergy_rows(p)
        .iter()
        .filter(|r| (96..=100).contains(&r.len()))
        .find_map(|r| {
            let skip = (0..=r.len() - 96).find(|&k| matches!(take(r, k, 1)[0] >> 4, 0 | 0xF))?;
            let mut b = take(r, skip, 12);
            if b[0] >> 4 == 0xF {
                b.iter_mut().for_each(|x| *x = !*x);
            }
            if b[8..].iter().all(|&x| x == 0)
                || crc16(&b[..10], 0x1021, 0) != u16::from_be_bytes([b[10], b[11]])
            {
                return None;
            }
            Some(
                Decoded::new("efergy_optical", hex(&b[..3]))
                    .value("pulses", json!(b[8]))
                    .value("interval_s", json!(((b[3] >> 4 & 3) + 1) as u32 * 30)),
            )
        })
}

// ---------------------------------------------------------------------------------------------
// OOK

/// ELV EM 1000, 868.35 MHz OOK PPM 500 / 1000 µs, sent three times: 18 preamble bits, nine bytes
/// LSB first each followed by a 1, and their XOR. Bytes: type, id, sequence, then little endian
/// total, current and peak counts.
fn elv_em1000(rows: &[Row]) -> Option<Decoded> {
    let ok = |r: &Row| r.len() >= 107;
    let r = rows.iter().enumerate().find_map(|(i, r)| {
        (ok(r) && rows[i + 1..].iter().any(|x| ok(x) && x[..107] == r[..107])).then_some(r)
    })?;
    let byte = |at: usize| (0..8).fold(0u8, |a, k| a | (r[at + k] as u8) << k);
    let mut dec = [0u8; 9];
    for (i, d) in dec.iter_mut().enumerate() {
        if !r[26 + 9 * i] {
            return None;
        }
        *d = byte(18 + 9 * i);
    }
    if dec.iter().fold(0, |a, x| a ^ x) != byte(99) {
        return None;
    }
    let le = |i: usize| json!(u16::from_le_bytes([dec[i], dec[i + 1]]));
    Some(
        Decoded::new("elv_em1000", dec[1].to_string())
            .value("count_total", le(3))
            .value("count_current", le(5))
            .value("count_peak", le(7)),
    )
}

/// Norgo NGE101, 433.92 MHz OOK differential Manchester 486 / 972 µs, inverted, LSB first: sync
/// FA, type bit, channel 3, id 8, then the time between meter pulses (19 bits, 1/1024 s; 55-bit
/// frames) or the pulse count (34 bits) and battery low (71-bit frames). Checks: the bytes from 1
/// XOR to FF (before inverting), and an 8-bit LFSR checksum.
fn norgo(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| matches!(r.len(), 55 | 56 | 71 | 72))
        .find_map(|r| {
            let n = r.len();
            let raw = take(r, 0, 9);
            if raw[0] != 0x05 || raw[1..=(n - 15) / 8].iter().fold(0, |a, x| a ^ x) != 0xFF {
                return None;
            }
            let inv: Row = r.iter().map(|&x| !x).collect();
            let b: Vec<u8> = take(&inv, 0, 9).iter().map(|x| x.reverse_bits()).collect();
            let d = Decoded::new(
                "norgo_nge101",
                ((b[1] >> 4) | (b[2] & 0xF) << 4).to_string(),
            )
            .channel((b[1] >> 1 & 7) + 1);
            if b[1] & 1 == 0 {
                let gap = (b[2] >> 4) as u32 | (b[3] as u32) << 4 | ((b[4] & 0x7F) as u32) << 12;
                (norgo_check(&b, 40) == b[6])
                    .then(|| d.value("pulse_interval_s", r3(gap as f64 / 1024.0)))
            } else {
                let count = (b[2] >> 4) as u64
                    | (b[3] as u64) << 4
                    | (b[4] as u64) << 12
                    | (b[5] as u64) << 20
                    | ((b[6] & 0x3F) as u64) << 28;
                (norgo_check(&b, 56) == b[8]).then(|| {
                    d.value("pulses", json!(count))
                        .value("battery_low", json!(b[6] & 0x40 != 0))
                })
            }
        })
}

/// Norgo's checksum: a 15-bit mask stepped through a fixed tap table for each data bit (last to
/// bit 8, LSB-first numbering), XORed in where the bit is 1; the result's high byte.
fn norgo_check(b: &[u8], bits: usize) -> u8 {
    const TAPS: [u16; 15] = [
        0x4880, 0, 0, 0, 0, 0, 0, 0, 0x2080, 0x4000, 0x4000, 0x4000, 0x4000, 0x4000, 0x4000,
    ];
    let (mut mask, mut chk) = (1u16, 0u16);
    for i in (8..bits).rev() {
        mask = (0..15)
            .filter(|k| mask >> k & 1 == 1)
            .fold(mask >> 1, |m, k| m ^ TAPS[k]);
        if b[i / 8] >> (i % 8) & 1 == 1 {
            chk ^= mask;
        }
    }
    (chk >> 8) as u8
}

/// OWL messages in Oregon v3 framing: after the sync 00 05 (or FF F5), or after 00 of 00 46
/// (CM180), nibbles reflected; with the number of bits the row holds from there.
fn owl_msgs(rows: &[Row]) -> impl Iterator<Item = (Vec<u8>, usize)> + '_ {
    rows.iter().flat_map(|r| {
        [([0x00, 0x05], 0), ([0xFF, 0xF5], 0), ([0x00, 0x46], 8)]
            .into_iter()
            .filter_map(move |(pat, back)| {
                let at = after(r, &pat, 16)? - back;
                Some((
                    take(r, at, 13)
                        .iter()
                        .map(|x| x.reverse_bits().rotate_left(4))
                        .collect(),
                    r.len() - at,
                ))
            })
    })
}

/// Oregon checksum: the nibble sum before nibble `idx` equals the byte at `idx`, nibbles swapped.
fn os_ok(m: &[u8], idx: usize) -> bool {
    let nib = |i: usize| (m[i / 2] >> (4 - 4 * (i % 2)) & 0xF) as u32;
    ((0..idx).map(nib).sum::<u32>() & 0xFF) == (nib(idx) | nib(idx + 1) << 4)
}

/// OWL CM160, 433.92 MHz: first byte 0x20–0x24, house code, current (A × 0.07, at 230 V), total
/// amp-seconds 44 bits (×230 V ×1.12 to the display's kWh); Oregon checksum over 22 nibbles.
fn owl_cm160(rows: &[Row]) -> Option<Decoded> {
    owl_msgs(rows).find_map(|(mut m, bits)| {
        if bits < 96 || !(0x20..=0x24).contains(&m[0]) {
            return None;
        }
        m[0] &= 0xF;
        if !os_ok(&m, 22) {
            return None;
        }
        let sw = |x: u8| x.rotate_left(4) as u64;
        let amps = sw(m[3]) | ((m[4] >> 4) as u64) << 8;
        let total = sw(m[10]) << 36
            | sw(m[9]) << 28
            | sw(m[8]) << 20
            | sw(m[7]) << 12
            | sw(m[6]) << 4
            | (m[5] & 0xF) as u64;
        Some(
            Decoded::new("owl_cm160", (m[1] & 0xF).to_string())
                .value("power_w", r1(amps as f64 * 0.07 * 230.0))
                .value("energy_kwh", r3(total as f64 * 230.0 / 3.6e6 * 1.12)),
        )
    })
}

/// OWL CM180, 433.92 MHz: first byte 0x26, Oregon checksum over 23 nibbles, then nibbles swapped:
/// sequence 4 | id 12 | battery low (byte 3 bit 0), power 12 bits (×1.00625 W), and the total Ws
/// (48 bits LE) in frames with sequence 0.
fn owl_cm180(rows: &[Row]) -> Option<Decoded> {
    owl_msgs(rows).find_map(|(mut m, bits)| {
        if bits < 100 || m[0] != 0x26 {
            return None;
        }
        m[0] = 6;
        if !os_ok(&m, 23) {
            return None;
        }
        let m: Vec<u8> = m.iter().map(|x| x.rotate_left(4)).collect();
        let w = (((m[4] as u32) << 8 | (m[3] & 0xF0) as u32) as f64 * 1.00625) as u32;
        let id = (m[2] as u16) << 8 | (m[1] & 0xF0) as u16;
        let d = Decoded::new("owl_cm180", format!("{id:04X}"))
            .value("power_w", json!(w))
            .value("battery_low", json!(m[3] & 1 == 1));
        let total = m[5..11].iter().rev().fold(0u64, |a, &x| a << 8 | x as u64);
        Some(if m[1] & 0xF == 0 && total != 0 {
            d.value("energy_kwh", r3(total as f64 / 3.6e6))
        } else {
            d
        })
    })
}

/// Revolt NC-5462, 433.92 MHz OOK PWM (180 µs mark = 0, 320 µs = 1, after a 10 ms sync): 104 bits
/// = register flag + id 15 | voltage V | current 0.01 A | frequency Hz | power 0.1 W | power factor
/// 0.01 | energy 0.01 kWh | byte sum | unknown.
fn revolt(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 104).find_map(|r| {
        let b: Vec<u8> = take(r, 0, 13).iter().map(|x| !x).collect();
        let s: u32 = b[..11].iter().map(|&x| x as u32).sum();
        if s == 0 || s as u8 != b[11] {
            return None;
        }
        let be = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
        Some(
            Decoded::new("revolt", format!("{:04X}", be(0) & 0x7FFF))
                .value("voltage_v", json!(b[2]))
                .value("current_a", json!(be(3) as f64 / 100.0))
                .value("frequency_hz", json!(b[5]))
                .value("power_w", json!(be(6) as f64 / 10.0))
                .value("power_factor", json!(b[8] as f64 / 100.0))
                .value("energy_kwh", json!(be(9) as f64 / 100.0)),
        )
    })
}

/// Revolt ZX-7717, 433.92 MHz OOK Manchester 310 µs: after 0x2A, bytes bit-reversed, little
/// endian: length (13/17 power, 14/18 energy; 17/18 after a cold start) | id 16 | … | byte sum.
/// Power: current mA, voltage 0.1 V, power 0.1 W; energy: 24 bits in 0.01 kWh.
fn revolt_zx7717(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (120..=176).contains(&r.len()))
        .find_map(|r| {
            let at = after(r, &[0x2A], 8).filter(|&a| a <= 16)?;
            let b: Vec<u8> = take(r, at, (r.len() - at) / 8)
                .iter()
                .map(|x| x.reverse_bits())
                .collect();
            let l = *b.first()? as usize;
            if !matches!(l, 13 | 14 | 17 | 18) || b.len() <= l || sum(&b[..l]) != b[l] {
                return None;
            }
            let le = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as f64;
            let d = Decoded::new("revolt_zx7717", format!("{:04X}", le(1) as u16));
            Some(match l {
                13 | 17 => {
                    let o = if l == 13 { 7 } else { 11 };
                    d.value("current_a", json!(le(o) / 1000.0))
                        .value("voltage_v", json!(le(o + 2) / 10.0))
                        .value("power_w", json!(le(o + 4) / 10.0))
                }
                _ => {
                    let o = if l == 14 { 6 } else { 10 };
                    d.value(
                        "energy_kwh",
                        json!((le(o) + b[o + 2] as f64 * 65536.0) / 100.0),
                    )
                }
            })
        })
}

/// ELV ESA 1000/2000 and Gira EHZ, 868 MHz OOK Manchester 260 µs: 160 or 176 bits, the first 16
/// skipped. Whitened with a chain that is the same for every device: byte i XOR (0x89, then the
/// previous sent byte + 0x24), the last data byte XOR 0xFF. Check: the final 16 bits minus the
/// sum of the sent data bytes is F00F (ESA) or EE11 (Gira). ESA: sequence, id 16, type, total
/// impulses 32 (bytes 5–8), impulses per kWh (bytes 14–15, XOR byte 1). Gira: sequence, id 16,
/// status 16, power W (6–7), total impulses 24 (8–10), impulses per kWh (16, 17 XOR byte 1).
fn esa(rows: &[Row], gira: bool) -> Option<Decoded> {
    rows.iter()
        .filter(|r| matches!(r.len(), 160 | 176))
        .find_map(|r| {
            let mut b = take(r, 16, r.len() / 8 - 2);
            let n = b.len() - 2;
            let sent: u16 = b[..n].iter().map(|&x| x as u16).sum();
            let mut salt = 0x89u8;
            for x in &mut b[..n - 1] {
                (*x, salt) = (*x ^ salt, x.wrapping_add(0x24));
            }
            b[n - 1] ^= 0xFF;
            let check = u16::from_be_bytes([b[n], b[n + 1]]).wrapping_sub(sent);
            let be = |i: usize, k: usize| b[i..i + k].iter().fold(0u32, |a, &x| a << 8 | x as u32);
            let (proto, total, per_kwh) = match (check, gira) {
                (0xF00F, false) => ("elv_esa", be(5, 4), be(14, 2) ^ b[1] as u32),
                (0xEE11, true) if n >= 18 => (
                    "gira_ehz",
                    be(8, 3),
                    (b[16] as u32) << 8 | (b[17] ^ b[1]) as u32,
                ),
                _ => return None,
            };
            let d = Decoded::new(proto, format!("{:04X}", be(1, 2)));
            let d = if per_kwh > 0 {
                d.value("energy_kwh", r3(total as f64 / per_kwh as f64))
            } else {
                d
            };
            Some(if gira {
                d.value("power_w", json!(be(6, 2)))
            } else {
                d.value("impulses", json!(total))
            })
        })
}

/// Clipsal CMR113 Cent-a-meter, 433.92 MHz OOK: every mark and gap is a bit (≈480 µs = 1,
/// ≈976 µs = 0), 350–450 of them starting B0 00 00. Then 00 repeats the last bit and 011 toggles
/// it: an 83-bit message sent twice (2 bits apart), both copies equal. Three currents, 10 bits LSB
/// first at bit 36 + 10 i, in 0.1 A. No id.
fn clipsal_cmr113(p: &[u32]) -> Option<Decoded> {
    let mut rows = vec![Row::new()];
    for &w in p {
        match w {
            _ if w.abs_diff(480) < 200 => rows.last_mut().unwrap().push(true),
            _ if w.abs_diff(976) < 200 => rows.last_mut().unwrap().push(false),
            _ => rows.push(Row::new()),
        }
    }
    rows.iter()
        .filter(|r| (350..=450).contains(&r.len()) && take(r, 0, 3) == [0xB0, 0, 0])
        .find_map(|r| {
            let (mut out, mut bit, mut i) = (Row::new(), false, 1);
            while i + 3 < r.len() {
                match (r[i], r[i + 1], r[i + 2]) {
                    (false, false, _) => i += 2,
                    (false, true, true) => (i, bit) = (i + 3, !bit),
                    _ => return None,
                }
                out.push(bit);
            }
            if out.len() < 168 || out[..83] != out[85..168] {
                return None;
            }
            let amps = |k: usize| {
                json!(
                    (0..10).fold(0u32, |a, j| a | (out[36 + 10 * k + j] as u32) << j) as f64 / 10.0
                )
            };
            Some(
                Decoded::new("clipsal_cmr113", "-".into())
                    .value("current_a", amps(0))
                    .value("current2_a", amps(1))
                    .value("current3_a", amps(2)),
            )
        })
}

/// RFXMeter / RFXPower, 433.92 MHz OOK PPM (500 µs gap = 0, 1500 µs = 1) after a 9 ms mark and
/// 4 ms gap: address, address with the high nibble inverted, counter (bytes 4, 2, 3), type nibble
/// and a nibble sum to F. Type 0 carries the count (RFXPower: Wh); others are setup messages.
fn rfxmeter(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 48).find_map(|r| {
        let b = take(r, 0, 6);
        if b[1] != b[0] ^ 0xF0 || nibble_sum(&b) & 0xF != 0xF {
            return None;
        }
        let d = Decoded::new("rfxmeter", format!("{:02X}", b[0]));
        Some(match b[5] >> 4 {
            0 => d.value(
                "count",
                json!((b[4] as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32),
            ),
            1 => d.cmd("interval"),
            2 => d.cmd("calibration"),
            3 => d.cmd("address"),
            0xF => d.cmd("identify"),
            _ => d.cmd("setup"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weather::tests::row;

    fn val(d: &Decoded, k: &str) -> Value {
        d.values.get(k).cloned().unwrap_or(Value::Null)
    }

    fn bits(b: &[u8]) -> Row {
        b.iter()
            .flat_map(|x| (0..8).rev().map(move |i| x >> i & 1 == 1))
            .collect()
    }

    /// Through the router, as the channel does.
    fn route(p: &[u32]) -> Option<Decoded> {
        crate::decoders::route(p, &[], &crate::tpms::Key::new())
    }

    /// An FSK NRZ burst at `t` µs a bit (a leading 1 makes the first run a mark).
    fn fsk(l: &[bool], t: f64) -> Vec<u32> {
        let l: Row = [true]
            .iter()
            .chain(l)
            .copied()
            .chain([false, true])
            .collect();
        // Edges on whole µs, as the front end gives them.
        let mut at = 0;
        let mut p: Vec<u32> = l
            .chunk_by(|a, b| a == b)
            .map(|r| {
                let w = ((at + r.len()) as f64 * t).round() - (at as f64 * t).round();
                at += r.len();
                w as u32
            })
            .collect();
        p.push((20.0 * t) as u32);
        p
    }

    fn fsk_frame(pre: &[u8], frame: &[u8], t: f64) -> Vec<u32> {
        fsk(&bits(&[pre, frame].concat()), t)
    }

    fn values(d: &Decoded, keys: &[&str]) -> Vec<Value> {
        keys.iter().map(|k| val(d, k)).collect()
    }

    #[test]
    fn ec3k_example() {
        // Id bb9b, 90.2 W, 754.518 kWh, peak 186.5 W.
        let h = "d4018c7e67bf2e4b15f2b3b404fc2bdace27e30ba759a5be0edcbff0f5e2b070f59d89ec5459cef2a6cddb6adf8c4e487546309633d08e4a092fba1d16749519e5de63c5c0";
        let r = row(h, 550);
        let d = route(&fsk(&r, 50.0)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("voltcraft_ec3k", "BB9B"));
        assert_eq!(
            values(&d, &["power_w", "energy_kwh", "power_max_w"]),
            [json!(90.2), json!(754.518), json!(186.5)]
        );
        let mut bad = r;
        bad[300] = !bad[300];
        assert!(ec3k(&[bad]).is_none());
    }

    fn manchester(b: &[u8]) -> Row {
        bits(b).iter().flat_map(|&x| [!x, x]).collect()
    }

    #[test]
    fn currentcost_frames() {
        let mut l = bits(&[0xCC, 0xCC, 0xCC, 0xCE, 0x91, 0x5D])[..45].to_vec();
        l.extend(manchester(&[
            0x01, 0x23, 0x81, 0x2C, 0x00, 0x00, 0x80, 0x05,
        ]));
        let d = route(&fsk(&l, 250.0)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "model")),
            ("currentcost", "291", json!("TX"))
        );
        assert_eq!(
            values(&d, &["power_w", "power2_w", "power3_w"]),
            [json!(300), Value::Null, json!(5)]
        );
        // EnviR gas counter.
        let mut l = bits(&[0x55, 0x55, 0x55, 0x55, 0xA4, 0x57])[..47].to_vec();
        l.extend(manchester(&[
            0x40, 0x07, 0x00, 0x03, 0x00, 0x01, 0x00, 0x10,
        ]));
        let d = currentcost(&[l.clone()]).unwrap();
        assert_eq!(
            values(&d, &["model", "meter", "pulses"]),
            [json!("EnviR"), json!("gas"), json!(65552)]
        );
        l[100] = l[99]; // broken Manchester: too few bits
        assert!(currentcost(&[l]).is_none());
    }

    /// Efergy FSK PWM marks (64 µs = 1, 136 µs = 0) after a 500 µs sync.
    fn efergy_frame(l: &[bool]) -> Vec<u32> {
        let mut p = vec![500, 100];
        p.extend(l.iter().flat_map(|&b| [if b { 64 } else { 136 }, 100]));
        *p.last_mut().unwrap() = 2000;
        p
    }

    #[test]
    fn efergy_e2_examples() {
        for (h, amps) in [("0cc055604a41030f8", 4.64), ("0cc055605c9408798", 185.16)] {
            let p = efergy_frame(&row(h, 65));
            let d = route(&p).unwrap();
            assert_eq!((d.protocol, d.id.as_str()), ("efergy_e2", "55C0"));
            assert_eq!(
                values(&d, &["current_a", "battery_low"]),
                [json!(amps), json!(false)]
            );
            // The other tone as the mark.
            assert!(efergy_e2(&[&[300][..], &p].concat()).is_some());
        }
        assert!(efergy_e2(&efergy_frame(&row("0cc055604a41030e8", 65))).is_none());
    }

    #[test]
    fn efergy_optical_frame() {
        let mut b = vec![0x0A, 0x0B, 0x0C, 0x50, 0, 0, 0, 0, 12, 15];
        b.extend(crc16(&b, 0x1021, 0).to_be_bytes());
        let d = route(&efergy_frame(&bits(&b))).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("efergy_optical", "0A0B0C"));
        assert_eq!(
            values(&d, &["pulses", "interval_s"]),
            [json!(12), json!(60)]
        );
        b[11] ^= 1;
        assert!(efergy_optical(&efergy_frame(&bits(&b))).is_none());
    }

    fn em1000_row(dec: &[u8; 9], chk: u8) -> Row {
        let lsb = |x: u8| (0..8).map(move |k| x >> k & 1 == 1);
        let mut r = vec![false; 17];
        r.push(true);
        for &x in dec {
            r.extend(lsb(x));
            r.push(true);
        }
        r.extend(lsb(chk));
        r
    }

    #[test]
    fn elv_em1000_frame() {
        let dec = [1, 0x2A, 7, 0x34, 0x12, 0x10, 0, 0x20, 0];
        let r = em1000_row(&dec, dec.iter().fold(0, |a, x| a ^ x));
        // PPM: 400 µs marks, gaps 500 = 0, 1000 = 1; three copies 7 ms apart.
        let copy: Vec<u32> = r
            .iter()
            .flat_map(|&b| [400, if b { 1000 } else { 500 }])
            .collect();
        let mut p: Vec<u32> = (0..3)
            .flat_map(|_| copy.iter().copied().chain([400, 7000]))
            .collect();
        *p.last_mut().unwrap() = 20_000;
        let d = route(&p).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("elv_em1000", "42"));
        assert_eq!(
            values(&d, &["count_total", "count_current", "count_peak"]),
            [json!(0x1234), json!(0x10), json!(0x20)]
        );
        let bad = em1000_row(&dec, 0);
        assert!(elv_em1000(&[bad.clone(), bad]).is_none());
        assert!(elv_em1000(&[r]).is_none());
    }

    #[test]
    fn emontx_frame() {
        let mut b = vec![0x2D, 0xD2, 0x05, 0x1A];
        for w in [250i16, -100, 0, 0, 24012, 215, 3000, 3000, 3000, 3000, 3000] {
            b.extend(w.to_le_bytes());
        }
        b.extend(12345u32.to_le_bytes());
        b.extend(crc16_lsb(&b[1..], 0xA001, 0xFFFF).to_le_bytes());
        b.push(0xAA);
        let d = route(&fsk_frame(&[0xAA, 0xAA, 0xAA], &b, 20.3)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("emontx", "05"));
        assert_eq!(
            values(
                &d,
                &[
                    "power_w",
                    "power2_w",
                    "voltage_v",
                    "temperature_c",
                    "temperature2_c",
                    "pulses"
                ]
            ),
            [
                json!(250),
                json!(-100),
                json!(240.12),
                json!(21.5),
                Value::Null,
                json!(12345)
            ]
        );
        b[10] ^= 1;
        assert!(emontx(&[bits(&b)]).is_none());
    }

    #[test]
    fn esic_emt7110_frame() {
        let mut b = vec![
            0x01, 0x02, 0x03, 0x04, 0x41, 0x90, 0x03, 0x66, 0xCC, 0x04, 0xD2,
        ];
        b.push(0u8.wrapping_sub(sum(&b)));
        let d = route(&fsk_frame(&[0xAA, 0xAA, 0x2D, 0xD4], &b, 104.0)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("esic_emt7110", "01020304"));
        assert_eq!(
            values(&d, &["power_w", "current_a", "voltage_v", "energy_kwh"]),
            [json!(200.0), json!(0.87), json!(230.0), json!(12.34)]
        );
        b[11] ^= 1;
        assert!(esic_emt7110(&[bits(&[&[0xAA, 0x2D, 0xD4][..], &b].concat())]).is_none());
    }

    /// Differential Manchester durations: 1 = two half bits, 0 = one full bit.
    fn dmc_train(r: &[bool]) -> Vec<u32> {
        let mut p: Vec<u32> = r
            .iter()
            .flat_map(|&b| if b { vec![486, 486] } else { vec![972] })
            .collect();
        p.push(5000);
        p
    }

    #[test]
    fn norgo_examples() {
        // The two example frames (bits as sent after inverting), sent inverted.
        let f55 = "1111 1010 0000 1101 1010 1000 0000 1000 0000 0000 1010 1101 1010 000";
        let f71 = "1111 1010 1000 1101 1010 0001 0010 0001 1101 1111 1100 0000 0000 0000 0001 0010 1101 111";
        let air = |s: &str| -> Row {
            s.chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| c == '0')
                .collect()
        };
        let d = route(&dmc_train(&air(f55))).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("norgo_nge101", "91", Some("1"))
        );
        assert_eq!(val(&d, "pulse_interval_s"), json!(0.251));
        let d = norgo(&dmc(&dmc_train(&air(f71)), 486, 972, 120, 2100)).unwrap();
        assert_eq!(
            values(&d, &["pulses", "battery_low"]),
            [json!(4175944), json!(false)]
        );
        let mut bad = air(f71);
        bad[66] = !bad[66];
        assert!(norgo(&[bad]).is_none());
    }

    /// An OWL frame as sent: `pre`, then `m` with its nibbles reflected.
    fn owl_row(pre: &[u8], m: &[u8]) -> Row {
        bits(
            &[
                pre,
                &m.iter()
                    .map(|x| x.reverse_bits().rotate_left(4))
                    .collect::<Vec<_>>(),
            ]
            .concat(),
        )
    }

    fn os_sum(m: &[u8], nibbles: usize) -> u32 {
        (0..nibbles)
            .map(|i| (m[i / 2] >> (4 - 4 * (i % 2)) & 0xF) as u32)
            .sum::<u32>()
            & 0xFF
    }

    #[test]
    fn owl_cm160_frame() {
        let mut m = vec![
            0x01, 0x03, 0x00, 0x32, 0x10, 0x00, 0x00, 0x10, 0, 0, 0, 0, 0,
        ];
        let s = os_sum(&m, 22) as u8;
        m[11] = s.rotate_left(4);
        m[0] = 0x21;
        let r = owl_row(&[0, 0, 0, 0x05], &m);
        let d = owl_cm160(std::slice::from_ref(&r)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("owl_cm160", "3"));
        assert_eq!(
            values(&d, &["power_w", "energy_kwh"]),
            [json!(4685.1), json!(0.293)]
        );
        m[11] ^= 1;
        assert!(owl_cm160(&[owl_row(&[0, 0, 0, 0x05], &m)]).is_none());
    }

    #[test]
    fn owl_cm180_frame() {
        // After the nibble swap: seq 0, id AB1, battery ok, power 0x025 << 4, 1 kWh (3.6 MWs).
        let f: [u8; 13] = [
            0x06, 0x10, 0xAB, 0x50, 0x02, 0x80, 0xEE, 0x36, 0, 0, 0, 0, 0,
        ];
        let mut m: Vec<u8> = f.iter().map(|x| x.rotate_left(4)).collect();
        m[0] = 0x06;
        let s = os_sum(&m, 23);
        m[11] = (m[11] & 0xF0) | (s & 0xF) as u8;
        m[12] = (s & 0xF0) as u8;
        m[0] = 0x26;
        let d = owl_cm180(&[owl_row(&[0, 0, 0], &m)]).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("owl_cm180", "AB10"));
        assert_eq!(
            values(&d, &["power_w", "battery_low", "energy_kwh"]),
            [json!(595), json!(false), json!(1.0)]
        );
        m[12] ^= 0x10;
        assert!(owl_cm180(&[owl_row(&[0, 0, 0], &m)]).is_none());
    }

    #[test]
    fn revolt_frame() {
        let mut b = vec![0x12, 0x34, 230, 0, 125, 50, 0x0B, 0x3B, 95, 0x04, 0xD2];
        b.extend([sum(&b), 0]);
        let train = |b: &[u8]| -> Vec<u32> {
            let mut p = vec![10_000, 280];
            p.extend(
                bits(b)
                    .iter()
                    .flat_map(|&x| [if x { 320 } else { 180 }, 160]),
            );
            *p.last_mut().unwrap() = 20_000;
            p
        };
        let d = route(&train(&b)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("revolt", "1234"));
        assert_eq!(
            values(
                &d,
                &[
                    "voltage_v",
                    "current_a",
                    "frequency_hz",
                    "power_w",
                    "power_factor",
                    "energy_kwh"
                ]
            ),
            [
                json!(230),
                json!(1.25),
                json!(50),
                json!(287.5),
                json!(0.95),
                json!(12.34)
            ]
        );
        b[11] ^= 1;
        assert!(revolt(&pwm(&train(&b), 200, 320, 10024, 272)).is_none());
    }

    #[test]
    fn revolt_zx7717_examples() {
        let d = revolt_zx7717(&[row("2ab0abe05a15603a7d007b104f00c7", 120)]).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("revolt_zx7717", "07D5"));
        assert_eq!(
            values(&d, &["current_a", "voltage_v", "power_w"]),
            [json!(0.19), json!(227.0), json!(24.2)]
        );
        let d = revolt_zx7717(&[row("2a70abe05a05e08000001c80000000a4", 128)]).unwrap();
        assert_eq!(val(&d, "energy_kwh"), json!(0.01));
        assert!(revolt_zx7717(&[row("2ab0abe05a15603a7d007b104f00c6", 120)]).is_none());
    }

    #[test]
    fn clipsal_cmr113_frame() {
        let mut msg = vec![true; 11];
        msg.extend((0..72).map(|i| i % 7 == 0));
        for (k, a) in [123u32, 0, 1023].into_iter().enumerate() {
            for j in 0..10 {
                msg[36 + 10 * k + j] = a >> j & 1 == 1;
            }
        }
        let mut out = msg.clone();
        out.extend([false, false]);
        out.extend(&msg);
        out.extend([true; 4]);
        // Raw: a first bit, then 00 = same, 011 = toggle.
        let encode = |out: &[bool]| -> Vec<u32> {
            let (mut raw, mut last) = (vec![true], false);
            for &b in out {
                raw.extend(if b == last {
                    &[false, false][..]
                } else {
                    &[false, true, true][..]
                });
                last = b;
            }
            let mut p: Vec<u32> = raw.iter().map(|&b| if b { 480 } else { 976 }).collect();
            p.push(5000);
            p
        };
        let d = route(&encode(&out)).unwrap();
        assert_eq!(d.protocol, "clipsal_cmr113");
        assert_eq!(
            values(&d, &["current_a", "current2_a", "current3_a"]),
            [json!(12.3), json!(0.0), json!(102.3)]
        );
        out[100] = !out[100];
        assert!(clipsal_cmr113(&encode(&out)).is_none());
    }

    #[test]
    fn ecoeye_frame() {
        // Serial output "0129,0031": used 1.29 A, solar 0.31 A.
        let b = [0x00, 0x1F, 0x00, 0x81, 0xA0];
        let d = route(&fsk_frame(&[0xAA, 0xAA, 0x2D, 0xD4], &b, 200.0)).unwrap();
        assert_eq!(d.protocol, "ecoeye");
        assert_eq!(
            values(&d, &["current_a", "solar_current_a"]),
            [json!(1.29), json!(0.31)]
        );
        assert!(ecoeye(&[bits(&[0xAA, 0x2D, 0xD4, 0x00, 0x1F, 0x00, 0x81, 0xA1])]).is_none());
    }

    #[test]
    fn ecodhome_examples() {
        let d = route(&fsk(
            &row("aaaaaa2dd48c74d4b93eb322384451550000", 144),
            250.0,
        ))
        .unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "power_w")),
            ("ecodhome", "8C74D4B9", json!(1519))
        );
        let d = ecodhome(&[row("55a8aaaaaa2dd452315c6a7700565a7f005342", 154)]).unwrap();
        assert_eq!(
            (d.id.as_str(), val(&d, "power_w")),
            ("52315C6A", Value::Null)
        );
        assert!(ecodhome(&[row("55a8aaaaaa2dd452315c6a7700565a7f005343", 154)]).is_none());
    }

    #[test]
    fn geo_minim_frame() {
        let mut b = vec![0x3F, 0x06, 0x29, 0x05, 0x42, 0x10, 0x00, 0x00, 0x10];
        b.extend(crc16(&b, 0x8005, 0).to_be_bytes());
        let d = route(&fsk_frame(&[0xAA, 0xAA, 0xAA, 0x7B, 0xB9], &b, 24.0)).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("geo_minim", "3F0629"));
        assert_eq!(
            values(&d, &["model", "power_va"]),
            [json!("CT"), json!(5285)]
        );
        b[5] ^= 1;
        assert!(geo_minim(&[bits(&[&[0xAA, 0xAA, 0x7B, 0xB9][..], &b].concat())]).is_none());
    }

    #[test]
    fn marlec_frame() {
        // Busy payload bytes: the line slicer caps runs at 64 bits.
        let mut f: Vec<u8> = (0..38).map(|i| 0x5A ^ i).collect();
        f[0] = 37;
        f[13] = 0;
        f[3] = 0x22;
        f[6] = 15;
        f[8] = 1;
        f[17..19].copy_from_slice(&1500i16.to_le_bytes());
        f.extend(crc16(&f, 0x8005, 0xFFFF).to_be_bytes());
        let d = route(&fsk_frame(
            &[0xAA, 0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91],
            &f,
            20.0,
        ))
        .unwrap();
        assert_eq!(d.protocol, "marlec_iboost");
        assert_eq!(
            values(&d, &["power_w", "battery_low", "tank_hot", "boost_min"]),
            [json!(1500), json!(false), json!(true), json!(15)]
        );
        f[20] ^= 1;
        assert!(
            marlec(&[bits(
                &[&[0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91][..], &f].concat()
            )])
            .is_none()
        );
    }

    #[test]
    fn rfxmeter_frame() {
        let mut b = [0x5A, 0xAA, 0x12, 0x34, 0x01, 0x00];
        b[5] = (0xF - nibble_sum(&b) as u8 % 16) & 0xF;
        let train = |b: &[u8]| -> Vec<u32> {
            let mut p = vec![9000, 4000];
            p.extend(
                bits(b)
                    .iter()
                    .flat_map(|&x| [500, if x { 1500 } else { 500 }]),
            );
            p.extend([500, 40_000]);
            p
        };
        let d = route(&train(&b)).unwrap();
        assert_eq!(
            (d.protocol, d.id.as_str(), val(&d, "count")),
            ("rfxmeter", "5A", json!(0x011234))
        );
        b[3] ^= 1;
        assert!(rfxmeter(&ppm(&train(&b), 500, 1500)).is_none());
    }

    /// An ESA / Gira frame as sent: two skipped bytes, the data whitened, the check word.
    fn esa_row(data: &[u8], magic: u16) -> Row {
        let mut sent = Vec::new();
        let mut salt = 0x89u8;
        for &x in &data[..data.len() - 1] {
            sent.push(x ^ salt);
            salt = sent.last().unwrap().wrapping_add(0x24);
        }
        sent.push(data[data.len() - 1] ^ 0xFF);
        let sum: u16 = sent.iter().map(|&x| x as u16).sum();
        sent.extend(sum.wrapping_add(magic).to_be_bytes());
        bits(&[&[0x55, 0x55][..], &sent].concat())
    }

    /// Manchester (1 = high then low), 260 µs half bits, from the first rising edge (a leading 0
    /// is the slicer's implied 0).
    fn mc_train(r: &[bool]) -> Vec<u32> {
        let levels: Vec<bool> = r
            .iter()
            .flat_map(|&x| [x, !x])
            .skip_while(|&l| !l)
            .collect();
        let mut p: Vec<u32> = levels
            .chunk_by(|a, b| a == b)
            .map(|c| c.len() as u32 * 260)
            .collect();
        if p.len() % 2 == 1 {
            p.push(0);
        }
        *p.last_mut().unwrap() = 10_000;
        p
    }

    #[test]
    fn esa_and_gira_frames() {
        // ESA: id 1234, 50 000 impulses total, 10 000 impulses per kWh.
        let mut e = [
            0x05, 0x12, 0x34, 0x01, 0, 0, 0, 0xC3, 0x50, 0, 0x10, 0, 0, 0, 0x27, 0x10,
        ];
        e[15] ^= e[1];
        let d = route(&mc_train(&esa_row(&e, 0xF00F))).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("elv_esa", "1234"));
        assert_eq!(
            values(&d, &["energy_kwh", "impulses"]),
            [json!(5.0), json!(50000)]
        );
        assert!(esa(&[esa_row(&e, 0xF00E)], false).is_none());
        // Gira: id ABCD, 1500 W, 2000 impulses total, 1000 per kWh.
        let mut g = [
            0x01, 0xAB, 0xCD, 0xCC, 0x1E, 0x04, 0x05, 0xDC, 0, 0x07, 0xD0, 0, 1, 0, 0, 0, 0x03,
            0xE8,
        ];
        g[17] ^= g[1];
        let d = route(&mc_train(&esa_row(&g, 0xEE11))).unwrap();
        assert_eq!((d.protocol, d.id.as_str()), ("gira_ehz", "ABCD"));
        assert_eq!(
            values(&d, &["power_w", "energy_kwh"]),
            [json!(1500), json!(2.0)]
        );
        assert!(esa(&[esa_row(&g, 0xF00F)], true).is_none());
    }
}
