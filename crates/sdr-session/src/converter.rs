//! Frequency converter in front of the radio (an LNB or an up/down-converter): the radio tunes
//! `f - converter_hz` and every frequency shown is the real one. Kept as the device setting
//! `converter_hz`, so it is saved per radio like the clock correction.

use sdr_core::{Complex32, Device, DeviceInfo, Result};
use serde_json::{Value, json};

pub struct Converter {
    inner: Box<dyn Device>,
    /// Real frequency minus the radio's frequency: +9.75e9 for a 9750 MHz LNB, -125e6 for a
    /// 125 MHz up-converter.
    lo: f64,
}

impl Converter {
    pub fn new(inner: Box<dyn Device>) -> Self {
        Self { inner, lo: 0.0 }
    }
}

impl Device for Converter {
    fn info(&self) -> &DeviceInfo {
        self.inner.info()
    }
    fn sample_rate(&self) -> f64 {
        self.inner.sample_rate()
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        self.inner.set_sample_rate(hz)
    }
    fn frequency(&self) -> f64 {
        self.inner.frequency() + self.lo
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.inner.set_frequency(hz - self.lo)
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.inner.read(buf)
    }
    fn sample_rates(&self) -> Vec<f64> {
        self.inner.sample_rates()
    }
    fn stale_after_retune(&self) -> usize {
        self.inner.stale_after_retune()
    }
    fn sweep_block(&self) -> usize {
        self.inner.sweep_block()
    }
    fn start_sweep(&mut self, first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> Result<()> {
        self.inner.start_sweep(first_hz - self.lo, step_hz, hops, blocks)
    }
    fn read_sweep(&mut self, buf: &mut [Complex32]) -> Result<f64> {
        Ok(self.inner.read_sweep(buf)? + self.lo)
    }
    fn stop_sweep(&mut self) -> Result<()> {
        self.inner.stop_sweep()
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        self.inner.frequency_ranges().into_iter().map(|(lo, hi)| ((lo + self.lo).max(0.0), hi + self.lo)).filter(|(lo, hi)| hi > lo).collect()
    }
    fn settings(&self) -> Value {
        let mut s = match self.inner.settings() {
            Value::Object(m) => Value::Object(m),
            _ => json!({}),
        };
        s["converter_hz"] = json!(self.lo);
        s
    }
    fn set_settings(&mut self, mut settings: Value) -> Result<()> {
        // The radio keeps its own frequency; only what is shown moves with the converter.
        if let Some(lo) = settings.as_object_mut().and_then(|m| m.remove("converter_hz")).and_then(|v| v.as_f64()) {
            self.lo = lo;
        }
        match &settings {
            Value::Object(m) if m.is_empty() => Ok(()),
            Value::Null => Ok(()),
            _ => self.inner.set_settings(settings),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(f64);
    impl Device for Fake {
        fn info(&self) -> &DeviceInfo {
            unimplemented!()
        }
        fn sample_rate(&self) -> f64 {
            1e6
        }
        fn set_sample_rate(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.0
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            self.0 = hz;
            Ok(())
        }
        fn read(&mut self, _: &mut [Complex32]) -> Result<usize> {
            Ok(0)
        }
    }

    #[test]
    fn lnb_shifts_tuning_and_display() {
        let mut c = Converter::new(Box::new(Fake(739.5e6)));
        // A settings-less radio accepts the converter alone.
        c.set_settings(json!({ "converter_hz": 9_750e6 })).unwrap();
        assert_eq!(c.frequency(), 10_489.5e6);
        c.set_frequency(10_489.55e6).unwrap();
        assert_eq!(c.inner.frequency(), 739.55e6);
        assert_eq!(c.settings()["converter_hz"], 9_750e6);
        assert!(c.set_settings(json!({ "ppm": 3 })).is_err(), "other keys still reach the radio");
    }
}
