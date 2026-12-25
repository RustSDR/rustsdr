//! Error banner: every error gets a plain-language title, what to do about it, and the raw text
//! (copyable) for bug reports.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_diagnose::explain;

pub(crate) struct ErrorBanner {
    pub raw: String,
    pub title: &'static str,
    pub fix: &'static str,
    /// Device to reopen if the user presses Retry.
    pub retry: Option<(String, String)>,
    /// Details shown.
    pub open: bool,
}

impl App {
    /// Shows an error as a banner (replacing an identical one).
    pub(crate) fn error(&mut self, raw: impl Into<String>) {
        let raw = raw.into();
        let (title, fix) = explain(&raw);
        let device_problem = !matches!(
            title,
            "Something went wrong"
                | "No sound output"
                | "That frequency is not in this recording"
                | "Could not open that recording"
                | "Settings could not be saved"
        );
        let retry = self
            .rig
            .last_open
            .clone()
            .filter(|_| device_problem && !self.in_background);
        self.errors.retain(|b| b.raw != raw);
        self.errors.push(ErrorBanner {
            raw,
            title,
            fix,
            retry,
            open: false,
        });
        if self.errors.len() > 3 {
            self.errors.remove(0);
        }
    }

    /// A slim strip per error across the top of the window: what went wrong and the first step on
    /// one short line; Details opens the whole advice, the technical text and Copy error.
    pub(crate) fn error_banners(&mut self, ui: &mut egui::Ui) {
        let mut dismiss = None;
        let mut retry = None;
        let mut diagnose = false;
        for (i, b) in self.errors.iter_mut().enumerate().rev() {
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚠").size(16.0).color(theme::BAD));
                ui.label(RichText::new(b.title).strong().color(theme::TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::named(ui.small_button("Dismiss").on_hover_text("Hide this message"), "Dismiss error").clicked() {
                        dismiss = Some(i);
                    }
                    if ui.add(egui::Button::selectable(b.open, "Details").small()).on_hover_text("Show what to do, the technical message and Copy error").clicked() {
                        b.open = !b.open;
                    }
                    if b.title == "This radio's tuner is not supported yet"
                        && ui.small_button("🔍  Diagnose").on_hover_text("Make a report on this radio for the developers").clicked()
                    {
                        diagnose = true;
                    }
                    if let Some(dev) = &b.retry
                        && ui
                            .small_button("↻  Retry")
                            .on_hover_text("Close and open the radio again, after you have fixed the problem")
                            .clicked()
                    {
                        retry = Some((i, dev.clone()));
                    }
                    // The first step only; the rest is under Details.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let short = super::catalogue::summary(b.fix);
                        ui.add(egui::Label::new(RichText::new(short).color(theme::TEXT_DIM)).truncate()).on_hover_text(b.fix);
                    });
                });
            });
            if b.open {
                egui::Frame::new().inner_margin(egui::Margin { left: 26, bottom: 6, ..Default::default() }).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(b.fix).color(theme::TEXT)).wrap());
                    ui.add(egui::Label::new(RichText::new(&b.raw).small().monospace().color(theme::TEXT_DIM)).wrap());
                    if ui
                        .small_button("📋  Copy error")
                        .on_hover_text("Copy the message and technical details to the clipboard, for a bug report")
                        .clicked()
                    {
                        let report = format!(
                            "{}\n{}\n\nError: {}\nRustSDR {} on {} ({})",
                            b.title,
                            b.fix,
                            b.raw,
                            env!("CARGO_PKG_VERSION"),
                            std::env::consts::OS,
                            std::env::consts::ARCH
                        );
                        ui.ctx().copy_text(report);
                    }
                });
            }
        }
        if diagnose {
            self.diagnose.open = true;
        }
        if let Some((i, (driver, id))) = retry {
            self.errors.remove(i);
            self.reopen(&driver, id);
        } else if let Some(i) = dismiss {
            self.errors.remove(i);
        }
    }
}
