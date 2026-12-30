//! JS8Call's tools around the decoder: the channel's speeds, clock correction and WAV saving, a
//! UTC clock, the input meter and transmit attenuation, QSY to the centre offset, the call
//! activity table (per band, with icons, distance, bearing and who hears whom, kept across
//! restarts), the station settings that change what JS8Call would answer, and the RX callsign
//! block list. Desktop only.

use super::js8call::MIN_TX_OFFSET_HZ;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_js8::js8::directed::{Context, listed};
use sdr_core::Command;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// One station in the call activity table, and where it sits in the heard graph.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Heard {
    pub snr: i32,
    /// UTC of the last decode (s).
    pub utc: f64,
    pub offset_hz: f64,
    pub grid: String,
    /// Decodes from it; 0 for a station only named by others (in the heard graph, not the table).
    pub count: u32,
    /// UTC of its last CQ, and of its last message to you (it hears you).
    pub cq_utc: f64,
    pub ack_utc: f64,
    /// UTC it was last seen relaying a message through itself (a non-empty relay path).
    pub relay_utc: f64,
    /// The heard graph: whom it sent to or said it hears, and who sent to it.
    pub hearing: BTreeSet<String>,
    pub heard_by: BTreeSet<String>,
}

/// One window of the band hopping schedule: from and until (UTC, `HH:MM`, both included, wrapping
/// midnight), the dial, and what it is for.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Hop {
    pub from: String,
    pub until: String,
    pub hz: f64,
    pub about: String,
}

/// Minutes into the day of `HH:MM`.
fn minute_of(t: &str) -> Option<u32> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// The window the schedule is in at `minute` (UTC minutes into the day): as JS8Call, the last
/// one that holds it.
pub(crate) fn hop_at(hops: &[Hop], minute: u32) -> Option<&Hop> {
    hops.iter().rev().find(|h| match (minute_of(&h.from), minute_of(&h.until)) {
        (Some(a), Some(b)) if a <= b => (a..=b).contains(&minute),
        (Some(a), Some(b)) => minute >= a || minute <= b,
        _ => false,
    } && h.hz > 0.0)
}

/// Call activity per band (dial frequency rounded to the kHz), kept across restarts.
pub(crate) type Activity = BTreeMap<u64, BTreeMap<String, Heard>>;

/// The band key of a dial frequency.
pub(crate) fn band_of(dial: f64) -> u64 {
    (dial / 1e3).round() as u64
}

/// Stations kept per band (the file is kept across restarts): past it the one heard longest ago
/// goes, and with it its links in the heard graph.
const MAX_CALLS: usize = 2000;

/// A CQ shows its icon this long (s), as in JS8Call.
const CQ_ICON_S: f64 = 300.0;

/// Files a `js8` event's sender in the band's call activity, and the heard graph as JS8Call keeps
/// it: you hear the sender; the sender hears whom it sends to (groups aside) and the callsigns
/// of its HEARING reply.
pub(crate) fn note_heard(act: &mut Activity, dial: f64, p: &Value, me: &str) {
    let Some(from) = p["from"].as_str().map(|c| c.trim_matches(['<', '>'])).filter(|c| !c.is_empty() && !c.contains('.')) else { return };
    let band = act.entry(band_of(dial)).or_default();
    let h = band.entry(from.to_string()).or_default();
    h.snr = p["snr"].as_i64().unwrap_or(h.snr as i64) as i32;
    h.utc = p["utc"].as_f64().unwrap_or(h.utc);
    h.offset_hz = p["freq_hz"].as_f64().unwrap_or(h.offset_hz);
    if let Some(g) = p["grid"].as_str().map(str::trim).filter(|g| g.len() >= 4) {
        h.grid = g.to_uppercase();
    }
    h.count += 1;
    let (cmd, to) = (p["cmd"].as_str().unwrap_or(""), p["to"].as_str().unwrap_or("").trim());
    let me = me.trim().to_uppercase();
    if cmd.starts_with("CQ") {
        h.cq_utc = h.utc;
    }
    if !me.is_empty() && sdr_ch_js8::js8::directed::is_to_me(to, &me) {
        h.ack_utc = h.utc;
    }
    if p["record"]["path"].as_str().is_some_and(|s| !s.is_empty()) {
        h.relay_utc = h.utc;
    }
    let mut link = |a: &str, b: &str| {
        band.entry(a.to_string()).or_default().hearing.insert(b.to_string());
        band.entry(b.to_string()).or_default().heard_by.insert(a.to_string());
    };
    if !me.is_empty() && me != from {
        link(&me, from);
    }
    if !to.is_empty() && !to.starts_with('@') && to != from {
        link(from, to);
    }
    if cmd == "HEARING" {
        let calls = p["text"].as_str().unwrap_or("").split_whitespace().filter(|w| w.len() >= 3 && w.chars().any(|c| c.is_ascii_digit()) && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '/'));
        for c in calls.filter(|c| *c != from) {
            link(from, c);
        }
    }
    while band.len() > MAX_CALLS {
        let Some(old) = band.iter().min_by(|a, b| a.1.utc.total_cmp(&b.1.utc)).map(|e| e.0.clone()) else { break };
        band.remove(&old);
        for h in band.values_mut() {
            h.hearing.remove(&old);
            h.heard_by.remove(&old);
        }
    }
}

/// Free text still arriving at an offset: its last frame's `js8` event, and that frame's period.
#[derive(Clone, Debug)]
pub(crate) struct OpenText {
    pub p: Value,
    pub period_s: f64,
}

/// JS8Call's missing-frame mark. A free-text frame without LAST (`p`) opens or continues the line
/// at its offset, one with LAST closes it. Returns the lines whose next frame has not come within
/// one and a half periods of the end of the last one (`now`, UTC s); they are closed.
pub(crate) fn missing_frames(open: &mut Vec<OpenText>, p: Option<&Value>, now: f64) -> Vec<OpenText> {
    if let Some(p) = p {
        let mode = sdr_ch_js8::js8::Submode::ALL.into_iter().find(|m| p["submode"].as_str() == Some(m.name()));
        if let (Some(mode), Some(f)) = (mode, p["freq_hz"].as_f64()) {
            open.retain(|o| !(o.p["submode"] == p["submode"] && (o.p["freq_hz"].as_f64().unwrap_or(0.0) - f).abs() <= mode.rx_threshold()));
            if p["last"] == false {
                open.push(OpenText { p: p.clone(), period_s: mode.period_s() as f64 });
            }
        }
    }
    let late = |o: &OpenText| now >= o.p["utc"].as_f64().unwrap_or(0.0) + 2.5 * o.period_s;
    let gone = open.iter().filter(|o| late(o)).cloned().collect();
    open.retain(|o| !late(o));
    gone
}

/// A station's icon in the call activity table and what it means (JS8Call's, in its order):
/// blocked, a message waiting for you, it hears you, it called CQ in the last 5 minutes.
pub(crate) fn icon(h: &Heard, blocked: bool, unread: bool, now: f64) -> Option<(&'static str, &'static str)> {
    if blocked {
        Some(("x", "Blocked: its messages are hidden"))
    } else if unread {
        Some(("⚑", "A message from it is waiting in your inbox"))
    } else if h.ack_utc > 0.0 {
        Some(("★", "It hears you: it sent you a message"))
    } else if h.cq_utc > 0.0 && now - h.cq_utc < CQ_ICON_S {
        Some(("☎", "Calling CQ"))
    } else if h.relay_utc > 0.0 {
        Some(("↪", "Relays messages through itself"))
    } else {
        None
    }
}

/// QSY (JS8Call's "QSY to centre"): the dial moves by `offset − centre`, so the signal at `offset`
/// sits at `centre` in the passband. The band's call activity moves with it. The new dial.
pub(crate) fn qsy(act: &mut Activity, dial: f64, offset: f64, centre: f64) -> f64 {
    let delta = offset - centre;
    let new = dial + delta;
    if let Some(mut calls) = act.remove(&band_of(dial)) {
        for h in calls.values_mut().filter(|h| h.count > 0) {
            h.offset_hz -= delta;
        }
        let to = act.entry(band_of(new)).or_default();
        for (c, h) in calls {
            to.insert(c, h);
        }
    }
    new
}

/// Distance (km) and initial bearing (degrees from north) from locator `a` to locator `b`.
pub(crate) fn distance_bearing(a: &str, b: &str) -> Option<(f64, f64)> {
    let (p, q) = (super::location::maidenhead_parse(a.get(..4)?)?, super::location::maidenhead_parse(b.get(..4)?)?);
    let (la1, la2, dlon) = (p.0.to_radians(), q.0.to_radians(), (q.1 - p.1).to_radians());
    let bearing = (dlon.sin() * la2.cos()).atan2(la1.cos() * la2.sin() - la1.sin() * la2.cos() * dlon.cos());
    Some((super::decoders::distance_km(p, q), bearing.to_degrees().rem_euclid(360.0)))
}

/// `HH:MM:SS` UTC.
pub(crate) fn utc_clock(utc: f64) -> String {
    let t = utc.rem_euclid(86_400.0) as u64;
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// A comma- or space-separated callsign list typed by the user.
pub(crate) fn parse_list(s: &str) -> Vec<String> {
    s.split([',', ' ', ';']).map(|c| c.trim().to_uppercase()).filter(|c| !c.is_empty()).collect()
}

impl App {
    /// The JS8 channel's settings: the speed (or all), clock correction, where to save WAVs.
    pub(crate) fn js8_channel_settings(&self) -> Value {
        let j = &self.prefs.js8;
        let wav = j.save_wav.then(|| self.rig.rec.dir.clone().or_else(sdr_mcp::recordings_dir).map(|d| d.join("JS8").display().to_string())).flatten();
        json!({ "submode": self.prefs.tx.js8_speed, "multi": j.multi, "clock_offset_s": j.clock_offset_s, "auto_clock": j.auto_clock, "wav_dir": wav, "transmitting": self.tx.keyed() })
    }

    /// Sends them to the running JS8 decoder.
    pub(crate) fn resend_js8(&mut self) {
        if let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("js8")) {
            let settings = self.js8_channel_settings();
            self.rig.engine.send(Command::SetChannelSettings { id, settings });
        }
    }

    /// Moves the JS8 receiver's dial (RIG.SET_FREQ): receive only, the rig follows on Send.
    pub(crate) fn js8_tune(&mut self, dial: f64) {
        if self.rig.dec.running == Some("js8") && self.rig.dec.vfo.is_some() && self.rig.selected == self.rig.dec.vfo {
            self.tune_to(dial);
        }
    }

    /// Band hopping: when the schedule enters a window, the JS8 receiver moves to its dial (once,
    /// so a hand-tuned dial stays), not while a transmission is queued or going out. Receive only:
    /// the rig follows when the user sends.
    pub(crate) fn js8_band_hop(&mut self) {
        if !self.prefs.js8.hop || self.rig.dec.running != Some("js8") || self.tx.busy() {
            return;
        }
        let minute = (super::decoders::unix_now().rem_euclid(86_400.0) / 60.0) as u32;
        let Some(hz) = hop_at(&self.prefs.js8.hops, minute).map(|h| h.hz) else { return };
        if self.js8.hopped == Some(hz) {
            return;
        }
        self.js8.hopped = Some(hz);
        if self.decoder_dial().is_some_and(|d| (d - hz).abs() >= 1.0) {
            self.js8_tune(hz);
            self.toast(format!("Band hopping: JS8 receiver moved to {}", fmt_hz(hz)), false);
        }
    }

    /// INBOX.STORE_MESSAGE: holds `text` for `call` (Held for others); its new ID.
    pub(crate) fn js8_hold(&mut self, call: &str, text: &str) -> Option<u64> {
        let (call, text) = (call.trim().to_uppercase(), text.trim().to_uppercase());
        if call.is_empty() || text.is_empty() {
            return None;
        }
        let ib = &mut self.js8.inbox;
        ib.last_id += 1;
        let held = sdr_ch_js8::js8::directed::Held {
            id: ib.last_id,
            to: call,
            from: self.prefs.tx.call.trim().to_uppercase(),
            text,
            utc: super::decoders::unix_now(),
            ..Default::default()
        };
        ib.held.push(held);
        let id = ib.last_id;
        self.js8_save();
        Some(id)
    }

    /// The moment a request comes, for the reply preview's gates.
    pub(crate) fn js8_context(&self) -> Context {
        Context {
            selected: self.tx.to.as_ref().map(|t| t.call.clone()),
            idle_s: (super::decoders::unix_now() - self.js8.last_typed).max(0.0),
            typing: !self.tx.text.trim().is_empty(),
            receiving_for_me: self.js8_receiving_for_me(),
            receiving_any: !self.js8.receiving.is_empty(),
        }
    }

    /// A sender on the RX block list: its decodes are dropped.
    pub(crate) fn js8_blocked(&self, p: &Value) -> bool {
        p["from"].as_str().is_some_and(|f| listed(&self.prefs.js8.rx_block, f))
    }

    /// The tools row of the JS8 window: UTC clock, speeds, clock drift, WAV saving.
    pub(crate) fn js8_tools_ui(&mut self, ui: &mut egui::Ui) {
        let now = super::decoders::unix_now();
        let before = (self.prefs.js8.multi, self.prefs.js8.clock_offset_s, self.prefs.js8.auto_clock, self.prefs.js8.save_wav);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} UTC", utc_clock(now))).monospace().strong()).on_hover_text("JS8 periods start on the UTC clock: your computer's clock must be right to within a second or so.");
            let j = &mut self.prefs.js8;
            ui.checkbox(&mut j.multi, "All speeds").on_hover_text("Decode Normal, Fast, JS8 40, Slow and JS8 60 at once, each in its own periods (JS8Call's multi-decoder). Off: only the speed picked for transmitting.");
            ui.checkbox(&mut j.save_wav, "Save periods as WAV").on_hover_text("Each decoded period's audio as a 12 kHz WAV file in Recordings/JS8.");
        });
        ui.horizontal(|ui| {
            let c = &self.js8.clock;
            let j = &mut self.prefs.js8;
            match (c["drift_s"].as_f64(), c["n"].as_u64()) {
                (Some(d), Some(n)) if n > 0 => {
                    let word = if d >= 0.0 { "late" } else { "early" };
                    ui.label(format!("Signals arrive {:.2} s {word} (mean of {n})", d.abs()))
                        .on_hover_text("The mean time offset (DT) of the last decodes. Far from 0 means your clock is off.");
                    if ui.small_button("Correct now").on_hover_text("Shift the decoder's clock by that much").clicked() {
                        j.clock_offset_s -= d;
                    }
                }
                _ => {
                    ui.label(RichText::new("Clock drift: no decodes yet").color(theme::TEXT_DIM));
                }
            }
            ui.add(egui::DragValue::new(&mut j.clock_offset_s).range(-5.0..=5.0).speed(0.01).fixed_decimals(2).prefix("offset ").suffix(" s"))
                .on_hover_text("Added to your computer's clock for decoding. Positive if your clock is slow.");
            ui.checkbox(&mut j.auto_clock, "Automatic").on_hover_text("Keep correcting the decoder's clock from what it decodes (JS8Call's automatic time drift).");
        });
        ui.horizontal(|ui| {
            // JS8Call's input meter: dB over one 16-bit step (1.0 = full scale).
            let db = self.js8.level["db"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0);
            ui.label("Input");
            ui.add(egui::ProgressBar::new((db / 100.0) as f32).desired_width(120.0).text(format!("{db:.0} dB")))
                .on_hover_text(format!(
                    "Level of the audio the JS8 decoder gets, as JS8Call's meter shows it (peak {:.0} dB). Straight from the radio the level does not change decoding: it shows that audio comes in.",
                    self.js8.level["peak_db"].as_f64().unwrap_or(0.0)
                ));
            let tx = &mut self.prefs.tx;
            let mut att = -20.0 * tx.level.max(0.01).log10();
            if ui.add(egui::Slider::new(&mut att, 0.0..=40.0).step_by(0.5).suffix(" dB").text("TX attenuation")).on_hover_text("How far below full scale the transmit audio goes to the rig (JS8Call's attenuation fader). The same setting as the level in Settings › Transmit.").changed() {
                tx.level = 10f32.powf(-att / 20.0);
            }
        });
        ui.horizontal(|ui| {
            let dial = self.decoder_dial().filter(|_| self.rig.dec.running == Some("js8"));
            let (offset, centre) = (self.prefs.tx.offset_hz, self.prefs.js8.centre_hz);
            ui.add(egui::DragValue::new(&mut self.prefs.js8.centre_hz).range(MIN_TX_OFFSET_HZ..=2_500.0).speed(10.0).prefix("centre ").suffix(" Hz"))
                .on_hover_text("The audio offset QSY moves your signal to: the middle of your rig's passband or narrow filter.");
            let enabled = dial.is_some() && (offset - centre).abs() >= 1.0;
            if ui.add_enabled(enabled, egui::Button::new("QSY to centre")).on_hover_text(format!("Move the dial by {:+.0} Hz so your offset ({offset:.0} Hz) sits at the centre. With CAT the rig's dial moves too; otherwise it follows when you send.", offset - centre)).clicked()
                && let Some(dial) = dial
            {
                let new = qsy(&mut self.js8.activity, dial, offset, centre);
                self.prefs.tx.offset_hz = centre;
                self.js8_tune(new);
                self.rig_follow(new);
                self.js8_save_activity();
            }
        });
        self.js8_hop_ui(ui);
        if self.prefs.js8.auto_clock
            && let Some(o) = self.js8.clock["offset_s"].as_f64()
        {
            self.prefs.js8.clock_offset_s = o;
        }
        let after = (self.prefs.js8.multi, self.prefs.js8.clock_offset_s, self.prefs.js8.auto_clock, self.prefs.js8.save_wav);
        if before != after {
            self.resend_js8();
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }

    /// The band hopping schedule (JS8Call's station hopping list).
    fn js8_hop_ui(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Band hopping", "A daily schedule (UTC) the JS8 receiver follows: at the start of each window it moves to that dial. Receive only: your rig follows when you send.") {
            return;
        }
        let j = &mut self.prefs.js8;
        ui.checkbox(&mut j.hop, "Follow the schedule").on_hover_text("JS8Call's automatic band switching. Not while a transmission is queued or going out; tune by hand and the receiver stays until the next window.");
        let (mut delete, now) = (None, (super::decoders::unix_now().rem_euclid(86_400.0) / 60.0) as u32);
        let active = hop_at(&j.hops, now).cloned();
        egui::Grid::new("js8hops").num_columns(5).spacing([8.0, 4.0]).show(ui, |ui| {
            for (i, h) in j.hops.iter_mut().enumerate() {
                for t in [&mut h.from, &mut h.until] {
                    let bad = minute_of(t).is_none();
                    let mut edit = egui::TextEdit::singleline(t).hint_text("HH:MM").desired_width(48.0);
                    if bad {
                        edit = edit.text_color(theme::BAD.into());
                    }
                    ui.add(edit).on_hover_text("UTC, HH:MM; from and until both count, and a window may run past midnight");
                }
                let mut mhz = h.hz / 1e6;
                if ui.add(egui::DragValue::new(&mut mhz).range(0.0..=6_000.0).speed(0.001).fixed_decimals(6).suffix(" MHz")).changed() {
                    h.hz = (mhz * 1e6).round();
                }
                ui.add(egui::TextEdit::singleline(&mut h.about).hint_text("what for").desired_width(160.0));
                let mark = if active.as_ref() == Some(h) { "▶" } else { "" };
                ui.horizontal(|ui| {
                    if ui.small_button("🗑").on_hover_text("Remove this window").clicked() {
                        delete = Some(i);
                    }
                    ui.label(RichText::new(mark).color(theme::ACCENT)).on_hover_text("The window the schedule is in now");
                });
                ui.end_row();
            }
        });
        if let Some(i) = delete {
            j.hops.remove(i);
        }
        if ui.small_button("➕ Add a window").clicked() {
            let hz = self.decoder_dial().unwrap_or(7_078_000.0);
            self.prefs.js8.hops.push(Hop { from: "00:00".into(), until: "23:59".into(), hz, about: String::new() });
        }
    }

    /// JS8 on the waterfall: the band your signal would take (from your audio offset) and the
    /// stations heard in the last 15 minutes at their offsets.
    pub(crate) fn js8_markers(&self, painter: &egui::Painter, wf: egui::Rect, x_of: &dyn Fn(f64) -> f32) {
        let Some(dial) = self.decoder_dial().filter(|_| self.rig.dec.running == Some("js8")) else { return };
        let at = |off: f64| x_of(dial + off - self.rig.center_hz);
        let width = self.prefs.tx.js8_speed.bandwidth();
        let (x0, x1) = (at(self.prefs.tx.offset_hz), at(self.prefs.tx.offset_hz + width));
        if x1 >= wf.left() && x0 <= wf.right() {
            let r = egui::Rect::from_x_y_ranges(x0..=x1.max(x0 + 1.0), wf.y_range());
            painter.rect_filled(r, 0.0, theme::ACCENT.gamma_multiply(0.12));
            painter.vline(x0, wf.y_range(), egui::Stroke::new(1.0, theme::ACCENT));
            painter.text(egui::pos2(x0 + 2.0, wf.top() + 2.0), egui::Align2::LEFT_TOP, "TX", egui::FontId::proportional(10.5), *theme::ACCENT);
        }
        // The centre QSY moves your offset to.
        let c = at(self.prefs.js8.centre_hz);
        if (wf.left()..=wf.right()).contains(&c) {
            painter.vline(c, wf.y_range(), egui::Stroke::new(1.0, theme::TEXT_DIM.gamma_multiply(0.6)));
        }
        let now = super::decoders::unix_now();
        let Some(heard) = self.js8.activity.get(&band_of(dial)) else { return };
        for (i, (call, h)) in heard.iter().filter(|(_, h)| h.count > 0 && now - h.utc < 900.0).enumerate() {
            let x = at(h.offset_hz);
            if (wf.left()..=wf.right()).contains(&x) {
                let y = wf.top() + 16.0 + (i % 3) as f32 * 13.0;
                painter.text(egui::pos2(x + 2.0, y), egui::Align2::LEFT_TOP, call, egui::FontId::proportional(10.5), *theme::GOOD);
            }
        }
    }

    /// The call activity table of the band the receiver is on.
    pub(crate) fn js8_activity_ui(&mut self, ui: &mut egui::Ui) {
        let dial = self.decoder_dial().unwrap_or(0.0);
        let band = band_of(dial);
        let mine = self.prefs.tx.grid.trim().to_uppercase();
        let now = super::decoders::unix_now();
        self.js8_load();
        let mut rows: Vec<(String, Heard)> = self.js8.activity.get(&band).map(|m| m.iter().filter(|(_, h)| h.count > 0).map(|(c, h)| (c.clone(), h.clone())).collect()).unwrap_or_default();
        rows.sort_by(|a, b| b.1.utc.total_cmp(&a.1.utc));
        let others = self.js8.activity.iter().filter(|(b, m)| **b != band && m.values().any(|h| h.count > 0)).count();
        let title = format!("Call activity ({}){}", rows.len(), if others > 0 { format!(" · {others} other bands") } else { String::new() });
        let unread: BTreeSet<String> = self.js8.inbox.entries.iter().filter(|e| !e.read).map(|e| e.from.clone()).collect();
        let mut pick: Option<(String, i32, f64)> = None;
        let mut block: Option<String> = None;
        let mut clear = false;
        egui::CollapsingHeader::new(RichText::new(title).strong()).id_salt("js8_activity").show(ui, |ui| {
            if rows.is_empty() {
                ui.label(RichText::new(format!("Nobody heard on {} yet.", fmt_hz(dial))).color(theme::TEXT_DIM));
                return;
            }
            if ui.button("Clear all activity").on_hover_text("Forget every heard station, on this band and all others, and the heard graph.").clicked() {
                clear = true;
            }
            egui::ScrollArea::vertical().id_salt("js8_activity_list").max_height(220.0).show(ui, |ui| {
                egui::Grid::new("js8_activity_grid").striped(true).num_columns(8).show(ui, |ui| {
                    for h in ["", "Callsign", "SNR", "Offset", "Heard", "Grid", "km", "Bearing"] {
                        ui.label(RichText::new(h).small().strong());
                    }
                    ui.end_row();
                    for (call, h) in &rows {
                        let blocked = listed(&self.prefs.js8.rx_block, call);
                        match icon(h, blocked, unread.contains(call), now) {
                            Some((i, tip)) => ui.label(RichText::new(i).color(if blocked { *theme::BAD } else { *theme::ACCENT })).on_hover_text(tip),
                            None => ui.label(""),
                        };
                        let r = ui.add(egui::Label::new(RichText::new(call).monospace()).sense(egui::Sense::click()));
                        let list = |s: &BTreeSet<String>| if s.is_empty() { "nobody heard yet".to_string() } else { s.iter().cloned().collect::<Vec<_>>().join(", ") };
                        let r = r.on_hover_text(format!("Heard {}× · click to reply · right-click for more\nHearing: {}\nHeard by: {}", h.count, list(&h.hearing), list(&h.heard_by)));
                        if r.clicked() {
                            pick = Some((call.clone(), h.snr, h.utc));
                        }
                        r.context_menu(|ui| {
                            if ui.button("Reply to this station").clicked() {
                                pick = Some((call.clone(), h.snr, h.utc));
                                ui.close();
                            }
                            if ui.button("Copy callsign").clicked() {
                                ui.ctx().copy_text(call.clone());
                                ui.close();
                            }
                            super::calllookup::menu(ui, &self.prefs.call_lookup, &super::calllookup::calls_in(&json!({ "call": call })));
                            if ui.button("Hide this station (RX block list)").clicked() {
                                block = Some(call.clone());
                                ui.close();
                            }
                        });
                        ui.label(format!("{:+}", h.snr));
                        ui.label(format!("{:.0}", h.offset_hz));
                        ui.label(sdr_ch_js8::js8::directed::age(now - h.utc).to_lowercase());
                        ui.label(&h.grid);
                        match distance_bearing(&mine, &h.grid) {
                            Some((km, az)) => {
                                ui.label(format!("{km:.0}"));
                                ui.label(format!("{az:.0}°"));
                            }
                            None => {
                                ui.label("");
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
            });
        });
        if let Some((call, snr, utc)) = pick {
            self.tx.to = Some(super::transmit::Picked { call, snr, utc });
        }
        if let Some(c) = block {
            self.prefs.js8.rx_block.push(c);
        }
        if clear {
            self.js8.activity.clear();
            self.js8_save_activity();
        }
    }

    /// Settings › Transmit: what JS8Call would answer, and the RX block list.
    pub(crate) fn js8_station_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "JS8 station", "JS8Call's station settings. RustSDR never answers by itself: these change the replies it shows under the inbox (what JS8Call would send) and the texts of the CQ, HB and reply buttons.") {
            return;
        }
        let edits = &mut self.js8.list_edits;
        let st = &mut self.prefs.js8.station;
        let mut list = |ui: &mut egui::Ui, key: &'static str, v: &mut Vec<String>, hint: &str, tip: &str| {
            let buf = edits.entry(key).or_insert_with(|| v.join(", "));
            if ui.add(egui::TextEdit::singleline(buf).hint_text(hint).desired_width(260.0)).on_hover_text(tip).changed() {
                *v = parse_list(buf);
            }
        };
        egui::Grid::new("js8station").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Groups");
            list(ui, "groups", &mut st.groups, "@ARES, @SOTA", "Groups you joined: messages to them are for you too (inbox and replies).");
            ui.end_row();
            for (label, text, tip) in [
                ("Info", &mut st.info, "Your answer to INFO? (empty: none). Macros like <MYGRID4> work."),
                ("Status", &mut st.status, "Your answer to STATUS?. <MYIDLE> is the time since you typed; <MYVERSION> the version below."),
                ("CQ text", &mut st.cq, "The CQ button's text (<MYCQ>)."),
                ("HB text", &mut st.hb, "The HB button's text (<MYHB>)."),
                ("Reply text", &mut st.reply, "The Reply button's text, sent to the picked station (<MYREPLY>)."),
                ("Version", &mut st.version, "What <MYVERSION> says (RustSDR cannot know your JS8Call's version)."),
            ] {
                ui.label(label);
                ui.add(egui::TextEdit::singleline(text).desired_width(260.0)).on_hover_text(tip);
                ui.end_row();
            }
            ui.label("Allow only");
            list(ui, "allow", &mut st.allow, "empty: everyone", "With callsigns here, only they are answered.");
            ui.end_row();
            ui.label("Never answer");
            list(ui, "block", &mut st.block, "callsigns", "These stations are never answered.");
            ui.end_row();
            ui.label("No HB acks for");
            list(ui, "hb_block", &mut st.hb_block, "callsigns", "Heartbeats from these stations are never acknowledged.");
            ui.end_row();
        });
        ui.horizontal(|ui| {
            ui.label("End of transmission");
            ui.add(egui::TextEdit::singleline(&mut self.prefs.js8.eot).desired_width(40.0)).on_hover_text("Shown after the last frame of a message (JS8Call's end-of-transmission mark).");
            ui.label("Missing frame");
            ui.add(egui::TextEdit::singleline(&mut self.prefs.js8.mfi).desired_width(40.0)).on_hover_text("Shown at a station's offset when the next frame of its text has not come for one and a half periods.");
            ui.checkbox(&mut self.prefs.js8.pills, "Pills").on_hover_text("Show the station, group, relay path and command you type in the transmit box as coloured pills.");
        });
        let st = &mut self.prefs.js8.station;
        ui.horizontal(|ui| {
            ui.checkbox(&mut st.avoid_allcall, "Ignore @ALLCALL").on_hover_text("Messages to @ALLCALL are not answered (CQs and heartbeats still count).");
            ui.checkbox(&mut st.relay, "Relay and store messages").on_hover_text("Forward relays (>) and hold MSG TO: messages for others.");
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut st.hb_ack, "Acknowledge heartbeats");
            ui.add(egui::DragValue::new(&mut st.ack_minutes).range(1..=120).suffix(" min")).on_hover_text("Answer each station's heartbeat or @ALLCALL at most once in this time.");
            ui.checkbox(&mut st.hb_pause_in_qso, "Not during a QSO").on_hover_text("No heartbeat acknowledgements while a station is picked for a reply.");
        });
        ui.horizontal(|ui| {
            ui.label("Idle watchdog");
            ui.add(egui::DragValue::new(&mut st.idle_minutes).range(0..=240).suffix(" min")).on_hover_text("Nothing is answered once you have not typed for this long (0 = off).");
        });
        ui.horizontal(|ui| {
            ui.label("Hide decodes from");
            let buf = edits.entry("rx_block").or_insert_with(|| self.prefs.js8.rx_block.join(", "));
            if ui.add(egui::TextEdit::singleline(buf).hint_text("callsigns").desired_width(260.0)).on_hover_text("RX block list: these stations' messages are not shown, filed or sent to the API.").changed() {
                self.prefs.js8.rx_block = parse_list(buf);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn band_hopping_windows() {
        let h = |from: &str, until: &str, mhz: f64| Hop { from: from.into(), until: until.into(), hz: mhz * 1e6, about: String::new() };
        let hops = [h("00:00", "23:59", 7.078), h("12:00", "14:30", 14.078), h("22:00", "02:00", 3.578), h("25:00", "26:00", 1.0), h("10:00", "11:00", 0.0)];
        let at = |hh: u32, mm: u32| hop_at(&hops, hh * 60 + mm).map(|h| h.hz / 1e6);
        assert_eq!(at(8, 0), Some(7.078));
        // Both ends count; the last window that holds the time wins.
        assert_eq!((at(12, 0), at(14, 30), at(14, 31)), (Some(14.078), Some(14.078), Some(7.078)));
        // Past midnight.
        assert_eq!((at(23, 0), at(1, 59), at(2, 0), at(2, 1)), (Some(3.578), Some(3.578), Some(3.578), Some(7.078)));
        // A bad time or no dial is never in force.
        assert_eq!(at(10, 30), Some(7.078));
        assert!(hop_at(&[], 0).is_none());
    }

    #[test]
    fn call_activity_keeps_the_latest_stations_per_band() {
        let mut act = super::Activity::new();
        for i in 0..super::MAX_CALLS + 5 {
            super::note_heard(&mut act, 7_078_000.0, &serde_json::json!({ "from": format!("K{i}AB"), "to": "K0AB", "utc": 100.0 + i as f64 }), "");
        }
        let band = &act[&7078];
        assert_eq!(band.len(), super::MAX_CALLS);
        assert!(!band.contains_key("K0AB") && band.contains_key(&format!("K{}AB", super::MAX_CALLS + 4)));
        assert!(band.values().all(|h| !h.hearing.contains("K0AB") && !h.heard_by.contains("K1AB")), "links to dropped stations");
    }

    use super::*;

    #[test]
    fn activity_distance_and_lists() {
        let mut act = Activity::new();
        note_heard(&mut act, 7_078_000.0, &json!({ "from": "W9XYZ", "snr": -12, "utc": 100.0, "freq_hz": 1210.0, "grid": "fn42" }), "");
        note_heard(&mut act, 7_078_000.0, &json!({ "from": "W9XYZ", "snr": -8, "utc": 115.0, "freq_hz": 1212.0, "grid": null }), "");
        note_heard(&mut act, 14_078_000.0, &json!({ "from": "<....>" }), "");
        note_heard(&mut act, 14_078_000.0, &json!({ "to": "K1ABC" }), "");
        let h = &act[&7_078][&"W9XYZ".to_string()];
        assert_eq!((h.snr, h.utc, h.offset_hz, h.grid.as_str(), h.count), (-8, 115.0, 1212.0, "FN42", 2));
        assert!(!act.contains_key(&14_078) || act[&14_078].is_empty());
        // Copenhagen (JO65) to Boston (FN42): about 5 900 km, west-north-west.
        let (km, az) = distance_bearing("JO65ab", "FN42").unwrap();
        assert!((5_600.0..6_200.0).contains(&km) && (285.0..300.0).contains(&az), "{km} {az}");
        assert!(distance_bearing("", "FN42").is_none() && distance_bearing("JO65", "ZZ99").is_none());
        assert_eq!(utc_clock(1_700_000_040.0), "22:14:00");
        assert_eq!(parse_list(" k1abc, W9XYZ/P;;@ares "), ["K1ABC", "W9XYZ/P", "@ARES"]);
    }

    #[test]
    fn heard_graph_icons_and_qsy() {
        let mut act = Activity::new();
        let dial = 7_078_000.0;
        note_heard(&mut act, dial, &json!({ "from": "W9XYZ", "to": "@ALLCALL", "cmd": "CQ CQ CQ", "utc": 1000.0, "freq_hz": 1210.0 }), "K1ABC");
        note_heard(&mut act, dial, &json!({ "from": "K2DEF", "to": "K1ABC", "cmd": "SNR?", "utc": 1015.0, "freq_hz": 1700.0 }), "K1ABC");
        note_heard(&mut act, dial, &json!({ "from": "W9XYZ", "to": "N0CALL", "cmd": "HEARING", "text": "K2DEF VE3ABC HELLO", "utc": 1030.0, "freq_hz": 1210.0 }), "K1ABC");
        let band = &act[&band_of(dial)];
        let set = |v: &[&str]| v.iter().map(|c| c.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(band["K1ABC"].hearing, set(&["K2DEF", "W9XYZ"]));
        assert_eq!(band["W9XYZ"].hearing, set(&["K2DEF", "N0CALL", "VE3ABC"]));
        assert_eq!(band["W9XYZ"].heard_by, set(&["K1ABC"]));
        assert_eq!(band["K2DEF"].heard_by, set(&["K1ABC", "W9XYZ"]));
        // Only stations decoded count as heard.
        assert_eq!((band["W9XYZ"].count, band["VE3ABC"].count), (2, 0));
        // Icons: CQ for 5 minutes; a message to you means it hears you; blocked and unread first.
        let (w, k) = (&band["W9XYZ"], &band["K2DEF"]);
        assert_eq!(icon(w, false, false, 1100.0).map(|i| i.0), Some("☎"));
        assert_eq!(icon(w, false, false, 1400.0), None);
        assert_eq!(icon(k, false, false, 9999.0).map(|i| i.0), Some("★"));
        assert_eq!(icon(k, false, true, 0.0).map(|i| i.0), Some("⚑"));
        assert_eq!(icon(k, true, true, 0.0).map(|i| i.0), Some("x"));
        // QSY 290 Hz down to centre W9XYZ at 1500 Hz: the dial goes up, the offsets down.
        let new = qsy(&mut act, dial, 1790.0, 1500.0);
        assert_eq!(new, 7_078_290.0);
        let band = &act[&band_of(new)];
        assert_eq!((band["W9XYZ"].offset_hz, band["K2DEF"].offset_hz), (920.0, 1410.0));
        // Kept as JSON across restarts.
        let back: Activity = serde_json::from_str(&serde_json::to_string(&act).unwrap()).unwrap();
        assert_eq!(back, act);
    }

    #[test]
    fn relay_icon_marks_a_relaying_station() {
        let mut act = Activity::new();
        let dial = 7_078_000.0;
        // A message that reached us relayed through K2DEF (a non-empty route back).
        note_heard(&mut act, dial, &json!({ "from": "K2DEF", "to": "K1ABC", "utc": 1000.0, "record": { "path": "K2DEF>W9XYZ" } }), "K1ABC");
        note_heard(&mut act, dial, &json!({ "from": "W9XYZ", "to": "K1ABC", "utc": 1000.0 }), "K1ABC");
        let band = &act[&band_of(dial)];
        assert!(band["K2DEF"].relay_utc > 0.0 && band["W9XYZ"].relay_utc == 0.0);
        // Its message to us (★) outranks the relay mark; a station only relaying shows ↪.
        assert_eq!(icon(&band["K2DEF"], false, false, 2000.0).map(|i| i.0), Some("★"));
        let mut only_relay = band["K2DEF"].clone();
        only_relay.ack_utc = 0.0;
        assert_eq!(icon(&only_relay, false, false, 2000.0).map(|i| i.0), Some("↪"));
    }

    #[test]
    fn missing_frame_mark_after_a_period_and_a_half() {
        let mut open = Vec::new();
        let frame = |utc: f64, f: f64, last: bool| json!({ "submode": "Normal", "freq_hz": f, "utc": utc, "last": last, "text": "HELLO" });
        assert!(missing_frames(&mut open, Some(&frame(0.0, 1500.0, false)), 15.0).is_empty());
        // The next frame came (5 Hz off is the same station): the line goes on.
        assert!(missing_frames(&mut open, Some(&frame(15.0, 1505.0, false)), 30.0).is_empty());
        assert!(missing_frames(&mut open, None, 15.0 + 2.5 * 15.0 - 0.1).is_empty());
        let gone = missing_frames(&mut open, None, 15.0 + 2.5 * 15.0);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].p["freq_hz"], 1505.0);
        assert!(open.is_empty());
        // A last frame closes the line: no mark.
        missing_frames(&mut open, Some(&frame(0.0, 900.0, false)), 15.0);
        missing_frames(&mut open, Some(&frame(15.0, 900.0, true)), 30.0);
        assert!(missing_frames(&mut open, None, 1e6).is_empty());
        // Unknown speed or no offset: ignored.
        assert!(missing_frames(&mut open, Some(&json!({ "submode": "?", "freq_hz": 1.0, "last": false })), 0.0).is_empty() && open.is_empty());
    }
}
