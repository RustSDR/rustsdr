//! JT9 framing (WSJT-X `gen9.f90`, `entail.f90`, `encode232.f90`, `interleave9.f90`,
//! `jt9sync.f90`): the 72-bit message and a 31-bit zero tail → WSPR's K=32 r=1/2 convolutional
//! code (206 bits) → bit-reversal interleaver → 3 bits per symbol → Gray code → 69 data symbols on
//! tones 1–8, and the sync tone (tone 0) on 16 of the 85 symbols. One-minute JT9 only.

use sdr_dsp::ln_i0;
use wspr::fec;

/// 1: the sync tone; 0: a data symbol.
#[rustfmt::skip]
pub const SYNC: [u8; 85] = [
    1,1,0,0,1,0,0,0,0,1,0,0,0,0,0,1,0,0,0,0,
    0,0,1,0,0,0,0,0,0,0,0,0,1,0,1,0,0,0,0,0,
    0,0,0,0,0,0,0,0,0,0,1,1,0,0,1,0,0,0,0,1,
    0,0,0,0,0,1,0,0,0,0,0,0,1,0,0,0,0,0,0,0,
    0,0,1,0,1,
];

const NBITS: usize = 206;
/// Fano steps before giving up on a candidate (as WSPR's decoder).
const FANO_CYCLES: usize = 400_000;

fn bits72(dat: &[u8; 12]) -> Vec<u8> {
    dat.iter().flat_map(|d| (0..6).rev().map(move |i| d >> i & 1)).collect()
}

/// The 85 tone numbers for twelve 6-bit message symbols.
pub fn tones(dat: &[u8; 12]) -> [u8; 85] {
    let enc = fec::encode_bits(&bits72(dat));
    let mut ch = [0u8; NBITS + 1];
    for (b, j) in enc.iter().zip(fec::order_n(NBITS)) {
        ch[j] = *b;
    }
    let mut k = 0;
    SYNC.map(|y| {
        if y == 1 {
            0
        } else {
            let d = ch[3 * k] << 2 | ch[3 * k + 1] << 1 | ch[3 * k + 2];
            k += 1;
            (d ^ (d >> 1)) + 1
        }
    })
}

/// Tone powers (tones 0–8 for each of the 85 symbols, one symbol's correlation each) → the twelve
/// message symbols, by soft bits and the Fano decoder. Also returns the hard bit errors corrected.
pub fn decode(s2: &[Vec<f32>]) -> Option<([u8; 12], usize)> {
    let data: Vec<&[f32]> = s2.iter().zip(SYNC).filter(|(_, y)| *y == 0).map(|(p, _)| &p[1..9]).collect();
    // Noise per tone: the other seven tones; signal: the strongest one.
    let (mut strong, mut noise) = (0f64, 0f64);
    for p in &data {
        let max = p.iter().copied().fold(0f32, f32::max) as f64;
        strong += max;
        noise += (p.iter().sum::<f32>() as f64 - max) / 7.0;
    }
    let (strong, noise) = (strong / data.len() as f64, noise / data.len() as f64);
    if noise <= 0.0 {
        return None;
    }
    let amp = (strong - noise).max(0.05 * noise).sqrt();
    let mut ch = vec![0f32; NBITS + 1];
    for (k, p) in data.iter().enumerate() {
        // Log-likelihood of each tone, then per bit the sum over tones whose symbol has it set.
        let m: Vec<f64> = p.iter().map(|x| ln_i0(2.0 * amp * (*x as f64).sqrt() / noise)).collect();
        let top = m.iter().copied().fold(f64::MIN, f64::max);
        for (b, c) in ch[3 * k..3 * k + 3].iter_mut().enumerate() {
            let (mut one, mut zero) = (0f64, 0f64);
            for (g, mg) in m.iter().enumerate() {
                let d = ungray(g as u8);
                let e = (mg - top).exp();
                if d >> (2 - b) & 1 == 1 { one += e } else { zero += e }
            }
            *c = (one.max(1e-300) / zero.max(1e-300)).ln() as f32;
        }
    }
    let llr: Vec<f32> = fec::order_n(NBITS).iter().map(|j| ch[*j]).collect();
    let bits = fec::fano_bits(&llr, 72, FANO_CYCLES)?;
    let dat: [u8; 12] = std::array::from_fn(|i| bits[6 * i..6 * i + 6].iter().fold(0, |a, b| a << 1 | b));
    let enc = fec::encode_bits(&bits);
    let errors = enc.iter().zip(&llr).filter(|(b, l)| (**b == 1) != (**l > 0.0)).count();
    Some((dat, errors))
}

fn ungray(mut n: u8) -> u8 {
    let mut s = n >> 1;
    while s != 0 {
        n ^= s;
        s >>= 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_and_code() {
        let dat = crate::pack("CQ K1ABC FN42");
        let t = tones(&dat);
        assert_eq!(SYNC.iter().filter(|y| **y == 1).count(), 16);
        assert!(t.iter().zip(SYNC).all(|(t, y)| (y == 1) == (*t == 0) && *t < 9));
        // Clean powers: the sent tone 1, the others 0 → the message back, nothing corrected.
        let s2: Vec<Vec<f32>> = t.iter().map(|t| (0..9).map(|k| if k == *t as usize { 100.0 } else { 1.0 }).collect()).collect();
        assert_eq!(decode(&s2), Some((dat, 0)));
    }
}
