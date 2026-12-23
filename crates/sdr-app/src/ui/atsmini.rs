//! The ATS-Mini source (`sdr-dev-atsmini`): the start-page row (its port and the sound input its
//! headphone jack is wired to) and its part of the Radio tab: the remote link, its meter, its mode,
//! the sound input, and a list of frequencies that tunes it and starts the decoder for each.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_core::{Command, DeviceInfo};
use serde_json::{Value, json};

/// A row of the frequency list: what, the decoder card and the part of its band label to pick
/// (the band only sets the decoder's preset; the frequency is the one picked), the mode, kHz.
pub(crate) struct Group {
    pub name: &'static str,
    pub decoder: &'static str,
    pub band: &'static str,
    pub mode: &'static str,
    pub khz: &'static [f64],
}

/// USB dial frequencies unless the mode says otherwise.
pub(crate) const GROUPS: &[Group] = &[
    Group { name: "FT8", decoder: "ft8", band: "7.074", mode: "USB", khz: &[7074.0, 14074.0, 3573.0, 10136.0, 18100.0, 21074.0] },
    Group { name: "JS8", decoder: "js8", band: "", mode: "USB", khz: &[7078.0, 14078.0, 3578.0, 10130.0] },
    Group { name: "RTTY DWD", decoder: "rtty", band: "DWD", mode: "USB", khz: &[10099.0, 4581.1, 7644.2, 11037.2, 14465.7] },
    Group { name: "CW", decoder: "skimmer", band: "CW", mode: "USB", khz: &[7020.0, 14040.0, 10115.0, 3540.0] },
    Group { name: "CW beacons (NCDXF)", decoder: "skimmer", band: "CW", mode: "USB", khz: &[14100.0, 18110.0, 21150.0, 28200.0] },
    Group { name: "NAVTEX", decoder: "navtex", band: "", mode: "USB", khz: &[516.5, 488.5] },
    Group { name: "Weather fax DWD", decoder: "sstv", band: "Weather fax", mode: "USB", khz: &[3853.1, 7878.1, 13880.6] },
    Group { name: "Weather fax Northwood", decoder: "sstv", band: "Weather fax", mode: "USB", khz: &[4608.1, 8038.1] },
    Group { name: "SSTV", decoder: "sstv", band: "SSTV 20 m", mode: "USB", khz: &[14230.0, 14233.0, 21340.0, 28680.0] },
    Group { name: "SSTV", decoder: "sstv", band: "LSB", mode: "LSB", khz: &[7165.0, 3730.0] },
    Group { name: "PSK31", decoder: "psk", band: "", mode: "USB", khz: &[14070.0, 7040.0, 3580.0, 10142.0, 21070.0] },
];

const WIRING: &str = "Wire the ATS-Mini's headphone jack to a sound card's input (line or microphone in; a USB sound card on recent Macs, which have no line in) and its USB-C port to this computer. Set the radio's volume so the sound never clips.";

/// The start page's choice: serial port ("demo" for the demo ATS-Mini) and sound input.
#[derive(Default)]
pub(crate) struct Pick {
    pub port: String,
    pub audio: Option<String>,
}

impl App {
    /// The ATS-Mini row on the start page; the device to open when Open was pressed.
    pub(crate) fn atsmini_row(&mut self, ui: &mut egui::Ui, label: &str) -> Option<DeviceInfo> {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).color(theme::TEXT_DIM)).on_hover_text(WIRING);
            let p = &mut self.atsmini;
            let shown = match p.port.as_str() {
                "" => "Serial port…",
                "demo" => "Demo (no radio)",
                port => port,
            };
            egui::ComboBox::from_id_salt("atsmini_port").selected_text(shown).show_ui(ui, |ui| {
                // Listed only while the menu is open: looking for ports takes a moment.
                #[cfg(not(target_arch = "wasm32"))]
                for (port, ours) in sdr_dev_atsmini::serial::ports() {
                    let text = if ours { format!("{port} (ATS-Mini)") } else { port.clone() };
                    ui.selectable_value(&mut p.port, port, text);
                }
                ui.selectable_value(&mut p.port, "demo".into(), "Demo (no radio)");
            }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "ATS-Mini serial port"));
            egui::ComboBox::from_id_salt("atsmini_audio").selected_text(p.audio.as_deref().unwrap_or("Default sound input")).show_ui(ui, |ui| {
                ui.selectable_value(&mut p.audio, None, "Default sound input");
                #[cfg(not(target_arch = "wasm32"))]
                for name in sdr_audio::inputs() {
                    ui.selectable_value(&mut p.audio, Some(name.clone()), name);
                }
            }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "ATS-Mini sound input"));
            let open = ui.add_enabled(!p.port.is_empty(), egui::Button::new("Open")).on_hover_text(WIRING).on_disabled_hover_text("Pick the ATS-Mini's serial port first").clicked();
            open.then(|| DeviceInfo { driver: sdr_dev_atsmini::DRIVER.into(), id: sdr_dev_atsmini::id(&p.port, p.audio.as_deref()), label: sdr_dev_atsmini::LABEL.into() })
        })
        .inner
    }

    /// The ATS-Mini's part of the Radio tab, from its settings.
    pub(crate) fn atsmini_section(&mut self, ui: &mut egui::Ui) {
        let a = self.rig.dev_settings["atsmini"].clone();
        theme::section(ui, "ATS-Mini");
        ui.add(egui::Label::new(RichText::new(WIRING).small().color(theme::TEXT_DIM)).wrap());
        ui.add(egui::Label::new(RichText::new("Only the radio's audio comes in: about 3 kHz above the dial (below it in LSB), no wide view. In AM and FM the sound is already demodulated.").small().color(theme::TEXT_DIM)).wrap());
        let live = a["link"] == "live";
        let link = match a["link"].as_str() {
            Some("live") => format!("Linked · firmware {} · band {}", a["firmware"].as_str().unwrap_or("?"), a["band"].as_str().unwrap_or("?")),
            Some("silent") => "No answer: dial typed by hand".into(),
            _ => "Connecting…".into(),
        };
        ui.label(RichText::new(link).color(if live { theme::GOOD } else { theme::WARN }));
        if let Some(m) = a["message"].as_str() {
            ui.add(egui::Label::new(RichText::new(m).small().color(theme::WARN)).wrap());
        }
        if a["tuning"] == true {
            ui.label(RichText::new("Tuning the radio…").small().color(theme::TEXT_DIM));
        }
        if let Some(rssi) = a["rssi_dbuv"].as_f64() {
            let snr = a["snr_db"].as_f64().map_or(String::new(), |s| format!(" · SNR {s:.0} dB"));
            ui.add(egui::ProgressBar::new((rssi / 127.0) as f32).desired_width(220.0).text(format!("{rssi:.0} dBµV{snr}")))
                .on_hover_text("The radio's own signal meter (RSSI, 0–127 dBµV) and, from firmware 2.20, its signal-to-noise ratio");
        }

        ui.horizontal(|ui| {
            ui.label("Mode");
            let now = a["mode"].as_str().unwrap_or("");
            for m in ["LSB", "USB", "AM", "FM"] {
                // FM is the VHF band's only mode: the radio cannot switch to it elsewhere.
                let enabled = m != "FM" || !live;
                if ui.add_enabled(enabled, egui::Button::selectable(now == m, m)).on_hover_text("The radio's mode. LSB puts the audio below the dial in the spectrum; AM and FM show the demodulated sound above it.").clicked() && now != m {
                    self.rig.engine.send(Command::SetDeviceSettings(json!({ "atsmini": { "set_mode": m } })));
                }
            }
        });
        if !live {
            ui.horizontal(|ui| {
                ui.label("Dial");
                let mut khz = a["dial_hz"].as_f64().unwrap_or(0.0) / 1e3;
                if ui.add(egui::DragValue::new(&mut khz).range(150.0..=108_000.0).speed(1.0).max_decimals(1).suffix(" kHz")).on_hover_text("Without the link, type the frequency the radio's display shows").changed() {
                    self.rig.engine.send(Command::SetFrequency { hz: khz * 1e3 });
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if a["port"] != "demo" {
            let now = a["audio_input"].as_str().map(str::to_string);
            ui.horizontal(|ui| {
                ui.label("Sound input");
                egui::ComboBox::from_id_salt("atsmini_input").selected_text(now.as_deref().unwrap_or("Default")).show_ui(ui, |ui| {
                    for name in std::iter::once(None).chain(sdr_audio::inputs().into_iter().map(Some)) {
                        let text = name.clone().unwrap_or("Default".into());
                        if ui.selectable_label(name == now, text).clicked() && name != now {
                            self.rig.engine.send(Command::SetDeviceSettings(json!({ "atsmini": { "set_audio_input": name } })));
                        }
                    }
                }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Sound input"));
            });
        }

        theme::section(ui, "Frequencies");
        let mut pick = None;
        egui::ComboBox::from_id_salt("atsmini_freqs").selected_text("Tune and decode…").width(240.0).show_ui(ui, |ui| {
            for (i, g) in GROUPS.iter().enumerate() {
                for &khz in g.khz {
                    let mode = if g.mode == "USB" { String::new() } else { format!(" {}", g.mode) };
                    if ui.selectable_label(false, format!("{} · {khz} kHz{mode}", g.name)).clicked() {
                        pick = Some((i, khz));
                    }
                }
            }
        })
        .response
        .on_hover_text("Tunes the radio there in the right mode and starts the matching decoder")
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Frequencies"));
        if let Some((i, khz)) = pick {
            self.atsmini_tune(i, khz);
        }
    }

    /// Tunes the ATS-Mini to `khz` in group `i`'s mode and starts its decoder there.
    pub(crate) fn atsmini_tune(&mut self, i: usize, khz: f64) {
        let g = &GROUPS[i];
        let hz = khz * 1e3;
        self.rig.engine.send(Command::SetDeviceSettings(json!({ "atsmini": { "set_mode": g.mode } })));
        self.rig.engine.send(Command::SetFrequency { hz });
        // The radio moves in rounds of key presses; the decoder's receiver goes on its dial now.
        self.rig.center_hz = hz;
        self.choose_band(g.decoder, g.band);
        self.rig.dec.at = Some(hz);
        self.start_decoder(g.decoder);
        self.toast(format!("ATS-Mini to {} {}", fmt_hz(hz), g.mode), false);
    }

    /// Picks the frequency-list entry `name` ("FT8") at `khz` (for UI tests).
    #[doc(hidden)]
    pub fn atsmini_pick(&mut self, name: &str, khz: f64) {
        if let Some(i) = GROUPS.iter().position(|g| g.name == name && g.khz.contains(&khz)) {
            self.atsmini_tune(i, khz);
        }
    }

    /// The ATS-Mini's settings as the Radio tab shows them (for UI tests).
    #[doc(hidden)]
    pub fn atsmini_state(&self) -> Value {
        self.rig.dev_settings["atsmini"].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every entry's decoder card exists and has the band the entry picks.
    #[test]
    fn every_entry_starts_a_decoder_with_its_band() {
        for g in GROUPS {
            let d = crate::ui::decoders::def(g.decoder).unwrap_or_else(|| panic!("{}: no decoder {}", g.name, g.decoder));
            assert!(d.bands().iter().any(|b| b.0.contains(g.band)), "{}: no band with {:?}", g.name, g.band);
            assert!(g.khz.iter().all(|k| (150.0..=30_000.0).contains(k)), "{}", g.name);
        }
    }
}
