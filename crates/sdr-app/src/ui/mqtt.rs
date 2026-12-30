//! Home Assistant over MQTT (Settings › Network): decoded devices become Home Assistant devices.
//! Off by default; nothing connects until "Send detected devices" is ticked. What may be sent and
//! how lives in `sdr_mqtt::ha`; this file is the switch, the device list, the hook on events and
//! the feed of aircraft and drones.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Event;
use sdr_mqtt::ha::Bridge;
use super::keys::{SALT, random_hex};

/// Where the broker password is kept (the secrets file).
const PASSWORD: &str = "mqtt:password";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct MqttPrefs {
    pub on: bool,
    pub broker: String,
    pub user: String,
    /// Connect over TLS (port 8883 unless the broker says otherwise).
    pub tls: bool,
    /// The broker's CA certificate (PEM) for TLS; empty: the system's root certificates.
    pub ca_file: String,
    pub ha: Bridge,
    /// Also send 433/868 MHz OOK bursts no decoder recognised as raw timings (`<prefix>/rf/raw`).
    pub raw: bool,
    /// … and the bursts of decoded devices too.
    pub raw_all: bool,
    /// Also aircraft (ADS-B) and drones (Remote ID), as trackers on Home Assistant's map.
    pub aircraft: bool,
    /// The IoT panel's switches and sensors.
    pub iot: Vec<super::iot::Device>,
}

impl Default for MqttPrefs {
    fn default() -> Self {
        Self { on: false, broker: "homeassistant.local".into(), user: String::new(), tls: false, ca_file: String::new(), ha: Bridge::default(), raw: false, raw_all: false, aircraft: false, iot: Vec::new() }
    }
}

#[derive(Default)]
pub(crate) struct Mqtt {
    link: Option<sdr_mqtt::Link>,
    /// Connects seen so far; a new one means configs go out again.
    connects: u32,
    /// App time aircraft and drones were last sent.
    tracked_at: f64,
    /// The topics the current link listens on.
    subscribed: Vec<String>,
}

impl Mqtt {
    /// The link's state, for the Connections tab; `None` when not connecting.
    pub(crate) fn state(&self) -> Option<sdr_mqtt::State> {
        self.link.as_ref().map(|l| l.state())
    }

    /// Listens on `topics` (the IoT panel's state topics); returns what arrived since the last call.
    pub(crate) fn listen(&mut self, topics: Vec<String>) -> Vec<(String, String)> {
        let Some(link) = &self.link else { return Vec::new() };
        if topics != self.subscribed {
            link.subscribe(topics.clone());
            self.subscribed = topics;
        }
        link.incoming().collect()
    }

    /// The link, once a (re)connect since the last call has made every config go out again.
    pub(crate) fn link(&mut self, ha: &mut Bridge) -> Option<&sdr_mqtt::Link> {
        let link = self.link.as_ref()?;
        let connects = link.state().connects;
        if connects != self.connects {
            self.connects = connects;
            ha.reconnected();
        }
        Some(link)
    }
}

impl App {
    /// Connects or disconnects to match the switch. Errors are shown and the switch turned off.
    pub(crate) fn apply_mqtt(&mut self) {
        if !self.prefs.mqtt.on {
            self.mqtt.link = None;
            return;
        }
        if self.mqtt.link.is_some() {
            return;
        }
        match self.start_mqtt() {
            Ok(link) => {
                self.mqtt.link = Some(link);
                self.mqtt.connects = 0;
                self.mqtt.subscribed.clear();
                self.prefs.mqtt.ha.reconnected();
            }
            Err(e) => {
                self.prefs.mqtt.on = false;
                self.error(format!("Home Assistant (MQTT): {e}"));
            }
        }
    }

    fn start_mqtt(&mut self) -> Result<sdr_mqtt::Link, String> {
        if self.prefs.mqtt.ha.station.is_empty() {
            self.prefs.mqtt.ha.station = format!("rustsdr_{}", random_hex(4)?);
        }
        self.install_salt()?;
        let p = &self.prefs.mqtt;
        let ctx = self.ctx.clone();
        let ca = p.ca_file.trim();
        let ca = if ca.is_empty() { None } else { Some(std::fs::read(ca).map_err(|e| format!("cannot read the CA file {ca}: {e}"))?) };
        let conn = sdr_mqtt::Conn {
            broker: &p.broker,
            user: p.user.trim(),
            password: self.ai_keys.get(PASSWORD).map_or("", String::as_str),
            tls: p.tls.then_some(ca),
        };
        sdr_mqtt::Link::start(
            conn,
            &p.ha.station.replace('_', "-"),
            &p.ha.status_topic(),
            p.ha.birth(),
            move || ctx.request_repaint(),
        )
    }

    /// The salt for the Bluetooth, ANT, nRF24 and home automation decoders' stable device IDs, while devices are sent.
    pub(crate) fn mqtt_ble_salt(&self) -> Option<String> {
        self.prefs.mqtt.on.then(|| self.ai_keys.get(SALT).cloned()).flatten()
    }

    /// Every event passes here first, its stable ID already taken out (`App::apply`): device
    /// readings are sent when on.
    pub(crate) fn mqtt_event(&mut self, ev: Event, stable: Option<&str>) -> Event {
        let Event::Plugin(p) = &ev else { return ev };
        let Some(link) = &self.mqtt.link else { return ev };
        let pr = &self.prefs.mqtt;
        if pr.raw && (p.kind == "ism_raw" || pr.raw_all && p.kind == "ism")
            && let Some(dial) = self.decoder_dial()
            && let Some(m) = sdr_mqtt::ha::raw_signal(&pr.ha.prefix, &p.payload, dial + p.payload["freq_hz"].as_f64().unwrap_or(0.0))
        {
            link.send(vec![m]);
        }
        // A SAME/EAS alert is a public broadcast, not a device: it goes straight to its own topic.
        if p.kind == "same"
            && let Some(m) = sdr_mqtt::ha::eas_alert(&pr.ha.prefix, &p.payload)
        {
            link.send(vec![m]);
        }
        // An ACARS/VDL2/HFDL message whose text trips an alert keyword: its own topic, like SAME.
        if matches!(p.kind.as_str(), "acars" | "hfdl")
            && self.prefs.acars_alerts.on
            && let Some(text) = p.payload["text"].as_str()
            && let Some(word) = sdr_ch_acars::message::alert_keyword(text, self.prefs.acars_alerts.words.split(',').map(str::trim))
        {
            link.send(vec![sdr_mqtt::ha::acars_alert(&pr.ha.prefix, &p.payload, word)]);
        }
        // Remote ID is not here: one message per advert, so drones go from the drone list (`mqtt_poll`).
        if !matches!(p.kind.as_str(), "ism" | "zwave" | "wmbus" | "ble_adv" | "ble_device" | "zigbee" | "ant" | "nrf24" | "badger_orion" | "homeauto") {
            return ev;
        }
        let ha = &mut self.prefs.mqtt.ha;
        if let Some(link) = self.mqtt.link(ha) {
            link.send(ha.on_event(&p.kind, &p.payload, stable, self.now));
        }
        ev
    }

    /// Sends ready-made messages if the broker is connected; a no-op otherwise.
    pub(crate) fn mqtt_send(&self, msgs: Vec<sdr_mqtt::ha::Msg>) {
        if let Some(link) = &self.mqtt.link {
            link.send(msgs);
        }
    }

    /// A balloon burst (once per balloon, when it is noticed): its own message while connected.
    pub(crate) fn mqtt_sonde_burst(&mut self, key: &str) {
        let s = &self.rig.dec.sonde;
        let (Some(link), Some(top)) = (&self.mqtt.link, s.bursts.get(key)) else { return };
        let p = s.heard.get(key).map_or(&serde_json::Value::Null, |h| &h.1);
        link.send(vec![sonde_burst(&self.prefs.mqtt.ha.prefix, key, p, top)]);
    }

    /// Every 10 s, when aircraft are sent too: each aircraft, drone and radiosonde heard in the last minute.
    pub(crate) fn mqtt_poll(&mut self) {
        let now = self.now;
        if !self.prefs.mqtt.aircraft || self.mqtt.link.is_none() || now - self.mqtt.tracked_at < 10.0 {
            return;
        }
        self.mqtt.tracked_at = now;
        let mut devices: Vec<_> = self.rig.aircraft.values().filter(|p| now - p.seen < 60.0)
            .filter_map(|p| sdr_mqtt::ha::aircraft(&serde_json::to_value(&p.a).ok()?))
            .collect();
        // The operator's position as the app shows it: rounded unless "Show operator positions" is on.
        let exact = self.drones.show_operator;
        devices.extend(self.drones.list.values().filter(|d| now - d.seen < 60.0).filter_map(|d| sdr_mqtt::ha::drone(&d.json(exact))));
        devices.extend(self.rig.dec.sonde.heard.values().filter(|(t, _)| now - t < 60.0).filter_map(|(_, p)| sdr_mqtt::ha::balloon(p)));
        let ha = &mut self.prefs.mqtt.ha;
        if let Some(link) = self.mqtt.link(ha) {
            link.send(devices.into_iter().flat_map(|d| ha.send(d, now)).collect());
        }
    }

    pub(crate) fn mqtt_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Home Assistant (MQTT)", "Sends the devices the decoders read to an MQTT broker, where Home Assistant finds them by itself: 433/868 MHz sensors and tyre sensors, meters you hold the key for, Bluetooth devices from the SDR or this computer's own Bluetooth (sensors, scales, heart-rate straps, and tags, trackers, phones and watches by their signal level), ANT+ sports sensors, MySensors nodes, MAX!, Homematic, KNX RF and PCA 301 devices; aircraft, drones and weather balloons if you tick them below. Phones change their Bluetooth address every few minutes, so each one turns up as a new device: deny or forget those. The presence counter is not sent.") {
            return;
        }
        ui.label(RichText::new("Sends the devices the decoders hear to Home Assistant.").color(theme::TEXT_DIM));
        let on = self.mqtt.link.is_some();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Broker");
            ui.add_enabled(!on, egui::TextEdit::singleline(&mut self.prefs.mqtt.broker).hint_text("homeassistant.local:1883").desired_width(220.0))
                .on_hover_text("The MQTT broker's address, with :port if not 1883 (8883 with TLS). Home Assistant's Mosquitto add-on listens on homeassistant.local:1883, and on 8883 once you give it a certificate.")
                .on_disabled_hover_text("Turn sending off to change the connection");
        });
        theme::more(ui, "connection settings", |ui| {
            egui::Grid::new("mqtt").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                let p = &mut self.prefs.mqtt;
                ui.label("");
                ui.add_enabled(!on, egui::Checkbox::new(&mut p.tls, "Use TLS"))
                    .on_hover_text("Encrypt the connection and check the broker's certificate, for a broker outside your home network or a network you do not trust")
                    .on_disabled_hover_text("Turn sending off to change the connection");
                ui.end_row();
                if p.tls {
                    ui.label("CA file");
                    ui.add_enabled(!on, egui::TextEdit::singleline(&mut p.ca_file).hint_text("empty: the system's certificates").desired_width(220.0))
                        .on_hover_text("Path to the broker's CA certificate (PEM), for a broker with a self-signed certificate. Leave empty for a certificate from a public authority.")
                        .on_disabled_hover_text("Turn sending off to change the connection");
                    ui.end_row();
                }
                ui.label("User");
                ui.add_enabled(!on, egui::TextEdit::singleline(&mut p.user).desired_width(220.0)).on_disabled_hover_text("Turn sending off to change the connection");
                ui.end_row();
                ui.label("Password");
                let mut pass = self.ai_keys.get(PASSWORD).cloned().unwrap_or_default();
                if ui
                    .add_enabled(!on, egui::TextEdit::singleline(&mut pass).password(true).desired_width(220.0))
                    .on_hover_text("Kept with the other secrets on this computer")
                    .on_disabled_hover_text("Turn sending off to change the connection")
                    .changed()
                {
                    self.ai_keys.insert(PASSWORD.into(), pass);
                    if self.save_secrets().is_err() {
                        self.error("Could not save the MQTT password");
                    }
                }
                ui.end_row();
                let p = &mut self.prefs.mqtt;
                ui.label("Topic prefix");
                ui.add_enabled(!on, egui::TextEdit::singleline(&mut p.ha.prefix).hint_text("rustsdr").desired_width(220.0))
                    .on_hover_text("Readings go to <prefix>/<protocol>/<channel>/<id> as JSON")
                    .on_disabled_hover_text("Turn sending off to change the connection");
                ui.end_row();
            });
        });
        if ui
            .checkbox(&mut self.prefs.mqtt.on, "Send detected devices")
            .on_hover_text("Connects to the broker and sends decoded devices. For the first 30 minutes new devices are announced to Home Assistant; after that only those already sent or allowed below. Bluetooth, ANT, nRF24 and 868 MHz home automation devices need their decoder (or this computer's Bluetooth) started after this is ticked.")
            .changed()
        {
            changed = true;
            if self.prefs.mqtt.on {
                self.prefs.mqtt.ha.open_window(self.now);
                if self.prefs.mqtt.ha.prefix.trim().is_empty() {
                    self.prefs.mqtt.ha.prefix = "rustsdr".into();
                }
            }
        }
        ui.checkbox(&mut self.prefs.mqtt.aircraft, "Also send aircraft, drones and balloons")
            .on_hover_text("Every 10 s, each aircraft (ADS-B decoder), drone (Remote ID) and weather balloon (radiosonde decoder) heard in the last minute goes to Home Assistant as a tracker on its map, with altitude and speed sensors (and a balloon's weather readings), by its ICAO address, UAS ID or sonde serial (all broadcast so anyone can tell what it is). A drone operator's position goes along when the drone sends one, rounded to about 1 km unless Show operator positions is on. Off by default: a busy sky is hundreds of devices, and in a discovery window every one of them is announced.");
        ui.horizontal(|ui| {
            let p = &mut self.prefs.mqtt;
            ui.checkbox(&mut p.raw, "Also send raw 433/868 MHz signals")
                .on_hover_text("OOK bursts no decoder recognised go to <prefix>/rf/raw as Home Assistant radio_frequency timings (signed µs, gaps negative), with frequency and level. Home Assistant's own radio_frequency receivers come from ESPHome or Broadlink adapters; this topic is for your automations or a future MQTT receiver.");
            ui.add_enabled(p.raw, egui::Checkbox::new(&mut p.raw_all, "decoded ones too"))
                .on_hover_text("Also the bursts of devices a decoder read");
        });
        if changed {
            self.apply_mqtt();
        }
        let Some(link) = &self.mqtt.link else { return };
        let s = link.state();
        let (text, colour) = match (s.connected, s.error) {
            (true, _) => (format!("Connected to {}", self.prefs.mqtt.broker), theme::GOOD),
            (false, Some(e)) => (format!("Not connected: {e} (retrying)"), theme::WARN),
            (false, None) => ("Connecting…".into(), theme::TEXT_DIM),
        };
        ui.label(RichText::new(text).small().color(colour));
        let now = self.now;
        let ha = &mut self.prefs.mqtt.ha;
        ui.horizontal(|ui| {
            let left = ha.window_left(now);
            if left > 0.0 {
                ui.label(RichText::new(format!("New devices are announced for {:.0} more min", (left / 60.0).ceil())).small());
            } else {
                ui.label(RichText::new("New devices are held below until you allow them").small().color(theme::TEXT_DIM));
            }
            if ui.small_button("Announce new devices for 30 min").on_hover_text("Every device heard in the next 30 minutes is sent to Home Assistant (a neighbour's too: deny those below)").clicked() {
                ha.open_window(now);
            }
        });
        let mut out = Vec::new();
        if !ha.devices.is_empty() {
            ui.label(RichText::new("Sent").strong());
            for key in ha.devices.keys().cloned().collect::<Vec<_>>() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&key).monospace().small());
                    if ui.small_button("Forget").on_hover_text("Remove it from Home Assistant; it comes back if heard in a discovery window").clicked() {
                        out.extend(ha.forget(&key));
                    }
                    if ui.small_button("Deny").on_hover_text("Remove it from Home Assistant and never send it again").clicked() {
                        out.extend(ha.deny(&key));
                    }
                });
            }
        }
        if !ha.held.is_empty() {
            ui.label(RichText::new("Heard, not sent").strong());
            let mut held: Vec<(String, String, f64)> = ha.held.iter().map(|(k, (d, t))| (k.clone(), d.name.clone(), *t)).collect();
            held.sort_by(|a, b| b.2.total_cmp(&a.2));
            for (key, name, _) in held.into_iter().take(50) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&name).small()).on_hover_text(&key);
                    if ui.small_button("Allow").on_hover_text("Send it to Home Assistant from its next reading").clicked() {
                        ha.allow(&key);
                    }
                    if ui.small_button("Deny").on_hover_text("Never send it").clicked() {
                        out.extend(ha.deny(&key));
                    }
                    for old in ha.relink_candidates(&key, now) {
                        if ui.small_button(format!("Same as {old}")).on_hover_text("A new ID after a battery change: keep sending it as the device it replaces, with the same entities in Home Assistant").clicked() {
                            ha.relink(&key, &old);
                        }
                    }
                });
            }
        }
        if !ha.denied.is_empty() {
            ui.collapsing(format!("Denied ({})", ha.denied.len()), |ui| {
                for key in ha.denied.clone() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&key).monospace().small());
                        if ui.small_button("Allow").clicked() {
                            ha.allow(&key);
                        }
                    });
                }
            });
        }
        link.send(out);
    }
}

/// A burst on `<prefix>/sonde/burst`, not retained: an event, not a device, so no discovery config
/// (as raw signals). `p` is the balloon's latest frame, for its model and serial.
fn sonde_burst(prefix: &str, key: &str, p: &serde_json::Value, top: &super::sonde::Level) -> sdr_mqtt::ha::Msg {
    let mut m = serde_json::json!({ "kind": "sonde_burst", "name": key, "model": p["model"], "serial": p["serial"], "alt_m": top.alt,
        "lat": top.pos.map(|p| p.0), "lon": top.pos.map(|p| p.1), "time_utc": top.time });
    if let Some(o) = m.as_object_mut() {
        o.retain(|_, v| !v.is_null());
    }
    sdr_mqtt::ha::Msg { topic: format!("{prefix}/sonde/burst"), payload: m.to_string(), retain: false }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_burst_is_one_message_with_where_and_when() {
        let top = crate::ui::sonde::Level { alt: 31_000.0, pos: Some((55.002, 12.0)), time: Some("2024-01-01T12:02:00Z".into()), ..Default::default() };
        let p = serde_json::json!({ "model": "RS41", "serial": "S1" });
        let m = super::sonde_burst("rustsdr", "RS41 S1", &p, &top);
        assert_eq!((m.topic.as_str(), m.retain), ("rustsdr/sonde/burst", false));
        let v: serde_json::Value = serde_json::from_str(&m.payload).unwrap();
        assert_eq!(v, serde_json::json!({ "kind": "sonde_burst", "name": "RS41 S1", "model": "RS41", "serial": "S1", "alt_m": 31_000.0, "lat": 55.002, "lon": 12.0, "time_utc": "2024-01-01T12:02:00Z" }));
        // No fix or time at the top: those are left out.
        let bare = super::sonde_burst("x", "DFM 1", &serde_json::Value::Null, &crate::ui::sonde::Level { alt: 20_000.0, ..Default::default() });
        assert_eq!(serde_json::from_str::<serde_json::Value>(&bare.payload).unwrap(), serde_json::json!({ "kind": "sonde_burst", "name": "DFM 1", "alt_m": 20_000.0 }));
    }
}
