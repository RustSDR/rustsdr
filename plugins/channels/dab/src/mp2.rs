//! MPEG-1/2 Audio Layer II as DAB uses it (ETSI TS 103 466): 48 kHz MPEG-1 and 24 kHz MPEG-2 frames,
//! allocation tables 4–6, grouping and requantisation (tables 7–8), the polyphase synthesis filter
//! bank (window D = 32·C, table C.1). [`Encoder`] is a small mono encoder for the test modulator.

// Index loops follow the standard's equations.
#![allow(clippy::needless_range_loop)]

use crate::tables::{Alloc, MP2_TABLE_4, MP2_TABLE_5, MP2_TABLE_6, MP2_WINDOW};
use std::f64::consts::PI;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// 48 000 (MPEG-1) or 24 000 (MPEG-2 low sampling frequency).
    pub rate: u32,
    pub kbps: u32,
    pub channels: usize,
    /// Joint stereo bound (sub-band where intensity coding starts), or sblimit.
    mode: u8,
    mode_ext: u8,
    crc: bool,
    /// Frame length in bytes.
    pub len: usize,
}

impl Header {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 4 || b[0] != 0xFF || b[1] & 0xF6 != 0xF4 {
            return None; // not a sync word with layer II
        }
        let mpeg1 = b[1] & 8 != 0;
        let bi = (b[2] >> 4) as usize;
        let kbps = if mpeg1 {
            [
                0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
            ][bi]
        } else {
            [
                0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
            ][bi]
        };
        // DAB uses sampling-frequency code 01 only: 48 kHz (MPEG-1) or 24 kHz (MPEG-2).
        if kbps == 0 || (b[2] >> 2) & 3 != 1 {
            return None;
        }
        let rate = if mpeg1 { 48_000 } else { 24_000 };
        let mode = b[3] >> 6;
        Some(Self {
            rate,
            kbps,
            channels: if mode == 3 { 1 } else { 2 },
            mode,
            mode_ext: (b[3] >> 4) & 3,
            crc: b[1] & 1 == 0,
            len: 144 * kbps as usize * 1000 / rate as usize,
        })
    }

    fn table(&self) -> &'static [Alloc] {
        if self.rate == 24_000 {
            &MP2_TABLE_6
        } else if self.kbps / self.channels as u32 <= 48 {
            &MP2_TABLE_5
        } else {
            &MP2_TABLE_4
        }
    }

    /// Bytes of ScF-CRC before the F-PAD (TS 103 466 §B.3).
    pub fn scf_crc_len(&self) -> usize {
        if self.rate == 48_000 && self.kbps / self.channels as u32 <= 48 {
            2
        } else {
            4
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn get(&mut self, n: usize) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            let bit = self
                .b
                .get(self.pos / 8)
                .map_or(0, |&x| (x >> (7 - self.pos % 8)) & 1);
            v = (v << 1) | bit as u32;
            self.pos += 1;
        }
        v
    }
}

fn bits_for(levels: u16) -> (usize, bool) {
    match levels {
        3 => (5, true),
        5 => (7, true),
        9 => (10, true),
        l => ((l as u32 + 1).trailing_zeros() as usize, false),
    }
}

fn nbal(a: Alloc) -> usize {
    a.len().trailing_zeros() as usize
}

fn scalefactor(i: u32) -> f32 {
    2f32.powf(1.0 - i as f32 / 3.0)
}

/// Synthesis matrix N(i, k) = cos((16 + i)(2k + 1)π/64) and window D = 32·C.
fn synthesis_tables() -> &'static (Vec<f32>, Vec<f32>) {
    static T: OnceLock<(Vec<f32>, Vec<f32>)> = OnceLock::new();
    T.get_or_init(|| {
        let n = (0..64)
            .flat_map(|i| {
                (0..32)
                    .map(move |k| ((16 + i) as f64 * (2 * k + 1) as f64 * PI / 64.0).cos() as f32)
            })
            .collect();
        (n, MP2_WINDOW.iter().map(|c| c * 32.0).collect())
    })
}

/// Header CRC (TS 103 466 §B.2): x¹⁶ + x¹⁵ + x² + 1, preset ones, over `nbits` bits from bit 16.
fn header_crc(frame: &[u8], nbits: usize) -> u16 {
    let mut r = Reader { b: frame, pos: 16 };
    let mut c: u16 = 0xFFFF;
    for i in 0..nbits {
        if i == 16 {
            r.pos += 16; // skip the CRC word itself
        }
        let fb = ((c >> 15) as u32 ^ r.get(1)) & 1;
        c <<= 1;
        if fb == 1 {
            c ^= 0x8005;
        }
    }
    c
}

#[derive(Default)]
pub struct Decoder {
    v: [Vec<f32>; 2],
}

impl Decoder {
    /// Decodes one frame, appending interleaved PCM (−1 … 1). `None` when the frame is not valid
    /// Layer II or its header CRC fails.
    pub fn decode(&mut self, frame: &[u8], out: &mut Vec<f32>) -> Option<Header> {
        let h = Header::parse(frame)?;
        if frame.len() < h.len {
            return None;
        }
        let table = h.table();
        let sblimit = table.len();
        let nch = h.channels;
        let bound = if h.mode == 1 {
            (4 * (h.mode_ext as usize + 1)).min(sblimit)
        } else {
            sblimit
        };
        let mut r = Reader {
            b: frame,
            pos: if h.crc { 48 } else { 32 },
        };
        let mut alloc = [[0u16; 32]; 2];
        for (sb, a) in table.iter().enumerate() {
            for ch in 0..nch {
                if sb < bound || ch == 0 {
                    alloc[ch][sb] = a[r.get(nbal(a)) as usize];
                } else {
                    alloc[ch][sb] = alloc[0][sb];
                }
            }
        }
        let mut scfsi = [[0u32; 32]; 2];
        for sb in 0..sblimit {
            for ch in 0..nch {
                if alloc[ch][sb] != 0 {
                    scfsi[ch][sb] = r.get(2);
                }
            }
        }
        if h.crc {
            let crc = u16::from_be_bytes([frame[4], frame[5]]);
            if header_crc(frame, r.pos - 32) != crc {
                return None;
            }
        }
        let mut sf = [[[0f32; 3]; 32]; 2];
        for sb in 0..sblimit {
            for ch in 0..nch {
                if alloc[ch][sb] == 0 {
                    continue;
                }
                let s = &mut sf[ch][sb];
                match scfsi[ch][sb] {
                    0 => {
                        *s = [
                            scalefactor(r.get(6)),
                            scalefactor(r.get(6)),
                            scalefactor(r.get(6)),
                        ]
                    }
                    1 => {
                        let (a, b) = (scalefactor(r.get(6)), scalefactor(r.get(6)));
                        *s = [a, a, b];
                    }
                    2 => *s = [scalefactor(r.get(6)); 3],
                    _ => {
                        let (a, b) = (scalefactor(r.get(6)), scalefactor(r.get(6)));
                        *s = [a, b, b];
                    }
                }
            }
        }
        let (nm, d) = synthesis_tables();
        for v in self.v.iter_mut().take(nch) {
            v.resize(1024, 0.0);
        }
        let start = out.len();
        out.resize(start + 1152 * nch, 0.0);
        let mut samples = [[[0f32; 3]; 32]; 2];
        for gr in 0..12 {
            for sb in 0..sblimit {
                for ch in 0..nch {
                    let m = alloc[ch][sb];
                    if m == 0 || (sb >= bound && ch == 1) {
                        continue;
                    }
                    let (bits, grouped) = bits_for(m);
                    let mut v = [0u32; 3];
                    if grouped {
                        let mut c = r.get(bits);
                        for x in &mut v {
                            *x = c % m as u32;
                            c /= m as u32;
                        }
                    } else {
                        for x in &mut v {
                            *x = r.get(bits);
                        }
                    }
                    let k = sf[ch][sb][gr / 4];
                    for (s, &x) in samples[ch][sb].iter_mut().zip(&v) {
                        *s = ((2 * x + 1) as f32 / m as f32 - 1.0) * k;
                    }
                    if sb >= bound {
                        // Intensity stereo: the right channel shares the samples with its own scale factors.
                        let k1 = sf[1][sb][gr / 4];
                        for (i, &x) in v.iter().enumerate() {
                            samples[1][sb][i] = ((2 * x + 1) as f32 / m as f32 - 1.0) * k1;
                        }
                    }
                }
            }
            for ch in 0..nch {
                for s in 0..3 {
                    let v = &mut self.v[ch];
                    v.copy_within(0..960, 64);
                    for i in 0..64 {
                        let row = &nm[i * 32..i * 32 + 32];
                        v[i] = (0..sblimit)
                            .map(|k| {
                                row[k]
                                    * if alloc[ch][k] != 0 {
                                        samples[ch][k][s]
                                    } else {
                                        0.0
                                    }
                            })
                            .sum();
                    }
                    for j in 0..32 {
                        let mut acc = 0.0;
                        for i in 0..8 {
                            acc += v[128 * i + j] * d[64 * i + j]
                                + v[128 * i + 96 + j] * d[64 * i + 32 + j];
                        }
                        out[start + ((gr * 3 + s) * 32 + j) * nch + ch] = acc;
                    }
                }
            }
            // Unallocated sub-bands must read as silence in the next granule.
            samples = [[[0f32; 3]; 32]; 2];
        }
        Some(h)
    }
}

/// Mono MPEG-1 Layer II encoder at 48 kHz for the test modulator: analysis filter bank (table C.1),
/// scale factors, a fixed allocation of the loudest sub-bands. Frames leave `pad` bytes at the end
/// for X-PAD, ScF-CRC and F-PAD, which the caller fills.
pub struct Encoder {
    kbps: u32,
    x: Vec<f32>,
    pcm: Vec<f32>,
}

impl Encoder {
    pub fn new(kbps: u32) -> Self {
        Self {
            kbps,
            x: vec![0.0; 512],
            pcm: Vec::new(),
        }
    }

    fn analysis(&mut self, input: &[f32]) -> [f32; 32] {
        // shortcut: the analysis matrix is recomputed per call (cheap for test signals only).
        self.x.rotate_right(32);
        for (i, &s) in input.iter().enumerate() {
            self.x[31 - i] = s;
        }
        let mut y = [0f32; 64];
        for (i, yi) in y.iter_mut().enumerate() {
            *yi = (0..8)
                .map(|j| MP2_WINDOW[i + 64 * j] * self.x[i + 64 * j])
                .sum();
        }
        let mut s = [0f32; 32];
        for (i, si) in s.iter_mut().enumerate() {
            *si = y
                .iter()
                .enumerate()
                .map(|(k, &yk)| {
                    ((2 * i + 1) as f64 * (k as f64 - 16.0) * PI / 64.0).cos() as f32 * yk
                })
                .sum();
        }
        s
    }

    /// Encodes 1 152 samples into one frame of `kbps × 3` bytes whose last `pad` bytes are zero.
    pub fn frame(&mut self, pcm: &[f32], pad: usize) -> Vec<u8> {
        self.pcm.clear();
        self.pcm.extend_from_slice(pcm);
        let mut sb = [[0f32; 36]; 32];
        for t in 0..36 {
            let chunk: Vec<f32> = self.pcm[t * 32..t * 32 + 32].to_vec();
            let s = self.analysis(&chunk);
            for k in 0..32 {
                sb[k][t] = s[k];
            }
        }
        let len = self.kbps as usize * 3;
        let table: &[Alloc] = if self.kbps <= 48 {
            &MP2_TABLE_5
        } else {
            &MP2_TABLE_4
        };
        // Scale factor index per part: the smallest scale factor above the part's peak.
        let sfi = |k: usize, p: usize| {
            let peak = sb[k][p * 12..p * 12 + 12]
                .iter()
                .fold(0f32, |a, s| a.max(s.abs()));
            (0..63).rev().find(|&i| scalefactor(i) > peak).unwrap_or(0)
        };
        // Allocation: sub-bands louder than −60 dBFS get the largest step count up to 255 levels
        // that fits, loudest first.
        let mut budget =
            (len - pad) as i64 * 8 - 48 - table.iter().map(|a| nbal(a) as i64).sum::<i64>();
        let mut order: Vec<usize> = (0..table.len()).collect();
        order.sort_by_key(|&k| sfi(k, 0).min(sfi(k, 1)).min(sfi(k, 2)));
        let mut alloc = [0usize; 32];
        for &k in &order {
            if (0..3).map(|p| sfi(k, p)).min().unwrap() > 27 {
                break;
            }
            for (idx, &m) in table[k].iter().enumerate().rev() {
                if m == 0 || m > 255 {
                    continue;
                }
                let (bits, grouped) = bits_for(m);
                let cost = 2 + 18 + if grouped { 12 * bits } else { 36 * bits } as i64;
                if cost <= budget {
                    budget -= cost;
                    alloc[k] = idx;
                    break;
                }
            }
        }
        let mut w = Writer::default();
        // Header: sync, MPEG-1, layer II, CRC present; bit rate; 48 kHz; mono.
        let bi = [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
        ]
        .iter()
        .position(|&b| b == self.kbps)
        .expect("MPEG-1 bit rate") as u32;
        w.put(0xFFF, 12);
        w.put(0b1100, 4);
        w.put(bi, 4);
        w.put(0b0100, 4);
        w.put(0b1100_0000, 8);
        w.put(0, 16); // CRC, filled in below
        for (k, a) in table.iter().enumerate() {
            w.put(alloc[k] as u32, nbal(a));
        }
        for &a in &alloc[..table.len()] {
            if a != 0 {
                w.put(0, 2); // scfsi 0: three scale factors
            }
        }
        let crc_bits = w.n - 48 + 16;
        for k in 0..table.len() {
            if alloc[k] != 0 {
                for p in 0..3 {
                    w.put(sfi(k, p), 6);
                }
            }
        }
        for gr in 0..12 {
            for k in 0..table.len() {
                if alloc[k] == 0 {
                    continue;
                }
                let m = table[k][alloc[k]] as u32;
                let (bits, grouped) = bits_for(m as u16);
                let scale = scalefactor(sfi(k, gr / 4));
                let q = |x: f32| {
                    (((x / scale + 1.0) * m as f32 - 1.0) / 2.0)
                        .round()
                        .clamp(0.0, m as f32 - 1.0) as u32
                };
                let v: Vec<u32> = (0..3).map(|s| q(sb[k][gr * 3 + s])).collect();
                if grouped {
                    w.put(v[0] + m * v[1] + m * m * v[2], bits);
                } else {
                    for x in v {
                        w.put(x, bits);
                    }
                }
            }
        }
        let mut out = w.out;
        out.resize(len, 0);
        let crc = header_crc(&out, crc_bits);
        out[4..6].copy_from_slice(&crc.to_be_bytes());
        out
    }
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    n: usize,
}

impl Writer {
    fn put(&mut self, v: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.n.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().unwrap() |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (0.5 * (2.0 * PI * hz * i as f64 / 48_000.0).sin()) as f32)
            .collect()
    }

    #[test]
    fn layer_ii_round_trip_of_a_tone() {
        let pcm = tone(1000.0, 1152 * 20);
        let mut enc = Encoder::new(128);
        let mut dec = Decoder::default();
        let mut out = Vec::new();
        for f in pcm.chunks(1152) {
            let frame = enc.frame(f, 8);
            assert_eq!(frame.len(), 384);
            let h = dec.decode(&frame, &mut out).expect("valid frame");
            assert_eq!((h.rate, h.kbps, h.channels, h.len), (48_000, 128, 1, 384));
        }
        // The filter banks together delay by 481 samples (the 1 kHz tone repeats every 48).
        let snr = |delay: usize| {
            let err: f64 = (4000..20_000)
                .map(|i| (out[i] - pcm[i - delay]) as f64)
                .map(|e| e * e)
                .sum::<f64>();
            let sig: f64 = (4000..20_000).map(|i| (pcm[i] as f64).powi(2)).sum::<f64>();
            10.0 * (sig / err).log10()
        };
        let best = (400..600)
            .max_by(|&a, &b| snr(a).total_cmp(&snr(b)))
            .unwrap();
        assert!(
            snr(best) > 30.0 && (best - 481) % 48 == 0,
            "SNR {:.1} dB at delay {best}",
            snr(best)
        );
    }

    #[test]
    fn crc_failure_rejects_the_frame() {
        let mut enc = Encoder::new(64);
        let mut frame = enc.frame(&tone(440.0, 1152), 8);
        frame[6] ^= 0x40;
        assert!(Decoder::default().decode(&frame, &mut Vec::new()).is_none());
    }
}
