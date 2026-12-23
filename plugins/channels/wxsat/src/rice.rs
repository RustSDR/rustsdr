//! CCSDS 121.0 lossless (Rice) decoding of one 8-bit scan line as GOES HRIT sends it: szip's raw
//! mode (no header), the whole line one reference sample interval padded to whole blocks, with or
//! without the unit-delay predictor. Ported from libaec `src/decode.c` as SatDump carries it.
//!
//! libaec licence (BSD-2-Clause), kept as its terms ask:
//!
//! Copyright 2012 - 2016
//! Mathis Rosenhauer, Moritz Hanke, Joerg Behrens, Deutsches Klimarechenzentrum GmbH, Bundesstr.
//! 45a, 20146 Hamburg, Germany; Luis Kornblueh, Max-Planck-Institut fuer Meteorologie, Bundesstr.
//! 53, 20146 Hamburg, Germany. All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without modification, are permitted
//! provided that the following conditions are met:
//! 1. Redistributions of source code must retain the above copyright notice, this list of
//!    conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright notice, this list of
//!    conditions and the following disclaimer in the documentation and/or other materials provided
//!    with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
//! FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
//! CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
//! DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
//! DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//! WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN
//! ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

/// Bits of `bits_per_sample` = 8: ids of 3 bits; 0 = low entropy, 7 = uncompressed, k + 1 = split.
const ID_LEN: u32 = 3;
const UNCOMPRESSED: u32 = 7;
/// A zero-block count of 5 means "the rest of the segment" (64 blocks) or of the line.
const ROS: usize = 5;

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn get(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let b = self.d.get(self.pos / 8)? >> (7 - self.pos % 8) & 1;
            v = v << 1 | b as u32;
            self.pos += 1;
        }
        Some(v)
    }

    /// A fundamental sequence: the number of zeros before the next one.
    fn fs(&mut self) -> Option<u32> {
        let mut n = 0;
        while self.get(1)? == 0 {
            n += 1;
        }
        Some(n)
    }
}

/// The predictor's inverse for unsigned 8-bit samples: the sample after `x` from mapped residual `d`.
fn unmap(x: u32, d: u32) -> u32 {
    let theta = x.min(255 - x);
    if d <= 2 * theta {
        if d.is_multiple_of(2) { x + d / 2 } else { x - d.div_ceil(2) }
    } else if x <= 127 {
        d
    } else {
        255 - d
    }
}

/// Decodes `pixels` samples coded in blocks of `block`; `nn`: the unit-delay predictor is on (the
/// first sample is then the reference). `None` when the data runs out or does not fit.
pub fn decode_line(input: &[u8], pixels: usize, block: usize, nn: bool) -> Option<Vec<u8>> {
    if block == 0 || pixels == 0 {
        return None;
    }
    let blocks = pixels.div_ceil(block);
    let total = blocks * block;
    let mut b = Bits { d: input, pos: 0 };
    let mut v: Vec<u32> = Vec::with_capacity(total);
    while v.len() < total {
        let used = v.len() / block;
        let r = (nn && v.is_empty()) as usize;
        let id = b.get(ID_LEN)?;
        match id {
            0 => {
                let second_ext = b.get(1)? == 1;
                if r == 1 {
                    v.push(b.get(8)?);
                }
                if second_ext {
                    let mut i = r;
                    while i < block {
                        let m = b.fs()?;
                        // m = s(s+1)/2 + β for the pair (s − β, β), s up to 12.
                        let s = (0..13u32).take_while(|s| s * (s + 1) / 2 <= m).last()?;
                        let d1 = m - s * (s + 1) / 2;
                        if d1 > s {
                            return None;
                        }
                        if i.is_multiple_of(2) {
                            v.push(s - d1);
                            i += 1;
                        }
                        v.push(d1);
                        i += 1;
                    }
                } else {
                    let z = b.fs()? as usize + 1;
                    let z = match z {
                        ROS => (blocks - used).min(64 - used % 64),
                        z if z > ROS => z - 1,
                        z => z,
                    };
                    let n = (z * block).checked_sub(r)?;
                    if v.len() + n > total {
                        return None;
                    }
                    v.extend(std::iter::repeat_n(0, n));
                }
            }
            UNCOMPRESSED => {
                for _ in 0..block {
                    v.push(b.get(8)?);
                }
            }
            id => {
                let k = id - 1;
                if r == 1 {
                    v.push(b.get(8)?);
                }
                let start = v.len();
                for _ in r..block {
                    v.push(b.fs()?.checked_shl(k)?);
                }
                for x in &mut v[start..] {
                    *x += b.get(k)?;
                }
            }
        }
    }
    let mut out = Vec::with_capacity(pixels);
    if nn {
        let mut x = v[0];
        out.push(x);
        for &d in &v[1..pixels] {
            x = unmap(x, d);
            out.push(x);
        }
    } else {
        out.extend_from_slice(&v[..pixels]);
    }
    out.into_iter().map(|x| u8::try_from(x).ok()).collect()
}

/// Encoder side, for tests and the demo: one line in the same format, choosing per block between
/// zero blocks (also runs and the rest of the line), the second extension, splits k = 0..5 and
/// uncompressed.
#[cfg(test)]
pub fn encode_line(px: &[u8], block: usize) -> Vec<u8> {
    struct W(Vec<u8>, usize);
    impl W {
        fn put(&mut self, v: u32, n: u32) {
            for i in (0..n).rev() {
                if self.1.is_multiple_of(8) {
                    self.0.push(0);
                }
                *self.0.last_mut().expect("pushed") |= ((v >> i & 1) as u8) << (7 - self.1 % 8);
                self.1 += 1;
            }
        }
        fn fs(&mut self, n: u32) {
            for _ in 0..n {
                self.put(0, 1);
            }
            self.put(1, 1);
        }
    }
    let blocks = px.len().div_ceil(block);
    // Padding repeats the last pixel, as szip does with the predictor on.
    let mut x: Vec<u32> = px.iter().map(|&p| p as u32).collect();
    x.resize(blocks * block, *px.last().expect("a pixel") as u32);
    let mut d = vec![x[0]];
    for w in x.windows(2) {
        let (p, s) = (w[0] as i32, w[1] as i32);
        let theta = p.min(255 - p);
        let delta = s - p;
        d.push(if (0..=theta).contains(&delta) {
            2 * delta
        } else if (-theta..0).contains(&delta) {
            -2 * delta - 1
        } else {
            theta + delta.abs()
        } as u32);
    }
    let zero = |b: usize| d[b * block..(b + 1) * block].iter().skip((b == 0) as usize).all(|&v| v == 0);
    let mut w = W(Vec::new(), 0);
    let mut b = 0;
    while b < blocks {
        let r = (b == 0) as usize;
        let vals = &d[b * block + r..(b + 1) * block];
        if zero(b) {
            let seg_end = ((b / 64 + 1) * 64).min(blocks);
            let run = (b..seg_end).take_while(|&k| zero(k)).count();
            w.put(0, ID_LEN + 1);
            if r == 1 {
                w.put(d[0], 8);
            }
            let (count, fs) = match run {
                _ if b + run == seg_end && run >= ROS => (run, ROS as u32 - 1),
                1..=4 => (run, run as u32 - 1),
                _ => (run.min(63), run.min(63) as u32),
            };
            w.fs(fs);
            b += count;
            continue;
        }
        // Second extension: pairs (β, δ) as m = (β+δ)(β+δ+1)/2 + δ, the reference standing in for β of the first.
        let pairs: Vec<(u32, u32)> = (0..block / 2)
            .map(|p| {
                let i = b * block + 2 * p;
                (if b == 0 && p == 0 { 0 } else { d[i] }, d[i + 1])
            })
            .collect();
        let se: Option<u32> = pairs.iter().map(|&(a, c)| (a + c <= 12).then(|| (a + c) * (a + c + 1) / 2 + c + 1)).sum();
        let split = |k: u32| vals.iter().map(|&v| (v >> k) + 1 + k).sum::<u32>();
        let (k, cost) = (0..6).map(|k| (k, split(k))).min_by_key(|c| c.1).expect("six options");
        if se.is_some_and(|s| s < cost && s < 8 * block as u32) {
            w.put(0, ID_LEN);
            w.put(1, 1);
            if r == 1 {
                w.put(d[0], 8);
            }
            for &(a, c) in &pairs {
                w.fs((a + c) * (a + c + 1) / 2 + c);
            }
        } else if cost < 8 * block as u32 {
            w.put(k + 1, ID_LEN);
            if r == 1 {
                w.put(d[0], 8);
            }
            for &v in vals {
                w.fs(v >> k);
            }
            for &v in vals {
                w.put(v & ((1 << k) - 1), k);
            }
        } else {
            w.put(UNCOMPRESSED, ID_LEN);
            for &v in &d[b * block..(b + 1) * block] {
                w.put(v, 8);
            }
        }
        b += 1;
    }
    w.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line with every coding option: flat runs (zero blocks, the rest of the line), rare
    /// small steps (second extension), a gradient and steps (splits) and noise (uncompressed),
    /// 8 px short of a whole block.
    fn line() -> Vec<u8> {
        let mut x = 3u32;
        (0..1000)
            .map(|i| match i {
                0..100 => 90,
                100..200 => (90 + (i % 3)) as u8,
                200..500 => (i / 2) as u8,
                500..600 => {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                }
                600..700 => 250 + (i % 5) as u8,
                700..800 => 7 + (i % 9 == 0) as u8,
                _ => 7,
            })
            .collect()
    }

    #[test]
    fn round_trip_every_option() {
        let px = line();
        let coded = encode_line(&px, 16);
        assert!(coded.len() < px.len(), "compressed: {} bytes", coded.len());
        assert_eq!(decode_line(&coded, px.len(), 16, true).as_deref(), Some(&px[..]));
    }

    #[test]
    fn truncated_or_bad_lines_fail() {
        let px = line();
        let coded = encode_line(&px, 16);
        assert_eq!(decode_line(&coded[..coded.len() / 2], px.len(), 16, true), None);
        assert_eq!(decode_line(&[], 10, 16, true), None);
        assert_eq!(decode_line(&coded, px.len(), 0, true), None);
        // All ones: uncompressed blocks of 255 without the predictor decode; with it the residuals
        // stay in range (255 → 0 → …) or fail, never panic.
        let _ = decode_line(&[0xFF; 600], 256, 16, true);
        assert_eq!(decode_line(&[0xFF; 600], 32, 16, false), Some(vec![255; 32]));
    }
}
