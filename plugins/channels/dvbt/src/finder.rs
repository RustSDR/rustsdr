//! What is on a channel, from whatever part of it the radio sees (an RTL-SDR's 2.4 MHz of the
//! 7.6 MHz multiplex is plenty): OFDM mode and guard interval from the cyclic prefix, DVB-T2 from
//! its P1 preamble, and for DVB-T the TPS bits from the TPS carriers inside the band.
//!
//! The input is resampled to `r` × the elementary rate with `2048·r` a multiple of 32, so every
//! DVB-T useful part and guard is a whole number of samples and one FFT bin is one carrier.

use crate::ofdm::{self, Constellation, Guard, Layout, Mode};
use crate::{p1, tps};
use num_complex::{Complex32, Complex64};
use rustfft::FftPlanner;
use serde_json::{Value, json};
use std::f64::consts::TAU;

/// Bins kept, as a share of the working rate: the edges are the resampler's transition band.
const VISIBLE: f64 = 0.42;
/// Largest frequency error searched (a channel offset of 166 kHz plus a dongle's ppm).
const MAX_OFFSET_HZ: f64 = 250e3;
/// CP correlation below this: no OFDM.
const MIN_RHO: f64 = 0.12;

/// The working rate for an input rate: (useful samples of a 2K symbol, rate).
pub fn working_rate(input_rate: f64, bw_hz: f64) -> (usize, f64) {
    let elem = ofdm::elementary_rate(bw_hz);
    let n2k = ((input_rate * 0.95 / elem * 2048.0 / 32.0).floor() as usize * 32).clamp(32, 2048);
    (n2k, elem * n2k as f64 / 2048.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    None,
    DvbT,
    DvbT2,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::None => "none",
            Kind::DvbT => "DVB-T",
            Kind::DvbT2 => "DVB-T2",
        }
    }
}

/// An OFDM symbol layout tried on the cyclic prefix: FFT size at the elementary rate, guard as
/// num/den, and whether only DVB-T2 uses it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Candidate {
    fft: usize,
    gnum: usize,
    gden: usize,
    t2_only: bool,
}

fn candidates() -> Vec<Candidate> {
    let mut v = Vec::new();
    for fft in [2048, 8192] {
        for gden in [32, 16, 8, 4] {
            v.push(Candidate { fft, gnum: 1, gden, t2_only: false });
        }
    }
    let t2: [(usize, &[(usize, usize)]); 5] = [
        (32768, &[(1, 128), (1, 32), (1, 16), (19, 256), (1, 8), (19, 128)]),
        (16384, &[(1, 128), (1, 32), (1, 16), (19, 256), (1, 8), (19, 128), (1, 4)]),
        (8192, &[(1, 128), (19, 256), (19, 128)]),
        (4096, &[(1, 32), (1, 16), (1, 8), (1, 4)]),
        (1024, &[(1, 16), (1, 8), (1, 4)]),
    ];
    for (fft, gs) in t2 {
        for &(gnum, gden) in gs {
            v.push(Candidate { fft, gnum, gden, t2_only: true });
        }
    }
    v
}

fn fft_name(fft: usize) -> String {
    format!("{}k", fft / 1024)
}

/// Everything found in one block.
#[derive(Clone, Debug)]
pub struct Finding {
    pub kind: Kind,
    /// "2k", "8k", "32k"…, and "1/8", "19/256"…
    pub mode: Option<String>,
    pub guard: Option<String>,
    /// Normalised cyclic-prefix correlation at the best layout (≈ SNR / (1 + SNR)).
    pub rho: f64,
    pub p1: f64,
    /// Carrier frequency error, Hz (the multiplex is this far above the tuned frequency).
    pub offset_hz: Option<f64>,
    pub tps: Option<tps::Tps>,
    pub cell_id: Option<u16>,
    pub snr_db: Option<f64>,
    pub power_db: f64,
    /// For the receiver (DVB-T only): first cyclic-prefix start in the block, and the block symbol
    /// index of the first TPS block's s0 (symbol 0 of a frame).
    pub sym_start: usize,
    pub frame_start: Option<usize>,
}

impl Finding {
    /// The `dvbt_channel` event payload.
    pub fn event(&self, freq_hz: f64) -> Value {
        let t = self.tps.as_ref();
        let rate = |v: u8| ofdm::CodeRate::from_tps(v).map(|r| r.name());
        let r1 = |x: f64| (x * 10.0).round() / 10.0;
        json!({
            "channel": ofdm::channel_of(freq_hz),
            "freq_hz": freq_hz,
            "power_db": r1(self.power_db),
            "kind": self.kind.name(),
            "mode": self.mode,
            "guard": self.guard,
            "constellation": t.and_then(|t| Constellation::from_tps(t.constellation)).map(|c| c.name()),
            "code_rate": t.and_then(|t| rate(t.hp_rate)),
            "hierarchy": t.map(|t| t.hierarchy),
            "lp_code_rate": t.filter(|t| t.hierarchy != 0).and_then(|t| rate(t.lp_rate)),
            "cell_id": self.cell_id,
            "snr_db": self.snr_db.map(r1),
            "offset_hz": self.offset_hz.map(|o| o.round()),
        })
    }
}

/// Cyclic-prefix correlation of one layout over the block: (ρ, first CP start, summed γ).
fn cp_fold(prefix: &[(Complex64, f64)], nu: usize, ng_exact: f64) -> (f64, usize, Complex64) {
    let ng = (ng_exact.round() as usize).max(1);
    let ns = nu as f64 + ng_exact;
    let avail = prefix.len() - 1;
    let syms = ((avail as f64 - ng as f64) / ns).floor() as usize;
    if syms < 3 {
        return (0.0, 0, Complex64::default());
    }
    let mut best = (0.0, 0, Complex64::default());
    for j in 0..ns.floor() as usize {
        let (mut c, mut e) = (Complex64::default(), 0.0);
        for l in 0..syms {
            let s = (l as f64 * ns).round() as usize + j;
            if s + ng > avail {
                break;
            }
            c += prefix[s + ng].0 - prefix[s].0;
            e += prefix[s + ng].1 - prefix[s].1;
        }
        let rho = if e > 0.0 { c.norm() / e } else { 0.0 };
        if rho > best.0 {
            best = (rho, j, c);
        }
    }
    best
}

/// Analyses a block at the working rate `fw` (see [`working_rate`]); `bw_hz` is the channel width.
pub fn analyse(x: &[Complex32], fw: f64, bw_hz: f64) -> Finding {
    let elem = ofdm::elementary_rate(bw_hz);
    let r = fw / elem;
    let n = x.len().max(1) as f64;
    // DC removal: zero-IF receivers put a spike on the centre carrier.
    let dc = x.iter().fold(Complex32::default(), |a, &b| a + b) / n as f32;
    let x: Vec<Complex32> = x.iter().map(|&s| s - dc).collect();
    let power = x.iter().map(|s| s.norm_sqr() as f64).sum::<f64>() / n;
    let mut f = Finding {
        kind: Kind::None,
        mode: None,
        guard: None,
        rho: 0.0,
        p1: p1::detect(&x, r),
        offset_hz: None,
        tps: None,
        cell_id: None,
        snr_db: None,
        power_db: 10.0 * power.max(1e-20).log10(),
        sym_start: 0,
        frame_start: None,
    };

    // Best layout by cyclic-prefix correlation; prefix sums are shared by layouts of one FFT size.
    let mut best: Option<(f64, Candidate, usize, Complex64)> = None;
    let cands = candidates();
    let mut ffts: Vec<usize> = cands.iter().map(|c| c.fft).collect();
    ffts.sort();
    ffts.dedup();
    for fft in ffts {
        let nu = (fft as f64 * r).round() as usize;
        if nu + 16 >= x.len() {
            continue;
        }
        let mut prefix = vec![(Complex64::default(), 0.0); x.len() - nu + 1];
        for m in 0..x.len() - nu {
            let (a, b) = (x[m], x[m + nu]);
            let p = Complex64::new((a * b.conj()).re as f64, (a * b.conj()).im as f64);
            prefix[m + 1] = (prefix[m].0 + p, prefix[m].1 + 0.5 * (a.norm_sqr() + b.norm_sqr()) as f64);
        }
        for c in cands.iter().filter(|c| c.fft == fft) {
            let (rho, j, g) = cp_fold(&prefix, nu, nu as f64 * c.gnum as f64 / c.gden as f64);
            if best.is_none_or(|b| rho > b.0) {
                best = Some((rho, *c, j, g));
            }
        }
    }
    let Some((rho, cand, j, gamma)) = best.filter(|b| b.0 >= MIN_RHO) else {
        if f.p1 > 0.5 {
            f.kind = Kind::DvbT2;
        }
        return f;
    };
    f.rho = rho;
    f.mode = Some(fft_name(cand.fft));
    f.guard = Some(format!("{}/{}", cand.gnum, cand.gden));
    f.snr_db = Some(10.0 * (rho / (1.0 - rho).max(1e-3)).log10());
    let tu = cand.fft as f64 / elem;
    let frac = -gamma.arg() / (TAU * tu);
    f.offset_hz = Some(frac);
    f.sym_start = j;
    f.kind = if f.p1 > 0.5 || cand.t2_only { Kind::DvbT2 } else { Kind::DvbT };
    if f.kind == Kind::DvbT {
        let mode = if cand.fft == 2048 { Mode::K2 } else { Mode::K8 };
        tps_pass(&x, fw, &mut f, (mode, Guard((5 - cand.gden.trailing_zeros()) as u8)), r, frac, tu);
    }
    f
}

/// FFT of every symbol, the integer carrier offset from the continual pilots, then the TPS bits
/// from the TPS carriers in view, and the MER of pilots and TPS cells.
fn tps_pass(x: &[Complex32], fw: f64, f: &mut Finding, (mode, guard): (Mode, Guard), r: f64, frac: f64, tu: f64) {
    let layout = Layout::new(mode);
    let nu = (mode.fft() as f64 * r).round() as usize;
    let ng = guard.samples(nu);
    let ns = nu + ng;
    // Derotate the fractional offset, then FFT each symbol from the middle of its guard.
    let fft = FftPlanner::new().plan_fft_forward(nu);
    let syms: Vec<Vec<Complex32>> = (0..)
        .map(|l| f.sym_start + l * ns + ng / 2)
        .take_while(|s| s + nu <= x.len())
        .map(|s| {
            let mut b: Vec<Complex32> = (s..s + nu).map(|n| x[n] * Complex32::from_polar(1.0, (-TAU * frac * n as f64 / fw) as f32)).collect();
            fft.process(&mut b);
            b
        })
        .collect();
    if syms.len() < 8 {
        return;
    }
    let vis = (VISIBLE * nu as f64) as isize;
    let bin = |k: usize, o: isize| -> Option<usize> {
        let i = k as isize - layout.kc as isize + o;
        (i.abs() <= vis).then(|| i.rem_euclid(nu as isize) as usize)
    };
    // Σ_l Y_l·conj(Y_{l−1}) per bin: continual pilots add up coherently, data does not.
    let mut acc = vec![Complex32::default(); nu];
    let mut mag = vec![0f32; nu];
    for w in syms.windows(2) {
        for i in 0..nu {
            acc[i] += w[1][i] * w[0][i].conj();
            mag[i] += w[1][i].norm() * w[0][i].norm();
        }
    }
    let omax = (MAX_OFFSET_HZ * tu) as isize;
    let score = |o: isize| {
        let (mut c, mut m, mut n) = (0.0, 0.0, 0);
        for &k in mode.continual() {
            if let Some(i) = bin(k as usize, o) {
                c += acc[i].norm();
                m += mag[i];
                n += 1;
            }
        }
        if n >= 2 && m > 0.0 { c / m } else { 0.0 }
    };
    let Some(o) = (-omax..=omax).max_by(|&a, &b| score(a).total_cmp(&score(b))) else { return };
    f.offset_hz = Some(frac + o as f64 / tu);
    let cps: Vec<usize> = mode.continual().iter().filter_map(|&k| bin(k as usize, o)).collect();
    let tpss: Vec<usize> = mode.tps().iter().filter_map(|&k| bin(k as usize, o)).collect();
    if tpss.is_empty() {
        return;
    }
    let mut d = vec![0u8; syms.len()];
    let (mut sig, mut err) = (0.0f64, 0.0f64);
    for l in 1..syms.len() {
        let (a, b) = (&syms[l], &syms[l - 1]);
        let rot = cps.iter().fold(Complex32::default(), |s, &i| s + a[i] * b[i].conj());
        let rot = if rot.norm() > 0.0 { rot / rot.norm() } else { Complex32::new(1.0, 0.0) };
        let t = tpss.iter().fold(Complex32::default(), |s, &i| s + a[i] * b[i].conj()) * rot.conj();
        let flip = t.re < 0.0;
        d[l] = flip as u8;
        let sign = if flip { -1.0 } else { 1.0 };
        for (&i, s) in cps.iter().map(|i| (i, 1.0)).chain(tpss.iter().map(|i| (i, sign))) {
            let e = a[i] - b[i] * rot * s;
            sig += a[i].norm_sqr() as f64;
            err += e.norm_sqr() as f64 / 2.0;
        }
    }
    if err > 0.0 {
        f.snr_db = Some(10.0 * (sig / err).log10());
    }
    let blocks = tps::find_blocks(&d);
    if let Some(&(j, t)) = blocks.first() {
        f.tps = Some(t);
        f.frame_start = Some(j);
        f.cell_id = tps::cell_id(&blocks);
    }
}
