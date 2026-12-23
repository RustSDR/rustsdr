//! "What does my computer give off?": a receive-only look at your own equipment's unintended
//! emissions. RustSDR switches a load on and off in a fixed rhythm (busy CPU cores, or a
//! high-contrast stripe pattern over the whole window) and compares each spectrum bin's level in
//! the on and off halves; bins that rise with the load are emissions from this computer or its
//! screen. Nothing is recorded or reconstructed, and it only ever stimulates this computer.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Seconds per half-cycle, half-cycles per run, and seconds after each switch that are ignored
/// (regulators and the spectrum's averaging settle).
const HALF_S: f64 = 2.0;
const HALVES: usize = 16;
const SETTLE_S: f64 = 0.4;
/// A bin counts when it is this many dB higher with the load on, and clearly so (t-statistic).
const MIN_DB: f32 = 3.0;
const MIN_T: f32 = 5.0;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Load {
    Cpu,
    Screen,
}

/// Per-bin sums of level and level² for one half (on or off).
#[derive(Clone, Default)]
pub(crate) struct Acc {
    n: usize,
    sum: Vec<f64>,
    sq: Vec<f64>,
}

impl Acc {
    fn add(&mut self, db: &[f32]) {
        if self.sum.len() != db.len() {
            (self.n, self.sum, self.sq) = (0, vec![0.0; db.len()], vec![0.0; db.len()]);
        }
        self.n += 1;
        for ((s, q), &d) in self.sum.iter_mut().zip(&mut self.sq).zip(db) {
            *s += d as f64;
            *q += (d as f64) * (d as f64);
        }
    }

    fn mean_var(&self, i: usize) -> (f64, f64) {
        let n = self.n.max(1) as f64;
        let m = self.sum[i] / n;
        (m, (self.sq[i] / n - m * m).max(1e-6))
    }
}

/// One emission: a run of neighbouring bins that rose with the load.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Found {
    pub(crate) hz: f64,
    pub(crate) width_hz: f64,
    pub(crate) rise_db: f32,
}

/// Bins clearly higher with the load on, merged into runs, strongest first (at most 12).
/// `start_hz` is bin 0's frequency and `bin_hz` the bin width.
pub(crate) fn compare(on: &Acc, off: &Acc, start_hz: f64, bin_hz: f64) -> Vec<Found> {
    if on.n < 3 || off.n < 3 || on.sum.len() != off.sum.len() {
        return Vec::new();
    }
    let hit = |i: usize| {
        let ((m1, v1), (m0, v0)) = (on.mean_var(i), off.mean_var(i));
        let rise = (m1 - m0) as f32;
        let t = rise / ((v1 / on.n as f64 + v0 / off.n as f64).sqrt() as f32);
        (rise >= MIN_DB && t >= MIN_T).then_some(rise)
    };
    let mut out: Vec<Found> = Vec::new();
    let mut run: Option<(usize, usize, f32)> = None;
    for i in 0..=on.sum.len() {
        match (i < on.sum.len()).then(|| hit(i)).flatten() {
            Some(r) => run = Some(run.map_or((i, i, r), |(a, _, m)| (a, i, m.max(r)))),
            None => {
                if let Some((a, b, m)) = run.take() {
                    out.push(Found { hz: start_hz + (a + b) as f64 / 2.0 * bin_hz, width_hz: (b - a + 1) as f64 * bin_hz, rise_db: m });
                }
            }
        }
    }
    out.sort_by(|a, b| b.rise_db.total_cmp(&a.rise_db));
    out.truncate(12);
    out
}

#[derive(Default)]
pub(crate) struct Emissions {
    run: Option<Run>,
    pub(crate) found: Option<Vec<Found>>,
    pub(crate) note: String,
}

struct Run {
    load: Load,
    started: f64,
    at: (f64, f64),
    on: Acc,
    off: Acc,
    /// While true, the CPU threads spin.
    busy: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
}

impl Run {
    /// Which half `now` is in (`None` while settling after a switch or when done).
    fn half(&self, now: f64) -> Option<bool> {
        let t = now - self.started;
        let k = (t / HALF_S) as usize;
        (k < HALVES && t - k as f64 * HALF_S >= SETTLE_S).then_some(k.is_multiple_of(2))
    }
}

impl App {
    fn start_emissions(&mut self, load: Load) {
        let (busy, quit) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        if load == Load::Cpu {
            let cores = std::thread::available_parallelism().map_or(2, |n| n.get()).div_ceil(2);
            for _ in 0..cores {
                let (busy, quit) = (busy.clone(), quit.clone());
                std::thread::spawn(move || {
                    let mut x = 1u64;
                    while !quit.load(Ordering::Relaxed) {
                        if busy.load(Ordering::Relaxed) {
                            for _ in 0..100_000 {
                                x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
                            }
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                    }
                });
            }
        }
        let at = (self.rig.center_hz, self.rig.rate);
        self.rig.emissions = Emissions { run: Some(Run { load, started: self.now, at, on: Acc::default(), off: Acc::default(), busy, quit }), found: None, note: String::new() };
    }

    fn stop_emissions(&mut self, note: &str) {
        if let Some(r) = self.rig.emissions.run.take() {
            r.quit.store(true, Ordering::Relaxed);
            let bin = r.at.1 / r.on.sum.len().max(1) as f64;
            self.rig.emissions.found = Some(compare(&r.on, &r.off, r.at.0 - r.at.1 / 2.0, bin));
            self.rig.emissions.note = note.into();
        }
    }

    /// Each spectrum frame: add it to the half it belongs to.
    pub(crate) fn emissions_feed(&mut self, center: f64, rate: f64, db: &[f32]) {
        let now = self.now;
        let Some(r) = &mut self.rig.emissions.run else { return };
        if (center, rate) != r.at {
            return self.stop_emissions("Stopped early: the radio was retuned.");
        }
        match r.half(now) {
            Some(true) => r.on.add(db),
            Some(false) => r.off.add(db),
            None => {}
        }
    }

    /// Each frame: drive the load, end the run, and paint the stripes for the screen load.
    pub(crate) fn emissions_frame(&mut self, ctx: &egui::Context) {
        let now = self.now;
        let Some(r) = &self.rig.emissions.run else { return };
        if now - r.started >= HALVES as f64 * HALF_S {
            return self.stop_emissions("");
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return self.stop_emissions("Stopped early.");
        }
        let on = (((now - r.started) / HALF_S) as usize).is_multiple_of(2);
        r.busy.store(on, Ordering::Relaxed);
        if r.load == Load::Screen && on {
            // One-pixel black and white columns: the sharpest pattern a screen can show.
            egui::Area::new(egui::Id::unique("emission-stripes")).order(egui::Order::Foreground).fixed_pos(egui::Pos2::ZERO).interactable(false).show(ctx, |ui| {
                let rect = ctx.content_rect();
                let p = ui.painter();
                p.rect_filled(rect, 0.0, Color32::BLACK);
                let mut x = rect.left();
                while x < rect.right() {
                    p.vline(x + 0.5, rect.y_range(), egui::Stroke::new(1.0, Color32::WHITE));
                    x += 2.0;
                }
                let g = p.layout_no_wrap("Screen test: stripes on for 2 s, off for 2 s · Esc stops".into(), egui::FontId::proportional(22.0), *theme::WARN);
                let r = egui::Rect::from_center_size(rect.center(), g.size() + egui::vec2(32.0, 20.0));
                p.rect_filled(r, 6.0, Color32::from_black_alpha(230));
                p.galley(r.min + egui::vec2(16.0, 10.0), g, *theme::WARN);
            });
        }
        ctx.request_repaint();
    }

    /// A test is running.
    pub(crate) fn emissions_running(&self) -> bool {
        self.rig.emissions.run.is_some()
    }

    /// The Survey tab's section on this computer's own emissions.
    pub(crate) fn emissions_section(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "This computer");
        ui.label(RichText::new("Finds what this computer or its screen gives off: RustSDR switches a load on and off every 2 seconds for half a minute and lists the frequencies that rise and fall with it. Receive only, your own equipment only; nothing is recorded or reconstructed. Keep the antenna near the computer and the radio on one band meanwhile.").small().color(theme::TEXT_DIM));
        ui.label(RichText::new("⚠ For your own equipment and defensive testing only. Never aim it at another person's computer, screen or keyboard; no captures of anyone else's emissions are stored.").small().color(*theme::WARN));
        // Where this computer's clocks are likely to show (config/tempest.json and your own tempest.json).
        static CLOCKS: std::sync::OnceLock<Vec<sdr_catalog::Clock>> = std::sync::OnceLock::new();
        let clocks = CLOCKS.get_or_init(|| sdr_catalog::load_once("tempest"));
        let mut tune = None;
        ui.horizontal(|ui| {
            ui.label("Suggested frequencies");
            egui::ComboBox::from_id_salt("tempest_presets").selected_text("Tune the radio to…").width(300.0).height(500.0).show_ui(ui, |ui| {
                for c in clocks {
                    ui.label(RichText::new(&c.name).small().strong().color(theme::TEXT_DIM)).on_hover_text(&c.why);
                    for &mhz in &c.mhz {
                        let hf = if c.hf_only { " · HF only" } else { "" };
                        if ui.selectable_label(false, format!("{mhz} MHz · {}{hf}", c.name)).on_hover_text(&c.why).clicked() {
                            tune = Some(mhz * 1e6);
                        }
                    }
                }
            });
            ui.label(RichText::new("then press a test below").small().color(theme::TEXT_DIM));
        });
        if let Some(hz) = tune {
            self.tune_centred(hz);
        }
        let now = self.now;
        if let Some(r) = &self.rig.emissions.run {
            let left = (HALVES as f64 * HALF_S - (now - r.started)).max(0.0);
            let on = (((now - r.started) / HALF_S) as usize).is_multiple_of(2);
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Testing… {left:.0} s left · load {}", if on { "ON" } else { "off" })).strong().color(if on { theme::WARN } else { theme::TEXT }));
                if ui.button("■  Stop the test").clicked() {
                    self.stop_emissions("Stopped early.");
                }
            });
            return;
        }
        let can = self.rig.rate > 0.0;
        ui.horizontal(|ui| {
            if ui.add_enabled(can, egui::Button::new("🖥  Test the processor")).on_hover_text("Runs half the processor cores flat out for 2 s, idle for 2 s, eight times. Power regulators and clocks change what they radiate with the load.").clicked() {
                self.start_emissions(Load::Cpu);
            }
            if ui.add_enabled(can, egui::Button::new("🔲  Test the screen")).on_hover_text("Covers this window with fine black-and-white stripes for 2 s, then shows it normally for 2 s, eight times. A screen and its cable radiate harmonics of the pixel clock that change with what is shown.").clicked() {
                self.start_emissions(Load::Screen);
            }
        });
        let Some(found) = self.rig.emissions.found.clone() else { return };
        if !self.rig.emissions.note.is_empty() {
            ui.label(RichText::new(&self.rig.emissions.note).small().color(theme::WARN));
        }
        if found.is_empty() {
            ui.label(RichText::new(format!("Nothing in this {} view followed the load. Try another band, or bring the antenna closer.", fmt_hz(self.rig.rate))).color(theme::GOOD));
            return;
        }
        ui.label(RichText::new(format!("{} emission(s) followed the load:", found.len())).strong());
        for f in found {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}  +{:.0} dB  ~{}", fmt_hz(f.hz), f.rise_db, fmt_hz(f.width_hz))).monospace());
                if ui.small_button("Tune here").clicked() {
                    self.tune_centred(f.hz);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bin_that_rises_with_the_load_is_found() {
        let (mut on, mut off) = (Acc::default(), Acc::default());
        let mut x = 7u32;
        let mut noise = || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        for _ in 0..40 {
            let mut a: Vec<f32> = (0..64).map(|_| -100.0 + noise()).collect();
            let b: Vec<f32> = (0..64).map(|_| -100.0 + noise()).collect();
            a[20] += 10.0;
            a[21] += 8.0;
            on.add(&a);
            off.add(&b);
        }
        let f = compare(&on, &off, 100e6, 1e3);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!((f[0].hz - 100.0205e6).abs() < 1.0 && f[0].width_hz == 2e3 && f[0].rise_db > 9.0, "{f:?}");
        assert!(compare(&off, &off, 100e6, 1e3).is_empty());
    }
}
