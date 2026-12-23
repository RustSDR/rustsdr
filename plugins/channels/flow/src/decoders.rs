//! Decoder blocks: a whole decoder on complex samples (any channel plugin, through the channel
//! interface), and the protocol halves of the simple decoders, fed by the graph's own DSP blocks.
//! Their events are the decoders' own, so they show in the decoders' usual views.

use crate::blocks::{AUDIO_RATE, Block};
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_core::PluginEvent;
use sdr_dsp::Decimator;
use sdr_plugin_api::{ChannelOutput, Registry, RxChannel};
use serde_json::Value;
use std::sync::OnceLock;

/// The decoders a Decoder block can run, given by the host when it registers the flowgraph.
pub static DECODERS: OnceLock<Registry> = OnceLock::new();

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let id = &spec.id;
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "decoder" => return decoder(spec, rate),
        "aprs_frames" => (Box::new(Aprs(Default::default())), rate),
        "ais_frames" => (Box::new(Ais { channel: ['A', 'B'][spec.choice("channel")], seq: 0 }), rate),
        "pocsag_bits" => (Box::new(Pocsag(sdr_ch_pager::PocsagBits::new([512, 1200, 2400][spec.choice("baud")]))), rate),
        "rtty_levels" => {
            let baud = spec.num("baud").clamp(1.0, rate / 2.0);
            (Box::new(Rtty { rx: sdr_ch_fsk::rtty::RttyLevels::new(rate, baud, spec.choice("polarity") == 1), baud }), rate)
        }
        "ffsk_bits" => (Box::new(Ffsk(Default::default())), rate),
        "adsb_magnitude" => {
            if rate < 2e6 * 0.999 {
                return Err(format!("{id}: ADS-B needs at least 2 MS/s; this input runs at {:.0} S/s", rate));
            }
            (Box::new(Adsb(Box::new(sdr_ch_adsb::Adsb::new(Default::default(), rate)))), rate)
        }
        "apt_words" => {
            if (rate - sdr_ch_wxsat::APT_WORD_RATE).abs() > 1.0 {
                return Err(format!("{id}: APT needs 4160 words a second; put a Resample to 4160 Hz before it"));
            }
            (Box::new(Apt { rx: Box::new(sdr_ch_wxsat::Apt::new(50_000.0)), lines: Vec::new(), n: 0 }), rate)
        }
        "ism_levels" => {
            let s = sdr_ch_ism::Settings { min_pulse_us: spec.num("min_pulse_us") as u32, max_gap_us: spec.num("max_gap_us") as u32, ..Default::default() };
            (Box::new(Ism(Box::new(sdr_ch_ism::OokLevels::new(s, rate)))), rate)
        }
        _ => return crate::codes::make(spec, rate),
    };
    Ok(b)
}

/// A Decoder block: decimated as the host would for the decoder (the largest integer factor that
/// keeps its lowest rate, or the smallest that reaches its highest), then run as a channel.
fn decoder(spec: &BlockSpec, rate: f64) -> Made {
    let (id, name) = (&spec.id, spec.text("plugin"));
    let reg = DECODERS.get().ok_or_else(|| format!("{id}: no decoders in this build"))?;
    let p = reg.rx_channel(name.trim()).filter(|p| p.descriptor().id != "flow").ok_or_else(|| format!("{id}: no decoder called \"{name}\""))?;
    let d = p.descriptor();
    if rate < d.min_sample_rate * 0.999 {
        return Err(format!("{id}: {} needs at least {:.0} S/s; this input runs at {rate:.0}", d.name, d.min_sample_rate));
    }
    let most = ((rate / d.min_sample_rate).floor() as usize).max(1);
    let factor = p.max_sample_rate().map_or(most, |max| ((rate / max).ceil() as usize).clamp(1, most));
    let text = spec.text("settings");
    let settings = if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).map_err(|e| format!("{id}: settings: {e}"))? };
    let ch = p.create(settings, rate / factor as f64).map_err(|e| format!("{id}: {e}"))?;
    let audio = ch.audio_rate().unwrap_or(AUDIO_RATE);
    Ok((Box::new(Decoder { ch, dec: Decimator::new(factor), iq: Vec::new() }), audio))
}

struct Decoder {
    ch: Box<dyn RxChannel>,
    dec: Decimator,
    iq: Vec<Complex32>,
}
impl Block for Decoder {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(&ins[0].c, &mut self.iq);
        let mut o = ChannelOutput::default();
        self.ch.process(&self.iq, &mut o);
        out.events.append(&mut o.events);
        // Stereo sound comes out as its mean.
        if o.stereo {
            outs[0].r.extend(o.audio.chunks(2).map(|f| f.iter().sum::<f32>() / f.len() as f32));
        } else {
            outs[0].r.append(&mut o.audio);
        }
    }
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent { source: 0, kind: kind.into(), payload }
}

struct Aprs(sdr_ch_aprs::TelemetryBook);
impl Block for Aprs {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        for f in &ins[0].p {
            if let Some(mut p) = sdr_ch_aprs::parse_frame(f) {
                self.0.apply(&mut p);
                out.events.push(event("aprs", serde_json::to_value(&p).unwrap_or_default()));
            }
        }
    }
}

struct Ais {
    channel: char,
    seq: u8,
}
impl Block for Ais {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        for f in &ins[0].p {
            let bits = sdr_ch_ais::frame_bits(f);
            let mut m = sdr_ch_ais::decode(&bits);
            m.channel = self.channel.to_string();
            m.nmea = sdr_ch_ais::to_nmea(&bits, self.channel, self.seq);
            if m.nmea.len() > 1 {
                self.seq = (self.seq + 1) % 10;
            }
            out.events.push(event("ais", serde_json::to_value(&m).unwrap_or_default()));
        }
    }
}

struct Pocsag(sdr_ch_pager::PocsagBits);
impl Block for Pocsag {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        for &b in &ins[0].b {
            for p in self.0.push(b != 0) {
                out.events.push(event("pager", serde_json::to_value(&p).unwrap_or_default()));
            }
        }
    }
}

struct Rtty {
    rx: sdr_ch_fsk::rtty::RttyLevels,
    baud: f64,
}
impl Block for Rtty {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        let text = self.rx.push(&ins[0].r);
        if !text.is_empty() {
            out.events.push(event("rtty", serde_json::json!({ "text": text, "baud": self.baud })));
        }
    }
}

struct Adsb(Box<sdr_ch_adsb::Adsb>);
impl Block for Adsb {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        self.0.process_magnitude(&ins[0].r, out);
    }
}

struct Apt {
    rx: Box<sdr_ch_wxsat::Apt>,
    lines: Vec<sdr_ch_wxsat::AptLine>,
    n: u64,
}
impl Block for Apt {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        self.rx.push_words(&ins[0].r, &mut self.lines);
        // Lines are sent once the sync is found, as the decoder does.
        for l in self.lines.drain(..).filter(|l| l.locked) {
            out.events.push(sdr_ch_wxsat::line_event("apt", self.n, "AB", &l.pixels));
            self.n += 1;
        }
    }
}

struct Ism(Box<sdr_ch_ism::OokLevels>);
impl Block for Ism {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        self.0.process(&ins[0].r, out);
    }
}

struct Ffsk(sdr_ch_tones::FfskBits);
impl Block for Ffsk {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        out.events.extend(self.0.push(&ins[0].r).into_iter().map(|(kind, p)| event(kind, p)));
    }
}
