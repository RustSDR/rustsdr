//! The transmitter side, written from the same spec: MPEG-TS packets → energy dispersal → RS →
//! outer interleaver → punctured convolutional code → inner interleavers → QAM → pilots and TPS →
//! OFDM with guard interval, at the elementary rate. Used by the tests and the demo radio.

use crate::fec::{self, ConvEncoder, Dispersal, Forney};
use crate::inner;
use crate::ofdm::{CodeRate, Constellation, Guard, Layout, Mode};
use crate::tps::Tps;
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub mode: Mode,
    pub guard: Guard,
    pub constellation: Constellation,
    pub rate: CodeRate,
    pub cell_id: Option<u16>,
}

pub struct Tx {
    p: Params,
    layout: Layout,
    perm: Vec<usize>,
    ifft: Arc<dyn Fft<f32>>,
    disp: Dispersal,
    forney: Forney,
    enc: ConvEncoder,
    bits: VecDeque<u8>,
    /// Symbol in the frame, frame in the super-frame.
    l: usize,
    frame: u8,
    tps_bits: Vec<u8>,
    /// Current sign of every TPS cell relative to its reference 2(1/2 − w_k).
    tps_sign: f32,
}

impl Tx {
    pub fn new(p: Params) -> Self {
        Self {
            layout: Layout::new(p.mode),
            perm: inner::symbol_permutation(p.mode),
            ifft: FftPlanner::new().plan_fft_inverse(p.mode.fft()),
            disp: Dispersal::default(),
            forney: Forney::new(false),
            enc: ConvEncoder::new(p.rate),
            bits: VecDeque::new(),
            l: 0,
            frame: 0,
            tps_bits: Vec::new(),
            tps_sign: 1.0,
            p,
        }
    }

    fn tps(&self) -> Tps {
        let p = &self.p;
        Tps {
            frame: self.frame,
            constellation: p.constellation.tps_code(),
            hierarchy: 0,
            hp_rate: p.rate.tps_code(),
            lp_rate: 0,
            guard: p.guard.0,
            mode: p.mode.tps_code(),
            cell_byte: p.cell_id.map(|c| if self.frame.is_multiple_of(2) { (c >> 8) as u8 } else { c as u8 }),
        }
    }

    /// The carriers (k = 0..=Kmax) of the next symbol; packets are pulled from `next` as needed.
    pub fn cells(&mut self, next: &mut dyn FnMut() -> [u8; fec::TS]) -> Vec<Complex32> {
        let (mode, cst) = (self.p.mode, self.p.constellation);
        let v = cst.bits();
        let need = mode.cells() * v;
        while self.bits.len() < need {
            let mut pkt = next();
            self.disp.scramble(&mut pkt);
            let cw = fec::rs_encode(&pkt);
            let mut coded = Vec::new();
            for (i, &b) in cw.iter().enumerate() {
                if i == 0 {
                    self.forney.reset_branch();
                }
                let o = self.forney.push(b);
                (0..8).rev().for_each(|j| self.enc.push(o >> j & 1, &mut coded));
            }
            self.bits.extend(coded);
        }
        let x: Vec<u8> = self.bits.drain(..need).collect();
        let words = inner::bit_interleave(&x, v);
        // Symbol interleaver: y_H(q) = y'_q on even symbols, y_q = y'_H(q) on odd ones.
        let mut y = vec![0usize; mode.cells()];
        for (q, &h) in self.perm.iter().enumerate() {
            if self.l.is_multiple_of(2) {
                y[h] = q;
            } else {
                y[q] = h;
            }
        }
        let lay = &self.layout;
        let mut c = vec![Complex32::default(); lay.kmax + 1];
        for (j, &k) in lay.data[self.l % 4].iter().enumerate() {
            let w = &words[y[j] * v..(y[j] + 1) * v];
            c[k as usize] = cst.map(w);
        }
        for (k, ck) in c.iter_mut().enumerate().take(lay.kmax + 1) {
            if lay.is_continual[k] || lay.is_scattered(k, self.l) {
                *ck = Complex32::new(lay.pilot(k), 0.0);
            }
        }
        if self.l == 0 {
            self.tps_bits = self.tps().encode();
            self.tps_sign = 1.0;
        } else if self.tps_bits[self.l - 1] == 1 {
            self.tps_sign = -self.tps_sign;
        }
        for &k in mode.tps() {
            c[k as usize] = Complex32::new(self.tps_sign * lay.pilot(k as usize) * 0.75, 0.0);
        }
        self.l += 1;
        if self.l == 68 {
            self.l = 0;
            self.frame = (self.frame + 1) % 4;
        }
        c
    }

    /// The next symbol in time: guard interval then useful part, mean power ≈ 1.
    pub fn symbol(&mut self, next: &mut dyn FnMut() -> [u8; fec::TS]) -> Vec<Complex32> {
        let c = self.cells(next);
        let n = self.p.mode.fft();
        let mut t = vec![Complex32::default(); n];
        for (k, v) in c.iter().enumerate() {
            t[self.layout.bin(k, n)] = *v;
        }
        self.ifft.process(&mut t);
        let scale = 1.0 / (self.layout.kmax as f32 + 1.0).sqrt();
        let g = self.p.guard.samples(n);
        t[n - g..].iter().chain(t.iter()).map(|s| s * scale).collect()
    }
}

/// A test transport stream: PSI for two services every 20 packets, the rest counting payloads on
/// the services' video PIDs. Packet `i` is fully determined by `i`.
pub fn test_packet(i: u64) -> [u8; fec::TS] {
    const SERVICES: [(u16, &str, u16, u16); 2] = [(0x0101, "RustSDR One", 0x201, 0x202), (0x0102, "RustSDR Radio", 0x301, 0x302)];
    let mut cc = [(i / 20) as u8; 3];
    let psi = crate::ts::psi(0x2A, &SERVICES, &mut cc);
    let slot = (i % 20) as usize;
    if slot < psi.len() {
        return psi[slot];
    }
    let mut p = [0u8; fec::TS];
    let pid = if i.is_multiple_of(3) { 0x202 } else { 0x201 };
    p[..4].copy_from_slice(&[0x47, (pid >> 8) as u8, pid as u8, 0x10 | (i & 15) as u8]);
    for (j, b) in p[4..].iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(31).wrapping_add((j as u8).wrapping_mul(7));
    }
    p
}

/// Random-QPSK OFDM symbols with a cyclic prefix (a stand-in for a DVB-T2 payload).
pub fn ofdm_filler(fft: usize, used: usize, guard: usize, symbols: usize, seed: u64) -> Vec<Complex32> {
    let ifft = FftPlanner::new().plan_fft_inverse(fft);
    let mut s = seed | 1;
    let mut out = Vec::with_capacity(symbols * (fft + guard));
    let scale = 1.0 / (2.0 * used as f32).sqrt();
    for _ in 0..symbols {
        let mut t = vec![Complex32::default(); fft];
        for i in 0..used {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let bin = (i + fft - used / 2) % fft;
            t[bin] = Complex32::new(if s & 1 == 0 { 1.0 } else { -1.0 }, if s & 2 == 0 { 1.0 } else { -1.0 }) * scale;
        }
        ifft.process(&mut t);
        out.extend(t[fft - guard..].iter().chain(t.iter()).copied());
    }
    out
}

/// Splits one period of a looping signal at `rate` into `n` side-by-side sub-bands, each at
/// `rate / decim` around its own centre: (centre offset Hz, samples). Cut in the frequency domain
/// of the whole period, so the sub-bands add back up to the original exactly. For the demo radio,
/// which mixes narrow signals into its span one by one with linear interpolation (so keep
/// `n / decim` at 4 or more).
pub fn slices(x: &[Complex32], rate: f64, n: usize, decim: usize) -> Vec<(f64, Vec<Complex32>)> {
    let len = x.len() / decim * decim;
    let mut spec = x[..len].to_vec();
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(len).process(&mut spec);
    let out = len / decim;
    let inv = planner.plan_fft_inverse(out);
    let signed = |b: usize| if b < len / 2 { b as isize } else { b as isize - len as isize };
    (0..n)
        .map(|s| {
            let (lo, hi) = (-(len as isize) / 2 + (s * len / n) as isize, -(len as isize) / 2 + ((s + 1) * len / n) as isize);
            let centre = (lo + hi) / 2;
            let mut y = vec![Complex32::default(); out];
            for (b, v) in spec.iter().enumerate() {
                let k = signed(b);
                if (lo..hi).contains(&k) {
                    y[(k - centre).rem_euclid(out as isize) as usize] = *v / len as f32;
                }
            }
            inv.process(&mut y);
            (centre as f64 * rate / len as f64, y)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_add_back_up() {
        let x: Vec<Complex32> = (0..4000).map(|i| Complex32::new(((i * 7 % 13) as f32 - 6.0) / 6.0, ((i * 5 % 11) as f32 - 5.0) / 5.0)).collect();
        let rate = 8e6;
        let parts = slices(&x, rate, 8, 2);
        // The sub-bands are at half rate: rebuild every other sample.
        for m in [0usize, 1, 777, 1999] {
            let t = 2.0 * m as f64 / rate;
            let sum: Complex32 = parts.iter().map(|(off, y)| y[m] * Complex32::from_polar(1.0, (std::f64::consts::TAU * off * t) as f32)).sum();
            assert!((sum - x[2 * m]).norm() < 1e-3, "{m}: {sum} vs {}", x[2 * m]);
        }
    }
}
