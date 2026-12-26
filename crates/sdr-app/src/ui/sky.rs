//! 🔭 Sky (Tools): a sky map from your location and the time (the Sun, the Moon, bright stars,
//! strong radio sources and the satellite picked in the Map), a star tracker that keeps a target's
//! direction, and control of an antenna rotator (rotctld, GS-232, SPID) that points at it. The
//! rotator is off until switched on, talks only to the address typed here, and has a Stop button.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Sense, Stroke, Vec2};
use sdr_sat::Geo;
use sdr_sat::sky::{self, STARS};

/// Rotator settings kept between runs; off until the user switches it on.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct RotatorPrefs {
    pub enabled: bool,
    /// Index into `sdr_rig::rotator::Protocol::ALL`.
    pub protocol: usize,
    pub addr: String,
}

#[derive(Default)]
pub(crate) struct Sky {
    pub(crate) open: bool,
    target: Option<String>,
    loc_text: String,
    #[cfg(not(target_arch = "wasm32"))]
    link: Option<sdr_rig::rotator::Link>,
    /// The rotator's last reported azimuth/elevation, or its last error.
    pos: Option<(f64, f64)>,
    #[cfg(not(target_arch = "wasm32"))]
    err: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    track: bool,
    /// What tracking last sent, and when.
    #[cfg(not(target_arch = "wasm32"))]
    sent: Option<(f64, f64)>,
    #[cfg(not(target_arch = "wasm32"))]
    sent_at: f64,
    #[cfg(not(target_arch = "wasm32"))]
    manual: (f64, f64),
}

/// What is drawn: name, azimuth, altitude, colour, dot radius.
type Object = (String, f64, f64, Color32, f32);

/// Everything in the sky now, below the horizon included.
pub(crate) fn objects(obs: Geo, unix: f64, sat: Option<(String, f64, f64)>) -> Vec<Object> {
    let (az, alt) = sky::sun_az_alt(obs, unix);
    let mut v = vec![("Sun".to_string(), az, alt, Color32::from_rgb(255, 200, 40), 7.0)];
    let (az, alt) = sky::moon_az_alt(obs, unix);
    v.push(("Moon".into(), az, alt, Color32::from_gray(200), 6.0));
    for s in STARS {
        let (az, alt) = sky::star_az_alt(s, obs, unix);
        let col = if s.radio { Color32::from_rgb(90, 210, 230) } else { Color32::from_rgb(235, 235, 255) };
        v.push((s.name.into(), az, alt, col, if s.radio { 4.0 } else { 3.0 }));
    }
    if let Some((name, az, alt)) = sat {
        v.push((name, az, alt, Color32::from_rgb(255, 120, 200), 5.0));
    }
    v
}

/// Draws the sky: zenith in the middle, the horizon at the edge, north up. Returns the object
/// clicked, if any.
fn sky_map(ui: &mut egui::Ui, objs: &[Object], target: Option<&str>, rotator: Option<(f64, f64)>) -> Option<String> {
    let size = ui.available_width().clamp(240.0, 440.0);
    let (resp, p) = ui.allocate_painter(Vec2::splat(size), Sense::click());
    let c = resp.rect.center();
    let r = size * 0.44;
    p.circle_filled(c, r, Color32::from_rgb(12, 18, 40));
    for el in [0.0_f32, 30.0, 60.0] {
        p.circle_stroke(c, r * (90.0 - el) / 90.0, Stroke::new(1.0, Color32::from_gray(70)));
    }
    let at = |az: f64, el: f64| {
        let rad = r as f64 * (90.0 - el).max(0.0) / 90.0;
        let a = az.to_radians();
        Pos2::new(c.x + (rad * a.sin()) as f32, c.y - (rad * a.cos()) as f32)
    };
    for (az, l) in [(0.0, "N"), (90.0, "E"), (180.0, "S"), (270.0, "W")] {
        p.text(at(az, -7.0), Align2::CENTER_CENTER, l, FontId::proportional(12.0), *theme::TEXT_DIM);
    }
    let font = FontId::proportional(11.0);
    for (name, az, alt, col, rad) in objs.iter().filter(|o| o.2 >= 0.0) {
        let pt = at(*az, *alt);
        p.circle_filled(pt, *rad, *col);
        if target == Some(name.as_str()) {
            p.circle_stroke(pt, rad + 5.0, Stroke::new(2.0, *theme::ACCENT));
        }
        p.text(pt + Vec2::new(rad + 3.0, 0.0), Align2::LEFT_CENTER, name, font.clone(), Color32::from_gray(210));
    }
    if let Some((az, el)) = rotator {
        let pt = at(az, el);
        let s = Stroke::new(2.0, Color32::from_rgb(240, 80, 80));
        p.line_segment([pt - Vec2::new(7.0, 0.0), pt + Vec2::new(7.0, 0.0)], s);
        p.line_segment([pt - Vec2::new(0.0, 7.0), pt + Vec2::new(0.0, 7.0)], s);
    }
    let click = resp.clicked().then(|| resp.interact_pointer_pos()).flatten()?;
    objs.iter()
        .filter(|o| o.2 >= 0.0)
        .map(|o| (o, at(o.1, o.2).distance(click)))
        .filter(|(_, d)| *d < 14.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(o, _)| o.0.clone())
}

impl App {
    pub(crate) fn sky_frame(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        self.rotator_poll();
        if !self.sky.open {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        let mut open = true;
        self.managed_window(ctx, "sky", "🔭  Sky", &mut open, [900.0, 700.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.sky_body(ui));
        });
        self.sky.open = open;
    }

    fn sky_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        theme::page(
            ui,
            "Sky",
            "Where the Sun, Moon, stars, radio sources and your satellite are now, to aim an antenna.",
            "Seen from your location now: zenith in the middle, the horizon at the edge, north up. Stars are white, radio sources blue, the satellite picked in the Map pink. The red cross is where the rotator points. Click an object to make it the target.",
        );
        let Some((lat, lon)) = self.prefs.location else {
            ui.label(RichText::new("The sky needs your location. Type it here, or set it on the Map.").strong());
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.sky.loc_text).hint_text("55.676, 12.568 · JO65hq").desired_width(220.0));
                theme::named(r, "Sky location");
                let parsed = super::location::parse(&self.sky.loc_text);
                if ui.add_enabled(parsed.is_some(), egui::Button::new("Set location").fill(theme::ACCENT.linear_multiply(0.5))).clicked() {
                    self.prefs.location = parsed;
                    self.space.computed = 0.0;
                }
            });
            return;
        };
        let now = unix_now();
        let obs = Geo { lat, lon, alt_km: 0.0 };
        let objs = objects(obs, now, self.sat_look_now());
        let rot = self.sky.pos.filter(|_| self.rotator_linked());
        // Nothing to aim at yet: the page's first step.
        if self.sky.target.is_none() && ui.add(theme::primary("☀  Aim at the Sun", false)).on_hover_text("Make the Sun the target: the easiest radio source for a dish").clicked() {
            self.sky.target = Some("Sun".into());
        }
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width(440.0);
                if let Some(name) = sky_map(ui, &objs, self.sky.target.as_deref(), rot) {
                    self.sky.target = Some(name);
                }
            });
            ui.vertical(|ui| {
                let target = self.sky.target.as_ref().and_then(|t| objs.iter().find(|o| &o.0 == t)).map(|o| (o.0.clone(), o.1, o.2));
                if theme::fold(ui, "Target", "What the antenna (and the rotator) aims at") {
                    match &target {
                        Some((name, az, alt)) => {
                            let where_ = if *alt < 0.0 { " · below the horizon".to_string() } else { String::new() };
                            ui.label(RichText::new(name).strong().size(16.0));
                            ui.label(format!("Azimuth {az:.1}° · elevation {alt:.1}°{where_}"))
                                .on_hover_text("Azimuth: the compass direction (0° north, 90° east). Elevation: how high above the horizon (90° straight up).");
                        }
                        None => _ = ui.label(dim("None yet: click anything on the sky map or in the list.")),
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    theme::more(ui, "rotator settings", |ui| self.rotator_ui(ui, target.as_ref().map(|t| (t.1, t.2))));
                    #[cfg(target_arch = "wasm32")]
                    ui.label(dim("Rotator control needs the desktop app."));
                }
                if !theme::fold(ui, "Above the horizon", "Everything up now, highest first: click one to aim at it") {
                    return;
                }
                let mut up: Vec<&Object> = objs.iter().filter(|o| o.2 >= 0.0).collect();
                up.sort_by(|a, b| b.2.total_cmp(&a.2));
                egui::Grid::new("sky-list").striped(true).num_columns(3).spacing([16.0, 3.0]).show(ui, |ui| {
                    for o in up {
                        if ui.selectable_label(self.sky.target.as_deref() == Some(o.0.as_str()), &o.0).clicked() {
                            self.sky.target = Some(o.0.clone());
                        }
                        ui.label(format!("az {:.1}°", o.1));
                        ui.label(format!("el {:.1}°", o.2));
                        ui.end_row();
                    }
                });
            });
        });
    }

    fn rotator_linked(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.sky.link.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl App {
    /// Every frame: the rotator's reports, and tracking.
    fn rotator_poll(&mut self) {
        use sdr_rig::rotator::Ask;
        let s = &mut self.sky;
        let Some(link) = &s.link else { return };
        while let Ok(r) = link.rx.try_recv() {
            match r {
                Ok(p) => (s.pos, s.err) = (Some(p), None),
                Err(e) => s.err = Some(e),
            }
        }
        // A connection that never gave a position failed: end it; the error stays shown.
        if s.err.is_some() && s.pos.is_none() {
            s.link = None;
            s.track = false;
            return;
        }
        if !s.track {
            return;
        }
        let now = unix_now();
        let Some((lat, lon)) = self.prefs.location else { return };
        let look = self.sat_look_now();
        let obs = Geo { lat, lon, alt_km: 0.0 };
        let s = &mut self.sky;
        let Some(link) = &s.link else { return };
        let Some((az, el)) = s.target.as_ref().and_then(|t| objects(obs, now, look).into_iter().find(|o| &o.0 == t)).map(|o| (o.1, o.2)) else { return };
        // Below the horizon it waits; small steps are saved up to spare the motors.
        let moved = s.sent.is_none_or(|(a, e)| (a - az).abs().min(360.0 - (a - az).abs()) > 1.0 || (e - el).abs() > 1.0);
        if el >= 0.0 && moved && now - s.sent_at >= 2.0 {
            link.ask(Ask::Go(az, el));
            (s.sent, s.sent_at) = (Some((az, el)), now);
        }
    }

    fn rotator_ui(&mut self, ui: &mut egui::Ui, target: Option<(f64, f64)>) {
        use sdr_rig::rotator::{Ask, Link, Protocol};
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        let p = &mut self.prefs.rotator;
        let was = p.enabled;
        ui.checkbox(&mut p.enabled, "Control a rotator")
            .on_hover_text("Turns your antenna (a dish, Yagi or helix) towards the target to follow the Sun, a radio source or a satellite. It moves an antenna only; nothing is transmitted. Off by default; it only talks to the address you type.");
        if was && !p.enabled {
            // Dropping the link stops the rotator.
            (self.sky.link, self.sky.track, self.sky.pos) = (None, false, None);
        }
        if !p.enabled {
            return;
        }
        let linked = self.sky.link.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!linked, |ui| {
                egui::ComboBox::from_id_salt("rot-proto").selected_text(Protocol::ALL[p.protocol.min(2)].name()).show_ui(ui, |ui| {
                    for (i, pr) in Protocol::ALL.iter().enumerate() {
                        ui.selectable_value(&mut p.protocol, i, pr.name());
                    }
                });
                let r = ui.add(egui::TextEdit::singleline(&mut p.addr).hint_text(sdr_rig::rotator::ROTCTLD_ADDR).desired_width(180.0))
                    .on_hover_text("host:port of rotctld, or of the serial-to-network bridge (ser2net) your GS-232 or SPID controller is on. A controller on a USB serial port: run Hamlib's rotctld for it.");
                theme::named(r, "Rotator address");
            });
            if linked {
                if ui.button("Disconnect").clicked() {
                    (self.sky.link, self.sky.track, self.sky.pos) = (None, false, None);
                }
            } else if ui.add_enabled(!p.addr.trim().is_empty(), egui::Button::new("Connect")).clicked() {
                self.sky.err = None;
                self.sky.link = Some(Link::spawn(Protocol::ALL[p.protocol.min(2)], p.addr.trim().to_string()));
            }
        });
        if let Some(e) = &self.sky.err {
            ui.label(RichText::new(e).color(theme::WARN));
        }
        let s = &mut self.sky;
        let Some(link) = &s.link else { return };
        match s.pos {
            Some((az, el)) => ui.label(format!("Pointing at azimuth {az:.1}°, elevation {el:.1}°")),
            None => ui.label(dim("Connecting…")),
        };
        ui.horizontal_wrapped(|ui| {
            let stop = ui.add(egui::Button::new(RichText::new("■  Stop").strong()).fill(Color32::from_rgb(150, 40, 40))).on_hover_text("Stop the rotator now and stop tracking");
            if stop.clicked() {
                s.track = false;
                link.ask(Ask::Stop);
            }
            if ui.add_enabled(target.is_some_and(|t| t.1 >= 0.0), egui::Button::new("Go to target")).clicked()
                && let Some((az, el)) = target
            {
                link.ask(Ask::Go(az, el));
            }
            if ui.checkbox(&mut s.track, "Track the target").on_hover_text("Follow the target as it moves (about every 2 s, in steps over 1°); waits while it is below the horizon").changed() {
                s.sent = None;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Azimuth");
            ui.add(egui::DragValue::new(&mut s.manual.0).range(0.0..=360.0).suffix("°"));
            ui.label("Elevation");
            ui.add(egui::DragValue::new(&mut s.manual.1).range(0.0..=90.0).suffix("°"));
            if ui.button("Go").clicked() {
                s.track = false;
                link.ask(Ask::Go(s.manual.0, s.manual.1));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_cover_sun_moon_stars_and_satellite() {
        let obs = Geo { lat: 55.7, lon: 12.6, alt_km: 0.0 };
        let v = objects(obs, 1_710_936_420.0, Some(("ISS".into(), 10.0, 20.0)));
        assert_eq!(v.len(), 2 + STARS.len() + 1);
        assert_eq!(v[0].0, "Sun");
        // Equinox, 12:07 UT in Copenhagen (local noon is 11:17 UT): the Sun is just west of south,
        // a little under the 34° it reaches at noon.
        assert!((v[0].1 - 195.0).abs() < 10.0 && (v[0].2 - 34.0).abs() < 2.0, "{:?}", v[0]);
        assert_eq!(v.last().unwrap().0, "ISS");
    }
}
