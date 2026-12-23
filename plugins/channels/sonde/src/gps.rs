//! GPS orbits from a SEM almanac and a pseudorange position fix, for the RS92, which sends raw GPS
//! measurements instead of a position. Ported from xng (`crates/xng-mode-sonde/src/rs92/gps.rs`,
//! MIT OR Apache-2.0, © Kevin Elliott and the xng contributors; used under MIT, see
//! THIRD_PARTY.md). Satellite positions follow IS-GPS-200 (table 20-IV); the fix is iterated least
//! squares over position and receiver clock, then velocity over the range rates and clock drift.
//!
//! shortcut: almanac only (a few hundred metres to a few km off); RINEX broadcast ephemerides
//! would give metres, add them if someone needs better than a balloon on a map.

use sdr_dsp::geo::ecef_to_geodetic;

const MU: f64 = 3.986005e14;
const OMEGA_E: f64 = 7.292_115_146_7e-5;
pub const C: f64 = 299_792_458.0;
const F_REL: f64 = -4.442_807_633e-10;
pub const WEEK: f64 = 604_800.0;
/// GPS weeks roll over every 1024 (the almanac sends its week that way).
const ERA: f64 = 1024.0 * WEEK;

/// One satellite's orbit and clock.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Orbit {
    pub prn: u8,
    /// Reference time: GPS seconds, weeks counted mod 1024.
    pub toe: f64,
    pub af0: f64,
    pub af1: f64,
    pub sqrt_a: f64,
    pub e: f64,
    pub i0: f64,
    pub omega0: f64,
    pub omega_dot: f64,
    pub w: f64,
    pub m0: f64,
    pub healthy: bool,
}

/// `dt` wrapped to ±half a 1024-week era.
fn wrap(dt: f64) -> f64 {
    let r = dt.rem_euclid(ERA);
    if r > ERA / 2.0 { r - ERA } else { r }
}

impl Orbit {
    fn sane(&self) -> bool {
        [self.af0, self.af1, self.e, self.i0, self.omega0, self.omega_dot, self.w, self.m0].iter().all(|v| v.is_finite())
            && (0.0..ERA).contains(&self.toe)
            && (4000.0..6000.0).contains(&self.sqrt_a)
            && (0.0..0.1).contains(&self.e)
    }

    /// ECEF position (m) at GPS time `t` (s, any 1024-week era), and the satellite clock offset (s).
    pub fn position(&self, t: f64) -> ([f64; 3], f64) {
        let a = self.sqrt_a * self.sqrt_a;
        let tk = wrap(t - self.toe);
        let m = self.m0 + (MU / (a * a * a)).sqrt() * tk;
        let mut ecc = m;
        for _ in 0..12 {
            ecc = m + self.e * ecc.sin();
        }
        let nu = ((1.0 - self.e * self.e).sqrt() * ecc.sin()).atan2(ecc.cos() - self.e);
        let u = nu + self.w;
        let r = a * (1.0 - self.e * ecc.cos());
        let (xp, yp) = (r * u.cos(), r * u.sin());
        // Ω0 is referred to the start of the week.
        let om = self.omega0 + (self.omega_dot - OMEGA_E) * tk - OMEGA_E * self.toe.rem_euclid(WEEK);
        let (so, co) = om.sin_cos();
        let pos = [xp * co - yp * self.i0.cos() * so, xp * so + yp * self.i0.cos() * co, yp * self.i0.sin()];
        let clock = self.af0 + self.af1 * tk + F_REL * self.e * self.sqrt_a * ecc.sin();
        (pos, clock)
    }

    fn velocity(&self, t: f64) -> [f64; 3] {
        sub(self.position(t + 0.5).0, self.position(t - 0.5).0)
    }
}

/// The almanac: one orbit per satellite.
#[derive(Debug, Clone, Default)]
pub struct NavData {
    pub orbits: Vec<Orbit>,
}

impl NavData {
    /// Parses a SEM almanac, as the US Coast Guard publishes it ([`SEM_URL`]).
    pub fn from_sem(text: &str) -> Option<NavData> {
        let mut tok = text.split_whitespace();
        let count: usize = tok.next()?.parse().ok()?;
        tok.next()?; // name
        let week: f64 = tok.next()?.parse().ok()?;
        let toa: f64 = tok.next()?.parse().ok()?;
        if !(0.0..WEEK).contains(&toa) {
            return None;
        }
        let pi = std::f64::consts::PI;
        let mut orbits = Vec::new();
        for _ in 0..count.min(64) {
            let v: Vec<f64> = tok.by_ref().take(14).map(|t| t.parse().ok()).collect::<Option<_>>()?;
            // PRN, SVN, URA, e, di, Ω̇, √A, Ω0, ω, M0, af0, af1, health, config.
            let [prn, _, _, e, di, omega_dot, sqrt_a, omega0, w, m0, af0, af1, health, _] = v[..] else { return None };
            orbits.push(Orbit {
                prn: prn as u8,
                toe: week.rem_euclid(1024.0) * WEEK + toa,
                af0,
                af1,
                sqrt_a,
                e,
                i0: (0.3 + di) * pi,
                omega_dot: omega_dot * pi,
                omega0: omega0 * pi,
                w: w * pi,
                m0: m0 * pi,
                healthy: health == 0.0,
            });
        }
        orbits.retain(Orbit::sane);
        (!orbits.is_empty()).then_some(NavData { orbits })
    }

    fn orbit(&self, prn: u8) -> Option<&Orbit> {
        self.orbits.iter().find(|o| o.prn == prn && o.healthy)
    }
}

/// Where the current SEM almanac is published.
pub const SEM_URL: &str = "https://www.navcen.uscg.gov/sites/default/files/gps/almanac/current_sem.al3";

/// One satellite's measurement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    pub prn: u8,
    /// Pseudorange (m), any common offset.
    pub range: f64,
    /// Pseudorange rate (m/s), any common offset.
    pub rate: Option<f64>,
}

/// A position fix.
#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    pub lat: f64,
    pub lon: f64,
    /// Height above the WGS 84 ellipsoid (m).
    pub alt: f64,
    /// East, north, up velocity (m/s), when there were rates.
    pub enu_vel: Option<[f64; 3]>,
    pub sats: usize,
    /// RMS of the range residuals (m).
    pub rms: f64,
}

/// Normal equations of a 4-unknown least squares, by Gauss-Jordan.
fn solve4(a: &[[f64; 4]], b: &[f64]) -> Option<[f64; 4]> {
    let mut n = [[0f64; 5]; 4];
    for (row, &bi) in a.iter().zip(b) {
        for i in 0..4 {
            n[i][4] += row[i] * bi;
            for j in 0..4 {
                n[i][j] += row[i] * row[j];
            }
        }
    }
    for col in 0..4 {
        let piv = (col..4).max_by(|&x, &y| n[x][col].abs().total_cmp(&n[y][col].abs()))?;
        if n[piv][col].abs() < 1e-12 {
            return None;
        }
        n.swap(col, piv);
        let d = n[col][col];
        n[col].iter_mut().for_each(|v| *v /= d);
        for i in (0..4).filter(|&i| i != col) {
            let (f, src) = (n[i][col], n[col]);
            n[i].iter_mut().zip(src).for_each(|(v, s)| *v -= f * s);
        }
    }
    Some([n[0][4], n[1][4], n[2][4], n[3][4]])
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// A satellite position rotated by the Earth's turn during the flight time `tau` (s).
fn sagnac(p: [f64; 3], tau: f64) -> [f64; 3] {
    let (s, c) = (OMEGA_E * tau).sin_cos();
    [c * p[0] + s * p[1], -s * p[0] + c * p[1], p[2]]
}

/// One least-squares fit: position and clock bias (m), satellite positions, residual RMS.
struct Fit {
    x: [f64; 4],
    sats: Vec<[f64; 3]>,
    rms: f64,
    converged: bool,
    lat: f64,
    lon: f64,
    alt: f64,
}

impl Fit {
    /// Converged, ranges agree to 5 km (almanac orbits), and where a balloon can be: four
    /// satellites always fit exactly, so a fix underground or in space is a bad satellite or
    /// wrong orbits.
    fn good(&self) -> bool {
        self.converged && self.rms < 5_000.0 && (-1_000.0..100_000.0).contains(&self.alt)
    }
}

fn fit(used: &[(Measurement, &Orbit)], tow: f64) -> Option<Fit> {
    if used.len() < 4 {
        return None;
    }
    let mut x = [0f64; 4];
    let mut resid = vec![0f64; used.len()];
    let mut sats = vec![[0f64; 3]; used.len()];
    let mut converged = false;
    for _ in 0..12 {
        let mut a = Vec::with_capacity(used.len());
        for (k, (m, o)) in used.iter().enumerate() {
            let tau = (m.range - x[3]) / C;
            let (p, clk) = o.position(tow - tau);
            sats[k] = sagnac(p, tau);
            let d = sub(sats[k], [x[0], x[1], x[2]]);
            let rho = norm(d);
            resid[k] = m.range - (rho + x[3] - clk * C);
            a.push([-d[0] / rho, -d[1] / rho, -d[2] / rho, 1.0]);
        }
        let dx = solve4(&a, &resid)?;
        x.iter_mut().zip(dx).for_each(|(x, d)| *x += d);
        if norm([dx[0], dx[1], dx[2]]) < 1e-3 {
            converged = true;
            break;
        }
    }
    let rms = (resid.iter().map(|r| r * r).sum::<f64>() / used.len() as f64).sqrt();
    let (lat, lon, alt) = ecef_to_geodetic(x[0], x[1], x[2]);
    Some(Fit { x, sats, rms, converged, lat, lon, alt })
}

/// Position (and velocity, with rates) from pseudoranges received at GPS time `tow` (s since the
/// GPS epoch, any 1024-week era: week × 604800 + time of week).
/// Satellites without an orbit are skipped; bad ones are left out while the fit is poor.
pub fn solve(nav: &NavData, tow: f64, meas: &[Measurement]) -> Option<Solution> {
    let mut used: Vec<(Measurement, &Orbit)> = meas.iter().filter_map(|m| nav.orbit(m.prn).map(|o| (*m, o))).collect();
    // Ranges near their true size, so the flight times are right to a few ms from the start.
    let min = used.iter().map(|(m, _)| m.range).fold(f64::MAX, f64::min);
    used.iter_mut().for_each(|(m, _)| m.range += 20_000_000.0 - min);
    let mut f = fit(&used, tow)?;
    // A poor fit: leave out the satellite whose absence fits best, while more than four are left
    // (the largest residual is often a good satellite pulled by the bad one).
    while !f.good() {
        if used.len() <= 4 {
            return None;
        }
        let (k, best) = (0..used.len())
            .filter_map(|k| {
                let mut rest = used.clone();
                rest.remove(k);
                Some((k, fit(&rest, tow)?))
            })
            .min_by(|a, b| a.1.rms.total_cmp(&b.1.rms))?;
        used.remove(k);
        f = best;
    }
    let Fit { x, sats, rms, lat, lon, alt, .. } = f;
    let ecef = [x[0], x[1], x[2]];
    // rate = line of sight · (v_sat − v) + drift.
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for (k, (m, o)) in used.iter().enumerate() {
        let Some(rate) = m.rate else { continue };
        let d = sub(sats[k], ecef);
        let rho = norm(d);
        let u = [d[0] / rho, d[1] / rho, d[2] / rho];
        let vs = o.velocity(tow - (m.range - x[3]) / C);
        a.push([-u[0], -u[1], -u[2], 1.0]);
        b.push(rate - (u[0] * vs[0] + u[1] * vs[1] + u[2] * vs[2]));
    }
    let enu_vel = (a.len() >= 4).then(|| solve4(&a, &b)).flatten().map(|v| {
        let (sl, cl) = lat.to_radians().sin_cos();
        let (so, co) = lon.to_radians().sin_cos();
        [-so * v[0] + co * v[1], -sl * co * v[0] - sl * so * v[1] + cl * v[2], cl * co * v[0] + cl * so * v[1] + sl * v[2]]
    });
    Some(Solution { lat, lon, alt, enu_vel, sats: used.len(), rms })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_dsp::geo::geodetic_to_ecef;

    fn orbit(prn: u8, omega0: f64, m0: f64) -> Orbit {
        Orbit { prn, toe: 216_000.0, sqrt_a: 5153.6, e: 0.01, i0: 0.96, omega0, omega_dot: -8.0e-9, w: 0.5, m0, healthy: true, ..Default::default() }
    }

    /// Ranges (and rates, for a receiver moving `vel` ECEF m/s) a receiver at `rx` measures.
    fn measure(nav: &NavData, rx: [f64; 3], vel: [f64; 3], tow: f64) -> Vec<Measurement> {
        let bias = 0.001 * C;
        let mut meas = Vec::new();
        for o in &nav.orbits {
            let (mut tau, mut p, mut clk) = (0.07, [0.0; 3], 0.0);
            for _ in 0..5 {
                let (q, c) = o.position(tow - tau);
                (p, clk) = (sagnac(q, tau), c);
                tau = norm(sub(p, rx)) / C;
            }
            let d = sub(p, rx);
            if d[0] * rx[0] + d[1] * rx[1] + d[2] * rx[2] < 0.0 {
                continue; // below the horizon
            }
            let u = d.map(|x| x / norm(d));
            let rel = sub(o.velocity(tow - tau), vel);
            let rate = u[0] * rel[0] + u[1] * rel[1] + u[2] * rel[2] + 3.0;
            meas.push(Measurement { prn: o.prn, range: norm(d) + bias - clk * C + 1234.5, rate: Some(rate) });
        }
        meas
    }

    #[test]
    fn solves_synthetic_ranges() {
        let nav = NavData { orbits: (0..24).map(|k| orbit(k + 1, (k % 6) as f64 * 1.047, k as f64 * 1.57 + (k % 6) as f64 * 0.4)).collect() };
        let (lat, lon, h): (f64, f64, f64) = (46.81, 6.94, 20_000.0);
        let rx = geodetic_to_ecef(lat, lon, h);
        // 10 m/s up.
        let (sl, cl) = lat.to_radians().sin_cos();
        let (so, co) = lon.to_radians().sin_cos();
        let up = [cl * co * 10.0, cl * so * 10.0, sl * 10.0];
        let meas = measure(&nav, rx, up, 216_500.0);
        assert!(meas.len() >= 5, "{} visible", meas.len());
        let s = solve(&nav, 216_500.0, &meas).unwrap();
        assert!((s.lat - lat).abs() < 1e-5 && (s.lon - lon).abs() < 1e-5 && (s.alt - h).abs() < 1.0, "{s:?}");
        let [e, n, u] = s.enu_vel.unwrap();
        assert!(e.hypot(n) < 0.5 && (u - 10.0).abs() < 0.5, "{:?}", s.enu_vel);
        // One satellite 50 km off is dropped, three are too few.
        let mut bad = meas.clone();
        bad[0].range += 50_000.0;
        assert_eq!(solve(&nav, 216_500.0, &bad).map(|s| s.sats), Some(meas.len() - 1), "{}", meas.len());
        assert!(solve(&nav, 216_500.0, &meas[..3]).is_none());
    }

    #[test]
    fn sem_almanac() {
        let nav = NavData::from_sem(include_str!("../testdata/sem_week0843_rs92.txt")).unwrap();
        assert_eq!(nav.orbits.len(), 10);
        let r = norm(nav.orbits[0].position(61_440.0).0);
        assert!((r - 26_560_000.0).abs() < 300_000.0, "{r}");
        assert!(NavData::from_sem("1 CURRENT.ALM\n 843 61440\n\n4 34 0 x").is_none());
        assert!(NavData::from_sem("<html>").is_none());
    }
}
