//! Radios on Raspberry Pis (or any computer) running `rustsdr-node`: the address field on the start
//! page, the pairing dialog, the health dot on each tab and bandwidth labels on the rate menu.
//! Nodes found on the local network appear by themselves under "Your radios". Decoders running on a
//! node by themselves (`rustsdr-node --decode`) are followed once it is paired; see `pi_log_window`.

use crate::app::{App, Rig, fmt_hz};
use crate::ui::theme;
use egui::{Color32, RichText};
use sdr_core::Command;

/// A node asked for its pairing code.
pub(crate) struct Pairing {
    node_id: String,
    name: String,
    code: String,
    wrong: bool,
    retry: Option<(String, String)>,
}

/// Secrets entries for node pairing codes are `node:<node id>`.
const KEY_PREFIX: &str = "node:";

impl App {
    /// Opens [`Self::pi_log_window`]; shown once a Pi has sent something.
    pub(crate) fn pi_log_button(&mut self, ui: &mut egui::Ui) {
        let n = sdr_dev_node::decoded_len();
        if n > 0 {
            ui.toggle_value(&mut self.show_pi_log, format!("🌐  Pis ({n})"))
                .on_hover_text(
                    "What the decoders running on your Raspberry Pis (rustsdr-node --decode) found",
                );
        }
    }

    /// What the decoders on the Pis found, newest first, from every paired node.
    pub(crate) fn pi_log_window(&mut self, ctx: &egui::Context) {
        if !self.show_pi_log {
            return;
        }
        let rows = sdr_dev_node::decoded();
        egui::Window::new("Decoded on your Raspberry Pis")
            .open(&mut self.show_pi_log)
            .default_size([640.0, 360.0])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        egui::Grid::new("pi_log")
                            .num_columns(4)
                            .striped(true)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                let h = ui.text_style_height(&egui::TextStyle::Body);
                                for (node, d) in rows.iter().rev() {
                                    if theme::off_screen(ui, h) {
                                        ui.end_row();
                                        continue;
                                    }
                                    let t = d.time as u64 % 86_400;
                                    ui.label(
                                        RichText::new(format!(
                                            "{:02}:{:02}:{:02}",
                                            t / 3600,
                                            t / 60 % 60,
                                            t % 60
                                        ))
                                        .monospace()
                                        .color(theme::TEXT_DIM),
                                    )
                                    .on_hover_text("UTC");
                                    ui.label(node);
                                    ui.label(RichText::new(&d.kind).strong());
                                    ui.label(summary(&d.data));
                                    ui.end_row();
                                }
                            });
                    });
            });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    /// Hand saved pairing codes and typed addresses to the node plugin (once, at start).
    pub(crate) fn init_nodes(&mut self) {
        for (k, code) in &self.ai_keys {
            if let Some(id) = k.strip_prefix(KEY_PREFIX) {
                sdr_dev_node::set_key(id, code);
            }
        }
        for a in &self.prefs.nodes {
            sdr_dev_node::remember(a);
        }
    }

    /// Opens the pairing dialog for a node error; false if the error is something else.
    pub(crate) fn node_pairing(&mut self, err: &str) -> bool {
        let Some((node_id, name, wrong)) = sdr_dev_node::pairing_request(err) else {
            return false;
        };
        if self.in_background {
            return false;
        }
        let code = self
            .pairing
            .take()
            .filter(|p| p.node_id == node_id)
            .map(|p| p.code)
            .unwrap_or_default();
        self.pairing = Some(Pairing {
            node_id,
            name,
            code,
            wrong,
            retry: self.rig.last_open.clone(),
        });
        true
    }

    pub(crate) fn pairing_window(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.pairing else { return };
        let (mut pair, mut cancel) = (false, false);
        egui::Window::new("Pair with a Raspberry Pi").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new(format!("\u{201c}{}\u{201d} asks for its pairing code.", p.name)).strong().color(theme::TEXT));
            ui.add(egui::Label::new(RichText::new("rustsdr-node printed it the first time it started. To see it again, run this on the Pi:  rustsdr-node --show-code").color(theme::TEXT_DIM)).wrap());
            if p.wrong {
                ui.label(RichText::new("That code was not accepted. Check it and try again.").color(theme::BAD));
            }
            ui.add_space(6.0);
            let edit = ui.add(egui::TextEdit::singleline(&mut p.code).hint_text("XXXX-XXXX-XXXX-XXXX-XXXX").desired_width(f32::INFINITY)).on_hover_text("Letters and digits; case and dashes do not matter");
            edit.request_focus();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                pair = ui.add_enabled(!p.code.trim().is_empty(), egui::Button::new("Pair")).on_hover_text("Remember this code for this Pi and connect").clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !p.code.trim().is_empty());
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel {
            self.pairing = None;
        } else if pair && let Some(p) = self.pairing.take() {
            let code = p.code.trim().to_string();
            sdr_dev_node::set_key(&p.node_id, &code);
            self.ai_keys
                .insert(format!("{KEY_PREFIX}{}", p.node_id), code);
            if self.save_secrets().is_err() {
                self.error("Settings could not be saved: the pairing code is only kept until RustSDR closes");
            }
            if let Some((driver, id)) = p.retry {
                self.reopen(&driver, id);
            }
        }
    }

    /// The start page row for typing a node's address (Tailscale names, other subnets).
    pub(crate) fn node_row(&mut self, ui: &mut egui::Ui, label: &str) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(theme::TEXT_DIM));
            let edit = ui.add(egui::TextEdit::singleline(&mut self.node_addr).desired_width(ui.available_width() - 80.0).hint_text("pi.local or 100.x.y.z")).on_hover_text("Address of a computer running rustsdr-node, e.g. roof-pi.local, 192.168.1.20 or a Tailscale name; ws://roof-pi.local:7374 goes through its WebSocket port (rustsdr-node --ws 7374) where only HTTP gets through; udp://roof-pi.local takes the samples over UDP, a lost packet filled with silence. Pis on this network appear under Your radios by themselves. Press Enter to connect.");
            if ui.add_enabled(!self.node_addr.trim().is_empty(), egui::Button::new("Connect")).on_hover_text("Connect to that rustsdr-node and use its first free radio in this tab").on_disabled_hover_text("Type the Pi's address on the left first").clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                let addr = self.node_addr.trim().to_string();
                sdr_dev_node::remember(&addr);
                if !self.prefs.nodes.contains(&addr) {
                    self.prefs.nodes.push(addr.clone());
                }
                self.rig.engine.send(Command::ListDevices);
                self.open_device(sdr_dev_node::DRIVER, format!("node://{addr}"));
            }
        });
    }
}

/// Colour and explanation for a node tab's status dot; `None` for other devices.
pub(crate) fn health(rig: &Rig) -> Option<(Color32, String)> {
    let d = rig
        .device
        .as_ref()
        .filter(|d| d.driver == sdr_dev_node::DRIVER)?;
    let h = sdr_dev_node::health(&d.id)?;
    let s = &h.status;
    let mut tip = format!("Raspberry Pi link: {:.1} Mbit/s", s.mbps);
    if let Some(t) = s.temp_c {
        tip += &format!(", {t:.0} °C");
    }
    if s.under_voltage_seen && !s.under_voltage {
        tip += ". The power supply dipped since the Pi started.";
    }
    Some(match h.warning() {
        None => (*theme::GOOD, tip),
        Some(w) if !h.connected => (*theme::BAD, w),
        Some(w) => (*theme::WARN, format!("{w}\n{tip}")),
    })
}

/// Rate menu entry; nodes also show what the rate costs on the network.
pub(crate) fn rate_label(rig: &Rig, rate: f64) -> String {
    let mbps = rig
        .device
        .as_ref()
        .filter(|d| d.driver == sdr_dev_node::DRIVER)
        .and_then(|d| sdr_dev_node::health(&d.id))
        .and_then(|h| h.mbps(rate));
    let lossy = if rig.loses_samples(rate) { "  ·  may lose samples" } else { "" };
    match mbps {
        Some(m) => format!("{}  ·  {m:.0} Mbit/s{lossy}", fmt_hz(rate)),
        None => format!("{}{lossy}", fmt_hz(rate)),
    }
}

/// One line from a decoded message: its plain fields, `name: value`.
// shortcut: generic for every decoder; give kinds their own columns (and aircraft/ships the map) if this gets busy.
fn summary(data: &serde_json::Value) -> String {
    let mut line = data
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null() && !v.is_object() && !v.is_array() && *v != false)
        .map(|(k, v)| {
            let v = match (v.as_str(), v.as_f64()) {
                (Some(s), _) => s.to_string(),
                (_, Some(f)) if !v.is_i64() && !v.is_u64() => format!("{f:.4}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string(),
                _ => v.to_string(),
            };
            format!("{k}: {v}")
        })
        .collect::<Vec<_>>()
        .join("  ·  ");
    if line.chars().count() > 160 {
        line = line.chars().take(159).collect::<String>() + "…";
    }
    line
}

#[cfg(test)]
mod tests {
    #[test]
    fn summary_keeps_plain_fields() {
        let v = serde_json::json!({ "icao": "4B1805", "alt": 3500, "lat": 55.649522684, "age": 0.1899999, "gone": false, "pos": { "lat": 1 }, "x": null });
        assert_eq!(
            super::summary(&v),
            "age: 0.19  ·  alt: 3500  ·  icao: 4B1805  ·  lat: 55.6495"
        );
    }
}
