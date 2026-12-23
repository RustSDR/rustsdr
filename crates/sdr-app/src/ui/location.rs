//! Your location: typed in any common form, shown as a pin on the maps.

use eframe::egui::{self, Color32, Pos2, Stroke, Vec2};

/// "55.676, 12.568", "55.676 12.568", "55.676N 12.568E", "55°40'33\"N 12°34'05\"E" or a
/// Maidenhead locator ("JO65", "JO65hq", "JO65hq12") → (lat, lon).
pub(crate) fn parse(s: &str) -> Option<(f64, f64)> {
    let s = s.trim();
    if let Some(p) = maidenhead_parse(s) {
        return Some(p);
    }
    // Split into the two halves: at a comma, else after N/S, else at whitespace between numbers.
    let up = s.to_uppercase();
    let (a, b) = if let Some((a, b)) = up.split_once([',', ';']) {
        (a.to_string(), b.to_string())
    } else if let Some(i) = up.find(['N', 'S']) {
        (up[..=i].to_string(), up[i + 1..].to_string())
    } else {
        let mut it = up.split_whitespace();
        (it.next()?.to_string(), it.collect::<Vec<_>>().join(" "))
    };
    let (lat, lon) = (angle(&a, 'S')?, angle(&b, 'W')?);
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

/// One coordinate: decimal or degrees/minutes/seconds, negative if it ends in `neg` (S or W).
fn angle(s: &str, neg: char) -> Option<f64> {
    let s = s.trim();
    let sign = if s.starts_with('-') || s.ends_with(neg) { -1.0 } else { 1.0 };
    let nums: Vec<f64> = s
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|t| !t.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let v = match nums[..] {
        [d] => d,
        [d, m] => d + m / 60.0,
        [d, m, sec] => d + m / 60.0 + sec / 3600.0,
        _ => return None,
    };
    Some(sign * v)
}

/// The centre of a Maidenhead square (2, 4, 6 or 8 characters).
pub(crate) fn maidenhead_parse(s: &str) -> Option<(f64, f64)> {
    let c: Vec<char> = s.to_ascii_uppercase().chars().collect();
    if !matches!(c.len(), 2 | 4 | 6 | 8) {
        return None;
    }
    let (mut lon, mut lat, mut w, mut h) = (-180.0, -90.0, 360.0, 180.0);
    for (pair, (base, n)) in c.chunks(2).zip([('A', 18), ('0', 10), ('A', 24), ('0', 10)]) {
        let (x, y) = (pair[0] as i32 - base as i32, pair[1] as i32 - base as i32);
        if !(0..n).contains(&x) || !(0..n).contains(&y) {
            return None;
        }
        (w, h) = (w / n as f64, h / n as f64);
        lon += x as f64 * w;
        lat += y as f64 * h;
    }
    Some((lat + h / 2.0, lon + w / 2.0))
}

/// The 6-character Maidenhead locator of a position (what radio amateurs exchange).
pub(crate) fn maidenhead(lat: f64, lon: f64) -> String {
    let (x, y) = ((lon + 180.0).clamp(0.0, 359.9999), (lat + 90.0).clamp(0.0, 179.9999));
    let ch = |b: u8, v: f64| (b + v as u8) as char;
    [
        ch(b'A', x / 20.0),
        ch(b'A', y / 10.0),
        ch(b'0', (x % 20.0) / 2.0),
        ch(b'0', y % 10.0),
        ch(b'a', (x % 2.0) * 12.0),
        ch(b'a', (y % 1.0) * 24.0),
    ]
    .iter()
    .collect()
}

/// "55.67610° N, 12.56830° E"
pub(crate) fn format(lat: f64, lon: f64) -> String {
    format!(
        "{:.5}° {}, {:.5}° {}",
        lat.abs(),
        if lat < 0.0 { 'S' } else { 'N' },
        lon.abs(),
        if lon < 0.0 { 'W' } else { 'E' }
    )
}

/// A map pin whose tip is at `tip`.
pub(crate) fn paint_pin(painter: &egui::Painter, tip: Pos2) {
    let red = Color32::from_rgb(230, 57, 70);
    let head = tip - Vec2::new(0.0, 22.0);
    painter.circle_filled(tip, 3.0, Color32::from_black_alpha(90));
    painter.add(egui::Shape::convex_polygon(
        vec![head + Vec2::new(-7.5, 3.5), head + Vec2::new(7.5, 3.5), tip],
        red,
        Stroke::NONE,
    ));
    painter.circle(head, 9.0, red, Stroke::new(1.5, Color32::from_rgb(120, 20, 30)));
    painter.circle_filled(head, 3.5, Color32::WHITE);
    let galley = painter.layout_no_wrap("You".into(), egui::FontId::proportional(11.5), Color32::BLACK);
    let at = head + Vec2::new(12.0, -galley.size().y / 2.0);
    painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(2.0), 2.0, Color32::from_white_alpha(215));
    painter.galley(at, galley, Color32::BLACK);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Option<(f64, f64)>, b: (f64, f64)) -> bool {
        a.is_some_and(|a| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3)
    }

    #[test]
    fn every_form_parses() {
        assert!(near(parse("55.6761, 12.5683"), (55.6761, 12.5683)));
        assert!(near(parse("55.6761 12.5683"), (55.6761, 12.5683)));
        assert!(near(parse("-33.86, 151.21"), (-33.86, 151.21)));
        assert!(near(parse("55.6761N 12.5683E"), (55.6761, 12.5683)));
        assert!(near(parse("40.7128 N, 74.0060 W"), (40.7128, -74.006)));
        assert!(near(parse("55°40'34\"N 12°34'06\"E"), (55.67611, 12.56833)));
        assert!(near(parse("JO65hq"), (55.6875, 12.625)));
        assert!(near(parse("jo65"), (55.5, 13.0)));
        assert_eq!(parse("95, 10"), None);
        assert_eq!(parse("hello"), None);
        assert_eq!(maidenhead(55.6761, 12.5683), "JO65gq");
        assert_eq!(maidenhead(-33.86, 151.21), "QF56od");
    }
}
