//! WGS84 geometry for the solvers: earth-centred coordinates, straight-line distances, a local
//! east-north-up frame, and great-circle azimuths (textbook formulas, e.g. Bowditch's American
//! Practical Navigator and any geodesy primer).

pub type LatLon = (f64, f64);

/// Speed of light in metres per microsecond.
pub const C_M_PER_US: f64 = 299.792_458;
const A: f64 = 6_378_137.0;
const F: f64 = 1.0 / 298.257_223_563;
const E2: f64 = F * (2.0 - F);
const R_MEAN: f64 = 6_371_008.8;

/// Earth-centred, earth-fixed coordinates (m) of a point on the ellipsoid.
pub fn ecef(p: LatLon) -> [f64; 3] {
    let (la, lo) = (p.0.to_radians(), p.1.to_radians());
    let n = A / (1.0 - E2 * la.sin().powi(2)).sqrt();
    [n * la.cos() * lo.cos(), n * la.cos() * lo.sin(), n * (1.0 - E2) * la.sin()]
}

/// Straight-line distance in metres: radio paths are lines of sight, or near enough.
pub fn distance_m(a: LatLon, b: LatLon) -> f64 {
    let (p, q) = (ecef(a), ecef(b));
    ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
}

/// `p` in the east-north-up frame at `o`, metres.
pub fn enu(o: LatLon, p: LatLon) -> [f64; 3] {
    let (a, b) = (ecef(o), ecef(p));
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let (la, lo) = (o.0.to_radians(), o.1.to_radians());
    [
        -lo.sin() * d[0] + lo.cos() * d[1],
        -la.sin() * lo.cos() * d[0] - la.sin() * lo.sin() * d[1] + la.cos() * d[2],
        la.cos() * lo.cos() * d[0] + la.cos() * lo.sin() * d[1] + la.sin() * d[2],
    ]
}

/// The point `e` metres east and `n` north of `o`, from the ellipsoid's radii of curvature there:
/// exact for small steps, which is all the solvers take (they re-centre on every step).
pub fn offset(o: LatLon, e: f64, n: f64) -> LatLon {
    let la = o.0.to_radians();
    let w = (1.0 - E2 * la.sin().powi(2)).sqrt();
    let (m, nn) = (A * (1.0 - E2) / w.powi(3), A / w);
    let lat = (o.0 + (n / m).to_degrees()).clamp(-89.999, 89.999);
    (lat, (o.1 + (e / (nn * la.cos().max(1e-6))).to_degrees() + 540.0).rem_euclid(360.0) - 180.0)
}

/// Great-circle azimuth from `a` towards `b`, degrees clockwise from true north.
pub fn azimuth(a: LatLon, b: LatLon) -> f64 {
    let (p1, p2, dl) = (a.0.to_radians(), b.0.to_radians(), (b.1 - a.1).to_radians());
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

/// The point `d` metres from `a` along azimuth `az` (degrees) on a sphere: for drawing and tests.
pub fn destination(a: LatLon, az: f64, d: f64) -> LatLon {
    let (p1, l1, th, dr) = (a.0.to_radians(), a.1.to_radians(), az.to_radians(), d / R_MEAN);
    let p2 = (p1.sin() * dr.cos() + p1.cos() * dr.sin() * th.cos()).asin();
    let l2 = l1 + (th.sin() * dr.sin() * p1.cos()).atan2(dr.cos() - p1.sin() * p2.sin());
    (p2.to_degrees(), (l2.to_degrees() + 540.0).rem_euclid(360.0) - 180.0)
}

/// `x` folded into -180..180.
pub fn wrap180(x: f64) -> f64 {
    (x + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_and_distances_agree() {
        let o = (55.6761, 12.5683);
        let p = destination(o, 60.0, 30_000.0);
        let v = enu(o, p);
        let flat = (v[0] * v[0] + v[1] * v[1]).sqrt();
        assert!((distance_m(o, p) - 30_000.0).abs() < 100.0, "{}", distance_m(o, p));
        assert!((v[0].atan2(v[1]).to_degrees() - 60.0).abs() < 0.2, "{v:?}");
        assert!(v[2] < 0.0 && (flat - 30_000.0).abs() < 100.0, "{v:?}");
        assert!((azimuth(o, p) - 60.0).abs() < 1e-6);
        let q = offset(o, 120.0, -80.0);
        let w = enu(o, q);
        assert!((w[0] - 120.0).abs() < 0.01 && (w[1] + 80.0).abs() < 0.01, "{w:?}");
        assert_eq!(wrap180(350.0), -10.0);
    }
}
