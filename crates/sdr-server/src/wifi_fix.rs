//! `rustsdr position --wifi`: where this computer is from the Wi-Fi networks around it, from the
//! user's own list of access points (offline) or, only with `--beacondb`, by asking BeaconDB.

use sdr_beacondb::WifiObs;
use sdr_position::Fix;
use std::path::Path;
use std::time::Instant;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn scan() -> Result<Vec<sdr_wifi::ScannedNetwork>, String> {
    #[cfg(target_os = "macos")]
    if sdr_wifi::location_status() == sdr_wifi::Location::NotDetermined {
        sdr_wifi::request_location();
    }
    sdr_wifi::scan()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn scan() -> Result<Vec<sdr_wifi::ScannedNetwork>, String> {
    Err("a Wi-Fi scan is available on macOS and Linux only".into())
}

fn circle(f: sdr_beacondb::Fix) -> Fix {
    Fix::circle(f.lat, f.lon, f.accuracy_m)
}

/// Scans, then solves from `list` and/or asks BeaconDB; both fixes are combined. Returns the fix
/// and how many networks went into it.
pub fn fix(list: Option<&Path>, beacondb: bool) -> Result<Option<(Fix, usize)>, String> {
    if list.is_none() && !beacondb {
        return Err("--wifi needs --wifi-list <file.csv> (your own access points, nothing is sent) or --beacondb (asks BeaconDB)".into());
    }
    let nets = scan()?;
    let scanned = Instant::now();
    let wifi: Vec<WifiObs> = nets
        .iter()
        .filter_map(|n| {
            Some(WifiObs {
                bssid: n.bssid.clone()?,
                ssid: n.ssid.clone(),
                rssi_dbm: n.rssi_dbm as i32,
                freq_mhz: sdr_wifi::freq_of(n.band, n.channel),
                age_ms: 0,
            })
        })
        .collect();
    if wifi.is_empty() {
        let hint = if cfg!(target_os = "macos") && !nets.is_empty() {
            " (macOS gives network addresses only with Location access: allow it in System Settings, Privacy & Security, Location Services)"
        } else {
            ""
        };
        return Err(format!("{} Wi-Fi networks heard, none with an address{hint}", nets.len()));
    }
    let (_, c) = sdr_beacondb::request(&wifi, &[]);
    eprintln!(
        "{} Wi-Fi networks heard: {} may be sent to BeaconDB, {} never are ({} _nomap/_optout, {} hidden, {} randomised address, {} no valid address)",
        nets.len(), c.wifi, c.excluded(), c.opted_out, c.hidden, c.randomised, c.invalid
    );
    let mut fixes = Vec::new();
    if let Some(path) = list {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let known = sdr_beacondb::known::parse_csv(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        match sdr_beacondb::known::centroid(&wifi, &known) {
            Some(f) => {
                eprintln!("Your access point list: {:.5}, {:.5} within {:.0} m", f.lat, f.lon, f.accuracy_m);
                fixes.push((circle(f), wifi.iter().filter(|w| sdr_beacondb::mac(&w.bssid).is_some_and(|b| known.contains_key(&b))).count()));
            }
            None => eprintln!("None of the networks heard is in {}", path.display()),
        }
    }
    if beacondb {
        eprintln!(
            "Sending to BeaconDB ({}): {} network addresses (BSSID) with signal strength, frequency and age. Not sent: network names, and the {} networks left out above.",
            sdr_beacondb::URL, c.wifi, c.excluded()
        );
        let age = scanned.elapsed().as_millis() as u64;
        let wifi: Vec<WifiObs> = wifi.into_iter().map(|w| WifiObs { age_ms: age, ..w }).collect();
        let f = sdr_beacondb::geolocate(&wifi, &[])?;
        eprintln!("BeaconDB: {:.5}, {:.5} within {:.0} m", f.lat, f.lon, f.accuracy_m);
        fixes.push((circle(f), c.wifi));
    }
    let used = fixes.iter().map(|f| f.1).sum();
    Ok(sdr_position::solve::combine(&fixes.iter().map(|f| &f.0).collect::<Vec<_>>()).map(|f| (f, used)))
}
