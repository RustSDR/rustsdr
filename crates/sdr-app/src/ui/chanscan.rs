//! Scan a channel list: step through the channels the Channels view shows (its group and search),
//! stop where a signal rises above the noise, listen while it lasts plus a hang time, then move on.
//! The stepping is [`sdr_session::scan::Scanner`]; activity is the selected receiver's level
//! against each channel's own noise floor ([`ChannelNoise`]), or one level the user set. Every stop
//! goes in a heard list that can be saved as CSV.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_radio::presets::{Preset, expand};
use sdr_session::scan::{ChannelNoise, Scanner, Threshold};

/// Seconds on a quiet channel, seconds to stay after a signal ends, and seconds after a retune
/// before the level counts (the meter still shows the last channel).
const DWELL_S: f64 = 0.6;
const HANG_S: f64 = 3.0;
const SETTLE_S: f64 = 0.3;
/// Most frequencies in one scan (ranges expand to one entry per step).
const MAX: usize = 2000;
/// Most stops kept in the heard list (the oldest go first).
const MAX_HEARD: usize = 5000;

/// One stop of the scan: when, where and how strong.
pub(crate) struct Heard {
    start_unix: f64,
    hz: f64,
    name: String,
    peak_db: f32,
    secs: f64,
}

/// `start_unix,frequency_hz,channel,peak_db,seconds`, oldest first.
fn heard_csv(heard: &[Heard]) -> String {
    let mut out = String::from("start_unix,frequency_hz,channel,peak_db,seconds\n");
    for h in heard {
        out += &format!("{:.0},{:.0},{},{:.1},{:.1}\n", h.start_unix, h.hz, h.name.replace(',', " "), h.peak_db, h.secs);
    }
    out
}

pub(crate) struct ChanScan {
    /// Every frequency with the channel it belongs to, whether it is locked out, and its own noise.
    list: Vec<(f64, Preset, bool, ChannelNoise)>,
    scanner: Scanner,
    tuned_at: f64,
    /// App time of the last level reading, for how fast each floor follows the noise.
    read_at: f64,
    active: bool,
    threshold: Threshold,
}

impl ChanScan {
    pub(crate) fn new(channels: &[&Preset]) -> Self {
        let list = channels
            .iter()
            .flat_map(|p| expand(p).into_iter().map(move |hz| (hz, (*p).clone(), false, ChannelNoise::default())))
            .take(MAX)
            .collect();
        Self { list, scanner: Scanner::new(DWELL_S, HANG_S), tuned_at: 0.0, read_at: 0.0, active: false, threshold: Threshold::Follow { above_db: 10.0 } }
    }

    fn current(&self) -> Option<&(f64, Preset, bool, ChannelNoise)> {
        self.list.get(self.scanner.current()?)
    }
}

impl App {
    /// Every frame: listen for activity on the current channel and move on when it is quiet.
    pub(crate) fn chanscan_poll(&mut self) {
        if self.channels.scan.is_none() {
            return;
        }
        let level = self.selected_channel().map(|c| c.level_db);
        if level.is_none() || self.rig.dec.running.is_some() {
            self.channels.scan = None; // no receiver, or a decoder took over the radio
            return;
        }
        let now = self.now;
        let heard = &mut self.channels.scan_heard;
        let sc = self.channels.scan.as_mut().expect("checked above");
        if let Some((db, i)) = level.zip(sc.scanner.current()).filter(|_| now - sc.tuned_at > SETTLE_S) {
            let dt = (now - sc.read_at).clamp(0.0, 1.0) as f32;
            sc.read_at = now;
            let (hz, name) = (sc.list[i].0, sc.list[i].1.name.clone());
            let above = sc.list[i].3.reading(db, dt, sc.threshold);
            if above && !sc.active {
                if heard.len() >= MAX_HEARD {
                    heard.remove(0);
                }
                heard.push(Heard { start_unix: super::decoders::unix_now(), hz, name, peak_db: db, secs: 0.0 });
            }
            if above && let Some(h) = heard.last_mut() {
                h.peak_db = h.peak_db.max(db);
                h.secs = super::decoders::unix_now() - h.start_unix;
            }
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
        sc.list[i].3.arrive();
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
        if !self.channels.scan_heard.is_empty()
            && ui.button(format!("💾  Export heard list CSV… ({})", self.channels.scan_heard.len())).on_hover_text("Every stop of the scan: when, frequency, channel, peak level and how long").clicked()
        {
            let csv = heard_csv(&self.channels.scan_heard);
            self.save_as("rustsdr-scan-heard.csv", csv.as_bytes());
        }
        let Some(sc) = &mut self.channels.scan else {
            let n: usize = shown.iter().map(|p| sdr_ch_radio::presets::count(p)).sum::<usize>().min(MAX);
            let why = if self.rig.selected.is_none() {
                Some("Add a receiver first")
            } else {
                (n == 0).then_some("No channels shown")
            };
            let b = ui.add_enabled(why.is_none(), egui::Button::new(format!("📡  Scan these {n} channels")))
                .on_hover_text(format!("Steps through the channels shown below (pick a group or search to narrow it), {DWELL_S} s each. The first pass learns each channel's own noise; after that it stops where a signal is above that channel's noise, stays while it lasts and {HANG_S:.0} s after, then moves on."))
                .on_disabled_hover_text(why.unwrap_or_default());
            if b.clicked() {
                self.claim_radio("chanscan");
                self.channels.scan = Some(ChanScan::new(shown));
            }
            return;
        };
        let busy = sc.scanner.busy(now);
        let here = sc.current().map(|(hz, p, ..)| format!("{}  {}", p.name, fmt_hz(*hz)));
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
        });
        ui.horizontal(|ui| {
            let floor = sc.current().and_then(|e| e.3.floor_db);
            let mut follow = matches!(sc.threshold, Threshold::Follow { .. });
            if ui.checkbox(&mut follow, "Follow the noise").on_hover_text("On: each channel stops the scan at a margin above its own noise floor, which follows the noise. Off: one level for every channel, staying where you drag it.").changed() {
                sc.threshold = match sc.threshold {
                    // The fixed level starts where the margin put it on this channel.
                    Threshold::Follow { above_db } => Threshold::Fixed { db: floor.unwrap_or(-80.0) + above_db },
                    Threshold::Fixed { .. } => Threshold::Follow { above_db: 10.0 },
                };
            }
            match &mut sc.threshold {
                Threshold::Follow { above_db } => ui.add(egui::Slider::new(above_db, 3.0..=30.0).text("stop above noise").suffix(" dB").fixed_decimals(0))
                    .on_hover_text("How far above each channel's own noise floor a signal must be to stop the scan. Lower: stops on weaker signals (and on more noise). Higher: only strong ones."),
                Threshold::Fixed { db } => ui.add(egui::Slider::new(db, -140.0..=0.0).text("stop above").suffix(" dB").fixed_decimals(0))
                    .on_hover_text("The level that stops the scan on every channel; it stays here whatever the noise does."),
            };
            if let Some(f) = floor {
                ui.label(RichText::new(format!("this channel's noise {f:.0} dB")).small().color(theme::TEXT_DIM));
            }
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

    #[test]
    fn heard_list_as_csv() {
        let h = Heard { start_unix: 1000.4, hz: 145_500_000.0, name: "Calling, S20".into(), peak_db: -62.34, secs: 4.25 };
        assert_eq!(heard_csv(&[h]), "start_unix,frequency_hz,channel,peak_db,seconds\n1000,145500000,Calling  S20,-62.3,4.2\n");
    }
}
