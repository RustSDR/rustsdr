//! π/4-DQPSK modem and downlink burst synchronisation (EN 300 392-2 §5, §9).
//!
//! The modulator renders each dibit as a constant-envelope phase ramp over one symbol (a continuous-
//! phase rendering of π/4-DQPSK). This keeps the envelope flat, so the demo radio — which models a
//! transmitter as an FM track — reproduces the exact phase trajectory, and a differential receiver
//! recovers the dibits. The spec's root-raised-cosine (α = 0.35) pulse shaping is therefore omitted.
// shortcut: constant-envelope rendering instead of RRC pulse shaping; the differential phase carries
// all the data, but a real matched RRC receiver (EN 300 392-2 §5.4) is needed for on-air weak signals.
//!
//! The dibit→phase-change table and the training-sequence bit patterns are EN 300 392-2 §5.5.2 /
//! §9.4.4 `[verify]`: the values here are self-consistent (encoder and decoder agree, so bursts
//! round-trip) but must be taken from those clauses before use against real equipment.

use num_complex::Complex32;
use std::f32::consts::{FRAC_PI_4, PI};

pub const SYM_RATE: f64 = 18_000.0;

/// A short run-in played before every burst so the receiver has signal (and a valid differential
/// reference) before the training sequence. On a continuous downlink the previous burst serves this
/// role; the run-in makes an isolated burst self-contained for tests and the demo.
pub const PREAMBLE: [u8; 8] = [0, 2, 0, 2, 0, 2, 0, 2];
/// Samples per symbol in the receiver's working stream.
pub const SPS: usize = 8;
/// The receiver's internal working rate: a small integer multiple of the symbol rate (spec §5).
pub const WORK_RATE: f64 = SYM_RATE * SPS as f64;

/// Phase increment for each dibit value (b0<<1 | b1), Gray-mapped.
// shortcut: EN 300 392-2 §5.5.2 Table defines this mapping; a receiver with it inverted produces
// bit-inverted output, so confirm against the clause.
const INC: [f32; 4] = [FRAC_PI_4, 3.0 * FRAC_PI_4, -FRAC_PI_4, -3.0 * FRAC_PI_4];

/// Which downlink burst a detected training sequence belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BurstKind {
    /// Synchronisation burst: BSCH (SYNC, 120 type-5 bits) then BNCH (SYSINFO, 216 type-5 bits).
    Sb,
    /// Normal downlink burst carrying one SCH/F signalling block (432 type-5 bits, both half-slots):
    /// enough for a MAC-RESOURCE with a CMCE call-control or SDS PDU without MAC fragmentation.
    Ndb,
    /// Traffic burst carrying one speech block (432 type-5 bits).
    Tch,
}

impl BurstKind {
    /// type-5 payload length in bits for this burst (what follows its training sequence).
    pub fn payload_bits(self) -> usize {
        match self {
            BurstKind::Sb => 120 + 216,
            BurstKind::Ndb => 432,
            BurstKind::Tch => 432,
        }
    }

    pub fn training(self) -> &'static [u8] {
        match self {
            // Distinct 12-symbol training patterns (the SB/NDB/TCH sync references).
            BurstKind::Sb => &[0, 1, 3, 2, 0, 1, 3, 2, 1, 2, 0, 3],
            BurstKind::Ndb => &[3, 2, 0, 1, 3, 2, 0, 1, 2, 1, 3, 0],
            BurstKind::Tch => &[1, 3, 0, 2, 1, 3, 0, 2, 3, 0, 1, 2],
        }
    }

    pub const ALL: [BurstKind; 3] = [BurstKind::Sb, BurstKind::Ndb, BurstKind::Tch];
}

/// Packs a type-5 bit slice into dibits (2 bits per symbol, b0 then b1).
pub fn bits_to_dibits(bits: &[bool]) -> Vec<u8> {
    bits.chunks(2)
        .map(|c| (c[0] as u8) << 1 | *c.get(1).unwrap_or(&false) as u8)
        .collect()
}

pub fn dibits_to_bits(dibits: &[u8]) -> Vec<bool> {
    dibits
        .iter()
        .flat_map(|&d| [d & 2 != 0, d & 1 != 0])
        .collect()
}

/// Modulates a dibit stream to complex baseband at `rate` (exactly `SYM_RATE` symbols/s, fractional
/// samples per symbol), offset by `offset` Hz. Each symbol's phase increment is spread linearly over
/// its duration, so the signal is constant-envelope and its phase integral over one symbol period is
/// that symbol's increment. Phase starts at 0 (sample 0 is the first symbol's differential anchor).
pub fn modulate(dibits: &[u8], rate: f64, offset: f64) -> Vec<Complex32> {
    let per_sample = SYM_RATE / rate; // symbols advanced per sample
    let total = (dibits.len() as f64 / per_sample).round() as usize;
    let doff = (std::f64::consts::TAU * offset / rate) as f32;
    let mut out = Vec::with_capacity(total + 1);
    let mut phase = 0.0f32;
    let mut carrier = 0.0f32;
    out.push(Complex32::from_polar(1.0, phase));
    for i in 0..total {
        let s = (i as f64 * per_sample) as usize;
        let d = dibits.get(s).copied().unwrap_or(0);
        phase += INC[d as usize] * per_sample as f32;
        carrier += doff;
        out.push(Complex32::from_polar(1.0, phase + carrier));
    }
    out
}

/// Nearest dibit to a measured phase increment.
fn decide(delta: f32) -> (u8, f32) {
    let mut best = (0u8, f32::INFINITY);
    for (d, &inc) in INC.iter().enumerate() {
        let mut e = (delta - inc).abs();
        if e > PI {
            e = (2.0 * PI - e).abs();
        }
        if e < best.1 {
            best = (d as u8, e);
        }
    }
    best
}

/// Streaming burst synchroniser: resamples IQ to `WORK_RATE`, and for each detected training
/// sequence returns the following payload bits, tagged by burst kind.
pub struct Demod {
    in_rate: f64,
    /// Fractional read position into the input for the linear resampler.
    frac: f64,
    last_in: Complex32,
    /// Resampled working stream, kept from `cursor` on.
    work: Vec<Complex32>,
    cursor: usize,
}

impl Demod {
    pub fn new(in_rate: f64) -> Self {
        Self {
            in_rate,
            frac: 0.0,
            last_in: Complex32::new(1.0, 0.0),
            work: Vec::new(),
            cursor: 0,
        }
    }

    /// Feeds IQ, returns any complete bursts found: (kind, payload type-5 bits).
    pub fn process(&mut self, iq: &[Complex32]) -> Vec<(BurstKind, Vec<bool>)> {
        let step = self.in_rate / WORK_RATE;
        for &x in iq {
            // Linear interpolate input onto the working grid.
            while self.frac < 1.0 {
                let a = self.frac as f32;
                self.work.push(self.last_in * (1.0 - a) + x * a);
                self.frac += step;
            }
            self.frac -= 1.0;
            self.last_in = x;
        }
        let mut out = Vec::new();
        self.scan(&mut out);
        // Drop consumed prefix, keeping a small guard before the cursor for the differential anchor.
        let keep_from = self.cursor.saturating_sub(SPS);
        if keep_from > 0 {
            self.work.drain(..keep_from);
            self.cursor -= keep_from;
        }
        out
    }

    /// Differential symbol decision at sampling instant `i`: the phase advance over exactly one
    /// symbol (`i - SPS` to `i`). Two points one symbol apart span exactly one symbol's phase change,
    /// so with the grid aligned to symbol centres this reads the symbol's increment directly.
    fn inc(&self, i: usize) -> (u8, f32) {
        let delta = (self.work[i] * self.work[i - SPS].conj()).arg();
        decide(delta)
    }

    /// Total decision error of `kind`'s training sequence sampled on the grid starting at `base`.
    fn training_err(&self, base: usize, kind: BurstKind) -> (bool, f32) {
        let mut all = true;
        let mut err = 0.0;
        for (j, &want) in kind.training().iter().enumerate() {
            let (d, e) = self.inc(base + j * SPS);
            all &= d == want;
            err += e;
        }
        (all, err)
    }

    fn scan(&mut self, out: &mut Vec<(BurstKind, Vec<bool>)>) {
        loop {
            let Some((base, kind)) = self.find_training() else {
                return;
            };
            let tlen = kind.training().len();
            let payload_syms = kind.payload_bits() / 2;
            // Sampling instant of the last payload symbol; wait if the stream does not reach it.
            let end = base + (tlen + payload_syms) * SPS;
            if end >= self.work.len() {
                return;
            }
            let pbase = base + tlen * SPS;
            let dibits: Vec<u8> = (0..payload_syms).map(|k| self.inc(pbase + k * SPS).0).collect();
            out.push((kind, dibits_to_bits(&dibits)));
            self.cursor = end;
        }
    }

    /// Finds the next training sequence at or after `cursor`, then refines its timing to the grid
    /// phase with the lowest decision error (centring payload sampling). Returns the sampling instant
    /// of the first training symbol and the burst kind. Every sample offset is tried, so sub-symbol
    /// timing is covered.
    fn find_training(&mut self) -> Option<(usize, BurstKind)> {
        let max_tlen = BurstKind::ALL.iter().map(|k| k.training().len()).max().unwrap();
        let limit = self.work.len().saturating_sub((max_tlen + 2) * SPS);
        while self.cursor < limit {
            let c = self.cursor;
            if c < SPS {
                self.cursor += 1;
                continue;
            }
            for kind in BurstKind::ALL {
                if !self.training_err(c, kind).0 {
                    continue;
                }
                // Refine over one symbol period around `c`; keep the lowest-error aligned grid.
                let mut best = (c, self.training_err(c, kind).1);
                for base in c..(c + SPS).min(limit) {
                    let (ok, err) = self.training_err(base, kind);
                    if ok && err < best.1 {
                        best = (base, err);
                    }
                }
                self.cursor = best.0;
                return Some((best.0, kind));
            }
            self.cursor += 1;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rand_bits(seed: u64, n: usize) -> Vec<bool> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x & 1 == 1
            })
            .collect()
    }

    /// A full burst (training + payload) modulates and demodulates back to the same payload bits,
    /// through a tuning offset and additive noise, at two input rates.
    #[test]
    fn burst_round_trips_off_air() {
        for rate in [WORK_RATE, 96_000.0] {
            let payload = rand_bits(7, BurstKind::Ndb.payload_bits());
            let mut dibits = PREAMBLE.to_vec();
            dibits.extend(BurstKind::Ndb.training());
            dibits.extend(bits_to_dibits(&payload));
            let sig = modulate(&dibits, rate, 900.0);
            // Silence, the burst, silence.
            let gap = vec![Complex32::default(); (rate / 100.0) as usize];
            let mut full = gap.clone();
            full.extend(&sig);
            full.extend(&gap);
            let mut x = 1u32;
            let mut noise = || {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.05
            };
            let iq: Vec<Complex32> =
                full.iter().map(|&s| s + Complex32::new(noise(), noise())).collect();
            let mut d = Demod::new(rate);
            let mut got = Vec::new();
            for chunk in iq.chunks(1024) {
                got.extend(d.process(chunk));
            }
            assert_eq!(got.len(), 1, "rate {rate}: one burst");
            assert_eq!(got[0].0, BurstKind::Ndb);
            assert_eq!(got[0].1, payload, "rate {rate}: payload recovered");
        }
    }
}
