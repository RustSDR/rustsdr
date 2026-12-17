//! "Diagnose a radio" window: runs the USB radio diagnostics (`sdr-diagnose`) and shows the
//! Markdown report to copy or save, for a radio RustSDR does not list or cannot open.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use std::sync::mpsc;

#[derive(Default)]
pub(crate) struct Diagnose {
    pub open: bool,
    report: Option<String>,
    running: Option<mpsc::Receiver<String>>,
}

/// USB radios open in any tab (the diagnostics cannot probe those).
fn usb_radios_open(app: &App) -> Vec<String> {
    std::iter::once(&app.rig)
        .chain(app.rigs.iter().flatten())
        .filter_map(|r| r.device.as_ref())
        .filter(|d| matches!(d.driver.as_str(), "rtlsdr" | "hackrf" | "msi2500"))
        .map(|d| d.label.clone())
        .collect()
}

impl App {
    pub(crate) fn diagnose_window(&mut self, ctx: &egui::Context) {
        if !self.diagnose.open {
            return;
        }
        if let Some(rx) = &self.diagnose.running {
            match rx.try_recv() {
                Ok(r) => {
                    self.diagnose.report = Some(r);
                    self.diagnose.running = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.diagnose.report = Some("The diagnostics stopped unexpectedly.".into());
                    self.diagnose.running = None;
                }
            }
        }
        let mut open = true;
        self.managed_window(
            ctx,
            "diagnose",
            "🔍  Diagnose a radio",
            &mut open,
            [640.0, 560.0],
            |app, ui| app.diagnose_body(ui),
        );
        if !open {
            self.diagnose.open = false;
        }
    }

    fn diagnose_body(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::Label::new(
                RichText::new(
                    "For a radio RustSDR does not list, or lists but cannot open. This looks at the USB devices that could be radios \
                     and, for RTL-SDR sticks, asks which tuner chip is inside. It only reads: nothing on the radio is changed. \
                     Send the report to the RustSDR developers, or give it to an AI assistant to help write a driver. \
                     Serial numbers are left out.",
                )
                .color(theme::TEXT_DIM),
            )
            .wrap(),
        );
        ui.add_space(6.0);
        let busy = usb_radios_open(self);
        if !busy.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "⚠ Open in RustSDR, so they cannot be probed: {}.",
                        busy.join(", ")
                    ))
                    .color(theme::WARN),
                );
                if ui
                    .small_button("Close them")
                    .on_hover_text("Close every USB radio in every tab")
                    .clicked()
                {
                    self.rig.engine.send(Command::CloseDevice);
                    for r in self.rigs.iter_mut().flatten() {
                        r.engine.send(Command::CloseDevice);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            let running = self.diagnose.running.is_some();
            if ui
                .add_enabled(!running, egui::Button::new("▶  Run diagnostics"))
                .on_hover_text("Takes a few seconds")
                .clicked()
            {
                self.diagnose.report = None;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(sdr_diagnose::report(false));
                    });
                    self.diagnose.running = Some(rx);
                }
                #[cfg(target_arch = "wasm32")]
                {
                    self.diagnose.report = Some(sdr_diagnose::report(false));
                }
            }
            if running {
                ui.spinner();
                ui.label("Looking at the USB devices…");
            }
            if let Some(r) = self.diagnose.report.clone() {
                if ui.button("📋  Copy report").clicked() {
                    ui.ctx().copy_text(r.clone());
                    self.toast("Report copied", false);
                }
                #[cfg(not(target_arch = "wasm32"))]
                if ui.button("💾  Save…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_file_name("rustsdr-radio-report.md")
                        .save_file()
                {
                    match std::fs::write(&path, &r) {
                        Ok(()) => self.toast(format!("Saved {}", path.display()), false),
                        Err(e) => self.error(format!("Could not write {}: {e}", path.display())),
                    }
                }
            }
        });
        if let Some(r) = &self.diagnose.report {
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(r).monospace().small())
                            .wrap()
                            .selectable(true),
                    );
                });
        }
    }
}
