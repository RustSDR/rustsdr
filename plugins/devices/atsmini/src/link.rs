//! The remote link: switches the status log on (and off again if it switched it on), reads the
//! status lines, and drives a tune key by key, waiting for the radio to settle between rounds.
//!
//! The port carries bytes only: nothing here can touch DTR or RTS (on the ESP32-S3's USB serial,
//! RTS on with DTR off resets the chip).

use crate::proto::{self, Mode, Next, Status, Tuner};

/// A byte link to the radio.
pub trait Port: Send {
    /// What has arrived, without waiting (0: nothing yet).
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()>;
}

/// How long to listen for a running status log before sending `t` (it toggles).
const LISTEN_S: f64 = 1.0;
/// No line this long after `t`: the radio is not answering.
const ANSWER_S: f64 = 2.0;
/// While silent, `t` again this often (the user may switch the remote on meanwhile).
const RETRY_S: f64 = 5.0;
/// A live log that stops for this long counts as silent.
const LOST_S: f64 = 3.0;
/// Lines from this long after a key are taken to show its effect.
const SETTLE_S: f64 = 0.6;
/// A round of keys with no settled answer this long ends the tune.
const ROUND_S: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Just opened: listening whether the log already runs.
    Listening,
    /// Sent `t`, waiting for lines.
    Asked,
    Live,
    /// No status lines: the source runs on a dial typed by hand.
    Silent,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Listening | State::Asked => "connecting",
            State::Live => "live",
            State::Silent => "silent",
        }
    }
}

pub const SILENT_HINT: &str = "No status from the ATS-Mini. Check that it is switched on and that the cable carries data. \
Firmware 2.34 and newer: on the radio set Settings › USB Port › Ad hoc (it is Off from the factory); older firmware always listens. \
Close other programs that use the port. Until it answers, type the radio's dial frequency and pick its mode here: the audio and spectrum work without the link.";

pub struct Link {
    port: Box<dyn Port>,
    line: Vec<u8>,
    state: State,
    /// When the link opened, or when `t` was last sent.
    since: f64,
    heard_at: f64,
    /// `t` was sent and lines came after it: send `t` again on close.
    log_ours: bool,
    asked: bool,
    dead: bool,
    pub status: Option<Status>,
    pub message: Option<String>,
    tuner: Option<Tuner>,
    /// When the last keys went out; `None` when none are waiting for their effect.
    sent_at: Option<f64>,
    settled: Option<Status>,
}

impl Link {
    pub fn new(port: Box<dyn Port>, now: f64) -> Self {
        Self {
            port,
            line: Vec::new(),
            state: State::Listening,
            since: now,
            heard_at: now,
            log_ours: false,
            asked: false,
            dead: false,
            status: None,
            message: None,
            tuner: None,
            sent_at: None,
            settled: None,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The dial and mode a tune is heading for.
    pub fn target(&self) -> Option<(Option<f64>, Option<Mode>)> {
        self.tuner.as_ref().map(|t| (t.hz, t.mode))
    }

    /// Head for `hz` and/or `mode`; a part left `None` keeps what an earlier request asked.
    pub fn tune(&mut self, hz: Option<f64>, mode: Option<Mode>) {
        let t = self.tuner.take().unwrap_or_default();
        self.tuner = Some(Tuner::new(hz.or(t.hz), mode.or(t.mode)));
        self.message = None;
        if self.sent_at.is_none()
            && let Some(st) = self.status.clone()
            && self.state == State::Live
        {
            self.step(&st, self.heard_at);
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        if self.dead {
            return;
        }
        if let Err(e) = self.port.write(bytes) {
            self.fail(e);
        }
    }

    fn fail(&mut self, e: std::io::Error) {
        self.dead = true;
        self.state = State::Silent;
        self.tuner = None;
        self.message = Some(format!("The ATS-Mini's port failed ({e}). Unplugged? Open the source again once it is back; until then the dial is typed by hand."));
    }

    pub fn poll(&mut self, now: f64) {
        let mut buf = [0u8; 512];
        while !self.dead {
            match self.port.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\n' {
                            let line = String::from_utf8_lossy(&self.line).into_owned();
                            self.line.clear();
                            if let Some(st) = proto::parse(&line) {
                                self.heard(st, now);
                            }
                        } else if self.line.len() < 256 {
                            self.line.push(b);
                        }
                    }
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => break,
                Err(e) => self.fail(e),
            }
        }
        match self.state {
            State::Listening if now - self.since >= LISTEN_S => self.ask(now),
            State::Asked if now - self.since >= ANSWER_S => {
                self.state = State::Silent;
                self.message = Some(SILENT_HINT.into());
            }
            State::Silent if !self.dead && now - self.since >= RETRY_S => self.ask(now),
            State::Live if now - self.heard_at >= LOST_S => {
                self.state = State::Silent;
                self.since = now;
                self.message = Some(SILENT_HINT.into());
            }
            _ => {}
        }
        if self.sent_at.is_some_and(|t| now - t > ROUND_S) {
            self.sent_at = None;
            self.tuner = None;
            self.message = Some("The ATS-Mini stopped answering while tuning.".into());
        }
    }

    fn ask(&mut self, now: f64) {
        self.send(b"t");
        self.asked = true;
        self.since = now;
        if self.state != State::Silent {
            self.state = State::Asked;
        }
    }

    fn heard(&mut self, st: Status, now: f64) {
        if self.state != State::Live {
            // Lines after our `t`: the log is ours to switch off again.
            self.log_ours |= self.asked;
            self.state = State::Live;
            self.message = None;
        }
        self.heard_at = now;
        self.status = Some(st.clone());
        match self.sent_at {
            Some(t) if now - t >= SETTLE_S => {
                if self.settled.as_ref().is_some_and(|s| s.tuning_key() == st.tuning_key()) {
                    self.sent_at = None;
                    self.step(&st, now);
                } else {
                    self.settled = Some(st);
                }
            }
            Some(_) => {}
            None => self.step(&st, now),
        }
    }

    fn step(&mut self, st: &Status, now: f64) {
        let Some(t) = &mut self.tuner else { return };
        match t.next(st) {
            Next::Send(keys) => {
                self.sent_at = Some(now);
                self.settled = None;
                self.send(&keys);
            }
            Next::Done => {
                let off = t.hz.map_or(0.0, |hz| hz - st.dial_hz);
                self.tuner = None;
                if off.abs() >= 1.0 {
                    self.message = Some(format!("The ATS-Mini's step stops it {off:+.0} Hz from there; the spectrum shows its real dial."));
                }
            }
            Next::Fail(m) => {
                self.tuner = None;
                self.message = Some(m);
            }
        }
    }

    /// Switches the status log off again if this link switched it on.
    pub fn close(&mut self) {
        if self.log_ours {
            self.send(b"t");
            self.log_ours = false;
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{Mock, MockPort};
    use std::sync::{Arc, Mutex};

    fn link(mock: &Arc<Mutex<Mock>>) -> Link {
        Link::new(Box::new(MockPort(mock.clone())), 0.0)
    }

    /// Runs the radio and the link for `secs` from `t0`, 50 ms at a time.
    fn run(mock: &Arc<Mutex<Mock>>, l: &mut Link, t0: f64, secs: f64) -> f64 {
        let mut t = t0;
        while t < t0 + secs {
            mock.lock().unwrap().tick(t);
            l.poll(t);
            t += 0.05;
        }
        t
    }

    #[test]
    fn switches_the_log_on_and_off_only_if_it_was_off() {
        let m = Mock::shared(Default::default());
        let mut l = link(&m);
        run(&m, &mut l, 0.0, 0.9);
        assert!(m.lock().unwrap().got.is_empty(), "listens before it toggles");
        run(&m, &mut l, 0.9, 1.0);
        assert_eq!(m.lock().unwrap().got, b"t");
        assert_eq!(l.state(), State::Live);
        assert_eq!(l.status.as_ref().unwrap().dial_hz, 13_920_000.0);
        drop(l);
        assert_eq!(m.lock().unwrap().got, b"tt");
        assert!(!m.lock().unwrap().logging);

        // A log already running is left as it was.
        let m = Mock::shared(Default::default());
        m.lock().unwrap().logging = true;
        let mut l = link(&m);
        run(&m, &mut l, 0.0, 2.0);
        assert_eq!(l.state(), State::Live);
        drop(l);
        assert!(m.lock().unwrap().got.is_empty());
        assert!(m.lock().unwrap().logging);
    }

    #[test]
    fn a_silent_radio_says_what_to_check() {
        let m = Mock::shared(Default::default());
        m.lock().unwrap().deaf = true;
        let mut l = link(&m);
        let t = run(&m, &mut l, 0.0, 3.2);
        assert_eq!(l.state(), State::Silent);
        assert!(l.message.as_deref().unwrap().contains("USB Port"));
        // It asks again later; never switching a log off it did not see.
        run(&m, &mut l, t, 6.0);
        assert_eq!(m.lock().unwrap().got, b"tt");
        drop(l);
        assert_eq!(m.lock().unwrap().got, b"tt", "no t on close: the log never answered");
    }

    #[test]
    fn tunes_the_real_radios_way_and_follows_the_knob() {
        let m = Mock::shared(Default::default());
        let mut l = link(&m);
        let t = run(&m, &mut l, 0.0, 2.0);
        l.tune(Some(14_074_000.0), Some(Mode::Usb));
        let t = run(&m, &mut l, t, 20.0);
        let st = l.status.clone().unwrap();
        assert_eq!((st.dial_hz, st.mode), (14_074_000.0, Mode::Usb), "{:?}", l.message);
        assert_eq!(l.target(), None, "done");
        // The keys: t, seven bands down from ALL to 20M (USB there), 3 turns down with its 10 kHz
        // step, the step on round to 100 Hz (SSB goes on to the fine steps), 40 turns. No F (2.11),
        // no E/e.
        let got = String::from_utf8(m.lock().unwrap().got.clone()).unwrap();
        assert_eq!(got, format!("t{}rrrSSSS{}", "b".repeat(7), "R".repeat(40)));
        assert_eq!(st.band, "20M");
        // The knob: the link follows.
        m.lock().unwrap().turn_knob(-3);
        run(&m, &mut l, t, 1.2);
        assert_eq!(l.status.as_ref().unwrap().dial_hz, 14_073_700.0, "3 steps of 100 Hz down");
    }

    #[test]
    fn new_firmware_sets_the_dial_directly() {
        let m = Mock::shared(Default::default());
        (m.lock().unwrap().version, m.lock().unwrap().layout) = (251, proto::Layout::Fields15);
        let mut l = link(&m);
        let t = run(&m, &mut l, 0.0, 2.0);
        l.tune(Some(7_074_000.0), Some(Mode::Usb));
        run(&m, &mut l, t, 8.0);
        assert_eq!(l.status.as_ref().unwrap().dial_hz, 7_074_000.0);
        let got = String::from_utf8(m.lock().unwrap().got.clone()).unwrap();
        assert_eq!(got, format!("t{}MF7074000\r", "b".repeat(9)), "40M, USB, the dial");
    }
}
