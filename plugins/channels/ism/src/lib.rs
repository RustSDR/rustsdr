//! ISM-band (315 / 433.92 / 868 MHz) device decoder channel.
//!
//! IQ → OOK envelope slicer and FSK discriminator ([`frontend`]) → pulse trains → router and
//! protocol decoders ([`decoders`]) → repeat suppression → events:
//! - `ism`: `{protocol, id, channel, cmd, values: {temperature_c, humidity, battery_low, …},
//!   rssi_db, repeats, freq_hz}`. Tyre sensors ([`tpms`], protocol `tpms_…`, values
//!   `{pressure_kpa, temperature_c, …}`) carry a per-receiver keyed hash as `id` and no `pulses_us`; car keys ([`carkeys`], `keeloq`) carry no `pulses_us` either. Repeats of the same decode within 500 ms are folded into one event,
//!   sent once the repeats stop. `freq_hz` is the carrier offset from the channel centre.
//! - `ism_raw` (if `raw_events`): `{pulses_us, guess: [{protocol, score}], rssi_db, freq_hz, fsk,
//!   frame}` for bursts no decoder accepted; `frame` ([`fsk::Frame`]) for FSK bursts with a bit
//!   clock. FSK bursts without a bit clock and irregular OOK bursts are noise and dropped.

pub mod alarms;
pub mod bench;
pub mod blinds;
pub mod carkeys;
pub mod decoders;
pub mod devices_e;
pub mod energy;
pub mod flex;
pub mod frontend;
pub mod fsk;
pub mod gates;
pub mod heating;
pub mod meters;
pub mod remotes;
pub mod remotes_b;
pub mod sensors;
pub mod sensors_b;
pub mod tools;
pub mod tpms;
pub mod weather;
pub mod weather_a;
pub mod weather_b;
pub mod weather_c;
pub mod weather_d;
pub mod weather_fsk;

use frontend::{Burst, FrontEnd};
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(IsmPlugin);
}

/// Repeats of one decode inside this window (s) count as one event.
const REPEAT_S: f64 = 0.5;
/// The two packets of a Security+ press come within this time (s).
const JOIN_S: f64 = 0.8;
const MIN_RATE: f64 = 250_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Shorter marks or gaps are glitches, merged into their neighbours.
    pub min_pulse_us: u32,
    /// A longer gap ends the burst.
    pub max_gap_us: u32,
    /// Report undecoded bursts as `ism_raw` events.
    pub raw_events: bool,
    /// Protocol names (see `decoders::PROTOCOLS` and `tpms::PROTOCOLS`) the router skips.
    pub protocols_disabled: Vec<String>,
    /// Only this protocol's decoder runs (when auto-detection picks the wrong family); empty = all.
    pub force: String,
    /// Bursts weaker than this (dBFS) are ignored; none = all.
    pub min_rssi_db: Option<f32>,
    /// Paths to rtl_433-style `conf/*.conf` files of user `decoder { … }` specs ([`flex`]); each
    /// runs as a fallback after the built-in decoders. Files that cannot be read are skipped.
    pub flex_conf: Vec<String>,
    /// The install salt (64 hex digits) for a stable tyre-sensor hash, set only when the follower
    /// warning is opted in; otherwise `None` and the hash is a random per-run key (never stored).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tpms_salt: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_pulse_us: 25,
            // Prologue, TFA and Auriol sensors pause up to ~9 ms between their rows.
            max_gap_us: 10_000,
            raw_events: true,
            protocols_disabled: Vec::new(),
            force: String::new(),
            min_rssi_db: None,
            flex_conf: Vec::new(),
            tpms_salt: None,
        }
    }
}

/// Parse every readable flex conf file; bad files and bad `decoder` blocks are dropped.
fn load_flex(paths: &[String]) -> Vec<flex::FlexSpec> {
    paths
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .flat_map(|text| flex::load_conf(&text).into_iter().flatten())
        .collect()
}

/// `ism` event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub protocol: String,
    pub id: String,
    pub channel: Option<String>,
    pub cmd: Option<String>,
    pub values: Map<String, Value>,
    pub rssi_db: f32,
    pub repeats: u32,
    pub freq_hz: f32,
    /// The burst it came in (µs, mark/gap alternating), for the app's pulse view and AI decoding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulses_us: Vec<u32>,
    #[serde(default)]
    pub fsk: bool,
}

pub struct IsmPlugin;

impl RxChannelPlugin for IsmPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "ism",
            name: "ISM devices (433/868 MHz)",
            min_sample_rate: MIN_RATE,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings: Settings = if settings.is_null() {
            Settings::default()
        } else {
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?
        };
        if input_rate < MIN_RATE {
            return Err(Error::InvalidArgument(
                "ISM decoder needs at least 250 kS/s".into(),
            ));
        }
        Ok(Box::new(Ism::new(settings, input_rate)))
    }
}

struct Pending {
    key: String,
    dev: Device,
    last_s: f64,
}

pub struct Ism {
    settings: Settings,
    rate: f64,
    fe: FrontEnd,
    now_s: f64,
    pending: Vec<Pending>,
    bursts: Vec<Burst>,
    /// Hashes tyre-sensor IDs; new for every receiver, never stored.
    key: tpms::Key,
    /// What the router skips: `protocols_disabled`, or every protocol but `force`.
    disabled: Vec<String>,
    /// The last Security+ packet waiting for its other half: its decode, burst, time (s). One only.
    half: Option<(decoders::Decoded, Burst, f64)>,
    /// User-defined fallback decoders from `flex_conf` ([`flex`]).
    flex: Vec<flex::FlexSpec>,
}

fn disabled(s: &Settings) -> Vec<String> {
    if s.force.is_empty() {
        return s.protocols_disabled.clone();
    }
    decoders::names().filter(|n| !n.eq_ignore_ascii_case(&s.force)).map(String::from).collect()
}

impl Ism {
    fn new(settings: Settings, rate: f64) -> Self {
        let fe = FrontEnd::new(rate, settings.min_pulse_us, settings.max_gap_us);
        let key = tpms::Key::from_salt(settings.tpms_salt.as_deref());
        Self {
            disabled: disabled(&settings),
            flex: load_flex(&settings.flex_conf),
            settings,
            rate,
            fe,
            now_s: 0.0,
            pending: Vec::new(),
            bursts: Vec::new(),
            key,
            half: None,
        }
    }

    fn handle(&mut self, b: Burst, out: &mut ChannelOutput) {
        if self.settings.min_rssi_db.is_some_and(|m| b.rssi_db < m) {
            return;
        }
        let dis = &self.disabled;
        let short = b.pulses.len() < frontend::MIN_PULSES;
        let mut found = match decoders::route(&b.pulses, dis, &self.key) {
            Some(d) => vec![d],
            // Shorter than usual: only for the rows that ask for it, never raw.
            None if short => Vec::new(),
            None => decoders::route_frames(&b.pulses, dis, &self.key),
        };
        // User-defined flex decoders run as a fallback after the built-ins.
        if found.is_empty() && !self.flex.is_empty() {
            found = self.flex.iter().filter_map(|s| s.decode(&b.pulses)).collect();
        }
        if found.is_empty() {
            if self.settings.raw_events && !short {
                let frame = if b.fsk { fsk::analyse(&b.pulses) } else { None };
                if (b.fsk && frame.is_none()) || (!b.fsk && !fsk::regular(&b.pulses)) {
                    return; // noise
                }
                let guess = decoders::identify(&b.pulses);
                out.events.push(PluginEvent { source: 0, kind: "ism_raw".into(), payload: json!({ "pulses_us": b.pulses, "guess": guess, "rssi_db": b.rssi_db, "freq_hz": b.freq_hz, "fsk": b.fsk, "frame": frame }) });
            }
            return;
        }
        for d in found {
            match d.half {
                Some(h) => self.join(d, h, &b),
                None => self.add(d, &b),
            }
        }
    }

    /// A packet of a two-packet code: joined with the other half of the same press, or kept until
    /// it comes (a half that waits too long is reported on its own, with ID "-").
    fn join(&mut self, d: decoders::Decoded, (k, v): (u8, u64), b: &Burst) {
        if let Some((w, wb, t)) = self.half.take() {
            match w.half {
                Some((k0, v0)) if w.protocol == d.protocol && k0 != k && self.now_s - t <= JOIN_S => {
                    let (first, second) = if k == 1 { (v0, v) } else { (v, v0) };
                    if let Some(j) = gates::join(d.protocol, first, second) {
                        return self.add(j, b);
                    }
                }
                _ => self.add(w, &wb),
            }
        }
        self.half = Some((d, b.clone(), self.now_s));
    }

    fn add(&mut self, d: decoders::Decoded, b: &Burst) {
        let key =
            serde_json::to_string(&(d.protocol, &d.id, &d.channel, &d.cmd, &d.values)).unwrap();
        if let Some(p) = self.pending.iter_mut().find(|p| p.key == key) {
            p.dev.repeats += 1;
            p.dev.rssi_db = p.dev.rssi_db.max(b.rssi_db);
            p.last_s = self.now_s;
            return;
        }
        let dev = Device {
            protocol: d.protocol.into(),
            id: d.id,
            channel: d.channel,
            cmd: d.cmd,
            values: d.values,
            rssi_db: b.rssi_db,
            repeats: 1,
            freq_hz: b.freq_hz,
            // A tyre sensor's ID can be rebuilt from its pulses, a car key's rolling code read from them.
            pulses_us: if d.protocol.starts_with("tpms_") || carkeys::rolling(d.protocol) { Vec::new() } else { b.pulses.iter().take(2000).copied().collect() },
            fsk: b.fsk,
        };
        self.pending.push(Pending {
            key,
            dev,
            last_s: self.now_s,
        });
    }

    fn flush(&mut self, out: &mut ChannelOutput) {
        let now = self.now_s;
        if let Some((d, b, _)) = self.half.take_if(|h| now - h.2 > JOIN_S) {
            self.add(d, &b);
        }
        self.pending.retain(|p| {
            let done = now - p.last_s > REPEAT_S;
            if done {
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "ism".into(),
                    payload: serde_json::to_value(&p.dev).unwrap(),
                });
            }
            !done
        });
    }
}

/// The protocol half on its own, for a flowgraph that builds the OOK front end from blocks: on/off
/// levels (above 0.5 is on) at `rate` become pulse trains, then `ism` events as the decoder's own.
/// The levels carry no strength, so `rssi_db` is 0.
pub struct OokLevels {
    ism: Ism,
    pulser: frontend::Pulser,
    min: u32,
    max_gap: u32,
    dt_us: f64,
}

impl OokLevels {
    pub fn new(settings: Settings, rate: f64) -> Self {
        let dt_us = 1e6 / rate;
        let min = ((settings.min_pulse_us as f64 / dt_us).round() as u32).max(1);
        let max_gap = ((settings.max_gap_us as f64 / dt_us).round() as u32).max(2);
        Self { ism: Ism::new(settings, rate), pulser: Default::default(), min, max_gap, dt_us }
    }

    pub fn process(&mut self, levels: &[f32], out: &mut ChannelOutput) {
        for &l in levels {
            if let Some(p) = self.pulser.push(l > 0.5, self.min, self.max_gap) {
                let pulses = p.iter().map(|&x| (x as f64 * self.dt_us).round() as u32).collect();
                self.ism.handle(Burst { pulses, rssi_db: 0.0, freq_hz: 0.0, fsk: false }, out);
            }
        }
        self.ism.now_s += levels.len() as f64 / self.ism.rate;
        self.ism.flush(out);
    }
}

impl RxChannel for Ism {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.fe.process(iq, &mut self.bursts);
        self.now_s += iq.len() as f64 / self.rate;
        for b in std::mem::take(&mut self.bursts) {
            self.handle(b, out);
        }
        self.flush(out);
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap()
    }

    /// Keys left out keep their value, so the app can send only `protocols_disabled`.
    fn set_settings(&mut self, v: Value) -> Result<()> {
        let mut all = self.settings();
        if let (Some(o), Value::Object(new)) = (all.as_object_mut(), v) {
            o.extend(new);
        }
        let s: Settings =
            serde_json::from_value(all).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if (s.min_pulse_us, s.max_gap_us) != (self.settings.min_pulse_us, self.settings.max_gap_us)
        {
            self.fe = FrontEnd::new(self.rate, s.min_pulse_us, s.max_gap_us);
        }
        if s.flex_conf != self.settings.flex_conf {
            self.flex = load_flex(&s.flex_conf);
        }
        if s.tpms_salt != self.settings.tpms_salt {
            self.key = tpms::Key::from_salt(s.tpms_salt.as_deref());
        }
        self.disabled = disabled(&s);
        self.settings = s;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decoders::tests::*;
    use frontend::tests::render;

    fn run(frames: &[Vec<u32>], rate: f64, fsk: bool, settings: Value) -> Vec<PluginEvent> {
        let mut ch = IsmPlugin.create(settings, rate).unwrap();
        let mut iq = render(frames, rate, fsk, 20_000.0, 0.03);
        iq.extend(vec![Complex32::default(); (rate * 0.6) as usize]);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        out.events
    }

    /// A raw IQ capture in URH's formats: `.complex` (f32 pairs), `.complex16s` (i8 pairs),
    /// `.complex16u` (u8 pairs), `.complex32s` (i16 pairs).
    /// `RUSTSDR_ISM_IQ=path RUSTSDR_ISM_RATE=1000000 cargo test -p sdr-ch-ism real_ism_recording
    /// -- --ignored --nocapture`; `RUSTSDR_ISM_EXPECT=text`: some event must contain that text
    /// (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_ism_recording() {
        let path = std::env::var("RUSTSDR_ISM_IQ").expect("RUSTSDR_ISM_IQ");
        let rate: f64 = std::env::var("RUSTSDR_ISM_RATE").map_or(1e6, |v| v.parse().unwrap());
        let raw = std::fs::read(&path).unwrap();
        let mut iq: Vec<Complex32> = if path.ends_with(".complex16s") {
            raw.as_chunks::<2>().0.iter().map(|c| Complex32::new(c[0] as i8 as f32, c[1] as i8 as f32) / 128.0).collect()
        } else if path.ends_with(".complex16u") {
            raw.as_chunks::<2>().0.iter().map(|c| Complex32::new(c[0] as f32 - 127.5, c[1] as f32 - 127.5) / 128.0).collect()
        } else if path.ends_with(".complex32s") {
            raw.as_chunks::<4>().0.iter().map(|c| Complex32::new(i16::from_le_bytes([c[0], c[1]]) as f32, i16::from_le_bytes([c[2], c[3]]) as f32) / 32768.0).collect()
        } else {
            raw.as_chunks::<8>().0.iter().map(|c| Complex32::new(f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]]))).collect()
        };
        iq.extend(vec![Complex32::default(); rate as usize]);
        let mut ch = IsmPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        let lines: Vec<String> = out.events.iter().map(|e| format!("{} {}", e.kind, e.payload)).collect();
        for l in &lines {
            println!("{l}");
        }
        assert!(!lines.is_empty());
        if let Ok(want) = std::env::var("RUSTSDR_ISM_EXPECT") {
            assert!(lines.iter().any(|l| l.contains(&want)), "no event with {want}");
        }
    }

    fn devices(ev: &[PluginEvent]) -> Vec<Device> {
        ev.iter()
            .filter(|e| e.kind == "ism")
            .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
            .collect()
    }

    #[test]
    fn decodes_through_rf_at_several_rates() {
        let cases: Vec<(Vec<u32>, &str, &str)> = vec![
            (trit_frame("0F000F000FFF", 350), "arc", "C"),
            (chip(&bits_of(0xA5C3E7, 24), 320), "ev1527", "A5C3E"),
            (
                newkaku_frame(0x12_3456, false, true, 5, None, 275),
                "newkaku",
                "0123456",
            ),
            (alecto_frame(0x42, 215, 61), "alecto_v3", "42"),
            (conrad_frame(0x0033, 281), "conrad_pool", "0033"),
            (
                keeloq_frame(&hcs300_bits(0x1234_5678, 0x0F0_0BA5, 4, false, false)),
                "keeloq",
                "0F00BA5",
            ),
            (dooya_frame(0x0102_0304, 7, 0x11), "dooya_v4", "01020304"),
        ];
        for rate in [250_000.0, 2_400_000.0] {
            for (frame, proto, id) in &cases {
                let ev = run(
                    &[frame.clone(), frame.clone(), frame.clone()],
                    rate,
                    false,
                    Value::Null,
                );
                let d = devices(&ev);
                assert_eq!(d.len(), 1, "{rate} {proto}: {ev:?}");
                assert_eq!(
                    (d[0].protocol.as_str(), d[0].id.as_str(), d[0].repeats),
                    (*proto, *id, 3),
                    "{rate}"
                );
                assert!((d[0].freq_hz - 20_000.0).abs() < 2000.0, "{}", d[0].freq_hz);
                assert!(
                    d[0].rssi_db > -8.0 && d[0].rssi_db < -4.0,
                    "{}",
                    d[0].rssi_db
                );
                assert!(
                    ev.iter().all(|e| e.kind == "ism"),
                    "{rate} {proto}: stray events {ev:?}"
                );
            }
        }
    }

    /// A zero-IF radio's centre spike (a DC level in the channel) once hid every OOK burst.
    #[test]
    fn decodes_beside_a_dc_spike() {
        let rate = 2_048_000.0;
        let frame = chip(&bits_of(0xA5C3E7, 24), 320);
        let dc = Complex32::new(0.2, 0.1);
        let mut ch = IsmPlugin.create(Value::Null, rate).unwrap();
        let mut iq: Vec<Complex32> = render(&[frame.clone(), frame.clone(), frame], rate, false, 20_000.0, 0.003)
            .into_iter()
            .map(|x| x * 0.1 + dc)
            .collect();
        iq.extend(vec![dc; (rate * 0.6) as usize]);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        let d = devices(&out.events);
        assert_eq!(d.len(), 1, "{:?}", out.events);
        assert_eq!((d[0].protocol.as_str(), d[0].id.as_str()), ("ev1527", "A5C3E"));
    }

    #[test]
    fn decodes_fsk() {
        let frame = dooya_frame(0xA1B2_C3D4, 1, 2);
        for rate in [250_000.0, 1_000_000.0] {
            let d = devices(&run(
                &[frame.clone(), frame.clone()],
                rate,
                true,
                Value::Null,
            ));
            assert_eq!(d.len(), 1, "{rate}");
            assert_eq!(
                (d[0].protocol.as_str(), d[0].id.as_str(), d[0].repeats),
                ("dooya_v4", "A1B2C3D4", 2)
            );
        }
    }

    #[test]
    fn raw_event_for_unknown_bursts() {
        let odd: Vec<u32> = (0..30)
            .flat_map(|k| [200 + 37 * (k % 5), 900 - 61 * (k % 7)])
            .chain([300, 20_000])
            .collect();
        let ev = run(std::slice::from_ref(&odd), 1_000_000.0, false, Value::Null);
        let raw: Vec<_> = ev.iter().filter(|e| e.kind == "ism_raw").collect();
        assert_eq!(raw.len(), 1, "{ev:?}");
        let pulses = raw[0].payload["pulses_us"].as_array().unwrap();
        assert_eq!(pulses.len(), odd.len());
        assert!(raw[0].payload["guess"].is_array());
        let ev = run(&[odd], 1_000_000.0, false, json!({ "raw_events": false }));
        assert!(ev.is_empty());
    }

    #[test]
    fn disabled_protocols_fall_through() {
        let frame = trit_frame("0F000F000FFF", 350);
        let d = devices(&run(
            std::slice::from_ref(&frame),
            1_000_000.0,
            false,
            json!({ "protocols_disabled": ["arc"] }),
        ));
        assert_eq!(d[0].protocol, "ev1527");
    }

    #[test]
    fn separate_presses_are_separate_events() {
        let mut ch = IsmPlugin.create(Value::Null, 1_000_000.0).unwrap();
        let frame = newkaku_frame(0x55, false, true, 1, None, 275);
        let mut out = ChannelOutput::default();
        for _ in 0..2 {
            ch.process(
                &render(
                    &[frame.clone(), frame.clone()],
                    1_000_000.0,
                    false,
                    // Off 0 Hz: a carrier exactly there is removed with the DC spike.
                    10_000.0,
                    0.03,
                ),
                &mut out,
            );
            ch.process(&vec![Complex32::default(); 700_000], &mut out);
        }
        let d = devices(&out.events);
        assert_eq!(d.len(), 2);
        assert!(d.iter().all(|x| x.repeats == 2), "{d:?}");
    }

    /// A Citroën tyre sensor through RF: one event, its ID only as this receiver's hash, no pulses.
    #[test]
    fn tyre_sensor_through_rf() {
        let frame = tpms::synth::citroen_frame(0x1A2B_3C4D, 230.5, 21);
        let mut ids = Vec::new();
        for rate in [250_000.0, 1_000_000.0] {
            let ev = run(&[frame.clone(), frame.clone(), frame.clone()], rate, true, Value::Null);
            let d = devices(&ev);
            assert_eq!(d.len(), 1, "{rate}: {ev:?}");
            assert_eq!((d[0].protocol.as_str(), d[0].repeats), ("tpms_citroen", 3));
            assert_eq!(d[0].values["pressure_kpa"], 230.5);
            assert_eq!(d[0].values["temperature_c"], 21.0);
            assert!(d[0].pulses_us.is_empty() && d[0].id.len() == 6, "{:?}", d[0]);
            let text = serde_json::to_string(&ev.iter().map(|e| &e.payload).collect::<Vec<_>>()).unwrap();
            assert!(!text.to_uppercase().contains("1A2B3C4D") && !text.contains("pulses_us"), "{text}");
            ids.push(d[0].id.clone());
        }
        // Each receiver has its own key.
        assert_ne!(ids[0], ids[1]);
    }

    /// A counter-based car-alarm remote through RF: one event naming it, nothing from its bits.
    #[test]
    fn car_alarm_remote_named_only() {
        let frame = counter_alarm(&bits_of(0x12_3456_789A, 41), 400);
        let ev = run(&[frame.clone(), frame.clone(), frame], 1_000_000.0, false, Value::Null);
        let d = devices(&ev);
        assert_eq!(d.len(), 1, "{ev:?}");
        assert_eq!((d[0].protocol.as_str(), d[0].id.as_str(), d[0].repeats), ("car_alarm_remote", "-", 3));
        assert!(ev.iter().all(|e| e.kind == "ism"), "{ev:?}");
        let p = &ev[0].payload;
        let keys: Vec<&str> = p.as_object().unwrap().keys().map(String::as_str).collect();
        assert!(!keys.contains(&"pulses_us") && p["values"].as_object().is_none_or(|v| v.is_empty()), "{p}");
        assert!(p["channel"].is_null() && p["cmd"].is_null(), "{p}");
    }

    /// NRZ bits (MSB first) as a pulse train at `us` per bit: runs of equal bits, first a mark.
    fn nrz_pulses(hex: &str, us: f64) -> Vec<u32> {
        let bits: Vec<bool> = hex.chars().flat_map(|c| { let v = c.to_digit(16).unwrap(); (0..4).rev().map(move |i| v >> i & 1 == 1) }).collect();
        let mut p: Vec<u32> = bits.chunk_by(|a, b| a == b).skip_while(|r| !r[0]).map(|r| (r.len() as f64 * us).round() as u32).collect();
        if p.len() % 2 == 1 {
            p.push(20_000);
        }
        *p.last_mut().unwrap() = 20_000;
        p
    }

    /// An 868 MHz LaCrosse IT+ (TX29) frame through FSK and a Nexus sensor's twelve repeats through OOK.
    #[test]
    fn weather_sensors_through_rf() {
        let frame = nrz_pulses("aaaaaa2dd49284486aec", 57.0);
        for rate in [250_000.0, 1_000_000.0] {
            let d = devices(&run(std::slice::from_ref(&frame), rate, true, Value::Null));
            assert_eq!(d.len(), 1, "{rate}: {d:?}");
            assert_eq!((d[0].protocol.as_str(), d[0].id.as_str()), ("lacrosse_it", "0A"));
            assert_eq!(d[0].values["temperature_c"], 4.8);
        }
        let word = 0x32A04BF38u64;
        let mut f: Vec<u32> = (0..36).rev().flat_map(|i| [500, if word >> i & 1 == 1 { 2000 } else { 1000 }]).collect();
        f.extend([500, 4000]);
        let d = devices(&run(&vec![f; 12], 1_000_000.0, false, Value::Null));
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!((d[0].protocol.as_str(), d[0].id.as_str(), d[0].values["humidity"].as_u64()), ("nexus", "32", Some(56)));
    }

    /// rtl_433_tests recordings (github.com/merbanan/rtl_433_tests; no licence, so read only from a local
    /// copy, never committed): every `.cu8` under `RUSTSDR_ISM_DIR` with a `.json` naming a weather
    /// family decoded here goes through the receiver. Per family: files where every expected reading came out.
    #[test]
    #[ignore]
    fn real_weather_recordings() {
        let Ok(dir) = std::env::var("RUSTSDR_ISM_DIR") else { return };
        let family = |model: &str| -> Option<&str> {
            let m = |p: &str| model.starts_with(p);
            Some(match () {
                _ if m("LaCrosse-TX29") || m("LaCrosse-TX35") => "lacrosse_it",
                _ if m("Bresser-5in1") || m("Bresser-ProRain") => "bresser_5in1",
                _ if m("Bresser-6in1") => "bresser_6in1",
                _ if m("Bresser-7in1") => "bresser_7in1",
                _ if m("Fineoffset-WH24") || m("Fineoffset-WH65") || m("Fineoffset-WS69") => "fineoffset_wh24",
                _ if m("AmbientWeather-WH31") || m("EcoWitt-WH40") => "ecowitt_wh31",
                _ if m("Fineoffset-WHx080") => "fineoffset_wh1080",
                _ if m("Oregon-") && !m("Oregon-CM") && !m("Oregon-v1") => "oregon",
                _ if m("Hideki-") => "cresta",
                _ if m("LaCrosse-TX141") || m("TFA-303221") => "lacrosse_tx141",
                _ if m("Rubicson-Temperature") => "rubicson",
                _ if m("Nexus-T") => "nexus",
                _ if m("Prologue-") => "prologue",
                _ if m("TFA-TwinPlus") => "tfa_twin_plus",
                _ if m("TFA-Pool") => "tfa_pool",
                _ if m("Auriol-HG02832") => "auriol_hg02832",
                _ if m("Auriol-AFW2A1") => "auriol_afw2a1",
                _ if m("Auriol-AHFL") => "auriol_ahfl",
                _ if m("Auriol-AFT77B2") => "auriol_aft77b2",
                _ => return None,
            })
        };
        let mut files = Vec::new();
        let mut todo = vec![std::path::PathBuf::from(dir)];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                } else if p.extension().is_some_and(|x| x == "cu8") && p.with_extension("json").exists() {
                    files.push(p);
                }
            }
        }
        files.sort();
        let mut tally: std::collections::BTreeMap<&str, (u32, u32)> = Default::default();
        let mut extra = 0;
        for f in files {
            let text = std::fs::read_to_string(f.with_extension("json")).unwrap_or_default();
            let want: Vec<(&str, Value)> = text
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter(|v| v["subtype"].as_u64().is_none_or(|s| s == 0) || v["model"] != "Fineoffset-WHx080")
                .filter_map(|v| Some((family(v["model"].as_str()?)?, v)))
                .collect();
            let name = f.file_name().unwrap().to_string_lossy().to_string();
            let rate = name.split(['_', '.']).find_map(|s| s.strip_suffix('k')?.parse::<f64>().ok()).unwrap_or(250.0) * 1000.0;
            let raw = std::fs::read(&f).unwrap();
            let mut iq: Vec<Complex32> = raw.as_chunks::<2>().0.iter().map(|c| Complex32::new((c[0] as f32 - 127.5) / 127.5, (c[1] as f32 - 127.5) / 127.5)).collect();
            iq.extend(vec![Complex32::default(); (rate * 0.6) as usize]);
            let mut ch = IsmPlugin.create(Value::Null, rate).unwrap();
            let mut out = ChannelOutput::default();
            for c in iq.chunks(8192) {
                ch.process(c, &mut out);
            }
            let got = devices(&out.events);
            let close = |a: &Value, b: &Value, tol: f64| a.as_f64().is_none_or(|a| b.as_f64().is_some_and(|b| (a - b).abs() <= tol));
            let ok = want.iter().all(|(fam, v)| {
                got.iter().any(|d| {
                    d.protocol == *fam
                        && close(&v["temperature_C"], &d.values.get("temperature_c").cloned().unwrap_or(Value::Null), 0.11)
                        && close(&v["humidity"], &d.values.get("humidity").cloned().unwrap_or(Value::Null), 0.6)
                        && close(&v["rain_mm"], &d.values.get("rain_mm").cloned().unwrap_or(Value::Null), 0.6)
                        && v["id"].as_u64().is_none_or(|id| u64::from_str_radix(&d.id, 16) == Ok(id))
                        && v["battery_ok"].as_f64().zip(d.values.get("battery_low").and_then(Value::as_bool)).is_none_or(|(ok, low)| (ok >= 0.5) != low)
                })
            });
            // A weather decode the reference did not report in this file is a false one.
            let wrong: Vec<_> = got.iter().filter(|d| weather::PROTOCOLS.iter().any(|x| x.name == d.protocol) && !want.iter().any(|w| w.0 == d.protocol)).collect();
            if !wrong.is_empty() {
                println!("WRONG {}: {:?}", f.display(), wrong.iter().map(|d| (&d.protocol, &d.id, &d.values)).collect::<Vec<_>>());
            }
            extra += wrong.len();
            let Some(first) = want.first() else { continue };
            let t = tally.entry(first.0).or_default();
            t.1 += 1;
            t.0 += ok as u32;
            if !ok {
                let g: Vec<_> = got.iter().map(|d| (&d.protocol, &d.id, &d.values)).collect();
                println!("MISS {}: want {:?} got {g:?}", f.display(), want.iter().map(|w| w.1.to_string()).collect::<Vec<_>>());
            }
        }
        for (fam, (ok, n)) in &tally {
            println!("{fam}: {ok} of {n} files");
        }
        println!("weather decodes the reference did not report: {extra}");
    }

    /// The two packets of a Security+ press become one event with the fixed ID; a lone packet is
    /// reported on its own once its partner is overdue.
    #[test]
    fn security_plus_packets_are_joined() {
        use gates::tests::secplus_v1_frame;
        let r = [2, 1, 0, 2, 1, 0, 0, 2, 1, 1];
        let (p1, p2) = (secplus_v1_frame(500, r, [0, 0, 0, 0, 0, 0, 0, 0, 0, 1]), secplus_v1_frame(1500, r, [0, 0, 0, 0, 0, 0, 0, 1, 2, 1]));
        let d = devices(&run(&[p1.clone(), p2], 1e6, false, Value::Null));
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!((d[0].protocol.as_str(), d[0].id.as_str(), d[0].cmd.as_deref()), ("secplus_v1", "2187", Some("left")));
        let mut ch = IsmPlugin.create(Value::Null, 1e6).unwrap();
        let mut out = ChannelOutput::default();
        ch.process(&render(&[p1], 1e6, false, 20_000.0, 0.03), &mut out);
        for _ in 0..200 {
            ch.process(&[Complex32::default(); 8192], &mut out);
        }
        let d = devices(&out.events);
        assert_eq!((d.len(), d[0].id.as_str(), d[0].values["packet"].as_u64()), (1, "-", Some(1)), "{d:?}");
    }

    /// Linear Delta-3's 16-pulse frames get through the front end; other short bursts are dropped.
    #[test]
    fn short_bursts_only_for_rows_that_want_them() {
        let f: Vec<u32> = (0..8).flat_map(|k| if 0xA6 >> (7 - k) & 1 == 1 { [500, 3500] } else { [2000, 2000] }).collect();
        let mut f = f;
        *f.last_mut().unwrap() = 40_000;
        let d = devices(&run(&[f.clone(), f.clone()], 1e6, false, Value::Null));
        assert_eq!((d.len(), d[0].protocol.as_str(), d[0].id.as_str()), (1, "linear_delta3", "A6"), "{d:?}");
        f[4] = 1200;
        assert!(run(&[f.clone(), f], 1e6, false, Value::Null).is_empty());
    }

    #[test]
    fn forcing_a_family_and_the_rssi_threshold() {
        let frame = trit_frame("0F000F000FFF", 350);
        let one = |s: Value| devices(&run(std::slice::from_ref(&frame), 1e6, false, s));
        assert_eq!(one(json!({ "force": "ev1527" }))[0].protocol, "ev1527");
        assert!(one(json!({ "force": "newkaku" })).is_empty());
        // The burst is about −6 dBFS.
        assert_eq!(one(json!({ "min_rssi_db": -20.0 }))[0].protocol, "arc");
        assert!(run(std::slice::from_ref(&frame), 1e6, false, json!({ "min_rssi_db": 0.0 })).is_empty());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&IsmPlugin);
    }

    #[test]
    fn switching_protocols_off_keeps_the_other_settings() {
        let mut ch = IsmPlugin.create(serde_json::json!({ "min_pulse_us": 40 }), 1e6).unwrap();
        ch.set_settings(serde_json::json!({ "protocols_disabled": ["newkaku"] })).unwrap();
        let s = ch.settings();
        assert_eq!((s["min_pulse_us"].as_u64(), &s["protocols_disabled"]), (Some(40), &serde_json::json!(["newkaku"])));
        assert!(decoders::names().any(|n| n == "newkaku") && decoders::names().count() > 50);
    }
}
