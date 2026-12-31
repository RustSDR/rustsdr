//! LoRa receiver channel with Meshtastic and MeshCore decoding.
//!
//! The channel slice is resampled to the LoRa bandwidth (one sample per chip) and handed to the PHY
//! receiver. Every frame becomes a `lora` event; frames that parse as Meshtastic (sync word 0x2B) or
//! MeshCore (sync word 0x12) packets, and LoRaWAN frames (public sync word 0x34) by their header
//! only, also become a `mesh` event; for those three sync words the `lora` event keeps
//! `payload_hex` empty (it would show node numbers or device addresses in clear). LoRa APRS frames
//! (payload `<` 0xFF 0x01 then a TNC2 text packet) become `aprs` events like the 2 m APRS decoder's.

pub mod lorawan;
pub mod meshcore;
pub mod meshtastic;
pub mod phy;

use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::Resampler;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Labels, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(LoraPlugin);
}

pub const SYNC_MESHTASTIC: u8 = 0x2B;
pub const SYNC_MESHCORE: u8 = 0x12;
pub const SYNC_LORAWAN: u8 = 0x34;
/// LoRa APRS shares MeshCore's sync word; its payload prefix tells them apart.
pub const LORA_APRS_PREFIX: &[u8] = b"<\xff\x01";

/// Named presets: (name, SF, bandwidth Hz, sync word). The coding rate comes from each packet's header.
pub const PRESETS: &[(&str, u8, f64, u8)] = &[
    ("LongFast", 11, 250e3, SYNC_MESHTASTIC),
    ("LongModerate", 11, 125e3, SYNC_MESHTASTIC),
    ("LongSlow", 12, 125e3, SYNC_MESHTASTIC),
    ("VeryLongSlow", 12, 62.5e3, SYNC_MESHTASTIC),
    ("LongTurbo", 11, 500e3, SYNC_MESHTASTIC),
    ("MediumSlow", 10, 250e3, SYNC_MESHTASTIC),
    ("MediumFast", 9, 250e3, SYNC_MESHTASTIC),
    ("ShortSlow", 8, 250e3, SYNC_MESHTASTIC),
    ("ShortFast", 7, 250e3, SYNC_MESHTASTIC),
    ("ShortTurbo", 7, 500e3, SYNC_MESHTASTIC),
    // MeshCore community presets (869.618 MHz EU/UK, 910.525 MHz US/Canada).
    ("MeshCore EU/UK Narrow", 8, 62.5e3, SYNC_MESHCORE),
    ("MeshCore US/Canada", 7, 62.5e3, SYNC_MESHCORE),
    ("MeshCore EU/UK Long", 11, 250e3, SYNC_MESHCORE),
    // LoRa APRS (433.775 MHz in Europe), CR 4/5.
    ("LoRa APRS", 12, 125e3, 0x12),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub sf: u8,
    pub bw_hz: f64,
    pub sync_word: u8,
    /// A name from `PRESETS`; when set it overrides `sf`, `bw_hz` and `sync_word`.
    pub preset: Option<String>,
    /// Meshtastic channels to decrypt: (channel name, base64 PSK). Only keys the user entered are
    /// tried; the public default channel is `["LongFast", "AQ=="]`.
    pub meshtastic_keys: Vec<(String, String)>,
    /// MeshCore group channels to decrypt: (channel name, base64 16-byte key). The public channel
    /// is `["Public", "izOH6cXN6mrJ5e26oRXNcg=="]`.
    pub meshcore_keys: Vec<(String, String)>,
    /// The carrier frequency, Hz, when known: corrects the symbol drift of a transmitter whose
    /// crystal is off (long packets at SF11 and SF12 fail without it).
    pub rf_hz: Option<f64>,
    /// Frames without a header (implicit-header mode): their length, coding rate and CRC flag come
    /// from here. None: every frame has an explicit header.
    pub implicit_header: Option<ImplicitHeader>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImplicitHeader {
    /// Payload bytes, 1..=255.
    pub len: u8,
    /// Coding rate 4/(4+cr), cr 1..=4.
    pub cr: u8,
    pub crc: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sf: 11,
            bw_hz: 250e3,
            sync_word: SYNC_MESHTASTIC,
            preset: Some("LongFast".into()),
            meshtastic_keys: Vec::new(),
            meshcore_keys: Vec::new(),
            rf_hz: None,
            implicit_header: None,
        }
    }
}

impl Settings {
    /// Applies the preset and checks the values.
    fn resolve(mut self, input_rate: f64) -> Result<Self> {
        if let Some(name) = &self.preset {
            let p = PRESETS
                .iter()
                .find(|p| p.0 == name)
                .ok_or_else(|| Error::InvalidArgument(format!("unknown LoRa preset {name}")))?;
            (self.sf, self.bw_hz, self.sync_word) = (p.1, p.2, p.3);
        }
        if !(7..=12).contains(&self.sf) {
            return Err(Error::InvalidArgument(format!(
                "SF{} not supported (7-12)",
                self.sf
            )));
        }
        if !(self.bw_hz > 0.0 && self.bw_hz <= input_rate) {
            return Err(Error::InvalidArgument(format!(
                "bandwidth {} Hz needs an input rate of at least that",
                self.bw_hz
            )));
        }
        if let Some(h) = self.implicit_header
            && (h.len == 0 || !(1..=4).contains(&h.cr))
        {
            return Err(Error::InvalidArgument("implicit header needs a length of 1-255 and a coding rate of 1-4".into()));
        }
        Ok(self)
    }
}

pub struct LoraPlugin;

impl RxChannelPlugin for LoraPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        // Enough for the widest (500 kHz) LoRa bandwidth with room for the resampler's filter.
        ChannelDescriptor {
            id: "lora",
            name: "LoRa (Meshtastic, MeshCore, APRS, LoRaWAN)",
            min_sample_rate: 1_000_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings: Settings = if settings.is_null() {
            Settings::default()
        } else {
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?
        };
        Ok(Box::new(Lora::new(settings, input_rate)?))
    }
}

pub struct Lora {
    settings: Settings,
    input_rate: f64,
    re: Resampler,
    im: Resampler,
    rx: phy::Receiver,
    keys: Vec<meshtastic::Key>,
    meshcore_keys: Vec<meshcore::Key>,
    /// Node ids are shown as "Node #N", never raw.
    labels: Labels,
    /// MeshCore repeaters on a packet's path ("Repeater #N") and LoRaWAN join servers ("join server #N"),
    /// numbered apart from nodes and devices.
    hops: Labels,
    /// Packets that failed their CRC, and the counts last reported in a `lora_heard` event.
    damaged: u64,
    reported: [u64; 4],
    /// LoRa APRS stations' telemetry names and scaling (PARM/UNIT/EQNS/BITS), as on 2 m.
    telemetry: sdr_ch_aprs::TelemetryBook,
}

/// Per-session label for a node id (Meshtastic node number, MeshCore public key).
pub fn node_label(labels: &mut Labels, id: &[u8]) -> String {
    format!("Node #{}", labels.number(id))
}

pub use sdr_plugin_api::round_1km;

impl Lora {
    fn new(settings: Settings, input_rate: f64) -> Result<Self> {
        let settings = settings.resolve(input_rate)?;
        let keys = settings
            .meshtastic_keys
            .iter()
            .map(|(channel, b64)| meshtastic::Key::parse(channel, b64))
            .collect::<std::result::Result<_, _>>()
            .map_err(Error::InvalidArgument)?;
        let meshcore_keys = settings
            .meshcore_keys
            .iter()
            .map(|(channel, b64)| meshcore::Key::parse(channel, b64))
            .collect::<std::result::Result<_, _>>()
            .map_err(Error::InvalidArgument)?;
        let mut rx = phy::Receiver::new(settings.sf, settings.sync_word, phy::ldro_needed(settings.sf, settings.bw_hz));
        rx.implicit = settings.implicit_header.map(|h| (h.len as usize, h.cr as usize, h.crc));
        rx.clock = settings.rf_hz.filter(|f| *f > 0.0).map_or(0.0, |f| settings.bw_hz / f);
        Ok(Self {
            re: Resampler::new(input_rate, settings.bw_hz),
            im: Resampler::new(input_rate, settings.bw_hz),
            rx,
            settings,
            input_rate,
            keys,
            meshcore_keys,
            labels: Labels::default(),
            hops: Labels::default(),
            damaged: 0,
            reported: [0; 4],
            telemetry: Default::default(),
        })
    }

    fn emit(&mut self, f: phy::Frame, out: &mut ChannelOutput) {
        let s = &self.settings;
        // Mesh and LoRaWAN frames carry node numbers, public keys and device addresses in clear: only their length goes out raw.
        let mesh_sync = matches!(s.sync_word, SYNC_MESHTASTIC | SYNC_MESHCORE | SYNC_LORAWAN);
        let hex: String = if mesh_sync { String::new() } else { f.payload.iter().map(|b| format!("{b:02x}")).collect() };
        let freq_hz = f.cfo_bins * s.bw_hz / (1u64 << s.sf) as f64;
        out.events.push(PluginEvent {
            source: 0,
            kind: "lora".into(),
            payload: json!({ "sf": s.sf, "bw": s.bw_hz, "cr": format!("4/{}", 4 + f.cr), "crc_ok": f.crc_ok, "snr_db": f.snr_db, "rssi_db": f.rssi_db, "freq_hz": freq_hz, "payload_len": f.payload.len(), "payload_hex": hex }),
        });
        if f.crc_ok == Some(false) {
            self.damaged += 1;
            return;
        }
        if let Some(mut p) = f.payload.strip_prefix(LORA_APRS_PREFIX).and_then(sdr_ch_aprs::parse_tnc2) {
            self.telemetry.apply(&mut p);
            out.events.push(PluginEvent {
                source: 0,
                kind: "aprs".into(),
                payload: serde_json::to_value(&p).unwrap_or_default(),
            });
            return;
        }
        let mesh = match s.sync_word {
            SYNC_MESHTASTIC => meshtastic::decode(&f.payload, &self.keys, &mut self.labels),
            SYNC_MESHCORE => meshcore::decode(&f.payload, &self.meshcore_keys, &mut self.labels, &mut self.hops),
            SYNC_LORAWAN => lorawan::decode(&f.payload, &mut self.labels, &mut self.hops),
            _ => None,
        };
        if let Some(mut m) = mesh {
            m["snr_db"] = json!(f.snr_db);
            out.events.push(PluginEvent {
                source: 0,
                kind: "mesh".into(),
                payload: m,
            });
        }
    }
}

impl RxChannel for Lora {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let (re, im): (Vec<f32>, Vec<f32>) = iq.iter().map(|c| (c.re, c.im)).unzip();
        let (mut r, mut i) = (Vec::new(), Vec::new());
        self.re.process(&re, &mut r);
        self.im.process(&im, &mut i);
        let bb: Vec<Complex32> = r
            .into_iter()
            .zip(i)
            .map(|(a, b)| Complex32::new(a, b))
            .collect();
        for f in self.rx.process(&bb) {
            self.emit(f, out);
        }
        let now = [self.rx.found, self.damaged, self.rx.bad_headers, self.rx.other_sync];
        if now != self.reported {
            self.reported = now;
            out.events.push(PluginEvent {
                source: 0,
                kind: "lora_heard".into(),
                payload: json!({ "packets": now[0], "damaged": now[1], "bad_header": now[2], "other_sync": now[3] }),
            });
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        *self = Lora::new(s, self.input_rate)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phy::synth::Tx;

    fn settings(sf: u8, bw: f64, sync_word: u8) -> Value {
        json!({ "sf": sf, "bw_hz": bw, "sync_word": sync_word, "preset": null })
    }

    /// Runs `iq` through a channel in uneven chunks; returns the events.
    fn run(settings: Value, rate: f64, iq: &[Complex32]) -> Vec<PluginEvent> {
        let mut ch = LoraPlugin.create(settings, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(7_777) {
            ch.process(c, &mut out);
        }
        out.events
    }

    fn payloads(events: &[PluginEvent]) -> Vec<String> {
        events
            .iter()
            .filter(|e| e.kind == "lora" && e.payload["crc_ok"] == true)
            .map(|e| e.payload["payload_hex"].as_str().unwrap().to_string())
            .collect()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn tx(sf: u8, cr: u8, bw: f64) -> Tx {
        Tx {
            sf,
            cr,
            bw,
            sync_word: 0x42,
            preamble: 8,
            crc: true,
        }
    }

    /// A Meshtastic LongFast-sized packet (SF11, 250 kHz, 60 bytes) from a transmitter whose
    /// crystal is off: at 869.5 MHz, 20 ppm moves the carrier 17 kHz and shifts the packet's last
    /// symbols about two and a half chips. Without the drift correction 10 ppm already failed.
    #[test]
    fn long_packets_from_a_drifting_clock() {
        let (sf, bw, fs) = (11u8, 250e3, 1e6);
        let payload: Vec<u8> = (0..60).map(|i| (i * 53 + 7) as u8).collect();
        let t = Tx { preamble: 16, ..tx(sf, 1, bw) };
        let mut failed = Vec::new();
        for ppm in [0.0, 10.0, -10.0, 20.0, -20.0, 30.0, -30.0] {
            let iq = t.iq_clock(&payload, fs, ppm * 1e-6 * 869.525e6, ppm, 0.02, 0.05, 0.0, 9);
            let mut set = settings(sf, bw, 0x42);
            set["rf_hz"] = json!(869.525e6);
            if payloads(&run(set, fs, &iq)) != [hex(&payload)] {
                failed.push(ppm);
            }
        }
        assert!(failed.is_empty(), "not decoded at {failed:?} ppm");
    }

    /// Every SF and CR, with a carrier offset and a fractional timing offset, at a comfortable SNR.
    #[test]
    fn round_trip_every_sf_and_cr() {
        let bw = 125e3;
        for sf in 7..=12u8 {
            for cr in 1..=4u8 {
                let payload: Vec<u8> = (0..9 + sf as usize)
                    .map(|i| (i * 37 + sf as usize * 11 + cr as usize) as u8)
                    .collect();
                let cfo = [-4_000.0, 2_345.6, 7_000.0, -900.0][cr as usize - 1];
                let lead = 0.0123 + cr as f64 * 1.37e-6;
                let iq = tx(sf, cr, bw).iq(
                    &payload,
                    2.0 * bw,
                    cfo,
                    lead,
                    0.05,
                    0.0,
                    sf as u64 * 10 + cr as u64,
                );
                let ev = run(settings(sf, bw, 0x42), 2.0 * bw, &iq);
                assert_eq!(
                    payloads(&ev),
                    [hex(&payload)],
                    "SF{sf} CR4/{}: {ev:?}",
                    4 + cr
                );
                let lora = &ev.iter().find(|e| e.kind == "lora").unwrap().payload;
                assert_eq!(lora["cr"], format!("4/{}", 4 + cr));
                assert!(
                    (lora["freq_hz"].as_f64().unwrap() - cfo).abs() < 50.0,
                    "SF{sf}: {lora}"
                );
                assert!(
                    (lora["snr_db"].as_f64().unwrap()).abs() < 2.0,
                    "SF{sf}: {lora}"
                );
            }
        }
    }

    /// Decodes near the datasheet sensitivity limits (SNR in the LoRa bandwidth).
    #[test]
    fn sensitivity() {
        let bw = 125e3;
        for (sf, snr) in [(7u8, -6.0), (9, -11.0), (12, -18.0)] {
            let payload = b"sensitivity test";
            let mut good = 0;
            for seed in 0..4 {
                let iq = tx(sf, 4, bw).iq(
                    payload,
                    2.0 * bw,
                    1_500.0,
                    0.01 + seed as f64 * 3.3e-6,
                    0.05,
                    snr,
                    99 + seed,
                );
                good += (payloads(&run(settings(sf, bw, 0x42), 2.0 * bw, &iq)) == [hex(payload)])
                    as u32;
            }
            assert!(good >= 3, "SF{sf} at {snr} dB: {good}/4");
        }
    }

    #[test]
    fn back_to_back_packets_and_wrong_sync_word() {
        let bw = 250e3;
        let t = tx(8, 1, bw);
        let mut iq = t.iq(b"first", 4.0 * bw, 0.0, 0.003, 0.002, 10.0, 1);
        iq.extend(t.iq(b"second packet", 4.0 * bw, 0.0, 0.0, 0.002, 10.0, 2));
        iq.extend(
            Tx {
                sync_word: 0x56,
                ..t
            }
            .iq(b"lorawan", 4.0 * bw, 0.0, 0.0, 0.02, 10.0, 3),
        );
        let ev = run(settings(8, bw, 0x42), 4.0 * bw, &iq);
        assert_eq!(payloads(&ev), [hex(b"first"), hex(b"second packet")]);
        // The other network's packet is counted, so reception shows even when nothing decodes.
        let heard = &ev.iter().rfind(|e| e.kind == "lora_heard").unwrap().payload;
        assert_eq!((heard["packets"].as_u64(), heard["other_sync"].as_u64()), (Some(2), Some(1)));
    }

    #[test]
    fn meshtastic_text_end_to_end() {
        let pkt = meshtastic::synth::packet(0xDEAD_BEEF, 77, 1, b"Hello from LongFast");
        let t = Tx {
            sf: 11,
            cr: 1,
            bw: 250e3,
            sync_word: SYNC_MESHTASTIC,
            preamble: 16,
            crc: true,
        };
        let iq = t.iq(&pkt, 1e6, 3_000.0, 0.02, 0.05, 0.0, 5);
        // The user typed in the public default key; without it the text stays encrypted.
        let ev = run(json!({ "meshtastic_keys": [["LongFast", "AQ=="]] }), 1e6, &iq);
        let mesh = &ev
            .iter()
            .find(|e| e.kind == "mesh")
            .unwrap_or_else(|| panic!("{ev:?}"))
            .payload;
        assert_eq!(mesh["network"], "meshtastic");
        assert_eq!(mesh["kind"], "text");
        assert_eq!(mesh["text"], "Hello from LongFast");
        assert_eq!(mesh["from"], "Node #1");
        let ev = run(Value::Null, 1e6, &iq);
        let mesh = &ev.iter().find(|e| e.kind == "mesh").unwrap().payload;
        assert_eq!(mesh["kind"], "encrypted");
    }

    #[test]
    fn lorawan_uplink_end_to_end() {
        let mut pkt = vec![0x40, 0x3C, 0x1F, 0x01, 0x26, 0x00, 0x07, 0x00, 2];
        pkt.extend(b"opaque\xEE\xEE\xEE\xEE");
        let iq = Tx { sync_word: SYNC_LORAWAN, ..tx(7, 1, 125e3) }.iq(&pkt, 1e6, 1_000.0, 0.01, 0.02, 10.0, 7);
        let ev = run(settings(7, 125e3, SYNC_LORAWAN), 1e6, &iq);
        let lora = &ev.iter().find(|e| e.kind == "lora").unwrap_or_else(|| panic!("{ev:?}")).payload;
        assert_eq!((lora["payload_hex"].as_str(), lora["payload_len"].as_u64()), (Some(""), Some(19)));
        let mesh = &ev.iter().find(|e| e.kind == "mesh").unwrap().payload;
        assert_eq!((mesh["network"].as_str(), mesh["kind"].as_str(), mesh["from"].as_str()), (Some("lorawan"), Some("uplink"), Some("device #1")));
        assert_eq!((mesh["fport"].as_u64(), mesh["payload_len"].as_u64()), (Some(2), Some(6)));
    }

    #[test]
    fn meshcore_advert_end_to_end() {
        let pkt = meshcore::synth::advert("Rooftop", 51.5, -0.12);
        let t = Tx {
            sf: 8,
            cr: 4,
            bw: 62.5e3,
            sync_word: SYNC_MESHCORE,
            preamble: 16,
            crc: true,
        };
        let iq = t.iq(&pkt, 1e6, -1_000.0, 0.02, 0.05, 0.0, 6);
        let ev = run(json!({ "preset": "MeshCore EU/UK Narrow" }), 1e6, &iq);
        let mesh = &ev
            .iter()
            .find(|e| e.kind == "mesh")
            .unwrap_or_else(|| panic!("{ev:?}"))
            .payload;
        assert_eq!(
            (mesh["kind"].as_str(), mesh["name"].as_str()),
            (Some("advert"), Some("Rooftop"))
        );
    }

    #[test]
    fn lora_aprs_end_to_end() {
        let pkt = [LORA_APRS_PREFIX, b"OZ1ABC-7>APLRT1,WIDE1-1:!5540.12N/01234.56E>LoRa test"].concat();
        let t = Tx {
            sf: 12,
            cr: 1,
            bw: 125e3,
            sync_word: 0x12,
            preamble: 8,
            crc: true,
        };
        let iq = t.iq(&pkt, 250e3, 1_200.0, 0.02, 0.05, 0.0, 7);
        let ev = run(json!({ "preset": "LoRa APRS" }), 250e3, &iq);
        let aprs = &ev
            .iter()
            .find(|e| e.kind == "aprs")
            .unwrap_or_else(|| panic!("{ev:?}"))
            .payload;
        assert_eq!(aprs["from"], "OZ1ABC-7");
        assert_eq!(aprs["comment"], "LoRa test");
        let (lat, lon) = (aprs["position"]["lat"].as_f64().unwrap(), aprs["position"]["lon"].as_f64().unwrap());
        assert!((lat - 55.668_67).abs() < 1e-4 && (lon - 12.576).abs() < 1e-4, "{aprs}");
        assert!(!ev.iter().any(|e| e.kind == "mesh"));
    }

    /// A LoRa APRS station's EQNS message, then its telemetry report: scaled and named, as on 2 m.
    #[test]
    fn lora_aprs_telemetry_is_scaled() {
        let mut ch = Lora::new(Settings { preset: Some("LoRa APRS".into()), ..Default::default() }, 250e3).unwrap();
        let mut out = ChannelOutput::default();
        let frame = |text: &str, crc_ok| phy::Frame { payload: [LORA_APRS_PREFIX, text.as_bytes()].concat(), cr: 1, crc_ok: Some(crc_ok), snr_db: 5.0, rssi_db: -40.0, cfo_bins: 0.0 };
        ch.emit(frame("OZ1TLM>APLRT1:T#001,100,000,000,000,000,00000000", true), &mut out);
        for m in [":OZ1TLM   :PARM.Vbat", ":OZ1TLM   :UNIT.V", ":OZ1TLM   :EQNS.0,0.05,0"] {
            ch.emit(frame(&format!("OZ1TLM>APLRT1:{m}"), true), &mut out);
        }
        // A damaged report is dropped.
        ch.emit(frame("OZ1TLM>APLRT1:T#002,120,000,000,000,000,00000000", false), &mut out);
        ch.emit(frame("OZ1TLM>APLRT1:T#003,140,000,000,000,000,00000000", true), &mut out);
        let t: Vec<_> = out.events.iter().filter(|e| e.kind == "aprs" && e.payload["kind"] == "telemetry").map(|e| &e.payload["telemetry"]).collect();
        assert_eq!(t.len(), 2, "{t:?}");
        // Before the definitions the value is raw; after them, scaled and named.
        assert_eq!((t[0]["analog"][0].as_f64(), t[0]["names"].as_array().map(Vec::len)), (Some(100.0), Some(0)));
        assert_eq!((t[1]["analog"][0].as_f64(), t[1]["names"][0].as_str(), t[1]["units"][0].as_str()), (Some(7.0), Some("Vbat"), Some("V")));
    }

    #[test]
    fn presets_and_keys() {
        let ch = LoraPlugin
            .create(
                json!({ "preset": "ShortTurbo", "meshtastic_keys": [["Private", "AQ=="]] }),
                1e6,
            )
            .unwrap();
        let s: Settings = serde_json::from_value(ch.settings()).unwrap();
        assert_eq!((s.sf, s.bw_hz, s.sync_word), (7, 500e3, SYNC_MESHTASTIC));
        assert!(LoraPlugin.create(json!({ "preset": "Nope" }), 1e6).is_err());
        assert!(LoraPlugin.create(json!({ "implicit_header": { "len": 0, "cr": 1, "crc": true } }), 1e6).is_err());
        assert!(
            LoraPlugin
                .create(json!({ "meshtastic_keys": [["x", "!!"]] }), 1e6)
                .is_err()
        );
        assert!(
            LoraPlugin
                .create(json!({ "meshcore_keys": [["x", "AQ=="]] }), 1e6)
                .is_err()
        );
    }

    /// Implicit-header frames decode once the setting is given, and the setting round-trips.
    #[test]
    fn implicit_header_setting() {
        let payload = b"no header here";
        let t = tx(9, 2, 125e3);
        let iq = t.iq_symbols(&t.encode(payload, true), 1e6, 800.0, 0.0, 0.01, 0.05, 0.0, 3);
        let mut ch = LoraPlugin.create(settings(9, 125e3, 0x42), 1e6).unwrap();
        let mut set = ch.settings();
        set["implicit_header"] = json!({ "len": payload.len(), "cr": 2, "crc": true });
        ch.set_settings(set.clone()).unwrap();
        assert_eq!(ch.settings(), set);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(7_777) {
            ch.process(c, &mut out);
        }
        assert_eq!(payloads(&out.events), [hex(payload)]);
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&LoraPlugin);
    }

    /// A real capture: `RUSTSDR_LORA_IQ=file.cu8 RUSTSDR_LORA_RATE=1.024e6 RUSTSDR_LORA_SHIFT=218e3
    /// RUSTSDR_LORA_PRESET="MeshCore EU/UK Narrow"` (the channel's centre `SHIFT` Hz above the file's).
    #[test]
    #[ignore]
    fn real_recording() {
        let var = |k: &str| std::env::var(k).ok();
        let Some(path) = var("RUSTSDR_LORA_IQ") else { return };
        let rate: f64 = var("RUSTSDR_LORA_RATE").map_or(1.024e6, |v| v.parse().unwrap());
        let shift: f64 = var("RUSTSDR_LORA_SHIFT").map_or(0.0, |v| v.parse().unwrap());
        let preset = var("RUSTSDR_LORA_PRESET").unwrap_or("MeshCore EU/UK Narrow".into());
        let bytes = std::fs::read(path).unwrap();
        let step = -std::f64::consts::TAU * shift / rate;
        let iq: Vec<Complex32> = bytes
            .as_chunks::<2>().0.iter()
            .enumerate()
            .map(|(n, b)| sdr_core::iq::decode_cu8(*b) * Complex32::from_polar(1.0, (step * n as f64 % std::f64::consts::TAU) as f32))
            .collect();
        // More MeshCore channels as RUSTSDR_LORA_MC_KEYS="name=base64;name=base64".
        let mut mc = vec![json!(["Public", "izOH6cXN6mrJ5e26oRXNcg=="])];
        mc.extend(var("RUSTSDR_LORA_MC_KEYS").iter().flat_map(|v| v.split(';')).filter_map(|p| p.split_once('=')).map(|(n, k)| json!([n, k])));
        let set = json!({ "preset": preset, "meshcore_keys": mc, "meshtastic_keys": [["LongFast", "AQ=="]], "rf_hz": var("RUSTSDR_LORA_RF").map(|v| v.parse::<f64>().unwrap()) });
        for e in run(set, rate, &iq) {
            println!("{} {}", e.kind, e.payload);
        }
    }
}
