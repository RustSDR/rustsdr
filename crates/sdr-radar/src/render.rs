//! Delay-Doppler map as an RGB image: Doppler left to right, delay bottom to top, colour from
//! the noise floor (median) to `span_db` above it.

use crate::Map;

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

impl Image {
    /// Marks map cell (delay, Doppler bin) with a small cross; cells outside are ignored.
    pub fn mark(&mut self, delay: f64, doppler: f64, rgb: [u8; 3]) {
        let (x, y) = (
            doppler.round() as i64,
            self.height as i64 - 1 - delay.round() as i64,
        );
        for (dx, dy) in [
            (0, 0),
            (-1, -1),
            (1, 1),
            (-1, 1),
            (1, -1),
            (-2, -2),
            (2, 2),
            (-2, 2),
            (2, -2),
        ] {
            let (px, py) = (x + dx, y + dy);
            if px >= 0 && py >= 0 && (px as usize) < self.width && (py as usize) < self.height {
                let i = (py as usize * self.width + px as usize) * 3;
                self.rgb[i..i + 3].copy_from_slice(&rgb);
            }
        }
    }
}

pub fn render(map: &Map, span_db: f32) -> Image {
    let mut sorted = map.power.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted
        .get(sorted.len() / 2)
        .copied()
        .unwrap_or(0.0)
        .max(1e-30);
    let (w, h) = (map.dopplers, map.delays);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for k in 0..w {
            let db = 10.0 * (map.at(h - 1 - y, k).max(1e-30) / floor).log10();
            rgb.extend(colour((db / span_db).clamp(0.0, 1.0)));
        }
    }
    Image {
        width: w,
        height: h,
        rgb,
    }
}

/// Black → blue → red → yellow → white.
fn colour(t: f32) -> [u8; 3] {
    const STOPS: [[f32; 3]; 5] = [
        [0., 0., 0.],
        [0., 0., 160.],
        [200., 0., 0.],
        [255., 220., 0.],
        [255., 255., 255.],
    ];
    let x = t * (STOPS.len() - 1) as f32;
    let i = (x as usize).min(STOPS.len() - 2);
    let f = x - i as f32;
    std::array::from_fn(|c| (STOPS[i][c] + (STOPS[i + 1][c] - STOPS[i][c]) * f) as u8)
}
