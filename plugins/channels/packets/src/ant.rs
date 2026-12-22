//! ANT / ANT+: 1 Mbit/s GFSK (±160 kHz), ANT+ on 2457 MHz. After an 0xAA or 0x55 preamble come
//! 17 bytes, MSB first: network key (16-bit, little endian; 0xC5A6 = ANT+), device number (16-bit,
//! little endian), device type (bit 7: pairing), transmission type, length, an 8-byte data page
//! and CRC-16 (0x1021 from 0xFFFF; over all 17 bytes it leaves 0).
//!
//! The ANT+ profiles' pages are read where their layout is published: heart rate (type 120),
//! bike speed and cadence (121, 122, 123), temperature (25) and power (11). Other devices are
//! listed as device type, page number and the page in hex.
//!
//! Privacy: the device number becomes "device #N" (see [`crate::Labels`]); pages that carry a
//! serial number are never shown in hex.

use crate::phy::{Fsk, Hunt};
use crate::{Labels, bytes_msb, hex, no_settings};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_dsp::crc::crc16;
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// 4 samples a bit (at 2.4 the short preamble is lost too often).
pub const MIN_RATE: f64 = 4e6;
pub const MAX_RATE: f64 = 5e6;
pub const BIT_RATE: f64 = 1e6;
pub const DEV: f64 = 160e3;
pub const ANT_PLUS_KEY: u16 = 0xC5A6;
const LEN: usize = 17;

pub struct Rx {
    fsk: Fsk,
    hunt: Hunt,
    labels: Labels,
    /// The last (event time, revolutions) per device, type and kind, for speeds and cadences.
    last: HashMap<(u16, u8, u8), (u16, u16)>,
    /// The install's salt for a stable device ID (setting `stable_salt`, as the Bluetooth decoder).
    stable: Option<[u8; 16]>,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            fsk: Fsk::new(rate, 0.0, BIT_RATE, DEV),
            hunt: Hunt::new(8, 0, 8 * LEN),
            labels: Labels::default(),
            last: HashMap::new(),
            stable: None,
        }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut frames = Vec::new();
        self.hunt.process(&mut self.fsk, iq, |b| {
            let f = bytes_msb(b);
            (crc16(&f, 0x1021, 0xFFFF) == 0).then(|| {
                frames.push(f);
                8 * LEN
            })
        });
        for f in frames {
            let mut payload = decode(&f, &mut self.labels, &mut self.last);
            // Devices with readings: a stable ID for Home Assistant, never the device number.
            if let Some(k) = &self.stable
                && payload["values"].as_object().is_some_and(|v| !v.is_empty())
            {
                payload["stable_id"] = json!(crate::ble::stable_id(k, &[f[2], f[3], f[4] & 0x7F]));
            }
            out.events.push(PluginEvent {
                source: 0,
                kind: "ant".into(),
                payload,
            });
        }
    }

    fn settings(&self) -> Value {
        no_settings()
    }

    /// `"stable_salt": "<32 hex digits>"` turns the stable ID on, anything else there off.
    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)?;
        if let Some(s) = v.get("stable_salt") {
            self.stable = s.as_str().and_then(crate::ble::salt);
        }
        Ok(())
    }
}

fn type_name(t: u8) -> Option<&'static str> {
    Some(match t {
        120 => "heart rate monitor",
        121 => "bike speed and cadence sensor",
        122 => "bike cadence sensor",
        123 => "bike speed sensor",
        25 => "temperature sensor",
        11 => "bike power meter",
        _ => return None,
    })
}

/// Revolutions per minute since the last (event time in 1/1024 s, revolution count) of this
/// device's `kind`; `None` without a new event.
fn rpm(
    last: &mut HashMap<(u16, u8, u8), (u16, u16)>,
    key: (u16, u8, u8),
    time: u16,
    revs: u16,
) -> Option<f64> {
    if last.len() > 10_000 {
        last.clear();
    }
    let (t0, r0) = last.insert(key, (time, revs))?;
    let dt = time.wrapping_sub(t0);
    (dt != 0)
        .then(|| (revs.wrapping_sub(r0) as f64 * 60.0 * 1024.0 / dt as f64 * 10.0).round() / 10.0)
}

/// The event for a frame whose CRC passed.
pub fn decode(
    f: &[u8],
    labels: &mut Labels,
    last: &mut HashMap<(u16, u8, u8), (u16, u16)>,
) -> Value {
    let key = u16::from_le_bytes([f[0], f[1]]);
    let dev = u16::from_le_bytes([f[2], f[3]]);
    let (ty, tt, d) = (f[4] & 0x7F, f[5], &f[7..15]);
    let le = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
    // Heart rate, speed and cadence pages toggle bit 7 every few messages.
    let page = if matches!(ty, 120 | 122 | 123) {
        d[0] & 0x7F
    } else {
        d[0]
    };
    let mut v = Map::new();
    let mut put = |k: &str, x: Option<f64>| {
        if let Some(x) = x {
            v.insert(k.into(), json!(x));
        }
    };
    match ty {
        120 => {
            put("heart_rate_bpm", Some(d[7] as f64));
            put("beat_count", Some(d[6] as f64));
        }
        121 => {
            put("cadence_rpm", rpm(last, (dev, ty, 0), le(0), le(2)));
            put("wheel_rpm", rpm(last, (dev, ty, 1), le(4), le(6)));
        }
        122 => put("cadence_rpm", rpm(last, (dev, ty, 0), le(4), le(6))),
        123 => put("wheel_rpm", rpm(last, (dev, ty, 1), le(4), le(6))),
        25 if page == 1 => put(
            "temperature_c",
            Some(i16::from_le_bytes([d[6], d[7]]) as f64 / 100.0),
        ),
        11 if page == 0x10 => {
            put("power_w", Some(le(6) as f64));
            put("cadence_rpm", (d[3] != 0xFF).then_some(d[3] as f64));
        }
        _ => {}
    }
    let protocol = if key == ANT_PLUS_KEY { "ANT+" } else { "ANT" };
    let what = type_name(ty).map_or_else(|| format!("device type {ty}"), str::to_string);
    let mut p = json!({
        "protocol": protocol,
        "id": labels.label(&[f[2], f[3], ty]),
        "crc_ok": true,
        "model": what,
        "device_type": ty,
        "transmission_type": tt,
        "page": page,
        "summary": format!("{what} · page {page}"),
    });
    // Common page 81 (product information) and the heart-rate page 2 carry the serial number.
    let serial = page == 81 || (ty == 120 && page == 2);
    if v.is_empty() && !serial && type_name(ty).is_none() {
        p["data_hex"] = json!(hex(d));
    }
    p["values"] = Value::Object(v);
    p
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::phy::bits_of;

    /// The 17 bytes: header, page and CRC.
    pub fn frame(key: u16, dev: u16, ty: u8, tt: u8, page: [u8; 8]) -> Vec<u8> {
        let mut f = [key.to_le_bytes(), dev.to_le_bytes()].concat();
        f.extend([ty, tt, 8]);
        f.extend(page);
        let c = crc16(&f, 0x1021, 0xFFFF);
        f.extend(c.to_be_bytes());
        f
    }

    /// Air bits: preamble (alternating into the first bit) and the frame.
    pub fn bits(frame: &[u8]) -> Vec<bool> {
        let first = frame[0] >> 7 == 1;
        (0..8)
            .map(|i| (i % 2 == 0) == first)
            .chain(frame.iter().flat_map(|&b| bits_of(b as u64, 8)))
            .collect()
    }

    pub fn freq(bits: &[bool], rate: f64) -> Vec<f32> {
        crate::phy::synth::fsk(bits, BIT_RATE, rate, DEV, Some(0.5))
    }

    /// A heart-rate page 4 message: beat count and heart rate.
    pub fn heart_rate(dev: u16, beats: u8, bpm: u8) -> Vec<u8> {
        frame(ANT_PLUS_KEY, dev, 120, 1, [4, 0xFF, 0, 0, 0, 0, beats, bpm])
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    fn run(frames: &[Vec<u8>], rate: f64, off: f64) -> Vec<Value> {
        let mut x = Vec::new();
        for (k, f) in frames.iter().enumerate() {
            let iq = crate::phy::synth::iq(&freq(&bits(f), rate), rate, off);
            x.extend(crate::phy::synth::noisy(&iq, 2000, 0.2, k as u32 + 1));
        }
        let mut rx = Rx::new(rate);
        let mut out = ChannelOutput::default();
        for c in x.chunks(4000) {
            rx.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    #[test]
    fn heart_rate_over_the_air() {
        for (rate, off) in [(4e6, 50e3), (5e6, -30e3)] {
            let ev = run(&[heart_rate(0x1234, 17, 72)], rate, off);
            assert_eq!(ev.len(), 1, "{rate}: {ev:?}");
            let p = &ev[0];
            assert_eq!(
                (p["protocol"].as_str(), p["id"].as_str()),
                (Some("ANT+"), Some("device #1"))
            );
            assert_eq!(p["values"]["heart_rate_bpm"], 72.0);
            assert_eq!(p["model"], "heart rate monitor");
            assert_eq!(p["summary"], "heart rate monitor · page 4");
            assert!(
                !p.to_string().contains("1234") && !p.to_string().contains("4660"),
                "{p}"
            );
        }
    }

    /// With the install's salt a device with readings carries a stable hash, never its number.
    #[test]
    fn stable_id_with_salt() {
        let x = crate::phy::synth::noisy(
            &crate::phy::synth::iq(&freq(&bits(&heart_rate(0x1234, 17, 72)), 4e6), 4e6, 0.0),
            2000,
            0.2,
            1,
        );
        let id = |settings: Value| {
            let mut rx = Rx::new(4e6);
            rx.set_settings(settings).unwrap();
            let mut out = ChannelOutput::default();
            rx.process(&x, &mut out);
            out.events[0].payload["stable_id"].clone()
        };
        let a = id(json!({ "stable_salt": "00112233445566778899aabbccddeeff" }));
        assert_eq!(a.as_str().map(str::len), Some(16));
        assert!(!a.to_string().contains("1234"));
        assert_ne!(
            id(json!({ "stable_salt": "ffeeddccbbaa99887766554433221100" })),
            a
        );
        assert!(id(json!({})).is_null());
    }

    #[test]
    fn bad_crc_gives_nothing() {
        let mut f = heart_rate(0x1234, 17, 72);
        f[10] ^= 0x01;
        assert!(run(&[f], 4e6, 0.0).is_empty());
    }

    /// Two speed messages make a wheel speed; an unknown device type shows its page in hex.
    #[test]
    fn pages() {
        let (mut l, mut last) = (Labels::default(), HashMap::new());
        let speed = |t: u16, r: u16| {
            let [a, b] = t.to_le_bytes();
            let [c, d] = r.to_le_bytes();
            frame(ANT_PLUS_KEY, 7, 123, 1, [0, 0xFF, 0xFF, 0xFF, a, b, c, d])
        };
        assert!(
            decode(&speed(1000, 10), &mut l, &mut last)["values"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        // 3 revolutions in 1024 ticks (1 s): 180 rpm.
        assert_eq!(
            decode(&speed(2024, 13), &mut l, &mut last)["values"]["wheel_rpm"],
            180.0
        );
        let t = decode(
            &frame(ANT_PLUS_KEY, 9, 25, 1, [1, 0xFF, 0, 0, 0, 0, 0x4A, 0x08]),
            &mut l,
            &mut last,
        );
        assert_eq!(t["values"]["temperature_c"], 21.22);
        let o = decode(
            &frame(0x0000, 9, 77, 1, [3, 1, 2, 3, 4, 5, 6, 7]),
            &mut l,
            &mut last,
        );
        assert_eq!(
            (o["protocol"].as_str(), o["data_hex"].as_str()),
            (Some("ANT"), Some("0301020304050607"))
        );
        let s = decode(
            &frame(0x0000, 9, 77, 1, [81, 1, 2, 3, 4, 5, 6, 7]),
            &mut l,
            &mut last,
        );
        assert!(s.get("data_hex").is_none());
    }
}
