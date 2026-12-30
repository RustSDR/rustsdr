//! IoT devices: the user's own MQTT switches and sensors (Tasmota, Shelly, Zigbee2MQTT, Home
//! Assistant MQTT switches) over the broker of Settings › Network. A command goes out only when
//! its button is clicked: no rules, no schedules. Desktop only, as MQTT is.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, TextEdit};
use std::collections::HashMap;

/// A switch (command topic set) or a sensor (state topic and unit only). Saved with the MQTT settings.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Device {
    pub name: String,
    /// Empty for a sensor.
    pub command: String,
    pub on: String,
    pub off: String,
    /// Optional for a switch; its last payload is shown.
    pub state: String,
    pub unit: String,
}

impl Default for Device {
    fn default() -> Self {
        Self { name: String::new(), command: String::new(), on: "ON".into(), off: "OFF".into(), state: String::new(), unit: String::new() }
    }
}

#[derive(Default)]
pub(crate) struct Iot {
    pub(crate) show: bool,
    /// Last payload and app time per state topic.
    last: HashMap<String, (String, f64)>,
    draft: Device,
    sensor: bool,
}

const HINT: &str = "Publishes only when you click it: nothing is sent automatically, there are no rules and no schedules.";

impl App {
    pub(crate) fn iot_window(&mut self, ctx: &egui::Context) {
        let topics = {
            let mut t: Vec<String> = self.prefs.mqtt.iot.iter().map(|d| d.state.trim().to_string()).filter(|t| !t.is_empty()).collect();
            t.sort();
            t.dedup();
            t
        };
        let now = self.now;
        for (topic, payload) in self.mqtt.listen(topics) {
            self.iot.last.insert(topic, (payload, now));
        }
        if !self.iot.show {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "iot", "🏠  IoT devices", &mut open, [640.0, 420.0], |app, ui| app.iot_body(ui));
        self.iot.show = open;
    }

    fn iot_body(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Switch your own MQTT devices (Tasmota, Shelly, Zigbee2MQTT, Home Assistant MQTT switches) and read sensors, over the broker set in Settings › Network › Home Assistant.").small().color(theme::TEXT_DIM));
        let connected = match self.mqtt.state() {
            None => {
                ui.label(RichText::new("MQTT is off: tick Send detected devices in Settings › Network › Home Assistant to connect.").color(theme::WARN));
                false
            }
            Some(s) if !s.connected => {
                ui.label(RichText::new("Not connected to the broker.").color(theme::WARN));
                false
            }
            Some(_) => true,
        };
        let now = self.now;
        let (mut send, mut remove) = (None, None);
        egui::Grid::new("iot").num_columns(4).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
            for (i, d) in self.prefs.mqtt.iot.iter().enumerate() {
                ui.label(&d.name).on_hover_text([d.command.as_str(), d.state.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · "));
                match self.iot.last.get(d.state.trim()) {
                    Some((v, t)) => ui.label(format!("{v} {} · {}", d.unit, super::decoders::clock(now, *t))),
                    None if d.state.trim().is_empty() => ui.label(""),
                    None => ui.label(RichText::new("no reading yet").color(theme::TEXT_DIM)),
                };
                ui.horizontal(|ui| {
                    if !d.command.is_empty() {
                        for (label, payload) in [("On", &d.on), ("Off", &d.off)] {
                            if ui.add_enabled(connected, egui::Button::new(label)).on_hover_text(format!("Publish {payload} to {}. {HINT}", d.command)).on_disabled_hover_text("Not connected to the broker").clicked() {
                                send = Some((d.command.clone(), payload.clone()));
                            }
                        }
                    }
                });
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some((topic, payload)) = send {
            self.mqtt_send(vec![sdr_mqtt::ha::Msg { topic, payload, retain: false }]);
        }
        if let Some(i) = remove {
            self.prefs.mqtt.iot.remove(i);
            self.save_prefs();
        }

        theme::section(ui, "Add");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.iot.sensor, false, "Switch");
            ui.selectable_value(&mut self.iot.sensor, true, "Sensor");
        });
        let sensor = self.iot.sensor;
        let d = &mut self.iot.draft;
        egui::Grid::new("iot_add").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Name");
            theme::named(ui.add(TextEdit::singleline(&mut d.name).hint_text("Desk lamp").desired_width(220.0)), "Device name");
            ui.end_row();
            if !sensor {
                ui.label("Command");
                theme::named(ui.add(TextEdit::singleline(&mut d.command).hint_text("cmnd/lamp/POWER").desired_width(220.0)), "Command topic");
                ui.end_row();
                ui.label("On / Off payloads");
                ui.horizontal(|ui| {
                    theme::named(ui.add(TextEdit::singleline(&mut d.on).desired_width(80.0)), "On payload");
                    theme::named(ui.add(TextEdit::singleline(&mut d.off).desired_width(80.0)), "Off payload");
                });
                ui.end_row();
            }
            ui.label(if sensor { "State topic" } else { "State topic (optional)" });
            ui.add(TextEdit::singleline(&mut d.state).hint_text(if sensor { "home/hall/temperature" } else { "stat/lamp/POWER" }).desired_width(220.0))
                .on_hover_text("Its last message is shown live; the exact topic, no + or # wildcards");
            ui.end_row();
            if sensor {
                ui.label("Unit");
                ui.add(TextEdit::singleline(&mut d.unit).hint_text("°C").desired_width(80.0));
                ui.end_row();
            }
        });
        let ok = !d.name.trim().is_empty() && if sensor { !d.state.trim().is_empty() } else { !d.command.trim().is_empty() };
        if ui.add_enabled(ok, egui::Button::new("Add device")).on_hover_text(HINT).clicked() {
            let mut d = std::mem::take(d);
            for s in [&mut d.name, &mut d.command, &mut d.state, &mut d.unit] {
                *s = s.trim().to_string();
            }
            if sensor {
                (d.command, d.on, d.off) = Default::default();
            } else {
                d.unit.clear();
            }
            self.prefs.mqtt.iot.push(d);
            self.save_prefs();
        }
    }
}
