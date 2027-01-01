//! Tropospheric-ducting forecast for VHF/UHF. Nothing is shipped with RustSDR: [`download`]
//! fetches Open-Meteo's pressure-level weather for the receiver's location when the user asks, and
//! the rest works offline. Only the ground station's latitude and longitude are sent.
//!
//! From each level's pressure, temperature and humidity it computes the radio refractivity N
//! (ITU-R P.453) and, across the lowest 2 km, the steepest vertical gradient dN/dh. A strong
//! negative gradient bends VHF/UHF signals back toward the ground: about −40 N/km is normal,
//! −79 bends strongly (super-refraction), −157 or steeper traps them in a duct. [`forecast_hour`]
//! turns one hour's levels into a [`HourForecast`]; [`parse_forecast`] does a whole response.

#[cfg(not(target_arch = "wasm32"))]
mod net;
#[cfg(not(target_arch = "wasm32"))]
pub use net::download;

/// Credit to show wherever the forecast is used.
pub const CREDIT: &str = "Weather: Open-Meteo (open-meteo.com), CC BY 4.0.";

/// Pressure levels requested, in hPa, from the ground up. Only the low troposphere matters for
/// ducting, so the thin upper air is left out to keep the request small.
pub const LEVELS_HPA: &[u16] = &[1000, 975, 950, 925, 900, 850, 800, 700];

/// Gradient thresholds in N-units per km (dN/dh), after ITU-R P.453 / P.834.
pub const NORMAL: f64 = -40.0;
/// At or below this the ray bends strongly toward the ground (super-refraction).
pub const SUPER_REFRACTION: f64 = -79.0;
/// At or below this the ray is trapped in a surface or elevated duct.
pub const DUCTING: f64 = -157.0;

/// Radio refractivity N for one level. `pressure_hpa` is the total pressure (hPa), `temp_c` the
/// temperature (°C), `rh_pct` the relative humidity (%). ITU-R P.453: N = 77.6/T·(P + 4810·e/T),
/// with T in kelvin and the water-vapour pressure e from the saturation pressure over water.
pub fn refractivity(pressure_hpa: f64, temp_c: f64, rh_pct: f64) -> f64 {
    let t_k = temp_c + 273.15;
    // ITU-R P.453 saturation vapour pressure over water (hPa); the enhancement factor (~0.5 %)
    // is dropped. shortcut: no enhancement factor; add it if sub-percent N accuracy is ever needed.
    let e_s = 6.1121 * ((18.678 - temp_c / 234.5) * temp_c / (temp_c + 257.14)).exp();
    let e = (rh_pct / 100.0).clamp(0.0, 1.0) * e_s;
    77.6 / t_k * (pressure_hpa + 4810.0 * e / t_k)
}

/// One pressure level above the station.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub pressure_hpa: f64,
    /// Geopotential height above mean sea level, in metres.
    pub height_m: f64,
    pub temp_c: f64,
    pub rh_pct: f64,
}

impl Level {
    pub fn refractivity(&self) -> f64 {
        refractivity(self.pressure_hpa, self.temp_c, self.rh_pct)
    }
}

/// The steepest refractivity layer found in a profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    /// Height of the layer's base above the lowest level, in metres.
    pub base_m: f64,
    /// dN/dh across the layer, in N-units per km (negative = refractivity falling with height).
    pub gradient: f64,
}

/// How likely tropospheric ducting is from a gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ducting {
    No,
    Possible,
    Likely,
}

impl Ducting {
    /// Classify a dN/dh gradient (N-units per km).
    pub fn from_gradient(gradient: f64) -> Ducting {
        if gradient <= DUCTING {
            Ducting::Likely
        } else if gradient <= SUPER_REFRACTION {
            Ducting::Possible
        } else {
            Ducting::No
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Ducting::No => "normal",
            Ducting::Possible => "bends strongly",
            Ducting::Likely => "ducting",
        }
    }
}

/// The steepest (most negative) dN/dh layer whose base is within the lowest 2 km of the profile.
/// `levels` need not be sorted; levels with a non-finite value are ignored. `None` when fewer than
/// two usable levels fall in that band.
pub fn steepest_duct(levels: &[Level]) -> Option<Layer> {
    let mut usable: Vec<Level> = levels
        .iter()
        .copied()
        .filter(|l| l.height_m.is_finite() && l.temp_c.is_finite() && l.rh_pct.is_finite())
        .collect();
    usable.sort_by(|a, b| a.height_m.total_cmp(&b.height_m));
    let ground = usable.first()?.height_m;
    let mut steepest: Option<Layer> = None;
    for pair in usable.windows(2) {
        let (lo, hi) = (pair[0], pair[1]);
        let dh_m = hi.height_m - lo.height_m;
        // Skip a zero (or inverted) step, and anything whose base is above 2 km.
        if dh_m <= 0.0 || lo.height_m - ground > 2_000.0 {
            continue;
        }
        let gradient = (hi.refractivity() - lo.refractivity()) / (dh_m / 1_000.0);
        if steepest.is_none_or(|s| gradient < s.gradient) {
            steepest = Some(Layer { base_m: lo.height_m - ground, gradient });
        }
    }
    steepest
}

/// A ducting forecast for one hour.
#[derive(Clone, Debug, PartialEq)]
pub struct HourForecast {
    /// The Open-Meteo timestamp (ISO 8601 local time, to the minute).
    pub time: String,
    pub ducting: Ducting,
    /// The steepest layer in the lowest 2 km, if any level data was usable.
    pub layer: Option<Layer>,
}

/// One hour's levels into a forecast. With no usable layer the verdict is [`Ducting::No`].
pub fn forecast_hour(time: &str, levels: &[Level]) -> HourForecast {
    let layer = steepest_duct(levels);
    HourForecast {
        time: time.to_string(),
        ducting: layer.map_or(Ducting::No, |l| Ducting::from_gradient(l.gradient)),
        layer,
    }
}

/// The Open-Meteo forecast URL for one station. `days` is clamped to 1..=7.
pub fn url(lat: f64, lon: f64, days: u8) -> String {
    let vars: Vec<String> = LEVELS_HPA
        .iter()
        .flat_map(|p| {
            [
                format!("temperature_{p}hPa"),
                format!("relative_humidity_{p}hPa"),
                format!("geopotential_height_{p}hPa"),
            ]
        })
        .collect();
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}\
         &hourly={}&forecast_days={}",
        vars.join(","),
        days.clamp(1, 7),
    )
}

/// Parse an Open-Meteo forecast response into a per-hour ducting forecast. The response's `hourly`
/// object holds a `time` array and, per level, `temperature_<p>hPa`, `relative_humidity_<p>hPa`
/// and `geopotential_height_<p>hPa` arrays (pressure in hPa, temperature °C, humidity %, height m).
/// A level missing or null for an hour is skipped for that hour; everything read is untrusted.
pub fn parse_forecast(json: &str) -> Result<Vec<HourForecast>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let hourly = v.get("hourly").ok_or("no hourly data in response")?;
    let times = hourly
        .get("time")
        .and_then(|t| t.as_array())
        .ok_or("no hourly time array")?;
    let num = |name: &str, i: usize| -> Option<f64> {
        hourly.get(name)?.as_array()?.get(i)?.as_f64()
    };
    Ok(times
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let levels: Vec<Level> = LEVELS_HPA
                .iter()
                .filter_map(|p| {
                    Some(Level {
                        pressure_hpa: f64::from(*p),
                        temp_c: num(&format!("temperature_{p}hPa"), i)?,
                        rh_pct: num(&format!("relative_humidity_{p}hPa"), i)?,
                        height_m: num(&format!("geopotential_height_{p}hPa"), i)?,
                    })
                })
                .collect();
            forecast_hour(t.as_str().unwrap_or_default(), &levels)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refractivity_is_sane() {
        // A moist surface at 15 °C, 1013 hPa sits near the textbook sea-level value (~315 N).
        let n = refractivity(1013.0, 15.0, 60.0);
        assert!((300.0..330.0).contains(&n), "{n}");
    }

    #[test]
    fn strong_inversion_ducts() {
        // Warm, dry air (25 °C, 20 %) over a cool, moist surface (20 °C, 90 %): N drops sharply,
        // so the gradient is far below −157 N/km and ducting is likely.
        let levels = [
            Level { pressure_hpa: 1000.0, height_m: 100.0, temp_c: 20.0, rh_pct: 90.0 },
            Level { pressure_hpa: 975.0, height_m: 320.0, temp_c: 25.0, rh_pct: 20.0 },
        ];
        let layer = steepest_duct(&levels).expect("a layer");
        assert!(layer.gradient < DUCTING, "gradient {}", layer.gradient);
        assert_eq!(layer.base_m, 0.0);
        assert_eq!(Ducting::from_gradient(layer.gradient), Ducting::Likely);
    }

    #[test]
    fn standard_profile_does_not_duct() {
        // A well-mixed, slowly drying column: the gradient stays near the −40 N/km standard.
        let levels = [
            Level { pressure_hpa: 1000.0, height_m: 110.0, temp_c: 15.0, rh_pct: 60.0 },
            Level { pressure_hpa: 925.0, height_m: 870.0, temp_c: 10.0, rh_pct: 55.0 },
            Level { pressure_hpa: 850.0, height_m: 1_600.0, temp_c: 5.0, rh_pct: 50.0 },
        ];
        let layer = steepest_duct(&levels).expect("a layer");
        assert!(layer.gradient > SUPER_REFRACTION, "gradient {}", layer.gradient);
        assert_eq!(Ducting::from_gradient(layer.gradient), Ducting::No);
    }

    #[test]
    fn above_two_km_is_ignored() {
        // A sharp inversion sitting above 2 km must not count as a low-level duct.
        let levels = [
            Level { pressure_hpa: 1000.0, height_m: 0.0, temp_c: 15.0, rh_pct: 60.0 },
            Level { pressure_hpa: 850.0, height_m: 2_500.0, temp_c: 20.0, rh_pct: 10.0 },
            Level { pressure_hpa: 800.0, height_m: 2_700.0, temp_c: 0.0, rh_pct: 90.0 },
        ];
        // Only the first step has its base below 2 km; the second (base 2500 m) is skipped.
        let layer = steepest_duct(&levels).expect("a layer");
        assert_eq!(layer.base_m, 0.0);
    }

    #[test]
    fn parse_forecast_reads_hours() {
        let json = r#"{"hourly":{
            "time":["2024-03-19T00:00","2024-03-19T01:00"],
            "temperature_1000hPa":[20.0,15.0],
            "relative_humidity_1000hPa":[90.0,60.0],
            "geopotential_height_1000hPa":[100.0,110.0],
            "temperature_975hPa":[25.0,13.0],
            "relative_humidity_975hPa":[20.0,55.0],
            "geopotential_height_975hPa":[320.0,320.0]
        }}"#;
        let hours = parse_forecast(json).unwrap();
        assert_eq!(hours.len(), 2);
        assert_eq!(hours[0].time, "2024-03-19T00:00");
        assert_eq!(hours[0].ducting, Ducting::Likely);
        assert_eq!(hours[1].ducting, Ducting::No);
    }

    #[test]
    fn url_names_the_levels() {
        let u = url(55.0, 12.5, 3);
        assert!(u.contains("temperature_1000hPa"));
        assert!(u.contains("geopotential_height_700hPa"));
        assert!(u.contains("forecast_days=3"));
    }
}
