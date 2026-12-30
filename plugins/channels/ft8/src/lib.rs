//! FT8/FT4, FST4/FST4W, JT65, JT9 and MSK144 receiver channel. USB-demodulates its slice (tones 0 … 3.2 kHz
//! above the channel centre = dial frequency), resamples to 12 kHz, cuts the audio into
//! UTC-aligned periods and decodes each period when it ends. Emits one `ft8` event per decoded
//! message: `{mode, text, call_to, call_de, grid, report_db, snr_db, dt_s, freq_hz, utc, ap}`
//! (see [`event`]).

use ft8::decode::{Options, RATE};
use ft8::{CallHashes, Decoded, Message};
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::filter::FftFilter;
use sdr_dsp::{Resampler, bandpass_taps};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(Ft8Plugin);
}

/// Top of the USB audio passband (Hz).
const AUDIO_TOP_HZ: f64 = 3_200.0;
/// The local clock may disagree with the sample count by this much (s) before we re-anchor.
const MAX_DRIFT_S: f64 = 2.0;

/// The channel's modes: FT8, FT4, FST4 and FST4W (crate `ft8`), MSK144 (`ft8::msk144`), JT65 A–C
/// and JT9 (crate `jt`), by name in settings and events ("FT8", "FST4-60", "MSK144", "JT65A", "JT9").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Ft(ft8::Mode),
    Jt(jt::Mode),
    Msk144,
}

impl Default for Mode {
    fn default() -> Self {
        Mode::Ft(ft8::Mode::default())
    }
}

impl From<ft8::Mode> for Mode {
    fn from(m: ft8::Mode) -> Self {
        Mode::Ft(m)
    }
}

impl From<jt::Mode> for Mode {
    fn from(m: jt::Mode) -> Self {
        Mode::Jt(m)
    }
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Ft(m) => m.name(),
            Mode::Jt(m) => m.name(),
            Mode::Msk144 => "MSK144",
        }
    }
    pub fn from_name(s: &str) -> Option<Mode> {
        if s == "MSK144" {
            return Some(Mode::Msk144);
        }
        ft8::Mode::from_name(s).map(Mode::Ft).or_else(|| jt::Mode::from_name(s).map(Mode::Jt))
    }
    pub fn period_s(self) -> f64 {
        match self {
            Mode::Ft(m) => m.period_s(),
            Mode::Jt(m) => m.period_s(),
            Mode::Msk144 => ft8::msk144::PERIOD_S,
        }
    }
    /// Samples (at 12 kHz) of one whole transmission (MSK144: two frames, enough for a ping).
    fn tx_samples(self) -> usize {
        match self {
            Mode::Ft(m) => m.nsym() * m.nsps(),
            Mode::Jt(m) => (m.nsym() as f64 * m.sps()) as usize,
            Mode::Msk144 => 2 * 864,
        }
    }
    fn bandwidth(self) -> f64 {
        match self {
            Mode::Ft(m) => m.bandwidth(),
            Mode::Jt(m) => m.bandwidth(),
            Mode::Msk144 => 2_400.0,
        }
    }
}

impl Serialize for Mode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Mode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Mode::from_name(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown mode {s}")))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    /// The user's call and the station being worked, and the user's transmit audio frequency
    /// (Hz), for a-priori decoding (see [`ft8::decode::Options`]).
    pub my_call: String,
    pub dx_call: String,
    pub tx_hz: Option<f64>,
}

/// UTC now, in seconds since the Unix epoch.
pub type Clock = Box<dyn Fn() -> f64 + Send>;

pub fn system_clock() -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::now() / 1000.0;
    #[cfg(not(target_arch = "wasm32"))]
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

pub struct Ft8Plugin;

impl RxChannelPlugin for Ft8Plugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "ft8",
            name: "FT8/FT4/FST4/JT65/JT9/MSK144",
            min_sample_rate: RATE,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Ft8::new(
            parse(settings)?,
            input_rate,
            Box::new(system_clock),
        )?))
    }
}

fn parse(v: Value) -> Result<Settings> {
    if v.is_null() {
        Ok(Settings::default())
    } else {
        serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))
    }
}

/// A period's decodes: the UTC of its start, and the FT-family or the JT65/JT9 ones.
type Batch = (f64, Found);

enum Found {
    Ft(Vec<Decoded>),
    Jt(Vec<jt::Decoded>),
    Msk(Vec<ft8::msk144::Decoded>),
}

fn run_decoder(audio: &[f32], mode: Mode, opts: &Options) -> Found {
    match mode {
        Mode::Ft(m) => Found::Ft(ft8::decode(audio, m, opts)),
        Mode::Jt(m) => Found::Jt(jt::decode(audio, m, &jt::decode::Options { min_hz: opts.min_hz, max_hz: opts.max_hz })),
        Mode::Msk144 => Found::Msk(ft8::msk144::decode(audio)),
    }
}

pub struct Ft8 {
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
    hashes: CallHashes,
    #[cfg(not(target_arch = "wasm32"))]
    done: (
        std::sync::mpsc::Sender<Batch>,
        std::sync::mpsc::Receiver<Batch>,
    ),
    #[cfg(target_arch = "wasm32")]
    done: Vec<Batch>,
    /// The last decode thread: the next one reports after it, so periods arrive in order.
    #[cfg(not(target_arch = "wasm32"))]
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Ft8 {
    /// A channel with an injected clock (tests, or a disciplined time source).
    pub fn new(settings: Settings, input_rate: f64, clock: Clock) -> Result<Self> {
        if input_rate < RATE {
            return Err(Error::InvalidArgument(format!(
                "FT8 needs at least {RATE} S/s"
            )));
        }
        let taps = ((input_rate / 50.0) as usize) | 1;
        Ok(Self {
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
            hashes: CallHashes::default(),
            #[cfg(not(target_arch = "wasm32"))]
            done: std::sync::mpsc::channel(),
            #[cfg(target_arch = "wasm32")]
            done: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            worker: None,
        })
    }

    /// A period has ended: decode it if it holds at least one whole transmission.
    fn dispatch(&mut self, period: i64) {
        let mode = self.settings.mode;
        if self.real < mode.tx_samples() {
            return;
        }
        let utc = period as f64 * mode.period_s();
        let audio = std::mem::take(&mut self.buf);
        let opts = Options {
            min_hz: 100.0,
            max_hz: AUDIO_TOP_HZ - mode.bandwidth(),
            passes: 3,
            my_call: Some(self.settings.my_call.clone()),
            dx_call: Some(self.settings.dx_call.clone()),
            tx_hz: self.settings.tx_hz,
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            // A period takes up to a second to decode: keep it off the DSP thread.
            let (tx, prev) = (self.done.0.clone(), self.worker.take());
            self.worker = Some(std::thread::spawn(move || {
                let out = run_decoder(&audio, mode, &opts);
                if let Some(p) = prev {
                    let _ = p.join();
                }
                let _ = tx.send((utc, out));
            }));
        }
        // shortcut: no threads in the browser, so decode inline; move to a web worker if it stutters.
        #[cfg(target_arch = "wasm32")]
        self.done.push((utc, run_decoder(&audio, mode, &opts)));
    }

    fn take_done(&mut self) -> Vec<Batch> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.done.1.try_iter().collect();
        #[cfg(target_arch = "wasm32")]
        std::mem::take(&mut self.done)
    }

    fn emit(&mut self, (utc, found): Batch, out: &mut ChannelOutput) {
        let mut decoded = match found {
            Found::Ft(d) => d,
            Found::Jt(mut d) => {
                d.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
                out.events.extend(d.iter().map(|d| jt_event(d, utc)));
                return;
            }
            Found::Msk(mut d) => {
                // In the order the pings came; `dt_s` is the ping's time into the period.
                d.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
                for d in &d {
                    ft8::unpack(&d.bits, &mut self.hashes);
                }
                for d in &d {
                    if let Some(m) = ft8::unpack(&d.bits, &mut self.hashes) {
                        out.events.push(payload(&m, "MSK144", d.snr_db, d.t_s, d.freq_hz, utc, 0));
                    }
                }
                return;
            }
        };
        decoded.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
        // Two rounds, so a hash sent before its full call in the same period still resolves.
        for d in &decoded {
            ft8::unpack(&bits(d), &mut self.hashes);
        }
        for d in &decoded {
            if let Some(m) = ft8::unpack(&bits(d), &mut self.hashes) {
                out.events.push(event(&m, d, utc));
            }
        }
    }
}

fn bits(d: &Decoded) -> [u8; 77] {
    d.bits.clone().try_into().expect("77 message bits")
}

/// The `ft8` event payload for a decoded message.
pub fn event(m: &Message, d: &Decoded, utc: f64) -> PluginEvent {
    payload(m, d.mode.name(), d.snr_db, d.dt_s, d.freq_hz, utc, d.ap)
}

fn payload(m: &Message, mode: &str, snr_db: i32, dt_s: f64, freq_hz: f64, utc: f64, ap: u8) -> PluginEvent {
    let payload = serde_json::json!({
        "mode": mode,
        "text": m.text,
        "call_to": m.call_to,
        "call_de": m.call_de,
        "grid": m.grid,
        "report_db": m.report_db,
        "snr_db": snr_db,
        "dt_s": dt_s,
        "freq_hz": freq_hz,
        "utc": utc,
        // WSJT-X's "a1" … "a3": the a-priori type the decode needed (0: none).
        "ap": ap,
    });
    PluginEvent {
        source: 0,
        kind: "ft8".into(),
        payload,
    }
}

/// The `ft8` event payload for a JT65 or JT9 decode (no a-priori decoding: `ap` is 0).
pub fn jt_event(d: &jt::Decoded, utc: f64) -> PluginEvent {
    let m = &d.message;
    let payload = serde_json::json!({
        "mode": d.mode.name(),
        "text": m.text,
        "call_to": m.call_to,
        "call_de": m.call_de,
        "grid": m.grid,
        "report_db": m.report_db,
        "snr_db": d.snr_db,
        "dt_s": d.dt_s,
        "freq_hz": d.freq_hz,
        "utc": utc,
        "ap": 0,
    });
    PluginEvent { source: 0, kind: "ft8".into(), payload }
}

impl RxChannel for Ft8 {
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
        let period_s = self.settings.mode.period_s();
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
                self.buf
                    .resize(((t - k as f64 * period_s) * RATE).round() as usize, 0.0);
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
        // A partial update (the station being worked) keeps the other fields.
        let new = match v.as_object() {
            Some(o) => {
                let mut merged = self.settings();
                merged.as_object_mut().expect("settings are an object").extend(o.clone());
                parse(merged)?
            }
            None => parse(v)?,
        };
        if new.mode != self.settings.mode {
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
        sdr_plugin_api::test_rx_channel(&Ft8Plugin);
    }

    #[test]
    fn settings_shape() {
        let ft4 = Mode::Ft(ft8::Mode::Ft4);
        assert_eq!(parse(serde_json::json!({})).unwrap().mode, Mode::Ft(ft8::Mode::Ft8));
        assert_eq!(parse(serde_json::json!({"mode": "FT4"})).unwrap().mode, ft4);
        assert!(parse(serde_json::json!({"mode": "FT9"})).is_err());
        assert_eq!(parse(serde_json::json!({"mode": "FST4W-120"})).unwrap().mode, ft8::Mode::Fst4w(120).into());
        assert_eq!(parse(serde_json::json!({"mode": "JT65B"})).unwrap().mode, jt::Mode::Jt65B.into());
        assert_eq!(parse(serde_json::json!({"mode": "MSK144"})).unwrap().mode, Mode::Msk144);
        assert_eq!(serde_json::to_value(Mode::Jt(jt::Mode::Jt65C)).unwrap(), "JT65C");
        // The station being worked arrives alone and keeps the mode.
        let mut ch = Ft8::new(Settings { mode: ft4, ..Default::default() }, RATE, Box::new(|| 0.0)).unwrap();
        ch.set_settings(serde_json::json!({"dx_call": "K1ABC"})).unwrap();
        assert_eq!((ch.settings.mode, ch.settings.dx_call.as_str()), (ft4, "K1ABC"));
    }

    /// Complex baseband: `texts` sent in consecutive periods at `f0` Hz above the centre (DT 0),
    /// from `t_start` (UTC s) for `secs` seconds, at `snr_db` in 2500 Hz of complex noise.
    fn iq(
        texts: &[&str],
        mode: Mode,
        f0: f64,
        rate: f64,
        t_start: f64,
        secs: f64,
        snr_db: f64,
    ) -> Vec<Complex32> {
        let period = mode.period_s();
        let first = (t_start / period).ceil() * period;
        let n = (secs * rate) as usize;
        let mut x = vec![Complex32::default(); n];
        for (k, text) in texts.iter().enumerate() {
            let (w, start_s) = match mode {
                Mode::Ft(m) => (ft8::modem::waveform(&m.encode(&ft8::pack(text).unwrap()), m, f0, rate), m.start_s()),
                Mode::Jt(m) => (jt::waveform(&m.encode(&jt::pack(text)), m, f0, rate), m.start_s()),
                // A 2 s ping 3 s into the period.
                Mode::Msk144 => (ft8::msk144::waveform(&ft8::msk144::tones(&ft8::pack(text).unwrap()), f0, rate, (2.0 * rate) as usize), 3.0),
            };
            let start = ((first + k as f64 * period + start_s - t_start) * rate) as usize;
            for (i, s) in w.iter().enumerate() {
                if let Some(v) = x.get_mut(start + i) {
                    *v += s * 0.05;
                }
            }
        }
        // Complex noise of total power P over `rate` Hz: 2500 Hz of it is P·2500/rate.
        let sigma = (0.05f64.powi(2) / 10f64.powf(snr_db / 10.0) * rate / 2500.0 / 2.0).sqrt();
        let mut s = 0x2545_f491_u64;
        let mut uni = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        for v in &mut x {
            let r = sigma * (-2.0 * uni().max(1e-300).ln()).sqrt();
            let th = TAU * uni();
            *v += Complex32::new((r * th.cos()) as f32, (r * th.sin()) as f32);
        }
        x
    }

    fn run(mode: Mode, texts: &[&str], snr_db: f64) -> Vec<PluginEvent> {
        let rate = 48_000.0;
        let period = mode.period_s();
        // Join 2.5 s into a period: the first (partial) one is skipped, the next ones hold the texts.
        let t_start = 1_700_000_100.0 - 2.5;
        let secs = 2.5 + texts.len() as f64 * period + 0.5;
        let input = iq(texts, mode, 1_500.0, rate, t_start, secs, snr_db);
        let now = Arc::new(AtomicU64::new(t_start.to_bits()));
        let clock_now = now.clone();
        let mut ch = Ft8::new(
            Settings { mode, ..Default::default() },
            rate,
            Box::new(move || f64::from_bits(clock_now.load(Ordering::Relaxed))),
        )
        .unwrap();
        let mut out = ChannelOutput::default();
        for (i, block) in input.chunks(4_800).enumerate() {
            now.store(
                (t_start + ((i * 4_800 + block.len()) as f64 / rate)).to_bits(),
                Ordering::Relaxed,
            );
            ch.process(block, &mut out);
        }
        for _ in 0..600 {
            if out.events.len() >= texts.len() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            ch.process(&[], &mut out);
        }
        out.events
    }

    #[test]
    fn decodes_ft8_and_ft4_from_iq() {
        for (mode, texts) in [
            (ft8::Mode::Ft8.into(), ["CQ PJ4/K1ABC", "<PJ4/K1ABC> W9XYZ -11"]),
            (ft8::Mode::Ft4.into(), ["CQ TEST K1ABC FN42", "K1ABC W9XYZ R 17B EMA"]),
            (ft8::Mode::Fst4(15).into(), ["CQ K1ABC FN42", "K1ABC W9XYZ -11"]),
            (Mode::Jt(jt::Mode::Jt65A), ["CQ K1ABC FN42", "K1ABC W9XYZ -11"]),
            (Mode::Jt(jt::Mode::Jt9), ["CQ K1ABC FN42", "K1ABC W9XYZ -11"]),
        ] {
            let ev = run(mode, &texts, 0.0);
            assert_eq!(ev.len(), 2, "{mode:?}: {ev:?}");
            for (e, text) in ev.iter().zip(texts) {
                let p = &e.payload;
                assert_eq!(e.kind, "ft8");
                assert_eq!(p["text"], text, "{p}");
                assert_eq!(p["mode"], mode.name());
                assert!(
                    (p["freq_hz"].as_f64().unwrap() - 1_500.0).abs() < 2.0,
                    "{p}"
                );
                assert!(p["dt_s"].as_f64().unwrap().abs() < 0.05, "{p}");
            }
            let p = &ev[0].payload;
            assert_eq!(p["utc"].as_f64(), Some(1_700_000_100.0));
            assert_eq!(
                ev[1].payload["utc"].as_f64(),
                Some(1_700_000_100.0 + mode.period_s())
            );
            if mode == Mode::Ft(ft8::Mode::Ft8) {
                // The hash in the second message resolves from the full call in the first.
                assert_eq!(ev[1].payload["call_to"], "PJ4/K1ABC");
                assert_eq!(ev[1].payload["call_de"], "W9XYZ");
                assert_eq!(ev[1].payload["report_db"], -11);
            }
        }
    }

    #[test]
    fn decodes_msk144_pings_from_iq() {
        let texts = ["CQ K1ABC FN42", "K1ABC W9XYZ R-07"];
        let ev = run(Mode::Msk144, &texts, 0.0);
        assert_eq!(ev.len(), 2, "{ev:?}");
        for (e, text) in ev.iter().zip(texts) {
            let p = &e.payload;
            assert_eq!((p["text"].as_str(), p["mode"].as_str()), (Some(text), Some("MSK144")), "{p}");
            assert!((p["freq_hz"].as_f64().unwrap() - 1_500.0).abs() < 3.0, "{p}");
            // Somewhere in the ping.
            assert!((3.0..5.0).contains(&p["dt_s"].as_f64().unwrap()), "{p}");
        }
        assert_eq!(ev[1].payload["utc"].as_f64(), Some(1_700_000_100.0 + 15.0));
    }

    #[test]
    fn decodes_ft8_at_minus_18_db_through_the_channel() {
        let ev = run(ft8::Mode::Ft8.into(), &["K1ABC W9XYZ EN37"], -18.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        let p = &ev[0].payload;
        assert_eq!(
            (
                p["call_to"].as_str(),
                p["call_de"].as_str(),
                p["grid"].as_str()
            ),
            (Some("K1ABC"), Some("W9XYZ"), Some("EN37"))
        );
        assert!((p["snr_db"].as_i64().unwrap() + 18).abs() <= 3, "{p}");
    }
}
