//! WGS-84 geodetic (degrees, metres) ↔ ECEF (metres).

const A: f64 = 6_378_137.0; // semi-major axis
const F: f64 = 1.0 / 298.257_223_563; // flattening
const E2: f64 = F * (2.0 - F);

/// WGS-84 geodetic (degrees, metres) to ECEF metres.
pub fn geodetic_to_ecef(lat: f64, lon: f64, alt: f64) -> [f64; 3] {
    let (sl, cl) = lat.to_radians().sin_cos();
    let (so, co) = lon.to_radians().sin_cos();
    let n = A / (1.0 - E2 * sl * sl).sqrt();
    [(n + alt) * cl * co, (n + alt) * cl * so, (n * (1.0 - E2) + alt) * sl]
}

/// ECEF metres to WGS-84 latitude, longitude (degrees) and height (metres). Fixed-point iteration
/// on the latitude: five rounds converge to < 1e-11° from the ground up to geostationary height.
pub fn ecef_to_geodetic(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    let r = (x * x + y * y).sqrt();
    let mut lat = z.atan2(r);
    let mut n = A;
    for _ in 0..5 {
        n = A / (1.0 - E2 * lat.sin().powi(2)).sqrt();
        lat = (z + E2 * n * lat.sin()).atan2(r);
    }
    (lat.to_degrees(), y.atan2(x).to_degrees(), r / lat.cos() - n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_ground_to_geostationary() {
        for alt in [-100.0, 0.0, 30_000.0, 400_000.0, 20_200_000.0, 35_786_000.0] {
            for lat in [-89.5, -45.0, 0.0, 12.3, 60.0, 89.9] {
                for lon in [-179.9, -30.0, 0.0, 135.0] {
                    let e = geodetic_to_ecef(lat, lon, alt);
                    let (la, lo, al) = ecef_to_geodetic(e[0], e[1], e[2]);
                    assert!((la - lat).abs() < 1e-9 && (lo - lon).abs() < 1e-9 && (al - alt).abs() < 1e-6, "{lat} {lon} {alt}: {la} {lo} {al}");
                }
            }
        }
    }
}
