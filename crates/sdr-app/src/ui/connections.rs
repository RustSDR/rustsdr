//! Connections: every network server and client the app can have open, with its state and
//! address, in one tab. Read from the features' own state; it opens nothing itself. Desktop only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};

/// One row: what it is, whether it is open, its state and address.
pub(crate) struct Conn {
    pub name: &'static str,
    pub on: bool,
    pub state: String,
    pub addr: String,
}

fn row(name: &'static str, on: bool, state: impl Into<String>, addr: impl Into<String>) -> Conn {
    Conn { name, on, state: state.into(), addr: addr.into() }
}

impl App {
    pub(crate) fn connections(&self) -> Vec<Conn> {
        let p = &self.prefs;
        let mut v = vec![
            match &self.rigctl {
                Some(_) => row("Remote control (rigctl server)", true, "listening", format!("127.0.0.1:{}", p.net.rigctl_port)),
                None => row("Remote control (rigctl server)", false, "off", ""),
            },
            match super::network::UDP.lock().unwrap().is_some() {
                true => row("Audio over UDP", true, "sending", p.net.udp_target.clone()),
                false => row("Audio over UDP", false, "off", ""),
            },
            match super::network::TCP_AUDIO.lock().unwrap().as_ref() {
                Some((b, _)) => row("Audio over TCP", true, format!("listening, {} connected", b.clients()), b.addr().to_string()),
                None => row("Audio over TCP", false, "off", ""),
            },
            match &self.mcp {
                Some(m) => row("Assistants (MCP server)", true, "listening", m._http.addr.to_string()),
                None => row("Assistants (MCP server)", false, "off", ""),
            },
            match self.rig.dec.gsm.loopback.is_some() {
                true => row("GSM cell info to Wireshark (GSMTAP)", true, "sending", "127.0.0.1:4729"),
                false => row("GSM cell info to Wireshark (GSMTAP)", false, "off", ""),
            },
            match self.tx.running.is_some() {
                true => row("Transmit rig control (rigctld client)", true, "transmitting", p.tx.rigctld.clone()),
                false => row("Transmit rig control (rigctld client)", false, "used only while sending", if p.tx.vox { String::new() } else { p.tx.rigctld.clone() }),
            },
        ];
        v.push(match self.mqtt.state() {
            Some(s) => row("MQTT broker (client)", true, if s.connected { "connected".to_string() } else { s.error.unwrap_or_else(|| "connecting".into()) }, p.mqtt.broker.clone()),
            None => row("MQTT broker (client)", false, "off", ""),
        });
        let g = &self.drones.gcs;
        v.push(match &g.mav {
            Some(_) => row("MAVLink telemetry (UDP)", true, "listening", format!("0.0.0.0:{}", g.port)),
            None => row("MAVLink telemetry (UDP)", false, "off", ""),
        });
        v.push(match &g.video {
            Some(_) => row("FPV video (RTP over UDP)", true, "listening, saving", format!("0.0.0.0:{}", g.video_port)),
            None => row("FPV video (RTP over UDP)", false, "off", ""),
        });
        v.push(match self.scpi.pending.is_some() {
            true => row("Bench instrument (SCPI)", true, "talking", self.scpi.addr.clone()),
            false => row("Bench instrument (SCPI)", false, "connects per click", self.scpi.addr.clone()),
        });
        v.push(match (&self.limerfe.worker, self.limerfe.connected) {
            (Some(_), true) => row("LimeRFE front end (USB serial)", true, "connected", self.limerfe.port.clone()),
            (Some(_), false) => row("LimeRFE front end (USB serial)", true, "connecting", self.limerfe.port.clone()),
            (None, _) => row("LimeRFE front end (USB serial)", false, "off", ""),
        });
        // Radios over the network, in every source tab.
        for d in std::iter::once(&self.rig).chain(self.rigs.iter().flatten()).filter_map(|r| r.device.as_ref()) {
            match d.driver.as_str() {
                "rtltcp" => v.push(row("Radio over the network (rtl_tcp)", true, "receiving", d.id.clone())),
                "node" => v.push(row("Radio on a rustsdr-node", true, "receiving", d.id.clone())),
                _ => {}
            }
        }
        v
    }

    pub(crate) fn connections_window(&mut self, ctx: &egui::Context) {
        if !self.show_connections {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "connections", "🌐  Connections", &mut open, [640.0, 380.0], |app, ui| app.connections_body(ui));
        self.show_connections = open;
    }

    fn connections_body(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Every network server and client RustSDR can open, and what each is doing now. Each is switched on where it lives: Settings › Network and Assistants, the decoders, the drone controls, the start page. One-off downloads (space weather, Signal ID, licence registers) are not listed.").small().color(theme::TEXT_DIM));
        ui.add_space(6.0);
        egui::Grid::new("connections").striped(true).num_columns(3).spacing([16.0, 6.0]).show(ui, |ui| {
            for h in ["Service", "State", "Address"] {
                ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
            }
            ui.end_row();
            for c in self.connections() {
                ui.label(c.name);
                ui.label(RichText::new(c.state).color(if c.on { theme::GOOD } else { theme::TEXT_DIM }));
                ui.label(RichText::new(if c.addr.is_empty() { "—".into() } else { c.addr }).monospace());
                ui.end_row();
            }
        });
    }
}
