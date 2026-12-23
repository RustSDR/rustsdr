//! GPS orbits from a SEM almanac and a pseudorange position fix, for the RS92, which sends raw GPS
//! measurements instead of a position. Ported from xng (`crates/xng-mode-sonde/src/rs92/gps.rs`,
//! MIT OR Apache-2.0, © Kevin Elliott and the xng contributors; used under MIT, see
//! THIRD_PARTY.md). Satellite positions follow IS-GPS-200 (table 20-IV); the fix is iterated least
//! squares over position and receiver clock, then velocity over the range rates and clock drift.
//!
//! The almanac puts a fix a few hundred metres to a few km off; RINEX broadcast ephemerides
//! (navigation files, version 2 or 3, GPS records) with their harmonic corrections give metres.
//! Both are downloaded only when the user asks.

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
    /// Broadcast ephemeris only (zero from an almanac): mean motion correction, inclination rate,
    /// the six harmonic corrections, clock drift rate, clock reference time and group delay.
    pub delta_n: f64,
    pub idot: f64,
    pub cuc: f64,
    pub cus: f64,
    pub crc: f64,
    pub crs: f64,
    pub cic: f64,
    pub cis: f64,
    pub af2: f64,
    pub toc: f64,
    pub tgd: f64,
    /// How far from `toe` an ephemeris is used (s); zero for an almanac, used at any time.
    pub valid_s: f64,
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
        let m = self.m0 + ((MU / (a * a * a)).sqrt() + self.delta_n) * tk;
        let mut ecc = m;
        for _ in 0..12 {
            ecc = m + self.e * ecc.sin();
        }
        let nu = ((1.0 - self.e * self.e).sqrt() * ecc.sin()).atan2(ecc.cos() - self.e);
        let phi = nu + self.w;
        let (s2, c2) = (2.0 * phi).sin_cos();
        let u = phi + self.cus * s2 + self.cuc * c2;
        let r = a * (1.0 - self.e * ecc.cos()) + self.crs * s2 + self.crc * c2;
        let i = self.i0 + self.idot * tk + self.cis * s2 + self.cic * c2;
        let (xp, yp) = (r * u.cos(), r * u.sin());
        // Ω0 is referred to the start of the week.
        let om = self.omega0 + (self.omega_dot - OMEGA_E) * tk - OMEGA_E * self.toe.rem_euclid(WEEK);
        let (so, co) = om.sin_cos();
        let pos = [xp * co - yp * i.cos() * so, xp * so + yp * i.cos() * co, yp * i.sin()];
        let tc = wrap(t - self.toc);
        let clock = self.af0 + self.af1 * tc + self.af2 * tc * tc + F_REL * self.e * self.sqrt_a * ecc.sin() - self.tgd;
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
                toc: week.rem_euclid(1024.0) * WEEK + toa,
                ..Default::default()
            });
        }
        orbits.retain(Orbit::sane);
        (!orbits.is_empty()).then_some(NavData { orbits })
    }

    /// Parses a RINEX navigation file (version 2 GPS or version 3 mixed): its GPS broadcast
    /// ephemerides, each used within four hours of its reference time. Other systems are skipped.
    pub fn from_rinex(text: &str) -> Option<NavData> {
        let mut lines = text.lines();
        let first = lines.next()?;
        if !first.get(60..)?.starts_with("RINEX VERSION") || !first.get(20..21).is_some_and(|t| t == "N") {
            return None;
        }
        let v3 = first.get(..9)?.trim().parse::<f64>().ok()? >= 3.0;
        lines.by_ref().find(|l| l.get(60..).is_some_and(|h| h.starts_with("END OF HEADER")))?;
        // Fixed-width numbers with Fortran exponents; values may touch.
        let num = |l: &str, at: usize| -> f64 {
            l.get(at..(at + 19).min(l.len())).map_or(0.0, |f| f.trim().replace(['D', 'd'], "E").parse().unwrap_or(f64::NAN))
        };
        let (indent, first_at) = if v3 { (4, 23) } else { (3, 22) };
        // A record starts at a line whose first columns are not blank (the system letter, or the
        // PRN in version 2); its broadcast-orbit lines follow, indented. Line counts differ by
        // system and version, so records are split that way rather than counted.
        let continues = |l: &str| l.len() > indent && l.as_bytes()[..indent].iter().all(|&b| b == b' ');
        let lines: Vec<&str> = lines.filter(|l| !l.trim().is_empty()).collect();
        let mut orbits = Vec::new();
        let mut k = 0;
        while k < lines.len() {
            let l = lines[k];
            let n = lines[k + 1..].iter().take_while(|r| continues(r)).count();
            let rest = &lines[k + 1..k + 1 + n];
            k += 1 + n;
            if continues(l) || n < 7 || (v3 && !l.starts_with('G')) {
                continue;
            }
            let prn: u8 = l.get(if v3 { 1..3 } else { 0..2 }).and_then(|p| p.trim().parse().ok()).unwrap_or(0);
            let epoch: Vec<f64> = l.get(if v3 { 4..23 } else { 3..22 }).unwrap_or("").split_whitespace().filter_map(|x| x.parse().ok()).collect();
            let [y, mo, d, h, mi, sec] = epoch[..] else { continue };
            let y = if y < 80.0 { y + 2000.0 } else if y < 100.0 { y + 1900.0 } else { y };
            let o: Vec<[f64; 4]> = rest.iter().map(|r| std::array::from_fn(|j| num(r, indent + 19 * j))).collect();
            let [af0, af1, af2] = std::array::from_fn(|j| num(l, first_at + 19 * j));
            let week = o[4][2].rem_euclid(1024.0);
            let orbit = Orbit {
                prn,
                toe: week * WEEK + o[2][0],
                toc: gps_seconds(y as i64, mo as i64, d as i64) + h * 3600.0 + mi * 60.0 + sec,
                af0,
                af1,
                af2,
                crs: o[0][1],
                delta_n: o[0][2],
                m0: o[0][3],
                cuc: o[1][0],
                e: o[1][1],
                cus: o[1][2],
                sqrt_a: o[1][3],
                cic: o[2][1],
                omega0: o[2][2],
                cis: o[2][3],
                i0: o[3][0],
                crc: o[3][1],
                w: o[3][2],
                omega_dot: o[3][3],
                idot: o[4][0],
                healthy: o[5][1] == 0.0,
                tgd: o[5][2],
                valid_s: 4.0 * 3600.0,
            };
            let finite = [orbit.af2, orbit.crs, orbit.delta_n, orbit.cuc, orbit.cus, orbit.cic, orbit.cis, orbit.crc, orbit.idot, orbit.tgd].iter().all(|v| v.is_finite());
            if prn > 0 && finite && orbit.sane() {
                orbit.toc.is_finite().then(|| orbits.push(orbit));
            }
        }
        (!orbits.is_empty()).then_some(NavData { orbits })
    }

    /// A RINEX navigation file cut to its header and GPS records (a mixed daily file is mostly
    /// other systems): what is handed to the decoder.
    pub fn rinex_gps_only(text: &str) -> String {
        let v3 = text.get(..9).and_then(|v| v.trim().parse::<f64>().ok()).is_some_and(|v| v >= 3.0);
        let (mut out, mut header, mut keep) = (String::new(), true, true);
        for l in text.lines() {
            if !header && v3 && !l.starts_with(' ') {
                keep = l.starts_with('G');
            }
            if header || keep {
                out.push_str(l);
                out.push('\n');
            }
            header &= !l.get(60..).is_some_and(|h| h.starts_with("END OF HEADER"));
        }
        out
    }

    /// A SEM almanac or a RINEX navigation file, whichever `text` is.
    pub fn parse(text: &str) -> Option<NavData> {
        Self::from_rinex(text).or_else(|| Self::from_sem(text))
    }

    /// Adds `other`'s orbits, replacing those of the same kind (almanac or ephemerides).
    pub fn merge(&mut self, other: NavData) {
        let eph = |o: &Orbit| o.valid_s > 0.0;
        if let Some(kind) = other.orbits.first().map(eph) {
            self.orbits.retain(|o| eph(o) != kind);
        }
        self.orbits.extend(other.orbits);
    }

    /// A healthy satellite's orbit for GPS time `t`: the nearest ephemeris still valid then, or else
    /// the almanac's.
    fn orbit(&self, prn: u8, t: f64) -> Option<&Orbit> {
        self.orbits
            .iter()
            .filter(|o| o.prn == prn && o.healthy && (o.valid_s == 0.0 || wrap(t - o.toe).abs() <= o.valid_s))
            .min_by(|a, b| ((a.valid_s == 0.0), wrap(t - a.toe).abs()).partial_cmp(&((b.valid_s == 0.0), wrap(t - b.toe).abs())).unwrap_or(std::cmp::Ordering::Equal))
    }
}

/// GPS seconds at 00:00 of a calendar date, weeks counted mod 1024 (leap seconds aside: the
/// navigation files give GPS time).
fn gps_seconds(y: i64, m: i64, d: i64) -> f64 {
    // Days from 1970-01-01 (civil-from-days inverse).
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    ((days - 3657) as f64 * 86_400.0).rem_euclid(ERA)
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
    let mut used: Vec<(Measurement, &Orbit)> = meas.iter().filter_map(|m| nav.orbit(m.prn, tow).map(|o| (*m, o))).collect();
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
pub(crate) mod tests {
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

    /// One GPS record in RINEX 3 and 2 layout from `o`'s values (toe in week 2450).
    pub(crate) fn rinex_record(o: &Orbit, v3: bool) -> String {
        let f = |x: f64| format!("{:>19}", format!("{x:.12E}").replace('E', "D"));
        let row = |v: [f64; 4]| format!("{}{}\n", if v3 { "    " } else { "   " }, v.map(f).concat());
        let sow = o.toe.rem_euclid(WEEK);
        let (h, mi) = ((sow % 86_400.0 / 3600.0).floor(), 0.0);
        // Week 2450 starts on a Sunday, 2026-12-20; the epoch is toe's day of week.
        let d = 20.0 + (sow / 86_400.0).floor();
        let head = if v3 { format!("G{:02} 2026 12 {d:02} {h:02} {mi:02} 00", o.prn) } else { format!("{:2} 26 12 {d:2} {h:2} {mi:2} 0.0", o.prn) };
        let mut s = format!("{head:<width$}{}{}{}\n", f(o.af0), f(o.af1), f(o.af2), width = if v3 { 23 } else { 22 });
        for v in [
            [1.0, o.crs, o.delta_n, o.m0],
            [o.cuc, o.e, o.cus, o.sqrt_a],
            [sow, o.cic, o.omega0, o.cis],
            [o.i0, o.crc, o.w, o.omega_dot],
            [o.idot, 1.0, 2450.0, 0.0],
            [2.0, 0.0, o.tgd, 1.0],
            [sow - 30.0, 4.0, 0.0, 0.0],
        ] {
            s += &row(v);
        }
        s
    }

    pub(crate) fn header(v3: bool) -> String {
        let (v, t) = if v3 { ("3.04", "N: GNSS NAV DATA    M: MIXED") } else { ("2.11", "N: GPS NAV DATA") };
        format!("{:<60}RINEX VERSION / TYPE\n{:<60}END OF HEADER\n", format!("{v:>9}{:11}{t}", ""), "")
    }

    #[test]
    fn rinex_ephemerides_v2_and_v3() {
        let toe = 2450.0f64.rem_euclid(1024.0) * WEEK + 3.0 * 86_400.0 + 7_200.0;
        let o = Orbit {
            prn: 7,
            toe,
            toc: toe,
            af0: 1.2e-4,
            af1: -3.0e-12,
            sqrt_a: 5153.7,
            e: 0.012,
            i0: 0.96,
            omega0: -1.2,
            omega_dot: -8.1e-9,
            w: 0.7,
            m0: 2.1,
            healthy: true,
            delta_n: 4.5e-9,
            idot: 2.0e-10,
            cuc: 1.5e-6,
            cus: 8.0e-6,
            crc: 230.0,
            crs: 25.0,
            cic: 1.0e-7,
            cis: -6.0e-8,
            tgd: -1.1e-8,
            valid_s: 4.0 * 3600.0,
            ..Default::default()
        };
        // Another system's record in between is skipped, whatever its line count, and cut out.
        let glonass = "R05 2026 12 23 02 00 00 1.0D-05 0.0D+00 0.0D+00\n".to_string() + &"    1.0D+00 1.0D+00 1.0D+00 1.0D+00\n".repeat(4);
        for v3 in [true, false] {
            let text = header(v3) + &if v3 { glonass.clone() } else { String::new() } + &rinex_record(&o, v3);
            let nav = NavData::parse(&text).unwrap_or_else(|| panic!("{text}"));
            let cut = NavData::rinex_gps_only(&text);
            assert!(!cut.contains("R05") && cut.len() == text.len() - if v3 { glonass.len() } else { 0 });
            assert_eq!(nav.orbits.len(), 1);
            let got = &nav.orbits[0];
            assert_eq!((got.prn, got.toe, got.toc), (7, toe, toe), "v3 {v3}");
            let t = toe + 1800.0;
            let (p, c) = got.position(t);
            let (q, d) = o.position(t);
            assert!(norm(sub(p, q)) < 1e-3 && (c - d).abs() < 1e-15, "{p:?} {q:?}");
            // The harmonic corrections move it by tens to hundreds of metres.
            let plain = Orbit { cuc: 0.0, cus: 0.0, crc: 0.0, crs: 0.0, cic: 0.0, cis: 0.0, ..o.clone() };
            let off = norm(sub(plain.position(t).0, q));
            assert!((10.0..2_000.0).contains(&off), "{off}");
            // Used within four hours of toe only.
            assert!(nav.orbit(7, t).is_some() && nav.orbit(7, toe + 5.0 * 3600.0).is_none());
        }
        // Merged with an almanac, the ephemeris wins while valid and the almanac after.
        let mut nav = NavData::from_sem(include_str!("../testdata/sem_week0843_rs92.txt")).unwrap();
        let prn = nav.orbits[0].prn;
        let eph = NavData::from_rinex(&(header(true) + &rinex_record(&Orbit { prn, ..o.clone() }, true))).unwrap();
        nav.merge(eph);
        assert_eq!(nav.orbit(prn, toe).map(|o| o.valid_s), Some(4.0 * 3600.0));
        assert_eq!(nav.orbit(prn, toe + 9.0 * 3600.0).map(|o| o.valid_s), Some(0.0));
        // Not navigation data.
        assert!(NavData::from_rinex(&header(true).replace("N: GNSS", "O: GNSS")).is_none());
        assert!(NavData::from_rinex(&header(true)).is_none());
        assert!(NavData::parse("<html>").is_none());
    }

    /// A real navigation file (not in the repository):
    /// `RUSTSDR_RINEX=path cargo test -p sdr-ch-sonde real_rinex -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_rinex() {
        let Ok(path) = std::env::var("RUSTSDR_RINEX") else { return };
        let nav = NavData::from_rinex(&std::fs::read_to_string(path).unwrap()).unwrap();
        println!("{} GPS ephemerides", nav.orbits.len());
        for o in &nav.orbits {
            let (r, a) = (norm(o.position(o.toe).0), o.sqrt_a * o.sqrt_a);
            assert!(r > a * (1.0 - o.e) - 1_000.0 && r < a * (1.0 + o.e) + 1_000.0, "PRN {} {r}", o.prn);
            assert!(wrap(o.toe - o.toc).abs() < 7200.0, "PRN {} toe {} toc {}", o.prn, o.toe, o.toc);
        }
        // With an almanac of the same days (`RUSTSDR_SEM=path`): the two agree to within 10 km (the almanac's error).
        if let Ok(sem) = std::env::var("RUSTSDR_SEM") {
            let alm = NavData::from_sem(&std::fs::read_to_string(sem).unwrap()).unwrap();
            for o in nav.orbits.iter().filter(|o| o.healthy) {
                let Some(a) = alm.orbit(o.prn, o.toe) else { continue };
                let d = norm(sub(o.position(o.toe + 600.0).0, a.position(o.toe + 600.0).0));
                assert!(d < 10_000.0, "PRN {} {d} m apart", o.prn);
            }
        }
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
