//! Scan a channel list: step through the channels the Channels view shows (its group and search),
//! stop where a signal rises above the noise, listen while it lasts plus a hang time, then move on.
//! The stepping is [`sdr_session::scan::Scanner`]; activity is the selected receiver's level
//! against its own noise floor.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_radio::presets::{Preset, expand};
use sdr_session::scan::Scanner;

/// Seconds on a quiet channel, seconds to stay after a signal ends, and seconds after a retune
/// before the level counts (the meter still shows the last channel).
const DWELL_S: f64 = 0.6;
const HANG_S: f64 = 3.0;
const SETTLE_S: f64 = 0.3;
/// Most frequencies in one scan (ranges expand to one entry per step).
const MAX: usize = 2000;

pub(crate) struct ChanScan {
    /// Every frequency with the channel it belongs to, and whether it is locked out.
    list: Vec<(f64, Preset, bool)>,
    scanner: Scanner,
    tuned_at: f64,
    active: bool,
    /// A signal this many dB above the receiver's noise floor stops the scan.
    pub(crate) above_db: f32,
}

impl ChanScan {
    pub(crate) fn new(channels: &[&Preset]) -> Self {
        let list = channels
            .iter()
            .flat_map(|p| expand(p).into_iter().map(move |hz| (hz, (*p).clone(), false)))
            .take(MAX)
            .collect();
        Self { list, scanner: Scanner::new(DWELL_S, HANG_S), tuned_at: 0.0, active: false, above_db: 10.0 }
    }

    fn current(&self) -> Option<&(f64, Preset, bool)> {
        self.list.get(self.scanner.current()?)
    }
}

impl App {
    /// Every frame: listen for activity on the current channel and move on when it is quiet.
    pub(crate) fn chanscan_poll(&mut self) {
        if self.channels.scan.is_none() {
            return;
        }
        let level = self.selected_channel().map(|c| (c.level_db, c.floor_db.unwrap_or(c.level_db)));
        if level.is_none() || self.rig.dec.running.is_some() {
            self.channels.scan = None; // no receiver, or a decoder took over the radio
            return;
        }
        let now = self.now;
        let sc = self.channels.scan.as_mut().expect("checked above");
        if let Some((db, floor)) = level.filter(|_| sc.scanner.current().is_some() && now - sc.tuned_at > SETTLE_S) {
            let above = db > floor + sc.above_db;
            if above != sc.active {
                sc.active = above;
                sc.scanner.heard(now, above);
            }
        }
        let list: Vec<(f64, bool)> = sc.list.iter().map(|e| (e.0, e.2)).collect();
        let Some((i, hz)) = sc.scanner.tick(now, &list) else {
            return;
        };
        (sc.tuned_at, sc.active) = (now, false);
        let p = sc.list[i].1.clone();
        if let Some(c) = self.selected_channel() {
            let (id, mut s) = (c.id, c.settings.clone());
            s.mode = p.mode;
            s.bandwidth_hz = p.bandwidth_hz.min(self.rig.rate * 0.9);
            self.send_settings(id, s);
        }
        self.tune_centred(hz);
    }

    /// Scan controls above the channel list; `shown` is what the list shows now.
    pub(crate) fn chanscan_controls(&mut self, ui: &mut egui::Ui, shown: &[&Preset]) {
        let now = self.now;
        let Some(sc) = &mut self.channels.scan else {
            let n: usize = shown.iter().map(|p| sdr_ch_radio::presets::count(p)).sum::<usize>().min(MAX);
            let why = if self.rig.selected.is_none() {
                Some("Add a receiver first")
            } else {
                (n == 0).then_some("No channels shown")
            };
            let b = ui.add_enabled(why.is_none(), egui::Button::new(format!("📡  Scan these {n} channels")))
                .on_hover_text(format!("Steps through the channels shown below (pick a group or search to narrow it), {DWELL_S} s each. It stops where a signal is above the noise, stays while it lasts and {HANG_S:.0} s after, then moves on."))
                .on_disabled_hover_text(why.unwrap_or_default());
            if b.clicked() {
                self.claim_radio("chanscan");
                self.channels.scan = Some(ChanScan::new(shown));
            }
            return;
        };
        let busy = sc.scanner.busy(now);
        let here = sc.current().map(|(hz, p, _)| format!("{}  {}", p.name, fmt_hz(*hz)));
        let pos = sc.scanner.current().map_or(0, |i| i + 1);
        ui.horizontal_wrapped(|ui| {
            let (text, col) = match &here {
                Some(h) if busy => (format!("🔊  Stopped on {h}"), theme::GOOD),
                Some(h) => (format!("Scanning {pos}/{}: {h}", sc.list.len()), theme::TEXT),
                None => ("Starting…".into(), theme::TEXT_DIM),
            };
            ui.label(RichText::new(text).strong().color(col));
        });
        let mut stop = false;
        ui.horizontal(|ui| {
            stop = ui.button("⏹  Stop scan").on_hover_text("Stop scanning and stay on this channel").clicked();
            if ui.button("⏭  Skip").on_hover_text("Move on to the next channel now").clicked() {
                sc.scanner.skip();
                sc.active = false;
            }
            if let Some(i) = sc.scanner.current()
                && ui.button("🚫  Lock out").on_hover_text("Skip this frequency for the rest of the scan (a channel that is always busy, or a local noise)").clicked()
            {
                sc.list[i].2 = true;
                sc.scanner.skip();
                sc.active = false;
            }
            ui.add(egui::Slider::new(&mut sc.above_db, 3.0..=30.0).text("stop above noise").suffix(" dB").fixed_decimals(0))
                .on_hover_text("How far above this receiver's noise floor a signal must be to stop the scan. Lower: stops on weaker signals (and on more noise). Higher: only strong ones.");
        });
        ui.horizontal(|ui| {
            ui.add(egui::Slider::new(&mut sc.scanner.dwell_s, 0.3..=5.0).text("on each").suffix(" s").fixed_decimals(1))
                .on_hover_text("How long it listens on a quiet channel before moving on. Longer catches signals that come and go.");
            ui.add(egui::Slider::new(&mut sc.scanner.hang_s, 0.0..=30.0).text("stay after").suffix(" s").fixed_decimals(0))
                .on_hover_text("How long it stays after a signal ends, to hear the reply.");
        });
        let locked = sc.list.iter().filter(|e| e.2).count();
        if locked > 0 {
            ui.label(RichText::new(format!("{locked} locked out")).small().color(theme::TEXT_DIM));
        }
        if stop {
            self.channels.scan = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_ch_radio::Mode;

    fn preset(name: &str, hz: f64, range: Option<(f64, f64)>) -> Preset {
        Preset { group: "Test".into(), name: name.into(), hz, mode: Mode::Nfm, bandwidth_hz: 12_500.0, note: String::new(), range, squelch_db: None, decoder: None, tags: Vec::new(), colour: None, saved: false }
    }

    #[test]
    fn ranges_expand_and_the_list_is_capped() {
        let a = preset("one", 145.5e6, None);
        let b = preset("band", 446.00625e6, Some((446.09375e6, 12_500.0)));
        let sc = ChanScan::new(&[&a, &b]);
        assert_eq!(sc.list.len(), 1 + 8);
        assert_eq!(sc.list[1].1.name, "band");
        let wide = preset("wide", 100e6, Some((200e6, 1_000.0)));
        assert_eq!(ChanScan::new(&[&wide]).list.len(), MAX);
    }
}
