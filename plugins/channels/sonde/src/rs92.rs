//! Vaisala RS92-SGP, from docs/specs/sonde.md §4: GFSK at 4800 chips/s, Manchester (0 -> 10,
//! 1 -> 01), bytes async 8N1 LSB first, a 240-byte frame a second with header 2A×5 10 and CRC-16
//! blocks. The RS92 sends raw GPS pseudoranges, not a position: with a GPS almanac the user
//! downloaded (never bundled) [`crate::gps`] solves them to a fix; without one the event carries
//! the serial and frame number only. The GPS block layout (PRN packing, the PRN 32 quirk, chip and
//! Doppler scales) is ported from xng's `rs92/mod.rs` (MIT OR Apache-2.0, see THIRD_PARTY.md), and
//! so is the PTU: once all 32 calibration fragments are in, temperature, humidity and pressure.

use super::{GPS_LEAP_S, Slicer, Telemetry, crc16, le, stamp, sync};
use crate::gps::{self, Measurement, NavData};
use std::collections::HashMap;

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

/// Metres per pseudorange count: c / 1.023 Mchip/s / 1024.
const CHIP_M: f64 = 299_792.458 / 1023.0 / 1024.0;
/// Doppler counts per code count: L1 / chip rate / 4.
const DOPPLER_STEPS: f64 = 1575.42 / 1.023 / 4.0;

/// The configuration block, CRC-checked, to serial and frame number; with an almanac and the GPS
/// time now (s since the GPS epoch, to a few days), the GPS block (CRC-checked too) to a position.
pub fn decode(f: &[u8], nav: Option<(&NavData, f64)>) -> Option<Telemetry> {
    if f.get(6..8)? != [0x65, 0x10] || crc16(f.get(0x08..0x28)?) as u64 != le(f, 0x28, 2)? {
        return None;
    }
    let serial = f.get(0x0C..0x14)?;
    if !serial.iter().all(|c| (0x20..=0x7E).contains(c)) {
        return None;
    }
    let mut t = Telemetry {
        model: "RS92".into(),
        serial: String::from_utf8_lossy(serial).trim().to_string(),
        frame: le(f, 0x08, 2)? as u32,
        ..Default::default()
    };
    let gps = f.get(0x46..0xC4).filter(|g| g[..2] == [0x67, 0x3D] && crc16(&g[2..124]) as u64 == le(g, 124, 2).unwrap_or(0));
    if let (Some((nav, now)), Some(g)) = (nav, gps)
        && let Some((tow_ms, meas)) = gps_raw(&g[2..124])
        && let tow = tow_ms as f64 / 1000.0
        && let gps_t = ((now - tow) / gps::WEEK).round() * gps::WEEK + tow
        && let Some(fix) = gps::solve(nav, gps_t, &meas)
    {
        // The week comes from the receiver's clock (nearest to the sonde's time of week).
        stamp(&mut t, gps_t as i64 - GPS_LEAP_S, true);
        (t.lat, t.lon, t.alt_m, t.sats) = (Some(fix.lat), Some(fix.lon), Some(fix.alt), Some(fix.sats as u8));
        if let Some([e, n, u]) = fix.enu_vel {
            (t.speed_ms, t.climb_ms) = (Some(e.hypot(n)), Some(u));
        }
    }
    Some(t)
}

/// The GPS block's data (122 bytes from 0x48): time of week (ms) and the locked satellites'
/// pseudoranges and range rates.
pub fn gps_raw(g: &[u8]) -> Option<(u32, Vec<Measurement>)> {
    let g = g.get(..122)?;
    let tow_ms = le(g, 0, 4)? as u32;
    let words: Vec<u16> = (0..4).map(|k| u16::from_le_bytes([g[6 + 2 * k], g[7 + 2 * k]])).collect();
    let status = &g[0x0E..0x1A];
    let locked = |i: usize| status[i] & 0x0F == 0x0F;
    // Five bits per PRN; PRN 32 is sent as 0 with its sixth bit in the next field's lowest bit
    // (the word's top bit for the third), so the PRN after a 32 in the same word is ambiguous by
    // its lowest bit.
    let mut prn: [u8; 12] = std::array::from_fn(|i| ((words[i / 3] >> (5 * (i % 3))) & 0x1F) as u8);
    let mut ambiguous = [false; 12];
    for i in 0..12 {
        if prn[i] != 0 || status[i] & 0x0F == 0 {
            continue;
        }
        let sixth = if i % 3 == 2 { words[i / 3] >> 15 & 1 == 1 } else { prn[i + 1] & 1 == 1 };
        if sixth {
            prn[i] = 32;
            if i % 3 != 2 {
                ambiguous[i + 1] = true;
            }
        }
    }
    let mut meas = Vec::new();
    for i in (0..12).filter(|&i| prn[i] != 0 && locked(i)) {
        let d = &g[0x1A + 8 * i..0x1A + 8 * i + 8];
        let chips = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        if chips == 0x7FFF_FFFF || chips == 0x5555_5555 || (0x1000_0000..0xF000_0000).contains(&chips) {
            continue;
        }
        let delta = u32::from_le_bytes([d[4], d[5], d[6], 0]);
        // Signed 24-bit count; 0x555555 means no Doppler.
        let rate = (delta != 0x55_5555).then(|| -(((delta << 8) as i32 >> 8) as f64) * CHIP_M / DOPPLER_STEPS);
        let range = -(chips as i32 as f64) * CHIP_M;
        let p = prn[i];
        let taken = |q: u8| (0..12).any(|j| j != i && prn[j] == q && locked(j));
        let p = match ambiguous[i] {
            false => p,
            // Keep the reading no other satellite already has; drop it when both are free.
            true => match (taken(p), taken(p ^ 1)) {
                (true, false) if p ^ 1 != 0 => p ^ 1,
                (false, true) => p,
                _ => continue,
            },
        };
        meas.push(Measurement { prn: p, range, rate });
    }
    Some((tow_ms, meas))
}

/// One sonde's 512-byte calibration, sent 16 bytes a frame (fragment index at 0x17, bytes at 0x18,
/// inside the CRC-checked configuration block).
struct Cal {
    bytes: [u8; 512],
    have: u32,
}

impl Default for Cal {
    fn default() -> Self {
        Self { bytes: [0; 512], have: 0 }
    }
}

impl Cal {
    fn add(&mut self, f: &[u8]) {
        if let (Some(&k), Some(frag)) = (f.get(0x17), f.get(0x18..0x28))
            && k < 32
        {
            self.bytes[16 * k as usize..][..16].copy_from_slice(frag);
            self.have |= 1 << k;
        }
    }

    /// The coefficients by index, once complete: from 0x40, 66 records of an index byte and an f32.
    fn coeffs(&self) -> Option<[f32; 256]> {
        (self.have == u32::MAX).then(|| {
            let mut c = [0f32; 256];
            for r in self.bytes[0x40..0x40 + 66 * 5].as_chunks::<5>().0 {
                c[r[0] as usize] = f32::from_le_bytes([r[1], r[2], r[3], r[4]]);
            }
            c
        })
    }
}

/// Temperature (°C), humidity (%) and pressure (hPa) from the PTU block's eight 24-bit channels:
/// each sensor channel against reference channels 3 and 6 or 7, `x = 1 / (c[k+7] - (ref1 - ch) /
/// (ref1 - ref))`, then the 5th-degree polynomial `c[k..k+6]` in `x` (temperature k = 30, humidity
/// 40 and 50 (the higher), pressure 10).
fn ptu(c: &[f32; 256], m: &[u8]) -> (Option<f64>, Option<f64>, Option<f64>) {
    let ch = |k: usize| le(m, 3 * k, 3).unwrap_or(0) as f64;
    let (ref1, ref3, ref4) = (ch(3), ch(6), ch(7));
    let value = |reading: f64, reference: f64, base: usize| {
        let span = ref1 - reference;
        let x = 1.0 / (c[base + 7] as f64 - (ref1 - reading) / span);
        let p = (0..6).rev().fold(0.0, |acc, k| acc * x + c[base + k] as f64);
        (span != 0.0 && p.is_finite()).then_some(p)
    };
    let t = value(ch(0), ref4, 30).filter(|t| (-120.0..80.0).contains(t));
    let rh = match (value(ch(1), ref3, 40), value(ch(2), ref3, 50)) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
    .filter(|h| (-20.0..150.0).contains(h))
    .map(|h| h.clamp(0.0, 100.0));
    let p = value(ch(5), ref4, 10).filter(|p| (0.0..1200.0).contains(p));
    (t, rh, p)
}

/// One RS92 receiver.
pub struct Rs92 {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after header byte 05).
    chips: Option<(bool, Vec<f32>)>,
    /// The GPS almanac the user downloaded, for positions.
    pub nav: Option<NavData>,
    /// Calibration per serial.
    cal: HashMap<String, Cal>,
}

impl Rs92 {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None, nav: None, cal: HashMap::new() }
    }

    /// A whole frame: decode it, collect its calibration fragment, and add the PTU once complete.
    fn frame(&mut self, f: &[u8], now: f64) -> Option<Telemetry> {
        let mut t = decode(f, self.nav.as_ref().map(|n| (n, now)))?;
        let cal = self.cal.entry(t.serial.clone()).or_default();
        cal.add(f);
        let m = f.get(0x2C..0x44).filter(|m| f[0x2A..0x2C] == [0x69, 0x0C] && crc16(m) as u64 == le(f, 0x44, 2).unwrap_or(0));
        if let (Some(c), Some(m)) = (cal.coeffs(), m) {
            (t.temperature_c, t.humidity_pct, t.pressure_hpa) = ptu(&c, m);
        }
        Some(t)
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
            // GPS time: Unix time from 1980-01-06 plus the 18 leap seconds since.
            let now = crate::imet4::system_clock() - 315_964_800.0 + 18.0;
            return self.frame(&f, now);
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
        seal(&mut f);
        f
    }

    /// Writes every block's header and CRC (after changing its data).
    pub fn seal(f: &mut [u8; FRAME_LEN]) {
        for (at, id, words) in [(0x06, 0x65, 0x10), (0x2A, 0x69, 0x0C), (0x46, 0x67, 0x3D), (0xC4, 0x68, 0x05)] {
            let end = at + 2 + 2 * words as usize;
            (f[at], f[at + 1]) = (id, words);
            let c = crc16(&f[at + 2..end]).to_le_bytes();
            f[end..end + 2].copy_from_slice(&c);
        }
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
    fn ptu_once_the_calibration_is_in() {
        // Coefficients: temperature -50 + 10x, humidity 55 and 60 (the higher wins), pressure 850,
        // each with c[k+7] = 1.5 so a reading halfway between its references gives x = 1.
        let mut table = [0u8; 512];
        let coef = [(30, -50.0f32), (31, 10.0), (37, 1.5), (40, 55.0), (47, 1.5), (50, 60.0), (57, 1.5), (10, 850.0), (17, 1.5)];
        for (r, (k, v)) in table[0x40..].as_chunks_mut::<5>().0.iter_mut().zip(coef) {
            r[0] = k;
            r[1..].copy_from_slice(&v.to_le_bytes());
        }
        let mut rs = Rs92::new(48_000.0);
        let with = |k: usize, ptu: &[u32; 8]| {
            let mut f = frame(k as u16, "M1234567", 0, 0);
            f[0x17] = k as u8;
            f[0x18..0x28].copy_from_slice(&table[16 * k..][..16]);
            for (i, v) in ptu.iter().enumerate() {
                f[0x2C + 3 * i..][..3].copy_from_slice(&v.to_le_bytes()[..3]);
            }
            seal(&mut f);
            f
        };
        // ref1 (channel 3) 1000, the other references (6, 7) 0, every sensor at 500.
        let ptu = [500, 500, 500, 1000, 0, 500, 0, 0];
        for k in 0..31 {
            let t = rs.frame(&with(k, &ptu), 0.0).unwrap();
            assert_eq!(t.temperature_c, None, "fragment {k}: not complete yet");
        }
        let t = rs.frame(&with(31, &ptu), 0.0).unwrap();
        assert_eq!((t.temperature_c, t.humidity_pct, t.pressure_hpa), (Some(-40.0), Some(60.0), Some(850.0)));
        // A PTU block with a bad CRC gives no readings, the rest of the frame stays.
        let mut bad = with(5, &ptu);
        bad[0x30] ^= 1;
        let t = rs.frame(&bad, 0.0).unwrap();
        assert_eq!((t.serial.as_str(), t.temperature_c), ("M1234567", None));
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
        let t = decode(&f, None).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("RS92", "M3524981", 1234));
        assert_eq!((t.lat, t.alt_m), (None, None), "no almanac, no position");
        // Frequency: 400 000 + 10 × 530 kHz.
        assert_eq!(400_000 + 10 * le(&f, 0x1A, 2).unwrap(), 405_300);
        let mut bad = f;
        bad[0x0D] ^= 1;
        assert!(decode(&bad, None).is_none(), "CRC gates the block");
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

#[cfg(test)]
mod position {
    use super::*;

    /// The worked example in rs1729/RS `rs92/rs92.txt` (serial K4953934, GPS time Saturday
    /// 12:12:51), as xng's test uses it. The almanac (USCG SEM, week 843 mod 1024, the ten
    /// satellites the frame uses) is about two weeks newer than the frame, so the fix is good to
    /// a few km. Only GPS week 840 (mod 1024) fits all ten satellites, and it puts the sonde 26 km
    /// up north of Essen, where the German weather service launched RS92s.
    pub(super) const FRAME: &str = "2a2a2a2a2a106510e81820204b34393533393334006100083d3d07b342bb3e9809d3bc3f754c963bebfb690cca2b0fd9670f00670f8c0f11a458111e8810da410d30430ddc84673db01c852167ab07298b3cb05a536e0fffcf4faf7f4f3fff8fcfffffffff7fe5918aef20e8110175879900d0e0e900061f8c048aa393009edea1fe2557dc0019549f04b5160d00ae998b00e12a4200370b8608cacc1900b3e08905bd60040126da9303e1d4b4006d04a00573469700d6a98b00699f120195828f046ed7680503030000000000000000b27dff0202000200f0be2a40a7cd69b9ed0668ec12182e8560ea6dd0733612a1";

    fn nav() -> NavData {
        NavData::from_sem(include_str!("../testdata/sem_week0843_rs92.txt")).unwrap()
    }

    /// GPS time a day after the frame (week 840 mod 1024), as a receiver's clock would give it.
    const NOW: f64 = 840.0 * 604_800.0 + 562_371.0 + 86_400.0;

    #[test]
    fn real_frame_position() {
        let f: Vec<u8> = (0..FRAME.len()).step_by(2).map(|i| u8::from_str_radix(&FRAME[i..i + 2], 16).unwrap()).collect();
        let (_, meas) = gps_raw(&f[0x48..]).unwrap();
        assert_eq!(meas.len(), 11);
        let t = decode(&f, Some((&nav(), NOW))).unwrap();
        assert_eq!((t.serial.as_str(), t.sats), ("K4953934", Some(10)), "PRN 10 has no almanac");
        let (lat, lon, alt) = (t.lat.unwrap(), t.lon.unwrap(), t.alt_m.unwrap());
        assert!((lat - 51.63).abs() < 0.1 && (lon - 7.10).abs() < 0.1 && (alt - 26_000.0).abs() < 4_000.0, "{lat} {lon} {alt}");
        assert!(t.speed_ms.unwrap() < 60.0, "{t:?}");
        // A broken GPS block: the serial still, no position.
        let mut bad = f.clone();
        bad[0x60] ^= 1;
        let t = decode(&bad, Some((&nav(), NOW))).unwrap();
        assert_eq!((t.serial.as_str(), t.lat), ("K4953934", None));
        // A clock a week off: the satellites are elsewhere, and the four-satellite fit that is
        // left is underground: no position.
        let t = decode(&f, Some((&nav(), NOW + 604_800.0))).unwrap();
        assert_eq!((t.serial.as_str(), t.lat), ("K4953934", None));
    }

    #[test]
    fn almanac_and_ephemeris_settings() {
        use sdr_plugin_api::RxChannelPlugin;
        let sem = include_str!("../testdata/sem_week0843_rs92.txt");
        let ok = serde_json::json!({ "freq_hz": 403e6, "gps_almanac": sem });
        assert!(crate::SondePlugin.create(ok, 48_000.0).is_ok());
        let bad = serde_json::json!({ "gps_almanac": "<html>not found</html>" });
        assert!(crate::SondePlugin.create(bad, 48_000.0).is_err());
        // Broadcast ephemerides beside it; an almanac is not a RINEX file.
        let o = gps::Orbit { prn: 3, toe: 216_000.0, toc: 216_000.0, sqrt_a: 5153.6, e: 0.01, i0: 0.96, healthy: true, ..Default::default() };
        let rinex = gps::tests::header(true) + &gps::tests::rinex_record(&o, true);
        let mut ch = crate::SondePlugin.create(serde_json::json!({ "gps_almanac": sem }), 48_000.0).unwrap();
        assert!(ch.set_settings(serde_json::json!({ "gps_rinex": rinex })).is_ok());
        assert!(ch.set_settings(serde_json::json!({ "gps_rinex": sem })).is_err());
    }

    #[test]
    fn negative_doppler_is_signed_24_bit() {
        let mut g = vec![0u8; 122];
        g[0x0E] = 0x0F; // slot 0 locked
        g[6] = 5; // PRN 5
        g[0x1A..0x1E].copy_from_slice(&(-1000i32 as u32).to_le_bytes());
        g[0x1E..0x21].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        let (_, m) = gps_raw(&g).unwrap();
        assert_eq!(m[0].prn, 5);
        assert!((m[0].range - 1000.0 * CHIP_M).abs() < 1e-9);
        let rate = m[0].rate.unwrap();
        assert!(rate > 0.0 && rate < 1.0, "{rate}");
        g[0x1E..0x21].copy_from_slice(&[0x55; 3]);
        assert_eq!(gps_raw(&g).unwrap().1[0].rate, None, "no Doppler");
    }
}
