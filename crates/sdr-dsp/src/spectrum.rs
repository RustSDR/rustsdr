//! FFT power spectrum for the spectrum display and waterfall.

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;

/// How the FFTs between two frames make the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Combine {
    #[default]
    Latest,
    Mean,
    Max,
}

/// Most FFTs combined into one frame; more hops than this are spread out (a 20 MS/s radio with
/// a small FFT would otherwise take tens of thousands a second).
const MAX_FFTS_PER_FRAME: usize = 32;

pub struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// The last `size` samples, oldest at `pos`.
    ring: Vec<Complex32>,
    pos: usize,
    filled: usize,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    /// Power per bin of the FFTs taken this frame (sum, max or latest), and how many.
    acc: Vec<f32>,
    taken: usize,
    avg: Vec<f32>,
    /// Samples between FFT starts, hops per frame and every how many hops an FFT is combined.
    hop: usize,
    per_frame: usize,
    stride: usize,
    counter: usize,
    hops: usize,
    combine: Combine,
    /// Exponential averaging factor (1.0 = no averaging).
    pub alpha: f32,
}

impl Spectrum {
    /// Blackman-Harris window, no overlap, the newest FFT per frame.
    pub fn new(size: usize, interval: usize) -> Self {
        Self::with(&cosine_window(&[0.35875, 0.48829, 0.14128, 0.01168], size), interval, 0.0, Combine::Latest)
    }

    /// FFT size = the window's length. A frame every `interval` samples (rounded to whole hops),
    /// FFTs `overlap` (0 to 0.9) of their length apart.
    pub fn with(window: &[f32], interval: usize, overlap: f32, combine: Combine) -> Self {
        let size = window.len();
        let gain: f32 = window.iter().sum();
        let fft = FftPlanner::new().plan_fft_forward(size);
        let hop = (((1.0 - overlap.clamp(0.0, 0.9)) * size as f32).round() as usize).max(1);
        let per_frame = ((interval as f64 / hop as f64).round() as usize).max(1);
        Self {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            window: window.iter().map(|w| w / gain).collect(),
            ring: vec![Complex32::default(); size],
            pos: 0,
            filled: 0,
            buf: Vec::with_capacity(size),
            acc: vec![0.0; size],
            taken: 0,
            avg: Vec::new(),
            hop,
            per_frame,
            stride: per_frame.div_ceil(MAX_FFTS_PER_FRAME),
            counter: 0,
            hops: 0,
            combine,
            alpha: 0.5,
        }
    }

    pub fn size(&self) -> usize {
        self.window.len()
    }

    /// Feeds samples; returns a frame (dB, DC in the middle, full-scale tone = 0 dB) when one is due.
    pub fn push(&mut self, samples: &[Complex32]) -> Option<Vec<f32>> {
        let n = self.size();
        let mut frame_ready = false;
        for &s in samples {
            self.ring[self.pos] = s;
            self.pos = if self.pos + 1 == n { 0 } else { self.pos + 1 };
            self.filled = (self.filled + 1).min(n);
            self.counter += 1;
            if self.counter < self.hop {
                continue;
            }
            self.counter = 0;
            self.hops += 1;
            let due = self.hops >= self.per_frame;
            if self.filled == n && (due || (self.combine != Combine::Latest && self.hops.is_multiple_of(self.stride))) {
                self.take_fft();
            }
            if due {
                self.hops = 0;
                frame_ready |= self.finish_frame();
            }
        }
        frame_ready.then(|| self.avg.clone())
    }

    /// One FFT of the last `size` samples, into `acc`.
    fn take_fft(&mut self) {
        let n = self.size();
        let (new, old) = self.ring.split_at(self.pos);
        self.buf.clear();
        self.buf.extend(old.iter().chain(new).zip(&self.window).map(|(s, w)| s * w));
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        // Negative frequencies first (no division or copy per bin).
        let (pos, neg) = self.buf.split_at(n / 2);
        let first = self.taken == 0;
        for (a, z) in self.acc.iter_mut().zip(neg.iter().chain(pos)) {
            let p = z.norm_sqr();
            *a = match self.combine {
                _ if first => p,
                Combine::Latest => p,
                Combine::Mean => *a + p,
                Combine::Max => a.max(p),
            };
        }
        self.taken += 1;
    }

    /// The combined FFTs into the averaged dB frame; false when none were taken yet.
    fn finish_frame(&mut self) -> bool {
        if self.taken == 0 {
            return false;
        }
        let k = if self.combine == Combine::Mean { self.taken as f32 } else { 1.0 };
        let db = self.acc.iter().map(|p| (p / k).max(1e-20).log10() * 10.0);
        if self.avg.len() != self.acc.len() {
            self.avg = db.collect();
        } else {
            self.avg.iter_mut().zip(db).for_each(|(a, d)| *a += self.alpha * (d - *a));
        }
        self.taken = 0;
        true
    }
}

/// Cosine-sum window of `n` points: w = a0 − a1 cos x + a2 cos 2x − … (symmetric).
pub fn cosine_window(terms: &[f64], n: usize) -> Vec<f32> {
    let m = n.saturating_sub(1).max(1) as f64;
    (0..n)
        .map(|i| {
            let x = TAU * i as f64 / m;
            terms.iter().enumerate().map(|(k, a)| if k % 2 == 0 { *a } else { -a } * (k as f64 * x).cos()).sum::<f64>() as f32
        })
        .collect()
}

/// Equivalent noise bandwidth of a window, in bins (rectangular 1, Hann 1.5).
pub fn enbw(window: &[f32]) -> f64 {
    let (s, s2) = window.iter().fold((0.0, 0.0), |(s, s2), &w| (s + w as f64, s2 + (w as f64).powi(2)));
    window.len() as f64 * s2 / (s * s).max(f64::MIN_POSITIVE)
}

/// Hann window of `n` points.
pub fn hann(n: usize) -> Vec<f32> {
    let m = n.saturating_sub(1).max(1) as f64;
    (0..n).map(|i| (0.5 - 0.5 * (TAU * i as f64 / m).cos()) as f32).collect()
}

/// Sums power spectra of windowed blocks for a plain (linear) average, as a sweep needs.
/// Linear power, DC in the middle, full-scale tone = 1.0.
pub struct PowerAverager {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    sum: Vec<f64>,
    count: usize,
}

impl PowerAverager {
    /// The FFT size is the window's length.
    pub fn new(window: &[f32]) -> Self {
        let n = window.len();
        let gain: f32 = window.iter().sum();
        Self {
            fft: FftPlanner::new().plan_fft_forward(n),
            window: window.iter().map(|w| w / gain).collect(),
            buf: Vec::with_capacity(n),
            sum: vec![0.0; n],
            count: 0,
        }
    }

    pub fn size(&self) -> usize {
        self.window.len()
    }

    /// Adds one block of exactly `size()` samples.
    pub fn add(&mut self, block: &[Complex32]) {
        let n = self.size();
        self.buf.clear();
        self.buf.extend(block.iter().zip(&self.window).map(|(s, w)| s * w));
        self.fft.process(&mut self.buf);
        // Negative frequencies first (the upper half of the FFT), without a division per bin.
        let (pos, neg) = self.buf.split_at(n / 2);
        for (acc, z) in self.sum.iter_mut().zip(neg.iter().chain(pos)) {
            *acc += z.norm_sqr() as f64;
        }
        self.count += 1;
    }

    /// Mean power per bin since the last call, then starts over.
    pub fn take_mean(&mut self) -> Vec<f32> {
        let k = self.count.max(1) as f64;
        let mean = self.sum.iter().map(|s| (s / k) as f32).collect();
        self.sum.iter_mut().for_each(|s| *s = 0.0);
        self.count = 0;
        mean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_lands_in_right_bin_at_0_db() {
        let (n, rate) = (1024, 1_024_000.0);
        let x: Vec<Complex32> = (0..n).map(|i| Complex32::from_polar(1.0, (TAU * 128_000.0 * i as f64 / rate) as f32)).collect();
        let frame = Spectrum::new(n, n).push(&x).unwrap();
        let (peak, db) = frame.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        assert_eq!(peak, n / 2 + 128);
        assert!(db.abs() < 0.1, "{db}");
    }

    #[test]
    fn windows_have_their_noise_bandwidth() {
        let n = 4096;
        assert!((enbw(&cosine_window(&[1.0], n)) - 1.0).abs() < 1e-9);
        assert!((enbw(&cosine_window(&[0.5, 0.5], n)) - 1.5).abs() < 1e-3);
        assert!((enbw(&cosine_window(&[0.35875, 0.48829, 0.14128, 0.01168], n)) - 2.004).abs() < 2e-3);
        let hann = cosine_window(&[0.5, 0.5], 9);
        assert!(hann.iter().zip(super::hann(9)).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn overlap_makes_more_frames_and_max_keeps_a_short_burst() {
        let n = 256;
        let tone = |i: usize| Complex32::from_polar(1.0, (TAU * 32.0 * i as f64 / n as f64) as f32);
        // A frame due every 128 samples: without overlap FFTs are 256 apart, so frames come every 256.
        let frames = |overlap| {
            let mut s = Spectrum::with(&super::hann(n), 128, overlap, Combine::Latest);
            (0..32).filter(|k| s.push(&(k * 128..(k + 1) * 128).map(tone).collect::<Vec<_>>()).is_some()).count()
        };
        assert_eq!((frames(0.0), frames(0.5)), (16, 31));
        // A burst in one of 8 FFTs of a frame: Max keeps it at full level, Latest misses it.
        let burst: Vec<Complex32> = (0..8 * n).map(|i| if (2 * n..3 * n).contains(&i) { tone(i) } else { Complex32::default() }).collect();
        let peak = |combine| {
            let mut s = Spectrum::with(&super::hann(n), 8 * n, 0.0, combine);
            s.alpha = 1.0;
            s.push(&burst).unwrap()[n / 2 + 32]
        };
        assert!(peak(Combine::Max).abs() < 0.1, "{}", peak(Combine::Max));
        assert!(peak(Combine::Latest) < -100.0);
        assert!((peak(Combine::Mean) + 9.03).abs() < 0.1, "{}", peak(Combine::Mean)); // 1/8 of the power
    }

    #[test]
    fn averager_puts_tone_in_its_bin_at_unit_power() {
        let (n, rate) = (256, 256_000.0);
        let x: Vec<Complex32> = (0..n).map(|i| Complex32::from_polar(1.0, (TAU * -32_000.0 * i as f64 / rate) as f32)).collect();
        let mut avg = PowerAverager::new(&hann(n));
        avg.add(&x);
        avg.add(&x);
        let p = avg.take_mean();
        let (peak, v) = p.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        assert_eq!(peak, n / 2 - 32);
        assert!((v - 1.0).abs() < 1e-3, "{v}");
        assert!(avg.take_mean().iter().all(|&v| v == 0.0));
    }
}
