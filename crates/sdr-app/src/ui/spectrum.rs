//! Spectrum + frequency axis + waterfall, with VFO interaction (click to tune, drag to move,
//! drag edges for bandwidth, scroll to zoom, right-drag to pan).

use super::spectrum_opts::{Palette, TraceStyle, distortion, enbw_bins, linear_label, measure, peaks, y_frac};
use super::theme;
use crate::app::{App, Drag, fmt_hz, mode_info};
use eframe::egui::{
    self, Align2, Color32, ColorImage, CursorIcon, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use sdr_ch_radio::Mode;

const WF_ROWS: usize = 360;
const AXIS_H: f32 = 22.0;
const EDGE_GRAB_PX: f32 = 6.0;

/// Waterfall history at full FFT resolution; the visible part is cropped with texture UVs.
/// A ring of rows: a new row overwrites the oldest and only it goes to the GPU, so a row costs
/// one row's work however tall the history.
#[derive(Default)]
pub struct Waterfall {
    width: usize,
    rows: usize,
    pixels: Vec<Color32>,
    /// Ring index of the newest row.
    head: usize,
    texture: Option<TextureHandle>,
    /// Rows pushed since the last upload (newest first from `head`).
    fresh: usize,
    /// When each row was drawn and the (centre, rate) it shows, newest first.
    meta: std::collections::VecDeque<(web_time::Instant, f64, f64)>,
    /// Colours of new rows (older rows keep theirs).
    pub(crate) palette: Palette,
}

impl Waterfall {
    pub(crate) const ROWS: usize = WF_ROWS;

    pub fn clear(&mut self) {
        *self = Self {
            texture: self.texture.take(),
            ..Default::default()
        };
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Adds a row, max-pooled down to `max_width` (the GPU's texture limit) so narrow signals stay visible.
    pub fn push_row(&mut self, db: &[f32], (lo, hi): (f32, f32), max_width: usize) {
        let pooled: Vec<f32>;
        let db = if db.len() > max_width {
            pooled = db
                .chunks(db.len().div_ceil(max_width))
                .map(|c| c.iter().copied().fold(f32::MIN, f32::max))
                .collect();
            &pooled[..]
        } else {
            db
        };
        if db.len() != self.width {
            self.width = db.len();
            self.pixels = vec![self.palette.colour(0.0); self.width * WF_ROWS];
            self.rows = 0;
            self.meta.clear();
            self.texture = None;
        }
        self.head = (self.head + WF_ROWS - 1) % WF_ROWS;
        let w = self.width;
        for (p, v) in self.pixels[self.head * w..(self.head + 1) * w].iter_mut().zip(db) {
            *p = self.palette.colour(((v - lo) / (hi - lo)).clamp(0.0, 1.0));
        }
        self.rows = (self.rows + 1).min(WF_ROWS);
        self.fresh = (self.fresh + 1).min(WF_ROWS);
    }

    /// Ring index of the row `r` rows older than the newest.
    fn ring(&self, r: usize) -> usize {
        (self.head + r) % WF_ROWS
    }

    /// Records the time and tuning of the row just pushed.
    pub(crate) fn stamp(&mut self, centre_hz: f64, rate: f64) {
        self.meta.push_front((web_time::Instant::now(), centre_hz, rate));
        self.meta.truncate(self.rows);
    }

    /// The row at `frac` of the waterfall's height (0 = top, newest): when it was drawn and its
    /// (centre, rate).
    pub(crate) fn row_at(&self, frac: f32) -> Option<(web_time::Instant, f64, f64)> {
        self.meta.get((frac.clamp(0.0, 1.0) * WF_ROWS as f32) as usize).copied()
    }

    /// The rows so far (newest on top), columns `u0..u1` (fractions of the width), as RGBA bytes
    /// with their width and height.
    pub(crate) fn crop_rgba(&self, u0: f64, u1: f64) -> Option<(Vec<u8>, u32, u32)> {
        let w = self.width;
        let col = |u: f64| ((u.clamp(0.0, 1.0) * w as f64) as usize).min(w);
        let (c0, c1) = (col(u0), col(u1));
        if self.rows == 0 || c1 <= c0 {
            return None;
        }
        let rgba = (0..self.rows)
            .map(|r| self.ring(r))
            .flat_map(|r| &self.pixels[r * w + c0..r * w + c1])
            .flat_map(|p| p.to_array())
            .collect();
        Some((rgba, (c1 - c0) as u32, self.rows as u32))
    }

    pub(crate) fn texture(&mut self, ctx: &egui::Context) -> Option<&TextureHandle> {
        if self.width == 0 {
            return None;
        }
        let w = self.width;
        let new: Vec<usize> = (0..self.fresh).map(|r| self.ring(r)).collect();
        match &mut self.texture {
            // Only the new rows; most of the time one.
            Some(t) if self.fresh < WF_ROWS / 4 => {
                for r in new {
                    let row = ColorImage::new([w, 1], self.pixels[r * w..(r + 1) * w].to_vec());
                    t.set_partial([0, r], row, TextureOptions::LINEAR);
                }
            }
            t => {
                let img = ColorImage::new([w, WF_ROWS], self.pixels.clone());
                match t {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => *t = Some(ctx.load_texture("waterfall", img, TextureOptions::LINEAR)),
                }
            }
        }
        self.fresh = 0;
        self.texture.as_ref()
    }

    /// Paints the part `uv` of the history (u across the width, v from the newest row at 0 to the
    /// oldest at 1) into `rect`: in two pieces where the ring wraps.
    pub(crate) fn paint(&mut self, painter: &egui::Painter, rect: Rect, uv: Rect) {
        let head = self.head as f32 / WF_ROWS as f32;
        let Some(tex) = self.texture(painter.ctx()) else { return };
        let (v0, v1) = (uv.min.y, uv.max.y);
        let cut = 1.0 - head; // Below this the rows sit after `head` in the ring, above it before.
        let y = |v: f32| rect.top() + (v - v0) / (v1 - v0) * rect.height();
        for (a, b) in [(v0, v1.min(cut)), (v0.max(cut), v1)] {
            if b > a {
                let p = if a < cut { a + head } else { a - cut };
                painter.image(
                    tex.id(),
                    Rect::from_x_y_ranges(rect.x_range(), y(a)..=y(b)),
                    Rect::from_min_max(Pos2::new(uv.min.x, p), Pos2::new(uv.max.x, p + (b - a))),
                    Color32::WHITE,
                );
            }
        }
    }
}

/// Levels in a persistence display: rows from the top of the plot down.
const PH_ROWS: usize = 128;
/// Share of a hit left after each frame: a level seen once fades over about a second.
const PH_DECAY: f32 = 0.9;

/// Where the spectrum line has been lately: hits per (column, level), fading each frame.
#[derive(Default)]
pub(crate) struct Phosphor {
    width: usize,
    hits: Vec<f32>,
    pixels: Vec<Color32>,
    dirty: bool,
    texture: Option<TextureHandle>,
}

impl Phosphor {
    /// Adds a frame; `frac` maps a level to its height (0 bottom, 1 top). Bins are pooled down to
    /// `max_width` columns.
    pub(crate) fn feed(&mut self, db: &[f32], frac: impl Fn(f32) -> f32, max_width: usize) {
        let step = db.len().div_ceil(max_width.max(1)).max(1);
        let w = db.len().div_ceil(step);
        if w != self.width {
            (self.width, self.hits, self.texture) = (w, vec![0.0; w * PH_ROWS], None);
        }
        self.hits.iter_mut().for_each(|h| *h *= PH_DECAY);
        let add = 1.0 / step as f32;
        for (i, v) in db.iter().enumerate() {
            let r = ((1.0 - frac(*v)) * (PH_ROWS - 1) as f32).round() as usize;
            self.hits[r.min(PH_ROWS - 1) * w + i / step] += add;
        }
        self.dirty = true;
    }

    /// Paints columns `u0..u1` (fractions of the width) into `rect`.
    fn paint(&mut self, painter: &egui::Painter, rect: Rect, (u0, u1): (f32, f32), palette: Palette) {
        if self.width == 0 {
            return;
        }
        if self.dirty || self.texture.is_none() {
            let full = 1.0 / (1.0 - PH_DECAY);
            self.pixels.clear();
            self.pixels.extend(self.hits.iter().map(|&h| if h < 0.02 { Color32::TRANSPARENT } else { palette.colour((h / full).sqrt().min(1.0)) }));
            let img = ColorImage::new([self.width, PH_ROWS], self.pixels.clone());
            match &mut self.texture {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.texture = Some(painter.ctx().load_texture("phosphor", img, TextureOptions::LINEAR)),
            }
            self.dirty = false;
        }
        if let Some(t) = &self.texture {
            painter.image(t.id(), rect, Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u1, 1.0)), Color32::WHITE);
        }
    }
}

/// Averaged and peak-held copies of the spectrum, started again when the radio retunes or changes rate.
#[derive(Default)]
pub(crate) struct Traces {
    pub(crate) avg: Vec<f32>,
    pub(crate) peak: Vec<f32>,
    pub(crate) min: Vec<f32>,
    at: (f64, f64),
}

impl Traces {
    /// Add one frame: `frames` is how many frames the average spans (an exponential average in
    /// dB); the peak line falls `peak_fall` dB per frame.
    pub(crate) fn feed(&mut self, at: (f64, f64), db: &[f32], frames: u8, peak_fall: f32) {
        if self.at != at || self.avg.len() != db.len() {
            (self.at, self.avg, self.peak, self.min) = (at, db.to_vec(), db.to_vec(), db.to_vec());
            return;
        }
        let a = 1.0 / frames.max(1) as f32;
        for (v, d) in self.avg.iter_mut().zip(db) {
            *v += a * (d - *v);
        }
        if self.peak.len() != db.len() {
            self.peak = db.to_vec();
        }
        for (p, d) in self.peak.iter_mut().zip(db) {
            *p = (*p - peak_fall).max(*d);
        }
        if self.min.len() != db.len() {
            self.min = db.to_vec();
        }
        for (m, d) in self.min.iter_mut().zip(db) {
            *m = m.min(*d);
        }
    }

    /// The main spectrum line: the average when averaging is on, else the `latest` frame.
    pub(crate) fn shown<'a>(&'a self, latest: &'a [f32], frames: u8) -> &'a [f32] {
        if frames > 1 && self.avg.len() == latest.len() { &self.avg } else { latest }
    }
}

/// Labels (x, Hz, text, colour) along a line at `top`, in up to three rows so they do not overlap;
/// labels on the same frequency are one "+n" label, and those with no room left are a short tick.
pub(crate) fn freq_tags<S: AsRef<str>>(painter: &egui::Painter, top: f32, mut here: Vec<(f32, u64, S, Color32)>) {
    here.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.as_ref().cmp(b.2.as_ref())));
    const ROWS: usize = 3;
    let font = FontId::proportional(10.5);
    let row_h = 13.0;
    let mut row_end = [f32::NEG_INFINITY; ROWS];
    let mut k = 0;
    while k < here.len() {
        let (x, hz, ref call, col) = here[k];
        let same = here[k..].iter().take_while(|h| h.1 == hz).count();
        k += same;
        let call = call.as_ref();
        let text = if same > 1 { format!("{call} +{}", same - 1) } else { call.to_string() };
        let g = painter.layout_no_wrap(text, font.clone(), col);
        let Some(row) = row_end.iter().position(|&end| x + 3.0 > end + 4.0) else {
            painter.vline(x, top..=top + 6.0, Stroke::new(1.0, col.gamma_multiply(0.6)));
            continue;
        };
        let at = Pos2::new(x + 3.0, top + 1.0 + row as f32 * row_h);
        row_end[row] = at.x + g.size().x;
        painter.vline(x, top..=at.y + row_h - 2.0, Stroke::new(1.0, col));
        painter.rect_filled(Rect::from_min_size(at, g.size()).expand(1.0), 0.0, theme::BG.gamma_multiply(0.8));
        painter.galley(at, g, col);
    }
}

/// The noise floor of a spectrum: its median level, which most bins sit near.
pub(crate) fn noise_floor(db: &[f32]) -> Option<f32> {
    let mut v = db.to_vec();
    let m = v.len() / 2;
    (!v.is_empty()).then(|| *v.select_nth_unstable_by(m, f32::total_cmp).1)
}

/// Most markers at once.
const MAX_MARKERS: usize = 8;
/// Width of the level labels at the spectrum's right edge and of the time labels at the
/// waterfall's left edge, where scrolling zooms those axes.
const SCALE_W: f32 = 56.0;
const MEMORY_COLOURS: [Color32; 3] = [Color32::from_gray(150), Color32::from_rgb(150, 140, 110), Color32::from_rgb(120, 150, 130)];

fn tick_step(span: f64, target: f64) -> f64 {
    let raw = span / target;
    let mag = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * mag)
        .find(|s| *s >= raw)
        .unwrap_or(10.0 * mag)
}

/// Frequency label with just enough decimals for the tick step.
fn tick_label(hz: f64, step: f64) -> String {
    let decimals = (6.0 - step.log10().floor()).clamp(0.0, 6.0) as usize;
    format!("{:.*}", decimals, hz / 1e6)
}

impl App {
    pub(crate) fn spectrum_view(&mut self, ui: &mut egui::Ui) {
        // A Monitor sweep has the radio: draw its band, with the sweep's levels, on the band's own axis.
        if let Some((c, r)) = self.rig.sweep_view.take() {
            let real = (self.rig.center_hz, self.rig.rate);
            (self.rig.center_hz, self.rig.rate) = (c, r);
            // Look only: a click would tune in the band's coordinates, outside the radio's span.
            ui.add_enabled_ui(false, |ui| {
                ui.set_opacity(1.0); // shown in full, not greyed out
                self.spectrum_view(ui)
            });
            (self.rig.center_hz, self.rig.rate) = real;
            self.rig.sweep_view = Some((c, r));
            return;
        }
        let sp = self.prefs.spec;
        let full = ui.available_rect_before_wrap();
        // Spectrum, frequency ruler and waterfall, top to bottom (or the waterfall on top).
        let body_h = full.height() - AXIS_H;
        let spec_h = if sp.wf_hidden { body_h } else { body_h * self.split };
        let (spec, axis, wf) = if sp.wf_on_top {
            let wf = Rect::from_min_max(full.min, Pos2::new(full.right(), full.top() + body_h - spec_h));
            let axis = Rect::from_min_max(Pos2::new(full.left(), wf.bottom()), Pos2::new(full.right(), wf.bottom() + AXIS_H));
            (Rect::from_min_max(Pos2::new(full.left(), axis.bottom() + 6.0), full.max), axis, wf)
        } else {
            let split_y = full.top() + spec_h;
            let axis = Rect::from_min_max(Pos2::new(full.left(), split_y), Pos2::new(full.right(), split_y + AXIS_H));
            (Rect::from_min_max(full.min + Vec2::new(0.0, 6.0), Pos2::new(full.right(), split_y)), axis, Rect::from_min_max(Pos2::new(full.left(), axis.bottom()), full.max))
        };
        let body = spec.union(wf);
        let painter = ui.painter_at(full);

        if self.rig.rate <= 0.0 || self.rig.spectrum.is_empty() {
            painter.text(
                full.center(),
                Align2::CENTER_CENTER,
                if self.rig.running {
                    "Receiving…"
                } else {
                    "Press ▶ Start (Space) to receive"
                },
                FontId::proportional(18.0),
                *theme::TEXT_DIM,
            );
            ui.allocate_rect(full, Sense::hover());
            return;
        }

        let (vc, vs, rate) = (self.rig.view.center, self.rig.view.span, self.rig.rate);
        let x_of = |off: f64| full.left() + (((off - vc) / vs + 0.5) as f32) * full.width();
        let off_of = |x: f32| vc + ((x - full.left()) / full.width() - 0.5) as f64 * vs;
        let (lo, hi) = self.rig.plot_range.unwrap_or(self.rig.db_range);
        let y_of = |db: f32| spec.bottom() - y_frac(db, (lo, hi), sp.linear) * spec.height();
        // Levels are dBFS inside; shown in the chosen unit.
        let (unit, off_db) = (sp.unit, sp.unit.offset(sp.cal_db));
        // Lines a little towards the text colour, so they show in every theme.
        let grid = |g: f32| theme::BG.lerp_to_gamma(*theme::TEXT, (g * sp.grid / 255.0).min(1.0));
        let band = |mode: Mode, off: f64, bw: f64| match mode {
            Mode::Usb => (off, off + bw),
            Mode::Lsb => (off - bw, off),
            _ => (off - bw / 2.0, off + bw / 2.0),
        };

        // Grid: dB lines.
        painter.rect_filled(spec, 0.0, theme::BG);
        if self.rig.paused {
            painter.text(
                spec.left_top() + Vec2::new(10.0, 8.0),
                Align2::LEFT_TOP,
                "⏸  PAUSED  ·  press P to resume",
                FontId::proportional(13.0),
                *theme::WARN,
            );
        }
        let label = |y: f32, text: String| {
            painter.hline(spec.x_range(), y, Stroke::new(0.5, grid(32.0)));
            painter.text(Pos2::new(spec.right() - 4.0, y - 1.0), Align2::RIGHT_BOTTOM, text, FontId::proportional(10.0), *theme::TEXT_FAINT);
        };
        if sp.linear {
            // Even steps of power, labelled as power (or voltage).
            let p = |d: f32| 10f32.powf(d / 10.0);
            for k in 1..=4 {
                let d = 10.0 * (p(lo) + (p(hi) - p(lo)) * k as f32 / 4.0).log10();
                label(y_of(d), linear_label(d + off_db, unit));
            }
        } else {
            let db_step = if hi - lo > 60.0 { 20.0 } else if hi - lo > 15.0 { 10.0 } else { 2.0 };
            let mut d = ((lo + off_db) / db_step).ceil() * db_step;
            while d <= hi + off_db {
                label(y_of(d - off_db), format!("{d:.0} {}", unit.label()));
                d += db_step;
            }
        }

        // Frequency grid + axis labels.
        let step = tick_step(vs, (full.width() / 110.0) as f64);
        let first = ((self.rig.center_hz + vc - vs / 2.0) / step).ceil() * step;
        painter.rect_filled(axis, 0.0, theme::PANEL);
        let mut f = first;
        while f <= self.rig.center_hz + vc + vs / 2.0 {
            let x = x_of(f - self.rig.center_hz);
            painter.vline(x, spec.y_range(), Stroke::new(0.5, grid(30.0)));
            painter.vline(
                x,
                axis.top()..=axis.top() + 4.0,
                Stroke::new(1.0, theme::TEXT_DIM),
            );
            // Skip labels that would be cut off at the edges or collide with the unit.
            if x > axis.left() + 48.0 && x < axis.right() - 24.0 {
                painter.text(
                    Pos2::new(x, axis.center().y + 2.0),
                    Align2::CENTER_CENTER,
                    tick_label(f, step),
                    FontId::proportional(11.0),
                    *theme::TEXT_DIM,
                );
            }
            f += step;
        }
        painter.text(
            Pos2::new(axis.left() + 6.0, axis.center().y + 2.0),
            Align2::LEFT_CENTER,
            "MHz",
            FontId::proportional(10.0),
            *theme::TEXT_FAINT,
        );

        // Spectrum trace: max over the bins under each pixel column, with a gradient fill. With
        // averaging on, the main line is the average; peak hold adds a thin line on top.
        let n = self.rig.spectrum.len();
        let bin_of =
            |off: f64| (((off / rate) + 0.5) * n as f64).clamp(0.0, (n - 1) as f64) as usize;
        let cols = full.width().max(1.0) as usize;
        let line = |data: &[f32]| -> Vec<Pos2> {
            (0..cols)
                .map(|c| {
                    let x = full.left() + c as f32;
                    let (a, b) = (bin_of(off_of(x)), bin_of(off_of(x + 1.0)));
                    Pos2::new(x, y_of(data[a..=b.max(a)].iter().copied().fold(f32::MIN, f32::max)))
                })
                .collect()
        };
        let u0 = ((vc - vs / 2.0) / rate + 0.5) as f32;
        let u1 = ((vc + vs / 2.0) / rate + 0.5) as f32;
        if sp.style == TraceStyle::Histogram {
            self.rig.phosphor.paint(&painter, spec, (u0, u1), sp.palette);
        }
        for (i, (at, m)) in self.rig.memories.iter().enumerate() {
            if *at == (self.rig.center_hz, rate) && m.len() == n {
                painter.add(Shape::line(line(m), Stroke::new(1.0, MEMORY_COLOURS[i % MEMORY_COLOURS.len()])));
            }
        }
        let shown = self.shown_trace();
        let pts = line(shown);
        let peak = (self.prefs.peak_hold && self.rig.traces.peak.len() == n).then(|| line(&self.rig.traces.peak));
        let min = (sp.min_hold && self.rig.traces.min.len() == n).then(|| line(&self.rig.traces.min));
        if matches!(sp.style, TraceStyle::Gradient | TraceStyle::Fill) {
            let (top, bottom) = if sp.style == TraceStyle::Fill { (0.3, 0.3) } else { (0.35, 0.02) };
            let mut mesh = Mesh::default();
            for (i, p) in pts.iter().enumerate() {
                mesh.colored_vertex(*p, theme::ACCENT.gamma_multiply(top));
                mesh.colored_vertex(Pos2::new(p.x, spec.bottom()), theme::ACCENT.gamma_multiply(bottom));
                if i > 0 {
                    let k = (i * 2) as u32;
                    mesh.add_triangle(k - 2, k - 1, k);
                    mesh.add_triangle(k - 1, k + 1, k);
                }
            }
            painter.add(Shape::mesh(mesh));
        }
        painter.add(Shape::line(pts, Stroke::new(if sp.style == TraceStyle::Histogram { 0.8 } else { 1.2 }, theme::ACCENT)));
        if let Some(peak) = peak {
            painter.add(Shape::line(peak, Stroke::new(1.0, theme::WARN.gamma_multiply(0.8))));
        }
        if let Some(min) = min {
            painter.add(Shape::line(min, Stroke::new(1.0, Color32::from_rgb(110, 170, 255))));
        }
        let mask = self.rig.mask.as_ref().and_then(|m| m.check((self.rig.center_hz, rate), shown).map(|c| (m, c)));
        if let Some((m, _)) = mask {
            painter.add(Shape::dashed_line(&line(&m.limit), Stroke::new(1.0, theme::BAD), 6.0, 3.0));
        }
        if sp.peak_labels {
            // Peaks at least ~24 px apart, 6 dB above their surroundings.
            let (a, b) = (bin_of(vc - vs / 2.0), bin_of(vc + vs / 2.0) + 1);
            let gap = ((b - a) as f32 * 24.0 / full.width()).ceil() as usize;
            for k in peaks::<5>(shown, a..b, gap, 6.0).into_iter().flatten() {
                let off_hz = (k as f64 / n as f64 - 0.5) * rate;
                let p = Pos2::new(x_of(off_hz), y_of(shown[k]));
                painter.circle_filled(p, 2.5, theme::WARN);
                painter.text(p - Vec2::new(0.0, 4.0), Align2::CENTER_BOTTOM, format!("{:.4}", (self.rig.center_hz + off_hz) / 1e6), FontId::proportional(10.0), *theme::TEXT);
            }
        }
        for (i, &f) in self.rig.markers.iter().enumerate() {
            let x = x_of(f - self.rig.center_hz);
            if spec.x_range().contains(x) {
                let col = Color32::from_rgb(240, 120, 220);
                painter.vline(x, body.y_range(), Stroke::new(1.0, col.gamma_multiply(0.8)));
                painter.text(Pos2::new(x + 3.0, spec.top() + 24.0), Align2::LEFT_TOP, format!("M{}", i + 1), FontId::proportional(11.0), col);
            }
        }

        // Waterfall: the newest 1/zoom of its history.
        let zoom = self.rig.wf_zoom;
        if wf.height() > 1.0 {
            self.rig.waterfall.paint(&painter, wf, Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u1, 1.0 / zoom)));
            if sp.wf_times {
                let now = super::decoders::unix_now();
                let mut y = wf.top() + 12.0;
                while y < wf.bottom() - 6.0 {
                    if let Some((t, ..)) = self.rig.waterfall.row_at((y - wf.top()) / wf.height() / zoom) {
                        let s = (now - t.elapsed().as_secs_f64()) as i64;
                        let text = format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60);
                        let g = painter.layout_no_wrap(text, FontId::monospace(10.0), *theme::TEXT_DIM);
                        let r = Rect::from_min_size(Pos2::new(wf.left() + 2.0, y - g.size().y / 2.0), g.size()).expand(1.0);
                        painter.rect_filled(r, 0.0, theme::SHADE);
                        painter.galley(r.min + Vec2::splat(1.0), g, *theme::TEXT_DIM);
                    }
                    y += 60.0;
                }
            }
        }

        // Status and measurement lines at the bottom of the spectrum.
        let mut status = Vec::new();
        if sp.measure
            && let Some(c) = self.selected_channel()
        {
            let (a, b) = band(c.settings.mode, c.offset_hz, c.settings.bandwidth_hz);
            if let Some(m) = measure(self.shown_trace(), (bin_of(a), bin_of(b) + 1), rate / n as f64, enbw_bins(sp.fft.window)) {
                let db = |v: Option<f32>, u: &str| v.map_or("–".into(), |v| format!("{v:.1} {u}"));
                status.push(format!(
                    "Receiver band: {:.1} {}  ·  SNR {}  ·  99 % in {}  ·  next channels {} / {}",
                    m.power_db + off_db,
                    unit.label(),
                    db(m.snr_db, "dB"),
                    fmt_hz(m.obw_hz),
                    db(m.acp_db.0, "dBc"),
                    db(m.acp_db.1, "dBc")
                ));
            }
        }
        if sp.distortion
            && let Some(d) = distortion(self.shown_trace(), (bin_of(vc - vs / 2.0), bin_of(vc + vs / 2.0) + 1), self.rig.center_hz - rate / 2.0, rate / n as f64)
        {
            status.push(format!(
                "Tone {}  ·  THD {}  ·  SINAD {:.1} dB  ·  SFDR {:.1} dBc",
                fmt_hz(d.tone_hz),
                d.thd_db.map_or("– (no harmonic in view)".into(), |t| format!("{t:.1} dB")),
                d.sinad_db,
                d.sfdr_db
            ));
        }
        match (&self.rig.mask, mask) {
            (Some(m), Some((_, (over, worst)))) => status.push(format!(
                "Mask: {}  ·  {} of {} frames failed",
                if over == 0 { "pass".to_string() } else { format!("FAIL, {over} point(s) over, worst +{worst:.1} dB") },
                m.fails,
                m.frames
            )),
            (Some(_), None) => status.push("Mask: made at another tuning; tune back or make a new one".into()),
            _ => {}
        }
        if sp.status {
            let rbw = rate / n as f64 * enbw_bins(sp.fft.window);
            let mut line = format!("RBW {}  ·  {:.0} fps", fmt_hz(rbw), sp.fft.fps);
            if let Some(p) = ui.ctx().pointer_hover_pos().filter(|p| body.contains(*p)) {
                line += &format!("  ·  pointer {:.1} {}", self.rig.spectrum[bin_of(off_of(p.x))] + off_db, unit.label());
            }
            status.push(line);
        }
        let strip = Rect::from_x_y_ranges(spec.x_range(), spec.bottom() - super::overlays::STRIP_H..=spec.bottom());
        self.band_plan_strip(&painter, strip, &x_of);
        let mut y = if self.prefs.band_plan.is_some() { strip.top() - 3.0 } else { spec.bottom() - 4.0 };
        for line in status.into_iter().rev() {
            let g = painter.layout_no_wrap(line, FontId::monospace(11.0), *theme::TEXT);
            let r = Rect::from_min_size(Pos2::new(spec.left() + 6.0, y - g.size().y), g.size()).expand(2.0);
            painter.rect_filled(r, 0.0, theme::SHADE);
            y = r.top() - 2.0;
            painter.galley(r.min + Vec2::splat(2.0), g, *theme::TEXT);
        }

        #[cfg(not(target_arch = "wasm32"))]
        if !self.prefs.hide_repeaters {
            self.repeater_markers(&painter, wf, &x_of);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.js8_markers(&painter, wf, &x_of);
        #[cfg(not(target_arch = "wasm32"))]
        self.dx_markers(&painter, spec, &x_of);
        self.saved_channel_marks(&painter, spec.top() + 22.0, spec.x_range(), &x_of);

        // VFO passbands.
        for c in &self.rig.channels {
            let sel = self.rig.selected == Some(c.id);
            let (a, b) = band(c.settings.mode, c.offset_hz, c.settings.bandwidth_hz);
            let (xa, xb) = (x_of(a), x_of(b).max(x_of(a) + 2.0));
            let r = Rect::from_x_y_ranges(xa..=xb, body.y_range());
            painter.rect_filled(
                r,
                0.0,
                c.color.gamma_multiply(if sel { 0.16 } else { 0.08 }),
            );
            let edge = Stroke::new(if sel { 1.0 } else { 0.5 }, c.color.gamma_multiply(0.7));
            painter.vline(xa, r.y_range(), edge);
            painter.vline(xb, r.y_range(), edge);
            painter.vline(
                x_of(c.offset_hz),
                r.y_range(),
                Stroke::new(if sel { 1.5 } else { 1.0 }, c.color),
            );
            // Label tag at the top.
            let tag = format!(
                "{}  {}",
                mode_info(c.settings.mode).0,
                fmt_hz(self.rig.center_hz + c.offset_hz)
            );
            let galley = painter.layout_no_wrap(tag, FontId::proportional(11.5), Color32::WHITE);
            // Right of the receiver's line, or left of it near the right edge; always inside the view.
            let size = galley.size() + Vec2::new(10.0, 4.0);
            let x = x_of(c.offset_hz);
            let left = if x + 4.0 + size.x > spec.right() { x - 4.0 - size.x } else { x + 4.0 };
            let tag_rect = Rect::from_min_size(Pos2::new(left.clamp(spec.left(), (spec.right() - size.x).max(spec.left())), spec.top() + 2.0), size);
            painter.rect_filled(
                tag_rect,
                0.0,
                c.color.gamma_multiply(if sel { 0.85 } else { 0.45 }),
            );
            painter.galley(tag_rect.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
        }

        // ---------- Interaction ----------
        let resp = ui.allocate_rect(
            body,
            Sense::click_and_drag(),
        );
        // Zoom buttons at the top right, left of the level labels.
        let mut at = Pos2::new(spec.right() - SCALE_W - 4.0, spec.top() + 2.0);
        for (text, tip, f) in [("Full", "Zoom out to the whole band the radio receives", 0.0), ("+", "Zoom in", 0.5), ("−", "Zoom out", 2.0)] {
            let w = if f == 0.0 { 38.0 } else { 20.0 };
            at.x -= w + 2.0;
            if ui.put(Rect::from_min_size(at, Vec2::new(w, 18.0)), egui::Button::new(text).small().wrap_mode(egui::TextWrapMode::Extend)).on_hover_text(tip).clicked() {
                if f == 0.0 {
                    (self.rig.view.span, self.rig.view.center) = (rate, 0.0);
                } else {
                    self.zoom(f, None);
                }
            }
        }
        let centre = self.rig.center_hz;
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, format!("Spectrum and waterfall around {}", crate::app::fmt_hz(centre))));
        // Right-click: a menu for the frequency there (and the marker under the pointer, if any),
        // kept while the menu stays open.
        let menu_id = ui.scope_id().with("spectrum-menu");
        if resp.secondary_clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let c = self.rig.center_hz;
            let marker = self.rig.markers.iter().position(|m| (x_of(m - c) - p.x).abs() < 6.0);
            ui.data_mut(|d| d.insert_temp(menu_id, (c + off_of(p.x), marker)));
        }
        resp.context_menu(|ui| {
            if let Some((hz, marker)) = ui.data(|d| d.get_temp::<(f64, Option<usize>)>(menu_id)) {
                self.spectrum_menu(ui, hz, marker);
            }
        });
        let shift = ui.input(|i| i.modifiers.shift);
        // Holding Space turns a left drag into panning (like hand tools elsewhere); on the
        // frequency ruler it tunes the selected receiver instead.
        let space_held =
            ui.input(|i| i.key_down(egui::Key::Space)) && !ui.ctx().egui_wants_keyboard_input();
        let split_resp = ui
            .interact(axis, ui.scope_id().with("split"), Sense::drag())
            .on_hover_text("Drag up or down to share the space between spectrum and waterfall.\nHold Space and drag sideways to tune the selected receiver.");
        if space_held && split_resp.dragged() {
            // Space + drag on the ruler: tune the selected receiver to follow the pointer.
            if let Some(p) = split_resp.interact_pointer_pos() {
                self.click_tune(self.rig.center_hz + off_of(p.x), shift, false);
            }
            // Releasing Space after tuning is not a tap (which would start or stop the radio).
            self.rig.space_panned = true;
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        } else {
            if split_resp.hovered() || split_resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            if let Some(p) = split_resp
                .interact_pointer_pos()
                .filter(|_| split_resp.dragged())
            {
                let f = (p.y - full.top()) / body_h;
                self.split = if sp.wf_on_top { 1.0 - f } else { f }.clamp(0.15, 0.85);
            }
        }

        // What is under the pointer: a VFO edge, a VFO band, or empty spectrum.
        // Snapshot of (id, left x, right x), selected VFO first so it wins overlaps.
        let mut bands: Vec<(u32, f32, f32)> = self
            .rig
            .channels
            .iter()
            .map(|c| {
                let (a, b) = band(c.settings.mode, c.offset_hz, c.settings.bandwidth_hz);
                (c.id, x_of(a), x_of(b))
            })
            .collect();
        bands.sort_by_key(|b| self.rig.selected != Some(b.0));
        let hit = move |x: f32| -> Option<(u32, bool)> {
            for &(id, xa, xb) in &bands {
                if (x - xa).abs() < EDGE_GRAB_PX || (x - xb).abs() < EDGE_GRAB_PX {
                    return Some((id, true));
                }
                if x > xa && x < xb {
                    return Some((id, false));
                }
            }
            None
        };

        if let Some(pos) = resp.hover_pos() {
            let off = off_of(pos.x);
            match (self.rig.drag, hit(pos.x)) {
                (Drag::Edge { .. }, _) | (Drag::None, Some((_, true))) => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal)
                }
                (Drag::Move { .. }, _) => ui.ctx().set_cursor_icon(CursorIcon::Grabbing),
                (Drag::None, Some((_, false))) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
                _ => ui.ctx().set_cursor_icon(CursorIcon::Crosshair),
            }
            // Cursor readout.
            painter.vline(
                pos.x,
                spec.y_range(),
                Stroke::new(0.5, theme::TEXT.gamma_multiply(0.3)),
            );
            let db = self.rig.spectrum[bin_of(off)] + off_db;
            let mut label = format!("{}  ·  {db:.0} {}", fmt_hz(self.rig.center_hz + off), unit.label());
            // How far above the noise, and how far from the selected receiver.
            if let Some(floor) = noise_floor(&self.rig.spectrum) {
                label += &format!("  ·  SNR {:.0} dB", self.rig.spectrum[bin_of(off)] - floor);
            }
            if let Some(c) = self.selected_channel() {
                let d = off - c.offset_hz;
                label += &format!("\n{}{} from the receiver", if d < 0.0 { "-" } else { "+" }, fmt_hz(d.abs()));
            }
            for l in self.band_plan_lines(self.rig.center_hz + off) {
                label = label + "\n" + l.as_str();
            }
            #[cfg(not(target_arch = "wasm32"))]
            for l in self.dx_lines(self.rig.center_hz + off, (self.rig.view.span / full.width() as f64 * 4.0).max(500.0)) {
                label = label + "\n" + l.as_str();
            }
            // Who is licensed here, within a few pixels (at least half a 12.5 kHz channel).
            #[cfg(not(target_arch = "wasm32"))]
            for l in self.licence_lines(
                self.rig.center_hz + off,
                (self.rig.view.span / full.width() as f64 * 3.0).max(6_250.0),
            ) {
                label = label + "\n" + l.as_str();
            }
            let galley = painter.layout_no_wrap(label, FontId::monospace(12.0), *theme::TEXT);
            let left = pos.x + 12.0 + galley.size().x > full.right();
            let at = Pos2::new(
                if left {
                    pos.x - 12.0 - galley.size().x
                } else {
                    pos.x + 12.0
                },
                (pos.y - 24.0).max(spec.top()),
            );
            painter.rect_filled(
                Rect::from_min_size(
                    at - Vec2::new(5.0, 3.0),
                    galley.size() + Vec2::new(10.0, 6.0),
                ),
                0.0,
                theme::SHADE,
            );
            painter.galley(at, galley, *theme::TEXT);

            // Scroll to zoom around the pointer: frequency; over the level labels, the level
            // axis (the line then keeps its own range); over the time labels, the waterfall's time.
            // Settings › Window can make the wheel tune by the step instead (Cmd/Ctrl + wheel zooms).
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            let on_levels = spec.contains(pos) && pos.x > spec.right() - SCALE_W;
            let on_times = wf.contains(pos) && pos.x < wf.left() + SCALE_W;
            let frac = ((pos.x - full.left()) / full.width() - 0.5) as f64;
            if self.prefs.window.scroll_tunes && !on_levels && !on_times {
                let z = ui.input(|i| i.zoom_delta());
                if z != 1.0 {
                    self.zoom(1.0 / z as f64, Some((off, frac)));
                }
                // A wheel notch is about 50 points; a trackpad adds up small moves.
                let id = egui::Id::unique("scroll-tune");
                let acc = ui.ctx().data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0) + scroll;
                let notches = (acc / 40.0).trunc();
                ui.ctx().data_mut(|d| d.insert_temp(id, acc - notches * 40.0));
                if notches != 0.0 {
                    self.tune_steps(notches as f64);
                }
            } else if scroll != 0.0 {
                let f = (-scroll * 0.004).exp();
                if on_levels {
                    let d = lo + (hi - lo) * (spec.bottom() - pos.y) / spec.height();
                    let (nlo, nhi) = (d + (lo - d) * f, d + (hi - d) * f);
                    if nhi - nlo >= 5.0 && nhi - nlo <= 250.0 {
                        self.rig.plot_range = Some((nlo, nhi));
                    }
                } else if on_times {
                    self.rig.wf_zoom = (self.rig.wf_zoom / f).clamp(1.0, 8.0);
                } else {
                    self.zoom(f as f64, Some((off, frac)));
                }
            }
        }

        if space_held && resp.hovered() {
            ui.ctx().set_cursor_icon(if resp.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        // ⌥/Alt + drag on the waterfall marks a box around a signal heard earlier.
        let alt = ui.input(|i| i.modifiers.alt);
        if space_held && resp.drag_started_by(egui::PointerButton::Primary) {
            self.rig.drag = Drag::Pan;
            self.rig.space_panned = true;
        } else if alt
            && resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(from) = resp.interact_pointer_pos().filter(|p| wf.contains(*p))
        {
            self.rig.drag = Drag::Mark { from };
        } else if resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(pos) = resp.interact_pointer_pos()
        {
            self.rig.drag = match hit(pos.x) {
                Some((id, true)) => Drag::Edge { id },
                Some((id, false)) => {
                    self.rig.selected = Some(id);
                    let off = self
                        .rig
                        .channels
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| c.offset_hz)
                        .unwrap_or(0.0);
                    Drag::Move {
                        id,
                        grab: off_of(pos.x) - off,
                    }
                }
                None => Drag::Tune,
            };
        }
        if resp.drag_started_by(egui::PointerButton::Secondary) {
            self.rig.drag = Drag::Pan;
        }
        if resp.dragged() {
            let pos = resp.interact_pointer_pos().unwrap_or_default();
            match self.rig.drag {
                // While dragging, never recentre (the view would run away under the mouse).
                Drag::Tune => self.click_tune(self.rig.center_hz + off_of(pos.x), shift, false),
                Drag::Move { id, grab } => {
                    self.rig.selected = Some(id);
                    // Dragging a VFO to the view's edge slowly scrolls the centre that way, so it
                    // can be dragged to a frequency currently off-screen (speed grows past the edge).
                    let margin = 36.0_f32;
                    let over = (pos.x - (full.right() - margin)).max(0.0)
                        + (pos.x - (full.left() + margin)).min(0.0);
                    if over != 0.0 && vs < rate {
                        self.rig.view.center += over as f64 / full.width() as f64 * vs * 0.35;
                        self.clamp_view();
                        ui.ctx().request_repaint();
                    }
                    self.click_tune(self.rig.center_hz + off_of(pos.x) - grab, shift, false);
                }
                Drag::Edge { id } => {
                    if let Some(c) = self.rig.channels.iter().find(|c| c.id == id) {
                        let d = off_of(pos.x) - c.offset_hz;
                        let bw = match c.settings.mode {
                            Mode::Usb => d,
                            Mode::Lsb => -d,
                            _ => 2.0 * d.abs(),
                        };
                        let mut s = c.settings.clone();
                        s.bandwidth_hz = bw.clamp(100.0, rate);
                        self.send_settings(id, s);
                    }
                }
                Drag::Pan => {
                    self.rig.view.center -= resp.drag_delta().x as f64 / full.width() as f64 * vs;
                    self.clamp_view();
                }
                Drag::Mark { from } => {
                    let r = Rect::from_two_pos(from, pos).intersect(wf);
                    painter.rect_filled(r, 0.0, theme::ACCENT.gamma_multiply(0.12));
                    painter.rect_stroke(r, 0.0, Stroke::new(1.5, theme::ACCENT), egui::StrokeKind::Inside);
                }
                Drag::None => {}
            }
        }
        if resp.drag_stopped()
            && let Drag::Mark { from } = self.rig.drag
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let r = Rect::from_two_pos(from, pos).intersect(wf);
            if r.width() > 3.0 && r.height() > 2.0 {
                let y = |y: f32| (y - wf.top()) / wf.height() / zoom;
                self.mark((y(r.top()), y(r.bottom())), (off_of(r.left()), off_of(r.right())), r.right_bottom());
            }
        }
        if resp.drag_stopped() {
            self.rig.drag = Drag::None;
        }
        self.mark_menu(ui.ctx());
        if resp.clicked()
            && !space_held
            && let Some(pos) = resp.interact_pointer_pos()
        {
            match hit(pos.x) {
                // Clicking another VFO selects it; clicking empty spectrum tunes the selected one.
                Some((id, false)) if self.rig.selected != Some(id) => self.rig.selected = Some(id),
                _ => self.click_tune(self.rig.center_hz + off_of(pos.x), shift, true),
            }
        }
        if resp.double_clicked() {
            self.rig.view.span = rate;
            self.rig.view.center = 0.0;
        }
    }
}

impl App {
    /// The main spectrum line: the average when averaging is on, else the latest frame.
    fn shown_trace(&self) -> &[f32] {
        self.rig.traces.shown(&self.rig.spectrum, self.prefs.averaging)
    }

    /// Level of the shown line at an absolute frequency: the highest bin within ±2 bins.
    pub(crate) fn level_at(&self, hz: f64) -> Option<f32> {
        let (data, rate) = (self.shown_trace(), self.rig.rate);
        let n = data.len();
        let off = hz - self.rig.center_hz;
        if n == 0 || rate <= 0.0 || off.abs() > rate / 2.0 {
            return None;
        }
        let b = ((off / rate + 0.5) * n as f64) as usize;
        data[b.saturating_sub(2)..(b + 3).min(n)].iter().copied().reduce(f32::max)
    }

    /// The spectrum and waterfall's right-click menu for `hz`; `marker` is the one under the pointer.
    fn spectrum_menu(&mut self, ui: &mut egui::Ui, hz: f64, marker: Option<usize>) {
        ui.label(egui::RichText::new(fmt_hz(hz)).strong());
        let rx = self.rig.selected.is_some();
        let item = |ui: &mut egui::Ui, text: &str, tip: &str| {
            ui.add_enabled(rx, egui::Button::new(text)).on_hover_text(tip).on_disabled_hover_text("Add a receiver first").clicked()
        };
        if item(ui, "🎯  Tune here", "Tune the selected receiver here") {
            self.click_tune(hz, false, false);
            ui.close();
        }
        if item(ui, "⭐  Add a memory…", "Tune here and save the receiver as a preset") {
            self.click_tune(hz, false, false);
            self.draft_from_receiver();
            self.channels.open = true;
            ui.close();
        }
        if item(ui, "🔬  What is this signal?", "Tune here and measure the signal in Identify") {
            self.click_tune(hz, false, false);
            self.start_analysis();
            ui.close();
        }
        if ui.button("📋  Copy the frequency").on_hover_text("In hertz").clicked() {
            ui.ctx().copy_text(format!("{hz:.0}"));
            ui.close();
        }
        match marker {
            Some(i) if ui.button("✖  Remove this marker").clicked() => {
                self.rig.markers.remove(i);
                ui.close();
            }
            None if ui.add_enabled(self.rig.markers.len() < MAX_MARKERS, egui::Button::new("📍  Set a marker here")).clicked() => {
                self.rig.markers.push(hz);
                ui.close();
            }
            _ => {}
        }
        ui.separator();
        ui.label(egui::RichText::new("Stations here").small().color(theme::TEXT_DIM));
        if self.channels.all.is_empty() {
            self.reload_channels();
        }
        let near: Vec<_> = self.channels.all.iter().filter(|p| p.range.is_none() && (p.hz - hz).abs() <= (p.bandwidth_hz / 2.0).max(2_500.0)).take(6).cloned().collect();
        #[cfg(not(target_arch = "wasm32"))]
        let broadcasts = self.eibi_on_air_at(hz);
        #[cfg(target_arch = "wasm32")]
        let broadcasts: Vec<String> = Vec::new();
        if near.is_empty() && broadcasts.is_empty() {
            ui.label(egui::RichText::new("None in your channel lists or the broadcast schedule").small().color(theme::TEXT_FAINT));
        }
        for p in near {
            if ui.button(format!("📻  {} · {}", p.name, p.group)).on_hover_text("Tune to this channel with its mode and filter").clicked() {
                self.apply_preset(&p);
                ui.close();
            }
        }
        for b in broadcasts {
            ui.label(egui::RichText::new(b).small());
        }
    }

    /// Peak hold, averaging and the marker list, for the strip under the waterfall.
    pub(crate) fn trace_controls(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.prefs.peak_hold, "Peak hold").on_hover_text("A second, orange line keeps the highest level each frequency has reached, so a short burst (a remote control, a data packet) stays visible after it is gone. Starts again when you retune.");
        #[cfg(not(target_arch = "wasm32"))]
        if !self.radioid.repeaters.is_empty() {
            let mut show = !self.prefs.hide_repeaters;
            if ui.checkbox(&mut show, "Repeater names").on_hover_text("The callsigns of the repeaters in view, in yellow over the waterfall").changed() {
                self.prefs.hide_repeaters = !show;
            }
        }
        if (self.prefs.peak_hold || self.prefs.spec.min_hold) && ui.small_button("Clear peaks").on_hover_text("Start the peak and min lines again from now").clicked() {
            self.rig.traces.peak.clear();
            self.rig.traces.min.clear();
        }
        ui.add(egui::Slider::new(&mut self.prefs.averaging, 1..=30).text("averaging").suffix(" frames"))
            .on_hover_text("Averages this many spectrum frames into the line: the noise gets smoother, so a weak steady signal stands out of it. Short bursts get flattened; use peak hold for those. 1 = off. The waterfall is not averaged.");
        if self.rig.markers.is_empty() {
            ui.label(egui::RichText::new("Right-click the spectrum for a marker").small().color(theme::TEXT_DIM));
        }
        let mut remove = None;
        for (i, &f) in self.rig.markers.iter().enumerate() {
            let (unit, off) = (self.prefs.spec.unit, self.prefs.spec.unit.offset(self.prefs.spec.cal_db));
            let level = self.level_at(f).map_or("off screen".into(), |d| format!("{:.0} {}", d + off, unit.label()));
            ui.label(egui::RichText::new(format!("M{}  {}  {level}", i + 1, fmt_hz(f))).monospace());
            if ui.small_button("✖").on_hover_text(format!("Remove marker M{}", i + 1)).clicked() {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            self.rig.markers.remove(i);
        }
        if self.rig.markers.len() > 1 {
            let d = self.rig.markers[1] - self.rig.markers[0];
            ui.label(egui::RichText::new(format!("M2−M1 {:+.1} kHz", d / 1e3)).small().color(theme::TEXT_DIM));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_floor_ignores_the_signals() {
        let mut db = vec![-100.0; 100];
        db[10..20].fill(-40.0);
        assert_eq!(noise_floor(&db), Some(-100.0));
        assert_eq!(noise_floor(&[]), None);
    }

    #[test]
    fn waterfall_history_stays_newest_first_when_the_ring_wraps() {
        let mut w = Waterfall::default();
        for i in 0..WF_ROWS + 5 {
            w.push_row(&[i as f32, 0.0], (0.0, (WF_ROWS + 5) as f32), 4096);
        }
        let (rgba, width, rows) = w.crop_rgba(0.0, 1.0).unwrap();
        assert_eq!((width, rows as usize), (2, WF_ROWS));
        let first = |r: usize| [rgba[r * 8], rgba[r * 8 + 1], rgba[r * 8 + 2]];
        let colour = |v: usize| theme::colormap(v as f32 / (WF_ROWS + 5) as f32).to_array();
        assert_eq!(first(0), colour(WF_ROWS + 4)[..3]);
        assert_eq!(first(WF_ROWS - 1), colour(5)[..3]);
    }

    #[test]
    fn average_and_peak_follow_frames_and_restart_on_retune() {
        let mut t = Traces::default();
        t.feed((100e6, 2e6), &[-100.0, -100.0], 4, 0.0);
        t.feed((100e6, 2e6), &[-60.0, -100.0], 4, 0.0);
        assert_eq!(t.avg, vec![-90.0, -100.0]); // a quarter of the way
        assert_eq!(t.peak, vec![-60.0, -100.0]);
        t.feed((100e6, 2e6), &[-100.0, -100.0], 4, 0.0);
        assert_eq!(t.peak[0], -60.0); // held
        assert_eq!(t.min, vec![-100.0, -100.0]);
        t.feed((100e6, 2e6), &[-100.0, -100.0], 4, 10.0);
        assert_eq!(t.peak[0], -70.0); // falls 10 dB a frame
        t.feed((101e6, 2e6), &[-80.0, -80.0], 4, 0.0);
        assert_eq!((t.avg.clone(), t.peak.clone()), (vec![-80.0; 2], vec![-80.0; 2])); // retuned: start again
    }

    #[test]
    fn ticks_are_round_numbers() {
        assert_eq!(tick_step(1e6, 10.0), 100e3);
        assert_eq!(tick_step(2.4e6, 10.0), 500e3);
        assert_eq!(tick_step(20e3, 8.0), 5e3);
        assert_eq!(tick_label(100_200_000.0, 100e3), "100.2");
        assert_eq!(tick_label(100_205_000.0, 5e3), "100.205");
    }
}
