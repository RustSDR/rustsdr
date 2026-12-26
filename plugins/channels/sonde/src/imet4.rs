//! InterMet iMet-4 (and iMet-1-RS), from docs/specs/sonde.md §5: an FM carrier with Bell 202 AFSK
//! audio (1200 Hz mark = 1, 2200 Hz space = 0, 1200 baud), bytes async 8N1 LSB first, packets
//! starting with SOH 0x01 and closed by a CRC-16 (init 0x1D0F, stored big-endian). PTU comes in
//! engineering units. The iMet sends no serial: the ID is derived as SondeHub does (§5.3).

use super::{Telemetry, crc16_init, stamp};
use num_complex::Complex64;
use sha2::{Digest, Sha256};
use std::f64::consts::TAU;

const BAUD: f64 = 1200.0;
const MARK: f64 = 1200.0;
const SPACE: f64 = 2200.0;

/// Packet length (SOH through CRC) by ID; `None` for unknown IDs. Extra-data packets (03) give
/// their own length in byte 2.
fn packet_len(id: u8, n: Option<u8>) -> Option<usize> {
    match id {
        0x01 => Some(14),
        0x04 => Some(20),
        0x02 => Some(18),
        0x05 => Some(30),
        0x03 => n.filter(|&n| n <= 50).map(|n| n as usize + 5),
        _ => None,
    }
}

/// UTC now, seconds since the Unix epoch (the iMet ID needs today's date).
pub(crate) fn system_clock() -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::now() / 1000.0;
    #[cfg(not(target_arch = "wasm32"))]
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The ID SondeHub and auto_rx give an iMet: power-on time (`gps_unix` − `packet_no` s) and the
/// frequency rounded to 100 kHz, hashed.
pub fn serial(gps_unix: i64, packet_no: u16, freq_hz: f64) -> String {
    let on = gps_unix - packet_no as i64;
    let (day, sec) = (on.div_euclid(86_400), on.rem_euclid(86_400));
    // Civil date from days since 1970 (the inverse of `super::days`).
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let s = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z{:.3} MHzSONDE",
        sec / 3600,
        sec / 60 % 60,
        sec % 60,
        (freq_hz / 1e5).round() / 10.0
    );
    let h = Sha256::digest(s.as_bytes());
    format!("IMET-{:02X}{:02X}{:02X}{:02X}", h[28], h[29], h[30], h[31])
}

fn f32_le(p: &[u8], off: usize) -> f64 {
    f32::from_le_bytes([p[off], p[off + 1], p[off + 2], p[off + 3]]) as f64
}

fn i16_le(p: &[u8], off: usize) -> f64 {
    i16::from_le_bytes([p[off], p[off + 1]]) as f64
}

/// The last GPS packet: position, satellites, time of day (s), velocity if enhanced.
#[derive(Clone, Copy)]
struct Gps {
    lat: f64,
    lon: f64,
    alt: f64,
    sats: u8,
    tod: i64,
    vel: Option<[f64; 3]>,
}

/// Two-tone AFSK on the FM audio and an async 8N1 UART (LSB first) after it; the iMet-4 and the
/// SRS-C50 use it at their own rates and tones.
pub struct Afsk {
    rate: f64,
    /// The tones for a 1 and a 0, Hz.
    tones: [f64; 2],
    /// Samples per bit, and the tone oscillators' phases.
    spb: f64,
    ph: [f64; 2],
    /// One-bit sliding sums of the audio mixed with each tone, and the ring they slide over.
    acc: [Complex64; 2],
    ring: Vec<[Complex64; 2]>,
    at: usize,
    last: f64,
    /// UART: samples since the start edge, and the data bits so far; `None` while idle.
    uart: Option<(f64, u16)>,
}

impl Afsk {
    pub fn new(rate: f64, baud: f64, one: f64, zero: f64) -> Self {
        let spb = rate / baud;
        Self {
            rate,
            tones: [one, zero],
            spb,
            ph: [0.0; 2],
            acc: [Complex64::default(); 2],
            ring: vec![[Complex64::default(); 2]; spb.round() as usize],
            at: 0,
            last: 0.0,
            uart: None,
        }
    }

    /// Feeds one discriminator (audio) sample; returns a byte when one completes.
    pub fn push(&mut self, d: f32) -> Option<u8> {
        // One-tone minus zero-tone energy over the last bit: > 0 is a 1.
        let mut p = [Complex64::default(); 2];
        for (k, f) in self.tones.into_iter().enumerate() {
            p[k] = Complex64::from_polar(d as f64, -self.ph[k]);
            self.ph[k] = (self.ph[k] + TAU * f / self.rate) % TAU;
            self.acc[k] += p[k] - self.ring[self.at][k];
        }
        self.ring[self.at] = p;
        self.at = (self.at + 1) % self.ring.len();
        let v = self.acc[0].norm_sqr() - self.acc[1].norm_sqr();
        let byte = self.uart(v);
        self.last = v;
        byte
    }

    /// Async 8N1: a 1 -> 0 edge starts a byte; the detector lags half a bit, so bit k is read
    /// (k + 1.5) bits after the edge it shows, the stop bit 9.5 bits after.
    fn uart(&mut self, v: f64) -> Option<u8> {
        let Some((n, bits)) = &mut self.uart else {
            if self.last > 0.0 && v <= 0.0 {
                self.uart = Some((0.0, 0));
            }
            return None;
        };
        *n += 1.0;
        let k = (*n / self.spb - 1.5).round();
        if (*n - (k + 1.5) * self.spb).abs() >= 0.5 || k < 0.0 {
            return None;
        }
        if k < 8.0 {
            *bits |= ((v > 0.0) as u16) << k as u16;
            return None;
        }
        let byte = *bits as u8;
        self.uart = None;
        (v > 0.0).then_some(byte) // stop bit must be a 1
    }
}

/// One iMet-4 receiver: AFSK and UART, packet parser.
pub struct Imet4 {
    /// The tuned frequency, for the ID; `None` if the app did not say.
    pub freq_hz: Option<f64>,
    clock: fn() -> f64,
    afsk: Afsk,
    bytes: Vec<u8>,
    gps: Option<Gps>,
    /// The sonde being heard: its ID and model once known, and the packet number and GPS time of
    /// day it was first and last seen at.
    id: Option<Sonde>,
}

struct Sonde {
    /// ID and model, decided from the second PTU packet with a later GPS time.
    known: Option<(String, &'static str)>,
    first: (u16, i64),
    last: (u16, i64),
}

impl Imet4 {
    pub fn new(rate: f64) -> Self {
        Self {
            freq_hz: None,
            clock: system_clock,
            afsk: Afsk::new(rate, BAUD, MARK, SPACE),
            bytes: Vec::new(),
            gps: None,
            id: None,
        }
    }

    /// Feeds one discriminator (audio) sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let byte = self.afsk.push(d)?;
        self.packet(byte)
    }

    /// Adds a byte to the packet buffer; returns telemetry when a PTU packet completes.
    fn packet(&mut self, b: u8) -> Option<Telemetry> {
        self.bytes.push(b);
        loop {
            let start = self.bytes.iter().position(|&b| b == 0x01).unwrap_or(self.bytes.len());
            self.bytes.drain(..start);
            let (Some(&id), n) = (self.bytes.get(1), self.bytes.get(2).copied()) else {
                return None;
            };
            let Some(len) = packet_len(id, n) else {
                self.bytes.remove(0);
                continue;
            };
            if self.bytes.len() < len {
                return None;
            }
            let p: Vec<u8> = self.bytes[..len].to_vec();
            if crc16_init(0x1D0F, &p[..len - 2]) != u16::from_be_bytes([p[len - 2], p[len - 1]]) {
                self.bytes.remove(0);
                continue;
            }
            self.bytes.drain(..len);
            return self.handle(&p);
        }
    }

    fn handle(&mut self, p: &[u8]) -> Option<Telemetry> {
        let tod = |o: usize| p[o] as i64 * 3600 + p[o + 1] as i64 * 60 + p[o + 2] as i64;
        let (lat, lon, alt, sats) = (f32_le(p, 2), f32_le(p, 6), u16::from_le_bytes([p[10], p[11]]) as f64 - 5000.0, p[12]);
        match p[1] {
            0x02 => self.gps = Some(Gps { lat, lon, alt, sats, tod: tod(13), vel: None }),
            0x05 => {
                let vel = Some([f32_le(p, 13), f32_le(p, 17), f32_le(p, 21)]);
                self.gps = Some(Gps { lat, lon, alt, sats, tod: tod(25), vel });
            }
            0x01 | 0x04 => return self.ptu(p),
            _ => {}
        }
        None
    }

    /// A PTU packet: one event, with the last GPS packet's position.
    fn ptu(&mut self, p: &[u8]) -> Option<Telemetry> {
        let g = self.gps?;
        let no = u16::from_le_bytes([p[2], p[3]]);
        // A new sonde when the packet number goes backwards or nothing came for 60 s of GPS time.
        let gap = |s: &Sonde| (g.tod - s.last.1).rem_euclid(86_400);
        if self.id.as_ref().is_none_or(|s| no < s.last.0 || gap(s) > 60) {
            self.id = Some(Sonde { known: None, first: (no, g.tod), last: (no, g.tod) });
        }
        let s = self.id.as_mut()?;
        s.last = (no, g.tod);
        if s.known.is_none() {
            // The iMet-1-RS counts two packets a second, the iMet-4 one: wait for a later GPS second.
            let secs = (g.tod - s.first.1).rem_euclid(86_400);
            if secs == 0 {
                return None;
            }
            let imet1 = (no - s.first.0) as f64 / secs as f64 >= 1.5;
            // The GPS time of day on the receiver's date, whichever day is nearest its clock.
            let now = (self.clock)() as i64;
            let mut t = now.div_euclid(86_400) * 86_400 + g.tod;
            t += if t - now > 43_200 { -86_400 } else if now - t > 43_200 { 86_400 } else { 0 };
            let count = if imet1 { no / 2 } else { no };
            // shortcut: without a tuned frequency from the app, 0.000 MHz goes into the hash.
            s.known = Some((serial(t, count, self.freq_hz.unwrap_or(0.0)), if imet1 { "iMet-1-RS" } else { "iMet-4" }));
        }
        let (id, model) = s.known.clone()?;
        let pressure = (p[4] as u32 | (p[5] as u32) << 8 | (p[6] as u32) << 16) as f64 / 100.0;
        let mut t = Telemetry {
            model: model.into(),
            serial: id,
            frame: no as u32,
            lat: Some(g.lat),
            lon: Some(g.lon),
            // shortcut: probably above mean sea level (spec open question 6); reported as sent.
            alt_m: Some(g.alt),
            speed_ms: g.vel.map(|[e, n, _]| e.hypot(n)),
            climb_ms: g.vel.map(|v| v[2]),
            sats: Some(g.sats),
            battery_v: Some(p[11] as f64 / 10.0),
            temperature_c: Some(i16_le(p, 7) / 100.0),
            humidity_pct: Some(u16::from_le_bytes([p[9], p[10]]) as f64 / 100.0),
            pressure_hpa: Some(pressure),
            ..Default::default()
        };
        stamp(&mut t, g.tod, false);
        Some(t)
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    fn seal(mut p: Vec<u8>) -> Vec<u8> {
        let c = crc16_init(0x1D0F, &p);
        p.extend(c.to_be_bytes());
        p
    }

    /// A GPS packet (ID 02); altitude to whole metres.
    pub fn gps(f: &Fix) -> Vec<u8> {
        let mut p = vec![0x01, 0x02];
        p.extend((f.lat as f32).to_le_bytes());
        p.extend((f.lon as f32).to_le_bytes());
        p.extend(((f.alt.round() + 5000.0) as u16).to_le_bytes());
        p.extend([f.sats, f.time[3] as u8, f.time[4] as u8, f.time[5] as u8]);
        seal(p)
    }

    /// A PTU enhanced packet (ID 04): packet number, pressure (hPa), temperature (°C), humidity
    /// (%), battery (V), and the internal, pressure-sensor and humidity-sensor temperatures (°C).
    pub fn ptu_enhanced(no: u16, ptu: [f64; 4], temps: [f64; 3]) -> Vec<u8> {
        let [p_hpa, t, rh, batt] = ptu;
        let mut p = vec![0x01, 0x04];
        p.extend(no.to_le_bytes());
        p.extend(&((p_hpa * 100.0).round() as u32).to_le_bytes()[..3]);
        p.extend(((t * 100.0).round() as i16).to_le_bytes());
        p.extend(((rh * 100.0).round() as u16).to_le_bytes());
        p.push((batt * 10.0).round() as u8);
        for t in temps {
            p.extend(((t * 100.0).round() as i16).to_le_bytes());
        }
        seal(p)
    }

    /// The bytes as 8N1 bits (LSB first) with a little idle (mark) before.
    pub fn uart_bits(bytes: &[u8]) -> Vec<bool> {
        let mut b = vec![true; 20];
        for &x in bytes {
            b.push(false);
            b.extend((0..8).map(|k| (x >> k) & 1 == 1));
            b.push(true);
        }
        b
    }

    /// The FM carrier's frequency track (Hz) at `rate`: the AFSK audio for `bits`, ±`dev` Hz.
    pub fn afsk_freq(bits: &[bool], rate: f64, dev: f64) -> Vec<f32> {
        let mut ph = 0f64;
        (0..(bits.len() as f64 * rate / BAUD) as usize)
            .map(|i| {
                let tone = if bits[(i as f64 * BAUD / rate) as usize] { MARK } else { SPACE };
                ph += TAU * tone / rate;
                (ph.sin() * dev) as f32
            })
            .collect()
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
        Fix { lat: 55.6761, lon: 12.5683, alt: 1235.0, time: [2026, 12, 15, 11, 30, 42], sats: 9, ..Default::default() }
    }

    const PTU: ([f64; 4], [f64; 3]) = ([856.12, -12.34, 73.45, 5.8], [21.5, -5.12, -13.0]);

    /// 2026-12-15 12:00 UTC, the receiver's clock in the tests.
    fn clock() -> f64 {
        (crate::days(2026, 12, 15) * 86_400 + 12 * 3600) as f64
    }

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16_init(0x1D0F, b"123456789"), 0xE5CC);
    }

    #[test]
    fn worked_example() {
        assert_eq!(gps(&fix()), hex("01 02 54 B4 5E 42 C2 17 49 41 5B 18 09 0B 1E 2A 56 BC"));
        let ptu = ptu_enhanced(1234, PTU.0, PTU.1);
        assert_eq!(ptu, hex("01 04 D2 04 6C 4E 01 2E FB B1 1C 3A 66 08 00 FE EC FA 68 CC"));
        let mut im = Imet4::new(48_000.0);
        (im.clock, im.freq_hz) = (clock, Some(403.02e6));
        // The type (and so the ID) is decided from the second GPS second: one second earlier first.
        let mut before = fix();
        before.time[5] -= 1;
        let bytes: Vec<u8> = gps(&before).into_iter().chain(ptu_enhanced(1233, PTU.0, PTU.1)).chain(gps(&fix())).chain(ptu).collect();
        let got: Vec<_> = bytes.into_iter().filter_map(|b| im.packet(b)).collect();
        assert_eq!(got.len(), 1, "the first packet is held until the type is known");
        let t = &got[0];
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame, t.sats), ("iMet-4", "IMET-BAF239C0", 1234, Some(9)));
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-5 && (t.lon.unwrap() - 12.5683).abs() < 1e-5);
        assert_eq!(t.alt_m, Some(1235.0));
        assert_eq!(t.extra["time_utc"], "11:30:42");
        assert_eq!((t.temperature_c, t.humidity_pct, t.pressure_hpa, t.battery_v), (Some(-12.34), Some(73.45), Some(856.12), Some(5.8)));
        assert_eq!(t.speed_ms, None, "packet 02 has no velocity");
    }

    #[test]
    fn id_rule() {
        // 2026-12-15 11:30:42 UTC − 1234 s.
        let t = (crate::days(2026, 12, 15) * 86_400) + 11 * 3600 + 30 * 60 + 42;
        assert_eq!(serial(t, 1234, 403.0e6), "IMET-BAF239C0");
    }

    /// Two packets per GPS second: an iMet-1-RS, whose power-on time uses half the packet number.
    /// A 60 s silence starts a new sonde.
    #[test]
    fn imet1_counts_twice_a_second_and_a_silence_starts_over() {
        let mut im = Imet4::new(48_000.0);
        (im.clock, im.freq_hz) = (clock, Some(403.02e6));
        let at = |s: u32| {
            let mut f = fix();
            f.time[5] = s;
            gps(&f)
        };
        let feed = |im: &mut Imet4, bytes: Vec<u8>| bytes.into_iter().filter_map(|b| im.packet(b)).collect::<Vec<_>>();
        let ptu = |no| ptu_enhanced(no, PTU.0, PTU.1);
        let mut got = feed(&mut im, [at(41), ptu(2466), ptu(2467), at(42), ptu(2468), ptu(2469)].concat());
        assert_eq!(got.len(), 2, "{got:?}");
        let t = got.remove(0);
        // 11:30:42 − 2468 / 2 = 1234 s: the iMet-4 example's power-on time, so the same ID.
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("iMet-1-RS", "IMET-BAF239C0", 2468));
        // The packet number restarting is a new sonde, typed afresh: one a second is an iMet-4.
        let got = feed(&mut im, [at(43), ptu(10), at(44), ptu(11)].concat());
        assert_eq!(got.iter().map(|t| t.model.as_str()).collect::<Vec<_>>(), ["iMet-4"]);
        // Over 60 s of GPS time with nothing heard: a new sonde again, even with the number climbing.
        let mut late = fix();
        (late.time[4], late.time[5]) = (32, 0);
        let mut later = late;
        later.time[5] = 1;
        let got = feed(&mut im, [gps(&late), ptu(100), gps(&later), ptu(101)].concat());
        assert_eq!(got.len(), 1, "held again while it is typed");
        assert_ne!(got[0].serial, "IMET-BAF239C0");
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let mut bytes = Vec::new();
        for k in 0..3u16 {
            let mut f = fix();
            f.time[5] += k as u32;
            bytes.extend(gps(&f));
            bytes.extend(ptu_enhanced(1234 + k, PTU.0, PTU.1));
        }
        let freq = afsk_freq(&uart_bits(&bytes), rate, 4_000.0);
        let iq = crate::testutil::iq(&freq, rate, 1_000.0);
        // Through the plugin, with the frequency the app passes; the date comes from the real clock.
        let got = crate::testutil::run(&iq, rate, serde_json::json!({ "freq_hz": 403.0e6 }));
        let im: Vec<_> = got.iter().filter(|t| t.model == "iMet-4").collect();
        // The first of three is held while the type is decided.
        assert_eq!((im.len(), got.len()), (2, 2), "{got:?}");
        assert!(im.iter().all(|t| t.serial.starts_with("IMET-") && t.serial == im[0].serial));
        assert_eq!(im[1].frame, 1236);
        assert_eq!(im[1].pressure_hpa, Some(856.12));
    }
}
