//! Browser: the engine in a dedicated Web Worker, so the page only draws (docs/specs/web-worker.md).
//! The page side ([`Remote`]) posts [`ToWorker`] batches and calls the app's taps, recorders and
//! history as their data comes back; the worker side ([`run_worker`]) steps the engine every 5 ms.

use super::wire::{self, Chan, FromWorker, IqTo, Sub, ToWorker, Wire};
use super::{Loans, Master};
use sdr_audio::Producer;
use sdr_core::{Complex32, Event};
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

/// Whether this page runs the engine in a worker: opened with `?worker`.
pub(super) fn wanted() -> bool {
    web_sys::window().and_then(|w| w.location().search().ok()).is_some_and(|q| q.trim_start_matches('?').split('&').any(|p| p == "worker"))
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

/// What the page keeps for the worker's messages.
#[derive(Default)]
struct Page {
    batches: VecDeque<Vec<Event>>,
    dropped: usize,
    speakers: Option<Producer<f32>>,
    iq_taps: HashMap<String, IqTap>,
    channel_iq: HashMap<u32, IqTap>,
    recorder: Option<AudioSink>,
    channels: Option<ChannelsSink>,
    history: Option<Arc<Mutex<sdr_session::history::IqHistory>>>,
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
                    IqTo::Channel(id) => self.channel_iq.get_mut(&id).into_iter().for_each(|t| t(hz, rate, &block)),
                    IqTo::History => self.history.iter().for_each(|h| h.lock().unwrap().push(hz, rate, &block)),
                }
            }
            FromWorker::Recorder(mix) => self.recorder.iter_mut().for_each(|r| r(&mix)),
            FromWorker::Channels(chs) => {
                let chs: Vec<ChannelAudio> = chs.into_iter().map(audio).collect();
                self.channels.iter_mut().for_each(|r| r(&chs));
            }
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
            p.borrow_mut().batches.push_back(vec![Event::Error(format!("The radio worker stopped: {why}"))]);
        });
        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        Ok(Self { worker, page, files, sent: HashMap::new(), player: None, _on: [on_message, on_error] })
    }

    /// Shows `msg` as an error with the next events.
    pub(super) fn note(&self, msg: &str) {
        self.page.borrow_mut().batches.push_back(vec![Event::Error(msg.into())]);
    }

    pub(super) fn post(&self, msgs: Vec<ToWorker>) {
        let (msg, transfer) = to_js(wire::encode(msgs));
        _ = self.worker.post_message_with_transfer(&msg, &transfer);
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

    pub(super) fn set_channel_iq_tap(&mut self, id: u32, tap: Option<IqTap>) {
        self.post(vec![ToWorker::Sub(Sub::ChannelIq(id), tap.is_some())]);
        let taps = &mut self.page.borrow_mut().channel_iq;
        match tap {
            Some(t) => _ = taps.insert(id, t),
            None => _ = taps.remove(&id),
        }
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
                _ = self.engine.session_mut().set_channel_iq_tap(id, tap);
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
        }
    }

    fn step(&mut self) -> Vec<FromWorker> {
        self.loans.poll(&mut self.engine);
        let now = web_time::Instant::now();
        let events = self.engine.step((now - self.last).as_secs_f64());
        self.last = now;
        let mut out = std::mem::take(&mut *self.out.lock().unwrap());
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
