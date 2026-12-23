//! Mobitex and Mobitex-NX (BEESAT, TECHNOSAT and other TU Berlin satellites, 4800–9600 Bd FSK),
//! after gr-satellites `mobitex_deframer.py`, `mobitex_to_datablocks.py`, `mobitex_fec.py` and
//! `tubix20_reframer.py` (GPL-3.0-or-later): a 16-bit sync word (0x5765, or 0x0EF0 for NX), two
//! control bytes with a (12,8) Hamming code that give the number of data blocks, a callsign with
//! its CRC-16, then 1–32 blocks of 30 bytes: scrambled, bit-interleaved 12 × 20, twenty (12,8)
//! codewords and a CRC-16/X.25 over 18 data bytes. Out comes the TUBiX20 "master frame" that
//! gr-satellites gives: control, callsign, its CRC, the 18-byte blocks, then 0xAA, a 32-bit mask
//! of the blocks whose CRC failed (little-endian) and 0xBB.

use crate::{Step, SyncFrames, crc16_msb};
use sdr_dsp::packet::crc16_x25;

const SYNCS: [u64; 2] = [0x5765, 0x0EF0];
const HEADER: usize = 11;
const BLOCK: usize = 30;
/// Wrong callsign and CRC bits corrected (gr-satellites' default without a known callsign).
const CALL_FLIPS: usize = 2;
const FEC: [u16; 4] = [0b1110_1100_1000, 0b1101_0011_0100, 0b1011_1010_0010, 0b0111_0101_0001];

fn syndrome(cw: u16) -> u16 {
    FEC.iter().fold(0, |s, &row| s << 1 | ((cw & row).count_ones() & 1) as u16)
}

/// (12,8) codeword → the data byte, with one wrong bit corrected; `None` when uncorrectable.
pub fn fec_decode(cw: u16) -> Option<u8> {
    let s = syndrome(cw);
    if s == 0 {
        return Some((cw >> 4) as u8);
    }
    (0..12).find(|&p| syndrome(1 << p) == s).map(|p| ((cw ^ 1 << p) >> 4) as u8)
}

/// Data byte → its 4 check bits.
pub fn fec_encode(b: u8) -> u16 {
    syndrome((b as u16) << 4)
}

fn call_crc(call: &[u8]) -> u16 {
    crc16_msb(call, 0x1021, 0)
}

/// Callsign and its CRC with up to [`CALL_FLIPS`] wrong bits corrected (the CRC is linear, so each
/// bit position changes the mismatch by a fixed word).
fn fix_call(cc: &[u8]) -> Option<Vec<u8>> {
    let word = |b: &[u8]| call_crc(&b[..6]) ^ u16::from_be_bytes([b[6], b[7]]);
    let s = word(cc);
    let e: Vec<u16> = (0..64).map(|p| {
        let mut z = [0u8; 8];
        z[p / 8] = 0x80 >> (p % 8);
        word(&z)
    }).collect();
    let flips: Option<Vec<usize>> = if s == 0 {
        Some(vec![])
    } else if let Some(p) = (0..64).find(|&p| e[p] == s) {
        Some(vec![p])
    } else if CALL_FLIPS >= 2 {
        (0..64).flat_map(|p| (p + 1..64).map(move |q| (p, q))).find(|&(p, q)| e[p] ^ e[q] == s).map(|(p, q)| vec![p, q])
    } else {
        None
    };
    let mut out = cc.to_vec();
    for p in flips? {
        out[p / 8] ^= 0x80 >> (p % 8);
    }
    out[..6].is_ascii().then_some(out)
}

/// The scrambler (x^9 + x^5 + 1 in GNU Radio's LFSR, seed 0x1FF), restarted at each frame.
struct Scrambler(u16);

impl Scrambler {
    fn next(&mut self) -> u8 {
        let out = (self.0 & 1) as u8;
        let new = (self.0 & 0x22).count_ones() as u16 & 1;
        self.0 = self.0 >> 1 | new << 9;
        out
    }
}

/// One 30-byte block (the scrambler running on from the previous block) → 18 data bytes and
/// whether its CRC checks.
fn block(b: &[u8], scr: &mut Scrambler) -> (Vec<u8>, bool) {
    let bits: Vec<u8> = b.iter().flat_map(|&x| crate::bits(x)).map(|x| x as u8 ^ scr.next()).collect();
    let data: Vec<u8> = (0..20).map(|c| (0..12).fold(0u16, |w, r| w << 1 | bits[r * 20 + c] as u16)).map(|cw| fec_decode(cw).unwrap_or((cw >> 4) as u8)).collect();
    let ok = crc16_x25(&data[..18]) == u16::from_be_bytes([data[18], data[19]]);
    (data[..18].to_vec(), ok)
}

/// The number of blocks from the control bytes, or `None` if their code is broken.
fn blocks(h: &[u8]) -> usize {
    let c0 = fec_decode((h[0] as u16) << 4 | (h[2] >> 4) as u16).unwrap_or(h[0]);
    (c0 & 0x1F) as usize + 1
}

fn frame(b: &[u8]) -> Option<Vec<u8>> {
    let call = fix_call(&b[3..HEADER])?;
    let c0 = fec_decode((b[0] as u16) << 4 | (b[2] >> 4) as u16).unwrap_or(b[0]);
    let c1 = fec_decode((b[1] as u16) << 4 | (b[2] & 15) as u16).unwrap_or(b[1]);
    let mut out = vec![c0, c1];
    out.extend(call);
    let mut scr = Scrambler(0x1FF);
    let mut failed = 0u32;
    for (i, blk) in b[HEADER..].chunks(BLOCK).enumerate() {
        let (data, ok) = block(blk, &mut scr);
        out.extend(data);
        failed |= (!ok as u32) << i;
    }
    let n = (b.len() - HEADER) / BLOCK;
    (failed.count_ones() < n as u32).then_some(())?;
    out.push(0xAA);
    out.extend(failed.to_le_bytes());
    out.push(0xBB);
    Some(out)
}

pub struct Mobitex(Vec<SyncFrames>);

impl Default for Mobitex {
    fn default() -> Self {
        Self(SYNCS.iter().map(|&s| SyncFrames::with(s, 16, 3)).collect())
    }
}

impl Mobitex {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let mut out = None;
        for f in &mut self.0 {
            let got = f.push(bit, |b| {
                if b.len() == HEADER && fix_call(&b[3..]).is_none() {
                    return Step::Stop(None);
                }
                if b.len() >= HEADER && b.len() == HEADER + BLOCK * blocks(b) {
                    return Step::Stop(frame(b));
                }
                Step::More
            });
            out = out.or(got);
        }
        out
    }
}

/// Transmitter side: sync word (0x5765), header and blocks for `callsign` (6 ASCII bytes) and
/// `data` in 18-byte blocks (1–32 of them).
pub fn encode(callsign: &[u8; 6], data: &[u8]) -> Vec<u8> {
    let n = data.len().div_ceil(18);
    let c = [0x20 | (n - 1) as u8, 0x02];
    let mut out = vec![0x57, 0x65, c[0], c[1], (fec_encode(c[0]) << 4 | fec_encode(c[1])) as u8];
    out.extend(callsign);
    out.extend(call_crc(callsign).to_be_bytes());
    let mut scr = Scrambler(0x1FF);
    for k in 0..n {
        let mut d: Vec<u8> = (0..18).map(|i| data.get(k * 18 + i).copied().unwrap_or(0)).collect();
        d.extend(crc16_x25(&d).to_be_bytes());
        let cws: Vec<u16> = d.iter().map(|&b| (b as u16) << 4 | fec_encode(b)).collect();
        let mut bits = vec![0u8; 240];
        for (c, cw) in cws.iter().enumerate() {
            for r in 0..12 {
                bits[r * 20 + c] = (cw >> (11 - r) & 1) as u8;
            }
        }
        let bits: Vec<u8> = bits.iter().map(|&b| b ^ scr.next()).collect();
        out.extend(crate::pack(&bits));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits;

    #[test]
    fn fec_corrects_one_bit() {
        for b in [0u8, 0x5A, 0xFF] {
            let cw = (b as u16) << 4 | fec_encode(b);
            assert!((0..12).all(|p| fec_decode(cw ^ 1 << p) == Some(b)));
        }
    }

    /// gr-satellites' `qa_mobitex_deframer`: soft symbols of a BEESAT-9 Mobitex-NX frame and the
    /// master frame it must give.
    #[test]
    fn beesat9_test_vector() {
        let raw = include_bytes!("../testdata/beesat9_mobitex_symbols.f32");
        let want = include_bytes!("../testdata/beesat9_mobitex_frame.bin").to_vec();
        let mut rx = Mobitex::default();
        let got: Vec<_> = raw.as_chunks::<4>().0.iter().filter_map(|&b| rx.push(f32::from_le_bytes(b) < 0.0)).collect();
        assert_eq!(got, vec![want]);
    }

    #[test]
    fn synthetic_frame_with_errors_and_a_broken_one() {
        let data: Vec<u8> = (0..50).map(|i| i * 3).collect();
        let tx = encode(b"DP0ABC", &data);
        let run = |tx: &[u8], flip: &dyn Fn(usize) -> bool| {
            let mut rx = Mobitex::default();
            let line: Vec<bool> = [0xAAu8; 4].iter().chain(tx).chain(&[0xAA; 4]).flat_map(|&b| bits(b)).collect();
            line.iter().enumerate().filter_map(|(i, &b)| rx.push(b ^ flip(i))).collect::<Vec<_>>()
        };
        // One wrong bit in each codeword's span, two in the callsign: all corrected.
        let got = run(&tx, &|i| i == 32 + 40 + 3 || i == 32 + 40 + 17 || (i > 32 + 88 && i % 240 == 5));
        assert_eq!(got.len(), 1);
        let f = &got[0];
        assert_eq!(&f[2..8], b"DP0ABC");
        assert_eq!(&f[10..10 + 50], &data[..]);
        assert_eq!(&f[f.len() - 6..], &[0xAA, 0, 0, 0, 0, 0xBB]);
        // Every block broken: nothing.
        assert!(run(&tx, &|i| i > 32 + 88 && i % 3 == 0).is_empty());
    }
}
