//! GOMspace framings, ported from gr-satellites `lib/u482c_decode_impl.cc`, `lib/ax100_decode_impl.cc`,
//! `lib/golay24.c`, `python/components/deframers/ax100_deframer.py` and `u482c_deframer.py`
//! (GPL-3.0-or-later, © Daniel Estevez):
//! - "ASM+Golay" (AX100, and the older U482C with its own sync word): a Golay (24,12) length field
//!   whose flags say convolutional code, CCSDS randomiser and Reed-Solomon (255,223);
//! - AX100 "Reed-Solomon mode": G3RUH-scrambled bits, the AX100 sync word, a length byte, then
//!   Reed-Solomon (255,223).

use crate::{Step, SyncFrames, conv_encode};
use sdr_ch_wxsat::fec::Rs;
use sdr_dsp::packet::G3ruhScrambler;

/// AX100 attached sync marker.
pub const AX100_SYNC: u32 = 0x930B_51DE;
/// U482C sync word.
pub const U482C_SYNC: u32 = 0xC3AA_6655;
/// Length-field flags.
pub const VITERBI: u32 = 0x100;
pub const SCRAMBLER: u32 = 0x200;
pub const REED_SOLOMON: u32 = 0x400;
/// The convolutional code's taps, first output first (libfec V27POLYA, V27POLYB, not inverted).
pub const CONV: [u8; 2] = [0x6D, 0x4F];

/// Golay (24,12) parity rows, from gr-satellites `golay24.c`.
const GOLAY_H: [u32; 12] =
    [0x8008ed, 0x4001db, 0x2003b5, 0x100769, 0x80ed1, 0x40da3, 0x20b47, 0x1068f, 0x8d1d, 0x4a3b, 0x2477, 0x1ffe];

/// 12 data bits → 24-bit codeword, parity in the top 12 bits.
pub fn golay24_encode(d: u32) -> u32 {
    let d = d & 0xFFF;
    GOLAY_H.iter().fold(0, |s, h| s << 1 | (h & d).count_ones() & 1) << 12 | d
}

/// The 12 data bits of the nearest codeword, if within 3 bit errors (the code corrects 3).
pub fn golay24_decode(w: u32) -> Option<u32> {
    (0..4096).find(|&d| (golay24_encode(d) ^ w).count_ones() <= 3)
}

/// "ASM+Golay" deframer on hard bits (either polarity).
pub struct Golay {
    frames: SyncFrames,
    /// Flags taken as set whatever the length field says.
    forced: u32,
    rs: Rs,
}

impl Golay {
    /// With the AX100 sync word the randomiser and Reed-Solomon are always on (gr-satellites'
    /// AX100 deframer: AX100s do not all set those flags); with U482C's every flag counts.
    pub fn new(sync: u32) -> Self {
        let forced = if sync == AX100_SYNC { SCRAMBLER | REED_SOLOMON } else { 0 };
        Self { frames: SyncFrames::new(sync), forced, rs: Rs::default() }
    }

    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let (rs, forced) = (&self.rs, self.forced);
        self.frames.push(bit, |b| {
            if b.len() < 3 {
                return Step::More;
            }
            let Some(len) = golay24_decode(u32::from_be_bytes([0, b[0], b[1], b[2]])).map(|l| l | forced) else {
                return Step::Stop(None);
            };
            // Without Reed-Solomon nothing tells a frame from noise, so those are skipped.
            let n = (len & 0xFF) as usize;
            if len & REED_SOLOMON == 0 || n <= 32 {
                return Step::Stop(None);
            }
            if b.len() < 3 + n {
                return Step::More;
            }
            Step::Stop(golay_frame(rs, len, &b[3..3 + n]))
        })
    }
}

/// Undoes the coding the length field's flags name: Viterbi, then the randomiser, then RS.
fn golay_frame(rs: &Rs, flags: u32, coded: &[u8]) -> Option<Vec<u8>> {
    let mut data = if flags & VITERBI != 0 {
        // The coded block ends with one byte's worth of tail.
        let n = (coded.len() / 2).checked_sub(1)?;
        let mut v = sdr_dsp::viterbi::Viterbi::starting_at(CONV[0], CONV[1], 0);
        let bit = |i: usize| if coded[i / 8] >> (7 - i % 8) & 1 == 1 { 1.0 } else { -1.0 };
        for i in 0..n * 8 + 6 {
            v.push(bit(2 * i), bit(2 * i + 1));
        }
        let mut bits = Vec::new();
        v.traceback(0, 6, &mut bits);
        crate::pack(&bits)
    } else {
        coded.to_vec()
    };
    if flags & SCRAMBLER != 0 {
        crate::randomise(&mut data);
    }
    rs_shortened(rs, &data)
}

/// Reed-Solomon (255,223) on a shortened block (data then 32 parity bytes); the corrected data.
pub fn rs_shortened(rs: &Rs, block: &[u8]) -> Option<Vec<u8>> {
    if block.len() <= 32 || block.len() > 255 {
        return None;
    }
    let mut cw = vec![0u8; 255 - block.len()];
    cw.extend(block);
    rs.decode(&mut cw)?;
    Some(cw[255 - block.len()..223].to_vec())
}

/// AX100 Reed-Solomon mode on hard line bits: G3RUH descrambler, sync word, length byte (counting
/// itself), data and 32 parity bytes.
pub struct RsMode {
    scr: G3ruhScrambler,
    frames: SyncFrames,
    rs: Rs,
}

impl Default for RsMode {
    fn default() -> Self {
        Self { scr: G3ruhScrambler::default(), frames: SyncFrames::new(AX100_SYNC), rs: Rs::default() }
    }
}

impl RsMode {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let bit = self.scr.descramble(bit);
        let rs = &self.rs;
        self.frames.push(bit, |b| match b.first().map(|&l| l as usize) {
            None => Step::More,
            Some(len) if len < 34 => Step::Stop(None),
            Some(len) if b.len() < len => Step::More,
            Some(len) => Step::Stop(rs_shortened(rs, &b[1..len])),
        })
    }
}

/// Transmitter side, for tests and the demo radio: the bytes from the sync word on.
pub mod synth {
    use super::*;

    /// Data then its 32 RS parity bytes.
    fn with_parity(payload: &[u8]) -> Vec<u8> {
        let mut msg = vec![0u8; 223 - payload.len()];
        msg.extend(payload);
        let mut block = payload.to_vec();
        block.extend(Rs::default().encode(&msg));
        block
    }

    /// "ASM+Golay": sync word, length with the randomiser and RS flags (and the convolutional code
    /// when `conv`), then the coded block. `payload` up to 223 bytes, or 94 with `conv`.
    pub fn golay(sync: u32, payload: &[u8], conv: bool) -> Vec<u8> {
        let mut block = with_parity(payload);
        crate::randomise(&mut block);
        let mut flags = SCRAMBLER | REED_SOLOMON;
        if conv {
            flags |= VITERBI;
            let bits: Vec<u8> = block.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).chain([0; 8]).collect();
            block = crate::pack(&conv_encode(&bits, CONV, [false; 2]));
        }
        let mut out = sync.to_be_bytes().to_vec();
        out.extend(&golay24_encode(block.len() as u32 | flags).to_be_bytes()[1..]);
        out.extend(block);
        out
    }

    /// Reed-Solomon mode, before the G3RUH scrambler: sync word, length byte, data, parity.
    pub fn rs_mode(payload: &[u8]) -> Vec<u8> {
        let block = with_parity(payload);
        let mut out = AX100_SYNC.to_be_bytes().to_vec();
        out.push(block.len() as u8 + 1);
        out.extend(block);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits;

    fn run(d: &mut impl FnMut(bool) -> Option<Vec<u8>>, bytes: &[u8], flip: &[usize]) -> Vec<Vec<u8>> {
        let mut b: Vec<bool> = [0x55u8; 8].iter().chain(bytes).chain(&[0x55; 4]).flat_map(|&x| bits(x)).collect();
        for &i in flip {
            b[64 + i] ^= true;
        }
        b.into_iter().filter_map(d).collect()
    }

    #[test]
    fn golay_corrects_three() {
        let w = golay24_encode(0x5A3);
        assert_eq!(golay24_decode(w ^ 0x80_0101), Some(0x5A3));
        assert_ne!(golay24_decode(w ^ 0x80_1111), Some(0x5A3));
    }

    #[test]
    fn golay_with_convolutional_code() {
        let payload: Vec<u8> = (0..40u8).map(|i| i * 3).collect();
        let tx = synth::golay(U482C_SYNC, &payload, true);
        let mut g = Golay::new(U482C_SYNC);
        // Twenty wrong coded bits are left to the Viterbi decoder; one corrupt sync bit too.
        let flip: Vec<usize> = (0..20).map(|i| 64 + i * 37).chain([5]).collect();
        assert_eq!(run(&mut |b| g.push(b), &tx, &flip), vec![payload.clone()]);
        // Inverted polarity decodes the same.
        let inv: Vec<u8> = tx.iter().map(|b| !b).collect();
        assert_eq!(run(&mut |b| g.push(b), &inv, &[]), vec![payload.clone()]);
        // The other sync word does not.
        let mut ax = Golay::new(AX100_SYNC);
        assert!(run(&mut |b| ax.push(b), &tx, &[]).is_empty());
        // An AX100 frame with the code decodes too.
        let tx = synth::golay(AX100_SYNC, &payload, true);
        assert_eq!(run(&mut |b| ax.push(b), &tx, &flip), vec![payload]);
    }

    #[test]
    fn u482c_without_reed_solomon_is_skipped() {
        let mut tx = U482C_SYNC.to_be_bytes().to_vec();
        tx.extend(&golay24_encode(40 | SCRAMBLER).to_be_bytes()[1..]);
        tx.extend([0x42; 40]);
        let mut g = Golay::new(U482C_SYNC);
        assert!(run(&mut |b| g.push(b), &tx, &[]).is_empty());
    }

    #[test]
    fn rs_mode_corrects_and_rejects() {
        let payload: Vec<u8> = (0..50u8).map(|i| i ^ 0x5A).collect();
        let tx = synth::rs_mode(&payload);
        let mut tx_scr = G3ruhScrambler::default();
        let line: Vec<u8> = crate::pack(
            &[0x55u8; 8].iter().chain(&tx).chain(&[0x55; 4]).flat_map(|&x| bits(x)).map(|b| tx_scr.scramble(b) as u8).collect::<Vec<_>>(),
        );
        let decode = |line: &[u8], flip: &[usize]| {
            let mut rx = RsMode::default();
            let mut b: Vec<bool> = line.iter().flat_map(|&x| bits(x)).collect();
            for &i in flip {
                b[i] ^= true;
            }
            b.into_iter().filter_map(|x| rx.push(x)).collect::<Vec<_>>()
        };
        // Byte errors after the length byte are corrected (one line bit error makes three).
        let flip: Vec<usize> = (0..5).map(|i| 64 + 48 + i * 40).collect();
        assert_eq!(decode(&line, &flip), vec![payload]);
        // Too many errors: nothing.
        let flip: Vec<usize> = (0..40).map(|i| 64 + 48 + i * 15).collect();
        assert!(decode(&line, &flip).is_empty());
    }
}
