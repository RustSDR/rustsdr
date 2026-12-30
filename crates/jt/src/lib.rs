//! JT65 and JT9 receive (and transmit waveform), ported from WSJT-X (GPL-3.0).
//!
//! - [`message`]: 72-bit messages ↔ text.
//! - [`jt65`]: RS(63,12), interleaving, Gray code and the 64-FSK + sync tone frame (submodes A–C).
//! - [`jt9`]: WSPR's convolutional code, interleaving and the 8-FSK + sync tone frame.
//! - [`decode`]: finds and decodes signals in one 60 s period of 12 kHz audio.

pub mod decode;
pub mod jt65;
pub mod jt9;
pub mod message;

use num_complex::Complex32;
use std::f64::consts::TAU;

pub use decode::{Decoded, decode};
pub use message::{Message, pack, unpack};

/// JT65 submodes (tone spacing 1, 2 or 4 × the symbol rate) and JT9.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Jt65A,
    Jt65B,
    Jt65C,
    Jt9,
}

const NAMES: [(Mode, &str); 4] = [(Mode::Jt65A, "JT65A"), (Mode::Jt65B, "JT65B"), (Mode::Jt65C, "JT65C"), (Mode::Jt9, "JT9")];

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Jt65A, Mode::Jt65B, Mode::Jt65C, Mode::Jt9];

    pub fn name(self) -> &'static str {
        NAMES.iter().find(|(m, _)| *m == self).map_or("?", |(_, n)| n)
    }
    pub fn from_name(s: &str) -> Option<Mode> {
        NAMES.iter().find(|(_, n)| *n == s).map(|(m, _)| *m)
    }
    /// UTC-aligned T/R period (s).
    pub fn period_s(self) -> f64 {
        60.0
    }
    /// Nominal start of the first symbol after the period boundary (s).
    pub fn start_s(self) -> f64 {
        1.0
    }
    /// Samples per symbol at 12 kHz (not a whole number for JT65).
    pub fn sps(self) -> f64 {
        match self {
            Mode::Jt9 => 6912.0,
            _ => 12_000.0 * 4096.0 / 11_025.0,
        }
    }
    pub fn baud(self) -> f64 {
        12_000.0 / self.sps()
    }
    /// Tone spacing in units of the symbol rate.
    pub fn spacing(self) -> usize {
        match self {
            Mode::Jt65A => 1,
            Mode::Jt65B => 2,
            Mode::Jt65C => 4,
            Mode::Jt9 => 1,
        }
    }
    /// Channel symbols per transmission.
    pub fn nsym(self) -> usize {
        self.sync().len()
    }
    /// 1 where the sync tone (tone 0) is sent.
    pub fn sync(self) -> &'static [u8] {
        match self {
            Mode::Jt9 => &jt9::SYNC,
            _ => &jt65::SYNC,
        }
    }
    /// Tone numbers in use, the sync tone included.
    pub fn tones(self) -> usize {
        match self {
            Mode::Jt9 => 9,
            _ => 66,
        }
    }
    /// Occupied bandwidth (Hz).
    pub fn bandwidth(self) -> f64 {
        self.tones() as f64 * self.spacing() as f64 * self.baud()
    }
    /// Channel symbols (tone numbers) for twelve 6-bit message symbols.
    pub fn encode(self, dat: &[u8; 12]) -> Vec<u8> {
        match self {
            Mode::Jt9 => jt9::tones(dat).to_vec(),
            _ => jt65::tones(dat).to_vec(),
        }
    }
}

/// Unit-amplitude complex phase-continuous FSK, tone 0 at `f0` Hz, at `fs` samples/s.
pub fn waveform(tones: &[u8], mode: Mode, f0: f64, fs: f64) -> Vec<Complex32> {
    let sps = mode.sps() * fs / 12_000.0;
    let n = (tones.len() as f64 * sps) as usize;
    let step = mode.spacing() as f64 * mode.baud();
    let mut phase = 0f64;
    (0..n)
        .map(|i| {
            let t = tones[((i as f64 / sps) as usize).min(tones.len() - 1)];
            let s = Complex32::from_polar(1.0, phase as f32);
            phase = (phase + TAU * (f0 + t as f64 * step) / fs) % TAU;
            s
        })
        .collect()
}
