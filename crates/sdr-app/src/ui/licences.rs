//! Licence registers: Settings › Licences downloads them; the spectrum cursor readout and
//! [`App::licences_at`] show who is licensed on a frequency.

use super::theme;
use crate::app::fmt_hz;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_licences::{Licence, SOURCES, Source};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Download {
    src: &'static Source,
    status: Arc<Mutex<String>>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<usize, String>>>>,
}

/// The licences found and how many the register has in all, or why it failed.
type DkAnswer = Result<(Vec<Licence>, usize), String>;

/// A live question to the Danish register: the frequency and tolerance asked, and its answer.
pub(crate) struct DkLookup {
    hz: f64,
    tol: f64,
    result: Arc<Mutex<Option<DkAnswer>>>,
}

#[derive(Default)]
pub(crate) struct Licences {
    download: Option<Download>,
    pub(crate) dk: Option<DkLookup>,
    /// Last cursor lookup: (frequency bucket, tolerance) and its lines.
    cache: Option<((u64, u64), Vec<String>)>,
}

impl App {
    /// Licences within `tol_hz` of `hz` in the downloaded registers, closest frequency first,
    /// then nearest to the user's location (Settings › location). Empty if none downloaded.
    pub(crate) fn licences_at(&self, hz: f64, tol_hz: f64, limit: usize) -> Vec<Licence> {
        let Some(cfg) = crate::app::config_dir() else {
            return Vec::new();
        };
        sdr_licences::lookup(&cfg, hz.max(0.0) as u64, tol_hz as u64, self.prefs.location, limit)
    }

    /// Up to three "Licensed to: …" lines for the cursor readout; cached while the cursor stays
    /// within a quarter of the tolerance.
    pub(crate) fn licence_lines(&mut self, hz: f64, tol_hz: f64) -> Vec<String> {
        let tol = tol_hz as u64;
        let key = (hz.max(0.0) as u64 / (tol / 4).max(1), tol);
        if let Some((k, lines)) = &self.licences.cache
            && *k == key
        {
            return lines.clone();
        }
        let lines: Vec<String> = self
            .licences_at(hz, tol_hz, 3)
            .iter()
            .map(|l| match l.distance_km {
                Some(d) => format!("{} ({d:.0} km)", l.summary()),
                None => l.summary(),
            })
            .collect();
        self.licences.cache = Some((key, lines.clone()));
        lines
    }

    /// Identify: asks the Danish frequency register live (one request, on click) who holds
    /// a licence to send within `tol` of `hz`, and lists them nearest first.
    pub(crate) fn dk_register_ui(&mut self, ui: &mut egui::Ui, hz: f64, tol: f64) {
        let (lo, hi) = ((hz - tol).max(0.0) as u64, (hz + tol) as u64);
        let ask = ui
            .button("🔎  Who may send here? (Danish frequency register)")
            .on_hover_text(format!(
                "Asks the Danish Agency for Digital Government's public frequency register (frekvensregister.sdfi.dk) which licences send between {} and {}: holder, service, place and how far from you. Only the frequency is sent. Licence-free devices (433/868 MHz sensors, PMR446) have no licence.",
                fmt_hz(lo as f64),
                fmt_hz(hi as f64)
            ))
            .clicked();
        if ask {
            let result = Arc::new(Mutex::new(None));
            let (r, ctx, near) = (result.clone(), ui.ctx().clone(), self.prefs.location);
            std::thread::spawn(move || {
                let got = sdr_licences::dk::lookup(hz.max(0.0) as u64, tol as u64, near);
                *r.lock().unwrap() = Some(got);
                ctx.request_repaint();
            });
            self.licences.dk = Some(DkLookup { hz, tol, result });
        }
        let Some(dk) = self.licences.dk.as_ref().filter(|d| d.hz == hz && d.tol == tol) else { return };
        let link = sdr_licences::dk::url(lo, hi);
        match &*dk.result.lock().unwrap() {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Asking the Danish frequency register…");
                });
            }
            Some(Err(e)) => {
                ui.colored_label(theme::BAD, e);
            }
            Some(Ok((found, total))) if found.is_empty() => {
                ui.label(RichText::new("No Danish licence sends here: a licence-free device, a foreign station, or one without a licence.").color(theme::TEXT_DIM));
                ui.hyperlink_to(RichText::new("Open the search in the register").small(), &link);
            }
            Some(Ok((found, total))) => {
                egui::Grid::new("dk-register").num_columns(5).striped(true).spacing([12.0, 2.0]).show(ui, |ui| {
                    for l in found {
                        // A licence for a whole band shows the band.
                        ui.label(match l.bandwidth_hz.filter(|b| *b >= 200_000) {
                            Some(b) => format!("{}–{}", fmt_hz((l.freq_hz - b / 2) as f64), fmt_hz((l.freq_hz + b / 2) as f64)),
                            None => fmt_hz(l.freq_hz as f64),
                        });
                        ui.label(RichText::new(&l.licensee).strong());
                        ui.label(&l.service);
                        ui.label(match l.distance_km {
                            Some(d) => format!("{} ({d:.0} km)", l.town),
                            None => l.town.clone(),
                        });
                        ui.label(RichText::new(&l.id).small().color(theme::TEXT_DIM))
                            .on_hover_text(format!("Licence {} · expires {}", l.id, if l.expiry.is_empty() { "?" } else { &l.expiry }));
                        ui.end_row();
                    }
                });
                let more = if *total > found.len() { format!("{} of {total} shown: open the whole list in the register", found.len()) } else { "Open in the register".into() };
                ui.hyperlink_to(RichText::new(more).small(), &link);
            }
        }
    }

    /// Every frame: finish a download.
    pub(crate) fn licences_frame(&mut self) {
        let finished = self
            .licences
            .download
            .as_ref()
            .and_then(|d| Some((d.src, d.result.lock().unwrap().take()?)));
        if let Some((src, r)) = finished {
            self.licences.download = None;
            self.licences.cache = None;
            match r {
                Ok(n) => self.toast(format!("{} licence register ready ({n} new frequencies)", src.country), false),
                Err(e) if e == "cancelled" => {}
                Err(e) => self.error(e),
            }
        }
    }

    pub(crate) fn licence_settings(&mut self, ui: &mut egui::Ui) {
        let cfg = crate::app::config_dir();
        let mut start = None;
        if theme::fold(ui, "Registers", "Hover over the spectrum to see who is licensed to transmit there (\"Licensed to: …\"), from official open government registers. A register is downloaded only when you press its button; nothing about you is sent. Amateur licences are not included. Set your location on the Map (Set your location, or type it) to see nearby stations first.") {
        ui.label(RichText::new("Download your country's register; the spectrum then names who transmits there.").color(theme::TEXT_DIM));
        egui::Grid::new("licences").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
            for src in SOURCES {
                ui.vertical(|ui| {
                    // A Grid sizes columns to their narrowest content; give the names room.
                    ui.set_width(280.0);
                    ui.label(RichText::new(src.country).strong());
                    ui.label(RichText::new(src.publisher).small().color(theme::TEXT_DIM));
                    ui.hyperlink_to(RichText::new(src.licence).small(), src.licence_url)
                        .on_hover_text(format!("{}. Opens the terms in your browser.", src.credit));
                });
                let updated = cfg.as_ref().and_then(|c| sdr_licences::updated(c, src));
                ui.label(RichText::new(match updated {
                    Some(t) => match t.elapsed().map_or(0, |d| d.as_secs() / 86_400) {
                        0 => "Updated today".to_string(),
                        1 => "Updated yesterday".to_string(),
                        n => format!("Updated {n} days ago"),
                    },
                    None => "Not downloaded".into(),
                }).color(theme::TEXT_DIM));
                match &self.licences.download {
                    Some(d) if std::ptr::eq(d.src, src) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(d.status.lock().unwrap().as_str()).small().monospace());
                            if ui.small_button("✖").on_hover_text("Stop the download").clicked() {
                                d.cancel.store(true, Ordering::Relaxed);
                            }
                        });
                    }
                    busy => {
                        let label = if updated.is_some() { "⟳  Update".to_string() } else { format!("⬇  Download ({} MB)", src.mb) };
                        if ui
                            .add_enabled(busy.is_none() && cfg.is_some(), egui::Button::new(label).small())
                            .on_hover_text(format!("Download the {} register from {} (about {} MB) and keep an index of frequency, licensee, service and town in the settings folder (USA: about 250 MB on disk). Update fetches only files that changed.", src.country, src.publisher, src.mb))
                            .on_disabled_hover_text("Another register is downloading; one at a time")
                            .clicked()
                        {
                            start = Some(src);
                        }
                    }
                }
                ui.end_row();
            }
        });
        }
        if let (Some(src), Some(cfg)) = (start, cfg) {
            let d = Download {
                src,
                status: Arc::new(Mutex::new("starting…".into())),
                cancel: Default::default(),
                result: Default::default(),
            };
            let (status, cancel, result, ctx) = (d.status.clone(), d.cancel.clone(), d.result.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let r = sdr_licences::download(
                    &cfg,
                    src,
                    |s| {
                        *status.lock().unwrap() = s;
                        ctx.request_repaint();
                    },
                    || cancel.load(Ordering::Relaxed),
                );
                *result.lock().unwrap() = Some(r);
                ctx.request_repaint();
            });
            self.licences.download = Some(d);
        }
    }
}
