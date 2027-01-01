//! Drones (Remote ID): the list of drones heard by any source (an SDR on 2.4 GHz, this
//! computer's Bluetooth, a Wi-Fi dongle in monitor mode on Linux), their positions and tracks on
//! the map, and the sensors' controls. Receive only.
//!
//! Privacy: the operator's position is shown rounded to about 1 km unless "Show operator
//! positions" is switched on, for this session only; nothing is written to disk unless logging
//! is switched on, and logs hold operator IDs only as hashes and operator positions only rounded.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use serde_json::{Map, Value, json};
use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::BuildHasher;

const RECEIVE_ONLY: &str = "Receive only: RustSDR listens to what drones broadcast. It never transmits, jams or takes over anything.";
/// Days a drone log file is kept once logging is on.
#[cfg(not(target_arch = "wasm32"))]
const LOG_DAYS: u64 = 30;
const TRAIL_MAX: usize = 300;
const DRONES_MAX: usize = 500;

/// One drone: every field its sources sent (latest wins), where it has been, who heard it.
pub(crate) struct Drone {
    pub f: Map<String, Value>,
    pub sources: BTreeSet<String>,
    pub seen: f64,
    pub trail: Vec<(f64, f64)>,
}

impl Drone {
    fn num(&self, k: &str) -> Option<f64> {
        self.f.get(k).and_then(Value::as_f64)
    }
    pub fn pos(&self) -> Option<(f64, f64)> {
        Some((self.num("lat")?, self.num("lon")?))
    }
    pub fn name(&self) -> String {
        let id = self
            .f
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        id.map_or_else(
            || {
                format!(
                    "unidentified ({})",
                    self.f.get("device").and_then(Value::as_str).unwrap_or("?")
                )
            },
            str::to_string,
        )
    }
    /// The operator's position: exact, or snapped to a 1 km grid.
    /// Every field, for "Copy JSON": the operator position rounded unless exact ones are shown.
    pub fn json(&self, exact: bool) -> Value {
        let mut f = self.f.clone();
        for k in ["operator", "home"] {
            if let Some((la, lo)) = self.point(k, exact) {
                f.insert(format!("{k}_lat"), la.into());
                f.insert(format!("{k}_lon"), lo.into());
            }
        }
        Value::Object(f)
    }

    pub fn operator(&self, exact: bool) -> Option<(f64, f64)> {
        self.point("operator", exact)
    }

    /// `operator` or `home` (a DJI drone's take-off point, where its pilot usually stands).
    fn point(&self, k: &str, exact: bool) -> Option<(f64, f64)> {
        let (la, lo) = (self.num(&format!("{k}_lat"))?, self.num(&format!("{k}_lon"))?);
        Some(if exact { (la, lo) } else { round_1km(la, lo) })
    }

    /// Real flight, test broadcast or emergency.
    pub fn flag(&self) -> Flag {
        if sdr_remoteid::is_emergency(&self.f) {
            Flag::Emergency
        } else if sdr_remoteid::is_test(&self.f) {
            Flag::Test
        } else {
            Flag::Real
        }
    }
}

/// How a drone is shown: a real flight, a test broadcast (kept apart) or an emergency (red).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Flag {
    Emergency,
    Real,
    Test,
}

pub(crate) use sdr_remoteid::round_1km;

#[derive(Default)]
pub(crate) struct Drones {
    pub list: BTreeMap<String, Drone>,
    /// "source device" → the key its drone is listed under (its UAS ID once one was heard).
    alias: HashMap<String, String>,
    pub show: bool,
    /// Session only: never saved.
    pub show_operator: bool,
    log: bool,
    salt: RandomState,
    /// Bluetooth LE devices this computer hears: id → (last `ble_device`, app time).
    pub(crate) ble: BTreeMap<String, (Value, f64)>,
    /// Bluetooth popup spam and floods: the rolling windows, and the alerts raised.
    #[cfg(not(target_arch = "wasm32"))]
    spam: sdr_session::blespam::Watch,
    pub(crate) alerts: sdr_session::alerts::Alerts,
    bt_status: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) bt: Option<sdr_bluetooth::Scanner>,
    /// Wi-Fi sensor: hints and FPV links by device, the last channel summary, status.
    hints: BTreeMap<String, (Value, f64)>,
    fpv: BTreeMap<String, (Value, f64)>,
    pub(crate) channels: Value,
    /// App time `channels` arrived.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) channels_at: f64,
    wifi_status: String,
    #[cfg(not(target_arch = "wasm32"))]
    wifi: Option<sdr_wifi::Sensor>,
    #[cfg(target_os = "linux")]
    iface: String,
    #[cfg(target_os = "linux")]
    band: usize,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) gcs: super::mavlink::GroundStation,
}

impl Drones {
    /// Adds a `remote_id` event; true when it is a drone not heard before.
    pub fn observe(&mut self, p: &Value, now: f64) -> bool {
        let src = p["source"].as_str().unwrap_or("?").to_string();
        let sd = format!("{src} {}", p["device"].as_str().unwrap_or("?"));
        let key = match p["id"].as_str().filter(|s| !s.is_empty()) {
            Some(id) => {
                let key = format!("id {id}");
                // Messages heard before the Basic ID (one message per advert) join the drone.
                let old = self.alias.insert(sd.clone(), key.clone()).unwrap_or(sd);
                if old != key
                    && let Some(d) = self.list.remove(&old)
                {
                    self.list.entry(key.clone()).or_insert(d);
                }
                key
            }
            None => self.alias.get(&sd).cloned().unwrap_or(sd),
        };
        let new = !self.list.contains_key(&key);
        if new
            && self.list.len() >= DRONES_MAX
            && let Some(oldest) = self
                .list
                .iter()
                .min_by(|a, b| a.1.seen.total_cmp(&b.1.seen))
                .map(|(k, _)| k.clone())
        {
            self.list.remove(&oldest);
        }
        let d = self.list.entry(key).or_insert_with(|| Drone {
            f: Map::new(),
            sources: BTreeSet::new(),
            seen: now,
            trail: Vec::new(),
        });
        for (k, v) in p
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| *k != "messages")
        {
            d.f.insert(k.clone(), v.clone());
        }
        d.sources.insert(src);
        d.seen = now;
        if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64())
            && d.trail.last() != Some(&(la, lo))
        {
            d.trail.push((la, lo));
            if d.trail.len() > TRAIL_MAX {
                d.trail.remove(0);
            }
        }
        if self.log {
            self.write_log(p);
        }
        new
    }

    /// The log line: operator ID hashed with this session's key, operator and take-off positions rounded.
    fn log_line(&self, p: &Value) -> Value {
        let mut l = p.clone();
        if let Some(id) = p["operator_id"].as_str() {
            l["operator_id"] = json!(format!("hash {:016x}", self.salt.hash_one(id)));
        }
        // Operator and take-off point rounded.
        sdr_remoteid::coarse_operator(&mut l);
        l["time_unix"] = json!(unix_now() as u64);
        l
    }

    fn write_log(&self, p: &Value) {
        let line = self.log_line(p).to_string();
        // The browser has no files to append to; logging is not offered there.
        #[cfg(target_arch = "wasm32")]
        let _ = line;
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::io::Write;
            let Some(dir) = crate::app::config_dir().map(|d| d.join("drones")) else {
                return;
            };
            let path = dir.join(format!("drones-day{}.jsonl", unix_now() as u64 / 86_400));
            let _ = std::fs::create_dir_all(&dir)
                .and_then(|_| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                })
                .and_then(|mut f| writeln!(f, "{line}"));
        }
    }

    /// Deletes drone logs older than [`LOG_DAYS`].
    #[cfg(not(target_arch = "wasm32"))]
    fn prune_logs() {
        let Some(dir) = crate::app::config_dir().map(|d| d.join("drones")) else {
            return;
        };
        let today = unix_now() as u64 / 86_400;
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let day = name
                .strip_prefix("drones-day")
                .and_then(|s| s.strip_suffix(".jsonl"))
                .and_then(|s| s.parse::<u64>().ok());
            if day.is_some_and(|d| d + LOG_DAYS < today) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn fmt(v: Option<f64>, unit: &str, digits: usize) -> String {
    v.map_or("—".into(), |v| format!("{v:.digits$}{unit}"))
}

/// A drone on the map: position, trail, label, heard in the last 15 s, test or emergency.
pub(crate) type MapDrone = ((f64, f64), Vec<(f64, f64)>, String, bool, Flag);

/// What the map draws for drones, and operator positions when shown.
pub(crate) struct MapDrones {
    pub drones: Vec<MapDrone>,
    pub operators: Vec<((f64, f64), String)>,
}

impl App {
    /// A `remote_id` event from any source.
    pub(crate) fn drones_event(&mut self, p: &Value) {
        if self.drones.observe(p, self.now) {
            let name = self
                .drones
                .list
                .values()
                .max_by(|a, b| a.seen.total_cmp(&b.seen))
                .map(Drone::name)
                .unwrap_or_default();
            self.toast(format!("Drone heard: {name}"), false);
        }
    }

    /// Events from this computer's Bluetooth and Wi-Fi sensors (every frame).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn drones_poll(&mut self) {
        let mut events = Vec::new();
        if let Some(s) = &self.drones.bt {
            events.extend(s.poll());
        }
        if let Some(s) = &self.drones.wifi {
            events.extend(s.poll());
        }
        for p in self.drones.gcs.poll() {
            self.drones_event(&p);
        }
        let now = self.now;
        let mut hits = Vec::new();
        for ev in events {
            let d = &mut self.drones;
            let id = || {
                ev.payload["device"]
                    .as_str()
                    .or(ev.payload["id"].as_str())
                    .unwrap_or("?")
                    .to_string()
            };
            match ev.kind.as_str() {
                "remote_id" => {
                    self.drones_event(&ev.payload);
                    self.mcp_event(&sdr_core::Event::Plugin(ev));
                }
                "ble_device" => {
                    let id = id();
                    // To Home Assistant when on; the stable ID is taken out here.
                    let mut ev = ev;
                    let _stable = ev.payload.as_object_mut().and_then(|o| o.remove("stable_id"));
                    #[cfg(not(target_arch = "wasm32"))]
                    let sdr_core::Event::Plugin(ev) = self.mqtt_event(sdr_core::Event::Plugin(ev), _stable.as_ref().and_then(|s| s.as_str())) else { continue };
                    hits.extend(self.drones.spam.add(&ev.payload, now));
                    self.drones.ble.insert(id, (ev.payload, now));
                }
                "wifi_hint" => _ = d.hints.insert(id(), (ev.payload, now)),
                "wifi_fpv" => _ = d.fpv.insert(id(), (ev.payload, now)),
                "wifi_channels" => (d.channels, d.channels_at) = (ev.payload, now),
                "bluetooth_status" => {
                    d.bt_status = ev.payload["message"].as_str().unwrap_or("").into()
                }
                "wifi_status" => {
                    d.wifi_status = ev.payload["message"].as_str().unwrap_or("").into()
                }
                _ => {}
            }
        }
        // Devices gone for 10 minutes are forgotten (overnight the list would only grow).
        self.drones.ble.retain(|_, (_, t)| now - *t < 600.0);
        for h in hits {
            self.attack_alert(h.rule, &h.key, h.level, h.text);
        }
    }

    /// An attack-watch alert: kept in the list and, unless its cooldown holds it back, a notice
    /// (with the alert sound) and an MQTT message.
    #[cfg(not(target_arch = "wasm32"))]
    fn attack_alert(&mut self, rule: &str, key: &str, level: sdr_session::alerts::Level, text: String) {
        if !self.drones.alerts.raise(key, level, text.clone(), self.now) {
            return;
        }
        self.toast(format!("\u{1F6A8}  Bluetooth ({}): {text}", level.name()), false);
        self.mqtt_send(vec![sdr_mqtt::ha::attack_alert(&self.prefs.mqtt.ha.prefix, rule, level.name(), &text)]);
    }

    pub(crate) fn drones_map(&self) -> MapDrones {
        let now = self.now;
        let d = &self.drones;
        MapDrones {
            drones: d
                .list
                .values()
                .filter_map(|x| {
                    Some((
                        x.pos()?,
                        x.trail.clone(),
                        format!(
                            "{}{}\n{}",
                            match x.flag() {
                                Flag::Emergency => "EMERGENCY · ",
                                Flag::Test => "TEST · ",
                                Flag::Real => "",
                            },
                            x.name(),
                            fmt(x.num("height_m"), " m", 0)
                        ),
                        now - x.seen < 15.0,
                        x.flag(),
                    ))
                })
                .collect(),
            operators: if d.show_operator {
                d.list
                    .values()
                    .filter_map(|x| Some((x.operator(true)?, format!("operator of {}", x.name()))))
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    /// The card below "Drones (Remote ID)": the other sensors, privacy, the list.
    pub(crate) fn drones_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Drones: other sensors").strong().size(14.5));
        ui.add(egui::Label::new(RichText::new(RECEIVE_ONLY).small().color(theme::TEXT_DIM)).wrap());
        self.sensor_controls(ui);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} drones heard", self.drones.list.len()))
                    .small()
                    .color(theme::GOOD),
            );
            if ui
                .small_button("Drone list…")
                .on_hover_text("Open the list of drones heard by every source")
                .clicked()
            {
                self.drones.show = true;
            }
        });
    }

    fn sensor_controls(&mut self, ui: &mut egui::Ui) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let salt = self.mqtt_ble_salt();
            let d = &mut self.drones;
            let mut on = d.bt.is_some();
            if ui
                .checkbox(&mut on, "Use this computer's Bluetooth")
                .on_hover_text("Listen for Remote ID with the computer's own Bluetooth (or a USB dongle): no SDR needed. Range is a few hundred metres. Device addresses are never shown: each gets a number for this session.")
                .changed()
            {
                d.bt = on.then(|| sdr_bluetooth::Scanner::start(salt.as_deref()));
                d.bt_status = if on { "Starting…".into() } else { String::new() };
            }
        }
        #[cfg(target_arch = "wasm32")]
        ui.label(
            RichText::new("This computer's Bluetooth and Wi-Fi can be used in the desktop app.")
                .small()
                .color(theme::TEXT_DIM),
        );
        #[cfg(target_os = "linux")]
        {
            let d = &mut self.drones;
            let mut on = d.wifi.is_some();
            ui.horizontal(|ui| {
                let changed = ui
                    .checkbox(&mut on, "Wi-Fi dongle in monitor mode:")
                    .on_hover_text("Remote ID in Wi-Fi beacons and NAN, drone and controller hints, Wi-Fi FPV links and channel use. Needs a dongle that supports monitor mode (e.g. RTL8812AU, MT7612U) already set to monitor mode, permission to capture (root or CAP_NET_RAW) and `iw` for channel hopping.")
                    .changed();
                if d.iface.is_empty() {
                    d.iface = "wlan1".into();
                }
                ui.add_enabled(!on, egui::TextEdit::singleline(&mut d.iface).desired_width(70.0));
                let bands = ["2.4 GHz", "5 GHz", "2.4 + 5 GHz", "channel 6"];
                egui::ComboBox::from_id_salt("wifi_band").selected_text(bands[d.band]).show_ui(ui, |ui| {
                    for (i, b) in bands.iter().enumerate() {
                        ui.selectable_value(&mut d.band, i, *b);
                    }
                });
                if changed {
                    let chans: Vec<u16> = match d.band {
                        0 => sdr_wifi::CHANNELS_24.to_vec(),
                        1 => sdr_wifi::CHANNELS_5.to_vec(),
                        2 => sdr_wifi::CHANNELS_24.iter().chain(&sdr_wifi::CHANNELS_5).copied().collect(),
                        _ => vec![6],
                    };
                    d.wifi = on.then(|| sdr_wifi::Sensor::start(&d.iface, &chans, 250));
                    d.wifi_status = if on { "Starting…".into() } else { String::new() };
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.ground_station_controls(ui);
        #[cfg(not(target_os = "linux"))]
        ui.label(RichText::new("Wi-Fi drone sensing needs Linux.").small().color(theme::TEXT_DIM))
            .on_hover_text("Wi-Fi (Remote ID beacons, FPV links) needs Linux and a dongle in monitor mode. Run RustSDR on a Linux PC or the Raspberry Pi node for that.");
        let d = &mut self.drones;
        for s in [&d.bt_status, &d.wifi_status]
            .into_iter()
            .filter(|s| !s.is_empty())
        {
            ui.label(RichText::new(s).small().color(theme::TEXT_DIM));
        }
        theme::more(ui, "drone settings", |ui| {
            ui.checkbox(&mut d.show_operator, "Show operator positions")
                .on_hover_text("Pilots' positions are personal data. Off: rounded to about 1 km and kept off the map. On: exact, for this session only (never saved).");
            #[cfg(not(target_arch = "wasm32"))]
            if ui
                .checkbox(&mut d.log, "Log drones to a file")
                .on_hover_text("Off unless you switch it on, for this session. Writes what drones send to a file per day in the settings folder (drones/), with operator IDs hashed and operator positions rounded to about 1 km; files older than 30 days are deleted.")
                .changed()
                && d.log
            {
                Drones::prune_logs();
            }
        });
    }

    pub(crate) fn drones_window(&mut self, ctx: &egui::Context) {
        // While the SDR receiver runs, its "decoded" window shows the same list.
        if !self.drones.show || (matches!(self.rig.dec.running, Some("remote_id" | "droneid")) && self.rig.dec.show) {
            return;
        }
        let mut open = true;
        self.managed_window(
            ctx,
            "drones",
            "Drones (Remote ID)",
            &mut open,
            [820.0, 460.0],
            |app, ui| {
                theme::page(ui, "Drones", "Drones heard by any source: an SDR on 2.4 GHz, this computer's Bluetooth or a Wi-Fi dongle.", RECEIVE_ONLY);
                app.sensor_controls(ui);
                ui.separator();
                app.drones_body(ui);
            },
        );
        self.drones.show &= open;
    }

    /// The drone table and what the Wi-Fi and Bluetooth sensors heard.
    pub(crate) fn drones_body(&mut self, ui: &mut egui::Ui) {
        let mut goto = None;
        self.drones_rows(ui, &mut goto);
        if goto.is_some() {
            self.rig.dec.map_goto = goto;
        }
    }

    fn drones_rows(&mut self, ui: &mut egui::Ui, goto: &mut Option<(f64, f64)>) {
        let (now, home) = (self.now, self.prefs.location);
        let mut ack = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(RECEIVE_ONLY).small().color(theme::TEXT_DIM));
            if ui
                .button("Show on the map")
                .on_hover_text("Open the map with the drones' positions and tracks")
                .clicked()
            {
                self.show_map_on(crate::ui::aircraft::MapKind::Drones);
            }
            if ui
                .button("Clear")
                .on_hover_text("Forget the drones heard so far")
                .clicked()
            {
                self.drones.list.clear();
                self.drones.alias.clear();
            }
        });
        let d = &self.drones;
        if d.list.is_empty() {
            ui.label(RichText::new("No drone heard yet. Remote ID reaches a few hundred metres to a few kilometres.").color(theme::TEXT_DIM));
        }
        // Emergencies first, test broadcasts last under their own heading.
        let mut rows: Vec<&Drone> = d.list.values().collect();
        rows.sort_by(|a, b| a.flag().cmp(&b.flag()).then(b.seen.total_cmp(&a.seen)));
        let first_test = rows.iter().position(|x| x.flag() == Flag::Test);
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            if !rows.is_empty() {
                egui::Grid::new("drones").striped(true).num_columns(10).spacing([12.0, 4.0]).show(ui, |ui| {
                    for (h, tip) in [
                        ("Drone", "Serial number or registration (UAS ID); hover for everything it sent"),
                        ("Type", "Aircraft type it declares"),
                        ("Height", "Height above the take-off point (or the ground, if it says so)"),
                        ("Speed", "Ground speed"),
                        ("Heading", "Direction of travel, clockwise from north"),
                        ("Distance", "From your location (Settings › Location)"),
                        ("Seen", "How long ago the last message came; the time is on hover"),
                        ("Heard by", "SDR (HackRF on 2.4 GHz), this computer's Bluetooth, or a Wi-Fi dongle"),
                        ("", ""),
                    ] {
                        ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                    }
                    ui.end_row();
                    for (i, x) in rows.into_iter().enumerate() {
                        if first_test == Some(i) {
                            ui.label(RichText::new("Test broadcasts").small().strong().color(theme::TEXT_DIM))
                                .on_hover_text("Drones whose description or ID says test or simulation: kept apart from real flights");
                            ui.end_row();
                        }
                        let name = RichText::new(x.name()).monospace().strong();
                        let name = match x.flag() {
                            Flag::Emergency => name.color(theme::BAD),
                            Flag::Test => name.color(theme::TEXT_DIM),
                            Flag::Real => name,
                        };
                        ui.label(name).on_hover_text(details(x, d.show_operator));
                        let s = |k: &str| x.f.get(k).and_then(Value::as_str).unwrap_or("—").to_string();
                        // A long type ("helicopter or multirotor") is cut, whole on hover.
                        let kind = s("ua_type");
                        let short = if kind.chars().count() > 14 { format!("{}…", kind.chars().take(13).collect::<String>()) } else { kind.clone() };
                        ui.label(short).on_hover_text(kind);
                        ui.label(fmt(x.num("height_m"), " m", 0));
                        ui.label(fmt(x.num("speed_mps"), " m/s", 1));
                        ui.label(fmt(x.num("track_deg"), "°", 0));
                        let dist = home.zip(x.pos()).map(|(h, p)| super::decoders::distance_km(h, p));
                        ui.label(fmt(dist, " km", 2));
                        ui.label(RichText::new(super::aircraft::ago(now - x.seen)).color(theme::TEXT_DIM)).on_hover_text(crate::ui::decoders::clock(now, x.seen));
                        ui.label(x.sources.iter().cloned().collect::<Vec<_>>().join(", "));
                        ui.horizontal(|ui| {
                            super::decoders::map_button(ui, x.pos(), goto);
                            theme::copy_json(ui, &x.json(d.show_operator));
                        });
                        ui.end_row();
                    }
                });
            }
            if !d.alerts.list.is_empty() {
                let unread = d.alerts.unacked();
                egui::CollapsingHeader::new(format!("Bluetooth attack watch ({} alerts, {unread} unread)", d.alerts.list.len())).id_salt("ble_alerts").default_open(unread > 0).show(ui, |ui| {
                    ui.label(RichText::new("Popup spam and floods seen in this computer's Bluetooth adverts. Devices are counted by hashed keys; no address is shown or kept.").small().color(theme::TEXT_DIM));
                    if ui.small_button("Acknowledge all").on_hover_text("Mark them read; they stay listed").clicked() {
                        ack = true;
                    }
                    for a in d.alerts.list.iter().rev().take(200) {
                        let text = RichText::new(format!("{}  {:<8}  {}", crate::ui::decoders::clock(now, a.at), a.level.name(), a.text));
                        let bad = a.level >= sdr_session::alerts::Level::High;
                        ui.label(match (a.acked, bad) {
                            (true, _) => text.color(theme::TEXT_DIM),
                            (false, true) => text.strong().color(theme::BAD),
                            (false, false) => text.strong(),
                        });
                    }
                });
            }
            for (title, map, what) in [
                ("Wi-Fi FPV links", &d.fpv, "Injected broadcast video links (wfb-ng/OpenIPC-like): presence, channel, signal and packet rate only; the video is encrypted and not read."),
                ("Wi-Fi drone and controller hints", &d.hints, "From maker prefixes and network names, which can be spoofed: hints, not proof."),
                ("Bluetooth LE devices (this computer)", &d.ble, "Addresses are never shown: each device gets a number for this session."),
            ] {
                if map.is_empty() {
                    continue;
                }
                egui::CollapsingHeader::new(format!("{title} ({})", map.len())).id_salt(title).show(ui, |ui| {
                    ui.label(RichText::new(what).small().color(theme::TEXT_DIM));
                    for (id, (p, t)) in map.iter().rev() {
                        ui.label(format!("{id:<10} {}  ·  {}", summary(p), crate::ui::decoders::clock(now, *t)));
                    }
                });
            }
            if let Some(ch) = d.channels["channels"].as_array().filter(|c| !c.is_empty()) {
                egui::CollapsingHeader::new("Wi-Fi channel use").id_salt("wifi_channels").show(ui, |ui| {
                    for c in ch {
                        ui.label(format!(
                            "channel {:>3}: {:>5.0} frames/s from {} transmitters",
                            c["channel"].as_u64().unwrap_or(0),
                            c["frames_per_s"].as_f64().unwrap_or(0.0),
                            c["devices"].as_u64().unwrap_or(0)
                        ));
                    }
                });
            }
        });
        if ack {
            self.drones.alerts.ack_all();
        }
    }
}

/// One line for a BLE device, Wi-Fi hint or FPV link.
fn summary(p: &Value) -> String {
    let mut s = Vec::new();
    for k in ["name", "maker", "ssid", "company", "by"] {
        if let Some(v) = p[k].as_str() {
            s.push(v.to_string());
        }
    }
    if let Some(c) = p["channel"].as_u64() {
        s.push(format!("channel {c}"));
    }
    if let Some(r) = p["packets_per_s"].as_f64() {
        s.push(format!("{r:.0} packets/s"));
    }
    if p["remote_id"] == true {
        s.push("Remote ID".into());
    }
    if let Some(r) = p["rssi_dbm"].as_i64() {
        s.push(format!("{r} dBm"));
    }
    s.join(" · ")
}

/// Everything a drone sent, for the hover text.
fn details(x: &Drone, exact: bool) -> String {
    let mut l = Vec::new();
    for (k, label) in [
        ("id_type", "ID type"),
        ("status", "Status"),
        ("self_id", "Description"),
        ("operator_id", "Operator ID"),
        ("category", "EU category"),
        ("class", "EU class"),
        ("transport", "Heard over"),
        ("battery", "Battery"),
        ("gps", "GPS"),
        ("attitude", "Attitude"),
    ] {
        if let Some(v) = x.f.get(k).and_then(Value::as_str) {
            l.push(format!("{label}: {v}"));
        }
    }
    if let Some((la, lo)) = x.pos() {
        l.push(format!("Position: {la:.5}, {lo:.5}"));
    }
    for (k, label) in [
        ("alt_geo_m", "Altitude (GNSS)"),
        ("alt_baro_m", "Altitude (pressure)"),
        ("vspeed_mps", "Climb (m/s)"),
        ("rssi_dbm", "Signal (dBm)"),
    ] {
        if let Some(v) = x.num(k) {
            l.push(format!("{label}: {v:.1}"));
        }
    }
    if let Some((la, lo)) = x.operator(exact) {
        let how = if exact {
            ""
        } else {
            " (rounded to ~1 km; Show operator positions for the exact one)"
        };
        l.push(format!("Operator: {la:.4}, {lo:.4}{how}"));
    }
    if let Some((la, lo)) = x.point("home", exact) {
        l.push(format!("Take-off point: {la:.4}, {lo:.4}{}", if exact { "" } else { " (rounded)" }));
    }
    l.join("\n")
}

/// Drones (magenta, with their track) and, when shown, operators on the map.
pub(crate) fn paint(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, m: &MapDrones) {
    let col = Color32::from_rgb(220, 70, 220);
    let red = Color32::from_rgb(230, 30, 30);
    for (p, trail, label, fresh, flag) in &m.drones {
        // An emergency's path in red and wider; a test broadcast's faint.
        let (trail_stroke, live) = match flag {
            Flag::Emergency => (Stroke::new(3.0, red), red),
            Flag::Test => (Stroke::new(1.0, Color32::from_gray(150)), Color32::from_rgb(150, 150, 200)),
            Flag::Real => (Stroke::new(1.5, col.linear_multiply(0.6)), col),
        };
        if trail.len() > 1 {
            painter.add(egui::Shape::line(trail.iter().map(|(la, lo)| pt(*la, *lo)).collect(), trail_stroke));
        }
        let c = pt(p.0, p.1);
        let fill = if *fresh || *flag == Flag::Emergency { live } else { Color32::from_gray(150) };
        painter.add(egui::Shape::convex_polygon(
            [
                Vec2::new(0.0, -7.0),
                Vec2::new(7.0, 0.0),
                Vec2::new(0.0, 7.0),
                Vec2::new(-7.0, 0.0),
            ]
            .map(|v| c + v)
            .to_vec(),
            fill,
            Stroke::new(1.0, Color32::BLACK),
        ));
        let galley = painter.layout_no_wrap(
            label.clone(),
            egui::FontId::proportional(11.5),
            Color32::BLACK,
        );
        let at = c + Vec2::new(10.0, -6.0);
        painter.rect_filled(
            egui::Rect::from_min_size(at, galley.size()).expand(3.0),
            0.0,
            Color32::from_white_alpha(215),
        );
        painter.galley(at, galley, Color32::BLACK);
    }
    for (p, label) in &m.operators {
        let c = pt(p.0, p.1);
        painter.circle_filled(c, 5.0, Color32::from_rgb(255, 140, 0));
        painter.circle_stroke(c, 5.0, Stroke::new(1.0, Color32::BLACK));
        painter.text(
            c + Vec2::new(8.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(11.0),
            Color32::BLACK,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_join_their_drone_and_operators_are_rounded() {
        let mut d = Drones::default();
        // A position first (BLE legacy sends one message per advert), then the Basic ID.
        assert!(d.observe(
            &json!({ "source": "SDR", "device": "device #1", "lat": 55.7, "lon": 12.6 }),
            1.0
        ));
        assert!(!d.observe(
            &json!({ "source": "SDR", "device": "device #1", "id": "SN1" }),
            2.0
        ));
        assert!(!d.observe(&json!({ "source": "SDR", "device": "device #1", "lat": 55.701, "lon": 12.6, "operator_lat": 55.6789, "operator_lon": 12.5432, "operator_id": "OP-9" }), 3.0));
        assert!(!d.observe(
            &json!({ "source": "Bluetooth", "device": "BT #4", "id": "SN1" }),
            4.0
        ));
        assert_eq!(d.list.len(), 1);
        let x = &d.list["id SN1"];
        assert_eq!(
            (x.trail.len(), x.sources.len(), x.name()),
            (2, 2, "SN1".to_string())
        );
        let (la, lo) = x.operator(false).unwrap();
        assert!(
            (la - 55.6789).abs() < 0.01
                && (lo - 12.5432).abs() < 0.01
                && (la, lo) != (55.6789, 12.5432)
        );
        assert_eq!(x.operator(true), Some((55.6789, 12.5432)));
        // A DJI take-off point is rounded like the operator.
        d.observe(&json!({ "source": "SDR", "device": "DJI device #1", "id": "DJI device #1", "home_lat": 55.6789, "home_lon": 12.5432 }), 5.0);
        let h = d.list["id DJI device #1"].json(false);
        assert!(h["home_lat"] != 55.6789 && (h["home_lat"].as_f64().unwrap() - 55.6789).abs() < 0.01);
        let line = d.log_line(
            &json!({ "operator_id": "OP-9", "operator_lat": 55.6789, "operator_lon": 12.5432 }),
        );
        assert!(!line.to_string().contains("OP-9") && line["operator_lat"] != 55.6789);
    }
}
