//! RSID (RsID): fldigi's 15-symbol, 16-tone Reed-Solomon mode identifier, receive only. A short
//! burst about 172 Hz wide that names the mode and centre frequency of the signal that follows, so
//! the app can switch to it ("Olivia 8/250 at 1500 Hz"). 15 symbols of 4 bits (one of 16 tones
//! 10.766 Hz apart, each 1024 samples long at 11025 Hz); the three nibbles of a 12-bit mode code
//! and twelve parity nibbles from a Reed-Solomon code over GF(16). Detection runs a 2048-point FFT
//! every 512 samples, tracks the strongest of 16 tones at each base bin over the last 30 half-symbol
//! slices, and matches the 15-symbol pattern against every known code by Hamming distance.
//!
//! The `SQUARES` GF(16) multiply table, the `INDICES` parity sequence, `encode`, the FFT/bucket
//! detector (`CalculateBuckets`, `search_amp`, `HammingDistance`) and the centre-frequency formula
//! are ported from fldigi `src/rsid/rsid.cxx`; the mode-code table from `src/rsid/rsid_defs.cxx`
//! (both GPL-3.0-or-later, © Dave Freese W1HKJ, Stelios Bounanos M0GLD).

use rustfft::num_complex::Complex64;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub const RSID_SAMPLE_RATE: f64 = 11025.0;
/// A new FFT every this many samples (half a symbol).
const FFT_SAMPLES: usize = 512;
const FFT_SIZE: usize = 1024;
/// FFT length: the 2048 most recent samples, windowed.
const ARRAY_SIZE: usize = FFT_SIZE * 2;
const NSYMBOLS: usize = 15;
/// Half-symbol time slices kept: two per symbol over 15 symbols.
const NTIMES: usize = NSYMBOLS * 2;
/// Symbol errors tolerated in a match (fldigi `hamming_resolution`, the default "low" label type).
const HAMMING_RESOLUTION: i32 = 2;
/// Bin scan range (fldigi `nBinLow`, `nBinHigh`).
const BIN_LOW: usize = 3;
const BIN_HIGH: usize = FFT_SIZE - 32;

/// GF(16) multiply table, primitive polynomial x^4 + x + 1: `SQUARES[(a << 4) + b] = a * b`
/// (fldigi `cRsId::Squares`).
#[rustfmt::skip]
const SQUARES: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9,10,11,12,13,14,15,
    0, 2, 4, 6, 8,10,12,14, 9,11,13,15, 1, 3, 5, 7,
    0, 3, 6, 5,12,15,10, 9, 1, 2, 7, 4,13,14,11, 8,
    0, 4, 8,12, 9,13, 1, 5,11,15, 3, 7, 2, 6,10,14,
    0, 5,10,15,13, 8, 7, 2, 3, 6, 9,12,14,11, 4, 1,
    0, 6,12,10, 1, 7,13,11, 2, 4,14, 8, 3, 5,15, 9,
    0, 7,14, 9, 5, 2,11,12,10,13, 4, 3,15, 8, 1, 6,
    0, 8, 9, 1,11, 3, 2,10,15, 7, 6,14, 4,12,13, 5,
    0, 9,11, 2,15, 6, 4,13, 7,14,12, 5, 8, 1, 3,10,
    0,10,13, 7, 3, 9,14, 4, 6,12,11, 1, 5,15, 8, 2,
    0,11,15, 4, 7,12, 8, 3,14, 5, 1,10, 9, 2, 6,13,
    0,12, 1,13, 2,14, 3,15, 4, 8, 5, 9, 6,10, 7,11,
    0,13, 3,14, 6,11, 5, 8,12, 1,15, 2,10, 7, 9, 4,
    0,14, 5,11,10, 4,15, 1,13, 3, 8, 6, 7, 9, 2,12,
    0,15, 7, 8,14, 1, 9, 6, 5,10, 2,13,11, 4,12, 3,
];

/// Reed-Solomon parity generator sequence (fldigi `cRsId::indices`).
const INDICES: [usize; 12] = [2, 4, 8, 9, 11, 15, 7, 14, 5, 10, 13, 3];

/// A curated subset of fldigi's RSID mode table: `(code, name)`. Covers the PSK modes this crate
/// already decodes plus the fldigi keyboard modes named in the TODO; the full table is large and
/// the rest can be added as those decoders arrive.
#[rustfmt::skip]
pub const MODES: &[(u16, &str)] = &[
    (1, "BPSK31"), (110, "QPSK31"), (2, "BPSK63"), (3, "QPSK63"), (4, "BPSK125"),
    (126, "BPSK250"), (173, "BPSK500"), (183, "PSK125R"), (186, "PSK250R"), (187, "PSK500R"),
    (57, "MFSK16"), (60, "MFSK8"), (147, "MFSK32"),
    (74, "Olivia 4/500"), (69, "Olivia 8/250"), (72, "Olivia 8/500"), (70, "Olivia 16/500"),
    (55, "Contestia 4/250"), (49, "Contestia 8/250"),
    (136, "THOR 4"), (137, "THOR 8"), (138, "THOR 16"),
    (86, "DominoEX 8"), (87, "DominoEX 11"), (88, "DominoEX 16"),
    (44, "Throb 2"), (45, "Throb 4"), (104, "Feld Hell"),
    (39, "RTTY 45"), (41, "RTTY 75"),
    (9, "MT63 500L"), (12, "MT63 1000L"), (13, "MT63 1000S"), (15, "MT63 2000L"),
];

/// The 15 tone symbols (0..15) for a mode code (fldigi `cRsId::Encode`): a Reed-Solomon LFSR over
/// GF(16) seeded with the three code nibbles.
pub fn encode(code: u16) -> [u8; NSYMBOLS] {
    let mut r = [0u8; NSYMBOLS];
    r[0] = (code >> 8) as u8;
    r[1] = ((code >> 4) & 0x0f) as u8;
    r[2] = (code & 0x0f) as u8;
    for &idx in &INDICES {
        for j in (1..NSYMBOLS).rev() {
            r[j] = r[j - 1] ^ SQUARES[((r[j] as usize) << 4) + idx];
        }
        r[0] = SQUARES[((r[0] as usize) << 4) + idx];
    }
    r
}

/// A detected RSID: the matched mode and the centre frequency of the signal it identifies, as an
/// offset in Hz from the bottom of the FFT (0 Hz = DC of the fed audio).
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub mode: &'static str,
    pub freq_hz: f64,
}

/// Streaming RSID detector over real audio at [`RSID_SAMPLE_RATE`].
pub struct Rsid {
    fft: Arc<dyn Fft<f64>>,
    window: Vec<f64>,
    samples: Vec<f64>,
    scratch: Vec<Complex64>,
    /// Tone index (0..15) of the strongest tone at each base bin, newest slice last.
    buckets: Vec<[u8; FFT_SIZE]>,
    codes: Vec<([u8; NSYMBOLS], &'static str)>,
}

impl Default for Rsid {
    fn default() -> Self {
        Self::new()
    }
}

impl Rsid {
    pub fn new() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(ARRAY_SIZE);
        // fldigi windows all 2048 samples with a Hamming window.
        let window = (0..ARRAY_SIZE)
            .map(|i| 0.54 - 0.46 * (2.0 * std::f64::consts::PI * i as f64 / ARRAY_SIZE as f64).cos())
            .collect();
        Self {
            fft,
            window,
            samples: Vec::with_capacity(ARRAY_SIZE + FFT_SAMPLES),
            scratch: vec![Complex64::default(); ARRAY_SIZE],
            buckets: vec![[0u8; FFT_SIZE]; NTIMES],
            codes: MODES.iter().map(|&(c, n)| (encode(c), n)).collect(),
        }
    }

    /// Feed audio; returns a detection as soon as a burst's last symbol lands in the history.
    pub fn push(&mut self, audio: &[f32]) -> Option<Detection> {
        self.samples.extend(audio.iter().map(|&x| x as f64));
        let mut found = None;
        while self.samples.len() >= ARRAY_SIZE {
            if let Some(d) = self.search() {
                found = Some(d);
            }
            self.samples.drain(..FFT_SAMPLES);
        }
        found
    }

    fn search(&mut self) -> Option<Detection> {
        for (s, (x, w)) in self
            .scratch
            .iter_mut()
            .zip(self.samples.iter().zip(&self.window))
        {
            *s = Complex64::new(x * w, 0.0);
        }
        self.fft.process(&mut self.scratch);
        let pscale = 4.0 / (FFT_SIZE * FFT_SIZE) as f64;
        let ampl: Vec<f64> = self.scratch[..FFT_SIZE].iter().map(|c| c.norm_sqr() * pscale).collect();

        self.buckets.rotate_left(1);
        let row = self.buckets.last_mut().unwrap();
        row.fill(0);
        // For each base bin, the offset (0..15) of the strongest of the 16 tones at i, i+2, ..i+30.
        for i in BIN_LOW..BIN_HIGH - NTIMES {
            let (mut best, mut off) = (ampl[i], 0u8);
            let mut k = i + 2;
            let mut t = 1u8;
            while k <= i + NTIMES {
                if ampl[k] > best {
                    best = ampl[k];
                    off = t;
                }
                k += 2;
                t += 1;
            }
            row[i] = off;
        }
        self.search_amp()
    }

    /// Lowest Hamming distance over every code and base bin (fldigi `search_amp`).
    fn search_amp(&self) -> Option<Detection> {
        let mut best = (HAMMING_RESOLUTION + 1, 0usize, "");
        'codes: for (code, name) in &self.codes {
            for bin in BIN_LOW..BIN_HIGH - NTIMES {
                let dist = self.hamming(bin, code);
                if dist < best.0 {
                    best = (dist, bin, name);
                    if dist == 0 {
                        break 'codes;
                    }
                }
            }
        }
        (best.0 <= HAMMING_RESOLUTION).then(|| Detection {
            mode: best.2,
            // Centre of the 15-tone pattern (fldigi `apply`).
            freq_hz: (best.1 as f64 + NSYMBOLS as f64 - 0.5) * RSID_SAMPLE_RATE / ARRAY_SIZE as f64,
        })
    }

    /// Symbols that differ between the pattern at `bin` (odd time slices) and an encoded code; it
    /// stops counting past the resolution (fldigi `HammingDistance`).
    fn hamming(&self, bin: usize, code: &[u8; NSYMBOLS]) -> i32 {
        let mut dist = 0;
        for (i, &c) in code.iter().enumerate() {
            if self.buckets[2 * i + 1][bin] != c {
                dist += 1;
                if dist > HAMMING_RESOLUTION {
                    break;
                }
            }
        }
        dist
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Audio for an RSID burst of `code` whose lowest tone sits at `base_bin`: 15 tones, each 1024
    /// samples, tone s at bin `base_bin + 2 * symbol[s]` (tones are two FFT bins apart).
    fn burst(code: u16, base_bin: usize) -> Vec<f32> {
        let syms = encode(code);
        let mut out = vec![0.0f32; FFT_SAMPLES]; // lead-in so a slice boundary falls on symbol starts
        let mut phase = 0.0f64;
        for &s in &syms {
            let f = (base_bin + 2 * s as usize) as f64 * RSID_SAMPLE_RATE / ARRAY_SIZE as f64;
            let step = TAU * f / RSID_SAMPLE_RATE;
            for _ in 0..FFT_SIZE {
                out.push(phase.cos() as f32);
                phase += step;
            }
        }
        out.extend(vec![0.0f32; ARRAY_SIZE]);
        out
    }

    #[test]
    fn rsid_round_trip() {
        // Encode an MFSK16 burst at a known bin, detect the mode and its centre frequency.
        let base_bin = 120;
        let det = Rsid::new().push(&burst(57, base_bin)).expect("RSID should detect");
        assert_eq!(det.mode, "MFSK16");
        let want = (base_bin as f64 + 14.5) * RSID_SAMPLE_RATE / ARRAY_SIZE as f64;
        assert!((det.freq_hz - want).abs() < 6.0, "freq {} vs {}", det.freq_hz, want);
    }

    #[test]
    fn rsid_distinguishes_modes() {
        let det = Rsid::new().push(&burst(69, 200)).expect("detect");
        assert_eq!(det.mode, "Olivia 8/250");
    }

    #[test]
    fn rsid_quiet_is_silent() {
        assert!(Rsid::new().push(&vec![0.0f32; ARRAY_SIZE * 4]).is_none());
    }
}
