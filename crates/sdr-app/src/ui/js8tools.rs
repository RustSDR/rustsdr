//! JS8Call's tools around the decoder: the channel's speeds, clock correction and WAV saving, a
//! UTC clock, the call activity table (per band, with distance and bearing), the station
//! settings that change what JS8Call would answer, and the RX callsign block list. Desktop only.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_js8::js8::directed::{Context, listed};
use sdr_core::Command;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// One station in the call activity table.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Heard {
    pub snr: i32,
    /// UTC of the last decode (s).
    pub utc: f64,
    pub offset_hz: f64,
    pub grid: String,
    pub count: u32,
}

/// Call activity per band (dial frequency rounded to the kHz), kept for the session.
pub(crate) type Activity = BTreeMap<u64, BTreeMap<String, Heard>>;

/// Files a `js8` event's sender in the band's call activity.
pub(crate) fn note_heard(act: &mut Activity, dial: f64, p: &Value) {
    let Some(from) = p["from"].as_str().map(|c| c.trim_matches(['<', '>'])).filter(|c| !c.is_empty() && !c.contains('.')) else { return };
    let h = act.entry((dial / 1e3).round() as u64).or_default().entry(from.to_string()).or_default();
    h.snr = p["snr"].as_i64().unwrap_or(h.snr as i64) as i32;
    h.utc = p["utc"].as_f64().unwrap_or(h.utc);
    h.offset_hz = p["freq_hz"].as_f64().unwrap_or(h.offset_hz);
    if let Some(g) = p["grid"].as_str().map(str::trim).filter(|g| g.len() >= 4) {
        h.grid = g.to_uppercase();
    }
    h.count += 1;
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
        json!({ "submode": self.prefs.tx.js8_speed, "multi": j.multi, "clock_offset_s": j.clock_offset_s, "auto_clock": j.auto_clock, "wav_dir": wav })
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
            ui.checkbox(&mut j.multi, "All speeds").on_hover_text("Decode Normal, Fast, JS8 40 and Slow at once, each in its own periods (JS8Call's multi-decoder). Off: only the speed picked for transmitting.");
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
        let now = super::decoders::unix_now();
        let Some(heard) = self.js8.activity.get(&((dial / 1e3).round() as u64)) else { return };
        for (i, (call, h)) in heard.iter().filter(|(_, h)| now - h.utc < 900.0).enumerate() {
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
        let band = (dial / 1e3).round() as u64;
        let mine = self.prefs.tx.grid.trim().to_uppercase();
        let now = super::decoders::unix_now();
        let mut rows: Vec<(String, Heard)> = self.js8.activity.get(&band).map(|m| m.iter().map(|(c, h)| (c.clone(), h.clone())).collect()).unwrap_or_default();
        rows.sort_by(|a, b| b.1.utc.total_cmp(&a.1.utc));
        let others = self.js8.activity.iter().filter(|(b, m)| **b != band && !m.is_empty()).count();
        let title = format!("Call activity ({}){}", rows.len(), if others > 0 { format!(" · {others} other bands this session") } else { String::new() });
        let mut pick: Option<(String, i32, f64)> = None;
        let mut block: Option<String> = None;
        egui::CollapsingHeader::new(RichText::new(title).strong()).id_salt("js8_activity").show(ui, |ui| {
            if rows.is_empty() {
                ui.label(RichText::new(format!("Nobody heard on {} yet.", fmt_hz(dial))).color(theme::TEXT_DIM));
                return;
            }
            egui::ScrollArea::vertical().id_salt("js8_activity_list").max_height(220.0).show(ui, |ui| {
                egui::Grid::new("js8_activity_grid").striped(true).num_columns(7).show(ui, |ui| {
                    for h in ["Callsign", "SNR", "Offset", "Heard", "Grid", "km", "Bearing"] {
                        ui.label(RichText::new(h).small().strong());
                    }
                    ui.end_row();
                    for (call, h) in &rows {
                        let r = ui.add(egui::Label::new(RichText::new(call).monospace()).sense(egui::Sense::click()));
                        let r = r.on_hover_text(format!("Heard {}× · click to reply · right-click for more", h.count));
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
    }

    /// Settings › Transmit: what JS8Call would answer, and the RX block list.
    pub(crate) fn js8_station_settings(&mut self, ui: &mut egui::Ui) {
        theme::section_help(ui, "JS8 station", "JS8Call's station settings. RustSDR never answers by itself: these change the replies it shows under the inbox (what JS8Call would send) and the texts of the CQ, HB and reply buttons.");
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
    use super::*;

    #[test]
    fn activity_distance_and_lists() {
        let mut act = Activity::new();
        note_heard(&mut act, 7_078_000.0, &json!({ "from": "W9XYZ", "snr": -12, "utc": 100.0, "freq_hz": 1210.0, "grid": "fn42" }));
        note_heard(&mut act, 7_078_000.0, &json!({ "from": "W9XYZ", "snr": -8, "utc": 115.0, "freq_hz": 1212.0, "grid": null }));
        note_heard(&mut act, 14_078_000.0, &json!({ "from": "<....>" }));
        note_heard(&mut act, 14_078_000.0, &json!({ "to": "K1ABC" }));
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
}
