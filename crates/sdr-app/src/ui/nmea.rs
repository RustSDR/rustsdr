//! AIS to a chart plotter: each decoded message's `!AIVDM` sentences, sent over UDP as OpenCPN
//! and other plotters take them (OpenCPN listens on port 10110 by default).

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use serde_json::Value;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct NmeaPrefs {
    pub(crate) on: bool,
    /// host:port of the plotter.
    pub(crate) target: String,
}

impl Default for NmeaPrefs {
    fn default() -> Self {
        Self { on: false, target: "127.0.0.1:10110".into() }
    }
}

#[derive(Default)]
pub(crate) struct NmeaOut {
    /// The target as typed, resolved once (a host name is looked up only when it changes).
    addr: Option<(String, SocketAddr)>,
    socket: Option<UdpSocket>,
    pub(crate) error: Option<String>,
}

impl NmeaOut {
    /// Sends each sentence as one datagram, ending in CR LF as NMEA 0183 wants.
    pub(crate) fn send(&mut self, target: &str, sentences: &[&str]) {
        if let Err(e) = self.try_send(target, sentences) {
            self.error = Some(e);
            self.socket = None;
        } else {
            self.error = None;
        }
    }

    fn try_send(&mut self, target: &str, sentences: &[&str]) -> Result<(), String> {
        if self.addr.as_ref().is_none_or(|a| a.0 != target) {
            let addr = target.to_socket_addrs().map_err(|e| format!("{target}: {e}"))?.next().ok_or(format!("{target}: no address"))?;
            self.addr = Some((target.to_string(), addr));
            self.socket = None;
        }
        let addr = self.addr.as_ref().expect("set above").1;
        if self.socket.is_none() {
            let local = if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
            self.socket = Some(UdpSocket::bind(local).map_err(|e| e.to_string())?);
        }
        let socket = self.socket.as_ref().expect("set above");
        for s in sentences {
            socket.send_to(format!("{s}\r\n").as_bytes(), addr).map_err(|e| format!("{target}: {e}"))?;
        }
        Ok(())
    }
}

impl App {
    /// A decoded AIS message: its sentences go to the plotter when forwarding is on.
    pub(crate) fn forward_ais(&mut self, p: &Value) {
        if !self.prefs.nmea.on {
            return;
        }
        let sentences: Vec<&str> = p["nmea"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !sentences.is_empty() {
            self.nmea.send(&self.prefs.nmea.target, &sentences);
        }
    }

    pub(crate) fn nmea_card(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.prefs.nmea.on, "Send to a chart plotter")
                .on_hover_text("Sends every decoded message as NMEA 0183 !AIVDM sentences over UDP, as OpenCPN and other chart plotters read them. In OpenCPN: Options › Connections › Add, network, UDP, port 10110.");
            ui.add(egui::TextEdit::singleline(&mut self.prefs.nmea.target).desired_width(150.0).hint_text("host:port"))
                .on_hover_text("Where to send: the plotter's address and UDP port. 127.0.0.1:10110 is OpenCPN on this computer.");
        });
        if let Some(e) = self.nmea.error.as_ref().filter(|_| self.prefs.nmea.on) {
            ui.label(RichText::new(format!("Not sent: {e}")).small().color(theme::WARN));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_arrive_one_per_datagram_with_crlf() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let target = rx.local_addr().unwrap().to_string();
        let mut out = NmeaOut::default();
        out.send(&target, &["!AIVDM,2,1,3,A,abc,0*00", "!AIVDM,2,2,3,A,def,2*00"]);
        assert_eq!(out.error, None);
        let mut buf = [0u8; 100];
        for want in ["!AIVDM,2,1,3,A,abc,0*00\r\n", "!AIVDM,2,2,3,A,def,2*00\r\n"] {
            let n = rx.recv(&mut buf).unwrap();
            assert_eq!(&buf[..n], want.as_bytes());
        }
        out.send("not an address", &["x"]);
        assert!(out.error.is_some());
    }
}
