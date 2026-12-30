//! QPSK / OQPSK / BPSK demodulator: root-raised-cosine matched filter, AGC, Gardner timing
//! recovery with cubic interpolation, and a decision-directed Costas loop. Output is a soft-bit
//! stream interleaved I, Q, I, Q … (for OQPSK each Q is taken half a symbol after its I; for BPSK
//! the pair is the symbol, the data in I). Used by the Meteor LRPT decoder, the cubesat BPSK
//! receivers and the flowgraph's PSK demod block.

use crate::{Fir, rrc_taps};
use num_complex::Complex32;
use std::f32::consts::TAU;

/// Proportional and integral gains of a second-order loop with noise bandwidth `bn`
/// (per update) and damping 0.707.
pub fn loop_gains(bn: f32) -> (f32, f32) {
    let z = std::f32::consts::FRAC_1_SQRT_2;
    let th = bn / (z + 0.25 / z);
    let d = 1.0 + 2.0 * z * th + th * th;
    (4.0 * z * th / d, 4.0 * th * th / d)
}

pub struct Psk {
    oqpsk: bool,
    bpsk: bool,
    sps: f32,
    fir: Fir,
    buf: Vec<Complex32>,
    /// Next interpolation instant, as an index into `buf`.
    t: f32,
    mid_next: bool,
    period_adj: f32,
    power: f32,
    phase: f32,
    freq: f32,
    prev_on: Complex32,
    mid: Complex32,
    prev_mid: Complex32,
    gains: ((f32, f32), (f32, f32)),
    /// Gain of the frequency aid (BPSK 0.02, QPSK 0.002).
    aid: f32,
    level: f32,
    spread: f32,
    prev4: Complex32,
}

impl Psk {
    pub fn new(sample_rate: f64, symbol_rate: f64, oqpsk: bool) -> Self {
        // Meteor LRPT pulse shaping: RRC, roll-off 0.6.
        Self::with_rolloff(sample_rate, symbol_rate, oqpsk, 0.6)
    }

    /// BPSK with an RRC roll-off of 0.35. The frequency pulls in from up to about a fifth of the
    /// symbol rate. Each symbol is pushed as (I, Q).
    pub fn bpsk(sample_rate: f64, symbol_rate: f64) -> Self {
        Self::bpsk_rolloff(sample_rate, symbol_rate, 0.35)
    }

    /// BPSK with another RRC roll-off (IEEE 802.15.4's sub-GHz BPSK sends raised-cosine pulses, roll-off 1).
    pub fn bpsk_rolloff(sample_rate: f64, symbol_rate: f64, rolloff: f32) -> Self {
        Self { bpsk: true, aid: 0.02, ..Self::with_rolloff(sample_rate, symbol_rate, false, rolloff) }
    }

    fn with_rolloff(sample_rate: f64, symbol_rate: f64, oqpsk: bool, rolloff: f32) -> Self {
        let sps = (sample_rate / symbol_rate) as f32;
        let taps = rrc_taps(sps, rolloff, 5.0)
            .into_iter()
            .map(|t| Complex32::new(t, 0.0))
            .collect();
        Self {
            oqpsk,
            bpsk: false,
            sps,
            fir: Fir::new(taps),
            buf: Vec::new(),
            t: 1.0,
            mid_next: false,
            period_adj: 0.0,
            power: 0.0,
            phase: 0.0,
            freq: 0.0,
            prev_on: Complex32::default(),
            mid: Complex32::default(),
            prev_mid: Complex32::default(),
            gains: (loop_gains(0.01), loop_gains(0.02)),
            aid: 0.002,
            level: 0.0,
            spread: 1.0,
            prev4: Complex32::default(),
        }
    }

    /// Noise bandwidths (per symbol) of the timing and carrier loops; 0.01 and 0.02 at the start.
    pub fn set_loop_bandwidths(&mut self, timing: f32, carrier: f32) {
        self.gains = (loop_gains(timing), loop_gains(carrier));
    }

    /// Gain of the frequency-locked aid; 0 turns it off when the carrier is already on frequency
    /// (its noise makes a weak signal's phase wander and slip).
    pub fn set_freq_aid(&mut self, gain: f32) {
        self.aid = gain;
    }

    /// The frequency aid's gain.
    pub fn freq_aid(&self) -> f32 {
        self.aid
    }

    /// Estimated symbol SNR in dB from the spread of |I|, |Q| around their mean.
    pub fn snr_db(&self) -> f32 {
        10.0 * (self.level * self.level / self.spread.max(1e-9)).log10()
    }

    /// Demodulates `iq`, appending soft bits to `soft`.
    pub fn process(&mut self, iq: &[Complex32], soft: &mut Vec<f32>) {
        let start = self.buf.len();
        self.buf.extend_from_slice(iq);
        self.fir.process(&mut self.buf[start..]);
        for x in &mut self.buf[start..] {
            let p = x.norm_sqr();
            if self.power == 0.0 {
                self.power = p.max(1e-12);
            }
            self.power += (p - self.power) * 2e-3;
            *x /= self.power.sqrt().max(1e-9);
        }
        let ((tkp, tki), (ckp, cki)) = self.gains;
        while (self.t as usize) + 2 < self.buf.len() {
            let i = self.t as usize;
            let mu = self.t - i as f32;
            let p = &self.buf[i - 1..i + 3];
            let y = cubic(p, mu) * Complex32::from_polar(1.0, -self.phase);
            self.phase = (self.phase + self.freq * 0.5) % TAU;
            let half = (self.sps + self.period_adj) * 0.5;
            if self.mid_next {
                self.prev_mid = self.mid;
                self.mid = y;
                if self.oqpsk {
                    soft.push(y.im);
                }
                self.t += half;
            } else {
                let e = if self.oqpsk {
                    (self.prev_on.re - y.re) * self.mid.re
                        + (self.prev_mid.im - self.mid.im) * self.prev_on.im
                } else {
                    ((self.prev_on - y) * self.mid.conj()).re
                };
                let e = e.clamp(-1.0, 1.0);
                // A cubesat's symbol clock is good to well under 0.5 %; a tighter bound keeps
                // the integrator from wandering far in the noise between BPSK bursts.
                let lim = if self.bpsk { 0.005 } else { 0.02 } * self.sps;
                self.period_adj = (self.period_adj + tki * e * self.sps).clamp(-lim, lim);
                self.t += half + tkp * e * self.sps;

                let (si, sq) = if self.oqpsk {
                    (y.re, self.mid.im)
                } else {
                    (y.re, y.im)
                };
                if self.bpsk {
                    let ec = (si.signum() * sq).clamp(-1.0, 1.0);
                    // Frequency aid from the 2nd power (data stripped), ten times faster than
                    // QPSK's for short preambles at low baud rates. It cannot tell f from
                    // f ± symbol_rate/2, so the loop stays within ±1.4 rad per symbol.
                    let z2 = Complex32::new(si, sq).powi(2);
                    let fe = (z2 * self.prev4.conj()).arg() * 0.5;
                    self.prev4 = z2;
                    self.freq = (self.freq + cki * ec + self.aid * fe).clamp(-1.4, 1.4);
                    self.phase += ckp * ec;
                } else {
                    let ec = (si.signum() * sq - sq.signum() * si).clamp(-1.0, 1.0);
                    // Frequency-locked aid: the 4th power strips QPSK data; its rotation per symbol
                    // is 4× the residual frequency (pulls in up to ±symbol_rate/8).
                    let z4 = Complex32::new(si, sq).powi(4);
                    let fe = (z4 * self.prev4.conj()).arg() * 0.25;
                    self.prev4 = z4;
                    self.freq = (self.freq + cki * ec + self.aid * fe).clamp(-0.7, 0.7);
                    self.phase += ckp * ec;
                }

                let a = (si.abs() + sq.abs()) * 0.5;
                self.level += (a - self.level) * 0.01;
                self.spread += ((si.abs() - self.level).powi(2) - self.spread) * 0.01;

                soft.push(y.re);
                if !self.oqpsk {
                    soft.push(y.im);
                }
                self.prev_on = y;
            }
            self.mid_next = !self.mid_next;
        }
        let drop = (self.t as usize).saturating_sub(1).min(self.buf.len());
        self.buf.drain(..drop);
        self.t -= drop as f32;
    }
}

/// Catmull-Rom interpolation between p[1] and p[2].
pub fn cubic(p: &[Complex32], mu: f32) -> Complex32 {
    let (p0, p1, p2, p3) = (p[0], p[1], p[2], p[3]);
    p1 + (p2 - p0 + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3 + ((p1 - p2) * 3.0 + p3 - p0) * mu) * mu)
        * (0.5 * mu)
}
