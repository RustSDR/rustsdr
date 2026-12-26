//! The session's state as the tools see it, rebuilt from its events, plus a log of what the
//! decoders heard that assistants read with a cursor.

use sdr_core::{DeviceInfo, Event};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

/// Events kept for `read_events`; older ones are dropped.
const LOG_MAX: usize = 5000;
/// Payloads larger than this (pictures, video frames) keep only their small fields.
const PAYLOAD_MAX: usize = 2000;
/// High-rate or bulky kinds not worth an assistant's attention (levels, picture lines, counters).
const NOT_LOGGED: &[&str] = &[
    "level",
    "video",
    "sstv_line",
    "fax_line",
    "wxsat_line",
    "wxsat_soft",
    "digital_symbols",
    "atv_status",
    "wxsat_status",
    "drm_status",
    "adsb",
    "modes_frame",
    "uat_status",
    "analysis",
    "gsm_block",
    "mpx",
];

pub struct Channel {
    pub plugin: String,
    pub offset_hz: f64,
    pub settings: Value,
    /// Last "level" event (`{db, open, …}`) and RDS (`{ps, rt, …}`) of a radio channel.
    pub level: Value,
    pub rds: Value,
    /// Last "analysis" measurement of an analyser channel (used by the analyze_signal tool).
    pub analysis: Value,
}

/// Adds to an event's payload (names of callers) before it is logged.
pub type Annotate = Box<dyn Fn(&mut Value) + Send>;

#[derive(Default)]
pub struct Live {
    /// Last answer to `ListDevices`.
    pub devices: Option<Vec<DeviceInfo>>,
    pub device: Option<DeviceInfo>,
    pub sample_rates: Vec<f64>,
    pub device_settings: Value,
    pub center_hz: f64,
    pub rate: f64,
    pub running: bool,
    pub channels: BTreeMap<u32, Channel>,
    /// Last spectrum: (centre Hz, sample rate, dB per bin, lowest frequency first).
    pub spectrum: Option<(f64, f64, Vec<f32>)>,
    log: VecDeque<Value>,
    seq: u64,
    /// Adds names to `digital` call events before they are logged (`from_name` / `to_name`).
    pub annotate: Option<Annotate>,
}

pub(crate) fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// About how long `v` is as JSON, without writing it out (a number counts 6, true/false/null 5).
fn json_len(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len() + 2,
        Value::Array(a) => a.iter().map(|x| json_len(x) + 1).sum::<usize>() + 2,
        Value::Object(o) => o.iter().map(|(k, x)| k.len() + 4 + json_len(x)).sum::<usize>() + 2,
        Value::Number(_) => 6,
        _ => 5,
    }
}

/// Drops the bulky fields of a large payload.
fn trim(p: &Value) -> Value {
    if json_len(p) <= PAYLOAD_MAX {
        return p.clone();
    }
    match p.as_object() {
        Some(o) => Value::Object(
            o.iter()
                .filter(|(_, v)| json_len(v) < 200)
                .map(|(k, v)| (k.clone(), v.clone()))
                .chain([("omitted".to_string(), json!("large fields left out"))])
                .collect(),
        ),
        None => json!({ "omitted": "large payload left out" }),
    }
}

impl Live {
    pub fn update(&mut self, e: &Event) {
        match e {
            Event::Devices(d) => self.devices = Some(d.clone()),
            Event::DeviceOpened(d) => self.device = Some(d.clone()),
            Event::DeviceClosed => {
                (self.device, self.running, self.spectrum) = (None, false, None);
                (self.sample_rates, self.device_settings) = (Vec::new(), Value::Null);
                self.channels.clear();
            }
            Event::Running(on) => self.running = *on,
            Event::DeviceCaps {
                sample_rates,
                settings,
                ..
            } => {
                (self.sample_rates, self.device_settings) = (sample_rates.clone(), settings.clone())
            }
            Event::FrequencyChanged { hz } => self.center_hz = *hz,
            Event::SampleRateChanged { hz } => self.rate = *hz,
            Event::ChannelAdded {
                id,
                plugin,
                offset_hz,
                settings,
            } => {
                self.channels.insert(
                    *id,
                    Channel {
                        plugin: plugin.clone(),
                        offset_hz: *offset_hz,
                        settings: settings.clone(),
                        level: Value::Null,
                        rds: Value::Null,
                        analysis: Value::Null,
                    },
                );
            }
            Event::ChannelOffset { id, offset_hz } => {
                _ = self.channels.get_mut(id).map(|c| c.offset_hz = *offset_hz)
            }
            Event::ChannelSettings { id, settings } => {
                _ = self
                    .channels
                    .get_mut(id)
                    .map(|c| c.settings = settings.clone())
            }
            Event::ChannelRemoved { id } => _ = self.channels.remove(id),
            Event::Spectrum {
                center_hz,
                sample_rate,
                db,
            } => {
                (self.center_hz, self.rate) = (*center_hz, *sample_rate);
                // Into the last frame's buffer: no new allocation per frame.
                let (c, r, bins) = self.spectrum.get_or_insert_with(Default::default);
                (*c, *r) = (*center_hz, *sample_rate);
                bins.clone_from(db);
            }
            Event::InputLevel { .. } => {}
            Event::Plugin(p) => {
                if let Some(c) = self.channels.get_mut(&p.source) {
                    match p.kind.as_str() {
                        "level" => c.level = p.payload.clone(),
                        "rds" => c.rds = p.payload.clone(),
                        "analysis" => c.analysis = p.payload.clone(),
                        _ => {}
                    }
                }
                if !NOT_LOGGED.contains(&p.kind.as_str()) {
                    let mut data = trim(&p.payload);
                    if p.kind == "remote_id" {
                        sdr_remoteid::coarse_operator(&mut data); // a drone pilot's position is personal data
                    }
                    if p.kind == "gnss"
                        && let (Some(la), Some(lo)) = (data["fix"]["lat"].as_f64(), data["fix"]["lon"].as_f64())
                    {
                        // The fix is the user's own position: round to ~1 km, like operator positions.
                        let (la, lo) = sdr_remoteid::round_1km(la, lo);
                        data["fix"]["lat"] = json!(la);
                        data["fix"]["lon"] = json!(lo);
                        if let Some(m) = data["fix"].as_object_mut() {
                            m.remove("alt_m");
                        }
                    }
                    if let Some(f) = self.annotate.as_ref().filter(|_| p.kind == "digital") {
                        f(&mut data);
                    }
                    self.log(&p.kind, p.source, data);
                }
            }
            Event::Error(m) => self.log("error", 0, json!({ "message": m })),
        }
    }

    fn log(&mut self, kind: &str, channel: u32, data: Value) {
        self.seq += 1;
        self.log.push_back(json!({ "seq": self.seq, "time": unix_now(), "kind": kind, "channel": channel, "data": data }));
        if self.log.len() > LOG_MAX {
            self.log.pop_front();
        }
    }

    /// Forgets the radio state (another tab came to the front) but keeps the event log.
    pub fn reset_radio(&mut self) {
        let (log, seq, annotate) = (
            std::mem::take(&mut self.log),
            self.seq,
            self.annotate.take(),
        );
        *self = Self {
            log,
            seq,
            annotate,
            ..Default::default()
        };
    }

    /// Up to `limit` logged events after cursor `since` of the given kinds (all if empty), and the
    /// cursor to pass next time.
    pub fn events(&self, since: u64, kinds: &[String], limit: usize) -> (Vec<Value>, u64) {
        let hits: Vec<Value> = self
            .log
            .iter()
            .filter(|e| e["seq"].as_u64() > Some(since))
            .filter(|e| kinds.is_empty() || kinds.iter().any(|k| e["kind"] == k.as_str()))
            .take(limit)
            .cloned()
            .collect();
        let next = hits
            .last()
            .and_then(|e| e["seq"].as_u64())
            .filter(|_| hits.len() == limit)
            .unwrap_or(self.seq.max(since));
        (hits, next)
    }

    /// Cursor of the newest logged event.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The first radio (demodulator) channel: the one `tune` moves by default.
    pub fn radio(&self) -> Option<(u32, &Channel)> {
        self.channels
            .iter()
            .find(|(_, c)| c.plugin == "radio")
            .map(|(id, c)| (*id, c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_core::PluginEvent;

    #[test]
    fn large_payloads_are_trimmed_and_the_size_estimate_is_close() {
        let small = json!({ "call": "OZ1ABC", "n": 3, "ok": true, "list": [1, 2, 3] });
        let real = small.to_string().len();
        assert!((real / 2..=real * 2).contains(&json_len(&small)), "{} vs {real}", json_len(&small));
        assert_eq!(trim(&small), small);
        let big = json!({ "call": "OZ1ABC", "samples": vec![0.5; 2000] });
        assert_eq!(trim(&big), json!({ "call": "OZ1ABC", "omitted": "large fields left out" }));
    }

    #[test]
    fn events_page_with_a_cursor_and_filter() {
        let mut l = Live::default();
        for (i, kind) in ["rds", "level", "ais", "rds"].into_iter().enumerate() {
            l.update(&Event::Plugin(PluginEvent {
                source: 1,
                kind: kind.into(),
                payload: json!({ "n": i }),
            }));
        }
        let (all, next) = l.events(0, &[], 10);
        assert_eq!((all.len(), next), (3, 3), "level is not logged");
        let (rds, next) = l.events(0, &["rds".into()], 1);
        assert_eq!((rds[0]["data"]["n"].as_u64(), next), (Some(0), 1));
        let (rds, next) = l.events(next, &["rds".into()], 10);
        assert_eq!(
            (rds.len(), rds[0]["data"]["n"].as_u64(), next),
            (1, Some(3), 3)
        );
        let big = json!({ "mode": "Robot36", "pixels": "x".repeat(5000) });
        assert_eq!(trim(&big)["mode"], "Robot36");
        assert!(trim(&big).get("pixels").is_none());
    }
}
