//! HLK-LD2450 24 GHz radar sensor: its report frames on the serial port (256000 baud 8N1). A frame
//! is 30 bytes: the header `AA FF 03 00`, three 8-byte targets, the tail `55 CC`. Each target is
//! four little-endian 16-bit words, x and y (mm), speed (cm/s) and resolution (mm); in the first
//! three, bit 15 set means positive and the rest is the magnitude. An all-zero slot is empty.
//! Ported from pi-radar's `radar.py` (see THIRD_PARTY.md): Copyright (c) 2026 jpekala, MIT License.

use serde::Serialize;
use serde_json::{Value, json};

pub const BAUD: u32 = 256_000;
pub const FRAME_LEN: usize = 30;
const HEADER: [u8; 4] = [0xAA, 0xFF, 0x03, 0x00];
const TAIL: [u8; 2] = [0x55, 0xCC];
/// The sensor's field of view: ±60° either side of straight ahead, to about 6 m.
pub const HALF_ANGLE_DEG: f64 = 60.0;
pub const RANGE_MM: f64 = 6000.0;

/// One target: x across (mm, positive to the sensor's right as pi-radar shows it), y ahead (mm).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Target {
    pub slot: u8,
    pub x_mm: i32,
    pub y_mm: i32,
    pub speed_cm_s: i32,
    pub resolution_mm: u16,
}

impl Target {
    pub fn distance_mm(&self) -> f64 {
        (self.x_mm as f64).hypot(self.y_mm as f64)
    }
}

fn signed(n: u16) -> i32 {
    (n & 0x7FFF) as i32 * if n & 0x8000 != 0 { 1 } else { -1 }
}

/// The targets in one whole frame (header and tail checked).
pub fn parse(f: &[u8]) -> Option<Vec<Target>> {
    if f.len() < FRAME_LEN || f[..4] != HEADER || f[28..30] != TAIL {
        return None;
    }
    let w = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]);
    Some(
        (0..3)
            .map(|k| (k, 4 + 8 * k))
            .filter(|&(_, o)| f[o..o + 8].iter().any(|&b| b != 0))
            .map(|(k, o)| Target { slot: k as u8 + 1, x_mm: signed(w(o)), y_mm: signed(w(o + 2)), speed_cm_s: signed(w(o + 4)), resolution_mm: w(o + 6) })
            .collect(),
    )
}

/// Finds frames in the byte stream as it is read, keeping an unfinished one for the next read.
#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
}

impl Parser {
    /// Every whole frame in what came so far: its targets and its raw bytes.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<(Vec<Target>, Vec<u8>)> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let Some(i) = self.buf.windows(4).position(|w| w == HEADER) else {
                // Keep what could be the start of a header.
                let keep = self.buf.len().saturating_sub(3);
                self.buf.drain(..keep);
                return out;
            };
            self.buf.drain(..i);
            if self.buf.len() < FRAME_LEN {
                return out;
            }
            match parse(&self.buf[..FRAME_LEN]) {
                Some(t) => out.push((t, self.buf.drain(..FRAME_LEN).collect())),
                // A header inside other bytes: skip it and look again.
                None => _ = self.buf.remove(0),
            }
        }
    }
}

/// A frame as JSON: the targets (with their distance) and the raw bytes in hex.
pub fn to_json(targets: &[Target], raw: &[u8]) -> Value {
    let t: Vec<Value> = targets
        .iter()
        .map(|t| json!({ "slot": t.slot, "x_mm": t.x_mm, "y_mm": t.y_mm, "speed_cm_s": t.speed_cm_s, "distance_mm": t.distance_mm().round(), "resolution_mm": t.resolution_mm }))
        .collect();
    json!({ "targets": t, "raw": raw.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame with targets (x, y, speed, resolution) in slots 1 and 3, slot 2 empty.
    fn frame() -> Vec<u8> {
        let enc = |v: i32| if v >= 0 { v as u16 | 0x8000 } else { (-v) as u16 };
        let mut f = HEADER.to_vec();
        for t in [Some((-782, 1713, -16, 360)), None, Some((300, 4000, 25, 320))] {
            let (x, y, v, r) = t.unwrap_or_default();
            let words = if t.is_some() { [enc(x), enc(y), enc(v), r as u16] } else { [0; 4] };
            f.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        }
        f.extend(TAIL);
        f
    }

    #[test]
    fn targets_from_a_frame() {
        let t = parse(&frame()).unwrap();
        assert_eq!(t, vec![
            Target { slot: 1, x_mm: -782, y_mm: 1713, speed_cm_s: -16, resolution_mm: 360 },
            Target { slot: 3, x_mm: 300, y_mm: 4000, speed_cm_s: 25, resolution_mm: 320 },
        ]);
        assert!((t[0].distance_mm() - 1883.1).abs() < 0.1);
        // Bytes as the sensor sends them: 0x030E with bit 15 clear is x = −782.
        assert_eq!(&frame()[4..6], &[0x0E, 0x03]);
        let j = to_json(&t, &frame());
        assert_eq!(j["targets"][1]["distance_mm"], 4011.0);
        assert!(j["raw"].as_str().unwrap().starts_with("AA FF 03 00 0E 03"));
    }

    #[test]
    fn frames_from_a_stream_in_pieces() {
        let mut bad = frame();
        bad[29] = 0; // a broken tail
        let mut stream = vec![0x12, 0xAA, 0xFF];
        stream.extend(&bad);
        stream.extend(frame());
        stream.extend(&frame()[..10]);
        let mut p = Parser::default();
        let mut got = Vec::new();
        for chunk in stream.chunks(7) {
            got.extend(p.push(chunk));
        }
        assert_eq!(got.len(), 1, "the broken frame is skipped, the last one is not finished");
        assert_eq!((got[0].0.len(), got[0].1.len()), (2, FRAME_LEN));
        let rest = p.push(&frame()[10..]);
        assert_eq!(rest.len(), 1, "finished by the next read");
        assert!(parse(&frame()[..29]).is_none());
    }
}
