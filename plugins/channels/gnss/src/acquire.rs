//! Parallel code-phase acquisition (spec §3): for each Doppler bin, correlate one code period of
//! input against the code replica at every code phase at once with an FFT, and keep the strongest.

use crate::code::Code;
use num_complex::{Complex32, Complex64};
use rustfft::FftPlanner;

/// Result of acquiring one PRN.
#[derive(Clone, Debug)]
pub struct Acquisition {
    /// Code phase of the peak, in input samples (0..N).
    pub code_phase: f64,
    /// Doppler of the peak, Hz.
    pub doppler: f64,
    /// Peak / second-peak ratio (spec detection metric γ).
    pub metric: f32,
    /// Carrier-to-noise density estimate, dB-Hz.
    pub cn0: f32,
}

/// Acquires `code` from `iq` (at least one code period at `fs`). Searches Doppler over
/// `±doppler_hz` in `bin_hz` steps, then refines the Doppler by a parabola through the best bin
/// and its neighbours (spec §3). Each whole code period in `iq` (up to ten) is correlated on its
/// own and the powers summed (non-coherent, spec §3): with two or more, a data or meander sign
/// flip inside one period cannot pull the peak onto a wrong Doppler bin. Returns the best peak;
/// the caller applies the detection threshold (`metric >= ~2.5`).
pub fn acquire(iq: &[Complex32], fs: f64, code: &Code, doppler_hz: f64, bin_hz: f64) -> Option<Acquisition> {
    let replica = code.replica(fs);
    let n = replica.len();
    if iq.len() < n {
        return None;
    }
    // Planned once per size and thread: the live scanner calls this every 10 ms, and GNSS sizes
    // (2046, 4092, 16368, …) are slow to plan.
    thread_local!(static PLANNER: std::cell::RefCell<FftPlanner<f32>> = std::cell::RefCell::new(FftPlanner::new()));
    let (fwd, inv) = PLANNER.with_borrow_mut(|p| (p.plan_fft_forward(n), p.plan_fft_inverse(n)));

    // conj(FFT(code)), computed once.
    let mut code_f: Vec<Complex32> = replica.iter().map(|&c| Complex32::new(c, 0.0)).collect();
    fwd.process(&mut code_f);
    for c in &mut code_f {
        *c = c.conj();
    }

    let bins = (2.0 * doppler_hz / bin_hz).round() as i32 + 1;
    let blocks = &iq[..(iq.len() / n).min(10) * n];
    // Mixing down by a whole number of FFT bins (fs / n) is a circular shift of the spectrum, so each
    // block is transformed once per remainder (two for half-bin steps), not once per Doppler bin.
    // Bins are taken grouped by remainder, so one set of block spectra is held at a time.
    let df = fs / n as f64;
    let split = |b: i32| {
        let fd = -doppler_hz + b as f64 * bin_hz;
        let m = (fd / df).floor();
        (fd, m as i64, fd - m * df)
    };
    let mut order: Vec<i32> = (0..bins).collect();
    order.sort_by(|a, b| split(*a).2.total_cmp(&split(*b).2));
    // Per bin: (Doppler, peak index, peak, second peak, mean power).
    type Bin = (f64, usize, f32, f32, f32);
    let mut found: Vec<Option<Bin>> = vec![None; bins as usize];
    let mut spectra: Option<(f64, Vec<Vec<Complex32>>)> = None;
    let mut x = vec![Complex32::default(); n];
    for b in order {
        let (fd, m, r) = split(b);
        if spectra.as_ref().is_none_or(|s| (s.0 - r).abs() > 1e-6) {
            let all = blocks
                .chunks_exact(n)
                .map(|block| {
                    let mut x: Vec<Complex32> = mix(block, r, fs).collect();
                    fwd.process(&mut x);
                    x
                })
                .collect();
            spectra = Some((r, all));
        }
        let mut p = vec![0.0f32; n];
        for spectrum in &spectra.as_ref().expect("made above").1 {
            for (k, (xi, ci)) in x.iter_mut().zip(&code_f).enumerate() {
                *xi = spectrum[(k as i64 + m).rem_euclid(n as i64) as usize] * ci;
            }
            inv.process(&mut x);
            for (pi, xi) in p.iter_mut().zip(&x) {
                *pi += xi.norm_sqr();
            }
        }
        let (peak_idx, peak) = p.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        let (second, mean) = second_peak(&p, peak_idx, n);
        found[b as usize] = Some((fd, peak_idx, peak, second, mean));
    }
    // The strongest bin, the first of equals as the bins go up.
    let mut best: Option<(i32, Acquisition)> = None;
    let mut best_power = 0.0f32;
    for (b, &(fd, peak_idx, peak, second, mean)) in found.iter().enumerate().filter_map(|(b, f)| Some((b, f.as_ref()?))) {
        if peak > best_power {
            best_power = peak;
            let noise = mean.max(1e-20);
            let cn0 = 10.0 * ((peak / noise - 1.0).max(1e-6) / code.period_s() as f32).log10();
            let a = Acquisition { code_phase: peak_idx as f64, doppler: fd, metric: peak / second.max(1e-20), cn0 };
            best = Some((b as i32, a));
        }
    }
    let (b, mut a) = best?;
    if b > 0 && b < bins - 1 {
        let pw = |fd: f64| power_at(blocks, fs, &replica, fd, a.code_phase as usize);
        let (lo, mid, hi) = (pw(a.doppler - bin_hz), pw(a.doppler), pw(a.doppler + bin_hz));
        let denom = lo - 2.0 * mid + hi;
        if denom < 0.0 {
            a.doppler += (0.5 * (lo - hi) / denom).clamp(-0.5, 0.5) * bin_hz;
        }
    }
    Some(a)
}

/// `block` mixed down by `fd` Hz (a rotating phasor, no per-sample trig).
pub fn mix(block: &[Complex32], fd: f64, fs: f64) -> impl Iterator<Item = Complex32> + '_ {
    let step = Complex64::from_polar(1.0, -std::f64::consts::TAU * fd / fs);
    block.iter().scan(Complex64::new(1.0, 0.0), move |rot, &v| {
        let y = v * Complex32::new(rot.re as f32, rot.im as f32);
        *rot *= step;
        Some(y)
    })
}

/// Non-coherent correlation power at one code phase (samples) and Doppler, over every period.
fn power_at(blocks: &[Complex32], fs: f64, replica: &[f32], fd: f64, phase: usize) -> f64 {
    let n = replica.len();
    blocks
        .chunks_exact(n)
        .map(|block| {
            let s: Complex32 = mix(block, fd, fs).enumerate().map(|(i, x)| x * replica[(i + n - phase) % n]).sum();
            s.norm_sqr() as f64
        })
        .sum()
}

/// Largest power outside a ±1-chip window around `peak_idx`, and the mean power (noise floor).
fn second_peak(surface: &[f32], peak_idx: usize, n: usize) -> (f32, f32) {
    // ±1 chip is ~ n/code_len samples; guard a few samples either side.
    let guard = (n / 512).max(2);
    let mut second = 0.0f32;
    let mut sum = 0.0f32;
    let mut count = 0u32;
    for (i, &p) in surface.iter().enumerate() {
        let d = (i as isize - peak_idx as isize).unsigned_abs();
        if d > guard && d < n - guard {
            second = second.max(p);
            sum += p;
            count += 1;
        }
    }
    (second, sum / count.max(1) as f32)
}

/// The best Doppler bin width for a coherent integration time, spec §3 (`≈ 1/(2·T_coh)`).
pub fn bin_width(coherent_s: f64) -> f64 {
    1.0 / (2.0 * coherent_s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::ca_code;
    use crate::synth;

    #[test]
    fn finds_code_phase_and_doppler() {
        let fs = 2_046_000.0;
        let code = ca_code(5);
        let true_phase = 734usize; // samples
        let true_doppler = 1500.0;
        // Ten code periods of a clean, offset, Doppler-shifted signal with light noise.
        let iq = synth::signal(&code, fs, 10, true_phase, true_doppler, 1.0, &[], 0.1, 1);
        // Half-bin steps (two spectrum sets) and 333 Hz steps (many: each its own mixing).
        for step in [500.0, 333.0] {
            let a = acquire(&iq, fs, &code, 5000.0, step).expect("a peak");
            assert!(a.metric > 2.5, "metric {}", a.metric);
            let phase_err = (a.code_phase - true_phase as f64).abs();
            assert!(phase_err < 2.0 || phase_err > code.replica(fs).len() as f64 - 2.0, "phase {} vs {true_phase}", a.code_phase);
            assert!((a.doppler - true_doppler).abs() <= step, "doppler {} with {step} Hz bins", a.doppler);
            assert!(a.cn0 > 35.0, "cn0 {}", a.cn0);
        }
    }

    #[test]
    fn rejects_absent_prn() {
        let fs = 2_046_000.0;
        let present = ca_code(5);
        let iq = synth::signal(&present, fs, 10, 100, 0.0, 1.0, &[], 0.3, 2);
        // A different PRN is not in the signal: its metric stays low.
        let a = acquire(&iq, fs, &ca_code(12), 5000.0, 500.0).unwrap();
        assert!(a.metric < 2.5, "false acquisition, metric {}", a.metric);
    }
}
