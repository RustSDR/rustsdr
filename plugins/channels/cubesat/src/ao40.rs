//! AO-40 FEC (FUNcube and others), after gr-satellites `ao40_fec_deframer.py`,
//! `lib/distributed_syncframe_soft_impl.cc` and `lib/matrix_deinterleaver_soft_impl.cc`
//! (GPL-3.0-or-later, © Daniel Estevez): a 65-bit sync vector spread over the first row of an
//! 80 × 65 block interleaver of 5200 soft symbols, the r=1/2 k=7 CCSDS convolutional code (2566
//! bits with the tail), the CCSDS randomiser and two interleaved Reed-Solomon (160,128) codewords
//! in the conventional basis: 256 data bytes.

use sdr_ch_wxsat::fec::{Rs, pn_sequence};

/// The sync vector, one bit per interleaver column.
const SYNC: &str = "11111110000111011110010110010010000001000100110001011101011011000";
const ROWS: usize = 80;
const COLS: usize = 65;
const BLOCK: usize = ROWS * COLS;
/// Coded symbols after the sync row: (2560 data + 6 tail bits) × 2.
const CODED: usize = 5132;
/// Wrong sync bits allowed (gr-satellites' default).
const THRESHOLD: usize = 8;
/// CCSDS convention: G1, then G2 inverted.
const G: [u8; 2] = [0x4F, 0x6D];

pub struct Ao40 {
    sync: Vec<bool>,
    buf: Vec<f32>,
    rs: Rs,
}

impl Default for Ao40 {
    fn default() -> Self {
        Self { sync: SYNC.bytes().map(|c| c == b'1').collect(), buf: Vec::new(), rs: Rs::default() }
    }
}

impl Ao40 {
    /// Soft symbols in (positive is bit 1), frames of 256 bytes out.
    pub fn process(&mut self, soft: &[f32]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(soft);
        let mut out = Vec::new();
        let mut i = 0;
        while i + BLOCK <= self.buf.len() {
            let wrong = self.sync.iter().enumerate().filter(|&(j, &s)| (self.buf[i + j * ROWS] > 0.0) != s).count();
            if wrong <= THRESHOLD
                && let Some(f) = self.decode(&self.buf[i..i + BLOCK])
            {
                out.push(f);
                i += BLOCK;
                continue;
            }
            i += 1;
        }
        self.buf.drain(..i);
        out
    }

    fn decode(&self, block: &[f32]) -> Option<Vec<u8>> {
        // Written column by column (80 symbols each), read row by row after the sync row.
        let sym = |k: usize| {
            let idx = k + COLS;
            block[(idx % COLS) * ROWS + idx / COLS]
        };
        let mut v = sdr_dsp::viterbi::Viterbi::starting_at(G[0], G[1], 0);
        for k in (0..CODED).step_by(2) {
            v.push(sym(k), -sym(k + 1));
        }
        let mut bits = Vec::new();
        v.traceback(0, 6, &mut bits);
        let mut bytes = crate::pack(&bits);
        crate::randomise(&mut bytes);
        // Two codewords of 160 bytes, interleaved byte by byte.
        let mut out = vec![0; 256];
        for j in 0..2 {
            let mut cw = vec![0u8; 95];
            cw.extend(bytes.iter().skip(j).step_by(2));
            self.rs.decode(&mut cw)?;
            for (k, &b) in cw[95..223].iter().enumerate() {
                out[j + 2 * k] = b;
            }
        }
        Some(out)
    }
}

/// Transmitter side, for tests and the demo radio: 256 data bytes → 5200 coded symbol bits.
pub fn encode(data: &[u8; 256]) -> Vec<u8> {
    let rs = Rs::default();
    let mut bytes = vec![0; 320];
    for j in 0..2 {
        let mut msg = vec![0u8; 95];
        msg.extend(data.iter().skip(j).step_by(2));
        for (k, &b) in msg[95..].iter().chain(&rs.encode(&msg)).enumerate() {
            bytes[j + 2 * k] = b;
        }
    }
    bytes.iter_mut().zip(pn_sequence(320)).for_each(|(b, p)| *b ^= p);
    let bits: Vec<u8> = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).chain([0; 6]).collect();
    let coded = crate::conv_encode(&bits, G, [false, true]);
    let mut block = vec![0u8; BLOCK];
    for (k, c) in SYNC.bytes().map(|c| c - b'0').chain(coded).enumerate() {
        block[(k % COLS) * ROWS + k / COLS] = c;
    }
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    /// gr-satellites' `qa_ao40_fec_deframer`: soft symbols of an AO-73 (FUNcube-1) packet and the
    /// frame it must give.
    #[test]
    fn ao73_test_vector() {
        let raw = include_bytes!("../testdata/ao73_symbols.f32");
        let soft: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect();
        let want: [u8; 256] = [
            137, 0, 0, 0, 0, 0, 0, 0, 0, 31, 204, 0, 206, 2, 209, 0, 0, 7, 8, 9, 9, 0, 0, 5, 1, 1, 0, 64, 19, 47, 200, 242, 92,
            143, 52, 35, 243, 186, 11, 93, 98, 116, 81, 199, 234, 250, 105, 74, 154, 159, 0, 9, 239, 160, 31, 244, 167, 234, 74,
            198, 143, 17, 64, 17, 30, 16, 247, 1, 62, 32, 100, 0, 215, 139, 248, 215, 148, 200, 147, 168, 42, 218, 82, 166, 14, 88,
            14, 200, 15, 78, 1, 29, 32, 90, 0, 219, 148, 168, 170, 138, 152, 19, 172, 105, 10, 166, 168, 16, 230, 16, 146, 15, 184,
            1, 80, 32, 100, 0, 215, 150, 168, 193, 139, 72, 37, 171, 169, 202, 206, 157, 16, 118, 15, 201, 16, 85, 1, 58, 32, 90, 0,
            215, 151, 41, 8, 140, 72, 79, 169, 106, 90, 242, 164, 16, 57, 15, 123, 15, 134, 1, 73, 32, 100, 0, 215, 148, 8, 208, 138,
            216, 42, 173, 106, 90, 126, 180, 14, 83, 14, 155, 14, 183, 1, 9, 32, 90, 0, 219, 153, 168, 242, 143, 232, 56, 175, 170,
            138, 194, 158, 14, 222, 15, 72, 14, 49, 1, 49, 32, 90, 0, 206, 155, 200, 255, 136, 104, 27, 178, 106, 90, 202, 167, 15,
            195, 14, 116, 14, 88, 1, 52, 32, 90, 0, 215, 155, 57, 27, 151, 184, 197, 176, 43, 58, 214, 181, 1, 107, 0, 106, 2, 158,
            0, 3, 32, 19, 0,
        ];
        let mut rx = Ao40::default();
        let got: Vec<_> = soft.chunks(1000).flat_map(|c| rx.process(c)).collect();
        assert_eq!(got, vec![want.to_vec()]);
        // Our encoder gives back the same block the satellite sent.
        let tx = encode(&want);
        let hard = |s: &[f32]| s.iter().map(|&x| (x > 0.0) as u8).collect::<Vec<_>>();
        let agree = tx.iter().zip(hard(&soft[129..129 + BLOCK])).filter(|(a, b)| a == &b).count();
        assert!(agree > BLOCK * 95 / 100, "{agree}");
    }

    #[test]
    fn synthetic_frame_and_too_many_errors() {
        let data: [u8; 256] = std::array::from_fn(|i| (i * 31 + 5) as u8);
        let soft = |errors: usize| -> Vec<f32> {
            let tx = encode(&data);
            let mut s: Vec<f32> = vec![0.2; 300];
            s.extend(tx.iter().enumerate().map(|(i, &b)| {
                let v = if b == 1 { 1.0 } else { -1.0 };
                if i % 97 == 3 && i / 97 < errors { -v } else { v }
            }));
            s.extend([0.2; 100]);
            s
        };
        assert_eq!(Ao40::default().process(&soft(40)), vec![data.to_vec()]);
        // Every symbol wrong in long runs: the sync still matches but the frame fails its check.
        let mut bad = soft(0);
        for (i, x) in bad.iter_mut().enumerate().take(3000).skip(1000) {
            if (i - 300) % ROWS != 0 {
                *x = -*x;
            }
        }
        assert!(Ao40::default().process(&bad).is_empty());
    }
}
