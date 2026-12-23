//! Full DVB-T receiver at the elementary rate, started from a [`Finding`] (mode, guard, timing,
//! frequency offset and frame position from the TPS): per symbol FFT → common phase from the
//! continual pilots → channel estimate from scattered and continual pilots → equalised soft
//! demapping → symbol and bit de-interleaving → Viterbi → byte sync → outer de-interleaver →
//! RS(204,188) → energy-dispersal removal → 188-byte TS packets.

use crate::fec::{self, Dispersal, Forney, Viterbi};
use crate::finder::Finding;
use crate::inner;
use crate::ofdm::{CodeRate, Constellation, Guard, Layout, Mode};
use num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;


#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub packets: u64,
    /// Packets RS could not correct.
    pub errors: u64,
    /// Bytes RS corrected.
    pub corrected: u64,
    pub mer_db: f64,
    pub offset_hz: f64,
    pub locked: bool,
}

pub struct Rx {
    mode: Mode,
    cst: Constellation,
    layout: Layout,
    perm: Vec<usize>,
    fft: Arc<dyn Fft<f32>>,
    fs: f64,
    nu: usize,
    ng: usize,
    /// Corrected samples; `buf[0]` is absolute sample `base`.
    buf: Vec<Complex32>,
    base: usize,
    /// Absolute index of the next symbol's guard-interval start.
    pos: usize,
    /// Symbol within the frame.
    l: usize,
    // Frequency correction.
    offset_hz: f64,
    /// The correction's phase at absolute sample `nco_at` (it is applied per window, so a new
    /// offset acts from the next symbol on, however much input is buffered).
    nco_phase: f64,
    nco_at: usize,
    dc: Complex32,
    // Channel estimate at every carrier (held pilots, interpolated).
    h: Vec<Complex32>,
    warm: usize,
    /// FFT window position error in samples (fractional part; whole samples move the window),
    /// and its change per symbol (sample-clock error), from the continual pilots' phase slope.
    tau: f64,
    dtau: f64,
    mer: (f64, f64),
    // FEC.
    vit: Viterbi,
    bits: Vec<u8>,
    /// Byte sync: (bit offset into `bits`, bytes since the last sync position).
    sync: Option<usize>,
    misses: usize,
    deint: Forney,
    pkt: Vec<u8>,
    /// Packets out of the de-interleaver since sync (the first 11 are its start-up fill).
    since_sync: usize,
    disp: Dispersal,
    pub stats: Stats,
    /// The equalised data cells (one in 8), kept for a probe while it is open.
    pub cells: Option<Vec<Complex32>>,
    /// A symbol's samples, then its spectrum; its carriers in order (kept between symbols).
    y: Vec<Complex32>,
    yk: Vec<Complex32>,
}

/// e^{i(a + b·n)} for n = 0, 1, …: a phasor turned by `b` each step (in f64, so it does not drift
/// over a symbol), instead of a sine and cosine per sample or carrier.
fn phasors(a: f64, b: f64) -> impl Iterator<Item = Complex32> {
    let turn = Complex64::from_polar(1.0, b);
    std::iter::successors(Some(Complex64::from_polar(1.0, a)), move |p| Some(p * turn)).map(|p| Complex32::new(p.re as f32, p.im as f32))
}

impl Rx {
    /// A receiver for the DVB-T signal `f` describes, found in `block` (already at `fs`, the
    /// elementary rate). `None` unless the TPS and frame position were read.
    pub fn new(f: &Finding, fs: f64) -> Option<Self> {
        let t = f.tps?;
        let frame_start = f.frame_start?;
        let mode = Mode::from_tps(t.mode)?;
        if t.hierarchy != 0 {
            // shortcut: hierarchical (two-stream) multiplexes are not decoded; none are on air in the Nordics.
            return None;
        }
        let cst = Constellation::from_tps(t.constellation)?;
        let rate = CodeRate::from_tps(t.hp_rate)?;
        let nu = mode.fft();
        let ng = Guard(t.guard).samples(nu);
        Some(Self {
            mode,
            cst,
            layout: Layout::new(mode),
            perm: inner::symbol_permutation(mode),
            fft: FftPlanner::new().plan_fft_forward(nu),
            fs,
            nu,
            ng,
            buf: Vec::new(),
            base: 0,
            pos: f.sym_start + frame_start * (nu + ng),
            l: 0,
            offset_hz: f.offset_hz.unwrap_or(0.0),
            nco_phase: 0.0,
            nco_at: 0,
            dc: Complex32::default(),
            h: vec![Complex32::default(); mode.kmax() + 1],
            warm: 0,
            tau: 0.0,
            dtau: 0.0,
            mer: (0.0, 0.0),
            vit: Viterbi::new(rate),
            bits: Vec::new(),
            sync: None,
            misses: 0,
            deint: Forney::new(true),
            pkt: Vec::with_capacity(fec::RS_N),
            since_sync: 0,
            disp: Dispersal::default(),
            stats: Stats::default(),
            y: Vec::with_capacity(nu),
            yk: Vec::with_capacity(mode.kmax() + 1),
            cells: None,
        })
    }

    /// Feeds samples (from the start of the block the finding came from, then onwards); calls
    /// `out` with each TS packet and whether RS could correct it.
    pub fn push(&mut self, x: &[Complex32], out: &mut dyn FnMut(&[u8; fec::TS], bool)) {
        for &s in x {
            // shortcut: a slow DC tracker instead of a notch; enough for a zero-IF spike on one carrier.
            self.dc += (s - self.dc) * 1e-5;
            self.buf.push(s - self.dc);
        }
        let ns = self.nu + self.ng;
        while self.pos + ns + 2 <= self.base + self.buf.len() {
            self.symbol(out);
            self.pos += ns;
        }
        let keep = self.pos.saturating_sub(self.base + 2);
        if keep > 0 {
            let k = keep.min(self.buf.len());
            self.buf.drain(..k);
            self.base += k;
        }
    }

    fn symbol(&mut self, out: &mut dyn FnMut(&[u8; fec::TS], bool)) {
        let (nu, ng) = (self.nu, self.ng);
        let s = self.pos - self.base;
        let w = self.pos + ng / 2;
        let ph = self.nco_phase + TAU * self.offset_hz * (w as f64 - self.nco_at as f64) / self.fs;
        let step = TAU * self.offset_hz / self.fs;
        let (mut y, mut yk) = (std::mem::take(&mut self.y), std::mem::take(&mut self.yk));
        y.clear();
        y.extend(self.buf[s + ng / 2..][..nu].iter().zip(phasors(-ph, -step)).map(|(x, p)| x * p));
        self.fft.process(&mut y);
        let lay = &self.layout;
        // Undo the predicted timing error: carrier k' turns by 2π k' τ / N.
        self.tau += self.dtau;
        let kc = lay.kc as f64;
        // Carrier k turned by −2π (k − kc) τ / N.
        let b = -TAU * self.tau / nu as f64;
        yk.clear();
        yk.extend((0..=lay.kmax).zip(phasors(-b * kc, b)).map(|(k, p)| y[lay.bin(k, nu)] * p));
        let l = self.l;
        if self.warm >= 4 {
            // Phase of each continual pilot against the estimate: common phase + slope × k'.
            let (mut sw, mut sk, mut skk, mut st, mut skt) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for &k in self.mode.continual() {
                let c = yk[k as usize] * (self.h[k as usize] * lay.pilot(k as usize)).conj();
                let (w, kk, t) = (c.norm() as f64, k as f64 - kc, c.arg() as f64);
                (sw, sk, skk, st, skt) = (sw + w, sk + w * kk, skk + w * kk * kk, st + w * t, skt + w * kk * t);
            }
            let det = sw * skk - sk * sk;
            if det > 0.0 {
                let b = (sw * skt - sk * st) / det;
                let a = (st - b * sk) / sw;
                let dt = b * nu as f64 / TAU;
                self.tau += dt;
                self.dtau += 0.05 * dt;
                yk.iter_mut().zip(phasors(b * kc - a, -b)).for_each(|(v, p)| *v *= p);
                let ts = (nu + ng) as f64 / self.fs;
                self.nco_phase = (self.nco_phase + TAU * self.offset_hz * (self.pos as f64 - self.nco_at as f64) / self.fs) % TAU;
                self.nco_at = self.pos;
                self.offset_hz += 0.2 * a / (TAU * ts);
            }
            // A whole sample of drift: move the window instead (τ = −delay of the signal).
            if self.tau.abs() >= 1.0 {
                let d = self.tau.trunc();
                self.pos = (self.pos as isize - d as isize) as usize;
                self.tau -= d;
            }
        }
        // Pilots of this symbol update the held estimate; carriers in between are interpolated.
        for k in (0..=lay.kmax).step_by(3) {
            if lay.is_scattered(k, l) || lay.is_continual[k] {
                self.h[k] = yk[k] / lay.pilot(k);
            }
        }
        for k in (0..lay.kmax).step_by(3) {
            let (a, b) = (self.h[k], self.h[k + 3]);
            self.h[k + 1] = a + (b - a) / 3.0;
            self.h[k + 2] = a + (b - a) * (2.0 / 3.0);
        }
        self.l = (l + 1) % 68;
        if self.warm < 4 {
            self.warm += 1;
            (self.y, self.yk) = (y, yk);
            return;
        }
        // Equalise and demap the data cells in carrier order (y_q), then undo the interleavers.
        let v = self.cst.bits();
        let mut soft = Vec::with_capacity(self.mode.cells() * v);
        for (j, &k) in lay.data[l % 4].iter().enumerate() {
            let h = self.h[k as usize];
            let p = h.norm_sqr();
            let z = if p > 0.0 { yk[k as usize] / h } else { Complex32::default() };
            self.cst.demap(z, p, &mut soft);
            if let Some(c) = &mut self.cells
                && j % 8 == 0
            {
                c.push(z);
            }
            if j % 8 == 0 && p > 0.0 {
                // Up to 6 bits a cell (64-QAM).
                let mut bits = [0u8; 8];
                bits.iter_mut().zip(&soft[soft.len() - v..]).for_each(|(h, &b)| *h = (b < 0.0) as u8);
                let ideal = self.cst.map(&bits[..v]);
                let e = z - ideal;
                self.mer.0 += (p * ideal.norm_sqr()) as f64;
                self.mer.1 += (p * e.norm_sqr()) as f64;
            }
        }
        (self.y, self.yk) = (y, yk);
        let mut words = vec![0f32; soft.len()];
        for (q, &hq) in self.perm.iter().enumerate() {
            // Even symbols: y_H(q) = y'_q; odd: y_q = y'_H(q).
            let (dst, src) = if l.is_multiple_of(2) { (q, hq) } else { (hq, q) };
            words[dst * v..(dst + 1) * v].copy_from_slice(&soft[src * v..(src + 1) * v]);
        }
        let mut x = Vec::with_capacity(words.len());
        inner::bit_deinterleave(&words, v, &mut x);
        self.vit.restart();
        self.vit.push(&x, &mut self.bits);
        self.bytes(out);
        if self.mer.0 > 0.0 && self.mer.1 > 0.0 {
            self.stats.mer_db = 10.0 * (self.mer.0 / self.mer.1).log10();
        }
        self.stats.offset_hz = self.offset_hz;
    }

    /// Viterbi output → byte sync on the (inverted) sync bytes every 204 → packets.
    fn bytes(&mut self, out: &mut dyn FnMut(&[u8; fec::TS], bool)) {
        let byte_at = |bits: &[u8], i: usize| bits[i..i + 8].iter().fold(0u8, |a, &b| a << 1 | b);
        let is_sync = |b: u8| b == 0x47 || b == 0xB8;
        if self.sync.is_none() {
            let need = 8 * fec::RS_N * 9;
            if self.bits.len() < need {
                return;
            }
            'search: for off in 0..8 {
                for b0 in 0..fec::RS_N {
                    let hits = (0..8).filter(|i| is_sync(byte_at(&self.bits, off + 8 * (b0 + fec::RS_N * i)))).count();
                    if hits >= 7 {
                        self.bits.drain(..off + 8 * b0);
                        self.sync = Some(0);
                        self.deint = Forney::new(true);
                        (self.since_sync, self.misses) = (0, 0);
                        self.pkt.clear();
                        break 'search;
                    }
                }
            }
            if self.sync.is_none() {
                self.bits.drain(..self.bits.len() - 8 * fec::RS_N);
                return;
            }
        }
        let mut i = 0;
        while i + 8 <= self.bits.len() {
            let b = byte_at(&self.bits, i);
            i += 8;
            let n = self.sync.as_mut().expect("synced");
            if (*n).is_multiple_of(fec::RS_N) {
                self.deint.reset_branch();
                if is_sync(b) {
                    self.misses = 0;
                } else {
                    self.misses += 1;
                }
            }
            *n += 1;
            self.pkt.push(self.deint.push(b));
            if self.pkt.len() == fec::RS_N {
                self.packet(out);
            }
        }
        self.bits.drain(..i);
        if self.misses > 8 {
            self.sync = None;
            self.stats.locked = false;
        }
    }

    fn packet(&mut self, out: &mut dyn FnMut(&[u8; fec::TS], bool)) {
        let mut cw = std::mem::take(&mut self.pkt);
        self.since_sync += 1;
        if self.since_sync <= 11 {
            return;
        }
        let fixed = fec::rs_decode(&mut cw);
        let mut p = [0u8; fec::TS];
        p.copy_from_slice(&cw[..fec::TS]);
        if !self.disp.descramble(&mut p) {
            return;
        }
        self.stats.packets += 1;
        match fixed {
            Some(n) => {
                self.stats.corrected += n as u64;
                self.stats.locked = true;
            }
            None => {
                self.stats.errors += 1;
                p[1] |= 0x80;
            }
        }
        out(&p, fixed.is_some());
    }
}
