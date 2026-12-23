//! Spectrum overlays: the chosen band plan as a strip along the bottom of the spectrum
//! (`config/band-plans.json` and the user's own `band-plans.json`), and the user's saved channels
//! with their tags and colours.

use crate::app::App;
use eframe::egui::{self, Color32, FontId, Pos2, Rect};
use sdr_catalog::BandPlan;

/// Height of the band plan strip.
pub(crate) const STRIP_H: f32 = 14.0;

/// Every band plan: the built-in regions and the user's own.
pub(crate) fn plans() -> &'static [BandPlan] {
    static PLANS: std::sync::OnceLock<Vec<BandPlan>> = std::sync::OnceLock::new();
    PLANS.get_or_init(|| sdr_catalog::load_once("band-plans"))
}

/// The colour of a kind of band.
pub(crate) fn kind_colour(kind: &str) -> Color32 {
    match kind {
        "amateur" => Color32::from_rgb(90, 190, 110),
        "broadcast" => Color32::from_rgb(90, 150, 240),
        "aviation" => Color32::from_rgb(240, 160, 60),
        "marine" => Color32::from_rgb(60, 200, 200),
        "military" => Color32::from_rgb(220, 80, 80),
        "satellite" => Color32::from_rgb(170, 110, 230),
        "mobile" => Color32::from_rgb(230, 120, 190),
        _ => Color32::from_rgb(170, 170, 170),
    }
}

impl App {
    /// The band plan chosen in Settings › Display, if any.
    pub(crate) fn band_plan(&self) -> Option<&'static BandPlan> {
        let name = self.prefs.band_plan.as_deref()?;
        plans().iter().find(|p| p.name == name)
    }

    /// The plan's bands in view, coloured by kind and named where the name fits, in `strip`.
    pub(crate) fn band_plan_strip(&self, painter: &egui::Painter, strip: Rect, x_of: &dyn Fn(f64) -> f32) {
        let Some(plan) = self.band_plan() else { return };
        let (c, half) = (self.rig.center_hz, self.rig.view.span / 2.0);
        let (lo, hi) = (c + self.rig.view.center - half, c + self.rig.view.center + half);
        for b in plan.bands_in(lo, hi) {
            let (xa, xb) = (x_of(b.lo_hz - c).max(strip.left()), x_of(b.hi_hz - c).min(strip.right()));
            let r = Rect::from_x_y_ranges(xa..=xb.max(xa + 1.0), strip.y_range());
            let col = kind_colour(&b.kind);
            painter.rect_filled(r, 2.0, col.gamma_multiply(0.4));
            let g = painter.layout_no_wrap(b.name.clone(), FontId::proportional(10.0), Color32::WHITE);
            if g.size().x + 6.0 < r.width() {
                painter.galley(Pos2::new(r.center().x - g.size().x / 2.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
            }
        }
    }

    /// "Band: …" lines for the cursor readout at `hz`.
    pub(crate) fn band_plan_lines(&self, hz: f64) -> Vec<String> {
        let Some(plan) = self.band_plan() else { return Vec::new() };
        plan.bands_in(hz, hz).map(|b| format!("Band: {} ({}, {})", b.name, b.kind, plan.name)).collect()
    }

    /// The user's saved channels in view, with their tags, in their own colours, along `top`.
    pub(crate) fn saved_channel_marks(&mut self, painter: &egui::Painter, top: f32, x: egui::Rangef, x_of: &dyn Fn(f64) -> f32) {
        if self.prefs.hide_saved_channels {
            return;
        }
        if self.channels.all.is_empty() {
            self.reload_channels();
        }
        let c = self.rig.center_hz;
        let here: Vec<_> = self
            .channels
            .all
            .iter()
            .filter(|p| p.saved && p.range.is_none())
            .map(|p| (x_of(p.hz - c), p))
            .filter(|(px, _)| x.contains(*px))
            .map(|(px, p)| (px, p.hz as u64, saved_label(&p.name, &p.tags), saved_colour(p.colour.as_deref())))
            .collect();
        super::spectrum::freq_tags(painter, top, here);
    }
}

/// A saved channel's label: its name, then its tags.
pub(crate) fn saved_label(name: &str, tags: &[String]) -> String {
    if tags.is_empty() { name.to_string() } else { format!("{name} · {}", tags.join(", ")) }
}

/// A saved channel's own colour, else a soft pink so it stands apart from the trace.
pub(crate) fn saved_colour(colour: Option<&str>) -> Color32 {
    colour.and_then(sdr_ch_radio::presets::parse_colour).map_or(Color32::from_rgb(230, 140, 200), |[r, g, b]| Color32::from_rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_channels_show_their_tags_and_colour() {
        assert_eq!(saved_label("Club net", &["club".into(), "Sunday".into()]), "Club net · club, Sunday");
        assert_eq!(saved_label("Tower", &[]), "Tower");
        assert_eq!(saved_colour(Some("#ff8800")), Color32::from_rgb(255, 136, 0));
        assert_eq!(saved_colour(Some("nope")), saved_colour(None));
    }

    #[test]
    fn every_band_kind_has_its_own_colour() {
        let mut seen = std::collections::HashSet::new();
        for b in plans().iter().flat_map(|p| &p.bands) {
            seen.insert((b.kind.clone(), kind_colour(&b.kind).to_array()));
        }
        let kinds: std::collections::HashSet<_> = seen.iter().map(|s| &s.0).collect();
        let colours: std::collections::HashSet<_> = seen.iter().map(|s| s.1).collect();
        assert_eq!((seen.len(), colours.len()), (kinds.len(), kinds.len()), "{seen:?}");
        assert!(kinds.len() >= 8, "{kinds:?}");
    }
}
