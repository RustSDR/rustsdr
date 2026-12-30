//! A clean GSM reference for two-receiver passive radar: the reference antenna also hears
//! multipath, neighbouring carriers and noise, which leak into the cancellation and the map. The
//! carrier's bits are demodulated (frequency discriminator, symbol timing from the largest phase
//! steps) and modulated again as GMSK (BT 0.3, h 0.5), following the received carrier's frequency
//! and phase, which leaves only the transmitter's own signal. Textbook GMSK (e.g. Proakis,
//! Digital Communications); nothing GSM-specific is decoded.

use sdr_core::Complex32;
use std::f64::consts::{PI, TAU};

/// GSM's symbol rate: 1625000/6 symbols a second.
pub const GSM_SYMBOL_RATE: f64 = 1_625_000.0 / 6.0;
/// Gaussian filter bandwidth-time product.
const BT: f64 = 0.3;
/// Samples per phase-correction block.
const BLOCK: usize = 256;

/// GSM downlink bands (GSM 850, E-GSM 900, DCS 1800, PCS 1900).
pub fn gsm_downlink(hz: f64) -> bool {
    [(869e6, 894e6), (925e6, 960e6), (1805e6, 1880e6), (1930e6, 1990e6)].iter().any(|(lo, hi)| (*lo..=*hi).contains(&hz))
}

/// A two-receiver block's reference channel (0), received at `ref_hz`, rebuilt as a clean GSM
/// carrier when `ref_hz` is in a GSM downlink band; anything else is left as it is.
pub fn clean_reference(block: &mut [Vec<Complex32>], fs: f64, ref_hz: f64) {
    if gsm_downlink(ref_hz)
        && let Some(r) = block.first_mut()
    {
        *r = regenerate(r, fs);
    }
}

/// erfc by Abramowitz and Stegun 7.1.26 (error below 1.5e-7).
fn erfc(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let poly = t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let e = poly * (-x * x).exp();
    if x >= 0.0 { e } else { 2.0 - e }
}

/// GMSK frequency pulse at `t` symbols from the symbol's centre: a one-symbol rectangle through
/// the Gaussian filter, integrating to 1/2 (a quarter turn of phase per symbol at h = 0.5).
fn pulse(t: f64) -> f64 {
    let k = TAU * BT / (2f64.ln()).sqrt();
    let q = |x: f64| 0.5 * erfc(x / 2f64.sqrt());
    0.5 * (q(k * (t - 0.5)) - q(k * (t + 0.5)))
}

/// GMSK at `fs` for `bits` (±1), symbol k centred at `t0 + k` symbols, starting at `phase`, with a
/// carrier offset of `cfo` radians a sample: `n` samples of unit magnitude.
pub fn modulate(bits: &[f32], fs: f64, t0: f64, cfo: f64, phase: f64, n: usize) -> Vec<Complex32> {
    let sps = fs / GSM_SYMBOL_RATE;
    let mut ph = phase;
    (0..n)
        .map(|i| {
            let t = i as f64 / sps - t0;
            let k0 = (t - 2.5).ceil().max(0.0) as usize;
            let k1 = ((t + 2.5).floor().max(-1.0) as i64 + 1).clamp(0, bits.len() as i64) as usize;
            let f: f64 = (k0..k1).map(|k| bits[k] as f64 * pulse(t - k as f64)).sum();
            ph = (ph + PI * f / sps + cfo) % TAU;
            Complex32::from_polar(1.0, ph as f32)
        })
        .collect()
}

/// The transmitted GMSK carrier rebuilt from what the reference antenna hears: `x` at `fs` with
/// the carrier at 0 Hz. Needs at least two samples a symbol (`fs` ≥ 550 kHz); below that, or on
/// silence, it falls back to `x` scaled to unit magnitude.
pub fn regenerate(x: &[Complex32], fs: f64) -> Vec<Complex32> {
    let sps = fs / GSM_SYMBOL_RATE;
    let unit = |x: &[Complex32]| x.iter().map(|z| if z.norm() > 0.0 { z / z.norm() } else { Complex32::default() }).collect();
    if sps < 2.0 || x.len() < (sps * 32.0) as usize {
        return unit(x);
    }
    // Keep one carrier: neighbours 200 kHz away would upset the discriminator.
    let taps = sdr_dsp::lowpass_taps(((4.0 * fs / 120e3) as usize | 1).clamp(31, 255), 120e3 / fs);
    let half = taps.len() / 2;
    let y: Vec<Complex32> = (0..x.len())
        .map(|i| (0..taps.len()).filter_map(|j| (i + half).checked_sub(j).and_then(|k| x.get(k)).map(|v| v * taps[j])).sum())
        .collect();
    // Phase step per sample; its mean is the carrier offset.
    let mut d: Vec<f64> = y.windows(2).map(|w| (w[1] * w[0].conj()).arg() as f64).collect();
    d.insert(0, 0.0);
    let cfo = d.iter().sum::<f64>() / d.len() as f64;
    d.iter_mut().for_each(|v| *v -= cfo);
    let mut cum = Vec::with_capacity(d.len() + 1);
    cum.push(0.0);
    for v in &d {
        cum.push(cum.last().unwrap() + v);
    }
    // Symbol timing: the offset whose one-symbol phase steps are largest.
    let steps = |t0: f64| -> Vec<f64> {
        let symbols = ((d.len() as f64 / sps) - t0 - 1.0).max(0.0) as usize;
        (0..symbols)
            .map(|k| {
                let a = ((t0 + k as f64) * sps).round() as usize;
                let b = ((t0 + k as f64 + 1.0) * sps).round() as usize;
                cum[b.min(d.len())] - cum[a.min(d.len())]
            })
            .collect()
    };
    let size = |t0: f64| steps(t0).iter().map(|v| v.abs()).sum::<f64>();
    let Some(t0) = (0..16).map(|p| p as f64 / 16.0).max_by(|a, b| size(*a).total_cmp(&size(*b))) else { return unit(x) };
    let bits: Vec<f32> = steps(t0).iter().map(|s| if *s >= 0.0 { 1.0 } else { -1.0 }).collect();
    if bits.is_empty() {
        return unit(x);
    }
    // Symbol k's phase step is spread around the middle of its window.
    let mut r = modulate(&bits, fs, t0 + 0.5, cfo, 0.0, x.len());
    // Follow the received carrier's phase: one correction a block, eased between blocks.
    let fix: Vec<Complex32> = r
        .chunks(BLOCK)
        .zip(y.chunks(BLOCK))
        .map(|(a, b)| {
            let g: Complex32 = a.iter().zip(b).map(|(a, b)| b * a.conj()).sum();
            if g.norm() > 0.0 { g / g.norm() } else { Complex32::new(1.0, 0.0) }
        })
        .collect();
    for (i, z) in r.iter_mut().enumerate() {
        let pos = (i as f64 / BLOCK as f64 - 0.5).max(0.0);
        let (k, w) = (pos.floor() as usize, pos.fract() as f32);
        let (a, b) = (fix[k.min(fix.len() - 1)], fix[(k + 1).min(fix.len() - 1)]);
        let p = a * (1.0 - w) + b * w;
        *z *= if p.norm() > 0.0 { p / p.norm() } else { a };
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::Rng;

    /// The share of `r`'s power that is not `s` (after the best complex scale), 0..1.
    fn residual(r: &[Complex32], s: &[Complex32]) -> f32 {
        let dot: Complex32 = r.iter().zip(s).map(|(a, b)| a * b.conj()).sum();
        let e = |v: &[Complex32]| v.iter().map(|z| z.norm_sqr()).sum::<f32>();
        1.0 - dot.norm_sqr() / (e(r) * e(s))
    }

    #[test]
    fn pulse_turns_a_quarter_per_symbol() {
        let sum: f64 = (-4000..4000).map(|i| pulse(i as f64 / 1000.0) / 1000.0).sum();
        assert!((sum - 0.5).abs() < 1e-4, "{sum}");
        assert!((erfc(0.0) - 1.0).abs() < 1e-7 && (erfc(1.0) - 0.157_299_2).abs() < 1e-6 && (erfc(-1.0) - 1.842_700_8).abs() < 1e-6);
    }

    /// A reference antenna's signal: the carrier with a carrier offset, an echo 20 dB down, a
    /// neighbouring carrier 400 kHz away and noise. The rebuilt reference is the clean carrier:
    /// what is left besides it is a fraction of what the received signal scaled to unit magnitude
    /// keeps. (A close echo only 10 dB down still costs some bits: about 8 % is left then.)
    #[test]
    fn rebuilds_a_clean_carrier() {
        let fs = 2.4e6;
        let n = 120_000;
        let mut rng = Rng(7);
        let bits: Vec<f32> = (0..(n as f64 / fs * GSM_SYMBOL_RATE) as usize + 8).map(|_| if rng.uniform() < 0.5 { 1.0 } else { -1.0 }).collect();
        let cfo = TAU * 1_500.0 / fs;
        let clean = modulate(&bits, fs, 0.37, cfo, 1.0, n);
        let other_bits: Vec<f32> = bits.iter().rev().copied().collect();
        let other = modulate(&other_bits, fs, 0.1, TAU * 400e3 / fs, 0.0, n);
        let x: Vec<Complex32> = (0..n)
            .map(|i| clean[i] + if i >= 7 { clean[i - 7] * 0.1 } else { Complex32::default() } + other[i] * 0.5 + rng.cgauss() * 0.1)
            .collect();
        let rebuilt = regenerate(&x, fs);
        let unit: Vec<Complex32> = x.iter().map(|z| z / z.norm()).collect();
        let (left, plain) = (residual(&rebuilt, &clean), residual(&unit, &clean));
        assert!(left < 0.02 && left < plain / 4.0, "rebuilt {left}, unit-scaled {plain}");
        // Only the reference of a block on a GSM downlink carrier is rebuilt.
        assert!(gsm_downlink(947.2e6) && gsm_downlink(1_842.6e6) && !gsm_downlink(99.9e6) && !gsm_downlink(482e6));
        let mut block = vec![x[..4800].to_vec(), x[..4800].to_vec()];
        clean_reference(&mut block, fs, 99.9e6);
        assert_eq!(block[0], x[..4800]);
        clean_reference(&mut block, fs, 947.2e6);
        assert!(block[0] != x[..4800] && block[1] == x[..4800]);
        // Too few samples a symbol: unit-scaled, as for FM.
        assert_eq!(regenerate(&x[..1000], 400e3), x[..1000].iter().map(|z| z / z.norm()).collect::<Vec<_>>());
    }
}
