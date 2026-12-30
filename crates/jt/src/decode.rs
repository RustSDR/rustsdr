//! Receive side: finds and decodes JT65 and JT9 signals in one 60 s period of 12 kHz audio.
//!
//! Coarse search on a spectrogram (one-symbol windows at half-symbol steps, half-tone bins) for
//! the sync tone following the sync vector; per candidate a complex baseband of the whole period,
//! fine time and frequency on the sync symbols, the power of every tone in every symbol, then for
//! JT65 hard decisions into the Reed-Solomon decoder (Berlekamp–Massey, up to 25 symbol errors),
//! for JT9 soft bits into the Fano decoder.
//!
//! shortcut: JT65 hard decisions only; WSJT-X's soft-decision (Koetter–Vardy / FT) decoder reaches
//! about 2–3 dB further. No subtraction of decoded signals, and the two-tone shorthand messages
//! (RO, RRR, 73) and the inverted sync of "OOO" messages are not read.

use crate::{Message, Mode, jt65, jt9, message};
use num_complex::Complex32;
use rustfft::FftPlanner;
use sdr_dsp::cis;
use std::f64::consts::{PI, TAU};

/// Audio sample rate the decoder works at.
pub const RATE: f64 = 12_000.0;

#[derive(Clone, Debug)]
pub struct Options {
    /// Lowest and highest sync-tone (tone 0) frequency searched (Hz).
    pub min_hz: f64,
    pub max_hz: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { min_hz: 200.0, max_hz: 2_800.0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub mode: Mode,
    pub message: Message,
    /// Audio frequency of tone 0, the sync tone (Hz).
    pub freq_hz: f64,
    /// Start of the first symbol relative to (period start + 1 s), seconds.
    pub dt_s: f64,
    /// SNR in a 2500 Hz bandwidth (dB).
    pub snr_db: i32,
    /// Symbols the error correction put right.
    pub errors: usize,
}

/// Coarse DT search range (s) either side of the nominal start.
const DT_REACH_S: f64 = 2.5;
/// Candidates whose sync-tone power on sync symbols is at least this many times that on data
/// symbols (noise alone gives about 1 ± 0.2).
const MIN_SYNC: f32 = 1.5;

/// Decodes every signal of `mode` in `audio`: 12 kHz samples starting at a period boundary
/// (missing samples count as silence). The scale of the samples does not matter.
pub fn decode(audio: &[f32], mode: Mode, opts: &Options) -> Vec<Decoded> {
    let nmax = (mode.period_s() * RATE) as usize;
    let mut dd = vec![0f32; nmax];
    let n = audio.len().min(nmax);
    dd[..n].copy_from_slice(&audio[..n]);
    let mut planner = FftPlanner::<f32>::new();
    let mut spectrum: Vec<Complex32> = dd.iter().map(|v| Complex32::new(*v, 0.0)).collect();
    planner.plan_fft_forward(nmax).process(&mut spectrum);
    let mut out: Vec<Decoded> = Vec::new();
    for (f, s0) in candidates(&dd, mode, opts, &mut planner) {
        if let Some(d) = decode_one(&spectrum, mode, f, s0, &mut planner)
            && out.iter().all(|o| o.message != d.message)
        {
            out.push(d);
        }
    }
    out
}

/// (sync-tone frequency, start of symbol 0 in samples) of the likely signals, best first.
fn candidates(dd: &[f32], mode: Mode, opts: &Options, planner: &mut FftPlanner<f32>) -> Vec<(f64, f64)> {
    let sps = mode.sps();
    let l = sps.round() as usize;
    let nfft = 2 * l;
    let step = sps / 2.0;
    let df = RATE / nfft as f64;
    let ia = ((opts.min_hz / df).round() as usize).max(1);
    let ib = ((opts.max_hz / df).round() as usize).min(nfft / 2 - 1);
    if ia >= ib {
        return Vec::new();
    }
    let fft = planner.plan_fft_forward(nfft);
    let mut buf = vec![Complex32::default(); nfft];
    let nframes = ((dd.len() - l) as f64 / step) as usize;
    let p: Vec<Vec<f32>> = (0..nframes)
        .map(|m| {
            let at = (m as f64 * step).round() as usize;
            buf.fill(Complex32::default());
            for (b, x) in buf.iter_mut().zip(&dd[at..at + l]) {
                b.re = *x;
            }
            fft.process(&mut buf);
            buf[ia..=ib].iter().map(|c| c.norm_sqr()).collect()
        })
        .collect();
    let sync = mode.sync();
    let (nsync, ndata) = (sync.iter().filter(|y| **y == 1).count() as f32, sync.iter().filter(|y| **y == 0).count() as f32);
    let jc = (mode.start_s() / (step / RATE)).round() as isize;
    let jz = (DT_REACH_S / (step / RATE)).round() as isize;
    let mut best = vec![(0f32, 0isize); ib - ia + 1];
    for (bi, b) in best.iter_mut().enumerate() {
        for j in jc - jz..=jc + jz {
            let (mut ss, mut sd) = (0f32, 0f32);
            for (k, y) in sync.iter().enumerate() {
                let m = j + 2 * k as isize;
                if m < 0 || m >= nframes as isize {
                    continue;
                }
                if *y == 1 {
                    ss += p[m as usize][bi];
                } else {
                    sd += p[m as usize][bi];
                }
            }
            let score = if sd > 0.0 { (ss / nsync) / (sd / ndata) } else { 0.0 };
            if score > b.0 {
                *b = (score, j);
            }
        }
    }
    let mut order: Vec<usize> = (0..best.len()).filter(|i| best[*i].0 >= MIN_SYNC).collect();
    order.sort_by(|a, b| best[*b].0.total_cmp(&best[*a].0));
    let mut taken = vec![false; best.len()];
    let mut out = Vec::new();
    for bi in order {
        if taken[bi] || out.len() >= 30 {
            continue;
        }
        // One tone either side belongs to the same signal.
        taken[bi.saturating_sub(2)..(bi + 3).min(best.len())].fill(true);
        out.push(((ia + bi) as f64 * df, best[bi].1 as f64 * step));
    }
    out
}

fn decode_one(spectrum: &[Complex32], mode: Mode, f: f64, s0: f64, planner: &mut FftPlanner<f32>) -> Option<Decoded> {
    let nfft1 = spectrum.len();
    let (baud, spacing, ntones) = (mode.baud(), mode.spacing(), mode.tones());
    // Baseband: sync tone at 0 Hz, wide enough for every tone.
    let ndown = if mode == Mode::Jt9 { 64 } else { 32 / spacing };
    let nfft2 = nfft1 / ndown;
    let fs2 = RATE / ndown as f64;
    let df1 = RATE / nfft1 as f64;
    let lo = ((f - 2.0 * baud) / df1).round().max(0.0) as usize;
    let hi = (((f + ((ntones - 1) * spacing) as f64 * baud + 2.0 * baud) / df1).round() as usize).min(nfft1 / 2);
    let k0 = (f / df1).round() as isize;
    let taper = (baud / df1) as usize;
    let mut cd = vec![Complex32::default(); nfft2];
    for k in lo..=hi {
        let edge = (k - lo).min(hi - k);
        let w = if edge < taper { 0.5 * (1.0 - (PI * edge as f64 / taper as f64).cos()) } else { 1.0 };
        cd[(k as isize - k0).rem_euclid(nfft2 as isize) as usize] = spectrum[k] * w as f32;
    }
    planner.plan_fft_inverse(nfft2).process(&mut cd);

    let nds = mode.sps() / ndown as f64;
    let n = nds as usize;
    let twiddle: Vec<Vec<Complex32>> = (0..ntones)
        .map(|t| (0..n).map(|i| cis(-TAU * (t * spacing) as f64 * baud * i as f64 / fs2)).collect())
        .collect();
    let corr = |cd: &[Complex32], i0: isize, k: usize, tone: usize| {
        let start = i0 + (k as f64 * nds).round() as isize;
        let mut acc = Complex32::default();
        for (t, w) in twiddle[tone].iter().enumerate() {
            let i = start + t as isize;
            if i >= 0 && (i as usize) < cd.len() {
                acc += cd[i as usize] * w;
            }
        }
        acc
    };
    let sync = mode.sync();
    let sync_power = |cd: &[Complex32], i0: isize| -> f32 {
        sync.iter().enumerate().filter(|(_, y)| **y == 1).map(|(k, _)| corr(cd, i0, k, 0).norm_sqr()).sum()
    };
    let best_time = |cd: &[Complex32], around: isize, reach: isize| {
        (around - reach..=around + reach).max_by(|a, b| sync_power(cd, *a).total_cmp(&sync_power(cd, *b))).unwrap()
    };
    let mut i0 = best_time(&cd, (s0 / ndown as f64).round() as isize, (nds / 2.0) as isize + 1);
    // Fine frequency: ±a quarter of the symbol rate.
    let (mut best_d, mut best_p) = (0.0, f32::MIN);
    for step in -5..=5 {
        let d = baud / 4.0 * step as f64 / 5.0;
        let shifted: Vec<Complex32> = cd.iter().enumerate().map(|(t, v)| v * cis(-TAU * d * t as f64 / fs2)).collect();
        let p = sync_power(&shifted, i0);
        if p > best_p {
            (best_d, best_p) = (d, p);
        }
    }
    cd.iter_mut().enumerate().for_each(|(t, v)| *v *= cis(-TAU * best_d * t as f64 / fs2));
    i0 = best_time(&cd, i0, 3);

    let s2: Vec<Vec<f32>> = (0..mode.nsym()).map(|k| (0..ntones).map(|t| corr(&cd, i0, k, t).norm_sqr()).collect()).collect();
    let (dat, errors) = if mode == Mode::Jt9 {
        jt9::decode(&s2)?
    } else {
        let data: Vec<usize> = (0..mode.nsym()).filter(|k| sync[*k] == 0).collect();
        let hard: [u8; 63] = std::array::from_fn(|j| {
            let ps = &s2[data[j]][2..];
            (0..64).max_by(|a, b| ps[*a].total_cmp(&ps[*b])).unwrap() as u8
        });
        jt65::decode(&hard)?
    };
    let message = message::unpack(&dat)?;
    // SNR: power in the sent tones above the mean of the others, one bin (= baud) scaled to 2500 Hz.
    let tones = mode.encode(&dat);
    let (mut sp, mut np) = (0f64, 0f64);
    for (ps, t) in s2.iter().zip(tones) {
        let on = ps[t as usize] as f64;
        sp += on;
        np += (ps.iter().sum::<f32>() as f64 - on) / (ntones - 1) as f64;
    }
    let ratio = ((sp - np) / np.max(1e-30)).max(1e-6) * baud / 2500.0;
    Some(Decoded {
        mode,
        message,
        freq_hz: f + best_d,
        dt_s: (i0 * ndown as isize) as f64 / RATE - mode.start_s(),
        snr_db: (10.0 * ratio.log10()).round().max(-60.0) as i32,
        errors,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Gaussian noise from a fixed seed (xorshift + Box–Muller).
    pub fn noise(n: usize, sigma: f64, seed: u64) -> Vec<f32> {
        let mut x = seed.max(1);
        let mut uni = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..n).map(|_| (sigma * (-2.0 * uni().max(1e-300).ln()).sqrt() * (TAU * uni()).cos()) as f32).collect()
    }

    /// Noise σ for a unit-amplitude real sine to sit at `snr_db` in 2500 Hz, at 12 kHz.
    pub fn sigma_for(snr_db: f64) -> f64 {
        (0.5 / (10f64.powf(snr_db / 10.0) * 2500.0 / 6000.0)).sqrt()
    }

    pub fn add(win: &mut [f32], tones: &[u8], mode: Mode, f0: f64, dt: f64) {
        let start = ((mode.start_s() + dt) * RATE).round() as usize;
        for (w, s) in win[start..].iter_mut().zip(crate::waveform(tones, mode, f0, RATE)) {
            *w += s.im;
        }
    }

    #[test]
    fn decodes_each_submode_with_offsets() {
        for (k, (mode, text, snr)) in [
            (Mode::Jt65A, "CQ K1ABC FN42", -20.0),
            (Mode::Jt65B, "K1ABC W9XYZ R-15", -19.0),
            (Mode::Jt65C, "TNX BOB 73 GL", -18.0),
            (Mode::Jt9, "K1ABC W9XYZ +05", -25.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut win = noise((mode.period_s() * RATE) as usize, sigma_for(snr), 7 + k as u64);
            add(&mut win, &mode.encode(&crate::pack(text)), mode, 1234.5, 0.42);
            add(&mut win, &mode.encode(&crate::pack("W9XYZ K1ABC 73")), mode, 700.0, -0.6);
            let out = decode(&win, mode, &Options::default());
            let texts: Vec<&str> = out.iter().map(|d| d.message.text.as_str()).collect();
            assert!(texts.contains(&text) && texts.contains(&"W9XYZ K1ABC 73"), "{mode:?}: {out:?}");
            let d = out.iter().find(|d| d.message.text == text).unwrap();
            assert!((d.freq_hz - 1234.5).abs() < mode.baud() / 4.0, "{d:?}");
            assert!((d.dt_s - 0.42).abs() < 0.03, "{d:?}");
            assert!((d.snr_db as f64 - snr).abs() <= 3.0, "{d:?}");
        }
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        for (s, mode) in Mode::ALL.into_iter().enumerate() {
            assert!(decode(&noise(720_000, 1.0, 50 + s as u64), mode, &Options::default()).is_empty());
        }
    }

    /// WSJT-X's sample recordings (`JT_WAV_DIR=… cargo test -p jt wav -- --ignored
    /// --nocapture`): every `<name>.wav` (12 kHz 16-bit mono, one period) is decoded as JT65A, or
    /// `JT_MODE=JT65B` / `JT9`, and printed.
    #[test]
    #[ignore]
    fn wav() {
        let Ok(dir) = std::env::var("JT_WAV_DIR") else { return };
        let mode = std::env::var("JT_MODE").ok().and_then(|m| Mode::from_name(&m)).unwrap_or_default();
        let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wav")).collect();
        paths.sort();
        for p in paths {
            let bytes = std::fs::read(&p).unwrap();
            let audio: Vec<f32> = bytes[44..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32).collect();
            let opts = Options { min_hz: 200.0, max_hz: 4_000.0 };
            let out = decode(&audio, mode, &opts);
            println!("== {} ({} decodes)", p.display(), out.len());
            for d in &out {
                println!("{:4} {:5.1} {:5.0} {:2} {}", d.snr_db, d.dt_s, d.freq_hz, d.errors, d.message.text);
            }
        }
    }
}
