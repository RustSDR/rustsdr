//! DX cluster: spots from a telnet DX cluster the user names in Settings › Network (none is built
//! in, and nothing connects until the user clicks Connect), drawn on the spectrum where they fall
//! in view. Desktop only: the browser cannot open a plain TCP connection.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Spots older than this are dropped.
const KEEP: Duration = Duration::from_secs(30 * 60);
const MAX_SPOTS: usize = 500;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct DxPrefs {
    /// "host:port" of the cluster.
    pub host: String,
    /// The callsign the cluster asks for at login.
    pub call: String,
}

/// One spot: someone heard `call` on `hz`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spot {
    pub hz: f64,
    pub call: String,
    pub spotter: String,
    /// Mode, report and remarks as the spotter typed them.
    pub comment: String,
    /// "1234Z" as sent, or empty.
    pub time: String,
}

/// Reads a spot line: `DX de SP5XYZ:  14025.0  DL1ABC  CW 599  1234Z` (frequency in kHz; a
/// locator may follow the time). Anything else is None.
pub(crate) fn parse_spot(line: &str) -> Option<Spot> {
    let rest = line.trim().strip_prefix("DX de ")?;
    let (spotter, rest) = rest.split_once(':')?;
    let mut words = rest.split_whitespace();
    let khz: f64 = words.next()?.parse().ok().filter(|k: &f64| k.is_finite() && *k > 0.0)?;
    let call = words.next()?.to_string();
    let mut tail: Vec<&str> = words.collect();
    // The time is the last "hhmmZ" word; a locator after it is left out.
    let time = tail
        .iter()
        .rposition(|w| w.len() == 5 && w.ends_with('Z') && w[..4].bytes().all(|b| b.is_ascii_digit()))
        .map(|i| {
            let t = tail[i].to_string();
            tail.truncate(i);
            t
        })
        .unwrap_or_default();
    Some(Spot { hz: khz * 1e3, call, spotter: spotter.trim().to_string(), comment: tail.join(" "), time })
}

enum Msg {
    Spot(Spot),
    Status(String, bool),
}

pub(crate) struct DxCluster {
    rx: Receiver<Msg>,
    stop: Arc<AtomicBool>,
    pub spots: Vec<(Instant, Spot)>,
    /// What the connection is doing, and whether that is an error.
    pub status: (String, bool),
}

impl Drop for DxCluster {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(host: String, call: String, tx: Sender<Msg>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    let send = |m: Msg| {
        _ = tx.send(m);
        ctx.request_repaint();
    };
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&host).ok().and_then(|mut a| a.next());
    let Some(addr) = addr else {
        return send(Msg::Status(format!("{host}: not a host:port this computer can find"), true));
    };
    let stream = match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
        Ok(s) => s,
        Err(e) => return send(Msg::Status(format!("Could not connect to {host}: {e}"), true)),
    };
    // Clusters ask for a callsign first; sending it at once answers that prompt.
    let mut w = &stream;
    if let Err(e) = w.write_all(format!("{call}\r\n").as_bytes()) {
        return send(Msg::Status(format!("{host}: {e}"), true));
    }
    _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    send(Msg::Status(format!("Connected to {host}"), false));
    let mut r = std::io::BufReader::new(&stream);
    let mut buf = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match r.read_until(b'\n', &mut buf) {
            Ok(0) => return send(Msg::Status(format!("{host} closed the connection"), true)),
            Ok(_) => {
                if let Some(s) = parse_spot(&String::from_utf8_lossy(&buf)) {
                    send(Msg::Spot(s));
                }
                buf.clear();
            }
            // A timeout keeps what was read so far and checks the stop flag.
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return send(Msg::Status(format!("{host}: {e}"), true)),
        }
        // A line without an end (a prompt) never grows past this.
        if buf.len() > 4096 {
            buf.clear();
        }
    }
}

impl App {
    pub(crate) fn dx_poll(&mut self) {
        let Some(dx) = &mut self.dx else { return };
        for m in dx.rx.try_iter() {
            match m {
                Msg::Spot(s) => {
                    // A new spot of the same station on about the same frequency replaces the old one.
                    dx.spots.retain(|(_, o)| o.call != s.call || (o.hz - s.hz).abs() > 1e3);
                    dx.spots.push((Instant::now(), s));
                }
                Msg::Status(t, err) => dx.status = (t, err),
            }
        }
        dx.spots.retain(|(t, _)| t.elapsed() < KEEP);
        let n = dx.spots.len();
        dx.spots.drain(..n.saturating_sub(MAX_SPOTS));
    }

    /// The spots in view, over the top of the spectrum.
    pub(crate) fn dx_markers(&self, painter: &egui::Painter, spec: egui::Rect, x_of: &dyn Fn(f64) -> f32) {
        let Some(dx) = &self.dx else { return };
        let here: Vec<_> = dx
            .spots
            .iter()
            .map(|(_, s)| (x_of(s.hz - self.rig.center_hz), s.hz.round() as u64, s.call.as_str(), *theme::GOOD))
            .filter(|h| spec.x_range().contains(h.0))
            .collect();
        super::spectrum::freq_tags(painter, spec.top() + 22.0, here);
    }

    /// The spots within `near` Hz of `hz`, as lines for the cursor readout.
    pub(crate) fn dx_lines(&self, hz: f64, near: f64) -> Vec<String> {
        let Some(dx) = &self.dx else { return Vec::new() };
        dx.spots
            .iter()
            .filter(|(_, s)| (s.hz - hz).abs() <= near)
            .map(|(_, s)| format!("DX {}  {}  (by {} {})", s.call, s.comment, s.spotter, s.time))
            .collect()
    }

    pub(crate) fn dx_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "DX cluster", "Shows the stations other listeners report (spots) on the spectrum, from a DX cluster you name. Type its address as host:port and your callsign, which clusters ask for at login.") {
            return;
        }
        ui.label(RichText::new("Spots from other listeners on the spectrum: the cluster's host:port and your callsign.").color(theme::TEXT_DIM));
        let on = self.dx.is_some();
        ui.horizontal(|ui| {
            ui.add_enabled(!on, egui::TextEdit::singleline(&mut self.prefs.dx.host).hint_text("host:port").desired_width(200.0));
            ui.add_enabled(!on, egui::TextEdit::singleline(&mut self.prefs.dx.call).hint_text("Callsign").desired_width(90.0));
            let ready = !self.prefs.dx.host.trim().is_empty() && !self.prefs.dx.call.trim().is_empty();
            if on {
                if ui.button("Disconnect").on_hover_text("Close the connection and clear the spots").clicked() {
                    self.dx = None;
                }
            } else if ui.add_enabled(ready, egui::Button::new("Connect")).on_hover_text("Log in to the cluster with your callsign and receive spots until you disconnect or quit").on_disabled_hover_text("Type the cluster's host:port and your callsign first").clicked() {
                let (tx, rx) = channel();
                let stop = Arc::new(AtomicBool::new(false));
                let (host, call, s, ctx) = (self.prefs.dx.host.trim().to_string(), self.prefs.dx.call.trim().to_uppercase(), stop.clone(), self.ctx.clone());
                std::thread::spawn(move || run(host, call, tx, s, ctx));
                self.dx = Some(DxCluster { rx, stop, spots: Vec::new(), status: ("Connecting…".into(), false) });
            }
        });
        if let Some(dx) = &self.dx {
            let (t, err) = &dx.status;
            ui.label(RichText::new(format!("{t} · {} spots", dx.spots.len())).small().color(if *err { theme::BAD } else { theme::TEXT_DIM }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_spot_lines() {
        let s = parse_spot("DX de SP5XYZ:     14025.0  DL1ABC       CW 599 tnx                    1234Z JO91\r\n").unwrap();
        assert_eq!(s, Spot { hz: 14_025_000.0, call: "DL1ABC".into(), spotter: "SP5XYZ".into(), comment: "CW 599 tnx".into(), time: "1234Z".into() });
        let s = parse_spot("DX de K1TTT-#:   7074.0 JA1XYZ FT8 -12 dB").unwrap();
        assert_eq!((s.hz, s.spotter.as_str(), s.comment.as_str(), s.time.as_str()), (7_074_000.0, "K1TTT-#", "FT8 -12 dB", ""));
    }

    #[test]
    fn other_lines_are_not_spots() {
        for line in ["login: ", "Hello OZ1ABC, this is DXSpider", "DX de K1TTT:  abc  JA1XYZ", "DX de K1TTT:  7074.0", "DX de K1TTT 7074.0 JA1XYZ", ""] {
            assert_eq!(parse_spot(line), None, "{line}");
        }
    }
}
