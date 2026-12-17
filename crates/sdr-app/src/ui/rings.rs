//! The round strength view ("rings"): one dot per signal, the stronger the nearer the centre,
//! its angle its frequency (clockwise from 12 o'clock). Hover for a dot's label; click to pick it.

use super::theme;
use eframe::egui::{self, Color32, Pos2, Vec2};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DotState {
    Normal,
    Unknown,
    Flagged,
}

pub(crate) struct Dot {
    pub hz: f64,
    pub above_db: f32,
    pub state: DotState,
    pub rising: bool,
    pub label: String,
}

/// Draws `dots` across `lo_hz`–`hi_hz` (log scale spreads bands decades apart); the clicked dot.
pub(crate) fn rings(ui: &mut egui::Ui, dots: &[Dot], lo_hz: f64, hi_hz: f64, log_scale: bool) -> Option<usize> {
    let side = ui.available_width().min(420.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Signal rings"));
    let (c, r) = (rect.center(), side / 2.0 - 26.0);
    let frac = |hz: f64| {
        let f = if log_scale { (hz.max(1.0) / lo_hz).ln() / (hi_hz / lo_hz).ln() } else { (hz - lo_hz) / (hi_hz - lo_hz) };
        f.clamp(0.0, 1.0) as f32
    };
    let at = |f: f32, radius: f32| {
        let a = f * std::f32::consts::TAU;
        c + radius * Vec2::new(a.sin(), -a.cos())
    };
    let p = ui.painter();
    let font = egui::FontId::proportional(10.0);
    let faint = egui::Stroke::new(1.0, theme::BORDER);
    for db in [0.0, 15.0, 30.0, 45.0] {
        let radius = (1.0 - db / 60.0) * r;
        p.circle_stroke(c, radius, faint);
        let text = if db == 45.0 { "45+ dB".into() } else { format!("{db:.0} dB") };
        p.text(c + Vec2::new(3.0, 1.0 - radius), egui::Align2::LEFT_TOP, text, font.clone(), theme::TEXT_FAINT);
    }
    for k in 0..6 {
        let f = k as f32 / 6.0;
        let hz = if log_scale { lo_hz * (hi_hz / lo_hz).powf(f as f64) } else { lo_hz + f as f64 * (hi_hz - lo_hz) };
        p.line_segment([at(f, 0.2 * r), at(f, r + 4.0)], faint);
        let decimals = if hi_hz - lo_hz < 10e6 { 2 } else { 0 };
        p.text(at(f, r + 14.0), egui::Align2::CENTER_CENTER, format!("{:.decimals$} MHz", hz / 1e6), font.clone(), theme::TEXT_DIM);
    }
    let t = ui.input(|i| i.time) as f32;
    let mut clicked = None;
    for (i, d) in dots.iter().enumerate() {
        let pos: Pos2 = at(frac(d.hz), (1.0 - (d.above_db / 60.0).clamp(0.0, 1.0)) * r);
        let col: Color32 = match d.state {
            DotState::Normal => theme::GOOD,
            DotState::Unknown => theme::TEXT_DIM,
            DotState::Flagged if d.above_db >= 30.0 => theme::BAD,
            DotState::Flagged => theme::WARN,
        };
        let size = if d.rising { 5.0 + 2.0 * (t * 6.0).sin() } else { 5.0 };
        // One clickable widget per dot: hover text, and a click a screen reader (or a test) can make.
        let hit = ui.interact(egui::Rect::from_center_size(pos, Vec2::splat(14.0)), resp.id.with(i), egui::Sense::click());
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &d.label));
        let p = ui.painter();
        p.circle_filled(pos, size, col);
        if hit.hovered() {
            p.circle_stroke(pos, size + 3.0, egui::Stroke::new(1.5, theme::ACCENT));
        }
        if d.rising {
            p.text(pos + Vec2::new(7.0, -7.0), egui::Align2::LEFT_BOTTOM, "⬆", font.clone(), col);
        }
        if hit.clicked() {
            clicked = Some(i);
        }
        hit.on_hover_text(&d.label);
    }
    if dots.iter().any(|d| d.rising) {
        ui.ctx().request_repaint();
    }
    clicked
}
