//! Drives the session in real time and mixes channel audio into the output ring.
//! Native: runs on its own thread. Web: stepped from the UI frame loop.
// shortcut: web runs DSP on the UI thread; move it to a Web Worker when WebUSB rates need it (phase 2).

use sdr_audio::Producer;
use sdr_core::{Command, Event};
use sdr_plugin_api::Registry;
use sdr_session::{AudioSink, Engine};

/// Sound-card sink (interleaved stereo): a full ring means we are ahead of the sound card, so the
/// excess is dropped, whole frames only.
fn ring_sink(mut p: Producer<f32>) -> AudioSink {
    Box::new(move |mix| {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(udp) = crate::ui::network::UDP.lock().unwrap().as_mut() {
            udp.send_stereo(mix);
        }
        mix.iter().take(p.slots() & !1).for_each(|&s| _ = p.push(s))
    })
}

/// What the UI holds: same API on native (thread) and web (inline).
pub struct EngineHandle {
    #[cfg(not(target_arch = "wasm32"))]
    tx: std::sync::mpsc::Sender<Msg>,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<Vec<Event>>,
    #[cfg(target_arch = "wasm32")]
    engine: Engine,
}

#[cfg(not(target_arch = "wasm32"))]
enum Msg {
    Cmd(Command),
    Audio(Producer<f32>),
    Tap(u32, Option<sdr_session::ChannelTap>),
    Lend(std::sync::mpsc::Sender<Box<dyn sdr_core::Device>>),
    History(Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>),
    IqTap(Option<sdr_session::IqTap>),
    Recorder(Option<sdr_session::AudioSink>),
}

#[cfg(not(target_arch = "wasm32"))]
impl EngineHandle {
    pub fn new(registry: Registry, repaint: impl Fn() + Send + 'static) -> Self {
        use std::time::{Duration, Instant};
        let (tx, cmd_rx) = std::sync::mpsc::channel::<Msg>();
        let (ev_tx, rx) = std::sync::mpsc::channel();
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
                            Ok(Msg::Audio(p)) => engine.set_audio(ring_sink(p)),
                            Ok(Msg::Tap(id, tap)) => engine.set_channel_tap(id, tap),
                            Ok(Msg::History(h)) => engine.session_mut().set_history(h),
                            Ok(Msg::IqTap(t)) => engine.session_mut().set_iq_tap(t),
                            Ok(Msg::Recorder(r)) => engine.set_recorder(r),
                            Ok(Msg::Lend(to)) => loans.lend(&mut engine, to),
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                        }
                    }
                    loans.poll(&mut engine);
                    let now = Instant::now();
                    let dt = (now - last).as_secs_f64();
                    let events = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.step(dt))).unwrap_or_else(|p| {
                        engine.handle(Command::SetRunning(false));
                        vec![Event::Error(format!("The radio stopped after an internal error: {}", sdr_session::panic_text(&*p)))]
                    });
                    last = now;
                    if !events.is_empty() {
                        if ev_tx.send(events).is_err() {
                            return;
                        }
                        repaint();
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .expect("spawn dsp thread");
        Self { tx, rx }
    }

    pub fn send(&mut self, cmd: Command) {
        _ = self.tx.send(Msg::Cmd(cmd));
    }

    pub fn set_audio(&mut self, p: Producer<f32>) {
        _ = self.tx.send(Msg::Audio(p));
    }

    /// Also sends channel `id`'s own audio to `tap` (speech-to-text); `None` removes it.
    pub fn set_tap(&mut self, id: u32, tap: Option<sdr_session::ChannelTap>) {
        _ = self.tx.send(Msg::Tap(id, tap));
    }

    /// Keeps the raw IQ read from now on in `h` too (None: stop keeping it).
    pub fn set_history(&mut self, h: Option<std::sync::Arc<std::sync::Mutex<sdr_session::history::IqHistory>>>) {
        _ = self.tx.send(Msg::History(h));
    }

    /// Sends every block of raw IQ to `tap` too (None: stop).
    pub fn set_iq_tap(&mut self, tap: Option<sdr_session::IqTap>) {
        _ = self.tx.send(Msg::IqTap(tap));
    }

    /// Sends the speaker mix to `rec` too (None: stop).
    pub fn set_recorder(&mut self, rec: Option<sdr_session::AudioSink>) {
        _ = self.tx.send(Msg::Recorder(rec));
    }

    pub fn poll(&mut self, _dt: f64) -> Vec<Event> {
        self.rx.try_iter().flatten().collect()
    }

    /// Lends the open device out (the receiver yields `None` when there is none); the engine
    /// idles until the borrower drops it (see [`Loan`]).
    pub fn lend_device(&mut self) -> std::sync::mpsc::Receiver<Box<dyn sdr_core::Device>> {
        let (to, from) = std::sync::mpsc::channel();
        _ = self.tx.send(Msg::Lend(to));
        from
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

#[cfg(not(target_arch = "wasm32"))]
type Back = (u64, Box<dyn sdr_core::Device>);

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
}

/// The radio out on loan to a tab's worker, one at a time.
#[cfg(not(target_arch = "wasm32"))]
struct Loans {
    /// Counts OpenDevice/CloseDevice: a loan from an earlier open is dropped when it comes back,
    /// so a closed radio is never taken back (and its USB interface is released).
    open: u64,
    /// The open whose radio is out.
    out: Option<u64>,
    /// Borrow requests made while it is out, served as it comes back (one monitor stopping, the
    /// next one starting).
    waiting: Vec<std::sync::mpsc::Sender<Box<dyn sdr_core::Device>>>,
    /// Commands sent while it is out, replayed in order once it is back in the session.
    queued: Vec<Command>,
    back: (std::sync::mpsc::Sender<Back>, std::sync::mpsc::Receiver<Back>),
}

#[cfg(not(target_arch = "wasm32"))]
impl Loans {
    fn new() -> Self {
        Self { open: 0, out: None, waiting: Vec::new(), queued: Vec::new(), back: std::sync::mpsc::channel() }
    }

    fn lent(&self) -> bool {
        self.out == Some(self.open)
    }

    fn lend(&mut self, engine: &mut Engine, to: std::sync::mpsc::Sender<Box<dyn sdr_core::Device>>) {
        match engine.session_mut().take_device() {
            Some(d) => self.give(d, to),
            None if self.lent() => self.waiting.push(to),
            None => {} // no radio: the borrower sees the sender gone
        }
    }

    /// A borrower that gave up drops the loan, which comes back through [`Loans::poll`].
    fn give(&mut self, d: Box<dyn sdr_core::Device>, to: std::sync::mpsc::Sender<Box<dyn sdr_core::Device>>) {
        self.out = Some(self.open);
        _ = to.send(Box::new(Loan { dev: Some(d), open: self.open, back: self.back.0.clone() }));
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
                // Only the latest tuning counts (a rigctl client during an overnight sweep).
                // shortcut: a partial SetDeviceSettings replaces an earlier one with other keys; merge them if a sender ever sends partial settings while lent.
                if matches!(c, Command::SetFrequency { .. } | Command::SetSampleRate { .. } | Command::SetDeviceSettings(_)) {
                    let kind = std::mem::discriminant(&c);
                    self.queued.retain(|q| std::mem::discriminant(q) != kind);
                }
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
        Self {
            engine: Engine::new(registry),
        }
    }

    pub fn send(&mut self, cmd: Command) {
        self.engine.handle(cmd);
    }

    pub fn set_audio(&mut self, p: Producer<f32>) {
        self.engine.set_audio(ring_sink(p));
    }

    pub fn poll(&mut self, dt: f64) -> Vec<Event> {
        self.engine.step(dt)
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
        l.lend(e, to);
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
}
