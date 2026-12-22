//! JS8 receiver channel. USB-demodulates its slice (tone offsets 0 … 3.2 kHz above the channel
//! centre), resamples to 12 kHz, cuts the audio into UTC-aligned periods of the chosen submode and
//! decodes each period when it ends. Emits one `js8` event per message:
//! `{text, from, to, cmd, num, grid, snr, freq_hz, dt, submode, utc, last, record}` (see [`event`]),
//! and a `js8_status` event `{receiving: [{from, to, freq_hz}]}` whenever the set of directed
//! messages still arriving changes.

use js8::decode::{Options, RATE};
use js8::{Decoded, Kind, Message, Reassembler, Submode};
pub use js8;
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::filter::FftFilter;
use sdr_dsp::{Resampler, bandpass_taps};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(Js8Plugin);
}

/// Top of the USB audio passband (Hz).
const AUDIO_TOP_HZ: f64 = 3_200.0;
/// The local clock may disagree with the sample count by this much (s) before we re-anchor.
const MAX_DRIFT_S: f64 = 2.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub submode: Submode,
}

impl Default for Settings {
    fn default() -> Self {
        Self { submode: Submode::Normal }
    }
}

/// UTC now, in seconds since the Unix epoch.
pub type Clock = Box<dyn Fn() -> f64 + Send>;

pub fn system_clock() -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::now() / 1000.0;
    #[cfg(not(target_arch = "wasm32"))]
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

pub struct Js8Plugin;

impl RxChannelPlugin for Js8Plugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "js8", name: "JS8", min_sample_rate: RATE }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Js8::new(parse(settings)?, input_rate, Box::new(system_clock))?))
    }
}

fn parse(v: Value) -> Result<Settings> {
    if v.is_null() { Ok(Settings::default()) } else { serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string())) }
}

type Batch = (f64, Vec<Decoded>);
/// A period to decode: its start (UTC), its audio, the submode and the decoder options.
#[cfg(not(target_arch = "wasm32"))]
type Period = (f64, Vec<f32>, Submode, Options);

pub struct Js8 {
    settings: Settings,
    input_rate: f64,
    clock: Clock,
    filter: FftFilter,
    resampler: Resampler,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
    /// UTC of audio sample 0 since the last (re)anchor, and samples since then.
    anchor: Option<(f64, u64)>,
    /// Period index (UTC seconds / period) being filled, its samples, and how many are real.
    period: Option<i64>,
    buf: Vec<f32>,
    real: usize,
    reasm: Reassembler,
    /// Frames decoded in the last two minutes (period UTC, frame): the header frame of a message
    /// that completes later is looked up here.
    recent: Vec<(f64, Decoded)>,
    /// Directed messages still arriving, as last reported.
    receiving: Vec<(String, String, f64)>,
    #[cfg(not(target_arch = "wasm32"))]
    done: (std::sync::mpsc::Sender<Batch>, std::sync::mpsc::Receiver<Batch>),
    /// Periods waiting for this channel's decoder thread: one thread, so they decode in order
    /// (a message spans periods; its header frame must reach the reassembler first).
    #[cfg(not(target_arch = "wasm32"))]
    work: Option<std::sync::mpsc::Sender<Period>>,
    #[cfg(target_arch = "wasm32")]
    done: Vec<Batch>,
}

impl Js8 {
    /// A channel with an injected clock (tests, or a disciplined time source).
    pub fn new(settings: Settings, input_rate: f64, clock: Clock) -> Result<Self> {
        if input_rate < RATE {
            return Err(Error::InvalidArgument(format!("JS8 needs at least {RATE} S/s")));
        }
        let taps = ((input_rate / 50.0) as usize) | 1;
        Ok(Self {
            reasm: Reassembler::new(settings.submode),
            recent: Vec::new(),
            receiving: Vec::new(),
            settings,
            input_rate,
            clock,
            filter: FftFilter::new(&bandpass_taps(taps, 0.0, AUDIO_TOP_HZ / input_rate)),
            resampler: Resampler::new(input_rate, RATE),
            iq: Vec::new(),
            audio: Vec::new(),
            anchor: None,
            period: None,
            buf: Vec::new(),
            real: 0,
            #[cfg(not(target_arch = "wasm32"))]
            done: std::sync::mpsc::channel(),
            #[cfg(not(target_arch = "wasm32"))]
            work: None,
            #[cfg(target_arch = "wasm32")]
            done: Vec::new(),
        })
    }

    /// A period has ended: decode it if it holds at least one whole transmission.
    fn dispatch(&mut self, period: i64) {
        let mode = self.settings.submode;
        if self.real < 79 * mode.nsps() {
            return;
        }
        let utc = period as f64 * mode.period_s() as f64;
        let audio = std::mem::take(&mut self.buf);
        let opts = Options { min_hz: 100.0, max_hz: AUDIO_TOP_HZ - mode.bandwidth() };
        #[cfg(not(target_arch = "wasm32"))]
        {
            // A period takes up to a few hundred ms to decode: keep it off the DSP thread. The
            // thread ends when the channel is dropped (its queue closes).
            let done = self.done.0.clone();
            let work = self.work.get_or_insert_with(|| {
                let (tx, rx) = std::sync::mpsc::channel::<Period>();
                std::thread::spawn(move || {
                    for (utc, audio, mode, opts) in rx {
                        if done.send((utc, js8::decode(&audio, mode, &opts))).is_err() {
                            break;
                        }
                    }
                });
                tx
            });
            _ = work.send((utc, audio, mode, opts));
        }
        // shortcut: no threads in the browser, so decode inline; move to a web worker if it stutters.
        #[cfg(target_arch = "wasm32")]
        self.done.push((utc, js8::decode(&audio, mode, &opts)));
    }

    fn take_done(&mut self) -> Vec<Batch> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.done.1.try_iter().collect();
        #[cfg(target_arch = "wasm32")]
        std::mem::take(&mut self.done)
    }

    fn emit(&mut self, (utc, mut decoded): Batch, out: &mut ChannelOutput) {
        decoded.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
        self.recent.retain(|(t, _)| utc - t < 120.0);
        // Stale half-received messages: closed now, without a frame of their own.
        for m in self.reasm.expire(utc) {
            out.events.push(event(&m, self.header(&m), utc));
        }
        for d in decoded {
            self.recent.push((utc, d.clone()));
            for m in self.reasm.push(&d.frame, d.freq_hz, utc) {
                out.events.push(event(&m, self.header(&m).or(Some(&d)), utc));
            }
        }
        let receiving = self.reasm.receiving();
        if receiving != self.receiving {
            let list: Vec<Value> = receiving.iter().map(|(from, to, f)| serde_json::json!({ "from": from, "to": to, "freq_hz": f })).collect();
            out.events.push(PluginEvent { source: 0, kind: "js8_status".into(), payload: serde_json::json!({ "receiving": list }) });
            self.receiving = receiving;
        }
    }

    /// The directed (header) frame of a message (`js8-messaging.md` 1.3 gap 1).
    fn header(&self, m: &Message) -> Option<&Decoded> {
        let h = m.head?;
        self.recent.iter().find(|(t, d)| *t == h.at_s && d.freq_hz == h.freq_hz).map(|(_, d)| d)
    }
}

/// The `js8` event payload for a message. `d` is its directed (header) frame, `end_utc` the period
/// of its last frame; `utc` is the period of its first frame.
pub fn event(m: &Message, d: Option<&Decoded>, end_utc: f64) -> PluginEvent {
    let utc = m.head.map_or(end_utc, |h| h.start_s);
    let record = js8::directed::Record::from_message(m).map(|mut r| {
        if let Some(d) = d {
            (r.snr, r.offset_hz, r.dt, r.submode) = (d.snr_db, d.freq_hz, d.dt_s, d.submode);
        }
        r.end_utc = end_utc;
        r
    });
    let text = match m.kind {
        Kind::Heartbeat | Kind::Cq => String::new(),
        _ => m.text.clone(),
    };
    let cmd = m.command();
    let payload = serde_json::json!({
        "text": text,
        "from": m.from,
        "to": m.to,
        "cmd": (!cmd.is_empty()).then_some(cmd),
        "num": m.num,
        "grid": m.grid,
        "snr": d.map(|d| d.snr_db),
        "freq_hz": d.map(|d| d.freq_hz),
        "dt": d.map(|d| d.dt_s),
        "submode": d.map(|d| d.submode.name()),
        "utc": utc,
        "last": m.last,
        "record": record,
    });
    PluginEvent { source: 0, kind: "js8".into(), payload }
}

impl RxChannel for Js8 {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for batch in self.take_done() {
            self.emit(batch, out);
        }
        if iq.is_empty() {
            return;
        }
        // USB: one-sided filter, then the real part is the audio.
        self.iq.clear();
        self.filter.process(iq, &mut self.iq);
        let re: Vec<f32> = self.iq.iter().map(|c| c.re).collect();
        self.audio.clear();
        self.resampler.process(&re, &mut self.audio);

        // Timekeeping by sample count, anchored to the clock; re-anchor after a gap or a stall.
        let start = (self.clock)() - iq.len() as f64 / self.input_rate;
        let (t0, n) = *self.anchor.get_or_insert((start, 0));
        if (t0 + n as f64 / RATE - start).abs() > MAX_DRIFT_S {
            self.anchor = Some((start, 0));
            self.period = None;
        }
        let period_s = self.settings.submode.period_s() as f64;
        let audio = std::mem::take(&mut self.audio);
        for s in &audio {
            let (t0, n) = self.anchor.as_mut().expect("anchored above");
            let t = *t0 + *n as f64 / RATE;
            *n += 1;
            let k = (t / period_s).floor() as i64;
            if self.period != Some(k) {
                if let Some(prev) = self.period {
                    self.dispatch(prev);
                }
                self.period = Some(k);
                // Joining mid-period: what we missed counts as silence.
                self.buf.clear();
                self.buf.resize(((t - k as f64 * period_s) * RATE).round() as usize, 0.0);
                self.real = 0;
            }
            self.buf.push(*s);
            self.real += 1;
        }
        self.audio = audio;
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).expect("settings serialize")
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        let new = parse(v)?;
        if new.submode != self.settings.submode {
            self.reasm = Reassembler::new(new.submode);
            self.period = None;
        }
        self.settings = new;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&Js8Plugin);
    }

    /// Complex baseband of `frames` sent in consecutive periods at `f0` Hz above the centre,
    /// from `t_start` (UTC s) for `secs` seconds, with a little noise.
    fn iq(frames: &[js8::Frame], mode: Submode, f0: f64, rate: f64, t_start: f64, secs: f64) -> Vec<Complex32> {
        let period = mode.period_s() as f64;
        let first = (t_start / period).ceil() * period;
        let ns = mode.nsps() as f64 * rate / RATE;
        let mut x = 0x2545_f491u32;
        let mut phase = 0.0;
        (0..(secs * rate) as usize)
            .map(|i| {
                let t = t_start + i as f64 / rate;
                let k = ((t - first) / period).floor();
                let into = t - first - k * period - mode.start_s();
                let sym = (into * rate / ns).floor();
                let mut c = Complex32::default();
                if k >= 0.0 && (k as usize) < frames.len() && (0.0..79.0).contains(&sym) {
                    let tone = frames[k as usize].tones(mode)[sym as usize];
                    phase = (phase + TAU * (f0 + tone as f64 * mode.baud()) / rate) % TAU;
                    c = Complex32::from_polar(0.05, phase as f32);
                }
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.05;
                c + Complex32::new(n, -n)
            })
            .collect()
    }

    #[test]
    fn decodes_a_two_frame_message_from_iq() {
        let mode = Submode::Turbo;
        let rate = 16_000.0;
        let frames = js8::build_frames("W9XYZ MSG HELLO THERE", "K1ABC", "FN42", None, mode);
        assert_eq!(frames.len(), 2);
        // Join 2.5 s into a period, so the first (partial) one is skipped and the next two hold the frames.
        let t_start = 1_700_000_100.0 - 2.5;
        let input = iq(&frames, mode, 1_500.0, rate, t_start, 2.5 + 2.0 * 6.0 + 0.5);
        let now = Arc::new(AtomicU64::new(t_start.to_bits()));
        let clock_now = now.clone();
        let mut ch = Js8::new(Settings { submode: mode }, rate, Box::new(move || f64::from_bits(clock_now.load(Ordering::Relaxed)))).unwrap();
        let mut out = ChannelOutput::default();
        for (i, block) in input.chunks(4_800).enumerate() {
            now.store((t_start + ((i * 4_800 + block.len()) as f64 / rate)).to_bits(), Ordering::Relaxed);
            ch.process(block, &mut out);
        }
        for _ in 0..600 {
            if out.events.iter().any(|e| e.kind == "js8") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            ch.process(&[], &mut out);
        }
        // While the second frame was due the message was being received; then it was not.
        let status: Vec<&Value> = out.events.iter().filter(|e| e.kind == "js8_status").map(|e| &e.payload["receiving"]).collect();
        assert_eq!(status.len(), 2, "{:?}", out.events);
        assert_eq!((status[0][0]["from"].as_str(), status[0][0]["to"].as_str()), (Some("K1ABC"), Some("W9XYZ")));
        assert_eq!(status[1].as_array().map(Vec::len), Some(0));
        let js8: Vec<_> = out.events.iter().filter(|e| e.kind == "js8").collect();
        assert_eq!(js8.len(), 1, "{:?}", out.events);
        let p = &js8[0].payload;
        assert_eq!((p["from"].as_str(), p["to"].as_str(), p["cmd"].as_str(), p["text"].as_str()), (Some("K1ABC"), Some("W9XYZ"), Some("MSG"), Some("HELLO THERE")));
        assert_eq!(p["submode"], "JS8 40");
        assert!((p["freq_hz"].as_f64().unwrap() - 1_500.0).abs() < 2.0, "{p}");
        assert!(p["dt"].as_f64().unwrap().abs() < 0.05, "{p}");
        // Filed with the first frame's period; the record keeps the last one's too.
        assert_eq!(p["utc"].as_f64(), Some(1_700_000_100.0));
        assert_eq!(p["record"]["end_utc"].as_f64(), Some(1_700_000_106.0));
        assert_eq!((p["record"]["cmd"].as_str(), p["record"]["text"].as_str(), p["last"].as_bool()), (Some(" MSG"), Some("HELLO THERE"), Some(true)));
    }
}
