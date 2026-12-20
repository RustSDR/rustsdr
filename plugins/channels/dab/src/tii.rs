//! Transmitter identification (EN 300 401 §14.8): the comb of carrier pairs some transmitters
//! switch on in the null symbol of alternate frames. Each comb (sub ID 0–23) has eight positions;
//! a transmitter's main ID (0–69) picks four of them. Reports the IDs heard with their level
//! relative to the strongest; no transmitter list is bundled, so only the IDs are shown.
//!
//! Ported from SDRangel `modemdab/dabtii.cpp` and `dabtables.cpp` `tiiPattern` (GPL-3.0-or-later,
//! © Jon Beniston, M7RCE).

use crate::ofdm::T_U;

/// Null symbols of one frame parity summed before each detection (about 1.5 s of frames).
const AVERAGE: usize = 8;
/// Carriers this close to DC are left out: a receiver's DC offset would look like TII.
const DC_EXCLUSION: i32 = 2;
/// First carrier of the four 384-carrier blocks the comb repeats in.
const BLOCK_START: [i32; 4] = [-768, -384, 1, 385];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transmitter {
    pub main: u8,
    pub sub: u8,
    /// dB below the strongest transmitter heard (0 for it).
    pub level_db: f32,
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
    pub found: Vec<Transmitter>,
}

impl Default for Tii {
    fn default() -> Self {
        Self {
            sum: [vec![0.0; T_U], vec![0.0; T_U]],
            frames: 0,
            found: Vec::new(),
        }
    }
}

impl Tii {
    /// One frame's null-symbol power spectrum (FFT bin order). True when a detection ran.
    // shortcut: frame parity counts frames, so a lost frame mixes the two sums for one period;
    // use the CIF count of FIG 0/0 if that shows on air.
    pub fn push(&mut self, null: &[f32]) -> bool {
        if null.len() != T_U {
            return false;
        }
        for (s, &p) in self.sum[self.frames % 2].iter_mut().zip(null) {
            *s += p as f64;
        }
        self.frames += 1;
        if self.frames < 2 * AVERAGE {
            return false;
        }
        // The parity with more comb energy is the one with TII on.
        let comb = |s: &[f64]| (-768..=768).map(|k| s[bin(k)]).sum::<f64>();
        let i = (comb(&self.sum[1]) > comb(&self.sum[0])) as usize;
        self.found = detect(&self.sum[i]);
        self.sum = [vec![0.0; T_U], vec![0.0; T_U]];
        self.frames = 0;
        true
    }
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
    use crate::ofdm::{Demod, Modulator, T_NULL};
    use num_complex::Complex32;
    use rustfft::FftPlanner;

    /// A null symbol with the TII carriers of `tx` (main, sub, amplitude), at the level of the
    /// other symbols' carriers.
    fn null_symbol(tx: &[(u8, u8, f32)]) -> Vec<Complex32> {
        let mut z = vec![Complex32::default(); T_U];
        for &(main, sub, a) in tx {
            for k in carriers(main, sub) {
                for (j, k) in [k, k + 1].into_iter().enumerate() {
                    z[bin(k)] = Complex32::from_polar(a, (k * 7 + j as i32) as f32);
                }
            }
        }
        FftPlanner::new().plan_fft_inverse(T_U).process(&mut z);
        let scale = 1.0 / (crate::ofdm::K as f32).sqrt();
        (0..T_NULL).map(|n| z[n % T_U] * scale).collect()
    }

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
        let ran = frames.iter().any(|f| tii.push(&f.null));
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
            let s: Vec<f32> = (0..T_U)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) as f32 / (1 << 24) as f32
                })
                .collect();
            tii.push(&s);
        }
        assert!(tii.found.is_empty());
    }
}
