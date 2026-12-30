//! Leaf DSP library. Depends on nothing in the app.

pub mod acf;
pub mod astro;
pub mod audio;
pub mod baud;
pub mod carrier;
pub mod chirp;
pub mod constellation;
pub mod cquam;
pub mod crc;
pub mod cyclo;
pub mod cw;
pub mod datasig;
pub mod design;
pub mod dtmf;
pub mod ffsk;
pub mod filter;
pub mod fsk;
pub mod geo;
pub mod ldpc;
pub mod noisefig;
pub mod modulate;
pub mod ncdxf;
pub mod overload;
pub mod packet;
pub mod phone;
pub mod polar;
pub mod psk;
pub mod rds;
pub mod resample;
pub mod rs;
pub mod selcall;
pub mod siggen;
pub mod spectrum;
pub mod stereo;
pub mod sync;
pub mod tempest;
pub mod text;
pub mod tone;
pub mod turbo;
pub mod viterbi;

pub use resample::Resampler;
pub use spectrum::{Combine, PowerAverager, Spectrum, cosine_window, enbw, hann};

use num_complex::{Complex32, Complex64};
use std::f64::consts::TAU;

/// Numerically controlled oscillator used to shift a signal by `-freq` (mix it down to DC).
/// A unit phasor is rotated by one step per sample and renormalised once per block.
#[derive(Clone)]
pub struct Nco {
    phasor: Complex64,
    step: Complex64,
}

impl Nco {
    pub fn new(freq_hz: f64, sample_rate: f64) -> Self {
        Self { phasor: Complex64::new(1.0, 0.0), step: Complex64::from_polar(1.0, -TAU * freq_hz / sample_rate) }
    }

    pub fn set_freq(&mut self, freq_hz: f64, sample_rate: f64) {
        self.step = Complex64::from_polar(1.0, -TAU * freq_hz / sample_rate);
    }

    pub fn mix(&mut self, buf: &mut [Complex32]) {
        for s in buf {
            *s *= Complex32::new(self.phasor.re as f32, self.phasor.im as f32);
            self.phasor *= self.step;
        }
        self.phasor /= self.phasor.norm();
    }
}

/// ln I0(z), the log of the modified Bessel function of order 0.
pub fn ln_i0(z: f64) -> f64 {
    if z < 15.0 {
        let (mut term, mut sum) = (1.0, 1.0);
        for k in 1..60 {
            term *= (z / 2.0) * (z / 2.0) / (k * k) as f64;
            sum += term;
            if term < 1e-12 * sum {
                break;
            }
        }
        sum.ln()
    } else {
        z - 0.5 * (TAU * z).ln() + (1.0 / (8.0 * z)).ln_1p()
    }
}

/// e^(ix) as a single-precision phasor.
pub fn cis(x: f64) -> Complex32 {
    Complex32::new(x.cos() as f32, x.sin() as f32)
}

/// A Zadoff-Chu sequence of length `len` and root `root`: element k is the phasor
/// `exp(-jπ·root·k·(k+1)/len)`, so every element has magnitude 1. LTE's PSS (len 63) and
/// DroneID's reference symbols (len 601) are this sequence with their centre (DC) element
/// dropped by the caller; the correlation/timing that each does with it stays per-decoder,
/// since one works in the frequency domain and the other against a time replica.
pub fn zadoff_chu(root: u32, len: usize) -> Vec<Complex32> {
    (0..len as u64)
        .map(|k| cis(-std::f64::consts::PI * root as f64 * (k * (k + 1)) as f64 / len as f64))
        .collect()
}

/// Root-raised-cosine taps, `sps` samples per symbol, `span` symbols each side, unit DC gain.
pub fn rrc_taps(sps: f32, alpha: f32, span: f32) -> Vec<f32> {
    let half = (span * sps).ceil() as i32;
    let mut taps: Vec<f32> = (-half..=half).map(|i| rrc(i as f32 / sps, alpha)).collect();
    let sum: f32 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps
}

/// Root-raised-cosine impulse response at `t` symbols.
pub fn rrc(t: f32, a: f32) -> f32 {
    if t.abs() < 1e-6 {
        return 1.0 - a + 4.0 * a / std::f32::consts::PI;
    }
    if ((4.0 * a * t).abs() - 1.0).abs() < 1e-4 {
        let x = std::f32::consts::PI / (4.0 * a);
        return a / 2f32.sqrt() * ((1.0 + 2.0 / std::f32::consts::PI) * x.sin() + (1.0 - 2.0 / std::f32::consts::PI) * x.cos());
    }
    ((std::f32::consts::PI * t * (1.0 - a)).sin() + 4.0 * a * t * (std::f32::consts::PI * t * (1.0 + a)).cos())
        / (std::f32::consts::PI * t * (1.0 - (4.0 * a * t).powi(2)))
}

/// Windowed-sinc (Blackman) low-pass taps, cutoff given as a fraction of the sample rate (0..0.5).
pub fn lowpass_taps(num_taps: usize, cutoff: f64) -> Vec<f32> {
    let m = (num_taps - 1) as f64;
    let mut taps: Vec<f64> = (0..num_taps)
        .map(|i| {
            let x = i as f64 - m / 2.0;
            let sinc = if x == 0.0 { 2.0 * cutoff } else { (TAU * cutoff * x).sin() / (std::f64::consts::PI * x) };
            let w = 0.42 - 0.5 * (TAU * i as f64 / m).cos() + 0.08 * (2.0 * TAU * i as f64 / m).cos();
            sinc * w
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps.into_iter().map(|t| t as f32).collect()
}

/// Taps for [`Fir::bandpass`] (or [`filter::FftFilter`]): passband `[low, high]` as fractions of the
/// sample rate; may be one-sided (e.g. 0..0.1 for USB).
pub fn bandpass_taps(num_taps: usize, low: f64, high: f64) -> Vec<Complex32> {
    let center = (low + high) / 2.0;
    let m = (num_taps - 1) as f64 / 2.0;
    lowpass_taps(num_taps, (high - low) / 2.0)
        .into_iter()
        .enumerate()
        .map(|(i, t)| Complex32::from_polar(t, (TAU * center * (i as f64 - m)) as f32))
        .collect()
}

/// Complex-tap FIR filter (complex taps allow one-sided passbands for SSB).
pub struct Fir {
    taps: Vec<Complex32>,
    /// The taps when all are real (low-pass, centred band-pass): half the multiplications.
    real: Option<Vec<f32>>,
    history: Vec<Complex32>,
}

impl Fir {
    pub fn new(taps: Vec<Complex32>) -> Self {
        let real = taps.iter().all(|t| t.im == 0.0).then(|| taps.iter().map(|t| t.re).collect());
        Self { history: vec![Complex32::default(); taps.len() - 1], taps, real }
    }

    /// Low-pass with real taps.
    pub fn lowpass(num_taps: usize, cutoff: f64) -> Self {
        Self::new(lowpass_taps(num_taps, cutoff).into_iter().map(|t| Complex32::new(t, 0.0)).collect())
    }

    /// Passband `[low, high]` as fractions of the sample rate; may be one-sided (e.g. 0..0.1 for USB).
    pub fn bandpass(num_taps: usize, low: f64, high: f64) -> Self {
        Self::new(bandpass_taps(num_taps, low, high))
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        let n = self.taps.len();
        self.history.extend_from_slice(buf);
        for (i, out) in buf.iter_mut().enumerate() {
            let x = &self.history[i..i + n];
            *out = match &self.real {
                Some(real) => x.iter().zip(real.iter().rev()).map(|(s, t)| s * t).sum(),
                None => x.iter().zip(self.taps.iter().rev()).map(|(s, t)| s * t).sum(),
            };
        }
        self.history.drain(..self.history.len() - (n - 1));
    }
}

/// Integer-factor FIR decimator with a low-pass at the output Nyquist.
// shortcut: integer factors only; add a polyphase rational resampler in phase 1.
#[derive(Clone)]
pub struct Decimator {
    taps: Vec<f32>,
    history: Vec<Complex32>,
    factor: usize,
    skip: usize,
}

impl Decimator {
    pub fn new(factor: usize) -> Self {
        assert!(factor >= 1);
        let taps = if factor == 1 { vec![1.0] } else { lowpass_taps(8 * factor + 1, 0.45 / factor as f64) };
        Self { history: vec![Complex32::default(); taps.len() - 1], taps, factor, skip: 0 }
    }

    pub fn factor(&self) -> usize {
        self.factor
    }

    /// Appends decimated samples to `out`.
    pub fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        let n = self.taps.len();
        self.history.extend_from_slice(input);
        let mut i = self.skip;
        while i + n <= self.history.len() {
            let w = &self.history[i..i + n];
            out.push(w.iter().zip(self.taps.iter().rev()).map(|(s, t)| s * t).sum());
            i += self.factor;
        }
        // `i` is where the next output window starts; everything before it is no longer needed.
        let drop = i.min(self.history.len());
        self.skip = i - drop;
        self.history.drain(..drop);
    }
}

/// Impulse noise blanker on IQ: zeroes samples whose power jumps above `threshold`² × the
/// running average power (ignition, power-line clicks), plus a short hold after each pulse.
pub struct NoiseBlanker {
    avg: f32,
    k: f32,
    thresh2: f32,
    hold: u32,
    left: u32,
}

impl NoiseBlanker {
    /// `threshold` is a magnitude ratio (e.g. 5–20); the average tracks over ~10 ms.
    pub fn new(sample_rate: f64, threshold: f32) -> Self {
        Self { avg: 0.0, k: (1.0 / (sample_rate * 0.01)) as f32, thresh2: threshold * threshold, hold: (sample_rate * 20e-6).ceil() as u32, left: 0 }
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        for s in buf {
            let p = s.norm_sqr();
            if self.avg == 0.0 {
                self.avg = p;
            }
            if p > self.thresh2 * self.avg {
                self.left = self.hold;
            }
            if self.left > 0 {
                self.left -= 1;
                *s = Complex32::default();
            } else {
                self.avg += (p - self.avg) * self.k;
            }
        }
    }
}

/// Second noise blanker ("NB2", averaging): a sample whose magnitude jumps above `threshold` × the
/// running average magnitude is replaced by a short running average of the signal itself instead
/// of zero, so the blanked stretch keeps the carrier (gentler on AM and longer pulses).
pub struct NoiseBlanker2 {
    sig: Complex32,
    mag: f32,
    k: f32,
    thresh: f32,
}

impl NoiseBlanker2 {
    /// `threshold` is a magnitude ratio (e.g. 3–20); the magnitude average tracks over ~10 ms.
    pub fn new(sample_rate: f64, threshold: f32) -> Self {
        Self { sig: Complex32::default(), mag: 0.0, k: (1.0 / (sample_rate * 0.01)) as f32, thresh: threshold }
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        for s in buf {
            let m = s.norm();
            if self.mag == 0.0 {
                (self.mag, self.sig) = (m, *s);
            }
            if m > self.thresh * self.mag {
                *s = self.sig;
            } else {
                self.sig = self.sig * 0.75 + *s * 0.25;
                self.mag += (m - self.mag) * self.k;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zadoff_chu_magnitude_and_autocorrelation() {
        // Constant magnitude, and the known case root 1, len 3: 1, e^(-j2π/3), 1.
        let s = zadoff_chu(1, 3);
        assert_eq!(s.len(), 3);
        assert!(s.iter().all(|c| (c.norm() - 1.0).abs() < 1e-5));
        assert!((s[0] - Complex32::new(1.0, 0.0)).norm() < 1e-5);
        assert!((s[2] - Complex32::new(1.0, 0.0)).norm() < 1e-5);
        // A prime-length root coprime to the length has a delta circular autocorrelation:
        // every non-zero cyclic shift sums to ~0.
        let z = zadoff_chu(25, 63);
        for shift in 1..63 {
            let c: Complex32 = (0..63).map(|k| z[k] * z[(k + shift) % 63].conj()).sum();
            assert!(c.norm() < 1e-3, "shift {shift}: {}", c.norm());
        }
    }

    #[test]
    fn nb2_fills_impulses_with_the_signal() {
        let rate = 250_000.0;
        let clean = tone(1000.0, rate, 50_000);
        let mut x = clean.clone();
        for i in (100..x.len()).step_by(5000) {
            x[i..i + 3].iter_mut().for_each(|s| *s += Complex32::new(40.0, 0.0));
        }
        let err = |y: &[Complex32]| y.iter().zip(&clean).map(|(a, b)| (a - b).norm_sqr()).sum::<f32>();
        let before = err(&x);
        NoiseBlanker2::new(rate, 5.0).process(&mut x);
        // Each pulse is replaced by the recent signal, so almost nothing of it is left.
        assert!(err(&x) < 1e-4 * before, "{} -> {}", before, err(&x));
    }

    fn tone(freq: f64, rate: f64, n: usize) -> Vec<Complex32> {
        (0..n).map(|i| Complex32::from_polar(1.0, (TAU * freq * i as f64 / rate) as f32)).collect()
    }

    fn power(x: &[Complex32]) -> f32 {
        x.iter().map(|s| s.norm_sqr()).sum::<f32>() / x.len() as f32
    }

    /// The rotated phasor matches the per-sample sin/cos it replaced, across blocks and a retune.
    #[test]
    fn nco_matches_direct_phase() {
        let rate = 2.4e6;
        let mut nco = Nco::new(123_456.7, rate);
        let (mut phase, mut step) = (0.0f64, -TAU * 123_456.7 / rate);
        let mut worst = 0f32;
        for block in 0..1000 {
            if block == 500 {
                nco.set_freq(-987_654.3, rate);
                step = -TAU * -987_654.3 / rate;
            }
            let mut x = vec![Complex32::new(1.0, 0.0); 1000 + block % 7];
            nco.mix(&mut x);
            for s in x {
                worst = worst.max((s - Complex32::from_polar(1.0, phase as f32)).norm());
                phase = (phase + step) % TAU;
            }
        }
        assert!(worst < 1e-4, "{worst}");
    }

    #[test]
    fn bandpass_is_one_sided() {
        let rate = 48000.0;
        let out_power = |f: f64| {
            let mut x = tone(f, rate, 4800);
            Fir::bandpass(129, 300.0 / rate, 3000.0 / rate).process(&mut x);
            power(&x[200..])
        };
        assert!(out_power(1500.0) > 0.9);
        assert!(out_power(-1500.0) < 1e-3);
    }

    #[test]
    fn nco_shifts_tone_to_dc() {
        let mut x = tone(1000.0, 48000.0, 4800);
        Nco::new(1000.0, 48000.0).mix(&mut x);
        assert!(x.iter().all(|s| (s.re - 1.0).abs() < 1e-3 && s.im.abs() < 1e-3));
    }

    #[test]
    fn decimator_passes_dc_and_rejects_out_of_band() {
        let rate = 1_000_000.0;
        for (freq, want_pass) in [(0.0, true), (10_000.0, true), (300_000.0, false)] {
            let mut d = Decimator::new(10);
            let mut out = Vec::new();
            // Feed in odd-sized chunks to exercise the block boundary handling.
            for chunk in tone(freq, rate, 100_000).chunks(777) {
                d.process(chunk, &mut out);
            }
            assert!((out.len() as i64 - 10_000).abs() <= 10, "len {}", out.len());
            let p = power(&out[100..]);
            assert_eq!(p > 0.9, want_pass, "freq {freq} power {p}");
            if !want_pass {
                assert!(p < 1e-4, "freq {freq} power {p}");
            }
        }
    }

    #[test]
    fn noise_blanker_removes_impulses_only() {
        let rate = 250_000.0;
        let mut x = tone(1000.0, rate, 25_000);
        for i in (5000..25_000).step_by(2500) {
            x[i] = Complex32::new(50.0, 0.0);
        }
        NoiseBlanker::new(rate, 8.0).process(&mut x);
        assert!(x.iter().all(|s| s.norm() < 1.01));
        // Only the pulses and their short hold were blanked.
        assert!(x.iter().filter(|s| s.norm() == 0.0).count() < 8 * 10);
    }
}
