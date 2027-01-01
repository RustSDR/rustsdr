//! Watch areas on the Map: circles, polygons and corridors the user draws (saved in the settings),
//! and a notice, an MQTT message and the watch list's webhook when a drone, or an aircraft below
//! the area's altitude, enters one. Once per entry; a cooldown per area and object keeps one that
//! hovers on the edge from repeating. Geometry in `sdr_session::areas`.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, Stroke};
use sdr_session::alerts::{Alerts, Level};
use sdr_session::areas::{Area, Shape, Watch, distance_m};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Kind {
    Circle,
    Polygon,
    Corridor,
}

/// An area being drawn: its kind, the points clicked so far and a corridor's width.
pub(crate) struct Draft {
    pub kind: Kind,
    pub points: Vec<(f64, f64)>,
    pub width_m: f64,
}

impl Draft {
    /// A click on the map; a circle is done on its second click (centre, then edge).
    pub(crate) fn click(&mut self, p: (f64, f64)) -> Option<Shape> {
        self.points.push(p);
        match (self.kind, &self.points[..]) {
            (Kind::Circle, [c, e]) => Some(Shape::Circle { centre: *c, radius_m: distance_m(*c, *e) }),
            _ => None,
        }
    }

    /// The shape so far, once it has enough points.
    fn shape(&self) -> Option<Shape> {
        let points = self.points.clone();
        match self.kind {
            Kind::Polygon if points.len() >= 3 => Some(Shape::Polygon { points }),
            Kind::Corridor if points.len() >= 2 => Some(Shape::Corridor { points, width_m: self.width_m }),
            _ => None,
        }
    }
}

/// A drone or aircraft to check: its key, name, position and (aircraft only) altitude in feet.
type Object = (String, String, (f64, f64), Option<f64>);

/// The areas' state this session: who is inside, the cooldowns, and when they were last checked.
#[derive(Default)]
pub(crate) struct AreaWatch {
    inside: Watch,
    alerts: Alerts,
    checked: f64,
}

/// The menu on the Aircraft and Drones maps: the areas (name, aircraft ceiling, remove) and
/// buttons that start drawing a new one.
pub(crate) fn menu(ui: &mut egui::Ui, areas: &mut Vec<Area>, draft: &mut Option<Draft>) {
    ui.set_min_width(320.0);
    ui.label(RichText::new("A notice, an MQTT message and the watch list's webhook when a drone, or an aircraft below the area's altitude, enters.").small().color(theme::TEXT_DIM));
    let mut remove = None;
    for (i, a) in areas.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut a.name).desired_width(110.0));
            ui.label("aircraft below");
            ui.add(egui::DragValue::new(&mut a.below_ft).range(0.0..=60_000.0).speed(50.0).suffix(" ft"));
            if ui.small_button("🗑").on_hover_text("Remove this area").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        areas.remove(i);
    }
    ui.horizontal(|ui| {
        for (kind, label, tip) in [
            (Kind::Circle, "⭕ Circle", "Click the centre, then the edge"),
            (Kind::Polygon, "⬟ Polygon", "Click each corner, then Done"),
            (Kind::Corridor, "〰 Corridor", "Click along a line (a route or a runway approach), then Done; set its width"),
        ] {
            if ui.button(label).on_hover_text(tip).clicked() {
                *draft = Some(Draft { kind, points: Vec::new(), width_m: 500.0 });
                ui.close();
            }
        }
    });
}

/// While drawing: what to click, the corridor's width, Done and Cancel. A finished shape joins
/// `areas` under the next free name.
pub(crate) fn bar(ui: &mut egui::Ui, areas: &mut Vec<Area>, draft: &mut Option<Draft>) {
    let Some(d) = draft else { return };
    let mut done = None;
    let mut cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
    ui.horizontal_wrapped(|ui| {
        let what = match d.kind {
            Kind::Circle if d.points.is_empty() => "Click the circle's centre on the map".to_string(),
            Kind::Circle => "Click the circle's edge".to_string(),
            _ => format!("Click the map to add points ({} so far)", d.points.len()),
        };
        ui.label(RichText::new(what).strong());
        if d.kind == Kind::Corridor {
            ui.label("width");
            ui.add(egui::DragValue::new(&mut d.width_m).range(10.0..=50_000.0).speed(10.0).suffix(" m"));
        }
        if d.kind != Kind::Circle && ui.add_enabled(d.shape().is_some(), egui::Button::new("Done")).clicked() {
            done = d.shape();
        }
        if ui.small_button("Undo").clicked() {
            d.points.pop();
        }
        cancel |= ui.button("Cancel").clicked();
    });
    let finished = done.is_some();
    if let Some(s) = done {
        add(areas, s);
    }
    if cancel || finished {
        *draft = None;
    }
}

/// Adds a finished shape as "Area n" (the first n not taken), aircraft below 3000 ft.
pub(crate) fn add(areas: &mut Vec<Area>, shape: Shape) {
    let name = (1..).map(|n| format!("Area {n}")).find(|n| areas.iter().all(|a| &a.name != n)).unwrap_or_default();
    areas.push(Area { name, shape, below_ft: 3000.0 });
}

/// The areas (amber) and the one being drawn (accent) on the map.
pub(crate) fn paint(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, areas: &[Area], draft: Option<&Draft>) {
    let amber = Color32::from_rgb(240, 170, 30);
    let shape = |s: &Shape, col: Color32| match s {
        Shape::Circle { centre, radius_m } => {
            let c = pt(centre.0, centre.1);
            let r = (pt(centre.0 + radius_m / 111_195.0, centre.1) - c).length();
            painter.circle(c, r, col.gamma_multiply(0.12), Stroke::new(2.0, col));
        }
        Shape::Polygon { points } => {
            let mut v: Vec<egui::Pos2> = points.iter().map(|p| pt(p.0, p.1)).collect();
            v.push(v[0]);
            painter.add(egui::Shape::line(v, Stroke::new(2.0, col)));
        }
        Shape::Corridor { points, width_m } => {
            let v: Vec<egui::Pos2> = points.iter().map(|p| pt(p.0, p.1)).collect();
            let w = (pt(points[0].0 + width_m / 111_195.0, points[0].1) - v[0]).length();
            painter.add(egui::Shape::line(v.clone(), Stroke::new(w.max(2.0), col.gamma_multiply(0.25))));
            painter.add(egui::Shape::line(v, Stroke::new(1.5, col)));
        }
    };
    for a in areas {
        shape(&a.shape, amber);
        let at = match &a.shape {
            Shape::Circle { centre, .. } => *centre,
            Shape::Polygon { points } | Shape::Corridor { points, .. } => points[0],
        };
        painter.text(pt(at.0, at.1), egui::Align2::CENTER_BOTTOM, &a.name, egui::FontId::proportional(11.5), amber);
    }
    if let Some(d) = draft {
        for p in &d.points {
            painter.circle_filled(pt(p.0, p.1), 4.0, theme::ACCENT);
        }
        if d.points.len() > 1 {
            painter.add(egui::Shape::line(d.points.iter().map(|p| pt(p.0, p.1)).collect(), Stroke::new(1.5, theme::ACCENT)));
        }
    }
}

impl App {
    /// Once a second: drones and aircraft (below each area's altitude) that entered an area.
    pub(crate) fn areas_check(&mut self) {
        if self.prefs.watch_areas.is_empty() || self.now - self.areas.checked < 1.0 {
            return;
        }
        self.areas.checked = self.now;
        let mut objects: Vec<Object> = self.drones.list.values().filter_map(|d| Some((format!("drone {}", d.name()), d.name(), d.pos()?, None))).collect();
        objects.extend(self.rig.aircraft.values().filter_map(|p| {
            let name = p.a.callsign.clone().filter(|c| !c.trim().is_empty()).unwrap_or_else(|| p.a.icao.clone());
            Some((format!("aircraft {}", p.a.icao), name.trim().to_string(), (p.a.lat?, p.a.lon?), Some(p.a.altitude_ft? as f64)))
        }));
        let entered = self.areas.inside.check(&self.prefs.watch_areas, objects.iter().map(|o| (o.0.as_str(), o.2, o.3)));
        for (i, key) in entered {
            let (Some(area), Some(o)) = (self.prefs.watch_areas.get(i).map(|a| a.name.clone()), objects.iter().find(|o| o.0 == key)) else { continue };
            let what = if o.3.is_some() { "aircraft" } else { "drone" };
            let alt = o.3.map_or(String::new(), |ft| format!(" at {ft:.0} ft"));
            let text = format!("{what} {}{alt} entered {area}", o.1);
            if !self.areas.alerts.raise(&format!("{area} {key}"), Level::Medium, text.clone(), self.now) {
                continue;
            }
            self.toast(format!("\u{1F4CD}  {text}"), false);
            #[cfg(not(target_arch = "wasm32"))]
            {
                let msg = sdr_mqtt::ha::area_enter(&self.prefs.mqtt.ha.prefix, &area, what, &o.1, o.2, o.3);
                let url = self.prefs.decode_watch.webhook.trim();
                if super::watch::webhook_ok(url) {
                    let body = serde_json::json!({ "text": text, "area": area, "what": what, "name": o.1, "lat": o.2.0, "lon": o.2.1, "alt_ft": o.3 });
                    crate::platform::post_json(url, body.to_string());
                }
                self.mqtt_send(vec![msg]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_become_areas() {
        let mut d = Draft { kind: Kind::Circle, points: Vec::new(), width_m: 500.0 };
        assert!(d.click((55.0, 12.0)).is_none());
        let Some(Shape::Circle { radius_m, .. }) = d.click((55.01, 12.0)) else { panic!() };
        assert!((radius_m - 1112.0).abs() < 1.0);
        let mut p = Draft { kind: Kind::Polygon, points: vec![(0.0, 0.0), (0.0, 1.0)], width_m: 500.0 };
        assert!(p.shape().is_none() && p.click((1.0, 1.0)).is_none() && p.shape().is_some());
        let mut areas = Vec::new();
        add(&mut areas, p.shape().unwrap());
        add(&mut areas, p.shape().unwrap());
        areas.remove(0);
        add(&mut areas, p.shape().unwrap());
        assert_eq!(areas.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Area 2", "Area 1"]);
    }
}
