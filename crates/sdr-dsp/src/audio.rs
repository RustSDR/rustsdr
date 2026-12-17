//! Demodulation building blocks that produce or shape real (audio) samples.

use num_complex::Complex32;
use std::f64::consts::TAU;

/// FM quadrature discriminator; output 1.0 at `deviation_hz`.
pub struct FmDiscriminator {
    prev: Complex32,
    gain: f32,
}

impl FmDiscriminator {
    pub fn new(sample_rate: f64, deviation_hz: f64) -> Self {
        Self { prev: Complex32::new(1.0, 0.0), gain: (sample_rate / (TAU * deviation_hz)) as f32 }
    }

    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<f32>) {
        for &s in iq {
            out.push((s * self.prev.conj()).arg() * self.gain);
            self.prev = s;
        }
    }
}

/// One-pole high-pass that removes DC (AM carrier, FM offset).
pub struct DcBlock {
    x1: f32,
    y1: f32,
    a: f32,
}

impl DcBlock {
    pub fn new(sample_rate: f64, cutoff_hz: f64) -> Self {
        Self { x1: 0.0, y1: 0.0, a: (-TAU * cutoff_hz / sample_rate).exp() as f32 }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let y = *s - self.x1 + self.a * self.y1;
            self.x1 = *s;
            self.y1 = y;
            *s = y;
        }
    }
}

/// FM de-emphasis: one-pole low-pass with time constant `tau` (50 µs Europe, 75 µs Americas).
pub struct Deemphasis {
    y: f32,
    alpha: f32,
}

impl Deemphasis {
    pub fn new(sample_rate: f64, tau_s: f64) -> Self {
        Self { y: 0.0, alpha: (1.0 - (-1.0 / (sample_rate * tau_s)).exp()) as f32 }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            self.y += self.alpha * (*s - self.y);
            *s = self.y;
        }
    }
}

/// Peak-tracking AGC with attack, hang and decay; output peak ≈ `target`, clamped to ±1.
pub struct Agc {
    env: f32,
    attack: f32,
    decay: f32,
    hang: u32,
    hang_left: u32,
    target: f32,
}

impl Agc {
    /// Times in seconds; `attack_s` = 0 follows peaks instantly.
    pub fn new(sample_rate: f64, attack_s: f64, decay_s: f64, hang_s: f64, target: f32) -> Self {
        Self {
            env: 1e-6,
            attack: one_pole(sample_rate, attack_s),
            decay: (-1.0 / (sample_rate * decay_s.max(1e-4))).exp() as f32,
            hang: (sample_rate * hang_s) as u32,
            hang_left: 0,
            target,
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let a = s.abs();
            if a >= self.env {
                self.env += (a - self.env) * self.attack;
                self.hang_left = self.hang;
            } else if self.hang_left > 0 {
                self.hang_left -= 1;
            } else {
                self.env *= self.decay;
            }
            self.env = self.env.max(1e-6);
            *s = (*s * self.target / self.env).clamp(-1.0, 1.0);
        }
    }
}

/// Smoothing factor of a one-pole low-pass with time constant `tau_s` (0 = no smoothing).
fn one_pole(sample_rate: f64, tau_s: f64) -> f32 {
    if tau_s <= 0.0 {
        1.0
    } else {
        (1.0 - (-1.0 / (sample_rate * tau_s)).exp()) as f32
    }
}

/// AM carrier AGC: divides the envelope by its average (the carrier), so the audio level is the
/// modulation depth whatever the signal strength. Output has the carrier removed (≈ zero mean).
pub struct CarrierAgc {
    carrier: f32,
    k: f32,
}

impl CarrierAgc {
    pub fn new(sample_rate: f64, tau_s: f64) -> Self {
        Self {
            carrier: 0.0,
            k: one_pole(sample_rate, tau_s),
        }
    }

    pub fn process(&mut self, env: &mut [f32]) {
        for s in env {
            self.carrier = if self.carrier == 0.0 {
                *s
            } else {
                self.carrier + (*s - self.carrier) * self.k
            };
            *s = *s / self.carrier.max(1e-9) - 1.0;
        }
    }
}

/// Second-order IIR section (RBJ "Audio EQ Cookbook" formulas), transposed direct form II.
#[derive(Clone)]
pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn design(rate: f64, freq: f64, q: f64, kind: u8) -> Self {
        let w = TAU * freq / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let b = match kind {
            0 => [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            1 => [alpha, 0.0, -alpha],
            _ => [1.0, -2.0 * cos, 1.0],
        };
        let a0 = 1.0 + alpha;
        Self {
            b: b.map(|x| (x / a0) as f32),
            a: [(-2.0 * cos / a0) as f32, ((1.0 - alpha) / a0) as f32],
            z: [0.0; 2],
        }
    }

    pub fn lowpass(rate: f64, freq: f64, q: f64) -> Self {
        Self::design(rate, freq, q, 0)
    }

    /// Band-pass with 0 dB gain and zero phase at `freq`.
    pub fn bandpass(rate: f64, freq: f64, q: f64) -> Self {
        Self::design(rate, freq, q, 1)
    }

    pub fn notch(rate: f64, freq: f64, q: f64) -> Self {
        Self::design(rate, freq, q, 2)
    }

    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        buf.iter_mut().for_each(|s| *s = self.run(*s));
    }
}

/// Normalised-LMS adaptive predictor on a `delay`-ed copy of the input (Widrow's adaptive line
/// enhancer). The prediction keeps what is correlated over `delay` samples (tones, voice); the
/// error keeps what is not. Noise reduction outputs the prediction, an auto-notch the error.
pub struct Lms {
    w: Vec<f32>,
    /// Past inputs, stored twice so the newest `len` are always one contiguous slice.
    hist: Vec<f32>,
    pos: usize,
    mu: f32,
}

impl Lms {
    pub fn new(taps: usize, delay: usize, mu: f32) -> Self {
        let len = taps + delay;
        Self {
            w: vec![0.0; taps],
            hist: vec![0.0; 2 * len],
            pos: 0,
            mu,
        }
    }

    /// Feeds one sample; returns (prediction, error).
    #[inline]
    pub fn run(&mut self, x: f32) -> (f32, f32) {
        let len = self.hist.len() / 2;
        let taps = self.w.len();
        // hist[pos..pos+len] runs oldest → newest; the reference is the `taps` samples before the delay.
        let r = &self.hist[self.pos..self.pos + taps];
        let y: f32 = r.iter().zip(&self.w).map(|(a, b)| a * b).sum();
        let e = x - y;
        let norm: f32 = r.iter().map(|a| a * a).sum::<f32>() + 1e-9;
        let g = self.mu * e / norm;
        self.w.iter_mut().zip(r).for_each(|(w, a)| *w += g * a);
        self.hist[self.pos] = x;
        self.hist[self.pos + len] = x;
        self.pos = (self.pos + 1) % len;
        (y, e)
    }

    /// Noise reduction: blends the input towards the prediction by `level` (0..=1).
    pub fn denoise(&mut self, buf: &mut [f32], level: f32) {
        for s in buf {
            let (y, _) = self.run(*s);
            *s += level * (y - *s);
        }
    }

    /// Auto-notch: removes steady tones (keeps the prediction error).
    pub fn notch(&mut self, buf: &mut [f32]) {
        for s in buf {
            *s = self.run(*s).1;
        }
    }
}

/// Phase-locked loop on a complex carrier: rotates the signal so the carrier sits at 0 Hz, 0 rad.
/// Used for synchronous AM.
pub struct CarrierPll {
    phase: f32,
    freq: f32,
    alpha: f32,
    beta: f32,
    max_freq: f32,
}

impl CarrierPll {
    /// Second-order loop, damping 0.707, natural frequency `loop_hz`; locks within ±`max_offset_hz`.
    pub fn new(sample_rate: f64, loop_hz: f64, max_offset_hz: f64) -> Self {
        let wn = TAU * loop_hz / sample_rate;
        Self {
            phase: 0.0,
            freq: 0.0,
            alpha: (2.0 * 0.707 * wn) as f32,
            beta: (wn * wn) as f32,
            max_freq: (TAU * max_offset_hz / sample_rate) as f32,
        }
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        for s in buf {
            let (sin, cos) = self.phase.sin_cos();
            let z = *s * Complex32::new(cos, -sin);
            let err = z.im.atan2(z.re);
            self.freq = (self.freq + self.beta * err).clamp(-self.max_freq, self.max_freq);
            self.phase = (self.phase + self.freq + self.alpha * err) % std::f32::consts::TAU;
            *s = z;
        }
    }

    /// Tracked carrier offset in cycles per sample.
    pub fn freq(&self) -> f32 {
        self.freq / std::f32::consts::TAU
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminator_reads_frequency_offset() {
        let rate = 48_000.0;
        let iq: Vec<Complex32> = (0..480).map(|i| Complex32::from_polar(1.0, (TAU * 2500.0 * i as f64 / rate) as f32)).collect();
        let mut out = Vec::new();
        FmDiscriminator::new(rate, 5000.0).process(&iq, &mut out);
        assert!(out[1..].iter().all(|v| (v - 0.5).abs() < 1e-3));
    }

    #[test]
    fn agc_levels_weak_and_strong_signals() {
        for amp in [0.001f32, 1.0, 100.0] {
            let mut x: Vec<f32> = (0..48_000).map(|i| amp * (i as f32 * 0.1).sin()).collect();
            Agc::new(48_000.0, 0.0, 0.5, 0.0, 0.5).process(&mut x);
            let peak = x[24_000..].iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((peak - 0.5).abs() < 0.05, "amp {amp} peak {peak}");
        }
    }

    fn sine(freq: f64, rate: f64, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (TAU * freq * i as f64 / rate).sin() as f32)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Deterministic white noise in -amp..amp.
    pub(crate) fn noise(n: usize, amp: f32, seed: u32) -> Vec<f32> {
        let mut x = seed.max(1);
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                amp * (x as f32 / u32::MAX as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    #[test]
    fn biquads_pass_and_stop_where_designed() {
        let rate = 48_000.0;
        let gain = |mut f: Biquad, freq: f64| {
            let mut x = sine(freq, rate, 9600, 1.0);
            f.process(&mut x);
            rms(&x[4800..]) / std::f32::consts::FRAC_1_SQRT_2
        };
        assert!(gain(Biquad::notch(rate, 1000.0, 5.0), 1000.0) < 0.01);
        assert!(gain(Biquad::notch(rate, 1000.0, 5.0), 3000.0) > 0.95);
        assert!((gain(Biquad::bandpass(rate, 1000.0, 10.0), 1000.0) - 1.0).abs() < 0.01);
        assert!(gain(Biquad::lowpass(rate, 1000.0, 0.707), 8000.0) < 0.02);
    }

    #[test]
    fn agc_holds_gain_through_hang_then_decays() {
        let rate = 8000.0;
        let mut agc = Agc::new(rate, 0.0, 0.1, 0.5, 0.5);
        let mut loud = sine(500.0, rate, 4000, 1.0);
        agc.process(&mut loud);
        // 0.2 s of a 20 dB weaker signal: inside the 0.5 s hang, the gain must not rise.
        let mut quiet = sine(500.0, rate, 1600, 0.1);
        agc.process(&mut quiet);
        assert!(quiet.iter().fold(0f32, |m, v| m.max(v.abs())) < 0.06);
        // After hang + several decay constants it is back to the target.
        let mut later = sine(500.0, rate, 16_000, 0.1);
        agc.process(&mut later);
        let peak = later[12_000..].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.05, "{peak}");
    }

    #[test]
    fn carrier_agc_outputs_modulation_depth() {
        for amp in [0.001f32, 10.0] {
            let mut env: Vec<f32> = sine(1000.0, 48_000.0, 48_000, 0.3)
                .iter()
                .map(|m| amp * (1.0 + m))
                .collect();
            CarrierAgc::new(48_000.0, 0.1).process(&mut env);
            let peak = env[24_000..].iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((peak - 0.3).abs() < 0.03, "amp {amp}: {peak}");
        }
    }

    #[test]
    fn lms_noise_reduction_improves_snr() {
        let rate = 8000.0;
        let n = 40_000;
        let tone = sine(600.0, rate, n, 0.3);
        let hiss = noise(n, 0.5, 7);
        let mut x: Vec<f32> = tone.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        Lms::new(32, 1, 0.01).denoise(&mut x, 1.0);
        // Residual noise after removing the tone (scaled to its recovered amplitude) must drop.
        let tail = n / 2..n;
        let (num, den) = tail.clone().fold((0.0, 0.0), |(a, b), i| {
            (a + x[i] * tone[i], b + tone[i] * tone[i])
        });
        let g = num / den;
        let resid = rms(&tail.clone().map(|i| x[i] - g * tone[i]).collect::<Vec<_>>());
        let snr_in = rms(&tone[tail.clone()]) / rms(&hiss[tail.clone()]);
        let snr_out = g * rms(&tone[tail.clone()]) / resid;
        assert!(snr_out > 2.0 * snr_in, "snr in {snr_in} out {snr_out}");
    }

    #[test]
    fn lms_auto_notch_removes_a_steady_tone() {
        let rate = 8000.0;
        let n = 40_000;
        let hiss = noise(n, 0.2, 3);
        let mut x: Vec<f32> = sine(1000.0, rate, n, 0.5)
            .iter()
            .zip(&hiss)
            .map(|(a, b)| a + b)
            .collect();
        Lms::new(32, 16, 0.005).notch(&mut x);
        let out = rms(&x[n / 2..]);
        let noise_rms = rms(&hiss[n / 2..]);
        // The tone (rms 0.35) is gone; the hiss (rms ~0.115) survives.
        assert!(
            out < 1.3 * noise_rms && out > 0.6 * noise_rms,
            "out {out} noise {noise_rms}"
        );
    }

    #[test]
    fn carrier_pll_locks_to_an_offset_carrier() {
        let rate = 12_000.0;
        let mut x: Vec<Complex32> = (0..24_000)
            .map(|i| Complex32::from_polar(0.2, (TAU * 40.0 * i as f64 / rate + 1.0) as f32))
            .collect();
        let mut pll = CarrierPll::new(rate, 50.0, 500.0);
        pll.process(&mut x);
        assert!(
            x[12_000..].iter().all(|z| z.im.abs() < 0.01 && z.re > 0.19),
            "{:?}",
            x.last()
        );
        assert!((pll.freq() as f64 * rate - 40.0).abs() < 0.5);
    }
}
