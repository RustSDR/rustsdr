//! RadioID.net's amateur lists in the app ([`sdr_radioid`]): download or update only when the
//! user presses the button, callsigns for radio IDs, the repeater list (click one to listen) and
//! repeater callsigns on the waterfall.

use super::talkgroups;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_radioid::{Fetched, LISTS, Names, Repeater};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Used until the user picks a country in the repeater list.
// shortcut: not derived from the user's location (no offline country lookup); add one if asked.
const COUNTRY: &str = "Denmark";

struct Download {
    /// Index in [`LISTS`] of the file being fetched, bytes so far and expected.
    file: Arc<AtomicUsize>,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

pub(crate) struct RadioId {
    cfg: Option<PathBuf>,
    ctx: egui::Context,
    names: Option<Arc<Names>>,
    loading_names: AtomicBool,
    /// Last-Modified per list (`None` = not downloaded).
    dates: Vec<Option<String>>,
    dl: Option<Download>,
    pub(crate) repeaters: Vec<Repeater>,
    countries: Vec<String>,
    loading: Option<JoinHandle<Vec<Repeater>>>,
    pub(crate) show: bool,
    /// Downloaded from the Repeaters button: open the list once it is loaded.
    open_when_loaded: bool,
    /// The repeater list's search text.
    search: String,
}

impl RadioId {
    /// `audio` false (tests) leaves the lists alone.
    pub(crate) fn new(audio: bool, ctx: &egui::Context) -> Self {
        let mut r = Self {
            cfg: audio.then(crate::app::config_dir).flatten(),
            ctx: ctx.clone(),
            names: None,
            loading_names: AtomicBool::new(false),
            dates: Vec::new(),
            dl: None,
            repeaters: Vec::new(),
            countries: Vec::new(),
            loading: None,
            show: false,
            open_when_loaded: false,
            search: String::new(),
        };
        r.reload();
        r
    }

    /// Picks up the lists on disk: dates now, names on first look-up, repeaters in the background.
    fn reload(&mut self) {
        let Some(cfg) = self.cfg.clone() else { return };
        let meta: Vec<_> = LISTS.iter().map(|(f, _)| sdr_radioid::meta(&cfg, f)).collect();
        self.dates = meta.iter().map(|m| m.as_ref().map(|m| m.last_modified.clone().unwrap_or_else(|| "downloaded".into()))).collect();
        self.names = (meta[0].is_some() || meta[1].is_some()).then(|| Arc::new(Names::new(&cfg)));
        self.loading_names = AtomicBool::new(false);
        if meta[2].is_some() {
            let ctx = self.ctx.clone();
            self.loading = Some(std::thread::spawn(move || {
                let r = sdr_radioid::repeaters(&cfg);
                ctx.request_repaint();
                r
            }));
        }
    }

    /// RadioID callsign and first name of a radio, once its list is read (the first look-up
    /// starts reading it in the background).
    pub(crate) fn name(&self, protocol: &str, id: u32) -> Option<String> {
        let n = self.names.as_ref()?;
        if let Some(p) = n.peek(protocol, id) {
            return Some(p.label());
        }
        if !self.loading_names.swap(true, Ordering::Relaxed) {
            let (n, ctx) = (n.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                n.load();
                ctx.request_repaint();
            });
        }
        None
    }
}

impl App {
    fn country(&self) -> &str {
        self.prefs.dmr_country.as_deref().unwrap_or(COUNTRY)
    }

    /// Adds `from_name` / `to_name` to a digital call event (for assistants and the call list).
    pub(crate) fn name_call(&self, mut ev: sdr_core::Event) -> sdr_core::Event {
        if let sdr_core::Event::Plugin(p) = &mut ev
            && p.kind == "digital"
        {
            let (q, dir, names) = (p.payload.clone(), &self.prefs.talkgroups, &self.radioid);
            sdr_radioid::annotate(&mut p.payload, |_, group, id| talkgroups::name(dir, names, &q, group, id));
        }
        ev
    }

    pub(crate) fn repeaters_button(&mut self, ui: &mut egui::Ui) {
        if !self.radioid.repeaters.is_empty() {
            if ui.button("Repeaters").on_hover_text("Amateur DMR repeaters from RadioID.net: click one to listen to it").clicked() {
                self.radioid.show = !self.radioid.show;
            }
        } else if self.radioid.dl.is_some() {
            self.radioid_progress(ui);
        } else if self.radioid.loading.is_some() {
            ui.spinner();
            ui.label(RichText::new("Loading repeaters…").small().color(theme::TEXT_DIM));
        } else if let Some(cfg) = self.radioid.cfg.clone() {
            if ui
                .button("⬇  Repeaters")
                .on_hover_text("Download the DMR repeater list and the DMR/NXDN ID lists from RadioID.net (about 25 MB, once; then used offline) and show the repeaters")
                .clicked()
            {
                self.radioid.open_when_loaded = true;
                self.start_radioid_download(cfg);
            }
        } else {
            ui.add_enabled(false, egui::Button::new("Repeaters")).on_disabled_hover_text("No settings folder to keep the lists in");
        }
    }

    /// The running download: progress and ✖ to stop it.
    fn radioid_progress(&self, ui: &mut egui::Ui) {
        let Some(d) = &self.radioid.dl else { return };
        ui.horizontal(|ui| {
            let (done, total) = (d.done.load(Ordering::Relaxed), d.total.load(Ordering::Relaxed));
            let f = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            let file = LISTS[d.file.load(Ordering::Relaxed).min(2)].0;
            ui.add(egui::ProgressBar::new(f).desired_width(160.0).text(format!("{file} {:.1} MB", done as f64 / 1e6)));
            if ui.small_button("✖").on_hover_text("Stop the download").clicked() {
                d.cancel.store(true, Ordering::Relaxed);
            }
        });
    }

    /// Every frame: finish downloads and loads, draw the repeater list.
    pub(crate) fn radioid_frame(&mut self, ctx: &egui::Context) {
        let r = &mut self.radioid;
        if r.loading.as_ref().is_some_and(|h| h.is_finished()) {
            r.repeaters = r.loading.take().and_then(|h| h.join().ok()).unwrap_or_default();
            r.countries = r.repeaters.iter().map(|x| x.country.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
            if std::mem::take(&mut r.open_when_loaded) && !r.repeaters.is_empty() {
                r.show = true;
            }
        }
        let finished = r.dl.as_ref().and_then(|d| d.result.lock().unwrap().take());
        if let Some(res) = finished {
            r.dl = None;
            r.reload();
            match res {
                Ok(s) => self.toast(s, false),
                Err(e) if e == "cancelled" => self.radioid.open_when_loaded = false,
                Err(e) => {
                    self.radioid.open_when_loaded = false;
                    self.error(e);
                }
            }
        }
        if !self.radioid.show {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "repeaters", "DMR repeaters", &mut open, [720.0, 460.0], |app, ui| app.repeaters_body(ui));
        self.radioid.show = open;
    }

    /// In the Directory window: download or update the lists.
    pub(crate) fn radioid_section(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Amateur radio IDs and repeaters");
        ui.label(
            RichText::new("Callsigns for DMR and NXDN radio IDs and a list of DMR repeaters, from RadioID.net. Downloaded only when you press the button (about 25 MB), then used offline; your own names win.")
                .small()
                .color(theme::TEXT_DIM),
        );
        let Some(cfg) = self.radioid.cfg.clone() else {
            ui.label(RichText::new("No settings folder to keep the lists in.").color(theme::TEXT_DIM));
            return;
        };
        for (i, (file, what)) in LISTS.iter().enumerate() {
            let date = self.radioid.dates.get(i).cloned().flatten().unwrap_or_else(|| "not downloaded".into());
            ui.label(RichText::new(format!("{what} ({file}): {date}")).small());
        }
        let have = self.radioid.dates.iter().any(Option::is_some);
        match &self.radioid.dl {
            Some(_) => self.radioid_progress(ui),
            None => {
                let (label, tip) = if have {
                    ("Update", "Ask RadioID.net for newer lists; unchanged ones are not downloaded again")
                } else {
                    ("Download amateur DMR ID list", "Download the DMR and NXDN ID lists and the DMR repeater list from radioid.net into the settings folder")
                };
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.start_radioid_download(cfg);
                }
            }
        }
        ui.label(RichText::new(sdr_radioid::CREDIT).small().color(theme::TEXT_DIM));
    }

    fn start_radioid_download(&mut self, cfg: PathBuf) {
        let d = Download {
            file: Default::default(),
            done: Default::default(),
            total: Default::default(),
            cancel: Default::default(),
            result: Default::default(),
        };
        let (file, done, total, cancel, result, ctx) =
            (d.file.clone(), d.done.clone(), d.total.clone(), d.cancel.clone(), d.result.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let mut said = Vec::new();
            let r = LISTS.iter().enumerate().try_for_each(|(i, (f, what))| {
                file.store(i, Ordering::Relaxed);
                let r = sdr_radioid::download(
                    &cfg,
                    f,
                    |n, t| {
                        total.store(t, Ordering::Relaxed);
                        // Repaint once per megabyte, not per network packet.
                        if done.swap(n, Ordering::Relaxed) >> 20 != n >> 20 {
                            ctx.request_repaint();
                        }
                    },
                    || cancel.load(Ordering::Relaxed),
                )?;
                said.push(format!("{what} {}", if r == Fetched::Unchanged { "unchanged" } else { "updated" }));
                Ok::<_, String>(())
            });
            *result.lock().unwrap() = Some(r.map(|_| format!("RadioID.net: {}", said.join(", "))));
            ctx.request_repaint();
        });
        self.radioid.dl = Some(d);
    }

    fn repeaters_body(&mut self, ui: &mut egui::Ui) {
        let mut country = self.country().to_string();
        ui.horizontal(|ui| {
            ui.label("Country");
            egui::ComboBox::from_id_salt("rptr_country").selected_text(&country).height(400.0).show_ui(ui, |ui| {
                for c in &self.radioid.countries {
                    ui.selectable_value(&mut country, c.clone(), c);
                }
            });
            ui.label(RichText::new(sdr_radioid::CREDIT).small().color(theme::TEXT_DIM));
        });
        if country != self.country() {
            self.prefs.dmr_country = Some(country.clone());
        }
        theme::search_field(ui, &mut self.radioid.search, "Search: callsign, town, network or MHz (434.6)", "Search repeaters");
        let all = self.radioid.repeaters.iter().filter(|r| r.country == country).count();
        let list: Vec<&Repeater> = self.radioid.repeaters.iter().filter(|r| r.country == country && matches(r, &self.radioid.search)).collect();
        let count = if list.len() == all { format!("{all} repeaters") } else { format!("{} of {all} repeaters", list.len()) };
        ui.label(RichText::new(format!("{count}. Click one to listen with the digital voice decoder on its output and colour code.")).small().color(theme::TEXT_DIM));
        let mut pick = None;
        egui::ScrollArea::vertical().id_salt("rptrs").show(ui, |ui| {
            egui::Grid::new("rptrs").striped(true).num_columns(6).spacing([12.0, 4.0]).show(ui, |ui| {
                for h in ["Callsign", "City", "Output", "Offset", "CC", "Network"] {
                    ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
                }
                ui.end_row();
                let h = ui.text_style_height(&egui::TextStyle::Monospace);
                for r in list {
                    if theme::off_screen(ui, h) {
                        ui.end_row();
                        continue;
                    }
                    if ui.add(egui::Button::new(RichText::new(&r.callsign).monospace()).small()).on_hover_text("Listen to this repeater").clicked() {
                        pick = Some((r.freq_hz, r.color_code));
                    }
                    ui.label(&r.city);
                    ui.label(RichText::new(fmt_hz(r.freq_hz)).monospace());
                    ui.label(&r.offset);
                    ui.label(r.color_code.to_string());
                    ui.label(&r.network);
                    ui.end_row();
                }
            });
        });
        if let Some(p) = pick {
            self.rig.dec.repeater = Some(p);
            self.start_decoder("digital");
        }
    }

    /// Callsigns of the chosen country's repeaters whose output is in view, at the top of the
    /// waterfall: every output gets a tick; repeaters on one frequency share a label ("OZ0AMG +1"),
    /// and labels go in up to three rows where they fit, so they never overlap.
    pub(crate) fn repeater_markers(&self, painter: &egui::Painter, wf: egui::Rect, x_of: &dyn Fn(f64) -> f32) {
        if self.radioid.repeaters.is_empty() {
            return;
        }
        let country = self.country();
        // The frequency test first: it drops nearly all of a large list before the text compare.
        let mut here: Vec<(f32, u64, &str)> = Vec::new();
        for r in &self.radioid.repeaters {
            let x = x_of(r.freq_hz - self.rig.center_hz);
            if (wf.left()..=wf.right()).contains(&x) && r.country == country {
                here.push((x, r.freq_hz.round() as u64, &r.callsign));
            }
        }
        here.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(b.2)));
        const ROWS: usize = 3;
        let font = egui::FontId::proportional(10.5);
        let row_h = 13.0;
        let mut row_end = [f32::NEG_INFINITY; ROWS];
        let mut k = 0;
        while k < here.len() {
            let (x, hz, call) = here[k];
            let same = here[k..].iter().take_while(|h| h.1 == hz).count();
            k += same;
            let text = if same > 1 { format!("{call} +{}", same - 1) } else { call.to_string() };
            let g = painter.layout_no_wrap(text, font.clone(), theme::WARN);
            let Some(row) = row_end.iter().position(|&end| x + 3.0 > end + 4.0) else {
                painter.vline(x, wf.top()..=wf.top() + 6.0, egui::Stroke::new(1.0, theme::WARN.gamma_multiply(0.6)));
                continue;
            };
            let at = egui::Pos2::new(x + 3.0, wf.top() + 1.0 + row as f32 * row_h);
            row_end[row] = at.x + g.size().x;
            painter.vline(x, wf.top()..=at.y + row_h - 2.0, egui::Stroke::new(1.0, theme::WARN));
            painter.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(1.0), 2.0, theme::BG.gamma_multiply(0.8));
            painter.galley(at, g, theme::WARN);
        }
    }
}

/// The search over a repeater: words in its callsign, town or network (any case), or a number as
/// the start of its output frequency in MHz ("434.6" finds 434.6000–434.6999).
fn matches(r: &Repeater, search: &str) -> bool {
    search.split_whitespace().all(|w| {
        let w = w.to_lowercase();
        let mhz = format!("{:.4}", r.freq_hz / 1e6);
        mhz.starts_with(&w) || [&r.callsign, &r.city, &r.network].iter().any(|f| f.to_lowercase().contains(&w))
    })
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn finds_by_callsign_town_network_or_frequency() {
        let r = Repeater { callsign: "OZ0KAR".into(), city: "Herlev".into(), country: "Denmark".into(), freq_hz: 434.625e6, offset: "-2.000".into(), color_code: 14, network: "BM".into() };
        for hit in ["", "oz0k", "herlev", "bm", "434.6", "434.625", "Herlev bm"] {
            assert!(matches(&r, hit), "{hit}");
        }
        for miss in ["oz1", "434.7", "herlev dmr-plus"] {
            assert!(!matches(&r, miss), "{miss}");
        }
    }
}
