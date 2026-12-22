//! The AX.25 2.2 connected-mode data link (§4.3, §6 and the state descriptions of §C4), modulo 8,
//! for one pair of stations. Event driven: feed it received frames ([`Link::receive`]) and the time
//! ([`Link::tick`]), take the frames to send ([`Link::output`]) and what happened ([`Link::events`]).
//! Time is seconds on any clock the caller likes. SABME (modulo 128) is answered with DM, which
//! tells a 2.2 station to fall back to SABM, as the specification describes.

use crate::frame::{Address, Frame, Kind};
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub struct Config {
    /// Window: I frames sent before an acknowledgement is needed (1–7).
    pub k: usize,
    /// Most info bytes per I frame.
    pub paclen: usize,
    /// Tries before the link is given up.
    pub n2: u32,
    /// First smoothed round-trip estimate; T1 starts at twice this.
    pub srt_s: f64,
    /// Idle time before the link is polled.
    pub t3_s: f64,
}

impl Default for Config {
    /// Values common at 1200 baud.
    fn default() -> Self {
        Self { k: 4, paclen: 128, n2: 10, srt_s: 3.0, t3_s: 180.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Disconnected,
    /// SABM sent, waiting for UA.
    Connecting,
    Connected,
    /// T1 ran out: polling the peer before sending more.
    TimerRecovery,
    /// DISC sent, waiting for UA.
    Disconnecting,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connected,
    Data(Vec<u8>),
    /// The link is down, and why.
    Disconnected(String),
}

pub struct Link {
    pub me: Address,
    pub peer: Address,
    /// Digipeaters towards the peer.
    pub path: Vec<Address>,
    cfg: Config,
    state: State,
    vr: u8,
    va: u8,
    /// Frames from V(A) on, sent or not yet; the first `sent` of them are out (V(S) = V(A) + sent).
    unacked: VecDeque<Vec<u8>>,
    sent: usize,
    queue: VecDeque<u8>,
    rc: u32,
    srt: f64,
    t1: Option<f64>,
    t1_started: f64,
    t3: Option<f64>,
    own_busy: bool,
    peer_busy: bool,
    reject: bool,
    ack_pending: bool,
    out: Vec<Frame>,
    events: Vec<Event>,
}

/// Sequence-number distance from `a` up to `b`, modulo 8.
fn dist(a: u8, b: u8) -> usize {
    (b.wrapping_sub(a) & 7) as usize
}

impl Link {
    pub fn new(me: Address, peer: Address, path: Vec<Address>, cfg: Config) -> Link {
        let srt = cfg.srt_s;
        Link {
            me,
            peer,
            path,
            cfg,
            state: State::Disconnected,
            vr: 0,
            va: 0,
            unacked: VecDeque::new(),
            sent: 0,
            queue: VecDeque::new(),
            rc: 0,
            srt,
            t1: None,
            t1_started: 0.0,
            t3: None,
            own_busy: false,
            peer_busy: false,
            reject: false,
            ack_pending: false,
            out: Vec::new(),
            events: Vec::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn connected(&self) -> bool {
        matches!(self.state, State::Connected | State::TimerRecovery)
    }

    /// Bytes queued or sent but not yet acknowledged.
    pub fn pending(&self) -> usize {
        self.queue.len() + self.unacked.iter().map(Vec::len).sum::<usize>()
    }

    /// The smoothed round-trip time estimate (seconds).
    pub fn srt(&self) -> f64 {
        self.srt
    }

    /// When [`Link::tick`] next has something to do.
    pub fn next_timer(&self) -> Option<f64> {
        match (self.t1, self.t3) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    fn vs(&self) -> u8 {
        (self.va + self.sent as u8) & 7
    }

    fn push(&mut self, command: bool, kind: Kind, pf: bool) {
        self.out.push(Frame::new(&self.me, &self.peer, &self.path, command, kind, pf));
    }

    fn start_t1(&mut self, now: f64) {
        // Doubles on each retry (AX.25 2.2 §6.7.1.3), within sane bounds.
        let t = (2.0 * self.srt * f64::from(1u32 << self.rc.min(4))).clamp(1.0, 120.0);
        self.t1 = Some(now + t);
        self.t1_started = now;
    }

    /// Stops T1; a clean acknowledgement (no retries) updates the round-trip estimate.
    fn stop_t1(&mut self, now: f64) {
        if self.t1.take().is_some() && self.rc == 0 {
            self.srt = (self.srt * 7.0 + (now - self.t1_started)) / 8.0;
        }
    }

    fn start_t3(&mut self, now: f64) {
        self.t3 = Some(now + self.cfg.t3_s);
    }

    fn down(&mut self, why: &str) {
        self.state = State::Disconnected;
        (self.t1, self.t3) = (None, None);
        self.queue.clear();
        self.unacked.clear();
        self.sent = 0;
        self.events.push(Event::Disconnected(why.to_string()));
    }

    /// Fresh sequence numbers; unacknowledged data is kept and sent again.
    fn reset(&mut self) {
        for f in self.unacked.drain(..).rev() {
            for b in f.into_iter().rev() {
                self.queue.push_front(b);
            }
        }
        (self.vr, self.va, self.sent, self.rc) = (0, 0, 0, 0);
        (self.own_busy, self.peer_busy, self.reject, self.ack_pending) = (false, false, false, false);
    }

    /// Calls the peer (SABM).
    pub fn connect(&mut self, now: f64) {
        self.reset();
        self.state = State::Connecting;
        self.push(true, Kind::Sabm, true);
        self.start_t1(now);
    }

    /// Ends the link (DISC); queued data is dropped, so wait for [`Link::pending`] to reach 0 first.
    pub fn disconnect(&mut self, now: f64) {
        match self.state {
            State::Connected | State::TimerRecovery => {
                self.queue.clear();
                self.unacked.clear();
                self.sent = 0;
                self.rc = 0;
                self.t3 = None;
                self.state = State::Disconnecting;
                self.push(true, Kind::Disc, true);
                self.start_t1(now);
            }
            State::Connecting => self.down("connect cancelled"),
            _ => {}
        }
    }

    /// Queues data; it goes out in I frames of at most paclen bytes.
    pub fn send(&mut self, data: &[u8]) {
        self.queue.extend(data);
    }

    /// Our receiver is busy (RNR) or ready again (RR).
    pub fn set_busy(&mut self, busy: bool) {
        if busy != self.own_busy && self.connected() {
            self.own_busy = busy;
            self.s_frame(false, false);
        }
        self.own_busy = busy;
    }

    /// RR or RNR: a response (`command` false) or a poll.
    fn s_frame(&mut self, command: bool, pf: bool) {
        let nr = self.vr;
        let kind = if self.own_busy { Kind::Rnr { nr } } else { Kind::Rr { nr } };
        self.push(command, kind, pf);
        self.ack_pending = false;
    }

    /// Asks the peer where it is (RR/RNR command with P) and waits for its F answer.
    fn enquiry(&mut self, now: f64) {
        self.s_frame(true, true);
        self.state = State::TimerRecovery;
        self.start_t1(now);
    }

    fn nr_ok(&self, nr: u8) -> bool {
        dist(self.va, nr) <= self.sent
    }

    /// Frames up to `nr` are acknowledged.
    fn ack(&mut self, nr: u8) {
        let n = dist(self.va, nr);
        self.unacked.drain(..n);
        self.sent -= n;
        self.va = nr;
    }

    /// In Connected: T1 stops when all is acknowledged, restarts when some was.
    fn check_t1(&mut self, before: u8, now: f64) {
        if self.sent == 0 {
            self.stop_t1(now);
            self.start_t3(now);
        } else if self.va != before {
            self.stop_t1(now);
            self.start_t1(now);
        }
    }

    pub fn receive(&mut self, f: &Frame, now: f64) {
        let pf = f.pf;
        match self.state {
            State::Disconnected => match f.kind {
                Kind::Sabm => {
                    self.reset();
                    self.push(false, Kind::Ua, pf);
                    self.state = State::Connected;
                    self.start_t3(now);
                    self.events.push(Event::Connected);
                }
                Kind::Dm | Kind::Ua | Kind::Ui => {}
                // SABME, DISC and any other command: "not connected".
                _ if f.command || f.kind == Kind::Disc => self.push(false, Kind::Dm, pf),
                _ => {}
            },
            State::Connecting => match f.kind {
                Kind::Ua if pf => self.up(now),
                // Both called at once.
                Kind::Sabm => {
                    self.push(false, Kind::Ua, pf);
                    self.up(now);
                }
                Kind::Dm if pf => self.down("busy: the station refused the connection"),
                Kind::Disc => self.push(false, Kind::Dm, pf),
                _ => {}
            },
            State::Disconnecting => match f.kind {
                Kind::Ua | Kind::Dm if pf => self.down("disconnected"),
                Kind::Disc => self.push(false, Kind::Ua, pf),
                _ if f.command && pf => self.push(false, Kind::Dm, true),
                _ => {}
            },
            State::Connected | State::TimerRecovery => match f.kind {
                Kind::Sabm => {
                    // The peer started over (it may have missed our UA): same as a new link.
                    self.push(false, Kind::Ua, pf);
                    self.reset();
                    self.t1 = None;
                    self.state = State::Connected;
                    self.start_t3(now);
                }
                Kind::Disc => {
                    self.push(false, Kind::Ua, pf);
                    self.down("the other station disconnected");
                }
                Kind::Dm => self.down("the other station reset the link"),
                Kind::Frmr => {
                    self.down("the other station reported a frame error");
                    self.push(false, Kind::Dm, true);
                }
                Kind::Sabme => self.push(false, Kind::Dm, pf),
                Kind::Rr { nr } | Kind::Rnr { nr } | Kind::Rej { nr } | Kind::Srej { nr } => self.supervisory(f, nr, now),
                Kind::I { ns, nr } if f.command => self.information(f, ns, nr, now),
                _ => {}
            },
        }
    }

    fn up(&mut self, now: f64) {
        self.stop_t1(now);
        self.rc = 0;
        self.state = State::Connected;
        self.start_t3(now);
        self.events.push(Event::Connected);
    }

    fn supervisory(&mut self, f: &Frame, nr: u8, now: f64) {
        self.peer_busy = matches!(f.kind, Kind::Rnr { .. });
        if f.command && f.pf {
            self.s_frame(false, true);
        }
        if !self.nr_ok(nr) {
            // A late copy of an old frame: nothing in it is news.
            return;
        }
        let rej = matches!(f.kind, Kind::Rej { .. } | Kind::Srej { .. });
        let before = self.va;
        self.ack(nr);
        if self.state == State::TimerRecovery {
            if !f.command && f.pf {
                // The answer to our poll: resume from what the peer has.
                self.stop_t1(now);
                self.rc = 0;
                self.state = State::Connected;
                self.sent = 0;
                if self.unacked.is_empty() {
                    self.start_t3(now);
                }
            } else if rej {
                self.sent = 0;
            }
        } else if rej {
            self.t1 = None;
            self.sent = 0;
        } else {
            self.check_t1(before, now);
        }
    }

    fn information(&mut self, f: &Frame, ns: u8, nr: u8, now: f64) {
        if !self.nr_ok(nr) {
            return;
        }
        let before = self.va;
        self.ack(nr);
        if self.state == State::Connected {
            self.check_t1(before, now);
        }
        if self.own_busy {
            if f.pf {
                self.s_frame(false, true);
            }
            return;
        }
        if ns == self.vr {
            self.vr = (self.vr + 1) & 7;
            self.reject = false;
            self.events.push(Event::Data(f.info.clone()));
            if f.pf {
                self.s_frame(false, true);
            } else {
                self.ack_pending = true;
            }
        } else if !self.reject {
            self.reject = true;
            self.push(false, Kind::Rej { nr: self.vr }, f.pf);
            self.ack_pending = false;
        } else if f.pf {
            self.s_frame(false, true);
        }
    }

    /// Timers: T1 (no acknowledgement) and T3 (idle).
    pub fn tick(&mut self, now: f64) {
        if self.t1.is_some_and(|t| now >= t) {
            self.t1 = None;
            let given_up = self.rc >= self.cfg.n2;
            match self.state {
                State::Connecting if given_up => self.down("no answer"),
                State::Connecting => {
                    self.rc += 1;
                    self.push(true, Kind::Sabm, true);
                    self.start_t1(now);
                }
                State::Disconnecting if given_up => self.down("disconnected (no answer)"),
                State::Disconnecting => {
                    self.rc += 1;
                    self.push(true, Kind::Disc, true);
                    self.start_t1(now);
                }
                State::Connected => {
                    self.rc = 1;
                    self.enquiry(now);
                }
                State::TimerRecovery if given_up => {
                    self.push(false, Kind::Dm, false);
                    self.down("link lost: no answer");
                }
                State::TimerRecovery => {
                    self.rc += 1;
                    self.enquiry(now);
                }
                State::Disconnected => {}
            }
        }
        if self.t3.is_some_and(|t| now >= t) {
            self.t3 = None;
            if self.state == State::Connected && self.t1.is_none() {
                self.rc = 0;
                self.enquiry(now);
            }
        }
    }

    /// The frames to send now: retransmissions, new I frames within the window, a pending
    /// acknowledgement, and anything the state machine answered.
    pub fn output(&mut self, now: f64) -> Vec<Frame> {
        if self.state == State::Connected && !self.peer_busy {
            let mut any = false;
            loop {
                if self.sent == self.unacked.len() {
                    if self.unacked.len() >= self.cfg.k.clamp(1, 7) || self.queue.is_empty() {
                        break;
                    }
                    let n = self.queue.len().min(self.cfg.paclen.max(1));
                    let data: Vec<u8> = self.queue.drain(..n).collect();
                    self.unacked.push_back(data);
                }
                let ns = self.vs();
                let mut f = Frame::new(&self.me, &self.peer, &self.path, true, Kind::I { ns, nr: self.vr }, false);
                f.info = self.unacked[self.sent].clone();
                self.out.push(f);
                self.sent += 1;
                self.ack_pending = false;
                any = true;
            }
            if any && self.t1.is_none() {
                self.t3 = None;
                self.start_t1(now);
            }
        }
        // A busy peer is polled until it is ready again.
        if self.peer_busy && self.state == State::Connected && self.pending() > 0 && self.t1.is_none() {
            self.start_t1(now);
        }
        if self.ack_pending {
            self.s_frame(false, false);
        }
        std::mem::take(&mut self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(cfg: Config) -> (Link, Link) {
        let (a, b) = (Address::parse("OZ1ABC").unwrap(), Address::parse("OZ2BBS-1").unwrap());
        (Link::new(a.clone(), b.clone(), vec![], cfg.clone()), Link::new(b, a, vec![], cfg))
    }

    fn cfg() -> Config {
        Config { srt_s: 1.0, ..Config::default() }
    }

    /// xorshift: a repeatable channel.
    struct Rng(u32);
    impl Rng {
        fn f(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f64 / u32::MAX as f64
        }
    }

    /// A radio channel that loses, duplicates and reorders frames. Each side's frames arrive in
    /// the order sent, 0.2–0.3 s later, as on one channel; a duplicate (a second digipeater) right
    /// after its original; reordering swaps two I frames of one transmission (they carry the same
    /// N(R)). Stale acknowledgements from frames overtaken by a whole window would be ambiguous
    /// modulo 8, and one radio channel does not do that. SABM is not duplicated: a late copy
    /// restarts the link, as AX.25 2.2 §6.3.4 says it must. Frames pass through encode/decode.
    /// Returns what each side received and the time.
    fn run(a: &mut Link, b: &mut Link, seed: u32, loss: f64, until: impl Fn(&[u8], &[u8], &Link, &Link) -> bool) -> (Vec<u8>, Vec<u8>, f64) {
        let mut rng = Rng(seed);
        let mut air: [VecDeque<(f64, Vec<u8>)>; 2] = Default::default(); // to b, to a
        let (mut got_a, mut got_b) = (Vec::new(), Vec::new());
        let mut now = 0.0;
        while now < 3000.0 {
            for (dir, link) in [(0, &mut *a), (1, &mut *b)] {
                link.tick(now);
                let mut burst = link.output(now);
                for i in 1..burst.len() {
                    if matches!((burst[i - 1].kind, burst[i].kind), (Kind::I { .. }, Kind::I { .. })) && rng.f() < loss {
                        burst.swap(i - 1, i);
                    }
                }
                let at = air[dir].back().map_or(0.0, |x| x.0).max(now + 0.2 + 0.1 * rng.f());
                for f in burst {
                    let copies = if rng.f() < loss { 0 } else if rng.f() < loss && f.kind != Kind::Sabm { 2 } else { 1 };
                    for _ in 0..copies {
                        air[dir].push_back((at, f.encode()));
                    }
                }
            }
            for (dir, q) in air.iter_mut().enumerate() {
                while q.front().is_some_and(|x| x.0 <= now) {
                    let f = Frame::decode(&q.pop_front().unwrap().1).unwrap();
                    let (link, got) = if dir == 0 { (&mut *b, &mut got_b) } else { (&mut *a, &mut got_a) };
                    link.receive(&f, now);
                    for e in link.events() {
                        if let Event::Data(d) = e {
                            got.extend(d);
                        }
                    }
                }
            }
            if until(&got_a, &got_b, a, b) {
                break;
            }
            now += 0.05;
        }
        (got_a, got_b, now)
    }

    #[test]
    fn transfers_kilobytes_both_ways_over_a_bad_channel() {
        let data_a: Vec<u8> = (0..4000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let data_b: Vec<u8> = (0..3000u32).map(|i| (i * 13) as u8).collect();
        for (seed, loss) in [(1, 0.0), (7, 0.1), (99, 0.2), (12, 0.25)] {
            let (mut a, mut b) = pair(cfg());
            a.connect(0.0);
            a.send(&data_a);
            b.send(&data_b); // queued until a calls
            let (got_a, got_b, t) = run(&mut a, &mut b, seed, loss, |ga, gb, a, b| ga.len() >= data_b.len() && gb.len() >= data_a.len() && a.pending() == 0 && b.pending() == 0);
            assert_eq!(got_b, data_a, "seed {seed} loss {loss}");
            assert_eq!(got_a, data_b, "seed {seed} loss {loss}");
            assert!(t < 2000.0, "{t}");
            assert!(a.connected() && b.connected());
            // Then a clean disconnect.
            a.disconnect(t);
            run(&mut a, &mut b, seed + 1, loss, |_, _, a, b| a.state() == State::Disconnected && b.state() == State::Disconnected);
            assert_eq!((a.state(), b.state()), (State::Disconnected, State::Disconnected));
        }
    }

    #[test]
    fn connect_and_disconnect_events() {
        let (mut a, mut b) = pair(cfg());
        a.connect(0.0);
        let sabm = a.output(0.0);
        assert_eq!((sabm.len(), sabm[0].kind, sabm[0].pf, sabm[0].command), (1, Kind::Sabm, true, true));
        b.receive(&sabm[0], 0.1);
        assert_eq!(b.events(), [Event::Connected]);
        let ua = b.output(0.1);
        assert_eq!((ua[0].kind, ua[0].pf, ua[0].command), (Kind::Ua, true, false));
        a.receive(&ua[0], 0.2);
        assert_eq!(a.events(), [Event::Connected]);
        b.disconnect(1.0);
        let disc = b.output(1.0);
        assert_eq!(disc[0].kind, Kind::Disc);
        a.receive(&disc[0], 1.1);
        assert_eq!(a.events(), [Event::Disconnected("the other station disconnected".into())]);
        b.receive(&a.output(1.1)[0], 1.2);
        assert_eq!(b.events(), [Event::Disconnected("disconnected".into())]);
        // Disconnected: an I frame gets DM, a stray UA nothing.
        a.receive(&Frame::new(&b.me, &a.me, &[], true, Kind::I { ns: 0, nr: 0 }, true), 2.0);
        assert_eq!(a.output(2.0)[0].kind, Kind::Dm);
        a.receive(&Frame::new(&b.me, &a.me, &[], false, Kind::Ua, true), 2.0);
        assert!(a.output(2.0).is_empty());
    }

    #[test]
    fn busy_station_and_no_answer() {
        let (mut a, b) = pair(cfg());
        a.connect(0.0);
        a.output(0.0);
        a.receive(&Frame::new(&b.me, &a.me, &[], false, Kind::Dm, true), 0.5);
        assert!(matches!(&a.events()[..], [Event::Disconnected(why)] if why.starts_with("busy")));
        // Nobody answers: N2 tries with growing T1, then down.
        let (mut a, _) = pair(Config { n2: 3, ..cfg() });
        a.connect(0.0);
        let mut sabms = a.output(0.0).len();
        let mut t = 0.0;
        while a.state() != State::Disconnected && t < 200.0 {
            t += 0.1;
            a.tick(t);
            sabms += a.output(t).len();
        }
        assert_eq!(sabms, 4);
        assert_eq!(a.events(), [Event::Disconnected("no answer".into())]);
        // 2 + 4 + 8 + 16 s.
        assert!((29.0..31.0).contains(&t), "{t}");
        // SABME gets DM (no modulo 128 here).
        let (_, mut b) = pair(cfg());
        b.receive(&Frame::new(&a.me, &b.me, &[], true, Kind::Sabme, true), 0.0);
        assert_eq!(b.output(0.0)[0].kind, Kind::Dm);
    }

    #[test]
    fn window_paclen_and_receiver_busy() {
        let (mut a, mut b) = pair(Config { k: 3, paclen: 10, ..cfg() });
        a.connect(0.0);
        b.receive(&a.output(0.0)[0], 0.0);
        a.receive(&b.output(0.0)[0], 0.0);
        assert_eq!(b.events(), [Event::Connected]);
        a.send(&[1; 100]);
        let burst = a.output(0.0);
        assert_eq!(burst.iter().map(|f| f.info.len()).collect::<Vec<_>>(), [10, 10, 10]);
        // b is busy: it takes the frames' acknowledgement but asks for a pause.
        b.set_busy(true);
        for f in &burst {
            b.receive(f, 0.1);
        }
        assert!(b.events().is_empty(), "busy receivers drop I frames");
        let rnr = b.output(0.1);
        assert!(matches!(rnr[..], [Frame { kind: Kind::Rnr { nr: 0 }, .. }]));
        a.receive(&rnr[0], 0.2);
        assert!(a.output(0.2).is_empty(), "nothing while the peer is busy");
        b.set_busy(false);
        let rr = b.output(0.3);
        assert!(matches!(rr[..], [Frame { kind: Kind::Rr { nr: 0 }, .. }]));
        a.receive(&rr[0], 0.4);
        // Still in Connected with 3 unacked: T1 then polls, b answers, a resends.
        a.tick(10.0);
        let poll = a.output(10.0);
        assert!(matches!(poll[..], [Frame { kind: Kind::Rr { .. }, pf: true, command: true, .. }]));
        b.receive(&poll[0], 10.1);
        a.receive(&b.output(10.1)[0], 10.2);
        assert_eq!(a.output(10.2).len(), 3, "the window again");
    }

    /// The round-trip estimate follows a slow peer.
    #[test]
    fn srt_adapts() {
        let (mut a, mut b) = pair(cfg());
        a.connect(0.0);
        b.receive(&a.output(0.0)[0], 0.0);
        a.receive(&b.output(0.0)[0], 0.0);
        let mut t = 0.0;
        for _ in 0..20 {
            a.send(b"x");
            let i = a.output(t);
            b.receive(&i[0], t + 2.5);
            b.events();
            let rr = b.output(t + 2.5);
            a.receive(&rr[0], t + 5.0);
            t += 6.0;
        }
        assert!((4.0..5.1).contains(&a.srt()), "{}", a.srt());
    }
}
