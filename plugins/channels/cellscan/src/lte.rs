//! LTE (FDD, normal cyclic prefix) cell search on the centre 6 resource blocks at 1.92 MS/s:
//! PSS → N_ID2, timing and carrier offset; SSS → N_ID1 and the half frame. Written from
//! 3GPP TS 36.211 §6.11 (sequences) and §6.12 (OFDM symbol layout).

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

pub const RATE: f64 = 1.92e6;
pub const NFFT: usize = 128;
/// Samples per half frame (5 ms); PSS and SSS repeat at this spacing.
pub const HALF: usize = 9600;
/// From the SSS to the PSS FFT window: one symbol plus its 9-sample cyclic prefix.
pub const SSS_TO_PSS: usize = NFFT + 9;
const ROOTS: [u32; 3] = [25, 29, 34];

/// FFT bin of sequence element n (62 subcarriers around DC, DC unused).
pub fn bin(n: usize) -> usize {
    let k = if n < 31 { n as isize - 31 } else { n as isize - 30 };
    k.rem_euclid(NFFT as isize) as usize
}

/// Zadoff-Chu PSS for N_ID2 (§6.11.1.1).
pub fn pss(nid2: u16) -> [Complex32; 62] {
    let u = ROOTS[nid2 as usize] as f64;
    std::array::from_fn(|n| {
        let m = n as f64;
        let e = if n < 31 { u * m * (m + 1.0) } else { u * (m + 1.0) * (m + 2.0) };
        Complex32::from_polar(1.0, (-PI * e / 63.0) as f32)
    })
}

/// ±1 m-sequence with x(0..5) = 0,0,0,0,1 and x(i+5) = XOR of x(i+t) over `taps`.
fn mseq(taps: &[usize]) -> [f32; 31] {
    let mut x = [0u8; 31];
    x[4] = 1;
    for i in 0..26 {
        x[i + 5] = taps.iter().fold(0, |a, &t| a ^ x[i + t]);
    }
    x.map(|b| 1.0 - 2.0 * b as f32)
}

/// SSS for N_ID1 (0..167), N_ID2, in subframe 0 or 5 (§6.11.2.1).
pub fn sss(nid1: u16, nid2: u16, sf5: bool) -> [f32; 62] {
    let (s, c, z) = (mseq(&[2, 0]), mseq(&[3, 0]), mseq(&[4, 2, 1, 0]));
    let n1 = nid1 as usize;
    let qp = n1 / 30;
    let q = (n1 + qp * (qp + 1) / 2) / 30;
    let mp = n1 + q * (q + 1) / 2;
    let m0 = mp % 31;
    let m1 = (m0 + mp / 31 + 1) % 31;
    let n2 = nid2 as usize;
    let mut d = [0f32; 62];
    for n in 0..31 {
        let (s0, s1) = (s[(n + m0) % 31], s[(n + m1) % 31]);
        let (c0, c1) = (c[(n + n2) % 31], c[(n + n2 + 3) % 31]);
        let (z0, z1) = (z[(n + m0 % 8) % 31], z[(n + m1 % 8) % 31]);
        (d[2 * n], d[2 * n + 1]) = if sf5 { (s1 * c0, s0 * c1 * z1) } else { (s0 * c0, s1 * c1 * z0) };
    }
    d
}

/// One OFDM symbol's useful part (128 samples) carrying `x[n]` on [`bin`]`(n)`.
pub fn symbol(ifft: &dyn Fft<f32>, x: &[Complex32; 62]) -> Vec<Complex32> {
    let mut f = vec![Complex32::default(); NFFT];
    for (n, &v) in x.iter().enumerate() {
        f[bin(n)] = v;
    }
    ifft.process(&mut f);
    f
}

/// The 5 ms PSS spacing makes the fine estimate ambiguous by this much.
pub const AMBIGUITY_HZ: f64 = RATE / HALF as f64;

/// A cell found in one block.
pub struct Found {
    pub pci: u16,
    /// Offset from the PSS alone: unambiguous but noisy (~100 Hz at 10 dB SNR).
    pub coarse_hz: f64,
    /// Precise offset, up to a multiple of [`AMBIGUITY_HZ`].
    pub exact_hz: f64,
}

/// Exact estimates placed on the multiple of 200 Hz the coarse ones point to; averaging the
/// coarse ones over many blocks first is what makes the choice reliable at low SNR.
// shortcut: below ~10 dB SNR a few blocks can pick the wrong 200 Hz multiple; track the cell-specific reference signals (0.5 ms spacing) if weak cells matter.
pub fn resolve(coarse: &[f64], exact: &[f64]) -> Vec<f64> {
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let near = |m: f64| exact.iter().map(|&v| v + AMBIGUITY_HZ * ((m - v) / AMBIGUITY_HZ).round()).collect::<Vec<f64>>();
    if exact.is_empty() {
        return Vec::new();
    }
    let mut c = coarse.to_vec();
    let m = median(&mut c);
    let c: Vec<f64> = c.into_iter().filter(|v| (v - m).abs() < 3_000.0).collect();
    let mean = c.iter().sum::<f64>() / c.len() as f64;
    // Re-centre on the median of the first pass so values near ±100 Hz do not split.
    near(median(&mut near(mean)))
}

/// Correlation length: a 5 ms search window plus one PSS.
const N: usize = 16384;
/// Coarse offset grid; each step costs 3 inverse FFTs per block.
const STEP_HZ: f64 = 6_000.0;
const MAX_OFFSET_HZ: f64 = 42_000.0;
/// Samples needed: SSS before the first PSS, 5 ms of candidates, the PSS 5 ms later.
pub const BLOCK: usize = SSS_TO_PSS + 9 + SLACK + HALF + HALF + NFFT + SLACK;
/// How far re-timing may move the PSS, in samples.
const SLACK: usize = 8;

pub struct LteRx {
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    fft128: Arc<dyn Fft<f32>>,
    ifft128: Arc<dyn Fft<f32>>,
    /// Conjugate spectrum of each PSS time replica, zero-padded to N.
    replica: [Vec<Complex32>; 3],
    pss_t: [Vec<Complex32>; 3],
}

impl Default for LteRx {
    fn default() -> Self {
        let mut p = FftPlanner::new();
        let (fft, ifft) = (p.plan_fft_forward(N), p.plan_fft_inverse(N));
        let (fft128, ifft128) = (p.plan_fft_forward(NFFT), p.plan_fft_inverse(NFFT));
        let pss_t: [Vec<Complex32>; 3] = std::array::from_fn(|r| symbol(ifft128.as_ref(), &pss(r as u16)));
        let replica = std::array::from_fn(|r| {
            let mut f = pss_t[r].clone();
            f.resize(N, Complex32::default());
            fft.process(&mut f);
            f.iter().map(|v| v.conj()).collect()
        });
        Self { fft, ifft, fft128, ifft128, replica, pss_t }
    }
}

impl LteRx {
    /// Searches one block of [`BLOCK`] samples.
    pub fn search(&self, x: &[Complex32]) -> Option<Found> {
        let t0 = SSS_TO_PSS + 9 + SLACK;
        let mut f = x[t0..t0 + HALF + NFFT].to_vec();
        f.resize(N, Complex32::default());
        self.fft.process(&mut f);
        let bin_hz = RATE / N as f64;
        let steps = (MAX_OFFSET_HZ / STEP_HZ) as i64;
        let (mut best, mut at) = (0f32, (0usize, 0usize, 0i64));
        let mut y = vec![Complex32::default(); N];
        for h in -steps..=steps {
            let m = (h as f64 * STEP_HZ / bin_hz).round() as i64;
            for r in 0..3 {
                for (k, v) in y.iter_mut().enumerate() {
                    *v = f[(k as i64 + m).rem_euclid(N as i64) as usize] * self.replica[r][k];
                }
                self.ifft.process(&mut y);
                for (t, v) in y[..HALF].iter().enumerate() {
                    if v.norm_sqr() > best {
                        (best, at) = (v.norm_sqr(), (r, t, m));
                    }
                }
            }
        }
        let (r, t, m) = at;
        let shift = |from: usize, len: usize, hz: f64| -> Vec<Complex32> {
            (from..from + len).map(|n| x[n] * Complex32::from_polar(1.0, (-TAU * hz * n as f64 / RATE % TAU) as f32)).collect()
        };
        let p = &self.pss_t[r];
        let dot_with = |from: usize, hz: f64, refs: &[Complex32]| -> Complex32 { shift(from, refs.len(), hz).iter().zip(refs).map(|(u, v)| u * v.conj()).sum() };
        let dot = |from: usize, hz: f64, part: std::ops::Range<usize>| dot_with(from + part.start, hz, &p[part]);
        // A Zadoff-Chu peak moves in time with the frequency error: re-time and re-estimate the
        // offset from the two PSS halves until both settle.
        let (mut t, mut off) = (t0 + t, m as f64 * bin_hz);
        let halves = |t: usize, off: f64| dot(t, off, 64..NFFT) * dot(t, off, 0..64).conj();
        for _ in 0..3 {
            t = (t - SLACK..=t + SLACK).max_by(|&u, &v| dot(u, off, 0..NFFT).norm_sqr().total_cmp(&dot(v, off, 0..NFFT).norm_sqr()))?;
            off += (halves(t, off) + halves(t + HALF, off)).arg() as f64 / (TAU * 64.0 / RATE);
        }
        let c = dot(t, off, 0..NFFT);
        let energy = shift(t, NFFT, off).iter().map(|v| v.norm_sqr()).sum::<f32>() * p.iter().map(|v| v.norm_sqr()).sum::<f32>();
        if c.norm_sqr() < 0.1 * energy {
            return None;
        }
        // Channel from the PSS, then the SSS against all 168 × 2 candidates.
        let spec = |from: usize| {
            let mut s = shift(from, NFFT, off);
            self.fft128.process(&mut s);
            s
        };
        let (yp, ys) = (spec(t), spec(t - SSS_TO_PSS));
        let ref_p = pss(r as u16);
        let eq: Vec<Complex32> = (0..62).map(|n| ys[bin(n)] * (yp[bin(n)] * ref_p[n].conj()).conj()).collect();
        let total: f32 = eq.iter().map(|v| v.norm()).sum();
        let (score, nid1, sf5) = (0..168u16)
            .flat_map(|n1| [false, true].map(|sf5| (n1, sf5)))
            .map(|(n1, sf5)| (sss(n1, r as u16, sf5).iter().zip(&eq).map(|(d, v)| d * v.re).sum::<f32>(), n1, sf5))
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        if score < 0.5 * total {
            return None;
        }
        // PSS against the SSS one symbol earlier, in both half frames: a longer baseline than the
        // PSS halves, so a finer (still unambiguous to ±7 kHz) offset.
        let sss_t = |sf5: bool| symbol(self.ifft128.as_ref(), &sss(nid1, r as u16, sf5).map(|v| Complex32::new(v, 0.0)));
        let pair = |t: usize, sf5: bool| dot(t, off, 0..NFFT) * dot_with(t - SSS_TO_PSS, off, &sss_t(sf5)).conj();
        let coarse_hz = off + (pair(t, sf5) + pair(t + HALF, !sf5)).arg() as f64 / (TAU * SSS_TO_PSS as f64 / RATE);
        // The same PSS 5 ms later pins the offset exactly, but only modulo 200 Hz.
        let exact_hz = coarse_hz + (dot(t + HALF, coarse_hz, 0..NFFT) * dot(t, coarse_hz, 0..NFFT).conj()).arg() as f64 / TAU * AMBIGUITY_HZ;
        Some(Found { pci: 3 * nid1 + r as u16, coarse_hz, exact_hz })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sss_indices_follow_the_table() {
        // m0, m1 pairs from TS 36.211 Table 6.11.2.1-1 show up as the s-sequence shifts.
        let shifts = |n1: u16| {
            let d = sss(n1, 0, false);
            let s = mseq(&[2, 0]);
            let c = mseq(&[3, 0]);
            let even: Vec<f32> = (0..31).map(|n| d[2 * n] * c[n]).collect();
            (0..31).find(|&m| (0..31).all(|n| s[(n + m) % 31] == even[n])).unwrap()
        };
        assert_eq!(shifts(0), 0);
        assert_eq!(shifts(29), 29);
        assert_eq!(shifts(30), 0);
        // All 336 SSS sequences for one N_ID2 differ.
        let mut all: Vec<Vec<i8>> = (0..168).flat_map(|n| [false, true].map(|sf| sss(n, 1, sf).iter().map(|&v| v as i8).collect())).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 336);
    }

    #[test]
    fn exact_offsets_follow_the_averaged_coarse_ones() {
        let coarse = [900.0, 1300.0, 1150.0, 1010.0, 9000.0];
        let got = resolve(&coarse, &[1090.0 - 400.0, 1095.0 + 200.0, 1085.0]);
        assert_eq!(got, [1090.0, 1095.0, 1085.0]);
    }

    #[test]
    fn pss_roots_are_distinct_and_unit() {
        let (a, b) = (pss(0), pss(1));
        let c: Complex32 = a.iter().zip(&b).map(|(x, y)| x * y.conj()).sum();
        assert!(c.norm() < 20.0, "{c}");
        assert!(a.iter().all(|v| (v.norm() - 1.0).abs() < 1e-5));
        assert_eq!(bin(0), NFFT - 31);
        assert_eq!(bin(30), NFFT - 1);
        assert_eq!(bin(31), 1);
        assert_eq!(bin(61), 31);
    }
}
