//! Arbitrary-ratio resampler for real signals (audio), windowed-sinc with a lookup table.

use std::f64::consts::PI;

const TABLE_RES: usize = 64;

pub struct Resampler {
    /// Input samples advanced per output sample.
    step: f64,
    pos: f64,
    half: usize,
    table: Vec<f32>,
    /// Polyphase bank: the 2·half taps for each fraction p / TABLE_RES, p = 0..=TABLE_RES. An output
    /// between two phases blends theirs, which is the table interpolation done per tap.
    bank: Vec<f32>,
    history: Vec<f32>,
}

impl Resampler {
    pub fn new(in_rate: f64, out_rate: f64) -> Self {
        let step = in_rate / out_rate;
        // Cutoff in cycles per input sample, below the lower of the two Nyquist rates.
        let fc = 0.45 * (1.0 / step).min(1.0);
        let half = (8.0 / (2.0 * fc)).ceil() as usize;
        let table = (0..=half * TABLE_RES)
            .map(|i| {
                let x = i as f64 / TABLE_RES as f64;
                let sinc = if x == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * x).sin() / (PI * x) };
                let w = x / half as f64; // 0..1 from the centre
                let blackman = 0.42 + 0.5 * (PI * w).cos() + 0.08 * (2.0 * PI * w).cos();
                (sinc * blackman) as f32
            })
            .collect();
        let mut r = Self { step, pos: half as f64, half, table, bank: Vec::new(), history: vec![0.0; half] };
        let h = half as isize;
        r.bank = (0..=TABLE_RES)
            .flat_map(|p| ((1 - h)..=h).map(move |j| (p, j)))
            .map(|(p, j)| r.kernel(j as f64 - p as f64 / TABLE_RES as f64))
            .collect();
        r
    }

    fn kernel(&self, x: f64) -> f32 {
        let t = x.abs() * TABLE_RES as f64;
        let i = t as usize;
        if i + 1 >= self.table.len() {
            return 0.0;
        }
        let f = (t - i as f64) as f32;
        self.table[i] * (1.0 - f) + self.table[i + 1] * f
    }

    /// Appends resampled output to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.history.extend_from_slice(input);
        let taps = 2 * self.half;
        while self.pos as usize + self.half < self.history.len() {
            let center = self.pos.floor() as usize;
            let t = (self.pos - center as f64) * TABLE_RES as f64;
            let (p, f) = (t as usize, (t - t.floor()) as f32);
            let x = &self.history[center + 1 - self.half..][..taps];
            let dot = |p: usize| x.iter().zip(&self.bank[p * taps..][..taps]).map(|(a, b)| a * b).sum::<f32>();
            out.push(if f == 0.0 { dot(p) } else { dot(p) * (1.0 - f) + dot(p + 1) * f });
            self.pos += self.step;
        }
        // Keep `half` samples before the next position for the left side of the kernel.
        let drop = (self.pos.floor() as usize).saturating_sub(self.half).min(self.history.len());
        self.history.drain(..drop);
        self.pos -= drop as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * PI * freq * i as f64 / rate).sin() as f32).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn keeps_rate_ratio_and_amplitude() {
        for (inr, outr) in [(12_000.0, 48_000.0), (250_000.0, 48_000.0), (62_500.0, 48_000.0)] {
            let mut r = Resampler::new(inr, outr);
            let mut out = Vec::new();
            for c in sine(1000.0, inr, inr as usize).chunks(1000) {
                r.process(c, &mut out);
            }
            assert!((out.len() as f64 - outr).abs() < 200.0, "{inr}->{outr}: {}", out.len());
            // Compare against an ideal 1 kHz sine at the output rate, skipping the filter delay.
            let rms_out = rms(&out[1000..]);
            assert!((rms_out - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "{inr}->{outr}: rms {rms_out}");
        }
    }

    /// The bank gives what the kernel gives evaluated tap by tap.
    #[test]
    fn polyphase_bank_matches_the_kernel() {
        let input: Vec<f32> = (0..5000).map(|i| ((i * 7919 % 1000) as f32 / 500.0) - 1.0).collect();
        let mut r = Resampler::new(44_100.0, 48_000.0);
        let mut out = Vec::new();
        r.process(&input, &mut out);
        let r = Resampler::new(44_100.0, 48_000.0);
        let mut padded = vec![0.0; r.half];
        padded.extend_from_slice(&input);
        let half = r.half as isize;
        for (k, &got) in out.iter().enumerate() {
            let pos = r.half as f64 + k as f64 * r.step;
            let (center, frac) = (pos.floor() as isize, pos.fract());
            let want: f32 = ((1 - half)..=half).map(|j| padded[(center + j) as usize] * r.kernel(j as f64 - frac)).sum();
            assert!((got - want).abs() < 1e-4, "{k}: {got} vs {want}");
        }
    }

    #[test]
    fn rejects_above_output_nyquist() {
        let mut r = Resampler::new(250_000.0, 48_000.0);
        let mut out = Vec::new();
        r.process(&sine(40_000.0, 250_000.0, 250_000), &mut out);
        assert!(rms(&out[1000..]) < 0.01);
    }
}
