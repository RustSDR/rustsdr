//! Aircraft data link messages around 131–137 MHz: ACARS (AM, 2400 bit/s MSK, ARINC 618) and
//! VDL Mode 2 (D8PSK 31.5 kbit/s with ACARS over AVLC). Settings `{mode: "acars" | "vdl2"}`.
//! Emits `acars` {freq_hz, mode, reg, flight, label, block, msg_no, text, crc_ok, source,
//! icao?, station?} per message, multi-block messages joined; `freq_hz` is the carrier offset
//! from the channel centre, `icao`/`station` the aircraft and ground addresses (VDL2 only).
// shortcut: no positions are taken from the message text (formats differ per label and airline); add parsers for common position-report labels when the map wants them.

pub mod message;
pub mod msk;
pub mod rs;
pub mod vdl2;

use message::Message;
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AcarsPlugin);
}

/// Blocks of a message that wait longer than this for the rest are dropped.
const PARTIAL_S: f64 = 60.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// "acars" or "vdl2".
    pub mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { mode: "acars".into() }
    }
}

enum Rx {
    Acars(msk::Receiver),
    Vdl2(vdl2::Receiver),
}

fn receiver(s: &Settings, rate: f64) -> Result<Rx> {
    match s.mode.as_str() {
        "acars" => Ok(Rx::Acars(msk::Receiver::new(rate))),
        "vdl2" => Ok(Rx::Vdl2(vdl2::Receiver::new(rate))),
        m => Err(Error::InvalidArgument(format!("unknown mode {m}: acars or vdl2"))),
    }
}

struct AcarsPlugin;

impl RxChannelPlugin for AcarsPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "acars", name: "ACARS & VDL2", min_sample_rate: 100_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Channel { rx: receiver(&s, input_rate)?, settings: s, rate: input_rate, secs: 0.0, partial: HashMap::new(), blocks: Vec::new(), bursts: Vec::new() }))
    }
}

struct Channel {
    settings: Settings,
    rate: f64,
    rx: Rx,
    secs: f64,
    /// First blocks of multi-block messages: (joined so far, when the last one came).
    partial: HashMap<String, (Message, f64)>,
    blocks: Vec<(f32, Vec<u8>)>,
    bursts: Vec<(f32, Vec<Vec<u8>>)>,
}

impl Channel {
    /// Joins the blocks of one message; `Some` once it is complete.
    fn join(&mut self, m: Message) -> Option<Message> {
        self.partial.retain(|_, (_, t)| self.secs - *t < PARTIAL_S);
        let key = format!("{}|{}|{}", m.reg, m.label, m.msg_no.get(..3).unwrap_or(""));
        let m = match self.partial.remove(&key) {
            Some((mut first, _)) => {
                first.text += &m.text;
                first.more = m.more;
                first
            }
            None => m,
        };
        if m.more {
            self.partial.insert(key, (m, self.secs));
            return None;
        }
        Some(m)
    }

    fn emit(&mut self, m: Message, crc_ok: bool, source: &str, freq: f32, extra: Value, out: &mut ChannelOutput) {
        let Some(m) = (if crc_ok { self.join(m) } else { Some(m) }) else { return };
        let mut p = json!({
            "freq_hz": freq, "mode": m.mode.to_string(), "reg": m.reg, "flight": m.flight, "label": m.label,
            "block": m.block.to_string(), "msg_no": m.msg_no, "text": m.text, "crc_ok": crc_ok, "source": source,
        });
        if let (Some(p), Value::Object(e)) = (p.as_object_mut(), extra) {
            p.extend(e);
        }
        out.events.push(PluginEvent { source: 0, kind: "acars".into(), payload: p });
    }
}

impl RxChannel for Channel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.secs += iq.len() as f64 / self.rate;
        match &mut self.rx {
            Rx::Acars(rx) => rx.process(iq, &mut self.blocks),
            Rx::Vdl2(rx) => rx.process(iq, &mut self.bursts),
        }
        for (freq, block) in std::mem::take(&mut self.blocks) {
            let Some((m, ok)) = message::decode(&block) else { continue };
            // A failed check is still shown when most characters look right; noise is dropped.
            if ok || block.iter().take_while(|&&c| !matches!(c & 0x7F, 0x03 | 0x17)).filter(|&&c| !message::parity_ok(c)).count() <= 3 {
                self.emit(m, ok, "acars", freq, json!({}), out);
            }
        }
        for (freq, frames) in std::mem::take(&mut self.bursts) {
            for f in frames {
                let Some(a) = vdl2::Avlc::parse(&f) else { continue };
                // shortcut: only frames carrying ACARS become events; XID and ATN (X.25) frames are skipped.
                let Some(block) = a.acars() else { continue };
                // shortcut: the ACARS block inside AVLC is read like the VHF one (SOH optional, BCS optional); the AVLC FCS already vouches for it.
                let mut b = block.strip_prefix(&[message::SOH][..]).unwrap_or(block).to_vec();
                if !b.iter().any(|&c| matches!(c & 0x7F, 0x03 | 0x17)) {
                    b.push(message::ETX);
                }
                b.extend([0, 0]);
                let Some((m, _)) = message::decode(&b) else { continue };
                let hex = |a: u32| format!("{:06X}", a & 0xFF_FFFF);
                let mut extra = json!({});
                for addr in [a.src, a.dst] {
                    match addr >> 24 {
                        vdl2::AIRCRAFT => extra["icao"] = hex(addr).into(),
                        0b100 | 0b101 => extra["station"] = hex(addr).into(),
                        _ => {}
                    }
                }
                self.emit(m, true, "vdl2", freq, extra, out);
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s.mode != self.settings.mode {
            self.rx = receiver(&s, self.rate)?;
        }
        self.settings = s;
        Ok(())
    }
}

/// Signals for tests and the demo radio.
pub mod synth {
    pub use crate::message::{Message, encode};
    use num_complex::Complex32;

    /// ACARS: the AM envelope (carrier 1, MSK audio at 70 % depth) of one block at `rate`.
    pub fn acars_envelope(m: &Message, rate: f64) -> Vec<f32> {
        crate::msk::audio(&encode(m), rate).iter().map(|a| 1.0 + 0.7 * a).collect()
    }

    /// VDL2: a downlink burst from aircraft `icao` to ground station `station` carrying `m`
    /// as ACARS over AVLC, complex baseband at `rate`.
    pub fn vdl2_burst(icao: u32, station: u32, m: &Message, rate: f64) -> Vec<Complex32> {
        use crate::vdl2::{AIRCRAFT, Avlc, GROUND, modulate};
        let info = [&[0xFF, 0xFF, 0x01][..], &encode(m)].concat();
        let f = Avlc { dst: (GROUND << 24) | station, src: (AIRCRAFT << 24) | icao, ground: false, response: false, control: 0x03, info };
        modulate(&[f.encode()], rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn noise(seed: u32) -> impl FnMut() -> f32 {
        let mut x = seed;
        move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (0..4).map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as f32 / u32::MAX as f32 - 0.5
            })
            .sum::<f32>()
                * 1.73
        }
    }

    /// AM at `rate`: envelope on a carrier `offset` Hz off, noise `sigma` per component, padded.
    fn am(env: &[f32], rate: f64, offset: f64, sigma: f32) -> Vec<Complex32> {
        let mut g = noise(0xACA5);
        let pad = std::iter::repeat_n(0.0, (0.1 * rate) as usize);
        pad.clone()
            .chain(env.iter().copied())
            .chain(pad)
            .enumerate()
            .map(|(i, a)| Complex32::from_polar(a, (TAU * offset * i as f64 / rate) as f32 + 0.3) + Complex32::new(g() * sigma, g() * sigma))
            .collect()
    }

    fn decode(iq: &[Complex32], mode: &str, rate: f64) -> Vec<Value> {
        let mut ch = AcarsPlugin.create(json!({ "mode": mode }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    #[test]
    fn acars_round_trip_with_noise_and_offset() {
        let rate = 250_000.0;
        let m = Message::downlink("OY-RSA", "SK1234", "H1", "M01A", "#DFB/PER CRZ FL370 FUEL 12.3");
        for offset in [-500.0, 0.0, 500.0] {
            let ev = decode(&am(&synth::acars_envelope(&m, rate), rate, offset, 0.3), "acars", rate);
            assert_eq!(ev.len(), 1, "{offset}: {ev:?}");
            let p = &ev[0];
            assert_eq!((p["reg"].as_str(), p["flight"].as_str(), p["label"].as_str(), p["msg_no"].as_str()), (Some("OY-RSA"), Some("SK1234"), Some("H1"), Some("M01A")));
            assert_eq!(p["text"], m.text);
            assert_eq!((p["crc_ok"].as_bool(), p["source"].as_str(), p["block"].as_str()), (Some(true), Some("acars"), Some("1")));
            assert!((p["freq_hz"].as_f64().unwrap() - offset).abs() < 50.0, "{p}");
        }
    }

    #[test]
    fn acars_multi_block_message_is_joined() {
        let rate = 125_000.0;
        let first = Message { more: true, ..Message::downlink("D-ARSD", "LH08VX", "H1", "M02A", "PART ONE, ") };
        let second = Message { block: '2', msg_no: "M02B".into(), ..Message::downlink("D-ARSD", "LH08VX", "H1", "M02B", "PART TWO") };
        let env: Vec<f32> = [synth::acars_envelope(&first, rate), vec![1.0; 5_000], synth::acars_envelope(&second, rate)].concat();
        let ev = decode(&am(&env, rate, 120.0, 0.1), "acars", rate);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["text"], "PART ONE, PART TWO");
    }

    #[test]
    fn vdl2_acars_through_the_channel() {
        let rate = 250_000.0;
        let m = Message::downlink("OY-RSA", "SK1234", "H1", "M03A", "POS N55240E012150 FL070");
        let burst = synth::vdl2_burst(0x45AC2D, 0x10_2030, &m, rate);
        let iq = am(&[], rate, 0.0, 0.0).into_iter().chain(crate::vdl2::tests::channel(&burst, rate, -900.0, 0.05)).collect::<Vec<_>>();
        let ev = decode(&iq, "vdl2", rate);
        assert_eq!(ev.len(), 1, "{ev:?}");
        let p = &ev[0];
        assert_eq!((p["icao"].as_str(), p["station"].as_str(), p["source"].as_str()), (Some("45AC2D"), Some("102030"), Some("vdl2")));
        assert_eq!((p["reg"].as_str(), p["flight"].as_str(), p["text"].as_str()), (Some("OY-RSA"), Some("SK1234"), Some(m.text.as_str())));
        assert!((p["freq_hz"].as_f64().unwrap() + 900.0).abs() < 60.0, "{p}");
    }

    #[test]
    fn settings_and_conformance() {
        assert!(AcarsPlugin.create(json!({ "mode": "hfdl" }), 1e6).is_err());
        let mut ch = AcarsPlugin.create(Value::Null, 1e6).unwrap();
        assert_eq!(ch.settings(), json!({ "mode": "acars" }));
        ch.set_settings(json!({ "mode": "vdl2" })).unwrap();
        assert_eq!(ch.settings()["mode"], "vdl2");
        sdr_plugin_api::test_rx_channel(&AcarsPlugin);
    }
}
