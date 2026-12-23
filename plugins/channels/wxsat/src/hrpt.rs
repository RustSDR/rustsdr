//! NOAA HRPT (NOAA KLM User's Guide §4.1): 665.4 kbit/s split-phase (Manchester) data phase-modulates
//! the carrier by ±67° at 1698, 1702.5 or 1707 MHz. A carrier loop on the residual carrier → the
//! quadrature part holds the data → the Manchester square wave is a subcarrier at the bit rate, so
//! mixing it down leaves BPSK at 665.4 kBd → hard bits → the 60-bit frame sync (either polarity) →
//! minor frames of 11090 10-bit words, six a second → AVHRR from word 750 (2048 px × 5 channels).
//! The subcarrier view, the sync word and its tolerance follow SatDump (GPL-3.0,
//! `pipeline/modules/demod/module_pm_demod.cpp`, `noaa/noaa_deframer.cpp`).

use crate::avhrr;
use crate::lrpt::{Row, Stats};
use num_complex::Complex32;
use sdr_dsp::psk::Psk;
use std::f64::consts::TAU;

pub const BIT_RATE: f64 = 665_400.0;
/// Frame sync: the first six words 0x284 0x16F 0x35C 0x19D 0x20F 0x095.
pub const SYNC: u64 = 0x0A11_6FD7_19D8_3C95;
const SYNC_BITS: usize = 60;
const MASK: u64 = (1 << SYNC_BITS) - 1;
/// Sync bits allowed wrong (SatDump allows 10).
const MAX_WRONG: u32 = 8;
pub const FRAME_WORDS: usize = 11_090;
const FRAME_BITS: usize = FRAME_WORDS * 10;
/// First AVHRR earth-view word.
pub const EARTH: usize = 750;
/// Samples per carrier-loop update: the Manchester data averages out over a few bits.
const BLOCK: usize = 64;

pub struct Hrpt {
    /// Carrier loop: phase (rad), frequency (rad/sample), previous block sum, and how steady the
    /// phase is (1 = locked).
    phase: f64,
    freq: f64,
    prev: Complex32,
    steady: f32,
    pending: Vec<Complex32>,
    /// The subcarrier's phase and step (rad/sample).
    sc: f64,
    sc_step: f64,
    bb: Vec<Complex32>,
    psk: Psk,
    soft: Vec<f32>,
    reg: u64,
    /// While in a frame: inverted, and the bits after the sync.
    frame: Option<(bool, Vec<u8>)>,
    /// Bits since the last frame ended (lock is lost after two frames without one).
    since: usize,
    line: u32,
    pub stats: Stats,
}

impl Hrpt {
    pub fn new(rate: f64) -> Self {
        Self {
            phase: 0.0,
            freq: 0.0,
            prev: Complex32::default(),
            steady: 0.0,
            pending: Vec::new(),
            sc: 0.0,
            sc_step: TAU * BIT_RATE / rate,
            bb: Vec::new(),
            psk: {
                // The subcarrier is on frequency (Doppler moves the bit rate by ±15 Hz): no frequency
                // aid, whose noise would make the phase slip by 180° on a weak pass.
                let mut p = Psk::bpsk(rate, BIT_RATE);
                p.set_loop_bandwidths(0.01, 0.01);
                p.set_freq_aid(0.0);
                p
            },
            soft: Vec::new(),
            reg: 0,
            frame: None,
            since: usize::MAX / 2,
            line: 0,
            stats: Stats::default(),
        }
    }

    pub fn snr_db(&self) -> f32 {
        self.psk.snr_db()
    }

    pub fn process(&mut self, iq: &[Complex32], rows: &mut Vec<Row>) {
        self.pending.extend_from_slice(iq);
        self.bb.clear();
        let blocks = self.pending.len() / BLOCK;
        for b in 0..blocks {
            let mut s = Complex32::default();
            for (k, x) in self.pending[b * BLOCK..(b + 1) * BLOCK].iter().enumerate() {
                let z = x * sdr_dsp::cis(-(self.phase + self.freq * k as f64));
                s += z;
                // The data, ±sin 67°, on the Manchester subcarrier, mixed down to BPSK.
                self.bb.push(sdr_dsp::cis(-self.sc) * z.im);
                self.sc = (self.sc + self.sc_step) % TAU;
            }
            // A phase loop on the block sums; until it holds, a frequency aid from the turn between
            // blocks pulls it in (±rate/2/BLOCK). Left on, the aid's noise would unsettle the phase.
            let pe = s.arg();
            self.steady += (pe.cos() - self.steady) * 0.01;
            if self.steady < 0.8 {
                self.freq += 0.05 * (s * self.prev.conj()).arg() as f64 / BLOCK as f64;
            }
            self.prev = s;
            let (kp, ki) = sdr_dsp::psk::loop_gains(0.01);
            self.freq += (ki * pe) as f64 / BLOCK as f64;
            self.phase = (self.phase + BLOCK as f64 * self.freq + (kp * pe) as f64) % TAU;
        }
        self.pending.drain(..blocks * BLOCK);
        self.soft.clear();
        self.psk.process(&self.bb, &mut self.soft);
        // (I, Q) per bit: the data is in I.
        for i in 0..self.soft.len() / 2 {
            self.bit(self.soft[2 * i] > 0.0, rows);
        }
    }

    fn bit(&mut self, bit: bool, rows: &mut Vec<Row>) {
        self.since += 1;
        self.stats.locked = self.since < 2 * FRAME_BITS;
        if let Some((inv, bits)) = &mut self.frame {
            bits.push((bit ^ *inv) as u8);
            if bits.len() == FRAME_BITS - SYNC_BITS {
                let words: Vec<u16> = bits.as_chunks::<10>().0.iter().map(|w| w.iter().fold(0, |a, &b| a << 1 | b as u16)).collect();
                // Word 750 of the frame is word 744 after the six sync words.
                avhrr::rows(&words[EARTH - 6..], self.line, rows);
                self.line += 1;
                self.stats.frames_ok += 1;
                self.frame = None;
                self.since = 0;
            }
            return;
        }
        self.reg = (self.reg << 1 | bit as u64) & MASK;
        for inv in [false, true] {
            let want = if inv { !SYNC & MASK } else { SYNC };
            if (self.reg ^ want).count_ones() <= MAX_WRONG {
                self.frame = Some((inv, Vec::with_capacity(FRAME_BITS)));
                self.reg = 0;
                return;
            }
        }
    }
}

/// Transmitter side, for tests: the bits of minor frames whose AVHRR words are `pixel(x, channel, line)`.
#[cfg(test)]
pub fn frame_bits(lines: usize, pixel: impl Fn(usize, usize, usize) -> u16) -> Vec<u8> {
    let mut bits = Vec::new();
    for y in 0..lines {
        let mut words = vec![0x155u16; FRAME_WORDS];
        for (k, w) in [0x284, 0x16F, 0x35C, 0x19D, 0x20F, 0x095].into_iter().enumerate() {
            words[k] = w;
        }
        for x in 0..avhrr::WIDTH {
            for c in 0..5 {
                words[EARTH + 5 * x + c] = pixel(x, c, y) & 0x3FF;
            }
        }
        bits.extend(words.iter().flat_map(|w| (0..10).rev().map(move |i| (w >> i & 1) as u8)));
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_word_is_the_six_sync_words() {
        let words = [0x284u64, 0x16F, 0x35C, 0x19D, 0x20F, 0x095];
        assert_eq!(words.iter().fold(0, |a, w| a << 10 | w), SYNC);
    }

    /// The deframer alone: inverted bits with a few sync errors; a broken sync loses that frame.
    #[test]
    fn deframes_either_polarity() {
        let px = |x: usize, c: usize, y: usize| ((x * 3 + c * 100 + y * 7) % 1024) as u16;
        let mut bits = vec![1u8, 0, 1];
        bits.extend(frame_bits(3, px));
        for i in [3, 20, 50] {
            bits[i] ^= 1;
        }
        let run = |bits: &[u8]| {
            let mut h = Hrpt::new(3e6);
            let mut rows = Vec::new();
            for &b in bits {
                h.bit(b == 0, &mut rows);
            }
            rows
        };
        let rows = run(&bits);
        assert_eq!(rows.len(), 15);
        for r in &rows {
            let want: Vec<u8> = (0..2048).map(|x| (px(x, r.apid as usize - 1, r.line as usize) >> 2) as u8).collect();
            assert_eq!(r.pixels, want, "channel {} line {}", r.apid, r.line);
        }
        // Half the first sync wrong: that frame is not found.
        for b in &mut bits[3..33] {
            *b ^= 1;
        }
        assert_eq!(run(&bits).len(), 10);
    }
}
