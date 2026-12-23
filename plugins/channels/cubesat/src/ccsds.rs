//! CCSDS framings as cubesats use them, after gr-satellites `ccsds_rs_deframer.py`,
//! `ccsds_concatenated_deframer.py`, `hier/ccsds_viterbi.py`, `lib/decode_rs_impl.cc` and libfec's
//! `taltab.c` (GPL-3.0-or-later, © Daniel Estevez; libfec © Phil Karn): the ASM 0x1ACFFC1D, the CCSDS
//! randomiser and Reed-Solomon (255,223) in the dual or conventional basis, interleaved up to depth
//! 5 ("CCSDS Reed-Solomon"), optionally behind the r=1/2 k=7 convolutional code and a differential
//! (NRZ-M) precoding ("CCSDS Concatenated").
//!
//! The satellite files fix frame size, basis, code convention and precoding per satellite; with no
//! satellite chosen every frame size they use is tried in both bases, and every convention is
//! searched for in the soft symbols.

use crate::{Step, SyncFrames, conv_encode};
use sdr_ch_wxsat::fec::{ASM, Rs, from_dual_table, pn_sequence, to_dual};

/// (data bytes, RS interleave depth) of every CCSDS satellite in gr-satellites' satellite files.
const SIZES: [(usize, usize); 5] = [(114, 1), (128, 1), (223, 1), (892, 4), (1115, 5)];
/// The longest coded frame, in bytes.
const MAX_LEN: usize = 1115 + 5 * 32;

/// Randomiser, Reed-Solomon and de-interleaving after the sync word.
pub struct Back {
    rs: Rs,
    from_dual: [u8; 256],
}

impl Default for Back {
    fn default() -> Self {
        Self { rs: Rs::default(), from_dual: from_dual_table() }
    }
}

impl Back {
    /// The frame, if `bytes` (from just after the ASM) are exactly one of the known frame lengths and
    /// pass Reed-Solomon in either basis.
    fn frame(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let &(_, depth) = SIZES.iter().find(|(size, depth)| size + 32 * depth == bytes.len())?;
        // A constant line (silence, a stuck bit) derandomises to the randomiser's own sequence,
        // which passes Reed-Solomon.
        if bytes.iter().all(|&b| b == bytes[0]) && (bytes[0] == 0 || bytes[0] == 0xFF) {
            return None;
        }
        let plain: Vec<u8> = bytes.iter().zip(pn_sequence(bytes.len())).map(|(b, p)| b ^ p).collect();
        [true, false].into_iter().find_map(|dual| self.rs(&plain, depth, dual))
    }

    pub(crate) fn rs(&self, msg: &[u8], depth: usize, dual: bool) -> Option<Vec<u8>> {
        let nn = msg.len() / depth;
        let pad = 255 - nn;
        let mut out = vec![0; msg.len() - 32 * depth];
        for j in 0..depth {
            let mut cw = vec![0u8; 255];
            for k in 0..nn {
                let b = msg[j + k * depth];
                cw[pad + k] = if dual { self.from_dual[b as usize] } else { b };
            }
            self.rs.decode(&mut cw)?;
            for k in 0..nn - 32 {
                out[j + k * depth] = if dual { to_dual(cw[pad + k]) } else { cw[pad + k] };
            }
        }
        Some(out)
    }
}

impl Back {
    /// Data and parity of one shortened codeword (up to 223 data bytes), in the dual basis when
    /// `dual`; not randomised.
    pub fn encode(&self, data: &[u8], dual: bool) -> Vec<u8> {
        let pad = 223 - data.len();
        let mut msg = vec![0u8; pad];
        msg.extend(data.iter().map(|&b| if dual { self.from_dual[b as usize] } else { b }));
        let par = self.rs.encode(&msg);
        msg[pad..].iter().chain(&par).map(|&b| if dual { to_dual(b) } else { b }).collect()
    }
}

/// "CCSDS Reed-Solomon" on hard bits (either polarity).
pub struct RsFrames {
    frames: SyncFrames,
    back: Back,
}

impl Default for RsFrames {
    fn default() -> Self {
        Self { frames: SyncFrames::new(ASM), back: Back::default() }
    }
}

impl RsFrames {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let back = &self.back;
        self.frames.push(bit, |b| match back.frame(b) {
            Some(f) => Step::Stop(Some(f)),
            None if b.len() >= MAX_LEN => Step::Stop(None),
            None => Step::More,
        })
    }
}

/// Convolutional code conventions (gr-satellites `ccsds_viterbi`): taps of the first and second
/// output, and which output is inverted. CCSDS, NASA-DSN and both uninverted.
pub const CONVENTIONS: [([u8; 2], [bool; 2]); 4] = [
    ([0x4F, 0x6D], [false, true]),
    ([0x6D, 0x4F], [true, false]),
    ([0x4F, 0x6D], [false, false]),
    ([0x6D, 0x4F], [false, false]),
];

/// The coder's input bits for the ASM, NRZ-M coded when `diff` (starting from level 0).
fn asm_input(diff: bool) -> Vec<u8> {
    let mut level = 0;
    (0..32)
        .map(|i| {
            let b = (ASM >> (31 - i) & 1) as u8;
            level ^= b;
            if diff { level } else { b }
        })
        .collect()
}

/// Symbols of ASM bits 6..32 (the first six depend on the bits before), as ±1.
fn template(conv: usize, diff: bool) -> Vec<f32> {
    let (g, inv) = CONVENTIONS[conv];
    conv_encode(&asm_input(diff), g, inv)[12..].iter().map(|&b| if b == 1 { 1.0 } else { -1.0 }).collect()
}

/// A found ASM: absolute index of its first templated symbol, the template, and the sign.
struct Hit {
    at: usize,
    variant: usize,
    sign: f32,
    /// Next frame size to try (index into `SIZES` sorted by length).
    next: usize,
}

/// "CCSDS Concatenated" on soft symbols (positive is bit 1): finds the coded ASM in any
/// convention, symbol alignment and polarity, with or without NRZ-M, then Viterbi-decodes the
/// frame from the ASM's known coder state.
pub struct Concatenated {
    /// (convention, NRZ-M, template).
    templates: Vec<(usize, bool, Vec<f32>)>,
    buf: Vec<f32>,
    /// Absolute index of `buf[0]`.
    base: usize,
    /// Absolute index of the next window start to correlate.
    scan: usize,
    hits: Vec<Hit>,
    back: Back,
    /// Frame lengths in bytes, shortest first.
    lens: Vec<usize>,
}

const TLEN: usize = 52;
/// Wrong coded ASM symbols allowed: noise matches this well about once in 10⁷ windows.
const MAX_WRONG: usize = 8;
/// Bits decoded past the frame so its last bits are settled.
const MARGIN: usize = 48;

impl Default for Concatenated {
    fn default() -> Self {
        let templates = (0..4).flat_map(|c| [false, true].map(|d| (c, d, template(c, d)))).collect();
        let mut lens: Vec<usize> = SIZES.iter().map(|(s, d)| s + 32 * d).collect();
        lens.sort();
        Self { templates, buf: Vec::new(), base: 0, scan: 0, hits: Vec::new(), back: Back::default(), lens }
    }
}

impl Concatenated {
    pub fn process(&mut self, soft: &[f32]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(soft);
        let end = self.base + self.buf.len();
        while self.scan + TLEN <= end {
            let w = &self.buf[self.scan - self.base..][..TLEN];
            for (v, (_, _, t)) in self.templates.iter().enumerate() {
                let wrong = t.iter().zip(w).filter(|(a, b)| (**a > 0.0) != (**b > 0.0)).count();
                for (n, sign) in [(wrong, 1.0), (TLEN - wrong, -1.0)] {
                    if n <= MAX_WRONG && self.hits.len() < 64 {
                        self.hits.push(Hit { at: self.scan, variant: v, sign, next: 0 });
                    }
                }
            }
            self.scan += 1;
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.hits.len() {
            match self.try_hit(i, end) {
                Step::More => i += 1,
                Step::Stop(f) => {
                    let at = self.hits.remove(i).at;
                    if let Some(f) = f {
                        // Other conventions that matched the same ASM are done with too.
                        self.hits.retain(|h| h.at.abs_diff(at) > TLEN);
                        i = 0;
                        out.push(f);
                    }
                }
            }
        }
        let keep = self.hits.iter().map(|h| h.at).min().unwrap_or(self.scan).min(self.scan);
        self.buf.drain(..keep - self.base);
        self.base = keep;
        out
    }

    /// Decodes the next frame size of hit `i` if its symbols are in.
    fn try_hit(&mut self, i: usize, end: usize) -> Step {
        let h = &mut self.hits[i];
        let Some(&len) = self.lens.get(h.next) else { return Step::Stop(None) };
        let start = h.at + TLEN;
        let nbits = len * 8;
        if start + 2 * (nbits + MARGIN) > end {
            return Step::More;
        }
        h.next += 1;
        let (conv, diff, _) = self.templates[h.variant];
        let (g, inv) = CONVENTIONS[conv];
        let asm = asm_input(diff);
        let state = asm[26..].iter().fold(0usize, |s, &b| s << 1 | b as usize);
        let mut v = sdr_dsp::viterbi::Viterbi::starting_at(g[0], g[1], state);
        let flip = |k: usize, x: f32| if inv[k] { -x } else { x } * h.sign;
        let s = &self.buf[start - self.base..][..2 * (nbits + MARGIN)];
        for p in s.as_chunks::<2>().0 {
            v.push(flip(0, p[0]), flip(1, p[1]));
        }
        let m = v.metric();
        let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
        let mut bits = Vec::new();
        v.traceback(best, MARGIN, &mut bits);
        if diff {
            let mut last = asm[31];
            for b in &mut bits {
                (*b, last) = (*b ^ last, *b);
            }
        }
        match self.back.frame(&crate::pack(&bits)) {
            Some(f) => Step::Stop(Some(f)),
            None => Step::More,
        }
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// One frame (`data` of a known frame size) after the ASM: RS parity per interleave path,
    /// interleaved, randomised, in the dual basis when `dual`.
    pub fn rs_frame(data: &[u8], dual: bool) -> Vec<u8> {
        let &(_, depth) = SIZES.iter().find(|(s, _)| *s == data.len()).expect("a known frame size");
        let rs = Rs::default();
        let back = Back::default();
        let k = data.len() / depth;
        let mut out = vec![0; data.len() + 32 * depth];
        for j in 0..depth {
            let mut msg = vec![0u8; 223 - k];
            msg.extend((0..k).map(|i| data[j + i * depth]).map(|b| if dual { back.from_dual[b as usize] } else { b }));
            let par = rs.encode(&msg);
            for (i, &b) in msg[223 - k..].iter().chain(&par).enumerate() {
                out[j + i * depth] = if dual { to_dual(b) } else { b };
            }
        }
        crate::randomise(&mut out);
        out
    }

    /// Coded symbol bits for `idle` filler bytes, the ASM and `frame` (from [`rs_frame`]), with the
    /// convention `conv` (index into [`CONVENTIONS`]) and NRZ-M when `diff`.
    pub fn concatenated(frame: &[u8], conv: usize, diff: bool, idle: usize) -> Vec<u8> {
        let bytes: Vec<u8> = std::iter::repeat_n(0x55, idle).chain(ASM.to_be_bytes()).chain(frame.iter().copied()).chain([0x55; 16]).collect();
        let mut level = 0;
        let bits: Vec<u8> = bytes
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1))
            .map(|b| {
                level ^= b;
                if diff { level } else { b }
            })
            .collect();
        let (g, inv) = CONVENTIONS[conv];
        conv_encode(&bits, g, inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits;

    #[test]
    fn dual_basis_matches_libfec_table() {
        // libfec taltab.c: Taltab[1], [2], [0x80], [0xFF].
        assert_eq!([to_dual(1), to_dual(2), to_dual(0x80), to_dual(0xFF)], [0x7b, 0xaf, 0x8d, 0xbf]);
        let b = Back::default();
        assert!((0..=255u8).all(|x| b.from_dual[to_dual(x) as usize] == x));
    }

    fn rs_decode(frame: &[u8], flip_bytes: &[usize]) -> Vec<Vec<u8>> {
        let mut f = frame.to_vec();
        for &i in flip_bytes {
            f[i] ^= 0xA5;
        }
        let mut rx = RsFrames::default();
        [0x55u8; 6].iter().chain(&ASM.to_be_bytes()).chain(&f).chain(&[0x55; 4]).flat_map(|&x| bits(x)).map(|b| !b).filter_map(|b| rx.push(b)).collect()
    }

    #[test]
    fn reed_solomon_frames_all_sizes() {
        for (size, depth) in SIZES {
            let data: Vec<u8> = (0..size).map(|i| (i * 7 + size) as u8).collect();
            for dual in [true, false] {
                let tx = synth::rs_frame(&data, dual);
                // 16 byte errors per interleave path are corrected (polarity inverted as well).
                let flip: Vec<usize> = (0..16 * depth).map(|i| i * 3).collect();
                assert_eq!(rs_decode(&tx, &flip), vec![data.clone()], "{size} {dual}");
                // 17 in one path are not.
                let flip: Vec<usize> = (0..17).map(|i| i * depth).collect();
                assert!(rs_decode(&tx, &flip).is_empty(), "{size} {dual}");
            }
            // A silent line after a marker would derandomise to a codeword: rejected.
            assert!(rs_decode(&vec![0xFF; size + 32 * depth], &[]).is_empty(), "{size}");
        }
    }

    #[test]
    fn concatenated_every_convention() {
        let data: Vec<u8> = (0..114).map(|i| (i * 13) as u8).collect();
        let frame = synth::rs_frame(&data, false);
        let mut x = 99u32;
        for conv in 0..4 {
            for diff in [false, true] {
                let coded = synth::concatenated(&frame, conv, diff, 7 + conv);
                // Soft symbols with noise, one symbol slip at the start, inverted polarity for half.
                let sign = if conv % 2 == 0 { 1.0 } else { -1.0 };
                let soft: Vec<f32> = std::iter::once(0.3)
                    .chain(coded.iter().map(|&b| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        sign * (if b == 1 { 1.0 } else { -1.0 } + (x as f32 / u32::MAX as f32 - 0.5) * 2.4)
                    }))
                    .chain(std::iter::repeat_n(0.1, 3000))
                    .collect();
                let mut rx = Concatenated::default();
                let got: Vec<_> = soft.chunks(500).flat_map(|c| rx.process(c)).collect();
                assert_eq!(got, vec![data.clone()], "conv {conv} diff {diff}");
            }
        }
        // Noise only: nothing.
        let mut rx = Concatenated::default();
        let noise: Vec<f32> = (0..40_000).map(|i| (i * 7919 % 1013) as f32 / 506.0 - 1.0).collect();
        assert!(rx.process(&noise).is_empty());
    }
}
