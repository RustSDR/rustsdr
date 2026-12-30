//! Transmitter side of all three modes, for tests and the demo radio. Frequency tracks are in Hz
//! around the signal's centre at `rate` samples per second; `true` bits are the higher tone.

use crate::code::{self, ALPHA, BETA, RQ};
use crate::dsc::PHASING_DX;

/// Sends each element of `(higher tone?, length in bits)` at `baud`, ±`shift`/2.
fn track(
    elements: impl IntoIterator<Item = (bool, f64)>,
    baud: f64,
    shift: f64,
    rate: f64,
) -> Vec<f32> {
    let (mut out, mut t) = (Vec::new(), 0.0);
    for (hi, bits) in elements {
        t += bits * rate / baud;
        let f = if hi { shift / 2.0 } else { -shift / 2.0 } as f32;
        out.extend(std::iter::repeat_n(f, t as usize - out.len()));
    }
    out
}

/// Synchronous NRZ 2-FSK.
pub fn fsk(bits: &[bool], baud: f64, shift: f64, rate: f64) -> Vec<f32> {
    track(bits.iter().map(|&b| (b, 1.0)), baud, shift, rate)
}

/// RTTY: start bit, 5 ITA2 bits, 1.5 stop bits per character; 0.3 s of mark before and after.
/// Mark is the higher tone unless `inverted`. The receiver is assumed to unshift on space.
pub fn rtty(text: &str, baud: f64, shift: f64, inverted: bool, rate: f64) -> Vec<f32> {
    let idle = 0.3 * baud;
    let mut el = vec![(true, idle)];
    for c in code::encode(text, true) {
        el.push((false, 1.0));
        el.extend((0..5).map(|k| (c >> k & 1 == 1, 1.0)));
        el.push((true, 1.5));
    }
    el.push((true, idle));
    track(
        el.into_iter().map(|(m, n)| (m != inverted, n)),
        baud,
        shift,
        rate,
    )
}

/// A NAVTEX message as M.540 lays it out: `ZCZC B1B2B3B4`, the text, `NNNN`.
pub fn navtex_message(station: char, subject: char, number: u8, text: &str) -> String {
    format!("ZCZC {station}{subject}{number:02}\n{text}\nNNNN\n")
}

/// SITOR-B (FEC mode B) 7-unit signals in transmission order: `phasing` pairs of phasing
/// signals (2 in DX, 1 in RX), the text with each character in DX and again in RX four
/// characters later, and three α in DX to end the emission.
pub fn sitor_b(text: &str, phasing: usize) -> Vec<u8> {
    fec_b(code::encode(text, false).into_iter().map(code::to_476).collect(), phasing, false)
}

/// Selective SITOR-B (SELFEC, M.625 § 4.5): `phasing` pairs of phasing signals, the call (the
/// identification signals `ids` and β, six times), a line feed and the text, everything after
/// the phasing inverted (3 B : 4 Y).
pub fn sitor_b_selective(ids: &str, text: &str, phasing: usize) -> Vec<u8> {
    let call: Vec<u8> = code::encode(ids, false)[1..].iter().map(|&c| code::to_476(c)).chain([BETA]).collect();
    let text = code::encode(&format!("\n{text}"), false).into_iter().map(code::to_476);
    fec_b(call.repeat(6).into_iter().chain(text).collect(), phasing, true)
}

/// Phasing, then `chars` and three α (inverted when `inverted`), each in DX and in RX.
fn fec_b(chars: Vec<u8>, phasing: usize, inverted: bool) -> Vec<u8> {
    let chars: Vec<u8> = chars.into_iter().chain([ALPHA; 3]).map(|x| if inverted { !x & 0x7F } else { x }).collect();
    let dx: Vec<u8> = std::iter::repeat_n(RQ, phasing).chain(chars.iter().copied()).collect();
    let rx: Vec<u8> = std::iter::repeat_n(ALPHA, phasing + 2)
        .chain(chars[..chars.len() - 3].iter().copied())
        .collect();
    interleave(&dx, &rx)
}

fn interleave(dx: &[u8], rx: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, &d) in dx.iter().enumerate() {
        out.push(d);
        out.extend(rx.get(k));
    }
    out
}

/// 7-unit signals as bits, first element first (`true` = B = the higher frequency).
pub fn sitor_bits(signals: &[u8]) -> Vec<bool> {
    signals
        .iter()
        .flat_map(|&s| (0..7).map(move |k| s >> k & 1 == 1))
        .collect()
}

/// The 5 two-digit symbols of a 9-digit MMSI (a tenth digit 0 is appended).
pub fn mmsi(id: u32) -> [u8; 5] {
    digits(id as u64 * 10)
}

/// 10 decimal digits as 5 symbols, most significant pair first.
fn digits(v: u64) -> [u8; 5] {
    std::array::from_fn(|k| (v / 100u64.pow(4 - k as u32) % 100) as u8)
}

/// Quadrant digit, latitude ddmm and longitude dddmm, as M.493 codes positions.
pub fn position(lat: f64, lon: f64) -> [u8; 5] {
    let q = match (lat >= 0.0, lon >= 0.0) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 3,
    };
    let dm = |v: f64| {
        let m = (v.abs() * 60.0).round() as u64;
        m / 60 * 100 + m % 60
    };
    digits(q * 1_000_000_000 + dm(lat) * 100_000 + dm(lon))
}

/// A routine (or `category`) individual call proposing VHF `channel`; acknowledgement requested.
pub fn individual(from: u32, to: u32, category: u8, telecommand: u8, channel: u16) -> Vec<u8> {
    let mut m = vec![120];
    m.extend(mmsi(to));
    m.push(category);
    m.extend(mmsi(from));
    m.extend([
        telecommand,
        126,
        90,
        (channel / 100) as u8,
        (channel % 100) as u8,
    ]);
    m.extend([126; 3]);
    m.push(117);
    m
}

/// A distress alert: nature of distress, position, time (hhmm UTC), telephony follow-up.
pub fn distress(from: u32, nature: u8, lat: f64, lon: f64, hhmm: u16) -> Vec<u8> {
    let mut m = vec![112];
    m.extend(mmsi(from));
    m.push(nature);
    m.extend(position(lat, lon));
    m.extend([(hhmm / 100) as u8, (hhmm % 100) as u8, 100, 127]);
    m
}

/// The error-check character: even parity over the message (format specifier once, EOS once).
pub fn ecc(msg: &[u8]) -> u8 {
    msg.iter().fold(0, |a, s| a ^ s)
}

/// DSC symbols in transmission order for `msg` (format specifier … EOS, each once): phasing
/// (6 DX, RX 111…104), the format specifier twice, the rest, the ECC, two more EOS in DX, each
/// symbol also in RX four symbols later.
pub fn dsc_sequence(msg: &[u8]) -> Vec<u8> {
    let eos = *msg.last().unwrap_or(&127);
    let mut data = vec![msg[0]];
    data.extend(msg);
    data.push(ecc(msg));
    let rx: Vec<u8> = (104..=111u8).rev().chain(data.iter().copied()).collect();
    data.extend([eos, eos]);
    let dx: Vec<u8> = std::iter::repeat_n(PHASING_DX, 6).chain(data).collect();
    interleave(&dx, &rx)
}

/// A symbol's 10 bits in transmission order (`true` = Y = 1): 7 information bits LSB first,
/// then the count of B (0) information bits, MSB first.
pub fn dsc_symbol_bits(sym: u8) -> [bool; 10] {
    let zeros = 7 - (sym & 0x7F).count_ones();
    std::array::from_fn(|k| {
        if k < 7 {
            sym >> k & 1 == 1
        } else {
            zeros >> (9 - k) & 1 == 1
        }
    })
}

/// A whole call as tones (`true` = higher = B = 0): `dot` bits of dot pattern, then the sequence.
pub fn dsc_bits(msg: &[u8], dot: usize) -> Vec<bool> {
    (0..dot)
        .map(|k| k % 2 == 0)
        .chain(
            dsc_sequence(msg)
                .into_iter()
                .flat_map(|s| dsc_symbol_bits(s).map(|y| !y)),
        )
        .collect()
}

/// VHF DSC audio: continuous-phase 1300/2100 Hz at 1200 Bd, amplitude 1 (`true` = 2100 Hz).
pub fn dsc_vhf_audio(bits: &[bool], rate: f64) -> Vec<f32> {
    let mut ph = 0.0f64;
    fsk(bits, 1200.0, 800.0, rate)
        .into_iter()
        .map(|f| {
            ph = (ph + std::f64::consts::TAU * (1700.0 + f as f64) / rate) % std::f64::consts::TAU;
            ph.sin() as f32
        })
        .collect()
}
