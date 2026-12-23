//! Outer and inner channel coding of EN 300 744 §4.3.1–4.3.3: energy dispersal, Reed-Solomon
//! RS(204,188), the Forney byte interleaver, and the K = 7 convolutional code with puncturing,
//! decoded by a soft-decision Viterbi.

use crate::ofdm::CodeRate;
use std::collections::VecDeque;

pub const TS: usize = 188;
pub const RS_N: usize = 204;

/// The PRBS 1 + X^14 + X^15 (energy dispersal; also the DVB-T2 P1 scrambler with another seed).
/// `seed` is the register as written in the standards, stage 1 first.
pub struct Prbs15(u16);

impl Prbs15 {
    pub fn new(seed: &str) -> Self {
        Self(seed.bytes().enumerate().map(|(i, c)| ((c == b'1') as u16) << i).sum())
    }
    pub fn bit(&mut self) -> u8 {
        let b = ((self.0 >> 13) ^ (self.0 >> 14)) & 1;
        self.0 = ((self.0 << 1) | b) & 0x7FFF;
        b as u8
    }
    pub fn byte(&mut self) -> u8 {
        (0..8).fold(0, |a, _| a << 1 | self.bit())
    }
}

const DISPERSAL_SEED: &str = "100101010000000";

/// Energy dispersal over groups of 8 packets (§4.3.1): the first sync byte is inverted and the
/// PRBS restarts after it; the other sync bytes pass unchanged while the PRBS runs on.
/// Scrambling and descrambling are the same operation; `packet` is 188 bytes.
#[derive(Default)]
pub struct Dispersal {
    prbs: Option<Prbs15>,
    n: usize,
}

impl Dispersal {
    /// Transmit side: packet `i` of the stream (its sync byte is set here).
    pub fn scramble(&mut self, p: &mut [u8]) {
        let first = self.n.is_multiple_of(8);
        self.n += 1;
        p[0] = if first { 0xB8 } else { 0x47 };
        self.apply(p, first);
    }

    /// Receive side: restarts on an inverted sync byte; `false` until the first one is seen.
    pub fn descramble(&mut self, p: &mut [u8]) -> bool {
        let first = p[0] == 0xB8;
        if !first && self.prbs.is_none() {
            return false;
        }
        self.apply(p, first);
        p[0] = 0x47;
        true
    }

    fn apply(&mut self, p: &mut [u8], first: bool) {
        if first {
            self.prbs = Some(Prbs15::new(DISPERSAL_SEED));
        }
        let prbs = self.prbs.as_mut().expect("started");
        if !first {
            prbs.byte();
        }
        p[1..].iter_mut().for_each(|b| *b ^= prbs.byte());
    }
}

// ---------- RS(204,188) ----------

/// 188 bytes → 204 (the shortened code: the 51 leading zero bytes change nothing).
pub fn rs_encode(msg: &[u8]) -> [u8; RS_N] {
    let mut out = [0u8; RS_N];
    out[..TS].copy_from_slice(&msg[..TS]);
    out[TS..].copy_from_slice(&sdr_dsp::rs::rs_parity(&msg[..TS], RS_N - TS));
    out
}

/// Corrects up to 8 byte errors in place; the number corrected, or `None` if uncorrectable.
pub fn rs_decode(cw: &mut [u8]) -> Option<usize> {
    sdr_dsp::rs::rs_decode(cw, RS_N - TS)
}

/// Forney convolutional byte interleaver, I = 12 branches of 17-byte cells. Branch j delays by
/// j (interleaver) or 11 − j (deinterleaver) cells; sync bytes go through branch 0.
pub struct Forney {
    fifos: Vec<VecDeque<u8>>,
    j: usize,
}

impl Forney {
    pub fn new(deinterleave: bool) -> Self {
        let fifos = (0..12).map(|j| VecDeque::from(vec![0u8; 17 * if deinterleave { 11 - j } else { j }])).collect();
        Self { fifos, j: 0 }
    }
    /// Restart at branch 0 (on a sync byte).
    pub fn reset_branch(&mut self) {
        self.j = 0;
    }
    pub fn push(&mut self, b: u8) -> u8 {
        let f = &mut self.fifos[self.j];
        self.j = (self.j + 1) % 12;
        f.push_back(b);
        f.pop_front().expect("non-empty")
    }
}

/// Viterbi output → TS packets (DVB-T and DVB-S share it): byte sync on the (inverted) sync
/// bytes every 204, the outer de-interleaver, RS(204,188) and energy-dispersal removal. Decided
/// bits go into `bits`; `push` takes whole bytes from it.
pub struct Outer {
    pub bits: Vec<u8>,
    /// Bytes since the sync position, once synchronised.
    sync: Option<usize>,
    misses: usize,
    deint: Forney,
    pkt: Vec<u8>,
    /// Packets out of the de-interleaver since sync (the first 11 are its start-up fill).
    since_sync: usize,
    disp: Dispersal,
    pub packets: u64,
    /// Packets RS could not correct.
    pub errors: u64,
    /// Bytes RS corrected.
    pub corrected: u64,
    pub locked: bool,
}

impl Default for Outer {
    fn default() -> Self {
        Self {
            bits: Vec::new(),
            sync: None,
            misses: 0,
            deint: Forney::new(true),
            pkt: Vec::with_capacity(RS_N),
            since_sync: 0,
            disp: Dispersal::default(),
            packets: 0,
            errors: 0,
            corrected: 0,
            locked: false,
        }
    }
}

impl Outer {
    /// Calls `out` with each TS packet and whether RS could correct it.
    pub fn push(&mut self, out: &mut dyn FnMut(&[u8; TS], bool)) {
        let byte_at = |bits: &[u8], i: usize| bits[i..i + 8].iter().fold(0u8, |a, &b| a << 1 | b);
        let is_sync = |b: u8| b == 0x47 || b == 0xB8;
        if self.sync.is_none() {
            let need = 8 * RS_N * 9;
            if self.bits.len() < need {
                return;
            }
            'search: for off in 0..8 {
                for b0 in 0..RS_N {
                    let hits = (0..8).filter(|i| is_sync(byte_at(&self.bits, off + 8 * (b0 + RS_N * i)))).count();
                    if hits >= 7 {
                        self.bits.drain(..off + 8 * b0);
                        self.sync = Some(0);
                        self.deint = Forney::new(true);
                        (self.since_sync, self.misses) = (0, 0);
                        self.pkt.clear();
                        break 'search;
                    }
                }
            }
            if self.sync.is_none() {
                self.bits.drain(..self.bits.len() - 8 * RS_N);
                return;
            }
        }
        let mut i = 0;
        while i + 8 <= self.bits.len() {
            let b = byte_at(&self.bits, i);
            i += 8;
            let n = self.sync.as_mut().expect("synced");
            if (*n).is_multiple_of(RS_N) {
                self.deint.reset_branch();
                if is_sync(b) {
                    self.misses = 0;
                } else {
                    self.misses += 1;
                }
            }
            *n += 1;
            self.pkt.push(self.deint.push(b));
            if self.pkt.len() == RS_N {
                self.packet(out);
            }
        }
        self.bits.drain(..i);
        if self.misses > 8 {
            self.sync = None;
            self.locked = false;
        }
    }

    fn packet(&mut self, out: &mut dyn FnMut(&[u8; TS], bool)) {
        let mut cw = std::mem::take(&mut self.pkt);
        self.since_sync += 1;
        if self.since_sync <= 11 {
            return;
        }
        let fixed = rs_decode(&mut cw);
        let mut p = [0u8; TS];
        p.copy_from_slice(&cw[..TS]);
        if !self.disp.descramble(&mut p) {
            return;
        }
        self.packets += 1;
        match fixed {
            Some(n) => {
                self.corrected += n as u64;
                self.locked = true;
            }
            None => {
                self.errors += 1;
                p[1] |= 0x80;
            }
        }
        out(&p, fixed.is_some());
    }
}

// ---------- Convolutional code ----------

const G1: u8 = 0o171;
const G2: u8 = 0o133;

/// (X, Y) for the 7-bit register `input << 6 | previous 6 inputs`.
fn outputs(reg: u8) -> (u8, u8) {
    ((reg & G1).count_ones() as u8 & 1, (reg & G2).count_ones() as u8 & 1)
}

/// Mother encoder plus puncturing; the pattern restarts with `restart()` (at each OFDM symbol).
pub struct ConvEncoder {
    state: u8,
    rate: CodeRate,
    phase: usize,
}

impl ConvEncoder {
    pub fn new(rate: CodeRate) -> Self {
        Self { state: 0, rate, phase: 0 }
    }
    pub fn push(&mut self, bit: u8, out: &mut Vec<u8>) {
        let reg = bit << 6 | self.state;
        self.state = reg >> 1;
        let (x, y) = outputs(reg);
        let pat = self.rate.pattern();
        let (kx, ky) = pat[self.phase];
        self.phase = (self.phase + 1) % pat.len();
        if kx {
            out.push(x);
        }
        if ky {
            out.push(y);
        }
    }
}

/// Soft Viterbi decoder for the punctured code, streaming: decided bits come out with a delay of
/// up to `TRACEBACK + CHUNK` input pairs.
// shortcut: scalar add-compare-select on one thread, about real time for 64-QAM 2/3 on a fast core; vectorise the 64 states or split the stream if a slower machine drops packets.
pub struct Viterbi {
    rate: CodeRate,
    phase: usize,
    trellis: sdr_dsp::viterbi::Trellis,
    /// The X soft value while waiting for its Y.
    pending: Option<f32>,
}

const TRACEBACK: usize = 192;
const CHUNK: usize = 256;

impl Viterbi {
    pub fn new(rate: CodeRate) -> Self {
        // Code word bit 0 is X (G1), bit 1 is Y (G2).
        let trellis = sdr_dsp::viterbi::Trellis::new(7, |s, x| {
            let (a, b) = outputs((x << 6 | s) as u8);
            a | b << 1
        });
        Self { rate, phase: 0, trellis, pending: None }
    }

    /// Restart the puncturing pattern (start of an OFDM symbol); path metrics are kept.
    pub fn restart(&mut self) {
        self.phase = 0;
        self.pending = None;
    }

    /// Soft bits in transmission order (positive = 0); decided bits are appended to `out`.
    pub fn push(&mut self, soft: &[f32], out: &mut Vec<u8>) {
        for &v in soft {
            let pat = self.rate.pattern();
            let (kx, ky) = pat[self.phase];
            let (sx, sy) = match (kx, ky, self.pending) {
                (true, true, None) => {
                    self.pending = Some(v);
                    continue;
                }
                (true, true, Some(x)) => (x, v),
                (true, false, _) => (v, 0.0),
                (false, true, _) => (0.0, v),
                (false, false, _) => unreachable!("every period position keeps a bit"),
            };
            self.pending = None;
            self.phase = (self.phase + 1) % pat.len();
            self.trellis.step(&[sx + sy, -sx + sy, sx - sy, -sx - sy]);
            if self.trellis.pending() >= TRACEBACK + CHUNK {
                // The oldest CHUNK decided bits, traced back from the best state.
                let best = self.trellis.best();
                self.trellis.traceback(best, TRACEBACK, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispersal_prbs_and_round_trip() {
        let mut p = Prbs15::new(DISPERSAL_SEED);
        assert_eq!([p.byte(), p.byte()], [0x03, 0xF6]);
        let pkts: Vec<Vec<u8>> = (0..20u8).map(|i| (0..188).map(|j| i.wrapping_mul(7) ^ j as u8).collect()).collect();
        let (mut tx, mut rx) = (Dispersal::default(), Dispersal::default());
        for (i, orig) in pkts.iter().enumerate() {
            let mut p = orig.clone();
            tx.scramble(&mut p);
            assert_eq!(p[0], if i % 8 == 0 { 0xB8 } else { 0x47 });
            assert!(rx.descramble(&mut p));
            assert_eq!(&p[1..], &orig[1..]);
        }
    }

    #[test]
    fn reed_solomon_corrects_eight() {
        let msg: Vec<u8> = (0..188).map(|i| (i * 37 + 11) as u8).collect();
        let cw = rs_encode(&msg);
        let mut r = cw;
        assert_eq!(rs_decode(&mut r), Some(0));
        for (k, pos) in [0usize, 17, 50, 99, 150, 187, 190, 203].iter().enumerate() {
            r[*pos] ^= (k as u8 + 1) * 29;
        }
        assert_eq!(rs_decode(&mut r), Some(8));
        assert_eq!(r, cw);
        for pos in [1, 3, 5, 7, 9, 11, 13, 15, 17] {
            r[pos] ^= 0x5A;
        }
        assert!(rs_decode(&mut r).is_none() || r != cw);
    }

    #[test]
    fn forney_pair_delays_every_byte_equally() {
        let (mut i, mut d) = (Forney::new(false), Forney::new(true));
        let data: Vec<u8> = (0..5000).map(|x| (x * 13 % 251) as u8).collect();
        let out: Vec<u8> = data.iter().map(|&b| d.push(i.push(b))).collect();
        assert_eq!(&out[2244..], &data[..5000 - 2244]);
    }

    #[test]
    fn viterbi_decodes_every_rate_through_noise() {
        for rate in [CodeRate::R12, CodeRate::R23, CodeRate::R34, CodeRate::R56, CodeRate::R78] {
            let mut seed = 0x1234_5678u32;
            let mut rnd = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed
            };
            let bits: Vec<u8> = (0..20_000).map(|_| (rnd() & 1) as u8).collect();
            let mut enc = ConvEncoder::new(rate);
            let mut coded = Vec::new();
            bits.iter().for_each(|&b| enc.push(b, &mut coded));
            // A few strong errors.
            let soft: Vec<f32> = coded.iter().enumerate().map(|(i, &c)| if i % 97 == 5 { 0.4 * (2.0 * c as f32 - 1.0) } else { 1.0 - 2.0 * c as f32 }).collect();
            let mut v = Viterbi::new(rate);
            let mut out = Vec::new();
            v.push(&soft, &mut out);
            assert!(out.len() >= 19_000);
            assert_eq!(&out[..], &bits[..out.len()], "{rate:?}");
        }
    }
}
