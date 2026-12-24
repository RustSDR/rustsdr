//! Packet-radio modem pieces: AFSK tone discriminator, zero-crossing clock recovery with a data
//! carrier detect, NRZI and the HDLC deframer with its CRC-16/X.25 check, the Bell 202 AFSK 1200
//! demodulator and modulator, and the G3RUH 9600 baud FSK modem (scrambler x^17 + x^12 + 1, NRZI,
//! baseband FSK). The APRS decoder, the cubesat receiver, the flowgraph and the packet station share
//! them. Written from the public Bell 202, AX.25 2.2 and G3RUH modem descriptions.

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
        for &a in audio {
            let m = Complex32::from_polar(a, -self.mark.0);
            let s = Complex32::from_polar(a, -self.space.0);
            self.mark.0 = (self.mark.0 + self.mark.1) % TAU;
            self.space.0 = (self.space.0 + self.space.1) % TAU;
            let (om, os) = self.hist.pop_front().unwrap_or_default();
            self.hist.push_back((m, s));
            self.sum.0 += m - om;
            self.sum.1 += s - os;
            out.push(self.sum.0.norm() - self.sum.1.norm());
        }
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

/// Bell 202 AFSK 1200 demodulator and HDLC deframer for audio (FM-demodulated or a sound card).
pub struct AfskDemod {
    tones: ToneDiscriminator,
    clock: ZeroCrossingClock,
    nrzi: Nrzi,
    hdlc: HdlcDeframer,
    soft: Vec<f32>,
    symbols: Vec<f32>,
}

impl AfskDemod {
    pub fn new(audio_rate: f64) -> Self {
        Self {
            tones: ToneDiscriminator::new(audio_rate, AFSK_MARK, AFSK_SPACE, AFSK_BAUD),
            clock: ZeroCrossingClock::new(audio_rate, AFSK_BAUD),
            nrzi: Nrzi::default(),
            hdlc: HdlcDeframer::default(),
            soft: Vec::new(),
            symbols: Vec::new(),
        }
    }

    /// Feeds audio; returns every frame whose CRC checks (without the CRC bytes).
    pub fn process(&mut self, audio: &[f32]) -> Vec<Vec<u8>> {
        self.soft.clear();
        self.tones.process(audio, &mut self.soft);
        self.symbols.clear();
        self.clock.process(&self.soft, &mut self.symbols);
        let (nrzi, hdlc) = (&mut self.nrzi, &mut self.hdlc);
        self.symbols.iter().filter_map(|&d| hdlc.push(nrzi.decode(d > 0.0))).collect()
    }

    /// Data carrier detect: someone is sending packet on the channel now.
    pub fn dcd(&self) -> bool {
        self.clock.locked()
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
