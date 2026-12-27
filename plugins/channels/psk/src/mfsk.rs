//! MFSK16 keyboard mode, receive, with the matching encoder used by the self-test. 16 tones
//! 15.625 Hz apart at 15.625 baud (symbol length 512 samples at 8000 Hz, base tone 1000 Hz); each
//! symbol carries 4 Gray-coded bits that came from a rate 1/2, K=7 convolutional code (the NASA
//! polynomials 0x6d / 0x4f, the same code and Viterbi this crate already runs for PSKR), a 4x4x10
//! convolutional bit interleaver, and the text in MFSK varicode.
//!
//! This module ports the bit chain only: varicode -> FEC -> interleave -> Gray -> tone, and the
//! inverse. The audio front end (a per-symbol tone FFT with AFC and symbol-timing recovery) is not
//! here; a tracked tone-symbol stream is its input.
//! shortcut: no live audio demod (tone FFT, AFC, symbol sync); feed it tone indices from a tracker
//! once an MFSK front end exists.
//!
//! Ported from fldigi `src/mfsk/mfsk.cxx` (the MFSK16 parameters and the tx/rx bit chain),
//! `src/mfsk/interleave.cxx` (the interleaver), `src/misc/misc.cxx` (`grayencode`/`graydecode`) and
//! `src/mfsk/mfskvaricode.cxx` (the varicode, reused from this crate's `MFSK_VARICODE`), all
//! GPL-3.0-or-later, © Dave Freese W1HKJ and the fldigi authors.

use crate::{MFSK_VARICODE, PSKR_POLY, Viterbi, conv, printable};

/// MFSK16 tones and bits per symbol.
const NUMTONES: usize = 16;
const SYMBITS: usize = 4;
/// Interleaver depth (fldigi `depth`).
const DEPTH: usize = 10;
/// Bits the Viterbi waits before it decides one (about six constraint lengths).
const DELAY: u32 = 45;
/// Interleaver fill byte for the receiver: a neutral erasure (fldigi `PUNCTURE`).
const PUNCTURE: u8 = 128;

/// fldigi 4-bit Gray code (`grayencode`/`graydecode` in `misc.cxx`, low nibble).
fn gray_encode(v: u8) -> u8 {
    (v ^ (v >> 1) ^ (v >> 2) ^ (v >> 3)) & 0x0f
}
fn gray_decode(v: u8) -> u8 {
    (v ^ (v >> 1)) & 0x0f
}

/// fldigi MFSK (de)interleaver (`interleave.cxx`): a `size`x`size`x`depth` convolutional
/// interleaver. Forward on transmit, reverse on receive; the two are inverses.
struct Interleave {
    size: usize,
    depth: usize,
    rev: bool,
    table: Vec<u8>,
}

impl Interleave {
    fn new(size: usize, depth: usize, rev: bool) -> Self {
        Self {
            size,
            depth,
            rev,
            table: vec![if rev { PUNCTURE } else { 0 }; size * size * depth],
        }
    }

    /// Push `size` symbols through every depth stage, returning `size` reordered symbols.
    fn symbols(&mut self, psyms: &mut [u8]) {
        let (size, sq) = (self.size, self.size * self.size);
        for k in 0..self.depth {
            let base = sq * k;
            for i in 0..size {
                for j in 0..size - 1 {
                    self.table[base + size * i + j] = self.table[base + size * i + j + 1];
                }
            }
            for (i, &p) in psyms.iter().enumerate() {
                self.table[base + size * i + size - 1] = p;
            }
            for (i, p) in psyms.iter_mut().enumerate() {
                let col = if self.rev { i } else { size - i - 1 };
                *p = self.table[base + size * i + col];
            }
        }
    }

    /// Interleave `size` bits packed into the low bits of `bits`, MSB first.
    fn bits(&mut self, bits: &mut u32) {
        let mut syms = vec![0u8; self.size];
        for (i, s) in syms.iter_mut().enumerate() {
            *s = ((*bits >> (self.size - i - 1)) & 1) as u8;
        }
        self.symbols(&mut syms);
        *bits = syms.iter().fold(0u32, |acc, &s| (acc << 1) | s as u32);
    }
}

/// The varicode bits of a character, MSB first (the stored code already carries its two closing
/// zeros, so characters need no extra separator).
fn varicode_bits(c: u8) -> impl Iterator<Item = bool> {
    let v = MFSK_VARICODE[c as usize];
    (0..16 - v.leading_zeros()).rev().map(move |i| v >> i & 1 == 1)
}

/// The tone symbols (0..15) an MFSK16 transmitter sends for `text`, framed by `idle` NUL characters
/// so a receiver's interleaver and decoder fill before the text and flush after it.
pub fn encode(text: &str, idle: usize) -> Vec<u8> {
    let mut inlv = Interleave::new(SYMBITS, DEPTH, false);
    let mut reg = 0u32;
    let mut shreg = 0u32;
    let mut nbits = 0usize;
    let mut out = Vec::new();
    let chars = std::iter::repeat_n(0u8, idle)
        .chain(text.bytes().filter(u8::is_ascii))
        .chain(std::iter::repeat_n(0u8, idle));
    for c in chars {
        for bit in varicode_bits(c) {
            reg = reg << 1 | bit as u32;
            let o = conv(PSKR_POLY, reg & 0x7f);
            for cb in [o & 1, o >> 1 & 1] {
                shreg = shreg << 1 | cb as u32;
                nbits += 1;
                if nbits == SYMBITS {
                    inlv.bits(&mut shreg);
                    out.push(gray_encode(shreg as u8));
                    shreg = 0;
                    nbits = 0;
                }
            }
        }
    }
    out
}

/// MFSK16 receiver over a tone-symbol stream.
pub struct Mfsk16 {
    inlv: Interleave,
    vit: Viterbi,
    /// Soft value and clean flag of the first code bit of a pair, waiting for its partner.
    pending: Option<(f64, bool)>,
    /// Whether every bit of the character being assembled came from clean symbols.
    char_clean: bool,
    /// Varicode shift register (fldigi `datashreg`).
    sr: u32,
    text: String,
}

impl Default for Mfsk16 {
    fn default() -> Self {
        Self::new()
    }
}

impl Mfsk16 {
    pub fn new() -> Self {
        Self {
            inlv: Interleave::new(SYMBITS, DEPTH, true),
            vit: Viterbi::new(7, PSKR_POLY, DELAY),
            pending: None,
            char_clean: false,
            sr: 1,
            text: String::new(),
        }
    }

    /// Feed one received tone (0..15); decoded printable characters build up in `take_text`.
    pub fn push_tone(&mut self, tone: u8) {
        // Gray decode, then one soft byte per symbol bit. A byte the deinterleaver has not yet
        // filled with signal is a `PUNCTURE` erasure, which marks the symbol not clean.
        let j = gray_decode(tone & (NUMTONES as u8 - 1));
        let mut soft: Vec<u8> = (0..SYMBITS)
            .map(|k| if j >> (SYMBITS - k - 1) & 1 == 1 { 255 } else { 0 })
            .collect();
        self.inlv.symbols(&mut soft);
        for &b in &soft {
            let v = (b as f64 - 128.0) / 127.0;
            let clean = b != PUNCTURE;
            match self.pending.take() {
                None => self.pending = Some((v, clean)),
                Some((a, aclean)) => {
                    let m = [-a - v, a - v, v - a, a + v];
                    if let Some((bit, decided_clean)) = self.vit.push(m, aclean && clean) {
                        self.recv_bit(bit, decided_clean);
                    }
                }
            }
        }
    }

    fn recv_bit(&mut self, bit: bool, clean: bool) {
        self.char_clean &= clean;
        self.sr = self.sr << 1 | bit as u32;
        if self.sr & 7 == 1 {
            if self.char_clean
                && let Some(c) = printable(&MFSK_VARICODE, self.sr >> 1)
            {
                self.text.push(c);
            }
            self.sr = 1;
            // The next character starts clean only if this bit (its first) was clean.
            self.char_clean = clean;
        }
    }

    /// Take the text decoded so far.
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mfsk16_round_trip() {
        let msg = "CQ DE SDR 73";
        let mut rx = Mfsk16::new();
        for t in encode(msg, 80) {
            rx.push_tone(t);
        }
        assert_eq!(rx.take_text(), msg);
    }

    #[test]
    fn gray_is_reversible() {
        for v in 0u8..16 {
            assert_eq!(gray_decode(gray_encode(v)), v);
        }
    }

    #[test]
    fn interleaver_is_invertible() {
        // Forward then reverse recovers the stream after the convolutional fill flushes.
        let mut fwd = Interleave::new(SYMBITS, DEPTH, false);
        let mut rev = Interleave::new(SYMBITS, DEPTH, true);
        let input: Vec<u8> = (0..200).map(|i| (i * 7 % 256) as u8).collect();
        let mut out = Vec::new();
        for chunk in input.chunks(SYMBITS) {
            let mut s = chunk.to_vec();
            fwd.symbols(&mut s);
            rev.symbols(&mut s);
            out.extend(s);
        }
        // End-to-end delay of the size*depth convolutional interleaver is size*(size-1)*depth
        // bytes (each of the depth stages adds up to size-1 of delay across the size rows).
        let d = SYMBITS * (SYMBITS - 1) * DEPTH;
        assert_eq!(&out[d..input.len()], &input[..input.len() - d]);
    }
}
