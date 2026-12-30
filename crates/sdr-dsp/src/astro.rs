//! Radio astronomy maths for the 21 cm hydrogen line: long averages of power spectra, a baseline
//! from frequency switching or a reference spectrum, radial velocity from the Doppler shift, and
//! the correction to the local standard of rest (LSR). Textbook formulas: the radio velocity
//! convention, a low-precision Sun (about 0.01°) and the standard solar motion of 20 km/s.

use std::f64::consts::TAU;

/// Speed of light, m/s.
pub const C: f64 = 299_792_458.0;
/// Rest frequency of the neutral hydrogen hyperfine line, Hz.
pub const HI_REST_HZ: f64 = 1_420_405_751.768;

/// Radial velocity (m/s, positive = moving away) of a line seen at `f_hz`, radio convention
/// v = c·(f₀ − f)/f₀.
pub fn radio_velocity(f_hz: f64, rest_hz: f64) -> f64 {
    C * (rest_hz - f_hz) / rest_hz
}

/// Centre frequency (Hz) of bin `i` of an `n`-bin spectrum with DC in the middle.
pub fn bin_hz(i: usize, n: usize, centre_hz: f64, rate: f64) -> f64 {
    centre_hz + (i as f64 - n as f64 / 2.0) * rate / n as f64
}

/// A long average of spectrum frames: linear power summed per bin.
#[derive(Default, Clone, Debug)]
pub struct Integration {
    pub sum: Vec<f64>,
    pub frames: usize,
}

impl Integration {
    /// Adds one frame in dB; a frame of another length starts the sum over.
    pub fn add_db(&mut self, db: &[f32]) {
        if self.sum.len() != db.len() {
            self.sum = vec![0.0; db.len()];
            self.frames = 0;
        }
        for (s, d) in self.sum.iter_mut().zip(db) {
            *s += 10f64.powf(*d as f64 / 10.0);
        }
        self.frames += 1;
    }

    /// Mean linear power per bin.
    pub fn mean(&self) -> Vec<f64> {
        let k = self.frames.max(1) as f64;
        self.sum.iter().map(|s| s / k).collect()
    }
}

/// `on / off − 1` per bin: what the signal adds above the baseline, as a fraction of it. The
/// receiver's passband shape is in both and cancels.
pub fn relative(on: &[f64], off: &[f64]) -> Vec<f64> {
    on.iter().zip(off).map(|(a, b)| if *b > 0.0 { a / b - 1.0 } else { 0.0 }).collect()
}

/// Running mean over `k` bins (centred; shorter at the ends).
pub fn smooth(x: &[f64], k: usize) -> Vec<f64> {
    let h = k / 2;
    let mut pre = vec![0.0; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        pre[i + 1] = pre[i] + v;
    }
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(h), (i + h + 1).min(x.len()));
            (pre[b] - pre[a]) / (b - a) as f64
        })
        .collect()
}

/// The strongest line in a baseline-removed spectrum (smoothed over `k` bins, outer tenth of the
/// band left out for the filter roll-off): (radial velocity m/s, height).
pub fn peak_velocity(values: &[f64], centre_hz: f64, rate: f64, rest_hz: f64, k: usize) -> Option<(f64, f64)> {
    let n = values.len();
    let s = smooth(values, k.max(1));
    let (i, v) = (n / 10..n - n / 10).map(|i| (i, s[i])).max_by(|a, b| a.1.total_cmp(&b.1))?;
    Some((radio_velocity(bin_hz(i, n, centre_hz, rate), rest_hz), v))
}

/// Greenwich mean sidereal time, radians, at Unix time `unix` (seconds).
pub fn gmst(unix: f64) -> f64 {
    let d = unix / 86_400.0 + 2_440_587.5 - 2_451_545.0;
    (280.460_618_37 + 360.985_647_366_29 * d).to_radians().rem_euclid(TAU)
}

/// Azimuth (from north through east) and elevation to right ascension and declination, all in
/// radians, at latitude `lat` and local sidereal time `lst`.
pub fn azel_to_radec(az: f64, el: f64, lat: f64, lst: f64) -> (f64, f64) {
    let dec = (el.sin() * lat.sin() + el.cos() * lat.cos() * az.cos()).asin();
    let ha = (-el.cos() * az.sin()).atan2(lat.cos() * el.sin() - lat.sin() * el.cos() * az.cos());
    ((lst - ha).rem_euclid(TAU), dec)
}

fn unit(ra: f64, dec: f64) -> [f64; 3] {
    [dec.cos() * ra.cos(), dec.cos() * ra.sin(), dec.sin()]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The observer's velocity from the Earth's spin, m/s, equatorial axes (x to the equinox).
fn rotation_velocity(lat: f64, lst: f64) -> [f64; 3] {
    let v = 465.1 * lat.cos();
    [-v * lst.sin(), v * lst.cos(), 0.0]
}

/// The Earth's velocity around the Sun, m/s, equatorial axes: a Kepler orbit placed by the
/// low-precision solar longitude and anomaly.
fn orbit_velocity(unix: f64) -> [f64; 3] {
    let n = unix / 86_400.0 + 2_440_587.5 - 2_451_545.0;
    let g = (357.528 + 0.985_600_3 * n).to_radians();
    let centre = (1.915 * g.sin() + 0.020 * (2.0 * g).sin()).to_radians();
    let sun_lon = (280.460 + 0.985_647_4 * n).to_radians() + centre;
    let (theta, nu, e) = (sun_lon + TAU / 2.0, g + centre, 0.016_709f64);
    let k = 29_784.7 / (1.0 - e * e).sqrt();
    let (vr, vt) = (k * e * nu.sin(), k * (1.0 + e * nu.cos()));
    let (x, y) = (vr * theta.cos() - vt * theta.sin(), vr * theta.sin() + vt * theta.cos());
    let eps = 23.4393f64.to_radians();
    [x, y * eps.cos(), y * eps.sin()]
}

/// The Sun's motion relative to the LSR: 20 km/s towards RA 18h, Dec +30° (B1900), here in J2000.
fn solar_motion() -> [f64; 3] {
    let u = unit(270.9595f64.to_radians(), 30.0047f64.to_radians());
    u.map(|c| 20_000.0 * c)
}

/// What to add to a measured radial velocity (m/s) to refer it to the LSR, for a source at `ra`,
/// `dec` (radians) seen from latitude/longitude `lat`, `lon` (degrees) at Unix time `unix`.
pub fn lsr_correction_radec(unix: f64, lat: f64, lon: f64, ra: f64, dec: f64) -> f64 {
    let lst = gmst(unix) + lon.to_radians();
    let s = unit(ra, dec);
    dot(rotation_velocity(lat.to_radians(), lst), s) + dot(orbit_velocity(unix), s) + dot(solar_motion(), s)
}

/// [`lsr_correction_radec`] for an antenna pointed at azimuth/elevation `az`, `el` (degrees).
pub fn lsr_correction(unix: f64, lat: f64, lon: f64, az: f64, el: f64) -> f64 {
    let lst = gmst(unix) + lon.to_radians();
    let (ra, dec) = azel_to_radec(az.to_radians(), el.to_radians(), lat.to_radians(), lst);
    lsr_correction_radec(unix, lat, lon, ra, dec)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uniform numbers from a fixed-seed generator (no dependency for tests).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }
    }

    #[test]
    fn radio_velocity_of_a_shifted_line() {
        assert_eq!(radio_velocity(HI_REST_HZ, HI_REST_HZ), 0.0);
        // 1 MHz below the rest frequency: c·1e6/f₀ ≈ 211.06 km/s receding.
        let v = radio_velocity(HI_REST_HZ - 1e6, HI_REST_HZ);
        assert!((v - 211_061.0).abs() < 10.0, "{v}");
    }

    /// A hydrogen line 10 % above the noise at +20 km/s, under a rippled receiver passband and
    /// noise, frequency-switched against a line-free spectrum: found at the right velocity.
    #[test]
    fn finds_a_synthetic_line_in_noise() {
        let (n, rate) = (2048, 2.4e6);
        let centre = HI_REST_HZ + rate / 4.0;
        let (v0, sigma_hz) = (20_000.0, 20e3);
        let f0 = HI_REST_HZ * (1.0 - v0 / C);
        let mut rng = Lcg(7);
        let (mut on, mut off) = (Integration::default(), Integration::default());
        for _ in 0..2000 {
            let mut frame = |line: bool| -> Vec<f32> {
                (0..n)
                    .map(|i| {
                        let band = 1.0 + 0.3 * (i as f64 / 60.0).sin();
                        let x = (bin_hz(i, n, centre, rate) - f0) / sigma_hz;
                        let sky = if line { 1.0 + 0.1 * (-0.5 * x * x).exp() } else { 1.0 };
                        let noise = -rng.next().ln(); // exponential: the power of Gaussian noise
                        (10.0 * (band * sky * noise).log10()) as f32
                    })
                    .collect()
            };
            on.add_db(&frame(true));
            off.add_db(&frame(false));
        }
        let rel = relative(&on.mean(), &off.mean());
        let (v, h) = peak_velocity(&rel, centre, rate, HI_REST_HZ, 16).unwrap();
        assert!((v - v0).abs() < 1_500.0, "line at {v} m/s");
        assert!((h - 0.1).abs() < 0.03, "height {h}");
    }

    #[test]
    fn zenith_and_north_horizon_to_radec() {
        let (lat, lst) = (40f64.to_radians(), 1.0);
        let (ra, dec) = azel_to_radec(0.3, TAU / 4.0, lat, lst);
        assert!((ra - lst).abs() < 1e-9 && (dec - lat).abs() < 1e-9, "{ra} {dec}");
        // Due north on the horizon: the declination 90° − latitude, 12 h of hour angle.
        let (ra, dec) = azel_to_radec(0.0, 0.0, lat, lst);
        assert!((dec - 50f64.to_radians()).abs() < 1e-9);
        assert!(((lst - ra).rem_euclid(TAU) - TAU / 2.0).abs() < 1e-9);
    }

    #[test]
    fn earth_spin_toward_the_east() {
        // On the equator an antenna aimed east at the horizon moves towards its source at 465 m/s.
        let lst = 2.0;
        let (ra, dec) = azel_to_radec(TAU / 4.0, 0.0, 0.0, lst);
        let v = dot(rotation_velocity(0.0, lst), unit(ra, dec));
        assert!((v - 465.1).abs() < 0.1, "{v}");
    }

    #[test]
    fn earth_orbit_at_the_march_equinox() {
        // Around the March equinox the Sun is at ecliptic longitude 0 and the Earth heads for
        // ecliptic longitude 270°: RA 18 h, Dec −23.44°, at about 30 km/s.
        let unix = 953_537_700.0;
        let v = orbit_velocity(unix);
        let speed = dot(v, v).sqrt();
        assert!((29_200.0..30_400.0).contains(&speed), "{speed}");
        let toward = dot(v, unit(270f64.to_radians(), (-23.4393f64).to_radians()));
        assert!(toward > 29_200.0, "{toward}");
        // Half a year later it heads the other way.
        let back = dot(orbit_velocity(unix + 182.6 * 86_400.0), unit(270f64.to_radians(), (-23.4393f64).to_radians()));
        assert!(back < -29_200.0, "{back}");
    }

    #[test]
    fn lsr_correction_is_bounded_and_odd() {
        let unix = 1.0e9;
        let (lat, lon) = (40.0, 0.0);
        let (ra, dec) = (1.2, 0.4);
        let a = lsr_correction_radec(unix, lat, lon, ra, dec);
        let b = lsr_correction_radec(unix, lat, lon, ra + TAU / 2.0, -dec);
        assert!((a + b).abs() < 1e-6, "{a} {b}");
        assert!(a.abs() < 20_000.0 + 30_300.0 + 466.0);
        // Towards the solar apex the Sun's own motion adds its full 20 km/s.
        assert!((dot(solar_motion(), unit(270.9595f64.to_radians(), 30.0047f64.to_radians())) - 20_000.0).abs() < 1e-6);
    }
}
