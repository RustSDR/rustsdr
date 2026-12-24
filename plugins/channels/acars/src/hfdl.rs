//! HFDL physical layer (ARINC 635, ICAO Annex 10 Vol III ch. 11): 1800 Bd M-PSK bursts on a
//! 1440 Hz audio subcarrier. The preamble (two 127-chip A sequences, then M1, a cyclic shift of
//! the M sequence that names the data rate and slot length, then nine 15-chip T segments) is
//! found by its repetition and a differential A correlation; timing and carrier come from a
//! coherent fit over A1/A2. Data is 30 symbols between T segments, BPSK/QPSK/8PSK Gray-coded,
//! with a per-symbol π scrambler. A symbol-spaced LMS equaliser trains on every T segment and a
//! decision-directed loop tracks the carrier. Then deinterleave, Viterbi (K=7, 133 output
//! first; 300 bit/s repeats every coded bit), bytes LSB first.
//!
//! Ported from xng `crates/xng-mode-hfdl/src/{demod,fec,modulate}.rs` (MIT OR Apache-2.0,
//! © Kevin Elliott and the xng contributors), onto our own Viterbi, FIR and mixer.

use num_complex::Complex32;
use sdr_dsp::viterbi::Viterbi;
use sdr_dsp::{Decimator, Fir, Nco};
use std::f32::consts::{PI, TAU};

pub const SYMBOL_RATE: f64 = 1_800.0;
/// The burst's centre above the SSB carrier (the dial frequency).
pub const SUBCARRIER_HZ: f64 = 1_440.0;
/// Working rate: about 6.7 samples per symbol.
const RATE: f64 = 12_000.0;
/// Viterbi taps (bit 0 = newest): 133 and 171 octal, 133 sent first.
const G1: u8 = 0x6D;
const G2: u8 = 0x4F;

const A_BITS: &[u8; 127] = b"0101101110111100011101000101011100000011110110011000100100111001111100100000100011010101001101101001010000101100001100101111111";
const M_BITS: &[u8; 127] = b"0111011011110100010110010111110001000000110011011000111001110101110000100110000010101011010010010100111100100011010100001111111";
const T_BITS: &[u8; 15] = b"000100110101111";

/// The chips of a sequence as 0/1.
fn chips(s: &[u8]) -> Vec<u8> {
    s.iter().map(|b| b - b'0').collect()
}

/// One burst format, in M1-shift order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    pub m1_shift: usize,
    pub bps: u32,
    /// Bits per symbol: 1 BPSK, 2 QPSK, 3 8PSK.
    pub bits: u32,
    /// 300 bit/s sends every coded bit twice.
    pub repeat: bool,
    pub double_slot: bool,
}

pub const SETTINGS: [Setting; 8] = [
    Setting { m1_shift: 72, bps: 300, bits: 1, repeat: true, double_slot: false },
    Setting { m1_shift: 82, bps: 600, bits: 1, repeat: false, double_slot: false },
    Setting { m1_shift: 113, bps: 1200, bits: 2, repeat: false, double_slot: false },
    Setting { m1_shift: 123, bps: 1800, bits: 3, repeat: false, double_slot: false },
    Setting { m1_shift: 61, bps: 300, bits: 1, repeat: true, double_slot: true },
    Setting { m1_shift: 103, bps: 600, bits: 1, repeat: false, double_slot: true },
    Setting { m1_shift: 93, bps: 1200, bits: 2, repeat: false, double_slot: true },
    Setting { m1_shift: 9, bps: 1800, bits: 3, repeat: false, double_slot: true },
];

impl Setting {
    fn segments(&self) -> usize {
        if self.double_slot { 168 } else { 72 }
    }
    /// Coded chips on the air.
    fn chips(&self) -> usize {
        self.segments() * 30 * self.bits as usize
    }
    pub fn payload_bits(&self) -> usize {
        self.chips() / if self.repeat { 4 } else { 2 }
    }
    fn cols(&self) -> usize {
        self.chips() / 40
    }
}

/// Interleaver: chips are written down 40-row columns with a column shift and read rows 9 apart.
fn interleaver(s: &Setting) -> (Vec<usize>, Vec<usize>) {
    let (n, cols) = (s.chips(), s.cols());
    let shift = if s.double_slot { 23 } else { 17 };
    let (mut push, mut pop) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let (mut row, mut col) = (0, 0);
    for _ in 0..n {
        push.push(row * cols + col);
        row += 1;
        if row == 40 {
            row = 0;
            col = (col + 1) % cols;
        }
        col = (col + cols - shift % cols) % cols;
    }
    let (mut row, mut col) = (0, 0);
    for _ in 0..n {
        pop.push(row * cols + col);
        row = (row + 9) % 40;
        if row == 0 {
            col = (col + 1) % cols;
        }
    }
    (push, pop)
}

fn deinterleave(soft: &[f32], s: &Setting) -> Vec<f32> {
    let (push, pop) = interleaver(s);
    let mut t = vec![0.0; soft.len()];
    for (k, &p) in push.iter().enumerate() {
        t[p] = soft[k];
    }
    pop.iter().map(|&p| t[p]).collect()
}

/// Per-data-symbol π flips: the 15-stage LFSR (x^15 + x + 1, the VDL2 start state), restarted
/// every 120 symbols.
fn scrambler(n: usize) -> Vec<bool> {
    let mut out = Vec::with_capacity(n);
    let mut state = 0u16;
    while out.len() < n {
        if out.len() % 120 == 0 {
            state = 0b100_1101_0100_1011; // stages 0..14 = 1,1,0,1,0,0,1,0,1,0,1,1,0,0,1
        }
        let b = (state ^ (state >> 14)) & 1;
        state = ((state << 1) & 0x7FFF) | b;
        out.push(b == 1);
    }
    out
}

/// Thresholds, tuned on off-air captures (see the xng notes this is ported from).
const CORR_A1: f32 = 0.25;
const M1_GATE: f32 = 0.2;
const M1_WEAK: f32 = 0.15;
const T_GATE: f32 = 0.10;
const REP_GATE: f64 = 0.15;
const HUNT_DEC: u64 = 4;
const EQ_TAPS: usize = 5;
const EQ_MU: f32 = 0.06;
const CARR_KP: f32 = 0.04;
const CARR_KF: f32 = 0.0005;
/// How far (symbols) the coherent preamble search reaches from where the hunt stopped.
const REACH: f64 = 64.0;
const PREAMBLE_SYMS: usize = 127 + 127 + 127 + 15 + 135;

/// Sign of the product of A chips j−1 and j (+1 same, −1 change).
fn a_diff_sign() -> [f32; 127] {
    let mut out = [0.0; 127];
    for j in 1..127 {
        out[j] = if A_BITS[j] != A_BITS[j - 1] { -1.0 } else { 1.0 };
    }
    out
}

/// One decoded burst.
pub struct Burst {
    pub bps: u32,
    pub payload: Vec<u8>,
    /// Carrier offset from the nominal subcarrier, Hz.
    pub freq_hz: f32,
}

/// Symbol-spaced LMS equaliser, identity start.
struct Lms {
    w: Vec<Complex32>,
    x: Vec<Complex32>,
    pos: usize,
}

impl Lms {
    fn new() -> Self {
        let mut w = vec![Complex32::default(); EQ_TAPS];
        w[EQ_TAPS / 2] = Complex32::new(1.0, 0.0);
        Self { w, x: vec![Complex32::default(); EQ_TAPS], pos: 0 }
    }
    fn push(&mut self, s: Complex32) {
        self.pos = (self.pos + 1) % EQ_TAPS;
        self.x[self.pos] = s;
    }
    fn tap(&self, k: usize) -> Complex32 {
        self.x[(self.pos + EQ_TAPS - k) % EQ_TAPS]
    }
    fn exec(&self) -> Complex32 {
        (0..EQ_TAPS).map(|k| self.w[k] * self.tap(k)).sum()
    }
    fn step(&mut self, d: Complex32, y: Complex32) {
        let energy = self.x.iter().map(|v| v.norm_sqr()).sum::<f32>().max(1e-9);
        let g = (d - y) * (EQ_MU / energy);
        for k in 0..EQ_TAPS {
            let x = self.tap(k);
            self.w[k] += g * x.conj();
        }
    }
}

/// Normalised repetition |Σ x[i]·x*[i+lag]| / √(E1·E2) over a window of `lag` samples, slid
/// one sample at a time: the A sequence repeats after 127 symbols whatever the carrier.
struct RepGate {
    lag: usize,
    at: Option<u64>,
    r: (f64, f64),
    e1: f64,
    e2: f64,
    steps: u32,
}

impl RepGate {
    fn new(lag: usize) -> Self {
        Self { lag, at: None, r: (0.0, 0.0), e1: 0.0, e2: 0.0, steps: 0 }
    }

    fn metric(&mut self, buf: &[Complex32], start: u64, n: u64) -> Option<f64> {
        let l = self.lag;
        let rel = n.checked_sub(start)? as usize;
        if rel + 2 * l >= buf.len() {
            return None;
        }
        let term = |i: usize| {
            let (a, b) = (buf[i], buf[i + l]);
            let p = a * b.conj();
            (p.re as f64, p.im as f64, a.norm_sqr() as f64, b.norm_sqr() as f64)
        };
        match self.at {
            Some(m) if m + 1 == n && self.steps < 8192 && rel >= 1 => {
                let (ar, ai, a1, a2) = term(rel - 1);
                let (br, bi, b1, b2) = term(rel - 1 + l);
                self.r.0 += br - ar;
                self.r.1 += bi - ai;
                self.e1 += b1 - a1;
                self.e2 += b2 - a2;
                self.steps += 1;
            }
            Some(m) if m == n => {}
            _ => {
                (self.r, self.e1, self.e2, self.steps) = ((0.0, 0.0), 0.0, 0.0, 0);
                for i in rel..rel + l {
                    let (pr, pi, a1, a2) = term(i);
                    self.r.0 += pr;
                    self.r.1 += pi;
                    self.e1 += a1;
                    self.e2 += a2;
                }
            }
        }
        self.at = Some(n);
        let den = (self.e1.max(0.0) * self.e2.max(0.0)).sqrt();
        Some(if den <= 1e-30 { 0.0 } else { (self.r.0 * self.r.0 + self.r.1 * self.r.1).sqrt() / den })
    }
}

enum State {
    Hunt,
    /// A1 starts here (absolute sample position), with this carrier rotation per symbol.
    Collect { a1: f64, theta: f32, setting: Option<Setting> },
}

/// The burst demodulator on 12 kS/s complex baseband with the subcarrier at 0 Hz.
struct Demod {
    sps: f64,
    buf: Vec<Complex32>,
    start: f64,
    cursor: f64,
    state: State,
    rep: RepGate,
    /// Half the lag: a steady tone repeats at every lag, the A sequence only at 127 symbols.
    rep_half: RepGate,
    a_diff: [f32; 127],
}

impl Demod {
    fn new(rate: f64) -> Self {
        let sps = rate / SYMBOL_RATE;
        Self {
            sps,
            buf: Vec::new(),
            start: 0.0,
            cursor: 0.0,
            state: State::Hunt,
            rep: RepGate::new((127.0 * sps).round() as usize),
            rep_half: RepGate::new((63.0 * sps).round() as usize),
            a_diff: a_diff_sign(),
        }
    }

    /// Linear interpolation at an absolute position.
    fn sample(&self, pos: f64) -> Option<Complex32> {
        let rel = pos - self.start;
        if rel < 0.0 {
            return None;
        }
        let i = rel as usize;
        if i + 1 >= self.buf.len() {
            return None;
        }
        let f = (rel - i as f64) as f32;
        Some(self.buf[i] + (self.buf[i + 1] - self.buf[i]) * f)
    }

    /// Differential A correlation from `pos`: (metric 0..1, rotation per symbol).
    fn a_diff(&self, pos: f64) -> Option<(f32, f32)> {
        let rel0 = pos - self.start;
        if rel0 < 0.0 || (rel0 + 126.0 * self.sps) as usize + 1 >= self.buf.len() {
            return None;
        }
        let at = |t: f64| {
            let i = t as usize;
            let a = self.buf[i];
            a + (self.buf[i + 1] - a) * (t - i as f64) as f32
        };
        let (mut corr, mut norm) = (Complex32::default(), 0.0f32);
        let mut prev = at(rel0);
        for j in 1..127 {
            let s = at(rel0 + j as f64 * self.sps);
            let d = s * prev.conj();
            prev = s;
            corr += d * self.a_diff[j];
            norm += d.norm();
        }
        (norm >= 1e-9).then(|| (corr.norm() / norm, corr.arg()))
    }

    /// Coherent correlation with a ±1 sequence at `theta` rad/symbol, and its magnitude
    /// normalised by the window energy (0..1).
    fn coherent(&self, pos: f64, bits: &[u8], theta: f32) -> Option<(Complex32, f32)> {
        let (mut corr, mut energy) = (Complex32::default(), 0.0f32);
        for (j, &b) in bits.iter().enumerate() {
            let s = self.sample(pos + j as f64 * self.sps)?;
            energy += s.norm_sqr();
            let d = s * Complex32::from_polar(1.0, -theta * j as f32);
            corr += if b == 1 { -d } else { d };
        }
        Some((corr, corr.norm() / (energy * bits.len() as f32).sqrt().max(1e-12)))
    }

    /// Timing and carrier from the phases of the 127 A1 chips: a weighted straight-line fit over
    /// a quarter-sample grid, the best fit wins.
    fn a1_fit(&self, pos: f64, theta0: f32) -> Option<(f64, f32)> {
        let a = chips(A_BITS);
        let mut best: Option<(f32, f64, f32)> = None;
        let half = (0.6 * self.sps).max(4.0);
        let mut t = -half;
        while t <= half {
            let cand = pos + t;
            t += 0.25;
            if cand < self.start {
                continue;
            }
            let (mut r, mut w) = ([0.0f32; 127], [0.0f32; 127]);
            let mut prev = 0.0f32;
            for k in 0..127 {
                let s = self.sample(cand + k as f64 * self.sps)?;
                let sign = if a[k] == 1 { -1.0 } else { 1.0 };
                let mut ph = (s * Complex32::from_polar(sign, -theta0 * k as f32)).arg();
                ph -= TAU * ((ph - prev) / TAU).round();
                prev = ph;
                (r[k], w[k]) = (ph, s.norm_sqr());
            }
            let sw: f32 = w.iter().sum();
            if sw < 1e-12 {
                continue;
            }
            let kbar = w.iter().enumerate().map(|(k, &wk)| wk * k as f32).sum::<f32>() / sw;
            let rbar = w.iter().zip(&r).map(|(&wk, &rk)| wk * rk).sum::<f32>() / sw;
            let (mut num, mut den) = (0.0f32, 0.0f32);
            for k in 0..127 {
                let dk = k as f32 - kbar;
                num += w[k] * dk * (r[k] - rbar);
                den += w[k] * dk * dk;
            }
            if den < 1e-12 {
                continue;
            }
            let b = num / den;
            let a0 = rbar - b * kbar;
            let cost = (0..127).map(|k| w[k] * (r[k] - a0 - b * k as f32).powi(2)).sum::<f32>() / sw;
            if best.is_none_or(|(c, _, _)| cost < c) {
                best = Some((cost, cand, theta0 + b));
            }
        }
        best.map(|(_, p, th)| (p, th))
    }

    /// Joint A1+A2 coherent search (254 symbols) over ±`REACH` symbols and ±0.26 rad/symbol.
    fn coarse_refine(&self, pos: f64, theta0: f32) -> (f64, f32) {
        let a = chips(A_BITS);
        let score = |z: &[Complex32; 254], th: f32| {
            let step = Complex32::from_polar(1.0, -th);
            let mut ph = Complex32::new(1.0, 0.0);
            let mut acc = Complex32::default();
            for v in z {
                acc += v * ph;
                ph *= step;
            }
            acc.norm()
        };
        let fill = |z: &mut [Complex32; 254], p: f64| {
            for (j, zj) in z.iter_mut().enumerate() {
                let Some(v) = self.sample(p + j as f64 * self.sps) else { return false };
                *zj = if a[j % 127] == 1 { -v } else { v };
            }
            true
        };
        let mut z = [Complex32::default(); 254];
        // A weak burst's differential timing and carrier can both be far off: search them together
        // in half-symbol steps, then to the sample.
        let search = |z: &mut [Complex32; 254], best: &mut (f32, f64, f32), p: f64, ths: &mut dyn Iterator<Item = f32>| {
            if fill(z, p) {
                for th in ths {
                    let v = score(z, th);
                    if v > best.0 {
                        *best = (v, p, th);
                    }
                }
            }
        };
        let mut best = (0.0f32, pos, theta0);
        let steps = 2 * REACH as i32;
        for i in -steps..=steps {
            search(&mut z, &mut best, pos + i as f64 * self.sps / 2.0, &mut (-26..=26).map(|k| k as f32 * 0.01));
        }
        let (_, p0, th0) = best;
        let reach = (self.sps / 2.0).ceil() as i32;
        for i in -reach..=reach {
            search(&mut z, &mut best, p0 + i as f64, &mut (-2..=2).map(|k| th0 + k as f32 * 0.005));
        }
        (best.1, best.2)
    }

    /// Where the A1/A2 repetition peaks in `[pos, pos + win]`.
    fn rep_peak(&self, pos: f64, win: usize) -> Option<f64> {
        let l = self.rep.lag;
        let rel0 = pos - self.start;
        if rel0 < 0.0 || rel0 as usize + win + 2 * l + 1 >= self.buf.len() {
            return None;
        }
        let rel0 = rel0 as usize;
        let b = &self.buf;
        let term = |i: usize| {
            let p = b[i] * b[i + l].conj();
            (p.re as f64, p.im as f64, b[i].norm_sqr() as f64, b[i + l].norm_sqr() as f64)
        };
        let (mut rr, mut ri, mut e1, mut e2) = (0.0, 0.0, 0.0, 0.0);
        for i in rel0..rel0 + l {
            let t = term(i);
            (rr, ri, e1, e2) = (rr + t.0, ri + t.1, e1 + t.2, e2 + t.3);
        }
        let mut best = (-1.0f64, 0usize);
        for k in 0..=win {
            if k > 0 {
                let (o, n) = (term(rel0 + k - 1), term(rel0 + k - 1 + l));
                (rr, ri, e1, e2) = (rr + n.0 - o.0, ri + n.1 - o.1, e1 + n.2 - o.2, e2 + n.3 - o.3);
            }
            let den = e1.max(0.0) * e2.max(0.0);
            if den > 1e-30 && (rr * rr + ri * ri) / den > best.0 {
                best = ((rr * rr + ri * ri) / den, k);
            }
        }
        Some(pos + best.1 as f64)
    }

    /// Looks for the next preamble: (A1 start, carrier rotation per symbol).
    fn hunt(&mut self) -> Option<(f64, f32)> {
        let span = (2 * self.rep.lag) as f64 + 2.0 * self.sps;
        let end = self.start + self.buf.len() as f64 - span - 2.0;
        while self.cursor < end {
            let pos = self.cursor;
            self.cursor += 1.0;
            let (n, start) = (pos.max(0.0) as u64, self.start as u64);
            let rep = self.rep.metric(&self.buf, start, n);
            let half = self.rep_half.metric(&self.buf, start, n).unwrap_or(0.0);
            if !rep.is_some_and(|m| m >= REP_GATE && m >= half) || !n.is_multiple_of(HUNT_DEC) {
                continue;
            }
            let Some((metric, theta)) = self.a_diff(pos) else { continue };
            if metric <= CORR_A1 {
                continue;
            }
            // The first crossing is rarely the start: take the highest peak over the next
            // ~120 symbols, searched around where the repetition peaks.
            let win = (120.0 * self.sps).round() as usize;
            let Some(peak) = self.rep_peak(pos, win) else {
                self.cursor = pos;
                return None;
            };
            let mut best = (metric, pos);
            let mut k = -96.0;
            while k <= 96.0 {
                let c = peak + k;
                k += 3.0;
                if c >= pos
                    && let Some((m, _)) = self.a_diff(c)
                    && m > best.0
                {
                    best = (m, c);
                }
            }
            let coarse = best.1;
            for d in [-2.0, -1.0, 1.0, 2.0] {
                if let Some((m, _)) = self.a_diff(coarse + d)
                    && m > best.0
                {
                    best = (m, coarse + d);
                }
            }
            self.cursor = self.cursor.max(pos + win as f64).max(best.1 + 1.0);
            // The peak may be A2 when A1 faded: step back one sequence.
            let lag = 127.0 * self.sps;
            if best.1 - lag >= self.start
                && let Some((m, _)) = self.a_diff(best.1 - lag)
                && m > 0.7 * best.0
                && m > CORR_A1
            {
                best = (m, best.1 - lag);
            }
            let centre = best.1;
            for k in [-0.5, 0.5] {
                if let Some((m, _)) = self.a_diff(centre + k)
                    && m > best.0
                {
                    best = (m, centre + k);
                }
            }
            let theta = self.a_diff(best.1).map_or(theta, |(_, t)| t);
            return Some(self.a1_fit(best.1, theta).unwrap_or((best.1, theta)));
        }
        None
    }

    /// Demodulates and decodes the whole burst.
    fn finish(&self, a1: f64, theta0: f32, s: Setting) -> Option<Burst> {
        let (a, t, m) = (chips(A_BITS), chips(T_BITS), chips(M_BITS));
        // Carrier from the A1/A2 phases, the π ambiguity from the correlation's sign. On a weak
        // burst that step can alias, so it is kept only when M1 correlates better with it.
        let m1: Vec<u8> = (0..127).map(|j| m[(s.m1_shift + j) % 127]).collect();
        let m1_at = |th: f32| self.coherent(a1 + 254.0 * self.sps, &m1, th).map(|(_, q)| q);
        let (c1, _) = self.coherent(a1, &a, theta0)?;
        let (c2, _) = self.coherent(a1 + 127.0 * self.sps, &a, theta0)?;
        let fine = theta0 + (c2 * c1.conj()).arg() / 127.0;
        let (q_fine, q0) = (m1_at(fine)?, m1_at(theta0)?);
        let theta = if q_fine >= q0 { fine } else { theta0 };
        if q_fine.max(q0) < 0.2 {
            return None;
        }
        let (c1, _) = self.coherent(a1, &a, theta)?;
        let flip = if c1.re < 0.0 { -1.0 } else { 1.0 };
        let phase = (c1 * flip).arg();
        let amp = (c1.norm() / 127.0).max(1e-9);
        let derot = |p: f64, extra: f32| {
            let rel = ((p - a1) / self.sps) as f32;
            self.sample(p).map(|y| y * Complex32::from_polar(flip / amp, -theta * rel - phase - extra))
        };
        let mut eq = Lms::new();
        let (mut carr_ph, mut carr_fr) = (0.0f32, 0.0f32);
        let mut tap = a1 + (127.0 * 3.0 + 15.0) * self.sps - (EQ_TAPS / 2) as f64 * self.sps;
        for _ in 0..EQ_TAPS {
            eq.push(derot(tap, 0.0)?);
            tap += self.sps;
        }
        let step = TAU / (1u32 << s.bits) as f32;
        // One symbol: train on a known T chip or slice data, update the carrier loop.
        let mut symbol = |eq: &mut Lms, train: Option<u8>| {
            let y = eq.exec();
            let perr = match train {
                Some(bit) => {
                    let d = Complex32::new(if bit == 1 { -1.0 } else { 1.0 }, 0.0);
                    eq.step(d, y);
                    (y * d).arg()
                }
                None => {
                    let ang = y.arg();
                    ang - (ang / step).round() * step
                }
            };
            carr_fr += CARR_KF * perr;
            carr_ph += carr_fr + CARR_KP * perr;
            eq.push(derot(tap, carr_ph)?);
            tap += self.sps;
            Some(y)
        };
        for _ in 0..9 {
            for &b in &t {
                symbol(&mut eq, Some(b))?;
            }
        }
        let flips = scrambler(s.segments() * 30);
        let levels = 1u32 << s.bits;
        let mut soft = Vec::with_capacity(s.chips());
        for seg in 0..s.segments() {
            for k in 0..30 {
                let y = symbol(&mut eq, None)?;
                let y = if flips[seg * 30 + k] { -y } else { y };
                for bit in 0..s.bits {
                    soft.push(gray_soft(y, levels, bit));
                }
            }
            for &b in &t {
                symbol(&mut eq, Some(b))?;
            }
        }
        let d = deinterleave(&soft, &s);
        let coded: Vec<f32> = if s.repeat { d.as_chunks::<2>().0.iter().map(|p| (p[0] + p[1]) / 2.0).collect() } else { d };
        let mut v = Viterbi::starting_at(G1, G2, 0);
        for p in coded.as_chunks::<2>().0 {
            v.push(p[0], p[1]);
        }
        let mt = v.metric();
        let best = (0..64).max_by(|&i, &j| mt[i].total_cmp(&mt[j])).unwrap_or(0);
        let mut bits = Vec::new();
        v.traceback(best, 0, &mut bits);
        let payload = bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |b, (i, &v)| b | (v << i))).collect();
        let freq_hz = ((theta + carr_fr) as f64 * SYMBOL_RATE / std::f64::consts::TAU) as f32;
        Some(Burst { bps: s.bps, payload, freq_hz })
    }

    fn process(&mut self, input: &[Complex32]) -> Vec<Burst> {
        self.buf.extend_from_slice(input);
        let mut out = Vec::new();
        loop {
            match std::mem::replace(&mut self.state, State::Hunt) {
                State::Hunt => match self.hunt() {
                    Some((a1, theta)) => self.state = State::Collect { a1, theta, setting: None },
                    None => break,
                },
                State::Collect { mut a1, mut theta, mut setting } => {
                    if setting.is_none() {
                        if self.sample(a1 + (PREAMBLE_SYMS as f64 + REACH + 4.0) * self.sps).is_none() {
                            self.state = State::Collect { a1, theta, setting };
                            break;
                        }
                        (a1, theta) = self.coarse_refine(a1, theta);
                        // The M1 shift names the rate and slot; the 135 preamble T chips confirm
                        // a weak match.
                        let m = chips(M_BITS);
                        let best = SETTINGS
                            .iter()
                            .filter_map(|s| {
                                let bits: Vec<u8> = (0..127).map(|j| m[(s.m1_shift + j) % 127]).collect();
                                self.coherent(a1 + 254.0 * self.sps, &bits, theta).map(|(_, q)| (q, *s))
                            })
                            .max_by(|a, b| a.0.total_cmp(&b.0));
                        let t: Vec<u8> = (0..135).map(|j| T_BITS[j % 15] - b'0').collect();
                        let t_ok = self.coherent(a1 + 396.0 * self.sps, &t, theta).map_or(0.0, |(_, q)| q);
                        match best {
                            Some((q, s)) if q > M1_GATE || (q > M1_WEAK && t_ok > T_GATE) => setting = Some(s),
                            _ => {
                                self.cursor = self.cursor.max(a1 + 64.0);
                                continue;
                            }
                        }
                    }
                    let s = setting.unwrap_or(SETTINGS[0]);
                    let end = a1 + ((PREAMBLE_SYMS + s.segments() * 45) as f64 + 6.0) * self.sps;
                    if self.sample(end).is_none() {
                        self.state = State::Collect { a1, theta, setting };
                        break;
                    }
                    // A burst that fails its checks is retried at small timing and carrier steps;
                    // one with a good header but a bad LPDU keeps looking for a try where all pass.
                    use crate::hfdl_pdu::{frame_ok, frame_whole};
                    let mut fin = self.finish(a1, theta, s);
                    if !fin.as_ref().is_some_and(|b| frame_whole(&b.payload)) {
                        'rescue: for dt in [-1.0, -0.5, 0.5, 1.0] {
                            for dth in [0.0, -0.007, 0.007, -0.017, 0.017] {
                                let Some(b) = self.finish(a1 + dt, theta + dth, s) else { continue };
                                let whole = frame_whole(&b.payload);
                                if whole || (frame_ok(&b.payload) && !fin.as_ref().is_some_and(|f| frame_ok(&f.payload))) {
                                    fin = Some(b);
                                }
                                if whole {
                                    break 'rescue;
                                }
                            }
                        }
                    }
                    let ok = fin.as_ref().is_some_and(|b| frame_ok(&b.payload));
                    out.extend(fin.filter(|_| ok));
                    // Skip the burst only when it decoded: a false lock must not hide a real one.
                    self.cursor = if ok { end } else { self.cursor.max(a1 + 64.0) };
                }
            }
        }
        let active = match &self.state {
            State::Collect { a1, .. } => *a1 - REACH * self.sps,
            State::Hunt => self.cursor,
        } - 4.0 * self.sps;
        let drop = (active - self.start).max(0.0) as usize;
        if drop > 0 && drop <= self.buf.len() {
            self.buf.drain(..drop);
            self.start += drop as f64;
        }
        out
    }
}

/// Soft value of bit `bit` (MSB first) of a Gray M-PSK symbol: the difference of the squared
/// distances to the nearest 0- and 1-labelled points, clamped to ±3.
fn gray_soft(y: Complex32, m: u32, bit: u32) -> f32 {
    let nbits = m.trailing_zeros();
    let (mut d0, mut d1) = (f32::MAX, f32::MAX);
    for n in 0..m {
        let label = n ^ (n >> 1);
        let d = (y - Complex32::from_polar(1.0, TAU * n as f32 / m as f32)).norm_sqr();
        if (label >> (nbits - 1 - bit)) & 1 == 1 {
            d1 = d1.min(d);
        } else {
            d0 = d0.min(d);
        }
    }
    ((d0 - d1) / 4.0).clamp(-3.0, 3.0)
}

/// Channel IQ (centred on the dial frequency) to decoded bursts.
pub struct Receiver {
    dec: Decimator,
    nco: Nco,
    fir: Fir,
    demod: Demod,
    buf: Vec<Complex32>,
}

impl Receiver {
    pub fn new(input_rate: f64) -> Self {
        let factor = ((input_rate / RATE).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Self {
            dec: Decimator::new(factor),
            nco: Nco::new(SUBCARRIER_HZ, rate),
            fir: Fir::lowpass(51, 1_700.0 / rate),
            demod: Demod::new(rate),
            buf: Vec::new(),
        }
    }

    pub fn process(&mut self, iq: &[Complex32]) -> Vec<Burst> {
        self.buf.clear();
        self.dec.process(iq, &mut self.buf);
        self.nco.mix(&mut self.buf);
        self.fir.process(&mut self.buf);
        self.demod.process(&self.buf)
    }
}

/// The burst carrying `payload` at `s`, as complex baseband at `rate` with the subcarrier at
/// `freq_hz` (1440 Hz for a receiver tuned to the dial frequency). For tests and the demo.
pub fn modulate(payload: &[u8], s: &Setting, rate: f64, freq_hz: f64) -> Vec<Complex32> {
    let mut bits: Vec<u8> = payload.iter().flat_map(|&b| (0..8).map(move |i| (b >> i) & 1)).collect();
    bits.resize(s.payload_bits(), 0);
    let mut sr = 0u8;
    let mut coded: Vec<u8> = bits
        .iter()
        .flat_map(|&b| {
            sr = ((sr << 1) | b) & 0x7F;
            [(sr & G1).count_ones() as u8 & 1, (sr & G2).count_ones() as u8 & 1]
        })
        .collect();
    if s.repeat {
        coded = coded.iter().flat_map(|&c| [c, c]).collect();
    }
    let (push, pop) = interleaver(s);
    let mut table = vec![0u8; coded.len()];
    for (k, &p) in pop.iter().enumerate() {
        table[p] = coded[k];
    }
    let air: Vec<u8> = push.iter().map(|&p| table[p]).collect();
    let bpsk = |b: &u8| if *b == b'1' { PI } else { 0.0 };
    let mut sym: Vec<f32> = vec![0.0; 448];
    sym.extend(A_BITS.iter().chain(A_BITS).map(bpsk));
    sym.extend((0..142).map(|j| bpsk(&M_BITS[(s.m1_shift + j) % 127])));
    for _ in 0..9 {
        sym.extend(T_BITS.iter().map(bpsk));
    }
    let flips = scrambler(s.segments() * 30);
    let mut chip = air.iter();
    for seg in 0..s.segments() {
        for k in 0..30 {
            let label = (0..s.bits).fold(0u32, |l, _| (l << 1) | *chip.next().unwrap_or(&0) as u32);
            let pos = label ^ (label >> 1) ^ (label >> 2);
            sym.push(TAU * pos as f32 / (1 << s.bits) as f32 + if flips[seg * 30 + k] { PI } else { 0.0 });
        }
        sym.extend(T_BITS.iter().map(bpsk));
    }
    let sps = rate / SYMBOL_RATE;
    (0..(sym.len() as f64 * sps) as usize)
        .map(|k| Complex32::from_polar(1.0, sym[(k as f64 / sps) as usize] + (std::f64::consts::TAU * freq_hz * k as f64 / rate) as f32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaver_is_a_permutation_and_scrambler_repeats() {
        for s in &SETTINGS {
            let (push, pop) = interleaver(s);
            for mut idx in [push, pop] {
                idx.sort_unstable();
                assert!(idx.iter().enumerate().all(|(i, &v)| i == v), "{s:?}");
            }
        }
        let f = scrambler(240);
        assert_eq!(f[..120], f[120..]);
        // The VDL2 keystream from the same start state.
        let head: String = f[..24].iter().map(|&b| if b { '1' } else { '0' }).collect();
        assert_eq!(head, "000100110001101111000100");
    }
}
