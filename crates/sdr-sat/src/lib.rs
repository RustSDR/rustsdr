//! Where a satellite is, from a TLE element set: SGP4 (via the `sgp4` crate) in TEME, rotated to the
//! Earth with Greenwich sidereal time, then WGS-84 latitude/longitude/altitude. Also the view from a
//! place on the ground (azimuth, elevation, range rate → Doppler) and pass prediction.
//! Times are Unix seconds (UTC). No I/O: the caller fetches and caches element sets.

use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

const C_KM_S: f64 = 299_792.458;
/// Earth rotation, rad/s.
const OMEGA_E: f64 = 7.292_115_9e-5;

pub mod catalogue;
pub mod doppler_fix;
pub mod sky;

pub const ISS_ID: u64 = 25544;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Geo {
    pub lat: f64,
    pub lon: f64,
    pub alt_km: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub azimuth: f64,
    pub elevation: f64,
    pub range_km: f64,
    /// Positive = moving away.
    pub range_rate_km_s: f64,
}

impl Look {
    /// Frequency heard on the ground for a downlink at `hz`.
    pub fn doppler(&self, hz: f64) -> f64 {
        hz * (1.0 - self.range_rate_km_s / C_KM_S)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pass {
    pub rise: f64,
    pub peak: f64,
    pub set: f64,
    pub max_elevation: f64,
}

pub struct Satellite {
    pub name: String,
    pub norad_id: u64,
    elements: sgp4::Elements,
    constants: sgp4::Constants,
}

/// Parses "NAME / line 1 / line 2" text (one or more satellites; the name line is optional).
pub fn parse_tle(text: &str) -> Vec<Satellite> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        let (name, l1, l2) = if lines[i].starts_with("1 ") && lines[i + 1].starts_with("2 ") {
            (None, lines[i], lines[i + 1])
        } else if i + 2 < lines.len() {
            i += 1;
            (
                Some(lines[i - 1].trim().to_string()),
                lines[i],
                lines[i + 1],
            )
        } else {
            break;
        };
        if let Ok(s) = Satellite::from_tle(name, l1, l2) {
            out.push(s);
        }
        i += 2;
    }
    out
}

fn datetime(unix: f64) -> sgp4::chrono::NaiveDateTime {
    let secs = unix.floor();
    sgp4::chrono::DateTime::from_timestamp(secs as i64, ((unix - secs) * 1e9) as u32)
        .unwrap_or_default()
        .naive_utc()
}

/// Greenwich mean sidereal time (rad) at `unix`.
fn gmst(unix: f64) -> f64 {
    sgp4::iau_epoch_to_sidereal_time(sgp4::julian_years_since_j2000(&datetime(unix)))
}

/// Azimuth (degrees clockwise from north) and elevation of the ECEF direction `d` from `observer`.
fn az_el(observer: Geo, d: [f64; 3]) -> (f64, f64) {
    let range = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let (la, lo) = (observer.lat.to_radians(), observer.lon.to_radians());
    let east = -lo.sin() * d[0] + lo.cos() * d[1];
    let north = -la.sin() * lo.cos() * d[0] - la.sin() * lo.sin() * d[1] + la.cos() * d[2];
    let up = la.cos() * lo.cos() * d[0] + la.cos() * lo.sin() * d[1] + la.sin() * d[2];
    (east.atan2(north).to_degrees().rem_euclid(360.0), (up / range).asin().to_degrees())
}

/// Radius of the geostationary orbit, km.
pub const GEO_RADIUS_KM: f64 = 42_164.17;

/// Azimuth and elevation (degrees) of a geostationary satellite at longitude `sat_lon` (east
/// positive) from `observer`, for pointing a dish or patch at it; below 0° it is out of sight.
pub fn geostationary_look(observer: Geo, sat_lon: f64) -> (f64, f64) {
    let (s, c) = sat_lon.to_radians().sin_cos();
    let o = ecef_of(observer);
    az_el(observer, [GEO_RADIUS_KM * c - o[0], GEO_RADIUS_KM * s - o[1], -o[2]])
}

fn ecef_of(geo: Geo) -> [f64; 3] {
    sdr_dsp::geo::geodetic_to_ecef(geo.lat, geo.lon, geo.alt_km * 1e3).map(|v| v / 1e3)
}

fn geo_of(p: [f64; 3]) -> Geo {
    let (lat, lon, alt) = sdr_dsp::geo::ecef_to_geodetic(p[0] * 1e3, p[1] * 1e3, p[2] * 1e3);
    Geo { lat, lon, alt_km: alt / 1e3 }
}

impl Satellite {
    pub fn from_tle(name: Option<String>, line1: &str, line2: &str) -> Result<Self, String> {
        let elements = sgp4::Elements::from_tle(name.clone(), line1.as_bytes(), line2.as_bytes())
            .map_err(|e| e.to_string())?;
        let constants = sgp4::Constants::from_elements(&elements).map_err(|e| e.to_string())?;
        Ok(Self {
            name: name.unwrap_or_else(|| elements.norad_id.to_string()),
            norad_id: elements.norad_id,
            elements,
            constants,
        })
    }

    /// Unix time of the element set; positions get less accurate the further from it.
    pub fn epoch_unix(&self) -> f64 {
        self.elements.datetime.and_utc().timestamp() as f64
    }

    /// Position and velocity in Earth-fixed coordinates (km, km/s).
    fn ecef(&self, unix: f64) -> Option<([f64; 3], [f64; 3])> {
        let t = self
            .elements
            .datetime_to_minutes_since_epoch(&datetime(unix))
            .ok()?;
        let p = self.constants.propagate(t).ok()?;
        let g = gmst(unix);
        let (c, s) = (g.cos(), g.sin());
        let r = [
            c * p.position[0] + s * p.position[1],
            -s * p.position[0] + c * p.position[1],
            p.position[2],
        ];
        let v = [
            c * p.velocity[0] + s * p.velocity[1] + OMEGA_E * r[1],
            -s * p.velocity[0] + c * p.velocity[1] - OMEGA_E * r[0],
            p.velocity[2],
        ];
        Some((r, v))
    }

    pub fn position(&self, unix: f64) -> Option<Geo> {
        self.ecef(unix).map(|(r, _)| geo_of(r))
    }

    /// Positions every `step_s` from `from` to `to`, for drawing the ground track.
    pub fn track(&self, from: f64, to: f64, step_s: f64) -> Vec<Geo> {
        let n = ((to - from) / step_s).max(0.0) as usize;
        (0..=n)
            .filter_map(|i| self.position(from + i as f64 * step_s))
            .collect()
    }

    /// Where a cross-track scanner's pixels land (latitude, longitude) on a spherical Earth: the
    /// line taken at `unix`, each `across` from −1 (the first pixel, right of the flight direction,
    /// as NOAA AVHRR/APT and Meteor MSU-MR scan) to +1 (the last, left), the scan swinging
    /// `half_angle_deg` either side of straight down. `None` for a pixel past the horizon; empty
    /// when the orbit cannot be computed.
    pub fn scan_line(&self, unix: f64, across: &[f64], half_angle_deg: f64) -> Vec<Option<(f64, f64)>> {
        let (Some(p), Some(q)) = (self.position(unix), self.position(unix + 1.0)) else { return Vec::new() };
        let (la, lo) = (p.lat.to_radians(), p.lon.to_radians());
        let (la2, dlo) = (q.lat.to_radians(), (q.lon - p.lon).to_radians());
        let heading = (dlo.sin() * la2.cos()).atan2(la.cos() * la2.sin() - la.sin() * la2.cos() * dlo.cos());
        let r = 6371.0;
        across
            .iter()
            .map(|&a| {
                let theta = (a.abs() * half_angle_deg).to_radians();
                // Earth-centre angle from nadir: sin(θ + γ) = (r + h)/r · sin θ.
                let s = (r + p.alt_km) / r * theta.sin();
                if s > 1.0 {
                    return None;
                }
                let gamma = s.asin() - theta;
                let bearing = heading + if a < 0.0 { PI / 2.0 } else { -PI / 2.0 };
                let lat = (la.sin() * gamma.cos() + la.cos() * gamma.sin() * bearing.cos()).asin();
                let lon = lo + (bearing.sin() * gamma.sin() * la.cos()).atan2(gamma.cos() - la.sin() * lat.sin());
                Some((lat.to_degrees(), ((lon + PI).rem_euclid(TAU) - PI).to_degrees()))
            })
            .collect()
    }

    /// How the satellite looks from `observer` at `unix`.
    pub fn look(&self, observer: Geo, unix: f64) -> Option<Look> {
        let (r, v) = self.ecef(unix)?;
        let o = ecef_of(observer);
        let d = [r[0] - o[0], r[1] - o[1], r[2] - o[2]];
        let range = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let (azimuth, elevation) = az_el(observer, d);
        Some(Look {
            azimuth,
            elevation,
            range_km: range,
            range_rate_km_s: (d[0] * v[0] + d[1] * v[1] + d[2] * v[2]) / range,
        })
    }

    /// Passes over `observer` that rise within `[from, from + hours]`.
    pub fn passes(&self, observer: Geo, from: f64, hours: f64) -> Vec<Pass> {
        let elev = |t: f64| self.look(observer, t).map_or(-90.0, |l| l.elevation);
        // Bisection for the horizon crossing between a (below) and b (above), or the reverse.
        let edge = |mut a: f64, mut b: f64| {
            let up = elev(b) > 0.0;
            for _ in 0..20 {
                let m = (a + b) / 2.0;
                if (elev(m) > 0.0) == up { b = m } else { a = m }
            }
            b
        };
        let step = 30.0;
        let end = from + hours * 3600.0;
        let mut out = Vec::new();
        let mut t = from;
        let mut prev = elev(t);
        let mut rise = (prev > 0.0).then_some(from);
        let mut peak = (prev, t);
        while t < end + 20.0 * 60.0 {
            let nt = t + step;
            let e = elev(nt);
            if prev <= 0.0 && e > 0.0 {
                if nt > end {
                    break;
                }
                rise = Some(edge(t, nt));
                peak = (e, nt);
            } else if e > 0.0 && e > peak.0 {
                peak = (e, nt);
            } else if prev > 0.0
                && e <= 0.0
                && let Some(r) = rise.take()
            {
                out.push(Pass {
                    rise: r,
                    peak: peak.1,
                    set: edge(nt, t),
                    max_elevation: peak.0,
                });
            }
            prev = e;
            t = nt;
        }
        out
    }
}

/// Ground points on the edge of the area that can see a satellite at `geo` (elevation ≥ 0°).
pub fn footprint(geo: Geo, points: usize) -> Vec<(f64, f64)> {
    let r = 6371.0;
    let ang = (r / (r + geo.alt_km.max(1.0))).acos();
    let (la, lo) = (geo.lat.to_radians(), geo.lon.to_radians());
    (0..points)
        .map(|i| {
            let b = TAU * i as f64 / points as f64;
            let lat = (la.sin() * ang.cos() + la.cos() * ang.sin() * b.cos()).asin();
            let lon = lo + (b.sin() * ang.sin() * la.cos()).atan2(ang.cos() - la.sin() * lat.sin());
            (
                lat.to_degrees(),
                ((lon + PI).rem_euclid(TAU) - PI).to_degrees(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geostationary_pointing() {
        let at = |lat: f64, lon: f64| Geo { lat, lon, alt_km: 0.0 };
        // Straight up under the satellite.
        assert!(geostationary_look(at(0.0, 25.0), 25.0).1 > 89.99);
        // The textbook spherical-Earth formula, 52° N and 19.2° of longitude west of the satellite:
        // elevation atan((cos G cos L − 0.1513) / √(1 − cos²G cos²L)) = 27.9°, azimuth
        // 180° − atan(tan G / sin L) = 156.2°; the ellipsoid moves them by well under 0.3°.
        let (az, el) = geostationary_look(at(52.0, 0.0), 19.2);
        assert!((az - 156.2).abs() < 0.3 && (el - 27.9).abs() < 0.3, "{az} {el}");
        // South of the equator the satellite is to the north; past about 81° of longitude away, out of sight.
        let (az, el) = geostationary_look(at(-34.0, 151.0), 143.5);
        assert!(az > 340.0 && el > 45.0, "{az} {el}");
        assert!(geostationary_look(at(0.0, 0.0), 85.0).1 < 0.0);
    }

    // The well-known ISS example element set (2008-09-20).
    const ISS: &str = "ISS (ZARYA)
1 25544U 98067A   08264.51782528 -.00002182  00000-0 -11606-4 0  2927
2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.72125391563537";

    #[test]
    fn iss_orbit_is_physical() {
        let sats = parse_tle(ISS);
        assert_eq!(sats.len(), 1);
        let s = &sats[0];
        assert_eq!((s.name.as_str(), s.norad_id), ("ISS (ZARYA)", ISS_ID));
        let t0 = s.epoch_unix();
        let mut max_lat: f64 = 0.0;
        for p in s.track(t0, t0 + 6000.0, 20.0) {
            assert!((300.0..450.0).contains(&p.alt_km), "{p:?}");
            max_lat = max_lat.max(p.lat.abs());
        }
        // Over one orbit the latitude reaches the inclination (51.64°).
        assert!((max_lat - 51.64).abs() < 0.3, "max lat {max_lat}");
        // Ground speed check: ~7.7 km/s orbital → ~4° of latitude/longitude change per minute near the equator.
        let (a, b) = (s.position(t0).unwrap(), s.position(t0 + 60.0).unwrap());
        let moved = ((a.lat - b.lat).powi(2) + (a.lon - b.lon).powi(2)).sqrt();
        assert!((2.0..6.0).contains(&moved), "moved {moved}°");
    }

    #[test]
    fn overhead_and_passes() {
        let s = &parse_tle(ISS)[0];
        let t = s.epoch_unix() + 1234.0;
        let below = s.position(t).unwrap();
        let ground = Geo {
            alt_km: 0.0,
            ..below
        };
        let l = s.look(ground, t).unwrap();
        assert!(l.elevation > 89.0, "{l:?}");
        assert!((l.range_km - below.alt_km).abs() < 1.0);
        // Overhead the range rate is ~0, so Doppler is tiny; minutes later it is receding.
        assert!(l.range_rate_km_s.abs() < 0.2, "{l:?}");
        let later = s.look(ground, t + 240.0).unwrap();
        assert!(later.range_rate_km_s > 3.0, "{later:?}");
        assert!((later.doppler(145.8e6) - 145.8e6) < -1_000.0);

        // From Copenhagen over a day: several passes, each under 12 minutes, peaks above the horizon.
        let cph = Geo {
            lat: 55.68,
            lon: 12.57,
            alt_km: 0.0,
        };
        let passes = s.passes(cph, s.epoch_unix(), 24.0);
        assert!((3..=8).contains(&passes.len()), "{passes:?}");
        for p in &passes {
            assert!(
                p.rise < p.peak && p.peak < p.set && p.set - p.rise < 12.0 * 60.0,
                "{p:?}"
            );
            assert!(p.max_elevation > 0.0 && p.max_elevation <= 90.0);
            assert!(s.look(cph, p.rise + 1.0).unwrap().elevation.abs() < 1.0);
        }
    }

    #[test]
    fn doppler_rises_then_falls_over_a_pass() {
        let s = &parse_tle(ISS)[0];
        let cph = Geo {
            lat: 55.68,
            lon: 12.57,
            alt_km: 0.0,
        };
        // A decent pass to sample Doppler across.
        let pass = s
            .passes(cph, s.epoch_unix(), 24.0)
            .into_iter()
            .find(|p| p.max_elevation > 20.0)
            .expect("a pass above 20°");
        let f0 = 137.9e6; // Meteor-M LRPT downlink
        let rise = s.look(cph, pass.rise + 20.0).unwrap();
        let set = s.look(cph, pass.set - 20.0).unwrap();
        // Approaching → range rate negative → heard above the real frequency; receding → below.
        assert!(rise.range_rate_km_s < 0.0 && rise.doppler(f0) > f0, "{rise:?}");
        assert!(set.range_rate_km_s > 0.0 && set.doppler(f0) < f0, "{set:?}");
        // Magnitude matches f0·v_r/c, and at VHF is a few kHz.
        let shift = rise.doppler(f0) - f0;
        let expect = -f0 * rise.range_rate_km_s / C_KM_S;
        assert!((shift - expect).abs() < 1.0, "{shift} vs {expect}");
        assert!((500.0..6_000.0).contains(&shift.abs()), "shift {shift} Hz");
    }

    #[test]
    fn footprint_ring() {
        let ring = footprint(
            Geo {
                lat: 0.0,
                lon: 0.0,
                alt_km: 420.0,
            },
            36,
        );
        assert_eq!(ring.len(), 36);
        // ~2,250 km radius ≈ 20° at the equator.
        assert!((ring[0].0 - 20.3).abs() < 0.5, "{:?}", ring[0]);
    }

    /// A scan line across the track: the middle pixel under the satellite, the ends ±55.4° out
    /// (ISS height: about 600 km), the first pixel on the right of the flight direction, which is
    /// east while it flies north. Too wide a scan sees past the horizon.
    #[test]
    fn scan_line_lands_across_the_track() {
        let s = &parse_tle(ISS)[0];
        let t0 = s.epoch_unix();
        // A moment flying north, near the equator.
        let t = (0..6000).map(|k| t0 + k as f64).find(|&t| {
            let (a, b) = (s.position(t).unwrap(), s.position(t + 1.0).unwrap());
            a.lat.abs() < 5.0 && b.lat > a.lat
        }).unwrap();
        let nadir = s.position(t).unwrap();
        let line = s.scan_line(t, &[-1.0, 0.0, 1.0], 55.4);
        let (right, mid, left) = (line[0].unwrap(), line[1].unwrap(), line[2].unwrap());
        assert!((mid.0 - nadir.lat).abs() < 1e-6 && (mid.1 - nadir.lon).abs() < 1e-6, "{mid:?} {nadir:?}");
        let km = |p: (f64, f64)| {
            let (dla, dlo) = ((p.0 - nadir.lat).to_radians(), (p.1 - nadir.lon).to_radians() * nadir.lat.to_radians().cos());
            6371.0 * (dla * dla + dlo * dlo).sqrt()
        };
        assert!((km(right) - km(left)).abs() < 20.0 && (500.0..800.0).contains(&km(right)), "{} {}", km(right), km(left));
        assert!(right.1 > nadir.lon && left.1 < nadir.lon, "{right:?} {left:?}");
        assert_eq!(s.scan_line(t, &[1.0], 80.0), [None]);
    }
}
