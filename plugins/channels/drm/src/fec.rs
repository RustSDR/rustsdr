//! Channel coding for DRM (ETSI ES 201 980 §7): bit I/O, energy dispersal, the FAC/SDC CRCs, the
//! rate-1/6 mother code with its puncturing patterns (Tables 13/14) and a soft Viterbi, the bit and
//! cell interleaver permutation, the 4/16/64-QAM standard mapping and multilevel coding (MLC) with
//! iterated decisions.
//!
//! Ported from SDRangel `modemdrm/drmbitutils.cpp`, `drmconvolutional.cpp`, `drminterleaver.cpp`
//! and `drmmsc.cpp` (GPL-3.0-or-later), © Jon Beniston, M7RCE.

use num_complex::Complex32;

// ---------- Bit I/O (MSB first) ----------

#[derive(Default)]
pub struct BitWriter {
    bits: Vec<u8>,
}

impl BitWriter {
    /// Writes the low `n` bits of `v`, most significant first.
    pub fn put(&mut self, v: u64, n: usize) {
        self.bits.extend((0..n).rev().map(|i| ((v >> i) & 1) as u8));
    }
    pub fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.put(b as u64, 8);
        }
    }
    pub fn len(&self) -> usize {
        self.bits.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bits.is_empty()
    }
    pub fn into_bits(self) -> Vec<u8> {
        self.bits
    }
}

/// Reads bits (MSB first) from a slice.
pub struct BitReader<'a> {
    bits: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bits: &'a [u8]) -> Self {
        Self { bits, pos: 0 }
    }
    pub fn get(&mut self, n: usize) -> Option<u64> {
        let b = self.bits.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(b.iter().fold(0u64, |v, &x| (v << 1) | (x & 1) as u64))
    }
    pub fn remaining(&self) -> usize {
        self.bits.len().saturating_sub(self.pos)
    }
}

/// Packs bits (MSB first) into bytes.
pub fn pack(bits: &[u8]) -> Vec<u8> {
    bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | ((b & 1) << (7 - i)))).collect()
}

/// Unpacks bytes into bits (MSB first).
pub fn unpack(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|&b| (0..8).map(move |i| (b >> (7 - i)) & 1)).collect()
}

// ---------- Energy dispersal and CRC (§7.2.2, annex D) ----------

/// XORs the PRBS x⁹ + x⁵ + 1 (all-ones start) onto one FAC, SDC or MSC block; its own inverse.
pub fn disperse(bits: &mut [u8]) {
    let mut reg: u16 = 0x1ff;
    for b in bits {
        let o = ((reg >> 4) ^ (reg >> 8)) & 1;
        *b ^= o as u8;
        reg = ((reg << 1) & 0x1fe) | o;
    }
}

/// FAC CRC-8: G8 = x⁸ + x⁴ + x³ + x² + 1, all-ones start, inverted result.
pub fn crc8(bits: &[u8]) -> u8 {
    !bits.iter().fold(0xffu8, |c, &b| if (c >> 7) ^ (b & 1) != 0 { (c << 1) ^ 0x1d } else { c << 1 })
}

/// SDC CRC-16: G16 = x¹⁶ + x¹² + x⁵ + 1, all-ones start, inverted result.
pub fn crc16(bits: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_bits(bits.iter().map(|&b| b & 1 == 1), 0x1021, 0xFFFF)
}

// ---------- Convolutional code and puncturing (§7.3) ----------

/// Code rates of the punctured mother code (Table 13).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rate {
    R1_6,
    R1_4,
    R1_3,
    R2_5,
    R1_2,
    R4_7,
    R3_5,
    R2_3,
    R3_4,
    R4_5,
    R7_8,
    R8_9,
}

impl Rate {
    /// (numerator, denominator).
    pub fn frac(self) -> (usize, usize) {
        use Rate::*;
        match self {
            R1_6 => (1, 6),
            R1_4 => (1, 4),
            R1_3 => (1, 3),
            R2_5 => (2, 5),
            R1_2 => (1, 2),
            R4_7 => (4, 7),
            R3_5 => (3, 5),
            R2_3 => (2, 3),
            R3_4 => (3, 4),
            R4_5 => (4, 5),
            R7_8 => (7, 8),
            R8_9 => (8, 9),
        }
    }

    /// Whether mother-code branch `b` is sent for input bit `i`.
    fn sent(self, b: usize, i: usize) -> bool {
        use Rate::*;
        match self {
            R1_6 => true,
            R1_4 => b < 4,
            R1_3 => b < 3,
            R2_5 => b < 2 || (b == 2 && i.is_multiple_of(2)),
            R1_2 => b < 2,
            R4_7 => b == 0 || (b == 1 && i.is_multiple_of(2)) || (b == 2 && i % 4 == 1),
            R3_5 => b == 0 || (b == 1 && i % 3 != 1),
            R2_3 => b == 0 || (b == 1 && i.is_multiple_of(2)),
            R3_4 => b == 0 || (b == 1 && i.is_multiple_of(3)),
            R4_5 => b == 0 || (b == 1 && i.is_multiple_of(4)),
            R7_8 => b == 0 || (b == 1 && i.is_multiple_of(7)),
            R8_9 => b == 0 || (b == 1 && i.is_multiple_of(8)),
        }
    }
}

/// Tail puncturing (Table 14) for residual `r` (0..=11) at tail step 0..6.
fn tail_sent(r: usize, b: usize, step: usize) -> bool {
    match b {
        0 | 1 => true,
        2 => match r {
            0 => false,
            1 => step == 0,
            2 => matches!(step, 0 | 3),
            3 => matches!(step, 0 | 1 | 3),
            4 => matches!(step, 0 | 1 | 3 | 4),
            5 => step < 5,
            _ => true,
        },
        3 => match r {
            7 => step == 0,
            8 => matches!(step, 0 | 3),
            9 => matches!(step, 0 | 1 | 3),
            10 => matches!(step, 0 | 1 | 3 | 5),
            11 => matches!(step, 0 | 1 | 2 | 3 | 5),
            _ => false,
        },
        _ => false,
    }
}

/// Puncturing of one coded block: `n_hi` bits at rate `hi`, then `n_lo` at `lo`, then the six tail
/// bits by Table 14 residual `tail`, or (`None`, the FAC) by the `lo` pattern continued.
#[derive(Clone, Copy, Debug)]
pub struct Punct {
    pub hi: Rate,
    pub n_hi: usize,
    pub lo: Rate,
    pub n_lo: usize,
    pub tail: Option<usize>,
}

const TAIL: usize = 6;

impl Punct {
    pub fn eep(rate: Rate, n: usize, tail: Option<usize>) -> Self {
        Punct { hi: rate, n_hi: 0, lo: rate, n_lo: n, tail }
    }

    pub fn info_len(&self) -> usize {
        self.n_hi + self.n_lo
    }

    fn steps(&self) -> usize {
        self.info_len() + TAIL
    }

    /// Bit b set = mother-code branch b sent at trellis step `step`.
    fn mask(&self, step: usize) -> u8 {
        let n = self.info_len();
        (0..6).filter(|&b| match () {
            _ if step < self.n_hi => self.hi.sent(b, step),
            _ if step < n => self.lo.sent(b, step - self.n_hi),
            _ => match self.tail {
                Some(r) => tail_sent(r, b, step - n),
                None => self.lo.sent(b, step),
            },
        })
        .fold(0, |m, b| m | (1 << b))
    }

    pub fn coded_len(&self) -> usize {
        (0..self.steps()).map(|s| self.mask(s).count_ones() as usize).sum()
    }
}

/// Mother-code generators 133, 171, 145, 133, 171, 145 (octal); bit 6 multiplies the current input.
const GEN: [u32; 6] = [0o133, 0o171, 0o145, 0o133, 0o171, 0o145];

/// The six outputs (bit b = branch b) for input `x` from `state` (a(i−1) in bit 5 … a(i−6) in bit 0).
fn out_word(state: usize, x: usize) -> u8 {
    let reg = (state | (x << 6)) as u32;
    GEN.iter().enumerate().fold(0, |w, (b, &g)| w | ((((reg & g).count_ones() & 1) as u8) << b))
}

/// Encodes `info` plus a zero tail with the rate-1/6 mother code and punctures it.
pub fn encode(info: &[u8], p: &Punct) -> Vec<u8> {
    debug_assert_eq!(info.len(), p.info_len());
    let mut st = 0usize;
    let mut out = Vec::with_capacity(p.coded_len());
    for (step, &x) in info.iter().chain([0u8; TAIL].iter()).enumerate() {
        let (w, m) = (out_word(st, x as usize & 1), p.mask(step));
        out.extend((0..6).filter(|b| m >> b & 1 == 1).map(|b| w >> b & 1));
        st = (st >> 1) | ((x as usize & 1) << 5);
    }
    out
}

/// Soft Viterbi for a [`Punct`] block (positive soft = bit 0), from and to the zero state. `None`
/// if `soft` has the wrong length.
pub fn viterbi(soft: &[f32], p: &Punct) -> Option<Vec<u8>> {
    let steps = p.steps();
    let masks: Vec<u8> = (0..steps).map(|s| p.mask(s)).collect();
    if masks.iter().map(|m| m.count_ones() as usize).sum::<usize>() != soft.len() {
        return None;
    }
    let words: Vec<u8> = (0..128).map(|i| out_word(i >> 1, i & 1)).collect();
    let mut metric = [f32::NEG_INFINITY; 64];
    metric[0] = 0.0;
    let mut dec = vec![0u64; steps];
    let mut it = soft.iter();
    let mut bm = [0f32; 64];
    for (step, &m) in masks.iter().enumerate() {
        let mut r = [0f32; 6];
        for (b, v) in r.iter_mut().enumerate() {
            if m >> b & 1 == 1 {
                *v = *it.next()?;
            }
        }
        for (w, o) in bm.iter_mut().enumerate() {
            *o = (0..6).map(|b| if w >> b & 1 == 0 { r[b] } else { -r[b] }).sum();
        }
        let mut next = [f32::NEG_INFINITY; 64];
        let mut d = 0u64;
        for (ns, nm) in next.iter_mut().enumerate() {
            let x = ns >> 5;
            let s0 = (ns & 31) << 1;
            let m0 = metric[s0] + bm[words[2 * s0 + x] as usize];
            let m1 = metric[s0 | 1] + bm[words[2 * (s0 | 1) + x] as usize];
            if m1 > m0 {
                *nm = m1;
                d |= 1 << ns;
            } else {
                *nm = m0;
            }
        }
        dec[step] = d;
        metric = next;
    }
    let mut bits = vec![0u8; steps];
    let mut st = 0usize;
    for step in (0..steps).rev() {
        bits[step] = (st >> 5) as u8;
        st = ((st & 31) << 1) | (dec[step] >> st & 1) as usize;
    }
    bits.truncate(p.info_len());
    Some(bits)
}

// ---------- Interleaving (§7.6) ----------

/// The DRM interleaver permutation of size `n` with multiplier `t0` (13 or 21 for bits, 5 for cells):
/// the i-th output takes input `perm[i]`.
pub fn permutation(n: usize, t0: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let s = n.next_power_of_two();
    let q = s / 4 - 1;
    let mut out = vec![0usize; n];
    for i in 1..n {
        let mut c = (t0 * out[i - 1] + q) % s;
        while c >= n {
            c = (t0 * c + q) % s;
        }
        out[i] = c;
    }
    out
}

/// Interleaves with multiplier `t0` (0 = no interleaving).
pub fn interleave<T: Copy>(x: &[T], t0: usize) -> Vec<T> {
    if t0 == 0 {
        return x.to_vec();
    }
    permutation(x.len(), t0).iter().map(|&p| x[p]).collect()
}

/// Inverse of [`interleave`].
pub fn deinterleave<T: Copy + Default>(x: &[T], t0: usize) -> Vec<T> {
    if t0 == 0 {
        return x.to_vec();
    }
    let mut out = vec![T::default(); x.len()];
    for (i, &p) in permutation(x.len(), t0).iter().enumerate() {
        out[p] = x[i];
    }
    out
}

// ---------- QAM mapping (§7.4, standard mapping) ----------

/// QAM order: bits per cell is `2*m` where m is bits per axis (= MLC levels).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Qam {
    Q4,
    Q16,
    Q64,
}

impl Qam {
    pub fn bits_per_axis(self) -> usize {
        match self {
            Qam::Q4 => 1,
            Qam::Q16 => 2,
            Qam::Q64 => 3,
        }
    }
    pub fn bits(self) -> usize {
        2 * self.bits_per_axis()
    }
}

/// Axis amplitude of the level bits `c` (bit l = level l) for `q`, unit average cell power.
pub fn amp(q: Qam, c: usize) -> f32 {
    const A16: [[f32; 2]; 2] = [[3.0, -1.0], [1.0, -3.0]];
    const A64: [[[f32; 2]; 2]; 2] = [[[7.0, -1.0], [3.0, -5.0]], [[5.0, -3.0], [1.0, -7.0]]];
    let b = |l: usize| c >> l & 1;
    match q {
        Qam::Q4 => (1.0 - 2.0 * b(0) as f32) * std::f32::consts::FRAC_1_SQRT_2,
        Qam::Q16 => A16[b(0)][b(1)] / 10f32.sqrt(),
        Qam::Q64 => A64[b(0)][b(1)][b(2)] / 42f32.sqrt(),
    }
}

// ---------- Multilevel coding (§7.3.1) ----------

/// One MLC level: its puncturing, its bit-interleaver multiplier (0 = none), and how many of its
/// coded bits form part A (interleaved apart from the rest).
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub punct: Punct,
    pub t0: usize,
    pub split: usize,
}

impl Level {
    pub fn eep(rate: Rate, n: usize, tail: Option<usize>, t0: usize) -> Self {
        Level { punct: Punct::eep(rate, n, tail), t0, split: 0 }
    }

    fn map(&self, coded: &[u8]) -> Vec<u8> {
        let (a, b) = coded.split_at(self.split.min(coded.len()));
        let mut out = interleave(a, self.t0);
        out.extend(interleave(b, self.t0));
        out
    }

    fn unmap(&self, soft: &[f32]) -> Vec<f32> {
        let (a, b) = soft.split_at(self.split.min(soft.len()));
        let mut out = deinterleave(a, self.t0);
        out.extend(deinterleave(b, self.t0));
        out
    }
}

/// Encodes `info[l]` on each level and maps them onto cells (axis bits 2i and 2i+1 of every level).
pub fn mlc_encode(q: Qam, levels: &[Level], info: &[Vec<u8>]) -> Vec<Complex32> {
    let mapped: Vec<Vec<u8>> = levels.iter().zip(info).map(|(l, i)| l.map(&encode(i, &l.punct))).collect();
    let n = mapped[0].len() / 2;
    let axis = |j: usize| amp(q, mapped.iter().enumerate().fold(0, |c, (l, m)| c | (m[j] as usize) << l));
    (0..n).map(|i| Complex32::new(axis(2 * i), axis(2 * i + 1))).collect()
}

/// Decodes MLC cells (equalised, with per-cell reliability `rel`): each level from metrics that
/// take the levels already decided as known, then `passes` more rounds with every other level
/// known, until the decisions settle. `abs` uses |distance| (MSC) instead of its square (SDC).
pub fn mlc_decode(
    q: Qam,
    levels: &[Level],
    cells: &[Complex32],
    rel: &[f32],
    abs: bool,
    passes: usize,
) -> Option<Vec<Vec<u8>>> {
    let nl = levels.len();
    let axes: Vec<f32> = cells.iter().flat_map(|c| [c.re, c.im]).collect();
    let mut info: Vec<Vec<u8>> = vec![Vec::new(); nl];
    let mut known: Vec<Option<Vec<u8>>> = vec![None; nl];
    let decode = |l: usize, known: &mut Vec<Option<Vec<u8>>>, info: &mut Vec<Vec<u8>>| -> Option<()> {
        let soft: Vec<f32> = if q == Qam::Q4 {
            axes.iter().enumerate().map(|(j, &y)| y * rel[j / 2]).collect()
        } else {
            axes.iter()
                .enumerate()
                .map(|(j, &y)| {
                    let mut d = [f32::INFINITY; 2];
                    for c in 0..1usize << nl {
                        if (0..nl).any(|o| o != l && known[o].as_ref().is_some_and(|k| k[j] as usize != c >> o & 1)) {
                            continue;
                        }
                        let e = y - amp(q, c);
                        let e = if abs { e.abs() } else { e * e };
                        let b = c >> l & 1;
                        d[b] = d[b].min(e);
                    }
                    (d[1] - d[0]) * rel[j / 2]
                })
                .collect()
        };
        let lv = &levels[l];
        let bits = viterbi(&lv.unmap(&soft), &lv.punct)?;
        known[l] = Some(lv.map(&encode(&bits, &lv.punct)));
        info[l] = bits;
        Some(())
    };
    for l in 0..nl {
        decode(l, &mut known, &mut info)?;
    }
    if nl > 1 {
        for _ in 0..passes {
            let before = info.clone();
            for l in 0..nl {
                decode(l, &mut known, &mut info)?;
            }
            if info == before {
                break;
            }
        }
    }
    Some(info)
}
