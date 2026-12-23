//! DVB-S2 LDPC codes (EN 302 307-1 §5.3.2) built from the annex B/C address tables: the
//! systematic encoder, and the parity checks for `sdr_dsp::ldpc::MinSum`.

use crate::ldpc_tables::{NORMAL, SHORT};
use sdr_dsp::ldpc::MinSum;

pub struct Code {
    pub n: usize,
    pub k: usize,
    table: &'static [&'static [u16]],
}

impl Code {
    /// `rate` indexes 1/4, 1/3, 2/5, 1/2, 3/5, 2/3, 3/4, 4/5, 5/6, 8/9, 9/10 (short frames have no 9/10).
    pub fn new(short: bool, rate: usize) -> Option<Self> {
        let (table, n) = if short { (*SHORT.get(rate)?, 16_200) } else { (*NORMAL.get(rate)?, 64_800) };
        Some(Self { n, k: table.len() * 360, table })
    }

    /// Calls `f(m, j)` for every information bit m that is added into parity bit j.
    fn edges(&self, mut f: impl FnMut(usize, usize)) {
        let np = self.n - self.k;
        let q = np / 360;
        for (row, addrs) in self.table.iter().enumerate() {
            for j in 0..360 {
                for &x in addrs.iter() {
                    f(row * 360 + j, (x as usize + j * q) % np);
                }
            }
        }
    }

    /// `k` information bits → the `n`-bit codeword (information first).
    pub fn encode(&self, info: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; self.n - self.k];
        self.edges(|m, j| p[j] ^= info[m]);
        for i in 1..p.len() {
            p[i] ^= p[i - 1];
        }
        info[..self.k].iter().copied().chain(p).collect()
    }

    /// Check j: the information bits added into parity bit j, p_j and p_{j−1}.
    pub fn decoder(&self) -> MinSum {
        let mut checks = vec![Vec::new(); self.n - self.k];
        self.edges(|m, j| checks[j].push(m));
        for (j, c) in checks.iter_mut().enumerate() {
            c.push(self.k + j);
            if j > 0 {
                c.push(self.k + j - 1);
            }
        }
        MinSum::new(self.n, &checks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_encodes_to_a_codeword_and_corrects_noise() {
        let mut x = 0x1234_5678u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for short in [true, false] {
            for rate in 0..11 {
                let Some(code) = Code::new(short, rate) else {
                    assert!(short && rate == 10, "short 9/10 is the only missing code");
                    continue;
                };
                assert_eq!(code.n, if short { 16_200 } else { 64_800 });
                let info: Vec<u8> = (0..code.k).map(|_| (rnd() & 1) as u8).collect();
                let cw = code.encode(&info);
                let dec = code.decoder();
                assert!(dec.holds(&cw), "short {short} rate {rate}");
                // Short frames: flip about 1 % of the bits weakly; the decoder gives the codeword back.
                if short {
                    let llr: Vec<f32> = cw.iter().map(|&b| if rnd() % 100 == 0 { if b == 1 { -0.3 } else { 0.3 } } else if b == 1 { 1.0 } else { -1.0 }).collect();
                    assert_eq!(dec.decode(&llr, 50).as_deref(), Some(&cw[..]), "rate {rate}");
                    // A codeword with one bit changed is not one.
                    let mut bad = cw.clone();
                    bad[5] ^= 1;
                    assert!(!dec.holds(&bad));
                }
            }
        }
    }
}
