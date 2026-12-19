//! Cross-ambiguity function by the batch method: per batch of `batch` samples, an FFT
//! cross-correlation gives every delay at once; an FFT across batches gives Doppler.

use rustfft::FftPlanner;
use sdr_core::Complex32;

/// Delay-Doppler power map. `power[d * dopplers + k]`: delay `d` samples, Doppler bin `k`, where
/// bin `dopplers / 2` is 0 Hz.
#[derive(Debug, Clone)]
pub struct Map {
    pub delays: usize,
    pub dopplers: usize,
    /// Hz per Doppler bin (= 1 / CPI length).
    pub doppler_step: f64,
    pub power: Vec<f32>,
}

impl Map {
    pub fn at(&self, delay: usize, doppler: usize) -> f32 {
        self.power[delay * self.dopplers + doppler]
    }
    pub fn doppler_hz(&self, bin: f64) -> f64 {
        (bin - (self.dopplers / 2) as f64) * self.doppler_step
    }

    /// The peak at bin `k` to a fraction of a bin: a parabola through it and its neighbours (in
    /// dB), so a speed moves smoothly instead of jumping a whole bin.
    pub fn peak_bin(&self, delay: usize, k: usize) -> f64 {
        if k == 0 || k + 1 >= self.dopplers {
            return k as f64;
        }
        let db = |k| 10.0 * (self.at(delay, k).max(1e-30) as f64).log10();
        let (a, b, c) = (db(k - 1), db(k), db(k + 1));
        let den = a - 2.0 * b + c;
        if den >= 0.0 {
            return k as f64;
        }
        k as f64 + (0.5 * (a - c) / den).clamp(-0.5, 0.5)
    }
}

#[cfg(test)]
mod peak_tests {
    use super::*;

    #[test]
    fn a_peak_between_bins_is_placed_between_them() {
        // Equal neighbours: on the bin; a stronger right neighbour: right of it.
        let m = |p: Vec<f32>| Map { delays: 1, dopplers: p.len(), doppler_step: 1.0, power: p };
        assert_eq!(m(vec![1.0, 10.0, 100.0, 10.0, 1.0]).peak_bin(0, 2), 2.0);
        let f = m(vec![1.0, 10.0, 100.0, 50.0, 1.0]).peak_bin(0, 2);
        assert!(f > 2.1 && f < 2.5, "{f}");
    }
}

/// Map over delays `0..delays` samples. Doppler span is ±fs/(2·batch), resolution fs/(batch·batches)
/// with `batches = n / batch`. A Hann window across batches keeps Doppler sidelobes low.
pub fn caf(
    reference: &[Complex32],
    surveillance: &[Complex32],
    fs: f64,
    batch: usize,
    delays: usize,
) -> Map {
    let n = reference.len().min(surveillance.len());
    let batches = n / batch.max(1);
    let size = (batch + delays).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let (fwd, inv) = (
        planner.plan_fft_forward(size),
        planner.plan_fft_inverse(size),
    );
    let dop = planner.plan_fft_forward(batches.max(1));
    // cols[d * batches + b] = Σ_n s[bL + n + d] · r*[bL + n]
    let mut cols = vec![Complex32::default(); delays * batches];
    let (mut r, mut s) = (
        vec![Complex32::default(); size],
        vec![Complex32::default(); size],
    );
    for b in 0..batches {
        let at = b * batch;
        r.fill(Complex32::default());
        s.fill(Complex32::default());
        r[..batch].copy_from_slice(&reference[at..at + batch]);
        let end = (at + batch + delays).min(n);
        s[..end - at].copy_from_slice(&surveillance[at..end]);
        fwd.process(&mut r);
        fwd.process(&mut s);
        for (si, ri) in s.iter_mut().zip(&r) {
            *si *= ri.conj();
        }
        inv.process(&mut s);
        let w = 0.5 - 0.5 * (std::f32::consts::TAU * (b as f32 + 0.5) / batches as f32).cos();
        for d in 0..delays {
            cols[d * batches + b] = s[d] * (w / size as f32);
        }
    }
    let mut power = vec![0f32; delays * batches];
    for d in 0..delays {
        let row = &mut cols[d * batches..(d + 1) * batches];
        dop.process(row);
        for k in 0..batches {
            // fftshift: 0 Hz to the middle
            power[d * batches + k] = row[(k + batches - batches / 2) % batches].norm_sqr();
        }
    }
    Map {
        delays,
        dopplers: batches,
        doppler_step: fs / (batch * batches.max(1)) as f64,
        power,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eca;
    use crate::synth::scene;

    #[test]
    fn caf_peak_at_injected_delay_and_doppler() {
        let (fs, batch, batches) = (1e6, 1000, 128);
        let step = fs / (batch * batches) as f64; // 7.8125 Hz
        let (x, s) = scene(batch * batches, fs, 37, 4.0 * step, 3);
        let e = eca(&x, &s, 16);
        let m = caf(&x, &e, fs, batch, 64);
        let (i, _) = m
            .power
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        let (d, k) = (i / m.dopplers, i % m.dopplers);
        assert_eq!(d, 37);
        assert_eq!(m.doppler_hz(k as f64), 4.0 * step);
        // Before ECA the direct path at (0, 0 Hz) dominates the map.
        let raw = caf(&x, &s, fs, batch, 64);
        let zero = raw.dopplers / 2;
        let db = 10.0 * (raw.at(0, zero) / m.at(0, zero)).log10();
        eprintln!("CAF zero cell before/after ECA: {db:.1} dB");
        assert!(db > 30.0);
    }
}
