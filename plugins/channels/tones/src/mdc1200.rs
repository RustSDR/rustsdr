//! Motorola MDC1200: a 1200 baud FFSK burst at the start or end of an FM call that names the
//! radio (unit ID) and carries emergency, status and call signalling. After a 40-bit sync come
//! 112-bit blocks: op, argument, unit, CRC under a rate 1/2 convolutional code, interleaved 16
//! by 7. A 1800 Hz bit flips the data level and a 1200 Hz bit keeps it.
//!
//! Ported from Newspicel/sdrmm `crates/channels/src/mdc1200` (AGPL-3.0, © Newspicel).

use sdr_dsp::viterbi::Viterbi;
use serde_json::{Value, json};

const SYNC: u64 = 0x07_092A_446F;
const SYNC_BITS: u32 = 40;
const SYNC_TOLERANCE: u32 = 4;
const BLOCK_BITS: usize = 112;
const DATA_BITS: usize = BLOCK_BITS / 2;
const ROWS: usize = 7;
const COLUMNS: usize = 16;
/// The code sends each data bit, then the XOR of the data bits 0, 2, 5 and 6 back.
const G_DATA: u8 = 0x01;
const G_PARITY: u8 = 0b110_0101;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub op: u8,
    pub arg: u8,
    pub unit: u16,
    /// Sent bits the code corrected.
    pub repaired: u32,
}

/// The ops whose packet runs on into a second block.
fn is_double(op: u8) -> bool {
    matches!(op, 0x35 | 0x55)
}

fn crc(header: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_lsb(header, 0x8408, 0)
}

fn parity(data: &[bool], n: usize) -> bool {
    [0, 2, 5, 6].iter().filter(|&&d| n >= d).fold(false, |p, &d| p ^ data[n - d])
}

/// The 56 data bits as sent ahead of their parity bits: data then parity, before interleaving.
fn line(data: &[bool]) -> Vec<bool> {
    data.iter().copied().chain((0..DATA_BITS).map(|n| parity(data, n))).collect()
}

/// A block from its 112 soft bits (positive for a one) when its CRC holds.
pub fn decode(soft: &[f32; BLOCK_BITS]) -> Option<Block> {
    let rx: Vec<f32> = (0..BLOCK_BITS).map(|n| soft[(n % ROWS) * COLUMNS + n / ROWS]).collect();
    let mut v = Viterbi::starting_at(G_DATA, G_PARITY, 0);
    for n in 0..DATA_BITS {
        v.push(rx[n], rx[DATA_BITS + n]);
    }
    let mut bits = Vec::new();
    // The zero last byte ends the code in state 0.
    v.traceback(0, 0, &mut bits);
    let data: Vec<bool> = bits.iter().map(|&b| b == 1).collect();
    let b: Vec<u8> = data.chunks(8).map(|c| c.iter().rev().fold(0, |a, &x| a << 1 | x as u8)).collect();
    if crc(&b[..4]) != u16::from_le_bytes([b[4], b[5]]) {
        return None;
    }
    let repaired = line(&data).iter().zip(&rx).filter(|(s, r)| **s != (**r > 0.0)).count() as u32;
    Some(Block { op: b[0], arg: b[1], unit: u16::from_be_bytes([b[2], b[3]]), repaired })
}

/// The 112 bits of a block as sent.
pub fn encode(op: u8, arg: u8, unit: u16) -> Vec<bool> {
    let [hi, lo] = unit.to_be_bytes();
    let [c0, c1] = crc(&[op, arg, hi, lo]).to_le_bytes();
    let data: Vec<bool> = [op, arg, hi, lo, c0, c1, 0].iter().flat_map(|&b| (0..8).map(move |i| b >> i & 1 == 1)).collect();
    let mut sent = vec![false; BLOCK_BITS];
    for (n, bit) in line(&data).into_iter().enumerate() {
        sent[(n % ROWS) * COLUMNS + n / ROWS] = bit;
    }
    sent
}

/// The tones' bits of a whole burst: preamble, sync, then the blocks, with the data level
/// turned back into flips (a zero bit flips the level).
pub fn burst(blocks: &[(u8, u8, u16)]) -> Vec<bool> {
    let mut levels: Vec<bool> = (0..24).map(|i| i % 2 == 0).collect();
    levels.extend((0..SYNC_BITS).rev().map(|k| SYNC >> k & 1 == 1));
    for &(op, arg, unit) in blocks {
        levels.extend(encode(op, arg, unit));
    }
    levels.extend([false; 16]);
    let mut last = false;
    levels
        .into_iter()
        .map(|l| {
            let tone = l == last;
            last = l;
            tone
        })
        .collect()
}

/// What an op means, after the published op and argument table.
fn meaning(op: u8, arg: u8, extra: Option<[u8; 4]>) -> Option<&'static str> {
    Some(match (op, arg) {
        (0x01, a) if a & 0x80 != 0 => "PTT ID (start)",
        (0x01, _) => "PTT ID (end)",
        (0x00, _) => "Emergency",
        (0x20, _) => "Emergency ack",
        (0x11, _) => "Remote monitor",
        (0x22, _) => "Status request",
        (0x06, _) => "Status reply",
        (0x46, _) => "Status",
        (0x07 | 0x47, _) => "Message",
        (0x23, _) => "Ack",
        (0x2B, 0x0C) => "Radio enable",
        (0x2B, _) => "Radio inhibit",
        (0x0B, 0x0C) => "Radio enable ack",
        (0x0B, _) => "Radio inhibit ack",
        (0x40 | 0x41, _) => "Request to talk",
        (0x63, _) => "Radio check",
        (0x30, _) => "Radio check ack",
        (0x35, _) => match extra.map(|e| e[0]) {
            Some(0x81 | 0x83) => "Call alert",
            Some(0x80 | 0x82) => "Selective call",
            Some(0xA0) => "Call alert ack",
            _ => "Call",
        },
        _ => return None,
    })
}

/// The `mdc1200` event payload of a packet; `second` is the second block of a double packet.
pub fn payload(b: Block, second: Option<Block>) -> Value {
    let extra = second.map(|s| {
        let [hi, lo] = s.unit.to_be_bytes();
        [s.op, s.arg, hi, lo]
    });
    let mut p = json!({
        "unit": format!("{:04X}", b.unit),
        "op": b.op,
        "arg": b.arg,
        "meaning": meaning(b.op, b.arg, extra).map_or_else(|| format!("Op {:02X} {:02X}", b.op, b.arg), str::to_string),
        "repaired": b.repaired + second.map_or(0, |s| s.repaired),
    });
    if matches!(b.op, 0x06 | 0x46 | 0x07 | 0x47) {
        p["number"] = b.arg.into();
    }
    if let Some(s) = second {
        // The first block names the called unit, the second the caller.
        p["from"] = format!("{:04X}", s.unit).into();
    } else if is_double(b.op) {
        p["truncated"] = true.into();
    }
    p
}

enum State {
    Hunt,
    Block { inverted: bool, filled: usize, first: Option<Block> },
}

/// Sliced FFSK bits in, `mdc1200` payloads out.
pub struct Mdc1200 {
    level: bool,
    reg: u64,
    state: State,
    bits: [f32; BLOCK_BITS],
}

impl Default for Mdc1200 {
    fn default() -> Self {
        Self { level: false, reg: 0, state: State::Hunt, bits: [0.0; BLOCK_BITS] }
    }
}

impl Mdc1200 {
    /// Takes one soft FFSK bit (positive for 1200 Hz).
    pub fn push(&mut self, tone: f32, out: &mut Vec<Value>) {
        self.level ^= tone <= 0.0;
        match &mut self.state {
            State::Hunt => {
                self.reg = (self.reg << 1 | self.level as u64) & ((1 << SYNC_BITS) - 1);
                // The level starts unknown, so the sync may come inverted.
                let d = (self.reg ^ SYNC).count_ones();
                if d <= SYNC_TOLERANCE || d >= SYNC_BITS - SYNC_TOLERANCE {
                    self.state = State::Block { inverted: d > SYNC_TOLERANCE, filled: 0, first: None };
                }
            }
            State::Block { inverted, filled, first } => {
                self.bits[*filled] = if self.level ^ *inverted { tone.abs() } else { -tone.abs() };
                *filled += 1;
                if *filled < BLOCK_BITS {
                    return;
                }
                let (inverted, first) = (*inverted, first.take());
                self.state = State::Hunt;
                self.reg = 0;
                match (first, decode(&self.bits)) {
                    (None, Some(b)) if is_double(b.op) => self.state = State::Block { inverted, filled: 0, first: Some(b) },
                    (None, Some(b)) => out.push(payload(b, None)),
                    (Some(f), second) => out.push(payload(f, second)),
                    (None, None) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sure(bits: &[bool]) -> [f32; BLOCK_BITS] {
        std::array::from_fn(|i| if bits[i] { 1.0 } else { -1.0 })
    }

    #[test]
    fn crc_matches_the_reference_encoder() {
        assert_eq!(crc(&[0x01, 0x80, 0x12, 0x34]), 0x3E2E);
        assert_eq!(crc(&[0x01, 0x00, 0x17, 0x77]), 0x3CE5);
    }

    #[test]
    fn a_block_round_trips_and_one_flip_anywhere_is_repaired() {
        let sent = encode(0x46, 0x03, 0x0815);
        assert_eq!(decode(&sure(&sent)), Some(Block { op: 0x46, arg: 0x03, unit: 0x0815, repaired: 0 }));
        for i in 0..BLOCK_BITS {
            let mut bits = sent.clone();
            bits[i] ^= true;
            let b = decode(&sure(&bits)).unwrap_or_else(|| panic!("bit {i}"));
            assert_eq!((b.unit, b.repaired), (0x0815, 1), "bit {i}");
        }
        let mut bad = sent;
        bad.iter_mut().take(40).for_each(|b| *b ^= true);
        assert_eq!(decode(&sure(&bad)), None);
    }

    #[test]
    fn names() {
        let p = payload(Block { op: 0x35, arg: 0x89, unit: 0x5678, repaired: 0 }, Some(Block { op: 0x83, arg: 0x0D, unit: 0x1234, repaired: 0 }));
        assert_eq!((p["meaning"].as_str(), p["from"].as_str(), p["unit"].as_str()), (Some("Call alert"), Some("1234"), Some("5678")));
        assert_eq!(payload(Block { op: 0x46, arg: 3, unit: 1, repaired: 0 }, None)["number"], 3);
        assert_eq!(payload(Block { op: 0x5A, arg: 1, unit: 1, repaired: 0 }, None)["meaning"], "Op 5A 01");
    }
}
