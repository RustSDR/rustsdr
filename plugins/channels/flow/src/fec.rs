//! Bit and FEC blocks: access-code correlator, descrambler, differential decoding, pack/unpack,
//! Viterbi, Reed-Solomon and the CRC check. The codes are the shared ones in `sdr-dsp`.

use crate::blocks::Block;
use crate::{BlockSpec, Buf, Tag};
use num_complex::Complex32;
use sdr_dsp::crc::{crc16, crc16_lsb, crc32, crc32_lsb};
use sdr_dsp::rs::rs_decode;
use sdr_dsp::viterbi::Viterbi;
use sdr_plugin_api::ChannelOutput;
use std::collections::VecDeque;

/// Viterbi survivor depth before bits are released (more than 5 constraint lengths).
const TRACEBACK: usize = 96;

pub fn make(spec: &BlockSpec, rate: f64) -> Result<(Box<dyn Block>, f64), String> {
    let n = |k: &str| spec.num(k);
    let lsb = spec.choice("order") == 1;
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "access_code" => {
            let code = parse_code(&spec.text("code")).ok_or_else(|| format!("{}: the code is hex (0x1ACFFC1D) or bits (0110…), at most 64 bits", spec.id))?;
            let len = (n("length") as usize).clamp(1, 65_536) * 8;
            (Box::new(AccessCode { code, errors: n("errors") as usize, len, reg: VecDeque::new(), frame: None, sync: None }), rate)
        }
        "descrambler" => (Box::new(Descrambler { mask: n("mask") as u64, reg: 0 }), rate),
        "diff_decode" => (Box::new(DiffDecode(0)), rate),
        "pack" => (Box::new(Pack { len: (n("length") as usize).clamp(1, 65_536) * 8, lsb, bits: Vec::new() }), rate),
        "unpack" => (Box::new(Unpack(lsb)), rate),
        "viterbi" => (Box::new(ViterbiBlock { v: Viterbi::new(n("g1") as u8, n("g2") as u8), half: None }), rate / 2.0),
        "reed_solomon" => (Box::new(ReedSolomon((n("parity") as usize).clamp(2, 64))), rate),
        "crc" => (Box::new(Crc(spec.choice("type"))), rate),
        _ => return crate::digital::make(spec, rate),
    };
    Ok(b)
}

/// "0x…" or anything not all 0 and 1 is hex, else bits; one bit per byte, at most 64.
fn parse_code(s: &str) -> Option<Vec<u8>> {
    let s: String = s.chars().filter(|c| !c.is_whitespace() && *c != '_').collect();
    let bits: Vec<u8> = match s.strip_prefix("0x").or(s.strip_prefix("0X")) {
        None if s.chars().all(|c| c == '0' || c == '1') => s.bytes().map(|c| c - b'0').collect(),
        hex => hex.unwrap_or(&s).chars().map(|c| c.to_digit(16)).collect::<Option<Vec<u32>>>()?.into_iter().flat_map(|d| (0..4).rev().map(move |i| (d >> i & 1) as u8)).collect(),
    };
    (!bits.is_empty() && bits.len() <= 64).then_some(bits)
}

/// Bits (one per byte) to bytes, MSB or LSB first; a short tail is padded with zeros.
pub(crate) fn pack(bits: &[u8], lsb: bool) -> Vec<u8> {
    bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | (b & 1) << if lsb { i } else { 7 - i })).collect()
}

/// Looks for `code` in the last bits; on a match with at most `errors` wrong, collects `len` bits.
/// Its second output passes the bits on with a "sync" tag after each match.
struct AccessCode {
    code: Vec<u8>,
    errors: usize,
    len: usize,
    reg: VecDeque<u8>,
    frame: Option<Vec<u8>>,
    /// A match on the last bit of a run: tagged on the next run's first bit.
    sync: Option<Tag>,
}
impl Block for AccessCode {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let bits = &ins[0].b;
        outs[1].b.extend_from_slice(bits);
        if !bits.is_empty() {
            outs[1].tags.extend(self.sync.take());
        }
        for (i, &b) in bits.iter().enumerate() {
            if let Some(f) = &mut self.frame {
                f.push(b & 1);
                if f.len() == self.len {
                    outs[0].p.push(pack(f, false));
                    self.frame = None;
                    self.reg.clear();
                }
                continue;
            }
            self.reg.push_back(b & 1);
            if self.reg.len() > self.code.len() {
                self.reg.pop_front();
            }
            let wrong = self.reg.iter().zip(&self.code).filter(|(a, b)| a != b).count();
            if self.reg.len() == self.code.len() && wrong <= self.errors {
                self.frame = Some(Vec::with_capacity(self.len));
                let tag = Tag::new(i + 1, "sync", wrong.into());
                if i + 1 < bits.len() {
                    outs[1].tags.push(tag);
                } else {
                    self.sync = Some(Tag { at: 0, ..tag });
                }
            }
        }
    }
}

/// Multiplicative (self-synchronising) descrambler: out = in xor the earlier inputs `k` bits back
/// for each bit `k` set in `mask`. `reg` holds the input `k` bits back in bit `k`.
struct Descrambler {
    mask: u64,
    reg: u64,
}
impl Block for Descrambler {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &b in &ins[0].b {
            let x = (b & 1) as u64;
            outs[0].b.push((x ^ ((self.reg & self.mask).count_ones() & 1) as u64) as u8);
            self.reg = (self.reg << 1) | x << 1;
        }
    }
}

struct DiffDecode(u8);
impl Block for DiffDecode {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &b in &ins[0].b {
            outs[0].b.push((b ^ self.0) & 1);
            self.0 = b & 1;
        }
    }
}

struct Pack {
    len: usize,
    lsb: bool,
    bits: Vec<u8>,
}
impl Block for Pack {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.bits.extend_from_slice(&ins[0].b);
        let whole = self.bits.len() / self.len * self.len;
        outs[0].p.extend(self.bits[..whole].chunks_exact(self.len).map(|f| pack(f, self.lsb)));
        self.bits.drain(..whole);
    }
}

struct Unpack(bool);
impl Block for Unpack {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let lsb = self.0;
        outs[0].b.extend(ins[0].p.iter().flatten().flat_map(|&b| (0..8).map(move |i| b >> if lsb { i } else { 7 - i } & 1)));
    }
}

/// Soft bits in pairs; bits come out `TRACEBACK` steps late.
struct ViterbiBlock {
    v: Viterbi,
    half: Option<f32>,
}
impl Block for ViterbiBlock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].r {
            match self.half.take() {
                Some(a) => self.v.push(a, s),
                None => self.half = Some(s),
            }
        }
        if self.v.pending() > TRACEBACK {
            let m = self.v.metric();
            let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
            self.v.traceback(best, TRACEBACK, &mut outs[0].b);
        }
    }
}

/// Parity bytes per codeword.
struct ReedSolomon(usize);
impl Block for ReedSolomon {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for f in ins[0].p.iter().filter(|f| f.len() > self.0 && f.len() <= 255) {
            let mut cw = f.clone();
            if rs_decode(&mut cw, self.0).is_some() {
                cw.truncate(cw.len() - self.0);
                outs[0].p.push(cw);
            }
        }
    }
}

/// Index into the CRC choices: X.25 (as HDLC sends it, low byte first), CCITT-FALSE and XMODEM
/// (high byte first), CRC-32 (zip, Ethernet; low byte first) and CRC-32/MPEG-2 (high byte first).
struct Crc(usize);
impl Crc {
    /// The CRC of `d` as the bytes that follow it.
    fn of(&self, d: &[u8]) -> Vec<u8> {
        match self.0 {
            0 => (!crc16_lsb(d, 0x8408, 0xFFFF)).to_le_bytes().to_vec(),
            1 => crc16(d, 0x1021, 0xFFFF).to_be_bytes().to_vec(),
            2 => crc16(d, 0x1021, 0).to_be_bytes().to_vec(),
            3 => (!crc32_lsb(d, 0xEDB8_8320, !0)).to_le_bytes().to_vec(),
            _ => crc32(d, 0x04C1_1DB7, !0).to_be_bytes().to_vec(),
        }
    }
}
impl Block for Crc {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let k = if self.0 < 3 { 2 } else { 4 };
        for f in ins[0].p.iter().filter(|f| f.len() > k) {
            let (d, c) = f.split_at(f.len() - k);
            if self.of(d) == c {
                outs[0].p.push(d.to_vec());
            }
        }
    }
}
