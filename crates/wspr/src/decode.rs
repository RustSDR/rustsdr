//! Receive side: every WSPR signal in one 2-minute slot of 12 kHz USB audio.
//!
//! The 1400–1600 Hz window is cut out of one FFT of the whole slot as complex baseband at 375 Hz
//! (256 samples per symbol). Coarse search: a quarter-symbol spectrogram at half-tone bins, scored
//! against the sync vector over frequency, start time and linear drift. Each candidate is refined
//! by correlating its four tones symbol by symbol; the data bits get soft values from the tone
//! powers (Rician likelihoods against the noise floor of the window),
//! and the Fano decoder recovers the message. Decoded signals are subtracted and the search runs
//! again, so weaker signals underneath show up.

use crate::fec::{self, NSYM, SYNC};
use crate::message::{Message, unpack};
use num_complex::Complex32;
use sdr_dsp::{cis, ln_i0};
use rustfft::FftPlanner;
use std::f64::consts::TAU;

/// Audio sample rate the decoder works at.
pub const RATE: f64 = 12_000.0;
/// Slots start on even UTC minutes.
pub const SLOT_S: f64 = 120.0;
/// Transmissions start this long after the slot boundary.
pub const START_S: f64 = 1.0;
/// Samples per symbol at 12 kHz; tone spacing and keying rate are both `RATE / NSPS_12K`.
pub const NSPS_12K: usize = 8192;
pub const SPACING_HZ: f64 = RATE / NSPS_12K as f64;
/// Centre of the 200 Hz WSPR window in the USB audio (dial + 1500 Hz).
pub const CENTRE_HZ: f64 = 1_500.0;
/// Signal centres are searched this far either side of [`CENTRE_HZ`].
const SPAN_HZ: f64 = 102.0;

const FS: f64 = 375.0;
const NSPS: usize = 256;
const NBASE: usize = (SLOT_S * FS) as usize;
/// Spectrogram: quarter-symbol steps, half-tone bins, ±HALF bins kept.
const STEP: usize = NSPS / 4;
const NFFT: usize = 2 * NSPS;
const HALF: isize = 150;
const COLS: usize = 2 * HALF as usize + 1;
/// Coarse drift search, half-tone bins over the whole transmission (±4.4 Hz).
const MAX_DRIFT_BINS: isize = 6;
/// Lowest normalised sync score worth refining; noise gives about 0.04 rms.
const MIN_SCORE: f32 = 0.15;
const MAX_CANDIDATES: usize = 40;
const PASSES: usize = 3;
const FANO_CYCLES: usize = 400_000;
/// A decode whose re-encoded data bits disagree with this many hard decisions is rejected.
const MAX_HARD_ERRORS: usize = 55;

#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub message: Message,
    /// Audio frequency of the signal's centre (midway between tones 1 and 2), Hz.
    pub freq_hz: f64,
    /// Start of the transmission minus [`START_S`], seconds.
    pub dt_s: f64,
    /// Linear frequency drift, Hz per minute.
    pub drift_hz_per_min: f64,
    /// SNR in a 2500 Hz bandwidth.
    pub snr_db: f64,
}

/// A signal hypothesis: centre `f` Hz from [`CENTRE_HZ`], first symbol at baseband sample
/// `start`, `drift` Hz from the first to the last symbol.
#[derive(Clone, Copy, Debug)]
struct Cand {
    f: f64,
    start: isize,
    drift: f64,
}

/// Decodes every Type 1 message in `audio`: 12 kHz samples from a slot boundary (missing samples
/// count as silence). The scale of the samples does not matter.
pub fn decode(audio: &[f32]) -> Vec<Decoded> {
    let mut planner = FftPlanner::new();
    let mut x = baseband(audio, &mut planner);
    let tw: Vec<Vec<Complex32>> = (0..4)
        .map(|k| {
            (0..NSPS)
                .map(|n| cis(-TAU * (k as f64 - 1.5) * n as f64 / NSPS as f64))
                .collect()
        })
        .collect();
    let mut found: Vec<Decoded> = Vec::new();
    for _ in 0..PASSES {
        let mut fresh = false;
        let (sp, noise) = spectrogram(&x, &mut planner);
        for c in candidates(&sp) {
            let c = refine(&x, &tw, c);
            let p = powers(&x, &tw, c);
            let Some((message, tones, snr_db)) = demodulate(&p, noise) else {
                continue;
            };
            subtract(&mut x, c, &tones);
            if found.iter().any(|d| d.message == message) {
                continue;
            }
            fresh = true;
            found.push(Decoded {
                message,
                freq_hz: CENTRE_HZ + c.f,
                dt_s: c.start as f64 / FS - START_S,
                drift_hz_per_min: c.drift * 60.0 / (NSYM as f64 / SPACING_HZ),
                snr_db,
            });
        }
        if !fresh {
            break;
        }
    }
    found
}

/// The WSPR window of the slot as complex baseband at 375 Hz, 0 Hz = [`CENTRE_HZ`].
fn baseband(audio: &[f32], planner: &mut FftPlanner<f32>) -> Vec<Complex32> {
    let n = (SLOT_S * RATE) as usize;
    let mut buf: Vec<Complex32> = (0..n)
        .map(|i| Complex32::new(audio.get(i).copied().unwrap_or(0.0), 0.0))
        .collect();
    planner.plan_fft_forward(n).process(&mut buf);
    let kc = (CENTRE_HZ * SLOT_S) as isize;
    let mut x: Vec<Complex32> = (0..NBASE as isize)
        .map(|j| {
            let off = if j < NBASE as isize / 2 {
                j
            } else {
                j - NBASE as isize
            };
            buf[(kc + off) as usize] / n as f32
        })
        .collect();
    planner.plan_fft_inverse(NBASE).process(&mut x);
    x
}

/// Power at quarter-symbol steps (rows) and half-tone bins (columns, bin b at `b + HALF`),
/// normalised so the median is 1; and the mean noise power per bin before normalising.
fn spectrogram(x: &[Complex32], planner: &mut FftPlanner<f32>) -> (Vec<[f32; COLS]>, f64) {
    let fft = planner.plan_fft_forward(NFFT);
    let mut buf = vec![Complex32::default(); NFFT];
    let mut sp: Vec<[f32; COLS]> = (0..=(NBASE - NSPS) / STEP)
        .map(|r| {
            buf.fill(Complex32::default());
            buf[..NSPS].copy_from_slice(&x[r * STEP..r * STEP + NSPS]);
            fft.process(&mut buf);
            std::array::from_fn(|c| {
                buf[(c as isize - HALF).rem_euclid(NFFT as isize) as usize].norm_sqr()
            })
        })
        .collect();
    let mut all: Vec<f32> = sp.iter().flatten().copied().collect();
    let mid = all.len() / 2;
    let median = *all.select_nth_unstable_by(mid, f32::total_cmp).1;
    if median > 0.0 {
        sp.iter_mut().flatten().for_each(|v| *v /= median);
    }
    // Noise power in a bin is exponentially distributed: mean = median / ln 2.
    (sp, median as f64 / std::f64::consts::LN_2)
}

/// Sync score of one symbol's tone powers: positive when the power sits on the tones the sync bit
/// allows.
fn sync_term(p: [f32; 4], sync: u8) -> (f32, f32) {
    let q = p[1] + p[3] - p[0] - p[2];
    (if sync == 1 { q } else { -q }, p.iter().sum())
}

/// Coarse candidates: the best start and drift per frequency bin, local maxima above
/// [`MIN_SCORE`], strongest first.
fn candidates(sp: &[[f32; COLS]]) -> Vec<Cand> {
    let half_tone = SPACING_HZ / 2.0;
    let cmax = (SPAN_HZ / half_tone) as isize;
    let rmax = ((START_S + 3.0) * FS / STEP as f64) as usize;
    let mut best = vec![(f32::MIN, 0usize, 0isize); (2 * cmax + 1) as usize];
    for d in -MAX_DRIFT_BINS..=MAX_DRIFT_BINS {
        let shift: Vec<isize> = (0..NSYM)
            .map(|i| (d as f64 * (i as f64 - 81.0) / 162.0).round() as isize)
            .collect();
        for c in -cmax..=cmax {
            let b = &mut best[(c + cmax) as usize];
            for r0 in 0..=rmax {
                let (mut num, mut den) = (0.0, 0.0);
                for i in 0..NSYM {
                    let row = &sp[r0 + 4 * i];
                    let col = (c + shift[i] + HALF - 3) as usize;
                    let (n, d) = sync_term(
                        [row[col], row[col + 2], row[col + 4], row[col + 6]],
                        SYNC[i],
                    );
                    num += n;
                    den += d;
                }
                let s = num / den.max(1e-9);
                if s > b.0 {
                    *b = (s, r0, d);
                }
            }
        }
    }
    let mut out: Vec<(f32, Cand)> = (0..best.len())
        .filter(|&i| {
            let s = best[i].0;
            s >= MIN_SCORE
                && (i == 0 || s >= best[i - 1].0)
                && best.get(i + 1).is_none_or(|n| s > n.0)
        })
        .map(|i| {
            let (s, r0, d) = best[i];
            let c = Cand {
                f: (i as isize - cmax) as f64 * half_tone,
                start: (r0 * STEP) as isize,
                drift: d as f64 * half_tone,
            };
            (s, c)
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, c)| c)
        .collect()
}

/// Tone powers per symbol for candidate `c`: one 256-sample correlation per tone.
fn powers(x: &[Complex32], tw: &[Vec<Complex32>], c: Cand) -> Vec<[f32; 4]> {
    (0..NSYM)
        .map(|i| {
            let fi = c.f + c.drift * (i as f64 - 81.0) / 162.0;
            let step = cis(-TAU * fi / FS);
            let mut rot = Complex32::new(1.0, 0.0);
            let mut acc = [Complex32::default(); 4];
            let base = c.start + (i * NSPS) as isize;
            for n in 0..NSPS {
                if let Some(&v) = usize::try_from(base + n as isize)
                    .ok()
                    .and_then(|j| x.get(j))
                {
                    let y = v * rot;
                    for (a, t) in acc.iter_mut().zip(tw) {
                        *a += y * t[n];
                    }
                }
                rot *= step;
            }
            acc.map(|a| a.norm_sqr())
        })
        .collect()
}

fn sync_score(p: &[[f32; 4]]) -> f32 {
    let (num, den) = p
        .iter()
        .zip(SYNC)
        .map(|(&p, s)| sync_term(p, s))
        .fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
    num / den.max(1e-30)
}

/// Fine frequency, start and drift: coordinate search on the sync score, coarse then fine steps.
fn refine(x: &[Complex32], tw: &[Vec<Complex32>], mut c: Cand) -> Cand {
    let mut best = sync_score(&powers(x, tw, c));
    for (df, dt, dd, n) in [(0.1, 8, 0.2, 4), (0.03, 2, 0.06, 3)] {
        for axis in 0..3 {
            let base = c;
            for j in (-n..=n).filter(|&j| j != 0) {
                let mut t = base;
                match axis {
                    0 => t.f += j as f64 * df,
                    1 => t.start += j * dt,
                    _ => t.drift += j as f64 * dd,
                }
                let s = sync_score(&powers(x, tw, t));
                if s > best {
                    (best, c) = (s, t);
                }
            }
        }
    }
    c
}

/// Soft data bits → Fano → message. Also returns the channel tones and the SNR (2500 Hz).
/// `noise`: mean noise power per tone (the spectrogram bins and the tone correlations both sum
/// one symbol of samples, so they share a scale).
fn demodulate(p: &[[f32; 4]], noise: f64) -> Option<(Message, [u8; NSYM], f64)> {
    let n = NSYM as f64;
    if noise <= 0.0 {
        return None;
    }
    let strong = p
        .iter()
        .zip(SYNC)
        .map(|(p, s)| p[s as usize].max(p[s as usize + 2]) as f64)
        .sum::<f64>()
        / n;
    let amp = (strong - noise).max(0.05 * noise).sqrt();
    let chan: Vec<f64> = p
        .iter()
        .zip(SYNC)
        .map(|(p, s)| {
            let r = |k: usize| (p[k] as f64).sqrt();
            ln_i0(2.0 * amp * r(s as usize + 2) / noise) - ln_i0(2.0 * amp * r(s as usize) / noise)
        })
        .collect();
    let ord = fec::order();
    let llr: [f32; NSYM] = std::array::from_fn(|k| chan[ord[k]] as f32);
    let bits = fec::fano(&llr, FANO_CYCLES)?;
    let message = unpack(bits)?;
    let tones = fec::tones(bits);
    let errors = (0..NSYM)
        .filter(|&i| (chan[i] > 0.0) != (tones[i] >= 2))
        .count();
    if errors > MAX_HARD_ERRORS {
        return None;
    }
    let sig = p
        .iter()
        .zip(&tones)
        .map(|(p, &t)| p[t as usize] as f64)
        .sum::<f64>()
        / n
        - noise;
    let snr_db = 10.0 * (sig / noise).max(1e-3).log10() + 10.0 * (SPACING_HZ / 2500.0).log10();
    Some((message, tones, snr_db))
}

/// Removes a decoded signal: per symbol, the complex amplitude of its tone is measured and the
/// tone taken out.
fn subtract(x: &mut [Complex32], c: Cand, tones: &[u8; NSYM]) {
    for (i, &t) in tones.iter().enumerate() {
        let fi = c.f + c.drift * (i as f64 - 81.0) / 162.0 + (t as f64 - 1.5) * SPACING_HZ;
        let step = cis(TAU * fi / FS);
        let base = c.start + (i * NSPS) as isize;
        let len = x.len();
        let idx = |n: usize| usize::try_from(base + n as isize).ok().filter(|&j| j < len);
        let (mut rot, mut acc) = (Complex32::new(1.0, 0.0), Complex32::default());
        for n in 0..NSPS {
            if let Some(j) = idx(n) {
                acc += x[j] * rot.conj();
            }
            rot *= step;
        }
        let a = acc / NSPS as f32;
        rot = Complex32::new(1.0, 0.0);
        for n in 0..NSPS {
            if let Some(j) = idx(n) {
                x[j] -= a * rot;
            }
            rot *= step;
        }
    }
}

/// 12 kHz audio of one transmission (unit amplitude, continuous phase): `tones` centred on
/// `freq_hz`, drifting linearly by `drift_hz` from the first to the last symbol.
pub fn waveform(tones: &[u8; NSYM], freq_hz: f64, drift_hz: f64) -> Vec<f32> {
    let mut phase = 0.0f64;
    let mut out = Vec::with_capacity(NSYM * NSPS_12K);
    for (i, &t) in tones.iter().enumerate() {
        let f = freq_hz + drift_hz * (i as f64 - 81.0) / 162.0 + (t as f64 - 1.5) * SPACING_HZ;
        for _ in 0..NSPS_12K {
            out.push(phase.cos() as f32);
            phase = (phase + TAU * f / RATE) % TAU;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::pack;

    struct Rng(u64);
    impl Rng {
        fn uni(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn gauss(&mut self) -> f64 {
            let (a, b) = (self.uni().max(1e-300), self.uni());
            (-2.0 * a.ln()).sqrt() * (TAU * b).cos()
        }
    }

    /// (call, grid, dBm, audio centre Hz, drift Hz over the transmission, start offset s, SNR dB).
    type Tx = (&'static str, &'static str, i32, f64, f64, f64, f64);

    /// One slot of 12 kHz audio with unit-variance white noise and the given signals.
    fn slot(txs: &[Tx], seed: u64) -> Vec<f32> {
        let mut rng = Rng(seed);
        let n = (SLOT_S * RATE) as usize;
        let mut a: Vec<f32> = (0..n).map(|_| rng.gauss() as f32).collect();
        for &(call, grid, dbm, f, drift, dt, snr) in txs {
            // SNR = (A²/2) / (N0 · 2500) with N0 = σ² / (RATE / 2).
            let amp = (2.0 * 10f64.powf(snr / 10.0) * 2500.0 / (RATE / 2.0)).sqrt() as f32;
            let w = waveform(&fec::tones(pack(call, grid, dbm).unwrap()), f, drift);
            let s0 = ((START_S + dt) * RATE) as usize;
            for (v, s) in a[s0..].iter_mut().zip(w) {
                *v += amp * s;
            }
        }
        a
    }

    fn check(txs: &[Tx], got: &[Decoded]) {
        assert_eq!(got.len(), txs.len(), "{got:#?}");
        for &(call, grid, dbm, f, drift, dt, snr) in txs {
            let d = got
                .iter()
                .find(|d| d.message.call == call)
                .unwrap_or_else(|| panic!("{call} missing: {got:#?}"));
            assert_eq!((d.message.grid.as_str(), d.message.dbm), (grid, dbm));
            assert!((d.freq_hz - f).abs() < 0.2, "{d:?}");
            assert!((d.dt_s - dt).abs() < 0.05, "{d:?}");
            let per_min = drift * 60.0 / 110.6;
            assert!((d.drift_hz_per_min - per_min).abs() < 0.3, "{d:?}");
            assert!((d.snr_db - snr).abs() < 2.0, "{d:?}");
        }
    }

    #[test]
    fn decodes_overlapping_and_drifting_signals_at_minus_20_db() {
        let txs: [Tx; 5] = [
            ("OZ1RST", "JO65", 30, 1_440.0, 0.0, 0.0, -20.0),
            ("DL2XYZ", "JO62", 23, 1_490.0, 0.0, 0.5, -20.0),
            // 4.5 Hz from DL2XYZ: the two 6 Hz wide signals overlap.
            ("G4ABC", "IO91", 37, 1_494.5, 0.0, -0.3, -20.0),
            ("SM5XYZ", "JO89", 10, 1_530.0, 3.0, 1.0, -20.0),
            ("K1ABC", "FN42", 37, 1_580.0, -2.0, 0.2, -24.0),
        ];
        check(&txs, &decode(&slot(&txs, 0x5EED_1234_ABCD)));
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        assert!(decode(&slot(&[], 77)).is_empty());
        assert!(decode(&[]).is_empty());
    }

    /// Real recording (`WSPR_WAV=… cargo test --release -p wspr golden -- --ignored --nocapture`):
    /// a 2-minute slot of 12 kHz 16-bit mono audio is decoded and printed. `WSPR_EXPECT`, a
    /// comma-separated list of callsigns, names decodes that must all be found (an independent
    /// reference, not our own output). Skips cleanly when `WSPR_WAV` is unset, so a checkout with no
    /// download stays green; `testdata/golden.sh` fetches the recording and runs this.
    #[test]
    #[ignore]
    fn golden() {
        let Ok(path) = std::env::var("WSPR_WAV") else {
            return;
        };
        let bytes = std::fs::read(&path).unwrap();
        let audio: Vec<f32> = bytes[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32)
            .collect();
        let out = decode(&audio);
        println!("{} ({} decodes)", path, out.len());
        for d in &out {
            let m = &d.message;
            println!(
                "{:5.1} dB {:5.1} s {:7.1} Hz  {} {} {}",
                d.snr_db, d.dt_s, d.freq_hz, m.call, m.grid, m.dbm
            );
        }
        if let Ok(expect) = std::env::var("WSPR_EXPECT") {
            for want in expect.split(',').filter(|s| !s.is_empty()) {
                assert!(
                    out.iter().any(|d| d.message.call == want),
                    "{want} not among the decodes"
                );
            }
        }
    }
}
