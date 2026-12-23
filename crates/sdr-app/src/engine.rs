//! Drives the session in real time and mixes channel audio into the output ring.
//! Native: runs on its own thread. Web: stepped from the UI frame loop.
// shortcut: web runs DSP on the UI thread; move it to a Web Worker when WebUSB rates need it (phase 2).

use sdr_audio::Producer;
use sdr_core::{Command, Event};
use sdr_plugin_api::Registry;
use sdr_session::{AudioSink, Engine};

/// The tab's master volume (f32 bits), 0 when muted; it scales only what goes to the speakers.
type Master = std::sync::Arc<std::sync::atomic::AtomicU32>;

/// Sound-card sink (interleaved stereo): a full ring means we are ahead of the sound card, so the
/// excess is dropped, whole frames only.
fn ring_sink(mut p: Producer<f32>, master: Master) -> AudioSink {
    Box::new(move |mix| {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(udp) = crate::ui::network::UDP.lock().unwrap().as_mut() {
            udp.send_stereo(mix);
        }
        let g = f32::from_bits(master.load(std::sync::atomic::Ordering::Relaxed));
        mix.iter().take(p.slots() & !1).for_each(|&s| _ = p.push(s * g))
    })
}

/// A tool that needs the radio to itself for a while (a sweep). The engine lends it the radio and
/// steps it: on the engine's thread on the desktop, in the page's frame loop in the browser, so one
/// tool runs on both. The radio goes back once `poll` says it is finished, or when the engine
/// drops the job (no radio open, or the radio was closed meanwhile); a job tells its tab so in its
/// `Drop`. Tools that block on the radio from their own thread borrow it with `lend_device`
/// instead (desktop only).
pub(crate) trait RadioJob: Send {
    /// Goes on, reading about `budget` samples at most; true once finished.
    fn poll(&mut self, dev: &mut dyn sdr_core::Device, budget: usize) -> bool;
}

/// Each engine step lets a job read this much signal: a radio whose reads wait blocks that long
/// at most, and the demo radio (which never waits) gives no more than this per step.
const JOB_STEP_S: f64 = 0.1;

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
    #[cfg(target_arch = "wasm32")]
    engine: Engine,
    #[cfg(target_arch = "wasm32")]
    loans: Loans,
    master: Master,
}

#[cfg(not(target_arch = "wasm32"))]
enum Msg {
    Cmd(Command),
    Audio(Producer<f32>, Master),
    Tap(u32, Option<sdr_session::ChannelTap>),
    Lend(std::sync::mpsc::Sender<Box<dyn sdr_core::Device>>),
    Job(Box<dyn RadioJob>),
    History(Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>),
    IqTap(&'static str, Option<sdr_session::IqTap>),
    ChannelIqTap(u32, Option<sdr_session::IqTap>),
    Recorder(Option<sdr_session::AudioSink>),
    ChannelsRecorder(Option<sdr_session::ChannelsSink>),
    Player(Option<sdr_session::AudioSource>),
}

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
        std::thread::Builder::new()
            .name("dsp".into())
            .spawn(move || {
                let mut engine = Engine::new(registry);
                let mut last = Instant::now();
                let mut loans = Loans::new();
                loop {
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(Msg::Cmd(c)) => loans.cmd(&mut engine, c),
                            Ok(Msg::Audio(p, m)) => engine.set_audio(ring_sink(p, m)),
                            Ok(Msg::Tap(id, tap)) => engine.set_channel_tap(id, tap),
                            Ok(Msg::History(h)) => engine.session_mut().set_history(h),
                            Ok(Msg::IqTap(name, t)) => engine.session_mut().set_iq_tap(name, t),
                            // A channel that is gone has nothing to record; the recorder notices it is gone.
                            Ok(Msg::ChannelIqTap(id, t)) => _ = engine.session_mut().set_channel_iq_tap(id, t),
                            Ok(Msg::Recorder(r)) => engine.set_recorder(r),
                            Ok(Msg::ChannelsRecorder(r)) => engine.set_channels_recorder(r),
                            Ok(Msg::Player(p)) => engine.set_player(p),
                            Ok(Msg::Lend(to)) => loans.lend(&mut engine, Borrower::Thread(to)),
                            Ok(Msg::Job(job)) => loans.lend(&mut engine, Borrower::Job(job)),
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                        }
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
        Self { tx, rx, waiting, dropped, master: Master::new(1f32.to_bits().into()) }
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
    pub fn set_channel_iq_tap(&mut self, id: u32, tap: Option<sdr_session::IqTap>) {
        _ = self.tx.send(Msg::ChannelIqTap(id, tap));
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

    /// Lends the open device out (the receiver yields `None` when there is none); the engine
    /// idles until the borrower drops it (see [`Loan`]).
    pub fn lend_device(&mut self) -> std::sync::mpsc::Receiver<Box<dyn sdr_core::Device>> {
        let (to, from) = std::sync::mpsc::channel();
        _ = self.tx.send(Msg::Lend(to));
        from
    }

    /// Lends the radio to `job` (after the borrower before it, if one has it) and steps it.
    pub(crate) fn run_job(&mut self, job: Box<dyn RadioJob>) {
        _ = self.tx.send(Msg::Job(job));
    }

}

/// Spawns a worker that borrows the radio. If it panics, `crashed(text)` goes to its tab on `tx`
/// (the radio has gone back already: its [`Loan`] dropped while unwinding), so the tab shows it
/// stopped with the error instead of running forever.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_worker<M: Send + 'static>(
    name: &str,
    tx: std::sync::mpsc::Sender<M>,
    ctx: eframe::egui::Context,
    crashed: fn(String) -> M,
    body: impl FnOnce(std::sync::mpsc::Sender<M>, eframe::egui::Context) + Send + 'static,
) {
    let (sos, wake) = (tx.clone(), ctx.clone());
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(tx, ctx))) {
                _ = sos.send(crashed(format!("Stopped after an internal error: {}", sdr_session::panic_text(&*p))));
                wake.request_repaint();
            }
        })
        .expect("spawn worker thread");
}

type Back = (u64, Box<dyn sdr_core::Device>);

/// Who borrows the radio: a worker thread (desktop only), or a job the engine steps.
enum Borrower {
    #[cfg(not(target_arch = "wasm32"))]
    Thread(std::sync::mpsc::Sender<Box<dyn sdr_core::Device>>),
    Job(Box<dyn RadioJob>),
}

/// The radio as a worker borrows it: it goes back to the engine when dropped, also when the worker
/// panics or its result is never read.
#[cfg(not(target_arch = "wasm32"))]
struct Loan {
    dev: Option<Box<dyn sdr_core::Device>>,
    /// The open (see [`Loans::open`]) it was lent from.
    open: u64,
    back: std::sync::mpsc::Sender<Back>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Loan {
    fn drop(&mut self) {
        if let Some(d) = self.dev.take() {
            _ = self.back.send((self.open, d));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl sdr_core::Device for Loan {
    fn info(&self) -> &sdr_core::DeviceInfo {
        self.dev.as_ref().unwrap().info()
    }
    fn sample_rate(&self) -> f64 {
        self.dev.as_ref().unwrap().sample_rate()
    }
    fn set_sample_rate(&mut self, hz: f64) -> sdr_core::Result<()> {
        self.dev.as_mut().unwrap().set_sample_rate(hz)
    }
    fn frequency(&self) -> f64 {
        self.dev.as_ref().unwrap().frequency()
    }
    fn set_frequency(&mut self, hz: f64) -> sdr_core::Result<()> {
        self.dev.as_mut().unwrap().set_frequency(hz)
    }
    fn read(&mut self, buf: &mut [sdr_core::Complex32]) -> sdr_core::Result<usize> {
        self.dev.as_mut().unwrap().read(buf)
    }
    fn sample_rates(&self) -> Vec<f64> {
        self.dev.as_ref().unwrap().sample_rates()
    }
    fn settings(&self) -> serde_json::Value {
        self.dev.as_ref().unwrap().settings()
    }
    fn set_settings(&mut self, settings: serde_json::Value) -> sdr_core::Result<()> {
        self.dev.as_mut().unwrap().set_settings(settings)
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        self.dev.as_ref().unwrap().frequency_ranges()
    }
    fn stale_after_retune(&self) -> usize {
        self.dev.as_ref().unwrap().stale_after_retune()
    }
    fn sweep_block(&self) -> usize {
        self.dev.as_ref().unwrap().sweep_block()
    }
    fn start_sweep(&mut self, first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> sdr_core::Result<()> {
        self.dev.as_mut().unwrap().start_sweep(first_hz, step_hz, hops, blocks)
    }
    fn read_sweep(&mut self, buf: &mut [sdr_core::Complex32]) -> sdr_core::Result<f64> {
        self.dev.as_mut().unwrap().read_sweep(buf)
    }
    fn stop_sweep(&mut self) -> sdr_core::Result<()> {
        self.dev.as_mut().unwrap().stop_sweep()
    }
}

/// The one place the radio is handed out: to a tab's worker or job, one at a time, while the
/// session idles. What is sent for the radio meanwhile waits here.
struct Loans {
    /// Counts OpenDevice/CloseDevice: a loan from an earlier open is dropped when it comes back,
    /// so a closed radio is never taken back (and its USB interface is released).
    open: u64,
    /// The open whose radio is out.
    out: Option<u64>,
    /// Borrow requests made while it is out, served as it comes back (one monitor stopping, the
    /// next one starting).
    waiting: Vec<Borrower>,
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

    fn lend(&mut self, engine: &mut Engine, b: Borrower) {
        match engine.session_mut().take_device() {
            Some(d) => self.give(d, b),
            None if self.lent() => self.waiting.push(b),
            None => {} // no radio: a worker sees the sender gone, a job is dropped
        }
    }

    /// A worker that gave up drops the loan, which comes back through [`Loans::poll`].
    fn give(&mut self, d: Box<dyn sdr_core::Device>, b: Borrower) {
        self.out = Some(self.open);
        match b {
            #[cfg(not(target_arch = "wasm32"))]
            Borrower::Thread(to) => _ = to.send(Box::new(Loan { dev: Some(d), open: self.open, back: self.back.0.clone() })),
            Borrower::Job(job) => self.job = Some((job, d)),
        }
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
    pub fn new(registry: Registry, _repaint: impl Fn() + Send + 'static) -> Self {
        Self { engine: Engine::new(registry), loans: Loans::new(), master: Master::new(1f32.to_bits().into()) }
    }

    pub fn send(&mut self, cmd: Command) {
        self.loans.cmd(&mut self.engine, cmd);
    }

    /// Lends the radio to `job` (after the job before it, if one has it) and steps it each frame.
    pub(crate) fn run_job(&mut self, job: Box<dyn RadioJob>) {
        self.loans.lend(&mut self.engine, Borrower::Job(job));
    }

    pub fn set_audio(&mut self, p: Producer<f32>) {
        self.engine.set_audio(ring_sink(p, self.master.clone()));
    }

    pub fn set_history(&mut self, h: Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>) {
        self.engine.session_mut().set_history(h);
    }

    pub fn set_iq_tap(&mut self, name: &'static str, tap: Option<sdr_session::IqTap>) {
        self.engine.session_mut().set_iq_tap(name, tap);
    }

    pub fn set_channel_iq_tap(&mut self, id: u32, tap: Option<sdr_session::IqTap>) {
        _ = self.engine.session_mut().set_channel_iq_tap(id, tap);
    }

    pub fn set_recorder(&mut self, rec: Option<sdr_session::AudioSink>) {
        self.engine.set_recorder(rec);
    }

    pub fn set_channels_recorder(&mut self, rec: Option<sdr_session::ChannelsSink>) {
        self.engine.set_channels_recorder(rec);
    }

    pub fn set_player(&mut self, src: Option<sdr_session::AudioSource>) {
        self.engine.set_player(src);
    }

    pub fn poll(&mut self, dt: f64) -> Vec<Event> {
        self.loans.poll(&mut self.engine);
        let crashed = self.loans.step_job();
        let mut events = self.engine.step(dt);
        events.extend(crashed);
        events
    }

    /// The browser steps the engine in the frame, so nothing queues and nothing is dropped.
    pub fn dropped_spectra(&self) -> usize {
        0
    }
}

impl EngineHandle {
    /// Scales everything this tab plays (0 mutes it); receivers keep their own volumes.
    pub fn set_master(&self, gain: f32) {
        self.master.store(gain.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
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

    fn borrow(l: &mut Loans, e: &mut Engine) -> Receiver<Box<dyn sdr_core::Device>> {
        let (to, from) = channel();
        l.lend(e, Borrower::Thread(to));
        from
    }

    #[test]
    fn a_lend_while_lent_gets_the_radio_as_it_comes_back() {
        let (mut l, mut e) = (Loans::new(), engine());
        let first = borrow(&mut l, &mut e).try_recv().unwrap();
        let second = borrow(&mut l, &mut e);
        assert!(second.try_recv().is_err());
        drop(first);
        l.poll(&mut e);
        assert!(second.try_recv().is_ok());
        assert!(e.session().sample_rate().is_none(), "handed to the waiter, not back in the session");
    }

    #[test]
    fn a_waiter_that_gave_up_passes_the_radio_on() {
        let (mut l, mut e) = (Loans::new(), engine());
        let first = borrow(&mut l, &mut e).try_recv().unwrap();
        drop(borrow(&mut l, &mut e));
        let third = borrow(&mut l, &mut e);
        drop(first);
        l.poll(&mut e);
        let dev = third.try_recv().unwrap();
        drop(dev);
        l.poll(&mut e);
        assert!(e.session().sample_rate().is_some());
        assert!(!l.lent());
    }

    #[test]
    fn commands_sent_while_lent_are_replayed_in_order() {
        let (mut l, mut e) = (Loans::new(), engine());
        e.step(0.0);
        let dev = borrow(&mut l, &mut e).try_recv().unwrap();
        l.cmd(&mut e, Command::SetFrequency { hz: 100e6 });
        l.cmd(&mut e, Command::SetRunning(true));
        assert!(e.step(0.0).is_empty(), "nothing handled while lent");
        drop(dev);
        l.poll(&mut e);
        let ev = e.step(0.0);
        assert!(!ev.iter().any(|e| matches!(e, Event::Error(_))), "{ev:?}");
        let at = |want: &Event| ev.iter().position(|e| e == want).unwrap();
        assert!(at(&Event::FrequencyChanged { hz: 100e6 }) < at(&Event::Running(true)));
    }

    #[test]
    fn a_failed_open_while_lent_keeps_the_radio_and_its_queue() {
        let (mut l, mut e) = (Loans::new(), engine());
        e.step(0.0);
        let dev = borrow(&mut l, &mut e).try_recv().unwrap();
        l.cmd(&mut e, Command::SetFrequency { hz: 100e6 });
        l.cmd(&mut e, Command::OpenDevice { driver: "nope".into(), id: String::new() });
        assert!(l.lent(), "still out: the failed open is no new radio");
        let ev = e.step(0.0);
        assert!(!ev.iter().any(|e| matches!(e, Event::Error(m) if m.contains("no device open"))), "{ev:?}");
        drop(dev);
        l.poll(&mut e);
        assert!(e.session().sample_rate().is_some(), "the radio came back");
        assert!(e.step(0.0).contains(&Event::FrequencyChanged { hz: 100e6 }), "and the queue with it");
    }

    #[test]
    fn only_the_latest_tuning_waits_while_lent() {
        let (mut l, mut e) = (Loans::new(), engine());
        let _dev = borrow(&mut l, &mut e).try_recv().unwrap();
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
        let _dev = borrow(&mut l, &mut e).try_recv().unwrap();
        l.cmd(&mut e, Command::SetDeviceSettings(serde_json::json!({ "gain_db": 20, "ppm": 3 })));
        l.cmd(&mut e, Command::SetDeviceSettings(serde_json::json!({ "gain_db": 30, "bias_tee": true })));
        assert_eq!(l.queued, [Command::SetDeviceSettings(serde_json::json!({ "gain_db": 30, "ppm": 3, "bias_tee": true }))]);
    }

    #[test]
    fn a_close_while_lent_drops_the_radio_as_it_comes_back() {
        let (mut l, mut e) = (Loans::new(), engine());
        let dev = borrow(&mut l, &mut e).try_recv().unwrap();
        let waiter = borrow(&mut l, &mut e);
        l.cmd(&mut e, Command::CloseDevice);
        assert!(e.step(0.0).contains(&Event::DeviceClosed), "closed now, not when it comes back");
        drop(dev);
        l.poll(&mut e);
        assert!(e.session().sample_rate().is_none());
        assert!(waiter.recv().is_err(), "the waiter hears there is no radio");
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
        l.lend(e, Borrower::Job(Box::new(Count { left, dropped })));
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
    fn a_job_waits_for_a_worker_and_a_close_drops_it() {
        let (mut l, mut e) = (Loans::new(), engine());
        let dev = borrow(&mut l, &mut e).try_recv().unwrap();
        let dropped = job(&mut l, &mut e, usize::MAX);
        assert!(l.job.is_none(), "waiting");
        drop(dev);
        l.poll(&mut e);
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
