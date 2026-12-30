//! The Survey tab: receive-only jobs on four pages (Room, Places, Band monitor, This computer).
//! - Sweep this room: borrow the radio (like the Monitor's sweep) and sweep the bands covert
//!   transmitters use, name each signal (`sdr_session::roomsweep`), list the ones to look closer at,
//!   and find one by its strength with a meter and a hot/cold beep.
//! - Save as normal / Compare with normal: a place's normal RF picture in `places/<name>.json`.
//! - Band monitor (its own tab): every channel of a band from the live spectrum, counting the
//!   signals of one kind (any, TETRA, narrow FM/DMR, dPMR/NXDN48), alerting when the strongest gets
//!   closer with `sdr_session::watch::Rising`.
//!
//! Levels, frequencies and kinds only: nothing is decoded and no device identity is kept.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Vec2};
use sdr_core::{Command, Device};
use sdr_catalog::{Band, SignalKind};
use sdr_session::activity::noise_floor;
use sdr_session::classify;
use super::filters::{near, sweep_continuous, toggle as toggle_pin};
use super::rings::{Dot, DotState, rings};
use sdr_session::relate::{Related, relate, summary};
use sdr_session::roomsweep::{BANDS, BandUpdate, Baseline, Change, Found, TRACKERS, Verdict, ble_kind};
use sdr_session::sweep::{Integration, SweepConfig, Sweeper, tuning_step};
use sdr_session::watch::{History, Rising, change_db, smoothed};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use crate::engine::RadioJob;
use crate::platform::Store;

/// A known or pinned signal in the room report: one within this many Hz (the report's resolution).
const KNOWN_HZ: f64 = 100e3;
/// Passes over every band: about 5 minutes on a Mini SDR or RTL-SDR at 2 MS/s.
const PASSES: u32 = 20;
/// New look-closer signals looked at (a short snippet each) per band and pass.
const SNIPPETS: usize = 8;

/// The band monitor's settings: the preset it came from (`None`: your own range), the range and
/// channel width, and the kind of signal that counts (by name, from `signal-kinds`). The presets
/// and kinds are JSON (`config/monitor-bands.json`, `config/signal-kinds.json`, plus your own files
/// of the same names in the settings folder), read through `sdr_catalog`.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Monitor {
    pub band: Option<String>,
    pub lo: f64,
    pub hi: f64,
    pub ch_hz: f64,
    pub kind: String,
}

impl Monitor {
    pub(crate) fn from(b: &Band) -> Self {
        // The user's monitor-bands.json may have the ends swapped or no channel width.
        Self { band: Some(b.name.clone()), lo: b.lo_hz.min(b.hi_hz), hi: b.lo_hz.max(b.hi_hz), ch_hz: b.channel_hz.max(1e3), kind: b.kind.clone() }
    }
    /// A channel range from the channel lists (`from_mhz`, `to_mhz`, `step_khz`), as a band.
    fn from_range(p: &sdr_ch_radio::presets::Preset) -> Option<Self> {
        let (last, step) = p.range?;
        let name = format!("{} · {} (channels)", p.group, p.name);
        Some(Self { band: Some(name), lo: p.hz.min(last), hi: p.hz.max(last), ch_hz: step.max(1e3), kind: "Any signal".into() })
    }

    fn name(&self) -> &str {
        self.band.as_deref().unwrap_or("Your own range")
    }
}

impl App {
    /// The listening receiver takes the band's modulation, so a signal clicked in the monitor is
    /// heard right (AM on the airband): the mode most channels in the band use, from the channel
    /// lists. It goes back when the monitor stops (`ui::radio_use`).
    fn monitor_listen_mode(&mut self) {
        if self.channels.all.is_empty() {
            self.reload_channels();
        }
        let (lo, hi) = (self.rig.sweep.mon.lo, self.rig.sweep.mon.hi);
        let mut votes: Vec<(sdr_ch_radio::Mode, f64, usize)> = Vec::new();
        for p in self.channels.all.iter().filter(|p| (lo..=hi).contains(&p.hz)) {
            match votes.iter_mut().find(|v| v.0 == p.mode) {
                Some(v) => v.2 += 1,
                None => votes.push((p.mode, p.bandwidth_hz, 1)),
            }
        }
        let Some(&(mode, bw, _)) = votes.iter().max_by_key(|v| v.2) else { return };
        if let Some(c) = self.selected_channel().filter(|c| c.settings.mode != mode) {
            let (id, mut s) = (c.id, c.settings.clone());
            (s.mode, s.bandwidth_hz) = (mode, bw.min(self.rig.rate * 0.9));
            self.send_settings(id, s);
        }
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self::from(&MonitorCatalogue::default().bands[0])
    }
}

/// The band presets and signal kinds, and when the user's files were last looked at.
pub(crate) struct MonitorCatalogue {
    pub bands: Vec<Band>,
    pub kinds: Vec<SignalKind>,
    pub err: Option<String>,
    checked: f64,
    stamp: Option<(Option<std::time::SystemTime>, Option<std::time::SystemTime>)>,
}

impl Default for MonitorCatalogue {
    fn default() -> Self {
        Self::load(None)
    }
}

impl MonitorCatalogue {
    fn load(user: Option<&dyn sdr_catalog::ConfigSource>) -> Self {
        let (bands, e1) = sdr_catalog::load::<Band>(&sdr_catalog::Builtin, user, "monitor-bands");
        let (kinds, e2) = sdr_catalog::load::<SignalKind>(&sdr_catalog::Builtin, user, "signal-kinds");
        Self { bands, kinds, err: e1.or(e2), checked: 0.0, stamp: None }
    }
    /// The kind by name; "Any signal" (always first) when it is not known.
    pub(crate) fn kind(&self, name: &str) -> &SignalKind {
        self.kinds.iter().find(|k| k.name == name).unwrap_or(&self.kinds[0])
    }
}

const LIMITS: [&str; 5] = [
    "Devices that only record (and are collected later) send nothing, so no radio sweep can see them: look for them too.",
    "Some bugs send only now and then, or only when there is sound: leave the Monitor's Watch running overnight.",
    "Wi-Fi cameras and anything else at 2.4 or 5 GHz is above this radio's range (Mini SDR up to 2 GHz, RTL-SDR up to 1.77 GHz).",
    "Wi-Fi scanning in RustSDR needs Linux and a monitor-mode Wi-Fi dongle.",
    "Names come from the frequency and the shape of a signal: a hint, not proof.",
];

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Msg {
    /// What the sweep found so far, the step it is on, and how far it is (0..1).
    /// What one band's sweep changed (the job keeps the whole result).
    Found(Box<BandUpdate>, String, f32),
    /// A band the radio could not sweep (out of its range).
    Skipped(String),
    /// The sweep stopped (and why, if it failed); the radio has gone back to the engine.
    Done(Option<String>),
}

#[derive(Default)]
pub(crate) struct RoomSweep {
    pub(crate) open: bool,
    run: Option<(Arc<AtomicBool>, Receiver<Msg>)>,
    found: Found,
    step: String,
    progress: f32,
    skipped: Vec<String>,
    error: Option<String>,
    /// App time the last sweep started (Bluetooth devices heard since then count).
    started: f64,
    /// Unix time it started, for the report.
    started_unix: f64,
    /// "Licensed to …" for look-closer signals, filled when the sweep ends.
    licensed: BTreeMap<usize, String>,
    /// The closest Signal ID database entry for look-closer signals, if the database is downloaded.
    sigid: BTreeMap<usize, String>,
    /// Look for Bluetooth trackers too.
    no_bluetooth: bool,
    place: String,
    places: Option<Vec<String>>,
    /// Where the places are kept, when not the user's own (tests).
    places_store: Option<Store>,
    /// Save the sweep as normal when it ends.
    save_when_done: bool,
    /// Comparing with this place's normal (place, its picture).
    compare: Option<(String, Baseline)>,
    /// Tune radio: the frequency, and its level and the noise floor from the latest spectrum.
    find: Option<f64>,
    /// Hot/cold beep while tuned (off unless ticked).
    find_beep: bool,
    find_level: Option<(f32, f32)>,
    /// Tune here once the radio is back.
    tune: Option<f64>,
    last_beep: f64,
    beep: Option<(sdr_audio::AudioOut, sdr_audio::Producer<f32>)>,
    watch: Option<BandWatch>,
    /// What the band monitor watches, and its presets.
    pub(crate) mon: Monitor,
    pub(crate) cat: MonitorCatalogue,
    /// Radio band, Bluetooth or Wi-Fi; and the Bluetooth/Wi-Fi watch.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) mon_source: super::devmon::Source,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) dev: Option<super::devmon::DevWatch>,
    /// The sample rate before the watch raised it, put back when it stops.
    monitor_prev_rate: Option<f64>,
    /// The AI's view of a flagged signal, by its frequency.
    ai: BTreeMap<String, super::analysis::Ai>,
    /// The report as rings instead of a list.
    rings: bool,
    /// Filters on the report (strongest at least, continuous or bursty, only new, known ones shown anyway).
    filters: super::filters::Filters,
    /// The inner tab shown: 0 Room, 1 Places, 2 Band monitor, 3 This computer.
    page: usize,
    /// The band monitor's tab: 0 Live, 1 Log, 2 Watch list.
    mon_tab: u8,
    /// How each found signal relates to another (`sdr_session::relate`), worked out as the sweep reports.
    rel: Related,
    /// What each found signal is (normal here or look closer), worked out with `rel`.
    names: Vec<Verdict>,
}

impl RoomSweep {
    /// The room sweep and the band monitor are running (`ui::radio_use`).
    pub(super) fn sweeping(&self) -> bool {
        self.run.is_some()
    }

    pub(super) fn watching(&self) -> bool {
        self.watch.is_some()
    }
}

struct BandWatch {
    history: History,
    rule: Rising,
    /// Strongest channel in the latest spectrum: (Hz, dB above the floor).
    strongest: Option<(f64, f32)>,
    alerts: u32,
    /// Every 25 kHz channel heard so far, by its number in the band.
    channels: BTreeMap<i64, Chan>,
    /// Unix time the watch started: the first spectra still show the old tuning.
    started: f64,
    /// Wider than the radio sees at once: swept (Activity's sweep feeds it) instead of live.
    swept: bool,
}

impl BandWatch {
    fn new(swept: bool) -> Self {
        Self { history: History::default(), rule: Rising::new(10.0, 60.0), strongest: None, alerts: 0, channels: BTreeMap::new(), started: unix_now(), swept }
    }
}

/// One TETRA channel's strength, dB above the noise.
#[derive(Default)]
struct Chan {
    /// Now: rises at once, falls slowly (handsets send in bursts).
    level: f32,
    peak: f32,
    /// Unix time it was last above the detection threshold.
    heard: f64,
    /// One level per second, the last 70 s, for the trend.
    samples: Vec<(f64, f32)>,
}

impl Chan {
    fn add(&mut self, t: f64, above: f32) {
        self.level = if above > self.level { above } else { 0.9 * self.level + 0.1 * above };
        self.peak = self.peak.max(above);
        if above > HEARD_DB {
            self.heard = t;
        }
        if self.samples.last().is_none_or(|s| t - s.0 >= 1.0) {
            self.samples.push((t, self.level));
            if self.samples.len() > 70 {
                self.samples.remove(0);
            }
        }
    }

    /// Change over the last ~10 s.
    fn trend(&self, t: f64) -> Option<f32> {
        let old = self.samples.iter().rev().find(|s| t - s.0 >= 10.0)?;
        Some(self.level - old.1)
    }
}

/// A notice in Notification Centre from RustSDR itself, so clicking it brings RustSDR forward.
/// macOS allows that only to an app bundle (RustSDR.app); `false` for a bare binary (`cargo run`).
#[cfg(target_os = "macos")]
fn mac_notice(title: &str, text: &str) -> bool {
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest, UNUserNotificationCenter};
    // Without a bundle identifier the notification centre aborts the process.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return false;
    }
    let centre = UNUserNotificationCenter::currentNotificationCenter();
    // macOS asks the user once; until they allow it, notices are not shown.
    static ASKED: std::sync::Once = std::sync::Once::new();
    ASKED.call_once(|| {
        let done = block2::RcBlock::new(|_: objc2::runtime::Bool, _: *mut NSError| {});
        centre.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
    });
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str("RustSDR"));
    content.setSubtitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(text));
    // The title as its identifier: a newer notice of the same thing replaces the older one.
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(title), &content, None);
    centre.addNotificationRequest_withCompletionHandler(&request, None);
    true
}

/// A desktop notification: macOS Notification Centre or Linux notify-send; nothing elsewhere or
/// when it fails. Our own fixed text only, so quoting is simple.
pub(crate) fn system_notice(title: &str, text: &str) {
    #[cfg(target_os = "macos")]
    if mac_notice(title, text) {
        return;
    }
    let clean = |s: &str| s.replace(['"', '\\'], "");
    // shortcut: a bare binary posts through osascript, so macOS credits Script Editor and a click
    // opens it; the RustSDR.app bundle (every release) does not use this path.
    #[cfg(target_os = "macos")]
    let cmd = std::process::Command::new("osascript")
        .arg("-e")
        .arg(format!("display notification \"{}\" with title \"RustSDR\" subtitle \"{}\"", clean(text), clean(title)))
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = std::process::Command::new("notify-send").args([format!("RustSDR: {}", clean(title)), clean(text)]).spawn();
    #[cfg(any(target_os = "macos", all(unix, not(target_os = "macos"))))]
    if let Ok(mut c) = cmd {
        // Reap it off the UI thread.
        std::thread::spawn(move || c.wait());
    }
    #[cfg(not(unix))]
    let _ = (title, text, clean);
}

/// One row per swept band, each 100 kHz slice coloured by how much stronger it is now than its
/// strongest in the normal picture: amber from +5 dB, red from +10. Hover for the numbers.
fn diff_strip(ui: &mut egui::Ui, base: &Baseline, found: &Found) {
    let bins = base.bin_changes(found);
    if bins.is_empty() {
        return;
    }
    ui.label(RichText::new("Louder than normal, by frequency (amber +5 dB, red +10 dB):").small().color(theme::TEXT_DIM));
    let font = egui::FontId::proportional(10.0);
    for (name, lo, hi) in BANDS {
        let row: Vec<&(f64, f32)> = bins.iter().filter(|b| b.0 >= lo && b.0 < hi).collect();
        if row.is_empty() {
            continue;
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), egui::Sense::hover());
        let label_w = 150.0;
        let strip = egui::Rect::from_min_max(rect.min + Vec2::new(label_w, 2.0), rect.max - Vec2::new(0.0, 2.0));
        let p = ui.painter();
        p.text(rect.left_center(), egui::Align2::LEFT_CENTER, name.split(':').next().unwrap_or(name), font.clone(), *theme::TEXT_DIM);
        p.rect_filled(strip, 0.0, egui::Color32::BLACK);
        let x = |hz: f64| strip.left() + ((hz - lo) / (hi - lo)) as f32 * strip.width();
        for &&(start, d) in &row {
            let col = if d >= 10.0 { theme::BAD } else if d >= 5.0 { theme::WARN } else { continue };
            p.rect_filled(egui::Rect::from_x_y_ranges(x(start)..=x(start + 100e3).max(x(start) + 1.0), strip.y_range()), 0.0, col);
        }
        if let Some(pos) = resp.hover_pos().filter(|q| strip.contains(*q)) {
            let hz = lo + ((pos.x - strip.left()) / strip.width()) as f64 * (hi - lo);
            let near = row.iter().min_by(|a, b| (a.0 + 50e3 - hz).abs().total_cmp(&(b.0 + 50e3 - hz).abs()));
            if let Some(&&(start, d)) = near {
                resp.on_hover_text_at_pointer(format!("{:.1}–{:.1} MHz\n{d:+.0} dB against its strongest in the normal picture", start / 1e6, (start + 100e3) / 1e6));
            }
        }
    }
}

/// How wide a signal is: the channel's bins (`ch`, dB) within 8 dB of its peak, in Hz.
fn occupied_hz(ch: &[f32], peak: f32, bin_hz: f64) -> f64 {
    ch.iter().filter(|&&d| d >= peak - 8.0).count() as f64 * bin_hz
}

/// A channel's level, dB above `floor`, counting only signals whose width suits `kind`: the
/// average of the bins within 8 dB of the peak, which plain noise leaves a few dB up while one noisy bin can be 15 dB up. 0 when nothing of that kind is there.
fn level(ch: &[f32], floor: f32, bin_hz: f64, kind: &SignalKind) -> f32 {
    let peak = ch.iter().copied().fold(f32::MIN, f32::max);
    if ch.is_empty() || !kind.fits(occupied_hz(ch, peak, bin_hz)) {
        return 0.0;
    }
    let near: Vec<f32> = ch.iter().copied().filter(|&d| d >= peak - 8.0).collect();
    (near.iter().sum::<f32>() / near.len() as f32 - floor).max(0.0)
}

/// A channel counts as heard when its signal averages this far above the noise (plain noise
/// averages a few dB up over the bins near its peak).
const HEARD_DB: f32 = 8.0;

fn date(unix: f64) -> String {
    crate::platform::local(unix).format("%Y-%m-%d %H:%M").to_string()
}

/// A file name for a place: letters, digits, spaces, '-' and '_' only.
fn file_name(place: &str) -> String {
    let s: String = place.chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).collect();
    if s.trim().is_empty() { "place".into() } else { s.trim().into() }
}

pub(super) use super::theme::{page_intro, primary};

/// How strong a signal is, in words, from its level above the noise.
pub(super) fn strength(above_db: f32) -> &'static str {
    match above_db {
        d if d >= 40.0 => "very strong",
        d if d >= 25.0 => "strong",
        d if d >= 12.0 => "moderate",
        _ => "weak",
    }
}

/// A fixed-width cell of a row, its content left-aligned (and truncated by a truncating label).
fn cell(ui: &mut egui::Ui, w: f32, add: impl FnOnce(&mut egui::Ui)) {
    let h = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(Vec2::new(w.max(0.0), h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(w.max(0.0));
        add(ui);
    });
}

/// A group's header: its name, then a quieter summary.
fn group_head(ui: &egui::Ui, name: &str, colour: impl Into<egui::Color32>, rest: &str) -> egui::WidgetText {
    let mut job = egui::text::LayoutJob::default();
    let (style, font) = (ui.style(), egui::FontSelection::Default);
    RichText::new(name).strong().color(colour).append_to(&mut job, style, font.clone(), egui::Align::Center);
    RichText::new(format!("  {rest}")).small().color(theme::TEXT_DIM).append_to(&mut job, style, font, egui::Align::Center);
    job.into()
}

/// Sweeps every band `PASSES` times (or until `stop`), sending what it found after each band.
/// The engine steps it with the radio (see [`RadioJob`]).
struct Job {
    stop: Arc<AtomicBool>,
    tx: Sender<Msg>,
    ctx: egui::Context,
    /// Where the radio was tuned (it goes back there), and a sweeper per band (`None`: the
    /// radio cannot sweep it). Set up on the first step, which has the radio.
    tuned: f64,
    sweepers: Vec<Option<Sweeper>>,
    found: Found,
    /// The pass and band being swept.
    pass: u32,
    band: usize,
    done: bool,
}

impl Job {
    fn new(stop: Arc<AtomicBool>, tx: Sender<Msg>, ctx: egui::Context) -> Self {
        Self { stop, tx, ctx, tuned: 0.0, sweepers: Vec::new(), found: Found::default(), pass: 0, band: 0, done: false }
    }

    /// One step; true once every pass is done, or stopped.
    fn step(&mut self, dev: &mut dyn Device, budget: usize) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return true;
        }
        let rate = dev.sample_rate();
        if self.sweepers.is_empty() {
            self.tuned = dev.frequency();
            self.sweepers = BANDS
                .iter()
                .map(|b| {
                    let mut cfg = SweepConfig::new(b.1, b.2, 512);
                    cfg.integration = Integration::Spectra(64);
                    Sweeper::new(cfg, rate).ok()
                })
                .collect();
        }
        let (b, band) = (self.band, BANDS.iter().nth(self.band).expect("band index within BANDS"));
        if let Some(sw) = &mut self.sweepers[b] {
            match sw.poll(dev, budget) {
                Ok(None) => return false,
                Ok(Some(rows)) => {
                    let found = &mut self.found;
                    let new = found.add(b, &rows);
                    // A short snippet of each new look-closer signal says what kind it looks like
                    // (none from a browser radio that has no samples waiting).
                    let look: Vec<usize> = new.into_iter().filter(|&i| !found.name(i).normal).take(SNIPPETS).collect();
                    for i in look {
                        let (hz, width) = (found.signals[i].center_hz(), found.signals[i].width_hz());
                        if let Ok(iq) = classify::snippet(dev, hz) {
                            let f = classify::features(&iq, rate, width);
                            found.signals[i].hint = Some(classify::classify(&f, width, 0));
                        }
                    }
                    let total = (PASSES as usize * BANDS.len()) as f32;
                    let step = format!("Pass {} of {PASSES}: {}", self.pass + 1, band.0);
                    let done = (self.pass as usize * BANDS.len() + b + 1) as f32 / total;
                    if self.tx.send(Msg::Found(Box::new(self.found.update(b, &rows)), step, done)).is_err() {
                        return true;
                    }
                    self.ctx.request_repaint();
                }
                Err(e) => {
                    self.sweepers[b] = None;
                    _ = self.tx.send(Msg::Skipped(format!("{}: {e}", band.0)));
                }
            }
        }
        self.band += 1;
        if self.band == BANDS.len() {
            (self.band, self.pass) = (0, self.pass + 1);
            if self.pass == PASSES || self.sweepers.iter().all(Option::is_none) {
                return true;
            }
        }
        false
    }
}

impl RadioJob for Job {
    fn poll(&mut self, dev: &mut dyn Device, budget: usize) -> bool {
        if !self.step(dev, budget) {
            return false;
        }
        let err = self.sweepers.iter().all(Option::is_none).then(|| "The radio could not sweep any of the bands.".to_string());
        _ = dev.set_frequency(self.tuned);
        _ = self.tx.send(Msg::Done(err));
        self.ctx.request_repaint();
        self.done = true;
        true
    }
}

impl Drop for Job {
    /// Dropped by the engine before it finished: there was no radio, or it was closed.
    fn drop(&mut self) {
        if !self.done {
            _ = self.tx.send(Msg::Done(Some("No radio is open.".into())));
            self.ctx.request_repaint();
        }
    }
}

/// The room sweep, as the engine (or the browser's radio worker) builds it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SweepSpec;

impl crate::engine::Spec for SweepSpec {
    type Msg = Msg;
    fn wire(self) -> crate::engine::JobSpec {
        crate::engine::JobSpec::Sweep(self)
    }
    fn failed(why: String) -> Msg {
        Msg::Done(Some(why))
    }
    fn job(self, ctx: egui::Context, stop: Arc<AtomicBool>) -> (Receiver<Msg>, Box<dyn RadioJob>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (rx, Box::new(Job::new(stop, tx, ctx)))
    }
}

impl App {
    /// Points the places folder somewhere else (for UI tests, so they never write the user's files).
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_places_dir(&mut self, dir: std::path::PathBuf) {
        self.rig.sweep.places_store = Some(Store::at(dir));
        self.rig.sweep.places = None;
    }

    pub(crate) fn open_sweep(&mut self) {
        self.rig.sweep.open = true;
    }

    /// Opens the Survey tab on its band monitor.
    pub(crate) fn open_monitor(&mut self) {
        (self.rig.sweep.open, self.rig.sweep.page) = (true, 2);
        self.tabs.active = Some("sweep");
    }

    /// The places: each one's normal as `<place>.json`.
    fn places(&self) -> Store {
        self.rig.sweep.places_store.clone().unwrap_or_else(|| Store::user().sub("places"))
    }

    /// Starting one monitor stops the others (Activity, Room sweep, Band monitor, Tune radio), so
    /// only one uses the radio at a time. A stopped sweep hands the radio back a moment later;
    /// the engine keeps the next one's request until then.
    pub(crate) fn stop_monitors(&mut self) {
        self.stop_activity();
        if let Some(h) = &mut self.rig.activity.hunt {
            h.leave();
        }
        self.stop_room_sweep();
        if self.rig.sweep.watch.is_some() {
            self.monitor_toggle();
        }
        let s = &mut self.rig.sweep;
        s.find = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            s.dev = None;
        }
        self.rig.activity.restart = false;
    }

    fn start_room_sweep(&mut self) {
        if self.rig.sweep.run.is_some() {
            return;
        }
        self.claim_radio("sweep");
        self.stop_monitors();
        let (stop, rx) = self.rig.engine.start(&self.ctx, SweepSpec);
        // Off in tests: no Bluetooth permission prompt there.
        #[cfg(not(target_arch = "wasm32"))]
        if !self.rig.sweep.no_bluetooth && self.audio_enabled && self.drones.bt.is_none() {
            self.drones.bt = Some(sdr_bluetooth::Scanner::start(self.mqtt_ble_salt().as_deref()));
        }
        let s = &mut self.rig.sweep;
        (s.run, s.error, s.found, s.progress) = (Some((stop, rx)), None, Found::default(), 0.0);
        (s.started, s.started_unix, s.step) = (self.now, unix_now(), "Starting…".into());
        s.skipped.clear();
        s.licensed.clear();
        s.sigid.clear();
    }

    fn stop_room_sweep(&mut self) {
        if let Some((stop, _)) = &self.rig.sweep.run {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Bluetooth kinds heard since the sweep started, and how many of each.
    fn bt_counts(&self) -> BTreeMap<String, u32> {
        let mut out = BTreeMap::new();
        for (p, t) in self.drones.ble.values() {
            if *t >= self.rig.sweep.started {
                *out.entry(ble_kind(p).to_string()).or_insert(0) += 1;
            }
        }
        out
    }

    fn save_normal(&mut self) {
        let s = &mut self.rig.sweep;
        if s.run.is_some() || s.found.passes.iter().all(|&p| p == 0) {
            s.save_when_done = true;
            if s.run.is_none() {
                s.compare = None;
                self.start_room_sweep();
            }
            return;
        }
        let bt = self.bt_counts();
        let s = &self.rig.sweep;
        let base = Baseline::new(&s.found, bt, s.started_unix);
        let place = s.place.clone();
        let json = serde_json::to_string_pretty(&base).unwrap_or_default();
        match self.places().write(&format!("{}.json", file_name(&place)), &json, false) {
            Ok(()) => self.toast(format!("Saved as normal for {place}"), false),
            Err(e) => self.error(e),
        }
        self.rig.sweep.places = None;
    }

    fn compare_normal(&mut self) {
        let place = self.rig.sweep.place.clone();
        let base = self.places().read(&format!("{}.json", file_name(&place))).ok_or_else(|| "none found".to_string()).and_then(|t| serde_json::from_str::<Baseline>(&t).map_err(|e| e.to_string()));
        match base {
            Ok(b) => {
                self.rig.sweep.compare = Some((place, b));
                self.rig.sweep.save_when_done = false;
                self.start_room_sweep();
            }
            Err(e) => self.toast(format!("No normal saved for {place} yet ({e}): sweep there and press Save as normal first."), true),
        }
    }

    /// Your own `monitor-bands.json` / `signal-kinds.json` (settings folder), re-read when they
    /// change. Not in tests (they run without sound), so tests see the built-in lists only.
    fn monitor_catalogue(&mut self) {
        let now = unix_now();
        let s = &mut self.rig.sweep;
        if !self.audio_enabled || now - s.cat.checked < 2.0 {
            return;
        }
        s.cat.checked = now;
        let Some(dir) = crate::app::config_dir() else { return };
        let folder = sdr_catalog::Folder(dir);
        let mtime = |n: &str| std::fs::metadata(folder.path(n)).and_then(|m| m.modified()).ok();
        let stamp = (mtime("monitor-bands"), mtime("signal-kinds"));
        if s.cat.stamp == Some(stamp) {
            return;
        }
        s.cat = MonitorCatalogue::load(Some(&folder));
        (s.cat.checked, s.cat.stamp) = (now, Some(stamp));
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// "✏ My bands…": creates `monitor-bands.json` with an example if it is missing and shows it.
    fn edit_monitor_bands(&mut self) {
        let Some(path) = crate::app::config_dir().map(|d| sdr_catalog::Folder(d).path("monitor-bands")) else { return };
        if !path.exists() {
            let _ = path.parent().map(std::fs::create_dir_all);
            if let Err(e) = std::fs::write(&path, sdr_catalog::EXAMPLE_BANDS) {
                return self.toast(format!("Could not create {}: {e}", path.display()), true);
            }
        }
        crate::ui::channel_lists::reveal(&path);
    }

    /// Tests: "Your own range" `lo`–`hi` Hz, 200 channels, any signal (the band list is a combo box).
    pub fn monitor_range(&mut self, lo: f64, hi: f64) {
        self.rig.sweep.mon = Monitor { band: None, lo, hi, ch_hz: ((hi - lo) / 200.0).max(1e3), kind: "Any signal".into() };
    }

    /// The Monitor's channel `c` (its number in the band): its level over the last ~10 s, dB above
    /// the noise, and whether it rose 6 dB or more within the last minute (the getting-closer
    /// rule, per channel, from its one-a-second levels).
    pub(crate) fn monitor_channel(&self, c: i64) -> Option<(f32, bool)> {
        let ch = self.rig.sweep.watch.as_ref()?.channels.get(&c)?;
        let now = unix_now();
        let within = |secs: f64| ch.samples.iter().filter(move |s| now - s.0 <= secs).map(|s| s.1);
        let low = within(60.0).reduce(f32::min);
        Some((within(10.0).fold(ch.level, f32::max), low.is_some_and(|l| ch.level - l >= 6.0)))
    }

    /// The Monitor is sweeping its band (the radio is lent to the sweep).
    pub(crate) fn monitor_sweeping(&self) -> bool {
        self.rig.sweep.watch.as_ref().is_some_and(|w| w.swept)
    }

    /// Tests: the band the spectrum shows instead of the radio's view while the Monitor sweeps.
    pub fn swept_view(&self) -> Option<(f64, f64)> {
        self.rig.sweep_view
    }

    /// Whether the range fits in what the radio sees at once (then it is watched live). Drone
    /// links always sweep: labelling a signal needs the radio itself.
    pub(crate) fn monitor_fits(&self) -> bool {
        let width = self.rig.sweep.mon.hi - self.rig.sweep.mon.lo;
        let rates = self.rig.steady_rates();
        // A narrow radio's view is not its rate: its dial is stepped and its meter read.
        !self.rig.activity.links && self.narrow().is_none() && if rates.is_empty() { self.rig.rate >= width } else { rates.iter().any(|&r| r >= width) }
    }

    pub(crate) fn monitor_toggle(&mut self) {
        // The hunter listening between sweeps: Stop ends the hunt there.
        if self.rig.sweep.watch.is_none() && self.rig.activity.hunt.as_mut().is_some_and(|h| h.leave()) {
            return;
        }
        let s = &mut self.rig.sweep;
        if let Some(w) = s.watch.take() {
            if w.swept {
                self.stop_activity();
            } else {
                if let Some(hz) = s.monitor_prev_rate.take() {
                    self.rig.engine.send(Command::SetSampleRate { hz });
                    // Now, not when the engine confirms: a restart right after compares with it.
                    self.rig.rate = hz;
                }
                self.activity_live_stop();
            }
            return;
        }
        // Starting stops every other user of the radio (decoders, scans, monitors).
        self.claim_radio("monitor");
        self.stop_decoders();
        self.monitor_listen_mode();
        if !self.monitor_fits() {
            // The previous sweep still has the radio: start once it is handed back.
            if self.activity_running() {
                self.rig.activity.restart = true;
                return;
            }
            (self.rig.activity.lo, self.rig.activity.hi) = (self.rig.sweep.mon.lo, self.rig.sweep.mon.hi);
            self.start_activity();
            self.rig.sweep.watch = Some(BandWatch::new(true));
            // Queued until the sweep hands the radio back, so it comes back on the band.
            self.rig.engine.send(Command::SetFrequency { hz: (self.rig.sweep.mon.lo + self.rig.sweep.mon.hi) / 2.0 });
            return;
        }
        // Wide enough for the whole band if the radio can, else its widest (4 MS/s on a Mini SDR).
        let rates = self.rig.steady_rates();
        let s = &mut self.rig.sweep;
        let (lo, hi) = (s.mon.lo, s.mon.hi);
        let best = rates.iter().copied().filter(|&r| r >= hi - lo).reduce(f64::min).or_else(|| rates.iter().copied().reduce(f64::max));
        if let Some(r) = best.filter(|&r| r > self.rig.rate) {
            s.monitor_prev_rate = Some(self.rig.rate);
            self.rig.engine.send(Command::SetSampleRate { hz: r });
        }
        let s = &mut self.rig.sweep;
        s.watch = Some(BandWatch::new(false));
        let (lo, hi) = (s.mon.lo, s.mon.hi);
        self.rig.engine.send(Command::SetFrequency { hz: (lo + hi) / 2.0 });
        self.rig.view.center = 0.0;
        self.activity_live_start(lo, hi);
    }

    /// The sweep stopped (Stop, an error, or a signal clicked to tune to): the watch ends with
    /// it, or starts again if a new sweep was waiting for the radio.
    pub(crate) fn monitor_sweep_ended(&mut self, again: bool) {
        if self.rig.sweep.watch.as_ref().is_some_and(|w| w.swept) {
            self.rig.sweep.watch = None;
        }
        if again && self.rig.sweep.open {
            self.monitor_toggle();
        }
    }

    /// A short tone (hot/cold for Tune radio, and the band monitor's alert); nothing without sound output.
    pub(crate) fn sweep_beep(&mut self, pitch: f32, secs: f32) {
        if !self.audio_enabled {
            return;
        }
        let rate = sdr_ch_radio::AUDIO_RATE as f32;
        let s = &mut self.rig.sweep;
        if s.beep.is_none() {
            s.beep = sdr_audio::start(rate as u32, 1.0, self.audio_output.as_deref()).ok();
        }
        let Some((_, p)) = &mut s.beep else { return };
        push_tone(p, pitch, secs);
    }

    /// Plays a short piece of sound (at the audio rate), through the same output as the beeps.
    pub(crate) fn play_clip(&mut self, audio: &[f32]) {
        if !self.audio_enabled {
            return;
        }
        let s = &mut self.rig.sweep;
        if s.beep.is_none() {
            s.beep = sdr_audio::start(sdr_ch_radio::AUDIO_RATE as u32, 1.0, self.audio_output.as_deref()).ok();
        }
        let Some((_, p)) = &mut s.beep else { return };
        for &v in audio.iter().take(p.slots() / 2) {
            _ = p.push(v);
            _ = p.push(v);
        }
    }

    /// Every spectrum frame: Tune radio's level, and the band monitor.
    pub(crate) fn sweep_feed(&mut self, center: f64, rate: f64, db: &[f32]) {
        let s = &mut self.rig.sweep;
        if (s.find.is_none() && s.watch.is_none()) || db.is_empty() {
            return;
        }
        let n = db.len();
        let bin = |hz: f64| (((hz - center) / rate + 0.5) * n as f64).clamp(0.0, n as f64) as usize;
        let floor = noise_floor(db);
        // Leave out the radio's DC spike in the middle of a live spectrum; a sweep's middle is a real channel.
        let swept = s.watch.as_ref().is_some_and(|w| w.swept);
        // `hi` may be past the spectrum (a frequency off its edge): clamp it.
        let peak = |lo: usize, hi: usize| (lo..hi.min(n)).filter(|k| swept || k.abs_diff(n / 2) > 3).max_by(|&a, &b| db[a].total_cmp(&db[b]));
        if let Some(hz) = s.find {
            let k = peak(bin(hz - 10e3), bin(hz + 10e3) + 1);
            s.find_level = k.map(|k| (db[k], floor));
        }
        let mut alert = None;
        if let Some(w) = &mut s.watch {
            let (lo, hi, step) = (s.mon.lo, s.mon.hi, s.mon.ch_hz);
            let kind = s.cat.kind(&s.mon.kind).clone();
            let now = unix_now();
            // Each channel the radio covers: its strongest bin.
            let (a, b) = (lo.max(center - rate / 2.0), hi.min(center + rate / 2.0));
            let (first, last) = (((a - lo) / step).ceil() as i64, ((b - lo) / step).floor() as i64 - 1);
            let bin_hz = rate / n as f64;
            let mut best: Option<(f64, f32)> = None;
            for c in (first..=last).filter(|_| now - w.started >= 2.0) {
                let f = lo + c as f64 * step;
                let (k0, k1) = (bin(f), bin(f + step).max(bin(f) + 1));
                if peak(k0, k1).is_some() {
                    // A signal of another kind counts as no signal on this channel.
                    let above = level(&db[k0..k1], floor, bin_hz, &kind);
                    if above > HEARD_DB || w.channels.contains_key(&c) {
                        w.channels.entry(c).or_default().add(now, above);
                    }
                    if above > 0.0 && best.is_none_or(|b| above > b.1) {
                        best = Some((f + step / 2.0, above));
                    }
                }
            }
            if now - w.started >= 2.0 {
                let above = best.map_or(0.0, |b| b.1);
                w.history.add(now, floor + above, above > HEARD_DB);
                w.strongest = best;
                if let Some(rise) = w.rule.check(&w.history) {
                    w.alerts += 1;
                    alert = Some(rise);
                }
            }
        }
        if self.rig.sweep.watch.as_ref().is_some_and(|w| !w.swept) {
            self.activity_live(center, rate, db);
        }
        if let Some(rise) = alert {
            let at = self.rig.sweep.watch.as_ref().and_then(|w| w.strongest).map_or(String::new(), |(hz, _)| format!(" on {:.4} MHz", hz / 1e6));
            let kind = &self.rig.sweep.cat.kind(&self.rig.sweep.mon.kind).name;
            let what = if kind == "Any signal" { "A transmitter".to_string() } else { format!("A {kind} transmitter") };
            self.toast(format!("🚨  {what} is getting closer{at}: {rise:.0} dB stronger within a minute"), false);
            self.sweep_beep(1200.0, 0.4);
            // Also outside the app (not in tests, which run without sound).
            if self.audio_enabled {
                system_notice(&format!("{what} is getting closer"), &format!("{rise:.0} dB stronger within a minute{at}"));
                self.ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
            }
        }
    }

    /// Polls the sweep (also while the tab is closed or in the background, so the radio comes
    /// back). Draws nothing.
    pub(crate) fn sweep_poll(&mut self) {
        let mut done = None;
        let s = &mut self.rig.sweep;
        let mut found = false;
        if let Some((_, rx)) = &s.run {
            loop {
                match rx.try_recv() {
                    Ok(Msg::Found(c, step, p)) => {
                        s.found.apply(*c);
                        (s.step, s.progress, found) = (step, p, true);
                    }
                    Ok(Msg::Skipped(why)) => s.skipped.push(why),
                    Ok(Msg::Done(err)) => {
                        done = Some(err);
                        break;
                    }
                    // The engine has the job until it sends Done: gone without it means a panic (the engine reported it).
                    Err(TryRecvError::Disconnected) => {
                        done = Some(Some("The sweep stopped.".into()));
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if found {
            // Related signals and spurs; swept band by band, so no single radio centre, but each band's tuning step.
            let rate = self.rig.rate;
            let steps: Vec<(f64, f64, f64)> = BANDS.iter().filter_map(|&(_, lo, hi)| Some((lo, hi, tuning_step(&SweepConfig::new(lo, hi, 512), rate)?))).collect();
            let sigs: Vec<(f64, f64, f32)> = s.found.signals.iter().map(|x| (x.center_hz(), x.width_hz(), x.peak_db)).collect();
            s.rel = relate(&sigs, None, &steps);
            s.names = (0..sigs.len()).map(|i| s.found.name(i)).collect();
        }
        if let Some(err) = done {
            let s = &mut self.rig.sweep;
            (s.run, s.error) = (None, err);
            s.step = "Done".into();
            // Licences and Signal ID read downloaded databases (desktop only).
            #[cfg(not(target_arch = "wasm32"))]
            {
            let f = &self.rig.sweep.found;
            let look: Vec<(usize, f64)> = (0..f.signals.len()).filter(|&i| !f.name(i).normal).map(|i| (i, f.signals[i].center_hz())).collect();
            // Signal ID reads the downloaded database (tests point it at a fixture, never the user's).
            let sigid = self.audio_enabled || self.sigid.home.is_some();
            for (i, hz) in look {
                if let Some(l) = self.licences_at(hz, 12.5e3, 1).first() {
                    self.rig.sweep.licensed.insert(i, l.summary());
                }
                let width = self.rig.sweep.found.signals[i].width_hz();
                if sigid && let Some(m) = self.sigid_matches(hz, &serde_json::json!({ "occupied_bw_hz": width }), 1).and_then(|v| v.into_iter().next()) {
                    self.rig.sweep.sigid.insert(i, m.0);
                }
            }
            }
            let swept = self.rig.sweep.found.passes.iter().any(|&p| p > 0);
            if std::mem::take(&mut self.rig.sweep.save_when_done) && swept {
                self.save_normal();
            }
            if let Some(hz) = self.rig.sweep.tune.take() {
                self.tune_centred(hz);
            }
        }
    }

    /// Polls the sweep and shows the tab.
    pub(crate) fn sweep_frame(&mut self, ctx: &egui::Context) {
        self.sweep_poll();
        let s = &self.rig.sweep;
        if let (Some(_), true, Some((level, floor))) = (s.find, s.find_beep, s.find_level)
            && self.now - s.last_beep >= 0.5
        {
            // Hot/cold: the closer (stronger), the higher the beep.
            self.rig.sweep.last_beep = self.now;
            self.sweep_beep(300.0 + 25.0 * (level - floor).clamp(0.0, 60.0), 0.12);
        }
        self.monitor_frame();
        if !self.rig.sweep.open {
            self.stop_room_sweep();
            self.rig.sweep.find = None;
            #[cfg(not(target_arch = "wasm32"))]
            self.tempest_stop();
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "sweep", "🛡  Survey", &mut open, [900.0, 700.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.sweep_body(ui));
        });
        self.rig.sweep.open = open;
        if self.rig.sweep.find.is_some() || self.rig.sweep.watch.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn sweep_body(&mut self, ui: &mut egui::Ui) {
        let running = self.rig.sweep.run.is_some();
        theme::page(ui, "Survey", "Find what transmits around you: in this room, at a place, on a band or from this computer.", "Receive only: levels, frequencies and kinds. Nothing is decoded and no device identities are kept. A job keeps running (♦) whichever tab is shown.");
        // Inner tabs; ♦ marks the one whose job runs (jobs keep running whichever is shown).
        let comparing = running && self.rig.sweep.compare.is_some();
        #[cfg(not(target_arch = "wasm32"))]
        let computer = self.emissions_running();
        #[cfg(target_arch = "wasm32")]
        let computer = false;
        let busy = [running && !comparing, comparing || self.rig.sweep.save_when_done, self.rig.sweep.watch.is_some(), computer];
        let tips = [
            "Sweep this room for bugs, trackers and video senders",
            "Save a place's normal radio picture, then compare with it later",
            "Watch one band, Bluetooth or Wi-Fi and see what gets closer",
            "Find what this computer, its screen or its keyboard gives off",
        ];
        // The browser cannot see this computer's own emissions.
        let n = if cfg!(target_arch = "wasm32") { 3 } else { 4 };
        let names: Vec<String> = ["🔎 Room", "📌 Places", "📶 Band monitor", "💻 This computer"].iter().zip(busy).map(|(name, b)| if b { format!("{name} ♦") } else { name.to_string() }).collect();
        let items: Vec<(usize, &str, &str)> = (0..n).map(|k| (k, names[k].as_str(), tips[k])).collect();
        theme::tabs(ui, &mut self.rig.sweep.page, &items);
        match self.rig.sweep.page {
            1 => self.places_page(ui, running),
            2 => self.monitor_body(ui),
            #[cfg(not(target_arch = "wasm32"))]
            3 => self.emissions_section(ui),
            _ => self.room_page(ui, running),
        }
    }

    /// Sweep this room, the meter and the report.
    fn room_page(&mut self, ui: &mut egui::Ui, running: bool) {
        page_intro(ui, "Look for bugs, trackers, video senders and baby monitors in this room.", "Sweeps the bands bugs, phone-network bugs, video senders and baby monitors use, about 5 minutes. The spectrum pauses meanwhile. Strong signals that are odd for their band are listed first, under Look closer.");
        ui.horizontal(|ui| {
            let label = if running { "■  Stop the sweep" } else { "🔎  Sweep this room" };
            let can = running || (self.rig.device.is_some() && self.narrow().is_none());
            let why = if self.narrow().is_some() { super::scan::NARROW_TIP } else { "Open a radio (or the demo) first" };
            if ui.add_enabled(can, primary(label, running)).on_disabled_hover_text(why).clicked() {
                if running { self.stop_room_sweep() } else { self.rig.sweep.compare = None; self.start_room_sweep() }
            }
            if !running {
                let note = if self.rig.device.is_none() { "Open a radio (or the demo) first" } else { "About 5 minutes" };
                ui.label(RichText::new(note).small().color(theme::TEXT_DIM));
            }
        });
        theme::more(ui, "sweep settings", |ui| {
            let mut bt = !self.rig.sweep.no_bluetooth;
            if ui.checkbox(&mut bt, "Also look for Bluetooth trackers (AirTag, Tile, SmartTag)").on_hover_text("Uses this computer's Bluetooth. Kinds and counts only, never addresses.").changed() {
                self.rig.sweep.no_bluetooth = !bt;
            }
        });
        self.find_view(ui);
        self.report(ui);
    }

    /// A place's normal: save it, compare with it, and the comparison.
    fn places_page(&mut self, ui: &mut egui::Ui, running: bool) {
        if self.rig.sweep.place.is_empty() {
            self.rig.sweep.place = "Home".into();
        }
        if self.rig.sweep.places.is_none() {
            let v = self.places().list().into_iter().filter_map(|n| n.strip_suffix(".json").map(str::to_string)).collect();
            self.rig.sweep.places = Some(v);
        }
        page_intro(ui, "Save how a place normally looks, then check later for anything new or stronger.", "A place's normal is its radio picture: levels per 100 kHz, the signals and Bluetooth kinds, kept in the settings folder. No addresses, no content. Comparing sweeps again and lists what is new or 10 dB stronger.");
        ui.horizontal(|ui| {
            let s = &mut self.rig.sweep;
            ui.label("Place");
            ui.add(egui::TextEdit::singleline(&mut s.place).desired_width(160.0));
            egui::ComboBox::from_id_salt("sweep_places").selected_text("Saved places").show_ui(ui, |ui| {
                for p in s.places.iter().flatten() {
                    if ui.selectable_label(s.place == *p, p).clicked() {
                        s.place = p.clone();
                    }
                }
            });
        });
        // Comparing is the main step once this place has a normal; saving one comes first.
        let saved = self.rig.sweep.places.iter().flatten().any(|p| *p == file_name(&self.rig.sweep.place));
        ui.horizontal(|ui| {
            let save = egui::Button::new(RichText::new("📌  Save as normal for this place").size(15.0)).min_size(Vec2::new(240.0, 30.0));
            let save = if saved { save } else { save.fill(theme::ACCENT.linear_multiply(0.5)) };
            if ui.add(save).on_hover_text("Saves the last sweep (or sweeps first) as this place's normal RF picture: levels per 100 kHz, the signals and Bluetooth kinds. No addresses, no content.").clicked() {
                self.save_normal();
            }
            if running {
                if ui.add(primary("■  Stop the sweep", true)).clicked() {
                    self.stop_room_sweep();
                }
            } else {
                let compare = egui::Button::new(RichText::new("Compare with normal").size(15.0)).min_size(Vec2::new(200.0, 30.0));
                let compare = if saved { compare.fill(theme::ACCENT.linear_multiply(0.5)) } else { compare };
                if ui.add(compare).on_hover_text("Sweeps again and lists what is new or 10 dB stronger than this place's normal").clicked() {
                    self.compare_normal();
                }
            }
        });
        if self.rig.sweep.save_when_done {
            ui.label(RichText::new(format!("Will be saved as normal for {} when the sweep ends.", self.rig.sweep.place)).small().color(theme::WARN));
        } else if !saved && !running {
            ui.label(RichText::new(format!("{} has no normal yet: save one here first.", self.rig.sweep.place)).small().color(theme::TEXT_DIM));
        }
        self.find_view(ui);
        self.report(ui);
    }

    /// The band monitor (a page of the Survey tab); closing the tab stops the watch.
    fn monitor_frame(&mut self) {
        if self.rig.sweep.open {
            #[cfg(not(target_arch = "wasm32"))]
            self.devmon_poll();
        } else {
            if self.rig.sweep.watch.is_some() {
                self.monitor_toggle();
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.rig.sweep.dev = None;
            }
        }
    }

    fn monitor_body(&mut self, ui: &mut egui::Ui) {
        page_intro(ui, "Watch a band, Bluetooth or Wi-Fi and see which transmitters get closer. Signal strength only: no content and no identities.", "Radio detectors may be restricted in some countries; follow local law. Watches every channel of a band, or every Bluetooth device or Wi-Fi channel, at once, and logs each signal. A signal's strength shows roughly how close its transmitter is: a rising one is getting closer. For TETRA, watch the uplink, where handsets and vehicle radios send; the base stations on the downlink stay constant.");
        #[cfg(not(target_arch = "wasm32"))]
        {
            use super::devmon::Source;
            let before = self.rig.sweep.mon_source;
            let s = &mut self.rig.sweep;
            ui.horizontal(|ui| {
                ui.label("Listen with");
                ui.selectable_value(&mut s.mon_source, Source::Radio, "Radio (a frequency band)");
                ui.selectable_value(&mut s.mon_source, Source::Bluetooth, "This computer's Bluetooth");
                ui.selectable_value(&mut s.mon_source, Source::Wifi, if cfg!(target_os = "macos") { "Wi-Fi (nearby networks)" } else { "Wi-Fi (monitor-mode dongle)" });
            });
            if s.mon_source != before {
                // Switching stops what was watched; the new source starts with its button.
                s.dev = None;
                if s.watch.is_some() {
                    self.monitor_toggle();
                }
            }
            if self.rig.sweep.mon_source != Source::Radio {
                self.devmon_body(ui);
                return;
            }
        }
        let on = self.rig.sweep.watch.is_some() || self.hunt_listening();
        ui.horizontal_wrapped(|ui| {
            let label = if on { "Stop watching" } else { "▶  Start watching" };
            if ui.add(primary(label, on)).on_hover_text("Tunes the radio to the band (or sweeps it, if it is wider than the radio sees at once), lists each channel's strength, logs each signal and alerts when the strongest one gets 10 dB stronger within a minute. Stops any other monitor (Room sweep, Bluetooth/Wi-Fi) and decoder.").clicked() {
                if let Some(h) = self.rig.activity.hunt.as_mut().filter(|_| !on) {
                    h.restart();
                }
                self.monitor_toggle();
            }
            self.monitor_status(ui);
        });
        self.monitor_catalogue();
        if self.channels.all.is_empty() {
            self.reload_channels();
        }
        // Channel ranges in the channel lists (from_mhz … to_mhz in steps) can be watched as bands.
        let ranges: Vec<Monitor> = self.channels.all.iter().filter_map(Monitor::from_range).collect();
        let s = &mut self.rig.sweep;
        let before = s.mon.clone();
        egui::Grid::new("monitor_cfg").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Band");
            egui::ComboBox::from_id_salt("monitor_band").selected_text(s.mon.name()).width(380.0).height(600.0).show_ui(ui, |ui| {
                for (i, b) in s.cat.bands.iter().enumerate() {
                    if i == 0 || s.cat.bands[i - 1].group != b.group {
                        ui.label(RichText::new(&b.group).small().strong().color(theme::TEXT_DIM));
                    }
                    if ui.selectable_label(s.mon.band.as_deref() == Some(b.name.as_str()), &b.name).clicked() {
                        s.mon = Monitor::from(b);
                    }
                }
                if !ranges.is_empty() {
                    ui.label(RichText::new("Channel ranges from your channel lists").small().strong().color(theme::TEXT_DIM));
                }
                for m in ranges {
                    if ui.selectable_label(s.mon.band == m.band, m.name()).clicked() {
                        s.mon = m;
                    }
                }
                ui.separator();
                if ui.selectable_label(s.mon.band.is_none(), "Your own range").clicked() {
                    s.mon.band = None;
                }
            });
            ui.end_row();
            // A preset's range is in its name: the numbers show for your own range only.
            if s.mon.band.is_none() {
                ui.label("Range");
                ui.horizontal(|ui| {
                    let (mut lo, mut hi) = (s.mon.lo / 1e6, s.mon.hi / 1e6);
                    ui.add(egui::DragValue::new(&mut lo).range(0.1..=6000.0).speed(0.01).suffix(" MHz").max_decimals(4));
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut hi).range(0.1..=6000.0).speed(0.01).suffix(" MHz").max_decimals(4));
                    (s.mon.lo, s.mon.hi) = (lo.min(hi) * 1e6, (hi.max(lo) * 1e6).max(lo.min(hi) * 1e6 + 1e3));
                });
                ui.end_row();
            }
        });
        let mut edit = false;
        theme::more(ui, "monitor settings", |ui| {
            egui::Grid::new("monitor_more").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("Channel width");
                let mut khz = s.mon.ch_hz / 1e3;
                ui.add(egui::DragValue::new(&mut khz).range(0.1..=2000.0).speed(0.05).suffix(" kHz").max_decimals(3))
                    .on_hover_text("Channel width: 3 kHz for SSB, 6.25, 8.33, 12.5 or 25 kHz for voice, 125 kHz for LoRa; one bar per channel.");
                // At most 5000 bars.
                s.mon.ch_hz = (khz * 1e3).max((s.mon.hi - s.mon.lo) / 5000.0);
                ui.end_row();
                ui.label("Signals that count");
                egui::ComboBox::from_id_salt("monitor_protocol").selected_text(s.cat.kind(&s.mon.kind).name.clone()).width(380.0).height(500.0).show_ui(ui, |ui| {
                    for k in &s.cat.kinds {
                        ui.selectable_value(&mut s.mon.kind, k.name.clone(), &k.name).on_hover_text(&k.about);
                    }
                });
                ui.end_row();
            });
            ui.label(RichText::new(&s.cat.kind(&s.mon.kind).about).small().color(theme::TEXT_DIM));
            ui.horizontal(|ui| {
                // The browser has no settings folder.
                edit = !cfg!(target_arch = "wasm32") && ui.small_button("✏  My bands…").on_hover_text("Add or change bands in monitor-bands.json (and signal kinds in signal-kinds.json) in the settings folder; an entry with a built-in name replaces it. Read again when saved.").clicked();
                if let Some(e) = &s.cat.err {
                    ui.label(RichText::new(format!("⚠ {e}: using the built-in list")).small().color(theme::WARN));
                }
            });
        });
        let kind = s.cat.kind(&s.mon.kind);
        let bin_hz = self.rig.rate / self.rig.fft_size.max(1) as f64;
        if kind.min_hz > 0.0 && kind.min_hz < 3.0 * bin_hz {
            ui.label(RichText::new(format!("The spectrum's bins are {:.0} Hz wide here, too coarse to judge a signal this narrow: some will be missed.", bin_hz)).small().color(theme::WARN));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if edit {
            self.edit_monitor_bands();
        }
        theme::more(ui, "ways to watch (drone links, conversation hunter)", |ui| {
            self.drone_links_controls(ui, on);
            self.hunt_controls(ui, on);
        });
        let s = &mut self.rig.sweep;
        // Another band or kind while watching: start over.
        if on && s.mon != before {
            if let Some(h) = &mut self.rig.activity.hunt {
                h.restart();
            }
            self.monitor_toggle();
            self.monitor_toggle();
        }
        if let Some(note) = self.narrow_sweep_note(self.rig.sweep.mon.lo, self.rig.sweep.mon.hi) {
            ui.add(egui::Label::new(RichText::new(note).small().color(theme::WARN)).wrap());
        }
        self.activity_sync(ui);
        // Live, the log and the watch list: three views of what the monitor hears, one at a time.
        let logged = self.rig.activity.log.len() + self.rig.activity.active.len();
        let log = if logged > 0 { format!("📜 Log ({logged})") } else { "📜 Log".to_string() };
        let watched = self.prefs.watch.items.len();
        let list = if watched > 0 { format!("👁 Watch list ({watched})") } else { "👁 Watch list".to_string() };
        theme::tabs(
            ui,
            &mut self.rig.sweep.mon_tab,
            &[
                (0, "📈 Live", "The band now: the strongest signal's trend and every channel's strength"),
                (1, log.as_str(), "Every signal heard, by channel or newest first, on a timeline or as rings"),
                (2, list.as_str(), "Ranges and channels you watch: busy % trends, a heatmap, alerts and export"),
            ],
        );
        match self.rig.sweep.mon_tab {
            1 => self.activity_log(ui),
            2 => {
                let (from, to) = (self.rig.sweep.mon.lo / 1e6, self.rig.sweep.mon.hi / 1e6);
                self.watch_body(ui, from, to);
            }
            _ => {
                if self.rig.sweep.watch.is_none() && !self.activity_running() {
                    let why = if self.rig.device.is_none() { "Open a radio (or the demo), then press Start watching." } else { "Press Start watching: the band's channels and the strongest signal's trend show here." };
                    ui.label(RichText::new(format!("Not watching yet. {why}")).color(theme::TEXT_DIM));
                }
                self.monitor_view(ui);
                self.monitor_channels(ui);
                self.activity_strip(ui);
            }
        }
    }

    /// The band monitor's status, beside its Start button: what it watches and how much it heard.
    fn monitor_status(&self, ui: &mut egui::Ui) {
        if let Some(w) = &self.rig.sweep.watch {
            let (lo, hi) = (self.rig.sweep.mon.lo, self.rig.sweep.mon.hi);
            let sweep_s = self.rig.activity.sweep_s;
            let how = match (w.swept, sweep_s > 0.0) {
                (true, true) => format!("Sweeping (one pass every {sweep_s:.1} s)"),
                (true, false) => "Sweeping".into(),
                _ => "Watching".into(),
            };
            let mut tip = "Alerts when a transmitter gets 10 dB stronger within a minute.".to_string();
            if w.swept {
                tip += " Wider than the radio sees at once, so it is swept: each hop retunes the radio, so a pass takes a moment; the spectrum line updates hop by hop, the waterfall gets one line per pass; receivers pause until you press Stop, and each channel is measured once per sweep.";
            }
            ui.label(RichText::new(format!("📶  {how}: {:.3}–{:.3} MHz · {} channel(s) heard", lo / 1e6, hi / 1e6, w.channels.len())).color(theme::GOOD)).on_hover_text(tip);
        } else if self.rig.device.is_none() {
            ui.label(RichText::new("Open a radio (or the demo) first.").color(theme::WARN));
        } else if !self.monitor_fits() {
            ui.label(RichText::new("Wider than the radio sees at once: it will be swept.").small().color(theme::TEXT_DIM)).on_hover_text("The spectrum shows the band one sweep at a time, and receivers pause while it runs.");
        }
    }

    /// Every channel of the band as a bar: strength now (dB above the noise), the peak as a
    /// tick, red when rising. Hover a bar for its details.
    fn monitor_channels(&mut self, ui: &mut egui::Ui) {
        let (center, rate) = (self.rig.center_hz, self.rig.rate);
        let s = &self.rig.sweep;
        let Some(w) = &s.watch else { return };
        let (lo, hi, step) = (s.mon.lo, s.mon.hi, s.mon.ch_hz);
        let now = unix_now();
        let n = ((hi - lo) / step).round() as usize;
        if !theme::fold(ui, "Channels", "Each channel's strength now (dB above the noise), its peak as a tick, red when rising. Hover a bar for its details.") {
            return;
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 180.0), egui::Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Channel strengths"));
        let plot = egui::Rect::from_min_max(rect.min + Vec2::new(34.0, 4.0), rect.max - Vec2::new(0.0, 18.0));
        let p = ui.painter();
        p.rect_filled(plot, 0.0, egui::Color32::BLACK);
        let bw = plot.width() / n as f32;
        let x = |c: usize| plot.left() + c as f32 * bw;
        let y = |db: f32| plot.bottom() - (db / 50.0).clamp(0.0, 1.0) * plot.height();
        let font = egui::FontId::proportional(10.0);
        for db in [0.0, 25.0, 50.0] {
            p.text(egui::pos2(plot.left() - 4.0, y(db)), egui::Align2::RIGHT_CENTER, format!("{db:.0} dB"), font.clone(), *theme::TEXT_DIM);
        }
        // Parts of the band the radio does not cover now (a sweep covers it all).
        let (a, b) = if w.swept { (lo, hi) } else { (lo.max(center - rate / 2.0), hi.min(center + rate / 2.0)) };
        for (from, to) in [(lo, a), (b, hi)] {
            if to > from {
                let r = egui::Rect::from_x_y_ranges(plot.left() + ((from - lo) / (hi - lo)) as f32 * plot.width()..=plot.left() + ((to - lo) / (hi - lo)) as f32 * plot.width(), plot.y_range());
                p.rect_filled(r, 0.0, theme::PANEL);
                p.text(r.center(), egui::Align2::CENTER_CENTER, "not covered", font.clone(), *theme::TEXT_FAINT);
            }
        }
        for (&c, ch) in &w.channels {
            let Ok(i) = usize::try_from(c) else { continue };
            if i >= n {
                continue;
            }
            let rising = ch.trend(now).is_some_and(|d| d >= 3.0);
            let col = if rising || ch.level > 30.0 { theme::BAD } else if ch.level > 15.0 { theme::WARN } else { theme::GOOD };
            // A 1 px black gap separates neighbours.
            let r = egui::Rect::from_min_max(egui::pos2(x(i), y(ch.level)), egui::pos2(x(i + 1) - 1.0, plot.bottom()));
            p.rect_filled(r, 0.0, col);
            p.line_segment([egui::pos2(x(i), y(ch.peak)), egui::pos2(x(i + 1) - 1.0, y(ch.peak))], egui::Stroke::new(1.5, theme::TEXT_DIM));
        }
        // MHz labels under the plot.
        let tick = [0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0].into_iter().find(|t| (hi - lo) / 1e6 / t <= 10.0).unwrap_or(10.0);
        let decimals = if tick < 0.1 { 3 } else if tick < 1.0 { 2 } else { 0 };
        let mut k = (lo / 1e6 / tick).ceil();
        while k * tick * 1e6 <= hi {
            let f = k * tick;
            let fx = plot.left() + ((f * 1e6 - lo) / (hi - lo)) as f32 * plot.width();
            p.line_segment([egui::pos2(fx, plot.bottom()), egui::pos2(fx, plot.bottom() + 3.0)], egui::Stroke::new(1.0, theme::TEXT_DIM));
            p.text(egui::pos2(fx, plot.bottom() + 4.0), egui::Align2::CENTER_TOP, format!("{f:.decimals$} MHz"), font.clone(), *theme::TEXT_DIM);
            k += 1.0;
        }
        if let Some(pos) = resp.hover_pos().filter(|q| plot.contains(*q)) {
            let i = ((pos.x - plot.left()) / bw) as i64;
            let fc = lo + (i as f64 + 0.5) * step;
            p.rect_stroke(egui::Rect::from_min_max(egui::pos2(x(i as usize), plot.top()), egui::pos2(x(i as usize + 1) - 1.0, plot.bottom())), 0.0, egui::Stroke::new(1.0, theme::ACCENT), egui::StrokeKind::Inside);
            let text = match w.channels.get(&i) {
                Some(ch) => {
                    let trend = match ch.trend(now) {
                        Some(d) if d >= 3.0 => format!("⬆ rising {d:+.0} dB"),
                        Some(d) if d <= -3.0 => format!("⬇ falling {d:.0} dB"),
                        Some(_) => "➡ steady".into(),
                        None => "trend in a few seconds".into(),
                    };
                    let ago = now - ch.heard;
                    let heard = if ago < 2.0 { "now".into() } else if ago < 60.0 { format!("{ago:.0} s ago") } else { format!("{:.0} min ago", ago / 60.0) };
                    format!("{:.4} MHz\nNow {:.0} dB above the noise · peak {:.0} dB\n{trend} · last heard {heard}", fc / 1e6, ch.level, ch.peak)
                }
                None => format!("{:.4} MHz\nNothing heard yet", fc / 1e6),
            };
            resp.on_hover_text_at_pointer(text);
        }
    }

    fn monitor_view(&mut self, ui: &mut egui::Ui) {
        let (center, rate) = (self.rig.center_hz, self.rig.rate);
        let s = &self.rig.sweep;
        let Some(w) = &s.watch else { return };
        let (lo, hi) = (s.mon.lo, s.mon.hi);
        let (a, b) = (lo.max(center - rate / 2.0), hi.min(center + rate / 2.0));
        if !w.swept && b - a < hi - lo {
            ui.label(RichText::new(format!("At this sample rate the radio covers {:.2}–{:.2} MHz of the band.", a / 1e6, b / 1e6)).small().color(theme::WARN));
        }
        let arrow = match change_db(&w.history, 10.0) {
            Some(d) if d >= 3.0 => ("⬆  stronger", theme::BAD),
            Some(d) if d <= -3.0 => ("⬇  weaker", theme::GOOD),
            Some(_) => ("➡  steady", theme::TEXT),
            None => ("listening…", theme::TEXT_DIM),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(arrow.0).size(20.0).color(arrow.1));
            if let Some((hz, above)) = w.strongest {
                ui.label(RichText::new(format!("strongest {:.4} MHz, {above:.0} dB above the noise", hz / 1e6)).monospace());
            }
            if w.alerts > 0 {
                ui.label(RichText::new(format!("{} alert(s)", w.alerts)).color(theme::WARN));
            }
        });
        // Strength over the last two minutes (smoothed 1 s peaks), newest right.
        let pts = smoothed(&w.history);
        let pts = &pts[pts.len().saturating_sub(120)..];
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 80.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 0.0, theme::PANEL);
        if let (Some(lo), Some(hi)) = (pts.iter().map(|x| x.1).reduce(f32::min), pts.iter().map(|x| x.1).reduce(f32::max)) {
            let span = (hi - lo).max(10.0);
            let line = pts.iter().enumerate().map(|(i, x)| {
                egui::pos2(rect.right() - (pts.len() - 1 - i) as f32 * rect.width() / 120.0, rect.bottom() - (x.1 - lo) / span * rect.height())
            });
            p.add(egui::Shape::line(line.collect(), egui::Stroke::new(1.5, theme::ACCENT)));
            let font = egui::FontId::proportional(10.0);
            p.text(rect.left_top() + Vec2::new(3.0, 2.0), egui::Align2::LEFT_TOP, format!("{:.0} dB", lo + span), font.clone(), *theme::TEXT_DIM);
            p.text(rect.left_bottom() + Vec2::new(3.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{lo:.0} dB · last 2 minutes"), font, *theme::TEXT_DIM);
        }
    }

    fn find_view(&mut self, ui: &mut egui::Ui) {
        let Some(hz) = self.rig.sweep.find else { return };
        if !theme::fold(ui, "Tuned to", "Walk around with the radio: the bar shows how strong the signal is here") {
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{:.4} MHz", hz / 1e6)).size(18.0).monospace());
            ui.checkbox(&mut self.rig.sweep.find_beep, "🔊  Beep, higher when stronger");
            if ui.button("🗙  Close").clicked() {
                self.rig.sweep.find = None;
            }
        });
        let above = self.rig.sweep.find_level.map(|(l, f)| l - f);
        let text = above.map_or("waiting for the radio…".into(), |a| format!("{a:.0} dB above the noise"));
        ui.add(egui::ProgressBar::new(above.unwrap_or(0.0).clamp(0.0, 60.0) / 60.0).desired_height(30.0).text(RichText::new(text).size(16.0)));
        ui.label(RichText::new("Walk around slowly: the bar grows (and the beep, if ticked, rises) as you get closer. Lower the gain when the bar stays full.").small().color(theme::TEXT_DIM));
    }

    fn report(&mut self, ui: &mut egui::Ui) {
        use super::analysis::Ai;
        for a in self.rig.sweep.ai.values_mut() {
            if let Ai::Running(rx) = a
                && let Ok(r) = rx.try_recv()
            {
                *a = Ai::Done(r);
            }
        }
        let ai_cfg = self.ai_ready().then(|| self.ai_config());
        let mut ask: Option<(String, serde_json::Value, f64)> = None;
        let s = &self.rig.sweep;
        if s.run.is_none() && s.found.passes.iter().all(|&p| p == 0) && s.error.is_none() {
            return;
        }
        if !theme::fold(ui, "Report", "What the sweep found: odd signals to look closer at first, then the rest by service") {
            return;
        }
        if s.run.is_some() {
            ui.add(egui::ProgressBar::new(s.progress).text(s.step.as_str()));
        }
        if let Some(e) = &s.error {
            ui.colored_label(theme::BAD, e);
        }
        for why in &s.skipped {
            ui.label(RichText::new(format!("Not swept: {why}")).small().color(theme::TEXT_DIM));
        }
        let bt = self.bt_counts();
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.rig.sweep.rings, false, "List");
            ui.selectable_value(&mut self.rig.sweep.rings, true, "Rings").on_hover_text("Each signal as a dot: the stronger, the nearer the centre; its angle is its frequency");
        });
        let (known_n, pinned_n) = (self.prefs.known_signals.len(), self.prefs.pinned_signals.len());
        let (mut forget, mut unpin) = (false, false);
        theme::more(ui, "filters", |ui| {
            (forget, unpin) = self.rig.sweep.filters.bar(
                ui,
                unix_now(),
                (known_n, pinned_n),
                10.0,
                "Leave out signals less than this many dB above the noise",
                "Only signals that appeared during the sweep, or, when comparing, those new since the place's normal",
            );
        });
        if forget {
            self.prefs.known_signals.clear();
        }
        if unpin {
            self.prefs.pinned_signals.clear();
        }
        let s = &self.rig.sweep;
        let mut find = None;
        let mut close: Option<String> = None;
        let (mut pin, mut hide) = (None, None);
        let (known, pins) = (&self.prefs.known_signals, &self.prefs.pinned_signals);
        // The report's resolution: a known or pinned signal is one within 100 kHz.
        let pinned = |i: usize| near(pins, s.found.signals[i].center_hz(), KNOWN_HZ);
        // One signal per row: its frequency, what it probably is (`what`, then `why` it stands out,
        // quieter), how strong in words, then its actions on the right; `full` holds every detail, on
        // hover and as its accessibility label. `kids` ("1 harmonic") adds a toggle that shows its
        // related signals. Returns whether they show.
        let mut row = |ui: &mut egui::Ui, i: usize, (what, why, full): (String, String, String), kids: String, odd: bool| {
            let x = &s.found.signals[i];
            let key = format!("{:.4}", x.center_hz() / 1e6);
            let id = egui::Id::unique(("sweep_related", &key));
            let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(cfg) = &ai_cfg
                        && !matches!(s.ai.get(&key), Some(Ai::Running(_) | Ai::Done(Ok(_))))
                        && ui.small_button("✨  Ask the AI").on_hover_text(format!("Ask {} what this could be. Sends only these numbers (frequency, width, strength, why it was flagged), never audio or IQ.", cfg.provider.label())).clicked()
                    {
                        let v = s.found.name(i);
                        let m = serde_json::json!({
                            "source": "a sweep of the user's own room for devices that could be listening or watching (counter-surveillance, receive only); this signal was flagged 'look closer'",
                            "center_mhz": x.center_hz() / 1e6,
                            "width_khz": x.width_hz() / 1e3,
                            "above_noise_db": x.above_db,
                            "why_flagged": v.reasons,
                            "band_service_guess": v.service,
                            "licence_register": s.licensed.get(&i),
                            "signal_id_database_guess": s.sigid.get(&i),
                            "question": "What kind of transmitter is this most likely, is it expected in a home or hotel, and how could the user tell a bug from an ordinary device?",
                        });
                        ask = Some((key.clone(), m, x.center_hz()));
                    }
                    if ui.small_button("Hide as known").on_hover_text("A signal you know (your own router, a local repeater): leave it out of the report from now on").clicked() {
                        hide = Some(x.center_hz());
                    }
                    let pin_r = ui.small_button(if pinned(i) { "📌  Unpin" } else { "📌" }).on_hover_text("Pin it to the top of the report: a pinned signal always shows, whatever the filters");
                    if theme::named(pin_r, if pinned(i) { "Unpin" } else { "Pin to the top" }).clicked() {
                        pin = Some(x.center_hz());
                    }
                    if ui.small_button("🎯  Tune radio").on_hover_text("Stop the sweep, tune the radio there and show a strength meter (a hot/cold beep if you tick it)").clicked() {
                        find = Some(x.center_hz());
                    }
                    if !kids.is_empty() && ui.small_button(format!("{} {kids}", if open { "⏷" } else { "▶" })).on_hover_text("Signals that come from this one (harmonics, mixing products): show or hide them").clicked() {
                        open = !open;
                        ui.data_mut(|d| d.insert_temp(id, open));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        cell(ui, 104.0, |ui| {
                            let r = ui.label(RichText::new(format!("{:.4} MHz", x.center_hz() / 1e6)).monospace().strong()).on_hover_text(&full);
                            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &full));
                        });
                        let w = ui.available_width() - 130.0;
                        cell(ui, w, |ui| {
                            ui.add(egui::Label::new(RichText::new(&what).color(if odd { theme::WARN } else { theme::TEXT })).truncate()).on_hover_text(&full);
                            if !why.is_empty() {
                                ui.add(egui::Label::new(RichText::new(&why).small().color(theme::TEXT_DIM)).truncate()).on_hover_text(&full);
                            }
                        });
                        cell(ui, 122.0, |ui| {
                            ui.label(strength(x.above_db)).on_hover_text("How far it stands above the noise: very strong usually means close by");
                            ui.label(RichText::new(format!("{:.0} dB", x.above_db)).small().color(theme::TEXT_DIM));
                        });
                    });
                });
            });
            match s.ai.get(&key) {
                Some(Ai::Running(_)) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Asking the AI… (only the numbers are sent)").small());
                    });
                }
                Some(Ai::Done(Ok(a))) => {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        if ui.small_button("🗙  Close").clicked() {
                            close = Some(key.clone());
                        }
                        super::analysis::show_answer(ui, a, false);
                    });
                }
                Some(Ai::Done(Err(e))) => _ = ui.horizontal(|ui| {
                    if ui.small_button("🗙").clicked() {
                        close = Some(key.clone());
                    }
                    ui.label(RichText::new(format!("⚠  {e}")).color(theme::BAD));
                }),
                _ => {}
            }
            open
        };
        let line = |i: usize| {
            let x = &s.found.signals[i];
            format!("{:.4} MHz · {:.0} kHz wide · {:.0} dB above the noise", x.center_hz() / 1e6, x.width_hz() / 1e3, x.above_db)
        };
        let sigs: Vec<(f64, f64, f32)> = s.found.signals.iter().map(|x| (x.center_hz(), x.width_hz(), x.peak_db)).collect();
        let fresh: Vec<Verdict>;
        let names = if s.names.len() == sigs.len() {
            &s.names
        } else {
            fresh = (0..sigs.len()).map(|i| s.found.name(i)).collect();
            &fresh
        };
        // Worked out as the sweep reports (`sweep_poll`); none for a sweep that just started.
        let none = vec![None; sigs.len()];
        let rel = if s.rel.len() == sigs.len() { &s.rel } else { &none };
        let related = |k: usize| rel[k].map_or(String::new(), |(p, r)| r.text(|i| sigs[i].0, p));
        let mut kids_of: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (k, r) in rel.iter().enumerate() {
            if let Some((p, _)) = r.filter(|r| r.0 != k) {
                kids_of.entry(p).or_default().push(k);
            }
        }
        let kids = |p: usize| kids_of.get(&p).cloned().unwrap_or_default();
        let kids_text = |p: usize| summary(&kids(p).iter().filter_map(|&k| rel[k].map(|r| r.1)).collect::<Vec<_>>());
        let group = |i: usize| names[i].service.or_else(|| BANDS.iter().nth(s.found.signals[i].band).map(|b| b.0)).unwrap_or("Unknown");
        // Look closer: odd, and not related to another signal or one of the radio's own spurs.
        let flag = |i: usize| if rel[i].is_none() { names[i].rank } else { 0 };
        let above = |i: usize| s.found.signals[i].above_db;
        // Oddest first, then strongest.
        let mut look: Vec<usize> = (0..sigs.len()).filter(|&i| flag(i) > 0).collect();
        look.sort_by(|&a, &b| flag(b).cmp(&flag(a)).then(above(b).total_cmp(&above(a))));
        let text = |i: usize| {
            let mut text = line(i);
            if flag(i) > 0 {
                text += &format!(" · {}", names[i].reasons.join("; "));
            }
            if rel[i].is_some() {
                text += &format!(" · {}", related(i));
            }
            if let Some(l) = s.licensed.get(&i) {
                text += &format!(" · {l}");
            }
            if let Some(g) = s.sigid.get(&i) {
                text += &format!(" · Signal ID: {g}?");
            }
            text
        };
        // What it probably is, in words: a label from its shape, the service its band is for, a
        // suspect band's name, else a Signal ID guess.
        let what = |i: usize| -> String {
            let v = &names[i];
            if let Some(l) = v.reasons.iter().find_map(|r| r.strip_prefix("looks like ")) {
                return format!("Looks like {l}");
            }
            if let Some(service) = v.service {
                return service.to_string();
            }
            match (v.reasons.first(), s.sigid.get(&i)) {
                // Only a suspect band's name comes first with rank 1 and no service.
                (Some(r), _) if v.rank == 1 => r.split(": ").next().unwrap_or(r).to_string(),
                (_, Some(g)) => format!("Maybe {g}"),
                _ => "Unknown signal".into(),
            }
        };
        // Why it stands out (the reasons `what` and the strength column do not already say), its relation, its licence.
        let why = |i: usize| -> String {
            let v = &names[i];
            let mut out: Vec<String> = Vec::new();
            if flag(i) > 0 {
                for (k, r) in v.reasons.iter().enumerate() {
                    if k == 0 && v.service.is_none() && v.rank == 1 {
                        out.extend(r.split_once(": ").map(|(_, rest)| rest.to_string()));
                    } else if !(r.starts_with("looks like ") || r.starts_with("very strong") || r == "unknown kind") {
                        out.push(r.clone());
                    }
                }
            }
            // "Not expected here" says least: the reason after it says it better.
            if out.len() > 1 {
                out.retain(|r| r != "not a service expected here");
            }
            if rel[i].is_some() {
                out.push(related(i));
            }
            out.extend(s.licensed.get(&i).cloned());
            out.join(" · ")
        };
        let changes = s.compare.as_ref().map(|(_, base)| base.compare(&s.found, &bt)).unwrap_or_default();
        if let Some((place, base)) = &s.compare {
            let when = date(base.saved_unix);
            ui.label(RichText::new(format!("Compared with normal for {place}, saved on {when}: {} change(s)", changes.len())).strong());
            diff_strip(ui, base, &s.found);
            for c in changes.iter().filter(|_| !s.rings) {
                match c {
                    Change::New(i) => _ = row(ui, *i, (what(*i), format!("new since normal was saved on {when}"), format!("{} · new since normal was saved on {when}", line(*i))), String::new(), true),
                    Change::Stronger(i, d) => _ = row(ui, *i, (what(*i), format!("{d:.0} dB stronger than normal"), format!("{} · {d:.0} dB stronger than normal", line(*i))), String::new(), true),
                    Change::Bluetooth(kind, n) => _ = ui.label(RichText::new(format!("Bluetooth: {n} × {kind}, more than normal")).color(theme::WARN)),
                }
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                let (text, colour) = if look.is_empty() { ("nothing odd found".to_string(), theme::GOOD) } else { ("odd for their band, oddest first".to_string(), theme::WARN) };
                ui.label(RichText::new(format!("Look closer ({}): {text}", look.len())).strong().color(colour));
                ui.label(RichText::new(format!("{} signal(s) in all", sigs.len())).small().color(theme::TEXT_DIM));
            });
            if ai_cfg.is_none() && !look.is_empty() {
                ui.label(RichText::new("Add an AI key in ☰ › Settings › AI analysis to ask the AI about each signal.").small().color(theme::TEXT_DIM));
            }
        }
        // Filters: pinned signals always show (and first in the list).
        let f = &s.filters;
        let new = |i: usize| if s.compare.is_some() { changes.iter().any(|c| matches!(c, Change::New(k) if *k == i)) } else { names[i].reasons.iter().any(|r| r == "appeared during the sweep") };
        let shown = |i: usize| {
            let x = &s.found.signals[i];
            pinned(i) || f.pass(x.above_db, sweep_continuous(x.passes, s.found.passes[x.band]), new(i), near(known, x.center_hz(), KNOWN_HZ))
        };
        // Parents: signals not related to another (a spur comb's strongest is its own parent).
        let parents: Vec<usize> = (0..sigs.len()).filter(|&i| rel[i].is_none_or(|r| r.0 == i) && shown(i)).collect();
        if s.rings {
            // Rising: stronger than this place's normal.
            let rising: Vec<usize> = changes.iter().filter_map(|c| if let Change::Stronger(i, _) = c { Some(*i) } else { None }).collect();
            let dots: Vec<Dot> = parents
                .iter()
                .map(|&i| {
                    let state = if flag(i) > 0 { DotState::Flagged } else if rel[i].is_none() && names[i].service.is_some() { DotState::Normal } else { DotState::Unknown };
                    let k = kids_text(i);
                    let label = format!("{} · {}{}", line(i), group(i), if k.is_empty() { k } else { format!(" · {k}") });
                    Dot { hz: sigs[i].0, above_db: above(i), state, rising: rising.contains(&i), label }
                })
                .collect();
            // The swept bands span 24 MHz to 2 GHz: a log scale spreads them out.
            if let Some(k) = rings(ui, &dots, 24e6, 2e9, true) {
                find = Some(dots[k].hz);
            }
            ui.label(RichText::new("Nearer the centre = stronger. Green: expected · grey: the radio's own spurs · amber/red: look closer · pulsing ⬆: 10 dB or more stronger than normal. Click a dot to tune there.").small().color(theme::TEXT_DIM));
        } else {
            // Groups by service (else band): those with signals to look closer at first, open; normal ones folded.
            let mut groups: Vec<(&str, Vec<usize>, usize)> = Vec::new();
            for (i, r) in rel.iter().enumerate() {
                let parent = r.is_none_or(|r| r.0 == i);
                // Filtered out, or pinned (shown above the groups).
                if parent && (!shown(i) || pinned(i)) {
                    continue;
                }
                let g = group(i);
                let at = groups.iter().position(|x| x.0 == g).unwrap_or_else(|| {
                    groups.push((g, Vec::new(), 0));
                    groups.len() - 1
                });
                if parent { groups[at].1.push(i) } else { groups[at].2 += 1 }
            }
            groups.retain(|g| !g.1.is_empty());
            let oddest = |g: &[usize]| g.iter().map(|&i| flag(i)).max().unwrap_or(0);
            let strongest = |g: &[usize]| g.iter().map(|&i| above(i)).fold(0.0, f32::max);
            groups.sort_by_key(|g| std::cmp::Reverse((oddest(&g.1), g.0 == "Unknown")));
            // A signal and the signals related to it.
            let mut one = |ui: &mut egui::Ui, i: usize| {
                if row(ui, i, (what(i), why(i), text(i)), kids_text(i), flag(i) > 0) {
                    ui.indent(("sweep_kids", i), |ui| {
                        for k in kids(i) {
                            row(ui, k, (related(k), String::new(), format!("{} · {}", line(k), related(k))), String::new(), false);
                        }
                    });
                }
            };
            let pinned_rows: Vec<usize> = parents.iter().copied().filter(|&i| pinned(i)).collect();
            if !pinned_rows.is_empty() {
                ui.label(RichText::new("📌 Pinned").strong());
                for i in pinned_rows {
                    one(ui, i);
                }
            }
            for (name, mut members, extra) in groups {
                // Name first; then, quieter, how many to look closer at, how many in all and the strongest in words.
                let flagged = members.iter().filter(|&&i| flag(i) > 0).count();
                let top = strongest(&members);
                let mut rest = format!("{} signal{}", members.len(), if members.len() == 1 { "" } else { "s" });
                if flagged > 0 {
                    rest = format!("{flagged} to look closer · {rest}");
                }
                if extra > 0 {
                    rest += &format!(" (+{extra} related)");
                }
                rest += &format!(" · strongest {} ({top:.0} dB above noise)", strength(top));
                let title = if flagged > 0 { format!("⚠ {name}") } else { name.to_string() };
                // Neighbours within 200 kHz fold into one cluster row (3 or more); oddest, then strongest, first.
                members.sort_by(|&a, &b| sigs[a].0.total_cmp(&sigs[b].0));
                let mut items: Vec<Vec<usize>> = Vec::new();
                for i in members {
                    match items.last_mut() {
                        Some(c) if sigs[i].0 - sigs[c[c.len() - 1]].0 <= 200e3 => c.push(i),
                        _ => items.push(vec![i]),
                    }
                }
                let mut items: Vec<Vec<usize>> = items.into_iter().flat_map(|c| if c.len() >= 3 { vec![c] } else { c.into_iter().map(|i| vec![i]).collect() }).collect();
                items.sort_by(|a, b| oddest(b).cmp(&oddest(a)).then(strongest(b).total_cmp(&strongest(a))));
                let head = group_head(ui, &title, if flagged > 0 { theme::WARN } else { theme::TEXT }, &rest);
                egui::CollapsingHeader::new(head).id_salt(("sweep_group", name)).default_open(flagged > 0).show(ui, |ui| {
                    let mut item = |ui: &mut egui::Ui, c: &[usize]| {
                        if let [i] = c {
                            return one(ui, *i);
                        }
                        let flagged = c.iter().filter(|&&i| flag(i) > 0).count();
                        let title = format!("{}{} signals, {:.2}–{:.2} MHz", if flagged > 0 { "⚠ " } else { "" }, c.len(), sigs[c[0]].0 / 1e6, sigs[c[c.len() - 1]].0 / 1e6);
                        let mut rest = format!("strongest {} ({:.0} dB)", strength(strongest(c)), strongest(c));
                        if flagged > 0 {
                            rest = format!("{flagged} to look closer · {rest}");
                        }
                        let head = group_head(ui, &title, if flagged > 0 { theme::WARN } else { theme::TEXT }, &rest);
                        egui::CollapsingHeader::new(head).id_salt(("sweep_cluster", c[0])).show(ui, |ui| {
                            for &i in c {
                                one(ui, i);
                            }
                        });
                    };
                    // The 10 oddest rows; the rest folded.
                    for c in items.iter().take(10) {
                        item(ui, c);
                    }
                    if items.len() > 10 {
                        egui::CollapsingHeader::new(format!("{} more here", items.len() - 10)).id_salt(("sweep_more", name)).show(ui, |ui| {
                            for c in &items[10..] {
                                item(ui, c);
                            }
                        });
                    }
                });
            }
        }
        if !bt.is_empty() {
            let trackers: u32 = bt.iter().filter(|(k, _)| TRACKERS.contains(&k.as_str())).map(|(_, n)| n).sum();
            ui.label(RichText::new(format!("Bluetooth: {} device(s), {trackers} tracker(s)", bt.values().sum::<u32>())).strong().color(if trackers > 0 { theme::WARN } else { theme::TEXT }));
            for (kind, n) in &bt {
                ui.label(RichText::new(format!("{n} × {kind}")).small());
            }
        }
        ui.add_space(6.0);
        theme::more(ui, "about what a sweep cannot tell", |ui| {
            for l in LIMITS {
                ui.label(RichText::new(format!("· {l}")).small().color(theme::TEXT_DIM));
            }
        });
        // Built only when copied, saved or sent.
        let report = || {
            let closer: std::collections::HashSet<usize> = look.iter().copied().collect();
            serde_json::json!({
                "swept_unix": s.started_unix.round(),
                "look_closer": look.iter().map(|&i| {
                    let x = &s.found.signals[i];
                    serde_json::json!({ "mhz": x.center_hz() / 1e6, "width_khz": x.width_hz() / 1e3, "above_noise_db": x.above_db, "reasons": names[i].reasons, "licence": s.licensed.get(&i), "signal_id": s.sigid.get(&i), "group": group(i) })
                }).collect::<Vec<_>>(),
                "normal": s.found.signals.iter().enumerate().filter(|(i, _)| !closer.contains(i)).map(|(i, x)| serde_json::json!({ "mhz": x.center_hz() / 1e6, "service": names[i].service, "group": group(i), "related": rel[i].map(|_| related(i)) })).collect::<Vec<_>>(),
                "bluetooth": bt,
                "limits": LIMITS,
            })
        };
        if let Some(cfg) = &ai_cfg
            && !look.is_empty()
        {
            const KEY: &str = "whole sweep";
            match s.ai.get(KEY) {
                Some(Ai::Running(_)) => _ = ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Asking the AI about the whole sweep…").small());
                }),
                Some(Ai::Done(Ok(a))) => _ = egui::Frame::group(ui.style()).show(ui, |ui| {
                    if ui.small_button("🗙  Close").clicked() {
                        close = Some(KEY.into());
                    }
                    super::analysis::show_answer(ui, a, false)
                }),
                done => {
                    if let Some(Ai::Done(Err(e))) = done {
                        ui.label(RichText::new(format!("⚠  {e}")).color(theme::BAD));
                    }
                    if ui.button("✨  Ask the AI about the whole sweep").on_hover_text(format!("Send {} this report (frequencies, widths, levels, reasons, Bluetooth counts; never audio, IQ or device addresses) for one overall read of the room.", cfg.provider.label())).clicked() {
                        let mut m = report();
                        m["source"] = "a sweep of the user's own room for devices that could be listening or watching (counter-surveillance, receive only)".into();
                        m["question"] = "Taken together, does anything here look like a bug or tracker rather than ordinary devices and neighbours? Which signals should the user check first by tuning the radio to them and walking around with the strength meter, and how? Put the overall read in explanation and the order of checks in next_steps.".into();
                        ask = Some((KEY.into(), m, 0.0));
                    }
                }
            }
        }
        let save = ui
            .horizontal(|ui| {
                ui.label("Report as JSON");
                theme::copy_json_with(ui, report);
                ui.small_button("💾  Save report…").clicked().then(|| serde_json::to_vec_pretty(&report()).unwrap_or_default())
            })
            .inner;
        if let Some(json) = save {
            self.save_as("rustsdr-room-sweep.json", &json);
        }
        if let Some(key) = close {
            self.rig.sweep.ai.remove(&key);
        }
        if let Some(hz) = hide {
            self.prefs.known_signals.push(hz);
        }
        if let Some(hz) = pin {
            toggle_pin(&mut self.prefs.pinned_signals, hz, KNOWN_HZ);
        }
        if forget || unpin || hide.is_some() || pin.is_some() {
            self.save_prefs();
        }
        if let (Some((key, m, hz)), Some(cfg)) = (ask, ai_cfg) {
            self.rig.sweep.ai.insert(key, Ai::Running(crate::platform::ask_ai(ui.ctx(), cfg, hz, m)));
        }
        if let Some(hz) = find {
            // Also stops the room sweep (the radio comes back, then tunes there).
            self.keep_radio_here();
            self.stop_monitors();
            let s = &mut self.rig.sweep;
            (s.find, s.find_level) = (Some(hz), None);
            if s.run.is_some() {
                s.tune = Some(hz);
            } else {
                self.tune_centred(hz);
            }
        }
    }
}


/// A fading tone (`pitch` 0: silence) as stereo frames at the audio rate, as far as the buffer takes it.
pub(crate) fn push_tone(p: &mut sdr_audio::Producer<f32>, pitch: f32, secs: f32) {
    let rate = sdr_ch_radio::AUDIO_RATE as f32;
    let n = ((secs * rate) as usize).min(p.slots() / 2);
    for i in 0..n {
        let t = i as f32 / rate;
        let v = 0.25 * (1.0 - t / secs) * (std::f32::consts::TAU * pitch * t).sin();
        _ = p.push(v);
        _ = p.push(v);
    }
}

#[cfg(test)]
mod tests {
    use super::{level, occupied_hz, Monitor, MonitorCatalogue, HEARD_DB};

    /// The room sweep's band updates reach the page from the browser's radio worker whole.
    #[test]
    fn a_room_sweep_update_crosses_from_the_worker() {
        let now = std::time::SystemTime::now();
        let rows = [sdr_session::sweep::Row { start_hz: 433.8e6, step_hz: 10e3, values: (0..40).map(|i| if i == 12 { -30.0 } else { -90.0 }).collect(), samples: 1, started: now, ended: now }];
        let mut found = sdr_session::roomsweep::Found::default();
        found.add(0, &rows);
        let update = found.update(0, &rows);
        crate::engine::assert_crosses(&super::Msg::Found(Box::new(update), "Pass 1 of 20".into(), 0.1));
        crate::engine::assert_crosses(&super::Msg::Skipped("Band: out of range".into()));
    }

    #[test]
    fn default_is_the_european_tetra_uplink() {
        let m = Monitor::default();
        assert!(m.lo == 380e6 && m.hi == 385e6 && m.kind == "TETRA");
    }

    /// One 25 kHz channel at 976 Hz per bin (4 MS/s, 4096 bins): `width` Hz at -40 dB on a -80 dB floor.
    fn channel(width: f64) -> Vec<f32> {
        (0..26).map(|j| if ((j as f64 - 12.5) * 976.0).abs() < width / 2.0 { -40.0 } else { -80.0 }).collect()
    }

    #[test]
    fn each_kind_counts_its_own_width() {
        let cat = MonitorCatalogue::default();
        let tetra = |w: f64| level(&channel(w), -80.0, 976.0, cat.kind("TETRA")) > 0.0;
        assert!((occupied_hz(&channel(19e3), -40.0, 976.0) - 19e3).abs() < 1.5e3);
        assert!(tetra(19e3), "TETRA, ~19 kHz");
        assert!(!tetra(10e3), "FM or DMR voice, ~10 kHz");
        assert!(!tetra(1e3), "a carrier or spur");
        let kind = |name: &str| cat.kinds.iter().find(|k| k.name == name).unwrap().clone();
        // DMR: the 9 kHz signal yes, TETRA and a carrier no.
        let dmr = |w: f64| level(&channel(w), -80.0, 976.0, &kind("DMR")) > 0.0;
        assert!(dmr(9e3) && !dmr(19e3) && !dmr(1e3));
        // dPMR about 4 kHz; DMR-wide signals do not count.
        assert!(level(&channel(4e3), -80.0, 976.0, &kind("dPMR")) > 0.0 && level(&channel(10e3), -80.0, 976.0, &kind("dPMR")) == 0.0);
        // Any signal: all of them, at their level.
        for w in [1e3, 4e3, 10e3, 19e3] {
            assert!((level(&channel(w), -80.0, 976.0, cat.kind("Any signal")) - 40.0).abs() < 0.1, "{w}");
        }
    }

    /// Plain noise is flat, so it passes the shape test; its level must still stay below heard.
    #[test]
    fn noise_is_not_heard() {
        let cat = MonitorCatalogue::default();
        let mut x = 0x2468_ace1u32;
        let mut noise = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            -80.0 + (x as f32 / u32::MAX as f32 - 0.5) * 16.0
        };
        // 200 noisy channels with ±8 dB bin-to-bin spread: none averages up to heard, whatever counts.
        for _ in 0..200 {
            let ch: Vec<f32> = (0..26).map(|_| noise()).collect();
            for k in &cat.kinds {
                assert!(level(&ch, -80.0, 976.0, k) < HEARD_DB, "{}", k.name);
            }
        }
        assert!((level(&channel(19e3), -80.0, 976.0, cat.kind("TETRA")) - 40.0).abs() < 0.1, "TETRA at its level");
        assert_eq!(level(&channel(10e3), -80.0, 976.0, cat.kind("TETRA")), 0.0, "voice is not TETRA");
    }

    /// A Monitor waiting for the radio (`restart`) never starts by itself once stopped or closed.
    /// Set directly: on the demo radio the pending state lasts under two frames.
    #[test]
    fn stopped_or_closed_monitor_does_not_restart() {
        use crate::app::{App, Options};
        let mut h = egui_kittest::Harness::builder().build_eframe(|cc| App::new(cc, Options { open: None, audio: false }));
        let app = h.state_mut();
        app.rig.activity.restart = true;
        app.stop_monitors();
        assert!(!app.rig.activity.restart, "Stop left the Monitor pending");
        app.rig.activity.restart = true;
        app.rig.sweep.open = false;
        app.activity_frame();
        assert!(!app.rig.activity.restart, "closing the tab left the Monitor pending");
    }
}
