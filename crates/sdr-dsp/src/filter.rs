//! Complex AGC, IQ balance, Hilbert transform and an FFT (overlap-save) filter for long tap sets.
//!
//! Ported from rustradio `src/agc.rs`, `src/iq_balance.rs`, `src/fir.rs` (`hilbert`) and
//! `src/fft_filter.rs` (MIT, © Thomas Habets). The IQ balance adds a Gram-Schmidt gain and phase
//! correction to rustradio's DC removal, the AGC steps its gain in proportion to itself (so it
//! settles as fast at any level), and the FFT filter uses overlap-save where rustradio adds.

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// AGC on complex samples: the gain falls at `attack` and rises at `decay` (per sample, per unit
/// of level error) until the magnitude sits at `reference`.
pub struct ComplexAgc {
    attack: f32,
    decay: f32,
    reference: f32,
    gain: f32,
}

impl ComplexAgc {
    pub fn new(attack: f32, decay: f32, reference: f32) -> Self {
        Self { attack, decay, reference, gain: 0.0 }
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        if self.gain == 0.0 {
            // Start from the first block's level, so a weak signal does not take ages to come up.
            let rms = (buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len().max(1) as f32).sqrt();
            if rms == 0.0 {
                return;
            }
            self.gain = self.reference / rms;
        }
        for s in buf {
            *s *= self.gain;
            let err = s.norm() - self.reference;
            let rate = if err > 0.0 { self.attack } else { self.decay };
            // Capped so long silence cannot wind the gain up without limit.
            self.gain = (self.gain - err * rate * self.gain).clamp(0.0, 1e6);
        }
    }
}

/// Feed-forward AGC (RustSDR's own): each sample scaled by `reference` over the largest magnitude
/// in the `n` samples from it on, so the output never overshoots, even at a sudden jump. The output
/// is `n − 1` samples late; a running maximum keeps it one comparison a sample on average.
pub struct FeedForwardAgc {
    n: usize,
    reference: f32,
    hist: std::collections::VecDeque<Complex32>,
    /// (sample number, magnitude), magnitudes falling: the front is the window's maximum.
    peaks: std::collections::VecDeque<(u64, f32)>,
    count: u64,
}

impl FeedForwardAgc {
    pub fn new(n: usize, reference: f32) -> Self {
        let n = n.max(1);
        // Start with n − 1 zeros, so each input gives one output.
        let hist = std::iter::repeat_n(Complex32::default(), n - 1).collect();
        Self { n, reference, hist, peaks: Default::default(), count: n as u64 - 1 }
    }

    pub fn process(&mut self, x: &[Complex32], out: &mut Vec<Complex32>) {
        for &s in x {
            let m = s.norm();
            while self.peaks.back().is_some_and(|p| p.1 <= m) {
                self.peaks.pop_back();
            }
            self.peaks.push_back((self.count, m));
            self.hist.push_back(s);
            self.count += 1;
            // The window is the oldest held sample and the n − 1 after it.
            let first = self.count - self.n as u64;
            while self.peaks.front().is_some_and(|p| p.0 < first) {
                self.peaks.pop_front();
            }
            let peak = self.peaks.front().map_or(0.0, |p| p.1);
            let y = self.hist.pop_front().unwrap_or_default();
            out.push(if peak > 1e-20 { y * (self.reference / peak) } else { y });
        }
    }
}

/// Removes the DC offset and the gain and phase mismatch between I and Q, which show as a spike
/// at the centre and a mirror image of every signal. Averages over about `tau` samples.
pub struct IqBalance {
    alpha: f32,
    mean: Complex32,
    ii: f32,
    qq: f32,
    iq: f32,
}

impl IqBalance {
    pub fn new(tau: f32) -> Self {
        Self { alpha: 1.0 - (-1.0 / tau.max(1.0)).exp(), mean: Complex32::default(), ii: 1.0, qq: 1.0, iq: 0.0 }
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        let a = self.alpha;
        for s in buf {
            self.mean += (*s - self.mean) * a;
            let x = *s - self.mean;
            self.ii += (x.re * x.re - self.ii) * a;
            self.qq += (x.im * x.im - self.qq) * a;
            self.iq += (x.re * x.im - self.iq) * a;
            // Gram-Schmidt: take out the part of Q that follows I, then scale Q to I's power.
            let c = self.iq / self.ii.max(1e-20);
            let q = x.im - c * x.re;
            let scale = (self.ii / (self.qq - c * self.iq).max(1e-20)).sqrt();
            *s = Complex32::new(x.re, q * scale);
        }
    }
}

/// Real signal to its analytic (complex) form: the input delayed by half the filter as I, its
/// Hilbert transform as Q, so a tone at +f comes out at +f only.
pub struct Hilbert {
    /// Taps reversed, oldest sample first.
    taps: Vec<f32>,
    hist: Vec<f32>,
}

impl Hilbert {
    /// `ntaps` is made odd and at least 3; Hamming window.
    pub fn new(ntaps: usize) -> Self {
        let n = ntaps.max(3) | 1;
        let mid = (n - 1) / 2;
        let w = |i: usize| 0.54 - 0.46 * (std::f32::consts::TAU * i as f32 / (n - 1) as f32).cos();
        let mut taps = vec![0.0; n];
        let mut gain = 0.0f32;
        for i in (1..=mid).step_by(2) {
            let x = 1.0 / i as f32;
            taps[mid + i] = x * w(mid + i);
            taps[mid - i] = -x * w(mid - i);
            gain = taps[mid + i] - gain;
        }
        // Unit gain at a quarter of the sample rate.
        let g = 1.0 / (2.0 * gain.abs());
        taps.iter_mut().for_each(|t| *t *= g);
        taps.reverse();
        Self { taps, hist: vec![0.0; n - 1] }
    }

    pub fn process(&mut self, x: &[f32], out: &mut Vec<Complex32>) {
        let n = self.taps.len();
        self.hist.extend_from_slice(x);
        out.extend(self.hist.windows(n).map(|w| {
            Complex32::new(w[n / 2], w.iter().zip(&self.taps).map(|(a, b)| a * b).sum())
        }));
        self.hist.drain(..self.hist.len() - (n - 1));
    }
}

/// FIR filter by fast convolution (overlap-save): the same output as `Fir` for the same taps, at a
/// cost that hardly grows with the tap count. Output comes in blocks, so it lags its input by up
/// to one FFT.
pub struct FftFilter {
    taps: usize,
    /// The taps' spectrum, scaled by 1/N for the unscaled inverse FFT.
    h: Vec<Complex32>,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex32>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl FftFilter {
    pub fn new(taps: &[Complex32]) -> Self {
        let m = taps.len().max(1);
        let n = (2 * m).next_power_of_two().max(64);
        let mut planner = FftPlanner::new();
        let (fft, ifft) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let mut h = taps.to_vec();
        h.resize(n, Complex32::default());
        fft.process(&mut h);
        h.iter_mut().for_each(|v| *v /= n as f32);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len().max(ifft.get_inplace_scratch_len())];
        Self { taps: m, h, fft, ifft, buf: vec![Complex32::default(); m - 1], work: Vec::new(), scratch }
    }

    pub fn process(&mut self, x: &[Complex32], out: &mut Vec<Complex32>) {
        let n = self.h.len();
        self.buf.extend_from_slice(x);
        while self.buf.len() >= n {
            self.work.clear();
            self.work.extend_from_slice(&self.buf[..n]);
            self.fft.process_with_scratch(&mut self.work, &mut self.scratch);
            self.work.iter_mut().zip(&self.h).for_each(|(a, b)| *a *= b);
            self.ifft.process_with_scratch(&mut self.work, &mut self.scratch);
            // The first taps − 1 outputs wrapped around; the rest are the linear convolution.
            out.extend_from_slice(&self.work[self.taps - 1..]);
            self.buf.drain(..n - (self.taps - 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fir;
    use crate::sync::tests::rng;
    use std::f32::consts::TAU;

    fn tone(f: f32, n: usize) -> Vec<Complex32> {
        (0..n).map(|i| Complex32::from_polar(1.0, TAU * f * i as f32)).collect()
    }

    /// Power of `x` at `f` cycles per sample.
    fn at(x: &[Complex32], f: f32) -> f32 {
        let s: Complex32 = x.iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, -TAU * f * i as f32)).sum();
        (s / x.len() as f32).norm_sqr()
    }

    #[test]
    fn complex_agc_settles_on_the_reference() {
        let mut x: Vec<Complex32> = tone(0.01, 20_000).iter().enumerate().map(|(i, s)| s * if i < 10_000 { 0.001 } else { 0.05 }).collect();
        let mut agc = ComplexAgc::new(1e-2, 1e-3, 1.0);
        agc.process(&mut x);
        for range in [8000..10_000, 18_000..20_000] {
            assert!(x[range.clone()].iter().all(|s| (s.norm() - 1.0).abs() < 0.02), "{range:?}");
        }
    }

    /// A tone jumping from 0.01 to 5: no sample over the reference, and the steady parts right on it.
    #[test]
    fn feed_forward_agc_never_overshoots() {
        let x: Vec<Complex32> = tone(0.01, 4000).iter().enumerate().map(|(i, s)| s * if i < 2000 { 0.01 } else { 5.0 }).collect();
        let mut out = Vec::new();
        let mut agc = FeedForwardAgc::new(100, 0.8);
        for c in x.chunks(333) {
            agc.process(c, &mut out);
        }
        assert_eq!(out.len(), 4000);
        assert!(out.iter().all(|s| s.norm() <= 0.8 + 1e-5));
        // n − 1 = 99 samples late: input 2000 comes out at 2099.
        assert!(out[200..1990].iter().chain(&out[2099..]).all(|s| (s.norm() - 0.8).abs() < 1e-4));
        assert!(out[2000..2098].iter().all(|s| s.norm() < 0.01));
    }

    #[test]
    fn iq_balance_removes_dc_and_the_mirror_image() {
        let f = 0.05;
        let mut x: Vec<Complex32> = (0..40_000)
            .map(|i| {
                let p = TAU * f * i as f32;
                Complex32::new(p.cos() + 0.2, 1.3 * (p + 0.2).sin() - 0.1)
            })
            .collect();
        let before = at(&x[30_000..], -f) / at(&x[30_000..], f);
        IqBalance::new(2000.0).process(&mut x);
        let after = at(&x[30_000..], -f) / at(&x[30_000..], f);
        assert!(before > 1e-2, "{before}");
        assert!(after < 1e-4, "image {after}");
        assert!(at(&x[30_000..], 0.0) < 1e-4);
    }

    #[test]
    fn hilbert_turns_a_cosine_into_one_positive_tone() {
        let f = 0.1;
        let x: Vec<f32> = (0..4000).map(|i| (TAU * f * i as f32).cos()).collect();
        let mut out = Vec::new();
        let mut h = Hilbert::new(65);
        for c in x.chunks(100) {
            h.process(c, &mut out);
        }
        assert_eq!(out.len(), 4000);
        let y = &out[200..];
        assert!((at(y, f) - 1.0).abs() < 0.02, "{}", at(y, f));
        assert!(at(y, -f) < 1e-3, "{}", at(y, -f));
    }

    #[test]
    fn fft_filter_matches_the_direct_fir() {
        let mut r = rng(9);
        let mut u = move || r() as f32 / u32::MAX as f32 - 0.5;
        let x: Vec<Complex32> = (0..20_000).map(|_| Complex32::new(u(), u())).collect();
        // Real taps (the direct filter's real path) and one-sided complex ones.
        let real: Vec<Complex32> = crate::lowpass_taps(301, 0.05).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
        for taps in [real, crate::bandpass_taps(241, 0.0, 0.1)] {
            let mut want = x.clone();
            Fir::new(taps.clone()).process(&mut want);
            let mut f = FftFilter::new(&taps);
            let mut got = Vec::new();
            for c in x.chunks(777) {
                f.process(c, &mut got);
            }
            assert!(got.len() > 19_000, "{}", got.len());
            let err = got.iter().zip(&want).map(|(a, b)| (a - b).norm()).fold(0.0, f32::max);
            assert!(err < 1e-4, "{err}");
        }
    }
}
