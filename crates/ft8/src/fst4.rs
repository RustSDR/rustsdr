//! FST4 and FST4W codes (WSJT-X `lib/fst4`, GPL-3.0): LDPC(240,101) carrying 77 message bits
//! plus CRC-24 (FST4), LDPC(240,74) carrying a 50-bit WSPR-style message plus CRC-24 (FST4W).
//! Codeword order: message+CRC bits, then parity. Every bit is in three checks, so the shared
//! belief propagation and ordered-statistics decoders in `sdr_dsp::ldpc` run on them.

use std::sync::OnceLock;

pub const N: usize = 240;

pub struct Code {
    k: usize,
    /// Row i: the message bits parity bit i sums.
    generator: Vec<Vec<u8>>,
    /// Check → its bits and, for each, which of the bit's three checks it is.
    checks: Vec<Vec<(usize, usize)>>,
}

/// Check → its bits and, for each, which of the bit's three checks it is.
pub(crate) type Checks = Vec<Vec<(usize, usize)>>;

/// A code's generator rows (row i: the message bits parity bit i sums) and its checks (check →
/// its bits and, for each, which of the bit's three checks it is), from the data files: generator
/// rows in hex, and per codeword bit (of `n`) its three checks counted from 1. Shared with MSK144.
pub(crate) fn load_matrices(n: usize, k: usize, generator: &str, parity: &str) -> (Vec<Vec<u8>>, Checks) {
    // Hex rows, the first bit the top bit of the first digit; trailing bits past k are padding.
    let generator = generator
        .lines()
        .map(|l| {
            let bits: Vec<u8> = l
                .chars()
                .flat_map(|c| {
                    let v = c.to_digit(16).unwrap();
                    (0..4).rev().map(move |b| (v >> b & 1) as u8)
                })
                .collect();
            bits[..k].to_vec()
        })
        .collect();
    let mut checks = vec![Vec::new(); n - k];
    for (bit, l) in parity.lines().enumerate() {
        for (slot, r) in l.split(' ').enumerate() {
            checks[r.parse::<usize>().unwrap() - 1].push((bit, slot));
        }
    }
    (generator, checks)
}

fn load(k: usize, generator: &str, parity: &str) -> Code {
    let (generator, checks) = load_matrices(N, k, generator, parity);
    Code { k, generator, checks }
}

/// FST4: 77 message bits + CRC-24.
pub fn code101() -> &'static Code {
    static C: OnceLock<Code> = OnceLock::new();
    C.get_or_init(|| {
        load(101, include_str!("../data/fst4_240_101_generator.txt"), include_str!("../data/fst4_240_101_parity.txt"))
    })
}

/// FST4W: 50 message bits + CRC-24.
pub fn code74() -> &'static Code {
    static C: OnceLock<Code> = OnceLock::new();
    C.get_or_init(|| {
        load(74, include_str!("../data/fst4_240_74_generator.txt"), include_str!("../data/fst4_240_74_parity.txt"))
    })
}

/// CRC-24 (polynomial 0x100065B, initial value 0) of `bits` followed by 24 zeros (`get_crc24`).
pub fn crc24(bits: &[u8]) -> u32 {
    let mut r = 0u32;
    for b in bits.iter().copied().chain([0; 24]) {
        let top = r >> 23 & 1;
        r = (r << 1 | b as u32) & 0xFF_FFFF;
        if top == 1 {
            r ^= 0x00_065B;
        }
    }
    r
}

impl Code {
    pub fn k(&self) -> usize {
        self.k
    }

    /// The codeword for `msg` (the first k − 24 bits); the CRC is added here.
    pub fn encode(&self, msg: &[u8]) -> [u8; N] {
        let m = self.k - 24;
        let crc = crc24(&msg[..m]);
        let mut cw = [0u8; N];
        cw[..m].copy_from_slice(&msg[..m]);
        for i in 0..24 {
            cw[m + i] = (crc >> (23 - i) & 1) as u8;
        }
        let info = cw;
        for (p, row) in cw[self.k..].iter_mut().zip(&self.generator) {
            *p = row.iter().zip(&info).fold(0, |a, (g, b)| a ^ (g & b));
        }
        cw
    }

    /// The message bits (without CRC) if the CRC holds.
    pub fn check(&self, cw: &[u8]) -> Option<Vec<u8>> {
        let m = self.k - 24;
        let crc = cw[m..self.k].iter().fold(0u32, |a, b| a * 2 + *b as u32);
        (crc24(&cw[..m]) == crc).then(|| cw[..m].to_vec())
    }

    pub fn failed_checks(&self, cw: &[u8]) -> usize {
        sdr_dsp::ldpc::failed_checks(&self.checks, cw)
    }

    /// Belief propagation; `llr` > 0 means bit 1. The codeword and its hard errors.
    pub fn decode(&self, llr: &[f32; N], max_iter: usize) -> Option<([u8; N], usize)> {
        sdr_dsp::ldpc::decode(&self.checks, llr, max_iter)
    }

    /// Ordered-statistics decoding (as for FT8): always a codeword, the caller checks the CRC.
    pub fn osd(&self, llr: &[f32; N], pairs: usize) -> ([u8; N], usize) {
        let rows: Vec<sdr_dsp::ldpc::Row> = (0..self.k)
            .map(|j| {
                let mut r = sdr_dsp::ldpc::Row::default();
                for i in (0..N - self.k).filter(|i| self.generator[*i][j] == 1).map(|i| self.k + i).chain([j]) {
                    r[i / 64] |= 1 << (i % 64);
                }
                r
            })
            .collect();
        sdr_dsp::ldpc::osd(&rows, llr, pairs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc24_divides_message_plus_crc() {
        let m: Vec<u8> = (0..77).map(|i| (i * 5 % 7 < 3) as u8).collect();
        let crc = crc24(&m);
        assert_ne!(crc, 0);
        assert_eq!(crc24(&[0; 77]), 0);
        // The message with its CRC appended leaves no remainder.
        let mut r = 0u32;
        for b in m.iter().copied().chain((0..24).rev().map(|i| (crc >> i & 1) as u8)) {
            let top = r >> 23 & 1;
            r = (r << 1 | b as u32) & 0xFF_FFFF;
            if top == 1 {
                r ^= 0x65B;
            }
        }
        assert_eq!(r, 0);
    }

    #[test]
    fn generators_and_parity_checks_agree_and_correct_errors() {
        for code in [code101(), code74()] {
            assert_eq!(code.generator.len(), N - code.k);
            for s in 0..10 {
                let msg: Vec<u8> = (0..code.k).map(|i| ((i * 7 + s) % 5 == 0) as u8).collect();
                let cw = code.encode(&msg);
                assert_eq!(code.failed_checks(&cw), 0, "k {}", code.k);
                assert_eq!(code.check(&cw).unwrap(), msg[..code.k - 24]);
                let mut llr: [f32; N] = std::array::from_fn(|i| if cw[i] == 1 { 2.0 } else { -2.0 });
                for i in (s..N).step_by(17) {
                    llr[i] = -llr[i] * 0.4;
                }
                assert_eq!(code.decode(&llr, 30).unwrap().0, cw);
                assert_eq!(code.osd(&llr, 16).0, cw);
            }
        }
    }
}
