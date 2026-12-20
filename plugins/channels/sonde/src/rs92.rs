//! Vaisala RS92-SGP, from docs/specs/sonde.md §4: GFSK at 4800 chips/s, Manchester (0 -> 10,
//! 1 -> 01), bytes async 8N1 LSB first, a 240-byte frame a second with header 2A×5 10 and CRC-16
//! blocks. **No position**: the RS92 sends raw GPS pseudoranges but no ephemeris or almanac, and a
//! fix needs the satellites' orbits; zilog80's rs92mod.c (rs1729/RS) reads them from an almanac or
//! RINEX file the user downloads. RustSDR bundles no such data, so the event carries the serial and
//! frame number only. PTU needs the 512-byte calibration and is not decoded either.

use super::{Slicer, Telemetry, crc16, le, sync};

pub const CHIP_RATE: f64 = 4800.0;
pub const FRAME_LEN: usize = 240;

/// The 20 Manchester chips of one 8N1 byte.
const fn byte_chips(b: u8) -> u64 {
    let bits = (b as u16) << 1 | 1 << 9; // start 0, data LSB first, stop 1
    let mut c = 0u64;
    let mut k = 0;
    while k < 10 {
        c = c << 2 | if (bits >> k) & 1 == 1 { 0b01 } else { 0b10 };
        k += 1;
    }
    c
}

/// Sync: the chips of `2A 2A 10` (header bytes 03-05).
const SYNC: u64 = byte_chips(0x2A) << 40 | byte_chips(0x2A) << 20 | byte_chips(0x10);

/// The configuration block, CRC-checked, to serial and frame number.
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    if f.get(6..8)? != [0x65, 0x10] || crc16(f.get(0x08..0x28)?) as u64 != le(f, 0x28, 2)? {
        return None;
    }
    let serial = f.get(0x0C..0x14)?;
    if !serial.iter().all(|c| (0x20..=0x7E).contains(c)) {
        return None;
    }
    Some(Telemetry {
        model: "RS92".into(),
        serial: String::from_utf8_lossy(serial).trim().to_string(),
        frame: le(f, 0x08, 2)? as u32,
        ..Default::default()
    })
}

/// One RS92 receiver.
pub struct Rs92 {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after header byte 05).
    chips: Option<(bool, Vec<f32>)>,
}

impl Rs92 {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)?;
        self.window = (self.window << 1) | (c > 0.0) as u64;
        if let Some((inv, chips)) = &mut self.chips {
            chips.push(if *inv { -c } else { c });
            if chips.len() < 20 * (FRAME_LEN - 6) {
                return None;
            }
            let (_, chips) = self.chips.take()?;
            let mut f = vec![0x2A, 0x2A, 0x2A, 0x2A, 0x2A, 0x10];
            // Bit = 1 when the second chip is the higher; the 8 data bits sit after the start bit.
            f.extend(chips.chunks(20).map(|b| (0..8).fold(0u8, |a, k| a | ((b[2 * k + 3] > b[2 * k + 2]) as u8) << k)));
            return decode(&f);
        }
        if let Some(inv) = sync(self.window, SYNC, 60, 2) {
            self.chips = Some((inv, Vec::with_capacity(20 * FRAME_LEN)));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// A frame with the configuration block (frame number, serial, calibration fragment 0 with
    /// the frequency value and kill timer off), empty PTU and aux blocks, and the GPS time of week.
    pub fn frame(frame_no: u16, serial: &str, freq_value: u16, tow_ms: u32) -> [u8; FRAME_LEN] {
        let mut f = [0u8; FRAME_LEN];
        f[..6].copy_from_slice(&[0x2A, 0x2A, 0x2A, 0x2A, 0x2A, 0x10]);
        f[0x08..0x0A].copy_from_slice(&frame_no.to_le_bytes());
        // Bytes 0A-0B are unused (zilog80's rs92mod.c reads the serial from 0C too); the spec's
        // example has spaces there.
        f[0x0A..0x0C].copy_from_slice(b"  ");
        f[0x0C..0x14].copy_from_slice(&serial.as_bytes()[..8]);
        f[0x1A..0x1C].copy_from_slice(&freq_value.to_le_bytes());
        f[0x1C..0x1E].copy_from_slice(&[0xFF, 0xFF]);
        f[0x48..0x4C].copy_from_slice(&tow_ms.to_le_bytes());
        for (at, id, words) in [(0x06, 0x65, 0x10), (0x2A, 0x69, 0x0C), (0x46, 0x67, 0x3D), (0xC4, 0x68, 0x05)] {
            let end = at + 2 + 2 * words as usize;
            (f[at], f[at + 1]) = (id, words);
            let c = crc16(&f[at + 2..end]).to_le_bytes();
            f[end..end + 2].copy_from_slice(&c);
        }
        f
    }

    /// On-air chips: a few more preamble bytes, then the frame, each byte 8N1 in Manchester.
    pub fn chips(frame: &[u8]) -> Vec<bool> {
        [0x2A; 4]
            .iter()
            .chain(frame)
            .flat_map(|&b| (0..20).rev().map(move |k| (byte_chips(b) >> k) & 1 == 1))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect()
    }

    #[test]
    fn sync_chips_match_the_spec() {
        assert_eq!(byte_chips(0x2A), 0b10100110011001101001);
        assert_eq!(byte_chips(0x10), 0b10101010100110101001);
    }

    #[test]
    fn worked_example() {
        let f = frame(1234, "M3524981", 530, 214_260_000);
        let mut spec = hex("2A 2A 2A 2A 2A 10 65 10 D2 04 20 20 4D 33 35 32 34 39 38 31 00 00 00 00 00 00 12 02 FF FF 00 00");
        spec.extend(hex("00 00 00 00 00 00 00 00 7D 06 69 0C"));
        spec.resize(0x44, 0);
        spec.extend(hex("8A EF 67 3D 20 59 C5 0C"));
        spec.resize(0xC2, 0);
        spec.extend(hex("47 E6 68 05"));
        spec.resize(0xD0, 0);
        spec.extend(hex("39 E1"));
        assert_eq!(f[..0xD2], spec[..]);
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("RS92", "M3524981", 1234));
        assert_eq!((t.lat, t.alt_m), (None, None), "the RS92 sends no position");
        // Frequency: 400 000 + 10 × 530 kHz.
        assert_eq!(400_000 + 10 * le(&f, 0x1A, 2).unwrap(), 405_300);
        let mut bad = f;
        bad[0x0D] ^= 1;
        assert!(decode(&bad).is_none(), "CRC gates the block");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        for rate in [48_000.0, 96_000.0] {
            let mut air = chips(&frame(1234, "M3524981", 530, 214_260_000));
            air.extend(chips(&frame(1235, "M3524981", 530, 214_261_000)));
            let freq = crate::synth::gfsk_freq_at(&air, CHIP_RATE, rate, 2_400.0);
            let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 700.0), rate, serde_json::Value::Null);
            let rs92: Vec<_> = got.iter().map(|t| (t.model.as_str(), t.serial.as_str(), t.frame)).collect();
            assert_eq!(rs92, [("RS92", "M3524981", 1234), ("RS92", "M3524981", 1235)], "rate {rate}: {got:?}");
        }
    }
}
