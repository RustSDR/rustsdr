//! NCAR RD41 dropsonde: 2-FSK at 4800 chips/s Manchester (1200 bit/s, 2.4 kHz deviation), the bits
//! in 8N1 characters (LSB first), sent without a break: sync 1A CF FC 1D, then 116 characters, so
//! two frames a second. The frame is seven blocks of 5, 18, 19, 14, 15, 29 and 16 bytes, each
//! closed by a big-endian CRC-16 (0x1021, seed 0, so a good block's CRC over all of it is zero):
//! type (3) and frame number (u16 BE); pressure (hPa) and temperature (°C) as little-endian f32;
//! GPS time; latitude and longitude (i32 BE, 1e-7°); speed (cm/s, u16 BE), climb (cm/s, i16 BE)
//! and height above sea level (cm, 24-bit BE); unparsed wind; battery (mV, u16 BE at 6).
//!
//! Ported from einergehtnochrein's ra-firmware `src/ncar/*` (BSD-3-Clause, © einergehtnochrein):
//! the air interface, block layout, CRC and field scales; see THIRD_PARTY.md.

use super::{Slicer, Telemetry, be, sync};

pub const CHIP_RATE: f64 = 4800.0;
const LEN: usize = 116;
const BLOCKS: [usize; 7] = [5, 18, 19, 14, 15, 29, 16];

/// The last 64 chips of the sync: its bytes as 8N1 characters, each bit Manchester (1 -> 01).
const SYNC: u64 = {
    let b = [0x1A, 0xCF, 0xFC, 0x1D];
    let mut w = 0u128;
    let mut i = 0;
    while i < 4 {
        let c = 0x200 | (b[i] as u32) << 1; // start 0, data LSB first, stop 1
        let mut k = 0;
        while k < 10 {
            w = w << 2 | if c >> k & 1 == 1 { 0b01 } else { 0b10 };
            k += 1;
        }
        i += 1;
    }
    w as u64
};

/// The block starting at `off` of length `n`, if its CRC holds.
fn block(f: &[u8], off: usize, n: usize) -> Option<&[u8]> {
    let b = f.get(off..off + n)?;
    (sdr_dsp::crc::crc16(b, 0x1021, 0) == 0).then_some(b)
}

/// A frame (116 bytes after the sync) to telemetry: the first block must hold and say type 3;
/// the others add what holds.
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    let off: Vec<usize> = BLOCKS.iter().scan(0, |o, n| {
        *o += n;
        Some(*o - n)
    }).collect();
    let b = |i: usize| block(f, off[i], BLOCKS[i]);
    let head = b(0).filter(|h| h[0] == 3)?;
    let f32l = |b: &[u8], o: usize| f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as f64;
    let mut t = Telemetry {
        model: "RD41".into(),
        // shortcut: the serial in the last block is not decoded (its source skips it too), so
        // every RD41 is one sonde; read it once a recording shows where it is.
        serial: "unknown".into(),
        frame: be(head, 1, 2)? as u32,
        battery_v: b(6).and_then(|c| be(c, 6, 2)).map(|v| v as f64 / 1000.0),
        ..Default::default()
    };
    if let Some(m) = b(1) {
        t.pressure_hpa = Some(f32l(m, 0)).filter(|p| (0.0..1100.0).contains(p));
        t.temperature_c = Some(f32l(m, 4)).filter(|t| (-100.0..=60.0).contains(t));
        // shortcut: the two further floats (humidity among them?) are unknown; add humidity once
        // a recording shows which it is.
    }
    // shortcut: block 3's GPS time is left out, whether it is GPS time or UTC is unsure.
    if let (Some(p), Some(v)) = (b(3), b(4)) {
        let alt = ((be(v, 6, 2)? as u16 as i16 as i64) << 8 | v[8] as i64) as f64 / 100.0;
        if alt >= -100.0 {
            t.lat = Some(be(p, 0, 4)? as u32 as i32 as f64 * 1e-7);
            t.lon = Some(be(p, 4, 4)? as u32 as i32 as f64 * 1e-7);
            t.alt_m = Some(alt);
            t.speed_ms = Some(be(v, 0, 2)? as f64 / 100.0);
            t.climb_ms = Some(be(v, 4, 2)? as u16 as i16 as f64 / 100.0);
        }
    }
    Some(t)
}

/// One RD41 receiver.
pub struct Rd41 {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after the sync).
    chips: Option<(bool, Vec<f32>)>,
}

impl Rd41 {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)?;
        self.window = (self.window << 1) | (c > 0.0) as u64;
        if let Some((inv, chips)) = &mut self.chips {
            chips.push(if *inv { -c } else { c });
            if chips.len() < 20 * LEN {
                return None;
            }
            let (_, chips) = self.chips.take()?;
            // A bit is 1 when its second chip is the higher; each character drops start and stop.
            let f: Vec<u8> = chips.chunks(20).map(|c| c[2..18].chunks(2).rev().fold(0, |a, p| a << 1 | (p[1] > p[0]) as u8)).collect();
            return decode(&f);
        }
        if let Some(inv) = sync(self.window, SYNC, 64, 3) {
            self.chips = Some((inv, Vec::with_capacity(20 * LEN)));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    /// A frame at `fix` (climb from its up velocity) with pressure, temperature and battery.
    pub fn frame(n: u16, fix: &Fix, hpa: f32, temp_c: f32, battery_v: f64) -> [u8; LEN] {
        let mut f = [0u8; LEN];
        (f[0], f[1], f[2]) = (3, (n >> 8) as u8, n as u8);
        f[5..9].copy_from_slice(&hpa.to_le_bytes());
        f[9..13].copy_from_slice(&temp_c.to_le_bytes());
        f[42..46].copy_from_slice(&((fix.lat * 1e7).round() as i32).to_be_bytes());
        f[46..50].copy_from_slice(&((fix.lon * 1e7).round() as i32).to_be_bytes());
        f[56..58].copy_from_slice(&((fix.vel[0].hypot(fix.vel[1]) * 100.0).round() as u16).to_be_bytes());
        f[60..62].copy_from_slice(&((fix.vel[2] * 100.0).round() as i16).to_be_bytes());
        f[62..65].copy_from_slice(&((fix.alt * 100.0).round() as i32).to_be_bytes()[1..]);
        f[106..108].copy_from_slice(&((battery_v * 1000.0).round() as u16).to_be_bytes());
        let mut o = 0;
        for n in BLOCKS {
            let c = sdr_dsp::crc::crc16(&f[o..o + n - 2], 0x1021, 0);
            f[o + n - 2..o + n].copy_from_slice(&c.to_be_bytes());
            o += n;
        }
        f
    }

    /// On-air chips: sync and frame as 8N1 characters, each bit in Manchester (1 -> 01).
    pub fn chips(f: &[u8]) -> Vec<bool> {
        let bits = crate::imet4::synth::uart_bits(&[[0x1A, 0xCF, 0xFC, 0x1D].as_slice(), f].concat());
        bits.iter().flat_map(|&b| [!b, b]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    fn fix() -> Fix {
        Fix { lat: 25.7617, lon: -80.1918, alt: 4_321.09, vel: [6.0, 8.0, -12.34], time: [2026, 12, 15, 11, 30, 0], sats: 0 }
    }

    #[test]
    fn sync_is_the_documented_symbols() {
        // As ra-firmware's `ncar.c` writes the 80 sync symbols.
        let doc = "10 1001100101101010 01 10 0101010110100101 01 10 1010010101010101 01 10 0110010101101010 01".replace(' ', "");
        assert_eq!(format!("{SYNC:064b}"), doc[16..]);
    }

    #[test]
    fn frame_round_trip_and_crc() {
        let f = frame(4321, &fix(), 612.5, -8.25, 3.456);
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.frame, t.battery_v), ("RD41", 4321, Some(3.456)));
        assert_eq!((t.pressure_hpa, t.temperature_c), (Some(612.5), Some(-8.25)));
        assert!((t.lat.unwrap() - 25.7617).abs() < 1e-7 && (t.lon.unwrap() + 80.1918).abs() < 1e-7, "{t:?}");
        assert_eq!((t.alt_m, t.speed_ms, t.climb_ms), (Some(4_321.09), Some(10.0), Some(-12.34)));
        let mut bad = f;
        bad[44] ^= 1;
        let t = decode(&bad).unwrap();
        assert!(t.lat.is_none() && t.pressure_hpa == Some(612.5), "a bad block drops only its fields");
        bad[1] ^= 1;
        assert!(decode(&bad).is_none(), "the first block gates the frame");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let air: Vec<bool> = (0..3).flat_map(|k| chips(&frame(7 + k, &fix(), 612.5, -8.25, 3.456))).collect();
        let freq = crate::synth::gfsk_freq_at(&air, CHIP_RATE, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 600.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "RD41"), "no other type: {got:?}");
        assert!(got.len() >= 2 && got.last().is_some_and(|t| t.frame == 9 && t.alt_m == Some(4_321.09)), "{got:?}");
    }
}
