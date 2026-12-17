//! ACARS physical layer (ARINC 618): an AM carrier keyed with MSK audio at 2400 bit/s. A bit
//! sent as 2400 Hz equals the bit before it, 1200 Hz means it changed. Characters go lsb first:
//! pre-key (ones), '+' '*' (bit sync), SYN SYN (character sync), SOH, the block, DEL.
//!
//! The receiver takes the AM envelope, mixes the audio down by 2400 Hz and detects it
//! coherently: at each bit boundary that signal sits on one axis, its sign being the bit
//! (a Costas loop holds the axis, zero crossings between bits hold the clock). Unlike
//! comparing tones, an error does not spread to the bits after it.

use crate::message::{SOH, SYN, with_parity};
use num_complex::Complex32;
use sdr_dsp::audio::DcBlock;
use sdr_dsp::{Decimator, Fir, Resampler};
use std::f64::consts::TAU;

pub const BAUD: f64 = 2400.0;
const SPB: usize = 8;
const RATE: f64 = BAUD * SPB as f64;
/// Longest block from the mode character to the BCS: 220 text characters plus header.
const MAX_BLOCK: usize = 250;
const SYNC: u32 = SYN as u32 | (SYN as u32) << 8 | (SOH as u32) << 16;

/// MSK audio (peak 1) at `rate` for a block from [`crate::message::encode`].
pub fn audio(block: &[u8], rate: f64) -> Vec<f32> {
    let chars: Vec<u8> = [0xFF; 16]
        .into_iter()
        .chain([b'+', b'*', SYN, SYN, SOH].map(with_parity))
        .chain(block.iter().copied())
        .chain([with_parity(0x7F), 0xFF])
        .collect();
    let bits: Vec<u8> = chars.iter().flat_map(|&c| (0..8).map(move |i| (c >> i) & 1)).collect();
    let n = (bits.len() as f64 * rate / BAUD) as usize;
    let mut ph = 0.0f64;
    (0..n)
        .map(|i| {
            let k = (i as f64 * BAUD / rate) as usize;
            let same = k == 0 || bits[k] == bits[k - 1];
            ph = (ph + TAU * if same { 2400.0 } else { 1200.0 } / rate) % TAU;
            ph.cos() as f32
        })
        .collect()
}

enum State {
    Hunt,
    Read { chars: Vec<u8>, cur: u8, n: u8 },
}

pub struct Receiver {
    dec: Decimator,
    rate: f64,
    dc: DcBlock,
    rs: Resampler,
    lpf: Fir,
    iq: Vec<Complex32>,
    env: Vec<f32>,
    audio: Vec<f32>,
    y: Vec<Complex32>,
    mix: usize,
    clock: f32,
    prev: f32,
    theta: f32,
    /// Running x[n]·x*[n-1] of the channel: the carrier's frequency offset.
    carrier: Complex32,
    last: Complex32,
    sr: u32,
    invert: bool,
    state: State,
    freq: f32,
}

impl Receiver {
    pub fn new(rate: f64) -> Self {
        let factor = ((rate / 24_000.0).floor() as usize).max(1);
        let r = rate / factor as f64;
        Self {
            dec: Decimator::new(factor),
            rate: r,
            dc: DcBlock::new(r, 100.0),
            rs: Resampler::new(r, RATE),
            // Keeps 0 and -1200 Hz (the two tones after mixing), drops the image near -3600 Hz.
            lpf: Fir::lowpass(49, 1_800.0 / RATE),
            iq: Vec::new(),
            env: Vec::new(),
            audio: Vec::new(),
            y: Vec::new(),
            mix: 0,
            clock: 0.0,
            prev: 0.0,
            theta: 0.0,
            carrier: Complex32::default(),
            last: Complex32::default(),
            sr: 0,
            invert: false,
            state: State::Hunt,
            freq: 0.0,
        }
    }

    /// Appends (carrier offset Hz, block from the mode character through the BCS) per message.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<(f32, Vec<u8>)>) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.env.clear();
        for &x in &self.iq {
            self.carrier = self.carrier * 0.999 + x * self.last.conj();
            self.last = x;
            self.env.push(x.norm());
        }
        self.dc.process(&mut self.env);
        self.audio.clear();
        self.rs.process(&self.env, &mut self.audio);
        // e^(-jπn/4): 2400 Hz at 19 200 S/s.
        const LO: [Complex32; 8] = {
            let h = std::f32::consts::FRAC_1_SQRT_2;
            [Complex32::new(1.0, 0.0), Complex32::new(h, -h), Complex32::new(0.0, -1.0), Complex32::new(-h, -h), Complex32::new(-1.0, 0.0), Complex32::new(-h, h), Complex32::new(0.0, 1.0), Complex32::new(h, h)]
        };
        self.y.clear();
        for &a in &self.audio {
            self.y.push(LO[self.mix] * a);
            self.mix = (self.mix + 1) % 8;
        }
        self.lpf.process(&mut self.y);
        for i in 0..self.y.len() {
            let z = self.y[i] * Complex32::from_polar(1.0, -self.theta);
            if self.prev * z.re < 0.0 {
                // Zero crossings belong half-way between bit boundaries.
                self.clock += 0.15 * (0.5 - self.clock);
            }
            self.prev = z.re;
            self.clock += 1.0 / SPB as f32;
            if self.clock >= 1.0 {
                self.clock -= 1.0;
                self.theta += 0.15 * z.re * z.im / (z.norm_sqr() + 1e-20);
                self.bit((z.re < 0.0) as u8, out);
            }
        }
    }

    fn bit(&mut self, raw: u8, out: &mut Vec<(f32, Vec<u8>)>) {
        match &mut self.state {
            State::Hunt => {
                self.sr = (self.sr >> 1) | (raw as u32) << 23;
                if self.sr == SYNC || self.sr ^ 0xFF_FFFF == SYNC {
                    self.invert = self.sr != SYNC;
                    self.freq = (self.carrier.arg() as f64 * self.rate / TAU) as f32;
                    self.state = State::Read { chars: Vec::new(), cur: 0, n: 0 };
                }
            }
            State::Read { chars, cur, n } => {
                *cur |= (raw ^ self.invert as u8) << *n;
                *n += 1;
                if *n < 8 {
                    return;
                }
                chars.push(*cur);
                (*cur, *n) = (0, 0);
                let end = chars.iter().position(|&c| matches!(c & 0x7F, 0x03 | 0x17));
                if end.is_some_and(|e| chars.len() == e + 3) {
                    out.push((self.freq, std::mem::take(chars)));
                    self.state = State::Hunt;
                } else if chars.len() > MAX_BLOCK {
                    self.state = State::Hunt;
                }
                if matches!(self.state, State::Hunt) {
                    self.sr = 0;
                }
            }
        }
    }
}
