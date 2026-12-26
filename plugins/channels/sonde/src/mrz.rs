//! Meteo-Radiy MRZ-N1: GFSK at 2400 chips/s, Manchester (a 1 is 01), a 64-chip sync, then a
//! 51-byte frame a second (fields little-endian) closed by a CRC-16/MODBUS: GPS position and
//! velocity in ECEF centimetres, temperature and humidity in hundredths, and one 4-byte piece of a
//! 64-byte calibration block that carries the serial and the date.
//!
//! Ported from dbdexter-dev's sondedump `sonde/mrz-n1/` (MIT, © dbdexter-dev; see
//! THIRD_PARTY.md).

use super::{Slicer, Telemetry, ecef_to_geodetic, gps_epoch_secs, le, speed_climb, stamp, sync};

pub const CHIP_RATE: f64 = 2400.0;
const SYNC: u64 = 0x6666_6666_6555_A599;
const FRAME_LEN: usize = 51;
const CAL_LEN: usize = 64;

/// Manchester bits to bytes, MSB first: a bit is 1 when its second chip is the higher.
fn bytes(chips: &[f32]) -> Vec<u8> {
    chips.chunks(16).map(|c| c.chunks(2).fold(0, |a, p| a << 1 | (p[1] > p[0]) as u8)).collect()
}

/// One MRZ-N1 receiver: chip slicer, sync, and the calibration block gathered so far.
pub struct Mrz {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after the sync).
    chips: Option<(bool, Vec<f32>)>,
    cal: [u8; CAL_LEN],
    got: u16,
}

impl Mrz {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None, cal: [0; CAL_LEN], got: 0 }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)?;
        self.window = (self.window << 1) | (c > 0.0) as u64;
        if let Some((inv, chips)) = &mut self.chips {
            chips.push(if *inv { -c } else { c });
            if chips.len() < 16 * (FRAME_LEN - 4) {
                return None;
            }
            let (_, chips) = self.chips.take()?;
            let sync: Vec<f32> = (0..64).rev().map(|k| if SYNC >> k & 1 == 1 { 1.0 } else { -1.0 }).collect();
            let f = bytes(&[sync, chips].concat());
            return self.frame(&f);
        }
        if let Some(inv) = sync(self.window, SYNC, 64, 3) {
            self.chips = Some((inv, Vec::with_capacity(16 * FRAME_LEN)));
        }
        None
    }

    /// A whole frame (sync included): CRC check, calibration piece, then telemetry once the serial
    /// is in.
    fn frame(&mut self, f: &[u8]) -> Option<Telemetry> {
        if sdr_dsp::crc::crc16_lsb(&f[4..49], 0xA001, 0xFFFF) as u64 != le(f, 49, 2)? {
            return None;
        }
        let seq = (f[44] as usize).checked_sub(1).filter(|&s| s < CAL_LEN / 4)?;
        self.cal[4 * seq..4 * seq + 4].copy_from_slice(&f[45..49]);
        self.got |= 1 << seq;
        // The serial (piece 9) and the calibration date (piece 14) name the sonde.
        if self.got & (1 << 9 | 1 << 14) != 1 << 9 | 1 << 14 {
            return None;
        }
        let cal = |off| le(&self.cal, off, 4).map(|v| v as u32);
        let serial = format!("{:02}{:05}", (cal(56)? % 100) as i64 - 10, cal(36)?);
        let i32f = |off| le(f, off, 4).map(|v| v as u32 as i32 as f64 / 100.0);
        let i16f = |off| le(f, off, 2).map(|v| v as u16 as i16 as f64 / 100.0);
        let (lat, lon, alt) = ecef_to_geodetic(i32f(9)?, i32f(13)?, i32f(17)?);
        let (speed, climb) = speed_climb(lat, lon, i16f(21)?, i16f(23)?, i16f(25)?);
        let (h, m, s) = (f[5] as i64, f[6] as i64, f[7] as i64);
        // The launch date (piece 15, DDMMYY) once it is in; the time of day until then.
        let date = cal(60).filter(|&d| d > 0 && self.got & 1 << 15 != 0).map(|d| d as i64);
        let frame = match date {
            Some(d) => gps_epoch_secs(2000 + d % 100, d / 100 % 100, d / 10_000, h, m, s)?,
            None => (h * 3600 + m * 60 + s) as u32,
        };
        let mut t = Telemetry {
            model: "MRZ-N1".into(),
            serial,
            frame,
            lat: Some(lat),
            lon: Some(lon),
            alt_m: Some(alt),
            speed_ms: Some(speed),
            climb_ms: Some(climb),
            sats: Some(f[27]),
            temperature_c: i16f(30),
            humidity_pct: i16f(32),
            ..Default::default()
        };
        stamp(&mut t, frame as i64, date.is_some());
        Some(t)
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    /// A frame at `fix` (time of day from it) carrying calibration piece `seq` (0-15) of `cal`.
    pub fn frame(fix: &Fix, temp_c: f64, rh: f64, cal: &[u8; CAL_LEN], seq: usize) -> [u8; FRAME_LEN] {
        let mut f = [0u8; FRAME_LEN];
        f[..4].copy_from_slice(&[0xAA, 0xAA, 0xBF, 0x35]);
        (f[4], f[5], f[6], f[7]) = (seq as u8 & 0xF, fix.time[3] as u8, fix.time[4] as u8, fix.time[5] as u8);
        let e = sdr_dsp::geo::geodetic_to_ecef(fix.lat, fix.lon, fix.alt);
        for (k, v) in e.iter().enumerate() {
            f[9 + 4 * k..13 + 4 * k].copy_from_slice(&((v * 100.0).round() as i32).to_le_bytes());
        }
        f[27] = fix.sats;
        f[30..32].copy_from_slice(&((temp_c * 100.0).round() as i16).to_le_bytes());
        f[32..34].copy_from_slice(&((rh * 100.0).round() as i16).to_le_bytes());
        f[44] = seq as u8 + 1;
        f[45..49].copy_from_slice(&cal[4 * seq..4 * seq + 4]);
        let c = sdr_dsp::crc::crc16_lsb(&f[4..49], 0xA001, 0xFFFF);
        f[49..].copy_from_slice(&c.to_le_bytes());
        f
    }

    /// On-air chips: a short alternating lead-in, then the frame in Manchester (1 -> 01).
    pub fn chips(f: &[u8]) -> Vec<bool> {
        let mut c: Vec<bool> = (0..32).map(|k| k % 2 == 0).collect();
        c.extend(f.iter().flat_map(|&b| (0..8).rev().flat_map(move |k| [b >> k & 1 == 0, b >> k & 1 == 1])));
        c
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    fn fix() -> Fix {
        Fix { lat: 55.6761, lon: 12.5683, alt: 15_432.1, vel: [0.0; 3], time: [2026, 12, 15, 11, 30, 42], sats: 8 }
    }

    /// Serial 12345 with its calibration and launch dates.
    fn cal() -> [u8; CAL_LEN] {
        let mut c = [0u8; CAL_LEN];
        c[36..40].copy_from_slice(&12_345u32.to_le_bytes());
        c[56..60].copy_from_slice(&10_519u32.to_le_bytes());
        c[60..64].copy_from_slice(&151_226u32.to_le_bytes());
        c
    }

    #[test]
    fn sync_is_the_frame_start_in_manchester() {
        let c: Vec<f32> = chips(&[0xAA, 0xAA, 0xBF, 0x35])[32..].iter().map(|&b| if b { 1.0 } else { -1.0 }).collect();
        let w = c.iter().fold(0u64, |a, &x| a << 1 | (x > 0.0) as u64);
        assert_eq!(w, SYNC);
        assert_eq!(bytes(&c), [0xAA, 0xAA, 0xBF, 0x35]);
    }

    #[test]
    fn frames_decode_once_the_serial_is_in() {
        let mut m = Mrz::new(48_000.0);
        let mut got = Vec::new();
        for seq in 0..16 {
            got.extend(m.frame(&frame(&fix(), -45.67, 12.5, &cal(), seq)));
        }
        // Piece 14 completes the serial; piece 15 adds the date.
        assert_eq!(got.len(), 2, "{got:?}");
        let t = got.last().unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("MRZ-N1", "0912345", 1_481_369_442));
        assert_eq!(got[0].frame, 11 * 3600 + 30 * 60 + 42, "time of day before the date");
        assert!(got[0].extra["time_utc"] == "11:30:42" && !got[0].extra.contains_key("date_utc"));
        assert_eq!(t.extra["date_utc"], "2026-12-15");
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-6 && (t.lon.unwrap() - 12.5683).abs() < 1e-6);
        assert!((t.alt_m.unwrap() - 15_432.1).abs() < 0.05);
        assert_eq!((t.temperature_c, t.humidity_pct, t.sats), (Some(-45.67), Some(12.5), Some(8)));
        let mut bad = frame(&fix(), -45.67, 12.5, &cal(), 3);
        bad[20] ^= 1;
        assert!(m.frame(&bad).is_none(), "the CRC gates the frame");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let mut air = Vec::new();
        for seq in [9, 14, 15] {
            air.extend(chips(&frame(&fix(), -45.67, 12.5, &cal(), seq)));
        }
        let freq = crate::synth::gfsk_freq_at(&air, CHIP_RATE, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, -800.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "MRZ-N1"), "no other type: {got:?}");
        assert_eq!(got.last().map(|t| (t.serial.as_str(), t.frame)), Some(("0912345", 1_481_369_442)), "{got:?}");
    }
}
