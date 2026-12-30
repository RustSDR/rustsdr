//! Packet error rate (receive side): count the decoded frames that carry a known test pattern
//! (an APRS comment, an ISM sensor id, a pager text…) against how many a test transmitter sent,
//! at a known interval, and show the PER. RustSDR sends nothing here: the packets come from
//! another transmitter.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;

pub(crate) struct Per {
    pub(crate) show: bool,
    pattern: String,
    /// Packets the transmitter sends, and seconds between them.
    total: u32,
    interval_s: f64,
    /// App times the test started and stopped, and frames counted in between.
    started: Option<f64>,
    ended: Option<f64>,
    received: u32,
}

impl Default for Per {
    fn default() -> Self {
        Self { show: false, pattern: String::new(), total: 100, interval_s: 5.0, started: None, ended: None, received: 0 }
    }
}

/// A decoded frame carries the test pattern (anywhere in what the decoder reported).
pub(crate) fn matches(payload: &Value, pattern: &str) -> bool {
    !pattern.is_empty() && payload.to_string().contains(pattern)
}

/// Packets sent so far, `elapsed` seconds after the first: one at 0, then one per interval.
pub(crate) fn expected(elapsed: f64, interval_s: f64, total: u32) -> u32 {
    if elapsed < 0.0 || interval_s <= 0.0 {
        return total;
    }
    ((elapsed / interval_s).floor() as u32).saturating_add(1).min(total)
}

/// Packet error rate 0..1 (frames received beyond those expected count as none lost).
pub(crate) fn rate(received: u32, expected: u32) -> f64 {
    if expected == 0 { 0.0 } else { 1.0 - f64::from(received.min(expected)) / f64::from(expected) }
}

impl Per {
    fn running(&self) -> bool {
        self.started.is_some() && self.ended.is_none()
    }

    pub(crate) fn observe(&mut self, payload: &Value) {
        if self.running() && matches(payload, &self.pattern) {
            self.received += 1;
        }
    }
}

impl App {
    pub(crate) fn per_window(&mut self, ctx: &egui::Context) {
        if !self.per.show {
            return;
        }
        if self.per.running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let mut open = true;
        self.managed_window(ctx, "per", "📊  Packet error rate", &mut open, [560.0, 360.0], |app, ui| app.per_body(ui));
        self.per.show = open;
    }

    fn per_body(&mut self, ui: &mut egui::Ui) {
        let now = self.now;
        let p = &mut self.per;
        ui.add(egui::Label::new(RichText::new("Counts decoded frames that contain a test pattern you choose, against the packets a test transmitter sends at a fixed interval. Start the decoder for those packets first (APRS, an ISM sensor, pagers…), then start the test as the first packet goes out. RustSDR does not transmit here.").small().color(theme::TEXT_DIM)).wrap());
        let running = p.running();
        egui::Grid::new("per_setup").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Pattern");
            ui.add_enabled(!running, egui::TextEdit::singleline(&mut p.pattern).hint_text("e.g. PERTEST or a sensor id").desired_width(220.0))
                .on_hover_text("Text that appears in every test packet's decoded output (a callsign, a comment, a sensor id)");
            ui.end_row();
            ui.label("Packets sent");
            ui.add_enabled(!running, egui::DragValue::new(&mut p.total).range(1..=100_000));
            ui.end_row();
            ui.label("Every");
            ui.add_enabled(!running, egui::DragValue::new(&mut p.interval_s).range(0.1..=3600.0).suffix(" s"));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if running {
                if ui.button("■  Stop").clicked() {
                    p.ended = Some(now);
                }
            } else if ui.add_enabled(!p.pattern.is_empty(), egui::Button::new("▶  Start")).on_disabled_hover_text("Type the test pattern first").clicked() {
                (p.started, p.ended, p.received) = (Some(now), None, 0);
            }
        });
        let Some(t0) = p.started else { return };
        let exp = expected(p.ended.unwrap_or(now) - t0, p.interval_s, p.total);
        theme::section(ui, "Result");
        ui.label(RichText::new(format!("{} of {} received   ·   PER {:.1} %", p.received, exp, 100.0 * rate(p.received, exp))).size(20.0).strong());
        if exp >= p.total && running {
            ui.label(RichText::new("All packets should have arrived: press Stop to keep this result.").small().color(theme::TEXT_DIM));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frames_match_their_pattern() {
        let f = json!({ "from": "N0CALL-7", "comment": "PERTEST 0042" });
        assert!(matches(&f, "PERTEST"));
        assert!(matches(&f, "N0CALL-7"));
        assert!(!matches(&f, "OTHER"));
        assert!(!matches(&f, ""));
    }

    #[test]
    fn expected_counts_one_per_interval() {
        assert_eq!(expected(0.0, 5.0, 100), 1);
        assert_eq!(expected(4.9, 5.0, 100), 1);
        assert_eq!(expected(5.0, 5.0, 100), 2);
        assert_eq!(expected(1e6, 5.0, 100), 100);
    }

    #[test]
    fn per_from_counts() {
        assert!((rate(90, 100) - 0.1).abs() < 1e-12);
        assert_eq!(rate(100, 100), 0.0);
        assert_eq!(rate(120, 100), 0.0);
        assert_eq!(rate(0, 0), 0.0);
        assert_eq!(rate(0, 4), 1.0);
    }
}
