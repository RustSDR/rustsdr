//! TETRA channel coding: the type-1 → type-5 chain (EN 300 392-2 §8) and the AACH Reed-Muller code.
//!
//! Ported from osmo-tetra `src/lower_mac/` — `crc_simple.c` (AGPL-3.0-or-later, © Holger Hans Peter
//! Freyther), `tetra_conv_enc.c`, `tetra_interleave.c`, `tetra_scramb.c`, `tetra_rm3014.c` and the block
//! table in `tetra_lower_mac.c` (AGPL-3.0-or-later, © Harald Welte).
//!
//! ```text
//! type-1  → +CRC-16 + 4 tail           → type-2
//!         → RCPC 1/4 mother, rate 2/3   → type-3
//!         → block interleave (K, a)     → type-4
//!         → ⊕ colour-code scrambling    → type-5
//! ```
//! The receive side works on soft bits (positive means 1), so the Viterbi decoder sees how sure each
//! bit is.

/// One logical block's sizes: type-1 bits and the interleaver step `a` (EN 300 392-2 §8.2.4.1).
#[derive(Clone, Copy)]
pub struct BlockKind {
    pub type1: usize,
    pub a: usize,
}

/// BSCH (SYNC): 60 type-1 bits, 120 on air.
pub const BSCH: BlockKind = BlockKind { type1: 60, a: 11 };
/// BNCH, SCH/HD and STCH (one half slot): 124 type-1 bits, 216 on air.
pub const HALF: BlockKind = BlockKind { type1: 124, a: 101 };
/// SCH/F (a full slot): 268 type-1 bits, 432 on air.
pub const FULL: BlockKind = BlockKind { type1: 268, a: 103 };

/// The CRC register after running over a block and its (inverted) CRC.
const CRC_OK: u16 = 0x1D0F;

/// CRC-16-CCITT (x^16 + x^12 + x^5 + 1) over bits, MSB first, from 0xFFFF; the block carries it inverted.
pub fn crc16(bits: &[bool]) -> u16 {
    sdr_dsp::crc::crc16_bits(bits.iter().copied(), 0x1021, 0xFFFF)
}

/// The four rate-1/4 mother-code generators over a register whose bit 0 is the newest input:
/// G1 = 1+D+D⁴, G2 = 1+D²+D³+D⁴, G3 = 1+D+D²+D⁴, G4 = 1+D+D³+D⁴ (§8.2.3.1.1).
const GENERATORS: [u8; 4] = [0b10011, 0b11101, 0b10111, 0b11011];

fn parity(x: u8) -> bool {
    x.count_ones() & 1 == 1
}

/// RCPC mother encode (rate 1/4): each input bit yields 4 coded bits.
pub fn conv_encode(type2: &[bool]) -> Vec<bool> {
    let mut reg = 0u8;
    let mut out = Vec::with_capacity(type2.len() * 4);
    for &b in type2 {
        reg = ((reg << 1) | b as u8) & 0x1F;
        out.extend(GENERATORS.iter().map(|&g| parity(reg & g)));
    }
    out
}

/// Rate 2/3 puncturing (§8.2.3.1.3): of every 8 mother bits the 1st, 2nd and 5th are sent.
const KEEP_23: [bool; 8] = [true, true, false, false, true, false, false, false];

pub fn puncture(mother: &[bool]) -> Vec<bool> {
    mother.iter().enumerate().filter(|(i, _)| KEEP_23[i % 8]).map(|(_, &b)| b).collect()
}

/// Soft type-3 bits back to a mother-length stream; punctured positions are 0.0 erasures.
pub fn depuncture(type3: &[f32], type2_len: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; type2_len * 4];
    let mut src = type3.iter();
    for (i, o) in out.iter_mut().enumerate() {
        if KEEP_23[i % 8]
            && let Some(&s) = src.next()
        {
            *o = s;
        }
    }
    out
}

/// Soft-decision Viterbi decode of the rate-1/4 mother code (soft values, positive = 1, 0.0 erasures)
/// to `type2_len` bits. The 4 tail bits end the encoder in state 0, where the trace-back starts.
pub fn viterbi(soft: &[f32], type2_len: usize) -> Vec<bool> {
    const STATES: usize = 16;
    let mut metric = [f32::NEG_INFINITY; STATES];
    metric[0] = 0.0;
    let mut back = vec![[0u8; STATES]; type2_len];
    for (t, chunk) in soft.as_chunks::<4>().0.iter().take(type2_len).enumerate() {
        let mut next = [f32::NEG_INFINITY; STATES];
        let mut nb = [0u8; STATES];
        for (s, &m) in metric.iter().enumerate() {
            if m == f32::NEG_INFINITY {
                continue;
            }
            for bit in 0..2 {
                let reg = (((s << 1) | bit) & 0x1F) as u8;
                let ns = reg as usize & (STATES - 1);
                let bm: f32 =
                    GENERATORS.iter().zip(chunk).map(|(&g, &c)| if parity(reg & g) { c } else { -c }).sum();
                if m + bm > next[ns] {
                    next[ns] = m + bm;
                    nb[ns] = s as u8;
                }
            }
        }
        metric = next;
        back[t] = nb;
    }
    let mut state = 0usize;
    let mut bits = vec![false; type2_len];
    for t in (0..type2_len).rev() {
        bits[t] = state & 1 == 1;
        state = back[t][state] as usize;
    }
    bits
}

/// Block interleaving (§8.2.4.1): type-3 bit i (1-based) goes to position 1 + (a·i mod K).
pub fn interleave<T: Copy + Default>(type3: &[T], a: usize) -> Vec<T> {
    let k = type3.len();
    let mut out = vec![T::default(); k];
    for (i, &b) in type3.iter().enumerate() {
        out[(a * (i + 1)) % k] = b;
    }
    out
}

pub fn deinterleave<T: Copy>(type4: &[T], a: usize) -> Vec<T> {
    let k = type4.len();
    (1..=k).map(|i| type4[(a * i) % k]).collect()
}

/// The scrambling seed of SYNC (BSCH): the cell is not known yet, so its colour code counts as 0.
pub const BSCH_SEED: u32 = 3;

/// The scrambling seed from the extended colour code (MCC, MNC, colour code), §8.2.5.2.
pub fn colour_seed(mcc: u16, mnc: u16, colour_code: u8) -> u32 {
    let ext = (colour_code as u32 & 0x3F) | (mnc as u32 & 0x3FFF) << 6 | (mcc as u32 & 0x3FF) << 20;
    ext << 2 | BSCH_SEED
}

/// The scrambling sequence: a 32-stage Fibonacci LFSR with taps 32 26 23 22 16 12 11 10 8 7 5 4 2 1.
pub fn scrambler(seed: u32) -> impl Iterator<Item = bool> {
    const TAPS: [u32; 14] = [32, 26, 23, 22, 16, 12, 11, 10, 8, 7, 5, 4, 2, 1];
    let mut lfsr = seed;
    std::iter::repeat_with(move || {
        let bit = TAPS.iter().fold(0, |a, &t| a ^ (lfsr >> (32 - t))) & 1;
        lfsr = (lfsr >> 1) | (bit << 31);
        bit == 1
    })
}

pub fn scramble(bits: &[bool], seed: u32) -> Vec<bool> {
    bits.iter().zip(scrambler(seed)).map(|(&b, s)| b ^ s).collect()
}

/// Descrambles soft bits: a scrambling 1 flips the sign.
pub fn descramble(soft: &[f32], seed: u32) -> Vec<f32> {
    soft.iter().zip(scrambler(seed)).map(|(&v, s)| if s { -v } else { v }).collect()
}

/// Full type-1 → type-5 encode of one logical block.
pub fn encode_block(type1: &[bool], kind: BlockKind, seed: u32) -> Vec<bool> {
    debug_assert_eq!(type1.len(), kind.type1);
    let mut type2 = type1.to_vec();
    let crc = !crc16(type1);
    type2.extend((0..16).map(|i| (crc >> (15 - i)) & 1 == 1));
    type2.extend([false; 4]);
    scramble(&interleave(&puncture(&conv_encode(&type2)), kind.a), seed)
}

/// Full type-5 (soft) → type-1 decode. `None` when the CRC fails (noise, or another cell's code).
pub fn decode_block(type5: &[f32], kind: BlockKind, seed: u32) -> Option<Vec<bool>> {
    let type2_len = kind.type1 + 16 + 4;
    let type3 = deinterleave(&descramble(type5, seed), kind.a);
    let type2 = viterbi(&depuncture(&type3, type2_len), type2_len);
    (crc16(&type2[..kind.type1 + 16]) == CRC_OK).then(|| type2[..kind.type1].to_vec())
}

/// Reed-Muller (30,14) generator, the 16 parity columns of each row (§8.2.3.2); the code is systematic.
const RM_GEN: [u16; 14] = [
    0b1001101101100000,
    0b0010110111100000,
    0b1111110000100000,
    0b1110000000111100,
    0b1001100000111010,
    0b0101010000110110,
    0b0010110000101110,
    0b1111111111011111,
    0b1000001100111001,
    0b0100001010110101,
    0b0010000110101101,
    0b0001001001110011,
    0b0000100101101011,
    0b0000010011100111,
];

/// The 30-bit RM codeword of 14 info bits (MSB first: info bits, then parity).
pub fn rm_encode(info: u16) -> u32 {
    let parity = (0..14).filter(|i| info >> (13 - i) & 1 == 1).fold(0u16, |p, i| p ^ RM_GEN[i]);
    (info as u32 & 0x3FFF) << 16 | parity as u32
}

/// The AACH (broadcast block): ACCESS-ASSIGN's 14 bits, RM-coded and scrambled to 30 type-5 bits.
pub fn encode_aach(info: u16, seed: u32) -> Vec<bool> {
    let cw = rm_encode(info);
    scramble(&(0..30).map(|i| cw >> (29 - i) & 1 == 1).collect::<Vec<_>>(), seed)
}

/// Decodes an AACH by picking the nearest codeword (soft correlation over all 2^14); `None` when even
/// that one is more than 3 hard bit errors away (the code corrects 3).
pub fn decode_aach(soft: &[f32], seed: u32) -> Option<u16> {
    let s = descramble(soft, seed);
    let hard = s.iter().fold(0u32, |a, &v| a << 1 | (v > 0.0) as u32);
    if rm_encode((hard >> 16) as u16) == hard {
        return Some((hard >> 16) as u16); // already a codeword: the usual case
    }
    let (info, _) = (0..1u16 << 14)
        .map(|info| {
            let cw = rm_encode(info);
            (info, s.iter().enumerate().map(|(i, &v)| if cw >> (29 - i) & 1 == 1 { v } else { -v }).sum::<f32>())
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    ((rm_encode(info) ^ hard).count_ones() <= 3).then_some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(seed: u64, n: usize) -> Vec<bool> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x & 1 == 1
            })
            .collect()
    }

    fn soft(b: &[bool]) -> Vec<f32> {
        b.iter().map(|&b| if b { 1.0 } else { -1.0 }).collect()
    }

    #[test]
    fn crc_detects_single_flip() {
        let b = bits(1, 124);
        let mut bad = b.clone();
        bad[50] ^= true;
        assert_ne!(crc16(&bad), crc16(&b));
    }

    /// Every block kind round-trips; type-5 lengths are the on-air sizes 120 / 216 / 432.
    #[test]
    fn blocks_round_trip_and_correct_errors() {
        for (kind, on_air) in [(BSCH, 120), (HALF, 216), (FULL, 432)] {
            let t1 = bits(kind.type1 as u64, kind.type1);
            let seed = colour_seed(250, 13, 44);
            let mut t5 = encode_block(&t1, kind, seed);
            assert_eq!(t5.len(), on_air);
            for i in [5, on_air - 9] {
                t5[i] ^= true;
            }
            assert_eq!(decode_block(&soft(&t5), kind, seed), Some(t1), "{on_air}");
            assert!(decode_block(&soft(&t5), kind, colour_seed(250, 13, 45)).is_none(), "wrong colour code");
        }
    }

    /// The extended colour code lands in bits 2..31 of the seed; the BSCH uses colour code 0.
    #[test]
    fn scrambling_seed_layout() {
        assert_eq!(colour_seed(0, 0, 0), BSCH_SEED);
        assert_eq!(colour_seed(250, 13, 44), (44 | 13 << 6 | 250 << 20) << 2 | 3);
    }

    #[test]
    fn interleaver_is_a_permutation() {
        let x: Vec<u16> = (0..432).collect();
        let y = interleave(&x, 103);
        assert_eq!(y[103], 0, "bit 1 goes to position 1 + a");
        assert_eq!(deinterleave(&y, 103), x);
    }

    #[test]
    fn aach_corrects_three_errors() {
        let seed = colour_seed(238, 1000, 5);
        let mut b = encode_aach(0x3123, seed);
        for i in [1, 14, 28] {
            b[i] ^= true;
        }
        assert_eq!(decode_aach(&soft(&b), seed), Some(0x3123));
    }
}
