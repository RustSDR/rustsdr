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
        let (r, resp) = ui.allocate_exact_size(size, sense);
        let k = size / self.size.max(Vec2::splat(1.0));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        for (at, t) in &self.tiles {
            let px = Rect::from_min_size(r.min + at.min.to_vec2() * k, at.size() * k);
            ui.painter().image(t.id(), px, uv, Color32::WHITE);
        }
        resp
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
}
