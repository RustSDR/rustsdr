//! SMOG-P, SMOG-1 and MRC-100 repeat-accumulate (RA) frames (FSK at 1250–12500 Bd), after
//! gr-satellites `smogp_ra_deframer.py`, `lib/decode_ra_code_impl.cc` and `lib/radecoder/`
//! (GPL-3.0-or-later; the RA code © Miklos Maroti, reentrant version © Daniel Estevez): a sync word,
//! then an RA codeword of 16-bit words (sent little-endian, each byte MSB first) at rate 1/2,
//! min-sum decoded in 40 passes. SMOG-1 adds a CRC-16/ARC at the end, MRC-100 a CRC-16/CCITT-FALSE
//! in bytes 1–2; SMOG-P has no check, so its frame must re-encode to the received bits.
//!
//! [`Signalling`]: SMOG-P's uncoded signalling frames, after gr-satellites
//! `smogp_signalling_deframer.py`: a 64-bit sync word (up to 8 wrong bits) and 64 bytes, with no
//! check of their own.

use crate::{Step, SyncFrames, crc16_lsb, crc16_msb};

const PUNCTURE: usize = 3;
const BITS: usize = 16;
const PASSES: usize = 40;
const MASKS: [[u16; 4]; 9] = [
    [0x12, 0x17, 0x1B, 0x1E],
    [0x21, 0x2D, 0x30, 0x39],
    [0x41, 0x53, 0x69, 0x7B],
    [0x8E, 0xAF, 0xC3, 0xE7],
    [0x108, 0x13B, 0x168, 0x1DC],
    [0x204, 0x2E3, 0x369, 0x3AA],
    [0x415, 0x4BF, 0x553, 0x62B],
    [0x83E, 0x939, 0xAF5, 0xD70],
    [0x1013, 0x109D, 0x117D, 0x1271],
];

/// The RA code for `data` 16-bit words.
pub struct Ra {
    data: usize,
    chck: usize,
    code: usize,
    highbit: u32,
    masks: [u16; 4],
}

/// The interleaver: an LFSR that visits every data word once per pass.
struct Lfsr {
    mask: u16,
    state: u16,
    offset: u16,
    data: u16,
    highbit: u32,
}

impl Lfsr {
    fn new(ra: &Ra, seqno: usize) -> Self {
        let offset = (ra.data >> (1 + seqno)) as u16;
        Self { mask: ra.masks[seqno], state: 1 + seqno as u16 + offset, offset, data: ra.data as u16, highbit: ra.highbit }
    }

    fn out(&self) -> usize {
        let mut b = self.state - 1;
        if b < self.offset {
            b += self.data;
        }
        (b - self.offset) as usize
    }

    fn next(&mut self) -> usize {
        loop {
            let b = self.state & 1;
            self.state = self.state >> 1 ^ (0u16.wrapping_sub(b) & self.mask);
            if self.state <= self.data {
                return self.out();
            }
        }
    }

    fn prev(&mut self) -> usize {
        loop {
            let b = self.state >> self.highbit;
            self.state = self.state << 1 ^ (0u16.wrapping_sub(b) & (1 | self.mask << 1));
            if self.state <= self.data {
                return self.out();
            }
        }
    }
}

fn llr_min(a: f32, b: f32) -> f32 {
    a.abs().min(b.abs()).copysign(a * b)
}

impl Ra {
    pub fn new(data: usize) -> Self {
        let chck = data.div_ceil(PUNCTURE);
        let (mut highbit, mut d) = (4, data);
        while d >= 32 {
            d /= 2;
            highbit += 1;
        }
        Self { data, chck, code: data + 3 * chck, highbit, masks: MASKS[highbit as usize - 4] }
    }

    /// Codeword bytes for `data * 2` data bytes.
    pub fn code_bytes(&self) -> usize {
        self.code * 2
    }

    pub fn encode(&self, packet: &[u16]) -> Vec<u16> {
        let mut lfsr = Lfsr::new(self, 0);
        let (mut next, mut pass) = (0u16, 0usize);
        (0..self.code)
            .map(|_| {
                let mut word = next;
                let mut count = if pass == 0 { 1 } else { PUNCTURE };
                loop {
                    word = word.rotate_right(1);
                    let pos = lfsr.next();
                    word ^= packet[pos];
                    if pos == pass {
                        break;
                    }
                    count -= 1;
                    if count == 0 {
                        break;
                    }
                }
                if count != 0 {
                    next = 0;
                    pass = (pass + 1) % 4;
                    lfsr = Lfsr::new(self, pass);
                } else {
                    next = word;
                }
                word
            })
            .collect()
    }

    /// One pass of the min-sum decoder over one of the four sub-codes.
    fn improve(&self, lfsr: &mut Lfsr, dataword: &mut [f32], forward: &mut [f32], cw: &[f32], puncture: usize, half: bool) {
        let mut accu = [f32::MAX; BITS];
        let mut ptr = 0;
        let mut pos = 0;
        for index in 0..self.data {
            pos = lfsr.next();
            for bit in 0..BITS {
                forward[index * BITS + bit] = accu[bit];
                accu[bit] = llr_min(accu[bit], dataword[pos * BITS + bit]);
            }
            if (index + 1) % puncture == 0 {
                for a in &mut accu {
                    *a += cw[ptr];
                    ptr += 1;
                }
            }
            accu.rotate_left(1);
        }
        if !self.data.is_multiple_of(puncture) {
            for (bit, a) in accu.iter_mut().enumerate() {
                *a += 2.0 * cw[ptr + (bit + 1) % BITS];
            }
        }
        for index in (0..self.data).rev() {
            accu.rotate_right(1);
            if (index + 1) % puncture == 0 {
                for a in accu.iter_mut().rev() {
                    ptr -= 1;
                    *a += cw[ptr];
                }
            }
            for (bit, a) in accu.iter_mut().enumerate() {
                let left = llr_min(forward[index * BITS + bit], *a);
                let mut data = dataword[pos * BITS + bit];
                *a = llr_min(*a, data);
                if half {
                    data *= 0.5;
                }
                dataword[pos * BITS + bit] = left + data;
            }
            pos = lfsr.prev();
        }
    }

    /// Soft bits of the codeword (`code * 16`, word by word from bit 0; positive is bit 0) → words.
    pub fn decode(&self, soft: &[f32]) -> Vec<u16> {
        let mut dataword = vec![0f32; self.data * BITS];
        let mut forward = vec![0f32; self.data * BITS];
        for pass in 0..PASSES {
            let mut off = 0;
            for seqno in 0..4 {
                let mut lfsr = Lfsr::new(self, seqno);
                let puncture = if seqno == 0 { 1 } else { PUNCTURE };
                self.improve(&mut lfsr, &mut dataword, &mut forward, &soft[off..], puncture, pass > 0);
                off += if seqno == 0 { self.data } else { self.chck } * BITS;
            }
        }
        dataword.as_chunks::<BITS>().0.iter().map(|w| w.iter().enumerate().fold(0, |a, (i, &d)| a | ((d < 0.0) as u16) << i)).collect()
    }
}

/// Codeword bytes → soft bits in the decoder's order: within each byte LSB first, positive is 0.
fn soft_bits(bytes: &[u8]) -> Vec<f32> {
    bytes.iter().flat_map(|&b| (0..8).map(move |i| if b >> i & 1 == 1 { -1.0 } else { 1.0 })).collect()
}

/// Data bytes if the codeword bytes decode (`check` none: re-encoding must match most bits).
fn decode(ra: &Ra, bytes: &[u8], strict: bool) -> Option<Vec<u8>> {
    let soft = soft_bits(bytes);
    let words = ra.decode(&soft);
    if strict {
        let recode = ra.encode(&words);
        let wrong: usize = recode.iter().zip(soft.as_chunks::<BITS>().0).map(|(w, s)| (0..BITS).filter(|&i| (w >> i & 1 == 1) != (s[i] < 0.0)).count()).sum();
        // gr-satellites accepts up to 35 % wrong; with no CRC behind it a tighter bound keeps noise out.
        if wrong * 100 > ra.code * BITS * 12 {
            return None;
        }
    }
    Some(words.iter().flat_map(|w| w.to_le_bytes()).collect())
}

/// The three framings: sync word (bits, length, wrong bits allowed), data sizes, check.
#[derive(Clone, Copy, PartialEq)]
pub enum Variant {
    SmogP,
    Smog1,
    Mrc100,
}

impl Variant {
    fn sync(self) -> (u64, u32, u32) {
        match self {
            Variant::SmogP => (0x2DD4, 16, 0),
            Variant::Smog1 => (0x2DD4_63C5_3599, 48, 6),
            Variant::Mrc100 => (0xE31C_9DAE, 32, 4),
        }
    }
    fn sizes(self) -> &'static [usize] {
        match self {
            Variant::Mrc100 => &[126],
            _ => &[128, 256],
        }
    }
    fn check(self, d: &[u8]) -> bool {
        let n = d.len();
        match self {
            Variant::SmogP => true,
            Variant::Smog1 => crc16_lsb(&d[..n - 2], 0xA001, 0) == u16::from_le_bytes([d[n - 2], d[n - 1]]),
            Variant::Mrc100 => {
                let body: Vec<u8> = std::iter::once(d[0]).chain(d[3..].iter().copied()).collect();
                crc16_msb(&body, 0x1021, 0xFFFF) == u16::from_le_bytes([d[1], d[2]])
            }
        }
    }
}

pub struct RaFrames {
    variant: Variant,
    frames: SyncFrames,
    codes: Vec<Ra>,
}

impl RaFrames {
    pub fn new(variant: Variant) -> Self {
        let (sync, len, wrong) = variant.sync();
        Self { variant, frames: SyncFrames::with(sync, len, wrong), codes: variant.sizes().iter().map(|&s| Ra::new(s / 2)).collect() }
    }

    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let (codes, v) = (&self.codes, self.variant);
        let last = codes.last().map_or(0, Ra::code_bytes);
        self.frames.push(bit, |b| {
            let f = codes.iter().find(|c| c.code_bytes() == b.len()).and_then(|c| decode(c, b, v == Variant::SmogP)).filter(|d| v.check(d));
            match f {
                Some(f) => Step::Stop(Some(f)),
                None if b.len() >= last => Step::Stop(None),
                None => Step::More,
            }
        })
    }
}

/// Transmitter side: sync word and codeword bytes for `data` (126, 128 or 256 bytes; for SMOG-1
/// and MRC-100 with room for the CRC, which is filled in).
pub fn encode(variant: Variant, data: &[u8]) -> Vec<u8> {
    let mut d = data.to_vec();
    let n = d.len();
    match variant {
        Variant::SmogP => {}
        Variant::Smog1 => {
            let c = crc16_lsb(&d[..n - 2], 0xA001, 0);
            d[n - 2..].copy_from_slice(&c.to_le_bytes());
        }
        Variant::Mrc100 => {
            let body: Vec<u8> = std::iter::once(d[0]).chain(d[3..].iter().copied()).collect();
            d[1..3].copy_from_slice(&crc16_msb(&body, 0x1021, 0xFFFF).to_le_bytes());
        }
    }
    let words: Vec<u16> = d.as_chunks::<2>().0.iter().map(|&b| u16::from_le_bytes(b)).collect();
    let (sync, len, _) = variant.sync();
    let sync = (0..len / 8).rev().map(|i| (sync >> (8 * i)) as u8);
    sync.chain(Ra::new(words.len()).encode(&words).iter().flat_map(|w| w.to_le_bytes())).collect()
}

const SIGNALLING_SYNC: u64 = 0x2DD4_97FD_D37B_0F1F;
const SIGNALLING_LEN: usize = 64;

/// SMOG-P signalling frames in hard bits.
pub struct Signalling(SyncFrames);

impl Default for Signalling {
    fn default() -> Self {
        Self(SyncFrames::with(SIGNALLING_SYNC, 64, 8))
    }
}

impl Signalling {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        self.0.push(bit, |b| if b.len() == SIGNALLING_LEN { Step::Stop(Some(b.to_vec())) } else { Step::More })
    }
}

/// Transmitter side: sync word and the 64 bytes.
pub fn encode_signalling(data: &[u8; 64]) -> Vec<u8> {
    SIGNALLING_SYNC.to_be_bytes().iter().chain(data).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits;

    fn run(variant: Variant, tx: &[u8], flip: impl Fn(usize) -> bool) -> Vec<Vec<u8>> {
        let mut rx = RaFrames::new(variant);
        let line: Vec<bool> = [0x55u8; 8].iter().chain(tx).chain(&[0x55; 8]).flat_map(|&b| bits(b)).collect();
        line.iter().enumerate().filter_map(|(i, &b)| rx.push(b ^ flip(i))).collect()
    }

    #[test]
    fn every_variant_and_size_with_errors() {
        for v in [Variant::SmogP, Variant::Smog1, Variant::Mrc100] {
            for &size in v.sizes() {
                let data: Vec<u8> = (0..size).map(|i| (i * 7 + size) as u8).collect();
                let tx = encode(v, &data);
                let want = |d: &[u8]| {
                    let mut w = d.to_vec();
                    let n = w.len();
                    if v == Variant::Smog1 {
                        w[n - 2..].copy_from_slice(&crc16_lsb(&d[..n - 2], 0xA001, 0).to_le_bytes());
                    }
                    if v == Variant::Mrc100 {
                        let body: Vec<u8> = std::iter::once(d[0]).chain(d[3..].iter().copied()).collect();
                        w[1..3].copy_from_slice(&crc16_msb(&body, 0x1021, 0xFFFF).to_le_bytes());
                    }
                    w
                };
                let sync_bits = 64 + v.sync().1 as usize;
                // One bit in 25 wrong after the sync word: corrected.
                assert_eq!(run(v, &tx, |i| i > sync_bits && i % 25 == 3), vec![want(&data)], "{size}");
                // Inverted polarity.
                assert_eq!(run(v, &tx, |_| true), vec![want(&data)], "{size}");
                // One in 4: too many.
                assert!(run(v, &tx, |i| i > sync_bits && i % 4 == 1).is_empty(), "{size}");
            }
        }
    }

    #[test]
    fn noise_after_a_smogp_sync_word_is_rejected() {
        let mut x = 12345u32;
        for _ in 0..5 {
            let tx: Vec<u8> = [0x2D, 0xD4]
                .into_iter()
                .chain((0..600).map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                }))
                .collect();
            assert!(run(Variant::SmogP, &tx, |_| false).is_empty());
        }
    }

    #[test]
    fn signalling_frame_with_errors_and_a_broken_sync() {
        let data: [u8; 64] = std::array::from_fn(|i| (i * 9 + 1) as u8);
        let tx = encode_signalling(&data);
        let mut rx = Signalling::default();
        let line: Vec<bool> = [0x55u8; 8].iter().chain(&tx).chain(&[0x55; 8]).flat_map(|&b| bits(b)).collect();
        // 8 wrong bits in the sync word, inverted: still found.
        let got: Vec<_> = line.iter().enumerate().filter_map(|(i, &b)| rx.push(!b ^ ((64..128).contains(&i) && i % 8 == 0))).collect();
        assert_eq!(got, vec![data.to_vec()]);
        // 9 wrong: not.
        let mut rx = Signalling::default();
        assert!(line.iter().enumerate().all(|(i, &b)| rx.push(b ^ ((64..128).contains(&i) && i % 8 == 0 || i == 65)).is_none()));
    }
}
