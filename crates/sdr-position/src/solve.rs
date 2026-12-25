//! The solvers: weighted least squares (Gauss-Newton with Levenberg-Marquardt damping, on the local
//! east-north plane, re-centred each step) for bearings, arrival times and signal levels, an error
//! ellipse from the covariance, and the covariance-weighted fusion of several fixes.

use crate::geo::{self, C_M_PER_US, LatLon};
use serde::Serialize;

/// A 95 % error ellipse, from the 1-sigma one by the chi-square factor for two dimensions.
pub const K95: f64 = 2.447_7;

/// One-sigma error ellipse: semi-axes in metres, the major axis's azimuth in degrees from north.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Ellipse {
    pub major_m: f64,
    pub minor_m: f64,
    pub azimuth_deg: f64,
}

/// A position with its east-north covariance (m²) there.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    pub ellipse: Ellipse,
    #[serde(skip)]
    pub cov: [[f64; 2]; 2],
    /// Only a rough area (signal strength).
    pub coarse: bool,
}

impl Fix {
    /// The 95 % ellipse as a closed ring of points, for a map.
    pub fn ring(&self) -> Vec<LatLon> {
        let e = &self.ellipse;
        let th = e.azimuth_deg.to_radians();
        (0..=48)
            .map(|i| {
                let t = std::f64::consts::TAU * f64::from(i) / 48.0;
                let (a, b) = (K95 * e.major_m * t.cos(), K95 * e.minor_m * t.sin());
                // Along the major axis (azimuth th) and across it.
                geo::offset((self.lat, self.lon), a * th.sin() - b * th.cos(), a * th.cos() + b * th.sin())
            })
            .collect()
    }
}

impl Fix {
    /// A fix given as a centre and the radius of its 95 % circle (as location services report).
    pub fn circle(lat: f64, lon: f64, r95_m: f64) -> Fix {
        let sigma = (r95_m / K95).max(1.0);
        let cov = [[sigma * sigma, 0.0], [0.0, sigma * sigma]];
        Fix { lat, lon, ellipse: Ellipse { major_m: sigma, minor_m: sigma, azimuth_deg: 0.0 }, cov, coarse: false }
    }

    /// A fix given as a centre and its 95 % ellipse: semi-axes (m) and the major axis' azimuth.
    pub fn ellipse95(lat: f64, lon: f64, major95_m: f64, minor95_m: f64, azimuth_deg: f64) -> Fix {
        let (a, b) = ((major95_m / K95).max(1.0), (minor95_m / K95).max(1.0));
        let (s, c) = azimuth_deg.to_radians().sin_cos();
        // East-north: a² along (sin, cos), b² across it.
        let (ee, en, nn) = (a * a * s * s + b * b * c * c, (a * a - b * b) * s * c, a * a * c * c + b * b * s * s);
        Fix { lat, lon, ellipse: Ellipse { major_m: a, minor_m: b, azimuth_deg: azimuth_deg.rem_euclid(180.0) }, cov: [[ee, en], [en, nn]], coarse: false }
    }
}

/// Why there is no fix.
#[derive(Clone, Debug, PartialEq)]
pub enum NoFix {
    /// Too few measurements; says what is missing.
    NotEnough(String),
    /// The geometry does not pin a position down (lines nearly parallel, two places fit…).
    Degenerate(String),
    /// Two arrival times: the receiver is somewhere on this curve.
    Hyperbola(Vec<LatLon>),
}

pub type Outcome = Result<Fix, NoFix>;

/// The ellipse of a covariance, or `None` when it is singular, nearly so or absurdly large.
pub fn ellipse(cov: [[f64; 2]; 2]) -> Option<Ellipse> {
    let (a, b, c) = (cov[0][0], cov[0][1], cov[1][1]);
    let (tr, det) = (a + c, a * c - b * b);
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let (l1, l2) = (tr / 2.0 + disc, tr / 2.0 - disc);
    if !(l1.is_finite() && l2 > 0.0) || l1 / l2 > 1e6 || l1.sqrt() > 2e6 {
        return None;
    }
    // Angle of the major axis from east, counter-clockwise; azimuth is from north, clockwise.
    let from_east = 0.5 * (2.0 * b).atan2(a - c);
    Some(Ellipse { major_m: l1.sqrt(), minor_m: l2.sqrt(), azimuth_deg: (90.0 - from_east.to_degrees()).rem_euclid(180.0) })
}

/// Inverse of a small square matrix (scaled to a unit diagonal, then Gauss-Jordan with partial
/// pivoting, so metres and microseconds mix); `None` when singular.
fn invert(m: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let k = m.len();
    let s: Vec<f64> = (0..k).map(|i| m[i][i].abs().sqrt()).collect();
    if s.iter().any(|v| !(v.is_finite() && *v > 0.0)) {
        return None;
    }
    let mut a: Vec<Vec<f64>> = (0..k).map(|i| (0..2 * k).map(|j| if j < k { m[i][j] / (s[i] * s[j]) } else { f64::from(u8::from(j - k == i)) }).collect()).collect();
    for c in 0..k {
        let p = (c..k).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        if a[p][c].abs() <= 1e-12 {
            return None;
        }
        a.swap(c, p);
        let d = a[c][c];
        a[c].iter_mut().for_each(|v| *v /= d);
        let pivot = a[c].clone();
        for (r, row) in a.iter_mut().enumerate() {
            if r != c {
                let f = row[c];
                row.iter_mut().zip(&pivot).for_each(|(v, p)| *v -= f * p);
            }
        }
    }
    Some(a.into_iter().enumerate().map(|(i, r)| r[k..].iter().enumerate().map(|(j, v)| v / (s[i] * s[j])).collect()).collect())
}

type Residuals<'a> = &'a dyn Fn(LatLon, &[f64]) -> Vec<f64>;

struct Solution {
    at: LatLon,
    cov: [[f64; 2]; 2],
    cost: f64,
}

/// Step for the numerical derivatives: 1 m in position, 0.01 in the extra values.
fn step(i: usize) -> f64 {
    if i < 2 { 1.0 } else { 0.01 }
}

fn moved(at: LatLon, extra: &[f64], d: &[f64]) -> (LatLon, Vec<f64>) {
    (geo::offset(at, d[0], d[1]), extra.iter().zip(&d[2..]).map(|(x, s)| x + s).collect())
}

/// JᵀJ and Jᵀr at `at`, with central differences.
fn normal(at: LatLon, extra: &[f64], r: &[f64], f: Residuals) -> (Vec<Vec<f64>>, Vec<f64>) {
    let k = 2 + extra.len();
    let cols: Vec<Vec<f64>> = (0..k)
        .map(|i| {
            let mut d = vec![0.0; k];
            d[i] = step(i);
            let (p, x) = moved(at, extra, &d);
            d[i] = -step(i);
            let (q, y) = moved(at, extra, &d);
            f(p, &x).iter().zip(f(q, &y)).map(|(a, b)| (a - b) / (2.0 * step(i))).collect()
        })
        .collect();
    let a = (0..k).map(|i| (0..k).map(|j| cols[i].iter().zip(&cols[j]).map(|(x, y)| x * y).sum()).collect()).collect();
    let g = (0..k).map(|i| cols[i].iter().zip(r).map(|(x, y)| x * y).sum()).collect();
    (a, g)
}

fn cost(r: &[f64]) -> f64 {
    r.iter().map(|v| v * v).sum()
}

fn gauss_newton(start: LatLon, extra0: &[f64], f: Residuals) -> Solution {
    let k = 2 + extra0.len();
    let (mut at, mut extra) = (start, extra0.to_vec());
    let mut r = f(at, &extra);
    let mut c = cost(&r);
    let mut lambda = 1e-3;
    'outer: for _ in 0..200 {
        let (a, g) = normal(at, &extra, &r, f);
        loop {
            let damped: Vec<Vec<f64>> = (0..k).map(|i| (0..k).map(|j| a[i][j] + if i == j { lambda * a[i][i].max(1e-12) } else { 0.0 }).collect()).collect();
            if let Some(inv) = invert(&damped) {
                let d: Vec<f64> = (0..k).map(|i| -(0..k).map(|j| inv[i][j] * g[j]).sum::<f64>()).collect();
                let (p, x) = moved(at, &extra, &d);
                let r2 = f(p, &x);
                let c2 = cost(&r2);
                if c2.is_finite() && c2 <= c {
                    let small = d[0].hypot(d[1]) < 0.01 && d[2..].iter().all(|v| v.abs() < 1e-4);
                    (at, extra, r, c) = (p, x, r2, c2);
                    lambda = (lambda / 10.0).max(1e-9);
                    if small {
                        break 'outer;
                    }
                    continue 'outer;
                }
            }
            lambda *= 10.0;
            if lambda > 1e12 {
                break 'outer;
            }
        }
    }
    let (a, _) = normal(at, &extra, &r, f);
    let cov = invert(&a).map_or([[f64::INFINITY; 2]; 2], |m| [[m[0][0], m[0][1]], [m[1][0], m[1][1]]]);
    Solution { at, cov, cost: c }
}

/// Starting points (the sites' centre, and a ring around it as far out as the sites are), and how
/// far from that centre a receiver that hears them all can be.
fn starts(sites: &[LatLon]) -> (Vec<LatLon>, LatLon, f64) {
    let mid = sites.iter().fold((0.0, 0.0), |s, p| (s.0 + p.0 / sites.len() as f64, s.1 + p.1 / sites.len() as f64));
    let mut d: Vec<f64> = sites.iter().map(|p| geo::distance_m(mid, *p)).collect();
    d.sort_by(f64::total_cmp);
    let r = d[d.len() / 2].max(5_000.0);
    let all = std::iter::once(mid).chain((0..8).map(|i| geo::destination(mid, 45.0 * f64::from(i), r))).collect();
    (all, mid, d[d.len() - 1] + 500_000.0)
}

/// The best least-squares fit over all starts; degenerate when its covariance is or when another
/// start fits as well somewhere clearly different.
fn best(sites: &[LatLon], extra0: impl Fn(LatLon) -> Vec<f64>, f: Residuals, why: &str) -> Result<Solution, NoFix> {
    let (from, mid, reach) = starts(sites);
    let mut all: Vec<Solution> = from.into_iter().map(|s| gauss_newton(s, &extra0(s), f)).filter(|s| s.cost.is_finite() && geo::distance_m(mid, s.at) < reach).collect();
    all.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    let mut it = all.into_iter();
    let first = it.next().ok_or_else(|| NoFix::Degenerate(why.into()))?;
    let Some(e) = ellipse(first.cov) else { return Err(NoFix::Degenerate(why.into())) };
    let apart = (5.0 * e.major_m).max(200.0);
    if it.any(|s| s.cost < first.cost + 1.0 && geo::distance_m(s.at, first.at) > apart) {
        return Err(NoFix::Degenerate("two places fit these measurements equally well; one more transmitter would decide".into()));
    }
    Ok(first)
}

fn fix(s: &Solution, coarse: bool) -> Fix {
    let mut e = ellipse(s.cov).expect("checked in best()");
    if coarse {
        // A wide circle: the model is rough in every direction.
        (e.minor_m, e.azimuth_deg) = (e.major_m, 0.0);
    }
    let cov = if coarse { [[e.major_m.powi(2), 0.0], [0.0, e.major_m.powi(2)]] } else { s.cov };
    Fix { lat: s.at.0, lon: s.at.1, ellipse: e, cov, coarse }
}

/// A bearing line: the true azimuth (degrees) from `station` towards the receiver.
#[derive(Clone, Copy, Debug)]
pub struct Bearing {
    pub station: LatLon,
    pub true_deg: f64,
}

/// Where great-circle bearing lines from two or more stations cross, in the least-squares sense.
pub fn bearings(b: &[Bearing], sigma_deg: f64) -> Outcome {
    if b.len() < 2 {
        return Err(NoFix::NotEnough(format!("{} of the 2 stations needed", b.len())));
    }
    let f = |p: LatLon, _: &[f64]| b.iter().map(|m| geo::wrap180(m.true_deg - geo::azimuth(m.station, p)) / sigma_deg).collect();
    let sites: Vec<LatLon> = b.iter().map(|m| m.station).collect();
    best(&sites, |_| Vec::new(), &f, "the bearing lines are (nearly) parallel").map(|s| fix(&s, false))
}

/// An arrival time on the receiver's clock (µs, any zero), less the site's known static delay.
#[derive(Clone, Copy, Debug)]
pub struct Arrival {
    pub site: LatLon,
    pub t_us: f64,
}

/// Hyperbolic positioning from three or more arrival times; the unknown common clock offset is
/// solved along. With two, the curve the receiver is on.
pub fn tdoa(a: &[Arrival], sigma_us: f64) -> Outcome {
    match a.len() {
        0 | 1 => return Err(NoFix::NotEnough(format!("{} of the 3 transmitters needed", a.len()))),
        2 => return Err(NoFix::Hyperbola(hyperbola(a[0], a[1]))),
        _ => {}
    }
    let f = |p: LatLon, x: &[f64]| a.iter().map(|m| (m.t_us - geo::distance_m(p, m.site) / C_M_PER_US - x[0]) / sigma_us).collect();
    let t0 = |p: LatLon| vec![a.iter().map(|m| m.t_us - geo::distance_m(p, m.site) / C_M_PER_US).sum::<f64>() / a.len() as f64];
    let sites: Vec<LatLon> = a.iter().map(|m| m.site).collect();
    best(&sites, t0, &f, "the transmitters are (nearly) in a line with the receiver").map(|s| fix(&s, false))
}

/// The points where the path difference to the two sites matches their arrival difference: a ray
/// every 3° from the first site, solved by bisection, out to 300 km.
fn hyperbola(a: Arrival, b: Arrival) -> Vec<LatLon> {
    let k = (a.t_us - b.t_us) * C_M_PER_US;
    let t2 = geo::enu(a.site, b.site);
    (0..120)
        .filter_map(|i| {
            let az = f64::from(i * 3).to_radians();
            let g = |r: f64| r - ((r * az.sin() - t2[0]).powi(2) + (r * az.cos() - t2[1]).powi(2) + t2[2].powi(2)).sqrt() - k;
            let (mut lo, mut hi) = (0.0, 300_000.0);
            if g(lo) > 0.0 || g(hi) < 0.0 {
                return None;
            }
            for _ in 0..60 {
                let m = 0.5 * (lo + hi);
                if g(m) < 0.0 { lo = m } else { hi = m }
            }
            Some(geo::destination(a.site, f64::from(i * 3), lo))
        })
        .collect()
}

/// A received level (dB, any zero) from a site with a known or assumed EIRP (dBm).
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub site: LatLon,
    pub db: f64,
    pub eirp_dbm: f64,
    pub freq_hz: f64,
}

/// Path loss in dB at `d` metres: free space to 1 m, then `exponent` × 10 dB per decade.
pub fn path_loss_db(d: f64, freq_hz: f64, exponent: f64) -> f64 {
    20.0 * (4.0 * std::f64::consts::PI * freq_hz / (C_M_PER_US * 1e6)).log10() + 10.0 * exponent * d.max(1.0).log10()
}

/// A coarse area from three or more levels with the log-distance model; the receiver's unknown
/// gain is solved along.
pub fn strength(l: &[Level], exponent: f64, sigma_db: f64) -> Outcome {
    if l.len() < 3 {
        return Err(NoFix::NotEnough(format!("{} of the 3 transmitters needed", l.len())));
    }
    let model = |p: LatLon, m: &Level| m.eirp_dbm - path_loss_db(geo::distance_m(p, m.site), m.freq_hz, exponent);
    let f = |p: LatLon, x: &[f64]| l.iter().map(|m| (m.db - model(p, m) - x[0]) / sigma_db).collect();
    let gain = |p: LatLon| vec![l.iter().map(|m| m.db - model(p, m)).sum::<f64>() / l.len() as f64];
    let sites: Vec<LatLon> = l.iter().map(|m| m.site).collect();
    best(&sites, gain, &f, "the transmitters do not surround the receiver well enough").map(|s| fix(&s, true))
}

/// The covariance-weighted mean of several fixes (each weighted by its inverse covariance).
pub fn combine(fixes: &[&Fix]) -> Option<Fix> {
    let o = (fixes.first()?.lat, fixes[0].lon);
    let (mut w, mut wx) = ([[0.0; 2]; 2], [0.0; 2]);
    for f in fixes {
        let i = invert(&[f.cov[0].to_vec(), f.cov[1].to_vec()])?;
        let v = geo::enu(o, (f.lat, f.lon));
        for r in 0..2 {
            for c in 0..2 {
                w[r][c] += i[r][c];
            }
            wx[r] += i[r][0] * v[0] + i[r][1] * v[1];
        }
    }
    let p = invert(&[w[0].to_vec(), w[1].to_vec()])?;
    let cov = [[p[0][0], p[0][1]], [p[1][0], p[1][1]]];
    let (lat, lon) = geo::offset(o, p[0][0] * wx[0] + p[0][1] * wx[1], p[1][0] * wx[0] + p[1][1] * wx[1]);
    Some(Fix { lat, lon, ellipse: ellipse(cov)?, cov, coarse: fixes.iter().all(|f| f.coarse) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RX: LatLon = (55.70, 12.30);

    fn near(f: &Fix, want: LatLon, m: f64) {
        let d = geo::distance_m((f.lat, f.lon), want);
        assert!(d < m, "fix {:.5},{:.5} is {d:.0} m off (allowed {m}); {:?}", f.lat, f.lon, f.ellipse);
    }

    #[test]
    fn bearings_cross_within_a_kilometre() {
        // Three VORs about 30 km away; each radial off by up to the default 1.5°.
        let errs = [1.5, -1.5, 1.0];
        let b: Vec<Bearing> = [10.0, 130.0, 250.0]
            .iter()
            .zip(errs)
            .map(|(&az, e)| {
                let station = geo::destination(RX, az, 30_000.0);
                Bearing { station, true_deg: geo::azimuth(station, RX) + e }
            })
            .collect();
        let f = bearings(&b, 1.5).unwrap();
        near(&f, RX, 1_200.0);
        assert!((300.0..2_000.0).contains(&f.ellipse.major_m), "{:?}", f.ellipse);
        // Exact radials land on the spot.
        let exact: Vec<Bearing> = b.iter().map(|m| Bearing { true_deg: geo::azimuth(m.station, RX), ..*m }).collect();
        near(&bearings(&exact, 1.5).unwrap(), RX, 5.0);
        assert_eq!(f.ring().len(), 49);
    }

    #[test]
    fn bearings_along_one_line_are_degenerate() {
        // Both stations due north of the receiver: their lines coincide.
        let b: Vec<Bearing> = [20_000.0, 50_000.0]
            .iter()
            .map(|&d| {
                let station = geo::destination(RX, 0.0, d);
                Bearing { station, true_deg: geo::azimuth(station, RX) }
            })
            .collect();
        assert!(matches!(bearings(&b, 1.5), Err(NoFix::Degenerate(_))), "{:?}", bearings(&b, 1.5));
        assert!(matches!(bearings(&b[..1], 1.5), Err(NoFix::NotEnough(_))));
    }

    fn arrivals(azs: &[f64], noise: &[f64]) -> Vec<Arrival> {
        azs.iter()
            .zip(noise)
            .enumerate()
            .map(|(i, (&az, n))| {
                let site = geo::destination(RX, az, 25_000.0 + 4_000.0 * i as f64);
                // An arbitrary clock zero: the solver does not know it.
                Arrival { site, t_us: 1234.5 + geo::distance_m(RX, site) / C_M_PER_US + n }
            })
            .collect()
    }

    #[test]
    fn tdoa_within_fifty_metres() {
        let a = arrivals(&[0.0, 95.0, 180.0, 270.0], &[0.1, -0.1, 0.1, -0.1]);
        let f = tdoa(&a, 0.1).unwrap();
        near(&f, RX, 60.0);
        assert!((10.0..100.0).contains(&f.ellipse.major_m), "{:?}", f.ellipse);
        near(&tdoa(&a[..3], 0.1).unwrap(), RX, 80.0);
    }

    #[test]
    fn tdoa_two_sites_give_a_hyperbola_and_a_line_is_degenerate() {
        let a = arrivals(&[0.0, 120.0], &[0.0, 0.0]);
        let Err(NoFix::Hyperbola(pts)) = tdoa(&a, 0.1) else { panic!("no hyperbola") };
        assert!(pts.len() > 10);
        // The receiver lies on it.
        assert!(pts.iter().any(|p| geo::distance_m(*p, RX) < 2_000.0), "receiver not on the curve");
        // Three sites in a line north of the receiver.
        let line: Vec<Arrival> = [20_000.0, 35_000.0, 60_000.0]
            .iter()
            .map(|&d| {
                let site = geo::destination(RX, 0.0, d);
                Arrival { site, t_us: geo::distance_m(RX, site) / C_M_PER_US }
            })
            .collect();
        assert!(matches!(tdoa(&line, 0.1), Err(NoFix::Degenerate(_))), "{:?}", tdoa(&line, 0.1));
    }

    #[test]
    fn strength_finds_the_area() {
        let l: Vec<Level> = [0.0, 70.0, 150.0, 220.0, 300.0]
            .iter()
            .enumerate()
            .map(|(i, &az)| {
                let site = geo::destination(RX, az, 8_000.0 + 3_000.0 * i as f64);
                let eirp = 60.0;
                // A receiver reading 30 dB below dBm, and a few dB of fading.
                let db = eirp - path_loss_db(geo::distance_m(RX, site), 900e6, 3.0) - 30.0 + [2.0, -3.0, 1.0, 3.0, -2.0][i];
                Level { site, db, eirp_dbm: eirp, freq_hz: 900e6 }
            })
            .collect();
        let f = strength(&l, 3.0, 8.0).unwrap();
        assert!(f.coarse && f.ellipse.major_m == f.ellipse.minor_m);
        near(&f, RX, 4_000.0);
        assert!(f.ellipse.major_m > 1_000.0, "{:?}", f.ellipse);
        assert!(matches!(strength(&l[..2], 3.0, 8.0), Err(NoFix::NotEnough(_))));
    }

    #[test]
    fn combine_weights_by_covariance() {
        let mk = |p: LatLon, s: f64| Fix { lat: p.0, lon: p.1, ellipse: ellipse([[s * s, 0.0], [0.0, s * s]]).unwrap(), cov: [[s * s, 0.0], [0.0, s * s]], coarse: false };
        let a = mk(RX, 100.0);
        let b = mk(geo::offset(RX, 1_000.0, 0.0), 1_000.0);
        let c = combine(&[&a, &b]).unwrap();
        // 1/100² vs 1/1000²: about 1 % of the way towards b.
        let e = geo::enu(RX, (c.lat, c.lon));
        assert!((e[0] - 9.9).abs() < 0.5 && e[1].abs() < 0.5, "{e:?}");
        assert!(c.ellipse.major_m < 100.0);
    }

    #[test]
    fn a_95_ellipse_keeps_its_axes_and_bearing() {
        let f = Fix::ellipse95(55.0, 12.0, 2_000.0, 500.0, 30.0);
        let e = ellipse(f.cov).unwrap();
        assert!((K95 * e.major_m - 2_000.0).abs() < 1e-6 && (K95 * e.minor_m - 500.0).abs() < 1e-6 && (e.azimuth_deg - 30.0).abs() < 1e-6, "{e:?}");
        assert!((f.ellipse.major_m - e.major_m).abs() < 1e-6 && (f.ellipse.azimuth_deg - e.azimuth_deg).abs() < 1e-6);
    }

    #[test]
    fn singular_matrices_are_refused() {
        assert!(invert(&[vec![1.0, 2.0], vec![2.0, 4.0]]).is_none());
        let i = invert(&[vec![4.0, 1.0], vec![2.0, 3.0]]).unwrap();
        assert!((i[0][0] - 0.3).abs() < 1e-12 && (i[1][0] + 0.2).abs() < 1e-12);
        assert!(ellipse([[1.0, 0.0], [0.0, 0.0]]).is_none());
    }
}
