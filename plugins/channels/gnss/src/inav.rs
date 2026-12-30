//! Galileo E1-B I/NAV (Galileo OS SIS ICD §4.1.4, §4.3, §5.1): page-part sync, block
//! de-interleaving, K=7 rate-½ Viterbi, the even/odd page pair with its CRC-24, and words 1–5 / 0 / 6
//! into the Keplerian ephemeris, clock, BGD and time of week.
//!
//! E1-B sends one symbol per 4 ms code period (250 symbols/s). A page part is 1 s: the 10-symbol
//! sync pattern, then 240 interleaved, convolutionally coded symbols carrying 120 bits.

use crate::nav::Ephemeris;
use std::collections::VecDeque;

/// The page-part synchronisation pattern (ICD §4.3.2.1), sent uncoded.
const SYNC: [u8; 10] = [0, 1, 0, 1, 1, 0, 0, 0, 0, 0];
const PART: usize = 250;
/// Generators 171 and 133 (octal) on a register whose bit 0 is the newest input; the G2 output is
/// inverted (ICD Table 24, Figure 13).
const G1: u8 = 0x4F;
const G2: u8 = 0x6D;
use std::f64::consts::PI;

/// The CRC-24 generator G(X) = (1 + X)·P(X) with P(X) from ICD Eq. 25, as a 25-bit polynomial.
const fn crc_poly() -> u32 {
    let p: u32 = 1 << 23 | 1 << 17 | 1 << 13 | 1 << 12 | 1 << 11 | 1 << 9 | 1 << 8 | 1 << 7 | 1 << 5 | 1 << 3 | 1;
    p ^ (p << 1)
}

/// The 24 CRC bits of `bits` (MSB first), ICD §5.1.9.4.
fn crc24(bits: &[u8]) -> u32 {
    let g = crc_poly();
    let mut r = 0u32;
    for &b in bits {
        r = (r << 1) | b as u32;
        if r & 1 << 24 != 0 {
            r ^= g;
        }
    }
    for _ in 0..24 {
        r <<= 1;
        if r & 1 << 24 != 0 {
            r ^= g;
        }
    }
    r & 0xff_ffff
}

/// Encodes 120 bits (ending in the six zero tail bits) into 240 symbols, G1 then inverted G2.
pub fn encode(bits: &[u8]) -> Vec<u8> {
    let mut sr = 0u8;
    let mut out = Vec::with_capacity(bits.len() * 2);
    for &b in bits {
        sr = ((sr << 1) | b) & 0x7f;
        out.push((sr & G1).count_ones() as u8 & 1);
        out.push(((sr & G2).count_ones() as u8 & 1) ^ 1);
    }
    out
}

/// Block interleaver (ICD Table 25): written column by column into 30 columns of 8 rows, read
/// row by row.
pub fn interleave(s: &[u8]) -> Vec<u8> {
    (0..8).flat_map(|r| (0..30).map(move |c| s[c * 8 + r])).collect()
}

/// Soft de-interleaver (inverse of [`interleave`]).
fn deinterleave(s: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0; 240];
    for r in 0..8 {
        for c in 0..30 {
            out[c * 8 + r] = s[r * 30 + c];
        }
    }
    out
}

/// Decodes 240 soft symbols (positive = 1) into 120 bits, or `None` if the tail bits are not zero.
fn decode_part(soft: &[f32]) -> Option<Vec<u8>> {
    let s = deinterleave(soft);
    let mut v = sdr_dsp::viterbi::Viterbi::starting_at(G1, G2, 0);
    for [a, b] in s.as_chunks::<2>().0 {
        v.push(*a, -*b);
    }
    let mut bits = Vec::with_capacity(120);
    v.traceback(0, 0, &mut bits);
    (bits[114..] == [0; 6]).then_some(bits)
}

fn get(b: &[u8], start: usize, n: usize) -> u64 {
    b[start..start + n].iter().fold(0, |a, &x| (a << 1) | x as u64)
}
/// A two's-complement field scaled by 2^exp (and π for semicircles).
fn sget(b: &[u8], start: usize, n: usize, exp: i32, semi: bool) -> f64 {
    let mut v = get(b, start, n) as i64;
    if v >> (n - 1) & 1 == 1 {
        v -= 1 << n;
    }
    v as f64 * 2f64.powi(exp) * if semi { PI } else { 1.0 }
}
fn uget(b: &[u8], start: usize, n: usize, exp: i32) -> f64 {
    get(b, start, n) as f64 * 2f64.powi(exp)
}

/// Collects one satellite's E1-B symbols into pages and words.
#[derive(Default)]
pub struct Inav {
    syms: VecDeque<f32>,
    /// The even page part just decoded, waiting for its odd part.
    even: Option<Vec<u8>>,
    /// Words 1–4 (128 bits each) by type.
    words: [Option<Vec<u8>>; 4],
    eph: Option<Ephemeris>,
    week: u32,
}

impl Inav {
    /// Feeds one 4 ms symbol (prompt I). At the end of a page whose word carries the time of week
    /// (types 0, 5, 6), returns `(GPS week, seconds of week at this moment, ephemeris so far)`.
    pub fn push(&mut self, sym: f64) -> Option<(u32, f64, Option<Ephemeris>)> {
        self.syms.push_back(sym as f32);
        if self.syms.len() > PART {
            self.syms.pop_front();
        }
        if self.syms.len() < PART {
            return None;
        }
        let hard = |i: usize| (self.syms[i] > 0.0) as u8;
        let sign = if (0..10).all(|i| hard(i) == SYNC[i]) {
            1.0
        } else if (0..10).all(|i| hard(i) != SYNC[i]) {
            -1.0
        } else {
            return None;
        };
        let soft: Vec<f32> = self.syms.range(10..).map(|&x| x * sign).collect();
        let bits = decode_part(&soft)?;
        self.syms.clear();
        if bits[0] == 0 {
            self.even = Some(bits);
            return None;
        }
        let even = self.even.take()?;
        // CRC over both parts' even/odd, page type and data (plus OSNMA, SAR, spare on E1-B).
        let mut msg = even[..114].to_vec();
        msg.extend_from_slice(&bits[..82]);
        if even[1] != 0 || crc24(&msg) != get(&bits, 82, 24) as u32 {
            return None;
        }
        let mut word = even[2..114].to_vec();
        word.extend_from_slice(&bits[2..18]);
        self.word(&word)
    }

    /// Parses one 128-bit word; returns the time when it carries one.
    fn word(&mut self, w: &[u8]) -> Option<(u32, f64, Option<Ephemeris>)> {
        let kind = get(w, 0, 6) as usize;
        // The time of week is that of the page's first symbol; this page ends 2 s later.
        let (wn, tow) = match kind {
            1..=4 => {
                self.words[kind - 1] = Some(w.to_vec());
                self.update_ephemeris();
                return None;
            }
            5 => {
                if let Some(e) = &mut self.eph {
                    e.tgd = sget(w, 57, 10, -32, false); // BGD(E1,E5b): single-frequency E1
                }
                (get(w, 73, 12), get(w, 85, 20))
            }
            0 if get(w, 6, 2) == 0b10 => (get(w, 96, 12), get(w, 108, 20)),
            6 => (0, get(w, 105, 20)),
            _ => return None,
        };
        if wn > 0 {
            // GST week = GPS week − 1024 (the GST epoch is 1024 weeks after GPS's).
            self.week = wn as u32 + 1024;
        }
        Some((self.week, tow as f64 + 2.0, self.eph.clone()))
    }

    /// Words 1–4 of one issue (IODnav) make an ephemeris.
    fn update_ephemeris(&mut self) {
        let [Some(w1), Some(w2), Some(w3), Some(w4)] = &self.words else { return };
        let iod = get(w1, 6, 10);
        if [w2, w3, w4].iter().any(|w| get(w, 6, 10) != iod) {
            return;
        }
        let tgd = self.eph.as_ref().map_or(0.0, |e| e.tgd);
        self.eph = Some(Ephemeris {
            prn: get(w4, 16, 6) as u8,
            week: self.week,
            galileo: true,
            toe: get(w1, 16, 14) as f64 * 60.0,
            m0: sget(w1, 30, 32, -31, true),
            e: uget(w1, 62, 32, -33),
            sqrt_a: uget(w1, 94, 32, -19),
            omega0: sget(w2, 16, 32, -31, true),
            i0: sget(w2, 48, 32, -31, true),
            omega: sget(w2, 80, 32, -31, true),
            idot: sget(w2, 112, 14, -43, true),
            omega_dot: sget(w3, 16, 24, -43, true),
            delta_n: sget(w3, 40, 16, -43, true),
            cuc: sget(w3, 56, 16, -29, false),
            cus: sget(w3, 72, 16, -29, false),
            crc: sget(w3, 88, 16, -5, false),
            crs: sget(w3, 104, 16, -5, false),
            cic: sget(w4, 22, 16, -29, false),
            cis: sget(w4, 38, 16, -29, false),
            toc: get(w4, 54, 14) as f64 * 60.0,
            af0: sget(w4, 68, 31, -34, false),
            af1: sget(w4, 99, 21, -46, false),
            af2: sget(w4, 120, 6, -59, false),
            tgd,
            ..Default::default()
        });
    }
}

/// Test and demo helpers: builds the symbols of whole pages.
pub mod synth {
    use super::*;

    fn put(b: &mut [u8], start: usize, n: usize, v: u64) {
        for i in 0..n {
            b[start + i] = ((v >> (n - 1 - i)) & 1) as u8;
        }
    }
    fn sput(b: &mut [u8], start: usize, n: usize, v: f64, exp: i32, semi: bool) {
        let raw = (v / (2f64.powi(exp) * if semi { PI } else { 1.0 })).round() as i64;
        put(b, start, n, raw as u64 & ((1u64 << n) - 1));
    }

    /// Words 1–5 for an ephemeris, GST week `wn` and time of week `tow` (in word 5).
    pub fn words(e: &Ephemeris, iod: u64, wn: u64, tow: u64) -> Vec<Vec<u8>> {
        let mut w = vec![vec![0u8; 128]; 5];
        for (k, x) in w.iter_mut().enumerate() {
            put(x, 0, 6, k as u64 + 1);
        }
        for x in &mut w[..4] {
            put(x, 6, 10, iod);
        }
        put(&mut w[0], 16, 14, (e.toe / 60.0) as u64);
        sput(&mut w[0], 30, 32, e.m0, -31, true);
        put(&mut w[0], 62, 32, (e.e / 2f64.powi(-33)).round() as u64);
        put(&mut w[0], 94, 32, (e.sqrt_a / 2f64.powi(-19)).round() as u64);
        sput(&mut w[1], 16, 32, e.omega0, -31, true);
        sput(&mut w[1], 48, 32, e.i0, -31, true);
        sput(&mut w[1], 80, 32, e.omega, -31, true);
        sput(&mut w[1], 112, 14, e.idot, -43, true);
        sput(&mut w[2], 16, 24, e.omega_dot, -43, true);
        sput(&mut w[2], 40, 16, e.delta_n, -43, true);
        sput(&mut w[2], 56, 16, e.cuc, -29, false);
        sput(&mut w[2], 72, 16, e.cus, -29, false);
        sput(&mut w[2], 88, 16, e.crc, -5, false);
        sput(&mut w[2], 104, 16, e.crs, -5, false);
        put(&mut w[3], 16, 6, e.prn as u64);
        sput(&mut w[3], 22, 16, e.cic, -29, false);
        sput(&mut w[3], 38, 16, e.cis, -29, false);
        put(&mut w[3], 54, 14, (e.toc / 60.0) as u64);
        sput(&mut w[3], 68, 31, e.af0, -34, false);
        sput(&mut w[3], 99, 21, e.af1, -46, false);
        sput(&mut w[3], 120, 6, e.af2, -59, false);
        sput(&mut w[4], 57, 10, e.tgd, -32, false);
        put(&mut w[4], 73, 12, wn);
        put(&mut w[4], 85, 20, tow);
        w
    }

    /// The 500 symbols (0/1) of one nominal page carrying `word`: even part, then odd part.
    pub fn page(word: &[u8]) -> Vec<u8> {
        let mut even = vec![0u8; 120];
        even[2..114].copy_from_slice(&word[..112]);
        let mut odd = vec![0u8; 120];
        odd[0] = 1;
        odd[2..18].copy_from_slice(&word[112..]);
        let mut msg = even[..114].to_vec();
        msg.extend_from_slice(&odd[..82]);
        put(&mut odd, 82, 24, crc24(&msg) as u64);
        let mut out = Vec::new();
        for part in [even, odd] {
            out.extend(SYNC);
            out.extend(interleave(&encode(&part)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(s: &str) -> Vec<u8> {
        s.bytes().filter(|c| matches!(c, b'0' | b'1')).map(|c| c - b'0').collect()
    }

    /// Galileo OS SIS ICD Annex D.2: the I/NAV encoder and interleaver numerical example.
    #[test]
    fn icd_annex_d2_example() {
        let input = bits("11111111 11110000 11001100 10101010 00000000 00001111 00110011 01010101
            11100011 11101100 11011111 10001010 00011100 00010011 01000000");
        let encoded = bits("10001100 00011010 10101010 01110011 00110001 01011010 01101111 01011001
            01111000 10010101 01010101 10001100 11001110 10100101 10010000 10100110
            10000100 00000010 00000010 00011011 10011001 11101011 01011100 00011000
            10111011 11111101 11111101 11100100 01010011 00100010");
        let interleaved = bits("10100000 01011111 10001100 11110000 01011110 10100000 00011001 11100011
            10101000 01010000 01001111 01010111 01111000 10000110 11111010 11100111
            10011000 00011111 11100010 00001001 11110110 00001001 11000111 01100000
            10010111 01001000 11000110 11011001 00000111 00111010");
        assert_eq!(encode(&input), encoded, "convolutional encoder");
        assert_eq!(interleave(&encoded), interleaved, "interleaver");
        let soft: Vec<f32> = interleaved.iter().map(|&b| if b == 1 { 1.0 } else { -1.0 }).collect();
        assert_eq!(decode_part(&soft), Some(input), "decoder");
    }

    #[test]
    fn crc_polynomial_is_crc24q() {
        assert_eq!(crc_poly(), 0x186_4CFB);
        // A message followed by its own CRC leaves no remainder.
        let mut m = bits("1011001110001111000010101");
        let c = crc24(&m);
        m.extend((0..24).rev().map(|i| (c >> i & 1) as u8));
        assert_eq!(crc24(&m), 0);
    }

    fn sample() -> Ephemeris {
        Ephemeris {
            prn: 11,
            galileo: true,
            toe: 230_400.0,
            toc: 230_400.0,
            sqrt_a: 5440.6,
            e: 0.0002,
            m0: -1.3,
            omega0: 0.6,
            i0: 0.98,
            omega: -0.5,
            idot: 1.1e-10,
            omega_dot: -5.6e-9,
            delta_n: 3.1e-9,
            cuc: -2.0e-6,
            cus: 7.0e-6,
            crc: 190.0,
            crs: -40.0,
            cic: 3.0e-8,
            cis: -4.0e-8,
            af0: -3.2e-4,
            af1: -1.0e-12,
            tgd: 2.3e-9,
            ..Default::default()
        }
    }

    /// Five pages (words 1–5), either polarity and with junk first, give the ephemeris and the
    /// time at the end of the page that carries word 5.
    #[test]
    fn pages_round_trip_to_ephemeris_and_time() {
        let e = sample();
        for inv in [1.0, -1.0] {
            let mut inav = Inav::default();
            let words = synth::words(&e, 77, 1424, 230_410);
            let syms = words.iter().flat_map(|w| synth::page(w));
            let mut got = None;
            for v in [0.2, -0.9, 0.4].into_iter().chain(syms.map(|b| if b == 1 { 1.0 } else { -1.0 })) {
                if let Some(r) = inav.push(v * inv) {
                    got = Some(r);
                }
            }
            let (week, tow, eph) = got.expect("time decoded");
            assert_eq!((week, tow), (1424 + 1024, 230_412.0));
            let back = eph.expect("ephemeris");
            assert_eq!(back.prn, 11);
            assert!(back.galileo);
            assert!((back.sqrt_a - e.sqrt_a).abs() < 2f64.powi(-18));
            assert!((back.m0 - e.m0).abs() < 2f64.powi(-30) * PI);
            assert!((back.af0 - e.af0).abs() < 2f64.powi(-33));
            assert!((back.crs - e.crs).abs() < 2f64.powi(-4));
            assert!((back.tgd - e.tgd).abs() < 2f64.powi(-31));
            assert_eq!(back.toe, e.toe);
        }
    }

    #[test]
    fn a_wrong_crc_is_rejected() {
        let words = synth::words(&sample(), 77, 1424, 230_410);
        let mut syms = synth::page(&words[4]);
        // Flip a run of symbols in the odd part beyond what the Viterbi decoder can repair.
        for s in &mut syms[300..340] {
            *s ^= 1;
        }
        let mut inav = Inav::default();
        assert!(syms.iter().all(|&b| inav.push(if b == 1 { 1.0 } else { -1.0 }).is_none()));
    }
}
