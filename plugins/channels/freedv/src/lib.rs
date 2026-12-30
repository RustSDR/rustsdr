//! FreeDV digital voice receiver: RADE V1 (FreeDV 2) or V2 (FreeDV 3), through librade (see
//! `sdr_freedv`), or Mondrian (see the `mondrian` crate). The channel centre is the dial frequency, as on a radio in USB: the signal lies
//! 0–4 kHz above it. That slice is filtered, resampled to 8 kHz complex baseband for librade, and
//! its 16 kHz speech, resampled to 48 kHz like every channel's sound, is the channel's audio.
//!
//! Emits `freedv` twice a second: `{state, mode, sync, snr_db, freq_offset_hz, mistune, overs,
//! message}`, where `state` is `listening`, `sync`, `not_installed`, `desktop_only` or `error`
//! (with `message`), and `overs` counts the transmissions that ended while it listened. RADE V1
//! adds `callsign`, the last one read from an end-of-over frame (see [`eoo`]), and emits
//! `freedv_station` `{signal: "RADE V1", callsign, grid: "", snr_db, freq_offset_hz}` for each. Mondrian
//! adds `signal`, `callsign` and `grid` (the station ID, empty until decoded), `voice` (`on`,
//! `not_installed`, `desktop_only` or `error`) with `voice_detail` (the weights in use, or why
//! there is no voice: the station ID and displays work without it), and emits
//! `freedv_station` `{signal, callsign, grid, snr_db, freq_offset_hz}` once per transmission when
//! its station ID decodes, and `mondrian_status` with each status for its displays:
//! `{constellation: [[i, q]…] (the last frame's equalized carriers), carrier_snr_db: [47], impulse:
//! [64 powers, 0.125 ms apart from −1.5 ms] (both empty while unlocked), search: [240 ratios, 1 ms
//! apart], search_threshold}`.

// The browser build only reports that FreeDV needs the desktop app: the decoding parts stay idle.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::filter::FftFilter;
use sdr_dsp::{Resampler, bandpass_taps};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod eoo;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(FreeDvPlugin);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// RADE V1: FreeDV 2's mode, the one most stations use.
    #[default]
    V1,
    /// RADE V2: FreeDV 3's narrower mode.
    V2,
    /// Mondrian: neural HF voice outside FreeDV, 350–2650 Hz.
    Mondrian,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
}

struct FreeDvPlugin;

impl RxChannelPlugin for FreeDvPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "freedv", name: "FreeDV digital voice (RADE, Mondrian)", min_sample_rate: sdr_freedv::MODEM_RATE }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(FreeDv::new(parse(settings)?, input_rate)))
    }
}

fn parse(v: Value) -> Result<Settings> {
    if v.is_null() { Ok(Settings::default()) } else { serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string())) }
}

/// Top of the slice handed to librade: just under half its 8 kHz rate.
const TOP_HZ: f64 = 3_900.0;
/// How often a status event goes out, and how often a missing or busy decoder is looked for again.
const STATUS_S: f64 = 0.5;
const RETRY_S: f64 = 5.0;
/// The rate the engine mixes every channel's sound at.
const AUDIO_RATE: f64 = 48_000.0;

pub struct FreeDv {
    settings: Settings,
    input_rate: f64,
    filter: FftFilter,
    re: Resampler,
    im: Resampler,
    #[cfg(not(target_arch = "wasm32"))]
    rade: Option<sdr_freedv::Rade>,
    /// Why there is no decoder, while there is none.
    problem: Option<(&'static str, String)>,
    /// Input samples since the last status event, and since the last try to open the decoder.
    since_status: f64,
    since_try: f64,
    overs: u64,
    iq: Vec<Complex32>,
    tmp: (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>),
    base: Vec<Complex32>,
    speech: Vec<f32>,
    up: Resampler,
    mondrian: Option<Box<mondrian::Receiver>>,
    /// The callsign last announced for the Mondrian signal now heard, or read at a RADE V1 over's end.
    heard: String,
    /// Mondrian's voice: (state, the weights in use or why there is none).
    voice: (&'static str, String),
}

impl FreeDv {
    pub fn new(settings: Settings, input_rate: f64) -> Self {
        let taps = ((input_rate / 50.0) as usize) | 1;
        Self {
            settings,
            input_rate,
            filter: FftFilter::new(&bandpass_taps(taps, 0.0, TOP_HZ / input_rate)),
            re: Resampler::new(input_rate, sdr_freedv::MODEM_RATE),
            im: Resampler::new(input_rate, sdr_freedv::MODEM_RATE),
            #[cfg(not(target_arch = "wasm32"))]
            rade: None,
            problem: None,
            since_status: 0.0,
            // Try at the first block.
            since_try: f64::INFINITY,
            overs: 0,
            iq: Vec::new(),
            tmp: Default::default(),
            base: Vec::new(),
            speech: Vec::new(),
            up: Resampler::new(sdr_freedv::SPEECH_RATE, AUDIO_RATE),
            mondrian: None,
            heard: String::new(),
            voice: ("not_installed", String::new()),
        }
    }

    /// The input slice as 8 kHz complex baseband, in `self.base`.
    fn baseband(&mut self, iq: &[Complex32]) {
        // The filter appends.
        self.iq.clear();
        self.filter.process(iq, &mut self.iq);
        let (re, im, ro, io) = &mut self.tmp;
        re.clear();
        im.clear();
        re.extend(self.iq.iter().map(|c| c.re));
        im.extend(self.iq.iter().map(|c| c.im));
        ro.clear();
        io.clear();
        self.re.process(re, ro);
        self.im.process(im, io);
        self.base.clear();
        self.base.extend(ro.iter().zip(io.iter()).map(|(&r, &i)| Complex32::new(r, i)));
    }

    /// Loads Mondrian's speech weights if there are none, at most every `RETRY_S` (so an install
    /// while the channel runs is picked up); a file that failed is not read again.
    fn mondrian_voice(&mut self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.voice = ("desktop_only", "the browser cannot load the Mondrian voice weights".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = self.mondrian.get_or_insert_with(Default::default);
            if rx.has_decoder() || self.voice.0 == "error" || self.since_try < RETRY_S * self.input_rate {
                return;
            }
            self.since_try = 0.0;
            let Some(path) = sdr_freedv::mondrian::weights() else {
                self.voice = ("not_installed", sdr_freedv::mondrian::NOT_INSTALLED.into());
                return;
            };
            let loaded = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display())).and_then(|b| {
                let name = sdr_freedv::mondrian::identify(&b).ok_or_else(|| format!("{} is not a Mondrian 1 weights file this receiver knows", path.display()))?;
                Ok((name, mondrian::Decoder::from_bytes(&b)?))
            });
            match loaded {
                Ok((name, dec)) => {
                    rx.set_decoder(Some(dec));
                    self.voice = ("on", name.into());
                }
                Err(e) => self.voice = ("error", e),
            }
        }
    }

    /// Mondrian: receive, count the ends, and announce a station ID once per transmission.
    fn mondrian(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.mondrian_voice();
        self.baseband(iq);
        let rx = self.mondrian.get_or_insert_with(Default::default);
        let ends = rx.ends();
        self.speech.clear();
        rx.push(&self.base, &mut self.speech);
        self.overs += rx.ends() - ends;
        let s = rx.status();
        if s.callsign.is_empty() {
            self.heard.clear();
        } else if s.callsign != self.heard {
            self.heard = s.callsign.clone();
            let payload = json!({ "signal": mondrian::SIGNAL, "callsign": s.callsign, "grid": s.grid, "snr_db": s.snr_db, "freq_offset_hz": s.freq_offset_hz });
            out.events.push(PluginEvent { source: 0, kind: "freedv_station".into(), payload });
        }
        self.up.process(&self.speech, &mut out.audio);
    }

    /// A RADE over ended: count it, and announce the callsign its end-of-over frame carries.
    fn end_of_over(&mut self, bits: &[f32], snr_db: f32, freq_offset_hz: f32, out: &mut ChannelOutput) {
        self.overs += 1;
        if let Some(call) = eoo::decode(bits) {
            let payload = json!({ "signal": "RADE V1", "callsign": call, "grid": "", "snr_db": snr_db, "freq_offset_hz": freq_offset_hz });
            out.events.push(PluginEvent { source: 0, kind: "freedv_station".into(), payload });
            self.heard = call;
        }
    }

    /// Opens the decoder if there is none, at most every `RETRY_S` (so an install while the
    /// channel runs is picked up).
    fn ensure_open(&mut self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.problem = Some(("desktop_only", "FreeDV needs the desktop app: the browser cannot load the decoder library".into()));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.rade.is_some() || self.since_try < RETRY_S * self.input_rate {
                return;
            }
            self.since_try = 0.0;
            let Some(lib) = sdr_freedv::library() else {
                self.problem = Some(("not_installed", sdr_freedv::NOT_INSTALLED.into()));
                return;
            };
            match sdr_freedv::Rade::open(&lib, self.settings.mode == Mode::V2) {
                Ok(r) => (self.rade, self.problem) = (Some(r), None),
                Err(e) => self.problem = Some(("error", e)),
            }
        }
    }

    fn status(&self) -> Value {
        let mode = self.settings.mode;
        if mode == Mode::Mondrian {
            let s = self.mondrian.as_ref().map(|r| r.status()).unwrap_or_default();
            return json!({
                "state": if s.sync { "sync" } else { "listening" },
                "mode": mode,
                "signal": mondrian::SIGNAL,
                "sync": s.sync,
                "snr_db": s.snr_db,
                "freq_offset_hz": s.freq_offset_hz,
                "callsign": s.callsign,
                "grid": s.grid,
                "overs": self.overs,
                "voice": self.voice.0,
                "voice_detail": self.voice.1,
            });
        }
        if let Some((state, message)) = &self.problem {
            return json!({ "state": state, "mode": mode, "sync": false, "overs": self.overs, "message": message });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(r) = &self.rade {
            let s = r.status();
            return json!({
                "state": if s.sync { "sync" } else { "listening" },
                "mode": mode,
                "sync": s.sync,
                "snr_db": s.snr_db,
                "freq_offset_hz": s.freq_offset_hz,
                "mistune": s.mistune,
                "overs": self.overs,
                "callsign": self.heard,
            });
        }
        json!({ "state": "listening", "mode": mode, "sync": false, "overs": self.overs })
    }
}

impl RxChannel for FreeDv {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.since_try += iq.len() as f64;
        self.since_status += iq.len() as f64;
        if self.settings.mode == Mode::Mondrian {
            self.mondrian(iq, out);
        } else {
            self.ensure_open();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.rade.is_some() {
            self.baseband(iq);
            let rade = self.rade.as_mut().expect("checked");
            self.speech.clear();
            if let Some(bits) = rade.push(&self.base, &mut self.speech) {
                let s = rade.status();
                self.end_of_over(&bits, s.snr_db, s.freq_offset_hz, out);
            }
            self.up.process(&self.speech, &mut out.audio);
        }
        if self.since_status >= STATUS_S * self.input_rate {
            self.since_status = 0.0;
            out.events.push(PluginEvent { source: 0, kind: "freedv".into(), payload: self.status() });
            if let Some(rx) = self.mondrian.as_ref().filter(|_| self.settings.mode == Mode::Mondrian) {
                out.events.push(PluginEvent { source: 0, kind: "mondrian_status".into(), payload: displays(rx) });
            }
        }
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).expect("settings serialize")
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let new = parse(settings)?;
        if new.mode != self.settings.mode {
            // Reopened in the new mode at the next block.
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.rade = None;
            }
            self.since_try = f64::INFINITY;
            self.problem = None;
            self.mondrian = None;
            self.heard.clear();
            self.voice = ("not_installed", String::new());
        }
        self.settings = new;
        Ok(())
    }
}

/// Mondrian's displays, rounded to keep the event small.
fn displays(rx: &mondrian::Receiver) -> Value {
    let r = |x: f32| (x * 100.0).round() / 100.0;
    let (iq, snr) = rx.scope().map_or((Vec::new(), Vec::new()), |(iq, snr)| (iq.iter().map(|z| [r(z.re), r(z.im)]).collect(), snr.iter().map(|&s| r(s)).collect()));
    let peak = rx.impulse().map_or(1.0, |p| p.iter().fold(1e-20, |a: f32, &b| a.max(b)));
    let impulse: Vec<f32> = rx.impulse().map_or(Vec::new(), |p| p.iter().map(|&x| r(x / peak)).collect());
    let search: Vec<f32> = rx.search().0.iter().map(|&x| r(x)).collect();
    json!({ "constellation": iq, "carrier_snr_db": snr, "impulse": impulse, "search": search, "search_threshold": mondrian::SEARCH_THRESHOLD })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_the_plugin_checks() {
        sdr_plugin_api::test_rx_channel(&FreeDvPlugin);
    }

    /// A RADE V1 over's end: counted, and its callsign announced as a station heard.
    #[test]
    fn end_of_over_callsign_is_announced() {
        let mut ch = FreeDv::new(Settings::default(), 48_000.0);
        let mut out = ChannelOutput::default();
        ch.end_of_over(&eoo::encode("K1ABC", 180), 7.5, -12.0, &mut out);
        ch.end_of_over(&[0.0; 180], 7.5, -12.0, &mut out);
        assert_eq!((ch.overs, ch.heard.as_str(), out.events.len()), (2, "K1ABC", 1));
        let p = &out.events[0].payload;
        assert_eq!((out.events[0].kind.as_str(), &p["signal"], &p["callsign"], &p["snr_db"]), ("freedv_station", &json!("RADE V1"), &json!("K1ABC"), &json!(7.5)));
    }

    /// Without the library the channel still runs and says how to get it.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn says_how_to_install_when_missing() {
        if sdr_freedv::library().is_some() {
            return; // installed on this computer: nothing to check
        }
        let mut ch = FreeDv::new(Settings::default(), 48_000.0);
        let mut out = ChannelOutput::default();
        ch.process(&vec![Complex32::default(); 48_000], &mut out);
        let ev = out.events.last().expect("a status event");
        assert_eq!(ev.payload["state"], "not_installed");
        assert!(ev.payload["message"].as_str().unwrap().contains("rustsdr freedv install"));
        assert_eq!(ch.settings(), json!({ "mode": "v1" }));
    }

    /// A Mondrian station 80 Hz above the dial, at 48 kHz: the channel locks without any
    /// download, names the station once and counts the transmission's end; speech comes only with
    /// the weights (`RUSTSDR_MONDRIAN_WEIGHTS` or installed).
    #[test]
    fn mondrian_names_the_station_without_weights() {
        let mut tx = mondrian::tx::Transmitter::new();
        tx.set_id("K1ABC", "FN42").unwrap();
        let mut env = vec![Complex32::default(); 4000];
        for n in 0..4 * 50 {
            let v = std::array::from_fn(|i| (((n * 88 + i) * 7919 % 1000) as f32 / 500.0) - 1.0);
            tx.push(&v, &mut env);
        }
        tx.end(&mut env);
        env.extend(vec![Complex32::default(); 8000]);
        let shift = |(i, c): (usize, &Complex32)| c * Complex32::from_polar(1.0, (2.0 * std::f64::consts::PI * 80.0 * i as f64 / 8000.0) as f32);
        let env: Vec<Complex32> = env.iter().enumerate().map(shift).collect();
        let (mut re, mut im) = (Vec::new(), Vec::new());
        Resampler::new(8000.0, 48_000.0).process(&env.iter().map(|c| c.re).collect::<Vec<_>>(), &mut re);
        Resampler::new(8000.0, 48_000.0).process(&env.iter().map(|c| c.im).collect::<Vec<_>>(), &mut im);
        let iq: Vec<Complex32> = re.iter().zip(&im).map(|(&r, &i)| Complex32::new(r, i)).collect();
        let mut ch = FreeDv::new(Settings { mode: Mode::Mondrian }, 48_000.0);
        let mut out = ChannelOutput::default();
        for b in iq.chunks(4800) {
            ch.process(b, &mut out);
        }
        let named: Vec<_> = out.events.iter().filter(|e| e.kind == "freedv_station").collect();
        assert_eq!(named.len(), 1, "{named:?}");
        assert_eq!(named[0].payload["callsign"], "K1ABC");
        assert_eq!(named[0].payload["grid"], "FN42");
        assert!((named[0].payload["freq_offset_hz"].as_f64().unwrap() - 80.0).abs() < 3.0);
        let last = &out.events.iter().rfind(|e| e.kind == "freedv").unwrap().payload;
        assert_eq!((last["state"].as_str(), last["signal"].as_str(), last["overs"].as_u64()), (Some("listening"), Some("Mondrian 1"), Some(1)));
        assert_eq!(ch.settings(), json!({ "mode": "mondrian" }));
        let shown = out.events.iter().filter(|e| e.kind == "mondrian_status").map(|e| &e.payload).find(|p| p["constellation"].as_array().is_some_and(|a| !a.is_empty())).expect("displays while locked");
        assert_eq!((shown["constellation"].as_array().unwrap().len(), shown["carrier_snr_db"].as_array().unwrap().len(), shown["impulse"].as_array().unwrap().len(), shown["search"].as_array().unwrap().len()), (188, 47, 64, 240));
        let imp: Vec<f64> = shown["impulse"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let at = imp.iter().position(|&v| v == 1.0).unwrap();
        // Index 12 is the FFT window's start, which is 0.5 ms (4 samples) early.
        assert!((13..20).contains(&at), "one path, near index 16: {at}");
        // The voice needs the weights: without them a clear way to get them, and no sound.
        #[cfg(not(target_arch = "wasm32"))]
        if sdr_freedv::mondrian::weights().is_none() {
            assert_eq!(last["voice"], "not_installed");
            assert!(last["voice_detail"].as_str().unwrap().contains("rustsdr freedv mondrian"));
            assert!(out.audio.is_empty());
        } else {
            assert_eq!(last["voice"], "on", "{last}");
            assert!(out.audio.len() > 48_000 * 5, "{} samples of speech", out.audio.len());
        }
    }
}

#[cfg(test)]
mod real {
    use super::*;

    /// Runs the channel on a 48 kHz cf32 recording with the dial `RUSTSDR_FREEDV_OFFSET` Hz above
    /// its centre and writes the speech to `RUSTSDR_FREEDV_OUT` (48 kHz raw f32): needs librade.
    #[test]
    #[ignore]
    fn real_iq_recording() {
        let bytes = std::fs::read(std::env::var("RUSTSDR_FREEDV_IQ").expect("RUSTSDR_FREEDV_IQ")).unwrap();
        let off: f64 = std::env::var("RUSTSDR_FREEDV_OFFSET").map_or(0.0, |v| v.parse().unwrap());
        let iq: Vec<Complex32> = bytes.as_chunks::<8>().0.iter().enumerate().map(|(n, b)| {
            let c = Complex32::new(f32::from_le_bytes([b[0], b[1], b[2], b[3]]), f32::from_le_bytes([b[4], b[5], b[6], b[7]]));
            c * Complex32::from_polar(1.0, (-2.0 * std::f64::consts::PI * off * n as f64 / 48_000.0) as f32)
        }).collect();
        let mut ch = FreeDv::new(Settings::default(), 48_000.0);
        let mut out = ChannelOutput::default();
        for b in iq.chunks(4800) {
            ch.process(b, &mut out);
        }
        let pcm: Vec<u8> = out.audio.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(std::env::var("RUSTSDR_FREEDV_OUT").expect("RUSTSDR_FREEDV_OUT"), pcm).unwrap();
        eprintln!("{:.1} s of speech; last status {}", out.audio.len() as f64 / AUDIO_RATE, out.events.last().unwrap().payload);
    }
}
