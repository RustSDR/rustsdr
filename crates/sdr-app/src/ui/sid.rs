//! 📈 SID chart (Tools): logs the selected receiver's level once a minute over the day, for
//! watching sudden ionospheric disturbances on a VLF transmitter. A solar flare ionises the lower
//! ionosphere on the day side and the VLF level jumps within minutes; sunrise and sunset show as
//! dips. The chart shades daylight at your location. Keeps two days; saves as CSV.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Sense, Stroke, Vec2};

/// VLF transmitters often used for SID monitoring: (call, Hz, where).
const STATIONS: &[(&str, f64, &str)] = &[
    ("GQD", 19_600.0, "Anthorn, UK"),
    ("NWC", 19_800.0, "Australia"),
    ("ICV", 20_270.0, "Sardinia, Italy"),
    ("DHO38", 23_400.0, "Rhauderfehn, Germany"),
    ("NAA", 24_000.0, "Maine, USA"),
    ("NLK", 24_800.0, "Washington, USA"),
    ("TFK/NRK", 37_500.0, "Iceland"),
];

/// Two days of one-minute points.
const KEEP_S: f64 = 2.0 * 86_400.0;

#[derive(Default)]
pub(crate) struct Sid {
    pub(crate) open: bool,
    pub(crate) recording: bool,
    /// (Unix time of the minute's middle, mean level dBFS).
    points: Vec<(f64, f32)>,
    /// The minute being averaged: its number, the sum and count of levels.
    acc: (i64, f64, u32),
}

impl Sid {
    /// One level reading at `unix`; a finished minute becomes a point.
    fn add(&mut self, unix: f64, db: f32) {
        let minute = (unix / 60.0).floor() as i64;
        if minute != self.acc.0 {
            if self.acc.2 > 0 {
                self.points.push((self.acc.0 as f64 * 60.0 + 30.0, (self.acc.1 / f64::from(self.acc.2)) as f32));
            }
            self.acc = (minute, 0.0, 0);
            self.points.retain(|p| unix - p.0 <= KEEP_S);
        }
        self.acc.1 += f64::from(db);
        self.acc.2 += 1;
    }

    fn csv(&self) -> String {
        let mut s = String::from("unix_s,utc_hour,level_dbfs\n");
        for (t, db) in &self.points {
            s += &format!("{t:.0},{:.4},{db:.2}\n", t.rem_euclid(86_400.0) / 3600.0);
        }
        s
    }
}

impl App {
    pub(crate) fn sid_frame(&mut self, ctx: &egui::Context) {
        if self.sid.recording {
            if let Some(db) = self.selected_channel().map(|c| c.level_db) {
                self.sid.add(unix_now(), db);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if !self.sid.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "sid", "📈  SID chart", &mut open, [900.0, 560.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.sid_body(ui));
        });
        self.sid.open = open;
    }

    fn sid_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        theme::page(
            ui,
            "SID chart",
            "See solar flares as jumps in the level of a distant VLF transmitter, logged all day.",
            "Sudden ionospheric disturbances (SID). Tune the selected receiver (AM or CW, narrow) to a VLF transmitter and start logging; leave it running all day. A solar flare makes the level jump within minutes on the day side; sunrise and sunset show as dips. VLF needs a radio that reaches 15–50 kHz (direct sampling, an upconverter or a sound card) and a loop or long wire away from mains noise.",
        );
        let tuned = self.selected_channel().map(|c| self.rig.center_hz + c.offset_hz);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("1. Tune a VLF station").strong());
            for (call, hz, place) in STATIONS {
                if ui.small_button(format!("{call} {:.1} kHz", hz / 1e3)).on_hover_text(*place).clicked() {
                    self.tune_to(*hz);
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("2.").strong());
            let label = if self.sid.recording { "■  Stop logging" } else { "⏺  Start logging" };
            if ui.add_enabled(self.sid.recording || tuned.is_some(), super::sweep::primary(label, self.sid.recording)).clicked() {
                self.sid.recording = !self.sid.recording;
            }
            match tuned {
                Some(hz) => ui.label(format!("the selected receiver on {}", crate::app::fmt_hz(hz))),
                None => ui.label(dim("No receiver selected")),
            };
            ui.label(dim(&format!("{} minutes logged", self.sid.points.len())));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.sid.points.is_empty(), egui::Button::new("Clear")).clicked() {
                    self.sid.points.clear();
                }
                if ui.add_enabled(!self.sid.points.is_empty(), egui::Button::new("💾  Save CSV…")).clicked() {
                    let csv = self.sid.csv();
                    self.save_as("sid.csv", csv.as_bytes());
                }
            });
        });
        ui.add_space(4.0);
        chart(ui, &self.sid.points, unix_now(), self.prefs.location);
    }
}

/// Today (UTC) as a line over 0–24 h, yesterday faint behind it, daylight at `loc` shaded.
fn chart(ui: &mut egui::Ui, points: &[(f64, f32)], now: f64, loc: Option<(f64, f64)>) {
    let w = ui.available_width().max(300.0);
    let (resp, p) = ui.allocate_painter(Vec2::new(w, 280.0), Sense::hover());
    let r = resp.rect.shrink2(Vec2::new(36.0, 18.0));
    p.rect_filled(resp.rect, 4.0, *theme::PANEL);
    let day0 = (now / 86_400.0).floor() * 86_400.0;
    if let Some((lat, lon)) = loc {
        let obs = sdr_sat::Geo { lat, lon, alt_km: 0.0 };
        for i in 0..96 {
            let t = day0 + i as f64 * 900.0;
            if sdr_sat::sky::sun_az_alt(obs, t + 450.0).1 > 0.0 {
                let x0 = r.left() + r.width() * i as f32 / 96.0;
                p.rect_filled(egui::Rect::from_min_max(Pos2::new(x0, r.top()), Pos2::new(x0 + r.width() / 96.0, r.bottom())), 0.0, Color32::from_rgba_unmultiplied(255, 210, 80, 28));
            }
        }
    }
    let font = FontId::proportional(10.0);
    for h in (0..=24).step_by(3) {
        let x = r.left() + r.width() * h as f32 / 24.0;
        p.line_segment([Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], Stroke::new(1.0, Color32::from_gray(60)));
        p.text(Pos2::new(x, r.bottom() + 2.0), Align2::CENTER_TOP, format!("{h:02} UTC"), font.clone(), *theme::TEXT_FAINT);
    }
    let shown: Vec<&(f64, f32)> = points.iter().filter(|q| q.0 >= day0 - 86_400.0).collect();
    if shown.is_empty() {
        p.text(r.center(), Align2::CENTER_CENTER, "No readings yet", FontId::proportional(13.0), *theme::TEXT_DIM);
        return;
    }
    let lo = shown.iter().map(|q| q.1).fold(f32::INFINITY, f32::min) - 2.0;
    let hi = shown.iter().map(|q| q.1).fold(f32::NEG_INFINITY, f32::max) + 2.0;
    for db in [lo, hi] {
        let y = r.bottom() - r.height() * (db - lo) / (hi - lo);
        p.text(Pos2::new(r.left() - 4.0, y), Align2::RIGHT_CENTER, format!("{db:.0}"), font.clone(), *theme::TEXT_FAINT);
    }
    let pt = |t: f64, db: f32, offset: f64| Pos2::new(r.left() + r.width() * ((t - day0 + offset) / 86_400.0) as f32, r.bottom() - r.height() * (db - lo) / (hi - lo));
    // Lines break across gaps of more than five minutes.
    let draw = |day: f64, offset: f64, col: Color32| {
        let pts: Vec<&&(f64, f32)> = shown.iter().filter(|q| q.0 >= day && q.0 < day + 86_400.0).collect();
        for run in pts.chunk_by(|a, b| b.0 - a.0 <= 300.0) {
            let line: Vec<Pos2> = run.iter().map(|q| pt(q.0, q.1, offset)).collect();
            if line.len() == 1 {
                p.circle_filled(line[0], 1.5, col);
            } else {
                p.add(egui::Shape::line(line, Stroke::new(1.5, col)));
            }
        }
    };
    draw(day0 - 86_400.0, 86_400.0, Color32::from_gray(110));
    draw(day0, 0.0, *theme::ACCENT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_are_averaged_and_two_days_kept() {
        let mut s = Sid::default();
        s.add(600.0, -50.0);
        s.add(630.0, -60.0);
        assert!(s.points.is_empty(), "minute not finished yet");
        s.add(660.0, -40.0);
        assert_eq!(s.points, [(630.0, -55.0)]);
        s.add(720.0, -40.0);
        assert_eq!(s.csv(), "unix_s,utc_hour,level_dbfs\n630,0.1750,-55.00\n690,0.1917,-40.00\n");
        // Three days later the old minutes are dropped.
        s.add(720.0 + 3.0 * 86_400.0, -40.0);
        assert!(s.points.is_empty(), "{:?}", s.points);
    }
}
