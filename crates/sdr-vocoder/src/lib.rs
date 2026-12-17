//! MBE-family speech decoders: AMBE+2 3600x2450 (DMR, dPMR, NXDN, YSF V/D), D-STAR AMBE
//! 3600x2400 and IMBE 7200x4400 (P25 Phase 1, YSF voice FR). Written from `docs/specs/ambe.md`,
//! `ambe-tables.md` and `ambe-vectors/` only.
//!
//! [`fec`] turns a protocol's air bits into [`fec::Info`]; a [`Decoder`] (one per stream) turns
//! that into 160 samples of 8 kHz speech per 20 ms frame. [`codec2`] is M17's Codec 2 (3200 and
//! 1600), from `docs/specs/codec2.md` only.

pub mod codec2;
pub mod fec;
#[rustfmt::skip]
mod tables;

use fec::{Info, val};
use std::f64::consts::{PI, TAU};
use tables::*;

pub use fec::{ambe2450, dstar, imbe, vd2};

/// Samples per 20 ms frame at [`RATE`].
pub const N: usize = 160;
pub const RATE: f64 = 8000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// AMBE+2 3600x2450 ("half rate").
    Ambe2450,
    /// AMBE 3600x2400 (D-STAR).
    Ambe2400,
    /// IMBE 7200x4400.
    Imbe,
}

/// What the last frame was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Voice,
    Silence,
    Tone,
    /// Erasure, or muted by the error rules: zeros out.
    Mute,
    /// Too many errors or a lost frame: the previous parameters again.
    Repeat,
}

const MAXL: usize = 56;

/// Speech model of one frame; arrays are indexed by harmonic l = 1..=L.
#[derive(Clone)]
struct Model {
    w0: f64,
    l: usize,
    v: [bool; MAXL + 1],
    log2m: [f64; MAXL + 1],
    m: [f64; MAXL + 1],
    gamma: f64,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            w0: 0.02985 * PI,
            l: 30,
            v: [false; MAXL + 1],
            log2m: [0.0; MAXL + 1],
            m: [0.0; MAXL + 1],
            gamma: 0.0,
        }
    }
}

/// Parameters as the synthesis last used them ("(−1)").
#[derive(Clone)]
struct Prev {
    w0: f64,
    l: usize,
    v: [bool; MAXL + 1],
    mbar: [f64; MAXL + 1],
}

impl Default for Prev {
    fn default() -> Self {
        let m = Model::default();
        Self {
            w0: m.w0,
            l: m.l,
            v: [false; MAXL + 1],
            mbar: [0.0; MAXL + 1],
        }
    }
}

/// A frame after classification.
enum Parsed {
    Voice(Box<dyn FnOnce(&Model) -> Model>, Class),
    /// (frequency Hz, dB re RMS 32768) per component.
    Tone(Vec<f64>, f64),
    Erasure,
    Repeat,
}

/// One stream's decoder (section 12: start every call from a fresh one).
pub struct Decoder {
    codec: Codec,
    model: Model,
    prev: Prev,
    psi: [f64; MAXL + 1],
    phi: [f64; MAXL + 1],
    uw: [f64; 256],
    /// U(160·m): the noise generator at the current frame.
    noise: u32,
    se: f64,
    tau: f64,
    eps_r: f64,
    repeats: u32,
    /// Phases of the components of a tone in progress.
    tone: Option<Vec<f64>>,
    pub last: Class,
    dft: Dft,
}

impl Decoder {
    pub fn new(codec: Codec) -> Self {
        Self {
            codec,
            model: Model::default(),
            prev: Prev::default(),
            psi: [0.0; MAXL + 1],
            phi: [0.0; MAXL + 1],
            uw: [0.0; 256],
            noise: 3147,
            se: 75000.0,
            tau: 20480.0,
            eps_r: 0.0,
            repeats: 0,
            tone: None,
            last: Class::Mute,
            dft: Dft::new(),
        }
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// One frame's info bits (from [`fec`]) → 160 samples.
    pub fn decode(&mut self, f: &Info) -> [i16; N] {
        let imbe = self.codec == Codec::Imbe;
        self.eps_r = 0.95 * self.eps_r + if imbe { 0.000365 } else { 0.001064 } * f.et as f64;
        let parsed = match self.codec {
            Codec::Ambe2450 => parse_a2(&f.d),
            Codec::Ambe2400 => parse_ds(&f.d),
            Codec::Imbe => parse_imbe(&f.d),
        };
        let (build, class) = match parsed {
            Parsed::Tone(freqs, db) => {
                self.repeats = 0;
                return self.tone(&freqs, db);
            }
            Parsed::Erasure => return self.mute(),
            Parsed::Repeat => (None, Class::Repeat),
            Parsed::Voice(b, c) => (Some(b), c),
        };
        self.tone = None;
        let bad = if imbe {
            f.e0 >= 2 && f.et as f64 >= 10.0 + 40.0 * self.eps_r
        } else {
            f.e0 >= 4 || f.e0 >= 2 && f.et >= 6
        };
        match build.filter(|_| !bad) {
            Some(b) => {
                self.repeats = 0;
                self.model = b(&self.model);
                self.last = class;
            }
            None => {
                self.repeats += 1;
                self.last = Class::Repeat;
            }
        }
        if self.eps_r > if imbe { 0.0875 } else { 0.096 } || self.repeats >= 4 {
            return self.mute();
        }
        let (v, mbar) = self.enhance(f.et, f.e4);
        self.synthesise(&v, &mbar)
    }

    /// Section 8.3: zeros, and the model and synthesis back to their initial state.
    // shortcut: S_E, τ_M and the repeat counter restart too (8.3 lists only what is kept); the
    // vectors never mute mid-stream, so check this against off-air error bursts if levels jump.
    fn mute(&mut self) -> [i16; N] {
        *self = Self {
            psi: self.psi,
            phi: self.phi,
            noise: self.noise,
            eps_r: self.eps_r,
            ..Self::new(self.codec)
        };
        [0; N]
    }

    fn tone(&mut self, freqs: &[f64], db: f64) -> [i16; N] {
        let peak = 32768.0 * 2f64.sqrt() * 10f64.powf(db / 20.0);
        let ph = self
            .tone
            .take()
            .filter(|p| p.len() == freqs.len())
            .unwrap_or_else(|| vec![0.0; freqs.len()]);
        let out = std::array::from_fn(|n| {
            let s: f64 = freqs
                .iter()
                .zip(&ph)
                .map(|(f, p)| peak * (p + TAU * f * n as f64 / RATE).cos())
                .sum();
            to_i16(s)
        });
        self.tone = Some(
            freqs
                .iter()
                .zip(&ph)
                .map(|(f, p)| (p + TAU * f * N as f64 / RATE) % TAU)
                .collect(),
        );
        self.last = Class::Tone;
        out
    }

    /// Sections 9.1 and 9.2: enhanced magnitudes and the voicing used for synthesis.
    fn enhance(&mut self, et: u32, e4: u32) -> ([bool; MAXL + 1], [f64; MAXL + 1]) {
        let m = &self.model;
        let (w0, l) = (m.w0, m.l);
        let (mut r0, mut r1) = (0.0, 0.0);
        for k in 1..=l {
            r0 += m.m[k] * m.m[k];
            r1 += m.m[k] * m.m[k] * (w0 * k as f64).cos();
        }
        let mut mbar = [0.0; MAXL + 1];
        if r0 > 0.0 {
            let mut sum = 0.0;
            for (k, (mb, &mk)) in mbar.iter_mut().zip(&m.m).enumerate().take(l + 1).skip(1) {
                *mb = if 8 * k <= l {
                    mk
                } else {
                    let x = 0.96 * PI * (r0 * r0 + r1 * r1 - 2.0 * r0 * r1 * (w0 * k as f64).cos())
                        / (w0 * r0 * (r0 * r0 - r1 * r1));
                    (mk.sqrt() * x.powf(0.25)).clamp(0.5, 1.2) * mk
                };
                sum += *mb * *mb;
            }
            let g = (r0 / sum).sqrt();
            mbar[1..=l].iter_mut().for_each(|x| *x *= g);
        }
        self.se = (0.95 * self.se + 0.05 * r0).max(10000.0);

        let mut v = m.v;
        let clean = self.eps_r <= 0.005;
        if !(clean && et <= 4) {
            let vm = if self.eps_r <= 0.0125 && e4 == 0 {
                45.255 * self.se.powf(0.375) / (277.26 * self.eps_r).exp()
            } else {
                1.414 * self.se.powf(0.375)
            };
            (1..=l).filter(|&k| mbar[k] > vm).for_each(|k| v[k] = true);
        }
        let am: f64 = mbar[1..=l].iter().sum();
        self.tau = if clean && et <= 6 {
            20480.0
        } else {
            6000.0 - 300.0 * et as f64 + self.tau
        };
        if am > self.tau {
            let g = self.tau / am;
            mbar[1..=l].iter_mut().for_each(|x| *x *= g);
        }
        (v, mbar)
    }

    /// Section 10: voiced harmonics plus band-shaped noise.
    fn synthesise(&mut self, v: &[bool; MAXL + 1], mbar: &[f64; MAXL + 1]) -> [i16; N] {
        let (w0, l) = (self.model.w0, self.model.l);
        let mut u = [0.0; 256];
        let mut x = self.noise;
        for ui in &mut u {
            *ui = x as f64;
            x = (171 * x + 11213) % 53125;
        }
        // U(160(m+1)) is the 160th value of this frame.
        self.noise = u[160] as u32;

        // Unvoiced: windowed noise, kept only in the unvoiced bands, scaled to M̄.
        let xw: [f64; 256] = std::array::from_fn(|i| u[i] * ws(i as i64 - 128));
        let spec = self.dft.forward(&xw);
        let mut keep = [(0.0, 0.0); 129];
        let step = 256.0 * w0 / TAU;
        for k in (1..=l).filter(|&k| !v[k]) {
            let a = ((k as f64 - 0.5) * step).ceil() as usize;
            let b = (((k as f64 + 0.5) * step).ceil() as usize).min(128);
            if a >= b {
                continue;
            }
            let e: f64 = spec[a..b]
                .iter()
                .map(|(re, im)| re * re + im * im)
                .sum::<f64>()
                / (b - a) as f64;
            if e > 0.0 {
                let g = 146.17696 * mbar[k] / e.sqrt();
                for i in a..b {
                    keep[i] = (spec[i].0 * g, spec[i].1 * g);
                }
            }
        }
        let uw = self.dft.inverse(&keep);
        let mut s = [0.0; N];
        for (n, sn) in s.iter_mut().enumerate() {
            let (a, b) = (ws(n as i64), ws(n as i64 - 160));
            let old = if n <= 127 { self.uw[n + 128] } else { 0.0 };
            let new = if n >= 32 { uw[n - 32] } else { 0.0 };
            *sn = (a * old + b * new) / (a * a + b * b);
        }
        self.uw = uw;

        // Voiced: phase tracks, then per-harmonic transitions from the previous frame.
        let p = &self.prev;
        let luv = (1..=l).filter(|&k| !v[k]).count() as f64;
        let phi_prev = self.phi;
        for (k, (psi, phi)) in self.psi.iter_mut().zip(&mut self.phi).enumerate().skip(1) {
            *psi = (*psi + (p.w0 + w0) * k as f64 * 80.0) % TAU;
            *phi = if k <= l / 4 {
                *psi
            } else {
                *psi + luv / l as f64 * (TAU * u[k] / 53125.0 - PI)
            };
        }
        for k in 1..=l.max(p.l) {
            let (v0, v1) = (k <= l && v[k], k <= p.l && p.v[k]);
            let a0 = if k <= l { mbar[k] } else { 0.0 };
            let a1 = if k <= p.l { p.mbar[k] } else { 0.0 };
            let kf = k as f64;
            let old = |n: f64| 2.0 * ws(n as i64) * a1 * (p.w0 * kf * n + phi_prev[k]).cos();
            let new = |n: f64| {
                2.0 * ws(n as i64 - 160) * a0 * (w0 * kf * (n - 160.0) + self.phi[k]).cos()
            };
            match (v1, v0) {
                (false, false) => {}
                (true, false) => s
                    .iter_mut()
                    .enumerate()
                    .for_each(|(n, x)| *x += old(n as f64)),
                (false, true) => s
                    .iter_mut()
                    .enumerate()
                    .for_each(|(n, x)| *x += new(n as f64)),
                _ if k >= 8 || (w0 - p.w0).abs() >= 0.1 * w0 => s
                    .iter_mut()
                    .enumerate()
                    .for_each(|(n, x)| *x += old(n as f64) + new(n as f64)),
                _ => {
                    let dphi = self.phi[k] - phi_prev[k] - (p.w0 + w0) * kf * 80.0;
                    let dw = (dphi - TAU * ((dphi + PI) / TAU).floor()) / 160.0;
                    for (n, x) in s.iter_mut().enumerate() {
                        let n = n as f64;
                        let amp = a1 + n / 160.0 * (a0 - a1);
                        let th =
                            phi_prev[k] + (p.w0 * kf + dw) * n + (w0 - p.w0) * kf * n * n / 320.0;
                        *x += 2.0 * amp * th.cos();
                    }
                }
            }
        }
        self.prev = Prev {
            w0,
            l,
            v: *v,
            mbar: *mbar,
        };
        s.map(to_i16)
    }
}

fn to_i16(x: f64) -> i16 {
    x.round().clamp(-32768.0, 32767.0) as i16
}

/// Synthesis window.
fn ws(n: i64) -> f64 {
    match n.unsigned_abs() {
        0..=55 => 1.0,
        a @ 56..=105 => (105 - a) as f64 / 50.0,
        _ => 0.0,
    }
}

/// 256-point real DFT (bins 0..=128) and its Hermitian inverse.
struct Dft {
    cos: [f64; 256],
    sin: [f64; 256],
}

impl Dft {
    fn new() -> Self {
        Self {
            cos: std::array::from_fn(|i| (TAU * i as f64 / 256.0).cos()),
            sin: std::array::from_fn(|i| (TAU * i as f64 / 256.0).sin()),
        }
    }

    fn forward(&self, x: &[f64; 256]) -> [(f64, f64); 129] {
        std::array::from_fn(|k| {
            x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, &v)| {
                let j = k * i % 256;
                (re + v * self.cos[j], im - v * self.sin[j])
            })
        })
    }

    fn inverse(&self, y: &[(f64, f64); 129]) -> [f64; 256] {
        std::array::from_fn(|i| {
            let mut s = y[0].0 + y[128].0 * if i % 2 == 0 { 1.0 } else { -1.0 };
            for (k, &(re, im)) in y.iter().enumerate().take(128).skip(1) {
                let j = k * i % 256;
                s += 2.0 * (re * self.cos[j] - im * self.sin[j]);
            }
            s / 256.0
        })
    }
}

// ---------- Parameters ----------

/// A field built from the listed info bits, first = MSB.
fn field(d: &[bool], at: &[usize]) -> usize {
    at.iter().fold(0, |v, &i| v << 1 | d[i] as usize)
}

/// Interpolated prediction Q_l from the previous frame's log magnitudes (4.6 step 6).
fn predict(prev: &Model, l: usize, p0: f64) -> Vec<f64> {
    let lp = prev.l;
    let p = |i: usize| match i {
        0 => p0,
        i if i > lp => prev.log2m[lp],
        i => prev.log2m[i],
    };
    (1..=l)
        .map(|k| {
            let kl = k as f64 * lp as f64 / l as f64;
            let f = kl.floor();
            let d = kl - f;
            (1.0 - d) * p(f as usize) + d * p(f as usize + 1)
        })
        .collect()
}

/// Inverse DCT of one block: T_j = Σ a_k C_k cos(π(k−1)(j−0.5)/J).
fn idct(c: &[f64]) -> impl Iterator<Item = f64> + '_ {
    let n = c.len() as f64;
    (1..=c.len()).map(move |j| {
        c.iter()
            .enumerate()
            .map(|(k, &ck)| {
                let a = if k == 0 { 1.0 } else { 2.0 };
                a * ck * (PI * k as f64 * (j as f64 - 0.5) / n).cos()
            })
            .sum()
    })
}

/// The AMBE magnitude decoding shared by AMBE+2 and D-STAR (4.6).
struct Ambe {
    w0: f64,
    l: usize,
    v: [bool; MAXL + 1],
    dg: f64,
    /// G1..G8 (index 0 = G1).
    g: [f64; 8],
    hoc: [[f64; 4]; 4],
    rho: f64,
}

impl Ambe {
    fn build(self, prev: &Model) -> Model {
        let (l, lf) = (self.l, self.l as f64);
        let gamma = self.dg + 0.5 * prev.gamma;
        let r: Vec<f64> = idct(&self.g).collect();
        let jl = LMPRBL[l - 9];
        let mut t = Vec::with_capacity(l);
        for i in 0..4 {
            let j = jl[i] as usize;
            let mut c = vec![0.0; j];
            c[0] = (r[2 * i] + r[2 * i + 1]) / 2.0;
            c[1] = (r[2 * i] - r[2 * i + 1]) / (2.0 * 2f64.sqrt());
            let n = j.min(6);
            c[2..n].copy_from_slice(&self.hoc[i][..n - 2]);
            t.extend(idct(&c));
        }
        let q = predict(prev, l, prev.log2m[1]);
        let lambda = gamma - 0.5 * lf.log2() - t.iter().sum::<f64>() / lf;
        let qs = self.rho / lf * q.iter().sum::<f64>();
        let mut m = Model {
            w0: self.w0,
            l,
            v: self.v,
            gamma,
            ..Model::default()
        };
        for k in 1..=l {
            m.log2m[k] = t[k - 1] + self.rho * q[k - 1] - qs + lambda;
            m.m[k] = m.log2m[k].exp2() * if m.v[k] { 1.0 } else { 0.2046 / self.w0.sqrt() };
        }
        m
    }
}

/// Voicing by band j = min(floor(16·l·f0), 7).
fn bands(f0: f64, l: usize, voiced: impl Fn(usize) -> bool) -> [bool; MAXL + 1] {
    std::array::from_fn(|k| {
        k >= 1 && k <= l && voiced(((16.0 * k as f64 * f0).floor() as usize).min(7))
    })
}

fn voice(a: Ambe, class: Class) -> Parsed {
    Parsed::Voice(Box::new(move |prev| a.build(prev)), class)
}

/// AMBE+2 info bits → class and parameters (sections 4 and 5).
fn parse_a2(d: &[bool]) -> Parsed {
    if d[..6].iter().all(|&b| b) && (d[45..49].iter().all(|&b| !b) || d[12..16] == d[20..24]) {
        let id = field(d, &[12, 13, 14, 15, 16, 17, 18, 19]);
        let ad = field(d, &[6, 7, 8, 9, 10, 11, 44]) as f64;
        let db = -2.523 + 90.30 / 127.0 * (ad - 127.0);
        return match id {
            5..=122 => Parsed::Tone(vec![31.25 * id as f64], db),
            128..=163 => {
                let (a, b) = A2_DUAL[id - 128];
                Parsed::Tone(vec![a, b], db)
            }
            _ => Parsed::Repeat,
        };
    }
    let b0 = field(d, &[0, 1, 2, 3, 37, 38, 39]);
    let b1 = field(d, &[4, 5, 6, 7, 35]);
    let b2 = field(d, &[8, 9, 10, 11, 36]);
    let b3 = field(d, &[12, 13, 14, 15, 16, 17, 18, 19, 43]);
    let b4 = field(d, &[20, 21, 22, 23, 40, 41, 42]);
    let b5 = field(d, &[24, 25, 26, 27, 44]);
    let b6 = field(d, &[28, 29, 30, 45]);
    let b7 = field(d, &[31, 32, 33, 46]);
    let b8 = field(d, &[34, 47, 48]);
    let (w0, l, f0, class) = match b0 {
        0..=119 => (TAU * A2_F0[b0], A2_L[b0] as usize, A2_F0[b0], Class::Voice),
        124 | 125 => (TAU / 32.0, 14, 0.0, Class::Silence),
        _ => return Parsed::Erasure,
    };
    let row = A2_VUV[b1];
    let v = bands(f0, l, |j| class == Class::Voice && row[j] == 1);
    let (p, q) = (A2_PRBA24[b3], A2_PRBA58[b4]);
    voice(
        Ambe {
            w0,
            l,
            v,
            dg: A2_DG[b2],
            g: [0.0, p[0], p[1], p[2], q[0], q[1], q[2], q[3]],
            hoc: [A2_HOC5[b5], A2_HOC6[b6], A2_HOC7[b7], A2_HOC8[b8]],
            rho: 0.65,
        },
        class,
    )
}

/// D-STAR info bits → class and parameters (section 6).
fn parse_ds(d: &[bool]) -> Parsed {
    let b0 = field(d, &[0, 1, 2, 3, 4, 5, 48]);
    let b1 = field(d, &[38, 39, 40, 41]);
    let b2 = field(d, &[6, 7, 8, 9, 42, 43]);
    let b3 = field(d, &[10, 11, 12, 13, 14, 15, 16, 44, 45]);
    let b4 = field(d, &[17, 18, 19, 20, 21, 46, 47]);
    let b5 = field(d, &[22, 23, 25, 26]);
    let b6 = field(d, &[27, 28, 29, 30]);
    let b7 = field(d, &[31, 32, 33, 34]);
    let b8 = field(d, &[35, 36, 37]);
    let (w0, l, f0, class) = match b0 {
        0..=123 => {
            let f0 = (-4.24738 - 0.0217705 * (b0 as f64 + 0.5)).exp2();
            (
                TAU * f0,
                ((0.4627 / f0).floor() as usize).clamp(9, 56),
                f0,
                Class::Voice,
            )
        }
        124 => (TAU / 32.0, 14, 0.0, Class::Silence),
        126 => return ds_tone(d),
        _ => return Parsed::Repeat,
    };
    let v = bands(f0, l, |j| {
        class == Class::Voice && b1 >> (3 - j / 2) & 1 == 1
    });
    let (p, q) = (DS_PRBA24[b3], DS_PRBA58[b4]);
    voice(
        Ambe {
            w0,
            l,
            v,
            dg: DS_DG[b2],
            g: [0.0, p[0], p[1], p[2], q[0], q[1], q[2], q[3]],
            hoc: [DS_HOC5[b5], DS_HOC6[b6], DS_HOC7[b7], DS_HOC8[2 * b8]],
            rho: 0.8,
        },
        class,
    )
}

fn ds_tone(d: &[bool]) -> Parsed {
    let h = [4, 0, 1, 2, 3, 7, 6, 5][field(d, &[6, 7, 8])];
    let idx = h * 32 + field(d, &[9, 42, 43, 10, 11]);
    let vol = field(d, &[12, 13, 14, 15, 16, 44, 45, 17]) as f64;
    let db = 3.540 + 0.35495 * (vol - 255.0);
    match idx {
        5..=122 => Parsed::Tone(vec![31.25 * idx as f64], db),
        128..=143 => {
            let i = idx - 128;
            Parsed::Tone(
                vec![
                    [697.0, 770.0, 852.0, 941.0][i % 4],
                    [1209.0, 1336.0, 1477.0, 1633.0][i / 4],
                ],
                db,
            )
        }
        144..=147 => {
            let (a, b) = A2_DUAL[idx - 144 + 32];
            Parsed::Tone(vec![a, b], db)
        }
        _ => Parsed::Repeat,
    }
}

/// IMBE info bits → parameters (section 7).
fn parse_imbe(d: &[bool]) -> Parsed {
    let (u0, u7) = (val(&d[..12]) as usize, val(&d[81..88]) as usize);
    let b0 = (u0 >> 6) << 2 | (u7 >> 1 & 3);
    if b0 > 207 {
        return Parsed::Repeat;
    }
    let w0 = 4.0 * PI / (b0 as f64 + 39.5);
    let l = (0.9254 * (PI / w0 + 0.25).floor()).floor() as usize;
    let row = &IM_ROWS[l - 9];
    let k = row.k;
    // u0 bits 2..0, u1..u6, u7 bits 6..4 are contiguous in d.
    let s = &d[9..84];
    let b1 = val(&s[39..39 + k]) as usize;
    let b2 =
        (u0 >> 3 & 7) << 3 | (s[39 + k] as usize) << 2 | (s[40 + k] as usize) << 1 | (u7 >> 3 & 1);
    let rest: Vec<bool> = s[..39].iter().chain(&s[41 + k..]).copied().collect();
    let counts: Vec<u32> = row
        .g
        .iter()
        .map(|g| g.0)
        .chain(row.hoc.iter().copied())
        .collect();
    let mut b = vec![0u32; counts.len()];
    let mut next = rest.iter();
    for t in (1..=*counts.iter().max().unwrap_or(&0)).rev() {
        for (bi, &c) in b.iter_mut().zip(&counts) {
            if c >= t {
                *bi = *bi << 1 | *next.next().unwrap_or(&false) as u32;
            }
        }
    }
    let centred = |b: u32, n: u32| b as f64 - (1u32 << n >> 1) as f64 + 0.5;
    let mut g = [IM_B2[b2], 0.0, 0.0, 0.0, 0.0, 0.0];
    for m in 1..6 {
        let (n, step) = row.g[m - 1];
        if n > 0 {
            g[m] = step * centred(b[m - 1], n);
        }
    }
    let v: [bool; MAXL + 1] =
        std::array::from_fn(|i| i >= 1 && i <= l && b1 >> (k - i.div_ceil(3).min(k)) & 1 == 1);
    Parsed::Voice(
        Box::new(move |prev: &Model| {
            let r: Vec<f64> = idct(&g).collect();
            let mut hoc = b[5..].iter().zip(&counts[5..]);
            let mut t = Vec::with_capacity(l);
            for (i, &j) in row.j.iter().enumerate() {
                let c: Vec<f64> = (1..=j)
                    .map(|kk| match kk {
                        1 => r[i],
                        _ => match hoc.next() {
                            Some((&bv, &n)) if n > 0 => {
                                IM_QSTEP[n as usize - 1] * IM_SDEV[kk - 2] * centred(bv, n)
                            }
                            _ => 0.0,
                        },
                    })
                    .collect();
                t.extend(idct(&c));
            }
            let rho = match l {
                0..=15 => 0.4,
                16..=24 => 0.03 * l as f64 - 0.05,
                _ => 0.7,
            };
            let q = predict(prev, l, 0.0);
            let qs = rho / l as f64 * q.iter().sum::<f64>();
            let mut m = Model {
                w0,
                l,
                v,
                ..Model::default()
            };
            for i in 1..=l {
                m.log2m[i] = t[i - 1] + rho * q[i - 1] - qs;
                m.m[i] = m.log2m[i].exp2();
            }
            m
        }),
        Class::Voice,
    )
}

/// The test signal of `docs/specs/ambe-vectors` (91 frames, 1.8 s of speech-like sound) as info
/// bits, for the demo radio and end-to-end tests.
pub fn sample_frames(codec: Codec) -> Vec<Vec<bool>> {
    let (text, n) = match codec {
        Codec::Ambe2450 => (
            include_str!("../../../docs/specs/ambe-vectors/frames-ambe2450.txt"),
            49,
        ),
        Codec::Ambe2400 => (
            include_str!("../../../docs/specs/ambe-vectors/frames-ambe2400.txt"),
            49,
        ),
        Codec::Imbe => (
            include_str!("../../../docs/specs/ambe-vectors/frames-imbe.txt"),
            88,
        ),
    };
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| hex_bits(l.trim(), n))
        .collect()
}

/// Left-aligned hex → the first `n` bits.
pub fn hex_bits(h: &str, n: usize) -> Vec<bool> {
    h.chars()
        .flat_map(|c| fec::bits(c.to_digit(16).unwrap_or(0), 4))
        .take(n)
        .collect()
}

#[cfg(test)]
mod tests;
