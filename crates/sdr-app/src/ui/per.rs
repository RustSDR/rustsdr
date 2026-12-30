//! Packet error rate (receive side): count the decoded frames that carry a known test pattern
//! (an APRS comment, an ISM sensor id, a pager text…) against how many a test transmitter sent,
//! at a known interval, and show the PER. The packets come from another transmitter, or from the
//! HackRF: "Send test packets…" fills the Transmit tab with them and sends nothing itself; only
//! Send there transmits, through the gate.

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
    /// Index into [`SEND_AS`] of the message the HackRF sends.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    send_as: usize,
    /// The Transmit tab holds this test: counting starts when it goes on air.
    armed: bool,
}

/// Messages the HackRF can send for a test, all ones RustSDR decodes.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const SEND_AS: [&str; 2] = ["APRS", "POCSAG"];

impl Default for Per {
    fn default() -> Self {
        Self { show: false, pattern: String::new(), total: 100, interval_s: 5.0, started: None, ended: None, received: 0, send_as: 0, armed: false }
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

/// The Transmit tab's signal for `total` packets carrying `pattern`, one every `interval_s` (the
/// gap is what each packet leaves of it), and the interval they really get: at least the packet.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn test_signal(send_as: &str, call: &str, pattern: &str, total: u32, interval_s: f64) -> Result<(String, f64), String> {
    let msg = match send_as {
        "APRS" => format!("aprs:{call}>APRS:>{pattern}"),
        // The pager decoder reads short texts as numeric: a longer text keeps it alphanumeric.
        _ => format!("pocsag:1234567,{pattern} packet error rate test"),
    };
    let len = sdr_txmodes::parse(&msg)?.duration_s().unwrap_or_default();
    let every = interval_s.max((len * 10.0).ceil() / 10.0);
    let signal = format!("repeat:{total},{:.3},{msg}", every - len);
    sdr_txmodes::parse(&signal)?;
    Ok((signal, every))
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
        #[cfg(not(target_arch = "wasm32"))]
        if self.per.armed && self.sdr_tx.sending.as_ref().is_some_and(|s| !s.dry) {
            self.per.armed = false;
            (self.per.started, self.per.ended, self.per.received) = (Some(self.now), None, 0);
        }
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
        ui.add(egui::Label::new(RichText::new("Counts decoded frames that contain a test pattern you choose, against the packets a test transmitter sends at a fixed interval. Start the decoder for those packets first (APRS, an ISM sensor, pagers…), then start the test as the first packet goes out, or let the HackRF send them: Send test packets fills the Transmit tab, and the count starts when it goes on air.").small().color(theme::TEXT_DIM)).wrap());
        let running = p.running();
        egui::Grid::new("per_setup").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Pattern");
            theme::named(ui.add_enabled(!running, egui::TextEdit::singleline(&mut p.pattern).hint_text("e.g. PERTEST or a sensor id").desired_width(220.0)), "Test pattern")
                .on_hover_text("Text that appears in every test packet's decoded output (a callsign, a comment, a sensor id)");
            ui.end_row();
            ui.label("Packets sent");
            ui.add_enabled(!running, egui::DragValue::new(&mut p.total).range(1..=100_000));
            ui.end_row();
            ui.label("Every");
            ui.add_enabled(!running, egui::DragValue::new(&mut p.interval_s).range(0.1..=3600.0).suffix(" s"));
            ui.end_row();
            #[cfg(not(target_arch = "wasm32"))]
            {
                ui.label("HackRF sends");
                egui::ComboBox::from_id_salt("per_send_as").selected_text(SEND_AS[p.send_as]).show_ui(ui, |ui| {
                    for (i, k) in SEND_AS.iter().enumerate() {
                        ui.selectable_value(&mut p.send_as, i, *k);
                    }
                });
                ui.end_row();
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        let mut send = false;
        ui.horizontal(|ui| {
            if running {
                if ui.button("■  Stop").clicked() {
                    p.ended = Some(now);
                }
            } else if ui.add_enabled(!p.pattern.is_empty(), egui::Button::new("▶  Start")).on_disabled_hover_text("Type the test pattern first").clicked() {
                (p.started, p.ended, p.received, p.armed) = (Some(now), None, 0, false);
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                send = ui
                    .add_enabled(!running && !p.pattern.is_empty(), egui::Button::new("📶  Send test packets…"))
                    .on_hover_text("Fills the Transmit tab with these packets and opens it. Nothing is sent from here: they go out only after Enable transmit and a click on Send there, through the transmit gate. The count starts when they go on air.")
                    .on_disabled_hover_text("Type the test pattern first")
                    .clicked();
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        if send {
            self.per_to_transmit();
            return;
        }
        let p = &mut self.per;
        if p.armed {
            ui.label(RichText::new("Waiting for the Transmit tab to go on air…").small().color(theme::TEXT_DIM));
        }
        let Some(t0) = p.started else { return };
        let exp = expected(p.ended.unwrap_or(now) - t0, p.interval_s, p.total);
        theme::section(ui, "Result");
        ui.label(RichText::new(format!("{} of {} received   ·   PER {:.1} %", p.received, exp, 100.0 * rate(p.received, exp))).size(20.0).strong());
        if exp >= p.total && running {
            ui.label(RichText::new("All packets should have arrived: press Stop to keep this result.").small().color(theme::TEXT_DIM));
        }
    }

    /// Like the flowgraph's: fills the Transmit tab and opens it; sends nothing.
    #[cfg(not(target_arch = "wasm32"))]
    fn per_to_transmit(&mut self) {
        let call = match self.prefs.tx.call.trim() {
            "" => "N0CALL".to_string(),
            c => c.to_uppercase(),
        };
        let p = &mut self.per;
        match test_signal(SEND_AS[p.send_as], &call, &p.pattern, p.total, p.interval_s) {
            Ok((signal, every)) => {
                (p.interval_s, p.started, p.ended, p.received, p.armed) = (every, None, None, 0, true);
                self.sdr_tx.signal = signal;
                self.sdr_tx.measured = None;
                self.go_to("sdr_tx");
            }
            Err(e) => self.error(format!("Packet error rate: {e}")),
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
    fn test_packets_fill_the_interval() {
        for k in SEND_AS {
            let (signal, every) = test_signal(k, "N0CALL", "PERTEST", 20, 5.0).unwrap();
            assert!(signal.starts_with("repeat:20,") && signal.contains("PERTEST"), "{signal}");
            assert_eq!(every, 5.0);
            let d = sdr_txmodes::parse(&signal).unwrap().duration_s().unwrap();
            assert!((d - 20.0 * 5.0).abs() < 0.05, "{k}: {d} s");
        }
        // A packet longer than the interval: the interval grows to fit it.
        let (_, every) = test_signal("APRS", "N0CALL", "PERTEST", 2, 0.1).unwrap();
        assert!(every > 0.1);
        assert!(test_signal("APRS", "N0CALL", "PERTEST", 5000, 5.0).is_err(), "more than one repeat sends");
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
