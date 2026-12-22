//! Bluetooth LE advertising (Core Specification, Vol 6 Part B): 1 Mbit/s GFSK (BT 0.5, ±250 kHz),
//! preamble, access address 0x8E89BED6, whitened PDU and CRC-24, all LSB first. The receiver
//! de-whitens with the seeds of channels 37, 38 and 39 and keeps the one whose CRC passes, so it
//! works on whichever advertising channel it is placed.
//!
//! Device addresses are never reported: each becomes "device #N" (see [`crate::Labels`]).

use crate::phy::{Fsk, Grab};
use crate::{Labels, bytes_lsb, no_settings};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

pub const MIN_RATE: f64 = 4e6;
pub const ACCESS_ADDRESS: u32 = 0x8E89_BED6;
const BIT_RATE: f64 = 1e6;
const DEV: f64 = 250e3;
const CHANNELS: [u8; 3] = [37, 38, 39];

fn lsb_bits(v: u64, n: usize) -> impl Iterator<Item = bool> {
    (0..n).map(move |i| (v >> i) & 1 == 1)
}

/// Whitening sequence: 7-bit LFSR x^7 + x^4 + 1; position 0 starts at 1 and positions 1–6 hold
/// the channel index, MSB in position 1. Each output is position 6, which is fed back into
/// position 0 and XORed into position 4.
pub fn whitening(channel: u8) -> impl Iterator<Item = bool> {
    let mut reg: u8 = 1 | (0..6).fold(0, |a, k| a | (((channel >> (5 - k)) & 1) << (k + 1)));
    std::iter::from_fn(move || {
        let out = reg >> 6 & 1;
        reg = (reg << 1) & 0x7F;
        reg ^= out | out << 4;
        Some(out == 1)
    })
}

/// CRC-24, x^24+x^10+x^9+x^6+x^4+x^3+x+1, over bits in air order; the register is preset to
/// `init` (0x555555 on advertising channels). Returns the register: position 23 is sent first.
pub fn crc24(bits: &[bool], init: u32) -> u32 {
    let mut r = init;
    for &b in bits {
        let fb = b ^ (r >> 23 & 1 == 1);
        r = (r << 1) & 0xFF_FFFF;
        if fb {
            r ^= 0x00_065B;
        }
    }
    r
}

fn crc_bits(r: u32) -> impl Iterator<Item = bool> {
    (0..24).rev().map(move |i| (r >> i) & 1 == 1)
}

/// PDU length byte under each channel's whitening (header bits 8–15).
fn length(bits: &[bool], channel: u8) -> usize {
    let h: Vec<bool> = bits[..16]
        .iter()
        .zip(whitening(channel))
        .map(|(b, w)| b ^ w)
        .collect();
    bytes_lsb(&h)[1] as usize
}

/// The channel whose de-whitened PDU (complete in `bits`) passes the CRC.
fn channel(bits: &[bool]) -> Option<u8> {
    CHANNELS.iter().copied().find(|&c| {
        let n = 16 + 8 * length(bits, c);
        bits.len() == n + 24 && {
            let d: Vec<bool> = bits.iter().zip(whitening(c)).map(|(b, w)| b ^ w).collect();
            crc_bits(crc24(&d[..n], 0x55_5555)).eq(d[n..].iter().copied())
        }
    })
}

/// Each channel's whitening gives another length; the frame ends at the first one whose CRC
/// passes. Lengths no channel can still reach end the hunt (nothing is reported).
fn need(bits: &[bool]) -> usize {
    if bits.len() < 16 {
        return 16;
    }
    if channel(bits).is_some() {
        return bits.len();
    }
    CHANNELS
        .iter()
        .map(|&c| 16 + 8 * length(bits, c) + 24)
        .filter(|&n| n > bits.len())
        .min()
        .unwrap_or(0)
}

pub struct Rx {
    fsk: Fsk,
    grab: Grab,
    labels: Labels,
    /// Only `remote_id` events (the Drones card), no `ble_adv`.
    remote_id_only: bool,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        let sync = crate::phy::word(&lsb_bits(ACCESS_ADDRESS as u64, 32).collect::<Vec<_>>());
        Self {
            fsk: Fsk::new(rate, 0.0, BIT_RATE, DEV),
            grab: Grab::new(sync, 32),
            labels: Labels::default(),
            remote_id_only: false,
        }
    }

    /// The drone Remote ID receiver: the same adverts, reported only when they carry Remote ID.
    pub fn remote_id(rate: f64) -> Self {
        Self {
            remote_id_only: true,
            ..Self::new(rate)
        }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut frames = Vec::new();
        let grab = &mut self.grab;
        self.fsk.process(iq, |b| {
            frames.extend(grab.push(b, need));
            grab.busy()
        });
        for f in frames {
            let Some(c) = channel(&f) else { continue };
            let d: Vec<bool> = f.iter().zip(whitening(c)).map(|(b, w)| b ^ w).collect();
            let payload = decode(&bytes_lsb(&d[..d.len() - 24]), c, &mut self.labels);
            if let Some(mut r) = payload.get("remote_id").cloned() {
                r["source"] = json!("SDR");
                r["transport"] = json!("Bluetooth LE");
                r["device"] = payload["id"].clone();
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "remote_id".into(),
                    payload: r,
                });
            }
            if !self.remote_id_only {
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "ble_adv".into(),
                    payload,
                });
            }
        }
    }

    fn settings(&self) -> Value {
        no_settings()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)
    }
}

/// A few company identifiers from the Bluetooth SIG assigned numbers.
fn company(id: u16) -> String {
    match id {
        0x0006 => "Microsoft".into(),
        0x000D => "Texas Instruments".into(),
        0x004C => "Apple".into(),
        0x0059 => "Nordic Semiconductor".into(),
        0x0075 => "Samsung".into(),
        0x0087 => "Garmin".into(),
        0x00E0 => "Google".into(),
        0x02E5 => "Espressif".into(),
        _ => format!("company 0x{id:04X}"),
    }
}

/// A few 16-bit service UUIDs from the assigned numbers.
fn service(uuid: u16) -> String {
    match uuid {
        0x180D => "Heart Rate".into(),
        0x180F => "Battery".into(),
        0x181A => "Environmental Sensing".into(),
        0xFEAA => "Eddystone".into(),
        0xFD6F => "Exposure Notification".into(),
        0xFFFA => "ASTM Remote ID".into(),
        _ => format!("UUID 0x{uuid:04X}"),
    }
}

const PDU_TYPES: [&str; 8] = [
    "ADV_IND",
    "ADV_DIRECT_IND",
    "ADV_NONCONN_IND",
    "SCAN_REQ",
    "SCAN_RSP",
    "CONNECT_IND",
    "ADV_SCAN_IND",
    "ADV_EXT_IND",
];

/// Decodes an advertising PDU (header + payload) heard on `channel`.
pub fn decode(pdu: &[u8], channel: u8, labels: &mut Labels) -> Value {
    let ty = (pdu[0] & 0x0F) as usize;
    let random = pdu[0] & 0x40 != 0;
    let body = &pdu[2..];
    let name = PDU_TYPES.get(ty).copied().unwrap_or("reserved");
    // Where the advertiser's address sits; the other address (if any) is only counted, never shown.
    let adv_at = match ty {
        0..=2 | 4 | 6 => Some(0),
        3 | 5 => Some(6),
        _ => None,
    };
    let id = adv_at
        .and_then(|a| body.get(a..a + 6))
        .map_or_else(String::new, |a| labels.label(a));
    let mut p = json!({
        "protocol": "BLE",
        "crc_ok": true,
        "channel": channel,
        "pdu": name,
        "address": if random { "random" } else { "public" },
        "id": id,
    });
    let mut summary = vec![name.to_string()];
    if matches!(ty, 0 | 2 | 4 | 6) {
        let mut services = Vec::new();
        let (mut sd, mut mfg, mut local) = (Vec::new(), None, None);
        let mut ad = body.get(6..).unwrap_or(&[]);
        while let [len, rest @ ..] = ad {
            let len = *len as usize;
            if len == 0 || rest.len() < len {
                break;
            }
            let (t, data) = (rest[0], &rest[1..len]);
            match t {
                0x01 if !data.is_empty() => p["flags"] = json!(data[0]),
                0x02 | 0x03 => services.extend(
                    data.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|u| service(u16::from_le_bytes([u[0], u[1]]))),
                ),
                0x06 | 0x07 => services.extend(
                    data.as_chunks::<16>()
                        .0
                        .iter()
                        .map(|_| "128-bit UUID".to_string()),
                ),
                0x08 | 0x09 => {
                    let n = String::from_utf8_lossy(data).to_string();
                    summary.push(format!("\"{n}\""));
                    p["name"] = json!(n);
                    local = Some(n);
                }
                0x0A if !data.is_empty() => p["tx_power_dbm"] = json!(data[0] as i8),
                0x16 if data.len() >= 2 => {
                    let uuid = u16::from_le_bytes([data[0], data[1]]);
                    if uuid == sdr_remoteid::BLE_UUID
                        && let Some(m) = sdr_remoteid::from_ble_service_data(&data[2..])
                    {
                        p["remote_id"] = sdr_remoteid::to_json(&m);
                    }
                    sd.push((uuid, &data[2..]));
                    services.push(service(uuid))
                }
                0xFF if data.len() >= 2 => {
                    let cid = u16::from_le_bytes([data[0], data[1]]);
                    mfg = Some((cid, &data[2..]));
                    let c = company(cid);
                    // Apple's iBeacon layout: type 0x02, length 0x15.
                    let beacon = data.len() >= 4 && data[..4] == [0x4C, 0x00, 0x02, 0x15];
                    summary.push(if beacon { "iBeacon".into() } else { c.clone() });
                    p["company"] = json!(c);
                }
                _ => {}
            }
            ad = &rest[len..];
        }
        if let Some((model, values)) = crate::ble_sensors::decode(&sd, mfg, local.as_deref()) {
            summary.push(model.into());
            p["model"] = json!(model);
            p["values"] = Value::Object(values);
        }
        summary.extend(services.iter().cloned());
        p["services"] = json!(services);
    }
    p["summary"] = json!(summary.join(" · "));
    p
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::phy::synth as phy;

    /// ADV_IND (or another type with AdvA first) PDU: header, address (LSB first), AD structures.
    pub fn adv(ty: u8, addr: [u8; 6], random: bool, ad: &[u8]) -> Vec<u8> {
        let mut p = vec![ty | if random { 0x40 } else { 0 }, (6 + ad.len()) as u8];
        p.extend(addr);
        p.extend(ad);
        p
    }

    /// Air bits: preamble, access address, whitened PDU and CRC.
    pub fn bits(pdu: &[u8], channel: u8) -> Vec<bool> {
        let data: Vec<bool> = pdu.iter().flat_map(|&b| lsb_bits(b as u64, 8)).collect();
        let crc: Vec<bool> = crc_bits(crc24(&data, 0x55_5555)).collect();
        let aa_lsb = ACCESS_ADDRESS & 1 == 1;
        (0..8)
            .map(|i| (i % 2 == 0) == aa_lsb)
            .chain(lsb_bits(ACCESS_ADDRESS as u64, 32))
            .chain(
                data.into_iter()
                    .chain(crc)
                    .zip(whitening(channel))
                    .map(|(b, w)| b ^ w),
            )
            .collect()
    }

    /// Instantaneous frequency (Hz) of the air bits at `rate`.
    pub fn freq(bits: &[bool], rate: f64) -> Vec<f32> {
        phy::fsk(bits, BIT_RATE, rate, DEV, Some(0.5))
    }

    pub fn iq(bits: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        phy::iq(
            &phy::fsk(bits, BIT_RATE, rate, DEV, Some(0.5)),
            rate,
            offset,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn check_values() {
        // CRC-24/BLE (reflected form) check value for "123456789".
        let bits: Vec<bool> = b"123456789"
            .iter()
            .flat_map(|&b| lsb_bits(b as u64, 8))
            .collect();
        let r = crc24(&bits, 0x55_5555);
        assert_eq!(r.reverse_bits() >> 8, 0xC2_5A56);
        // The sequence repeats every 127 bits, and channel 0 would be all zeros but position 0.
        let w: Vec<bool> = whitening(37).take(254).collect();
        assert_eq!(w[..127], w[127..]);
        assert_eq!(w.iter().filter(|&&b| b).count(), 128);
        // Channel 37 = 100101, worked by hand from the register description: outputs 0–2 are
        // positions 6, 5, 4 of the preset (1, 0, 1); from then on each also carries the output
        // three steps earlier, fed into position 4.
        assert_eq!(
            whitening(37).take(7).collect::<Vec<_>>(),
            [true, false, true, true, false, false, false]
        );
    }

    #[test]
    fn decodes_ad_structures_without_addresses() {
        let ad = [
            2, 0x01, 0x06, 5, 0x09, b'T', b'a', b'g', b'1', 3, 0x03, 0x0F, 0x18, 5, 0xFF, 0x4C,
            0x00, 0x12, 0x02,
        ];
        let addr = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let mut l = Labels::default();
        let p = decode(&adv(0, addr, true, &ad), 38, &mut l);
        assert_eq!(p["summary"], "ADV_IND · \"Tag1\" · Apple · Battery");
        assert_eq!(
            (p["id"].as_str(), p["address"].as_str()),
            (Some("device #1"), Some("random"))
        );
        let text = p.to_string().to_lowercase();
        for b in addr {
            assert!(
                !text.contains(&format!("{b:02x}:"))
                    && !text.contains("112233")
                    && !text.contains("665544")
            );
        }
    }

    #[test]
    fn sensor_values() {
        // BTHome v2 service data: battery 74 %, 17.94 °C, 60.72 %.
        let ad = [
            2, 0x01, 0x06, 12, 0x16, 0xD2, 0xFC, 0x40, 0x01, 0x4A, 0x02, 0x02, 0x07, 0x03, 0xB8,
            0x17,
        ];
        let p = decode(
            &adv(0, [1, 2, 3, 4, 5, 6], false, &ad),
            37,
            &mut Labels::default(),
        );
        assert_eq!(p["model"], "bthome");
        assert_eq!(p["values"]["temperature_c"], 17.94);
        assert_eq!(p["summary"], "ADV_IND · bthome · UUID 0xFCD2");
    }

    /// One advert on each channel, GFSK with noise and up to ±60 kHz offset.
    #[test]
    fn round_trip_each_channel() {
        let rate = 4e6;
        let ad = [8, 0x09, b'S', b'e', b'n', b's', b'o', b'r', b'7'];
        for (k, (ch, off)) in [(37, 60e3), (38, -45e3), (39, 0.0)].into_iter().enumerate() {
            let bits = bits(&adv(2, [1, 2, 3, 4, 5, 6], false, &ad), ch);
            let mut x = crate::phy::synth::noisy(&iq(&bits, rate, off), 2000, 0.3, k as u32 + 5);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(5000) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{:?}", out.events);
            let p = &out.events[0].payload;
            assert_eq!(
                (p["crc_ok"].as_bool(), p["channel"].as_u64()),
                (Some(true), Some(ch as u64))
            );
            assert_eq!(p["summary"], "ADV_NONCONN_IND · \"Sensor7\"");
        }
    }

    /// A Remote ID Basic ID advert over the air: `remote_id` from both receivers, `ble_adv` only from the general one.
    #[test]
    fn remote_id_advert() {
        use sdr_remoteid::{Message, ble_ad, encode};
        let rate = 4e6;
        let msg = encode(
            2,
            &Message::BasicId {
                id_type: 1,
                ua_type: 2,
                id: "1596F0000DEMO".into(),
            },
        );
        let bits = bits(&adv(2, [9, 8, 7, 6, 5, 4], true, &ble_ad(1, &msg)), 37);
        let x = crate::phy::synth::noisy(&iq(&bits, rate, 20e3), 2000, 0.2, 3);
        for (mut rx, kinds) in [(Rx::new(rate), 2), (Rx::remote_id(rate), 1)] {
            let mut out = ChannelOutput::default();
            rx.process(&x, &mut out);
            assert_eq!(out.events.len(), kinds, "{:?}", out.events);
            let r = &out
                .events
                .iter()
                .find(|e| e.kind == "remote_id")
                .unwrap()
                .payload;
            assert_eq!(
                (r["id"].as_str(), r["source"].as_str()),
                (Some("1596F0000DEMO"), Some("SDR"))
            );
            assert_eq!(r["device"], "device #1");
        }
    }
}
