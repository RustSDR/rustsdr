//! AX5043 FEC framing (CAPE-3 at 1200 Bd FSK), after gr-satellites `ax5043_deframer.py`
//! (GPL-3.0-or-later, © Daniel Estevez): the sync word 0x8AE68AE6 (sent several times over), then
//! 4000 coded bits in 4 × 4 bit blocks to transpose, the first bit of each pair inverted, the
//! r=1/2 k=5 convolutional code (taps 25 and 23) from state 0, and HDLC with the CRC-16/USB.

use crate::{Step, SyncFrames};
use sdr_dsp::packet::HdlcDeframer;
use sdr_dsp::viterbi::Trellis;

pub const SYNC: u32 = 0x8AE6_8AE6;
/// Coded bits after the sync word.
const BITS: usize = 4000;
/// Taps on the encoder register whose bit 0 is the newest input.
const TAPS: [u8; 2] = [25, 23];

/// CRC-16/USB (reflected 0x8005, init and final XOR 0xFFFF), sent least significant byte first.
fn crc_ok(f: &[u8]) -> bool {
    let (data, crc) = f.split_at(f.len() - 2);
    !sdr_dsp::crc::crc16_lsb(data, 0xA001, 0xFFFF) == u16::from_le_bytes([crc[0], crc[1]])
}

/// Transposes each 16-bit block as a 4 × 4 matrix (its own inverse).
fn transpose(bits: &mut [u8]) {
    for blk in bits.as_chunks_mut::<16>().0 {
        *blk = std::array::from_fn(|i| blk[i % 4 * 4 + i / 4]);
    }
}

/// The encoder's first output is inverted.
fn invert(bits: &mut [u8]) {
    bits.iter_mut().step_by(2).for_each(|b| *b ^= 1);
}

/// The first HDLC frame in the coded bits after a sync word.
fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut bits: Vec<u8> = bytes.iter().flat_map(|&b| crate::bits(b)).map(u8::from).collect();
    transpose(&mut bits);
    invert(&mut bits);
    let mut t = Trellis::newest_low(5, |s, x| {
        let r = (s << 1 | x) as u8;
        TAPS.iter().enumerate().fold(0, |w, (k, &g)| w | (((r & g).count_ones() & 1) as u8) << k)
    });
    t.start_at(0);
    let mut bm = [0f32; 4];
    for p in bits.as_chunks::<2>().0 {
        // Positive means bit 0 to the trellis.
        Trellis::branch_metrics(&p.map(|b| 1.0 - 2.0 * b as f32), &mut bm);
        t.step(&bm);
    }
    let mut out = Vec::new();
    t.traceback(t.best(), 0, &mut out);
    let mut hdlc = HdlcDeframer::with_check(crc_ok);
    out.into_iter().find_map(|b| hdlc.push(b == 1))
}

/// Frames on hard line bits (either polarity).
pub struct Ax5043 {
    frames: SyncFrames,
    /// The sync word repeats: each copy starts a candidate that finds the same frame.
    last: Vec<u8>,
}

impl Default for Ax5043 {
    fn default() -> Self {
        Self { frames: SyncFrames::new(SYNC), last: Vec::new() }
    }
}

impl Ax5043 {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let f = self.frames.push(bit, |b| if b.len() * 8 < BITS { Step::More } else { Step::Stop(decode(b)) })?;
        (f != self.last).then(|| {
            self.last = f.clone();
            f
        })
    }
}

/// Transmitter side, for tests: the bits after the sync word for one frame (without its CRC).
pub mod synth {
    use super::*;

    pub fn encode(frame: &[u8]) -> Vec<u8> {
        let crc = !sdr_dsp::crc::crc16_lsb(frame, 0xA001, 0xFFFF);
        let f: Vec<u8> = frame.iter().copied().chain(crc.to_le_bytes()).collect();
        let mut hdlc: Vec<u8> = sdr_dsp::packet::hdlc_bits(&[&f], 2, 300).into_iter().map(u8::from).collect();
        hdlc.truncate(BITS / 2);
        let mut bits = crate::conv_encode(&hdlc, TAPS, [false; 2]);
        invert(&mut bits);
        transpose(&mut bits);
        crate::pack(&bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_with_bit_errors() {
        let frame: Vec<u8> = b"\x02CAPE-3 style beacon ".iter().copied().cycle().take(120).collect();
        let tx: Vec<u8> = [0xAA; 8].into_iter().chain([SYNC.to_be_bytes(); 3].concat()).chain(synth::encode(&frame)).collect();
        let mut bits: Vec<bool> = tx.iter().flat_map(|&b| crate::bits(b)).collect();
        for i in (400..bits.len()).step_by(97) {
            bits[i] = !bits[i];
        }
        let mut rx = Ax5043::default();
        let got: Vec<_> = bits.iter().chain(&[false; 64]).filter_map(|&b| rx.push(b)).collect();
        assert_eq!(got, vec![frame.clone()]);
        // A burst the code cannot correct fails the CRC.
        let mut tx = synth::encode(&frame);
        tx[60..70].iter_mut().for_each(|b| *b ^= 0xFF);
        assert!(decode(&tx).is_none());
    }
}
