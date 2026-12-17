//! Error control: energy dispersal PRBS, CRC-16, the rate-1/4 K = 7 convolutional code with DAB
//! puncturing and its soft Viterbi decoder, the DAB+ Fire code and RS(120,110).

// Index loops follow the standard's equations.
#![allow(clippy::needless_range_loop)]

use crate::tables::{PUNCTURE, PUNCTURE_TAIL, UEP_INDEX, UEP_PROFILE};

/// `n` bits of the x⁹ + x⁵ + 1 PRBS from the all-ones state.
pub fn prbs(n: usize) -> Vec<u8> {
    let mut r: u16 = 0x1FF;
    (0..n)
        .map(|_| {
            let b = (((r >> 8) ^ (r >> 4)) & 1) as u8;
            r = ((r << 1) | b as u16) & 0x1FF;
            b
        })
        .collect()
}

/// CRC-16 (x¹⁶ + x¹² + x⁵ + 1, preset all ones, inverted) as used by FIBs, PAD and DAB+ AUs.
pub fn crc16(data: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16(data, 0x1021, 0xFFFF)
}

/// True when the last two bytes are the CRC of the rest.
pub fn crc_ok(data: &[u8]) -> bool {
    data.len() > 2
        && crc16(&data[..data.len() - 2])
            == u16::from_be_bytes([data[data.len() - 2], data[data.len() - 1]])
}

/// DAB+ header Fire code over 9 bytes (TS 102 563 §5.2), register zeroed, not inverted.
pub fn firecode(data: &[u8]) -> u16 {
    let mut c: u16 = 0;
    for &b in data {
        for i in (0..8).rev() {
            let fb = ((c >> 15) ^ (b as u16 >> i)) & 1;
            c <<= 1;
            if fb == 1 {
                c ^= 0x782F;
            }
        }
    }
    c
}

const POLYS: [u8; 4] = [0o133, 0o171, 0o145, 0o133];

fn parity(x: u8) -> u8 {
    (x.count_ones() & 1) as u8
}

/// Mother code: bits → 4·(n + 6) code bits (tail included).
pub fn conv_encode(bits: &[u8]) -> Vec<u8> {
    let mut st: u8 = 0; // previous six bits, newest in bit 5
    let mut out = Vec::with_capacity(4 * (bits.len() + 6));
    for &b in bits.iter().chain(&[0; 6]) {
        let reg = (b << 6) | st;
        out.extend(POLYS.iter().map(|&p| parity(reg & p)));
        st = reg >> 1;
    }
    out
}

/// A puncturing pattern over the mother code bits: `true` = transmitted.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// Information bits per logical frame.
    pub bits: usize,
    pub mask: Vec<bool>,
    /// Zero padding bits after the punctured codeword.
    pub pad: usize,
}

impl Profile {
    /// `blocks`: (number of 128-bit blocks, PI) in order.
    pub fn new(blocks: &[(usize, u8)], pad: usize) -> Self {
        let mut mask = Vec::new();
        for &(n, pi) in blocks {
            let v = PUNCTURE[pi as usize - 1];
            for _ in 0..n * 4 {
                mask.extend((0..32).rev().map(|i| (v >> i) & 1 == 1));
            }
        }
        let bits = mask.len() / 4;
        mask.extend((0..24).rev().map(|i| (PUNCTURE_TAIL >> i) & 1 == 1));
        Self { bits, mask, pad }
    }

    pub fn fic() -> Self {
        Self::new(&[(21, 16), (3, 15)], 0)
    }

    /// Transmitted bits per logical frame (a multiple of 64 for MSC profiles).
    pub fn coded_len(&self) -> usize {
        self.mask.iter().filter(|&&m| m).count() + self.pad
    }

    pub fn puncture(&self, mother: &[u8]) -> Vec<u8> {
        let mut v: Vec<u8> = mother
            .iter()
            .zip(&self.mask)
            .filter(|(_, m)| **m)
            .map(|(b, _)| *b)
            .collect();
        v.resize(v.len() + self.pad, 0);
        v
    }

    /// Soft bits (positive = 0) → mother-code soft bits, erasures as 0.
    pub fn depuncture(&self, soft: &[f32]) -> Vec<f32> {
        let mut it = soft.iter();
        self.mask
            .iter()
            .map(|&m| {
                if m {
                    it.next().copied().unwrap_or(0.0)
                } else {
                    0.0
                }
            })
            .collect()
    }
}

/// Error protection of an MSC sub-channel, as FIG 0/1 signals it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Protection {
    /// Short form: index into EN 300 401 table 8.
    Uep(u8),
    /// Long form: option 0 (set A) or 1 (set B), level 1 … 4, size in CU.
    Eep { set_b: bool, level: u8, size: u16 },
}

impl Protection {
    pub fn size_cu(&self) -> u16 {
        match *self {
            Protection::Uep(i) => UEP_INDEX[i as usize & 63].0,
            Protection::Eep { size, .. } => size,
        }
    }

    /// Sub-channel bit rate in kbit/s.
    pub fn kbps(&self) -> u16 {
        match *self {
            Protection::Uep(i) => UEP_INDEX[i as usize & 63].2,
            Protection::Eep {
                set_b: false,
                level,
                size,
            } => size / [12, 8, 6, 4][(level as usize - 1) & 3] * 8,
            Protection::Eep {
                set_b: true,
                level,
                size,
            } => size / [27, 21, 18, 15][(level as usize - 1) & 3] * 32,
        }
    }

    /// Short label such as "UEP 3" or "EEP 3-A".
    pub fn label(&self) -> String {
        match *self {
            Protection::Uep(i) => format!("UEP {}", UEP_INDEX[i as usize & 63].1),
            Protection::Eep { set_b, level, .. } => {
                format!("EEP {level}-{}", if set_b { 'B' } else { 'A' })
            }
        }
    }

    pub fn profile(&self) -> Option<Profile> {
        match *self {
            Protection::Uep(i) => {
                let (_, level, kbps) = UEP_INDEX[i as usize & 63];
                let p = UEP_PROFILE.iter().find(|p| p.0 == kbps && p.1 == level)?;
                Some(Profile::new(
                    &[
                        (p.2 as usize, p.6),
                        (p.3 as usize, p.7),
                        (p.4 as usize, p.8),
                        (p.5 as usize, p.9.max(1)),
                    ],
                    p.10 as usize,
                ))
            }
            Protection::Eep {
                set_b: false,
                level,
                ..
            } => {
                let n = self.kbps() as usize / 8;
                if n == 0 {
                    return None;
                }
                let b = match level {
                    1 => [(6 * n - 3, 24), (3, 23)],
                    2 if n == 1 => [(5, 13), (1, 12)],
                    2 => [(2 * n - 3, 14), (4 * n + 3, 13)],
                    3 => [(6 * n - 3, 8), (3, 7)],
                    _ => [(4 * n - 3, 3), (2 * n + 3, 2)],
                };
                Some(Profile::new(&b, 0))
            }
            Protection::Eep {
                set_b: true, level, ..
            } => {
                let n = self.kbps() as usize / 32;
                if n == 0 {
                    return None;
                }
                let pi = [10, 6, 4, 2][(level as usize - 1) & 3];
                Some(Profile::new(&[(24 * n - 3, pi), (3, pi - 1)], 0))
            }
        }
    }
}

/// Soft-decision Viterbi decoder for the mother code (positive soft value = bit 0). Starts and ends
/// in the zero state; returns the information bits (tail removed).
pub fn viterbi(soft: &[f32]) -> Vec<u8> {
    let steps = soft.len() / 4;
    // Expected outputs (as ±1) for each (state, input).
    let mut exp = [[[0f32; 4]; 2]; 64];
    for (st, e) in exp.iter_mut().enumerate() {
        for b in 0..2u8 {
            let reg = (b << 6) | st as u8;
            for (k, &p) in POLYS.iter().enumerate() {
                e[b as usize][k] = 1.0 - 2.0 * parity(reg & p) as f32;
            }
        }
    }
    let mut metric = [f32::NEG_INFINITY; 64];
    metric[0] = 0.0;
    let mut decisions = vec![0u64; steps];
    for (t, d) in decisions.iter_mut().enumerate() {
        let s = &soft[4 * t..4 * t + 4];
        let mut next = [f32::NEG_INFINITY; 64];
        for ns in 0..64usize {
            // ns = (b << 5) | (st >> 1): the predecessors differ in their lowest bit.
            let b = ns >> 5;
            let (p0, p1) = ((ns << 1) & 63, ((ns << 1) & 63) | 1);
            let bm = |st: usize| {
                let e = &exp[st][b];
                metric[st] + e[0] * s[0] + e[1] * s[1] + e[2] * s[2] + e[3] * s[3]
            };
            let (m0, m1) = (bm(p0), bm(p1));
            if m1 > m0 {
                next[ns] = m1;
                *d |= 1 << ns;
            } else {
                next[ns] = m0;
            }
        }
        // Keep the metrics small.
        let top = next.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        for (m, n) in metric.iter_mut().zip(next) {
            *m = n - top;
        }
    }
    let mut st = 0usize;
    let mut bits = vec![0u8; steps];
    for t in (0..steps).rev() {
        bits[t] = (st >> 5) as u8;
        let low = (decisions[t] >> st) & 1;
        st = ((st << 1) & 63) | low as usize;
    }
    bits.truncate(steps.saturating_sub(6));
    bits
}

pub fn pack(bits: &[u8]) -> Vec<u8> {
    bits.chunks(8)
        .map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b) << (8 - c.len()))
        .collect()
}

pub fn unpack(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .flat_map(|&b| (0..8).rev().map(move |i| (b >> i) & 1))
        .collect()
}

/// RS(120,110), shortened from RS(255,245) over GF(256) with x⁸+x⁴+x³+x²+1, roots α⁰ … α⁹.
pub mod rs {
    const NPAR: usize = 10;

    /// Ten parity bytes for 110 data bytes.
    pub fn parity(data: &[u8]) -> Vec<u8> {
        sdr_dsp::rs::rs_parity(data, NPAR)
    }

    /// Corrects a 120-byte codeword in place (first byte = highest degree). Returns the number of
    /// corrected bytes, or `None` when there are too many errors.
    pub fn correct(cw: &mut [u8]) -> Option<usize> {
        sdr_dsp::rs::rs_decode(cw, NPAR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prbs_starts_as_in_table_12() {
        assert_eq!(prbs(16), [0, 0, 0, 0, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 0]);
    }

    #[test]
    fn crc_and_firecode() {
        // CRC-16/X.25-style check value with preset ones and inversion ("123456789" → 0xD64E).
        assert_eq!(crc16(b"123456789"), 0xD64E);
        assert_eq!(firecode(&[0; 9]), 0);
        assert_ne!(
            firecode(&[1, 2, 3, 4, 5, 6, 7, 8, 9]),
            firecode(&[1, 2, 3, 4, 5, 6, 7, 8, 8])
        );
    }

    #[test]
    fn fic_profile_length() {
        let p = Profile::fic();
        assert_eq!((p.bits, p.coded_len()), (768, 2304));
    }

    #[test]
    fn every_uep_profile_fills_its_sub_channel() {
        for i in 0..64u8 {
            let p = Protection::Uep(i);
            let prof = p.profile().unwrap_or_else(|| panic!("index {i}"));
            assert_eq!(prof.bits, p.kbps() as usize * 24, "index {i}");
            assert_eq!(prof.coded_len(), p.size_cu() as usize * 64, "index {i}");
        }
    }

    #[test]
    fn eep_profiles_fill_their_sub_channels() {
        for n in 1..=12u16 {
            for (level, cu) in [(1, 12), (2, 8), (3, 6), (4, 4)] {
                let p = Protection::Eep {
                    set_b: false,
                    level,
                    size: cu * n,
                };
                let prof = p.profile().unwrap();
                assert_eq!(
                    (p.kbps(), prof.coded_len()),
                    (8 * n, cu as usize * n as usize * 64),
                    "{level}-A n={n}"
                );
            }
            for (level, cu) in [(1, 27), (2, 21), (3, 18), (4, 15)] {
                let p = Protection::Eep {
                    set_b: true,
                    level,
                    size: cu * n,
                };
                assert_eq!(
                    p.profile().unwrap().coded_len(),
                    cu as usize * n as usize * 64,
                    "{level}-B n={n}"
                );
            }
        }
    }

    #[test]
    fn viterbi_round_trip_with_noise_and_puncturing() {
        let mut x = 0x1234_5678u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let bits: Vec<u8> = (0..768).map(|_| (rnd() & 1) as u8).collect();
        let prof = Profile::fic();
        let tx = prof.puncture(&conv_encode(&bits));
        // BPSK with uniform noise flipping about 8 % of the code bits.
        let soft: Vec<f32> = tx
            .iter()
            .map(|&b| 1.0 - 2.0 * b as f32 + 1.2 * ((rnd() % 2000) as f32 / 1000.0 - 1.0))
            .collect();
        let clean: Vec<f32> = tx.iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
        assert_eq!(viterbi(&prof.depuncture(&clean)), bits);
        let errors = viterbi(&prof.depuncture(&soft))
            .iter()
            .zip(&bits)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(errors, 0);
    }

    #[test]
    fn rs_corrects_five_bytes() {
        let data: Vec<u8> = (0..110).map(|i| (i * 7 + 3) as u8).collect();
        let mut cw = data.clone();
        cw.extend(rs::parity(&data));
        assert_eq!(rs::correct(&mut cw.clone()), Some(0));
        for k in [1, 3, 5] {
            let mut bad = cw.clone();
            for e in 0..k {
                bad[e * 23 + 1] ^= 0x5A + e as u8;
            }
            assert_eq!(rs::correct(&mut bad), Some(k));
            assert_eq!(bad, cw);
        }
        let mut bad = cw.clone();
        for e in 0..7 {
            bad[e * 11] ^= 0xFF;
        }
        assert_ne!(rs::correct(&mut bad), Some(0));
    }
}
