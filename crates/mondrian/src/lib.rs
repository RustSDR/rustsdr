//! Mondrian, neural digital voice for HF radio (github.com/ibelinp/mondrian-vocoder, MIT,
//! Copyright (c) 2026 Pieter Ibelings): the receive side, ported from its C library
//! (`c/mondrian.c`, `c/rx.inc`) and its `docs/waveform.md`.
//!
//! - [`Receiver`]: 8 kHz complex baseband (the dial at 0 Hz, the signal 350–2650 Hz above it) in;
//!   lock, SNR, tuning, the station ID and the displays out, and speech once a [`Decoder`] is set.
//! - [`id`]: the station ID on the slow-data carriers (callsign and grid), which needs no weights.
//! - [`tx`]: the modem's transmit side, for tests and the demo radio (no speech encoder).
//! - [`Decoder`]: the speech network, from a weights file the user downloads.
//!
//! Signal "Mondrian 1": every weights file listed in [`WEIGHTS`] receives it.

use num_complex::{Complex32, Complex64};
use std::f64::consts::PI;
use std::sync::Arc;

pub mod id;
mod net;
mod rx;
pub mod tx;

pub use net::Decoder;
pub use rx::{IMPULSE_POINTS, Receiver, SEARCH_POINTS, SEARCH_THRESHOLD, Status};

/// Modem sample rate, and the decoder's speech rate.
pub const MODEM_RATE: f64 = 8_000.0;
pub const SPEECH_RATE: f64 = 16_000.0;

pub(crate) const FS: f64 = 8_000.0;
pub(crate) const NFFT: usize = 160;
pub(crate) const NCP: usize = 32;
pub(crate) const NSYM: usize = NFFT + NCP;
pub(crate) const K0: usize = 7;
/// Carriers, data symbols per frame, symbols per frame, slow-data slots, voice carriers.
pub const NC: usize = 47;
pub(crate) const ND: usize = 4;
pub(crate) const NF: usize = ND + 1;
pub(crate) const NSLOT: usize = 3;
pub(crate) const NV: usize = NC - NSLOT;
pub(crate) const NWIN: usize = 4;
pub(crate) const FRAME: usize = NF * NSYM;
pub(crate) const ID_BLOCK: usize = 120;

/// The signal the modem speaks; shown to the user, sent to the station map as `MONDRIAN1`.
pub const SIGNAL: &str = "Mondrian 1";

/// The weights files the README lists: (SHA-256, what it is). All receive [`SIGNAL`].
pub const WEIGHTS: [(&str, &str); 3] = [
    ("0ed4159a40a8af90926457c9a92584faaeaee7702bd1ce63cf22bf018a75a9aa", "weights 1.0, 8-bit"),
    ("05c24e77fc6c6387edae8264cf96dda573c697de44692781614b17af99c7767c", "weights 1.0, 32-bit"),
    ("95e4e54751f27fcf18aa503e65290fa2214d3f05c44efb21058c925de6a4fefc", "weights Lite 1.0, 8-bit"),
];

/// Carrier `i` (0..3) of the slow data in data symbol `j`.
pub(crate) fn slot_carrier(j: usize, i: usize) -> usize {
    [5, 20, 35][i] + 3 * j
}

/// Unscaled complex FFT of one size, both ways (the inverse is the plain sum with e^{+j}).
pub(crate) struct Fft {
    fwd: Arc<dyn rustfft::Fft<f32>>,
    inv: Arc<dyn rustfft::Fft<f32>>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        let mut p = rustfft::FftPlanner::new();
        Self { fwd: p.plan_fft_forward(n), inv: p.plan_fft_inverse(n) }
    }
    pub fn fwd(&self, x: &mut [Complex32]) {
        self.fwd.process(x);
    }
    pub fn inv(&self, x: &mut [Complex32]) {
        self.inv.process(x);
    }
}

/// Pilots (root +1 for even frames, −1 for odd) and the end marker (root 2).
pub(crate) fn pilot(root: usize) -> [Complex32; NC] {
    let s = if root == 0 { -1.0 } else { 1.0 };
    std::array::from_fn(|k| Complex32::from_polar(1.0, (s * PI * (k * (k + 1)) as f64 / NC as f64) as f32))
}

pub(crate) fn end_marker() -> [Complex32; NC] {
    std::array::from_fn(|k| Complex32::from_polar(1.0, (-2.0 * PI * (k * (k + 1)) as f64 / NC as f64) as f32))
}

pub(crate) fn bessel_i0(x: f64) -> f64 {
    let (mut s, mut t) = (1.0, 1.0);
    for k in 1..40 {
        t *= (x / (2 * k) as f64).powi(2);
        s += t;
    }
    s
}

/// One NC × NC smoother: `W[j][k]`, the estimate at carrier j being Σ_k W[j][k]·H_ls[k].
pub(crate) type Smoother = Vec<[Complex32; NC]>;

/// The four Wiener smoothers across carriers the receiver picks from by SNR (`waveform.py`
/// `smoother`): a delay profile uniform on −1 to 5.25 ms, Es/N0 0, 8, 16 and 26 dB.
pub(crate) fn smoothers() -> [Smoother; 4] {
    [0.0, 8.0, 16.0, 26.0].map(|db: f64| {
        let (span, mid) = (6.25e-3, 2.125e-3);
        let r = |j: usize, k: usize| {
            let d = (j as f64 - k as f64) * 50.0;
            let x = d * span;
            let sinc = if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
            Complex64::from_polar(sinc, -2.0 * PI * d * mid)
        };
        // W = R (R + σ²I)⁻¹, by Gauss-Jordan on [A | I].
        let n = NC;
        let mut a: Vec<Vec<Complex64>> = (0..n)
            .map(|j| (0..2 * n).map(|k| if k < n { r(j, k) + if j == k { 10f64.powf(-db / 10.0) } else { 0.0 } } else if k - n == j { 1.0.into() } else { 0.0.into() }).collect())
            .collect();
        for c in 0..n {
            let p = (c..n).max_by(|&x, &y| a[x][c].norm().total_cmp(&a[y][c].norm())).unwrap();
            a.swap(c, p);
            let inv = 1.0 / a[c][c];
            a[c].iter_mut().for_each(|v| *v *= inv);
            for row in 0..n {
                if row != c {
                    let f = a[row][c];
                    if f != Complex64::new(0.0, 0.0) {
                        let pivot = a[c].clone();
                        a[row][c..].iter_mut().zip(&pivot[c..]).for_each(|(x, v)| *x -= f * v);
                    }
                }
            }
        }
        (0..n).map(|j| std::array::from_fn(|k| (0..n).map(|m| r(j, m) * a[m][n + k]).sum::<Complex64>()).map(|v: Complex64| Complex32::new(v.re as f32, v.im as f32))).collect()
    })
}
