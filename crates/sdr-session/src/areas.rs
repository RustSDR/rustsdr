//! Watch areas on the Map: a circle, a polygon or a corridor (a line with a width) the user draws,
//! and which drones and low aircraft are inside, reported once per entry (leaving and coming back
//! reports again). Positions are (latitude, longitude) in degrees.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    Circle { centre: (f64, f64), radius_m: f64 },
    Polygon { points: Vec<(f64, f64)> },
    /// A line with a width: inside within half the width of any of its segments.
    Corridor { points: Vec<(f64, f64)>, width_m: f64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub name: String,
    pub shape: Shape,
    /// Aircraft count only below this altitude (feet); drones always count.
    pub below_ft: f64,
}

/// Mean Earth radius, metres.
const R: f64 = 6_371_008.8;

/// Great-circle distance in metres.
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
    let (dla, dlo) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    2.0 * R * h.sqrt().min(1.0).asin()
}

/// `p` in metres east and north of `o` (equirectangular: good to well under a percent over the
/// tens of kilometres a watch area spans), across the date line too.
fn local(o: (f64, f64), p: (f64, f64)) -> (f64, f64) {
    let dlo = (p.1 - o.1 + 540.0).rem_euclid(360.0) - 180.0;
    (dlo.to_radians() * R * o.0.to_radians().cos(), (p.0 - o.0).to_radians() * R)
}

/// Distance in metres from the origin to the segment a–b (local metres).
fn to_segment(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (-(a.0 * dx + a.1 * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (a.0 + t * dx).hypot(a.1 + t * dy)
}

impl Shape {
    pub fn contains(&self, p: (f64, f64)) -> bool {
        match self {
            Shape::Circle { centre, radius_m } => distance_m(*centre, p) <= *radius_m,
            Shape::Polygon { points } => {
                // Ray casting east from `p`, in metres around it.
                let v: Vec<(f64, f64)> = points.iter().map(|&q| local(p, q)).collect();
                points.len() >= 3
                    && v.iter().zip(v.iter().cycle().skip(1)).filter(|(a, b)| (a.1 > 0.0) != (b.1 > 0.0) && a.0 + (b.0 - a.0) * (-a.1) / (b.1 - a.1) > 0.0).count() % 2
                        == 1
            }
            Shape::Corridor { points, width_m } => {
                let v: Vec<(f64, f64)> = points.iter().map(|&q| local(p, q)).collect();
                match v[..] {
                    [] => false,
                    [a] => a.0.hypot(a.1) <= width_m / 2.0,
                    _ => v.windows(2).any(|s| to_segment(s[0], s[1]) <= width_m / 2.0),
                }
            }
        }
    }
}

/// The (area, object) pairs inside at the last check.
#[derive(Default)]
pub struct Watch {
    inside: HashSet<(String, String)>,
}

impl Watch {
    /// `objects`: key, position and, for an aircraft, its altitude in feet (`None` for a drone,
    /// which always counts). Returns the (area index, key) pairs inside now that were not at the
    /// last check; a pair no longer inside, or no longer listed, is forgotten.
    pub fn check<'a>(&mut self, areas: &[Area], objects: impl IntoIterator<Item = (&'a str, (f64, f64), Option<f64>)>) -> Vec<(usize, String)> {
        let mut now = HashSet::new();
        let mut entered = Vec::new();
        for (key, pos, alt_ft) in objects {
            for (i, a) in areas.iter().enumerate() {
                if alt_ft.is_none_or(|ft| ft < a.below_ft) && a.shape.contains(pos) {
                    let pair = (a.name.clone(), key.to_string());
                    if !self.inside.contains(&pair) {
                        entered.push((i, key.to_string()));
                    }
                    now.insert(pair);
                }
            }
        }
        self.inside = now;
        entered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// About 1 km of latitude.
    const KM: f64 = 1.0 / 111.195;

    #[test]
    fn circle() {
        let c = Shape::Circle { centre: (55.0, 12.0), radius_m: 1000.0 };
        assert!(c.contains((55.0 + 0.99 * KM, 12.0)));
        assert!(!c.contains((55.0 + 1.01 * KM, 12.0)));
        assert!((distance_m((0.0, 0.0), (0.0, 1.0)) - 111_195.0).abs() < 1.0);
    }

    #[test]
    fn polygon_concave_and_across_the_date_line() {
        // An L: the notch at the top right is outside.
        let l = Shape::Polygon { points: vec![(0.0, 0.0), (0.0, 2.0), (1.0, 2.0), (1.0, 1.0), (2.0, 1.0), (2.0, 0.0)] };
        assert!(l.contains((0.5, 1.5)) && l.contains((1.5, 0.5)));
        assert!(!l.contains((1.5, 1.5)) && !l.contains((-0.1, 0.5)) && !l.contains((0.5, 2.1)));
        let d = Shape::Polygon { points: vec![(-1.0, 179.0), (-1.0, -179.0), (1.0, -179.0), (1.0, 179.0)] };
        assert!(d.contains((0.0, 179.9)) && d.contains((0.0, -179.5)) && !d.contains((0.0, 178.5)));
        assert!(!Shape::Polygon { points: vec![(0.0, 0.0), (1.0, 1.0)] }.contains((0.5, 0.5)));
    }

    #[test]
    fn corridor() {
        // A 200 m wide line north, then east.
        let c = Shape::Corridor { points: vec![(55.0, 12.0), (55.0 + 2.0 * KM, 12.0), (55.0 + 2.0 * KM, 12.05)], width_m: 200.0 };
        let east_m = |m: f64| m / 1000.0 * KM / 55f64.to_radians().cos();
        assert!(c.contains((55.0 + KM, 12.0 + east_m(90.0))));
        assert!(!c.contains((55.0 + KM, 12.0 + east_m(110.0))));
        assert!(c.contains((55.0 + 2.0 * KM - 0.09 * KM, 12.03)));
        assert!(!c.contains((55.0 - 0.11 * KM, 12.0)), "past the end");
        assert!(Shape::Corridor { points: vec![(55.0, 12.0)], width_m: 200.0 }.contains((55.0 + 0.09 * KM, 12.0)));
    }

    #[test]
    fn once_per_entry_and_aircraft_below_the_ceiling() {
        let areas = [Area { name: "field".into(), shape: Shape::Circle { centre: (55.0, 12.0), radius_m: 500.0 }, below_ft: 3000.0 }];
        let (inside, outside) = ((55.0, 12.0), (56.0, 12.0));
        let mut w = Watch::default();
        assert_eq!(w.check(&areas, [("drone", inside, None), ("high", inside, Some(5000.0)), ("low", inside, Some(1500.0))]), vec![(0, "drone".into()), (0, "low".into())]);
        assert!(w.check(&areas, [("drone", inside, None), ("low", inside, Some(1400.0))]).is_empty(), "still inside: not again");
        assert!(w.check(&areas, [("drone", outside, None)]).is_empty());
        assert_eq!(w.check(&areas, [("drone", inside, None)]), vec![(0, "drone".into())], "back in: again");
    }
}
