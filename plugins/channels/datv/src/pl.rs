//! DVB-S2 physical layer (EN 302 307-1 §5.4–5.5): QPSK and 8PSK mapping with the 8PSK bit
//! interleaver, the PLHEADER (SOF and the PLS code, π/2-BPSK), pilot blocks and PL scrambling.
//!
//! The PLS code construction and the PL scrambling sequence are ported from leandvb
//! (`leansdr/dvbs2.h`, `s2_plscodes`, `s2_scrambling`; © Pierre Brugere (pabr), GPL-3.0).

use num_complex::Complex32;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_4};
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
    /// The code rate (index into [`RATES`]) of the QPSK and 8PSK MODCODs RustSDR decodes.
    pub fn rate(self) -> Option<usize> {
        match self.modcod {
            1..=11 => Some(self.modcod as usize - 1),
            12..=17 => Some([4, 5, 6, 8, 9, 10][self.modcod as usize - 12]),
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
    /// "QPSK 4/5", "8PSK 2/3", "dummy", "16APSK".
    pub fn name(self) -> String {
        match (self.modcod, self.rate()) {
            (0, _) => "dummy".into(),
            (1..=11, Some(r)) => format!("QPSK {}", RATES[r]),
            (_, Some(r)) => format!("8PSK {}", RATES[r]),
            (18..=23, _) => "16APSK".into(),
            _ => "32APSK".into(),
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

fn point(bits: usize, sym: usize) -> Complex32 {
    if bits == 2 {
        Complex32::new(if sym & 2 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 }, if sym & 1 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 })
    } else {
        Complex32::from_polar(1.0, PSK8[sym] as f32 * FRAC_PI_4)
    }
}

/// Where symbol `s`'s bit `b` (0 = first) sits in the FEC frame: QPSK pairs in order; 8PSK
/// written down 3 columns and read across (8PSK 3/5 reads the columns the other way).
fn bit_index(pls: Pls, rows: usize, s: usize, b: usize) -> usize {
    match (pls.bits(), pls.rate()) {
        (Some(2), _) => 2 * s + b,
        (_, Some(4)) => (2 - b) * rows + s,
        _ => b * rows + s,
    }
}

/// A FEC frame's bits → its symbols (QPSK or 8PSK).
pub fn map(pls: Pls, frame: &[u8]) -> Vec<Complex32> {
    let bits = pls.bits().expect("QPSK or 8PSK");
    let rows = frame.len() / bits;
    (0..rows).map(|s| point(bits, (0..bits).fold(0, |a, b| a << 1 | frame[bit_index(pls, rows, s, b)] as usize))).collect()
}

/// Soft bits (> 0 for 1) of descrambled, phase-corrected symbols, in FEC-frame order. 8PSK is
/// max-log: the best point with the bit set against the best without.
pub fn demap(pls: Pls, syms: &[Complex32]) -> Vec<f32> {
    let bits = pls.bits().expect("QPSK or 8PSK");
    let rows = syms.len();
    let mut llr = vec![0f32; rows * bits];
    let points: Vec<Complex32> = (0..1 << bits).map(|p| point(bits, p)).collect();
    for (s, y) in syms.iter().enumerate() {
        for b in 0..bits {
            let mask = 1 << (bits - 1 - b);
            let best = |set: bool| points.iter().enumerate().filter(|(p, _)| (p & mask != 0) == set).map(|(_, c)| (y * c.conj()).re).fold(f32::MIN, f32::max);
            llr[bit_index(pls, rows, s, b)] = 2.0 * (best(true) - best(false));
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
    fn map_demap_round_trip_and_pilot_positions() {
        for pls in [Pls { modcod: 4, short: true, pilots: false }, Pls { modcod: 12, short: true, pilots: true }, Pls { modcod: 13, short: true, pilots: true }] {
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
