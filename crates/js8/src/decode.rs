//! Receive side (spec section 5): finds and decodes JS8 signals in one period of 12 kHz audio.
//!
//! Coarse search on a spectrogram with the three Costas blocks, then per candidate: a narrow
//! complex baseband, fine time/frequency on the Costas symbols, 8-bin symbol spectra → LLRs
//! (coherent, Rician and the reference's two), LDPC belief propagation then ordered-statistics
//! decoding, CRC-12; a drifting signal is tried again with the drift taken out, and signals that
//! did not decode are remembered for soft combining with a repeat ([`Memory`]). Decoded signals
//! are subtracted and the search repeated (up to 3 passes) so weaker signals underneath show up.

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
            Submode::Ultra => (250, 12, 125, 20.0),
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

const ALL_BLOCKS: [usize; 3] = [0, 1, 2];

/// A signal that did not decode: how many Costas symbols were right, and its LLRs (when worth
/// remembering for soft combining).
type Failed = Option<Box<(usize, [f32; 174])>>;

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

/// What a decoder keeps from one period to the next of the same submode: the bit likelihoods of
/// signals it saw but could not decode, so a repeat of the same frame is decoded from both copies
/// together (soft combining).
#[derive(Clone, Debug, Default)]
pub struct Memory {
    /// (tone-0 frequency Hz, LLRs, periods since).
    failed: Vec<(f64, [f32; 174], u32)>,
}

/// Failed signals older than this many periods are forgotten.
const MEMORY_PERIODS: u32 = 8;
/// At most this many failed signals are kept.
const MEMORY_SIZE: usize = 60;
/// A failed signal is kept only with at least this many of the 21 Costas symbols right.
const MEMORY_SYNC: usize = 9;
/// OSD runs only on signals with at least this many Costas symbols right…
const OSD_SYNC: usize = 8;
/// …and its codeword is accepted only with at most this many hard errors.
const OSD_MAX_ERRORS: usize = 36;

/// Decodes every JS8 frame of submode `mode` in `audio`: 12 kHz samples starting at a period
/// boundary (missing samples count as silence). The scale of the samples does not matter.
pub fn decode(audio: &[f32], mode: Submode, opts: &Options) -> Vec<Decoded> {
    decode_with(audio, mode, opts, &mut Memory::default())
}

/// As [`decode`], with `memory` carried over from the previous period of this submode.
pub fn decode_with(audio: &[f32], mode: Submode, opts: &Options, memory: &mut Memory) -> Vec<Decoded> {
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
    let mut failed: Vec<(f64, [f32; 174], usize)> = Vec::new();
    for pass in 0..3 {
        let cands = dec.candidates(&dd);
        let spectrum = dec.spectrum(&dd);
        let mut fresh: Vec<Found> = Vec::new();
        let mut improved = false;
        for c in cands {
            let near = |f: f64| (f - c.f1).abs() <= mode.rx_threshold();
            let prior: Vec<[f32; 174]> = memory.failed.iter().filter(|m| near(m.0)).map(|m| m.1).collect();
            let f = match dec.decode_one(&spectrum, &c, &prior) {
                Ok(f) => f,
                Err(Some(b)) if pass == 0 => {
                    failed.push((c.f1, b.1, b.0));
                    continue;
                }
                Err(_) => continue,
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
    // Remember what failed here (not what was decoded, nor its side lobes) for the next period.
    let near_decode = |f: f64| found.iter().any(|d| (d.freq_hz - f).abs() <= mode.rx_threshold());
    memory.failed.retain(|m| !near_decode(m.0));
    memory.failed.iter_mut().for_each(|m| m.2 += 1);
    memory.failed.retain(|m| m.2 < MEMORY_PERIODS);
    failed.retain(|f| !near_decode(f.0));
    failed.sort_by_key(|f| std::cmp::Reverse(f.2));
    let old = std::mem::take(&mut memory.failed);
    memory.failed = failed.into_iter().map(|(f, llr, _)| (f, llr, 0)).chain(old).take(MEMORY_SIZE).collect();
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
        // One symbol long and rectangular (the matched filter of a tone), centred in the 2-symbol
        // frame; a little better than the reference's 2-symbol Nuttall window at low SNR.
        let win: Vec<f32> = (0..nfft1).map(|i| (nsps / 2..nsps * 3 / 2).contains(&i) as u8 as f32).collect();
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
                    // Only whole blocks count: a ratio over a block's last symbol or two is mostly
                    // noise, and at the window edges (long lag ranges of Fast and Turbo) it outscores real signals.
                    let m0 = j + 144 * p as isize;
                    if m0 < 0 || m0 + 24 >= nhsym as isize {
                        continue;
                    }
                    for (n, tone) in costas[p].iter().enumerate() {
                        let m = m0 + 4 * n as isize;
                        let row = &s[m as usize];
                        t[p] += row[i + 2 * *tone as usize];
                        t0[p] += (0..7).map(|f| row[i + 2 * f]).sum::<f32>();
                    }
                }
                let metric = |b: &[usize]| {
                    if b.iter().any(|p| t0[*p] == 0.0) {
                        return 0.0;
                    }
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

    /// Costas sync power with symbol 0 at `i0`, over the Costas blocks in `blocks`.
    fn sync_power(&self, cd: &[Complex32], i0: isize, shift: Option<&[Complex32]>, blocks: &[usize]) -> f32 {
        let nds = self.p.nds as isize;
        let mut total = 0.0;
        for (p, block) in self.mode.costas().iter().enumerate().filter(|(p, _)| blocks.contains(p)) {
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
                self.sync_power(cd, *a, None, &ALL_BLOCKS)
                    .total_cmp(&self.sync_power(cd, *b, None, &ALL_BLOCKS))
            })
            .unwrap()
    }

    /// The best frequency offset (Hz, within ±`span`, 21 steps) for the Costas `blocks`.
    fn best_shift(&self, cd: &[Complex32], i0: isize, span: f64, blocks: &[usize]) -> f64 {
        let (nds, fs2) = (self.p.nds, self.p.fs2());
        let (mut best_d, mut best_p) = (0.0, f32::MIN);
        for k in -10..=10 {
            let d = span * k as f64 / 10.0;
            let shift: Vec<Complex32> = (0..nds).map(|t| cis(-TAU * d * t as f64 / fs2)).collect();
            let pw = self.sync_power(cd, i0, Some(&shift), blocks);
            if pw > best_p {
                (best_d, best_p) = (d, pw);
            }
        }
        best_d
    }

    /// Per-candidate decode (spec 5.3). `prior`: LLRs of undecoded signals near this frequency in
    /// earlier periods, for soft combining. On failure, the LLRs worth remembering (and how many
    /// Costas symbols were right), if any.
    fn decode_one(&mut self, spectrum: &[Complex32], c: &Candidate, prior: &[[f32; 174]]) -> Result<Found, Failed> {
        let (nds, fs2) = (self.p.nds, self.p.fs2());
        let mut cd = self.baseband(spectrum, c.f1);
        // Fine time, then fine frequency (±half a coarse bin, at least ±2.5 Hz), then time again.
        let coarse = (c.s0 as f64 / self.p.ndown as f64).round() as isize;
        let mut i0 = self.best_time(&cd, coarse, nds as isize / 2);
        let best_d = self.best_shift(&cd, i0, (self.mode.baud() / 4.0).max(2.5), &ALL_BLOCKS);
        for (t, v) in cd.iter_mut().enumerate() {
            *v *= cis(-TAU * best_d * t as f64 / fs2);
        }
        let f1 = c.f1 + best_d;
        i0 = self.best_time(&cd, i0, 3);
        let first = self.try_decode(&cd, i0, f1, prior);
        if first.is_ok() {
            return first;
        }
        // Frequency tracker: a signal that drifts shows up at different offsets in the first and
        // last Costas blocks; take the drift out as a linear chirp and try again.
        let reach = self.mode.baud();
        let (da, dc) = (self.best_shift(&cd, i0, reach, &[0]), self.best_shift(&cd, i0, reach, &[2]));
        if (dc - da).abs() < reach / 5.0 {
            return first;
        }
        let rate = (dc - da) / (72.0 / self.mode.baud()); // Hz per second
        let mid = i0 as f64 / fs2 + 39.5 / self.mode.baud();
        for (t, v) in cd.iter_mut().enumerate() {
            let x = t as f64 / fs2 - mid;
            *v *= cis(-PI * rate * x * x);
        }
        let i0 = self.best_time(&cd, i0, 3);
        self.try_decode(&cd, i0, f1, prior).or(first)
    }

    /// Symbol spectra, bit likelihoods, LDPC (BP, then OSD) and CRC on the baseband `cd` with
    /// symbol 0 at `i0`.
    fn try_decode(&self, cd: &[Complex32], i0: isize, f1: f64, prior: &[[f32; 174]]) -> Result<Found, Failed> {
        let nds = self.p.nds;
        // Complex correlation with each of the 8 tones, for all 79 symbols.
        let mut corr: Vec<[Complex32; 8]> = (0..79)
            .map(|k| std::array::from_fn(|tone| self.tone_corr(cd, i0 + (k * nds) as isize, tone, None)))
            .collect();
        let s2: Vec<[f32; 8]> = corr.iter().map(|c| c.map(|v| v.norm_sqr())).collect();
        let costas = self.mode.costas();
        let argmax = |ps: &[f32; 8]| (0..8).max_by(|a, b| ps[*a].total_cmp(&ps[*b])).unwrap();
        let hard_sync = (0..3)
            .flat_map(|p| (0..7).map(move |n| (p, n)))
            .filter(|(p, n)| argmax(&s2[36 * p + n]) == costas[*p][*n] as usize)
            .count();
        if hard_sync < 7 {
            return Err(None);
        }

        // Bit metrics (positive = 1): A on magnitudes, B on log magnitudes.
        const MASKS: [u8; 3] = [4, 2, 1];
        let data = || (7..36).chain(43..72).enumerate();
        let mut llr_a = [0f32; 174];
        let mut llr_b = [0f32; 174];
        for (j, k) in data() {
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
        // Bit LLRs from per-tone log-likelihoods.
        let bits = |lt: &[f64; 8], out: &mut [f32], j: usize| {
            for (b, m) in MASKS.iter().enumerate() {
                let lse = |one: bool| {
                    let v = (0..8u8).filter(|t| (t & m != 0) == one).map(|t| lt[t as usize]);
                    let mx = v.clone().fold(f64::MIN, f64::max);
                    mx + v.map(|x| (x - mx).exp()).sum::<f64>().ln()
                };
                out[3 * j + b] = (lse(true) - lse(false)).clamp(-25.0, 25.0) as f32;
            }
        };

        // Version C (ours): log-likelihoods of a Rician tone in Gaussian noise, with the noise
        // and signal power per bin estimated from the frame itself.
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
        for (j, k) in data() {
            let lt: [f64; 8] = std::array::from_fn(|t| ln_i0(2.0 * (sig * s2[k][t] as f64).sqrt() / n0.max(1e-30)));
            bits(&lt, &mut llr_c, j);
        }

        // Version D (ours, coherent): JS8 is phase-continuous with tone spacing = baud, so every
        // symbol starts at the same carrier phase, turned only by the residual frequency (a turn
        // `w` per symbol). A timing error of τ samples turns tone t by 2πtτ/nds. Both are found
        // on the 21 Costas symbols and taken out.
        let known = |k: usize| (k % 36 < 7 || k >= 72).then(|| costas[k / 36][k % 36] as usize);
        let costas_at: Vec<(usize, usize)> = (0..79).filter_map(|k| known(k).map(|t| (k, t))).collect();
        let (mut tau, mut turn, mut best) = (0.0, Complex32::new(1.0, 0.0), f32::MIN);
        for x in -10..=10 {
            let tau_x = x as f64 / 10.0;
            let rot: Vec<Complex32> = costas_at.iter().map(|(k, t)| corr[*k][*t] * cis(TAU * *t as f64 * tau_x / nds as f64)).collect();
            for y in -40..=40 {
                let w = y as f64 / 40.0;
                let v = rot.iter().zip(&costas_at).map(|(c, (k, _))| c * cis(-w * *k as f64)).sum::<Complex32>().norm_sqr();
                if v > best {
                    (tau, turn, best) = (tau_x, cis(w), v);
                }
            }
        }
        for c in corr.iter_mut() {
            for (t, v) in c.iter_mut().enumerate() {
                *v *= cis(TAU * t as f64 * tau / nds as f64);
            }
        }
        // The carrier (amplitude and phase) at each symbol: half from its neighbours' known or
        // strongest tones (follows fading and slow drift), half from all Costas symbols, each
        // turned back to it.
        const WINDOW: usize = 8;
        let decided: Vec<Complex32> =
            (0..79).map(|k| corr[k][known(k).unwrap_or_else(|| argmax(&s2[k]))]).collect();
        let mut llr_d = [0f32; 174];
        for (j, k) in data() {
            let (lo, hi) = (k.saturating_sub(WINDOW), (k + WINDOW).min(78));
            let local = (lo..=hi)
                .filter(|i| *i != k)
                .map(|i| decided[i] * turn.powi(k as i32 - i as i32))
                .sum::<Complex32>()
                / (hi - lo) as f32;
            let global = costas_at.iter().map(|(i, t)| corr[*i][*t] * turn.powi(k as i32 - *i as i32)).sum::<Complex32>() / 21.0;
            let a = (local + global) * 0.5;
            let lt: [f64; 8] = std::array::from_fn(|t| 2.0 * (corr[k][t] * a.conj()).re as f64 / n0.max(1e-30));
            bits(&lt, &mut llr_d, j);
        }

        // Version E (ours, coherent over the whole frame): one carrier phasor `g` turning by `w`
        // per symbol, fitted to every symbol with each tone weighted by how likely it is: first
        // by the Rician (phase-blind) likelihoods, then by the coherent ones (expectation-
        // maximisation). Best on a steady signal, where it gains about a dB over the others.
        let posterior_mix = |k: usize, lt: &[f64; 8]| -> Complex32 {
            if let Some(t) = known(k) {
                return corr[k][t];
            }
            let mx = lt.iter().copied().fold(f64::MIN, f64::max);
            let p: [f64; 8] = std::array::from_fn(|t| (lt[t] - mx).exp());
            let sum: f64 = p.iter().sum();
            (0..8).map(|t| corr[k][t] * (p[t] / sum) as f32).sum()
        };
        let coherent = |k: usize, a: Complex32| -> [f64; 8] {
            std::array::from_fn(|t| 2.0 * (corr[k][t] * a.conj()).re as f64 / n0.max(1e-30))
        };
        // The turn `w` (rad per symbol, `around ± steps·step`) that lines the symbols `d` up best, and their sum.
        let fit = |d: &[Complex32], around: f64, step: f64, steps: i32| {
            (-steps..=steps)
                .map(|y| {
                    let w = around + y as f64 * step;
                    let (turn, mut at, mut sum) = (cis(-w), Complex32::new(1.0, 0.0), Complex32::default());
                    for v in d {
                        sum += v * at;
                        at *= turn;
                    }
                    (w, sum)
                })
                .max_by(|a, b| a.1.norm_sqr().total_cmp(&b.1.norm_sqr()))
                .unwrap()
        };
        let rician = |k: usize| -> [f64; 8] {
            std::array::from_fn(|t| ln_i0(2.0 * (sig * s2[k][t] as f64).sqrt() / n0.max(1e-30)))
        };
        let d: Vec<Complex32> = (0..79).map(|k| posterior_mix(k, &rician(k))).collect();
        let (mut w, mut g) = fit(&d, 0.0, 1.0 / 400.0, 200);
        g /= 79.0;
        for _ in 0..3 {
            let d: Vec<Complex32> = (0..79).map(|k| posterior_mix(k, &coherent(k, g * cis(w * k as f64)))).collect();
            let (w2, sum) = fit(&d, w, 1.0 / 1600.0, 8);
            (w, g) = (w2, sum / 79.0);
        }
        let mut llr_e = [0f32; 174];
        for (j, k) in data() {
            bits(&coherent(k, g * cis(w * k as f64)), &mut llr_e, j);
        }

        let mut tries: Vec<[f32; 174]> = vec![llr_e, llr_d, llr_c];
        // Soft combining: the same frame heard before adds its likelihoods.
        let combined: Vec<[f32; 174]> = prior.iter().map(|p| std::array::from_fn(|i| (llr_d[i] + p[i]).clamp(-25.0, 25.0))).collect();
        tries.extend(&combined);
        let n = tries.len();
        tries.extend([llr_b, llr_a, llr_a, llr_a]);
        for (pass, mut llr) in tries.into_iter().enumerate() {
            // The reference's erasure passes: the first 24 / 48 parity LLRs set to 0.
            let erased = pass.checked_sub(n + 2);
            match erased {
                Some(0) => llr[..24].fill(0.0),
                Some(1) => llr[..48].fill(0.0),
                _ => {}
            }
            let Some((cw, nh)) = ldpc::decode(&llr, 30) else {
                continue;
            };
            if nh >= 60 || (erased.is_some() && nh > 39) || (erased == Some(1) && nh > 30) {
                continue;
            }
            if let Some(f) = self.accept(&cw, nh, &s2, f1, i0) {
                return Ok(f);
            }
        }
        // Ordered-statistics decoding, only for signals that are clearly there.
        if hard_sync >= OSD_SYNC {
            for llr in [&llr_e, &llr_d, &llr_c].into_iter().chain(&combined) {
                let (cw, nh) = ldpc::osd(llr, 16);
                if nh <= OSD_MAX_ERRORS
                    && let Some(f) = self.accept(&cw, nh, &s2, f1, i0)
                {
                    return Ok(f);
                }
            }
        }
        Err((hard_sync >= MEMORY_SYNC).then(|| Box::new((hard_sync, llr_d))))
    }

    /// A codeword with a good CRC (and not all zeros) as a decoded frame, with its SNR.
    fn accept(&self, cw: &[u8; 174], nh: usize, s2: &[[f32; 8]], f1: f64, i0: isize) -> Option<Found> {
        let msg = &cw[87..];
        if msg.iter().all(|b| *b == 0) {
            return None;
        }
        let crc = msg[75..].iter().fold(0u16, |a, b| a * 2 + *b as u16);
        if crc12(&msg[..75]) != crc {
            return None;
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
        Some(Found { d, tones, s0 })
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
        // Below about -20.5 (Normal), -18.5 (Fast), -15 (Turbo), -23 (Slow) dB decodes start failing.
        for (k, (mode, snr)) in [
            (Submode::Normal, -18),
            (Submode::Fast, -10),
            (Submode::Turbo, -10),
            (Submode::Slow, -18),
            (Submode::Ultra, -8),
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
            .find_map(|c| dec.decode_one(&spectrum, c, &[]).ok())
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
        // Nor with OSD and soft combining over many periods.
        let mut memory = Memory::default();
        for seed in 0..12 {
            assert!(decode_with(&window(Submode::Turbo, -10.0, 500 + seed), Submode::Turbo, &Options::default(), &mut memory).is_empty());
        }
    }

    #[test]
    fn follows_a_drifting_signal() {
        // 10 Hz of drift over the 12.6 s of a Normal frame (1.6 tone spacings).
        let mode = Submode::Normal;
        let f = frame("W9XYZ SNR?", mode);
        let mut win = window(mode, -12.0, 21);
        let tones = f.tones(mode);
        let (nsps, start) = (mode.nsps(), (mode.start_s() * RATE) as usize);
        let mut phase = 0f64;
        for i in 0..79 * nsps {
            let t = i as f64 / RATE;
            let f0 = 1500.0 - 5.0 + 10.0 * t / (79.0 * nsps as f64 / RATE);
            phase += TAU * (f0 + tones[i / nsps] as f64 * mode.baud()) / RATE;
            win[start + i] += phase.sin() as f32;
        }
        let out = decode(&win, mode, &Options { min_hz: 1000.0, max_hz: 2000.0 });
        assert!(out.iter().any(|d| d.frame == f && (d.freq_hz - 1500.0).abs() < 3.0), "{out:?}");
    }

    #[test]
    fn soft_combining_decodes_a_repeat_neither_copy_decodes_alone() {
        let mode = Submode::Normal;
        let f = frame("CQ CQ CQ FN42", mode);
        let opts = Options { min_hz: 1000.0, max_hz: 2000.0 };
        let copy = |seed| {
            let mut win = window(mode, -22.5, seed);
            add_signal(&mut win, &f, mode, 1500.0, 0.2, 1.0);
            win
        };
        // Copies too weak to decode on their own (found by trying seeds).
        let seeds: Vec<u64> = (300..400).filter(|s| decode(&copy(*s), mode, &opts).is_empty()).take(6).collect();
        let mut combined = 0;
        for pair in seeds.chunks(2) {
            let mut memory = Memory::default();
            assert!(decode_with(&copy(pair[0]), mode, &opts, &mut memory).is_empty());
            combined += decode_with(&copy(pair[1]), mode, &opts, &mut memory).iter().filter(|d| d.frame == f).count();
        }
        assert!(combined >= 1, "{seeds:?}");
    }

    /// How many of 10 signals at `snr` (as in [`sensitivity`]) decode.
    fn decoded_of_10(mode: Submode, snr: f64) -> usize {
        let opts = Options { min_hz: 500.0, max_hz: 2500.0 };
        let f = frame("W9XYZ SNR?", mode);
        (0..10)
            .filter(|s| {
                let mut win = window(mode, snr, 1000 + *s as u64);
                add_signal(&mut win, &f, mode, 1000.0 + 17.3 * *s as f64, 0.1 * (*s % 7) as f64 - 0.3, 1.0);
                decode(&win, mode, &opts).iter().any(|d| d.frame == f)
            })
            .count()
    }

    #[test]
    fn weak_signals_near_the_threshold() {
        // Turbo and Fast search far in time; partial Costas blocks at the window edges used to
        // outscored real signals (Turbo found 1 of these 10, now 7; Fast 3, now 5).
        assert!(decoded_of_10(Submode::Turbo, -16.0) >= 6);
        assert!(decoded_of_10(Submode::Fast, -19.0) >= 5);
        // The whole-frame coherent likelihoods (Normal found 1 of these 10, now 3).
        assert!(decoded_of_10(Submode::Normal, -22.0) >= 3);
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
            for snr in -26..=-14 {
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
