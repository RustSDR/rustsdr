//! Meteomodem M10 and M20, from docs/specs/sonde.md §2-§3: 2-FSK at ~9616 (M10) / 9600 (M20)
//! chips/s, biphase-mark (a bit is 1 when its two chips differ), a 32-chip sync, then a frame of
//! L + 1 bytes (byte 0 = L) sent MSB first and closed by a 16-bit checksum. Byte 1 says which
//! layout: 0x9F/0x8F M10 (Trimble GPS), 0xAF M10 (Gtop GPS), 0x20 M20.
//!
//! Temperature, humidity, pressure and battery are ported from zilog80's rs1729/RS
//! `demod/mod/m10mod.c` (M10) and `demod/mod/mXXmod.c` (M20; its humidity formula credits DF9DQ)
//! (`get_Temp`, `get_Tntc2`, `get_RH`, `get_P`, `get_BatV`; GPL-3.0, © zilog80; see THIRD_PARTY.md).

use super::{GPS_LEAP_S, Slicer, Telemetry, be, gps_epoch_secs, le, stamp, steinhart, sync};

/// One slicer between the M10's 9614-9616 and the M20's 9600-9604 chips/s (zilog80's measured
/// rates): its clock loop absorbs the 0.1 % either way, as the test at both real rates shows.
pub const CHIP_RATE: f64 = 9608.0;
const SYNC: u64 = 0b1100_1100_1100_1100_1010_0110_0100_1100;
/// The longest frame (L = 0x76 with auxiliary data); shorter ones just read past their end.
const MAX_LEN: usize = 0x76 + 1;

/// The M10/M20 16-bit frame checksum (spec §2.3).
pub fn checksum(data: &[u8]) -> u16 {
    let mut s = 0u16;
    for &b in data {
        let b1 = b.rotate_right(1);
        let b2 = b1 ^ (b1 >> 2);
        let bit = |k: u16| ((s >> k) & 1) as u8;
        let t = (s as u8 & 0x3F) | (bit(0) ^ bit(2) ^ bit(4)) << 6 | (bit(1) ^ bit(3) ^ bit(5)) << 7;
        let u = (s >> 7) as u8;
        s = (s & 0xFF) << 8 | (b2 ^ t ^ (u ^ (u >> 2))) as u16;
    }
    s
}

fn i16_be(f: &[u8], off: usize) -> Option<f64> {
    Some(be(f, off, 2)? as u16 as i16 as f64)
}

fn i32_be(f: &[u8], off: usize) -> Option<f64> {
    Some(be(f, off, 4)? as u32 as i32 as f64)
}

/// A checksum-valid frame (L + 1 bytes or more) to telemetry; `None` for frames without a serial
/// or of another type (e.g. the 0x49 satellite-level frame).
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    let l = *f.first()? as usize;
    if !(0x40..MAX_LEN).contains(&l) || f.len() <= l || checksum(&f[..l - 1]) as u64 != be(f, l - 1, 2)? {
        return None;
    }
    match f[1] {
        0x9F | 0x8F => trimble(f),
        0xAF => gtop(f),
        0x20 => m20(f),
        _ => None,
    }
}

/// The M10 serial from bytes 5D-61 (spec §2.4).
fn m10_serial(f: &[u8]) -> Option<String> {
    let s = f.get(0x5D..0x62)?;
    let w = s[3] as u32 | (s[4] as u32) << 8;
    Some(format!("{:X}{:02}-{:X}-{}{:04}", s[2] >> 4, s[2] & 0xF, s[0] & 0xF, (w >> 13) & 7, w & 0x1FFF))
}

/// Fills speed and climb from east/north/up velocities.
fn velocity(t: &mut Telemetry, e: f64, n: f64, u: f64) {
    (t.speed_ms, t.climb_ms) = (Some(e.hypot(n)), Some(u));
}

/// M10 with the Trimble GPS (type 0x9F; 0x8F M2K2 alike).
fn trimble(f: &[u8]) -> Option<Telemetry> {
    let week = be(f, 0x20, 2)?;
    let week = if week < 1304 { week + 1024 } else { week };
    let mut t = Telemetry {
        model: "M10".into(),
        serial: m10_serial(f)?,
        frame: u32::try_from(week * 604_800 + be(f, 0x0A, 4)? / 1000).ok()?,
        ..Default::default()
    };
    // UTC = GPS time minus the leap seconds the sonde sends (the usual value if that is implausible).
    let leap = f.get(0x1F).map(|&l| l as i64).filter(|l| (10..=40).contains(l)).unwrap_or(GPS_LEAP_S);
    let secs = t.frame as i64 - leap;
    stamp(&mut t, secs, true);
    if f[2] == 0x20 {
        let deg = 360.0 / 4_294_967_296.0;
        (t.lat, t.lon) = (Some(i32_be(f, 0x0E)? * deg), Some(i32_be(f, 0x12)? * deg));
        t.alt_m = Some(i32_be(f, 0x16)? / 1000.0);
        velocity(&mut t, i16_be(f, 4)? * 0.005, i16_be(f, 6)? * 0.005, i16_be(f, 8)? * 0.005);
        t.sats = Some(f[0x1E]);
    }
    m10_ptu(f, &mut t);
    Some(t)
}

/// The Shibaura PB5-41E thermistor's Steinhart-Hart fit, and the M10 board's series and parallel
/// resistors for the three ranges.
const NTC: [f64; 4] = [1.07303516e-3, 2.41296733e-4, 2.26744154e-6, 6.52855181e-8];
const RS: [f64; 3] = [12.1e3, 36.5e3, 475.0e3];
const RP: [f64; 3] = [1e20, 330.0e3, 2000.0e3];

/// The main thermistor, °C, from a 12-bit ADC reading in range `sc` (0-2).
fn ntc(adc: u16, sc: usize) -> Option<f64> {
    let x = (4095.0 - adc as f64) / adc as f64;
    let r = RS.get(sc).map_or(-1.0, |rs| rs / (x - rs / RP[sc]));
    steinhart(r, NTC).filter(|t| (-120.0..60.0).contains(t))
}

/// M10 (Trimble): temperature, humidity (U.P.S.I. sensor against its 55 % reference count, with
/// zilog80's cold correction) and battery.
fn m10_ptu(f: &[u8], t: &mut Telemetry) {
    let u16le = |o| le(f, o, 2).map(|v| v as u16);
    t.temperature_c = u16le(0x3F).and_then(|a| ntc(a.wrapping_sub(0xA000), f[0x3E] as usize));
    if let (Some(rh), Some(r55), Some(tc)) = (le(f, 0x35, 3), le(f, 0x32, 3), t.temperature_c) {
        let mut h = (rh as f64 / r55 as f64 - 0.8955) / 0.002;
        if tc < 0.0 {
            h -= tc / 5.5;
        }
        if tc < -30.0 {
            h *= 1.0 + (-30.0 - tc) / 75.0;
        }
        t.humidity_pct = (r55 > 0).then_some(h.clamp(0.0, 100.0));
    }
    t.battery_v = u16le(0x45).filter(|&a| a > 0).map(|a| 2.709 * a as f64 * 2.5 / 1023.0);
}

/// M20: temperature, humidity (DF9DQ's formula with the humidity sensor's own thermistor),
/// pressure where fitted, and battery.
fn m20_ptu(f: &[u8], t: &mut Telemetry) {
    let Some(adc) = le(f, 0x04, 2) else { return };
    // The range sits in the top bits: 0-4095, 4096-8191, 8192-12287.
    let sc = (adc as usize / 4096).min(2);
    t.temperature_c = ntc(adc as u16 - 4096 * sc as u16, sc);
    let (Some(hum), Some(cal), Some(a2)) = (le(f, 0x02, 2), le(f, 0x2F, 2), le(f, 0x06, 2).filter(|a| (1..4095).contains(a))) else {
        return;
    };
    let tu = 1.0 / (1.0 / 298.15 + (22.1e3 * a2 as f64 / (4095.0 - a2 as f64) / 2.2e3).ln() / 3650.0) - 273.15;
    let x = 4.16e9 / ((hum as f64 + 80_000.0) * 6.4e8 / (cal as f64 + 80_000.0) * (1.0 - 5.8e-4 * (tu - 25.0)));
    let h = 10.087 * x * x * x - 211.62 * x * x + 1388.2 * x - 2797.0;
    t.humidity_pct = (hum < 48_000 && h > -20.0 && h < 120.0).then_some(h.clamp(0.0, 100.0));
    // Firmware 7 and later send a third pressure byte at 0x16.
    let low = if f.get(0x43).is_some_and(|&v| v >= 7) { f[0x16] as u64 } else { 0 };
    let p = (le(f, 0x24, 2).unwrap_or(0) << 8 | low) as f64 / 4096.0;
    t.pressure_hpa = (p > 0.0 && p <= 2560.0).then_some(p);
    t.battery_v = f.get(0x26).filter(|&&v| v > 0).map(|&v| v as f64 * 3.3 / 255.0);
}

/// M10 with the Gtop GPS (type 0xAF).
fn gtop(f: &[u8]) -> Option<Telemetry> {
    let (hms, dmy) = (be(f, 0x15, 3)? as i64, be(f, 0x18, 3)? as i64);
    let frame = gps_epoch_secs(2000 + dmy % 100, dmy / 100 % 100, dmy / 10_000, hms / 10_000, hms / 100 % 100, hms % 100)?;
    let alt = (be(f, 0x0C, 3)? as i32) << 8 >> 8; // signed 24-bit
    let mut t = Telemetry {
        model: "M10".into(),
        serial: m10_serial(f)?,
        frame,
        lat: Some(i32_be(f, 0x04)? * 1e-6),
        lon: Some(i32_be(f, 0x08)? * 1e-6),
        alt_m: Some(alt as f64 * 0.01),
        ..Default::default()
    };
    stamp(&mut t, frame as i64, true); // the Gtop GPS sends UTC
    velocity(&mut t, i16_be(f, 0x0F)? * 0.01, i16_be(f, 0x11)? * 0.01, i16_be(f, 0x13)? * 0.01);
    Some(t)
}

/// The M20 serial from the u24 LE at 12 (spec §3.2); `None` while it is 0.
fn m20_serial(n: u32) -> Option<String> {
    let ym = n & 0x7F;
    (n != 0).then(|| {
        format!("{}{:02}-{}-{}{:04}", ym / 12, ym % 12 + 1, ((n >> 7) & 7) + 1, (n >> 23) & 1, (n >> 10) & 0x1FFF)
    })
}

fn m20(f: &[u8]) -> Option<Telemetry> {
    let n = super::le(f, 0x12, 3)? as u32;
    let mut t = Telemetry {
        model: "M20".into(),
        serial: m20_serial(n)?,
        frame: u32::try_from(be(f, 0x1A, 2)? * 604_800 + be(f, 0x0F, 3)?).ok()?,
        lat: Some(i32_be(f, 0x1C)? * 1e-6),
        lon: Some(i32_be(f, 0x20)? * 1e-6),
        alt_m: Some(be(f, 0x08, 3)? as f64 * 0.01),
        ..Default::default()
    };
    velocity(&mut t, i16_be(f, 0x0B)? * 0.01, i16_be(f, 0x0D)? * 0.01, i16_be(f, 0x18)? * 0.01);
    let secs = t.frame as i64 - GPS_LEAP_S;
    stamp(&mut t, secs, true);
    m20_ptu(f, &mut t);
    Some(t)
}

/// One M10/M20 receiver: chip slicer, sync, biphase-mark bits to bytes.
pub struct M10 {
    slicer: Slicer,
    window: u64,
    /// When armed: the hard chips after the sync.
    chips: Option<Vec<bool>>,
}

impl M10 {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)? > 0.0;
        self.window = (self.window << 1) | c as u64;
        if let Some(chips) = &mut self.chips {
            chips.push(c);
            if chips.len() < 16 * MAX_LEN {
                return None;
            }
            let chips = self.chips.take()?;
            // Biphase-mark is the same in either polarity: 1 when a bit's two chips differ.
            let bits: Vec<bool> = chips.chunks(2).map(|p| p[0] != p[1]).collect();
            let bytes: Vec<u8> = bits.chunks(8).map(|b| b.iter().fold(0, |a, &x| a << 1 | x as u8)).collect();
            return decode(&bytes);
        }
        if sync(self.window, SYNC, 32, 2).is_some() {
            self.chips = Some(Vec::with_capacity(16 * MAX_LEN));
        }
        None
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    fn put(f: &mut [u8], off: usize, v: i64, n: usize) {
        for k in 0..n {
            f[off + k] = (v >> (8 * (n - 1 - k))) as u8;
        }
    }

    /// Writes the checksum over bytes 0..L-1 into the frame's last two bytes (L = len - 1).
    pub fn seal(f: &mut [u8]) {
        let l = f.len() - 1;
        let c = checksum(&f[..l - 1]);
        f[l - 1..].copy_from_slice(&c.to_be_bytes());
    }

    /// An M10 (Trimble, type 0x9F) frame: GPS `week` and time of week `tow_ms`, serial bytes s0..s4
    /// (bytes 5D-61) and frame counter. GPS - UTC is taken as 18 s.
    pub fn m10_frame(fix: &Fix, week: u16, tow_ms: u32, serial: [u8; 5], counter: u8) -> Vec<u8> {
        let mut f = vec![0u8; 0x65];
        (f[0], f[1], f[2]) = (0x64, 0x9F, 0x20);
        for (k, v) in fix.vel.iter().enumerate() {
            put(&mut f, 4 + 2 * k, (v / 0.005).round() as i64, 2);
        }
        put(&mut f, 0x0A, tow_ms as i64, 4);
        let deg = 4_294_967_296.0 / 360.0;
        put(&mut f, 0x0E, (fix.lat * deg).round() as i64, 4);
        put(&mut f, 0x12, (fix.lon * deg).round() as i64, 4);
        put(&mut f, 0x16, (fix.alt * 1000.0).round() as i64, 4);
        (f[0x1E], f[0x1F]) = (fix.sats, 18);
        put(&mut f, 0x20, week as i64, 2);
        f[0x5D..0x62].copy_from_slice(&serial);
        f[0x62] = counter;
        seal(&mut f);
        f
    }

    /// An M20 frame (firmware 6, with its block check): GPS `week`, time of week `tow` (s), the
    /// serial word `n` and frame counter.
    pub fn m20_frame(fix: &Fix, week: u16, tow: u32, n: u32, counter: u8) -> Vec<u8> {
        let mut f = vec![0u8; 0x46];
        (f[0], f[1]) = (0x45, 0x20);
        put(&mut f, 0x08, (fix.alt * 100.0).round() as i64, 3);
        put(&mut f, 0x0B, (fix.vel[0] * 100.0).round() as i64, 2);
        put(&mut f, 0x0D, (fix.vel[1] * 100.0).round() as i64, 2);
        put(&mut f, 0x0F, tow as i64, 3);
        f[0x12..0x15].copy_from_slice(&n.to_le_bytes()[..3]);
        f[0x15] = counter;
        put(&mut f, 0x18, (fix.vel[2] * 100.0).round() as i64, 2);
        put(&mut f, 0x1A, week as i64, 2);
        put(&mut f, 0x1C, (fix.lat * 1e6).round() as i64, 4);
        put(&mut f, 0x20, (fix.lon * 1e6).round() as i64, 4);
        f[0x43] = 6;
        let mut bc = vec![0x16];
        bc.extend_from_slice(&f[0x02..0x16]);
        put(&mut f, 0x16, checksum(&bc) as i64, 2);
        seal(&mut f);
        f
    }

    /// On-air chips of a frame: a run of zero bits, the sync, then the bytes MSB first in
    /// biphase-mark (a level change at every bit start, and mid-bit for a 1).
    pub fn chips(frame: &[u8]) -> Vec<bool> {
        let mut c: Vec<bool> = (0..32).map(|k| k % 4 < 2).collect(); // zeros: 11 00 11 00 …
        c.extend((0..32).map(|k| (SYNC >> (31 - k)) & 1 == 1));
        let mut lvl = false; // the sync ends low
        for k in 0..frame.len() * 8 {
            let bit = (frame[k / 8] >> (7 - k % 8)) & 1 == 1;
            lvl = !lvl;
            c.push(lvl);
            lvl ^= bit;
            c.push(lvl);
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect()
    }

    fn fix() -> Fix {
        Fix { lat: 55.6761, lon: 12.5683, alt: 1234.567, vel: [3.21, -7.65, 5.12], time: [2026, 12, 15, 11, 30, 42], sats: 9 }
    }

    #[test]
    fn checksum_check_values() {
        assert_eq!(checksum(&[0]), 0);
        assert_eq!(checksum(&[1, 2, 3, 4, 5, 6, 7, 8, 9]), 0xC454);
    }

    #[test]
    fn m10_worked_example() {
        let mut spec = hex("64 9F 20 00 02 82 FA 06 04 00 0C C5 59 20 27 97 86 52 08 EF FD 3C 00 12 D6 87 00 00 00 00 09 12 09 91");
        spec.resize(0x50, 0);
        spec.extend(hex("00 00 00 00 00 00 00 00 00 00 00 00 00 02 00 93 F2 27 2A E2 B9"));
        let f = m10_frame(&fix(), 2449, 214_260_000, [0x02, 0x00, 0x93, 0xF2, 0x27], 0x2A);
        assert_eq!(f, spec);
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame, t.sats), ("M10", "903-2-12034", 1_481_369_460, Some(9)));
        assert_eq!((&t.extra["date_utc"], &t.extra["time_utc"]), (&"2026-12-15".into(), &"11:30:42".into()), "GPS minus the sent 18 s");
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-6 && (t.lon.unwrap() - 12.5683).abs() < 1e-6);
        assert!((t.alt_m.unwrap() - 1234.567).abs() < 1e-9);
        assert!((t.speed_ms.unwrap() - 8.296).abs() < 1e-3 && (t.climb_ms.unwrap() - 5.12).abs() < 1e-9);
        // Any changed byte fails the checksum.
        for k in 0..f.len() {
            let mut bad = f.clone();
            bad[k] ^= 0x10;
            assert!(decode(&bad).is_none(), "byte {k}");
        }
    }

    #[test]
    fn m20_worked_example() {
        let mut spec = hex("45 20 00 00 00 00 00 00 01 E2 40 01 41 FD 03 03 44 F4 D4 64 85 2A 74 2C 02 00 09 91 03 51 8C C4 00 BF C6 EC");
        spec.resize(0x43, 0);
        spec.extend(hex("06 E2 8F"));
        let mut fx = fix();
        fx.alt = 1234.56;
        let f = m20_frame(&fx, 2449, 214_260, 0x8564D4, 0x2A);
        assert_eq!(f, spec);
        let mut bc = vec![0x16];
        bc.extend_from_slice(&f[2..0x16]);
        assert_eq!(checksum(&bc), 0x742C);
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("M20", "701-2-10345", 1_481_369_460));
        assert_eq!(t.extra["time_utc"], "11:30:42");
        assert!((t.alt_m.unwrap() - 1234.56).abs() < 1e-9 && (t.lat.unwrap() - 55.6761).abs() < 1e-9);
        assert!((t.speed_ms.unwrap() - 8.296).abs() < 1e-3 && (t.climb_ms.unwrap() - 5.12).abs() < 1e-9);
        assert_eq!(t.pressure_hpa, None);
        assert_eq!(m20_serial(0), None, "no serial yet");
    }

    /// A 15 kΩ thermistor is 0 °C; humidity 50 % of the 55 % reference count (scaled); 3.97 V.
    #[test]
    fn m10_ptu() {
        let mut f = m10_frame(&fix(), 2449, 214_260_000, [0x02, 0x00, 0x93, 0xF2, 0x27], 0x2A);
        f[0x32..0x35].copy_from_slice(&1_000_000u32.to_le_bytes()[..3]);
        f[0x35..0x38].copy_from_slice(&995_500u32.to_le_bytes()[..3]);
        (f[0x3E], f[0x3F], f[0x40]) = (0, (2267 + 0xA000u16) as u8, ((2267 + 0xA000u16) >> 8) as u8);
        f[0x45..0x47].copy_from_slice(&600u16.to_le_bytes());
        seal(&mut f);
        let t = decode(&f).unwrap();
        assert!(t.temperature_c.unwrap().abs() < 0.1, "{t:?}");
        assert!((t.humidity_pct.unwrap() - 50.0).abs() < 0.5, "{t:?}");
        assert!((t.battery_v.unwrap() - 3.972).abs() < 0.01, "{t:?}");
        assert_eq!(t.pressure_hpa, None);
    }

    /// The M20: 0 °C in range 1, humidity with its sensor at 25 °C, 1013.25 hPa, 2.59 V.
    #[test]
    fn m20_ptu() {
        let mut f = m20_frame(&fix(), 2449, 214_260, 0x8564D4, 0x2A);
        f[0x02..0x04].copy_from_slice(&43_223u16.to_le_bytes());
        f[0x04..0x06].copy_from_slice(&(4096 + 1156u16).to_le_bytes());
        f[0x06..0x08].copy_from_slice(&371u16.to_le_bytes());
        f[0x24..0x26].copy_from_slice(&16_212u16.to_le_bytes());
        f[0x26] = 0xC8;
        seal(&mut f);
        let t = decode(&f).unwrap();
        assert!(t.temperature_c.unwrap().abs() < 0.1, "{t:?}");
        assert!((t.humidity_pct.unwrap() - 50.0).abs() < 1.0, "{t:?}");
        assert_eq!(t.pressure_hpa, Some(1013.25));
        assert!((t.battery_v.unwrap() - 2.588).abs() < 0.001);
    }

    #[test]
    fn gtop_layout() {
        let mut f = vec![0u8; 0x65];
        (f[0], f[1]) = (0x64, 0xAF);
        f[4..8].copy_from_slice(&55_676_100i32.to_be_bytes());
        f[8..12].copy_from_slice(&12_568_300i32.to_be_bytes());
        f[0x0C..0x0F].copy_from_slice(&(-1234i32).to_be_bytes()[1..]);
        f[0x13..0x15].copy_from_slice(&512i16.to_be_bytes());
        f[0x15..0x18].copy_from_slice(&113_042u32.to_be_bytes()[1..]);
        f[0x18..0x1B].copy_from_slice(&151_226u32.to_be_bytes()[1..]);
        f[0x5D..0x62].copy_from_slice(&[0x02, 0x00, 0x93, 0xF2, 0x27]);
        let c = checksum(&f[..0x63]);
        f[0x63..].copy_from_slice(&c.to_be_bytes());
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.frame), ("M10", 1_481_369_442));
        assert_eq!((&t.extra["date_utc"], &t.extra["time_utc"]), (&"2026-12-15".into(), &"11:30:42".into()), "Gtop sends UTC");
        assert!((t.alt_m.unwrap() + 12.34).abs() < 1e-9 && (t.climb_ms.unwrap() - 5.12).abs() < 1e-9);
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-9 && (t.lon.unwrap() - 12.5683).abs() < 1e-9);
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        // Each at its real rate (zilog80: M10 9614-9616, M20 9600-9604 chips/s), two frames each:
        // a new M10/M20 serial is reported from its second frame (track.rs).
        let mut fx = fix();
        fx.alt = 1234.56;
        let mut freq = Vec::new();
        for k in 0..2u32 {
            let mut m10 = chips(&m10_frame(&fix(), 2449, 214_260_000 + 1000 * k, [0x02, 0x00, 0x93, 0xF2, 0x27], 0x2A + k as u8));
            m10.extend(vec![false; 400]); // the receiver reads up to the longest frame
            freq.extend(crate::synth::gfsk_freq_at(&m10, 9616.0, rate, 5_800.0));
            freq.extend(vec![0.0; 4800]); // a pause between frames
        }
        for k in 0..2u32 {
            let mut m20 = chips(&m20_frame(&fx, 2449, 214_261 + k, 0x8564D4, 0x2B + k as u8));
            m20.extend(vec![false; 400]);
            freq.extend(crate::synth::gfsk_freq_at(&m20, 9600.0, rate, 5_800.0));
            freq.extend(vec![0.0; 4800]);
        }
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, -1_500.0), rate, serde_json::Value::Null);
        let models: Vec<&str> = got.iter().map(|t| t.model.as_str()).collect();
        assert_eq!(models, ["M10", "M20"], "{got:?}");
        assert_eq!(got[1].frame, 1_481_369_462);
        assert!((got[0].lat.unwrap() - 55.6761).abs() < 1e-6);
    }
}
