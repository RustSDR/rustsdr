//! Digital Radio Mondiale (DRM30) receiver for HF/MW broadcast, robustness modes A–D, with the cell
//! tables and coding of ETSI ES 201 980 (notes in docs/specs/drm.md). **Not DMR** — DRM is the
//! COFDM broadcast standard below 30 MHz.
//!
//! Pipeline: IQ (resampled to 12 kHz) → [`ofdm::Demod`] (guard-correlation sync, reference-cell
//! frequency and frame sync, pilot channel estimation, multilevel Viterbi decoding) → FAC (channel
//! params) → SDC (station, labels, audio config) → MSC (service streams) → AAC audio super frame →
//! AAC/HE-AAC via faad2's DRM mode (`sdr-aac`) → 48 kHz audio. **xHE-AAC/USAC**: the SDC's static
//! configuration becomes an AudioSpecificConfig ([`frame::xhe_asc`]), the xHE-AAC super frames are
//! split into audio frames ([`frame::XheFramer`]) and libxaac (`sdr-aac`) decodes them.
//!
//! HF reception needs the RTL-SDR `direct_sampling` setting (or an upconverter); see the Decode card.
//!
//! Settings `{service}`: the service id to play (`null` = the first audio service). Events:
//! - `drm_station` {label, country, language, mode, so_khz, services:[{id, label, codec, dac_rate}],
//!   text} — `text` is the played service's text message (§6.5), empty when none.
//! - `drm_status` {fac_lock, sdc_lock, audio_lock, mode, so_khz, snr_db, mer_db, freq_offset_hz,
//!   audio, constellation, error} ~2×/s.
//!
//! Legacy CELP/HVXC speech codecs are not implemented (off-air; spec §9.5).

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
    pub service: Option<u32>,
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

type AacConfig = (u32, bool, bool, bool);

struct Drm {
    s: Settings,
    rate: f64,
    resample: Option<IqResampler>,
    native: Vec<Complex32>,
    demod: ofdm::Demod,
    station: Option<Station>,
    /// DRM AAC decoder and its (core rate, SBR, stereo, PS).
    aac: Option<(AacConfig, Box<dyn sdr_aac::AacDecoder>)>,
    /// xHE-AAC decoder and its AudioSpecificConfig, and the audio frames in progress.
    xhe: Option<(Vec<u8>, Box<dyn sdr_aac::AacDecoder>)>,
    xhe_frames: frame::XheFramer,
    text: frame::TextMessage,
    /// Access units faad2 decoded.
    aus: u32,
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
            xhe: None,
            xhe_frames: frame::XheFramer::default(),
            text: frame::TextMessage::default(),
            aus: 0,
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
            let part_a = station.mux.streams.get(svc.stream as usize).map_or(0, |s| s.0 as usize);
            for frame in &dec.frames {
                if svc.text && frame[i].len() >= 4 {
                    self.text.push(&frame[i][frame[i].len() - 4..]);
                }
                match svc.codec {
                    _ if !svc.audio => self.audio_desc = "data service (not played)".into(),
                    Codec::XHeAac => self.decode_xhe(svc, &frame[i]),
                    Codec::Other => {
                        self.audio_desc = format!("{} (not decoded)", svc.codec.label());
                        self.aac = None;
                    }
                    Codec::Aac | Codec::HeAac => self.decode_audio(svc, &frame[i], part_a),
                }
            }
        }
        self.station = Some(station);
    }

    /// Plays one 400 ms logical frame of an AAC service.
    fn decode_audio(&mut self, svc: &frame::Service, stream: &[u8], part_a: usize) {
        let core = if svc.sbr { svc.dac_rate / 2 } else { svc.dac_rate };
        let cfg = (core, svc.sbr, svc.stereo, svc.ps);
        if self.aac.as_ref().is_none_or(|a| a.0 != cfg) {
            match sdr_aac::open_drm(core, svc.sbr, svc.stereo, svc.ps) {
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
        // The text message rides in the last 4 bytes of each frame.
        let audio = if svc.text { &stream[..stream.len().saturating_sub(4)] } else { stream };
        let aus = frame::aac_frames(core).and_then(|n| frame::super_frame_aus(audio, n, part_a));
        let Some(aus) = aus else {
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
                    self.aus += 1;
                }
                _ => self.audio.silence(au_s),
            }
        }
    }

    /// Plays one 400 ms xHE-AAC super frame: the audio frames it finishes go to libxaac.
    fn decode_xhe(&mut self, svc: &frame::Service, stream: &[u8]) {
        self.audio_desc = format!("xHE-AAC {} {} kHz", if svc.stereo { "stereo" } else { "mono" }, svc.dac_rate / 1000);
        let Some(asc) = frame::xhe_asc(svc.dac_rate, svc.stereo, &svc.usac_config) else {
            self.error = Some("xHE-AAC configuration not understood".into());
            return;
        };
        if self.xhe.as_ref().is_none_or(|x| x.0 != asc) {
            self.xhe_frames = frame::XheFramer::default();
            match sdr_aac::open_usac(&asc) {
                Ok(d) => {
                    self.xhe = Some((asc, d));
                    self.error = None;
                }
                Err(e) => {
                    self.error = Some(e);
                    self.xhe = None;
                    return;
                }
            }
        }
        let audio = if svc.text { &stream[..stream.len().saturating_sub(4)] } else { stream };
        let Some(frames) = self.xhe_frames.push(audio) else {
            self.audio.silence(0.4);
            return;
        };
        let frame_s = 0.4 / frames.len().max(1) as f64;
        for au in frames {
            let Some((_, dec)) = self.xhe.as_mut() else { return };
            match au.map(|au| dec.decode(&au)) {
                Some(Ok(pcm)) => {
                    let (rate, ch) = (pcm.rate, pcm.channels as usize);
                    let samples = pcm.samples.to_vec();
                    if !samples.is_empty() {
                        self.audio.push(&samples, rate, ch);
                        self.audio_lock = true;
                        self.aus += 1;
                    }
                }
                Some(Err(e)) => {
                    // libxaac is not usable after a fatal error: open it afresh next time.
                    self.error = Some(e);
                    self.xhe = None;
                    self.audio.silence(frame_s);
                }
                None => self.audio.silence(frame_s),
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
                    "codec": if s.audio { s.codec.label() } else { "data" },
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
            "text": self.text.text,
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
        for dec in std::mem::take(&mut self.demod.decoded) {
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
            self.xhe = None;
            self.text = frame::TextMessage::default();
            self.audio.fifo.clear();
            self.audio.buffering = true;
        }
        Ok(())
    }
}

/// Builds a synthetic DRM baseband signal (12 kHz) for the demo radio and tests: one station with
/// the given services, repeated for `super_frames` × 1.2 s. `streams` is one MSC logical frame (an
/// AAC super frame, see [`frame::super_frame`]) per service, sent every 400 ms. Services with
/// `text` set send `text` as their text message.
pub fn synth(mode: modes::Mode, station: &Station, streams: &[Vec<u8>], text: &str, super_frames: usize) -> Vec<Complex32> {
    ofdm::modulate(mode, station, streams, &frame::text_pieces(text, false), super_frames)
}

#[cfg(test)]
mod tests;
