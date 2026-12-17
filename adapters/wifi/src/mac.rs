//! The Mac's own Wi-Fi (CoreWLAN): a scan for nearby networks every so often, receive-only in the
//! sense that it only listens to the access points' answers. macOS hides network names and
//! addresses (BSSID) unless the app has Location access; channel and signal level still come back.

use super::{Labels, PluginEvent, ScannedNetwork, scan_event, status};
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_location::{CLAuthorizationStatus, CLLocationManager};
use objc2_core_wlan::CWWiFiClient;
use std::cell::OnceCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Scans briefly take the Wi-Fi link off its channel: never more often than this.
const MIN_EVERY: Duration = Duration::from_secs(10);

/// A running scan loop; dropping it stops the loop.
pub struct MacScanner {
    rx: mpsc::Receiver<PluginEvent>,
    stop: Arc<AtomicBool>,
}

impl MacScanner {
    /// Scans now and then every `every` (at least 10 s), on a thread of its own.
    pub fn start(every: Duration) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let err = tx.clone();
        let spawned = std::thread::Builder::new().name("wifi-scan".into()).spawn(move || {
            let every = every.max(MIN_EVERY);
            let mut labels = Labels::default();
            while !s.load(Ordering::Relaxed) {
                let ev = match scan() {
                    Ok(nets) => {
                        let named = nets.iter().filter(|n| n.bssid.is_some()).count();
                        let msg = format!("{} networks in the last scan, {named} with an address", nets.len());
                        let _ = tx.try_send(status("scanning", &msg));
                        scan_event(&mut labels, &nets)
                    }
                    Err(e) => status("error", &e),
                };
                let _ = tx.try_send(ev);
                let t = Instant::now();
                while t.elapsed() < every && !s.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        });
        if let Err(e) = spawned {
            let _ = err.try_send(status("error", &e.to_string()));
        }
        Self { rx, stop }
    }

    /// Events received since the last call.
    pub fn poll(&self) -> Vec<PluginEvent> {
        self.rx.try_iter().collect()
    }
}

impl Drop for MacScanner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// One scan of every channel (takes a few seconds).
pub fn scan() -> Result<Vec<ScannedNetwork>, String> {
    autoreleasepool(|_| {
        // SAFETY: plain CoreWLAN calls on objects we hold; CWWiFiClient may be used from any thread.
        unsafe {
            let iface = CWWiFiClient::sharedWiFiClient().interface().ok_or("This Mac has no Wi-Fi interface")?;
            let set = iface.scanForNetworksWithName_error(None).map_err(|e| format!("Wi-Fi scan failed (is Wi-Fi on?): {}", e.localizedDescription()))?;
            Ok(set
                .to_vec()
                .iter()
                .map(|n| {
                    let ch = n.wlanChannel();
                    ScannedNetwork {
                        bssid: n.bssid().map(|s| s.to_string()),
                        ssid: n.ssid().map(|s| s.to_string()),
                        channel: ch.as_ref().map_or(0, |c| c.channelNumber() as u16),
                        band: ch.as_ref().map_or(0, |c| c.channelBand().0),
                        rssi_dbm: n.rssiValue(),
                        noise_dbm: n.noiseMeasurement(),
                    }
                })
                .collect())
        }
    })
}

/// Whether RustSDR may read Wi-Fi network names (macOS ties them to Location access).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Location {
    Granted,
    Denied,
    NotDetermined,
}

thread_local! {
    // Kept alive: macOS drops the permission prompt when its manager is released.
    static MANAGER: OnceCell<Retained<CLLocationManager>> = const { OnceCell::new() };
}

fn with_manager<T>(f: impl FnOnce(&CLLocationManager) -> T) -> T {
    // SAFETY: a fresh manager without a delegate; it stays on the thread that made it.
    MANAGER.with(|m| f(m.get_or_init(|| unsafe { CLLocationManager::new() })))
}

/// Asks macOS for Location access (the prompt shows once; afterwards only System Settings can
/// change it). Call on the main thread (the UI thread on macOS).
pub fn request_location() {
    // SAFETY: see `with_manager`.
    with_manager(|m| unsafe { m.requestWhenInUseAuthorization() });
}

/// Location access as macOS has it now.
pub fn location_status() -> Location {
    // SAFETY: see `with_manager`.
    match with_manager(|m| unsafe { m.authorizationStatus() }) {
        CLAuthorizationStatus::NotDetermined => Location::NotDetermined,
        CLAuthorizationStatus::AuthorizedAlways | CLAuthorizationStatus::AuthorizedWhenInUse => Location::Granted,
        _ => Location::Denied,
    }
}

#[cfg(test)]
mod tests {
    /// A real scan on this Mac: `cargo test -p sdr-wifi -- --ignored --nocapture real_scan`.
    #[test]
    #[ignore]
    fn real_scan() {
        println!("Location: {:?}", super::location_status());
        let nets = super::scan().expect("scan");
        let with = |f: fn(&super::ScannedNetwork) -> bool| nets.iter().filter(|n| f(n)).count();
        println!(
            "{} networks; with BSSID {}, with SSID {}, with channel {}, with RSSI {}",
            nets.len(),
            with(|n| n.bssid.is_some()),
            with(|n| n.ssid.is_some()),
            with(|n| n.channel != 0),
            with(|n| n.rssi_dbm != 0)
        );
        for n in &nets {
            println!("ch {:>3} {:<7} {:>4} dBm noise {:>4}", n.channel, super::super::band_name(n.band, n.channel), n.rssi_dbm, n.noise_dbm);
        }
    }
}
