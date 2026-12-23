//! Band monitor sources without the SDR: this computer's Bluetooth (each device's signal level),
//! a Wi-Fi monitor-mode dongle on Linux (each Wi-Fi channel's strongest signal) and, on macOS, the
//! Mac's own Wi-Fi scans (each network, or each channel when macOS hides the networks). Same idea
//! as the radio band: a level that rises is a transmitter getting closer. Labels only ("BT #N",
//! "Wi-Fi #N", numbered per session; Wi-Fi channel numbers): no addresses are shown or kept.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_session::roomsweep::ble_kind;
use serde_json::Value;
use std::collections::BTreeMap;

/// What the band monitor listens with.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Source {
    #[default]
    Radio,
    Bluetooth,
    Wifi,
}

/// A rise this big within `WINDOW_S` alerts, if the signal ends at least `NEAR_DBM`.
const RISE_DB: f32 = 10.0;
const WINDOW_S: f64 = 60.0;
const NEAR_DBM: f32 = -80.0;
/// Not again for the same device within this long.
const QUIET_S: f64 = 120.0;

#[derive(Default)]
pub(crate) struct DevWatch {
    tracks: BTreeMap<String, Track>,
    /// Bluetooth: only devices of this kind count (`None`: all).
    pub(crate) only: Option<String>,
    alerts: u32,
    /// Wi-Fi without a dongle: the last `wifi_scan` (and its app time).
    scan: Option<(Value, f64)>,
    /// `scan` is not counted yet; the app time of the channel summary counted last.
    scan_new: bool,
    channels_read: f64,
    /// The Mac's own Wi-Fi scanner and its status.
    #[cfg(target_os = "macos")]
    mac: Option<sdr_wifi::MacScanner>,
    #[cfg(target_os = "macos")]
    status: String,
}

#[derive(Default)]
struct Track {
    /// Device kind or name, or the Wi-Fi band and device count.
    what: String,
    /// (app time, dBm), the last two minutes.
    samples: Vec<(f64, f32)>,
    alerted: Option<f64>,
}

impl Track {
    fn push(&mut self, t: f64, dbm: f32) {
        if self.samples.last().is_some_and(|s| s.0 >= t) {
            return;
        }
        self.samples.push((t, dbm));
        self.samples.retain(|s| t - s.0 <= 2.0 * WINDOW_S);
    }
    fn now(&self) -> Option<f32> {
        self.samples.last().map(|s| s.1)
    }
    /// The rise from the weakest level in the last minute to now.
    fn rise(&self) -> Option<f32> {
        let (t, now) = *self.samples.last()?;
        let low = self.samples.iter().filter(|s| t - s.0 <= WINDOW_S).map(|s| s.1).reduce(f32::min)?;
        Some(now - low)
    }
    /// Change over about the last 10 s.
    fn trend(&self) -> Option<f32> {
        let (t, now) = *self.samples.last()?;
        let old = self.samples.iter().rev().find(|s| t - s.0 >= 10.0)?;
        Some(now - old.1)
    }
}

impl DevWatch {
    /// Whether a reading at `t` from `id` is new (not counted yet).
    fn fresh(&self, id: &str, t: f64) -> bool {
        self.tracks.get(id).and_then(|tr| tr.samples.last()).is_none_or(|s| s.0 < t)
    }

    /// One reading; `Some(rise)` when it should alert.
    pub(crate) fn add(&mut self, id: &str, what: String, t: f64, dbm: f32) -> Option<f32> {
        let tr = self.tracks.entry(id.to_string()).or_default();
        tr.what = what;
        tr.push(t, dbm);
        let rise = tr.rise()?;
        if rise >= RISE_DB && dbm >= NEAR_DBM && tr.alerted.is_none_or(|a| t - a >= QUIET_S) {
            tr.alerted = Some(t);
            self.alerts += 1;
            return Some(rise);
        }
        None
    }
}

/// Rows from a `wifi_scan`, (id, what, dBm): one per labelled network; networks macOS gave
/// without an address (no Location access) only as their channel's strongest level.
fn wifi_rows(scan: &Value) -> Vec<(String, String, f32)> {
    let mut rows = Vec::new();
    let mut channels: BTreeMap<String, (f32, u32)> = BTreeMap::new();
    for n in scan["networks"].as_array().into_iter().flatten() {
        let (Some(ch), Some(dbm), band) = (n["channel"].as_u64(), n["rssi_dbm"].as_f64(), n["band"].as_str().unwrap_or("Wi-Fi")) else { continue };
        match n["id"].as_str() {
            Some(id) => rows.push((id.to_string(), format!("{} · channel {ch}, {band}", n["ssid"].as_str().unwrap_or("hidden network")), dbm as f32)),
            None => {
                let c = channels.entry(format!("{band} channel {ch}")).or_insert((f32::MIN, 0));
                *c = (c.0.max(dbm as f32), c.1 + 1);
            }
        }
    }
    rows.extend(channels.into_iter().map(|(id, (dbm, n))| (id, format!("{n} network(s), the strongest shown"), dbm)));
    rows
}

/// The group a device or channel is shown in on the radar, from its description and label.
fn kind_name(what: &str, id: &str) -> &'static str {
    if sdr_session::roomsweep::TRACKERS.iter().any(|k| what.starts_with(k)) {
        "Tracker"
    } else if what.starts_with("drone") {
        "Drone"
    } else if what.starts_with("Apple") {
        "Apple"
    } else if what.starts_with("unnamed") {
        "Unnamed, close by"
    } else if what.contains("2.4 GHz") || id.starts_with("2.4 GHz") {
        "Wi-Fi 2.4 GHz"
    } else if what.contains("5 GHz") || id.starts_with("5 GHz") {
        "Wi-Fi 5 GHz"
    } else if what.contains("6 GHz") || id.starts_with("6 GHz") {
        "Wi-Fi 6 GHz"
    } else if id.starts_with("Wi-Fi") {
        "Wi-Fi"
    } else {
        "Other"
    }
}

fn colour(what: &str, id: &str) -> egui::Color32 {
    let p = theme::VFO_COLORS;
    match kind_name(what, id) {
        "Tracker" => *theme::BAD,
        "Drone" => *theme::WARN,
        "Apple" => p[4],
        "Unnamed, close by" => p[5],
        "Wi-Fi 2.4 GHz" => p[0],
        "Wi-Fi 5 GHz" => p[2],
        "Wi-Fi 6 GHz" => p[3],
        "Wi-Fi" => p[0],
        _ => *theme::TEXT_DIM,
    }
}

impl App {
    /// Every frame while the band monitor watches Bluetooth or Wi-Fi: new readings, and alerts.
    pub(crate) fn devmon_poll(&mut self) {
        let source = self.rig.sweep.mon_source;
        let Some(w) = &mut self.rig.sweep.dev else { return };
        let mut alerts = Vec::new();
        match source {
            Source::Radio => {}
            Source::Bluetooth => {
                for (id, (p, t)) in &self.drones.ble {
                    if !w.fresh(id, *t) {
                        continue;
                    }
                    let kind = ble_kind(p);
                    if w.only.as_deref().is_some_and(|k| k != kind) {
                        continue;
                    }
                    let Some(dbm) = p["rssi_dbm"].as_f64() else { continue };
                    // The scanner's own classification: type and maker, and a finder tag that says it is away from its owner.
                    let class = [p["kind"].as_str().filter(|k| *k != "Unknown"), p["maker"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(", ");
                    let away = if p["separated"] == true { " · away from its owner" } else { "" };
                    let what = [Some(kind), (!class.is_empty()).then_some(class.as_str()), p["name"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" · ") + away;
                    if let Some(rise) = w.add(id, what.clone(), *t, dbm as f32) {
                        alerts.push((format!("A Bluetooth device ({what}, {id})"), rise));
                    }
                }
            }
            Source::Wifi => {
                #[cfg(target_os = "macos")]
                for ev in w.mac.as_ref().map(|s| s.poll()).unwrap_or_default() {
                    match ev.kind.as_str() {
                        "wifi_scan" => (w.scan, w.scan_new) = (Some((ev.payload, self.now)), true),
                        "wifi_status" => w.status = ev.payload["message"].as_str().unwrap_or("").into(),
                        _ => {}
                    }
                }
                if let Some((rows, t)) = w.scan.as_ref().filter(|_| w.scan_new).map(|(s, t)| (wifi_rows(s), *t)) {
                    w.scan_new = false;
                    for (id, what, dbm) in rows {
                        let name = if id.starts_with("Wi-Fi #") { format!("A Wi-Fi network ({what}, {id})") } else { format!("A Wi-Fi transmitter on {id}") };
                        if let Some(rise) = w.add(&id, what, t, dbm) {
                            alerts.push((name, rise));
                        }
                    }
                }
                // The channel summary's arrival time: a sample per summary, not per frame.
                let now = self.drones.channels_at;
                let new = now > w.channels_read;
                w.channels_read = now;
                for c in self.drones.channels["channels"].as_array().into_iter().flatten().filter(|_| new) {
                    let (Some(ch), Some(dbm)) = (c["channel"].as_u64(), c["rssi_max_dbm"].as_f64()) else { continue };
                    let id = format!("Wi-Fi channel {ch}");
                    let what = format!("{:.0} MHz · {} device(s)", c["freq_mhz"].as_f64().unwrap_or(0.0), c["devices"].as_u64().unwrap_or(0));
                    if let Some(rise) = w.add(&id, what, now, dbm as f32) {
                        alerts.push((format!("A Wi-Fi transmitter on channel {ch}"), rise));
                    }
                }
            }
        }
        // Devices and channels not heard for 10 minutes are forgotten.
        let now = self.now;
        w.tracks.retain(|_, tr| tr.samples.last().is_some_and(|s| now - s.0 < 600.0));
        for (what, rise) in alerts {
            self.toast(format!("🚨  {what} is getting closer: {rise:.0} dB stronger within a minute"), false);
            if self.audio_enabled {
                crate::ui::sweep::system_notice(&format!("{what} is getting closer"), &format!("{rise:.0} dB stronger within a minute"));
            }
        }
    }

    /// Start or stop watching Bluetooth or Wi-Fi.
    pub(crate) fn devmon_toggle(&mut self) {
        let s = &mut self.rig.sweep;
        if s.dev.take().is_some() {
            return;
        }
        self.stop_monitors();
        let s = &mut self.rig.sweep;
        s.dev = Some(DevWatch::default());
        // The Mac's own Wi-Fi scans (not in tests); every 15 s, as each scan briefly disturbs the link.
        #[cfg(target_os = "macos")]
        if s.mon_source == Source::Wifi && self.audio_enabled && let Some(w) = &mut s.dev {
            w.mac = Some(sdr_wifi::MacScanner::start(std::time::Duration::from_secs(15)));
        }
        // Bluetooth needs the scanner (not in tests, which have no Bluetooth).
        if s.mon_source == Source::Bluetooth && self.audio_enabled && self.drones.bt.is_none() {
            self.drones.bt = Some(sdr_bluetooth::Scanner::start(self.mqtt_ble_salt().as_deref()));
        }
    }

    pub(crate) fn devmon_body(&mut self, ui: &mut egui::Ui) {
        let source = self.rig.sweep.mon_source;
        let on = self.rig.sweep.dev.is_some();
        ui.horizontal(|ui| {
            let label = if on { "Stop watching" } else { "▶  Start watching" };
            let b = egui::Button::new(RichText::new(label).strong().size(15.0)).fill(if on { theme::BAD.linear_multiply(0.6) } else { theme::ACCENT.linear_multiply(0.5) }).min_size(egui::vec2(170.0, 30.0));
            if ui.add(b).on_hover_text("Lists each device or channel with its signal level and alerts when one gets 10 dB stronger within a minute").clicked() {
                self.devmon_toggle();
            }
        });
        match source {
            Source::Bluetooth => {
                ui.label(RichText::new("This computer's own Bluetooth: every device that advertises, with its signal level. Devices are shown as BT #N (numbered for this session), with their kind and advertised name; addresses are never shown or kept.").small().color(theme::TEXT_DIM));
                let mut kinds: Vec<&'static str> = self.drones.ble.values().map(|(p, _)| ble_kind(p)).collect();
                kinds.sort_unstable();
                kinds.dedup();
                if let Some(w) = &mut self.rig.sweep.dev {
                    ui.horizontal(|ui| {
                        ui.label("Devices that count");
                        egui::ComboBox::from_id_salt("devmon_kind").selected_text(w.only.clone().unwrap_or_else(|| "All devices".into())).width(320.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut w.only, None, "All devices");
                            for k in sdr_session::roomsweep::TRACKERS.iter().copied().chain(kinds.iter().copied()) {
                                ui.selectable_value(&mut w.only, Some(k.to_string()), k);
                            }
                        });
                    });
                }
                if self.audio_enabled && self.drones.bt.is_none() && on {
                    ui.label(RichText::new("Bluetooth is not running.").color(theme::WARN));
                }
            }
            Source::Wifi => {
                #[cfg(target_os = "linux")]
                ui.label(RichText::new("A Wi-Fi dongle in monitor mode (turn it on in the Drones card): each Wi-Fi channel's strongest signal and how many devices use it.").small().color(theme::TEXT_DIM));
                #[cfg(target_os = "macos")]
                {
                    ui.label(RichText::new("This Mac's own Wi-Fi: it scans for nearby networks every 15 s (each scan briefly takes the Wi-Fi connection off its channel). Networks are shown as Wi-Fi #N (numbered for this session) with their name; addresses are never shown or kept.").small().color(theme::TEXT_DIM));
                    let loc = sdr_wifi::location_status();
                    if loc != sdr_wifi::Location::Granted {
                        ui.label(RichText::new("Without Location access macOS hides network names and addresses, so levels are shown per channel (the strongest network on each). Your location is not used or stored.").color(theme::WARN));
                        if ui.button("Allow Location access").on_hover_text("macOS asks once; afterwards change it in System Settings ➡ Privacy & Security ➡ Location Services").clicked() {
                            sdr_wifi::request_location();
                        }
                        if loc == sdr_wifi::Location::Denied {
                            ui.label(RichText::new("Location access is off for RustSDR: turn it on in System Settings ➡ Privacy & Security ➡ Location Services.").small().color(theme::TEXT_DIM));
                        }
                    }
                    if let Some(w) = self.rig.sweep.dev.as_ref().filter(|w| !w.status.is_empty()) {
                        ui.label(RichText::new(&w.status).small().color(theme::TEXT_DIM));
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                ui.label(RichText::new("Wi-Fi needs Linux (or a Raspberry Pi) with a Wi-Fi dongle in monitor mode, or a Mac. Windows does not let programs read nearby Wi-Fi signal levels this way.").color(theme::WARN));
            }
            Source::Radio => {}
        }
        let Some(w) = &self.rig.sweep.dev else { return };
        let now = self.now;
        let mut rows: Vec<(&String, &Track)> = w.tracks.iter().filter(|(_, t)| now - t.samples.last().map_or(0.0, |s| s.0) < 120.0).collect();
        rows.sort_by(|a, b| b.1.now().unwrap_or(-200.0).total_cmp(&a.1.now().unwrap_or(-200.0)));
        let what = match source {
            Source::Wifi if w.scan.is_some() => "network(s) or channel(s)",
            Source::Wifi => "channel(s)",
            _ => "device(s)",
        };
        ui.label(RichText::new(format!("{} {what} heard in the last 2 minutes · {} alert(s) · alerts when one gets 10 dB stronger within a minute", rows.len(), w.alerts)).color(theme::GOOD));
        let blips: Vec<super::rings::Blip> = rows
            .iter()
            .filter_map(|(id, t)| {
                let (at, dbm) = *t.samples.last()?;
                Some(super::rings::Blip { id: id.to_string(), dbm, colour: colour(&t.what, id), label: t.what.clone(), rising: t.trend().is_some_and(|d| d >= 3.0), quiet_s: now - at })
            })
            .collect();
        ui.horizontal_top(|ui| {
            super::rings::dbm_radar(ui, &blips);
            ui.vertical(|ui| {
                let mut kinds: BTreeMap<&'static str, (egui::Color32, usize)> = BTreeMap::new();
                for (id, t) in &rows {
                    kinds.entry(kind_name(&t.what, id)).or_insert((colour(&t.what, id), 0)).1 += 1;
                }
                for (k, (col, n)) in kinds {
                    ui.label(RichText::new(format!("■  {k}  {n}")).color(col));
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Nearer the centre is louder: roughly closer. The direction of a dot means nothing (one receiver cannot tell where a device is), so each keeps a fixed angle. ⬆ and a ring: getting stronger. Faded: not heard for 30 s.").small().color(theme::TEXT_DIM));
            });
        });
        egui::Grid::new("devmon").num_columns(4).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
            for h in ["", "What", "Signal", "Trend"] {
                ui.label(RichText::new(h).small().color(theme::TEXT_DIM));
            }
            ui.end_row();
            for (id, t) in rows.iter().take(200) {
                ui.label(RichText::new(id.as_str()).monospace());
                ui.label(&t.what);
                ui.label(RichText::new(t.now().map_or("–".into(), |d| format!("{d:.0} dBm"))).monospace());
                let (txt, col) = match t.trend() {
                    Some(d) if d >= 3.0 => (format!("⬆ {d:+.0} dB"), theme::BAD),
                    Some(d) if d <= -3.0 => (format!("⬇ {d:.0} dB"), theme::GOOD),
                    Some(_) => ("➡ steady".into(), theme::TEXT),
                    None => ("…".into(), theme::TEXT_DIM),
                };
                ui.label(RichText::new(txt).color(col));
                ui.end_row();
            }
        });
    }

    /// Tests: a Bluetooth advert from `id` at `rssi` dBm heard `ago` seconds before now.
    pub fn inject_ble(&mut self, id: &str, name: &str, rssi: f64, ago: f64) {
        let p = serde_json::json!({ "protocol": "BLE", "id": id, "name": name, "rssi_dbm": rssi, "services": [] });
        self.drones.ble.insert(id.into(), (p, self.now - ago));
    }

    /// Tests: a `wifi_scan` payload received `ago` seconds before now (while watching).
    pub fn inject_wifi_scan(&mut self, scan: Value, ago: f64) {
        let now = self.now;
        if let Some(w) = &mut self.rig.sweep.dev {
            (w.scan, w.scan_new) = (Some((scan, now - ago)), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_once_when_a_device_gets_closer() {
        let mut w = DevWatch::default();
        assert!(w.fresh("BT #1", 0.0));
        assert!(w.add("BT #1", "x".into(), 0.0, -90.0).is_none());
        assert!(!w.fresh("BT #1", 0.0) && w.fresh("BT #1", 1.0), "a reading counts once");
        assert!(w.add("BT #1", "x".into(), 20.0, -85.0).is_none(), "5 dB is not enough");
        let rise = w.add("BT #1", "x".into(), 40.0, -70.0).expect("20 dB within a minute");
        assert!((rise - 20.0).abs() < 1e-3);
        assert!(w.add("BT #1", "x".into(), 50.0, -60.0).is_none(), "quiet for two minutes");
        // Far away even after the rise: no alert.
        assert!(w.add("BT #2", "x".into(), 0.0, -110.0).is_none() && w.add("BT #2", "x".into(), 30.0, -95.0).is_none());
        // A rise spread over more than a minute does not count.
        assert!(w.add("BT #3", "x".into(), 0.0, -90.0).is_none() && w.add("BT #3", "x".into(), 90.0, -75.0).is_none());
    }

    #[test]
    fn radar_groups_by_kind() {
        assert_eq!(kind_name("Tile tracker", "BT #1"), "Tracker");
        assert_eq!(kind_name("Apple device · iPhone", "BT #2"), "Apple");
        assert_eq!(kind_name("Home · channel 6, 2.4 GHz", "Wi-Fi #1"), "Wi-Fi 2.4 GHz");
        assert_eq!(kind_name("2 network(s), the strongest shown", "5 GHz channel 36"), "Wi-Fi 5 GHz");
        assert_eq!(kind_name("other Bluetooth device", "BT #9"), "Other");
    }

    #[test]
    fn wifi_scan_rows_per_network_or_per_channel() {
        let scan = serde_json::json!({ "networks": [
            { "id": "Wi-Fi #1", "ssid": "Home", "channel": 6, "band": "2.4 GHz", "rssi_dbm": -50 },
            { "id": "Wi-Fi #2", "ssid": null, "channel": 36, "band": "5 GHz", "rssi_dbm": -70 },
            { "id": null, "channel": 36, "band": "5 GHz", "rssi_dbm": -80 },
            { "id": null, "channel": 36, "band": "5 GHz", "rssi_dbm": -60 },
            { "id": null, "channel": 1, "band": "6 GHz", "rssi_dbm": -75 },
        ]});
        let rows = wifi_rows(&scan);
        let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(ids, ["Wi-Fi #1", "Wi-Fi #2", "5 GHz channel 36", "6 GHz channel 1"]);
        assert_eq!((rows[0].1.as_str(), rows[1].1.as_str()), ("Home · channel 6, 2.4 GHz", "hidden network · channel 36, 5 GHz"));
        assert_eq!((rows[2].1.as_str(), rows[2].2), ("2 network(s), the strongest shown", -60.0));
    }
}
