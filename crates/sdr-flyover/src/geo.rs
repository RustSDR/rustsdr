//! Earth-centred (ECEF) points and local East-North-Up frames. Every position in this crate is
//! ECEF metres, so slant distances are exact anywhere; ENU is only used to lay ground lattices.
// Ported from dopplertrack (geo.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

pub use sdr_dsp::geo::{ecef_to_geodetic, geodetic_to_ecef};

pub type P3 = [f64; 3];

pub fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dist2(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

pub fn dist(a: P3, b: P3) -> f64 {
    dist2(a, b).sqrt()
}

/// A local East-North-Up frame at a geodetic origin.
#[derive(Clone, Copy, Debug)]
pub struct Enu {
    origin: P3,
    /// Rows: east, north and up unit vectors in ECEF.
    r: [P3; 3],
}

impl Enu {
    pub fn new(lat: f64, lon: f64, alt: f64) -> Self {
        let (sl, cl) = lat.to_radians().sin_cos();
        let (so, co) = lon.to_radians().sin_cos();
        Self { origin: geodetic_to_ecef(lat, lon, alt), r: [[-so, co, 0.0], [-sl * co, -sl * so, cl], [cl * co, cl * so, sl]] }
    }

    pub fn to_enu(&self, p: P3) -> P3 {
        let d = sub(p, self.origin);
        self.r.map(|row| row[0] * d[0] + row[1] * d[1] + row[2] * d[2])
    }

    pub fn to_ecef(&self, e: P3) -> P3 {
        std::array::from_fn(|k| self.origin[k] + self.r[0][k] * e[0] + self.r[1][k] * e[1] + self.r[2][k] * e[2])
    }
}

/// Great-circle distance in metres between two latitude/longitude points.
pub fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let a = ((p2 - p1) / 2.0).sin().powi(2) + p1.cos() * p2.cos() * ((lon2 - lon1).to_radians() / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * a.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enu_round_trip_and_axes() {
        let f = Enu::new(40.0, -73.0, 0.0);
        let p = f.to_ecef([1000.0, 2000.0, 300.0]);
        let back = f.to_enu(p);
        assert!(dist(back, [1000.0, 2000.0, 300.0]) < 1e-6);
        // north of the origin is a higher latitude, east a larger longitude
        let (la, lo, _) = ecef_to_geodetic(f.to_ecef([0.0, 1000.0, 0.0])[0], f.to_ecef([0.0, 1000.0, 0.0])[1], f.to_ecef([0.0, 1000.0, 0.0])[2]);
        assert!(la > 40.0 && (lo + 73.0).abs() < 1e-9);
        assert!((haversine_m(40.0, -73.0, la, lo) - 1000.0).abs() < 5.0);
    }
}
