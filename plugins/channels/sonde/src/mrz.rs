//! Meteo-Radiy MRZ-H1 (MP3-H1): GFSK at 2400 chips/s, Manchester (a 1 is 01), a 64-chip sync,
//! then a 51-byte frame (fields little-endian) closed by a CRC-16/MODBUS, each sent several times
//! over two seconds: GPS position and velocity in ECEF centimetres, temperature and humidity in
//! hundredths, and one 4-byte value of 16 configuration slots: 12 and 13 are the serial (shown as
//! "12-13", as SondeHub does), 15 the date (DDMMYY). A variant sends latitude, longitude, height
//! above sea level, speed and course instead, 3 bytes shorter, marked by FF FF at byte 31.
//!
//! Ported from dbdexter-dev's sondedump `sonde/mrz-n1/` (MIT, © dbdexter-dev) and airframesio's
//! xng `mrz/mod.rs` (MIT): the serial slots and the lat/lon variant; see THIRD_PARTY.md.

use super::{Slicer, Telemetry, ecef_to_geodetic, gps_epoch_secs, le, speed_climb, stamp, sync};

pub const CHIP_RATE: f64 = 2400.0;
const SYNC: u64 = 0x6666_6666_6555_A599;
const FRAME_LEN: usize = 51;
const CAL_LEN: usize = 64;

/// Manchester bits to bytes, MSB first: a bit is 1 when its second chip is the higher.
fn bytes(chips: &[f32]) -> Vec<u8> {
    chips.chunks(16).map(|c| c.chunks(2).fold(0, |a, p| a << 1 | (p[1] > p[0]) as u8)).collect()
}

/// One MRZ-H1 receiver: chip slicer, sync, the configuration slots gathered so far, and the time
/// of the last frame reported (the copies that follow it are dropped).
pub struct Mrz {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after the sync).
    chips: Option<(bool, Vec<f32>)>,
    cfg: [Option<u32>; 16],
    last: Option<[u8; 3]>,
}

impl Mrz {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None, cfg: [None; 16], last: None }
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

    /// A whole frame (sync included): CRC check (the full or the lat/lon layout), configuration
    /// value, then telemetry once the serial is in and only for the first copy of each second.
    fn frame(&mut self, f: &[u8]) -> Option<Telemetry> {
        let crc_ok = |n: usize| le(f, 4 + n, 2) == Some(sdr_dsp::crc::crc16_lsb(&f[4..4 + n], 0xA001, 0xFFFF) as u64);
        let o = if crc_ok(45) {
            0
        } else if f[31] == 0xFF && f[32] == 0xFF && crc_ok(42) {
            3
        } else {
            return None;
        };
        self.cfg[(f[4] & 0xF) as usize] = le(f, 45 - o, 4).map(|v| v as u32);
        let time = [f[5], f[6], f[7]];
        let serial = match (self.cfg[12], self.cfg[13]) {
            (Some(a), Some(b)) if a > 0 && b > 0 => format!("{a}-{b}"),
            _ => return None,
        };
        if self.last.replace(time) == Some(time) {
            return None;
        }
        let i32f = |off| le(f, off, 4).map(|v| v as u32 as i32 as f64);
        let i16f = |off| le(f, off, 2).map(|v| v as u16 as i16 as f64 / 100.0);
        let (lat, lon, alt, speed, climb, sats) = if o == 0 {
            let (lat, lon, alt) = ecef_to_geodetic(i32f(9)? / 100.0, i32f(13)? / 100.0, i32f(17)? / 100.0);
            let (speed, climb) = speed_climb(lat, lon, i16f(21)?, i16f(23)?, i16f(25)?);
            (lat, lon, alt, speed, Some(climb), f[27])
        } else {
            (i32f(8)? * 1e-6, i32f(12)? * 1e-6, i32f(16)? / 100.0, i16f(20)?, None, f[24])
        };
        let (h, m, s) = (f[5] as i64, f[6] as i64, f[7] as i64);
        // The launch date (slot 15, DDMMYY) once it is in; the time of day until then.
        let date = self.cfg[15].filter(|&d| d > 0).map(|d| d as i64);
        let frame = match date {
            Some(d) => gps_epoch_secs(2000 + d % 100, d / 100 % 100, d / 10_000, h, m, s)?,
            None => (h * 3600 + m * 60 + s) as u32,
        };
        let fix = (-1000.0..80_000.0).contains(&alt) && (lat != 0.0 || lon != 0.0);
        let mut t = Telemetry {
            model: "MRZ-H1".into(),
            serial,
            frame,
            lat: fix.then_some(lat),
            lon: fix.then_some(lon),
            alt_m: fix.then_some(alt),
            speed_ms: fix.then_some(speed),
            climb_ms: climb.filter(|_| fix),
            sats: Some(sats),
            temperature_c: i16f(30 - o).filter(|t| (-120.0..=60.0).contains(t)),
            humidity_pct: i16f(32 - o).filter(|h| (0.0..=100.0).contains(h)),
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

    /// A frame at `fix` (time of day from it) carrying configuration slot `seq` (0-15) of `cal`.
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

    fn fix(sec: u32) -> Fix {
        Fix { lat: 55.6761, lon: 12.5683, alt: 15_432.1, vel: [0.0; 3], time: [2026, 12, 15, 11, 30, sec], sats: 8 }
    }

    /// Serial 5667-39155 (slots 12 and 13) and the launch date (slot 15).
    fn cal() -> [u8; CAL_LEN] {
        let mut c = [0u8; CAL_LEN];
        c[48..52].copy_from_slice(&5_667u32.to_le_bytes());
        c[52..56].copy_from_slice(&39_155u32.to_le_bytes());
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
        assert!(m.frame(&frame(&fix(40), -45.67, 12.5, &cal(), 12)).is_none(), "half the serial");
        let t = m.frame(&frame(&fix(42), -45.67, 12.5, &cal(), 13)).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("MRZ-H1", "5667-39155", 11 * 3600 + 30 * 60 + 42));
        assert!(t.extra["time_utc"] == "11:30:42" && !t.extra.contains_key("date_utc"), "time of day before the date");
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-6 && (t.lon.unwrap() - 12.5683).abs() < 1e-6);
        assert!((t.alt_m.unwrap() - 15_432.1).abs() < 0.05);
        assert_eq!((t.temperature_c, t.humidity_pct, t.sats), (Some(-45.67), Some(12.5), Some(8)));
        assert!(m.frame(&frame(&fix(42), -45.67, 12.5, &cal(), 13)).is_none(), "a copy of the same second");
        let t = m.frame(&frame(&fix(44), -45.67, 12.5, &cal(), 15)).unwrap();
        assert_eq!((t.frame, &t.extra["date_utc"]), (1_481_369_444, &"2026-12-15".into()));
        let mut bad = frame(&fix(46), -45.67, 12.5, &cal(), 3);
        bad[20] ^= 1;
        assert!(m.frame(&bad).is_none(), "the CRC gates the frame");
    }

    /// The first 11 frames of an MRZ-H1 flight (one copy every 2 s), from xng's
    /// `tests/data/mrz_frames.txt` (MIT): 5667-39155 near Kaliningrad, 12:17:16 to 12:17:36.
    const REAL: [&str; 11] = [
        "AABF35860C111000531C9414169EFC074B49F31E54007E06A70013010C94E8FB05FFFF2B992A003AA50D00072FB79433BD8FAA",
        "AABF35870C1112001E1D941484A9FC07874AF31ED7002C055B0013010C8BE8FC05FFFF22A12A005BA60D00084336773F5513AA",
        "AABF35880C11140028209414F5B4FC07CD4AF31EAA012506C8FF13010C75E8FA05FFFF7AB42A008BA40D0009284ACD428CE7AA",
        "AABF35890C111600DF2294146CC0FC07034CF31EB7000205DD0013010C71E8F905FFFF41B82A00BAA30D000A94090000A724AA",
        "AABF358A0C111800E8239414CACAFC074D4DF31ED400FD05BB0013010C7AE8FC05FFFFACB02A0001A70D000B220700000ADAAA",
        "AABF358B0C111A002327941499D7FC07204EF31E5E021306260013010C85E8FB05FFFF84A62A0004A50D000C03000000B48EAA",
        "AABF358C0C111C00A02B9414E5DFFC07034FF31E9A017302D20013010C7CE8FB05FFFF80AE2A006DA50D000D23160000F633AA",
        "AABF358D0C111E00D52D9414C4E6FC075652F31E8D0045054E0113010C7FE8FC05FFFFB4AB2A0007A70D000EF3980000AA5FAA",
        "AABF358E0C112000762F9414C4F3FC07E551F31E93011407DBFE14010C86E8FC05FFFFEAA52A005DA60D000FF0500000C957AA",
        "AABF358F0C112200453394144DFEFC079851F31E63016003160014010C7FE8FD05FFFFEEAB2A0019A80D00103D5C0300B94BAA",
        "AABF35800C1124000C369414C503FD073652F31E08021403F90014010C7FE8FD05FFFF3BAC2A007DA70D0001391A743CF289AA",
    ];

    #[test]
    fn a_real_flight() {
        let mut m = Mrz::new(48_000.0);
        let got: Vec<(usize, Telemetry)> = REAL.iter().enumerate().filter_map(|(i, h)| {
            let f: Vec<u8> = std::iter::once(0xAA).chain((0..h.len()).step_by(2).map(|k| u8::from_str_radix(&h[k..k + 2], 16).unwrap())).collect();
            m.frame(&f).map(|t| (i, t))
        }).collect();
        // Slot 13 arrives in frame 7 (slot 12 in 6), the date (slot 15) in frame 9.
        assert_eq!(got.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [7, 8, 9, 10]);
        for (_, t) in &got {
            assert_eq!(t.serial, "5667-39155");
            assert!((t.lat.unwrap() - 54.683).abs() < 0.01 && (t.lon.unwrap() - 21.215).abs() < 0.01, "{t:?}");
            assert!((14_000.0..14_400.0).contains(&t.alt_m.unwrap()) && (2.0..9.0).contains(&t.climb_ms.unwrap()), "{t:?}");
            assert!((-62.0..-59.0).contains(&t.temperature_c.unwrap()) && (14.0..17.0).contains(&t.humidity_pct.unwrap()));
            assert!((19..=21).contains(&t.sats.unwrap()));
        }
        assert!(!got[1].1.extra.contains_key("date_utc"));
        assert_eq!((&got[2].1.extra["date_utc"], &got[2].1.extra["time_utc"]), (&"2021-02-22".into(), &"12:17:34".into()));
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let mut air = Vec::new();
        for (sec, seq) in [(40, 12), (42, 13), (44, 15)] {
            air.extend(chips(&frame(&fix(sec), -45.67, 12.5, &cal(), seq)));
        }
        let freq = crate::synth::gfsk_freq_at(&air, CHIP_RATE, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, -800.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "MRZ-H1"), "no other type: {got:?}");
        assert_eq!(got.last().map(|t| (t.serial.as_str(), t.frame)), Some(("5667-39155", 1_481_369_444)), "{got:?}");
    }
}
