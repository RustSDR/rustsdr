//! Licence registers: Settings › Licences downloads them; the spectrum cursor readout and
//! [`App::licences_at`] show who is licensed on a frequency.

use super::theme;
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

#[derive(Default)]
pub(crate) struct Licences {
    download: Option<Download>,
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
        ui.label("Hover over the spectrum to see who is licensed to transmit there (\"Licensed to: …\"), from official open government registers. A register is downloaded only when you press its button; nothing about you is sent.");
        ui.label(RichText::new("Amateur licences are not included. Set your location on the Map (Place pin on map, or type it) to see nearby stations first.").small().color(theme::TEXT_DIM));
        let cfg = crate::app::config_dir();
        let mut start = None;
        theme::section(ui, "Registers");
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
