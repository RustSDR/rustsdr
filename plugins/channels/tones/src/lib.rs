//! Tone signalling on NFM channels: DTMF key strings, sequential-tone selective calls
//! (CCIR, ZVEI1/2/3, PZVEI, DZVEI, EEA, EIA) and the 1200 baud FFSK ID bursts of MDC1200 and
//! FleetSync, two-tone sequential paging ([`twotone`]: Motorola Quick Call II, Plectron) and
//! aviation SELCAL ([`selcal`], `selcall` events with standard "SELCAL") and the end-of-train
//! telemetry of freight trains ([`eot`], `eot` events).
//! FM (or AM, or USB for SELCAL on HF: setting `demod`) → 8 kHz audio → Goertzel detectors and the
//! FFSK demodulator in sdr_dsp.
//! Emits `dtmf` {digits, freq_hz} once the keys stop for a second, `selcall`
//! {standard, code, freq_hz} per call, and `mdc1200` / `fleetsync` per burst (see
//! [`mdc1200::payload`], [`fleetsync::payload`]), `twotone` per page ([`twotone::payload`]);
//! `freq_hz` is the carrier offset from the
//! channel centre.

pub mod eot;
pub mod fleetsync;
pub mod mdc1200;
pub mod selcal;
pub mod twotone;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::dtmf::DtmfDetector;
use sdr_dsp::ffsk::FfskDemod;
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
    /// MDC1200, FleetSync and end-of-train bursts.
    pub ffsk: bool,
    /// Two-tone sequential pages.
    pub twotone: bool,
    /// Aviation SELCAL calls.
    pub selcal_aero: bool,
    /// "fm", "am" or "usb".
    pub demod: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { dtmf: true, selcall: "auto".into(), ffsk: true, twotone: true, selcal_aero: true, demod: "fm".into() }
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

fn check_demod(s: &Settings) -> Result<()> {
    match s.demod.as_str() {
        "fm" | "am" | "usb" => Ok(()),
        d => Err(Error::InvalidArgument(format!("unknown demod {d}: fm, am or usb"))),
    }
}

struct TonesPlugin;

impl RxChannelPlugin for TonesPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "tones", name: "DTMF & selective call", min_sample_rate: 24_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        check_demod(&s)?;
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
            ffsk: FfskDemod::new(RATE),
            bits: Vec::new(),
            ffsk_bits: Default::default(),
            twotone: twotone::TwoTone::new(RATE),
            tone_dc: Vec::new(),
            selcal: selcal::Selcal::new(RATE),
            selcal_dc: Vec::new(),
            am_dc: 0.0,
        }))
    }
}

/// The FFSK protocol half: soft bits at 1200 baud (> 0 is a one, as [`FfskDemod`] gives them) to
/// MDC1200, FleetSync and end-of-train bursts, each as (event kind, payload). The decoder runs on
/// it, and so does the flowgraph's FFSK block.
#[derive(Default)]
pub struct FfskBits {
    mdc: mdc1200::Mdc1200,
    fleetsync: fleetsync::FleetSync,
    eot: eot::Eot,
}

impl FfskBits {
    pub fn push(&mut self, soft: &[f32]) -> Vec<(&'static str, Value)> {
        let (mut mdc, mut fs, mut eot) = (Vec::new(), Vec::new(), Vec::new());
        for &b in soft {
            self.mdc.push(b, &mut mdc);
            self.fleetsync.push(b, &mut fs);
            self.eot.push(b, &mut eot);
        }
        let tag = |kind: &'static str| move |p| (kind, p);
        mdc.into_iter().map(tag("mdc1200")).chain(fs.into_iter().map(tag("fleetsync"))).chain(eot.into_iter().map(tag("eot"))).collect()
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
    ffsk: FfskDemod,
    bits: Vec<f32>,
    ffsk_bits: FfskBits,
    twotone: twotone::TwoTone,
    tone_dc: Vec<f32>,
    selcal: selcal::Selcal,
    selcal_dc: Vec<f32>,
    /// AM: the carrier level, taken off the envelope.
    am_dc: f32,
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
        match self.settings.demod.as_str() {
            "am" => self.fm_out.extend(self.iq.iter().map(|z| z.norm())),
            "usb" => self.fm_out.extend(self.iq.iter().map(|z| z.re)),
            _ => self.fm.process(&self.iq, &mut self.fm_out),
        }
        self.audio.clear();
        self.rs.process(&self.fm_out, &mut self.audio);
        if self.settings.demod == "am" {
            for x in &mut self.audio {
                self.am_dc += (*x - self.am_dc) / (0.05 * RATE) as f32;
                *x -= self.am_dc;
            }
        } else if self.settings.demod == "fm" {
            for &x in &self.audio {
                self.dc += (x - self.dc) / (0.05 * RATE) as f32;
            }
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
        if self.settings.ffsk {
            self.bits.clear();
            self.ffsk.process(&self.audio, &mut self.bits);
            for (kind, p) in self.ffsk_bits.push(&self.bits) {
                event(kind, p);
            }
        }
        if self.settings.twotone {
            let mut pages = Vec::new();
            self.twotone.process(&self.audio, &mut pages);
            for mut p in pages {
                p["freq_hz"] = json!(mean_hz(&mut self.tone_dc));
                event("twotone", p);
            }
            if self.twotone.busy() {
                self.tone_dc.push(self.dc);
            } else {
                self.tone_dc.clear();
            }
        }
        if self.settings.selcal_aero {
            let mut codes = Vec::new();
            self.selcal.process(&self.audio, &mut codes);
            for code in codes {
                event("selcall", json!({ "standard": "SELCAL", "code": code, "freq_hz": mean_hz(&mut self.selcal_dc) }));
            }
            if self.selcal.busy() {
                self.selcal_dc.push(self.dc);
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        check_demod(&s)?;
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

    /// An aviation SELCAL call ("AB-CD"): two tone pairs of 1 s, 0.2 s apart; `None` for an
    /// invalid code.
    pub fn selcal(code: &str, rate: f64) -> Option<Vec<f32>> {
        let [(a, b), (c, d)] = crate::selcal::tones(code)?;
        Some(tones([(a, b, 1.0), (0.0, 0.0, 0.2), (c, d, 1.0)].into_iter(), rate))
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

    fn ffsk(bits: Vec<bool>) -> Vec<f32> {
        sdr_dsp::ffsk::modulate(bits, 48_000.0).into_iter().map(|a| 0.7 * a).collect()
    }

    #[test]
    fn mdc1200_fleetsync_and_eot_over_fm() {
        // A call alert (two blocks) then a key-up ANI, with noise and a carrier offset.
        let mut audio = ffsk(mdc1200::burst(&[(0x35, 0x89, 0x5678), (0x83, 0x0D, 0x1234)]));
        audio.extend(vec![0.0; 4_800]);
        audio.extend(ffsk(fleetsync::burst(&[0xFE80_0830_5305_9B6C])));
        audio.extend(ffsk(eot::burst(&eot::packet(1234, 90, false, true))));
        let ev = decode(&modulate(&audio, 500.0, 0.3), Value::Null);
        let kinds: Vec<&str> = ev.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(kinds, ["mdc1200", "fleetsync", "eot"], "{ev:?}");
        assert_eq!((ev[0].1["unit"].as_str(), ev[0].1["from"].as_str(), ev[0].1["meaning"].as_str()), (Some("5678"), Some("1234"), Some("Call alert")));
        assert_eq!((ev[1].1["from"].as_str(), ev[1].1["ptt"].as_str()), (Some("107-1772"), Some("start")));
        assert_eq!((ev[2].1["unit"].as_u64(), ev[2].1["pressure_psi"].as_u64()), (Some(1234), Some(90)));
        assert!(decode(&modulate(&audio, 500.0, 0.3), json!({ "ffsk": false })).is_empty());
    }

    /// Off-air captures (cf32 IQ, 48 kS/s, carrier at 0 Hz) in the directory `RUSTSDR_FFSK_DIR`:
    /// GopherTrunk's `mdc1200_unit1777`, `fleetsync1_fleet107` and `fleetsync2_fleet107`
    /// (`.sigmf-data`). `RUSTSDR_FFSK_DIR=dir cargo test -p sdr-ch-tones real_ffsk -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_ffsk_recordings() {
        let dir = std::env::var("RUSTSDR_FFSK_DIR").expect("RUSTSDR_FFSK_DIR");
        for (name, kind, want) in [
            ("mdc1200_unit1777_offair_48k", "mdc1200", 1),
            ("fleetsync1_fleet107_offair_48k", "fleetsync", 2),
            ("fleetsync2_fleet107_offair_48k", "fleetsync", 2),
        ] {
            let raw = std::fs::read(format!("{dir}/{name}.sigmf-data")).expect(name);
            let f: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            let iq: Vec<Complex32> = f.as_chunks::<2>().0.iter().map(|&[i, q]| Complex32::new(i, q)).collect();
            let ev: Vec<_> = decode(&iq, Value::Null).into_iter().filter(|e| e.0 == kind).collect();
            println!("{name}: {ev:?}");
            assert_eq!(ev.len(), want, "{name}");
        }
    }

    #[test]
    fn two_tone_page_over_fm() {
        let rate = 48_000.0;
        let tone = |f: f64, secs: f64| (0..(secs * rate) as usize).map(move |i| (0.6 * (std::f64::consts::TAU * f * i as f64 / rate).sin()) as f32);
        let audio: Vec<f32> = tone(1063.2, 1.0).chain(tone(1153.4, 3.0)).collect();
        let iq = modulate(&audio, 400.0, 0.2);
        let ev = decode(&iq, Value::Null);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0].0, "twotone");
        assert_eq!(ev[0].1["text"], "A 1063.2 Hz (group 3, tone 9), B 1153.4 Hz (group 6, tone 1)", "{ev:?}");
        assert!((ev[0].1["freq_hz"].as_f64().unwrap() - 400.0).abs() < 100.0, "{ev:?}");
        assert!(decode(&iq, json!({ "twotone": false })).is_empty());
    }

    /// `audio` as AM (on a carrier 300 Hz off) or as USB (each tone as one positive frequency),
    /// at 48 kS/s with a second of noise around.
    fn hf(audio: &[f32], tones: &[(f64, f64, f64)], am: bool) -> Vec<Complex32> {
        let rate = 48_000.0;
        let mut x = 0x1357_2468u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 0.3
        };
        let mut sig: Vec<Complex32> = vec![Complex32::default(); 48_000];
        if am {
            sig.extend(audio.iter().enumerate().map(|(i, a)| Complex32::from_polar(1.0 + 0.5 * a, TAU * 300.0 * i as f32 / rate as f32)));
        } else {
            for &(a, b, secs) in tones {
                let t0 = sig.len();
                sig.extend((0..(secs * rate) as usize).map(|i| {
                    let t = (t0 + i) as f64 / rate;
                    let c = |f: f64| Complex32::from_polar(if f > 0.0 { 0.5 } else { 0.0 }, (std::f64::consts::TAU * f * t) as f32);
                    c(a) + c(b)
                }));
            }
        }
        sig.extend(vec![Complex32::default(); 48_000]);
        sig.into_iter().map(|z| z + Complex32::new(rnd(), rnd())).collect()
    }

    #[test]
    fn selcal_over_usb_and_am() {
        let parts = [(716.1, 977.2, 1.0), (0.0, 0.0, 0.2), (312.6, 1479.1, 1.0)];
        let audio = synth::selcal("JM-AS", 48_000.0).unwrap();
        for (am, demod) in [(false, "usb"), (true, "am")] {
            let ev = decode(&hf(&audio, &parts, am), json!({ "demod": demod }));
            assert_eq!(ev.len(), 1, "{demod}: {ev:?}");
            assert_eq!((ev[0].0.as_str(), ev[0].1["standard"].as_str(), ev[0].1["code"].as_str()), ("selcall", Some("SELCAL"), Some("JM-AS")), "{ev:?}");
        }
        // One pair alone, or the pairs 1 s apart, is no call; nor is anything with SELCAL off.
        assert!(decode(&hf(&audio, &parts[..1], false), json!({ "demod": "usb" })).is_empty());
        let far = [parts[0], (0.0, 0.0, 1.0), parts[2]];
        assert!(decode(&hf(&audio, &far, false), json!({ "demod": "usb" })).is_empty());
        assert!(decode(&hf(&audio, &parts, false), json!({ "demod": "usb", "selcal_aero": false })).is_empty());
        assert!(TonesPlugin.create(json!({ "demod": "lsb" }), 48_000.0).is_err());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&TonesPlugin);
    }
}
