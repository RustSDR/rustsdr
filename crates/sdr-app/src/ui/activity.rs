//! The band monitor's (Survey tab) signal log and frequency × time strip. A range wider than the radio sees at
//! once is swept: the sweep borrows the radio from the engine, so the spectrum and receivers pause
//! while it runs. A narrower one is watched live: the log and strip come from the live spectrum. The drone-links mode adds band presets and labels each new
//! signal from a short IQ snippet (`sdr_session::classify`). A swept band can also keep a short IQ
//! snippet of each new signal, and hunt conversations (`sdr_session::hunt`): stop sweeping, listen
//! to each new burst while the receiver's squelch is open, then sweep on. Receive only.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use crate::engine::RadioJob;
use crate::ui::filters::{log_continuous, near, toggle as toggle_pin};
use crate::ui::watch::{Heat, Ranges, Sweep, measure_sweep};
use crate::ui::spectrum::Waterfall;
use super::rings::{Dot, DotState, rings};
use eframe::egui::{self, Pos2, Rect, RichText, Vec2};
use sdr_session::relate::{Related, relate, summary};
use sdr_core::Device;
use sdr_session::activity::{Signal, Tracker, drone_band_warning, drone_bands, noise_floor};
use sdr_session::classify::{Links, capture};
use sdr_session::hunt::Hunter;
use sdr_session::sweep::{Integration, Row, SweepConfig, Sweeper, tuning_step};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use web_time::{Duration, Instant};

const STRIP_ROWS: f32 = 120.0;
/// The signal log keeps this many ended signals, the newest.
const LOG_MAX: usize = 5000;
/// What the Monitor log's fold was worked out from: log length and newest end, live signals,
/// radio centre, channel step.
type FoldFrom = (usize, u64, usize, u64, u64);

/// Ended signals go to the log, which drops its oldest beyond `LOG_MAX` (overnight it would only grow).
fn log_ended(log: &mut Vec<Signal>, ended: impl IntoIterator<Item = Signal>) {
    log.extend(ended);
    log.drain(..log.len().saturating_sub(LOG_MAX));
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Msg {
    /// Since the last update: signals that ended, those going on, and each bin's highest level.
    Update {
        ended: Vec<Signal>,
        active: Vec<Signal>,
        levels: Vec<f32>,
        /// Each sweep's watch-list and heatmap measurements.
        sweeps: Vec<Sweep>,
        /// The band as it stands: the last whole sweep with the hops done since laid over it,
        /// for the spectrum line between sweeps (empty: nothing new); and seconds per sweep.
        live: Vec<f32>,
        sweep_s: f32,
        /// IQ snippets of signals new in these sweeps.
        snippets: Vec<Snippet>,
    },
    /// The sweep stopped (and why, if it failed); the radio has gone back to the engine.
    Done(Option<String>),
}

/// IQ snippets kept (the newest), each about this many seconds, and taken per sweep at most.
const SNIPPETS: usize = 10;
const SNIPPET_S: f64 = 0.1;
const SNIPPETS_PER_SWEEP: usize = 2;
/// Hunter: seconds to stay after the squelch closes, and open this long is a constant carrier.
const HANG_S: f64 = 3.0;
const CARRIER_S: f64 = 30.0;

/// The conversation hunter's lockouts (Hz), kept between runs in the settings folder.
const LOCKOUTS: &str = "hunter-lockouts.json";

fn load_lockouts(store: &crate::platform::Store) -> Vec<f64> {
    store.read(LOCKOUTS).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_lockouts(store: &crate::platform::Store, hz: &[f64]) -> Result<(), String> {
    store.write(LOCKOUTS, &serde_json::to_string(hz).map_err(|e| e.to_string())?, false)
}

/// A receiver hears something: its squelch is open, or with none set its level is 10 dB over its floor.
fn hearing(c: &crate::app::ChannelView) -> bool {
    if c.settings.squelch_db.is_some() { c.squelch_open } else { c.level_db > c.floor_db.unwrap_or(c.level_db) + 10.0 }
}

/// A hunter with the lockouts of earlier runs.
fn new_hunter() -> Hunter {
    let mut h = Hunter::new(HANG_S, CARRIER_S, 6.25e3);
    h.lockouts = load_lockouts(&crate::platform::Store::user());
    h
}

/// A short IQ recording taken at a new signal's centre, at the radio's rate.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Snippet {
    t: f64,
    hz: f64,
    rate: f64,
    iq: Vec<sdr_core::Complex32>,
}

/// Sound from IQ centred on a signal at `rate`: boxcar-averaged down to the audio rate (the
/// channel filter), then the AM envelope or the FM discriminator, scaled to a peak of 0.9.
// shortcut: SSB and CW snippets are played as AM envelopes and wide FM is squeezed into 48 kHz; use the radio plugin's demodulators if snippets need to sound right.
pub(crate) fn clip_audio(iq: &[sdr_core::Complex32], rate: f64, am: bool) -> Vec<f32> {
    let k = (rate / sdr_ch_radio::AUDIO_RATE).round().max(1.0) as usize;
    let z: Vec<sdr_core::Complex32> = iq.chunks_exact(k).map(|c| c.iter().sum::<sdr_core::Complex32>() / k as f32).collect();
    let mut out: Vec<f32> = if am {
        let env: Vec<f32> = z.iter().map(|c| c.norm()).collect();
        let mean = env.iter().sum::<f32>() / env.len().max(1) as f32;
        env.iter().map(|e| e - mean).collect()
    } else {
        z.windows(2).map(|w| (w[1] * w[0].conj()).arg() / std::f32::consts::PI).collect()
    };
    let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
    if peak > 0.0 {
        out.iter_mut().for_each(|v| *v *= 0.9 / peak);
    }
    out
}

/// Whether the service at `hz` is listened to in an amplitude mode (AM, SSB, CW), and the receiver
/// setting for it (most specific service first; nothing for a class that can be anywhere).
pub(crate) fn listen_at(hz: f64) -> Option<&'static sdr_catalog::Listen> {
    sdr_catalog::services_at(sdr_catalog::services(), hz).into_iter().find(|s| !s.generic()).map(|s| &s.listen)
}

impl Snippet {
    /// The snippet as sound, demodulated as the service there is listened to (FM when unknown).
    fn audio(&self) -> Vec<f32> {
        let am = listen_at(self.hz).is_some_and(|l| !matches!(l.mode.as_str(), "Nfm" | "Wfm"));
        clip_audio(&self.iq, self.rate, am)
    }

    /// A 16-bit stereo WAV (I left, Q right), as the IQ recorder writes.
    fn wav(&self) -> Vec<u8> {
        let spec = hound::WavSpec { channels: 2, sample_rate: self.rate.round() as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut out = std::io::Cursor::new(Vec::new());
        if let Ok(mut w) = hound::WavWriter::new(&mut out, spec) {
            let q = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0) as i16;
            for c in &self.iq {
                _ = w.write_sample(q(c.re)).and_then(|_| w.write_sample(q(c.im)));
            }
            _ = w.finalize();
        }
        out.into_inner()
    }
}

#[derive(Default)]
pub(crate) struct Activity {
    /// The watched range, Hz (set by the Monitor when it starts).
    pub(crate) lo: f64,
    pub(crate) hi: f64,
    /// Live watching: the signal tracker, when the strip last got a row, and the overnight
    /// watch's heatmap columns and ranges.
    live: Option<Tracker>,
    strip_at: f64,
    live_watch: (Vec<(f64, f64)>, Option<Ranges>),
    /// A sweep asked for while the previous one was still handing the radio back.
    pub(crate) restart: bool,
    /// Seconds one sweep of the band takes (0 = not measured yet).
    pub(crate) sweep_s: f32,
    /// Drone-links mode, and its band preset (index into `drone_bands()`).
    pub(crate) links: bool,
    band: usize,
    /// Dwell mode: ms to stay on each new narrow signal (0 = off).
    dwell_ms: f64,
    /// Keep an IQ snippet of each new signal (swept only), and the newest ones.
    snip: bool,
    snippets: VecDeque<Snippet>,
    /// Conversation hunter (swept only): on while `Some`; when it tuned to the signal it listens to.
    pub(crate) hunt: Option<Hunter>,
    hunt_tuned: f64,
    /// The hunter's second radio: the device id of another source tab that listens while this one
    /// keeps sweeping; the frequency it is to tune to next, and whether its squelch is open (set
    /// each frame by [`App::hunt_relay`]; `None`: that tab is gone).
    pub(crate) hunt_with: Option<String>,
    relay_tune: Option<f64>,
    relay_open: Option<bool>,
    run: Option<(Arc<AtomicBool>, Receiver<Msg>)>,
    pub(crate) active: Vec<Signal>,
    /// Ended signals, oldest first.
    pub(crate) log: Vec<Signal>,
    /// The Monitor range the log belongs to, Hz: a new range starts it again.
    pub(crate) log_range: Option<(f64, f64)>,
    strip: Waterfall,
    /// Tune here once the radio is back.
    tune: Option<f64>,
    error: Option<String>,
    pub(crate) heat: Heat,
    /// The log newest first (else by frequency), sorted by `sort` (0 most heard, 1 strongest,
    /// 2 most recent, 3 busiest: most airtime), as rings instead of rows; and the channels showing their related signals.
    newest: bool,
    sort: u8,
    rings: bool,
    open: BTreeSet<i64>,
    /// Filters on the log by channel (strongest at least, continuous or bursty, only channels
    /// first heard after a time, known ones shown anyway).
    filters: crate::ui::filters::Filters,
    /// The log by channel and how the channels relate, when that was worked out and from what
    /// (twice a second at most, and only when the log, the live signals or the tuning changed).
    fold: Option<(f64, Vec<Heard>, Related)>,
    fold_from: Option<FoldFrom>,
    /// Seconds the timeline shows, up to now (0: the default).
    timeline_s: f64,
}

/// One channel of the signal log: the signals heard on it, folded.
struct Heard {
    key: i64,
    /// The strongest signal's centre and edges.
    hz: f64,
    lo: f64,
    hi: f64,
    times: u32,
    airtime: f64,
    peak_db: f32,
    /// When the channel was first heard.
    first_s: f64,
    /// The latest signal's strength and end, whether one is going on, and its label.
    last_db: f32,
    last_s: f64,
    now: bool,
    hint: Option<String>,
    /// The latest signal is 6 dB or more stronger than the weakest one in the minute before it.
    rising: bool,
}

/// The log (and the signals going on, `true`) by channel: `step` Hz wide from `origin`.
fn by_channel<'a>(sigs: impl Iterator<Item = (&'a Signal, bool)>, origin: f64, step: f64) -> Vec<Heard> {
    let mut m: BTreeMap<i64, Heard> = BTreeMap::new();
    let mut levels: BTreeMap<i64, Vec<(f64, f32)>> = BTreeMap::new();
    for (s, now) in sigs {
        let key = ((s.center_hz() - origin) / step).floor() as i64;
        levels.entry(key).or_default().push((s.last_s, s.peak_db));
        let h = m.entry(key).or_insert(Heard { key, hz: 0.0, lo: 0.0, hi: 0.0, times: 0, airtime: 0.0, peak_db: f32::MIN, first_s: f64::MAX, last_db: 0.0, last_s: f64::MIN, now: false, hint: None, rising: false });
        (h.times, h.airtime, h.now, h.first_s) = (h.times + 1, h.airtime + s.duration_s(), h.now || now, h.first_s.min(s.start_s));
        if s.peak_db > h.peak_db {
            (h.peak_db, h.hz, h.lo, h.hi) = (s.peak_db, s.center_hz(), s.lo_hz, s.hi_hz);
        }
        if s.last_s >= h.last_s {
            (h.last_s, h.last_db) = (s.last_s, s.peak_db);
            h.hint = s.hint.as_ref().map(|x| x.text()).or(h.hint.take());
        }
    }
    for h in m.values_mut() {
        let before = levels[&h.key].iter().filter(|(t, _)| *t < h.last_s && h.last_s - t <= 60.0).map(|l| l.1).reduce(f32::min);
        h.rising = before.is_some_and(|l| h.last_db - l >= 6.0);
    }
    m.into_values().collect()
}

/// Sweeps until `stop`, sending an update at most every 250 ms (the demo radio sweeps far faster).
/// The engine steps it with the radio (see [`RadioJob`]).
struct Job {
    range: (f64, f64),
    links: bool,
    dwell_s: f64,
    snip: bool,
    heat: Vec<(f64, f64)>,
    watch: Ranges,
    stop: Arc<AtomicBool>,
    tx: Sender<Msg>,
    ctx: egui::Context,
    /// Set up on the first step, which has the radio.
    run: Option<Run>,
    done: bool,
}

struct Run {
    /// Where the radio was tuned: it goes back there.
    tuned: f64,
    sweeper: Sweeper,
    tracker: Tracker,
    labeller: Links,
    ended: Vec<Signal>,
    levels: Vec<f32>,
    sweeps: Vec<Sweep>,
    snippets: Vec<Snippet>,
    sent: Instant,
    /// The last whole sweep, when it ended, and how long it took.
    last: Vec<f32>,
    last_at: Instant,
    sweep_s: f32,
}

impl Job {
    /// One step of the sweep; true once stopped.
    fn step(&mut self, dev: &mut dyn Device, budget: usize) -> sdr_core::Result<bool> {
        if self.stop.load(Ordering::Relaxed) {
            return Ok(true);
        }
        let run = match &mut self.run {
            Some(r) => r,
            None => {
                let mut cfg = SweepConfig::new(self.range.0, self.range.1, 512);
                cfg.integration = Integration::Spectra(100);
                let mut tracker = Tracker::new(10.0, 3.0);
                tracker.sweep_floor = self.links;
                let mut labeller = Links::new();
                labeller.dwell_s = self.dwell_s;
                let sweeper = Sweeper::new(cfg, dev.sample_rate())?;
                self.run.insert(Run { tuned: dev.frequency(), sweeper, tracker, labeller, ended: Vec::new(), levels: Vec::new(), sweeps: Vec::new(), snippets: Vec::new(), sent: Instant::now(), last: Vec::new(), last_at: Instant::now(), sweep_s: 0.0 })
            }
        };
        let done = run.sweeper.poll(dev, budget)?;
        if let Some(rows) = done {
            run.sweep(dev, rows, (&self.heat, &self.watch, self.links, self.snip));
        }
        if run.sent.elapsed() >= Duration::from_millis(100) {
            // Each hop shows as soon as it is measured, not only once the whole band is swept.
            let mut live = Vec::new();
            let fresh: Vec<f32> = run.sweeper.rows_so_far().iter().flat_map(|r| r.values.iter().copied()).collect();
            if !fresh.is_empty() && fresh.len() <= run.last.len() {
                live = run.last.clone();
                live[..fresh.len()].copy_from_slice(&fresh);
            }
            let msg = Msg::Update {
                ended: std::mem::take(&mut run.ended),
                active: run.tracker.active().to_vec(),
                levels: std::mem::take(&mut run.levels),
                sweeps: std::mem::take(&mut run.sweeps),
                live,
                sweep_s: run.sweep_s,
                snippets: std::mem::take(&mut run.snippets),
            };
            if self.tx.send(msg).is_err() {
                return Ok(true);
            }
            self.ctx.request_repaint();
            run.sent = Instant::now();
        }
        Ok(false)
    }
}

impl Run {
    /// A whole sweep is in: signals, measurements and the band's levels.
    fn sweep(&mut self, dev: &mut dyn Device, rows: Vec<Row>, (heat, watch, links, snip): (&[(f64, f64)], &Ranges, bool, bool)) {
        let run = self;
        let t = unix_now();
        // Each hop's noise floor once, for the tracker, the watch ranges and the heat map.
        let floors = sdr_session::activity::floors(&rows);
        run.ended.extend(run.tracker.update_floored(&rows, &floors, t));
        run.sweeps.push(measure_sweep(&rows, &floors, t, heat, watch));
        label_ism(dev, run.tracker.active_mut(), t);
        if links {
            // A browser radio may have no samples waiting for a snippet: that signal stays
            // unlabelled. A radio that is really gone fails the next sweep.
            _ = run.labeller.label(dev, &mut run.tracker, t);
        }
        if snip {
            let rate = dev.sample_rate();
            let n = ((rate * SNIPPET_S) as usize).clamp(1 << 14, 1 << 18);
            let new: Vec<f64> = run.tracker.active().iter().filter(|s| s.start_s == t).map(|s| s.center_hz()).take(SNIPPETS_PER_SWEEP).collect();
            for hz in new {
                // A browser radio with no samples waiting gives none: that signal has no snippet.
                if let Ok(iq) = capture(dev, hz, n) {
                    run.snippets.push(Snippet { t, hz, rate, iq });
                }
            }
        }
        let now = rows.iter().flat_map(|r| r.values.iter().copied());
        if run.levels.is_empty() {
            run.levels = now.collect();
        } else {
            run.levels.iter_mut().zip(now).for_each(|(l, v)| *l = l.max(v));
        }
        run.last = rows.iter().flat_map(|r| r.values.iter().copied()).collect();
        run.sweep_s = run.last_at.elapsed().as_secs_f32();
        run.last_at = Instant::now();
    }
}

/// Names each new signal on the 315/433/868 MHz bands from a 0.25 s capture at its centre (a whole repeat of a remote's frame), when the
/// 433/868 MHz identifier knows its pulses (a protocol's name only, never its code). Three a sweep
/// at most; the rest stay for the drone-links classifier.
fn label_ism(dev: &mut dyn Device, signals: &mut [Signal], t: f64) {
    let rate = dev.sample_rate();
    let new = signals.iter_mut().filter(|s| s.start_s == t && s.hint.is_none() && crate::ui::iqview::in_ism_band(s.center_hz()));
    for s in new.take(3) {
        // A browser radio may have no samples waiting: that signal stays unlabelled.
        let Ok(iq) = capture(dev, s.center_hz(), ((rate * 0.25) as usize).clamp(1 << 14, 1 << 20)) else { continue };
        // Down to 250 kS/s or so: pulses of a few hundred µs, without the rest of the span's noise.
        let factor = ((rate / 250e3) as usize).max(1);
        let mut narrow = Vec::with_capacity(iq.len() / factor + 1);
        sdr_dsp::Decimator::new(factor).process(&iq, &mut narrow);
        if let Some((name, confidence)) = crate::ui::iqview::ism_name_iq(&narrow, rate / factor as f64) {
            s.hint = Some(sdr_session::classify::Hint { label: sdr_session::classify::Label::Ism, confidence, dwell: None, name: Some(name) });
        }
    }
}

impl RadioJob for Job {
    fn poll(&mut self, dev: &mut dyn Device, budget: usize) -> bool {
        let err = match self.step(dev, budget) {
            Ok(false) => return false,
            Ok(true) => None,
            Err(e) => Some(e.to_string()),
        };
        if let Some(mut run) = self.run.take() {
            run.ended.extend(run.tracker.finish());
            _ = self.tx.send(Msg::Update { ended: run.ended, active: Vec::new(), levels: Vec::new(), sweeps: run.sweeps, live: Vec::new(), sweep_s: run.sweep_s, snippets: run.snippets });
            _ = dev.set_frequency(run.tuned);
        }
        _ = self.tx.send(Msg::Done(err));
        self.ctx.request_repaint();
        self.done = true;
        true
    }
}

impl Drop for Job {
    /// Dropped by the engine before it finished: there was no radio, or it was closed.
    fn drop(&mut self) {
        if !self.done {
            _ = self.tx.send(Msg::Done(Some("No radio is open.".into())));
            self.ctx.request_repaint();
        }
    }
}

/// The monitor's sweep, as the engine (or the browser's radio worker) builds it: the range, the
/// drone-links mode and its dwell, IQ snippets, the heatmap's columns and the watch list.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct MonitorSpec {
    range: (f64, f64),
    links: bool,
    dwell_s: f64,
    snip: bool,
    heat: Vec<(f64, f64)>,
    #[serde(with = "crate::engine::shared")]
    watch: Ranges,
}

impl PartialEq for MonitorSpec {
    fn eq(&self, o: &Self) -> bool {
        let list = |r: &Ranges| r.lock().unwrap().clone();
        (self.range, self.links, self.dwell_s, self.snip, &self.heat) == (o.range, o.links, o.dwell_s, o.snip, &o.heat) && list(&self.watch) == list(&o.watch)
    }
}

impl crate::engine::Spec for MonitorSpec {
    type Msg = Msg;
    fn wire(self) -> crate::engine::JobSpec {
        crate::engine::JobSpec::Monitor(self)
    }
    fn failed(why: String) -> Msg {
        Msg::Done(Some(why))
    }
    fn job(self, ctx: egui::Context, stop: Arc<AtomicBool>) -> (Receiver<Msg>, Box<dyn RadioJob>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let s = self;
        (rx, Box::new(Job { range: s.range, links: s.links, dwell_s: s.dwell_s, snip: s.snip, heat: s.heat, watch: s.watch, stop, tx, ctx, run: None, done: false }))
    }
    fn live(&self) -> Option<Ranges> {
        Some(self.watch.clone())
    }
}

/// "12:34:56" UTC.
fn clock(t: f64) -> String {
    let s = t as i64;
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

/// A 16-bit mono WAV at the audio rate.
fn mono_wav(audio: &[f32]) -> Vec<u8> {
    let spec = hound::WavSpec { channels: 1, sample_rate: sdr_ch_radio::AUDIO_RATE as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut out = std::io::Cursor::new(Vec::new());
    if let Ok(mut w) = hound::WavWriter::new(&mut out, spec) {
        for &v in audio {
            _ = w.write_sample((v.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
        _ = w.finalize();
    }
    out.into_inner()
}

/// Shortest and longest time the timeline shows, s.
const TIMELINE_MIN_S: f64 = 10.0;
const TIMELINE_MAX_S: f64 = 86_400.0;

/// Where each signal sits on the timeline, as fractions of its width (time, ending `now`, `span_s`
/// long) and height (frequency, `lo` at the bottom to `hi`): (index, x0, x1, y0, y1). Time is in
/// whole seconds, so a burst shorter than a second is a second wide.
pub(crate) fn timeline_boxes(sigs: &[&Signal], now: f64, span_s: f64, (lo, hi): (f64, f64)) -> Vec<(usize, f32, f32, f32, f32)> {
    let start = now - span_s;
    let x = |t: f64| ((t - start) / span_s).clamp(0.0, 1.0) as f32;
    let y = |hz: f64| (1.0 - (hz - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
    sigs.iter()
        .enumerate()
        .filter(|(_, s)| s.last_s.ceil() >= start && hi > lo && s.hi_hz >= lo && s.lo_hz <= hi)
        .map(|(i, s)| (i, x(s.start_s.floor()), x(s.last_s.floor() + 1.0), y(s.hi_hz), y(s.lo_hz)))
        .collect()
}

impl App {
    /// Click-to-listen: the selected receiver takes the mode and filter of the band at `hz`.
    fn listen_mode_for(&mut self, hz: f64) {
        let Some(l) = listen_at(hz) else { return };
        let Ok(mode) = serde_json::from_value::<sdr_ch_radio::Mode>(serde_json::Value::String(l.mode.clone())) else { return };
        if let Some(c) = self.selected_channel()
            && (c.settings.mode, c.settings.bandwidth_hz) != (mode, l.bandwidth_hz)
        {
            let (id, mut s) = (c.id, c.settings.clone());
            (s.mode, s.bandwidth_hz) = (mode, l.bandwidth_hz);
            self.send_settings(id, s);
        }
    }

    /// The signal log on a time line: frequency up, time across to now, each signal a box at least
    /// a second wide. Scroll to zoom from 10 s to a day; click a box to listen there.
    fn activity_timeline(&mut self, ui: &mut egui::Ui) {
        let a = &mut self.rig.activity;
        if a.log.is_empty() && a.active.is_empty() {
            return;
        }
        if a.timeline_s <= 0.0 {
            a.timeline_s = 600.0;
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 90.0), egui::Sense::click());
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            a.timeline_s = (a.timeline_s * (-scroll as f64 / 200.0).exp()).clamp(TIMELINE_MIN_S, TIMELINE_MAX_S);
        }
        let span = a.timeline_s;
        let now = unix_now();
        let sigs: Vec<&Signal> = a.log.iter().chain(&a.active).collect();
        let boxes = timeline_boxes(&sigs, now, span, (a.lo, a.hi));
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, theme::BG);
        let at = |f: (f32, f32)| Pos2::new(rect.left() + f.0 * rect.width(), rect.top() + f.1 * rect.height());
        let mut hit = None;
        for &(i, x0, x1, y0, y1) in &boxes {
            let r = Rect::from_min_max(at((x0, y0)), at((x1, y1))).expand2(Vec2::new(0.0, 1.0));
            let r = Rect::from_min_max(r.min, r.max.max(r.min + Vec2::splat(1.5)));
            p.rect_filled(r, 0.0, theme::ACCENT.gamma_multiply(0.8));
            if resp.hover_pos().is_some_and(|h| r.expand(2.0).contains(h)) {
                hit = Some(i);
            }
        }
        let label = |s: f64| if s >= 3600.0 { format!("{:.0} h", s / 3600.0) } else if s >= 60.0 { format!("{:.0} min", s / 60.0) } else { format!("{s:.0} s") };
        p.text(rect.left_bottom() + Vec2::new(4.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("−{}", label(span)), egui::FontId::proportional(10.0), *theme::TEXT_DIM);
        p.text(rect.right_bottom() + Vec2::new(-4.0, -2.0), egui::Align2::RIGHT_BOTTOM, "now", egui::FontId::proportional(10.0), *theme::TEXT_DIM);
        let resp = resp.on_hover_text(match hit.map(|i| sigs[i]) {
            Some(s) => format!("{} UTC  {:.6} MHz  {:.1} s  {:.1} dB · click to listen", clock(s.start_s), s.center_hz() / 1e6, s.duration_s(), s.peak_db),
            None => format!("The last {} of the log: frequency up, time across. Scroll to zoom in to seconds or out to a day; click a signal to listen there.", label(span)),
        });
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Signal timeline"));
        let tune = hit.filter(|_| resp.clicked()).map(|i| sigs[i].center_hz());
        self.log_click(tune, None);
    }

    pub(crate) fn start_activity(&mut self) {
        let a = &mut self.rig.activity;
        let (from, to) = (a.lo, a.hi);
        let links = (a.links, a.dwell_ms / 1e3, a.snip);
        a.heat = Heat::new(from, to);
        let heat = a.heat.cols().to_vec();
        self.watch_sync();
        let watch = self.watch.ranges.clone();
        let spec = MonitorSpec { range: (from, to), links: links.0, dwell_s: links.1, snip: links.2, heat, watch };
        let (stop, rx) = self.rig.engine.start(&self.ctx, spec);
        let a = &mut self.rig.activity;
        (a.run, a.error, a.active) = (Some((stop, rx)), None, Vec::new());
        a.strip.clear();
    }

    /// A sweep is running (or still handing the radio back).
    pub(crate) fn activity_running(&self) -> bool {
        self.rig.activity.run.is_some()
    }

    pub(crate) fn stop_activity(&mut self) {
        if let Some((stop, _)) = &self.rig.activity.run {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Polls the sweep every frame (also while the Monitor tab is in the background, so the radio
    /// comes back); the Monitor tab shows the results.
    pub(crate) fn activity_frame(&mut self) {
        let (mut done, mut sweeps, mut swept, mut live) = (None, Vec::new(), None, None);
        let a = &mut self.rig.activity;
        if let Some((_, rx)) = &a.run {
            loop {
                let msg = match rx.try_recv() {
                    Ok(m) => m,
                    // The engine has the job until it sends Done: gone without it means a panic (the engine reported it).
                    Err(TryRecvError::Disconnected) => Msg::Done(Some("The sweep stopped.".into())),
                    Err(TryRecvError::Empty) => break,
                };
                match msg {
                    Msg::Update {
                        ended,
                        active,
                        levels,
                        sweeps: s,
                        live: l,
                        sweep_s,
                        snippets,
                    } => {
                        a.snippets.extend(snippets);
                        a.snippets.drain(..a.snippets.len().saturating_sub(SNIPPETS));
                        sweeps.extend(s);
                        a.sweep_s = sweep_s;
                        if !l.is_empty() {
                            live = Some(l);
                        }
                        log_ended(&mut a.log, ended);
                        a.active = active;
                        if !levels.is_empty() {
                            let floor = noise_floor(&levels);
                            a.strip.push_row(&levels, (floor, floor + 30.0), 1024);
                            swept = Some(levels);
                        }
                    }
                    Msg::Done(err) => {
                        done = Some(err);
                        break;
                    }
                }
            }
        }
        self.watch_record(sweeps);
        // Each sweep also feeds the Monitor's channel bars and getting-closer alert.
        let whole = swept.is_some();
        if let Some(levels) = swept {
            let (lo, hi) = (self.rig.activity.lo, self.rig.activity.hi);
            self.sweep_feed((lo + hi) / 2.0, hi - lo, &levels);
            if self.monitor_sweeping() && !self.rig.paused {
                if self.rig.sweep_view.is_none() {
                    (self.rig.view.center, self.rig.view.span) = (0.0, hi - lo);
                }
                self.rig.sweep_view = Some(((lo + hi) / 2.0, hi - lo));
                if self.rig.auto_range {
                    self.update_auto_range(&levels);
                }
                let side = self.ctx.input(|i| i.max_texture_side);
                self.rig.waterfall.push_row(&levels, self.rig.db_range, side);
                self.rig.waterfall.stamp((lo + hi) / 2.0, hi - lo);
                self.rig.spectrum = levels;
            }
        }
        // Between whole sweeps the spectrum line follows each hop as it is measured.
        if let Some(l) = live.filter(|_| !whole && self.monitor_sweeping() && !self.rig.paused && self.rig.sweep_view.is_some()) {
            self.rig.spectrum = l;
        }
        if let Some(err) = done {
            if self.rig.sweep_view.take().is_some() {
                (self.rig.view.center, self.rig.view.span) = (0.0, self.rig.rate);
            }
            let a = &mut self.rig.activity;
            (a.run, a.error) = (None, err);
            let again = std::mem::take(&mut a.restart);
            if self.monitor_sweeping() {
                // The radio comes back on the band's centre (queued when the Monitor started): tune from there.
                self.rig.center_hz = (self.rig.activity.lo + self.rig.activity.hi) / 2.0;
            }
            if let Some(hz) = self.rig.activity.tune.take() {
                self.tune_centred(hz);
                self.rig.activity.hunt_tuned = unix_now();
            }
            self.monitor_sweep_ended(again);
        }
        // Conversation hunter: a new burst in this sweep stops it, and the receiver goes there once the radio is back.
        let a = &mut self.rig.activity;
        if whole
            && a.run.is_some()
            && let Some(h) = &mut a.hunt
            && let Some(hz) = h.pick(&a.active)
        {
            if a.hunt_with.is_some() {
                // The other radio goes there; this one sweeps on.
                (a.relay_tune, a.relay_open, a.hunt_tuned) = (Some(hz), None, unix_now());
            } else {
                a.tune = Some(hz);
                self.stop_activity();
            }
        }
        self.hunt_poll();
        if !self.rig.sweep.open {
            // Survey tab closed: the radio goes back, and nothing starts again by itself.
            self.stop_activity();
            self.rig.activity.restart = false;
            if let Some(h) = &mut self.rig.activity.hunt {
                h.leave();
            }
        }
    }

    /// The hunter is listening (the sweep has stopped for it).
    pub(crate) fn hunt_listening(&self) -> bool {
        self.rig.activity.hunt.as_ref().is_some_and(|h| h.listening().is_some())
    }

    /// While the hunter listens: the selected receiver's squelch (or, with none set, its level 10 dB
    /// above its noise floor) keeps it there; then the sweep goes on.
    fn hunt_poll(&mut self) {
        let a = &self.rig.activity;
        if a.hunt_with.is_some() {
            if !self.hunt_listening() || a.relay_tune.is_some() || unix_now() - a.hunt_tuned < 0.5 {
                return;
            }
            let open = a.relay_open;
            if let Some(h) = &mut self.rig.activity.hunt {
                match open {
                    Some(open) => _ = h.listen(unix_now(), open),
                    None => _ = h.leave(),
                }
            }
            return;
        }
        // The receiver's level needs a moment after the retune.
        if a.run.is_some() || !self.hunt_listening() || unix_now() - a.hunt_tuned < 0.5 {
            return;
        }
        let open = self.selected_channel().is_some_and(hearing);
        if self.rig.activity.hunt.as_mut().is_some_and(|h| h.listen(unix_now(), open)) {
            self.monitor_toggle();
        }
    }

    /// The conversation hunter with a second radio: each tab whose hunter listens with another tab
    /// has that tab tune to the burst it picked, and reads back that tab's squelch.
    pub(crate) fn hunt_relay(&mut self) {
        for t in 0..self.rigs.len() {
            let Some(r) = self.tab_rig_mut(t) else { continue };
            let (Some(with), tune) = (r.activity.hunt_with.clone(), r.activity.relay_tune.take()) else { continue };
            let w = (0..self.rigs.len()).find(|&i| i != t && self.tab_rig_mut(i).and_then(|r| r.device.as_ref()).is_some_and(|d| d.id == with));
            let open = w.and_then(|w| {
                self.on_tab(w, |app| {
                    if let Some(hz) = tune {
                        app.tune_centred(hz);
                        return Some(false);
                    }
                    app.selected_channel().map(hearing)
                })
                .flatten()
            });
            if let Some(r) = self.tab_rig_mut(t) {
                r.activity.relay_open = open;
                if w.is_none() {
                    // That radio's tab was closed: listen with this one again.
                    r.activity.hunt_with = None;
                }
            }
        }
    }

    /// Tests: a second demo tab in the background (the first stays in front), and the hunter of the
    /// tab in front listening with it.
    #[doc(hidden)]
    pub fn open_second_demo(&mut self) {
        let front = self.active;
        self.add_rig();
        self.open_demo();
        self.switch_to(front);
    }

    #[doc(hidden)]
    pub fn hunt_with_tab(&mut self, t: usize) {
        let id = self.tab_rig_mut(t).and_then(|r| r.device.as_ref().map(|d| d.id.clone()));
        self.rig.activity.hunt_with = id;
    }

    /// Tests: where the hunter listens, and whether the sweep is running.
    #[doc(hidden)]
    pub fn hunt_listening_hz(&self) -> Option<f64> {
        self.rig.activity.hunt.as_ref().and_then(Hunter::listening)
    }

    #[doc(hidden)]
    pub fn monitor_sweep_running(&self) -> bool {
        self.rig.activity.run.is_some()
    }

    /// Tests: the frequency tab `t`'s selected receiver is on.
    #[doc(hidden)]
    pub fn tab_frequency(&self, t: usize) -> Option<f64> {
        let r = if t == self.active { &self.rig } else { self.rigs.get(t)?.as_ref()? };
        let id = r.selected?;
        r.channels.iter().find(|c| c.id == id).map(|c| r.center_hz + c.offset_hz)
    }

    /// Live watching starts: a fresh tracker, strip and overnight-watch columns for `lo`–`hi` Hz.
    pub(crate) fn activity_live_start(&mut self, lo: f64, hi: f64) {
        let a = &mut self.rig.activity;
        a.heat = Heat::new(lo, hi);
        let heat = a.heat.cols().to_vec();
        self.watch_sync();
        let watch = self.watch.ranges.clone();
        let a = &mut self.rig.activity;
        (a.lo, a.hi) = (lo, hi);
        (a.live, a.live_watch, a.active, a.strip_at, a.error) = (Some(Tracker::new(10.0, 3.0)), (heat, Some(watch)), Vec::new(), 0.0, None);
        a.strip.clear();
    }

    /// Live watching ends: signals still going on go to the log.
    pub(crate) fn activity_live_stop(&mut self) {
        let a = &mut self.rig.activity;
        if let Some(mut t) = a.live.take() {
            log_ended(&mut a.log, t.finish());
        }
        a.active.clear();
    }

    /// One live spectrum (`db` across `rate` Hz around `center`): the part in the watched range
    /// goes to the signal log, and four times a second to the strip and the overnight watch.
    pub(crate) fn activity_live(&mut self, center: f64, rate: f64, db: &[f32]) {
        let a = &mut self.rig.activity;
        let Some(tracker) = &mut a.live else { return };
        let n = db.len();
        let bin = |hz: f64| (((hz - center) / rate + 0.5) * n as f64).clamp(0.0, n as f64) as usize;
        let (k0, k1) = (bin(a.lo), bin(a.hi));
        if k1 <= k0 + 1 {
            return;
        }
        let mut values = db[k0..k1].to_vec();
        // The radio's DC spike in the middle is not a signal.
        let floor = noise_floor(&values);
        for k in (n / 2).saturating_sub(3)..(n / 2 + 4).min(n) {
            if (k0..k1).contains(&k) {
                values[k - k0] = floor;
            }
        }
        let step = rate / n as f64;
        let now = web_time::SystemTime::now();
        let row = Row { start_hz: center - rate / 2.0 + (k0 as f64 + 0.5) * step, step_hz: step, values, samples: 1, started: now, ended: now };
        let t = unix_now();
        let floors = sdr_session::activity::floors(std::slice::from_ref(&row));
        let ended = tracker.update_floored(std::slice::from_ref(&row), &floors, t);
        log_ended(&mut a.log, ended);
        a.active = tracker.active().to_vec();
        if t - a.strip_at < 0.25 {
            return;
        }
        a.strip_at = t;
        a.strip.push_row(&row.values, (floor, floor + 30.0), 1024);
        if let (heat, Some(ranges)) = &a.live_watch {
            let sweep = measure_sweep(std::slice::from_ref(&row), &floors, t, heat, ranges);
            self.watch_record(vec![sweep]);
        }
    }

    /// The Monitor's error, and a new range starts the signal log again (whichever tab shows).
    pub(crate) fn activity_sync(&mut self, ui: &mut egui::Ui) {
        if let Some(e) = &self.rig.activity.error {
            ui.colored_label(theme::BAD, e);
        }
        let a = &mut self.rig.activity;
        let range = Some((self.rig.sweep.mon.lo, self.rig.sweep.mon.hi));
        if a.log_range.is_some_and(|r| Some(r) != range) {
            a.log.clear();
            a.fold = None;
        }
        a.log_range = range;
    }

    /// The Live tab's occupancy strip: frequency across, newest sweep on top.
    pub(crate) fn activity_strip(&mut self, ui: &mut egui::Ui) {
        let a = &mut self.rig.activity;
        if !a.strip.is_empty() {
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), STRIP_ROWS),
                egui::Sense::hover(),
            );
            let v = STRIP_ROWS / Waterfall::ROWS as f32;
            a.strip.paint(ui.painter(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, v)));
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{:.3} MHz", a.lo / 1e6)).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{:.3} MHz", a.hi / 1e6)).small())
                });
            });
        }
    }

    /// The Log tab: the signals heard on a timeline, then by channel, newest first or as rings.
    pub(crate) fn activity_log(&mut self, ui: &mut egui::Ui) {
        let a = &self.rig.activity;
        if a.log.is_empty() && a.active.is_empty() {
            let why = if self.rig.sweep.watching() || a.run.is_some() { "Listening: each signal heard is listed here as it ends." } else { "Press Start watching: every signal heard is listed here." };
            ui.label(RichText::new(format!("Nothing logged yet. {why}")).color(theme::TEXT_DIM));
            return;
        }
        self.activity_timeline(ui);
        let a = &mut self.rig.activity;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut a.rings, false, "List");
            ui.selectable_value(&mut a.rings, true, "Rings").on_hover_text("Each channel as a dot: the stronger, the nearer the centre; its angle is its frequency");
            // A dot sits at its frequency and strength: the rings have no order to choose.
            if !a.rings {
                ui.separator();
                ui.selectable_value(&mut a.newest, false, "By frequency").on_hover_text("One row per channel: how often and how long it was heard, its strongest and when last");
                ui.selectable_value(&mut a.newest, true, "Newest first");
            }
            if !a.newest && !a.rings {
                ui.separator();
                ui.label("Sort by");
                ui.selectable_value(&mut a.sort, 0, "most heard");
                ui.selectable_value(&mut a.sort, 1, "strongest");
                ui.selectable_value(&mut a.sort, 2, "most recent");
                ui.selectable_value(&mut a.sort, 3, "busiest").on_hover_text("Most airtime first: the busiest channels");
            }
        });
        self.snippets_list(ui);
        let (mut tune, mut watch) = (None, None);
        if !self.rig.activity.newest || self.rig.activity.rings {
            self.log_by_channel(ui);
            return;
        }
        ui.label(RichText::new("Signals, newest first · click one to tune there, right-click to watch it").small().color(theme::TEXT_DIM)).on_hover_text("Times are UTC: start, frequency, width, strongest, how long, and now while on air.");
        let a = &self.rig.activity;
        let rows = a.active.len() + a.log.len();
        let row_h = (ui.text_style_height(&egui::TextStyle::Monospace) + 2.0 * ui.spacing().button_padding.y).max(ui.spacing().interact_size.y);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows, |ui, range| {
                // Only the rows in view: the log can hold thousands.
                let now = a.active.iter().rev().map(|s| (s, "now"));
                let all = now.chain(a.log.iter().rev().map(|s| (s, "")));
                for (s, state) in all.skip(range.start).take(range.len()) {
                    let mut text = format!(
                        "{}  {:11.6} MHz  {:6.1} kHz  {:6.1} dB  {:6.1} s  {state}",
                        clock(s.start_s),
                        s.center_hz() / 1e6,
                        s.width_hz() / 1e3,
                        s.peak_db,
                        s.duration_s()
                    );
                    if let Some(h) = &s.hint {
                        text = format!("{text:<64}{}", h.text());
                    }
                    let row = ui.selectable_label(false, RichText::new(text).monospace());
                    if row.clicked() {
                        tune = Some(s.center_hz());
                    }
                    row.context_menu(|ui| {
                        if ui.button("👁  Watch this signal").clicked() {
                            watch = Some((s.lo_hz, s.hi_hz));
                        }
                    });
                }
            });
        self.log_click(tune, watch);
    }

    /// A signal clicked (tune there, once the sweep hands the radio back) or right-clicked (watch it).
    fn log_click(&mut self, tune: Option<f64>, watch: Option<(f64, f64)>) {
        if let Some((lo, hi)) = watch {
            self.watch_add(lo, hi);
        }
        if let Some(hz) = tune {
            self.listen_mode_for(hz);
            self.keep_radio_here();
            if self.rig.activity.run.is_some() {
                self.rig.activity.tune = Some(hz);
                self.stop_activity();
            } else {
                self.tune_centred(hz);
            }
        }
    }

    /// The signal log by channel (the Monitor's channels), as rows or rings. Related signals
    /// (harmonics, mixing products, and live also images and the radio's DC spike) fold under the
    /// channel they come from. Folded every frame: the log holds at most `LOG_MAX` signals.
    fn log_by_channel(&mut self, ui: &mut egui::Ui) {
        let now = unix_now();
        self.log_filters(ui, now);
        let a = &self.rig.activity;
        // Live signals change in place, so any of them means fold again; else the log's length and newest end say it all.
        let from: FoldFrom = (a.log.len(), a.log.last().map_or(0, |s| s.last_s.to_bits()), a.active.len(), self.rig.center_hz.to_bits(), self.rig.sweep.mon.ch_hz.to_bits());
        let changed = a.fold_from != Some(from) || !a.active.is_empty();
        if a.fold.as_ref().is_none_or(|f| now - f.0 >= 0.5 && changed) {
            let mon = &self.rig.sweep.mon;
            // The Monitor's channels, else 12.5 kHz ones (rounded to the nearest).
            let (origin, step) = if mon.ch_hz > 0.0 { (mon.lo, mon.ch_hz) } else { (-6.25e3, 12.5e3) };
            let ch = by_channel(a.active.iter().map(|s| (s, true)).chain(a.log.iter().map(|s| (s, false))), origin, step);
            // Live: the radio's centre makes images and its DC spike. Swept: no single centre, but a tuning step.
            let radio = a.live.is_some().then_some((self.rig.center_hz, self.rig.rate));
            let steps: Vec<(f64, f64, f64)> = if a.run.is_some() { tuning_step(&SweepConfig::new(a.lo, a.hi, 512), self.rig.rate).map(|s| (a.lo, a.hi, s)).into_iter().collect() } else { Vec::new() };
            let rel = relate(&ch.iter().map(|h| (h.hz, h.hi - h.lo, h.peak_db)).collect::<Vec<_>>(), radio, &steps);
            self.rig.activity.fold = Some((now, ch, rel));
            self.rig.activity.fold_from = Some(from);
        }
        let a = &self.rig.activity;
        let mon = &self.rig.sweep.mon;
        let Some((_, ch, rel)) = &a.fold else { return };
        // Each parent's related signals, in one pass (not a scan of the log per parent).
        let mut kids_of: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
        for (k, r) in rel.iter().enumerate() {
            if let Some((p, _)) = r.filter(|r| r.0 != k) {
                kids_of.entry(p).or_default().push(k);
            }
        }
        let kids = |p: usize| -> Vec<usize> { kids_of.get(&p).cloned().unwrap_or_default() };
        let related = |k: usize| rel[k].map_or(String::new(), |(p, r)| r.text(|i| ch[i].hz, p));
        // Parents that pass the filters, pinned ones always and first; a known or pinned channel is
        // one within half a channel of that frequency.
        let half = if mon.ch_hz > 0.0 { mon.ch_hz } else { 12.5e3 } / 2.0;
        let (known, pins) = (&self.prefs.known_signals, &self.prefs.pinned_signals);
        let pinned = |h: &Heard| near(pins, h.hz, half);
        let f = &a.filters;
        let shown = |h: &Heard| pinned(h) || f.pass(h.peak_db, log_continuous(h.airtime, h.first_s, h.last_s), f.new_since.is_none_or(|t| h.first_s >= t), near(known, h.hz, half));
        let mut parents: Vec<usize> = (0..ch.len()).filter(|&i| rel[i].is_none_or(|r| r.0 == i) && shown(&ch[i])).collect();
        match a.sort {
            1 => parents.sort_by(|&x, &y| ch[y].peak_db.total_cmp(&ch[x].peak_db)),
            2 => parents.sort_by(|&x, &y| ch[y].last_s.total_cmp(&ch[x].last_s)),
            3 => parents.sort_by(|&x, &y| ch[y].airtime.total_cmp(&ch[x].airtime)),
            _ => parents.sort_by(|&x, &y| ch[y].times.cmp(&ch[x].times)),
        }
        parents.sort_by_key(|&i| !pinned(&ch[i]));
        let (mut tune, mut watch, mut toggle, mut hide, mut pin) = (None, None, None, None, None);
        if a.rings {
            // The log keeps absolute levels: its weakest signal was about 10 dB (the detection threshold) above the noise.
            // shortcut: one noise floor for the whole log, so a band with a sloping floor misplaces dots; keep per-signal floors if that matters.
            let floor = ch.iter().map(|h| h.last_db).reduce(f32::min).unwrap_or(0.0) - 10.0;
            let dots: Vec<Dot> = parents
                .iter()
                .map(|&i| {
                    let h = &ch[i];
                    // Watching: the channel's level now and its trend; else the latest strength in the log,
                    // rising while that stronger signal is under a minute old.
                    let (above_db, rising) = self.monitor_channel(h.key).unwrap_or((h.last_db - floor, h.rising && now - h.last_s <= 60.0));
                    let state = if rising { DotState::Flagged } else if h.now { DotState::Normal } else { DotState::Unknown };
                    let k = summary(&kids(i).iter().filter_map(|&c| rel[c].map(|r| r.1)).collect::<Vec<_>>());
                    let label = format!("{:.4} MHz · {above_db:.0} dB above the noise · heard {}×{}{}", h.hz / 1e6, h.times, h.hint.as_ref().map_or(String::new(), |x| format!(" · {x}")), if k.is_empty() { k } else { format!(" · {k}") });
                    Dot { hz: h.hz, above_db, state, rising, label }
                })
                .collect();
            if let Some(k) = rings(ui, &dots, mon.lo, mon.hi, false) {
                tune = Some(dots[k].hz);
            }
            ui.label(RichText::new("Green: on air now · grey: heard earlier · amber/red pulsing ⬆: 6 dB or more stronger within a minute. Click a dot to tune there.").small().color(theme::TEXT_DIM));
        } else {
            ui.label(RichText::new(format!("{} channel(s) (+{} related) · click one to tune there, right-click for more", parents.len(), ch.len() - parents.len())).small().color(theme::TEXT_DIM))
                .on_hover_text("Click a row to tune the selected receiver there; right-click it to watch it, hide it as known or pin it to the top. Times are UTC.");
            // Column names, spaced as the rows below.
            ui.label(RichText::new(format!("  {:>15}  {:>5}  {:>9}  {:>9}  {:>8}", "Frequency", "Heard", "Airtime", "Strongest", "Last")).monospace().color(theme::TEXT_DIM));
            // Each parent, then its related signals when shown.
            let mut rows: Vec<(usize, bool)> = Vec::new();
            for &p in &parents {
                rows.push((p, false));
                if a.open.contains(&ch[p].key) {
                    rows.extend(kids(p).into_iter().map(|k| (k, true)));
                }
            }
            let row_h = (ui.text_style_height(&egui::TextStyle::Monospace) + 2.0 * ui.spacing().button_padding.y).max(ui.spacing().interact_size.y);
            egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("log_by_channel").show_rows(ui, row_h, rows.len(), |ui, range| {
                for &(i, child) in &rows[range] {
                    let h = &ch[i];
                    let last = if h.now { "now".to_string() } else { clock(h.last_s) };
                    let mark = if !child && pinned(h) { "📌" } else { "  " };
                    let mut text = format!("{mark}{:11.6} MHz  {:4}×  {:7.1} s  {:6.1} dB  {last:>8}", h.hz / 1e6, h.times, h.airtime, h.peak_db);
                    if let Some(x) = &h.hint {
                        text = format!("{text}  {x}");
                    }
                    if rel[i].is_some() {
                        // A related signal, indented under its parent; or the radio's own spur.
                        text = format!("{}{text}  · {}", if child { "    " } else { "" }, related(i));
                    }
                    ui.horizontal(|ui| {
                        let row = ui.selectable_label(false, RichText::new(text).monospace());
                        if row.clicked() {
                            tune = Some(h.hz);
                        }
                        row.context_menu(|ui| {
                            if ui.button("👁  Watch this signal").clicked() {
                                watch = Some((h.lo, h.hi));
                            }
                            if ui.button("Hide as known").on_hover_text("A signal you know (a local repeater, your own router): leave it out of this list and the rings from now on").clicked() {
                                hide = Some(h.hz);
                            }
                            if ui.button(if pinned(h) { "📌  Unpin" } else { "📌  Pin to the top" }).on_hover_text("A pinned signal always shows, first, whatever the filters").clicked() {
                                pin = Some(h.hz);
                            }
                        });
                        let k = if child { Vec::new() } else { kids(i) };
                        if !k.is_empty() {
                            let open = a.open.contains(&h.key);
                            let what = summary(&k.iter().filter_map(|&c| rel[c].map(|r| r.1)).collect::<Vec<_>>());
                            if ui.small_button(format!("{} {what}", if open { "⏷" } else { "▶" })).clicked() {
                                toggle = Some(h.key);
                            }
                        }
                    });
                }
            });
        }
        if let Some(k) = toggle {
            let open = &mut self.rig.activity.open;
            if !open.remove(&k) {
                open.insert(k);
            }
        }
        if let Some(hz) = hide {
            self.prefs.known_signals.push(hz);
            self.save_prefs();
        }
        if let Some(hz) = pin {
            toggle_pin(&mut self.prefs.pinned_signals, hz, half);
            self.save_prefs();
        }
        self.log_click(tune, watch);
    }

    /// Strength, continuous/bursty, new-only and known filters over the log by channel.
    fn log_filters(&mut self, ui: &mut egui::Ui, now: f64) {
        let (known, pinned) = (self.prefs.known_signals.len(), self.prefs.pinned_signals.len());
        let (mut forget, mut unpin) = (false, false);
        theme::more(ui, "filters", |ui| {
            (forget, unpin) = self.rig.activity.filters.bar(
                ui,
                now,
                (known, pinned),
                -60.0,
                "Leave out channels whose strongest signal stayed below this level",
                "Only channels first heard after you tick this: what appears from now on",
            );
        });
        if forget {
            self.prefs.known_signals.clear();
        }
        if unpin {
            self.prefs.pinned_signals.clear();
        }
        if forget || unpin {
            self.save_prefs();
        }
    }

    /// The newest IQ snippets of new signals, each saved as an IQ WAV on request.
    fn snippets_list(&mut self, ui: &mut egui::Ui) {
        let a = &self.rig.activity;
        if a.snippets.is_empty() {
            return;
        }
        let (mut save, mut play, mut save_audio) = (None, None, None);
        egui::CollapsingHeader::new(format!("IQ snippets of new signals ({})", a.snippets.len())).show(ui, |ui| {
            for (i, s) in a.snippets.iter().enumerate().rev() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}  {:11.6} MHz  {:4.0} ms", clock(s.t), s.hz / 1e6, s.iq.len() as f64 / s.rate * 1e3)).monospace());
                    if ui.small_button("🔊  Play").on_hover_text("Plays the snippet as sound, demodulated as that band is listened to (AM or FM)").clicked() {
                        play = Some(i);
                    }
                    if ui.small_button("💾  Save sound…").on_hover_text("The snippet as sound: a mono WAV at 48 kHz").clicked() {
                        save_audio = Some(i);
                    }
                    if ui.small_button("💾  Save IQ…").on_hover_text("As a 16-bit stereo WAV (I and Q) at the radio's sample rate, centred on the signal; the File radio plays it back").clicked() {
                        save = Some(i);
                    }
                });
            }
        });
        if let Some(s) = save.and_then(|i| self.rig.activity.snippets.get(i)) {
            let (name, bytes) = (format!("rustsdr_{}_{:.0}Hz_{:.0}sps.wav", s.t as u64, s.hz, s.rate), s.wav());
            self.save_as(&name, &bytes);
        }
        if let Some(s) = save_audio.and_then(|i| self.rig.activity.snippets.get(i)) {
            let (name, bytes) = (format!("rustsdr_{}_{:.0}Hz_audio.wav", s.t as u64, s.hz), mono_wav(&s.audio()));
            self.save_as(&name, &bytes);
        }
        if let Some(audio) = play.and_then(|i| self.rig.activity.snippets.get(i)).map(Snippet::audio) {
            self.play_clip(&audio);
        }
    }

    /// The conversation hunter's and IQ snippets' switches (swept bands only), where the hunter
    /// listens, and its activity list with lockouts.
    pub(crate) fn hunt_controls(&mut self, ui: &mut egui::Ui, running: bool) {
        let swept = !self.monitor_fits();
        // Other source tabs with a radio, for the hunter's second receiver.
        let others: Vec<(String, String)> = (0..self.rigs.len())
            .filter(|&i| i != self.active)
            .filter_map(|i| self.rigs[i].as_ref().and_then(|r| r.device.as_ref().map(|d| (d.id.clone(), r.title()))))
            .collect();
        let a = &mut self.rig.activity;
        ui.add_enabled_ui(!running && swept, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut on = a.hunt.is_some();
                if ui.checkbox(&mut on, "Conversation hunter").on_hover_text(format!("Between sweeps, the selected receiver jumps to each new burst and stays while its squelch is open (with no squelch set: while the signal is 10 dB above the noise), and {HANG_S:.0} s after; then the sweep goes on. Signals on air when it starts, and any that stay open {CARRIER_S:.0} s, are constant carriers and ignored.")).changed() {
                    a.hunt = on.then(new_hunter);
                }
                if a.hunt.is_some() && !others.is_empty() {
                    let name = a.hunt_with.as_ref().and_then(|w| others.iter().find(|o| &o.0 == w)).map_or("this radio (the sweep stops)", |o| o.1.as_str());
                    egui::ComboBox::from_label("listens")
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut a.hunt_with, None, "this radio (the sweep stops)");
                            for (id, title) in &others {
                                ui.selectable_value(&mut a.hunt_with, Some(id.clone()), title.as_str());
                            }
                        })
                        .response
                        .on_hover_text("Listen with the radio of another source tab: it jumps to each new burst and plays it while this radio keeps sweeping");
                }
                ui.checkbox(&mut a.snip, "IQ snippets of new signals").on_hover_text(format!("Record {:.0} ms of IQ at each new signal ({SNIPPETS_PER_SWEEP} per sweep at most, the newest {SNIPPETS} kept, in memory only), to save as a WAV. Slows the sweep a little.", SNIPPET_S * 1e3));
            });
        })
        .response
        .on_disabled_hover_text("Only for a band wider than the radio sees at once (it is swept); stop the monitor to change these.");
        let Some(h) = &mut self.rig.activity.hunt else { return };
        let (mut skip, mut lock, mut tune) = (false, None, None);
        ui.horizontal_wrapped(|ui| {
            match h.listening() {
                Some(hz) => {
                    ui.label(RichText::new(format!("🔊  Listening on {:.4} MHz", hz / 1e6)).strong().color(theme::GOOD));
                    skip = ui.button("⏭  Skip").on_hover_text("Sweep on now").clicked();
                    if ui.button("🚫  Lock out").on_hover_text("Never jump here again (kept for the next runs too)").clicked() {
                        lock = Some(hz);
                    }
                }
                None if running => _ = ui.label(RichText::new("Hunting: sweeping for a new burst").color(theme::TEXT_DIM)),
                None => {}
            }
            ui.add(egui::Slider::new(&mut h.hang_s, 0.0..=30.0).text("stay after").suffix(" s").fixed_decimals(0)).on_hover_text("How long it stays after the squelch closes, to hear the reply.");
        });
        if !h.hits.is_empty() {
            ui.label(RichText::new(format!("Conversations: {} frequency(ies), times jumped there, time listened, last (UTC); {} constant carrier(s) ignored. Click one to tune there.", h.hits.len(), h.carriers.len())).small());
            egui::ScrollArea::vertical().id_salt("hunt_hits").max_height(160.0).show(ui, |ui| {
                for x in h.hits.iter().rev() {
                    let locked = h.locked_out(x.hz);
                    ui.horizontal(|ui| {
                        let text = format!("{:11.6} MHz  {:4}×  {:6.0} s  {}{}", x.hz / 1e6, x.times, x.listened_s, clock(x.last_s), if locked { "  locked out" } else { "" });
                        if ui.selectable_label(false, RichText::new(text).monospace()).clicked() {
                            tune = Some(x.hz);
                        }
                        if ui.small_button(if locked { "Let back in" } else { "🚫  Lock out" }).clicked() {
                            lock = Some(x.hz);
                        }
                    });
                }
            });
        }
        let was = h.listening().is_some();
        if tune.is_some() {
            // Tuned by hand: the hunt ends there.
            h.leave();
        }
        let mut failed = None;
        if let Some(hz) = lock {
            h.toggle_lockout(hz);
            failed = save_lockouts(&crate::platform::Store::user(), &h.lockouts).err();
        }
        // Skipped, or locked out where it listened: sweep on.
        if skip || (was && h.listening().is_none() && tune.is_none()) {
            h.leave();
            // With a second radio listening, this one never stopped sweeping.
            if self.rig.activity.hunt_with.is_none() {
                self.monitor_toggle();
            }
        }
        if let Some(e) = failed {
            self.toast(format!("Could not keep the lockouts: {e}"), true);
        }
        self.log_click(tune, None);
    }

    /// Drone-links switch, band presets, the radio's reach and the receive-only note. Drone links
    /// always sweep (labelling needs the radio itself).
    pub(crate) fn drone_links_controls(&mut self, ui: &mut egui::Ui, running: bool) {
        let driver = self.rig.device.as_ref().map_or("", |d| d.driver.as_str()).to_string();
        let rate = self.rig.rate;
        let (a, mon) = (&mut self.rig.activity, &mut self.rig.sweep.mon);
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                let was = a.links;
                ui.checkbox(&mut a.links, "Drone links").on_hover_text(
                    "Label each new signal from a 25 ms snippet: FHSS or LoRa control link, OFDM video/data link, analog FPV video, Wi-Fi or unknown, with a confidence. Labels are hints, not proof.",
                );
                if a.links {
                    let before = a.band;
                    for (i, b) in drone_bands().iter().enumerate() {
                        ui.selectable_value(&mut a.band, i, b.0).on_hover_text(b.1);
                    }
                    let mut dwell = a.dwell_ms > 0.0;
                    ui.checkbox(&mut dwell, "Dwell").on_hover_text(
                        "Stay on each new narrow signal for a moment to count its packets and hops per second, which also firms up the label. Slows the sweep.",
                    );
                    if dwell != (a.dwell_ms > 0.0) {
                        a.dwell_ms = if dwell { 250.0 } else { 0.0 };
                    }
                    if dwell {
                        ui.add(egui::DragValue::new(&mut a.dwell_ms).range(100.0..=500.0).speed(5.0).suffix(" ms"));
                    }
                    let b = drone_bands()[a.band];
                    // Picking a band (or switching the mode on) sets the Monitor's range to it.
                    if before != a.band || !was {
                        *mon = crate::ui::sweep::Monitor { band: Some(format!("Drone links {}", b.0)), lo: b.2, hi: b.3, ch_hz: ((b.3 - b.2) / 200.0).max(25e3), kind: "Any signal".into() };
                    }
                }
            });
        });
        if a.links {
            ui.label(RichText::new("Receive only: RustSDR listens and labels; it never transmits, jams or takes over anything. Labels are hints, not proof.").small().color(theme::TEXT_DIM));
            if let Some(w) = drone_band_warning(&driver, rate, mon.hi) {
                ui.colored_label(theme::WARN, w);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_play_as_sound() {
        use sdr_core::Complex32;
        let rate = 2.4e6;
        // FM: a 1 kHz tone at 3 kHz deviation; AM: the same tone at 50 %.
        let t = |i: usize| i as f64 / rate;
        let mut ph = 0.0f64;
        let fm: Vec<Complex32> = (0..240_000).map(|i| { ph += std::f64::consts::TAU * 3e3 * (std::f64::consts::TAU * 1e3 * t(i)).sin() / rate; Complex32::from_polar(1.0, ph as f32) }).collect();
        let am: Vec<Complex32> = (0..240_000).map(|i| Complex32::new((1.0 + 0.5 * (std::f64::consts::TAU * 1e3 * t(i)).sin()) as f32, 0.0)).collect();
        for (iq, is_am) in [(fm, false), (am, true)] {
            let a = clip_audio(&iq, rate, is_am);
            assert!((4790..=4800).contains(&a.len()), "48 kHz: {}", a.len());
            let crossings = a.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
            assert!((195..=205).contains(&crossings), "1 kHz for 0.1 s: {crossings}");
            assert!(a.iter().all(|v| v.abs() <= 0.9001));
        }
        // Airband is AM, the 2 m band FM.
        assert_eq!(listen_at(121.5e6).map(|l| l.mode.as_str()), Some("Am"));
        assert_eq!(listen_at(145.5e6).map(|l| l.mode.as_str()), Some("Nfm"));
    }

    #[test]
    fn the_timeline_shows_each_signal_at_least_a_second_wide() {
        let sig = |hz: f64, start: f64, last: f64| Signal { lo_hz: hz - 5e3, hi_hz: hz + 5e3, peak_db: -50.0, start_s: start, last_s: last, hint: None };
        let (a, b, old) = (sig(150e6, 995.2, 995.4), sig(110e6, 900.0, 960.0), sig(150e6, 100.0, 101.0));
        let boxes = timeline_boxes(&[&a, &b, &old], 1000.0, 100.0, (100e6, 200e6));
        assert_eq!(boxes.len(), 2, "the old one is out of view");
        let (i, x0, x1, y0, y1) = boxes[0];
        assert_eq!(i, 0);
        assert!((x0 - 0.95).abs() < 1e-6 && (x1 - 0.96).abs() < 1e-6, "one second wide: {x0}..{x1}");
        assert!(y0 < y1 && (y0 - 0.49995).abs() < 1e-4, "{y0}");
        // Zoomed out to a day, the same burst is a sliver near now.
        let day = timeline_boxes(&[&a], 1000.0, 86_400.0, (100e6, 200e6));
        assert!(day[0].2 - day[0].1 < 1e-4 && day[0].2 > 0.99);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn hunter_lockouts_are_kept_between_runs() {
        let dir = std::env::temp_dir().join(format!("rustsdr-lockouts-{}", std::process::id()));
        let store = crate::platform::Store::at(dir.clone());
        assert!(load_lockouts(&store).is_empty(), "none yet");
        save_lockouts(&store, &[119.905e6, 127.825e6]).unwrap();
        let mut h = Hunter::new(HANG_S, CARRIER_S, 6.25e3);
        h.lockouts = load_lockouts(&store);
        assert!(h.locked_out(119.906e6) && !h.locked_out(121.5e6));
        store.write(LOCKOUTS, "not json", false).unwrap();
        assert!(load_lockouts(&store).is_empty(), "a damaged file is no lockouts");
        _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_logged_channel_rises_when_its_latest_signal_is_stronger() {
        let sig = |hz: f64, db: f32, t: f64| Signal { lo_hz: hz - 5e3, hi_hz: hz + 5e3, peak_db: db, start_s: t - 1.0, last_s: t, hint: None };
        // 433.92 MHz: 10 dB stronger 30 s later; 868.3 MHz: 10 dB stronger but 2 min later; 446 MHz: weaker.
        let log = [sig(433.92e6, 20.0, 100.0), sig(433.92e6, 30.0, 130.0), sig(868.3e6, 20.0, 100.0), sig(868.3e6, 30.0, 220.0), sig(446e6, 30.0, 100.0), sig(446e6, 20.0, 130.0)];
        let ch = by_channel(log.iter().map(|s| (s, false)), -6.25e3, 12.5e3);
        let rising: Vec<bool> = ch.iter().map(|h| h.rising).collect();
        assert_eq!(rising, [true, false, false]); // sorted by channel: 433.92, 446, 868.3 MHz
        assert_eq!(ch[0].first_s, 99.0);
    }

    /// Sends a 433.92 MHz remote's frames (on-off keyed, at 1 MS/s) on every read, or silence.
    struct Remote(sdr_core::DeviceInfo, Vec<sdr_core::Complex32>, usize);
    impl Device for Remote {
        fn info(&self) -> &sdr_core::DeviceInfo {
            &self.0
        }
        fn sample_rate(&self) -> f64 {
            1e6
        }
        fn set_sample_rate(&mut self, _: f64) -> sdr_core::Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            433.92e6
        }
        fn set_frequency(&mut self, _: f64) -> sdr_core::Result<()> {
            Ok(())
        }
        fn read(&mut self, buf: &mut [sdr_core::Complex32]) -> sdr_core::Result<usize> {
            for b in buf.iter_mut() {
                *b = self.1.get(self.2 % self.1.len().max(1)).copied().unwrap_or_default();
                self.2 += 1;
            }
            Ok(buf.len())
        }
    }

    /// A new signal on 433.92 MHz is named by the ISM identifier (the protocol only); one off the ISM
    /// bands, an old one, or silence stays unlabelled.
    #[test]
    fn ism_signals_get_the_protocol_name() {
        use sdr_ch_ism::decoders::synth::newkaku_frame;
        // Four frames, each mark and space 1 µs per sample at 1 MS/s, then a 10 ms pause.
        let mut iq = Vec::new();
        for _ in 0..4 {
            for (k, us) in newkaku_frame(0x12_3456, false, true, 5, None, 275).into_iter().enumerate() {
                iq.extend(std::iter::repeat_n(sdr_core::Complex32::new(if k % 2 == 0 { 0.8 } else { 0.0 }, 0.0), us as usize));
            }
            iq.extend(std::iter::repeat_n(sdr_core::Complex32::default(), 10_000));
        }
        let info = sdr_core::DeviceInfo { driver: String::new(), id: String::new(), label: String::new() };
        let sig = |hz: f64, start_s: f64| Signal { lo_hz: hz - 10e3, hi_hz: hz + 10e3, peak_db: -30.0, start_s, last_s: 5.0, hint: None };
        let mut signals = [sig(433.92e6, 5.0), sig(446e6, 5.0), sig(433.92e6, 4.0)];
        label_ism(&mut Remote(info.clone(), iq, 0), &mut signals, 5.0);
        let h = signals[0].hint.as_ref().expect("named");
        assert_eq!(h.label, sdr_session::classify::Label::Ism);
        assert!(h.text().starts_with("newkaku (433/868 MHz device)"), "{}", h.text());
        assert!(signals[1].hint.is_none() && signals[2].hint.is_none(), "off the ISM bands, or not new");
        let mut quiet = [sig(433.92e6, 5.0)];
        label_ism(&mut Remote(info, Vec::new(), 0), &mut quiet, 5.0);
        assert!(quiet[0].hint.is_none(), "silence has no name");
    }

    /// The monitor's updates reach the page from the browser's radio worker whole.
    #[test]
    fn a_monitor_update_crosses_from_the_worker() {
        let hint = sdr_session::classify::Hint { label: sdr_session::classify::Label::Lora, confidence: 0.8, dwell: Some(sdr_session::classify::Dwell { packets_per_s: 50.0, hops_per_s: 0.0, channels: 1 }), name: None };
        let signal = Signal { lo_hz: 868.1e6, hi_hz: 868.3e6, peak_db: -42.5, start_s: 10.0, last_s: 11.0, hint: Some(hint) };
        let rows = [sdr_session::sweep::Row { start_hz: 868e6, step_hz: 1e3, values: vec![-90.0, -40.0], samples: 1, started: std::time::SystemTime::now(), ended: std::time::SystemTime::now() }];
        let watch = Ranges::default();
        watch.lock().unwrap().push((868e6, 868.002e6));
        let sweep = measure_sweep(&rows, &[-90.0], 11.0, &[(868e6, 868.002e6)], &watch);
        let snippet = Snippet { t: 11.0, hz: 868.2e6, rate: 2.4e6, iq: vec![sdr_core::Complex32::new(0.5, -0.25)] };
        let m = Msg::Update { ended: vec![signal.clone()], active: vec![signal], levels: vec![-90.0, -40.0], sweeps: vec![sweep], live: Vec::new(), sweep_s: 0.5, snippets: vec![snippet] };
        crate::engine::assert_crosses(&m);
        crate::engine::assert_crosses(&Msg::Done(Some("No radio is open.".into())));
    }
}
