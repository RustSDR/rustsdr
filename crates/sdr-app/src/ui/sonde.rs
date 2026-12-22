//! The radiosonde card's decoded view: the weather balloons heard with their telemetry, and a
//! panel for the selected one. Each balloon's position is also drawn on the map (`ui::aircraft`),
//! the same way ADS-B aircraft and AIS ships are. A sonde's position is public telemetry (it is a
//! balloon), so it is shown in full. Horus balloons send a payload ID number; the list of their
//! callsigns (Project Horus's `payload_id_list.txt`) is downloaded only when the user asks.

use super::theme;
use crate::app::App;
use crate::platform::{Download, Got, Store};
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const HORUS_IDS_URL: &str = "https://raw.githubusercontent.com/projecthorus/horusdemodlib/master/payload_id_list.txt";
const HORUS_IDS_FILE: &str = "horus_payload_ids.txt";

/// Payload ID to callsign from the list's "id, callsign" lines ('#' starts a comment).
pub(crate) fn horus_ids(text: &str) -> HashMap<u32, String> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let (id, call) = l.split_once(',')?;
            let call = call.trim();
            (!call.is_empty()).then_some((id.trim().parse().ok()?, call.to_string()))
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Sonde {
    /// Latest telemetry per balloon ("model serial", e.g. "DFM-09 621347"), with when it last came
    /// (app time).
    pub(crate) heard: BTreeMap<String, (f64, Value)>,
    /// The balloon whose telemetry panel is open.
    pub(crate) selected: Option<String>,
    /// Horus payload callsigns by ID, once downloaded (or read from the earlier download).
    horus_names: Option<HashMap<u32, String>>,
    horus_read: bool,
    horus_dl: Option<Download>,
}

impl Sonde {
    pub(crate) fn on_event(&mut self, p: Value, now: f64) {
        if p["serial"].as_str().is_some_and(|s| !s.is_empty()) {
            let key = label(&p);
            self.selected.get_or_insert_with(|| key.clone());
            self.heard.insert(key, (now, p));
        }
    }
}

/// A balloon's name and key: its model and serial ("RS41 V3920848"). Bare DFM serials are plain
/// numbers that could clash with another type's.
pub(crate) fn label(p: &Value) -> String {
    let (model, serial) = (p["model"].as_str().unwrap_or(""), p["serial"].as_str().unwrap_or(""));
    format!("{model} {serial}").trim().to_string()
}

impl App {
    pub(crate) fn sonde_body(&mut self, ui: &mut egui::Ui) {
        let mut goto = None;
        self.sonde_rows(ui, &mut goto);
        if goto.is_some() {
            self.rig.dec.map_goto = goto;
        }
    }

    fn sonde_rows(&mut self, ui: &mut egui::Ui, goto: &mut Option<(f64, f64)>) {
        let now = self.now;
        let ago = |t: f64| crate::ui::decoders::clock(now, t);
        if self.rig.dec.sonde.heard.is_empty() {
            ui.label(RichText::new("Listening… a radiosonde sends one frame a second, so it shows up within a few seconds once you are tuned to it. Balloons are usually launched around 00:00 and 12:00 UTC; the demo radio has an RS41 on 405.1 MHz, a DFM-09 on 405.3 and an M10 on 404.5.").color(theme::TEXT_DIM));
            return;
        }
        if ui
            .button("Show on the map")
            .on_hover_text("Open the map with every balloon that sent its position")
            .clicked()
        {
            self.show_map();
        }
        if self.rig.dec.sonde.heard.keys().any(|k| k.starts_with("Horus")) {
            self.horus_names(ui);
        }
        let s = &mut self.rig.dec.sonde;
        // Most recently heard first.
        let mut rows: Vec<(&String, &(f64, Value))> = s.heard.iter().collect();
        rows.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        egui::Grid::new("sondes").striped(true).num_columns(6).spacing([14.0, 4.0]).show(ui, |ui| {
            ui.label("");
            for (h, tip) in [
                ("Sonde", "The sonde type and the serial number printed on it"),
                ("Altitude", "Height from the sonde's GPS: above the WGS84 ellipsoid, or above sea level for some types (newer DFM, iMet, SRS-C50)"),
                ("Temperature", "Air temperature from the sonde's calibrated sensor (appears once the calibration has been received)"),
                ("Position", "Latitude and longitude from the sonde's GPS"),
                ("Last", "Date and time of its last frame"),
            ] {
                ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
            }
            ui.end_row();
            for (serial, (t, p)) in &rows {
                theme::copy_json(ui, p);
                let sel = s.selected.as_deref() == Some(serial.as_str());
                let call = p["model"].as_str().is_some_and(|m| m.starts_with("Horus"))
                    .then(|| p["serial"].as_str()?.parse::<u32>().ok())
                    .flatten()
                    .and_then(|id| s.horus_names.as_ref()?.get(&id));
                let text = match call {
                    Some(c) => format!("{serial} ({c})"),
                    None => (*serial).clone(),
                };
                if ui.selectable_label(sel, RichText::new(text).monospace()).clicked() {
                    s.selected = Some((*serial).clone());
                }
                ui.label(p["alt_m"].as_f64().map_or("–".into(), |a| format!("{a:.0} m")));
                ui.label(p["temperature_c"].as_f64().map_or("–".into(), |c| format!("{c:.1} °C")));
                ui.horizontal(|ui| {
                    let pos = p["lat"].as_f64().zip(p["lon"].as_f64());
                    ui.label(match pos {
                        Some((la, lo)) => RichText::new(format!("{la:.4}, {lo:.4}")).monospace(),
                        _ => RichText::new("no fix").color(theme::TEXT_DIM),
                    });
                    super::decoders::map_button(ui, pos, goto);
                });
                ui.label(RichText::new(ago(*t)).color(theme::TEXT_DIM));
                ui.end_row();
            }
        });
        // Telemetry panel for the selected sonde.
        if let Some((_, p)) = s.selected.as_ref().and_then(|k| s.heard.get(k)) {
            theme::section(ui, "Telemetry");
            let f = |v: &Value, k: &str, unit: &str, dp: usize| {
                v[k].as_f64().map(|x| format!("{x:.*} {unit}", dp)).unwrap_or_else(|| "–".into())
            };
            egui::Grid::new("sonde_telemetry").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                for (label, value) in [
                    ("Temperature", f(p, "temperature_c", "°C", 1)),
                    ("Humidity", f(p, "humidity_pct", "%", 0)),
                    ("Pressure", f(p, "pressure_hpa", "hPa", 1)),
                    ("Altitude", f(p, "alt_m", "m", 0)),
                    ("Ground speed", f(p, "speed_ms", "m/s", 1)),
                    ("Climb rate", f(p, "climb_ms", "m/s", 1)),
                    ("Battery", f(p, "battery_v", "V", 1)),
                    ("Satellites", p["sats"].as_u64().map_or("–".into(), |n| n.to_string())),
                    ("Frame", p["frame"].as_u64().map_or("–".into(), |n| n.to_string())),
                ] {
                    ui.label(RichText::new(label).color(theme::TEXT_DIM));
                    ui.label(RichText::new(value).monospace());
                    ui.end_row();
                }
            });
            ui.label(RichText::new("RS41: humidity and (where fitted) pressure are approximate, since the full factory calibration for those sensors is not public. iMet sondes send calibrated values. DFM (temperature, battery), M10 and M20 (temperature, humidity, M20 pressure where fitted) use the sensors' published curves. An RS92 sends no position (only raw GPS data without the satellite orbits).").small().color(theme::TEXT_DIM));
        }
    }

    /// The Horus callsign list: read the earlier download, or offer to download it.
    fn horus_names(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.rig.dec.sonde;
        // Tests (no audio) never read or write the user's files.
        if !s.horus_read && self.audio_enabled {
            s.horus_read = true;
            s.horus_names = Store::user().read(HORUS_IDS_FILE).map(|t| horus_ids(&t)).filter(|m| !m.is_empty());
        }
        let mut problem = None;
        if let Some(d) = &s.horus_dl {
            match d.check() {
                Got::Done(Ok(bytes)) => {
                    s.horus_dl = None;
                    let text = String::from_utf8_lossy(&bytes);
                    let names = horus_ids(&text);
                    if names.is_empty() {
                        problem = Some("The Horus payload list could not be read.".to_string());
                    } else {
                        problem = Store::user().write(HORUS_IDS_FILE, &text, false).err();
                        s.horus_names = Some(names);
                    }
                }
                Got::Done(Err(e)) => {
                    s.horus_dl = None;
                    problem = Some(format!("Could not download the Horus payload list ({e})."));
                }
                Got::Gone => s.horus_dl = None,
                Got::Waiting => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Downloading the Horus payload list…").small().color(theme::TEXT_DIM));
                    });
                }
            }
        } else if s.horus_names.is_none()
            && ui
                .button("Horus callsigns")
                .on_hover_text("Download Project Horus's list of balloon payload IDs and callsigns (a few kB from GitHub, once; kept in the settings folder). Without it a Horus balloon shows its ID number.")
                .clicked()
        {
            s.horus_dl = Some(crate::platform::download(&self.ctx, HORUS_IDS_URL));
        }
        if let Some(e) = problem {
            self.toast(e, true);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn horus_id_list() {
        let m = super::horus_ids("# ID, callsign\n0, 4FSKTEST\n1,HORUS \nx, nope\n2,\n");
        assert_eq!(m.len(), 2);
        assert_eq!(m[&1], "HORUS");
    }
}
