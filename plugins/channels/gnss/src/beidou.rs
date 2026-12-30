//! BeiDou B1I (BDS-SIS-ICD-B1I v3.0): the D1 navigation message of the MEO and IGSO satellites
//! (PRN 6–58). 50 bit/s, each bit spread over 20 code periods by the Neumann-Hoffman code; 300-bit
//! subframes of ten 30-bit words under BCH(15,11) (word 1: 15 plain bits and one codeword; words
//! 2–10: two codewords, bit-interleaved); subframes 1–3 carry the clock and Keplerian ephemeris.
//! GEO satellites (PRN 1–5, 59–63) send D2 at 500 bit/s, which is not decoded.
//!
//! Field positions are those of the ICD's subframe figures, counted over each word's data bits
//! followed by its parity bits; PocketSDR (BSD-2) was the cross-check.

// Word layout cross-checked against PocketSDR python/sdr_nav.py (BSD-2-Clause), © 2021-2026 T. Takasu.

use crate::nav::Ephemeris;
use std::collections::VecDeque;
use std::f64::consts::PI;

/// The B1I carrier, Hz.
pub const B1I_HZ: f64 = 1_561_098_000.0;
/// The Neumann-Hoffman code `00000100110101001110` over each D1 bit, one chip per 1 ms code period.
pub const NH: [f64; 20] = [1., 1., 1., 1., 1., -1., 1., 1., -1., -1., 1., -1., 1., -1., 1., 1., -1., -1., -1., 1.];
const PREAMBLE: u64 = 0b111_0001_0010;
/// BDT week 0 is GPS week 1356, and BDT runs 14 s behind GPS time (ICD §3.2).
pub const GPS_WEEK_OFFSET: u32 = 1356;
pub const GPS_SECONDS_AHEAD: f64 = 14.0;

/// The remainder of a bit string (first bit the highest power) modulo g(x) = x⁴ + x + 1.
fn bch_remainder(bits: &[u8]) -> u8 {
    bits.iter().fold(0u8, |r, &b| {
        let r = (r << 1) | b;
        if r & 0x10 != 0 { r ^ 0x13 } else { r }
    })
}

/// 11 data bits and their four BCH(15,11) check bits.
fn bch_encode(info: &[u8]) -> [u8; 15] {
    let mut w = [0u8; 15];
    w[..11].copy_from_slice(info);
    let r = bch_remainder(&w);
    for k in 0..4 {
        w[11 + k] = r >> (3 - k) & 1;
    }
    w
}

/// The 11 data bits of a 15-bit codeword, one wrong bit corrected (the code is perfect: every
/// non-zero remainder names exactly one bit).
fn bch_decode(w: &[u8]) -> [u8; 11] {
    let mut w: [u8; 15] = w.try_into().expect("15 bits");
    if bch_remainder(&w) != 0
        && let Some(i) = (0..15).find(|&i| {
            w[i] ^= 1;
            let ok = bch_remainder(&w) == 0;
            w[i] ^= 1;
            ok
        })
    {
        w[i] ^= 1;
    }
    w[..11].try_into().expect("11 bits")
}

/// A received subframe in the ICD's layout: each word's data bits, then its (unused) parity bits.
fn deinterleave(raw: &[u8; 300]) -> [u8; 300] {
    let mut d = *raw;
    d[15..26].copy_from_slice(&bch_decode(&raw[15..30]));
    for b in (30..300).step_by(30) {
        let a: Vec<u8> = (0..15).map(|i| raw[b + 2 * i]).collect();
        let c: Vec<u8> = (0..15).map(|i| raw[b + 2 * i + 1]).collect();
        d[b..b + 11].copy_from_slice(&bch_decode(&a));
        d[b + 11..b + 22].copy_from_slice(&bch_decode(&c));
    }
    d
}

/// The inverse of [`deinterleave`]: a subframe in the ICD's layout as it goes on air.
fn interleave(d: &[u8; 300]) -> [u8; 300] {
    let mut raw = *d;
    raw[15..30].copy_from_slice(&bch_encode(&d[15..26]));
    for b in (30..300).step_by(30) {
        let (a, c) = (bch_encode(&d[b..b + 11]), bch_encode(&d[b + 11..b + 22]));
        for i in 0..15 {
            (raw[b + 2 * i], raw[b + 2 * i + 1]) = (a[i], c[i]);
        }
    }
    raw
}

/// A field split over up to two words: (start, width) pieces, most significant first.
type Seg = [(usize, usize); 2];

fn get(d: &[u8], seg: Seg) -> u64 {
    seg.iter().flat_map(|&(s, n)| &d[s..s + n]).fold(0, |a, &b| (a << 1) | b as u64)
}
fn put(d: &mut [u8], seg: Seg, v: u64) {
    let n: usize = seg.iter().map(|s| s.1).sum();
    let mut k = n;
    for &(s, w) in &seg {
        for b in &mut d[s..s + w] {
            k -= 1;
            *b = (v >> k & 1) as u8;
        }
    }
}
fn width(seg: Seg) -> usize {
    seg[0].1 + seg[1].1
}

/// One clock/ephemeris field: subframe, position, signed, LSB exponent, semicircles.
struct Field {
    sf: usize,
    seg: Seg,
    signed: bool,
    exp: i32,
    semi: bool,
    get: fn(&Ephemeris) -> f64,
    set: fn(&mut Ephemeris, f64),
}

macro_rules! field {
    ($sf:expr, $a:expr, $b:expr, $signed:expr, $exp:expr, $semi:expr, $f:ident) => {
        Field { sf: $sf, seg: [$a, $b], signed: $signed, exp: $exp, semi: $semi, get: |e| e.$f, set: |e, v| e.$f = v }
    };
}

/// The fields of subframes 1–3 a fix needs (ICD §5.2.4); toe (split over subframes 2 and 3) and
/// TGD1 (0.1 ns units) are handled on their own.
const FIELDS: [Field; 19] = [
    field!(1, (73, 9), (90, 8), false, 3, false, toc),
    field!(1, (214, 11), (0, 0), true, -66, false, af2),
    field!(1, (225, 7), (240, 17), true, -33, false, af0),
    field!(1, (257, 5), (270, 17), true, -50, false, af1),
    field!(2, (42, 10), (60, 6), true, -43, true, delta_n),
    field!(2, (66, 16), (90, 2), true, -31, false, cuc),
    field!(2, (92, 20), (120, 12), true, -31, true, m0),
    field!(2, (132, 10), (150, 22), false, -33, false, e),
    field!(2, (180, 18), (0, 0), true, -31, false, cus),
    field!(2, (198, 4), (210, 14), true, -6, false, crc),
    field!(2, (224, 8), (240, 10), true, -6, false, crs),
    field!(2, (250, 12), (270, 20), false, -19, false, sqrt_a),
    field!(3, (65, 17), (90, 15), true, -31, true, i0),
    field!(3, (105, 7), (120, 11), true, -31, false, cic),
    field!(3, (131, 11), (150, 13), true, -43, true, omega_dot),
    field!(3, (163, 9), (180, 9), true, -31, false, cis),
    field!(3, (189, 13), (210, 1), true, -43, true, idot),
    field!(3, (211, 21), (240, 11), true, -31, true, omega0),
    field!(3, (251, 11), (270, 21), true, -31, true, omega),
];
const FRA_ID: Seg = [(15, 3), (0, 0)];
const SOW: Seg = [(18, 8), (30, 12)];
const WN: Seg = [(60, 13), (0, 0)];
const TGD1: Seg = [(98, 10), (0, 0)];
const TOE_MSB: Seg = [(290, 2), (0, 0)]; // subframe 2
const TOE_LSB: Seg = [(42, 10), (60, 5)]; // subframe 3

fn signed(raw: u64, n: usize) -> i64 {
    let v = raw as i64;
    if v >> (n - 1) & 1 == 1 { v - (1 << n) } else { v }
}
fn unit(f: &Field) -> f64 {
    2f64.powi(f.exp) * if f.semi { PI } else { 1.0 }
}

/// The ephemeris from subframes 1–3 of one frame (their seconds of week 6 s apart, toe = toc).
fn ephemeris(sub: [&[u8; 300]; 3]) -> Option<Ephemeris> {
    let toe = (get(sub[1], TOE_MSB) << 15 | get(sub[2], TOE_LSB)) as f64 * 8.0;
    let mut e = Ephemeris {
        week: get(sub[0], WN) as u32,
        beidou: true,
        toe,
        tgd: signed(get(sub[0], TGD1), 10) as f64 * 0.1e-9,
        ..Default::default()
    };
    for f in &FIELDS {
        let raw = get(sub[f.sf - 1], f.seg);
        let v = if f.signed { signed(raw, width(f.seg)) } else { raw as i64 };
        (f.set)(&mut e, v as f64 * unit(f));
    }
    (e.toc == toe).then_some(e)
}

/// Collects one satellite's D1 bits into subframes and the ephemeris.
#[derive(Default)]
pub struct D1 {
    /// The last 311 bits: a subframe and the next one's preamble, so a stray preamble-like run in
    /// the data does not frame.
    bits: VecDeque<f64>,
    /// Subframes 1–3 with their seconds of week.
    sub: [Option<(u64, [u8; 300])>; 3],
    eph: Option<Ephemeris>,
    week: u32,
}

impl D1 {
    /// Feeds one bit (the Neumann-Hoffman-wiped prompt I over its 20 ms, either polarity). Once a
    /// subframe is framed, returns `(BDT week (0 until subframe 1 said it), BDT seconds of week at
    /// this moment, ephemeris so far)`.
    pub fn push(&mut self, sym: f64) -> Option<(u32, f64, Option<Ephemeris>)> {
        self.bits.push_back(sym);
        if self.bits.len() > 311 {
            self.bits.pop_front();
        }
        if self.bits.len() < 311 {
            return None;
        }
        // Bit 0 goes out as +1, like the code chips.
        let hard = |i: usize| (self.bits[i] < 0.0) as u8;
        let pre = |at: usize, inv: u8| (0..11).fold(0u64, |a, i| (a << 1) | (hard(at + i) ^ inv) as u64) == PREAMBLE;
        let inv = [0u8, 1].into_iter().find(|&inv| pre(0, inv) && pre(300, inv))?;
        let d = deinterleave(&std::array::from_fn(|i| hard(i) ^ inv));
        let (id, sow) = (get(&d, FRA_ID) as usize, get(&d, SOW));
        if !(1..=5).contains(&id) || sow >= 604_800 {
            return None;
        }
        if id == 1 {
            self.week = get(&d, WN) as u32;
        }
        if id <= 3 {
            self.sub[id - 1] = Some((sow, d));
            if let [Some((s1, a)), Some((s2, b)), Some((s3, c))] = &self.sub
                && *s2 == s1 + 6
                && *s3 == s2 + 6
                && let Some(e) = ephemeris([a, b, c])
            {
                self.eph = Some(e);
            }
        }
        // SOW is the time at the subframe's first bit; 311 bits have gone by since.
        Some((self.week, sow as f64 + 311.0 * 0.020, self.eph.clone()))
    }
}

/// Test and demo helpers: the bits of whole frames.
pub mod synth {
    use super::*;

    /// Subframes 1–5 of one D1 frame (1500 bits, 0/1 as sent) carrying `e` in BDT week `week`,
    /// the frame starting at second of week `sow`. Subframes 4 and 5 carry only their header.
    pub fn frame(e: &Ephemeris, week: u32, sow: u64) -> Vec<u8> {
        let mut sub = [[0u8; 300]; 5];
        for (k, d) in sub.iter_mut().enumerate() {
            put(d, [(0, 11), (0, 0)], PREAMBLE);
            put(d, FRA_ID, k as u64 + 1);
            put(d, SOW, sow + 6 * k as u64);
        }
        put(&mut sub[0], WN, week as u64);
        put(&mut sub[0], TGD1, (e.tgd / 0.1e-9).round() as i64 as u64 & 0x3ff);
        let toe = (e.toe / 8.0).round() as u64;
        put(&mut sub[1], TOE_MSB, toe >> 15);
        put(&mut sub[2], TOE_LSB, toe & 0x7fff);
        for f in &FIELDS {
            let raw = ((f.get)(e) / unit(f)).round() as i64 as u64 & ((1u64 << width(f.seg)) - 1);
            put(&mut sub[f.sf - 1], f.seg, raw);
        }
        sub.iter().flat_map(interleave).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Ephemeris {
        Ephemeris {
            beidou: true,
            week: 1100,
            toe: 230_400.0,
            toc: 230_400.0,
            sqrt_a: 5282.6,
            e: 0.0007,
            m0: 1.2,
            delta_n: 3.9e-9,
            omega0: -2.1,
            omega: 0.4,
            omega_dot: -6.8e-9,
            i0: 0.96,
            idot: 1.0e-10,
            cuc: 2.0e-6,
            cus: 9.0e-6,
            crc: 180.0,
            crs: 25.0,
            cic: 4.0e-8,
            cis: -5.0e-8,
            af0: 2.5e-4,
            af1: 3.0e-11,
            af2: 0.0,
            tgd: 4.2e-9,
            ..Default::default()
        }
    }

    #[test]
    fn bch_corrects_any_single_error() {
        for v in [0u16, 0x5a5, 0x7ff, 0x123] {
            let info: Vec<u8> = (0..11).map(|k| (v >> (10 - k) & 1) as u8).collect();
            let w = bch_encode(&info);
            assert_eq!(bch_remainder(&w), 0);
            for i in 0..15 {
                let mut bad = w;
                bad[i] ^= 1;
                assert_eq!(bch_decode(&bad).to_vec(), info, "error at {i}");
            }
        }
    }

    /// A frame, either polarity, junk first and one wrong bit per codeword here and there, gives
    /// the ephemeris and the time 311 bits after each subframe's start.
    #[test]
    fn frame_round_trip_both_polarities() {
        let e = sample();
        for inv in [false, true] {
            let mut bits = synth::frame(&e, 1100, 230_430);
            bits[40] ^= 1; // word 2, first codeword
            bits[341] ^= 1; // subframe 2 word 2, second codeword
            let mut d1 = D1::default();
            let mut got = Vec::new();
            for &b in [1u8, 0, 0, 1, 1].iter().chain(&bits) {
                let s = if (b == 1) != inv { -1.0 } else { 1.0 };
                got.extend(d1.push(s));
            }
            // Subframes 1–4 frame (5 has no next preamble).
            assert_eq!(got.len(), 4, "inv {inv}");
            let (week, t, eph) = got[2].clone();
            assert_eq!((week, t), (1100, 230_430.0 + 12.0 + 6.22));
            let back = eph.expect("ephemeris after subframe 3");
            assert!(back.beidou);
            assert_eq!((back.week, back.toe, back.toc), (1100, e.toe, e.toc));
            assert!((back.sqrt_a - e.sqrt_a).abs() < 2f64.powi(-18));
            assert!((back.e - e.e).abs() < 2f64.powi(-32));
            assert!((back.m0 - e.m0).abs() < 2f64.powi(-30) * PI);
            assert!((back.omega - e.omega).abs() < 2f64.powi(-30) * PI);
            assert!((back.omega0 - e.omega0).abs() < 2f64.powi(-30) * PI);
            assert!((back.idot - e.idot).abs() < 2f64.powi(-42) * PI);
            assert!((back.omega_dot - e.omega_dot).abs() < 2f64.powi(-42) * PI);
            assert!((back.af0 - e.af0).abs() < 2f64.powi(-32));
            assert!((back.af1 - e.af1).abs() < 2f64.powi(-49));
            assert!((back.crs - e.crs).abs() < 2f64.powi(-5));
            assert!((back.cis - e.cis).abs() < 2f64.powi(-30));
            assert!((back.tgd - e.tgd).abs() < 0.06e-9);
        }
    }

    /// The fields sit at the ICD positions: the preamble 11100010010 upright on air, the frame ID
    /// after the four reserved bits, the 13-bit week in word 3 and SOW's 12 LSBs opening word 2.
    #[test]
    fn standard_bit_positions() {
        let bits = synth::frame(&sample(), 1100, 230_430);
        assert!(bits.chunks(300).all(|sf| sf[..11] == [1, 1, 1, 0, 0, 0, 1, 0, 0, 1, 0]));
        let sf1 = deinterleave(bits[..300].try_into().unwrap());
        assert_eq!(get(&sf1, [(60, 13), (0, 0)]), 1100);
        assert_eq!(get(&sf1, [(15, 3), (0, 0)]), 1);
        assert_eq!(get(&sf1, [(30, 12), (0, 0)]), 230_430 & 0xfff);
        // Word 2 goes out with its two codewords bit-interleaved: the SOW LSBs on the even bits.
        let sow_lsb: Vec<u8> = (0..11).map(|i| bits[30 + 2 * i]).collect();
        assert_eq!(sow_lsb, sf1[30..41]);
    }

    /// Subframes of two frames (an upload between them) are not mixed into one ephemeris.
    #[test]
    fn subframes_of_two_frames_are_not_combined() {
        let a = synth::frame(&sample(), 1100, 230_430);
        let b = synth::frame(&sample(), 1100, 230_460);
        let mut d1 = D1::default();
        // Subframe 1 of the first frame, then 2–5 of the next.
        let last = a[..300].iter().chain(&b[300..]).filter_map(|&x| d1.push(if x == 1 { -1.0 } else { 1.0 })).last();
        assert!(last.expect("framed").2.is_none());
    }
}
