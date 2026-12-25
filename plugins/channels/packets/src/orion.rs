//! Badger Meter ORION Endpoint water meters, model GIF2020OCECNA (902–928 MHz, hopping over 50
//! channels 400 kHz apart from 904.56 MHz, a new channel every 150 s): 2-FSK at 200 kbit/s (5 µs a
//! bit), too fast for the 433/868 MHz decoder, which reads the 100 kbit/s GIF2014W-OSE. Preamble
//! AAAA, sync EC62EC62, then 23 bytes XOR the IBM (PN9) whitening sequence: length 0x14, 4 zero
//! bytes, serial 32 LE, flags 24 (bit 5 of the middle byte = leak), reading 32 LE and the reading at
//! the day's start 32 LE (×10 gallons), 0x10, CRC-16 (0x8005, init FFFF) over all 23 = 0.
//!
//! The ID is the serial as the frame gives it; the serial range tells the endpoint model. Values as
//! the 433/868 MHz decoder's `badger_orion_endpoint`: `model`, `volume_gal`, `day_start_gal`, `leak`.
//!
//! shortcut: the deviation is not known; the receiver assumes ±100 kHz. Check with a recording.

use crate::phy::{Fsk, Grab, pn9};
use crate::{bytes_msb, crc_failed, no_settings};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_dsp::crc::crc16;
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

pub const MIN_RATE: f64 = 1.6e6;
const BIT_RATE: f64 = 200e3;
const DEV: f64 = 100e3;
const SYNC: u64 = 0xEC62_EC62;
const PROTOCOL: &str = "badger_orion_endpoint";

/// Bytes after the sync.
const LEN: usize = 23;

pub struct Rx {
    fsk: Fsk,
    grab: Grab,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            fsk: Fsk::new(rate, 0.0, BIT_RATE, DEV),
            grab: Grab::new(SYNC, 32),
        }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut frames = Vec::new();
        let grab = &mut self.grab;
        self.fsk.process(iq, |b| {
            frames.extend(grab.push(b, |_| 8 * LEN));
            grab.busy()
        });
        for f in frames {
            out.events.push(PluginEvent {
                source: 0,
                kind: "badger_orion".into(),
                payload: decode(&bytes_msb(&f)),
            });
        }
    }

    fn settings(&self) -> Value {
        no_settings()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)
    }
}

/// The 23 whitened bytes after the sync.
pub fn decode(frame: &[u8]) -> Value {
    let b: Vec<u8> = frame.iter().zip(pn9(LEN)).map(|(x, k)| x ^ k).collect();
    if b.len() != LEN || crc16(&b, 0x8005, 0xFFFF) != 0 {
        return crc_failed(PROTOCOL);
    }
    let le = |r: &[u8]| r.iter().rev().fold(0u32, |a, &x| a << 8 | x as u32);
    let id = le(&b[5..9]);
    let model = match id / 1_000_000 {
        30..=59 => "ME or SE",
        60..=69 => "Mobile M",
        70..=89 => "Classic (CE)",
        110..=119 => "LTE",
        120..=129 => "LTE-M or LTE-MS",
        130..=139 => "C or CS",
        140..=148 => "HLA",
        149 => "HLC",
        150..=159 => "HLB",
        160..=169 => "HLD",
        170..=179 => "HLFX",
        180..=189 => "HLG",
        _ => "unknown",
    };
    let volume = le(&b[12..16]) as u64 * 10;
    let leak = b[10] & 0x20 != 0;
    let mut p = json!({
        "protocol": PROTOCOL,
        "id": id.to_string(),
        "crc_ok": true,
        "model": model,
        "volume_gal": volume,
        "leak": leak,
        "summary": format!("Water meter ({model}) · {volume} gal{}", if leak { " · leak" } else { "" }),
    });
    let day = le(&b[16..20]);
    if day != 0 {
        p["day_start_gal"] = json!(day as u64 * 10);
    }
    p
}

pub mod synth {
    use super::*;
    use crate::phy::bits_of;

    /// The 23 whitened bytes after the sync: `serial`, `flags` (bit 5 of the middle byte = leak),
    /// the reading and the day's starting reading in units of 10 gallons.
    pub fn frame(serial: u32, flags: [u8; 3], reading: u32, day_start: u32) -> Vec<u8> {
        let mut b = vec![0x14, 0, 0, 0, 0];
        b.extend(serial.to_le_bytes());
        b.extend(flags);
        b.extend(reading.to_le_bytes());
        b.extend(day_start.to_le_bytes());
        b.push(0x10);
        b.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        b.iter().zip(pn9(LEN)).map(|(x, k)| x ^ k).collect()
    }

    /// Symbols on air: preamble, sync, `frame` and a trailing byte.
    pub fn syms(frame: &[u8]) -> Vec<bool> {
        bits_of(0xAAAA_AAAA, 32)
            .chain(bits_of(SYNC, 32))
            .chain(frame.iter().flat_map(|&x| bits_of(x as u64, 8)))
            .chain(bits_of(0, 8))
            .collect()
    }

    /// Instantaneous frequency (Hz) of `frame` sent at `rate`.
    pub fn freq(frame: &[u8], rate: f64) -> Vec<f32> {
        crate::phy::synth::fsk(&syms(frame), BIT_RATE, rate, DEV, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phy::synth;

    /// A frame heard from an ORION Endpoint (the same layout at half the rate), after the sync.
    const FRAME: [u8; 23] = [
        0xEB, 0xE1, 0x1D, 0x9A, 0xED, 0x6D, 0x4A, 0x4D, 0xE8, 0x71, 0x93, 0x3A, 0x78, 0x23, 0x57,
        0x0A, 0xAE, 0xCE, 0x2D, 0xD8, 0x7D, 0x3F, 0x4E,
    ];

    fn events(frame: &[u8], invert: bool) -> Vec<Value> {
        let rate = MIN_RATE;
        let syms: Vec<bool> = super::synth::syms(frame).into_iter().map(|s| s ^ invert).collect();
        let iq = synth::noisy(
            &synth::iq(&synth::fsk(&syms, BIT_RATE, rate, DEV, None), rate, 30e3),
            4000,
            0.2,
            5,
        );
        let mut rx = Rx::new(rate);
        let mut out = ChannelOutput::default();
        rx.process(&iq, &mut out);
        assert!(out.events.iter().all(|e| e.kind == "badger_orion"));
        out.events.into_iter().map(|e| e.payload).collect()
    }

    #[test]
    fn synth_builds_the_heard_frame() {
        assert_eq!(super::synth::frame(40_466_920, [0x0B, 0x41, 0x03], 46_088, 46_074), FRAME);
        let leak = decode(&super::synth::frame(1, [0, 0x20, 0], 5, 0));
        assert_eq!((leak["leak"].as_bool(), leak["volume_gal"].as_u64(), leak.get("day_start_gal")), (Some(true), Some(50), None));
    }

    #[test]
    fn meter_reading_through_the_receiver() {
        for invert in [false, true] {
            let ev = events(&FRAME, invert);
            assert_eq!(ev.len(), 1, "{ev:?}");
            let p = &ev[0];
            assert_eq!(
                (
                    p["protocol"].as_str(),
                    p["id"].as_str(),
                    p["crc_ok"].as_bool(),
                    p["model"].as_str()
                ),
                (
                    Some(PROTOCOL),
                    Some("40466920"),
                    Some(true),
                    Some("ME or SE")
                )
            );
            assert_eq!(
                (
                    p["volume_gal"].as_u64(),
                    p["day_start_gal"].as_u64(),
                    p["leak"].as_bool()
                ),
                (Some(460_880), Some(460_740), Some(false))
            );
        }
        let mut bad = FRAME;
        bad[22] ^= 1;
        assert_eq!(events(&bad, false), vec![crc_failed(PROTOCOL)]);
    }
}
