//! JT65 framing (WSJT-X `gen65.f90`, `wrapkarn.c`, `interleave63.f90`, `graycode65.f90`,
//! `setup65.f90`): twelve 6-bit message symbols → RS(63,12) over GF(64) → 7 × 9 interleaver →
//! Gray code → 63 data symbols on tones 2–65, sent where the 126-symbol pseudo-random sync vector
//! is 0; tone 0 (the sync tone) where it is 1. Submodes A, B and C space the tones 1, 2 or 4 ×
//! 11025/4096 Hz apart.

use crate::Mode;
use num_complex::Complex32;
use sdr_dsp::rs::JT65;
use std::f64::consts::TAU;

/// 1: the sync tone; 0: a data symbol.
#[rustfmt::skip]
pub const SYNC: [u8; 126] = [
    1,0,0,1,1,0,0,0,1,1,1,1,1,1,0,1,0,1,0,0,
    0,1,0,1,1,0,0,1,0,0,0,1,1,1,0,0,1,1,1,1,
    0,1,1,0,1,1,1,1,0,0,0,1,1,0,1,0,1,0,1,1,
    0,0,1,1,0,1,0,1,0,1,0,0,1,0,0,0,0,0,0,1,
    1,0,0,0,0,0,0,0,1,1,0,1,0,0,1,0,1,1,0,1,
    0,1,0,1,0,0,1,1,0,0,1,0,0,1,0,0,0,0,1,1,
    1,1,1,1,1,1,
];

/// Data symbol `k` (0–62) goes out at position `interleave()[k]`: a 7 × 9 matrix read across.
fn interleave(k: usize) -> usize {
    (k % 7) * 9 + k / 7
}

/// The 63 channel symbols (before the +2 tone offset) for twelve 6-bit message symbols.
pub fn symbols(dat: &[u8; 12]) -> [u8; 63] {
    // The codeword as the RS codec sees it is the data reversed, then the parity; WSJT-X sends
    // all of that reversed (parity first, then the data in order).
    let mut cw: Vec<u8> = dat.iter().rev().copied().collect();
    cw.extend(JT65.parity(&cw, 51));
    cw.reverse();
    let mut out = [0u8; 63];
    for (k, s) in cw.iter().enumerate() {
        out[interleave(k)] = s ^ (s >> 1);
    }
    out
}

/// Gray code undone.
fn ungray(mut n: u8) -> u8 {
    let mut s = n >> 1;
    while s != 0 {
        n ^= s;
        s >>= 1;
    }
    n
}

/// Hard symbol decisions (tone − 2, in channel order) → the twelve message symbols and the number of
/// symbols the RS decoder corrected; `None` beyond 25.
pub fn decode(sent: &[u8; 63]) -> Option<([u8; 12], usize)> {
    let mut cw: Vec<u8> = (0..63).map(|k| ungray(sent[interleave(k)])).collect();
    cw.reverse();
    let errors = JT65.decode(&mut cw, 51)?;
    Some((std::array::from_fn(|i| cw[11 - i]), errors))
}

/// The 126 tone numbers: 0 for sync, data symbol + 2 elsewhere.
pub fn tones(dat: &[u8; 12]) -> [u8; 126] {
    let s = symbols(dat);
    let mut k = 0;
    SYNC.map(|y| {
        if y == 1 {
            0
        } else {
            k += 1;
            s[k - 1] + 2
        }
    })
}

/// Unit-amplitude complex phase-continuous FSK, tone 0 at `f0` Hz, at `fs` samples/s.
pub fn waveform(tones: &[u8], mode: Mode, f0: f64, fs: f64) -> Vec<Complex32> {
    let sps = mode.sps() * fs / 12_000.0;
    let n = (tones.len() as f64 * sps) as usize;
    let step = mode.spacing() as f64 * mode.baud();
    let mut phase = 0f64;
    (0..n)
        .map(|i| {
            let t = tones[((i as f64 / sps) as usize).min(tones.len() - 1)];
            let s = Complex32::from_polar(1.0, phase as f32);
            phase = (phase + TAU * (f0 + t as f64 * step) / fs) % TAU;
            s
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_and_code() {
        let dat = crate::pack("CQ K1ABC FN42");
        let t = tones(&dat);
        assert_eq!(SYNC.iter().filter(|y| **y == 1).count(), 63);
        assert!(t.iter().zip(SYNC).all(|(t, y)| (y == 1) == (*t == 0) && *t < 66));
        let mut sent = symbols(&dat);
        // The message symbols themselves close the codeword, in order.
        assert_eq!(decode(&sent), Some((dat, 0)));
        for k in (0..63).step_by(3).take(21) {
            sent[k] ^= 0x15;
        }
        assert_eq!(decode(&sent), Some((dat, 21)));
        let mut seen = [false; 63];
        (0..63).for_each(|k| seen[interleave(k)] = true);
        assert!(seen.iter().all(|s| *s));
    }
}
