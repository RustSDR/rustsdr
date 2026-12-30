//! LDPC(174,91): encoder from `generator.dat`, sum-product decoder on `parity.dat` (both from the
//! QEX paper's public-domain reference files). Codeword order: 91 message+CRC bits, then 83 parity.

use std::sync::OnceLock;

pub const N: usize = 174;
pub const K: usize = 91;
const M: usize = N - K;

struct Tables {
    generator: Vec<[u8; K]>,
    /// Check → its bits and, for each, which of the bit's three checks it is.
    checks: Vec<Vec<(usize, usize)>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let generator = include_str!("../data/generator.txt")
            .lines()
            .map(|l| std::array::from_fn(|j| l.as_bytes()[j] - b'0'))
            .collect();
        // One line per codeword bit: the three (1-based) checks it belongs to.
        let mut checks = vec![Vec::new(); M];
        for (n, l) in include_str!("../data/parity.txt").lines().enumerate() {
            for (slot, r) in l.split(' ').enumerate() {
                checks[r.parse::<usize>().unwrap() - 1].push((n, slot));
            }
        }
        Tables { generator, checks }
    })
}

/// The 174-bit codeword for 91 message+CRC bits.
pub fn encode(msg: &[u8; K]) -> [u8; N] {
    let mut cw = [0u8; N];
    cw[..K].copy_from_slice(msg);
    for (p, row) in cw[K..].iter_mut().zip(&tables().generator) {
        *p = row.iter().zip(msg).fold(0, |a, (g, m)| a ^ (g & m));
    }
    cw
}

/// Number of unsatisfied parity checks.
pub fn failed_checks(cw: &[u8; N]) -> usize {
    sdr_dsp::ldpc::failed_checks(&tables().checks, cw)
}

/// Belief propagation. `llr` > 0 means bit 1. Returns the codeword and the number of hard
/// errors (decoded bits that disagree with the sign of their LLR).
pub fn decode(llr: &[f32; N], max_iter: usize) -> Option<([u8; N], usize)> {
    sdr_dsp::ldpc::decode(&tables().checks, llr, max_iter)
}

/// Ordered-statistics decoding ([`sdr_dsp::ldpc::osd`], as in our JS8 decoder): the codeword
/// closest to `llr` near the hard decisions on its most reliable bits, and its hard errors. It
/// always returns a codeword: the caller must check the CRC and how far it is.
pub fn osd(llr: &[f32; N], pairs: usize) -> ([u8; N], usize) {
    // Generator rows: message bit j is codeword bit j plus its parity column.
    let g = &tables().generator;
    let rows: Vec<sdr_dsp::ldpc::Row> = (0..K)
        .map(|j| {
            let mut r = sdr_dsp::ldpc::Row::default();
            for i in (0..M).filter(|i| g[*i][j] == 1).map(|i| K + i).chain([j]) {
                r[i / 64] |= 1 << (i % 64);
            }
            r
        })
        .collect();
    sdr_dsp::ldpc::osd(&rows, llr, pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(seed: usize) -> [u8; K] {
        std::array::from_fn(|i| (i * 7 + seed).is_multiple_of(5) as u8)
    }

    #[test]
    fn generator_and_parity_matrices_agree() {
        assert_eq!(tables().generator.len(), M);
        for row in &tables().checks {
            assert!(row.len() == 6 || row.len() == 7);
        }
        for s in 0..20 {
            assert_eq!(failed_checks(&encode(&msg(s))), 0);
        }
        // Each unit message gives a valid codeword too, so the whole generator is consistent.
        for i in 0..K {
            let mut m = [0u8; K];
            m[i] = 1;
            assert_eq!(failed_checks(&encode(&m)), 0, "column {i}");
        }
    }

    #[test]
    fn corrects_errors() {
        let cw = encode(&msg(3));
        let mut llr: [f32; N] = std::array::from_fn(|i| if cw[i] == 1 { 2.0 } else { -2.0 });
        for i in (0..N).step_by(15) {
            llr[i] = -llr[i] * 0.4;
        }
        let (out, nh) = decode(&llr, 30).expect("decodes");
        assert_eq!(out, cw);
        assert_eq!(nh, 12);
    }

    #[test]
    fn osd_finds_the_codeword_belief_propagation_misses() {
        let cw = encode(&msg(4));
        let mut llr: [f32; N] = std::array::from_fn(|i| if cw[i] == 1 { 3.0 } else { -3.0 });
        // 29 wrong bits, nearly as sure as the right ones: too many for BP, but none among the most reliable.
        for i in (1..N).step_by(6) {
            llr[i] = -llr[i] * 0.9;
        }
        assert!(decode(&llr, 30).is_none_or(|(c, _)| c != cw));
        assert_eq!(osd(&llr, 16), (cw, 29));
    }
}
