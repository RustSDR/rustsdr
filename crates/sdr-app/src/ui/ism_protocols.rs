//! Switching ISM protocols off: one that takes another device's bursts for its own can be left out.
//! The choice is saved, sent at Start and to the running decoder when it changes.

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use sdr_core::Command;
use serde_json::json;

impl App {
    pub(crate) fn ism_protocols_card(&mut self, ui: &mut egui::Ui) {
        let names: Vec<&str> = sdr_ch_ism::decoders::names().collect();
        let before = self.prefs.ism_off.clone();
        let n_off = names.iter().filter(|n| before.iter().any(|o| o == *n)).count();
        ui.checkbox(&mut self.prefs.ism_hide_zwave, "Hide Z-Wave")
            .on_hover_text("Leave out the bursts that look like Z-Wave (9.6, 40 or 100 kbit/s on its channels). The Z-Wave decoder reads them.");
        ui.checkbox(&mut self.prefs.ism_hide_homeauto, "Hide 868 MHz home automation")
            .on_hover_text("Leave out the bursts that look like tado°, eQ-3 MAX!, Homematic or ELV PCA 301. The 868 MHz home automation decoder reads them.");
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
        if self.prefs.ism_off != before
            && let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("ism"))
        {
            let settings = json!({ "protocols_disabled": self.prefs.ism_off });
            self.rig.engine.send(Command::SetChannelSettings { id, settings });
        }
    }
}
