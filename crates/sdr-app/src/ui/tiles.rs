//! A picture larger than the GPU's largest texture (a long fax chart, a whole satellite pass),
//! kept as a grid of textures and drawn as one image.

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Response, Sense, TextureHandle, TextureOptions, Vec2};

#[derive(Default)]
pub(crate) struct Tiles {
    /// Each tile's place in the picture, in pixels, and its texture.
    tiles: Vec<(Rect, TextureHandle)>,
    size: Vec2,
}

impl Tiles {
    /// Uploads `img`, reusing the textures of the same tiles from the last call.
    pub(crate) fn set(&mut self, ctx: &egui::Context, name: &str, img: &ColorImage) {
        let side = ctx.input(|i| i.max_texture_side).max(64);
        let [w, h] = img.resolution();
        let mut old = std::mem::take(&mut self.tiles).into_iter();
        for y in (0..h).step_by(side) {
            for x in (0..w).step_by(side) {
                let (tw, th) = (side.min(w - x), side.min(h - y));
                let part = img.region_by_pixels([x, y], [tw, th]);
                let at = Rect::from_min_size(Pos2::new(x as f32, y as f32), Vec2::new(tw as f32, th as f32));
                let tex = match old.next() {
                    Some((_, mut t)) => {
                        t.set(part, TextureOptions::LINEAR);
                        t
                    }
                    None => ctx.load_texture(format!("{name} {x},{y}"), part, TextureOptions::LINEAR),
                };
                self.tiles.push((at, tex));
            }
        }
        self.size = Vec2::new(w as f32, h as f32);
    }

    /// The picture's size in pixels; zero before the first `set`.
    pub(crate) fn size(&self) -> Vec2 {
        self.size
    }

    /// Draws the whole picture scaled to `size`.
    pub(crate) fn show(&self, ui: &mut egui::Ui, size: Vec2, sense: Sense) -> Response {
        self.show_turned(ui, size, sense, false)
    }

    /// The same, turned 180° when `turned`.
    pub(crate) fn show_turned(&self, ui: &mut egui::Ui, size: Vec2, sense: Sense, turned: bool) -> Response {
        let (r, resp) = ui.allocate_exact_size(size, sense);
        let k = size / self.size.max(Vec2::splat(1.0));
        let (a, b) = if turned { (Pos2::new(1.0, 1.0), Pos2::ZERO) } else { (Pos2::ZERO, Pos2::new(1.0, 1.0)) };
        let uv = Rect::from_min_max(a, b);
        for (at, t) in &self.tiles {
            let min = if turned { r.max - at.max.to_vec2() * k } else { r.min + at.min.to_vec2() * k };
            ui.painter().image(t.id(), Rect::from_min_size(min, at.size() * k), uv, Color32::WHITE);
        }
        resp
    }

    /// Columns `cols` (pixels) of the picture bent onto a map, as meshes to paint: `line(y, xs)`
    /// gives where the pixels `xs` of row `y` lie (latitude, longitude; `None` off the Earth),
    /// `screen` where a place is on the screen. Cells off the Earth or across the date line are
    /// left out.
    pub(crate) fn warp(
        &self,
        cols: (f32, f32),
        line: impl Fn(f32, &[f32]) -> Vec<Option<(f64, f64)>>,
        screen: impl Fn(f64, f64) -> Pos2,
    ) -> Vec<egui::Mesh> {
        const NX: usize = 24;
        let mut out = Vec::new();
        for (r, tex) in &self.tiles {
            let (x0, x1) = (r.min.x.max(cols.0), r.max.x.min(cols.1));
            if x1 <= x0 {
                continue;
            }
            let ny = ((r.height() / 16.0).ceil() as usize).clamp(1, 256);
            let xs: Vec<f32> = (0..=NX).map(|i| x0 + (x1 - x0) * i as f32 / NX as f32).collect();
            let mut mesh = egui::Mesh::with_texture(tex.id());
            let mut geo = Vec::with_capacity((ny + 1) * (NX + 1));
            for j in 0..=ny {
                let y = r.min.y + r.height() * j as f32 / ny as f32;
                let row = line(y, &xs);
                for (i, &x) in xs.iter().enumerate() {
                    let g = row.get(i).copied().flatten();
                    geo.push(g);
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: g.map_or(Pos2::ZERO, |(la, lo)| screen(la, lo)),
                        uv: Pos2::new((x - r.min.x) / r.width(), (y - r.min.y) / r.height()),
                        color: Color32::from_white_alpha(230),
                    });
                }
            }
            let k = |i: usize, j: usize| (j * (NX + 1) + i) as u32;
            for j in 0..ny {
                for i in 0..NX {
                    let q = [k(i, j), k(i + 1, j), k(i, j + 1), k(i + 1, j + 1)];
                    let lons: Option<Vec<f64>> = q.iter().map(|&v| geo[v as usize].map(|g| g.1)).collect();
                    if let Some(l) = lons
                        && l.iter().fold(f64::MIN, |a, &b| a.max(b)) - l.iter().fold(f64::MAX, |a, &b| a.min(b)) < 180.0
                    {
                        mesh.add_triangle(q[0], q[1], q[2]);
                        mesh.add_triangle(q[1], q[3], q[2]);
                    }
                }
            }
            out.push(mesh);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tall_picture_is_split_at_the_texture_limit() {
        let ctx = eframe::egui::Context::default();
        let side = ctx.input(|i| i.max_texture_side);
        let img = eframe::egui::ColorImage::from_gray([side + 32, 2 * side + 10], &vec![128; (side + 32) * (2 * side + 10)]);
        let mut t = super::Tiles::default();
        t.set(&ctx, "fax", &img);
        assert_eq!(t.tiles.len(), 6, "2 columns × 3 rows");
        assert!(t.tiles.iter().all(|(r, _)| r.width() <= side as f32 && r.height() <= side as f32));
        assert_eq!(t.size(), eframe::egui::Vec2::new((side + 32) as f32, (2 * side + 10) as f32));
        // A smaller picture next time reuses the first textures and drops the rest.
        t.set(&ctx, "fax", &eframe::egui::ColorImage::from_gray([10, 10], &[0; 100]));
        assert_eq!(t.tiles.len(), 1);
    }

    #[test]
    fn a_picture_bends_onto_the_map() {
        let ctx = eframe::egui::Context::default();
        let mut t = super::Tiles::default();
        t.set(&ctx, "wx", &eframe::egui::ColorImage::from_gray([100, 64], &[128; 6400]));
        let screen = |la: f64, lo: f64| eframe::egui::Pos2::new(lo as f32, -la as f32);
        // Row y at latitude 60 − y/10, column x at longitude x/10.
        let flat = |y: f32, xs: &[f32]| xs.iter().map(|&x| Some((60.0 - y as f64 / 10.0, x as f64 / 10.0))).collect();
        let m = t.warp((0.0, 100.0), flat, screen);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].indices.len(), 4 * 24 * 6, "4 rows of 24 cells, two triangles each");
        let v = &m[0].vertices;
        assert_eq!((v[0].pos, v[0].uv), (eframe::egui::Pos2::new(0.0, -60.0), eframe::egui::Pos2::ZERO));
        // Off the Earth past column 50, and across the date line between rows 32 and 48: those
        // cells go.
        let cut = |y: f32, xs: &[f32]| xs.iter().map(|&x| (x <= 50.0).then(|| (0.0, if y > 32.0 { -175.0 } else { 170.0 } + x as f64 / 10.0))).collect();
        let m = t.warp((0.0, 100.0), cut, screen);
        assert_eq!(m[0].indices.len(), 3 * 12 * 6);
        assert!(t.warp((200.0, 300.0), flat, screen).is_empty(), "columns outside the picture");
    }
}
