//! Passive bistatic radar from two coherent channels: a reference (the illuminator, received
//! directly) and a surveillance channel (echoes). Pipeline per coherent processing interval (CPI):
//! `eca` (or `nlms`) removes the direct path and clutter, `caf` makes a delay-Doppler map, `cfar`
//! picks detections, `Tracker` follows them. `geometry` and `truth` give the expected bistatic
//! range and Doppler of ADS-B aircraft. Notes and sources: docs/specs/radar.md.

pub mod caf;
pub mod cfar;
pub mod eca;
pub mod geometry;
pub mod gmsk;
pub mod iq;
pub mod ld2450;
pub mod pipeline;
pub mod recording;
pub mod render;
pub mod track;

pub use caf::{Map, caf};
pub use cfar::{Detection, cfar};
pub use eca::{eca, nlms};
pub use pipeline::{Cpi, Params, Pipeline};
pub use track::{Track, Tracker};

/// Speed of light, m/s.
pub const C: f64 = 299_792_458.0;

/// One-receiver passive radar: the transmitter's signal regenerated from what one antenna hears.
/// FM is constant-envelope, so scaling every sample to unit magnitude keeps the transmitter's phase
/// and drops the amplitude ripple the echoes add. Used as the reference, it leaves about half of
/// each echo's power (the in-phase part) in the surveillance after cancellation: enough to show
/// echoes, weaker than with a second antenna pointed at the transmitter.
pub fn regenerate_fm(x: &[sdr_core::Complex32]) -> Vec<sdr_core::Complex32> {
    x.iter().map(|z| {
        let m = z.norm();
        if m > 0.0 { z / m } else { sdr_core::Complex32::default() }
    }).collect()
}

/// Synthetic two-channel scenes for tests and demos.
pub mod synth {
    use sdr_core::Complex32;

    /// xorshift64*: deterministic noise for the synthetic scenes.
    pub struct Rng(pub u64);
    impl Rng {
        pub fn uniform(&mut self) -> f32 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 + 0.5) / (1u64 << 24) as f32
        }
        /// Complex Gaussian, unit power.
        pub fn cgauss(&mut self) -> Complex32 {
            let (u, v) = (self.uniform(), self.uniform());
            let r = (-u.ln()).sqrt();
            Complex32::from_polar(r, std::f32::consts::TAU * v)
        }
    }

    /// Reference = noise-like illuminator. Surveillance = direct path (0 dB) + two clutter echoes
    /// (-10/-20 dB at 3 and 11 samples) + a target (-50 dB, `delay` samples, `doppler` Hz) + noise
    /// (-30 dB). Also returns the target + noise part alone, to measure what cancellation leaves.
    pub fn scene3(
        n: usize,
        fs: f64,
        delay: usize,
        doppler: f64,
        seed: u64,
    ) -> (Vec<Complex32>, Vec<Complex32>, Vec<Complex32>) {
        let mut rng = Rng(seed);
        let x: Vec<Complex32> = (0..n).map(|_| rng.cgauss()).collect();
        let at = |i: usize, d: usize| {
            if i >= d {
                x[i - d]
            } else {
                Complex32::default()
            }
        };
        let amp = |db: f32| 10f32.powf(db / 20.0);
        let mut s = Vec::with_capacity(n);
        let mut rest = Vec::with_capacity(n);
        for i in 0..n {
            let ph = std::f64::consts::TAU * doppler * i as f64 / fs;
            let r = at(i, delay) * Complex32::from_polar(amp(-50.0), ph as f32)
                + rng.cgauss() * amp(-30.0);
            let clutter = at(i, 0) * Complex32::new(0.8, 0.6)
                + at(i, 3) * amp(-10.0)
                + at(i, 11) * Complex32::new(0.0, amp(-20.0));
            s.push(clutter + r);
            rest.push(r);
        }
        (x, s, rest)
    }

    pub fn scene(
        n: usize,
        fs: f64,
        delay: usize,
        doppler: f64,
        seed: u64,
    ) -> (Vec<Complex32>, Vec<Complex32>) {
        let (x, s, _) = scene3(n, fs, delay, doppler, seed);
        (x, s)
    }
}
