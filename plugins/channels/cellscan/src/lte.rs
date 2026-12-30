//! LTE (FDD, normal cyclic prefix) cell search on the centre 6 resource blocks at 1.92 MS/s:
//! PSS → N_ID2, timing and carrier offset; SSS → N_ID1 and the half frame; then the cell-specific
//! reference signals and the PBCH of subframe 0 → RSRP and the Master Information Block
//! (bandwidth, PHICH, frame number, antenna ports). With the whole bandwidth, [`sib1`] reads
//! System Information Block 1 (network, tracking area, cell identity): PCFICH, the PDCCH with the
//! SI-RNTI, the PDSCH and its turbo code. Written from 3GPP TS 36.211 §6.2–6.12 and §7.2,
//! TS 36.212 §5.1, §5.3.1–5.3.4, TS 36.213 §7.1 and TS 36.331 §6.2.2 (MIB, SIB1).

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::TAU;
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

/// Zadoff-Chu PSS for N_ID2 (§6.11.1.1): the 63-point root sequence with its DC (centre) element dropped.
pub fn pss(nid2: u16) -> [Complex32; 62] {
    let z = sdr_dsp::zadoff_chu(ROOTS[nid2 as usize], 63);
    std::array::from_fn(|n| z[if n < 31 { n } else { n + 1 }])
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
    /// Precise offset; its multiple of [`AMBIGUITY_HZ`] picked by the reference signals (wrong
    /// only now and then in weak blocks, which [`resolve`] outvotes).
    pub exact_hz: f64,
    /// Reference signals and MIB of the subframe 0 in the block.
    pub pbch: Option<Pbch>,
    /// Where that subframe's PSS FFT window starts in the block.
    pub sf0: usize,
    /// The fraction of a sample (±0.5) the PSS correlation peaks after `sf0`.
    pub sf0_frac: f64,
}

/// Exact estimates of many blocks, each moved by a multiple of 200 Hz onto their median: the odd
/// block whose reference signals picked the wrong multiple joins the others.
pub fn resolve(exact: &[f64]) -> Vec<f64> {
    let mut v = exact.to_vec();
    v.sort_by(f64::total_cmp);
    let Some(&m) = v.get(v.len() / 2) else { return Vec::new() };
    exact.iter().map(|&v| v + AMBIGUITY_HZ * ((m - v) / AMBIGUITY_HZ).round()).collect()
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
        // Port 0's reference signals in symbols 0 and 4 of both slots of subframes 0 and 5 (never
        // MBSFN), each pair 0.5 ms apart: what is left after `exact_hz`, unambiguous to ±1 kHz, so
        // this block alone picks the multiple of 200 Hz the coarse estimate can miss when weak.
        let crs_h = |at: isize, ns: usize, l: usize| -> Option<Vec<Complex32>> {
            let mut y = shift(usize::try_from(at).ok().filter(|&a| a + NFFT <= x.len())?, NFFT, exact_hz);
            self.fft128.process(&mut y);
            Some(crs(pci, 0, ns, l).into_iter().map(|(k, v)| y[bin72(k)] * v.conj()).collect())
        };
        let mut turn = Complex32::default();
        for (sf, ns) in [(-1isize, 10usize), (0, 0), (1, 10)] {
            let slot0 = sf0 as isize - 832 + sf * HALF as isize;
            for (l, w) in [(0usize, 10isize), (4, 558)] {
                if let (Some(a), Some(b)) = (crs_h(slot0 + w, ns, l), crs_h(slot0 + w + 960, ns + 1, l)) {
                    turn += a.iter().zip(&b).map(|(u, v)| u.conj() * v).sum::<Complex32>();
                }
            }
        }
        let residual = turn.arg() as f64 / (TAU * 960.0 / RATE);
        let exact_hz = exact_hz + AMBIGUITY_HZ * (residual / AMBIGUITY_HZ).round();
        let p2 = |u: usize| dot(u, exact_hz, 0..NFFT).norm_sqr() as f64;
        let (a, b, c) = (p2(t - 1), p2(t), p2(t + 1));
        let sf0_frac = if a - 2.0 * b + c < 0.0 { (0.5 * (a - c) / (a - 2.0 * b + c)).clamp(-0.5, 0.5) } else { 0.0 };
        let pbch = pbch(self.fft128.as_ref(), &shift(sf0, PBCH_SPAN.min(x.len() - sf0), exact_hz), 0, pci);
        Some(Found { pci, coarse_hz, exact_hz, pbch, sf0, sf0_frac })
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
    bin_rb(k, 6, NFFT)
}

/// FFT bin of subcarrier `k` of `n_rb` resource blocks in an `nfft`-point FFT.
pub fn bin_rb(k: usize, n_rb: usize, nfft: usize) -> usize {
    let half = 6 * n_rb as isize;
    (k as isize - half + isize::from(k as isize >= half)).rem_euclid(nfft as isize) as usize
}

/// FFT size used for a cell of `n_rb` resource blocks: the smallest multiple of 128 above its
/// subcarriers, so its sample rate is this times 15 kHz (1.92 MS/s for 1.4 MHz, 19.2 for 20 MHz).
pub fn nfft_for(n_rb: u16) -> usize {
    (12 * n_rb as usize + 1).div_ceil(NFFT) * NFFT
}

/// Cell-specific reference signals of antenna `port` in slot `ns`, symbol `l` of the centre 6
/// resource blocks: (subcarrier, value) for each of the 12 (§6.10.1).
pub fn crs(pci: u16, port: usize, ns: usize, l: usize) -> Vec<(usize, Complex32)> {
    crs_rb(pci, port, ns, l, 6)
}

/// The same over `n_rb` resource blocks: 2·n_rb of them.
pub fn crs_rb(pci: u16, port: usize, ns: usize, l: usize, n_rb: usize) -> Vec<(usize, Complex32)> {
    let c_init = (1 << 10) * (7 * (ns as u32 + 1) + l as u32 + 1) * (2 * pci as u32 + 1) + 2 * pci as u32 + 1;
    let c = gold(c_init, 4 * 110);
    let v = match port {
        0 => 3 * usize::from(l != 0),
        1 => 3 * usize::from(l == 0),
        2 => 3 * (ns % 2),
        _ => 3 + 3 * (ns % 2),
    };
    let r = std::f32::consts::FRAC_1_SQRT_2;
    (0..2 * n_rb)
        .map(|m| {
            // m' = m + N_RB^max − N_RB: the centre 6 RBs are the same whatever the bandwidth.
            let mp = m + 110 - n_rb;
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

/// Inter-column permutation of the sub-block interleaver for convolutional codes (TS 36.212
/// Table 5.1.4-2); the PDCCH quadruplets use it too.
const P_CC: [usize; 32] = [1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31, 0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30];

/// Sub-block interleaving of `d` items (§5.1.4.2.1): their order, nulls dropped.
fn interleave_cc(d: usize) -> Vec<usize> {
    let r = d.div_ceil(32);
    let nd = 32 * r - d;
    (0..32 * r).map(|k| P_CC[k / r] + 32 * (k % r)).filter(|&y| y >= nd).map(|y| y - nd).collect()
}

/// Rate matcher of a convolutionally coded block of `d` bits per stream (§5.1.4.2): (stream, bit)
/// of each bit of the circular buffer in order; the `e` bits sent repeat it.
fn cc_order(d: usize) -> Vec<(usize, usize)> {
    let v = interleave_cc(d);
    (0..3).flat_map(|s| v.iter().map(move |&k| (s, k))).collect()
}

/// Tail-biting convolutional encoding (§5.1.3.1) and rate matching of `c` to `e` bits.
fn tbcc_encode(c: &[u8], e: usize) -> Vec<u8> {
    let mut s = c[c.len() - 6..].iter().fold(0usize, |s, &b| s << 1 | b as usize); // the last six bits, newest low
    let mut d = [vec![0u8; c.len()], vec![0u8; c.len()], vec![0u8; c.len()]];
    for (k, &x) in c.iter().enumerate() {
        let w = tbcc_word(s, x as usize);
        for (i, stream) in d.iter_mut().enumerate() {
            stream[k] = w >> i & 1;
        }
        s = (s << 1 | x as usize) & 63;
    }
    cc_order(c.len()).iter().map(|&(i, k)| d[i][k]).cycle().take(e).collect()
}

/// The inverse: `d` bits from any number of received soft values.
fn tbcc_decode(soft: &[f32], d: usize) -> Vec<u8> {
    let order = cc_order(d);
    let mut streams = [vec![0f32; d], vec![0f32; d], vec![0f32; d]];
    for (&(s, k), &v) in order.iter().cycle().zip(soft) {
        streams[s][k] += v;
    }
    // Tail-biting: run the block three times from any state and keep the middle pass.
    let mut t = sdr_dsp::viterbi::Trellis::newest_low(7, tbcc_word);
    let mut bm = [0f32; 8];
    for k in (0..3 * d).map(|k| k % d) {
        sdr_dsp::viterbi::Trellis::branch_metrics(&[streams[0][k], streams[1][k], streams[2][k]], &mut bm);
        t.step(&bm);
    }
    let mut bits = Vec::new();
    t.traceback(t.best(), 0, &mut bits);
    bits[d..2 * d].to_vec()
}

/// `a` followed by its CRC-16, masked with `mask` (§5.3.1.1, §5.3.3.2).
fn with_crc16(a: &[u8], mask: u16) -> Vec<u8> {
    let crc = sdr_dsp::crc::crc16_bits(a.iter().map(|&b| b == 1), 0x1021, 0) ^ mask;
    a.iter().copied().chain((0..16).map(|i| (crc >> (15 - i) & 1) as u8)).collect()
}

/// `c` without its CRC-16, if that matches under `mask`.
fn check_crc16(c: &[u8], mask: u16) -> Option<&[u8]> {
    let a = &c[..c.len() - 16];
    (with_crc16(a, mask) == c).then_some(a)
}

/// The 1920 scrambled PBCH bits of one 40 ms period (§5.3.1, TS 36.211 §6.6.1).
pub fn pbch_encode(mib: &Mib, pci: u16) -> Vec<u8> {
    let e = tbcc_encode(&with_crc16(&mib.bits(), port_mask(mib.ports)), 1920);
    let scr = gold(pci as u32, 1920);
    (0..1920).map(|i| e[i] ^ scr[i]).collect()
}

/// One radio frame's 480 PBCH soft bits (positive = 0) → the MIB, if a CRC matches; the frame's
/// place in the 40 ms period gives the two low SFN bits.
pub fn pbch_decode(soft: &[f32], pci: u16, ports: u8) -> Option<Mib> {
    let scr = gold(pci as u32, 1920);
    (0..4).find_map(|q| {
        let d: Vec<f32> = soft.iter().enumerate().map(|(i, &v)| if scr[480 * q + i] == 1 { -v } else { v }).collect();
        Mib::from_bits(check_crc16(&tbcc_decode(&d, 40), port_mask(ports))?, ports, q as u16)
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
    let h = interpolate(&pts, 72);
    (std::array::from_fn(|k| h[k]), power)
}

/// Values at subcarriers 0..n, linear between (and beyond) the points (subcarrier, value).
fn interpolate(pts: &[(usize, Complex32)], n: usize) -> Vec<Complex32> {
    let mut j = 0;
    (0..n)
        .map(|k| {
            while j + 2 < pts.len() && pts[j + 1].0 <= k {
                j += 1;
            }
            let ((k0, h0), (k1, h1)) = (pts[j], pts[j + 1]);
            h0 + (h1 - h0) * ((k as f32 - k0 as f32) / (k1 - k0) as f32)
        })
        .collect()
}

/// Soft bits (two per symbol, positive = 0) of the QPSK on the resource elements `r`, with the
/// channel `h(port, i)` of each: one port as is, two or four by transmit diversity (§6.3.4.3).
fn demod(r: &[Complex32], h: impl Fn(usize, usize) -> Complex32, ports: u8) -> Vec<f32> {
    // Alamouti pair of REs i, i+1 on ports a, b → the two symbols.
    let sfbc = |i: usize, a: usize, b: usize| {
        let (ha, hb) = (h(a, i), h(b, i));
        let (r0, r1) = (r[i], r[i + 1]);
        [ha.conj() * r0 + hb * r1.conj(), ha.conj() * r1 - hb * r0.conj()]
    };
    let d: Vec<Complex32> = match ports {
        1 => (0..r.len()).map(|i| r[i] * h(0, i).conj()).collect(),
        2 => (0..r.len() / 2 * 2).step_by(2).flat_map(|i| sfbc(i, 0, 1)).collect(),
        _ => (0..r.len() / 4 * 4).step_by(4).flat_map(|i| [sfbc(i, 0, 2), sfbc(i + 2, 1, 3)].concat()).collect(),
    };
    let mut soft: Vec<f32> = d.iter().flat_map(|v| [v.re, v.im]).collect();
    soft.resize(2 * r.len(), 0.0);
    soft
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
    let mib = [1u8, 2, 4].into_iter().find_map(|ports| pbch_decode(&demod(&r, h, ports), pci, ports));
    Some(Pbch { mib, rsrp_db: 10.0 * (p0 as f64 / (NFFT * NFFT) as f64).max(1e-20).log10() })
}

// ---- System Information Block 1, over the whole bandwidth ----

/// The RNTI that scrambles system information (TS 36.321 §7.1).
pub const SI_RNTI: u16 = 0xFFFF;

/// The 14 symbols × 12·n_rb subcarriers of the subframe whose first cyclic prefix starts at `t`
/// in `x` (carrier-centred, sampled at the FFT size of `fft` times 15 kHz).
pub fn subframe(fft: &dyn Fft<f32>, x: &[Complex32], t: usize, n_rb: usize) -> Option<Vec<Vec<Complex32>>> {
    let n = fft.len();
    // Windows start a little into the cyclic prefix, safe from the next symbol; undone per bin.
    let (cp0, cp, back) = (n * 10 / NFFT, n * 9 / NFFT, n / NFFT);
    (0..14)
        .map(|l| {
            let at = t + (l / 7) * (n * 15 / 2) + cp0 + (l % 7) * (n + cp) - back;
            let mut s = x.get(at..at + n)?.to_vec();
            fft.process(&mut s);
            Some(
                (0..12 * n_rb)
                    .map(|k| {
                        let b = bin_rb(k, n_rb, n);
                        let f = if b > n / 2 { b as f64 - n as f64 } else { b as f64 };
                        s[b] * Complex32::from_polar(1.0, (TAU * f * back as f64 / n as f64) as f32)
                    })
                    .collect(),
            )
        })
        .collect()
}

/// Channel of `port` on every resource element of subframe `sf`'s grid `y`, from its reference
/// signals: linear between them in frequency, then in time.
fn channel(y: &[Vec<Complex32>], pci: u16, port: usize, sf: usize, n_rb: usize) -> Vec<Vec<Complex32>> {
    let at: &[usize] = if port < 2 { &[0, 4, 7, 11] } else { &[1, 8] };
    let est: Vec<Vec<Complex32>> = at
        .iter()
        .map(|&l| interpolate(&crs_rb(pci, port, 2 * sf + l / 7, l % 7, n_rb).into_iter().map(|(k, r)| (k, y[l][k] * r.conj())).collect::<Vec<_>>(), 12 * n_rb))
        .collect();
    (0..14)
        .map(|l| {
            let j = at.iter().rposition(|&a| a <= l).unwrap_or(0).min(at.len() - 2);
            let w = ((l as f32 - at[j] as f32) / (at[j + 1] - at[j]) as f32).clamp(0.0, 1.0);
            est[j].iter().zip(&est[j + 1]).map(|(a, b)| a + (b - a) * w).collect()
        })
        .collect()
}

/// A resource-element group (§6.2.4): its symbol, representative subcarrier and four REs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reg {
    pub l: usize,
    pub k0: usize,
    pub k: [usize; 4],
}

/// The REGs of symbol `l`, in frequency order: six subcarriers less two reference signals in
/// the symbols that carry them, four otherwise.
fn regs(l: usize, n_rb: usize, pci: u16, ports: u8) -> Vec<Reg> {
    let rs = l == 0 || (l == 1 && ports == 4);
    let size = if rs { 6 } else { 4 };
    (0..12 * n_rb)
        .step_by(size)
        .map(|k0| {
            let mut ks = (k0..k0 + size).filter(|&k| !rs || k % 3 != pci as usize % 3);
            Reg { l, k0, k: std::array::from_fn(|_| ks.next().unwrap_or(k0)) }
        })
        .collect()
}

/// The control region of `symbols` symbols: the PCFICH's four REGs (§6.7.4) and the PDCCH's in
/// mapping order (§6.8.5), the PHICH's (§6.9.3) left out.
pub(crate) fn control(n_rb: usize, pci: u16, mib: &Mib, symbols: usize) -> (Vec<Reg>, Vec<Reg>) {
    let all: Vec<Vec<Reg>> = (0..symbols.max(3)).map(|l| regs(l, n_rb, pci, mib.ports)).collect();
    let n = 2 * n_rb;
    let pcfich: Vec<Reg> = (0..4).map(|i| all[0][(pci as usize % n + i * n_rb / 2) % n]).collect();
    let free: Vec<Vec<Reg>> = all.iter().map(|s| s.iter().filter(|r| !pcfich.contains(r)).copied().collect()).collect();
    let groups = (mib.phich_ng_sixths as usize * n_rb).div_ceil(48);
    let n0 = free[0].len();
    let phich: Vec<Reg> = (0..groups)
        .flat_map(|m| (0..3).map(move |i| (m, i)))
        .map(|(m, i)| {
            let s = &free[if mib.phich_extended { i } else { 0 }];
            s[(pci as usize * s.len() / n0 + m + i * s.len() / 3) % s.len()]
        })
        .collect();
    let mut pdcch: Vec<Reg> = free[..symbols].concat().into_iter().filter(|r| !phich.contains(r)).collect();
    pdcch.sort_by_key(|r| (r.k0, r.l));
    (pcfich, pdcch)
}

/// For each PDCCH REG in order, the symbol quadruplet it carries: the sub-block interleaver,
/// then a cyclic shift by the cell id (§6.8.5).
pub(crate) fn quadruplets(m: usize, pci: u16) -> Vec<usize> {
    let w = interleave_cc(m);
    (0..m).map(|j| w[(j + pci as usize) % m]).collect()
}

/// PCFICH codeword of a CFI (TS 36.212 Table 5.3.4-1).
pub(crate) fn cfi_bits(cfi: u8) -> [u8; 32] {
    let p = [[0, 1, 1], [1, 0, 1], [1, 1, 0]][cfi as usize - 1];
    std::array::from_fn(|i| p[i % 3])
}

/// Scrambling of the PCFICH (§6.7.1), the PDCCH (§6.8.2) and a PDSCH for `rnti` (§6.3.1) in
/// subframe `sf`.
pub(crate) fn scrambling(what: &str, pci: u16, sf: usize, rnti: u16, len: usize) -> Vec<u8> {
    let (sf, id) = (sf as u32, pci as u32);
    let c_init = match what {
        "pcfich" => (((sf + 1) * (2 * id + 1)) << 9) + id,
        "pdcch" => (sf << 9) + id,
        _ => ((rnti as u32) << 14) + (sf << 9) + id,
    };
    gold(c_init, len)
}

/// Positive soft values for 0, negative for 1, under scrambling bits `c`.
fn descramble(soft: &mut [f32], c: &[u8]) {
    for (v, &b) in soft.iter_mut().zip(c) {
        if b == 1 {
            *v = -*v;
        }
    }
}

/// A downlink assignment of DCI format 1A or 1C for a broadcast block (TS 36.212 §5.3.3.1.3–4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dci {
    pub format_1c: bool,
    /// Distributed virtual resource blocks (always on 1C).
    pub distributed: bool,
    /// The second RB gap (from 50 resource blocks up).
    pub gap2: bool,
    /// Resource indication value (§7.1.6.3 of TS 36.213).
    pub riv: u32,
    /// 1A: the MCS, which is the TBS index for broadcast; 1C: the TBS index.
    pub mcs: u8,
    /// 1A: redundancy version; 1C carries none.
    pub rv: u8,
    /// 1A: the TBS table column N_PRB is 3 rather than 2.
    pub n_prb3: bool,
}

fn bits_for(values: usize) -> usize {
    (usize::BITS - (values - 1).leading_zeros()) as usize
}

/// N_gap of a bandwidth (TS 36.211 Table 6.2.3.2-1).
fn n_gap(n_rb: usize, gap2: bool) -> usize {
    match (n_rb, gap2) {
        (..=10, _) => n_rb.div_ceil(2),
        (11, _) => 4,
        (..=19, _) => 8,
        (..=26, _) => 12,
        (..=44, _) => 18,
        (..=63, false) | (..=49, true) => 27,
        (..=63, true) => 9,
        (..=79, false) => 32,
        (_, false) => 48,
        (_, true) => 16,
    }
}

/// Number of distributed VRBs: N_VRB^DL.
fn n_vrb(n_rb: usize, gap2: bool) -> usize {
    let g = n_gap(n_rb, gap2);
    if gap2 { n_rb / (2 * g) * 2 * g } else { 2 * g.min(n_rb - g) }
}

/// 1C's allocation step (TS 36.213 Table 7.1.6.3-1).
fn n_step(n_rb: usize) -> usize {
    if n_rb < 50 { 2 } else { 4 }
}

/// RIV ↔ (start, length) over `n` blocks.
fn riv(start: usize, len: usize, n: usize) -> u32 {
    (if len - 1 <= n / 2 { n * (len - 1) + start } else { n * (n - len + 1) + n - 1 - start }) as u32
}

fn from_riv(riv: u32, n: usize) -> (usize, usize) {
    let (len, start) = (riv as usize / n + 1, riv as usize % n);
    if start + len > n { (n - 1 - start, n - len + 2) } else { (start, len) }
}

/// PRB of distributed VRB `v` in slot `slot` (TS 36.211 §6.2.3.2).
fn vrb_to_prb(v: usize, slot: usize, n_rb: usize, gap2: bool) -> usize {
    let (gap, nv) = (n_gap(n_rb, gap2), n_vrb(n_rb, gap2));
    let unit = if gap2 { 2 * gap } else { nv };
    let p = match n_rb {
        0..=10 => 1,
        11..=26 => 2,
        27..=63 => 3,
        _ => 4,
    };
    let rows = unit.div_ceil(4 * p) * p;
    let nulls = 4 * rows - unit;
    let (t, base) = (v % unit, unit * (v / unit));
    let n1 = 2 * rows * (t % 2) + t / 2 + base;
    let n2 = rows * (t % 4) + t / 4 + base;
    let mut n = if nulls != 0 && t >= unit - nulls {
        if t % 2 == 1 { n1 - rows } else { n1 - rows + nulls / 2 }
    } else if nulls != 0 && t % 4 >= 2 {
        n2 - nulls / 2
    } else {
        n2
    };
    if slot == 1 {
        n = (n - base + unit / 2) % unit + base;
    }
    if n < nv / 2 { n } else { n + gap - nv / 2 }
}

/// Transport block sizes for broadcast assignments (TS 36.213 Table 7.1.7.2.1-1, columns 2 and 3,
/// and Table 7.1.7.2.3-1).
const TBS_2: [u16; 27] = [32, 56, 72, 104, 120, 144, 176, 224, 256, 296, 328, 376, 440, 488, 552, 600, 632, 696, 776, 840, 904, 1000, 1064, 1128, 1192, 1256, 1480];
const TBS_3: [u16; 27] = [56, 88, 144, 176, 208, 224, 256, 328, 392, 456, 504, 584, 680, 744, 840, 904, 968, 1064, 1160, 1288, 1384, 1480, 1608, 1736, 1800, 1864, 2216];
const TBS_1C: [u16; 32] = [40, 56, 72, 120, 136, 144, 176, 208, 224, 256, 280, 296, 328, 336, 392, 488, 552, 600, 632, 696, 776, 840, 904, 1000, 1064, 1128, 1224, 1288, 1384, 1480, 1608, 1736];

impl Dci {
    /// Payload size in bits: format 1A padded as the common search space requires, or 1C.
    pub fn size(n_rb: usize, format_1c: bool) -> usize {
        if format_1c {
            let n = n_vrb(n_rb, false) / n_step(n_rb);
            usize::from(n_rb >= 50) + bits_for(n * (n + 1) / 2) + 5
        } else {
            let a = bits_for(n_rb * (n_rb + 1) / 2) + 15;
            a + usize::from([12, 14, 16, 20, 24, 26, 32, 40, 44, 56].contains(&a))
        }
    }

    /// An assignment of `len` resource blocks from `start`, for tests and the transmitter.
    pub fn new(n_rb: usize, format_1c: bool, distributed: bool, start: usize, len: usize, mcs: u8, rv: u8) -> Self {
        let r = if format_1c {
            let s = n_step(n_rb);
            riv(start / s, len / s, n_vrb(n_rb, false) / s)
        } else {
            riv(start, len, n_rb)
        };
        Self { format_1c, distributed: distributed || format_1c, gap2: false, riv: r, mcs, rv, n_prb3: true }
    }

    pub fn bits(&self, n_rb: usize) -> Vec<u8> {
        let mut b = Vec::new();
        let mut put = |v: u32, n: usize| b.extend((0..n).rev().map(|i| (v >> i & 1) as u8));
        let rb = bits_for(n_rb * (n_rb + 1) / 2);
        if self.format_1c {
            if n_rb >= 50 {
                put(self.gap2.into(), 1);
            }
            let n = n_vrb(n_rb, false) / n_step(n_rb);
            put(self.riv, bits_for(n * (n + 1) / 2));
            put(self.mcs.into(), 5);
        } else {
            put(1, 1);
            put(self.distributed.into(), 1);
            put(self.riv, rb);
            put(self.mcs.into(), 5);
            put(0, 3);
            put(self.gap2.into(), 1);
            put(self.rv.into(), 2);
            put(self.n_prb3.into(), 2);
        }
        b.resize(Self::size(n_rb, self.format_1c), 0);
        b
    }

    pub fn from_bits(b: &[u8], n_rb: usize, format_1c: bool) -> Option<Self> {
        let mut at = 0;
        let mut get = |n: usize| {
            at += n;
            b[at - n..at].iter().fold(0u32, |v, &x| v << 1 | x as u32)
        };
        if format_1c {
            let gap2 = n_rb >= 50 && get(1) == 1;
            let n = n_vrb(n_rb, false) / n_step(n_rb);
            let riv = get(bits_for(n * (n + 1) / 2));
            return Some(Self { format_1c, distributed: true, gap2, riv, mcs: get(5) as u8, rv: 0, n_prb3: false });
        }
        if get(1) != 1 {
            return None; // format 0
        }
        let distributed = get(1) == 1;
        let riv = get(bits_for(n_rb * (n_rb + 1) / 2));
        let mcs = get(5) as u8;
        get(3);
        let gap2 = get(1) == 1 && distributed && n_rb >= 50;
        Some(Self { format_1c, distributed, gap2, riv, mcs, rv: get(2) as u8, n_prb3: get(2) & 1 == 1 })
    }

    /// The physical resource blocks of each slot, if the allocation fits the bandwidth.
    pub fn prbs(&self, n_rb: usize) -> Option<[Vec<usize>; 2]> {
        let (start, len, limit) = if self.format_1c {
            let s = n_step(n_rb);
            let (a, l) = from_riv(self.riv, n_vrb(n_rb, false) / s);
            (a * s, l * s, n_vrb(n_rb, false))
        } else {
            let (a, l) = from_riv(self.riv, n_rb);
            (a, l, if self.distributed { n_vrb(n_rb, self.gap2) } else { n_rb })
        };
        if start + len > limit || len == 0 {
            return None;
        }
        Some(std::array::from_fn(|slot| {
            let mut p: Vec<usize> = (start..start + len).map(|v| if self.distributed { vrb_to_prb(v, slot, n_rb, self.gap2) } else { v }).collect();
            p.sort_unstable();
            p
        }))
    }

    /// Transport block size in bits.
    pub fn tbs(&self) -> Option<usize> {
        let t = if self.format_1c { TBS_1C.get(self.mcs as usize) } else if self.n_prb3 { TBS_3.get(self.mcs as usize) } else { TBS_2.get(self.mcs as usize) };
        t.map(|&t| t as usize)
    }

    /// Coded onto `e` PDCCH bits, its CRC masked with `rnti` (TS 36.212 §5.3.3).
    pub fn encode(&self, n_rb: usize, rnti: u16, e: usize) -> Vec<u8> {
        tbcc_encode(&with_crc16(&self.bits(n_rb), rnti), e)
    }
}

/// PDSCH resource elements (symbol, subcarrier) of subframe `sf` on the blocks `prbs` of each
/// slot, from symbol `first`, in mapping order (§6.3.5): reference signals, and the sync signals
/// and PBCH in the centre 72 subcarriers of subframes 0 and 5, left out.
pub(crate) fn pdsch_res(prbs: &[Vec<usize>; 2], first: usize, n_rb: usize, pci: u16, ports: u8, sf: usize) -> Vec<(usize, usize)> {
    let v = pci as usize % 6;
    let centre = 6 * n_rb - 36..6 * n_rb + 36;
    (first..14)
        .flat_map(|l| prbs[l / 7].iter().flat_map(move |&p| (12 * p..12 * p + 12).map(move |k| (l, k))))
        .filter(|&(l, k)| {
            let s = l % 7;
            let crs = match s {
                0 | 4 if ports == 1 => k % 6 == (v + if s == 4 { 3 } else { 0 }) % 6,
                0 | 4 => k % 3 == v % 3,
                1 => ports == 4 && k % 3 == v % 3,
                _ => false,
            };
            let sync = (sf == 0 || sf == 5) && l < 7 && s >= 5 && centre.contains(&k);
            let pbch = sf == 0 && l >= 7 && s < 4 && centre.contains(&k);
            !(crs || sync || pbch)
        })
        .collect()
}

/// DL-SCH channel coding of transport block `a` onto `g` bits (TS 36.212 §5.3.2): CRC-24A, one
/// code block (enough for system information), turbo code, rate matching for `rv`.
pub fn dlsch_encode(a: &[u8], g: usize, rv: usize) -> Option<Vec<u8>> {
    let crc = sdr_dsp::crc::crc24_bits(a.iter().map(|&b| b == 1), CRC24A, 0);
    let b: Vec<u8> = a.iter().copied().chain((0..24).rev().map(|i| (crc >> i & 1) as u8)).collect();
    let k = sdr_dsp::turbo::block_size(b.len())?;
    let filler = k - b.len();
    let c: Vec<u8> = std::iter::repeat_n(0, filler).chain(b).collect();
    Some(sdr_dsp::turbo::rate_match(&sdr_dsp::turbo::encode(&c)?, filler, g, rv))
}

const CRC24A: u32 = 0x86_4CFB;

/// The inverse for a block of `tbs` bits: the block, if its CRC matches.
pub fn dlsch_decode(soft: &[f32], tbs: usize, rv: usize) -> Option<Vec<u8>> {
    let k = sdr_dsp::turbo::block_size(tbs + 24)?;
    let filler = k - tbs - 24;
    let d = sdr_dsp::turbo::rate_recover(soft, k, filler, rv);
    let ok = |c: &[u8]| sdr_dsp::crc::crc24_bits(c[filler..].iter().map(|&b| b == 1), CRC24A, 0) == 0;
    let c = sdr_dsp::turbo::decode([&d[0], &d[1], &d[2]], 8, ok)?;
    Some(c[filler..filler + tbs].to_vec())
}

/// What a cell's System Information Block 1 says about it (TS 36.331 §6.2.2).
#[derive(Clone, Debug, PartialEq)]
pub struct Sib1 {
    /// The networks the cell belongs to: (MCC, MNC) as digit strings, the primary one first.
    pub plmns: Vec<(String, String)>,
    pub tac: u16,
    /// The 28-bit cell identity: eNodeB id (20 bits) and cell (8 bits).
    pub cid: u32,
    pub barred: bool,
    /// Frequency band indicator (1..64).
    pub band: u8,
}

impl Sib1 {
    /// Unaligned PER of a BCCH-DL-SCH message carrying this SIB1, with one scheduling entry,
    /// padded to `bits`.
    pub fn encode(&self, bits: usize) -> Vec<u8> {
        let mut b = Vec::new();
        let mut put = |v: u32, n: usize| b.extend((0..n).rev().map(|i| (v >> i & 1) as u8));
        put(0b01, 2); // c1, systemInformationBlockType1
        put(0, 3); // no p-Max, tdd-Config, nonCriticalExtension
        put(0, 1); // no csg-Identity
        put(self.plmns.len() as u32 - 1, 3);
        for (mcc, mnc) in &self.plmns {
            put(1, 1);
            mcc.bytes().for_each(|d| put((d - b'0').into(), 4));
            put(u32::from(mnc.len() == 3), 1);
            mnc.bytes().for_each(|d| put((d - b'0').into(), 4));
            put(1, 1); // notReserved
        }
        put(self.tac.into(), 16);
        put(self.cid, 28);
        put(u32::from(!self.barred), 1);
        put(0b10, 2); // intraFreqReselection notAllowed, csg-Indication false
        put(0, 1);
        put(70 - 64, 6); // q-RxLevMin -64
        put(self.band as u32 - 1, 6);
        put(0, 5); // one SchedulingInfo
        put(1, 3); // rf16
        put(0, 5); // mapping no further SIBs
        put(3, 3); // ms10
        put(0, 5); // systemInfoValueTag
        b.resize(bits, 0);
        b
    }

    /// Parses the BCCH-DL-SCH message `b` (bits) up to the band indicator.
    pub fn parse(b: &[u8]) -> Option<Self> {
        let mut at = 0;
        let mut get = |n: usize| -> Option<u32> {
            at += n;
            Some(b.get(at - n..at)?.iter().fold(0u32, |v, &x| v << 1 | x as u32))
        };
        if get(2)? != 0b01 {
            return None; // another message (SystemInformation)
        }
        let opt = get(3)?;
        let csg = get(1)? == 1;
        let mut plmns: Vec<(String, String)> = Vec::new();
        let digits = |get: &mut dyn FnMut(usize) -> Option<u32>, n: usize| -> Option<String> { (0..n).map(|_| get(4).filter(|&d| d < 10).map(|d| char::from(b'0' + d as u8))).collect() };
        for _ in 0..=get(3)? {
            let mcc = if get(1)? == 1 { digits(&mut get, 3)? } else { plmns.last()?.0.clone() };
            let n = 2 + get(1)? as usize;
            plmns.push((mcc, digits(&mut get, n)?));
            get(1)?;
        }
        let tac = get(16)? as u16;
        let cid = get(28)?;
        let barred = get(1)? == 0;
        get(2 + if csg { 27 } else { 0 })?;
        let offset = get(1)? == 1;
        get(6 + if offset { 3 } else { 0 } + if opt & 4 != 0 { 6 } else { 0 })?;
        let band = get(6)? as u8 + 1;
        Some(Self { plmns, tac, cid, barred, band })
    }
}

/// Reads SIB1 from subframe 5 of frame `sfn` (even), which starts at `t` in `x` (sampled at
/// [`nfft_for`]`(mib.n_rb)` × 15 kHz, carrier-centred): CFI from the PCFICH, a format 1A or 1C
/// assignment for the SI-RNTI in the PDCCH's common search space, then the PDSCH.
pub fn sib1(fft: &dyn Fft<f32>, x: &[Complex32], t: usize, pci: u16, mib: &Mib, sfn: u16) -> Option<Sib1> {
    let (n_rb, ports, sf) = (mib.n_rb as usize, mib.ports, 5);
    let y = subframe(fft, x, t, n_rb)?;
    let h: Vec<Vec<Vec<Complex32>>> = (0..ports as usize).map(|p| channel(&y, pci, p, sf, n_rb)).collect();
    let soft = |res: &[(usize, usize)]| {
        let r: Vec<Complex32> = res.iter().map(|&(l, k)| y[l][k]).collect();
        demod(&r, |p, i| h[p][res[i].0][res[i].1], ports)
    };
    let reg_res = |regs: &[Reg]| -> Vec<(usize, usize)> { regs.iter().flat_map(|r| r.k.map(|k| (r.l, k))).collect() };
    // PCFICH: the CFI whose codeword correlates best.
    let (pcfich, _) = control(n_rb, pci, mib, 1);
    let mut s = soft(&reg_res(&pcfich));
    descramble(&mut s, &scrambling("pcfich", pci, sf, 0, 32));
    let cfi = (1..=3u8).max_by(|&a, &b| {
        let score = |c: u8| cfi_bits(c).iter().zip(&s).map(|(&b, &v)| if b == 0 { v } else { -v }).sum::<f32>();
        score(a).total_cmp(&score(b))
    })?;
    let symbols = cfi as usize + usize::from(n_rb <= 10);
    let (_, pdcch) = control(n_rb, pci, mib, symbols);
    let quad = quadruplets(pdcch.len(), pci);
    let s = soft(&reg_res(&pdcch));
    let mut z = vec![0f32; s.len()];
    for (j, &q) in quad.iter().enumerate() {
        z[8 * q..8 * q + 8].copy_from_slice(&s[8 * j..8 * j + 8]);
    }
    let c = scrambling("pdcch", pci, sf, 0, z.len());
    descramble(&mut z, &c);
    // Common search space: aggregation 4 and 8 over the first 16 CCEs (TS 36.213 §9.1.1).
    let cces = pdcch.len() / 9;
    let dci = [4usize, 8]
        .into_iter()
        .flat_map(|l| (0..16 / l).map(move |m| (l, l * (m % (cces / l).max(1)))))
        .filter(|&(l, c)| c + l <= cces)
        .flat_map(|(l, c)| [false, true].map(|f| (l, c, f)))
        .find_map(|(l, c, f)| {
            let a = check_crc16(&tbcc_decode(&z[72 * c..72 * (c + l)], Dci::size(n_rb, f) + 16), SI_RNTI)?.to_vec();
            Dci::from_bits(&a, n_rb, f)
        })?;
    let res = pdsch_res(&dci.prbs(n_rb)?, symbols, n_rb, pci, ports, sf);
    let mut s = soft(&res);
    let c = scrambling("pdsch", pci, sf, SI_RNTI, s.len());
    descramble(&mut s, &c);
    // 1C has no RV field: SIB1 cycles through them over four transmissions (TS 36.321 §5.3.1).
    let rv = if dci.format_1c { (3 * (sfn as usize / 2 % 4)).div_ceil(2) % 4 } else { dci.rv as usize };
    Sib1::parse(&dlsch_decode(&s, dci.tbs()?, rv)?)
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

    fn test_sib1() -> Sib1 {
        Sib1 { plmns: vec![("238".into(), "01".into()), ("238".into(), "020".into())], tac: 0x1234, cid: 0x0AB_CDE1, barred: false, band: 20 }
    }

    #[test]
    fn sib1_and_dci_fields_round_trip() {
        let s = test_sib1();
        let b = s.encode(176);
        assert_eq!(Sib1::parse(&b), Some(s.clone()));
        // A SystemInformation message, or one cut short, is not a SIB1.
        assert_eq!(Sib1::parse(&[&[0, 0][..], &b[2..]].concat()), None);
        assert_eq!(Sib1::parse(&b[..60]), None);
        // DCI sizes for 1.4 to 20 MHz (format 1A padded, as the common search space has them).
        let sizes: Vec<usize> = [6, 15, 25, 50, 75, 100].iter().map(|&n| Dci::size(n, false)).collect();
        assert_eq!(sizes, [21, 22, 25, 27, 27, 28]);
        for n_rb in [6usize, 15, 25, 50, 100] {
            for (f1c, dist) in [(false, false), (false, true), (true, true)] {
                let d = Dci::new(n_rb, f1c, dist, 2, 4, 3, 1);
                let back = Dci::from_bits(&d.bits(n_rb), n_rb, f1c).unwrap();
                assert_eq!((back.riv, back.mcs, back.distributed), (d.riv, d.mcs, d.distributed), "{n_rb} {f1c}");
                let p = back.prbs(n_rb).unwrap();
                for slot in &p {
                    assert_eq!(slot.len(), 4);
                    assert!(slot.iter().all(|&b| b < n_rb) && slot.windows(2).all(|w| w[0] < w[1]), "{n_rb} {f1c} {dist}: {p:?}");
                }
                if !dist {
                    assert_eq!(p[0], p[1]);
                }
            }
        }
        // An allocation beyond the distributed blocks (24 of 25 here) is refused.
        assert_eq!(Dci { distributed: true, ..Dci::new(25, false, false, 20, 5, 0, 0) }.prbs(25), None);
    }

    #[test]
    fn dlsch_needs_its_crc() {
        let a = test_sib1().encode(176);
        let e = dlsch_encode(&a, 800, 0).unwrap();
        let soft: Vec<f32> = e.iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
        assert_eq!(dlsch_decode(&soft, 176, 0), Some(a.clone()));
        assert_eq!(dlsch_decode(&soft, 176, 2), None);
        // The same block with its CRC off by one bit never passes.
        let crc = sdr_dsp::crc::crc24_bits(a.iter().map(|&b| b == 1), CRC24A, 0) ^ 1;
        let c: Vec<u8> = std::iter::repeat_n(0, 8).chain(a.iter().copied()).chain((0..24).rev().map(|i| (crc >> i & 1) as u8)).collect();
        let bad = sdr_dsp::turbo::rate_match(&sdr_dsp::turbo::encode(&c).unwrap(), 8, 800, 0);
        assert_eq!(dlsch_decode(&bad.iter().map(|&b| 1.0 - 2.0 * b as f32).collect::<Vec<f32>>(), 176, 0), None);
    }

    #[test]
    fn sib1_from_a_generated_cell() {
        let sib = test_sib1();
        let cases = [(17u16, 1u8, false, false, false, 2u8), (152, 2, true, true, false, 2), (431, 4, false, true, true, 3), (5, 2, false, false, false, 3)];
        for (pci, ports, f1c, dist, ext, cfi) in cases {
            let mib = Mib { n_rb: 6, phich_extended: ext, phich_ng_sixths: 6, sfn: 0, ports };
            // 176 bits: MCS 3 in the N_PRB = 3 column (1A), or TBS index 6 (1C).
            let dci = Dci::new(6, f1c, dist, 2, 4, if f1c { 6 } else { 3 }, 1);
            let tx = |rnti| crate::synth::Sib1Tx { tb: sib.encode(176), dci, rnti, cfi, cces: 4 };
            let rx = LteRx::default();
            let fft = FftPlanner::new().plan_fft_forward(NFFT);
            let look = |x: &[Complex32]| {
                let f = rx.search(&x[..BLOCK])?;
                let shifted: Vec<Complex32> = x.iter().enumerate().map(|(n, &v)| v * Complex32::from_polar(1.0, (-TAU * f.exact_hz * n as f64 / RATE % TAU) as f32)).collect();
                let m = f.pbch?.mib?;
                // Subframe 5 of this frame, or of the next if this one is odd; subframe 0 starts
                // 6.5 symbols before its PSS window.
                let odd = m.sfn as usize % 2;
                sib1(fft.as_ref(), &shifted, f.sf0 - 832 + HALF + 2 * HALF * odd, f.pci, &m, m.sfn + odd as u16)
            };
            let x = crate::synth::lte_sib1(pci, &mib, &tx(SI_RNTI), 40, 3, 2_500.0, 10.0, pci as u64);
            assert_eq!(look(&x[19_200 - 500..]).as_ref(), Some(&sib), "PCI {pci}, {ports} ports, 1C {f1c}");
            // Another RNTI's assignment is not system information.
            let x = crate::synth::lte_sib1(pci, &mib, &tx(0x1234), 40, 3, 2_500.0, 10.0, pci as u64);
            assert_eq!(look(&x[19_200 - 500..]), None, "PCI {pci}");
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
    fn exact_offsets_are_right_in_weak_blocks() {
        // Each weak block lands on the right multiple of 200 Hz by itself (the reference signals
        // pick it); one that did not is moved back by `resolve`.
        let rx = LteRx::default();
        let (mut found, mut wrong, mut coarse_off) = (0, 0, 0);
        for (pci, off) in [(5u16, 1_234.0), (300, -7_960.0), (77, 15_090.0), (431, 20_500.0)] {
            let x = crate::synth::lte(pci, 4, off, 0.0, pci as u64);
            for start in [500, 6_000, 12_000, 18_000] {
                let Some(f) = rx.search(&x[start..start + BLOCK]) else { continue };
                found += 1;
                wrong += usize::from((f.exact_hz - off).abs() > 30.0);
                // The coarse estimate alone would have picked the wrong multiple here.
                coarse_off += usize::from((f.coarse_hz - off).abs() > AMBIGUITY_HZ / 2.0);
            }
        }
        assert!(found >= 12 && wrong == 0 && coarse_off > 0, "{found} found, {wrong} wrong, {coarse_off} coarse off");
        assert_eq!(resolve(&[1090.0, 1095.0 + 200.0, 1085.0, 1080.0 - 400.0]), [1090.0, 1095.0, 1085.0, 1080.0]);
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
