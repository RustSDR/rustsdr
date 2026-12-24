//! nRF24L01+ links: Enhanced ShockBurst at 250 kbit/s, 1 or 2 Mbit/s GFSK (the rate is the
//! channel's `preset`), and the older ShockBurst with a payload length the user sets.
//!
//! Air order, all MSB first: preamble 0xAA or 0x55 (it continues into the address's first bit),
//! address 3–5 bytes, the 9-bit packet control field (6-bit payload length, 2-bit PID, no-ack
//! flag; ShockBurst has none), 0–32 payload bytes, CRC-16 (0x1021, from 0xFFFF) or CRC-8 (0x07,
//! from 0xFF) over address, control field and payload. The address is unknown, so every width
//! is tried and the one whose CRC passes is kept.
//!
//! Privacy: the address names a device like a MAC: it becomes "device #N" (see [`crate::Labels`]).
//! Payloads are reported by length only, except MySensors, decoded to its values; wireless
//! keyboards and mice are named by kind only and nothing of their payload is reported.

use crate::Labels;
use crate::phy::{Fsk, Hunt, word};
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::crc::crc16_bits;
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::hash::BuildHasher;

/// 250 kbit/s at 8 samples a bit; the faster rates get more from the host (up to `MAX_RATE`).
pub const MIN_RATE: f64 = 2e6;
/// 2 Mbit/s wants 8 MS/s: a HackRF at 10, 16 or 20 MS/s is decimated to 8–10 MS/s, not below.
pub const MAX_RATE: f64 = 10e6;
/// The rates by preset name: (name, bit rate, peak deviation).
pub const RATES: [(&str, f64, f64); 3] = [
    ("250k", 250e3, 160e3),
    ("1M", 1e6, 160e3),
    ("2M", 2e6, 320e3),
];
/// Address, control field, 32 payload bytes and CRC-16.
const MAX_BITS: usize = 40 + 9 + 256 + 16;

/// One frame whose CRC passed.
#[derive(Debug, PartialEq)]
pub struct Frame {
    pub address: Vec<u8>,
    /// (PID, no-ack) of Enhanced ShockBurst; `None` for ShockBurst.
    pub pcf: Option<(u8, bool)>,
    pub payload: Vec<u8>,
    pub crc_bits: usize,
    /// Symbols from the address to the end of the CRC.
    pub bits: usize,
}

fn bytes(bits: &[bool]) -> Vec<u8> {
    crate::bytes_msb(bits)
}

fn crc8(bits: &[bool]) -> u64 {
    bits.iter().fold(0xFFu8, |c, &b| {
        if (c >> 7 == 1) ^ b {
            (c << 1) ^ 0x07
        } else {
            c << 1
        }
    }) as u64
}

/// The frame starting at `bits[0]` (the address's first bit): Enhanced ShockBurst, then
/// ShockBurst with `fixed` payload bytes if set; CRC-16 before CRC-8, widths 5, 4, 3.
pub fn parse(bits: &[bool], fixed: Option<usize>) -> Option<Frame> {
    for crc_bits in [16, 8] {
        for esb in [true, false] {
            if !esb && fixed.is_none() {
                continue;
            }
            for w in [5, 4, 3] {
                let a = 8 * w;
                let (pcf, n, at) = if esb {
                    let Some(p) = bits.get(a..a + 9) else {
                        continue;
                    };
                    let pcf = (word(&p[6..8]) as u8, p[8]);
                    (Some(pcf), word(&p[..6]) as usize, a + 9)
                } else {
                    (None, fixed.unwrap_or(0), a)
                };
                let (body, end) = (at + 8 * n, at + 8 * n + crc_bits);
                if n > 32 || end > bits.len() {
                    continue;
                }
                let crc = if crc_bits == 16 {
                    crc16_bits(bits[..body].iter().copied(), 0x1021, 0xFFFF) as u64
                } else {
                    crc8(&bits[..body])
                };
                if crc == word(&bits[body..end]) {
                    return Some(Frame {
                        address: bytes(&bits[..a]),
                        pcf,
                        payload: bytes(&bits[at..body]),
                        crc_bits,
                        bits: end,
                    });
                }
            }
        }
    }
    None
}

pub struct Rx {
    fsk: Fsk,
    hunt: Hunt,
    preset: &'static str,
    rate_name: &'static str,
    /// ShockBurst payload length; 0 = Enhanced ShockBurst only.
    fixed: usize,
    labels: Labels,
    /// Addresses heard with CRC-8 (a keyed hash): a CRC-8 frame counts from its second sighting,
    /// as an 8-bit check passes by chance in one burst of noise in 256.
    crc8_seen: HashSet<u64>,
    key: std::collections::hash_map::RandomState,
    /// The install's salt for a stable device ID (setting `stable_salt`, as the Bluetooth decoder).
    stable: Option<[u8; 16]>,
}

impl Rx {
    pub fn with_settings(rate: f64, v: &Value) -> Result<Self> {
        let preset = v["preset"].as_str().unwrap_or("1M");
        let &(name, baud, dev) = RATES.iter().find(|r| r.0 == preset).ok_or_else(|| {
            Error::InvalidArgument(format!("unknown nRF24 rate {preset:?}: 250k, 1M or 2M"))
        })?;
        let fixed = v["shockburst_len"].as_u64().unwrap_or(0);
        if fixed > 32 {
            return Err(Error::InvalidArgument(
                "ShockBurst payloads are 1–32 bytes (0 = off)".into(),
            ));
        }
        Ok(Self {
            fsk: Fsk::new(rate, 0.0, baud, dev),
            hunt: Hunt::new(9, 1, MAX_BITS),
            preset: name,
            rate_name: match name {
                "250k" => "250 kbit/s",
                "1M" => "1 Mbit/s",
                _ => "2 Mbit/s",
            },
            fixed: fixed as usize,
            labels: Labels::default(),
            crc8_seen: HashSet::new(),
            key: Default::default(),
            stable: v["stable_salt"].as_str().and_then(crate::ble::salt),
        })
    }
}

/// Bluetooth LE's advertising access address within the first bits, wherever the hunt locked:
/// adverts are 1 Mbit/s GFSK after a 0xAA/0x55 preamble too, and some pass a CRC-8 by chance.
fn is_ble(bits: &[bool]) -> bool {
    let aa: Vec<bool> = (0..32).map(|i| crate::ble::ACCESS_ADDRESS >> i & 1 == 1).collect();
    let head = &bits[..bits.len().min(48)];
    (0..=8).any(|k| head.windows(24).any(|w| w == &aa[k..k + 24]))
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let fixed = (self.fixed > 0).then_some(self.fixed);
        let mut frames = Vec::new();
        self.hunt.process(&mut self.fsk, iq, |b| {
            if is_ble(b) {
                return None;
            }
            let f = parse(b, fixed)?;
            let n = f.bits;
            frames.push(f);
            Some(n)
        });
        for f in frames {
            if f.crc_bits == 8 {
                if self.crc8_seen.len() > 10_000 {
                    self.crc8_seen.clear();
                }
                if self.crc8_seen.insert(self.key.hash_one(&f.address)) {
                    continue;
                }
            }
            let mut payload = decode(&f, self.rate_name, &mut self.labels);
            // MySensors readings: a stable ID for Home Assistant, never the address.
            if let Some(k) = &self.stable
                && payload["values"].as_object().is_some_and(|v| !v.is_empty())
            {
                payload["stable_id"] = json!(crate::ble::stable_id(k, &f.address));
            }
            out.events.push(PluginEvent {
                source: 0,
                kind: "nrf24".into(),
                payload,
            });
        }
    }

    fn settings(&self) -> Value {
        json!({ "preset": self.preset, "shockburst_len": self.fixed })
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)?;
        if v.get("preset").is_some_and(|p| p != self.preset) {
            return Err(Error::InvalidArgument(
                "the rate is set when the channel is created".into(),
            ));
        }
        let fixed = v["shockburst_len"].as_u64().unwrap_or(self.fixed as u64);
        if fixed > 32 {
            return Err(Error::InvalidArgument(
                "ShockBurst payloads are 1–32 bytes (0 = off)".into(),
            ));
        }
        self.fixed = fixed as usize;
        if let Some(s) = v.get("stable_salt") {
            self.stable = s.as_str().and_then(crate::ble::salt);
        }
        Ok(())
    }
}

/// Logitech Unifying (frame type in byte 1, bytes summing to 0) or a Microsoft mouse (08 90, the
/// XOR of all bytes 0xFF): "keyboard", "mouse" or "keyboard or mouse".
fn input_device(p: &[u8]) -> Option<(&'static str, &'static str)> {
    let sum = p.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    if matches!(p.len(), 5 | 10 | 22) && sum == 0 {
        let kind = match p[1] {
            0xC2 => "mouse",
            0xC1 | 0xD3 => "keyboard",
            0x40 | 0x4F | 0x51 | 0x5F => "keyboard or mouse",
            _ => return None,
        };
        return Some(("Logitech Unifying", kind));
    }
    let xor = p.iter().fold(0u8, |a, b| a ^ b);
    (p.len() == 19 && p[..2] == [0x08, 0x90] && xor == 0xFF).then_some(("Microsoft", "mouse"))
}

const MYS_COMMANDS: [&str; 5] = ["presentation", "set", "request", "internal", "stream"];

/// MySensors (protocol version 2): last, sender, destination, version|signed|length<<3,
/// command|echo|type<<5, value type, sensor, then the value. (node, sensor, command, values).
fn mysensors(p: &[u8]) -> Option<(u8, u8, &'static str, Map<String, Value>)> {
    let [_, sender, _, vl, cmd, ty, sensor, value @ ..] = p else {
        return None;
    };
    if vl & 3 != 2 || value.len() != (vl >> 3) as usize || cmd & 7 > 4 {
        return None;
    }
    let mut values = Map::new();
    let (c, ptype) = (cmd & 7, cmd >> 5);
    let num = |b: &[u8]| -> Option<f64> {
        Some(match (ptype, b) {
            (1, [x, ..]) => *x as f64,
            (2, [a, b, ..]) => i16::from_le_bytes([*a, *b]) as f64,
            (3, [a, b, ..]) => u16::from_le_bytes([*a, *b]) as f64,
            (4, [a, b, c, d, ..]) => i32::from_le_bytes([*a, *b, *c, *d]) as f64,
            (5, [a, b, c, d, ..]) => u32::from_le_bytes([*a, *b, *c, *d]) as f64,
            (7, [a, b, c, d, ..]) => f32::from_le_bytes([*a, *b, *c, *d]) as f64,
            _ => return None,
        })
    };
    if c == 1 {
        let key = match ty {
            0 => "temperature_c",
            1 => "humidity",
            2 => "on",
            3 => "level_pct",
            4 => "pressure_hpa",
            6 => "rain_mm",
            15 => "armed",
            16 => "tripped",
            17 => "power_w",
            18 => "energy_kwh",
            23 => "light_pct",
            38 => "voltage_v",
            39 => "current_a",
            _ => "",
        };
        let key = if key.is_empty() {
            format!("value_type_{ty}")
        } else {
            key.to_string()
        };
        match (num(value), ptype) {
            (Some(x), _) if matches!(ty, 2 | 15 | 16) => _ = values.insert(key, json!(x != 0.0)),
            (Some(x), _) => _ = values.insert(key, json!((x * 100.0).round() / 100.0)),
            (None, 0) => _ = values.insert(key, json!(String::from_utf8_lossy(value))),
            _ => {}
        }
    } else if c == 3
        && *ty == 0
        && let Some(x) = num(value)
    {
        values.insert("battery_pct".into(), json!(x));
    }
    Some((*sender, *sensor, MYS_COMMANDS[c as usize], values))
}

/// The event for a frame: the address as a device label, the payload as a length (or MySensors values).
pub fn decode(f: &Frame, rate: &str, labels: &mut Labels) -> Value {
    let format = if f.pcf.is_some() {
        "Enhanced ShockBurst"
    } else {
        "ShockBurst"
    };
    let mut p = json!({
        "protocol": "nRF24",
        "id": labels.label(&f.address),
        "crc_ok": true,
        "rate": rate,
        "format": format,
        "address_bytes": f.address.len(),
        "crc_bits": f.crc_bits,
    });
    if let Some((maker, kind)) = input_device(&f.payload) {
        p["protocol"] = json!(maker);
        p["kind"] = json!(kind);
        p["summary"] = json!(format!("wireless {kind}"));
    } else if let Some((node, sensor, cmd, values)) = mysensors(&f.payload) {
        p["protocol"] = json!("MySensors");
        p["node"] = json!(node);
        p["sensor"] = json!(sensor);
        p["command"] = json!(cmd);
        p["values"] = Value::Object(values);
        p["summary"] = json!(format!("node {node} sensor {sensor} · {cmd}"));
    } else {
        p["payload_bytes"] = json!(f.payload.len());
        p["summary"] = json!(match f.payload.len() {
            0 => format!("{format} · empty (acknowledgement)"),
            n => format!("{format} · {n}-byte payload"),
        });
    }
    p
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::phy::bits_of;

    /// Air bits: preamble, address, control field (unless `pcf` is `None`: ShockBurst), payload, CRC.
    pub fn bits(address: &[u8], pcf: Option<(u8, bool)>, payload: &[u8], crc16: bool) -> Vec<bool> {
        let msb = |b: &[u8]| {
            b.iter()
                .flat_map(|&x| bits_of(x as u64, 8))
                .collect::<Vec<_>>()
        };
        let mut body = msb(address);
        if let Some((pid, no_ack)) = pcf {
            body.extend(
                bits_of(payload.len() as u64, 6)
                    .chain(bits_of(pid as u64, 2))
                    .chain([no_ack]),
            );
        }
        body.extend(msb(payload));
        let crc: Vec<bool> = if crc16 {
            bits_of(crc16_bits(body.iter().copied(), 0x1021, 0xFFFF) as u64, 16).collect()
        } else {
            bits_of(crc8(&body), 8).collect()
        };
        let first = body[0];
        (0..8)
            .map(|i| (i % 2 == 0) == first)
            .chain(body)
            .chain(crc)
            .collect()
    }

    /// Instantaneous frequency (Hz) of the air bits at `rate`, for preset `preset` (250k, 1M, 2M).
    pub fn freq(bits: &[bool], preset: &str, rate: f64) -> Vec<f32> {
        let &(_, baud, dev) = RATES.iter().find(|r| r.0 == preset).expect("a preset");
        crate::phy::synth::fsk(bits, baud, rate, dev, Some(0.5))
    }

    /// A MySensors set message from `node`, `sensor`: value type `ty`, float `value`.
    pub fn mysensors_float(node: u8, sensor: u8, ty: u8, value: f32) -> Vec<u8> {
        let mut p = vec![node, node, 0, 2 | (5 << 3), 1 | (7 << 5), ty, sensor];
        p.extend(value.to_le_bytes());
        p.push(1);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// Each frame as its own burst between stretches of noise.
    fn run(
        preset: &str,
        fixed: usize,
        rate: f64,
        frames: &[&[bool]],
        off: f64,
        seed: u32,
    ) -> Vec<Value> {
        let mut x = Vec::new();
        for (k, b) in frames.iter().enumerate() {
            x.extend(crate::phy::synth::noisy(
                &crate::phy::synth::iq(&freq(b, preset, rate), rate, off),
                4000,
                0.2,
                seed + k as u32,
            ));
        }
        let mut rx =
            Rx::with_settings(rate, &json!({ "preset": preset, "shockburst_len": fixed })).unwrap();
        let mut out = ChannelOutput::default();
        for c in x.chunks(3000) {
            rx.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    /// CRC-16/CCITT-FALSE and CRC-8 check values for "123456789".
    #[test]
    fn check_values() {
        let b: Vec<bool> = b"123456789"
            .iter()
            .flat_map(|&x| crate::phy::bits_of(x as u64, 8))
            .collect();
        assert_eq!(crc16_bits(b.iter().copied(), 0x1021, 0xFFFF), 0x29B1);
        // CRC-8 (0x07 from 0xFF, unreflected, no final XOR) over bits equals the bytewise form.
        let bytewise = b"123456789".iter().fold(0xFFu8, |mut c, &x| {
            c ^= x;
            for _ in 0..8 {
                c = if c & 0x80 != 0 {
                    (c << 1) ^ 0x07
                } else {
                    c << 1
                };
            }
            c
        });
        assert_eq!(crc8(&b), bytewise as u64);
    }

    /// Every rate and address width over the air, with noise and offset; a corrupt CRC gives nothing.
    #[test]
    fn round_trip_every_rate_and_width() {
        let payload = [0x00, 0x00, 0x00, 0x11, 0x22, 0x33, 0xF0, 0x0F];
        for (k, (preset, rate, w, off)) in [
            ("250k", 2e6, 3, 30e3),
            ("1M", 4e6, 4, -40e3),
            ("2M", 8e6, 5, 60e3),
        ]
        .into_iter()
        .enumerate()
        {
            let addr = &[0xE7, 0xD3, 0xF0, 0x35, 0x77][..w];
            let good = bits(addr, Some((2, false)), &payload, true);
            let ev = run(preset, 0, rate, &[&good], off, k as u32 + 3);
            assert_eq!(ev.len(), 1, "{preset}: {ev:?}");
            let p = &ev[0];
            assert_eq!(
                (
                    p["address_bytes"].as_u64(),
                    p["payload_bytes"].as_u64(),
                    p["crc_bits"].as_u64()
                ),
                (Some(w as u64), Some(8), Some(16)),
                "{p}"
            );
            assert_eq!(p["id"], "device #1");
            assert!(!p.to_string().contains("E7"), "{p}");
            let mut bad = good.clone();
            let n = bad.len();
            bad[n - 3] ^= true;
            assert!(
                run(preset, 0, rate, &[&bad], off, k as u32 + 3).is_empty(),
                "{preset}"
            );
        }
    }

    /// The width search keeps the one whose CRC passes, also for CRC-8 and ShockBurst.
    #[test]
    fn address_width_search() {
        for w in [3, 4, 5] {
            let addr = &[0xC2, 0xC2, 0xC2, 0xC2, 0xC2][..w];
            let b = bits(addr, Some((1, true)), &[1, 2, 3], true);
            let f = parse(&b[8..], None).unwrap();
            assert_eq!(
                (f.address.len(), f.pcf, f.payload.as_slice()),
                (w, Some((1, true)), &[1u8, 2, 3][..])
            );
            let b = bits(addr, Some((0, false)), &[9; 7], false);
            assert_eq!(
                parse(&b[8..], None).map(|f| (f.address.len(), f.crc_bits)),
                Some((w, 8))
            );
            let b = bits(addr, None, &[5; 6], true);
            assert_eq!(parse(&b[8..], None), None);
            assert_eq!(
                parse(&b[8..], Some(6)).map(|f| (f.address.len(), f.pcf, f.payload)),
                Some((w, None, vec![5; 6]))
            );
        }
    }

    /// A long burst of random symbols (another 2.4 GHz signal) reports nothing.
    #[test]
    fn random_bursts_report_nothing() {
        let mut x = 1u32;
        let junk: Vec<bool> = (0..40_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x & 1 == 1
            })
            .collect();
        assert_eq!(run("2M", 4, 8e6, &[&junk], 0.0, 1), Vec::<Value>::new());
    }

    /// Bluetooth LE adverts (1 Mbit/s GFSK after a 0xAA/0x55 preamble too) are not nRF24 frames,
    /// however many pass a CRC by chance: on air 2 of 9 "frames" on 2426 MHz were adverts.
    #[test]
    fn bluetooth_adverts_are_not_nrf24() {
        let mut x = 7u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        };
        let adverts: Vec<Vec<bool>> = (0..300)
            .map(|_| {
                let ad: Vec<u8> = (0..(rnd() % 20 + 4)).map(|_| rnd()).collect();
                crate::ble::synth::bits(&crate::ble::synth::adv(0, [rnd(), rnd(), rnd(), rnd(), rnd(), rnd()], true, &ad), 38)
            })
            .collect();
        let refs: Vec<&[bool]> = adverts.iter().map(Vec::as_slice).collect();
        assert_eq!(run("1M", 0, 4e6, &refs, 0.0, 3), Vec::<Value>::new());
    }

    /// CRC-8 frames count from the second time an address is heard.
    #[test]
    fn crc8_needs_two_sightings() {
        let one = bits(&[0x12, 0x34, 0x56], Some((0, false)), &[7; 4], false);
        assert_eq!(run("1M", 0, 4e6, &[&one], 0.0, 9).len(), 0);
        let ev = run("1M", 0, 4e6, &[&one, &one], 0.0, 9);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["crc_bits"], 8);
    }

    /// With the install's salt MySensors readings carry a stable hash of the address; nothing else does.
    #[test]
    fn stable_id_with_salt() {
        let rate = 4e6;
        let air = |payload: &[u8], seed| {
            let b = bits(&[1, 2, 3, 4, 5], Some((0, false)), payload, true);
            crate::phy::synth::noisy(
                &crate::phy::synth::iq(&freq(&b, "1M", rate), rate, 0.0),
                4000,
                0.2,
                seed,
            )
        };
        let mut rx = Rx::with_settings(
            rate,
            &json!({ "preset": "1M", "stable_salt": "00112233445566778899aabbccddeeff" }),
        )
        .unwrap();
        let mut out = ChannelOutput::default();
        rx.process(&air(&mysensors_float(5, 1, 0, 21.5), 1), &mut out);
        rx.process(&air(&[0x11, 0x22, 0x33], 2), &mut out);
        assert_eq!(out.events.len(), 2, "{:?}", out.events);
        assert_eq!(
            out.events[0].payload["stable_id"].as_str().map(str::len),
            Some(16)
        );
        assert!(out.events[1].payload.get("stable_id").is_none());
    }

    #[test]
    fn mysensors_values_and_input_devices() {
        let mut l = Labels::default();
        let f = |payload: Vec<u8>| Frame {
            address: vec![1, 2, 3, 4, 5],
            pcf: Some((0, false)),
            payload,
            crc_bits: 16,
            bits: 0,
        };
        let p = decode(&f(mysensors_float(5, 1, 0, 21.5)), "250 kbit/s", &mut l);
        assert_eq!(
            (
                p["protocol"].as_str(),
                p["values"]["temperature_c"].as_f64()
            ),
            (Some("MySensors"), Some(21.5)),
            "{p}"
        );
        assert_eq!(p["summary"], "node 5 sensor 1 · set");
        // A wrong protocol version is just a payload.
        let mut bad = mysensors_float(5, 1, 0, 21.5);
        bad[3] = 1 | (5 << 3);
        assert_eq!(decode(&f(bad), "", &mut l)["payload_bytes"], 12);
        // A Logitech mouse frame (bytes sum to 0): kind only, no payload or length.
        let mut m = vec![0x00, 0xC2, 0, 0, 0x10, 0xF0, 0xFF, 0, 0, 0];
        m[9] = 0u8.wrapping_sub(m.iter().fold(0u8, |a, b| a.wrapping_add(*b)));
        let p = decode(&f(m.clone()), "2 Mbit/s", &mut l);
        assert_eq!(
            (p["protocol"].as_str(), p["kind"].as_str()),
            (Some("Logitech Unifying"), Some("mouse"))
        );
        assert!(
            p.get("payload_bytes").is_none() && !p.to_string().contains("F0"),
            "{p}"
        );
        m[9] ^= 1;
        assert_eq!(decode(&f(m), "", &mut l)["protocol"], "nRF24");
    }
}
