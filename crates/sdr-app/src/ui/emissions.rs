//! "What does my computer give off?": a receive-only look at your own equipment's unintended
//! emissions. RustSDR switches a load on and off in a fixed rhythm (busy CPU cores, a
//! high-contrast stripe pattern over the whole window, or asking you to type) and compares each
//! spectrum bin's level in the on and off halves; bins that rise with the load are emissions from
//! this computer, its screen or its keyboard. A sweep over a span shows every step's levels per
//! half as one wide waterfall with those bins highlighted. Nothing is saved, and it only ever
//! stimulates this computer. The screen and keyboard labs are in [`super::tempest`].

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText};
use std::collections::VecDeque;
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
    /// You type while the load is on (the app cannot press keys itself).
    Keys,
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

/// Columns per step of the waterfall.
const COLS: usize = 256;

/// One step of the waterfall: the middle 80 % of the view (the edges roll off), its level per
/// half of the test (`HALVES` rows, empty when that half was not reached) and the columns that
/// followed the load.
#[derive(Clone, Debug)]
pub(crate) struct Strip {
    pub(crate) lo_hz: f64,
    pub(crate) hi_hz: f64,
    pub(crate) rows: Vec<Vec<f32>>,
    pub(crate) hit: Vec<bool>,
}

/// The strip of a finished test: the strongest bin of each column, per half.
pub(crate) fn strip(halves: &[Acc], found: &[Found], center: f64, rate: f64) -> Strip {
    let (lo_hz, hi_hz) = (center - 0.4 * rate, center + 0.4 * rate);
    let col_hz = (hi_hz - lo_hz) / COLS as f64;
    let rows = halves
        .iter()
        .map(|a| {
            let bins = a.sum.len();
            if a.n == 0 || bins == 0 {
                return Vec::new();
            }
            let bin_hz = rate / bins as f64;
            let at = |hz: f64| (((hz - (center - rate / 2.0)) / bin_hz) as usize).min(bins - 1);
            (0..COLS)
                .map(|c| {
                    let (b0, b1) = (at(lo_hz + c as f64 * col_hz), at(lo_hz + (c + 1) as f64 * col_hz));
                    (b0..=b1.max(b0)).map(|b| (a.sum[b] / a.n as f64) as f32).fold(f32::MIN, f32::max)
                })
                .collect()
        })
        .collect();
    let hit = (0..COLS)
        .map(|c| {
            let (a, b) = (lo_hz + c as f64 * col_hz, lo_hz + (c + 1) as f64 * col_hz);
            found.iter().any(|f| f.hz - f.width_hz / 2.0 < b && f.hz + f.width_hz / 2.0 > a)
        })
        .collect();
    Strip { lo_hz, hi_hz, rows, hit }
}

/// The waterfall of all strips side by side, frequency order, `HALVES` rows of `COLS` per strip:
/// grey levels, highlighted columns orange. `None` when there is nothing to draw.
pub(crate) fn waterfall(strips: &[Strip]) -> Option<Vec<Color32>> {
    let all = || strips.iter().flat_map(|s| s.rows.iter().flatten().copied());
    let mut v: Vec<f32> = all().collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let (lo, hi) = (v[v.len() / 20], v[v.len() - 1]);
    let mut img = vec![Color32::BLACK; COLS * strips.len() * HALVES];
    for (k, s) in strips.iter().enumerate() {
        for (y, row) in s.rows.iter().enumerate().take(HALVES) {
            for (c, &db) in row.iter().enumerate() {
                let g = ((db - lo) / (hi - lo).max(1.0)).clamp(0.0, 1.0);
                let g8 = (40.0 + 215.0 * g) as u8;
                img[y * COLS * strips.len() + k * COLS + c] = if s.hit[c] { Color32::from_rgb(g8, (g8 as f32 * 0.55) as u8, 0) } else { Color32::from_gray((215.0 * g) as u8) };
            }
        }
    }
    Some(img)
}

#[derive(Default)]
pub(crate) struct Emissions {
    run: Option<Run>,
    pub(crate) found: Option<Vec<Found>>,
    pub(crate) note: String,
    queue: Option<Queue>,
    /// The waterfall: one strip per test of the last single test or sweep, and its picture.
    pub(crate) strips: Vec<Strip>,
    wf: Option<egui::TextureHandle>,
    /// The span to sweep, MHz.
    span: (f64, f64),
    /// Load test, screen or keyboard.
    page: usize,
    pub(crate) lab: super::tempest::Lab,
}

/// Seconds the radio's tuning must stay the same after a retune before a queued test starts.
const RETUNE_S: f64 = 1.0;

/// "Try them all": each suggested frequency tested in turn with one load.
struct Queue {
    load: Load,
    total: usize,
    left: VecDeque<f64>,
    /// Retuned to this frequency, waiting for the radio to settle there.
    settling: Option<(f64, Settle)>,
    /// The frequency the running test is on.
    testing: Option<f64>,
    results: Vec<(f64, Vec<Found>)>,
}

/// Waits for a retune to settle: the spectrum's tuning (centre, rate) unchanged for
/// [`RETUNE_S`], with the wanted frequency in it.
#[derive(Default)]
pub(crate) struct Settle {
    at: Option<(f64, f64)>,
    since: f64,
}

impl Settle {
    /// A spectrum frame at tuning `at` and time `now`: true once settled with `hz` in view.
    pub(crate) fn feed(&mut self, at: (f64, f64), now: f64, hz: f64) -> bool {
        if self.at != Some(at) {
            (self.at, self.since) = (Some(at), now);
        }
        (hz - at.0).abs() < at.1 / 2.0 && now - self.since >= RETUNE_S
    }
}

/// Most steps a span sweep may take (about two hours).
const MAX_STEPS: usize = 200;

/// Centres (Hz) that cover a span (MHz) in steps of 80 % of the view.
pub(crate) fn span_steps(span: (f64, f64), rate: f64) -> Vec<f64> {
    let (lo, hi) = (span.0.min(span.1) * 1e6, span.0.max(span.1) * 1e6);
    if rate <= 0.0 || hi <= lo {
        return Vec::new();
    }
    let n = ((hi - lo) / (0.8 * rate)).ceil() as usize;
    (0..n.min(MAX_STEPS + 1)).map(|k| lo + (k as f64 + 0.5) * 0.8 * rate).collect()
}

/// The suggested frequencies (Hz) the radio can reach, each once, in the list's order.
pub(crate) fn try_list(clocks: &[sdr_catalog::Clock], ranges: &[(f64, f64)]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for hz in clocks.iter().flat_map(|c| c.mhz.iter().map(|m| m * 1e6)) {
        let reach = ranges.is_empty() || ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&hz));
        if reach && !out.contains(&hz) {
            out.push(hz);
        }
    }
    out
}

struct Run {
    load: Load,
    started: f64,
    at: (f64, f64),
    on: Acc,
    off: Acc,
    /// Each half's levels, for the waterfall.
    halves: Vec<Acc>,
    /// While true, the CPU threads spin.
    busy: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
}

impl Run {
    /// Which half `now` is in, load on in the even ones (`None` while settling after a switch or
    /// when done).
    fn half(&self, now: f64) -> Option<usize> {
        let t = now - self.started;
        let k = (t / HALF_S) as usize;
        (k < HALVES && t - k as f64 * HALF_S >= SETTLE_S).then_some(k)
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
        let e = &mut self.rig.emissions;
        (e.run, e.found, e.note) = (Some(Run { load, started: self.now, at, on: Acc::default(), off: Acc::default(), halves: vec![Acc::default(); HALVES], busy, quit }), None, String::new());
    }

    fn stop_emissions(&mut self, note: &str) {
        // Stopped by hand (or retuned): "Try them all" ends too, without this half-done test.
        if let Some(q) = self.rig.emissions.queue.as_mut().filter(|_| !note.is_empty()) {
            q.left.clear();
            (q.settling, q.testing) = (None, None);
        }
        if let Some(r) = self.rig.emissions.run.take() {
            r.quit.store(true, Ordering::Relaxed);
            let bin = r.at.1 / r.on.sum.len().max(1) as f64;
            let found = compare(&r.on, &r.off, r.at.0 - r.at.1 / 2.0, bin);
            let e = &mut self.rig.emissions;
            e.strips.push(strip(&r.halves, &found, r.at.0, r.at.1));
            e.strips.sort_by(|a, b| a.lo_hz.total_cmp(&b.lo_hz));
            e.wf = None;
            e.found = Some(found);
            e.note = note.into();
        }
    }

    /// Each spectrum frame: add it to the half it belongs to.
    pub(crate) fn emissions_feed(&mut self, center: f64, rate: f64, db: &[f32]) {
        let now = self.now;
        if let Some(q) = &mut self.rig.emissions.queue
            && let Some((hz, settle)) = &mut q.settling
            && settle.feed((center, rate), now, *hz)
        {
            (q.testing, q.settling) = (Some(*hz), None);
            let load = q.load;
            return self.start_emissions(load);
        }
        let Some(r) = &mut self.rig.emissions.run else { return };
        if (center, rate) != r.at {
            return self.stop_emissions("Stopped early: the radio was retuned.");
        }
        if let Some(k) = r.half(now) {
            if k.is_multiple_of(2) { &mut r.on } else { &mut r.off }.add(db);
            r.halves[k].add(db);
        }
    }

    /// Each frame: drive the load, end the run, and paint the stripes for the screen load.
    pub(crate) fn emissions_frame(&mut self, ctx: &egui::Context) {
        let now = self.now;
        // "Try them all": a test has ended (or none started yet): keep its result, retune to the next.
        let e = &mut self.rig.emissions;
        if e.run.is_none()
            && let Some(q) = &mut e.queue
            && q.settling.is_none()
        {
            if let Some(hz) = q.testing.take() {
                q.results.push((hz, e.found.take().unwrap_or_default()));
            }
            if let Some(hz) = q.left.pop_front() {
                q.settling = Some((hz, Settle::default()));
                self.tune_centred(hz);
                ctx.request_repaint();
            }
        }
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
        if r.load == Load::Keys {
            let text = if on { "Keyboard test: type anything now · Esc stops" } else { "Keyboard test: stop typing" };
            egui::Area::new(egui::Id::unique("emission-keys")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 60.0)).interactable(false).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).fill(Color32::from_black_alpha(230)).show(ui, |ui| {
                    ui.label(RichText::new(text).size(22.0).color(if on { theme::WARN } else { theme::TEXT }));
                });
            });
        }
        ctx.request_repaint();
    }

    /// A test is running.
    pub(crate) fn emissions_running(&self) -> bool {
        self.rig.emissions.run.is_some() || self.rig.emissions.queue.as_ref().is_some_and(|q| q.settling.is_some() || q.testing.is_some())
    }

    /// "Try them all": its buttons, progress and results. True while it waits for a retune (the
    /// single tests wait; a queued test shows its own progress and Stop below).
    fn emissions_queue_ui(&mut self, ui: &mut egui::Ui, clocks: &[sdr_catalog::Clock]) -> bool {
        let mut list = try_list(clocks, &self.rig.frequency_ranges);
        let busy = self.rig.emissions.run.is_some();
        let (mut start, mut sweep) = (None, None);
        let loads = |ui: &mut egui::Ui, can: bool, what: &str, start: &mut Option<Load>| {
            let sweep = if what.contains("span") { " sweep" } else { "" };
            for (load, name) in [(Load::Cpu, "🖥  Processor"), (Load::Screen, "🔲  Screen"), (Load::Keys, "⌨  Keyboard")] {
                if ui.add_enabled(can, egui::Button::new(format!("{name}{sweep}"))).on_hover_text(format!("Tunes to {what} in turn, waits for the radio to settle there, and runs this test on it (about 35 s each)")).clicked() {
                    *start = Some(load);
                }
            }
        };
        if self.rig.emissions.queue.as_ref().is_none_or(|q| q.left.is_empty() && q.settling.is_none() && q.testing.is_none()) {
            theme::more(ui, "ways to test (try them all, sweep a span)", |ui| {
                let rate = self.rig.rate;
                ui.horizontal(|ui| {
                    ui.label(format!("Try them all ({} this radio reaches):", list.len()));
                    loads(ui, !busy && !list.is_empty() && rate > 0.0, "each suggested frequency", &mut start);
                });
                if self.rig.emissions.span == (0.0, 0.0) {
                    self.rig.emissions.span = ((self.rig.center_hz - rate / 2.0) / 1e6, (self.rig.center_hz + rate / 2.0) / 1e6);
                }
                let steps = span_steps(self.rig.emissions.span, rate);
                ui.horizontal(|ui| {
                    let span = &mut self.rig.emissions.span;
                    ui.label("Sweep from");
                    ui.add(egui::DragValue::new(&mut span.0).range(0.0..=6000.0).speed(0.1).suffix(" MHz"));
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut span.1).range(0.0..=6000.0).speed(0.1).suffix(" MHz"));
                    ui.label(RichText::new(format!("{} step(s), about {} min:", steps.len(), (steps.len() * 35).div_ceil(60))).small().color(theme::TEXT_DIM))
                        .on_hover_text("Each step is 80 % of the radio's view: a wide radio (a HackRF at 20 MS/s) sweeps a span in far fewer steps");
                    loads(ui, !busy && !steps.is_empty() && steps.len() <= MAX_STEPS, "each step of the span", &mut sweep);
                });
                if let Some(load) = sweep {
                    start = Some(load);
                    list = steps;
                }
            });
        }
        if let Some(load) = start {
            let e = &mut self.rig.emissions;
            (e.found, e.wf) = (None, None);
            e.strips.clear();
            e.queue = Some(Queue { load, total: list.len(), left: list.into(), settling: None, testing: None, results: Vec::new() });
            return true;
        }
        let Some(q) = &self.rig.emissions.queue else { return false };
        let running = q.settling.is_some() || q.testing.is_some() || !q.left.is_empty();
        let mut stop = false;
        if running {
            let n = q.results.len() + 1;
            ui.horizontal(|ui| {
                let what = match (q.settling.as_ref(), q.testing) {
                    (Some((hz, _)), _) => format!("waiting for the radio to settle on {}", fmt_hz(*hz)),
                    (_, Some(hz)) => format!("testing {}", fmt_hz(hz)),
                    _ => "next".into(),
                };
                ui.label(RichText::new(format!("Trying them all: {n} of {} · {what}", q.total)).strong());
                stop = ui.button("■  Stop trying").clicked();
            });
        }
        let mut tune = None;
        if !q.results.is_empty() {
            ui.label(RichText::new("Each frequency tried: emissions that followed the load, the strongest first").small().color(theme::TEXT_DIM));
            egui::Grid::new("tempest-all").num_columns(3).spacing([12.0, 2.0]).show(ui, |ui| {
                for (hz, found) in &q.results {
                    if ui.small_button(fmt_hz(*hz)).on_hover_text("Tune here").clicked() {
                        tune = Some(*hz);
                    }
                    match found.first() {
                        Some(f) => {
                            ui.label(RichText::new(format!("{} emission(s)", found.len())).color(theme::WARN));
                            ui.label(format!("strongest +{:.0} dB at {}", f.rise_db, fmt_hz(f.hz)));
                        }
                        None => {
                            ui.label(RichText::new("nothing").color(theme::GOOD));
                            ui.label("");
                        }
                    }
                    ui.end_row();
                }
            });
        }
        if stop {
            self.stop_emissions("Stopped early.");
            self.rig.emissions.queue = self.rig.emissions.queue.take().filter(|q| !q.results.is_empty());
        }
        if let Some(hz) = tune {
            self.tune_centred(hz);
        }
        running && !stop && self.rig.emissions.run.is_none()
    }

    /// The Survey tab's page on this computer's own emissions: the load test, the screen lab and
    /// the keyboard lab, each under the same notice.
    pub(crate) fn emissions_section(&mut self, ui: &mut egui::Ui) {
        super::sweep::page_intro(ui, "Find what this computer, its screen or its keyboard gives off.", "RustSDR switches a load on and off and lists the frequencies that follow it (Load test), rebuilds your own screen's picture from what it radiates (Screen), or matches your own keyboard's bursts (Keyboard).");
        ui.horizontal(|ui| {
            let busy = [self.emissions_running(), self.rig.emissions.lab.screen_on(), self.rig.emissions.lab.keys_on()];
            let tips = ["Switch a load on and off and list what follows it", "See your own screen's picture from what it radiates", "Match your own keyboard's bursts to the keys"];
            for (k, name) in ["Load test", "Screen", "Keyboard"].into_iter().enumerate() {
                let text = if busy[k] { format!("{name} ♦") } else { name.to_string() };
                ui.selectable_value(&mut self.rig.emissions.page, k, text).on_hover_text(tips[k]);
            }
        });
        notice(ui);
        match self.rig.emissions.page {
            1 => self.screen_lab(ui),
            2 => self.keys_lab(ui),
            _ => {
                self.load_test_page(ui);
                self.waterfall_ui(ui);
            }
        }
    }

    /// The test results of every step side by side: levels per half (load on in the rows marked
    /// on the left), bins that followed the load in orange. Click to tune there.
    fn waterfall_ui(&mut self, ui: &mut egui::Ui) {
        let e = &mut self.rig.emissions;
        if e.strips.is_empty() {
            return;
        }
        if e.wf.is_none() {
            e.wf = waterfall(&e.strips).map(|px| ui.ctx().load_texture("tempest-waterfall", egui::ColorImage::new([COLS * e.strips.len(), HALVES], px), egui::TextureOptions::NEAREST));
        }
        let Some(tex) = &e.wf else { return };
        ui.add_space(6.0);
        let (lo, hi) = (e.strips[0].lo_hz, e.strips[e.strips.len() - 1].hi_hz);
        ui.label(RichText::new(format!("Waterfall, {} to {}: one row per 2 s half, load on in the rows marked orange on the left; orange columns rose with the load", fmt_hz(lo), fmt_hz(hi))).small().color(theme::TEXT_DIM));
        let w = ui.available_width().max(200.0);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 8.0 * HALVES as f32), egui::Sense::click());
        let mark = egui::Rect::from_min_max(rect.min, egui::pos2(rect.left() + 6.0, rect.bottom()));
        let pic = egui::Rect::from_min_max(egui::pos2(mark.right() + 2.0, rect.top()), rect.max);
        let p = ui.painter();
        for k in 0..HALVES {
            let r = egui::Rect::from_min_size(egui::pos2(mark.left(), mark.top() + 8.0 * k as f32), egui::vec2(6.0, 8.0));
            p.rect_filled(r.shrink(0.5), 0.0, if k.is_multiple_of(2) { *theme::WARN } else { Color32::from_gray(50) });
        }
        p.image(tex.id(), pic, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
        // Strips are equal width; within one, frequency is linear.
        let hz_at = |x: f32| {
            let f = ((x - pic.left()) / pic.width()).clamp(0.0, 0.9999) * e.strips.len() as f32;
            let s = &e.strips[f as usize];
            s.lo_hz + (f.fract() as f64) * (s.hi_hz - s.lo_hz)
        };
        if let Some(pos) = resp.hover_pos().filter(|p| pic.contains(*p)) {
            let hz = hz_at(pos.x);
            resp.clone().on_hover_text(format!("{} · click to tune here", fmt_hz(hz)));
            if resp.clicked() {
                self.tune_centred(hz);
            }
        }
    }

    /// The load test: switch a load on and off and list what followed it.
    fn load_test_page(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Tune near one of this computer's clocks, then test a part: what rises and falls with it is listed.").small().color(theme::TEXT_DIM))
            .on_hover_text("RustSDR switches a load on and off every 2 seconds for half a minute (or asks you to type) and lists the frequencies that rise and fall with it. Keep the antenna near the computer and the radio on one band meanwhile; a sweep steps across a wider span and shows it all as one waterfall.");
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
        // One part at a time, the usual way in; trying them all and sweeping a span are under More.
        let idle = self.rig.emissions.run.is_none() && self.rig.emissions.queue.as_ref().is_none_or(|q| q.left.is_empty() && q.settling.is_none() && q.testing.is_none());
        if idle {
            let can = self.rig.rate > 0.0;
            let mut start = None;
            ui.horizontal(|ui| {
                if ui.add_enabled(can, egui::Button::new("🖥  Test the processor")).on_hover_text("Runs half the processor cores flat out for 2 s, idle for 2 s, eight times. Power regulators and clocks change what they radiate with the load.").clicked() {
                    start = Some(Load::Cpu);
                }
                if ui.add_enabled(can, egui::Button::new("🔲  Test the screen")).on_hover_text("Covers this window with fine black-and-white stripes for 2 s, then shows it normally for 2 s, eight times. A screen and its cable radiate harmonics of the pixel clock that change with what is shown.").clicked() {
                    start = Some(Load::Screen);
                }
                if ui.add_enabled(can, egui::Button::new("⌨  Test the keyboard")).on_hover_text("Asks you to type for 2 s, then to stop for 2 s, eight times. A keyboard and its cable radiate while keys are pressed.").clicked() {
                    start = Some(Load::Keys);
                }
            });
            if let Some(load) = start {
                (self.rig.emissions.strips, self.rig.emissions.wf) = (Vec::new(), None);
                self.start_emissions(load);
            }
        }
        let now = self.now;
        if self.emissions_queue_ui(ui, clocks) {
            return;
        }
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

/// The notice every page of this computer's emissions shows.
pub(crate) fn notice(ui: &mut egui::Ui) {
    ui.label(RichText::new("⚠ For your own equipment and defensive testing only.").small().color(*theme::WARN))
        .on_hover_text("Never aim it at another person's computer, screen or keyboard; no captures of anyone else's emissions are stored. Receive only; nothing here is saved.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_them_all_waits_for_the_retune_and_skips_what_the_radio_cannot_reach() {
        let clock = |mhz: &[f64]| sdr_catalog::Clock { name: "x".into(), why: "y".into(), mhz: mhz.to_vec(), hf_only: false };
        let clocks = [clock(&[24.0, 100.0]), clock(&[100.0, 3000.0])];
        assert_eq!(try_list(&clocks, &[(24e6, 1766e6)]), [24e6, 100e6]);
        assert_eq!(try_list(&clocks, &[]).len(), 3, "unknown range: all");
        let mut s = Settle::default();
        // The old tuning first: not there yet.
        assert!(!s.feed((50e6, 2e6), 0.0, 100e6));
        assert!(!s.feed((100e6, 2e6), 0.1, 100e6), "just arrived");
        assert!(!s.feed((100e6, 2e6), 0.1 + RETUNE_S - 0.01, 100e6));
        assert!(s.feed((100e6, 2e6), 0.1 + RETUNE_S, 100e6), "settled");
        assert!(!s.feed((100.5e6, 2e6), 2.0, 100e6), "moved again: wait again");
    }

    #[test]
    fn the_waterfall_highlights_what_followed_the_load_and_nothing_in_noise() {
        let mut x = 3u32;
        let mut noise = move || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let (center, rate) = (100e6, 2e6);
        let run = |rise: f32, noise: &mut dyn FnMut() -> f32| {
            let (mut on, mut off, mut halves) = (Acc::default(), Acc::default(), vec![Acc::default(); HALVES]);
            for (k, h) in halves.iter_mut().enumerate() {
                for _ in 0..5 {
                    let mut a: Vec<f32> = (0..1024).map(|_| -100.0 + noise()).collect();
                    if k % 2 == 0 {
                        a[600] += rise;
                    }
                    h.add(&a);
                    if k % 2 == 0 { &mut on } else { &mut off }.add(&a);
                }
            }
            let found = compare(&on, &off, center - rate / 2.0, rate / 1024.0);
            strip(&halves, &found, center, rate)
        };
        let s = run(10.0, &mut noise);
        // Bin 600 is at 100.171875 MHz: column 155 of the middle 80 % (99.2 to 100.8 MHz).
        let hits: Vec<usize> = (0..COLS).filter(|&c| s.hit[c]).collect();
        assert_eq!(hits, [155], "{hits:?}");
        assert!(s.rows[0][155] > s.rows[1][155] + 8.0);
        let img = waterfall(std::slice::from_ref(&s)).unwrap();
        assert_eq!(img.len(), COLS * HALVES);
        let px = img[155];
        assert!(px.r() > px.g() && px.b() == 0, "{px:?}");
        assert!(img[10].r() == img[10].b(), "grey elsewhere");
        assert!(run(0.0, &mut noise).hit.iter().all(|&h| !h), "noise: nothing highlighted");
        assert!(waterfall(&[]).is_none());
    }

    #[test]
    fn a_span_is_covered_in_steps_of_the_view() {
        let steps = span_steps((120.0, 100.0), 2e6);
        assert_eq!(steps.len(), 13);
        assert_eq!(steps[0], 100.8e6);
        assert!(steps[12] + 0.8e6 >= 120e6);
        assert!(span_steps((100.0, 100.0), 2e6).is_empty() && span_steps((100.0, 120.0), 0.0).is_empty());
    }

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
