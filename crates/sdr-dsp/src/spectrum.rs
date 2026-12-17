//! FFT power spectrum for the spectrum display and waterfall.

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;

pub struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    avg: Vec<f32>,
    /// Emit one frame every `interval` input samples.
    interval: usize,
    counter: usize,
    /// Exponential averaging factor (1.0 = no averaging).
    pub alpha: f32,
}

impl Spectrum {
    pub fn new(size: usize, interval: usize) -> Self {
        let m = (size - 1) as f64;
        // 4-term Blackman-Harris window.
        let window: Vec<f32> = (0..size)
            .map(|i| {
                let x = TAU * i as f64 / m;
                (0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos()) as f32
            })
            .collect();
        let gain: f32 = window.iter().sum();
        let window = window.into_iter().map(|w| w / gain).collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(size),
            window,
            buf: Vec::with_capacity(size),
            avg: Vec::new(),
            interval: interval.max(size),
            counter: 0,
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
            // Collect the first `n` samples of each `interval`, skip the rest.
            if self.counter < n {
                self.buf.push(s * self.window[self.counter]);
            }
            self.counter += 1;
            if self.counter == n {
                self.fft.process(&mut self.buf);
                // Negative frequencies first, straight into the average (no division or copy per bin).
                let (pos, neg) = self.buf.split_at(n / 2);
                let db = neg.iter().chain(pos).map(|z| z.norm_sqr().max(1e-20).log10() * 10.0);
                if self.avg.len() != n {
                    self.avg = db.collect();
                } else {
                    self.avg.iter_mut().zip(db).for_each(|(a, d)| *a += self.alpha * (d - *a));
                }
                self.buf.clear();
                frame_ready = true;
            }
            if self.counter >= self.interval {
                self.counter = 0;
            }
        }
        frame_ready.then(|| self.avg.clone())
    }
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
