//! Probe points inside a decoder (the constellation inside DVB-T, the eye inside AIS …), drawn as
//! the Flowgraph tab draws its probes. A probe is off until the decoder's settings turn it on, and
//! the decoder only builds what it would show when it is, so an unwatched probe costs one test.
//! While on it sends a `decoder_probe` event at most 15 times a second: `{block, probe, rate, sps,
//! range, points}`, as a flowgraph's `flow_probe`.

use crate::ChannelOutput;
use sdr_core::{Complex32, PluginEvent};
use serde_json::json;
use std::collections::VecDeque;

/// Updates a second, and the most points in one (a constellation sends half as many).
const PROBE_HZ: f64 = 15.0;
const POINTS: usize = 1024;

/// Settings that only turn a decoder's probes on or off (`{"probes": true}`), which the decoder
/// takes without touching its other settings.
pub fn probes_only(settings: &serde_json::Value) -> Option<bool> {
    let m = settings.as_object().filter(|m| m.len() == 1)?;
    m.get("probes")?.as_bool()
}

/// Settings that do not mention the probes keep them as they are (the app's other controls send
/// whole settings without them).
pub fn keep_probes(settings: &mut serde_json::Value, on: bool) {
    if let Some(m) = settings.as_object_mut() {
        m.entry("probes").or_insert(on.into());
    }
}

pub struct Probe {
    /// Whether anyone watches it; set from the decoder's settings.
    pub on: bool,
    name: &'static str,
    /// "constellation", "eye", "scope" or "histogram".
    kind: &'static str,
    rate: f64,
    sps: f64,
    every: usize,
    count: usize,
    real: VecDeque<f32>,
    iq: VecDeque<Complex32>,
}

impl Probe {
    /// A probe called `name`, drawn as `kind`, on items at `rate` a second (`sps` of them a symbol, for an eye).
    pub fn new(name: &'static str, kind: &'static str, rate: f64, sps: f64) -> Self {
        Self { on: false, name, kind, rate, sps, every: (rate / PROBE_HZ).max(1.0) as usize, count: 0, real: VecDeque::new(), iq: VecDeque::new() }
    }

    /// Complex items (a constellation).
    pub fn iq(&mut self, x: &[Complex32], out: &mut ChannelOutput) {
        if !self.on {
            return;
        }
        self.iq.extend(x.iter().copied().filter(|s| s.is_finite()));
        self.iq.drain(..self.iq.len().saturating_sub(POINTS / 2));
        self.tick(x.len(), out);
    }

    /// Real items (an eye, scope or histogram).
    pub fn real(&mut self, x: &[f32], out: &mut ChannelOutput) {
        if !self.on {
            return;
        }
        self.real.extend(x.iter().copied().filter(|s| s.is_finite()));
        self.real.drain(..self.real.len().saturating_sub(POINTS));
        self.tick(x.len(), out);
    }

    fn tick(&mut self, n: usize, out: &mut ChannelOutput) {
        self.count += n;
        if self.count < self.every || self.real.len() + self.iq.len() == 0 {
            return;
        }
        self.count = 0;
        let round = |v: f32| (v * 1e4).round() / 1e4;
        let peak = self.real.iter().fold(1e-9f32, |m, v| m.max(v.abs()));
        let points = if self.kind == "constellation" {
            json!(self.iq.iter().map(|s| [round(s.re), round(s.im)]).collect::<Vec<_>>())
        } else if self.kind == "histogram" {
            let mut h = vec![0u32; 64];
            for v in &self.real {
                h[(((v / peak + 1.0) * 32.0) as usize).min(63)] += 1;
            }
            json!(h)
        } else {
            json!(self.real.iter().map(|&v| round(v)).collect::<Vec<_>>())
        };
        let payload = json!({ "block": self.name, "probe": self.kind, "rate": self.rate, "sps": self.sps, "range": round(peak), "points": points });
        out.events.push(PluginEvent { source: 0, kind: "decoder_probe".into(), payload });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_is_silent_until_on_then_paced() {
        let mut p = Probe::new("eye A", "eye", 1_500.0, 5.0);
        let mut out = ChannelOutput::default();
        p.real(&[1.0; 1_000], &mut out);
        assert!(out.events.is_empty() && p.real.is_empty(), "off: nothing kept, nothing sent");
        p.on = true;
        p.real(&[0.5; 50], &mut out);
        assert!(out.events.is_empty(), "under 1/15 s");
        p.real(&[f32::NAN, -0.5].repeat(30), &mut out);
        let e = &out.events[0];
        assert_eq!((e.kind.as_str(), e.payload["probe"].as_str(), e.payload["sps"].as_f64()), ("decoder_probe", Some("eye"), Some(5.0)));
        assert_eq!(e.payload["points"].as_array().unwrap().len(), 80, "NaN dropped");

        let mut c = Probe::new("carriers", "constellation", 15.0, 1.0);
        c.on = true;
        c.iq(&vec![Complex32::new(0.7, -0.7); 2_000], &mut out);
        assert_eq!(out.events[1].payload["points"].as_array().unwrap().len(), 512);
    }

    #[test]
    fn probes_only_reads_just_the_switch() {
        assert_eq!(probes_only(&json!({ "probes": true })), Some(true));
        assert_eq!(probes_only(&json!({ "probes": false })), Some(false));
        assert_eq!(probes_only(&json!({ "probes": true, "sid": 1 })), None);
        assert_eq!(probes_only(&json!({ "probes": 1 })), None);
        assert_eq!(probes_only(&json!(null)), None);
        let mut s = json!({ "sid": 1 });
        keep_probes(&mut s, true);
        assert_eq!(s, json!({ "sid": 1, "probes": true }));
        let mut s = json!({ "probes": false });
        keep_probes(&mut s, true);
        assert_eq!(s["probes"], false);
        let mut s = json!(null);
        keep_probes(&mut s, true);
        assert!(s.is_null());
    }
}
