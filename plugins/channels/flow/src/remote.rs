//! SDRangel's Remote sink protocol, so SDRangel's Remote input source receives a graph's IQ over
//! UDP: frames of 128 blocks of 512 bytes (an 8-byte header, then 504 bytes), block 0 the meta data
//! and blocks 1–127 the samples (16-bit I, Q little endian, 126 a block), followed by up to 128
//! recovery blocks from CM256's Cauchy code over GF(256), so the receiver rebuilds a frame from any
//! 128 of its blocks. Layouts from SDRangel's `sdrbase/channel/remotedatablock.h`,
//! `plugins/channelrx/remotesink/remotesinksink.cpp` and `remotesinksender.cpp`; the code from
//! cm256cc's `cm256.cpp` and `gf256.cpp` (GPL-3.0, see THIRD_PARTY.md).

use num_complex::Complex32;

/// One datagram: the header and its block.
pub const UDP_SIZE: usize = 512;
const HEADER: usize = 8;
const BLOCK: usize = UDP_SIZE - HEADER;
/// Blocks of a frame before recovery blocks: the meta data and 127 of samples.
const ORIGINALS: usize = 128;
/// 16-bit I and Q.
const SAMPLE_BYTES: usize = 2;
const PER_BLOCK: usize = BLOCK / (2 * SAMPLE_BYTES);
/// Most recovery blocks: CM256 codes at most 256 blocks.
pub const MAX_FEC: usize = 128;

/// GF(256) with CM256's default polynomial, x^8 + x^6 + x^3 + x^2 + 1 (0x14D).
const GF: ([u8; 512], [u8; 256]) = sdr_dsp::rs::tables(0x14D, 8);

fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 { 0 } else { GF.0[GF.1[a as usize] as usize + GF.1[b as usize] as usize] }
}

fn div(a: u8, b: u8) -> u8 {
    if a == 0 { 0 } else { GF.0[GF.1[a as usize] as usize + 255 - GF.1[b as usize] as usize] }
}

/// Recovery block `k`'s factor for original block `j`: CM256's Cauchy element (y_j + x_0) /
/// (x_i + y_j) with x_0 = 128, x_i = 128 + k, y_j = j; row 0 is all ones (plain parity).
fn element(k: usize, j: usize) -> u8 {
    let (x0, xi, y) = (ORIGINALS as u8, (ORIGINALS + k) as u8, j as u8);
    div(y ^ x0, xi ^ y)
}

/// The recovery blocks for a frame's 128 original blocks.
fn encode(orig: &[[u8; BLOCK]], n: usize) -> Vec<[u8; BLOCK]> {
    (0..n)
        .map(|k| {
            let mut r = [0u8; BLOCK];
            for (j, o) in orig.iter().enumerate() {
                let e = element(k, j);
                r.iter_mut().zip(o).for_each(|(r, o)| *r ^= mul(e, *o));
            }
            r
        })
        .collect()
}

/// CRC-32 as SDRangel's meta data carries it (zlib's, Boost's `crc_32_type`).
fn crc32(data: &[u8]) -> u32 {
    !sdr_dsp::crc::crc32_lsb(data, 0xEDB8_8320, 0xFFFF_FFFF)
}

/// Builds frames from samples: the datagrams of each frame as it fills.
pub struct Framer {
    freq_hz: u64,
    rate: u32,
    fec: usize,
    frame: u16,
    blocks: Vec<[u8; BLOCK]>,
    /// Samples in the block being filled.
    fill: usize,
}

impl Framer {
    /// A stream at `rate`, said to be centred on `freq_hz`, with `fec` recovery blocks a frame.
    pub fn new(freq_hz: u64, rate: u32, fec: usize) -> Self {
        Self { freq_hz, rate, fec: fec.min(MAX_FEC), frame: 0, blocks: Vec::new(), fill: 0 }
    }

    /// Block 0: centre Hz u64, rate u32, bytes and bits a sample, original and recovery block
    /// counts, device and channel index, the time (s, µs) and the CRC-32 of all that.
    fn meta(&self) -> [u8; BLOCK] {
        let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default();
        let mut m = Vec::with_capacity(30);
        m.extend(self.freq_hz.to_le_bytes());
        m.extend(self.rate.to_le_bytes());
        m.extend([SAMPLE_BYTES as u8, 8 * SAMPLE_BYTES as u8, ORIGINALS as u8, self.fec as u8, 0, 0]);
        m.extend((now.as_secs() as u32).to_le_bytes());
        m.extend(now.subsec_micros().to_le_bytes());
        m.extend(crc32(&m).to_le_bytes());
        let mut b = [0u8; BLOCK];
        b[..m.len()].copy_from_slice(&m);
        b
    }

    /// Appends `x`; each completed frame's datagrams (originals then recovery blocks) go to `out`.
    pub fn push(&mut self, x: &[Complex32], out: &mut Vec<Vec<u8>>) {
        let q = |v: f32| ((v * 32767.0).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes();
        for s in x {
            if self.blocks.is_empty() {
                self.blocks.push(self.meta());
            }
            if self.fill == 0 {
                self.blocks.push([0; BLOCK]);
            }
            let at = self.fill * 2 * SAMPLE_BYTES;
            let b = self.blocks.last_mut().expect("a block");
            b[at..at + 2].copy_from_slice(&q(s.re));
            b[at + 2..at + 4].copy_from_slice(&q(s.im));
            self.fill = (self.fill + 1) % PER_BLOCK;
            if self.fill == 0 && self.blocks.len() == ORIGINALS {
                let recovery = encode(&self.blocks, self.fec);
                let blocks = std::mem::take(&mut self.blocks);
                out.push(blocks.iter().chain(&recovery).enumerate().flat_map(|(i, b)| self.datagram(i, b)).collect());
                self.frame = self.frame.wrapping_add(1);
            }
        }
    }

    /// Header (frame u16, block u8, bytes and bits a sample, three bytes of filler) and block.
    fn datagram(&self, index: usize, block: &[u8; BLOCK]) -> Vec<u8> {
        let mut d = Vec::with_capacity(UDP_SIZE);
        d.extend(self.frame.to_le_bytes());
        d.extend([index as u8, SAMPLE_BYTES as u8, 8 * SAMPLE_BYTES as u8, 0, 0, 0]);
        d.extend(block);
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The originals back from any 128 of a frame's blocks (index, block): the lost ones solved
    /// from the recovery blocks by Gaussian elimination over GF(256).
    fn decode(got: &[(usize, [u8; BLOCK])]) -> Option<Vec<[u8; BLOCK]>> {
        let mut orig = vec![None; ORIGINALS];
        got.iter().filter(|g| g.0 < ORIGINALS).for_each(|(i, b)| orig[*i] = Some(*b));
        let lost: Vec<usize> = (0..ORIGINALS).filter(|i| orig[*i].is_none()).collect();
        // Each recovery block less the originals it holds: rows of factors for the lost ones.
        let mut rows: Vec<(Vec<u8>, [u8; BLOCK])> = got
            .iter()
            .filter(|g| g.0 >= ORIGINALS)
            .take(lost.len())
            .map(|(i, b)| {
                let k = i - ORIGINALS;
                let mut r = *b;
                for (j, o) in orig.iter().enumerate() {
                    if let Some(o) = o {
                        r.iter_mut().zip(o).for_each(|(r, o)| *r ^= mul(element(k, j), *o));
                    }
                }
                (lost.iter().map(|&j| element(k, j)).collect(), r)
            })
            .collect();
        if rows.len() < lost.len() {
            return None;
        }
        for c in 0..lost.len() {
            let p = (c..rows.len()).find(|&r| rows[r].0[c] != 0)?;
            rows.swap(c, p);
            let inv = div(1, rows[c].0[c]);
            rows[c].0.iter_mut().for_each(|v| *v = mul(*v, inv));
            rows[c].1.iter_mut().for_each(|v| *v = mul(*v, inv));
            for r in 0..rows.len() {
                let f = rows[r].0[c];
                if r != c && f != 0 {
                    let (a, b) = (rows[c].clone(), &mut rows[r]);
                    b.0.iter_mut().zip(&a.0).for_each(|(x, y)| *x ^= mul(f, *y));
                    b.1.iter_mut().zip(&a.1).for_each(|(x, y)| *x ^= mul(f, *y));
                }
            }
        }
        for (c, &j) in lost.iter().enumerate() {
            orig[j] = Some(rows[c].1);
        }
        orig.into_iter().collect()
    }

    fn split(frame: &[u8]) -> Vec<(usize, [u8; BLOCK])> {
        frame.chunks(UDP_SIZE).map(|d| (d[2] as usize, d[HEADER..].try_into().unwrap())).collect()
    }

    #[test]
    fn field_and_crc_match_cm256_and_zlib() {
        // 0x14D's generator 2 runs through all 255 elements; the first recovery row is parity.
        assert_eq!(GF.0[255], 1);
        assert_eq!((1..255).filter(|&i| GF.0[i] == 1).count(), 0);
        assert!((0..ORIGINALS).all(|j| element(0, j) == 1));
        assert_eq!(mul(div(77, 13), 13), 77);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    /// A frame with 16 recovery blocks: the layout SDRangel reads, and every sample back after 16
    /// blocks (the meta data among them) are lost; one more is too many.
    #[test]
    fn fec_recovers_lost_blocks() {
        let x: Vec<Complex32> = (0..127 * PER_BLOCK + 10).map(|i| Complex32::from_polar(0.9, i as f32 * 0.37)).collect();
        let mut f = Framer::new(433_920_000, 250_000, 16);
        let mut out = Vec::new();
        f.push(&x, &mut out);
        assert_eq!(out.len(), 1, "one frame complete, the next begun");
        let frame = &out[0];
        assert_eq!(frame.len(), (ORIGINALS + 16) * UDP_SIZE);
        let blocks = split(frame);
        assert!(blocks.iter().enumerate().all(|(i, b)| b.0 == i));
        assert_eq!(&frame[..HEADER], &[0, 0, 0, 2, 16, 0, 0, 0]);
        let meta = &blocks[0].1;
        assert_eq!(u64::from_le_bytes(meta[..8].try_into().unwrap()), 433_920_000);
        assert_eq!(u32::from_le_bytes(meta[8..12].try_into().unwrap()), 250_000);
        assert_eq!(meta[12..16], [2, 16, 128, 16]);
        assert_eq!(u32::from_le_bytes(meta[26..30].try_into().unwrap()), crc32(&meta[..26]));
        let first = &blocks[1].1;
        let i0 = i16::from_le_bytes([first[0], first[1]]) as f32 / 32767.0;
        assert!((i0 - 0.9).abs() < 1e-3, "{i0}");

        let lost = [0, 1, 5, 9, 17, 33, 40, 64, 65, 66, 90, 100, 111, 120, 126, 127];
        let kept: Vec<_> = blocks.iter().filter(|b| !lost.contains(&b.0)).cloned().collect();
        let back = decode(&kept).expect("recovered");
        assert!(back.iter().zip(&blocks).all(|(a, b)| *a == b.1), "every original block back");
        let more: Vec<_> = kept.iter().filter(|b| b.0 != 2).cloned().collect();
        assert!(decode(&more).is_none(), "17 lost with 16 recovery blocks");
        // Without recovery blocks only the originals go out; the frame number counts on.
        let mut f = Framer::new(0, 48_000, 0);
        let mut out = Vec::new();
        f.push(&x, &mut out);
        f.push(&x, &mut out);
        assert_eq!(out.iter().map(Vec::len).collect::<Vec<_>>(), [ORIGINALS * UDP_SIZE; 2]);
        assert_eq!(&out[1][..2], &[1, 0]);
    }
}
