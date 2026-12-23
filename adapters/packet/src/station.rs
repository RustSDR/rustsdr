//! The packet station without devices: frames heard (from demodulated audio, 1200 baud AFSK or
//! 9600 baud G3RUH) go to the traffic monitor, the KISS clients and the BBS gateway; what the
//! gateway, the digipeater, the beacon and the KISS clients want sent waits for the channel
//! (carrier detect, p-persistence, slot time) and comes out as one burst of audio. Nothing is ever
//! sent while the station is not armed: no answer, no digipeat, no beacon. Time is the caller's
//! clock in seconds, so it is tested without waiting.

use crate::telnet::Telnet;
use ax25::{Address, Event, Frame, Kind, Link, kiss};
use sdr_dsp::packet::{AfskDemod, G3ruhDemod, afsk_modulate, g3ruh_modulate, hdlc_bits, with_fcs};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Channel access in KISS units (10 ms), with the KISS defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    /// Flags before the data, for the transmitter to come up.
    pub txdelay: u8,
    /// Sends in a free slot with probability (p + 1) / 256.
    pub persist: u8,
    pub slot: u8,
    pub txtail: u8,
    /// Ignore carrier detect (only for full-duplex links, e.g. satellites).
    pub full_duplex: bool,
}

impl Default for Access {
    fn default() -> Self {
        Self { txdelay: 50, persist: 63, slot: 10, txtail: 1, full_duplex: false }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// The gateway's callsign-SSID: callers connect to it.
    pub call: Address,
    /// The BBS's telnet listener, host:port.
    pub bbs: String,
    /// Strip ANSI and map CP437 to ASCII on the way to the radio.
    pub plain: bool,
    pub max_sessions: usize,
    /// A session with nothing sent either way this long is closed.
    pub idle_s: f64,
    /// Base callsigns (no SSID); a non-empty allow list admits only those.
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    /// KISS TNC listener (`None`: off).
    pub kiss: Option<String>,
    pub link: ax25::Config,
    pub access: Access,
    /// Longest burst of audio, seconds (the keyer refuses more than 10 s).
    pub max_burst_s: f64,
    /// 1200 (AFSK) or 9600 (G3RUH FSK, through the rig's 9600 data port).
    pub baud: u32,
    /// Repeat frames whose next digipeater is our callsign-SSID (armed only).
    pub digipeat: bool,
    /// Minutes between UI beacons with the station ID (armed only; 0 = off, at least 10).
    pub beacon_min: f64,
    /// The beacon's text after the callsign.
    pub beacon_text: String,
}

impl Config {
    pub fn new(call: Address, bbs: &str) -> Config {
        Config {
            call,
            bbs: bbs.into(),
            plain: true,
            max_sessions: 2,
            idle_s: 600.0,
            allow: Vec::new(),
            deny: Vec::new(),
            kiss: None,
            link: ax25::Config::default(),
            access: Access::default(),
            max_burst_s: 9.0,
            baud: 1200,
            digipeat: false,
            beacon_min: 0.0,
            beacon_text: "packet gateway to a BBS".into(),
        }
    }

    /// Seconds between beacons, never under 10 minutes; `None`: no beacon.
    pub fn beacon_interval_s(&self) -> Option<f64> {
        (self.beacon_min > 0.0).then(|| (self.beacon_min * 60.0).max(MIN_BEACON_S))
    }

    fn admits(&self, call: &str) -> bool {
        let has = |l: &[String]| l.iter().any(|c| c.trim().eq_ignore_ascii_case(call));
        !has(&self.deny) && (self.allow.is_empty() || has(&self.allow))
    }
}

/// One burst to send: the frames (without FCS) and their audio, unit amplitude.
pub struct Burst {
    pub frames: Vec<Vec<u8>>,
    pub audio: Vec<f32>,
    /// Destination callsigns, for the transmit log.
    pub to: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionInfo {
    pub call: String,
    /// Connected to the BBS.
    pub bbs: bool,
    /// Bytes from the caller to the BBS, and back.
    pub up: usize,
    pub down: usize,
    pub idle_s: f64,
}

struct Session {
    link: Link,
    bbs: Option<TcpStream>,
    telnet: Telnet,
    /// Bytes for the BBS not yet taken by its socket.
    to_bbs: Vec<u8>,
    last: f64,
    /// Close once everything queued has been acknowledged.
    closing: bool,
    up: usize,
    down: usize,
}

/// Stop reading the BBS while this much waits for the radio (TCP then holds it back).
const BACKLOG: usize = 2048;
const MONITOR_LINES: usize = 300;
/// Beacons at most every 10 minutes.
pub const MIN_BEACON_S: f64 = 600.0;

enum Demod {
    Afsk(AfskDemod),
    G3ruh(G3ruhDemod),
}

impl Demod {
    fn process(&mut self, audio: &[f32]) -> Vec<Vec<u8>> {
        match self {
            Demod::Afsk(d) => d.process(audio),
            Demod::G3ruh(d) => d.process(audio),
        }
    }

    fn dcd(&self) -> bool {
        match self {
            Demod::Afsk(d) => d.dcd(),
            Demod::G3ruh(d) => d.dcd(),
        }
    }
}

pub struct Station {
    pub cfg: Config,
    armed: bool,
    demod: Option<(f64, Demod)>,
    last_beacon: f64,
    sessions: Vec<Session>,
    kiss: Option<TcpListener>,
    clients: Vec<(TcpStream, kiss::Decoder)>,
    queue: Vec<Vec<u8>>,
    next_slot: f64,
    rng: u32,
    /// Recent frames heard and sent, one line each.
    pub monitor: VecDeque<String>,
    /// Lines ever added to the monitor (to tell which are new).
    pub monitor_total: u64,
    /// Audio rate of the bursts.
    pub tx_rate: f64,
}

impl Station {
    /// Opens the KISS listener if configured; refuses a KISS address that is not loopback unless
    /// `kiss_any` (other software on the network could then key the rig).
    pub fn new(cfg: Config, tx_rate: f64, kiss_any: bool) -> Result<Station, String> {
        if ![1200, 9600].contains(&cfg.baud) {
            return Err(format!("{} baud: the station runs 1200 or 9600 baud", cfg.baud));
        }
        let kiss = match &cfg.kiss {
            Some(addr) => {
                let sa = addr.to_socket_addrs().map_err(|e| format!("KISS address {addr}: {e}"))?.next().ok_or(format!("KISS address {addr} not found"))?;
                if !sa.ip().is_loopback() && !kiss_any {
                    return Err(format!("the KISS port listens on this computer only (127.0.0.1); {addr} would let the network key your rig"));
                }
                let l = TcpListener::bind(sa).map_err(|e| format!("KISS port {addr}: {e}"))?;
                l.set_nonblocking(true).map_err(|e| e.to_string())?;
                Some(l)
            }
            None => None,
        };
        Ok(Station {
            cfg,
            armed: false,
            demod: None,
            last_beacon: f64::NEG_INFINITY,
            sessions: Vec::new(),
            kiss,
            clients: Vec::new(),
            queue: Vec::new(),
            next_slot: 0.0,
            rng: 0x2545_F491,
            monitor: VecDeque::new(),
            monitor_total: 0,
            tx_rate,
        })
    }

    pub fn kiss_addr(&self) -> Option<std::net::SocketAddr> {
        self.kiss.as_ref().and_then(|l| l.local_addr().ok())
    }

    pub fn kiss_clients(&self) -> usize {
        self.clients.len()
    }

    /// Armed: the station may answer callers and send. Disarming drops every session and
    /// everything waiting to go out.
    pub fn set_armed(&mut self, on: bool) {
        if !on && self.armed {
            self.stop();
        }
        self.armed = on;
    }

    pub fn armed(&self) -> bool {
        self.armed
    }

    /// Drops every session (their BBS connections close) and the transmit queue.
    pub fn stop(&mut self) {
        self.sessions.clear();
        self.queue.clear();
    }

    /// Someone is sending on the channel.
    pub fn dcd(&self) -> bool {
        self.demod.as_ref().is_some_and(|d| d.1.dcd())
    }

    pub fn sessions(&self, now: f64) -> Vec<SessionInfo> {
        self.sessions
            .iter()
            .map(|s| SessionInfo { call: s.link.peer.to_string(), bbs: s.bbs.is_some(), up: s.up, down: s.down, idle_s: now - s.last })
            .collect()
    }

    fn note(&mut self, line: String) {
        if self.monitor.len() >= MONITOR_LINES {
            self.monitor.pop_front();
        }
        self.monitor.push_back(line);
        self.monitor_total += 1;
    }

    /// Received audio (mono) at `rate`.
    pub fn audio(&mut self, samples: &[f32], rate: f64, now: f64) {
        if self.demod.as_ref().is_none_or(|d| d.0 != rate) {
            let d = if self.cfg.baud == 9600 { Demod::G3ruh(G3ruhDemod::new(rate, 9600.0)) } else { Demod::Afsk(AfskDemod::new(rate)) };
            self.demod = Some((rate, d));
        }
        let frames = self.demod.as_mut().map(|d| d.1.process(samples)).unwrap_or_default();
        for f in frames {
            self.heard(&f, now);
        }
    }

    /// A frame heard on the air (without FCS).
    pub fn heard(&mut self, bytes: &[u8], now: f64) {
        let wire = kiss::encode(bytes);
        self.clients.retain_mut(|c| c.0.write_all(&wire).is_ok());
        // A modulo 128 S frame reads only as such; the link of its sender says which to use.
        let Some(mut f) = Frame::decode(bytes).or_else(|| Frame::decode_with(bytes, true)) else { return };
        if self.sessions.iter().any(|s| s.link.peer == f.src && s.link.extended())
            && let Some(e) = Frame::decode_with(bytes, true)
        {
            f = e;
        }
        self.note(format!("RX {}", f.describe()));
        if !self.armed {
            return;
        }
        if let Some(d) = self.digipeat(&f, bytes) {
            self.queue.push(d);
            return;
        }
        if f.dest != self.cfg.call || !f.delivered() {
            return;
        }
        if let Some(s) = self.sessions.iter_mut().find(|s| s.link.peer == f.src) {
            s.link.receive(&f, now);
            return;
        }
        match f.kind {
            Kind::Sabm => self.answer(&f, now),
            Kind::Sabme if self.cfg.link.modulo128 => self.answer(&f, now),
            Kind::Sabme | Kind::Disc => self.reply(&f, Kind::Dm),
            Kind::Dm | Kind::Ua | Kind::Ui => {}
            _ if f.command => self.reply(&f, Kind::Dm),
            _ => {}
        }
    }

    /// The frame to repeat, when digipeating is on and the next digipeater in its path is us:
    /// the same bytes with our has-been-repeated bit set (the frame's modulus does not matter).
    fn digipeat(&self, f: &Frame, bytes: &[u8]) -> Option<Vec<u8>> {
        let i = f.digis.iter().position(|d| !d.1)?;
        if !self.cfg.digipeat || f.digis[i].0 != self.cfg.call || f.src == self.cfg.call {
            return None;
        }
        let mut out = bytes.to_vec();
        out[7 * (2 + i) + 6] |= 0x80;
        Some(out)
    }

    fn reply(&mut self, f: &Frame, kind: Kind) {
        let r = Frame::new(&self.cfg.call, &f.src, &f.return_path(), false, kind, f.pf);
        self.queue.push(r.encode());
    }

    /// A caller: busy (DM) when full or not admitted, else a session and the BBS connection.
    fn answer(&mut self, f: &Frame, now: f64) {
        let base = f.src.call.clone();
        if self.sessions.len() >= self.cfg.max_sessions || !self.cfg.admits(&base) {
            self.note(format!("-- {} refused ({})", f.src, if self.cfg.admits(&base) { "all sessions busy" } else { "not on the allow list" }));
            return self.reply(f, Kind::Dm);
        }
        let mut link = Link::new(self.cfg.call.clone(), f.src.clone(), f.return_path(), self.cfg.link.clone());
        link.receive(f, now);
        link.events();
        let bbs = connect(&self.cfg.bbs);
        let call = &self.cfg.call;
        link.send(format!("{call} RustSDR packet gateway to a BBS.\r").as_bytes());
        let mut closing = false;
        if let Err(e) = &bbs {
            link.send(b"The BBS cannot be reached now. 73\r");
            self.note(format!("-- {}: BBS {}: {e}", f.src, self.cfg.bbs));
            closing = true;
        }
        self.note(format!("-- {} connected", f.src));
        self.sessions.push(Session { link, bbs: bbs.ok(), telnet: Telnet::new(self.cfg.plain), to_bbs: Vec::new(), last: now, closing, up: 0, down: 0 });
    }

    /// KISS clients, the BBS connections, link timers; what is to be sent joins the queue.
    pub fn poll(&mut self, now: f64) {
        self.poll_kiss();
        let mut out = Vec::new();
        let mut notes = Vec::new();
        let idle_s = self.cfg.idle_s;
        for s in &mut self.sessions {
            s.link.tick(now);
            for e in s.link.events() {
                match e {
                    Event::Data(d) => {
                        s.up += d.len();
                        s.last = now;
                        s.to_bbs.extend(s.telnet.to_bbs(&d));
                    }
                    Event::Disconnected(why) => notes.push(format!("-- {} disconnected: {why}", s.link.peer)),
                    Event::Connected => {}
                }
            }
            if let Some(bbs) = &mut s.bbs {
                let mut gone = flush(bbs, &mut s.to_bbs).is_err();
                let mut buf = [0u8; 1024];
                while !gone && s.link.pending() < BACKLOG {
                    match bbs.read(&mut buf) {
                        Ok(0) => gone = true,
                        Ok(n) => {
                            let (text, reply) = s.telnet.from_bbs(&buf[..n]);
                            s.down += text.len();
                            s.last = now;
                            s.link.send(&text);
                            s.to_bbs.extend(reply);
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => gone = true,
                    }
                }
                if gone {
                    s.bbs = None;
                    s.closing = true;
                }
            }
            if !s.closing && now - s.last > idle_s {
                s.link.send(b"Idle too long, disconnecting. 73\r");
                s.closing = true;
            }
            if s.closing && s.link.connected() && s.link.pending() == 0 {
                s.bbs = None;
                s.link.disconnect(now);
            }
            out.extend(s.link.output(now).iter().map(Frame::encode));
        }
        self.sessions.retain(|s| s.link.state() != ax25::State::Disconnected);
        for n in notes {
            self.note(n);
        }
        if self.armed {
            self.queue.extend(out);
            if let Some(every) = self.cfg.beacon_interval_s()
                && now - self.last_beacon >= every
            {
                self.last_beacon = now;
                let id = Address { call: "ID".into(), ssid: 0 };
                let text = format!("{} {}", self.cfg.call, self.cfg.beacon_text.trim());
                self.queue.push(Frame::ui(&self.cfg.call, &id, &[], text.trim().as_bytes()).encode());
            }
        }
    }

    fn poll_kiss(&mut self) {
        if let Some(l) = &self.kiss {
            while let Ok((c, _)) = l.accept() {
                if c.set_nonblocking(true).is_ok() {
                    self.clients.push((c, kiss::Decoder::default()));
                }
            }
        }
        let mut cmds = Vec::new();
        self.clients.retain_mut(|(c, dec)| {
            let mut buf = [0u8; 1024];
            loop {
                match c.read(&mut buf) {
                    Ok(0) => return false,
                    Ok(n) => cmds.extend(dec.push(&buf[..n])),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(_) => return false,
                }
            }
        });
        for cmd in cmds {
            let a = &mut self.cfg.access;
            match cmd {
                kiss::Command::Data { frame, .. } => self.kiss_send(frame),
                kiss::Command::TxDelay(v) => a.txdelay = v,
                kiss::Command::Persistence(v) => a.persist = v,
                kiss::Command::SlotTime(v) => a.slot = v,
                kiss::Command::TxTail(v) => a.txtail = v,
                kiss::Command::FullDuplex(v) => a.full_duplex = v,
                kiss::Command::SetHardware(_) | kiss::Command::Return => {}
            }
        }
    }

    /// A frame from a KISS client: sent only while armed, and only from the operator's callsign.
    fn kiss_send(&mut self, frame: Vec<u8>) {
        let why = match Frame::decode(&frame) {
            None => Some("not an AX.25 frame".to_string()),
            Some(f) if f.src.call != self.cfg.call.call => Some(format!("from {}, not your callsign {}", f.src, self.cfg.call.call)),
            Some(_) if !self.armed => Some("the station is not armed".into()),
            Some(_) => None,
        };
        match why {
            Some(why) => self.note(format!("-- KISS frame not sent: {why}")),
            None => self.queue.push(frame),
        }
    }

    fn random(&mut self) -> u8 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 24) as u8
    }

    /// Frames waiting to go out.
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// The next burst, when the channel lets us: never while not armed or while someone else
    /// sends (unless full duplex); in a free slot with probability (p + 1) / 256.
    pub fn burst(&mut self, now: f64) -> Option<Burst> {
        if self.queue.is_empty() || !self.armed || now < self.next_slot {
            return None;
        }
        let slot = f64::from(self.cfg.access.slot.max(1)) / 100.0;
        if (self.dcd() && !self.cfg.access.full_duplex) || self.random() > self.cfg.access.persist {
            self.next_slot = now + slot;
            return None;
        }
        let a = &self.cfg.access;
        let baud = f64::from(self.cfg.baud);
        let flags = |units: u8| (f64::from(units) / 100.0 * baud / 8.0).ceil() as usize;
        let (pre, post) = (flags(a.txdelay).max(2), flags(a.txtail).max(1));
        // Bits per frame: bytes + FCS, a flag, worst-case stuffing (one bit in five).
        let secs = |n: usize| (n + 3) as f64 * 8.0 * 1.2 / baud;
        let mut total = (pre + post) as f64 * 8.0 / baud;
        let mut take = 0;
        for f in &self.queue {
            if take > 0 && total + secs(f.len()) > self.cfg.max_burst_s {
                break;
            }
            total += secs(f.len());
            take += 1;
        }
        let frames: Vec<Vec<u8>> = self.queue.drain(..take).collect();
        let with: Vec<Vec<u8>> = frames.iter().map(|f| with_fcs(f)).collect();
        let refs: Vec<&[u8]> = with.iter().map(Vec::as_slice).collect();
        let bits = hdlc_bits(&refs, pre, post);
        let audio = if self.cfg.baud == 9600 { g3ruh_modulate(&bits, baud, self.tx_rate) } else { afsk_modulate(&bits, self.tx_rate) };
        let mut to = Vec::new();
        for f in frames.iter().filter_map(|f| Frame::decode(f)) {
            self.note(format!("TX {}", f.describe()));
            let d = f.dest.to_string();
            if !to.contains(&d) {
                to.push(d);
            }
        }
        Some(Burst { frames, audio, to })
    }
}

fn connect(addr: &str) -> Result<TcpStream, String> {
    let sa = addr.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("address not found")?;
    let s = TcpStream::connect_timeout(&sa, Duration::from_secs(3)).map_err(|e| e.to_string())?;
    s.set_nonblocking(true).map_err(|e| e.to_string())?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

/// Writes what the socket takes now; the rest waits.
fn flush(s: &mut TcpStream, buf: &mut Vec<u8>) -> std::io::Result<()> {
    while !buf.is_empty() {
        match s.write(buf) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf.drain(..n);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
