//! DVB-S2 physical layer (EN 302 307-1 §5.4–5.5): QPSK, 8PSK, 16APSK and 32APSK mapping with the
//! bit interleaver, the PLHEADER (SOF and the PLS code, π/2-BPSK), pilot blocks and PL scrambling.
//!
//! The PLS code construction and the PL scrambling sequence are ported from leandvb
//! (`leansdr/dvbs2.h`, `s2_plscodes`, `s2_scrambling`; © Pierre Brugere (pabr), GPL-3.0), and
//! the APSK point order from its `sdr.h` (`cstln_lut`).

use num_complex::Complex32;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_4, TAU};
use std::sync::OnceLock;

pub const SLOT: usize = 90;
pub const PILOT_LEN: usize = 36;
const SOF: u32 = 0x18D_2E82;
const PLS_SCRAMBLING: u64 = 0x719D_83C9_5342_2DFA;
/// The longest payload after a header: 360 slots and 22 pilot blocks.
pub const MAX_PAYLOAD: usize = 360 * SLOT + 22 * PILOT_LEN;

pub const RATES: [&str; 11] = ["1/4", "1/3", "2/5", "1/2", "3/5", "2/3", "3/4", "4/5", "5/6", "8/9", "9/10"];

/// What a PLHEADER announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pls {
    pub modcod: u8,
    pub short: bool,
    pub pilots: bool,
}

impl Pls {
    pub fn from_code(c: u8) -> Self {
        Self { modcod: c >> 2, short: c & 2 != 0, pilots: c & 1 != 0 }
    }
    pub fn code(self) -> u8 {
        self.modcod << 2 | (self.short as u8) << 1 | self.pilots as u8
    }
    /// Bits per symbol (APSK too, for the frame length); `None` for the reserved MODCODs 29–31.
    pub fn bits(self) -> Option<usize> {
        match self.modcod {
            0..=11 => Some(2),
            12..=17 => Some(3),
            18..=23 => Some(4),
            24..=28 => Some(5),
            _ => None,
        }
    }
    /// The code rate (index into [`RATES`]); `None` for dummy frames and reserved MODCODs.
    pub fn rate(self) -> Option<usize> {
        let m = self.modcod as usize;
        match m {
            1..=11 => Some(m - 1),
            12..=17 => Some([4, 5, 6, 8, 9, 10][m - 12]),
            18..=23 => Some(m - 13),
            24..=28 => Some(m - 18),
            _ => None,
        }
    }
    pub fn n(self) -> usize {
        if self.short { 16_200 } else { 64_800 }
    }
    /// Payload slots; a dummy frame (MODCOD 0) has 36.
    pub fn slots(self) -> Option<usize> {
        if self.modcod == 0 { Some(36) } else { Some(self.n() / self.bits()? / SLOT) }
    }
    fn pilot_blocks(self, slots: usize) -> usize {
        if self.pilots { (slots - 1) / 16 } else { 0 }
    }
    /// Symbols from this header to the next.
    pub fn symbols(self) -> Option<usize> {
        let s = self.slots()?;
        Some(SLOT + s * SLOT + self.pilot_blocks(s) * PILOT_LEN)
    }
    /// "QPSK 4/5", "8PSK 2/3", "16APSK 3/4", "dummy".
    pub fn name(self) -> String {
        match (self.bits(), self.rate()) {
            (Some(b), Some(r)) => format!("{} {}", ["QPSK", "8PSK", "16APSK", "32APSK"][b - 2], RATES[r]),
            _ if self.modcod == 0 => "dummy".into(),
            _ => "reserved".into(),
        }
    }
}

/// π/2-BPSK: even symbols on the (1+j) diagonal, odd ones on (−1+j).
fn half_pi_bpsk(i: usize, bit: u64) -> Complex32 {
    let a = if bit == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 };
    if i.is_multiple_of(2) { Complex32::new(a, a) } else { Complex32::new(-a, a) }
}

/// The 64-bit PLS code of a 7-bit PLS field (first bit sent in the top bit).
fn pls_code(index: u8) -> u64 {
    const G: [u32; 6] = [0x5555_5555, 0x3333_3333, 0x0F0F_0F0F, 0x00FF_00FF, 0x0000_FFFF, 0xFFFF_FFFF];
    let y = (0..6).filter(|r| index >> (6 - r) & 1 == 1).fold(0u32, |y, r| y ^ G[r]);
    let code = (0..32).rev().fold(0u64, |c, bit| {
        let yi = (y >> bit & 1) as u64;
        c << 2 | yi << 1 | (yi ^ (index & 1) as u64)
    });
    code ^ PLS_SCRAMBLING
}

/// The 90 header symbols of every PLS field, by code.
pub fn headers() -> &'static [[Complex32; SLOT]; 128] {
    static H: OnceLock<Box<[[Complex32; SLOT]; 128]>> = OnceLock::new();
    H.get_or_init(|| {
        Box::new(std::array::from_fn(|c| {
            let code = pls_code(c as u8);
            std::array::from_fn(|i| {
                let bit = if i < 26 { (SOF >> (25 - i) & 1) as u64 } else { code >> (63 - (i - 26)) & 1 };
                half_pi_bpsk(i, bit)
            })
        }))
    })
}

/// PL scrambling R(i) ∈ 0..4 (a turn of R·90°) for i = 0.. after each header (Gold code n = 0).
pub fn scrambling() -> &'static [u8] {
    static R: OnceLock<Vec<u8>> = OnceLock::new();
    R.get_or_init(|| {
        let lfsr_x = |x: u32| ((((x >> 7) ^ x) & 1) << 18 | x) >> 1;
        let lfsr_y = |y: u32| ((((y >> 10) ^ (y >> 7) ^ (y >> 5) ^ y) & 1) << 18 | y) >> 1;
        let (mut x, mut y) = (1u32, 0x3FFFFu32);
        let z: Vec<u8> = (0..131_072 + MAX_PAYLOAD)
            .map(|_| {
                let z = ((x ^ y) & 1) as u8;
                (x, y) = (lfsr_x(x), lfsr_y(y));
                z
            })
            .collect();
        (0..MAX_PAYLOAD).map(|i| 2 * z[i + 131_072] + z[i]).collect()
    })
}

/// j^r.
pub fn quarter(r: u8) -> Complex32 {
    [Complex32::new(1.0, 0.0), Complex32::new(0.0, 1.0), Complex32::new(-1.0, 0.0), Complex32::new(0.0, -1.0)][r as usize & 3]
}

pub fn pilot() -> Complex32 {
    Complex32::new(FRAC_1_SQRT_2, FRAC_1_SQRT_2)
}

/// 8PSK point of bits (b0 b1 b2), figure 10: in eighths of a turn.
const PSK8: [u8; 8] = [1, 0, 4, 5, 2, 7, 3, 6];
/// APSK points of bits (b0 b1 …), figures 12 and 13: ring (0 = inner: 4 points, 1: 12, 2: 16)
/// and the angle in steps of that ring (1/4, 1/12 or 1/16 of a turn).
const APSK16: [(u8, f32); 16] = [(1, 1.5), (1, 10.5), (1, 4.5), (1, 7.5), (1, 0.5), (1, 11.5), (1, 5.5), (1, 6.5), (1, 2.5), (1, 9.5), (1, 3.5), (1, 8.5), (0, 0.5), (0, 3.5), (0, 1.5), (0, 2.5)];
const APSK32: [(u8, f32); 32] = [
    (1, 1.5), (1, 2.5), (1, 10.5), (1, 9.5), (1, 4.5), (1, 3.5), (1, 7.5), (1, 8.5),
    (2, 1.0), (2, 3.0), (2, 14.0), (2, 12.0), (2, 6.0), (2, 4.0), (2, 9.0), (2, 11.0),
    (1, 0.5), (0, 0.5), (1, 11.5), (0, 3.5), (1, 5.5), (0, 1.5), (1, 6.5), (0, 2.5),
    (2, 0.0), (2, 2.0), (2, 15.0), (2, 13.0), (2, 7.0), (2, 5.0), (2, 8.0), (2, 10.0),
];

/// The constellation of a MODCOD, by bit pattern (b0 the top bit), average energy 1 (§5.4).
/// APSK ring ratios by code rate: tables 9 and 10.
pub fn points(pls: Pls) -> Vec<Complex32> {
    let (bits, rate) = (pls.bits().expect("a MODCOD"), pls.rate().unwrap_or(10));
    let apsk = |table: &[(u8, f32)], radii: [f32; 3]| -> Vec<Complex32> {
        let p: Vec<Complex32> = table.iter().map(|&(ring, a)| Complex32::from_polar(radii[ring as usize], TAU * a / [4.0, 12.0, 16.0][ring as usize])).collect();
        let rms = (p.iter().map(|c| c.norm_sqr()).sum::<f32>() / p.len() as f32).sqrt();
        p.iter().map(|c| c / rms).collect()
    };
    match bits {
        2 => (0..4).map(|s| Complex32::new(if s & 2 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 }, if s & 1 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 })).collect(),
        3 => PSK8.iter().map(|&e| Complex32::from_polar(1.0, e as f32 * FRAC_PI_4)).collect(),
        4 => apsk(&APSK16, [1.0, [3.15, 2.85, 2.75, 2.70, 2.60, 2.57][rate.clamp(5, 10) - 5], 0.0]),
        _ => {
            let r = rate.clamp(6, 10) - 6;
            apsk(&APSK32, [1.0, [2.84, 2.72, 2.64, 2.54, 2.53][r], [5.27, 4.87, 4.64, 4.33, 4.30][r]])
        }
    }
}

/// Where symbol `s`'s bit `b` (0 = first) sits in the FEC frame: QPSK pairs in order; 8PSK,
/// 16APSK and 32APSK written down 3, 4 or 5 columns and read across (8PSK 3/5 reads the columns
/// the other way, table 7).
fn bit_index(pls: Pls, rows: usize, s: usize, b: usize) -> usize {
    match (pls.bits(), pls.rate()) {
        (Some(2), _) => 2 * s + b,
        (Some(3), Some(4)) => (2 - b) * rows + s,
        _ => b * rows + s,
    }
}

/// A FEC frame's bits → its symbols.
pub fn map(pls: Pls, frame: &[u8]) -> Vec<Complex32> {
    let bits = pls.bits().expect("a MODCOD");
    let pts = points(pls);
    let rows = frame.len() / bits;
    (0..rows).map(|s| pts[(0..bits).fold(0, |a, b| a << 1 | frame[bit_index(pls, rows, s, b)] as usize)]).collect()
}

/// Soft bits (> 0 for 1) of descrambled, phase-corrected symbols at unit average energy, in
/// FEC-frame order. Max-log: the nearest point with the bit clear against the nearest with it set.
pub fn demap(pls: Pls, syms: &[Complex32]) -> Vec<f32> {
    let bits = pls.bits().expect("a MODCOD");
    let rows = syms.len();
    let mut llr = vec![0f32; rows * bits];
    let points = points(pls);
    let mut d = vec![0f32; points.len()];
    for (s, y) in syms.iter().enumerate() {
        d.iter_mut().zip(&points).for_each(|(d, c)| *d = (y - c).norm_sqr());
        for b in 0..bits {
            let mask = 1 << (bits - 1 - b);
            let nearest = |set: bool| d.iter().enumerate().filter(|(p, _)| (p & mask != 0) == set).map(|(_, &v)| v).fold(f32::MAX, f32::min);
            llr[bit_index(pls, rows, s, b)] = nearest(false) - nearest(true);
        }
    }
    llr
}

/// Header, then the payload with a pilot block after every 16 slots (if on), all of it after
/// the header scrambled.
pub fn frame(pls: Pls, payload: &[Complex32]) -> Vec<Complex32> {
    let mut out = headers()[pls.code() as usize].to_vec();
    let r = scrambling();
    let mut i = 0;
    for (k, slot) in payload.chunks(SLOT).enumerate() {
        if pls.pilots && k > 0 && k % 16 == 0 {
            out.extend((0..PILOT_LEN).map(|_| pilot()));
        }
        out.extend_from_slice(slot);
    }
    for s in &mut out[SLOT..] {
        *s *= quarter(r[i]);
        i += 1;
    }
    out
}

/// Whether payload position `i` (counted after the header, pilots included) is a pilot symbol.
pub fn is_pilot(pls: Pls, i: usize) -> bool {
    pls.pilots && i % (16 * SLOT + PILOT_LEN) >= 16 * SLOT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_lengths() {
        let p = |m: u8, short: bool, pilots: bool| Pls { modcod: m, short, pilots }.symbols().unwrap();
        assert_eq!(p(4, false, false), 90 + 32_400);
        assert_eq!(p(4, false, true), 90 + 32_400 + 22 * 36);
        assert_eq!(p(4, true, true), 90 + 8100 + 5 * 36);
        assert_eq!(p(13, true, false), 90 + 5400);
        assert_eq!(p(0, false, false), 3330);
        assert_eq!(Pls::from_code(Pls { modcod: 13, short: true, pilots: true }.code()), Pls { modcod: 13, short: true, pilots: true });
    }

    #[test]
    fn pls_codes_are_far_apart_and_scrambling_is_quaternary() {
        let h = headers();
        // SOF is common; the PLS codes differ in at least 32 of 64 places (first-order Reed–Muller).
        for a in 0..128 {
            for b in a + 1..128 {
                assert_eq!(h[a][..26], h[b][..26]);
                let d = (26..90).filter(|&i| (h[a][i] - h[b][i]).norm() > 0.1).count();
                assert!(d >= 32, "{a} {b}: {d}");
            }
        }
        // The first SOF symbol is bit 0 at index 0: (1+j)/√2.
        assert!((h[0][0] - pilot()).norm() < 1e-6);
        let r = scrambling();
        assert!(r.iter().all(|&v| v < 4));
        assert!((0..4).all(|v| r.iter().filter(|&&x| x == v).count() > MAX_PAYLOAD / 5));
    }

    #[test]
    fn apsk_rings_and_energy() {
        let radii = |modcod: u8| {
            let p = points(Pls { modcod, short: false, pilots: false });
            assert!((p.iter().map(|c| c.norm_sqr()).sum::<f32>() / p.len() as f32 - 1.0).abs() < 1e-5);
            let mut r: Vec<f32> = p.iter().map(|c| c.norm()).collect();
            r.sort_by(f32::total_cmp);
            r.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
            (p, r)
        };
        // 16APSK 2/3: 4 + 12 points, γ = 3.15; 0000 on the outer ring at 45°, 1100 on the inner.
        let (p, r) = radii(18);
        assert_eq!(r.len(), 2);
        assert!((r[1] / r[0] - 3.15).abs() < 1e-4);
        assert!((p[0].arg() - FRAC_PI_4).abs() < 1e-5 && (p[0].norm() - r[1]).abs() < 1e-5 && (p[12].norm() - r[0]).abs() < 1e-5);
        // 32APSK 9/10: 4 + 12 + 16 points, γ1 = 2.53, γ2 = 4.30.
        let (p, r) = radii(28);
        assert_eq!(r.len(), 3);
        assert!((r[1] / r[0] - 2.53).abs() < 1e-4 && (r[2] / r[0] - 4.30).abs() < 1e-4);
        assert_eq!(p.iter().filter(|c| (c.norm() - r[2]).abs() < 1e-4).count(), 16);
        // Every point is distinct, and the set survives a quarter turn (the PL scrambling).
        for c in &p {
            assert_eq!(p.iter().filter(|d| (*d - c).norm() < 1e-4).count(), 1);
            assert!(p.iter().any(|d| (d - c * quarter(1)).norm() < 1e-4));
        }
    }

    #[test]
    fn map_demap_round_trip_and_pilot_positions() {
        let all = [4, 12, 13, 18, 23, 24, 28].map(|modcod| Pls { modcod, short: true, pilots: modcod != 4 });
        for pls in all {
            let bits: Vec<u8> = (0..pls.n()).map(|i| ((i * 31 + i / 7) % 3 == 0) as u8).collect();
            let syms = map(pls, &bits);
            assert_eq!(syms.len() * pls.bits().unwrap(), pls.n());
            let back: Vec<u8> = demap(pls, &syms).iter().map(|&l| (l > 0.0) as u8).collect();
            assert_eq!(back, bits, "{pls:?}");
            let f = frame(pls, &syms);
            assert_eq!(f.len(), pls.symbols().unwrap());
            let r = scrambling();
            for (i, s) in f[SLOT..].iter().enumerate() {
                if is_pilot(pls, i) {
                    assert!((s * quarter(r[i]).conj() - pilot()).norm() < 1e-5, "{i}");
                }
            }
        }
    }
}
