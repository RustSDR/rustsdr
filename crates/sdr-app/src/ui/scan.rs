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
use sdr_core::{Complex32, Device, Narrow, PluginEvent};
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
    /// The mode a narrow radio ([`Narrow`]) is set to here ("USB", "LSB", "AM", "FM").
    pub mode: Option<&'static str>,
}

impl Segment {
    /// A band spanning its channels.
    pub(crate) fn new(note: impl Into<String>, channels: Vec<Channel>) -> Self {
        let from = channels.iter().map(|c| c.fc - c.bw / 2.0).fold(f64::INFINITY, f64::min);
        let to = channels.iter().map(|c| c.fc + c.bw / 2.0).fold(f64::NEG_INFINITY, f64::max);
        Self { note: note.into(), from, to, channels, mode: None }
    }

    /// A band with no channel plan: [`Gate::Signals`] finds them in the sweep.
    pub(crate) fn span(note: impl Into<String>, from: f64, to: f64) -> Self {
        Self { note: note.into(), from, to, channels: Vec::new(), mode: None }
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
    /// The plan instead for a narrow radio ([`Narrow`]): one channel per dial, each in its mode.
    pub narrow: Option<Box<Plan>>,
}

impl Plan {
    pub(crate) fn new(segments: Vec<Segment>, gate: Gate, dwell_s: f64, detect: Detect) -> Self {
        Self { segments, gate, dwell_s, detect, sweep: multiplex_sweep, beside: false, repeat: false, narrow: None }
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

/// Makes something of a decoder's events, or nothing.
type Summary = Arc<dyn Fn(&[PluginEvent]) -> Option<Value> + Send + Sync>;

/// A detector that runs channel plugin `plugin` on every tap of a channel at once, and lists each tap
/// whose events `summary` makes something of (tagged with the tap's `tag` fields and `freq_hz`).
/// `taps` gives a channel's taps.
pub(crate) fn decode(plugin: &'static str, taps: impl Fn(&Channel) -> Vec<Tap> + Send + 'static, summary: impl Fn(&[PluginEvent]) -> Option<Value> + Send + Sync + 'static) -> Detect {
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
        summary: Summary,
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
    let summary: Summary = Arc::new(summary);
    Box::new(move |rate, ch| {
        let runs = reg
            .rx_channel(plugin)
            .filter(|p| rate >= p.descriptor().min_sample_rate * 0.999)
            .map(|p| {
                taps(ch)
                    .into_iter()
                    .filter_map(|t| {
                        // As the session plans a channel.
                        let factor = sdr_plugin_api::decimation(p, &t.settings, rate);
                        let decoder = p.create(t.settings, rate / factor as f64).ok()?;
                        // The taps sit around the channel's centre, where the IQ is centred.
                        let nco = Nco::new(t.hz - ch.fc, rate);
                        Some(Run { hz: t.hz, tag: t.tag, nco, decim: Decimator::new(factor), ch: decoder, buf: Vec::new(), narrow: Vec::new(), events: Vec::new() })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Box::new(Decode { runs, summary: summary.clone(), rate })
    })
}

/// Messages a scan sends its tab.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Msg {
    Note(String),
    Found(Value),
    /// A channel or band the radio could not scan, and why.
    Skipped(String),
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
        let mut scan = Scan::new(self.plan());
        crate::engine::tool(ctx, |e| Msg::Done(Some(e)), move |dev, budget, send| match scan.poll(dev, budget, &stop, send) {
            Ok(false) => None,
            Ok(true) => Some(Msg::Done(None)),
            Err(e) => Some(Msg::Done(Some(why(&e).to_string()))),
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

/// A decoder card's band scan: every band of the card (and [`extra_bands`]), listening on the bands
/// close together at once; `settings` are each band's plugin settings, by band index. The HF
/// decoders' scans go round again until stopped (band hopping: only the dial changes). An unknown
/// card scans nothing.
fn band_plan(id: &str, settings: &[Value]) -> Plan {
    let Some(&(id, dwell)) = BAND_SCANS.iter().find(|s| s.0 == id) else { return Plan::new(Vec::new(), Gate::Every, 0.0, whole(|_, _, _| None)) };
    // The card's receiver width: a 2 MHz Bluetooth or Zigbee channel is listened to on the centre.
    let width = super::decoders::def(id).map_or(0.0, |d| d.bandwidth_hz).max(50e3);
    let (mut segments, mut groups) = (Vec::new(), Vec::new());
    for g in band_groups(id) {
        let (lo, hi) = g.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, b| (a.0.min(b.1.hz), a.1.max(b.1.hz)));
        let label = g.iter().map(|b| b.1.label.as_str()).collect::<Vec<_>>().join(", ");
        segments.push(Segment::new("", vec![Channel { label, fc: (lo + hi) / 2.0, bw: hi - lo + width }]));
        let bands: Vec<(usize, String, f64, Value)> = g.into_iter().map(|(i, b)| (i, b.label.clone(), b.hz, settings.get(i).cloned().unwrap_or_else(|| json!({})))).collect();
        groups.push(((lo + hi) / 2.0, bands));
    }
    // A group's channel is centred on it.
    let taps = move |ch: &Channel| {
        groups
            .iter()
            .find(|g| g.0 == ch.fc)
            .map(|g| g.1.iter().map(|(i, label, hz, s)| Tap { hz: *hz, settings: s.clone(), tag: json!({ "band": i, "label": label }) }).collect())
            .unwrap_or_default()
    };
    // Each decoder's events are of its own kind; SSTV's are pictures.
    let kind = if id == "sstv" { "picture" } else { id };
    let mut plan = Plan::new(segments, Gate::Every, dwell, decode(id, taps, move |e| summary(e, kind)));
    plan.beside = true;
    plan.repeat = HOPPING.contains(&id);
    plan.narrow = Some(Box::new(narrow_band_plan(id, settings, dwell, kind)));
    plan
}

/// [`band_plan`] for a narrow radio: each band on its own, its dial frequency on the radio's dial,
/// in the band's mode (the card's unless the band says), heard through the radio's passband as is.
fn narrow_band_plan(id: &'static str, settings: &[Value], dwell: f64, kind: &'static str) -> Plan {
    let card = super::decoders::def(id).map(|d| format!("{:?}", d.mode)).unwrap_or_default();
    let bands: Vec<(usize, &'static sdr_catalog::DecoderBand)> = scan_bands(id).into_iter().enumerate().filter(|b| b.1.preset != "all").collect();
    let segments = bands
        .iter()
        .map(|(_, b)| {
            let mut seg = Segment::new("", vec![Channel { label: b.label.clone(), fc: b.hz, bw: 3e3 }]);
            seg.mode = Some(narrow_mode(b.mode.as_deref().unwrap_or(&card)));
            seg
        })
        .collect();
    let taps: Vec<Tap> = bands.iter().map(|(i, b)| Tap { hz: b.hz, settings: settings.get(*i).cloned().unwrap_or_else(|| json!({})), tag: json!({ "band": i, "label": b.label }) }).collect();
    // The band whose dial the channel is.
    let taps = move |ch: &Channel| taps.iter().find(|t| t.hz == ch.fc).map(|t| Tap { hz: t.hz, settings: t.settings.clone(), tag: t.tag.clone() }).into_iter().collect();
    let mut plan = Plan::new(segments, Gate::Every, dwell, decode(id, taps, move |e| summary(e, kind)));
    plan.repeat = HOPPING.contains(&id);
    plan
}

/// A receiver mode ("Usb", "Lsb", "Nfm", …) as a narrow radio's: sideband modes stay, the FM
/// modes are FM, AM is AM, and everything else (CW, the data modes) is heard in USB.
pub(crate) fn narrow_mode(mode: &str) -> &'static str {
    match mode.to_ascii_lowercase().as_str() {
        "lsb" => "LSB",
        "am" => "AM",
        "nfm" | "wfm" | "fm" => "FM",
        _ => "USB",
    }
}

/// [`narrow_mode`] at the dial `hz` on the ATS-Mini: its VHF band (64 MHz up) is FM only, and FM
/// is VHF only, so below it FM becomes AM.
pub(crate) fn narrow_mode_at(mode: &str, hz: f64) -> &'static str {
    match narrow_mode(mode) {
        _ if hz >= 64e6 => "FM",
        "FM" => "AM",
        m => m,
    }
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
    (plan.beside, plan.sweep) = (true, fm_sweep);
    plan
}

/// [`multiplex_sweep`] averaged over 0.1 s per hop: 5 ms can catch a station in a quiet moment,
/// its FM too narrow to fill half its channel.
fn fm_sweep(from: f64, to: f64, rate: f64) -> SweepConfig {
    let mut cfg = multiplex_sweep(from, to, rate);
    cfg.integration = Integration::Seconds(0.1);
    cfg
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
    peaks(channels, &power)
}

/// The channels with a power, each at least as strong as its neighbours in the list.
fn peaks(channels: &[Channel], power: &[Option<f64>]) -> Vec<(Channel, f64)> {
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
    /// `None`: only the narrow radio's meter is read there.
    look: Option<Box<dyn Look>>,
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
    /// Why the first channel or band could not be scanned: the scan's error if nothing was.
    failed: Option<sdr_core::Error>,
    /// Whether the radio is narrow ([`Narrow`]); known from the first step, which has the radio.
    narrow: Option<bool>,
    /// A narrow radio's meter on each channel of the segment: level and SNR, dB.
    levels: Vec<(Channel, f64, Option<f64>)>,
}

/// An error's message without its kind.
fn why(e: &sdr_core::Error) -> &str {
    match e {
        sdr_core::Error::Device(m) | sdr_core::Error::InvalidArgument(m) | sdr_core::Error::NotFound(m) => m,
    }
}

impl Scan {
    fn new(plan: Plan) -> Self {
        Self { plan, seg: 0, sweeper: None, todo: None, listen: None, heard: false, failed: None, narrow: None, levels: Vec::new() }
    }

    /// A channel or band the radio could not scan: listed, and the scan's error if nothing was.
    fn skip(&mut self, what: &str, e: sdr_core::Error, send: &dyn Fn(Msg)) {
        send(Msg::Skipped(format!("{what}: {}", why(&e))));
        self.failed.get_or_insert(e);
    }

    /// Goes on with about `budget` samples; true once done.
    fn poll(&mut self, dev: &mut dyn Device, budget: usize, stop: &AtomicBool, send: &dyn Fn(Msg)) -> sdr_core::Result<bool> {
        let rate = dev.sample_rate();
        if self.narrow.is_none() {
            let narrow = Narrow::of(&dev.settings()).is_some();
            if narrow && let Some(p) = self.plan.narrow.take() {
                self.plan = *p;
            }
            self.narrow = Some(narrow);
        }
        let narrow = self.narrow == Some(true);
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(true);
            }
            if let Some(l) = &mut self.listen {
                if let Some(c) = &mut l.tune {
                    match c.poll(dev, budget) {
                        Ok(None) => return Ok(false),
                        Ok(Some(_)) => l.tune = None,
                        // A radio that cannot tune there skips the channel, as a sweep skips a band.
                        Err(e) => {
                            let label = l.ch.label.clone();
                            self.listen = None;
                            self.skip(&label, e, send);
                            continue;
                        }
                    }
                }
                if l.look.is_none() {
                    let Some(l) = self.listen.take() else { unreachable!() };
                    match Narrow::of(&dev.settings()).and_then(|n| Some((n.level_db?, n.snr_db))) {
                        Some((db, snr)) => {
                            self.levels.push((l.ch, db, snr));
                            self.heard = true;
                        }
                        None => self.skip(&l.ch.label, sdr_core::Error::Device("the radio does not say its signal level".into()), send),
                    }
                    continue;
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
                    if let Some(look) = &mut l.look {
                        look.feed(&l.buf);
                    }
                    (l.left, room) = (l.left - r.min(l.left), room - r.min(room));
                }
                let Some(l) = self.listen.take() else { unreachable!() };
                for mut e in l.look.map_or_else(Vec::new, |look| look.done()) {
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
                    if let Gate::Carrier(db) = self.plan.gate {
                        for v in narrow_carriers(std::mem::take(&mut self.levels), db) {
                            send(Msg::Found(v));
                        }
                    }
                    (self.todo, self.seg) = (None, self.seg + 1);
                    continue;
                };
                send(Msg::Note(format!("Listening on {}…", ch.label)));
                // A narrow radio's mode first, where it can go.
                if narrow
                    && let Some(m) = self.plan.segments.get(self.seg).and_then(|s| s.mode)
                    && let Err(e) = sdr_core::check_frequency(dev, ch.fc).and_then(|_| dev.set_settings(json!({ "narrow": { "set_mode": m } })))
                {
                    self.skip(&ch.label, e, send);
                    continue;
                }
                // A quarter of the rate beside the channel, when the channel still fits in the span
                // (a narrow radio hears only its dial).
                let off = if self.plan.beside && !narrow && ch.bw / 2.0 + rate / 4.0 < 0.45 * rate { rate / 4.0 } else { 0.0 };
                // A narrow radio's carriers come from its meter alone: its few kHz hold no more.
                let meter = narrow && matches!(self.plan.gate, Gate::Carrier(_));
                let look = (!meter).then(|| (self.plan.detect)(rate, &ch));
                self.listen = Some(Listen {
                    // 50 ms to settle after the retune (a narrow radio: until it is there), then
                    // the dwell read as it comes.
                    tune: Some(Capture::new(ch.fc + off, 0).settle(0.05)),
                    nco: (off != 0.0).then(|| Nco::new(-off, rate)),
                    left: if meter { 0 } else { (rate * self.plan.dwell_s) as usize },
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
                if self.heard {
                    return Ok(true);
                }
                let reason = self.failed.take().map_or("this radio has nothing to scan here".into(), |e| why(&e).to_string());
                return Err(sdr_core::Error::Device(format!("Nothing could be scanned: {reason}")));
            };
            let span = format!("{}–{}", sdr_core::format_hz(seg.from), sdr_core::format_hz(seg.to));
            if matches!(self.plan.gate, Gate::Every) || (narrow && matches!(self.plan.gate, Gate::Carrier(_))) {
                self.todo = Some(seg.channels.iter().map(|c| (c.clone(), f64::NEG_INFINITY)).collect());
                continue;
            }
            if narrow {
                self.seg += 1;
                self.skip(&span, sdr_core::Error::InvalidArgument(NARROW_WHY.into()), send);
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
                Err(e) => {
                    self.seg += 1;
                    self.skip(&span, e, send);
                }
            }
            self.sweeper = None;
        }
    }
}

/// What a band scan does on a narrow radio.
const NARROW_BANDS: &str = "This radio hears only a few kHz at its dial: the scan tunes it to each band's dial in the band's mode and waits until it is there. Slow: about 1–2 s per band, longer when the radio changes band or mode. Bands outside its range are skipped.";
/// What the FM station list does on a narrow radio.
const NARROW_FM: &str = "This radio hears only a few kHz at its dial: the scan steps its dial 100 kHz at a time and reads its own signal meter (level and SNR), no station names. Slow: about 1–2 s per step, some minutes for the band.";
/// Why a tool that needs a wide view of the band does not run on a narrow radio.
pub(crate) const NARROW_WHY: &str = "needs a wideband radio: this one hears only a few kHz at its dial";
/// [`NARROW_WHY`] as a button's tip.
pub(crate) const NARROW_TIP: &str = "Needs a wideband radio: this one hears only a few kHz at its dial";

/// A narrow radio's stations from its meter on each channel: `db` above the band's floor (its 5th
/// percentile) and at least as strong as the channels beside them.
fn narrow_carriers(levels: Vec<(Channel, f64, Option<f64>)>, db: f32) -> Vec<Value> {
    let mut all: Vec<f64> = levels.iter().map(|l| l.1).collect();
    all.sort_by(f64::total_cmp);
    let floor = all.get(all.len() / 20).copied().unwrap_or(0.0);
    let power: Vec<Option<f64>> = levels.iter().map(|l| (l.1 > floor + db as f64).then_some(l.1)).collect();
    let channels: Vec<Channel> = levels.iter().map(|l| l.0.clone()).collect();
    peaks(&channels, &power)
        .into_iter()
        .map(|(ch, p)| {
            let snr = levels.iter().find(|l| l.0.fc == ch.fc).and_then(|l| l.2);
            json!({ "freq_hz": ch.fc, "power_db": p, "snr_db": snr })
        })
        .collect()
}

/// A decoder card's band scan, or the FM station list: what it found and how far it is.
#[derive(Default)]
pub(crate) struct BandScan {
    pub(crate) found: Vec<Value>,
    run: Option<Run>,
    note: String,
    /// Bands the radio could not scan, and why.
    skipped: Vec<String>,
}

impl BandScan {
    /// The flag that stops it, while it runs (`ui::radio_use`).
    pub(crate) fn scan_stop(&self) -> Option<&Arc<AtomicBool>> {
        self.run.as_ref().map(|r| &r.stop)
    }
}

/// Decoders whose card has a band scan, and how long it listens on each band (s): long enough for
/// the usual repeat interval of what is sent there (whole FT8 and JS8 periods, a whole WSPR slot,
/// a whole SSTV picture).
pub(crate) const BAND_SCANS: [(&str, f64); 16] = [
    ("pager", 12.0),
    ("acars", 21.0),
    ("ism", 20.0),
    ("zwave", 11.0),
    ("wmbus", 13.0),
    ("lora", 30.0),
    ("ble_adv", 3.0),
    ("zigbee", 8.0),
    ("nrf24", 2.0),
    ("ft8", 32.0),
    ("wspr", 242.0),
    ("js8", 32.0),
    ("rtty", 30.0),
    ("sstv", 120.0),
    ("navtex", 60.0),
    ("dsc", 60.0),
];

/// Band scans that hop round their bands until stopped, listing the latest round.
const HOPPING: [&str; 7] = ["ft8", "wspr", "js8", "rtty", "sstv", "navtex", "dsc"];

/// Channels a card's band scan visits besides the card's bands: LoRaWAN's eight EU868 channels
/// (SF7, the public sync word; frame headers only), and the Zigbee and nRF24 (0–125, 2400–2525
/// MHz; at the rate of the band picked on the card, see [`App::band_scan`]) channels the card
/// leaves out.
fn extra_bands(id: &str) -> &'static [sdr_catalog::DecoderBand] {
    static EXTRA: std::sync::OnceLock<[Vec<sdr_catalog::DecoderBand>; 3]> = std::sync::OnceLock::new();
    let [lora, zigbee, nrf24] = EXTRA.get_or_init(|| {
        let band = |label: String, hz: f64, settings: Option<Value>| sdr_catalog::DecoderBand { label, hz, about: String::new(), preset: String::new(), mode: None, bandwidth_hz: None, sample_rate_hz: None, settings };
        let lorawan = json!({ "preset": null, "sf": 7, "bw_hz": 125e3, "sync_word": 0x34 });
        let card = |id| -> Vec<f64> { super::decoders::def(id).map(|d| d.bands().iter().map(|b| b.1).collect()).unwrap_or_default() };
        let (card, nrf) = (card("zigbee"), card("nrf24"));
        [
            (0..8).map(|k| 867.1e6 + k as f64 * 200e3).map(|hz| band(format!("LoRaWAN EU868 · {:.1} MHz", hz / 1e6), hz, Some(lorawan.clone()))).collect(),
            (11..=26).map(|c| (c, 2405e6 + (c - 11) as f64 * 5e6)).filter(|(_, hz)| !card.contains(hz)).map(|(c, hz)| band(format!("Channel {c} · {:.0} MHz", hz / 1e6), hz, None)).collect(),
            (0..=125).map(|c| (c, 2400e6 + c as f64 * 1e6)).filter(|(_, hz)| !nrf.contains(hz)).map(|(c, hz)| band(format!("Channel {c} · {:.0} MHz", hz / 1e6), hz, None)).collect(),
        ]
    });
    match id {
        "lora" => lora,
        "zigbee" => zigbee,
        "nrf24" => nrf24,
        _ => &[],
    }
}

/// The FM broadcast raster, 87.5–108 MHz every 100 kHz.
fn fm_plan() -> Vec<Segment> {
    let channels = (875..=1080).map(|k| Channel { label: format!("{:.1} MHz", k as f64 / 10.0), fc: k as f64 * 1e5, bw: 100e3 }).collect();
    vec![Segment::new("Sweeping 87.5–108 MHz…", channels)]
}

/// Count of a decoder's own events, and up to three of the names they give (protocol, model, …). A
/// finished picture is not counted again.
fn summary(events: &[PluginEvent], kind: &str) -> Option<Value> {
    let own: Vec<&PluginEvent> = events.iter().filter(|e| e.kind == kind && e.payload["status"] != "done").collect();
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
    if let Some(snr) = p["snr_db"].as_f64() {
        parts.push(format!("SNR {snr:.0} dB"));
    }
    parts.join(" · ")
}

/// Bands of a card (then its [`extra_bands`], numbered on) grouped for listening at once: same
/// preset, within 400 kHz of the group's first. Bands needing their own fast rate ("all channels")
/// are left out.
fn band_groups(id: &str) -> Vec<Vec<(usize, &'static sdr_catalog::DecoderBand)>> {
    let mut groups: Vec<Vec<(usize, &'static sdr_catalog::DecoderBand)>> = Vec::new();
    for (i, b) in scan_bands(id).into_iter().enumerate() {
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

/// The nRF24 scan's channels beyond the card's `card` bands at the rate `preset` picked on the card.
fn nrf24_rate(settings: &mut [Value], card: usize, preset: &str) {
    for s in settings.iter_mut().skip(card) {
        s["preset"] = json!(preset);
    }
}

/// A card's bands, then its [`extra_bands`].
fn scan_bands(id: &str) -> Vec<&'static sdr_catalog::DecoderBand> {
    let Some(d) = super::decoders::def(id) else { return Vec::new() };
    (0..d.bands().len()).map(|i| d.band(i)).filter(|b| !slow_slots(&b.preset)).chain(extra_bands(id)).collect()
}

/// FST4's, JT65's and JT9's slots outlast the FT8 card's dwell, and MSK144 waits for meteors: their
/// bands (last on the card) are not scanned.
fn slow_slots(preset: &str) -> bool {
    preset.starts_with("FST4") || preset.starts_with("JT") || preset == "MSK144"
}

impl App {
    /// The open radio, when it is a narrow one ([`Narrow`]).
    pub(crate) fn narrow(&self) -> Option<Narrow> {
        Narrow::of(&self.rig.dev_settings)
    }

    /// What sweeping `lo..hi` takes on a narrow radio ([`sdr_session::sweep::narrow_steps`]).
    pub(crate) fn narrow_sweep_note(&self, lo: f64, hi: f64) -> Option<String> {
        let n = self.narrow()?;
        let (step, count) = sdr_session::sweep::narrow_steps(lo, hi, &n);
        // About 1.5 s a step: the radio retunes, then its audio settles.
        let secs = count as f64 * 1.5;
        let time = if secs < 120.0 { format!("{secs:.0} s") } else { format!("{:.0} min", secs / 60.0) };
        Some(format!("This radio hears only a few kHz at its dial: a sweep steps it {count} times, {} apart, and reads its own signal meter at each step. Slow: about 1–2 s per step, so about {time} a sweep.", sdr_core::format_hz(step)))
    }

    /// Why a scan button is off: no radio (a recording), or one too narrow for that scan.
    pub(crate) fn no_scan_why(&self) -> &'static str {
        if self.narrow().is_some() { NARROW_TIP } else { "Needs a radio (or the demo), not a recording" }
    }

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
        st.skipped.clear();
        st.note = "Starting…".into();
        st.run = Some(run);
    }

    /// A decoder card's band scan: every band of the card, listening on the bands close together at once.
    fn band_scan(&mut self, id: &'static str) {
        let mut settings: Vec<Value> = scan_bands(id).into_iter().map(|b| self.scan_settings(id, b)).collect();
        let mut rate = crate::plugins::min_rate(id).max(1e6);
        if id == "nrf24"
            && let Some(d) = super::decoders::def(id)
        {
            let picked = d.band(*self.rig.dec.band.get(id).unwrap_or(&0));
            nrf24_rate(&mut settings, d.bands().len(), &picked.preset);
            // 8 MS/s for the card's 2 Mbit/s bands when the radio has it.
            rate = d.bands().iter().enumerate().filter_map(|(i, _)| d.band(i).sample_rate_hz).fold(rate, f64::max);
        }
        // Room for a group of channels beside the centre spike, and the decoder's own rate
        // (Bluetooth and Zigbee: 4 MS/s, a HackRF). A narrow radio's rate is its own.
        if self.narrow().is_none() {
            self.scan_rate(rate);
        }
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
        if self.narrow().is_none() {
            self.scan_rate(1e6);
        }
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
                    Msg::Skipped(s) => {
                        if !st.skipped.contains(&s) {
                            st.skipped.push(s);
                        }
                    }
                    // A hopping scan's band again: its latest round replaces the one before.
                    Msg::Found(p) => match st.found.iter_mut().find(|f| f["label"].is_string() && f["label"] == p["label"]) {
                        Some(f) => *f = p,
                        None => st.found.push(p),
                    },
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
        if let Some(s) = self.rig.dec.scans.get(key).filter(|s| !s.skipped.is_empty()) {
            ui.add(egui::Label::new(RichText::new(format!("Skipped {}", s.skipped.join("; "))).small().color(theme::WARN)).wrap());
        }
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
        let more = match id {
            "lora" => " and the eight LoRaWAN channels of EU868 (frame headers only)",
            "zigbee" => " and every other Zigbee channel, 11 to 26",
            "nrf24" => " and every other nRF24 channel, 0 to 125 (2400–2525 MHz), at the rate of the band picked above",
            _ => "",
        };
        let note = if HOPPING.contains(&id) {
            format!("Hops round the bands of the list above, {dwell:.0} s on each, until you stop it, and lists what was decoded on each band in the latest round. Only the dial changes: nothing is sent. The radio is busy meanwhile.")
        } else {
            format!("Listens {dwell:.0} s on each band of the list above{more} (bands close together at once) and lists those where something was decoded. The radio is busy until it is done.")
        };
        // What it does is on the ℹ: the card already says enough.
        ui.horizontal(|ui| {
            ui.label(RichText::new("Band scan").strong());
            ui.label(RichText::new("Find which of these bands are busy now").small().color(theme::TEXT_DIM));
            ui.label(RichText::new("ℹ").color(theme::TEXT_FAINT)).on_hover_text(&note);
        });
        if self.narrow().is_some() {
            ui.add(egui::Label::new(RichText::new(NARROW_BANDS).small().color(theme::WARN)).wrap());
        }
        if let Some(i) = self.scan_rows(ui, id, hw, "🔍  Scan bands", "Visit every band of this decoder and count what is heard there", band_line) {
            let found = &self.rig.dec.scans[id].found[i];
            let (band, hz) = (found["band"].as_u64().unwrap_or(0) as usize, found["freq_hz"].as_f64().unwrap_or(0.0));
            if band < super::decoders::def(id).map_or(0, |d| d.bands().len()) {
                self.rig.dec.band.insert(id, band);
                self.start_decoder(id);
            } else {
                // A channel the card does not list: tuned there.
                self.tune_to(hz);
            }
        }
    }

    /// The Listen tab in broadcast FM: the station list.
    pub(crate) fn fm_stations(&mut self, ui: &mut egui::Ui) {
        let hw = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        if !theme::fold(ui, "Station list", "Every FM station the scan found, with its name; click one to tune there") {
            return;
        }
        if self.narrow().is_some() {
            ui.add(egui::Label::new(RichText::new(NARROW_FM).small().color(theme::WARN)).wrap());
        }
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

    /// The FM sweep lists every demo station at any moment of their music; 20 spectra (5 ms) per
    /// hop missed two or three of them at these times.
    #[test]
    fn fm_sweep_finds_every_demo_station() {
        let seg = &fm_plan()[0];
        for t in [1.85, 5.92, 11.84] {
            let mut dev = sdr_dev_demo::DemoDevice::at(1e9 + t);
            let rows = Sweeper::new(fm_sweep(seg.from, seg.to, 2.048e6), 2.048e6).unwrap().sweep(&mut dev).unwrap();
            let mut all: Vec<f32> = rows.iter().flat_map(|r| r.values.iter().copied()).collect();
            all.sort_by(f32::total_cmp);
            assert_eq!(carriers(&rows, &seg.channels, all[all.len() / 20], 10.0).len(), 12, "at {t} s");
        }
    }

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

    /// LoRa adds EU868's LoRaWAN channels, Zigbee visits all sixteen channels, Bluetooth its three
    /// advertising channels at the decoders' 4 MS/s; the HF decoders hop round their dials until stopped.
    #[test]
    fn lora_ble_zigbee_and_hf_scans_plan_their_channels() {
        let plan = |id: &str| ScanSpec::Band(id.into(), Vec::new()).plan();
        let card = |id: &str| super::super::decoders::def(id).unwrap().bands().len();
        let lorawan: Vec<Vec<usize>> = band_groups("lora").iter().filter(|g| g[0].0 >= card("lora")).map(|g| g.iter().map(|b| b.0 - card("lora")).collect()).collect();
        assert_eq!(lorawan, [vec![0, 1, 2], vec![3, 4, 5], vec![6, 7]], "400 kHz to a group");
        assert_eq!(extra_bands("lora")[5].label, "LoRaWAN EU868 · 868.1 MHz");
        assert_eq!(extra_bands("lora")[0].settings.as_ref().unwrap()["sync_word"], 0x34);
        let mut zigbee: Vec<f64> = band_groups("zigbee").iter().flatten().map(|b| b.1.hz).collect();
        zigbee.sort_by(f64::total_cmp);
        assert_eq!(zigbee, (11..=26).map(|c| 2405e6 + (c - 11) as f64 * 5e6).collect::<Vec<_>>());
        let (z, ble) = (plan("zigbee"), plan("ble_adv"));
        assert_eq!((z.segments.len(), ble.segments.len()), (16, 3));
        // 2 MHz wide: no room beside the centre at 4 MS/s.
        assert!(z.segments.iter().chain(&ble.segments).all(|s| s.channels[0].bw >= 2e6));
        assert_eq!((crate::plugins::min_rate("zigbee"), crate::plugins::min_rate("ble_adv")), (4e6, 4e6));
        for id in HOPPING {
            let p = plan(id);
            assert!(p.repeat && p.segments.len() == band_groups(id).len() && p.segments.len() > 1 && p.dwell_s >= 30.0, "{id}");
        }
        assert!(!z.repeat && !plan("lora").repeat && !plan("pager").repeat);
        assert!(extra_bands("pager").is_empty());
    }

    /// The nRF24 scan steps the radio over channels 0–125 one at a time (the card's own bands at
    /// their rates, the rest at the rate picked), and lists a channel where frames were heard.
    #[test]
    fn nrf24_scan_steps_every_channel() {
        let card = super::super::decoders::def("nrf24").unwrap().bands().len();
        let mut hz: Vec<f64> = scan_bands("nrf24").iter().map(|b| b.hz).collect();
        hz.sort_by(f64::total_cmp);
        hz.dedup();
        assert_eq!(hz, (0..=125).map(|c| 2400e6 + c as f64 * 1e6).collect::<Vec<_>>());
        // As the card's scan settings: each card band its own rate, the other channels none yet.
        let mut settings: Vec<Value> = scan_bands("nrf24").iter().map(|b| json!({ "preset": b.preset })).collect();
        nrf24_rate(&mut settings, card, "1M");
        assert_eq!((&settings[0]["preset"], &settings[card]["preset"]), (&json!("250k"), &json!("1M")));
        let mut plan = ScanSpec::Band("nrf24".into(), settings).plan();
        assert_eq!(plan.segments.len(), scan_bands("nrf24").len(), "one channel a step");
        assert!(!plan.repeat);
        // Channel 76 at 250 kbit/s (the card's first band): the demo's MySensors node every 4 s.
        let seg = plan.segments.iter().find(|s| s.channels[0].label.starts_with("Channel 76 · 2476 MHz · 250")).unwrap();
        let ch = Channel { label: seg.channels[0].label.clone(), fc: seg.channels[0].fc, bw: seg.channels[0].bw };
        let rate = 2e6;
        let mut dev = sdr_dev_demo::DemoDevice::at(1.0);
        dev.set_sample_rate(rate).unwrap();
        dev.set_frequency(ch.fc).unwrap();
        let mut look = (plan.detect)(rate, &ch);
        let mut buf = vec![Complex32::default(); 20_000];
        for _ in 0..(4.5 * rate / buf.len() as f64) as usize {
            dev.read(&mut buf).unwrap();
            look.feed(&buf);
        }
        let found = look.done();
        assert!(found.iter().any(|f| f["label"].as_str().unwrap().starts_with("Channel 76") && f["count"].as_u64() >= Some(1) && f["names"][0] == "MySensors"), "{found:?}");
    }

    /// Answers at 50 MHz and fails to tune anywhere else; reads silence.
    struct Low(sdr_core::DeviceInfo, f64);
    impl Device for Low {
        fn info(&self) -> &sdr_core::DeviceInfo {
            &self.0
        }
        fn sample_rate(&self) -> f64 {
            100e3
        }
        fn set_sample_rate(&mut self, _: f64) -> sdr_core::Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.1
        }
        fn set_frequency(&mut self, hz: f64) -> sdr_core::Result<()> {
            self.1 = hz;
            if hz < 100e6 { Ok(()) } else { Err(sdr_core::Error::Device("out of range".into())) }
        }
        fn read(&mut self, buf: &mut [Complex32]) -> sdr_core::Result<usize> {
            buf.fill(Complex32::default());
            Ok(buf.len())
        }
    }

    /// A channel the radio cannot tune to is skipped; a scan that could tune nowhere fails.
    #[test]
    fn a_channel_out_of_reach_is_skipped() {
        let run = |mhz: &[f64]| {
            let channels = mhz.iter().map(|m| Channel { label: format!("{m}"), fc: m * 1e6, bw: 10e3 }).collect();
            let plan = Plan::new(vec![Segment::new("", channels)], Gate::Every, 0.01, whole(|_, _, ch| Some(json!({ "label": ch.label }))));
            let mut scan = Scan::new(plan);
            let mut dev = Low(sdr_core::DeviceInfo { driver: String::new(), id: String::new(), label: String::new() }, 0.0);
            let found = std::cell::RefCell::new(Vec::new());
            let send = |m: Msg| {
                if let Msg::Found(v) = m {
                    found.borrow_mut().push(v["label"].as_str().unwrap_or("").to_string());
                }
            };
            let done = (0..100).find_map(|_| scan.poll(&mut dev, 10_000, &AtomicBool::new(false), &send).map(|d| d.then_some(())).transpose());
            (done.map(|d| d.map_err(|e| why(&e).to_string())), found.into_inner())
        };
        assert_eq!(run(&[50.0, 500.0, 60.0]), (Some(Ok(())), vec!["50".to_string(), "60".to_string()]));
        // Nothing reachable: the scan ends with why, not with nothing found.
        assert_eq!(run(&[500.0]), (Some(Err("Nothing could be scanned: out of range".into())), Vec::<String>::new()));
        assert_eq!(run(&[]), (Some(Err("Nothing could be scanned: this radio has nothing to scan here".into())), Vec::<String>::new()));
    }

    /// A narrow radio at 10 kS/s with the ATS-Mini's range: 0.2 s to arrive after each retune, its
    /// meter 40 on 100.2 MHz and 30 beside it, 20 elsewhere; it keeps every dial and mode asked for.
    struct Dial(sdr_core::DeviceInfo, f64, u64, Vec<f64>, Vec<String>);
    impl Device for Dial {
        fn info(&self) -> &sdr_core::DeviceInfo {
            &self.0
        }
        fn sample_rate(&self) -> f64 {
            10e3
        }
        fn set_sample_rate(&mut self, _: f64) -> sdr_core::Result<()> {
            Err(sdr_core::Error::InvalidArgument("fixed".into()))
        }
        fn frequency(&self) -> f64 {
            self.1
        }
        fn set_frequency(&mut self, hz: f64) -> sdr_core::Result<()> {
            sdr_core::check_frequency(self, hz)?;
            (self.1, self.2) = (hz, 0);
            self.3.push(hz);
            Ok(())
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            vec![(150e3, 30e6), (64e6, 108e6)]
        }
        fn settings(&self) -> Value {
            let level = match ((self.1 - 100.2e6) / 1e5).round().abs() {
                0.0 => 40,
                1.0 => 30,
                _ => 20,
            };
            json!({ "narrow": { "passband_hz": [0.0, 3000.0], "tuning": self.2 < 2_000, "level_db": level, "snr_db": level - 15 } })
        }
        fn set_settings(&mut self, v: Value) -> sdr_core::Result<()> {
            self.4.push(v["narrow"]["set_mode"].as_str().unwrap_or("").into());
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> sdr_core::Result<usize> {
            buf.fill(Complex32::default());
            self.2 += buf.len() as u64;
            Ok(buf.len())
        }
    }

    /// Runs `plan` on a [`Dial`] to the end: (its error, what it found, what it skipped, the radio).
    fn on_dial(plan: Plan) -> (Option<String>, Vec<Value>, Vec<String>, Dial) {
        let mut scan = Scan::new(plan);
        let mut dev = Dial(sdr_core::DeviceInfo { driver: String::new(), id: String::new(), label: "ATS-Mini".into() }, 7e6, 0, Vec::new(), Vec::new());
        let (found, skipped) = (std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let send = |m: Msg| match m {
            Msg::Found(v) => found.borrow_mut().push(v),
            Msg::Skipped(s) => skipped.borrow_mut().push(s),
            _ => {}
        };
        let err = loop {
            match scan.poll(&mut dev, 10_000, &AtomicBool::new(false), &send) {
                Ok(false) => continue,
                Ok(true) => break None,
                Err(e) => break Some(why(&e).to_string()),
            }
        };
        (err, found.into_inner(), skipped.into_inner(), dev)
    }

    /// On a narrow radio a band scan tunes each band's own dial in its mode (no grouping, nothing
    /// beside), skips the bands out of its range with why, and the FM list comes from its meter.
    #[test]
    fn a_narrow_radio_scans_each_dial_and_reads_its_meter() {
        // The narrow plans of the card scans: one channel per band, on the band's dial, in its mode.
        let ft8 = ScanSpec::Band("ft8".into(), Vec::new()).plan().narrow.unwrap();
        let bands = super::super::decoders::def("ft8").unwrap().bands().iter().filter(|b| !slow_slots(b.3)).count();
        assert_eq!(ft8.segments.len(), bands);
        assert!(!ft8.beside && ft8.repeat && ft8.segments.iter().all(|s| s.mode == Some("USB") && s.channels.len() == 1));
        assert_eq!(ft8.segments[0].channels[0].fc, 7.074e6);
        let sstv = ScanSpec::Band("sstv".into(), Vec::new()).plan().narrow.unwrap();
        let mode = |hz: f64| sstv.segments.iter().find(|s| s.channels[0].fc == hz).and_then(|s| s.mode);
        assert_eq!((mode(7.171e6), mode(7.165e6), mode(145.5e6)), (Some("USB"), Some("LSB"), Some("FM")));

        // A plan whose narrow version visits 7.040 LSB, 50 MHz (out of reach) and 14.080 USB.
        let seg = |hz: f64, mode| {
            let mut s = Segment::new("", vec![Channel { label: format!("{hz}"), fc: hz, bw: 3e3 }]);
            s.mode = Some(mode);
            s
        };
        let heard = |_: &[Complex32], _: f64, ch: &Channel| Some(json!({ "label": ch.label }));
        let mut plan = Plan::new(vec![Segment::new("", vec![Channel { label: "group".into(), fc: 10e6, bw: 8e6 }])], Gate::Every, 0.1, whole(heard));
        plan.beside = true;
        plan.narrow = Some(Box::new(Plan::new(vec![seg(7.04e6, "LSB"), seg(50e6, "USB"), seg(14.08e6, "USB")], Gate::Every, 0.1, whole(heard))));
        let (err, found, skipped, dev) = on_dial(plan);
        assert_eq!(err, None);
        assert_eq!(found.iter().map(|v| v["freq_hz"].as_f64().unwrap()).collect::<Vec<_>>(), [7.04e6, 14.08e6]);
        assert_eq!(dev.3, [7.04e6, 14.08e6], "tuned on each dial, nothing beside");
        assert_eq!(dev.4, ["LSB", "USB"], "no mode change for a band out of reach");
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].starts_with("50000000: 50 MHz is not possible on ATS-Mini"), "{skipped:?}");

        // The FM list: the dial stepped across the band, the station is the strongest of its
        // neighbours well above the floor; its level and SNR are listed.
        let (err, found, _, dev) = on_dial(ScanSpec::Fm.plan());
        assert_eq!((err, dev.3.len()), (None, 206));
        assert_eq!(found, [json!({ "freq_hz": 100.2e6, "power_db": 40.0, "snr_db": 25.0 })]);
        assert_eq!(fm_line(&found[0]), "100.2 MHz · 40 dB · SNR 25 dB");

        // Scans that need a wide view skip their bands with why, and end with it.
        let (err, ..) = on_dial(ScanSpec::Dab.plan());
        assert_eq!(err.as_deref(), Some(format!("Nothing could be scanned: {NARROW_WHY}").as_str()));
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
