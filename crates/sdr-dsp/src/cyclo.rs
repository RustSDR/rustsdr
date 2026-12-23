//! Spectral lines of an unknown digital signal, as SigDigger's spectrum sources show them:
//! - **Power spectra**: xⁿ (the phase times n, the magnitude kept) turns M-PSK into a carrier at n
//!   times its offset when M divides n. The lowest n of 2, 4 and 8 with a line gives the order, the
//!   line over n the carrier offset; a line in x itself means a carrier (AM, OOK, FSK tones), not PSK.
//! - **Cyclostationary spectrum**: x[k]·x*[k − lag] has lines at the signal's cycle frequencies, the
//!   multiples of its symbol rate; a carrier offset only turns it by a constant, so it does not move them.
//!
//! A line is a bin far above the bins next to it, so a wide hump (the signal's own spectrum) is not one.

use crate::{PowerAverager, hann};
use num_complex::Complex32;

/// How far (dB) a bin must stand above its neighbours to count as a line.
pub const LINE_DB: f32 = 12.0;

/// A spectral line: where (Hz from 0) and how far above its neighbours (dB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub hz: f64,
    pub db: f32,
}

/// x to the power n with its magnitude kept.
pub fn power(z: Complex32, n: u32) -> Complex32 {
    Complex32::from_polar(z.norm(), z.arg() * n as f32)
}

/// An FFT size for `len` samples: about 8 windows, 256 to 8192 points.
pub fn size_for(len: usize) -> usize {
    let s = (len / 8).clamp(256, 8192);
    1 << (usize::BITS - 1 - s.leading_zeros())
}

/// The mean power spectrum (Hann, `size` points, 0 Hz in the middle) of `x`'s whole windows.
pub fn averaged(x: impl Iterator<Item = Complex32>, size: usize) -> Vec<f32> {
    let mut avg = PowerAverager::new(&hann(size));
    let mut block = Vec::with_capacity(size);
    for z in x {
        block.push(z);
        if block.len() == size {
            avg.add(&block);
            block.clear();
        }
    }
    avg.take_mean()
}

/// The strongest line of a spectrum `p` (0 Hz in the middle) at `rate`, bins within `skip` of 0 Hz
/// left out; None below [`LINE_DB`].
pub fn strongest(p: &[f32], rate: f64, skip: usize) -> Option<Line> {
    let n = p.len();
    let mid = n / 2;
    let median = |v: &mut Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    // Each side's median 4 to 32 bins away; the higher of the two, so the edge of a hump is no line.
    let floor = |k: usize| {
        let side = |d: &dyn Fn(usize) -> Option<usize>| median(&mut (4..=32).filter_map(d).map(|i| p[i]).collect());
        side(&|d| k.checked_sub(d)).max(side(&|d| Some(k + d).filter(|&i| i < n)))
    };
    let k = (1..n - 1).filter(|&k| k.abs_diff(mid) > skip).max_by(|&a, &b| p[a].total_cmp(&p[b]))?;
    let db = 10.0 * (p[k] / floor(k).max(1e-30)).log10();
    if db < LINE_DB {
        return None;
    }
    let (a, b, c) = (p[k - 1].max(1e-30).ln(), p[k].max(1e-30).ln(), p[k + 1].max(1e-30).ln());
    let d = 0.5 * (a - c) / (a - 2.0 * b + c);
    let d = if d.is_finite() { d.clamp(-0.5, 0.5) } else { 0.0 };
    Some(Line { hz: (k as f64 - mid as f64 + d as f64) * rate / n as f64, db })
}

/// The line of xⁿ (n = 1 is x itself), if it has one.
pub fn power_line(x: &[Complex32], n: u32, rate: f64) -> Option<Line> {
    strongest(&averaged(x.iter().map(|&z| power(z, n)), size_for(x.len())), rate, 0)
}

/// M-PSK's order (2, 4 or 8) and carrier offset (Hz). None when x has a carrier line of its own or
/// no power has one (noise, FM, FSK with tones).
pub fn psk_order(x: &[Complex32], rate: f64) -> Option<(u32, f64)> {
    if power_line(x, 1, rate).is_some() {
        return None;
    }
    [2, 4, 8].into_iter().find_map(|n| power_line(x, n, rate).map(|l| (n, l.hz / n as f64)))
}

/// The cyclostationary spectrum: the mean power spectrum (0 Hz in the middle) of x[k]·x*[k − lag].
pub fn cyclic_spectrum(x: &[Complex32], lag: usize, size: usize) -> Vec<f32> {
    averaged(x.iter().skip(lag).zip(x).map(|(a, b)| a * b.conj()), size)
}

/// The strongest cycle frequency (Hz, ≥ 0) other than 0 Hz: for a digital signal its symbol rate.
pub fn cycle_frequency(x: &[Complex32], rate: f64) -> Option<f64> {
    strongest(&cyclic_spectrum(x, 1, size_for(x.len())), rate, 4).map(|l| l.hz.abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tests::rng;
    use crate::{Fir, rrc_taps};
    use std::f32::consts::TAU;

    /// Random M-PSK symbols, RRC-shaped (roll-off 0.35) at `sps`, `offset` cycles per sample off,
    /// with noise of this peak per component.
    pub(crate) fn mpsk(m: u32, n: usize, sps: usize, offset: f32, noise: f32) -> Vec<Complex32> {
        let mut r = rng(3);
        let mut x: Vec<Complex32> = (0..n)
            .flat_map(|_| {
                let s = Complex32::from_polar(sps as f32, TAU * (r() % m) as f32 / m as f32 + 0.3);
                std::iter::once(s).chain(std::iter::repeat_n(Complex32::default(), sps - 1))
            })
            .collect();
        Fir::new(rrc_taps(sps as f32, 0.35, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect()).process(&mut x);
        let mut nz = rng(9);
        let mut u = move || (nz() as f32 / u32::MAX as f32 - 0.5) * 2.0 * noise;
        x.iter_mut().enumerate().map(|(i, s)| *s * Complex32::from_polar(1.0, TAU * offset * i as f32) + Complex32::new(u(), u())).collect()
    }

    /// Gaussian noise (Box-Muller): round, so no power of it has a line (square noise would in x⁴).
    pub(crate) fn noise(n: usize) -> Vec<Complex32> {
        let mut r = rng(21);
        let mut u = move || (r() as f32 + 1.0) / (u32::MAX as f32 + 2.0);
        (0..n).map(|_| Complex32::from_polar((-2.0 * u().ln()).sqrt() * 0.3, TAU * u())).collect()
    }

    /// BPSK, QPSK and 8PSK at 4800 Bd, 300 Hz off at 48 kHz: the order and the offset (within a bin).
    #[test]
    fn psk_order_and_offset() {
        for m in [2, 4, 8] {
            let x = mpsk(m, 6_000, 10, 300.0 / 48_000.0, 0.05);
            let (order, off) = psk_order(&x, 48_000.0).unwrap_or_else(|| panic!("{m}-PSK not found"));
            assert_eq!(order, m);
            assert!((off - 300.0).abs() < 48_000.0 / 4096.0 / m as f64, "{m}-PSK offset {off}");
        }
    }

    /// Noise, and a carrier, are no PSK.
    #[test]
    fn noise_and_carrier_are_no_psk() {
        assert_eq!(psk_order(&noise(60_000), 48_000.0), None);
        let carrier: Vec<Complex32> = noise(60_000).iter().enumerate().map(|(i, n)| Complex32::from_polar(1.0, i as f32 * 0.05) + n).collect();
        assert_eq!(psk_order(&carrier, 48_000.0), None);
    }

    /// The cycle frequency of RRC QPSK at 4800 Bd is its symbol rate, wherever the carrier is.
    #[test]
    fn cycle_frequency_is_the_symbol_rate() {
        for off in [0.0, 700.0] {
            let x = mpsk(4, 10_000, 10, off / 48_000.0, 0.05);
            let a = cycle_frequency(&x, 48_000.0).unwrap();
            assert!((a / 4800.0 - 1.0).abs() < 0.01, "{a} Hz at {off} Hz off");
        }
        assert_eq!(cycle_frequency(&noise(60_000), 48_000.0), None);
    }

    #[test]
    fn size_for_is_a_power_of_two() {
        assert_eq!(size_for(10), 256);
        assert_eq!(size_for(60_000), 4096);
        assert_eq!(size_for(10_000_000), 8192);
    }
}
