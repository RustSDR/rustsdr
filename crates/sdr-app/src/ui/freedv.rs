//! The FreeDV decoder page: installing the decoder (the FreeDV project's librade, built on this
//! computer on request), what the receiver hears, the mode and transcription. In Mondrian mode:
//! the signal number, SNR, tuning, the station ID and the stations heard.

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use sdr_core::Command;
use serde_json::{Value, json};

/// The decoder's status in a few words, for the running decoder's card.
pub(crate) fn summary(s: &Value) -> String {
    match s["state"].as_str() {
        Some("sync") if s["callsign"].as_str().is_some_and(|c| !c.is_empty()) => format!("{} · {:.0} dB SNR", s["callsign"].as_str().unwrap_or(""), s["snr_db"].as_f64().unwrap_or(0.0)),
        Some("sync") => format!("receiving · {:.0} dB SNR", s["snr_db"].as_f64().unwrap_or(0.0)),
        Some("not_installed") => "decoder not installed".into(),
        Some("desktop_only") => "needs the desktop app".into(),
        Some("error") => "decoder error".into(),
        _ => "listening…".into(),
    }
}

/// A small plot of `v` across the width, as a line or bars, with a dashed level at `mark`.
fn trace(ui: &mut egui::Ui, v: &[f32], mark: Option<f32>, bars: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(220.0, 170.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::PANEL);
    if v.is_empty() {
        return;
    }
    let lo = v.iter().copied().chain(mark).fold(0.0f32, f32::min);
    let hi = v.iter().copied().chain(mark).fold(lo + 1e-6, f32::max);
    let y = |x: f32| rect.bottom() - (x - lo) / (hi - lo) * rect.height() * 0.95;
    let x = |i: usize| rect.left() + (i as f32 + 0.5) * rect.width() / v.len() as f32;
    if let Some(m) = mark {
        painter.add(egui::Shape::dashed_line(&[egui::pos2(rect.left(), y(m)), egui::pos2(rect.right(), y(m))], (1.0, theme::WARN), 4.0, 4.0));
    }
    if bars {
        for (i, &s) in v.iter().enumerate() {
            painter.line_segment([egui::pos2(x(i), y(lo.max(0.0))), egui::pos2(x(i), y(s))], (2.0, theme::GOOD));
        }
    } else {
        let pts: Vec<egui::Pos2> = v.iter().enumerate().map(|(i, &s)| egui::pos2(x(i), y(s))).collect();
        painter.add(egui::Shape::line(pts, (1.2, theme::GOOD)));
    }
}

/// One station heard (Mondrian, or RADE V1's end-of-over callsign), for the decoder's log.
pub(crate) fn station_line(p: &Value) -> String {
    format!(
        "{:<10} {:<6} {:>+4.0} dB  {:>+5.0} Hz  {}",
        p["callsign"].as_str().unwrap_or(""),
        p["grid"].as_str().unwrap_or(""),
        p["snr_db"].as_f64().unwrap_or(0.0),
        p["freq_offset_hz"].as_f64().unwrap_or(0.0),
        p["signal"].as_str().unwrap_or("")
    )
}

#[cfg(not(target_arch = "wasm32"))]
mod install {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    /// Lines so far, and the outcome once finished.
    #[derive(Default)]
    pub struct Job {
        pub running: bool,
        pub lines: Vec<String>,
        pub result: Option<Result<String, String>>,
    }

    pub static JOB: Mutex<Job> = Mutex::new(Job { running: false, lines: Vec::new(), result: None });

    /// Runs `work` (an install into the settings folder, reporting its steps) on a thread.
    pub fn start(ctx: egui::Context, work: impl FnOnce(&Path, &mut dyn FnMut(&str)) -> Result<PathBuf, String> + Send + 'static) {
        let Some(config) = sdr_core::config_dir(None) else {
            JOB.lock().unwrap().result = Some(Err("no home folder for the settings".into()));
            return;
        };
        *JOB.lock().unwrap() = Job { running: true, ..Job::default() };
        std::thread::spawn(move || {
            let c = ctx.clone();
            let r = work(&config, &mut |line| {
                JOB.lock().unwrap().lines.push(line.to_string());
                c.request_repaint();
            });
            let mut job = JOB.lock().unwrap();
            job.running = false;
            job.result = Some(r.map(|p| p.display().to_string()));
            ctx.request_repaint();
        });
    }
}

impl App {
    pub(crate) fn freedv_body(&mut self, ui: &mut egui::Ui) {
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut s = self.rig.dec.freedv.clone();
        let mondrian = s["mode"] == "mondrian";
        // Before the receiver's first report, or right after an install, the file decides.
        #[cfg(not(target_arch = "wasm32"))]
        if sdr_freedv::library().is_none() && !mondrian {
            s["state"] = "not_installed".into();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if mondrian {
            self.mondrian_install(ui, &s);
        } else {
            self.freedv_install(ui, &s);
        }
        let status = match s["state"].as_str() {
            Some("sync") if mondrian => {
                let mut t = format!(
                    "Receiving {} · {:.0} dB SNR · {:+.0} Hz off tune",
                    s["signal"].as_str().unwrap_or("Mondrian"),
                    s["snr_db"].as_f64().unwrap_or(0.0),
                    s["freq_offset_hz"].as_f64().unwrap_or(0.0)
                );
                match s["callsign"].as_str().filter(|c| !c.is_empty()) {
                    Some(c) => t += &format!(" · {c} {}", s["grid"].as_str().unwrap_or("")),
                    None => t += " · station ID not read yet",
                }
                match s["voice"].as_str() {
                    Some("on") => t += &format!(" · voice from {}", s["voice_detail"].as_str().unwrap_or("the weights")),
                    Some("error") => t += &format!(" · no voice: {}", s["voice_detail"].as_str().unwrap_or("?")),
                    _ => t += " · no voice (not installed)",
                }
                t
            }
            _ if mondrian => "Listening for Mondrian… tune the dial to the frequency stations give (USB); the signal sits 350–2650 Hz above it and is found up to about 200 Hz off.".into(),
            Some("sync") => {
                let mut t = format!(
                    "Receiving FreeDV · {:.0} dB SNR · {:+.0} Hz off tune",
                    s["snr_db"].as_f64().unwrap_or(0.0),
                    s["freq_offset_hz"].as_f64().unwrap_or(0.0)
                );
                if let Some(n) = s["overs"].as_u64().filter(|n| *n > 0) {
                    t += &format!(" · {n} transmissions heard");
                }
                if let Some(c) = s["callsign"].as_str().filter(|c| !c.is_empty()) {
                    t += &format!(" · last callsign {c}");
                }
                t
            }
            Some("desktop_only") => "FreeDV needs the desktop app: the browser cannot load the decoder.".into(),
            Some("error") => format!("The decoder could not start: {}", s["message"].as_str().unwrap_or("?")),
            Some("not_installed") => "Install the decoder above to hear FreeDV.".into(),
            _ => "Listening for FreeDV… tune the dial to the frequency stations give (USB); the signal sits about 1–3 kHz above it.".into(),
        };
        ui.label(RichText::new(status).color(theme::TEXT_DIM)).on_hover_text(
            "Receiving: the decoder found a FreeDV signal and plays its speech. Below about 0 dB SNR the speech breaks up. 'Off tune' is how far the signal is from where the decoder expects it; it follows a few tens of Hz by itself.",
        );
        match s["mistune"].as_i64() {
            Some(1) => {
                ui.label(RichText::new("⬆ The signal is a little too high: tune up by about 60 Hz.").color(theme::WARN));
            }
            Some(-1) => {
                ui.label(RichText::new("⬇ The signal is a little too low: tune down by about 60 Hz.").color(theme::WARN));
            }
            _ => {}
        }
        let Some(id) = self.rig.dec.channel else { return };
        ui.horizontal(|ui| {
            ui.label("Mode");
            let now = s["mode"].as_str().unwrap_or("v1");
            let mut pick = None;
            for (m, label, tip) in [
                ("v1", "RADE V1", "FreeDV 2's mode, which most stations use"),
                ("v2", "RADE V2", "FreeDV 3's newer, narrower mode"),
                ("mondrian", "Mondrian", "Mondrian, neural HF voice outside FreeDV (signal Mondrian 1): 2.3 kHz wide, sends the station's callsign and locator"),
            ] {
                if ui.selectable_label(now == m, label).on_hover_text(tip).clicked() && now != m {
                    pick = Some(m);
                }
            }
            if let Some(m) = pick {
                self.rig.engine.send(Command::SetChannelSettings { id, settings: json!({ "mode": m }) });
                self.rig.dec.freedv["mode"] = m.into();
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                ui.add_space(12.0);
                if crate::ui::transcribe::row_button(ui, self.rig.stt.0.contains_key(&id)) {
                    self.toggle_transcribe(id);
                }
                ui.label(RichText::new("Transcribe what is said").small().color(theme::TEXT_DIM));
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        if mondrian && self.prefs.net.hamdv {
            ui.label(RichText::new("Reporting to the public map hamdv.rfcake.com (Settings › Network)").small().color(theme::TEXT_DIM));
        }
        if mondrian {
            self.mondrian_displays(ui);
        }
        self.freedv_stations(ui, mondrian);
    }

    /// Mondrian's receiver displays: constellation, SNR per carrier, impulse response, search.
    fn mondrian_displays(&self, ui: &mut egui::Ui) {
        let d = &self.rig.dec.mondrian;
        let vals = |k: &str| -> Vec<f32> { d[k].as_array().into_iter().flatten().filter_map(Value::as_f64).map(|v| v as f32).collect() };
        let threshold = d["search_threshold"].as_f64().map(|t| t as f32);
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Constellation").small().color(theme::TEXT_DIM));
                crate::ui::decoders::constellation(ui, &d["constellation"]);
            })
            .response
            .on_hover_text("The last frame's 188 equalized carriers. The voice carriers are the speech network's own values, so they form a cloud, not a grid; the station ID's carriers sit at +1 and −1 on the horizontal axis.");
            ui.vertical(|ui| {
                ui.label(RichText::new("SNR per carrier").small().color(theme::TEXT_DIM));
                trace(ui, &vals("carrier_snr_db"), None, true);
            })
            .response
            .on_hover_text("Each of the 47 carriers' SNR in dB, 350 Hz on the left to 2650 Hz on the right. A dip is a notch from multipath or an interfering signal; the speech network treats those carriers as missing.");
            ui.vertical(|ui| {
                ui.label(RichText::new("Impulse response").small().color(theme::TEXT_DIM));
                trace(ui, &vals("impulse"), None, false);
            })
            .response
            .on_hover_text("The channel as the latest pilot saw it, from 1.5 ms before the receiver's timing to 6.4 ms after. One spike is a single path; more spikes are echoes from the ionosphere's layers.");
            ui.vertical(|ui| {
                ui.label(RichText::new("Search").small().color(theme::TEXT_DIM));
                trace(ui, &vals("search"), threshold, false);
            })
            .response
            .on_hover_text("What the last search for a signal saw: the pilot correlation over 240 ms, as a ratio to its mean. A spike above the line locks the receiver. Searches run only while nothing is locked.");
        });
    }

    /// The stations whose callsign this receiver read (Mondrian's station ID, RADE V1's end of
    /// over), newest first.
    fn freedv_stations(&self, ui: &mut egui::Ui, mondrian: bool) {
        let heard: Vec<_> = self.rig.dec.log.iter().filter(|(_, _, p)| p["signal"].is_string()).take(30).collect();
        if heard.is_empty() {
            let hint = if mondrian { "No station ID read yet: it repeats every 4.8 s and needs no voice download." } else { "No callsign read yet: a FreeDV 2 station (RADE V1) sends it when it ends a transmission." };
            ui.label(RichText::new(hint).small().color(theme::TEXT_DIM));
            return;
        }
        ui.label(RichText::new("Stations heard").strong());
        for (t, line, _) in heard {
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::ui::decoders::clock(self.now, *t)).small().color(theme::TEXT_DIM));
                ui.label(RichText::new(line).monospace());
            });
        }
    }

    /// The install section: only while the decoder is missing, or being built.
    #[cfg(not(target_arch = "wasm32"))]
    fn freedv_install(&mut self, ui: &mut egui::Ui, s: &Value) {
        let job = install::JOB.lock().unwrap();
        let missing = s["state"] == "not_installed";
        if !missing && !job.running && job.result.is_none() {
            return;
        }
        let mut start = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if missing && !job.running {
                ui.label(RichText::new("The FreeDV decoder is not installed").strong());
                ui.label(
                    "RustSDR uses the FreeDV project's own decoder (librade, BSD licence) but does not include it. \
                     Install downloads its source from GitHub (about 46 MB), checks it, builds it on this computer \
                     (a minute or two) and keeps only the finished library in RustSDR's settings folder.",
                );
                if let Some(m) = sdr_freedv::install::missing_tools() {
                    ui.label(RichText::new(format!("First: {m}. Then press Install.")).color(theme::WARN));
                }
                start = ui.button("⬇  Install FreeDV decoder").on_hover_text("The same as `rustsdr freedv install` on the command line").clicked();
            }
            if job.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(job.lines.last().map_or("Starting…", String::as_str));
                });
            }
            match &job.result {
                Some(Ok(path)) => {
                    ui.label(RichText::new(format!("Installed: {path}. The receiver picks it up within a few seconds.")).color(theme::GOOD));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("Install failed: {e}")).color(theme::BAD));
                }
                None => {}
            }
        });
        drop(job);
        if start {
            install::start(ui.ctx().clone(), |c, p| sdr_freedv::install::install(c, p, || false));
        }
    }

    /// Mondrian's install section: while its voice weights are missing, or being downloaded.
    #[cfg(not(target_arch = "wasm32"))]
    fn mondrian_install(&mut self, ui: &mut egui::Ui, s: &Value) {
        let job = install::JOB.lock().unwrap();
        let missing = s["voice"] == "not_installed" && sdr_freedv::mondrian::weights().is_none();
        if !missing && !job.running && job.result.is_none() {
            return;
        }
        let mut pick = None;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if missing && !job.running {
                ui.label(RichText::new("The Mondrian voice is not installed").strong());
                ui.label(
                    "The station ID, SNR and tuning work without it. To hear the speech, RustSDR needs the speech network's \
                     weights from the mondrian-vocoder project (MIT licence; trained on CC BY 4.0 speech), which it does \
                     not include. Install downloads them from GitHub, checks them against the checksum the project publishes \
                     and keeps them in RustSDR's settings folder.",
                );
                ui.horizontal(|ui| {
                    for (lite, (_, _, _, what), tip) in [
                        (false, sdr_freedv::mondrian::FULL, "The full network: the best sound"),
                        (true, sdr_freedv::mondrian::LITE, "A quarter of the computing and a fifth of the download; a little rougher on good signals"),
                    ] {
                        if ui.button(format!("⬇  Install {what}")).on_hover_text(tip).clicked() {
                            pick = Some(lite);
                        }
                    }
                });
            }
            if job.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(job.lines.last().map_or("Starting…", String::as_str));
                });
            }
            match &job.result {
                Some(Ok(path)) => {
                    ui.label(RichText::new(format!("Installed: {path}. The receiver picks it up within a few seconds.")).color(theme::GOOD));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("Install failed: {e}")).color(theme::BAD));
                }
                None => {}
            }
        });
        drop(job);
        if let Some(lite) = pick {
            install::start(ui.ctx().clone(), move |c, p| sdr_freedv::mondrian::install(c, lite, p, || false));
        }
    }
}
