//! Aircraft data link messages: ACARS (AM, 2400 bit/s MSK, ARINC 618) and VDL Mode 2 (D8PSK
//! 31.5 kbit/s with ACARS over AVLC) around 131–137 MHz, and ACARS over the Inmarsat Classic Aero
//! P-channel (600 or 1200 bit/s, ground to aircraft) at 1545–1547 MHz and in its T-channel
//! bursts (aircraft to ground, read on the C-band feeder downlink). Settings
//! `{mode: "acars" | "vdl2" | "aero600" | "aero1200"}`.
//! Emits `acars` {freq_hz, mode, reg, flight, label, block, msg_no, text, crc_ok, source,
//! icao?, station?, ges?} per message, multi-block messages joined; `freq_hz` is the carrier offset
//! from the channel centre, `icao`/`station` the aircraft and ground addresses (VDL2; aero gives
//! the aircraft address and the ground earth station `ges`). An ADS-C basic report in a message
//! also emits an `aircraft` event (the ADS-B tracker's shape) so the plane shows on the map.
//! The `hfdl` channel (mode "hfdl") decodes HF Data Link on the dial frequency (USB): ACARS
//! messages as `acars` events with `source` "hfdl", the rest as `hfdl` events {type, gs_id,
//! text, icao?, flight?, lat?, lon?}. Setting `channels_hz` (dial offsets from the channel centre)
//! decodes several HFDL frequencies of one wide capture at once, as dumphfdl does; each event then
//! carries the `channel_hz` it came from.
// shortcut: other position formats in message text (they differ per label and airline) are not read; add parsers for common position-report labels when the map wants them.

pub mod aero;
pub mod hfdl;
pub mod hfdl_pdu;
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
    reg.add_rx_channel(HfdlPlugin);
}

/// Blocks of a message that wait longer than this for the rest are dropped.
const PARTIAL_S: f64 = 60.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// "acars", "vdl2", "aero600" or "aero1200".
    pub mode: String,
    /// HFDL: the dial frequencies to decode, as offsets (Hz) from the channel centre; empty for
    /// the centre alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub channels_hz: Vec<f64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { mode: "acars".into(), channels_hz: Vec::new() }
    }
}

/// One HFDL frequency of the capture: mixed to 0 Hz, then the burst receiver and PDU parser.
struct HfdlChan {
    offset: f64,
    nco: sdr_dsp::Nco,
    buf: Vec<Complex32>,
    rx: hfdl::Receiver,
    parser: hfdl_pdu::Parser,
}

enum Rx {
    Acars(msk::Receiver),
    Vdl2(vdl2::Receiver),
    Hfdl(Vec<HfdlChan>),
    Aero(Box<aero::Receiver>),
}

fn receiver(s: &Settings, rate: f64) -> Result<Rx> {
    match s.mode.as_str() {
        "acars" => Ok(Rx::Acars(msk::Receiver::new(rate))),
        "vdl2" => Ok(Rx::Vdl2(vdl2::Receiver::new(rate))),
        "hfdl" => {
            if s.channels_hz.iter().any(|f| f.abs() > rate / 2.0) {
                return Err(Error::InvalidArgument(format!("an HFDL channel is outside the {:.0} kHz capture", rate / 1e3)));
            }
            let offsets = if s.channels_hz.is_empty() { vec![0.0] } else { s.channels_hz.clone() };
            Ok(Rx::Hfdl(offsets.into_iter().map(|offset| HfdlChan { offset, nco: sdr_dsp::Nco::new(offset, rate), buf: Vec::new(), rx: hfdl::Receiver::new(rate), parser: hfdl_pdu::Parser::default() }).collect()))
        }
        "aero600" => Ok(Rx::Aero(Box::new(aero::Receiver::new(rate, 600.0)))),
        "aero1200" => Ok(Rx::Aero(Box::new(aero::Receiver::new(rate, 1200.0)))),
        m => Err(Error::InvalidArgument(format!("unknown mode {m}: acars, vdl2, hfdl, aero600 or aero1200"))),
    }
}

struct AcarsPlugin;

impl RxChannelPlugin for AcarsPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "acars", name: "ACARS, VDL2 & Inmarsat aero", min_sample_rate: 100_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Channel::boxed(s, input_rate)
    }
}

/// HF Data Link: its own channel (USB on the dial frequency), the same `acars` events.
struct HfdlPlugin;

impl RxChannelPlugin for HfdlPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "hfdl", name: "HFDL", min_sample_rate: 12_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Channel::boxed(Settings { mode: "hfdl".into(), channels_hz: s.channels_hz }, input_rate)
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
    user: Vec<aero::UserData>,
}

impl Channel {
    fn boxed(s: Settings, rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Channel { rx: receiver(&s, rate)?, settings: s, rate, secs: 0.0, partial: HashMap::new(), blocks: Vec::new(), bursts: Vec::new(), user: Vec::new() }))
    }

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
        // An ADS-C position goes on the map, keyed by the aircraft address or else the registration.
        let key = p["icao"].as_str().map(str::to_string).or_else(|| (!m.reg.is_empty()).then(|| format!("~{}", m.reg)));
        if let (Some(icao), Some((lat, lon, alt))) = (key, message::adsc_position(&m.text)) {
            let r4 = |v: f64| (v * 1e4).round() / 1e4;
            let via = if source == "aero" { "Inmarsat".to_string() } else { source.to_uppercase() };
            let a = json!({ "icao": icao, "callsign": (!m.flight.is_empty()).then_some(&m.flight), "lat": r4(lat), "lon": r4(lon), "altitude_ft": alt, "source": via });
            out.events.push(PluginEvent { source: 0, kind: "aircraft".into(), payload: a });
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
            Rx::Hfdl(chans) => {
                let many = !self.settings.channels_hz.is_empty();
                let mut outs = Vec::new();
                for c in chans.iter_mut() {
                    c.buf.clear();
                    c.buf.extend_from_slice(iq);
                    c.nco.mix(&mut c.buf);
                    for b in c.rx.process(&c.buf) {
                        outs.extend(c.parser.parse(&b.payload, b.bps, self.secs).into_iter().map(|o| (b.freq_hz, c.offset, o)));
                    }
                }
                for (freq, channel, o) in outs {
                    let tag = |mut p: Value| {
                        if many {
                            p["channel_hz"] = channel.into();
                        }
                        p
                    };
                    match o {
                        hfdl_pdu::Out::Event(mut p) => {
                            p["freq_hz"] = freq.into();
                            out.events.push(PluginEvent { source: 0, kind: "hfdl".into(), payload: tag(p) });
                        }
                        // The LPDU check already vouches for the block; its BCS is checked too.
                        hfdl_pdu::Out::Acars(block, link) => {
                            if let Some((m, ok)) = message::decode(&block) {
                                self.emit(m, ok, "hfdl", freq, tag(link), out);
                            }
                        }
                    }
                }
            }
            Rx::Aero(rx) => rx.process(iq, &mut self.user),
        }
        for u in std::mem::take(&mut self.user) {
            // ACARS in aero user data: FF FF, SOH, then the block through ETX, BCS and DEL. Each SU
            // passed its CRC, so the BCS is not needed.
            // shortcut: user data that is not ACARS (other ARINC 622 applications) is dropped.
            let Some(b) = u.data.strip_prefix(&[0xFF, 0xFF, message::SOH][..]) else { continue };
            let Some((m, _)) = message::decode(b) else { continue };
            self.emit(m, true, "aero", 0.0, json!({ "icao": format!("{:06X}", u.aes), "ges": format!("{:02X}", u.ges) }), out);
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
        if s.mode != self.settings.mode || s.channels_hz != self.settings.channels_hz {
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

    pub use crate::hfdl_pdu::build as hfdl_pdu;

    /// HFDL: one single-slot burst carrying `payload` at `bps`, complex baseband at `rate`
    /// centred on the burst (the dial frequency is 1440 Hz below).
    pub fn hfdl_burst(payload: &[u8], bps: u32, rate: f64) -> Vec<Complex32> {
        let s = crate::hfdl::SETTINGS.iter().find(|s| s.bps == bps).unwrap_or(&crate::hfdl::SETTINGS[0]);
        crate::hfdl::modulate(payload, s, rate, 0.0)
    }

    /// Inmarsat aero: a P-channel at `bit_rate` carrying `m` as ACARS user data for aircraft
    /// `aes` from ground station `ges`, complex baseband at `rate`.
    pub fn aero_channel(aes: u32, ges: u8, m: &Message, bit_rate: f64, rate: f64) -> Vec<Complex32> {
        use crate::aero::synth::{bits, modulate, user_data_sus};
        let data = [&[0xFF, 0xFF, crate::message::SOH][..], &encode(m), &[crate::message::DEL]].concat();
        modulate(&bits(&user_data_sus(aes, ges, 0x10, &data), bit_rate), bit_rate, rate)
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

    /// ACARS over the aero P-channel; an ADS-C basic report in it also puts the plane on the map.
    #[test]
    fn aero_acars_and_adsc_through_the_channel() {
        let rate = 100_000.0;
        let text = "/AKLCDYA.ADS.N705DN07EEE19454DAC7D010D21D0DEEEC44556208024029F0588C71D7884D000E13B90F00000F12C1A280001029305F1019F4";
        let m = Message { label: "B6".into(), ..Message::downlink("N705DN", "DL0040", "B6", "F58A", text) };
        let iq = crate::aero::tests::noisy(&synth::aero_channel(0xA9B3C4, 0x82, &m, 1200.0, rate), rate, 200.0, 1.0);
        let mut ch = AcarsPlugin.create(json!({ "mode": "aero1200" }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            ch.process(c, &mut out);
        }
        let ev: Vec<_> = out.events.iter().map(|e| (e.kind.as_str(), &e.payload)).collect();
        assert_eq!(ev.len(), 2, "{ev:?}");
        let (_, a) = ev[0];
        assert_eq!((ev[0].0, a["icao"].as_str(), a["callsign"].as_str(), a["altitude_ft"].as_i64(), a["source"].as_str()), ("aircraft", Some("A9B3C4"), Some("DL0040"), Some(32_000), Some("Inmarsat")));
        assert_eq!((a["lat"].as_f64(), a["lon"].as_f64()), (Some(-24.0734), Some(-165.0842)));
        let (_, p) = ev[1];
        assert_eq!((p["source"].as_str(), p["icao"].as_str(), p["ges"].as_str(), p["reg"].as_str(), p["label"].as_str()), (Some("aero"), Some("A9B3C4"), Some("82"), Some("N705DN"), Some("B6")));
        assert_eq!(p["text"], text);
    }

    #[test]
    fn settings_and_conformance() {
        assert!(AcarsPlugin.create(json!({ "mode": "hf" }), 1e6).is_err());
        assert!(AcarsPlugin.create(json!({ "mode": "aero600" }), 1e6).is_ok());
        let mut ch = AcarsPlugin.create(Value::Null, 1e6).unwrap();
        assert_eq!(ch.settings(), json!({ "mode": "acars" }));
        ch.set_settings(json!({ "mode": "vdl2" })).unwrap();
        assert_eq!(ch.settings()["mode"], "vdl2");
        sdr_plugin_api::test_rx_channel(&AcarsPlugin);
        sdr_plugin_api::test_rx_channel(&HfdlPlugin);
    }

    /// One HFDL burst at `rate`, its carrier `offset` Hz off, in noise of `sigma` per component.
    fn hfdl_iq(payload: &[u8], s: &hfdl::Setting, rate: f64, offset: f64, sigma: f32) -> Vec<Complex32> {
        let mut g = noise(0x4FD1 + s.bps);
        let pad = vec![Complex32::default(); (0.3 * rate) as usize];
        [&pad[..], &hfdl::modulate(payload, s, rate, hfdl::SUBCARRIER_HZ + offset), &pad]
            .concat()
            .into_iter()
            .map(|x| x + Complex32::new(g() * sigma, g() * sigma))
            .collect()
    }

    fn hfdl_decode(iq: &[Complex32], rate: f64) -> Vec<(String, Value)> {
        let mut ch = HfdlPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| (e.kind, e.payload)).collect()
    }

    #[test]
    fn hfdl_every_rate_with_noise_and_offset() {
        use hfdl_pdu::build;
        let m = Message::downlink("EI-DEO", "EI105", "H1", "D01A", "#DFB/PER FL380");
        let mpdu = build::downlink(7, 0x21, &[build::performance("EI105", 53.42, -20.11), build::acars(&message::encode(&m))]);
        // About 9 dB SNR in 3 kHz at 48 kHz.
        let rate = 48_000.0;
        for (i, s) in hfdl::SETTINGS.iter().enumerate() {
            let offset = [12.0, -7.0, 4.0, -15.0][i % 4];
            // A squitter is the only PDU small enough for 300 bit/s.
            let payload = if s.bps == 300 { build::squitter(7, 100 + i as u16, 52) } else { mpdu.clone() };
            let ev = hfdl_decode(&hfdl_iq(&payload, s, rate, offset, 1.0), rate);
            if s.bps == 300 {
                let (kind, p) = &ev[0];
                assert_eq!((kind.as_str(), p["type"].as_str(), p["gs_id"].as_u64(), p["frame_index"].as_u64()), ("hfdl", Some("squitter"), Some(7), Some(100 + i as u64)), "{s:?}");
            } else {
                assert_eq!(ev.len(), 2, "{s:?}: {ev:?}");
                let pos = &ev[0].1;
                assert_eq!((pos["type"].as_str(), pos["flight"].as_str(), pos["gs_id"].as_u64()), (Some("performance"), Some("EI105"), Some(7)));
                assert!((pos["lat"].as_f64().unwrap() - 53.42).abs() < 1e-3, "{pos}");
                let (kind, a) = &ev[1];
                assert_eq!((kind.as_str(), a["source"].as_str(), a["reg"].as_str(), a["flight"].as_str()), ("acars", Some("hfdl"), Some("EI-DEO"), Some("EI105")));
                assert_eq!((a["text"].as_str(), a["crc_ok"].as_bool(), a["bps"].as_u64()), (Some(m.text.as_str()), Some(true), Some(s.bps as u64)));
            }
            assert!((ev[0].1["freq_hz"].as_f64().unwrap() - offset).abs() < 3.0, "{s:?}: {}", ev[0].1);
        }
    }

    /// Weak squitters (about −3.5 dB SNR in 3 kHz, up to 20 Hz off), where the differential hunt
    /// lands symbols away or on the wrong carrier: the coherent search still finds them.
    #[test]
    fn hfdl_weak_bursts() {
        use hfdl_pdu::build;
        let (rate, s) = (24_000.0, &hfdl::SETTINGS[0]);
        let found = (0..20u16)
            .filter(|&k| {
                let mut g = noise(0x9E37 + 7919 * k as u32);
                let pad = vec![Complex32::default(); (0.3 * rate) as usize];
                let burst = hfdl::modulate(&build::squitter(4, k, 52), s, rate, hfdl::SUBCARRIER_HZ - 20.0 + 2.0 * k as f64);
                let iq: Vec<Complex32> = [&pad[..], &burst, &pad].concat().into_iter().map(|x| x + Complex32::new(g() * 3.0, g() * 3.0)).collect();
                hfdl_decode(&iq, rate).iter().any(|(_, p)| p["frame_index"].as_u64() == Some(k as u64))
            })
            .count();
        assert!(found >= 19, "{found} of 20");
    }

    /// Three ground stations 25 kHz apart in one 96 kHz capture decode at once, each tagged with
    /// its frequency; a channel outside the capture is refused.
    #[test]
    fn hfdl_several_frequencies_at_once() {
        use hfdl_pdu::build;
        let rate = 96_000.0;
        let s = &hfdl::SETTINGS[0];
        let offsets = [-25_000.0, 0.0, 25_000.0];
        let mut iq = vec![Complex32::default(); (4.0 * rate) as usize];
        for (k, &f) in offsets.iter().enumerate() {
            let mut b = hfdl_iq(&build::squitter(k as u8 + 1, 7, 52), s, rate, 0.0, 0.0);
            sdr_dsp::Nco::new(-f, rate).mix(&mut b);
            for (i, x) in b.into_iter().enumerate() {
                iq[i + k * 5_000] += x;
            }
        }
        let mut g = noise(77);
        iq.iter_mut().for_each(|x| *x += Complex32::new(g() * 0.5, g() * 0.5));
        let mut ch = HfdlPlugin.create(json!({ "channels_hz": offsets }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            ch.process(c, &mut out);
        }
        let mut got: Vec<(u64, f64)> = out.events.iter().filter(|e| e.kind == "hfdl").map(|e| (e.payload["gs_id"].as_u64().unwrap(), e.payload["channel_hz"].as_f64().unwrap())).collect();
        got.sort_by_key(|g| g.0);
        assert_eq!(got, vec![(1, -25_000.0), (2, 0.0), (3, 25_000.0)]);
        assert_eq!(ch.settings()["channels_hz"], json!(offsets));
        assert!(HfdlPlugin.create(json!({ "channels_hz": [60_000.0] }), rate).is_err());
    }

    /// An off-air capture: `RUSTSDR_HFDL_WAV=path cargo test -p sdr-ch-acars real_hfdl_recording
    /// -- --ignored --nocapture` (stereo IQ WAV, 16-bit or float, centred on the dial frequency).
    /// `RUSTSDR_HFDL_EXPECT=text`: some event must contain that text; `RUSTSDR_HFDL_MIN=n`: at
    /// least n events (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_hfdl_recording() {
        let wav = std::fs::read(std::env::var("RUSTSDR_HFDL_WAV").expect("set RUSTSDR_HFDL_WAV")).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let float = u16::from_le_bytes([wav[20], wav[21]]) == 3;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let iq: Vec<Complex32> = if float {
            data.as_chunks::<8>().0.iter().map(|c| Complex32::new(f32::from_le_bytes(c[..4].try_into().unwrap()), f32::from_le_bytes(c[4..].try_into().unwrap()))).collect()
        } else {
            data.as_chunks::<4>().0.iter().map(|c| Complex32::new(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0, i16::from_le_bytes([c[2], c[3]]) as f32 / 32768.0)).collect()
        };
        let ev = hfdl_decode(&iq, rate);
        let lines: Vec<String> = ev.iter().map(|(k, p)| format!("{k} {p}")).collect();
        for l in &lines {
            println!("{l}");
        }
        assert!(!ev.is_empty());
        if let Ok(want) = std::env::var("RUSTSDR_HFDL_EXPECT") {
            assert!(lines.iter().any(|l| l.contains(&want)), "no event with {want}");
        }
        if let Ok(min) = std::env::var("RUSTSDR_HFDL_MIN") {
            assert!(ev.len() >= min.parse().unwrap(), "{} events, want {min}", ev.len());
        }
    }

    /// An off-air VDL2 capture: `RUSTSDR_VDL2_WAV=path cargo test -p sdr-ch-acars real_vdl2_recording
    /// -- --ignored --nocapture` (16-bit stereo IQ WAV centred on the channel).
    /// `RUSTSDR_VDL2_EXPECT=a|b`: some ACARS event must contain each text (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_vdl2_recording() {
        let wav = std::fs::read(std::env::var("RUSTSDR_VDL2_WAV").expect("set RUSTSDR_VDL2_WAV")).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let iq: Vec<Complex32> = data.as_chunks::<4>().0.iter().map(|c| Complex32::new(i16::from_le_bytes([c[0], c[1]]) as f32, i16::from_le_bytes([c[2], c[3]]) as f32) / 32768.0).collect();
        let lines: Vec<String> = decode(&iq, "vdl2", rate).iter().map(|p| p.to_string()).collect();
        for l in &lines {
            println!("{l}");
        }
        assert!(!lines.is_empty());
        if let Ok(want) = std::env::var("RUSTSDR_VDL2_EXPECT") {
            for w in want.split('|') {
                assert!(lines.iter().any(|l| l.contains(w)), "no event with {w}");
            }
        }
    }
}
