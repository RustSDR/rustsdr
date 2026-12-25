//! The user's own list of access points and where they are, solved here with no network: the
//! weighted centroid of the known networks heard, stronger ones counting more.

use super::{Fix, WifiObs, mac};
use std::collections::HashMap;

/// Known access points by address.
pub type Known = HashMap<[u8; 6], (f64, f64)>;

/// Reads `bssid,lat,lon` lines; blank lines, `#` comments and a header line are skipped.
pub fn parse_csv(text: &str) -> Result<Known, String> {
    let mut out = Known::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let parsed = match f.as_slice() {
            [b, lat, lon, ..] => mac(b).zip(lat.parse::<f64>().ok()).zip(lon.parse::<f64>().ok()),
            _ => None,
        };
        match parsed {
            Some(((b, lat), lon)) if lat.abs() <= 90.0 && lon.abs() <= 180.0 => {
                out.insert(b, (lat, lon));
            }
            _ if i == 0 => {} // a header
            _ => return Err(format!("line {}: expected bssid,lat,lon", i + 1)),
        }
    }
    if out.is_empty() {
        return Err("no access points in the list (expected bssid,lat,lon lines)".into());
    }
    Ok(out)
}

/// shortcut: a single access point's reach stands in for the error when the spread is smaller; a fitted path-loss model would do better.
const REACH_M: f64 = 50.0;

/// The weighted centroid of the known networks heard (weight: signal amplitude, 10^(dBm/20)),
/// with the weighted spread around it as the accuracy. `None` when none of them is known.
pub fn centroid(wifi: &[WifiObs], known: &Known) -> Option<Fix> {
    let hits: Vec<(f64, f64, f64)> = wifi
        .iter()
        .filter_map(|o| {
            let (lat, lon) = known.get(&mac(&o.bssid)?)?;
            Some((*lat, *lon, 10f64.powf(o.rssi_dbm as f64 / 20.0)))
        })
        .collect();
    let sum: f64 = hits.iter().map(|h| h.2).sum();
    if hits.is_empty() || sum <= 0.0 {
        return None;
    }
    let lat = hits.iter().map(|h| h.0 * h.2).sum::<f64>() / sum;
    let lon = hits.iter().map(|h| h.1 * h.2).sum::<f64>() / sum;
    // Local flat-earth metres: fine over a building or a street.
    let kx = 111_320.0 * lat.to_radians().cos();
    let var = hits.iter().map(|h| (((h.0 - lat) * 110_540.0).powi(2) + ((h.1 - lon) * kx).powi(2)) * h.2).sum::<f64>() / sum;
    Some(Fix { lat, lon, accuracy_m: var.sqrt().max(REACH_M) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(bssid: &str, rssi: i32) -> WifiObs {
        WifiObs { bssid: bssid.into(), ssid: None, rssi_dbm: rssi, freq_mhz: 0, age_ms: 0 }
    }

    #[test]
    fn centroid_leans_to_the_stronger() {
        let k = parse_csv("bssid,lat,lon\n00:11:22:33:44:55, 55.0, 12.0\n# note\n\n00-11-22-33-44-66,55.001,12.0\n").unwrap();
        assert_eq!(k.len(), 2);
        let f = centroid(&[obs("00:11:22:33:44:55", -40), obs("00:11:22:33:44:66", -60), obs("00:11:22:33:44:77", -30)], &k).unwrap();
        // Amplitudes 10:1, so 1/11 of the way north.
        assert!((f.lat - (55.0 + 0.001 / 11.0)).abs() < 1e-9, "{f:?}");
        assert!((f.lon - 12.0).abs() < 1e-12);
        assert_eq!(f.accuracy_m, REACH_M);
        assert!(centroid(&[obs("00:11:22:33:44:77", -30)], &k).is_none());
    }

    #[test]
    fn bad_lists_are_refused() {
        assert!(parse_csv("bssid,lat,lon\n00:11:22:33:44:55,95,12\n").unwrap_err().contains("line 2"));
        assert!(parse_csv("00:11:22:33:44:55,55\n00:11:22:33:44:66,x,1\n").unwrap_err().contains("line 2"));
        assert!(parse_csv("bssid,lat,lon\n").is_err());
    }
}
