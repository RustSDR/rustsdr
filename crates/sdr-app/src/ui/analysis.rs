//! "What is this signal?": capture the selected VFO with the analyser channel, show the
//! measurements, and (optionally) ask an AI model to explain them.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText, Stroke, Vec2};
use sdr_core::Command;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;

/// Signal ID matches: (title, frequencies and why, folder).
#[cfg(target_arch = "wasm32")]
type DbMatches = Vec<(String, String, std::path::PathBuf)>;

/// How long "What is this signal?" waits for a signal to come on.
const WAIT_MS: f64 = 120_000.0;

pub(crate) enum Ai {
    Off(String),
    Running(Receiver<Result<sdr_ai::Analysis, String>>),
    Done(Result<sdr_ai::Analysis, String>),
}

pub(crate) struct AnalysisView {
    pub(crate) freq_hz: f64,
    pub(crate) vfo: u32,
    channel: Option<u32>,
    pub(crate) measurements: Option<Value>,
    ai: Ai,
    /// Measured for the Signal ID window ("What is this?"), not for this window.
    for_sigid: bool,
    /// Keep re-measuring so the numbers track the signal live (AI explanation paused while on).
    auto: bool,
    /// The captured IQ: (sample rate, base64 of interleaved f32), kept if the user saves the signal.
    pub(crate) iq: Option<(f64, String)>,
    /// Nothing came on while waiting.
    timed_out: bool,
    /// The signal came on: the capture is running.
    started: bool,
}

/// The AES-256 key for secrets.json, from a password built into RustSDR.
// shortcut: the password ships with the (open) source, so this stops casual reading and
// accidental sharing of the file, not someone who has both; the OS keychain would stop that.
fn secrets_cipher() -> aes_gcm::Aes256Gcm {
    use aes_gcm::KeyInit;
    use sha2::Digest;
    let key = sha2::Sha256::digest(b"RustSDR secrets v1: keys stay on this computer");
    aes_gcm::Aes256Gcm::new(&key)
}

/// Encrypts the keys: {"v":1,"nonce":…,"data":…} (AES-256-GCM, base64).
fn seal(keys: &BTreeMap<String, String>) -> Option<String> {
    use aes_gcm::aead::Aead;
    use base64::Engine;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).ok()?;
    let plain = serde_json::to_vec(keys).ok()?;
    let data = secrets_cipher().encrypt((&nonce).into(), plain.as_slice()).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD;
    serde_json::to_string_pretty(&serde_json::json!({"v": 1, "nonce": b64.encode(nonce), "data": b64.encode(data)})).ok()
}

/// The keys from secrets.json: encrypted, or the older plain map. None if it can't be read.
fn open_sealed(text: &str) -> Option<(BTreeMap<String, String>, bool)> {
    use aes_gcm::aead::Aead;
    use base64::Engine;
    let v: Value = serde_json::from_str(text).ok()?;
    if v["v"] != 1 {
        return Some((serde_json::from_value(v).ok()?, true));
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let nonce: [u8; 12] = b64.decode(v["nonce"].as_str()?).ok()?.try_into().ok()?;
    let data = b64.decode(v["data"].as_str()?).ok()?;
    let plain = secrets_cipher().decrypt((&nonce).into(), data.as_slice()).ok()?;
    Some((serde_json::from_slice(&plain).ok()?, false))
}

/// API keys, pairing codes and tokens: secrets.json next to settings.json (in the browser, its
/// local storage), AES-encrypted and readable by this user alone. An older plain file is
/// encrypted on first load.
pub(crate) fn load_keys() -> BTreeMap<String, String> {
    let store = crate::platform::Store::user();
    let Some(text) = store.read("secrets.json") else {
        return BTreeMap::new();
    };
    match open_sealed(&text) {
        Some((keys, plain)) => {
            if plain {
                let _ = save_keys(&keys);
            }
            keys
        }
        None => {
            // Keep the unreadable file rather than overwrite it on the next save.
            _ = store.rename("secrets.json", "secrets.unreadable.json");
            BTreeMap::new()
        }
    }
}

/// Writes secrets.json. Only the App calls this, through [`App::save_secrets`].
fn save_keys(keys: &BTreeMap<String, String>) -> Result<(), String> {
    let sealed = seal(keys).ok_or("could not encrypt the keys")?;
    crate::platform::Store::user().write("secrets.json", &sealed, true)
}

impl App {
    /// Saves the secrets, except in tests and other runs that never loaded them (`audio` off):
    /// writing there would replace the user's real file with the test's keys.
    pub(crate) fn save_secrets(&self) -> Result<(), String> {
        if !self.audio_enabled {
            return Ok(());
        }
        save_keys(&self.ai_keys)
    }
}

/// The one primary action of a screen: the accent button.
pub(crate) fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong()).fill(theme::ACCENT.linear_multiply(0.5))
}

/// A one-line "data or speech?" hint from the close-up spectrum, for an SSB signal.
fn datasig_hint(v: sdr_dsp::datasig::Verdict) -> String {
    use sdr_dsp::datasig::Verdict;
    match v {
        Verdict::Speech => "Shape: speech or unknown".into(),
        Verdict::Data => "Shape: data — a flat-topped block".into(),
        Verdict::Fsk => "Shape: data — one tone at a time (FSK/MFSK)".into(),
        Verdict::Multicarrier { spacing_hz: Some(s) } => format!("Shape: data — multicarrier, tones ~{} apart", fmt_hz(s as f64)),
        Verdict::Multicarrier { spacing_hz: None } => "Shape: data — multicarrier (several tones)".into(),
        Verdict::Picture => "Shape: a picture — SSTV or fax".into(),
    }
}

/// The AI model's answer: modulation, how sure, the explanation, candidates and next steps. With
/// `actionable`, a button to switch to the suggested decoder; returns it when clicked.
pub(crate) fn show_answer(ui: &mut egui::Ui, r: &sdr_ai::Analysis, actionable: bool) -> Option<(String, Option<f64>)> {
    let mut apply = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new(&r.modulation).strong().size(16.0));
        if !r.encoding.is_empty() {
            ui.label(
                RichText::new(format!("· {}", r.encoding))
                    .color(theme::TEXT_DIM),
            );
        }
        let (rect, bar) =
            ui.allocate_exact_size(Vec2::new(80.0, 8.0), egui::Sense::hover());
        bar.on_hover_text("How sure the AI model says it is. Treat it as a hint, not proof.");
        ui.painter().rect_filled(rect, 0.0, theme::RAISED);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                rect.min,
                Vec2::new(80.0 * r.confidence as f32, 8.0),
            ),
            0.0,
            theme::GOOD,
        );
        ui.label(
            RichText::new(format!("{:.0} % sure", r.confidence * 100.0))
                .small()
                .color(theme::TEXT_DIM),
        );
    });
    ui.add(egui::Label::new(&r.explanation).wrap());
    if let Some(d) = &r.decoding {
        ui.add_space(4.0);
        let bits = d.frame_bits.map(|n| format!(" · {n:.0}-bit frame")).unwrap_or_default();
        ui.label(RichText::new(format!("What the bits say{bits}")).color(theme::TEXT_DIM))
            .on_hover_text("The AI model's reading of the bits RustSDR sliced from the pulses. A best guess: check it against the device's display.");
        ui.label(RichText::new(&d.summary).strong());
        if !d.fields.is_empty() {
            egui::Grid::new(ui.next_auto_id()).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                for h in ["Field", "Bits", "Raw", "Value"] {
                    ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
                }
                ui.end_row();
                for f in &d.fields {
                    ui.label(&f.name);
                    ui.label(RichText::new(&f.bits).monospace());
                    ui.label(RichText::new(&f.raw).monospace());
                    ui.label(&f.value);
                    ui.end_row();
                }
            });
        }
        if !d.checks.is_empty() {
            ui.add(egui::Label::new(RichText::new(format!("Checked: {}", d.checks)).small().color(theme::TEXT_DIM)).wrap());
        }
    }
    if !r.likely_protocols.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new("Could be").color(theme::TEXT_DIM));
        for p in &r.likely_protocols {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&p.name).strong());
                ui.label(RichText::new(&p.why).color(theme::TEXT_DIM));
            });
        }
    }
    if !r.next_steps.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new("To be sure").color(theme::TEXT_DIM));
        for s in &r.next_steps {
            ui.label(format!("•  {s}"));
        }
    }
    if actionable && r.suggested_decoder != "none" {
        ui.add_space(8.0);
        let label = format!(
            "Use {}{}",
            r.suggested_decoder.to_uppercase(),
            r.suggested_bandwidth_hz
                .map(|b| format!(" · {}", fmt_hz(b)))
                .unwrap_or_default()
        );
        if ui
            .add(
                egui::Button::new(RichText::new(label).strong())
                    .fill(theme::ACCENT.linear_multiply(0.5)),
            )
            .on_hover_text("Switch the analysed receiver to this mode and filter width, or start this decoder")
            .clicked()
        {
            apply = Some((r.suggested_decoder.clone(), r.suggested_bandwidth_hz));
        }
    }
    apply
}

fn key_name(p: sdr_ai::Provider) -> &'static str {
    match p {
        sdr_ai::Provider::Claude => "claude",
        sdr_ai::Provider::OpenAi => "openai",
        sdr_ai::Provider::Ollama => "ollama",
    }
}

impl App {
    pub(crate) fn ai_config(&self) -> sdr_ai::Config {
        let mut c = self.prefs.ai.clone();
        c.api_key = self
            .ai_keys
            .get(key_name(c.provider))
            .cloned()
            .unwrap_or_default();
        c
    }

    pub(crate) fn ai_ready(&self) -> bool {
        let c = self.ai_config();
        !c.model().is_empty()
            && (c.provider == sdr_ai::Provider::Ollama || c.key().is_some())
    }

    /// Starts capturing the selected VFO for analysis.
    pub(crate) fn start_analysis(&mut self) {
        self.start_capture(false);
    }

    /// Captures the selected VFO: 1.5 s for this window, 3 s (enough for frame periods) for Signal ID.
    pub(crate) fn start_capture(&mut self, for_sigid: bool) {
        let Some(c) = self.selected_channel() else {
            return;
        };
        let (vfo, offset, bw) = (c.id, c.offset_hz, c.settings.bandwidth_hz);
        if let Some(id) = self.analysis.as_ref().and_then(|a| a.channel) {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
        self.rig.engine.send(Command::AddChannel {
            plugin: "analyser".into(),
            offset_hz: offset,
            // Waits up to 2 minutes for the signal to come on, so a burst is caught from its start.
            settings: json!({
                "bandwidth_hz": bw.max(5_000.0),
                "capture_ms": if for_sigid { 3000.0 } else { 1500.0 },
                "wait_ms": WAIT_MS,
                "keep_iq": true,
            }),
        });
        if !self.rig.running {
            self.rig.engine.send(Command::SetRunning(true));
        }
        // Carry auto-repeat across captures of the same signal.
        let auto = !for_sigid && self.analysis.as_ref().is_some_and(|a| a.auto && a.vfo == vfo);
        self.analysis = Some(AnalysisView {
            freq_hz: self.rig.center_hz + offset,
            vfo,
            channel: None,
            measurements: None,
            ai: Ai::Off(String::new()),
            for_sigid,
            auto,
            iq: None,
            timed_out: false,
            started: false,
        });
        if !for_sigid {
            self.show_identify(false);
        }
    }

    pub(crate) fn on_analyser_added(&mut self, id: u32) {
        match &mut self.analysis {
            Some(a) if a.channel.is_none() && a.measurements.is_none() => a.channel = Some(id),
            // Stale capture (window closed meanwhile).
            _ => self.rig.engine.send(Command::RemoveChannel { id }),
        }
    }

    pub(crate) fn on_analysis(&mut self, source: u32, m: Value) {
        self.rig.engine.send(Command::RemoveChannel { id: source });
        let Some(a) = self.analysis.as_mut().filter(|a| a.channel == Some(source)) else {
            return;
        };
        a.channel = None;
        self.analysis_ready(m);
    }

    /// Shows measurements made elsewhere (a box marked in the waterfall) with their IQ.
    pub(crate) fn show_measured(&mut self, freq_hz: f64, m: Value, iq: Option<(f64, String)>) {
        if let Some(id) = self.analysis.take().and_then(|a| a.channel) {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
        self.analysis = Some(AnalysisView {
            freq_hz,
            vfo: self.rig.selected.unwrap_or(0),
            channel: None,
            measurements: None,
            ai: Ai::Off(String::new()),
            for_sigid: false,
            auto: false,
            iq,
            timed_out: false,
            started: false,
        });
        self.show_identify(false);
        self.analysis_ready(m);
    }

    /// The current analysis's measurements arrived: show them and ask the AI.
    fn analysis_ready(&mut self, m: Value) {
        let ready = self.ai_ready();
        let cfg = self.ai_config();
        let Some(a) = self.analysis.as_mut() else {
            return;
        };
        if a.for_sigid {
            let hz = a.freq_hz;
            a.measurements = Some(m.clone());
            #[cfg(not(target_arch = "wasm32"))]
            self.sigid_measured(hz, &m);
            #[cfg(target_arch = "wasm32")]
            let _ = hz;
            return;
        }
        a.measurements = Some(m.clone());
        let auto = a.auto;
        a.ai = if auto {
            Ai::Off("Auto-repeat on; turn it off for an AI explanation.".into())
        } else if ready {
            Ai::Running(crate::platform::ask_ai(&self.ctx, cfg, a.freq_hz, m))
        } else {
            Ai::Off(format!(
                "Add a {} key in ☰ › Settings › AI analysis to get an explanation.",
                cfg.provider.label()
            ))
        };
        // Keep measuring the same signal while auto-repeat is on.
        if auto {
            self.start_capture(false);
        }
    }

    /// The capture's IQ arrives just before its measurements.
    pub(crate) fn on_analysis_iq(&mut self, source: u32, p: Value) {
        if let Some(a) = self.analysis.as_mut().filter(|a| a.channel == Some(source))
            && let (Some(rate), Some(b64)) = (p["rate_hz"].as_f64(), p["cf32"].as_str())
        {
            a.iq = Some((rate, b64.to_string()));
        }
    }

    /// The signal came on and the capture began.
    pub(crate) fn on_analysis_started(&mut self, source: u32) {
        if let Some(a) = self.analysis.as_mut().filter(|a| a.channel == Some(source)) {
            a.started = true;
        }
    }

    /// For the signal database: (capture running, nothing came on) of its last capture.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn sigid_capture_state(&self) -> (bool, bool) {
        self.analysis.as_ref().filter(|a| a.for_sigid).map_or((false, false), |a| (a.started, a.timed_out))
    }

    /// Stops a capture that is still waiting or listening.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn stop_capture(&mut self) {
        if let Some(id) = self.analysis.take().and_then(|a| a.channel) {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
        self.sigid.measuring = false;
    }

    /// Nothing came on in the waiting time.
    pub(crate) fn on_analysis_timeout(&mut self, source: u32) {
        self.rig.engine.send(Command::RemoveChannel { id: source });
        if let Some(a) = self.analysis.as_mut().filter(|a| a.channel == Some(source)) {
            (a.channel, a.timed_out, a.auto) = (None, true, false);
            #[cfg(not(target_arch = "wasm32"))]
            if a.for_sigid {
                self.sigid.measuring = false;
            }
        }
    }

    /// Brings the Identify tab forward on the measured signal, or on the signal database.
    pub(crate) fn show_identify(&mut self, db: bool) {
        self.identify_db = db;
        self.workbench.in_identify = false;
        #[cfg(not(target_arch = "wasm32"))]
        if db {
            self.sigid.show = true;
        }
        self.show_analysis |= !db;
        self.tabs.active = Some("identify");
    }

    /// The Identify tab: "This signal" (a capture's measurements, its likely matches and the AI)
    /// and, on the desktop, the signal database to browse, filter and add your own signals to.
    pub(crate) fn identify_window(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        let db_open = self.sigid.show;
        #[cfg(target_arch = "wasm32")]
        let db_open = false;
        if !self.show_analysis && !db_open {
            return;
        }
        if let Some(Ai::Running(rx)) = self.analysis.as_ref().map(|a| &a.ai)
            && let Ok(r) = rx.try_recv()
        {
            self.analysis.as_mut().unwrap().ai = Ai::Done(r);
        }
        let mut open = true;
        self.managed_window(ctx, "identify", "🔬  Identify", &mut open, [1000.0, 680.0], |app, ui| {
            theme::page(ui, "Identify", "What is this signal? Measure it, then compare it with the signal database.", "");
            // This signal, the database and (Advanced) the Workbench: one at a time.
            let mut tab = if app.workbench.in_identify && theme::advanced() { 2 } else if app.identify_db && cfg!(not(target_arch = "wasm32")) { 1 } else { 0 };
            let mut items = vec![(0u8, "This signal", "Measure the selected receiver's signal: what it most likely is, then its details")];
            #[cfg(not(target_arch = "wasm32"))]
            items.push((1, "Signal database", "Search and filter the Signal Identification Wiki and your own signals"));
            if theme::advanced() {
                items.push((2, "🔧 Workbench", "Find and analyse every emission in a recording, or line up a device's messages bit by bit"));
            }
            if items.len() > 1 && theme::tabs(ui, &mut tab, &items) {
                match tab {
                    2 => app.workbench.in_identify = true,
                    t => app.show_identify(t == 1),
                }
            }
            match tab {
                #[cfg(not(target_arch = "wasm32"))]
                1 => app.sigid_body(ui),
                2 => app.workbench_body(ui, false),
                _ => app.analysis_body(ui),
            }
        });
        if !open {
            self.show_analysis = false;
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.sigid.show = false;
            }
            if let Some(id) = self.analysis.take().and_then(|a| a.channel) {
                self.rig.engine.send(Command::RemoveChannel { id });
            }
        }
    }

    fn analysis_body(&mut self, ui: &mut egui::Ui) {
        // Signal ID database matches for the measurement, looked up automatically:
        // None = no measurement yet (or the web build), Some(None) = no database.
        #[cfg(not(target_arch = "wasm32"))]
        let (db, downloading) = {
            let m = self.analysis.as_ref().and_then(|a| a.measurements.clone().map(|m| (a.freq_hz, m)));
            (m.map(|(hz, m)| self.sigid_matches(hz, &m, 5)), self.sigid_downloading())
        };
        #[cfg(target_arch = "wasm32")]
        let (db, downloading): (Option<Option<DbMatches>>, bool) = (None, false);
        let mut download = false;
        let Some(a) = &self.analysis else {
            if ui.add(theme::primary("🔬  Measure the selected receiver", false)).on_hover_text("Measures its width, shape, timing and modulation, and says what it most likely is").clicked() {
                self.start_analysis();
            }
            ui.label(RichText::new("Nothing measured yet. Click the signal in the waterfall to put a receiver on it, then measure it.").color(theme::TEXT_DIM));
            return;
        };
        let mut apply = None;
        let mut again = false;
        let mut stop = false;
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut classify = false;
        let mut set_auto = None;
        let mut lookup = None;
        let mut inspect = false;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // The main action first, then the answer.
                ui.horizontal(|ui| {
                    if a.measurements.is_some() && ui.add(theme::primary("↻  Measure again", false)).on_hover_text("Measure the signal again, e.g. after retuning or once it transmits again").clicked() {
                        again = true;
                    }
                    ui.label(RichText::new(fmt_hz(a.freq_hz)).monospace().size(18.0).strong());
                });
                let Some(m) = &a.measurements else {
                    if a.timed_out {
                        ui.label(RichText::new("Nothing came on in 2 minutes.").strong());
                        ui.label(RichText::new("Check the receiver is on the signal, then listen again just before it sends.").color(theme::TEXT_DIM))
                            .on_hover_text("Press the remote, key the radio or wait for the sensor, right after pressing Listen again.");
                        if ui.add(primary("↻  Listen again")).clicked() {
                            again = true;
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Waiting for the signal to come on (up to 2 minutes)…")
                                .on_hover_text("A signal that is already on is measured at once. One that comes and goes (a remote, a sensor, someone talking) is recorded from just before it starts, for 1.5 s.");
                            stop = ui.button("Stop").on_hover_text("Stop waiting").clicked();
                        });
                    }
                    return;
                };
                let local = m["local_guess"].as_str().unwrap_or("?");
                let kinds = serde_json::from_value::<sdr_ch_analyser::Measurements>(m.clone())
                    .map(|meas| sdr_ch_analyser::classify(a.freq_hz, &meas))
                    .unwrap_or_default();
                let matches = db.as_ref().and_then(|d| d.as_deref()).unwrap_or_default();
                // The answer first: the closest database entry, else the best kind measured here.
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Most likely").small().color(theme::TEXT_DIM));
                    let sure = match (matches.first(), kinds.first()) {
                        (Some((title, _, dir)), _) => {
                            if ui.selectable_label(false, RichText::new(title).strong().size(20.0)).on_hover_text("Show it in the signal database").clicked() {
                                lookup = Some((m.clone(), Some(dir.clone())));
                            }
                            "best fit in the signal database".to_string()
                        }
                        (None, Some(c)) => {
                            ui.label(RichText::new(&c.name).strong().size(20.0)).on_hover_text(&c.why);
                            format!("{:.0} % sure", c.confidence * 100.0)
                        }
                        (None, None) => {
                            ui.label(RichText::new(local).strong().size(20.0));
                            String::new()
                        }
                    };
                    let looks = if sure.is_empty() { String::new() } else { format!("Looks like {local}  ·  {sure}") };
                    if !looks.is_empty() {
                        ui.label(RichText::new(looks).color(theme::TEXT_DIM));
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        match (matches.first(), &db) {
                            (Some((_, _, dir)), _) => {
                                if ui.button("🔎  Compare in the database").on_hover_text("See its waterfall picture, hear its sound and read about it, next to what you measured").clicked() {
                                    lookup = Some((m.clone(), Some(dir.clone())));
                                }
                            }
                            (None, Some(None)) if !downloading => {
                                download = ui.button("⬇  Download the signal database").on_hover_text("The Signal Identification Wiki database, about 300 MB from GitHub, downloaded once; every signal you measure is then matched against it. Nothing is downloaded until you press this.").clicked();
                            }
                            _ => {}
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        if ui.button("💾  Save to My signals").on_hover_text("Keep it with its waterfall picture, a sound clip, this recording (IQ) and these measurements, then name and describe it. Your own signals are matched first next time.").clicked() {
                            classify = true;
                        }
                    });
                    if db.is_some() && downloading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Downloading the signal database… matches appear here when it is done.").small());
                        });
                    } else if matches!(&db, Some(Some(v)) if v.is_empty()) {
                        ui.label(RichText::new("Nothing in the signal database fits these measurements.").small().color(theme::TEXT_DIM));
                    }
                });

                if theme::fold(ui, "AI explanation", "An AI model's view of the measurements. Only the numbers are sent, never audio or recordings. Treat it as a hint, not proof.") {
                    match &a.ai {
                        Ai::Off(why) => {
                            ui.label(RichText::new(why).small().color(theme::TEXT_DIM));
                        }
                        Ai::Running(_) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(format!(
                                    "Asking {}… (only the measurements are sent)",
                                    self.prefs.ai.provider.label()
                                ));
                            });
                        }
                        Ai::Done(Err(e)) => {
                            ui.label(RichText::new(format!("⚠  {e}")).color(theme::BAD));
                        }
                        Ai::Done(Ok(r)) => {
                            if let Some(x) = show_answer(ui, r, true) {
                                apply = Some(x);
                            }
                        }
                    }
                }

                ui.add_space(6.0);
                theme::more(ui, "likely matches", |ui| {
                    if theme::advanced() && !theme::fold(ui, "Other matches", "") {
                        return;
                    }
                    for c in &kinds {
                        ui.label(RichText::new(format!("•  {}  ·  {:.0} %", c.name, c.confidence * 100.0)).color(theme::TEXT_DIM))
                            .on_hover_text(&c.why);
                    }
                    // The first is the answer above.
                    for (title, detail, dir) in matches.iter().skip(1) {
                        ui.horizontal_wrapped(|ui| {
                            if ui.selectable_label(false, RichText::new(title).strong()).on_hover_text("Show it in the signal database").clicked() {
                                lookup = Some((m.clone(), Some(dir.clone())));
                            }
                            ui.label(RichText::new(detail).small().color(theme::TEXT_DIM));
                        });
                    }
                    if !matches.is_empty() && ui.button("🔎  All matches and filters").on_hover_text("Open the signal database with these measurements as the filter").clicked() {
                        lookup = Some((m.clone(), None));
                    }
                });
                theme::more(ui, "measurements", |ui| {
                    if theme::advanced() && !theme::fold(ui, "Measurements", "") {
                        return;
                    }
                let num = |k: &str| m[k].as_f64();
                egui::Grid::new("meas")
                    .num_columns(2)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        let mut row = |k: &str, tip: &str, v: String| {
                            ui.label(RichText::new(k).color(theme::TEXT_DIM)).on_hover_text(tip);
                            ui.label(v);
                            ui.end_row();
                        };
                        if let Some(v) = num("snr_db") {
                            row("Signal above noise", "Signal-to-noise ratio: how far the signal stands above the background noise. Below about 10 dB the other numbers get unreliable.", format!("{v:.0} dB"));
                        }
                        if let Some(v) = num("occupied_bw_hz") {
                            row("Occupied bandwidth", "How wide the signal is: the range that holds most of its power.", fmt_hz(v));
                        }
                        if let Some(v) = num("symbol_rate_baud") {
                            row("Symbol rate", "How many symbols (on/off pulses or tone changes) the signal sends per second.", format!("{v:.0} baud"));
                        }
                        if let Some(v) = num("psk_order") {
                            let off = num("carrier_offset_hz").map_or(String::new(), |o| format!(", carrier {o:+.0} Hz off"));
                            row("PSK", "Phases of a phase-shift keyed signal: the lowest of x², x⁴ and x⁸ whose spectrum shows a carrier line (BPSK, QPSK, 8PSK). That line also gives the carrier's offset.", format!("{v:.0} phases{off}"));
                        }
                        if let Some(v) = num("cycle_hz") {
                            row("Cycle frequency", "The strongest line of the cyclostationary spectrum (x times x one sample earlier, conjugated): a digital signal's symbol rate, wherever its carrier is.", format!("{v:.0} Hz"));
                        }
                        if let Some(v) = num("fsk_shift_hz") {
                            row("FSK shift", "Distance between the tones of a frequency-shift keyed signal.", fmt_hz(v));
                        }
                        if let Some(v) = num("duty_cycle") {
                            row("On time", "Share of the time the signal is transmitting. Low values mean short bursts.", format!("{:.0} %", v * 100.0));
                        }
                        if let Some(v) = num("envelope_depth") {
                            let s = if v < 0.1 { format!("constant ({v:.2})") } else { format!("varies ({v:.2})") };
                            row("Envelope", "How much the signal's strength varies while on. Near zero is constant-envelope (FM, FSK, PSK); higher means amplitude carries information (AM, OOK).", s);
                        }
                        if let Some(v) = m["bursts"].as_u64().filter(|&v| v > 0) {
                            row("Bursts", "How many separate on/off bursts were seen in the capture.", v.to_string());
                        }
                        if let Some(p) = m["acf_ms"].as_array().and_then(|a| a.first()).and_then(Value::as_f64) {
                            row("Frame period", "How often the signal repeats itself — the spacing of its frames or packets.", format!("{p:.1} ms"));
                        }
                        let clusters = |k: &str| {
                            m[k].as_array()
                                .map(|c| {
                                    c.iter()
                                        .map(|c| {
                                            format!(
                                                "{:.0} µs ×{}",
                                                c["us"].as_f64().unwrap_or(0.0),
                                                c["count"]
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                                .unwrap_or_default()
                        };
                        let marks = clusters("mark_us");
                        if !marks.is_empty() {
                            row("Pulse lengths", "The most common lengths of the 'on' pulses, with how often each was seen.", marks);
                        }
                        let gaps = clusters("gap_us");
                        if !gaps.is_empty() {
                            row("Gap lengths", "The most common lengths of the pauses between pulses, with how often each was seen.", gaps);
                        }
                    });
                // Mini spectrum.
                if let Some(bins) = m["spectrum_db"].as_array() {
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width().min(560.0), 70.0),
                        egui::Sense::hover(),
                    );
                    resp.on_hover_text("Close-up spectrum of the signal around the receiver; the width is shown at the top right.");
                    let p = ui.painter_at(rect);
                    p.rect_filled(rect, 0.0, theme::BG);
                    let n = bins.len().max(1) as f32;
                    let pts: Vec<egui::Pos2> = bins
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            egui::pos2(
                                rect.left() + rect.width() * (i as f32 + 0.5) / n,
                                rect.top()
                                    + rect.height()
                                        * (-(v.as_f64().unwrap_or(-60.0) as f32) / 60.0)
                                            .clamp(0.0, 1.0),
                            )
                        })
                        .collect();
                    p.add(egui::Shape::line(pts, Stroke::new(1.5, theme::ACCENT)));
                    p.text(
                        rect.right_top() + Vec2::new(-4.0, 2.0),
                        egui::Align2::RIGHT_TOP,
                        format!("±{}", fmt_hz(num("spectrum_span_hz").unwrap_or(0.0) / 2.0)),
                        egui::FontId::proportional(10.0),
                        *theme::TEXT_DIM,
                    );
                }
                // Live "data or speech?" hint from the same close-up spectrum (datasig).
                if let (Some(bins), Some(span)) = (m["spectrum_db"].as_array(), num("spectrum_span_hz")) {
                    let db: Vec<f32> = bins.iter().map(|v| v.as_f64().unwrap_or(-60.0) as f32).collect();
                    if db.len() >= 4 && span > 0.0 {
                        let hint = datasig_hint(sdr_dsp::datasig::classify(&db, span / (db.len() - 1) as f64, -span / 2.0));
                        ui.label(RichText::new(hint).small().color(theme::TEXT_DIM))
                            .on_hover_text("A quick guess from the spectrum shape alone: in SSB, does this look like data (a modem, a picture) or speech?");
                    }
                }
                ui.horizontal(|ui| {
                    let mut auto_now = a.auto;
                    if ui
                        .checkbox(&mut auto_now, "Auto-repeat")
                        .on_hover_text("Keep re-measuring so the numbers track the signal live. The AI explanation is paused while this is on.")
                        .changed()
                    {
                        set_auto = Some(auto_now);
                    }
                    if ui.button("🔀  Inspect in flowgraph").on_hover_text("Open a graph that takes this signal apart step by step (PSK: AGC, symbol sync, CMA equaliser, Costas; FSK or on/off: demodulator and clock), ending in a symbol recorder, and run it on this capture").clicked() {
                        inspect = true;
                    }
                });
                });
            });
        let vfo = a.vfo;
        if let Some((dec, bw)) = apply {
            self.apply_suggestion(vfo, &dec, bw);
        }
        if let Some(v) = set_auto {
            if let Some(a) = self.analysis.as_mut() {
                a.auto = v;
            }
            // Turning it on kicks off the repeating loop; on_analysis keeps it going.
            if v && self.analysis.as_ref().is_some_and(|a| a.channel.is_none()) {
                again = true;
            }
        }
        if again {
            self.start_analysis();
        }
        if stop && let Some(id) = self.analysis.take().and_then(|a| a.channel) {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
        if inspect {
            self.flow_inspect();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if classify {
            self.sigid_classify();
        }
        #[cfg(target_arch = "wasm32")]
        let _ = classify;
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some((m, pick)) = lookup {
                let hz = self.analysis.as_ref().map_or(0.0, |a| a.freq_hz);
                self.sigid_open_match(hz, &m, pick);
            }
            if download {
                self.sigid_download();
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (lookup, download);
    }

    fn apply_suggestion(&mut self, vfo: u32, decoder: &str, bw: Option<f64>) {
        use sdr_ch_radio::Mode;
        let mode = match decoder {
            "nfm" => Some(Mode::Nfm),
            "wfm" => Some(Mode::Wfm),
            "am" => Some(Mode::Am),
            "usb" => Some(Mode::Usb),
            "lsb" => Some(Mode::Lsb),
            "cw" => Some(Mode::Cw),
            _ => None,
        };
        if let Some(mode) = mode
            && let Some(c) = self.rig.channels.iter().find(|c| c.id == vfo)
        {
            let mut s = c.settings.clone();
            s.mode = mode;
            s.bandwidth_hz = bw.unwrap_or_else(|| mode.default_bandwidth());
            self.send_settings(vfo, s);
            return;
        }
        // One of RustSDR's decoders: start it on the analysed frequency.
        if let Some(d) = crate::ui::decoders::def(decoder).filter(|_| decoder != "adsb")
            && let Some(c) = self.rig.channels.iter().find(|c| c.id == vfo)
        {
            self.rig.dec.at = Some(self.rig.center_hz + c.offset_hz);
            self.start_decoder(d.id);
            return;
        }
        match decoder {
            "adsb" => self.start_adsb(),
            other => {
                let offset = self
                    .rig
                    .channels
                    .iter()
                    .find(|c| c.id == vfo)
                    .map(|c| c.offset_hz)
                    .unwrap_or(0.0);
                if crate::plugins::has_channel(other) {
                    self.rig.engine.send(Command::AddChannel {
                        plugin: other.into(),
                        offset_hz: offset,
                        settings: json!({}),
                    });
                    self.toast(format!("{} decoder started", other.to_uppercase()), false);
                } else {
                    self.toast(
                        format!(
                            "The {} decoder is not available in this build yet",
                            other.to_uppercase()
                        ),
                        true,
                    );
                }
            }
        }
    }

    pub(crate) fn ai_settings(&mut self, ui: &mut egui::Ui) {
        ui.label("Select a receiver on an unknown signal and press 🔬 Analyse (Decode tab). RustSDR measures it here; an AI model can then explain what it probably is and which decoder to use.");
        ui.add_space(4.0);
        ui.label(RichText::new("Privacy: only the measurements (frequency, spectrum shape, pulse timings) are sent, never audio or recordings.").small().color(theme::TEXT_DIM));
        if cfg!(target_arch = "wasm32") {
            ui.label(RichText::new("In the browser, your key is kept in this browser's storage only and sent from this page straight to the provider. Use a key you can revoke, and do not enter it on a shared computer.").small().color(theme::WARN));
        }
        if !theme::fold(ui, "Provider", "") {
            return;
        }
        for p in sdr_ai::Provider::ALL {
            let tip = if p == sdr_ai::Provider::Ollama {
                "Runs a model on your own computer: free and private, needs Ollama installed"
            } else {
                "A cloud AI service: needs an API key from the provider below"
            };
            if ui
                .radio(self.prefs.ai.provider == p, p.label())
                .on_hover_text(tip)
                .clicked()
            {
                self.prefs.ai.provider = p;
                self.prefs.ai.model.clear();
            }
        }
        let p = self.prefs.ai.provider;
        egui::Grid::new("ai")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Model");
                let hint = if p.default_model().is_empty() {
                    "model name, e.g. from your account".to_string()
                } else {
                    p.default_model().to_string()
                };
                ui.add(
                    egui::TextEdit::singleline(&mut self.prefs.ai.model)
                        .hint_text(hint)
                        .desired_width(260.0),
                )
                .on_hover_text("Which model to ask. Leave empty to use the default shown in grey.");
                ui.end_row();
                if p == sdr_ai::Provider::Ollama {
                    ui.label("Server");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.prefs.ai.ollama_url)
                            .hint_text("http://localhost:11434")
                            .desired_width(260.0),
                    )
                    .on_hover_text("Address of your Ollama server. Leave empty for Ollama on this computer.");
                    ui.end_row();
                } else {
                    ui.label("API key");
                    let mut key = self.ai_keys.get(key_name(p)).cloned().unwrap_or_default();
                    let env = p.key_env().unwrap_or("");
                    let (hint, tip) = if cfg!(target_arch = "wasm32") {
                        ("your key".to_string(), "Your secret key from the provider. Kept in this browser's storage only; the page sends it to the provider with each question.".to_string())
                    } else {
                        (format!("or set {env}"), format!("Your secret key from the provider. Saved on this computer only. Leave empty to use the {env} environment variable instead."))
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut key)
                                .password(true)
                                .hint_text(hint)
                                .desired_width(260.0),
                        )
                        .on_hover_text(tip)
                        .changed()
                    {
                        self.ai_keys
                            .insert(key_name(p).into(), key.trim().to_string());
                        if self.save_secrets().is_err() {
                            self.error("Could not save the API key to settings");
                        }
                    }
                    ui.end_row();
                }
            });
        ui.add_space(4.0);
        let status = if self.ai_ready() {
            ("Ready", theme::GOOD)
        } else {
            ("Not set up yet", theme::WARN)
        };
        ui.label(RichText::new(status.0).color(status.1));
        if cfg!(target_arch = "wasm32") {
            let where_ = if p == sdr_ai::Provider::Ollama {
                "Your Ollama must allow this page: start it with OLLAMA_ORIGINS set to this site's address."
            } else {
                "The key goes from this browser to the provider, never to a RustSDR server."
            };
            ui.label(RichText::new(where_).small().color(theme::TEXT_DIM));
        } else if p == sdr_ai::Provider::Claude {
            ui.label(RichText::new("Get a key at console.anthropic.com. Keys are stored on this computer only, AES-encrypted and readable by your user alone.").small().color(theme::TEXT_DIM));
        } else if p != sdr_ai::Provider::Ollama {
            ui.label(
                RichText::new(
                    "Keys are stored on this computer only, AES-encrypted and readable by your user alone.",
                )
                .small()
                .color(theme::TEXT_DIM),
            );
        } else {
            ui.label(
                RichText::new(
                    "Runs fully on your computer. Install Ollama and pull a model first.",
                )
                .small()
                .color(theme::TEXT_DIM),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip_encrypted() {
        let keys = BTreeMap::from([("claude".to_string(), "sk-ant-test-123".to_string())]);
        let sealed = seal(&keys).unwrap();
        assert!(!sealed.contains("sk-ant"), "key readable in the file: {sealed}");
        assert_eq!(open_sealed(&sealed), Some((keys.clone(), false)));
        // The old plain file still reads (and is then re-saved encrypted).
        assert_eq!(open_sealed(r#"{"claude":"sk-ant-test-123"}"#), Some((keys, true)));
        // Tampered data is refused, not read as garbage.
        let mut v: Value = serde_json::from_str(&sealed).unwrap();
        v["data"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(open_sealed(&v.to_string()), None);
    }
}
