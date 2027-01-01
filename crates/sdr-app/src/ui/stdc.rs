//! The Inmarsat STD-C EGC card's decoded view: the SafetyNET / FleetNET broadcasts heard (a message
//! list) and a C/N0 + lock indicator. EGC broadcasts are maritime-safety and commercial group
//! messages addressed to areas and groups, never to one vessel — only broadcast content is shown.
//!
//! Areas are listed by NAVAREA number, or for circle and rectangle broadcasts by position, which
//! also goes on the map. The rectangle extent's unit is not checked on air yet (spec §5.2), so it
//! is shown as a bare number.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText};
use serde_json::Value;
use std::collections::VecDeque;

/// Kept EGC broadcasts (newest first) and the latest receiver status.
#[derive(Default)]
pub(crate) struct Stdc {
    pub(crate) messages: VecDeque<(f64, Value)>,
    pub(crate) status: Value,
    pub(crate) selected: Option<usize>,
}

const MAX_MESSAGES: usize = 500;

impl Stdc {
    pub(crate) fn on_event(&mut self, p: Value, now: f64) {
        match p["type"].as_str() {
            Some("status") => self.status = p,
            Some("message") => {
                // A decoded frame means frame sync; reflect its quality in the indicator.
                for k in ["state", "cn0_dbhz"] {
                    if !p[k].is_null() {
                        self.status[k] = p[k].clone();
                    }
                }
                self.selected.get_or_insert(0);
                self.messages.push_front((now, p));
                self.messages.truncate(MAX_MESSAGES);
            }
            _ => {}
        }
    }
}

fn priority_color(n: u64) -> Option<Color32> {
    match n {
        3 => Some(Color32::from_rgb(240, 90, 90)),   // Distress
        2 => Some(Color32::from_rgb(240, 160, 70)),  // Urgency
        _ => None,
    }
}

impl App {
    pub(crate) fn stdc_body(&mut self, ui: &mut egui::Ui) {
        let now = self.now;
        let ago = |t: f64| crate::ui::decoders::clock(now, t);

        // Lock + C/N0 indicator.
        let mut open_pointing = false;
        let st = &self.rig.dec.stdc.status;
        let (state, label) = match st["state"].as_str() {
            Some("frame") => (2, "Frame sync"),
            Some("carrier") => (1, "Carrier lock"),
            _ => (0, "Searching"),
        };
        let dot = [Color32::GRAY, Color32::from_rgb(230, 200, 60), Color32::from_rgb(90, 210, 120)][state];
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).strong().color(dot));
            if let Some(c) = st["cn0_dbhz"].as_f64().filter(|v| *v > 0.0) {
                ui.label(RichText::new(format!("· C/N0 {c:.0} dBHz")).color(theme::TEXT_DIM));
            }
            if let Some(b) = st["ber"].as_f64() {
                ui.label(RichText::new(format!("· BER {:.1}%", b * 100.0)).color(theme::TEXT_DIM));
            }
            if let Some(h) = st["uw_hamming"].as_u64() {
                ui.label(RichText::new(format!("· UW {h}/128")).color(theme::TEXT_DIM));
            }
            if let Some(f) = st["frames_min"].as_f64().filter(|v| *v > 0.0) {
                ui.label(RichText::new(format!("· {f:.1} frames/min")).color(theme::TEXT_DIM));
            }
            if ui.small_button("🎯 Pointing aid").on_hover_text("The level with peak hold and a tone, ±25 kHz around the carrier, and where each Inmarsat-C satellite is from your location").clicked() {
                open_pointing = true;
            }
        });
        if open_pointing {
            self.open_pointing();
        }
        ui.separator();

        if self.rig.dec.stdc.messages.is_empty() {
            super::decoders::waiting(ui, "Listening for EGC broadcasts (SafetyNET and FleetNET). STD-C is a weak L-band signal; one TDM frame is 8.64 s, so the first broadcast can take a few frames to lock. The demo radio carries one on 1537.70 MHz.");
            return;
        }

        // Distress/Urgency pinned to the top, then newest first.
        let mut rows: Vec<(usize, &(f64, Value))> =
            self.rig.dec.stdc.messages.iter().enumerate().collect();
        rows.sort_by(|a, b| {
            let pa = a.1.1["priority_num"].as_u64().unwrap_or(0);
            let pb = b.1.1["priority_num"].as_u64().unwrap_or(0);
            pb.cmp(&pa).then(b.1.0.total_cmp(&a.1.0))
        });

        let sel = self.rig.dec.stdc.selected;
        let mut clicked = None;
        egui::Grid::new("stdc_msgs").striped(true).num_columns(5).spacing([12.0, 4.0]).show(ui, |ui| {
            for (h, tip) in [
                ("Time", "When the broadcast was received"),
                ("Type", "SafetyNET / FleetNET service and priority"),
                ("Area", "NAVAREA / area the broadcast is addressed to"),
                ("Source", "Originating NCS ocean region (from channel context)"),
                ("Message", "The broadcast text (IA5)"),
            ] {
                ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
            }
            ui.end_row();
            for (i, (t, p)) in rows {
                let pnum = p["priority_num"].as_u64().unwrap_or(0);
                let pcol = priority_color(pnum);
                let is_sel = sel == Some(i);
                let mut ty = RichText::new(format!(
                    "{} · {}",
                    p["category"].as_str().unwrap_or("?"),
                    p["priority"].as_str().unwrap_or("")
                ));
                if let Some(c) = pcol {
                    ty = ty.color(c).strong();
                }
                if ui.selectable_label(is_sel, RichText::new(ago(*t)).monospace()).clicked() {
                    clicked = Some(i);
                }
                ui.label(ty);
                ui.label(match (p["navarea"].as_u64(), area_text(p)) {
                    (Some(n), _) => RichText::new(format!("NAVAREA {n}")).monospace(),
                    (None, Some(a)) => RichText::new(a).monospace(),
                    (None, None) => RichText::new(p["address_hex"].as_str().unwrap_or("–")).monospace().color(theme::TEXT_DIM),
                });
                ui.label(RichText::new(p["les"].as_str().unwrap_or("NCS")).color(theme::TEXT_DIM));
                let text = p["text"].as_str().unwrap_or("");
                let mut one = text.lines().next().unwrap_or("").to_string();
                if p["truncated"].as_bool().unwrap_or(false) {
                    one.push_str(" (incomplete)");
                }
                ui.label(RichText::new(one).monospace());
                ui.end_row();
            }
        });
        if clicked.is_some() {
            self.rig.dec.stdc.selected = clicked;
        }

        // Full text of the selected broadcast.
        if let Some(i) = self.rig.dec.stdc.selected
            && let Some((_, p)) = self.rig.dec.stdc.messages.get(i)
            && theme::fold(ui, "Broadcast", "The full text of the broadcast picked above")
        {
            egui::Grid::new("stdc_detail").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                for (k, v) in [
                    ("Service", p["service"].as_str().unwrap_or("").to_string()),
                    ("Priority", p["priority"].as_str().unwrap_or("").to_string()),
                    ("Message id", p["message_id"].as_u64().map_or("–".into(), |n| n.to_string())),
                    ("Address", p["address_hex"].as_str().unwrap_or("–").to_string()),
                    ("Area", area_text(p).unwrap_or_else(|| "–".into())),
                ] {
                    ui.label(RichText::new(k).color(theme::TEXT_DIM));
                    ui.label(RichText::new(v).monospace());
                    ui.end_row();
                }
            });
            let text = p["text"].as_str().unwrap_or("");
            ui.add(egui::Label::new(RichText::new(text).monospace()).wrap());
            if p["binary"].as_bool().unwrap_or(false) {
                ui.label(RichText::new("Binary payload shown as hex.").small().color(theme::TEXT_DIM));
            }
        }
    }
}
/// A circle or rectangle area as text: "56N 34W, 35 nm" or "60N 10W, 30 × 25 north × east".
pub(crate) fn area_text(p: &Value) -> Option<String> {
    let a = &p["area"];
    let (la, lo) = (a["lat"].as_f64()?, a["lon"].as_f64()?);
    let at = format!("{:.0}{} {:.0}{}", la.abs(), if la < 0.0 { 'S' } else { 'N' }, lo.abs(), if lo < 0.0 { 'W' } else { 'E' });
    Some(match (a["radius_nm"].as_u64(), a["extent"][0].as_u64(), a["extent"][1].as_u64()) {
        (Some(r), _, _) => format!("{at}, {r} nm"),
        // The unit (degrees or nautical miles) is not checked on air yet.
        (None, Some(n), Some(e)) => format!("{at}, {n} × {e} north × east"),
        _ => at,
    })
}


#[cfg(test)]
mod area_tests {
    #[test]
    fn area_text() {
        let p = serde_json::json!({ "area": { "lat": 56.0, "lon": -34.0, "radius_nm": 35 } });
        assert_eq!(super::area_text(&p).as_deref(), Some("56N 34W, 35 nm"));
        let p = serde_json::json!({ "area": { "lat": -33.0, "lon": 151.0, "extent": [2, 3] } });
        assert_eq!(super::area_text(&p).as_deref(), Some("33S 151E, 2 × 3 north × east"));
        assert_eq!(super::area_text(&serde_json::json!({ "navarea": 1 })), None);
    }
}
