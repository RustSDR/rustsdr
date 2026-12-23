//! Browser: the engine in a dedicated Web Worker, so the page only draws (docs/specs/web-worker.md).
//! The page side ([`Remote`]) posts [`ToWorker`] batches and calls the app's taps, recorders and
//! history as their data comes back; the worker side ([`run_worker`]) steps the engine and the
//! radio jobs every 5 ms.

use super::wire::{self, Chan, FromWorker, IqTo, Sub, ToWorker, Wire};
use super::{FlowRun, JobSpec, Loans, Master, Mixed, Spec};
use crate::ui::watch::Ranges;
use sdr_audio::Producer;
use sdr_core::{Complex32, DeviceInfo, Event};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use sdr_dev_file::FileDevices;
use sdr_session::{AudioSink, AudioSource, ChannelAudio, ChannelsSink, Engine, IqTap};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

/// The worker script Trunk writes next to the page (`index.html`, `data-loader-shim`).
const SCRIPT: &str = "./sdr-worker_loader.js";
/// Unread batches (5 ms apart) before the page keeps only the newest spectra, as on the desktop.
const MAX_WAITING: usize = 200;
/// Sound handed to the worker's player ahead of time, seconds.
const PLAY_AHEAD_S: f64 = 0.25;

/// Whether this page runs the engine in a worker: unless opened with `?noworker`.
pub(super) fn wanted() -> bool {
    !web_sys::window().and_then(|w| w.location().search().ok()).is_some_and(|q| q.trim_start_matches('?').split('&').any(|p| p == "noworker"))
}

fn to_js(w: Wire) -> (js_sys::Array, js_sys::Array) {
    let (msg, transfer) = (js_sys::Array::new(), js_sys::Array::new());
    msg.push(&JsValue::from_str(&w.head));
    for b in w.blocks {
        let a = js_sys::Uint8Array::from(&b[..]);
        transfer.push(&a.buffer());
        msg.push(&a);
    }
    (msg, transfer)
}

fn post(worker: &web_sys::Worker, msgs: Vec<ToWorker>) {
    let (msg, transfer) = to_js(wire::encode(msgs));
    _ = worker.post_message_with_transfer(&msg, &transfer);
}

fn from_js(v: &JsValue) -> Result<Wire, String> {
    let a: &js_sys::Array = v.dyn_ref().ok_or("radio worker message: not an array")?;
    let head = a.get(0).as_string().ok_or("radio worker message: no head")?;
    let blocks = a.iter().skip(1).map(|b| js_sys::Uint8Array::new(&b).to_vec()).collect();
    Ok(Wire { head, blocks })
}

fn complex(iq: &[f32]) -> Vec<Complex32> {
    iq.as_chunks::<2>().0.iter().map(|[i, q]| Complex32::new(*i, *q)).collect()
}

fn audio(c: Chan) -> ChannelAudio {
    ChannelAudio { id: c.id, rate: c.rate, samples: c.samples, stereo: c.stereo }
}

fn interleaved(iq: &[Complex32]) -> Vec<f32> {
    iq.iter().flat_map(|c| [c.re, c.im]).collect()
}

/// Gets a USB radio opened in the worker, or why not.
pub(crate) type UsbDone = Box<dyn FnOnce(Result<DeviceInfo, String>)>;

/// A tool running in the worker, as the page sees it.
struct Job {
    stop: Arc<AtomicBool>,
    /// The stop was sent.
    stopped: bool,
    /// Its live list and what the worker has of it.
    live: Option<(Ranges, Vec<(f64, f64)>)>,
    /// Hands the tab a message, or (Err) why the job cannot go on; false if the message was damaged.
    to: Box<dyn Fn(Result<Value, String>) -> bool>,
}

/// What the page keeps for the worker's messages.
#[derive(Default)]
struct Page {
    batches: VecDeque<Vec<Event>>,
    dropped: usize,
    speakers: Option<Producer<f32>>,
    iq_taps: HashMap<String, IqTap>,
    channel_iq: HashMap<u32, Vec<(&'static str, IqTap)>>,
    recorder: Option<AudioSink>,
    channels: Option<ChannelsSink>,
    history: Option<Arc<Mutex<sdr_session::history::IqHistory>>>,
    jobs: HashMap<u64, Job>,
    mixes: HashMap<u64, Sender<Mixed>>,
    flows: HashMap<u64, Sender<FlowRun>>,
    usb: Option<UsbDone>,
}

impl Page {
    fn take(&mut self, m: FromWorker) {
        match m {
            FromWorker::Events(mut ev) => {
                // A second of batches unread (frames stopped): the newest spectrum is all the screen needs.
                if self.batches.len() > MAX_WAITING {
                    let n = ev.len();
                    ev.retain(|e| !matches!(e, Event::Spectrum { .. }));
                    self.dropped += n - ev.len();
                }
                self.batches.push_back(ev);
            }
            FromWorker::Speakers(mix) => {
                if let Some(p) = &mut self.speakers {
                    mix.iter().take(p.slots() & !1).for_each(|&s| _ = p.push(s));
                }
            }
            FromWorker::Iq { to, hz, rate, iq } => {
                let block = complex(&iq);
                match to {
                    IqTo::Tap(name) => self.iq_taps.get_mut(&name).into_iter().for_each(|t| t(hz, rate, &block)),
                    IqTo::Channel(id) => self.channel_iq.get_mut(&id).into_iter().flatten().for_each(|(_, t)| t(hz, rate, &block)),
                    IqTo::History => self.history.iter().for_each(|h| h.lock().unwrap().push(hz, rate, &block)),
                }
            }
            FromWorker::Recorder(mix) => self.recorder.iter_mut().for_each(|r| r(&mix)),
            FromWorker::Channels(chs) => {
                let chs: Vec<ChannelAudio> = chs.into_iter().map(audio).collect();
                self.channels.iter_mut().for_each(|r| r(&chs));
            }
            FromWorker::Job { id, msgs, done } => {
                let Some(job) = self.jobs.get_mut(&id) else { return };
                for m in msgs {
                    if !(job.to)(Ok(m)) {
                        job.stop.store(true, Ordering::Relaxed); // its tab has given up on it
                    }
                }
                if done {
                    self.jobs.remove(&id);
                }
            }
            FromWorker::Usb(r) => {
                if let Some(done) = self.usb.take() {
                    done(r);
                }
            }
            FromWorker::Mixed { id, iq, rate, meas } => {
                if let Some(tx) = self.mixes.remove(&id) {
                    _ = tx.send(Mixed { iq: complex(&iq), rate, meas });
                }
            }
            FromWorker::Flowed { id, run } => {
                if let Some(tx) = self.flows.remove(&id) {
                    _ = tx.send(run);
                }
            }
        }
    }

    /// The worker is gone: every tool and box waiting on it hears so.
    fn gone(&mut self, why: &str) {
        self.batches.push_back(vec![Event::Error(format!("The radio worker stopped: {why}"))]);
        for (_, job) in self.jobs.drain() {
            (job.to)(Err(format!("The radio worker stopped: {why}")));
        }
        self.mixes.clear();
        self.flows.clear();
        if let Some(done) = self.usb.take() {
            done(Err(format!("The radio worker stopped: {why}")));
        }
    }
}

/// The page's end of a worker running the engine.
pub(super) struct Remote {
    worker: web_sys::Worker,
    page: Rc<RefCell<Page>>,
    /// The files the worker has, to send it new ones.
    files: FileDevices,
    sent: HashMap<String, Arc<Vec<u8>>>,
    player: Option<AudioSource>,
    /// The id of the next job or box sent.
    next: u64,
    _on: [Closure<dyn FnMut(JsValue)>; 2],
}

impl Remote {
    pub(super) fn new(files: FileDevices, repaint: impl Fn() + Send + 'static) -> Result<Self, String> {
        let worker = web_sys::Worker::new(SCRIPT).map_err(|e| format!("{e:?}"))?;
        let page = Rc::new(RefCell::new(Page::default()));
        let p = page.clone();
        let on_message = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            let data = e.unchecked_into::<web_sys::MessageEvent>().data();
            match from_js(&data).and_then(wire::decode::<FromWorker>) {
                Ok(msgs) => msgs.into_iter().for_each(|m| p.borrow_mut().take(m)),
                Err(e) => p.borrow_mut().batches.push_back(vec![Event::Error(e)]),
            }
            repaint();
        });
        let p = page.clone();
        let on_error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            let why = e.unchecked_into::<web_sys::ErrorEvent>().message();
            p.borrow_mut().gone(&why);
        });
        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        Ok(Self { worker, page, files, sent: HashMap::new(), player: None, next: 0, _on: [on_message, on_error] })
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Starts a tool in the worker; `stop` stops it, and its messages come on the receiver.
    pub(super) fn start<S: Spec>(&mut self, spec: S, stop: Arc<AtomicBool>) -> Receiver<S::Msg> {
        let (tx, rx) = std::sync::mpsc::channel();
        let id = self.id();
        let live = spec.live().map(|r| {
            let now = r.lock().unwrap().clone();
            (r, now)
        });
        let to = Box::new(move |m: Result<Value, String>| {
            let (m, ok) = match m.map(serde_json::from_value::<S::Msg>) {
                Ok(Ok(m)) => (m, true),
                Ok(Err(e)) => (S::failed(format!("A damaged message from the radio worker: {e}")), false),
                Err(why) => (S::failed(why), true),
            };
            tx.send(m).is_ok() && ok
        });
        self.page.borrow_mut().jobs.insert(id, Job { stop, stopped: false, live, to });
        self.post(vec![ToWorker::Job(id, spec.wire())]);
        rx
    }

    /// Mixes a marked box in the worker; the result comes on `tx`.
    pub(super) fn mix(&mut self, iq: Vec<Complex32>, off_hz: f64, rate: f64, bw: f64, tx: Sender<Mixed>) {
        let id = self.id();
        self.page.borrow_mut().mixes.insert(id, tx);
        self.post(vec![ToWorker::Mix { id, iq: interleaved(&iq), off_hz, rate, bw }]);
    }

    /// Runs a flowgraph over marked IQ in the worker; the result comes on `tx`.
    pub(super) fn run_flow(&mut self, graph: sdr_ch_flow::Graph, iq: Vec<Complex32>, rate: f64, tx: Sender<FlowRun>) {
        let id = self.id();
        self.page.borrow_mut().flows.insert(id, tx);
        self.post(vec![ToWorker::Flow { id, graph, iq: interleaved(&iq), rate }]);
    }

    /// Opens a USB radio the page was granted in the worker (from the chooser's task); `done` gets
    /// it, listed there, or why not.
    pub(super) fn usb_opener(&self) -> impl FnOnce(&sdr_usb::UsbDevice, UsbDone) + 'static {
        let (worker, page) = (self.worker.clone(), self.page.clone());
        move |d, done| {
            page.borrow_mut().usb = Some(done);
            post(&worker, vec![ToWorker::Usb { vid: d.vendor_id(), pid: d.product_id(), serial: d.serial_number().filter(|s| !s.is_empty()) }]);
        }
    }

    /// Tells the worker which tools were stopped and how their live lists changed.
    fn sync_jobs(&mut self) {
        let mut msgs = Vec::new();
        for (&id, job) in &mut self.page.borrow_mut().jobs {
            if !job.stopped && job.stop.load(Ordering::Relaxed) {
                job.stopped = true;
                msgs.push(ToWorker::StopJob(id));
            }
            if let Some((r, sent)) = &mut job.live {
                let now = r.lock().unwrap().clone();
                if now != *sent {
                    msgs.push(ToWorker::Live(id, now.clone()));
                    *sent = now;
                }
            }
        }
        if !msgs.is_empty() {
            self.post(msgs);
        }
    }

    pub(super) fn post(&self, msgs: Vec<ToWorker>) {
        post(&self.worker, msgs);
    }

    /// Sends the worker the files opened since, and forgets the closed ones, before it opens one.
    pub(super) fn sync_files(&mut self) {
        let now: HashMap<String, Arc<Vec<u8>>> = self.files.files().into_iter().collect();
        let mut msgs: Vec<ToWorker> = self.sent.keys().filter(|k| !now.contains_key(*k)).map(|k| ToWorker::FileGone(k.clone())).collect();
        for (name, bytes) in &now {
            if !self.sent.get(name).is_some_and(|b| Arc::ptr_eq(b, bytes)) {
                msgs.push(ToWorker::File { name: name.clone(), bytes: bytes.to_vec() });
            }
        }
        if !msgs.is_empty() {
            self.post(msgs);
        }
        self.sent = now;
    }

    pub(super) fn set_speakers(&mut self, p: Producer<f32>) {
        self.page.borrow_mut().speakers = Some(p);
        self.post(vec![ToWorker::Speakers]);
    }

    pub(super) fn set_iq_tap(&mut self, name: &str, tap: Option<IqTap>) {
        self.post(vec![ToWorker::Sub(Sub::Iq(name.into()), tap.is_some())]);
        let taps = &mut self.page.borrow_mut().iq_taps;
        match tap {
            Some(t) => _ = taps.insert(name.into(), t),
            None => _ = taps.remove(name),
        }
    }

    /// The worker sends the channel's IQ once while any tap wants it; the page hands it to each.
    pub(super) fn set_channel_iq_tap(&mut self, id: u32, name: &'static str, tap: Option<IqTap>) {
        let on = {
            let taps = &mut self.page.borrow_mut().channel_iq;
            let list = taps.entry(id).or_default();
            list.retain(|(n, _)| *n != name);
            list.extend(tap.map(|t| (name, t)));
            let on = !list.is_empty();
            if !on {
                taps.remove(&id);
            }
            on
        };
        self.post(vec![ToWorker::Sub(Sub::ChannelIq(id), on)]);
    }

    pub(super) fn set_recorder(&mut self, rec: Option<AudioSink>) {
        self.post(vec![ToWorker::Sub(Sub::Recorder, rec.is_some())]);
        self.page.borrow_mut().recorder = rec;
    }

    pub(super) fn set_channels_recorder(&mut self, rec: Option<ChannelsSink>) {
        self.post(vec![ToWorker::Sub(Sub::Channels, rec.is_some())]);
        self.page.borrow_mut().channels = rec;
    }

    pub(super) fn set_history(&mut self, h: Option<Arc<Mutex<sdr_session::history::IqHistory>>>) {
        self.post(vec![ToWorker::Sub(Sub::History, h.is_some())]);
        self.page.borrow_mut().history = h;
    }

    pub(super) fn set_player(&mut self, src: Option<AudioSource>) {
        self.post(vec![ToWorker::PlayStop]);
        self.player = src;
        self.pump(PLAY_AHEAD_S);
    }

    /// Hands the worker's player `secs` more of the sound playing.
    fn pump(&mut self, secs: f64) {
        let Some(src) = &mut self.player else { return };
        let mut samples = vec![0.0; 2 * (secs.min(0.5) * sdr_session::AUDIO_RATE) as usize];
        let end = !src(&mut samples);
        if end {
            self.player = None;
        }
        self.post(vec![ToWorker::Play { samples, end }]);
    }

    pub(super) fn poll(&mut self, dt: f64) -> Vec<Event> {
        self.pump(dt);
        self.sync_jobs();
        self.page.borrow_mut().batches.drain(..).flatten().collect()
    }

    pub(super) fn dropped_spectra(&self) -> usize {
        self.page.borrow().dropped
    }
}

/// The sound the page sent to play.
#[derive(Default)]
struct Play {
    queue: VecDeque<f32>,
    /// The page has sent the last of it.
    end: bool,
    /// The engine has a player taking from `queue`.
    live: bool,
}

impl Drop for Remote {
    /// A closed tab stops its worker (and its radio) before the handlers it calls go away.
    fn drop(&mut self) {
        self.worker.terminate();
    }
}

/// A job's messages since the last step, as JSON, and whether the job is gone.
type Drain = Box<dyn FnMut() -> (Vec<Value>, bool)>;

/// A tool running in the worker.
struct Running {
    id: u64,
    stop: Arc<AtomicBool>,
    live: Option<Ranges>,
    drain: Drain,
}

/// The worker: owns the engine and steps it every 5 ms, like the desktop's DSP thread.
struct Worker {
    engine: Engine,
    loans: Loans,
    files: FileDevices,
    master: Master,
    /// What the engine's sinks and taps produced since the last post.
    out: Arc<Mutex<Vec<FromWorker>>>,
    play: Arc<Mutex<Play>>,
    /// Tap names, kept for the session (which takes `&'static str`).
    names: Vec<&'static str>,
    jobs: Vec<Running>,
    last: web_time::Instant,
}

impl Worker {
    fn new() -> Self {
        let files = FileDevices::default();
        Self {
            engine: Engine::new(crate::plugins::registry(files.clone())),
            loans: Loans::new(),
            files,
            master: Master::new(1f32.to_bits().into()),
            out: Default::default(),
            play: Default::default(),
            names: Vec::new(),
            jobs: Vec::new(),
            last: web_time::Instant::now(),
        }
    }

    fn name(&mut self, n: String) -> &'static str {
        match self.names.iter().find(|k| **k == n) {
            Some(k) => k,
            None => {
                let k: &'static str = Box::leak(n.into_boxed_str());
                self.names.push(k);
                k
            }
        }
    }

    fn iq_tap(&self, to: IqTo) -> IqTap {
        let out = self.out.clone();
        Box::new(move |hz, rate, block: &[Complex32]| {
            let iq = block.iter().flat_map(|c| [c.re, c.im]).collect();
            out.lock().unwrap().push(FromWorker::Iq { to: to.clone(), hz, rate, iq });
        })
    }

    /// Builds a tool's job and hands it the radio (after the one before it).
    fn launch<S: Spec>(&mut self, id: u64, spec: S) {
        let stop = Arc::new(AtomicBool::new(false));
        let live = spec.live();
        let (rx, job) = spec.job(Default::default(), stop.clone());
        let drain = Box::new(move || {
            let mut msgs = Vec::new();
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(serde_json::to_value(m).unwrap_or_default()),
                    Err(TryRecvError::Empty) => return (msgs, false),
                    Err(TryRecvError::Disconnected) => return (msgs, true),
                }
            }
        });
        self.jobs.push(Running { id, stop, live, drain });
        self.loans.lend(&mut self.engine, job);
    }

    fn apply(&mut self, m: ToWorker) {
        let out = self.out.clone();
        match m {
            ToWorker::Cmd(c) => self.loans.cmd(&mut self.engine, c),
            ToWorker::Master(g) => self.master.store(g.to_bits(), std::sync::atomic::Ordering::Relaxed),
            ToWorker::Speakers => {
                let master = self.master.clone();
                self.engine.set_audio(Box::new(move |mix| {
                    let g = f32::from_bits(master.load(std::sync::atomic::Ordering::Relaxed));
                    out.lock().unwrap().push(FromWorker::Speakers(mix.iter().map(|s| s * g).collect()));
                }));
            }
            ToWorker::Sub(Sub::Iq(name), on) => {
                let tap = on.then(|| self.iq_tap(IqTo::Tap(name.clone())));
                let name = self.name(name);
                self.engine.session_mut().set_iq_tap(name, tap);
            }
            ToWorker::Sub(Sub::History, on) => {
                let tap = on.then(|| self.iq_tap(IqTo::History));
                self.engine.session_mut().set_iq_tap("history", tap);
            }
            ToWorker::Sub(Sub::ChannelIq(id), on) => {
                let tap = on.then(|| self.iq_tap(IqTo::Channel(id)));
                _ = self.engine.session_mut().set_channel_iq_tap(id, "page", tap);
            }
            ToWorker::Sub(Sub::Recorder, on) => self.engine.set_recorder(on.then(|| -> AudioSink { Box::new(move |mix: &[f32]| out.lock().unwrap().push(FromWorker::Recorder(mix.to_vec()))) })),
            ToWorker::Sub(Sub::Channels, on) => self.engine.set_channels_recorder(on.then(|| -> ChannelsSink {
                Box::new(move |chs: &[ChannelAudio]| {
                    let chs = chs.iter().map(|c| Chan { id: c.id, rate: c.rate, stereo: c.stereo, samples: c.samples.clone() }).collect();
                    out.lock().unwrap().push(FromWorker::Channels(chs));
                })
            })),
            ToWorker::Play { samples, end } => {
                let mut p = self.play.lock().unwrap();
                p.queue.extend(samples);
                p.end = end;
                if !p.live {
                    p.live = true;
                    let play = self.play.clone();
                    self.engine.set_player(Some(Box::new(move |mix: &mut [f32]| {
                        let mut p = play.lock().unwrap();
                        mix.iter_mut().for_each(|m| *m += p.queue.pop_front().unwrap_or(0.0));
                        p.live = !(p.end && p.queue.is_empty());
                        p.live
                    })));
                }
            }
            ToWorker::PlayStop => {
                *self.play.lock().unwrap() = Default::default();
                self.engine.set_player(None);
            }
            ToWorker::File { name, bytes } => self.files.add_bytes(&name, bytes),
            ToWorker::FileGone(name) => self.files.remove(&name),
            ToWorker::Job(id, spec) => match spec {
                JobSpec::Sweep(s) => self.launch(id, s),
                JobSpec::Monitor(s) => self.launch(id, s),
                JobSpec::Calibrate(s) => self.launch(id, s),
                JobSpec::Scan(s) => self.launch(id, s),
                JobSpec::Vna(s) => self.launch(id, s),
            },
            ToWorker::StopJob(id) => self.jobs.iter().filter(|j| j.id == id).for_each(|j| j.stop.store(true, Ordering::Relaxed)),
            ToWorker::Live(id, now) => {
                for r in self.jobs.iter().filter(|j| j.id == id).filter_map(|j| j.live.as_ref()) {
                    *r.lock().unwrap() = now.clone();
                }
            }
            ToWorker::Usb { vid, pid, serial } => wasm_bindgen_futures::spawn_local(async move {
                let r = match sdr_usb::granted(vid, pid, serial.as_deref()).await {
                    Ok(d) => crate::engine::connect_usb(d).await,
                    Err(e) => Err(e),
                };
                out.lock().unwrap().push(FromWorker::Usb(r));
            }),
            ToWorker::Mix { id, iq, off_hz, rate, bw } => {
                let m = super::mix(complex(&iq), off_hz, rate, bw);
                out.lock().unwrap().push(FromWorker::Mixed { id, iq: interleaved(&m.iq), rate: m.rate, meas: m.meas });
            }
            ToWorker::Flow { id, graph, iq, rate } => {
                let run = super::run_flow(graph, &complex(&iq), rate);
                out.lock().unwrap().push(FromWorker::Flowed { id, run });
            }
        }
    }

    fn step(&mut self) -> Vec<FromWorker> {
        self.loans.poll(&mut self.engine);
        let crashed = self.loans.step_job();
        let now = web_time::Instant::now();
        let mut events = self.engine.step((now - self.last).as_secs_f64());
        events.extend(crashed);
        self.last = now;
        let mut out = std::mem::take(&mut *self.out.lock().unwrap());
        self.jobs.retain_mut(|j| {
            let (msgs, done) = (j.drain)();
            if !msgs.is_empty() || done {
                out.push(FromWorker::Job { id: j.id, msgs, done });
            }
            !done
        });
        if !events.is_empty() {
            out.push(FromWorker::Events(events));
        }
        out
    }
}

/// The worker binary's entry point (`src/bin/sdr-worker.rs`).
pub fn run_worker() {
    let scope: web_sys::DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let w = Rc::new(RefCell::new(Worker::new()));
    let ww = w.clone();
    let on_message = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        let data = e.unchecked_into::<web_sys::MessageEvent>().data();
        match from_js(&data).and_then(wire::decode::<ToWorker>) {
            Ok(msgs) => msgs.into_iter().for_each(|m| ww.borrow_mut().apply(m)),
            Err(e) => ww.borrow().out.lock().unwrap().push(FromWorker::Events(vec![Event::Error(e)])),
        }
    });
    scope.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let s = scope.clone();
    let tick = Closure::<dyn FnMut()>::new(move || {
        let out = w.borrow_mut().step();
        if !out.is_empty() {
            let (msg, transfer) = to_js(wire::encode(out));
            _ = s.post_message_with_transfer(&msg, &transfer);
        }
    });
    // An interval never stacks: a step that overruns delays the next one.
    _ = scope.set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), 5);
    tick.forget();
}
