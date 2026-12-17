//! The TETRA decoder's view: a call / SDS message list and a cell-info panel. LIP positions are also
//! drawn on the map (`ui::aircraft`), the same way ADS-B aircraft, AIS ships and radiosondes are.
//!
//! Receive-only, unencrypted content only. Air-interface encryption is shown (the cell's AIE flag and
//! a per-message "encrypted" marker), never decrypted: encrypted calls stay flagged and silent.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::VecDeque;

const MSG_MAX: usize = 300;

#[derive(Default)]
pub(crate) struct Tetra {
    /// Last cell/network info (`tetra_cell`).
    pub(crate) cell: Option<Value>,
    /// Call-control and SDS events, newest first: (app time, kind, payload).
    pub(crate) messages: VecDeque<(f64, &'static str, Value)>,
}

impl Tetra {
    pub(crate) fn on_cell(&mut self, p: Value) {
        self.cell = Some(p);
    }
    pub(crate) fn on_message(&mut self, kind: &'static str, p: Value, now: f64) {
        self.messages.push_front((now, kind, p));
        self.messages.truncate(MSG_MAX);
    }
}

/// Formats a short subscriber identity (individual or group), consistent with the trunking decoder's
/// radio/talkgroup IDs: the plain numeric SSI.
/// An SSI as the decoder sends it: a per-session label ("SSI #N"), or a number from older logs.
pub(crate) fn ssi(v: &Value) -> String {
    v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())).unwrap_or_else(|| "–".into())
}

impl App {
    pub(crate) fn tetra_body(&mut self, ui: &mut egui::Ui) {
        let mut goto = None;
        self.tetra_rows(ui, &mut goto);
        if goto.is_some() {
            self.rig.dec.map_goto = goto;
        }
    }

    fn tetra_rows(&mut self, ui: &mut egui::Ui, goto: &mut Option<(f64, f64)>) {
        let now = self.now;
        let ago = |t: f64| {
            let s = (now - t).max(0.0);
            if s < 60.0 { format!("{s:.0} s") } else { format!("{:.0} min", s / 60.0) }
        };
        #[cfg(not(target_arch = "wasm32"))]
        if ui.small_button("📶  Watch the TETRA uplink…").on_hover_text("Opens the Band monitor on the TETRA uplink, where handsets and vehicle radios send: each channel's strength, and an alert when one gets closer (signal strength only)").clicked() {
            // A watch running on another band would go on measuring with the new band's channels.
            self.stop_monitors();
            let sw = &mut self.rig.sweep;
            if sw.mon.kind != "TETRA" && let Some(b) = sw.cat.bands.iter().find(|b| b.kind == "TETRA") {
                sw.mon = crate::ui::sweep::Monitor::from(b);
            }
            self.rig.sweep.monitor_open = true;
        }
        let t = &self.rig.dec.tetra;
        if t.cell.is_none() && t.messages.is_empty() {
            ui.label(RichText::new("Listening for a TETRA cell… the base station transmits continuously, so the cell appears within a second or two once you are tuned to its carrier. The demo radio has a cell on 390.0 MHz.").color(theme::TEXT_DIM));
            return;
        }

        // Cell / network panel.
        if let Some(c) = t.cell.clone() {
            theme::section(ui, "Cell / network");
            let field = |ui: &mut egui::Ui, label: &str, value: String| {
                ui.label(RichText::new(label).color(theme::TEXT_DIM));
                ui.label(RichText::new(value).monospace());
                ui.end_row();
            };
            egui::Grid::new("tetra_cell").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                field(ui, "MCC / MNC", format!("{} / {}", c["mcc"].as_u64().unwrap_or(0), c["mnc"].as_u64().unwrap_or(0)));
                field(ui, "Colour code", c["colour_code"].as_u64().unwrap_or(0).to_string());
                field(ui, "Location Area", c["la"].as_u64().unwrap_or(0).to_string());
                field(ui, "Carrier", c["carrier"].as_u64().map_or("–".into(), |n| n.to_string()));
                let aie = c["aie"].as_bool().unwrap_or(false);
                ui.label(RichText::new("Air-interface encryption").color(theme::TEXT_DIM));
                ui.label(
                    RichText::new(if aie { "ON (traffic encrypted, left silent)" } else { "off" })
                        .color(if aie { theme::WARN } else { theme::TEXT }),
                );
                ui.end_row();
            });
            if let Some(ns) = c["neighbours"].as_array().filter(|n| !n.is_empty()) {
                ui.label(RichText::new("Neighbour cells").small().strong().color(theme::TEXT_DIM));
                egui::Grid::new("tetra_neigh").striped(true).num_columns(2).spacing([16.0, 2.0]).show(ui, |ui| {
                    ui.label(RichText::new("Carrier").small().color(theme::TEXT_DIM));
                    ui.label(RichText::new("LA").small().color(theme::TEXT_DIM));
                    ui.end_row();
                    for n in ns {
                        ui.label(RichText::new(n["carrier"].as_u64().unwrap_or(0).to_string()).monospace());
                        ui.label(RichText::new(n["la"].as_u64().unwrap_or(0).to_string()).monospace());
                        ui.end_row();
                    }
                });
            }
        }

        if self.rig.dec.tetra.messages.is_empty() {
            return;
        }
        theme::section(ui, "Calls & messages");
        if ui
            .button("Show on the map")
            .on_hover_text("Open the map with every TETRA position report (LIP)")
            .clicked()
        {
            self.show_aircraft = true;
        }
        let t = &self.rig.dec.tetra;
        egui::Grid::new("tetra_msgs").striped(true).num_columns(5).spacing([14.0, 4.0]).show(ui, |ui| {
            for (h, tip) in [
                ("When", "Time since the event"),
                ("Event", "Call setup / grant / release, SDS text or status, or a position report"),
                ("From", "Calling / sending party SSI"),
                ("To", "Called party SSI or group (GSSI)"),
                ("Content", "Message text, status value, position, or an encryption marker"),
            ] {
                ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
            }
            ui.end_row();
            for (time, kind, p) in &t.messages {
                let enc = p["encrypted"].as_bool().unwrap_or(false);
                let (event, from, to, content) = describe(kind, p);
                ui.label(RichText::new(ago(*time)).color(theme::TEXT_DIM));
                ui.label(RichText::new(event));
                ui.label(RichText::new(from).monospace());
                ui.label(RichText::new(to).monospace());
                if enc {
                    ui.label(RichText::new("🔒 encrypted (silent)").color(theme::WARN));
                } else {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(content));
                        super::decoders::map_button(ui, p["lat"].as_f64().zip(p["lon"].as_f64()), goto);
                    });
                }
                ui.end_row();
            }
        });
    }
}

/// (event label, from, to, content) for one message row.
fn describe(kind: &str, p: &Value) -> (String, String, String, String) {
    match kind {
        "tetra_sds" => {
            let text = p["text"].as_str().unwrap_or("").to_string();
            ("SDS".into(), ssi(&p["from_ssi"]), ssi(&p["to_ssi"]), text)
        }
        "tetra_lip" => (
            "Position".into(),
            ssi(&p["from_ssi"]),
            String::new(),
            match (p["lat"].as_f64(), p["lon"].as_f64()) {
                (Some(la), Some(lo)) => format!("{la:.4}, {lo:.4}"),
                _ => String::new(),
            },
        ),
        _ => {
            let event = match p["event"].as_str().unwrap_or("") {
                "setup" => "Call setup",
                "grant" => "TX granted",
                "release" => "Call released",
                "encrypted" => "Encrypted call",
                _ => "Call",
            };
            (event.into(), ssi(&p["from_ssi"]), ssi(&p["to_ssi"]), String::new())
        }
    }
}
