//! ☄ Meteors (Tools): which of the major annual meteor showers are active now, their expected
//! rate (the published peak ZHR scaled by how near the date is to the peak), and the radiant's
//! altitude through the coming night at the forward-scatter point — the great-circle midpoint
//! between your receiver and the transmitter (the GRAVES radar by default), where a forward
//! meteor-scatter reflection happens. Each hour is sorted into the listening windows: rising
//! (altitude 20–55° and climbing), high (above 65°), setting (55–20° and dropping).
//!
//! Reference data (IMO/established shower parameters: public facts) and sky geometry only; nothing
//! is received or transmitted here. The echo counter that would fill in the counted rate beside
//! the expected one is a separate, larger tool; this page leaves that column empty.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_sat::Geo;
use sdr_sat::sky;

/// One annual shower: name, the activity window and peak as (month, day), the peak zenithal hourly
/// rate, the radiant's J2000 right ascension and declination (degrees), and the geocentric
/// velocity (km/s).
pub(crate) struct Shower {
    pub name: &'static str,
    pub start: (u8, u8),
    pub peak: (u8, u8),
    pub end: (u8, u8),
    pub zhr: u16,
    pub ra: f64,
    pub dec: f64,
    pub v_kms: f64,
}

#[allow(clippy::too_many_arguments)] // a compact row constructor for the shower table
const fn sh(name: &'static str, start: (u8, u8), peak: (u8, u8), end: (u8, u8), zhr: u16, ra: f64, dec: f64, v_kms: f64) -> Shower {
    Shower { name, start, peak, end, zhr, ra, dec, v_kms }
}

/// The major annual showers (IMO working-list parameters, radiants at J2000).
pub(crate) const SHOWERS: &[Shower] = &[
    sh("Quadrantids", (12, 28), (1, 3), (1, 12), 110, 230.0, 49.0, 41.0),
    sh("Lyrids", (4, 16), (4, 22), (4, 25), 18, 271.0, 34.0, 49.0),
    sh("Eta Aquariids", (4, 19), (5, 6), (5, 28), 50, 338.0, -1.0, 66.0),
    sh("Alpha Capricornids", (7, 3), (7, 30), (8, 15), 5, 307.0, -10.0, 23.0),
    sh("Southern Delta Aquariids", (7, 12), (7, 30), (8, 23), 25, 340.0, -16.0, 41.0),
    sh("Perseids", (7, 17), (8, 12), (8, 24), 100, 48.0, 58.0, 59.0),
    sh("Draconids", (10, 6), (10, 8), (10, 10), 10, 262.0, 54.0, 20.0),
    sh("Orionids", (10, 2), (10, 21), (11, 7), 20, 95.0, 16.0, 66.0),
    sh("Southern Taurids", (9, 10), (10, 10), (11, 20), 5, 32.0, 9.0, 27.0),
    sh("Leonids", (11, 6), (11, 17), (11, 30), 15, 152.0, 22.0, 71.0),
    sh("Geminids", (12, 4), (12, 14), (12, 17), 150, 112.0, 33.0, 35.0),
    sh("Ursids", (12, 17), (12, 22), (12, 26), 10, 217.0, 76.0, 33.0),
];

/// The GRAVES space-surveillance radar (143.050 MHz), the usual forward-scatter transmitter in
/// Europe: latitude, longitude.
pub(crate) const GRAVES: (f64, f64) = (47.35, 5.52);

/// Day of the year (1–365) for a (month, day), on a common year. Shower windows are day-granular,
/// so the one leap-day shift does not matter here.
fn doy(md: (u8, u8)) -> i32 {
    const CUM: [i32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    CUM[(md.0 - 1) as usize] + md.1 as i32
}

/// Signed difference `a − b` in days, wrapped to the nearest (−182..=182), so a window that spans
/// the New Year works.
fn day_diff(a: (u8, u8), b: (u8, u8)) -> i32 {
    let mut d = doy(a) - doy(b);
    if d > 182 {
        d -= 365;
    } else if d < -182 {
        d += 365;
    }
    d
}

impl Shower {
    /// Whether `today` (month, day) falls in the activity window.
    pub(crate) fn active(&self, today: (u8, u8)) -> bool {
        let from = day_diff(today, self.start); // ≥ 0 once past the start
        let span = day_diff(self.end, self.start); // window length
        (0..=span).contains(&from)
    }

    /// The expected rate now: the peak ZHR scaled down linearly with the distance from the peak,
    /// reaching zero at the window edges. A coarse stand-in for the real activity profile — good
    /// enough to say which window and roughly how busy. Zero outside the window.
    pub(crate) fn expected_rate(&self, today: (u8, u8)) -> f64 {
        if !self.active(today) {
            return 0.0;
        }
        let dp = day_diff(today, self.peak) as f64;
        let edge = if dp <= 0.0 { day_diff(self.start, self.peak) } else { day_diff(self.end, self.peak) } as f64;
        let frac = if edge == 0.0 { 1.0 } else { (1.0 - dp / edge).clamp(0.0, 1.0) };
        self.zhr as f64 * frac
    }
}

/// The great-circle midpoint of two (lat, lon) points in degrees — where a forward-scatter
/// reflection off the ionised meteor trail happens, halfway along the path.
pub(crate) fn great_circle_midpoint(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (la1, lo1) = (a.0.to_radians(), a.1.to_radians());
    let (la2, lo2) = (b.0.to_radians(), b.1.to_radians());
    let dlon = lo2 - lo1;
    let bx = la2.cos() * dlon.cos();
    let by = la2.cos() * dlon.sin();
    let lat = (la1.sin() + la2.sin()).atan2(((la1.cos() + bx).powi(2) + by * by).sqrt());
    let lon = lo1 + by.atan2(la1.cos() + bx);
    (lat.to_degrees(), (lon.to_degrees() + 540.0).rem_euclid(360.0) - 180.0)
}

/// A listening window for the radiant's altitude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Window {
    Rising,
    High,
    Setting,
}

impl Window {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Window::Rising => "rising",
            Window::High => "high",
            Window::Setting => "setting",
        }
    }
}

/// The window an altitude falls in: high above 65°, otherwise rising or setting in 20–55° by
/// whether it is climbing. Anything else (below 20°, the 55–65° gap) is no window.
pub(crate) fn window_of(alt: f64, climbing: bool) -> Option<Window> {
    if alt > 65.0 {
        Some(Window::High)
    } else if (20.0..=55.0).contains(&alt) {
        Some(if climbing { Window::Rising } else { Window::Setting })
    } else {
        None
    }
}

/// The radiant's (unix, altitude, azimuth, window) for each hour over the 24 hours from `start`,
/// seen from the forward-scatter midpoint `mid`. The J2000 radiant is precessed to the date once.
pub(crate) fn radiant_night(mid: Geo, ra: f64, dec: f64, start: f64) -> Vec<(f64, f64, f64, Option<Window>)> {
    let (ra, dec) = sky::precess(ra, dec, start);
    (0..24)
        .map(|h| {
            let t = start + h as f64 * 3600.0;
            let (az, alt) = sky::alt_az(ra, dec, mid, t);
            // Six minutes on tells whether the radiant is climbing or dropping.
            let (_, alt2) = sky::alt_az(ra, dec, mid, t + 360.0);
            (t, alt, az, window_of(alt, alt2 >= alt))
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Meteors {
    pub(crate) open: bool,
    /// The transmitter location typed in; empty means GRAVES.
    tx_text: String,
    /// The chosen shower, as an index into `SHOWERS`.
    selected: Option<usize>,
}

impl App {
    pub(crate) fn meteors_frame(&mut self, ctx: &egui::Context) {
        if !self.meteors.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "meteors", "☄  Meteors", &mut open, [820.0, 680.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.meteors_body(ui));
        });
        self.meteors.open = open;
    }

    fn meteors_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        theme::page(
            ui,
            "Meteors",
            "Which meteor showers are active, how busy they should be, and when their radiant sits in a good spot for forward scatter tonight.",
            "Altitudes are taken at the forward-scatter point: the great-circle midpoint between your receiver and the transmitter (the GRAVES radar by default). Rising means 20–55° and climbing, high means above 65°, setting means 55–20° and dropping — the windows meteor-scatter listeners watch for.",
        );

        let Some(rx) = self.prefs.location else {
            ui.label(RichText::new("The radiant altitudes need your location. Set it on the Map or the Sky page.").strong());
            return;
        };

        ui.horizontal(|ui| {
            ui.label("Transmitter");
            let r = ui.add(egui::TextEdit::singleline(&mut self.meteors.tx_text).hint_text("47.35, 5.52 · GRAVES").desired_width(220.0));
            theme::named(r, "Meteor transmitter location");
        });
        let tx = super::location::parse(&self.meteors.tx_text).unwrap_or(GRAVES);
        let mid = great_circle_midpoint(rx, tx);
        ui.label(dim(&format!(
            "Forward-scatter point (path midpoint): {:.2}°, {:.2}°   —   transmitter {:.2}°, {:.2}°",
            mid.0, mid.1, tx.0, tx.1
        )));
        ui.add_space(6.0);

        let now = unix_now();
        let today = {
            use chrono::Datelike;
            let d = crate::platform::local(now);
            (d.month() as u8, d.day() as u8)
        };

        if theme::fold(ui, "Active now", "Showers whose window covers today, with the expected rate from their peak ZHR") {
            let active: Vec<usize> = SHOWERS.iter().enumerate().filter(|(_, s)| s.active(today)).map(|(i, _)| i).collect();
            if active.is_empty() {
                ui.label(dim("No major shower is active today. The table still lists them below."));
            }
            egui::Grid::new("meteor-active").striped(true).num_columns(4).spacing([16.0, 3.0]).show(ui, |ui| {
                ui.label(RichText::new("Shower").strong());
                ui.label(RichText::new("Peak").strong());
                ui.label(RichText::new("Expected /h").strong());
                ui.label(RichText::new("Counted /h").strong());
                ui.end_row();
                for &i in &active {
                    let s = &SHOWERS[i];
                    if ui.selectable_label(self.meteors.selected == Some(i), s.name).clicked() {
                        self.meteors.selected = Some(i);
                    }
                    ui.label(format!("{}/{}", s.peak.0, s.peak.1));
                    ui.label(format!("~{:.0} (ZHR {})", s.expected_rate(today), s.zhr))
                        .on_hover_text("The peak zenithal hourly rate scaled down with the distance from the peak. The ionosphere, the radiant's altitude and the equipment all change what you actually hear.");
                    ui.label(dim("— (echo counter)")).on_hover_text("The counted rate comes from the meteor-scatter echo counter, a separate tool.");
                    ui.end_row();
                }
            });
        }

        if theme::fold(ui, "Tonight's radiant windows", "Pick a shower to see its radiant's altitude at the forward-scatter point, hour by hour") {
            match self.meteors.selected {
                None => _ = ui.label(dim("Pick a shower above, or from the whole table.")),
                Some(i) => {
                    let s = &SHOWERS[i];
                    ui.label(RichText::new(s.name).strong().size(15.0));
                    ui.label(dim(&format!(
                        "Radiant RA {:.0}° Dec {:+.0}° (J2000) · geocentric velocity {:.0} km/s · active {}/{}–{}/{}, peak {}/{}",
                        s.ra, s.dec, s.v_kms, s.start.0, s.start.1, s.end.0, s.end.1, s.peak.0, s.peak.1
                    )));
                    let mid_geo = Geo { lat: mid.0, lon: mid.1, alt_km: 0.0 };
                    let rows = radiant_night(mid_geo, s.ra, s.dec, now);
                    egui::Grid::new("meteor-night").striped(true).num_columns(4).spacing([16.0, 3.0]).show(ui, |ui| {
                        ui.label(RichText::new("Local time").strong());
                        ui.label(RichText::new("Altitude").strong());
                        ui.label(RichText::new("Azimuth").strong());
                        ui.label(RichText::new("Window").strong());
                        ui.end_row();
                        for (t, alt, az, w) in rows {
                            use chrono::Timelike;
                            let hh = crate::platform::local(t).hour();
                            ui.label(format!("{hh:02}:00"));
                            ui.label(format!("{alt:.0}°"));
                            ui.label(format!("{az:.0}°"));
                            match w {
                                Some(win) => _ = ui.label(RichText::new(win.label()).color(theme::ACCENT)),
                                None => _ = ui.label(dim(if alt < 0.0 { "below" } else { "—" })),
                            }
                            ui.end_row();
                        }
                    });
                }
            }
        }

        if theme::fold(ui, "All showers", "The full built-in table, with radiants and velocities") {
            egui::Grid::new("meteor-all").striped(true).num_columns(5).spacing([14.0, 3.0]).show(ui, |ui| {
                for s in SHOWERS {
                    let active = s.active(today);
                    if ui.selectable_label(false, if active { RichText::new(s.name).color(theme::ACCENT) } else { RichText::new(s.name) }).clicked() {
                        self.meteors.selected = SHOWERS.iter().position(|x| std::ptr::eq(x, s));
                    }
                    ui.label(format!("{}/{}–{}/{}", s.start.0, s.start.1, s.end.0, s.end.1));
                    ui.label(format!("ZHR {}", s.zhr));
                    ui.label(format!("RA {:.0}° Dec {:+.0}°", s.ra, s.dec));
                    ui.label(format!("{:.0} km/s", s.v_kms));
                    ui.end_row();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(name: &str) -> &'static Shower {
        SHOWERS.iter().find(|s| s.name == name).unwrap()
    }

    #[test]
    fn shower_active_at_peak_not_far_off() {
        let perseids = find("Perseids");
        assert!(perseids.active((8, 12)), "active on its peak");
        assert!(!perseids.active((1, 1)), "inactive in January");
        assert!(perseids.expected_rate((8, 12)) > perseids.expected_rate((8, 24)));
        assert_eq!(perseids.expected_rate((1, 1)), 0.0);
        // A window that spans the New Year.
        let quad = find("Quadrantids");
        assert!(quad.active((12, 30)) && quad.active((1, 3)) && !quad.active((6, 1)));
    }

    #[test]
    fn window_classification() {
        assert_eq!(window_of(70.0, false), Some(Window::High));
        assert_eq!(window_of(40.0, true), Some(Window::Rising));
        assert_eq!(window_of(40.0, false), Some(Window::Setting));
        assert_eq!(window_of(60.0, true), None); // the 55–65° gap
        assert_eq!(window_of(10.0, true), None); // too low
    }

    #[test]
    fn radiant_altitude_at_the_zenith() {
        // A radiant placed on the local meridian at the observer's declination stands overhead:
        // this checks the RA/Dec→Alt/Az path (precession included) against the 90° reference.
        let t = 1_765_000_000.0;
        let obs = Geo { lat: 30.0, lon: 0.0, alt_km: 0.0 };
        let ra = (sky::gmst_deg(t) + obs.lon).rem_euclid(360.0); // hour angle zero
        let rows = radiant_night(obs, ra, obs.lat, t);
        assert!(rows[0].1 > 89.0, "altitude {} should be near 90", rows[0].1);
        assert_eq!(rows[0].3, Some(Window::High));
    }

    #[test]
    fn midpoint_is_on_the_great_circle() {
        // Halfway from the equator/prime-meridian to the equator at 90°E is the equator at 45°E.
        let (lat, lon) = great_circle_midpoint((0.0, 0.0), (0.0, 90.0));
        assert!(lat.abs() < 1e-6 && (lon - 45.0).abs() < 1e-6, "{lat} {lon}");
        // Two points at the same latitude: the midpoint bulges polewards and sits on their
        // meridian of symmetry.
        let (lat, lon) = great_circle_midpoint((45.0, -40.0), (45.0, 40.0));
        assert!(lon.abs() < 1e-6 && lat > 45.0, "{lat} {lon}");
        // Identical points map to themselves.
        let (lat, lon) = great_circle_midpoint((47.35, 5.52), (47.35, 5.52));
        assert!((lat - 47.35).abs() < 1e-6 && (lon - 5.52).abs() < 1e-6, "{lat} {lon}");
    }
}
