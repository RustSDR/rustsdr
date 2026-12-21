//! π/4-DQPSK modem and continuous-downlink slot synchronisation (EN 300 392-2 §5, §9).
//!
//! The training sequences, frequency-correction field, burst layouts and phase-adjustment ranges are
//! ported from osmo-tetra `src/phy/tetra_burst.c` and `src/phy/tetra_burst_sync.c` (AGPL-3.0-or-later,
//! © Harald Welte).
//!
//! Receiver: resample to 8 samples a symbol, root-raised-cosine matched filter (α = 0.35), differential
//! detection. It finds the synchronisation training sequence, then follows the 255-symbol slots,
//! re-timing each slot on its own training sequence (± 3 samples) and removing the carrier offset
//! measured over that slot.
//!
//! The modulator shapes symbols with the same root-raised-cosine pulse. The demo radio carries a
//! transmitter as an FM track, which keeps only the phase; π/4-DQPSK never passes through zero, so
//! that hard-limited signal still decodes.

use num_complex::Complex32;
use sdr_dsp::Fir;
use std::f32::consts::FRAC_PI_4;

pub const SYM_RATE: f64 = 18_000.0;
/// Samples per symbol in the receiver's working stream.
pub const SPS: usize = 8;
pub const WORK_RATE: f64 = SYM_RATE * SPS as f64;
/// Symbols and bits in one timeslot of the continuous downlink.
pub const SLOT_SYMS: usize = 255;
pub const SLOT_BITS: usize = 2 * SLOT_SYMS;

/// Phase change of each dibit (b1 b2): 00 → +π/4, 01 → +3π/4, 10 → −π/4, 11 → −3π/4 (§5.5.2).
const INC: [f32; 4] = [FRAC_PI_4, 3.0 * FRAC_PI_4, -FRAC_PI_4, -3.0 * FRAC_PI_4];
/// The same in units of π/4, for the phase-adjustment bits.
const UNITS: [i32; 4] = [1, 3, -1, -3];

/// Normal training sequences 1 (n), 2 (p) and 3 (q), and the synchronisation training sequence (y), §9.4.4.3.
const N_BITS: [u8; 22] = [1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0];
const P_BITS: [u8; 22] = [0, 1, 1, 1, 1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1, 0];
const Q_BITS: [u8; 22] = [1, 0, 1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 1];
const Y_BITS: [u8; 38] = [
    1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1,
];

/// Where each field sits, in bits from the start of the slot (§9.4.4.2.5, §9.4.4.2.6).
pub const SB_BLK1: usize = 94; // 120 bits: BSCH
pub const SB_BBK: usize = 252; // 30 bits: AACH
pub const SB_BLK2: usize = 282; // 216 bits: BNCH or SCH/HD
pub const NDB_BLK1: usize = 14; // 216 bits
pub const NDB_BBK1: usize = 230; // 14 bits of the AACH
pub const NDB_BBK2: usize = 266; // its other 16 bits
pub const NDB_BLK2: usize = 282; // 216 bits
const SB_TRAIN: usize = 214;
const NDB_TRAIN: usize = 244;

/// Which downlink burst a slot carries, told by its training sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    /// Synchronisation burst: BSCH (SYNC), AACH, then BNCH or SCH/HD.
    Sync,
    /// Normal burst with training sequence 1: one full-slot block (SCH/F or traffic).
    Full,
    /// Normal burst with training sequence 2: two half-slot blocks.
    Half,
}

/// One received slot: its kind and 510 soft bits (positive means 1). `gap` counts the slots missed
/// since the previous one (normally 0); `None` after a fresh acquisition.
pub struct Slot {
    pub kind: SlotKind,
    pub soft: Vec<f32>,
    pub gap: Option<usize>,
}

fn bits(b: &[u8]) -> impl Iterator<Item = bool> + '_ {
    b.iter().map(|&x| x == 1)
}

/// Sets the 2 phase-adjustment bits at symbol `at` so that symbols `n1..=n2` (1-based) together with
/// them turn the phase by a multiple of 2π (§9.4.4.3.6).
fn phase_adjust(b: &mut [bool], at: usize, n1: usize, n2: usize) {
    let sum: i32 = (n1..=n2).map(|n| UNITS[(b[2 * n - 2] as usize) << 1 | b[2 * n - 1] as usize]).sum();
    let mut adj = -(sum % 8);
    if adj > 3 {
        adj -= 8;
    } else if adj < -3 {
        adj += 8;
    }
    let d = UNITS.iter().position(|&u| u == adj).unwrap_or(0);
    b[2 * at - 2] = d & 2 != 0;
    b[2 * at - 1] = d & 1 != 0;
}

/// A synchronisation continuous downlink burst from its scrambled blocks (120 + 30 + 216 bits).
pub fn sync_burst(sb1: &[bool], bb: &[bool], bkn2: &[bool]) -> Vec<bool> {
    let mut b: Vec<bool> = bits(&Q_BITS[10..]).collect();
    b.extend([false; 2]);
    b.extend((0..80).map(|i| !(8..72).contains(&i))); // frequency correction: f1..f8 and f73..f80 are 1
    b.extend(sb1);
    b.extend(bits(&Y_BITS));
    b.extend(bb);
    b.extend(bkn2);
    b.extend([false; 2]);
    b.extend(bits(&Q_BITS[..10]));
    debug_assert_eq!(b.len(), SLOT_BITS);
    phase_adjust(&mut b, 7, 8, 108);
    phase_adjust(&mut b, 250, 109, 249);
    b
}

/// A normal continuous downlink burst: two 216-bit blocks around the AACH (30 bits) and the training
/// sequence — 2 (`two_blocks`) when the blocks are separate half slots, 1 when they form one.
pub fn normal_burst(bkn1: &[bool], bb: &[bool], bkn2: &[bool], two_blocks: bool) -> Vec<bool> {
    let mut b: Vec<bool> = bits(&Q_BITS[10..]).collect();
    b.extend([false; 2]);
    b.extend(bkn1);
    b.extend(&bb[..14]);
    b.extend(bits(if two_blocks { &P_BITS } else { &N_BITS }));
    b.extend(&bb[14..]);
    b.extend(bkn2);
    b.extend([false; 2]);
    b.extend(bits(&Q_BITS[..10]));
    debug_assert_eq!(b.len(), SLOT_BITS);
    phase_adjust(&mut b, 7, 8, 122);
    phase_adjust(&mut b, 250, 123, 249);
    b
}

/// The AACH bits of a received normal burst, rejoined from both sides of the training sequence.
pub fn ndb_aach<T: Copy>(slot: &[T]) -> Vec<T> {
    [&slot[NDB_BBK1..NDB_BBK1 + 14], &slot[NDB_BBK2..NDB_BBK2 + 16]].concat()
}

/// Packs bits into dibits (2 bits per symbol, b1 then b2).
pub fn bits_to_dibits(bits: &[bool]) -> Vec<u8> {
    bits.chunks(2).map(|c| (c[0] as u8) << 1 | *c.get(1).unwrap_or(&false) as u8).collect()
}

pub fn dibits_to_bits(dibits: &[u8]) -> Vec<bool> {
    dibits.iter().flat_map(|&d| [d & 2 != 0, d & 1 != 0]).collect()
}

/// Modulates a dibit stream to complex baseband at `rate`, offset by `offset` Hz: π/4-DQPSK symbols
/// (exactly `SYM_RATE` a second) shaped by the root-raised-cosine pulse (α = 0.35, §5.4). Symbol k sits
/// at sample time (k + 4) / `SYM_RATE`, after a 4-symbol run-in from phase 0.
pub fn modulate(dibits: &[u8], rate: f64, offset: f64) -> Vec<Complex32> {
    const SPAN: isize = 4;
    let mut phase = 0.0f32;
    let mut syms = vec![Complex32::new(1.0, 0.0); SPAN as usize];
    syms.extend(dibits.iter().map(|&d| {
        phase += INC[d as usize];
        Complex32::from_polar(1.0, phase)
    }));
    let peak = sdr_dsp::rrc(0.0, 0.35);
    let total = ((syms.len() as f64 + SPAN as f64) * rate / SYM_RATE) as usize;
    (0..total)
        .map(|n| {
            let t = n as f64 * SYM_RATE / rate;
            let k0 = t.round() as isize;
            let s: Complex32 = (k0 - SPAN..=k0 + SPAN)
                .filter_map(|k| Some(syms.get(usize::try_from(k).ok()?)? * sdr_dsp::rrc((t - k as f64) as f32, 0.35)))
                .sum();
            s / peak * sdr_dsp::cis(std::f64::consts::TAU * offset * n as f64 / rate)
        })
        .collect()
}

/// A training sequence as unit phasors of its symbols' phase changes.
fn phasors(seq: &[u8]) -> Vec<Complex32> {
    seq.chunks(2).map(|c| Complex32::from_polar(1.0, INC[(c[0] << 1 | c[1]) as usize])).collect()
}

/// How well training sequences must match (|correlation| / energy) to acquire and to stay locked.
const ACQUIRE: f32 = 0.8;
const TRACK: f32 = 0.55;
/// Slots in a row without a training sequence before the receiver searches afresh.
const MAX_MISSES: usize = 4;

/// Streaming slot synchroniser: IQ in, received slots out.
pub struct Demod {
    in_rate: f64,
    frac: f64,
    last_in: Complex32,
    rrc: Fir,
    /// Filtered samples at `WORK_RATE`, their one-symbol differential products and those's magnitudes.
    work: Vec<Complex32>,
    diff: Vec<Complex32>,
    mag: Vec<f32>,
    /// Search position when unlocked.
    cursor: usize,
    /// Sampling instant of symbol 0 of the next slot when locked.
    next: Option<usize>,
    misses: usize,
    gap: Option<usize>,
    /// The spectrum is mirrored (I/Q swapped somewhere upstream): every phase change is negated.
    inverted: bool,
    y: Vec<Complex32>,
    n: Vec<Complex32>,
    p: Vec<Complex32>,
}

impl Demod {
    pub fn new(in_rate: f64) -> Self {
        let taps = sdr_dsp::rrc_taps(SPS as f32, 0.35, 4.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
        Self {
            in_rate,
            frac: 0.0,
            last_in: Complex32::default(),
            rrc: Fir::new(taps),
            work: Vec::new(),
            diff: Vec::new(),
            mag: Vec::new(),
            cursor: 0,
            next: None,
            misses: 0,
            gap: None,
            inverted: false,
            y: phasors(&Y_BITS),
            n: phasors(&N_BITS),
            p: phasors(&P_BITS),
        }
    }

    pub fn process(&mut self, iq: &[Complex32]) -> Vec<Slot> {
        let step = self.in_rate / WORK_RATE;
        let start = self.work.len();
        for &x in iq {
            while self.frac < 1.0 {
                let a = self.frac as f32;
                self.work.push(self.last_in * (1.0 - a) + x * a);
                self.frac += step;
            }
            self.frac -= 1.0;
            self.last_in = x;
        }
        self.rrc.process(&mut self.work[start..]);
        for i in self.diff.len()..self.work.len() {
            let d = if i >= SPS { self.work[i] * self.work[i - SPS].conj() } else { Complex32::default() };
            self.diff.push(d);
            self.mag.push(d.norm());
        }
        let mut out = Vec::new();
        loop {
            if self.next.is_none() && !self.acquire() {
                break;
            }
            match self.track() {
                Some(Some(slot)) => out.push(slot),
                Some(None) => {}
                None => break,
            }
        }
        // Drop what lies before the earliest index still needed: the start of the slot a synchronisation
        // training sequence found at `cursor` would belong to, or of the next slot.
        let need = self.next.unwrap_or(self.cursor.saturating_sub(SB_TRAIN / 2 * SPS));
        let keep = need.saturating_sub(2 * SPS).min(self.diff.len());
        if keep > 0 {
            self.work.drain(..keep);
            self.diff.drain(..keep);
            self.mag.drain(..keep);
            self.cursor = self.cursor.saturating_sub(keep);
            self.next = self.next.map(|n| n - keep);
        }
        out
    }

    /// Normalised correlation of the training sequence `seq` against the differential products whose
    /// first symbol is sampled at `at`: 1.0 is a perfect match, whatever the carrier offset.
    fn score(&self, at: usize, seq: &[Complex32]) -> f32 {
        let (mut c, mut e) = (Complex32::default(), 0.0f32);
        for (j, s) in seq.iter().enumerate() {
            let i = at + j * SPS;
            c += self.sample(i) * s.conj();
            e += self.mag[i];
        }
        if e > 0.0 { c.norm() / e } else { 0.0 }
    }

    /// [`Demod::score`] as received and mirrored, in one pass: (normal, inverted).
    fn scores(&self, at: usize, seq: &[Complex32]) -> (f32, f32) {
        let (mut c, mut m, mut e) = (Complex32::default(), Complex32::default(), 0.0f32);
        for (j, s) in seq.iter().enumerate() {
            let i = at + j * SPS;
            let d = self.diff[i];
            c += d * s.conj();
            m += d.conj() * s.conj();
            e += self.mag[i];
        }
        if e > 0.0 { (c.norm() / e, m.norm() / e) } else { (0.0, 0.0) }
    }

    /// The differential product at `i`, un-mirrored.
    fn sample(&self, i: usize) -> Complex32 {
        if self.inverted { self.diff[i].conj() } else { self.diff[i] }
    }

    /// Searches for the synchronisation training sequence, in either spectrum orientation; on a hit
    /// sets `next` to its slot's start.
    fn acquire(&mut self) -> bool {
        let span = self.y.len() * SPS;
        while self.cursor + span + SPS < self.diff.len() {
            let c = self.cursor;
            let (normal, mirrored) = if c >= SPS { self.scores(c, &self.y) } else { (0.0, 0.0) };
            if normal > ACQUIRE || mirrored > ACQUIRE {
                self.inverted = normal <= ACQUIRE;
                let best = (c..c + SPS).max_by(|&a, &b| self.score(a, &self.y).total_cmp(&self.score(b, &self.y)));
                let mut start = best.unwrap_or(c) as isize - (SB_TRAIN / 2 * SPS) as isize;
                while start < SPS as isize {
                    start += (SLOT_SYMS * SPS) as isize;
                }
                self.next = Some(start as usize);
                self.misses = 0;
                self.gap = None;
                return true;
            }
            self.cursor += 1;
        }
        false
    }

    /// Reads the slot at `next` once the stream holds it: `None` to wait for more samples,
    /// `Some(None)` for a slot without a training sequence.
    fn track(&mut self) -> Option<Option<Slot>> {
        let next = self.next?;
        if next + SLOT_SYMS * SPS + 4 >= self.diff.len() {
            return None;
        }
        let mut best = (SlotKind::Full, 0isize, 0.0f32);
        for off in -3isize..=3 {
            let base = next as isize + off;
            if base < SPS as isize {
                continue;
            }
            let base = base as usize;
            for (kind, at, seq) in [
                (SlotKind::Sync, SB_TRAIN / 2, &self.y),
                (SlotKind::Full, NDB_TRAIN / 2, &self.n),
                (SlotKind::Half, NDB_TRAIN / 2, &self.p),
            ] {
                let s = self.score(base + at * SPS, seq);
                if s > best.2 {
                    best = (kind, off, s);
                }
            }
        }
        if best.2 < TRACK {
            self.next = Some(next + SLOT_SYMS * SPS);
            self.misses += 1;
            self.gap = self.gap.map(|g| g + 1);
            if self.misses >= MAX_MISSES {
                self.cursor = next;
                self.next = None;
            }
            return Some(None);
        }
        let start = (next as isize + best.1) as usize;
        self.next = Some(start + SLOT_SYMS * SPS);
        self.misses = 0;
        let d: Vec<Complex32> = (0..SLOT_SYMS).map(|k| self.sample(start + k * SPS)).collect();
        // Carrier offset: the 4th power takes every π/4-DQPSK phase change to π.
        let m: Complex32 = d.iter().map(|x| (x / x.norm().max(1e-12)).powi(4)).sum();
        let rot = Complex32::from_polar(1.0, -(-m).arg() / 4.0);
        let scale = d.iter().map(|x| x.norm()).sum::<f32>() / SLOT_SYMS as f32;
        let soft = d
            .iter()
            .flat_map(|&x| {
                let x = x * rot / scale.max(1e-12);
                [-x.im, -x.re]
            })
            .collect();
        let gap = self.gap;
        self.gap = Some(0);
        Some(Some(Slot { kind: best.0, soft, gap }))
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

    /// The phase-adjustment bits close each range to a whole number of turns.
    #[test]
    fn phase_adjustment_closes_the_range() {
        let b = normal_burst(&rand_bits(1, 216), &rand_bits(2, 30), &rand_bits(3, 216), false);
        let units = |n1: usize, n2: usize| -> i32 {
            (n1..=n2).map(|n| UNITS[(b[2 * n - 2] as usize) << 1 | b[2 * n - 1] as usize]).sum()
        };
        assert_eq!((units(8, 122) + units(7, 7)) % 8, 0);
        assert_eq!((units(123, 249) + units(250, 250)) % 8, 0);
    }

    /// A run of slots (a sync burst, then normal bursts of both kinds) modulates and demodulates back
    /// to the same bits through a tuning offset and noise, at two input rates, mirrored or not.
    #[test]
    fn slots_round_trip_off_air() {
        for rate in [WORK_RATE, 50_000.0] {
            let slots = [
                sync_burst(&rand_bits(1, 120), &rand_bits(2, 30), &rand_bits(3, 216)),
                normal_burst(&rand_bits(4, 216), &rand_bits(5, 30), &rand_bits(6, 216), false),
                normal_burst(&rand_bits(7, 216), &rand_bits(8, 30), &rand_bits(9, 216), true),
                normal_burst(&rand_bits(10, 216), &rand_bits(11, 30), &rand_bits(12, 216), false),
            ];
            let dibits: Vec<u8> = slots.iter().flat_map(|s| bits_to_dibits(s)).collect();
            let mut x = 1u32;
            let mut noise = || {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.05
            };
            // At 50 kS/s the spectrum is also mirrored, as some front ends deliver it.
            let iq: Vec<Complex32> = modulate(&dibits, rate, 900.0)
                .iter()
                .map(|&s| if rate == WORK_RATE { s } else { s.conj() } + Complex32::new(noise(), noise()))
                .collect();
            let mut d = Demod::new(rate);
            let mut got = Vec::new();
            for chunk in iq.chunks(1000) {
                got.extend(d.process(chunk));
            }
            let kinds: Vec<SlotKind> = got.iter().map(|s| s.kind).collect();
            assert_eq!(kinds, [SlotKind::Sync, SlotKind::Full, SlotKind::Half], "rate {rate}");
            for (s, want) in got.iter().zip(&slots) {
                let hard: Vec<bool> = s.soft.iter().map(|&v| v > 0.0).collect();
                assert_eq!(&hard, want, "rate {rate}: bits recovered");
            }
        }
    }
}
