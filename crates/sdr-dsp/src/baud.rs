//! Symbol rate estimators for an unknown digital signal, as SigDigger has them:
//! - **FAC** (fast autocorrelation): with random symbols the autocorrelation is the pulse's own
//!   (a triangle for square pulses, a raised cosine for RRC ones), and its first zero is one symbol
//!   long. The autocorrelation comes from an FFT; the turn a frequency offset adds per lag is taken
//!   out before the zero is found.
//! - **Nonlinear**: |x[n] − x[n−1]|² peaks at each symbol change, so its spectrum has a line at the
//!   symbol rate; the strongest line is found and interpolated between bins.
//!
//! Both average over successive windows, so a longer look gives a steadier estimate.

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BaudMethod {
    Fac,
    Nonlinear,
}

pub struct BaudEstimator {
    method: BaudMethod,
    size: usize,
    rate: f64,
    buf: Vec<Complex32>,
    prev: Complex32,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    avg: Vec<Complex32>,
    windows: usize,
}

impl BaudEstimator {
    /// Estimates over windows of `size` samples (a power of two) at `rate`.
    pub fn new(method: BaudMethod, size: usize, rate: f64) -> Self {
        let size = size.next_power_of_two().max(64);
        let n = if method == BaudMethod::Fac { 2 * size } else { size };
        let mut planner = FftPlanner::new();
        Self {
            method,
            size,
            rate,
            buf: Vec::with_capacity(size),
            prev: Complex32::default(),
            fwd: planner.plan_fft_forward(n),
            inv: planner.plan_fft_inverse(n),
            avg: Vec::new(),
            windows: 0,
        }
    }

    /// Takes samples; returns an estimate (baud, or None when there is no answer) per full window.
    pub fn push(&mut self, x: &[Complex32], mut each: impl FnMut(Option<f64>)) {
        for &s in x {
            self.buf.push(s);
            if self.buf.len() == self.size {
                each(self.window());
                self.buf.clear();
            }
        }
    }

    fn window(&mut self) -> Option<f64> {
        let mut v: Vec<Complex32> = match self.method {
            BaudMethod::Fac => {
                let mut v = self.buf.clone();
                v.resize(2 * self.size, Complex32::default());
                v
            }
            BaudMethod::Nonlinear => {
                let mut prev = self.prev;
                let d: Vec<f32> = self
                    .buf
                    .iter()
                    .map(|&s| {
                        let d = (s - prev).norm_sqr();
                        prev = s;
                        d
                    })
                    .collect();
                self.prev = prev;
                // The mean stays in: bin 0 then measures how strong a line must be to count.
                let w = crate::hann(d.len());
                d.iter().zip(&w).map(|(v, w)| Complex32::new(v * w, 0.0)).collect()
            }
        };
        self.fwd.process(&mut v);
        v.iter_mut().for_each(|z| *z = Complex32::new(z.norm_sqr(), 0.0));
        if self.method == BaudMethod::Fac {
            self.inv.process(&mut v);
            v.truncate(self.size / 2);
            // Unbiased: each lag over the number of products it had; then relative to lag 0.
            let r0 = v[0].re.max(1e-30);
            let n = self.size as f32;
            v.iter_mut().enumerate().for_each(|(t, z)| *z *= n / (n - t as f32) / r0);
        }
        // Running mean over the first 16 windows, an exponential one after.
        self.windows += 1;
        let k = 1.0 / self.windows.min(16) as f32;
        if self.avg.len() != v.len() {
            self.avg = v;
        } else {
            self.avg.iter_mut().zip(&v).for_each(|(a, b)| *a += (b - *a) * k);
        }
        match self.method {
            BaudMethod::Fac => fac(&self.avg, self.rate),
            BaudMethod::Nonlinear => line(&self.avg[..self.size / 2], self.rate, self.size, 30.0),
        }
    }
}

/// The symbol-rate line of any feature sequence `g` at `rate`, over all of it at once: the squared
/// change of the instantaneous frequency (FSK) or of the envelope (OOK) peaks at each symbol change
/// as `|x[n] − x[n−1]|²` does in the nonlinear estimator, so its spectrum has the same line.
pub fn feature_line(g: &[f32], rate: f64) -> Option<f64> {
    if g.len() < 64 {
        return None;
    }
    let size = g.len().next_power_of_two();
    let mean = g.iter().sum::<f32>() / g.len() as f32;
    let w = crate::hann(g.len());
    let mut v: Vec<Complex32> = g.iter().zip(&w).map(|(x, w)| Complex32::new((x - mean) * w, 0.0)).collect();
    v.resize(size, Complex32::default());
    FftPlanner::new().plan_fft_forward(size).process(&mut v);
    let p: Vec<Complex32> = v[..size / 2].iter().map(|z| Complex32::new(z.norm_sqr(), 0.0)).collect();
    // One window, not an average: noise bins scatter (exponentially) about their mean, so a line
    // needs less than the averaged estimator's margin; 15 times the mean is a one-in-a-million bin.
    line(&p, rate, size, 15.0)
}

/// The first zero of the autocorrelation `r` (lag 0 first), with the offset's turn removed.
fn fac(r: &[Complex32], rate: f64) -> Option<f64> {
    let turn = r.get(1)?.arg();
    let g = |t: usize| (r[t] * Complex32::from_polar(1.0, -turn * t as f32)).re;
    let t = (2..r.len()).find(|&t| g(t) <= 0.0)?;
    let (a, b) = (g(t - 1), g(t));
    let lag = (t - 1) as f64 + (a / (a - b)) as f64;
    Some(rate / lag)
}

/// The lowest strong line of a power spectrum (bins 0 to size/2), interpolated between bins, as a
/// frequency, `strength` times the mean bin at least. Square pulses give lines at every multiple of
/// the rate, about equally strong.
fn line(p: &[Complex32], rate: f64, size: usize, strength: f32) -> Option<f64> {
    let p: Vec<f32> = p.iter().map(|z| z.re).collect();
    // Skip what the window leaves around 0 Hz.
    let mut k = (4..p.len() - 1).max_by(|&a, &b| p[a].total_cmp(&p[b]))?;
    let mean = p[4..].iter().sum::<f32>() / (p.len() - 4) as f32;
    // A line is far above the floor and at least 1 % of the mean in amplitude.
    let strong = |v: f32| v > strength * mean && v > 1e-4 * p[0];
    if !strong(p[k]) {
        return None;
    }
    let top = p[k];
    for d in (2..=8).rev() {
        let sub = (k as f64 / d as f64).round() as usize;
        let best = (sub.saturating_sub(1).max(4)..=sub + 1).max_by(|&a, &b| p[a].total_cmp(&p[b]));
        if let Some(b) = best.filter(|&b| b < k && strong(p[b]) && p[b] > 0.1 * top) {
            k = b;
            break;
        }
    }
    let (a, b, c) = (p[k - 1].max(1e-30).ln(), p[k].max(1e-30).ln(), p[k + 1].max(1e-30).ln());
    let d = 0.5 * (a - c) / (a - 2.0 * b + c);
    Some((k as f64 + d as f64) * rate / size as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tests::qpsk;

    fn estimate(method: BaudMethod, x: &[Complex32], size: usize, rate: f64) -> Option<f64> {
        let mut e = BaudEstimator::new(method, size, rate);
        let mut last = None;
        e.push(x, |b| last = b);
        last
    }

    /// RRC-shaped QPSK, 8 samples a symbol, 300 Hz off at 48 kHz, with noise: both within 1 %.
    #[test]
    fn baud_within_one_percent() {
        let rate = 48_000.0;
        let (_, x) = qpsk(40_000, 8, 300.0 / 48_000.0, 0.3, 0.05);
        for m in [BaudMethod::Fac, BaudMethod::Nonlinear] {
            let b = estimate(m, &x, 32_768, rate).unwrap();
            assert!((b / 6000.0 - 1.0).abs() < 0.01, "{m:?}: {b:.1} Bd");
        }
    }

    /// Square pulses (BPSK held for 10 samples): FAC's best case, and the nonlinear line too.
    #[test]
    fn square_pulses() {
        let mut r = crate::sync::tests::rng(7);
        let syms: Vec<f32> = (0..20_000).map(|_| if r() & 1 == 0 { 1.0 } else { -1.0 }).collect();
        let x: Vec<Complex32> = (0..200_000).map(|i| Complex32::new(syms[i / 10], 0.0)).collect();
        for m in [BaudMethod::Fac, BaudMethod::Nonlinear] {
            let b = estimate(m, &x, 16_384, 48_000.0).unwrap();
            assert!((b / 4800.0 - 1.0).abs() < 0.01, "{m:?}: {b:.1} Bd");
        }
    }

    /// Frequency steps at 1200 Bd: the line of the squared frequency change.
    #[test]
    fn feature_line_finds_the_rate() {
        let mut r = crate::sync::tests::rng(5);
        let f: Vec<f32> = (0..2_000).flat_map(|_| std::iter::repeat_n(if r() & 1 == 0 { 1.0 } else { -1.0 }, 40)).collect();
        // Band-limited as a receiver's discriminator gives it: steps over a few samples.
        let f: Vec<f32> = f.windows(8).map(|w| w.iter().sum::<f32>() / 8.0).collect();
        let g: Vec<f32> = f.windows(2).map(|w| (w[1] - w[0]).powi(2)).collect();
        let b = feature_line(&g, 48_000.0).unwrap();
        assert!((b / 1200.0 - 1.0).abs() < 0.01, "{b}");
        assert_eq!(feature_line(&vec![1.0; 4096], 48_000.0), None);
    }

    /// A plain carrier has no symbol rate.
    #[test]
    fn carrier_gives_none() {
        let x: Vec<Complex32> = (0..65_536).map(|i| Complex32::from_polar(1.0, i as f32 * 0.01)).collect();
        assert_eq!(estimate(BaudMethod::Nonlinear, &x, 16_384, 48_000.0), None);
        assert_eq!(estimate(BaudMethod::Fac, &x, 16_384, 48_000.0), None);
    }
}
