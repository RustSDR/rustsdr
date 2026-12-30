//! The receiver's own position from the Doppler curves of low-orbit satellites with known orbits,
//! the textbook Transit/Argos method run the other way round.
//!
//! Model: each measured frequency is f₀(1 − ṙ/c) + b, where ṙ is the range rate from the receiver
//! to the satellite (SGP4 position and velocity in Earth-fixed coordinates, so the Earth's rotation
//! is in it, and the satellite taken where it was a light-time earlier), f₀ the satellite's mean
//! measured frequency and b one offset per satellite. The offset holds both the transmitter's own
//! error (its nominal frequency is only nominal) and the receiver's clock error times the
//! frequency; the two cannot be told apart from Doppler alone, so they are not split.
//!
//! The offsets are linear: for any trial position each is the mean misfit of its satellite, which
//! leaves a search over latitude and longitude only (the height is given). A grid over the first
//! satellite's footprint (50 km steps, points that cannot see every measurement left out) finds
//! the basins; Levenberg-Marquardt refines each. One pass fits equally well either side of the
//! ground track (the Earth's rotation tells them apart only by some ten Hz at VHF, less than an
//! element set's own errors make), so both mirror solutions come back until a second pass or
//! satellite settles it.
//! The ellipse is the 95 % one of the fit's covariance, scaled by the residual.

use crate::{C_KM_S, Geo, Satellite, ecef_of};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;

/// One frequency measurement of a satellite's carrier (the `sat_doppler` event).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SatDoppler {
    pub norad: u64,
    pub name: String,
    pub unix_s: f64,
    pub freq_hz: f64,
    pub snr_db: f32,
}

/// An error ellipse: semi-axes (m, 95 %) and the major axis' bearing (degrees from north).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ellipse {
    pub semi_major_m: f64,
    pub semi_minor_m: f64,
    pub angle_deg: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    pub ellipse: Ellipse,
    pub method: String,
    pub sats: Vec<String>,
    /// RMS misfit of the measurements.
    pub residual_hz: f64,
}

pub const METHOD: &str = "satellite Doppler";
const R_EARTH_M: f64 = 6_371_000.0;
/// Reported for a direction the measurements do not constrain at all.
const UNBOUNDED_M: f64 = 20_000_000.0;
/// A mirror solution is kept while its misfit stays within this factor of the best plus
/// [`MODEL_ERR`] of the frequency: the Doppler error an element set's kilometre-level errors make,
/// which real passes carry and synthetic ones do not.
const KEEP: f64 = 3.0;
const MODEL_ERR: f64 = 1e-7;

struct Row {
    sat: usize,
    r: [f64; 3],
    v: [f64; 3],
    f: f64,
}

struct Problem {
    rows: Vec<Row>,
    f0: Vec<f64>,
    alt_km: f64,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The point `north_m`, `east_m` from (lat, lon) on a sphere.
fn offset(lat: f64, lon: f64, north_m: f64, east_m: f64) -> (f64, f64) {
    let d = north_m.hypot(east_m) / R_EARTH_M;
    let b = east_m.atan2(north_m);
    let (la, lo) = (lat.to_radians(), lon.to_radians());
    let la2 = (la.sin() * d.cos() + la.cos() * d.sin() * b.cos()).asin();
    let lo2 = lo + (b.sin() * d.sin() * la.cos()).atan2(d.cos() - la.sin() * la2.sin());
    (la2.to_degrees(), ((lo2 + PI).rem_euclid(2.0 * PI) - PI).to_degrees())
}

/// Great-circle distance in metres.
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (p1, p2) = (a.0.to_radians(), b.0.to_radians());
    let h = ((p2 - p1) / 2.0).sin().powi(2) + p1.cos() * p2.cos() * ((b.1 - a.1).to_radians() / 2.0).sin().powi(2);
    2.0 * R_EARTH_M * h.sqrt().asin()
}

impl Problem {
    /// Misfits at (lat, lon) after each satellite's offset is taken out; None when the place
    /// cannot see the satellite (2° below the horizon or more) at some measurement.
    fn residuals(&self, lat: f64, lon: f64) -> Option<Vec<f64>> {
        let o = ecef_of(Geo { lat, lon, alt_km: self.alt_km });
        let up = o.map(|x| x / dot(o, o).sqrt());
        let mut res = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let d0 = sub(row.r, o);
            let range = dot(d0, d0).sqrt();
            if dot(d0, up) / range < -0.035 {
                return None;
            }
            // Where the satellite was when the wave left it.
            let tau = range / C_KM_S;
            let d = sub(d0, row.v.map(|x| x * tau));
            let rdot = dot(d, row.v) / dot(d, d).sqrt();
            res.push(row.f - self.f0[row.sat] * (1.0 - rdot / C_KM_S));
        }
        let mut mean = vec![(0.0, 0usize); self.f0.len()];
        for (row, r) in self.rows.iter().zip(&res) {
            mean[row.sat].0 += r;
            mean[row.sat].1 += 1;
        }
        Some(self.rows.iter().zip(res).map(|(row, r)| r - mean[row.sat].0 / mean[row.sat].1 as f64).collect())
    }

    fn cost(&self, lat: f64, lon: f64) -> f64 {
        self.residuals(lat, lon).map_or(f64::INFINITY, |r| r.iter().map(|x| x * x).sum())
    }

    /// Levenberg-Marquardt from (lat, lon) in local north/east metres; the result and its
    /// covariance (m², north/east) scaled by the residual.
    fn refine(&self, mut lat: f64, mut lon: f64) -> Option<(f64, f64, f64, [f64; 3])> {
        let h = 10.0;
        let mut res = self.residuals(lat, lon)?;
        let mut cost: f64 = res.iter().map(|x| x * x).sum();
        let mut lambda = 1e-3;
        let jac = |lat: f64, lon: f64, res: &[f64]| -> Option<[f64; 5]> {
            let (ln, lo) = offset(lat, lon, h, 0.0);
            let (le, loe) = offset(lat, lon, 0.0, h);
            let (rn, re) = (self.residuals(ln, lo)?, self.residuals(le, loe)?);
            let (mut a, mut b, mut c, mut gn, mut ge) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for i in 0..res.len() {
                let (jn, je) = ((rn[i] - res[i]) / h, (re[i] - res[i]) / h);
                a += jn * jn;
                b += jn * je;
                c += je * je;
                gn += jn * res[i];
                ge += je * res[i];
            }
            Some([a, b, c, gn, ge])
        };
        let mut j = jac(lat, lon, &res)?;
        for _ in 0..100 {
            let [a, b, c, gn, ge] = j;
            let (a2, c2) = (a * (1.0 + lambda), c * (1.0 + lambda));
            let det = a2 * c2 - b * b;
            if det.abs() < 1e-300 {
                break;
            }
            let dn = -(c2 * gn - b * ge) / det;
            let de = -(a2 * ge - b * gn) / det;
            let (nlat, nlon) = offset(lat, lon, dn, de);
            match self.residuals(nlat, nlon) {
                Some(r) if r.iter().map(|x| x * x).sum::<f64>() < cost => {
                    let c_new: f64 = r.iter().map(|x| x * x).sum();
                    let done = cost - c_new < 1e-9 * cost.max(1e-12) || dn.hypot(de) < 0.01;
                    (lat, lon, res, cost) = (nlat, nlon, r, c_new);
                    lambda = (lambda / 10.0).max(1e-9);
                    j = jac(lat, lon, &res)?;
                    if done {
                        break;
                    }
                }
                _ => {
                    lambda *= 10.0;
                    if lambda > 1e9 {
                        break;
                    }
                }
            }
        }
        let [a, b, c, _, _] = j;
        let dof = (self.rows.len() as f64 - 2.0 - self.f0.len() as f64).max(1.0);
        let s2 = cost / dof;
        let det = a * c - b * b;
        let cov = if det > 0.0 { [s2 * c / det, -s2 * b / det, s2 * a / det] } else { [f64::INFINITY; 3] };
        Some((lat, lon, (cost / self.rows.len() as f64).sqrt(), cov))
    }
}

/// The 95 % ellipse of a north/east covariance [nn, ne, ee].
fn ellipse(cov: [f64; 3]) -> Ellipse {
    let [nn, ne, ee] = cov;
    if !(nn.is_finite() && ee.is_finite() && ne.is_finite()) {
        return Ellipse { semi_major_m: UNBOUNDED_M, semi_minor_m: UNBOUNDED_M, angle_deg: 0.0 };
    }
    let (m, d) = ((nn + ee) / 2.0, ((nn - ee) / 2.0).hypot(ne));
    // √χ²₂(95 %).
    let k = 5.991f64.sqrt();
    let axis = |l: f64| (k * l.max(0.0).sqrt()).min(UNBOUNDED_M);
    Ellipse {
        semi_major_m: axis(m + d),
        semi_minor_m: axis(m - d),
        angle_deg: (0.5 * (2.0 * ne).atan2(nn - ee)).to_degrees().rem_euclid(180.0),
    }
}

/// The receiver's position(s) from `obs`, with the orbits in `sats`, at height `alt_km`. Best fit
/// first; more than one means the mirror ambiguity is still open. Empty when too few measurements
/// match an orbit.
pub fn solve(obs: &[SatDoppler], sats: &[Satellite], alt_km: f64) -> Vec<Fix> {
    let mut groups: BTreeMap<u64, Vec<&SatDoppler>> = BTreeMap::new();
    for o in obs {
        groups.entry(o.norad).or_default().push(o);
    }
    let mut p = Problem { rows: Vec::new(), f0: Vec::new(), alt_km };
    let mut names = Vec::new();
    for (norad, list) in groups {
        let Some(sat) = sats.iter().find(|s| s.norad_id == norad) else { continue };
        let rows: Vec<Row> = list
            .iter()
            .filter_map(|o| sat.ecef(o.unix_s).map(|(r, v)| Row { sat: p.f0.len(), r, v, f: o.freq_hz }))
            .collect();
        if rows.len() < 3 {
            continue;
        }
        p.f0.push(rows.iter().map(|r| r.f).sum::<f64>() / rows.len() as f64);
        p.rows.extend(rows);
        names.push(sat.name.clone());
    }
    if p.rows.len() < 3 + p.f0.len() {
        return Vec::new();
    }
    // The grid: the first satellite's footprint around its middle measurement.
    let mid = &p.rows[p.rows.iter().filter(|r| r.sat == 0).count() / 2];
    let centre = crate::geo_of(mid.r);
    let reach_m = (6371.0 / (6371.0 + centre.alt_km)).acos() * R_EARTH_M;
    let step = 50_000.0;
    let n = (reach_m / step).ceil() as i64;
    let side = (2 * n + 1) as usize;
    let grid: Vec<(f64, f64, f64)> = (-n..=n)
        .flat_map(|i| (-n..=n).map(move |j| (i, j)))
        .map(|(i, j)| {
            let (lat, lon) = offset(centre.lat, centre.lon, i as f64 * step, j as f64 * step);
            let c = if (i as f64).hypot(j as f64) * step > reach_m { f64::INFINITY } else { p.cost(lat, lon) };
            (lat, lon, c)
        })
        .collect();
    let mut minima: Vec<&(f64, f64, f64)> = (0..grid.len())
        .filter(|&k| {
            let (i, j) = ((k / side) as i64, (k % side) as i64);
            grid[k].2.is_finite()
                && (-1..=1).flat_map(|di| (-1..=1).map(move |dj| (i + di, j + dj))).all(|(a, b)| {
                    a < 0 || b < 0 || a >= side as i64 || b >= side as i64 || grid[(a * side as i64 + b) as usize].2 >= grid[k].2
                })
        })
        .map(|k| &grid[k])
        .collect();
    minima.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut fixes: Vec<Fix> = Vec::new();
    for &&(lat, lon, _) in minima.iter().take(8) {
        let Some((lat, lon, rms, cov)) = p.refine(lat, lon) else { continue };
        if fixes.iter().any(|f| distance_m((f.lat, f.lon), (lat, lon)) < 10_000.0 && f.residual_hz <= rms) {
            continue;
        }
        fixes.retain(|f| distance_m((f.lat, f.lon), (lat, lon)) >= 10_000.0);
        fixes.push(Fix { lat, lon, ellipse: ellipse(cov), method: METHOD.into(), sats: names.clone(), residual_hz: rms });
    }
    fixes.sort_by(|a, b| a.residual_hz.total_cmp(&b.residual_hz));
    if let Some(best) = fixes.first().map(|f| f.residual_hz) {
        let tol = MODEL_ERR * p.f0.iter().fold(0.0, |a: f64, &b| a.max(b));
        fixes.retain(|f| f.residual_hz <= KEEP * best + tol);
    }
    fixes
}

/// How far a burst's frequency may be from the closest predicted Doppler: a rough place hundreds of
/// km off and the radio's own error (1 ppm is 1.6 kHz at L band) both shift it.
pub const MATCH_HZ: f64 = 10_000.0;

/// Bursts of unknown origin as measurements: Iridium ring alerts, (the sender's own number, Unix s,
/// Hz). Each burst votes for the satellite of `sats` above the horizon at `near` (a rough place)
/// whose predicted Doppler of the downlink `f_hz` is closest, within [`MATCH_HZ`]; every burst of a
/// sender then goes to the satellite most of its bursts voted for. One burst alone is often closer
/// to a neighbour's curve for a while; a whole pass seldom is.
pub fn match_bursts(bursts: &[(u32, f64, f64)], sats: &[Satellite], near: Geo, f_hz: f64) -> Vec<SatDoppler> {
    let mut votes: BTreeMap<u32, BTreeMap<usize, usize>> = BTreeMap::new();
    for &(id, t, hz) in bursts {
        let closest = sats
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.look(near, t).filter(|l| l.elevation > 0.0).map(|l| ((l.doppler(f_hz) - hz).abs(), i)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .filter(|c| c.0 <= MATCH_HZ);
        if let Some((_, i)) = closest {
            *votes.entry(id).or_default().entry(i).or_default() += 1;
        }
    }
    let winner: BTreeMap<u32, &Satellite> = votes.into_iter().filter_map(|(id, v)| Some((id, &sats[v.into_iter().max_by_key(|e| e.1)?.0]))).collect();
    bursts
        .iter()
        .filter_map(|(id, t, hz)| winner.get(id).map(|s| SatDoppler { norad: s.norad_id, name: s.name.clone(), unix_s: *t, freq_hz: *hz, snr_db: 0.0 }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_tle;

    // Public element sets.
    const METEOR: &str = "METEOR-M2 3
1 57166U 23091A   26358.78947544  .00000001  00000+0  19342-4 0  9995
2 57166  98.5839  49.6075 0003580 352.4995   7.6130 14.24059011181647
METEOR-M2 4
1 59051U 24039A   26357.19117347 -.00000032  00000+0  53053-5 0  9990
2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135
IRIDIUM 106
1 41917U 17003A   26358.00539719  .00000126  00000+0  38107-4 0  9992
2 41917  86.3963   9.1803 0002156  84.4757 275.6684 14.34218036520411
";

    /// A made-up receiver.
    const HOME: Geo = Geo { lat: 47.3, lon: 9.6, alt_km: 0.4 };
    const PPM: f64 = 1.7;

    fn noise(seed: u64) -> impl FnMut() -> f64 {
        let mut x = seed;
        let mut u = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64 + 1e-12
        };
        move || (-2.0 * u().ln()).sqrt() * (2.0 * PI * u()).cos()
    }

    /// What a receiver at `at` hears during `pass` (a sample every `every_s` while the satellite is
    /// above `min_el`), with the light-time solved exactly, the transmitter `tx_off` Hz off, the
    /// receiver `PPM` off and `sigma` Hz of noise.
    #[allow(clippy::too_many_arguments)]
    fn hear(sat: &Satellite, at: Geo, from: f64, to: f64, every_s: f64, f: f64, tx_off: f64, sigma: f64, seed: u64) -> Vec<SatDoppler> {
        let o = ecef_of(at);
        let mut n = noise(seed);
        let mut out = Vec::new();
        let mut t = from;
        while t <= to {
            let mut tau = 0.0;
            for _ in 0..4 {
                let (r, _) = sat.ecef(t - tau).unwrap();
                let d = sub(r, o);
                tau = dot(d, d).sqrt() / C_KM_S;
            }
            let (r, v) = sat.ecef(t - tau).unwrap();
            let d = sub(r, o);
            let rdot = dot(d, v) / dot(d, d).sqrt();
            let heard = (f + tx_off) * (1.0 - rdot / C_KM_S);
            out.push(SatDoppler { norad: sat.norad_id, name: sat.name.clone(), unix_s: t, freq_hz: heard - PPM * 1e-6 * f + sigma * n(), snr_db: 20.0 });
            t += every_s;
        }
        out
    }

    fn pass_over(sat: &Satellite, min_el: f64, max_el: f64) -> crate::Pass {
        sat.passes(HOME, sat.epoch_unix(), 48.0).into_iter().find(|p| (min_el..max_el).contains(&p.max_elevation)).expect("a pass")
    }

    fn above(sat: &Satellite, p: &crate::Pass, el: f64) -> (f64, f64) {
        let e = |t: f64| sat.look(HOME, t).unwrap().elevation;
        let mut a = p.rise;
        while e(a) < el {
            a += 1.0;
        }
        let mut b = p.set;
        while e(b) < el {
            b -= 1.0;
        }
        (a, b)
    }

    fn km(f: &Fix) -> f64 {
        distance_m((f.lat, f.lon), (HOME.lat, HOME.lon)) / 1e3
    }

    #[test]
    fn one_pass_gives_two_mirrors_and_a_second_satellite_settles_it() {
        let sats = parse_tle(METEOR);
        let (m3, m4) = (&sats[0], &sats[1]);
        let p3 = pass_over(m3, 25.0, 70.0);
        let (a, b) = above(m3, &p3, 5.0);
        let obs3 = hear(m3, HOME, a, b, 1.0, 137.9e6, 230.0, 1.0, 1);
        let fixes = solve(&obs3, &sats, HOME.alt_km);
        assert_eq!(fixes.len(), 2, "{fixes:#?}");
        let near = fixes.iter().map(km).fold(f64::MAX, f64::min);
        assert!(near < 1.0, "{fixes:#?}");
        assert!(fixes.iter().map(km).fold(0.0, f64::max) > 50.0, "{fixes:#?}");

        let p4 = pass_over(m4, 20.0, 80.0);
        let (a, b) = above(m4, &p4, 5.0);
        let mut obs = obs3;
        obs.extend(hear(m4, HOME, a, b, 1.0, 137.1e6, -410.0, 1.0, 2));
        let fixes = solve(&obs, &sats, HOME.alt_km);
        assert_eq!(fixes.len(), 1, "{fixes:#?}");
        let f = &fixes[0];
        assert!(km(f) < 0.5 && f.ellipse.semi_major_m < 500.0 && f.residual_hz < 1.5, "{} km {f:#?}", km(f));
        assert_eq!((f.method.as_str(), f.sats.len()), (METHOD, 2));
    }

    /// Iridium at 1.6 GHz: short bursts every few seconds, 5 Hz of noise each, two passes.
    #[test]
    fn iridium_bursts_reach_the_same_level() {
        let sats = parse_tle(METEOR);
        let ir = &sats[2];
        let passes: Vec<crate::Pass> = ir.passes(HOME, ir.epoch_unix(), 48.0).into_iter().filter(|p| p.max_elevation > 20.0).take(2).collect();
        let mut obs = Vec::new();
        for (k, p) in passes.iter().enumerate() {
            let (a, b) = above(ir, p, 8.0);
            obs.extend(hear(ir, HOME, a, b, 4.32, 1_626_270_833.0, 900.0, 5.0, 3 + k as u64));
        }
        let first = obs.iter().take_while(|o| o.unix_s <= passes[0].set).count();
        let fixes = solve(&obs[..first], &sats, HOME.alt_km);
        assert!(!fixes.is_empty() && fixes.iter().map(km).fold(f64::MAX, f64::min) < 1.0, "{fixes:#?}");
        let fixes = solve(&obs, &sats, HOME.alt_km);
        assert_eq!(fixes.len(), 1, "{fixes:#?}");
        assert!(km(&fixes[0]) < 0.5, "{} km {:#?}", km(&fixes[0]), fixes[0]);
    }

    /// Made up from IRIDIUM 106: the next satellite in its plane and one in each neighbouring plane.
    const NEIGHBOURS: &str = "SAME PLANE
1 99901U 17003A   26358.00539719  .00000126  00000+0  38107-4 0  9998
2 99901  86.3963   9.1803 0002156  84.4757 308.3684 14.34218036520411
NEXT PLANE
1 99902U 17003A   26358.00539719  .00000126  00000+0  38107-4 0  9999
2 99902  86.3963  40.7803 0002156  84.4757 291.6684 14.34218036520417
PREV PLANE
1 99903U 17003A   26358.00539719  .00000126  00000+0  38107-4 0  9990
2 99903  86.3963 337.5803 0002156  84.4757 259.6684 14.34218036520419
";

    /// Ring alerts of unknown satellite: matched by Doppler from a place 300 km off among four
    /// Iridium orbits (single bursts sometimes fit a neighbour better; the vote settles it), two
    /// passes of IRIDIUM 106 give the fix.
    #[test]
    fn ring_alerts_matched_by_doppler_give_the_fix() {
        let sats: Vec<Satellite> = parse_tle(METEOR).into_iter().skip(2).chain(parse_tle(NEIGHBOURS)).collect();
        let ir = &sats[0];
        let passes: Vec<crate::Pass> = ir.passes(HOME, ir.epoch_unix(), 48.0).into_iter().filter(|p| p.max_elevation > 20.0).take(2).collect();
        let mut bursts = Vec::new();
        for (k, p) in passes.iter().enumerate() {
            let (a, b) = above(ir, p, 8.0);
            bursts.extend(hear(ir, HOME, a, b, 4.32, 1_626_270_833.0, 900.0, 5.0, 3 + k as u64).iter().map(|o| (16, o.unix_s, o.freq_hz)));
        }
        let (lat, lon) = offset(HOME.lat, HOME.lon, 250_000.0, -170_000.0);
        let obs = match_bursts(&bursts, &sats, Geo { lat, lon, alt_km: 0.0 }, 1_626_270_833.0);
        assert!(obs.len() == bursts.len() && obs.iter().all(|o| o.norad == 41917), "{} of {}: {:?}", obs.len(), bursts.len(), obs.iter().filter(|o| o.norad != 41917).collect::<Vec<_>>());
        let fixes = solve(&obs, &sats, HOME.alt_km);
        assert_eq!(fixes.len(), 1, "{fixes:#?}");
        assert!(km(&fixes[0]) < 0.5, "{} km {:#?}", km(&fixes[0]), fixes[0]);
        // A burst no orbit explains is dropped.
        assert!(match_bursts(&[(7, bursts[0].1, 1_626_270_833.0 + 80e3)], &sats, HOME, 1_626_270_833.0).is_empty());
    }

    /// A short piece of a pass low on the horizon: the fit must say it does not know.
    #[test]
    fn low_pass_reports_a_large_ellipse() {
        let sats = parse_tle(METEOR);
        let m3 = &sats[0];
        let p = pass_over(m3, 0.5, 6.0);
        let obs = hear(m3, HOME, p.rise + 10.0, p.rise + 0.4 * (p.set - p.rise), 1.0, 137.9e6, 0.0, 1.0, 5);
        let fixes = solve(&obs, &sats, HOME.alt_km);
        // Equally good fits thousands of km apart, each with an ellipse of kilometres, one of them true.
        assert!(fixes.len() >= 2 && fixes.iter().all(|f| f.ellipse.semi_major_m > 5_000.0), "{fixes:#?}");
        assert!(fixes.iter().any(|f| km(f) * 1e3 < f.ellipse.semi_major_m), "{fixes:#?}");
    }

    #[test]
    fn too_few_or_unknown_measurements_give_nothing() {
        let sats = parse_tle(METEOR);
        let m = |norad, t| SatDoppler { norad, name: String::new(), unix_s: t, freq_hz: 137.9e6, snr_db: 20.0 };
        assert!(solve(&[m(57166, 0.0), m(57166, 1.0)], &sats, 0.0).is_empty());
        assert!(solve(&[m(1, 0.0), m(1, 1.0), m(1, 2.0), m(1, 3.0)], &sats, 0.0).is_empty());
        let e = ellipse([4.0, 0.0, 1.0]);
        assert!((e.semi_major_m - 2.0 * 5.991f64.sqrt()).abs() < 1e-9 && e.angle_deg.abs() < 1e-9, "{e:?}");
        assert_eq!(ellipse([f64::INFINITY; 3]).semi_major_m, UNBOUNDED_M);
    }
}
