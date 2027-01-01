//! The Radar tab's HLK-LD2450 page: a 24 GHz radar sensor on a USB serial adapter (256000 baud),
//! its up to three targets in a plan view with the sensor's coverage wedge and their trails, the
//! last frame as JSON, and each frame to MQTT (at most twice a second). Receive only: the sensor
//! transmits on its own, RustSDR only reads its reports. Frames: `sdr_radar::ld2450`.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use sdr_radar::ld2450::{self, Parser, Target};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Trail points kept per target slot (about 5 s at the sensor's 10 frames a second).
const TRAIL: usize = 50;

enum Msg {
    Frame(Vec<Target>, Vec<u8>),
    Error(String),
}

#[derive(Default)]
pub(crate) struct Ld2450 {
    port: String,
    rx: Option<Receiver<Msg>>,
    stop: Arc<AtomicBool>,
    targets: Vec<Target>,
    trails: [VecDeque<(f32, f32)>; 3],
    last: Value,
    frames: u64,
    status: String,
    /// Draw the plan view turned 90° (the sensor facing right), for a sensor mounted on its side.
    rotate: bool,
    sent: f64,
}

/// Reads the port until `stop` is set or it fails.
fn reader(name: String, stop: Arc<AtomicBool>, tx: std::sync::mpsc::Sender<Msg>) {
    let mut port = match serialport::new(&name, ld2450::BAUD).timeout(Duration::from_millis(100)).open() {
        Ok(p) => p,
        Err(e) => {
            let _ = tx.send(Msg::Error(format!("Could not open {name}: {e}")));
            return;
        }
    };
    let (mut parser, mut buf) = (Parser::default(), [0u8; 256]);
    while !stop.load(Ordering::Relaxed) {
        match port.read(&mut buf) {
            Ok(n) => {
                for (t, raw) in parser.push(&buf[..n]) {
                    if tx.send(Msg::Frame(t, raw)).is_err() {
                        return;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => {
                let _ = tx.send(Msg::Error(format!("{name} failed (unplugged?): {e}")));
                return;
            }
        }
    }
}

impl Ld2450 {
    fn connect(&mut self) {
        let (tx, rx) = channel();
        self.stop = Arc::new(AtomicBool::new(false));
        let (name, stop) = (self.port.clone(), self.stop.clone());
        std::thread::spawn(move || reader(name, stop, tx));
        self.rx = Some(rx);
        self.status = "Waiting for frames…".into();
    }

    fn disconnect(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.rx = None;
    }
}

impl App {
    /// Every UI frame: the sensor's frames, the trails, and MQTT.
    pub(crate) fn ld2450_poll(&mut self) {
        let msgs: Vec<Msg> = self.radar.ld2450.rx.as_ref().map(|r| r.try_iter().collect()).unwrap_or_default();
        for m in msgs {
            let s = &mut self.radar.ld2450;
            match m {
                Msg::Error(e) => {
                    s.status = e;
                    s.rx = None;
                }
                Msg::Frame(t, raw) => {
                    s.frames += 1;
                    s.status.clear();
                    for (slot, trail) in s.trails.iter_mut().enumerate() {
                        match t.iter().find(|x| x.slot as usize == slot + 1) {
                            Some(x) => trail.push_back((x.x_mm as f32, x.y_mm as f32)),
                            None => trail.clear(),
                        }
                        if trail.len() > TRAIL {
                            trail.pop_front();
                        }
                    }
                    s.last = ld2450::to_json(&t, &raw);
                    s.targets = t;
                    if self.now - s.sent >= 0.5 {
                        s.sent = self.now;
                        let msg = sdr_mqtt::ha::Msg { topic: format!("{}/ld2450", self.prefs.mqtt.ha.prefix), payload: s.last.to_string(), retain: false };
                        self.mqtt_send(vec![msg]);
                    }
                }
            }
        }
    }

    pub(crate) fn ld2450_body(&mut self, ui: &mut egui::Ui) {
        theme::page_intro(ui, "An HLK-LD2450 24 GHz radar sensor on a USB serial adapter: up to three people or things moving in front of it, to about 6 m.", "Wire the sensor's TX, RX, 5 V and ground to a 3.3 V USB serial adapter; it reports at 256000 baud. The plan view puts the sensor at the bottom, facing up (or right, turned). Each frame also goes to MQTT, at most twice a second, on <prefix>/ld2450.");
        let s = &mut self.radar.ld2450;
        let on = s.rx.is_some();
        ui.horizontal(|ui| {
            ui.label("Serial port");
            egui::ComboBox::from_id_salt("ld2450_port").selected_text(if s.port.is_empty() { "pick one" } else { s.port.as_str() }).show_ui(ui, |ui| {
                for p in serialport::available_ports().unwrap_or_default() {
                    // On macOS only the `cu.` name (the `tty.` one waits for a modem carrier).
                    if !(cfg!(target_os = "macos") && p.port_name.starts_with("/dev/tty.")) {
                        ui.selectable_value(&mut s.port, p.port_name.clone(), p.port_name);
                    }
                }
            });
            if on {
                if ui.button("Disconnect").clicked() {
                    s.disconnect();
                }
            } else if ui.add_enabled(!s.port.is_empty(), egui::Button::new("Connect")).clicked() {
                s.connect();
            }
            ui.checkbox(&mut s.rotate, "Turn 90°").on_hover_text("The sensor facing right instead of up, for one mounted on its side");
        });
        if !s.status.is_empty() {
            ui.label(RichText::new(&s.status).small().color(theme::TEXT_DIM));
        } else if on {
            ui.label(RichText::new(format!("{} frames · {} targets", s.frames, s.targets.len())).small().color(theme::TEXT_DIM));
        }
        plan(ui, s);
        if !s.last.is_null() {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Last frame").strong());
                theme::copy_json(ui, &s.last);
            });
            ui.label(RichText::new(s.last.to_string()).monospace().small());
        }
    }
}

/// The plan view: the coverage wedge with 1 m rings, the trails and the targets with their speed.
fn plan(ui: &mut egui::Ui, s: &Ld2450) {
    let w = ui.available_width().min(560.0);
    let h = if s.rotate { w * 0.9 } else { w * 0.55 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, theme::BG);
    let range = ld2450::RANGE_MM as f32;
    // The sensor at the bottom middle facing up, or at the left middle facing right.
    let (origin, scale) = if s.rotate { (rect.left_center() + Vec2::new(8.0, 0.0), (w - 16.0) / range) } else { (rect.center_bottom() - Vec2::new(0.0, 8.0), (h - 16.0) / range) };
    let pt = |x: f32, y: f32| if s.rotate { origin + Vec2::new(y, x) * scale } else { origin + Vec2::new(x, -y) * scale };
    let grid = Stroke::new(1.0, *theme::TEXT_FAINT);
    let half = (ld2450::HALF_ANGLE_DEG as f32).to_radians();
    for m in 1..=6 {
        let r = m as f32 * 1000.0;
        let arc: Vec<egui::Pos2> = (0..=24).map(|k| -half + 2.0 * half * k as f32 / 24.0).map(|a| pt(r * a.sin(), r * a.cos())).collect();
        p.add(egui::Shape::line(arc, grid));
        p.text(pt(0.0, r), egui::Align2::LEFT_BOTTOM, format!("{m} m"), egui::FontId::proportional(10.0), *theme::TEXT_FAINT);
    }
    for a in [-half, half] {
        p.line_segment([pt(0.0, 0.0), pt(range * a.sin(), range * a.cos())], grid);
    }
    let cols = [Color32::from_rgb(90, 200, 250), Color32::from_rgb(250, 170, 60), Color32::from_rgb(120, 220, 120)];
    for (trail, col) in s.trails.iter().zip(cols) {
        if trail.len() > 1 {
            p.add(egui::Shape::line(trail.iter().map(|&(x, y)| pt(x, y)).collect(), Stroke::new(1.5, col.gamma_multiply(0.6))));
        }
    }
    for t in &s.targets {
        let c = pt(t.x_mm as f32, t.y_mm as f32);
        let col = cols[(t.slot as usize).saturating_sub(1) % 3];
        p.circle_filled(c, 6.0, col);
        p.text(c + Vec2::new(8.0, 0.0), egui::Align2::LEFT_CENTER, format!("{:.1} m · {} cm/s", t.distance_mm() / 1000.0, t.speed_cm_s), egui::FontId::proportional(11.0), *theme::TEXT);
    }
    p.circle_filled(origin, 4.0, theme::ACCENT);
}
