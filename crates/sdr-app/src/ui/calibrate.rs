//! "Calibrate this radio": measure the clock error against a reference and keep the correction
//! for this one dongle (driver + serial), so it is applied whenever that dongle is opened.
//!
//! References: a steady signal whose exact frequency the user knows (a carrier or Morse beacon;
//! an FM station to about ±2 ppm) (works on any radio and band), or a
//! GSM/LTE mast through the cell-scanner card. The known-signal measurement averages the full
//! spectrum for one second at a time and takes the power-weighted centre of the signal above the
//! local noise floor, eight times; the spread of those eight is shown as the uncertainty.
//!
//! Automatic: the radio (borrowed) sweeps 88–108 MHz and every broadcast FM station is measured
//! against its 50 kHz channel.
//!
//! The page is a wizard (choose a reference, measure, save) above the list of every dongle's
//! saved correction, which can be named, edited, copied to the open radio, exported and imported.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use web_time::{Duration, Instant};

/// One-second readings per measurement. An FM station's centre wanders with its audio (several
/// ppm from one second to the next), so it gets more of them than a steady carrier.
const SECONDS: usize = 8;
const SECONDS_FM: usize = 20;

/// A correction kept for one dongle.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Calibration {
    /// The `ppm` device setting to use.
    pub(crate) ppm: i64,
    /// How it was found, e.g. "103.900 MHz FM station, ±0.3 ppm" or "set by hand".
    pub(crate) how: String,
    /// Unix seconds.
    pub(crate) when: u64,
    /// A name of the user's own for the dongle; empty for none (and in older settings).
    #[serde(default)]
    pub(crate) name: String,
}

/// The references, step 1 of the wizard.
#[derive(Default, Clone, Copy, PartialEq)]
enum Way {
    #[default]
    Auto,
    Known,
    Mast,
    Gps,
    Hand,
}

/// Steady references with a published frequency, for "A known station or carrier": (button, MHz, tip).
const KNOWN: &[(&str, f64, &str)] = &[
    ("WWV/WWVH 10 MHz", 10.0, "Time signal carrier on 10.000 MHz (also 5 and 15 MHz). Shortwave: needs direct sampling or an upconverter."),
    ("CHU 7.85 MHz", 7.85, "Time signal carrier on 7.850 MHz (also 3.330 and 14.670 MHz). Shortwave: needs direct sampling or an upconverter."),
];

const MAST: &str = "GSM 900 and LTE masts are accurate to 0.05 ppm. The receiver goes to a GSM channel; if no mast is heard there, tune it to a strong, always-on 200 kHz carrier and start again. Needs a radio that reaches 935–960 MHz (GSM) or the LTE band.";
const GPS: &str = "GPS L1 (1575.42 MHz): satellite clocks are atomic, and once the GPS decoder knows where you are it knows each satellite's Doppler: the rest is this radio's error, the same on every satellite. Needs an active GPS antenna (turn on Antenna power) with a view of the sky, and a radio that reaches 1575 MHz; the first position takes a minute or more.";
const BACK: &str = "◀  Back";

struct Run {
    f_true: f64,
    half: f64,
    /// Linear power summed over this second's frames, and their count.
    acc: Vec<f64>,
    frames: usize,
    /// Spectrum layout the sums belong to.
    center: f64,
    rate: f64,
    second: Instant,
    started: Instant,
    /// ppm seen in each finished second, and how many to take.
    seen: Vec<f64>,
    want: usize,
}

/// The automatic measurement on FM stations, running on a borrowed radio.
struct Auto {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<AutoMsg>,
    /// Share of the band done.
    done: f32,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum AutoMsg {
    Done(f32),
    /// (median ppm, its uncertainty, stations) or why not.
    Result(Result<(f64, f64, usize), String>),
}

#[derive(Default)]
pub(crate) struct Calibrate {
    pub(crate) open: bool,
    freq_mhz: f64,
    /// FM broadcast (±100 kHz) rather than a narrow carrier (±6 kHz).
    wide: bool,
    run: Option<Run>,
    job: Option<Auto>,
    /// The last measurement used this many FM stations.
    auto: Option<usize>,
    /// (ppm seen, spread) of the last measurement, or why it failed.
    result: Option<Result<(f64, f64), String>>,
    /// The reference chosen in step 1, and whether the wizard is past that step.
    way: Way,
    going: bool,
}

impl Calibrate {
    pub(crate) fn set_reference(&mut self, mhz: f64, wide: bool) {
        (self.freq_mhz, self.wide) = (mhz, wide);
    }
    pub(crate) fn result(&self) -> Option<Result<(f64, f64), String>> {
        self.result.clone()
    }
}

/// Power-weighted centre, in Hz from the spectrum centre, of what stands above the floor within
/// `±half` of `off`. `lin` is linear power, bin `i` at `(i − n/2)·rate/n`. `None` if nothing there
/// is at least 6 dB above the floor (the 20th percentile of the bins within `±2·half`).
pub(crate) fn centroid(lin: &[f64], rate: f64, off: f64, half: f64) -> Option<f64> {
    let n = lin.len() as f64;
    let hz = |i: usize| (i as f64 - n / 2.0) * rate / n;
    let near = |i: &usize, w: f64| (hz(*i) - off).abs() <= w;
    let mut ring: Vec<f64> = (0..lin.len())
        .filter(|i| near(i, 2.0 * half))
        .map(|i| lin[i])
        .collect();
    if ring.len() < 5 {
        return None;
    }
    ring.sort_by(f64::total_cmp);
    let floor = ring[ring.len() / 5];
    let (mut w, mut wf, mut peak) = (0.0, 0.0, 0.0f64);
    for i in (0..lin.len()).filter(|i| near(i, half)) {
        let p = (lin[i] - floor).max(0.0);
        w += p;
        wf += p * hz(i);
        peak = peak.max(lin[i]);
    }
    (peak >= 4.0 * floor && w > 0.0).then(|| wf / w)
}

/// Broadcast FM channels sit on a 50 kHz grid (most on 100 kHz). An error under 20 kHz (±200
/// ppm at 100 MHz, far more than any dongle) still names the right channel.
const FM_GRID: f64 = 50e3;

/// Seconds the automatic measurement listens at each step across the FM band: every sample, so
/// a station's audio averages out.
const PER_STEP_S: f64 = 2.0;

/// (channel, ppm) of each FM broadcast station in one sweep row (linear power, value `k` at
/// `start + k·step`, tuned to `center`): something at least 50 kHz wide whose centre stands
/// within 20 kHz of a channel, and the strongest of anything within 150 kHz (a strong station
/// also fills the channels beside it). The zero-IF spike's neighbourhood is left out.
pub(crate) fn fm_stations(lin: &[f32], start: f64, step: f64, center: f64) -> Vec<(f64, f64)> {
    let hz = |i: usize| start + i as f64 * step;
    let (lo, hi) = ((start + 100e3).max(87.5e6), (hz(lin.len().saturating_sub(1)) - 100e3).min(108e6));
    // (channel, centre, power) of each candidate.
    let mut found: Vec<(f64, f64, f64)> = Vec::new();
    let mut g = (lo / FM_GRID).ceil() * FM_GRID;
    while g <= hi {
        let idx = |w: f64| (0..lin.len()).filter(move |&i| (hz(i) - g).abs() <= w);
        let mut ring: Vec<f64> = idx(250e3).map(|i| lin[i] as f64).collect();
        ring.sort_by(f64::total_cmp);
        let floor = ring.get(ring.len() / 5).copied().unwrap_or(0.0);
        let (mut w, mut wf, mut wide) = (0.0, 0.0, 0.0);
        // A station swings up to ±75 kHz (more with stereo and RDS): all of it counts, or the
        // centre follows the audio.
        for i in idx(100e3) {
            let p = (lin[i] as f64 - floor).max(0.0);
            (w, wf) = (w + p, wf + p * hz(i));
            wide += if lin[i] as f64 > 4.0 * floor { step } else { 0.0 };
        }
        if (g - center).abs() > 100e3 && w > 0.0 && wide >= 50e3 && (wf / w - g).abs() < 20e3 {
            found.push((g, wf / w, w));
        }
        g += FM_GRID;
    }
    found
        .iter()
        .filter(|a| !found.iter().any(|b| (b.0 - a.0).abs() < 150e3 && b.2 > a.2))
        .map(|(g, c, _)| (*g, (c - g) / g * 1e6))
        .collect()
}

/// Where the radio listens, one step after another, to cover 88–108 MHz. Half-view steps: a
/// station at one view's edge or centre spike is well inside the next.
fn fm_steps(rate: f64) -> Vec<f64> {
    let step = 0.4 * rate;
    let k = (20e6 / step).ceil() as usize + 1;
    (0..k).map(|i| 88e6 + step * i as f64).collect()
}

/// Each station's mean, then the median over the stations and its uncertainty (from their
/// spread); at least 3 stations.
fn fm_result(stations: &[(f64, f64)]) -> Result<(f64, f64, usize), String> {
    let mut by: std::collections::BTreeMap<u64, (f64, f64)> = Default::default();
    for &(g, p) in stations {
        let e = by.entry(g as u64).or_default();
        (e.0, e.1) = (e.0 + p, e.1 + 1.0);
    }
    let mut each: Vec<f64> = by.values().map(|(s, n)| s / n).collect();
    let n = each.len();
    match median(&mut each) {
        Some(m) if n >= 3 => {
            let mut dev: Vec<f64> = each.iter().map(|p| (p - m).abs()).collect();
            let mad = median(&mut dev).unwrap_or(0.0);
            Ok((m, 1.4826 * mad / (n as f64).sqrt(), n))
        }
        _ => Err(format!("Only {n} FM stations heard across 88–108 MHz: connect an antenna for the FM band, or use a known signal below.")),
    }
}

/// The job: sweeps 88–108 MHz on the borrowed radio, step by step, then tunes it back.
fn fm_job(stop: std::sync::Arc<std::sync::atomic::AtomicBool>, ctx: egui::Context) -> (std::sync::mpsc::Receiver<AutoMsg>, Box<dyn crate::engine::RadioJob>) {
    use sdr_session::sweep::{Integration, SweepConfig, Sweeper};
    let (mut k, mut stations, mut sweeper) = (0, Vec::new(), None::<Sweeper>);
    crate::engine::tool(ctx, |e| AutoMsg::Result(Err(e)), move |dev, budget, send| {
        let rate = dev.sample_rate();
        let steps = fm_steps(rate);
        loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Some(AutoMsg::Result(Err("Stopped.".into())));
            }
            let Some(&c) = steps.get(k) else { return Some(AutoMsg::Result(fm_result(&stations))) };
            let sw = match &mut sweeper {
                Some(sw) => sw,
                None => {
                    let bins = ((rate / 1e3) as usize).next_power_of_two().clamp(1024, 1 << 16);
                    let mut cfg = SweepConfig::new(c, c, bins);
                    (cfg.linear, cfg.crop, cfg.integration) = (true, 0.2, Integration::Seconds(PER_STEP_S));
                    match Sweeper::new(cfg, rate) {
                        Ok(sw) => sweeper.insert(sw),
                        Err(e) => return Some(AutoMsg::Result(Err(format!("The radio could not tune to {:.1} MHz: {e}", c / 1e6)))),
                    }
                }
            };
            match sw.poll(dev, budget) {
                Ok(None) => return None,
                Ok(Some(rows)) => {
                    for r in rows {
                        stations.extend(fm_stations(&r.values, r.start_hz, r.step_hz, c));
                    }
                    (sweeper, k) = (None, k + 1);
                    send(AutoMsg::Done(k as f32 / steps.len() as f32));
                }
                Err(e) => return Some(AutoMsg::Result(Err(format!("The radio could not tune to {:.1} MHz: {e}", c / 1e6)))),
            }
        }
    })
}

/// The automatic measurement on FM stations, as the engine (or the browser's radio worker) builds it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FmSpec;

impl crate::engine::Spec for FmSpec {
    type Msg = AutoMsg;
    fn wire(self) -> crate::engine::JobSpec {
        crate::engine::JobSpec::Calibrate(self)
    }
    fn failed(why: String) -> AutoMsg {
        AutoMsg::Result(Err(why))
    }
    fn job(self, ctx: egui::Context, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) -> (std::sync::mpsc::Receiver<AutoMsg>, Box<dyn crate::engine::RadioJob>) {
        fm_job(stop, ctx)
    }
}

/// The median, or None for an empty list.
fn median(v: &mut [f64]) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    (!v.is_empty()).then(|| v[v.len() / 2])
}

/// "driver:id" of the open radio; `None` for recordings. (The demo radio counts, to try it out.)
pub(crate) fn dongle_key(app: &App) -> Option<String> {
    let d = app.rig.device.as_ref()?;
    (d.driver != "file").then(|| format!("{}:{}", d.driver, d.id))
}

impl App {
    /// Set the radio's correction (not kept).
    fn set_ppm(&mut self, ppm: i64) {
        if self.rig.dev_settings["ppm"].as_i64() != Some(ppm) {
            self.rig.dev_settings["ppm"] = ppm.into();
            self.rig
                .engine
                .send(Command::SetDeviceSettings(self.rig.dev_settings.clone()));
        }
    }

    /// Set the radio's correction and keep it for this dongle (under the name it has).
    pub(crate) fn keep_correction(&mut self, ppm: i64, how: String) {
        self.set_ppm(ppm);
        if let Some(key) = dongle_key(self) {
            let name = self.prefs.calibrations.get(&key).map(|c| c.name.clone()).unwrap_or_default();
            self.prefs.calibrations.insert(
                key,
                Calibration {
                    ppm,
                    how,
                    when: unix_now() as u64,
                    name,
                },
            );
        }
    }

    /// Called for every spectrum frame while a measurement runs.
    pub(crate) fn calibrate_feed(&mut self, center: f64, rate: f64, db: &[f32]) {
        let Some(r) = self.rig.calibrate.run.as_mut() else {
            return;
        };
        if r.center != center || r.rate != rate || r.acc.len() != db.len() {
            // New layout (e.g. just retuned): start this second again.
            (r.center, r.rate, r.frames) = (center, rate, 0);
            r.acc = vec![0.0; db.len()];
            r.second = Instant::now();
        }
        for (a, d) in r.acc.iter_mut().zip(db) {
            *a += 10f64.powf(*d as f64 / 10.0);
        }
        r.frames += 1;
        if r.second.elapsed() >= Duration::from_secs(1) {
            if let Some(c) = centroid(&r.acc, rate, r.f_true - center, r.half) {
                r.seen.push((center + c - r.f_true) / r.f_true * 1e6);
            }
            r.acc.iter_mut().for_each(|a| *a = 0.0);
            (r.frames, r.second) = (0, Instant::now());
        }
        let want = r.want;
        let timed_out = r.started.elapsed() > Duration::from_secs(want as u64 * 2 + 4);
        if r.seen.len() >= want || timed_out {
            let seen = std::mem::take(&mut r.seen);
            let f = r.f_true;
            self.rig.calibrate.run = None;
            self.rig.calibrate.auto = None;
            self.rig.calibrate.result = Some(if seen.len() < want / 2 {
                Err(format!(
                    "No steady signal found at {:.6} MHz. Check the frequency, the antenna, or try the other signal type.",
                    f / 1e6
                ))
            } else {
                let mean = seen.iter().sum::<f64>() / seen.len() as f64;
                let n = seen.len() as f64;
                let var = seen.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / (n - 1.0);
                // Uncertainty of the mean, not the spread of single seconds.
                Ok((mean, (var / n).sqrt()))
            });
        }
    }

    /// Measure against every FM station, stepping across 88–108 MHz on the borrowed radio.
    fn start_auto(&mut self) {
        self.claim_radio("calibrate");
        let (stop, rx) = self.rig.engine.start(&self.ctx, FmSpec);
        self.rig.calibrate.result = None;
        self.rig.calibrate.job = Some(Auto { stop, rx, done: 0.0 });
    }

    /// Every frame while the automatic measurement runs: progress and the result.
    fn auto_poll(&mut self) {
        let Some(job) = self.rig.calibrate.job.as_mut() else { return };
        for m in job.rx.try_iter().collect::<Vec<_>>() {
            match m {
                AutoMsg::Done(d) => job.done = d,
                AutoMsg::Result(r) => {
                    self.rig.calibrate.job = None;
                    self.rig.calibrate.freq_mhz = 98.0;
                    self.rig.calibrate.auto = r.as_ref().ok().map(|x| x.2);
                    self.rig.calibrate.result = Some(r.map(|(m, s, _)| (m, s)));
                    return;
                }
            }
        }
    }

    fn start_measuring(&mut self) {
        self.claim_radio("calibrate");
        self.rig.calibrate.auto = None;
        let f_true = self.rig.calibrate.freq_mhz * 1e6;
        let (half, want) = if self.rig.calibrate.wide {
            (100e3, SECONDS_FM)
        } else {
            (6e3, SECONDS)
        };
        let (center, rate) = (self.rig.center_hz, self.rig.rate);
        // Keep the reference inside the view and clear of the zero-IF spike at the centre.
        let off = f_true - center;
        if off.abs() > 0.4 * rate - half || off.abs() < half + 25e3 {
            self.rig.engine.send(Command::SetFrequency {
                hz: f_true - rate / 4.0,
            });
        }
        if !self.rig.running {
            self.set_running(true);
        }
        let now = Instant::now();
        self.rig.calibrate.result = None;
        self.rig.calibrate.run = Some(Run {
            f_true,
            half,
            acc: Vec::new(),
            frames: 0,
            center: f64::NAN,
            rate,
            second: now,
            started: now,
            seen: Vec::new(),
            want,
        });
    }

    pub(crate) fn calibrate_window(&mut self, ctx: &egui::Context) {
        if !self.rig.calibrate.open {
            return;
        }
        if self.rig.calibrate.run.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        self.auto_poll();
        let mut open = true;
        self.managed_window(
            ctx,
            "calibrate",
            "🎯  Calibrate this radio",
            &mut open,
            [460.0, 560.0],
            |app, ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| app.calibrate_body(ui));
            },
        );
        if !open {
            self.rig.calibrate.open = false;
            self.rig.calibrate.cancel();
            self.rig.calibrate.going = false;
        }
    }

    fn calibrate_body(&mut self, ui: &mut egui::Ui) {
        theme::page(ui, "Calibrate this radio", "Measure how far off the radio's frequency is, and correct it for good.", "Cheap radios are a little off frequency, by a few parts per million (ppm). The correction measured here is kept for this dongle and applied every time it opens.");
        match (dongle_key(self), self.rig.dev_settings["ppm"].as_i64()) {
            (None, _) => _ = ui.label(RichText::new("Open a radio first (the source button at the top): recordings need no calibration.").color(theme::TEXT_DIM)),
            (Some(_), None) => _ = ui.label("This radio has no frequency correction setting."),
            (Some(key), Some(cur)) => self.calibrate_wizard(ui, &key, cur),
        }
        ui.add_space(8.0);
        self.saved_corrections(ui);
    }

    fn calibrate_wizard(&mut self, ui: &mut egui::Ui, key: &str, cur: i64) {
        let label = self.rig.device.as_ref().map_or(String::new(), |d| d.label.clone());
        ui.label(RichText::new(format!("{label}  ·  correction now {cur:+} ppm")).strong());
        match self.prefs.calibrations.get(key) {
            Some(c) => _ = ui
                .label(RichText::new(format!("Kept for this dongle: {:+} ppm ({}, {})", c.ppm, c.how, age(c.when))).color(theme::TEXT_DIM))
                .on_hover_text(format!("Applied every time {key} is opened. Crystals drift with temperature and age; measure again now and then.")),
            None => _ = ui.label(RichText::new("Nothing kept for this dongle yet.").color(theme::TEXT_DIM)),
        }
        ui.separator();
        let c = &self.rig.calibrate;
        let way = c.way;
        if !c.going {
            ui.label(RichText::new("Step 1 of 3 · Choose a reference").strong());
            self.calibrate_choose(ui);
        } else if matches!(way, Way::Auto | Way::Known) && c.result.is_some() && !c.measuring() {
            ui.label(RichText::new("Step 3 of 3 · Result").strong());
            self.calibration_saved(ui, cur);
        } else {
            ui.label(RichText::new("Step 2 of 3 · Measure").strong());
            match way {
                Way::Auto | Way::Known => self.calibrate_progress(ui),
                Way::Mast => {
                    super::catalogue::summary_label(ui, MAST);
                    if self.rig.dec.running == Some("cellscan") {
                        self.calibration_line(ui);
                        if ui.button("Stop").clicked() {
                            self.stop_decoders();
                        }
                    } else if ui.button("Measure on a phone mast").clicked() {
                        self.start_decoder("cellscan");
                        // Stay here to watch the result; the cells it hears stay one click away (Decoded tab).
                        self.rig.dec.show = false;
                    }
                }
                Way::Gps => self.gps_calibration(ui, cur),
                Way::Hand => self.hand_calibration(ui, cur),
            }
            if !self.rig.calibrate.measuring() && ui.button(BACK).on_hover_text("Choose another reference").clicked() {
                self.rig.calibrate.going = false;
            }
        }
    }

    /// Step 1: the references, the chosen one's settings, and its start button.
    fn calibrate_choose(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.rig.calibrate;
        ui.radio_value(&mut c.way, Way::Auto, "Automatic: FM stations (recommended)");
        ui.radio_value(&mut c.way, Way::Known, "A known station or carrier");
        ui.radio_value(&mut c.way, Way::Mast, "A mobile phone mast (most precise)");
        ui.radio_value(&mut c.way, Way::Gps, "GPS satellites");
        ui.radio_value(&mut c.way, Way::Hand, "By hand, on a station you know");
        ui.add_space(6.0);
        let start = match self.rig.calibrate.way {
            Way::Auto => {
                super::catalogue::summary_label(ui, "Steps across 88–108 MHz and measures every FM station it hears, in about a minute. Broadcast FM stations sit on a fixed channel grid, so each one shows how far off the radio is; the middle value is kept: about ±1 ppm (faster on wide radios), no frequency to type.");
                ui.add_enabled(self.rig.calibrate.run.is_none() && self.narrow().is_none(), theme::primary("⚡  Measure on FM stations", false))
                    .on_disabled_hover_text(if self.narrow().is_some() { super::scan::NARROW_TIP } else { "A measurement is running" })
                    .clicked()
                    .then(|| self.start_auto())
            }
            Way::Known => {
                self.known_reference(ui);
                ui.button("▶  Measure")
                    .on_hover_text(format!("Listens for {SECONDS} s ({SECONDS_FM} s for an FM station). The radio retunes if needed so the signal sits away from the centre spike."))
                    .clicked()
                    .then(|| self.start_measuring())
            }
            Way::Mast => {
                super::catalogue::summary_label(ui, MAST);
                ui.button("Measure on a phone mast").clicked().then(|| {
                    self.start_decoder("cellscan");
                    self.rig.dec.show = false;
                })
            }
            Way::Gps => {
                super::catalogue::summary_label(ui, GPS);
                ui.button("Start the GPS decoder").clicked().then(|| {
                    self.start_decoder("gnss");
                    // Stay here to watch the result; its messages stay one click away (Decoded tab).
                    self.rig.dec.show = false;
                })
            }
            Way::Hand => {
                super::catalogue::summary_label(ui, "Tune a receiver to a station whose exact frequency you know, then nudge the correction until the station sits on its frequency. Rougher than measuring, but needs nothing else.");
                ui.button("Correct by hand").clicked().then_some(())
            }
        };
        if start.is_some() {
            self.rig.calibrate.going = true;
        }
    }

    /// The known signal: a short list of references, or a frequency typed in.
    fn known_reference(&mut self, ui: &mut egui::Ui) {
        super::catalogue::summary_label(ui, "Best: an unmodulated carrier or a Morse beacon whose frequency is published (narrow). An FM broadcast station works too, but only to about ±2 ppm. Avoid tone-modulated signals: the tone biases the centre. Works on every radio and band.");
        let here = (self.rig.center_hz + self.selected_channel().map_or(0.0, |v| v.offset_hz)) / 1e6;
        let c = &mut self.rig.calibrate;
        if c.freq_mhz == 0.0 {
            c.freq_mhz = here;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("The receiver's station").on_hover_text("Take the selected receiver's frequency").clicked() {
                c.freq_mhz = here;
            }
            for &(name, mhz, tip) in KNOWN {
                if ui.small_button(name).on_hover_text(tip).clicked() {
                    (c.freq_mhz, c.wide) = (mhz, false);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Frequency");
            ui.add(egui::DragValue::new(&mut c.freq_mhz).range(0.1..=6000.0).speed(0.001).max_decimals(6).suffix(" MHz"));
        });
        ui.horizontal(|ui| {
            ui.radio_value(&mut c.wide, false, "Narrow carrier").on_hover_text("A beacon, a pilot carrier or an unmodulated signal (±6 kHz)");
            ui.radio_value(&mut c.wide, true, "FM broadcast").on_hover_text("A broadcast FM station: its centre is the average of its spectrum over 20 s (±100 kHz). Rougher (about ±2 ppm), because the centre wanders with the audio.");
        });
    }

    /// Step 2 of a sweep or a known signal: how far it is, and Cancel.
    fn calibrate_progress(&mut self, ui: &mut egui::Ui) {
        let c = &self.rig.calibrate;
        let (done, text) = match (&c.job, &c.run) {
            (Some(j), _) => (j.done, format!("Sweeping the FM band… {:.0} %", j.done * 100.0)),
            (_, Some(r)) => (r.seen.len() as f32 / r.want as f32, format!("Measuring… {}/{} s", r.seen.len(), r.want)),
            _ => {
                // Not started (no radio to borrow) or already handed back.
                self.rig.calibrate.going = false;
                return;
            }
        };
        ui.horizontal(|ui| {
            ui.add(egui::ProgressBar::new(done).desired_width(200.0).text(text));
            if ui.button("Cancel").clicked() {
                self.rig.calibrate.cancel();
                self.rig.calibrate.going = false;
            }
        });
    }

    /// By hand: nudge the correction while watching a known station, then keep it.
    fn hand_calibration(&mut self, ui: &mut egui::Ui, cur: i64) {
        super::catalogue::summary_label(ui, "Click a station whose exact frequency you know on the spectrum (a beacon, a repeater or a broadcast station), then nudge the correction until the signal's centre sits on the receiver's line. Drag sideways or click to type.");
        let mut ppm = cur;
        ui.horizontal(|ui| {
            ui.label("Correction");
            if ui.add(egui::DragValue::new(&mut ppm).range(-200..=200).suffix(" ppm")).changed() {
                self.set_ppm(ppm);
            }
            if ui.button(format!("Save {ppm:+} ppm for this dongle")).on_hover_text("Apply it whenever this dongle is opened").clicked() {
                self.keep_correction(ppm, "set by hand".into());
                self.rig.calibrate.going = false;
                self.toast(format!("Correction {ppm:+} ppm kept for this dongle"), false);
            }
        });
    }

    /// Step 3: the last measurement (FM sweep or a known signal), Save, Measure again, Back.
    fn calibration_saved(&mut self, ui: &mut egui::Ui, cur: i64) {
        match self.rig.calibrate.result.clone() {
            Some(Ok((seen, spread))) => {
                let new = cur - seen.round() as i64;
                let f = self.rig.calibrate.freq_mhz;
                ui.label(RichText::new(format!("Clock error: {:+.2} ppm (±{spread:.2})", -seen)).strong()).on_hover_text(match self.rig.calibrate.auto {
                    Some(n) => format!("Middle value of {n} FM stations across 88–108 MHz, each against its channel"),
                    None => format!("The signal appears {:+.0} Hz from {f:.6} MHz", seen * f),
                });
                ui.label(format!("New correction: {new:+} ppm (now {cur:+} ppm)"));
                let what = match self.rig.calibrate.auto {
                    Some(n) => format!("{n} FM stations"),
                    None if self.rig.calibrate.wide => "FM station".into(),
                    None => "carrier".into(),
                };
                if ui
                    .add_enabled(spread < 1.5, egui::Button::new(format!("Save {new:+} ppm for this dongle")))
                    .on_hover_text("Set the correction and apply it whenever this dongle is opened. Measure again afterwards: it should read near 0.")
                    .on_disabled_hover_text("Uncertain by more than 1.5 ppm: measure again, or use a steadier or stronger signal")
                    .clicked()
                {
                    let how = if self.rig.calibrate.auto.is_some() { format!("{what}, ±{spread:.1} ppm") } else { format!("{f:.3} MHz {what}, ±{spread:.1} ppm") };
                    self.keep_correction(new, how);
                    (self.rig.calibrate.result, self.rig.calibrate.going) = (None, false);
                    self.toast(format!("Correction {new:+} ppm kept for this dongle"), false);
                }
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::BAD));
            }
            None => {}
        }
        ui.horizontal(|ui| {
            if ui.button("Measure again").clicked() {
                match self.rig.calibrate.way {
                    Way::Auto => self.start_auto(),
                    _ => self.start_measuring(),
                }
            }
            if ui.button(BACK).on_hover_text("Choose another reference").clicked() {
                (self.rig.calibrate.result, self.rig.calibrate.going) = (None, false);
            }
        });
    }

    /// Every correction kept, one per dongle: name, edit, copy to the open radio, forget, and
    /// export or import them as a file.
    fn saved_corrections(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Saved corrections", "One per dongle (driver and serial), applied whenever that dongle opens. Name them, copy one to a dongle whose serial changed, or move them to another computer as a file.") {
            return;
        }
        let open = dongle_key(self).filter(|_| self.rig.dev_settings["ppm"].is_i64());
        let mut keys: Vec<String> = self.prefs.calibrations.keys().cloned().collect();
        keys.sort();
        if keys.is_empty() {
            ui.label(RichText::new("None yet: measure a radio above, or import a file.").color(theme::TEXT_DIM));
        }
        let (mut edited, mut apply, mut forget) = (None, None, None);
        egui::Grid::new("calibrations").num_columns(5).striped(true).show(ui, |ui| {
            for key in &keys {
                let Some(c) = self.prefs.calibrations.get_mut(key) else { continue };
                ui.add_sized([160.0, 20.0], egui::TextEdit::singleline(&mut c.name).hint_text(key.as_str())).on_hover_text(format!("{key}: a name of your own for this dongle"));
                if ui.add(egui::DragValue::new(&mut c.ppm).range(-200..=200).suffix(" ppm")).changed() {
                    edited = Some((key.clone(), c.ppm));
                }
                ui.label(RichText::new(format!("{}, {}", c.how, age(c.when))).small().color(theme::TEXT_DIM)).on_hover_text(key.as_str());
                if ui
                    .add_enabled(open.as_ref().is_some_and(|k| k != key), egui::Button::new("Apply to the open radio").small())
                    .on_hover_text("Use this correction on the radio that is open now and keep it for that dongle too (for a dongle whose serial changed)")
                    .on_disabled_hover_text("Open another radio (this one is the open radio, or none is open)")
                    .clicked()
                {
                    apply = Some(key.clone());
                }
                if ui.small_button("🗑").on_hover_text("Forget this correction").clicked() {
                    forget = Some(key.clone());
                }
                ui.end_row();
            }
        });
        if let Some((key, ppm)) = edited
            && open.as_deref() == Some(key.as_str())
        {
            self.set_ppm(ppm);
        }
        if let Some(c) = apply.and_then(|k| self.prefs.calibrations.get(&k).cloned()) {
            let from = if c.name.is_empty() { "another dongle".to_string() } else { c.name.clone() };
            self.keep_correction(c.ppm, format!("copied from {from}"));
            self.toast(format!("Correction {:+} ppm applied to the open radio and kept for it", c.ppm), false);
        }
        if let Some(k) = forget {
            self.prefs.calibrations.remove(&k);
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!keys.is_empty(), egui::Button::new("Export…")).on_hover_text("Save every correction as a JSON file, for another computer or a backup").clicked() {
                let sorted: std::collections::BTreeMap<_, _> = self.prefs.calibrations.iter().collect();
                let json = serde_json::to_vec_pretty(&sorted).unwrap_or_default();
                self.save_as("rustsdr-corrections.json", &json);
            }
            if ui.button("Import…").on_hover_text("Add corrections from a file saved with Export. An entry replaces the one kept here only for the same dongle.").clicked() {
                self.choose_file("Frequency corrections", &["json"], |app, _, bytes| match merge_calibrations(&mut app.prefs.calibrations, &bytes) {
                    Ok((added, replaced)) => app.toast(format!("Corrections imported: {added} added, {replaced} replaced"), false),
                    Err(e) => app.error(format!("Not a corrections file: {e}")),
                });
            }
        });
    }
}

/// "today" or "N days ago".
fn age(when: u64) -> String {
    match (unix_now() as u64).saturating_sub(when) / 86_400 {
        0 => "today".into(),
        d => format!("{d} days ago"),
    }
}

/// Adds the corrections in `json` (as Export writes them) to `into`: an entry replaces the one kept
/// only for the same dongle key. (added, replaced); entries beyond ±200 ppm are left out.
pub(crate) fn merge_calibrations(into: &mut std::collections::HashMap<String, Calibration>, json: &[u8]) -> Result<(usize, usize), String> {
    let from: std::collections::HashMap<String, Calibration> = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    let (mut added, mut replaced) = (0, 0);
    for (k, c) in from.into_iter().filter(|(_, c)| c.ppm.abs() <= 200) {
        match into.insert(k, c.clone()) {
            None => added += 1,
            Some(old) if old != c => replaced += 1,
            Some(_) => {}
        }
    }
    Ok((added, replaced))
}

impl App {
    /// GPS L1: once the GPS decoder has a position fix, every satellite's Doppler is known, and
    /// what is left over is this radio's error.
    fn gps_calibration(&mut self, ui: &mut egui::Ui, cur: i64) {
        super::catalogue::summary_label(ui, GPS);
        if self.rig.dec.running != Some("gnss") {
            if ui.button("Start the GPS decoder").clicked() {
                self.start_decoder("gnss");
                // Stay here to watch the result; its messages stay one click away (Decoded tab).
                self.rig.dec.show = false;
            }
            return;
        }
        let clock = self.rig.dec.gnss.snapshot.as_ref().map(|p| p["clock"].clone()).unwrap_or_default();
        let Some(seen) = clock["freq_error_ppm"].as_f64() else {
            ui.label(RichText::new(format!("Waiting for a position fix… {} satellites tracked, {} usable", clock["n_tracked"].as_u64().unwrap_or(0), clock["n_used"].as_u64().unwrap_or(0))).color(theme::TEXT_DIM));
            return;
        };
        let n = clock["freq_error_n"].as_u64().unwrap_or(0);
        let new = cur - seen.round() as i64;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("Clock error: {:+.2} ppm", -seen)).strong())
                .on_hover_text(format!("The middle value of {n} satellites, each Doppler against the one its orbit and your position give. Updates every second."));
            if ui.button(format!("Save {new:+} ppm for this dongle")).on_hover_text("Set the correction and apply it whenever this dongle is opened. Afterwards this should read near 0.").clicked() {
                self.keep_correction(new, format!("GPS L1, {n} satellites"));
                self.toast(format!("Correction {new:+} ppm kept for this dongle"), false);
            }
        });
    }
}

impl Calibrate {
    /// A measurement is running (`ui::radio_use`).
    pub(super) fn measuring(&self) -> bool {
        self.run.is_some() || self.job.is_some()
    }

    /// Stops either measurement; a stopped sweep hands the radio back.
    pub(super) fn cancel(&mut self) {
        self.run = None;
        if let Some(j) = self.job.take() {
            j.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The automatic measurement's messages reach the page from the browser's radio worker whole.
    #[test]
    fn calibration_messages_cross_from_the_worker() {
        crate::engine::assert_crosses(&AutoMsg::Done(0.25));
        crate::engine::assert_crosses(&AutoMsg::Result(Ok((1.5, 0.25, 7))));
        crate::engine::assert_crosses(&AutoMsg::Result(Err("Stopped.".into())));
    }

    /// Settings written before corrections had names still load; an import adds new dongles and
    /// replaces only the same dongle's entry, and says how many of each.
    #[test]
    fn corrections_load_old_settings_and_import_by_dongle() {
        let old: Calibration = serde_json::from_str(r#"{"ppm":-3,"how":"set by hand","when":1}"#).unwrap();
        assert_eq!((old.ppm, old.name.as_str()), (-3, ""));
        let mut kept = std::collections::HashMap::from([
            ("rtlsdr:A".to_string(), old.clone()),
            ("rtlsdr:B".to_string(), Calibration { name: "Attic".into(), ..old.clone() }),
        ]);
        let file = r#"{"rtlsdr:A":{"ppm":2,"how":"GPS L1","when":5,"name":"Desk"},
            "rtlsdr:B":{"ppm":-3,"how":"set by hand","when":1,"name":"Attic"},
            "hackrf:C":{"ppm":7,"how":"phone mast","when":5},
            "hackrf:D":{"ppm":9000,"how":"nonsense","when":5}}"#;
        assert_eq!(merge_calibrations(&mut kept, file.as_bytes()), Ok((1, 1)));
        assert_eq!((kept["rtlsdr:A"].ppm, kept["rtlsdr:A"].name.as_str()), (2, "Desk"));
        assert_eq!(kept["rtlsdr:B"].name, "Attic");
        assert_eq!(kept["hackrf:C"].ppm, 7);
        assert!(!kept.contains_key("hackrf:D"));
        assert!(merge_calibrations(&mut kept, b"[1,2]").is_err());
        assert_eq!(kept.len(), 3);
    }

    #[test]
    fn centroid_finds_a_carrier_between_bins() {
        // 4096 bins over 2.048 MS/s (500 Hz each); a carrier at +100 125 Hz spread over two bins.
        let (n, rate) = (4096, 2.048e6);
        let mut lin = vec![1.0; n];
        let bin = |hz: f64| (hz / (rate / n as f64) + n as f64 / 2.0) as usize;
        lin[bin(100_000.0)] += 750.0;
        lin[bin(100_500.0)] += 250.0;
        let c = centroid(&lin, rate, 100e3, 6e3).unwrap();
        assert!((c - 100_125.0).abs() < 1.0, "{c}");
        assert!(centroid(&vec![1.0; n], rate, 100e3, 6e3).is_none());
    }

    #[test]
    fn fm_stations_show_the_clock_error() {
        // A 1 kHz-bin row around 100 MHz; a radio 30 ppm fast puts each station 30 ppm high.
        // Stations on 99.5, 100.3 and 100.55 (a 50 kHz channel), ±40 kHz wide; a narrow carrier
        // on 99.8 is no broadcast station.
        let (n, step, center) = (1640, 1e3, 100e6);
        let start = center - n as f64 / 2.0 * step;
        let mut lin = vec![1.0f32; n];
        lin[((99.8e6 - start) / step) as usize] += 1e5;
        for f in [99.5e6, 100.3e6, 100.55e6] {
            let seen = f * (1.0 + 30e-6);
            for (i, v) in lin.iter_mut().enumerate() {
                let hz = start + i as f64 * step;
                if (hz - seen).abs() < 40e3 {
                    *v += (1000.0 * (1.0 - (hz - seen).abs() / 40e3)) as f32;
                }
            }
        }
        let each = fm_stations(&lin, start, step, center);
        assert_eq!(each.iter().map(|e| e.0).collect::<Vec<_>>(), [99.5e6, 100.3e6, 100.55e6]);
        let (m, spread, k) = fm_result(&each).unwrap();
        assert!((m - 30.0).abs() < 1.0 && spread < 1.0 && k == 3, "{each:?}");
        assert!(fm_stations(&vec![1.0; n], start, step, center).is_empty());
        assert!(fm_result(&each[..2]).is_err());
        let steps = fm_steps(2.048e6);
        assert!(steps[0] - 0.4 * 2.048e6 <= 88e6 && steps[steps.len() - 1] + 0.4 * 2.048e6 >= 108e6, "{steps:?}");
    }
}
