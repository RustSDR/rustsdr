//! Cubesat telemetry values: a satellite's layout from the SatNOGS decoders repository
//! (`sdr_ch_cubesat::kaitai`), downloaded only when the user clicks, kept in the settings folder
//! ("satnogs") and used for every frame received after that. Never bundled.

use super::theme;
use crate::platform::{Download, Got, Store};
use eframe::egui::{self, RichText};
use sdr_ch_cubesat::kaitai::Layout;
use serde_json::{Map, Value};

fn url(name: &str) -> String {
    format!("https://gitlab.com/librespacefoundation/satnogs/satnogs-decoders/-/raw/master/ksy/{name}.ksy")
}

/// A layout name from what the user typed: lower case letters, digits, `_` and `-` only (it is a
/// file name and part of a URL).
fn clean(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect::<String>().to_ascii_lowercase()
}

#[derive(Default)]
pub(crate) struct Satnogs {
    /// The layout name typed; empty: the satellite name without spaces and punctuation.
    pub name: String,
    /// The layout last looked for in the store, if it was there and readable.
    layout: Option<(String, Option<Layout>)>,
    fetch: Option<(String, Download)>,
    status: String,
    /// Tests point this elsewhere; `None` = the user's settings folder.
    pub store: Option<Store>,
}

impl Satnogs {
    fn wanted(&self, sat: &str) -> String {
        let typed = clean(&self.name);
        if typed.is_empty() { clean(&sat.replace(['-', '_'], "")) } else { typed }
    }

    fn store(&self) -> Store {
        self.store.clone().unwrap_or_else(Store::user).sub("satnogs")
    }

    /// The layout for `sat` from the store (read once per name).
    fn layout(&mut self, sat: &str) -> Option<&Layout> {
        let name = self.wanted(sat);
        if name.is_empty() {
            return None;
        }
        if self.layout.as_ref().is_none_or(|(n, _)| *n != name) {
            let l = self.store().read(&format!("{name}.ksy")).and_then(|t| Layout::parse(&t).ok());
            self.layout = Some((name, l));
        }
        self.layout.as_ref().and_then(|(_, l)| l.as_ref())
    }

    /// Adds `telemetry` (name → value) and `telemetry_error` to a `cubesat` event when a layout is
    /// kept for `sat`; returns the values as one line for the log.
    pub(crate) fn decode(&mut self, sat: &str, p: &mut Value) -> Option<String> {
        let layout = self.layout(sat)?;
        let hex = p["frame"].as_str().or(p["hex"].as_str())?;
        let bytes: Vec<u8> = hex.split_whitespace().filter_map(|h| u8::from_str_radix(h, 16).ok()).collect();
        let d = layout.decode(&bytes);
        let mut line = d.values.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("  ·  ");
        p["telemetry"] = Value::Object(d.values.into_iter().map(|(k, v)| (k, Value::String(v))).collect::<Map<_, _>>());
        if let Some(e) = d.error {
            line += &format!("{}(layout stopped: {e})", if line.is_empty() { "" } else { "  " });
            p["telemetry_error"] = e.into();
        }
        Some(line)
    }

    /// The layout name, the download button and what happened.
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, sat: &str) {
        if let Some((name, d)) = &self.fetch {
            match d.check() {
                Got::Done(Ok(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    self.status = match Layout::parse(&text) {
                        Ok(_) => match self.store().write(&format!("{name}.ksy"), &text, false) {
                            Ok(()) => format!("Layout {name} kept: frames received from now on show their values."),
                            Err(e) => e,
                        },
                        Err(e) => format!("{name} is not a telemetry layout ({e})."),
                    };
                    self.layout = None;
                    self.fetch = None;
                }
                Got::Done(Err(e)) => {
                    self.status = format!("No layout {name} found ({e}). The name is the file name in the SatNOGS decoders list, e.g. bugsat1.");
                    self.fetch = None;
                }
                Got::Gone => self.fetch = None,
                Got::Waiting => {}
            }
        }
        let wanted = self.wanted(sat);
        ui.horizontal(|ui| {
            ui.label("Telemetry layout");
            let hint = if wanted.is_empty() { "SatNOGS name, e.g. bugsat1".to_string() } else { wanted.clone() };
            ui.add(egui::TextEdit::singleline(&mut self.name).hint_text(hint).desired_width(140.0))
                .on_hover_text("The satellite's layout in the SatNOGS decoders list; empty: the satellite name");
            let busy = self.fetch.is_some();
            if ui
                .add_enabled(!wanted.is_empty() && !busy, egui::Button::new(if busy { "Downloading…" } else { "Download" }))
                .on_hover_text("Download this satellite's telemetry layout from the SatNOGS decoders list (gitlab.com) and keep it, to show the values in its frames")
                .clicked()
            {
                self.status.clear();
                self.fetch = Some((wanted.clone(), crate::platform::download(ui.ctx(), &url(&wanted))));
            }
            if !self.status.is_empty() {
                ui.label(RichText::new(&self.status).small().color(theme::TEXT_DIM));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KSY: &str = "meta:\n  endian: be\ndoc: |\n  :field volts: v\nseq:\n  - id: raw\n    type: u2\ninstances:\n  v:\n    value: raw / 1000.0\n";

    #[test]
    fn kept_layout_decodes_frames() {
        let dir = std::env::temp_dir().join(format!("rustsdr-satnogs-{}", std::process::id()));
        let mut s = Satnogs { store: Some(Store::at(dir.clone())), ..Default::default() };
        assert_eq!(s.wanted("Test-Sat 1"), "testsat1");
        let mut p = serde_json::json!({ "hex": "1c e8" });
        // Nothing kept yet: no values.
        assert_eq!(s.decode("Test-Sat 1", &mut p), None);
        s.store().write("testsat1.ksy", KSY, false).unwrap();
        // As after a download: the store is read again.
        s.layout = None;
        s.name = "testsat1".into();
        assert_eq!(s.decode("", &mut p).as_deref(), Some("volts: 7.4"));
        assert_eq!(p["telemetry"]["volts"], "7.4");
        // A frame too short for the layout says so.
        let mut short = serde_json::json!({ "hex": "1c" });
        assert!(s.decode("", &mut short).is_some_and(|l| l.contains("layout stopped")));
        assert!(short["telemetry_error"].is_string());
        // Names cannot leave the folder or the URL path.
        s.name = "../x y".into();
        assert_eq!(s.wanted(""), "xy");
        let _ = std::fs::remove_dir_all(dir);
    }
}
