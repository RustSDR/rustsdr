//! Reporting what this station hears: FT8, FT4 and JS8 decodes to PSK Reporter (IPFIX over UDP,
//! format from pskreporter.info/pskdev.html), WSPR decodes to WSPRnet (one form POST per spot,
//! the fields WSPR programs send), and as JS8Call does, JS8 decodes to JS8NET (its JSON messages
//! RX.SPOT, RX.DIRECTED and RX.LOCAL by UDP, once a minute) and the grids stations send to
//! `@APRSIS` to APRS-IS (a position report per station, filed by the user's callsign), the APRS
//! messages they send to `@APRSIS CMD`, and APRS-IS messages for JS8 stations offered as replies
//! (JS8Call's inbound relay). Off until the user ticks it in Settings › Network, and only with the
//! callsign and locator they typed. Nothing goes out by radio unless the user clicks Send. Desktop only.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const PSK_ADDR: &str = "report.pskreporter.info:4739";
const JS8NET_ADDR: &str = "spot.js8call.com:50000";
const APRSIS_ADDR: &str = "rotate.aprs2.net:14580";
/// JS8NET gets its queue once a minute, and the station's own details every 15th time.
const JS8NET_EVERY_S: f64 = 60.0;
/// The same station's position goes to APRS-IS at most this often.
const APRS_SAME_CALL_S: f64 = 600.0;
/// APRS tocall for software without a registered one (the APZ experimental range).
const APRS_TOCALL: &str = "APZRSD";
const WSPRNET_URL: &str = "http://wsprnet.org/post/";
/// PSK Reporter asks for one datagram per five minutes at most (sooner when one is full), and each
/// callsign once an hour.
const SEND_EVERY_S: f64 = 300.0;
const SAME_CALL_S: f64 = 3600.0;
/// Room left in a datagram for spots (well under a typical 1500-byte MTU).
const MAX_DATAGRAM: usize = 1200;

/// PSK Reporter's enterprise number 30351 (0x768F) on every field below.
const ENTERPRISE: [u8; 4] = [0x00, 0x00, 0x76, 0x8F];

/// One heard station for PSK Reporter.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spot {
    pub call: String,
    pub grid: String,
    pub hz: u32,
    pub snr: i8,
    pub mode: String,
    /// Unix seconds of the period it was heard in.
    pub time: u32,
}

fn field(id: u8, len: u16) -> Vec<u8> {
    let mut v = vec![0x80, id];
    v.extend(len.to_be_bytes());
    v.extend(ENTERPRISE);
    v
}

fn string(v: &mut Vec<u8>, s: &str) {
    let b = &s.as_bytes()[..s.len().min(254)];
    v.push(b.len() as u8);
    v.extend(b);
}

/// A set: its id, its length (header included) and the body padded with zeros to 4 bytes.
fn set(id: [u8; 2], mut body: Vec<u8>) -> Vec<u8> {
    body.resize(body.len().next_multiple_of(4), 0);
    let mut v = id.to_vec();
    v.extend(((body.len() + 4) as u16).to_be_bytes());
    v.extend(body);
    v
}

/// The receiver template (callsign, locator, software) and the sender template (callsign,
/// frequency, SNR, mode, locator, information source, flowStartSeconds).
fn templates() -> Vec<u8> {
    let mut rx = vec![0x99, 0x92, 0x00, 0x03, 0x00, 0x01];
    for id in [2, 4, 8] {
        rx.extend(field(id, 0xFFFF));
    }
    let mut tx = vec![0x99, 0x93, 0x00, 0x07];
    for (id, len) in [(1, 0xFFFF), (5, 4), (6, 1), (10, 0xFFFF), (3, 0xFFFF), (11, 1)] {
        tx.extend(field(id, len));
    }
    tx.extend([0x00, 0x96, 0x00, 0x04]);
    let mut v = set([0x00, 0x03], rx);
    v.extend(set([0x00, 0x02], tx));
    v
}

/// One IPFIX datagram: header, the templates when `with_templates`, the receiver record and the
/// spots. `seq` counts spots sent before this datagram; `id` is the session's random observation id.
pub(crate) fn datagram(time: u32, seq: u32, id: u32, me: (&str, &str, &str), spots: &[Spot], with_templates: bool) -> Vec<u8> {
    let mut body = if with_templates { templates() } else { Vec::new() };
    let mut rx = Vec::new();
    for s in [me.0, me.1, me.2] {
        string(&mut rx, s);
    }
    body.extend(set([0x99, 0x92], rx));
    let mut tx = Vec::new();
    for s in spots {
        string(&mut tx, &s.call);
        tx.extend(s.hz.to_be_bytes());
        tx.push(s.snr as u8);
        string(&mut tx, &s.mode);
        string(&mut tx, &s.grid);
        tx.push(1); // automatically extracted
        tx.extend(s.time.to_be_bytes());
    }
    if !spots.is_empty() {
        body.extend(set([0x99, 0x93], tx));
    }
    let mut v = vec![0x00, 0x0A];
    v.extend(((body.len() + 16) as u16).to_be_bytes());
    v.extend(time.to_be_bytes());
    v.extend(seq.to_be_bytes());
    v.extend(id.to_be_bytes());
    v.extend(body);
    v
}

/// Percent-encodes a form value: letters, digits and `-._~` stay.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// The WSPRnet form for one `wspr` event heard with the dial at `dial_hz`; `None` when the event
/// lacks a call, grid or time.
pub(crate) fn wspr_form(rcall: &str, rgrid: &str, dial_hz: f64, p: &Value) -> Option<String> {
    let (call, grid) = (p["call"].as_str()?, p["grid"].as_str()?);
    let t = chrono::DateTime::from_timestamp(p["time"].as_f64()? as i64, 0)?;
    let tqrg = (dial_hz + p["freq_hz"].as_f64()?) / 1e6;
    let fields = [
        ("function", "wspr".to_string()),
        ("rcall", rcall.to_string()),
        ("rgrid", rgrid.to_string()),
        ("rqrg", format!("{:.6}", dial_hz / 1e6)),
        ("date", t.format("%y%m%d").to_string()),
        ("time", t.format("%H%M").to_string()),
        ("sig", format!("{:.0}", p["snr"].as_f64().unwrap_or(0.0))),
        ("dt", format!("{:.1}", p["dt_s"].as_f64().unwrap_or(0.0))),
        ("drift", format!("{:.0}", p["drift"].as_f64().unwrap_or(0.0))),
        ("tqrg", format!("{tqrg:.6}")),
        ("tcall", call.to_string()),
        ("tgrid", grid.to_string()),
        ("dbm", p["dbm"].as_i64().unwrap_or(0).to_string()),
        ("version", format!("RustSDR {}", env!("CARGO_PKG_VERSION"))),
        ("mode", "2".to_string()),
    ];
    Some(fields.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&"))
}

/// `spots` in order, as many to a datagram as `fits` allows (at least one each).
fn batches(mut spots: Vec<Spot>, fits: impl Fn(&[Spot]) -> bool) -> Vec<Vec<Spot>> {
    let mut out = Vec::new();
    while !spots.is_empty() {
        let mut n = spots.len();
        while n > 1 && !fits(&spots[..n]) {
            n -= 1;
        }
        let rest = spots.split_off(n);
        out.push(std::mem::replace(&mut spots, rest));
    }
    out
}

/// A PSK Reporter spot from an `ft8` or `js8` event heard with the dial at `dial_hz`.
pub(crate) fn psk_spot(kind: &str, dial_hz: f64, p: &Value) -> Option<Spot> {
    let (call, snr, time, mode) = match kind {
        // PSK Reporter knows FST4 and FST4W without the period ("FST4-60"), JT65 without the submode.
        "ft8" => (p["call_de"].as_str()?, p["snr_db"].as_f64()?, p["utc"].as_f64()?, p["mode"].as_str().unwrap_or("FT8").split('-').next()?.trim_end_matches(['A', 'B', 'C']).to_string()),
        "js8" => (p["from"].as_str()?, p["snr"].as_f64()?, p["utc"].as_f64()?, "JS8".to_string()),
        _ => return None,
    };
    // Hashed calls (<…>), CQ targets and empty senders are not stations to report.
    if call.len() < 3 || !call.chars().all(|c| c.is_ascii_alphanumeric() || c == '/') {
        return None;
    }
    // A Maidenhead locator: two letters A–R, then two digits (a report such as "R-10" is not one).
    let locator = |g: &&str| {
        let b = g.as_bytes();
        b.len() >= 4 && b[..2].iter().all(|c| (b'A'..=b'R').contains(&c.to_ascii_uppercase())) && b[2..4].iter().all(u8::is_ascii_digit)
    };
    let grid = p["grid"].as_str().filter(locator).unwrap_or("");
    Some(Spot {
        call: call.to_uppercase(),
        grid: grid.to_string(),
        hz: (dial_hz + p["freq_hz"].as_f64()?).round() as u32,
        snr: snr.round().clamp(-128.0, 127.0) as i8,
        mode,
        time: time as u32,
    })
}

/// The APRS-IS passcode of a callsign: the public hash every APRS-IS client computes from the
/// callsign without its SSID.
pub(crate) fn aprs_passcode(call: &str) -> u16 {
    let base = call.split('-').next().unwrap_or("").to_uppercase();
    let mut b = base.into_bytes();
    if b.len() % 2 == 1 {
        b.push(0);
    }
    b.chunks(2).fold(0x73E2u16, |h, p| h ^ ((p[0] as u16) << 8) ^ p[1] as u16) & 0x7FFF
}

/// A callsign as APRS takes it: the base callsign, with a `/digits` suffix as its SSID.
fn aprs_call(call: &str) -> String {
    let call = call.trim().to_uppercase();
    let base = sdr_ch_js8::js8::directed::base_call(&call);
    match call.split('/').find(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
        Some(ssid) if call != base => format!("{base}-{ssid}"),
        _ => base,
    }
}

/// The APRS position (`ddmm.mmN`, `dddmm.mmE`) of the centre of a Maidenhead square.
fn aprs_position(grid: &str) -> Option<(String, String)> {
    let (lat, lon) = super::location::maidenhead_parse(grid)?;
    let f = |v: f64, width: usize, pos: char, neg: char| {
        let a = v.abs();
        format!("{:0width$}{:05.2}{}", a.trunc() as u32, a.fract() * 60.0, if v < 0.0 { neg } else { pos })
    };
    Some((f(lat, 2, 'N', 'S'), f(lon, 3, 'E', 'W')))
}

/// The APRS-IS position report for a station that sent `@APRSIS GRID <grid>` (a `js8` event), heard
/// by `by` with the dial at `dial_hz`, as JS8Call files it: `FROM>TOCALL,qAS,BY:=pos/posG#JS8 …`.
pub(crate) fn aprs_spot(by: &str, dial_hz: f64, p: &Value) -> Option<(String, String)> {
    if p["to"].as_str() != Some("@APRSIS") || p["cmd"].as_str() != Some("GRID") {
        return None;
    }
    let from = p["from"].as_str()?;
    let grid = p["text"].as_str()?.split_whitespace().find(|w| matches!(w.len(), 4 | 6 | 8) && super::location::maidenhead_parse(w).is_some())?;
    let (lat, lon) = aprs_position(grid)?;
    let mhz = (dial_hz + p["freq_hz"].as_f64().unwrap_or(0.0)) / 1e6;
    let snr = p["snr"].as_f64().unwrap_or(0.0).round() as i32;
    let mut comment = format!("{mhz:.6}MHz {snr:+03}dB");
    if from.contains('/') {
        comment = format!("{from} {comment}");
    }
    let comment: String = comment.chars().take(42).collect();
    let call = aprs_call(from);
    Some((call.clone(), format!("{call}>{APRS_TOCALL},qAS,{}:={lat}/{lon}G#JS8 {comment}\n", aprs_call(by))))
}

/// An APRS message (`:ADDRESSEE:text{id}`): a 9-character addressee, at most 67 printable
/// characters, an optional message number.
fn aprs_message_ok(t: &str) -> bool {
    if !t.is_ascii() || t.len() < 12 || !t.starts_with(':') || t.as_bytes()[10] != b':' {
        return false;
    }
    let to = &t[1..10];
    if to.trim().is_empty() || !to.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-' || c == b' ') {
        return false;
    }
    let (msg, id) = match t[11..].rsplit_once('{') {
        Some((m, id)) => (m, Some(id)),
        None => (&t[11..], None),
    };
    !msg.trim().is_empty()
        && msg.len() <= 67
        && msg.bytes().all(|c| (0x20..0x7f).contains(&c) && !matches!(c, b'|' | b'~' | b'{'))
        && id.is_none_or(|id| (1..=5).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric()))
}

/// The APRS-IS frame for an APRS message a station sent to `@APRSIS CMD` (a `js8` event), heard by
/// `by`, as JS8Call files it: `FROM>TOCALL,qAS,BY::ADDRESSEE:text`; with its key for repeats.
/// Unlike JS8Call only a well-formed APRS message passes: it goes out under the user's callsign.
pub(crate) fn aprs_cmd(by: &str, p: &Value) -> Option<(String, String)> {
    if p["to"].as_str() != Some("@APRSIS") || p["cmd"].as_str() != Some("CMD") {
        return None;
    }
    let from = p["from"].as_str().filter(|f| !f.is_empty() && !f.starts_with('<'))?;
    let text = p["text"].as_str()?.trim_end();
    if !aprs_message_ok(text) {
        return None;
    }
    let call = aprs_call(from);
    Some((format!("{call}|{text}"), format!("{call}>{APRS_TOCALL},qAS,{}:{text}\n", aprs_call(by))))
}

/// An APRS message from APRS-IS (`FROM>PATH::ADDRESSEE:text{id}`): (from, to, text without its
/// number). Acknowledgements, rejections and the server's `#` lines are not messages.
pub(crate) fn aprs_message_in(line: &str) -> Option<(String, String, String)> {
    if line.starts_with('#') {
        return None;
    }
    let (head, info) = line.split_once(':')?;
    let from = head.split_once('>')?.0.trim();
    let m = info.strip_prefix(':')?;
    if m.len() < 10 || !m.is_char_boundary(9) || m.as_bytes()[9] != b':' {
        return None;
    }
    let to = m[..9].trim();
    let text = m[10..].rsplit_once('{').map_or(&m[10..], |(t, _)| t).trim();
    let reply = ["ack", "rej"].iter().any(|w| text.starts_with(w));
    (!from.is_empty() && !to.is_empty() && !text.is_empty() && !reply).then(|| (from.to_string(), to.to_string(), text.to_string()))
}

/// A connection reading APRS-IS messages (`filter t/m`, as JS8Call's inbound relay), reconnecting
/// after 30 s when it drops. Read only: nothing is sent but the login. Stops when dropped.
pub(crate) struct AprsIn {
    stop: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<(String, String, String)>,
}

impl Drop for AprsIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl AprsIn {
    pub(crate) fn start(addr: String, login: String, wake: impl Fn() + Send + 'static) -> Self {
        use std::io::{BufRead, Read, Write};
        let (stop, (tx, rx)) = (Arc::new(AtomicBool::new(false)), std::sync::mpsc::channel());
        let flag = stop.clone();
        std::thread::spawn(move || {
            let timeout = std::time::Duration::from_secs(5);
            while !flag.load(Ordering::Relaxed) {
                let conn = std::net::ToSocketAddrs::to_socket_addrs(&addr.as_str())
                    .ok()
                    .and_then(|mut a| a.next())
                    .and_then(|sa| std::net::TcpStream::connect_timeout(&sa, timeout).ok());
                if let Some(mut s) = conn
                    && s.set_read_timeout(Some(std::time::Duration::from_secs(1))).is_ok()
                    && s.write_all(login.as_bytes()).is_ok()
                {
                    let mut reader = std::io::BufReader::new(s);
                    let mut line = String::new();
                    while !flag.load(Ordering::Relaxed) {
                        match (&mut reader).take(4096).read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) if !line.ends_with('\n') && line.len() < 4096 => continue,
                            Ok(_) => {
                                if let Some(m) = aprs_message_in(line.trim_end()) {
                                    if tx.send(m).is_err() {
                                        return;
                                    }
                                    wake();
                                }
                                line.clear();
                            }
                            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                            Err(_) => break,
                        }
                    }
                }
                for _ in 0..30 {
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        });
        Self { stop, rx }
    }
}

/// The APRS-IS login line for `call`.
pub(crate) fn aprs_login(call: &str) -> String {
    let call = aprs_call(call);
    format!("user {call} pass {} vers RustSDR {}\n", aprs_passcode(&call), env!("CARGO_PKG_VERSION"))
}

/// JS8NET messages for a `js8` event heard with the dial at `dial_hz` by `me` (call, grid):
/// RX.SPOT for the sender, and RX.DIRECTED for a message to a group (`@…`).
pub(crate) fn js8net_messages(me: (&str, &str), dial_hz: f64, p: &Value) -> Vec<Value> {
    let Some(from) = p["from"].as_str().filter(|f| !f.is_empty()) else { return Vec::new() };
    let offset = p["freq_hz"].as_f64().unwrap_or(0.0).round() as i64;
    let dial = dial_hz.round() as i64;
    let snr = p["snr"].as_f64().unwrap_or(0.0).round() as i64;
    let speed = p["submode"].as_str().and_then(super::js8call::speed_of).unwrap_or(0);
    let by = serde_json::json!({ "CALLSIGN": me.0, "GRID": me.1 });
    let grid = p["grid"].as_str().unwrap_or("");
    let mut out = vec![serde_json::json!({ "type": "RX.SPOT", "value": "", "params": {
        "BY": by, "CALLSIGN": from, "GRID": grid, "FREQ": dial + offset, "DIAL": dial, "OFFSET": offset, "SNR": snr, "SPEED": speed,
    } })];
    if let Some(to) = p["to"].as_str().filter(|t| t.starts_with('@')) {
        out.push(serde_json::json!({ "type": "RX.DIRECTED", "value": "", "params": {
            "BY": by, "CMD": p["cmd"].as_str().unwrap_or(""), "FROM": from, "TO": to, "PATH": "", "TEXT": p["text"].as_str().unwrap_or(""),
            "GRID": grid, "EXTRA": "", "FREQ": dial + offset, "DIAL": dial, "OFFSET": offset, "SNR": snr, "SPEED": speed,
        } }));
    }
    out
}

/// Sends APRS-IS lines: login, then each frame, on one short TCP connection.
fn aprs_send(addr: &str, login: &str, frames: &[String]) -> Result<(), String> {
    use std::io::Write;
    use std::net::{TcpStream, ToSocketAddrs};
    let timeout = std::time::Duration::from_secs(5);
    let sa = addr.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("APRS-IS server not found")?;
    let mut s = TcpStream::connect_timeout(&sa, timeout).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    s.write_all(login.as_bytes()).map_err(|e| e.to_string())?;
    for f in frames {
        s.write_all(f.as_bytes()).map_err(|e| e.to_string())?;
    }
    s.flush().map_err(|e| e.to_string())?;
    // A moment for the server to take the lines before the connection closes.
    std::thread::sleep(std::time::Duration::from_millis(500));
    Ok(())
}

#[derive(Default)]
pub(crate) struct Spots {
    queue: Vec<Spot>,
    /// When each callsign was last reported.
    last: HashMap<String, f64>,
    /// Datagrams and spots sent this session, the next send, the last templates, the observation id.
    datagrams: u32,
    seq: u32,
    next: f64,
    templates_at: f64,
    id: u32,
    socket: Option<Arc<UdpSocket>>,
    /// WSPRnet forms waiting, and whether a thread is posting.
    forms: Vec<String>,
    posting: Arc<AtomicBool>,
    pub(crate) psk_sent: u32,
    pub(crate) wspr_sent: Arc<std::sync::atomic::AtomicU32>,
    /// JS8NET: messages waiting, the next send, sends so far, messages sent.
    js8net: Vec<Value>,
    js8net_next: f64,
    js8net_sends: u32,
    pub(crate) js8net_sent: u32,
    /// APRS-IS: frames waiting, when each station was last sent, a thread sending, frames sent.
    aprs: Vec<String>,
    aprs_last: HashMap<String, f64>,
    aprs_posting: Arc<AtomicBool>,
    pub(crate) aprs_sent: Arc<std::sync::atomic::AtomicU32>,
    /// APRS-IS messages for JS8 stations: the connection, and what was offered when (repeats).
    aprs_in: Option<AprsIn>,
    aprs_offered: HashMap<String, f64>,
}

impl App {
    /// A decoder event: queued for upload when the user switched it on and typed a call and locator.
    pub(crate) fn spot_event(&mut self, kind: &str, p: &Value) {
        let (call, grid) = (self.prefs.tx.call.trim().to_uppercase(), self.prefs.tx.grid.trim().to_string());
        if call.is_empty() || grid.is_empty() || !matches!(kind, "ft8" | "js8" | "wspr") {
            return;
        }
        let Some(dial) = self.rig.dec.vfo.and_then(|v| self.rig.channels.iter().find(|c| c.id == v)).map(|c| self.rig.center_hz + c.offset_hz) else { return };
        if kind == "js8" && self.prefs.net.js8net {
            for m in js8net_messages((&call, &grid), dial, p) {
                // One spot per station per minute: the newest.
                let st = &mut self.spots;
                if m["type"] == "RX.SPOT" {
                    st.js8net.retain(|o| o["type"] != "RX.SPOT" || o["params"]["CALLSIGN"] != m["params"]["CALLSIGN"]);
                }
                st.js8net.push(m);
            }
        }
        if kind == "js8"
            && self.prefs.net.aprsis
            && let Some((station, frame)) = aprs_spot(&call, dial, p)
        {
            let now = unix_now();
            let st = &mut self.spots;
            if st.aprs_last.get(&station).is_none_or(|t| now - t >= APRS_SAME_CALL_S) {
                st.aprs_last.insert(station, now);
                st.aprs.push(frame);
            }
        }
        if kind == "js8"
            && self.prefs.net.aprsis_cmd
            && let Some((key, frame)) = aprs_cmd(&call, p)
        {
            // A sender repeats until acknowledged: each message once per 10 minutes.
            let now = unix_now();
            let st = &mut self.spots;
            if st.aprs_last.get(&key).is_none_or(|t| now - t >= APRS_SAME_CALL_S) {
                st.aprs_last.insert(key, now);
                st.aprs.push(frame);
            }
        }
        if kind == "wspr" {
            if self.prefs.net.wsprnet
                && let Some(f) = wspr_form(&call, &grid, dial, p)
            {
                self.spots.forms.push(f);
            }
        } else if self.prefs.net.pskreporter
            && let Some(s) = psk_spot(kind, dial, p)
        {
            let now = unix_now();
            let st = &mut self.spots;
            if st.last.get(&s.call).is_none_or(|t| now - t >= SAME_CALL_S) {
                st.last.insert(s.call.clone(), now);
                st.queue.push(s);
            }
        }
    }

    /// Every frame: a PSK Reporter datagram every five minutes, WSPRnet forms as they come.
    pub(crate) fn spots_poll(&mut self) {
        self.aprs_inbound_poll();
        let now = unix_now();
        let me = (self.prefs.tx.call.trim().to_uppercase(), self.prefs.tx.grid.trim().to_string());
        let js8net = self.prefs.net.js8net;
        let st = &mut self.spots;
        if st.next == 0.0 {
            st.next = now + SEND_EVERY_S;
            let mut b = [0u8; 4];
            st.id = getrandom::fill(&mut b).map_or(1, |_| u32::from_be_bytes(b));
        }
        if now >= st.next && !st.queue.is_empty() {
            st.next = now + SEND_EVERY_S;
            let software = format!("RustSDR {}", env!("CARGO_PKG_VERSION"));
            // Templates in the first three datagrams, then hourly (UDP may lose them).
            let with = st.datagrams < 3 || now - st.templates_at >= 3600.0;
            if with {
                st.templates_at = now;
            }
            // Every full datagram goes now too, so a busy band never leaves a backlog.
            let me = (me.0.as_str(), me.1.as_str(), software.as_str());
            let mut grams = Vec::new();
            for spots in batches(std::mem::take(&mut st.queue), |s| datagram(0, 0, 0, me, s, with).len() <= MAX_DATAGRAM) {
                grams.push(datagram(now as u32, st.seq, st.id, me, &spots, with));
                st.seq += spots.len() as u32;
                st.datagrams += 1;
                st.psk_sent += spots.len() as u32;
            }
            if st.socket.is_none() {
                // One socket for the session: PSK Reporter wants the same source port every time.
                st.socket = UdpSocket::bind("0.0.0.0:0").ok().map(Arc::new);
            }
            if let Some(sock) = st.socket.clone() {
                // The name lookup may block: off the UI thread.
                std::thread::spawn(move || grams.iter().for_each(|b| _ = sock.send_to(b, PSK_ADDR)));
            }
        }
        if st.js8net_next == 0.0 {
            st.js8net_next = now + JS8NET_EVERY_S;
        }
        if now >= st.js8net_next && js8net && !st.js8net.is_empty() {
            st.js8net_next = now + JS8NET_EVERY_S;
            let mut msgs = std::mem::take(&mut st.js8net);
            if st.js8net_sends.is_multiple_of(15) {
                let local = serde_json::json!({ "type": "RX.LOCAL", "value": "", "params": {
                    "CALLSIGN": me.0, "GRID": me.1, "INFO": self.prefs.js8.station.info, "VERSION": format!("RustSDR {}", env!("CARGO_PKG_VERSION")),
                } });
                msgs.insert(0, local);
            }
            st.js8net_sends += 1;
            st.js8net_sent += msgs.len() as u32;
            if st.socket.is_none() {
                st.socket = UdpSocket::bind("0.0.0.0:0").ok().map(Arc::new);
            }
            if let Some(sock) = st.socket.clone() {
                std::thread::spawn(move || {
                    for m in msgs {
                        _ = sock.send_to(m.to_string().as_bytes(), JS8NET_ADDR);
                    }
                });
            }
        }
        if !st.aprs.is_empty() && !st.aprs_posting.swap(true, Ordering::AcqRel) {
            let (frames, busy, sent, login) = (std::mem::take(&mut st.aprs), st.aprs_posting.clone(), st.aprs_sent.clone(), aprs_login(&me.0));
            std::thread::spawn(move || {
                if aprs_send(APRSIS_ADDR, &login, &frames).is_ok() {
                    sent.fetch_add(frames.len() as u32, Ordering::Relaxed);
                }
                busy.store(false, Ordering::Release);
            });
        }
        if !st.forms.is_empty() && !st.posting.swap(true, Ordering::AcqRel) {
            let (forms, busy, sent) = (std::mem::take(&mut st.forms), st.posting.clone(), st.wspr_sent.clone());
            std::thread::spawn(move || {
                for f in forms {
                    if crate::platform::post_form(WSPRNET_URL, f).is_ok() {
                        sent.fetch_add(1, Ordering::Relaxed);
                    }
                }
                busy.store(false, Ordering::Release);
            });
        }
    }

    /// Settings › Network: the two upload switches.
    /// JS8Call's inbound relay, offered: an APRS-IS message for a station heard on JS8 in the last
    /// hour becomes a reply in the JS8 inbox (`@APRSIS MSG TO:CALL text DE SENDER`), sent only on Send.
    fn aprs_inbound_poll(&mut self) {
        let call = self.prefs.tx.call.trim().to_uppercase();
        let want = self.prefs.net.aprsis_inbound && !call.is_empty();
        match (want, self.spots.aprs_in.is_some()) {
            (true, false) => {
                let ctx = self.ctx.clone();
                let login = format!("{} filter t/m\n", aprs_login(&call).trim_end());
                self.spots.aprs_in = Some(AprsIn::start(APRSIS_ADDR.into(), login, move || ctx.request_repaint()));
            }
            (false, true) => self.spots.aprs_in = None,
            _ => {}
        }
        let got: Vec<_> = self.spots.aprs_in.as_ref().map(|a| a.rx.try_iter().collect()).unwrap_or_default();
        if got.is_empty() {
            return;
        }
        self.js8_load();
        let now = unix_now();
        self.spots.aprs_offered.retain(|_, t| now - *t < APRS_SAME_CALL_S);
        for (from, to, text) in got {
            let bare = to.split('-').next().unwrap_or(&to);
            let base = sdr_ch_js8::js8::directed::base_call;
            let Some(js8_call) = self.js8.inbox.heard.iter().rev().find(|h| now - h.2 < 3600.0 && (h.0 == to || base(&h.0) == bare)).map(|h| h.0.clone()) else { continue };
            let key = format!("{from}|{to}|{text}");
            if self.spots.aprs_offered.insert(key, now).is_some() {
                continue;
            }
            let relay = format!("@APRSIS MSG TO:{js8_call} {text} DE {from}").to_uppercase();
            self.js8.inbox.previews.insert(0, sdr_ch_js8::js8::directed::Preview {
                request: format!("APRS-IS: {from} to {to}: {text}"),
                utc: now,
                submode: self.prefs.tx.js8_speed,
                outcome: sdr_ch_js8::js8::directed::Outcome::Reply(relay),
                hb: false,
                approximate: false,
                at: now,
            });
            self.js8.inbox.previews.truncate(50);
            self.toast(format!("An APRS message for {js8_call} (heard on JS8): the JS8 inbox offers to relay it"), false);
        }
    }

    pub(crate) fn spots_settings(&mut self, ui: &mut egui::Ui) {
        let p = &mut self.prefs;
        // Checked folded or not: the callsign and locator are also set under Transmit.
        if p.tx.call.trim().is_empty() || p.tx.grid.trim().is_empty() {
            (p.net.pskreporter, p.net.wsprnet, p.net.js8net, p.net.aprsis) = (false, false, false, false);
        }
        if !theme::fold(ui, "Report what you hear (PSK Reporter, WSPRnet, JS8NET, APRS-IS, hamdv)", "Uploads the stations your FT8, FT4 and JS8 decoders hear to PSK Reporter, your WSPR decodes to WSPRnet, and the Mondrian stations you hear to the hamdv.rfcake.com map, under your callsign and locator, as WSJT-X does. Nothing is sent by radio. Off until you tick it.") {
            return;
        }
        ui.label(RichText::new("Share what your decoders hear, under your callsign. Nothing is sent by radio; off until you tick it.").color(theme::TEXT_DIM));
        egui::Grid::new("spot_station").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Callsign");
            ui.add(egui::TextEdit::singleline(&mut p.tx.call).hint_text("OZ1ABC").desired_width(120.0))
                .on_hover_text("Your callsign (the same as under Transmit); the reports are filed under it");
            ui.end_row();
            ui.label("Locator");
            ui.add(egui::TextEdit::singleline(&mut p.tx.grid).hint_text("JO65").desired_width(120.0))
                .on_hover_text("Your Maidenhead grid square, so the maps place you");
            ui.end_row();
        });
        let ready = !p.tx.call.trim().is_empty() && !p.tx.grid.trim().is_empty();
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.net.pskreporter, "Upload FT8, FT4 and JS8 decodes to PSK Reporter"))
            .on_hover_text("Every five minutes, one small UDP packet to report.pskreporter.info with the callsigns heard since (each callsign once an hour), their frequency, SNR, mode and locator")
            .on_disabled_hover_text("Type your callsign and locator first");
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.net.wsprnet, "Upload WSPR decodes to WSPRnet"))
            .on_hover_text("Each WSPR decode is posted to wsprnet.org as it arrives: the station heard, its locator, power, SNR, drift and frequency")
            .on_disabled_hover_text("Type your callsign and locator first");
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.net.js8net, "Spot JS8 decodes to JS8NET (as JS8Call)"))
            .on_hover_text("Once a minute, small UDP packets to spot.js8call.com: each station your JS8 decoder heard (callsign, grid, frequency, SNR, speed), the messages sent to groups (@…), and your callsign, locator and INFO text")
            .on_disabled_hover_text("Type your callsign and locator first");
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.net.aprsis, "Send @APRSIS grid reports to APRS-IS (as JS8Call)"))
            .on_hover_text("When a station sends its locator to @APRSIS (asking to be put on the APRS map), its position goes to APRS-IS (rotate.aprs2.net) filed under your callsign, at most every 10 minutes per station. Nothing else is sent there.")
            .on_disabled_hover_text("Type your callsign and locator first");
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.net.aprsis_cmd, "Relay APRS messages sent to @APRSIS CMD (as JS8Call)"))
            .on_hover_text("When a station sends an APRS message to @APRSIS CMD (\":ADDRESSEE:text\", e.g. to an e-mail or SMS gateway or another station), it goes to APRS-IS filed under your callsign. Only well-formed APRS messages pass, each once per 10 minutes.")
            .on_disabled_hover_text("Type your callsign and locator first");
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.net.aprsis_inbound, "Offer APRS-IS messages for JS8 stations as replies (as JS8Call)"))
            .on_hover_text("Reads the APRS messages on APRS-IS (rotate.aprs2.net, read only). One for a station your JS8 decoder heard in the last hour shows in the JS8 inbox as a relay to send (@APRSIS MSG TO:…): it goes out by radio only when you click Send. No acknowledgement is sent for the station.")
            .on_disabled_hover_text("Type your callsign and locator first");
        if !ready {
            (p.net.pskreporter, p.net.wsprnet, p.net.js8net, p.net.aprsis, p.net.aprsis_cmd, p.net.aprsis_inbound) = (false, false, false, false, false, false);
        }
        if p.net.pskreporter || p.net.wsprnet || p.net.js8net || p.net.aprsis || p.net.aprsis_cmd {
            let st = &self.spots;
            ui.label(
                RichText::new(format!(
                    "This session: {} spot(s) to PSK Reporter, {} waiting; {} to WSPRnet; {} message(s) to JS8NET; {} position(s) and message(s) to APRS-IS",
                    st.psk_sent,
                    st.queue.len(),
                    st.wspr_sent.load(Ordering::Relaxed),
                    st.js8net_sent,
                    st.aprs_sent.load(Ordering::Relaxed)
                ))
                .small()
                .color(theme::GOOD),
            );
        }
        self.hamdv_settings(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pskreporter_datagram_matches_the_documented_layout() {
        // The receiver record of pskdev.html's example, byte for byte.
        let me = ("N1DQ", "FN42hn", "Homebrew v5.6");
        let d = datagram(1_200_960_114, 1, 0, me, &[], false);
        let rx = [0x99, 0x92, 0x00, 0x20, 0x04, b'N', b'1', b'D', b'Q', 0x06, b'F', b'N', b'4', b'2', b'h', b'n', 0x0D];
        assert_eq!(&d[..16], &[0x00, 0x0A, 0x00, 0x30, 0x47, 0x95, 0x32, 0x72, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(&d[16..16 + rx.len()], &rx);
        assert_eq!(&d[16 + rx.len()..], b"Homebrew v5.6\0\0");
        // The documented receiver template, then a sender template of 7 fields (60 bytes).
        let t = templates();
        let mut want = vec![0x00, 0x03, 0x00, 0x24, 0x99, 0x92, 0x00, 0x03, 0x00, 0x01];
        for id in [2, 4, 8] {
            want.extend([0x80, id, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F]);
        }
        want.extend([0, 0]);
        assert_eq!(&t[..36], &want[..]);
        assert_eq!(&t[36..44], &[0x00, 0x02, 0x00, 0x3C, 0x99, 0x93, 0x00, 0x07]);
        assert_eq!(t.len(), 36 + 60);
        // A sender record: call, Hz, SNR, mode, locator, source 1, time; padded to 4 bytes.
        let s = Spot { call: "OZ1ABC".into(), grid: "JO65".into(), hz: 14_075_123, snr: -12, mode: "FT8".into(), time: 0x4795_3254 };
        let d = datagram(1, 7, 9, me, std::slice::from_ref(&s), true);
        assert_eq!(u16::from_be_bytes([d[2], d[3]]) as usize, d.len());
        assert_eq!(d.len() % 4, 0);
        let rec = [&[6][..], b"OZ1ABC", &14_075_123u32.to_be_bytes(), &[(-12i8) as u8, 3], b"FT8", &[4], b"JO65", &[1], &[0x47, 0x95, 0x32, 0x54]].concat();
        let at = d.windows(2).rposition(|w| w == [0x99, 0x93]).unwrap();
        assert_eq!(u16::from_be_bytes([d[at + 2], d[at + 3]]), 4 + 28);
        assert_eq!(&d[at + 4..at + 4 + rec.len()], &rec[..]);
    }

    #[test]
    fn a_full_datagram_does_not_hold_back_the_rest() {
        let me = ("OZ1ABC", "JO65", "RustSDR");
        let spots: Vec<Spot> = (0..100).map(|i| Spot { call: format!("DL{i}ABC"), grid: "JO62".into(), hz: 14_075_000, snr: -10, mode: "FT8".into(), time: 1 }).collect();
        let b = batches(spots.clone(), |s| datagram(0, 0, 0, me, s, true).len() <= MAX_DATAGRAM);
        assert!(b.len() > 1);
        assert!(b.iter().all(|s| datagram(0, 0, 0, me, s, true).len() <= MAX_DATAGRAM));
        assert_eq!(b.concat(), spots, "every spot, in order");
    }

    #[test]
    fn spots_from_events() {
        let ft8 = json!({ "mode": "FT8", "call_de": "dl1abc", "grid": "JO62", "snr_db": -7.4, "freq_hz": 1234.0, "utc": 1000.0 });
        let s = psk_spot("ft8", 14_074_000.0, &ft8).unwrap();
        assert_eq!((s.call.as_str(), s.grid.as_str(), s.hz, s.snr, s.time), ("DL1ABC", "JO62", 14_075_234, -7, 1000));
        // A report in the grid's place is not a locator; a hashed call is not reported.
        assert_eq!(psk_spot("ft8", 0.0, &json!({ "call_de": "DL1ABC", "grid": "R-10", "snr_db": 0.0, "freq_hz": 1.0, "utc": 1.0 })).unwrap().grid, "");
        assert!(psk_spot("ft8", 0.0, &json!({ "call_de": "<...>", "snr_db": 0.0, "freq_hz": 1.0, "utc": 1.0 })).is_none());
        assert!(psk_spot("wspr", 0.0, &ft8).is_none());
        let js8 = psk_spot("js8", 7_078_000.0, &json!({ "from": "OZ9XYZ", "grid": "JO55", "snr": 3.0, "freq_hz": 1500.0, "utc": 2.0 })).unwrap();
        assert_eq!((js8.mode.as_str(), js8.hz), ("JS8", 7_079_500));
        let fst4w = psk_spot("ft8", 136_000.0, &json!({ "mode": "FST4W-120", "call_de": "OZ1RST", "snr_db": -30.0, "freq_hz": 1500.0, "utc": 2.0 })).unwrap();
        assert_eq!(fst4w.mode, "FST4W");
        let jt65 = psk_spot("ft8", 14_076_000.0, &json!({ "mode": "JT65A", "call_de": "OZ1RST", "snr_db": -20.0, "freq_hz": 1200.0, "utc": 2.0 })).unwrap();
        assert_eq!(jt65.mode, "JT65");
    }

    #[test]
    fn aprsis_spot_and_login() {
        // The documented passcode of N0CALL; the SSID does not count.
        assert_eq!((aprs_passcode("N0CALL"), aprs_passcode("n0call-9")), (13023, 13023));
        assert_eq!(aprs_login("oz1abc"), format!("user OZ1ABC pass 20410 vers RustSDR {}\n", env!("CARGO_PKG_VERSION")));
        assert_eq!((aprs_call("K1ABC/7"), aprs_call("VK2/K1ABC"), aprs_call("OZ1ABC")), ("K1ABC-7".into(), "K1ABC".into(), "OZ1ABC".into()));
        assert_eq!(aprs_position("JO65"), Some(("5530.00N".into(), "01300.00E".into())));
        assert_eq!(aprs_position("FN42hn"), Some(("4233.75N".into(), "07122.50W".into())));
        let p = json!({ "from": "K1ABC/P", "to": "@APRSIS", "cmd": "GRID", "text": "FN42HN", "snr": -7.0, "freq_hz": 1500.0 });
        let (station, frame) = aprs_spot("OZ1ABC", 7_078_000.0, &p).unwrap();
        assert_eq!(station, "K1ABC");
        assert_eq!(frame, "K1ABC>APZRSD,qAS,OZ1ABC:=4233.75N/07122.50WG#JS8 K1ABC/P 7.079500MHz -07dB\n");
        // Only grids sent to @APRSIS, and only real locators.
        assert!(aprs_spot("OZ1ABC", 0.0, &json!({ "from": "K1ABC", "to": "@ALLCALL", "cmd": "GRID", "text": "FN42" })).is_none());
        assert!(aprs_spot("OZ1ABC", 0.0, &json!({ "from": "K1ABC", "to": "@APRSIS", "cmd": "GRID", "text": "HELLO" })).is_none());
        assert!(aprs_spot("OZ1ABC", 0.0, &json!({ "from": "K1ABC", "to": "@APRSIS", "cmd": "MSG", "text": "FN42" })).is_none());
        // Sent as login + frames on one connection.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let mut got = String::new();
            std::io::Read::read_to_string(&mut l.accept().unwrap().0, &mut got).unwrap();
            got
        });
        aprs_send(&addr, &aprs_login("OZ1ABC"), std::slice::from_ref(&frame)).unwrap();
        let got = server.join().unwrap();
        assert!(got.starts_with("user OZ1ABC pass 20410 ") && got.ends_with(&frame), "{got}");
        assert!(aprs_send("127.0.0.1:1", "", &[]).is_err());
    }

    #[test]
    fn aprsis_cmd_relay_and_inbound_messages() {
        // @APRSIS CMD: only well-formed APRS messages, filed as JS8Call files them.
        let cmd = |text: &str| json!({ "from": "K1ABC/7", "to": "@APRSIS", "cmd": "CMD", "text": text });
        let (key, frame) = aprs_cmd("OZ1ABC", &cmd(":EMAIL-2  :ME@EXAMPLE.COM HELLO{12")).unwrap();
        assert_eq!(frame, "K1ABC-7>APZRSD,qAS,OZ1ABC::EMAIL-2  :ME@EXAMPLE.COM HELLO{12\n");
        assert_eq!(key, "K1ABC-7|:EMAIL-2  :ME@EXAMPLE.COM HELLO{12");
        assert!(aprs_cmd("OZ1ABC", &cmd(":W1AW     :HELLO")).is_some());
        for bad in ["HELLO", ":W1AW:HELLO", ":         :HELLO", ":W1AW     :", ":W1AW     :A|B", ":W1AW     :HI{TOOLONG", &format!(":W1AW     :{}", "X".repeat(68)), "=4233.75N/07122.50WG"] {
            assert!(aprs_cmd("OZ1ABC", &cmd(bad)).is_none(), "{bad}");
        }
        assert!(aprs_cmd("OZ1ABC", &json!({ "from": "K1ABC", "to": "@ALLCALL", "cmd": "CMD", "text": ":W1AW     :HELLO" })).is_none());

        // APRS-IS messages: sender, addressee, text without its number; no acks or server lines.
        assert_eq!(aprs_message_in("W1AW-9>APRS,TCPIP*,qAC,T2TEST::K1ABC    :HELLO THERE{7"), Some(("W1AW-9".into(), "K1ABC".into(), "HELLO THERE".into())));
        for line in ["W1AW>APRS::K1ABC    :ack7", "W1AW>APRS::K1ABC    :rej7", "# aprsc 2.1", "W1AW>APRS:=4233.75N/07122.50WG", "W1AW>APRS::K1ABC:HI", "garbage"] {
            assert!(aprs_message_in(line).is_none(), "{line}");
        }

        // The connection logs in once and hands over the messages it reads.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let (mut c, _) = l.accept().unwrap();
            let mut login = String::new();
            std::io::BufReader::new(c.try_clone().unwrap()).read_line(&mut login).unwrap();
            c.write_all(b"# aprsc\r\nW1AW>APRS::K1ABC    :ack3\r\nW1AW>APRS::K1ABC    :SEE YOU{3\r\n").unwrap();
            std::thread::sleep(std::time::Duration::from_secs(2));
            login
        });
        let a = AprsIn::start(addr, format!("{} filter t/m\n", aprs_login("OZ1ABC").trim_end()), || {});
        let got = a.rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(got, ("W1AW".into(), "K1ABC".into(), "SEE YOU".into()));
        let login = server.join().unwrap();
        assert!(login.starts_with("user OZ1ABC pass 20410 vers RustSDR") && login.trim_end().ends_with(" filter t/m"), "{login}");
        drop(a);
    }

    #[test]
    fn js8net_messages_as_js8call_sends_them() {
        let p = json!({ "from": "K1ABC", "to": "@HB", "cmd": "HEARTBEAT", "text": "", "grid": "FN42", "snr": -12.0, "freq_hz": 1234.4, "submode": "Fast" });
        let m = js8net_messages(("OZ1ABC", "JO65"), 7_078_000.0, &p);
        assert_eq!(m.len(), 2);
        assert_eq!(
            m[0],
            json!({ "type": "RX.SPOT", "value": "", "params": { "BY": { "CALLSIGN": "OZ1ABC", "GRID": "JO65" }, "CALLSIGN": "K1ABC", "GRID": "FN42", "FREQ": 7_079_234, "DIAL": 7_078_000, "OFFSET": 1234, "SNR": -12, "SPEED": 1 } })
        );
        assert_eq!((m[1]["type"].as_str(), m[1]["params"]["TO"].as_str(), m[1]["params"]["CMD"].as_str()), (Some("RX.DIRECTED"), Some("@HB"), Some("HEARTBEAT")));
        // A message to one station is only a spot; no sender, nothing.
        assert_eq!(js8net_messages(("OZ1ABC", "JO65"), 0.0, &json!({ "from": "K1ABC", "to": "W9XYZ" })).len(), 1);
        assert!(js8net_messages(("OZ1ABC", "JO65"), 0.0, &json!({ "text": "HELLO" })).is_empty());
    }

    #[test]
    fn wsprnet_form_fields() {
        let p = json!({ "call": "K1ABC/P", "grid": "FN42", "dbm": 37, "snr": -21.0, "freq_hz": 1496.0, "drift": 0.0, "dt_s": -0.3, "time": 1_704_164_640.0 });
        let f = wspr_form("OZ1ABC", "JO65", 14_095_600.0, &p).unwrap();
        assert_eq!(
            f,
            format!(
                "function=wspr&rcall=OZ1ABC&rgrid=JO65&rqrg=14.095600&date=240102&time=0304&sig=-21&dt=-0.3&drift=0&tqrg=14.097096&tcall=K1ABC%2FP&tgrid=FN42&dbm=37&version=RustSDR%20{}&mode=2",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert!(wspr_form("OZ1ABC", "JO65", 0.0, &json!({ "grid": "FN42" })).is_none());
    }
}
