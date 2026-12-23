//! Watch list for the activity monitor: named ranges and channels kept in the settings, their
//! 1 s / 1 min / 1 h rollups (`sdr_session::watch`) with trend charts, an occupancy heatmap of the
//! swept range, alerts as a small notice, CSV export, and an optional on-disk history (off by
//! default, with a retention limit). Frequencies and levels only; nothing leaves the machine.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, Rect, RichText, Vec2};
use sdr_session::sweep::Row;
use sdr_session::watch::{CSV_HEADER, History, PERIODS, Rollup, measure_floored};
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
    /// Show a notice when it becomes active.
    pub(crate) alert: bool,
}

/// Saved with the settings.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct WatchPrefs {
    pub(crate) items: Vec<WatchItem>,
    /// Seconds a watched range must stay active before the notice.
    pub(crate) alert_s: f64,
    /// Days of 1-minute rollups kept on disk; 0 = not written.
    pub(crate) keep_days: u32,
}

impl Default for WatchPrefs {
    fn default() -> Self {
        Self { items: Vec::new(), alert_s: 2.0, keep_days: 0 }
    }
}

/// History per watch item (by name), the period shown, and the ranges the running sweep measures.
#[derive(Default)]
pub(crate) struct Watch {
    history: HashMap<String, History>,
    period: usize,
    loaded: bool,
    /// Newest minute read back from disk (already stored, so not written again).
    loaded_until: f64,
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

/// Day files `watch-day<N>.csv` in the history folder, oldest first, after deleting those older than `keep_days`.
fn day_files(keep_days: u32) -> Vec<std::path::PathBuf> {
    let today = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400);
    let mut v: Vec<_> = folder()
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let day = name.strip_prefix("watch-day")?.strip_suffix(".csv")?.parse::<u64>().ok()?;
            Some((day, e.path()))
        })
        .collect();
    v.sort();
    v.into_iter()
        .filter(|(day, path)| day + keep_days as u64 > today || std::fs::remove_file(path).is_err())
        .map(|(_, p)| p)
        .collect()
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

    /// Folds the sweeps into the heatmap and watch histories; writes closed minutes and raises alerts.
    pub(crate) fn watch_record(&mut self, sweeps: Vec<Sweep>) {
        let (mut notices, mut closed) = (Vec::new(), Vec::new());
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
                    if let Some(min) = h.add(s.t, level, active)[1] {
                        closed.push((item.name.clone(), min));
                    }
                    if h.alert(s.t, self.prefs.watch.alert_s) && item.alert {
                        notices.push(format!("{} is active ({level:.0} dB)", item.name));
                    }
                }
            }
        }
        for (name, r) in closed {
            self.watch_store(&name, &r);
        }
        for n in notices {
            self.toast(n, false);
        }
    }

    /// Appends a closed 1-minute rollup to today's file, if keeping history on disk.
    fn watch_store(&self, name: &str, r: &Rollup) {
        use std::io::Write;
        let Some(dir) = folder().filter(|_| self.prefs.watch.keep_days > 0 && r.start_s > self.watch.loaded_until) else { return };
        let path = dir.join(format!("watch-day{}.csv", (r.start_s / 86_400.0) as u64));
        let new = !path.exists();
        if new {
            day_files(self.prefs.watch.keep_days);
        }
        let _ = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(&path))
            .and_then(|mut f| {
                if new {
                    writeln!(f, "{CSV_HEADER}")?;
                }
                writeln!(f, "{}", r.csv(name, 60.0))
            });
    }

    /// Deletes day files past the retention limit and reads the rest back into the histories.
    fn watch_load(&mut self) {
        if self.prefs.watch.keep_days == 0 {
            return;
        }
        for path in day_files(self.prefs.watch.keep_days) {
            for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
                if let Some((name, 60.0, r)) = Rollup::parse_csv(line) {
                    self.watch.loaded_until = self.watch.loaded_until.max(r.start_s);
                    let h = self.watch.history.entry(name).or_default();
                    h.fold(1, r);
                    h.fold(2, r);
                }
            }
        }
    }

    /// Watch list, trends, heatmap, settings and export, inside the activity monitor.
    pub(crate) fn watch_body(&mut self, ui: &mut egui::Ui, from_mhz: f64, to_mhz: f64) {
        self.watch_sync();
        egui::CollapsingHeader::new("👁  Watch list, trends and heatmap").default_open(true).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("➕  Watch this range").on_hover_text("Add the From–To range above to the watch list (make From and To equal for one channel). Right-click a signal below to watch just that signal.").clicked() {
                    self.watch_add(from_mhz * 1e6, to_mhz * 1e6);
                }
                ui.label("Show");
                for (i, n) in PERIOD_NAMES.iter().enumerate() {
                    ui.selectable_value(&mut self.watch.period, i, *n);
                }
            });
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
                    let text = match q.and_then(|q| q.back()) {
                        Some(r) => format!("{:.0} % busy · peak {:.0} dB · mean {:.0} dB · {} tx", 100.0 * r.busy_share(), r.peak_db, r.mean_db(), r.transmissions),
                        None => "no data yet".into(),
                    };
                    ui.label(RichText::new(text).small()).on_hover_text(format!("Latest {} period", PERIOD_NAMES[period]));
                    if ui.small_button("🗑").on_hover_text("Stop watching (its history in memory goes too)").clicked() {
                        remove = Some(k);
                    }
                });
                trend(ui, q, PERIODS[period].0);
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
                ui.label(RichText::new("Nothing watched yet.").small().color(theme::TEXT_DIM));
            }
            ui.horizontal_wrapped(|ui| {
                let w = &mut self.prefs.watch;
                ui.label("Alert after");
                ui.add(egui::DragValue::new(&mut w.alert_s).range(0.0..=600.0).speed(0.5).suffix(" s"));
                ui.label("active.");
                let mut keep = w.keep_days > 0;
                if ui.checkbox(&mut keep, "Keep 1-minute history on disk").on_hover_text("Off by default. Writes frequencies and levels only, to the activity folder in the settings folder; older days are deleted.").changed() {
                    w.keep_days = if keep { 7 } else { 0 };
                }
                if w.keep_days > 0 {
                    ui.label("for");
                    ui.add(egui::DragValue::new(&mut w.keep_days).range(1..=90).suffix(" days"));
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
    fn signals_csv_lines() {
        let s = sdr_session::activity::Signal { lo_hz: 433.91e6, hi_hz: 433.93e6, peak_db: -23.44, start_s: 1_709_210_096.0, last_s: 1_709_210_101.25, hint: None };
        assert_eq!(signals_csv([s].iter()), "start_unix,mhz,width_khz,peak_db,duration_s,hint\n1709210096,433.920000,20.0,-23.4,5.2,\n");
    }
}
