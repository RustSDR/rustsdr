//! The noise bridge scene, for the antenna analyser's "Use the radio": a wideband noise source
//! into a return-loss bridge, the radio on the bridge's reflected port, and on its DUT port one of
//! the demo analyser's loads (`sdr_vna::sim::Load`: a 20 m dipole on 10 m of coax, an open, a short
//! or a 50 Ω load). What comes back is the noise shaped by the load's reflection plus the bridge's
//! own leak (its directivity, about 36 dB), on top of the radio's noise. The radio settings
//! `noise_bridge` (which load, or null for the normal demo) and `noise_source` (on or off) switch it.

use rustfft::{Fft, FftPlanner};
use sdr_core::Complex32;
use sdr_vna::sim::Load;
use std::sync::Arc;

/// The setting's names for the loads.
pub const LOADS: [(&str, Load); 4] = [("dipole", Load::Dipole), ("open", Load::Open), ("short", Load::Short), ("load", Load::Matched)];
/// The noise source through the bridge with an open on its port, rms: about 35 dB above the radio's noise.
const RMS: f32 = 0.24;
/// The bridge's leak from its input to its reflected port, as a reflection.
const LEAK: f64 = 0.015;
const N: usize = 1024;

pub struct Bridge {
    pub load: Load,
    pub source: bool,
    /// Gain per FFT bin for (centre, rate, load).
    shape: Vec<f32>,
    shaped_for: Option<(f64, f64, Load)>,
    ready: Vec<Complex32>,
    ifft: Arc<dyn Fft<f32>>,
    rng: u64,
}

impl Bridge {
    pub fn new(load: Load) -> Self {
        let ifft = FftPlanner::new().plan_fft_inverse(N);
        Self { load, source: true, shape: Vec::new(), shaped_for: None, ready: Vec::new(), ifft, rng: 0x2545_F491_4F6C_DD1D }
    }

    pub fn name(&self) -> &'static str {
        LOADS.iter().find(|l| l.1 == self.load).map_or("dipole", |l| l.0)
    }

    fn uniform(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    /// Adds what the bridge sends the radio, tuned to `freq` at `rate`.
    pub fn add(&mut self, buf: &mut [Complex32], freq: f64, rate: f64) {
        if !self.source {
            return;
        }
        if self.shaped_for != Some((freq, rate, self.load)) {
            let bin = |k: usize| freq + if k < N / 2 { k as f64 } else { k as f64 - N as f64 } * rate / N as f64;
            self.shape = (0..N).map(|k| (sdr_vna::C64::new(LEAK, 0.0) + self.load.gamma(bin(k))).norm() as f32 * RMS / (N as f32).sqrt()).collect();
            (self.shaped_for, self.ready) = (Some((freq, rate, self.load)), Vec::new());
        }
        for s in buf {
            if self.ready.is_empty() {
                // White noise with each bin's gain, back to samples.
                let mut x: Vec<Complex32> = (0..N).map(|k| {
                    let (u, v) = (self.uniform(), self.uniform());
                    Complex32::from_polar((-u.ln()).sqrt() * self.shape[k], std::f32::consts::TAU * v)
                }).collect();
                self.ifft.process(&mut x);
                self.ready = x;
            }
            *s += self.ready.pop().unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mean power of `n` samples tuned to `hz`, in a 100 kHz view so the load's reflection is flat across it.
    fn power(b: &mut Bridge, hz: f64) -> f64 {
        let mut buf = vec![Complex32::default(); 1 << 16];
        b.add(&mut buf, hz, 100e3);
        buf.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / buf.len() as f64
    }

    #[test]
    fn reflected_noise_follows_the_load() {
        let mut b = Bridge::new(Load::Open);
        let open = power(&mut b, 14.2e6);
        assert!((open / f64::from(RMS * RMS) - (1.0 + LEAK).powi(2)).abs() < 0.05, "{open}");
        b.load = Load::Matched;
        let load = power(&mut b, 14.2e6);
        assert!((10.0 * (open / load).log10() - 36.6).abs() < 0.5, "directivity {open} / {load}");
        // The dipole matches best at its resonance and reflects far more away from it.
        b.load = Load::Dipole;
        let (at, off) = (power(&mut b, 14.2e6), power(&mut b, 13.5e6));
        assert!(at < open * 0.02 && off > at * 10.0, "{at} {off}");
        b.source = false;
        assert_eq!(power(&mut b, 14.2e6), 0.0);
        assert_eq!(b.name(), "dipole");
    }

    #[test]
    fn the_radio_settings_switch_it() {
        use sdr_core::Device;
        let mut d = crate::DemoDevice::at(0.0);
        assert!(d.set_settings(serde_json::json!({ "noise_bridge": "attic" })).is_err());
        d.set_settings(serde_json::json!({ "noise_bridge": "open", "noise_source": false })).unwrap();
        assert_eq!((d.settings()["noise_bridge"].as_str(), d.settings()["noise_source"].as_bool()), (Some("open"), Some(false)));
        // With the source off only the radio's own noise is left, far below an open's.
        let mut buf = vec![Complex32::default(); 4096];
        d.read(&mut buf).unwrap();
        let p = |b: &[Complex32]| b.iter().map(|s| s.norm_sqr()).sum::<f32>() / b.len() as f32;
        let off = p(&buf);
        d.set_settings(serde_json::json!({ "noise_source": true })).unwrap();
        d.read(&mut buf).unwrap();
        assert!(p(&buf) > 1000.0 * off, "{} vs {off}", p(&buf));
        d.set_settings(serde_json::json!({ "noise_bridge": null })).unwrap();
        assert!(d.settings()["noise_bridge"].is_null());
    }
}
