//! 📊 Level meter (Tools): a large meter of the selected receiver's level with peak hold and a
//! tone whose pitch follows the level, for finding a transmitter with a directional antenna (a fox
//! hunt); and a bug-detector mode that steps the radio through the bands hidden transmitters use
//! (GSM and LTE uplinks, ISM, 2.4 GHz; those the radio reaches) and beeps when a band's strongest
//! signal is above that band's level. Levels only: nothing is decoded.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Stroke, Vec2};
use sdr_core::Command;
use sdr_session::activity::noise_floor;

/// The meter's scale, dBFS: the same as the receiver's signal meter.
const LO_DB: f32 = -120.0;
const HI_DB: f32 = 0.0;

/// Bands a bug or tracker sends on (the phone networks' uplinks: what a handset or a GSM bug sends),
/// (name, from Hz, to Hz).
pub(crate) const BANDS: &[(&str, f64, f64)] = &[
    ("ISM 433 MHz", 433.05e6, 434.79e6),
    ("LTE 800 uplink", 832e6, 862e6),
    ("ISM 868 MHz", 863e6, 870e6),
    ("GSM 900 uplink", 880e6, 915e6),
    ("GSM 1800 uplink", 1710e6, 1785e6),
    ("2.4 GHz (Wi-Fi, Bluetooth, cameras)", 2400e6, 2483.5e6),
];
/// Default beep level, dB above the noise floor.
const BEEP_DB: f32 = 20.0;
/// Time on each step, and the part of it the radio needs to settle after the retune.
const DWELL_S: f64 = 0.6;
const SETTLE_S: f64 = 0.25;

pub(crate) struct Fox {
    pub(crate) open: bool,
    /// Highest level since the last reset, dBFS.
    peak: Option<f32>,
    /// Play a tone whose pitch follows the level.
    tone: bool,
    last_tone: f64,
    pub(crate) hunt: Option<Hunt>,
    /// The Bug detector tab is in front (else the meter).
    bugs: bool,
    /// Beep level per band (as [`BANDS`]), dB above the noise floor.
    levels: Vec<f32>,
    /// The spectrum ±[`MINI_HZ`] around the selected receiver, dB.
    mini: Vec<f32>,
    /// Longitude (° E) of another geostationary satellite to point at.
    sat_lon: f64,
}

/// Half the width of the mini spectrum around the receiver, Hz.
const MINI_HZ: f64 = 25e3;

/// Inmarsat-C carriers and their satellites' longitudes (° E): (name, Hz, longitude).
const INMARSAT_C: [(&str, f64, f64); 4] = [
    ("IOR (Alphasat)", 1537.100e6, 25.0),
    ("AOR-E", 1541.450e6, -54.0),
    ("POR", 1541.450e6, 143.5),
    ("AOR-W", 1537.700e6, -98.0),
];

impl Default for Fox {
    fn default() -> Self {
        Self { open: false, peak: None, tone: false, last_tone: 0.0, hunt: None, bugs: false, levels: vec![BEEP_DB; BANDS.len()], mini: Vec::new(), sat_lon: 0.0 }
    }
}

/// The bug-detector round: the steps (band, radio centre), where it is, when that step was tuned,
/// the strongest level above the noise per band this round and in the last full round, and the
/// tuning to put back.
pub(crate) struct Hunt {
    steps: Vec<(usize, f64)>,
    at: usize,
    since: f64,
    now: Vec<Option<f32>>,
    last: Vec<Option<f32>>,
    restore: f64,
}

/// Each band the radio reaches (`ranges` empty: all), cut into slices of 80 % of the sample rate:
/// (band, centre Hz), band by band.
pub(crate) fn steps(ranges: &[(f64, f64)], rate: f64) -> Vec<(usize, f64)> {
    let width = (0.8 * rate).max(1e3);
    let reach = |hz: f64| ranges.is_empty() || ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&hz));
    BANDS
        .iter()
        .enumerate()
        .filter(|(_, b)| reach(b.1) && reach(b.2))
        .flat_map(|(i, &(_, lo, hi))| {
            let n = ((hi - lo) / width).ceil().max(1.0) as usize;
            let w = (hi - lo) / n as f64;
            (0..n).map(move |k| (i, lo + w * (k as f64 + 0.5)))
        })
        .collect()
}

/// The strongest bin between `lo` and `hi` Hz in a spectrum, dB above its noise floor; the radio's
/// DC spike in the middle is left out. `None` when the band is not in view.
pub(crate) fn band_level(db: &[f32], center: f64, rate: f64, lo: f64, hi: f64) -> Option<f32> {
    let n = db.len();
    let bin = |hz: f64| (((hz - center) / rate + 0.5) * n as f64).clamp(0.0, n as f64) as usize;
    let floor = noise_floor(db);
    (bin(lo)..bin(hi)).filter(|k| k.abs_diff(n / 2) > 3).map(|k| db[k]).max_by(f32::total_cmp).map(|p| p - floor)
}

/// Tone pitch for a level as a fraction of the scale: 300 Hz at the bottom, 1800 Hz at the top.
pub(crate) fn pitch(frac: f32) -> f32 {
    300.0 + 1500.0 * frac.clamp(0.0, 1.0)
}

/// Where `db` sits on the meter's scale, 0..1.
fn frac(db: f32) -> f32 {
    ((db - LO_DB) / (HI_DB - LO_DB)).clamp(0.0, 1.0)
}

impl App {
    /// Every UI frame: the tone, the bug detector's steps, and the tab when open.
    pub(crate) fn fox_frame(&mut self, ctx: &egui::Context) {
        let level = self.selected_channel().map(|c| c.level_db);
        let f = &mut self.fox;
        if let Some(l) = level.filter(|_| f.open) {
            f.peak = Some(f.peak.map_or(l, |p| p.max(l)));
        }
        if f.open && f.tone && f.hunt.is_none() && self.now - f.last_tone >= 0.2 && let Some(l) = level {
            f.last_tone = self.now;
            self.sweep_beep(pitch(frac(l)), 0.18);
        }
        if let Some(h) = &mut self.fox.hunt
            && self.now - h.since >= DWELL_S
        {
            h.at = (h.at + 1) % h.steps.len();
            if h.at == 0 {
                h.last = std::mem::replace(&mut h.now, vec![None; BANDS.len()]);
            }
            h.since = self.now;
            let hz = h.steps[h.at].1;
            self.rig.engine.send(Command::SetFrequency { hz });
        }
        if self.fox.hunt.is_some() || self.fox.open {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !self.fox.open {
            if self.fox.hunt.is_some() {
                self.fox_stop();
            }
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "fox", "📊  Level meter", &mut open, [720.0, 520.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.fox_body(ui));
        });
        self.fox.open = open;
    }

    /// Every spectrum: the bug detector's level in the band it is on, and its beep.
    pub(crate) fn fox_feed(&mut self, center: f64, rate: f64, db: &[f32]) {
        if self.fox.open && !self.fox.bugs && !db.is_empty()
            && let Some(hz) = self.selected_channel().map(|c| center + c.offset_hz)
        {
            let n = db.len();
            let bin = |f: f64| (((f - center) / rate + 0.5) * n as f64).clamp(0.0, n as f64) as usize;
            self.fox.mini = db[bin(hz - MINI_HZ)..bin(hz + MINI_HZ)].to_vec();
        }
        let Some(h) = &mut self.fox.hunt else { return };
        let (band, hz) = h.steps[h.at];
        // Spectra from before the retune, or while the radio settles, do not count (the radio may
        // land a little off the asked centre; steps are 80 % of the rate apart).
        if (center - hz).abs() > 0.25 * rate || self.now - h.since < SETTLE_S || db.is_empty() {
            return;
        }
        let (_, lo, hi) = BANDS[band];
        let Some(above) = band_level(db, center, rate, lo, hi) else { return };
        let best = h.now[band].map_or(above, |b| b.max(above));
        h.now[band] = Some(best);
        if above >= self.fox.levels[band] && self.now - self.fox.last_tone >= 0.3 {
            self.fox.last_tone = self.now;
            self.sweep_beep(pitch(above / 60.0), 0.15);
        }
    }

    /// Opens the Level meter on its pointing aid (from the STD-C card).
    pub(crate) fn open_pointing(&mut self) {
        self.fox.open = true;
        self.fox.bugs = false;
    }

    /// The ±25 kHz around the receiver, and where the geostationary satellites are from here.
    fn fox_pointing(&mut self, ui: &mut egui::Ui) {
        let mini = &self.fox.mini;
        if mini.len() > 1 {
            ui.label(RichText::new("±25 kHz around the receiver").small().color(theme::TEXT_DIM));
            let width = ui.available_width().min(680.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 80.0), egui::Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 0.0, theme::BG);
            let (lo, hi) = mini.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            let span = (hi - lo).max(10.0);
            let pts = mini.iter().enumerate().map(|(i, &v)| egui::pos2(rect.left() + rect.width() * i as f32 / (mini.len() - 1) as f32, rect.bottom() - rect.height() * (v - lo) / span)).collect();
            p.add(egui::Shape::line(pts, Stroke::new(1.5, theme::GOOD)));
            p.line_segment([rect.center_top(), rect.center_bottom()], Stroke::new(1.0, theme::ACCENT));
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Point at a geostationary satellite").strong())
            .on_hover_text("Azimuth is degrees clockwise from true north (a compass shows magnetic north: correct for the local declination); elevation is degrees above the horizon. Turn the antenna for the highest level, by eye or by the tone.");
        let Some((lat, lon)) = self.prefs.location else {
            ui.label(RichText::new("Set your location (Map or Settings) to see where to point.").color(theme::TEXT_DIM));
            return;
        };
        let look = |sat_lon: f64| {
            let (az, el) = sdr_sat::geostationary_look(sdr_sat::Geo { lat, lon, alt_km: 0.0 }, sat_lon);
            if el < 0.0 { "below the horizon".to_string() } else { format!("azimuth {az:.1}° · elevation {el:.1}°") }
        };
        let mut tune = None;
        egui::Grid::new("fox_geo").num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
            for (name, hz, sat) in INMARSAT_C {
                ui.label(format!("Inmarsat-C {name}"));
                ui.label(format!("{:.3} MHz · {:.1}° {}", hz / 1e6, sat.abs(), if sat < 0.0 { "W" } else { "E" }));
                ui.label(look(sat));
                if ui.small_button("Tune").on_hover_text("Put the selected receiver on this carrier (about 8 dB above the noise decodes well)").clicked() {
                    tune = Some(hz);
                }
                ui.end_row();
            }
            ui.label("Other satellite at");
            ui.add(egui::DragValue::new(&mut self.fox.sat_lon).range(-180.0..=180.0).speed(0.1).suffix("° E"));
            ui.label(look(self.fox.sat_lon));
            ui.end_row();
        });
        if let Some(hz) = tune {
            self.tune_to(hz);
        }
    }

    fn fox_start(&mut self) {
        let steps = steps(&self.rig.frequency_ranges, self.rig.rate);
        let Some(&(_, hz)) = steps.first() else {
            self.toast("None of the bug detector's bands is in this radio's range", true);
            return;
        };
        self.rig.engine.send(Command::SetFrequency { hz });
        let none = vec![None; BANDS.len()];
        self.fox.hunt = Some(Hunt { steps, at: 0, since: self.now, now: none.clone(), last: none, restore: self.rig.center_hz });
    }

    /// Stops the bug detector and tunes the radio back.
    fn fox_stop(&mut self) {
        if let Some(h) = self.fox.hunt.take() {
            self.rig.engine.send(Command::SetFrequency { hz: h.restore });
        }
    }

    fn fox_body(&mut self, ui: &mut egui::Ui) {
        theme::page(ui, "Level meter", "Find a transmitter: walk with the radio and watch the level rise.", "The selected receiver's level, large, with the highest level held. Turn a directional antenna and walk towards where it peaks; tick the tone to hear the level rise and fall without looking. Near the transmitter the radio overloads: lower the gain in the Radio tab, or take the antenna off.");
        let hunting = self.fox.hunt.is_some();
        theme::tabs(
            ui,
            &mut self.fox.bugs,
            &[
                (false, "Level", "The selected receiver's level, large, with peak hold and a tone"),
                (true, if hunting { "Bug detector •" } else { "Bug detector" }, "Steps through the bands hidden transmitters use and beeps on a strong signal"),
            ],
        );
        if self.fox.bugs {
            return self.fox_bugs(ui);
        }
        match self.selected_channel().map(|c| c.level_db) {
            None => _ = ui.label(RichText::new("No receiver selected: click the signal in the spectrum to put one on it.").color(theme::TEXT_DIM)),
            Some(level) => {
                let width = ui.available_width().min(680.0);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 56.0), egui::Sense::hover());
                let p = ui.painter_at(rect);
                let bar = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + 36.0));
                p.rect_filled(bar, 0.0, theme::BG);
                let x = |db: f32| bar.left() + bar.width() * frac(db);
                p.rect_filled(egui::Rect::from_min_max(bar.min, egui::pos2(x(level), bar.bottom())), 0.0, if level > -10.0 { theme::WARN } else { theme::GOOD });
                if let Some(peak) = self.fox.peak {
                    p.line_segment([egui::pos2(x(peak), bar.top()), egui::pos2(x(peak), bar.bottom())], Stroke::new(3.0, theme::ACCENT));
                }
                for db in (LO_DB as i32..=HI_DB as i32).step_by(20) {
                    p.text(egui::pos2(x(db as f32), bar.bottom() + 2.0), egui::Align2::CENTER_TOP, db.to_string(), egui::FontId::proportional(10.0), *theme::TEXT_FAINT);
                }
                let peak = self.fox.peak.map_or(String::new(), |p| format!("   peak {p:.0}"));
                let text = format!("{level:.0} dBFS{peak}");
                resp.widget_info(|| {
                    let mut i = egui::WidgetInfo::labeled(egui::Role::Meter, true, &text);
                    i.value = Some(level as f64);
                    i
                });
                ui.label(RichText::new(text).size(28.0).strong());
                ui.horizontal(|ui| {
                    if ui.button("Reset peak").on_hover_text("Forget the highest level and start holding again").clicked() {
                        self.fox.peak = None;
                    }
                    ui.add_enabled(self.audio_enabled, egui::Checkbox::new(&mut self.fox.tone, "Tone"))
                        .on_hover_text("A short tone five times a second: the stronger the signal, the higher the pitch")
                        .on_disabled_hover_text("No sound output");
                });
            }
        }
        self.fox_pointing(ui);
    }

    /// The bug detector: Start, then each band's level against its beep level.
    fn fox_bugs(&mut self, ui: &mut egui::Ui) {
        theme::page_intro(ui, "Looks for hidden transmitters in a room. Switch off your own phone, Wi-Fi and Bluetooth first.", "Steps the radio through the bands hidden transmitters use and beeps when a band's strongest signal is above its level (dB above the noise). The radio's receivers hear other frequencies while it steps; the tuning comes back on Stop.");
        let hunting = self.fox.hunt.is_some();
        if ui.add_enabled(self.rig.device.is_some() || hunting, theme::primary(if hunting { "⏹  Stop" } else { "▶  Start" }, hunting))
            .on_disabled_hover_text("Open a radio first")
            .clicked()
        {
            if hunting { self.fox_stop() } else { self.fox_start() }
        }
        let reach = steps(&self.rig.frequency_ranges, self.rig.rate);
        egui::Grid::new("fox_bands").num_columns(5).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
            for h in ["Band", "MHz", "Now", "Last round", "Beep above"] {
                ui.label(RichText::new(h).small().strong());
            }
            ui.end_row();
            for (i, &(name, lo, hi)) in BANDS.iter().enumerate() {
                let reached = reach.iter().any(|s| s.0 == i);
                let here = self.fox.hunt.as_ref().is_some_and(|h| h.steps[h.at].0 == i);
                ui.label(if here { RichText::new(name).strong().color(theme::ACCENT) } else if reached { RichText::new(name) } else { RichText::new(name).color(theme::TEXT_FAINT) })
                    .on_hover_text(if reached { "In this radio's range" } else { "Out of this radio's range: skipped" });
                ui.label(format!("{:.1}–{:.1}", lo / 1e6, hi / 1e6));
                let show = |ui: &mut egui::Ui, v: Option<f32>, at: f32| match v {
                    Some(v) => _ = ui.label(RichText::new(format!("{v:.0} dB")).color(if v >= at { theme::BAD } else { theme::TEXT })),
                    None => _ = ui.label("–"),
                };
                let at = self.fox.levels[i];
                let (now, last) = self.fox.hunt.as_ref().map_or((None, None), |h| (h.now[i], h.last[i]));
                show(ui, now, at);
                show(ui, last, at);
                ui.add(egui::DragValue::new(&mut self.fox.levels[i]).range(3.0..=60.0).suffix(" dB").speed(0.5));
                ui.end_row();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_cover_reachable_bands() {
        // An RTL-SDR (up to 1.766 GHz) at 2.4 MS/s: no 2.4 GHz; GSM 900's 35 MHz in 19 slices.
        let s = steps(&[(24e6, 1.766e9)], 2.4e6);
        assert!(!s.iter().any(|x| x.0 == 5));
        let gsm: Vec<f64> = s.iter().filter(|x| x.0 == 3).map(|x| x.1).collect();
        assert_eq!(gsm.len(), 19);
        assert!(gsm[0] > 880e6 && gsm[0] < 881e6 && *gsm.last().unwrap() < 915e6);
        // The 433 MHz band fits in one look.
        assert_eq!(s.iter().filter(|x| x.0 == 0).count(), 1);
        // No ranges known: every band; a radio below every band: none.
        assert!(steps(&[], 20e6).iter().any(|x| x.0 == 5));
        assert!(steps(&[(0.5e6, 30e6)], 2.4e6).is_empty());
    }

    #[test]
    fn level_in_band() {
        let mut db = vec![-90.0f32; 1024];
        db[800] = -40.0;
        // 1024 bins over 2 MHz around 434 MHz: bin 800 is 434.5625 MHz.
        let l = band_level(&db, 434e6, 2e6, 434.5e6, 434.6e6).unwrap();
        assert!((l - 50.0).abs() < 0.5, "{l}");
        assert_eq!(band_level(&db, 434e6, 2e6, 433.1e6, 433.2e6), Some(0.0));
        assert!(band_level(&db, 434e6, 2e6, 900e6, 901e6).is_none());
    }

    #[test]
    fn pitch_follows_level() {
        assert_eq!(pitch(0.0), 300.0);
        assert_eq!(pitch(1.0), 1800.0);
        assert!(pitch(frac(-50.0)) > pitch(frac(-80.0)));
        assert_eq!(pitch(2.0), 1800.0);
    }
}
