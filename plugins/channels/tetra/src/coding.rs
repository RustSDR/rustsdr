//! TETRA channel coding: the type-1 → type-5 chain (EN 300 392-2 §8), built clean-room from the
//! spec's structural description. Every numeric table the spec marks `[verify]` is implemented at
//! the standard value it gives and flagged with a `shortcut:` note that the exact ETSI clause still
//! has to confirm it. The encoder and decoder here are each other's inverse, so synthetic blocks
//! round-trip through the whole chain (the project's DECT/sonde test style).
//!
//! Stages, in order:
//! ```text
//! type-1  → +CRC-16 + 4 tail           → type-2
//!         → RCPC 1/4 mother + puncture  → type-3
//!         → block interleave            → type-4
//!         → ⊕ colour-code scramble      → type-5
//! ```

/// CRC-16-CCITT (generator x^16 + x^12 + x^5 + 1 = 0x1021), computed over a bit slice MSB-first with
/// init 0xFFFF.
// shortcut: init value / bit-feed order are the common CCITT-FALSE choice; EN 300 392-2 §8.2.1 is the
// authority — confirm the init and feed order against the clause before trusting on-air captures.
pub fn crc16(bits: &[bool]) -> u16 {
    sdr_dsp::crc::crc16_bits(bits.iter().copied(), 0x1021, 0xFFFF)
}

/// Constraint length K = 5 (4 memory bits): the mother code's register holds the current input bit
/// in bit 0 and the 4 previous inputs in bits 1..=4.
pub const K: usize = 5;

/// The four rate-1/4 mother-code generator polynomials, as bitmasks over the 5-bit register.
// shortcut: these are standard K=5 1/4-rate generators (good distance, used widely); EN 300 392-2
// §8.2.3.1 lists the exact TETRA polynomials — swap these for the clause's values before on-air use.
const GENERATORS: [u8; 4] = [0b11001, 0b10111, 0b11101, 0b11011];

fn parity(x: u8) -> bool {
    (x.count_ones() & 1) == 1
}

/// RCPC mother encode (rate 1/4): each input bit yields 4 coded bits. The caller supplies a type-2
/// block whose last 4 bits are the zero tail that flushes the register.
pub fn conv_encode(type2: &[bool]) -> Vec<bool> {
    let mut reg = 0u8;
    let mut out = Vec::with_capacity(type2.len() * 4);
    for &b in type2 {
        reg = ((reg << 1) | b as u8) & 0x1F;
        for g in GENERATORS {
            out.push(parity(reg & g));
        }
    }
    out
}

/// Coding rates we use. Signalling is 2/3; speech sub-blocks would use 8/12 and 8/18 but the demo
/// speech path (see `acelp`) carries its frame through the 2/3 signalling chain for simplicity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    /// Punctured to 2/3: 2 info bits → 3 coded bits.
    R23,
    /// The unpunctured 1/4 mother code (strongest; used by the error-recovery test).
    Mother,
}

/// Period-2 puncturing mask over the 8 mother bits produced by 2 input bits, keeping 3 (→ rate 2/3).
// shortcut: a valid 8→3 puncturing pattern; EN 300 392-2 §8.2.3.1.3 gives the per-rate index lists —
// copy those verbatim before trusting interoperability with real equipment.
const PUNCTURE_23: [bool; 8] = [
    true, false, false, true, false, false, true, false,
];

/// Punctures a mother-code stream to `rate` (type-3). For `R23` the mother length must be a multiple
/// of 8 (i.e. the type-2 length a multiple of 2).
pub fn puncture(mother: &[bool], rate: Rate) -> Vec<bool> {
    match rate {
        Rate::Mother => mother.to_vec(),
        Rate::R23 => mother
            .iter()
            .enumerate()
            .filter(|(i, _)| PUNCTURE_23[i % 8])
            .map(|(_, &b)| b)
            .collect(),
    }
}

/// Depunctures a received type-3 block back to a soft mother-length stream: kept positions take the
/// hard bit as ±1, punctured positions become 0.0 (an erasure the Viterbi decoder ignores).
pub fn depuncture(type3: &[bool], rate: Rate, type2_len: usize) -> Vec<f32> {
    let mother_len = type2_len * 4;
    match rate {
        Rate::Mother => type3.iter().map(|&b| if b { 1.0 } else { -1.0 }).collect(),
        Rate::R23 => {
            let mut out = vec![0.0f32; mother_len];
            let mut src = type3.iter();
            for (i, o) in out.iter_mut().enumerate() {
                if PUNCTURE_23[i % 8]
                    && let Some(&b) = src.next()
                {
                    *o = if b { 1.0 } else { -1.0 };
                }
            }
            out
        }
    }
}

/// Soft-decision Viterbi decode of a rate-1/4 mother-code stream (`soft`, ±1 with 0.0 erasures) back
/// to `type2_len` type-2 bits. The encoder ends in a known zero state (the 4 tail bits), which the
/// decoder uses to pick the final survivor.
pub fn viterbi(soft: &[f32], type2_len: usize) -> Vec<bool> {
    const STATES: usize = 1 << (K - 1); // 16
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
            for bit in [0u8, 1] {
                let reg = (((s << 1) | bit as usize) & 0x1F) as u8;
                let ns = reg as usize & (STATES - 1);
                // Correlation branch metric: expected coded bit ±1 times the soft value.
                let mut bm = 0.0f32;
                for (k, g) in GENERATORS.iter().enumerate() {
                    let exp = if parity(reg & g) { 1.0 } else { -1.0 };
                    bm += exp * chunk[k];
                }
                let cand = m + bm;
                if cand > next[ns] {
                    next[ns] = cand;
                    nb[ns] = s as u8;
                }
            }
        }
        metric = next;
        back[t] = nb;
    }
    // Trace back from state 0 (the tail flushes the register to zero).
    let mut state = 0usize;
    let mut bits = vec![false; type2_len];
    for t in (0..type2_len).rev() {
        let prev = back[t][state] as usize;
        // The input bit is the LSB that moved `prev` to `state`.
        bits[t] = (state & 1) == 1;
        state = prev;
    }
    bits
}

/// A fixed block interleaver: a coprime step permutation over the block length (invertible).
// shortcut: EN 300 392-2 §8.2.4 gives the exact i = f(k) permutations; this coprime-step interleaver
// provides the same time-spreading for round-trip tests but is not the clause's table.
const INTERLEAVE_STEP: usize = 103;

pub fn interleave(type3: &[bool]) -> Vec<bool> {
    let n = type3.len();
    let step = coprime_step(n);
    let mut out = vec![false; n];
    for (k, &b) in type3.iter().enumerate() {
        out[(k * step) % n] = b;
    }
    out
}

pub fn deinterleave(type4: &[bool]) -> Vec<bool> {
    let n = type4.len();
    let step = coprime_step(n);
    let mut out = vec![false; n];
    for (k, o) in out.iter_mut().enumerate() {
        *o = type4[(k * step) % n];
    }
    out
}

/// A step coprime to `n` near `INTERLEAVE_STEP`, so the permutation is a bijection for any length.
fn coprime_step(n: usize) -> usize {
    let mut s = INTERLEAVE_STEP % n.max(1);
    while s < 2 || gcd(s, n) != 1 {
        s += 1;
    }
    s
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The scrambling seed from the cell's extended colour code. BSCH uses colour code 0 (the default
/// seed) so the SYNC PDU is readable before the cell identity is known.
// shortcut: EN 300 392-2 §8.2.5 defines the extended-colour-code derivation and LFSR taps; this mixes
// MCC/MNC/CC into a 32-bit seed for a reproducible PN sequence, which round-trips but is not the clause.
pub fn colour_seed(mcc: u16, mnc: u16, colour_code: u8) -> u32 {
    if colour_code == 0 {
        return 0x0003_0000; // default seed for BSCH (any fixed nonzero constant)
    }
    let ext = (mcc as u32) << 20 | (mnc as u32) << 6 | colour_code as u32;
    // Avalanche so neighbouring colour codes give very different sequences.
    let mut x = ext.wrapping_mul(0x9E37_79B1) ^ 0x5A5A_5A5A;
    x ^= x >> 15;
    x | 1
}

/// XOR a block with the PN sequence from `seed` (a Galois LFSR). Self-inverse, so the same call both
/// scrambles (type-4 → type-5) and descrambles (type-5 → type-4).
pub fn scramble(bits: &[bool], seed: u32) -> Vec<bool> {
    let mut lfsr = seed | 1;
    bits.iter()
        .map(|&b| {
            // 32-bit maximal-length Galois LFSR (taps 0xA3000000).
            let out = lfsr & 1 == 1;
            lfsr >>= 1;
            if out {
                lfsr ^= 0xA300_0000;
            }
            b ^ out
        })
        .collect()
}

/// Full type-1 → type-5 encode of one logical block: add CRC + tail, convolutional-encode, puncture,
/// interleave and scramble. The returned length is deterministic from `type1.len()` and `rate`.
pub fn encode_block(type1: &[bool], rate: Rate, seed: u32) -> Vec<bool> {
    let mut type2 = type1.to_vec();
    let crc = crc16(type1);
    type2.extend((0..16).map(|i| (crc >> (15 - i)) & 1 == 1));
    type2.extend([false; 4]); // tail
    let type3 = puncture(&conv_encode(&type2), rate);
    let type4 = interleave(&type3);
    scramble(&type4, seed)
}

/// The on-air (type-5) length for a `type1_len`-bit block at `rate`.
pub fn type5_len(type1_len: usize, rate: Rate) -> usize {
    let type2 = type1_len + 16 + 4;
    match rate {
        Rate::Mother => type2 * 4,
        Rate::R23 => type2 * 4 * 3 / 8,
    }
}

/// Full type-5 → type-1 decode. Returns `None` if the CRC fails (a bad or enciphered block).
pub fn decode_block(type5: &[bool], type1_len: usize, rate: Rate, seed: u32) -> Option<Vec<bool>> {
    let type2_len = type1_len + 16 + 4;
    let type4 = scramble(type5, seed);
    let type3 = deinterleave(&type4);
    let soft = depuncture(&type3, rate, type2_len);
    let type2 = viterbi(&soft, type2_len);
    let info = &type2[..type1_len];
    let got = (0..16).fold(0u16, |a, i| (a << 1) | type2[type1_len + i] as u16);
    (crc16(info) == got).then(|| info.to_vec())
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

    #[test]
    fn crc_detects_single_flip() {
        let b = bits(1, 124);
        let c = crc16(&b);
        let mut bad = b.clone();
        bad[50] ^= true;
        assert_ne!(crc16(&bad), c, "a flipped bit must change the CRC");
    }

    #[test]
    fn block_round_trips_clean() {
        for len in [60, 124, 268] {
            let t1 = bits(len as u64, len);
            let t5 = encode_block(&t1, Rate::R23, 0x1234_5678);
            assert_eq!(t5.len(), type5_len(len, Rate::R23));
            let back = decode_block(&t5, len, Rate::R23, 0x1234_5678).expect("clean decode");
            assert_eq!(back, t1, "len {len} round-trips");
        }
    }

    #[test]
    fn mother_code_corrects_one_error() {
        let t1 = bits(9, 80);
        let t5 = encode_block(&t1, Rate::Mother, 0xABCD);
        let mut errd = t5.clone();
        errd[30] ^= true; // one channel error
        let back = decode_block(&errd, 80, Rate::Mother, 0xABCD).expect("corrects one error");
        assert_eq!(back, t1);
    }

    #[test]
    fn wrong_seed_fails_crc() {
        let t1 = bits(3, 124);
        let t5 = encode_block(&t1, Rate::R23, 0x1111);
        assert!(decode_block(&t5, 124, Rate::R23, 0x2222).is_none(), "wrong scramble → CRC fails");
    }
}
