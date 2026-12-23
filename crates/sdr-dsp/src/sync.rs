//! Carrier and clock recovery for PSK: a Costas loop (BPSK, QPSK, 8PSK), symbol timing recovery
//! (Gardner or Mueller-Müller) and a band-edge frequency-locked loop.
//!
//! Ported from GNU Radio `gr-digital/lib/costas_loop_cc_impl.{h,cc}`, `fll_band_edge_cc_impl.cc`,
//! `timing_error_detector.cc` and `gr-blocks/lib/control_loop.cc` (GPL-3.0-or-later, © Free Software
//! Foundation, Inc.; the band-edge filter © Daniel Estevez). The interpolator and timing loop are
//! the ones of the Meteor LRPT demodulator (`psk`).

use crate::psk::{cubic, loop_gains};
use num_complex::Complex32;
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

/// GNU Radio's `control_loop` gains (damping 0.707) for loop bandwidth `bw` in radians per sample.
fn control_loop_gains(bw: f32) -> (f32, f32) {
    let z = FRAC_1_SQRT_2;
    // `loop_gains` takes a noise bandwidth; GNU Radio's bandwidth is that over (ζ + 1/4ζ).
    loop_gains(bw * (z + 0.25 / z))
}

/// Costas loop: removes the carrier's residual frequency and phase from a PSK signal at one sample
/// per symbol. BPSK locks with its points on the I axis, QPSK on the diagonals and 8PSK at odd
/// multiples of 22.5°.
pub struct Costas {
    order: u32,
    phase: f32,
    freq: f32,
    alpha: f32,
    beta: f32,
}

impl Costas {
    /// `order`: 2, 4 or 8 points; `loop_bw` in radians per symbol (GNU Radio's usual is 2π/100).
    pub fn new(order: u32, loop_bw: f32) -> Self {
        let (alpha, beta) = control_loop_gains(loop_bw);
        Self { order, phase: 0.0, freq: 0.0, alpha, beta }
    }

    /// The frequency it has locked to, radians per sample.
    pub fn freq(&self) -> f32 {
        self.freq
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        let sign = |v: f32| if v > 0.0 { 1.0 } else { -1.0 };
        for s in buf {
            *s *= Complex32::from_polar(1.0, -self.phase);
            let (i, q) = (s.re, s.im);
            let e = match self.order {
                2 => i * q,
                4 => sign(i) * q - sign(q) * i,
                _ => {
                    // 8PSK as two squashed QPSK constellations, K = √2 − 1.
                    let k = std::f32::consts::SQRT_2 - 1.0;
                    if i.abs() >= q.abs() { sign(i) * q - sign(q) * i * k } else { sign(i) * q * k - sign(q) * i }
                }
            }
            .clamp(-1.0, 1.0);
            self.freq = (self.freq + self.beta * e).clamp(-1.0, 1.0);
            self.phase = (self.phase + self.freq + self.alpha * e) % TAU;
        }
    }
}

/// Timing error detector of `SymbolSync`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ted {
    /// Two samples per symbol, works before the carrier is locked.
    Gardner,
    /// Decision-directed, one sample per symbol; best after the carrier is locked.
    MuellerMuller,
}

/// Symbol timing recovery: from `sps` samples per symbol to one sample per symbol, taken at the
/// symbol centres found by the timing error detector, with cubic interpolation and a second-order
/// loop that also tracks a clock up to 5 % off.
pub struct SymbolSync {
    ted: Ted,
    sps: f32,
    gains: (f32, f32),
    buf: Vec<Complex32>,
    /// Next interpolation instant, as an index into `buf`.
    t: f32,
    adj: f32,
    mid_next: bool,
    prev: Complex32,
    mid: Complex32,
}

impl SymbolSync {
    /// `loop_bw`: the loop's noise bandwidth per symbol (0.01 is a good start).
    pub fn new(sps: f32, ted: Ted, loop_bw: f32) -> Self {
        Self {
            ted,
            sps: sps.max(1.5),
            gains: loop_gains(loop_bw),
            buf: Vec::new(),
            t: 1.0,
            adj: 0.0,
            mid_next: false,
            prev: Complex32::default(),
            mid: Complex32::default(),
        }
    }

    /// Appends one sample per symbol to `out`.
    pub fn process(&mut self, x: &[Complex32], out: &mut Vec<Complex32>) {
        self.buf.extend_from_slice(x);
        let (kp, ki) = self.gains;
        let gardner = self.ted == Ted::Gardner;
        let d = |z: Complex32| Complex32::new(z.re.signum(), z.im.signum());
        while (self.t as usize) + 2 < self.buf.len() {
            let i = self.t as usize;
            let y = cubic(&self.buf[i - 1..i + 3], self.t - i as f32);
            let step = if gardner { (self.sps + self.adj) * 0.5 } else { self.sps + self.adj };
            if self.mid_next {
                self.mid = y;
                self.mid_next = false;
                self.t += step;
                continue;
            }
            let e = match self.ted {
                Ted::Gardner => ((self.prev - y) * self.mid.conj()).re,
                Ted::MuellerMuller => {
                    let (dp, dy) = (d(self.prev), d(y));
                    dp.re * y.re - dy.re * self.prev.re + dp.im * y.im - dy.im * self.prev.im
                }
            }
            .clamp(-1.0, 1.0);
            let lim = 0.05 * self.sps;
            self.adj = (self.adj + ki * e * self.sps).clamp(-lim, lim);
            self.t += step + kp * e * self.sps;
            self.prev = y;
            self.mid_next = gardner;
            out.push(y);
        }
        let drop = (self.t as usize).saturating_sub(1).min(self.buf.len());
        self.buf.drain(..drop);
        self.t -= drop as f32;
    }
}

/// Band-edge frequency-locked loop: pulls a PSK signal's centre to 0 Hz, before the matched filter
/// and long before a Costas loop could lock, by balancing the power in filters on its two band
/// edges.
pub struct FllBandEdge {
    /// Upper and lower band-edge taps, oldest sample first.
    upper: Vec<Complex32>,
    lower: Vec<Complex32>,
    /// The last `n` samples twice over, so the window ending at `pos` is one slice.
    hist: Vec<Complex32>,
    pos: usize,
    phase: f32,
    freq: f32,
    beta: f32,
    max: f32,
}

impl FllBandEdge {
    /// `sps` samples per symbol, `rolloff` of the pulse shape, `size` taps, `bw` loop bandwidth
    /// (per sample; GNU Radio's usual is 2π/1500).
    pub fn new(sps: f32, rolloff: f32, size: usize, bw: f32) -> Self {
        let (sps, size) = (sps.max(1.0), size.max(3));
        let sinc = |x: f32| if x == 0.0 { 1.0 } else { (std::f32::consts::PI * x).sin() / (std::f32::consts::PI * x) };
        let m = (size as f32 / sps).round();
        let bb: Vec<f32> = (0..size)
            .map(|i| {
                let p = rolloff * (-m + i as f32 * 2.0 / sps);
                sinc(p - 0.5) + sinc(p + 0.5)
            })
            .collect();
        let power: f32 = bb.iter().map(|t| t * t).sum();
        let n = (size - 1) as f32 / 2.0;
        // Impulse response h[k] (k = 0 newest) centred on +(1 + rolloff) / 2 symbol rates, stored
        // reversed so it lines up with the history window.
        let upper: Vec<Complex32> = (0..size)
            .rev()
            .map(|k| Complex32::from_polar(bb[k] / power, TAU * (1.0 + rolloff) * (k as f32 - n) / (2.0 * sps)))
            .collect();
        let lower = upper.iter().map(|t| t.conj()).collect();
        Self {
            upper,
            lower,
            hist: vec![Complex32::default(); 2 * size],
            pos: 0,
            phase: 0.0,
            freq: 0.0,
            beta: TAU * 4.0 * bw / sps,
            max: TAU * 2.0 / sps,
        }
    }

    /// The correction it applies, radians per sample (minus the signal's offset).
    pub fn freq(&self) -> f32 {
        self.freq
    }

    pub fn process(&mut self, buf: &mut [Complex32]) {
        let n = self.upper.len();
        let dot = |w: &[Complex32], t: &[Complex32]| w.iter().zip(t).map(|(a, b)| a * b).sum::<Complex32>();
        for s in buf {
            *s *= Complex32::from_polar(1.0, self.phase);
            self.hist[self.pos] = *s;
            self.hist[self.pos + n] = *s;
            self.pos = (self.pos + 1) % n;
            let w = &self.hist[self.pos..self.pos + n];
            let e = dot(w, &self.lower).norm_sqr() - dot(w, &self.upper).norm_sqr();
            self.freq = (self.freq + self.beta * e).clamp(-self.max, self.max);
            self.phase = (self.phase + self.freq) % TAU;
        }
    }
}

/// Polyphase clock sync (RustSDR's own, after harris and Rice's polyphase filter-bank timing
/// recovery): the RRC matched filter is split into `arms` sub-filters, each the filter at a delay
/// of `k / arms` sample, so matched filtering and the fractional delay are one dot product. The
/// timing error is Re(y* · dy), dy from the same arm of the filter's derivative: zero at the peak
/// of the matched filter's output, where the symbol is. One sample per symbol out.
pub struct PfbClockSync {
    /// `arms[k][j]` = h[j · arms + k], the prototype at time j + k / arms samples.
    arms: Vec<Vec<f32>>,
    diff: Vec<Vec<f32>>,
    sps: f32,
    gains: (f32, f32),
    buf: Vec<Complex32>,
    /// The next output instant as an index into `buf` (whole part: the newest sample it uses).
    t: f32,
    adj: f32,
}

impl PfbClockSync {
    /// `sps` samples per symbol, the RRC `rolloff`, `arms` sub-filters and the loop's noise
    /// bandwidth per symbol `loop_bw`.
    pub fn new(sps: f32, rolloff: f32, arms: usize, loop_bw: f32) -> Self {
        let (sps, arms) = (sps.max(1.5), arms.clamp(2, 256));
        let mut proto: Vec<f32> = crate::rrc_taps(sps * arms as f32, rolloff, 5.0).into_iter().map(|t| t * arms as f32).collect();
        proto.resize(proto.len().div_ceil(arms) * arms, 0.0);
        let at = |i: isize| if i < 0 { 0.0 } else { proto.get(i as usize).copied().unwrap_or(0.0) };
        // Central difference on the fine grid, per input sample.
        let deriv: Vec<f32> = (0..proto.len() as isize).map(|i| (at(i + 1) - at(i - 1)) * arms as f32 / 2.0).collect();
        let split = |h: &[f32]| (0..arms).map(|k| h.iter().skip(k).step_by(arms).copied().collect()).collect();
        let len = proto.len() / arms;
        Self { arms: split(&proto), diff: split(&deriv), sps, gains: loop_gains(loop_bw), buf: Vec::new(), t: len as f32, adj: 0.0 }
    }

    pub fn process(&mut self, x: &[Complex32], out: &mut Vec<Complex32>) {
        self.buf.extend_from_slice(x);
        let (kp, ki) = self.gains;
        let n = self.arms.len();
        let len = self.arms[0].len();
        let dot = |h: &[f32], i: usize| -> Complex32 { h.iter().enumerate().map(|(j, &t)| self.buf[i - j] * t).sum() };
        while (self.t as usize) < self.buf.len() {
            let i = self.t as usize;
            let k = (((self.t - i as f32) * n as f32) as usize).min(n - 1);
            let (y, dy) = (dot(&self.arms[k], i), dot(&self.diff[k], i));
            let e = (y.conj() * dy).re.clamp(-1.0, 1.0);
            let lim = 0.05 * self.sps;
            self.adj = (self.adj + ki * e * self.sps).clamp(-lim, lim);
            self.t += self.sps + self.adj + kp * e * self.sps;
            out.push(y);
        }
        let drop = (self.t as usize).saturating_sub(len).min(self.buf.len());
        self.buf.drain(..drop);
        self.t -= drop as f32;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Fir, rrc_taps};

    /// Seeded xorshift.
    pub fn rng(seed: u32) -> impl FnMut() -> u32 {
        let mut x = seed.max(1);
        move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        }
    }

    /// Random QPSK symbols (unit corners), RRC-shaped (roll-off 0.35) at `sps`, turned by `freq`
    /// cycles per sample and `phase`, with noise of this peak per component.
    pub fn qpsk(n: usize, sps: usize, freq: f32, phase: f32, noise: f32) -> (Vec<Complex32>, Vec<Complex32>) {
        let mut r = rng(11);
        let syms: Vec<Complex32> = (0..n)
            .map(|_| {
                let b = r();
                Complex32::new(if b & 1 == 0 { 1.0 } else { -1.0 }, if b & 2 == 0 { 1.0 } else { -1.0 }) * FRAC_1_SQRT_2
            })
            .collect();
        let mut x: Vec<Complex32> = syms.iter().flat_map(|&s| std::iter::once(s * sps as f32).chain(std::iter::repeat_n(Complex32::default(), sps - 1))).collect();
        Fir::new(rrc_taps(sps as f32, 0.35, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect()).process(&mut x);
        let mut nz = rng(5);
        let mut u = move || (nz() as f32 / u32::MAX as f32 - 0.5) * 2.0 * noise;
        for (i, s) in x.iter_mut().enumerate() {
            *s = *s * Complex32::from_polar(1.0, TAU * freq * i as f32 + phase) + Complex32::new(u(), u());
        }
        (syms, x)
    }

    /// Fraction of symbols in `got` (after `skip`) that match `want` shifted by any lag and any
    /// quarter turn.
    fn best_match(want: &[Complex32], got: &[Complex32], skip: usize) -> f32 {
        let hard = |z: Complex32| (z.re > 0.0, z.im > 0.0);
        let mut best = 0f32;
        for lag in 0..40 {
            for rot in 0..4 {
                let r = Complex32::from_polar(1.0, rot as f32 * TAU / 4.0);
                let pairs = got.iter().skip(skip).zip(want.iter().skip(skip.saturating_sub(lag)).take(got.len().saturating_sub(skip)));
                let (ok, n) = pairs.fold((0, 0), |(ok, n), (g, w)| (ok + usize::from(hard(g * r) == hard(*w)), n + 1));
                best = best.max(ok as f32 / n.max(1) as f32);
            }
        }
        best
    }

    #[test]
    fn costas_locks_bpsk_qpsk_and_8psk() {
        for order in [2u32, 4, 8] {
            let mut r = rng(3);
            let freq = 0.002; // radians per symbol
            let off = if order == 2 { 0.0 } else { std::f32::consts::PI / order as f32 };
            let mut x: Vec<Complex32> = (0..6000)
                .map(|i| {
                    let k = r() % order;
                    Complex32::from_polar(1.0, TAU * k as f32 / order as f32 + off + freq * i as f32 + 0.7)
                })
                .collect();
            let mut c = Costas::new(order, TAU / 100.0);
            c.process(&mut x);
            assert!((c.freq() - freq).abs() < 2e-4, "order {order}: {}", c.freq());
            // Locked: every point within 5 degrees of a constellation point.
            let step = TAU / order as f32;
            for s in &x[3000..] {
                let a = (s.arg() - off).rem_euclid(step);
                assert!(a.min(step - a) < 0.09, "order {order}: {a}");
            }
        }
    }

    #[test]
    fn symbol_sync_finds_the_symbol_centres() {
        for ted in [Ted::Gardner, Ted::MuellerMuller] {
            // 4.1 samples per symbol where 4 were asked for: the clock is 2.5 % off.
            let (syms, x) = qpsk(4000, 41, 0.0, 0.0, 0.05);
            let mut x10: Vec<Complex32> = x.iter().step_by(10).copied().collect();
            let mut rrc = Fir::new(rrc_taps(4.1, 0.35, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect());
            rrc.process(&mut x10);
            let mut s = SymbolSync::new(4.0, ted, 0.02);
            let mut out = Vec::new();
            for c in x10.chunks(333) {
                s.process(c, &mut out);
            }
            assert!((out.len() as f32 - 4000.0).abs() < 30.0, "{ted:?}: {}", out.len());
            let m = best_match(&syms, &out, 500);
            assert!(m > 0.99, "{ted:?}: {m}");
            // Eye open: every symbol well away from the axes.
            let p = out[500..].iter().map(|z| z.re.abs().min(z.im.abs())).fold(f32::MAX, f32::min);
            assert!(p > 0.25, "{ted:?}: {p}");
        }
    }

    /// The clock 2.5 % off and no matched filter in front: the polyphase sync gives the sent
    /// symbols with a small error vector.
    #[test]
    fn pfb_clock_sync_finds_the_symbol_centres() {
        let (syms, x) = qpsk(4000, 41, 0.0, 0.0, 0.05);
        let x10: Vec<Complex32> = x.iter().step_by(10).copied().collect();
        let mut s = PfbClockSync::new(4.0, 0.35, 32, 0.03);
        let mut out = Vec::new();
        for c in x10.chunks(333) {
            s.process(c, &mut out);
        }
        assert!((out.len() as f32 - 4000.0).abs() < 30.0, "{}", out.len());
        let m = best_match(&syms, &out, 500);
        assert!(m > 0.99, "{m}");
        // Error vector magnitude against the nearest corner, at unit RMS.
        let y = &out[500..];
        let rms = (y.iter().map(|z| z.norm_sqr()).sum::<f32>() / y.len() as f32).sqrt();
        let evm = (y.iter().map(|z| (z / rms - Complex32::new(z.re.signum(), z.im.signum()) * FRAC_1_SQRT_2).norm_sqr()).sum::<f32>() / y.len() as f32).sqrt();
        assert!(evm < 0.12, "EVM {evm}");
    }

    #[test]
    fn fll_band_edge_pulls_the_offset_out() {
        let sps = 4;
        let offset = 0.03; // cycles per sample
        let (_, mut x) = qpsk(5000, sps, offset, 0.0, 0.05);
        let mut f = FllBandEdge::new(sps as f32, 0.35, 45, TAU / 2000.0);
        let mut got = Vec::new();
        for c in x.chunks_mut(1000) {
            f.process(c);
            got.push(-f.freq() / TAU);
        }
        // Locked within 2000 samples; the mean after that is the offset.
        let got = got[2..].iter().sum::<f32>() / (got.len() - 2) as f32;
        assert!((got - offset).abs() < 3e-4, "{got}");
    }
}
