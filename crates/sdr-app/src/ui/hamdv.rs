//! Mondrian stations on the public map at hamdv.rfcake.com (mondrian-vocoder's `docs/reporting.md`):
//! the FreeDV Reporter's Socket.IO protocol at another address, mode `MONDRIAN1`. Off until the
//! user ticks it in Settings › Network, which says the map is public; it connects only while the
//! FreeDV decoder runs in Mondrian mode on a running radio, under the callsign and locator the user
//! typed, and reports only callsigns the receiver decoded from the signal it now hears. It sends
//! nothing but Mondrian, and only to this map (RustSDR has no FreeDV Reporter client). Desktop only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};

const URL: &str = "wss://hamdv.rfcake.com/socket.io/?EIO=4&transport=websocket";
/// The map's name for signal Mondrian 1, the full weights and Lite alike.
const MODE: &str = "MONDRIAN1";
/// After a failed or dropped connection, the next try.
const RETRY_S: f64 = 60.0;

pub(crate) fn sign_on(call: &str, grid: &str) -> String {
    let os = if cfg!(target_os = "macos") { "macos" } else if cfg!(windows) { "windows" } else { "linux" };
    let v = json!({ "role": "report_wo", "callsign": call, "grid_square": grid, "version": format!("RustSDR {}", env!("CARGO_PKG_VERSION")), "rx_only": true, "os": os, "protocol_version": 2 });
    format!("40{v}")
}

fn event(name: &str, v: serde_json::Value) -> String {
    format!("42{}", json!([name, v]))
}

pub(crate) fn freq_change(hz: f64) -> String {
    event("freq_change", json!({ "freq": hz.round() as u64, "sideband": "USB" }))
}

/// This station never transmits: one report that it is not, so the map shows it.
pub(crate) fn tx_report() -> String {
    event("tx_report", json!({ "mode": MODE, "transmitting": false }))
}

/// `call`: the callsign decoded from the signal now heard, or "" until then.
pub(crate) fn rx_report(call: &str, snr_db: f64) -> String {
    event("rx_report", json!({ "callsign": call, "mode": MODE, "snr": (snr_db * 10.0).round() / 10.0 }))
}

/// The connection's thread: its outgoing queue, whether it still runs, and its last word.
pub(crate) struct Conn {
    tx: Sender<String>,
    alive: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
}

#[derive(Default)]
pub(crate) struct Hamdv {
    conn: Option<Conn>,
    retry_at: f64,
    /// The dial last reported, the dial seen and since when, the last rx report, the last keyed time.
    sent_hz: Option<f64>,
    seen: (f64, f64),
    rx_at: f64,
    keyed_at: f64,
    /// Why the last connection ended, for the settings.
    last: String,
}

impl Conn {
    fn start(call: String, grid: String) -> Self {
        let (tx, rx) = channel();
        let alive = Arc::new(AtomicBool::new(true));
        let status = Arc::new(Mutex::new("connecting…".to_string()));
        let (a, s) = (alive.clone(), status.clone());
        std::thread::spawn(move || {
            let end = run(&call, &grid, &rx, &s);
            *s.lock().unwrap() = match end {
                Ok(()) => "stopped".into(),
                Err(e) => e,
            };
            a.store(false, Ordering::Release);
        });
        Self { tx, alive, status }
    }
}

/// Connects, signs on, then answers pings and sends the queue until the queue's sender is dropped.
fn run(call: &str, grid: &str, rx: &Receiver<String>, status: &Mutex<String>) -> Result<(), String> {
    use tungstenite::{Message, stream::MaybeTlsStream};
    let (mut ws, _) = tungstenite::connect(URL).map_err(|e| format!("could not connect: {e}"))?;
    let tick = Some(std::time::Duration::from_millis(200));
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => s.set_read_timeout(tick),
        MaybeTlsStream::Rustls(s) => s.sock.set_read_timeout(tick),
        _ => Ok(()),
    }
    .map_err(|e| e.to_string())?;
    let mut signed_on = false;
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                let t = t.as_str();
                if t == "2" {
                    ws.send(Message::text("3")).map_err(|e| e.to_string())?;
                } else if t.starts_with('0') && !signed_on {
                    ws.send(Message::text(sign_on(call, grid))).map_err(|e| e.to_string())?;
                } else if let Some(why) = t.strip_prefix("44") {
                    return Err(format!("the map refused the sign-on: {why}"));
                } else if t.contains("connection_successful") && !signed_on {
                    signed_on = true;
                    *status.lock().unwrap() = "on the map".into();
                    ws.send(Message::text(tx_report())).map_err(|e| e.to_string())?;
                }
            }
            Ok(Message::Close(_)) => return Err("the map closed the connection".into()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(format!("connection lost: {e}")),
        }
        if !signed_on {
            continue;
        }
        loop {
            match rx.try_recv() {
                Ok(m) => ws.send(Message::text(m)).map_err(|e| e.to_string())?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    _ = ws.close(None);
                    return Ok(());
                }
            }
        }
    }
}

impl App {
    /// Each frame: connected while wanted, the dial once it rests, and a receive report about once
    /// a second while the Mondrian receiver is locked (not while transmitting or for 2 s after).
    pub(crate) fn hamdv_poll(&mut self) {
        let now = self.now;
        let (call, grid) = (self.prefs.tx.call.trim().to_uppercase(), self.prefs.tx.grid.trim().to_string());
        let s = &self.rig.dec.freedv;
        let want = self.prefs.net.hamdv && !call.is_empty() && !grid.is_empty() && self.rig.running && self.rig.dec.running == Some("freedv") && s["mode"] == "mondrian";
        let (locked, heard, snr) = (s["sync"] == true, s["callsign"].as_str().unwrap_or("").to_string(), s["snr_db"].as_f64().unwrap_or(0.0));
        let dial = self.decoder_dial();
        let keyed = self.tx.keyed();
        let h = &mut self.hamdv;
        if h.conn.as_ref().is_some_and(|c| !c.alive.load(Ordering::Acquire)) {
            h.last = h.conn.take().map(|c| c.status.lock().unwrap().clone()).unwrap_or_default();
            h.retry_at = now + RETRY_S;
        }
        if !want {
            h.conn = None;
            h.sent_hz = None;
            return;
        }
        if h.conn.is_none() && now >= h.retry_at {
            h.conn = Some(Conn::start(call, grid));
            h.sent_hz = None;
        }
        let Some(c) = &h.conn else { return };
        if keyed {
            h.keyed_at = now;
        }
        if let Some(d) = dial.filter(|&d| h.sent_hz != Some(d)) {
            if h.seen.0 != d {
                h.seen = (d, now);
            } else if now - h.seen.1 >= 1.0 {
                _ = c.tx.send(freq_change(d));
                h.sent_hz = Some(d);
            }
        }
        if locked && !keyed && now - h.keyed_at >= 2.0 && now - h.rx_at >= 1.0 {
            _ = c.tx.send(rx_report(&heard, snr));
            h.rx_at = now;
        }
    }

    /// Settings › Network: the switch, with what the map shows.
    pub(crate) fn hamdv_settings(&mut self, ui: &mut egui::Ui) {
        let ready = !self.prefs.tx.call.trim().is_empty() && !self.prefs.tx.grid.trim().is_empty();
        if !ready {
            self.prefs.net.hamdv = false;
        }
        ui.add_enabled(ready, egui::Checkbox::new(&mut self.prefs.net.hamdv, "Show my station and the Mondrian stations I hear on hamdv.rfcake.com"))
            .on_hover_text("While the FreeDV decoder runs in Mondrian mode, RustSDR keeps a connection to hamdv.rfcake.com and reports your callsign, locator and dial frequency, and about once a second the Mondrian station it hears (its callsign once its station ID is read) with the SNR. Only Mondrian is reported, and only there.")
            .on_disabled_hover_text("Type your callsign and locator first");
        ui.label(RichText::new("The map is public: anyone can see your callsign, locator, frequency and what you hear. Off until you tick it.").small().color(theme::WARN));
        if self.prefs.net.hamdv {
            let h = &self.hamdv;
            let text = match &h.conn {
                Some(c) => format!("hamdv.rfcake.com: {}", c.status.lock().unwrap()),
                None if !h.last.is_empty() => format!("hamdv.rfcake.com: {} (trying again within a minute while Mondrian runs)", h.last),
                None => "hamdv.rfcake.com: connects when the FreeDV decoder runs in Mondrian mode".into(),
            };
            ui.label(RichText::new(text).small().color(theme::TEXT_DIM));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The messages are those of `docs/reporting.md`, all with mode MONDRIAN1, and go only to the map.
    #[test]
    fn messages_follow_the_maps_protocol() {
        assert!(URL.starts_with("wss://hamdv.rfcake.com/socket.io/?EIO=4") && !URL.contains("freedv"));
        assert_eq!(freq_change(14_236_000.4), r#"42["freq_change",{"freq":14236000,"sideband":"USB"}]"#);
        assert_eq!(tx_report(), r#"42["tx_report",{"mode":"MONDRIAN1","transmitting":false}]"#);
        assert_eq!(rx_report("", 6.54), r#"42["rx_report",{"callsign":"","mode":"MONDRIAN1","snr":6.5}]"#);
        assert_eq!(rx_report("K1ABC", 7.0), r#"42["rx_report",{"callsign":"K1ABC","mode":"MONDRIAN1","snr":7.0}]"#);
        let s = sign_on("W1AW", "FN31");
        let v: serde_json::Value = serde_json::from_str(s.strip_prefix("40").unwrap()).unwrap();
        assert_eq!((v["role"].as_str(), v["callsign"].as_str(), v["grid_square"].as_str(), v["rx_only"].as_bool(), v["protocol_version"].as_u64()), (Some("report_wo"), Some("W1AW"), Some("FN31"), Some(true), Some(2)));
        assert!(v["version"].as_str().unwrap().starts_with("RustSDR "));
    }
}
