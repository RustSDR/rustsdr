//! Receive side: finds and decodes FT8/FT4 and FST4/FST4W signals in one period of 12 kHz audio.
//!
//! Same structure as our JS8 decoder (`crates/js8/src/decode.rs`): coarse Costas search on a
//! spectrogram, then per candidate a narrow complex baseband, fine time/frequency on the sync
//! symbols, per-symbol tone powers → bit LLRs (three metrics), LDPC belief propagation, then
//! ordered-statistics and a-priori decoding (WSJT-X's AP types 1–3), CRC-14 (FST4: LDPC(240,·)
//! and CRC-24; WSJT-X's FST4 decoder also uses metrics over 2–8 coherent symbols, ours one).
//! Decoded signals are subtracted and the search repeated so weaker ones underneath show up.

use crate::modem::{Mode, waveform};
use crate::{fst4, ldpc};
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
    /// Lowest and highest tone-0 frequency searched (Hz).
    pub min_hz: f64,
    pub max_hz: f64,
    /// Decode passes (each after subtracting what the previous ones found).
    pub passes: usize,
    /// The user's call and the station being worked, for a-priori decoding: CQ always, calls to
    /// `my_call` when set, and `my_call dx_call` near `tx_hz` (the user's tone-0 frequency).
    pub my_call: Option<String>,
    pub dx_call: Option<String>,
    pub tx_hz: Option<f64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            min_hz: 100.0,
            max_hz: 3_000.0,
            passes: 3,
            my_call: None,
            dx_call: None,
            tx_hz: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Decoded {
    pub mode: Mode,
    /// The 77 message bits (unscrambled); see [`crate::unpack`].
    pub bits: Vec<u8>,
    /// Audio frequency of tone 0 (Hz).
    pub freq_hz: f64,
    /// Start of the first symbol relative to (period start + 0.5 s), seconds.
    pub dt_s: f64,
    /// SNR in a 2500 Hz bandwidth (dB).
    pub snr_db: i32,
    /// LDPC hard errors corrected.
    pub errors: usize,
    /// A-priori type it needed (WSJT-X's "a1" … "a3"), 0 for none.
    pub ap: u8,
}

/// OSD runs only on signals with at least this many of 21 sync symbols right…
const OSD_SYNC: usize = 8;
/// …and OSD and AP codewords are accepted only with at most this many hard errors (as WSJT-X).
const MAX_ERRORS: usize = 36;
/// AP type 3 is tried only this close to the user's transmit frequency (Hz), as WSJT-X does.
const AP3_HZ: f64 = 50.0;

struct Params {
    nsps: usize,
    nstep: usize,
    nmax: usize,
    /// Coarse time search, ± quarter symbols.
    jz: isize,
    /// Baseband samples per symbol.
    nds: usize,
    ndown: usize,
    /// Edge taper of the baseband filter (FFT bins) and ndfft1 = nsps · ndd ≥ the window.
    ndd: usize,
    /// Candidate de-duplication distance (Hz).
    az: f64,
}

impl Params {
    fn new(mode: Mode) -> Self {
        let nsps = mode.nsps();
        let sym = nsps as f64 / RATE;
        let (jz, nds, ndd, az) = match mode {
            Mode::Ft8 => (62, 32, 100, 4.0),
            Mode::Ft4 => (100, 16, 160, 12.0),
            // FST4: DT within ±2.5 s, nds dividing nsps, ndfft1 ≥ the period (a one-tone taper).
            _ => (
                (10.0 / sym).ceil() as isize,
                if nsps.is_multiple_of(16) { 16 } else { 20 },
                (mode.period_s() / sym).ceil() as usize,
                0.6 / sym,
            ),
        };
        Self {
            nsps,
            nstep: nsps / 4,
            nmax: (mode.period_s() * RATE) as usize,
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
    tones: Vec<u8>,
    s0: isize,
}

struct Decoder<'a> {
    mode: Mode,
    p: Params,
    opts: &'a Options,
    planner: FftPlanner<f32>,
    /// `twiddle[tone][t] = e^{-i 2π tone t / nds}`.
    twiddle: Vec<Vec<Complex32>>,
    data: Vec<usize>,
    /// A-priori types tried, each with its known codeword bits (index, value).
    ap: Vec<(u8, Vec<(usize, u8)>)>,
}

/// Decodes every signal of `mode` in `audio`: 12 kHz samples starting at a period boundary
/// (missing samples count as silence). The scale of the samples does not matter.
pub fn decode(audio: &[f32], mode: Mode, opts: &Options) -> Vec<Decoded> {
    let mut dec = Decoder::new(mode, opts);
    let mut dd = vec![0f32; dec.p.nmax];
    let n = audio.len().min(dec.p.nmax);
    dd[..n].copy_from_slice(&audio[..n]);
    let mut found: Vec<Decoded> = Vec::new();
    for pass in 0..opts.passes.max(1) {
        let cands = dec.candidates(&dd);
        let spectrum = dec.spectrum(&dd);
        let mut fresh: Vec<Found> = Vec::new();
        for c in cands {
            let Some(f) = dec.decode_one(&spectrum, &c) else {
                continue;
            };
            if found.iter().any(|d| d.bits == f.d.bits) {
                continue;
            }
            found.push(f.d.clone());
            fresh.push(f);
        }
        if fresh.is_empty() || pass + 1 == opts.passes {
            break;
        }
        for f in &fresh {
            dec.subtract(&mut dd, f);
        }
    }
    found
}

/// The FST4 code, if `mode` is one.
fn fst4_code(mode: Mode) -> Option<&'static fst4::Code> {
    match mode {
        Mode::Fst4(_) => Some(fst4::code101()),
        Mode::Fst4w(_) => Some(fst4::code74()),
        _ => None,
    }
}

/// Belief propagation on the mode's code: the codeword and its hard errors.
fn bp(mode: Mode, llr: &[f32]) -> Option<(Vec<u8>, usize)> {
    match fst4_code(mode) {
        Some(c) => c.decode(llr.try_into().ok()?, 30).map(|(cw, nh)| (cw.to_vec(), nh)),
        None => ldpc::decode(llr.try_into().ok()?, 30).map(|(cw, nh)| (cw.to_vec(), nh)),
    }
}

fn osd(mode: Mode, llr: &[f32]) -> (Vec<u8>, usize) {
    let (cw, nh) = match fst4_code(mode) {
        Some(c) => c.osd(llr.try_into().expect("240 LLRs"), 16),
        None => {
            let (cw, nh) = ldpc::osd(llr.try_into().expect("174 LLRs"), 16);
            return (cw.to_vec(), nh);
        }
    };
    (cw.to_vec(), nh)
}

/// WSJT-X's a-priori types 1 (CQ ??? ???), 2 (MyCall ??? ???) and 3 (MyCall DxCall ???): the
/// first 29 or 58 message bits and the message type (i3 = 1), as sent (FT4 and FST4 scrambled).
/// None for FST4W, as in WSJT-X.
fn ap_bits(mode: Mode, opts: &Options) -> Vec<(u8, Vec<(usize, u8)>)> {
    if matches!(mode, Mode::Fst4w(_)) {
        return Vec::new();
    }
    let me = opts.my_call.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let dx = opts.dx_call.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let mut out = Vec::new();
    for (ap, text, n) in [
        (1, Some("CQ K1ABC".to_string()), 29),
        (2, me.map(|m| format!("{m} K1ABC")), 29),
        (3, me.zip(dx).map(|(m, d)| format!("{m} {d}")), 58),
    ] {
        // Only standard calls (a type 1 message): others go by hash or in another message type.
        let Some(bits) = text.and_then(|t| crate::pack(&t)).filter(|b| b[74..] == [0, 0, 1]) else {
            continue;
        };
        let sent = mode.scramble(&bits);
        out.push((ap, (0..n).chain(74..77).map(|i| (i, sent[i])).collect()));
    }
    out
}

impl<'a> Decoder<'a> {
    fn new(mode: Mode, opts: &'a Options) -> Self {
        let p = Params::new(mode);
        let twiddle = (0..mode.tones())
            .map(|k| {
                (0..p.nds)
                    .map(|t| cis(-TAU * (k * t) as f64 / p.nds as f64))
                    .collect()
            })
            .collect();
        Self {
            mode,
            p,
            opts,
            planner: FftPlanner::new(),
            twiddle,
            data: mode.data_symbols(),
            ap: ap_bits(mode, opts),
        }
    }

    fn fft(&mut self, n: usize, inverse: bool) -> Arc<dyn Fft<f32>> {
        if inverse {
            self.planner.plan_fft_inverse(n)
        } else {
            self.planner.plan_fft_forward(n)
        }
    }

    /// Coarse sync: spectrogram at a quarter-symbol step and half-tone bins, sync score per bin and lag.
    fn candidates(&mut self, dd: &[f32]) -> Vec<Candidate> {
        let (nsps, nstep, ntones) = (self.p.nsps, self.p.nstep, self.mode.tones());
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
        let df = RATE / nfft1 as f64;
        let ia = ((self.opts.min_hz / df).round() as usize).max(1);
        let ib = ((self.opts.max_hz / df).round() as usize).min(nsps - 2 * ntones);
        if ia >= ib {
            return Vec::new();
        }
        let mut buf = vec![Complex32::default(); nfft1];
        // Only the bins searched are kept (from `ia`): a 1800 s period has 643 frames of 134400 bins.
        let s: Vec<Vec<f32>> = (0..nhsym)
            .map(|j| {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b =
                        Complex32::new(dd.get(j * nstep + i).copied().unwrap_or(0.0) * win[i], 0.0);
                }
                fft.process(&mut buf);
                buf[ia..ib + 2 * ntones].iter().map(|c| c.norm_sqr()).collect()
            })
            .collect();

        // Spectrogram frame index centred on symbol 0 when DT = 0 (each frame spans 2 symbols).
        let jc = (self.mode.start_s() * RATE / nstep as f64).round() as isize - 2;
        let sync = self.mode.sync();
        let nb = sync.len();
        let mut best = vec![(0f32, 0isize); ib - ia + 1];
        for (bi, i) in (ia..=ib).enumerate() {
            for j in jc - self.p.jz..=jc + self.p.jz {
                let (mut t, mut t0) = ([0f32; 5], [0f32; 5]);
                for (b, (start, pattern)) in sync.iter().enumerate() {
                    for (k, tone) in pattern.iter().enumerate() {
                        let m = j + 4 * (start + k) as isize;
                        if m < 0 || m >= nhsym as isize {
                            continue;
                        }
                        let row = &s[m as usize];
                        t[b] += row[i - ia + 2 * *tone as usize];
                        t0[b] += (0..ntones).map(|f| row[i - ia + 2 * f]).sum::<f32>();
                    }
                }
                let metric = |r: std::ops::Range<usize>| {
                    let (st, st0) = (t[r.clone()].iter().sum::<f32>(), t0[r].iter().sum::<f32>());
                    let den = (st0 - st) / (ntones - 1) as f32;
                    if den > 0.0 { st / den } else { 0.0 }
                };
                // All blocks, or all but the first/last (a signal cut off at the period edge).
                let m = metric(0..nb).max(metric(0..nb - 1)).max(metric(1..nb));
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

    /// Complex baseband around `f1` (tone 0 at 0 Hz), `nds` samples per symbol.
    fn baseband(&mut self, spectrum: &[Complex32], f1: f64) -> Vec<Complex32> {
        let ndfft1 = self.p.ndfft1();
        let nfft2 = ndfft1 / self.p.ndown;
        let df2 = RATE / ndfft1 as f64;
        let baud = self.mode.baud();
        let lo = ((f1 - 1.5 * baud) / df2).round().max(0.0) as usize;
        let hi = (((f1 + (self.mode.tones() as f64 + 0.5) * baud) / df2).round() as usize)
            .min(spectrum.len() - 1);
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

    /// Sync power with symbol 0 at `i0`.
    fn sync_power(&self, cd: &[Complex32], i0: isize, shift: Option<&[Complex32]>) -> f32 {
        let nds = self.p.nds as isize;
        let mut total = 0.0;
        for (start, pattern) in self.mode.sync() {
            for (k, tone) in pattern.iter().enumerate() {
                total += self
                    .tone_corr(cd, i0 + (start + k) as isize * nds, *tone as usize, shift)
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
        let (nds, fs2, mode) = (self.p.nds, self.p.fs2(), self.mode);
        let ntones = mode.tones();
        let mut cd = self.baseband(spectrum, c.f1);
        // Fine time, then fine frequency (±a quarter tone), then time again.
        let coarse = (c.s0 as f64 / self.p.ndown as f64).round() as isize;
        let mut i0 = self.best_time(&cd, coarse, nds as isize / 2);
        let span = mode.baud() / 4.0;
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

        // Power in each tone, for every symbol.
        let s2: Vec<Vec<f32>> = (0..mode.nsym())
            .map(|k| {
                (0..ntones)
                    .map(|tone| {
                        self.tone_corr(&cd, i0 + (k * nds) as isize, tone, None)
                            .norm_sqr()
                    })
                    .collect()
            })
            .collect();
        let argmax = |ps: &[f32]| {
            (0..ps.len())
                .max_by(|a, b| ps[*a].total_cmp(&ps[*b]))
                .unwrap()
        };
        let (mut nsync, mut hard_sync) = (0, 0);
        for (start, pattern) in mode.sync() {
            for (k, tone) in pattern.iter().enumerate() {
                nsync += 1;
                hard_sync += (argmax(&s2[start + k]) == *tone as usize) as usize;
            }
        }
        if hard_sync * 3 < nsync {
            return None;
        }

        // Bit metrics (positive = 1). A: magnitudes; B: log magnitudes; C: Rician log-likelihoods
        // with noise and signal power estimated from the frame itself.
        let bps = mode.bits_per_symbol();
        let gray = mode.gray();
        let ones = |b: usize, t: usize| gray[t] >> (bps - 1 - b) & 1 == 1;
        let n = mode.codeword_bits();
        let mut llr_a = vec![0f32; n];
        let mut llr_b = vec![0f32; n];
        let mut llr_c = vec![0f32; n];
        let sum = |ps: &[f32]| ps.iter().sum::<f32>();
        let peak = |ps: &[f32]| ps.iter().fold(0f32, |a, b| a.max(*b));
        let n0 = s2
            .iter()
            .map(|ps| (sum(ps) - peak(ps)) / (ntones - 1) as f32)
            .sum::<f32>() as f64
            / s2.len() as f64;
        let smax = s2.iter().map(|ps| peak(ps)).sum::<f32>() as f64 / s2.len() as f64;
        let sig = (smax - n0).max(0.1 * n0);
        for (j, k) in self.data.iter().enumerate() {
            let mag: Vec<f32> = s2[*k].iter().map(|p| p.sqrt()).collect();
            let lt: Vec<f64> = s2[*k]
                .iter()
                .map(|p| ln_i0(2.0 * (sig * *p as f64).sqrt() / n0.max(1e-30)))
                .collect();
            for b in 0..bps {
                let max_where = |one: bool, f: &dyn Fn(f32) -> f32| {
                    (0..ntones)
                        .filter(|t| ones(b, *t) == one)
                        .map(|t| f(mag[t]))
                        .fold(f32::MIN, f32::max)
                };
                let lse = |one: bool| {
                    let v: Vec<f64> = (0..ntones)
                        .filter(|t| ones(b, *t) == one)
                        .map(|t| lt[t])
                        .collect();
                    let mx = v.iter().cloned().fold(f64::MIN, f64::max);
                    mx + v.iter().map(|x| (x - mx).exp()).sum::<f64>().ln()
                };
                let i = bps * j + b;
                llr_a[i] = max_where(true, &|x| x) - max_where(false, &|x| x);
                llr_b[i] = max_where(true, &|x| (x + 1e-32).ln())
                    - max_where(false, &|x| (x + 1e-32).ln());
                llr_c[i] = (lse(true) - lse(false)).clamp(-25.0, 25.0) as f32;
            }
        }
        for l in [&mut llr_a, &mut llr_b] {
            let n = l.len() as f32;
            let mean = l.iter().sum::<f32>() / n;
            let var = l.iter().map(|x| x * x).sum::<f32>() / n - mean * mean;
            let sd = if var > 0.0 { var.sqrt() } else { 1.0 };
            l.iter_mut().for_each(|x| *x *= 2.83 / sd);
        }

        let ndown = self.p.ndown as isize;
        let max_errors = MAX_ERRORS * n / ldpc::N;
        let accept = |cw: &[u8], nh: usize, ap: u8| {
            if cw.iter().all(|b| *b == 0) {
                return None;
            }
            let bits = mode.payload(cw)?;
            // Message types no sender makes (WSJT-X's checks): i3 above 5, or i3 0 with n3 2 or above 6.
            let field = |r: std::ops::Range<usize>| bits[r].iter().fold(0, |a, b| a * 2 + *b);
            let (n3, i3) = (field(71..74), field(74..77));
            if i3 > 5 || (i3 == 0 && (n3 == 2 || n3 > 6)) {
                return None;
            }
            let tones = mode.encode(&bits);
            // SNR: tone power above the mean of the other bins, scaled from one bin (= baud) to 2500 Hz.
            let (mut sp, mut np) = (0f64, 0f64);
            for (k, t) in tones.iter().enumerate() {
                let ps = &s2[k];
                sp += ps[*t as usize] as f64;
                np += (sum(ps) - ps[*t as usize]) as f64 / (ntones - 1) as f64;
            }
            let ratio = ((sp - np) / np.max(1e-30)).max(1e-6) * mode.baud() / 2500.0;
            let snr_db = (10.0 * ratio.log10()).round().max(-60.0) as i32;
            // Weak sync and below -24 dB: most likely a false decode (WSJT-X bails out the same way);
            // FST4 goes far lower, and its CRC-24 lets few false decodes through.
            if !mode.is_fst4() && hard_sync * 21 <= 10 * nsync && snr_db < -24 {
                return None;
            }
            let s0 = i0 * ndown;
            let d = Decoded {
                mode,
                bits: bits.to_vec(),
                freq_hz: f1,
                dt_s: s0 as f64 / RATE - mode.start_s(),
                snr_db,
                errors: nh,
                ap,
            };
            Some(Found { d, tones, s0 })
        };
        for llr in [&llr_c, &llr_a, &llr_b] {
            if let Some((cw, nh)) = bp(mode, llr)
                && nh < 60
                && let Some(f) = accept(&cw, nh, 0)
            {
                return Some(f);
            }
        }
        // Ordered-statistics decoding only for signals that are clearly there (as in JS8).
        let clear = hard_sync * 21 >= OSD_SYNC * nsync;
        #[cfg(test)]
        if tests::BP_ONLY.get() {
            return None;
        }
        if clear {
            for llr in [&llr_c, &llr_a, &llr_b] {
                let (cw, nh) = osd(mode, llr);
                if nh <= max_errors
                    && let Some(f) = accept(&cw, nh, 0)
                {
                    return Some(f);
                }
            }
        }
        // A-priori decoding: the bits a CQ, or a call to the user, would have are forced, then BP and OSD again.
        let mean = llr_c.iter().map(|x| x.abs()).sum::<f32>() / n as f32;
        let apmag = llr_c.iter().fold(0f32, |a, x| a.max(x.abs())) * 1.01;
        for (ap, known) in &self.ap {
            if *ap == 3 && self.opts.tx_hz.is_none_or(|t| (t - f1).abs() > AP3_HZ) {
                continue;
            }
            let mut llr = llr_c.clone();
            for &(i, b) in known {
                llr[i] = if b == 1 { apmag } else { -apmag };
            }
            let bp = bp(mode, &llr).filter(|(_, nh)| *nh < 60);
            for (cw, _) in bp.into_iter().chain(clear.then(|| osd(mode, &llr))) {
                // Errors and distance on the unforced bits only, the distance in units of the mean
                // |LLR|: WSJT-X marks AP decodes with 1 − (errors + distance)/60 below 0.17, we drop them.
                let (mut nh, mut dist) = (0, 0.0);
                for i in (0..n).filter(|i| known.iter().all(|k| k.0 != *i)) {
                    if (cw[i] == 1) != (llr_c[i] > 0.0) {
                        nh += 1;
                        dist += llr_c[i].abs() / mean.max(1e-30);
                    }
                }
                if nh <= max_errors
                    && (nh as f32 + dist) / 60.0 <= 0.83
                    && let Some(f) = accept(&cw, nh, *ap)
                {
                    return Some(f);
                }
            }
        }
        None
    }

    /// Removes a decoded signal from `dd`: its complex amplitude is tracked by low-pass filtering
    /// `dd · conj(reference)`, then `2·Re(amplitude · reference)` is subtracted.
    fn subtract(&mut self, dd: &mut [f32], f: &Found) {
        const HALF: usize = 700;
        let reference = waveform(&f.tones, self.mode, f.d.freq_hz, RATE);
        let n = reference.len();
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
        let shape = |j: usize| {
            (PI * (j as f64 - HALF as f64) / (2 * HALF) as f64)
                .cos()
                .powi(2)
        };
        let wsum: f64 = (0..=2 * HALF).map(shape).sum();
        let mut w = vec![Complex32::default(); len];
        for j in 0..=2 * HALF {
            w[(j as isize - HALF as isize).rem_euclid(len as isize) as usize] =
                Complex32::new((shape(j) / wsum) as f32, 0.0);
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
    use crate::message::{CallHashes, pack, unpack};

    thread_local! {
        /// Belief propagation only (no OSD, no AP), to show what those add.
        pub static BP_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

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

    /// Noise σ for a unit-amplitude real sine to sit at `snr_db` in 2500 Hz, at 12 kHz.
    pub fn sigma_for(snr_db: f64) -> f64 {
        (0.5 / (10f64.powf(snr_db / 10.0) * 2500.0 / 6000.0)).sqrt()
    }

    pub fn add_signal(win: &mut [f32], text: &str, mode: Mode, f0: f64, dt: f64, amp: f32) {
        let tones = mode.encode(&pack(text).unwrap());
        let sig = waveform(&tones, mode, f0, RATE);
        let start = ((mode.start_s() + dt) * RATE).round() as isize;
        for (k, s) in sig.iter().enumerate() {
            let i = start + k as isize;
            if i >= 0 && (i as usize) < win.len() {
                win[i as usize] += amp * s.im;
            }
        }
    }

    fn window(mode: Mode, snr_db: f64, seed: u64) -> Vec<f32> {
        noise((mode.period_s() * RATE) as usize, sigma_for(snr_db), seed)
    }

    fn texts(out: &[Decoded]) -> Vec<String> {
        let mut h = CallHashes::default();
        out.iter()
            .map(|d| {
                unpack(&d.bits.clone().try_into().unwrap(), &mut h)
                    .unwrap()
                    .text
            })
            .collect()
    }

    fn opts() -> Options {
        Options {
            min_hz: 200.0,
            max_hz: 3000.0,
            ..Default::default()
        }
    }

    #[test]
    fn decodes_both_modes_with_offsets() {
        for (k, (mode, snr)) in [(Mode::Ft8, -18.0), (Mode::Ft4, -12.0)]
            .into_iter()
            .enumerate()
        {
            let mut win = window(mode, snr, 11 + k as u64);
            add_signal(&mut win, "CQ K1ABC FN42", mode, 1234.5, 0.37, 1.0);
            let out = decode(&win, mode, &opts());
            assert_eq!(texts(&out), ["CQ K1ABC FN42"], "{mode:?}");
            let d = &out[0];
            assert!((d.freq_hz - 1234.5).abs() < mode.baud() / 10.0, "{d:?}");
            assert!((d.dt_s - 0.37).abs() < 0.03, "{d:?}");
            assert!((d.snr_db as f64 - snr).abs() <= 3.0, "{d:?}");
        }
    }

    #[test]
    fn decodes_fst4_and_fst4w() {
        // Weaker than FT8 could go, in 2500 Hz: the long symbols carry the extra.
        for (k, (mode, text, snr)) in [
            (Mode::Fst4(60), "CQ K1ABC FN42", -24.0),
            (Mode::Fst4(120), "K1ABC W9XYZ R-21", -26.0),
            (Mode::Fst4w(120), "K1ABC FN42 37", -26.0),
            (Mode::Fst4(15), "W9XYZ K1ABC RR73", -14.0),
        ]
        .into_iter()
        .enumerate()
        {
            let bits = if matches!(mode, Mode::Fst4w(_)) { crate::message::pack_wspr(text) } else { pack(text) };
            let sig = waveform(&mode.encode(&bits.unwrap()), mode, 1404.3, RATE);
            let mut win = window(mode, snr, 31 + k as u64);
            let start = ((mode.start_s() + 0.6) * RATE) as usize;
            for (w, s) in win[start..].iter_mut().zip(&sig) {
                *w += s.im;
            }
            let o = Options { min_hz: 1200.0, max_hz: 1600.0, ..Default::default() };
            let out = decode(&win, mode, &o);
            assert_eq!(texts(&out), [text], "{mode:?}");
            let d = &out[0];
            assert_eq!(d.mode, mode);
            assert!((d.freq_hz - 1404.3).abs() < mode.baud() / 5.0, "{d:?}");
            assert!((d.dt_s - 0.6).abs() < mode.nsps() as f64 / RATE / 8.0, "{d:?}");
            assert!((d.snr_db as f64 - snr).abs() <= 3.0, "{d:?}");
        }
    }

    #[test]
    fn decodes_several_and_one_under_another_by_subtraction() {
        let mode = Mode::Ft8;
        let mut win = window(mode, -10.0, 5);
        add_signal(&mut win, "CQ K1ABC FN42", mode, 700.0, -0.8, 1.0);
        add_signal(&mut win, "K1ABC W9XYZ -11", mode, 1500.0, 0.0, 1.0);
        // Overlapping in frequency, 6 dB weaker.
        add_signal(&mut win, "W9XYZ K1ABC R-09", mode, 1512.5, 0.4, 0.5);
        let mut got = texts(&decode(&win, mode, &opts()));
        got.sort();
        assert_eq!(
            got,
            ["CQ K1ABC FN42", "K1ABC W9XYZ -11", "W9XYZ K1ABC R-09"]
        );
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        for mode in Mode::ALL {
            assert!(decode(&window(mode, -10.0, 99), mode, &opts()).is_empty());
        }
    }

    /// Both ways of decoding `text` at `snr_db`: belief propagation only, and everything.
    fn bp_and_full(text: &str, snr_db: f64, seed: u64, f0: f64, o: &Options) -> (Vec<Decoded>, Vec<Decoded>) {
        let mut win = window(Mode::Ft8, snr_db, seed);
        add_signal(&mut win, text, Mode::Ft8, f0, 0.1, 1.0);
        BP_ONLY.set(true);
        let bp = decode(&win, Mode::Ft8, o);
        BP_ONLY.set(false);
        (bp, decode(&win, Mode::Ft8, o))
    }

    #[test]
    fn osd_decodes_what_belief_propagation_misses() {
        let (bp, full) = bp_and_full("K1ABC W9XYZ EN37", -20.0, 404, 1040.0, &opts());
        assert!(bp.is_empty());
        assert_eq!(texts(&full), ["K1ABC W9XYZ EN37"]);
        assert_eq!(full[0].ap, 0);
    }

    #[test]
    fn a_priori_decodes_a_weak_cq() {
        let (bp, full) = bp_and_full("CQ K1ABC FN42", -21.0, 402, 1020.0, &opts());
        assert!(bp.is_empty());
        assert_eq!(texts(&full), ["CQ K1ABC FN42"]);
        assert_eq!(full[0].ap, 1);
    }

    #[test]
    fn noise_decodes_nothing_with_every_a_priori_type() {
        // AP type 3 across the band, the worst case.
        for mode in Mode::ALL {
            for s in 0..100 {
                let o = Options {
                    my_call: Some("W9XYZ".into()),
                    dx_call: Some("K1ABC".into()),
                    tx_hz: Some(200.0 + 26.0 * s as f64),
                    ..opts()
                };
                assert!(decode(&window(mode, -10.0, 19_000 + s), mode, &o).is_empty(), "{mode:?} {s}");
            }
        }
    }

    /// Decode rate vs SNR (`cargo test --release -p ft8 sensitivity -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn sensitivity() {
        for mode in Mode::ALL {
            let mut line = format!("{:4}", mode.name());
            for snr in (-24..=-10).step_by(2) {
                let trials = 20;
                let ok = (0..trials)
                    .filter(|s| {
                        let mut win = window(mode, snr as f64, 1000 + *s as u64);
                        let f = 600.0 + 77.3 * *s as f64;
                        add_signal(
                            &mut win,
                            "K1ABC W9XYZ EN37",
                            mode,
                            f,
                            0.1 * (*s % 7) as f64 - 0.3,
                            1.0,
                        );
                        texts(&decode(&win, mode, &opts())) == ["K1ABC W9XYZ EN37"]
                    })
                    .count();
                line += &format!(" {snr}dB:{:3}%", ok * 100 / trials);
            }
            println!("{line}");
        }
    }

    /// Real recordings (`FT8_WAV_DIR=… cargo test --release -p ft8 wav -- --ignored --nocapture`):
    /// every `<name>.wav` (12 kHz 16-bit mono, one period) is decoded and printed. Beside a
    /// `<name>.txt` of WSJT-X decodes (ft8_lib's format), at least 85% of those must be found.
    /// `FT8_WAV_MODE=FST4-60` (any mode name) decodes another mode, such as WSJT-X's samples.
    #[test]
    #[ignore]
    fn wav() {
        let Ok(dir) = std::env::var("FT8_WAV_DIR") else {
            return;
        };
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "wav"))
            .collect();
        paths.sort();
        let (mut wanted, mut found) = (0, 0);
        for p in paths {
            let bytes = std::fs::read(&p).unwrap();
            let audio: Vec<f32> = bytes[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b) as f32)
                .collect();
            let mode = std::env::var("FT8_WAV_MODE").ok().and_then(|m| Mode::from_name(&m)).unwrap_or_default();
            let out = decode(&audio, mode, &opts());
            println!("== {} ({} decodes)", p.display(), out.len());
            let mut h = CallHashes::default();
            let mut texts = Vec::new();
            for d in &out {
                let m = unpack(&d.bits.clone().try_into().unwrap(), &mut h);
                let text = m.map_or("?".into(), |m| m.text);
                println!("{:4} {:5.1} {:5.0} {text}", d.snr_db, d.dt_s, d.freq_hz);
                texts.push(text);
            }
            // `110130 -6  0.7  683 ~  CQ TA6CQ KN70      AS Turkey`: the text ends at a double space.
            if let Ok(reference) = std::fs::read_to_string(p.with_extension("txt")) {
                for line in reference.lines().filter_map(|l| l.split_once('~')) {
                    let text = line.1.trim().split("  ").next().unwrap_or("");
                    wanted += 1;
                    found += usize::from(texts.iter().any(|t| t == text));
                }
            }
        }
        println!("{found} of {wanted} WSJT-X decodes found");
        assert!(found * 100 >= wanted * 85, "{found} of {wanted} WSJT-X decodes found");
    }
}
