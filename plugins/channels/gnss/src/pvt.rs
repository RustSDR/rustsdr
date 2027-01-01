//! Satellite position from ephemeris (spec §7) and the least-squares position/time fix (spec §9).

use crate::nav::Ephemeris;

const MU: f64 = 3.986005e14; // WGS-84 gravitational constant, m³/s²
const MU_GALILEO: f64 = 3.986004418e14; // Galileo OS SIS ICD Table 66; CGCS2000 (BeiDou) the same
const OMEGA_E: f64 = 7.2921151467e-5; // Earth rotation rate, rad/s
const OMEGA_BDS: f64 = 7.2921150e-5; // CGCS2000 Earth rotation rate (BDS-SIS-ICD-B1I), rad/s
pub const C: f64 = 2.99792458e8; // speed of light, m/s
const F_REL: f64 = -4.442807633e-10; // relativistic correction constant, s/√m

/// A satellite's ECEF position (m) and clock correction (s) at a transmit time.
#[derive(Clone, Copy, Debug)]
pub struct SvState {
    pub pos: [f64; 3],
    pub clock: f64,
}

/// Wraps a time difference across the GPS week boundary (±302400 s), spec §7.
fn wrap_week(mut t: f64) -> f64 {
    if t > 302_400.0 {
        t -= 604_800.0;
    } else if t < -302_400.0 {
        t += 604_800.0;
    }
    t
}

/// SV ECEF position and clock correction at transmit time `t` (GPS seconds of week; BDT for a
/// BeiDou ephemeris), spec §7. BeiDou: MEO/IGSO only (a GEO ephemeris needs an extra rotation).
pub fn sv_state(e: &Ephemeris, t: f64) -> SvState {
    let a = e.sqrt_a * e.sqrt_a;
    let mu = if e.galileo || e.beidou { MU_GALILEO } else { MU };
    let we = if e.beidou { OMEGA_BDS } else { OMEGA_E };
    let n0 = (mu / (a * a * a)).sqrt();
    let tk = wrap_week(t - e.toe);
    let n = n0 + e.delta_n;
    let mk = e.m0 + n * tk;
    // Kepler's equation for the eccentric anomaly.
    let mut ek = mk;
    for _ in 0..12 {
        let d = (ek - e.e * ek.sin() - mk) / (1.0 - e.e * ek.cos());
        ek -= d;
        if d.abs() < 1e-13 {
            break;
        }
    }
    let nu = ((1.0 - e.e * e.e).sqrt() * ek.sin()).atan2(ek.cos() - e.e);
    let phi = nu + e.omega;
    let (s2, c2) = (2.0 * phi).sin_cos();
    let du = e.cus * s2 + e.cuc * c2;
    let dr = e.crs * s2 + e.crc * c2;
    let di = e.cis * s2 + e.cic * c2;
    let u = phi + du;
    let r = a * (1.0 - e.e * ek.cos()) + dr;
    let i = e.i0 + di + e.idot * tk;
    let (xp, yp) = (r * u.cos(), r * u.sin());
    let omega = e.omega0 + (e.omega_dot - we) * tk - we * e.toe;
    let (so, co) = omega.sin_cos();
    let (si, ci) = i.sin_cos();
    let pos = [
        xp * co - yp * ci * so,
        xp * so + yp * ci * co,
        yp * si,
    ];
    // Clock correction (spec §7), including the relativistic term.
    let f_rel = if e.galileo || e.beidou { -2.0 * mu.sqrt() / (C * C) } else { F_REL };
    let dtr = f_rel * e.e * e.sqrt_a * ek.sin();
    let dt = wrap_week(t - e.toc);
    let clock = e.af0 + e.af1 * dt + e.af2 * dt * dt + dtr - e.tgd;
    SvState { pos, clock }
}

/// A fix: ECEF position (m), clock bias (m), and DOP figures.
#[derive(Clone, Debug)]
pub struct Fix {
    pub pos: [f64; 3],
    pub clock_bias: f64,
    pub gdop: f64,
    pub pdop: f64,
    pub hdop: f64,
    pub vdop: f64,
    pub tdop: f64,
}

/// The satellite's position turned with the Earth during the signal's travel (Sagnac), spec §9.
fn sagnac(sp: &[f64; 3], pseudorange: f64) -> [f64; 3] {
    let (s, c) = (OMEGA_E * pseudorange / C).sin_cos();
    [c * sp[0] + s * sp[1], -s * sp[0] + c * sp[1], sp[2]]
}

/// Least-squares position/time from satellite ECEF positions and pseudoranges (spec §9).
/// Each `sv_pos` is the SV ECEF at transmit time; `pseudorange` is already SV-clock-corrected (m).
/// Needs ≥ 4 satellites. Iterates from Earth centre (or `guess`).
pub fn solve(sv_pos: &[[f64; 3]], pseudorange: &[f64], guess: Option<[f64; 3]>) -> Option<Fix> {
    let m = sv_pos.len();
    if m < 4 || pseudorange.len() != m {
        return None;
    }
    let mut r = guess.unwrap_or([0.0, 0.0, 0.0]);
    let mut b = 0.0f64;
    let mut h = vec![[0.0f64; 4]; m];
    for _ in 0..10 {
        let mut dy = vec![0.0f64; m];
        for i in 0..m {
            let rot = sagnac(&sv_pos[i], pseudorange[i]);
            let d = [rot[0] - r[0], rot[1] - r[1], rot[2] - r[2]];
            let range = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            dy[i] = pseudorange[i] - (range + b);
            h[i] = [-d[0] / range, -d[1] / range, -d[2] / range, 1.0];
        }
        let (delta, _) = lsq(&h, &dy)?;
        for k in 0..3 {
            r[k] += delta[k];
        }
        b += delta[3];
        if delta.iter().map(|x| x * x).sum::<f64>().sqrt() < 1e-4 {
            break;
        }
    }
    let (_, cov) = lsq(&h, &vec![0.0; m])?; // (HᵀH)⁻¹ at the solution
    let g = cov; // diagonal order x,y,z,t
    let pdop = (g[0] + g[1] + g[2]).sqrt();
    // Horizontal/vertical split in the local ENU frame.
    let (e_var, n_var, u_var) = enu_variance(&h, &r);
    Some(Fix {
        pos: r,
        clock_bias: b,
        gdop: (g[0] + g[1] + g[2] + g[3]).sqrt(),
        pdop,
        hdop: (e_var + n_var).sqrt(),
        vdop: u_var.sqrt(),
        tdop: g[3].sqrt(),
    })
}

/// One satellite's measurement for [`solve_corrected`].
pub struct Meas {
    /// GPS PRN and ephemeris IODE, which SBAS satellite corrections need; `None` for the others.
    pub gps: Option<(u8, u8)>,
    /// Transmit time (seconds of week) and the satellite's broadcast state there.
    pub t: f64,
    pub sv: SvState,
    /// Pseudorange before the satellite clock is applied, m.
    pub pr: f64,
}

/// The fix with SBAS satellite corrections where `sbas` (the corrections and the receiver time)
/// has current ones, then the troposphere (MOPS, always) and the SBAS grid ionosphere (where
/// known) taken out at the elevations a first fix gives, solved again. `doy`: day of year, for
/// the troposphere's season. Returns the fix, how many satellites got SBAS corrections and the
/// post-fit residual RMS (m).
pub fn solve_corrected(meas: &[Meas], sbas: Option<(&crate::sbas::Corrections, f64)>, doy: f64) -> Option<(Fix, usize, f64)> {
    let (mut pos, mut pr, mut n) = (Vec::new(), Vec::new(), 0);
    for m in meas {
        let (mut p, mut clock, mut rho) = (m.sv.pos, m.sv.clock, m.pr);
        if let (Some((c, now)), Some((prn, iode))) = (sbas, m.gps)
            && let Some(s) = c.satellite(prn, iode, now, m.t.rem_euclid(86_400.0))
        {
            p = std::array::from_fn(|i| p[i] + s.dpos[i]);
            clock += s.dclk;
            rho += s.prc;
            n += 1;
        }
        pos.push(p);
        pr.push(rho + C * clock);
    }
    let first = solve(&pos, &pr, None)?;
    let (lat, lon, h) = ecef_to_geodetic(first.pos[0], first.pos[1], first.pos[2]);
    let (lat, lon) = (lat.to_radians(), lon.to_radians());
    for (rho, p) in pr.iter_mut().zip(&pos) {
        let (az, el) = az_el(&first.pos, p);
        let (az, el) = (az.to_radians(), el.to_radians());
        *rho -= crate::sbas::tropo(lat, h, el, doy) + sbas.and_then(|(c, now)| c.iono(lat, lon, az, el, now)).unwrap_or(0.0);
    }
    let fix = solve(&pos, &pr, Some(first.pos))?;
    let rms = residual_rms(&pos, &pr, &fix);
    Some((fix, n, rms))
}

/// Post-fit pseudorange residual RMS (m), the fix-quality gate.
fn residual_rms(sv_pos: &[[f64; 3]], pr: &[f64], fix: &Fix) -> f64 {
    let mut s = 0.0;
    for (p, &rho) in sv_pos.iter().zip(pr) {
        let p = sagnac(p, rho);
        let d = [p[0] - fix.pos[0], p[1] - fix.pos[1], p[2] - fix.pos[2]];
        let range = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let r = rho - (range + fix.clock_bias);
        s += r * r;
    }
    (s / pr.len() as f64).sqrt()
}

/// Solves `H·x = y` in the least-squares sense via the normal equations, returning `x` and the
/// diagonal of `(HᵀH)⁻¹` (the DOP variances).
fn lsq(h: &[[f64; 4]], y: &[f64]) -> Option<([f64; 4], [f64; 4])> {
    let mut ata = [[0.0f64; 4]; 4];
    let mut aty = [0.0f64; 4];
    for (hi, &yi) in h.iter().zip(y) {
        for a in 0..4 {
            aty[a] += hi[a] * yi;
            for b in 0..4 {
                ata[a][b] += hi[a] * hi[b];
            }
        }
    }
    let inv = inverse4(&ata)?;
    let mut x = [0.0f64; 4];
    for a in 0..4 {
        for b in 0..4 {
            x[a] += inv[a][b] * aty[b];
        }
    }
    Some((x, [inv[0][0], inv[1][1], inv[2][2], inv[3][3]]))
}

/// East/north/up variances of `(HᵀH)⁻¹` at receiver position `r`, for HDOP/VDOP.
fn enu_variance(h: &[[f64; 4]], r: &[f64; 3]) -> (f64, f64, f64) {
    let (lat, lon, _) = ecef_to_geodetic(r[0], r[1], r[2]);
    let (sl, cl) = lat.to_radians().sin_cos();
    let (so, co) = lon.to_radians().sin_cos();
    // Rotate the position part of each H row into ENU, then recompute the covariance diagonal.
    let rot = |v: &[f64; 4]| {
        [
            -so * v[0] + co * v[1],
            -sl * co * v[0] - sl * so * v[1] + cl * v[2],
            cl * co * v[0] + cl * so * v[1] + sl * v[2],
            v[3],
        ]
    };
    let henu: Vec<[f64; 4]> = h.iter().map(rot).collect();
    let (_, diag) = lsq(&henu, &vec![0.0; henu.len()]).unwrap_or(([0.0; 4], [0.0; 4]));
    (diag[0], diag[1], diag[2])
}

/// Inverts a 4×4 matrix by Gauss-Jordan; `None` if singular.
fn inverse4(a: &[[f64; 4]; 4]) -> Option<[[f64; 4]; 4]> {
    let mut m = [[0.0f64; 8]; 4];
    for i in 0..4 {
        m[i][..4].copy_from_slice(&a[i]);
        m[i][4 + i] = 1.0;
    }
    for col in 0..4 {
        let piv = (col..4).max_by(|&x, &y| m[x][col].abs().total_cmp(&m[y][col].abs()))?;
        if m[piv][col].abs() < 1e-12 {
            return None;
        }
        m.swap(col, piv);
        let d = m[col][col];
        for v in &mut m[col] {
            *v /= d;
        }
        let pivot = m[col]; // [f64; 8] is Copy
        for (row, mrow) in m.iter_mut().enumerate() {
            if row != col {
                let factor = mrow[col];
                for (v, &pv) in mrow.iter_mut().zip(pivot.iter()) {
                    *v -= factor * pv;
                }
            }
        }
    }
    let mut inv = [[0.0f64; 4]; 4];
    for i in 0..4 {
        inv[i].copy_from_slice(&m[i][4..]);
    }
    Some(inv)
}

pub use sdr_dsp::geo::{ecef_to_geodetic, geodetic_to_ecef};

/// Azimuth and elevation (degrees) of an ECEF satellite as seen from an ECEF receiver.
pub fn az_el(rx: &[f64; 3], sv: &[f64; 3]) -> (f64, f64) {
    let (lat, lon, _) = ecef_to_geodetic(rx[0], rx[1], rx[2]);
    let (sl, cl) = lat.to_radians().sin_cos();
    let (so, co) = lon.to_radians().sin_cos();
    let d = [sv[0] - rx[0], sv[1] - rx[1], sv[2] - rx[2]];
    let east = -so * d[0] + co * d[1];
    let north = -sl * co * d[0] - sl * so * d[1] + cl * d[2];
    let up = cl * co * d[0] + cl * so * d[1] + sl * d[2];
    let az = east.atan2(north).to_degrees().rem_euclid(360.0);
    let el = up.atan2((east * east + north * north).sqrt()).to_degrees();
    (az, el)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geodetic_round_trip() {
        let (lat, lon, alt) = (55.68, 12.57, 40.0);
        let e = geodetic_to_ecef(lat, lon, alt);
        let (la, lo, al) = ecef_to_geodetic(e[0], e[1], e[2]);
        assert!((la - lat).abs() < 1e-7 && (lo - lon).abs() < 1e-7 && (al - alt).abs() < 1e-3);
    }

    #[test]
    fn circular_orbit_radius_matches_semi_major_axis() {
        // A near-circular ephemeris: the computed geocentric radius ≈ the semi-major axis.
        let e = Ephemeris {
            sqrt_a: 5153.6,
            e: 0.0,
            toe: 0.0,
            toc: 0.0,
            m0: 0.3,
            i0: 0.95,
            omega0: 0.1,
            omega: 0.2,
            ..Default::default()
        };
        let s = sv_state(&e, 0.0);
        let radius = (s.pos[0].powi(2) + s.pos[1].powi(2) + s.pos[2].powi(2)).sqrt();
        let a = e.sqrt_a * e.sqrt_a;
        assert!((radius - a).abs() < 1.0, "radius {radius} vs a {a}");
    }

    #[test]
    fn least_squares_recovers_a_hand_built_fix() {
        // Put four satellites at known ECEF points, a known receiver and clock bias; build exact
        // pseudoranges; the solver must recover both to well under a metre.
        let rx = geodetic_to_ecef(48.0, 11.0, 500.0);
        let bias = 12_345.0; // metres (receiver clock)
        let svs = [
            geodetic_to_ecef(60.0, 10.0, 20_200_000.0),
            geodetic_to_ecef(40.0, 30.0, 20_200_000.0),
            geodetic_to_ecef(50.0, -10.0, 20_200_000.0),
            geodetic_to_ecef(30.0, 5.0, 20_200_000.0),
            geodetic_to_ecef(55.0, 20.0, 20_200_000.0),
        ];
        let pr: Vec<f64> = svs
            .iter()
            .map(|s| {
                let d = [s[0] - rx[0], s[1] - rx[1], s[2] - rx[2]];
                (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() + bias
            })
            .collect();
        // Build without Sagnac to match the plain geometry above (ranges computed statically).
        let sv_vec: Vec<[f64; 3]> = svs.to_vec();
        let fix = solve_no_sagnac(&sv_vec, &pr).expect("a fix");
        for (k, (&got, &want)) in fix.pos.iter().zip(rx.iter()).enumerate() {
            assert!((got - want).abs() < 1e-3, "axis {k}: {got} vs {want}");
        }
        assert!((fix.clock_bias - bias).abs() < 1e-3, "bias {}", fix.clock_bias);
        assert!(fix.pdop > 0.0 && fix.pdop < 100.0);
    }

    /// The solver without the Earth-rotation term, so a statically built geometry closes exactly.
    fn solve_no_sagnac(sv_pos: &[[f64; 3]], pr: &[f64]) -> Option<Fix> {
        let m = sv_pos.len();
        let mut r = [0.0; 3];
        let mut b = 0.0;
        let mut h = vec![[0.0f64; 4]; m];
        for _ in 0..12 {
            let mut dy = vec![0.0; m];
            for i in 0..m {
                let d = [sv_pos[i][0] - r[0], sv_pos[i][1] - r[1], sv_pos[i][2] - r[2]];
                let range = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                dy[i] = pr[i] - (range + b);
                h[i] = [-d[0] / range, -d[1] / range, -d[2] / range, 1.0];
            }
            let (delta, _) = lsq(&h, &dy)?;
            for k in 0..3 {
                r[k] += delta[k];
            }
            b += delta[3];
        }
        let (_, g) = lsq(&h, &vec![0.0; m])?;
        Some(Fix { pos: r, clock_bias: b, gdop: 0.0, pdop: (g[0] + g[1] + g[2]).sqrt(), hdop: 0.0, vdop: 0.0, tdop: g[3].sqrt() })
    }
}
