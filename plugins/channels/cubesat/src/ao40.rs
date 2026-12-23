//! AO-40 FEC (FUNcube, SMOG-P and others), after gr-satellites `ao40_fec_deframer.py`,
//! `lib/distributed_syncframe_soft_impl.cc` and `lib/matrix_deinterleaver_soft_impl.cc`
//! (GPL-3.0-or-later, © Daniel Estevez): a sync vector spread over the first row of a block
//! interleaver, the r=1/2 k=7 CCSDS convolutional code (terminated with a 6-bit tail), the CCSDS
//! randomiser and Reed-Solomon (160,128) codewords in the conventional basis.
//! - long frames: 65 sync bits, 80 × 65 symbols, two interleaved codewords, 256 data bytes;
//! - short frames (SMOG-P, ATL-1): 52 sync bits, 51 × 52 symbols, one codeword, 128 data bytes.
//!
//! [`Uncoded`]: AO-40's uncoded frames, after gr-satellites `ao40_uncoded_deframer.py`: the sync
//! word 0x3915ED30 (up to 3 wrong bits), 512 data bytes and a CRC-16/CCITT-FALSE, big-endian.

use sdr_ch_wxsat::fec::{Rs, pn_sequence};

/// One AO-40 frame format.
pub struct Format {
    /// The sync vector, one bit per interleaver column.
    sync: &'static str,
    /// Symbols per interleaver column (the spacing of the sync bits).
    rows: usize,
    /// Symbols skipped after the sync before the coded symbols start.
    skip: usize,
    /// Reed-Solomon codewords, interleaved byte by byte.
    codewords: usize,
}

pub const LONG: Format = Format { sync: "11111110000111011110010110010010000001000100110001011101011011000", rows: 80, skip: 65, codewords: 2 };
pub const SHORT: Format = Format { sync: "1111111000011101111001011001001000000100010011000101", rows: 51, skip: 80, codewords: 1 };

impl Format {
    fn cols(&self) -> usize {
        self.sync.len()
    }
    fn block(&self) -> usize {
        self.rows * self.cols()
    }
    /// Data bytes per frame.
    pub fn data_len(&self) -> usize {
        128 * self.codewords
    }
    /// Coded symbols: (data and parity bits + 6 tail bits) × 2.
    fn coded(&self) -> usize {
        (160 * self.codewords * 8 + 6) * 2
    }
    /// Index into the interleaved block of de-interleaved symbol `idx` (written column by column,
    /// read row by row).
    fn at(&self, idx: usize) -> usize {
        (idx % self.cols()) * self.rows + idx / self.cols()
    }
}

/// Wrong sync bits allowed (gr-satellites' default).
const THRESHOLD: usize = 8;
/// CCSDS convention: G1, then G2 inverted.
const G: [u8; 2] = [0x4F, 0x6D];

pub struct Ao40 {
    format: &'static Format,
    sync: Vec<bool>,
    buf: Vec<f32>,
    rs: Rs,
}

impl Default for Ao40 {
    fn default() -> Self {
        Self::new(&LONG)
    }
}

impl Ao40 {
    pub fn new(format: &'static Format) -> Self {
        Self { format, sync: format.sync.bytes().map(|c| c == b'1').collect(), buf: Vec::new(), rs: Rs::default() }
    }

    /// Soft symbols in (positive is bit 1, either polarity), frames of `data_len` bytes out.
    pub fn process(&mut self, soft: &[f32]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(soft);
        let (block, rows, n) = (self.format.block(), self.format.rows, self.sync.len());
        let mut out = Vec::new();
        let mut i = 0;
        while i + block <= self.buf.len() {
            let wrong = self.sync.iter().enumerate().filter(|&(j, &s)| (self.buf[i + j * rows] > 0.0) != s).count();
            let sign = if wrong <= THRESHOLD {
                1.0
            } else if wrong >= n - THRESHOLD {
                -1.0
            } else {
                0.0
            };
            if sign != 0.0
                && let Some(f) = self.decode(&self.buf[i..i + block], sign)
            {
                out.push(f);
                i += block;
                continue;
            }
            i += 1;
        }
        self.buf.drain(..i);
        out
    }

    fn decode(&self, block: &[f32], sign: f32) -> Option<Vec<u8>> {
        let f = self.format;
        let sym = |k: usize| sign * block[f.at(k + f.skip)];
        let mut v = sdr_dsp::viterbi::Viterbi::starting_at(G[0], G[1], 0);
        for k in (0..f.coded()).step_by(2) {
            v.push(sym(k), -sym(k + 1));
        }
        let mut bits = Vec::new();
        v.traceback(0, 6, &mut bits);
        let mut bytes = crate::pack(&bits);
        crate::randomise(&mut bytes);
        let cws = f.codewords;
        let mut out = vec![0; f.data_len()];
        for j in 0..cws {
            let mut cw = vec![0u8; 95];
            cw.extend(bytes.iter().skip(j).step_by(cws));
            self.rs.decode(&mut cw)?;
            for (k, &b) in cw[95..223].iter().enumerate() {
                out[j + cws * k] = b;
            }
        }
        Some(out)
    }
}

/// Transmitter side, for tests and the demo radio: `data_len` data bytes → one interleaved block of
/// coded symbol bits (the skipped symbols are 0).
pub fn encode_with(f: &Format, data: &[u8]) -> Vec<u8> {
    assert_eq!(data.len(), f.data_len());
    let rs = Rs::default();
    let cws = f.codewords;
    let mut bytes = vec![0; 160 * cws];
    for j in 0..cws {
        let mut msg = vec![0u8; 95];
        msg.extend(data.iter().skip(j).step_by(cws));
        for (k, &b) in msg[95..].iter().chain(&rs.encode(&msg)).enumerate() {
            bytes[j + cws * k] = b;
        }
    }
    let n = bytes.len();
    bytes.iter_mut().zip(pn_sequence(n)).for_each(|(b, p)| *b ^= p);
    let bits: Vec<u8> = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).chain([0; 6]).collect();
    let coded = crate::conv_encode(&bits, G, [false, true]);
    let mut block = vec![0u8; f.block()];
    for (k, c) in f.sync.bytes().map(|c| c - b'0').enumerate() {
        block[f.at(k)] = c;
    }
    for (k, c) in coded.into_iter().enumerate() {
        block[f.at(k + f.skip)] = c;
    }
    block
}

/// A long frame (FUNcube): 256 data bytes → 5200 coded symbol bits.
pub fn encode(data: &[u8; 256]) -> Vec<u8> {
    encode_with(&LONG, data)
}

const UNCODED_SYNC: u32 = 0x3915_ED30;
const UNCODED_LEN: usize = 512;

/// AO-40 uncoded frames in hard bits: the 512 data bytes of each frame whose CRC holds.
pub struct Uncoded(crate::SyncFrames);

impl Default for Uncoded {
    fn default() -> Self {
        Self(crate::SyncFrames::with(UNCODED_SYNC as u64, 32, 3))
    }
}

impl Uncoded {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        self.0.push(bit, |b| {
            if b.len() < UNCODED_LEN + 2 {
                return crate::Step::More;
            }
            let ok = crate::crc16_msb(&b[..UNCODED_LEN], 0x1021, 0xFFFF) == u16::from_be_bytes([b[UNCODED_LEN], b[UNCODED_LEN + 1]]);
            crate::Step::Stop(ok.then(|| b[..UNCODED_LEN].to_vec()))
        })
    }
}

/// Transmitter side: sync word, 512 data bytes and their CRC, as bytes.
pub fn encode_uncoded(data: &[u8; 512]) -> Vec<u8> {
    let mut out = UNCODED_SYNC.to_be_bytes().to_vec();
    out.extend(data);
    out.extend(crate::crc16_msb(data, 0x1021, 0xFFFF).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncoded_frame_either_polarity_and_a_bad_crc() {
        let data: [u8; 512] = std::array::from_fn(|i| (i * 17 + 3) as u8);
        let tx = encode_uncoded(&data);
        let run = |inv: bool, flip: usize| {
            let mut rx = Uncoded::default();
            let line = [0x55u8; 8].iter().chain(&tx).chain(&[0x55; 8]).flat_map(|&b| crate::bits(b));
            // Bit 64 + 2 is in the sync word, 64 + 32 + 100 in the data.
            line.enumerate().filter_map(|(i, b)| rx.push(b ^ inv ^ (i == 66 || i == flip))).collect::<Vec<_>>()
        };
        assert_eq!(run(false, 0), vec![data.to_vec()]);
        assert_eq!(run(true, 0), vec![data.to_vec()]);
        assert!(run(false, 64 + 32 + 100).is_empty());
    }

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
        let block = LONG.block();
        let agree = tx.iter().zip(hard(&soft[129..129 + block])).filter(|(a, b)| a == &b).count();
        assert!(agree > block * 95 / 100, "{agree}");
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
            if (i - 300) % LONG.rows != 0 {
                *x = -*x;
            }
        }
        assert!(Ao40::default().process(&bad).is_empty());
    }

    #[test]
    fn short_frame_either_polarity_and_damaged() {
        let data: Vec<u8> = (0..128).map(|i| (i * 13 + 7) as u8).collect();
        let tx = encode_with(&SHORT, &data);
        for sign in [1.0, -1.0] {
            let mut s = vec![0.1; 200];
            // 30 wrong symbols spread over the block are corrected.
            s.extend(tx.iter().enumerate().map(|(i, &b)| sign * if (b == 1) != (i % 83 == 5 && i < 83 * 30) { 1.0 } else { -1.0 }));
            s.extend([0.1; 50]);
            assert_eq!(Ao40::new(&SHORT).process(&s), vec![data.clone()], "{sign}");
        }
        // Half the coded symbols wrong: the sync matches, the check does not.
        let mut s: Vec<f32> = tx.iter().map(|&b| if b == 1 { 1.0 } else { -1.0 }).collect();
        for (i, x) in s.iter_mut().enumerate() {
            if i % SHORT.rows != 0 && i % 2 == 0 {
                *x = -*x;
            }
        }
        assert!(Ao40::new(&SHORT).process(&s).is_empty());
    }
}
