//! GEOSCAN framing (Geoscan-Edelveis and the Geoscan satellites, 9600 Bd FSK), after gr-satellites
//! `geoscan_deframer.py` (GPL-3.0-or-later, © Daniel Estevez): a TI CC1125 radio's packet with the
//! sync word 0x930B51DE, a fixed length (66 or 74 bytes), PN9 whitening and the CC11xx CRC-16
//! (poly 0x8005, init 0xFFFF, big-endian) in the last two bytes.

use crate::{Step, SyncFrames, crc16_msb};

pub const SYNC: u32 = 0x930B_51DE;
/// Frame sizes in gr-satellites' satellite files, CRC included.
const SIZES: [usize; 2] = [66, 74];

/// The CC11xx PN9 whitening sequence (x^9 + x^5 + 1 from all ones), one byte per frame byte.
pub fn pn9(n: usize) -> Vec<u8> {
    let mut k = 0x1FFu16;
    (0..n)
        .map(|_| {
            let b = k as u8;
            for _ in 0..8 {
                k = k >> 1 | ((k ^ k >> 5) & 1) << 8;
            }
            b
        })
        .collect()
}

/// The data bytes (without the CRC) if `b` de-whitens to a frame whose CRC checks.
fn check(b: &[u8]) -> Option<Vec<u8>> {
    let p: Vec<u8> = b.iter().zip(pn9(b.len())).map(|(b, p)| b ^ p).collect();
    let (data, crc) = p.split_at(p.len() - 2);
    (crc16_msb(data, 0x8005, 0xFFFF) == u16::from_be_bytes([crc[0], crc[1]])).then(|| data.to_vec())
}

pub struct Geoscan(SyncFrames);

impl Default for Geoscan {
    fn default() -> Self {
        Self(SyncFrames::new(SYNC))
    }
}

impl Geoscan {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        self.0.push(bit, |b| match SIZES.contains(&b.len()).then(|| check(b)).flatten() {
            Some(f) => Step::Stop(Some(f)),
            None if b.len() >= SIZES[1] => Step::Stop(None),
            None => Step::More,
        })
    }
}

/// Transmitter side: sync word, whitened data and CRC (`data` of 64 or 72 bytes).
pub fn frame(data: &[u8]) -> Vec<u8> {
    let mut f = data.to_vec();
    f.extend(crc16_msb(data, 0x8005, 0xFFFF).to_be_bytes());
    let n = f.len();
    f.iter_mut().zip(pn9(n)).for_each(|(b, p)| *b ^= p);
    SYNC.to_be_bytes().into_iter().chain(f).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits;

    #[test]
    fn pn9_starts_like_the_cc1101_table() {
        assert_eq!(pn9(6), [0xFF, 0xE1, 0x1D, 0x9A, 0xED, 0x85]);
    }

    #[test]
    fn frames_of_both_sizes_and_a_bad_crc() {
        for n in [64, 72] {
            let data: Vec<u8> = (0..n).map(|i| (i * 5 + 3) as u8).collect();
            let tx = frame(&data);
            let run = |tx: &[u8]| {
                let mut rx = Geoscan::default();
                // Inverted polarity, as an FM receiver may give.
                [0xAAu8; 8].iter().chain(tx).chain(&[0xAA; 12]).flat_map(|&b| bits(b)).filter_map(|b| rx.push(!b)).collect::<Vec<_>>()
            };
            assert_eq!(run(&tx), vec![data.clone()], "{n}");
            let mut bad = tx.clone();
            bad[20] ^= 0x10;
            assert!(run(&bad).is_empty(), "{n}");
        }
    }
}
