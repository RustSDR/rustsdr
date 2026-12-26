//! RS41 humidity and RS41-SGP pressure from the measurement block and the calibration table,
//! ported from xng's `ptu.rs` and the offsets in its `calib.rs` (MIT OR Apache-2.0, see
//! THIRD_PARTY.md), which follow ra-firmware's `rs41metrology.c` (BSD-3-Clause).
//!
//! Measurement channels are triples (sensor, low reference, high reference) of u24: temperature at
//! 0x00, humidity at 0x09, the humidity element's temperature at 0x12, pressure at 0x1B; the pressure
//! module's temperature is an i16 (centi-°C) at 0x26.

use crate::Cal;

const OFF_REF_RESISTOR: usize = 0x03D; // 2 × f32, Ω
const OFF_REF_CAP: usize = 0x045; // 2 × f32, pF
const OFF_CALIB_U: usize = 0x075; // 2 × f32
const OFF_MATRIX_U: usize = 0x07D; // 7 × 6 f32
const OFF_TAYLOR_TU: usize = 0x125; // 3 × f32
const OFF_CAL_TU: usize = 0x131; // scale, then a 6-term correction polynomial
const OFF_MATRIX_P: usize = 0x25E; // 18 × f32
const OFF_VECTOR_BP: usize = 0x2A6; // 3 × f32
const OFF_MATRIX_BT: usize = 0x2BA; // 12 × f32

/// `N` finite little-endian f32 at `off`, once their fragments are in.
fn f32s<const N: usize>(cal: &Cal, off: usize) -> Option<[f32; N]> {
    let b = cal.bytes(off, 4 * N)?;
    let mut out = [0f32; N];
    for (v, c) in out.iter_mut().zip(b.as_chunks::<4>().0) {
        *v = f32::from_le_bytes(*c);
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Where a channel's sensor sits between its two references (0 = low, 1 = high).
fn ratio(m: &[u8], off: usize) -> Option<f64> {
    let u = |k: usize| crate::le(m, off + 3 * k, 3).map(|v| v as f64);
    let (s, lo, hi) = (u(0)?, u(1)?, u(2)?);
    (hi != lo).then(|| (s - lo) / (hi - lo))
}

fn poly(c: &[f32], x: f64) -> f64 {
    c.iter().rev().fold(0.0, |acc, &k| acc * x + k as f64)
}

/// The humidity element's own temperature, uncorrected, °C, and its correction polynomial.
fn element_temperature(m: &[u8], cal: &Cal) -> Option<(f64, [f32; 7])> {
    let r = ratio(m, 0x12)?;
    let [r0, r1]: [f32; 2] = f32s(cal, OFF_REF_RESISTOR)?;
    let taylor: [f32; 3] = f32s(cal, OFF_TAYLOR_TU)?;
    let c: [f32; 7] = f32s(cal, OFF_CAL_TU)?;
    let ohm = r0 as f64 + (r1 as f64 - r0 as f64) * r;
    let t = poly(&taylor, ohm * c[0] as f64);
    (r1 != r0 && (-120.0..=90.0).contains(&t)).then_some((t, c))
}

/// Saturation vapour pressure over water, hPa (Hyland and Wexler, with the temperature
/// pre-correction the RS41 conversion uses).
fn saturation(t_c: f64) -> f64 {
    let t = t_c + 273.15;
    let t = -0.493_135_8 + (1.0 + 4.609_429_6e-3) * t - 1.374_645_4e-5 * t * t + 1.274_321_4e-8 * t * t * t;
    let ln_p = -5800.2206 / t + 1.391_499_3 + 6.545_967_3 * t.ln() - 4.864_023_9e-2 * t + 4.176_476_8e-5 * t * t - 1.445_209_3e-8 * t * t * t;
    ln_p.exp() / 100.0
}

/// Relative humidity over water at the air temperature `t_air`, %, with the capacitance corrected
/// for `pressure` (hPa; 30 hPa assumed when unknown, the correction is small).
pub(crate) fn humidity(m: &[u8], cal: &Cal, t_air: f64, pressure: Option<f64>) -> Option<f64> {
    let (t_el, c_tu) = element_temperature(m, cal)?;
    let r = ratio(m, 0x09)?;
    let [c0, c1]: [f32; 2] = f32s(cal, OFF_REF_CAP)?;
    let calib: [f32; 2] = f32s(cal, OFF_CALIB_U)?;
    let flat: [f32; 42] = f32s(cal, OFF_MATRIX_U)?;
    let bp: [f32; 3] = f32s(cal, OFF_VECTOR_BP)?;
    let bt: [f32; 12] = f32s(cal, OFF_MATRIX_BT)?;
    if calib[0] == 0.0 {
        return None;
    }
    let tp = (t_el + poly(&c_tu[1..], t_el) - 20.0) / 180.0;
    let cap = c0 as f64 + (c1 as f64 - c0 as f64) * r;
    let mut cp = (cap / calib[0] as f64 - 1.0) * calib[1] as f64;
    let p = pressure.filter(|p| *p > 0.0).unwrap_or(30.0) / 1000.0;
    let (mut sum, mut pow) = (0.0, 1.0);
    for i in 0..3 {
        let x = bp[i] as f64;
        sum += poly(&bt[4 * i..4 * i + 4], tp) * (x * p / (1.0 + x * p) - x * pow / (1.0 + x));
        pow *= cp;
    }
    cp -= sum;
    let (mut rh, mut pow) = (0.0, 1.0);
    for row in flat.as_chunks::<6>().0 {
        rh += pow * poly(row, tp);
        pow *= cp;
    }
    // The element runs a little warmer than the air: move the humidity to the air temperature.
    let rh = rh * saturation(t_el) / saturation(t_air);
    rh.is_finite().then(|| rh.clamp(0.0, 100.0))
}

/// Pressure from the RS41-SGP sensor, hPa (call only for a subtype with one).
pub(crate) fn pressure(m: &[u8], cal: &Cal) -> Option<f64> {
    let r = ratio(m, 0x1B).filter(|&r| r != 0.0 && crate::le(m, 0x1B, 3) != Some(0))?;
    let c: [f32; 18] = f32s(cal, OFF_MATRIX_P)?;
    let t = crate::le(m, 0x26, 2)? as u16 as i16 as f64 / 100.0;
    let w = [
        poly(&[c[0], c[7], c[11], c[15]], t),
        poly(&[c[1], c[8], c[12], c[16]], t),
        poly(&[c[2], c[9], c[13], c[17]], t),
        poly(&[c[3], c[10], c[14]], t),
        c[4] as f64,
        c[5] as f64,
    ];
    let x = c[6] as f64 / r;
    let p = w.iter().rev().fold(0.0, |acc, &k| acc * x + k);
    (p.is_finite() && (0.001..=1200.0).contains(&p)).then_some(p)
}

/// Pressure at a geometric altitude in the ICAO standard atmosphere, hPa: the humidity correction's
/// pressure on sondes without a sensor.
pub(crate) fn standard_pressure(alt_m: f64) -> Option<f64> {
    if !(-500.0..=80_000.0).contains(&alt_m) {
        return None;
    }
    const R_EARTH: f64 = 6_356_766.0;
    const G0: f64 = 9.806_65;
    const R: f64 = 287.052_87;
    // (base geopotential m, base temperature K, lapse K/m, base pressure Pa)
    const LAYERS: [(f64, f64, f64, f64); 7] = [
        (0.0, 288.15, -0.0065, 101_325.0),
        (11_000.0, 216.65, 0.0, 22_632.06),
        (20_000.0, 216.65, 0.001, 5_474.889),
        (32_000.0, 228.65, 0.0028, 868.0187),
        (47_000.0, 270.65, 0.0, 110.9063),
        (51_000.0, 270.65, -0.0028, 66.938_87),
        (71_000.0, 214.65, -0.002, 3.956_42),
    ];
    let h = R_EARTH * alt_m / (R_EARTH + alt_m);
    let &(hb, tb, lapse, pb) = LAYERS.iter().rev().find(|l| h >= l.0).unwrap_or(&LAYERS[0]);
    let p = if lapse == 0.0 { pb * (-G0 * (h - hb) / (R * tb)).exp() } else { pb * (tb / (tb + lapse * (h - hb))).powf(G0 / (R * lapse)) };
    Some(p / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_atmosphere_and_saturation_reference_points() {
        for (alt, p, eps) in [(0.0, 1013.25, 0.01), (5_000.0, 540.48, 0.1), (11_000.0, 227.0, 0.2), (20_000.0, 55.29, 0.1), (30_000.0, 11.97, 0.05)] {
            assert!((standard_pressure(alt).unwrap() - p).abs() <= eps, "{alt} m");
        }
        assert!(standard_pressure(90_000.0).is_none());
        for (t, e, eps) in [(0.0, 6.11, 0.02), (20.0, 23.39, 0.1), (-40.0, 0.189, 0.005)] {
            assert!((saturation(t) - e).abs() <= eps, "{t} °C");
        }
    }

    /// A table whose humidity reduces to `rh = 50 + 100·cp` (matrix row 0 = 50, row 1 = 100, no
    /// pressure correction), with the element at 20 °C like the air, and an SGP pressure polynomial
    /// that is a constant 850 hPa plus 100·x.
    #[test]
    fn humidity_and_pressure_from_a_known_table() {
        let mut cal = Cal::default();
        let mut data = [0u8; 816];
        let mut put = |off: usize, v: &[f32]| {
            for (k, x) in v.iter().enumerate() {
                data[off + 4 * k..][..4].copy_from_slice(&x.to_le_bytes());
            }
        };
        put(OFF_REF_RESISTOR, &[1000.0, 2000.0]);
        put(OFF_TAYLOR_TU, &[20.0, 0.0, 0.0]); // element temperature 20 °C whatever the resistance
        put(OFF_CAL_TU, &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        put(OFF_REF_CAP, &[40.0, 60.0]);
        put(OFF_CALIB_U, &[50.0, 1.0]); // cp = cap / 50 - 1
        let mut m = [0f32; 42];
        (m[0], m[6]) = (50.0, 100.0);
        put(OFF_MATRIX_U, &m);
        put(OFF_VECTOR_BP, &[0.0, 0.0, 0.0]);
        put(OFF_MATRIX_BT, &[0.0; 12]);
        let mut pm = [0f32; 18];
        (pm[0], pm[1], pm[6]) = (850.0, 100.0, 1.0);
        put(OFF_MATRIX_P, &pm);
        let crc = crate::crc16(&data[2..crate::CAL_CRC_END]);
        data[..2].copy_from_slice(&crc.to_le_bytes());
        for i in 0..51 {
            cal.add(i, &data[16 * i..][..16]);
        }
        // Humidity at 0.75 of its references: 55 pF, cp 0.1, 60 %. Pressure at ratio 0.5.
        let mut meas = [0u8; 0x28];
        let mut tri = |off: usize, s: u32, lo: u32, hi: u32| {
            for (k, v) in [s, lo, hi].into_iter().enumerate() {
                meas[off + 3 * k..][..3].copy_from_slice(&v.to_le_bytes()[..3]);
            }
        };
        tri(0x09, 750, 0, 1000); // 40 + 20·0.75 = 55 pF
        tri(0x12, 500, 0, 1000);
        tri(0x1B, 500, 0, 1000);
        let rh = humidity(&meas, &cal, 20.0, None).unwrap();
        assert!((rh - 60.0).abs() < 1e-3, "{rh}");
        // Colder air holds less water: the same vapour is a higher relative humidity.
        assert!(humidity(&meas, &cal, 15.0, None).unwrap() > rh);
        // x = 1 / 0.5 = 2: 850 + 100·2.
        assert!((pressure(&meas, &cal).unwrap() - 1050.0).abs() < 1e-3);
        // No humidity reading without the table.
        assert!(humidity(&meas, &Cal::default(), 20.0, None).is_none());
    }
}
