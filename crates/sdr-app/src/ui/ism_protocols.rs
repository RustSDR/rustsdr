//! The ISM card's protocol choices: switching protocols off (one that takes another device's bursts
//! for its own), running only one, and ignoring weak bursts. They are saved, sent at Start and to
//! the running decoder when they change. Also a pasted pulse train checked against the decoders.

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use sdr_core::Command;
use serde_json::json;

impl App {
    pub(crate) fn ism_protocols_card(&mut self, ui: &mut egui::Ui) {
        let names: Vec<&str> = sdr_ch_ism::decoders::names().collect();
        let before = (self.prefs.ism_off.clone(), self.prefs.ism_force.clone(), self.prefs.ism_min_rssi_db);
        let n_off = names.iter().filter(|n| before.0.iter().any(|o| o == *n)).count();
        ui.checkbox(&mut self.prefs.ism_hide_zwave, "Hide Z-Wave")
            .on_hover_text("Leave out the bursts that look like Z-Wave (9.6, 40 or 100 kbit/s on its channels). The Z-Wave decoder reads them.");
        ui.checkbox(&mut self.prefs.ism_hide_homeauto, "Hide 868 MHz home automation")
            .on_hover_text("Leave out the bursts that look like tado°, eQ-3 MAX!, Homematic or ELV PCA 301. The 868 MHz home automation decoder reads them.");
        ui.horizontal(|ui| {
            ui.label("Decode only").on_hover_text("When a device is taken for the wrong make, run only its protocol: every other one is skipped.");
            let force = &mut self.prefs.ism_force;
            egui::ComboBox::from_id_salt("ism-force").selected_text(if force.is_empty() { "all protocols" } else { force.as_str() }).show_ui(ui, |ui| {
                ui.selectable_value(force, String::new(), "all protocols");
                for n in &names {
                    ui.selectable_value(force, n.to_string(), *n);
                }
            });
        });
        ui.horizontal(|ui| {
            let mut on = self.prefs.ism_min_rssi_db.is_some();
            let mut v = self.prefs.ism_min_rssi_db.unwrap_or(-40.0);
            ui.checkbox(&mut on, "Ignore bursts weaker than").on_hover_text("Leaves out distant devices and noise: weaker bursts are not decoded or listed.");
            ui.add_enabled(on, egui::Slider::new(&mut v, -90.0..=0.0).suffix(" dBFS"));
            self.prefs.ism_min_rssi_db = on.then_some(v);
        });
        let off = &mut self.prefs.ism_off;
        egui::CollapsingHeader::new(format!("Protocols ({} of {} on)", names.len() - n_off, names.len()))
            .id_salt("ism-protocols")
            .show(ui, |ui| {
                ui.label(RichText::new("Switch off a protocol that decodes wrongly here, such as a sensor taken for another make. Bursts no protocol takes still show as raw pulses.").small().color(theme::TEXT_DIM));
                if ui.add_enabled(n_off > 0, egui::Button::new("All on")).clicked() {
                    off.clear();
                }
                egui::Grid::new("ism-protocols-grid").num_columns(3).show(ui, |ui| {
                    for (k, n) in names.iter().enumerate() {
                        let mut on = !off.iter().any(|o| o == n);
                        if ui.checkbox(&mut on, *n).changed() {
                            if on {
                                off.retain(|o| o != n);
                            } else {
                                off.push(n.to_string());
                            }
                        }
                        if k % 3 == 2 {
                            ui.end_row();
                        }
                    }
                });
            });
        let paste = &mut self.rig.dec.patterns;
        egui::CollapsingHeader::new("Check a pulse train").id_salt("ism-paste").show(ui, |ui| {
            ui.label(RichText::new("Paste mark and gap lengths in µs (350 1050 350 …), or an RSP1 line copied from a burst: it is decoded, or matched against the known timings.").small().color(theme::TEXT_DIM));
            ui.add(egui::TextEdit::multiline(&mut paste.paste).desired_rows(2).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
            if ui.button("Identify").clicked() {
                paste.pasted = Some(sdr_ch_ism::tools::check(&paste.paste));
            }
            if let Some(t) = &paste.pasted {
                ui.add(egui::Label::new(RichText::new(t).monospace()).wrap());
            }
        });
        let now = (self.prefs.ism_off.clone(), self.prefs.ism_force.clone(), self.prefs.ism_min_rssi_db);
        if now != before
            && let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("ism"))
        {
            let settings = json!({ "protocols_disabled": now.0, "force": now.1, "min_rssi_db": now.2 });
            self.rig.engine.send(Command::SetChannelSettings { id, settings });
        }
    }
}
