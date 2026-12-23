//! One shared scan engine for every scan that borrows the radio (DAB, DVB-T, cells, FPV, the
//! digital voice survey, the FM station list and the decoders' band scans): sweep each band once,
//! pick the channels worth a look (a multiplex's flat top, a broadcast carrier, signals the sweep
//! found, or simply every channel for bursty signals a sweep would miss), retune to each and let a
//! decoder-specific `Look` listen for a while. The radio's frequency is restored and it is handed
//! back.
//!
//! A scan is named by a [`ScanSpec`], which builds its [`Plan`]; this module runs the plan as a job
//! the engine steps with the radio (on the desktop's radio thread, or in the browser's radio worker)
//! and reports each find over a channel as it comes, so every scan behaves the same (one copy of
//! the gates and the retune/settle timing).

use super::theme;
use crate::app::App;
use crate::engine::RadioJob;
use eframe::egui::{self, RichText};
use sdr_core::{Complex32, Device, PluginEvent};
use sdr_dsp::{Decimator, Nco};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use sdr_session::classify::Capture;
use sdr_session::sweep::{Integration, Row, SweepConfig, Sweeper};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

/// One channel to look at: a label for the progress note, its centre and its width.
#[derive(Clone)]
pub(crate) struct Channel {
    pub label: String,
    pub fc: f64,
    pub bw: f64,
}

/// A band swept in one pass, so a radio that cannot reach it skips just that band.
pub(crate) struct Segment {
    pub note: String,
    pub from: f64,
    pub to: f64,
    pub channels: Vec<Channel>,
}

impl Segment {
    /// A band spanning its channels.
    pub(crate) fn new(note: impl Into<String>, channels: Vec<Channel>) -> Self {
        let from = channels.iter().map(|c| c.fc - c.bw / 2.0).fold(f64::INFINITY, f64::min);
        let to = channels.iter().map(|c| c.fc + c.bw / 2.0).fold(f64::NEG_INFINITY, f64::max);
        Self { note: note.into(), from, to, channels }
    }

    /// A band with no channel plan: [`Gate::Signals`] finds them in the sweep.
    pub(crate) fn span(note: impl Into<String>, from: f64, to: f64) -> Self {
        Self { note: note.into(), from, to, channels: Vec::new() }
    }
}

/// Which channels of a swept band get a look.
pub(crate) enum Gate {
    /// The flat top of a multiplex (DAB, DVB-T, cells).
    FlatTop,
    /// A carrier this many dB above the floor over most of the channel, stronger than the channels
    /// beside it (broadcast FM on its raster).
    Carrier(f32),
    /// Every channel, without a sweep first: bursts a sweep would miss (pagers, ACARS, ISM).
    Every,
    /// The sweep names the channels itself, with their power: signals snapped to a plan.
    Signals(Pick),
}

/// Channels (and their power) picked from a sweep and its noise floor.
pub(crate) type Pick = Box<dyn Fn(&[Row], f32) -> Vec<(Channel, f64)> + Send>;

/// Names what a whole capture holds: `f(iq, rate, channel)`.
type Judge = Arc<dyn Fn(&[Complex32], f64, &Channel) -> Option<Value> + Send + Sync>;

/// Listens on one channel: fed the IQ (at the radio's rate, centred on the channel) as it comes,
/// then asked what it found. Each value is listed; the engine adds `freq_hz` (unless the value has
/// one) and the sweep's `power_db`.
pub(crate) trait Look: Send {
    fn feed(&mut self, iq: &[Complex32]);
    fn done(self: Box<Self>) -> Vec<Value>;
}

/// Makes the `Look` for a channel, given the radio's rate.
pub(crate) type Detect = Box<dyn FnMut(f64, &Channel) -> Box<dyn Look> + Send>;

pub(crate) struct Plan {
    pub segments: Vec<Segment>,
    pub gate: Gate,
    /// Seconds to listen on each channel picked.
    pub dwell_s: f64,
    pub detect: Detect,
    /// The sweep of a segment (from, to, radio rate).
    pub sweep: fn(f64, f64, f64) -> SweepConfig,
    /// Tune a quarter of the rate beside each channel when it fits, so a zero-IF radio's centre
    /// spike stays off it (the look still gets IQ centred on the channel).
    pub beside: bool,
    /// Start again after the last segment, until stopped.
    pub repeat: bool,
}

impl Plan {
    pub(crate) fn new(segments: Vec<Segment>, gate: Gate, dwell_s: f64, detect: Detect) -> Self {
        Self { segments, gate, dwell_s, detect, sweep: multiplex_sweep, beside: false, repeat: false }
    }
}

/// 512 bins per hop, the middle half of each hop kept, 20 spectra averaged: a multiplex's flat top.
fn multiplex_sweep(from: f64, to: f64, _rate: f64) -> SweepConfig {
    let mut cfg = SweepConfig::new(from, to, 512);
    (cfg.crop, cfg.integration) = (0.25, Integration::Spectra(20));
    cfg
}

/// A detector that wants the whole capture at once: `f(iq, rate, channel)`.
pub(crate) fn whole(f: impl Fn(&[Complex32], f64, &Channel) -> Option<Value> + Send + Sync + 'static) -> Detect {
    struct Whole {
        iq: Vec<Complex32>,
        rate: f64,
        ch: Channel,
        f: Judge,
    }
    impl Look for Whole {
        fn feed(&mut self, iq: &[Complex32]) {
            self.iq.extend_from_slice(iq);
        }
        fn done(self: Box<Self>) -> Vec<Value> {
            (self.f)(&self.iq, self.rate, &self.ch).into_iter().collect()
        }
    }
    let f: Judge = Arc::new(f);
    Box::new(move |rate, ch| Box::new(Whole { iq: Vec::new(), rate, ch: ch.clone(), f: f.clone() }))
}

/// One decoder to run in a capture: its frequency, its plugin settings and what to tag its finds with.
pub(crate) struct Tap {
    pub hz: f64,
    pub settings: Value,
    pub tag: Value,
}

/// A detector that runs channel plugin `plugin` on every tap of a channel at once, and lists each tap
/// whose events `summary` makes something of (tagged with the tap's `tag` fields and `freq_hz`).
/// `taps` gives a channel's taps.
pub(crate) fn decode(plugin: &'static str, taps: impl Fn(&Channel) -> Vec<Tap> + Send + 'static, summary: fn(&[PluginEvent]) -> Option<Value>) -> Detect {
    struct Run {
        hz: f64,
        tag: Value,
        nco: Nco,
        decim: Decimator,
        ch: Box<dyn RxChannel>,
        buf: Vec<Complex32>,
        narrow: Vec<Complex32>,
        events: Vec<PluginEvent>,
    }
    struct Decode {
        runs: Vec<Run>,
        summary: fn(&[PluginEvent]) -> Option<Value>,
        /// One second of the radio's rate, fed as silence at the end so decoders flush what they hold.
        rate: f64,
    }
    impl Run {
        fn feed(&mut self, iq: &[Complex32]) {
            self.buf.clear();
            self.buf.extend_from_slice(iq);
            self.nco.mix(&mut self.buf);
            self.narrow.clear();
            self.decim.process(&self.buf, &mut self.narrow);
            let mut out = ChannelOutput::default();
            self.ch.process(&self.narrow, &mut out);
            // shortcut: a decoder that floods events keeps only its first 1000; a summary needs few.
            let room = 1000usize.saturating_sub(self.events.len());
            self.events.extend(out.events.into_iter().take(room));
        }
    }
    impl Look for Decode {
        fn feed(&mut self, iq: &[Complex32]) {
            for r in &mut self.runs {
                r.feed(iq);
            }
        }
        fn done(mut self: Box<Self>) -> Vec<Value> {
            let quiet = vec![Complex32::default(); 16_384];
            for _ in 0..(self.rate / quiet.len() as f64).ceil() as usize {
                self.feed(&quiet);
            }
            self.runs
                .iter()
                .filter_map(|r| {
                    let mut v = (self.summary)(&r.events)?;
                    if let (Some(o), Some(t)) = (v.as_object_mut(), r.tag.as_object()) {
                        o.extend(t.clone());
                    }
                    v["freq_hz"] = r.hz.into();
                    Some(v)
                })
                .collect()
        }
    }
    let reg = crate::plugins::registry(Default::default());
    Box::new(move |rate, ch| {
        let runs = reg
            .rx_channel(plugin)
            .filter(|p| rate >= p.descriptor().min_sample_rate * 0.999)
            .map(|p| {
                let (min, max) = (p.descriptor().min_sample_rate, p.max_sample_rate());
                // As the session plans a channel: the largest integer factor that keeps the plugin's rate.
                let most = ((rate / min).floor() as usize).max(1);
                let factor = max.map_or(most, |m| ((rate / m).ceil() as usize).clamp(1, most));
                taps(ch)
                    .into_iter()
                    .filter_map(|t| {
                        let decoder = p.create(t.settings, rate / factor as f64).ok()?;
                        // The taps sit around the channel's centre, where the IQ is centred.
                        let nco = Nco::new(t.hz - ch.fc, rate);
                        Some(Run { hz: t.hz, tag: t.tag, nco, decim: Decimator::new(factor), ch: decoder, buf: Vec::new(), narrow: Vec::new(), events: Vec::new() })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Box::new(Decode { runs, summary, rate })
    })
}

/// Messages a scan sends its tab.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Msg {
    Note(String),
    Found(Value),
    /// Finished; why, if it failed.
    Done(Option<String>),
}

pub(crate) struct Run {
    pub stop: Arc<AtomicBool>,
    pub rx: Receiver<Msg>,
}

/// Every scan on this engine, by what it needs from the tab: data, so the browser's radio worker
/// can build the same plan.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ScanSpec {
    Dab,
    Dvbt,
    /// At the radio's rate (S/s).
    Cells(f64),
    Fpv,
    /// The digital voice survey from, to (Hz).
    Survey(f64, f64),
    /// A decoder card's band scan, with each band's plugin settings (by band index).
    Band(String, Vec<Value>),
    Fm,
}

impl ScanSpec {
    fn plan(self) -> Plan {
        match self {
            ScanSpec::Dab => super::dab::scan_plan(),
            ScanSpec::Dvbt => super::dvbt::scan_plan(),
            ScanSpec::Cells(rate) => super::cells::scan_plan(rate),
            ScanSpec::Fpv => super::fpv::fpv_plan(),
            ScanSpec::Survey(from, to) => super::dvscan::survey_plan(from, to),
            ScanSpec::Band(id, settings) => band_plan(&id, &settings),
            ScanSpec::Fm => fm_scan_plan(),
        }
    }
}

impl crate::engine::Spec for ScanSpec {
    type Msg = Msg;
    fn wire(self) -> crate::engine::JobSpec {
        crate::engine::JobSpec::Scan(self)
    }
    fn failed(why: String) -> Msg {
        Msg::Done(Some(why))
    }
    fn job(self, ctx: egui::Context, stop: Arc<AtomicBool>) -> (Receiver<Msg>, Box<dyn RadioJob>) {
        let mut scan = Scan { plan: self.plan(), seg: 0, sweeper: None, todo: None, listen: None, heard: false };
        crate::engine::tool(ctx, |e| Msg::Done(Some(e)), move |dev, budget, send| match scan.poll(dev, budget, &stop, send) {
            Ok(false) => None,
            Ok(true) => Some(Msg::Done(None)),
            Err(e) => Some(Msg::Done(Some(e.to_string()))),
        })
    }
}

impl App {
    /// Starts a scan on the radio; set its flag to stop it.
    pub(crate) fn start_scan(&mut self, spec: ScanSpec) -> Run {
        let (stop, rx) = self.rig.engine.start(&self.ctx, spec);
        Run { stop, rx }
    }
}

/// A decoder card's band scan: every band of the card, listening on the bands close together at
/// once; `settings` are each band's plugin settings, by band index. An unknown card scans nothing.
fn band_plan(id: &str, settings: &[Value]) -> Plan {
    let Some(&(id, dwell)) = BAND_SCANS.iter().find(|s| s.0 == id) else { return Plan::new(Vec::new(), Gate::Every, 0.0, whole(|_, _, _| None)) };
    let mut segments = Vec::new();
    for g in band_groups(id) {
        let (lo, hi) = g.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, b| (a.0.min(b.1.hz), a.1.max(b.1.hz)));
        let label = g.iter().map(|b| b.1.label.as_str()).collect::<Vec<_>>().join(", ");
        segments.push(Segment::new("", vec![Channel { label, fc: (lo + hi) / 2.0, bw: hi - lo + 50e3 }]));
    }
    let groups: Vec<Vec<(usize, String, f64, Value)>> = band_groups(id)
        .into_iter()
        .map(|g| g.into_iter().map(|(i, b)| (i, b.label.clone(), b.hz, settings.get(i).cloned().unwrap_or_else(|| json!({})))).collect())
        .collect();
    let taps = move |ch: &Channel| {
        groups
            .iter()
            .find(|g| g.iter().any(|b| (b.2 - ch.fc).abs() < ch.bw / 2.0))
            .map(|g| g.iter().map(|(i, label, hz, s)| Tap { hz: *hz, settings: s.clone(), tag: json!({ "band": i, "label": label }) }).collect())
            .unwrap_or_default()
    };
    let summary: fn(&[PluginEvent]) -> Option<Value> = match id {
        "pager" => |e| summary(e, "pager"),
        "acars" => |e| summary(e, "acars"),
        "ism" => |e| summary(e, "ism"),
        "zwave" => |e| summary(e, "zwave"),
        _ => |e| summary(e, "wmbus"),
    };
    let mut plan = Plan::new(segments, Gate::Every, dwell, decode(id, taps, summary));
    plan.beside = true;
    plan
}

/// The FM station list: sweeps 87.5–108 MHz, then listens 2 s on each station for its RDS name and
/// stereo pilot.
fn fm_scan_plan() -> Plan {
    let taps = |ch: &Channel| vec![Tap { hz: ch.fc, settings: json!({ "mode": "Wfm", "bandwidth_hz": 200e3 }), tag: json!({}) }];
    let station: fn(&[PluginEvent]) -> Option<Value> = |events| {
        let rds = events.iter().rev().find(|e| e.kind == "rds").map(|e| &e.payload);
        let stereo = events.iter().any(|e| e.kind == "level" && e.payload["stereo"] == true);
        let mut v = json!({ "ps": rds.and_then(|r| r["ps"].as_str()), "pi": rds.and_then(|r| r["pi"].as_str()), "stereo": stereo });
        crate::ui::sound::rds_drawable(&mut v);
        Some(v)
    };
    let mut plan = Plan::new(fm_plan(), Gate::Carrier(10.0), 2.0, decode("radio", taps, station));
    plan.beside = true;
    plan
}

/// The levels (dB) of the sweep bins within 45 % of `bw` around `fc`.
fn levels(rows: &[Row], fc: f64, bw: f64) -> Vec<f32> {
    rows.iter()
        .flat_map(|r| r.values.iter().enumerate().map(move |(k, &d)| (r.start_hz + k as f64 * r.step_hz, d)))
        .filter(|(f, _)| (f - fc).abs() < 0.45 * bw)
        .map(|x| x.1)
        .collect()
}

/// Mean power (dB) of levels.
fn mean_db(v: &[f32]) -> f64 {
    10.0 * (v.iter().map(|d| 10f64.powf(*d as f64 / 10.0)).sum::<f64>() / v.len().max(1) as f64).log10()
}

/// (power dBFS, flat) of the channel at `fc`, `bw` wide: its middle 90 % must sit 6 dB above the
/// sweep's noise floor and vary by less than 8 dB (10th to 90th percentile).
pub(crate) fn flat_top(rows: &[Row], fc: f64, bw: f64, floor: f32) -> (f64, bool) {
    let mut v = levels(rows, fc, bw);
    if v.len() < 8 {
        return (f64::NEG_INFINITY, false);
    }
    let mean = mean_db(&v);
    v.sort_by(f32::total_cmp);
    let (p10, p90) = (v[v.len() / 10], v[v.len() * 9 / 10]);
    (mean, p10 > floor + 6.0 && p90 - p10 < 8.0)
}

/// The channels with a carrier `db` above `floor` over at least half their width, each at least as
/// strong as its neighbours in the list (a wide station spills onto the raster points beside it).
pub(crate) fn carriers(rows: &[Row], channels: &[Channel], floor: f32, db: f32) -> Vec<(Channel, f64)> {
    let power: Vec<Option<f64>> = channels
        .iter()
        .map(|c| {
            let v = levels(rows, c.fc, c.bw);
            let busy = v.iter().filter(|&&d| d > floor + db).count();
            (v.len() >= 4 && busy * 2 >= v.len()).then(|| mean_db(&v))
        })
        .collect();
    let at = |i: usize| power.get(i).copied().flatten().unwrap_or(f64::NEG_INFINITY);
    (0..channels.len())
        .filter_map(|i| {
            let p = power[i]?;
            (p >= at(i.wrapping_sub(1)) && p >= at(i + 1)).then(|| (channels[i].clone(), p))
        })
        .collect()
}

struct Listen {
    ch: Channel,
    power: f64,
    tune: Option<Capture>,
    look: Box<dyn Look>,
    left: usize,
    nco: Option<Nco>,
    buf: Vec<Complex32>,
}

struct Scan {
    plan: Plan,
    /// The segment being swept or looked at.
    seg: usize,
    sweeper: Option<Sweeper>,
    /// The segment's channels still to look at, once swept.
    todo: Option<std::collections::VecDeque<(Channel, f64)>>,
    listen: Option<Listen>,
    /// This pass read something (a repeating scan stops if a whole pass could not).
    heard: bool,
}

impl Scan {
    /// Goes on with about `budget` samples; true once done.
    fn poll(&mut self, dev: &mut dyn Device, budget: usize, stop: &AtomicBool, send: &dyn Fn(Msg)) -> sdr_core::Result<bool> {
        let rate = dev.sample_rate();
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(true);
            }
            if let Some(l) = &mut self.listen {
                if let Some(c) = &mut l.tune {
                    if c.poll(dev, budget)?.is_none() {
                        return Ok(false);
                    }
                    l.tune = None;
                }
                // Short reads: the demo radio repeats its shortest schedules once per read at most.
                const CHUNK: usize = 16_384;
                let mut room = budget.max(CHUNK);
                while l.left > 0 {
                    let k = l.left.min(CHUNK).min(room);
                    l.buf.resize(k, Complex32::default());
                    let r = if k == 0 { 0 } else { dev.read(&mut l.buf)? };
                    if r == 0 {
                        return Ok(false);
                    }
                    l.buf.truncate(r);
                    if let Some(n) = &mut l.nco {
                        n.mix(&mut l.buf);
                    }
                    l.look.feed(&l.buf);
                    (l.left, room) = (l.left - r.min(l.left), room - r.min(room));
                }
                let Some(l) = self.listen.take() else { unreachable!() };
                for mut e in l.look.done() {
                    if e["freq_hz"].is_null() {
                        e["freq_hz"] = l.ch.fc.into();
                    }
                    if l.power.is_finite() {
                        e["power_db"] = ((l.power * 10.0).round() / 10.0).into();
                    }
                    send(Msg::Found(e));
                }
                self.heard = true;
                continue;
            }
            if let Some(todo) = &mut self.todo {
                let Some((ch, power)) = todo.pop_front() else {
                    (self.todo, self.seg) = (None, self.seg + 1);
                    continue;
                };
                send(Msg::Note(format!("Listening on {}…", ch.label)));
                // A quarter of the rate beside the channel, when the channel still fits in the span.
                let off = if self.plan.beside && ch.bw / 2.0 + rate / 4.0 < 0.45 * rate { rate / 4.0 } else { 0.0 };
                let look = (self.plan.detect)(rate, &ch);
                self.listen = Some(Listen {
                    // 50 ms to settle after the retune, then the dwell read as it comes.
                    tune: Some(Capture::new(ch.fc + off, 0).settle(0.05)),
                    nco: (off != 0.0).then(|| Nco::new(-off, rate)),
                    left: (rate * self.plan.dwell_s) as usize,
                    ch,
                    power,
                    look,
                    buf: Vec::new(),
                });
                continue;
            }
            let Some(seg) = self.plan.segments.get(self.seg) else {
                if self.plan.repeat && std::mem::take(&mut self.heard) {
                    self.seg = 0;
                    continue;
                }
                return Ok(true);
            };
            if matches!(self.plan.gate, Gate::Every) {
                self.todo = Some(seg.channels.iter().map(|c| (c.clone(), f64::NEG_INFINITY)).collect());
                continue;
            }
            if seg.from >= seg.to {
                self.seg += 1;
                continue;
            }
            let sw = match &mut self.sweeper {
                Some(sw) => sw,
                None => {
                    send(Msg::Note(seg.note.clone()));
                    self.sweeper.insert(Sweeper::new((self.plan.sweep)(seg.from, seg.to, rate), rate)?)
                }
            };
            match sw.poll(dev, budget) {
                Ok(None) => return Ok(false),
                Ok(Some(rows)) => {
                    let mut all: Vec<f32> = rows.iter().flat_map(|r| r.values.iter().copied()).collect();
                    all.sort_by(f32::total_cmp);
                    // The 5th percentile: still the noise in a band that is ~90 % full (DAB blocks
                    // have 176 kHz gaps between them).
                    let floor = all.get(all.len() / 20).copied().unwrap_or(-200.0);
                    let picked = match &self.plan.gate {
                        Gate::FlatTop => seg
                            .channels
                            .iter()
                            .filter_map(|c| {
                                let (power, flat) = flat_top(&rows, c.fc, c.bw, floor);
                                flat.then(|| (c.clone(), power))
                            })
                            .collect(),
                        Gate::Carrier(db) => carriers(&rows, &seg.channels, floor, *db),
                        Gate::Signals(f) => f(&rows, floor),
                        Gate::Every => unreachable!("not swept"),
                    };
                    self.heard = true;
                    self.todo = Some(picked.into());
                }
                // A radio that cannot tune to this band skips it rather than failing the whole scan.
                Err(_) => self.seg += 1,
            }
            self.sweeper = None;
        }
    }
}

/// A decoder card's band scan, or the FM station list: what it found and how far it is.
#[derive(Default)]
pub(crate) struct BandScan {
    pub(crate) found: Vec<Value>,
    run: Option<Run>,
    note: String,
}

impl BandScan {
    /// The flag that stops it, while it runs (`ui::radio_use`).
    pub(crate) fn scan_stop(&self) -> Option<&Arc<AtomicBool>> {
        self.run.as_ref().map(|r| &r.stop)
    }
}

/// Decoders whose card has a band scan, and how long it listens on each band (s): long enough for
/// the usual repeat interval of what is sent there.
pub(crate) const BAND_SCANS: [(&str, f64); 5] = [("pager", 12.0), ("acars", 21.0), ("ism", 20.0), ("zwave", 11.0), ("wmbus", 13.0)];

/// The FM broadcast raster, 87.5–108 MHz every 100 kHz.
fn fm_plan() -> Vec<Segment> {
    let channels = (875..=1080).map(|k| Channel { label: format!("{:.1} MHz", k as f64 / 10.0), fc: k as f64 * 1e5, bw: 100e3 }).collect();
    vec![Segment::new("Sweeping 87.5–108 MHz…", channels)]
}

/// Count of a decoder's own events, and up to three of the names they give (protocol, model, …).
fn summary(events: &[PluginEvent], kind: &str) -> Option<Value> {
    let own: Vec<&PluginEvent> = events.iter().filter(|e| e.kind == kind).collect();
    if own.is_empty() {
        return None;
    }
    let mut names: Vec<String> = Vec::new();
    for e in &own {
        let name = ["model", "protocol", "manufacturer", "mode"].iter().find_map(|k| e.payload[*k].as_str()).unwrap_or("").to_string();
        if !name.is_empty() && !names.contains(&name) && names.len() < 3 {
            names.push(name);
        }
    }
    Some(json!({ "count": own.len(), "names": names }))
}

/// One line of a band scan's list.
fn band_line(p: &Value) -> String {
    let n = p["count"].as_u64().unwrap_or(0);
    let names: Vec<&str> = p["names"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut s = format!("{} · {n} message{}", p["label"].as_str().unwrap_or(""), if n == 1 { "" } else { "s" });
    if !names.is_empty() {
        s += &format!(" · {}", names.join(", "));
    }
    s
}

/// One line of the FM station list: "100.2 MHz · RUSTSDR · stereo · -31 dB".
fn fm_line(p: &Value) -> String {
    let mut parts = vec![format!("{:.1} MHz", p["freq_hz"].as_f64().unwrap_or(0.0) / 1e6)];
    if let Some(ps) = p["ps"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(ps.to_string());
    }
    if p["stereo"] == true {
        parts.push("stereo".into());
    }
    if let Some(db) = p["power_db"].as_f64() {
        parts.push(format!("{db:.0} dB"));
    }
    parts.join(" · ")
}

/// Bands of a card grouped for listening at once: same preset, within 400 kHz of the group's first.
/// Bands needing their own fast rate ("all channels") are left out.
fn band_groups(id: &str) -> Vec<Vec<(usize, &'static sdr_catalog::DecoderBand)>> {
    let Some(d) = super::decoders::def(id) else { return Vec::new() };
    let mut groups: Vec<Vec<(usize, &'static sdr_catalog::DecoderBand)>> = Vec::new();
    for i in 0..d.bands().len() {
        let b = d.band(i);
        if b.preset == "all" {
            continue;
        }
        match groups.last_mut() {
            Some(g) if g[0].1.preset == b.preset && (g[0].1.hz - b.hz).abs() <= 400e3 => g.push((i, b)),
            _ => groups.push(vec![(i, b)]),
        }
    }
    groups
}

impl App {
    /// The radio at `min` S/s or more for a scan (the slowest rate it delivers without losses).
    fn scan_rate(&mut self, min: f64) {
        if self.rig.rate >= min * 0.999 {
            return;
        }
        let steady = self.rig.steady_rates();
        let at_least = |rates: &[f64]| rates.iter().copied().filter(|r| *r >= min * 0.999).reduce(f64::min);
        if let Some(r) = at_least(&steady).or_else(|| at_least(&self.rig.sample_rates)) {
            self.rig.engine.send(sdr_core::Command::SetSampleRate { hz: r });
            self.rig.rate = r;
        }
    }

    fn run_scan(&mut self, key: &'static str, spec: ScanSpec) {
        self.claim_radio(key);
        let run = self.start_scan(spec);
        let st = self.rig.dec.scans.entry(key).or_default();
        st.found.clear();
        st.note = "Starting…".into();
        st.run = Some(run);
    }

    /// A decoder card's band scan: every band of the card, listening on the bands close together at once.
    fn band_scan(&mut self, id: &'static str) {
        let settings = super::decoders::def(id).map(|d| (0..d.bands().len()).map(|i| self.scan_settings(id, d.band(i))).collect()).unwrap_or_default();
        // Room for a group of channels beside the centre spike.
        self.scan_rate(1e6);
        self.run_scan(id, ScanSpec::Band(id.into(), settings));
    }

    /// The plugin settings for a band, as the decoder gets them when started there.
    fn scan_settings(&self, id: &str, b: &sdr_catalog::DecoderBand) -> Value {
        let mut s = if id == "acars" {
            json!({ "mode": b.preset })
        } else if b.preset.is_empty() {
            json!({})
        } else {
            json!({ "preset": b.preset })
        };
        if let (Some(o), Some(extra)) = (s.as_object_mut(), b.settings.as_ref().and_then(Value::as_object)) {
            o.extend(extra.clone());
        }
        if matches!(id, "wmbus" | "zwave") {
            s["keys"] = self.key_settings(id);
        }
        s
    }

    /// Lists the FM broadcast stations ([`fm_scan_plan`]).
    fn fm_scan(&mut self) {
        self.scan_rate(1e6);
        self.run_scan("fm", ScanSpec::Fm);
    }

    /// Every frame (and for tabs in the background): band scan progress and finds.
    pub(crate) fn band_scans_poll(&mut self) {
        for st in self.rig.dec.scans.values_mut() {
            let Some(run) = &st.run else { continue };
            let msgs: Vec<Msg> = run.rx.try_iter().collect();
            for msg in msgs {
                match msg {
                    Msg::Note(n) => st.note = n,
                    Msg::Found(p) => st.found.push(p),
                    Msg::Done(err) => {
                        st.run = None;
                        let n = st.found.len();
                        st.note = err.unwrap_or_else(|| format!("Scan done: {n} found"));
                    }
                }
            }
        }
    }

    /// The scan button, its progress and what it found; `Some(i)` when a row was clicked.
    fn scan_rows(&mut self, ui: &mut egui::Ui, key: &'static str, hw: bool, button: &str, tip: &str, line: fn(&Value) -> String) -> Option<usize> {
        let running = self.rig.dec.scans.get(key).is_some_and(|s| s.run.is_some());
        let mut start = false;
        ui.horizontal(|ui| {
            if running {
                if ui.button("■  Stop scan").clicked()
                    && let Some(s) = self.rig.dec.scans.get(key).and_then(BandScan::scan_stop)
                {
                    s.store(true, Ordering::Relaxed);
                }
                ui.spinner();
            } else {
                start = ui.add_enabled(hw, egui::Button::new(button)).on_hover_text(tip).on_disabled_hover_text("Needs a radio (or the demo), not a recording").clicked();
            }
            if let Some(s) = self.rig.dec.scans.get(key) {
                ui.label(RichText::new(&s.note).small().color(theme::TEXT_DIM));
            }
        });
        if start {
            match key {
                "fm" => self.fm_scan(),
                _ => self.band_scan(key),
            }
        }
        let mut picked = None;
        for (i, p) in self.rig.dec.scans.get(key).map_or(&[][..], |s| &s.found[..]).iter().enumerate() {
            let resp = ui.add(egui::Label::new(RichText::new(line(p)).monospace().color(theme::GOOD)).sense(egui::Sense::click()));
            if resp.on_hover_text("Click to listen there").clicked() {
                picked = Some(i);
            }
        }
        picked
    }

    /// Under a decoder's card: scan its bands, and start the decoder on a band that had traffic.
    pub(crate) fn band_scan_card(&mut self, ui: &mut egui::Ui, id: &'static str, hw: bool) {
        let dwell = BAND_SCANS.iter().find(|s| s.0 == id).map_or(0.0, |s| s.1);
        ui.label(RichText::new("Band scan").strong());
        ui.add(egui::Label::new(RichText::new(format!("Listens {dwell:.0} s on each band of the list above (bands close together at once) and lists those where something was decoded. The radio is busy until it is done.")).small().color(theme::TEXT_DIM)).wrap());
        if let Some(i) = self.scan_rows(ui, id, hw, "🔍  Scan bands", "Visit every band of this decoder and count what is heard there", band_line) {
            let band = self.rig.dec.scans[id].found[i]["band"].as_u64().unwrap_or(0) as usize;
            self.rig.dec.band.insert(id, band);
            self.start_decoder(id);
        }
    }

    /// The Listen tab in broadcast FM: the station list.
    pub(crate) fn fm_stations(&mut self, ui: &mut egui::Ui) {
        let hw = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        theme::section(ui, "Station list");
        if let Some(i) = self.scan_rows(ui, "fm", hw, "🔍  Scan FM band", "Sweep 87.5–108 MHz and list every station with its name (RDS). The radio is busy for about half a minute.", fm_line) {
            let hz = self.rig.dec.scans["fm"].found[i]["freq_hz"].as_f64().unwrap_or(0.0);
            self.tune_to(hz);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    /// Every scan's spec builds its plan (in the worker too), and its finds cross whole.
    #[test]
    fn every_scan_spec_builds_its_plan() {
        let segments = |s: ScanSpec| s.plan().segments.len();
        assert_eq!(segments(ScanSpec::Dvbt), 2);
        assert_eq!(segments(ScanSpec::Fm), 1);
        assert_eq!(segments(ScanSpec::Survey(446e6, 446.2e6)), 1);
        assert!(segments(ScanSpec::Cells(3.84e6)) > segments(ScanSpec::Cells(2.4e6)), "n78 needs 3.84 MS/s");
        assert_eq!(segments(ScanSpec::Fpv), sdr_session::fpv::RANGES.len());
        assert_eq!(segments(ScanSpec::Dab), 1);
        assert_eq!(segments(ScanSpec::Band("pager".into(), Vec::new())), band_groups("pager").len());
        assert_eq!(segments(ScanSpec::Band("nope".into(), Vec::new())), 0, "an unknown card scans nothing");
        assert!(ScanSpec::Band("pager".into(), Vec::new()).plan().beside);
        crate::engine::assert_crosses(&Msg::Found(json!({ "freq_hz": 466.075e6, "power_db": -40.0 })));
        crate::engine::assert_crosses(&Msg::Done(None));
    }

    fn row(start_hz: f64, step_hz: f64, values: Vec<f32>) -> Row {
        Row { start_hz, step_hz, values, samples: 1, started: SystemTime::now(), ended: SystemTime::now() }
    }

    #[test]
    fn flat_top_finds_a_multiplex_and_rejects_a_spiky_channel() {
        let (fc, bw) = (10.0e6, 1.0e6);
        // 40 bins across 2 MHz on fc, all near -50 dB, well above a -100 dB floor → flat.
        let flat = row(fc - 1.0e6, 50_000.0, vec![-50.0; 40]);
        assert!(flat_top(&[flat], fc, bw, -100.0).1);
        // A channel that swings 60 dB bin to bin → not a flat multiplex.
        let spiky: Vec<f32> = (0..40).map(|i| if i % 2 == 0 { -40.0 } else { -100.0 }).collect();
        assert!(!flat_top(&[row(fc - 1.0e6, 50_000.0, spiky)], fc, bw, -100.0).1);
        // Too few bins in range → not flat.
        assert!(!flat_top(&[row(fc, 50_000.0, vec![-50.0; 3])], fc, bw, -100.0).1);
    }

    #[test]
    fn carriers_pick_the_station_not_its_skirts_or_a_narrow_signal() {
        // 99.8–100.6 MHz in 5 kHz bins: a 160 kHz station on 100.2 (stronger in its middle) and a
        // 5 kHz carrier on 99.9, over a -100 dB floor.
        let values: Vec<f32> = (0..160)
            .map(|k| {
                let f = 99.8e6 + k as f64 * 5e3;
                match (f - 100.2e6).abs() {
                    d if d < 40e3 => -40.0,
                    d if d < 80e3 => -55.0,
                    _ if (f - 99.9e6).abs() < 3e3 => -30.0,
                    _ => -100.0,
                }
            })
            .collect();
        let rows = [row(99.8e6, 5e3, values)];
        let plan = &fm_plan()[0].channels;
        let found: Vec<String> = carriers(&rows, plan, -100.0, 10.0).iter().map(|c| c.0.label.clone()).collect();
        assert_eq!(found, ["100.2 MHz"]);
        assert!(carriers(&rows, plan, -30.0, 10.0).is_empty(), "nothing above a high floor");
    }

    #[test]
    fn bands_close_together_are_heard_at_once() {
        let acars: Vec<Vec<usize>> = band_groups("acars").iter().map(|g| g.iter().map(|b| b.0).collect()).collect();
        // The three European ACARS channels, the four VDL2 channels, aero 1200 and aero 600.
        assert_eq!(acars, [vec![0, 1, 2], vec![3, 4, 5, 6], vec![7, 8], vec![9]]);
        // Z-Wave's "all channels" bands need their own rate: left out.
        assert!(band_groups("zwave").iter().flatten().all(|b| b.1.preset != "all"));
        assert!(band_groups("no such decoder").is_empty());
    }

    #[test]
    fn a_pager_burst_is_found_and_summarised() {
        // POCSAG 1200 from the pager plugin's own transmitter: 2-FSK ±4.5 kHz at 192 kHz, 20 kHz off centre.
        use sdr_ch_pager::synth::{message, transmission};
        let rate = 192_000.0;
        let bits = transmission(&[(1_234_567, message(1_234_567, 0, "0123", true))], &|_| 0);
        let mut ph = 0f64;
        let iq: Vec<Complex32> = std::iter::repeat_n(None, 20_000)
            .chain(bits.iter().flat_map(|&b| std::iter::repeat_n(Some(b), 160)))
            .chain(std::iter::repeat_n(None, 20_000))
            .map(|b| {
                let dev = match b {
                    Some(true) => -4.5e3,
                    Some(false) => 4.5e3,
                    None => 0.0,
                };
                ph += std::f64::consts::TAU * (20e3 + dev) / rate;
                Complex32::from_polar(0.5, ph as f32)
            })
            .collect();
        let mut detect = decode("pager", |ch| vec![Tap { hz: ch.fc + 20e3, settings: json!({}), tag: json!({ "label": "test" }) }], |e| summary(e, "pager"));
        let ch = Channel { label: "x".into(), fc: 0.0, bw: 50e3 };
        let mut look = detect(rate, &ch);
        look.feed(&iq);
        let found = look.done();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0]["count"].as_u64(), found[0]["label"].as_str(), found[0]["freq_hz"].as_f64()), (Some(1), Some("test"), Some(20e3)));
        // Silence: nothing listed.
        let mut look = detect(rate, &ch);
        look.feed(&vec![Complex32::default(); 192_000]);
        assert!(look.done().is_empty());
        assert_eq!(band_line(&json!({ "label": "DAPNET", "count": 2, "names": ["POCSAG"] })), "DAPNET · 2 messages · POCSAG");
    }
}
