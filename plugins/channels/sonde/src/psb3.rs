//! PS-B3 (India): 2-FSK at 768 chips/s Manchester (384 bit/s, 5 kHz deviation), sent without a
//! break: sync F9 A4 2B B1, then 44 bytes, MSB first, so one frame a second. Frame number (u16
//! big-endian) at 0, temperature ADC at 4, a CRC-16 (0x8005, seed 0) at 6 big-endian over bytes
//! 0–34 with its own two bytes zeroed, humidity ADC at 8, then BCD: speed (knots) at 10, course at
//! 13 (its high nibble the month), UTC hour, minute, second at 19–21, latitude DD MM.MMMM at 22,
//! longitude DDD MM.MMMM at 26 (the last nibble flags the hemispheres), satellites at 31, height
//! above sea level at 32. Bytes 35–43 are parity of an unknown code.
//!
//! Ported from einergehtnochrein's ra-firmware `src/vikram/psb3*` (BSD-3-Clause, © einergehtnochrein):
//! the frame layout, BCD scales, CRC and the temperature (NTC) and humidity (HIH-4021) formulas,
//! whose coefficients that source guessed from flights; see THIRD_PARTY.md.

use super::{Slicer, Telemetry, be, stamp, sync};

pub const CHIP_RATE: f64 = 768.0;
const LEN: usize = 44;

/// `n` bits of `v`, MSB first, as Manchester chips (1 -> 01), oldest in the high bits.
const fn manchester(v: u64, n: u32) -> u64 {
    let mut w = 0u64;
    let mut k = n;
    while k > 0 {
        k -= 1;
        w = w << 2 | if v >> k & 1 == 1 { 0b01 } else { 0b10 };
    }
    w
}

const SYNC: u64 = manchester(0xF9A4_2BB1, 32);

fn bcd(b: u8) -> f64 {
    ((b >> 4) * 10 + (b & 15)) as f64
}

/// The CRC: the field at 6–7 zeroed, over bytes 0–34. ra-firmware's header says LSB first but its
/// code runs the CRC unit MSB first; the code is what decoded real sondes, so MSB first.
fn crc(f: &[u8]) -> u16 {
    let mut g = [0u8; 35];
    g.copy_from_slice(&f[..35]);
    g[6..8].fill(0);
    sdr_dsp::crc::crc16(&g, 0x8005, 0)
}

/// A frame (after the sync) to telemetry, if its CRC holds.
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    if f.len() < LEN || be(f, 6, 2)? as u16 != crc(f) {
        return None;
    }
    let flags = f[30] & 15;
    let sign = |bit: u8| if flags & bit != 0 { -1.0 } else { 1.0 };
    let lat = sign(8) * (bcd(f[22]) + (bcd(f[23]) + 0.01 * bcd(f[24]) + 1e-4 * bcd(f[25])) / 60.0);
    let lon = sign(4)
        * (10.0 * bcd(f[26]) + (f[27] >> 4) as f64 + (10.0 * (f[27] & 15) as f64 + 0.1 * bcd(f[28]) + 1e-3 * bcd(f[29]) + 1e-4 * (f[30] >> 4) as f64) / 60.0);
    let knots = 10.0 * bcd(f[10]) + 0.1 * bcd(f[11]) + 0.01 * (f[12] >> 4) as f64;
    // NTC behind a 56.2 kΩ bias on a 16-bit ADC; B and R25 are ra-firmware's guesses.
    let raw_t = be(f, 4, 2)? as f64;
    let r = raw_t / (65_536.0 - raw_t) * 56.2e3;
    let temp = 1.0 / (1.0 / 298.15 + (r / 1000.0).ln() / 2800.0) - 273.15;
    // HIH-4021 at 5 V behind a 15/62.5 divider on a 1.25 V ADC, then its temperature correction.
    let v = be(f, 8, 2)? as f64 / 65_536.0 * 1.25 * 62.5 / 15.0;
    let rh = (v / 5.0 - 0.16) / 0.0062 / (1.0546 - 0.00216 * temp);
    let mut t = Telemetry {
        model: "PS-B3".into(),
        // shortcut: no serial is known in the frame, so every PS-B3 is one sonde; read one once a
        // recording or a source shows it.
        serial: "unknown".into(),
        frame: be(f, 0, 2)? as u32,
        lat: Some(lat),
        lon: Some(lon),
        alt_m: Some(1000.0 * bcd(f[32]) + 10.0 * bcd(f[33]) + 0.1 * bcd(f[34])),
        speed_ms: Some(knots * 0.514_444),
        sats: Some(bcd(f[31]) as u8),
        temperature_c: temp.is_finite().then_some(temp).filter(|t| (-100.0..=60.0).contains(t)),
        humidity_pct: rh.is_finite().then(|| rh.clamp(0.0, 100.0)),
        ..Default::default()
    };
    // shortcut: the date bytes (day 16, year 18, month in 13's high nibble) are not decoded, their
    // coding is unsure; add the date once a recording shows it.
    stamp(&mut t, (bcd(f[19]) * 3600.0 + bcd(f[20]) * 60.0 + bcd(f[21])) as i64, false);
    Some(t)
}

/// One PS-B3 receiver.
pub struct Psb3 {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after the sync).
    chips: Option<(bool, Vec<f32>)>,
}

impl Psb3 {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)?;
        self.window = (self.window << 1) | (c > 0.0) as u64;
        if let Some((inv, chips)) = &mut self.chips {
            chips.push(if *inv { -c } else { c });
            if chips.len() < 16 * LEN {
                return None;
            }
            let (_, chips) = self.chips.take()?;
            // A bit is 1 when its second chip is the higher.
            let f: Vec<u8> = chips.chunks(16).map(|c| c.chunks(2).fold(0, |a, p| a << 1 | (p[1] > p[0]) as u8)).collect();
            return decode(&f);
        }
        if let Some(inv) = sync(self.window, SYNC, 64, 3) {
            self.chips = Some((inv, Vec::with_capacity(16 * LEN)));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    fn to_bcd(n: u32) -> u8 {
        (n / 10 * 16 + n % 10) as u8
    }

    /// A frame at `fix` (northern and eastern hemisphere) with raw ADC counts for temperature and
    /// humidity; the parity bytes stay zero.
    pub fn frame(n: u16, fix: &Fix, knots: f64, raw_t: u16, raw_rh: u16) -> [u8; LEN] {
        let mut f = [0u8; LEN];
        f[0..2].copy_from_slice(&n.to_be_bytes());
        f[4..6].copy_from_slice(&raw_t.to_be_bytes());
        f[8..10].copy_from_slice(&raw_rh.to_be_bytes());
        let k = (knots * 100.0).round() as u32;
        (f[10], f[11], f[12]) = (to_bcd(k / 1000), to_bcd(k / 10 % 100), to_bcd(k % 10 * 10));
        (f[19], f[20], f[21]) = (to_bcd(fix.time[3]), to_bcd(fix.time[4]), to_bcd(fix.time[5]));
        // Latitude DD MM.MMMM, longitude DDD MM.MMMM, both in 1e-4 minutes.
        let lat = (fix.lat.fract() * 60.0 * 1e4).round() as u32;
        (f[22], f[23], f[24], f[25]) = (to_bcd(fix.lat as u32), to_bcd(lat / 10_000), to_bcd(lat / 100 % 100), to_bcd(lat % 100));
        let (deg, min) = (fix.lon as u32, (fix.lon.fract() * 60.0 * 1e4).round() as u32);
        (f[26], f[27]) = (to_bcd(deg / 10), ((deg % 10) << 4 | (min / 100_000)) as u8);
        (f[28], f[29], f[30]) = (to_bcd(min / 1000 % 100), to_bcd(min / 10 % 100), ((min % 10) << 4) as u8);
        f[31] = to_bcd(fix.sats as u32);
        let a = (fix.alt * 10.0).round() as u32;
        (f[32], f[33], f[34]) = (to_bcd(a / 10_000), to_bcd(a / 100 % 100), to_bcd(a % 100));
        let c = crc(&f);
        f[6..8].copy_from_slice(&c.to_be_bytes());
        f
    }

    /// On-air chips: sync and frame in Manchester (1 -> 01), MSB first.
    pub fn chips(f: &[u8]) -> Vec<bool> {
        [0xF9, 0xA4, 0x2B, 0xB1].iter().chain(f).flat_map(|&b| (0..8).rev().flat_map(move |k| [b >> k & 1 == 0, b >> k & 1 == 1])).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    fn fix(sec: u32) -> Fix {
        Fix { lat: 13.0827, lon: 80.2707, alt: 8_765.4, vel: [0.0; 3], time: [2026, 12, 15, 11, 30, sec], sats: 9 }
    }

    #[test]
    fn sync_is_the_manchester_of_its_bytes() {
        let w = chips(&[])[..64].iter().fold(0u64, |a, &c| a << 1 | c as u64);
        assert_eq!(w, SYNC);
    }

    #[test]
    fn frame_round_trip_and_crc() {
        // About 25 °C (R = R25 = 1 kΩ) and 50 % (HIH-4021 at 2.35 V, uncorrected).
        let raw_t = (65_536.0 * 1000.0 / 57_200.0f64).round() as u16;
        let raw_rh = (2.35 / 1.25 / (62.5 / 15.0) * 65_536.0f64).round() as u16;
        let f = frame(1234, &fix(42), 23.45, raw_t, raw_rh);
        let t = decode(&f).unwrap();
        assert_eq!((t.model.as_str(), t.frame, t.sats), ("PS-B3", 1234, Some(9)));
        assert_eq!(t.extra["time_utc"], "11:30:42");
        assert!((t.lat.unwrap() - 13.0827).abs() < 1e-5 && (t.lon.unwrap() - 80.2707).abs() < 1e-5, "{t:?}");
        assert!((t.alt_m.unwrap() - 8_765.4).abs() < 1e-6 && (t.speed_ms.unwrap() - 23.45 * 0.514_444).abs() < 1e-6);
        assert!((t.temperature_c.unwrap() - 25.0).abs() < 0.05, "{t:?}");
        assert!((t.humidity_pct.unwrap() - 50.0 / (1.0546 - 0.054)).abs() < 0.1, "{t:?}");
        let mut bad = f;
        bad[25] ^= 1;
        assert!(decode(&bad).is_none(), "the CRC gates the frame");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let air: Vec<bool> = (0..3).flat_map(|k| chips(&frame(100 + k, &fix(40 + k as u32), 10.0, 1146, 30_000))).collect();
        let freq = crate::synth::gfsk_freq_at(&air, CHIP_RATE, rate, 5_000.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 900.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "PS-B3"), "no other type: {got:?}");
        assert!(got.len() >= 2 && got.last().is_some_and(|t| t.frame == 102 && t.alt_m == Some(8_765.4)), "{got:?}");
    }
}
