//! LDPC(174,87): systematic encoder (table T3) and sum-product decoder (table T4).
//! Codeword order: 87 parity bits, then the 87 message bits.

use std::sync::OnceLock;

struct Tables {
    generator: Vec<[u8; 87]>,
    /// Check r → its codeword bits and, for each, which of the bit's three checks r is.
    checks: Vec<Vec<(usize, usize)>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let generator = include_str!("../data/ldpc_gen.txt")
            .lines()
            .map(|hex| {
                let mut row = [0u8; 87];
                for (j, r) in row.iter_mut().enumerate() {
                    let nib = u8::from_str_radix(&hex[j / 4..j / 4 + 1], 16).unwrap();
                    *r = (nib >> (3 - j % 4)) & 1;
                }
                row
            })
            .collect();
        let checks: Vec<Vec<usize>> = include_str!("../data/ldpc_check.txt")
            .lines()
            .map(|l| l.split(' ').map(|x| x.parse().unwrap()).collect())
            .collect();
        let mut lists = vec![Vec::new(); 174];
        for (r, row) in checks.iter().enumerate() {
            for (k, &n) in row.iter().enumerate() {
                lists[n].push((r, k));
            }
        }
        let bit_checks: Vec<[(usize, usize); 3]> = lists
            .into_iter()
            .map(|l| <[_; 3]>::try_from(l).expect("each bit is in 3 checks"))
            .collect();
        let checks = checks
            .iter()
            .enumerate()
            .map(|(r, row)| {
                row.iter()
                    .map(|&n| (n, bit_checks[n].iter().position(|(c, _)| *c == r).unwrap()))
                    .collect()
            })
            .collect();
        Tables { generator, checks }
    })
}

/// The 87 parity bits for an 87-bit message.
pub fn encode(msg: &[u8]) -> [u8; 87] {
    let mut p = [0u8; 87];
    for (pi, row) in p.iter_mut().zip(&tables().generator) {
        *pi = row.iter().zip(msg).fold(0, |a, (g, m)| a ^ (g & m));
    }
    p
}

/// Belief propagation. `llr` > 0 means bit 1. Returns the codeword and the number of
/// hard errors (decoded bits that disagree with the sign of their LLR).
pub fn decode(llr: &[f32; 174], max_iter: usize) -> Option<([u8; 174], usize)> {
    sdr_dsp::ldpc::decode(&tables().checks, llr, max_iter)
}

/// Ordered-statistics decoding ([`sdr_dsp::ldpc::osd`]): the codeword closest to `llr` near the
/// hard decisions on its most reliable bits, and its hard errors. It always returns a codeword:
/// the caller must check the CRC and how far it is.
pub fn osd(llr: &[f32; 174], pairs: usize) -> ([u8; 174], usize) {
    // Generator rows: message bit j is codeword bit 87 + j plus its parity column.
    let g = &tables().generator;
    let rows: Vec<sdr_dsp::ldpc::Row> = (0..87)
        .map(|j| {
            let mut r = sdr_dsp::ldpc::Row::default();
            for i in (0..87).filter(|i| g[*i][j] == 1).chain([87 + j]) {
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

    #[test]
    fn corrects_errors() {
        let msg: Vec<u8> = (0..87).map(|i| ((i * 7 + 3) % 5 == 0) as u8).collect();
        let parity = encode(&msg);
        let cw: Vec<u8> = parity.iter().chain(&msg).copied().collect();
        let mut llr = [0f32; 174];
        for i in 0..174 {
            llr[i] = if cw[i] == 1 { 2.0 } else { -2.0 };
        }
        // Flip 12 bits with weak confidence.
        for i in (0..174).step_by(15) {
            llr[i] = -llr[i] * 0.4;
        }
        let (out, nh) = decode(&llr, 30).expect("decodes");
        assert_eq!(out.to_vec(), cw);
        assert_eq!(nh, 12);
    }

    #[test]
    fn osd_finds_the_codeword_belief_propagation_misses() {
        let msg: Vec<u8> = (0..87).map(|i| ((i * 11 + 5) % 3 == 0) as u8).collect();
        let cw: Vec<u8> = encode(&msg).iter().chain(&msg).copied().collect();
        let mut llr: [f32; 174] = std::array::from_fn(|i| if cw[i] == 1 { 3.0 } else { -3.0 });
        // 29 wrong bits, nearly as sure as the right ones: too many for BP, but none among the most reliable.
        for i in (1..174).step_by(6) {
            llr[i] = -llr[i] * 0.9;
        }
        assert!(decode(&llr, 30).is_none_or(|(c, _)| c.to_vec() != cw));
        let (out, nh) = osd(&llr, 12);
        assert_eq!(out.to_vec(), cw);
        assert_eq!(nh, 29);
        // Random LLRs: some codeword comes back, far from the input.
        let mut x = 7u32;
        let noise: [f32; 174] = std::array::from_fn(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        });
        let (cw, nh) = osd(&noise, 12);
        assert!(nh > 30, "{nh}");
        assert_eq!(cw[..87], encode(&cw[87..]));
    }
}
