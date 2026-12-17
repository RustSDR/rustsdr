//! Digital Radio Mondiale (DRM30) receiver for HF/MW broadcast, robustness modes A–D, written from
//! the public standard alone (notes in docs/specs/drm.md). **Not DMR** — DRM is the COFDM broadcast
//! standard below 30 MHz.
//!
//! Pipeline: IQ (resampled to 12 kHz) → [`ofdm::Demod`] (guard-correlation sync, pilot channel
//! estimation, QAM soft-demap, convolutional/Viterbi decode) → FAC (channel params) → SDC (station,
//! labels, audio config) → MSC (service streams) → audio super frame → AAC/HE-AAC via `sdr-aac`
//! (faad2) → 48 kHz audio. **xHE-AAC/USAC** services are detected from the SDC and shown as
//! "xHE-AAC (not decoded)".
//!
//! HF reception needs the RTL-SDR `direct_sampling` setting (or an upconverter); see the Decode card.
//!
//! Settings `{service}`: the service id to play (`null` = the first audio service). Events:
//! - `drm_station` {label, country, language, mode, so_khz, services:[{id, label, codec, dac_rate}]}
//! - `drm_status` {fac_lock, sdc_lock, audio_lock, mode, so_khz, snr_db, mer_db, freq_offset_hz,
//!   audio, constellation, error} ~2×/s.
//!
//! shortcut: xHE-AAC/USAC decode not implemented — faad2 covers AAC/HE-AAC only; needs a USAC
//! decoder. Legacy CELP/HVXC speech codecs are not implemented (off-air; spec §9.5).

pub mod fec;
pub mod frame;
pub mod modes;
pub mod ofdm;

use frame::{Codec, Station};
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::Resampler;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(DrmPlugin);
}

/// Output audio rate (stereo).
pub const AUDIO_RATE: f64 = 48_000.0;
const PREFILL_S: f64 = 0.3;
const MAX_FIFO_S: f64 = 1.5;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Service id to play; `None` = the first audio service.
    pub service: Option<u16>,
}

struct DrmPlugin;

impl RxChannelPlugin for DrmPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "drm",
            name: "DRM (Digital Radio Mondiale, HF/MW)",
            min_sample_rate: modes::RATE,
        }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        Some(2_400_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Drm::new(s, input_rate)))
    }
}

/// Decoded PCM → 48 kHz stereo FIFO, drawn down at the pace of the incoming IQ.
#[derive(Default)]
struct AudioOut {
    fifo: VecDeque<f32>,
    owed: f64,
    buffering: bool,
    rs: Option<(u32, Resampler, Resampler)>,
    tmp: (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>),
}

impl AudioOut {
    fn push(&mut self, pcm: &[f32], rate: u32, channels: usize) {
        if channels == 0 || rate == 0 {
            return;
        }
        let (l, r, lo, ro) = &mut self.tmp;
        l.clear();
        r.clear();
        for f in pcm.chunks_exact(channels) {
            l.push(f[0]);
            r.push(f[channels.min(2) - 1]);
        }
        if rate as f64 != AUDIO_RATE {
            if self.rs.as_ref().is_none_or(|x| x.0 != rate) {
                self.rs = Some((rate, Resampler::new(rate as f64, AUDIO_RATE), Resampler::new(rate as f64, AUDIO_RATE)));
            }
            let (_, a, b) = self.rs.as_mut().unwrap();
            lo.clear();
            ro.clear();
            a.process(l, lo);
            b.process(r, ro);
            std::mem::swap(l, lo);
            std::mem::swap(r, ro);
        }
        for (a, b) in l.iter().zip(r.iter()) {
            self.fifo.push_back(*a);
            self.fifo.push_back(*b);
        }
        let max = (MAX_FIFO_S * AUDIO_RATE) as usize * 2;
        if self.fifo.len() > max {
            self.fifo.drain(..self.fifo.len() - max);
        }
    }

    fn silence(&mut self, secs: f64) {
        self.fifo.extend(std::iter::repeat_n(0.0, (secs * AUDIO_RATE) as usize * 2));
    }

    fn pull(&mut self, secs: f64, out: &mut Vec<f32>) {
        self.owed += secs * AUDIO_RATE;
        let n = self.owed.floor() as usize;
        self.owed -= n as f64;
        if self.buffering && self.fifo.len() >= (PREFILL_S * AUDIO_RATE) as usize * 2 {
            self.buffering = false;
        }
        for _ in 0..n {
            let (l, r) = if self.buffering { (None, None) } else { (self.fifo.pop_front(), self.fifo.pop_front()) };
            if l.is_none() {
                self.buffering = true;
            }
            out.push(l.unwrap_or(0.0));
            out.push(r.unwrap_or(0.0));
        }
    }
}

/// Re and im resamplers with their scratch buffers.
type IqResampler = (Resampler, Resampler, Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>);

struct Drm {
    s: Settings,
    rate: f64,
    resample: Option<IqResampler>,
    native: Vec<Complex32>,
    demod: ofdm::Demod,
    station: Option<Station>,
    aac: Option<(sdr_aac::Config, Box<dyn sdr_aac::AacDecoder>)>,
    audio: AudioOut,
    audio_desc: String,
    audio_lock: bool,
    constellation: Vec<[f32; 2]>,
    mer_db: f32,
    error: Option<String>,
    t: f64,
    next_status: f64,
    sent_station: Value,
}

impl Drm {
    fn new(s: Settings, rate: f64) -> Self {
        let resample = ((rate - modes::RATE).abs() > 1.0).then(|| {
            (Resampler::new(rate, modes::RATE), Resampler::new(rate, modes::RATE), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        });
        Self {
            s,
            rate,
            resample,
            native: Vec::new(),
            demod: ofdm::Demod::default(),
            station: None,
            aac: None,
            audio: AudioOut { buffering: true, ..Default::default() },
            audio_desc: String::new(),
            audio_lock: false,
            constellation: Vec::new(),
            mer_db: 0.0,
            error: None,
            t: 0.0,
            next_status: 0.5,
            sent_station: Value::Null,
        }
    }

    /// The service to play: the chosen id, else the first audio service.
    fn play_index(&self, st: &Station) -> Option<usize> {
        match self.s.service {
            Some(id) => st.services.iter().position(|s| s.id == id),
            None => st.services.iter().position(|s| s.audio),
        }
    }

    fn on_super_frame(&mut self, dec: ofdm::Decoded) {
        self.constellation = dec.constellation;
        self.mer_db = dec.mer_db;
        let station = dec.station;
        let idx = self.play_index(&station);
        self.audio_lock = false;
        if let Some(i) = idx {
            let svc = &station.services[i];
            if svc.codec == Codec::XHeAac {
                self.audio_desc = "xHE-AAC (not decoded)".into();
                // shortcut: xHE-AAC/USAC decode not implemented, needs a USAC decoder (faad2 is
                // AAC/HE-AAC only). The stream is detected and shown, never emitted as noise.
                self.aac = None;
            } else if let Some(stream) = dec.streams.get(i) {
                self.decode_audio(svc, stream);
            }
        }
        self.station = Some(station);
    }

    fn decode_audio(&mut self, svc: &frame::Service, stream: &[u8]) {
        let cfg = sdr_aac::Config { dac_rate: svc.dac_rate, sbr: svc.sbr, ps: false, stereo: svc.stereo };
        if self.aac.as_ref().is_none_or(|a| a.0 != cfg) {
            match sdr_aac::open(&cfg) {
                Ok(d) => {
                    self.aac = Some((cfg, d));
                    self.error = None;
                }
                Err(e) => {
                    self.error = Some(e);
                    self.aac = None;
                }
            }
        }
        self.audio_desc = format!(
            "{} {} {} kHz",
            svc.codec.label(),
            if svc.stereo { "stereo" } else { "mono" },
            svc.dac_rate / 1000
        );
        let Some(aus) = frame::super_frame_aus(stream) else {
            self.audio.silence(0.4);
            return;
        };
        let au_s = 0.4 / aus.len().max(1) as f64;
        for au in &aus {
            match self.aac.as_mut().map(|a| a.1.decode(au)) {
                Some(Ok(pcm)) => {
                    let (rate, ch) = (pcm.rate, pcm.channels as usize);
                    let samples = pcm.samples.to_vec();
                    self.audio.push(&samples, rate, ch);
                    self.audio_lock = true;
                }
                _ => self.audio.silence(au_s),
            }
        }
    }

    fn station_json(&self) -> Value {
        let Some(st) = &self.station else { return Value::Null };
        let services: Vec<Value> = st
            .services
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "label": s.label,
                    "codec": s.codec.label(),
                    "dac_rate": s.dac_rate,
                    "audio": s.audio,
                })
            })
            .collect();
        json!({
            "label": st.label,
            "country": st.country,
            "language": st.language,
            "mode": self.demod.mode().map(|m| format!("{m:?}")),
            "so_khz": self.demod.fac.as_ref().map(|f| modes::so_bandwidth_khz(f.so)),
            "services": services,
        })
    }

    fn events(&mut self, out: &mut ChannelOutput) {
        let station = self.station_json();
        if station != Value::Null && station != self.sent_station {
            out.events.push(PluginEvent { source: 0, kind: "drm_station".into(), payload: station.clone() });
            self.sent_station = station;
        }
        if self.t >= self.next_status {
            self.next_status = self.t + 0.5;
            out.events.push(PluginEvent {
                source: 0,
                kind: "drm_status".into(),
                payload: json!({
                    "fac_lock": self.demod.fac_locked,
                    "sdc_lock": self.station.is_some(),
                    "audio_lock": self.audio_lock,
                    "mode": self.demod.mode().map(|m| format!("{m:?}")),
                    "so_khz": self.demod.fac.as_ref().map(|f| modes::so_bandwidth_khz(f.so)),
                    "snr_db": (self.demod.snr_db * 10.0).round() / 10.0,
                    "mer_db": (self.mer_db * 10.0).round() / 10.0,
                    "freq_offset_hz": self.demod.freq_hz.round(),
                    "audio": self.audio_desc,
                    "constellation": self.constellation,
                    "error": self.error,
                }),
            });
        }
    }
}

impl RxChannel for Drm {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.t += iq.len() as f64 / self.rate;
        self.native.clear();
        match &mut self.resample {
            Some((a, b, re, im, ro, io)) => {
                re.clear();
                im.clear();
                ro.clear();
                io.clear();
                re.extend(iq.iter().map(|c| c.re));
                im.extend(iq.iter().map(|c| c.im));
                a.process(re, ro);
                b.process(im, io);
                self.native.extend(ro.iter().zip(io.iter()).map(|(&r, &i)| Complex32::new(r, i)));
            }
            None => self.native.extend_from_slice(iq),
        }
        let native = std::mem::take(&mut self.native);
        self.demod.push(&native);
        if let Some(dec) = self.demod.decoded.take() {
            self.on_super_frame(dec);
        }
        self.native = native;
        self.events(out);
        self.audio.pull(iq.len() as f64 / self.rate, &mut out.audio);
        out.stereo = true;
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s != self.s {
            self.s = s;
            self.aac = None;
            self.audio.fifo.clear();
            self.audio.buffering = true;
        }
        Ok(())
    }
}

/// Builds a synthetic DRM baseband signal (12 kHz) for the demo radio and tests: one station with
/// the given services, repeated for `super_frames` × 1.2 s. `streams` is one MSC byte stream (audio
/// super frame) per service.
pub fn synth(mode: modes::Mode, station: &Station, streams: &[Vec<u8>], super_frames: usize) -> Vec<Complex32> {
    ofdm::modulate(mode, station, streams, super_frames)
}

#[cfg(test)]
mod tests;
