//! Watch list for the activity monitor: named ranges and channels kept in the settings, their
//! 1 s / 1 min / 1 h rollups (`sdr_session::watch`) with trend charts, a week grid and "busier than
//! usual", an occupancy heatmap of the swept range, alerts as a notice (also on the desktop, and to
//! a webhook only if you type one in), CSV export, and an optional on-disk history (off by default;
//! 1 s rows kept 7 days, 1 min rows 90 days, 1 h rows for ever). Frequencies and levels only;
//! nothing leaves the machine unless you set a webhook.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, Rect, RichText, Vec2};
use sdr_session::sweep::Row;
use sdr_session::watch::{CSV_HEADER, History, PERIODS, Rollup, busier, disk, measure_floored, week_grid};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// dB above the hop's noise floor that counts as active (the monitor's signal threshold).
const THRESHOLD_DB: f32 = 10.0;
const HEAT_COLS: usize = 64;
const PERIOD_NAMES: [&str; 3] = ["1 s", "1 min", "1 h"];

/// Watched ranges (Hz), shared with the sweep thread.
pub(crate) type Ranges = Arc<Mutex<Vec<(f64, f64)>>>;
/// A range's level (dB) and whether it was active in one sweep; `None` where the sweep missed it.
type Measured = Option<(f32, bool)>;

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct WatchItem {
    pub(crate) name: String,
    /// Equal for a single channel.
    pub(crate) from_hz: f64,
    pub(crate) to_hz: f64,
    /// Show a notice when it becomes active (and when it is busier than usual).
    pub(crate) alert: bool,
}

/// Saved with the settings.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct WatchPrefs {
    pub(crate) items: Vec<WatchItem>,
    /// Seconds a watched range must stay active before the notice.
    pub(crate) alert_s: f64,
    /// History on disk when > 0 (it was a number of days; the keep times are fixed now).
    pub(crate) keep_days: u32,
    /// Alerts also as a desktop notification.
    pub(crate) desktop: bool,
    /// Alerts also posted as JSON to this URL; empty = off.
    pub(crate) webhook: String,
}

impl Default for WatchPrefs {
    fn default() -> Self {
        Self { items: Vec::new(), alert_s: 2.0, keep_days: 0, desktop: true, webhook: String::new() }
    }
}

/// A webhook URL worth posting to: http(s), with a host, no spaces.
#[cfg(not(target_arch = "wasm32"))]
fn webhook_ok(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/') && !url.contains(char::is_whitespace))
}

/// History per watch item (by name), the period shown, and the ranges the running sweep measures.
#[derive(Default)]
pub(crate) struct Watch {
    history: HashMap<String, History>,
    period: usize,
    loaded: bool,
    /// Newest second read back from disk (already stored, so not written again), and the day the
    /// files were last thinned.
    loaded_until: f64,
    thinned_day: u64,
    /// Show each item's week grid; the hour each item was last said to be busier than usual.
    week: bool,
    told: HashMap<String, f64>,
    /// Shared with the sweep thread, so an item added while it runs counts at once.
    pub(crate) ranges: Ranges,
}

/// Occupancy of the swept range: one history per frequency column, lowest first.
#[derive(Default)]
pub(crate) struct Heat {
    cols: Vec<(f64, f64)>,
    rows: Vec<History>,
    /// The picture and what it shows (newest period start, period, columns, sweeps in the newest
    /// periods): drawn again only when a sweep changes it.
    picture: Option<(HeatKey, egui::TextureHandle)>,
}

type HeatKey = (u64, usize, usize, u64);

impl Heat {
    pub(crate) fn new(from: f64, to: f64) -> Self {
        let w = (to - from) / HEAT_COLS as f64;
        let cols = (0..HEAT_COLS).map(|i| (from + i as f64 * w, from + (i + 1) as f64 * w)).collect();
        Self { cols, rows: vec![History::default(); HEAT_COLS], picture: None }
    }
    pub(crate) fn cols(&self) -> &[(f64, f64)] {
        &self.cols
    }
}

/// One sweep's measurements, made on the sweep thread.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Sweep {
    t: f64,
    heat: Vec<Measured>,
    watch: Vec<((f64, f64), Measured)>,
}

pub(crate) fn measure_sweep(rows: &[Row], floors: &[f32], t: f64, heat_cols: &[(f64, f64)], ranges: &Mutex<Vec<(f64, f64)>>) -> Sweep {
    let ranges = ranges.lock().map(|r| r.clone()).unwrap_or_default();
    let watch = ranges.iter().copied().zip(measure_floored(rows, floors, &ranges, THRESHOLD_DB)).collect();
    Sweep { t, heat: measure_floored(rows, floors, heat_cols, THRESHOLD_DB), watch }
}

fn range(i: &WatchItem) -> (f64, f64) {
    (i.from_hz.min(i.to_hz), i.from_hz.max(i.to_hz))
}

fn mhz_range((lo, hi): (f64, f64)) -> String {
    if lo == hi { format!("{:.4} MHz", lo / 1e6) } else { format!("{:.4}–{:.4} MHz", lo / 1e6, hi / 1e6) }
}

fn folder() -> Option<std::path::PathBuf> {
    crate::app::config_dir().map(|d| d.join("activity"))
}

/// A watched range's folder in the history folder, by its range in Hz (a new name keeps it).
fn item_dir(dir: &std::path::Path, (lo, hi): (f64, f64)) -> std::path::PathBuf {
    dir.join(format!("{lo:.0}-{hi:.0}"))
}

/// Moves the 1-minute rows of the older CSV day files (`watch-day<N>.csv`) into each item's
/// folder, then renames each file to `.csv.done` (kept, not migrated again). Unreadable files are left alone.
fn migrate_csv(dir: &std::path::Path, items: &[WatchItem]) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !(name.starts_with("watch-day") && name.ends_with(".csv")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let mut rows: HashMap<(u64, u64), Vec<Rollup>> = HashMap::new();
        for (item, _, r) in text.lines().filter_map(Rollup::parse_csv).filter(|l| l.1 == 60.0) {
            if let Some(i) = items.iter().find(|i| i.name == item) {
                let (lo, hi) = range(i);
                rows.entry((lo.to_bits(), hi.to_bits())).or_default().push(r);
            }
        }
        let moved = rows.into_iter().all(|((lo, hi), v)| disk::append(&item_dir(dir, (f64::from_bits(lo), f64::from_bits(hi))), 1, &v).is_ok());
        // Kept, renamed, never deleted: rows of items no longer watched stay readable.
        if moved {
            let _ = std::fs::rename(e.path(), e.path().with_extension("csv.done"));
        }
    }
}

impl App {
    /// Adds a watch item for `lo..hi` Hz (from the From/To fields or a detected signal).
    pub(crate) fn watch_add(&mut self, lo: f64, hi: f64) {
        let r = (lo.min(hi), lo.max(hi));
        if self.prefs.watch.items.iter().any(|i| range(i) == r) {
            self.toast(format!("{} is already watched", mhz_range(r)), false);
            return;
        }
        self.prefs.watch.items.push(WatchItem { name: mhz_range(r), from_hz: r.0, to_hz: r.1, alert: true });
        self.watch_sync();
    }

    /// Tells the sweep thread which ranges to measure; loads the stored history once.
    pub(crate) fn watch_sync(&mut self) {
        if let Ok(mut r) = self.watch.ranges.lock() {
            *r = self.prefs.watch.items.iter().map(range).collect();
        }
        if !self.watch.loaded {
            self.watch.loaded = true;
            self.watch_load();
        }
    }

    /// Folds the sweeps into the heatmap and watch histories; writes closed seconds and raises alerts.
    pub(crate) fn watch_record(&mut self, sweeps: Vec<Sweep>) {
        let (mut notices, mut closed) = (Vec::new(), Vec::new());
        let last = sweeps.last().map(|s| s.t);
        for s in sweeps {
            let heat = &mut self.rig.activity.heat;
            for (h, m) in heat.rows.iter_mut().zip(&s.heat) {
                if let Some((level, active)) = *m {
                    h.add(s.t, level, active);
                }
            }
            for (r, m) in &s.watch {
                let Some((level, active)) = *m else { continue };
                for item in self.prefs.watch.items.iter().filter(|i| range(i) == *r) {
                    let h = self.watch.history.entry(item.name.clone()).or_default();
                    if let Some(sec) = h.add(s.t, level, active)[0] {
                        closed.push((*r, sec));
                    }
                    if h.alert(s.t, self.prefs.watch.alert_s) && item.alert {
                        notices.push((format!("{} is active", item.name), format!("{level:.0} dB"), item.clone()));
                    }
                }
            }
        }
        // Busier than usual: said once an hour per item.
        for item in self.prefs.watch.items.iter().filter(|i| i.alert) {
            let (Some(t), Some(h)) = (last, self.watch.history.get(&item.name)) else { continue };
            let hour = (t / 3600.0).floor();
            if let Some((now, usual)) = busier(h, t)
                && self.watch.told.insert(item.name.clone(), hour) != Some(hour)
            {
                notices.push((format!("{} is busier than usual", item.name), format!("{:.0} % busy this hour, usually {:.0} %", 100.0 * now, 100.0 * usual), item.clone()));
            }
        }
        self.watch_store(closed);
        for (title, text, item) in notices {
            self.watch_notify(&title, &text, &item);
        }
    }

    /// An alert: a notice in the app, a desktop notification if wanted, and the webhook if set.
    fn watch_notify(&mut self, title: &str, text: &str, item: &WatchItem) {
        self.toast(format!("{title} ({text})"), false);
        self.notify_sound(crate::ui::settings::Event::Alert);
        // Not from tests, which run without sound.
        if self.prefs.watch.desktop && self.audio_enabled {
            #[cfg(not(target_arch = "wasm32"))]
            crate::ui::sweep::system_notice(title, text);
        }
        let url = self.prefs.watch.webhook.trim();
        #[cfg(not(target_arch = "wasm32"))]
        if webhook_ok(url) {
            let body = serde_json::json!({ "text": format!("{title} ({text})"), "title": title, "detail": text, "item": item.name, "from_hz": item.from_hz, "to_hz": item.to_hz });
            crate::platform::post_json(url, body.to_string());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (url, item);
    }

    /// Appends closed 1 s rollups to their items' files, if keeping history on disk; thins the
    /// files once a day.
    fn watch_store(&mut self, rows: Vec<((f64, f64), Rollup)>) {
        let Some(dir) = folder().filter(|_| self.prefs.watch.keep_days > 0) else { return };
        let mut by_item: HashMap<(u64, u64), Vec<Rollup>> = HashMap::new();
        for (r, row) in rows.into_iter().filter(|(_, row)| row.start_s > self.watch.loaded_until) {
            by_item.entry((r.0.to_bits(), r.1.to_bits())).or_default().push(row);
        }
        for ((lo, hi), v) in by_item {
            let _ = disk::append(&item_dir(&dir, (f64::from_bits(lo), f64::from_bits(hi))), 0, &v);
        }
        let now = super::decoders::unix_now();
        if (now / 86_400.0) as u64 != self.watch.thinned_day {
            self.watch.thinned_day = (now / 86_400.0) as u64;
            for item in &self.prefs.watch.items {
                let _ = disk::thin(&item_dir(&dir, range(item)), now);
            }
        }
    }

    /// Thins the history on disk and reads it back into the watch items' histories.
    fn watch_load(&mut self) {
        let Some(dir) = folder().filter(|_| self.prefs.watch.keep_days > 0) else { return };
        migrate_csv(&dir, &self.prefs.watch.items);
        let now = super::decoders::unix_now();
        self.watch.thinned_day = (now / 86_400.0) as u64;
        for item in &self.prefs.watch.items {
            let d = item_dir(&dir, range(item));
            let _ = disk::thin(&d, now);
            let h = self.watch.history.entry(item.name.clone()).or_default();
            for (level, r) in disk::load(&d) {
                if level == 0 {
                    self.watch.loaded_until = self.watch.loaded_until.max(r.start_s);
                }
                for l in level..3 {
                    h.fold(l, r);
                }
            }
        }
    }

    /// Watch list, trends, heatmap, settings and export, inside the activity monitor.
    pub(crate) fn watch_body(&mut self, ui: &mut egui::Ui, from_mhz: f64, to_mhz: f64) {
        self.watch_sync();
        egui::CollapsingHeader::new("👁  Watch list, trends and heatmap").default_open(theme::advanced()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("➕  Watch this range").on_hover_text("Add the From–To range above to the watch list (make From and To equal for one channel). Right-click a signal below to watch just that signal.").clicked() {
                    self.watch_add(from_mhz * 1e6, to_mhz * 1e6);
                }
                ui.label("Show");
                for (i, n) in PERIOD_NAMES.iter().enumerate() {
                    ui.selectable_value(&mut self.watch.period, i, *n);
                }
                ui.checkbox(&mut self.watch.week, "Week grid").on_hover_text("Each item's busy % by weekday and hour (local time), from the hours kept");
            });
            let now = super::decoders::unix_now();
            let period = self.watch.period;
            let mut remove = None;
            let mut rename = None;
            for (k, item) in self.prefs.watch.items.iter_mut().enumerate() {
                let h = self.watch.history.get(&item.name);
                let q = h.map(|h| &h.levels[period]);
                ui.horizontal(|ui| {
                    let old = item.name.clone();
                    if ui.add(egui::TextEdit::singleline(&mut item.name).desired_width(150.0)).changed() {
                        rename = Some((old, item.name.clone()));
                    }
                    ui.label(RichText::new(mhz_range(range(item))).small().color(theme::TEXT_DIM));
                    ui.checkbox(&mut item.alert, "Alert").on_hover_text("Show a notice when it has been active for the time set below.");
                    let mut text = match q.and_then(|q| q.back()) {
                        Some(r) => format!("{:.0} % busy · peak {:.0} dB · mean {:.0} dB · {} tx", 100.0 * r.busy_share(), r.peak_db, r.mean_db(), r.transmissions),
                        None => "no data yet".into(),
                    };
                    if let Some((b, u)) = h.and_then(|h| busier(h, now)) {
                        text += &format!(" · busier than usual ({:.0} %, usually {:.0} %)", 100.0 * b, 100.0 * u);
                    }
                    ui.label(RichText::new(text).small()).on_hover_text(format!("Latest {} period", PERIOD_NAMES[period]));
                    if ui.small_button("🗑").on_hover_text("Stop watching (its history in memory goes too)").clicked() {
                        remove = Some(k);
                    }
                });
                trend(ui, q, PERIODS[period].0);
                if self.watch.week {
                    week(ui, h.map(|h| week_grid(h, |t| crate::platform::local(t).offset().local_minus_utc() as f64)));
                }
            }
            if let Some((old, new)) = rename
                && let Some(h) = self.watch.history.remove(&old)
            {
                self.watch.history.insert(new, h);
            }
            if let Some(k) = remove {
                let item = self.prefs.watch.items.remove(k);
                self.watch.history.remove(&item.name);
                self.watch_sync();
            }
            if self.prefs.watch.items.is_empty() {
                ui.label(RichText::new("Nothing watched yet: Watch this range keeps a busy % trend for it.").small().color(theme::TEXT_DIM));
            }
            theme::more(ui, "watch settings (alerts, history, webhook, export)", |ui| {
                ui.horizontal_wrapped(|ui| {
                    let w = &mut self.prefs.watch;
                    ui.label("Alert after");
                    ui.add(egui::DragValue::new(&mut w.alert_s).range(0.0..=600.0).speed(0.5).suffix(" s"));
                    ui.label("active.");
                    let mut keep = w.keep_days > 0;
                    if ui.checkbox(&mut keep, "Keep history on disk").on_hover_text("Off by default. Writes frequencies and levels only, to the activity folder in the settings folder: a row per second kept 7 days, then thinned to a row per minute kept 90 days, then a row per hour kept for ever. Read back at the next start, for the trends and the week grid.").changed() {
                        w.keep_days = if keep { 7 } else { 0 };
                    }
                    ui.checkbox(&mut w.desktop, "Desktop notification").on_hover_text("Alerts also show as a system notification (macOS and Linux)");
                });
                #[cfg(not(target_arch = "wasm32"))]
                ui.horizontal_wrapped(|ui| {
                    let w = &mut self.prefs.watch;
                    ui.label("Webhook");
                    ui.add(egui::TextEdit::singleline(&mut w.webhook).hint_text("off (type a URL to post alerts to)").desired_width(320.0))
                        .on_hover_text("Off when empty. Each alert is posted as JSON (text, title, detail, item, from_hz, to_hz) to this URL and nowhere else: only the item's name, range and level leave the machine.");
                    if !w.webhook.trim().is_empty() && !webhook_ok(w.webhook.trim()) {
                        ui.label(RichText::new("Not an http:// or https:// URL: nothing is sent").small().color(theme::WARN));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("💾  Export rollups CSV…").on_hover_text("Every watch item's rollups at the period shown").clicked() {
                        let mut csv = format!("{CSV_HEADER}\n");
                        for item in &self.prefs.watch.items {
                            for r in self.watch.history.get(&item.name).into_iter().flat_map(|h| &h.levels[period]) {
                                csv += &format!("{}\n", r.csv(&item.name, PERIODS[period].0));
                            }
                        }
                        self.save_csv("rustsdr-watch-rollups.csv", &csv);
                    }
                    if ui.button("💾  Export signals CSV…").on_hover_text("The signal list below").clicked() {
                        let a = &self.rig.activity;
                        let csv = signals_csv(a.log.iter().chain(&a.active));
                        self.save_csv("rustsdr-signals.csv", &csv);
                    }
                });
            });
            let heat = &mut self.rig.activity.heat;
            if !heat.rows.is_empty() {
                ui.label(RichText::new(format!("Occupancy heatmap, busy % per {} (frequency up, time across, newest right)", PERIOD_NAMES[period])).small());
                heatmap(ui, heat, period);
            }
        });
    }

    fn save_csv(&mut self, name: &str, csv: &str) {
        self.save_as(name, csv.as_bytes());
    }
}

/// `start_unix,mhz,width_khz,peak_db,duration_s,hint`, oldest first.
fn signals_csv<'a>(signals: impl Iterator<Item = &'a sdr_session::activity::Signal>) -> String {
    let mut out = String::from("start_unix,mhz,width_khz,peak_db,duration_s,hint\n");
    for s in signals {
        let hint = s.hint.as_ref().map_or(String::new(), |h| h.text().replace(',', " "));
        out += &format!("{:.0},{:.6},{:.1},{:.1},{:.1},{hint}\n", s.start_s, s.center_hz() / 1e6, s.width_hz() / 1e3, s.peak_db, s.duration_s());
    }
    out
}

fn busy_colour(share: f32) -> Color32 {
    theme::RAISED.lerp_to_gamma(*theme::WARN, share.clamp(0.0, 1.0))
}

/// Busy % bars, one per period, newest right.
fn trend(ui: &mut egui::Ui, q: Option<&std::collections::VecDeque<Rollup>>, period: f64) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, theme::PANEL);
    let (Some(q), Some(last)) = (q, q.and_then(|q| q.back())) else { return };
    let n = (rect.width() / 3.0) as usize;
    for r in q.iter().rev().take_while(|r| r.start_s > last.start_s - n as f64 * period) {
        let k = ((last.start_s - r.start_s) / period) as f32;
        let x = rect.right() - (k + 1.0) * 3.0;
        let h = rect.height() * r.busy_share();
        p.rect_filled(Rect::from_min_max(egui::pos2(x, rect.bottom() - h), egui::pos2(x + 2.0, rect.bottom())), 0.0, busy_colour(r.busy_share().max(0.3)));
    }
}

/// Busy % by weekday (rows, Monday first) and hour (columns, local time); grey where nothing was kept.
fn week(ui: &mut egui::Ui, grid: Option<[[Option<f32>; 24]; 7]>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(520.0), 7.0 * 12.0 + 12.0), egui::Sense::hover());
    let p = ui.painter();
    let font = egui::FontId::proportional(9.0);
    let left = rect.left() + 28.0;
    let w = (rect.right() - left) / 24.0;
    for (d, name) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].iter().enumerate() {
        let y = rect.top() + d as f32 * 12.0;
        p.text(egui::pos2(rect.left(), y + 6.0), egui::Align2::LEFT_CENTER, *name, font.clone(), *theme::TEXT_DIM);
        for hr in 0..24 {
            let cell = Rect::from_min_size(egui::pos2(left + hr as f32 * w, y), Vec2::new(w - 1.0, 11.0));
            let share = grid.and_then(|g| g[d][hr]);
            p.rect_filled(cell, 0.0, share.map_or(*theme::PANEL, busy_colour));
        }
    }
    for hr in (0..24).step_by(6) {
        p.text(egui::pos2(left + hr as f32 * w, rect.bottom() - 6.0), egui::Align2::LEFT_CENTER, format!("{hr:02}"), font.clone(), *theme::TEXT_DIM);
    }
}

/// Frequency × time occupancy of the swept range at `period`, newest right.
fn heatmap(ui: &mut egui::Ui, heat: &mut Heat, period: usize) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 128.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, theme::PANEL);
    let step = PERIODS[period].0;
    let Some(newest) = heat.rows.iter().filter_map(|h| h.levels[period].back()).map(|r| r.start_s).reduce(f64::max) else { return };
    // One pixel per period (4 points wide) and frequency column, as a picture.
    let n = ((rect.width() / 4.0) as usize).max(1);
    let sweeps = heat.rows.iter().filter_map(|h| h.levels[period].back()).map(|r| r.sweeps as u64).sum();
    let key = (newest.to_bits(), period, n, sweeps);
    if heat.picture.as_ref().is_none_or(|(k, _)| *k != key) {
        let rows = heat.rows.len();
        let mut img = egui::ColorImage::filled([n, rows], Color32::TRANSPARENT);
        for (c, hist) in heat.rows.iter().enumerate() {
            for r in hist.levels[period].iter().rev().take_while(|r| r.start_s > newest - n as f64 * step) {
                let x = n - 1 - ((newest - r.start_s) / step) as usize;
                img[(x, rows - 1 - c)] = busy_colour(r.busy_share());
            }
        }
        let tex = match heat.picture.take() {
            Some((_, mut t)) => {
                t.set(img, egui::TextureOptions::NEAREST);
                t
            }
            None => ui.ctx().load_texture("heatmap", img, egui::TextureOptions::NEAREST),
        };
        heat.picture = Some((key, tex));
    }
    if let Some((_, tex)) = &heat.picture {
        let w = n as f32 * 4.0;
        let at = Rect::from_min_max(egui::pos2(rect.right() - w, rect.top()), rect.max);
        p.image(tex.id(), at, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
    }
    let lo = heat.cols.first().map_or(0.0, |c| c.0);
    let hi = heat.cols.last().map_or(0.0, |c| c.1);
    let font = egui::FontId::proportional(10.0);
    p.text(rect.left_top() + Vec2::new(3.0, 2.0), egui::Align2::LEFT_TOP, format!("{:.3} MHz", hi / 1e6), font.clone(), *theme::TEXT_DIM);
    p.text(rect.left_bottom() + Vec2::new(3.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{:.3} MHz", lo / 1e6), font, *theme::TEXT_DIM);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_urls() {
        assert!(webhook_ok("https://example.org/hook"));
        assert!(webhook_ok("http://192.168.1.5:8123/api/webhook/x"));
        for bad in ["", "example.org", "ftp://x", "https://", "https:///x", "https://a b", "javascript:alert(1)"] {
            assert!(!webhook_ok(bad), "{bad}");
        }
    }

    #[test]
    fn old_csv_history_moves_into_the_item_folders() {
        let dir = std::env::temp_dir().join(format!("rustsdr-watch-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let r = Rollup { start_s: 1_700_000_040.0, sweeps: 10, busy: 3, peak_db: -41.5, sum_db: -800.0, transmissions: 2 };
        let csv = format!("{CSV_HEADER}\n{}\n{}\n", r.csv("PMR 1", 60.0), r.csv("gone", 60.0));
        std::fs::write(dir.join("watch-day19675.csv"), csv).unwrap();
        let items = [WatchItem { name: "PMR 1".into(), from_hz: 446.00625e6, to_hz: 446.00625e6, alert: true }];
        migrate_csv(&dir, &items);
        assert!(!dir.join("watch-day19675.csv").exists());
        assert!(dir.join("watch-day19675.csv.done").exists(), "the old file is kept");
        let rows = disk::load(&item_dir(&dir, (446.00625e6, 446.00625e6)));
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0, rows[0].1.busy, rows[0].1.peak_db), (1, 3, -41.5));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn signals_csv_lines() {
        let s = sdr_session::activity::Signal { lo_hz: 433.91e6, hi_hz: 433.93e6, peak_db: -23.44, start_s: 1_709_210_096.0, last_s: 1_709_210_101.25, hint: None };
        assert_eq!(signals_csv([s].iter()), "start_unix,mhz,width_khz,peak_db,duration_s,hint\n1709210096,433.920000,20.0,-23.4,5.2,\n");
    }
}
