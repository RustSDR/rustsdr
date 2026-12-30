//! Shared 2-FSK receiver: mix, low-pass, FM discriminator, slicer and clock recovery. Used by the
//! BLE, wM-Bus and Zigbee decoders and the flowgraph's FSK demod block.

use crate::audio::FmDiscriminator;
use crate::{Fir, Nco};
use num_complex::Complex32;

/// How far each symbol pulls the level of its kind (high or low) towards its own value.
const LEVEL_GAIN: f32 = 0.2;
const LEVEL_LEAK: f32 = 0.05;
/// How far each zero crossing pulls the symbol clock towards it.
const CLOCK_GAIN: f64 = 0.15;
/// Power jump (fast over slow average) taken as the start of a burst.
const ONSET: f32 = 10.0;

/// One 2-FSK (or MSK) receiver. The threshold sits halfway between the tracked high and low
/// levels at the symbol centres, so it follows the carrier offset during the preamble without
/// being pulled by runs of equal symbols; it is frozen while the caller is inside a frame.
/// Symbols are `true` for the higher frequency.
pub struct Fsk {
    nco: Option<Nco>,
    fir: Fir,
    fm: FmDiscriminator,
    step: f64,
    phase: f64,
    last: f32,
    levels: [f32; 2],
    thr: f32,
    hold: bool,
    /// Moving average over most of a symbol (a matched filter for the discriminator output).
    avg: Vec<f32>,
    apos: usize,
    buf: Vec<Complex32>,
    disc: Vec<f32>,
    /// Signal power averaged over a symbol and over 32 symbols, and whether a jump between
    /// them may start a burst again.
    fast: f32,
    slow: f32,
    armed: bool,
    /// Symbols after a burst start whose values still mix in noise: they leave the levels alone.
    settle: u8,
    /// The symbol clock also stays put inside a frame (4-FSK, whose zero crossings sit off the
    /// symbol boundaries between inner and outer levels).
    hold_clock: bool,
}

impl Fsk {
    /// `offset`: carrier offset (Hz) from the channel centre; `baud`: symbol (chip) rate; `dev`: peak deviation.
    pub fn new(rate: f64, offset: f64, baud: f64, dev: f64) -> Self {
        Self {
            nco: (offset != 0.0).then(|| Nco::new(offset, rate)),
            fir: Fir::lowpass(31, ((dev + 0.8 * baud) / rate).min(0.45)),
            fm: FmDiscriminator::new(rate, dev),
            step: baud / rate,
            phase: 0.0,
            last: 0.0,
            levels: [-1.0, 1.0],
            thr: 0.0,
            hold: false,
            avg: vec![0.0; ((0.6 * rate / baud).round() as usize).max(1)],
            apos: 0,
            buf: Vec::new(),
            disc: Vec::new(),
            fast: 0.0,
            slow: 0.0,
            armed: true,
            settle: 0,
            hold_clock: false,
        }
    }

    /// Keeps the symbol clock as it was at the frame start while the caller is inside a frame.
    pub fn hold_clock_in_frames(self) -> Self {
        Self { hold_clock: true, ..self }
    }

    /// Calls `sym` with each recovered symbol; it returns whether a frame is being received.
    pub fn process(&mut self, iq: &[Complex32], mut sym: impl FnMut(bool) -> bool) {
        self.process_soft(iq, |v| sym(v > 0.0));
    }

    /// Like `process`, with each symbol's value scaled so the tracked levels are ±1: a 4-FSK
    /// signal whose preamble uses the outer frequencies has its inner ones near ±1/3.
    pub fn process_soft(&mut self, iq: &[Complex32], mut sym: impl FnMut(f32) -> bool) {
        self.buf.clear();
        self.buf.extend_from_slice(iq);
        if let Some(n) = &mut self.nco {
            n.mix(&mut self.buf);
        }
        self.fir.process(&mut self.buf);
        self.disc.clear();
        self.fm.process(&self.buf, &mut self.disc);
        let step = self.step;
        let k = 1.0 / self.avg.len() as f32;
        let (fa, sa) = (step as f32, step as f32 / 32.0);
        for (&raw, z) in self.disc.iter().zip(&self.buf) {
            // Noise between bursts drags the levels anywhere; a burst much stronger than the
            // noise starts from a centred threshold, as a short preamble (BLE: 8 bits) cannot
            // pull it back in time.
            let pw = z.norm_sqr();
            self.fast += (pw - self.fast) * fa;
            self.slow += (pw - self.slow) * sa;
            if self.armed && !self.hold && self.fast > ONSET * self.slow {
                (self.levels, self.thr, self.armed, self.settle) = ([-1.0, 1.0], 0.0, false, 2);
            } else if self.fast < 2.0 * self.slow {
                self.armed = true;
            }
            self.avg[self.apos] = raw * k;
            self.apos = (self.apos + 1) % self.avg.len();
            let d: f32 = self.avg.iter().sum();
            let x = d - self.thr;
            let prev = self.last;
            let mut p = self.phase + step;
            if (x > 0.0) != (prev > 0.0) && !(self.hold && self.hold_clock) {
                // Symbol boundaries belong at phase 0.5; the crossing is `frac` of the way from the last sample.
                let frac = (prev / (prev - x)) as f64;
                let pc = p - (1.0 - frac) * step - 0.5;
                p -= (pc - pc.round()) * CLOCK_GAIN;
            }
            if p >= 1.0 {
                p -= 1.0;
                // Value at the instant the phase passed 0 (mid-symbol).
                let t = (p / step).min(1.0) as f32;
                let v = x - t * (x - prev);
                if self.settle > 0 {
                    self.settle -= 1;
                } else if !self.hold {
                    // The other level leaks towards the value too, so a threshold stranded outside
                    // the signal (after silence, or a large offset) comes back.
                    let (val, c) = (v + self.thr, (v > 0.0) as usize);
                    self.levels[c] += LEVEL_GAIN * (val - self.levels[c]);
                    self.levels[1 - c] += LEVEL_LEAK * (val - self.levels[1 - c]);
                    self.thr = (self.levels[0] + self.levels[1]) / 2.0;
                }
                self.hold = sym(v / ((self.levels[1] - self.levels[0]) / 2.0).max(1e-6));
            }
            self.phase = p.max(0.0);
            self.last = x;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Alternating then random symbols through 2-FSK with an offset come back unchanged.
    #[test]
    fn fsk_recovers_the_symbols() {
        let (rate, baud, dev) = (96e3, 4800.0, 2400.0);
        let mut x = 5u32;
        let syms: Vec<bool> = (0..600)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                if i < 64 { i % 2 == 0 } else { x & 1 == 1 }
            })
            .collect();
        let sps = (rate / baud) as usize;
        let mut ph = 0f64;
        let iq: Vec<Complex32> = syms
            .iter()
            .flat_map(|&s| std::iter::repeat_n(s, sps))
            .map(|s| {
                ph += TAU * (if s { dev } else { -dev } + 300.0) / rate;
                Complex32::from_polar(1.0, ph as f32)
            })
            .collect();
        let mut got = Vec::new();
        Fsk::new(rate, 0.0, baud, dev).process(&iq, |s| {
            got.push(s);
            false
        });
        let want = &syms[100..500];
        assert!(got.windows(400).any(|w| w == want), "{} symbols", got.len());
    }
}
