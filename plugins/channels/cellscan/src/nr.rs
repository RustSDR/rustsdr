//! 5G NR (FR1) SS/PBCH block search: the PSS (three m-sequences) gives N_ID2, timing and the
//! carrier offset, the SSS two symbols later gives N_ID1, so the PCI (0..1008), and its resource
//! elements give SS-RSRP. Works at 256 samples per symbol, 3.84 MS/s for 15 kHz subcarriers and
//! 7.68 MS/s for 30 kHz. Written from 3GPP TS 38.211 §7.4.2.2, §7.4.2.3 (sequences) and §7.4.3
//! (SS/PBCH block layout) and TS 38.101-1 §5.4.3 (the GSCN synchronisation raster).

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;

pub const NFFT: usize = 256;
/// Cyclic prefix of the SSB symbols (none of them starts a half subframe).
const CP: usize = 18;
/// From one SSB symbol to the next.
pub const SYMBOL: usize = NFFT + CP;

/// Sample rate for subcarrier spacing `scs` Hz.
pub fn rate(scs: f64) -> f64 {
    scs * NFFT as f64
}

/// Seven-bit m-sequence x(i+7) = x(i+a) + x(i) with x(0..7) = `init`, as ±1 over 127.
fn mseq(a: usize, init: [u8; 7]) -> [f32; 127] {
    let mut x = [0u8; 127];
    x[..7].copy_from_slice(&init);
    for i in 0..120 {
        x[i + 7] = x[i + a] ^ x[i];
    }
    x.map(|b| 1.0 - 2.0 * b as f32)
}

/// PSS for N_ID2 (0..3).
pub fn pss(nid2: u16) -> [f32; 127] {
    let x = mseq(4, [0, 1, 1, 0, 1, 1, 1]);
    std::array::from_fn(|n| x[(n + 43 * nid2 as usize) % 127])
}

/// SSS for N_ID1 (0..336), N_ID2.
pub fn sss(nid1: u16, nid2: u16) -> [f32; 127] {
    let (x0, x1) = (mseq(4, [1, 0, 0, 0, 0, 0, 0]), mseq(1, [1, 0, 0, 0, 0, 0, 0]));
    let m0 = 15 * (nid1 as usize / 112) + 5 * nid2 as usize;
    let m1 = nid1 as usize % 112;
    std::array::from_fn(|n| x0[(n + m0) % 127] * x1[(n + m1) % 127])
}

/// FFT bin of SSB subcarrier `k` (0..240); subcarrier 120 is the SSB reference frequency.
pub fn bin(k: usize) -> usize {
    (k as isize - 120).rem_euclid(NFFT as isize) as usize
}

/// PSS and SSS sit on SSB subcarriers 56..183.
pub const SYNC_K0: usize = 56;

pub fn symbol(ifft: &dyn Fft<f32>, k0: usize, x: &[Complex32]) -> Vec<Complex32> {
    let mut f = vec![Complex32::default(); NFFT];
    for (n, &v) in x.iter().enumerate() {
        f[bin(k0 + n)] = v;
    }
    ifft.process(&mut f);
    f
}

/// A cell found in one block.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub pci: u16,
    pub offset_hz: f64,
    /// SSS power per resource element, dB below a full-scale carrier (uncalibrated).
    pub ss_rsrp_db: f64,
}

/// SSB bursts repeat every 20 ms when a phone first looks for a cell.
pub const PERIOD_S: f64 = 0.02;

pub struct NrRx {
    scs: f64,
    n: usize,
    window: usize,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    fft256: Arc<dyn Fft<f32>>,
    replica: [Vec<Complex32>; 3],
    pss_t: [Vec<Complex32>; 3],
}

impl NrRx {
    pub fn new(scs: f64) -> Self {
        let window = (rate(scs) * PERIOD_S) as usize;
        let n = (window + NFFT).next_power_of_two();
        let mut p = FftPlanner::new();
        let (fft, ifft, fft256) = (p.plan_fft_forward(n), p.plan_fft_inverse(n), p.plan_fft_forward(NFFT));
        let ifft256 = p.plan_fft_inverse(NFFT);
        let pss_t: [Vec<Complex32>; 3] = std::array::from_fn(|r| symbol(ifft256.as_ref(), SYNC_K0, &pss(r as u16).map(|v| Complex32::new(v, 0.0))));
        let replica = std::array::from_fn(|r| {
            let mut f = pss_t[r].clone();
            f.resize(n, Complex32::default());
            fft.process(&mut f);
            f.iter().map(|v| v.conj()).collect()
        });
        Self { scs, n, window, fft, ifft, fft256, replica, pss_t }
    }

    /// Samples one search needs: a burst period plus the SSB.
    pub fn block(&self) -> usize {
        self.window + 3 * SYMBOL + NFFT + 4
    }

    /// Searches [`Self::block`] samples at [`rate`]`(scs)`.
    pub fn search(&self, x: &[Complex32]) -> Option<Found> {
        let rate = rate(self.scs);
        let mut f = x[..self.window + NFFT].to_vec();
        f.resize(self.n, Complex32::default());
        self.fft.process(&mut f);
        let bin_hz = rate / self.n as f64;
        let (step, steps) = (self.scs / 3.0, 9i64);
        let (mut best, mut at) = (0f32, (0usize, 0usize, 0i64));
        let mut y = vec![Complex32::default(); self.n];
        for h in -steps..=steps {
            let m = (h as f64 * step / bin_hz).round() as i64;
            for r in 0..3 {
                for (k, v) in y.iter_mut().enumerate() {
                    *v = f[(k as i64 + m).rem_euclid(self.n as i64) as usize] * self.replica[r][k];
                }
                self.ifft.process(&mut y);
                for (t, v) in y[..self.window].iter().enumerate() {
                    if v.norm_sqr() > best {
                        (best, at) = (v.norm_sqr(), (r, t, m));
                    }
                }
            }
        }
        let (r, t, m) = at;
        let shift = |from: usize, hz: f64| -> Vec<Complex32> { (from..from + NFFT).map(|n| x[n] * Complex32::from_polar(1.0, (-TAU * hz * n as f64 / rate % TAU) as f32)).collect() };
        let p = &self.pss_t[r];
        let dot = |from: usize, hz: f64, part: std::ops::Range<usize>| -> Complex32 { shift(from, hz)[part.clone()].iter().zip(&p[part]).map(|(u, v)| u * v.conj()).sum() };
        let off = m as f64 * bin_hz;
        let t = (t.saturating_sub(2)..=t + 2).max_by(|&u, &v| dot(u, off, 0..NFFT).norm_sqr().total_cmp(&dot(v, off, 0..NFFT).norm_sqr()))?;
        let c = dot(t, off, 0..NFFT);
        let energy = shift(t, off).iter().map(|v| v.norm_sqr()).sum::<f32>() * p.iter().map(|v| v.norm_sqr()).sum::<f32>();
        if c.norm_sqr() < 0.1 * energy {
            return None;
        }
        // SSS two symbols on, on the same subcarriers: equalised by the PSS, against 336 candidates.
        // The grid leaves up to a sixth of a subcarrier, a common phase turn by the SSS: hence |·|.
        let spec = |from: usize| {
            let mut s = shift(from, off);
            self.fft256.process(&mut s);
            s
        };
        let (yp, ys) = (spec(t), spec(t + 2 * SYMBOL));
        let ref_p = pss(r as u16);
        let eq: Vec<Complex32> = (0..127).map(|n| ys[bin(SYNC_K0 + n)] * (yp[bin(SYNC_K0 + n)] * ref_p[n]).conj()).collect();
        let total: f32 = eq.iter().map(|v| v.norm()).sum();
        let (sum, nid1) = (0..336u16).map(|n1| (sss(n1, r as u16).iter().zip(&eq).map(|(&d, v)| v * d).sum::<Complex32>(), n1)).max_by(|a, b| a.0.norm().total_cmp(&b.0.norm()))?;
        if sum.norm() < 0.5 * total {
            return None;
        }
        // That turn, two symbols apart, is the rest of the offset.
        let off = off + sum.arg() as f64 / (TAU * (2 * SYMBOL) as f64 / rate);
        let rsrp = (0..127).map(|n| ys[bin(SYNC_K0 + n)].norm_sqr() as f64).sum::<f64>() / 127.0 / (NFFT * NFFT) as f64;
        Some(Found { pci: 3 * nid1 + r as u16, offset_hz: off, ss_rsrp_db: 10.0 * rsrp.max(1e-20).log10() })
    }
}

/// SSB reference frequency of a GSCN (TS 38.101-1 Table 5.4.3.1-1).
pub fn gscn_hz(g: u32) -> f64 {
    if g < 7499 {
        let n = (g + 1) / 3;
        let m = 2 * (g as i64 - 3 * n as i64) + 3;
        n as f64 * 1.2e6 + m as f64 * 50e3
    } else {
        3000e6 + (g - 7499) as f64 * 1.44e6
    }
}

/// NR bands in common European use: (name, SSB subcarrier spacing Hz, first, last GSCN), from
/// TS 38.101-1 Table 5.4.3.3-1.
pub const BANDS: [(&str, f64, u32, u32); 7] = [
    ("n1", 15e3, 5279, 5419),
    ("n3", 15e3, 4517, 4693),
    ("n7", 15e3, 6554, 6718),
    ("n8", 15e3, 2318, 2395),
    ("n20", 15e3, 1982, 2047),
    ("n28", 15e3, 1901, 2002),
    ("n78", 30e3, 7711, 8051),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequences_and_raster() {
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert_eq!(dot(&pss(0), &pss(0)), 127.0);
        assert!(dot(&pss(0), &pss(1)).abs() <= 1.0);
        let mut all: Vec<Vec<i8>> = (0..336).map(|n| sss(n, 2).iter().map(|&v| v as i8).collect()).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 336);
        // GSCN 2 is 1.2 MHz + 50 kHz; the first above 3 GHz is exactly 3000 MHz; n78 at 3.5 GHz.
        assert_eq!(gscn_hz(2), 1.25e6);
        assert_eq!(gscn_hz(3), 1.2e6 + 150e3);
        assert_eq!(gscn_hz(7499), 3000e6);
        assert!((gscn_hz(7846) - 3499.68e6).abs() < 1.0);
    }

    #[test]
    fn finds_a_generated_ssb() {
        for (pci, scs, off) in [(0u16, 15e3, 0.0), (500, 15e3, -23_456.0), (1007, 30e3, 41_000.0)] {
            let rx = NrRx::new(scs);
            let x = crate::synth::nr(pci, scs, 3, off, 0.0, pci as u64 + 3);
            let f = rx.search(&x[12_345..12_345 + rx.block()]).unwrap_or_else(|| panic!("PCI {pci}: not found"));
            assert_eq!(f.pci, pci);
            assert!((f.offset_hz - off).abs() < 300.0, "PCI {pci}: {} Hz", f.offset_hz);
        }
        let rx = NrRx::new(15e3);
        let mut rng = crate::synth::Rng::new(8);
        let noise: Vec<Complex32> = (0..rx.block()).map(|_| rng.gauss(1.0)).collect();
        assert_eq!(rx.search(&noise), None);
    }
}
