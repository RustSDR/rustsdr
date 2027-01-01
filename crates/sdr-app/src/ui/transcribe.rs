//! Speech-to-text (desktop only): the 💬 button on each receiver, the Transcript window and
//! Settings › Transcription. Whisper runs on this computer through the `sdr-stt` adapter; each
//! transcribed receiver gets a tap on its own audio in the engine.

use super::theme;
use crate::app::{App, Rig, fmt_hz, mode_info};
use eframe::egui::{self, RichText};
use sdr_stt::{Input, Transcriber, models, record};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Transcript lines kept in the window (the files on disk keep everything).
const MAX_LINES: usize = 2000;

const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Detect automatically"),
    ("en", "English"),
    ("da", "Danish"),
    ("de", "German"),
    ("nl", "Dutch"),
    ("fr", "French"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("sv", "Swedish"),
    ("no", "Norwegian"),
    ("fi", "Finnish"),
    ("pl", "Polish"),
    ("cs", "Czech"),
    ("uk", "Ukrainian"),
    ("ru", "Russian"),
    ("tr", "Turkish"),
    ("ja", "Japanese"),
    ("zh", "Chinese"),
];

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SttPrefs {
    pub model: String,
    pub language: String,
    pub threads: usize,
    pub record_audio: bool,
    /// `None` = [`record::default_dir`].
    pub recordings_dir: Option<PathBuf>,
    /// Delete day folders older than this many days; `None` keeps everything.
    pub keep_days: Option<u32>,
}

impl Default for SttPrefs {
    fn default() -> Self {
        Self {
            model: "base-q5_1".into(),
            language: "auto".into(),
            threads: std::thread::available_parallelism().map_or(4, |n| n.get().clamp(1, 8)),
            record_audio: false,
            recordings_dir: None,
            keep_days: None,
        }
    }
}

impl SttPrefs {
    fn dir(&self) -> Option<PathBuf> {
        self.recordings_dir.clone().or_else(record::default_dir)
    }
}

/// Receivers of one tab that are being transcribed, by channel id.
#[derive(Default)]
pub(crate) struct RigStt(pub(crate) HashMap<u32, Transcriber>);

impl RigStt {
    pub(crate) fn is_on(&self, id: u32) -> bool {
        self.0.contains_key(&id)
    }
}

impl Transcripts {
    /// Lines after `since` (Unix seconds), for assistants.
    pub(crate) fn since(&self, since: f64) -> Vec<serde_json::Value> {
        self.lines
            .iter()
            .filter(|l| l.unix > since)
            .map(|l| serde_json::json!({ "time": l.unix, "frequency_hz": l.freq_hz, "mode": l.mode, "language": l.language, "text": l.text }))
            .collect()
    }
}

struct Line {
    unix: f64,
    freq_hz: f64,
    mode: &'static str,
    text: String,
    language: String,
    file: Option<PathBuf>,
}

struct Download {
    model: &'static str,
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
}

#[derive(Default)]
pub(crate) struct Transcripts {
    pub(crate) show: bool,
    lines: Vec<Line>,
    query: String,
    /// Lines read from the saved days, and how many session lines existed then (those are in it).
    saved: Option<(Vec<record::Row>, usize)>,
    download: Option<Download>,
    pruned: bool,
    /// The lines the list shows and what they were picked from (line count and newest, saved days,
    /// query): filtered again only when one of those changes, not every frame.
    shown: Option<(ShownFrom, std::sync::Arc<[record::Row]>)>,
    /// The Speech settings tab is in front (else the transcript).
    settings_tab: bool,
}

type ShownFrom = (usize, u64, Option<(usize, usize)>, String);

/// The 💬 toggle in a receiver row. Returns true when clicked.
pub(crate) fn row_button(ui: &mut egui::Ui, on: bool) -> bool {
    let tip = if on {
        "Transcribing this receiver: what is said appears in the Transcript window. Click to stop."
    } else {
        "Transcribe: write down what is said on this receiver, live, with a speech model that runs on this computer (nothing is sent anywhere). Each transmission becomes one line. If no model is downloaded yet, this opens Settings › Transcription."
    };
    theme::named(
        ui.add(egui::Button::selectable(on, "💬").small())
            .on_hover_text(tip),
        "Transcribe",
    )
    .clicked()
}

/// Dropping a transcriber waits for a running Whisper pass; do that off the UI thread.
fn stop_in_background(t: Transcriber) {
    std::thread::spawn(move || drop(t));
}

impl App {
    /// Starts or stops transcribing receiver `id` of the tab in front.
    pub(crate) fn toggle_transcribe(&mut self, id: u32) {
        if let Some(t) = self.rig.stt.0.remove(&id) {
            self.rig.engine.set_tap(id, None);
            stop_in_background(t);
            return;
        }
        let model = crate::app::config_dir()
            .zip(models::find(&self.prefs.stt.model))
            .filter(|(cfg, m)| models::is_downloaded(cfg, m))
            .map(|(cfg, m)| models::path(&cfg, m.name));
        let Some(model_path) = model else {
            self.show_settings = true;
            self.settings_tab = crate::ui::settings::SettingsTab::Transcription;
            self.toast(
                "Download a speech model first (Settings › Transcription)",
                false,
            );
            return;
        };
        let ctx = self.ctx.clone();
        let p = &self.prefs.stt;
        let t = Transcriber::spawn(
            sdr_stt::Config {
                model_path,
                language: p.language.clone(),
                threads: p.threads,
            },
            move || ctx.request_repaint(),
        );
        let input = t.input();
        self.rig.engine.set_tap(
            id,
            Some(Box::new(move |a| {
                let end_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64());
                _ = input.send(Input::Audio {
                    samples: a.samples,
                    rate: a.rate,
                    stereo: a.stereo,
                    end_unix,
                });
            })),
        );
        self.rig.stt.0.insert(id, t);
        self.transcripts.show = true;
        if let (Some(days), Some(dir), false) = (p.keep_days, p.dir(), self.transcripts.pruned) {
            self.transcripts.pruned = true;
            _ = record::prune(&dir, days);
        }
    }

    /// Stops every transcriber and waits for them (before quitting: Whisper's GPU state must be freed).
    pub(crate) fn stop_transcription(&mut self) {
        for rig in std::iter::once(&mut self.rig).chain(self.rigs.iter_mut().flatten()) {
            rig.stt.0.clear();
        }
    }

    /// Every frame: collect transcripts from all tabs, finish downloads, draw the Transcript window.
    pub(crate) fn transcribe_frame(&mut self, ctx: &egui::Context) {
        let mut errors = Vec::new();
        let prefs = &self.prefs.stt;
        let lines = &mut self.transcripts.lines;
        let before = lines.len();
        for rig in std::iter::once(&mut self.rig).chain(self.rigs.iter_mut().flatten()) {
            poll_rig(rig, prefs, lines, &mut errors);
        }
        // New lines go past the watch list's "words said" rules.
        let said: Vec<serde_json::Value> = lines[before..].iter().map(|l| serde_json::json!({ "text": l.text, "khz": l.freq_hz / 1e3 })).collect();
        for p in said {
            self.decodewatch_check("transcript", &p);
        }
        let lines = &mut self.transcripts.lines;
        if lines.len() > MAX_LINES {
            lines.drain(..lines.len() - MAX_LINES);
        }
        let finished = self
            .transcripts
            .download
            .as_ref()
            .and_then(|d| Some((d.model, d.result.lock().unwrap().take()?)));
        if let Some((name, r)) = finished {
            self.transcripts.download = None;
            match r {
                Ok(()) => self.toast(format!("Speech model {name} downloaded"), false),
                Err(e) if e == "cancelled" => {}
                Err(e) => errors.push(e),
            }
        }
        for e in errors {
            self.error(e);
        }
        let mut open = self.transcripts.show;
        if open {
            self.managed_window(
                ctx,
                "transcript",
                "💬  Transcript",
                &mut open,
                [560.0, 420.0],
                |app, ui| app.transcript_body(ui),
            );
        }
        self.transcripts.show = open;
    }

    fn transcript_body(&mut self, ui: &mut egui::Ui) {
        let active: usize = std::iter::once(&self.rig)
            .chain(self.rigs.iter().flatten())
            .map(|r| r.stt.0.len())
            .sum();
        let status = if active > 0 {
            format!(
                "Transcribing {active} receiver{} with the {} model",
                if active == 1 { "" } else { "s" },
                self.prefs.stt.model
            )
        } else {
            "Not transcribing. Press 💬 next to a receiver under Listen › Receivers to start.".into()
        };
        theme::page(ui, "Transcript", "Speech from the receivers as text, one line per transmission.", "What was said on the receivers you transcribe, saved in the recordings folder. The speech model runs on this computer: nothing is sent anywhere.");
        ui.label(RichText::new(status).color(if active > 0 { theme::GOOD } else { theme::TEXT_DIM }));
        theme::tabs(
            ui,
            &mut self.transcripts.settings_tab,
            &[(false, "Transcript", "What was said, searchable, to copy or export"), (true, "Speech settings", "The speech model, the language and where transcripts are saved")],
        );
        if self.transcripts.settings_tab {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.transcription_settings(ui));
            return;
        }
        let dir = self.prefs.stt.dir();
        ui.horizontal(|ui| {
            let mut with_saved = self.transcripts.saved.is_some();
            if ui
                .add_enabled(dir.is_some(), egui::Checkbox::new(&mut with_saved, "Include saved days"))
                .on_hover_text("Also list every line saved in the recordings folder on earlier days (transcript.jsonl per day), not only this session's")
                .changed()
            {
                self.transcripts.saved = with_saved.then(|| (record::load_all(dir.as_deref().expect("enabled only with a folder")), self.transcripts.lines.len()));
            }
            theme::search_field(ui, &mut self.transcripts.query, "Search transcripts: words, MHz or mode", "Search transcripts");
        });
        let query = self.transcripts.query.trim().to_string();
        let t = &mut self.transcripts;
        let from: ShownFrom = (t.lines.len(), t.lines.last().map_or(0, |l| l.unix.to_bits()), t.saved.as_ref().map(|s| (s.0.len(), s.1)), query.clone());
        if t.shown.as_ref().is_none_or(|(f, _)| *f != from) {
            // This session's lines (those since the saved days were read, when they are included).
            let since = t.saved.as_ref().map_or(0, |s| s.1.min(t.lines.len()));
            let live: Vec<record::Row> = t.lines[since..]
                .iter()
                .map(|l| record::Row::new(l.unix, l.freq_hz, l.mode, &l.language, &l.text, l.file.as_ref().and_then(|f| f.file_name()).map(|f| f.to_string_lossy().into_owned())))
                .collect();
            let rows: std::sync::Arc<[record::Row]> = t.saved.iter().flat_map(|s| s.0.iter()).chain(&live).filter(|r| r.matches(&query)).cloned().collect();
            t.shown = Some((from, rows));
        }
        let shown = t.shown.as_ref().map(|(_, r)| r.clone()).unwrap_or_else(|| std::sync::Arc::from([]));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!shown.is_empty(), egui::Button::new("📋  Copy"))
                .on_hover_text("Copy the lines shown (time, frequency, mode, text) to the clipboard")
                .on_disabled_hover_text("No lines to copy")
                .clicked()
            {
                ui.ctx().copy_text(record::to_text(&shown));
            }
            if ui
                .add_enabled(!shown.is_empty(), egui::Button::new("💾  Export…"))
                .on_hover_text("Save the lines shown as a text file (.txt) or a spreadsheet (.csv: time, frequency, mode, language, text, audio file)")
                .on_disabled_hover_text("No lines to export")
                .clicked()
                && let Some(path) = rfd::FileDialog::new().set_file_name("transcript.csv").add_filter("Spreadsheet (CSV)", &["csv"]).add_filter("Text", &["txt"]).save_file()
            {
                let csv = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv"));
                let body = if csv { record::to_csv(&shown) } else { record::to_text(&shown) };
                match std::fs::write(&path, body) {
                    Ok(()) => self.toast(format!("Exported {} line(s) to {}", shown.len(), path.display()), false),
                    Err(e) => self.toast(format!("Could not export to {}: {e}", path.display()), true),
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(!self.transcripts.lines.is_empty(), egui::Button::new("🗑  Clear"))
                .on_hover_text("Empty this session's list. Files already saved in the recordings folder stay.")
                .on_disabled_hover_text("The list is already empty")
                .clicked()
            {
                self.transcripts.lines.clear();
                if let Some(s) = &mut self.transcripts.saved {
                    s.1 = 0;
                }
            }
            if ui
                .add_enabled(dir.is_some(), egui::Button::new("📂  Open recordings folder"))
                .on_hover_text(format!(
                    "Show the folder with the transcript log (transcript.jsonl per day) and, when recording audio, a WAV and .srt per transmission: {}",
                    dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default()
                ))
                .on_disabled_hover_text("No home folder found; choose a folder in Settings › Transcription")
                .clicked()
                && let Some(d) = &dir
            {
                crate::ui::channel_lists::reveal(d);
            }
            });
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if shown.is_empty() {
                    let empty = if query.is_empty() {
                        "Nothing yet: each transmission on a transcribed receiver appears here as a line.".to_string()
                    } else {
                        format!("No line matches \u{201c}{query}\u{201d}.")
                    };
                    ui.label(RichText::new(empty).color(theme::TEXT_FAINT));
                }
                let full_date = self.transcripts.saved.is_some();
                for r in shown.iter() {
                    ui.horizontal_wrapped(|ui| {
                        let time = if full_date { &r.time[..] } else { r.time.get(11..).unwrap_or(&r.time) };
                        ui.label(RichText::new(time).monospace().color(theme::TEXT_DIM));
                        ui.label(RichText::new(fmt_hz(r.freq_hz)).monospace());
                        ui.label(RichText::new(&r.mode).small().color(theme::TEXT_DIM));
                        let file = r.file.as_deref().unwrap_or("not recorded");
                        ui.label(&r.text).on_hover_text(format!("Language: {}\nAudio: {file}", r.language));
                    });
                }
            });
    }

    /// Tests point the transcript folder at a temp folder.
    pub fn set_transcripts_dir(&mut self, dir: PathBuf) {
        self.prefs.stt.recordings_dir = Some(dir);
    }

    pub(crate) fn transcription_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Press 💬 next to a receiver to write down what is said. The Whisper speech model runs on this computer: nothing is sent over the internet.").color(theme::TEXT_DIM));
        let cfg = crate::app::config_dir();
        if theme::fold(ui, "Speech model", "Bigger models understand weak and accented speech better but need more memory and a faster computer. On Apple Silicon or with a GPU, large-v3-turbo works live.") {
        ui.label(RichText::new("Start with base: download it once, then press 💬.").small().color(theme::TEXT_DIM));
        let mut start = None;
        egui::ScrollArea::vertical().max_height(170.0).id_salt("models").show(ui, |ui| {
            egui::Grid::new("models").num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                for m in models::MODELS {
                    let have = cfg.as_ref().is_some_and(|c| models::is_downloaded(c, m));
                    ui.radio_value(&mut self.prefs.stt.model, m.name.to_string(), m.name)
                        .on_hover_text(format!("{} Takes effect the next time you press 💬.", m.blurb));
                    ui.label(RichText::new(format!("{} MB", m.bytes / 1_000_000)).monospace().color(theme::TEXT_DIM));
                    match &self.transcripts.download {
                        Some(d) if d.model == m.name => {
                            ui.horizontal(|ui| {
                                let f = d.done.load(Ordering::Relaxed) as f32 / m.bytes as f32;
                                ui.add(egui::ProgressBar::new(f).desired_width(110.0).show_percentage())
                                    .on_hover_text("Downloading from huggingface.co. You can keep using the radio meanwhile.");
                                if ui.small_button("✖").on_hover_text("Stop the download. Starting it again continues where it stopped.").clicked() {
                                    d.cancel.store(true, Ordering::Relaxed);
                                }
                            });
                        }
                        _ if have => {
                            ui.label(RichText::new("✔ Downloaded").color(theme::GOOD))
                                .on_hover_text("This model is on this computer and ready to use");
                        }
                        busy => {
                            if ui
                                .add_enabled(busy.is_none() && cfg.is_some(), egui::Button::new("⬇  Download").small())
                                .on_hover_text(format!("Download {} ({} MB) from huggingface.co/ggerganov/whisper.cpp into the settings folder. Needed once.", m.name, m.bytes / 1_000_000))
                                .on_disabled_hover_text("Another model is downloading; one at a time")
                                .clicked()
                            {
                                start = Some(m);
                            }
                        }
                    }
                    ui.end_row();
                }
            });
        });
        if let (Some(m), Some(cfg)) = (start, cfg) {
            self.start_download(m, cfg);
        }
        }

        if theme::fold(ui, "Language", "") {
        let label = |code: &str| {
            LANGUAGES
                .iter()
                .find(|l| l.0 == code)
                .map_or(code.to_string(), |l| l.1.to_string())
        };
        egui::ComboBox::from_id_salt("stt-lang")
            .selected_text(label(&self.prefs.stt.language))
            .show_ui(ui, |ui| {
                for (code, name) in LANGUAGES {
                    ui.selectable_value(&mut self.prefs.stt.language, code.to_string(), *name);
                }
            })
            .response
            .on_hover_text("What language is spoken. Automatic detection works well for clear speech; pick the language if short or noisy transmissions come out in the wrong language. The .en models only understand English.")
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Transcription language"));
        }

        if theme::fold(ui, "Recordings", "") {
        let dir = self.prefs.stt.dir();
        ui.horizontal(|ui| {
            ui.label(RichText::new(dir.as_ref().map_or("(no folder)".into(), |d| d.display().to_string())).monospace().small())
                .on_hover_text("The transcript log (transcript.jsonl) and, when recording audio, a WAV and .srt per transmission go here, in one folder per day");
            if ui.small_button("Choose…").on_hover_text("Pick another folder for recordings and transcripts").clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.prefs.stt.recordings_dir = Some(d);
            }
            if self.prefs.stt.recordings_dir.is_some()
                && ui.small_button("Default").on_hover_text("Go back to the standard folder (Music/RustSDR on macOS, RustSDR in your home folder elsewhere)").clicked()
            {
                self.prefs.stt.recordings_dir = None;
            }
        });
        ui.checkbox(&mut self.prefs.stt.record_audio, "Record audio with the transcript")
            .on_hover_text("Also save each transmission as a WAV file with a matching .srt subtitle file. Off: only the text is saved.");
        }
        theme::more(ui, "transcription settings: speed and old recordings", |ui| {
        let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
        ui.horizontal(|ui| {
            ui.label("CPU threads");
            ui.add(egui::DragValue::new(&mut self.prefs.stt.threads).range(1..=cpus))
                .on_hover_text("How many processor cores Whisper may use. More is faster, but leave some for the radio if the sound stutters. With a GPU (Apple Silicon) this matters less.");
        });
        ui.horizontal(|ui| {
            let mut keep = self.prefs.stt.keep_days.is_some();
            if ui.checkbox(&mut keep, "Delete recordings older than")
                .on_hover_text("Saves disk space: day folders older than this are deleted when you start transcribing. Only the dated folders RustSDR made are touched.")
                .changed()
            {
                self.prefs.stt.keep_days = keep.then_some(30);
            }
            let mut days = self.prefs.stt.keep_days.unwrap_or(30);
            if ui.add_enabled(keep, egui::DragValue::new(&mut days).range(1..=3650).suffix(" days"))
                .on_hover_text("How many days of recordings to keep")
                .on_disabled_hover_text("Turn on deleting old recordings first; until then everything is kept")
                .changed()
            {
                self.prefs.stt.keep_days = Some(days);
            }
        });
        });
    }

    fn start_download(&mut self, m: &'static models::Model, cfg: PathBuf) {
        let d = Download {
            model: m.name,
            done: Default::default(),
            cancel: Default::default(),
            result: Default::default(),
        };
        let (done, cancel, result, ctx) = (
            d.done.clone(),
            d.cancel.clone(),
            d.result.clone(),
            self.ctx.clone(),
        );
        std::thread::spawn(move || {
            let r = models::download(
                &cfg,
                m,
                |n, _| {
                    // Repaint once per megabyte, not per network packet.
                    if done.swap(n, Ordering::Relaxed) >> 20 != n >> 20 {
                        ctx.request_repaint();
                    }
                },
                || cancel.load(Ordering::Relaxed),
            );
            *result.lock().unwrap() = Some(r.map(|_| ()));
            ctx.request_repaint();
        });
        self.transcripts.download = Some(d);
    }
}

/// Turns finished transcriptions of one tab into lines and files; drops transcribers whose
/// receiver is gone or that failed (e.g. the model could not be loaded).
fn poll_rig(rig: &mut Rig, prefs: &SttPrefs, lines: &mut Vec<Line>, errors: &mut Vec<String>) {
    let mut dead = Vec::new();
    let dir = prefs.dir();
    for (&id, t) in &rig.stt.0 {
        let Some(c) = rig.channels.iter().find(|c| c.id == id) else {
            dead.push(id);
            continue;
        };
        for r in t.poll() {
            match r {
                Ok(seg) => {
                    let freq_hz = rig.center_hz + c.offset_hz;
                    let mode = mode_info(c.settings.mode).0;
                    // shortcut: writes the WAV on the UI thread (a few MB at most); move to a thread if it stutters.
                    let file = dir.as_ref().and_then(|d| {
                        record::save(d, &seg, freq_hz, mode, prefs.record_audio)
                            .map_err(|e| {
                                errors.push(format!(
                                    "Could not save the transcript in {}: {e}",
                                    d.display()
                                ))
                            })
                            .ok()
                            .flatten()
                    });
                    lines.push(Line {
                        unix: seg.start_unix,
                        freq_hz,
                        mode,
                        text: seg.text,
                        language: seg.language,
                        file,
                    });
                }
                Err(e) => {
                    errors.push(e);
                    dead.push(id);
                }
            }
        }
    }
    for id in dead {
        if let Some(t) = rig.stt.0.remove(&id) {
            rig.engine.set_tap(id, None);
            stop_in_background(t);
        }
    }
}
