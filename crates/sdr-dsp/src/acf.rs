//! Autocorrelation (ACF) of a signal: the lags at which it repeats itself, such as the frame
//! period of a digital mode. The Signal Identification Wiki lists these in ms.

use num_complex::Complex32;
use rustfft::FftPlanner;

/// The lags at which `iq` (sample rate `rate`) repeats, shortest first, without their multiples:
/// `(ms, 0..1)`. Looks between 1 ms and half the capture, at lags at least half as strong as the
/// strongest. |R(τ)| ignores a frequency offset; a plain carrier
/// or noise gives none.
pub fn acf_peaks(iq: &[Complex32], rate: f64, max: usize) -> Vec<(f64, f32)> {
    // Repetition survives low-pass filtering: average down to ~50 kS/s (0.02 ms steps).
    let k = ((rate / 50e3).ceil() as usize).max(1);
    let rate = rate / k as f64;
    let mut x: Vec<Complex32> = iq
        .chunks_exact(k)
        .map(|c| c.iter().sum::<Complex32>() / k as f32)
        .collect();
    let n = x.len();
    let lo = (rate * 1e-3).ceil() as usize;
    if n < 4 * lo.max(16) {
        return Vec::new();
    }
    let mean = x.iter().sum::<Complex32>() / n as f32;
    x.iter_mut().for_each(|v| *v -= mean);
    let size = (2 * n).next_power_of_two();
    x.resize(size, Complex32::default());
    let mut planner = FftPlanner::<f32>::new();
    planner.plan_fft_forward(size).process(&mut x);
    x.iter_mut()
        .for_each(|v| *v = Complex32::new(v.norm_sqr(), 0.0));
    planner.plan_fft_inverse(size).process(&mut x);
    let r0 = x[0].re.max(1e-20);
    // Unbiased: each lag divided by how many products it had.
    let r: Vec<f32> = (0..n / 2)
        .map(|t| x[t].norm() / r0 * n as f32 / (n - t) as f32)
        .collect();
    let mut sorted = r[lo..].to_vec();
    let mid = sorted.len() / 2;
    let median = *sorted.select_nth_unstable_by(mid, f32::total_cmp).1;
    let mut peaks: Vec<(f64, f32)> = (lo.max(1)..r.len() - 1)
        .filter(|&t| r[t] > r[t - 1] && r[t] >= r[t + 1] && r[t] > 0.1 && r[t] > 3.0 * median)
        .map(|t| (t as f64 / rate * 1e3, r[t]))
        .collect();
    // A frame period shows at every multiple about as strongly: keep the shortest of the strong
    // lags and drop their multiples.
    let best = peaks.iter().map(|p| p.1).fold(0.0, f32::max);
    peaks.retain(|p| p.1 >= 0.5 * best);
    let mut out: Vec<(f64, f32)> = Vec::new();
    for p in peaks {
        let multiple = |q: &(f64, f32)| {
            let k = (p.0 / q.0).round();
            k >= 2.0 && (p.0 - k * q.0).abs() < 0.01 * p.0
        };
        if out.len() < max && !out.iter().any(multiple) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic complex noise, each value held for `hold` samples (band-limited like a real
    /// signal, so a fraction-of-a-sample frame misalignment does not decorrelate it).
    fn symbols(n: usize, hold: usize, seed: &mut u32) -> Vec<Complex32> {
        let s = noise(n.div_ceil(hold), seed);
        (0..n).map(|i| s[i / hold]).collect()
    }

    /// Deterministic complex noise.
    fn noise(n: usize, seed: &mut u32) -> Vec<Complex32> {
        let mut next = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed as f32 / u32::MAX as f32 - 0.5
        };
        (0..n).map(|_| Complex32::new(next(), next())).collect()
    }

    #[test]
    fn finds_the_frame_period() {
        // 96 kS/s, 3 s, 12 kBd: a 20 ms preamble repeated every 106.66 ms, random data in
        // between, 1 kHz off tune, plus noise.
        let rate = 96_000.0;
        let mut seed = 7;
        let preamble = symbols(1920, 8, &mut seed);
        let frame = (0.10666 * rate) as usize;
        let mut x = symbols(3 * 96_000, 8, &mut seed);
        for (i, v) in x.iter_mut().enumerate() {
            if i % frame < preamble.len() {
                *v = preamble[i % frame];
            }
            let ph = std::f64::consts::TAU * 1e3 * i as f64 / rate;
            *v *= Complex32::new(ph.cos() as f32, ph.sin() as f32);
        }
        let n = noise(x.len(), &mut seed);
        x.iter_mut().zip(n).for_each(|(v, n)| *v += 0.3 * n);
        let p = acf_peaks(&x, rate, 3);
        assert!((p[0].0 - 106.66).abs() < 0.2 && p.len() == 1, "{p:?}");
    }

    #[test]
    fn carrier_and_noise_have_no_period() {
        let rate = 48_000.0;
        let carrier: Vec<Complex32> = (0..96_000)
            .map(|i| Complex32::from_polar(1.0, 0.3 * i as f32))
            .collect();
        assert!(acf_peaks(&carrier, rate, 3).is_empty());
        assert!(acf_peaks(&noise(96_000, &mut 3), rate, 3).is_empty());
        assert!(acf_peaks(&[], rate, 3).is_empty());
    }
}
