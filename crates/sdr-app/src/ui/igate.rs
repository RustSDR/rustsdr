//! APRS-IS iGate: the APRS packets the APRS and LoRa decoders hear, passed on to the APRS internet
//! system under the user's callsign and passcode, as a receive-only iGate does. Nothing comes back
//! the other way and nothing goes out by radio. Off until the user clicks Connect in Settings ›
//! Network; never from the demo radio, a recording or a shared radio elsewhere (KiwiSDR, SDR++ Server). Desktop only. Gating rules from
//! aprs-is.net (IGating, Q construct): RF packets get `qAR` and the iGate's call; packets marked
//! TCPIP, TCPXX, NOGATE or RFONLY, queries and third-party packets are not gated.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Where the passcode is kept (the secrets file).
const PASSCODE: &str = "aprsis:passcode";
/// The same packet heard again within this time (by another digipeater) is not sent again.
const DUPLICATE: Duration = Duration::from_secs(30);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct IgatePrefs {
    /// The iGate's callsign with SSID, e.g. OZ1ABC-10.
    pub call: String,
    /// "host:port" of an APRS-IS server.
    pub server: String,
}

impl Default for IgatePrefs {
    fn default() -> Self {
        Self { call: String::new(), server: "rotate.aprs2.net:14580".into() }
    }
}

/// The APRS-IS line for a packet heard on the air, or None when it must not be gated.
pub(crate) fn gate_line(p: &Value, me: &str) -> Option<String> {
    let (from, to, info) = (p["from"].as_str()?, p["to"].as_str()?, p["info"].as_str()?);
    // APRS-IS ends a packet at CR or LF.
    let info = info.split(['\r', '\n']).next().unwrap_or("");
    let path: Vec<&str> = p["path"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let blocked = |c: &&str| {
        let c = c.trim_end_matches('*').to_ascii_uppercase();
        c.starts_with("TCPIP") || c.starts_with("TCPXX") || c == "NOGATE" || c == "RFONLY"
    };
    // shortcut: third-party packets ('}') are dropped instead of unwrapped; unwrap them if users ask.
    if from.is_empty() || to.is_empty() || info.is_empty() || info.starts_with(['?', '}']) || info.contains('\u{FFFD}') || path.iter().any(blocked) {
        return None;
    }
    let path: String = path.iter().map(|c| format!(",{c}")).collect();
    Some(format!("{from}>{to}{path},qAR,{me}:{info}"))
}

enum Msg {
    Status(String, bool),
}

pub(crate) struct Igate {
    rx: Receiver<Msg>,
    out: Sender<String>,
    stop: Arc<AtomicBool>,
    sent: HashMap<String, Instant>,
    pub count: u32,
    pub status: (String, bool),
}

impl Drop for Igate {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(server: String, login: String, lines: Receiver<String>, tx: Sender<Msg>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    let send = |m: Msg| {
        _ = tx.send(m);
        ctx.request_repaint();
    };
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&server).ok().and_then(|mut a| a.next());
    let Some(addr) = addr else {
        return send(Msg::Status(format!("{server}: not a host:port this computer can find"), true));
    };
    let stream = match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
        Ok(s) => s,
        Err(e) => return send(Msg::Status(format!("Could not connect to {server}: {e}"), true)),
    };
    let mut w = &stream;
    if let Err(e) = w.write_all(login.as_bytes()) {
        return send(Msg::Status(format!("{server}: {e}"), true));
    }
    _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    send(Msg::Status(format!("Connected to {server}"), false));
    let mut r = std::io::BufReader::new(&stream);
    let mut buf = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        for line in lines.try_iter() {
            if let Err(e) = w.write_all(format!("{line}\r\n").as_bytes()) {
                return send(Msg::Status(format!("{server}: {e}"), true));
            }
        }
        match r.read_until(b'\n', &mut buf) {
            Ok(0) => return send(Msg::Status(format!("{server} closed the connection"), true)),
            Ok(_) => {
                // The server answers the login with "# logresp CALL verified" or "unverified".
                let l = String::from_utf8_lossy(&buf);
                if l.starts_with("# logresp") {
                    let ok = !l.contains("unverified");
                    send(Msg::Status(if ok { format!("Logged in to {server}") } else { "The server did not accept the passcode: packets are not passed on".into() }, !ok));
                }
                buf.clear();
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return send(Msg::Status(format!("{server}: {e}"), true)),
        }
        // The server's keepalive comments are read and dropped; nothing it sends is used.
        if buf.len() > 4096 {
            buf.clear();
        }
    }
}

impl App {
    /// An `aprs` event heard from a real radio: passed on while the iGate is connected.
    pub(crate) fn igate_event(&mut self, kind: &str, p: &Value) {
        let live = self.rig.device.as_ref().is_some_and(|d| !crate::app::is_stream(&d.driver));
        let Some(ig) = &mut self.igate else { return };
        if kind != "aprs" || !live {
            return;
        }
        let me = self.prefs.igate.call.trim().to_uppercase();
        let Some(line) = gate_line(p, &me) else { return };
        let key = line.split_once(",qAR,").map_or(line.clone(), |(h, t)| format!("{}{}", h.split(',').next().unwrap_or(h), t));
        ig.sent.retain(|_, t| t.elapsed() < DUPLICATE);
        if ig.sent.insert(key, Instant::now()).is_none() && ig.out.send(line).is_ok() {
            ig.count += 1;
        }
    }

    pub(crate) fn igate_poll(&mut self) {
        if let Some(ig) = &mut self.igate
            && let Some(Msg::Status(t, e)) = ig.rx.try_iter().last()
        {
            ig.status = (t, e);
        }
    }

    pub(crate) fn igate_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "APRS-IS iGate", "Passes the APRS packets your APRS and LoRa APRS decoders hear on to the APRS internet system (aprs.fi and others), under your callsign, as a receive-only iGate. Nothing comes back and nothing is sent by radio. Not from the demo radio, a recording or someone else's shared radio (KiwiSDR, SDR++ Server). Needs your APRS-IS passcode.") {
            return;
        }
        ui.label("Passes the APRS packets you decode on to aprs.fi and the rest of APRS-IS, receive only.");
        let on = self.igate.is_some();
        egui::Grid::new("igate").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            let p = &mut self.prefs.igate;
            ui.label("Callsign");
            ui.add_enabled(!on, egui::TextEdit::singleline(&mut p.call).hint_text("OZ1ABC-10").desired_width(120.0))
                .on_hover_text("Your callsign, usually with SSID -10 for an iGate");
            ui.end_row();
            ui.label("Server");
            ui.add_enabled(!on, egui::TextEdit::singleline(&mut p.server).hint_text("rotate.aprs2.net:14580").desired_width(200.0));
            ui.end_row();
            ui.label("Passcode");
            let mut pass = self.ai_keys.get(PASSCODE).cloned().unwrap_or_default();
            if ui
                .add_enabled(!on, egui::TextEdit::singleline(&mut pass).password(true).desired_width(120.0))
                .on_hover_text("The APRS-IS passcode for your callsign (without SSID). Kept with the other secrets on this computer.")
                .changed()
            {
                self.ai_keys.insert(PASSCODE.into(), pass);
                if self.save_secrets().is_err() {
                    self.error("Could not save the APRS-IS passcode");
                }
            }
            ui.end_row();
        });
        let pass = self.ai_keys.get(PASSCODE).map_or("", |s| s.trim()).to_string();
        let (call, server) = (self.prefs.igate.call.trim().to_uppercase(), self.prefs.igate.server.trim().to_string());
        let ready = !call.is_empty() && !server.is_empty() && !pass.is_empty() && pass.bytes().all(|b| b.is_ascii_digit());
        if on {
            if ui.button("Disconnect").on_hover_text("Stop passing packets on").clicked() {
                self.igate = None;
            }
        } else if ui
            .add_enabled(ready, egui::Button::new("Connect"))
            .on_hover_text("Log in to the server and pass on every APRS packet heard until you disconnect or quit")
            .on_disabled_hover_text("Type your callsign, a server and your numeric passcode first")
            .clicked()
        {
            let (tx, rx) = channel();
            let (out, lines) = channel();
            let stop = Arc::new(AtomicBool::new(false));
            let login = format!("user {call} pass {pass} vers RustSDR {}\r\n", env!("CARGO_PKG_VERSION"));
            let (s, ctx, srv) = (stop.clone(), self.ctx.clone(), server.clone());
            std::thread::spawn(move || run(srv, login, lines, tx, s, ctx));
            self.igate = Some(Igate { rx, out, stop, sent: HashMap::new(), count: 0, status: ("Connecting…".into(), false) });
        }
        if let Some(ig) = &self.igate {
            let (t, err) = &ig.status;
            ui.label(RichText::new(format!("{t} · {} packet(s) passed on", ig.count)).small().color(if *err { theme::BAD } else { theme::TEXT_DIM }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gates_rf_packets_with_q_construct() {
        let p = json!({ "from": "OZ1ABC-7", "to": "APLRT1", "path": ["WIDE1-1"], "info": "!5540.12N/01234.56E>LoRa test" });
        assert_eq!(gate_line(&p, "OZ9XYZ-10").as_deref(), Some("OZ1ABC-7>APLRT1,WIDE1-1,qAR,OZ9XYZ-10:!5540.12N/01234.56E>LoRa test"));
        let p = json!({ "from": "OZ1ABC", "to": "APRS", "path": [], "info": ">status\r\ntrailing" });
        assert_eq!(gate_line(&p, "OZ9XYZ").as_deref(), Some("OZ1ABC>APRS,qAR,OZ9XYZ:>status"));
    }

    #[test]
    fn does_not_gate_what_must_stay_on_rf() {
        for (path, info) in [
            (json!(["TCPIP*"]), "!5540.12N/01234.56E>"),
            (json!(["WIDE1-1", "NOGATE"]), "!5540.12N/01234.56E>"),
            (json!(["RFONLY"]), "!5540.12N/01234.56E>"),
            (json!(["TCPXX*"]), "!5540.12N/01234.56E>"),
            (json!([]), "?APRS?"),
            (json!([]), "}OZ2AB>APRS,TCPIP,OZ3CD*:>hi"),
            (json!([]), ""),
            (json!([]), "`bin\u{FFFD}ary"),
        ] {
            let p = json!({ "from": "OZ1ABC", "to": "APRS", "path": path, "info": info });
            assert_eq!(gate_line(&p, "OZ9XYZ"), None, "{p}");
        }
        assert_eq!(gate_line(&json!({ "from": "OZ1ABC" }), "OZ9XYZ"), None);
    }
}
