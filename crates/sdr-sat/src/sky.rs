//! Where the Sun, the Moon, bright stars and strong radio sources are in the sky from a place on
//! the ground: textbook low-precision formulas (the Astronomical Almanac's Sun and Moon series,
//! the IAU sidereal time, the classic precession rates), good to a few hundredths of a degree for
//! the Sun and stars and a few tenths for the Moon. Enough to point an antenna; not for telescopes.
//! Times are Unix seconds (UTC); angles in degrees.

use crate::Geo;

/// A fixed object of the sky: name, J2000 right ascension and declination (degrees), and whether
/// it is a radio source rather than a bright star.
pub struct Star {
    pub name: &'static str,
    pub ra: f64,
    pub dec: f64,
    pub radio: bool,
}

const fn s(name: &'static str, ra: f64, dec: f64, radio: bool) -> Star {
    Star { name, ra, dec, radio }
}

/// The brightest stars and the strongest radio sources (J2000).
pub const STARS: &[Star] = &[
    s("Sirius", 101.2872, -16.7161, false),
    s("Canopus", 95.9880, -52.6957, false),
    s("Arcturus", 213.9153, 19.1824, false),
    s("Vega", 279.2347, 38.7837, false),
    s("Capella", 79.1723, 45.9980, false),
    s("Rigel", 78.6345, -8.2016, false),
    s("Procyon", 114.8255, 5.2250, false),
    s("Betelgeuse", 88.7929, 7.4071, false),
    s("Achernar", 24.4285, -57.2368, false),
    s("Altair", 297.6958, 8.8683, false),
    s("Aldebaran", 68.9802, 16.5093, false),
    s("Antares", 247.3519, -26.4320, false),
    s("Spica", 201.2983, -11.1613, false),
    s("Pollux", 116.3290, 28.0262, false),
    s("Fomalhaut", 344.4127, -29.6222, false),
    s("Deneb", 310.3580, 45.2803, false),
    s("Regulus", 152.0930, 11.9672, false),
    s("Polaris", 37.9546, 89.2641, false),
    s("Cassiopeia A", 350.8660, 58.8150, true),
    s("Cygnus A", 299.8680, 40.7340, true),
    s("Taurus A (Crab)", 83.6330, 22.0150, true),
    s("Virgo A (M87)", 187.7060, 12.3910, true),
    s("Sagittarius A (galactic centre)", 266.4170, -29.0080, true),
];

/// Days since J2000.0 (2000-01-01 12:00 UT).
fn days(unix: f64) -> f64 {
    unix / 86_400.0 + 2_440_587.5 - 2_451_545.0
}

fn sin(d: f64) -> f64 {
    d.to_radians().sin()
}

fn cos(d: f64) -> f64 {
    d.to_radians().cos()
}

/// Greenwich mean sidereal time, degrees (IAU 1982 in its days-since-J2000 form).
pub fn gmst_deg(unix: f64) -> f64 {
    let d = days(unix);
    let t = d / 36_525.0;
    (280.460_618_37 + 360.985_647_366_29 * d + 0.000_387_933 * t * t).rem_euclid(360.0)
}

/// Right ascension and declination from ecliptic longitude and latitude at obliquity `eps`.
fn equatorial(lon: f64, lat: f64, eps: f64) -> (f64, f64) {
    let ra = (sin(lon) * cos(eps) - lat.to_radians().tan() * sin(eps)).atan2(cos(lon));
    let dec = (sin(lat) * cos(eps) + cos(lat) * sin(eps) * sin(lon)).asin();
    (ra.to_degrees().rem_euclid(360.0), dec.to_degrees())
}

/// The Sun's apparent right ascension and declination.
pub fn sun(unix: f64) -> (f64, f64) {
    let n = days(unix);
    let l = 280.460 + 0.985_647_4 * n;
    let g = 357.528 + 0.985_600_3 * n;
    let lon = l + 1.915 * sin(g) + 0.020 * sin(2.0 * g);
    equatorial(lon, 0.0, 23.439 - 0.000_000_4 * n)
}

/// The Moon's geocentric right ascension, declination and horizontal parallax.
pub fn moon(unix: f64) -> (f64, f64, f64) {
    let t = days(unix) / 36_525.0;
    let lon = 218.32 + 481_267.881 * t + 6.29 * sin(135.0 + 477_198.87 * t) - 1.27 * sin(259.3 - 413_335.36 * t)
        + 0.66 * sin(235.7 + 890_534.22 * t)
        + 0.21 * sin(269.9 + 954_397.74 * t)
        - 0.19 * sin(357.5 + 35_999.05 * t)
        - 0.11 * sin(186.5 + 966_404.03 * t);
    let lat = 5.13 * sin(93.3 + 483_202.02 * t) + 0.28 * sin(228.2 + 960_400.89 * t) - 0.28 * sin(318.3 + 6_003.15 * t)
        - 0.17 * sin(217.6 - 407_332.21 * t);
    let par = 0.9508 + 0.0518 * cos(135.0 + 477_198.87 * t) + 0.0095 * cos(259.3 - 413_335.36 * t)
        + 0.0078 * cos(235.7 + 890_534.22 * t)
        + 0.0028 * cos(269.9 + 954_397.74 * t);
    let (ra, dec) = equatorial(lon, lat, 23.439 - 0.013 * t);
    (ra, dec, par)
}

/// J2000 coordinates moved to the date (precession only, the yearly rates m = 3.075 s and
/// n = 1.336 s; proper motion and nutation left out).
pub fn precess(ra: f64, dec: f64, unix: f64) -> (f64, f64) {
    let years = days(unix) / 365.25;
    let (m, n) = (3.075 * 15.0 / 3600.0, 1.336 * 15.0 / 3600.0);
    let dra = (m + n * sin(ra) * dec.to_radians().tan()) * years;
    let ddec = n * cos(ra) * years;
    ((ra + dra).rem_euclid(360.0), dec + ddec)
}

/// Azimuth (from north, through east) and altitude of a body at `ra`/`dec` seen from `obs`.
pub fn alt_az(ra: f64, dec: f64, obs: Geo, unix: f64) -> (f64, f64) {
    let h = gmst_deg(unix) + obs.lon - ra;
    let alt = (sin(obs.lat) * sin(dec) + cos(obs.lat) * cos(dec) * cos(h)).asin().to_degrees();
    let az = (-sin(h)).atan2(dec.to_radians().tan() * cos(obs.lat) - sin(obs.lat) * cos(h)).to_degrees();
    (az.rem_euclid(360.0), alt)
}

/// The Sun's azimuth and altitude.
pub fn sun_az_alt(obs: Geo, unix: f64) -> (f64, f64) {
    let (ra, dec) = sun(unix);
    alt_az(ra, dec, obs, unix)
}

/// The Moon's azimuth and altitude from the surface (parallax lowers it by up to a degree).
pub fn moon_az_alt(obs: Geo, unix: f64) -> (f64, f64) {
    let (ra, dec, par) = moon(unix);
    let (az, alt) = alt_az(ra, dec, obs, unix);
    (az, alt - par * cos(alt))
}

/// A star's azimuth and altitude now.
pub fn star_az_alt(star: &Star, obs: Geo, unix: f64) -> (f64, f64) {
    let (ra, dec) = precess(star.ra, star.dec, unix);
    alt_az(ra, dec, obs, unix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() < tol, "{a} vs {b}");
    }

    #[test]
    fn sidereal_time() {
        // Meeus, Astronomical Algorithms, examples 12.a and 12.b.
        near(gmst_deg(545_011_200.0), 197.693_195, 1e-4);
        near(gmst_deg(545_080_860.0), 128.737_873_4, 1e-4);
    }

    #[test]
    fn star_altitude_and_azimuth() {
        // Meeus example 13.b: RA 23h09m16.641s, Dec −6°43'11.61" seen from Washington
        // (38°55'17" N, 77°03'56" W) on 1987-04-10 at 19:21 UT: altitude 15.1249°, azimuth
        // 68.0337° from the south, so 248.0337° from the north.
        let obs = Geo { lat: 38.921_389, lon: -77.065_556, alt_km: 0.0 };
        let (az, alt) = alt_az(347.319_337_5, -6.719_891_7, obs, 545_080_860.0);
        near(alt, 15.1249, 0.01);
        near(az, 248.0337, 0.01);
    }

    #[test]
    fn sun_position() {
        // Meeus example 25.a, 1992-10-13 0h: RA 198.38083°, Dec −7.78361°.
        let (ra, dec) = sun(718_934_400.0);
        near(ra, 198.380_83, 0.02);
        near(dec, -7.783_61, 0.02);
        // March equinox 2024 (03:06 UT): at the equator on the Greenwich meridian the Sun stands
        // overhead at local noon (12:07 UT with the equation of time).
        let (_, alt) = sun_az_alt(Geo::default(), 1_710_936_420.0);
        assert!(alt > 89.0, "{alt}");
        // Six hours later it has set: due west, on the horizon.
        let (az, alt) = sun_az_alt(Geo::default(), 1_710_936_420.0 + 6.0 * 3600.0);
        near(az, 270.0, 1.0);
        near(alt, 0.0, 2.0);
    }

    #[test]
    fn moon_position() {
        // Meeus example 47.a, 1992-04-12 0h: RA 134.688470°, Dec 13.768368°, parallax 0.991990°.
        let (ra, dec, par) = moon(703_036_800.0);
        near(ra, 134.688_47, 0.3);
        near(dec, 13.768_368, 0.3);
        near(par, 0.991_99, 0.01);
    }

    #[test]
    fn precession() {
        // Meeus example 21.b, θ Persei from J2000 to 2028-11-13.19: 41.547214°, 49.348483°
        // (that includes its proper motion, a few thousandths of a degree).
        let (ra, dec) = precess(41.054_063, 49.227_750, 1_857_702_816.0);
        near(ra, 41.547_214, 0.01);
        near(dec, 49.348_483, 0.01);
    }

    #[test]
    fn polaris_stands_at_the_latitude() {
        let polaris = STARS.iter().find(|s| s.name == "Polaris").unwrap();
        let obs = Geo { lat: 55.7, lon: 12.6, alt_km: 0.0 };
        for h in 0..24 {
            let (az, alt) = star_az_alt(polaris, obs, 1_710_936_420.0 + h as f64 * 3600.0);
            near(alt, 55.7, 1.0);
            assert!(!(2.0..358.0).contains(&az), "{az}");
        }
    }
}
