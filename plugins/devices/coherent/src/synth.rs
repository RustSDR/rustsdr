//! Synthetic clock-shared receivers for tests: each channel's stream starts at its own offset into
//! a shared signal and carries its own phase, like RTL-SDRs that started streaming at different
//! moments with independently locked tuner PLLs.

use sdr_core::{Complex32, Device, DeviceInfo, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn splitmix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Unit-power complex Gaussian sample number `i` of stream `seed`.
pub fn gauss(seed: u64, i: u64) -> Complex32 {
    let h = splitmix(seed.wrapping_mul(0x1000_0000_01B3) ^ i);
    let u = ((h >> 40) as f32 + 0.5) / (1u64 << 24) as f32;
    let v = ((h & 0xFF_FFFF) as f32) / (1u64 << 24) as f32;
    Complex32::from_polar((-u.ln()).sqrt(), std::f32::consts::TAU * v)
}

pub fn noise(seed: u64, n: usize) -> Vec<Complex32> {
    (0..n as u64).map(|i| gauss(seed, i)).collect()
}

/// A shared scene. While the noise source is on, or a channel sits on the sync frequency, every
/// channel hears one strong common signal; otherwise its own noise plus a weaker common signal.
#[derive(Clone)]
pub struct Scene {
    seed: u64,
    noise: Arc<AtomicBool>,
    sync_at: Option<f64>,
}

impl Scene {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            noise: Arc::new(AtomicBool::new(false)),
            sync_at: None,
        }
    }
    /// The strong common signal exists only at this frequency (a broadcast sync signal).
    pub fn sync_only_at(mut self, hz: f64) -> Self {
        self.sync_at = Some(hz);
        self
    }
    pub fn noise_on(&self) -> bool {
        self.noise.load(Ordering::Relaxed)
    }
    /// Channel `c`, whose stream starts `start` samples into the scene, phase-rotated by `phase` rad.
    /// Its `bias_tee` setting switches the scene's noise source.
    pub fn device(&self, c: usize, start: u64, phase: f32) -> Box<dyn Device> {
        Box::new(Fake {
            scene: self.clone(),
            info: DeviceInfo {
                driver: "synth".into(),
                id: format!("ch{c}"),
                label: format!("synthetic channel {c}"),
            },
            own: 1000 + c as u64,
            pos: start,
            rot: Complex32::from_polar(1.0, phase),
            freq: 100e6,
            bias_tee: false,
        })
    }
}

struct Fake {
    scene: Scene,
    info: DeviceInfo,
    own: u64,
    pos: u64,
    rot: Complex32,
    freq: f64,
    bias_tee: bool,
}

impl Device for Fake {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        1e6
    }
    fn set_sample_rate(&mut self, _hz: f64) -> Result<()> {
        Ok(())
    }
    fn frequency(&self) -> f64 {
        self.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.freq = hz;
        Ok(())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let s = &self.scene;
        let strong = s.noise_on() || s.sync_at == Some(self.freq);
        for v in buf.iter_mut() {
            let (i, own) = (self.pos, gauss(self.own, self.pos));
            *v = if strong {
                gauss(s.seed, i) * self.rot + own * 0.05
            } else {
                gauss(s.seed ^ 0xABC, i) * self.rot * 0.5 + own
            };
            self.pos += 1;
        }
        Ok(buf.len())
    }
    fn settings(&self) -> serde_json::Value {
        serde_json::json!({ "bias_tee": self.bias_tee, "gain_db": null })
    }
    fn set_settings(&mut self, v: serde_json::Value) -> Result<()> {
        self.bias_tee = v["bias_tee"] == true;
        self.scene.noise.store(self.bias_tee, Ordering::Relaxed);
        Ok(())
    }
}
