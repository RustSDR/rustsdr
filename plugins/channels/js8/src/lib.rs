//! JS8 receiver channel. USB-demodulates its slice (tone offsets 0 … 3.2 kHz above the channel
//! centre), resamples to 12 kHz into a 60 s ring buffer (spec 1.6) and decodes UTC-aligned periods
//! of the chosen submode, or of all five at once (`multi`, each on its own period grid). A period
//! is decoded early, as soon as a whole transmission may be in, again every 1.5 s, and once more
//! when it ends (spec 5.5); a frame is reported once. While the app says it is `transmitting`, and
//! for 2 s after (Slow: 4 s), nothing is decoded: a period that held our own signal is dropped. Emits one `js8` event per message:
//! `{text, from, to, cmd, num, grid, snr, freq_hz, dt, submode, utc, last, record}` (see [`event`]),
//! a `js8_status` event `{receiving: [{from, to, freq_hz}]}` whenever the set of directed
//! messages still arriving changes (before the `js8` events of the same period), and a `js8_clock` event `{offset_s, drift_s, n}` after each
//! decoded period that had signals (spec 5.6: the clock offset in use and the mean DT that says
//! how far the clock is off), and a `js8_level` event `{db, peak_db}` twice a second: the audio
//! level as JS8Call's input meter shows it (dB over one 16-bit step, 1.0 = full scale).

use js8::decode::{Memory, Options, RATE};
use js8::{Decoded, Kind, Message, Reassembler, Submode};
pub use js8;
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::filter::FftFilter;
use sdr_dsp::{Resampler, bandpass_taps};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(Js8Plugin);
}

/// Top of the USB audio passband (Hz).
const AUDIO_TOP_HZ: f64 = 3_200.0;
/// The local clock may disagree with the sample count by this much (s) before we re-anchor.
const MAX_DRIFT_S: f64 = 2.0;
/// The clock drift is the mean DT of this many recent decodes (spec 5.6).
const DRIFT_DECODES: usize = 60;
/// Automatic correction moves the clock only once the drift is at least this (s).
const AUTO_STEP_S: f64 = 0.05;
/// The ring buffer: the last 60 s of 12 kHz audio (spec 1.6).
const RING: usize = 60 * RATE as usize;
/// Early decodes start this long (s) before a whole transmission can be in, and repeat this often (spec 5.5).
const EARLY_S: f64 = 1.5;

/// Early decodes run where a decode cannot hold up the page: on the desktop's decoder thread, and in
/// the browser's radio worker. On the page's own thread (`?noworker`) only the final decode runs.
fn early_decodes() -> bool {
    #[cfg(target_arch = "wasm32")]
    return !js_sys::Reflect::has(&js_sys::global(), &js_sys::JsString::from("document")).unwrap_or(true);
    #[cfg(not(target_arch = "wasm32"))]
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub submode: Submode,
    /// Decode all five submodes at once ("multi-decoder"), not only `submode`.
    pub multi: bool,
    /// Added to the computer's clock (s): a manual time-drift correction.
    pub clock_offset_s: f64,
    /// Keep correcting the clock from decoded signals (spec 5.6).
    pub auto_clock: bool,
    /// Desktop: save every decoded period's audio as a 12 kHz WAV file in this folder.
    pub wav_dir: Option<String>,
    /// Our own transmitter is keyed (set by the app, never saved): decoding pauses (spec 5.5).
    #[serde(skip_serializing)]
    pub transmitting: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { submode: Submode::Normal, multi: false, clock_offset_s: 0.0, auto_clock: false, wav_dir: None, transmitting: false }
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

/// A decoded period: its start (UTC), submode, frames and the clock offset it was cut with.
type Batch = (f64, Submode, Vec<Decoded>, f64);
/// A period to decode: its start (UTC), its audio, the submode, the decoder options, where to
/// save it as WAV, the clock offset, and whether it is an early decode of a period still running.
type Period = (f64, Vec<f32>, Submode, Options, Option<String>, f64, bool);

/// Decodes one period with the soft-combining memory of its submode; saves it first if asked. An
/// early decode reads the memory but does not change it: only the final one counts as a period.
fn decode_period(memories: &mut [Memory; 5], (utc, audio, mode, opts, wav, offset, early): Period) -> Batch {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(dir) = wav {
        // A failed save only loses that recording; decoding goes on.
        _ = save_wav(std::path::Path::new(&dir), utc, mode, &audio);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = wav;
    let k = Submode::ALL.iter().position(|m| *m == mode).unwrap_or(0);
    let decoded = if early {
        js8::decode::decode_with(&audio, mode, &opts, &mut memories[k].clone())
    } else {
        js8::decode::decode_with(&audio, mode, &opts, &mut memories[k])
    };
    (utc, mode, decoded, offset)
}

/// Writes `audio` (12 kHz) as a 16-bit mono WAV named after its submode and UTC start.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_wav(dir: &std::path::Path, utc: f64, mode: Submode, audio: &[f32]) -> std::io::Result<std::path::PathBuf> {
    let peak = audio.iter().fold(1e-9f32, |a, s| a.max(s.abs()));
    let data: Vec<u8> = audio.iter().flat_map(|s| ((s / peak * 30_000.0) as i16).to_le_bytes()).collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    let rate = RATE as u32;
    for part in [
        &b"RIFF"[..], &(36 + data.len() as u32).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes(),
        &rate.to_le_bytes(), &(2 * rate).to_le_bytes(), &2u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &(data.len() as u32).to_le_bytes(),
    ] {
        wav.extend_from_slice(part);
    }
    wav.extend(data);
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("js8-{}-{}.wav", mode.name().replace(' ', ""), utc_stamp(utc)));
    std::fs::write(&path, wav)?;
    Ok(path)
}

/// `YYYYMMDD-HHMMSS` of a UTC time (days to civil date: the proleptic Gregorian calendar).
pub fn utc_stamp(utc: f64) -> String {
    let secs = utc.floor() as i64;
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", sod / 3600, sod / 60 % 60, sod % 60)
}

/// One submode's period grid: the period being filled, where it starts in the ring buffer, how
/// many samples it has (the first `join` missed, so silence), how many it had at its last early
/// decode, the clock offset when it began, the frames already reported and the reassembler.
struct Lane {
    mode: Submode,
    period: Option<i64>,
    start: usize,
    len: usize,
    join: usize,
    early_at: usize,
    offset: f64,
    reported: Vec<(f64, js8::Frame)>,
    reasm: Reassembler,
}

impl Lane {
    fn new(mode: Submode) -> Self {
        Self { mode, period: None, start: 0, len: 0, join: 0, early_at: 0, offset: 0.0, reported: Vec::new(), reasm: Reassembler::new(mode) }
    }
}

pub struct Js8 {
    settings: Settings,
    input_rate: f64,
    clock: Clock,
    filter: FftFilter,
    resampler: Resampler,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
    /// The last 60 s of audio, and where the next sample goes.
    ring: Vec<f32>,
    pos: usize,
    /// For the level meter: sum of squares, peak and count since the last `js8_level` event.
    level: (f64, f32, usize),
    /// UTC of audio sample 0 since the last (re)anchor, and samples since then.
    anchor: Option<(f64, u64)>,
    lanes: Vec<Lane>,
    /// Whether to decode periods early, while they are still running ([`early_decodes`]).
    early: bool,
    /// Frames decoded in the last two minutes (period UTC, frame): the header frame of a message
    /// that completes later is looked up here.
    recent: Vec<(f64, Decoded)>,
    /// Directed messages still arriving, as last reported.
    receiving: Vec<(String, String, f64)>,
    /// The clock offset in use (s), and the clock error each recent decode showed (DT − offset).
    offset_s: f64,
    drift: VecDeque<f64>,
    /// When our last transmission ended (UTC, from the clock).
    tx_end: Option<f64>,
    #[cfg(not(target_arch = "wasm32"))]
    done: (std::sync::mpsc::Sender<Batch>, std::sync::mpsc::Receiver<Batch>),
    /// Periods waiting for this channel's decoder thread: one thread, so they decode in order
    /// (a message spans periods; its header frame must reach the reassembler first).
    #[cfg(not(target_arch = "wasm32"))]
    work: Option<std::sync::mpsc::Sender<Period>>,
    #[cfg(target_arch = "wasm32")]
    done: Vec<Batch>,
    #[cfg(target_arch = "wasm32")]
    memories: [Memory; 5],
}

impl Js8 {
    /// A channel with an injected clock (tests, or a disciplined time source).
    pub fn new(settings: Settings, input_rate: f64, clock: Clock) -> Result<Self> {
        if input_rate < RATE {
            return Err(Error::InvalidArgument(format!("JS8 needs at least {RATE} S/s")));
        }
        let taps = ((input_rate / 50.0) as usize) | 1;
        Ok(Self {
            lanes: lanes(&settings),
            early: early_decodes(),
            recent: Vec::new(),
            receiving: Vec::new(),
            offset_s: settings.clock_offset_s,
            drift: VecDeque::new(),
            tx_end: None,
            settings,
            input_rate,
            clock,
            filter: FftFilter::new(&bandpass_taps(taps, 0.0, AUDIO_TOP_HZ / input_rate)),
            resampler: Resampler::new(input_rate, RATE),
            iq: Vec::new(),
            audio: Vec::new(),
            ring: vec![0.0; RING],
            pos: 0,
            level: (0.0, 0.0, 0),
            anchor: None,
            #[cfg(not(target_arch = "wasm32"))]
            done: std::sync::mpsc::channel(),
            #[cfg(not(target_arch = "wasm32"))]
            work: None,
            #[cfg(target_arch = "wasm32")]
            done: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            memories: Default::default(),
        })
    }

    /// Decodes a lane's period: `early` while it is still running, else because it has ended (then
    /// only if it holds at least one whole transmission).
    fn dispatch(&mut self, lane: usize, period: i64, early: bool) {
        let mode = self.lanes[lane].mode;
        if self.paused(mode) {
            return;
        }
        let l = &mut self.lanes[lane];
        if !early && l.len - l.join < 79 * mode.nsps() {
            return;
        }
        l.early_at = l.len;
        let utc = period as f64 * mode.period_s() as f64;
        let audio: Vec<f32> = (0..l.len).map(|i| if i < l.join { 0.0 } else { self.ring[(l.start + i) % RING] }).collect();
        let opts = Options { min_hz: 100.0, max_hz: AUDIO_TOP_HZ - mode.bandwidth() };
        let wav = (!early).then(|| self.settings.wav_dir.clone()).flatten();
        let job = (utc, audio, mode, opts, wav, l.offset, early);
        #[cfg(not(target_arch = "wasm32"))]
        {
            // A period takes up to a few hundred ms to decode: keep it off the DSP thread. The
            // thread ends when the channel is dropped (its queue closes).
            let done = self.done.0.clone();
            let work = self.work.get_or_insert_with(|| {
                let (tx, rx) = std::sync::mpsc::channel::<Period>();
                std::thread::spawn(move || {
                    let mut memories: [Memory; 5] = Default::default();
                    for job in rx {
                        if done.send(decode_period(&mut memories, job)).is_err() {
                            break;
                        }
                    }
                });
                tx
            });
            _ = work.send(job);
        }
        // No threads in the browser: decode inline, in the radio worker (or the page with `?noworker`).
        #[cfg(target_arch = "wasm32")]
        self.done.push(decode_period(&mut self.memories, job));
    }

    /// Spec 5.5: no decoding while we transmit and for 2 s after (Slow: 4 s), so the period that
    /// held our own signal is not decoded.
    fn paused(&self, mode: Submode) -> bool {
        let hold = if mode == Submode::Slow { 4.0 } else { 2.0 };
        self.settings.transmitting || self.tx_end.is_some_and(|t| (self.clock)() < t + hold)
    }

    fn take_done(&mut self) -> Vec<Batch> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.done.1.try_iter().collect();
        #[cfg(target_arch = "wasm32")]
        std::mem::take(&mut self.done)
    }

    fn emit(&mut self, (utc, mode, mut decoded, offset): Batch, out: &mut ChannelOutput) {
        decoded.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
        self.recent.retain(|(t, _)| utc - t < 120.0);
        let Some(k) = self.lanes.iter().position(|l| l.mode == mode) else { return };
        // An early decode and the final one of the same period find the same frames: report each once.
        let reported = &mut self.lanes[k].reported;
        reported.retain(|(t, _)| *t >= utc);
        decoded.retain(|d| !reported.iter().any(|(_, f)| *f == d.frame));
        reported.extend(decoded.iter().map(|d| (utc, d.frame.clone())));
        let mut messages = Vec::new();
        // Stale half-received messages: closed now, without a frame of their own.
        for m in self.lanes[k].reasm.expire(utc) {
            messages.push(event(&m, self.header(&m, mode), utc));
        }
        for d in &decoded {
            self.recent.push((utc, d.clone()));
            for m in self.lanes[k].reasm.push(&d.frame, d.freq_hz, utc) {
                messages.push(event(&m, self.header(&m, mode).or(Some(d)), utc));
            }
        }
        // The status first: a message that just completed is no longer "still arriving".
        let receiving: Vec<_> = self.lanes.iter().flat_map(|l| l.reasm.receiving()).collect();
        if receiving != self.receiving {
            let list: Vec<Value> = receiving.iter().map(|(from, to, f)| serde_json::json!({ "from": from, "to": to, "freq_hz": f })).collect();
            out.events.push(PluginEvent { source: 0, kind: "js8_status".into(), payload: serde_json::json!({ "receiving": list }) });
            self.receiving = receiving;
        }
        out.events.extend(messages);
        if !decoded.is_empty() {
            self.clock_drift(&decoded, offset, out);
        }
    }

    /// Spec 5.6: each decode's DT (with the `offset` its period was cut with) says how far the
    /// clock is off; keep the mean, and with `auto_clock` move the clock by it.
    fn clock_drift(&mut self, decoded: &[Decoded], offset: f64, out: &mut ChannelOutput) {
        for d in decoded {
            self.drift.push_back(d.dt_s - offset);
            if self.drift.len() > DRIFT_DECODES {
                self.drift.pop_front();
            }
        }
        let error = self.drift.iter().sum::<f64>() / self.drift.len() as f64;
        if self.settings.auto_clock && (error + self.offset_s).abs() >= AUTO_STEP_S {
            self.shift_clock(-error);
        }
        out.events.push(PluginEvent {
            source: 0,
            kind: "js8_clock".into(),
            payload: serde_json::json!({ "offset_s": self.offset_s, "drift_s": error + self.offset_s, "n": self.drift.len() }),
        });
    }

    /// Uses `offset` (s) from now on: the audio keeps its place, its UTC labels move.
    fn shift_clock(&mut self, offset: f64) {
        if let Some(a) = &mut self.anchor {
            a.0 += offset - self.offset_s;
        }
        self.offset_s = offset;
    }

    /// The directed (header) frame of a message (`js8-messaging.md` 1.3 gap 1).
    fn header(&self, m: &Message, mode: Submode) -> Option<&Decoded> {
        let h = m.head?;
        self.recent.iter().find(|(t, d)| *t == h.at_s && d.freq_hz == h.freq_hz && d.submode == mode).map(|(_, d)| d)
    }
}

fn lanes(s: &Settings) -> Vec<Lane> {
    if s.multi { Submode::ALL.into_iter().map(Lane::new).collect() } else { vec![Lane::new(s.submode)] }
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
        let start = (self.clock)() + self.offset_s - iq.len() as f64 / self.input_rate;
        let (t0, n) = *self.anchor.get_or_insert((start, 0));
        if (t0 + n as f64 / RATE - start).abs() > MAX_DRIFT_S {
            self.anchor = Some((start, 0));
            self.lanes.iter_mut().for_each(|l| l.period = None);
        }
        let audio = std::mem::take(&mut self.audio);
        let (t0, n0) = self.anchor.expect("anchored above");
        for s in &audio {
            self.level.0 += (*s as f64).powi(2);
            self.level.1 = self.level.1.max(s.abs());
            self.level.2 += 1;
        }
        if self.level.2 >= (RATE / 2.0) as usize {
            let (sq, peak, n) = std::mem::take(&mut self.level);
            let db = |p: f64| (10.0 * (p * 32_767f64.powi(2)).max(1.0).log10()).min(100.0);
            let payload = serde_json::json!({ "db": db(sq / n as f64), "peak_db": db((peak as f64).powi(2)) });
            out.events.push(PluginEvent { source: 0, kind: "js8_level".into(), payload });
        }
        let pos = self.pos;
        for (i, s) in audio.iter().enumerate() {
            self.ring[(pos + i) % RING] = *s;
        }
        self.pos = (pos + audio.len()) % RING;
        for k in 0..self.lanes.len() {
            let period_s = self.lanes[k].mode.period_s() as f64;
            for i in 0..audio.len() {
                let t = t0 + (n0 + i as u64) as f64 / RATE;
                let p = (t / period_s).floor() as i64;
                if self.lanes[k].period != Some(p) {
                    if let Some(prev) = self.lanes[k].period {
                        self.dispatch(k, prev, false);
                    }
                    let l = &mut self.lanes[k];
                    // Joining mid-period: what we missed counts as silence.
                    let join = ((t - p as f64 * period_s) * RATE).round() as usize;
                    (l.period, l.offset, l.start, l.len, l.join, l.early_at) = (Some(p), self.offset_s, (pos + i + RING - join) % RING, join, join, 0);
                }
                self.lanes[k].len += 1;
            }
            if self.early {
                let l = &self.lanes[k];
                let from = 79 * l.mode.nsps() - (EARLY_S * RATE) as usize;
                if let Some(p) = l.period
                    && l.len - l.join >= from
                    && l.len - l.early_at >= (EARLY_S * RATE) as usize
                    && l.len < (period_s * RATE) as usize - (EARLY_S * RATE / 2.0) as usize
                {
                    self.dispatch(k, p, true);
                }
            }
        }
        if let Some(a) = &mut self.anchor {
            a.1 += audio.len() as u64;
        }
        self.audio = audio;
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).expect("settings serialize")
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        let new = parse(v)?;
        if (new.submode, new.multi) != (self.settings.submode, self.settings.multi) {
            self.lanes = lanes(&new);
        }
        if new.clock_offset_s != self.settings.clock_offset_s {
            self.shift_clock(new.clock_offset_s);
        }
        if self.settings.transmitting && !new.transmitting {
            self.tx_end = Some((self.clock)());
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

    /// Complex baseband of signals `(frames, submode, f0)`, each frame in its own period at `f0` Hz
    /// above the centre, from `t_start` (UTC s) for `secs` seconds, with a little noise.
    fn iq(signals: &[(&[js8::Frame], Submode, f64)], rate: f64, t_start: f64, secs: f64) -> Vec<Complex32> {
        let mut x = 0x2545_f491u32;
        let mut phase = vec![0.0; signals.len()];
        (0..(secs * rate) as usize)
            .map(|i| {
                let t = t_start + i as f64 / rate;
                let mut c = Complex32::default();
                for (j, (frames, mode, f0)) in signals.iter().enumerate() {
                    let period = mode.period_s() as f64;
                    let first = (t_start / period).ceil() * period;
                    let ns = mode.nsps() as f64 * rate / RATE;
                    let k = ((t - first) / period).floor();
                    let into = t - first - k * period - mode.start_s();
                    let sym = (into * rate / ns).floor();
                    if k >= 0.0 && (k as usize) < frames.len() && (0.0..79.0).contains(&sym) {
                        let tone = frames[k as usize].tones(*mode)[sym as usize];
                        phase[j] = (phase[j] + TAU * (f0 + tone as f64 * mode.baud()) / rate) % TAU;
                        c += Complex32::from_polar(0.05, phase[j] as f32);
                    }
                }
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.05;
                c + Complex32::new(n, -n)
            })
            .collect()
    }

    /// Runs `input` through a channel whose clock follows the samples from `t_start`, then waits
    /// for the decoder thread. Returns the events.
    /// With `live` (6 s periods), each period's decodes are waited for before more audio comes, as on air.
    fn run_with(settings: Settings, input: &[Complex32], rate: f64, t_start: f64, want: usize, live: bool) -> Vec<PluginEvent> {
        let now = Arc::new(AtomicU64::new(t_start.to_bits()));
        let clock_now = now.clone();
        let mut ch = Js8::new(settings, rate, Box::new(move || f64::from_bits(clock_now.load(Ordering::Relaxed)))).unwrap();
        let mut out = ChannelOutput::default();
        let heard = |out: &ChannelOutput| out.events.iter().filter(|e| e.kind == "js8").count();
        let wait = |ch: &mut Js8, out: &mut ChannelOutput, n: usize| {
            // Up to 30 s: a debug build on a slow CI runner takes several seconds a period.
            for _ in 0..3000 {
                if heard(out) >= n {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
                ch.process(&[], out);
            }
        };
        for (i, block) in input.chunks(4_800).enumerate() {
            let t = t_start + ((i * 4_800 + block.len()) as f64 / rate);
            now.store(t.to_bits(), Ordering::Relaxed);
            ch.process(block, &mut out);
            // A second into each 6 s period the one before has been handed to the decoder.
            if live && t - t_start > 6.5 && (t - 1.0).rem_euclid(6.0) < block.len() as f64 / rate {
                let n = heard(&out) + 1;
                wait(&mut ch, &mut out, n);
            }
        }
        wait(&mut ch, &mut out, want);
        out.events
    }

    fn run(settings: Settings, input: &[Complex32], rate: f64, t_start: f64, want: usize) -> Vec<PluginEvent> {
        run_with(settings, input, rate, t_start, want, false)
    }

    #[test]
    fn decodes_a_two_frame_message_from_iq() {
        let mode = Submode::Turbo;
        let rate = 16_000.0;
        let frames = js8::build_frames("W9XYZ MSG HELLO THERE", "K1ABC", "FN42", None, mode);
        assert_eq!(frames.len(), 2);
        // Join 2.5 s into a period, so the first (partial) one is skipped and the next two hold the frames.
        let t_start = 1_700_000_100.0 - 2.5;
        let input = iq(&[(&frames, mode, 1_500.0)], rate, t_start, 2.5 + 2.0 * 6.0 + 0.5);
        let events = run(Settings { submode: mode, ..Default::default() }, &input, rate, t_start, 1);
        let out = ChannelOutput { events, ..Default::default() };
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

    /// A rig's audio output through a sound card (`soundiq://NAME?freq=DIAL`, Q = 0 on a mono
    /// input, Q = I on a stereo one) is a real signal: the decoder still hears it at its offset.
    #[test]
    fn decodes_a_rigs_audio_from_a_sound_card() {
        let mode = Submode::Turbo;
        let rate = 48_000.0;
        let frames = js8::build_frames("W9XYZ MSG HELLO THERE", "K1ABC", "FN42", None, mode);
        let t_start = 1_700_000_100.0 - 2.5;
        let analytic = iq(&[(&frames, mode, 1_500.0)], rate, t_start, 2.5 + 2.0 * 6.0 + 0.5);
        for q_is_i in [false, true] {
            let input: Vec<Complex32> = analytic.iter().map(|c| Complex32::new(c.re, if q_is_i { c.re } else { 0.0 })).collect();
            let events = run(Settings { submode: mode, ..Default::default() }, &input, rate, t_start, 1);
            let js8: Vec<_> = events.iter().filter(|e| e.kind == "js8").collect();
            assert_eq!(js8.len(), 1, "Q = I: {q_is_i}");
            assert_eq!(js8[0].payload["text"].as_str(), Some("HELLO THERE"));
            assert!((js8[0].payload["freq_hz"].as_f64().unwrap() - 1_500.0).abs() < 2.0);
        }
    }

    #[test]
    fn a_two_frame_message_round_trips_through_noise() {
        // The frame decoder is tested at low SNR per submode; this checks a whole multi-frame
        // message still reassembles once Gaussian noise well above the signal is added (TODO 5.1).
        let mode = Submode::Turbo;
        let rate = 16_000.0;
        let frames = js8::build_frames("W9XYZ MSG HELLO THERE", "K1ABC", "FN42", None, mode);
        assert_eq!(frames.len(), 2);
        let t_start = 1_700_000_100.0 - 2.5;
        let mut input = iq(&[(&frames, mode, 1_500.0)], rate, t_start, 2.5 + 2.0 * 6.0 + 0.5);
        // Deterministic complex Gaussian noise (Box–Muller), σ above the 0.05 signal amplitude.
        let mut x = 0x1234_5678u64;
        let mut g = move || {
            let mut uni = || {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 11) as f64 / (1u64 << 53) as f64
            };
            (-2.0 * uni().max(1e-300).ln()).sqrt() * (TAU * uni()).cos()
        };
        for c in &mut input {
            *c += Complex32::new((0.06 * g()) as f32, (0.06 * g()) as f32);
        }
        let events = run(Settings { submode: mode, ..Default::default() }, &input, rate, t_start, 1);
        let p = events
            .iter()
            .find(|e| e.kind == "js8" && e.payload["from"] == "K1ABC")
            .map(|e| e.payload.clone())
            .unwrap_or_else(|| panic!("message not decoded: {events:?}"));
        assert_eq!((p["to"].as_str(), p["cmd"].as_str(), p["text"].as_str()), (Some("W9XYZ"), Some("MSG"), Some("HELLO THERE")));
    }

    #[test]
    fn multi_decodes_two_speeds_at_once() {
        let rate = 16_000.0;
        let fast = js8::build_frames("W9XYZ SNR?", "K1ABC", "FN42", None, Submode::Fast);
        let turbo = js8::build_frames("K1ABC SNR?", "W9XYZ", "EM12", None, Submode::Turbo);
        // A minute boundary starts a period of every speed.
        let t_start = 1_700_000_040.0 - 0.5;
        let input = iq(&[(&fast, Submode::Fast, 1_000.0), (&turbo, Submode::Turbo, 2_000.0)], rate, t_start, 11.0);
        let got = |events: &[PluginEvent]| -> Vec<(String, String)> {
            events.iter().filter(|e| e.kind == "js8").map(|e| (e.payload["from"].as_str().unwrap_or("").into(), e.payload["submode"].as_str().unwrap_or("").into())).collect()
        };
        let both = run(Settings { multi: true, ..Default::default() }, &input, rate, t_start, 2);
        let mut heard = got(&both);
        heard.sort();
        assert_eq!(heard, [("K1ABC".into(), "Fast".into()), ("W9XYZ".into(), "JS8 40".into())], "{both:?}");
        // The clock is checked against every decode.
        let clock = both.iter().rfind(|e| e.kind == "js8_clock").expect("a js8_clock event");
        assert_eq!(clock.payload["n"].as_u64(), Some(2));
        assert!(clock.payload["drift_s"].as_f64().unwrap().abs() < 0.05, "{}", clock.payload);
        // One speed only: the other is not decoded.
        let one = run(Settings { submode: Submode::Fast, ..Default::default() }, &input, rate, t_start, 1);
        assert_eq!(got(&one), [("K1ABC".into(), "Fast".into())]);
    }

    #[test]
    fn a_clock_that_is_off_is_measured_and_corrected() {
        let rate = 16_000.0;
        let mode = Submode::Turbo;
        let frames = js8::build_frames("W9XYZ SNR?", "K1ABC", "FN42", None, mode);
        let many: Vec<js8::Frame> = std::iter::repeat_n(frames[0].clone(), 4).collect();
        let t_start = 1_700_000_040.0 - 0.5;
        let input = iq(&[(&many, mode, 1_500.0)], rate, t_start, 25.0);
        // Our clock runs 0.4 s ahead: the signals look late.
        let ahead = t_start + 0.4;
        let measure = run(Settings { submode: mode, ..Default::default() }, &input, rate, ahead, 4);
        let last = |ev: &[PluginEvent]| ev.iter().rfind(|e| e.kind == "js8_clock").map(|e| e.payload.clone()).expect("js8_clock");
        assert!((last(&measure)["drift_s"].as_f64().unwrap() - 0.4).abs() < 0.05, "{}", last(&measure));
        // A manual offset of -0.4 s puts it right.
        let fixed = run(Settings { submode: mode, clock_offset_s: -0.4, ..Default::default() }, &input, rate, ahead, 4);
        assert!(last(&fixed)["drift_s"].as_f64().unwrap().abs() < 0.05, "{}", last(&fixed));
        // Automatic: after the first decode the offset follows.
        let auto = run_with(Settings { submode: mode, auto_clock: true, ..Default::default() }, &input, rate, ahead, 4, true);
        assert!((last(&auto)["offset_s"].as_f64().unwrap() + 0.4).abs() < 0.05, "{}", last(&auto));
        let dts: Vec<f64> = auto.iter().filter(|e| e.kind == "js8").filter_map(|e| e.payload["dt"].as_f64()).collect();
        assert!(dts.len() >= 3 && dts.last().unwrap().abs() < 0.05, "{dts:?}");
    }

    #[test]
    fn decodes_early_before_the_period_ends_and_reports_once() {
        let rate = 16_000.0;
        let mode = Submode::Turbo;
        let frames = js8::build_frames("W9XYZ SNR?", "K1ABC", "FN42", None, mode);
        let t_start = 1_700_000_040.0 - 0.5;
        let input = iq(&[(&frames, mode, 1_500.0)], rate, t_start, 7.0);
        let now = Arc::new(AtomicU64::new(t_start.to_bits()));
        let clock_now = now.clone();
        let mut ch = Js8::new(Settings { submode: mode, ..Default::default() }, rate, Box::new(move || f64::from_bits(clock_now.load(Ordering::Relaxed)))).unwrap();
        let mut out = ChannelOutput::default();
        let feed = |ch: &mut Js8, out: &mut ChannelOutput, from: f64, to: f64| {
            let (a, b) = (((from - t_start) * rate) as usize, ((to - t_start) * rate) as usize);
            for (i, block) in input[a..b].chunks(1_600).enumerate() {
                now.store((from + ((i * 1_600 + block.len()) as f64 / rate)).to_bits(), Ordering::Relaxed);
                ch.process(block, out);
            }
            for _ in 0..300 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                ch.process(&[], out);
            }
        };
        let heard = |out: &ChannelOutput| out.events.iter().filter(|e| e.kind == "js8").count();
        // 4.5 s into the 6 s period: the transmission (0.1 to 4.05 s) is in, the period is not over.
        feed(&mut ch, &mut out, t_start, t_start + 0.5 + 4.5);
        assert_eq!(heard(&out), 1, "{:?}", out.events);
        // The period ends and is decoded again: nothing new.
        feed(&mut ch, &mut out, t_start + 5.0, t_start + 7.0);
        assert_eq!(heard(&out), 1, "{:?}", out.events);
        assert_eq!(out.events.iter().filter(|e| e.kind == "js8_clock").count(), 1);
        // The input meter: twice a second; the test signal sits near -29 dBFS (~61 dB on the meter).
        let levels: Vec<f64> = out.events.iter().filter(|e| e.kind == "js8_level").filter_map(|e| e.payload["db"].as_f64()).collect();
        assert!(levels.len() >= 12 && levels.iter().all(|db| (40.0..80.0).contains(db)), "{levels:?}");
    }

    /// Spec 5.5: a period during which we transmitted, and the 2 s after, are not decoded; the next is.
    #[test]
    fn pauses_while_transmitting_and_two_seconds_after() {
        let rate = 16_000.0;
        let mode = Submode::Turbo;
        let frames = js8::build_frames("W9XYZ SNR?", "K1ABC", "FN42", None, mode);
        let two: Vec<js8::Frame> = vec![frames[0].clone(), frames[0].clone()];
        let t_start = 1_700_000_040.0 - 0.5;
        let input = iq(&[(&two, mode, 1_500.0)], rate, t_start, 13.0);
        let now = Arc::new(AtomicU64::new(t_start.to_bits()));
        let clock_now = now.clone();
        let mut ch = Js8::new(Settings { submode: mode, ..Default::default() }, rate, Box::new(move || f64::from_bits(clock_now.load(Ordering::Relaxed)))).unwrap();
        let mut out = ChannelOutput::default();
        let set = |ch: &mut Js8, on: bool| ch.set_settings(serde_json::json!({ "submode": mode, "transmitting": on })).unwrap();
        let feed = |ch: &mut Js8, out: &mut ChannelOutput, from: f64, to: f64| {
            let (a, b) = (((from - t_start) * rate) as usize, ((to - t_start) * rate) as usize);
            for (i, block) in input[a..b].chunks(1_600).enumerate() {
                now.store((from + ((i * 1_600 + block.len()) as f64 / rate)).to_bits(), Ordering::Relaxed);
                ch.process(block, out);
            }
            for _ in 0..300 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                ch.process(&[], out);
            }
        };
        let heard = |out: &ChannelOutput| out.events.iter().filter(|e| e.kind == "js8").count();
        // Keyed through the first period (0.5 to 4.5 s into it), released 4.5 s in: its early decodes
        // were skipped and its final one at 6 s falls inside the 2 s hold.
        set(&mut ch, true);
        feed(&mut ch, &mut out, t_start, t_start + 5.0);
        set(&mut ch, false);
        feed(&mut ch, &mut out, t_start + 5.0, t_start + 7.0);
        assert_eq!(heard(&out), 0, "{:?}", out.events);
        // The next period decodes as usual.
        feed(&mut ch, &mut out, t_start + 7.0, t_start + 13.0);
        assert_eq!(heard(&out), 1, "{:?}", out.events);
        // Never saved with the settings.
        assert!(ch.settings().get("transmitting").is_none());
    }

    #[test]
    fn saves_periods_as_wav() {
        let dir = std::env::temp_dir().join(format!("rustsdr-js8-wav-{}", std::process::id()));
        let path = save_wav(&dir, 1_700_000_040.0, Submode::Turbo, &[0.0, 0.5, -1.0]).unwrap();
        assert_eq!(path.file_name().unwrap(), "js8-JS840-20231114-221400.wav");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!((&bytes[..4], &bytes[8..12], bytes.len()), (&b"RIFF"[..], &b"WAVE"[..], 44 + 6));
        assert_eq!(i16::from_le_bytes([bytes[48], bytes[49]]), -30_000);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(utc_stamp(0.0), "19700101-000000");
        assert_eq!(utc_stamp(951_825_600.0), "20000229-120000");
    }
}
