//! The GNSS card's decoded view: a sky plot of the satellites in view with their signal strength,
//! and a clock/time panel. The computed position is drawn on the shared map (`ui::aircraft`), like
//! ADS-B aircraft and AIS ships. The fix is the user's own location, shown in full only in the live
//! UI; MCP/CLI output is coarsened to ~1 km elsewhere.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use serde_json::Value;

/// The Galileo code download: the worker's answer while it runs, then the outcome to show.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct Galileo {
    job: Option<std::sync::mpsc::Receiver<Result<usize, String>>>,
    done: Option<Result<usize, String>>,
}

#[derive(Default)]
pub(crate) struct Gnss {
    /// Latest `gnss` snapshot event, and when it arrived (app time).
    pub(crate) snapshot: Option<Value>,
    pub(crate) updated: f64,
}

impl Gnss {
    pub(crate) fn on_event(&mut self, p: Value, now: f64) {
        self.snapshot = Some(p);
        self.updated = now;
    }
}

/// A satellite's short name: G (GPS), E (Galileo) or R (GLONASS) and its number. A GLONASS
/// satellite shows its frequency channel (k) until its slot number has been decoded.
fn sv_tag(sv: &Value) -> String {
    let n = sv["prn"].as_i64().unwrap_or(0);
    match sv["sys"].as_str() {
        Some("GAL") => format!("E{n:02}"),
        Some("GLO") if n <= 0 || sv["prn"] == sv["k"] => format!("R k{n:+}"),
        Some("GLO") => format!("R{n:02}"),
        _ => format!("G{n:02}"),
    }
}

/// Colour for a constellation, GPS and Galileo distinguished.
fn sys_color(sys: &str) -> Color32 {
    match sys {
        "GAL" => Color32::from_rgb(90, 180, 255), // Galileo blue
        "GLO" => Color32::from_rgb(240, 120, 110), // GLONASS red
        _ => Color32::from_rgb(120, 220, 140),    // GPS green
    }
}

impl App {
    pub(crate) fn gnss_body(&mut self, ui: &mut egui::Ui) {
        let Some(snap) = self.rig.dec.gnss.snapshot.clone() else {
            ui.label(RichText::new("Listening… satellites appear within a few seconds once the receiver is on L1 (1575.42 MHz) with an active antenna. Turn the bias tee on in the RTL-SDR settings. The demo radio has a set of satellites here.").color(theme::TEXT_DIM));
            return;
        };
        let empty = Vec::new();
        let svs = snap["svs"].as_array().unwrap_or(&empty);
        ui.horizontal(|ui| {
            if ui.button("🌐  Open the GPS tab").clicked() {
                self.show_gps = true;
            }
            if ui
                .button("Show the fix on the map")
                .on_hover_text("Open the map; the computed position is marked once four or more satellites have been decoded")
                .clicked()
            {
                self.show_aircraft = true;
            }
        });
        ui.add_space(4.0);
        ui.horizontal_top(|ui| {
            sky_plot(ui, svs, 240.0);
            ui.add_space(12.0);
            cn0_bars(ui, svs);
        });
        theme::section(ui, "Clock & fix");
        clock_panel(ui, &snap);
    }

    /// The GPS tab: start the decoder from here, then the sky plot, your position and clock, and a
    /// row per satellite.
    pub(crate) fn gps_window(&mut self, ctx: &egui::Context) {
        if !self.show_gps {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "gps", "🌐  GPS", &mut open, [1000.0, 640.0], |app, ui| app.gps_body(ui));
        self.show_gps = open;
    }

    fn gps_body(&mut self, ui: &mut egui::Ui) {
        let running = self.rig.dec.running == Some("gnss");
        ui.horizontal(|ui| {
            ui.heading("Satellite navigation");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if running {
                    if ui.add(egui::Button::new("Stop").fill(theme::BAD.linear_multiply(0.6))).clicked() {
                        self.stop_decoders();
                    }
                    if ui.button("Show on the map").clicked() {
                        self.show_aircraft = true;
                    }
                } else if ui.add(egui::Button::new("▶  Start").fill(theme::ACCENT.linear_multiply(0.6))).on_hover_text("Retune the selected receiver to L1 (1575.42 MHz) and start decoding").clicked() {
                    self.start_decoder("gnss");
                    // This tab shows it all; don't bring the Decoded view to the front.
                    self.rig.dec.show = false;
                }
            });
        });
        #[cfg(not(target_arch = "wasm32"))]
        self.galileo_codes(ui, running);
        let snap = self.rig.dec.gnss.snapshot.clone().filter(|_| running);
        let Some(snap) = snap else {
            ui.label(RichText::new(if running {
                "Listening… satellites appear within a few seconds with an active L-band antenna (bias tee on). The demo radio has a set of satellites here."
            } else {
                "Press Start to receive the GPS and Galileo satellites overhead (or GLONASS: pick its band on the Decode card) and work out your position from them. Needs an active L-band antenna: turn on the radio's bias tee in its settings."
            }).color(theme::TEXT_DIM));
            return;
        };
        let empty = Vec::new();
        let svs = snap["svs"].as_array().unwrap_or(&empty);
        ui.add_space(6.0);
        ui.horizontal_top(|ui| {
            let size = ui.available_height().min(ui.available_width() * 0.5).clamp(240.0, 480.0);
            sky_plot(ui, svs, size);
            ui.add_space(16.0);
            ui.vertical(|ui| {
                theme::section(ui, "Position & clock");
                clock_panel(ui, &snap);
                theme::section(ui, "Satellites");
                sat_table(ui, svs);
            });
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl App {
    /// Galileo's spreading codes may not be shipped with RustSDR: offer to fetch them from the EU's
    /// official document, and restart a running decoder once they are in.
    fn galileo_codes(&mut self, ui: &mut egui::Ui, running: bool) {
        let g = &mut self.galileo;
        if let Some(rx) = &g.job {
            match rx.try_recv() {
                Ok(r) => {
                    g.job = None;
                    if r.is_ok() && running {
                        self.start_decoder("gnss");
                        self.rig.dec.show = false;
                    }
                    self.galileo.done = Some(r);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Downloading the Galileo interface document (about 5 MB) and taking out the codes…");
                    });
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                    return;
                }
                Err(_) => g.job = None,
            }
        }
        let g = &mut self.galileo;
        match &g.done {
            Some(Ok(n)) => {
                ui.label(RichText::new(format!("Galileo codes installed ({n} satellites).")).color(theme::GOOD));
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::BAD));
            }
            None => {}
        }
        let Some(dir) = crate::app::config_dir() else { return };
        if sdr_galileo::path(&dir).exists() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Galileo satellites need their spreading codes, which RustSDR may not include. They are published by the EU in the Galileo interface document; until you fetch them only GPS gives a position.").color(theme::TEXT_DIM));
            if ui
                .button("⬇  Download the Galileo codes")
                .on_hover_text(format!("Downloads {} (about 5 MB) from the European GNSS Service Centre and keeps only the code table, in the settings folder. © European Union; its terms of use apply.", sdr_galileo::ICD_URL))
                .clicked()
            {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || _ = tx.send(sdr_galileo::download(&dir)));
                g.job = Some(rx);
                g.done = None;
            }
        });
    }
}

/// One row per satellite: system, number, direction, height above the horizon, signal and state.
fn sat_table(ui: &mut egui::Ui, svs: &[Value]) {
    if svs.is_empty() {
        ui.label(RichText::new("no satellites yet").color(theme::TEXT_DIM));
        return;
    }
    let mut rows: Vec<&Value> = svs.iter().collect();
    rows.sort_by(|a, b| b["cn0"].as_f64().unwrap_or(0.0).total_cmp(&a["cn0"].as_f64().unwrap_or(0.0)));
    egui::ScrollArea::vertical().id_salt("gps_sats").show(ui, |ui| {
        egui::Grid::new("gps_sat_table").num_columns(6).striped(true).spacing([18.0, 3.0]).show(ui, |ui| {
            for h in ["Satellite", "System", "Azimuth", "Elevation", "C/N0", "State"] {
                ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
            }
            ui.end_row();
            let deg = |v: &Value| v.as_f64().map_or("–".into(), |x| format!("{x:.0}°"));
            for sv in rows {
                let sys = sv["sys"].as_str().unwrap_or("?");
                ui.label(RichText::new(sv_tag(sv)).monospace().color(sys_color(sys)));
                ui.label(match sys {
                    "GAL" => "Galileo",
                    "GLO" => "GLONASS",
                    _ => "GPS",
                });
                ui.label(deg(&sv["az"]));
                ui.label(deg(&sv["el"]));
                ui.label(sv["cn0"].as_f64().map_or("–".into(), |x| format!("{x:.0} dB-Hz")));
                let used = sv["state"].as_str() == Some("used");
                ui.label(RichText::new(if used { "in fix" } else { "tracking" }).color(if used { theme::GOOD } else { theme::TEXT_DIM }));
                ui.end_row();
            }
        });
    });
}

    /// Polar sky plot: azimuth around the circle (N at top), elevation as radius (90° centre, 0°
    /// rim). One dot per satellite with a fix-derived az/el, coloured by constellation.
    fn sky_plot(ui: &mut egui::Ui, svs: &[Value], size: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
        let p = ui.painter_at(rect);
        let c = rect.center();
        let r = size / 2.0 - 14.0;
        let grid = Stroke::new(1.0, theme::TEXT_DIM.linear_multiply(0.5));
        for el in [0.0, 30.0, 60.0] {
            p.circle_stroke(c, r * (1.0 - el / 90.0), grid);
        }
        for (ang, label) in [(0.0, "N"), (90.0, "E"), (180.0, "S"), (270.0, "W")] {
            let a = (ang as f32 - 90.0).to_radians();
            let end = c + Vec2::new(a.cos(), a.sin()) * r;
            p.line_segment([c, end], grid);
            p.text(c + Vec2::new(a.cos(), a.sin()) * (r + 8.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(11.0), theme::TEXT_DIM);
        }
        let mut plotted = 0;
        for sv in svs {
            let (Some(az), Some(el)) = (sv["az"].as_f64(), sv["el"].as_f64()) else {
                continue;
            };
            if el < 0.0 {
                continue;
            }
            let a = (az as f32 - 90.0).to_radians();
            let rad = r * (1.0 - el as f32 / 90.0);
            let pos = c + Vec2::new(a.cos(), a.sin()) * rad;
            let col = sys_color(sv["sys"].as_str().unwrap_or(""));
            p.circle_filled(pos, 5.0, col);
            let label = sv_tag(sv);
            p.text(pos + Vec2::new(0.0, -9.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(9.0), theme::TEXT);
            plotted += 1;
        }
        if plotted == 0 {
            p.text(c, egui::Align2::CENTER_CENTER, "no fix yet", egui::FontId::proportional(11.0), theme::TEXT_DIM);
        }
    }

/// A C/N0 bar per satellite (dB-Hz), green when used in the fix, grey when only tracked.
fn cn0_bars(ui: &mut egui::Ui, svs: &[Value]) {
    ui.vertical(|ui| {
        ui.label(RichText::new("Signal strength (C/N0, dB-Hz)").small().strong().color(theme::TEXT_DIM));
        if svs.is_empty() {
            ui.label(RichText::new("no satellites yet").color(theme::TEXT_DIM));
            return;
        }
        let mut rows: Vec<&Value> = svs.iter().collect();
        rows.sort_by(|a, b| b["cn0"].as_f64().unwrap_or(0.0).total_cmp(&a["cn0"].as_f64().unwrap_or(0.0)));
        for sv in rows {
            let cn0 = sv["cn0"].as_f64().unwrap_or(0.0);
            let used = sv["state"].as_str() == Some("used");
            let col = if used { theme::GOOD } else { Color32::from_gray(140) };
            ui.horizontal(|ui| {
                let tag = sv_tag(sv);
                ui.label(RichText::new(tag).monospace().color(sys_color(sv["sys"].as_str().unwrap_or(""))));
                let (bar, _) = ui.allocate_exact_size(Vec2::new(120.0, 10.0), egui::Sense::hover());
                let frac = ((cn0 - 20.0) / 30.0).clamp(0.0, 1.0) as f32; // 20..50 dB-Hz
                let p = ui.painter_at(bar);
                p.rect_filled(bar, 2.0, theme::TEXT_DIM.linear_multiply(0.25));
                let mut fill = bar;
                fill.set_width(bar.width() * frac);
                p.rect_filled(fill, 2.0, col);
                ui.label(RichText::new(format!("{cn0:.0}")).small().monospace());
            });
        }
    });
}

/// GPS week/time, UTC, satellite counts, DOP, clock bias and fix status (spec §12).
fn clock_panel(ui: &mut egui::Ui, snap: &Value) {
    let clk = &snap["clock"];
    let fix = &snap["fix"];
    let num = |v: &Value, k: &str, unit: &str| v[k].as_f64().map_or_else(|| "–".to_string(), |x| format!("{x:.0} {unit}"));
    let tow = clk["tow_s"].as_f64();
    // UTC = GPS time − leap seconds (18 s as of this build; the real value is in subframe 4 p18).
    let utc = tow.map(|t| {
        let s = (t as i64 - 18).rem_euclid(86_400);
        format!("{:02}:{:02}:{:02} UTC", s / 3600, (s % 3600) / 60, s % 60)
    });
    let status = if fix.is_object() { "3D fix" } else if clk["n_used"].as_u64().unwrap_or(0) >= 4 { "fixing…" } else { "no fix (acquiring)" };
    egui::Grid::new("gnss_clock").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, k: &str, v: String| {
            ui.label(RichText::new(k).color(theme::TEXT_DIM));
            ui.label(RichText::new(v).monospace());
            ui.end_row();
        };
        row(ui, "Status", status.to_string());
        row(ui, "Satellites", format!("{} tracked · {} used", clk["n_tracked"].as_u64().unwrap_or(0), clk["n_used"].as_u64().unwrap_or(0)));
        row(ui, "GPS week", clk["gps_week"].as_u64().map_or("–".into(), |w| w.to_string()));
        row(ui, "Time of week", tow.map_or("–".into(), |t| format!("{t:.0} s")));
        row(ui, "UTC", utc.unwrap_or_else(|| "–".into()));
        if fix.is_object() {
            row(ui, "Latitude", fix["lat"].as_f64().map_or("–".into(), |v| format!("{v:.5}°")));
            row(ui, "Longitude", fix["lon"].as_f64().map_or("–".into(), |v| format!("{v:.5}°")));
            row(ui, "Altitude", num(fix, "alt_m", "m"));
        }
        row(ui, "PDOP", clk["pdop"].as_f64().map_or("–".into(), |v| format!("{v:.1}")));
        row(ui, "HDOP / VDOP", format!("{} / {}", clk["hdop"].as_f64().map_or("–".into(), |v| format!("{v:.1}")), clk["vdop"].as_f64().map_or("–".into(), |v| format!("{v:.1}"))));
        row(ui, "Clock bias", num(clk, "clock_bias_m", "m"));
    });
    ui.label(RichText::new("The position is your own receiver's location, computed from the satellites. It is shown in full here; shared or logged output is rounded to about a kilometre.").small().color(theme::TEXT_DIM));
}
