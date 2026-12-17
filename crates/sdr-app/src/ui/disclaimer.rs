//! First start: a disclaimer about the law on receiving radio. The answer is appended to
//! `disclaimer.log` in the settings folder; once it holds an acceptance it is never asked again.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Bump when the text changes in substance: everyone is asked again.
const VERSION: u32 = 1;

const TEXT: &str = "Receiving radio is regulated, and the rules differ from country to country. In many countries it is forbidden to listen to, record, decode or pass on some transmissions (for example police, emergency services, mobile phones, and private or encrypted communication), and some receivers and detectors may only be used with a licence or permission.

RustSDR is for learning, and it only receives. By continuing you confirm that you know the rules where you use it, and that if you choose to listen to, decode or record a transmission, you have the licence or permission it needs, or it is legal for anyone to receive. You are responsible for how you use it.";

/// The log whose acceptance is still missing, if the question must be asked.
pub(crate) fn pending(log: PathBuf) -> Option<PathBuf> {
    (!accepted(&log)).then_some(log)
}

fn accepted(log: &Path) -> bool {
    let mark = format!("accepted disclaimer v{VERSION}");
    std::fs::read_to_string(log).is_ok_and(|s| s.lines().any(|l| l.contains(&mark)))
}

fn record(log: &Path, answer: &str) -> std::io::Result<()> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    // The browser build has no settings folder, so it never gets here.
    #[cfg(not(target_arch = "wasm32"))]
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    #[cfg(target_arch = "wasm32")]
    let now = "";
    writeln!(f, "{now} {answer} disclaimer v{VERSION} (RustSDR {})", env!("CARGO_PKG_VERSION"))
}

impl App {
    /// Tests: ask, recording the answer in `log`.
    pub fn ask_disclaimer(&mut self, log: PathBuf) {
        self.disclaimer = pending(log);
    }

    pub(crate) fn disclaimer_window(&mut self, ctx: &egui::Context) {
        let Some(log) = self.disclaimer.clone() else { return };
        let (mut accept, mut quit) = (false, false);
        egui::Modal::new(egui::Id::unique("disclaimer")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading("Before you start");
            ui.add_space(6.0);
            ui.label(TEXT);
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Your answer is kept in {} and you are asked only once.", log.display())).small().color(theme::TEXT_DIM));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                accept = ui.button(RichText::new("I understand and accept").strong()).clicked();
                quit = ui.button("Quit").clicked();
            });
        });
        if accept {
            if let Err(e) = record(&log, "accepted") {
                self.error(format!("Could not write {}: {e}", log.display()));
            }
            self.disclaimer = None;
        } else if quit {
            let _ = record(&log, "declined");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn asked_until_accepted() {
        let log = std::env::temp_dir().join(format!("rustsdr-disclaimer-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        assert!(super::pending(log.clone()).is_some());
        super::record(&log, "declined").unwrap();
        assert!(super::pending(log.clone()).is_some(), "declining asks again next time");
        super::record(&log, "accepted").unwrap();
        assert!(super::pending(log.clone()).is_none());
        let _ = std::fs::remove_file(&log);
    }
}
