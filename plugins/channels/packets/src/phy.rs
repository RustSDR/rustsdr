//! Shared 2-FSK receiver: mix, low-pass, FM discriminator, slicer and clock recovery; and a sync
//! word hunter that collects a frame's symbols.

use sdr_core::Complex32;
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::{Fir, Nco};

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
        }
    }

    /// Calls `sym` with each recovered symbol; it returns whether a frame is being received.
    pub fn process(&mut self, iq: &[Complex32], mut sym: impl FnMut(bool) -> bool) {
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
            if (x > 0.0) != (prev > 0.0) {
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
                self.hold = sym(v > 0.0);
            }
            self.phase = p.max(0.0);
            self.last = x;
        }
    }
}

/// Hunts for a sync pattern of up to 64 symbols, in either polarity, then collects the symbols
/// that follow (polarity-corrected) until `need` says the frame is complete.
pub struct Grab {
    sync: u64,
    mask: u64,
    reg: u64,
    inv: Option<bool>,
    syms: Vec<bool>,
}

impl Grab {
    pub fn new(sync: u64, len: u32) -> Self {
        let mask = if len == 64 { u64::MAX } else { (1 << len) - 1 };
        Self {
            sync: sync & mask,
            mask,
            reg: 0,
            inv: None,
            syms: Vec::new(),
        }
    }

    pub fn busy(&self) -> bool {
        self.inv.is_some()
    }

    /// `need(symbols so far)`: how many symbols the frame has, as far as is known yet; 0 = not a frame.
    pub fn push(&mut self, s: bool, need: impl Fn(&[bool]) -> usize) -> Option<Vec<bool>> {
        let Some(inv) = self.inv else {
            self.reg = ((self.reg << 1) | s as u64) & self.mask;
            if self.reg == self.sync {
                self.inv = Some(false);
            } else if self.reg == !self.sync & self.mask {
                self.inv = Some(true);
            }
            return None;
        };
        self.syms.push(s ^ inv);
        let n = need(&self.syms);
        if n == 0 || self.syms.len() >= n {
            self.inv = None;
            self.reg = 0;
            let f = std::mem::take(&mut self.syms);
            return (n != 0).then_some(f);
        }
        None
    }
}

/// `value`'s low `len` bits, first transmitted = most significant.
pub fn bits_of(value: u64, len: u32) -> impl Iterator<Item = bool> {
    (0..len).rev().map(move |i| (value >> i) & 1 == 1)
}

/// Symbols as an integer, first = most significant.
pub fn word(s: &[bool]) -> u64 {
    s.iter().fold(0, |a, &b| (a << 1) | b as u64)
}

/// Manchester pairs to bits: `(true, false)` › 1, `(false, true)` › 0; `None` at the first violation.
pub fn manchester(chips: &[bool]) -> Option<Vec<bool>> {
    chips
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0] != p[1]).then_some(p[0]))
        .collect()
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use std::f64::consts::TAU;

    /// Instantaneous frequency (Hz) of 2-FSK at `rate`: `true` at +`dev`. `bt`: Gaussian filter
    /// bandwidth-time product (GFSK), or `None` for plain FSK.
    pub fn fsk(syms: &[bool], baud: f64, rate: f64, dev: f64, bt: Option<f64>) -> Vec<f32> {
        let sps = rate / baud;
        let n = (syms.len() as f64 * sps) as usize;
        let nrz: Vec<f64> = (0..n)
            .map(|i| {
                if syms[((i as f64 / sps) as usize).min(syms.len() - 1)] {
                    1.0
                } else {
                    -1.0
                }
            })
            .collect();
        let Some(bt) = bt else {
            return nrz.iter().map(|v| (v * dev) as f32).collect();
        };
        let sigma = 2f64.ln().sqrt() / (TAU * bt) * sps;
        let half = (2.0 * sps).ceil() as i64;
        let g: Vec<f64> = (-half..=half)
            .map(|k| (-(k as f64).powi(2) / (2.0 * sigma * sigma)).exp())
            .collect();
        let gsum: f64 = g.iter().sum();
        (0..n as i64)
            .map(|i| {
                let f: f64 = g
                    .iter()
                    .enumerate()
                    .map(|(k, gk)| gk * nrz[(i + k as i64 - half).clamp(0, n as i64 - 1) as usize])
                    .sum::<f64>();
                (f / gsum * dev) as f32
            })
            .collect()
    }

    /// Complex baseband of a frequency track, shifted by `offset` Hz.
    pub fn iq(freq: &[f32], rate: f64, offset: f64) -> Vec<Complex32> {
        let mut ph = 0f64;
        freq.iter()
            .map(|&f| {
                ph = (ph + TAU * (f as f64 + offset) / rate) % TAU;
                Complex32::from_polar(1.0, ph as f32)
            })
            .collect()
    }

    /// Manchester: 1 › (true, false), 0 › (false, true).
    pub fn manchester(bits: impl IntoIterator<Item = bool>) -> Vec<bool> {
        bits.into_iter().flat_map(|b| [b, !b]).collect()
    }

    /// Silence, the signal, silence, plus white noise of peak `noise` per component (seeded).
    pub fn noisy(sig: &[Complex32], gap: usize, noise: f32, seed: u32) -> Vec<Complex32> {
        let mut x = seed.max(1);
        let mut r = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 2.0 * noise
        };
        let z = Complex32::default();
        std::iter::repeat_n(z, gap)
            .chain(sig.iter().copied())
            .chain(std::iter::repeat_n(z, gap))
            .map(|s| s + Complex32::new(r(), r()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Random symbols through FSK and GFSK with offset and noise come back unchanged.
    #[test]
    fn fsk_round_trip() {
        let rate = 400e3;
        let mut x = 7u32;
        let data: Vec<bool> = (0..400)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x & 1 == 1
            })
            .collect();
        let sync = 0x5555_F00F_u64;
        for (baud, dev, bt, off, noise) in [
            (40e3, 20e3, None, 8e3, 0.3),
            (100e3, 29e3, Some(0.6), -12e3, 0.0),
            (100e3, 29e3, Some(0.6), 0.0, 0.3),
            (100e3, 29e3, Some(0.6), -12e3, 0.3),
        ] {
            let syms: Vec<bool> = bits_of(0x5555_5555, 32)
                .chain(bits_of(0x5555_5555_5555, 48))
                .chain(bits_of(sync, 32))
                .chain(data.iter().copied())
                .collect();
            let iq = synth::noisy(
                &synth::iq(&synth::fsk(&syms, baud, rate, dev, bt), rate, off),
                2000,
                noise,
                3,
            );
            let mut rx = Fsk::new(rate, 0.0, baud, dev);
            let mut g = Grab::new(sync, 32);
            let mut got = Vec::new();
            rx.process(&iq, |s| {
                got.extend(g.push(s, |_| data.len()));
                g.busy()
            });
            assert_eq!(got, vec![data.clone()], "{baud} {off} {noise}");
        }
    }

    #[test]
    fn grab_finds_inverted_sync() {
        let mut g = Grab::new(0b1100_1010, 8);
        let mut out = Vec::new();
        for s in bits_of(!0b1100_1010u64, 8).chain([true, false]) {
            out.extend(g.push(s, |_| 2));
        }
        assert_eq!(out, vec![vec![false, true]]);
    }

    #[test]
    fn manchester_pairs() {
        assert_eq!(
            manchester(&synth::manchester([true, false, true])),
            Some(vec![true, false, true])
        );
        assert_eq!(manchester(&[true, true]), None);
    }
}
