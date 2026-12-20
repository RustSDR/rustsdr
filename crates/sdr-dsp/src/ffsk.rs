//! 1200 baud FFSK, the data modem of analog two-way radio (MDC1200, FleetSync, MPT 1327):
//! 1200 Hz sends a one, 1800 Hz a zero, so a bit holds one or one and a half tone cycles.
//! The tone correlator and zero-crossing clock of [`crate::packet`] give one soft bit per baud.

use crate::packet::{ToneDiscriminator, ZeroCrossingClock};
use std::f64::consts::TAU;

pub const BAUD: f64 = 1200.0;
pub const ONE_HZ: f64 = 1200.0;
pub const ZERO_HZ: f64 = 1800.0;

pub struct FfskDemod {
    tones: ToneDiscriminator,
    clock: ZeroCrossingClock,
    soft: Vec<f32>,
}

impl FfskDemod {
    pub fn new(rate: f64) -> Self {
        Self { tones: ToneDiscriminator::new(rate, ONE_HZ, ZERO_HZ, BAUD), clock: ZeroCrossingClock::new(rate, BAUD), soft: Vec::new() }
    }

    /// Appends one soft bit per baud to `bits`: positive for a one, its size the certainty.
    pub fn process(&mut self, audio: &[f32], bits: &mut Vec<f32>) {
        self.soft.clear();
        self.tones.process(audio, &mut self.soft);
        self.clock.process(&self.soft, bits);
    }
}

/// Phase-continuous FFSK audio (peak 1) at `rate`, for tests and the demo radio.
pub fn modulate(bits: impl IntoIterator<Item = bool>, rate: f64) -> Vec<f32> {
    let (mut out, mut phase, mut t) = (Vec::new(), 0f64, 0f64);
    for b in bits {
        let step = TAU * if b { ONE_HZ } else { ZERO_HZ } / rate;
        t += rate / BAUD;
        while (out.len() as f64) < t {
            out.push(phase.sin() as f32);
            phase = (phase + step) % TAU;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_round_trip_at_8k_and_48k() {
        let bits: Vec<bool> = (0..400u32).map(|i| ((i * 7919) >> 3) & 1 == 1).collect();
        for rate in [8_000.0, 48_000.0] {
            let mut x = 0x1234_5678u32;
            let audio: Vec<f32> = modulate(bits.iter().copied(), rate)
                .into_iter()
                .map(|a| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    a + (x as f32 / u32::MAX as f32 - 0.5)
                })
                .collect();
            let mut demod = FfskDemod::new(rate);
            let mut soft = Vec::new();
            for chunk in audio.chunks(333) {
                demod.process(chunk, &mut soft);
            }
            let got: Vec<bool> = soft.iter().map(|&s| s > 0.0).collect();
            // The clock settles within the first bits; the rest must be found whole.
            let tail = &bits[100..300];
            assert!(got.windows(tail.len()).any(|w| w == tail), "rate {rate}");
        }
    }
}
