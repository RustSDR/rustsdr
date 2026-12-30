//! MSK144 (WSJT-X `lib/genmsk_128_90.f90`, `encode_128_90.f90`, `crc13.cpp`, `msk144sim.f90`,
//! GPL-3.0): meteor-scatter pings. The 77-bit message plus CRC-13 → LDPC(128,90) → a 144-bit frame
//! `S8 D48 S8 D80` sent over and over at 2000 bit/s as MSK (offset QPSK with half-sine pulses,
//! tones 500 Hz either side of the centre), 72 ms per frame, for the whole 15 s period.
//!
//! The receiver looks for the two sync words at every sample, measures phase and frequency from
//! them, demodulates one frame coherently (and the average of two or three in a row), and runs
//! belief propagation and the CRC.
//!
//! shortcut: the centre is fixed at 1500 Hz ± 100 Hz (WSJT-X's defaults); no short (MSK40)
//! messages, no OSD, and no a-priori decoding. Add them if pings are missed that WSJT-X decodes.

use crate::fst4::{Checks, load_matrices};
use num_complex::Complex32;
use rustfft::FftPlanner;
use sdr_dsp::cis;
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

pub const N: usize = 128;
const K: usize = 90;
/// Bits per frame, samples per bit at 12 kHz, samples per frame.
pub const NBITS: usize = 144;
const SPB: usize = 6;
const FRAME: usize = NBITS * SPB;
pub const RATE: f64 = 12_000.0;
pub const PERIOD_S: f64 = 15.0;
/// Centre audio frequency and the search either side of it (Hz).
pub const CENTRE_HZ: f64 = 1_500.0;
const TOL_HZ: f64 = 100.0;
const SYNC: [u8; 8] = [0, 1, 1, 1, 0, 0, 1, 0];
/// Sync words start at bits 0 and 56 of the frame.
const SYNC2: usize = 56 * SPB;
/// Candidates tried per period, best sync first.
const MAX_CANDIDATES: usize = 200;

struct Code {
    generator: Vec<Vec<u8>>,
    checks: Checks,
}

fn code() -> &'static Code {
    static C: OnceLock<Code> = OnceLock::new();
    C.get_or_init(|| {
        let (generator, checks) = load_matrices(
            N,
            K,
            include_str!("../data/msk144_128_90_generator.txt"),
            include_str!("../data/msk144_128_90_parity.txt"),
        );
        Code { generator, checks }
    })
}

/// CRC-13 (polynomial 0x15D7) as WSJT-X computes it: the 77 bits, zero-padded to 96, divided.
pub fn crc13(bits: &[u8]) -> u16 {
    let mut r = 0u16;
    for b in bits[..77].iter().copied().chain([0; 19]) {
        let top = r >> 12 & 1;
        r = (r << 1 | b as u16) & 0x1FFF;
        if top == 1 {
            r ^= 0x15D7;
        }
    }
    r
}

/// The 128-bit codeword: 77 message bits, CRC-13, 38 parity bits.
pub fn codeword(msg: &[u8; 77]) -> [u8; N] {
    let mut cw = [0u8; N];
    cw[..77].copy_from_slice(msg);
    let crc = crc13(msg);
    for i in 0..13 {
        cw[77 + i] = (crc >> (12 - i) & 1) as u8;
    }
    let info = cw;
    for (p, row) in cw[K..].iter_mut().zip(&code().generator) {
        *p = row.iter().zip(&info).fold(0, |a, (g, b)| a ^ (g & b));
    }
    cw
}

/// The frame's 144 bits: sync, 48 codeword bits, sync, 80 codeword bits.
fn frame_bits(cw: &[u8; N]) -> [u8; NBITS] {
    let mut f = [0u8; NBITS];
    f[..8].copy_from_slice(&SYNC);
    f[8..56].copy_from_slice(&cw[..48]);
    f[56..64].copy_from_slice(&SYNC);
    f[64..].copy_from_slice(&cw[48..]);
    f
}

/// The 144 tones (0: centre − 500 Hz, 1: centre + 500 Hz) of one frame.
pub fn tones(msg: &[u8; 77]) -> [u8; NBITS] {
    let b = frame_bits(&codeword(msg)).map(|x| 2 * x as i32 - 1);
    let mut t = [0u8; NBITS];
    for i in 0..72 {
        t[2 * i] = (1 - (b[2 * i + 1] * b[2 * i] + 1) / 2) as u8;
        t[2 * i + 1] = (1 + (b[2 * i + 1] * b[(2 * i + 2) % NBITS] - 1) / 2) as u8;
    }
    t
}

/// `len` samples of unit-amplitude complex MSK, the frame repeated from sample 0, centred on `fc`
/// Hz, at `fs` samples/s.
pub fn waveform(tones: &[u8; NBITS], fc: f64, fs: f64, len: usize) -> Vec<Complex32> {
    let spb = fs / 2000.0;
    let mut phase = 0f64;
    (0..len)
        .map(|i| {
            let t = tones[(i as f64 / spb) as usize % NBITS];
            let s = Complex32::from_polar(1.0, phase as f32);
            phase = (phase + TAU * (fc + if t == 1 { 500.0 } else { -500.0 }) / fs) % TAU;
            s
        })
        .collect()
}

/// Half-sine pulse over two bits.
fn pulse() -> [f32; 2 * SPB] {
    std::array::from_fn(|i| (i as f64 * PI / (2 * SPB) as f64).sin() as f32)
}

/// Bit `n` (from 0) of a frame starting at sample 0: its pulse starts at 6·(n − 1) and lies on
/// the imaginary axis (n odd) or the negative real axis (n even), times the bit (±1).
fn axis(n: usize) -> Complex32 {
    if n % 2 == 1 { Complex32::new(0.0, 1.0) } else { Complex32::new(-1.0, 0.0) }
}

/// One sync word's template, from 6 samples before its first bit (54 samples).
fn sync_template() -> Vec<Complex32> {
    let p = pulse();
    let mut t = vec![Complex32::default(); 9 * SPB];
    for (n, b) in SYNC.iter().enumerate() {
        for (i, v) in p.iter().enumerate() {
            t[n * SPB + i] += axis(n) * (2.0 * *b as f32 - 1.0) * *v;
        }
    }
    t
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub bits: [u8; 77],
    /// Centre frequency (Hz).
    pub freq_hz: f64,
    /// Start of the first frame decoded, seconds into the period.
    pub t_s: f64,
    /// SNR in 2500 Hz during the ping (dB).
    pub snr_db: i32,
    /// LDPC hard errors corrected.
    pub errors: usize,
    /// Frames averaged (1–3).
    pub frames: usize,
}

/// Decodes every MSK144 message in one period of 12 kHz audio.
pub fn decode(audio: &[f32]) -> Vec<Decoded> {
    let n = audio.len();
    if n < 2 * FRAME {
        return Vec::new();
    }
    // Complex baseband, centre at 0 Hz, ±1200 Hz kept.
    let mut planner = FftPlanner::<f32>::new();
    let mut sp: Vec<Complex32> = audio.iter().map(|v| Complex32::new(*v, 0.0)).collect();
    planner.plan_fft_forward(n).process(&mut sp);
    let df = RATE / n as f64;
    let k0 = (CENTRE_HZ / df).round() as isize;
    let kw = (1_200.0 / df) as isize;
    let mut x = vec![Complex32::default(); n];
    for k in -kw..=kw {
        x[k.rem_euclid(n as isize) as usize] = sp[(k0 + k) as usize] / n as f32;
    }
    planner.plan_fft_inverse(n).process(&mut x);

    let tmpl = sync_template();
    let sync_at = |y: &[Complex32], m: isize| -> Complex32 {
        let mut acc = Complex32::default();
        for (i, t) in tmpl.iter().enumerate() {
            let j = m - SPB as isize + i as isize;
            if j >= 0 && (j as usize) < y.len() {
                acc += y[j as usize] * t.conj();
            }
        }
        acc
    };
    // Coarse search: both sync words of a frame, in 25 Hz steps (the 4 ms sync word barely notices).
    // Per start sample: the best score (over the median) of any offset, and that offset.
    let mut best = vec![(0f32, 0f64); n - FRAME - SYNC2];
    for step in -4..=4 {
        let fo = step as f64 * TOL_HZ / 4.0;
        let y: Vec<Complex32> = x.iter().enumerate().map(|(t, v)| v * cis(-TAU * fo * t as f64 / RATE)).collect();
        let s: Vec<f32> = (0..n - FRAME).map(|m| sync_at(&y, m as isize).norm_sqr()).collect();
        let f: Vec<f32> = (0..best.len()).map(|m| s[m] + s[m + SYNC2]).collect();
        let mut sorted = f.clone();
        sorted.sort_by(f32::total_cmp);
        let median = sorted[sorted.len() / 2].max(1e-30);
        for (b, v) in best.iter_mut().zip(&f) {
            if v / median > b.0 {
                *b = (v / median, fo);
            }
        }
    }
    // Peaks at least one bit apart, well above the noise.
    let mut cands: Vec<(f32, usize, f64)> = (0..best.len())
        .filter(|&m| best[m].0 > 6.0 && best[m.saturating_sub(SPB)..(m + SPB + 1).min(best.len())].iter().all(|b| b.0 <= best[m].0))
        .map(|m| (best[m].0, m, best[m].1))
        .collect();
    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    cands.truncate(MAX_CANDIDATES);

    let p = pulse();
    // Phase and frequency from a frame's two sync words; then its 144 soft bits.
    let demod = |m: usize, fo: f64| -> Option<([f32; NBITS], f64, f64)> {
        if m + FRAME + SPB > n || m < SPB {
            return None;
        }
        let mix = |fo: f64| -> Vec<Complex32> {
            (m - SPB..m + FRAME + SPB).map(|t| x[t] * cis(-TAU * fo * t as f64 / RATE)).collect()
        };
        let y = mix(fo);
        let (c1, c2) = (sync_at(&y, SPB as isize), sync_at(&y, (SPB + SYNC2) as isize));
        let fo = fo + (c2 * c1.conj()).arg() as f64 * RATE / (TAU * SYNC2 as f64);
        let y = mix(fo);
        let (c1, c2) = (sync_at(&y, SPB as isize), sync_at(&y, (SPB + SYNC2) as isize));
        let rot = (c1 + c2).conj() / (c1 + c2).norm().max(1e-30);
        let soft: [f32; NBITS] = std::array::from_fn(|k| {
            let start = SPB * k; // = 6·(k − 1) + the 6 samples before the frame
            let c: Complex32 = p.iter().enumerate().map(|(i, v)| y[start + i] * *v).sum();
            (c * rot * axis(k).conj()).re
        });
        Some((soft, fo, (c1 + c2).norm() as f64))
    };

    let mut out: Vec<Decoded> = Vec::new();
    for (_, m, fo) in cands {
        let Some((first, fo1, _)) = demod(m, fo) else { continue };
        let mut sum = first;
        for frames in 1..=3 {
            if frames > 1 {
                let Some((next, _, _)) = demod(m + (frames - 1) * FRAME, fo1) else { break };
                sum.iter_mut().zip(next).for_each(|(s, v)| *s += v);
            }
            let Some((bits, errors, snr_db)) = try_decode(&sum, frames) else { continue };
            if out.iter().all(|d| d.bits != bits) {
                out.push(Decoded { bits, freq_hz: CENTRE_HZ + fo1, t_s: m as f64 / RATE, snr_db, errors, frames });
            }
            break;
        }
    }
    out
}

/// Soft bits of a frame (or the sum of `frames`) → message bits, hard errors, SNR in 2500 Hz.
fn try_decode(soft: &[f32; NBITS], frames: usize) -> Option<([u8; 77], usize, i32)> {
    // Amplitude and noise from the moments of |soft|.
    let mean = soft.iter().map(|v| v.abs() as f64).sum::<f64>() / NBITS as f64;
    let var = (soft.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / NBITS as f64 - mean * mean).max(1e-30);
    let mut llr = [0f32; N];
    for (l, s) in llr.iter_mut().zip(soft[8..56].iter().chain(&soft[64..])) {
        *l = (2.0 * mean * *s as f64 / var).clamp(-30.0, 30.0) as f32;
    }
    let (cw, errors) = sdr_dsp::ldpc::decode(&code().checks, &llr, 30)?;
    let crc = cw[77..K].iter().fold(0u16, |a, b| a << 1 | *b as u16);
    if crc13(&cw) != crc {
        return None;
    }
    // A pulse sums 6 samples' worth of amplitude; the noise in one soft value has half the complex
    // noise power times 6. SNR = A² / σ² per 12 kHz sample, scaled to 2500 Hz.
    let a = mean / (6.0 * frames as f64);
    let sigma2 = 2.0 * var / (6.0 * frames as f64);
    let snr = (a * a / sigma2).max(1e-6) * RATE / 2500.0;
    Some((cw[..77].try_into().unwrap(), errors, (10.0 * snr.log10()).round() as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::tests::{noise, sigma_for};

    #[test]
    fn code_and_crc() {
        let msg = crate::pack("K1ABC W9XYZ EN37").unwrap();
        let cw = codeword(&msg);
        assert_eq!(sdr_dsp::ldpc::failed_checks(&code().checks, &cw), 0);
        assert_ne!(crc13(&msg), 0);
        let mut llr: [f32; N] = std::array::from_fn(|i| if cw[i] == 1 { 3.0 } else { -3.0 });
        for i in (0..N).step_by(11) {
            llr[i] = -llr[i] * 0.3;
        }
        assert_eq!(sdr_dsp::ldpc::decode(&code().checks, &llr, 30).unwrap().0, cw);
    }

    /// One period of noise with MSK144 pings of `(text, start s, length s, SNR dB)`.
    fn period(pings: &[(&str, f64, f64, f64)], seed: u64) -> Vec<f32> {
        let n = (PERIOD_S * RATE) as usize;
        let mut a = noise(n, sigma_for(0.0), seed);
        for (text, t0, len, snr) in pings {
            let w = waveform(&tones(&crate::pack(text).unwrap()), CENTRE_HZ + 23.0, RATE, n);
            let amp = 10f64.powf(snr / 20.0) as f32;
            let (s, e) = ((t0 * RATE) as usize, ((t0 + len) * RATE) as usize);
            for (o, v) in a[s..e].iter_mut().zip(&w[s..e]) {
                *o += amp * v.re;
            }
        }
        a
    }

    #[test]
    fn decodes_pings() {
        let audio = period(&[("CQ K1ABC FN42", 3.21, 0.2, 2.0), ("K1ABC W9XYZ R-07", 9.5, 1.0, -3.0)], 3);
        let out = decode(&audio);
        let texts: Vec<String> = out.iter().map(|d| crate::unpack(&d.bits, &mut Default::default()).unwrap().text).collect();
        assert!(texts.contains(&"CQ K1ABC FN42".to_string()) && texts.contains(&"K1ABC W9XYZ R-07".to_string()), "{out:?}");
        let d = &out[texts.iter().position(|t| t == "CQ K1ABC FN42").unwrap()];
        assert!((d.freq_hz - 1523.0).abs() < 3.0 && d.t_s >= 3.2 && d.t_s < 3.42, "{d:?}");
        assert!((d.snr_db - 2).abs() <= 3, "{d:?}");
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        assert!(decode(&noise(180_000, 1.0, 9)).is_empty());
    }

    /// WSJT-X's MSK144 sample recordings (`MSK144_WAV_DIR=… cargo test -p ft8 msk144_wav --
    /// --ignored --nocapture`): every `<name>.wav` (12 kHz 16-bit mono, one 15 s period).
    #[test]
    #[ignore]
    fn msk144_wav() {
        let Ok(dir) = std::env::var("MSK144_WAV_DIR") else { return };
        let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wav")).collect();
        paths.sort();
        for p in paths {
            let bytes = std::fs::read(&p).unwrap();
            let audio: Vec<f32> = bytes[44..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32).collect();
            let out = decode(&audio);
            println!("== {} ({} decodes)", p.display(), out.len());
            for d in &out {
                let text = crate::unpack(&d.bits, &mut Default::default()).map(|m| m.text).unwrap_or_default();
                println!("{:4} {:5.2} {:5.0} {:2} {} {}", d.snr_db, d.t_s, d.freq_hz, d.errors, d.frames, text);
            }
        }
    }
}
