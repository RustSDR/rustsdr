//! Channel coding (ambe.md sections 2, 3, 6.1, 7.1 and 11.5): air bits ↔ info bits.

use crate::tables::{PERM_AMBE2, PERM_DSTAR, PERM_IMBE, VD2_PN};

/// A frame's info bits (`d0` first; 49 for AMBE, 88 for IMBE) and its error counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub d: Vec<bool>,
    /// Errors corrected in the first codeword (4 = detected, uncorrectable).
    pub e0: u32,
    /// Total errors over all codewords.
    pub et: u32,
    /// IMBE: errors in c4 (the first Hamming word); 0 for AMBE.
    pub e4: u32,
}

impl Info {
    /// Clean info bits, as the test vectors give them.
    pub fn clean(d: Vec<bool>) -> Self {
        Self {
            d,
            e0: 0,
            et: 0,
            e4: 0,
        }
    }
}

/// Bits, MSB first → number.
pub fn val(b: &[bool]) -> u32 {
    b.iter().fold(0, |v, &x| v << 1 | x as u32)
}

/// The `n` low bits of `v`, MSB first.
pub fn bits(v: u32, n: usize) -> impl Iterator<Item = bool> {
    (0..n).rev().map(move |i| v >> i & 1 == 1)
}

// ---------- Golay (23,12) and (24,12) ----------

const G23: u32 = 0xC75;

/// 12 data bits → 23-bit codeword: data, then the remainder of data·x^11 by g(x).
pub const fn golay23_encode(d: u32) -> u32 {
    let mut r = (d & 0xFFF) << 11;
    let mut i = 22;
    while i >= 11 {
        if r >> i & 1 == 1 {
            r ^= G23 << (i - 11);
        }
        i -= 1;
    }
    (d & 0xFFF) << 11 | r
}

const fn syndrome(w: u32) -> usize {
    ((golay23_encode(w >> 11) ^ w) & 0x7FF) as usize
}

/// Error pattern of weight 0..3 for each of the 2048 syndromes (the code is perfect).
const PATTERNS: [u32; 2048] = {
    let mut t = [0u32; 2048];
    let mut a = 0;
    while a < 23 {
        t[syndrome(1 << a)] = 1 << a;
        let mut b = a + 1;
        while b < 23 {
            t[syndrome(1 << a | 1 << b)] = 1 << a | 1 << b;
            let mut c = b + 1;
            while c < 23 {
                let e = 1 << a | 1 << b | 1 << c;
                t[syndrome(e)] = e;
                c += 1;
            }
            b += 1;
        }
        a += 1;
    }
    t
};

/// Corrected 23-bit word and the number of bits flipped.
fn golay23_correct(w: u32) -> (u32, u32) {
    let e = PATTERNS[syndrome(w & 0x7F_FFFF)];
    ((w ^ e) & 0x7F_FFFF, e.count_ones())
}

/// A 23-bit word → (12 data bits, errors 0..3).
pub fn golay23_decode(w: u32) -> (u32, u32) {
    let (c, e) = golay23_correct(w);
    (c >> 11, e)
}

/// 12 data bits → 24-bit codeword (the 23-bit word, then even parity).
pub fn golay24_encode(d: u32) -> u32 {
    let c = golay23_encode(d);
    c << 1 | c.count_ones() & 1
}

/// A 24-bit word → (12 data bits, errors 0..4; 4 = detected, not corrected).
pub fn golay24_decode(w: u32) -> (u32, u32) {
    let (c, e) = golay23_correct(w >> 1);
    (c >> 11, e + (c.count_ones() & 1 != w & 1) as u32)
}

// ---------- Hamming (15,11) ----------

const HAM_MASKS: [u32; 4] = [0x7F08, 0x78E4, 0x66D2, 0x55B1];
/// Syndrome of a single error at bit position 0..14.
const HAM_SYN: [u32; 15] = [1, 2, 4, 8, 3, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15];

fn ham_syndrome(w: u32) -> u32 {
    (0..4).fold(0, |s, i| {
        s | ((w & HAM_MASKS[i]).count_ones() & 1) << (3 - i)
    })
}

/// 11 data bits → 15-bit word (data in bits 14..4).
pub fn hamming15_encode(d: u32) -> u32 {
    let w = (d & 0x7FF) << 4;
    w | ham_syndrome(w)
}

/// A 15-bit word → (11 data bits, errors 0..1).
pub fn hamming15_decode(w: u32) -> (u32, u32) {
    let s = ham_syndrome(w);
    match HAM_SYN.iter().position(|&x| x == s) {
        Some(p) => ((w ^ 1 << p) >> 4, 1),
        None => (w >> 4, 0),
    }
}

// ---------- PR modulation ----------

/// Mask bits 1..=n from the first codeword's data `u0`.
pub fn pr_mask(u0: u32, n: usize) -> Vec<bool> {
    let mut p = 16 * u0;
    (0..n)
        .map(|_| {
            p = (173 * p + 13849) % 65536;
            p >> 15 == 1
        })
        .collect()
}

fn xor(b: &mut [bool], m: &[bool]) {
    b.iter_mut().zip(m).for_each(|(x, &y)| *x ^= y);
}

// ---------- AMBE+2 3600x2450 (DMR, dPMR, NXDN, YSF V/D 1) ----------

/// 72 air bits (transmission order) → 49 info bits.
pub fn ambe2450(air: &[bool]) -> Info {
    let mut x = [false; 72];
    for (k, &b) in air.iter().take(72).enumerate() {
        x[PERM_AMBE2[k] as usize] = b;
    }
    let (u0, e0) = golay24_decode(val(&x[..24]));
    xor(&mut x[24..47], &pr_mask(u0, 23));
    let (u1, e1) = golay23_decode(val(&x[24..47]));
    let mut d: Vec<bool> = bits(u0, 12).chain(bits(u1, 12)).collect();
    d.extend_from_slice(&x[47..]);
    Info {
        d,
        e0,
        et: e0 + e1,
        e4: 0,
    }
}

/// 49 info bits → 72 air bits.
pub fn ambe2450_encode(d: &[bool]) -> Vec<bool> {
    let u0 = val(&d[..12]);
    let mut x: Vec<bool> = bits(golay24_encode(u0), 24)
        .chain(bits(golay23_encode(val(&d[12..24])), 23))
        .chain(d[24..49].iter().copied())
        .collect();
    xor(&mut x[24..47], &pr_mask(u0, 23));
    PERM_AMBE2.iter().map(|&i| x[i as usize]).collect()
}

// ---------- YSF V/D mode 2 (AMBE+2 without Golay) ----------

/// 104 VeCH air bits → 49 info bits; `et` counts repetition-code disagreements.
pub fn vd2(air: &[bool]) -> Info {
    let mut x = [false; 104];
    for (k, &b) in air.iter().take(104).enumerate() {
        x[26 * (k % 4) + k / 4] = b;
    }
    x.iter_mut().zip(VD2_PN).for_each(|(b, p)| *b ^= p == 1);
    let mut et = 0;
    let mut d: Vec<bool> = x[..81]
        .chunks(3)
        .map(|t| {
            let ones = t.iter().filter(|&&b| b).count() as u32;
            et += ones.min(3 - ones);
            ones >= 2
        })
        .collect();
    d.extend_from_slice(&x[81..103]);
    Info {
        d,
        e0: 0,
        et,
        e4: 0,
    }
}

/// 49 info bits → 104 VeCH air bits.
pub fn vd2_encode(d: &[bool]) -> Vec<bool> {
    let mut x: Vec<bool> = d[..27].iter().flat_map(|&b| [b; 3]).collect();
    x.extend_from_slice(&d[27..49]);
    x.push(false);
    x.iter_mut().zip(VD2_PN).for_each(|(b, p)| *b ^= p == 1);
    (0..104).map(|k| x[26 * (k % 4) + k / 4]).collect()
}

// ---------- AMBE 3600x2400 (D-STAR) ----------

/// The 9 voice bytes as received → 49 info bits (d24 is B's parity bit, unused).
pub fn dstar(bytes: &[u8]) -> Info {
    let mut x = [false; 72];
    for k in 0..72 {
        x[PERM_DSTAR[k] as usize] = bytes.get(k / 8).is_some_and(|b| b >> (k % 8) & 1 == 1);
    }
    let (u0, e0) = golay24_decode(val(&x[..24]));
    let p47 = x[47];
    xor(&mut x[24..48], &pr_mask(u0, 24));
    let (u1, e1) = golay24_decode(val(&x[24..48]));
    let mut d: Vec<bool> = bits(u0, 12).chain(bits(u1, 12)).collect();
    d.push(p47);
    d.extend_from_slice(&x[48..]);
    Info {
        d,
        e0,
        et: e0 + e1,
        e4: 0,
    }
}

/// 49 info bits → 9 voice bytes (d24 is recomputed).
pub fn dstar_encode(d: &[bool]) -> [u8; 9] {
    let u0 = val(&d[..12]);
    let mut x: Vec<bool> = bits(golay24_encode(u0), 24)
        .chain(bits(golay24_encode(val(&d[12..24])), 24))
        .chain(d[25..49].iter().copied())
        .collect();
    xor(&mut x[24..48], &pr_mask(u0, 24));
    let mut out = [0u8; 9];
    for k in 0..72 {
        out[k / 8] |= (x[PERM_DSTAR[k] as usize] as u8) << (k % 8);
    }
    out
}

// ---------- IMBE 7200x4400 (P25 Phase 1, YSF voice FR) ----------

/// Code word lengths c0..c7 and where each takes its PR mask bits.
const IMBE_WORDS: [(usize, usize); 8] = [
    (23, 0),
    (23, 0),
    (23, 23),
    (23, 46),
    (15, 69),
    (15, 84),
    (15, 99),
    (7, 0),
];

/// 144 air bits → 88 info bits.
pub fn imbe(air: &[bool]) -> Info {
    let mut x = [false; 144];
    for (k, &b) in air.iter().take(144).enumerate() {
        x[PERM_IMBE[k] as usize] = b;
    }
    let (u0, e0) = golay23_decode(val(&x[..23]));
    let mask = pr_mask(u0, 114);
    let mut d: Vec<bool> = bits(u0, 12).collect();
    let (mut et, mut e4, mut at) = (e0, 0, 23);
    for (i, &(n, m)) in IMBE_WORDS.iter().enumerate().skip(1) {
        let w = &mut x[at..at + n];
        if i < 7 {
            xor(w, &mask[m..m + n]);
        }
        let (u, e, k) = match n {
            23 => {
                let (u, e) = golay23_decode(val(w));
                (u, e, 12)
            }
            15 => {
                let (u, e) = hamming15_decode(val(w));
                (u, e, 11)
            }
            _ => (val(w), 0, 7),
        };
        if i == 4 {
            e4 = e;
        }
        et += e;
        d.extend(bits(u, k));
        at += n;
    }
    Info { d, e0, et, e4 }
}

/// 88 info bits → 144 air bits.
pub fn imbe_encode(d: &[bool]) -> Vec<bool> {
    let u0 = val(&d[..12]);
    let mask = pr_mask(u0, 114);
    let mut x: Vec<bool> = bits(golay23_encode(u0), 23).collect();
    let mut at = 12;
    for (i, &(n, m)) in IMBE_WORDS.iter().enumerate().skip(1) {
        let k = [0, 12, 12, 12, 11, 11, 11, 7][i];
        let u = val(&d[at..at + k]);
        at += k;
        let mut w: Vec<bool> = match n {
            23 => bits(golay23_encode(u), 23).collect(),
            15 => bits(hamming15_encode(u), 15).collect(),
            _ => bits(u, 7).collect(),
        };
        if i < 7 {
            xor(&mut w, &mask[m..m + n]);
        }
        x.extend(w);
    }
    PERM_IMBE.iter().map(|&i| x[i as usize]).collect()
}
