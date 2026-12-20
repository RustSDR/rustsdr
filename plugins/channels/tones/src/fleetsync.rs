//! Kenwood FleetSync: 1200 baud FFSK bursts on an FM channel naming the calling fleet and unit
//! (ANI at key-up and key-down) and carrying status numbers. After a 32-bit sync come 64-bit
//! blocks: 48 data bits under a 15-bit CRC and a parity bit. FleetSync II sends each such block
//! as four, every 16-bit quarter a BCH(15,7) word carrying one nibble.
//!
//! Ported from Newspicel/sdrmm `crates/channels/src/fleetsync` (AGPL-3.0, © Newspicel).

use serde_json::{Value, json};

const SYNC_WORDS: [u32; 2] = [0xAAAA_23EB, 0xAAAA_052B];
const SYNC_TOLERANCE: u32 = 3;
const MAX_BYTES: usize = 22 * 6;
/// The reciprocal of the BCH(15,7) generator x^8 + x^7 + x^6 + x^4 + 1; quarters go out last bit first.
const BCH_GENERATOR: u16 = 0x117;
/// The weakest bits tried flipped when a FleetSync I block fails its check.
const CHASE_BITS: usize = 4;

/// The check word a block's last 16 bits must equal.
fn check(first: u32, second: u32) -> u16 {
    let data = (u64::from(first) << 16) | u64::from(second >> 16);
    let crc = sdr_dsp::crc::crc16_bits((0..48).rev().map(|k| data >> k & 1 == 1), 0x6815 << 1, 0);
    let parity = (first.count_ones() + (second >> 1).count_ones()) & 1;
    (crc ^ 2).wrapping_add(parity as u16)
}

fn holds(block: u64) -> bool {
    check((block >> 32) as u32, block as u32) == block as u16
}

/// The 15-bit word reversed, as the BCH code reads it.
fn reversed(w: u16) -> u16 {
    w.reverse_bits() >> 1
}

fn is_bch(w: u16) -> bool {
    let mut r = reversed(w);
    for i in (8..15).rev() {
        if r >> i & 1 == 1 {
            r ^= BCH_GENERATOR << (i - 8);
        }
    }
    r == 0
}

/// One FleetSync I block of `bytes` (six), as sent.
pub fn encode(bytes: [u8; 6]) -> u64 {
    let first = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let top = u32::from_be_bytes([bytes[4], bytes[5], 0, 0]);
    let crc = check(first, top) & 0xFFFE;
    let parity = (first.count_ones() + top.count_ones() + (crc >> 1).count_ones()) & 1;
    u64::from(first) << 32 | u64::from(top | u32::from(crc) | parity)
}

/// The four FleetSync II blocks of a FleetSync I block.
pub fn encode_fs2(block: u64) -> [u64; 4] {
    let quarter = |n: u64| (0..0x8000u16).find(|&w| is_bch(w) && u64::from(w >> 8 & 0xF) == n).map_or(0, u64::from);
    std::array::from_fn(|i| {
        let word = block >> (48 - 16 * i) & 0xFFFF;
        let q: [u64; 4] = std::array::from_fn(|j| quarter(word >> (12 - 4 * j) & 0xF));
        q[1] << 48 | q[0] << 32 | q[3] << 16 | q[2]
    })
}

/// The bits of a burst: bit reversals, sync, blocks, MSB first.
pub fn burst(blocks: &[u64]) -> Vec<bool> {
    let mut bits: Vec<bool> = (0..32).map(|k| k % 2 == 0).collect();
    bits.extend((0..32).rev().map(|k| SYNC_WORDS[0] >> k & 1 == 1));
    for b in blocks {
        bits.extend((0..64).rev().map(|k| b >> k & 1 == 1));
    }
    // A FleetSync II message only ends on a group of four blocks that fails.
    bits.extend((0..320).map(|k| k % 3 == 0));
    bits
}

fn fleet(b: u8) -> Option<u16> {
    (b != 0).then(|| u16::from(b) + 99)
}

fn unit(raw: u16) -> Option<u16> {
    (raw != 0).then(|| raw + 999)
}

fn address(fleet: Option<u16>, unit: Option<u16>) -> String {
    let part = |id: Option<u16>| id.map_or_else(|| "All".to_string(), |id| id.to_string());
    format!("{}-{}", part(fleet), part(unit))
}

/// The `fleetsync` event payload of a message's bytes. Fleets read 100 to 354 and units 1000
/// to 5094, as the radios show them; "All" addresses every fleet or unit.
pub fn payload(b: &[u8], two: bool) -> Value {
    let command = b[1] & 0xFE;
    let from_fleet = fleet(b[2]);
    let to_fleet = if b[1] & 1 == 1 { b.get(6).copied().and_then(fleet) } else { from_fleet };
    let from_unit = unit(u16::from(b[3]) << 4 | u16::from(b[4] >> 4));
    let to_unit = unit(u16::from(b[4] & 0x0F) << 8 | u16::from(b[5]));
    let kind = match command {
        0x42 => "Message".to_string(),
        c if c & 0x20 != 0 => "Ack".to_string(),
        c if c & 0x02 != 0 => "GPS".to_string(),
        c if c & 0x40 != 0 => "Status".to_string(),
        c if c & 0x80 != 0 => "ANI".to_string(),
        c => format!("Command {c:02X}"),
    };
    let mut p = json!({
        "version": if two { "FleetSync II" } else { "FleetSync I" },
        "kind": kind,
        "command": command,
        "from": address(from_fleet, from_unit),
        "to": address(to_fleet, to_unit),
    });
    match kind.as_str() {
        // The status number goes out in place of the flags.
        "Status" => p["status"] = (b[0] >> 1).into(),
        // The ANI a radio sends as its key drops clears this flag.
        "ANI" => p["ptt"] = if b[0] & 2 == 0 { "end" } else { "start" }.into(),
        _ => {}
    }
    p
}

/// Sliced FFSK bits in, `fleetsync` payloads out.
pub struct FleetSync {
    sync: u32,
    gathering: bool,
    filled: usize,
    block: u64,
    /// |soft| of the block's bits, in the order received.
    soft: [f32; 64],
    bytes: Vec<u8>,
    quarters: Vec<u16>,
    two: Option<bool>,
    bch: Vec<u16>,
}

impl Default for FleetSync {
    fn default() -> Self {
        Self {
            sync: 0,
            gathering: false,
            filled: 0,
            block: 0,
            soft: [0.0; 64],
            bytes: Vec::new(),
            quarters: Vec::new(),
            two: None,
            bch: (0..0x8000).filter(|&w| is_bch(w)).collect(),
        }
    }
}

impl FleetSync {
    /// Reliability of bit `k` of the block, bit 0 the last received.
    fn rel(&self, k: usize) -> f32 {
        self.soft[63 - k]
    }

    /// The block whose check holds, flipping at most one of its weakest bits.
    fn held(&self) -> Option<u64> {
        let mut weak: Vec<usize> = (0..64).collect();
        weak.sort_by(|&a, &b| self.rel(a).total_cmp(&self.rel(b)));
        std::iter::once(self.block).chain(weak[..CHASE_BITS].iter().map(|&k| self.block ^ 1 << k)).find(|&b| holds(b))
    }

    /// The nibble a quarter (bits `at`..`at + 15`) carries: the nearest BCH word by soft
    /// distance, when at most two bits are wrong (three would
    /// reach nearly every word).
    fn nibble(&self, at: usize) -> Option<u16> {
        let half = (self.block >> at) as u16 & 0x7FFF;
        let cost = |w: u16| (0..15).filter(|&j| (w ^ half) >> j & 1 == 1).map(|j| self.rel(at + j)).sum::<f32>();
        let best = *self.bch.iter().min_by(|&&a, &&b| cost(a).total_cmp(&cost(b)))?;
        ((best ^ half).count_ones() <= 2).then_some(best >> 8 & 0xF)
    }

    /// Takes one block; false once the message is over.
    fn take(&mut self) -> bool {
        if self.quarters.is_empty()
            && self.two != Some(true)
            && let Some(b) = self.held()
        {
            self.two = Some(false);
            self.bytes.extend_from_slice(&b.to_be_bytes()[..6]);
            return self.bytes.len() < MAX_BYTES;
        }
        if self.two == Some(false) {
            return false;
        }
        let Some(word) = [2, 3, 0, 1].iter().try_fold(0u16, |w, &q| self.nibble(q * 16).map(|n| w << 4 | n)) else {
            return false;
        };
        self.quarters.push(word);
        if self.quarters.len() < 4 {
            return true;
        }
        let q = std::mem::take(&mut self.quarters);
        let b = u64::from(q[0]) << 48 | u64::from(q[1]) << 32 | u64::from(q[2]) << 16 | u64::from(q[3]);
        if !holds(b) {
            return false;
        }
        self.two = Some(true);
        self.bytes.extend_from_slice(&b.to_be_bytes()[..6]);
        self.bytes.len() < MAX_BYTES
    }

    /// Takes one soft FFSK bit (positive for 1200 Hz, a one).
    pub fn push(&mut self, soft: f32, out: &mut Vec<Value>) {
        let bit = soft > 0.0;
        if !self.gathering {
            self.sync = self.sync << 1 | bit as u32;
            if SYNC_WORDS.iter().any(|w| (w ^ self.sync).count_ones() <= SYNC_TOLERANCE) {
                (self.gathering, self.filled, self.two) = (true, 0, None);
                self.bytes.clear();
                self.quarters.clear();
            }
            return;
        }
        self.block = self.block << 1 | bit as u64;
        self.soft[self.filled] = soft.abs();
        self.filled += 1;
        if self.filled < 64 {
            return;
        }
        self.filled = 0;
        if !self.take() {
            self.gathering = false;
            self.sync = 0;
            if let Some(two) = self.two {
                out.push(payload(&self.bytes, two));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks heard off air: one radio's ANI at key-up and key-down.
    const ANI_START: u64 = 0xFE80_0830_5305_9B6C;
    const ANI_END: u64 = 0xFC80_0830_5305_7E59;

    fn decode(bits: &[bool], weak: &[usize]) -> Vec<Value> {
        let mut fs = FleetSync::default();
        let mut out = Vec::new();
        for (i, &b) in bits.iter().enumerate() {
            let s = if weak.contains(&i) { 0.05 } else { 1.0 };
            fs.push(if b { s } else { -s }, &mut out);
        }
        out
    }

    #[test]
    fn recorded_blocks_check_and_encode() {
        for b in [ANI_START, ANI_END] {
            assert!(holds(b) && !holds(b ^ 1 << 40));
            assert_eq!(encode(b.to_be_bytes()[..6].try_into().unwrap()), b);
        }
    }

    #[test]
    fn ani_in_both_versions_with_soft_repair() {
        for (blocks, version) in [(vec![ANI_END], "FleetSync I"), (encode_fs2(ANI_END).to_vec(), "FleetSync II")] {
            let mut bits = burst(&blocks);
            // Three weak errors: past what the hard checks alone repair.
            let weak = [64 + 2, 64 + 23, 64 + 47];
            if version == "FleetSync II" {
                weak.iter().for_each(|&i| bits[i] ^= true);
            } else {
                bits[weak[1]] ^= true;
            }
            let ev = decode(&bits, &weak);
            assert_eq!(ev.len(), 1, "{version} {ev:?}");
            let p = &ev[0];
            assert_eq!((p["version"].as_str(), p["kind"].as_str(), p["from"].as_str(), p["ptt"].as_str()), (Some(version), Some("ANI"), Some("107-1772"), Some("end")));
        }
    }

    #[test]
    fn status_number() {
        let p = payload(&[0x0A, 0x40, 0x08, 0x30, 0x53, 0x05], false);
        assert_eq!((p["kind"].as_str(), p["status"].as_u64(), p["to"].as_str()), (Some("Status"), Some(5), Some("107-1772")));
    }
}
