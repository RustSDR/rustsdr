//! Meteor MSU-MR image segments: 14 consecutive 8×8 blocks coded like baseline JPEG
//! (ITU-T T.81) without markers — standard luminance Huffman tables (Annex K.3), luminance
//! quantisation table (Annex K.1) scaled by the segment's quality factor, DC predicted
//! from the previous block of the same segment, level shift +128.

use std::f32::consts::PI;

pub const BLOCKS: usize = 14;

const DC_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const AC_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D];
const AC_HEAD: [u8; 39] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A,
];
/// Annex K.1 luminance quantisation table, natural (row-major) order.
const LUMA_Q: [u16; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

fn ac_values() -> Vec<u8> {
    let mut v = AC_HEAD.to_vec();
    // The rest of Annex K.3.3.2 runs in rows: row r holds run r with sizes 3..=10 (or 2..=10, 1..=10).
    for (hi, from) in [
        (0x10, 6),
        (0x20, 5),
        (0x30, 4),
        (0x40, 3),
        (0x50, 3),
        (0x60, 3),
        (0x70, 3),
        (0x80, 3),
        (0x90, 2),
        (0xA0, 2),
        (0xB0, 2),
        (0xC0, 2),
        (0xD0, 2),
        (0xE0, 1),
        (0xF0, 1),
    ] {
        v.extend((from..=10).map(|lo| hi | lo));
    }
    v
}

/// Zigzag position → natural index.
pub fn zigzag() -> [usize; 64] {
    let mut z = [0; 64];
    let mut k = 0;
    for s in 0..15usize {
        let range: Vec<usize> = (s.saturating_sub(7)..=s.min(7)).collect();
        // Even diagonals run up-right (row decreasing), odd ones down-left.
        let rows: Vec<usize> = if s % 2 == 0 {
            range.into_iter().rev().collect()
        } else {
            range
        };
        for r in rows {
            z[k] = r * 8 + (s - r);
            k += 1;
        }
    }
    z
}

/// Quantisation table for quality `q` (IJG scaling as in RFC 2435 §4.2), natural order.
pub fn quant_table(q: u8) -> [f32; 64] {
    let q = q.clamp(1, 100) as u32;
    let f = if q < 50 { 5000 / q } else { 200 - 2 * q };
    LUMA_Q.map(|t| ((t as u32 * f + 50) / 100).clamp(1, 255) as f32)
}

/// Canonical Huffman table: codes of each length are consecutive.
pub struct Huffman {
    /// (first code, number of codes, index of first value) per length 1..=16.
    lens: [(u32, u32, usize); 16],
    vals: Vec<u8>,
}

impl Huffman {
    pub fn new(bits: &[u8; 16], vals: Vec<u8>) -> Self {
        let mut lens = [(0, 0, 0); 16];
        let (mut code, mut idx) = (0u32, 0usize);
        for (l, &n) in bits.iter().enumerate() {
            lens[l] = (code, n as u32, idx);
            code = (code + n as u32) << 1;
            idx += n as usize;
        }
        Self { lens, vals }
    }

    pub fn dc() -> Self {
        Self::new(&DC_BITS, (0..12).collect())
    }

    pub fn ac() -> Self {
        Self::new(&AC_BITS, ac_values())
    }

    fn decode(&self, r: &mut Bits) -> Option<u8> {
        let mut code = 0u32;
        for &(first, n, idx) in &self.lens {
            code = (code << 1) | r.bit()?;
            if code.wrapping_sub(first) < n {
                return self.vals.get(idx + (code - first) as usize).copied();
            }
        }
        None
    }

    #[cfg(test)]
    /// (code, length) for `val`; used by the test encoder.
    pub fn code(&self, val: u8) -> (u32, u32) {
        let i = self.vals.iter().position(|&v| v == val).unwrap_or(0);
        for (l, &(first, n, idx)) in self.lens.iter().enumerate() {
            if (idx..idx + n as usize).contains(&i) {
                return (first + (i - idx) as u32, l as u32 + 1);
            }
        }
        (0, 0)
    }
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let b = self.data.get(self.pos / 8)?;
        let v = (b >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(v as u32)
    }

    fn value(&mut self, size: u8) -> Option<i32> {
        let mut v = 0i32;
        for _ in 0..size {
            v = (v << 1) | self.bit()? as i32;
        }
        // T.81 EXTEND: a leading 0 means negative.
        Some(if size > 0 && v < 1 << (size - 1) {
            v - (1 << size) + 1
        } else {
            v
        })
    }
}

pub struct Decoder {
    dc: Huffman,
    ac: Huffman,
    zz: [usize; 64],
    cos: [[f32; 8]; 8],
}

impl Default for Decoder {
    fn default() -> Self {
        let mut cos = [[0.0; 8]; 8];
        for (x, row) in cos.iter_mut().enumerate() {
            for (u, c) in row.iter_mut().enumerate() {
                let cu = if u == 0 { 1.0 / 2f32.sqrt() } else { 1.0 };
                *c = cu * ((2 * x + 1) as f32 * u as f32 * PI / 16.0).cos() / 2.0;
            }
        }
        Self {
            dc: Huffman::dc(),
            ac: Huffman::ac(),
            zz: zigzag(),
            cos,
        }
    }
}

impl Decoder {
    /// Decodes up to 14 blocks into an 8×112 strip (row-major); returns blocks decoded.
    pub fn decode(&self, data: &[u8], quality: u8, strip: &mut [u8; 8 * 8 * BLOCKS]) -> usize {
        let q = quant_table(quality);
        let mut r = Bits { data, pos: 0 };
        let mut dc = 0i32;
        for blk in 0..BLOCKS {
            let mut coef = [0f32; 64];
            let Some(s) = self.dc.decode(&mut r) else {
                return blk;
            };
            let Some(diff) = r.value(s) else { return blk };
            dc += diff;
            coef[0] = dc as f32 * q[0];
            let mut k = 1;
            while k < 64 {
                let Some(rs) = self.ac.decode(&mut r) else {
                    return blk;
                };
                let (run, size) = ((rs >> 4) as usize, rs & 15);
                if size == 0 {
                    if run == 15 {
                        k += 16;
                        continue;
                    }
                    break;
                }
                k += run;
                if k > 63 {
                    return blk;
                }
                let Some(v) = r.value(size) else { return blk };
                let n = self.zz[k];
                coef[n] = v as f32 * q[n];
                k += 1;
            }
            let px = self.idct(&coef);
            for y in 0..8 {
                for x in 0..8 {
                    strip[y * 8 * BLOCKS + blk * 8 + x] =
                        (px[y * 8 + x] + 128.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        BLOCKS
    }

    fn idct(&self, c: &[f32; 64]) -> [f32; 64] {
        let mut tmp = [0f32; 64];
        let mut out = [0f32; 64];
        // Rows (over u), then columns (over v).
        for v in 0..8 {
            for x in 0..8 {
                tmp[v * 8 + x] = (0..8).map(|u| self.cos[x][u] * c[v * 8 + u]).sum();
            }
        }
        for y in 0..8 {
            for x in 0..8 {
                out[y * 8 + x] = (0..8).map(|v| self.cos[y][v] * tmp[v * 8 + x]).sum();
            }
        }
        out
    }

    /// Test encoder: the inverse of [`Decoder::decode`] for 14 blocks of an 8×112 strip.
    #[cfg(test)]
    pub fn encode(&self, strip: &[u8; 8 * 8 * BLOCKS], quality: u8) -> Vec<u8> {
        let q = quant_table(quality);
        let mut bits: Vec<bool> = Vec::new();
        let put = |bits: &mut Vec<bool>, code: u32, len: u32| {
            (0..len).rev().for_each(|i| bits.push((code >> i) & 1 == 1))
        };
        let size = |v: i32| 32 - v.unsigned_abs().leading_zeros();
        let mut prev = 0;
        for blk in 0..BLOCKS {
            let mut c = [0i32; 64];
            for v in 0..8 {
                for u in 0..8 {
                    let mut s = 0.0;
                    for y in 0..8 {
                        for x in 0..8 {
                            let p = strip[y * 8 * BLOCKS + blk * 8 + x] as f32 - 128.0;
                            s += self.cos[x][u] * self.cos[y][v] * p;
                        }
                    }
                    c[v * 8 + u] = (s / q[v * 8 + u]).round() as i32;
                }
            }
            let emit = |bits: &mut Vec<bool>, h: &Huffman, sym: u8, v: i32, n: u32| {
                let (code, len) = h.code(sym);
                put(bits, code, len);
                let raw = if v < 0 { v - 1 } else { v } as u32;
                put(bits, raw & ((1u32 << n) - 1), n);
            };
            let d = c[0] - prev;
            prev = c[0];
            emit(&mut bits, &self.dc, size(d) as u8, d, size(d));
            let mut run = 0;
            let last = (1..64).rev().find(|&k| c[self.zz[k]] != 0).unwrap_or(0);
            for k in 1..=last {
                let v = c[self.zz[k]];
                if v == 0 {
                    run += 1;
                    continue;
                }
                while run > 15 {
                    emit(&mut bits, &self.ac, 0xF0, 0, 0);
                    run -= 16;
                }
                let n = size(v);
                emit(&mut bits, &self.ac, (run << 4) as u8 | n as u8, v, n);
                run = 0;
            }
            if last != 63 {
                emit(&mut bits, &self.ac, 0x00, 0, 0);
            }
        }
        while !bits.len().is_multiple_of(8) {
            bits.push(true);
        }
        bits.chunks(8)
            .map(|b| b.iter().fold(0u8, |a, &x| (a << 1) | x as u8))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_complete() {
        assert_eq!(ac_values().len(), 162);
        assert_eq!(AC_BITS.iter().map(|&b| b as usize).sum::<usize>(), 162);
        let z = zigzag();
        assert_eq!(&z[..10], &[0, 1, 8, 16, 9, 2, 3, 10, 17, 24]);
        assert_eq!(z[63], 63);
        assert_eq!(quant_table(50), LUMA_Q.map(|v| v as f32));
    }

    #[test]
    fn segment_round_trip() {
        let d = Decoder::default();
        let mut strip = [0u8; 8 * 8 * BLOCKS];
        for (i, p) in strip.iter_mut().enumerate() {
            let (x, y) = (i % 112, i / 112);
            *p = (60.0 + 1.2 * x as f32 + 6.0 * y as f32 + 20.0 * (x as f32 / 9.0).sin()) as u8;
        }
        let data = d.encode(&strip, 80);
        let mut out = [0u8; 8 * 8 * BLOCKS];
        assert_eq!(d.decode(&data, 80, &mut out), BLOCKS);
        let mae: f32 = strip
            .iter()
            .zip(&out)
            .map(|(&a, &b)| (a as f32 - b as f32).abs())
            .sum::<f32>()
            / strip.len() as f32;
        assert!(mae < 3.0, "mae {mae}");
    }
}
