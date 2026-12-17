//! DTMF (ITU-T Q.23 tones, Q.24-style reception): one low-group and one high-group tone per key.
//! Goertzel filters over 25.6 ms windows every 3.2 ms; a key counts once six windows in a row
//! agree, so tones of 40 ms and more are accepted and tones of 20 ms are not.

use crate::tone::{ac_power, goertzel, goertzel_coef};

pub const LOW: [f64; 4] = [697.0, 770.0, 852.0, 941.0];
pub const HIGH: [f64; 4] = [1209.0, 1336.0, 1477.0, 1633.0];
/// Keys by (low tone, high tone).
pub const KEYS: [[char; 4]; 4] = [
    ['1', '2', '3', 'A'],
    ['4', '5', '6', 'B'],
    ['7', '8', '9', 'C'],
    ['*', '0', '#', 'D'],
];
/// The high tone may be this much louder than the low one (pre-emphasis, line tilt)…
pub const MAX_TWIST_DB: f32 = 8.0;
/// …and the low tone this much louder than the high one.
pub const MAX_REVERSE_TWIST_DB: f32 = 4.0;

/// The (low, high) tone pair of a key.
pub fn tones(key: char) -> Option<(f64, f64)> {
    let k = key.to_ascii_uppercase();
    (0..16)
        .find(|i| KEYS[i / 4][i % 4] == k)
        .map(|i| (LOW[i / 4], HIGH[i % 4]))
}

pub struct DtmfDetector {
    coef: [f32; 8],
    buf: Vec<f32>,
    n: usize,
    hop: usize,
    cand: Option<char>,
    count: u32,
    held: Option<char>,
}

impl DtmfDetector {
    pub fn new(sample_rate: f64) -> Self {
        let n = (sample_rate * 0.0256).round() as usize;
        Self {
            coef: std::array::from_fn(|i| goertzel_coef(if i < 4 { LOW[i] } else { HIGH[i - 4] }, sample_rate)),
            buf: Vec::with_capacity(n),
            n,
            hop: (n / 8).max(1),
            cand: None,
            count: 0,
            held: None,
        }
    }

    /// The key being held right now, if any.
    pub fn held(&self) -> Option<char> {
        self.held
    }

    /// Appends each new key press to `out`.
    pub fn process(&mut self, audio: &[f32], out: &mut String) {
        for &x in audio {
            self.buf.push(x);
            if self.buf.len() < self.n {
                continue;
            }
            let key = self.key(&self.buf);
            self.buf.drain(..self.hop);
            if key == self.cand {
                self.count += 1;
            } else {
                (self.cand, self.count) = (key, 1);
            }
            if self.count == 6 && self.cand != self.held {
                self.held = self.cand;
                out.extend(self.cand);
            }
        }
    }

    /// The key in one window, if one low and one high tone carry most of its power within the twist limits.
    fn key(&self, w: &[f32]) -> Option<char> {
        let p = self.coef.map(|c| goertzel(w, c));
        let best = |g: &[f32]| (0..4).fold(0, |b, i| if g[i] > g[b] { i } else { b });
        let (r, c) = (best(&p[..4]), best(&p[4..]));
        let (lo, hi) = (p[r], p[4 + c]);
        let twist = 10.0 * (hi / lo.max(1e-20)).log10();
        // A sine of amplitude A carries A²/2.
        ((lo + hi) / 2.0 > 0.6 * ac_power(w) && (-MAX_REVERSE_TWIST_DB..=MAX_TWIST_DB).contains(&twist))
            .then_some(KEYS[r][c])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: f64 = 8_000.0;

    /// Keys of `on` s with `off` s pauses; high tone `twist_db` louder than the low one; plus noise.
    fn keys(s: &str, on: f64, off: f64, twist_db: f64, noise: f32) -> Vec<f32> {
        let mut seed = 0x9E37_79B9u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 - 0.5
        };
        let g = 10f64.powf(twist_db / 20.0);
        let mut x = vec![0.0; (off * RATE) as usize];
        for k in s.chars() {
            let (lo, hi) = tones(k).unwrap();
            x.extend((0..(on * RATE) as usize).map(|i| {
                let t = i as f64 / RATE;
                (0.3 * ((TAU * lo * t).sin() + g * (TAU * hi * t).sin())) as f32
            }));
            x.extend(std::iter::repeat_n(0.0, (off * RATE) as usize));
        }
        // Sum of 4 uniforms: std ≈ 0.577 × noise.
        x.iter().map(|v| v + noise * (0..4).map(|_| rnd()).sum::<f32>()).collect()
    }

    fn detect(x: &[f32]) -> String {
        let mut d = DtmfDetector::new(RATE);
        let mut out = String::new();
        for c in x.chunks(333) {
            d.process(c, &mut out);
        }
        out
    }

    const ALL: &str = "123A456B789C*0#D";

    #[test]
    fn all_sixteen_keys_clean_and_in_noise() {
        assert_eq!(detect(&keys(ALL, 0.05, 0.05, 0.0, 0.0)), ALL);
        // Tones 0.3 each (power 0.09) against noise power ≈ 0.33 × 0.3² = 0.03: about 5 dB SNR.
        assert_eq!(detect(&keys(ALL, 0.06, 0.06, 0.0, 0.3)), ALL);
        assert_eq!(detect(&keys("1199", 0.05, 0.05, 0.0, 0.1)), "1199");
    }

    #[test]
    fn twist_limits() {
        assert_eq!(detect(&keys(ALL, 0.05, 0.05, 6.0, 0.0)), ALL);
        assert_eq!(detect(&keys(ALL, 0.05, 0.05, -3.0, 0.0)), ALL);
        assert_eq!(detect(&keys(ALL, 0.05, 0.05, 12.0, 0.0)), "");
        assert_eq!(detect(&keys(ALL, 0.05, 0.05, -7.0, 0.0)), "");
    }

    #[test]
    fn duration_limits() {
        assert_eq!(detect(&keys("147", 0.04, 0.04, 0.0, 0.0)), "147");
        assert_eq!(detect(&keys("147", 0.02, 0.04, 0.0, 0.0)), "");
        // A single tone (or speech-like single tones) is not a key.
        let one: Vec<f32> = (0..8000).map(|i| (TAU * 941.0 * i as f64 / RATE).sin() as f32).collect();
        assert_eq!(detect(&one), "");
    }
}
