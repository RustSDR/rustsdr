//! JT65 and JT9 receive (and transmit waveform), ported from WSJT-X (GPL-3.0).
//!
//! - [`message`]: 72-bit messages ↔ text.
//! - [`jt65`]: RS(63,12), interleaving, Gray code and the 64-FSK + sync tone frame (submodes A–C).
//! - [`decode`]: finds and decodes signals in one 60 s period of 12 kHz audio.

pub mod decode;
pub mod jt65;
pub mod message;

pub use decode::{Decoded, decode};
pub use message::{Message, pack, unpack};

/// JT65 submodes (tone spacing 1, 2 or 4 × the symbol rate) and JT9.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Jt65A,
    Jt65B,
    Jt65C,
}

const NAMES: [(Mode, &str); 3] = [(Mode::Jt65A, "JT65A"), (Mode::Jt65B, "JT65B"), (Mode::Jt65C, "JT65C")];

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Jt65A, Mode::Jt65B, Mode::Jt65C];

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
        12_000.0 * 4096.0 / 11_025.0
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
        }
    }
    /// Channel symbols per transmission.
    pub fn nsym(self) -> usize {
        126
    }
    /// Tones above the sync tone (tone 0): the highest tone number + 1.
    pub fn tones(self) -> usize {
        66
    }
    /// Occupied bandwidth (Hz).
    pub fn bandwidth(self) -> f64 {
        self.tones() as f64 * self.spacing() as f64 * self.baud()
    }
    /// Channel symbols (tone numbers) for twelve 6-bit message symbols.
    pub fn encode(self, dat: &[u8; 12]) -> Vec<u8> {
        jt65::tones(dat).to_vec()
    }
}
