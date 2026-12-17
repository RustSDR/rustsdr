//! Tone signalling on NFM channels: DTMF key strings and sequential-tone selective calls
//! (CCIR, ZVEI1/2/3, PZVEI, DZVEI, EEA, EIA). FM → 8 kHz audio → Goertzel detectors in sdr_dsp.
//! Emits `dtmf` {digits, freq_hz} once the keys stop for a second, and `selcall`
//! {standard, code, freq_hz} per call; `freq_hz` is the carrier offset from the channel centre.

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::dtmf::DtmfDetector;
use sdr_dsp::selcall::{self, SelcallDetector};
use sdr_dsp::{Decimator, Resampler};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(TonesPlugin);
}

const DEVIATION: f64 = 5_000.0;
const RATE: f64 = 8_000.0;
/// Keys separated by less than this belong to one string.
const DTMF_GAP_S: f64 = 1.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub dtmf: bool,
    /// "auto", "off" or a standard: CCIR, ZVEI1, ZVEI2, ZVEI3, PZVEI, DZVEI, EEA, EIA.
    pub selcall: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { dtmf: true, selcall: "auto".into() }
    }
}

fn selcall_detector(s: &Settings) -> Result<Option<SelcallDetector>> {
    match s.selcall.to_ascii_lowercase().as_str() {
        "off" => Ok(None),
        "auto" => Ok(Some(SelcallDetector::new(None, RATE))),
        n => selcall::standard(n)
            .map(|st| Some(SelcallDetector::new(Some(st), RATE)))
            .ok_or_else(|| Error::InvalidArgument(format!("unknown selcall standard {n}"))),
    }
}

struct TonesPlugin;

impl RxChannelPlugin for TonesPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "tones", name: "DTMF & selective call", min_sample_rate: 24_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        // ~24 kS/s keeps a ±5 kHz NFM signal whole.
        let factor = ((input_rate / 24_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Ok(Box::new(Tones {
            selcall: selcall_detector(&s)?,
            settings: s,
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, DEVIATION),
            rs: Resampler::new(rate, RATE),
            dtmf: DtmfDetector::new(RATE),
            iq: Vec::new(),
            fm_out: Vec::new(),
            audio: Vec::new(),
            dc: 0.0,
            keys: String::new(),
            key_dc: Vec::new(),
            since_key: 0,
            call_dc: Vec::new(),
        }))
    }
}

struct Tones {
    settings: Settings,
    dec: Decimator,
    fm: FmDiscriminator,
    rs: Resampler,
    dtmf: DtmfDetector,
    selcall: Option<SelcallDetector>,
    iq: Vec<Complex32>,
    fm_out: Vec<f32>,
    audio: Vec<f32>,
    /// Mean discriminator output (carrier offset / deviation), over ~50 ms.
    dc: f32,
    keys: String,
    /// `dc` while keys or call tones were heard, for their carrier offset.
    key_dc: Vec<f32>,
    since_key: usize,
    call_dc: Vec<f32>,
}

fn mean_hz(v: &mut Vec<f32>) -> f32 {
    let m = v.iter().sum::<f32>() / v.len().max(1) as f32;
    v.clear();
    m * DEVIATION as f32
}

impl RxChannel for Tones {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.fm_out.clear();
        self.fm.process(&self.iq, &mut self.fm_out);
        self.audio.clear();
        self.rs.process(&self.fm_out, &mut self.audio);
        for &x in &self.audio {
            self.dc += (x - self.dc) / (0.05 * RATE) as f32;
        }
        let mut event = |kind: &str, payload: Value| {
            out.events.push(PluginEvent { source: 0, kind: kind.into(), payload });
        };
        if self.settings.dtmf {
            let n = self.keys.len();
            self.dtmf.process(&self.audio, &mut self.keys);
            self.since_key = if self.keys.len() > n { 0 } else { self.since_key + self.audio.len() };
            if self.dtmf.held().is_some() {
                self.key_dc.push(self.dc);
            }
            if !self.keys.is_empty() && self.since_key as f64 > DTMF_GAP_S * RATE && self.dtmf.held().is_none() {
                let digits = std::mem::take(&mut self.keys);
                event("dtmf", json!({ "digits": digits, "freq_hz": mean_hz(&mut self.key_dc) }));
            }
        }
        if let Some(sc) = &mut self.selcall {
            let mut calls = Vec::new();
            sc.process(&self.audio, &mut calls);
            if sc.busy() {
                self.call_dc.push(self.dc);
            }
            for c in calls {
                event("selcall", json!({ "standard": c.standard, "code": c.code, "freq_hz": mean_hz(&mut self.call_dc) }));
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s.selcall != self.settings.selcall {
            self.selcall = selcall_detector(&s)?;
        }
        self.settings = s;
        Ok(())
    }
}

/// Audio (peak 1) for tests and the demo radio, at `rate`.
pub mod synth {
    use std::f64::consts::TAU;

    fn tones(parts: impl Iterator<Item = (f64, f64, f64)>, rate: f64) -> Vec<f32> {
        let mut out = Vec::new();
        for (a, b, secs) in parts {
            let n = (secs * rate) as usize;
            let t0 = out.len();
            out.extend((t0..t0 + n).map(|i| {
                let t = i as f64 / rate;
                (0.5 * ((TAU * a * t).sin() + (TAU * b * t).sin())) as f32
            }));
        }
        out
    }

    /// DTMF keys, 80 ms each with 80 ms pauses.
    pub fn dtmf(keys: &str, rate: f64) -> Vec<f32> {
        let parts = keys.chars().filter_map(sdr_dsp::dtmf::tones).flat_map(|(lo, hi)| [(lo, hi, 0.08), (0.0, 0.0, 0.08)]);
        tones(parts, rate)
    }

    /// A selective call; `None` for an unknown standard or a code that is not all digits.
    pub fn selcall(standard: &str, code: &str, rate: f64) -> Option<Vec<f32>> {
        let s = sdr_dsp::selcall::standard(standard)?;
        let secs = s.tone_ms as f64 / 1000.0;
        Some(tones(s.encode(code)?.into_iter().map(|f| (f as f64, f as f64, secs)), rate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// NFM at 48 kS/s: `audio` × 3 kHz deviation, carrier `offset` Hz, noise, with silence around.
    fn modulate(audio: &[f32], offset: f32, noise: f32) -> Vec<Complex32> {
        let rate = 48_000.0;
        let (mut ph, mut x) = (0f32, 0x2468_ACE1u32);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let pad = std::iter::repeat_n(0.0, 48_000);
        pad.clone()
            .chain(audio.iter().copied())
            .chain(pad.clone().chain(pad))
            .map(|a| {
                ph = (ph + TAU * (a * 3_000.0 + offset) / rate) % TAU;
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                Complex32::from_polar(1.0, ph) + Complex32::new(g(), g())
            })
            .collect()
    }

    fn decode(iq: &[Complex32], settings: Value) -> Vec<(String, Value)> {
        let mut ch = TonesPlugin.create(settings, 48_000.0).unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(4096) {
            ch.process(chunk, &mut out);
        }
        out.events.into_iter().map(|e| (e.kind, e.payload)).collect()
    }

    #[test]
    fn dtmf_string_over_fm() {
        let audio = synth::dtmf("0123456789*#ABCD", 48_000.0);
        let ev = decode(&modulate(&audio, 700.0, 0.2), Value::Null);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0].0, "dtmf");
        assert_eq!(ev[0].1["digits"], "0123456789*#ABCD");
        assert!((ev[0].1["freq_hz"].as_f64().unwrap() - 700.0).abs() < 100.0, "{ev:?}");
    }

    #[test]
    fn selcall_over_fm_auto_and_fixed() {
        for (std, code) in [("ZVEI1", "12245"), ("CCIR", "90210")] {
            let iq = modulate(&synth::selcall(std, code, 48_000.0).unwrap(), -1_200.0, 0.2);
            let ev = decode(&iq, Value::Null);
            assert_eq!(ev.len(), 1, "{ev:?}");
            assert_eq!((ev[0].0.as_str(), ev[0].1["standard"].as_str(), ev[0].1["code"].as_str()), ("selcall", Some(std), Some(code)));
            assert!((ev[0].1["freq_hz"].as_f64().unwrap() + 1_200.0).abs() < 100.0, "{ev:?}");
            assert_eq!(decode(&iq, json!({ "selcall": std }))[0].1["code"], code);
            assert!(decode(&iq, json!({ "selcall": "off" })).is_empty());
        }
        assert!(TonesPlugin.create(json!({ "selcall": "nope" }), 48_000.0).is_err());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&TonesPlugin);
    }
}
