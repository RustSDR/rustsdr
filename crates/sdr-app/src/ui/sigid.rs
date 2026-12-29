//! Identify tab › Signal database: the Signal Identification Wiki database (downloaded from GitHub only when
//! the user presses Download), filters and ranked matches, a details view with the waterfall
//! picture and sound clip, "Analyse this frequency" (measures the selected receiver with the analyser and
//! fills in the filters) and the user's own signals (add, edit, delete, save from the radio,
//! import/export). Desktop only.

use super::theme;
use crate::app::{App, fmt_hz, mode_info};
use eframe::egui::{self, RichText};
use sdr_sigid::{Filter, Item, Signal, fetch};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

enum Msg {
    Latest(String),
    Installed(String, usize),
    Failed(String),
}

struct Job {
    rx: Receiver<Msg>,
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    downloading: bool,
}

/// A receiver's sound being recorded into one of the user's signals.
struct Clip {
    channel: u32,
    dir: PathBuf,
    secs: f64,
    /// (sample rate, mono samples)
    buf: Arc<Mutex<(f64, Vec<f32>)>>,
}

/// One of the user's signals being edited: list fields as comma-separated text.
#[derive(Clone, Default)]
struct Draft {
    sig: Signal,
    freqs_mhz: String,
    bws_khz: String,
    acf_ms: String,
    modulation: String,
    mode: String,
    location: String,
    category: String,
}

fn nums(items: &[Item<f64>], scale: f64) -> String {
    sdr_sigid::list(items, |v| format!("{}", v / scale))
}

fn words(items: &[Item<String>]) -> String {
    sdr_sigid::list(items, |v| v)
}

/// "433.92, 868.3" or "433,92; 868,3": items split on `;` or ", ", a comma inside one is a
/// decimal comma; "433.92,868.3" (no space, already a point) still splits on the comma.
fn parse_nums(s: &str, scale: f64) -> Vec<Item<f64>> {
    s.split(';')
        .flat_map(|v| v.split(", "))
        .flat_map(|v| match v.trim().replace(',', ".").parse::<f64>() {
            Ok(n) => vec![n],
            Err(_) => v.split(',').filter_map(|v| v.trim().parse().ok()).collect(),
        })
        .map(|v| Item {
            value: v * scale,
            description: String::new(),
        })
        .collect()
}

fn split(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_words(s: &str) -> Vec<Item<String>> {
    split(s)
        .into_iter()
        .map(|v| Item {
            value: v,
            description: String::new(),
        })
        .collect()
}

impl Draft {
    fn new(s: Signal) -> Self {
        Self {
            freqs_mhz: nums(&s.frequency, 1e6),
            bws_khz: nums(&s.bandwidth, 1e3),
            acf_ms: nums(&s.acf, 1.0),
            modulation: words(&s.modulation),
            mode: words(&s.mode),
            location: words(&s.location),
            category: s.category.join(", "),
            sig: s,
        }
    }

    fn signal(&self) -> Signal {
        Signal {
            frequency: parse_nums(&self.freqs_mhz, 1e6),
            bandwidth: parse_nums(&self.bws_khz, 1e3),
            acf: parse_nums(&self.acf_ms, 1.0),
            modulation: parse_words(&self.modulation),
            mode: parse_words(&self.mode),
            location: parse_words(&self.location),
            category: split(&self.category),
            ..self.sig.clone()
        }
    }
}

#[derive(Default)]
pub(crate) struct SigId {
    pub(crate) show: bool,
    /// Loads of `signals` so far: a search result is kept until the filter or the list changes.
    loads: u64,
    /// The last searches: filter, load, and the hits (index into `signals`, why), closest first.
    found: Vec<(Filter, u64, Hits)>,
    /// Where `sigid/` and `sigid-mine/` live instead of the settings folder (tests).
    pub(crate) home: Option<PathBuf>,
    signals: Option<Vec<Signal>>,
    installed: Option<String>,
    /// Chip choices (modulation, mode, location, category), most common first.
    chips: [Vec<String>; 4],
    versions: (u32, u32),
    filter: Filter,
    /// What "Analyse this frequency" measured: the frequency and the analyser's numbers.
    measured_raw: Option<(f64, serde_json::Value)>,
    /// The AI's answer about the measured signal.
    ai: Option<super::analysis::Ai>,
    pub(crate) measuring: bool,
    /// The signal shown in detail (its folder).
    picked: Option<PathBuf>,
    picture: Option<(PathBuf, Option<egui::TextureHandle>)>,
    latest: Option<String>,
    job: Option<Job>,
    draft: Option<Draft>,
    confirm_delete: bool,
    clip_secs: f64,
    clip: Option<Clip>,
    player: Option<Player>,
}

type Hits = std::sync::Arc<[(usize, Vec<String>)]>;

/// A sound clip playing in the app.
struct Player {
    path: PathBuf,
    /// None in tests (no sound card).
    _out: Option<sdr_audio::AudioOut>,
    started: std::time::Instant,
    secs: f64,
}

/// A clip (WAV or Ogg Vorbis) as mono samples at `rate` Hz.
fn load_clip(path: &Path) -> Result<(f64, Vec<f32>), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mono = |ch: usize, v: Vec<f32>| -> Vec<f32> { v.chunks(ch.max(1)).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect() };
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ogg")) {
        let f = std::fs::File::open(path).map_err(|e| err(&e))?;
        let mut r = lewton::inside_ogg::OggStreamReader::new(f).map_err(|e| err(&e))?;
        let (rate, ch) = (r.ident_hdr.audio_sample_rate as f64, r.ident_hdr.audio_channels as usize);
        let mut v = Vec::new();
        while let Some(p) = r.read_dec_packet_itl().map_err(|e| err(&e))? {
            v.extend(p.into_iter().map(|s| s as f32 / 32768.0));
        }
        return Ok((rate, mono(ch, v)));
    }
    let r = hound::WavReader::open(path).map_err(|e| err(&e))?;
    let spec = r.spec();
    let v: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.into_samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let full = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.into_samples::<i32>().map(|s| s.map(|s| s as f32 / full)).collect()
        }
    }
    .map_err(|e| err(&e))?;
    Ok((spec.sample_rate as f64, mono(spec.channels as usize, v)))
}

/// Mono at `from` Hz to interleaved stereo at `to` Hz (linear interpolation).
fn to_stereo(from: f64, v: &[f32], to: f64) -> Vec<f32> {
    let n = (v.len() as f64 * to / from) as usize;
    (0..n)
        .flat_map(|i| {
            let x = i as f64 * from / to;
            let (j, f) = (x as usize, (x.fract()) as f32);
            let s = v[j] * (1.0 - f) + v.get(j + 1).copied().unwrap_or(v[j]) * f;
            [s, s]
        })
        .collect()
}

/// (occupied bandwidth Hz, first frame period ms) from the analyser's measurements.
fn measured(m: &serde_json::Value) -> (Option<f64>, Option<f64>) {
    (m["occupied_bw_hz"].as_f64().filter(|b| *b > 0.0), m["acf_ms"][0].as_f64())
}

/// Distinct values, most common first.
/// One line for a measurement: "446.3994 MHz · unmodulated carrier · about 98 Hz wide".
fn summary(hz: f64, m: &serde_json::Value) -> String {
    let (bw, acf) = measured(m);
    let mut text = format!("{} · {}", fmt_hz(hz), m["local_guess"].as_str().unwrap_or("?"));
    if let Some(bw) = bw {
        text += &format!(" · about {} wide", fmt_hz(bw));
    }
    if let Some(acf) = acf {
        text += &format!(" · repeats every {acf} ms");
    }
    text
}

fn by_count<'a>(values: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut n = std::collections::HashMap::<&str, usize>::new();
    values.for_each(|v| *n.entry(v).or_default() += 1);
    let mut v: Vec<(&str, usize)> = n.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.into_iter().map(|(s, _)| s.to_string()).collect()
}

/// "(value ± tolerance)" filter row with an on/off checkbox; values shown divided by `scale`.
fn range_row(
    ui: &mut egui::Ui,
    name: &str,
    tip: &str,
    f: &mut Option<(f64, f64)>,
    default: (f64, f64),
    scale: f64,
    unit: &str,
) {
    ui.horizontal(|ui| {
        let mut on = f.is_some();
        ui.checkbox(&mut on, name).on_hover_text(tip);
        if on != f.is_some() {
            *f = on.then_some(default);
        }
        if let Some((v, tol)) = f {
            let (mut a, mut b) = (*v / scale, *tol / scale);
            ui.add(
                egui::DragValue::new(&mut a)
                    .speed(0.01)
                    .suffix(unit)
                    .range(0.0..=f64::MAX),
            );
            ui.label("±");
            ui.add(
                egui::DragValue::new(&mut b)
                    .speed(0.01)
                    .suffix(unit)
                    .range(0.0..=f64::MAX),
            );
            (*v, *tol) = (a * scale, b * scale);
        }
    });
}

fn unix_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn write_wav(path: &Path, rate: f64, samples: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate.round() as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let mut w = hound::WavWriter::create(path, spec).map_err(err)?;
    for s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .map_err(err)?;
    }
    w.finalize().map_err(err)
}

impl App {
    /// The folder `sigid/` and `sigid-mine/` live in.
    fn sigid_home(&self) -> Option<PathBuf> {
        self.sigid.home.clone().or_else(crate::app::config_dir)
    }

    /// Keeps the Signal ID files in `home` instead of the settings folder (tests use a fixture).
    pub fn set_sigid_home(&mut self, home: PathBuf) {
        self.sigid.home = Some(home);
        self.sigid.signals = None;
    }

    /// The selected receiver: (channel id, Hz, bandwidth Hz, mode name).
    fn sigid_receiver(&self) -> Option<(u32, f64, f64, &'static str)> {
        let c = self.selected_channel()?;
        let s = &c.settings;
        Some((
            c.id,
            self.rig.center_hz + c.offset_hz,
            s.bandwidth_hz,
            mode_info(s.mode).0,
        ))
    }

    /// Opens the window on the selected receiver's frequency.
    pub(crate) fn open_sigid(&mut self) {
        self.show_identify(true);
        if let Some((_, hz, ..)) = self.sigid_receiver() {
            self.sigid.filter.freq = Some((hz, 0.0));
        }
    }

    /// "What is this?": measure the selected receiver (3 s, for the ACF) and fill in the filters.
    fn sigid_measure(&mut self) {
        self.start_capture(true);
        self.sigid.measuring = true;
        (self.sigid.measured_raw, self.sigid.ai) = (None, None);
    }

    /// The analyser's measurements for "What is this?".
    pub(crate) fn sigid_measured(&mut self, hz: f64, m: &serde_json::Value) {
        let (bw, acf) = measured(m);
        let s = &mut self.sigid;
        s.measuring = false;
        s.filter = Filter::measured(hz, bw, acf);
        (s.measured_raw, s.ai) = (Some((hz, m.clone())), None);
        self.show_identify(true);
    }

    /// The closest database signals for a measurement, as (title, frequencies and why, folder),
    /// for "What is this signal?". `None` while there is no database (nor own signals).
    pub(crate) fn sigid_matches(&mut self, hz: f64, m: &serde_json::Value, n: usize) -> Option<Vec<(String, String, PathBuf)>> {
        if self.sigid.signals.is_none() {
            self.sigid_load();
        }
        self.sigid.signals.as_deref().filter(|a| !a.is_empty())?;
        let (bw, acf) = measured(m);
        let hits = self.sigid_find(&Filter::measured(hz, bw, acf));
        let all = self.sigid.signals.as_deref()?;
        Some(
            hits.iter()
                .take(n)
                .map(|(i, why)| (all[*i].title.clone(), format!("{}  ·  {}", all[*i].frequency_text(), why.join("; ")), all[*i].dir.clone()))
                .collect(),
        )
    }

    /// Opens Identify's signal database on a measurement, showing `pick` (a match's folder) in detail.
    pub(crate) fn sigid_open_match(&mut self, hz: f64, m: &serde_json::Value, pick: Option<PathBuf>) {
        self.sigid_measured(hz, m);
        let s = &mut self.sigid;
        (s.picked, s.draft, s.confirm_delete) = (pick, None, false);
        // The tab may already be open on the measurement: bring the database forward.
        self.show_identify(true);
    }

    /// Downloads the database ("What is this signal?" offers it when there is none).
    pub(crate) fn sigid_download(&mut self) {
        if self.sigid.job.is_none() {
            self.sigid_start(true);
        }
    }

    pub(crate) fn sigid_downloading(&self) -> bool {
        self.sigid.job.as_ref().is_some_and(|j| j.downloading)
    }

    fn sigid_load(&mut self) {
        let home = self.sigid_home();
        let all = home.as_deref().map(sdr_sigid::load_all).unwrap_or_default();
        let s = &mut self.sigid;
        s.installed = home.as_deref().and_then(sdr_sigid::installed);
        s.chips = [
            by_count(all.iter().flat_map(|s| &s.modulation).map(|i| &i.value)),
            by_count(all.iter().flat_map(|s| &s.mode).map(|i| &i.value)),
            by_count(all.iter().flat_map(|s| &s.location).map(|i| &i.value)),
            by_count(all.iter().flat_map(|s| &s.category)),
        ];
        let v = all.iter().map(|s| s.added_since).filter(|v| *v > 0);
        s.versions = (v.clone().min().unwrap_or(0), v.max().unwrap_or(0));
        s.signals = Some(all);
        s.loads += 1;
    }

    /// The database search for `f`, done once per filter and load (the tab and "What is this
    /// signal?" each keep theirs). Empty while nothing is loaded.
    fn sigid_find(&mut self, f: &Filter) -> Hits {
        let s = &mut self.sigid;
        let Some(all) = s.signals.as_deref() else { return Hits::from([]) };
        if let Some((.., h)) = s.found.iter().find(|(g, l, _)| g == f && *l == s.loads) {
            return h.clone();
        }
        let hits: Hits = sdr_sigid::find(all, f).into_iter().map(|h| (h.index, h.why)).collect();
        s.found.push((f.clone(), s.loads, hits.clone()));
        if s.found.len() > 2 {
            s.found.remove(0);
        }
        hits
    }

    fn sigid_start(&mut self, downloading: bool) {
        let Some(home) = self.sigid_home() else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let job = Job {
            rx,
            done: Default::default(),
            cancel: Default::default(),
            downloading,
        };
        let (done, cancel, ctx) = (job.done.clone(), job.cancel.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = fetch::latest().and_then(|tag| {
                _ = tx.send(Msg::Latest(tag.clone()));
                if !downloading {
                    return Ok(None);
                }
                let progress = |n: u64| {
                    // Repaint once per megabyte, not per network packet.
                    if done.swap(n, Ordering::Relaxed) >> 20 != n >> 20 {
                        ctx.request_repaint();
                    }
                };
                fetch::download(&home, &tag, progress, || cancel.load(Ordering::Relaxed))
                    .map(|n| Some((tag, n)))
            });
            _ = tx.send(match r {
                Ok(Some((tag, n))) => Msg::Installed(tag, n),
                Ok(None) => return ctx.request_repaint(),
                Err(e) => Msg::Failed(e),
            });
            ctx.request_repaint();
        });
        self.sigid.job = Some(job);
    }

    /// Every frame: finish downloads and sound clips; load the database once its view is open.
    pub(crate) fn sigid_frame(&mut self) {
        let (mut msgs, mut ended) = (Vec::new(), false);
        if let Some(j) = &self.sigid.job {
            loop {
                match j.rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(e) => {
                        ended = e == std::sync::mpsc::TryRecvError::Disconnected;
                        break;
                    }
                }
            }
        }
        for m in msgs {
            match m {
                Msg::Latest(tag) => self.sigid.latest = Some(tag),
                Msg::Installed(tag, n) => {
                    self.toast(
                        format!("Signal database {tag} installed: {n} signals"),
                        false,
                    );
                    self.sigid.signals = None;
                }
                Msg::Failed(e) if e == "cancelled" => {}
                Msg::Failed(e) => self.error(e),
            }
        }
        if ended {
            self.sigid.job = None;
        }
        self.sigid_clip_poll();
        if !self.sigid.show {
            return;
        }
        // Drawn in the Identify tab (`identify_window`).
        if self.sigid.signals.is_none() {
            self.sigid_load();
        }
    }

    /// Measuring the receiver first, the search under it; the database and sharing a click away.
    pub(crate) fn sigid_body(&mut self, ui: &mut egui::Ui) {
        self.sigid_analyse_card(ui);
        ui.add_space(4.0);
        theme::search_field(ui, &mut self.sigid.filter.text, "Search signals by name or text, e.g. STANAG, buzzer, radar", "Search signals");
        // Not installed yet, or downloading: in view, as that is the next step.
        let ready = self.sigid.installed.is_some() && self.sigid.job.as_ref().is_none_or(|j| !j.downloading);
        if !ready {
            self.sigid_database_row(ui);
        }
        theme::more(ui, "database and sharing", |ui| {
            if ready {
                self.sigid_database_row(ui);
            }
            self.sigid_mine_row(ui);
        });
        ui.separator();
        // The true half-width, from the outer ui: nested scroll areas with auto_shrink off report
        // available_width too wide, so content (wrapped text, the measured card) would otherwise
        // bleed across into the other column. Pin each column's content to this.
        let col_w = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(1.0);
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical()
                .id_salt("sigid-left")
                .auto_shrink([false, false])
                .show(&mut cols[0], |ui| {
                    ui.set_max_width(col_w);
                    self.sigid_measured_card(ui);
                    self.sigid_filters(ui);
                    self.sigid_results(ui);
                    ui.add_space(6.0);
                    ui.label(RichText::new(sdr_sigid::ATTRIBUTION).small().color(theme::TEXT_DIM));
                });
            egui::ScrollArea::vertical()
                .id_salt("sigid-right")
                .auto_shrink([false, false])
                .show(&mut cols[1], |ui| {
                    ui.set_max_width(col_w);
                    if self.sigid.draft.is_some() {
                        self.sigid_editor(ui);
                    } else {
                        self.sigid_details(ui);
                    }
                });
        });
    }

    /// Installed version, Download / Check for update, progress; the attribution.
    fn sigid_database_row(&mut self, ui: &mut egui::Ui) {
        let s = &self.sigid;
        let n = s
            .signals
            .as_ref()
            .map_or(0, |v| v.iter().filter(|s| !s.mine).count());
        let mut start = None;
        ui.horizontal_wrapped(|ui| {
            match &s.installed {
                Some(v) => {
                    ui.label(RichText::new(format!("Signal database {v}: {n} signals")).strong());
                }
                None => {
                    ui.label("No signal database yet: about 580 signals with waterfall pictures and sound clips.")
                        .on_hover_text("The Signal Identification Wiki's signal descriptions, about 300 MB, downloaded from GitHub once. Your own signals work without it.");
                }
            }
            match &s.job {
                Some(j) if j.downloading => {
                    let done = j.done.load(Ordering::Relaxed);
                    let f = (done as f32 / fetch::APPROX_BYTES as f32).min(0.99);
                    ui.add(egui::ProgressBar::new(f).desired_width(160.0).text(format!("{} MB of about {} MB", done / 1_000_000, fetch::APPROX_BYTES / 1_000_000)))
                        .on_hover_text("Downloading from github.com/AresValley/Artemis-Database. You can keep using the radio meanwhile.");
                    if ui.button("Cancel").on_hover_text("Stop the download; the database you have stays").clicked() {
                        j.cancel.store(true, Ordering::Relaxed);
                    }
                }
                Some(_) => {
                    ui.spinner();
                }
                None => {
                    let newer = s.latest.as_ref().filter(|l| Some(*l) != s.installed.as_ref());
                    let label = match (&s.installed, newer) {
                        (None, _) => "⬇  Download (about 300 MB)".to_string(),
                        (Some(_), Some(l)) => format!("⬇  Update to {l}"),
                        (Some(_), None) => String::new(),
                    };
                    let b = if s.installed.is_none() { super::analysis::primary(&label) } else { egui::Button::new(label.as_str()) };
                    if !label.is_empty() && ui.add(b).on_hover_text("Download the newest release from GitHub (about 300 MB) into the settings folder").clicked() {
                        start = Some(true);
                    }
                    if s.installed.is_some() {
                        if ui.button("Check for update").on_hover_text("Ask GitHub for the newest release (nothing else is sent)").clicked() {
                            start = Some(false);
                        }
                        if let Some(l) = &s.latest && Some(l) == s.installed.as_ref() {
                            ui.label(RichText::new("✔ up to date").color(theme::GOOD));
                        }
                    }
                }
            }
        });
        if let Some(d) = start {
            self.sigid_start(d);
        }
    }

    /// Under the search: measure the selected receiver ("Analyse this frequency"), save it, or
    /// describe a new signal, with what is going on next to them.
    fn sigid_analyse_card(&mut self, ui: &mut egui::Ui) {
        let rx = self.sigid_receiver();
        let can_measure = rx.is_some() && self.rig.device.is_some() && !self.sigid.measuring;
        let transcribing = rx.is_some_and(|r| self.rig.stt.0.contains_key(&r.0));
        if self.sigid.clip_secs == 0.0 {
            self.sigid.clip_secs = 15.0;
        }
        let (mut analyse, mut save, mut new) = (false, false, false);
        let what = match rx {
            Some((_, hz, bw, mode)) => format!("Selected receiver: {} · {mode} · {} wide", fmt_hz(hz), fmt_hz(bw)),
            None => "Click the signal in the waterfall to put a receiver on it.".to_string(),
        };
        ui.horizontal_wrapped(|ui| {
            // Without a database, downloading it is the one primary action.
            let label = "🔬  Analyse this frequency";
            let b = if self.sigid.installed.is_some() { theme::primary(label, false) } else { egui::Button::new(label) };
            analyse = ui
                .add_enabled(can_measure, b)
                .on_hover_text(format!("{what}\nListens for 3 s, measures its width, modulation and repetition, and lists the signals that match"))
                .on_disabled_hover_text("Open a radio and select a receiver on a signal first")
                .clicked();
            save = ui
                .add_enabled(rx.is_some() && self.sigid.clip.is_none(), egui::Button::new("💾  Save this signal"))
                .on_hover_text(format!("Keep the selected receiver's signal in My signals: frequency, bandwidth and mode, a waterfall picture and a {:.0} s sound clip", self.sigid.clip_secs))
                .on_disabled_hover_text("Select a receiver first (or wait for the clip being recorded)")
                .clicked();
            new = ui.button("➕  New signal").on_hover_text("Describe a signal of your own").clicked();
            if rx.is_none() {
                ui.label(RichText::new(&what).small().color(theme::TEXT_DIM));
            }
        });
        let (started, timed_out) = self.sigid_capture_state();
        if self.sigid.measuring {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(if started {
                    "Listening for 3 s…"
                } else {
                    "Waiting for the signal to come on (up to 2 minutes), then listening for 3 s…"
                });
                if ui.button("Stop").clicked() {
                    self.stop_capture();
                }
            });
        } else if timed_out && self.sigid.measured_raw.is_none() {
            ui.label(RichText::new("Nothing rose above the noise in 2 minutes.").strong())
                .on_hover_text("Check the receiver sits on the signal, or press Analyse just before it sends (press the remote, key the radio).");
        }
        if let Some(c) = &self.sigid.clip {
            let got = c.buf.lock().map_or(0.0, |b| b.1.len() as f64 / b.0.max(1.0));
            ui.add(egui::ProgressBar::new((got / c.secs) as f32).text("Recording the sound clip…"));
        }
        if transcribing {
            ui.label(RichText::new("No sound clip is saved while this receiver is transcribed.").small().color(theme::TEXT_DIM));
        }
        if analyse {
            self.sigid_measure();
        }
        if new {
            self.sigid_new(rx.map(|r| r.1));
        }
        if save
            && let Some(r) = rx
            && let Some(home) = self.sigid_home()
        {
            self.sigid_save_this(&home, r, !transcribing);
        }
    }

    /// What "Analyse this frequency" found, with who may send there and the AI next to it.
    fn sigid_measured_card(&mut self, ui: &mut egui::Ui) {
        let Some((hz, m)) = self.sigid.measured_raw.clone() else { return };
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("What you measured").strong());
            let (bw, acf) = measured(&m);
            egui::Grid::new("sigid-measured").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                let mut row = |k: &str, v: String| {
                    ui.label(RichText::new(k).color(theme::TEXT_DIM));
                    ui.label(RichText::new(v).strong());
                    ui.end_row();
                };
                row("Frequency", fmt_hz(hz));
                row("Looks like", m["local_guess"].as_str().unwrap_or("?").to_string());
                if let Some(bw) = bw {
                    row("Width", format!("about {}", fmt_hz(bw)));
                }
                if let Some(acf) = acf {
                    row("Repeats every", format!("{acf} ms"));
                }
            });
            // Half the measured width either side (at least a narrow channel) finds the licence it falls in.
            let tol = bw.map_or(12.5e3, |b| b / 2.0).clamp(6.25e3, 1e6);
            self.dk_register_ui(ui, hz, tol);
            ui.add_space(4.0);
            let hits = self.sigid_find(&self.sigid.filter.clone());
            let all = self.sigid.signals.as_deref().unwrap_or_default();
            let closest: Vec<String> = hits.iter().take(5).map(|(i, _)| all[*i].title.clone()).collect();
            self.sigid_ask_ai(ui, &closest, hits.is_empty());
        });
        ui.add_space(6.0);
    }

    fn sigid_filters(&mut self, ui: &mut egui::Ui) {
        let rx = self.sigid_receiver();
        let s = &mut self.sigid;
        let f = &mut s.filter;
        let active: Vec<&str> = [
            ("frequency", f.freq.is_some()),
            ("bandwidth", f.bandwidth.is_some()),
            ("ACF", f.acf.is_some()),
            ("version", f.since.is_some()),
            ("modulation", !f.modulation.is_empty()),
            ("mode", !f.mode.is_empty()),
            ("location", !f.location.is_empty()),
            ("category", !f.category.is_empty()),
        ]
        .into_iter()
        .filter_map(|(k, on)| on.then_some(k))
        .collect();
        let title = if active.is_empty() { "Filters".to_string() } else { format!("Filters: {}", active.join(", ")) };
        let mut clear = false;
        egui::CollapsingHeader::new(title).id_salt("sigid-filters").show(ui, |ui| {
            let here = rx.map_or(10e6, |r| r.1);
            range_row(
                ui,
                "Frequency",
                "Signals listed at or around this frequency. The tolerance is at least half the signal's own bandwidth and 5 kHz.",
                &mut f.freq,
                (here, 0.0),
                1e6,
                " MHz",
            );
            let bw = rx.map_or(3e3, |r| r.2);
            range_row(
                ui,
                "Bandwidth",
                "Signals with a listed bandwidth in this range",
                &mut f.bandwidth,
                (bw, bw / 2.0),
                1e3,
                " kHz",
            );
            range_row(
                ui,
                "ACF",
                "Autocorrelation: the time after which the signal repeats itself (frame period), in ms",
                &mut f.acf,
                (100.0, 5.0),
                1.0,
                " ms",
            );
            ui.horizontal(|ui| {
                let mut on = f.since.is_some();
                ui.checkbox(&mut on, "Added since database version")
                    .on_hover_text("Only signals added in this version of the database or later");
                if on != f.since.is_some() {
                    f.since = on.then_some(s.versions.1);
                }
                if let Some(v) = &mut f.since {
                    ui.add(
                        egui::DragValue::new(v).range(s.versions.0..=s.versions.1.max(s.versions.0)),
                    );
                }
            });
            ui.checkbox(
                &mut f.lenient,
                "Include signals that list no bandwidth or ACF",
            )
            .on_hover_text("Most pages list no ACF; ranked below the ones that match");
            for (i, (name, picked)) in [
                ("Modulation", &mut f.modulation),
                ("Mode", &mut f.mode),
                ("Location", &mut f.location),
                ("Category", &mut f.category),
            ]
            .into_iter()
            .enumerate()
            {
                let title = if picked.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}: {}", picked.join(", "))
                };
                egui::CollapsingHeader::new(title)
                    .id_salt(name)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for c in &s.chips[i] {
                                let on = picked.contains(c);
                                if ui.selectable_label(on, c).clicked() {
                                    if on {
                                        picked.retain(|p| p != c);
                                    } else {
                                        picked.push(c.clone());
                                    }
                                }
                            }
                        });
                    });
            }
            clear = ui.small_button("Clear filters").clicked();
        });
        if clear {
            s.filter = Filter::default();
        }
    }

    fn sigid_results(&mut self, ui: &mut egui::Ui) {
        let hits = self.sigid_find(&self.sigid.filter.clone());
        ui.label(
            RichText::new(format!("{} matches, closest first", hits.len()))
                .small()
                .color(theme::TEXT_DIM),
        );
        let mut pick = None;
        let s = &self.sigid;
        let all = s.signals.as_deref().unwrap_or_default();
        for (i, why) in hits.iter().take(200) {
            let sig = &all[*i];
            let on = s.picked.as_ref() == Some(&sig.dir);
            let mine = if sig.mine { "★ " } else { "" };
            let r = ui.selectable_label(on, RichText::new(format!("{mine}{}", sig.title)).strong());
            ui.label(
                RichText::new(format!("{}  ·  {}", sig.frequency_text(), why.join("; ")))
                    .small()
                    .color(theme::TEXT_DIM),
            );
            if r.clicked() {
                pick = Some(sig.dir.clone());
            }
        }
        if let Some(p) = pick {
            let s = &mut self.sigid;
            (s.picked, s.draft, s.confirm_delete) = (Some(p), None, false);
        }
    }

    /// After "Analyse this frequency": ask the AI about the measured signal (only its numbers are sent).
    fn sigid_ask_ai(&mut self, ui: &mut egui::Ui, closest: &[String], none: bool) {
        use super::analysis::Ai;
        let Some((hz, m)) = self.sigid.measured_raw.clone() else { return };
        if let Some(Ai::Running(rx)) = &self.sigid.ai
            && let Ok(r) = rx.try_recv()
        {
            self.sigid.ai = Some(Ai::Done(r));
        }
        let mut close = false;
        match &self.sigid.ai {
            Some(Ai::Running(_)) => _ = ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Asking the AI… (only the numbers are sent)").small());
            }),
            Some(Ai::Done(Ok(a))) => _ = egui::Frame::group(ui.style()).show(ui, |ui| {
                if ui.small_button("🗙  Close").clicked() {
                    close = true;
                }
                super::analysis::show_answer(ui, a, false);
            }),
            done => {
                if let Some(Ai::Done(Err(e))) = done {
                    ui.colored_label(theme::BAD, format!("⚠  {e}"));
                }
                if !self.ai_ready() {
                    ui.label(RichText::new("Add an AI key in ☰ › Settings › AI analysis to ask the AI what this is.").small().color(theme::TEXT_DIM));
                } else {
                    let cfg = self.ai_config();
                    let label = if none { "✨  Nothing matches: ask the AI what this is" } else { "✨  Ask the AI what this is" };
                    if ui.button(label).on_hover_text(format!("Send {} the measurements (frequency, bandwidth, modulation guess, repetition) and the closest database names; never audio or IQ.", cfg.provider.label())).clicked() {
                        let mut q = m.clone();
                        q["source"] = "the user's own receiver, measured by RustSDR's 'Analyse this frequency' (receive only)".into();
                        q["signal_database_closest"] = closest.into();
                        q["question"] = if none {
                            "No entry in the Signal Identification Wiki database matches these measurements. What kind of transmitter or device is this most likely, and how could the user confirm it?"
                        } else {
                            "Which of the closest database entries (if any) fits these measurements best, or what else could it be, and how could the user confirm it?"
                        }
                        .into();
                        self.sigid.ai = Some(Ai::Running(crate::platform::ask_ai(ui.ctx(), cfg, hz, q)));
                    }
                }
            }
        }
        if close {
            self.sigid.ai = None;
        }
    }

    /// Describe a new signal of your own, at `hz` when a receiver is selected.
    fn sigid_new(&mut self, hz: Option<f64>) {
        let sig = Signal {
            pageid: unix_ms().to_string(),
            title: "New signal".into(),
            frequency: hz
                .map(|value| {
                    vec![Item {
                        value,
                        description: String::new(),
                    }]
                })
                .unwrap_or_default(),
            ..Default::default()
        };
        self.sigid.draft = Some(Draft::new(sig));
    }

    /// My signals: Import / Export, and the sound clip's length (New sits next to Analyse).
    fn sigid_mine_row(&mut self, ui: &mut egui::Ui) {
        let (mut import, mut export) = (false, false);
        ui.horizontal_wrapped(|ui| {
            ui.label("My signals:");
            import = ui.button("Import…").on_hover_text("Add signals from a .tar exported by RustSDR").clicked();
            export = ui.button("Export…").on_hover_text("Save your signals as a .tar to share or back up").clicked();
            ui.separator();
            ui.add(egui::DragValue::new(&mut self.sigid.clip_secs).range(10.0..=60.0).suffix(" s clip"))
                .on_hover_text("Length of the sound clip saved with a signal");
        });
        let Some(home) = self.sigid_home() else {
            return;
        };
        if import
            && let Some(p) = rfd::FileDialog::new()
                .add_filter("Signals", &["tar"])
                .pick_file()
        {
            match std::fs::File::open(&p)
                .map_err(|e| e.to_string())
                .and_then(|f| fetch::import_mine(f, &home))
            {
                Ok(n) => self.toast(format!("Imported {n} signals"), false),
                Err(e) => self.error(e),
            }
            self.sigid.signals = None;
        }
        if export
            && let Some(p) = rfd::FileDialog::new()
                .set_file_name("my-signals.tar")
                .save_file()
        {
            match fetch::export_mine(&home, &p) {
                Ok(()) => self.toast(format!("Saved {}", p.display()), false),
                Err(e) => self.error(e),
            }
        }
    }

    /// "Save to My signals" in What is this signal?: saves the selected receiver's signal with its
    /// recording and opens it in Signal ID to name and describe.
    pub(crate) fn sigid_classify(&mut self) {
        let (Some(home), Some(rx)) = (self.sigid_home(), self.sigid_receiver()) else {
            return self.error("Select the receiver on the signal first");
        };
        let transcribing = self.rig.stt.0.contains_key(&rx.0);
        self.sigid_save_this(&home, rx, !transcribing && self.sigid.clip.is_none());
        self.show_identify(true);
    }

    /// Saves the selected receiver as a new own signal with a waterfall picture, starts its sound
    /// clip and opens it for editing.
    fn sigid_save_this(
        &mut self,
        home: &Path,
        (id, hz, bw, mode): (u32, f64, f64, &str),
        clip: bool,
    ) {
        let item = |v| {
            vec![Item {
                value: v,
                description: String::new(),
            }]
        };
        // This receiver's latest measurement and recording, from either window.
        let this = self.analysis.as_ref().filter(|a| a.vfo == id);
        let measured = this.and_then(|a| a.measurements.clone());
        let iq = this.and_then(|a| a.iq.clone());
        let sig = Signal {
            pageid: unix_ms().to_string(),
            title: format!("Signal at {}", fmt_hz(hz)),
            frequency: item(hz),
            // The measured width when there is one, else the receiver's filter.
            bandwidth: item(measured.as_ref().and_then(|m| m["occupied_bw_hz"].as_f64()).filter(|b| *b > 0.0).unwrap_or(bw)),
            modulation: measured
                .as_ref()
                .and_then(|m| m["local_guess"].as_str())
                .map(|g| vec![Item { value: g.to_string(), description: "measured".into() }])
                .unwrap_or_default(),
            acf: measured
                .as_ref()
                .and_then(|m| m["acf_ms"][0].as_f64())
                .map(item)
                .unwrap_or_default(),
            mode: vec![Item {
                value: mode.to_string(),
                description: String::new(),
            }],
            short_description: self.sigid.measured_raw.as_ref().map(|(hz, m)| summary(*hz, m)).unwrap_or_default(),
            mine: true,
            ..Default::default()
        };
        let dir = match sdr_sigid::save_mine(home, &sig) {
            Ok(d) => d,
            Err(e) => return self.error(format!("Saving the signal: {e}")),
        };
        // The recording itself (.cf32: interleaved little-endian f32 I/Q) and what it was.
        if let Some((rate, b64)) = iq {
            use base64::Engine;
            let saved = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|e| e.to_string())
                .and_then(|b| std::fs::write(dir.join("media/capture.cf32"), b).map_err(|e| e.to_string()))
                .and_then(|()| {
                    let info = serde_json::json!({ "rate_hz": rate, "centre_hz": hz, "format": "cf32", "measurements": measured });
                    std::fs::write(dir.join("media/capture.json"), serde_json::to_vec_pretty(&info).unwrap_or_default()).map_err(|e| e.to_string())
                });
            if let Err(e) = saved {
                self.error(format!("Saving the recording: {e}"));
            }
        }
        // The receiver's passband and as much again on each side, newest row on top.
        let off = hz - self.rig.center_hz;
        let half = bw.max(5e3) * 1.5;
        let u = |f: f64| f / self.rig.rate + 0.5;
        if let Some((rgba, w, h)) = self.rig.waterfall.crop_rgba(u(off - half), u(off + half)) {
            let png = dir.join("media/1.png");
            if let Err(e) = image::save_buffer(&png, &rgba, w, h, image::ExtendedColorType::Rgba8) {
                self.error(format!("{}: {e}", png.display()));
            }
        }
        if clip {
            let buf = Arc::new(Mutex::new((0.0, Vec::new())));
            let b = buf.clone();
            self.rig.engine.set_tap(
                id,
                Some(Box::new(move |a| {
                    let mut b = b.lock().unwrap();
                    b.0 = a.rate;
                    if a.stereo {
                        b.1.extend(a.samples.chunks(2).map(|f| f.iter().sum::<f32>() / 2.0));
                    } else {
                        b.1.extend_from_slice(&a.samples);
                    }
                })),
            );
            self.sigid.clip = Some(Clip {
                channel: id,
                dir: dir.clone(),
                secs: self.sigid.clip_secs,
                buf,
            });
        }
        let s = &mut self.sigid;
        let mut sig = sig;
        sig.dir = dir.clone();
        (s.signals, s.picked, s.draft) = (None, Some(dir), Some(Draft::new(sig)));
    }

    /// Finishes the sound clip once it is long enough (or its receiver is gone).
    fn sigid_clip_poll(&mut self) {
        let Some(c) = &self.sigid.clip else { return };
        let gone = !self.rig.channels.iter().any(|ch| ch.id == c.channel);
        let (rate, len) = c.buf.lock().map_or((0.0, 0), |b| (b.0, b.1.len()));
        if !gone && (rate == 0.0 || (len as f64) < rate * c.secs) {
            self.ctx
                .request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        let c = self.sigid.clip.take().unwrap();
        if !gone {
            self.rig.engine.set_tap(c.channel, None);
        }
        let b = c.buf.lock().unwrap();
        if b.1.is_empty() {
            return;
        }
        match write_wav(&c.dir.join("media/1.wav"), b.0, &b.1) {
            Ok(()) => self.toast("Sound clip saved with the signal", false),
            Err(e) => self.error(e),
        }
        self.sigid.signals = None;
    }

    fn sigid_details(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.sigid;
        let Some(sig) = s
            .picked
            .as_ref()
            .and_then(|p| s.signals.as_ref()?.iter().find(|x| &x.dir == p))
        else {
            ui.label(
                RichText::new(
                    "Pick a signal on the left to see its description, waterfall and sound.",
                )
                .color(theme::TEXT_DIM),
            );
            return;
        };
        ui.heading(&sig.title);
        if sig.mine {
            ui.label(RichText::new("★ One of your signals").color(theme::ACCENT));
        }
        egui::Grid::new("sigid-facts")
            .num_columns(2)
            .spacing([12.0, 3.0])
            .show(ui, |ui| {
                let mut row = |k: &str, v: String| {
                    if !v.is_empty() {
                        ui.label(RichText::new(k).color(theme::TEXT_DIM));
                        ui.label(v);
                        ui.end_row();
                    }
                };
                row("Category", sig.category.join(", "));
                row("Frequency", sig.frequency_text());
                row(
                    "Bandwidth",
                    sdr_sigid::list(&sig.bandwidth, sdr_sigid::format_hz),
                );
                row("ACF", sdr_sigid::list(&sig.acf, |v| format!("{v} ms")));
                row("Modulation", words(&sig.modulation));
                row("Mode", words(&sig.mode));
                row("Location", words(&sig.location));
                row(
                    "Added in",
                    if sig.added_since > 0 {
                        format!("database v{}", sig.added_since)
                    } else {
                        String::new()
                    },
                );
            });
        let mut action = (false, false);
        let mut play = None;
        ui.horizontal_wrapped(|ui| {
            if let Some(a) = sig.audio() {
                let playing = s.player.as_ref().filter(|p| p.path == a).map(|p| p.started.elapsed().as_secs_f64() / p.secs.max(0.01));
                match playing {
                    Some(f) if f < 1.0 => {
                        if ui.button("■  Stop").on_hover_text("Stop the sound clip").clicked() {
                            s.player = None;
                        }
                        ui.add(egui::ProgressBar::new(f as f32).desired_width(160.0).text(format!("{:.0} / {:.0} s", f * s.player.as_ref().map_or(0.0, |p| p.secs), s.player.as_ref().map_or(0.0, |p| p.secs))));
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    _ => {
                        if ui.button("▶  Listen").on_hover_text("Play the sound clip (through the sound output chosen in 🎧)").clicked() {
                            play = Some(a);
                        }
                    }
                }
            }
            if let Some(u) = sig.wiki_url() {
                ui.hyperlink_to("Open on sigidwiki.com", u)
                    .on_hover_text("The full wiki page in your browser");
            }
            if sig.mine {
                action.0 = ui.button("✏  Edit").clicked();
                let label = if s.confirm_delete {
                    "Really delete?"
                } else {
                    "🗑  Delete"
                };
                action.1 = ui
                    .button(label)
                    .on_hover_text("Delete this signal and its picture and sound")
                    .clicked();
            }
        });
        if !sig.short_description.is_empty() {
            ui.label(RichText::new(&sig.short_description).italics());
        }
        // Waterfall picture, decoded once per signal.
        if s.picture.as_ref().is_none_or(|p| p.0 != sig.dir) {
            let tex = sig
                .waterfall()
                .and_then(|p| image::open(p).ok())
                .map(|img| {
                    let img = img.to_rgba8();
                    let size = [img.width() as usize, img.height() as usize];
                    let c = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    ui.ctx()
                        .load_texture("sigid-waterfall", c, egui::TextureOptions::LINEAR)
                });
            s.picture = Some((sig.dir.clone(), tex));
        }
        if let Some((_, Some(t))) = &s.picture {
            let w = ui.available_width().min(t.resolution_vec2().x.max(200.0));
            let size = egui::vec2(
                w,
                w * t.resolution_vec2().y / t.resolution_vec2().x.max(1.0),
            );
            ui.add(egui::Image::new((t.id(), size)));
        }
        // shortcut: the wiki's Markdown is shown as plain text (no Markdown crate in the app); render it when one is added.
        ui.label(&sig.description);
        let (dir, mine) = (sig.dir.clone(), sig.clone());
        if let Some(a) = play {
            self.sigid_play(a);
        }
        let s = &mut self.sigid;
        if action.0 {
            s.draft = Some(Draft::new(mine));
        }
        if action.1 {
            if s.confirm_delete {
                if let Err(e) = std::fs::remove_dir_all(&dir) {
                    self.error(format!("{}: {e}", dir.display()));
                }
                let s = &mut self.sigid;
                (s.signals, s.picked, s.confirm_delete) = (None, None, false);
            } else {
                s.confirm_delete = true;
            }
        }
    }

    /// Plays a sound clip through the chosen sound output, beside the radio's own sound.
    fn sigid_play(&mut self, path: PathBuf) {
        let rate = sdr_ch_radio::AUDIO_RATE;
        let (from, mono) = match load_clip(&path) {
            Ok(c) if !c.1.is_empty() => c,
            Ok(_) => return self.error(format!("{}: the clip is empty", path.display())),
            Err(e) => return self.error(e),
        };
        let stereo = to_stereo(from, &mono, rate);
        let secs = mono.len() as f64 / from;
        let out = if self.audio_enabled {
            // The ring holds the whole clip, so it is filled once and plays out by itself.
            match sdr_audio::start(rate as u32, secs as f32 + 0.5, self.audio_output.as_deref()) {
                Ok((out, mut p)) => {
                    stereo.iter().take(p.slots()).for_each(|&x| _ = p.push(x));
                    Some(out)
                }
                Err(e) => return self.error(format!("No sound output: {e}")),
            }
        } else {
            None
        };
        self.sigid.player = Some(Player { path, _out: out, started: std::time::Instant::now(), secs });
    }

    fn sigid_editor(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &mut self.sigid.draft else {
            return;
        };
        ui.heading("Your signal");
        let field = |ui: &mut egui::Ui, k: &str, v: &mut String, hint: &str| {
            ui.label(RichText::new(k).color(theme::TEXT_DIM));
            ui.add(
                egui::TextEdit::singleline(v)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            );
            ui.end_row();
        };
        egui::Grid::new("sigid-edit")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                field(ui, "Name", &mut d.sig.title, "");
                field(
                    ui,
                    "Frequencies, MHz",
                    &mut d.freqs_mhz,
                    "two = a range, e.g. 144.8 or 3, 30",
                );
                field(ui, "Bandwidths, kHz", &mut d.bws_khz, "e.g. 12.5");
                field(ui, "ACF, ms", &mut d.acf_ms, "e.g. 106.66");
                field(ui, "Modulation", &mut d.modulation, "e.g. FSK, PSK");
                field(ui, "Mode", &mut d.mode, "e.g. NFM, USB");
                field(ui, "Location", &mut d.location, "e.g. Europe");
                field(
                    ui,
                    "Category",
                    &mut d.category,
                    "e.g. Amateur Radio, Digital",
                );
                field(ui, "Summary", &mut d.sig.short_description, "one line");
            });
        ui.label(RichText::new("Description").color(theme::TEXT_DIM));
        ui.add(
            egui::TextEdit::multiline(&mut d.sig.description)
                .desired_rows(6)
                .desired_width(f32::INFINITY),
        );
        let (mut save, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            save = ui.button("Save").clicked();
            cancel = ui.button("Cancel").clicked();
        });
        let sig = d.signal();
        if cancel {
            self.sigid.draft = None;
        }
        if save {
            let Some(home) = self.sigid_home() else {
                return;
            };
            match sdr_sigid::save_mine(&home, &sig) {
                Ok(dir) => {
                    let s = &mut self.sigid;
                    (s.draft, s.signals, s.picked) = (None, None, Some(dir));
                }
                Err(e) => self.error(format!("Saving the signal: {e}")),
            }
        }
    }
}

#[cfg(test)]
mod player_tests {
    use super::*;

    #[test]
    fn a_saved_clip_plays_back() {
        let dir = std::env::temp_dir().join(format!("rustsdr-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("1.wav");
        let tone: Vec<f32> = (0..8000).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        write_wav(&wav, 8000.0, &tone).unwrap();
        let (rate, back) = load_clip(&wav).unwrap();
        assert_eq!((rate, back.len()), (8000.0, 8000));
        assert!((back[10] - tone[10]).abs() < 1e-3);
        // 1 s at 8 kHz becomes 1 s of stereo frames at 48 kHz.
        assert_eq!(to_stereo(rate, &back, 48_000.0).len(), 96_000);
        assert!(load_clip(&dir.join("missing.ogg")).is_err());
        _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_commas() {
        let v = |s| parse_nums(s, 1e6).iter().map(|i| i.value).collect::<Vec<_>>();
        assert_eq!(v("433,92"), [433.92e6]);
        assert_eq!(v("433,92; 868,3"), [433.92e6, 868.3e6]);
        assert_eq!(v("433.92, 868.3"), [433.92e6, 868.3e6]);
        assert_eq!(v("433.92,868.3"), [433.92e6, 868.3e6]);
    }
}

#[cfg(test)]
mod ai_tests {
    /// After "What is this?" with nothing matching, Signal ID offers the AI (tests have no key,
    /// so it says where to add one).
    #[test]
    fn no_match_offers_the_ai() {
        use crate::app::{App, Options};
        use egui_kittest::kittest::Queryable;
        let home = std::env::temp_dir().join(format!("rustsdr-sigid-ai-{}", std::process::id()));
        let db = home.join("sigid").join("1");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::write(db.join("signal.json"), r#"{"pageid":"1","title":"Far away","frequency":[{"value":1}]}"#).unwrap();
        std::fs::write(home.join("sigid").join("version"), "v1").unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440.0, 1000.0))
            .build_eframe(|cc| App::new(cc, Options { open: None, audio: false }));
        h.state_mut().set_sigid_home(home.clone());
        h.state_mut().sigid_measured(866.5e6, &serde_json::json!({"local_guess": "OOK"}));
        for _ in 0..20 {
            h.step();
        }
        assert!(h.query_by_label_contains("0 matches").is_some(), "the fixture should not match");
        assert!(h.query_by_label_contains("to ask the AI what this is").is_some(), "no AI offer");
        _ = std::fs::remove_dir_all(&home);
    }
}
