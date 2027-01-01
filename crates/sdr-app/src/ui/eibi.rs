//! The EiBi shortwave broadcast schedule in the app: download a season on request (like the
//! Signal ID database), show the station on the tuned frequency and what is on air now in Listen,
//! and a scan that logs, per broadcast band, which scheduled broadcasts were actually heard.
//! Desktop only: the download and the on-disk cache are native. Data credit: see [`sdr_eibi::CREDIT`].

use super::decoders::unix_now;
use super::theme;
use crate::app::{App, config_dir};
use chrono::{Datelike, Timelike};
use eframe::egui::{self, RichText};
use sdr_eibi::{Entry, HeardLog};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// A receiver counts as hearing a broadcast when its signal sits this far above its own noise
/// floor (the "strong" threshold the Receivers list already uses).
const HEARD_DB: f32 = 10.0;

enum Msg {
    Done,
    Failed(String),
}

struct Job {
    rx: Receiver<Msg>,
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub(crate) struct Eibi {
    pub(crate) open: bool,
    /// The EiBi season code the user typed (e.g. an A- or B-season code).
    season: String,
    job: Option<Job>,
    status: Option<String>,
    /// The loaded schedule and the season it came from.
    schedule: Vec<Entry>,
    loaded: String,
    /// Loading the installed schedule has been tried once (so Listen does not retry every frame).
    tried: bool,
    /// The running scan's heard log over [`schedule`](Self::schedule); `None` when not scanning.
    scan: Option<HeardLog>,
}

/// Minutes past 00:00 UTC and the ISO weekday (1 = Mon … 7 = Sun) for a Unix time.
fn utc_parts(unix: f64) -> (u16, u8) {
    let t = chrono::DateTime::from_timestamp(unix.floor() as i64, 0).unwrap_or_default();
    ((t.hour() * 60 + t.minute()) as u16, t.weekday().number_from_monday() as u8)
}

/// The time, language and band of a scheduled broadcast, for the line under its station name.
fn detail(e: &Entry) -> String {
    let mut s = e.time_text();
    if !e.language.is_empty() {
        s += &format!(" · {}", e.language);
    }
    if !e.band().is_empty() {
        s += &format!(" · {}", e.band());
    }
    s
}

impl App {
    /// Loads the installed schedule once, so Listen can show "on air now" without opening the tool.
    fn eibi_ensure_loaded(&mut self) {
        if self.eibi.tried {
            return;
        }
        self.eibi.tried = true;
        if let Some(cfg) = config_dir() {
            if self.eibi.season.trim().is_empty()
                && let Some(first) = sdr_eibi::installed(&cfg).into_iter().next()
            {
                self.eibi.season = first;
            }
            if !self.eibi.season.trim().is_empty() {
                self.eibi_load();
            }
        }
    }

    /// Reads the chosen season's cached CSV into memory (empty when it is not downloaded).
    fn eibi_load(&mut self) {
        let season = self.eibi.season.trim().to_string();
        if let Some(cfg) = config_dir() {
            self.eibi.schedule = sdr_eibi::load(&cfg, &season);
            self.eibi.loaded = season;
            self.eibi.scan = None;
            self.eibi.tried = true;
        }
    }

    /// Starts downloading the chosen season's schedule on its own thread (only on request).
    fn eibi_download(&mut self) {
        let season = self.eibi.season.trim().to_string();
        if !sdr_eibi::season_ok(&season) {
            self.eibi.status = Some("Type a season code first (letters and digits only).".into());
            return;
        }
        let Some(cfg) = config_dir() else {
            self.eibi.status = Some("No place to save the schedule.".into());
            return;
        };
        if self.eibi.job.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let job = Job { rx, done: Default::default(), cancel: Default::default() };
        let (done, cancel, ctx) = (job.done.clone(), job.cancel.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let progress = |n: u64, _total: u64| {
                // Repaint once per 64 KB, not per network packet.
                if done.swap(n, Ordering::Relaxed) >> 16 != n >> 16 {
                    ctx.request_repaint();
                }
            };
            let r = sdr_eibi::download(&cfg, &season, progress, || cancel.load(Ordering::Relaxed));
            _ = tx.send(match r {
                Ok(_) => Msg::Done,
                Err(e) => Msg::Failed(e),
            });
            ctx.request_repaint();
        });
        self.eibi.job = Some(job);
        self.eibi.status = None;
    }

    /// Every frame: finish a download, feed a running scan, and draw the tool page when open.
    pub(crate) fn eibi_frame(&mut self, ctx: &egui::Context) {
        if let Some(j) = &self.eibi.job
            && let Ok(msg) = j.rx.try_recv()
        {
            self.eibi.job = None;
            match msg {
                Msg::Done => {
                    self.eibi_load();
                    self.eibi.status = Some(format!("Schedule loaded: {} broadcasts.", self.eibi.schedule.len()));
                }
                Msg::Failed(e) => self.eibi.status = Some(e),
            }
        }
        if self.eibi.scan.is_some() {
            self.eibi_scan_tick();
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if !self.eibi.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "eibi", "📻  Broadcast schedule", &mut open, [640.0, 560.0], |app, ui| app.eibi_body(ui));
        if !open {
            self.eibi.open = false;
        }
    }

    /// Marks every scheduled broadcast a live receiver is sitting on with a strong signal as heard.
    fn eibi_scan_tick(&mut self) {
        if self.eibi.schedule.is_empty() {
            return;
        }
        let (utc_min, weekday) = utc_parts(unix_now());
        let center = self.rig.center_hz;
        let fed: Vec<f64> = self
            .rig
            .channels
            .iter()
            .filter(|c| c.floor_db.is_some_and(|f| c.level_db - f >= HEARD_DB))
            .map(|c| center + c.offset_hz)
            .collect();
        if let Some(log) = self.eibi.scan.as_mut() {
            for hz in fed {
                log.heard(&self.eibi.schedule, hz, utc_min, weekday);
            }
        }
    }

    /// "Station · time, language, band" for each broadcast scheduled on `hz` now (the spectrum's
    /// right-click menu).
    pub(crate) fn eibi_on_air_at(&mut self, hz: f64) -> Vec<String> {
        self.eibi_ensure_loaded();
        let (utc_min, weekday) = utc_parts(unix_now());
        let hits = sdr_eibi::on_air(&self.eibi.schedule, hz, sdr_eibi::DEFAULT_TOL_HZ, utc_min, weekday);
        hits.iter().take(4).map(|e| format!("{} · {}", e.station, detail(e))).collect()
    }

    /// Listen's "On air now" fold: the broadcasts scheduled on the tuned frequency right now.
    pub(crate) fn eibi_now_panel(&mut self, ui: &mut egui::Ui, tuned_hz: f64) {
        self.eibi_ensure_loaded();
        if self.eibi.schedule.is_empty() {
            return;
        }
        let (utc_min, weekday) = utc_parts(unix_now());
        let hits = sdr_eibi::on_air(&self.eibi.schedule, tuned_hz, sdr_eibi::DEFAULT_TOL_HZ, utc_min, weekday);
        if !theme::fold(ui, "On air now", "The shortwave broadcast scheduled on this frequency right now, from the EiBi schedule.") {
            return;
        }
        if hits.is_empty() {
            ui.label(RichText::new("Nothing scheduled on this frequency now.").small().color(theme::TEXT_DIM));
            return;
        }
        for e in hits.iter().take(4) {
            ui.label(RichText::new(&e.station).strong());
            ui.label(RichText::new(detail(e)).small().color(theme::TEXT_DIM));
        }
    }

    fn eibi_body(&mut self, ui: &mut egui::Ui) {
        theme::page(
            ui,
            "Broadcast schedule",
            "Shortwave broadcast stations from the EiBi schedule.",
            "Download a season's schedule, then Listen shows the station on your frequency and what is on air now. The scan logs which scheduled broadcasts you actually heard, per band.",
        );
        ui.label(RichText::new(sdr_eibi::CREDIT).small().color(theme::TEXT_DIM));
        ui.add_space(6.0);

        let downloading = self.eibi.job.is_some();
        let (mut download, mut load, mut cancel) = (false, false, false);
        ui.horizontal(|ui| {
            ui.label("Season:");
            ui.add_enabled(!downloading, egui::TextEdit::singleline(&mut self.eibi.season).desired_width(90.0).hint_text("code"))
                .on_hover_text("The EiBi season code of the schedule, for example an A- or B-season code.");
            if downloading {
                let done = self.eibi.job.as_ref().map_or(0, |j| j.done.load(Ordering::Relaxed));
                ui.add(egui::Spinner::new());
                ui.label(RichText::new(format!("{} KB", done / 1000)).small().color(theme::TEXT_DIM));
                cancel = ui.button("Cancel").clicked();
            } else {
                download = ui.add(theme::primary("Download", false)).on_hover_text("Fetch this season's schedule from eibispace.de. Downloaded only when you press this.").clicked();
                load = ui.add_enabled(!self.eibi.season.trim().is_empty(), egui::Button::new("Load")).on_hover_text("Load a season already downloaded, without fetching it again.").clicked();
            }
        });
        if let Some(s) = &self.eibi.status {
            ui.label(RichText::new(s).small().color(theme::TEXT_DIM));
        }
        if download {
            self.eibi_download();
        }
        if load {
            self.eibi_load();
        }
        if cancel && let Some(j) = &self.eibi.job {
            j.cancel.store(true, Ordering::Relaxed);
        }

        ui.separator();
        if self.eibi.schedule.is_empty() {
            ui.label(RichText::new("No schedule loaded. Type a season code and press Download.").color(theme::TEXT_DIM));
            return;
        }
        ui.label(RichText::new(format!("{} broadcasts loaded (season {}).", self.eibi.schedule.len(), self.eibi.loaded)).small().color(theme::TEXT_DIM));

        ui.add_space(6.0);
        if self.eibi.scan.is_some() {
            if ui.add(theme::primary("■  Stop scan", true)).clicked() {
                self.eibi.scan = None;
            }
        } else if ui
            .add(theme::primary("▶  Start scan", false))
            .on_hover_text("While scanning, any receiver sitting on a scheduled frequency with a strong signal marks that broadcast heard. Tune across the bands as it runs.")
            .clicked()
        {
            self.eibi.scan = Some(HeardLog::new(self.eibi.schedule.len(), sdr_eibi::DEFAULT_TOL_HZ));
        }
        if let Some(log) = &self.eibi.scan {
            let rows = log.by_band(&self.eibi.schedule);
            egui::Grid::new("eibi_bands").num_columns(2).striped(true).spacing([16.0, 2.0]).show(ui, |ui| {
                ui.label(RichText::new("Band").strong());
                ui.label(RichText::new("Heard / scheduled").strong());
                ui.end_row();
                for r in rows {
                    ui.label(if r.band.is_empty() { "other" } else { r.band });
                    let col = if r.heard > 0 { theme::GOOD } else { theme::TEXT_DIM };
                    ui.label(RichText::new(format!("{} / {}", r.heard, r.scheduled)).color(col));
                    ui.end_row();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_parts_minute_and_weekday() {
        // 1_700_000_040 s past the epoch is 22:14 UTC on a Tuesday (weekday 2).
        assert_eq!(utc_parts(1_700_000_040.0), (22 * 60 + 14, 2));
        // The Unix epoch: 00:00 UTC on a Thursday.
        assert_eq!(utc_parts(0.0), (0, 4));
    }

    #[test]
    fn detail_joins_time_language_and_band() {
        let e = Entry {
            freq_hz: 6_155_000.0,
            start_min: 300,
            end_min: 450,
            days: 0b0111_1111,
            country: "AUT".into(),
            station: "ORF".into(),
            language: "G".into(),
            target: "Eu".into(),
            site: "Moosbrunn".into(),
        };
        assert_eq!(detail(&e), "0500-0730 UTC · G · 49 m");
        // No language and off the broadcast bands (2000 kHz, between MW and 120 m): just the time.
        let e2 = Entry { freq_hz: 2_000_000.0, language: String::new(), ..e };
        assert_eq!(detail(&e2), "0500-0730 UTC");
    }
}
