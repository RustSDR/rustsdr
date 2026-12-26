//! Meisei iMS-100 and RS-11G: GFSK at 2400 chips/s, two chips a bit read as Manchester (chips
//! 01 make a one) and then differentially (each bit XOR the next), 1200 bit/s. A 600-bit frame every half
//! second: two subframes, each a 24-bit header and six 46-bit BCH(63,51) codewords shortened to 46
//! bits, each carrying two 16-bit values with a parity bit. Even frames carry the GPS fix, every
//! frame the PTU counts and one float of a 64-float calibration table (serial, thermistor table,
//! humidity polynomial).
//!
//! Ported from dbdexter-dev's sondedump `sonde/ims100/` (MIT, © dbdexter-dev) and zilog80's
//! rs1729/RS `demod/mod/meisei100mod.c` (GPL-3.0, © zilog80; the BCH generator, the field notes and
//! the temperature and humidity from the calibration table); see THIRD_PARTY.md.

use super::{Slicer, Telemetry, days, stamp, sync};

pub const CHIP_RATE: f64 = 2400.0;
const SYNC: u64 = 0xAAA5_6A65_9A99;
/// Frame bits (the receiver reads one more for the differential decoding of the last).
const BITS: usize = 600;
/// x^12 + x^10 + x^8 + x^5 + x^4 + x^3 + 1, the first bit sent as the highest power.
const GEN: u64 = 0x1539;

/// The remainder of a 46-bit word by the generator: zero for a codeword.
fn rem(mut w: u64) -> u64 {
    for k in (12..46).rev() {
        if w >> k & 1 == 1 {
            w ^= GEN << (k - 12);
        }
    }
    w
}

/// Corrects up to two wrong bits of a codeword; `None` beyond that.
fn bch(w: u64) -> Option<u64> {
    let s = rem(w);
    if s == 0 {
        return Some(w);
    }
    let one = |i: usize| rem(1 << i);
    for i in 0..46 {
        if one(i) == s {
            return Some(w ^ 1 << i);
        }
        for j in i + 1..46 {
            if one(i) ^ one(j) == s {
                return Some(w ^ 1 << i ^ 1 << j);
            }
        }
    }
    None
}

/// The two 16-bit values of a corrected codeword, each `None` if its parity bit (1 when the
/// value has an even number of ones) disagrees.
fn values(w: u64) -> [Option<u16>; 2] {
    [(30, 29), (13, 12)].map(|(v, p)| {
        let x = (w >> v) as u16;
        (x.count_ones().is_multiple_of(2) as u64 == w >> p & 1).then_some(x)
    })
}

/// The 24 values of a frame's bits (after the differential decoding), `None` where unreadable.
fn frame_values(bits: &[bool]) -> [Option<u16>; 24] {
    let mut out = [None; 24];
    for (k, o) in out.chunks_mut(2).enumerate() {
        let at = 300 * (k / 6) + 24 + 46 * (k % 6);
        let w = bits[at..at + 46].iter().fold(0u64, |a, &b| a << 1 | b as u64);
        if let Some(w) = bch(w) {
            o.copy_from_slice(&values(w));
        }
    }
    out
}

/// The calibration table, one float per frame (index = frame counter mod 64).
type Cal = [Option<f32>; 64];

/// Air temperature from the thermistor count and the table: resistance from the count against the
/// reference through the table's polynomial at `poly`, then log-linear interpolation between the
/// `n` resistances from `r0` and their temperatures from 17.
fn temperature(cal: &Cal, t_raw: u16, f_ref: u16, poly: usize, r0: usize, n: usize) -> Option<f64> {
    let c = |k: usize| cal[k].map(|v| v as f64);
    let f = 4.0 * t_raw as f64 / f_ref as f64;
    if f <= 1.0 {
        return None;
    }
    let x = 1.0 / (f - 1.0);
    let r = c(poly)? + c(poly + 1)? * x + c(poly + 2)? * x * x - c(poly + 3)?;
    let (rs, ts): (Vec<f64>, Vec<f64>) = (0..n).map(|k| Some((c(r0 + k)?, c(17 + k)?))).collect::<Option<Vec<_>>>()?.into_iter().unzip();
    let t = if r <= rs[0] {
        ts[0]
    } else if r >= rs[n - 1] {
        ts[n - 1]
    } else {
        let j = rs.iter().position(|&v| r < v)?;
        let a = (r.ln() - rs[j - 1].ln()) / (rs[j].ln() - rs[j - 1].ln());
        ts[j - 1] - a * (ts[j - 1] - ts[j])
    };
    (-100.0..60.0).contains(&t).then_some(t)
}

/// Relative humidity from the sensor count: the table's cubic at 49.
fn humidity(cal: &Cal, u_raw: u16, f_ref: u16) -> Option<f64> {
    let f = 4.0 * u_raw as f64 / f_ref as f64;
    let c = |k: usize| cal[k].map(|v| v as f64);
    Some((c(49)? + c(50)? * f + c(51)? * f * f + c(52)? * f * f * f).clamp(0.0, 100.0))
}

/// An RS-11G calibration float (Microsoft binary format, little-endian bytes).
fn mbf(b: [u8; 4]) -> f32 {
    f32::from_bits((b[2] as u32 >> 7) << 31 | ((b[3] as u32).wrapping_sub(2) & 0xFF) << 23 | (b[2] as u32 & 0x7F) << 16 | (b[1] as u32) << 8 | b[0] as u32)
}

/// An NMEA-style coordinate (DDDMM.MMMM × 1e4) in degrees.
fn nmea(v: i32) -> f64 {
    let v = v as f64;
    (v / 1e6).trunc() + (v % 1e6) / 1e4 / 60.0
}

/// One Meisei receiver.
pub struct Meisei {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after the sync).
    chips: Option<(bool, Vec<f32>)>,
    cal: Cal,
    /// The thermistor reference count.
    f_ref: Option<u16>,
    /// RS-11G: the time of day (s) its odd frame sent, with that frame's number.
    tod: Option<(u16, f64)>,
}

/// The year ending in `digit` at or before `now_year` (the iMS-100 sends only the last digit).
fn year_of(digit: i64, now_year: i64) -> i64 {
    now_year - (now_year - digit).rem_euclid(10)
}

/// Seconds since the GPS epoch of a UTC date and second of the day, if the date is a real one.
fn epoch_secs(y: i64, mo: i64, d: i64, sod: i64) -> Option<i64> {
    ((1..=12).contains(&mo) && (1..=31).contains(&d) && (0..86_400).contains(&sod)).then(|| (days(y, mo, d) - days(1980, 1, 6)) * 86_400 + sod)
}

/// Hour and minute bytes (value 11) and milliseconds into the minute as a second of the day.
fn second_of_day(hm: u16, ms: u16) -> Option<f64> {
    let (h, m) = ((hm >> 8) as f64, (hm & 0xFF) as f64);
    (h < 24.0 && m < 60.0 && ms < 60_000).then(|| h * 3600.0 + m * 60.0 + ms as f64 / 1000.0)
}

impl Meisei {
    pub fn new(rate: f64) -> Self {
        Self { slicer: Slicer::new(CHIP_RATE, rate), window: 0, chips: None, cal: [None; 64], f_ref: None, tod: None }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)?;
        self.window = (self.window << 1) | (c > 0.0) as u64;
        if let Some((inv, chips)) = &mut self.chips {
            chips.push(if *inv { -c } else { c });
            if chips.len() < 2 * (BITS + 1) - 48 {
                return None;
            }
            let (_, chips) = self.chips.take()?;
            let sync = (0..48).rev().map(|k| if SYNC >> k & 1 == 1 { 1.0 } else { -1.0 });
            let raw: Vec<bool> = sync.chain(chips).collect::<Vec<f32>>().chunks(2).map(|p| p[1] > p[0]).collect();
            let bits: Vec<bool> = raw.windows(2).map(|w| w[0] ^ w[1]).collect();
            return self.frame(&frame_values(&bits));
        }
        if let Some(inv) = sync(self.window, SYNC, 48, 2) {
            self.chips = Some((inv, Vec::with_capacity(2 * BITS)));
        }
        None
    }

    /// One frame's values: calibration, PTU, and on even frames the fix.
    fn frame(&mut self, v: &[Option<u16>; 24]) -> Option<Telemetry> {
        let seq = v[0]?;
        // Subtype: 0xC1 iMS-100, 0xA2 RS-11G.
        let ims = v[7]? & 0xFF >= 0xC0;
        if let (Some(a), Some(b)) = (v[2], v[3]) {
            let [a0, a1] = a.to_be_bytes();
            let [b0, b1] = b.to_be_bytes();
            let x = if ims { f32::from_bits((b as u32) << 16 | a as u32) } else { mbf([a0, a1, b0, b1]) };
            self.cal[seq as usize % 64] = x.is_finite().then_some(x);
        }
        match seq % 4 {
            0 => self.f_ref = v[1].or(self.f_ref),
            3 if ims => self.f_ref = v[6].or(self.f_ref),
            _ => {}
        }
        // The frame kind (high byte of value 7): 0x30 the GPS frame, 0x31 the other one, which on
        // the RS-11G carries the time of day (milliseconds little-endian).
        let kind = v[7]? >> 8;
        if !ims && kind == 0x31 {
            self.tod = v[10].zip(v[11]).and_then(|(ms, hm)| second_of_day(hm, ms.swap_bytes())).map(|s| (seq, s));
        }
        if seq % 2 == 1 {
            return None;
        }
        let serial = self.cal[0].filter(|&s| s > 0.0 && s < 1e9)? as u64;
        let i32v = |k: usize| Some(((v[k]? as u32) << 16 | v[k + 1]? as u32) as i32);
        let f_ref = self.f_ref.filter(|&f| f > 0);
        let (poly, r0, n) = if ims { (53, 33, 12) } else { (33, 37, 11) };
        let mut t = Telemetry {
            model: if ims { "iMS-100" } else { "RS-11G" }.into(),
            serial: serial.to_string(),
            frame: seq as u32,
            temperature_c: f_ref.zip(v[5]).and_then(|(f, t)| temperature(&self.cal, t, f, poly, r0, n)),
            humidity_pct: f_ref.zip(v[6]).and_then(|(f, u)| humidity(&self.cal, u, f)),
            ..Default::default()
        };
        if ims {
            t.lat = i32v(13).map(nmea);
            t.lon = i32v(15).map(nmea);
            // A signed 24-bit altitude in centimetres.
            t.alt_m = i32v(17).map(|a| (a >> 8) as f64 / 100.0);
            // Knots × 100.
            t.speed_ms = v[22].map(|s| s as f64 / 194.3844);
            // UTC: milliseconds into the minute (10), hour and minute (11), the date as decimal
            // DD·1000 + MM·10 + the year's last digit (12).
            if kind == 0x30
                && let (Some(sod), Some(date)) = (v[10].zip(v[11]).and_then(|(ms, hm)| second_of_day(hm, ms)), v[12])
            {
                let (d, mo, yd) = (date as i64 / 1000, date as i64 / 10 % 100, date as i64 % 10);
                let now_year = super::civil((super::imet4::system_clock() / 86_400.0) as i64).0;
                if let Some(secs) = epoch_secs(year_of(yd, now_year), mo, d, sod as i64) {
                    stamp(&mut t, secs, true);
                }
            }
        } else {
            t.lat = i32v(13).map(|a| a as f64 / 1e7);
            t.lon = i32v(15).map(|a| a as f64 / 1e7);
            t.alt_m = i32v(17).map(|a| a as f64 / 100.0);
            t.speed_ms = v[19].map(|s| s as f64 / 100.0);
            t.climb_ms = v[21].map(|c| c as i16 as f64 / 100.0);
            // The date here (year byte + 0x700, month, day), the time from the frame just before,
            // half a second earlier.
            if let (0x30, Some(ym), Some(md), Some((at, sod))) = (kind, v[22], v[23], self.tod)
                && at.wrapping_add(1) == seq
                && let Some(secs) = epoch_secs((ym & 0xFF) as i64 + 0x700, (md >> 8) as i64, (md & 0xFF) as i64, (sod + 0.5) as i64 % 86_400)
            {
                stamp(&mut t, secs, true);
            }
        }
        Some(t)
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// A codeword from two 16-bit values: each with its parity bit, then the 12 check bits.
    pub fn codeword(a: u16, b: u16) -> u64 {
        let p = |v: u16| v.count_ones().is_multiple_of(2) as u64;
        let d = (a as u64) << 18 | p(a) << 17 | (b as u64) << 1 | p(b);
        d << 12 | rem(d << 12)
    }

    /// The 600 frame bits (before the differential coding) from 24 values.
    pub fn frame_bits(v: &[u16; 24]) -> Vec<bool> {
        let mut bits = Vec::new();
        for (k, pair) in v.chunks(2).enumerate() {
            if k % 6 == 0 {
                // Subframe headers 049DCE and FB6230.
                let h: u64 = if k == 0 { 0x04_9DCE } else { 0xFB_6230 };
                bits.extend((0..24).rev().map(|i| h >> i & 1 == 1));
            }
            let w = codeword(pair[0], pair[1]);
            bits.extend((0..46).rev().map(|i| w >> i & 1 == 1));
        }
        bits
    }

    /// On-air chips of back-to-back frames: differentially coded (each data bit is the change
    /// to the next bit sent), two chips a bit, after an alternating lead-in.
    pub fn chips(bits: &[bool]) -> Vec<bool> {
        let mut raw = vec![false];
        for &b in bits {
            raw.push(raw[raw.len() - 1] ^ b);
        }
        let mut c: Vec<bool> = (0..32).map(|k| k % 2 == 0).collect();
        c.extend(raw.iter().flat_map(|&b| [!b, b]));
        c
    }

    /// The calibration fragment (values 2 and 3) for an iMS-100 float.
    pub fn ims_float(x: f32) -> [u16; 2] {
        [x.to_bits() as u16, (x.to_bits() >> 16) as u16]
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn bch_corrects_two_drops_three() {
        let w = codeword(0x1234, 0xBEEF);
        assert_eq!(rem(w), 0);
        assert_eq!(values(w), [Some(0x1234), Some(0xBEEF)]);
        assert_eq!(bch(w ^ 1 << 40), Some(w));
        assert_eq!(bch(w ^ 1 << 3 ^ 1 << 44), Some(w));
        assert_ne!(bch(w ^ 1 << 3 ^ 1 << 20 ^ 1 << 44), Some(w));
    }

    #[test]
    fn sync_is_the_header_on_air() {
        let c = chips(&frame_bits(&[0; 24]));
        let w = c[32..80].iter().fold(0u64, |a, &b| a << 1 | b as u64);
        assert_eq!(w, SYNC);
    }

    /// An iMS-100 with serial 12345, a linear thermistor table (10 kΩ per 10 °C) and RH = 25 f.
    fn ims_frames() -> Vec<[u16; 24]> {
        let mut cal = [0f32; 64];
        cal[0] = 12_345.0;
        for k in 0..12 {
            (cal[17 + k], cal[33 + k]) = (30.0 - 10.0 * k as f32, 10.0 * (k + 1) as f32);
        }
        (cal[50], cal[54]) = (25.0, 30.0); // RH = 25 f; R = 30 x
        let mut out = Vec::new();
        for seq in 0..64u16 {
            let mut v = [0u16; 24];
            v[0] = seq;
            v[1] = 1000; // reference count
            [v[2], v[3]] = ims_float(cal[seq as usize]);
            v[5] = 1250; // f = 5, x = 0.25: R = 7.5 kΩ, below the table: 30 °C
            v[6] = 500; // f = 2: 50 %
            v[7] = 0x30C1;
            [v[13], v[14]] = [(55_405_660u32 >> 16) as u16, 55_405_660u32 as u16]; // 55° 40.566'
            [v[15], v[16]] = [(12_340_980u32 >> 16) as u16, 12_340_980u32 as u16];
            [v[17], v[18]] = [(1_234_567u32 >> 8) as u16, (1_234_567u32 << 8) as u16];
            v[22] = 1944; // 10 m/s in knots × 100
            (v[10], v[11], v[12]) = (42_000, 11 << 8 | 30, 26_126); // 11:30:42, 26 December, year …6
            out.push(v);
        }
        out
    }

    #[test]
    fn ims100_frames() {
        let mut m = Meisei::new(48_000.0);
        let got: Vec<_> = ims_frames().iter().filter_map(|v| m.frame(&v.map(Some))).collect();
        let t = got.last().unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("iMS-100", "12345", 62));
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-6 && (t.lon.unwrap() - 12.5683).abs() < 1e-6, "{t:?}");
        assert!((t.alt_m.unwrap() - 12_345.67).abs() < 1e-9 && (t.speed_ms.unwrap() - 10.0).abs() < 0.01);
        assert_eq!((t.temperature_c, t.humidity_pct), (Some(30.0), Some(50.0)));
        assert_eq!((&t.extra["time_utc"], &t.extra["date_utc"]), (&"11:30:42".into(), &format!("{}-12-26", year_of(6, crate::civil((crate::imet4::system_clock() / 86_400.0) as i64).0)).into()));
        assert_eq!((year_of(6, 2026), year_of(6, 2029), year_of(7, 2026)), (2026, 2026, 2017));
        // Inside the table: 44.9 kΩ lies between 40 kΩ (0 °C) and 50 kΩ (−10 °C).
        let mid = temperature(&m.cal, 417, 1000, 53, 33, 12).unwrap();
        assert!((-10.0..0.0).contains(&mid), "{mid}");
    }

    #[test]
    fn rs11g_time_from_the_odd_frame_and_date_from_the_even() {
        let mut m = Meisei::new(48_000.0);
        m.cal[0] = Some(54_321.0);
        let mut odd = [0u16; 24];
        (odd[0], odd[7], odd[10], odd[11]) = (9, 0x31A2, 41_500u16.swap_bytes(), 11 << 8 | 30); // 11:30:41.5
        assert!(m.frame(&odd.map(Some)).is_none());
        let mut even = [0u16; 24];
        (even[0], even[7], even[22], even[23]) = (10, 0x30A2, 2026 - 0x700, 12 << 8 | 26);
        let t = m.frame(&even.map(Some)).unwrap();
        assert_eq!((t.model.as_str(), &t.extra["time_utc"], &t.extra["date_utc"]), ("RS-11G", &"11:30:42".into(), &"2026-12-26".into()));
        // A frame missed in between: no time.
        even[0] = 12;
        assert!(!m.frame(&even.map(Some)).unwrap().extra.contains_key("time_utc"));
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let air = chips(&ims_frames()[..4].iter().flat_map(frame_bits).collect::<Vec<_>>());
        let freq = crate::synth::gfsk_freq_at(&air, CHIP_RATE, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 700.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "iMS-100"), "no other type: {got:?}");
        assert_eq!(got.iter().map(|t| t.frame).collect::<Vec<_>>(), [0, 2], "{got:?}");
    }
}
