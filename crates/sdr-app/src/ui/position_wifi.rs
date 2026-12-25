//! The Position tab's "Wi-Fi and Bluetooth (BeaconDB)" section (desktop only): a local scan of
//! nearby Wi-Fi networks (and, on Linux and Windows, Bluetooth beacons), solved from the user's own
//! access point list (no network) or, only when the user presses "Look up with BeaconDB" after a
//! one-time notice, by BeaconDB (`sdr-beacondb`). The fix joins the other methods' (`Method::Wifi`).
//!
//! Addresses are held in memory only, never shown, logged or stored: a lookup takes the scan and
//! drops it after the request; another scan replaces it.

use super::theme;
use crate::app::App;
use crate::platform::{Got, Pending, open_file};
use eframe::egui::{self, RichText};
use sdr_beacondb::{BleObs, Counts, WifiObs};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// One scan: networks and beacons with their addresses, how many networks had none, and notes.
struct Scan {
    wifi: Vec<WifiObs>,
    ble: Vec<BleObs>,
    unaddressed: usize,
    notes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Nearby {
    /// The last scan, until a lookup takes it.
    scan: Option<Scan>,
    /// The last scan's counts (stay after a lookup took it).
    counts: Option<(Counts, usize, Vec<String>)>,
    scanning: Option<Receiver<Scan>>,
    lookup: Option<Receiver<Result<sdr_beacondb::Fix, String>>>,
    list: Option<Pending<(String, Vec<u8>)>>,
    /// The one-time notice is up, waiting for Send or Cancel.
    confirm: bool,
    pub(crate) fix: Option<(sdr_position::Fix, usize)>,
    status: Option<String>,
}

/// The work off the UI thread, with a repaint when it is done.
fn spawn<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        _ = tx.send(f());
        ctx.request_repaint();
    });
    rx
}

fn take<T>(rx: &mut Option<Receiver<T>>) -> Option<Option<T>> {
    let got = match rx.as_ref()?.try_recv() {
        Ok(v) => Some(v),
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => None,
    };
    *rx = None;
    Some(got)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn wifi_scan() -> Result<Vec<sdr_wifi::ScannedNetwork>, String> {
    sdr_wifi::scan()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn wifi_scan() -> Result<Vec<sdr_wifi::ScannedNetwork>, String> {
    Err("this system gives programs no Wi-Fi scan".into())
}

fn scan() -> Scan {
    let mut notes = Vec::new();
    let nets = wifi_scan().unwrap_or_else(|e| {
        notes.push(format!("Wi-Fi: {e}"));
        Vec::new()
    });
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
    let ble = match sdr_bluetooth::beacons(5) {
        Ok(b) => b.into_iter().map(|(addr, rssi)| BleObs { addr, rssi_dbm: rssi.into(), age_ms: 0 }).collect(),
        Err(e) => {
            notes.push(format!("Bluetooth: {e}"));
            Vec::new()
        }
    };
    Scan { unaddressed: nets.len() - wifi.len(), wifi, ble, notes }
}

impl App {
    /// Tests: a scan as if heard, and the user's access point list as if imported.
    pub fn inject_nearby(&mut self, wifi: &[(&str, &str, i32)], list_csv: &str) {
        let wifi = wifi.iter().map(|(b, s, r)| WifiObs { bssid: b.to_string(), ssid: Some(s.to_string()), rssi_dbm: *r, freq_mhz: 2437, age_ms: 0 }).collect();
        self.nearby_took(Scan { wifi, ble: Vec::new(), unaddressed: 0, notes: Vec::new() });
        self.nearby_list("list.csv", list_csv.as_bytes());
    }

    fn nearby_took(&mut self, s: Scan) {
        let n = &mut self.position.nearby;
        let (_, c) = sdr_beacondb::request(&s.wifi, &s.ble);
        n.counts = Some((c, s.unaddressed, s.notes.clone()));
        n.scan = Some(s);
    }

    fn nearby_fix(&mut self, how: &str, f: sdr_beacondb::Fix, used: usize) {
        let n = &mut self.position.nearby;
        n.status = Some(format!("{how}: {} within {:.0} m", super::location::format(f.lat, f.lon), f.accuracy_m));
        n.fix = Some((sdr_position::Fix::circle(f.lat, f.lon, f.accuracy_m), used));
        self.position.dirty = true;
    }

    fn nearby_list(&mut self, name: &str, bytes: &[u8]) {
        let n = &mut self.position.nearby;
        let Some(s) = &n.scan else {
            n.status = Some("Scan first: the list is matched against the networks heard.".into());
            return;
        };
        let wifi = s.wifi.clone();
        match sdr_beacondb::known::parse_csv(&String::from_utf8_lossy(bytes)) {
            Err(e) => n.status = Some(format!("{name}: {e}")),
            Ok(k) => match sdr_beacondb::known::centroid(&wifi, &k) {
                None => n.status = Some(format!("None of the networks heard is in {name}.")),
                Some(f) => {
                    let used = wifi.iter().filter(|w| sdr_beacondb::mac(&w.bssid).is_some_and(|b| k.contains_key(&b))).count();
                    self.nearby_fix("Your access point list", f, used);
                }
            },
        }
    }

    pub(crate) fn nearby_poll(&mut self) {
        if let Some(got) = take(&mut self.position.nearby.scanning) {
            match got {
                Some(s) => {
                    self.position.nearby.status = None;
                    self.nearby_took(s);
                }
                None => self.position.nearby.status = Some("The scan stopped.".into()),
            }
        }
        if let Some(got) = take(&mut self.position.nearby.lookup) {
            match got {
                Some(Ok(f)) => {
                    let used = self.position.nearby.counts.as_ref().map_or(0, |c| c.0.wifi + c.0.ble);
                    self.nearby_fix("BeaconDB", f, used);
                }
                Some(Err(e)) => self.position.nearby.status = Some(e),
                None => self.position.nearby.status = Some("The lookup stopped.".into()),
            }
        }
        match self.position.nearby.list.as_ref().map(Pending::check) {
            Some(Got::Done((name, bytes))) => {
                self.position.nearby.list = None;
                self.nearby_list(&name, &bytes);
            }
            Some(Got::Gone) => self.position.nearby.list = None,
            _ => {}
        }
    }

    fn nearby_send(&mut self, ctx: &egui::Context) {
        let n = &mut self.position.nearby;
        // The lookup takes the addresses; they are dropped once the request is done.
        let Some(s) = n.scan.take() else { return };
        n.status = Some("Asking BeaconDB…".into());
        n.lookup = Some(spawn(ctx, move || sdr_beacondb::geolocate(&s.wifi, &s.ble)));
    }

    pub(crate) fn position_wifi_ui(&mut self, ui: &mut egui::Ui) {
        super::position::method(
            ui,
            "Wi-Fi and Bluetooth (BeaconDB)",
            "Where this computer is from the Wi-Fi networks around it, and on Linux and Windows Bluetooth beacons (macOS gives apps no Bluetooth addresses). Scanning is local. Solve it here from your own list of access points (a CSV of bssid,lat,lon; nothing is sent), or ask BeaconDB.",
            |ui| self.position_wifi_body(ui),
        );
    }

    fn position_wifi_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        const SENT: &str = "Look up with BeaconDB sends to BeaconDB (beacondb.net, an open location service): each network's address (BSSID), signal strength, frequency and age, and Bluetooth beacon addresses with signal and age. Never network names. Left out: networks whose name ends in _nomap or contains _optout, hidden networks and randomised addresses. BeaconDB sees your IP address (its server logs are kept 28 days). Nothing is sent until you press the button, once per press.";
        ui.horizontal_wrapped(|ui| {
            ui.label(dim("Scan the networks around this computer (nothing is sent), then solve it from your own list or ask BeaconDB."));
            ui.label(RichText::new("ℹ").color(theme::TEXT_FAINT)).on_hover_text(SENT);
        });
        #[cfg(target_os = "macos")]
        if self.audio_enabled {
            let loc = sdr_wifi::location_status();
            if loc != sdr_wifi::Location::Granted {
                ui.label(RichText::new("Without Location access macOS hides network addresses, so there is nothing to look up. RustSDR does not read or store your location.").color(theme::WARN));
                if ui.button("Allow Location access").on_hover_text("macOS asks once; afterwards change it in System Settings ➡ Privacy & Security ➡ Location Services").clicked() {
                    sdr_wifi::request_location();
                }
            }
        }
        let ctx = ui.ctx().clone();
        let busy = self.position.nearby.scanning.is_some() || self.position.nearby.lookup.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!busy, egui::Button::new("Scan")).on_hover_text("Scan for nearby networks and beacons (a few seconds; nothing is sent)").clicked() {
                let n = &mut self.position.nearby;
                (n.confirm, n.status) = (false, Some("Scanning…".into()));
                n.scanning = Some(spawn(&ctx, scan));
            }
            let sendable = self.position.nearby.scan.is_some() && self.position.nearby.counts.as_ref().is_some_and(|c| c.0.wifi + c.0.ble >= 2);
            if ui.add_enabled(!busy && sendable, egui::Button::new("Look up with BeaconDB")).on_hover_text(format!("{SENT}\n\nNeeds at least two networks or beacons that may be sent; scan again after each lookup.")).clicked() {
                if self.prefs.beacondb_noticed {
                    self.nearby_send(&ctx);
                } else {
                    self.position.nearby.confirm = true;
                }
            }
            if ui.add_enabled(self.position.nearby.list.is_none(), egui::Button::new("Use my access point list…")).on_hover_text("A CSV of bssid,lat,lon for access points whose places you know: solved here, nothing is sent").clicked() {
                self.position.nearby.list = Some(open_file(&ctx, "Access point list", &["csv", "txt"]));
            }
        });
        if self.position.nearby.confirm {
            let k = self.position.nearby.counts.as_ref().map_or(0, |c| c.0.wifi + c.0.ble);
            ui.label(RichText::new(format!("Send {k} addresses with their signal strength, frequency and age to BeaconDB (beacondb.net)? Network names are never sent. This question is asked once.")).color(theme::WARN));
            ui.horizontal(|ui| {
                if ui.button("Send").clicked() {
                    self.prefs.beacondb_noticed = true;
                    self.position.nearby.confirm = false;
                    self.nearby_send(&ctx);
                }
                if ui.button("Cancel").clicked() {
                    self.position.nearby.confirm = false;
                }
            });
        }
        if let Some((c, unaddressed, notes)) = &self.position.nearby.counts {
            ui.label(format!(
                "Last scan: {} Wi-Fi networks and {} Bluetooth beacons may be sent. Never sent: {} _nomap or _optout, {} hidden, {} randomised address, {} not a valid address, {} without an address.",
                c.wifi, c.ble, c.opted_out, c.hidden, c.randomised, c.invalid, unaddressed
            ));
            for n in notes {
                ui.label(dim(n));
            }
        }
        if let Some(s) = &self.position.nearby.status {
            ui.label(s);
        }
    }
}
