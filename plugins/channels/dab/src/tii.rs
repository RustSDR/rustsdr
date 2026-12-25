//! Transmitter identification (EN 300 401 §14.8): the comb of carrier pairs some transmitters
//! switch on in the null symbol of alternate frames. Each comb (sub ID 0–23) has eight positions;
//! a transmitter's main ID (0–69) picks four of them. Reports the IDs heard with their level
//! relative to the strongest; no transmitter list is bundled, so only the IDs are shown.
//!
//! Each transmitter's arrival delay: the peaks of the channel impulse response (the inverse FFT of
//! the phase reference symbol over its known phases, averaged over about 3 s), each tried against
//! every transmitter's TII carriers in the null symbol (a matched filter): a transmitter's carriers
//! add up in phase only at its own delay, and at delays 20.8 µs apart, where the TII level picks
//! the peak. Peaks are placed to a fraction of a sample by a parabola through the log power.
//!
//! Ported from SDRangel `modemdab/dabtii.cpp` and `dabtables.cpp` `tiiPattern` (GPL-3.0-or-later,
//! © Jon Beniston, M7RCE).

use crate::ofdm::{BACKOFF, NULL_WINDOW, RATE, T_NULL, T_U, prs};
use num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;

/// Null symbols of one frame parity summed before each detection (about 1.5 s of frames).
const AVERAGE: usize = 8;
/// Carriers this close to DC are left out: a receiver's DC offset would look like TII.
const DC_EXCLUSION: i32 = 2;
/// First carrier of the four 384-carrier blocks the comb repeats in.
const BLOCK_START: [i32; 4] = [-768, -384, 1, 385];
/// A transmitter's impulse-response bin minus the bin its TII carriers line up at: the PRS
/// window opens [`BACKOFF`] before its symbol; the null window opens [`NULL_WINDOW`] into the
/// frame, and the TII carriers' phases are referenced to the last `T_U` of the null symbol (its
/// first `T_NULL − T_U` act as a guard interval; real transmitters line up so).
const NULL_SHIFT: f64 = BACKOFF as f64 + NULL_WINDOW as f64 - (T_NULL - T_U) as f64;
/// Weight of each frame in the averaged impulse response: about 3 s of memory.
const CIR_WEIGHT: f64 = 1.0 / 32.0;
/// TII coherence (0–1) a peak needs to be a transmitter's: the carriers' power that adds up in
/// phase at its delay, against all of it.
const COHERENT: f64 = 0.3;
/// A delay counts when the next peak that lines up is this much further from the TII level.
const LEVEL_MARGIN_DB: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transmitter {
    pub main: u8,
    pub sub: u8,
    /// dB below the strongest transmitter heard (0 for it).
    pub level_db: f32,
    /// Arrival after the earliest transmitter whose delay counts, µs; `None` when no
    /// impulse-response peak was found.
    pub delay_us: Option<f64>,
    /// One peak clearly fits the TII carriers and level: the delay can be trusted.
    pub delay_ok: bool,
}

/// Main ID → the eight-position pattern: the 70 bytes with four bits set, in ascending order
/// (EN 300 401 table 26). Bit 7 is position 0.
pub fn pattern(main: u8) -> Option<u8> {
    (0u8..=255)
        .filter(|v| v.count_ones() == 4)
        .nth(main as usize)
}

/// The carrier pairs (first carrier k of each pair; k + 1 is the other) a transmitter switches on.
pub fn carriers(main: u8, sub: u8) -> Vec<i32> {
    let p = pattern(main).unwrap_or(0);
    let mut v = Vec::new();
    for b in (0..8).filter(|b| p & (0x80 >> b) != 0) {
        for s in BLOCK_START {
            v.push(s + 2 * sub as i32 + 48 * b);
        }
    }
    v
}

fn bin(k: i32) -> usize {
    k.rem_euclid(T_U as i32) as usize
}

pub struct Tii {
    /// Power spectra summed per frame parity (TII is on in one of them only).
    sum: [Vec<f64>; 2],
    frames: usize,
    /// This period's null-symbol spectra, each with the shift that lined its frame's impulse
    /// response up with `cir`.
    nulls: Vec<(Vec<Complex32>, i32)>,
    /// Impulse-response power, frames lined up and averaged.
    cir: Vec<f64>,
    prs: Vec<Complex32>,
    fft: Arc<dyn Fft<f64>>,
    ifft: Arc<dyn Fft<f64>>,
    pub found: Vec<Transmitter>,
}

impl Default for Tii {
    fn default() -> Self {
        Self {
            sum: [vec![0.0; T_U], vec![0.0; T_U]],
            frames: 0,
            nulls: Vec::new(),
            cir: vec![0.0; T_U],
            prs: prs(),
            fft: FftPlanner::new().plan_fft_forward(T_U),
            ifft: FftPlanner::new().plan_fft_inverse(T_U),
            found: Vec::new(),
        }
    }
}

impl Tii {
    /// One frame's null-symbol spectrum and impulse-response power ([`crate::ofdm::Frame`]).
    /// True when a detection ran.
    // shortcut: frame parity counts frames, so a lost frame mixes the two sums for one period;
    // use the CIF count of FIG 0/0 if that shows on air.
    pub fn push(&mut self, null: &[Complex32], cir: &[f32]) -> bool {
        if null.len() != T_U || cir.len() != T_U {
            return false;
        }
        let shift = self.align(cir);
        for (s, p) in self.sum[self.frames % 2].iter_mut().zip(null) {
            *s += p.norm_sqr() as f64;
        }
        self.nulls.push((null.to_vec(), shift));
        self.frames += 1;
        if self.frames < 2 * AVERAGE {
            return false;
        }
        // The parity with more comb energy is the one with TII on.
        let comb = |s: &[f64]| (-768..=768).map(|k| s[bin(k)]).sum::<f64>();
        let i = (comb(&self.sum[1]) > comb(&self.sum[0])) as usize;
        self.found = detect(&self.sum[i]);
        self.delays(i);
        self.sum = [vec![0.0; T_U], vec![0.0; T_U]];
        self.frames = 0;
        self.nulls.clear();
        true
    }

    /// Adds a frame's impulse response to the average at the circular shift that matches it best
    /// (the receiver's window slides with its clock, and jumps when two transmitters take turns at
    /// being the strongest): returns that shift.
    fn align(&mut self, cir: &[f32]) -> i32 {
        let mut x: Vec<Complex64> = cir.iter().map(|&p| Complex64::new(p as f64, 0.0)).collect();
        let mut y: Vec<Complex64> = self.cir.iter().map(|&p| Complex64::new(p, 0.0)).collect();
        self.fft.process(&mut x);
        self.fft.process(&mut y);
        for (a, b) in x.iter_mut().zip(&y) {
            *a = a.conj() * b;
        }
        // x[s] = Σ cir[m] · average[m + s].
        self.ifft.process(&mut x);
        let signed = |s: usize| if s < T_U / 2 { s as i32 } else { s as i32 - T_U as i32 };
        // The best match; the smallest shift of equals (all, before the first frame).
        let best = (0..T_U).max_by(|&a, &b| x[a].re.total_cmp(&x[b].re).then(signed(b).abs().cmp(&signed(a).abs())));
        let shift = best.map_or(0, signed);
        for (m, &p) in cir.iter().enumerate() {
            let c = &mut self.cir[(m as i32 + shift).rem_euclid(T_U as i32) as usize];
            *c += CIR_WEIGHT * (p as f64 - *c);
        }
        shift
    }

    /// Each found transmitter's delay: the impulse-response peak its TII carriers (in this
    /// period's frames of TII `parity`) line up at.
    fn delays(&mut self, parity: usize) {
        let peaks = peaks(&self.cir);
        let nulls: Vec<&(Vec<Complex32>, i32)> = self.nulls.iter().skip(parity).step_by(2).collect();
        let mut at = Vec::new();
        for t in &mut self.found {
            // Both carriers of a pair carry the phase reference symbol's phase of the first.
            let terms: Vec<(i32, Complex32)> = carriers(t.main, t.sub)
                .into_iter()
                .flat_map(|k| [(k, self.prs[bin(k)]), (k + 1, self.prs[bin(k)])])
                .filter(|&(k, _)| k.abs() > DC_EXCLUSION)
                .collect();
            let coherence = |pos: f64| {
                let (mut m, mut e) = (0.0, 0.0);
                for (null, shift) in &nulls {
                    let tau = pos - *shift as f64 - NULL_SHIFT;
                    let mut g = Complex64::default();
                    for &(k, z) in &terms {
                        let y = null[bin(k)] * z.conj();
                        let y = Complex64::new(y.re as f64, y.im as f64);
                        g += y * Complex64::from_polar(1.0, TAU * k as f64 * tau / T_U as f64);
                        e += y.norm_sqr();
                    }
                    m += g.norm_sqr();
                }
                m / (e * terms.len() as f64).max(1e-30)
            };
            // The comb repeats every 48 carriers, so a peak 2048/48 samples (20.8 µs) from the right
            // one lines up almost as well: of the peaks that line up, take the one whose power is
            // nearest the transmitter's TII level.
            let top = self.cir.iter().copied().fold(1e-30, f64::max);
            let level = |p: f64| 10.0 * (self.cir[p.round() as usize % T_U] / top).max(1e-30).log10();
            let mut fits: Vec<(f64, f64)> = peaks
                .iter()
                .filter(|&&p| coherence(p) >= COHERENT)
                .map(|&p| ((level(p) - t.level_db as f64).abs(), p))
                .collect();
            fits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let Some(&(miss, pos)) = fits.first() else { continue };
            t.delay_ok = fits.get(1).is_none_or(|f| f.0 - miss >= LEVEL_MARGIN_DB);
            at.push((t.main, t.sub, pos, t.delay_ok));
        }
        // Positions are circular: unwrapped around the first transmitter's.
        let Some(&(_, _, origin, _)) = at.first() else { return };
        let unwrap = |p: f64| (p - origin + T_U as f64 / 2.0).rem_euclid(T_U as f64) - T_U as f64 / 2.0;
        let any_ok = at.iter().any(|a| a.3);
        let first = at.iter().filter(|a| a.3 || !any_ok).map(|a| unwrap(a.2)).fold(f64::MAX, f64::min);
        for t in &mut self.found {
            if let Some(a) = at.iter().find(|a| (a.0, a.1) == (t.main, t.sub)) {
                t.delay_us = Some((unwrap(a.2) - first) / RATE * 1e6);
            }
        }
    }
}

/// Peaks of the averaged impulse response down to 20 dB below the strongest, at fractional bins.
fn peaks(cir: &[f64]) -> Vec<f64> {
    let n = cir.len();
    let top = cir.iter().copied().fold(0.0, f64::max);
    let mut sorted = cir.to_vec();
    sorted.sort_by(f64::total_cmp);
    let floor = sorted[n / 2];
    let v = |i: usize, d: isize| cir[(i as isize + d).rem_euclid(n as isize) as usize];
    (0..n)
        .filter(|&i| cir[i] > 0.01 * top && cir[i] > 20.0 * floor && (1..=3).all(|d| cir[i] > v(i, -d) && cir[i] >= v(i, d)))
        .map(|i| {
            let (a, b, c) = (v(i, -1).max(1e-30).ln(), cir[i].ln(), v(i, 1).max(1e-30).ln());
            let den = a - 2.0 * b + c;
            i as f64 + if den < 0.0 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 }
        })
        .collect()
}

fn detect(sum: &[f64]) -> Vec<Transmitter> {
    let mut energy = [[0f64; 8]; 24];
    let mut all = Vec::with_capacity(192);
    for (c, row) in energy.iter_mut().enumerate() {
        for (b, e) in row.iter_mut().enumerate() {
            let (mut acc, mut pairs) = (0.0, 0);
            for s in BLOCK_START {
                let k = s + 2 * c as i32 + 48 * b as i32;
                if k.abs() <= DC_EXCLUSION || (k + 1).abs() <= DC_EXCLUSION {
                    continue;
                }
                acc += sum[bin(k)] + sum[bin(k + 1)];
                pairs += 1;
            }
            all.push(acc);
            // Scaled to four pairs where one was left out near DC.
            *e = acc * 4.0 / pairs as f64;
        }
    }
    // Most positions are empty: their median is the noise floor.
    all.sort_by(f64::total_cmp);
    let floor = all[all.len() / 2].max(1e-30);
    let mut found: Vec<(Transmitter, f64)> = Vec::new();
    for (c, row) in energy.iter().enumerate() {
        let mut order: [usize; 8] = std::array::from_fn(|i| i);
        order.sort_by(|&a, &b| row[b].total_cmp(&row[a]));
        // Four positions clearly above the floor and above the other four.
        let (fourth, fifth) = (row[order[3]], row[order[4]]);
        if fourth < 3.0 * floor || fourth < 2.0 * fifth {
            continue;
        }
        let p = order[..4].iter().fold(0u8, |p, &b| p | (0x80 >> b));
        let level: f64 = order[..4].iter().map(|&b| row[b]).sum();
        if let Some(main) = (0..70).find(|&m| pattern(m) == Some(p)) {
            found.push((
                Transmitter {
                    main,
                    sub: c as u8,
                    level_db: 0.0,
                    delay_us: None,
                    delay_ok: false,
                },
                level,
            ));
        }
    }
    let top = found.iter().map(|f| f.1).fold(0.0, f64::max);
    let mut out: Vec<Transmitter> = found
        .into_iter()
        .map(|(t, l)| Transmitter {
            level_db: (10.0 * (l / top).log10()) as f32,
            ..t
        })
        .collect();
    out.sort_by(|a, b| b.level_db.total_cmp(&a.level_db));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ofdm::{Demod, Modulator};
    use crate::synth::tii_null as null_symbol;

    #[test]
    fn patterns_match_table_26() {
        assert_eq!(pattern(0), Some(0x0F));
        assert_eq!(pattern(1), Some(0x17));
        assert_eq!(pattern(69), Some(0xF0));
        assert_eq!(pattern(70), None);
        // Main 0 sub 0: positions 4–7, the first carrier at −768 + 48·4.
        assert_eq!(carriers(0, 0)[0], -768 + 192);
    }

    /// Two transmitters, one 6 dB down, in the null symbols of alternate frames, through the
    /// receiver's own demodulator with noise.
    #[test]
    fn finds_two_transmitters_through_the_demodulator() {
        let m = Modulator::default();
        let blocks: Vec<Vec<u8>> = (0..75)
            .map(|i| (0..3072).map(|j| ((i * 31 + j * 17) % 5 == 0) as u8).collect())
            .collect();
        let frame = m.frame(&blocks);
        let tii = null_symbol(&[(3, 5, 1.0), (42, 17, 0.5)]);
        let mut seed = 7u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.1
        };
        let mut iq = Vec::new();
        for f in 0..2 * AVERAGE + 2 {
            let mut fr = frame.clone();
            if f % 2 == 1 {
                fr[..T_NULL].copy_from_slice(&tii);
            }
            iq.extend(fr.into_iter().map(|c| c + Complex32::new(noise(), noise())));
        }
        let mut demod = Demod::default();
        let mut frames = Vec::new();
        demod.push(&iq, &mut frames);
        let mut tii = Tii::default();
        let ran = frames.iter().any(|f| tii.push(&f.null, &f.cir));
        assert!(ran, "{} frames", frames.len());
        assert_eq!(tii.found.len(), 2, "{:?}", tii.found);
        assert_eq!((tii.found[0].main, tii.found[0].sub), (3, 5));
        assert_eq!((tii.found[1].main, tii.found[1].sub), (42, 17));
        assert!((tii.found[1].level_db + 6.0).abs() < 1.0, "{:?}", tii.found);
    }

    #[test]
    fn nothing_in_noise() {
        let mut tii = Tii::default();
        let mut seed = 1u32;
        for _ in 0..2 * AVERAGE {
            let s: Vec<Complex32> = (0..T_U)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    Complex32::from_polar((seed >> 8) as f32 / (1 << 24) as f32, seed as f32)
                })
                .collect();
            tii.push(&s, &vec![1.0; T_U]);
        }
        assert!(tii.found.is_empty());
    }
}
