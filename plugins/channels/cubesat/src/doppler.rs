//! Doppler correction inside the channel: the satellite's position from its TLE (SGP4, `sdr-sat`),
//! its range rate seen from the observer, and the IQ mixed by the opposite shift, so the decoders
//! see the satellite on its nominal downlink without the radio being retuned.

use num_complex::{Complex32, Complex64};
use sdr_sat::{Geo, Satellite};
use serde_json::Value;

/// How often the shift is recomputed (it changes by at most a few hundred Hz per second).
const UPDATE_S: f64 = 0.1;

pub struct Doppler {
    sat: Satellite,
    observer: Geo,
    /// The nominal downlink, at the channel's centre.
    hz: f64,
    rate: f64,
    /// Unix time of the channel's first sample.
    t0: f64,
    next: f64,
    phasor: Complex64,
    step: Complex64,
}

impl Doppler {
    /// From the `doppler` settings object (`tle`, `lat`, `lon`, `alt_m`, `hz`); `t0` is the Unix
    /// time of the channel's first sample.
    pub fn from_settings(d: &Value, rate: f64, t0: f64) -> Result<Self, String> {
        let num = |k: &str| d[k].as_f64().ok_or_else(|| format!("doppler.{k} missing"));
        let line = |i: usize| d["tle"][i].as_str().ok_or_else(|| "doppler.tle needs two lines".to_string());
        let sat = Satellite::from_tle(None, line(0)?, line(1)?)?;
        let observer = Geo { lat: num("lat")?, lon: num("lon")?, alt_km: d["alt_m"].as_f64().unwrap_or(0.0) / 1000.0 };
        Ok(Self { sat, observer, hz: num("hz")?, rate, t0, next: f64::MIN, phasor: Complex64::new(1.0, 0.0), step: Complex64::new(1.0, 0.0) })
    }

    /// The shift heard at Unix time `unix` (positive while the satellite comes closer).
    pub fn offset_at(&self, unix: f64) -> Option<f64> {
        Some(self.sat.look(self.observer, unix)?.doppler(self.hz) - self.hz)
    }

    /// Mixes `iq`, whose first sample is `t` seconds after the channel's first, down by the shift.
    pub fn correct(&mut self, t: f64, iq: &mut [Complex32]) {
        if t >= self.next {
            self.next = t + UPDATE_S;
            let off = self.offset_at(self.t0 + t).unwrap_or(0.0);
            self.step = Complex64::from_polar(1.0, -std::f64::consts::TAU * off / self.rate);
        }
        for x in iq {
            *x *= Complex32::new(self.phasor.re as f32, self.phasor.im as f32);
            self.phasor *= self.step;
        }
        self.phasor /= self.phasor.norm();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) const ISS: [&str; 2] = [
        "1 25544U 98067A   08264.51782528 -.00002182  00000-0 -11606-4 0  2927",
        "2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.72125391563537",
    ];

    #[test]
    fn shift_follows_the_pass_and_bad_settings_are_refused() {
        let d = json!({ "tle": ISS, "lat": 55.68, "lon": 12.57, "alt_m": 10.0, "hz": 437e6 });
        let dop = Doppler::from_settings(&d, 48_000.0, 0.0).unwrap();
        let sat = &dop.sat;
        let pass = sat.passes(dop.observer, sat.epoch_unix(), 24.0).into_iter().find(|p| p.max_elevation > 20.0).unwrap();
        let (rise, set) = (dop.offset_at(pass.rise + 20.0).unwrap(), dop.offset_at(pass.set - 20.0).unwrap());
        assert!(rise > 5_000.0 && set < -5_000.0, "{rise} {set}");
        // A tone at the shift is mixed to 0 Hz.
        let mut dop = Doppler::from_settings(&d, 48_000.0, pass.rise + 20.0).unwrap();
        let mut iq: Vec<Complex32> = (0..4800).map(|i| sdr_dsp::cis(std::f64::consts::TAU * rise * i as f64 / 48_000.0)).collect();
        dop.correct(0.0, &mut iq);
        let drift = (iq[4799] * iq[0].conj()).arg().abs();
        assert!(drift < 0.2, "{drift}");
        assert!(Doppler::from_settings(&json!({ "tle": ["1 x", "2 y"], "lat": 0.0, "lon": 0.0, "hz": 1.0 }), 48_000.0, 0.0).is_err());
        assert!(Doppler::from_settings(&json!({ "tle": ISS, "lon": 0.0, "hz": 1.0 }), 48_000.0, 0.0).is_err());
    }
}
