//! Transmitter side, for tests: a GSM C0 carrier (FCCH, SCH, BCCH and filler bursts) and LTE
//! PSS/SSS frames, at a chosen carrier offset and noise level.

use crate::{gsm, lte, nr, umts};
use num_complex::Complex32;
use rustfft::FftPlanner;
use std::f64::consts::{PI, TAU};

/// Small deterministic noise source.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn bit(&mut self) -> u8 {
        (self.uniform() < 0.5) as u8
    }

    /// Complex Gaussian with total power `p`.
    pub fn gauss(&mut self, p: f64) -> Complex32 {
        let (u, v) = (self.uniform().max(1e-300), self.uniform());
        Complex32::from_polar(((-p * u.ln()).sqrt()) as f32, (TAU * v) as f32)
    }
}

/// Abramowitz–Stegun 7.1.26 (error < 1.5e-7).
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let y = 1.0 - t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429)))) * (-x * x).exp();
    y.copysign(x)
}

/// Phase share (0..1) a GMSK symbol has contributed `x` symbols after its centre: the integral of
/// the BT 0.3 Gaussian-filtered rectangular frequency pulse (TS 45.004 §2.5).
fn pulse_integral(x: f64) -> f64 {
    let s = 2f64.ln().sqrt() / (TAU * 0.3);
    let psi = |y: f64| y * 0.5 * (1.0 + erf(y / s / 2f64.sqrt())) + s * (-(y / s).powi(2) / 2.0).exp() / (TAU).sqrt();
    psi(x + 0.5) - psi(x - 0.5)
}

/// GMSK at `rate` with a carrier `offset_hz`: differential encoding, a_i = 1 - 2 d'_i, +π/2 per +1.
pub fn gmsk(bits: &[u8], rate: f64, offset_hz: f64) -> Vec<Complex32> {
    let a: Vec<f64> = bits.iter().enumerate().map(|(i, &b)| 1.0 - 2.0 * (b ^ if i > 0 { bits[i - 1] } else { 1 }) as f64).collect();
    let sps = rate / gsm::SYMBOL_RATE;
    let n = (bits.len() as f64 * sps) as usize;
    let (mut cum, mut lo) = (0.0, 0usize);
    (0..n)
        .map(|i| {
            let x = i as f64 / sps;
            while (lo as f64) < x - 3.0 {
                cum += a[lo];
                lo += 1;
            }
            let near: f64 = (lo..((x + 3.0) as usize).min(a.len())).map(|k| a[k] * pulse_integral(x - k as f64)).sum();
            let ph = PI / 2.0 * (cum + near) + TAU * offset_hz * i as f64 / rate;
            Complex32::from_polar(1.0, (ph % TAU) as f32)
        })
        .collect()
}

/// A normal burst around 116 data bits (TS 45.002 §5.2.3).
fn normal(data: &[u8], tsc: &[u8; 26]) -> Vec<u8> {
    [&[0, 0, 0][..], &data[..58], tsc, &data[58..], &[0, 0, 0]].concat()
}

/// Bits of a C0 carrier: `frames` TDMA frames from `first_fn`, timeslot 0 per the 51-multiframe
/// (FCCH, SCH, BCCH carrying `si` in turn), everything else random normal bursts.
pub fn c0_bits(bsic: u8, si: &[[u8; 23]], first_fn: u32, frames: u32, rng: &mut Rng) -> Vec<u8> {
    let tsc = &gsm::TSC[(bsic & 7) as usize];
    let mut out = Vec::new();
    for f in first_fn..first_fn + frames {
        let t3 = f % 51;
        for ts in 0..8 {
            let mut random = |n: usize| (0..n).map(|_| rng.bit()).collect::<Vec<u8>>();
            let burst = match (ts, t3) {
                (0, 0 | 10 | 20 | 30 | 40) => vec![0; 148],
                (0, 1 | 11 | 21 | 31 | 41) => {
                    let e = gsm::sch_encode(&gsm::Sch::from_fn(bsic, f));
                    [&[0, 0, 0][..], &e[..39], &gsm::SCH_TRAINING, &e[39..], &[0, 0, 0]].concat()
                }
                (0, 2..=5) => {
                    let b = gsm::block_encode(&si[(f / 51) as usize % si.len()])[(t3 - 2) as usize];
                    normal(&[&b[..57], &[1], &[1], &b[57..]].concat(), tsc)
                }
                _ => normal(&random(116), tsc),
            };
            out.extend(burst);
            out.extend(random(if ts % 4 == 0 { 9 } else { 8 }));
        }
    }
    out
}

/// A C0 carrier at `rate`, `offset_hz` from the channel centre, with noise for `snr_db`.
pub fn c0(bsic: u8, si: &[[u8; 23]], frames: u32, rate: f64, offset_hz: f64, snr_db: f64, seed: u64) -> Vec<Complex32> {
    let mut rng = Rng::new(seed);
    let bits = c0_bits(bsic, si, 1000 * 51 + 37, frames, &mut rng);
    let p = 10f64.powf(-snr_db / 10.0);
    gmsk(&bits, rate, offset_hz).into_iter().map(|s| s * 0.5 + rng.gauss(p) * 0.5).collect()
}

/// LTE frames at 1.92 MS/s for `pci` with one antenna port and a 10 MHz MIB; see [`lte_cell`].
pub fn lte(pci: u16, frames: usize, offset_hz: f64, snr_db: f64, seed: u64) -> Vec<Complex32> {
    let mib = lte::Mib { n_rb: 50, phich_extended: false, phich_ng_sixths: 6, sfn: 0, ports: 1 };
    lte_cell(pci, &mib, 100, frames, offset_hz, snr_db, seed)
}

/// LTE frames from system frame `first_sfn`, the centre 6 resource blocks at 1.92 MS/s: PSS and
/// SSS, reference signals and the PBCH carrying `mib` (its SFN replaced per frame) on
/// `mib.ports` antenna ports, each through its own flat channel, random QPSK on the rest of port 0;
/// then the offset and noise.
pub fn lte_cell(pci: u16, mib: &lte::Mib, first_sfn: u16, frames: usize, offset_hz: f64, snr_db: f64, seed: u64) -> Vec<Complex32> {
    let mut rng = Rng::new(seed);
    let ifft = FftPlanner::new().plan_fft_inverse(lte::NFFT);
    let (nid1, nid2, ports) = (pci / 3, pci % 3, mib.ports as usize);
    let gain = [Complex32::from_polar(1.0, 0.0), Complex32::from_polar(0.9, 1.0), Complex32::from_polar(0.8, 2.0), Complex32::from_polar(0.9, -1.0)];
    let s2 = std::f32::consts::FRAC_1_SQRT_2;
    let mut out = Vec::new();
    for f in 0..frames {
        let sfn = (first_sfn as usize + f) as u16 % 1024;
        let bits = lte::pbch_encode(&lte::Mib { sfn, ..*mib }, pci);
        let q = 480 * (sfn as usize % 4);
        let d: Vec<Complex32> = (0..240).map(|i| Complex32::new(s2 * (1.0 - 2.0 * bits[q + 2 * i] as f32), s2 * (1.0 - 2.0 * bits[q + 2 * i + 1] as f32))).collect();
        // Transmit diversity (TS 36.211 §6.3.4.3): per RE, the value on each port.
        let mut y = vec![[Complex32::default(); 4]; 240];
        match ports {
            1 => (0..240).for_each(|i| y[i][0] = d[i]),
            2 => (0..240).step_by(2).for_each(|i| {
                (y[i][0], y[i][1], y[i + 1][0], y[i + 1][1]) = (d[i] * s2, -d[i + 1].conj() * s2, d[i + 1] * s2, d[i].conj() * s2);
            }),
            _ => (0..240).step_by(4).for_each(|i| {
                (y[i][0], y[i][2], y[i + 1][0], y[i + 1][2]) = (d[i] * s2, -d[i + 1].conj() * s2, d[i + 1] * s2, d[i].conj() * s2);
                (y[i + 2][1], y[i + 2][3], y[i + 3][1], y[i + 3][3]) = (d[i + 2] * s2, -d[i + 3].conj() * s2, d[i + 3] * s2, d[i + 2].conj() * s2);
            }),
        }
        let res = lte::pbch_res(pci);
        for slot in 0..20 {
            for l in 0..7 {
                let mut grid = [Complex32::default(); 72];
                let mut used = [false; 72];
                let mut put = |k: usize, v: Complex32, used: &mut [bool; 72]| {
                    grid[k] += v;
                    used[k] = true;
                };
                for (p, g) in gain.iter().enumerate().take(ports) {
                    if (p < 2 && (l == 0 || l == 4)) || (p >= 2 && l == 1) {
                        for (k, v) in lte::crs(pci, p, slot, l) {
                            put(k, v * g, &mut used);
                        }
                    }
                }
                match (slot, l) {
                    (0 | 10, 6) => lte::pss(nid2).iter().enumerate().for_each(|(n, &v)| put(n + 5, v, &mut used)),
                    (0 | 10, 5) => lte::sss(nid1, nid2, slot == 10).iter().enumerate().for_each(|(n, &v)| put(n + 5, Complex32::new(v, 0.0), &mut used)),
                    (1, 0..=3) => res.iter().enumerate().filter(|(_, r)| r.0 == l).for_each(|(i, r)| {
                        let v: Complex32 = (0..ports).map(|p| y[i][p] * gain[p]).sum();
                        put(r.1, v, &mut used);
                    }),
                    _ => {}
                }
                // Data everywhere else, except on other ports' reference signals.
                let crs_symbol = (ports > 1 && (l == 0 || l == 4)) || (ports > 2 && l == 1);
                let fixed = matches!((slot, l), (0 | 10, 5 | 6) | (1, 0..=3));
                for (k, g) in grid.iter_mut().enumerate() {
                    if !used[k] && !fixed && !(crs_symbol && k % 3 == pci as usize % 3) {
                        *g = Complex32::new(1.0 - 2.0 * rng.bit() as f32, 1.0 - 2.0 * rng.bit() as f32) * s2;
                    }
                }
                let mut f = vec![Complex32::default(); lte::NFFT];
                for (k, &v) in grid.iter().enumerate() {
                    f[lte::bin72(k)] = v;
                }
                ifft.process(&mut f);
                let cp = if l == 0 { 10 } else { 9 };
                out.extend_from_slice(&f[lte::NFFT - cp..]);
                out.extend(f);
            }
        }
    }
    let scale = (72.0f32).sqrt().recip();
    let p = 10f64.powf(-snr_db / 10.0);
    out.iter().enumerate().map(|(n, &s)| s * scale * Complex32::from_polar(1.0, (TAU * offset_hz * n as f64 / lte::RATE % TAU) as f32) + rng.gauss(p)).collect()
}

/// UMTS downlink chips at 3.84 MS/s for primary scrambling code `psc`: P-SCH and S-SCH (each a
/// tenth of the power, in the first 256 chips of a slot), the CPICH at -10 dB and other channels
/// as noise-like chips, total power 1; then the offset and noise for `snr_db`.
pub fn umts(psc: u16, frames: usize, offset_hz: f64, snr_db: f64, seed: u64) -> Vec<Complex32> {
    let mut rng = Rng::new(seed);
    let code = umts::Codes::default().primary(psc, umts::FRAME);
    let (p, group) = (umts::psc(), &umts::SSC_TABLE[psc as usize / 8]);
    let (a_cpich, a_sch) = ((0.1f32 / 4.0).sqrt(), (0.1f32 / 2.0).sqrt());
    let noise = 10f64.powf(-snr_db / 10.0);
    let mut out = Vec::with_capacity(frames * umts::FRAME);
    for _ in 0..frames {
        for (slot, &k) in group.iter().enumerate() {
            let s = umts::ssc(k as usize);
            for i in 0..umts::SLOT {
                let n = out.len();
                let mut v = Complex32::new(1.0, 1.0) * code[slot * umts::SLOT + i] * a_cpich + rng.gauss(0.88);
                if i < 256 {
                    v += Complex32::new(1.0, 1.0) * (p[i] + s[i]) * a_sch;
                }
                out.push(v * Complex32::from_polar(1.0, (TAU * offset_hz * n as f64 / umts::RATE % TAU) as f32) + rng.gauss(noise));
            }
        }
    }
    out
}

/// NR at 256 samples per symbol for subcarrier spacing `scs`: one SS/PBCH block for `pci` every
/// 20 ms (PSS, SSS, random QPSK for the PBCH), random QPSK over the same 240 subcarriers in every
/// other symbol; then the offset and noise for `snr_db`.
pub fn nr(pci: u16, scs: f64, periods: usize, offset_hz: f64, snr_db: f64, seed: u64) -> Vec<Complex32> {
    let mut rng = Rng::new(seed);
    let ifft = FftPlanner::new().plan_fft_inverse(nr::NFFT);
    let rate = nr::rate(scs);
    // Symbols per half subframe; the first has a longer cyclic prefix.
    let (per_half, long) = if scs > 20e3 { (14, 4) } else { (7, 2) };
    let qpsk = |rng: &mut Rng, n: usize| -> Vec<Complex32> { (0..n).map(|_| Complex32::new(1.0 - 2.0 * rng.bit() as f32, 1.0 - 2.0 * rng.bit() as f32) * std::f32::consts::FRAC_1_SQRT_2).collect() };
    let (pss, sss) = (nr::pss(pci % 3).map(|v| Complex32::new(v, 0.0)), nr::sss(pci / 3, pci % 3).map(|v| Complex32::new(v, 0.0)));
    let mut out = Vec::new();
    for _ in 0..periods {
        for s in 0..(40 * per_half) {
            let mut grid = qpsk(&mut rng, 240);
            match s {
                2 => grid.iter_mut().enumerate().for_each(|(k, v)| *v = if (56..183).contains(&k) { pss[k - 56] } else { Complex32::default() }),
                4 => grid.iter_mut().enumerate().for_each(|(k, v)| match k {
                    56..183 => *v = sss[k - 56],
                    48..56 | 183..192 => *v = Complex32::default(),
                    _ => {}
                }),
                _ => {}
            }
            let sym = nr::symbol(ifft.as_ref(), 0, &grid);
            let cp = 18 + if s % per_half == 0 { long } else { 0 };
            out.extend_from_slice(&sym[nr::NFFT - cp..]);
            out.extend(sym);
        }
    }
    let scale = (240.0f32).sqrt().recip();
    let p = 10f64.powf(-snr_db / 10.0);
    out.iter().enumerate().map(|(n, &s)| s * scale * Complex32::from_polar(1.0, (TAU * offset_hz * n as f64 / rate % TAU) as f32) + rng.gauss(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gmsk_is_constant_envelope_with_quarter_turns() {
        assert!((pulse_integral(5.0) - 1.0).abs() < 1e-6 && pulse_integral(-5.0).abs() < 1e-6);
        assert!((pulse_integral(0.0) - 0.5).abs() < 1e-6);
        // All zeros: a steady tone at +1/4 symbol rate (the FCCH).
        let s = gmsk(&[0; 200], gsm::RATE, 0.0);
        let turn = s[201] * s[199].conj();
        assert!((turn.arg() - std::f32::consts::FRAC_PI_2).abs() < 1e-3, "{turn}");
    }
}
