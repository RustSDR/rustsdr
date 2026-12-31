//! Drives the session in real time and mixes channel audio into the output ring.
//! Native: runs on its own thread. Web: in a Web Worker, or stepped from the UI frame loop when
//! the page is opened with `?noworker` (or no worker starts).

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(any(target_arch = "wasm32", test))]
mod wire;

#[cfg(target_arch = "wasm32")]
pub use web::run_worker;

/// Browser: opens a WebUSB radio with the driver its USB id belongs to.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn connect_usb(d: sdr_usb::UsbDevice) -> Result<sdr_core::DeviceInfo, String> {
    let id = (d.vendor_id(), d.product_id());
    if sdr_dev_hackrf::IDS.contains(&id) {
        sdr_dev_hackrf::connect(d).await
    } else if sdr_dev_airspy::IDS.contains(&id) {
        sdr_dev_airspy::connect(d).await
    } else if sdr_dev_airspyhf::IDS.contains(&id) {
        sdr_dev_airspyhf::connect(d).await
    } else if sdr_dev_msi2500::IDS.contains(&id) {
        sdr_dev_msi2500::connect(d).await
    } else {
        sdr_dev_rtlsdr::connect(d).await
    }
}

use sdr_audio::Producer;
use sdr_core::{Command, Event};
#[cfg(any(not(target_arch = "wasm32"), test))]
use sdr_plugin_api::Registry;
use sdr_session::{AudioSink, Engine};

/// The tab's master volume (f32 bits), 0 when muted; it scales only what goes to the speakers.
type Master = std::sync::Arc<std::sync::atomic::AtomicU32>;

/// Sound-card sink (interleaved stereo): a full ring means we are ahead of the sound card, so the
/// excess is dropped, whole frames only.
fn ring_sink(p: Producer<f32>, master: Master) -> AudioSink {
    let mut ring = speaker(p, master);
    Box::new(move |mix| {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(udp) = crate::ui::network::UDP.lock().unwrap().as_mut() {
            udp.send_stereo(mix);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((tcp, stereo)) = crate::ui::network::TCP_AUDIO.lock().unwrap().as_ref()
            && tcp.clients() > 0
        {
            tcp.send(&sdr_audio::pcm16(mix, *stereo));
        }
        ring(mix)
    })
}

/// The ring only, at the tab's master volume: a receiver's own sound output (the network streams
/// carry the tab's mix).
fn speaker(mut p: Producer<f32>, master: Master) -> AudioSink {
    Box::new(move |mix| {
        let g = f32::from_bits(master.load(std::sync::atomic::Ordering::Relaxed));
        mix.iter().take(p.slots() & !1).for_each(|&s| _ = p.push(s * g))
    })
}

/// A tool that borrows the radio: the engine steps it, on its own thread on the desktop and in
/// the page's frame loop in the browser, so one tool runs on both.
pub(crate) use sdr_session::RadioJob;

/// Each engine step lets a job read this much signal: a radio whose reads wait blocks that long
/// at most, and the demo radio (which never waits) gives no more than this per step.
const JOB_STEP_S: f64 = 0.1;

/// Every tool a tab starts on the radio, as data, so the browser's radio worker can build its job
/// too (docs/specs/web-worker.md). The desktop builds the job on the spot.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))] // only the worker builds from the wire
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum JobSpec {
    Sweep(crate::ui::sweep::SweepSpec),
    Monitor(crate::ui::activity::MonitorSpec),
    Calibrate(crate::ui::calibrate::FmSpec),
    Scan(crate::ui::scan::ScanSpec),
    Vna(crate::ui::vna_radio::ScalarSpec),
}

/// A tool that borrows the radio, described by data; [`EngineHandle::start`] runs it.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))] // the desktop only calls `job`
pub(crate) trait Spec: Sized {
    /// What the job tells its tab.
    type Msg: serde::Serialize + serde::de::DeserializeOwned + Send + 'static;
    fn wire(self) -> JobSpec;
    /// The message a tab gets when its job cannot go on.
    fn failed(why: String) -> Self::Msg;
    /// The job, which ends once `stop` is set.
    fn job(self, ctx: eframe::egui::Context, stop: Arc<AtomicBool>) -> (std::sync::mpsc::Receiver<Self::Msg>, Box<dyn RadioJob>);
    /// A list the job reads as it runs, which the page keeps up to date in the worker.
    fn live(&self) -> Option<crate::ui::watch::Ranges> {
        None
    }
}

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Serde for a list shared with a running job: its contents now, and a new list when read back.
pub(crate) mod shared {
    use crate::ui::watch::Ranges;
    pub(crate) fn serialize<S: serde::Serializer>(r: &Ranges, s: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&*r.lock().unwrap(), s)
    }
    pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Ranges, D::Error> {
        <Vec<(f64, f64)> as serde::Deserialize>::deserialize(d).map(|v| Ranges::new(v.into()))
    }
}

/// A marked box mixed down to its signal: the narrow IQ, its rate and the analyser's measurement.
pub(crate) struct Mixed {
    pub iq: Vec<sdr_core::Complex32>,
    pub rate: f64,
    pub meas: serde_json::Value,
}

/// Mixes the signal `off_hz` from the centre of `iq` (at `rate`) down and measures it, `bw` wide.
pub(crate) fn mix(mut iq: Vec<sdr_core::Complex32>, off_hz: f64, rate: f64, bw: f64) -> Mixed {
    let factor = ((rate / (2.5 * bw.max(1_000.0))).floor() as usize).max(1);
    sdr_dsp::Nco::new(off_hz, rate).mix(&mut iq);
    let mut narrow = Vec::with_capacity(iq.len() / factor + 1);
    sdr_dsp::Decimator::new(factor).process(&iq, &mut narrow);
    let nrate = rate / factor as f64;
    let meas = serde_json::to_value(sdr_ch_analyser::measure(&narrow, nrate, bw.max(5_000.0))).unwrap_or_default();
    Mixed { iq: narrow, rate: nrate, meas }
}

/// What a graph run over marked IQ gave: each probe's last view and the latest other events
/// (kind, payload), or why the graph cannot run.
pub(crate) type FlowRun = Result<Vec<(String, serde_json::Value)>, String>;

/// Other events a marked run keeps (the Flowgraph tab lists 500 Text out lines).
const FLOW_EVENTS: usize = 500;

/// Runs `graph` once over `iq` (at `rate`), as fast as it goes.
pub(crate) fn run_flow(graph: sdr_ch_flow::Graph, iq: &[sdr_core::Complex32], rate: f64) -> FlowRun {
    // Decoder blocks run here too, not only in the radio's thread or worker.
    sdr_ch_flow::register(&mut Default::default(), crate::plugins::decoders);
    let mut f = sdr_ch_flow::Flow::new(graph, rate)?;
    let (mut probes, mut rest) = (std::collections::BTreeMap::new(), std::collections::VecDeque::new());
    let mut out = sdr_plugin_api::ChannelOutput::default();
    for chunk in iq.chunks(8192) {
        f.process(chunk, &mut out);
        out.audio.clear();
        for e in out.events.drain(..) {
            if e.kind == "flow_probe" {
                probes.insert(e.payload["block"].as_str().unwrap_or_default().to_string(), e.payload);
            } else {
                rest.push_back((e.kind, e.payload));
                if rest.len() > FLOW_EVENTS {
                    rest.pop_front();
                }
            }
        }
    }
    Ok(probes.into_values().map(|p| ("flow_probe".to_string(), p)).chain(rest).collect())
}

/// Sends a tool's message as the worker does and checks the page reads back the same.
#[cfg(test)]
pub(crate) fn assert_crosses<M: serde::Serialize + serde::de::DeserializeOwned>(m: &M) {
    let sent = serde_json::to_value(m).unwrap();
    let w = wire::encode(vec![wire::FromWorker::Job { id: 1, msgs: vec![sent.clone()], done: true }]);
    let Ok(Some(wire::FromWorker::Job { mut msgs, .. })) = wire::decode::<wire::FromWorker>(w).map(|mut v| v.pop()) else { panic!("no job message") };
    let back: M = serde_json::from_value(msgs.remove(0)).unwrap();
    assert_eq!(serde_json::to_value(&back).unwrap(), sent);
}

impl EngineHandle {
    /// Starts a tool on the radio: here (the desktop's DSP thread, or the page's frame loop with
    /// `?noworker`), or in the browser's radio worker. Set the flag to stop it; its messages come
    /// on the receiver, the last one when it ends.
    pub(crate) fn start<S: Spec>(&mut self, ctx: &eframe::egui::Context, spec: S) -> (Arc<AtomicBool>, std::sync::mpsc::Receiver<S::Msg>) {
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(target_arch = "wasm32")]
        if let Web::Worker(r) = &mut self.web {
            return (stop.clone(), r.start(spec, stop));
        }
        let (rx, job) = spec.job(ctx.clone(), stop.clone());
        self.run_job(job);
        (stop, rx)
    }

    /// [`mix`] off the UI thread: on its own thread on the desktop, in the radio worker in the
    /// browser (with `?noworker`, on the page). `ctx` is woken when it is done.
    pub(crate) fn mix(&mut self, ctx: &eframe::egui::Context, iq: Vec<sdr_core::Complex32>, off_hz: f64, rate: f64, bw: f64) -> std::sync::mpsc::Receiver<Mixed> {
        let (tx, rx) = std::sync::mpsc::channel();
        #[cfg(target_arch = "wasm32")]
        match &mut self.web {
            Web::Worker(r) => r.mix(iq, off_hz, rate, bw, tx),
            Web::Inline(..) => {
                _ = tx.send(mix(iq, off_hz, rate, bw));
                ctx.request_repaint();
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                _ = tx.send(mix(iq, off_hz, rate, bw));
                ctx.request_repaint();
            });
        }
        rx
    }
}

impl EngineHandle {
    /// [`run_flow`] off the UI thread, as [`EngineHandle::mix`] runs.
    pub(crate) fn run_flow(&mut self, ctx: &eframe::egui::Context, graph: sdr_ch_flow::Graph, iq: Vec<sdr_core::Complex32>, rate: f64) -> std::sync::mpsc::Receiver<FlowRun> {
        let (tx, rx) = std::sync::mpsc::channel();
        #[cfg(target_arch = "wasm32")]
        match &mut self.web {
            Web::Worker(r) => r.run_flow(graph, iq, rate, tx),
            Web::Inline(..) => {
                _ = tx.send(run_flow(graph, &iq, rate));
                ctx.request_repaint();
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                _ = tx.send(run_flow(graph, &iq, rate));
                ctx.request_repaint();
            });
        }
        rx
    }
}

/// What the UI holds: same API on native (thread) and web (inline).
pub struct EngineHandle {
    #[cfg(not(target_arch = "wasm32"))]
    tx: std::sync::mpsc::Sender<Msg>,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<Vec<Event>>,
    /// Batches sent and not yet polled: while frames stop (a minimised window), the engine drops
    /// spectra instead of queueing megabytes of them.
    #[cfg(not(target_arch = "wasm32"))]
    waiting: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Spectra dropped that way, for the status bar.
    #[cfg(not(target_arch = "wasm32"))]
    dropped: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// The engine's transmit gate, for the Transmit tab's verdict, log and Stop.
    #[cfg(not(target_arch = "wasm32"))]
    transmitter: Arc<std::sync::Mutex<sdr_session::transmit::Transmitter>>,
    #[cfg(target_arch = "wasm32")]
    web: Web,
    master: Master,
}

/// Where the browser runs the engine.
#[cfg(target_arch = "wasm32")]
enum Web {
    Inline(Box<Engine>, Loans),
    Worker(web::Remote),
}

#[cfg(not(target_arch = "wasm32"))]
enum Msg {
    Cmd(Command),
    Audio(Producer<f32>, Master),
    Output(u32, Option<Producer<f32>>, Master),
    Tap(u32, Option<sdr_session::ChannelTap>),
    Job(Box<dyn RadioJob>),
    History(Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>),
    IqTap(&'static str, Option<sdr_session::IqTap>),
    ChannelIqTap(u32, &'static str, Option<sdr_session::IqTap>),
    Recorder(Option<sdr_session::AudioSink>),
    ChannelsRecorder(Option<sdr_session::ChannelsSink>),
    Player(Option<sdr_session::AudioSource>),
    Transmit(sdr_core::DeviceInfo, sdr_session::transmit::Plan, TxSource, TxDone),
}

/// The samples a transmission sends ([`sdr_session::transmit::Sending::run`]'s source).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type TxSource = Box<dyn FnMut(&mut [sdr_core::Complex32]) -> usize + Send>;
/// Gets how a transmission ended.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type TxDone = Box<dyn FnOnce(Result<sdr_session::transmit::TxLog, String>) + Send>;

/// Unread event batches (5 ms apart) before the engine stops sending spectra.
#[cfg(not(target_arch = "wasm32"))]
const MAX_WAITING: usize = 200;

#[cfg(not(target_arch = "wasm32"))]
impl EngineHandle {
    pub fn new(registry: Registry, repaint: impl Fn() + Send + 'static) -> Self {
        use std::time::{Duration, Instant};
        let (tx, cmd_rx) = std::sync::mpsc::channel::<Msg>();
        let (ev_tx, rx) = std::sync::mpsc::channel();
        let waiting = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let queued = waiting.clone();
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let lost = dropped.clone();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("dsp".into())
            .spawn(move || {
                let mut engine = Engine::new(registry);
                _ = gate_tx.send(engine.shared_transmitter());
                let mut last = Instant::now();
                let mut loans = Loans::new();
                // The transmission running on its own thread: how it ends comes back here, where the
                // engine logs it and gives the receiver its radio back.
                let mut sending: Option<(std::sync::mpsc::Receiver<sdr_session::transmit::Sent>, TxDone)> = None;
                loop {
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(Msg::Cmd(c)) => loans.cmd(&mut engine, c),
                            Ok(Msg::Audio(p, m)) => engine.set_audio(ring_sink(p, m)),
                            Ok(Msg::Output(id, p, m)) => engine.set_channel_output(id, p.map(|p| speaker(p, m))),
                            Ok(Msg::Tap(id, tap)) => engine.set_channel_tap(id, tap),
                            Ok(Msg::History(h)) => engine.session_mut().set_history(h),
                            Ok(Msg::IqTap(name, t)) => engine.session_mut().set_iq_tap(name, t),
                            // A channel that is gone has nothing to record; the recorder notices it is gone.
                            Ok(Msg::ChannelIqTap(id, name, t)) => _ = engine.session_mut().set_channel_iq_tap(id, name, t),
                            Ok(Msg::Recorder(r)) => engine.set_recorder(r),
                            Ok(Msg::ChannelsRecorder(r)) => engine.set_channels_recorder(r),
                            Ok(Msg::Player(p)) => engine.set_player(p),
                            Ok(Msg::Job(job)) => loans.lend(&mut engine, job),
                            Ok(Msg::Transmit(_, _, _, done)) if sending.is_some() => done(Err("a transmission is running".into())),
                            Ok(Msg::Transmit(radio, plan, mut src, done)) => match engine.start_transmit(&radio, &plan) {
                                Err(e) => done(Err(e)),
                                Ok(s) => {
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    std::thread::spawn(move || _ = tx.send(s.run(&mut *src)));
                                    sending = Some((rx, done));
                                }
                            },
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                        }
                    }
                    let ended = sending.as_ref().map(|(rx, _)| rx.try_recv());
                    match (ended, sending.take()) {
                        (Some(Ok(sent)), Some((_, done))) => done(engine.finish_transmit(sent)),
                        // Its thread panicked: the radio turned off as it unwound.
                        (Some(Err(std::sync::mpsc::TryRecvError::Disconnected)), Some((_, done))) => done(Err("the transmission stopped after an internal error".into())),
                        (_, s) => sending = s,
                    }
                    loans.poll(&mut engine);
                    let crashed = loans.step_job();
                    let now = Instant::now();
                    let dt = (now - last).as_secs_f64();
                    let mut events = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.step(dt))).unwrap_or_else(|p| {
                        engine.handle(Command::SetRunning(false));
                        vec![Event::Error(format!("The radio stopped after an internal error: {}", sdr_session::panic_text(&*p)))]
                    });
                    events.extend(crashed);
                    last = now;
                    // A second of batches unread: the newest spectrum is all the screen needs then.
                    if queued.load(std::sync::atomic::Ordering::Relaxed) > MAX_WAITING {
                        let n = events.len();
                        events.retain(|e| !matches!(e, Event::Spectrum { .. }));
                        lost.fetch_add(n - events.len(), std::sync::atomic::Ordering::Relaxed);
                    }
                    if !events.is_empty() {
                        if ev_tx.send(events).is_err() {
                            return;
                        }
                        queued.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        repaint();
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .expect("spawn dsp thread");
        let transmitter = gate_rx.recv().expect("dsp thread");
        Self { tx, rx, waiting, dropped, transmitter, master: Master::new(1f32.to_bits().into()) }
    }

    /// The engine's transmit gate.
    pub(crate) fn transmitter(&self) -> Arc<std::sync::Mutex<sdr_session::transmit::Transmitter>> {
        self.transmitter.clone()
    }

    /// Sends `plan` on `radio` through the gate, on a thread of its own: the engine goes on (other
    /// radios keep receiving), the gate's Stop ends it, and `done` gets how it ended.
    pub(crate) fn transmit(&mut self, radio: sdr_core::DeviceInfo, plan: sdr_session::transmit::Plan, source: TxSource, done: TxDone) {
        _ = self.tx.send(Msg::Transmit(radio, plan, source, done));
    }

    /// How many spectra the engine has left out because the screen fell behind.
    pub fn dropped_spectra(&self) -> usize {
        self.dropped.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn send(&mut self, cmd: Command) {
        _ = self.tx.send(Msg::Cmd(cmd));
    }

    pub fn set_audio(&mut self, p: Producer<f32>) {
        _ = self.tx.send(Msg::Audio(p, self.master.clone()));
    }

    /// Plays receiver `id` through its own sound output instead of the tab's (None: the tab's again).
    pub fn set_channel_output(&mut self, id: u32, p: Option<Producer<f32>>) {
        _ = self.tx.send(Msg::Output(id, p, self.master.clone()));
    }

    /// Also sends channel `id`'s own audio to `tap` (speech-to-text); `None` removes it.
    pub fn set_tap(&mut self, id: u32, tap: Option<sdr_session::ChannelTap>) {
        _ = self.tx.send(Msg::Tap(id, tap));
    }

    /// Keeps the raw IQ read from now on in `h` too (None: stop keeping it).
    pub fn set_history(&mut self, h: Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>) {
        _ = self.tx.send(Msg::History(h));
    }

    /// Sends every block of raw IQ to `tap` too, replacing the tap named `name` (None: stop it).
    pub fn set_iq_tap(&mut self, name: &'static str, tap: Option<sdr_session::IqTap>) {
        _ = self.tx.send(Msg::IqTap(name, tap));
    }

    /// Sends channel `id`'s own IQ to `tap` (None: stop).
    pub fn set_channel_iq_tap(&mut self, id: u32, name: &'static str, tap: Option<sdr_session::IqTap>) {
        _ = self.tx.send(Msg::ChannelIqTap(id, name, tap));
    }

    /// Sends the speaker mix to `rec` too (None: stop).
    pub fn set_recorder(&mut self, rec: Option<sdr_session::AudioSink>) {
        _ = self.tx.send(Msg::Recorder(rec));
    }

    /// Sends each receiver's own sound to `rec` too (None: stop).
    pub fn set_channels_recorder(&mut self, rec: Option<sdr_session::ChannelsSink>) {
        _ = self.tx.send(Msg::ChannelsRecorder(rec));
    }

    /// Plays `src` through the speakers (None: stop).
    pub fn set_player(&mut self, src: Option<sdr_session::AudioSource>) {
        _ = self.tx.send(Msg::Player(src));
    }

    pub fn poll(&mut self, _dt: f64) -> Vec<Event> {
        let batches: Vec<Vec<Event>> = self.rx.try_iter().collect();
        self.waiting.fetch_sub(batches.len(), std::sync::atomic::Ordering::Relaxed);
        batches.into_iter().flatten().collect()
    }

    /// Lends the radio to `job` (after the job before it, if one has it) and steps it.
    pub(crate) fn run_job(&mut self, job: Box<dyn RadioJob>) {
        _ = self.tx.send(Msg::Job(job));
    }

}

/// A tab's tool as a [`RadioJob`]: `step` goes on with the radio, sends its tab messages with
/// `send`, and returns its last message once finished; the radio is tuned back to where it was
/// then. If `step` panics, or the engine drops the tool unfinished (no radio open, or the radio was
/// closed), the tab gets `failed(why)` instead, so it never waits forever. Every message wakes the
/// window.
pub(crate) fn tool<M: Send + 'static>(
    ctx: eframe::egui::Context,
    failed: fn(String) -> M,
    step: impl FnMut(&mut dyn sdr_core::Device, usize, &dyn Fn(M)) -> Option<M> + Send + 'static,
) -> (std::sync::mpsc::Receiver<M>, Box<dyn RadioJob>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (rx, Box::new(Tool { step: Box::new(step), tx, ctx, failed, tuned: None, done: false }))
}

type Step<M> = Box<dyn FnMut(&mut dyn sdr_core::Device, usize, &dyn Fn(M)) -> Option<M> + Send>;

struct Tool<M> {
    step: Step<M>,
    tx: std::sync::mpsc::Sender<M>,
    ctx: eframe::egui::Context,
    failed: fn(String) -> M,
    /// Where the radio was, to go back there.
    tuned: Option<f64>,
    done: bool,
}

impl<M: Send> RadioJob for Tool<M> {
    fn poll(&mut self, dev: &mut dyn sdr_core::Device, budget: usize) -> bool {
        let tuned = *self.tuned.get_or_insert_with(|| dev.frequency());
        let (tx, ctx) = (&self.tx, &self.ctx);
        let send = |m: M| {
            _ = tx.send(m);
            ctx.request_repaint();
        };
        let step = &mut self.step;
        let last = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(dev, budget, &send))) {
            Ok(None) => return false,
            Ok(Some(m)) => m,
            Err(p) => (self.failed)(format!("Stopped after an internal error: {}", sdr_session::panic_text(&*p))),
        };
        _ = dev.set_frequency(tuned);
        send(last);
        self.done = true;
        true
    }
}

impl<M> Drop for Tool<M> {
    fn drop(&mut self) {
        if !self.done {
            _ = self.tx.send((self.failed)("No radio is open.".into()));
            self.ctx.request_repaint();
        }
    }
}

type Back = (u64, Box<dyn sdr_core::Device>);

/// The one place the radio is handed out: to a tab's job, one at a time, while the session idles. What is sent for the radio meanwhile waits here.
struct Loans {
    /// Counts OpenDevice/CloseDevice: a loan from an earlier open is dropped when it comes back,
    /// so a closed radio is never taken back (and its USB interface is released).
    open: u64,
    /// The open whose radio is out.
    out: Option<u64>,
    /// Borrow requests made while it is out, served as it comes back (one monitor stopping, the
    /// next one starting).
    waiting: Vec<Box<dyn RadioJob>>,
    /// Commands sent while it is out, replayed in order once it is back in the session.
    queued: Vec<Command>,
    back: (std::sync::mpsc::Sender<Back>, std::sync::mpsc::Receiver<Back>),
    /// The job that has the radio, and the radio.
    job: Option<(Box<dyn RadioJob>, Box<dyn sdr_core::Device>)>,
}

impl Loans {
    fn new() -> Self {
        Self { open: 0, out: None, waiting: Vec::new(), queued: Vec::new(), back: std::sync::mpsc::channel(), job: None }
    }

    fn lent(&self) -> bool {
        self.out == Some(self.open)
    }

    fn lend(&mut self, engine: &mut Engine, job: Box<dyn RadioJob>) {
        match engine.session_mut().take_device() {
            Some(d) => self.give(d, job),
            None if self.lent() => self.waiting.push(job),
            None => {} // no radio: the job is dropped, and tells its tab
        }
    }

    /// The radio comes back through [`Loans::poll`] once the job is done.
    fn give(&mut self, d: Box<dyn sdr_core::Device>, job: Box<dyn RadioJob>) {
        self.out = Some(self.open);
        self.job = Some((job, d));
    }

    /// Steps the job that has the radio. Once it is finished, or the radio was closed meanwhile,
    /// the radio goes back through [`Loans::poll`]. A job that panics is dropped and the error returned.
    fn step_job(&mut self) -> Option<Event> {
        let (job, dev) = self.job.as_mut()?;
        let open = self.out.unwrap_or(self.open);
        let budget = (dev.sample_rate() * JOB_STEP_S) as usize;
        let r = if open == self.open { std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.poll(dev.as_mut(), budget))) } else { Ok(true) };
        if matches!(r, Ok(false)) {
            return None;
        }
        let (job, dev) = self.job.take()?;
        drop(job);
        _ = self.back.0.send((open, dev));
        r.err().map(|p| Event::Error(format!("A sweep stopped after an internal error: {}", sdr_session::panic_text(&*p))))
    }

    /// Commands that need the radio wait while it is out ("no device open" otherwise). Opening or
    /// closing one does not: it happens now, and what was queued for the old one is dropped.
    fn cmd(&mut self, engine: &mut Engine, c: Command) {
        match c {
            Command::ListDevices => engine.handle(c),
            Command::OpenDevice { .. } | Command::CloseDevice => {
                let close = matches!(c, Command::CloseDevice);
                engine.handle(c);
                // A failed open keeps the lent radio coming back, and what was queued for it; else
                // the queue was for a radio that is gone.
                if close || engine.session().sample_rate().is_some() {
                    self.open += 1;
                    self.queued.clear();
                }
            }
            c if self.lent() => {
                // Only the latest tuning counts (a rigctl client during an overnight sweep); device
                // settings merge key by key, the newest value winning.
                let c = match c {
                    Command::SetDeviceSettings(serde_json::Value::Object(mut new)) => {
                        if let Some(i) = self.queued.iter().position(|q| matches!(q, Command::SetDeviceSettings(_)))
                            && let Command::SetDeviceSettings(serde_json::Value::Object(mut old)) = self.queued.remove(i)
                        {
                            old.append(&mut new);
                            new = old;
                        }
                        Command::SetDeviceSettings(serde_json::Value::Object(new))
                    }
                    c => {
                        if matches!(c, Command::SetFrequency { .. } | Command::SetSampleRate { .. }) {
                            let kind = std::mem::discriminant(&c);
                            self.queued.retain(|q| std::mem::discriminant(q) != kind);
                        }
                        c
                    }
                };
                self.queued.push(c);
            }
            c => engine.handle(c),
        }
    }

    /// Takes back the radios that came home: to the next waiter, else into the session.
    fn poll(&mut self, engine: &mut Engine) {
        while let Ok((open, d)) = self.back.1.try_recv() {
            if self.out != Some(open) {
                continue; // from an earlier open, and another loan is out now: drop it
            }
            if open == self.open && !self.waiting.is_empty() {
                let to = self.waiting.remove(0);
                self.give(d, to);
                continue;
            }
            self.out = None;
            if open == self.open {
                engine.session_mut().return_device(d);
                self.queued.drain(..).for_each(|q| engine.handle(q));
            } else {
                // Closed (or replaced) while out: drop it, and serve the waiters from the session.
                drop(d);
                for to in std::mem::take(&mut self.waiting) {
                    self.lend(engine, to);
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl EngineHandle {
    /// In a worker unless the page asks for none or one does not start; else in the frame loop.
    pub fn new_web(files: sdr_dev_file::FileDevices, repaint: impl Fn() + Send + 'static) -> Self {
        let web = match web::wanted().then(|| web::Remote::new(files.clone(), repaint)) {
            Some(Ok(r)) => Web::Worker(r),
            failed => {
                if let Some(Err(e)) = failed {
                    web_sys::console::warn_1(&format!("no radio worker, the radio runs on the page: {e}").into());
                }
                Web::Inline(Box::new(Engine::new(crate::plugins::registry(files))), Loans::new())
            }
        };
        Self { web, master: Master::new(1f32.to_bits().into()) }
    }

    /// With the engine in a worker: opens a USB radio the page was granted there (from the
    /// chooser's task, so it is not tied to the handle).
    pub(crate) fn usb_opener(&self) -> Option<impl FnOnce(&sdr_usb::UsbDevice, web::UsbDone) + 'static> {
        match &self.web {
            Web::Worker(r) => Some(r.usb_opener()),
            Web::Inline(..) => None,
        }
    }

    pub fn send(&mut self, cmd: Command) {
        match &mut self.web {
            Web::Inline(e, l) => l.cmd(e, cmd),
            Web::Worker(r) => {
                if matches!(cmd, Command::ListDevices | Command::OpenDevice { .. }) {
                    r.sync_files();
                }
                r.post(vec![wire::ToWorker::Cmd(cmd)]);
            }
        }
    }

    /// Lends the radio to `job` (after the job before it, if one has it) and steps it each frame.
    /// A worker builds its own jobs from a [`Spec`] ([`EngineHandle::start`]).
    fn run_job(&mut self, job: Box<dyn RadioJob>) {
        if let Web::Inline(e, l) = &mut self.web {
            l.lend(e, job);
        }
    }

    pub fn set_audio(&mut self, p: Producer<f32>) {
        match &mut self.web {
            Web::Inline(e, _) => e.set_audio(ring_sink(p, self.master.clone())),
            Web::Worker(r) => r.set_speakers(p),
        }
    }

    pub fn set_history(&mut self, h: Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>) {
        match &mut self.web {
            Web::Inline(e, _) => e.session_mut().set_history(h),
            Web::Worker(r) => r.set_history(h),
        }
    }

    pub fn set_iq_tap(&mut self, name: &'static str, tap: Option<sdr_session::IqTap>) {
        match &mut self.web {
            Web::Inline(e, _) => e.session_mut().set_iq_tap(name, tap),
            Web::Worker(r) => r.set_iq_tap(name, tap),
        }
    }

    pub fn set_channel_iq_tap(&mut self, id: u32, name: &'static str, tap: Option<sdr_session::IqTap>) {
        match &mut self.web {
            Web::Inline(e, _) => _ = e.session_mut().set_channel_iq_tap(id, name, tap),
            Web::Worker(r) => r.set_channel_iq_tap(id, name, tap),
        }
    }

    pub fn set_recorder(&mut self, rec: Option<sdr_session::AudioSink>) {
        match &mut self.web {
            Web::Inline(e, _) => e.set_recorder(rec),
            Web::Worker(r) => r.set_recorder(rec),
        }
    }

    pub fn set_channels_recorder(&mut self, rec: Option<sdr_session::ChannelsSink>) {
        match &mut self.web {
            Web::Inline(e, _) => e.set_channels_recorder(rec),
            Web::Worker(r) => r.set_channels_recorder(rec),
        }
    }

    pub fn set_player(&mut self, src: Option<sdr_session::AudioSource>) {
        match &mut self.web {
            Web::Inline(e, _) => e.set_player(src),
            Web::Worker(r) => r.set_player(src),
        }
    }

    pub fn poll(&mut self, dt: f64) -> Vec<Event> {
        match &mut self.web {
            Web::Inline(e, l) => {
                l.poll(e);
                let crashed = l.step_job();
                let mut events = e.step(dt);
                events.extend(crashed);
                events
            }
            Web::Worker(r) => r.poll(dt),
        }
    }

    /// Spectra left out because the screen fell behind (only a worker runs ahead of the frames).
    pub fn dropped_spectra(&self) -> usize {
        match &self.web {
            Web::Inline(..) => 0,
            Web::Worker(r) => r.dropped_spectra(),
        }
    }
}

impl EngineHandle {
    /// Scales everything this tab plays (0 mutes it); receivers keep their own volumes.
    pub fn set_master(&self, gain: f32) {
        self.master.store(gain.to_bits(), std::sync::atomic::Ordering::Relaxed);
        #[cfg(target_arch = "wasm32")]
        if let Web::Worker(r) = &self.web {
            r.post(vec![wire::ToWorker::Master(gain)]);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, channel};

    fn engine() -> Engine {
        let mut reg = Registry::default();
        sdr_dev_demo::register(&mut reg);
        let mut e = Engine::new(reg);
        let d = sdr_dev_demo::info();
        e.handle(Command::OpenDevice { driver: d.driver, id: d.id });
        assert!(e.session().sample_rate().is_some());
        e
    }

    /// Holds the radio until `release` lets it go.
    struct Hold(Arc<AtomicBool>);

    impl RadioJob for Hold {
        fn poll(&mut self, _: &mut dyn sdr_core::Device, _: usize) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn hold(l: &mut Loans, e: &mut Engine) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        l.lend(e, Box::new(Hold(flag.clone())));
        flag
    }

    /// The job holding the radio lets go, and the radio comes back.
    fn release(l: &mut Loans, e: &mut Engine, flag: &AtomicBool) {
        flag.store(true, Ordering::Relaxed);
        assert!(l.step_job().is_none());
        l.poll(e);
    }

    #[test]
    fn a_lend_while_lent_gets_the_radio_as_it_comes_back() {
        let (mut l, mut e) = (Loans::new(), engine());
        let first = hold(&mut l, &mut e);
        let _second = hold(&mut l, &mut e);
        assert_eq!(l.waiting.len(), 1);
        release(&mut l, &mut e, &first);
        assert!(l.waiting.is_empty() && l.job.is_some());
        assert!(e.session().sample_rate().is_none(), "handed to the waiter, not back in the session");
    }

    #[test]
    fn commands_sent_while_lent_are_replayed_in_order() {
        let (mut l, mut e) = (Loans::new(), engine());
        e.step(0.0);
        let dev = hold(&mut l, &mut e);
        l.cmd(&mut e, Command::SetFrequency { hz: 100e6 });
        l.cmd(&mut e, Command::SetRunning(true));
        assert!(e.step(0.0).is_empty(), "nothing handled while lent");
        release(&mut l, &mut e, &dev);
        let ev = e.step(0.0);
        assert!(!ev.iter().any(|e| matches!(e, Event::Error(_))), "{ev:?}");
        let at = |want: &Event| ev.iter().position(|e| e == want).unwrap();
        assert!(at(&Event::FrequencyChanged { hz: 100e6 }) < at(&Event::Running(true)));
    }

    #[test]
    fn a_failed_open_while_lent_keeps_the_radio_and_its_queue() {
        let (mut l, mut e) = (Loans::new(), engine());
        e.step(0.0);
        let dev = hold(&mut l, &mut e);
        l.cmd(&mut e, Command::SetFrequency { hz: 100e6 });
        l.cmd(&mut e, Command::OpenDevice { driver: "nope".into(), id: String::new() });
        assert!(l.lent(), "still out: the failed open is no new radio");
        let ev = e.step(0.0);
        assert!(!ev.iter().any(|e| matches!(e, Event::Error(m) if m.contains("no device open"))), "{ev:?}");
        release(&mut l, &mut e, &dev);
        assert!(e.session().sample_rate().is_some(), "the radio came back");
        assert!(e.step(0.0).contains(&Event::FrequencyChanged { hz: 100e6 }), "and the queue with it");
    }

    #[test]
    fn only_the_latest_tuning_waits_while_lent() {
        let (mut l, mut e) = (Loans::new(), engine());
        let _dev = hold(&mut l, &mut e);
        for i in 0..1000 {
            l.cmd(&mut e, Command::SetFrequency { hz: 100e6 + i as f64 });
        }
        l.cmd(&mut e, Command::SetRunning(true));
        l.cmd(&mut e, Command::SetFrequency { hz: 99e6 });
        assert_eq!(l.queued, [Command::SetRunning(true), Command::SetFrequency { hz: 99e6 }]);
    }

    #[test]
    fn device_settings_sent_while_lent_merge() {
        let (mut l, mut e) = (Loans::new(), engine());
        let _dev = hold(&mut l, &mut e);
        l.cmd(&mut e, Command::SetDeviceSettings(serde_json::json!({ "gain_db": 20, "ppm": 3 })));
        l.cmd(&mut e, Command::SetDeviceSettings(serde_json::json!({ "gain_db": 30, "bias_tee": true })));
        assert_eq!(l.queued, [Command::SetDeviceSettings(serde_json::json!({ "gain_db": 30, "ppm": 3, "bias_tee": true }))]);
    }

    #[test]
    fn a_close_while_lent_drops_the_radio_as_it_comes_back() {
        let (mut l, mut e) = (Loans::new(), engine());
        let _dev = hold(&mut l, &mut e);
        let waiter = job(&mut l, &mut e, 1);
        l.cmd(&mut e, Command::CloseDevice);
        assert!(e.step(0.0).contains(&Event::DeviceClosed), "closed now, not when it comes back");
        assert!(l.step_job().is_none(), "the holder is dropped: its radio is closed");
        l.poll(&mut e);
        assert!(e.session().sample_rate().is_none());
        assert_eq!(waiter.try_recv(), Ok(true), "the waiter hears there is no radio");
        assert!(!l.lent());
    }

    /// Reads `left` samples in steps, then finishes; says whether it was dropped unfinished.
    struct Count {
        left: usize,
        dropped: std::sync::mpsc::Sender<bool>,
    }

    impl RadioJob for Count {
        fn poll(&mut self, dev: &mut dyn sdr_core::Device, budget: usize) -> bool {
            let mut buf = vec![sdr_core::Complex32::default(); budget.min(self.left)];
            self.left -= dev.read(&mut buf).unwrap();
            self.left == 0
        }
    }

    impl Drop for Count {
        fn drop(&mut self) {
            _ = self.dropped.send(self.left > 0);
        }
    }

    fn job(l: &mut Loans, e: &mut Engine, left: usize) -> Receiver<bool> {
        let (dropped, rx) = channel();
        l.lend(e, Box::new(Count { left, dropped }));
        rx
    }

    #[test]
    fn a_job_is_stepped_then_gives_the_radio_back() {
        let (mut l, mut e) = (Loans::new(), engine());
        let done = job(&mut l, &mut e, 1_000_000);
        l.cmd(&mut e, Command::SetFrequency { hz: 100e6 });
        let mut steps = 0;
        while l.job.is_some() {
            assert!(l.step_job().is_none());
            steps += 1;
        }
        assert!(steps > 1, "the budget splits the work into steps");
        assert_eq!(done.try_recv(), Ok(false), "finished, not dropped");
        l.poll(&mut e);
        assert!(e.session().sample_rate().is_some() && !l.lent());
        assert!(e.step(0.0).contains(&Event::FrequencyChanged { hz: 100e6 }), "the queue is replayed");
    }

    #[test]
    fn a_job_waits_for_the_one_before_and_a_close_drops_it() {
        let (mut l, mut e) = (Loans::new(), engine());
        let dev = hold(&mut l, &mut e);
        let dropped = job(&mut l, &mut e, usize::MAX);
        assert_eq!(l.waiting.len(), 1, "waiting");
        release(&mut l, &mut e, &dev);
        assert!(l.job.is_some(), "the job got the radio as it came back");
        assert!(l.step_job().is_none());
        l.cmd(&mut e, Command::CloseDevice);
        l.step_job();
        assert_eq!(dropped.try_recv(), Ok(true), "dropped unfinished, so its tab hears");
        l.poll(&mut e);
        assert!(!l.lent() && e.session().sample_rate().is_none());
    }

    #[test]
    fn a_job_without_a_radio_is_dropped() {
        let mut l = Loans::new();
        let mut e = Engine::new(Registry::default());
        assert_eq!(job(&mut l, &mut e, 1).try_recv(), Ok(true));
    }

    /// A tab's tool tunes the radio back when done; dropped unfinished or panicking, its tab hears why.
    #[test]
    fn a_tool_reports_how_it_ended() {
        use sdr_core::Device;
        let mut dev = sdr_dev_demo::DemoDevice::new(None);
        let at = dev.frequency();
        let (rx, mut job) = tool(eframe::egui::Context::default(), Err, |dev, _, send| {
            send(Ok("note"));
            _ = dev.set_frequency(dev.frequency() + 1e6);
            Some(Ok("done"))
        });
        assert!(job.poll(&mut dev, 1));
        drop(job);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Ok("note"), Ok("done")]);
        assert_eq!(dev.frequency(), at, "tuned back");
        let (rx, job) = tool(eframe::egui::Context::default(), Err::<&str, _>, |_, _, _| None);
        drop(job);
        assert_eq!(rx.try_recv(), Ok(Err("No radio is open.".into())));
        let (rx, mut job) = tool(eframe::egui::Context::default(), Err::<&str, _>, |_, _, _| panic!("scan bug"));
        assert!(job.poll(&mut dev, 1));
        assert!(matches!(rx.try_recv(), Ok(Err(e)) if e.contains("scan bug")));
    }

    /// A decoder that panics on its first block.
    struct Panics;
    impl sdr_plugin_api::RxChannel for Panics {
        fn process(&mut self, _: &[sdr_core::Complex32], _: &mut sdr_plugin_api::ChannelOutput) {
            panic!("decoder bug");
        }
        fn settings(&self) -> serde_json::Value {
            serde_json::Value::Null
        }
        fn set_settings(&mut self, _: serde_json::Value) -> sdr_core::Result<()> {
            Ok(())
        }
    }
    struct PanicsPlugin;
    impl sdr_plugin_api::RxChannelPlugin for PanicsPlugin {
        fn descriptor(&self) -> sdr_plugin_api::ChannelDescriptor {
            sdr_plugin_api::ChannelDescriptor { id: "panics", name: "Panics", min_sample_rate: 50_000.0 }
        }
        fn create(&self, _: serde_json::Value, _: f64) -> sdr_core::Result<Box<dyn sdr_plugin_api::RxChannel>> {
            Ok(Box::new(Panics))
        }
    }
    /// A radio job that panics on its first poll.
    struct PanicJob;
    impl RadioJob for PanicJob {
        fn poll(&mut self, _: &mut dyn sdr_core::Device, _: usize) -> bool {
            panic!("sweep bug");
        }
    }

    /// Polls the engine thread until an event matches (5 s at most).
    fn wait_for(h: &mut EngineHandle, want: impl Fn(&Event) -> bool) -> bool {
        for _ in 0..500 {
            if h.poll(0.0).iter().any(&want) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    /// On the real DSP thread: a panicking decoder is removed and a panicking radio job dropped,
    /// each with a message, and the radio goes on working.
    #[test]
    fn a_panicking_decoder_or_job_leaves_the_radio_working() {
        let mut reg = Registry::default();
        sdr_dev_demo::register(&mut reg);
        reg.add_rx_channel(PanicsPlugin);
        let mut h = EngineHandle::new(reg, || {});
        let d = sdr_dev_demo::info();
        h.send(Command::OpenDevice { driver: d.driver, id: d.id });
        h.send(Command::SetRunning(true));
        h.send(Command::AddChannel { plugin: "panics".into(), offset_hz: 0.0, settings: serde_json::Value::Null });
        assert!(wait_for(&mut h, |e| matches!(e, Event::Error(m) if m.contains("decoder bug"))), "no decoder error");
        assert!(wait_for(&mut h, |e| matches!(e, Event::Spectrum { .. })), "the radio stopped with the decoder");
        h.run_job(Box::new(PanicJob));
        assert!(wait_for(&mut h, |e| matches!(e, Event::Error(m) if m.contains("sweep bug"))), "no job error");
        h.send(Command::SetFrequency { hz: 101e6 });
        assert!(wait_for(&mut h, |e| *e == Event::FrequencyChanged { hz: 101e6 }), "the radio did not come back");
    }
}
