//! Bistatic geometry (Willis, *Bistatic Radar*): bistatic range R_tx + R_rx − L and Doppler
//! −(1/λ)·d/dt(R_tx + R_rx), with positions in WGS-84 ECEF; plus the expected range and
//! Doppler of an ADS-B aircraft.

use crate::C;
use sdr_ch_adsb::Aircraft;

pub type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// Geodetic position: degrees, degrees, metres above the WGS-84 ellipsoid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geo {
    pub lat: f64,
    pub lon: f64,
    pub alt_m: f64,
}

impl Geo {
    /// Parses "lat,lon[,alt_m]".
    pub fn parse(s: &str) -> Option<Geo> {
        let v: Vec<f64> = s
            .split(',')
            .map(|p| p.trim().parse().ok())
            .collect::<Option<_>>()?;
        match v[..] {
            [lat, lon] => Some(Geo {
                lat,
                lon,
                alt_m: 0.0,
            }),
            [lat, lon, alt_m] => Some(Geo { lat, lon, alt_m }),
            _ => None,
        }
    }

    pub fn ecef(&self) -> V3 {
        sdr_dsp::geo::geodetic_to_ecef(self.lat, self.lon, self.alt_m)
    }

    /// East/north/up vector at this point, in ECEF.
    pub fn enu_to_ecef(&self, e: f64, n: f64, u: f64) -> V3 {
        let (la, lo) = (self.lat.to_radians(), self.lon.to_radians());
        [
            -lo.sin() * e - la.sin() * lo.cos() * n + la.cos() * lo.cos() * u,
            lo.cos() * e - la.sin() * lo.sin() * n + la.cos() * lo.sin() * u,
            la.cos() * n + la.sin() * u,
        ]
    }
}

/// Bistatic range (m) and Doppler (Hz) of a target at `pos` moving at `vel` (m/s), Cartesian.
pub fn bistatic(tx: V3, rx: V3, pos: V3, vel: V3, freq_hz: f64) -> (f64, f64) {
    let (a, b) = (sub(pos, tx), sub(pos, rx));
    let range = norm(a) + norm(b) - norm(sub(rx, tx));
    let rate = dot(vel, a) / norm(a) + dot(vel, b) / norm(b);
    (range, -rate * freq_hz / C)
}

/// Expected bistatic range and Doppler of an aircraft; `None` without a position and altitude.
/// shortcut: barometric altitude is taken as height above the ellipsoid (tens of metres off; below a range bin at FM/DAB rates).
pub fn expected(tx: Geo, rx: Geo, a: &Aircraft, freq_hz: f64) -> Option<(f64, f64)> {
    let g = Geo {
        lat: a.lat?,
        lon: a.lon?,
        alt_m: a.altitude_ft? as f64 * 0.3048,
    };
    let speed = a.speed_kt.unwrap_or(0.0) * 1852.0 / 3600.0;
    let trk = a.track_deg.unwrap_or(0.0).to_radians();
    let up = a.vrate_fpm.unwrap_or(0) as f64 * 0.3048 / 60.0;
    let vel = g.enu_to_ecef(speed * trk.sin(), speed * trk.cos(), up);
    Some(bistatic(tx.ecef(), rx.ecef(), g.ecef(), vel, freq_hz))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_geometry_by_hand() {
        // Tx at the origin, Rx 10 km east, target 5 km east and 5 km north flying north at 100 m/s.
        // R_tx = R_rx = √(5000² + 5000²) = 7071.068 m → bistatic range 2·7071.068 − 10000 = 4142.136 m.
        // d/dt(R_tx + R_rx) = 2 · 100 · 5000/7071.068 = 141.421 m/s → Doppler −141.421 / λ,
        // λ = c / 100 MHz = 2.99792458 m → −47.173 Hz.
        let (r, f) = bistatic(
            [0.0; 3],
            [10_000.0, 0.0, 0.0],
            [5_000.0, 5_000.0, 0.0],
            [0.0, 100.0, 0.0],
            100e6,
        );
        assert!((r - 4142.136).abs() < 1e-3, "{r}");
        assert!((f + 47.173).abs() < 1e-3, "{f}");
    }

    #[test]
    fn ecef_by_hand() {
        // On the equator at 0°E, the ECEF x is the semi-major axis plus height.
        assert_eq!(
            Geo {
                lat: 0.0,
                lon: 0.0,
                alt_m: 100.0
            }
            .ecef(),
            [6_378_237.0, 0.0, 0.0]
        );
        // At the pole z is the semi-minor axis b = 6356752.314 m.
        let p = Geo {
            lat: 90.0,
            lon: 0.0,
            alt_m: 0.0,
        }
        .ecef();
        assert!((p[2] - 6_356_752.314).abs() < 1e-3, "{p:?}");
    }

    #[test]
    fn aircraft_overhead_the_receiver() {
        // Tx 30 km due west of Rx (on the equator, 1° of longitude = 111.32 km, so 0.2695°);
        // aircraft at 10 000 ft (3048 m) straight above Rx, flying east at 400 kt.
        let tx = Geo {
            lat: 0.0,
            lon: -0.269_495,
            alt_m: 0.0,
        };
        let rx = Geo {
            lat: 0.0,
            lon: 0.0,
            alt_m: 0.0,
        };
        let a = Aircraft {
            lat: Some(0.0),
            lon: Some(0.0),
            altitude_ft: Some(10_000),
            speed_kt: Some(400.0),
            track_deg: Some(90.0),
            ..Default::default()
        };
        let (r, f) = expected(tx, rx, &a, 100e6).unwrap();
        // L = 30 000 m; R_rx = 3048 m; Tx sits 30000²/(2·6378 km) = 70.6 m below Rx's horizon, so
        // R_tx = √(30000² + 3118.6²) = 30161.7 m → range 30161.7 + 3048 − 30000 = 3209.7 m.
        // Rate: v · û_tx = 205.78 · 30000/30161.7 = 204.68 m/s (û_rx is vertical) → −68.27 Hz.
        assert!((r - 3209.7).abs() < 2.0, "{r}");
        assert!((f + 68.27).abs() < 0.05, "{f}");
    }
}
