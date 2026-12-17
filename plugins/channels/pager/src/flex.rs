//! FLEX paging, from public descriptions of the protocol.
//!
//! What we rely on:
//! - 1.875 s frames. Each starts with Sync 1 at 1600 bit/s 2-FSK: 32 bits of 1010… bit sync, the
//!   32-bit A word (a 16-bit code naming the speed, then its complement), 16 bits B, A inverted;
//!   then the Frame Information Word (FIW) at 1600 bit/s; then Sync 2 (25 ms at the frame's
//!   symbol rate); then 11 blocks of 160 ms.
//! - A codes: 0x870C = 1600 bit/s 2-level, 0xB068 = 3200/2, 0x7B18 = 3200/4, 0xDEA0 = 6400/4.
//!   2-level and 4-level FSK at ±4.8 kHz (4-level inner symbols at ±1.6 kHz), 1600 or 3200 baud.
//! - 32-bit words: 21 information bits sent LSB first, then BCH(31,21) check bits and even parity
//!   (the POCSAG code, with the bit order reversed).
//! - Each block holds 8 words per phase, interleaved bit by bit (bit 0 of words 0–7, then bit 1…).
//!   1600/2 carries phase A; 3200/2 A and C; 3200/4 A and B; 6400/4 A–D.
//! - Per phase: Block Information Word 1 (word 0), the address field, one vector word per address,
//!   then the messages. Short addresses: capcode = address word − 32768. Vector: type (bits 4–6),
//!   start word (7–13) and length in words (14–20). Alphanumeric text is 7-bit ASCII, three
//!   characters per word.
//!
//! shortcut: the field details below are our best reading of the public descriptions, not checked
//! against the FLEX standard or a real capture: the B word and Sync 2 contents are not checked;
//! the 4-bit checksums of the FIW, BIW and vector words are written but not verified (the BCH code
//! guards them); BIW fields other than the address count and vector start are ignored; long
//! (two-word) addresses are skipped; how bits map to phases at 3200/2 (alternating A, C) and
//! 6400/4 (symbol pairs A+B, C+D) and the 4-level Gray map (+outer 10, +inner 11, −inner 01,
//! −outer 00); numeric messages use the POCSAG digit table with no header word; the first word of an
//! alphanumeric message is a header we skip. Upgrade when a spec or a recording is available.

use super::{Page, Slicer, correct, encode};

/// Data rates (bit/s) FLEX can run at.
pub const BPS: [u32; 3] = [1600, 3200, 6400];
/// A codes and their (bit/s, levels).
const MODES: [(u16, u32, u32); 4] = [
    (0x870C, 1600, 2),
    (0xB068, 3200, 2),
    (0x7B18, 3200, 4),
    (0xDEA0, 6400, 4),
];
const B_WORD: u16 = 0x5555;
const SYNC2_S: f64 = 0.025;
const BLOCKS: usize = 11;
const WORDS: usize = BLOCKS * 8;
/// Information bits of an idle (unused) word.
const IDLE: u32 = 0x1F_FFFF;
const NUMERIC: &[u8; 16] = b"0123456789*U -)(";
const PHASE_NAMES: [&str; 4] = ["A", "B", "C", "D"];

/// 21 information bits → the transmitted word (bit 0 first).
pub fn word(info: u32) -> u32 {
    encode((info & 0x1F_FFFF).reverse_bits() >> 11).reverse_bits()
}

/// Corrects a received word (bit 0 first); its 21 information bits and the errors fixed.
pub fn info(w: u32) -> Option<(u32, u32)> {
    let (c, n) = correct(w.reverse_bits())?;
    Some(((c >> 11).reverse_bits() >> 11, n))
}

/// Sets bits 0–3 so the 4-bit groups of the information (bit 20 counted alone) sum to 0xF.
fn with_checksum(info: u32) -> u32 {
    let info = info & 0x1F_FFF0;
    let sum: u32 = (1..5).map(|k| info >> (4 * k) & 0xF).sum::<u32>() + (info >> 20);
    info | (0xF - sum % 16)
}

/// Which phases a mode carries.
fn phases(bps: u32, levels: u32) -> &'static [usize] {
    match (bps, levels) {
        (1600, _) => &[0],
        (3200, 2) => &[0, 2],
        (3200, _) => &[0, 1],
        _ => &[0, 1, 2, 3],
    }
}

/// The phase of each bit of symbol `k` (MSB first).
fn layout(bps: u32, levels: u32, k: usize) -> &'static [usize] {
    match (bps, levels, k % 2) {
        (1600, _, _) => &[0],
        (3200, 2, 0) => &[0],
        (3200, 2, _) => &[2],
        (3200, _, _) => &[0, 1],
        (_, _, 0) => &[0, 1],
        _ => &[2, 3],
    }
}

fn baud(bps: u32, levels: u32) -> u32 {
    bps / if levels == 4 { 2 } else { 1 }
}

enum State {
    Search,
    Fiw {
        mode: usize,
        inv: bool,
        bits: Vec<bool>,
    },
    Data {
        mode: usize,
        inv: bool,
        /// Sample index after which data symbols count.
        start: u64,
        symbols: usize,
        bits: [Vec<bool>; 4],
    },
}

/// FLEX receiver on FM-demodulated audio (normalised so ±4.5 kHz = ±1).
pub struct Flex {
    rate: f64,
    s1600: Slicer,
    s3200: Slicer,
    n: u64,
    hist: u128,
    state: State,
    /// Carrier offset measured on Sync 1 and the FIW (2-level, balanced).
    freq_hz: f32,
}

impl Flex {
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            s1600: Slicer::new(rate, 1600),
            s3200: Slicer::new(rate, 3200),
            n: 0,
            hist: 0,
            state: State::Search,
            freq_hz: 0.0,
        }
    }

    /// One audio sample; returns the pages of a frame once it has been received.
    pub fn push(&mut self, a: f32, inverted: Option<bool>) -> Vec<Page> {
        self.n += 1;
        let l16 = self.s1600.push(a);
        let l32 = self.s3200.push(a);
        match &mut self.state {
            State::Search => {
                if let Some(l) = l16 {
                    self.hist = self.hist << 1 | (l > 0.0) as u128;
                    if let Some((mode, inv)) = sync(self.hist, inverted) {
                        self.state = State::Fiw {
                            mode,
                            inv,
                            bits: Vec::new(),
                        };
                    }
                }
            }
            State::Fiw { mode, inv, bits } => {
                if let Some(l) = l16 {
                    bits.push((l > 0.0) != *inv);
                    if bits.len() == 32 {
                        self.freq_hz = self.s1600.dc * super::DEVIATION as f32;
                        let w = bits.iter().rev().fold(0u32, |a, &b| a << 1 | b as u32);
                        // Cycle 0–14: anything else was not a frame start.
                        self.state = match info(w).filter(|(i, _)| (i >> 4 & 0xF) < 15) {
                            Some(_) => State::Data {
                                mode: *mode,
                                inv: *inv,
                                start: self.n + (SYNC2_S * self.rate) as u64,
                                symbols: 0,
                                bits: Default::default(),
                            },
                            None => State::Search,
                        };
                    }
                }
            }
            State::Data {
                mode,
                inv,
                start,
                symbols,
                bits,
            } => {
                let (_, bps, levels) = MODES[*mode];
                let (l, slicer) = if baud(bps, levels) == 1600 {
                    (l16, &self.s1600)
                } else {
                    (l32, &self.s3200)
                };
                let sps = self.rate / baud(bps, levels) as f64;
                let Some(l) = l.filter(|_| self.n as f64 > *start as f64 + sps / 2.0) else {
                    return Vec::new();
                };
                let l = if *inv { -l } else { l };
                let ph = layout(bps, levels, *symbols);
                if levels == 2 {
                    bits[ph[0]].push(l > 0.0);
                } else {
                    // Inner symbols sit at a third of the outer deviation.
                    let outer = (slicer.hi - slicer.lo) / 2.0;
                    bits[ph[0]].push(l > 0.0);
                    bits[ph[1]].push(l.abs() < outer * 2.0 / 3.0);
                }
                *symbols += 1;
                if *symbols * (levels as usize / 2) == BLOCKS * 256 * phases(bps, levels).len() {
                    let freq_hz = self.freq_hz;
                    let pages = phases(bps, levels)
                        .iter()
                        .flat_map(|&p| parse(&deinterleave(&bits[p]), bps, p, freq_hz))
                        .collect();
                    self.state = State::Search;
                    self.hist = 0;
                    return pages;
                }
            }
        }
        Vec::new()
    }
}

/// Sync 1 at the end of `h` (newest bit in the LSB): A, then 16 bits B, then A inverted.
fn sync(h: u128, inverted: Option<bool>) -> Option<(usize, bool)> {
    let (a, abar) = ((h >> 48) as u32, h as u32);
    for (i, &(code, ..)) in MODES.iter().enumerate() {
        let want = (code as u32) << 16 | !code as u32;
        for inv in [false, true] {
            if inverted.is_some_and(|x| x != inv) {
                continue;
            }
            let m = if inv { !0 } else { 0 };
            if (a ^ m ^ want).count_ones() + (abar ^ m ^ !want).count_ones() <= 3 {
                return Some((i, inv));
            }
        }
    }
    None
}

/// One phase's 11 × 256 bits → 88 words (bit 0 first).
fn deinterleave(bits: &[bool]) -> Vec<u32> {
    let mut w = vec![0u32; WORDS];
    for (i, &b) in bits.iter().enumerate().take(WORDS * 32) {
        let (blk, p) = (i / 256, i % 256);
        w[blk * 8 + p % 8] |= (b as u32) << (p / 8);
    }
    w
}

/// The pages in one phase of a frame.
fn parse(words: &[u32], bps: u32, phase: usize, freq_hz: f32) -> Vec<Page> {
    let get = |i: usize| words.get(i).and_then(|&w| info(w));
    let Some((biw, _)) = get(0) else {
        return Vec::new();
    };
    let (first, vstart) = (1 + (biw >> 8 & 3) as usize, (biw >> 10 & 0x3F) as usize);
    let mut pages = Vec::new();
    for (j, i) in (first..vstart).enumerate() {
        let (Some((a, ea)), Some((v, ev))) = (get(i), get(vstart + j)) else {
            continue;
        };
        // shortcut: long (two-word) addresses are skipped.
        if !(0x8001..=0x1F_0000).contains(&a) {
            continue;
        }
        let (vtype, mstart, mlen) = (
            v >> 4 & 7,
            (v >> 7 & 0x7F) as usize,
            (v >> 14 & 0x7F) as usize,
        );
        let mut errors = ea + ev;
        let mut body = Vec::new();
        let mut truncated = false;
        for k in mstart..(mstart + mlen).min(WORDS) {
            // Past an uncorrectable word the character stream is out of step: end the text there.
            let Some((m, e)) = get(k) else {
                truncated = true;
                break;
            };
            body.push(m);
            errors += e;
        }
        let (kind, mut text) = match vtype {
            2 => ("tone", String::new()),
            3 | 4 | 7 => ("numeric", numeric(&body)),
            5 => ("alpha", alpha(body.get(1..).unwrap_or_default())),
            6 => ("binary", body.iter().map(|w| format!("{w:06X}")).collect()),
            _ => continue,
        };
        if truncated {
            text += crate::TRUNCATED;
        }
        pages.push(Page {
            protocol: "FLEX".into(),
            baud: bps,
            address: a - 0x8000,
            function: vtype as u8,
            kind: kind.into(),
            text,
            errors_corrected: errors,
            freq_hz,
            phase: PHASE_NAMES[phase].into(),
        });
    }
    pages
}

fn numeric(words: &[u32]) -> String {
    let s: String = words
        .iter()
        .flat_map(|&w| (0..5).map(move |k| NUMERIC[(w >> (4 * k) & 0xF) as usize] as char))
        .collect();
    s.trim_end().to_string()
}

fn alpha(words: &[u32]) -> String {
    let s: String = words
        .iter()
        .flat_map(|&w| (0..3).map(move |k| (w >> (7 * k) & 0x7F) as u8 as char))
        .collect();
    s.trim_end_matches(['\0', '\x03']).to_string()
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// One page: (phase 0–3, capcode, "numeric" | "alpha" | "tone", text).
    pub type FlexPage<'a> = (usize, u32, &'a str, &'a str);

    /// One phase of a frame: 88 words of information bits.
    pub(crate) fn phase_words(pages: &[FlexPage]) -> Vec<u32> {
        let n = pages.len();
        let vstart = 1 + n;
        let mut w = vec![with_checksum((vstart as u32) << 10)];
        w.extend(pages.iter().map(|p| p.1 + 0x8000));
        let mut msgs: Vec<u32> = Vec::new();
        let mut vectors = Vec::new();
        for &(_, _, kind, text) in pages {
            let body: Vec<u32> = match kind {
                "numeric" => text
                    .as_bytes()
                    .chunks(5)
                    .map(|c| {
                        (0..5).fold(0, |a, k| {
                            let d = c.get(k).and_then(|ch| NUMERIC.iter().position(|n| n == ch));
                            a | (d.unwrap_or(12) as u32) << (4 * k)
                        })
                    })
                    .collect(),
                "alpha" => {
                    let mut chars: Vec<u32> = text.bytes().map(u32::from).collect();
                    chars.push(3);
                    let mut b = vec![with_checksum(0)];
                    b.extend(chars.chunks(3).map(|c| {
                        c.iter()
                            .enumerate()
                            .fold(0, |a, (k, &ch)| a | ch << (7 * k))
                    }));
                    b
                }
                _ => Vec::new(),
            };
            let vtype = match kind {
                "numeric" => 3,
                "alpha" => 5,
                _ => 2,
            };
            let start = vstart + n + msgs.len();
            vectors.push(with_checksum(
                vtype << 4 | (start as u32) << 7 | (body.len() as u32) << 14,
            ));
            msgs.extend(body);
        }
        w.extend(vectors);
        w.extend(msgs);
        assert!(w.len() <= WORDS, "too much for one FLEX frame");
        w.resize(WORDS, IDLE);
        w
    }

    /// One frame as (level, baud) symbols: level ±1 = ±4.8 kHz, ±1/3 the 4-level inner symbols;
    /// positive = high frequency. `errors(k)` is XORed into transmitted word `k` of each phase.
    pub fn flex_frame(
        bps: u32,
        levels: u32,
        cycle: u32,
        frame: u32,
        pages: &[FlexPage],
        errors: &dyn Fn(usize) -> u32,
    ) -> Vec<(f32, u32)> {
        let code = MODES
            .iter()
            .find(|m| (m.1, m.2) == (bps, levels))
            .expect("a FLEX mode")
            .0;
        let a = (code as u32) << 16 | !code as u32;
        let mut sync1: Vec<bool> = (0..32).map(|i| i % 2 == 0).collect();
        sync1.extend((0..32).rev().map(|b| a >> b & 1 == 1));
        sync1.extend((0..16).rev().map(|b| B_WORD >> b & 1 == 1));
        sync1.extend((0..32).rev().map(|b| !a >> b & 1 == 1));
        let fiw = word(with_checksum(cycle << 4 | frame << 8));
        sync1.extend((0..32).map(|b| fiw >> b & 1 == 1));
        let mut out: Vec<(f32, u32)> = sync1
            .iter()
            .map(|&b| (if b { 1.0 } else { -1.0 }, 1600))
            .collect();
        let sbaud = baud(bps, levels);
        let n2 = (SYNC2_S * sbaud as f64) as usize;
        out.extend((0..n2).map(|i| (if i % 2 == 0 { 1.0 } else { -1.0 }, sbaud)));

        // Per phase: the words, interleaved, as a bit stream.
        let streams: Vec<Vec<bool>> = (0..4)
            .map(|p| {
                let words: Vec<u32> = phase_words(
                    &pages
                        .iter()
                        .filter(|pg| pg.0 == p)
                        .copied()
                        .collect::<Vec<_>>(),
                )
                .iter()
                .enumerate()
                .map(|(k, &i)| word(i) ^ errors(k))
                .collect();
                (0..WORDS * 32)
                    .map(|i| {
                        let (blk, q) = (i / 256, i % 256);
                        words[blk * 8 + q % 8] >> (q / 8) & 1 == 1
                    })
                    .collect()
            })
            .collect();
        let mut pos = [0usize; 4];
        let nsym = BLOCKS * 256 * phases(bps, levels).len() / (levels as usize / 2);
        for k in 0..nsym {
            let mut take = |p: usize| {
                pos[p] += 1;
                streams[p][pos[p] - 1]
            };
            let ph = layout(bps, levels, k);
            let level = if levels == 2 {
                if take(ph[0]) { 1.0 } else { -1.0 }
            } else {
                match (take(ph[0]), take(ph[1])) {
                    (true, false) => 1.0,
                    (true, true) => 1.0 / 3.0,
                    (false, true) => -1.0 / 3.0,
                    (false, false) => -1.0,
                }
            };
            out.push((level, sbaud));
        }
        out
    }

    /// 1600 bit/s bit sync to lead a transmission in (receivers lock before the first frame).
    pub fn flex_preamble() -> Vec<(f32, u32)> {
        (0..160)
            .map(|i| (if i % 2 == 0 { 1.0 } else { -1.0 }, 1600))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::PagerPlugin;
    use num_complex::Complex32;
    use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
    use std::f32::consts::TAU;

    #[test]
    fn bch_words_and_checksums() {
        for i in [0, 1, 0x1F_FFFF, 0x12_3456, 0x8000 + 1_234_567 % 0x10_0000] {
            let w = word(i);
            assert_eq!(info(w), Some((i, 0)));
            assert_eq!(info(w ^ 1 << 3 ^ 1 << 30), Some((i, 2)));
            assert_eq!(info(w ^ 1 << 25), Some((i, 1)));
        }
        assert_eq!(info(word(0x1234) ^ 0b111 << 5), None);
        // The information sits in bits 0–20, sent first.
        assert_eq!(word(0x15_5555) & 0x1F_FFFF, 0x15_5555);
        let c = with_checksum(0x1A_BCD0);
        assert_eq!(
            ((1..5).map(|k| c >> (4 * k) & 0xF).sum::<u32>() + (c >> 20) + (c & 0xF)) % 16,
            15
        );
    }

    /// FM at 48 kS/s of (level, baud) symbols (level 1 = +4.8 kHz) with an offset and noise.
    fn modulate(sym: &[(f32, u32)], inverted: bool, offset: f32, noise: f32) -> Vec<Complex32> {
        let rate = 48_000.0;
        let (mut ph, mut x) = (0f32, 0x9876_5432u32);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let freqs = std::iter::repeat_n(0.0, 10_000)
            .chain(sym.iter().flat_map(|&(l, b)| {
                let f = if inverted { -l } else { l } * 4_800.0;
                std::iter::repeat_n(f, (rate / b as f32) as usize)
            }))
            .chain(std::iter::repeat_n(0.0, 10_000))
            .collect::<Vec<_>>();
        freqs
            .into_iter()
            .map(|f| {
                ph = (ph + TAU * (f + offset) / rate) % TAU;
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                Complex32::from_polar(1.0, ph) + Complex32::new(g(), g())
            })
            .collect()
    }

    fn decode(iq: &[Complex32]) -> Vec<Page> {
        let mut ch = PagerPlugin
            .create(serde_json::Value::Null, 48_000.0)
            .unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(4096) {
            ch.process(chunk, &mut out);
        }
        out.events
            .iter()
            .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
            .collect()
    }

    const TEXT: &str = "FLEX test: Engine 7 to Main St 12, smoke reported!";

    #[test]
    fn uncorrectable_word_ends_alpha_truncated() {
        let mut words: Vec<u32> = synth::phase_words(&[(0, 1_234_567, "alpha", "ABCDEFGHI")])
            .into_iter()
            .map(word)
            .collect();
        words[5] ^= 0b111; // "DEF": three bit errors, beyond the BCH's reach
        let p = parse(&words, 1600, 0, 0.0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].text, format!("ABC{}", crate::TRUNCATED));
    }

    #[test]
    fn frame_round_trip_every_speed() {
        for (bps, levels) in [(1600, 2), (3200, 2), (3200, 4), (6400, 4)] {
            let ph = phases(bps, levels);
            let last = *ph.last().unwrap();
            let pages: [FlexPage; 4] = [
                (0, 1_234_567, "alpha", TEXT),
                (0, 200_002, "numeric", "0123456789 -()U"),
                (last, 42_424, "tone", ""),
                (last, 7, "alpha", "Hi"),
            ];
            // One or two bit errors in every word of every phase.
            let errs = |k: usize| {
                1u32 << (k * 7 % 32)
                    | if k % 2 == 1 {
                        1 << ((k * 7 + 11) % 32)
                    } else {
                        0
                    }
            };
            for inverted in [false, true] {
                let mut sym = flex_preamble();
                sym.extend(flex_frame(bps, levels, 3, 17, &pages, &errs));
                let got = decode(&modulate(&sym, inverted, 700.0, 0.15));
                let flex: Vec<&Page> = got.iter().filter(|p| p.protocol == "FLEX").collect();
                assert_eq!(flex.len(), 4, "{bps}/{levels} inv {inverted}: {got:?}");
                for (want, p) in pages.iter().zip(&flex) {
                    assert_eq!(
                        (p.address, p.kind.as_str(), p.text.as_str()),
                        (want.1, want.2, want.3),
                        "{bps}/{levels}"
                    );
                    assert_eq!(p.phase, PHASE_NAMES[want.0]);
                    assert_eq!(p.baud, bps);
                    assert!(p.errors_corrected > 0);
                    assert!((p.freq_hz - 700.0).abs() < 150.0, "{}", p.freq_hz);
                }
            }
        }
    }
}
