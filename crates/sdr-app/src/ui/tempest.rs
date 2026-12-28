//! Survey › This computer › Screen and Keyboard: lab exercises on your own monitor and keyboard,
//! receive only. The screen lab rebuilds the picture from your own monitor's pixel-clock harmonic
//! (TempestSDR's method, see `sdr_dsp::tempest`); the keyboard lab detects keyboard bursts and
//! matches them against templates you record in this session by pressing keys when asked.
//!
//! Both run on the radio's raw IQ through an IQ tap of this window, so they cannot be started from
//! the assistant endpoint (MCP) or the REST API, and they are not decoders. Nothing is saved:
//! pictures and templates live in memory and are gone when the tab or the app closes.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_dsp::tempest::{DEMO_SCREEN, Keys, MODES, Scan, Screen, Templates, Timing, harmonics};
use std::sync::{Arc, Mutex};

const SCREEN_TAP: &str = "tempest-screen";
const KEYS_TAP: &str = "tempest-keys";
/// Bursts recorded per key.
const PER_KEY: usize = 5;
/// Bursts kept waiting for the window (when the page is not shown).
const MAX_WAITING: usize = 100;
/// UI updates (about 200 ms each) to dwell on a harmonic while auto-scanning, so a fresh screen has
/// time to lock before its lock is read. shortcut: a fixed dwell; make it adaptive (wait for the
/// lock to settle) if 2 s proves too short or too slow on some radios.
const SCAN_DWELL: u32 = 10;

/// The radio's view a lab runs on, and the lab's state for it (rebuilt at a retune).
type Shared<T> = Arc<Mutex<Option<((f64, f64), T)>>>;

#[derive(Default)]
struct Heard {
    keys: Option<Keys>,
    new: Vec<Vec<bool>>,
}

pub(crate) struct Lab {
    timing: Timing,
    screen: Option<Shared<Screen>>,
    tex: Option<(egui::TextureHandle, u64)>,
    keys: Option<Shared<Heard>>,
    /// Templates of this session only: never saved.
    templates: Templates,
    learn: String,
    /// Recording: which of `learn`'s keys is asked for, and whether it was just pressed.
    recording: Option<(usize, bool)>,
    heard: String,
    bursts: usize,
    unmatched: usize,
    /// Screen: horizontal low-pass radius over each picture row (0 is off).
    lowpass: usize,
    /// Screen: an in-progress auto-scan of the pixel-clock harmonics, if any.
    scan: Option<Scan>,
}

impl Default for Lab {
    fn default() -> Self {
        let (_, h, v, mhz) = MODES[9];
        Self {
            timing: Timing { htotal: h, vtotal: v, refresh_hz: mhz * 1e6 / (h * v) as f64 },
            screen: None,
            tex: None,
            keys: None,
            templates: Templates::default(),
            learn: "asdf".into(),
            recording: None,
            heard: String::new(),
            bursts: 0,
            unmatched: 0,
            lowpass: 0,
            scan: None,
        }
    }
}

impl Lab {
    pub(crate) fn screen_on(&self) -> bool {
        self.screen.is_some()
    }

    pub(crate) fn keys_on(&self) -> bool {
        self.keys.is_some()
    }
}

/// An IQ tap that keeps `T` (made by `new` for each view of the radio) fed.
fn tap<T: Send + 'static>(shared: &Shared<T>, new: impl Fn(f64) -> T + Send + 'static, feed: impl Fn(&mut T, &[sdr_core::Complex32]) + Send + 'static) -> sdr_session::IqTap {
    let shared = shared.clone();
    Box::new(move |center, rate, iq| {
        let mut g = shared.lock().unwrap();
        if g.as_ref().is_none_or(|(at, _)| *at != (center, rate)) {
            *g = Some(((center, rate), new(rate)));
        }
        if let Some((_, t)) = g.as_mut() {
            feed(t, iq);
        }
    })
}

impl App {
    /// Stops both labs (the Survey tab closed).
    pub(crate) fn tempest_stop(&mut self) {
        self.screen_stop();
        self.keys_stop();
    }

    fn screen_start(&mut self, auto: bool) {
        let shared: Shared<Screen> = Default::default();
        let timing = self.rig.emissions.lab.timing;
        let modes: Vec<(usize, usize)> = MODES.iter().map(|m| (m.1, m.2)).collect();
        self.rig.engine.set_iq_tap(
            SCREEN_TAP,
            Some(tap(
                &shared,
                move |rate| {
                    let mut s = Screen::new(timing, rate);
                    if auto {
                        s.arm_auto(modes.clone());
                    }
                    s
                },
                |s, iq| s.feed(iq),
            )),
        );
        let lab = &mut self.rig.emissions.lab;
        (lab.screen, lab.tex, lab.scan) = (Some(shared), None, None);
    }

    fn screen_stop(&mut self) {
        if self.rig.emissions.lab.screen.take().is_some() {
            self.rig.engine.set_iq_tap(SCREEN_TAP, None);
        }
        (self.rig.emissions.lab.tex, self.rig.emissions.lab.scan) = (None, None);
    }

    fn keys_start(&mut self) {
        let shared: Shared<Heard> = Default::default();
        self.rig.engine.set_iq_tap(
            KEYS_TAP,
            Some(tap(&shared, |rate| Heard { keys: Some(Keys::new(rate)), new: Vec::new() }, |h, iq| {
                if let Some(k) = &mut h.keys {
                    h.new.extend(k.feed(iq));
                }
                let over = h.new.len().saturating_sub(MAX_WAITING);
                h.new.drain(..over);
            })),
        );
        self.rig.emissions.lab.keys = Some(shared);
    }

    fn keys_stop(&mut self) {
        if self.rig.emissions.lab.keys.take().is_some() {
            self.rig.engine.set_iq_tap(KEYS_TAP, None);
        }
        self.rig.emissions.lab.recording = None;
    }

    /// Survey › This computer › Screen.
    pub(crate) fn screen_lab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Pick your monitor's mode, tune to a harmonic of its pixel clock, press Start.").small().color(theme::TEXT_DIM))
            .on_hover_text("Rebuilds the picture of your own monitor from what it radiates, as TempestSDR does: keep the antenna near the monitor or its cable. RustSDR finds the exact frame rate and averages 16 frames into a grey picture. Use a wide radio (a HackRF at 10–20 MS/s): the picture is only as sharp as the sample rate. The leak is polarised, so the antenna's angle and position change the signal a lot — try a few. A directional antenna with a low-noise amplifier and a band-pass filter around the harmonic you pick raises both range and signal-to-noise.");
        let demo = self.rig.device.as_ref().is_some_and(|d| d.driver == "demo");
        let running = self.rig.emissions.lab.screen.is_some();
        let before = self.rig.emissions.lab.timing;
        let t = &mut self.rig.emissions.lab.timing;
        let mut demo_tune = false;
        ui.horizontal(|ui| {
            ui.label("Your monitor's mode");
            // Show the chosen visible mode beside the total it expands to (1920 × 1080 adds blanking
            // to 2200 × 1125), so picking a mode does not look like it jumped to an unrelated number.
            let selected = match MODES.iter().find(|m| m.1 == t.htotal && m.2 == t.vtotal) {
                Some(m) => format!("{} ({} × {} total)", m.0, t.htotal, t.vtotal),
                None => format!("{} × {} total", t.htotal, t.vtotal),
            };
            egui::ComboBox::from_id_salt("tempest_mode").selected_text(selected).height(500.0).show_ui(ui, |ui| {
                if demo && ui.selectable_label(*t == DEMO_SCREEN, "The demo radio's test screen (300 MHz)").clicked() {
                    (*t, demo_tune) = (DEMO_SCREEN, true);
                }
                for (name, h, v, mhz) in MODES {
                    if ui.selectable_label(t.htotal == h && t.vtotal == v, format!("{name} at 60 Hz")).clicked() {
                        *t = Timing { htotal: h, vtotal: v, refresh_hz: mhz * 1e6 / (h * v) as f64 };
                    }
                }
            });
        });
        theme::more(ui, "mode settings", |ui| {
            ui.horizontal(|ui| {
                ui.label("Pixels per line, blanking included");
                ui.add(egui::DragValue::new(&mut t.htotal).range(16..=8000));
                ui.label("lines");
                ui.add(egui::DragValue::new(&mut t.vtotal).range(16..=5000));
                ui.label("refresh");
                ui.add(egui::DragValue::new(&mut t.refresh_hz).range(20.0..=360.0).speed(0.01).max_decimals(3).suffix(" Hz"));
            });
        });
        let t = *t;
        if running && t != before {
            self.screen_start(false);
        }
        if demo_tune {
            self.tune_centred(300e6);
        }
        let px = t.pixel_hz();
        let list = harmonics(px, self.rig.center_hz, &self.rig.frequency_ranges, 8);
        let mut tune = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Pixel clock {}; harmonics near here this radio reaches:", fmt_hz(px)));
            for hz in list {
                if ui.small_button(fmt_hz(hz)).on_hover_text("Tune here").clicked() {
                    tune = Some(hz);
                }
            }
        });
        if let Some(hz) = tune {
            self.tune_centred(hz);
        }
        let rate = self.rig.rate;
        if rate > 0.0 {
            let line = rate / (t.refresh_hz * t.vtotal as f64);
            ui.label(RichText::new(format!("At {} a line is {line:.0} samples, so the picture is about {} columns wide.", fmt_hz(rate), (line as usize).min(t.htotal))).small().color(theme::TEXT_DIM))
                .on_hover_text("The pixel clock sets how much detail a given radio bandwidth can resolve: the wider the sample rate, the more samples per line and the sharper the picture. A high-resolution mode has a fast pixel clock, so it needs a wide radio (a HackRF at 10–20 MS/s) to read clearly; a low mode resolves on a narrow one.");
        }
        ui.horizontal(|ui| {
            if !running {
                if ui.add_enabled(rate > 0.0, super::sweep::primary("▶  Start", false)).on_disabled_hover_text("Open a radio first").clicked() {
                    self.screen_start(false);
                }
                if ui.add_enabled(rate > 0.0, egui::Button::new("Auto-detect mode")).on_hover_text("Find the refresh rate and line count from the signal instead of picking a mode, and set the picker to what it finds. Tune to a harmonic first.").clicked() {
                    self.screen_start(true);
                }
                return;
            }
            if ui.add(super::sweep::primary("■  Stop the picture", true)).clicked() {
                self.screen_stop();
            }
            if ui.button("Search again").on_hover_text("Finds the frame rate again and starts a new picture").clicked() {
                self.screen_start(false);
            }
            match self.rig.emissions.lab.scan.as_ref().map(Scan::progress) {
                None => {
                    if ui.button("Scan harmonics").on_hover_text("Tune each listed harmonic in turn, measure how well the screen locks, and stay on the strongest, instead of trying them by hand.").clicked() {
                        let freqs = harmonics(t.pixel_hz(), self.rig.center_hz, &self.rig.frequency_ranges, 8);
                        if let Some(f0) = freqs.first().copied() {
                            self.tune_centred(f0);
                            self.rig.emissions.lab.scan = Some(Scan::new(freqs, SCAN_DWELL));
                        }
                    }
                }
                Some((i, n)) => {
                    ui.label(format!("Scanning harmonic {}/{}…", (i + 1).min(n), n));
                    if ui.button("Stop scan").clicked() {
                        self.rig.emissions.lab.scan = None;
                    }
                }
            }
            ui.label("Low-pass");
            ui.add(egui::DragValue::new(&mut self.rig.emissions.lab.lowpass).range(0..=8).suffix(" px"))
                .on_hover_text("Smooth each picture row horizontally by this radius to lift weak video out of the noise, alongside the stretch; 0 is off. Takes effect on the next picture.");
        });
        let Some(shared) = self.rig.emissions.lab.screen.clone() else { return };
        let lowpass = self.rig.emissions.lab.lowpass;
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        let mut g = shared.lock().unwrap();
        let Some((_, s)) = g.as_mut() else {
            ui.label("Waiting for the radio…");
            return;
        };
        s.set_lowpass(lowpass);
        let (detected, lock) = (s.detected(), s.lock());
        let (status, colour) = match s.refresh_hz() {
            None => ("Searching for the frame rate…".to_string(), theme::TEXT),
            Some(hz) if s.found() => (format!("Found: frames repeat at {hz:.3} Hz (alike {:.2})", s.lock()), theme::GOOD),
            Some(_) => (format!("No repeating picture here (alike {:.2}). Try another harmonic, a closer antenna, or check the mode and refresh rate.", s.lock()), theme::WARN),
        };
        ui.label(RichText::new(status).color(colour));
        if let Some(d) = detected {
            ui.label(RichText::new(format!("Auto-detected {} × {} total at {:.2} Hz (frame peak {:.2}, line peak {:.2}).", d.timing.htotal, d.timing.vtotal, d.timing.refresh_hz, d.frame_strength, d.line_strength)).small().color(theme::TEXT_DIM));
        }
        let lab = &mut self.rig.emissions.lab;
        // Reflect an auto-detected mode in the picker (it was started from whatever was picked before).
        if let Some(d) = detected {
            lab.timing = d.timing;
        }
        if let Some(((w, h, grey), n)) = s.picture()
            && lab.tex.as_ref().is_none_or(|t| t.1 != n)
        {
            let img = egui::ColorImage::from_gray([*w, *h], grey);
            lab.tex = Some((ui.ctx().load_texture("tempest-screen", img, egui::TextureOptions::LINEAR), n));
        }
        drop(g);
        if let Some((tex, n)) = &lab.tex {
            ui.label(RichText::new(format!("Picture {n}: 16 frames averaged, the blanking moved to the edges. Shown only here; not saved.")).small().color(theme::TEXT_DIM));
            let w = ui.available_width().min(900.0);
            ui.image((tex.id(), egui::vec2(w, w * t.vtotal as f32 / t.htotal as f32)));
        }
        // Auto-scan: measure this harmonic's lock, and retune when the scan moves on (or finishes on
        // the strongest). Retuning rebuilds the screen at the new centre, so no restart is needed.
        if let Some(freq) = self.rig.emissions.lab.scan.as_mut().and_then(|sc| sc.measure(lock)) {
            self.tune_centred(freq);
        }
        if self.rig.emissions.lab.scan.as_ref().is_some_and(Scan::done) {
            self.rig.emissions.lab.scan = None;
        }
    }

    /// Survey › This computer › Keyboard.
    pub(crate) fn keys_lab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Tune to 10–18 MHz near your own USB keyboard's cable, press Listen, then record templates.").small().color(theme::TEXT_DIM))
            .on_hover_text("A lab exercise on your own keyboard (after arXiv 2509.00043): a USB keyboard's 12 Mbit/s frames radiate between about 10 and 18 MHz. Use a radio that reaches HF, as wide a view as it has. Record templates by pressing each key when asked; afterwards every burst heard is normalised, its peaks are found and its edge pattern is matched against your templates. Templates live in memory for this session only and are never saved; nothing else is matched.");
        let rate = self.rig.rate;
        ui.horizontal(|ui| {
            if self.rig.emissions.lab.keys.is_none() {
                if ui.add_enabled(rate > 0.0, super::sweep::primary("▶  Listen", false)).on_disabled_hover_text("Open a radio first").clicked() {
                    self.keys_start();
                }
            } else if ui.add(super::sweep::primary("■  Stop listening", true)).clicked() {
                self.keys_stop();
            }
            if rate > 0.0 {
                ui.label(RichText::new(format!("One USB bit is {:.1} samples at {}", rate / 12e6, fmt_hz(rate))).small().color(theme::TEXT_DIM));
            }
        });
        // Concrete tune targets, as on the Screen tab: the 12 MHz USB clock and the harmonics of it
        // the radio can reach (the keystroke leak sits around the fundamental, 10–18 MHz).
        let list = harmonics(12e6, self.rig.center_hz, &self.rig.frequency_ranges, 6);
        if !list.is_empty() {
            let mut tune = None;
            ui.horizontal_wrapped(|ui| {
                ui.label("USB clock 12 MHz; harmonics near here this radio reaches:");
                for hz in list {
                    if ui.small_button(fmt_hz(hz)).on_hover_text("Tune here").clicked() {
                        tune = Some(hz);
                    }
                }
            });
            if let Some(hz) = tune {
                self.tune_centred(hz);
            }
        }
        let Some(shared) = self.rig.emissions.lab.keys.clone() else { return };
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        let new = shared.lock().unwrap().as_mut().map(|(_, h)| std::mem::take(&mut h.new)).unwrap_or_default();
        let lab = &mut self.rig.emissions.lab;
        lab.bursts += new.len();
        let learn: Vec<char> = lab.learn.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
        if let Some((i, armed)) = &mut lab.recording {
            let c = learn[*i];
            // Only the burst that follows a press of the asked key counts (not its release).
            let key = egui::Key::from_name(&c.to_ascii_uppercase().to_string());
            if ui.input(|inp| inp.events.iter().any(|e| matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if Some(*k) == key))) {
                *armed = true;
            }
            for b in new {
                if std::mem::take(armed) {
                    lab.templates.add(&c.to_string(), b);
                }
            }
            let n = lab.templates.count(&c.to_string());
            if n >= PER_KEY {
                *i += 1;
            }
            let i = *i;
            if i >= learn.len() {
                lab.recording = None;
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Press  {}  now", learn[i].to_ascii_uppercase())).size(22.0).strong().color(*theme::WARN));
                    ui.label(format!("{} of {PER_KEY} recorded · bursts heard so far {}", lab.templates.count(&learn[i].to_string()), lab.bursts));
                    if ui.button("Stop recording").clicked() {
                        lab.recording = None;
                    }
                });
            }
            return;
        }
        for b in new {
            match lab.templates.best(&b) {
                Some((k, _)) => lab.heard.push_str(k),
                None => lab.unmatched += 1,
            }
        }
        if lab.heard.len() > 80 {
            lab.heard.drain(..lab.heard.len() - 80);
        }
        ui.horizontal(|ui| {
            ui.label("Keys to learn");
            ui.add(egui::TextEdit::singleline(&mut lab.learn).desired_width(120.0));
            if ui.add_enabled(!learn.is_empty(), egui::Button::new("Record templates")).on_hover_text(format!("Asks for each key in turn; press it {PER_KEY} times. Only keys you record here can be matched.")).clicked() {
                ui.memory_mut(|m| m.stop_text_input());
                lab.recording = Some((0, false));
            }
            if !lab.templates.is_empty() && ui.button("Forget templates").clicked() {
                (lab.templates, lab.heard, lab.unmatched) = (Templates::default(), String::new(), 0);
            }
        });
        ui.label(format!("Bursts heard: {}", lab.bursts));
        if lab.templates.is_empty() {
            ui.label(RichText::new("No templates yet: record some to match against.").small().color(theme::TEXT_DIM));
            return;
        }
        ui.horizontal(|ui| {
            ui.label("Matched:");
            ui.label(RichText::new(if lab.heard.is_empty() { "nothing yet" } else { lab.heard.as_str() }).monospace().strong());
            ui.label(RichText::new(format!("· {} burst(s) matched no template", lab.unmatched)).small().color(theme::TEXT_DIM));
            if ui.small_button("Clear").clicked() {
                (lab.heard, lab.unmatched) = (String::new(), 0);
            }
        });
    }
}
