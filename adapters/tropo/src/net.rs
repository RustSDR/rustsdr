//! Getting the pressure-level forecast from Open-Meteo, only when [`download`] is called. Only the
//! station's latitude and longitude are sent; nothing is cached on disk.

use std::io::Read;

/// A forecast response is a few tens of kB; anything far larger is refused.
const BODY_MAX: u64 = 8 << 20;

/// Downloads the next `days` (1..=7) of ducting forecast for the station at (`lat`, `lon`).
/// Blocking: run it on its own thread. Returns one entry per hour.
pub fn download(lat: f64, lon: f64, days: u8) -> Result<Vec<crate::HourForecast>, String> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(format!("odd station position {lat}, {lon}"));
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent("RustSDR")
        .connect_timeout(std::time::Duration::from_secs(30))
        // Blocking clients apply this to each wait (headers, every read), not the whole download.
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(crate::url(lat, lon, days))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("tropo forecast: {e}"))?;
    if resp.content_length().is_some_and(|n| n > BODY_MAX) {
        return Err("tropo forecast: response larger than a forecast should be".into());
    }
    let mut body = String::new();
    resp.take(BODY_MAX)
        .read_to_string(&mut body)
        .map_err(|e| format!("tropo forecast: {e}"))?;
    crate::parse_forecast(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_is_checked() {
        // The bad position is caught before any network call.
        assert!(download(100.0, 0.0, 1).is_err());
        assert!(download(0.0, 200.0, 1).is_err());
    }
}
