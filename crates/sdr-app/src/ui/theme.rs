//! Colours, type scale and spacing. One place to restyle the whole app.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(11, 14, 19);
pub const PANEL: Color32 = Color32::from_rgb(19, 24, 32);
pub const RAISED: Color32 = Color32::from_rgb(28, 35, 47);
pub const HOVER: Color32 = Color32::from_rgb(38, 47, 62);
pub const BORDER: Color32 = Color32::from_rgb(44, 54, 70);
pub const TEXT: Color32 = Color32::from_rgb(222, 229, 238);
pub const TEXT_DIM: Color32 = Color32::from_rgb(138, 150, 168);
/// Faint text still meets ~4.5:1 contrast on BG.
pub const TEXT_FAINT: Color32 = Color32::from_rgb(110, 124, 144);
pub const ACCENT: Color32 = Color32::from_rgb(64, 186, 255);
pub const GOOD: Color32 = Color32::from_rgb(52, 199, 120);
pub const WARN: Color32 = Color32::from_rgb(255, 196, 61);
pub const BAD: Color32 = Color32::from_rgb(255, 92, 92);

/// One colour per VFO, cycled.
/// The first is the accent blue: red is kept for Stop and errors.
pub const VFO_COLORS: [Color32; 6] = [
    Color32::from_rgb(80, 200, 255),
    Color32::from_rgb(255, 120, 110),
    Color32::from_rgb(120, 220, 120),
    Color32::from_rgb(255, 190, 70),
    Color32::from_rgb(200, 140, 255),
    Color32::from_rgb(255, 130, 200),
];

pub fn apply(ctx: &egui::Context) {
    // Square corners everywhere (house style).
    let r = CornerRadius::ZERO;
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(7, 9, 13);
    v.faint_bg_color = RAISED;
    v.override_text_color = Some(TEXT);
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    v.selection.bg_fill = ACCENT.linear_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    for (w, fill) in [
        (&mut v.widgets.noninteractive, PANEL),
        (&mut v.widgets.inactive, RAISED),
        (&mut v.widgets.hovered, HOVER),
        (&mut v.widgets.active, HOVER),
        (&mut v.widgets.open, HOVER),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.linear_multiply(0.6));
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(v);

    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.slider_width = 150.0;
        // Selectable text swallows clicks on cards and rows; text that people copy has a Copy button.
        s.interaction.selectable_labels = false;
        s.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(18.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();
    });
}

/// Section title used in the side panel.
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(title.to_uppercase())
            .size(11.0)
            .color(TEXT_DIM)
            .strong(),
    );
    ui.add_space(2.0);
}

/// A section set off by a rule, with a line saying what it is for.
pub fn section_help(ui: &mut egui::Ui, title: &str, help: &str) {
    ui.add_space(6.0);
    ui.separator();
    section(ui, title);
    ui.add(egui::Label::new(egui::RichText::new(help).small().color(TEXT_DIM)).wrap());
    ui.add_space(4.0);
}

/// A quiet copy button (two pages, one over the other) that copies `v` as pretty JSON.
/// For long lists: true when a row `h` high at the cursor is out of view. The row then only takes
/// its space (the scroll bar stays right) and nothing is formatted or laid out; in a `Grid`, end
/// the row after it.
pub fn off_screen(ui: &mut egui::Ui, h: f32) -> bool {
    let (top, clip) = (ui.cursor().top(), ui.clip_rect());
    let off = top > clip.bottom() || top + h < clip.top();
    if off {
        ui.allocate_space(egui::vec2(0.0, h));
    }
    off
}

pub fn copy_json(ui: &mut egui::Ui, v: &serde_json::Value) {
    copy_json_with(ui, || v.clone());
}

/// [`copy_json`] for data that costs something to put together: built only on a click.
pub fn copy_json_with(ui: &mut egui::Ui, v: impl FnOnce() -> serde_json::Value) {
    let size = egui::Vec2::splat(ui.spacing().interact_size.y);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    let r = named(r.on_hover_text("Copy all of this device's data (JSON)"), "Copy JSON");
    let now = ui.input(|i| i.time);
    if r.clicked() {
        ui.ctx().copy_text(serde_json::to_string_pretty(&v()).unwrap_or_default());
        ui.ctx().data_mut(|d| d.insert_temp(r.id, now));
    }
    // For a moment after a click: a green tick and "Copied" instead of the pages.
    let since = ui.ctx().data(|d| d.get_temp::<f64>(r.id)).map(|t| now - t);
    let copied = since.is_some_and(|s| s < 1.5);
    if copied {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), r.id.with("copied"), egui::PopupAnchor::Pointer)
            .gap(12.0)
            .show(|ui| ui.label(egui::RichText::new("Copied").color(GOOD)));
    }
    if ui.is_rect_visible(rect) {
        if r.hovered() {
            ui.painter().rect_filled(rect, 3.0, HOVER);
        }
        let c = rect.center();
        if copied {
            let tick = [c + egui::vec2(-4.5, 0.0), c + egui::vec2(-1.5, 3.5), c + egui::vec2(4.5, -3.5)];
            ui.painter().add(egui::Shape::line(tick.to_vec(), egui::Stroke::new(1.8, GOOD)));
        } else {
            let col = if r.hovered() { TEXT } else { TEXT_DIM };
            let stroke = egui::Stroke::new(1.3, col);
            let page = egui::Vec2::new(7.0, 9.0);
            // Back page up and to the right, front page down and to the left over it.
            let back = egui::Rect::from_center_size(c + egui::vec2(1.5, -1.5), page);
            let front = egui::Rect::from_center_size(c + egui::vec2(-1.5, 1.5), page);
            ui.painter().rect_stroke(back, 1.5, stroke, egui::StrokeKind::Middle);
            ui.painter().rect_filled(front, 1.5, if r.hovered() { HOVER } else { PANEL });
            ui.painter().rect_stroke(front, 1.5, stroke, egui::StrokeKind::Middle);
        }
    }
}

/// A rounded card frame.
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(RAISED)
        .inner_margin(12)
        .stroke(Stroke::new(1.0, BORDER))
}

/// Waterfall colour scale: deep blue → cyan → yellow → red.
pub fn colormap(t: f32) -> Color32 {
    gradient(
        &[
            (0.0, [0.02, 0.03, 0.08]),
            (0.25, [0.05, 0.15, 0.45]),
            (0.5, [0.0, 0.55, 0.85]),
            (0.7, [0.3, 0.9, 0.7]),
            (0.85, [1.0, 0.85, 0.2]),
            (1.0, [1.0, 0.25, 0.1]),
        ],
        t,
    )
}

/// Colour at `t` between `stops` (position 0 to 1, RGB 0 to 1), in increasing position.
pub fn gradient(stops: &[(f32, [f32; 3])], t: f32) -> Color32 {
    let i = stops.iter().position(|s| s.0 >= t).unwrap_or(stops.len() - 1).max(1);
    let (a, b) = (stops[i - 1], stops[i]);
    let f = ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
    let c = |k: usize| ((a.1[k] + (b.1[k] - a.1[k]) * f) * 255.0) as u8;
    Color32::from_rgb(c(0), c(1), c(2))
}

/// Gives an icon-only control a name for screen readers.
pub fn named(r: egui::Response, name: &str) -> egui::Response {
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r
}

/// A frame that is one big button: click anywhere on it. Outlined and a pointer cursor on hover.
pub fn clickable(
    ui: &mut egui::Ui,
    frame: egui::Frame,
    enabled: bool,
    name: &str,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    // The sense sits on the scope (registered before the contents), so the whole area takes the click.
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let r = ui
        .scope_builder(egui::UiBuilder::new().sense(sense), |ui| {
            frame.show(ui, |ui| add(ui))
        })
        .response;
    if enabled && r.hovered() {
        ui.painter().rect_stroke(
            r.rect,
            0.0,
            Stroke::new(1.5, ACCENT),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    r
}

/// A search field: a magnifying glass, the text and ✖ to clear it (Esc clears too). Fills the
/// width it is given.
pub fn search_field(ui: &mut egui::Ui, text: &mut String, hint: &str, name: &str) -> egui::Response {
    let id = ui.make_persistent_id(name);
    let focused = ui.memory(|m| m.has_focus(id));
    let (h, pad) = (32.0, 10.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
    let p = ui.painter();
    p.rect(rect, 6.0, BG, egui::Stroke::new(1.0, if focused { ACCENT } else { HOVER }), egui::StrokeKind::Inside);
    // The magnifying glass, drawn so it sits on the text's centre line.
    let c = egui::pos2(rect.left() + pad + 6.0, rect.center().y - 1.5);
    let ink = egui::Stroke::new(1.6, if focused { ACCENT } else { TEXT_DIM });
    p.circle_stroke(c, 5.0, ink);
    p.line_segment([c + egui::vec2(3.6, 3.6), c + egui::vec2(7.5, 7.5)], ink);
    let clear_w = if text.is_empty() { 0.0 } else { 26.0 };
    let text_rect = egui::Rect::from_min_max(egui::pos2(rect.left() + pad + 20.0, rect.top()), egui::pos2(rect.right() - pad - clear_w, rect.bottom()));
    let r = named(
        ui.put(
            text_rect,
            egui::TextEdit::singleline(text).id(id).hint_text(hint).frame(egui::Frame::NONE).margin(egui::Margin::ZERO).align(egui::Align2::LEFT_CENTER),
        ),
        name,
    );
    if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        text.clear();
    }
    if !text.is_empty() {
        let b = egui::Rect::from_center_size(egui::pos2(rect.right() - pad - 9.0, rect.center().y), egui::vec2(22.0, 22.0));
        if named(ui.put(b, egui::Button::new(egui::RichText::new("✖").small()).frame(false)).on_hover_text("Clear the search"), "Clear search").clicked() {
            text.clear();
            r.request_focus();
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    #[test]
    fn rows_out_of_view_are_only_space() {
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                egui::Grid::new("rows").show(ui, |ui| {
                    let h = ui.text_style_height(&egui::TextStyle::Body);
                    for i in 0..1000 {
                        if super::off_screen(ui, h) {
                            ui.end_row();
                            continue;
                        }
                        ui.label(format!("row {i}"));
                        ui.end_row();
                    }
                });
            });
        });
        h.run();
        assert!(h.query_by_label("row 0").is_some(), "the rows in view are drawn");
        assert!(h.query_by_label("row 999").is_none(), "the rest are not");
    }
}
