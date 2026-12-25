//! 🗻 3D spectrogram (Tools): the last waterfall rows as a surface, frequency across, time going
//! back and level up, coloured with the waterfall's colour map. Drag to turn and tilt it. Drawn
//! with egui's painter as one mesh, back to front, so it runs the same in the browser.

use super::spectrum_opts::Palette;
use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, Mesh, Pos2, Rect, RichText, Sense, Vec2};
use std::collections::VecDeque;

/// Points across and rows back: 128 × 64 quads is cheap to sort and draw every frame.
const COLS: usize = 128;
const ROWS: usize = 64;

pub(crate) struct Spectro3d {
    pub(crate) open: bool,
    /// Newest first, each max-pooled to `COLS` points.
    rows: VecDeque<Vec<f32>>,
    /// The tuning the rows show; a retune starts afresh.
    at: (f64, f64),
    /// Turn about the vertical axis and tilt towards the viewer (radians).
    yaw: f32,
    pitch: f32,
    /// Wheel zoom (1 = the whole surface fits) and where the zoomed view is centred, in points.
    zoom: f32,
    pan: Vec2,
}

impl Default for Spectro3d {
    fn default() -> Self {
        Self { open: false, rows: VecDeque::new(), at: (0.0, 0.0), yaw: -0.5, pitch: 0.6, zoom: 1.0, pan: Vec2::ZERO }
    }
}

impl Spectro3d {
    /// Adds a waterfall row taken at (centre, rate).
    pub(crate) fn feed(&mut self, at: (f64, f64), db: &[f32]) {
        if !self.open || db.is_empty() {
            return;
        }
        if at != self.at {
            self.rows.clear();
            self.at = at;
        }
        let n = db.len();
        let row = (0..COLS)
            .map(|i| {
                let a = (i * n / COLS).min(n - 1);
                db[a..((i + 1) * n / COLS).clamp(a + 1, n)].iter().copied().fold(f32::MIN, f32::max)
            })
            .collect();
        self.rows.push_front(row);
        self.rows.truncate(ROWS);
    }
}

/// The surface of `rows` (newest first) fitted into `rect`: one quad per pair of neighbouring
/// points, sorted far to near so nearer hills cover farther ones. Levels are scaled over `range`.
/// At `zoom` 1 the surface fits `rect`; larger draws it bigger about `rect`'s centre moved by `pan`.
pub(crate) fn surface(rows: &VecDeque<Vec<f32>>, (yaw, pitch): (f32, f32), (zoom, pan): (f32, Vec2), rect: Rect, (lo, hi): (f32, f32), palette: Palette) -> Mesh {
    let mut mesh = Mesh::default();
    let (nr, nc) = (rows.len(), rows.front().map_or(0, Vec::len));
    if nr < 2 || nc < 2 {
        return mesh;
    }
    let (sy, cy, sp, cp) = (yaw.sin(), yaw.cos(), pitch.sin(), pitch.cos());
    let t_of = |v: f32| ((v - lo) / (hi - lo).max(1e-3)).clamp(0.0, 1.0);
    // World: x across (frequency), z back (time, newest at the front), y up (level); all in -0.5..0.5.
    // Turned by yaw about y, then tilted by pitch about x; returns screen x, y and depth.
    let project = |c: usize, r: usize| {
        let (x, z, y) = (c as f32 / (nc - 1) as f32 - 0.5, r as f32 / (nr - 1) as f32 - 0.5, (t_of(rows[r][c]) - 0.5) * 0.5);
        let (x1, z1) = (x * cy - z * sy, x * sy + z * cy);
        (x1, y * cp + z1 * sp, z1 * cp - y * sp)
    };
    // Turned, the box spans at most ±0.71 across and ±(0.71 + 0.25) up: every corner stays in `rect`.
    let scale = (rect.width() / 1.42).min(rect.height() / 1.92) * zoom;
    let pts: Vec<(Pos2, f32, Color32)> = (0..nr)
        .flat_map(|r| (0..nc).map(move |c| (r, c)))
        .map(|(r, c)| {
            let (x, y, d) = project(c, r);
            // Farther rows a little darker, for depth.
            let col = palette.colour(t_of(rows[r][c])).gamma_multiply(1.0 - 0.35 * (d + 0.75).clamp(0.0, 1.5) / 1.5);
            (rect.center() + pan + Vec2::new(x * scale, -y * scale), d, col)
        })
        .collect();
    let mut quads: Vec<(f32, usize, usize)> = (0..nr - 1)
        .flat_map(|r| (0..nc - 1).map(move |c| (r, c)))
        .map(|(r, c)| {
            let i = r * nc + c;
            ((pts[i].1 + pts[i + 1].1 + pts[i + nc].1 + pts[i + nc + 1].1) / 4.0, r, c)
        })
        .collect();
    quads.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, r, c) in quads {
        let base = mesh.vertices.len() as u32;
        for i in [r * nc + c, r * nc + c + 1, (r + 1) * nc + c + 1, (r + 1) * nc + c] {
            mesh.colored_vertex(pts[i].0, pts[i].2);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    mesh
}

impl App {
    pub(crate) fn spectro3d_frame(&mut self, ctx: &egui::Context) {
        if !self.spectro3d.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "spectro3d", "🗻  3D spectrogram", &mut open, [900.0, 600.0], |app, ui| app.spectro3d_body(ui));
        self.spectro3d.open = open;
        if !open {
            self.spectro3d.rows.clear();
        }
    }

    fn spectro3d_body(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.spectro3d;
        let (c, rate) = s.at;
        ui.horizontal_wrapped(|ui| {
            if rate > 0.0 {
                ui.label(RichText::new(format!("{:.3} – {:.3} MHz", (c - rate / 2.0) / 1e6, (c + rate / 2.0) / 1e6)).strong());
            }
            ui.label(RichText::new(format!("Frequency across, time going back, level up: {} rows, newest at the front", s.rows.len())).color(theme::TEXT_DIM));
            ui.label(RichText::new("ℹ").color(theme::TEXT_FAINT)).on_hover_text(
                "Drag to turn and tilt it, hold Space and drag to move it, scroll to zoom where the pointer is, double-click to reset. Rows come at the waterfall's pace (Settings › Display › Waterfall).",
            );
        });
        let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let d = resp.drag_delta();
        // Space + drag moves the view, as it pans the spectrum; the release is then not a tap.
        let space = ui.input(|i| i.key_down(egui::Key::Space)) && !ui.ctx().egui_wants_keyboard_input();
        if space {
            ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        if space && resp.dragged() {
            s.pan += d;
            self.rig.space_panned = true;
        } else {
            s.yaw += d.x * 0.01;
            s.pitch = (s.pitch + d.y * 0.01).clamp(0.05, 1.5);
        }
        let area = resp.rect.shrink(20.0);
        if let Some(at) = resp.hover_pos() {
            // Wheel or pinch; the point under the pointer stays put.
            let k = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y / 300.0).exp());
            if k != 1.0 {
                let z = (s.zoom * k).clamp(1.0, 20.0);
                let off = at - area.center();
                s.pan = if z == 1.0 { Vec2::ZERO } else { off - (off - s.pan) * (z / s.zoom) };
                s.zoom = z;
            }
        }
        if resp.double_clicked() {
            (s.yaw, s.pitch, s.zoom, s.pan) = (-0.5, 0.6, 1.0, Vec2::ZERO);
        }
        painter.rect_filled(resp.rect, 0.0, Color32::from_rgb(12, 14, 20));
        let range = self.rig.plot_range.unwrap_or(self.rig.db_range);
        painter.add(surface(&s.rows, (s.yaw, s.pitch), (s.zoom, s.pan), area, range, self.prefs.spec.palette));
        if s.rows.is_empty() {
            painter.text(resp.rect.center(), egui::Align2::CENTER_CENTER, "Waiting for the spectrum… (start the radio)", egui::FontId::proportional(14.0), theme::TEXT_DIM.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_pooled_kept_and_cleared_on_retune() {
        let mut s = Spectro3d { open: true, ..Default::default() };
        let mut db = vec![-100.0f32; 1024];
        db[517] = -40.0;
        s.feed((100e6, 2e6), &db);
        assert_eq!(s.rows[0].len(), COLS);
        assert_eq!(s.rows[0][64], -40.0, "a one-bin peak survives pooling");
        for _ in 0..ROWS + 5 {
            s.feed((100e6, 2e6), &db);
        }
        assert_eq!(s.rows.len(), ROWS);
        s.feed((101e6, 2e6), &db[..10]);
        assert_eq!(s.rows.len(), 1, "a retune starts afresh");
        assert_eq!(s.rows[0].len(), COLS, "fewer bins than columns still fill every column");
        let mut closed = Spectro3d::default();
        closed.feed((100e6, 2e6), &db);
        assert!(closed.rows.is_empty(), "nothing is kept while the view is closed");
    }

    #[test]
    fn surface_fits_its_rect_and_draws_far_before_near() {
        let rows: VecDeque<Vec<f32>> = (0..4).map(|r| (0..5).map(|c| -100.0 + 10.0 * (r + c) as f32).collect()).collect();
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(400.0, 300.0));
        for yaw in [-2.0f32, -0.5, 0.0, 1.0, 3.0] {
            let m = surface(&rows, (yaw, 0.6), (1.0, Vec2::ZERO), rect, (-100.0, -30.0), Palette::Classic);
            assert_eq!((m.vertices.len(), m.indices.len()), (3 * 4 * 4, 3 * 4 * 6));
            assert!(m.vertices.iter().all(|v| rect.contains(v.pos)), "yaw {yaw}");
        }
        // Seen from the front (no turn, tilted), the newest row (front, lower on screen) is drawn last.
        let m = surface(&rows, (0.0, 0.6), (1.0, Vec2::ZERO), rect, (-100.0, -30.0), Palette::Classic);
        let first_y = m.vertices[..4].iter().map(|v| v.pos.y).sum::<f32>();
        let last_y = m.vertices[m.vertices.len() - 4..].iter().map(|v| v.pos.y).sum::<f32>();
        assert!(last_y > first_y, "{first_y} {last_y}");
        // Zoomed twice about a moved centre, every point is twice as far from that centre.
        let pan = Vec2::new(30.0, -10.0);
        let z = surface(&rows, (0.0, 0.6), (2.0, pan), rect, (-100.0, -30.0), Palette::Classic);
        for (a, b) in m.vertices.iter().zip(&z.vertices) {
            assert!(((b.pos - rect.center() - pan) - (a.pos - rect.center()) * 2.0).length() < 1e-3);
        }
        assert!(surface(&VecDeque::from(vec![vec![0.0; 5]]), (0.0, 0.6), (1.0, Vec2::ZERO), rect, (-100.0, 0.0), Palette::Classic).is_empty());
    }
}
