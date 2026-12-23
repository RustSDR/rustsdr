//! End-of-train (EOT) devices: the box on the last wagon of a North American, Indian or
//! Australian freight train reports brake-pipe pressure, motion, the marker light and its battery
//! to the locomotive in 1200 baud FFSK bursts (1200 Hz a one, 1800 Hz a zero) on 457.9375 MHz
//! (450.2625 MHz in New Zealand, 477.7 MHz in Australia). A burst is a bit-sync preamble, a 17-bit
//! frame sync, then 64 bits least significant first: 45 data bits under an 18-bit check.
//!
//! Ported from SDRangel `plugins/channelrx/demodendoftrain` (GPL-3.0-or-later, © Jon Beniston,
//! © Eric Reuter): the frame sync, field layout and check.

use serde_json::{Value, json};

/// Common EOT frequencies (Hz).
pub const FREQS_HZ: [f64; 3] = [457.9375e6, 450.2625e6, 477.7e6];
/// The frame sync, first bit sent in the lowest place.
const SYNC: u32 = 0x91D5;
const SYNC_BITS: u32 = 17;

/// The 18-bit check over the 45 data bits, as sent (bit-reversed).
fn check(p: &[u8; 8]) -> u32 {
    let mut crc = 0u32;
    for (data, bits) in [(p[5] as u32 & 0x1F, 5), (p[4] as u32, 8), (p[3] as u32, 8), (p[2] as u32, 8), (p[1] as u32, 8), (p[0] as u32, 8)] {
        crc ^= data << (18 - bits);
        for _ in 0..bits {
            crc = if crc & 1 << 17 != 0 { crc << 1 ^ 0x39A0F } else { crc << 1 } & 0x3FFFF;
        }
    }
    (crc ^ 0x2B770).reverse_bits() >> 14
}

fn sent_check(p: &[u8; 8]) -> u32 {
    (p[7] as u32) << 11 | (p[6] as u32) << 3 | (p[5] as u32 >> 5 & 7)
}

/// The `eot` event of a packet whose check holds.
pub fn payload(p: &[u8; 8]) -> Option<Value> {
    if check(p) != sent_check(p) {
        return None;
    }
    let kind = p[0] >> 4 & 7;
    let confirmation = p[5] & 1 == 1;
    let battery = ["n/a", "very low", "low", "ok"][(p[0] >> 2 & 3) as usize];
    Some(json!({
        "unit": (p[2] as u32) << 9 | (p[1] as u32) << 1 | (p[0] as u32) >> 7,
        "type": kind,
        "arm": match (kind, confirmation) { (7, false) => "arming", (7, true) => "armed", _ => "normal" },
        "pressure_psi": p[3] & 0x7F,
        "battery": battery,
        "battery_pct": ((p[4] & 0x7F) as f64 * 100.0 / 127.0).round(),
        "valve_ok": p[4] >> 7 == 1,
        "turbine": p[5] >> 1 & 1 == 1,
        "motion": p[5] >> 2 & 1 == 1,
        "marker_light": p[5] >> 4 & 1 == 1,
        "marker_battery_low": p[5] >> 3 & 1 == 1,
    }))
}

/// Sliced FFSK bits in, `eot` payloads out.
#[derive(Default)]
pub struct Eot {
    /// The last 17 bits, newest at the top.
    sync: u32,
    /// After a sync: the bits so far, first in the lowest place.
    frame: Option<(u64, u32)>,
}

impl Eot {
    /// Takes one soft FFSK bit (positive for 1200 Hz).
    pub fn push(&mut self, tone: f32, out: &mut Vec<Value>) {
        let bit = (tone > 0.0) as u64;
        if let Some((bits, n)) = &mut self.frame {
            *bits |= bit << *n;
            *n += 1;
            if *n == 64 {
                let p = bits.to_le_bytes();
                self.frame = None;
                out.extend(payload(&p));
            }
            return;
        }
        self.sync = self.sync >> 1 | (bit as u32) << (SYNC_BITS - 1);
        if self.sync == SYNC {
            self.frame = Some((0, 0));
            self.sync = 0;
        }
    }
}

/// A packet with its check, for tests and the demo radio.
pub fn packet(unit: u32, pressure_psi: u8, motion: bool, marker_light: bool) -> [u8; 8] {
    let mut p = [0u8; 8];
    // Battery OK, type 0, chaining bits 0.
    p[0] = 3 << 2 | ((unit & 1) as u8) << 7;
    p[1] = (unit >> 1) as u8;
    p[2] = (unit >> 9) as u8;
    p[3] = pressure_psi & 0x7F;
    p[4] = 1 << 7 | 100;
    p[5] = (motion as u8) << 2 | (marker_light as u8) << 4;
    let c = check(&p);
    p[5] |= ((c & 7) as u8) << 5;
    p[6] = (c >> 3) as u8;
    p[7] = (c >> 11) as u8;
    p
}

/// The bits of a burst: bit sync, frame sync and the packet, each least significant bit first.
pub fn burst(p: &[u8; 8]) -> Vec<bool> {
    let mut bits: Vec<bool> = (0..69).map(|k| k % 2 == 0).collect();
    bits.extend((0..SYNC_BITS).map(|k| SYNC >> k & 1 == 1));
    bits.extend((0..64).map(|k| u64::from_le_bytes(*p) >> k & 1 == 1));
    bits.extend([true; 8]);
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(bits: &[bool]) -> Vec<Value> {
        let mut e = Eot::default();
        let mut out = Vec::new();
        for &b in bits {
            e.push(if b { 1.0 } else { -1.0 }, &mut out);
        }
        out
    }

    #[test]
    fn decodes_a_burst_and_checks_it() {
        let p = packet(54_321, 88, true, true);
        let ev = run(&burst(&p));
        assert_eq!(ev.len(), 1, "{ev:?}");
        let e = &ev[0];
        assert_eq!((e["unit"].as_u64(), e["pressure_psi"].as_u64(), e["motion"].as_bool(), e["marker_light"].as_bool()), (Some(54_321), Some(88), Some(true), Some(true)));
        assert_eq!((e["battery"].as_str(), e["arm"].as_str(), e["valve_ok"].as_bool()), (Some("ok"), Some("normal"), Some(true)));
        // Any single wrong bit in the 63 checked fails the check.
        for k in 0..63 {
            let mut bad = p;
            bad[k / 8] ^= 1 << (k % 8);
            assert!(payload(&bad).is_none(), "bit {k}");
        }
        let mut bits = burst(&p);
        let n = bits.len();
        bits[n - 30] ^= true;
        assert!(run(&bits).is_empty());
    }
}
