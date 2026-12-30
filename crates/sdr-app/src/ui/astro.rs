//! Radio astronomy and noise figure, as a main-area tab: a hydrogen-line spectrometer (a long
//! average of the spectrum, frequency switching or a recorded reference as the baseline, a
//! frequency or radial-velocity axis, CSV), a long spectrogram of the selected receiver's band for
//! Radio JOVE and VLF sferics and whistlers, and the Y-factor noise figure. Fed by the spectrum
//! frames (about 25 a second), so it also works on recordings and in the browser. Receive only.

use super::decoders::unix_now;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText, Sense, Stroke, Vec2};
use sdr_ch_radio::Mode;
use sdr_core::Command;
use sdr_dsp::astro::{self, HI_REST_HZ, Integration};
use sdr_dsp::noisefig;
use std::collections::VecDeque;
use web_time::{Duration, Instant};

/// Seconds per frequency-switching phase; frames in the first half second after a retune still
/// carry the old tuning in the display's averaging and are dropped.
const SWITCH_S: f64 = 5.0;
const SETTLE: Duration = Duration::from_millis(500);
/// Spectrogram rows kept (the shared waterfall's height).
const ROWS: usize = 360;
/// Noise-figure points across the band.
const NF_POINTS: usize = 16;

#[derive(Clone, Copy, PartialEq)]
enum Baseline {
    Switch,
    Reference,
    Raw,
}

/// Spectra summed at one tuning.
#[derive(Default, Clone)]
struct Sum {
    int: Integration,
    centre: f64,
    rate: f64,
}

impl Sum {
    fn at(centre: f64, rate: f64) -> Self {
        Self { int: Integration::default(), centre, rate }
    }
    /// Adds the frame when it was taken at this tuning.
    fn feed(&mut self, centre: f64, rate: f64, db: &[f32]) -> bool {
        let here = (centre - self.centre).abs() < 1e3 && rate == self.rate;
        if here {
            self.int.add_db(db);
        }
        here
    }
}

struct Run {
    mode: Baseline,
    /// Recording the reference spectrum rather than a measurement.
    reference: bool,
    on: Sum,
    off: Sum,
    started: Instant,
    start_unix: f64,
    secs: f64,
    phase_on: bool,
    settle: Instant,
}

pub(crate) struct Astro {
    pub(crate) open: bool,
    baseline: Baseline,
    switch_mhz: f64,
    integrate_s: f64,
    smooth: usize,
    velocity: bool,
    lsr: bool,
    az: f64,
    el: f64,
    run: Option<Run>,
    done: Option<Run>,
    reference: Option<Sum>,
    /// Long spectrogram: seconds per row, the rows, the row being summed and the bins it covers.
    row_s: f64,
    wf: super::spectrum::Waterfall,
    row: Integration,
    row_bins: (usize, usize),
    row_t: Option<Instant>,
    floor: Option<f32>,
    power: VecDeque<f32>,
    /// Noise figure: seconds per measurement, the one running (source on?) and the two results.
    nf_secs: f64,
    nf_run: Option<(bool, Sum, Instant)>,
    nf_off: Option<Sum>,
    nf_on: Option<Sum>,
}

impl Default for Astro {
    fn default() -> Self {
        Self {
            open: false,
            baseline: Baseline::Switch,
            switch_mhz: 0.0,
            integrate_s: 120.0,
            smooth: 8,
            velocity: true,
            lsr: false,
            az: 180.0,
            el: 45.0,
            run: None,
            done: None,
            reference: None,
            row_s: 0.5,
            wf: Default::default(),
            row: Integration::default(),
            row_bins: (0, 0),
            row_t: None,
            floor: None,
            power: VecDeque::new(),
            nf_secs: 5.0,
            nf_run: None,
            nf_off: None,
            nf_on: None,
        }
    }
}

/// The spectrum to show: values per bin, centre, rate, and whether they are relative to a baseline
/// (fraction) or raw (dB).
fn values(run: &Run, reference: Option<&Sum>) -> Option<(Vec<f64>, f64, f64, bool)> {
    let on = &run.on;
    if on.int.frames == 0 {
        return None;
    }
    let base = match (run.reference, run.mode) {
        (false, Baseline::Switch) => Some(&run.off),
        (false, Baseline::Reference) => reference,
        _ => None,
    };
    match base {
        Some(b) if b.int.frames > 0 && b.int.sum.len() == on.int.sum.len() && b.rate == on.rate => {
            Some((astro::relative(&on.int.mean(), &b.int.mean()), on.centre, on.rate, true))
        }
        Some(_) => None,
        None => Some((on.int.mean().iter().map(|p| 10.0 * p.max(1e-20).log10()).collect(), on.centre, on.rate, false)),
    }
}

/// `frequency_hz,radial_velocity_km_s,lsr_velocity_km_s,<unit>` per bin.
#[cfg(not(target_arch = "wasm32"))]
fn csv(vals: &[f64], centre: f64, rate: f64, relative: bool, lsr_ms: Option<f64>) -> String {
    let mut out = format!("frequency_hz,radial_velocity_km_s,lsr_velocity_km_s,{}\n", if relative { "above_baseline_fraction" } else { "power_db" });
    for (i, v) in vals.iter().enumerate() {
        let f = astro::bin_hz(i, vals.len(), centre, rate);
        let vr = astro::radio_velocity(f, HI_REST_HZ);
        let lsr = lsr_ms.map_or(String::new(), |c| format!("{:.3}", (vr + c) / 1e3));
        out += &format!("{f:.1},{:.3},{lsr},{v:.6e}\n", vr / 1e3);
    }
    out
}

/// Draws `ys` against `xs` (0..1 across), with labels under it; returns the response for hovering.
fn line_plot(ui: &mut egui::Ui, xs: &[f32], ys: &[f64], height: f32, marker: Option<f32>) -> (egui::Response, egui::Rect, f64, f64) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 2.0, theme::BG);
    let inner = |i: usize| i >= ys.len() / 10 && i < ys.len() - ys.len() / 10;
    let (lo, hi) = ys.iter().enumerate().filter(|(i, _)| inner(*i)).fold((f64::MAX, f64::MIN), |(a, b), (_, v)| (a.min(*v), b.max(*v)));
    let span = (hi - lo).max(1e-9);
    let (lo, hi) = (lo - 0.05 * span, hi + 0.05 * span);
    let y = |v: f64| rect.bottom() - ((v - lo) / (hi - lo)) as f32 * rect.height();
    let pts: Vec<egui::Pos2> = xs.iter().zip(ys).map(|(x, v)| egui::pos2(rect.left() + x * rect.width(), y(*v).clamp(rect.top(), rect.bottom()))).collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.2, theme::ACCENT)));
    if lo < 0.0 && hi > 0.0 {
        p.hline(rect.x_range(), y(0.0), Stroke::new(1.0, theme::TEXT_DIM.gamma_multiply(0.4)));
    }
    if let Some(m) = marker {
        let x = rect.left() + m * rect.width();
        p.vline(x, rect.y_range(), Stroke::new(1.0, theme::WARN.gamma_multiply(0.7)));
    }
    (resp, rect, lo, hi)
}

impl App {
    /// Each spectrum frame: the spectrogram row, the hydrogen-line sums, the noise measurement.
    pub(crate) fn astro_feed(&mut self, centre: f64, rate: f64, db: &[f32]) {
        if !self.astro.open || db.is_empty() {
            return;
        }
        self.astro_row(centre, rate, db);
        let a = &mut self.astro;
        if let Some(r) = &mut a.run
            && Instant::now() >= r.settle
            && !r.on.feed(centre, rate, db)
        {
            r.off.feed(centre, rate, db);
        }
        if let Some((_, s, _)) = &mut a.nf_run {
            s.feed(centre, rate, db);
        }
    }

    /// The selected receiver's band (the whole span without one), summed into a row every `row_s`.
    fn astro_row(&mut self, centre: f64, rate: f64, db: &[f32]) {
        let n = db.len();
        let (lo, hi) = match self.selected_channel() {
            Some(c) => {
                let (f, bw) = (centre + c.offset_hz, c.settings.bandwidth_hz);
                match c.settings.mode {
                    Mode::Usb => (f, f + bw),
                    Mode::Lsb => (f - bw, f),
                    _ => (f - bw / 2.0, f + bw / 2.0),
                }
            }
            None => (centre - rate / 2.0, centre + rate / 2.0),
        };
        let bin = |hz: f64| (((hz - centre) / rate + 0.5) * n as f64).clamp(0.0, n as f64) as usize;
        let (mut i0, mut i1) = (bin(lo), bin(hi));
        if i1 < i0 + 2 {
            (i0, i1) = (i0.min(n - 2), (i0.min(n - 2) + 2).min(n));
        }
        let max_w = self.ctx.input(|i| i.max_texture_side);
        let a = &mut self.astro;
        if a.row_bins != (i0, i1) {
            (a.row_bins, a.row, a.row_t) = ((i0, i1), Integration::default(), None);
        }
        a.row.add_db(&db[i0..i1]);
        let t = *a.row_t.get_or_insert_with(Instant::now);
        if t.elapsed().as_secs_f64() < a.row_s {
            return;
        }
        let row: Vec<f32> = a.row.mean().iter().map(|p| (10.0 * p.max(1e-20).log10()) as f32).collect();
        (a.row, a.row_t) = (Integration::default(), Some(Instant::now()));
        let mut sorted = row.clone();
        sorted.sort_by(f32::total_cmp);
        let median = sorted[sorted.len() / 2];
        // A slowly following floor: bursts across the whole band still stand out.
        let floor = a.floor.map_or(median, |f| f + 0.05 * (median - f));
        a.floor = Some(floor);
        a.wf.push_row(&row, (floor - 3.0, floor + 20.0), max_w);
        a.power.push_back(10.0 * (row.iter().map(|d| 10f32.powf(d / 10.0)).sum::<f32>() / row.len() as f32).log10());
        if a.power.len() > ROWS {
            a.power.pop_front();
        }
    }

    pub(crate) fn astro_frame(&mut self, ctx: &egui::Context) {
        if !self.astro.open {
            return;
        }
        self.astro_tick();
        ctx.request_repaint_after(Duration::from_millis(250));
        let mut open = true;
        self.managed_window(ctx, "astro", "🔭  Radio astronomy", &mut open, [900.0, 760.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                app.hline_body(ui);
                ui.add_space(10.0);
                app.spectrogram_body(ui);
                ui.add_space(10.0);
                app.nf_body(ui);
            });
        });
        if !open {
            self.astro_stop();
            self.astro.open = false;
        }
    }

    /// Switches the radio between the two tunings and ends runs whose time is up.
    fn astro_tick(&mut self) {
        let mut retune = None;
        let mut finished = false;
        if let Some(r) = &mut self.astro.run {
            r.secs = r.started.elapsed().as_secs_f64();
            if r.mode == Baseline::Switch && !r.reference {
                let on = ((r.secs / SWITCH_S) as u64).is_multiple_of(2);
                if on != r.phase_on {
                    r.phase_on = on;
                    r.settle = Instant::now() + SETTLE;
                    retune = Some(if on { r.on.centre } else { r.off.centre });
                }
            }
            finished = r.secs >= self.astro.integrate_s;
        }
        if let Some(hz) = retune {
            self.rig.engine.send(Command::SetFrequency { hz });
        }
        if finished {
            self.astro_stop();
        }
        if let Some((on, s, t)) = self.astro.nf_run.take() {
            if t.elapsed().as_secs_f64() < self.astro.nf_secs {
                self.astro.nf_run = Some((on, s, t));
            } else if on {
                self.astro.nf_on = Some(s);
            } else {
                self.astro.nf_off = Some(s);
            }
        }
    }

    /// Ends a hydrogen-line run early or on time: back to the line's tuning, the result kept.
    fn astro_stop(&mut self) {
        let Some(r) = self.astro.run.take() else { return };
        if !r.phase_on {
            self.rig.engine.send(Command::SetFrequency { hz: r.on.centre });
        }
        if r.reference {
            self.astro.reference = Some(r.on.clone());
        }
        self.astro.done = Some(r);
    }

    fn hline_start(&mut self, reference: bool) {
        let (centre, rate) = (self.rig.center_hz, self.rig.rate);
        let a = &mut self.astro;
        let now = Instant::now();
        a.run = Some(Run {
            mode: a.baseline,
            reference,
            on: Sum::at(centre, rate),
            off: Sum::at(centre + a.switch_mhz * 1e6, rate),
            started: now,
            start_unix: unix_now(),
            secs: 0.0,
            phase_on: true,
            settle: now,
        });
    }

    fn hline_body(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Hydrogen line (21 cm)");
        ui.add(egui::Label::new(RichText::new("Neutral hydrogen in the Milky Way glows at 1420.405751 MHz. Its Doppler shift tells how fast the gas in each spiral arm moves towards or away from us. Needs a dish or horn (a 1 m dish or a can feed sees the Milky Way), a low-noise amplifier at the feed (powered by the bias tee) and minutes of averaging. Point at the Milky Way, then at empty sky for a reference.").small().color(theme::TEXT_DIM)).wrap());
        let hw = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        let (centre, rate) = (self.rig.center_hz, self.rig.rate);
        let in_view = rate > 0.0 && (HI_REST_HZ - centre).abs() < rate / 2.0;
        if self.astro.switch_mhz == 0.0 && rate > 0.0 {
            self.astro.switch_mhz = (rate / 1e6).max(1.0).ceil();
        }
        let running = self.astro.run.is_some();
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(hw, egui::Button::new("Tune to the hydrogen line"))
                    .on_hover_text("Puts 1420.405751 MHz a quarter of the view width left of the centre, away from the radio's centre spike")
                    .on_disabled_hover_text("Needs a radio, not a recording")
                    .clicked()
                {
                    self.rig.engine.send(Command::SetFrequency { hz: HI_REST_HZ + rate / 4.0 });
                }
                ui.label("Resolution");
                egui::ComboBox::from_id_salt("astro-fft").selected_text(format!("{} ({} per bin)", self.rig.fft_size, fmt_hz(rate / self.rig.fft_size.max(1) as f64))).show_ui(ui, |ui| {
                    for n in [1024, 2048, 4096, 8192, 16384] {
                        if ui.selectable_value(&mut self.rig.fft_size, n, format!("{n}")).changed() {
                            self.rig.engine.send(Command::SetFftSize(n));
                            self.rig.waterfall.clear();
                        }
                    }
                });
                ui.label("Average for");
                ui.add(egui::DragValue::new(&mut self.astro.integrate_s).range(5.0..=36_000.0).speed(5.0).suffix(" s"));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Baseline");
                let a = &mut self.astro;
                ui.radio_value(&mut a.baseline, Baseline::Switch, "Frequency switching").on_hover_text(format!("Every {SWITCH_S:.0} s the radio steps off the line by the offset and back. The off spectrum has the same receiver shape without the hydrogen, so dividing by it leaves the line on a flat baseline."));
                ui.radio_value(&mut a.baseline, Baseline::Reference, "Reference spectrum").on_hover_text("Divide by a spectrum you recorded with the antenna on empty sky (or a 50 Ω load) at the same settings");
                ui.radio_value(&mut a.baseline, Baseline::Raw, "None (raw dB)");
                if a.baseline == Baseline::Switch {
                    ui.label("Offset");
                    ui.add(egui::DragValue::new(&mut a.switch_mhz).range(-50.0..=50.0).speed(0.1).suffix(" MHz")).on_hover_text("How far the off spectrum lies; more than half the view width keeps the hydrogen out of it");
                }
            });
        });
        if !in_view {
            ui.label(RichText::new("1420.405751 MHz is outside the current view: tune to the hydrogen line first.").small().color(theme::WARN));
        }
        ui.horizontal_wrapped(|ui| {
            match &self.astro.run {
                Some(r) => {
                    let what = if r.reference { "Recording the reference" } else { "Averaging" };
                    let frames = r.on.int.frames + r.off.int.frames;
                    ui.add(egui::ProgressBar::new((r.secs / self.astro.integrate_s) as f32).desired_width(260.0).text(format!("{what}… {:.0}/{:.0} s, {frames} spectra", r.secs, self.astro.integrate_s)));
                    if ui.button("■  Stop averaging").on_hover_text("Stop now and keep what was averaged").clicked() {
                        self.astro_stop();
                    }
                }
                None => {
                    let switch = self.astro.baseline == Baseline::Switch;
                    let why = if rate <= 0.0 {
                        Some("Open a radio or a recording first")
                    } else if switch && !hw {
                        Some("Frequency switching retunes the radio: use a reference or no baseline with a recording")
                    } else if self.astro.baseline == Baseline::Reference && self.astro.reference.is_none() {
                        Some("Record a reference spectrum first")
                    } else {
                        None
                    };
                    if ui.add_enabled(why.is_none(), egui::Button::new("▶  Start averaging")).on_disabled_hover_text(why.unwrap_or_default()).clicked() {
                        self.hline_start(false);
                    }
                    if ui.add_enabled(rate > 0.0, egui::Button::new("Record reference")).on_hover_text("Average with the antenna on empty sky, away from the Milky Way, or on a 50 Ω load; kept until you record another").clicked() {
                        self.hline_start(true);
                    }
                    if let Some(r) = &self.astro.reference {
                        ui.label(RichText::new(format!("reference: {} spectra", r.int.frames)).small().color(theme::TEXT_DIM));
                    }
                }
            }
        });
        let shown = self.astro.run.as_ref().or(self.astro.done.as_ref());
        let Some((vals, centre, rate, relative)) = shown.and_then(|r| values(r, self.astro.reference.as_ref())) else {
            ui.label(RichText::new("No spectrum yet.").small().color(theme::TEXT_DIM));
            return;
        };
        let mid = shown.map_or(unix_now(), |r| r.start_unix + r.secs / 2.0);
        ui.horizontal_wrapped(|ui| {
            let a = &mut self.astro;
            ui.label("Axis");
            ui.radio_value(&mut a.velocity, true, "Radial velocity");
            ui.radio_value(&mut a.velocity, false, "Frequency");
            ui.label("Smoothing");
            ui.add(egui::DragValue::new(&mut a.smooth).range(1..=128).suffix(" bins"));
        });
        let loc = self.prefs.location;
        ui.horizontal_wrapped(|ui| {
            let a = &mut self.astro;
            ui.add_enabled(loc.is_some(), egui::Checkbox::new(&mut a.lsr, "Correct to the local standard of rest"))
                .on_hover_text("Removes the Earth's spin, its orbit and the Sun's own motion (20 km/s), so velocities compare with sky surveys. Uses the clock, your location and where the antenna points.")
                .on_disabled_hover_text("Set your location on the Map first");
            if a.lsr && loc.is_some() {
                ui.label("Azimuth");
                ui.add(egui::DragValue::new(&mut a.az).range(0.0..=360.0).speed(0.5).suffix("°"));
                ui.label("Elevation");
                ui.add(egui::DragValue::new(&mut a.el).range(0.0..=90.0).speed(0.5).suffix("°"));
            }
        });
        let lsr = loc.filter(|_| self.astro.lsr).map(|(la, lo)| astro::lsr_correction(mid, la, lo, self.astro.az, self.astro.el));
        let n = vals.len();
        let smoothed = astro::smooth(&vals, self.astro.smooth);
        // Velocities only mean something around the line.
        let (vel, corr) = (self.astro.velocity && (HI_REST_HZ - centre).abs() < rate / 2.0, lsr.unwrap_or(0.0));
        let x_of = |i: usize| if vel { 1.0 - i as f32 / n as f32 } else { i as f32 / n as f32 };
        let xs: Vec<f32> = (0..n).map(x_of).collect();
        let scale = if relative { 100.0 } else { 1.0 };
        let ys: Vec<f64> = smoothed.iter().map(|v| v * scale).collect();
        let peak = relative.then(|| astro::peak_velocity(&vals, centre, rate, HI_REST_HZ, self.astro.smooth)).flatten();
        let peak_x = peak.map(|(v, _)| {
            let f = HI_REST_HZ * (1.0 - v / astro::C);
            x_of((((f - centre) / rate + 0.5) * n as f64).clamp(0.0, n as f64 - 1.0) as usize)
        });
        let (resp, rect, lo, hi) = line_plot(ui, &xs, &ys, 240.0, peak_x);
        let unit = if relative { "%" } else { " dB" };
        let label_at = |i: usize| {
            let f = astro::bin_hz(i, n, centre, rate);
            if vel { format!("{:+.0} km/s", (astro::radio_velocity(f, HI_REST_HZ) + corr) / 1e3) } else { format!("{:.3} MHz", f / 1e6) }
        };
        let font = egui::FontId::proportional(10.0);
        let p = ui.painter();
        p.text(rect.left_top() + Vec2::new(3.0, 2.0), egui::Align2::LEFT_TOP, format!("{hi:.2}{unit}"), font.clone(), *theme::TEXT_DIM);
        p.text(rect.left_bottom() + Vec2::new(3.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{lo:.2}{unit}"), font.clone(), *theme::TEXT_DIM);
        for k in 1..5 {
            let i = n * k / 5;
            p.text(egui::pos2(rect.left() + x_of(i) * rect.width(), rect.bottom() + 2.0), egui::Align2::CENTER_TOP, label_at(i), font.clone(), *theme::TEXT_DIM);
        }
        ui.add_space(14.0);
        if let Some(pos) = resp.hover_pos() {
            let u = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let i = ((if vel { 1.0 - u } else { u }) * n as f32).min(n as f32 - 1.0) as usize;
            let f = astro::bin_hz(i, n, centre, rate);
            let v = (astro::radio_velocity(f, HI_REST_HZ) + corr) / 1e3;
            resp.on_hover_text_at_pointer(format!("{:.4} MHz · {v:+.1} km/s · {:.2}{unit}", f / 1e6, ys[i]));
        }
        ui.horizontal_wrapped(|ui| {
            if let Some((v, h)) = peak {
                let lsr_txt = lsr.map_or(String::new(), |c| format!(" ({:+.1} km/s to the LSR)", (v + c) / 1e3));
                ui.label(RichText::new(format!("Strongest line: {:+.1} km/s{lsr_txt}, {:.2} % above the baseline", v / 1e3, h * 100.0)).strong());
            }
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button("💾  Save as CSV…").on_hover_text("Every bin: frequency, radial velocity, velocity to the LSR (when on) and the value, unsmoothed").clicked()
                && let Some(path) = rfd::FileDialog::new().set_file_name("hydrogen-line.csv").add_filter("Spreadsheet (CSV)", &["csv"]).save_file()
            {
                match std::fs::write(&path, csv(&vals, centre, rate, relative, lsr)) {
                    Ok(()) => self.toast(format!("Saved {}", path.display()), false),
                    Err(e) => self.error(format!("Could not write {}: {e}", path.display())),
                }
            }
        });
    }

    fn spectrogram_body(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Long spectrogram: Jupiter, the Sun, VLF");
        ui.add(egui::Label::new(RichText::new("The selected receiver's band over minutes, newest at the top, with its power below (a strip chart like Radio-SkyPipe). Radio JOVE: Jupiter's bursts sound like waves on a beach or popcorn at 18–22 MHz, mostly at night; the Sun's in the day. VLF: lightning clicks (sferics) and falling whistles (whistlers) at 0.3–11 kHz; needs a radio that tunes down to VLF or an up-converter (Settings › converter), an antenna far from mains wiring, and no direct-sampling RTL-SDR, which stops near 500 kHz.").small().color(theme::TEXT_DIM)).wrap());
        let presets: Vec<_> = sdr_ch_radio::presets::all().into_iter().filter(|p| p.group == "Radio astronomy" && p.hz < 1e9).collect();
        ui.horizontal_wrapped(|ui| {
            for p in &presets {
                if ui.button(&p.name).on_hover_text(format!("{}  {}\n{}", fmt_hz(p.hz), crate::app::mode_info(p.mode).0, p.note)).clicked() {
                    self.apply_preset(p);
                    // Jupiter's bursts last seconds (minutes of rows); a whistler about one second.
                    self.astro.row_s = if p.hz < 1e5 { 0.1 } else { 1.0 };
                }
            }
            ui.label("Each row");
            let a = &mut self.astro;
            egui::ComboBox::from_id_salt("astro-row").selected_text(format!("{} s", a.row_s)).show_ui(ui, |ui| {
                for s in [0.1, 0.25, 0.5, 1.0, 2.0, 5.0] {
                    ui.selectable_value(&mut a.row_s, s, format!("{s} s  ({:.0} min shown)", s * ROWS as f64 / 60.0));
                }
            });
        });
        if self.selected_channel().is_none() {
            ui.label(RichText::new("No receiver: the whole view is shown. Add one to watch its band.").small().color(theme::TEXT_DIM));
        }
        let w = ui.available_width();
        if let Some(tex) = self.astro.wf.texture(ui.ctx()) {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 220.0), Sense::hover());
            ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            ui.label(RichText::new("Waiting for the first rows…").small().color(theme::TEXT_DIM));
        }
        let pts: Vec<f32> = self.astro.power.iter().copied().collect();
        if pts.len() > 1 {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 70.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 2.0, theme::PANEL);
            let (lo, hi) = pts.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            let span = (hi - lo).max(3.0);
            // Newest on the right, one point per row.
            let line = pts.iter().enumerate().map(|(i, v)| egui::pos2(rect.right() - (pts.len() - 1 - i) as f32 * rect.width() / ROWS as f32, rect.bottom() - (v - lo) / span * rect.height()));
            p.add(egui::Shape::line(line.collect(), Stroke::new(1.5, theme::ACCENT)));
            let font = egui::FontId::proportional(10.0);
            p.text(rect.left_top() + Vec2::new(3.0, 2.0), egui::Align2::LEFT_TOP, format!("{:.1} dB", lo + span), font.clone(), *theme::TEXT_DIM);
            p.text(rect.left_bottom() + Vec2::new(3.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{lo:.1} dB · power in the band, last {:.0} min", self.astro.row_s * ROWS as f64 / 60.0), font, *theme::TEXT_DIM);
        }
    }

    fn nf_body(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Noise figure (Y factor)");
        ui.add(egui::Label::new(RichText::new("Connect a calibrated noise source to the radio's input. Fix the gain (automatic gain off), measure with the source unpowered, then powered; RustSDR cannot switch the source itself. NF = ENR − 10·log10(Y − 1), with the source's cold state taken as 290 K.").small().color(theme::TEXT_DIM)).wrap());
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label("ENR table (MHz  dB, one per line)");
                let r = ui.add(egui::TextEdit::multiline(&mut self.prefs.enr_table).hint_text("10  15.2\n1000  15.0\n3000  14.6").desired_rows(4).desired_width(180.0).font(egui::TextStyle::Monospace));
                if r.lost_focus() {
                    self.save_prefs();
                }
            });
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Measure for");
                    ui.add(egui::DragValue::new(&mut self.astro.nf_secs).range(1.0..=120.0).suffix(" s"));
                });
                let rate = self.rig.rate;
                match &self.astro.nf_run {
                    Some((on, _, t)) => {
                        let what = if *on { "Source on" } else { "Source off" };
                        ui.add(egui::ProgressBar::new((t.elapsed().as_secs_f64() / self.astro.nf_secs) as f32).desired_width(220.0).text(format!("{what}: measuring…")));
                    }
                    None => {
                        for (on, label) in [(false, "Measure: source off"), (true, "Measure: source on")] {
                            let done = if on { self.astro.nf_on.is_some() } else { self.astro.nf_off.is_some() };
                            let label = if done { format!("{label}  ✔") } else { label.to_string() };
                            if ui.add_enabled(rate > 0.0, egui::Button::new(label)).on_disabled_hover_text("Open a radio first").clicked() {
                                self.astro.nf_run = Some((on, Sum::at(self.rig.center_hz, rate), Instant::now()));
                            }
                        }
                    }
                }
            });
        });
        let enr = noisefig::parse_enr(&self.prefs.enr_table);
        let (Some(off), Some(on)) = (&self.astro.nf_off, &self.astro.nf_on) else { return };
        let n = on.int.sum.len();
        if off.int.sum.len() != n || off.rate != on.rate || (off.centre - on.centre).abs() > 1e3 || n < NF_POINTS * 4 {
            ui.label(RichText::new("The two measurements were taken at different tunings or resolutions: measure both again.").color(theme::WARN));
            return;
        }
        if enr.is_empty() {
            ui.label(RichText::new("Type the noise source's ENR (from its label or calibration sheet) to see the noise figure.").color(theme::WARN));
            return;
        }
        let (p_on, p_off) = (on.int.mean(), off.int.mean());
        // The inner 80 % of the band (the edges roll off), without the radio's centre spike.
        let (a, b) = (n / 10, n - n / 10);
        let width = (b - a) / NF_POINTS;
        egui::Grid::new("nf-table").striped(true).num_columns(5).show(ui, |ui| {
            for h in ["Frequency", "ENR", "Y", "NF", "Noise temperature"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for k in 0..NF_POINTS {
                let bins = (a + k * width..a + (k + 1) * width).filter(|i| i.abs_diff(n / 2) > 2);
                let (s_on, s_off) = bins.fold((0.0, 0.0), |(x, y), i| (x + p_on[i], y + p_off[i]));
                let f = astro::bin_hz(a + k * width + width / 2, n, on.centre, on.rate);
                let Some(e) = noisefig::enr_at(&enr, f) else { continue };
                let y = s_on / s_off.max(1e-30);
                ui.label(format!("{:.3} MHz", f / 1e6));
                ui.label(format!("{e:.2} dB"));
                ui.label(format!("{:.2} dB", 10.0 * y.log10()));
                match noisefig::nf_db(e, y) {
                    Some(nf) => {
                        ui.label(RichText::new(format!("{nf:.2} dB")).strong());
                        ui.label(format!("{:.0} K", noisefig::noise_temp(nf)));
                    }
                    None => {
                        ui.label(RichText::new("no rise").color(theme::WARN)).on_hover_text("The source made no measurable difference: check it is connected and powered, and that the gain was not changed");
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Switched sums give the line as a fraction of the baseline; the CSV carries one row per bin.
    #[test]
    fn switched_values_and_csv() {
        let now = Instant::now();
        let mut r = Run { mode: Baseline::Switch, reference: false, on: Sum::at(1.42e9, 2e6), off: Sum::at(1.422e9, 2e6), started: now, start_unix: 0.0, secs: 0.0, phase_on: true, settle: now };
        assert!(values(&r, None).is_none());
        assert!(r.on.feed(1.42e9, 2e6, &[0.0, 3.0103, 0.0, 0.0]));
        assert!(!r.on.feed(1.422e9, 2e6, &[0.0; 4]));
        assert!(r.off.feed(1.422e9, 2e6, &[0.0; 4]));
        let (v, _, _, rel) = values(&r, None).unwrap();
        assert!(rel && (v[1] - 1.0).abs() < 1e-4 && v[0].abs() < 1e-9, "{v:?}");
        let text = csv(&v, 1.42e9, 2e6, true, Some(-1000.0));
        assert_eq!(text.lines().count(), 5);
        assert!(text.starts_with("frequency_hz,radial_velocity_km_s,lsr_velocity_km_s,above_baseline_fraction\n1419000000.0,"));
    }
}
