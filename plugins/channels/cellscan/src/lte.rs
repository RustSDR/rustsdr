//! LTE (FDD, normal cyclic prefix) cell search on the centre 6 resource blocks at 1.92 MS/s:
//! PSS → N_ID2, timing and carrier offset; SSS → N_ID1 and the half frame; then the cell-specific
//! reference signals and the PBCH of subframe 0 → RSRP and the Master Information Block
//! (bandwidth, PHICH, frame number, antenna ports). Written from 3GPP TS 36.211 §6.6, §6.10,
//! §6.11, §6.12 and §7.2, TS 36.212 §5.1 and §5.3.1, and TS 36.331 §6.2.2 (the MIB).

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
    /// Reference signals and MIB of the subframe 0 in the block.
    pub pbch: Option<Pbch>,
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
pub const BLOCK: usize = SSS_TO_PSS + 9 + SLACK + HALF + HALF + NFFT + SLACK + PBCH_SPAN;
/// From the PSS of subframe 0 to the end of slot 1 symbol 4 (the last reference symbol used).
const PBCH_SPAN: usize = NFFT + 10 + (NFFT + 9) * 4 + NFFT;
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
        let pci = 3 * nid1 + r as u16;
        // The SSS before this PSS tells which half frame it is; subframe 0 is this one or the next.
        let sf0 = if sf5 { t + HALF } else { t };
        let pbch = pbch(self.fft128.as_ref(), &shift(sf0, PBCH_SPAN.min(x.len() - sf0), exact_hz), 0, pci);
        Some(Found { pci, coarse_hz, exact_hz, pbch })
    }
}

/// Pseudo-random sequence c(n) of TS 36.211 §7.2 (also NR's, TS 38.211 §5.2.1): `len` bits.
pub fn gold(c_init: u32, len: usize) -> Vec<u8> {
    let n = len + 1600 + 31;
    let (mut x1, mut x2) = (vec![0u8; n], vec![0u8; n]);
    x1[0] = 1;
    for (i, x) in x2[..31].iter_mut().enumerate() {
        *x = (c_init >> i & 1) as u8;
    }
    for i in 0..n - 31 {
        x1[i + 31] = x1[i + 3] ^ x1[i];
        x2[i + 31] = x2[i + 3] ^ x2[i + 2] ^ x2[i + 1] ^ x2[i];
    }
    (0..len).map(|i| x1[i + 1600] ^ x2[i + 1600]).collect()
}

/// FFT bin of subcarrier `k` (0..72) of the centre 6 resource blocks; DC sits between 35 and 36.
pub fn bin72(k: usize) -> usize {
    (k as isize - 36 + isize::from(k >= 36)).rem_euclid(NFFT as isize) as usize
}

/// Cell-specific reference signals of antenna `port` in slot `ns`, symbol `l` of the centre 6
/// resource blocks: (subcarrier, value) for each of the 12 (§6.10.1).
pub fn crs(pci: u16, port: usize, ns: usize, l: usize) -> Vec<(usize, Complex32)> {
    let c_init = (1 << 10) * (7 * (ns as u32 + 1) + l as u32 + 1) * (2 * pci as u32 + 1) + 2 * pci as u32 + 1;
    let c = gold(c_init, 2 * 116);
    let v = match port {
        0 => 3 * usize::from(l != 0),
        1 => 3 * usize::from(l == 0),
        2 => 3 * (ns % 2),
        _ => 3 + 3 * (ns % 2),
    };
    let r = std::f32::consts::FRAC_1_SQRT_2;
    (0..12)
        .map(|m| {
            // m' = m + N_RB^max − N_RB: the centre 6 RBs are the same whatever the bandwidth.
            let mp = m + 104;
            (6 * m + (v + pci as usize % 6) % 6, Complex32::new(r * (1.0 - 2.0 * c[2 * mp] as f32), r * (1.0 - 2.0 * c[2 * mp + 1] as f32)))
        })
        .collect()
}

/// PBCH resource elements in mapping order (§6.6.4): slot 1 of subframe 0, symbols 0–3, the 72
/// centre subcarriers less those kept for the reference signals of four antenna ports.
pub fn pbch_res(pci: u16) -> Vec<(usize, usize)> {
    (0..4).flat_map(|l| (0..72).filter(move |k| l >= 2 || k % 3 != pci as usize % 3).map(move |k| (l, k))).collect()
}

/// Master Information Block (TS 36.331 §6.2.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mib {
    /// Downlink bandwidth in resource blocks: 6, 15, 25, 50, 75 or 100.
    pub n_rb: u16,
    pub phich_extended: bool,
    /// PHICH resource Ng: 1/6, 1/2, 1 or 2, as sixths.
    pub phich_ng_sixths: u8,
    /// System frame number (0..1023).
    pub sfn: u16,
    /// Transmit antenna ports: 1, 2 or 4 (from the CRC mask).
    pub ports: u8,
}

const N_RB: [u16; 6] = [6, 15, 25, 50, 75, 100];

impl Mib {
    /// The 24 MIB bits (spare bits zero).
    pub fn bits(&self) -> [u8; 24] {
        let bw = N_RB.iter().position(|&n| n == self.n_rb).unwrap_or(0) as u32;
        let ng = [1, 3, 6, 12].iter().position(|&n| n == self.phich_ng_sixths).unwrap_or(0) as u32;
        let v = bw << 21 | u32::from(self.phich_extended) << 20 | ng << 18 | (self.sfn as u32 >> 2) << 10;
        std::array::from_fn(|i| (v >> (23 - i) & 1) as u8)
    }

    fn from_bits(a: &[u8], ports: u8, sfn_low: u16) -> Option<Self> {
        let f = |r: std::ops::Range<usize>| a[r].iter().fold(0u16, |v, &b| v << 1 | b as u16);
        Some(Self {
            n_rb: *N_RB.get(f(0..3) as usize)?,
            phich_extended: a[3] == 1,
            phich_ng_sixths: [1, 3, 6, 12][f(4..6) as usize],
            sfn: f(6..14) << 2 | sfn_low,
            ports,
        })
    }
}

/// CRC mask of the antenna port count (TS 36.212 Table 5.3.1.1-1).
fn port_mask(ports: u8) -> u16 {
    match ports {
        1 => 0,
        2 => 0xFFFF,
        _ => 0x5555,
    }
}

/// Tail-biting K=7 rate 1/3 code, G0 = 133, G1 = 171, G2 = 165 octal (TS 36.212 §5.1.3.1), as
/// the code word per step for a register whose bit i is the input i+1 steps back.
fn tbcc_word(s: usize, x: usize) -> u8 {
    let b = |i: usize| (s >> i & 1) as u8;
    let x = x as u8;
    let g0 = x ^ b(1) ^ b(2) ^ b(4) ^ b(5);
    let g1 = x ^ b(0) ^ b(1) ^ b(2) ^ b(5);
    let g2 = x ^ b(0) ^ b(1) ^ b(3) ^ b(5);
    g0 | g1 << 1 | g2 << 2
}

/// Sub-block interleaver and bit collection of the rate matcher for 40-bit code streams (§5.1.4.2):
/// (stream, bit) of each non-null bit of w in order. The PBCH repeats these 120 bits.
fn collect_order() -> Vec<(usize, usize)> {
    const P: [usize; 32] = [1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31, 0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30];
    (0..3).flat_map(|s| (0..64).map(move |k| (s, P[k / 2] + 32 * (k % 2))).filter(|&(_, y)| y >= 24).map(|(s, y)| (s, y - 24))).collect()
}

/// The 1920 scrambled PBCH bits of one 40 ms period (§5.3.1, TS 36.211 §6.6.1).
pub fn pbch_encode(mib: &Mib, pci: u16) -> Vec<u8> {
    let a = mib.bits();
    let crc = sdr_dsp::crc::crc16_bits(a.iter().map(|&b| b == 1), 0x1021, 0) ^ port_mask(mib.ports);
    let c: Vec<u8> = a.iter().copied().chain((0..16).map(|i| (crc >> (15 - i) & 1) as u8)).collect();
    let mut s = c[34..].iter().fold(0usize, |s, &b| s << 1 | b as usize); // the last six bits, newest low
    let mut d = [[0u8; 40]; 3];
    for (k, &x) in c.iter().enumerate() {
        let w = tbcc_word(s, x as usize);
        for (i, stream) in d.iter_mut().enumerate() {
            stream[k] = w >> i & 1;
        }
        s = (s << 1 | x as usize) & 63;
    }
    let e: Vec<u8> = collect_order().iter().map(|&(i, k)| d[i][k]).collect();
    let scr = gold(pci as u32, 1920);
    (0..1920).map(|i| e[i % 120] ^ scr[i]).collect()
}

/// One radio frame's 480 PBCH soft bits (positive = 0) → the MIB, if a CRC matches; the frame's
/// place in the 40 ms period gives the two low SFN bits.
pub fn pbch_decode(soft: &[f32], pci: u16, ports: u8) -> Option<Mib> {
    let scr = gold(pci as u32, 1920);
    let order = collect_order();
    (0..4).find_map(|q| {
        let mut acc = [0f32; 120];
        for (i, &v) in soft.iter().enumerate() {
            acc[i % 120] += if scr[480 * q + i] == 1 { -v } else { v };
        }
        let mut streams = [[0f32; 40]; 3];
        for (&(s, k), &v) in order.iter().zip(&acc) {
            streams[s][k] = v;
        }
        // Tail-biting: run the block three times from any state and keep the middle pass.
        let mut t = sdr_dsp::viterbi::Trellis::newest_low(7, tbcc_word);
        let mut bm = [0f32; 8];
        for k in (0..120).map(|k| k % 40) {
            sdr_dsp::viterbi::Trellis::branch_metrics(&[streams[0][k], streams[1][k], streams[2][k]], &mut bm);
            t.step(&bm);
        }
        let mut bits = Vec::new();
        t.traceback(t.best(), 0, &mut bits);
        let c = &bits[40..80];
        let crc = sdr_dsp::crc::crc16_bits(c[..24].iter().map(|&b| b == 1), 0x1021, 0) ^ port_mask(ports);
        let got = c[24..].iter().fold(0u16, |v, &b| v << 1 | b as u16);
        (crc == got).then(|| Mib::from_bits(&c[..24], ports, q as u16)).flatten()
    })
}

/// What the PBCH and reference signals of one subframe 0 give.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pbch {
    pub mib: Option<Mib>,
    /// Reference signal received power: mean power of a port-0 reference resource element, dB
    /// below a full-scale carrier (uncalibrated, like every level here).
    pub rsrp_db: f64,
}

/// Channel of `port` on all 72 subcarriers from its reference signals in one symbol, linear
/// between them; and their mean power.
fn estimate(y: &[Complex32], pci: u16, port: usize, ns: usize, l: usize) -> ([Complex32; 72], f32) {
    let pts: Vec<(usize, Complex32)> = crs(pci, port, ns, l).into_iter().map(|(k, r)| (k, y[bin72(k)] * r.conj())).collect();
    let power = pts.iter().map(|p| p.1.norm_sqr()).sum::<f32>() / pts.len() as f32;
    let h = std::array::from_fn(|k| {
        let j = pts.iter().rposition(|p| p.0 <= k).unwrap_or(0).min(pts.len() - 2);
        let ((k0, h0), (k1, h1)) = (pts[j], pts[j + 1]);
        h0 + (h1 - h0) * ((k as f32 - k0 as f32) / (k1 - k0) as f32)
    });
    (h, power)
}

/// Subframe 0 whose PSS FFT window starts at `t` in `x` (already shifted to the carrier), for
/// `pci`: channel from the reference signals, PBCH under each antenna-port count, the MIB.
pub fn pbch(fft: &dyn Fft<f32>, x: &[Complex32], t: usize, pci: u16) -> Option<Pbch> {
    // Slot 1 symbol l: after the PSS (slot 0 symbol 6) and slot 1's longer cyclic prefix.
    let at = |l: usize| t + NFFT + 10 + (NFFT + 9) * l;
    let spec = |l: usize| -> Option<Vec<Complex32>> {
        let mut s = x.get(at(l)..at(l) + NFFT)?.to_vec();
        fft.process(&mut s);
        Some(s)
    };
    let y: Vec<Vec<Complex32>> = (0..5).map(spec).collect::<Option<_>>()?;
    // Ports 0/1 measured in symbols 0 and 4 (linear in time between), ports 2/3 in symbol 1.
    let (h00, p0) = estimate(&y[0], pci, 0, 1, 0);
    let (h04, _) = estimate(&y[4], pci, 0, 1, 4);
    let (h10, _) = estimate(&y[0], pci, 1, 1, 0);
    let (h14, _) = estimate(&y[4], pci, 1, 1, 4);
    let (h2, _) = estimate(&y[1], pci, 2, 1, 1);
    let (h3, _) = estimate(&y[1], pci, 3, 1, 1);
    let at_l = |a: &[Complex32; 72], b: &[Complex32; 72], l: usize, k: usize| a[k] + (b[k] - a[k]) * (l as f32 / 4.0);
    let res = pbch_res(pci);
    let r: Vec<Complex32> = res.iter().map(|&(l, k)| y[l][bin72(k)]).collect();
    let h = |p: usize, i: usize| {
        let (l, k) = res[i];
        match p {
            0 => at_l(&h00, &h04, l, k),
            1 => at_l(&h10, &h14, l, k),
            2 => h2[k],
            _ => h3[k],
        }
    };
    // Alamouti pair of REs i, i+1 on ports a, b → the two symbols.
    let sfbc = |i: usize, a: usize, b: usize| {
        let (ha, hb) = (h(a, i), h(b, i));
        let (r0, r1) = (r[i], r[i + 1]);
        [ha.conj() * r0 + hb * r1.conj(), ha.conj() * r1 - hb * r0.conj()]
    };
    let soft = |d: Vec<Complex32>| -> Vec<f32> { d.iter().flat_map(|v| [v.re, v.im]).collect() };
    let mib = [1u8, 2, 4].into_iter().find_map(|ports| {
        let d: Vec<Complex32> = match ports {
            1 => (0..r.len()).map(|i| r[i] * h(0, i).conj()).collect(),
            2 => (0..r.len()).step_by(2).flat_map(|i| sfbc(i, 0, 1)).collect(),
            _ => (0..r.len()).step_by(4).flat_map(|i| [sfbc(i, 0, 2), sfbc(i + 2, 1, 3)].concat()).collect(),
        };
        pbch_decode(&soft(d), pci, ports)
    });
    Some(Pbch { mib, rsrp_db: 10.0 * (p0 as f64 / (NFFT * NFFT) as f64).max(1e-20).log10() })
}

/// LTE downlink bands in common European use: (name, F_DL_low MHz, N_Offs-DL, first, last EARFCN)
/// from TS 36.101 Table 5.7.3-1.
pub const BANDS: [(&str, f64, u32, u32, u32); 6] = [
    ("B1", 2110.0, 0, 0, 599),
    ("B3", 1805.0, 1200, 1200, 1949),
    ("B7", 2620.0, 2750, 2750, 3449),
    ("B8", 925.0, 3450, 3450, 3799),
    ("B20", 791.0, 6150, 6150, 6449),
    ("B28", 758.0, 9210, 9210, 9659),
];

/// Downlink centre frequency of an EARFCN, with its band.
pub fn earfcn_hz(n: u32) -> Option<(&'static str, f64)> {
    let b = BANDS.iter().find(|b| (b.3..=b.4).contains(&n))?;
    Some((b.0, (b.1 + 0.1 * (n - b.2) as f64) * 1e6))
}

/// The EARFCN on the 100 kHz raster nearest to `hz`.
pub fn hz_earfcn(hz: f64) -> Option<u32> {
    BANDS.iter().find_map(|b| {
        let n = ((hz / 1e6 - b.1) / 0.1).round() as i64 + b.2 as i64;
        (n >= b.3 as i64 && n <= b.4 as i64).then_some(n as u32)
    })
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
    fn pbch_round_trip_and_crc_mask() {
        let mib = Mib { n_rb: 75, phich_extended: true, phich_ng_sixths: 12, sfn: 0, ports: 2 };
        for (sfn, pci) in [(0u16, 0u16), (513, 301), (1022, 503)] {
            let bits = pbch_encode(&Mib { sfn, ..mib }, pci);
            let q = 480 * (sfn as usize % 4);
            let mut soft: Vec<f32> = bits[q..q + 480].iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
            assert_eq!(pbch_decode(&soft, pci, 2), Some(Mib { sfn, ..mib }));
            // Another port count's mask, or another cell's scrambling, fails the CRC.
            assert_eq!(pbch_decode(&soft, pci, 1), None);
            assert_eq!(pbch_decode(&soft, pci + 1, 2), None);
            // A quarter of the copies wiped out still decodes (four repetitions plus the code).
            soft[..120].iter_mut().for_each(|v| *v = -*v);
            soft[200..260].iter_mut().for_each(|v| *v = 0.0);
            assert_eq!(pbch_decode(&soft, pci, 2).map(|m| m.sfn), Some(sfn));
        }
    }

    #[test]
    fn earfcn_raster() {
        assert_eq!(earfcn_hz(6300), Some(("B20", 806e6)));
        assert_eq!(earfcn_hz(1300).map(|e| e.1), Some(1815e6));
        assert_eq!(hz_earfcn(1842.5e6), Some(1575));
        assert_eq!(earfcn_hz(5000), None);
        assert_eq!(hz_earfcn(100e6), None);
    }

    #[test]
    fn mib_from_a_generated_cell() {
        for (pci, ports, n_rb, off) in [(17u16, 1u8, 25u16, 3_000.0), (152, 2, 100, -11_000.0), (431, 4, 50, 20_500.0)] {
            let mib = Mib { n_rb, phich_extended: false, phich_ng_sixths: 1, sfn: 0, ports };
            let x = crate::synth::lte_cell(pci, &mib, 77, 4, off, 10.0, pci as u64);
            let rx = LteRx::default();
            let f = rx.search(&x[3000..3000 + BLOCK]).expect("cell found");
            assert_eq!(f.pci, pci);
            let got = f.pbch.and_then(|p| p.mib).unwrap_or_else(|| panic!("PCI {pci}: no MIB"));
            assert_eq!((got.n_rb, got.ports, got.phich_ng_sixths), (n_rb, ports, 1));
            // Frames 77, 78: the block starts in 77 and its subframe 0 is 78's.
            assert_eq!(got.sfn, 78, "PCI {pci}");
            assert!(f.pbch.unwrap().rsrp_db < 0.0);
        }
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
