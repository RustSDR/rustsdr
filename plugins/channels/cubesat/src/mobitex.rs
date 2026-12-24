//! Mobitex and Mobitex-NX (BEESAT, TECHNOSAT and other TU Berlin satellites, 4800–9600 Bd FSK),
//! after gr-satellites `mobitex_deframer.py`, `mobitex_to_datablocks.py`, `mobitex_fec.py` and
//! `tubix20_reframer.py` (GPL-3.0-or-later): a 16-bit sync word (0x5765, or 0x0EF0 for NX), two
//! control bytes with a (12,8) Hamming code that give the number of data blocks, a callsign with
//! its CRC-16, then 1–32 blocks of 30 bytes: scrambled, bit-interleaved 12 × 20, twenty (12,8)
//! codewords and a CRC-16/X.25 over 18 data bytes. Out comes the TUBiX20 "master frame" that
//! gr-satellites gives: control, callsign, its CRC, the 18-byte blocks, then 0xAA, a 32-bit mask
//! of the blocks whose CRC failed (little-endian) and 0xBB.
//!
//! Two satellite variants (gr-satellites `mobitex_to_datablocks.py`), both on the NX sync word:
//! BEESAT-1 sends no callsign and its CRC (a 3-byte header; its master frame is the control bytes,
//! the blocks and the appendix), and BEESAT-9 (callsign DP0BEM) always sends 32 blocks, whatever
//! its control bytes say.

use crate::{Step, SyncFrames, crc16_msb};
use sdr_dsp::packet::crc16_x25;

const SYNCS: [u64; 2] = [0x5765, 0x0EF0];
const NX: u16 = 0x0EF0;
const HEADER: usize = 11;
/// BEESAT-1's header: the control bytes and their check bits only.
const HEADER_B1: usize = 3;
const BEESAT9: &[u8; 6] = b"DP0BEM";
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
/// whether it checks: every codeword correctable and the CRC right.
fn block(b: &[u8], scr: &mut Scrambler) -> (Vec<u8>, bool) {
    let bits: Vec<u8> = b.iter().flat_map(|&x| crate::bits(x)).map(|x| x as u8 ^ scr.next()).collect();
    let cws: Vec<u16> = (0..20).map(|c| (0..12).fold(0u16, |w, r| w << 1 | bits[r * 20 + c] as u16)).collect();
    let fixed = cws.iter().all(|&cw| fec_decode(cw).is_some());
    let data: Vec<u8> = cws.iter().map(|&cw| fec_decode(cw).unwrap_or((cw >> 4) as u8)).collect();
    let ok = fixed && crc16_x25(&data[..18]) == u16::from_be_bytes([data[18], data[19]]);
    (data[..18].to_vec(), ok)
}

/// Control byte `i` (0 or 1) of a header, one wrong bit corrected; `None` when uncorrectable.
fn control(h: &[u8], i: usize) -> Option<u8> {
    fec_decode((h[i] as u16) << 4 | (h[2] >> (4 - 4 * i) & 15) as u16)
}

/// The number of blocks from the control bytes (as received if their code is broken).
fn blocks(h: &[u8]) -> usize {
    (control(h, 0).unwrap_or(h[0]) & 0x1F) as usize + 1
}

/// The number of blocks of a frame with a callsign: 32 for BEESAT-9 (its callsign within two
/// wrong bits), otherwise from the control bytes.
fn blocks_called(h: &[u8]) -> usize {
    let d: u32 = h[3..9].iter().zip(BEESAT9).map(|(a, b)| (a ^ b).count_ones()).sum();
    if d <= 2 { 32 } else { blocks(h) }
}

/// The master frame of a frame with a header of `header` bytes (11 with a callsign, 3 without).
fn frame(b: &[u8], header: usize) -> Option<Vec<u8>> {
    let mut out = vec![control(b, 0).unwrap_or(b[0]), control(b, 1).unwrap_or(b[1])];
    if header == HEADER {
        out.extend(fix_call(&b[3..HEADER])?);
    }
    let mut scr = Scrambler(0x1FF);
    let mut failed = 0u32;
    for (i, blk) in b[header..].chunks(BLOCK).enumerate() {
        let (data, ok) = block(blk, &mut scr);
        out.extend(data);
        failed |= (!ok as u32) << i;
    }
    let n = (b.len() - header) / BLOCK;
    (failed.count_ones() < n as u32).then_some(())?;
    out.push(0xAA);
    out.extend(failed.to_le_bytes());
    out.push(0xBB);
    Some(out)
}

/// Mobitex and Mobitex-NX with a callsign, and BEESAT-1 (NX without one).
pub struct Mobitex {
    called: Vec<SyncFrames>,
    beesat1: SyncFrames,
}

impl Default for Mobitex {
    fn default() -> Self {
        Self { called: SYNCS.iter().map(|&s| SyncFrames::with(s, 16, 3)).collect(), beesat1: SyncFrames::with(NX as u64, 16, 3) }
    }
}

impl Mobitex {
    /// A master frame, named "Mobitex" or "BEESAT-1".
    pub fn push(&mut self, bit: bool) -> Option<(&'static str, Vec<u8>)> {
        let mut out = None;
        for f in &mut self.called {
            let got = f.push(bit, |b| {
                if b.len() == HEADER && fix_call(&b[3..]).is_none() {
                    return Step::Stop(None);
                }
                if b.len() >= HEADER && b.len() == HEADER + BLOCK * blocks_called(b) {
                    return Step::Stop(frame(b, HEADER));
                }
                Step::More
            });
            out = out.or(got.map(|f| ("Mobitex", f)));
        }
        let got = self.beesat1.push(bit, |b| {
            // No callsign to check: both control codewords must be correctable (gr-satellites'
            // `drop_invalid_control`), and the first block must check, or a false sync word (three
            // wrong bits in 16 allowed) would hold the candidate for up to 32 blocks.
            // shortcut: a frame whose first block is damaged is lost; gr-satellites keeps any frame
            // with one good block. Upgrade if real BEESAT-1 passes lose frames this way.
            if b.len() == HEADER_B1 && (control(b, 0).is_none() || control(b, 1).is_none()) {
                return Step::Stop(None);
            }
            if b.len() == HEADER_B1 + BLOCK && !block(&b[HEADER_B1..], &mut Scrambler(0x1FF)).1 {
                return Step::Stop(None);
            }
            if b.len() >= HEADER_B1 + BLOCK && b.len() == HEADER_B1 + BLOCK * blocks(b) {
                return Step::Stop(frame(b, HEADER_B1));
            }
            Step::More
        });
        out.or(got.map(|f| ("BEESAT-1", f)))
    }
}

/// Transmitter side: sync word (0x5765), header and blocks for `callsign` (6 ASCII bytes) and
/// `data` in 18-byte blocks (1–32 of them).
pub fn encode(callsign: &[u8; 6], data: &[u8]) -> Vec<u8> {
    encode_with(0x5765, Some(callsign), data)
}

/// Like [`encode`] with another sync word, and without a callsign for BEESAT-1.
pub fn encode_with(sync: u16, callsign: Option<&[u8; 6]>, data: &[u8]) -> Vec<u8> {
    let n = data.len().div_ceil(18);
    let c = [0x20 | (n - 1) as u8, 0x02];
    let mut out = sync.to_be_bytes().to_vec();
    out.extend([c[0], c[1], (fec_encode(c[0]) << 4 | fec_encode(c[1])) as u8]);
    if let Some(callsign) = callsign {
        out.extend(callsign);
        out.extend(call_crc(callsign).to_be_bytes());
    }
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
        assert_eq!(got, vec![("Mobitex", want)]);
    }

    #[test]
    fn synthetic_frame_with_errors_and_a_broken_one() {
        let data: Vec<u8> = (0..50).map(|i| i * 3).collect();
        let tx = encode(b"DP0ABC", &data);
        let run = |tx: &[u8], flip: &dyn Fn(usize) -> bool| {
            let mut rx = Mobitex::default();
            let line: Vec<bool> = [0xAAu8; 4].iter().chain(tx).chain(&[0xAA; 4]).flat_map(|&b| bits(b)).collect();
            line.iter().enumerate().filter_map(|(i, &b)| rx.push(b ^ flip(i)).map(|f| f.1)).collect::<Vec<_>>()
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

    fn run_nx(tx: &[u8], flip: impl Fn(usize) -> bool) -> Vec<(&'static str, Vec<u8>)> {
        let mut rx = Mobitex::default();
        let line: Vec<bool> = [0xAAu8; 4].iter().chain(tx).chain(&[0xAA; 4]).flat_map(|&b| bits(b)).collect();
        line.iter().enumerate().filter_map(|(i, &b)| rx.push(b ^ flip(i))).collect()
    }

    #[test]
    fn beesat1_without_a_callsign() {
        let data: Vec<u8> = (0..40).map(|i| i * 5 + 1).collect();
        let tx = encode_with(NX, None, &data);
        // A wrong bit in the sync word and one in each codeword of the first block.
        let got = run_nx(&tx, |i| i == 32 + 3 || (32 + 40..32 + 40 + 20).contains(&i));
        assert_eq!(got.len(), 1, "{got:?}");
        let (name, f) = &got[0];
        assert_eq!(*name, "BEESAT-1");
        assert_eq!(&f[..2], &tx[2..4]);
        assert_eq!(&f[2..2 + 40], &data[..]);
        assert_eq!(&f[f.len() - 6..], &[0xAA, 0, 0, 0, 0, 0xBB]);
        // Its first block broken: dropped.
        assert!(run_nx(&tx, |i| (32 + 40..32 + 40 + 240).contains(&i) && i % 5 == 0).is_empty());
    }

    /// Bits after a false NX sync word on other satellites' recordings, whose first block's CRC
    /// held by chance: `atl_1` at 9600 Bd (an uncorrectable control byte, one block) and
    /// `smog_p_long` at 12500 Bd (uncorrectable codewords in the first block; seven blocks, the
    /// rest left out as zeros).
    #[test]
    fn beesat1_false_syncs_give_nothing() {
        const ATL_1: [u8; 33] = [
            0x00, 0x3f, 0xe0, 0x00, 0x7f, 0xc0, 0x00, 0xff, 0x41, 0xff, 0x01, 0xfe, 0x00, 0x07, 0xfc, 0x00, 0x07, 0xff, 0xff, 0xff,
            0xf0, 0x1f, 0xc0, 0x00, 0x00, 0x00, 0x7f, 0xff, 0x80, 0x00, 0xff, 0xff, 0xff,
        ];
        const SMOG_P_LONG: [u8; 33] = [
            0x07, 0xff, 0xff, 0xff, 0xf0, 0x1f, 0xff, 0xff, 0xff, 0xc0, 0x03, 0xf8, 0x00, 0x3f, 0xff, 0xe0, 0x00, 0x00, 0x00, 0x1f,
            0xff, 0xff, 0xff, 0xff, 0xe0, 0x00, 0x01, 0xff, 0x80, 0x0f, 0xf8, 0x01, 0xff,
        ];
        let tx = |b: &[u8], n: usize| [&NX.to_be_bytes()[..], b, &vec![0; HEADER_B1 + BLOCK * n - b.len()]].concat();
        assert_eq!(run_nx(&tx(&ATL_1, 1), |_| false), vec![]);
        assert_eq!(run_nx(&tx(&SMOG_P_LONG, 7), |_| false), vec![]);
    }

    #[test]
    fn beesat9_always_has_32_blocks() {
        let data: Vec<u8> = (0..32 * 18).map(|i| (i * 7) as u8).collect();
        let mut tx = encode_with(NX, Some(BEESAT9), &data);
        // Two wrong bits in the first control byte: its count is lost, BEESAT-9's is known.
        tx[2] ^= 0x03;
        let got = run_nx(&tx, |_| false);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, "Mobitex");
        assert_eq!(&got[0].1[2..8], BEESAT9);
        assert_eq!(&got[0].1[10..10 + 32 * 18], &data[..]);
        // Another callsign with the same damage: the wrong count, so no frame ends where it should.
        let mut tx = encode_with(NX, Some(b"DP0XYZ"), &data);
        tx[2] ^= 0x03;
        assert!(run_nx(&tx, |_| false).iter().all(|f| f.1.len() != 10 + 32 * 18 + 6));
    }
}
