//! The 2-FSK receiver (`sdr_dsp::fsk::Fsk`, shared with the flowgraph) and a sync word hunter
//! that collects a frame's symbols.

pub use sdr_dsp::fsk::Fsk;
use sdr_core::Complex32;

/// Hunts for a sync pattern of up to 64 symbols, in either polarity, then collects the symbols
/// that follow (polarity-corrected) until `need` says the frame is complete.
pub struct Grab {
    sync: u64,
    mask: u64,
    /// Symbols of the sync that may differ (0: exact).
    errs: u32,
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
            errs: 0,
            reg: 0,
            inv: None,
            syms: Vec::new(),
        }
    }

    /// A sync that is still taken with up to `errs` symbols wrong (long, coded syncs).
    pub fn with_errors(sync: u64, len: u32, errs: u32) -> Self {
        Self { errs, ..Self::new(sync, len) }
    }

    pub fn busy(&self) -> bool {
        self.inv.is_some()
    }

    /// `need(symbols so far)`: how many symbols the frame has, as far as is known yet; 0 = not a frame.
    pub fn push(&mut self, s: bool, mut need: impl FnMut(&[bool]) -> usize) -> Option<Vec<bool>> {
        let Some(inv) = self.inv else {
            self.reg = ((self.reg << 1) | s as u64) & self.mask;
            let d = (self.reg ^ self.sync).count_ones();
            if d <= self.errs {
                self.inv = Some(false);
            } else if self.mask.count_ones() - d <= self.errs {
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

/// Hunts frames that have no sync word known in advance (nRF24, ANT): every point after `run`
/// alternating symbols (an 0xAA / 0x55 preamble) heard above the noise floor is a candidate start,
/// `lead` symbols of that run belonging to the frame already. Once `max` symbols follow a candidate,
/// `take` gets them and returns the frame's length, or `None` when no frame starts there.
pub struct Hunt {
    run: usize,
    lead: usize,
    max: usize,
    bits: Vec<bool>,
    starts: std::collections::VecDeque<usize>,
    alt: usize,
    /// Noise floor of the signal power, and the last block's power.
    floor: f32,
    prev: f32,
}

impl Hunt {
    pub fn new(run: usize, lead: usize, max: usize) -> Self {
        Self { run, lead, max, bits: Vec::new(), starts: Default::default(), alt: 0, floor: 0.0, prev: 0.0 }
    }

    /// Demodulates `iq` with `fsk` and passes each candidate to `take`.
    pub fn process(&mut self, fsk: &mut Fsk, iq: &[Complex32], mut take: impl FnMut(&[bool]) -> Option<usize>) {
        // Blocks of 64 samples: a burst is "loud" 6 dB over the floor, which follows the quiet
        // quickly and a lasting signal only slowly. In noise alone a preamble turns up every
        // few hundred symbols; outside bursts they are not even tried.
        for c in iq.chunks(64) {
            let p = c.iter().map(|z| z.norm_sqr()).sum::<f32>() / c.len() as f32;
            if self.floor == 0.0 {
                self.floor = p;
            }
            let loud = p.max(self.prev) > 4.0 * self.floor;
            self.floor += (p - self.floor) * if p < self.floor { 0.05 } else { 0.0005 };
            self.prev = p;
            // The slicer threshold stays put while a candidate is open: payloads are not whitened.
            fsk.process(c, |s| self.push(s, loud, &mut take));
        }
    }

    fn push(&mut self, s: bool, loud: bool, take: &mut impl FnMut(&[bool]) -> Option<usize>) -> bool {
        self.alt = if self.bits.last() == Some(&!s) { self.alt + 1 } else { 1 };
        self.bits.push(s);
        if loud && self.alt >= self.run {
            self.starts.push_back(self.bits.len() - self.lead);
        }
        while let Some(&st) = self.starts.front()
            && self.bits.len() >= st + self.max
        {
            self.starts.pop_front();
            if let Some(n) = take(&self.bits[st..st + self.max]) {
                self.starts.retain(|&o| o >= st + n);
            }
        }
        // Keep what pending candidates still need.
        let cut = self.starts.front().copied().unwrap_or(self.bits.len()).min(self.bits.len() - 1);
        if cut > 4096 {
            self.bits.drain(..cut);
            self.starts.iter_mut().for_each(|o| *o -= cut);
        }
        !self.starts.is_empty()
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

/// The CC1101 (IBM) PN9 whitening sequence, x^9 + x^5 + 1 from all ones: `n` bytes, each XORed
/// onto one byte sent MSB first.
pub fn pn9(n: usize) -> Vec<u8> {
    let mut k = 0x1FFu16;
    (0..n)
        .map(|_| {
            let b = k as u8;
            for _ in 0..8 {
                k = k >> 1 | ((k ^ k >> 5) & 1) << 8;
            }
            b
        })
        .collect()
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
        let levels: Vec<f64> = syms.iter().map(|&s| if s { 1.0 } else { -1.0 }).collect();
        fsk_levels(&levels, baud, rate, dev, bt)
    }

    /// Like `fsk` with a level per symbol (±1 at ±`dev`; 4-FSK: ±1/3 and ±1).
    pub fn fsk_levels(levels: &[f64], baud: f64, rate: f64, dev: f64, bt: Option<f64>) -> Vec<f32> {
        let sps = rate / baud;
        let n = (levels.len() as f64 * sps) as usize;
        let nrz: Vec<f64> = (0..n).map(|i| levels[((i as f64 / sps) as usize).min(levels.len() - 1)]).collect();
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
