//! Packet-radio modem pieces: AFSK tone discriminator, zero-crossing clock recovery with a data
//! carrier detect, NRZI and the HDLC deframer with its CRC-16/X.25 check and bit-flip retry, the
//! Bell 202 AFSK 1200 demodulator (parallel slicers, FX.25) and modulator, and the G3RUH 9600 baud FSK modem (scrambler x^17 + x^12 + 1, NRZI,
//! baseband FSK). The APRS decoder, the cubesat receiver, the flowgraph and the packet station share
//! them. Written from the public Bell 202, AX.25 2.2, FX.25 and G3RUH modem descriptions.

use num_complex::Complex32;
use std::collections::VecDeque;
use std::f32::consts::TAU;

/// Correlates audio with the mark and space tones over one bit; out = |mark| − |space| (> 0 is mark).
pub struct ToneDiscriminator {
    mark: (f32, f32),
    space: (f32, f32),
    hist: VecDeque<(Complex32, Complex32)>,
    sum: (Complex32, Complex32),
}

impl ToneDiscriminator {
    pub fn new(rate: f64, mark_hz: f64, space_hz: f64, baud: f64) -> Self {
        let len = (rate / baud).round().max(1.0) as usize;
        Self {
            mark: (0.0, (std::f64::consts::TAU * mark_hz / rate) as f32),
            space: (0.0, (std::f64::consts::TAU * space_hz / rate) as f32),
            hist: VecDeque::from(vec![(Complex32::default(), Complex32::default()); len]),
            sum: (Complex32::default(), Complex32::default()),
        }
    }

    pub fn process(&mut self, audio: &[f32], out: &mut Vec<f32>) {
        out.extend(audio.iter().map(|&a| {
            let (m, s) = self.step(a);
            m - s
        }));
    }

    /// One sample in; the mark and space magnitudes out.
    fn step(&mut self, a: f32) -> (f32, f32) {
        let m = Complex32::from_polar(a, -self.mark.0);
        let s = Complex32::from_polar(a, -self.space.0);
        self.mark.0 = (self.mark.0 + self.mark.1) % TAU;
        self.space.0 = (self.space.0 + self.space.1) % TAU;
        let (om, os) = self.hist.pop_front().unwrap_or_default();
        self.hist.push_back((m, s));
        self.sum.0 += m - om;
        self.sum.1 += s - os;
        (self.sum.0.norm(), self.sum.1.norm())
    }
}

/// Clock recovery from sign changes: a change marks a bit boundary, so the sample point is pulled
/// towards half a bit after it. Outputs one soft sample per symbol.
pub struct ZeroCrossingClock {
    phase: f32,
    step: f32,
    last: f32,
    gain: f32,
    /// Running mean of how far from mid-bit (0..0.5) sign changes fall: small while locked to data.
    jitter: f32,
    /// Symbols since the last sign change.
    quiet: u32,
}

impl ZeroCrossingClock {
    pub fn new(rate: f64, baud: f64) -> Self {
        Self::with_gain(rate, baud, 0.25)
    }

    /// `gain`: how far each sign change pulls the sample point (0.25 by default; less is steadier in noise).
    pub fn with_gain(rate: f64, baud: f64, gain: f32) -> Self {
        Self { phase: 0.0, step: (baud / rate) as f32, last: 0.0, gain, jitter: 0.25, quiet: u32::MAX }
    }

    pub fn process(&mut self, x: &[f32], out: &mut Vec<f32>) {
        for &d in x {
            if (d > 0.0) != (self.last > 0.0) {
                self.jitter += ((self.phase - 0.5).abs() - self.jitter) / 16.0;
                self.quiet = 0;
                self.phase += (0.5 - self.phase) * self.gain;
            }
            self.last = d;
            self.phase += self.step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                self.quiet = self.quiet.saturating_add(1);
                out.push(d);
            }
        }
    }

    /// Data carrier detect: sign changes keep falling on bit boundaries (noise puts them anywhere,
    /// a mean of 0.25 from mid-bit) and come at least every 16 symbols (HDLC never sends more than
    /// six without one).
    pub fn locked(&self) -> bool {
        self.jitter < 0.13 && self.quiet < 16
    }
}

/// NRZI decoding: no change of level = 1, a change = 0.
#[derive(Default)]
pub struct Nrzi {
    last: bool,
}

impl Nrzi {
    pub fn decode(&mut self, level: bool) -> bool {
        let bit = level == self.last;
        self.last = level;
        bit
    }

    /// The other way: a 1 keeps the level, a 0 changes it.
    pub fn encode(&mut self, bit: bool) -> bool {
        self.last ^= !bit;
        self.last
    }
}

/// CRC-16/X.25 over `data` (reflected 0x1021, init 0xFFFF, final XOR 0xFFFF).
pub fn crc16_x25(data: &[u8]) -> u16 {
    !crate::crc::crc16_lsb(data, 0x8408, 0xFFFF)
}

/// HDLC deframer: flags, bit unstuffing, LSB-first bytes and the CRC-16/X.25 check.
#[derive(Default)]
pub struct HdlcDeframer {
    /// Another frame check than CRC-16/X.25, on the frame with its last two bytes.
    check: Option<fn(&[u8]) -> bool>,
    /// Bit-flip retry on AX.25 frames whose CRC fails.
    fix: bool,
    ones: u32,
    byte: u8,
    nbits: u32,
    frame: Vec<u8>,
    in_frame: bool,
}

impl HdlcDeframer {
    /// A deframer whose frames pass `check` (given the frame with its two check bytes).
    pub fn with_check(check: fn(&[u8]) -> bool) -> Self {
        Self { check: Some(check), ..Self::default() }
    }

    /// An AX.25 deframer that also repairs a frame with one or two adjacent wrong bits (see
    /// [`fix_bits`]).
    pub fn ax25_fixing() -> Self {
        Self { fix: true, ..Self::default() }
    }

    /// Feeds one bit; returns a frame whose CRC checks (without the CRC bytes) when a flag ends one.
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        if bit {
            self.ones += 1;
            if self.ones > 6 {
                // Seven ones: abort / idle.
                self.in_frame = false;
                return None;
            }
            self.push_bit(true);
            return None;
        }
        let ones = self.ones;
        self.ones = 0;
        match ones {
            5 => None, // stuffed zero
            6 => {
                // Flag 01111110: `push_bit` already took its 0 and six 1s as 7 bits of a new byte.
                let mut out = None;
                // The shortest AX.25 frame: two addresses, control, FCS.
                if self.in_frame && self.nbits == 7 && self.frame.len() >= 17 {
                    let f = std::mem::take(&mut self.frame);
                    if self.check.unwrap_or(crc_ok)(&f) {
                        out = Some(f[..f.len() - 2].to_vec());
                    } else if self.fix && self.check.is_none() {
                        out = fix_bits(&f);
                    }
                }
                self.frame.clear();
                self.in_frame = true;
                self.byte = 0;
                self.nbits = 0;
                out
            }
            _ => {
                self.push_bit(false);
                None
            }
        }
    }

    fn push_bit(&mut self, bit: bool) {
        if !self.in_frame {
            return;
        }
        self.byte = (self.byte >> 1) | if bit { 0x80 } else { 0 };
        self.nbits += 1;
        if self.nbits == 8 {
            self.frame.push(self.byte);
            self.nbits = 0;
            // An AX.25 frame: 8 digipeaters, 256 bytes of info, headers.
            if self.frame.len() > 400 {
                self.in_frame = false;
            }
        }
    }
}

fn crc_ok(f: &[u8]) -> bool {
    let n = f.len();
    n >= 3 && crc16_x25(&f[..n - 2]) == u16::from_le_bytes([f[n - 2], f[n - 1]])
}

/// The CRC-16/X.25 register after a frame and its own FCS.
const X25_GOOD: u16 = 0xF0B8;

/// Bit-flip retry for a frame (with its FCS) whose CRC failed: one wrong bit, then two adjacent
/// ones (one wrong symbol flips two bits after NRZI). The CRC is linear, so each flip's effect on
/// the register is known from its distance to the end and every candidate costs one XOR; a match
/// counts only if the address field still looks like AX.25, since 16 bits of CRC alone would
/// accept a wrong fix now and then.
// shortcut: flips the unstuffed bits, so an error that makes or breaks a stuffed zero stays
// unfixed; flip the line bits and unstuff again if that shows up off air.
fn fix_bits(f: &[u8]) -> Option<Vec<u8>> {
    let r = crate::crc::crc16_lsb(f, 0x8408, 0xFFFF);
    let n = f.len() * 8;
    // d[k]: what flipping the bit k places from the end does to the register.
    let mut d = vec![0x8408u16; n];
    for k in 1..n {
        d[k] = if d[k - 1] & 1 == 1 { d[k - 1] >> 1 ^ 0x8408 } else { d[k - 1] >> 1 };
    }
    let singles = (0..n).filter(|&k| r ^ d[k] == X25_GOOD).map(|k| (n - 1 - k, 1));
    let pairs = (1..n).filter(|&k| r ^ d[k] ^ d[k - 1] == X25_GOOD).map(|k| (n - 1 - k, 2));
    singles.chain(pairs).find_map(|(at, len)| {
        let mut g = f.to_vec();
        (at..at + len).for_each(|b| g[b / 8] ^= 1 << (b % 8));
        g.truncate(g.len() - 2);
        ax25_sane(&g).then_some(g)
    })
}

/// An AX.25 address field: 2 to 10 addresses of six callsign characters (A–Z, 0–9, space, each
/// shifted left one) and an SSID byte, the end-of-address bit on the last only, then a control byte.
fn ax25_sane(f: &[u8]) -> bool {
    let Some(end) = (6..f.len().min(70)).step_by(7).find(|&i| f[i] & 1 == 1) else { return false };
    end >= 13
        && end + 1 < f.len()
        && f[..end].iter().enumerate().all(|(i, &b)| {
            i % 7 == 6 || (b & 1 == 0 && matches!(b >> 1, b'A'..=b'Z' | b'0'..=b'9' | b' '))
        })
}

/// FX.25 correlation tags 1 to 11 (FX.25 spec): tag, block bytes on air, data bytes of them.
const FX25_TAGS: [(u64, usize, usize); 11] = [
    (0xB74D_B7DF_8A53_2F3E, 255, 239),
    (0x26FF_60A6_00CC_8FDE, 144, 128),
    (0xC7DC_0508_F3D9_B09E, 80, 64),
    (0x8F05_6EB4_3696_60EE, 48, 32),
    (0x6E26_0B1A_C583_5FAE, 255, 223),
    (0xFF94_DC63_4F1C_FF4E, 160, 128),
    (0x1EB7_B9CD_BC09_C00E, 96, 64),
    (0xDBF8_69BD_2DBB_1776, 64, 32),
    (0x3ADB_0C13_DEAE_2836, 255, 191),
    (0xAB69_DB6A_5431_88D6, 192, 128),
    (0x4A4A_BEC4_A724_B796, 128, 64),
];

/// FX.25 receiver on the NRZI-decoded bits: a correlation tag, then a Reed-Solomon block whose data
/// bytes hold a flagged, bit-stuffed AX.25 frame. Bytes go LSB first, as in HDLC.
#[derive(Default)]
struct Fx25Rx {
    reg: u64,
    /// (block bytes, data bytes) after a tag.
    want: Option<(usize, usize)>,
    block: Vec<u8>,
    byte: u8,
    nbits: u32,
}

impl Fx25Rx {
    fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let Some((n, k)) = self.want else {
            self.reg = self.reg >> 1 | (bit as u64) << 63;
            // The tags are 32 bits apart: up to 8 wrong bits still name the right one.
            self.want = FX25_TAGS.iter().find(|t| (t.0 ^ self.reg).count_ones() <= 8).map(|t| (t.1, t.2));
            self.block.clear();
            self.nbits = 0;
            return None;
        };
        self.byte = self.byte >> 1 | (bit as u8) << 7;
        self.nbits += 1;
        if !self.nbits.is_multiple_of(8) {
            return None;
        }
        self.block.push(self.byte);
        if self.block.len() < n {
            return None;
        }
        (self.want, self.reg) = (None, 0);
        // A shortened code leaves out the zeros between its data and check bytes.
        let npar = n - k;
        let mut cw = [0u8; 255];
        cw[..k].copy_from_slice(&self.block[..k]);
        cw[255 - npar..].copy_from_slice(&self.block[k..]);
        crate::rs::FX25.decode(&mut cw, npar)?;
        let mut hdlc = HdlcDeframer::default();
        cw[..k].iter().flat_map(|&b| (0..8).map(move |i| b >> i & 1 == 1)).find_map(|b| hdlc.push(b))
    }
}

/// HDLC transmit side: `pre` flags, each frame (with its FCS) bit-stuffed LSB first with one flag
/// between frames, then `post` flags. Bits as sent, before NRZI.
pub fn hdlc_bits(frames: &[&[u8]], pre: usize, post: usize) -> Vec<bool> {
    let flag = |bits: &mut Vec<bool>| (0..8).for_each(|i| bits.push((0x7Eu8 >> i) & 1 == 1));
    let mut bits = Vec::new();
    (0..pre.max(1)).for_each(|_| flag(&mut bits));
    for (n, f) in frames.iter().enumerate() {
        if n > 0 {
            flag(&mut bits);
        }
        let mut ones = 0;
        for &b in *f {
            for i in 0..8 {
                let bit = (b >> i) & 1 == 1;
                bits.push(bit);
                ones = if bit { ones + 1 } else { 0 };
                if ones == 5 {
                    bits.push(false);
                    ones = 0;
                }
            }
        }
    }
    (0..post.max(1)).for_each(|_| flag(&mut bits));
    bits
}

/// `frame` with its CRC-16/X.25 FCS appended (low byte first), as [`hdlc_bits`] takes it.
pub fn with_fcs(frame: &[u8]) -> Vec<u8> {
    let mut f = frame.to_vec();
    f.extend(crc16_x25(frame).to_le_bytes());
    f
}

/// Bell 202 AFSK 1200 baud: mark 1200 Hz, space 2200 Hz.
pub const AFSK_BAUD: f64 = 1200.0;
pub const AFSK_MARK: f64 = 1200.0;
pub const AFSK_SPACE: f64 = 2200.0;

/// HDLC bits → NRZI → phase-continuous Bell 202 audio at `rate`, peak 1, starting on mark.
pub fn afsk_modulate(bits: &[bool], rate: f64) -> Vec<f32> {
    let (mut nrzi, mut out, mut phase, mut t) = (Nrzi { last: true }, Vec::new(), 0f64, 0f64);
    for &bit in bits {
        let step = std::f64::consts::TAU * if nrzi.encode(bit) { AFSK_MARK } else { AFSK_SPACE } / rate;
        t += rate / AFSK_BAUD;
        while (out.len() as f64) < t {
            phase = (phase + step) % std::f64::consts::TAU;
            out.push(phase.sin() as f32);
        }
    }
    out
}

/// One AFSK slicer: mark × `gain` against space, with its own clock, NRZI, HDLC and FX.25.
struct Slicer {
    gain: f32,
    clock: ZeroCrossingClock,
    nrzi: Nrzi,
    hdlc: HdlcDeframer,
    fx25: Fx25Rx,
}

/// Mark gains of the slicers: FM de-emphasis (or a missing one) tilts the two tones apart, and the
/// slicer whose gain undoes the tilt gets the cleanest bits. Leakage between the tones over one bit
/// makes gains outside about 0.4 to 2 useless.
const SLICER_GAINS: [f32; 4] = [1.0, 0.5, 0.7, 1.4];

/// Bell 202 AFSK 1200 demodulator for audio (FM-demodulated or a sound card): parallel slicers at
/// several mark/space ratios, each with HDLC (with bit-flip retry) and FX.25, a frame reported once.
pub struct AfskDemod {
    tones: ToneDiscriminator,
    slicers: Vec<Slicer>,
    /// Frames already reported and the sample they came at.
    recent: VecDeque<(u64, Vec<u8>)>,
    t: u64,
    /// Two seconds of samples: the slicers find one frame within a few bits of each other, but
    /// FX.25 only at the end of its block, up to 2100 bits after the plain HDLC copy.
    window: u64,
    sym: Vec<f32>,
}

impl AfskDemod {
    pub fn new(audio_rate: f64) -> Self {
        let slicer = |gain| Slicer {
            gain,
            clock: ZeroCrossingClock::new(audio_rate, AFSK_BAUD),
            nrzi: Nrzi::default(),
            hdlc: HdlcDeframer::ax25_fixing(),
            fx25: Fx25Rx::default(),
        };
        Self {
            tones: ToneDiscriminator::new(audio_rate, AFSK_MARK, AFSK_SPACE, AFSK_BAUD),
            slicers: SLICER_GAINS.map(slicer).into(),
            recent: VecDeque::new(),
            t: 0,
            window: (audio_rate * 2.0) as u64,
            sym: Vec::new(),
        }
    }

    /// Feeds audio; returns every frame whose CRC checks (without the CRC bytes).
    pub fn process(&mut self, audio: &[f32]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for &a in audio {
            let (m, s) = self.tones.step(a);
            self.t += 1;
            for sl in &mut self.slicers {
                self.sym.clear();
                sl.clock.process(&[sl.gain * m - s], &mut self.sym);
                let Some(&x) = self.sym.first() else { continue };
                let bit = sl.nrzi.decode(x > 0.0);
                for f in [sl.fx25.push(bit), sl.hdlc.push(bit)].into_iter().flatten() {
                    if !self.recent.iter().any(|(t, g)| *g == f && self.t - t < self.window) {
                        self.recent.push_back((self.t, f.clone()));
                        out.push(f);
                    }
                }
            }
        }
        let (t, window) = (self.t, self.window);
        self.recent.retain(|(at, _)| t - at < window);
        out
    }

    /// Data carrier detect: someone is sending packet on the channel now.
    pub fn dcd(&self) -> bool {
        self.slicers[0].clock.locked()
    }
}

/// The G3RUH scrambler, x^17 + x^12 + 1, self-synchronising: the receiver's copy falls into step
/// after 17 bits whatever state either side started in.
#[derive(Default)]
pub struct G3ruhScrambler {
    reg: u32,
}

impl G3ruhScrambler {
    /// y[n] = x[n] ^ y[n-12] ^ y[n-17].
    pub fn scramble(&mut self, bit: bool) -> bool {
        let y = bit ^ (self.reg >> 11 & 1 == 1) ^ (self.reg >> 16 & 1 == 1);
        self.reg = self.reg << 1 | y as u32;
        y
    }

    /// x[n] = y[n] ^ y[n-12] ^ y[n-17].
    pub fn descramble(&mut self, bit: bool) -> bool {
        let x = bit ^ (self.reg >> 11 & 1 == 1) ^ (self.reg >> 16 & 1 == 1);
        self.reg = self.reg << 1 | bit as u32;
        x
    }
}

/// HDLC bits → NRZI → G3RUH scrambler: the line bits of a 9600 (or 4800) baud FSK signal.
pub fn g3ruh_bits(bits: &[bool]) -> Vec<bool> {
    let (mut nrzi, mut scr) = (Nrzi::default(), G3ruhScrambler::default());
    bits.iter().map(|&b| scr.scramble(nrzi.encode(b))).collect()
}

/// HDLC bits → G3RUH line bits → baseband FSK for the rig's 9600 data input at `rate`, peak about
/// 1. A second-order low-pass at 0.6 × baud rounds the edges so the signal stays in its FM channel.
pub fn g3ruh_modulate(bits: &[bool], baud: f64, rate: f64) -> Vec<f32> {
    let mut lp = crate::audio::Biquad::lowpass(rate, 0.6 * baud, std::f64::consts::FRAC_1_SQRT_2);
    let mut out = Vec::new();
    let mut t = 0.0;
    for b in g3ruh_bits(bits) {
        t += rate / baud;
        while (out.len() as f64) < t {
            out.push(lp.run(if b { 1.0 } else { -1.0 }));
        }
    }
    out
}

/// G3RUH FSK demodulator for FM-demodulated audio (a sound card on the rig's 9600 data output, or an
/// SDR receiver): DC removal (a frequency offset is a DC level after FM), a one-symbol matched
/// filter, clock recovery, the descrambler, NRZI and HDLC.
pub struct G3ruhDemod {
    dc: crate::audio::DcBlock,
    taps: VecDeque<f32>,
    sum: f32,
    clock: ZeroCrossingClock,
    scr: G3ruhScrambler,
    nrzi: Nrzi,
    hdlc: HdlcDeframer,
    buf: Vec<f32>,
    syms: Vec<f32>,
    raw: Vec<bool>,
}

impl G3ruhDemod {
    pub fn new(rate: f64, baud: f64) -> Self {
        Self {
            dc: crate::audio::DcBlock::new(rate, baud / 500.0),
            taps: VecDeque::from(vec![0.0; (rate / baud).round().max(1.0) as usize]),
            sum: 0.0,
            clock: ZeroCrossingClock::new(rate, baud),
            scr: G3ruhScrambler::default(),
            nrzi: Nrzi::default(),
            hdlc: HdlcDeframer::default(),
            buf: Vec::new(),
            syms: Vec::new(),
            raw: Vec::new(),
        }
    }

    /// Feeds audio; returns every frame whose CRC checks (without the CRC bytes).
    pub fn process(&mut self, audio: &[f32]) -> Vec<Vec<u8>> {
        self.buf.clear();
        self.buf.extend_from_slice(audio);
        self.dc.process(&mut self.buf);
        for x in &mut self.buf {
            self.sum += *x - self.taps.pop_front().unwrap_or(0.0);
            self.taps.push_back(*x);
            *x = self.sum;
        }
        self.syms.clear();
        self.clock.process(&self.buf, &mut self.syms);
        self.raw.clear();
        let mut out = Vec::new();
        for &s in &self.syms {
            let raw = s > 0.0;
            self.raw.push(raw);
            if let Some(f) = self.hdlc.push(self.nrzi.decode(self.scr.descramble(raw))) {
                out.push(f);
            }
        }
        out
    }

    /// The line bits (before descrambling) of the last [`G3ruhDemod::process`] call, for other
    /// framings on the same FSK signal.
    pub fn line_bits(&self) -> &[bool] {
        &self.raw
    }

    /// Data carrier detect: someone is sending on the channel now.
    pub fn dcd(&self) -> bool {
        self.clock.locked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc16_x25(b"123456789"), 0x906E);
    }

    /// A stuffed frame between flags comes out whole; a damaged one does not.
    #[test]
    fn hdlc_deframes_a_stuffed_frame() {
        let mut f: Vec<u8> = (0..20u8).map(|i| i.wrapping_mul(37) | 0x1F).collect();
        f.extend(crc16_x25(&f).to_le_bytes());
        let mut bits = Vec::new();
        let flag = |bits: &mut Vec<bool>| (0..8).for_each(|i| bits.push((0x7Eu8 >> i) & 1 == 1));
        flag(&mut bits);
        let mut ones = 0;
        for &b in &f {
            for i in 0..8 {
                let bit = (b >> i) & 1 == 1;
                bits.push(bit);
                ones = if bit { ones + 1 } else { 0 };
                if ones == 5 {
                    bits.push(false);
                    ones = 0;
                }
            }
        }
        flag(&mut bits);
        let mut d = HdlcDeframer::default();
        let got: Vec<_> = bits.iter().filter_map(|&b| d.push(b)).collect();
        assert_eq!(got, vec![f[..f.len() - 2].to_vec()]);
        let mut d = HdlcDeframer::default();
        bits[40] = !bits[40];
        assert!(bits.iter().all(|&b| d.push(b).is_none()));
    }

    #[test]
    fn nrzi_and_clock() {
        let mut n = Nrzi::default();
        assert_eq!([true, true, false, false, true].map(|l| n.decode(l)), [false, true, false, true, false]);
        // ±1 square wave at 1200 Bd sampled at 48 kHz: one output per 40 samples, all on the right side.
        let x: Vec<f32> = (0..48_000).map(|i| if (i / 40) % 3 == 0 { 1.0 } else { -1.0 }).collect();
        let mut out = Vec::new();
        ZeroCrossingClock::new(48_000.0, 1200.0).process(&x, &mut out);
        assert!((out.len() as i32 - 1200).abs() <= 1, "{}", out.len());
        let ones = out.iter().filter(|&&v| v > 0.0).count();
        assert!((ones as i32 - 400).abs() <= 2, "{ones}");
    }

    fn noise(n: usize, amp: f32, seed: &mut u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                (*seed as f32 / u32::MAX as f32 - 0.5) * 2.0 * amp
            })
            .collect()
    }

    /// Two frames in one burst survive the modulator, noise and the demodulator; a damaged one does not.
    #[test]
    fn afsk_round_trip_in_noise() {
        let a: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(29) ^ 0xA5).collect();
        let b = b"OZ1ABC hello, packet radio".to_vec();
        for rate in [48_000.0, 44_100.0, 22_050.0] {
            let mut audio = afsk_modulate(&hdlc_bits(&[&with_fcs(&a), &with_fcs(&b)], 20, 2), rate);
            let mut seed = 7;
            let n = noise(audio.len(), 0.4, &mut seed);
            for (x, n) in audio.iter_mut().zip(n) {
                *x = *x * 0.5 + n;
            }
            let mut d = AfskDemod::new(rate);
            let got: Vec<_> = audio.chunks(1000).flat_map(|c| d.process(c)).collect();
            assert_eq!(got, vec![a.clone(), b.clone()], "{rate}");
        }
        let mut bad = with_fcs(&a);
        bad[3] ^= 1;
        assert!(AfskDemod::new(48_000.0).process(&afsk_modulate(&hdlc_bits(&[&bad], 20, 2), 48_000.0)).is_empty());
    }

    /// DCD is on during a packet and off in silence and in plain noise.
    #[test]
    fn dcd_follows_the_carrier() {
        let rate = 48_000.0;
        let mut d = AfskDemod::new(rate);
        d.process(&vec![0.0; 4800]);
        assert!(!d.dcd(), "silence");
        let mut seed = 3;
        for _ in 0..20 {
            d.process(&noise(4800, 0.5, &mut seed));
            assert!(!d.dcd(), "noise");
        }
        let audio = afsk_modulate(&hdlc_bits(&[&with_fcs(&[0x55; 60])], 40, 2), rate);
        // Locked within the first 100 ms of flags, and for the rest of the packet.
        d.process(&audio[..4800]);
        let chunks: Vec<bool> = audio[4800..].chunks(480).map(|c| {
            d.process(c);
            d.dcd()
        }).collect();
        assert!(chunks.iter().all(|&on| on), "{chunks:?}");
        d.process(&vec![0.0; 4800]);
        assert!(!d.dcd(), "after the packet");
    }
    /// A UI frame from OZ1ABC-9 to APRS with `info`, without FCS.
    fn ax25(info: &str) -> Vec<u8> {
        let mut f: Vec<u8> = b"APRS  ".iter().map(|b| b << 1).collect();
        f.push(0x60);
        f.extend(b"OZ1ABC".iter().map(|b| b << 1));
        f.extend([0x60 | 9 << 1 | 1, 0x03, 0xF0]);
        f.extend(info.bytes());
        f
    }

    /// One wrong bit, or two adjacent ones, decode only with the retry; a fix that breaks the
    /// address field is refused.
    #[test]
    fn hdlc_bit_flip_retry() {
        let f = ax25("!5540.12N/01234.56E>bit flips");
        for flips in [&[100][..], &[211, 212], &[0, 1], &[f.len() * 8 + 3]] {
            let mut g = with_fcs(&f);
            flips.iter().for_each(|&b| g[b / 8] ^= 1 << (b % 8));
            let bits = hdlc_bits(&[&g], 2, 2);
            let mut plain = HdlcDeframer::default();
            assert!(bits.iter().all(|&b| plain.push(b).is_none()), "{flips:?}");
            let mut fixing = HdlcDeframer::ax25_fixing();
            let got: Vec<_> = bits.iter().filter_map(|&b| fixing.push(b)).collect();
            assert_eq!(got, vec![f.clone()], "{flips:?}");
        }
        // Not an AX.25 address: the CRC fix exists but is refused.
        let mut g = with_fcs(b"not an AX.25 frame at all");
        g[4] ^= 0x10;
        let mut fixing = HdlcDeframer::ax25_fixing();
        assert!(hdlc_bits(&[&g], 2, 2).iter().all(|&b| fixing.push(b).is_none()));
    }

    /// FX.25 line bits: flags, the tag, the RS block (data: the flagged, stuffed frame padded
    /// with flags), flags.
    fn fx25_bits(frame: &[u8], tag: usize, errors: &[usize]) -> Vec<bool> {
        let (t, n, k) = FX25_TAGS[tag];
        let stuffed = hdlc_bits(&[&with_fcs(frame)], 1, 1);
        let mut data = vec![0x7Eu8; k];
        for (i, &b) in stuffed.iter().enumerate() {
            data[i / 8] = data[i / 8] & !(1 << (i % 8)) | (b as u8) << (i % 8);
        }
        let mut full = data.clone();
        full.resize(255 - (n - k), 0);
        data.extend(crate::rs::FX25.parity(&full, n - k));
        errors.iter().for_each(|&i| data[i] ^= 0x5A);
        let lsb = |b: u8| (0..8).map(move |i| b >> i & 1 == 1);
        let mut bits = hdlc_bits(&[], 20, 0);
        bits.extend(t.to_le_bytes().into_iter().flat_map(lsb));
        bits.extend(data.into_iter().flat_map(lsb));
        bits.extend(hdlc_bits(&[], 4, 0));
        bits
    }

    /// An FX.25 frame with byte errors comes out whole (the plain HDLC path cannot), and once
    /// when clean, though FX.25 and HDLC both find it.
    #[test]
    fn fx25_corrects_errors() {
        let f = ax25("!5540.12N/01234.56E>forward error correction");
        for (tag, errors) in [(0, &[3, 20, 40, 60, 200, 250, 251][..]), (1, &[10, 11, 30, 130]), (5, &[0, 5, 50, 70, 90, 100, 120, 150]), (9, &[])] {
            let audio = afsk_modulate(&fx25_bits(&f, tag, errors), 24_000.0);
            let mut d = AfskDemod::new(24_000.0);
            let got: Vec<_> = audio.chunks(700).flat_map(|c| d.process(c)).collect();
            assert_eq!(got, vec![f.clone()], "tag {}", tag + 1);
        }
        let audio = afsk_modulate(&fx25_bits(&f, 0, &[3, 20, 40, 60, 200, 250, 251]), 24_000.0);
        let mut d = AfskDemod::new(24_000.0);
        d.slicers.iter_mut().for_each(|s| s.fx25.want = Some((usize::MAX, 0)));
        assert!(d.process(&audio).is_empty(), "without FX.25");
    }

    /// Strongly de-emphasised audio (space tone far below mark) in noise: the single mark = space
    /// slicer loses the frame, the parallel slicers keep it.
    #[test]
    fn slicers_handle_de_emphasis() {
        let f = ax25("!5540.12N/01234.56E>de-emphasis test, a longer frame to make it hard");
        let rate = 24_000.0;
        let mut audio = afsk_modulate(&hdlc_bits(&[&with_fcs(&f)], 30, 4), rate);
        // Two 300 Hz poles: the space tone about 10 dB below mark.
        let a = 1.0 - (-std::f32::consts::TAU * 300.0 / rate as f32).exp();
        for _ in 0..2 {
            let mut y = 0.0;
            audio.iter_mut().for_each(|x| {
                y += a * (*x - y);
                *x = y;
            });
        }
        let peak = audio.iter().fold(0f32, |m, x| m.max(x.abs()));
        let mut seed = 5;
        let n = noise(audio.len(), 0.2 * peak, &mut seed);
        audio.iter_mut().zip(n).for_each(|(x, n)| *x += n);
        let mut one = AfskDemod::new(rate);
        one.slicers.truncate(1);
        assert!(one.process(&audio).is_empty(), "one slicer");
        assert_eq!(AfskDemod::new(rate).process(&audio), vec![f]);
    }

    /// 9600 baud: modulator, noise and the demodulator, two frames in one burst; DCD follows.
    #[test]
    fn g3ruh_round_trip_in_noise() {
        let a: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(29) ^ 0x5A).collect();
        let b = b"OZ1ABC 9600 baud packet".to_vec();
        for (baud, rate) in [(9600.0, 48_000.0), (9600.0, 44_100.0), (4800.0, 48_000.0)] {
            let mut audio = vec![0.0; 2000];
            audio.extend(g3ruh_modulate(&hdlc_bits(&[&with_fcs(&a), &with_fcs(&b)], 40, 4), baud, rate));
            audio.extend([0.0; 2000]);
            let mut seed = 11;
            let n = noise(audio.len(), 0.25, &mut seed);
            for (x, n) in audio.iter_mut().zip(n) {
                *x = *x * 0.5 + 0.05 + n; // and a DC offset, as from a tuning error
            }
            let mut d = G3ruhDemod::new(rate, baud);
            let mut locked = false;
            let mut got = Vec::new();
            for c in audio.chunks(500) {
                got.extend(d.process(c));
                locked |= d.dcd();
            }
            assert_eq!(got, vec![a.clone(), b.clone()], "{baud} {rate}");
            assert!(locked && !d.dcd(), "DCD on during the burst, off after");
        }
        let mut bad = with_fcs(&a);
        bad[5] ^= 0x10;
        assert!(G3ruhDemod::new(48_000.0, 9600.0).process(&g3ruh_modulate(&hdlc_bits(&[&bad], 40, 4), 9600.0, 48_000.0)).is_empty());
        // The descrambler undoes the scrambler from any starting state, after 17 bits.
        let bits: Vec<bool> = (0..200).map(|i| (i * 7) % 5 < 2).collect();
        let (mut s, mut d) = (G3ruhScrambler::default(), G3ruhScrambler { reg: 0x1_2345 });
        let back: Vec<bool> = bits.iter().map(|&b| d.descramble(s.scramble(b))).collect();
        assert_eq!(back[17..], bits[17..]);
    }
}
