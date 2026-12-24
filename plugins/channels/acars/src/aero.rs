//! Inmarsat Classic Aero P-channel (ground to aircraft, 1545–1547 MHz) at 600 and 1200 bit/s,
//! and T-channel bursts (aircraft to ground, read on the C-band feeder downlink). The carrier is
//! MSK-like (each bit turns the phase a quarter turn up or down), so a frequency discriminator
//! and a bit clock read it. Frames: 32-bit unique word, 16-bit header, 1152 coded
//! bits in blocks of 64 interleaver rows → K=7 rate-1/2 Viterbi (continuous across frames) →
//! descrambler → six 12-octet signal units (SUs) with a CRC-16 each. A user data SU (0x71) and
//! its subsequent SUs (0xC0–0xFF) are joined into one octet string; ACARS travels in those.
//! A T burst has no frame header: after its unique word come a 5-column interleaver block and
//! then 3-column blocks, decoding (code and scrambler started afresh) to a 6-octet header (AES
//! address, GES, CRC) and the same 12-octet SUs. A lock that may be a burst is tried as one
//! once its first block is in; the header CRC decides.
//!
//! Ported from JAERO `JAERO/aerol.cpp` and `JAERO/aerol.h` (MIT, © Jonathan Olds): frame sizes,
//! unique word, interleaver row permutation, code polynomials, scrambler seed, SU CRC and the
//! SU/SSU reassembly, and the burst layout from `RTChannelDeleaveFECScram`. The demodulator is
//! our own.
//!
//! Receive-only. The C-channel (voice), the R-channel access bursts and the 10500 bit/s carriers
//! are not decoded.

use num_complex::Complex32;
use sdr_dsp::packet::{ZeroCrossingClock, crc16_x25};
use sdr_dsp::viterbi::Viterbi;
use sdr_dsp::{Decimator, Fir};
use std::f32::consts::FRAC_PI_2;

pub const UW: u32 = 0xE15A_E893;
const HEADER: usize = 16;
const CODED: usize = 1152;
const FRAME: usize = HEADER + CODED + 32;
const INFO: usize = CODED / 2;
const ROWS: usize = 64;
const G1: u8 = 0x6D;
const G2: u8 = 0x4F;
pub const SU: usize = 12;
const PER_FRAME: usize = INFO / 8 / SU;
/// Viterbi decisions held back until the next frame has been pushed.
const HOLD: usize = 48;
/// Partly joined user data messages kept at once.
const PENDING: usize = 16;
/// T burst: the first interleaver block (5 columns), each further block (3 columns), the
/// longest burst (95 columns, as JAERO reads) and the header octets.
const T_FIRST: usize = 5 * ROWS;
const T_NEXT: usize = 3 * ROWS;
const T_MAX: usize = 95 * ROWS;
const T_HEAD: usize = 6;

/// Interleaver columns: 6 at 600 bit/s, 9 at 1200 bit/s.
fn cols(bit_rate: f64) -> usize {
    if bit_rate < 900.0 { 6 } else { 9 }
}

/// Where coded bit `k` of a block sits in the received block (rows permuted by 27 mod 64,
/// written row by row, read column by column).
fn leave(k: usize, cols: usize) -> usize {
    (k % ROWS) * 27 % ROWS * cols + k / ROWS
}

/// The scrambler bits (15-bit register, restarted every frame and every burst).
fn scrambler() -> impl Iterator<Item = u8> {
    let mut s: [u8; 15] = [1, 1, 0, 1, 0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1];
    std::iter::repeat_with(move || {
        let v = s[0] ^ s[14];
        s.rotate_right(1);
        s[0] = v;
        v
    })
}

/// An SU's CRC: X.25 over its first 10 octets, sent low octet first.
pub fn su_crc(su: &mut [u8; SU]) {
    let c = crc16_x25(&su[..10]).to_le_bytes();
    su[10..].copy_from_slice(&c);
}

/// An SU or burst header whose last two octets are the CRC of the rest.
fn crc_ok(x: &[u8]) -> bool {
    let n = x.len() - 2;
    crc16_x25(&x[..n]) == u16::from_le_bytes([x[n], x[n + 1]])
}

/// One joined user data message: the aircraft (AES) address, the ground station and the octets.
#[derive(Clone, Debug, PartialEq)]
pub struct UserData {
    pub aes: u32,
    pub ges: u8,
    pub data: Vec<u8>,
}

struct Pending {
    aes: u32,
    ges: u8,
    /// Queue and reference numbers (one octet), SSUs still to come, octets in the last one.
    qr: u8,
    seq: u8,
    last: usize,
    data: Vec<u8>,
}

/// Joins an initial user data SU and its subsequent SUs, which count `seq` down to 0.
#[derive(Default)]
struct Joiner(Vec<Pending>);

impl Joiner {
    fn su(&mut self, su: &[u8], out: &mut Vec<UserData>) {
        match su[0] {
            0x71 => {
                let p = Pending { aes: u32::from_be_bytes([0, su[1], su[2], su[3]]), ges: su[4], qr: su[5], seq: su[6] & 0x3F, last: (su[7] >> 4) as usize, data: su[8..10].to_vec() };
                if p.last > 8 || p.seq == 0 {
                    return;
                }
                self.0.retain(|q| (q.aes, q.ges, q.qr) != (p.aes, p.ges, p.qr));
                self.0.push(p);
                if self.0.len() > PENDING {
                    self.0.remove(0);
                }
            }
            b if b & 0xC0 == 0xC0 => {
                let seq = b & 0x3F;
                let Some(i) = self.0.iter().rposition(|p| p.qr == su[1] && p.seq == seq + 1) else { return };
                let p = &mut self.0[i];
                p.seq = seq;
                if seq > 0 {
                    p.data.extend_from_slice(&su[2..10]);
                    return;
                }
                let p = self.0.remove(i);
                let mut data = p.data;
                data.extend_from_slice(&su[2..2 + p.last]);
                out.push(UserData { aes: p.aes, ges: p.ges, data });
            }
            _ => {}
        }
    }
}

/// Discriminator and bit clock: one soft bit per bit (positive = phase went up = 1).
struct Demod {
    dec: Decimator,
    fir: Fir,
    buf: Vec<Complex32>,
    prev: Complex32,
    /// Phase steps over the last bit (boxcar), its running sum and the slow mean (carrier offset).
    win: Vec<f32>,
    at: usize,
    sum: f64,
    dc: f32,
    dc_k: f32,
    y: Vec<f32>,
    clock: ZeroCrossingClock,
}

impl Demod {
    fn new(rate: f64, bit_rate: f64) -> Self {
        let factor = (rate / (8.0 * bit_rate)).floor().max(1.0) as usize;
        let work = rate / factor as f64;
        let sps = work / bit_rate;
        Self {
            dec: Decimator::new(factor),
            // Wide enough for the MSK main lobe plus a few hundred hertz of tuning error.
            fir: Fir::lowpass(41, (1.6 * bit_rate / work).min(0.45)),
            buf: Vec::new(),
            prev: Complex32::new(1.0, 0.0),
            win: vec![0.0; sps.round() as usize],
            at: 0,
            sum: 0.0,
            dc: 0.0,
            dc_k: (1.0 / (200.0 * sps)) as f32,
            y: Vec::new(),
            clock: ZeroCrossingClock::with_gain(work, bit_rate, 0.05),
        }
    }

    fn process(&mut self, iq: &[Complex32], soft: &mut Vec<f32>) {
        self.buf.clear();
        self.dec.process(iq, &mut self.buf);
        self.fir.process(&mut self.buf);
        self.y.clear();
        for &x in &self.buf {
            let d = (x * self.prev.conj()).arg();
            self.prev = x;
            self.sum += (d - self.win[self.at]) as f64;
            self.win[self.at] = d;
            self.at = (self.at + 1) % self.win.len();
            let s = self.sum as f32;
            self.dc += self.dc_k * (s - self.dc);
            self.y.push(s - self.dc);
        }
        let n = soft.len();
        self.clock.process(&self.y, soft);
        soft[n..].iter_mut().for_each(|s| *s /= FRAC_PI_2);
    }
}

/// P-channel and T-burst receiver: IQ in, joined user data messages out.
pub struct Receiver {
    demod: Demod,
    cols: usize,
    soft: Vec<f32>,
    /// Last 32 hard bits (search), whether the signal is upside down, and the frame being filled.
    reg: u32,
    locked: bool,
    invert: bool,
    misses: u32,
    frame: Vec<f32>,
    /// The lock is new (it may be a T burst), and the SUs read from the T burst being read.
    fresh: bool,
    burst: Option<usize>,
    vit: Viterbi,
    info: Vec<u8>,
    join: Joiner,
    /// SUs that passed their CRC (for tests and the status).
    pub good_sus: u64,
}

impl Receiver {
    pub fn new(rate: f64, bit_rate: f64) -> Self {
        Self {
            demod: Demod::new(rate, bit_rate),
            cols: cols(bit_rate),
            soft: Vec::new(),
            reg: 0,
            locked: false,
            invert: false,
            misses: 0,
            frame: Vec::with_capacity(FRAME),
            fresh: false,
            burst: None,
            vit: Viterbi::new(G1, G2),
            info: Vec::new(),
            join: Joiner::default(),
            good_sus: 0,
        }
    }

    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<UserData>) {
        self.soft.clear();
        self.demod.process(iq, &mut self.soft);
        for i in 0..self.soft.len() {
            self.bit(self.soft[i], out);
        }
    }

    fn bit(&mut self, s: f32, out: &mut Vec<UserData>) {
        if !self.locked {
            self.reg = (self.reg << 1) | (s > 0.0) as u32;
            let d = (self.reg ^ UW).count_ones();
            if d <= 2 || d >= 30 {
                (self.locked, self.invert, self.misses, self.fresh) = (true, d >= 30, 0, true);
                self.frame.clear();
                self.vit = Viterbi::new(G1, G2);
                self.info.clear();
            }
            return;
        }
        self.frame.push(if self.invert { -s } else { s });
        let len = self.frame.len();
        if (self.fresh || self.burst.is_some()) && len >= T_FIRST && (len - T_FIRST).is_multiple_of(T_NEXT) {
            self.fresh = false;
            if let Some(rest) = self.read_burst(out) {
                // What came after the burst may hold the next burst's unique word.
                let inv = self.invert;
                rest.into_iter().for_each(|s| self.bit(if inv { -s } else { s }, out));
                return;
            }
        }
        if self.burst.is_some() || !self.locked {
            return;
        }
        // Each interleaver block goes to the Viterbi as soon as it is in, so a frame's last SUs
        // come out with the next frame's first block, not a whole frame later.
        let n = self.cols * ROWS;
        if len > HEADER && len <= HEADER + CODED && (len - HEADER).is_multiple_of(n) {
            let blk = std::mem::take(&mut self.frame);
            self.decode(&blk[len - n..], out);
            self.frame = blk;
        }
        if len < FRAME {
            return;
        }
        let frame = std::mem::take(&mut self.frame);
        let uw = frame[HEADER + CODED..].iter().fold(0u32, |a, &b| (a << 1) | (b > 0.0) as u32);
        // The next unique word is where it should be, or the frame clock has slipped.
        self.misses = if (uw ^ UW).count_ones() <= 8 { 0 } else { self.misses + 1 };
        if self.misses >= 2 {
            self.locked = false;
        }
        self.frame = frame;
        self.frame.clear();
    }

    /// Decodes the burst so far afresh (bursts are short) and passes on the SUs not yet read. Not
    /// a burst if the header fails its CRC; the burst ends at an SU that fails its CRC once a
    /// block after it is in, or at the longest burst. At the end, returns the bits after it.
    fn read_burst(&mut self, out: &mut Vec<UserData>) -> Option<Vec<f32>> {
        let mut vit = Viterbi::new(G1, G2);
        let mut at = 0;
        for cols in std::iter::once(5).chain(std::iter::repeat(3)) {
            let Some(blk) = self.frame.get(at..at + cols * ROWS) else { break };
            for k in (0..blk.len()).step_by(2) {
                vit.push(blk[leave(k, cols)], blk[leave(k + 1, cols)]);
            }
            at += blk.len();
        }
        let m = vit.metric();
        let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
        let mut bits = Vec::new();
        vit.traceback(best, 0, &mut bits);
        let mut b = vec![0u8; bits.len() / 8];
        for (i, (x, s)) in bits.iter().zip(scrambler()).enumerate() {
            b[i / 8] |= (x ^ s) << (i % 8);
        }
        let mut read = self.burst.or(crc_ok(&b[..T_HEAD]).then_some(0))?;
        let mut end = self.frame.len() >= T_MAX;
        while let Some(su) = b.get(T_HEAD + SU * read..T_HEAD + SU * (read + 1)) {
            if !crc_ok(su) {
                end |= b.len() >= T_HEAD + SU * (read + 2);
                break;
            }
            self.good_sus += 1;
            self.join.su(su, out);
            read += 1;
        }
        self.burst = Some(read);
        if !end {
            return None;
        }
        (self.burst, self.locked) = (None, false);
        Some(self.frame.split_off(T_FIRST + read.saturating_sub(1) * T_NEXT))
    }

    fn decode(&mut self, blk: &[f32], out: &mut Vec<UserData>) {
        for k in (0..blk.len()).step_by(2) {
            self.vit.push(blk[leave(k, self.cols)], blk[leave(k + 1, self.cols)]);
        }
        let m = self.vit.metric();
        let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
        self.vit.traceback(best, HOLD, &mut self.info);
        while self.info.len() >= INFO {
            let mut bytes = [0u8; INFO / 8];
            for (i, (b, s)) in self.info.drain(..INFO).zip(scrambler()).enumerate() {
                bytes[i / 8] |= (b ^ s) << (i % 8);
            }
            for su in bytes.chunks(SU).filter(|su| crc_ok(su)) {
                self.good_sus += 1;
                self.join.su(su, out);
            }
        }
    }
}

/// Test signals: the SUs of one user data message and a P-channel carrying SUs.
pub mod synth {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, TAU};

    /// An initial user data SU and its subsequent SUs for `data` (at least 3 octets).
    pub fn user_data_sus(aes: u32, ges: u8, qr: u8, data: &[u8]) -> Vec<[u8; SU]> {
        let rest = &data[2..];
        let n = rest.len().div_ceil(8);
        let a = aes.to_be_bytes();
        let mut first = [0x71, a[1], a[2], a[3], ges, qr, n as u8, ((rest.len() - 8 * (n - 1)) as u8) << 4, data[0], data[1], 0, 0];
        su_crc(&mut first);
        let mut sus = vec![first];
        for (i, c) in rest.chunks(8).enumerate() {
            let mut su = [0u8; SU];
            su[0] = 0xC0 | (n - 1 - i) as u8;
            su[1] = qr;
            su[2..2 + c.len()].copy_from_slice(c);
            su_crc(&mut su);
            sus.push(su);
        }
        sus
    }

    /// The P-channel bits: two fill frames, `sus` (padded with fill-in SUs) and two more fill
    /// frames, each frame with its unique word in front and one unique word at the end.
    pub fn bits(sus: &[[u8; SU]], bit_rate: f64) -> Vec<bool> {
        let mut fill = [0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        su_crc(&mut fill);
        let mut all = vec![fill; 2 * PER_FRAME];
        all.extend_from_slice(sus);
        all.extend(std::iter::repeat_n(fill, 2 * PER_FRAME + (PER_FRAME - sus.len() % PER_FRAME) % PER_FRAME));
        let (cols, mut state) = (cols(bit_rate), 0u8);
        let mut out = Vec::new();
        uw(&mut out);
        for f in all.chunks(PER_FRAME) {
            let coded = encode(&f.concat(), &mut state);
            out.extend((0..HEADER).map(|i| 0x1000u16 >> (15 - i) & 1 == 1));
            for blk in coded.chunks(cols * ROWS) {
                out.extend(interleave(blk, cols));
            }
            uw(&mut out);
        }
        out
    }

    /// A T burst: alternating bits, the unique word, then the header for `aes` and `ges`, `sus`
    /// and two flush octets, coded and interleaved, then a few more alternating bits.
    pub fn burst_bits(aes: u32, ges: u8, sus: &[[u8; SU]]) -> Vec<bool> {
        let a = aes.to_be_bytes();
        let mut info = vec![a[1], a[2], a[3], ges];
        info.extend(crc16_x25(&info).to_le_bytes());
        info.extend(sus.concat());
        info.extend([0, 0]);
        let coded = encode(&info, &mut 0);
        let mut out: Vec<bool> = (0..64).map(|i| i % 2 == 0).collect();
        uw(&mut out);
        out.extend(interleave(&coded[..T_FIRST], 5));
        for blk in coded[T_FIRST..].chunks(T_NEXT) {
            out.extend(interleave(blk, 3));
        }
        out.extend((0..32).map(|i| i % 2 == 0));
        out
    }

    fn uw(out: &mut Vec<bool>) {
        out.extend((0..32).rev().map(|i| UW >> i & 1 == 1));
    }

    /// Scrambles `bytes` (the scrambler from its start) and codes them from encoder `state`.
    fn encode(bytes: &[u8], state: &mut u8) -> Vec<bool> {
        let mut coded = Vec::with_capacity(16 * bytes.len());
        for (i, s) in scrambler().take(8 * bytes.len()).enumerate() {
            let sr = ((*state << 1) | ((bytes[i / 8] >> (i % 8)) & 1 ^ s)) & 0x7F;
            coded.extend([(sr & G1).count_ones() & 1 == 1, (sr & G2).count_ones() & 1 == 1]);
            *state = sr & 0x3F;
        }
        coded
    }

    fn interleave(blk: &[bool], cols: usize) -> Vec<bool> {
        let mut tx = vec![false; blk.len()];
        for (k, &b) in blk.iter().enumerate() {
            tx[leave(k, cols)] = b;
        }
        tx
    }

    /// MSK at `rate`: each bit turns the phase a quarter turn, up for 1 and down for 0.
    pub fn modulate(bits: &[bool], bit_rate: f64, rate: f64) -> Vec<Complex32> {
        let sps = rate / bit_rate;
        let mut phase = 0f64;
        (0..(bits.len() as f64 * sps) as usize)
            .map(|n| {
                let b = bits[((n as f64 / sps) as usize).min(bits.len() - 1)];
                phase = (phase + if b { FRAC_PI_2 } else { -FRAC_PI_2 } / sps) % TAU;
                Complex32::from_polar(1.0, phase as f32)
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::synth::*;
    use super::*;

    pub fn noisy(iq: &[Complex32], rate: f64, offset: f64, sigma: f32) -> Vec<Complex32> {
        let mut x = 0x2545_F491u32;
        let mut g = move || {
            (0..4)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as f32 / u32::MAX as f32 - 0.5
                })
                .sum::<f32>()
                * 1.73
        };
        iq.iter()
            .enumerate()
            .map(|(i, &s)| s * Complex32::from_polar(1.0, (std::f64::consts::TAU * offset * i as f64 / rate) as f32) + Complex32::new(g() * sigma, g() * sigma))
            .collect()
    }

    #[test]
    fn interleaver_is_a_permutation() {
        for c in [6, 9] {
            let mut seen = vec![false; c * ROWS];
            (0..c * ROWS).for_each(|k| seen[leave(k, c)] = true);
            assert!(seen.iter().all(|&s| s));
        }
    }

    #[test]
    fn user_data_round_trip_at_600_and_1200() {
        let data: Vec<u8> = (0..41u8).map(|i| i.wrapping_mul(37)).collect();
        let sus = user_data_sus(0x4CA7B5, 0x82, 0x13, &data);
        for (bit_rate, rate, offset) in [(600.0, 100_000.0, 150.0), (1200.0, 100_000.0, -250.0), (1200.0, 48_000.0, 0.0), (600.0, 48_000.0, 0.0)] {
            // Noise 1.5 per component: Eb/N0 about 9.5 dB at 1200 bit/s and 48 kS/s, the hardest case here.
            let iq = noisy(&modulate(&bits(&sus, bit_rate), bit_rate, rate), rate, offset, 1.5);
            let mut rx = Receiver::new(rate, bit_rate);
            let mut out = Vec::new();
            for c in iq.chunks(4096) {
                rx.process(c, &mut out);
            }
            assert_eq!(out, vec![UserData { aes: 0x4CA7B5, ges: 0x82, data: data.clone() }], "{bit_rate} {offset}");
        }
    }

    /// A message that fills the last frame before the signal stops: it comes out once the next
    /// frame's first interleaver block is in, without waiting for that whole frame.
    #[test]
    fn last_frame_is_read_when_the_signal_stops() {
        let data: Vec<u8> = (0..42u8).collect();
        let sus = user_data_sus(0x71C217, 0x82, 0x4A, &data);
        assert_eq!(sus.len(), PER_FRAME);
        let mut b = bits(&sus, 600.0);
        // Opening unique word, two fill frames, the message's frame, then the next header and block.
        b.truncate(32 + 3 * FRAME + HEADER + cols(600.0) * ROWS + 8);
        let mut rx = Receiver::new(48_000.0, 600.0);
        let mut out = Vec::new();
        rx.process(&modulate(&b, 600.0, 48_000.0), &mut out);
        assert_eq!(out, vec![UserData { aes: 0x71C217, ges: 0x82, data }]);
    }

    /// A message split over two T bursts, upside down as a C-band receiver gets it, with noise
    /// between and around the bursts; with its header broken the burst gives nothing.
    #[test]
    fn t_bursts_are_read() {
        let data: Vec<u8> = (0..41u8).map(|i| i.wrapping_mul(29)).collect();
        let sus = user_data_sus(0xC078BD, 0x82, 0x35, &data);
        let (rate, bit_rate) = (48_000.0, 1200.0);
        let burst = |b: Vec<bool>| modulate(&b.into_iter().map(|b| !b).collect::<Vec<_>>(), bit_rate, rate);
        let gap = vec![Complex32::new(0.0, 0.0); 9600];
        let iq = [gap.clone(), burst(burst_bits(0xC078BD, 0x82, &sus[..4])), gap.clone(), burst(burst_bits(0xC078BD, 0x82, &sus[4..])), gap].concat();
        let mut rx = Receiver::new(rate, bit_rate);
        let mut out = Vec::new();
        for c in tests::noisy(&iq, rate, 120.0, 1.0).chunks(4096) {
            rx.process(c, &mut out);
        }
        assert_eq!(out, vec![UserData { aes: 0xC078BD, ges: 0x82, data }]);
        assert_eq!(rx.good_sus, 6);

        // The header's coded bits, all flipped: more than the code can mend.
        let mut b = burst_bits(0xC078BD, 0x82, &sus);
        (0..96).for_each(|k| b[64 + 32 + leave(k, 5)] ^= true);
        let mut rx = Receiver::new(rate, bit_rate);
        rx.process(&modulate(&b, bit_rate, rate), &mut out);
        assert_eq!(rx.good_sus, 0);
    }

    #[test]
    fn upside_down_signal_is_read() {
        let data = b"ABCDEFGHIJ".to_vec();
        let sus = user_data_sus(0x123456, 1, 0x20, &data);
        let b: Vec<bool> = bits(&sus, 1200.0).into_iter().map(|b| !b).collect();
        let mut rx = Receiver::new(48_000.0, 1200.0);
        let mut out = Vec::new();
        rx.process(&modulate(&b, 1200.0, 48_000.0), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, data);
    }

    /// A real recording: 16-bit mono WAV of the USB audio (as JAERO takes it), the carrier at
    /// `RUSTSDR_AERO_HZ` or else the 800 Hz wide slot in 500–3500 Hz with the most power. Returns
    /// the sample rate, the carrier and the IQ with the carrier at 0 Hz.
    fn wav_iq(path: &str) -> (f64, f64, Vec<Complex32>) {
        let wav = std::fs::read(path).unwrap();
        let at = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let x: Vec<f32> = wav[at..].as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect();
        let power = |f: f64| {
            let w = std::f64::consts::TAU * f / rate;
            let s: Complex32 = x.iter().take((10.0 * rate) as usize).enumerate().map(|(n, &a)| a * Complex32::from_polar(1.0, -(w * n as f64) as f32)).sum();
            s.norm_sqr()
        };
        let f0 = std::env::var("RUSTSDR_AERO_HZ").map_or_else(
            |_| {
                let p: Vec<f32> = (0..120).map(|i| power(500.0 + 25.0 * i as f64)).collect();
                let best = (0..p.len() - 32).max_by(|&a, &b| p[a..a + 32].iter().sum::<f32>().total_cmp(&p[b..b + 32].iter().sum())).unwrap();
                500.0 + 25.0 * (best + 16) as f64
            },
            |v| v.parse().unwrap(),
        );
        let w = std::f64::consts::TAU * f0 / rate;
        (rate, f0, x.iter().enumerate().map(|(n, &a)| a * Complex32::from_polar(1.0, -((w * n as f64) % std::f64::consts::TAU) as f32)).collect())
    }

    /// A real recording through the receiver (see `wav_iq`). Prints the SUs that pass their CRC
    /// and the messages.
    /// `RUSTSDR_AERO_WAV=path RUSTSDR_AERO_BPS=600 cargo test -p sdr-ch-acars real_aero_recording -- --ignored --nocapture`;
    /// `RUSTSDR_AERO_EXPECT=text,text`: for each text some message must contain it (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_aero_recording() {
        let path = std::env::var("RUSTSDR_AERO_WAV").expect("RUSTSDR_AERO_WAV");
        let bit_rate: f64 = std::env::var("RUSTSDR_AERO_BPS").map_or(600.0, |v| v.parse().unwrap());
        let (rate, f0, iq) = wav_iq(&path);
        let mut rx = Receiver::new(rate, bit_rate);
        let mut out = Vec::new();
        for c in iq.chunks(4096) {
            rx.process(c, &mut out);
        }
        let bcs = out.iter().filter(|u| u.data.len() > 3 && crate::message::decode(&u.data[3..]).is_some_and(|(_, ok)| ok)).count();
        println!("{bcs} of {} ACARS block checks (BCS) match", out.len());
        for u in &out {
            println!("AES {:06X} GES {:02X} {:?}", u.aes, u.ges, String::from_utf8_lossy(&u.data.iter().map(|b| b & 0x7F).collect::<Vec<u8>>()));
        }
        println!("carrier {f0} Hz, {} SUs passed their CRC, {} user data messages", rx.good_sus, out.len());
        assert!(rx.good_sus > 0);
        for want in std::env::var("RUSTSDR_AERO_EXPECT").iter().flat_map(|w| w.split(',')) {
            assert!(out.iter().any(|u| u.data.iter().map(|&b| (b & 0x7F) as char).collect::<String>().contains(want)), "no message with {want}");
        }
    }
}
