//! JS8Call behaviour around the JS8 decoder: its receive filters, its transmit holds, and its API
//! (JS8Call's API.md: one JSON object `{type, value, params}` per line, TCP on 127.0.0.1:2242 and
//! the same messages by UDP to 127.0.0.1:2242). The API is the receive side, the station's texts
//! and settings, the inbox, and TX.SEND_MESSAGE / TX.SET_TEXT, which only put the text in the
//! transmit box: the user's click on Send transmits it. Desktop only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_ch_js8::js8;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// JS8Call's API port, for TCP and UDP alike.
pub(crate) const PORT: u16 = 2242;
/// JS8Call never transmits below this audio offset (Hz).
pub(crate) const MIN_TX_OFFSET_HZ: f64 = 500.0;
/// Half-width of JS8Call's RX-offset filter (Hz).
const RX_FILTER_HZ: f64 = 10.0;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Js8Prefs {
    /// Undirected text only from within ±10 Hz of the offset.
    pub rx_filter: bool,
    /// Decode band limit: audio offsets outside it are dropped (Hz).
    pub band_lo_hz: f64,
    pub band_hi_hz: f64,
    /// The JS8Call API on port 2242.
    pub api: bool,
    /// JS8Call's station settings (texts, groups, lists, heartbeat acknowledgements).
    pub station: js8::directed::Station,
    /// Decode all speeds at once; the decoder's clock offset (s) and automatic correction; save
    /// each period as WAV.
    pub multi: bool,
    pub clock_offset_s: f64,
    pub auto_clock: bool,
    pub save_wav: bool,
    /// RX block list: decodes from these callsigns are dropped.
    pub rx_block: Vec<String>,
    /// Saved messages for the composer (macros expanded when used).
    pub saved: Vec<String>,
    /// The audio offset "QSY to centre" moves the signal to (Hz).
    pub centre_hz: f64,
    /// Shown after a message's last frame, and where a station's next frame did not come.
    pub eot: String,
    pub mfi: String,
    /// The transmit box shows the addressee and command as pills.
    pub pills: bool,
    /// Band hopping (JS8Call's station hopping list): the receiver follows the schedule when on.
    pub hop: bool,
    pub hops: Vec<super::js8tools::Hop>,
}

impl Default for Js8Prefs {
    fn default() -> Self {
        Self {
            rx_filter: false,
            band_lo_hz: 0.0,
            band_hi_hz: 3_200.0,
            api: false,
            station: Default::default(),
            multi: false,
            clock_offset_s: 0.0,
            auto_clock: false,
            save_wav: false,
            rx_block: Vec::new(),
            saved: Vec::new(),
            centre_hz: 1_500.0,
            // JS8Call's ♢ is not in the app's font.
            eot: "♦".into(),
            mfi: "……".into(),
            pills: true,
            hop: false,
            hops: Vec::new(),
        }
    }
}

/// A `js8` event inside the decode band limit (one without an offset is kept).
pub(crate) fn in_band(p: &Value, lo: f64, hi: f64) -> bool {
    p["freq_hz"].as_f64().is_none_or(|f| (lo..=hi).contains(&f))
}

/// With the RX-offset filter on, undirected text shows only within ±10 Hz of `offset`.
pub(crate) fn rx_shown(p: &Value, filter: bool, offset: f64) -> bool {
    !filter
        || p["to"].as_str().is_some_and(|t| !t.is_empty())
        || p["freq_hz"].as_f64().is_none_or(|f| (f - offset).abs() <= RX_FILTER_HZ)
}

/// A directed message to `call` is still arriving (`receiving` from the `js8_status` event).
pub(crate) fn receiving_for(receiving: &[String], call: &str) -> bool {
    let call = call.trim();
    !call.is_empty() && receiving.iter().any(|to| to.eq_ignore_ascii_case(call))
}

/// What the API answers from: the station and the receiver now.
pub(crate) struct Station {
    pub call: String,
    pub grid: String,
    pub dial: f64,
    pub offset: f64,
    pub speed: js8::Submode,
    pub info: String,
    pub status: String,
    /// The callsign picked for a reply, and the text in the transmit box.
    pub selected: String,
    pub text: String,
}

/// What a program asked the app to change (`*.SET_*`, `TX.*`, `INBOX.STORE_MESSAGE`).
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// TX.SEND_MESSAGE and TX.SET_TEXT: into the transmit box, never sent by the API.
    Text(String),
    Grid(String),
    Info(String),
    Status(String),
    Speed(js8::Submode),
    /// RIG.SET_FREQ: the receiver's dial and/or the transmit audio offset (Hz).
    Freq { dial: Option<f64>, offset: Option<f64> },
    /// INBOX.STORE_MESSAGE: hold `text` for `call`; answered with the new ID.
    Store { call: String, text: String },
}


/// JS8Call's speed numbers.
fn speed(s: js8::Submode) -> u8 {
    match s {
        js8::Submode::Normal => 0,
        js8::Submode::Fast => 1,
        js8::Submode::Turbo => 2,
        js8::Submode::Slow => 4,
        js8::Submode::Ultra => 8,
    }
}

pub(crate) fn speed_of(name: &str) -> Option<u8> {
    js8::Submode::ALL.into_iter().find(|s| s.name() == name).map(speed)
}

fn submode_of(n: u64) -> Option<js8::Submode> {
    js8::Submode::ALL.into_iter().find(|s| speed(*s) as u64 == n)
}

/// INBOX.MESSAGES: the user's messages (READ/UNREAD, numbered from 1 in the order kept) and the
/// ones held for others (STORE, with their own IDs), for `call` only when it is given.
fn inbox_messages(inbox: &js8::directed::Inbox, call: &str) -> Vec<Value> {
    use js8::directed::EntryKind;
    let call = call.trim().to_uppercase();
    let wanted = |from: &str, to: &str| call.is_empty() || [from, to].iter().any(|c| js8::directed::base_call(c) == js8::directed::base_call(&call));
    let mut out: Vec<Value> = inbox
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.kind, EntryKind::Message | EntryKind::Relayed | EntryKind::Delivered) && wanted(&e.path, &e.to))
        .map(|(i, e)| {
            let p = json!({ "_ID": i + 1, "CMD": " MSG", "FROM": e.from, "TO": e.to, "PATH": e.path, "TEXT": e.text, "SNR": e.snr,
                "DIAL": e.dial_hz as u64, "OFFSET": e.offset_hz as u64, "FREQ": (e.dial_hz + e.offset_hz) as u64, "UTC": (e.utc * 1000.0) as u64 });
            json!({ "type": if e.read { "READ" } else { "UNREAD" }, "value": "", "params": p })
        })
        .collect();
    out.extend(inbox.held.iter().filter(|h| !h.delivered && wanted(&h.from, &h.to)).map(|h| {
        let p = json!({ "_ID": h.id, "CMD": " MSG TO:", "FROM": h.from, "TO": h.to, "PATH": h.path, "TEXT": h.text, "UTC": (h.utc * 1000.0) as u64 });
        json!({ "type": "STORE", "value": "", "params": p })
    }));
    out
}

fn message(ty: &str, value: impl Into<String>, mut params: Map<String, Value>, id: Value) -> String {
    params.insert("_ID".into(), id);
    format!("{}\n", json!({ "type": ty, "value": value.into(), "params": params }))
}

fn params(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Where a request came from, for its answer.
#[derive(Clone, Copy, Debug)]
enum Peer {
    Tcp(u64),
    Udp(SocketAddr),
}

/// The API server. Dropping it closes the port and every client.
pub(crate) struct Api {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<Vec<(u64, TcpStream)>>>,
    /// Clients not yet sent the station's callsign.
    new: Receiver<u64>,
    requests: Receiver<(Peer, Value)>,
    udp: Option<UdpSocket>,
    udp_to: SocketAddr,
    /// Latest per audio offset, and per callsign; the RX text lines.
    band: BTreeMap<String, Value>,
    calls: BTreeMap<String, Value>,
    text: VecDeque<String>,
    /// What was last announced: callsign, (dial, offset), time of the last PING.
    call: String,
    freq: (f64, f64),
    ping: f64,
}

impl Drop for Api {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the blocking accept.
        _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        for (_, c) in self.clients.lock().unwrap().drain(..) {
            _ = c.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Api {
    /// Listens on `tcp` (loopback) and sends events by UDP to `udp_to`; `wake` runs when a request arrives.
    pub(crate) fn start(tcp: SocketAddr, udp_to: SocketAddr, wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        let listener = TcpListener::bind(tcp)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let clients: Arc<Mutex<Vec<(u64, TcpStream)>>> = Default::default();
        let (req_tx, requests) = channel();
        let (new_tx, new) = channel();
        let (flag, list, wake) = (stop.clone(), clients.clone(), Arc::new(wake));
        std::thread::Builder::new().name("js8-api".into()).spawn(move || {
            for (id, conn) in (0u64..).zip(listener.incoming()) {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(stream) = conn else { continue };
                let Ok(out) = stream.try_clone() else { continue };
                _ = out.set_write_timeout(Some(Duration::from_millis(200)));
                _ = new_tx.send(id);
                list.lock().unwrap().push((id, out));
                wake();
                let (tx, flag, wake) = (req_tx.clone(), flag.clone(), wake.clone());
                std::thread::spawn(move || read_client(id, stream, &tx, &flag, &*wake));
            }
        })?;
        let udp = UdpSocket::bind(("127.0.0.1", 0)).and_then(|s| s.set_nonblocking(true).map(|()| s)).ok();
        Ok(Self { addr, stop, clients, new, requests, udp, udp_to, band: BTreeMap::new(), calls: BTreeMap::new(), text: VecDeque::new(), call: String::new(), freq: (0.0, 0.0), ping: 0.0 })
    }

    /// To every TCP client and by UDP.
    fn broadcast(&mut self, line: &str) {
        self.clients.lock().unwrap().retain_mut(|(_, c)| c.write_all(line.as_bytes()).is_ok());
        if let Some(u) = &self.udp {
            _ = u.send_to(line.trim_end().as_bytes(), self.udp_to);
        }
    }

    fn reply(&mut self, to: Peer, line: &str) {
        match to {
            Peer::Tcp(id) => self.clients.lock().unwrap().retain_mut(|(i, c)| *i != id || c.write_all(line.as_bytes()).is_ok()),
            Peer::Udp(addr) => {
                if let Some(u) = &self.udp {
                    _ = u.send_to(line.trim_end().as_bytes(), addr);
                }
            }
        }
    }

    /// A `js8` event that passed the band limit; `shown` when it is in the RX window.
    pub(crate) fn heard(&mut self, p: &Value, dial: f64, shown: bool) {
        let rec = &p["record"];
        let text = if rec.is_object() {
            serde_json::from_value::<js8::directed::Record>(rec.clone()).map_or_else(|_| String::new(), |r| r.display())
        } else {
            p["text"].as_str().unwrap_or("").to_string()
        };
        let offset = p["freq_hz"].as_f64().unwrap_or(0.0);
        let utc = (p["utc"].as_f64().unwrap_or(0.0) * 1000.0) as u64;
        let snr = p["snr"].as_f64().unwrap_or(0.0) as i32;
        let common = json!({
            "DIAL": dial as u64, "FREQ": (dial + offset) as u64, "OFFSET": offset as u64, "SNR": snr,
            "SPEED": p["submode"].as_str().and_then(speed_of).unwrap_or(0), "TDRIFT": p["dt"].as_f64().unwrap_or(0.0), "UTC": utc,
        });
        self.broadcast(&message("RX.ACTIVITY", &text, params(common.clone()), json!(-1)));
        if rec.is_object() {
            let mut d = params(common.clone());
            for (k, f) in [("CMD", "cmd"), ("FROM", "from"), ("TO", "to"), ("GRID", "grid"), ("EXTRA", "extra"), ("TEXT", "text")] {
                d.insert(k.into(), rec[f].clone());
            }
            self.broadcast(&message("RX.DIRECTED", &text, d, json!(-1)));
        }
        let grid = p["grid"].as_str().unwrap_or("").to_string();
        if let Some(from) = p["from"].as_str().map(|c| c.trim_matches(['<', '>'])).filter(|c| !c.is_empty()) {
            let mut spot = params(common.clone());
            spot.retain(|k, _| matches!(k.as_str(), "DIAL" | "FREQ" | "OFFSET" | "SNR"));
            spot.insert("CALL".into(), json!(from));
            spot.insert("GRID".into(), json!(grid));
            self.broadcast(&message("RX.SPOT", "", spot, json!(-1)));
            self.calls.insert(from.to_string(), json!({ "SNR": snr, "GRID": grid, "UTC": utc }));
        }
        let mut band = params(common);
        band.retain(|k, _| matches!(k.as_str(), "DIAL" | "FREQ" | "OFFSET" | "SNR" | "UTC"));
        band.insert("TEXT".into(), json!(text));
        self.band.insert((offset as u64).to_string(), Value::Object(band));
        // An hour of activity, as JS8Call's lists keep.
        let old = utc.saturating_sub(3_600_000);
        self.band.retain(|_, v| v["UTC"].as_u64().unwrap_or(0) >= old);
        self.calls.retain(|_, v| v["UTC"].as_u64().unwrap_or(0) >= old);
        if shown {
            self.text.push_back(text);
            if self.text.len() > 100 {
                self.text.pop_front();
            }
        }
    }

    /// Per frame: announcements, then answers to requests. Returns what programs asked to change;
    /// a [`Action::Store`] is answered by [`Api::stored`] once the app has its ID.
    pub(crate) fn poll(&mut self, st: &Station, inbox: &js8::directed::Inbox, now_utc: f64) -> Vec<(Action, Value)> {
        let fresh: Vec<u64> = self.new.try_iter().collect();
        let callsign = message("STATION.CALLSIGN", &st.call, Map::new(), json!(-1));
        if st.call != self.call {
            self.call = st.call.clone();
            self.broadcast(&callsign);
        } else {
            for id in fresh {
                self.reply(Peer::Tcp(id), &callsign);
            }
        }
        if (st.dial, st.offset) != self.freq {
            self.freq = (st.dial, st.offset);
            let f = params(json!({ "DIAL": st.dial as u64, "FREQ": (st.dial + st.offset) as u64, "OFFSET": st.offset as u64 }));
            self.broadcast(&message("RIG.FREQ", "", f, json!(-1)));
        }
        if now_utc - self.ping >= 15.0 {
            self.ping = now_utc;
            let p = params(json!({ "NAME": "RustSDR", "VERSION": env!("CARGO_PKG_VERSION"), "UTC": (now_utc * 1000.0) as u64 }));
            self.broadcast(&message("PING", "", p, json!(-1)));
        }
        let mut asked: Vec<(Peer, Value)> = self.requests.try_iter().collect();
        if let Some(u) = &self.udp {
            let mut buf = [0u8; 8192];
            while let Ok((n, from)) = u.recv_from(&mut buf) {
                if let Ok(v) = serde_json::from_slice(&buf[..n]) {
                    asked.push((Peer::Udp(from), v));
                }
            }
        }
        let mut actions = Vec::new();
        for (from, req) in asked {
            let value = || req["value"].as_str().unwrap_or("").to_string();
            let p = &req["params"];
            let action = match req["type"].as_str().unwrap_or("") {
                "TX.SEND_MESSAGE" | "TX.SET_TEXT" => Some(Action::Text(value())),
                "STATION.SET_GRID" => Some(Action::Grid(value())),
                "STATION.SET_INFO" => Some(Action::Info(value())),
                "STATION.SET_STATUS" => Some(Action::Status(value())),
                "MODE.SET_SPEED" => p["SPEED"].as_u64().and_then(submode_of).map(Action::Speed),
                "RIG.SET_FREQ" => Some(Action::Freq { dial: p["DIAL"].as_f64(), offset: p["OFFSET"].as_f64() }),
                "INBOX.STORE_MESSAGE" => Some(Action::Store { call: p["CALLSIGN"].as_str().unwrap_or("").to_string(), text: p["TEXT"].as_str().unwrap_or("").to_string() }),
                _ => None,
            };
            match action {
                Some(a) => {
                    let to = match from {
                        Peer::Tcp(id) => json!({ "tcp": id }),
                        Peer::Udp(addr) => json!({ "udp": addr.to_string() }),
                    };
                    actions.push((a, json!({ "peer": to, "id": request_id(&req) })));
                }
                None => {
                    if let Some(line) = self.answer(&req, st, inbox) {
                        self.reply(from, &line);
                    }
                }
            }
        }
        actions
    }

    /// Answers an INBOX.STORE_MESSAGE (`ticket` from [`Api::poll`]) with the stored message's ID.
    pub(crate) fn stored(&mut self, ticket: &Value, id: u64) {
        let to = if let Some(n) = ticket["peer"]["tcp"].as_u64() {
            Peer::Tcp(n)
        } else if let Some(addr) = ticket["peer"]["udp"].as_str().and_then(|a| a.parse().ok()) {
            Peer::Udp(addr)
        } else {
            return;
        };
        let line = message("INBOX.MESSAGE", "", params(json!({ "ID": id })), ticket["id"].clone());
        self.reply(to, &line);
    }

    fn answer(&self, req: &Value, st: &Station, inbox: &js8::directed::Inbox) -> Option<String> {
        let id = request_id(req);
        let freq = json!({ "DIAL": st.dial as u64, "FREQ": (st.dial + st.offset) as u64, "OFFSET": st.offset as u64 });
        let (ty, value, p) = match req["type"].as_str()? {
            "STATION.GET_CALLSIGN" => ("STATION.CALLSIGN", st.call.clone(), Map::new()),
            "STATION.GET_GRID" => ("STATION.GRID", st.grid.clone(), Map::new()),
            "RIG.GET_FREQ" => ("RIG.FREQ", String::new(), params(freq)),
            "RX.GET_TEXT" => ("RX.TEXT", self.text.iter().cloned().collect::<Vec<_>>().join("\n"), Map::new()),
            "RX.GET_CALL_ACTIVITY" => ("RX.CALL_ACTIVITY", String::new(), self.calls.clone().into_iter().collect()),
            "RX.GET_BAND_ACTIVITY" => ("RX.BAND_ACTIVITY", String::new(), self.band.clone().into_iter().collect()),
            "MODE.GET_SPEED" => ("MODE.SPEED", String::new(), params(json!({ "SPEED": speed(st.speed) }))),
            "STATION.GET_INFO" => ("STATION.INFO", st.info.clone(), Map::new()),
            "STATION.GET_STATUS" => ("STATION.STATUS", st.status.clone(), Map::new()),
            // JS8Call's name, and the one its API notes also use.
            "RX.GET_CALL_SELECTED" | "RX.GET_SELECTED_CALL" => ("RX.CALL_SELECTED", st.selected.clone(), Map::new()),
            "TX.GET_TEXT" => ("TX.TEXT", st.text.clone(), Map::new()),
            "INBOX.GET_MESSAGES" => {
                let list = inbox_messages(inbox, req["params"]["CALLSIGN"].as_str().unwrap_or(""));
                ("INBOX.MESSAGES", String::new(), params(json!({ "MESSAGES": list })))
            }
            _ => return None,
        };
        Some(message(ty, value, p, id))
    }
}

/// A request's `_ID`, or -1.
fn request_id(req: &Value) -> Value {
    match &req["params"]["_ID"] {
        Value::Null => json!(-1),
        v => v.clone(),
    }
}

/// One TCP client's lines, as JSON requests. A web page could POST here: HTTP closes the client.
fn read_client(id: u64, stream: TcpStream, tx: &Sender<(Peer, Value)>, stop: &AtomicBool, wake: &(dyn Fn() + Send + Sync)) {
    _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        match (&mut reader).take(65_537).read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(_) => return,
        }
        if line.len() > 65_536 {
            return;
        }
        if !line.ends_with('\n') {
            continue;
        }
        let l = line.trim_end();
        if l.ends_with("HTTP/1.1") || l.ends_with("HTTP/1.0") {
            return;
        }
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            _ = tx.send((Peer::Tcp(id), v));
            wake();
        }
        line.clear();
    }
}

impl App {
    /// The station and receiver the API describes.
    fn js8_station(&self) -> Station {
        let dial = self.tx_target("js8").map_or(0.0, |(d, _)| d);
        let p = &self.prefs.tx;
        let st = &self.prefs.js8.station;
        Station {
            call: p.call.trim().to_uppercase(),
            grid: p.grid.trim().to_uppercase(),
            dial,
            offset: p.offset_hz,
            speed: p.js8_speed,
            info: st.info.clone(),
            status: st.status.clone(),
            selected: self.tx.to.as_ref().map_or(String::new(), |t| t.call.clone()),
            text: self.tx.text.clone(),
        }
    }

    /// Starts or stops the API to match the switch; called with the other network servers.
    pub(crate) fn apply_js8_api(&mut self) {
        match (&self.js8api, self.prefs.js8.api) {
            (None, true) => {
                let ctx = self.ctx.clone();
                let lo = SocketAddr::from(([127, 0, 0, 1], PORT));
                match Api::start(lo, lo, move || ctx.request_repaint()) {
                    Ok(a) => self.js8api = Some(a),
                    Err(e) => {
                        self.prefs.js8.api = false;
                        self.error(format!("JS8Call API port {PORT}: {e}"));
                    }
                }
            }
            (Some(_), false) => self.js8api = None,
            _ => {}
        }
    }

    pub(crate) fn poll_js8_api(&mut self) {
        if self.js8api.is_none() {
            return;
        }
        let st = self.js8_station();
        let now = super::decoders::unix_now();
        self.js8_load();
        let Some(api) = self.js8api.as_mut() else { return };
        let actions = api.poll(&st, &self.js8.inbox, now);
        for (action, ticket) in actions {
            match action {
                Action::Text(text) => {
                    let text = text.trim().to_string();
                    // The same checks as the Send button; only the user's click on Send transmits.
                    if !text.is_empty() && self.tx_ready().is_some() && !self.tx.busy() {
                        self.tx.to = None;
                        self.tx.text = text;
                        self.toast("A program put a JS8 message in the transmit box: press Send to transmit it", false);
                    }
                }
                Action::Grid(g) => self.prefs.tx.grid = g.trim().to_uppercase(),
                Action::Info(t) => self.prefs.js8.station.info = t,
                Action::Status(t) => self.prefs.js8.station.status = t,
                Action::Speed(s) => {
                    self.prefs.tx.js8_speed = s;
                    self.resend_js8();
                }
                Action::Freq { dial, offset } => {
                    if let Some(o) = offset {
                        self.prefs.tx.offset_hz = o.clamp(MIN_TX_OFFSET_HZ, 2_800.0);
                    }
                    // Only the receiver moves; the rig follows when the user sends.
                    if let Some(d) = dial.filter(|d| *d > 0.0) {
                        self.js8_tune(d);
                    }
                }
                Action::Store { call, text } => {
                    let id = self.js8_hold(&call, &text);
                    if let (Some(api), Some(id)) = (self.js8api.as_mut(), id) {
                        api.stored(&ticket, id);
                    }
                }
            }
        }
    }

    /// A `js8` event: false when it lies outside the decode band limit (dropped).
    pub(crate) fn js8_filter(&mut self, p: &Value) -> bool {
        let j = &self.prefs.js8;
        if !in_band(p, j.band_lo_hz, j.band_hi_hz) || self.js8_blocked(p) {
            return false;
        }
        let shown = rx_shown(p, j.rx_filter, self.prefs.tx.offset_hz);
        let dial = self.tx_target("js8").map_or(0.0, |(d, _)| d);
        if let Some(a) = &mut self.js8api {
            a.heard(p, dial, shown);
        }
        true
    }

    /// A directed message to the user's callsign is still arriving: JS8Call waits for it to end.
    pub(crate) fn js8_receiving_for_me(&self) -> bool {
        receiving_for(&self.js8.receiving, &self.prefs.tx.call)
    }

    /// The filters row of the JS8 window.
    pub(crate) fn js8_filters_ui(&mut self, ui: &mut egui::Ui) {
        let j = &mut self.prefs.js8;
        ui.horizontal(|ui| {
            ui.checkbox(&mut j.rx_filter, format!("Undirected text only near {:.0} Hz", self.prefs.tx.offset_hz))
                .on_hover_text("As JS8Call's RX filter: text not addressed to anyone shows only within ±10 Hz of your audio offset. Messages to a callsign or group always show. Applies to new lines.");
            ui.label("Decode");
            ui.add(egui::DragValue::new(&mut j.band_lo_hz).range(0.0..=j.band_hi_hz).speed(10.0).suffix(" Hz"));
            ui.label("to");
            ui.add(egui::DragValue::new(&mut j.band_hi_hz).range(j.band_lo_hz..=3_200.0).speed(10.0).suffix(" Hz"))
                .on_hover_text("Decode band limit: decodes outside these audio offsets are dropped (not shown, filed, logged or sent to the API). 0–3200 Hz is the whole passband.");
        });
        if self.js8_receiving_for_me() {
            ui.label(RichText::new("A message to you is still arriving: transmitting waits until it ends").small().color(theme::WARN));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        let at = |f: f64, to: Option<&str>| json!({ "freq_hz": f, "to": to });
        assert!(in_band(&at(1500.0, None), 0.0, 3200.0));
        assert!(!in_band(&at(450.0, None), 500.0, 2500.0));
        assert!(!in_band(&at(2600.0, None), 500.0, 2500.0));
        assert!(in_band(&json!({ "freq_hz": null }), 500.0, 2500.0));
        // RX-offset filter: undirected text within ±10 Hz only; directed always.
        assert!(rx_shown(&at(1700.0, None), false, 1500.0));
        assert!(rx_shown(&at(1509.0, None), true, 1500.0));
        assert!(!rx_shown(&at(1511.0, None), true, 1500.0));
        assert!(rx_shown(&at(1700.0, Some("OZ7TST")), true, 1500.0));
        // Transmit hold: only for a message to us, whatever the case.
        assert!(receiving_for(&["oz7tst".into()], "OZ7TST"));
        assert!(!receiving_for(&["W9XYZ".into()], "OZ7TST"));
        assert!(!receiving_for(&[String::new()], ""));
    }

    /// Over TCP: a decoded frame arrives as RX.ACTIVITY, RX.DIRECTED and RX.SPOT; requests are
    /// answered with their `_ID`.
    #[test]
    fn api_over_tcp() {
        let lo = SocketAddr::from(([127, 0, 0, 1], 0));
        let udp = UdpSocket::bind(lo).unwrap();
        udp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut api = Api::start(lo, udp.local_addr().unwrap(), || {}).unwrap();
        let st = Station { call: "OZ7TST".into(), grid: "JO65".into(), dial: 7_078_000.0, offset: 1500.0, speed: js8::Submode::Normal, info: "QRP".into(), status: "IDLE".into(), selected: "DL2XYZ".into(), text: "HI".into() };
        let mut inbox = js8::directed::Inbox::default();
        let c = TcpStream::connect(api.addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut lines = BufReader::new(c.try_clone().unwrap()).lines();
        let mut next = |ty: &str| loop {
            let v: Value = serde_json::from_str(&lines.next().expect("a line").unwrap()).unwrap();
            if v["type"] == ty {
                return v;
            }
        };
        // Wait for the server to take the client.
        while api.clients.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        api.poll(&st, &inbox, 1_700_000_000.0);
        assert_eq!(next("STATION.CALLSIGN")["value"], "OZ7TST");

        // A synthetic directed message, through the reassembler and the channel's event.
        let mode = js8::Submode::Normal;
        let mut r = js8::Reassembler::new(mode);
        let frames = js8::build_frames("OZ7TST SNR?", "DL2XYZ", "JO31", None, mode);
        let msgs: Vec<_> = frames.iter().enumerate().flat_map(|(k, f)| r.push(f, 1520.0, 1_700_000_000.0 + 15.0 * k as f64)).collect();
        let d = js8::Decoded { frame: frames[0].clone(), freq_hz: 1520.0, dt_s: 0.1, snr_db: -7, quality: 1.0, submode: mode };
        let p = sdr_ch_js8::event(&msgs[0], Some(&d), 1_700_000_000.0).payload;
        api.heard(&p, st.dial, true);
        let a = next("RX.ACTIVITY");
        assert_eq!((a["params"]["DIAL"].as_u64(), a["params"]["OFFSET"].as_u64(), a["params"]["FREQ"].as_u64()), (Some(7_078_000), Some(1520), Some(7_079_520)));
        assert_eq!(a["params"]["_ID"], -1);
        assert!(a["value"].as_str().unwrap().starts_with("DL2XYZ: OZ7TST SNR?"), "{a}");
        let d = next("RX.DIRECTED");
        assert_eq!((d["params"]["FROM"].as_str(), d["params"]["TO"].as_str(), d["params"]["CMD"].as_str()), (Some("DL2XYZ"), Some("OZ7TST"), Some(" SNR?")));
        assert_eq!(next("RX.SPOT")["params"]["CALL"], "DL2XYZ");
        // The same events by UDP.
        let mut buf = [0u8; 4096];
        let n = udp.recv(&mut buf).unwrap();
        assert!(serde_json::from_slice::<Value>(&buf[..n]).unwrap()["type"].is_string());

        let mut w = c;
        // The client's thread reads a request; poll until its answer is on the socket.
        let mut ask = |api: &mut Api, inbox: &js8::directed::Inbox, req: &str| {
            w.write_all(format!("{req}\n").as_bytes()).unwrap();
            w.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
            let mut actions = Vec::new();
            for _ in 0..500 {
                actions.extend(api.poll(&st, inbox, 1_700_000_001.0));
                if !actions.is_empty() || w.peek(&mut [0u8]).is_ok() {
                    break;
                }
            }
            w.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            actions
        };
        ask(&mut api, &inbox, r#"{"type":"RX.GET_BAND_ACTIVITY","value":"","params":{"_ID":42}}"#);
        let b = next("RX.BAND_ACTIVITY");
        assert_eq!(b["params"]["_ID"], 42);
        assert_eq!(b["params"]["1520"]["SNR"].as_i64(), Some(-7));
        assert!(b["params"]["1520"]["TEXT"].as_str().unwrap().contains("SNR?"));
        ask(&mut api, &inbox, r#"{"type":"STATION.GET_CALLSIGN","value":"","params":{}}"#);
        assert_eq!(next("STATION.CALLSIGN")["value"], "OZ7TST");
        for (req, ty, value) in [("STATION.GET_INFO", "STATION.INFO", "QRP"), ("STATION.GET_STATUS", "STATION.STATUS", "IDLE"), ("RX.GET_CALL_SELECTED", "RX.CALL_SELECTED", "DL2XYZ"), ("TX.GET_TEXT", "TX.TEXT", "HI")] {
            ask(&mut api, &inbox, &format!(r#"{{"type":"{req}","value":"","params":{{"_ID":7}}}}"#));
            let v = next(ty);
            assert_eq!((v["value"].as_str(), v["params"]["_ID"].as_i64()), (Some(value), Some(7)), "{req}");
        }
        // Setters come back as actions; nothing is answered for them.
        for (req, want) in [
            (r#"{"type":"STATION.SET_GRID","value":"jo65ab","params":{}}"#, Action::Grid("jo65ab".into())),
            (r#"{"type":"STATION.SET_INFO","value":"40M DIPOLE","params":{}}"#, Action::Info("40M DIPOLE".into())),
            (r#"{"type":"STATION.SET_STATUS","value":"QRV","params":{}}"#, Action::Status("QRV".into())),
            (r#"{"type":"MODE.SET_SPEED","value":"","params":{"SPEED":2}}"#, Action::Speed(js8::Submode::Turbo)),
            (r#"{"type":"MODE.SET_SPEED","value":"","params":{"SPEED":8}}"#, Action::Speed(js8::Submode::Ultra)),
            (r#"{"type":"RIG.SET_FREQ","value":"","params":{"DIAL":14078000,"OFFSET":1200}}"#, Action::Freq { dial: Some(14_078_000.0), offset: Some(1200.0) }),
            (r#"{"type":"TX.SET_TEXT","value":"DL2XYZ HW CPY?","params":{}}"#, Action::Text("DL2XYZ HW CPY?".into())),
        ] {
            assert_eq!(ask(&mut api, &inbox, req).into_iter().map(|a| a.0).collect::<Vec<_>>(), [want], "{req}");
        }
        // A speed JS8Call does not have is ignored.
        assert!(ask(&mut api, &inbox, r#"{"type":"MODE.SET_SPEED","value":"","params":{"SPEED":3}}"#).is_empty());
        // The inbox: a message held for DL2XYZ, stored by a program and answered with its ID.
        let got = ask(&mut api, &inbox, r#"{"type":"INBOX.STORE_MESSAGE","value":"","params":{"CALLSIGN":"DL2XYZ","TEXT":"SEE YOU","_ID":9}}"#);
        let [(Action::Store { call, text }, ticket)] = &got[..] else { panic!("{got:?}") };
        inbox.held.push(js8::directed::Held { id: 3, to: call.clone(), from: "OZ7TST".into(), text: text.clone(), ..Default::default() });
        api.stored(ticket, 3);
        let m = next("INBOX.MESSAGE");
        assert_eq!((m["params"]["ID"].as_u64(), m["params"]["_ID"].as_i64()), (Some(3), Some(9)));
        ask(&mut api, &inbox, r#"{"type":"INBOX.GET_MESSAGES","value":"","params":{"CALLSIGN":"DL2XYZ/P","_ID":10}}"#);
        let list = next("INBOX.MESSAGES");
        let msgs = list["params"]["MESSAGES"].as_array().unwrap();
        assert_eq!(msgs.len(), 1, "{list}");
        assert_eq!((msgs[0]["type"].as_str(), msgs[0]["params"]["_ID"].as_u64(), msgs[0]["params"]["TEXT"].as_str()), (Some("STORE"), Some(3), Some("SEE YOU")));
        ask(&mut api, &inbox, r#"{"type":"INBOX.GET_MESSAGES","value":"","params":{"CALLSIGN":"K1ABC"}}"#);
        assert!(next("INBOX.MESSAGES")["params"]["MESSAGES"].as_array().unwrap().is_empty());
    }
}
