//! Arbitrary-ratio resampler for real signals (audio), windowed-sinc with a lookup table.

use std::f64::consts::PI;

const TABLE_RES: usize = 64;

pub struct Resampler {
    /// Input samples advanced per output sample.
    step: f64,
    pos: f64,
    half: usize,
    table: Vec<f32>,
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
        Self { step, pos: half as f64, half, table, history: vec![0.0; half] }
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
        let half = self.half as isize;
        while self.pos as usize + self.half < self.history.len() {
            let center = self.pos.floor() as isize;
            let frac = self.pos - center as f64;
            let mut acc = 0.0;
            for j in (1 - half)..=half {
                acc += self.history[(center + j) as usize] * self.kernel(j as f64 - frac);
            }
            out.push(acc);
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

    #[test]
    fn rejects_above_output_nyquist() {
        let mut r = Resampler::new(250_000.0, 48_000.0);
        let mut out = Vec::new();
        r.process(&sine(40_000.0, 250_000.0, 250_000), &mut out);
        assert!(rms(&out[1000..]) < 0.01);
    }
}
