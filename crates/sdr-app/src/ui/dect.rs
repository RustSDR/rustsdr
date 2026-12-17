//! The DECT card's decoded view: base stations and which carriers and slots are busy. Base
//! identities never reach the app, only the plugin's per-session hash. Voice, numbers and
//! handset identities are not decoded at all.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::BTreeMap;

const PRIVACY: &str = "Receive only, metadata only: no voice, no numbers, no handset identities, nothing decrypted. Base IDs are codes that change every session.";

#[derive(Default)]
pub(crate) struct Dect {
    /// Latest `dect_base` per base hash, with when it came.
    pub(crate) bases: BTreeMap<String, (f64, Value)>,
    /// Latest `dect_occupancy` per carrier number (99: carrier not known).
    pub(crate) carriers: BTreeMap<u64, (f64, Value)>,
}

impl Dect {
    pub(crate) fn on_event(&mut self, kind: &str, p: Value, now: f64) {
        if kind == "dect_base" {
            let id = p["id_hash"].as_str().unwrap_or("?").to_string();
            self.bases.insert(id, (now, p));
        } else {
            self.carriers.insert(p["carrier"].as_u64().unwrap_or(99), (now, p));
        }
    }
}

/// Slots as two half frames, base → handset then handset → base: "··#········· ··#·········".
fn slot_map(busy: &Value) -> String {
    let c = |k: usize| if busy[k] == true { '#' } else { '·' };
    (0..12).map(c).chain([' ']).chain((12..24).map(c)).collect()
}

impl App {
    pub(crate) fn dect_body(&mut self, ui: &mut egui::Ui) {
        let now = self.now;
        let ago = |t: f64| format!("{:.0} s", (now - t).max(0.0));
        let d = &self.rig.dec.dect;
        ui.label(RichText::new(PRIVACY).small().color(theme::TEXT_DIM));
        if d.bases.is_empty() {
            ui.label(RichText::new("Listening… bases send their beacon every 10 ms, so they show up within a few seconds on their carrier. Needs a HackRF: the RTL-SDR does not reach 1.88 GHz.").color(theme::TEXT_DIM));
        }
        let mut rows: Vec<&(f64, Value)> = d.bases.values().collect();
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("dect_bases").striped(true).num_columns(8).spacing([12.0, 4.0]).show(ui, |ui| {
                ui.label("");
                for (h, tip) in [
                    ("Base", "A code for the base station, new every session (its identity is never shown); hover for its access-rights class"),
                    ("GAP", "Whether it announces GAP, the standard that lets any make of handset work with it; hover for everything it announces"),
                    ("Carrier · slots", "Carrier (0–9) and time slots (0–23) it uses; slots 12–23 are the handsets' replies"),
                    ("Handsets", "Handsets in a call right now (idle handsets do not transmit)"),
                    ("Encryption", "Whether a call was seen switching encryption on. Calls already running when listening began show as unknown"),
                    ("Signal", "Burst power in dB below full scale (not calibrated)"),
                    ("Last", "Time since it was last reported"),
                ] {
                    ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                }
                ui.end_row();
                for (t, p) in rows {
                    theme::copy_json(ui, p);
                    ui.label(RichText::new(format!("base {}", p["id_hash"].as_str().unwrap_or("?"))).monospace())
                        .on_hover_text(format!("Access rights class {}", p["class"].as_str().unwrap_or("?")));
                    let caps: Vec<&str> = p["capabilities"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    let gap = match p["gap"].as_bool() {
                        Some(true) => "yes",
                        Some(false) => "no",
                        None => "…",
                    };
                    ui.label(gap).on_hover_text(if caps.is_empty() { "Not announced yet (every 1–3 s)".to_string() } else { caps.join("\n") });
                    let slots: Vec<String> = p["slots"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|s| format!("{}/{}", s["carrier"].as_u64().map_or("?".into(), |c| c.to_string()), s["slot"].as_u64().unwrap_or(0)))
                        .collect();
                    ui.label(RichText::new(slots.join(" ")).monospace());
                    ui.label(p["handsets"].as_u64().unwrap_or(0).to_string());
                    if p["encrypted"] == true {
                        ui.label(RichText::new("on").color(theme::GOOD));
                    } else if p["cipher"] == false {
                        ui.label(RichText::new("not supported").color(theme::WARN));
                    } else {
                        ui.label(RichText::new("–").color(theme::TEXT_DIM));
                    }
                    ui.label(p["rssi_db"].as_f64().map_or("–".into(), |r| format!("{r:.0} dB")));
                    ui.label(RichText::new(ago(*t)).color(theme::TEXT_DIM));
                    ui.end_row();
                }
            });
            if !d.carriers.is_empty() {
                theme::section(ui, "Carriers and slots");
                ui.label(RichText::new("# busy, · free. Left: slots 0–11 (base to handset), right: 12–23 (handset to base). The whole-band setting visits each carrier for 1 s in turn.").small().color(theme::TEXT_DIM));
                egui::Grid::new("dect_slots").num_columns(4).spacing([12.0, 2.0]).show(ui, |ui| {
                    for (c, (t, p)) in &d.carriers {
                        let name = p["freq_hz"].as_f64().map_or("this carrier".into(), |f| format!("{c} · {:.3} MHz", f / 1e6));
                        ui.label(RichText::new(name).monospace());
                        ui.label(RichText::new(slot_map(&p["busy"])).monospace());
                        ui.label(p["rssi_db"].as_f64().map_or("–".into(), |r| format!("{r:.0} dB")));
                        ui.label(RichText::new(ago(*t)).color(theme::TEXT_DIM));
                        ui.end_row();
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn slot_map_halves() {
        let mut busy = vec![false; 24];
        (busy[2], busy[14]) = (true, true);
        assert_eq!(slot_map(&json!(busy)), "··#········· ··#·········");
    }
}
