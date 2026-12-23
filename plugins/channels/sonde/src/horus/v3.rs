//! The Horus Binary v3 payload: the `Telemetry` type of horusdemodlib's
//! `horusbinaryv3/HorusBinaryV3.asn1` in ASN.1 unaligned PER (ITU-T X.691), written from the schema
//! and X.691 (no code taken). Constrained integers are their offset from the lower bound in as few
//! bits as the range needs; strings with a permitted alphabet send each character's index in the
//! sorted alphabet in as few bits as the alphabet needs (as both asn1c and asn1tools encode them,
//! even where X.691 would allow the character's own code);
//! unconstrained integers and REALs (X.690 binary form) follow an octet count.

use crate::Telemetry;
use serde_json::{Map, Value, json};

/// The permitted alphabets, sorted by character code.
const CALLSIGN: &[u8] = b"-/0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const NAME: &[u8] = b"-0123456789abcdefghijklmnopqrstuvwxyz";
const TEXT: &[u8] = b" +-./0123456789=ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz";
const POWER_SAVE: [&str; 6] = ["psmNotActive", "enabled", "acquisition", "tracking", "optimised", "inactive"];

/// Bits for a value in 0..=span.
fn width(span: u64) -> u32 {
    64 - span.leading_zeros()
}

/// A PER bit reader, most significant bit first. Every read is `None` past the end.
struct Per<'a> {
    d: &'a [u8],
    at: usize,
}

impl Per<'_> {
    fn bits(&mut self, n: u32) -> Option<u64> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *self.d.get(self.at / 8)?;
            v = v << 1 | (byte >> (7 - self.at % 8) & 1) as u64;
            self.at += 1;
        }
        Some(v)
    }

    /// The presence bits of `n` optional fields, first field first.
    fn flags<const N: usize>(&mut self) -> Option<[bool; N]> {
        let v = self.bits(N as u32)?;
        Some(std::array::from_fn(|i| v >> (N - 1 - i) & 1 == 1))
    }

    fn int(&mut self, lo: i64, hi: i64) -> Option<i64> {
        let v = lo + self.bits(width((hi - lo) as u64))? as i64;
        (v <= hi).then_some(v)
    }

    /// An unconstrained length (up to 16383).
    fn len(&mut self) -> Option<usize> {
        match self.bits(2)? {
            0 | 1 => {
                self.at -= 1;
                self.bits(7).map(|v| v as usize)
            }
            2 => self.bits(14).map(|v| v as usize),
            _ => None,
        }
    }

    fn octets(&mut self, n: usize) -> Option<Vec<u8>> {
        (0..n).map(|_| self.bits(8).map(|b| b as u8)).collect()
    }

    /// An unconstrained INTEGER: two's complement in a counted number of octets.
    fn whole(&mut self) -> Option<i64> {
        let n = self.len()?;
        if !(1..=8).contains(&n) {
            return None;
        }
        let v = self.octets(n)?.iter().fold(0i64, |a, &b| a << 8 | b as i64);
        let shift = 64 - 8 * n as u32;
        Some(v << shift >> shift)
    }

    /// A REAL (X.690 8.5): zero, a special value, binary (sign, base 2/8/16, scale, exponent,
    /// mantissa) or decimal text.
    fn real(&mut self) -> Option<f64> {
        let n = self.len()?;
        let c = self.octets(n)?;
        let Some((&first, rest)) = c.split_first() else { return Some(0.0) };
        if first & 0x80 == 0 {
            return match first {
                0x40 => Some(f64::INFINITY),
                0x41 => Some(f64::NEG_INFINITY),
                0x42 => Some(f64::NAN),
                0x43 => Some(-0.0),
                _ if first & 0xC0 == 0 => std::str::from_utf8(rest).ok()?.trim().replace(',', ".").parse().ok(),
                _ => None,
            };
        }
        let (exp_len, rest) = match first & 3 {
            3 => rest.split_first().map(|(&n, r)| (n as usize, r))?,
            n => (n as usize + 1, rest),
        };
        if exp_len == 0 || exp_len > 4 || rest.len() < exp_len || rest.len() - exp_len > 8 {
            return None;
        }
        let shift = 64 - 8 * exp_len as u32;
        let e = rest[..exp_len].iter().fold(0i64, |a, &b| a << 8 | b as i64) << shift >> shift;
        let m = rest[exp_len..].iter().fold(0u64, |a, &b| a << 8 | b as u64) as f64;
        let base: f64 = match first >> 4 & 3 {
            0 => 2.0,
            1 => 8.0,
            2 => 16.0,
            _ => return None,
        };
        let sign = if first & 0x40 != 0 { -1.0 } else { 1.0 };
        Some(sign * m * (1u64 << (first >> 2 & 3)) as f64 * base.powi(e as i32))
    }

    /// A string of `lo..=hi` characters from `alphabet`.
    fn text(&mut self, alphabet: &[u8], lo: i64, hi: i64) -> Option<String> {
        let n = self.int(lo, hi)?;
        let b = width(alphabet.len() as u64 - 1);
        (0..n).map(|_| alphabet.get(self.bits(b)? as usize).map(|&c| c as char)).collect()
    }
}

/// Telemetry from a v3 payload (after its CRC), or `None` if it breaks the schema's constraints.
/// Zero bytes after the encoding (padding to the frame size) are ignored. Values without a
/// [`Telemetry`] field go into `extra`; the extensions after the schema's `...` (`via`) are not read.
pub(super) fn parse(p: &[u8]) -> Option<Telemetry> {
    let mut r = Per { d: p, at: 0 };
    let _extended = r.bits(1)?;
    let [sensors, speed, sats, climb, pressure, temps, humidity, volts, counts, power_save, custom] = r.flags::<11>()?;
    let callsign = r.text(CALLSIGN, 1, 15)?;
    let seq = r.int(0, 65_535)?;
    let time = r.int(-1, 86_400)?;
    let lat = r.int(-9_000_000, 9_000_000)?;
    let lon = r.int(-18_000_000, 18_000_000)?;
    let alt = r.int(-1_000, 50_000)?;
    let mut extra = Map::new();
    if time >= 0 {
        extra.insert("time_utc".into(), format!("{:02}:{:02}:{:02}", time / 3600, time / 60 % 60, time % 60).into());
    }
    if sensors {
        for i in 0..r.int(1, 4)? {
            let [named, valued] = r.flags::<2>()?;
            let mut s = Map::new();
            if named {
                s.insert("name".into(), r.text(NAME, 1, 20)?.into());
            }
            if valued {
                let values = match r.bits(2)? {
                    0 => r.text(TEXT, 0, 255)?.into(),
                    1 => (0..r.int(1, 4)?).map(|_| r.whole().map(Value::from)).collect::<Option<Value>>()?,
                    2 => (0..r.int(1, 4)?).map(|_| r.real().map(Value::from)).collect::<Option<Value>>()?,
                    _ => r.flags::<8>()?.into_iter().map(Value::from).collect(),
                };
                s.insert("values".into(), values);
            }
            extra.insert(format!("sensor_{i}"), s.into());
        }
    }
    let mut t = Telemetry {
        model: "Horus v3".into(),
        serial: callsign,
        frame: seq as u32,
        lat: Some(lat as f64 / 1e5),
        lon: Some(lon as f64 / 1e5),
        // -1000 m: no altitude.
        alt_m: (alt > -1_000).then_some(alt as f64),
        ..Default::default()
    };
    if speed {
        t.speed_ms = Some(r.int(0, 512)? as f64 / 3.6);
    }
    if sats {
        t.sats = Some(r.int(0, 31)? as u8);
    }
    if climb {
        t.climb_ms = Some(r.int(-32_767, 32_767)? as f64 / 100.0);
    }
    if pressure {
        t.pressure_hpa = Some(r.int(0, 12_000)? as f64 / 10.0);
    }
    if temps {
        let has = r.flags::<4>()?;
        for (k, key) in ["internal", "ext_temperature_c", "temperature_custom1_c", "temperature_custom2_c"].into_iter().enumerate() {
            if has[k] {
                let c = r.int(-1023, 1023)? as f64 / 10.0;
                if k == 0 {
                    t.temperature_c = Some(c);
                } else {
                    extra.insert(key.into(), c.into());
                }
            }
        }
    }
    if humidity {
        t.humidity_pct = Some(r.int(0, 100)? as f64);
    }
    if volts {
        let has = r.flags::<4>()?;
        for (k, key) in ["battery", "solar_v", "custom1_v", "custom2_v"].into_iter().enumerate() {
            if has[k] {
                let v = r.int(0, 16_383)? as f64 / 1000.0;
                if k == 0 {
                    t.battery_v = Some(v);
                } else {
                    extra.insert(key.into(), v.into());
                }
            }
        }
    }
    if counts {
        let n = r.int(1, 8)?;
        extra.insert("counts".into(), (0..n).map(|_| r.whole().map(Value::from)).collect::<Option<Value>>()?);
    }
    if power_save {
        extra.insert("gnss_power_save".into(), json!(POWER_SAVE[r.int(0, 5)? as usize]));
    }
    if custom {
        let n = r.int(0, 255)? as usize;
        t.custom_hex = Some(r.octets(n)?.iter().map(|b| format!("{b:02X}")).collect());
    }
    t.extra = extra;
    Some(t)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// horusdemodlib's own v3 example packet (`checksums.py` tests; CRC first, then the payload).
    pub(crate) const PUBLISHED: &str = "D1A23A8A1917967D079F0211400A897DE545974799257C11140063FFD453F83178000000000000000000000000000000";

    pub(crate) fn published() -> Vec<u8> {
        hex(PUBLISHED)
    }

    #[test]
    fn published_packet() {
        let p = published();
        let t = parse(&p[2..]).expect("decodes");
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("Horus v3", "4FSKTEST-V3", 42));
        assert_eq!((t.lat, t.lon, t.alt_m), (Some(-34.72076), Some(138.69279), Some(93.0)));
        assert_eq!((t.speed_ms, t.sats, t.climb_ms), (Some(0.0), Some(12), Some(-0.05)));
        assert_eq!((t.temperature_c, t.battery_v), (Some(32.0), Some(3.166)));
        assert_eq!(t.extra["time_utc"], "05:23:58");
    }

    /// Every field type, as encoded by an independent ASN.1 tool (asn1tools, UPER) from the schema.
    #[test]
    fn every_field() {
        let p = hex("7ff78561cc75200b04d2587894ffdb5e607a8660bf2a27a689ee2808600feb20701fe020781fc1391058b45de85011cb50018244beff87eb89aa6c37c33910042020e06030d40c0806ac");
        let t = parse(&p).expect("decodes");
        assert_eq!((t.serial.as_str(), t.frame, t.lat, t.lon, t.alt_m), ("VK5ARG-9", 1234, Some(-34.95123), Some(138.52456), Some(25_123.0)));
        assert!((t.speed_ms.unwrap() - 10.0).abs() < 1e-9);
        assert_eq!((t.sats, t.climb_ms, t.pressure_hpa, t.humidity_pct), (Some(9), Some(-5.12), Some(101.3), Some(55.0)));
        assert_eq!((t.temperature_c, t.battery_v), (Some(-40.5), Some(3.3)));
        assert_eq!(t.custom_hex.as_deref(), Some("01AB"));
        let e = Value::Object(t.extra);
        assert_eq!(e["time_utc"], "12:34:56");
        assert_eq!((e["ext_temperature_c"].as_f64(), e["solar_v"].as_f64()), (Some(21.7), Some(4.1)));
        assert_eq!(e["counts"], json!([7, 100_000]));
        assert_eq!(e["gnss_power_save"], "tracking");
        assert_eq!(e["sensor_0"], json!({"name": "geiger", "values": [12, -3]}));
        assert_eq!(e["sensor_1"], json!({"values": [0.5, -2.25]}));
        assert_eq!(e["sensor_2"], json!({"name": "flags", "values": [true, false, true, false, false, false, false, true]}));
        assert_eq!(e["sensor_3"], json!({"values": "ok 1"}));
    }

    /// The bare minimum (no time, no fix, no altitude), and the same with the `via` extension.
    #[test]
    fn required_fields_only() {
        for h in ["000564238c5d700070000225510112a8800000", "800564238c5d700070000225510112a8800000010120"] {
            let t = parse(&hex(h)).expect("decodes");
            assert_eq!((t.serial.as_str(), t.frame, t.alt_m), ("N0CALL", 7, None));
            assert!(t.extra.is_empty() && t.sats.is_none());
        }
    }

    #[test]
    fn broken_payloads_are_rejected() {
        let p = published();
        // Cut short inside the required fields.
        assert!(parse(&p[2..8]).is_none());
        // A latitude past the schema's range (every latitude bit set).
        let mut q = hex("000564238c5d700070000225510112a8800000");
        let at = 1 + 11 + 4 + 6 * 6 + 16 + 17;
        for b in at..at + 25 {
            q[b / 8] |= 0x80 >> (b % 8);
        }
        assert!(parse(&q).is_none());
    }
}
