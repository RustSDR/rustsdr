//! A carrier-frequency tracker for satellite Doppler: once per block (0.5 to 1 s) the received
//! frequency of a carrier and its SNR, to a fraction of a Hz.
//!
//! Each block is mixed down by the predicted frequency and its drift (the last two measurements),
//! so a Doppler sweep of tens of Hz per second stays one sharp line and the measurement holds at
//! the block's middle. Then:
//! - [`Mode::Line`]`(n)`: xⁿ turns a suppressed-carrier signal into a line at n times its carrier
//!   (n = 2 for BPSK, 4 for QPSK; 1 for a plain carrier or CW). A Hann-windowed FFT, padded four
//!   times, finds the line; a parabola through the log power of the three top bins places it
//!   between bins. SNR: the line over the mean noise bin (the median of the search band over ln 2),
//!   so in about 1.5/T Hz.
//! - [`Mode::Fm`]: the mean instantaneous frequency (an FM discriminator averaged over the block),
//!   for FM signals whose carrier line comes and goes with the modulation (NOAA APT, FM voice and
//!   packet). SNR from the second and fourth moments of the envelope (FM keeps it constant), in the
//!   search band.
//!
//! Before measuring, the mixed signal is averaged down (boxcar) to about 2.5 n times the search
//! half-width, so a radio's full rate costs little.

use crate::{cyclo, hann};
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::{LN_2, TAU};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The line of xⁿ.
    Line(u32),
    /// The mean of an FM discriminator.
    Fm,
}

/// One block's result: its middle (seconds after the first sample), the carrier (Hz from the
/// channel centre) and SNR (dB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measurement {
    pub t_s: f64,
    pub hz: f64,
    pub snr_db: f32,
}

pub struct CarrierTracker {
    mode: Mode,
    rate: f64,
    /// Input samples per averaged sample.
    dec: usize,
    /// Averaged samples per block.
    block: usize,
    span_hz: f64,
    /// A measurement at least this good moves the prediction.
    track_snr_db: f32,
    fft: Option<Arc<dyn Fft<f32>>>,
    window: Vec<f32>,
    acc: Complex32,
    acc_n: usize,
    buf: Vec<Complex32>,
    n_in: u64,
    /// The current block's middle (s) and the frequency predicted there.
    tc: f64,
    f_pred: f64,
    /// The last good measurement (time, Hz) and the drift (Hz/s).
    last: Option<(f64, f64)>,
    drift: f64,
}

impl CarrierTracker {
    /// `rate`: input samples/s; `block_s`: seconds per measurement; `span_hz`: how far either side
    /// of the channel centre the carrier may be (for FM: the signal's half-width plus the Doppler).
    pub fn new(rate: f64, mode: Mode, block_s: f64, span_hz: f64) -> Self {
        let n = match mode {
            Mode::Line(n) => n.max(1),
            Mode::Fm => 1,
        };
        let dec = ((rate / (2.5 * n as f64 * span_hz)).floor() as usize).max(1);
        let block = ((block_s * rate / dec as f64).round() as usize).max(16);
        let (fft, window) = match mode {
            Mode::Line(_) => (Some(FftPlanner::new().plan_fft_forward((4 * block).next_power_of_two())), hann(block)),
            Mode::Fm => (None, Vec::new()),
        };
        let mut t = Self {
            mode,
            rate,
            dec,
            block,
            span_hz,
            track_snr_db: match mode {
                Mode::Line(_) => 15.0,
                Mode::Fm => 6.0,
            },
            fft,
            window,
            acc: Complex32::default(),
            acc_n: 0,
            buf: Vec::with_capacity(block),
            n_in: 0,
            tc: 0.0,
            f_pred: 0.0,
            last: None,
            drift: 0.0,
        };
        t.next_block();
        t
    }

    /// SNR a measurement needs to be trusted (and to steer the tracker): about where noise alone
    /// stops making lines (Line) or the discriminator stops clicking (FM).
    pub fn min_snr_db(&self) -> f32 {
        self.track_snr_db
    }

    pub fn push(&mut self, iq: &[Complex32]) -> Vec<Measurement> {
        let mut out = Vec::new();
        for &z in iq {
            let t = self.n_in as f64 / self.rate - self.tc;
            self.n_in += 1;
            let ph = (TAU * (self.f_pred * t + 0.5 * self.drift * t * t)).rem_euclid(TAU);
            let m = z * Complex32::from_polar(1.0, -ph as f32);
            self.acc += match self.mode {
                Mode::Line(n) if n > 1 => cyclo::power(m, n),
                _ => m,
            };
            self.acc_n += 1;
            if self.acc_n == self.dec {
                self.buf.push(self.acc / self.dec as f32);
                (self.acc, self.acc_n) = (Complex32::default(), 0);
                if self.buf.len() == self.block {
                    out.push(self.measure());
                    self.buf.clear();
                    self.next_block();
                }
            }
        }
        out
    }

    fn next_block(&mut self) {
        self.tc = (self.n_in as f64 + (self.block * self.dec) as f64 / 2.0) / self.rate;
        self.f_pred = match self.last {
            // A prediction run off the band (a lost carrier) starts over from the centre.
            Some((t, f)) if (f + self.drift * (self.tc - t)).abs() <= self.span_hz && self.tc - t < 30.0 => f + self.drift * (self.tc - t),
            _ => {
                (self.last, self.drift) = (None, 0.0);
                0.0
            }
        };
    }

    fn measure(&mut self) -> Measurement {
        let r = self.rate / self.dec as f64;
        let (resid, snr_db) = match (self.mode, &self.fft) {
            (Mode::Line(n), Some(fft)) => {
                let n = n.max(1) as f64;
                let size = fft.len();
                let mut x = vec![Complex32::default(); size];
                for (i, (z, w)) in self.buf.iter().zip(&self.window).enumerate() {
                    x[i] = z * *w;
                }
                fft.process(&mut x);
                let p = |k: i64| x[k.rem_euclid(size as i64) as usize].norm_sqr().max(1e-30);
                let half = ((n * self.span_hz / r * size as f64) as i64).min(size as i64 / 2 - 2);
                let k = (-half..=half).max_by(|&a, &b| p(a).total_cmp(&p(b))).unwrap_or(0);
                let (a, b, c) = (p(k - 1).ln(), p(k).ln(), p(k + 1).ln());
                let d = 0.5 * (a - c) / (a - 2.0 * b + c);
                let d = if d.is_finite() { d.clamp(-0.5, 0.5) } else { 0.0 };
                let mut band: Vec<f32> = (-half..=half).map(p).collect();
                band.sort_by(f32::total_cmp);
                let noise = band[band.len() / 2] as f64 / LN_2;
                ((k as f64 + d as f64) * r / size as f64 / n, (10.0 * (p(k) as f64 / noise).log10()) as f32)
            }
            _ => {
                let mean_step = self.buf.windows(2).map(|w| (w[1] * w[0].conj()).arg() as f64).sum::<f64>() / (self.block - 1) as f64;
                let m2 = self.buf.iter().map(|z| z.norm_sqr() as f64).sum::<f64>() / self.block as f64;
                let m4 = self.buf.iter().map(|z| (z.norm_sqr() as f64).powi(2)).sum::<f64>() / self.block as f64;
                let s = (2.0 * m2 * m2 - m4).max(0.0).sqrt();
                (mean_step * r / TAU, (10.0 * (s / (m2 - s).max(1e-30 * m2)).log10()).max(-30.0) as f32)
            }
        };
        let m = Measurement { t_s: self.tc, hz: self.f_pred + resid, snr_db };
        if snr_db >= self.track_snr_db {
            if let Some((t, f)) = self.last
                && m.t_s - t < 5.0
            {
                self.drift = (m.hz - f) / (m.t_s - t);
            }
            self.last = Some((m.t_s, m.hz));
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gaussian noise (xorshift and Box-Muller), complex, power `p` per sample.
    pub(crate) fn noise(seed: u32, p: f32) -> impl FnMut() -> Complex32 {
        let mut x = seed.max(1);
        let mut u = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 + 1.0) / (u32::MAX as f32 + 2.0)
        };
        let s = (p / 2.0).sqrt();
        move || {
            let (a, b) = (u(), u());
            let r = (-2.0 * a.ln()).sqrt() * s;
            Complex32::from_polar(r, std::f32::consts::TAU * b)
        }
    }

    /// A Doppler curve like a low pass at VHF: ±3 kHz, 30 Hz/s at the middle; its frequency and phase.
    fn sweep(t: f64) -> (f64, f64) {
        let (a, b, u) = (3000.0, 100.0, t - 30.0);
        (-a * u / (u * u + b * b).sqrt(), -a * (u * u + b * b).sqrt())
    }

    /// Runs `sig(t)` (amplitude 1) at 10 dB over the noise in the sampled band for 60 s.
    fn run(mode: Mode, sig: impl Fn(f64, usize) -> Complex32, rate: f64) -> Vec<Measurement> {
        let mut tr = CarrierTracker::new(rate, mode, 1.0, 5000.0);
        let mut n = noise(7, 0.1);
        let iq: Vec<Complex32> = (0..(60.0 * rate) as usize).map(|i| sig(i as f64 / rate, i) + n()).collect();
        iq.chunks(4096).flat_map(|c| tr.push(c)).collect()
    }

    #[test]
    fn follows_a_doppler_sweep_within_a_hertz() {
        let rate = 20_000.0;
        let ms = run(Mode::Line(1), |t, _| crate::cis(TAU * sweep(t).1), rate);
        assert_eq!(ms.len(), 60);
        for m in &ms[2..] {
            let err = m.hz - sweep(m.t_s).0;
            assert!(err.abs() < 1.0 && m.snr_db > 30.0, "{m:?} err {err}");
        }
    }

    #[test]
    fn qpsk_through_the_fourth_power_and_fm_through_the_discriminator() {
        let rate = 50_000.0;
        // QPSK at 2 ksym/s with random symbols: no carrier of its own.
        let syms: Vec<u32> = { let mut x = 5u32; (0..200_000).map(|_| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x % 4 }).collect() };
        let ms = run(Mode::Line(4), |t, i| crate::cis(TAU * sweep(t).1 + std::f64::consts::FRAC_PI_2 * syms[i * 2000 / rate as usize] as f64 + 0.3), rate);
        for m in &ms[2..] {
            assert!((m.hz - sweep(m.t_s).0).abs() < 1.0, "{m:?}");
        }
        // FM: a 2400 Hz tone at ±8 kHz deviation (the line at the carrier fades with the tone).
        let mut tr = CarrierTracker::new(rate, Mode::Fm, 1.0, 12_000.0);
        let mut n = noise(9, 0.1);
        let iq: Vec<Complex32> = (0..(60.0 * rate) as usize)
            .map(|i| {
                let t = i as f64 / rate;
                crate::cis(TAU * sweep(t).1 - 8000.0 / 2400.0 * (TAU * 2400.0 * t).cos()) + n()
            })
            .collect();
        let ms: Vec<Measurement> = iq.chunks(4096).flat_map(|c| tr.push(c)).collect();
        for m in &ms[4..] {
            assert!((m.hz - sweep(m.t_s).0).abs() < 1.0 && m.snr_db > tr.min_snr_db(), "{m:?}");
        }
    }

    #[test]
    fn noise_alone_is_not_trusted() {
        let mut tr = CarrierTracker::new(20_000.0, Mode::Line(1), 1.0, 5000.0);
        let mut n = noise(3, 1.0);
        let iq: Vec<Complex32> = (0..200_000).map(|_| n()).collect();
        let ms = tr.push(&iq);
        assert_eq!(ms.len(), 10);
        assert!(ms.iter().all(|m| m.snr_db < tr.min_snr_db()), "{ms:?}");
        let mut fm = CarrierTracker::new(50_000.0, Mode::Fm, 1.0, 12_000.0);
        assert!(fm.push(&(0..200_000).map(|_| n()).collect::<Vec<_>>()).iter().all(|m| m.snr_db < fm.min_snr_db()));
    }
}
