//! Colours, type scale and spacing. One place to restyle the whole app.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

/// A colour of the current theme: `theme::TEXT` and the rest read the palette of the theme that is
/// on (`set_theme`), so every view follows a theme switch. Use it where a `Color32` goes (`*TEXT`
/// or `.into()` where a plain `Color32` is wanted).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Colour(usize);

impl std::ops::Deref for Colour {
    type Target = Color32;
    fn deref(&self) -> &Color32 {
        &PALETTES[THEME.with(std::cell::Cell::get) as usize][self.0]
    }
}

impl From<Colour> for Color32 {
    fn from(c: Colour) -> Self {
        *c
    }
}

pub const BG: Colour = Colour(0);
pub const PANEL: Colour = Colour(1);
pub const RAISED: Colour = Colour(2);
pub const HOVER: Colour = Colour(3);
pub const BORDER: Colour = Colour(4);
pub const TEXT: Colour = Colour(5);
pub const TEXT_DIM: Colour = Colour(6);
/// Faint text still meets ~4.5:1 contrast on BG.
pub const TEXT_FAINT: Colour = Colour(7);
pub const ACCENT: Colour = Colour(8);
pub const GOOD: Colour = Colour(9);
pub const WARN: Colour = Colour(10);
pub const BAD: Colour = Colour(11);
/// Text fields and other sunken areas.
pub const FIELD: Colour = Colour(12);
/// Behind the error banners.
pub const ERROR_BG: Colour = Colour(13);
/// Behind text drawn over the spectrum (the cursor readout).
pub const SHADE: Colour = Colour(14);
/// Behind section headings: a bar set off from the panel and from buttons.
pub const HEADING: Colour = Colour(15);

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// One row per [`Theme`], in the order of the colour constants above.
const PALETTES: [[Color32; 16]; 3] = [
    // Dark.
    [
        rgb(11, 14, 19), rgb(19, 24, 32), rgb(28, 35, 47), rgb(38, 47, 62), rgb(44, 54, 70),
        rgb(222, 229, 238), rgb(138, 150, 168), rgb(110, 124, 144),
        rgb(64, 186, 255), rgb(52, 199, 120), rgb(255, 196, 61), rgb(255, 92, 92),
        rgb(7, 9, 13), rgb(58, 24, 28), Color32::from_black_alpha(200),
        rgb(27, 42, 62),
    ],
    // Light.
    [
        rgb(246, 247, 249), rgb(233, 236, 240), rgb(255, 255, 255), rgb(219, 225, 233), rgb(192, 200, 212),
        rgb(22, 27, 34), rgb(74, 84, 99), rgb(96, 106, 121),
        rgb(0, 104, 180), rgb(18, 128, 66), rgb(160, 100, 0), rgb(198, 36, 36),
        rgb(255, 255, 255), rgb(252, 224, 224), Color32::from_rgba_premultiplied(235, 235, 235, 235),
        rgb(214, 226, 241),
    ],
    // Night: dim reds only, so the eyes stay used to the dark.
    [
        rgb(8, 0, 0), rgb(16, 2, 2), rgb(26, 4, 4), rgb(40, 8, 8), rgb(62, 12, 12),
        rgb(255, 120, 100), rgb(236, 84, 72), rgb(215, 70, 60),
        rgb(255, 64, 44), rgb(220, 140, 60), rgb(255, 172, 64), rgb(255, 40, 40),
        rgb(4, 0, 0), rgb(60, 6, 6), Color32::from_black_alpha(210),
        rgb(36, 7, 7),
    ],
];

/// The look of the whole app (Settings › Window).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, serde::Serialize, serde::Deserialize)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Night,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::Dark, Theme::Light, Theme::Night];

    pub fn name(self) -> &'static str {
        match self {
            Theme::Dark => "Dark",
            Theme::Light => "Light",
            Theme::Night => "Night (red)",
        }
    }
}

thread_local! {
    // Per thread: tests draw in parallel threads, each with its own theme; the app draws on one.
    static THEME: std::cell::Cell<Theme> = const { std::cell::Cell::new(Theme::Dark) };
    static VFO: std::cell::Cell<[Color32; 6]> = const { std::cell::Cell::new(VFO_COLORS) };
    static ADVANCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Advanced mode (the rail's Simple | Advanced): every setting in view. Set once per frame.
pub fn set_advanced(on: bool) {
    ADVANCED.with(|c| c.set(on));
}

pub fn advanced() -> bool {
    ADVANCED.with(std::cell::Cell::get)
}

/// Settings used now and then, under a "More …" line: closed in Simple mode until opened, always
/// open in Advanced mode. `what` names them ("filter settings").
pub fn more(ui: &mut egui::Ui, what: &str, body: impl FnOnce(&mut egui::Ui)) {
    if advanced() {
        body(ui);
        return;
    }
    egui::CollapsingHeader::new(egui::RichText::new(format!("More {what}")).small().color(TEXT_DIM))
        .id_salt(("more", what))
        .default_open(false)
        .show(ui, body);
}

/// Switches the theme and restyles every widget.
pub fn set_theme(ctx: &egui::Context, t: Theme) {
    THEME.with(|c| c.set(t));
    apply(ctx);
}

pub fn current_theme() -> Theme {
    THEME.with(std::cell::Cell::get)
}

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

/// The colour of receiver `i` (cycled): [`VFO_COLORS`] unless the user changed them.
pub fn vfo_color(i: usize) -> Color32 {
    VFO.with(|v| v.get()[i % VFO_COLORS.len()])
}

pub fn set_vfo_colors(c: [Color32; 6]) {
    VFO.with(|v| v.set(c));
}

pub fn apply(ctx: &egui::Context) {
    // Square corners everywhere (house style).
    let r = CornerRadius::ZERO;
    let mut v = if current_theme() == Theme::Light { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.panel_fill = *PANEL;
    v.window_fill = *PANEL;
    v.extreme_bg_color = *FIELD;
    v.faint_bg_color = *RAISED;
    v.override_text_color = Some(*TEXT);
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    v.selection.bg_fill = ACCENT.linear_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = *ACCENT;
    v.warn_fg_color = *WARN;
    v.error_fg_color = *BAD;
    for (w, fill) in [
        (&mut v.widgets.noninteractive, PANEL),
        (&mut v.widgets.inactive, RAISED),
        (&mut v.widgets.hovered, HOVER),
        (&mut v.widgets.active, HOVER),
        (&mut v.widgets.open, HOVER),
    ] {
        w.bg_fill = *fill;
        w.weak_bg_fill = *fill;
        w.corner_radius = r;
        w.fg_stroke.color = *TEXT;
    }
    v.widgets.noninteractive.fg_stroke.color = *TEXT_DIM;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.linear_multiply(0.6));
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    // Both slots: egui picks one by the system's dark/light setting.
    ctx.set_visuals_of(egui::Theme::Dark, v.clone());
    ctx.set_visuals_of(egui::Theme::Light, v);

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

/// A section heading: a full-width bar in the heading colour. Use [`fold`] where the section's
/// content can sit in an `if`, so the bar folds it.
pub fn section(ui: &mut egui::Ui, title: &str) {
    heading_bar(ui, title, "", None);
}

/// A section heading whose purpose shows on hover (the bar's ℹ).
pub fn section_help(ui: &mut egui::Ui, title: &str, help: &str) {
    heading_bar(ui, title, help, None);
}

/// A section heading that folds its section: click the bar to close or open it (open at first,
/// remembered). True while open: `if theme::fold(ui, "Squelch", "…") { … }`. `help` may be empty.
pub fn fold(ui: &mut egui::Ui, title: &str, help: &str) -> bool {
    let id = ui.make_persistent_id(("fold", title));
    let open = ui.data_mut(|d| *d.get_persisted_mut_or(id, true));
    if heading_bar(ui, title, help, Some(open)).clicked() {
        ui.data_mut(|d| d.insert_persisted(id, !open));
        return !open;
    }
    open
}

fn heading_bar(ui: &mut egui::Ui, title: &str, help: &str, open: Option<bool>) -> egui::Response {
    ui.add_space(6.0);
    let upper = title.to_uppercase();
    let sense = if open.is_some() { egui::Sense::click() } else { egui::Sense::hover() };
    // In a row (a heading beside its buttons) the bar only spans its text, so the buttons stay in view.
    let w = if ui.layout().main_dir().is_horizontal() {
        ui.painter().layout_no_wrap(upper.clone(), egui::FontId::proportional(12.0), *TEXT).size().x + if help.is_empty() { 22.0 } else { 40.0 } + if open.is_some() { 15.0 } else { 0.0 }
    } else {
        ui.available_width()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 22.0), sense);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if open.is_some() && resp.hovered() { *HOVER } else { *HEADING };
        p.rect_filled(rect, 3.0, fill);
        let cy = rect.center().y;
        let mut x = rect.left() + 9.0;
        if let Some(o) = open {
            p.text(egui::pos2(x, cy), egui::Align2::LEFT_CENTER, if o { "⏷" } else { "⏵" }, egui::FontId::proportional(10.0), *TEXT_DIM);
            x += 15.0;
        }
        let r = p.text(egui::pos2(x, cy), egui::Align2::LEFT_CENTER, &upper, egui::FontId::proportional(12.0), *TEXT);
        if !help.is_empty() {
            p.text(egui::pos2(r.right() + 7.0, cy), egui::Align2::LEFT_CENTER, "ℹ", egui::FontId::proportional(11.0), *TEXT_DIM);
        }
    }
    let kind = if open.is_some() { egui::Role::Button } else { egui::Role::Label };
    resp.widget_info(|| egui::WidgetInfo::labeled(kind, true, &upper));
    ui.add_space(3.0);
    if help.is_empty() { resp } else { resp.on_hover_text(help) }
}

/// A page's title, with what it is for in one line and the rest on its ℹ.
pub fn page(ui: &mut egui::Ui, title: &str, line: &str, help: &str) {
    ui.label(egui::RichText::new(title).size(20.0).strong().color(*TEXT));
    page_intro(ui, line, help);
}

/// What a page is for in one line, the rest on its ℹ (no ℹ when `help` is empty).
pub fn page_intro(ui: &mut egui::Ui, line: &str, help: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(line).color(*TEXT_DIM));
        if !help.is_empty() {
            ui.label(egui::RichText::new("ℹ").color(*TEXT_FAINT)).on_hover_text(help);
        }
    });
    ui.add_space(4.0);
}

/// A page's one main action: the accent button, red while what it started runs.
pub fn primary(label: &str, running: bool) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).strong().size(15.0))
        .fill(if running { BAD.linear_multiply(0.6) } else { ACCENT.linear_multiply(0.5) })
        .min_size(egui::vec2(200.0, 30.0))
}

/// One row of tabs for a page's sub-tasks; true when the tab changed.
pub fn tabs<T: PartialEq + Copy>(ui: &mut egui::Ui, current: &mut T, items: &[(T, &str, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for &(v, label, tip) in items {
            let mut b = ui.add(egui::Button::selectable(*current == v, egui::RichText::new(label).size(14.0)).min_size(egui::vec2(0.0, 28.0)));
            if !tip.is_empty() {
                b = b.on_hover_text(tip);
            }
            if b.clicked() && *current != v {
                *current = v;
                changed = true;
            }
        }
    });
    ui.separator();
    changed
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
        .fill(*RAISED)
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
