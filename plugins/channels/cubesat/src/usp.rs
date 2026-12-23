//! USP, the Unified SPUTNIX Protocol (FSK at 1200–19200 Bd), after gr-satellites
//! `usp_deframer.py`, `usp/usp_pls_crop.py` and `usp/usp_ax25_crop.py` (GPL-3.0-or-later,
//! © Daniel Estevez): a 64-bit sync word, a 64-symbol PLS code for the frame length (48 or 223
//! data bytes), the r=1/2 k=7 CCSDS convolutional code (not terminated), the CCSDS randomiser,
//! Reed-Solomon (255,223) in the dual basis, and inside an AX.25 frame after a 4-byte header whose
//! bytes 2–3 hold its length (little-endian).

use crate::ccsds::Back;

const SYNC: u64 = 0x5072_F64B_2D90_B1F5;
/// Wrong sync bits allowed (gr-satellites' default).
const THRESHOLD: u32 = 13;
/// The two scrambled PLS codewords: code 0 is a 48-byte frame, code 1 a 223-byte one.
const PLS: [(u64, usize); 2] = [(0x719D_83C9_5342_2DFA, 48), (0x24C8_D69C_0617_78AF, 223)];
/// CCSDS convention: G1, then G2 inverted.
const G: [u8; 2] = [0x4F, 0x6D];
/// The longest frame in symbols after the sync word.
const MAX: usize = 64 + (223 + 32) * 16;

#[derive(Default)]
pub struct Usp {
    buf: Vec<f32>,
    /// Absolute index of `buf[0]`.
    base: usize,
    reg: u64,
    /// (absolute index just after a sync word, polarity).
    hits: Vec<(usize, f32)>,
    back: Back,
}

impl Usp {
    /// Soft symbols in (positive is bit 1, either polarity), AX.25 frames out.
    pub fn process(&mut self, soft: &[f32]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for &s in soft {
            self.buf.push(s);
            self.reg = self.reg << 1 | (s > 0.0) as u64;
            let end = self.base + self.buf.len();
            let wrong = (self.reg ^ SYNC).count_ones();
            if wrong <= THRESHOLD && self.hits.len() < 16 {
                self.hits.push((end, 1.0));
            } else if wrong >= 64 - THRESHOLD && self.hits.len() < 16 {
                self.hits.push((end, -1.0));
            }
            while let Some(&(at, sign)) = self.hits.first()
                && at + MAX <= end
            {
                self.hits.remove(0);
                if let Some((f, len)) = self.decode(&self.buf[at - self.base..][..MAX], sign) {
                    out.push(f);
                    self.hits.retain(|h| h.0 >= at + len);
                }
            }
        }
        let keep = self.hits.first().map_or(self.base + self.buf.len(), |h| h.0).min(self.base + self.buf.len()).saturating_sub(64);
        if keep > self.base {
            self.buf.drain(..keep - self.base);
            self.base = keep;
        }
        out
    }

    /// The AX.25 frame and the symbols used, from the symbols just after a sync word.
    fn decode(&self, s: &[f32], sign: f32) -> Option<(Vec<u8>, usize)> {
        let corr = |code: u64| (0..64).map(|i| if code >> (63 - i) & 1 == 1 { s[i] } else { -s[i] }).sum::<f32>() * sign;
        let &(_, len) = PLS.iter().max_by(|a, b| corr(a.0).total_cmp(&corr(b.0)))?;
        let n = (len + 32) * 8;
        let mut v = sdr_dsp::viterbi::Viterbi::starting_at(G[0], G[1], 0);
        for p in s[64..64 + 2 * n].as_chunks::<2>().0 {
            v.push(sign * p[0], -sign * p[1]);
        }
        let m = v.metric();
        let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
        let mut bits = Vec::new();
        v.traceback(best, 0, &mut bits);
        let mut bytes = crate::pack(&bits);
        crate::randomise(&mut bytes);
        let data = self.back.rs(&bytes, 1, true)?;
        let ax25 = u16::from_le_bytes([data[2], data[3]]) as usize;
        Some((data.get(4..4 + ax25)?.to_vec(), 64 + 2 * n))
    }
}

/// Transmitter side: sync word, PLS and coded frame as symbol bits, for an AX.25 frame (without
/// CRC) of up to 219 bytes.
pub fn encode(ax25: &[u8]) -> Vec<u8> {
    let (pls, len) = if ax25.len() <= 44 { PLS[0] } else { PLS[1] };
    let mut data = vec![0u8; len];
    data[2..4].copy_from_slice(&(ax25.len() as u16).to_le_bytes());
    data[4..4 + ax25.len()].copy_from_slice(ax25);
    let mut frame = Back::default().encode(&data, true);
    crate::randomise(&mut frame);
    let bits: Vec<u8> = frame.iter().flat_map(|&b| crate::bits(b)).map(u8::from).collect();
    let word = |w: u64| (0..64).rev().map(move |i| (w >> i & 1) as u8);
    word(SYNC).chain(word(pls)).chain(crate::conv_encode(&bits, G, [false, true])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soft(bytes: &[u8]) -> Vec<f32> {
        bytes.iter().flat_map(|&b| crate::bits(b)).map(|b| if b { 1.0 } else { -1.0 }).collect()
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// gr-satellites' `qa_usp_deframer`: a long and a short frame after the sync word, each
    /// followed by 1500 zero bytes, and the AX.25 frames they hold.
    #[test]
    fn gr_satellites_test_vectors() {
        let v: Vec<Vec<u8>> = include_str!("../testdata/usp.txt").lines().map(hex).collect();
        let mut input = Vec::new();
        for f in [&v[0], &v[2]] {
            input.extend(SYNC.to_be_bytes());
            input.extend(f);
            input.extend([0; 1500]);
        }
        let mut rx = Usp::default();
        let got: Vec<_> = soft(&input).chunks(777).flat_map(|c| rx.process(c)).collect();
        assert_eq!(got, vec![v[1].clone(), v[3].clone()]);
    }

    #[test]
    fn synthetic_frames_inverted_and_damaged() {
        for len in [20, 150] {
            let ax25: Vec<u8> = (0..len).map(|i| (i * 3 + 1) as u8).collect();
            let tx = encode(&ax25);
            let run = |flip: &dyn Fn(usize) -> bool| {
                let s: Vec<f32> = std::iter::repeat_n(0.5, 100)
                    .chain(tx.iter().enumerate().map(|(i, &b)| if (b == 1) != flip(i) { -1.0 } else { 1.0 }))
                    .chain(std::iter::repeat_n(0.5, MAX))
                    .collect();
                Usp::default().process(&s)
            };
            // Inverted polarity and one symbol in 40 wrong.
            assert_eq!(run(&|i| i % 40 == 7), vec![ax25.clone()], "{len}");
            // One symbol in 4 wrong after the PLS: too many.
            assert!(run(&|i| i % 4 == 0 && i > 128).is_empty(), "{len}");
        }
    }
}
