//! Receive side (spec section 5): finds and decodes JS8 signals in one period of 12 kHz audio.
//!
//! Coarse search on a spectrogram with the three Costas blocks, then per candidate: a narrow
//! complex baseband, fine time/frequency on the Costas symbols, 8-bin symbol spectra → LLRs,
//! LDPC belief propagation (4 LLR variants), CRC-12. Decoded signals are subtracted and the
//! search repeated (up to 3 passes) so weaker signals underneath show up.

use crate::ldpc;
use crate::modem::{Frame, Submode, crc12};
use num_complex::Complex32;
use sdr_dsp::{cis, ln_i0};
use rustfft::{Fft, FftPlanner};
use serde::Serialize;
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

/// Audio sample rate the decoder works at.
pub const RATE: f64 = 12_000.0;

#[derive(Clone, Debug)]
pub struct Options {
    /// Lowest and highest tone-0 offset searched (Hz).
    pub min_hz: f64,
    pub max_hz: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            min_hz: 100.0,
            max_hz: 4910.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Decoded {
    /// The 12 payload characters and the frame flags `i3` (FIRST/LAST/DATA); see [`crate::unpack`].
    pub frame: Frame,
    /// Audio frequency of tone 0 (Hz).
    pub freq_hz: f64,
    /// Start of symbol 0 relative to (period start + start offset), seconds.
    pub dt_s: f64,
    /// SNR in a 2500 Hz bandwidth (dB).
    pub snr_db: i32,
    /// `1 − hard errors / 60`; below ~0.17 the decode is doubtful.
    pub quality: f32,
    pub submode: Submode,
}

/// Per-submode constants (spec 5.1).
struct Params {
    nsps: usize,
    nstep: usize,
    nmax: usize,
    jz: isize,
    nds: usize,
    ndown: usize,
    ndd: usize,
    /// Candidate de-duplication distance (Hz).
    az: f64,
}

impl Params {
    fn new(mode: Submode) -> Self {
        let nsps = mode.nsps();
        let (jz, nds, ndd, az) = match mode {
            Submode::Normal => (62, 32, 100, 4.0),
            Submode::Fast => (144, 20, 100, 8.0),
            Submode::Turbo => (172, 12, 120, 12.0),
            Submode::Slow => (32, 32, 94, 2.0),
        };
        Self {
            nsps,
            nstep: nsps / 4,
            nmax: mode.period_s() as usize * RATE as usize,
            jz,
            nds,
            ndown: nsps / nds,
            ndd,
            az,
        }
    }
    fn ndfft1(&self) -> usize {
        self.nsps * self.ndd
    }
    fn fs2(&self) -> f64 {
        RATE / self.ndown as f64
    }
}

struct Candidate {
    f1: f64,
    /// Start of symbol 0, in samples from the window start.
    s0: isize,
}

struct Found {
    d: Decoded,
    tones: [u8; 79],
    s0: isize,
}

struct Decoder<'a> {
    mode: Submode,
    p: Params,
    opts: &'a Options,
    planner: FftPlanner<f32>,
    /// `twiddle[tone][t] = e^{-i 2π tone t / nds}`.
    twiddle: Vec<Vec<Complex32>>,
}

/// Decodes every JS8 frame of submode `mode` in `audio`: 12 kHz samples starting at a period
/// boundary (missing samples count as silence). The scale of the samples does not matter.
pub fn decode(audio: &[f32], mode: Submode, opts: &Options) -> Vec<Decoded> {
    let p = Params::new(mode);
    let mut dd = vec![0f32; p.nmax];
    let n = audio.len().min(p.nmax);
    dd[..n].copy_from_slice(&audio[..n]);
    let twiddle = (0..8)
        .map(|k| {
            (0..p.nds)
                .map(|t| cis(-TAU * (k * t) as f64 / p.nds as f64))
                .collect()
        })
        .collect();
    let mut dec = Decoder {
        mode,
        p,
        opts,
        planner: FftPlanner::new(),
        twiddle,
    };
    let mut found: Vec<Decoded> = Vec::new();
    for pass in 0..3 {
        let cands = dec.candidates(&dd);
        let spectrum = dec.spectrum(&dd);
        let mut fresh: Vec<Found> = Vec::new();
        let mut improved = false;
        for c in cands {
            let Some(f) = dec.decode_one(&spectrum, &c) else {
                continue;
            };
            match found.iter_mut().find(|d| d.frame == f.d.frame) {
                Some(old) if f.d.snr_db > old.snr_db => {
                    *old = f.d.clone();
                    improved = true;
                }
                Some(_) => {}
                None => {
                    found.push(f.d.clone());
                    improved = true;
                }
            }
            if !fresh.iter().any(|x| x.d.frame == f.d.frame) {
                fresh.push(f);
            }
        }
        if !improved || pass == 2 {
            break;
        }
        for f in &fresh {
            dec.subtract(&mut dd, f);
        }
    }
    found
}

impl Decoder<'_> {
    fn fft(&mut self, n: usize, inverse: bool) -> Arc<dyn Fft<f32>> {
        if inverse {
            self.planner.plan_fft_inverse(n)
        } else {
            self.planner.plan_fft_forward(n)
        }
    }

    /// Coarse sync (spec 5.2): spectrogram at a quarter-symbol step, Costas score per bin and lag.
    fn candidates(&mut self, dd: &[f32]) -> Vec<Candidate> {
        let (nsps, nstep) = (self.p.nsps, self.p.nstep);
        let nfft1 = 2 * nsps;
        let nhsym = self.p.nmax / nstep - 3;
        let n = nfft1 as f64;
        let win: Vec<f32> = (0..nfft1)
            .map(|i| {
                let x = TAU * i as f64 / n;
                (0.363_581_9 - 0.489_177_5 * x.cos() + 0.136_599_5 * (2.0 * x).cos()
                    - 0.010_641_1 * (3.0 * x).cos()) as f32
            })
            .collect();
        let fft = self.fft(nfft1, false);
        let mut buf = vec![Complex32::default(); nfft1];
        let s: Vec<Vec<f32>> = (0..nhsym)
            .map(|j| {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b =
                        Complex32::new(dd.get(j * nstep + i).copied().unwrap_or(0.0) * win[i], 0.0);
                }
                fft.process(&mut buf);
                buf[..nsps].iter().map(|c| c.norm_sqr()).collect()
            })
            .collect();

        let df = RATE / nfft1 as f64;
        let ia = ((self.opts.min_hz.max(100.0) / df).round() as usize).max(1);
        let ib = ((self.opts.max_hz.min(4910.0) / df).round() as usize).min(nsps - 16);
        if ia >= ib {
            return Vec::new();
        }
        // Spectrogram frame index centred on symbol 0 when DT = 0 (each frame spans 2 symbols).
        let jc = (self.mode.start_s() * RATE / nstep as f64).round() as isize - 2;
        let costas = self.mode.costas();
        let mut best = vec![(0f32, 0isize); ib - ia + 1];
        for (bi, i) in (ia..=ib).enumerate() {
            for j in jc - self.p.jz..=jc + self.p.jz {
                let (mut t, mut t0) = ([0f32; 3], [0f32; 3]);
                for p in 0..3 {
                    for (n, tone) in costas[p].iter().enumerate() {
                        let m = j + 4 * n as isize + 144 * p as isize;
                        if m < 0 || m >= nhsym as isize {
                            continue;
                        }
                        let row = &s[m as usize];
                        t[p] += row[i + 2 * *tone as usize];
                        t0[p] += (0..7).map(|f| row[i + 2 * f]).sum::<f32>();
                    }
                }
                let metric = |b: &[usize]| {
                    let (st, st0) = (
                        b.iter().map(|p| t[*p]).sum::<f32>(),
                        b.iter().map(|p| t0[*p]).sum::<f32>(),
                    );
                    let den = (st0 - st) / 6.0;
                    if den > 0.0 { st / den } else { 0.0 }
                };
                let m = metric(&[0, 1, 2]).max(metric(&[0, 1])).max(metric(&[1, 2]));
                if m > best[bi].0 {
                    best[bi] = (m, j);
                }
            }
        }
        let mut sorted: Vec<f32> = best.iter().map(|b| b.0).collect();
        sorted.sort_by(f32::total_cmp);
        let norm = sorted[sorted.len() * 4 / 10].max(1e-30);
        let mut order: Vec<usize> = (0..best.len()).collect();
        order.sort_by(|a, b| best[*b].0.total_cmp(&best[*a].0));
        let mut taken = vec![false; best.len()];
        let reach = (self.p.az / df) as usize;
        let mut out = Vec::new();
        for bi in order {
            if best[bi].0 / norm < 1.5 || out.len() >= 300 {
                break;
            }
            if taken[bi] {
                continue;
            }
            taken[bi.saturating_sub(reach)..(bi + reach + 1).min(best.len())].fill(true);
            out.push(Candidate {
                f1: (ia + bi) as f64 * df,
                s0: (best[bi].1 + 2) * nstep as isize,
            });
        }
        out
    }

    /// Spectrum of the whole window, zero-padded, for the per-candidate basebands.
    fn spectrum(&mut self, dd: &[f32]) -> Vec<Complex32> {
        let n = self.p.ndfft1();
        let mut x: Vec<Complex32> = dd.iter().map(|v| Complex32::new(*v, 0.0)).collect();
        x.resize(n, Complex32::default());
        self.fft(n, false).process(&mut x);
        x.truncate(n / 2);
        x
    }

    /// Complex baseband around `f1` (tone 0 at 0 Hz), `nds` samples per symbol (spec 5.3.1).
    fn baseband(&mut self, spectrum: &[Complex32], f1: f64) -> Vec<Complex32> {
        let ndfft1 = self.p.ndfft1();
        let nfft2 = ndfft1 / self.p.ndown;
        let df2 = RATE / ndfft1 as f64;
        let baud = self.mode.baud();
        let lo = ((f1 - 1.5 * baud) / df2).round().max(0.0) as usize;
        let hi = (((f1 + 8.5 * baud) / df2).round() as usize).min(spectrum.len() - 1);
        let k0 = (f1 / df2).round() as isize;
        let ndd = self.p.ndd;
        let mut cd = vec![Complex32::default(); nfft2];
        for k in lo..=hi {
            let edge = (k - lo).min(hi - k);
            let w = if edge <= ndd {
                0.5 * (1.0 - (PI * edge as f64 / ndd as f64).cos())
            } else {
                1.0
            };
            cd[(k as isize - k0).rem_euclid(nfft2 as isize) as usize] = spectrum[k] * w as f32;
        }
        self.fft(nfft2, true).process(&mut cd);
        let scale = 1.0 / nfft2 as f32;
        cd.iter_mut().for_each(|c| *c *= scale);
        cd
    }

    /// Correlation of `nds` samples of `cd` from `start` with tone `tone`, optionally shifted by `shift`.
    fn tone_corr(
        &self,
        cd: &[Complex32],
        start: isize,
        tone: usize,
        shift: Option<&[Complex32]>,
    ) -> Complex32 {
        let tw = &self.twiddle[tone];
        let mut acc = Complex32::default();
        for t in 0..self.p.nds {
            let i = start + t as isize;
            if i >= 0 && (i as usize) < cd.len() {
                let w = shift.map_or(tw[t], |s| tw[t] * s[t]);
                acc += cd[i as usize] * w;
            }
        }
        acc
    }

    /// Costas sync power with symbol 0 at `i0`.
    fn sync_power(&self, cd: &[Complex32], i0: isize, shift: Option<&[Complex32]>) -> f32 {
        let nds = self.p.nds as isize;
        let mut total = 0.0;
        for (p, block) in self.mode.costas().iter().enumerate() {
            for (n, tone) in block.iter().enumerate() {
                total += self
                    .tone_corr(cd, i0 + (36 * p + n) as isize * nds, *tone as usize, shift)
                    .norm_sqr();
            }
        }
        total
    }

    fn best_time(&self, cd: &[Complex32], around: isize, reach: isize) -> isize {
        (around - reach..=around + reach)
            .max_by(|a, b| {
                self.sync_power(cd, *a, None)
                    .total_cmp(&self.sync_power(cd, *b, None))
            })
            .unwrap()
    }

    fn decode_one(&mut self, spectrum: &[Complex32], c: &Candidate) -> Option<Found> {
        let (nds, fs2) = (self.p.nds, self.p.fs2());
        let mut cd = self.baseband(spectrum, c.f1);
        // Fine time, then fine frequency (±half a coarse bin, at least ±2.5 Hz), then time again.
        let coarse = (c.s0 as f64 / self.p.ndown as f64).round() as isize;
        let mut i0 = self.best_time(&cd, coarse, nds as isize / 2);
        let span = (self.mode.baud() / 4.0).max(2.5);
        let (mut best_d, mut best_p) = (0.0, f32::MIN);
        for k in -5..=5 {
            let d = span * k as f64 / 5.0;
            let shift: Vec<Complex32> = (0..nds).map(|t| cis(-TAU * d * t as f64 / fs2)).collect();
            let pw = self.sync_power(&cd, i0, Some(&shift));
            if pw > best_p {
                (best_d, best_p) = (d, pw);
            }
        }
        for (t, v) in cd.iter_mut().enumerate() {
            *v *= cis(-TAU * best_d * t as f64 / fs2);
        }
        let f1 = c.f1 + best_d;
        i0 = self.best_time(&cd, i0, 3);

        // Symbol spectra: power in each of the 8 tones, for all 79 symbols.
        let s2: Vec<[f32; 8]> = (0..79)
            .map(|k| {
                std::array::from_fn(|tone| {
                    self.tone_corr(&cd, i0 + (k * nds) as isize, tone, None)
                        .norm_sqr()
                })
            })
            .collect();
        let costas = self.mode.costas();
        let argmax = |ps: &[f32; 8]| (0..8).max_by(|a, b| ps[*a].total_cmp(&ps[*b])).unwrap();
        let hard_sync = (0..3)
            .flat_map(|p| (0..7).map(move |n| (p, n)))
            .filter(|(p, n)| argmax(&s2[36 * p + n]) == costas[*p][*n] as usize)
            .count();
        if hard_sync < 7 {
            return None;
        }

        // Bit metrics (positive = 1): A on magnitudes, B on log magnitudes.
        const MASKS: [u8; 3] = [4, 2, 1];
        let mut llr_a = [0f32; 174];
        let mut llr_b = [0f32; 174];
        for (j, k) in (7..36).chain(43..72).enumerate() {
            let mag: [f32; 8] = std::array::from_fn(|t| s2[k][t].sqrt());
            for (b, m) in MASKS.iter().enumerate() {
                let max_where = |one: bool, f: &dyn Fn(f32) -> f32| {
                    (0..8u8)
                        .filter(|t| (t & m != 0) == one)
                        .map(|t| f(mag[t as usize]))
                        .fold(f32::MIN, f32::max)
                };
                let lin = |x: f32| x;
                let ln = |x: f32| (x + 1e-32).ln();
                llr_a[3 * j + b] = max_where(true, &lin) - max_where(false, &lin);
                llr_b[3 * j + b] = max_where(true, &ln) - max_where(false, &ln);
            }
        }
        for l in [&mut llr_a, &mut llr_b] {
            let n = l.len() as f32;
            let mean = l.iter().sum::<f32>() / n;
            let var = l.iter().map(|x| x * x).sum::<f32>() / n - mean * mean;
            let sd = if var > 0.0 {
                var.sqrt()
            } else {
                (l.iter().map(|x| x * x).sum::<f32>() / n).sqrt()
            };
            if sd > 0.0 {
                l.iter_mut().for_each(|x| *x *= 2.83 / sd);
            }
        }

        // Version C (ours, tried first): log-likelihoods of a Rician tone in Gaussian noise, with
        // the noise and signal power per bin estimated from the frame itself.
        let n0 = s2
            .iter()
            .map(|ps| (ps.iter().sum::<f32>() - ps.iter().fold(0f32, |a, b| a.max(*b))) / 7.0)
            .sum::<f32>() as f64
            / 79.0;
        let smax = s2
            .iter()
            .map(|ps| ps.iter().fold(0f32, |a, b| a.max(*b)))
            .sum::<f32>() as f64
            / 79.0;
        let sig = (smax - n0).max(0.1 * n0);
        let mut llr_c = [0f32; 174];
        for (j, k) in (7..36).chain(43..72).enumerate() {
            let lt: [f64; 8] = std::array::from_fn(|t| {
                ln_i0(2.0 * (sig * s2[k][t] as f64).sqrt() / n0.max(1e-30))
            });
            for (b, m) in MASKS.iter().enumerate() {
                let lse = |one: bool| {
                    let v: Vec<f64> = (0..8u8)
                        .filter(|t| (t & m != 0) == one)
                        .map(|t| lt[t as usize])
                        .collect();
                    let mx = v.iter().cloned().fold(f64::MIN, f64::max);
                    mx + v.iter().map(|x| (x - mx).exp()).sum::<f64>().ln()
                };
                llr_c[3 * j + b] = (lse(true) - lse(false)).clamp(-25.0, 25.0) as f32;
            }
        }

        for pass in 0..=4 {
            let mut llr = match pass {
                0 => llr_c,
                2 => llr_b,
                _ => llr_a,
            };
            match pass {
                3 => llr[..24].fill(0.0),
                4 => llr[..48].fill(0.0),
                _ => {}
            }
            let Some((cw, nh)) = ldpc::decode(&llr, 30) else {
                continue;
            };
            if nh >= 60 || (pass > 2 && nh > 39) || (pass == 4 && nh > 30) {
                continue;
            }
            let msg = &cw[87..];
            let crc = msg[75..].iter().fold(0u16, |a, b| a * 2 + *b as u16);
            if crc12(&msg[..75]) != crc {
                continue;
            }
            let i3 = msg[72] * 4 + msg[73] * 2 + msg[74];
            let frame = Frame::from_payload_bits(&msg[..72], i3);
            let tones = frame.tones(self.mode);
            // SNR: tone power above the mean of the other 7 bins, scaled from one bin (= baud) to 2500 Hz.
            let (mut sig, mut noise) = (0f64, 0f64);
            for (k, t) in tones.iter().enumerate() {
                let ps = &s2[k];
                sig += ps[*t as usize] as f64;
                noise += (ps.iter().sum::<f32>() - ps[*t as usize]) as f64 / 7.0;
            }
            let ratio = ((sig - noise) / noise.max(1e-30)).max(1e-6) * self.mode.baud() / 2500.0;
            let snr_db = (10.0 * ratio.log10()).round().max(-60.0) as i32;
            let s0 = i0 * self.p.ndown as isize;
            let d = Decoded {
                frame,
                freq_hz: f1,
                dt_s: s0 as f64 / RATE - self.mode.start_s(),
                snr_db,
                quality: 1.0 - nh as f32 / 60.0,
                submode: self.mode,
            };
            return Some(Found { d, tones, s0 });
        }
        None
    }

    /// Removes a decoded signal from `dd` (spec 5.5): its complex amplitude is tracked by
    /// low-pass filtering `dd · conj(reference)`, then `2·Re(amplitude · reference)` is subtracted.
    fn subtract(&mut self, dd: &mut [f32], f: &Found) {
        const HALF: usize = 700;
        let nsps = self.p.nsps;
        let n = 79 * nsps;
        let baud = self.mode.baud();
        let mut phase = 0f64;
        let reference: Vec<Complex32> = (0..n)
            .map(|t| {
                let c = cis(phase);
                phase =
                    (phase + TAU * (f.d.freq_hz + f.tones[t / nsps] as f64 * baud) / RATE) % TAU;
                c
            })
            .collect();
        let len_dd = dd.len();
        let at = |t: usize| {
            let i = f.s0 + t as isize;
            (i >= 0 && (i as usize) < len_dd).then_some(i as usize)
        };
        let len = (n + 2 * HALF + 1).next_power_of_two();
        let mut z = vec![Complex32::default(); len];
        for t in 0..n {
            if let Some(i) = at(t) {
                z[t] = reference[t].conj() * dd[i];
            }
        }
        let mut w = vec![Complex32::default(); len];
        let wsum: f64 = (0..=2 * HALF)
            .map(|j| {
                (PI * (j as f64 - HALF as f64) / (2 * HALF) as f64)
                    .cos()
                    .powi(2)
            })
            .sum();
        for j in 0..=2 * HALF {
            let v = (PI * (j as f64 - HALF as f64) / (2 * HALF) as f64)
                .cos()
                .powi(2)
                / wsum;
            w[(j as isize - HALF as isize).rem_euclid(len as isize) as usize] =
                Complex32::new(v as f32, 0.0);
        }
        let fwd = self.fft(len, false);
        fwd.process(&mut z);
        fwd.process(&mut w);
        for (a, b) in z.iter_mut().zip(&w) {
            *a *= b / len as f32;
        }
        self.fft(len, true).process(&mut z);
        for t in 0..n {
            if let Some(i) = at(t) {
                dd[i] -= 2.0 * (z[t] * reference[t]).re;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::message::build_frames;

    /// Gaussian noise from a fixed seed (xorshift + Box–Muller).
    pub fn noise(n: usize, sigma: f64, seed: u64) -> Vec<f32> {
        let mut x = seed.max(1);
        let mut uni = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..n)
            .map(|_| (sigma * (-2.0 * uni().max(1e-300).ln()).sqrt() * (TAU * uni()).cos()) as f32)
            .collect()
    }

    /// Noise σ for a unit-amplitude sine to sit at `snr_db` in 2500 Hz, at 12 kHz.
    pub fn sigma_for(snr_db: f64) -> f64 {
        (0.5 / (10f64.powf(snr_db / 10.0) * 2500.0 / 6000.0)).sqrt()
    }

    /// Adds `frame` at `f0` Hz, DT `dt` s and amplitude `amp` into a period window.
    pub fn add_signal(win: &mut [f32], frame: &Frame, mode: Submode, f0: f64, dt: f64, amp: f32) {
        let sig = crate::modem::synthesize(&frame.tones(mode), mode, f0, RATE);
        let start = ((mode.start_s() + dt) * RATE).round() as isize;
        for (k, s) in sig.iter().enumerate() {
            let i = start + k as isize;
            if i >= 0 && (i as usize) < win.len() {
                win[i as usize] += amp * s;
            }
        }
    }

    fn window(mode: Submode, snr_db: f64, seed: u64) -> Vec<f32> {
        noise(
            mode.period_s() as usize * RATE as usize,
            sigma_for(snr_db),
            seed,
        )
    }

    fn frame(text: &str, mode: Submode) -> Frame {
        build_frames(text, "K1ABC", "FN42", None, mode)[0].clone()
    }

    #[test]
    fn decodes_every_submode_with_time_and_frequency_offsets() {
        let opts = Options {
            min_hz: 500.0,
            max_hz: 2500.0,
        };
        // Below about -20 (Normal), -17.5 (Fast), -14.5 (Turbo), -22.5 (Slow) dB decodes start failing.
        for (k, (mode, snr)) in [
            (Submode::Normal, -18),
            (Submode::Fast, -10),
            (Submode::Turbo, -10),
            (Submode::Slow, -18),
        ]
        .into_iter()
        .enumerate()
        {
            let f = frame("W9XYZ SNR?", mode);
            let mut win = window(mode, snr as f64, 11 + k as u64);
            add_signal(&mut win, &f, mode, 1234.5, 0.37, 1.0);
            let out = decode(&win, mode, &opts);
            let d = out
                .iter()
                .find(|d| d.frame == f)
                .unwrap_or_else(|| panic!("{mode:?}: {out:?}"));
            assert!((d.freq_hz - 1234.5).abs() < 1.0, "{mode:?} {d:?}");
            assert!((d.dt_s - 0.37).abs() < 0.03, "{mode:?} {d:?}");
            assert!((d.snr_db - snr).abs() <= 3, "{mode:?} {d:?}");
            assert_eq!(d.submode, mode);
        }
    }

    #[test]
    fn decodes_several_signals_and_finds_one_under_another_by_subtraction() {
        let mode = Submode::Normal;
        let opts = Options {
            min_hz: 500.0,
            max_hz: 2000.0,
        };
        let mut win = window(mode, -10.0, 5);
        let a = frame("CQ CQ CQ FN42", mode);
        let b = frame("W9XYZ SNR?", mode);
        let c = frame("@ALLCALL CQ", mode);
        add_signal(&mut win, &a, mode, 700.0, -0.8, 1.0);
        // b and c overlap in frequency; c is 8 dB weaker.
        add_signal(&mut win, &b, mode, 1500.0, 0.0, 1.0);
        add_signal(&mut win, &c, mode, 1512.5, 0.4, 0.4);
        let out = decode(&win, mode, &opts);
        for (f, hz, snr) in [(&a, 700.0, -10), (&b, 1500.0, -10), (&c, 1512.5, -18)] {
            let d = out
                .iter()
                .find(|d| d.frame == *f)
                .unwrap_or_else(|| panic!("{f:?} missing: {out:?}"));
            assert!(
                (d.freq_hz - hz).abs() < 1.0 && (d.snr_db - snr).abs() <= 3,
                "{d:?}"
            );
        }
        assert_eq!(out.len(), 3, "{out:?}");
    }

    #[test]
    fn subtraction_removes_a_decoded_signal() {
        let mode = Submode::Fast;
        let mut win = window(mode, 30.0, 8);
        let energy = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
        let noise = energy(&win);
        add_signal(
            &mut win,
            &frame("W9XYZ SNR?", mode),
            mode,
            1003.3,
            0.21,
            1.0,
        );
        let before = energy(&win) - noise;
        let opts = Options::default();
        let p = Params::new(mode);
        let twiddle = (0..8)
            .map(|k| {
                (0..p.nds)
                    .map(|t| cis(-TAU * (k * t) as f64 / p.nds as f64))
                    .collect()
            })
            .collect();
        let mut dec = Decoder {
            mode,
            p,
            opts: &opts,
            planner: FftPlanner::new(),
            twiddle,
        };
        let spectrum = dec.spectrum(&win);
        let cands = dec.candidates(&win);
        let found = cands
            .iter()
            .find_map(|c| dec.decode_one(&spectrum, c))
            .unwrap();
        assert!((found.d.freq_hz - 1003.3).abs() < 0.5, "{:?}", found.d);
        dec.subtract(&mut win, &found);
        let left = energy(&win) - noise;
        assert!(left < 0.02 * before, "{left} of {before}");
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        for mode in [Submode::Normal, Submode::Turbo] {
            assert!(decode(&window(mode, -10.0, 99), mode, &Options::default()).is_empty());
        }
    }

    /// Decode rate vs SNR (run with `cargo test --release -p js8 sensitivity -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn sensitivity() {
        let opts = Options {
            min_hz: 500.0,
            max_hz: 2500.0,
        };
        for mode in Submode::ALL {
            let f = frame("W9XYZ SNR?", mode);
            let mut line = format!("{:7}", mode.name());
            for snr in (-26..=-14).step_by(2) {
                let trials = 20;
                let ok = (0..trials)
                    .filter(|s| {
                        let mut win = window(mode, snr as f64, 1000 + *s as u64);
                        add_signal(
                            &mut win,
                            &f,
                            mode,
                            1000.0 + 17.3 * *s as f64,
                            0.1 * (*s % 7) as f64 - 0.3,
                            1.0,
                        );
                        decode(&win, mode, &opts).iter().any(|d| d.frame == f)
                    })
                    .count();
                line += &format!(" {snr}dB:{:3}%", ok * 100 / trials);
            }
            println!("{line}");
        }
    }
}
