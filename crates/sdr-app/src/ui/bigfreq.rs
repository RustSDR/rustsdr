//! The selected receiver's frequency in big digits (a tab, readable across the room), and on the
//! desktop an option to speak it once it settles, through the operating system's own speech.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};

/// Seconds the frequency must stay put before it is spoken.
#[cfg(not(target_arch = "wasm32"))]
const SETTLE_S: f64 = 1.0;

#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct BigFreq {
    pub(crate) show: bool,
    speak: bool,
    /// Last frequency seen, when it last changed, and the last one spoken.
    last_hz: f64,
    changed_at: f64,
    spoken_hz: f64,
}

/// 145500000 → "145.500 000" (MHz, 1 Hz resolution, digits grouped in threes).
pub(crate) fn big_digits(hz: f64) -> String {
    let s = format!("{:.6}", hz / 1e6);
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    format!("{int}.{} {}", &frac[..3], &frac[3..])
}

/// What is spoken: MHz (kHz below 1 MHz) without trailing zeros, e.g. "145.5 megahertz".
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spoken_text(hz: f64) -> String {
    let (v, unit, digits) = if hz.abs() >= 1e6 { (hz / 1e6, "megahertz", 6) } else { (hz / 1e3, "kilohertz", 3) };
    let s = format!("{v:.digits$}");
    format!("{} {unit}", s.trim_end_matches('0').trim_end_matches('.'))
}

/// Speaks `text` with the OS's speech (macOS `say`, Windows System.Speech, Linux `spd-say` or
/// `espeak`), in the background. Missing speech is silently skipped.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn speak(text: String) {
    use std::process::{Command, Stdio};
    std::thread::spawn(move || {
        let run = |prog: &str, args: &[&str]| {
            Command::new(prog).args(args).env("RUSTSDR_SAY", &text).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
        };
        if cfg!(target_os = "macos") {
            run("say", &[&text]);
        } else if cfg!(windows) {
            // Read from the environment: decoded text (pager messages) must not become script.
            run("powershell", &["-NoProfile", "-Command", "Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak($env:RUSTSDR_SAY)"]);
        } else if !run("spd-say", &["--wait", &text]) {
            run("espeak", &[&text]);
        }
    });
}

impl App {
    fn tuned_hz(&self) -> Option<f64> {
        self.rig.device.as_ref()?;
        Some(self.rig.center_hz + self.selected_channel()?.offset_hz)
    }

    pub(crate) fn bigfreq_window(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.bigfreq.speak
            && let Some(hz) = self.tuned_hz()
        {
            let (now, b) = (self.now, &mut self.bigfreq);
            if hz != b.last_hz {
                (b.last_hz, b.changed_at) = (hz, now);
            }
            if hz != b.spoken_hz {
                if now - b.changed_at >= SETTLE_S {
                    b.spoken_hz = hz;
                    speak(spoken_text(hz));
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(SETTLE_S));
                }
            }
        }
        if !self.bigfreq.show {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "bigfreq", "🔢  Frequency", &mut open, [720.0, 320.0], |app, ui| app.bigfreq_body(ui));
        self.bigfreq.show = open;
    }

    fn bigfreq_body(&mut self, ui: &mut egui::Ui) {
        ui.add_space(12.0);
        match self.tuned_hz() {
            Some(hz) => {
                let size = (ui.available_width() / 9.0).clamp(40.0, 160.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(big_digits(hz)).monospace().size(size).color(theme::TEXT));
                    ui.label(RichText::new("MHz").size(size * 0.4).color(theme::TEXT_DIM));
                });
                if let Some(c) = self.selected_channel() {
                    let (mode, ..) = crate::app::mode_info(c.settings.mode);
                    ui.label(RichText::new(format!("{mode}   ·   filter {}", crate::app::fmt_hz(c.settings.bandwidth_hz))).size(size * 0.3).color(theme::TEXT_DIM));
                }
            }
            None => _ = ui.label(RichText::new("Open a radio (or the demo) and select a receiver.").color(theme::TEXT_DIM)),
        }
        ui.add_space(12.0);
        #[cfg(not(target_arch = "wasm32"))]
        if ui
            .checkbox(&mut self.bigfreq.speak, "Speak the frequency when it settles")
            .on_hover_text("Says the selected receiver's frequency aloud once it has stayed put for a second, using this computer's own speech (macOS say, Windows speech, or spd-say/espeak on Linux if installed). Keeps speaking while this tab is closed.")
            .changed()
        {
            // Speak the current one too, once it is settled.
            self.bigfreq.spoken_hz = f64::NAN;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_are_grouped() {
        assert_eq!(big_digits(145_500_000.0), "145.500 000");
        assert_eq!(big_digits(7_074_123.0), "7.074 123");
        assert_eq!(big_digits(1_090_000_000.0), "1090.000 000");
    }

    #[test]
    fn spoken_text_drops_trailing_zeros() {
        assert_eq!(spoken_text(145_500_000.0), "145.5 megahertz");
        assert_eq!(spoken_text(7_074_000.0), "7.074 megahertz");
        assert_eq!(spoken_text(446_006_250.0), "446.00625 megahertz");
        assert_eq!(spoken_text(100_000_000.0), "100 megahertz");
        assert_eq!(spoken_text(810_000.0), "810 kilohertz");
        assert_eq!(spoken_text(198_500.0), "198.5 kilohertz");
    }
}
