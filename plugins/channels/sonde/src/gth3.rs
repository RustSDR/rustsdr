//! Changfeng GTH3: 2-FSK at 2400 bit/s (2.4 kHz deviation), a preamble of 01 bytes, sync B4 2B,
//! then a 102-byte packet, bytes MSB first, fields little-endian: a fixed header 63 7F FF FF EE,
//! the serial in BCD at 5–8, longitude and latitude as f32 radians at 14 and 18, altitude in
//! decimetres (u32) at 22, north, east and up velocity in cm/s (i16) at 26–30. A CRC-16 (0x1021,
//! seed 0, LSB first) of bytes 1–97 sits at 98; the same CRC over bytes 0–99 is then always
//! 0xEB87, which the sonde sends at 100. GPS only, no weather readings.
//!
//! Ported from einergehtnochrein's ra-firmware `src/china1/gth3*` (BSD-3-Clause, © einergehtnochrein):
//! the packet layout, scales and CRC; see THIRD_PARTY.md.

use super::{Slicer, Telemetry, le, sync};

pub const BAUD: f64 = 2400.0;
/// The last two preamble bytes and the sync word, MSB first.
const SYNC: u64 = 0x0101_B42B;
const LEN: usize = 102;
const MAGIC: u16 = 0xEB87;

/// CRC-16 0x1021, seed 0, LSB first.
fn crc(b: &[u8]) -> u16 {
    sdr_dsp::crc::crc16_lsb(b, 0x8408, 0)
}

/// A whole packet (after the sync) to telemetry, if its CRC holds.
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    if f.len() < LEN || crc(&f[..100]) != MAGIC || f[5..9].iter().any(|b| b >> 4 > 9 || b & 15 > 9) {
        return None;
    }
    let f32r = |o| le(f, o, 4).map(|v| (f32::from_bits(v as u32) as f64).to_degrees());
    let v = |o| le(f, o, 2).map(|v| v as u16 as i16 as f64 / 100.0);
    let (north, east) = (v(26)?, v(28)?);
    Some(Telemetry {
        model: "GTH3".into(),
        serial: f[5..9].iter().map(|b| format!("{}{}", b >> 4, b & 15)).collect(),
        // shortcut: no frame counter is known (bytes 10–12 look like the time, layout unsure); 0
        // until a recording shows the time fields.
        frame: 0,
        lat: f32r(18),
        lon: f32r(14),
        alt_m: le(f, 22, 4).map(|a| a as u32 as f64 / 10.0),
        speed_ms: Some(north.hypot(east)),
        climb_ms: v(30),
        ..Default::default()
    })
}

/// One GTH3 receiver.
pub struct Gth3 {
    /// Peak envelopes of the discriminator: their midpoint is the slicing level (the preamble's
    /// mostly zero bits would drag a DC block off).
    env: [f32; 2],
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, bits after the sync).
    bits: Option<(bool, Vec<bool>)>,
}

impl Gth3 {
    pub fn new(rate: f64) -> Self {
        Self { env: [0.0; 2], slicer: Slicer::new(BAUD, rate), window: 0, bits: None }
    }

    /// Feeds one discriminator sample, without DC removal.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        // Settled on the preamble, the level holds while a packet is read: its zero runs are long.
        if self.bits.is_none() {
            let a = self.slicer.step as f32 / 20.0;
            let [hi, lo] = &mut self.env;
            *hi = if d > *hi { d } else { *hi + (d - *hi) * a };
            *lo = if d < *lo { d } else { *lo + (d - *lo) * a };
        }
        let [hi, lo] = self.env;
        let b = self.slicer.push(d - (hi + lo) / 2.0)? > 0.0;
        self.window = (self.window << 1) | b as u64;
        if let Some((inv, bits)) = &mut self.bits {
            bits.push(b ^ *inv);
            if bits.len() < 8 * LEN {
                return None;
            }
            let (_, bits) = self.bits.take()?;
            let f: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | b as u8)).collect();
            return decode(&f);
        }
        if let Some(inv) = sync(self.window, SYNC, 32, 1) {
            self.bits = Some((inv, Vec::with_capacity(8 * LEN)));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    /// A packet at `fix` from the sonde with the 8-digit `serial`.
    pub fn packet(serial: u32, fix: &Fix) -> [u8; LEN] {
        let mut f = [0u8; LEN];
        f[..5].copy_from_slice(&[0x63, 0x7F, 0xFF, 0xFF, 0xEE]);
        for k in 0..4 {
            let n = serial / 10u32.pow(6 - 2 * k as u32) % 100;
            f[5 + k] = (n / 10 * 16 + n % 10) as u8;
        }
        f[14..18].copy_from_slice(&(fix.lon.to_radians() as f32).to_le_bytes());
        f[18..22].copy_from_slice(&(fix.lat.to_radians() as f32).to_le_bytes());
        f[22..26].copy_from_slice(&((fix.alt * 10.0).round() as u32).to_le_bytes());
        for (k, v) in [fix.vel[1], fix.vel[0], fix.vel[2]].iter().enumerate() {
            f[26 + 2 * k..28 + 2 * k].copy_from_slice(&((v * 100.0).round() as i16).to_le_bytes());
        }
        let c = crc(&f[1..98]);
        f[98..100].copy_from_slice(&c.to_le_bytes());
        let m = crc(&f[..100]);
        f[100..].copy_from_slice(&m.to_le_bytes());
        f
    }

    /// On-air bits, MSB first: preamble, sync, packet.
    pub fn bits(f: &[u8]) -> Vec<bool> {
        [0x01; 10].iter().chain(&[0xB4, 0x2B]).chain(f).flat_map(|&b| (0..8).rev().map(move |k| b >> k & 1 == 1)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    fn fix() -> Fix {
        Fix { lat: 31.2304, lon: 121.4737, alt: 12_345.6, vel: [3.0, -4.0, 5.5], time: [2026, 12, 15, 11, 30, 0], sats: 0 }
    }

    #[test]
    fn packet_round_trip_and_crc() {
        let f = packet(21_034_567, &fix());
        assert_eq!(&f[100..], &MAGIC.to_le_bytes(), "the CRC over 0–99 is the constant");
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str()), ("GTH3", "21034567"));
        assert!((t.lat.unwrap() - 31.2304).abs() < 1e-5 && (t.lon.unwrap() - 121.4737).abs() < 1e-5, "{t:?}");
        assert_eq!((t.alt_m, t.speed_ms, t.climb_ms), (Some(12_345.6), Some(5.0), Some(5.5)));
        let mut bad = f;
        bad[40] ^= 4;
        assert!(decode(&bad).is_none(), "the CRC gates the packet");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let air: Vec<bool> = (0..3).flat_map(|_| bits(&packet(21_034_567, &fix()))).collect();
        let freq = crate::synth::gfsk_freq_at(&air, BAUD, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, -700.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "GTH3"), "no other type: {got:?}");
        assert!(got.len() >= 2 && got.iter().all(|t| t.serial == "21034567" && t.alt_m == Some(12_345.6)), "{got:?}");
    }
}
