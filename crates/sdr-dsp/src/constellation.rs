//! Constellations (BPSK, QPSK, 8PSK, 16QAM) and their decoders: hard bits from the nearest point
//! and soft bits by max-log (the nearest point with the bit 0 against the nearest with the bit 1).
//! Point `i` carries the bits of `i`, most significant first. QPSK sits on the diagonals with I
//! then Q (1 above zero), 8PSK at odd multiples of 22.5° Gray-coded, 16QAM Gray-coded per axis with
//! I then Q, all at unit mean power: where a Costas loop leaves each of them.

use num_complex::Complex32;
use std::f32::consts::{FRAC_1_SQRT_2, PI};

pub struct Constellation {
    points: Vec<Complex32>,
    bits: usize,
}

/// Gray code to its position: 00, 01, 11, 10 … to 0, 1, 2, 3 ….
fn ungray(mut g: usize) -> usize {
    let mut k = g;
    while g > 1 {
        g >>= 1;
        k ^= g;
    }
    k
}

impl Constellation {
    /// 0 BPSK, 1 QPSK, 2 8PSK, 3 16QAM.
    pub fn new(kind: usize) -> Self {
        let points: Vec<Complex32> = match kind {
            0 => vec![Complex32::new(-1.0, 0.0), Complex32::new(1.0, 0.0)],
            1 => (0..4).map(|i| Complex32::new(if i & 2 != 0 { 1.0 } else { -1.0 }, if i & 1 != 0 { 1.0 } else { -1.0 }) * FRAC_1_SQRT_2).collect(),
            2 => (0..8).map(|g| Complex32::from_polar(1.0, (ungray(g) as f32 + 0.5) * PI / 4.0)).collect(),
            _ => {
                let level = |g: usize| 2.0 * ungray(g) as f32 - 3.0;
                (0..16).map(|i| Complex32::new(level(i >> 2), level(i & 3)) / 10f32.sqrt()).collect()
            }
        };
        let bits = points.len().trailing_zeros() as usize;
        Self { points, bits }
    }

    pub fn bits(&self) -> usize {
        self.bits
    }

    pub fn points(&self) -> &[Complex32] {
        &self.points
    }

    /// Index of the point nearest to `s`.
    pub fn nearest(&self, s: Complex32) -> usize {
        let d = |i: &usize| (s - self.points[*i]).norm_sqr();
        (0..self.points.len()).min_by(|a, b| d(a).total_cmp(&d(b))).unwrap_or(0)
    }

    /// The bits of the nearest point, one per byte.
    pub fn hard(&self, s: Complex32, out: &mut Vec<u8>) {
        let i = self.nearest(s);
        out.extend((0..self.bits).rev().map(|b| (i >> b & 1) as u8));
    }

    /// Soft bits, > 0 for 1: per bit, the squared distance to the nearest point with that bit 0
    /// minus the one to the nearest with it 1.
    pub fn soft(&self, s: Complex32, out: &mut Vec<f32>) {
        for b in (0..self.bits).rev() {
            let (mut d0, mut d1) = (f32::MAX, f32::MAX);
            for (i, p) in self.points.iter().enumerate() {
                let d = (s - p).norm_sqr();
                if i >> b & 1 == 0 {
                    d0 = d0.min(d);
                } else {
                    d1 = d1.min(d);
                }
            }
            out.push(d0 - d1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tests::rng;

    /// Gaussian complex noise of this total power (Box–Muller).
    fn gauss(seed: u32, power: f32) -> impl FnMut() -> Complex32 {
        let mut r = rng(seed);
        let sigma = (power / 2.0).sqrt();
        move || {
            let u = (r() as f32 + 1.0) / (u32::MAX as f32 + 2.0);
            let v = r() as f32 / u32::MAX as f32;
            Complex32::from_polar(sigma * (-2.0 * u.ln()).sqrt(), 2.0 * PI * v)
        }
    }

    /// Q(x), the Gaussian tail, from erfc (Abramowitz–Stegun 7.1.26).
    fn q(x: f64) -> f64 {
        let z = x / 2f64.sqrt();
        let t = 1.0 / (1.0 + 0.3275911 * z);
        let poly = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
        0.5 * poly * (-z * z).exp()
    }

    /// Symbol error rate of `kind` at Es/N0 `snr_db` over `n` random symbols.
    fn ser(kind: usize, snr_db: f32, n: usize) -> f64 {
        let c = Constellation::new(kind);
        let (mut pick, mut noise) = (rng(3), gauss(9, 10f32.powf(-snr_db / 10.0)));
        let m = c.points().len() as u32;
        let wrong = (0..n)
            .filter(|_| {
                let i = (pick() % m) as usize;
                c.nearest(c.points()[i] + noise()) != i
            })
            .count();
        wrong as f64 / n as f64
    }

    #[test]
    fn unit_power_and_gray_neighbours() {
        for kind in 0..4 {
            let c = Constellation::new(kind);
            let p = c.points().iter().map(|p| p.norm_sqr()).sum::<f32>() / c.points().len() as f32;
            assert!((p - 1.0).abs() < 1e-5, "{kind}: {p}");
            // The nearest neighbours of each point differ in one bit.
            let min = c.points().iter().enumerate().flat_map(|(i, a)| c.points().iter().skip(i + 1).map(move |b| (a - b).norm())).fold(f32::MAX, f32::min);
            for (i, a) in c.points().iter().enumerate() {
                for (j, b) in c.points().iter().enumerate() {
                    if i != j && (a - b).norm() < min * 1.01 {
                        assert_eq!((i ^ j).count_ones(), 1, "{kind}: {i} {j}");
                    }
                }
            }
        }
        // The PSK slicer's conventions: QPSK I then Q, 1 above zero; 8PSK sector k is Gray k ^ k >> 1.
        let mut b = Vec::new();
        Constellation::new(1).hard(Complex32::new(0.5, -0.5), &mut b);
        assert_eq!(b, [1, 0]);
        b.clear();
        Constellation::new(2).hard(Complex32::from_polar(1.0, 3.5 * PI / 4.0), &mut b);
        assert_eq!(b, [0, 1, 0]);
    }

    /// Measured symbol error rates match theory: QPSK at Es/N0 10 dB is 2Q(√10) − Q², 16QAM at
    /// 16 dB is 3Q(√(Es/5N0)) − 2.25Q².
    #[test]
    fn symbol_error_rate_at_set_snr() {
        let n = 400_000;
        let qp = q(10f64.sqrt());
        let want = 2.0 * qp - qp * qp;
        let got = ser(1, 10.0, n);
        assert!((got / want - 1.0).abs() < 0.15, "QPSK: {got:.2e} against {want:.2e}");
        let qq = q((10f64.powf(1.6) / 5.0).sqrt());
        let want = 3.0 * qq - 2.25 * qq * qq;
        let got = ser(3, 16.0, n);
        assert!((got / want - 1.0).abs() < 0.1, "16QAM: {got:.2e} against {want:.2e}");
        assert_eq!(ser(2, 30.0, 10_000), 0.0);
    }

    /// Soft bits agree in sign with the hard bits and grow with the distance from the boundary.
    #[test]
    fn soft_bits_follow_the_hard_ones() {
        let c = Constellation::new(3);
        let mut noise = gauss(4, 0.05);
        for i in 0..16 {
            let s = c.points()[i] + noise();
            let (mut h, mut sb) = (Vec::new(), Vec::new());
            c.hard(s, &mut h);
            c.soft(s, &mut sb);
            assert_eq!(h, sb.iter().map(|&v| u8::from(v > 0.0)).collect::<Vec<_>>());
        }
        let mut far = Vec::new();
        Constellation::new(0).soft(Complex32::new(1.0, 0.0), &mut far);
        let mut near = Vec::new();
        Constellation::new(0).soft(Complex32::new(0.1, 0.0), &mut near);
        assert!(far[0] > near[0] && near[0] > 0.0);
    }
}
