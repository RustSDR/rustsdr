//! Meteolabor SRS-C50: an FM carrier with AFSK audio at 2400 baud (2900 Hz = 1, 4700 Hz = 0),
//! bytes async 8N1 LSB first. Each 9-byte packet carries one value: header 00 FF, an ID, a 32-bit
//! big-endian value and a Fletcher-16 checksum (its second byte complemented). The GPS packets
//! (date, time, latitude, longitude, altitude) and the temperature and humidity floats cycle;
//! the altitude packet closes a fix.
//!
//! Ported from dbdexter-dev's sondedump `sonde/c50/` (MIT, © dbdexter-dev) and zilog80's
//! rs1729/RS `c34/c50dft.c`, `c34/c50.txt` (GPL-3.0, © zilog80; the tones and when a fix is
//! complete); see THIRD_PARTY.md.

use super::imet4::Afsk;
use super::{Telemetry, gps_epoch_secs, stamp};

const BAUD: f64 = 2400.0;

/// The packet checksum over ID and value (`check2` in c50dft.c).
fn checksum(b: &[u8]) -> u16 {
    let (mut s1, mut s2) = (0u8, 0u8);
    for &x in b {
        s1 = s1.wrapping_add(x);
        s2 = s2.wrapping_add(s1);
    }
    (s1 as u16) << 8 | !s2 as u16
}

/// An NMEA-style coordinate (DDDMM.MMMMM × 1e5) in degrees.
fn nmea(v: u32) -> f64 {
    let v = v as i32 as f64;
    (v / 1e7).trunc() + (v % 1e7) / 1e5 / 60.0
}

/// One SRS-C50 receiver: AFSK and UART, then the values of the current fix.
pub struct C50 {
    afsk: Afsk,
    bytes: Vec<u8>,
    serial: Option<u32>,
    /// (year, month, day) and (hour, minute, second) UTC.
    date: Option<(i64, i64, i64)>,
    time: Option<(i64, i64, i64)>,
    lat: Option<f64>,
    lon: Option<f64>,
    temp: Option<f64>,
    rh: Option<f64>,
}

impl C50 {
    pub fn new(rate: f64) -> Self {
        Self {
            afsk: Afsk::new(rate, BAUD, 2900.0, 4700.0),
            bytes: Vec::new(),
            serial: None,
            date: None,
            time: None,
            lat: None,
            lon: None,
            temp: None,
            rh: None,
        }
    }

    /// Feeds one discriminator (audio) sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let b = self.afsk.push(d)?;
        self.bytes.push(b);
        let n = self.bytes.len();
        if n < 9 || self.bytes[n - 9..n - 7] != [0x00, 0xFF] {
            self.bytes.drain(..n.saturating_sub(8));
            return None;
        }
        let p: [u8; 9] = self.bytes[n - 9..].try_into().ok()?;
        self.bytes.clear();
        (checksum(&p[2..7]) == u16::from_be_bytes([p[7], p[8]])).then(|| self.packet(p[2], u32::from_be_bytes([p[3], p[4], p[5], p[6]])))?
    }

    /// One checked packet; the altitude packet returns the fix.
    fn packet(&mut self, id: u8, v: u32) -> Option<Telemetry> {
        let f = f32::from_bits(v) as f64;
        let dec = |v: u32| (v as i64 / 10_000, v as i64 / 100 % 100, v as i64 % 100);
        match id {
            0x03 => self.temp = (-273.0..100.0).contains(&f).then_some(f),
            0x10 => self.rh = (-0.4..110.0).contains(&f).then_some(f.clamp(0.0, 100.0)),
            0x14 => self.date = Some(dec(v)).map(|(d, m, y)| (2000 + y, m, d)),
            0x15 => self.time = Some(dec(v)),
            0x16 => self.lat = Some(nmea(v)),
            0x17 => self.lon = Some(nmea(v)),
            0x64 => self.serial = Some(v),
            0x18 => {
                let (h, mi, s) = self.time.take()?;
                let frame = match self.date {
                    Some((y, mo, d)) => gps_epoch_secs(y, mo, d, h, mi, s)?,
                    None => (h * 3600 + mi * 60 + s) as u32,
                };
                let mut t = Telemetry {
                    model: "SRS-C50".into(),
                    serial: self.serial?.to_string(),
                    frame,
                    lat: Some(self.lat.take()?),
                    lon: Some(self.lon.take()?),
                    // Above mean sea level, in decimetres.
                    alt_m: Some(v as i32 as f64 / 10.0),
                    temperature_c: self.temp.take(),
                    humidity_pct: self.rh.take(),
                    ..Default::default()
                };
                stamp(&mut t, frame as i64, self.date.is_some());
                return Some(t);
            }
            _ => {}
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// One packet: header, ID, value, checksum.
    pub fn packet(id: u8, v: u32) -> Vec<u8> {
        let mut p = vec![0x00, 0xFF, id];
        p.extend(v.to_be_bytes());
        let c = checksum(&p[2..]);
        p.extend(c.to_be_bytes());
        p
    }

    /// The FM carrier's frequency track (Hz) at `rate` for 8N1 `bits` (see
    /// [`crate::imet4::synth::uart_bits`]), ±`dev` Hz.
    pub fn afsk_freq(bits: &[bool], rate: f64, dev: f64) -> Vec<f32> {
        let mut ph = 0f64;
        (0..(bits.len() as f64 * rate / BAUD) as usize)
            .map(|i| {
                ph += std::f64::consts::TAU * if bits[(i as f64 * BAUD / rate) as usize] { 2900.0 } else { 4700.0 } / rate;
                (ph.sin() * dev) as f32
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// The packets of one fix with the example values of c50.txt, serial 1234, −52.5 °C and 23 %.
    fn fix() -> Vec<u8> {
        [
            (0x64, 1234),
            (0x14, 260_117),
            (0x15, 115_741),
            (0x16, 0x1BC1_678B),
            (0x17, 0x03D5_4F9F),
            (0x03, (-52.5f32).to_bits()),
            (0x10, 23f32.to_bits()),
            (0x18, 0x0003_252E),
        ]
        .iter()
        .flat_map(|&(id, v)| packet(id, v))
        .collect()
    }

    #[test]
    fn packets_to_a_fix() {
        let mut c = C50::new(48_000.0);
        let got: Vec<_> = fix().chunks(9).filter_map(|p| c.packet(p[2], u32::from_be_bytes([p[3], p[4], p[5], p[6]]))).collect();
        let t = &got[0];
        assert_eq!((t.model.as_str(), t.serial.as_str()), ("SRS-C50", "1234"));
        assert_eq!(t.frame, gps_epoch_secs(2017, 1, 26, 11, 57, 41).unwrap());
        assert_eq!((&t.extra["date_utc"], &t.extra["time_utc"]), (&"2017-01-26".into(), &"11:57:41".into()));
        assert!((t.lat.unwrap() - 46.943298).abs() < 1e-6 && (t.lon.unwrap() - 6.7185332).abs() < 1e-6, "{t:?}");
        assert_eq!((t.alt_m, t.temperature_c, t.humidity_pct), (Some(20_612.6), Some(-52.5), Some(23.0)));
        assert_eq!(checksum(&packet(0x15, 115_741)[2..7]), u16::from_be_bytes([packet(0x15, 115_741)[7], packet(0x15, 115_741)[8]]));
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let freq = afsk_freq(&crate::imet4::synth::uart_bits(&fix()), rate, 4_000.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 600.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "SRS-C50"), "no other type: {got:?}");
        let t = got.last().expect("a fix off air");
        assert_eq!((t.serial.as_str(), t.alt_m), ("1234", Some(20_612.6)));
        assert!((t.lat.unwrap() - 46.943298).abs() < 1e-6);
    }
}
