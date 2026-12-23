//! Second-generation 406 MHz beacons (C/S T.018): a 1 s OQPSK spread-spectrum burst on 406.050 MHz.
//!
//! I and Q each carry 150 bits of 256 chips at 38.4 kchip/s, Q half a chip late: 25 preamble
//! zeros, then the 250 message bits interleaved I0, Q0, I1, … A data 1 inverts the chips. The
//! chips come from the LFSR x^23 + x^18 + 1 started at one of four states (normal or self-test,
//! I or Q). The message is 202 bits and a BCH(250,202) check that corrects up to 6 errors.
//! Spreading codes, BCH generator and field layout follow T.018 as written down in gr-meosar
//! (MIT, © Mike Brown) `core/sgb.c`/`sgb.h`, whose Berlekamp-Massey decoder is ported here; the
//! test vectors are T.018's own (Table 2.2, Appendix B.1), as DEC406_SGB (MIT, © Fabrice Morel)
//! `tests/test_sgb_codec.c` lists them.
//!
//! The receiver: a rise in power starts a search; the first 2048 preamble chips are correlated in
//! 4-chip blocks at every half chip of start time, and an FFT over the blocks finds the carrier
//! (±4.8 kHz around 406.050 MHz). The start is then refined on the whole preamble, each bit is
//! the sum of its chips, and a decision-directed phase loop follows the carrier.

use crate::message::{self, Beacon};
use num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use sdr_dsp::Decimator;
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::sync::Arc;

pub const CHIP_RATE: f64 = 38_400.0;
const CHIPS_PER_BIT: usize = 256;
const BITS_PER_CH: usize = 150;
const PRE_BITS: usize = 25;
pub const MSG_BITS: usize = 250;
const INFO_BITS: usize = 202;
const NCHIPS: usize = BITS_PER_CH * CHIPS_PER_BIT;
/// The SGB carrier (406.050 MHz) above the channel centre (406.031 MHz).
pub const OFFSET_HZ: f64 = 19_000.0;
/// LFSR start states, [normal, self-test] × [I, Q].
const SEEDS: [[u32; 2]; 2] = [[0x00_0001, 0x1A_C1FC], [0x52_C9F0, 0x3C_E928]];
/// BCH(250,202) generator, degree 48.
const G: u64 = 0x1_C7EB_85DF_3C97;
/// Acquisition: preamble chips used, chips per block (FFT input), so 512 blocks.
const ACQ_CHIPS: usize = 2048;
const ACQ_BLOCK: usize = 4;
/// Acquisition peak over the mean FFT bin power.
const ACQ_DETECT: f32 = 30.0;

/// ±1 chips (logic 0 is +1) for a whole burst from `seed`.
pub fn chips(seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..NCHIPS)
        .map(|_| {
            let c = if s & 1 == 1 { -1.0 } else { 1.0 };
            let fb = (s ^ (s >> 18)) & 1;
            s = (s >> 1) | (fb << 22);
            c
        })
        .collect()
}

/// The 48 BCH parity bits of 202 information bits.
pub fn parity(info: &[u8]) -> [u8; 48] {
    let mut b = info.to_vec();
    b.resize(MSG_BITS, 0);
    let r = message::bch_rem(&b, G, 48);
    std::array::from_fn(|i| (r >> (47 - i) & 1) as u8)
}

/// GF(2^8) with the primitive polynomial 0x11D.
struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf {
    fn new() -> Self {
        let (mut exp, mut log, mut x) = ([0u8; 512], [0u8; 256], 1u16);
        for (i, e) in exp.iter_mut().take(255).enumerate() {
            *e = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11D;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Self { exp, log }
    }
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
        }
    }
    fn div(&self, a: u8, b: u8) -> u8 {
        if a == 0 {
            0
        } else {
            self.exp[(self.log[a as usize] as usize + 255 - self.log[b as usize] as usize) % 255]
        }
    }
}

/// Corrects `cw` (250 bits, `cw[0]` the coefficient of x^249) in place: the number of bits
/// fixed, or `None` when there are more errors than the code can find.
pub fn correct(cw: &mut [u8]) -> Option<usize> {
    let gf = Gf::new();
    let mut s = [0u8; 12];
    for (i, _) in cw.iter().enumerate().filter(|b| *b.1 == 1) {
        for (j, sj) in s.iter_mut().enumerate() {
            *sj ^= gf.exp[((249 - i) * (j + 1)) % 255];
        }
    }
    if s.iter().all(|&x| x == 0) {
        return Some(0);
    }
    // Berlekamp-Massey.
    let (mut c, mut b, mut l, mut m, mut bb) = ([0u8; 13], [0u8; 13], 0usize, 1usize, 1u8);
    (c[0], b[0]) = (1, 1);
    for n in 0..12 {
        let mut d = s[n];
        for i in 1..=l {
            d ^= gf.mul(c[i], s[n - i]);
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = gf.div(d, bb);
        let t = c;
        for i in m..13 {
            c[i] ^= gf.mul(coef, b[i - m]);
        }
        if 2 * l <= n {
            (l, b, bb, m) = (n + 1 - l, t, d, 1);
        } else {
            m += 1;
        }
    }
    if l > 6 {
        return None;
    }
    // Chien search over the 250 positions.
    let pos: Vec<usize> = (0..MSG_BITS)
        .filter(|&i| {
            let x = gf.exp[(255 - (249 - i)) % 255];
            let (mut v, mut xp) = (0u8, 1u8);
            for &ck in &c[..=l] {
                v ^= gf.mul(ck, xp);
                xp = gf.mul(xp, x);
            }
            v == 0
        })
        .collect();
    if pos.len() != l {
        return None;
    }
    for &p in &pos {
        cw[p] ^= 1;
    }
    Some(l)
}

const TYPES: [&str; 8] = [
    "second-generation ELT",
    "second-generation EPIRB",
    "second-generation PLB",
    "second-generation ELT (distress tracking)",
    "second-generation beacon (type 4)",
    "second-generation beacon (type 5)",
    "second-generation beacon (type 6)",
    "second-generation system beacon",
];

/// A received message (250 bits after error correction) as a [`Beacon`]. `self_test`: sent with
/// the self-test spreading codes.
pub fn parse(cw: &[u8], self_test: bool) -> Beacon {
    let get = |first: usize, len: usize| message::get(cw, first + 1, len);
    let deg = |sign: usize, d: usize, dlen: usize, max: f64| {
        let v = get(d, dlen) as f64 + get(d + dlen, 15) as f64 / 32_768.0;
        // The "no fix" pattern has 127° and 255°.
        (v <= max).then(|| if cw[sign] == 1 { -v } else { v })
    };
    let (lat, lon) = (deg(43, 44, 7, 90.0), deg(66, 67, 8, 180.0));
    let (lat, lon) = if lat.is_some() && lon.is_some() {
        (lat, lon)
    } else {
        (None, None)
    };
    // 23-hex ID (T.018 Appendix B.2): 1, country, 101, TAC, serial, test flag, vessel ID type and
    // its 44 bits (the last 20 zeroed for an aircraft address).
    let mut id = vec![1u8];
    id.extend_from_slice(&cw[30..40]);
    id.extend_from_slice(&[1, 0, 1]);
    id.extend_from_slice(&cw[0..30]);
    id.push(cw[42]);
    id.extend_from_slice(&cw[90..93]);
    let aircraft = get(90, 3) == 4;
    id.extend((0..44).map(|i| if aircraft && i >= 24 { 0 } else { cw[93 + i] }));
    let hex = |b: &[u8]| {
        b.chunks(4)
            .map(|n| format!("{:X}", message::get(n, 1, 4)))
            .collect::<String>()
    };
    let cancelled = get(154, 4) == 15;
    Beacon {
        message_hex: hex(&[&[0u8, 0][..], cw].concat()),
        hex_id: hex(&id),
        country: get(30, 10) as u16,
        protocol: if cancelled {
            "second-generation beacon, cancellation (switched off)"
        } else {
            TYPES[get(137, 3) as usize]
        },
        self_test: self_test || cw[42] == 1,
        long: true,
        bch1_ok: true,
        bch2_ok: None,
        lat,
        lon,
    }
}

pub struct Receiver {
    dec: Decimator,
    /// Rate after decimation.
    rate: f64,
    /// Mixer bringing 406.050 MHz to 0 Hz, at the input rate.
    nco: Complex64,
    step: Complex64,
    mixed: Vec<Complex32>,
    buf: Vec<Complex32>,
    /// Next 10 ms block to look at, and the first one that may start a new search.
    pos: usize,
    quiet_until: usize,
    bg: f32,
    /// Power of the last five blocks.
    recent: VecDeque<f32>,
    chips: [[Vec<f32>; 2]; 2],
    fft: Arc<dyn Fft<f32>>,
}

impl Receiver {
    pub fn new(input_rate: f64) -> Self {
        let factor = ((input_rate / (4.0 * CHIP_RATE)).floor() as usize).max(1);
        Self {
            dec: Decimator::new(factor),
            rate: input_rate / factor as f64,
            nco: Complex64::new(1.0, 0.0),
            step: Complex64::cis(-TAU * OFFSET_HZ / input_rate),
            mixed: Vec::new(),
            buf: Vec::new(),
            pos: 0,
            quiet_until: 0,
            bg: 0.0,
            recent: VecDeque::new(),
            chips: SEEDS.map(|m| m.map(chips)),
            fft: FftPlanner::new().plan_fft_forward(ACQ_CHIPS / ACQ_BLOCK),
        }
    }

    pub fn process(&mut self, iq: &[Complex32]) -> Vec<Beacon> {
        self.mixed.clear();
        for &z in iq {
            self.mixed
                .push(z * Complex32::new(self.nco.re as f32, self.nco.im as f32));
            self.nco *= self.step;
        }
        self.nco /= self.nco.norm();
        self.dec.process(&self.mixed, &mut self.buf);
        let blk = (0.01 * self.rate) as usize;
        let (pre, burst) = ((0.02 * self.rate) as usize, (1.08 * self.rate) as usize);
        let mut found = Vec::new();
        while self.pos + blk <= self.buf.len() {
            let p = self.buf[self.pos..self.pos + blk]
                .iter()
                .map(|z| z.norm_sqr())
                .sum::<f32>()
                / blk as f32;
            if self.bg == 0.0 {
                self.bg = p;
            }
            let recent = self.recent.iter().sum::<f32>() / self.recent.len().max(1) as f32;
            // shortcut: a burst starts the search where the power doubles over the noise floor and
            // the last 50 ms, so it must stand about 3 dB over everything else in the channel; a
            // continuous search would hear weaker ones at far more CPU.
            if self.pos >= self.quiet_until && p > 2.0 * self.bg && p > 2.0 * recent {
                let from = self.pos.saturating_sub(pre);
                if self.buf.len() < from + 2 * pre + burst {
                    break;
                }
                let b = self.burst(from, 2 * pre);
                // Past this burst, or past the onset that was not one.
                self.quiet_until =
                    self.pos + (if b.is_some() { 1.2 } else { 0.06 } * self.rate) as usize;
                found.extend(b);
            }
            self.bg = if p < self.bg {
                p
            } else {
                self.bg + (p - self.bg) * 0.002
            };
            if self.recent.len() == 5 {
                self.recent.pop_front();
            }
            self.recent.push_back(p);
            self.pos += blk;
        }
        let keep = self.pos.saturating_sub(pre);
        self.buf.drain(..keep);
        self.pos -= keep;
        self.quiet_until = self.quiet_until.saturating_sub(keep);
        found
    }

    /// Searches for a burst starting within `span` samples of `from`.
    fn burst(&self, from: usize, span: usize) -> Option<Beacon> {
        let w = &self.buf[from..];
        let spc = self.rate / CHIP_RATE;
        let n = (ACQ_CHIPS as f64 * spc) as usize;
        let nb = ACQ_CHIPS / ACQ_BLOCK;
        let mut best = (0.0f32, 0usize, 0.0f64, 0usize);
        for (mode, [ci, cq]) in self.chips.iter().enumerate() {
            // The preamble's chips (all data zeros) as the received waveform, sample by sample.
            let refs: Vec<(usize, Complex32)> = (0..n)
                .map(|k| {
                    let t = k as f64 / spc;
                    let q = if t < 0.5 { 0.0 } else { cq[(t - 0.5) as usize] };
                    (
                        (t as usize / ACQ_BLOCK).min(nb - 1),
                        Complex32::new(ci[t as usize], -q),
                    )
                })
                .collect();
            let mut v = vec![Complex32::default(); nb];
            for tau in (0..span).step_by(2) {
                v.fill(Complex32::default());
                for (k, &(b, r)) in refs.iter().enumerate() {
                    v[b] += w[tau + k] * r;
                }
                self.fft.process(&mut v);
                let pw: Vec<f32> = v.iter().map(|c| c.norm_sqr()).collect();
                let mean = pw.iter().sum::<f32>() / nb as f32;
                let (bin, &peak) = pw.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
                if peak / mean > best.0 {
                    let bin = if bin > nb / 2 {
                        bin as f64 - nb as f64
                    } else {
                        bin as f64
                    };
                    best = (
                        peak / mean,
                        tau,
                        bin * CHIP_RATE / ACQ_BLOCK as f64 / nb as f64,
                        mode,
                    );
                }
            }
        }
        let (score, tau, f, mode) = best;
        if score < ACQ_DETECT {
            return None;
        }
        let mut bits = self.demod(w, tau as f64, f, mode)?;
        correct(&mut bits)?;
        Some(parse(&bits, mode == 1))
    }

    /// The 250 message bits of a burst whose first chip starts near `tau` (samples into `w`),
    /// with its carrier `f` Hz off.
    fn demod(&self, w: &[Complex32], tau: f64, f: f64, mode: usize) -> Option<Vec<u8>> {
        let spc = self.rate / CHIP_RATE;
        let len = ((tau + 2.0 * spc) as usize + (NCHIPS as f64 * spc) as usize + 2).min(w.len());
        let mut p = vec![Complex64::default(); len + 1];
        let mut osc = Complex64::new(1.0, 0.0);
        let rot = Complex64::cis(-TAU * f / self.rate);
        for k in 0..len {
            p[k + 1] = p[k] + Complex64::new(w[k].re as f64, w[k].im as f64) * osc;
            osc *= rot;
        }
        let [ci, cq] = &self.chips[mode];
        // Bit `j` of I and of Q (Q turned back by 90°), for a burst starting at sample `t0`.
        let bit = |t0: f64, j: usize| {
            let sum = |a: f64| {
                let (a, b) = (a.round().max(0.0) as usize, (a + spc).round() as usize);
                if b < p.len() {
                    p[b] - p[a]
                } else {
                    Complex64::default()
                }
            };
            let (mut zi, mut zq) = (Complex64::default(), Complex64::default());
            for c in j * CHIPS_PER_BIT..(j + 1) * CHIPS_PER_BIT {
                zi += sum(t0 + c as f64 * spc) * ci[c] as f64;
                zq += sum(t0 + (c as f64 + 0.5) * spc) * cq[c] as f64;
            }
            (zi, zq * Complex64::new(0.0, -1.0))
        };
        // Start time: where the preamble adds up best, within ±1.5 samples.
        let pre = |t0: f64| {
            (0..PRE_BITS)
                .map(|j| bit(t0, j))
                .map(|(a, b)| a + b)
                .collect::<Vec<_>>()
        };
        let power = |z: &[Complex64]| {
            z.windows(2)
                .map(|w| (w[1] * w[0].conj()).norm())
                .sum::<f64>()
        };
        let t0 = (-6..=6)
            .map(|d| tau + d as f64 * 0.25)
            .max_by(|a, b| power(&pre(*a)).total_cmp(&power(&pre(*b))))?;
        let z = pre(t0);
        // Carrier from the preamble: its phase step per bit and its phase.
        let mut w_step = z
            .windows(2)
            .map(|w| w[1] * w[0].conj())
            .sum::<Complex64>()
            .arg();
        let mut theta = z
            .iter()
            .enumerate()
            .map(|(j, z)| z * Complex64::cis(-w_step * j as f64))
            .sum::<Complex64>()
            .arg();
        let mut out = vec![0u8; MSG_BITS];
        for j in 0..BITS_PER_CH {
            let (zi, zq) = bit(t0, j);
            let r = Complex64::cis(-theta);
            let (a, b) = (zi * r, zq * r);
            let (di, dq) = if j < PRE_BITS {
                (1.0, 1.0)
            } else {
                (a.re.signum(), b.re.signum())
            };
            if j >= PRE_BITS {
                let k = 2 * (j - PRE_BITS);
                out[k] = u8::from(di < 0.0);
                out[k + 1] = u8::from(dq < 0.0);
            }
            let e = ((a * di).arg() + (b * dq).arg()) / 2.0;
            w_step += 0.02 * e;
            theta += w_step + 0.3 * e;
        }
        Some(out)
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// A message: `kind` 0 ELT, 1 EPIRB, 2 PLB; the position in the GNSS field; parity added.
    pub fn message(country: u16, tac: u16, serial: u16, kind: u8, lat: f64, lon: f64) -> Vec<u8> {
        let mut b = vec![0u8; INFO_BITS];
        let mut put = |first: usize, len: usize, v: u64| {
            for i in 0..len {
                b[first + i] = (v >> (len - 1 - i) & 1) as u8;
            }
        };
        put(0, 16, tac as u64);
        put(16, 14, serial as u64);
        put(30, 10, country as u64);
        let frac = |v: f64| ((v.abs().fract()) * 32_768.0).round().min(32_767.0) as u64;
        put(43, 1, (lat < 0.0) as u64);
        put(44, 7, lat.abs() as u64);
        put(51, 15, frac(lat));
        put(66, 1, (lon < 0.0) as u64);
        put(67, 8, lon.abs() as u64);
        put(75, 15, frac(lon));
        put(137, 3, kind as u64);
        put(140, 14, 0x3FFF);
        let par = parity(&b);
        b.extend_from_slice(&par);
        b
    }

    /// One burst at 0 Hz (rectangular chips, unit amplitude) at `rate`.
    pub fn burst(bits: &[u8], self_test: bool, rate: f64) -> Vec<Complex32> {
        let seeds = SEEDS[usize::from(self_test)];
        let (ci, cq) = (chips(seeds[0]), chips(seeds[1]));
        let data = |ch: usize, c: usize| {
            let j = c / CHIPS_PER_BIT;
            if j < PRE_BITS {
                1.0
            } else {
                1.0 - 2.0 * bits[2 * (j - PRE_BITS) + ch] as f32
            }
        };
        let n = ((NCHIPS as f64 + 0.5) / CHIP_RATE * rate) as usize;
        let s = std::f32::consts::FRAC_1_SQRT_2;
        (0..n)
            .map(|k| {
                let t = k as f64 * CHIP_RATE / rate;
                let i = (t as usize).min(NCHIPS - 1);
                let q = if t < 0.5 {
                    0.0
                } else {
                    let c = ((t - 0.5) as usize).min(NCHIPS - 1);
                    cq[c] * data(1, c)
                };
                Complex32::new(ci[i] * data(0, i) * s, q * s)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits_of(hex: &str, n: usize) -> Vec<u8> {
        hex.chars()
            .flat_map(|c| {
                let v = c.to_digit(16).unwrap();
                (0..4).rev().map(move |i| (v >> i & 1) as u8)
            })
            .take(n)
            .collect()
    }

    #[test]
    fn spreading_codes_start_as_in_t018() {
        let hex = |seed| {
            chips(seed)[..64]
                .chunks(4)
                .map(|n| format!("{:X}", n.iter().fold(0, |v, &c| v << 1 | u8::from(c < 0.0))))
                .collect::<String>()
        };
        assert_eq!(hex(SEEDS[0][0]), "80000108421284A1");
        assert_eq!(hex(SEEDS[0][1]), "3F8358BAD030F231");
        assert_eq!(hex(SEEDS[1][0]), "0F934A4D4CF3028D");
        assert_eq!(hex(SEEDS[1][1]), "14973DC716CDE124");
    }

    /// T.018 Appendix B.1: parity, 23-hex ID and fields; errors corrected up to 6, not 7.
    #[test]
    fn appendix_b1_message() {
        let info = bits_of(
            "00E608F4C986196188A047C000000000000FFFC0100C1A00960",
            INFO_BITS,
        );
        let par = parity(&info);
        assert_eq!(
            par.chunks(4)
                .map(|n| format!("{:X}", message::get(n, 1, 4)))
                .collect::<String>(),
            "492A4FC57A49"
        );
        let cw = [info, par.to_vec()].concat();
        let b = parse(&cw, false);
        assert_eq!(
            (b.hex_id.as_str(), b.country, b.message_hex.len()),
            ("9934039823D000000000000", 201, 63)
        );
        assert_eq!(
            (message::get(&cw, 1, 16), message::get(&cw, 17, 14)),
            (230, 573)
        );
        let (lat, lon) = (b.lat.unwrap(), b.lon.unwrap());
        // Appendix C's latitude; B.1's longitude field holds 69° plus 287/32768.
        assert!(
            (lat - 48.79315).abs() < 1e-4 && (lon - 69.00876).abs() < 1e-4,
            "{lat} {lon}"
        );
        let mut bad = cw.clone();
        for i in [0, 37, 101, 150, 202, 249] {
            bad[i] ^= 1;
        }
        assert_eq!(correct(&mut bad), Some(6));
        assert_eq!(bad, cw);
        for i in [0, 37, 101, 150, 202, 249, 77] {
            bad[i] ^= 1;
        }
        assert_ne!(correct(&mut bad).map(|_| bad.clone()), Some(cw));
    }
}
