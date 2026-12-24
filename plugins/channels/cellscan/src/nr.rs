//! 5G NR (FR1) SS/PBCH block search: the PSS (three m-sequences) gives N_ID2, timing and the
//! carrier offset, the SSS two symbols later gives N_ID1, so the PCI (0..1008), and its resource
//! elements give SS-RSRP; the PBCH around them carries the MIB. Works at 256 samples per symbol,
//! 3.84 MS/s for 15 kHz subcarriers and 7.68 MS/s for 30 kHz. Written from 3GPP TS 38.211
//! §7.4.2.2, §7.4.2.3 (sequences), §7.3.3 and §7.4.1.4 (PBCH and its DM-RS) and §7.4.3 (SS/PBCH
//! block layout), TS 38.212 §7.1 (PBCH coding), TS 38.331 §6.2.2 (the MIB) and TS 38.101-1
//! §5.4.3 (the GSCN synchronisation raster).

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
    /// The MIB, when the PBCH passed its CRC.
    pub mib: Option<Mib>,
}

/// SSB bursts repeat every 20 ms when a phone first looks for a cell.
pub const PERIOD_S: f64 = 0.02;

/// Widest carrier offset searched: a ±25 ppm radio at 3.8 GHz (top of n78), whatever the SCS.
pub const MAX_OFFSET_HZ: f64 = 100e3;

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
        let step = self.scs / 3.0;
        let steps = (MAX_OFFSET_HZ / step).ceil() as i64;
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
        let pci = 3 * nid1 + r as u16;
        // The PBCH symbols, on the finer offset.
        let y: Vec<Vec<Complex32>> = (1..4)
            .map(|l| {
                let mut s = shift(t + l * SYMBOL, off);
                self.fft256.process(&mut s);
                s
            })
            .collect();
        let mib = pbch(|(l, k)| y[l - 1][bin(k)], pci);
        Some(Found { pci, offset_hz: off, ss_rsrp_db: 10.0 * rsrp.max(1e-20).log10(), mib })
    }
}

/// Master Information Block (TS 38.331 §6.2.2) with the PBCH's own timing bits (TS 38.212 §7.1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mib {
    /// System frame number (0..1023): six bits from the MIB, four from the PBCH.
    pub sfn: u16,
    pub half_frame: bool,
    /// SS/PBCH block index: its two low bits (up to four blocks, below 3 GHz) or three (eight).
    pub ssb_index: u8,
    /// subCarrierSpacingCommon in kHz: 15 or 30 (FR1).
    pub scs_common_khz: u8,
    /// k_SSB (0..23): ssb-SubcarrierOffset and the PBCH's high bit.
    pub k_ssb: u8,
    /// dmrs-TypeA-Position: 2 or 3.
    pub dmrs_typea_pos: u8,
    /// pdcch-ConfigSIB1: controlResourceSetZero and searchSpaceZero.
    pub coreset0: u8,
    pub searchspace0: u8,
    pub cell_barred: bool,
    /// intraFreqReselection: allowed.
    pub intra_freq_reselection: bool,
}

/// PBCH payload interleaver pattern G(j) (TS 38.212 Table 7.1.1-1).
const G: [usize; 32] = [16, 23, 18, 17, 8, 30, 10, 6, 24, 7, 0, 5, 3, 2, 1, 4, 9, 11, 12, 13, 14, 15, 19, 20, 21, 22, 25, 26, 27, 28, 29, 31];
/// CRC-24C (TS 38.212 §5.1).
const CRC24C: u32 = 0xB2_B117;
/// Bits on the PBCH of one SS/PBCH block.
const E: usize = 864;

/// Interleaved position of each payload bit (§7.1.1): SFN bits, half frame, the three bits after
/// it, the rest.
fn order() -> [usize; 32] {
    let (mut sfn, mut ssb, mut other) = (0..10, 11..14, 14..32);
    std::array::from_fn(|i| {
        G[match i {
            1..=6 | 24..=27 => sfn.next(),
            28 => Some(10),
            29..=31 => ssb.next(),
            _ => other.next(),
        }
        .unwrap_or(0)]
    })
}

/// Payload scrambling (§7.1.2) for blocks up to eight per half frame: all but the 2nd and 3rd
/// lowest SFN bits and the half-frame bit, from `v` = SFN bits 2..1.
fn scramble(a: &mut [u8], pci: u16, v: usize) {
    let c = crate::lte::gold(pci as u32, 4 * 29);
    let keep = [G[7], G[8], G[10]];
    for (j, b) in a.iter_mut().enumerate().filter(|(i, _)| !keep.contains(i)).map(|(_, b)| b).enumerate() {
        *b ^= c[j + v * 29];
    }
}

fn polar() -> sdr_dsp::polar::Polar {
    sdr_dsp::polar::Polar::new(56, E, 9, true)
}

/// The 864 PBCH bits of `mib` for `pci`, after both scramblings. Up to four blocks per half frame
/// unless `mib.ssb_index` ≥ 4.
pub fn pbch_encode(mib: &Mib, pci: u16) -> Vec<u8> {
    let fields: [(u32, usize); 14] = [
        (0, 1),
        (mib.sfn as u32 >> 4, 6),
        ((mib.scs_common_khz == 30) as u32, 1),
        (mib.k_ssb as u32 & 15, 4),
        ((mib.dmrs_typea_pos == 3) as u32, 1),
        (mib.coreset0 as u32, 4),
        (mib.searchspace0 as u32, 4),
        (!mib.cell_barred as u32, 1),
        (!mib.intra_freq_reselection as u32, 1),
        (0, 1),
        (mib.sfn as u32 & 15, 4),
        (mib.half_frame as u32, 1),
        (mib.k_ssb as u32 >> 4, 1),
        (0, 2),
    ];
    let raw: Vec<u8> = fields.iter().flat_map(|&(v, n)| (0..n).rev().map(move |i| (v >> i & 1) as u8)).collect();
    let mut a = [0u8; 32];
    for (i, &o) in order().iter().enumerate() {
        a[o] = raw[i];
    }
    scramble(&mut a, pci, (mib.sfn as usize >> 1) & 3);
    let crc = sdr_dsp::crc::crc24_bits(a.iter().map(|&b| b == 1), CRC24C, 0);
    let c: Vec<u8> = a.iter().copied().chain((0..24).map(|i| (crc >> (23 - i) & 1) as u8)).collect();
    let s = crate::lte::gold(pci as u32, 8 * E);
    let v = mib.ssb_index as usize & 7;
    polar().encode(&c).iter().enumerate().map(|(i, &b)| b ^ s[i + v * E]).collect()
}

/// PBCH soft bits (positive = 0) of the block whose DM-RS is `issb` (§7.4.1.4.1: i_SSB plus 4 in
/// a second half frame, or the three low bits of the index) → the MIB, if a CRC matches.
pub fn pbch_decode(soft: &[f32], pci: u16, issb: u8) -> Option<Mib> {
    let s = crate::lte::gold(pci as u32, 8 * E);
    let code = polar();
    let ok = |c: &[u8]| sdr_dsp::crc::crc24_bits(c[..32].iter().map(|&b| b == 1), CRC24C, 0) == c[32..].iter().fold(0u32, |v, &b| v << 1 | b as u32);
    // Up to four blocks per half frame scramble with the two low bits, else with three.
    let mut tries = vec![issb as usize & 3];
    if issb >= 4 {
        tries.push(issb as usize);
    }
    tries.into_iter().find_map(|v| {
        let llr: Vec<f32> = soft.iter().enumerate().map(|(i, &x)| if s[i + v * E] == 1 { -x } else { x }).collect();
        let mut a = code.decode(&llr, 8, ok)?;
        let sfn_bits = (a[G[7]] << 1 | a[G[8]]) as usize;
        scramble(&mut a[..32], pci, sfn_bits);
        let o = order();
        let f = |r: std::ops::Range<usize>| r.fold(0u16, |v, i| v << 1 | a[o[i]] as u16);
        (f(0..1) == 0).then(|| Mib {
            sfn: f(1..7) << 4 | f(24..28),
            half_frame: f(28..29) == 1,
            ssb_index: v as u8,
            scs_common_khz: if f(7..8) == 1 { 30 } else { 15 },
            k_ssb: (f(29..30) << 4 | f(8..12)) as u8,
            dmrs_typea_pos: 2 + f(12..13) as u8,
            coreset0: f(13..17) as u8,
            searchspace0: f(17..21) as u8,
            cell_barred: f(21..22) == 0,
            intra_freq_reselection: f(22..23) == 0,
        })
    })
}

/// The DM-RS index of a block: i_SSB plus 4 in a second half frame (up to four blocks), else i_SSB.
pub fn issb(mib: &Mib) -> u8 {
    if mib.ssb_index < 4 { mib.ssb_index + 4 * mib.half_frame as u8 } else { mib.ssb_index }
}

/// PBCH DM-RS sequence for `issb` (§7.4.1.4.1).
pub fn dmrs(pci: u16, issb: u8) -> Vec<Complex32> {
    let i = issb as u32 + 1;
    let c = crate::lte::gold((1 << 11) * i * (pci as u32 / 4 + 1) + (1 << 6) * i + pci as u32 % 4, 288);
    let r = std::f32::consts::FRAC_1_SQRT_2;
    (0..144).map(|m| Complex32::new(r * (1.0 - 2.0 * c[2 * m] as f32), r * (1.0 - 2.0 * c[2 * m + 1] as f32))).collect()
}

/// A resource element of an SS/PBCH block: (symbol, subcarrier).
pub type Re = (usize, usize);

/// PBCH data and DM-RS resource elements (symbols 1..=3) in mapping order (§7.4.3.1).
pub fn pbch_res(pci: u16) -> (Vec<Re>, Vec<Re>) {
    (1..4).flat_map(|l| (0..240).filter(move |&k| l != 2 || !(48..192).contains(&k)).map(move |k| (l, k))).partition(|&(_, k)| k % 4 != pci as usize % 4)
}

/// The MIB from the PBCH resource elements `y(l, k)`: the DM-RS index that fits best, the channel
/// from it (linear between DM-RS of a symbol), then the PBCH.
fn pbch(y: impl Fn(Re) -> Complex32, pci: u16) -> Option<Mib> {
    let (data, dm) = pbch_res(pci);
    let z = |issb: u8| -> Vec<Complex32> { dm.iter().zip(dmrs(pci, issb)).map(|(&p, r)| y(p) * r.conj()).collect() };
    // Neighbouring DM-RS see nearly the same channel: their products add up for the right sequence.
    let score = |issb: u8| -> f32 { z(issb).windows(2).zip(dm.windows(2)).filter(|(_, d)| d[0].0 == d[1].0).map(|(w, _)| (w[0] * w[1].conj()).re).sum() };
    let issb = (0..8u8).max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
    let z = z(issb);
    let soft: Vec<f32> = data
        .iter()
        .flat_map(|&(l, k)| {
            let pts: Vec<(usize, Complex32)> = dm.iter().zip(&z).filter(|(d, _)| d.0 == l).map(|(d, &v)| (d.1, v)).collect();
            let j = pts.iter().rposition(|p| p.0 <= k).unwrap_or(0).min(pts.len() - 2);
            let ((k0, h0), (k1, h1)) = (pts[j], pts[j + 1]);
            let h = h0 + (h1 - h0) * ((k as f32 - k0 as f32) / (k1 - k0) as f32);
            let v = y((l, k)) * h.conj();
            [v.re, v.im]
        })
        .collect();
    pbch_decode(&soft, pci, issb)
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

    fn mib() -> Mib {
        Mib { sfn: 700, half_frame: false, ssb_index: 0, scs_common_khz: 30, k_ssb: 19, dmrs_typea_pos: 3, coreset0: 12, searchspace0: 5, cell_barred: false, intra_freq_reselection: true }
    }

    #[test]
    fn finds_a_generated_ssb_and_its_mib() {
        for (pci, scs, off, ssb_index, half_frame) in [(0u16, 15e3, 0.0, 0u8, false), (500, 15e3, -23_456.0, 3, true), (1007, 30e3, 41_000.0, 6, true)] {
            let rx = NrRx::new(scs);
            let mib = Mib { ssb_index, half_frame, ..mib() };
            let x = crate::synth::nr(pci, scs, &mib, 3, off, 0.0, pci as u64 + 3);
            let f = rx.search(&x[12_345..12_345 + rx.block()]).unwrap_or_else(|| panic!("PCI {pci}: not found"));
            assert_eq!(f.pci, pci);
            assert!((f.offset_hz - off).abs() < 300.0, "PCI {pci}: {} Hz", f.offset_hz);
            // The block found is the second one: two frames on.
            assert_eq!(f.mib, Some(Mib { sfn: 702, ..mib }), "PCI {pci}");
        }
        let rx = NrRx::new(15e3);
        let mut rng = crate::synth::Rng::new(8);
        let noise: Vec<Complex32> = (0..rx.block()).map(|_| rng.gauss(1.0)).collect();
        assert_eq!(rx.search(&noise), None);
    }

    #[test]
    fn finds_an_ssb_a_cheap_clock_puts_far_off() {
        // −15 ppm at 3.5 GHz is +52 kHz; ±25 ppm at 3.8 GHz is ±95 kHz; 15 kHz SCS at 2.7 GHz ±67 kHz.
        for (pci, scs, off) in [(17u16, 30e3, 52_000.0), (600, 30e3, -97_000.0), (901, 15e3, 50_000.0), (44, 15e3, -67_000.0)] {
            let rx = NrRx::new(scs);
            let x = crate::synth::nr(pci, scs, &mib(), 2, off, 10.0, pci as u64);
            let f = rx.search(&x[5_000..5_000 + rx.block()]).unwrap_or_else(|| panic!("PCI {pci} at {off} Hz: not found"));
            assert_eq!(f.pci, pci);
            assert!((f.offset_hz - off).abs() < 300.0, "PCI {pci}: {} Hz, want {off}", f.offset_hz);
        }
    }

    /// A real capture: `NR_CS8` = signed 8-bit IQ (HackRF), `NR_RATE` its rate (default 8 MS/s),
    /// `NR_SCS_KHZ` 30 (default) or 15. Prints every block's cell, then runs the live channel and
    /// its speed against real time.
    #[test]
    #[ignore]
    fn real_capture() {
        use sdr_plugin_api::RxChannelPlugin;
        let Ok(path) = std::env::var("NR_CS8") else { return };
        let env = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (rate, scs) = (env("NR_RATE", 8e6), env("NR_SCS_KHZ", 30.0));
        let iq: Vec<Complex32> = std::fs::read(path).unwrap().as_chunks::<2>().0.iter().map(|&[i, q]| Complex32::new(i as i8 as f32, q as i8 as f32) / 128.0).collect();
        let tech = if scs == 30.0 { "nr30" } else { "nr15" };
        let (step, len) = ((rate * PERIOD_S) as usize, (rate * 0.025) as usize);
        let mut found = 0;
        for (i, from) in (0..iq.len().saturating_sub(len)).step_by(step).enumerate() {
            if let Some(cell) = crate::detect(tech, &iq[from..from + len], rate, 0.0) {
                found += 1;
                println!("block {i}: {cell}");
            }
        }
        println!("{found} of {} blocks found a cell", iq.len() / step);
        let mut ch = crate::CellScan { kind: "nr" }.create(serde_json::json!({ "scs_khz": scs }), rate).unwrap();
        let mut out = sdr_plugin_api::ChannelOutput::default();
        let t = std::time::Instant::now();
        for c in iq.chunks(65_536) {
            ch.process(c, &mut out);
        }
        let secs = t.elapsed().as_secs_f64();
        println!("live channel: {:.2} s for {:.2} s of signal ({:.0} % of real time), {} events", secs, iq.len() as f64 / rate, 100.0 * secs * rate / iq.len() as f64, out.events.len());
    }

    #[test]
    fn pbch_round_trip_and_bad_cases() {
        for (sfn, pci, ssb_index, half_frame) in [(0u16, 0u16, 0u8, false), (513, 301, 2, true), (1023, 1007, 7, false)] {
            let mib = Mib { sfn, ssb_index, half_frame, cell_barred: true, ..mib() };
            let soft: Vec<f32> = pbch_encode(&mib, pci).iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
            assert_eq!(pbch_decode(&soft, pci, issb(&mib)), Some(mib));
            // Another cell's scrambling, or a flipped CRC bit, fails.
            assert_eq!(pbch_decode(&soft, pci + 1, issb(&mib)), None);
            let s = crate::lte::gold(pci as u32, 8 * E);
            let v = ssb_index as usize * E;
            let llr: Vec<f32> = soft.iter().enumerate().map(|(i, &x)| if s[i + v] == 1 { -x } else { x }).collect();
            let mut c = polar().decode(&llr, 1, |_| true).unwrap();
            c[40] ^= 1;
            let wrong: Vec<f32> = polar().encode(&c).iter().enumerate().map(|(i, &b)| 1.0 - 2.0 * (b ^ s[i + v]) as f32).collect();
            assert_eq!(pbch_decode(&wrong, pci, issb(&mib)), None);
        }
        let mut rng = crate::synth::Rng::new(9);
        let noise: Vec<f32> = (0..E).map(|_| rng.gauss(1.0).re).collect();
        assert_eq!(pbch_decode(&noise, 5, 0), None);
    }
}
