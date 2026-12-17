//! ISM-band (315 / 433.92 / 868 MHz) device decoder channel.
//!
//! IQ → OOK envelope slicer and FSK discriminator ([`frontend`]) → pulse trains → router and
//! protocol decoders ([`decoders`]) → repeat suppression → events:
//! - `ism`: `{protocol, id, channel, cmd, values: {temperature_c, humidity, battery_low, …},
//!   rssi_db, repeats, freq_hz}`. Tyre sensors ([`tpms`], protocol `tpms_…`, values
//!   `{pressure_kpa, temperature_c, …}`) carry a per-receiver keyed hash as `id` and no `pulses_us`. Repeats of the same decode within 500 ms are folded into one event,
//!   sent once the repeats stop. `freq_hz` is the carrier offset from the channel centre.
//! - `ism_raw` (if `raw_events`): `{pulses_us, guess: [{protocol, score}], rssi_db, freq_hz, fsk,
//!   frame}` for bursts no decoder accepted; `frame` ([`fsk::Frame`]) for FSK bursts with a bit
//!   clock. FSK bursts without a bit clock and irregular OOK bursts are noise and dropped.

pub mod decoders;
pub mod frontend;
pub mod fsk;
pub mod tpms;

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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_pulse_us: 25,
            max_gap_us: 7000,
            raw_events: true,
            protocols_disabled: Vec::new(),
        }
    }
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
}

impl Ism {
    fn new(settings: Settings, rate: f64) -> Self {
        let fe = FrontEnd::new(rate, settings.min_pulse_us, settings.max_gap_us);
        Self {
            settings,
            rate,
            fe,
            now_s: 0.0,
            pending: Vec::new(),
            bursts: Vec::new(),
            key: tpms::Key::new(),
        }
    }

    fn handle(&mut self, b: Burst, out: &mut ChannelOutput) {
        let dis = &self.settings.protocols_disabled;
        let found = match decoders::route(&b.pulses, dis, &self.key) {
            Some(d) => vec![d],
            None => decoders::route_frames(&b.pulses, dis, &self.key),
        };
        if found.is_empty() {
            if self.settings.raw_events {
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
            self.add(d, &b);
        }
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
            // A tyre sensor's ID can be rebuilt from its pulses.
            pulses_us: if d.protocol.starts_with("tpms_") { Vec::new() } else { b.pulses.iter().take(2000).copied().collect() },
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

    fn set_settings(&mut self, v: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if (s.min_pulse_us, s.max_gap_us) != (self.settings.min_pulse_us, self.settings.max_gap_us)
        {
            self.fe = FrontEnd::new(self.rate, s.min_pulse_us, s.max_gap_us);
        }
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
                rolling_frame(0x1234_5678, 0x0F0_0BA5, 4, false),
                "rolling_code",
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

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&IsmPlugin);
    }
}
