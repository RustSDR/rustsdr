//! Mode I OFDM (EN 300 401 §14): the transmitter side for tests and the demo, and the receiver: null
//! symbol search, integer and fractional frequency offset, timing from the phase reference symbol's
//! impulse response, FFT, differential QPSK and frequency de-interleaving to soft bits.

use crate::tables::{PRS_GROUPS, PRS_H};
use num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;

pub const RATE: f64 = 2_048_000.0;
pub const T_U: usize = 2048;
pub const T_G: usize = 504;
pub const T_S: usize = T_U + T_G;
pub const T_NULL: usize = 2656;
pub const T_F: usize = 196_608;
pub const K: usize = 1536;
pub const SYMBOLS: usize = 76;
/// Bits per OFDM symbol, per FIC block (4 per frame) and per CIF.
pub const SYMBOL_BITS: usize = 2 * K;
pub const FIC_BITS: usize = 2304;
pub const CIF_BITS: usize = 55_296;

/// FFT bin of carrier k (−768 … 768).
fn bin(k: i32) -> usize {
    k.rem_euclid(T_U as i32) as usize
}

/// Phase reference symbol by FFT bin (zero outside the carriers).
pub fn prs() -> Vec<Complex32> {
    let mut z = vec![Complex32::default(); T_U];
    for k in (-768..=768i32).filter(|&k| k != 0) {
        let (g, k0) = if k < 0 {
            ((k + 768) / 32, -768 + (k + 768) / 32 * 32)
        } else {
            (24 + (k - 1) / 32, 1 + (k - 1) / 32 * 32)
        };
        let (i, n) = PRS_GROUPS[g as usize];
        let phi = (PRS_H[i as usize][((k - k0) % 16) as usize] + n) as f64 * TAU / 4.0;
        z[bin(k)] = Complex32::from_polar(1.0, phi as f32);
    }
    z
}

/// FFT bin of QPSK symbol n (frequency interleaving, §14.6.1).
pub fn interleave() -> Vec<usize> {
    let mut out = Vec::with_capacity(K);
    let mut p = 0usize;
    for _ in 0..T_U {
        if (256..=1792).contains(&p) && p != 1024 {
            out.push(bin(p as i32 - 1024));
        }
        p = (13 * p + 511) % T_U;
    }
    out
}

/// Builds transmission frames at 2.048 MS/s, RMS 1.
pub struct Modulator {
    ifft: Arc<dyn Fft<f32>>,
    prs: Vec<Complex32>,
    bins: Vec<usize>,
}

impl Default for Modulator {
    fn default() -> Self {
        Self {
            ifft: FftPlanner::new().plan_fft_inverse(T_U),
            prs: prs(),
            bins: interleave(),
        }
    }
}

impl Modulator {
    /// One frame from the 3 FIC and 72 MSC symbol blocks (3 072 bits each, 0/1).
    pub fn frame(&self, blocks: &[Vec<u8>]) -> Vec<Complex32> {
        assert_eq!(blocks.len(), SYMBOLS - 1);
        let mut out = vec![Complex32::default(); T_NULL];
        let scale = 1.0 / (K as f32).sqrt();
        let mut z = self.prs.clone();
        let sym = |z: &[Complex32], out: &mut Vec<Complex32>| {
            let mut t = z.to_vec();
            self.ifft.process(&mut t);
            out.extend(t[T_U - T_G..].iter().chain(&t).map(|s| s * scale));
        };
        sym(&z, &mut out);
        let r = std::f32::consts::FRAC_1_SQRT_2;
        for p in blocks {
            for (n, &b) in self.bins.iter().enumerate() {
                let q = Complex32::new(
                    r * (1.0 - 2.0 * p[n] as f32),
                    r * (1.0 - 2.0 * p[n + K] as f32),
                );
                z[b] *= q;
            }
            sym(&z, &mut out);
        }
        out
    }
}

/// One demodulated frame: soft bits (positive = 0) of the FIC (4 × 2 304) and the MSC (4 CIFs),
/// and for TII the null symbol's spectrum (FFT bin order, window [`NULL_WINDOW`] samples into the
/// frame) and the power of the channel impulse response (the PRS window, [`BACKOFF`] early).
pub struct Frame {
    pub fic: Vec<f32>,
    pub msc: Vec<f32>,
    pub null: Vec<Complex32>,
    pub cir: Vec<f32>,
}

/// Start of the null symbol's FFT window in the frame: its middle.
pub const NULL_WINDOW: usize = (T_NULL - T_U) / 2;

/// Receiver state, fed with IQ at 2.048 MS/s.
pub struct Demod {
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    prs: Vec<Complex32>,
    bins: Vec<usize>,
    buf: Vec<Complex32>,
    /// Start of the next frame's null symbol in `buf`, once found.
    frame_start: Option<usize>,
    /// Frequency correction applied (Hz): the signal is mixed down by this much.
    pub freq_hz: f64,
    pub snr_db: f32,
    /// Frames in a row that showed no phase reference symbol.
    misses: u32,
    /// The frame start was just moved by a large timing error; a second such move in a row
    /// counts as a miss, so two equal echoes can't bounce the window between them for ever.
    realigned: bool,
    pub locked: bool,
    scratch: Vec<Complex32>,
    /// The DQPSK symbols of one carrier in 8, as demodulated (before deinterleaving and
    /// Viterbi), kept for a probe while it is open.
    pub symbols: Option<Vec<Complex32>>,
    /// Channel-state information per carrier (QPSK symbol order), smoothed over frames: the mean
    /// and the variance of the DQPSK symbols turned onto the real axis. Empty until the first frame.
    csi: Vec<(f32, f32)>,
    /// Weigh the soft bits by `csi` (off only to compare in a test).
    pub weigh: bool,
}

/// FFT windows start this many samples into the guard interval before the useful part, so the
/// impulse response of an on-time frame peaks at this bin.
pub const BACKOFF: usize = 48;

impl Default for Demod {
    fn default() -> Self {
        let mut p = FftPlanner::new();
        Self {
            fft: p.plan_fft_forward(T_U),
            ifft: p.plan_fft_inverse(T_U),
            prs: prs(),
            bins: interleave(),
            buf: Vec::new(),
            frame_start: None,
            freq_hz: 0.0,
            snr_db: 0.0,
            misses: 0,
            realigned: false,
            locked: false,
            scratch: vec![Complex32::default(); T_U],
            symbols: None,
            csi: Vec::new(),
            weigh: true,
        }
    }
}

impl Demod {
    pub fn push(&mut self, iq: &[Complex32], frames: &mut Vec<Frame>) {
        self.buf.extend_from_slice(iq);
        loop {
            match self.frame_start {
                None => {
                    if self.buf.len() < T_F + T_NULL {
                        return;
                    }
                    self.search();
                }
                Some(fs) => {
                    if self.buf.len() < fs + T_F + T_NULL {
                        return;
                    }
                    if let Some(f) = self.frame(fs) {
                        frames.push(f);
                    }
                }
            }
        }
    }

    /// Finds the null symbol: the quietest T_NULL stretch of one frame.
    fn search(&mut self) {
        let n = T_F + T_NULL;
        let mut cum = Vec::with_capacity(n + 1);
        cum.push(0.0f64);
        for s in &self.buf[..n] {
            cum.push(cum.last().unwrap() + s.norm_sqr() as f64);
        }
        let (best, e) = (0..T_F)
            .map(|i| (i, cum[i + T_NULL] - cum[i]))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        let mean = cum[n] / n as f64 * T_NULL as f64;
        if e < 0.4 * mean && mean > 0.0 {
            self.frame_start = Some(best);
        } else {
            self.buf.drain(..T_F);
        }
    }

    fn fft_at(&mut self, start: usize, nco: (f64, f64)) -> Vec<Complex32> {
        let mut v = Vec::with_capacity(T_U);
        self.fft_into(start, nco, &mut v);
        v
    }

    /// The spectrum of the `T_U` samples from `start`, mixed by the NCO, into `v`.
    fn fft_into(&mut self, start: usize, nco: (f64, f64), v: &mut Vec<Complex32>) {
        let (ph0, step) = nco;
        // A phasor turned by `step` each sample (in f64: no drift over a symbol), not a sine per sample.
        let turn = Complex64::from_polar(1.0, step);
        let mut p = Complex64::from_polar(1.0, (ph0 + step * start as f64).rem_euclid(TAU));
        v.clear();
        v.extend(self.buf[start..start + T_U].iter().map(|s| {
            let o = s * Complex32::new(p.re as f32, p.im as f32);
            p *= turn;
            o
        }));
        self.fft.process(v);
    }

    /// Demodulates the frame whose null symbol starts at `fs`, tracks timing and frequency, and
    /// moves on to the next frame.
    fn frame(&mut self, fs: usize) -> Option<Frame> {
        let step = -TAU * self.freq_hz / RATE;
        let nco = (-step * fs as f64, step);
        let win = |l: usize| fs + T_NULL + (l - 1) * T_S + T_G - BACKOFF;
        let y1 = self.fft_at(win(1), nco);

        // Integer carrier offset: differential correlation with the PRS is immune to timing errors.
        let mut best = (0i32, 0f32, 0f32);
        for s in -40..=40i32 {
            let mut acc = Complex32::default();
            for k in (-768..768i32).filter(|&k| k != 0 && k != -1) {
                let (a, b) = (bin(k), bin(k + 1));
                let ref_ = self.prs[a] * self.prs[b].conj();
                acc += y1[bin(k + s)] * y1[bin(k + 1 + s)].conj() * ref_.conj();
            }
            let m = acc.norm();
            if s == 0 {
                best.2 = m;
            }
            if m > best.1 {
                best = (s, m, best.2);
            }
        }
        if best.0 != 0 && best.1 > 1.5 * best.2 {
            self.freq_hz += best.0 as f64 * 1000.0;
            self.skip(fs);
            return None;
        }

        // Timing: the channel impulse response is the inverse FFT of Y·conj(Z).
        for (o, (y, z)) in self.scratch.iter_mut().zip(y1.iter().zip(&self.prs)) {
            *o = y * z.conj();
        }
        self.ifft.process(&mut self.scratch);
        let pw: Vec<f32> = self.scratch.iter().map(|c| c.norm_sqr()).collect();
        let (peak, top) = pw
            .iter()
            .enumerate()
            .fold((0, 0f32), |a, (i, &p)| if p > a.1 { (i, p) } else { a });
        let mean = pw.iter().sum::<f32>() / T_U as f32;
        let err =
            (peak as i32 + T_U as i32 / 2).rem_euclid(T_U as i32) - T_U as i32 / 2 - BACKOFF as i32;
        if top < 30.0 * mean || (err.abs() > 40 && self.realigned) {
            self.realigned = false;
            self.misses += 1;
            if self.misses >= 4 {
                self.lose();
            } else {
                self.skip(fs);
            }
            return None;
        }
        self.misses = 0;
        self.realigned = false;
        if err.abs() > 4 {
            // Re-align and demodulate this frame again on the corrected timing.
            let fs2 = fs as i64 + err as i64;
            if fs2 < 0 {
                self.skip_to((fs2 + T_F as i64) as usize);
                return None;
            }
            self.frame_start = Some(fs2 as usize);
            if err.abs() > 40 {
                self.realigned = true;
                return None;
            }
            return self.frame_aligned(fs2 as usize);
        }
        self.frame_aligned(fs)
    }

    fn frame_aligned(&mut self, fs: usize) -> Option<Frame> {
        if self.buf.len() < fs + T_F + T_NULL {
            return None;
        }
        let step = -TAU * self.freq_hz / RATE;
        let nco = (-step * fs as f64, step);
        let win = |l: usize| fs + T_NULL + (l - 1) * T_S + T_G - BACKOFF;

        // Fractional frequency offset from the cyclic prefixes (after the current correction).
        let mut cp = Complex32::default();
        for l in 1..=SYMBOLS {
            let s0 = fs + T_NULL + (l - 1) * T_S;
            for i in 16..T_G - 16 {
                cp += self.buf[s0 + i] * self.buf[s0 + i + T_U].conj();
            }
        }
        // Raw samples: the phase includes the applied correction, so this is the total offset.
        let total = -(cp.arg() as f64) / TAU * 1000.0;
        let resid = total - self.freq_hz;
        let resid = resid - (resid / 1000.0).round() * 1000.0;
        self.freq_hz += 0.5 * resid;

        // SNR from the null symbol's power against the symbols' power.
        let p = |a: usize, b: usize| {
            self.buf[a..b]
                .iter()
                .map(|s| s.norm_sqr() as f64)
                .sum::<f64>()
                / (b - a) as f64
        };
        let noise = p(fs + 200, fs + T_NULL - 200).max(1e-20);
        let sig = p(fs + T_NULL, fs + T_F);
        let snr = (10.0 * ((sig - noise).max(noise * 1e-3) / noise).log10()) as f32;
        self.snr_db = if self.locked {
            0.8 * self.snr_db + 0.2 * snr
        } else {
            snr
        };

        let null = self.fft_at(fs + NULL_WINDOW, nco);
        let mut prev = self.fft_at(win(1), nco);
        // The impulse response for TII delays, Hann-tapered over the carriers so a strong
        // transmitter's sidelobes stay below the weaker ones.
        for (b, (o, (y, z))) in self.scratch.iter_mut().zip(prev.iter().zip(&self.prs)).enumerate() {
            let k = if b < T_U / 2 { b as f32 } else { b as f32 - T_U as f32 };
            *o = y * z.conj() * (0.5 + 0.5 * (std::f32::consts::PI * k / 769.0).cos());
        }
        self.ifft.process(&mut self.scratch);
        let cir = self.scratch.iter().map(|c| c.norm_sqr()).collect();
        let mut y = Vec::with_capacity(T_U);
        let mut ds = Vec::with_capacity((SYMBOLS - 1) * K);
        for l in 2..=SYMBOLS {
            self.fft_into(win(l), nco, &mut y);
            let d = |b: usize| y[b] * prev[b].conj();
            let scale = K as f32 / self.bins.iter().map(|&b| d(b).norm()).sum::<f32>().max(1e-20);
            ds.extend(self.bins.iter().map(|&b| d(b) * scale));
            if let Some(s) = &mut self.symbols {
                s.extend(self.bins.iter().step_by(8).map(|&b| d(b) * scale));
            }
            std::mem::swap(&mut prev, &mut y);
        }
        let w = if self.weigh { self.weights(&ds) } else { vec![1.0; K] };
        let mut bits = vec![0.0; (SYMBOLS - 1) * SYMBOL_BITS];
        for (sym, out) in ds.chunks(K).zip(bits.chunks_mut(SYMBOL_BITS)) {
            for (n, (c, w)) in sym.iter().zip(&w).enumerate() {
                out[n] = c.re * w;
                out[n + K] = c.im * w;
            }
        }
        self.locked = true;
        self.skip(fs);
        let msc = bits.split_off(3 * SYMBOL_BITS);
        Some(Frame { fic: bits, msc, null, cir })
    }

    /// Soft-bit weight per carrier (mean 1) from this frame's DQPSK symbols `ds` (one row of K per
    /// symbol): channel-state information for the Viterbi decoder. A symbol turned onto the real axis
    /// by its QPSK decision has mean m and variance v there, so its bits' log-likelihood ratio is
    /// about m·x/v: noisy carriers, faded ones and those under an interferer count for less.
    fn weights(&mut self, ds: &[Complex32]) -> Vec<f32> {
        let rows = ds.len() / K;
        let r = std::f32::consts::FRAC_1_SQRT_2;
        let mut stats = vec![(0f32, 0f32); K];
        for (n, st) in stats.iter_mut().enumerate() {
            let turned = || {
                (0..rows).map(move |l| {
                    let c = ds[l * K + n];
                    c * Complex32::new(r.copysign(c.re), -r.copysign(c.im))
                })
            };
            let m = turned().map(|z| z.re).sum::<f32>() / rows as f32;
            let v = turned().map(|z| (z - m).norm_sqr()).sum::<f32>() / rows as f32;
            *st = (m, v);
        }
        if !self.locked || self.csi.len() != K {
            // Start flat: one frame's estimate per carrier is too noisy to weigh by.
            let m = stats.iter().fold((0.0, 0.0), |a, s| (a.0 + s.0 / K as f32, a.1 + s.1 / K as f32));
            self.csi = vec![m; K];
        }
        // About two seconds of memory: 75 symbols per carrier per frame are a noisy estimate.
        for (c, s) in self.csi.iter_mut().zip(&stats) {
            c.0 += 0.05 * (s.0 - c.0);
            c.1 += 0.05 * (s.1 - c.1);
        }
        let w: Vec<f32> = self.csi.iter().map(|&(m, v)| m.max(0.0) / v.max(1e-6)).collect();
        let mean = w.iter().sum::<f32>() / K as f32;
        if mean > 0.0 {
            w.iter().map(|x| x / mean).collect()
        } else {
            vec![1.0; K]
        }
    }

    /// Moves on to the frame after the one at `fs`.
    fn skip(&mut self, fs: usize) {
        self.skip_to(fs + T_F);
    }

    /// Expects the next null symbol at `next`, dropping samples no longer needed.
    fn skip_to(&mut self, next: usize) {
        let keep = 256.min(next);
        self.buf.drain(..next - keep);
        self.frame_start = Some(keep);
    }

    fn lose(&mut self) {
        // A correction learnt on noise would otherwise stay (it reached 131 kHz on air).
        self.freq_hz = 0.0;
        self.frame_start = None;
        self.locked = false;
        self.misses = 0;
        self.snr_db = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaver_matches_table_25() {
        let k: Vec<i32> = interleave()[..13]
            .iter()
            .map(|&b| if b >= 1024 { b as i32 - 2048 } else { b as i32 })
            .collect();
        assert_eq!(
            k,
            [
                -513, -14, 329, 692, -733, 13, 680, 273, -36, 43, 85, -432, -318
            ]
        );
        let mut all = interleave();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), K);
    }

    #[test]
    fn prs_is_qpsk_on_every_carrier() {
        let z = prs();
        assert_eq!(z.iter().filter(|c| c.norm() > 0.5).count(), K);
        assert_eq!(z[0], Complex32::default());
        // k = −768: h0,0 = 0, n = 1 → π/2.
        assert!((z[bin(-768)] - Complex32::new(0.0, 1.0)).norm() < 1e-5);
        // k = 1: h0,0 = 0, n = 3 → 3π/2.
        assert!((z[bin(1)] - Complex32::new(0.0, -1.0)).norm() < 1e-5);
    }
}
