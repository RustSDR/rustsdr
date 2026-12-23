//! Front end shared by DVB-S and DVB-S2: integer decimation to about three samples per symbol,
//! power normalisation and the polyphase clock sync (RRC matched filter, roll-off 0.35) giving
//! one symbol per output. The carrier is left to each receiver: DVB-S2 measures it on its
//! headers, DVB-S with the fourth power of its QPSK symbols (a band-edge FLL here wandered by
//! a few per cent of the symbol rate at 10 dB).

use num_complex::Complex32;
use sdr_dsp::Decimator;
use sdr_dsp::sync::PfbClockSync;

pub struct Front {
    dec: Decimator,
    power: f32,
    clock: PfbClockSync,
    x: Vec<Complex32>,
}

impl Front {
    /// `None` if the input has fewer than 1.5 samples per symbol.
    pub fn new(input_rate: f64, symbol_rate: f64) -> Option<Self> {
        if input_rate < 1.5 * symbol_rate {
            return None;
        }
        let factor = ((input_rate / (3.0 * symbol_rate)).floor() as usize).max(1);
        let sps = (input_rate / factor as f64 / symbol_rate) as f32;
        Some(Self { dec: Decimator::new(factor), power: 0.0, clock: PfbClockSync::new(sps, 0.35, 32, 0.01), x: Vec::new() })
    }

    /// Appends symbols to `out`.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        self.x.clear();
        self.dec.process(iq, &mut self.x);
        for s in &mut self.x {
            let p = s.norm_sqr();
            if self.power == 0.0 {
                self.power = p.max(1e-12);
            }
            self.power += (p - self.power) * 1e-3;
            *s /= self.power.sqrt().max(1e-9);
        }
        self.clock.process(&self.x, out);
    }
}
