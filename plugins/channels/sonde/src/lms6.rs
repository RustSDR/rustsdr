//! Lockheed Martin LMS6-403: 2-FSK at 4800 symbols/s carrying one continuous stream under the
//! rate 1/2, K = 7 convolutional code (the CCSDS generators, second output inverted). The decoded
//! stream (bytes LSB first) is 260-byte blocks: a zero byte, the sync 58 F3 3F B8 and an
//! RS(255,223) codeword (the CCSDS code, conventional basis). The blocks' 223 message bytes form
//! one byte stream with a 223-byte frame every second: 24 54 00 00 (00 05 on the LMS6-403-2), the
//! fields big-endian, and a CRC-16 (poly 0x1021, init 0) over the first 221 bytes. Fields: serial
//! (low 24 bits at 0x04), frame counter (0x08), GPS time of week in ms (0x0A), latitude and
//! longitude (0x12, 0x16, 2^31 = 180°), height above the ellipsoid in mm (0x1A), and east, north
//! and up velocity in mm/s (24 bits at 0x1E, 0x21, 0x24). There is no GPS week: the time of day
//! only.
//!
//! Ported from airframesio's xng `lms6/mod.rs` (MIT): the code, block and frame layout, the field
//! offsets and scales, and its tests' real frames; see THIRD_PARTY.md.

use super::{Boxcar, GPS_LEAP_S, Slicer, Telemetry, be, stamp, sync};
use sdr_ch_wxsat::fec::Rs;
use sdr_dsp::viterbi::Viterbi;

pub const BAUD: f64 = 4800.0;
/// The coded block sync (58 F3 3F B8 after the zero byte), one bit per symbol.
const SYNC: u64 = 0x5608_1C97_1AA7_3D3E;
/// The code's generators on a register whose bit 0 is the newest input (171 and 133 octal).
const G1: u8 = 0x4F;
const G2: u8 = 0x6D;
const RS_K: usize = 223;
/// Symbols from one block's sync to the next (260 bytes at rate 1/2); a block is read whole.
const BLOCK_SYMS: usize = 2 * 8 * 260;
pub const FRAME_LEN: usize = 223;
const CRC_POS: usize = 221;
/// 2^31 = 180°.
const SEMI: f64 = (1u64 << 31) as f64 / 180.0;

/// Whether `f` starts a data frame whose CRC holds.
fn frame_ok(f: &[u8]) -> bool {
    f.len() >= FRAME_LEN
        && f[..3] == [0x24, 0x54, 0x00]
        && matches!(f[3], 0x00 | 0x05)
        && be(f, CRC_POS, 2) == Some(sdr_dsp::crc::crc16(&f[..CRC_POS], 0x1021, 0) as u64)
}

/// A CRC-checked data frame to telemetry.
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    if !frame_ok(f) {
        return None;
    }
    let serial = be(f, 4, 4)? & 0xFF_FFFF;
    if serial == 0 {
        return None;
    }
    let i32b = |o| be(f, o, 4).map(|v| v as u32 as i32 as f64);
    let i24b = |o| be(f, o, 3).map(|v| ((v as u32) << 8) as i32 as f64 / 256.0 / 1000.0);
    let (ve, vn, vu) = (i24b(0x1E)?, i24b(0x21)?, i24b(0x24)?);
    let tow_ms = be(f, 0x0A, 4)? as i64;
    let mut t = Telemetry {
        model: "LMS6".into(),
        serial: serial.to_string(),
        frame: be(f, 8, 2)? as u32,
        lat: Some(i32b(0x12)? / SEMI),
        lon: Some(i32b(0x16)? / SEMI),
        alt_m: Some(i32b(0x1A)? / 1000.0),
        speed_ms: Some(ve.hypot(vn)),
        climb_ms: Some(vu),
        ..Default::default()
    };
    if tow_ms < 7 * 86_400_000 {
        stamp(&mut t, tow_ms / 1000 - GPS_LEAP_S, false);
    }
    Some(t)
}

/// One LMS6 receiver: symbol slicer, block sync, Viterbi and Reed-Solomon per block, and the
/// message stream that frames are cut from.
pub struct Lms6 {
    slicer: Slicer,
    boxcar: Boxcar,
    window: u64,
    syms: u64,
    /// When armed: (inverted, symbol index of the sync, soft symbols from the sync).
    block: Option<(bool, u64, Vec<f32>)>,
    /// Where the last good block started; a block one block later continues the stream.
    last_block: Option<u64>,
    stream: Vec<u8>,
    rs: Rs,
}

impl Lms6 {
    pub fn new(rate: f64) -> Self {
        Self {
            slicer: Slicer::new(BAUD, rate),
            boxcar: Boxcar::new((rate / BAUD).round() as usize),
            window: 0,
            syms: 0,
            block: None,
            last_block: None,
            stream: Vec::new(),
            rs: Rs::default(),
        }
    }

    /// Feeds one (DC-blocked) discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let s = self.slicer.push(self.boxcar.push(d))?;
        self.syms += 1;
        self.window = (self.window << 1) | (s > 0.0) as u64;
        if let Some((inv, _, buf)) = &mut self.block {
            buf.push(if *inv { -s } else { s });
            if buf.len() < BLOCK_SYMS {
                return None;
            }
            let (_, start, buf) = self.block.take()?;
            return self.decode_block(start, &buf);
        }
        if let Some(inv) = sync(self.window, SYNC, 64, 4) {
            // The sync as sent (its soft values are not kept), scaled like the data later.
            let head = (0..64).rev().map(|k| if SYNC >> k & 1 == 1 { 1.0 } else { -1.0 }).collect();
            self.block = Some((inv, self.syms - 64, head));
        }
        None
    }

    /// One block's symbols from its sync: decoded, corrected, and its message bytes added to the
    /// stream; returns a frame that completes.
    fn decode_block(&mut self, start: u64, sym: &[f32]) -> Option<Telemetry> {
        let scale = sym[64..].iter().map(|x| x.abs()).sum::<f32>() / (sym.len() - 64) as f32;
        if scale <= 0.0 {
            return None;
        }
        // The zero byte before the sync leaves the encoder in state 0.
        let mut v = Viterbi::starting_at(G1, G2, 0);
        for (k, p) in sym.as_chunks::<2>().0.iter().enumerate() {
            let a = if k < 32 { p[0] } else { (p[0] / scale).clamp(-1.0, 1.0) };
            let b = if k < 32 { p[1] } else { (p[1] / scale).clamp(-1.0, 1.0) };
            v.push(a, -b);
        }
        let m = v.metric();
        let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
        let mut bits = Vec::with_capacity(BLOCK_SYMS / 2);
        v.traceback(best, 0, &mut bits);
        let bytes: Vec<u8> = bits.as_chunks::<8>().0.iter().map(|c| c.iter().rev().fold(0, |a, &b| a << 1 | b)).collect();
        let mut cw = bytes.get(4..259)?.to_vec();
        if self.rs.decode(&mut cw).is_none() {
            self.stream.clear();
            return None;
        }
        if !self.last_block.is_some_and(|at| start.abs_diff(at + BLOCK_SYMS as u64) <= 16) {
            self.stream.clear();
        }
        self.last_block = Some(start);
        self.stream.extend_from_slice(&cw[..RS_K]);
        // Less than two frames' worth is ever kept, so at most one completes here.
        let found = (0..=self.stream.len().saturating_sub(FRAME_LEN)).find(|&i| frame_ok(&self.stream[i..]));
        let t = found.and_then(|i| decode(&self.stream[i..i + FRAME_LEN]));
        let keep = match found {
            Some(i) => self.stream.len() - i - FRAME_LEN,
            None => self.stream.len().min(FRAME_LEN - 1),
        };
        self.stream.drain(..self.stream.len() - keep);
        t
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    /// A data frame at `fix` (time of week from its time of day, taken as a Wednesday).
    pub fn frame(fix: &Fix, serial: u32, counter: u16) -> [u8; FRAME_LEN] {
        let mut f = [0u8; FRAME_LEN];
        f[..4].copy_from_slice(&[0x24, 0x54, 0x00, 0x00]);
        f[4..8].copy_from_slice(&serial.to_be_bytes());
        f[8..10].copy_from_slice(&counter.to_be_bytes());
        let sod = fix.time[3] * 3600 + fix.time[4] * 60 + fix.time[5];
        f[10..14].copy_from_slice(&((3 * 86_400 + sod + GPS_LEAP_S as u32) * 1000).to_be_bytes());
        f[18..22].copy_from_slice(&((fix.lat * SEMI) as i32).to_be_bytes());
        f[22..26].copy_from_slice(&((fix.lon * SEMI) as i32).to_be_bytes());
        f[26..30].copy_from_slice(&((fix.alt * 1000.0) as i32).to_be_bytes());
        for (k, v) in fix.vel.iter().enumerate() {
            f[30 + 3 * k..33 + 3 * k].copy_from_slice(&((v * 1000.0).round() as i32).to_be_bytes()[1..]);
        }
        let c = sdr_dsp::crc::crc16(&f[..CRC_POS], 0x1021, 0);
        f[CRC_POS..].copy_from_slice(&c.to_be_bytes());
        f
    }

    /// On-air symbols for a message stream: blocks of zero byte, sync, 223 message bytes and their
    /// parity, convolutionally coded with the second output inverted.
    pub fn symbols(msg: &[u8]) -> Vec<bool> {
        let rs = Rs::default();
        let mut bytes = Vec::new();
        for m in msg.chunks(RS_K) {
            let mut m = m.to_vec();
            m.resize(RS_K, 0);
            bytes.extend([0x00, 0x58, 0xF3, 0x3F, 0xB8]);
            bytes.extend(&m);
            bytes.extend(rs.encode(&m));
        }
        bytes.push(0);
        let bits: Vec<u8> = bytes.iter().flat_map(|&b| (0..8).map(move |k| b >> k & 1)).collect();
        let (mut state, mut coded) = (0u8, Vec::new());
        sdr_ch_wxsat::fec::conv_encode(&bits, &mut state, &mut coded);
        coded.iter().enumerate().map(|(i, &c)| (c ^ (i % 2) as u8) == 1).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    #[test]
    fn sync_is_the_coded_block_start() {
        let s = symbols(&[0]);
        let w = s[16..80].iter().fold(0u64, |a, &b| a << 1 | b as u64);
        assert_eq!(w, SYNC);
    }

    /// Three frames of LMS6 8097164 on the pad before launch, from xng's `tests/data/lms6_frames.txt`
    /// (MIT), from the radiosonde_auto_rx sample recording `lms6-400_96k_float.bin`.
    const REAL: [&str; 3] = [
        "24540000007B8D8C01940FEE0C74FFE1C8DF1ADD4434C8CFA99700013899FFFFBCFFFEB700002E007014291F7D1D3E2A1CEFE63A18251F7EF636FC1CF212F3151A1F812ABBC21CF60E3E0F221F86ACB9541CFB8F6E201A1F91C058F11CEBAD540A201F879824211CECF57C00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003B54400000019FDF209EA160000000000001DF9CE11F25B03B56103B55D03B55803B565000000000603E8001E000007A708",
        "24540000007B8D8C01950FEE105AFFE79E861ADD448AC8CFA9C40001363D00001800013AFFFF77007014291F7C6DF12E1CEFE62318251F7E4721371CF21402151B1F807C0E691CF610520F231F85FE96181CFB8E34201B1F91109E371CEBABEF0A201F86E88A491CECF45F00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003B54100000019FDF609EA160000000000001DF9D011F25A03B56D03B56303B55403B56B000000001B00000000DA0107E2B8",
        "24540000007B8D8C01960FEE1444FFED5AEC1ADD44D0C8CFAA0E00013AC3FFFFC9000050FFFF9D007014291F7BC197F21CEFE66E18261F7D9B00341CF2149E151C1F7FD056A91CF60F380F241F85536A461CFB8EB9201B1F9063DDAF1CEBAB3B0A201F863BEB321CECF6B500000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003B53D00000019FDF109EA180000000000001DF9CE11F25B03B55F03B55703B56D03B55D0000008AC4398606A1361607533D",
    ];

    #[test]
    fn real_frames_of_a_sonde_on_the_pad() {
        for (i, h) in REAL.iter().enumerate() {
            let f: Vec<u8> = (0..h.len()).step_by(2).map(|k| u8::from_str_radix(&h[k..k + 2], 16).unwrap()).collect();
            let t = decode(&f).unwrap();
            assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("LMS6", "8097164", 404 + i as u32));
            assert!((t.lat.unwrap() - 37.778).abs() < 0.001 && (t.lon.unwrap() + 77.6093).abs() < 0.001, "{t:?}");
            assert!(t.speed_ms.unwrap() < 2.0);
            if i == 0 {
                assert!((t.lat.unwrap() - 37.777953).abs() < 1e-6 && (t.lon.unwrap() + 77.609276).abs() < 1e-6);
                assert!((t.alt_m.unwrap() - 80.03).abs() < 0.005);
                // Time of week 267258.996 s GPS: Wednesday 02:14:00 UTC.
                assert_eq!(t.extra["time_utc"], "02:14:00");
            }
            let mut bad = f.clone();
            bad[100] ^= 1;
            assert!(decode(&bad).is_none(), "the CRC gates the frame");
        }
    }

    fn fix(sec: u32) -> Fix {
        Fix { lat: 50.5, lon: -0.95, alt: 18_802.28, vel: [45.339, 0.0, -0.1], time: [0, 0, 0, 11, 30, sec], sats: 0 }
    }

    /// Three frames, a second apart, in the message stream as the sonde sends them (223 bytes of
    /// each 257 a second).
    fn stream() -> Vec<u8> {
        let mut msg = vec![0x30; 100];
        for k in 0..3 {
            msg.extend(frame(&fix(40 + k), 0x7A9A4A, 7260 + k as u16));
            msg.extend([0x30; 34]);
        }
        msg
    }

    #[test]
    fn coded_blocks_decode_to_the_frames_through_symbol_errors() {
        let mut d = Lms6::new(BAUD);
        let mut got = Vec::new();
        for inv in [false, true] {
            for (i, &b) in [vec![false; 300], symbols(&stream())].concat().iter().enumerate() {
                // A symbol error every 700 symbols.
                let s = if b ^ inv ^ (i % 700 == 699) { 1.0 } else { -1.0 };
                got.extend(d.push(s));
            }
        }
        assert_eq!(got.len(), 6, "{got:?}");
        let t = &got[1];
        assert_eq!((t.serial.as_str(), t.frame), ("8034890", 7261));
        assert!((t.lat.unwrap() - 50.5).abs() < 1e-6 && (t.lon.unwrap() + 0.95).abs() < 1e-6 && (t.alt_m.unwrap() - 18_802.28).abs() < 0.005);
        assert!((t.speed_ms.unwrap() - 45.339).abs() < 1e-3 && (t.climb_ms.unwrap() + 0.1).abs() < 1e-3);
        assert_eq!(t.extra["time_utc"], "11:30:41");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let freq = crate::synth::gfsk_freq_at(&symbols(&stream()), BAUD, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 900.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "LMS6"), "no other type: {got:?}");
        assert_eq!(got.iter().map(|t| t.frame).collect::<Vec<_>>(), [7260, 7261, 7262], "{got:?}");
    }
}
