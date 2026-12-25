//! Where this computer is, from the Wi-Fi networks and Bluetooth beacons it hears.
//!
//! - [`geolocate`]: asks BeaconDB (<https://beacondb.net>, an open location service with the
//!   Mozilla Location Service `geolocate` API). It sends each network's address (BSSID), signal
//!   strength, frequency and age, and Bluetooth beacon addresses with signal and age; never network
//!   names. Call it only on the user's explicit request, after telling them what goes to whom.
//!   [`request`] leaves out what such services must not get: SSIDs ending in `_nomap` or containing
//!   `_optout`, hidden networks, and locally administered (randomised) addresses. `considerIp` and
//!   the fallbacks are off, so an answer comes from the networks or not at all.
//! - [`known`]: the user's own list of access points (bssid, lat, lon), solved here by weighted
//!   centroid, with no network.
//!
//! Addresses passed in are used for the one request and not kept.

pub mod known;

use serde_json::{Value, json};

/// The geolocate endpoint (MLS/Ichnaea compatible).
pub const URL: &str = "https://api.beacondb.net/v1/geolocate";

/// A Wi-Fi network as scanned. The SSID is read only to leave out opted-out and hidden
/// networks; it is never sent.
#[derive(Clone, Debug)]
pub struct WifiObs {
    pub bssid: String,
    pub ssid: Option<String>,
    pub rssi_dbm: i32,
    /// Channel centre frequency, MHz (0 = unknown, then left out).
    pub freq_mhz: u32,
    /// Milliseconds since the network was heard.
    pub age_ms: u64,
}

/// A Bluetooth beacon as scanned (its address held only for the request).
#[derive(Clone, Debug)]
pub struct BleObs {
    pub addr: String,
    pub rssi_dbm: i32,
    pub age_ms: u64,
}

/// A position with the radius of its circle, metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f64,
}

/// What a lookup would send and what it leaves out, and why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub wifi: usize,
    pub ble: usize,
    /// SSID ends in `_nomap` or contains `_optout`.
    pub opted_out: usize,
    /// No network name broadcast.
    pub hidden: usize,
    /// Locally administered address (bit 1 of the first octet), as phones and hotspots randomise.
    pub randomised: usize,
    /// Not a MAC address.
    pub invalid: usize,
}

impl Counts {
    pub fn excluded(&self) -> usize {
        self.opted_out + self.hidden + self.randomised + self.invalid
    }
}

/// A MAC address in any of the usual spellings (`:`, `-` or none).
pub fn mac(s: &str) -> Option<[u8; 6]> {
    let hex: String = s.chars().filter(|c| !matches!(c, ':' | '-')).collect();
    if hex.len() != 12 || !hex.is_ascii() {
        return None;
    }
    let mut b = [0; 6];
    for (i, o) in b.iter_mut().enumerate() {
        *o = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(b)
}

fn mac_text(b: [u8; 6]) -> String {
    b.map(|o| format!("{o:02x}")).join(":")
}

/// The address to send, or why it is left out (the address rule shared by Wi-Fi and Bluetooth).
fn usable(addr: &str, c: &mut Counts) -> Option<[u8; 6]> {
    let Some(b) = mac(addr).filter(|b| *b != [0; 6]) else {
        c.invalid += 1;
        return None;
    };
    if b[0] & 0x02 != 0 {
        c.randomised += 1;
        return None;
    }
    Some(b)
}

/// The request body and what went into it.
pub fn request(wifi: &[WifiObs], ble: &[BleObs]) -> (Value, Counts) {
    let mut c = Counts::default();
    let aps: Vec<Value> = wifi
        .iter()
        .filter_map(|w| {
            let ssid = w.ssid.as_deref().unwrap_or("").trim_matches('\0');
            let lower = ssid.to_ascii_lowercase();
            if lower.ends_with("_nomap") || lower.contains("_optout") {
                c.opted_out += 1;
                return None;
            }
            if ssid.is_empty() {
                c.hidden += 1;
                return None;
            }
            let b = usable(&w.bssid, &mut c)?;
            c.wifi += 1;
            let mut ap = json!({ "macAddress": mac_text(b), "signalStrength": w.rssi_dbm, "age": w.age_ms });
            if w.freq_mhz > 0 {
                ap["frequency"] = json!(w.freq_mhz);
            }
            Some(ap)
        })
        .collect();
    let beacons: Vec<Value> = ble
        .iter()
        .filter_map(|o| {
            let b = usable(&o.addr, &mut c)?;
            c.ble += 1;
            Some(json!({ "macAddress": mac_text(b), "signalStrength": o.rssi_dbm, "age": o.age_ms }))
        })
        .collect();
    let mut body = json!({
        "considerIp": false,
        "fallbacks": { "ipf": false, "lacf": false },
        "wifiAccessPoints": aps,
    });
    if !beacons.is_empty() {
        body["bluetoothBeacons"] = json!(beacons);
    }
    (body, c)
}

/// The answer to a geolocate request, by HTTP status and body.
pub fn parse_response(status: u16, body: &str) -> Result<Fix, String> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    match status {
        200 => {
            // An answer from an IP or cell-area fallback says nothing about these networks.
            if let Some(f) = v["fallback"].as_str() {
                return Err(format!("BeaconDB answered from its {f} fallback, not from these networks"));
            }
            let (lat, lon, acc) = (v["location"]["lat"].as_f64(), v["location"]["lng"].as_f64(), v["accuracy"].as_f64());
            match (lat, lon, acc) {
                (Some(lat), Some(lon), Some(accuracy_m)) if lat.abs() <= 90.0 && lon.abs() <= 180.0 && accuracy_m >= 0.0 => Ok(Fix { lat, lon, accuracy_m }),
                _ => Err("BeaconDB's answer has no position".into()),
            }
        }
        404 => Err("BeaconDB does not know these networks".into()),
        429 => Err("BeaconDB is busy (too many requests); try again later".into()),
        s => Err(format!("BeaconDB answered HTTP {s}{}", v["error"]["message"].as_str().map(|m| format!(": {m}")).unwrap_or_default())),
    }
}

/// [`geolocate`] with the HTTP POST given: `post(body)` returns the status and the answer.
pub fn geolocate_via(wifi: &[WifiObs], ble: &[BleObs], post: impl FnOnce(&str) -> Result<(u16, String), String>) -> Result<Fix, String> {
    let (body, c) = request(wifi, ble);
    // The service's own privacy rule: no estimate from fewer than two networks or beacons.
    if c.wifi + c.ble < 2 {
        return Err(format!("BeaconDB needs at least two networks or beacons that may be sent; {} may ({} left out)", c.wifi + c.ble, c.excluded()));
    }
    let (status, answer) = post(&body.to_string())?;
    parse_response(status, &answer)
}

/// Asks BeaconDB where these networks are. Sends data to an outside service: only on the user's
/// request. Desktop only.
#[cfg(not(target_arch = "wasm32"))]
pub fn geolocate(wifi: &[WifiObs], ble: &[BleObs]) -> Result<Fix, String> {
    geolocate_via(wifi, ble, |body| {
        let client = reqwest::blocking::Client::builder()
            .user_agent("RustSDR")
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let r = client
            .post(URL)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .map_err(|e| format!("cannot reach BeaconDB: {e}"))?;
        let status = r.status().as_u16();
        Ok((status, r.text().unwrap_or_default()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(bssid: &str, ssid: Option<&str>, rssi: i32) -> WifiObs {
        WifiObs { bssid: bssid.into(), ssid: ssid.map(Into::into), rssi_dbm: rssi, freq_mhz: 2437, age_ms: 1500 }
    }

    #[test]
    fn sends_exactly_the_filtered_minimum() {
        let wifi = [
            w("00:11:22:33:44:55", Some("Home"), -50),
            w("00-11-22-33-44-66", Some("Cafe"), -70),
            w("00:11:22:33:44:77", Some("Neighbour_nomap"), -60),
            w("00:11:22:33:44:88", Some("Office_optout_x"), -60),
            w("00:11:22:33:44:99", None, -60),
            w("00:11:22:33:44:aa", Some(""), -60),
            w("02:11:22:33:44:bb", Some("Phone hotspot"), -40),
            w("not a mac", Some("Odd"), -40),
        ];
        let ble = [
            BleObs { addr: "AC:23:3F:00:00:01".into(), rssi_dbm: -80, age_ms: 0 },
            BleObs { addr: "7a:00:00:00:00:02".into(), rssi_dbm: -60, age_ms: 0 },
        ];
        let mut sent = None;
        let fix = geolocate_via(&wifi, &ble, |body| {
            sent = Some(body.to_string());
            Ok((200, r#"{"location":{"lat":55.68,"lng":12.57},"accuracy":42.5}"#.into()))
        })
        .unwrap();
        assert_eq!(fix, Fix { lat: 55.68, lon: 12.57, accuracy_m: 42.5 });
        let sent: Value = serde_json::from_str(&sent.unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({
                "considerIp": false,
                "fallbacks": { "ipf": false, "lacf": false },
                "wifiAccessPoints": [
                    { "macAddress": "00:11:22:33:44:55", "signalStrength": -50, "frequency": 2437, "age": 1500 },
                    { "macAddress": "00:11:22:33:44:66", "signalStrength": -70, "frequency": 2437, "age": 1500 },
                ],
                "bluetoothBeacons": [{ "macAddress": "ac:23:3f:00:00:01", "signalStrength": -80, "age": 0 }],
            })
        );
        let (_, c) = request(&wifi, &ble);
        assert_eq!(c, Counts { wifi: 2, ble: 1, opted_out: 2, hidden: 2, randomised: 2, invalid: 1 });
        assert!(!sent.to_string().contains("Home"));
    }

    #[test]
    fn errors_are_plain() {
        let two = [w("00:11:22:33:44:55", Some("a"), -50), w("00:11:22:33:44:66", Some("b"), -50)];
        let e = geolocate_via(&two, &[], |_| Ok((404, r#"{"error":{"code":404,"message":"Not found"}}"#.into()))).unwrap_err();
        assert_eq!(e, "BeaconDB does not know these networks");
        let e = geolocate_via(&two, &[], |_| Ok((200, r#"{"location":{"lat":1,"lng":2},"accuracy":5000,"fallback":"ipf"}"#.into()))).unwrap_err();
        assert!(e.contains("fallback"), "{e}");
        assert!(geolocate_via(&two, &[], |_| Ok((200, "<html>".into()))).is_err());
        assert!(geolocate_via(&two, &[], |_| Ok((500, String::new()))).unwrap_err().contains("500"));
        // One usable network: nothing is sent.
        let one = [w("00:11:22:33:44:55", Some("a"), -50), w("00:11:22:33:44:66", Some("b_nomap"), -50)];
        let e = geolocate_via(&one, &[], |_| panic!("must not send")).unwrap_err();
        assert!(e.contains("at least two"), "{e}");
    }
}
