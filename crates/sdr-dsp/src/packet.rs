//! Packet-radio receive pieces: AFSK tone discriminator, zero-crossing clock recovery, NRZI and the
//! HDLC deframer with its CRC-16/X.25 check. The APRS decoder and the flowgraph share them.
//! Written from the public Bell 202 and AX.25 2.2 specifications.

use num_complex::Complex32;
use std::collections::VecDeque;
use std::f32::consts::TAU;

/// Correlates audio with the mark and space tones over one bit; out = |mark| − |space| (> 0 is mark).
pub struct ToneDiscriminator {
    mark: (f32, f32),
    space: (f32, f32),
    hist: VecDeque<(Complex32, Complex32)>,
    sum: (Complex32, Complex32),
}

impl ToneDiscriminator {
    pub fn new(rate: f64, mark_hz: f64, space_hz: f64, baud: f64) -> Self {
        let len = (rate / baud).round().max(1.0) as usize;
        Self {
            mark: (0.0, (std::f64::consts::TAU * mark_hz / rate) as f32),
            space: (0.0, (std::f64::consts::TAU * space_hz / rate) as f32),
            hist: VecDeque::from(vec![(Complex32::default(), Complex32::default()); len]),
            sum: (Complex32::default(), Complex32::default()),
        }
    }

    pub fn process(&mut self, audio: &[f32], out: &mut Vec<f32>) {
        for &a in audio {
            let m = Complex32::from_polar(a, -self.mark.0);
            let s = Complex32::from_polar(a, -self.space.0);
            self.mark.0 = (self.mark.0 + self.mark.1) % TAU;
            self.space.0 = (self.space.0 + self.space.1) % TAU;
            let (om, os) = self.hist.pop_front().unwrap_or_default();
            self.hist.push_back((m, s));
            self.sum.0 += m - om;
            self.sum.1 += s - os;
            out.push(self.sum.0.norm() - self.sum.1.norm());
        }
    }
}

/// Clock recovery from sign changes: a change marks a bit boundary, so the sample point is pulled
/// towards half a bit after it. Outputs one soft sample per symbol.
pub struct ZeroCrossingClock {
    phase: f32,
    step: f32,
    last: f32,
    gain: f32,
}

impl ZeroCrossingClock {
    pub fn new(rate: f64, baud: f64) -> Self {
        Self::with_gain(rate, baud, 0.25)
    }

    /// `gain`: how far each sign change pulls the sample point (0.25 by default; less is steadier in noise).
    pub fn with_gain(rate: f64, baud: f64, gain: f32) -> Self {
        Self { phase: 0.0, step: (baud / rate) as f32, last: 0.0, gain }
    }

    pub fn process(&mut self, x: &[f32], out: &mut Vec<f32>) {
        for &d in x {
            if (d > 0.0) != (self.last > 0.0) {
                self.phase += (0.5 - self.phase) * self.gain;
            }
            self.last = d;
            self.phase += self.step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                out.push(d);
            }
        }
    }
}

/// NRZI decoding: no change of level = 1, a change = 0.
#[derive(Default)]
pub struct Nrzi {
    last: bool,
}

impl Nrzi {
    pub fn decode(&mut self, level: bool) -> bool {
        let bit = level == self.last;
        self.last = level;
        bit
    }
}

/// CRC-16/X.25 over `data` (reflected 0x1021, init 0xFFFF, final XOR 0xFFFF).
pub fn crc16_x25(data: &[u8]) -> u16 {
    !crate::crc::crc16_lsb(data, 0x8408, 0xFFFF)
}

/// HDLC deframer: flags, bit unstuffing, LSB-first bytes and the CRC-16/X.25 check.
#[derive(Default)]
pub struct HdlcDeframer {
    ones: u32,
    byte: u8,
    nbits: u32,
    frame: Vec<u8>,
    in_frame: bool,
}

impl HdlcDeframer {
    /// Feeds one bit; returns a frame whose CRC checks (without the CRC bytes) when a flag ends one.
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        if bit {
            self.ones += 1;
            if self.ones > 6 {
                // Seven ones: abort / idle.
                self.in_frame = false;
                return None;
            }
            self.push_bit(true);
            return None;
        }
        let ones = self.ones;
        self.ones = 0;
        match ones {
            5 => None, // stuffed zero
            6 => {
                // Flag 01111110: `push_bit` already took its 0 and six 1s as 7 bits of a new byte.
                let mut out = None;
                if self.in_frame && self.nbits == 7 && self.frame.len() >= 18 {
                    let f = std::mem::take(&mut self.frame);
                    if crc_ok(&f) {
                        out = Some(f[..f.len() - 2].to_vec());
                    }
                }
                self.frame.clear();
                self.in_frame = true;
                self.byte = 0;
                self.nbits = 0;
                out
            }
            _ => {
                self.push_bit(false);
                None
            }
        }
    }

    fn push_bit(&mut self, bit: bool) {
        if !self.in_frame {
            return;
        }
        self.byte = (self.byte >> 1) | if bit { 0x80 } else { 0 };
        self.nbits += 1;
        if self.nbits == 8 {
            self.frame.push(self.byte);
            self.nbits = 0;
            if self.frame.len() > 400 {
                self.in_frame = false;
            }
        }
    }
}

fn crc_ok(f: &[u8]) -> bool {
    let n = f.len();
    n >= 3 && crc16_x25(&f[..n - 2]) == u16::from_le_bytes([f[n - 2], f[n - 1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc16_x25(b"123456789"), 0x906E);
    }

    /// A stuffed frame between flags comes out whole; a damaged one does not.
    #[test]
    fn hdlc_deframes_a_stuffed_frame() {
        let mut f: Vec<u8> = (0..20u8).map(|i| i.wrapping_mul(37) | 0x1F).collect();
        f.extend(crc16_x25(&f).to_le_bytes());
        let mut bits = Vec::new();
        let flag = |bits: &mut Vec<bool>| (0..8).for_each(|i| bits.push((0x7Eu8 >> i) & 1 == 1));
        flag(&mut bits);
        let mut ones = 0;
        for &b in &f {
            for i in 0..8 {
                let bit = (b >> i) & 1 == 1;
                bits.push(bit);
                ones = if bit { ones + 1 } else { 0 };
                if ones == 5 {
                    bits.push(false);
                    ones = 0;
                }
            }
        }
        flag(&mut bits);
        let mut d = HdlcDeframer::default();
        let got: Vec<_> = bits.iter().filter_map(|&b| d.push(b)).collect();
        assert_eq!(got, vec![f[..f.len() - 2].to_vec()]);
        let mut d = HdlcDeframer::default();
        bits[40] = !bits[40];
        assert!(bits.iter().all(|&b| d.push(b).is_none()));
    }

    #[test]
    fn nrzi_and_clock() {
        let mut n = Nrzi::default();
        assert_eq!([true, true, false, false, true].map(|l| n.decode(l)), [false, true, false, true, false]);
        // ±1 square wave at 1200 Bd sampled at 48 kHz: one output per 40 samples, all on the right side.
        let x: Vec<f32> = (0..48_000).map(|i| if (i / 40) % 3 == 0 { 1.0 } else { -1.0 }).collect();
        let mut out = Vec::new();
        ZeroCrossingClock::new(48_000.0, 1200.0).process(&x, &mut out);
        assert!((out.len() as i32 - 1200).abs() <= 1, "{}", out.len());
        let ones = out.iter().filter(|&&v| v > 0.0).count();
        assert!((ones as i32 - 400).abs() <= 2, "{ones}");
    }
}
