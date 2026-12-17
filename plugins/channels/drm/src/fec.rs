//! Channel coding and modulation primitives for DRM (docs/specs/drm.md §4, §7): a bit reader/
//! writer, CRC-8 (FAC) and CRC-16 (SDC), the rate-1/6 constraint-length-7 convolutional component
//! code with soft Viterbi decoding and stream puncturing, a block interleaver, and Gray-mapped
//! QAM mapping with a max-log soft demapper.

use num_complex::Complex32;

// ---------- Bit I/O (MSB first) ----------

#[derive(Default)]
pub struct BitWriter {
    bits: Vec<u8>,
}

impl BitWriter {
    pub fn bit(&mut self, b: u8) {
        self.bits.push(b & 1);
    }
    /// Writes the low `n` bits of `v`, most significant first.
    pub fn put(&mut self, v: u64, n: usize) {
        for i in (0..n).rev() {
            self.bit(((v >> i) & 1) as u8);
        }
    }
    pub fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.put(b as u64, 8);
        }
    }
    pub fn len(&self) -> usize {
        self.bits.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bits.is_empty()
    }
    pub fn into_bits(self) -> Vec<u8> {
        self.bits
    }
    /// Pads with zero bits to a byte boundary and returns the packed bytes.
    pub fn into_bytes(mut self) -> Vec<u8> {
        while !self.bits.len().is_multiple_of(8) {
            self.bit(0);
        }
        pack(&self.bits)
    }
}

/// Reads bits (MSB first) from a slice.
pub struct BitReader<'a> {
    bits: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bits: &'a [u8]) -> Self {
        Self { bits, pos: 0 }
    }
    pub fn bit(&mut self) -> Option<u8> {
        let b = self.bits.get(self.pos).copied()?;
        self.pos += 1;
        Some(b)
    }
    pub fn get(&mut self, n: usize) -> Option<u64> {
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | self.bit()? as u64;
        }
        Some(v)
    }
    pub fn remaining(&self) -> usize {
        self.bits.len().saturating_sub(self.pos)
    }
}

/// Packs bits (MSB first) into bytes.
pub fn pack(bits: &[u8]) -> Vec<u8> {
    bits.chunks(8)
        .map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | ((b & 1) << (7 - i))))
        .collect()
}

/// Unpacks bytes into bits (MSB first).
pub fn unpack(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|&b| (0..8).map(move |i| (b >> (7 - i)) & 1)).collect()
}

// ---------- CRC ----------

/// CRC-8 over bits (poly x^8 + x^2 + x + 1 = 0x07, init 0, no final xor): the FAC check.
pub fn crc8(bits: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in bits {
        let top = (crc >> 7) & 1;
        crc <<= 1;
        if top ^ (b & 1) != 0 {
            crc ^= 0x07;
        }
    }
    crc
}

/// CRC-16/CCITT (poly x^16 + x^12 + x^5 + 1 = 0x1021, init 0xFFFF): the SDC check (ES 201 980 §6.4).
pub fn crc16(bits: &[u8]) -> u16 {
    sdr_dsp::crc::crc16_bits(bits.iter().map(|&b| b & 1 == 1), 0x1021, 0xFFFF)
}

// ---------- Convolutional code (ES 201 980 §7.3.2) ----------

/// The six output taps over the register [a_i, a_{i-1}, …, a_{i-6}] (bit j = a_{i-j}), from the
/// spec's verbatim equations: b0..b2 are distinct, b3=b0, b4=b1, b5=b2.
const TAPS: [u8; 6] = [
    0b110_1101, // b0: a_i ⊕ a_{i-2} ⊕ a_{i-3} ⊕ a_{i-5} ⊕ a_{i-6}
    0b100_1111, // b1: a_i ⊕ a_{i-1} ⊕ a_{i-2} ⊕ a_{i-3} ⊕ a_{i-6}
    0b101_0011, // b2: a_i ⊕ a_{i-1} ⊕ a_{i-4} ⊕ a_{i-6}
    0b110_1101, // b3 = b0
    0b100_1111, // b4 = b1
    0b101_0011, // b5 = b2
];

const MEM: usize = 6;
const STATES: usize = 1 << MEM; // 64

fn parity(x: u8) -> u8 {
    x.count_ones() as u8 & 1
}

/// The six mother-code outputs for input `x` in state `st` (the 6 previous bits, bit0 = a_{i-1}).
fn outputs(st: usize, x: u8) -> [u8; 6] {
    let reg = x | ((st as u8) << 1); // 7-bit register
    let mut o = [0u8; 6];
    for (j, &t) in TAPS.iter().enumerate() {
        o[j] = parity(reg & t);
    }
    o
}

fn next_state(st: usize, x: u8) -> usize {
    ((st << 1) | x as usize) & (STATES - 1)
}

/// Encodes `info` with the rate-1/6 mother code and a 6-bit zero tail, keeping the first `keep`
/// output streams (puncturing: keep=6 → rate 1/6, keep=2 → rate 1/2).
pub fn encode(info: &[u8], keep: usize) -> Vec<u8> {
    let mut st = 0usize;
    let mut out = Vec::with_capacity((info.len() + MEM) * keep);
    for &x in info.iter().chain(std::iter::repeat_n(&0u8, MEM)) {
        let o = outputs(st, x);
        out.extend_from_slice(&o[..keep]);
        st = next_state(st, x);
    }
    out
}

/// Soft-input Viterbi for the rate-1/6 mother code punctured to `keep` streams. `soft` holds the
/// received coded bits (positive = bit 0); it is `keep` values per trellis step. Returns the
/// `info_len` decoded information bits (the zero tail is dropped).
pub fn viterbi(soft: &[f32], keep: usize, info_len: usize) -> Vec<u8> {
    let steps = info_len + MEM;
    let mut metric = vec![f32::NEG_INFINITY; STATES];
    metric[0] = 0.0;
    // Per step and resulting state: the decision bit taken and the predecessor state.
    let mut dec = vec![[0u8; STATES]; steps];
    let mut pred = vec![[0usize; STATES]; steps];
    // Precompute branch outputs and next states.
    let mut next = vec![[0usize; 2]; STATES];
    let mut outs = vec![[[0u8; 6]; 2]; STATES];
    for st in 0..STATES {
        for x in 0..2u8 {
            next[st][x as usize] = next_state(st, x);
            outs[st][x as usize] = outputs(st, x);
        }
    }
    for step in 0..steps {
        let r = &soft[step * keep..step * keep + keep];
        let mut nm = vec![f32::NEG_INFINITY; STATES];
        // After the info bits only the zero tail is fed, so x is forced to 0 there.
        let tail = step >= info_len;
        for st in 0..STATES {
            if metric[st] == f32::NEG_INFINITY {
                continue;
            }
            for x in 0..2u8 {
                if tail && x == 1 {
                    continue;
                }
                let o = &outs[st][x as usize];
                // Correlation branch metric: + for bit 0, − for bit 1 (erased streams contribute 0).
                let mut m = metric[st];
                for (k, &ri) in r.iter().enumerate() {
                    m += if o[k] == 0 { ri } else { -ri };
                }
                let ns = next[st][x as usize];
                if m > nm[ns] {
                    nm[ns] = m;
                    dec[step][ns] = x;
                    pred[step][ns] = st;
                }
            }
        }
        metric = nm;
    }
    // Traceback from the zero-terminated end state.
    let mut st = 0usize;
    let mut bits = vec![0u8; steps];
    for step in (0..steps).rev() {
        bits[step] = dec[step][st];
        st = pred[step][st];
    }
    bits.truncate(info_len);
    bits
}

// ---------- Block interleaver ----------

/// Greatest common divisor.
fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A multiplier coprime with `n`, near √n, for the interleaving permutation.
fn step_for(n: usize) -> usize {
    if n < 2 {
        return 1;
    }
    let mut s = (n as f64).sqrt() as usize | 1;
    while s < n && gcd(s, n) != 1 {
        s += 2;
    }
    if s >= n { 1 } else { s }
}

/// Interleaves `data` by the permutation out[i] = data[(i*step) % n].
pub fn interleave(data: &[u8]) -> Vec<u8> {
    let n = data.len();
    let s = step_for(n);
    (0..n).map(|i| data[(i * s) % n]).collect()
}

/// Inverts [`interleave`] for soft values.
pub fn deinterleave(data: &[f32]) -> Vec<f32> {
    let n = data.len();
    let s = step_for(n);
    let mut out = vec![0f32; n];
    for (i, &v) in data.iter().enumerate() {
        out[(i * s) % n] = v;
    }
    out
}

// ---------- QAM ----------

/// QAM order: bits per cell is `2*m` where m is bits per axis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Qam {
    Q4,
    Q16,
    Q64,
}

impl Qam {
    pub fn bits_per_axis(self) -> usize {
        match self {
            Qam::Q4 => 1,
            Qam::Q16 => 2,
            Qam::Q64 => 3,
        }
    }
    pub fn bits(self) -> usize {
        2 * self.bits_per_axis()
    }
    /// Per-axis amplitude normalisation so the average cell energy is 1.
    fn scale(self) -> f32 {
        let pam = 1i32 << self.bits_per_axis();
        let axis_power = ((pam * pam - 1) as f32) / 3.0;
        1.0 / (2.0 * axis_power).sqrt()
    }
}

/// Amplitude (unnormalised ±1,±3,…) of `m` Gray-coded bits (integer `v`, MSB first).
fn pam_amp(v: usize, m: usize) -> f32 {
    let gray = v ^ (v >> 1);
    (2 * gray as i32 + 1 - (1 << m)) as f32
}

/// Maps `2*m` bits (I axis first) to a normalised QAM cell.
pub fn map(bits: &[u8], q: Qam) -> Complex32 {
    let m = q.bits_per_axis();
    let axis = |off: usize| {
        let v = (0..m).fold(0usize, |a, k| (a << 1) | bits[off + k] as usize);
        pam_amp(v, m) * q.scale()
    };
    Complex32::new(axis(0), axis(m))
}

/// Max-log soft demap of one equalised cell to `2*m` soft bits (positive = bit 0), weighted by
/// `snr` (1/σ²). Square QAM is separable, so each axis is demapped independently.
pub fn demap(cell: Complex32, q: Qam, snr: f32, out: &mut Vec<f32>) {
    let m = q.bits_per_axis();
    let scale = q.scale();
    let axis_bits = |y: f32, dst: &mut Vec<f32>| {
        for bit in 0..m {
            let (mut d0, mut d1) = (f32::INFINITY, f32::INFINITY);
            for v in 0..(1usize << m) {
                let amp = pam_amp(v, m) * scale;
                let d = (y - amp) * (y - amp);
                // Bit `bit` of the Gray-decoded value, MSB first.
                let b = (v >> (m - 1 - bit)) & 1;
                if b == 0 {
                    d0 = d0.min(d);
                } else {
                    d1 = d1.min(d);
                }
            }
            dst.push((d1 - d0) * snr);
        }
    };
    axis_bits(cell.re, out);
    axis_bits(cell.im, out);
}
