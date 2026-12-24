//! Swiatowid's image framing (9600 Bd FSK), after gr-satellites `swiatowid_deframer.py`,
//! `swiatowid_packet_crop.py` and `swiatowid_packet_split.py` (GPL-3.0-or-later, © Daniel Estevez):
//! the sync word 0x5B5BDDDD without errors, bytes sent least significant bit first, a 16-bit
//! little-endian length (8 more than the packet), then 58-byte pieces, each a shortened
//! Reed-Solomon codeword with 10 parity bytes (the DVB code: 0x11D, first root α^0). Each piece's
//! 48 data bytes are a little-endian block number and 46 bytes of a JPEG image.

use crate::{Step, SyncFrames};

pub const SYNC: u32 = 0x5B5B_DDDD;
/// The most bytes after the sync word.
const MAX_LEN: usize = 8200;
const PIECE: usize = 58;
const NPAR: usize = 10;

/// Image packets on hard line bits (either polarity).
pub struct Swiatowid(SyncFrames);

impl Default for Swiatowid {
    fn default() -> Self {
        Self(SyncFrames::with(SYNC as u64, 32, 0))
    }
}

impl Swiatowid {
    /// The pieces of a finished packet that pass Reed-Solomon, without their parity.
    pub fn push(&mut self, bit: bool) -> Vec<Vec<u8>> {
        let Some(p) = self.0.push(bit, |b| {
            if b.len() < 2 {
                return Step::More;
            }
            let len = u16::from_le_bytes([b[0].reverse_bits(), b[1].reverse_bits()]) as usize;
            match len.checked_sub(8) {
                Some(n) if n + 2 <= MAX_LEN && n > 2 => {
                    if b.len() < n + 2 { Step::More } else { Step::Stop(Some(b[2..].iter().map(|x| x.reverse_bits()).collect())) }
                }
                _ => Step::Stop(None),
            }
        }) else {
            return Vec::new();
        };
        // The last two bytes may be a CRC-16 and start no piece of their own.
        (0..p.len() - 2)
            .step_by(PIECE)
            .filter_map(|j| {
                let mut c = p[j..(j + PIECE).min(p.len())].to_vec();
                (c.len() > NPAR && sdr_dsp::rs::rs_decode(&mut c, NPAR).is_some()).then(|| c[..c.len() - NPAR].to_vec())
            })
            .collect()
    }
}

/// Transmitter side, for tests: the bytes after the sync word for `pieces` (48 data bytes each).
pub fn encode(pieces: &[[u8; 48]]) -> Vec<u8> {
    let body: Vec<u8> = pieces.iter().flat_map(|d| d.iter().copied().chain(sdr_dsp::rs::rs_parity(d, NPAR))).collect();
    ((body.len() + 8) as u16).to_le_bytes().into_iter().chain(body).map(u8::reverse_bits).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_with_byte_errors() {
        let pieces: Vec<[u8; 48]> = (0..4u8).map(|k| std::array::from_fn(|i| if i == 0 { k } else { (i as u8).wrapping_mul(k + 3) })).collect();
        let mut tx = encode(&pieces);
        // Five byte errors are corrected; the third piece gets six and is dropped.
        for i in [2, 9, 20, 33, 50, 2 + 2 * PIECE, 5 + 2 * PIECE, 9 + 2 * PIECE, 14 + 2 * PIECE, 30 + 2 * PIECE, 40 + 2 * PIECE] {
            tx[i] ^= 0x5A;
        }
        let tx: Vec<u8> = [0xAA; 4].into_iter().chain(SYNC.to_be_bytes()).chain(tx).chain([0xAA; 4]).collect();
        let mut rx = Swiatowid::default();
        let got: Vec<Vec<u8>> = tx.iter().flat_map(|&b| crate::bits(b)).flat_map(|b| rx.push(!b)).collect();
        assert_eq!(got, [0, 1, 3].map(|k| pieces[k].to_vec()));
    }
}
