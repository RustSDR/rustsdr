//! Meteor-M LRPT: QPSK/OQPSK soft symbols → encoded-ASM acquisition (resolves the 8 phase /
//! mirror ambiguities and, for OQPSK, the I/Q pairing) → Viterbi → ASM frame sync →
//! derandomise → RS(255,223) ×4 interleave (dual basis) → VCDU → M_PDU → CCSDS source packets →
//! MSU-MR image segments (APID 64–69) → 8-row strips 1568 px wide.

use crate::demod::Psk;
use crate::fec::{self, ASM, Rs, Viterbi};
use crate::jpeg;
use num_complex::Complex32;
use sdr_dsp::Decimator;

/// CADU: ASM + 1020 bytes.
const CADU_BITS: usize = 8192;
const FRAME_BYTES: usize = 1020;
/// Soft bits per CADU (rate 1/2).
const CADU_SOFT: usize = 2 * CADU_BITS;
/// VCDU data zone after the 6-byte VCDU header, 2-byte insert zone and 2-byte M_PDU header,
/// up to the 128 RS check bytes.
const ZONE: std::ops::Range<usize> = 10..FRAME_BYTES - 128;
pub const WIDTH: usize = 196 * 8;
const STRIP: usize = 8 * 8 * jpeg::BLOCKS;

#[derive(Default, Clone)]
pub struct Stats {
    pub locked: bool,
    pub frames_ok: u64,
    pub frames_bad: u64,
    pub rs_errors: u64,
    pub packets: u64,
    pub scid: Option<u8>,
    pub vcid: Option<u8>,
}

/// One finished image row of an MSU-MR channel.
pub struct Row {
    pub apid: u16,
    pub line: u32,
    pub pixels: Vec<u8>,
}

struct Channel {
    rows: Vec<u8>,
    last_mcu: Option<u8>,
    line: u32,
}

pub struct Lrpt {
    dec: Decimator,
    psk: Psk,
    oqpsk: bool,
    iq: Vec<Complex32>,
    soft: Vec<f32>,
    template: Vec<f32>,
    /// Soft-pair mapping (bit 0 swap, bit 1 negate first, bit 2 negate second) once acquired.
    map: Option<u8>,
    vit: Viterbi,
    bits: Vec<u8>,
    misses: u32,
    rs: Rs,
    pn: Vec<u8>,
    last_counter: Option<u32>,
    partial: Option<Vec<u8>>,
    jpeg: jpeg::Decoder,
    channels: Vec<(u16, Channel)>,
    pub stats: Stats,
}

impl Lrpt {
    pub fn new(input_rate: f64, symbol_rate: f64, oqpsk: bool) -> Self {
        // Keep at least ~3 samples per symbol.
        let factor = ((input_rate / (3.0 * symbol_rate)).floor() as usize).max(1);
        Self {
            dec: Decimator::new(factor),
            psk: Psk::new(input_rate / factor as f64, symbol_rate, oqpsk),
            oqpsk,
            iq: Vec::new(),
            soft: Vec::new(),
            template: fec::asm_template(),
            map: None,
            vit: Viterbi::default(),
            bits: Vec::new(),
            misses: 0,
            rs: Rs::default(),
            pn: fec::pn_sequence(FRAME_BYTES),
            last_counter: None,
            partial: None,
            jpeg: jpeg::Decoder::default(),
            channels: Vec::new(),
            stats: Stats::default(),
        }
    }

    pub fn snr_db(&self) -> f32 {
        self.psk.snr_db()
    }

    pub fn process(&mut self, iq: &[Complex32], rows: &mut Vec<Row>) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.psk.process(&self.iq, &mut self.soft);
        loop {
            match self.map {
                None => {
                    if !self.acquire() {
                        break;
                    }
                }
                Some(m) => {
                    let n = self.soft.len() / 2 * 2;
                    for p in self.soft[..n].as_chunks::<2>().0 {
                        let (a, b) = mapped(m, p[0], p[1]);
                        self.vit.push(a, b);
                    }
                    self.soft.drain(..n);
                    self.vit.take(&mut self.bits);
                    self.frames(rows);
                    break;
                }
            }
        }
    }

    /// Searches one CADU of soft bits for the encoded ASM under every ambiguity; returns true
    /// if it consumed input (so the caller may continue).
    fn acquire(&mut self) -> bool {
        let tl = self.template.len();
        // Two CADUs: the marker must repeat one CADU later with the same mapping, so a lock
        // taken while the carrier loop is still slipping is not accepted.
        if self.soft.len() < 2 * CADU_SOFT + tl {
            return false;
        }
        let step = if self.oqpsk { 1 } else { 2 };
        let mut best = (0.0f32, 0usize, 0u8);
        for p in (0..CADU_SOFT).step_by(step) {
            for m in 0..8u8 {
                let c = self.correlate(p, m);
                if c > best.0 {
                    best = (c, p, m);
                }
            }
        }
        let (c, p, m) = best;
        if c > 0.7 && self.correlate(p + CADU_SOFT, m) > 0.7 {
            // Start decoding at the ASM's first coded symbol when it is in the buffer.
            let start = if p >= 12 { p - 12 } else { p };
            self.soft.drain(..start);
            self.map = Some(m);
            self.vit = Viterbi::default();
            self.bits.clear();
            self.misses = 0;
            self.stats.locked = true;
        } else {
            self.soft.drain(..CADU_SOFT);
        }
        true
    }

    /// Normalised correlation of the encoded-ASM template at soft index `p` under mapping `m`.
    fn correlate(&self, p: usize, m: u8) -> f32 {
        let w = &self.soft[p..p + self.template.len()];
        let norm: f32 = w.iter().map(|v| v.abs()).sum::<f32>().max(1e-9);
        w.as_chunks::<2>()
            .0
            .iter()
            .zip(self.template.as_chunks::<2>().0)
            .map(|(s, t)| {
                let (a, b) = mapped(m, s[0], s[1]);
                a * t[0] + b * t[1]
            })
            .sum::<f32>()
            / norm
    }

    fn unlock(&mut self) {
        self.map = None;
        self.stats.locked = false;
        self.bits.clear();
        self.partial = None;
    }

    fn frames(&mut self, rows: &mut Vec<Row>) {
        while self.bits.len() >= CADU_BITS + 32 {
            let limit = self.bits.len() - CADU_BITS;
            let mut w = 0u32;
            let mut found = None;
            for p in 0..limit + 32 {
                w = (w << 1) | self.bits[p] as u32;
                if p >= 31 && (w ^ ASM).count_ones() <= 3 {
                    found = Some(p - 31);
                    break;
                }
            }
            let Some(p) = found.filter(|&p| p + CADU_BITS <= self.bits.len()) else {
                self.bits.drain(..limit);
                self.misses += 1;
                if self.misses > 2 {
                    self.unlock();
                }
                return;
            };
            self.misses = 0;
            let mut frame: Vec<u8> = self.bits[p + 32..p + CADU_BITS]
                .as_chunks::<8>()
                .0
                .iter()
                .map(|b| b.iter().fold(0u8, |a, &x| (a << 1) | x))
                .collect();
            self.bits.drain(..p + CADU_BITS);
            for (f, r) in frame.iter_mut().zip(&self.pn) {
                *f ^= r;
            }
            if self.correct(&mut frame) {
                self.stats.frames_ok += 1;
                self.vcdu(&frame, rows);
            } else {
                self.stats.frames_bad += 1;
            }
        }
    }

    /// RS-decodes the four interleaved codewords in place.
    fn correct(&mut self, frame: &mut [u8]) -> bool {
        for i in 0..4 {
            let mut cw: Vec<u8> = (0..fec::RS_N).map(|j| frame[j * 4 + i]).collect();
            let Some(n) = self.rs.decode_dual(&mut cw) else {
                return false;
            };
            self.stats.rs_errors += n as u64;
            for (j, c) in cw.into_iter().enumerate() {
                frame[j * 4 + i] = c;
            }
        }
        true
    }

    fn vcdu(&mut self, f: &[u8], rows: &mut Vec<Row>) {
        let vcid = f[1] & 0x3F;
        if vcid == 63 {
            return; // fill frame
        }
        self.stats.scid = Some((f[0] << 2) | (f[1] >> 6));
        self.stats.vcid = Some(vcid);
        let counter = u32::from_be_bytes([0, f[2], f[3], f[4]]);
        if self.last_counter.map(|c| (c + 1) & 0xFF_FFFF) != Some(counter) {
            self.partial = None;
        }
        self.last_counter = Some(counter);
        let fhp = (((f[8] & 7) as usize) << 8) | f[9] as usize;
        let zone = &f[ZONE];
        match self.partial.as_mut() {
            Some(p) => p.extend_from_slice(zone),
            None if fhp < zone.len() => self.partial = Some(zone[fhp..].to_vec()),
            None => return,
        }
        // Complete source packets: 6-byte primary header, length field = data bytes - 1.
        while let Some(p) = self.partial.as_mut() {
            if p.len() < 6 {
                break;
            }
            let len = 7 + u16::from_be_bytes([p[4], p[5]]) as usize;
            if p.len() < len {
                break;
            }
            let pkt: Vec<u8> = p.drain(..len).collect();
            self.packet(&pkt, rows);
        }
    }

    fn packet(&mut self, p: &[u8], rows: &mut Vec<Row>) {
        self.stats.packets += 1;
        let apid = u16::from_be_bytes([p[0] & 7, p[1]]);
        // Image packet: time (8) + MCU number (1) + scan header (2) + segment header 0xFFF0 (2) +
        // quality (1), then the entropy-coded 14 blocks.
        if !(64..=69).contains(&apid) || p.len() < 21 || p[17] != 0xFF || p[18] != 0xF0 {
            return;
        }
        let (mcu, quality) = (p[14], p[19]);
        if mcu as usize * 8 + 8 * jpeg::BLOCKS > WIDTH {
            return;
        }
        let ch = match self.channels.iter().position(|c| c.0 == apid) {
            Some(i) => &mut self.channels[i].1,
            None => {
                self.channels.push((
                    apid,
                    Channel {
                        rows: vec![0; 8 * WIDTH],
                        last_mcu: None,
                        line: 0,
                    },
                ));
                &mut self.channels.last_mut().expect("just pushed").1
            }
        };
        if ch.last_mcu.is_some_and(|l| mcu <= l) {
            flush(apid, ch, rows);
        }
        ch.last_mcu = Some(mcu);
        let mut strip = [0u8; STRIP];
        self.jpeg.decode(&p[20..], quality, &mut strip);
        let x0 = mcu as usize * 8;
        for y in 0..8 {
            let w = 8 * jpeg::BLOCKS;
            ch.rows[y * WIDTH + x0..y * WIDTH + x0 + w].copy_from_slice(&strip[y * w..(y + 1) * w]);
        }
    }
}

/// Emits the 8 rows of a finished strip and clears it.
fn flush(apid: u16, ch: &mut Channel, rows: &mut Vec<Row>) {
    for r in ch.rows.chunks(WIDTH) {
        rows.push(Row {
            apid,
            line: ch.line,
            pixels: r.to_vec(),
        });
        ch.line += 1;
    }
    ch.rows.fill(0);
}

/// Applies one of the 8 symmetries of the QPSK square to a soft pair.
fn mapped(m: u8, a: f32, b: f32) -> (f32, f32) {
    let (a, b) = if m & 1 != 0 { (b, a) } else { (a, b) };
    (
        if m & 2 != 0 { -a } else { a },
        if m & 4 != 0 { -b } else { b },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Source packets (APID 70, not imagery) of the given data lengths, and their start offsets.
    fn stream(lens: &[usize]) -> (Vec<u8>, Vec<usize>) {
        let (mut s, mut starts) = (Vec::new(), Vec::new());
        for (i, &n) in lens.iter().enumerate() {
            starts.push(s.len());
            s.extend([0x08, 70, 0xC0, i as u8]);
            s.extend(((n - 1) as u16).to_be_bytes());
            s.extend(std::iter::repeat_n(i as u8, n));
        }
        (s, starts)
    }

    /// The stream cut into VC 5 frames (counters from 0) with first-header pointers; 0xFF after the end.
    fn frames(lens: &[usize]) -> Vec<Vec<u8>> {
        let (s, starts) = stream(lens);
        let zone = ZONE.len();
        s.chunks(zone)
            .enumerate()
            .map(|(k, c)| {
                let mut f = vec![0xFF; FRAME_BYTES];
                f[..2].copy_from_slice(&[0x40, 5]);
                f[2..5].copy_from_slice(&(k as u32).to_be_bytes()[1..]);
                let fhp = starts.iter().find(|&&p| p / zone == k).map_or(0x7FF, |p| p % zone);
                f[8..10].copy_from_slice(&(fhp as u16).to_be_bytes());
                f[10..10 + c.len()].copy_from_slice(c);
                f
            })
            .collect()
    }

    fn packets(frames: &[&Vec<u8>]) -> u64 {
        let mut l = Lrpt::new(1e6, 72_000.0, false);
        for f in frames {
            l.vcdu(f, &mut Vec::new());
        }
        l.stats.packets
    }

    #[test]
    fn counter_gap_drops_the_partial_packet() {
        let f = frames(&[1000, 300]);
        assert_eq!(packets(&[&f[0], &f[1]]), 2);
        let mut late = f[1].clone();
        late[4] = 7; // counter 7, not 1
        assert_eq!(packets(&[&f[0], &late]), 1, "only the packet starting in the second frame");
    }

    #[test]
    fn no_header_pointer_continues_or_waits() {
        let f = frames(&[2000, 300]);
        assert_eq!(u16::from_be_bytes([f[1][8], f[1][9]]), 0x7FF);
        assert_eq!(packets(&[&f[0], &f[1], &f[2]]), 2);
        // Joining mid-packet: nothing until a frame where a packet starts.
        assert_eq!(packets(&[&f[1], &f[2]]), 1);
    }

    #[test]
    fn packet_split_across_a_lost_frame_is_dropped() {
        let f = frames(&[2000, 300]);
        assert_eq!(packets(&[&f[0], &f[2]]), 1);
        // The lost frame is followed by another continuation frame: wait for the next header.
        let f = frames(&[3000, 300]);
        assert_eq!(packets(&[&f[0], &f[2], &f[3]]), 1);
    }
}
