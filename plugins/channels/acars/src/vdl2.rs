//! VDL Mode 2 (ICAO Annex 10 Vol III, 6.4): D8PSK at 10 500 symbols/s on a 25 kHz channel.
//! Burst: 5 ramp-up symbols, the 16-symbol unique word, then — scrambled — a reserved symbol,
//! the 17-bit transmission length, 5 header FEC bits and the Reed-Solomon coded, interleaved
//! AVLC frames (HDLC framing, ISO/IEC 13239). ACARS rides in AVLC frames whose information
//! field starts with FF FF 01.

use crate::rs;
use num_complex::Complex32;
use sdr_dsp::{Decimator, Fir, Resampler};
use std::f32::consts::{FRAC_PI_4, PI};

pub const SYMBOL_RATE: f64 = 10_500.0;
/// Receiver samples per symbol.
const SPS: usize = 8;
const RATE: f64 = SYMBOL_RATE * SPS as f64;
/// Unique word as transmitted tribits (X Y Z, X first).
const UW_BITS: [u8; 16] = [0b000, 0b010, 0b011, 0b110, 0b000, 0b001, 0b101, 0b110, 0b001, 0b100, 0b011, 0b111, 0b101, 0b111, 0b100, 0b010];
/// Phase change in units of π/4 for tribit 4X + 2Y + Z (Gray code, Annex 10 Table 6-1).
const STEP: [u8; 8] = [0, 1, 3, 2, 7, 6, 4, 5];
/// Tribit for a phase change.
const TRIBIT: [u8; 8] = [0, 1, 3, 2, 6, 7, 5, 4];
const HEADER_BITS: usize = 25;
/// Annex 10 6.4.3.1.1.5: parity matrix over R1..R3, TL1..TL17.
const H: [&str; 5] = ["00000000111111111111", "00111111000011111111", "11000111001100001111", "11011011010100110011", "01101001111001010101"];

/// The bit scrambler: 15-stage PN generator X^15 + X + 1, seeded 1101 0010 1011 001 (stage 1 first).
// Feedback from stages 1 and 15, as an off-air recording's headers confirm (testdata/golden.sh).
pub struct Scrambler(u16);

impl Default for Scrambler {
    fn default() -> Self {
        let seed = [1, 1, 0, 1, 0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1u16];
        Self(seed.iter().enumerate().map(|(k, b)| b << k).sum())
    }
}

impl Scrambler {
    pub fn next_bit(&mut self) -> u8 {
        let fb = (self.0 ^ (self.0 >> 14)) & 1;
        self.0 = ((self.0 << 1) | fb) & 0x7FFF;
        fb as u8
    }
}

fn header_parity(bits: &[u8]) -> [u8; 5] {
    H.map(|row| row.bytes().zip(bits).fold(0, |p, (h, b)| p ^ ((h - b'0') & b)))
}

/// Header bits (3 reserved, 17 length lsb first, 5 FEC).
fn header(tl: usize) -> Vec<u8> {
    let mut v = vec![0, 0, 0];
    v.extend((0..17).map(|i| ((tl >> i) & 1) as u8));
    let p = header_parity(&v);
    v.extend(p);
    v
}

/// Transmission length from 25 header bits, after correcting a single bit error.
fn parse_header(bits: &[u8]) -> Option<usize> {
    let mut v = bits[..20].to_vec();
    let calc = header_parity(&v);
    let syn: Vec<u8> = calc.iter().zip(&bits[20..25]).map(|(a, b)| a ^ b).collect();
    if syn.iter().filter(|&&s| s == 1).count() > 1 {
        let col = (0..20).find(|&j| H.iter().zip(&syn).all(|(row, &s)| row.as_bytes()[j] - b'0' == s))?;
        v[col] ^= 1;
    }
    (v[..3] == [0, 0, 0]).then(|| (0..17).map(|i| (v[3 + i] as usize) << i).sum())
}

/// Check octets sent for a block of `n` data octets (the others are erasures at the receiver).
fn checks(n: usize) -> usize {
    match n {
        0..=2 => 0,
        3..=30 => 2,
        31..=67 => 4,
        _ => 6,
    }
}

/// Lengths of the interleaver rows for `octets` data octets.
fn rows(octets: usize) -> Vec<usize> {
    (0..octets.div_ceil(rs::K)).map(|r| (octets - r * rs::K).min(rs::K)).collect()
}

/// Octets on air for the data octets: RS-coded rows of 249, read out column by column.
fn interleave(data: &[u8]) -> Vec<u8> {
    let table: Vec<[u8; rs::N]> = data
        .chunks(rs::K)
        .map(|c| {
            let mut d = [0u8; rs::K];
            d[..c.len()].copy_from_slice(c);
            let mut row = [0u8; rs::N];
            row[..rs::K].copy_from_slice(&d);
            row[rs::K..].copy_from_slice(&rs::parity(&d));
            row
        })
        .collect();
    let lens = rows(data.len());
    let mut out = Vec::new();
    for col in 0..rs::N {
        for (row, &len) in table.iter().zip(&lens) {
            if col < len || (col >= rs::K && col - rs::K < checks(len)) {
                out.push(row[col]);
            }
        }
    }
    out
}

fn air_octets(octets: usize) -> usize {
    rows(octets).iter().map(|&l| l + checks(l)).sum()
}

/// Data octets back from the octets on air; `None` when a row cannot be corrected.
fn deinterleave(air: &[u8], octets: usize) -> Option<Vec<u8>> {
    let lens = rows(octets);
    let mut table = vec![[0u8; rs::N]; lens.len()];
    let mut it = air.iter();
    for col in 0..rs::N {
        for (row, &len) in table.iter_mut().zip(&lens) {
            if col < len || (col >= rs::K && col - rs::K < checks(len)) {
                row[col] = *it.next()?;
            }
        }
    }
    let mut out = Vec::with_capacity(octets);
    for (row, &len) in table.iter_mut().zip(&lens) {
        let c = checks(len);
        if c > 0 {
            let erasures: Vec<usize> = (rs::K + c..rs::N).collect();
            rs::decode(row, &erasures)?;
            // Corrections may not land in the virtual fill.
            if row[len..rs::K].iter().any(|&b| b != 0) {
                return None;
            }
        }
        out.extend_from_slice(&row[..len]);
    }
    Some(out)
}

/// CRC-16 of ISO/IEC 13239 (as X.25): reflected 0x1021, preset and inverted.
pub fn fcs(data: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_lsb(data, 0x8408, 0xFFFF)
}

/// HDLC bit stream (each octet lsb first, zero after five ones) for frames that end in their FCS.
pub fn hdlc_bits(frames: &[Vec<u8>]) -> Vec<u8> {
    let flag = |v: &mut Vec<u8>| v.extend((0..8).map(|i| (0x7Eu8 >> i) & 1));
    let mut v = Vec::new();
    flag(&mut v);
    for f in frames {
        let mut ones = 0;
        for &b in f {
            for i in 0..8 {
                let bit = (b >> i) & 1;
                v.push(bit);
                ones = if bit == 1 { ones + 1 } else { 0 };
                if ones == 5 {
                    v.push(0);
                    ones = 0;
                }
            }
        }
        flag(&mut v);
    }
    v
}

/// Frames between flags whose FCS is good (FCS removed).
pub fn deframe(bits: &[u8]) -> Vec<Vec<u8>> {
    let (mut out, mut cur, mut ones, mut open) = (Vec::new(), Vec::<u8>::new(), 0, false);
    for &b in bits {
        if b == 1 {
            ones += 1;
            if ones > 6 {
                open = false; // abort
            }
            cur.push(1);
            continue;
        }
        match ones {
            5 => {}
            6 => {
                cur.truncate(cur.len().saturating_sub(7));
                if open && cur.len() >= 8 * 11 && cur.len() % 8 == 0 {
                    let bytes: Vec<u8> = cur.chunks(8).map(|c| c.iter().enumerate().map(|(i, b)| b << i).sum()).collect();
                    let n = bytes.len();
                    if fcs(&bytes[..n - 2]).to_le_bytes() == bytes[n - 2..] {
                        out.push(bytes[..n - 2].to_vec());
                    }
                }
                cur.clear();
                open = true;
            }
            _ => cur.push(0),
        }
        ones = 0;
    }
    out
}

/// An AVLC frame. Addresses are 27 bits: 3-bit type (001 aircraft, 100/101 ground station,
/// 111 broadcast) above the 24-bit address.
#[derive(Clone, Debug, PartialEq)]
pub struct Avlc {
    pub dst: u32,
    pub src: u32,
    /// Air/ground status bit of the destination field: set when the sender is on the ground.
    pub ground: bool,
    /// Command/response bit of the source field.
    pub response: bool,
    pub control: u8,
    pub info: Vec<u8>,
}

pub const AIRCRAFT: u32 = 0b001;
pub const GROUND: u32 = 0b100;

/// Four address octets: the 27 bits go out msb first in bits 8..2 of each octet (bit 2 of the
/// first is the status bit), bit 1 is the extension bit.
fn put_addr(v: &mut Vec<u8>, a: u32, status: bool, last: bool) {
    let mut bits: Vec<u8> = (0..27).rev().map(|i| ((a >> i) & 1) as u8).collect();
    bits.insert(0, status as u8);
    for (k, chunk) in bits.chunks(7).enumerate() {
        let o = chunk.iter().enumerate().fold(0u8, |o, (i, &b)| o | (b << (i + 1)));
        v.push(o | (last && k == 3) as u8);
    }
}

fn get_addr(o: &[u8]) -> (u32, bool) {
    let bits: Vec<u8> = o.iter().flat_map(|&b| (1..8).map(move |i| (b >> i) & 1)).collect();
    (bits[1..].iter().fold(0u32, |a, &b| (a << 1) | b as u32), bits[0] == 1)
}

impl Avlc {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::new();
        put_addr(&mut v, self.dst, self.ground, false);
        put_addr(&mut v, self.src, self.response, true);
        v.push(self.control);
        v.extend_from_slice(&self.info);
        let f = fcs(&v);
        v.extend(f.to_le_bytes());
        v
    }

    /// From a frame without its FCS (as [`deframe`] returns it).
    pub fn parse(f: &[u8]) -> Option<Self> {
        if f.len() < 9 || f[3] & 1 != 0 || f[7] & 1 != 1 {
            return None;
        }
        let (dst, ground) = get_addr(&f[..4]);
        let (src, response) = get_addr(&f[4..8]);
        Some(Self { dst, src, ground, response, control: f[8], info: f[9..].to_vec() })
    }

    /// The ACARS block (mode character … BCS) carried in this frame, if any.
    pub fn acars(&self) -> Option<&[u8]> {
        self.info.strip_prefix(&[0xFF, 0xFF, 0x01][..])
    }
}

/// Scrambled burst bits after the unique word, for the bit stream of HDLC frames.
fn burst_bits(stream: &[u8]) -> Vec<u8> {
    let tl = stream.len();
    // Octets go on air least significant bit first.
    let data: Vec<u8> = stream.chunks(8).map(|c| c.iter().enumerate().fold(0, |o, (i, &b)| o | (b << i))).collect();
    let mut bits = header(tl);
    for o in interleave(&data) {
        bits.extend((0..8).map(|i| (o >> i) & 1));
    }
    let mut s = Scrambler::default();
    bits.iter_mut().for_each(|b| *b ^= s.next_bit());
    bits
}

/// Raised-cosine pulse, α = 0.6, `t` in symbols.
fn rc(t: f64) -> f64 {
    let a = 0.6;
    let sinc = if t.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t) };
    let d = 1.0 - (2.0 * a * t).powi(2);
    let c = if d.abs() < 1e-9 { std::f64::consts::PI / 4.0 } else { (std::f64::consts::PI * a * t).cos() / d };
    sinc * c
}

/// Baseband D8PSK burst at `rate` (peak ≈ 1) carrying `frames` (each ending in its FCS).
pub fn modulate(frames: &[Vec<u8>], rate: f64) -> Vec<Complex32> {
    let mut bits = burst_bits(&hdlc_bits(frames));
    bits.resize(bits.len().div_ceil(3) * 3, 0);
    let steps: Vec<u8> = std::iter::repeat_n(0, 5)
        .chain(UW_BITS.iter().map(|&t| STEP[t as usize]))
        .chain(bits.chunks(3).map(|c| STEP[(c[0] * 4 + c[1] * 2 + c[2]) as usize]))
        .collect();
    let mut ph = 0u8;
    let syms: Vec<Complex32> = steps
        .iter()
        .map(|&s| {
            ph = (ph + s) % 8;
            Complex32::from_polar(1.0, ph as f32 * FRAC_PI_4)
        })
        .collect();
    let span = 4.0;
    let n = ((syms.len() as f64 + 2.0 * span) * rate / SYMBOL_RATE) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 * SYMBOL_RATE / rate - span;
            let k0 = (t - span).ceil().max(0.0) as usize;
            let k1 = ((t + span).floor() as usize).min(syms.len() - 1);
            (k0..=k1).map(|k| syms[k] * rc(t - k as f64) as f32).sum::<Complex32>() * 0.8
        })
        .collect()
}

struct Burst {
    /// Absolute sample index of the next symbol.
    t: usize,
    /// Phase drift per symbol (carrier offset).
    rot: f32,
    bits: Vec<u8>,
    scr: Scrambler,
    /// Total burst bits once the header is read.
    need: Option<usize>,
    tl: usize,
    /// Mean |sample|² over the unique word, and symbols in a row far below it.
    power: f32,
    weak: usize,
}

/// VDL Mode 2 receiver: channel IQ in, (carrier offset Hz, AVLC frames) per burst out. Bursts
/// are found by the unique word in symbol-spaced phase differences (blind to the carrier
/// offset, which falls out of the correlation) and read by differential detection.
// shortcut: differential detection (~3 dB behind coherent) and no symbol-timing tracking within a burst (fine for ±50 ppm over a few thousand symbols); add a carrier PLL and a Gardner loop for weak signals and long bursts.
pub struct Receiver {
    dec: Decimator,
    rs: [Resampler; 2],
    lpf: Fir,
    tmp: Vec<Complex32>,
    parts: [Vec<f32>; 2],
    outs: [Vec<f32>; 2],
    /// Filtered samples at 8 per symbol; `x[0]` has absolute index `base`.
    x: Vec<Complex32>,
    base: usize,
    pos: usize,
    peak: Option<(f32, usize, Complex32)>,
    burst: Option<Burst>,
}

const SYNC_THRESHOLD: f32 = 0.75;

impl Receiver {
    pub fn new(rate: f64) -> Self {
        let factor = ((rate / 100_000.0).floor() as usize).max(1);
        let r = rate / factor as f64;
        Self {
            dec: Decimator::new(factor),
            rs: [Resampler::new(r, RATE), Resampler::new(r, RATE)],
            // Passes the ±8.4 kHz of the signal plus a few kHz of carrier offset.
            lpf: Fir::lowpass(41, 11_500.0 / RATE),
            tmp: Vec::new(),
            parts: [Vec::new(), Vec::new()],
            outs: [Vec::new(), Vec::new()],
            x: Vec::new(),
            base: 0,
            pos: 0,
            peak: None,
            burst: None,
        }
    }

    fn at(&self, i: usize) -> Complex32 {
        self.x[i - self.base]
    }

    /// Normalised unique-word correlation ending at sample `n` (centre of its last symbol).
    fn sync(&self, n: usize) -> (f32, Complex32) {
        let (mut c, mut norm) = (Complex32::default(), 0.0);
        for (k, &t) in UW_BITS.iter().enumerate() {
            let s = n - (15 - k) * SPS;
            let d = self.at(s) * self.at(s - SPS).conj();
            c += d * Complex32::from_polar(1.0, -(STEP[t as usize] as f32) * FRAC_PI_4);
            norm += d.norm_sqr();
        }
        // ≤ 1, and 1 only when all 16 steps match with equal strength (not at the edge of a signal).
        (c.norm() / (16.0 * norm).sqrt().max(1e-20), c)
    }

    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<(f32, Vec<Vec<u8>>)>) {
        self.tmp.clear();
        self.dec.process(iq, &mut self.tmp);
        for (k, p) in self.parts.iter_mut().enumerate() {
            p.clear();
            p.extend(self.tmp.iter().map(|c| if k == 0 { c.re } else { c.im }));
            self.outs[k].clear();
            self.rs[k].process(p, &mut self.outs[k]);
        }
        let start = self.x.len();
        self.x.extend(self.outs[0].iter().zip(&self.outs[1]).map(|(&re, &im)| Complex32::new(re, im)));
        self.lpf.process(&mut self.x[start..]);
        let end = self.base + self.x.len();
        loop {
            if let Some(b) = &mut self.burst {
                if b.t >= end {
                    break;
                }
                let d = self.x[b.t - self.base] * self.x[b.t - SPS - self.base].conj() * Complex32::from_polar(1.0, -b.rot);
                let a = d.arg();
                let step = ((a / FRAC_PI_4).round() as i32).rem_euclid(8) as usize;
                b.rot += 0.05 * ((a - step as f32 * FRAC_PI_4 + PI).rem_euclid(2.0 * PI) - PI);
                // The carrier went away (or the sync was false): give up on this burst. Real bursts
                // can dip 20 dB for a few symbols after a ramp-up spike, so only a deeper loss counts.
                b.weak = if self.x[b.t - self.base].norm_sqr() < 0.002 * b.power { b.weak + 1 } else { 0 };
                if b.weak > 10 {
                    self.pos = b.t;
                    self.burst = None;
                    continue;
                }
                let tri = TRIBIT[step];
                for i in (0..3).rev() {
                    b.bits.push(((tri >> i) & 1) ^ b.scr.next_bit());
                }
                b.t += SPS;
                if b.need.is_none() && b.bits.len() >= HEADER_BITS {
                    match parse_header(&b.bits) {
                        Some(tl) if tl > 0 => {
                            b.tl = tl;
                            b.need = Some(HEADER_BITS + 8 * air_octets(tl.div_ceil(8)));
                        }
                        _ => {
                            self.pos = b.t;
                            self.burst = None;
                            continue;
                        }
                    }
                }
                if let Some(need) = b.need.filter(|&n| b.bits.len() >= n) {
                    let air: Vec<u8> = b.bits[HEADER_BITS..need].chunks(8).map(|c| c.iter().rev().fold(0, |o, &bit| (o << 1) | bit)).collect();
                    if let Some(data) = deinterleave(&air, b.tl.div_ceil(8)) {
                        let stream: Vec<u8> = data.iter().flat_map(|&o| (0..8).map(move |i| (o >> i) & 1)).take(b.tl).collect();
                        let frames = deframe(&stream);
                        if !frames.is_empty() {
                            out.push(((b.rot as f64 * SYMBOL_RATE / std::f64::consts::TAU) as f32, frames));
                        }
                    }
                    self.pos = b.t;
                    self.burst = None;
                }
                continue;
            }
            let first = self.base + 16 * SPS;
            if self.pos < first {
                self.pos = first;
            }
            if self.pos >= end {
                break;
            }
            let (m, c) = self.sync(self.pos);
            if m > SYNC_THRESHOLD && self.peak.is_none_or(|p| m > p.0) {
                self.peak = Some((m, self.pos, c));
            }
            if let Some((_, n, c)) = self.peak.filter(|p| self.pos >= p.1 + SPS / 2) {
                self.peak = None;
                let power = (0..16).map(|k| self.at(n - k * SPS).norm_sqr()).sum::<f32>() / 16.0;
                self.burst = Some(Burst { t: n + SPS, rot: c.arg(), bits: Vec::new(), scr: Scrambler::default(), need: None, tl: 0, power, weak: 0 });
                continue;
            }
            self.pos += 1;
        }
        // Keep what the search window or the burst still needs.
        let keep = self.burst.as_ref().map_or(self.pos, |b| b.t).saturating_sub(17 * SPS + 1).max(self.base);
        self.x.drain(..keep - self.base);
        self.base = keep;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn scrambler_is_its_own_inverse_with_full_period() {
        let mut s = Scrambler::default();
        let first = s.0;
        let mut period = 1;
        s.next_bit();
        while s.0 != first {
            s.next_bit();
            period += 1;
        }
        assert_eq!(period, 32_767);
        let data: Vec<u8> = (0..500).map(|i| ((i * 7) % 3 == 0) as u8).collect();
        let (mut a, mut b) = (Scrambler::default(), Scrambler::default());
        let back: Vec<u8> = data.iter().map(|d| d ^ a.next_bit()).map(|d| d ^ b.next_bit()).collect();
        assert_eq!(back, data);
    }

    #[test]
    fn header_fec_corrects_one_bit() {
        for tl in [1usize, 800, 131_071] {
            let h = header(tl);
            assert_eq!(parse_header(&h), Some(tl));
            for i in 0..25 {
                let mut bad = h.clone();
                bad[i] ^= 1;
                assert_eq!(parse_header(&bad), Some(tl), "{tl} bit {i}");
            }
        }
    }

    #[test]
    fn interleaver_round_trip_with_errors() {
        for n in [2usize, 20, 50, 249, 300, 700] {
            let data: Vec<u8> = (0..n).map(|i| (i * 31 + 7) as u8).collect();
            let mut air = interleave(&data);
            assert_eq!(air.len(), air_octets(n));
            // One octet error in each row is within every code's reach (not for ≤ 2-octet rows).
            if n > 2 {
                air.iter_mut().take(rows(n).len()).for_each(|o| *o ^= 0xA5);
            }
            assert_eq!(deinterleave(&air, n).as_deref(), Some(&data[..]), "{n}");
        }
    }

    #[test]
    fn avlc_round_trip() {
        let f = Avlc { dst: (GROUND << 24) | 0x10_2030, src: (AIRCRAFT << 24) | 0x45_AC2D, ground: false, response: false, control: 0x03, info: b"\xFF\xFF\x01ABC".to_vec() };
        let bytes = f.encode();
        assert_eq!(bytes[3] & 1, 0);
        assert_eq!(bytes[7] & 1, 1);
        let frames = deframe(&hdlc_bits(&[bytes.clone(), bytes.clone()]));
        assert_eq!(frames.len(), 2);
        let back = Avlc::parse(&frames[0]).unwrap();
        assert_eq!(back, f);
        assert_eq!(back.acars(), Some(&b"ABC"[..]));
        // A flipped bit fails the FCS.
        let mut bits = hdlc_bits(&[bytes]);
        bits[40] ^= 1;
        assert!(deframe(&bits).is_empty());
    }

    fn run(iq: &[Complex32], rate: f64) -> Vec<(f32, Vec<Vec<u8>>)> {
        let mut rx = Receiver::new(rate);
        let mut out = Vec::new();
        for c in iq.chunks(3000) {
            rx.process(c, &mut out);
        }
        out
    }

    /// Burst at `rate` with a carrier offset and complex Gaussian-ish noise of `sigma` per component.
    pub(crate) fn channel(burst: &[Complex32], rate: f64, offset: f64, sigma: f32) -> Vec<Complex32> {
        let mut x = 0x1234_5678u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let pad = (0.02 * rate) as usize;
        (0..burst.len() + 2 * pad)
            .map(|i| {
                let s = if i >= pad && i < pad + burst.len() { burst[i - pad] } else { Complex32::default() };
                let ph = (std::f64::consts::TAU * offset * i as f64 / rate) as f32;
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * sigma * 1.73;
                s * Complex32::from_polar(1.0, ph) + Complex32::new(g(), g())
            })
            .collect()
    }

    #[test]
    fn d8psk_round_trip_with_noise_and_offset() {
        let frame = Avlc { dst: (GROUND << 24) | 0x10_2030, src: (AIRCRAFT << 24) | 0x47_A1B2, ground: false, response: false, control: 0x03, info: [&[0xFF, 0xFF, 0x01][..], &[b'X'; 300]].concat() }.encode();
        let rate = 250_000.0;
        let burst = modulate(std::slice::from_ref(&frame), rate);
        // ~20 dB SNR in the 25 kHz channel.
        let got = run(&channel(&burst, rate, 700.0, 0.16), rate);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].1, vec![frame[..frame.len() - 2].to_vec()]);
        assert!((got[0].0 - 700.0).abs() < 60.0, "{}", got[0].0);
    }
}
