//! UMTS (WCDMA FDD) downlink cell search at one sample per chip, 3.84 MS/s: the primary
//! synchronisation code gives slot timing and the carrier offset, the secondary codes over 15
//! slots give the scrambling code group and frame timing (the comma-free code), and the common
//! pilot (CPICH) picks the primary scrambling code of the group and gives RSCP and Ec/No.
//! Written from 3GPP TS 25.213 §5.2.2 (scrambling codes), §5.2.3 (synchronisation codes, Table 4)
//! and TS 25.101 §5.4 (UARFCN). Only the broadcast synchronisation and pilot channels are read.

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
use std::sync::Arc;

pub const RATE: f64 = 3.84e6;
pub const SLOT: usize = 2560;
pub const FRAME: usize = 15 * SLOT;
const L: usize = (1 << 18) - 1;

const A: [i8; 16] = [1, 1, 1, 1, 1, 1, -1, -1, 1, -1, 1, -1, 1, -1, -1, 1];

/// Primary synchronisation code (real part; the chips are (1 + j) times this).
pub fn psc() -> [f32; 256] {
    const G: [i8; 16] = [1, 1, 1, -1, -1, 1, -1, -1, 1, 1, 1, -1, 1, -1, 1, 1];
    std::array::from_fn(|i| (A[i % 16] * G[i / 16]) as f32)
}

/// Secondary synchronisation code k = 1..=16 (real part).
pub fn ssc(k: usize) -> [f32; 256] {
    const Z: [i8; 16] = [1, 1, 1, -1, 1, 1, -1, -1, 1, -1, 1, -1, -1, -1, -1, -1];
    let m = 16 * (k - 1);
    std::array::from_fn(|i| {
        let b = if i % 16 < 8 { A[i % 16] } else { -A[i % 16] };
        let h = if (m & i).count_ones().is_multiple_of(2) { 1 } else { -1 };
        (h * Z[i / 16] * b) as f32
    })
}

/// SSC per slot for each of the 64 scrambling code groups (TS 25.213 Table 4).
pub const SSC_TABLE: [[u8; 15]; 64] = [
    [1, 1, 2, 8, 9, 10, 15, 8, 10, 16, 2, 7, 15, 7, 16],
    [1, 1, 5, 16, 7, 3, 14, 16, 3, 10, 5, 12, 14, 12, 10],
    [1, 2, 1, 15, 5, 5, 12, 16, 6, 11, 2, 16, 11, 15, 12],
    [1, 2, 3, 1, 8, 6, 5, 2, 5, 8, 4, 4, 6, 3, 7],
    [1, 2, 16, 6, 6, 11, 15, 5, 12, 1, 15, 12, 16, 11, 2],
    [1, 3, 4, 7, 4, 1, 5, 5, 3, 6, 2, 8, 7, 6, 8],
    [1, 4, 11, 3, 4, 10, 9, 2, 11, 2, 10, 12, 12, 9, 3],
    [1, 5, 6, 6, 14, 9, 10, 2, 13, 9, 2, 5, 14, 1, 13],
    [1, 6, 10, 10, 4, 11, 7, 13, 16, 11, 13, 6, 4, 1, 16],
    [1, 6, 13, 2, 14, 2, 6, 5, 5, 13, 10, 9, 1, 14, 10],
    [1, 7, 8, 5, 7, 2, 4, 3, 8, 3, 2, 6, 6, 4, 5],
    [1, 7, 10, 9, 16, 7, 9, 15, 1, 8, 16, 8, 15, 2, 2],
    [1, 8, 12, 9, 9, 4, 13, 16, 5, 1, 13, 5, 12, 4, 8],
    [1, 8, 14, 10, 14, 1, 15, 15, 8, 5, 11, 4, 10, 5, 4],
    [1, 9, 2, 15, 15, 16, 10, 7, 8, 1, 10, 8, 2, 16, 9],
    [1, 9, 15, 6, 16, 2, 13, 14, 10, 11, 7, 4, 5, 12, 3],
    [1, 10, 9, 11, 15, 7, 6, 4, 16, 5, 2, 12, 13, 3, 14],
    [1, 11, 14, 4, 13, 2, 9, 10, 12, 16, 8, 5, 3, 15, 6],
    [1, 12, 12, 13, 14, 7, 2, 8, 14, 2, 1, 13, 11, 8, 11],
    [1, 12, 15, 5, 4, 14, 3, 16, 7, 8, 6, 2, 10, 11, 13],
    [1, 15, 4, 3, 7, 6, 10, 13, 12, 5, 14, 16, 8, 2, 11],
    [1, 16, 3, 12, 11, 9, 13, 5, 8, 2, 14, 7, 4, 10, 15],
    [2, 2, 5, 10, 16, 11, 3, 10, 11, 8, 5, 13, 3, 13, 8],
    [2, 2, 12, 3, 15, 5, 8, 3, 5, 14, 12, 9, 8, 9, 14],
    [2, 3, 6, 16, 12, 16, 3, 13, 13, 6, 7, 9, 2, 12, 7],
    [2, 3, 8, 2, 9, 15, 14, 3, 14, 9, 5, 5, 15, 8, 12],
    [2, 4, 7, 9, 5, 4, 9, 11, 2, 14, 5, 14, 11, 16, 16],
    [2, 4, 13, 12, 12, 7, 15, 10, 5, 2, 15, 5, 13, 7, 4],
    [2, 5, 9, 9, 3, 12, 8, 14, 15, 12, 14, 5, 3, 2, 15],
    [2, 5, 11, 7, 2, 11, 9, 4, 16, 7, 16, 9, 14, 14, 4],
    [2, 6, 2, 13, 3, 3, 12, 9, 7, 16, 6, 9, 16, 13, 12],
    [2, 6, 9, 7, 7, 16, 13, 3, 12, 2, 13, 12, 9, 16, 6],
    [2, 7, 12, 15, 2, 12, 4, 10, 13, 15, 13, 4, 5, 5, 10],
    [2, 7, 14, 16, 5, 9, 2, 9, 16, 11, 11, 5, 7, 4, 14],
    [2, 8, 5, 12, 5, 2, 14, 14, 8, 15, 3, 9, 12, 15, 9],
    [2, 9, 13, 4, 2, 13, 8, 11, 6, 4, 6, 8, 15, 15, 11],
    [2, 10, 3, 2, 13, 16, 8, 10, 8, 13, 11, 11, 16, 3, 5],
    [2, 11, 15, 3, 11, 6, 14, 10, 15, 10, 6, 7, 7, 14, 3],
    [2, 16, 4, 5, 16, 14, 7, 11, 4, 11, 14, 9, 9, 7, 5],
    [3, 3, 4, 6, 11, 12, 13, 6, 12, 14, 4, 5, 13, 5, 14],
    [3, 3, 6, 5, 16, 9, 15, 5, 9, 10, 6, 4, 15, 4, 10],
    [3, 4, 5, 14, 4, 6, 12, 13, 5, 13, 6, 11, 11, 12, 14],
    [3, 4, 9, 16, 10, 4, 16, 15, 3, 5, 10, 5, 15, 6, 6],
    [3, 4, 16, 10, 5, 10, 4, 9, 9, 16, 15, 6, 3, 5, 15],
    [3, 5, 12, 11, 14, 5, 11, 13, 3, 6, 14, 6, 13, 4, 4],
    [3, 6, 4, 10, 6, 5, 9, 15, 4, 15, 5, 16, 16, 9, 10],
    [3, 7, 8, 8, 16, 11, 12, 4, 15, 11, 4, 7, 16, 3, 15],
    [3, 7, 16, 11, 4, 15, 3, 15, 11, 12, 12, 4, 7, 8, 16],
    [3, 8, 7, 15, 4, 8, 15, 12, 3, 16, 4, 16, 12, 11, 11],
    [3, 8, 15, 4, 16, 4, 8, 7, 7, 15, 12, 11, 3, 16, 12],
    [3, 10, 10, 15, 16, 5, 4, 6, 16, 4, 3, 15, 9, 6, 9],
    [3, 13, 11, 5, 4, 12, 4, 11, 6, 6, 5, 3, 14, 13, 12],
    [3, 14, 7, 9, 14, 10, 13, 8, 7, 8, 10, 4, 4, 13, 9],
    [5, 5, 8, 14, 16, 13, 6, 14, 13, 7, 8, 15, 6, 15, 7],
    [5, 6, 11, 7, 10, 8, 5, 8, 7, 12, 12, 10, 6, 9, 11],
    [5, 6, 13, 8, 13, 5, 7, 7, 6, 16, 14, 15, 8, 16, 15],
    [5, 7, 9, 10, 7, 11, 6, 12, 9, 12, 11, 8, 8, 6, 10],
    [5, 9, 6, 8, 10, 9, 8, 12, 5, 11, 10, 11, 12, 7, 7],
    [5, 10, 10, 12, 8, 11, 9, 7, 8, 9, 5, 12, 6, 7, 6],
    [5, 10, 12, 6, 5, 12, 8, 9, 7, 6, 7, 8, 11, 11, 9],
    [5, 13, 15, 15, 14, 8, 6, 7, 16, 8, 7, 13, 14, 5, 16],
    [9, 10, 13, 10, 11, 15, 15, 9, 16, 12, 14, 13, 16, 14, 11],
    [9, 11, 12, 15, 12, 9, 13, 13, 11, 14, 10, 16, 15, 14, 16],
    [9, 12, 10, 15, 13, 14, 9, 14, 15, 11, 11, 13, 12, 16, 10],
];

/// The x and y m-sequences of the downlink Gold codes (TS 25.213 §5.2.2).
pub struct Codes {
    x: Vec<u8>,
    y: Vec<u8>,
}

impl Default for Codes {
    fn default() -> Self {
        let (mut x, mut y) = (vec![0u8; L], vec![1u8; L]);
        x[..18].fill(0);
        x[0] = 1;
        for i in 0..L - 18 {
            x[i + 18] = x[i + 7] ^ x[i];
            y[i + 18] = y[i + 10] ^ y[i + 7] ^ y[i + 5] ^ y[i];
        }
        Self { x, y }
    }
}

impl Codes {
    /// The first `len` chips of primary scrambling code `p` (0..512), code number 16p.
    pub fn primary(&self, p: u16, len: usize) -> Vec<Complex32> {
        let n = 16 * p as usize;
        let z = |i: usize| 1.0 - 2.0 * (self.x[(i + n) % L] ^ self.y[i]) as f32;
        (0..len).map(|i| Complex32::new(z(i), z((i + 131_072) % L))).collect()
    }
}

/// A cell found in one block.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Primary scrambling code (0..512); the group is a eighth of it.
    pub psc: u16,
    pub offset_hz: f64,
    /// CPICH received power per chip, dB below full scale (uncalibrated).
    pub rscp_db: f64,
    /// CPICH power over the total received power.
    pub ec_no_db: f64,
}

/// Samples per search: two frames and a slot (a frame of PSC/SSC, then the CPICH over a frame).
pub const BLOCK: usize = 2 * FRAME + SLOT;
const N: usize = 1 << 17;
const STEP_HZ: f64 = 5_000.0;
const MAX_OFFSET_HZ: f64 = 30_000.0;

pub struct UmtsRx {
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    /// Conjugate spectrum of the PSC, zero-padded to N.
    replica: Vec<Complex32>,
    codes: Codes,
}

impl Default for UmtsRx {
    fn default() -> Self {
        let mut p = FftPlanner::new();
        let (fft, ifft) = (p.plan_fft_forward(N), p.plan_fft_inverse(N));
        let mut replica: Vec<Complex32> = psc().iter().map(|&v| Complex32::new(v, v)).collect();
        replica.resize(N, Complex32::default());
        fft.process(&mut replica);
        replica.iter_mut().for_each(|v| *v = v.conj());
        Self { fft, ifft, replica, codes: Codes::default() }
    }
}

/// Correlation of `x` from `from`, shifted by `hz`, with the real code `c` times (1 + j).
fn corr(x: &[Complex32], from: usize, hz: f64, c: &[f32]) -> Complex32 {
    c.iter()
        .enumerate()
        .map(|(i, &v)| {
            let n = from + i;
            x[n] * Complex32::from_polar(1.0, (-TAU * hz * n as f64 / RATE % TAU) as f32) * Complex32::new(v, -v)
        })
        .sum()
}

impl UmtsRx {
    /// Searches one block of [`BLOCK`] samples at [`RATE`].
    pub fn search(&self, x: &[Complex32]) -> Option<Found> {
        let span = 2 * FRAME;
        let mut f = x[..span].to_vec();
        f.resize(N, Complex32::default());
        self.fft.process(&mut f);
        let bin_hz = RATE / N as f64;
        let steps = (MAX_OFFSET_HZ / STEP_HZ) as i64;
        // PSC energy folded on the slot, per coarse offset: the slot boundary is the peak.
        let (mut best, mut mean, mut at) = (0f32, 0f32, (0usize, 0i64));
        let mut y = vec![Complex32::default(); N];
        for h in -steps..=steps {
            let m = (h as f64 * STEP_HZ / bin_hz).round() as i64;
            for (k, v) in y.iter_mut().enumerate() {
                *v = f[(k as i64 + m).rem_euclid(N as i64) as usize] * self.replica[k];
            }
            self.ifft.process(&mut y);
            let mut fold = vec![0f32; SLOT];
            for (t, v) in y[..span - 256].iter().enumerate() {
                fold[t % SLOT] += v.norm_sqr();
            }
            let (t, &peak) = fold.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
            if peak > best {
                (best, mean, at) = (peak, fold.iter().sum::<f32>() / SLOT as f32, (t, m));
            }
        }
        if best < 5.0 * mean {
            return None;
        }
        let (s, m) = at;
        let slots = (x.len() - s - 256) / SLOT;
        let p = psc();
        let off = m as f64 * bin_hz;
        // Each slot's SSC, against the PSC's phase; then the group and shift whose sequence fits.
        let sscs: Vec<[f32; 256]> = (1..=16).map(ssc).collect();
        let score: Vec<[f32; 16]> = (0..slots)
            .map(|j| {
                let ph = corr(x, s + j * SLOT, off, &p).conj();
                std::array::from_fn(|k| (corr(x, s + j * SLOT, off, &sscs[k]) * ph).re)
            })
            .collect();
        let (_, g, shift) = (0..64)
            .flat_map(|g| (0..15).map(move |sh| (g, sh)))
            .map(|(g, sh)| ((0..slots).map(|j| score[j][SSC_TABLE[g][(j + sh) % 15] as usize - 1]).sum::<f32>(), g, sh))
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        // Frame start: the next slot 0. The CPICH over the frame from there picks the code.
        let start = s + (15 - shift) % 15 * SLOT;
        let len = FRAME;
        if start + len > x.len() {
            return None;
        }
        let rot = |off: f64| -> Vec<Complex32> { (start..start + len).map(|n| x[n] * Complex32::from_polar(1.0, (-TAU * off * n as f64 / RATE % TAU) as f32)).collect() };
        let shifted = rot(off);
        // The coarse offset can still be 2.5 kHz out: correlate in 256-chip pieces and add powers.
        let pieces = |y: &[Complex32], c: &[Complex32]| -> Vec<Complex32> { y.chunks(256).zip(c.chunks(256)).map(|(a, b)| a.iter().zip(b).map(|(u, v)| u * v.conj()).sum()).collect() };
        let cands: Vec<(u16, Vec<Complex32>, Vec<Complex32>)> = (0..8)
            .map(|j| {
                let code = self.codes.primary(8 * g as u16 + j, len);
                (8 * g as u16 + j, pieces(&shifted, &code), code)
            })
            .collect();
        let power = |c: &(u16, Vec<Complex32>, Vec<Complex32>)| c.1.iter().map(|v| v.norm_sqr()).sum::<f32>();
        let best = cands.iter().max_by(|a, b| power(a).total_cmp(&power(b)))?;
        let others = cands.iter().filter(|c| c.0 != best.0).map(power).sum::<f32>() / 7.0;
        if power(best) < 3.0 * others {
            return None;
        }
        // The offset from the pilot piece to piece, then from slot to slot (finer, ±750 Hz).
        let d: Complex32 = best.1.windows(2).map(|w| w[1] * w[0].conj()).sum();
        let mut offset_hz = off + d.arg() as f64 / (TAU * 256.0 / RATE);
        let per_slot = |y: &[Complex32]| -> Vec<Complex32> { y.chunks(SLOT).zip(best.2.chunks(SLOT)).map(|(a, b)| a.iter().zip(b).map(|(u, v)| u * v.conj()).sum()).collect() };
        let h = per_slot(&rot(offset_hz));
        offset_hz += h.windows(2).map(|w| w[1] * w[0].conj()).sum::<Complex32>().arg() as f64 / (TAU * SLOT as f64 / RATE);
        let rscp = per_slot(&rot(offset_hz)).iter().sum::<Complex32>().norm_sqr() as f64 / (2.0 * (len * len) as f64);
        let total = shifted.iter().map(|v| v.norm_sqr() as f64).sum::<f64>() / len as f64;
        let db = |v: f64| 10.0 * v.max(1e-20).log10();
        Some(Found { psc: best.0, offset_hz, rscp_db: db(rscp), ec_no_db: db(rscp / total) })
    }
}

/// UMTS downlink bands in common European use: (name, F_offset MHz, first, last UARFCN), the
/// carrier at F_offset + UARFCN / 5 (TS 25.101 Table 5.2).
pub const BANDS: [(&str, f64, u32, u32); 2] = [("B1", 0.0, 10562, 10838), ("B8", 340.0, 2937, 3088)];

pub fn uarfcn_hz(n: u32) -> Option<(&'static str, f64)> {
    let b = BANDS.iter().find(|b| (b.2..=b.3).contains(&n))?;
    Some((b.0, (b.1 + n as f64 / 5.0) * 1e6))
}

pub fn hz_uarfcn(hz: f64) -> Option<u32> {
    BANDS.iter().find_map(|b| {
        let n = ((hz / 1e6 - b.1) * 5.0).round() as i64;
        (n >= b.2 as i64 && n <= b.3 as i64).then_some(n as u32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssc_table_is_comma_free() {
        // No cyclic shift of one group's sequence equals any shift of another, or itself shifted.
        let mut all: Vec<[u8; 15]> = SSC_TABLE.iter().flat_map(|r| (0..15).map(move |s| std::array::from_fn(|j| r[(j + s) % 15]))).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 64 * 15);
        assert!(SSC_TABLE.iter().flatten().all(|&k| (1..=16).contains(&k)));
    }

    #[test]
    fn codes_are_orthogonal_enough() {
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert_eq!(dot(&ssc(1), &ssc(16)), 0.0);
        assert_eq!(dot(&ssc(3), &ssc(3)), 256.0);
        assert!(dot(&psc(), &ssc(5)).abs() < 64.0);
        let c = Codes::default();
        let (a, b) = (c.primary(0, FRAME), c.primary(1, FRAME));
        let x: Complex32 = a.iter().zip(&b).map(|(u, v)| u * v.conj()).sum();
        assert!(x.norm() < 0.05 * 2.0 * FRAME as f32, "{x}");
        assert_eq!(uarfcn_hz(10700), Some(("B1", 2140e6)));
        assert_eq!(hz_uarfcn(952.4e6), Some(3062));
        assert_eq!(uarfcn_hz(5000), None);
    }

    #[test]
    fn finds_a_generated_cell() {
        let rx = UmtsRx::default();
        for (psc, off) in [(0u16, 0.0), (137, 12_345.0), (511, -21_000.0)] {
            let x = crate::synth::umts(psc, 3, off, -3.0, psc as u64 + 9);
            let f = rx.search(&x[7777..7777 + BLOCK]).unwrap_or_else(|| panic!("PSC {psc}: not found"));
            assert_eq!(f.psc, psc);
            assert!((f.offset_hz - off).abs() < 20.0, "PSC {psc}: {} Hz", f.offset_hz);
            // CPICH 0.1 of a total of 1 plus noise 2.
            assert!((f.ec_no_db + 14.8).abs() < 1.5, "Ec/No {}", f.ec_no_db);
        }
        let mut rng = crate::synth::Rng::new(5);
        let noise: Vec<Complex32> = (0..BLOCK).map(|_| rng.gauss(1.0)).collect();
        assert_eq!(rx.search(&noise), None);
    }
}
