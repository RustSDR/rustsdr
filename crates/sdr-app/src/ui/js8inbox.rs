//! JS8 inbox under the JS8 compose box (`docs/specs/js8-messaging.md` section 7): messages for the
//! user's callsign, relays to and past it, stored messages, and the exact reply JS8Call would send.
// No automatic replies: that would be unattended operation. A reply goes out only when the user clicks Send.

use super::settings::SettingsTab;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_js8::js8::directed::{Inbox, Outcome, Record};
use sdr_ch_js8::js8::{Submode, build_frames};
use serde_json::Value;
use crate::platform::Store;

#[derive(Default)]
pub(crate) struct Js8Inbox {
    pub(crate) inbox: Inbox,
    loaded: bool,
    /// Tests: where to keep the inbox instead of the user's storage.
    pub(crate) file: Option<(Store, String)>,
    /// Who the directed messages still arriving are for (the decoder's `js8_status`).
    pub(crate) receiving: Vec<String>,
    /// The decoder's last `js8_clock` event.
    pub(crate) clock: Value,
    /// Who was heard, per band (kept with the inbox).
    pub(crate) activity: super::js8tools::Activity,
    /// The decoder's last `js8_level` event (input meter).
    pub(crate) level: Value,
    /// The dial band hopping last moved to: a hand-tuned dial stays until the next window.
    pub(crate) hopped: Option<f64>,
    /// Free text still arriving, for the missing-frame mark.
    pub(crate) open_text: Vec<super::js8tools::OpenText>,
    /// When the user last typed in the transmit box (UTC s).
    pub(crate) last_typed: f64,
    /// Callsign lists being edited in Settings, as typed.
    pub(crate) list_edits: std::collections::BTreeMap<&'static str, String>,
}

/// Where the call activity is kept, next to the inbox.
const ACTIVITY_FILE: &str = "js8_activity.json";

/// `HH:MM:SS` of a UTC time in seconds.
fn hms(utc: f64) -> String {
    let t = utc.rem_euclid(86_400.0) as u64;
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

impl App {
    /// Keeps the JS8 inbox in `path` instead of the config folder (for UI tests).
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_js8_inbox_file(&mut self, path: std::path::PathBuf) {
        let name = path.file_name().map_or_else(|| "js8_inbox.json".into(), |n| n.to_string_lossy().into_owned());
        let dir = path.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        self.js8 = Js8Inbox { file: Some((Store::at(dir), name)), ..Default::default() };
    }

    /// The text in the transmit box (for UI tests).
    #[doc(hidden)]
    pub fn tx_text(&self) -> &str {
        &self.tx.text
    }

    /// Sets the station's callsign and locator as Settings › Transmit would (for UI tests).
    #[doc(hidden)]
    pub fn set_station(&mut self, call: &str, grid: &str) {
        (self.prefs.tx.call, self.prefs.tx.grid) = (call.into(), grid.into());
    }

    /// Band hopping on, with one all-day window at `hz`; and the JS8 receiver's dial (for UI tests).
    #[doc(hidden)]
    pub fn set_js8_hop(&mut self, hz: f64) {
        self.prefs.js8.hop = true;
        self.prefs.js8.hops = vec![super::js8tools::Hop { from: "00:00".into(), until: "23:59".into(), hz, about: "test".into() }];
    }

    #[doc(hidden)]
    pub fn js8_dial(&self) -> Option<f64> {
        self.decoder_dial()
    }

    /// Where the inbox is kept, and its name. Tests (no audio) only ever use the file they set.
    fn js8_inbox_file(&self) -> Option<(Store, String)> {
        self.js8.file.clone().or_else(|| self.audio_enabled.then(|| (Store::user(), "js8_inbox.json".into())))
    }

    pub(crate) fn js8_load(&mut self) {
        if std::mem::replace(&mut self.js8.loaded, true) {
            return;
        }
        let Some((store, name)) = self.js8_inbox_file() else { return };
        // Call activity: a damaged file only loses the history, so it is not kept aside.
        if let Some(act) = store.read(ACTIVITY_FILE).and_then(|a| serde_json::from_str(&a).ok()) {
            self.js8.activity = act;
        }
        let Some(saved) = store.read(&name) else { return };
        match serde_json::from_str(&saved) {
            Ok(inbox) => self.js8.inbox = inbox,
            // Damaged: moved aside (as settings.json), so the next save does not destroy it.
            Err(e) => {
                let bad = format!("{name}.bad");
                let kept = match store.rename(&name, &bad) {
                    Ok(()) => format!("it was kept as {}", store.path(&bad).map_or(bad, |p| p.display().to_string())),
                    Err(e) => format!("could not keep a copy ({e})"),
                };
                self.error(format!("The JS8 inbox could not be read ({e}), so it starts empty; {kept}."));
            }
        }
    }

    /// Your own traffic: kept on this computer only, never sent anywhere.
    pub(crate) fn js8_save(&mut self) {
        let Some((store, name)) = self.js8_inbox_file() else { return };
        let json = serde_json::to_string_pretty(&self.js8.inbox).unwrap_or_default();
        if let Err(e) = store.write(&name, &json, false) {
            self.error(format!("Could not save the JS8 inbox: {e}"));
        }
    }

    /// The call activity of every band, next to the inbox.
    pub(crate) fn js8_save_activity(&mut self) {
        let Some((store, _)) = self.js8_inbox_file() else { return };
        let json = serde_json::to_string(&self.js8.activity).unwrap_or_default();
        if let Err(e) = store.write(ACTIVITY_FILE, &json, false) {
            self.error(format!("Could not save the JS8 call activity: {e}"));
        }
    }

    /// A `js8` event: files it for the user's callsign.
    pub(crate) fn js8_heard(&mut self, p: &Value) {
        let shown = serde_json::from_value::<Record>(p["record"].clone()).map_or_else(|_| p["text"].as_str().unwrap_or("").to_string(), |r| r.display());
        self.js8_log_heard(p, &shown);
        let dial = self.tx_target("js8").map_or(0.0, |(d, _)| d);
        self.js8_load();
        super::js8tools::note_heard(&mut self.js8.activity, dial, p, &self.prefs.tx.call);
        self.js8_save_activity();
        let Ok(rec) = serde_json::from_value::<Record>(p["record"].clone()) else { return };
        let (call, grid) = (self.prefs.tx.call.clone(), self.prefs.tx.grid.clone());
        let ctx = self.js8_context();
        let before = self.js8.inbox.entries.iter().filter(|e| !e.read).count();
        if self.js8.inbox.take_with(&rec, &call, &grid, &self.prefs.js8.station, &ctx) {
            // A notification for something new for the user (not for a resend).
            if let Some(e) = self.js8.inbox.entries.last().filter(|_| self.js8.inbox.entries.iter().filter(|e| !e.read).count() > before) {
                let what = format!("JS8 {} from {}: {}", e.kind.label().to_lowercase(), e.from, if e.note.is_empty() { &e.text } else { &e.note });
                self.toast(what, false);
                self.notify_sound(crate::ui::settings::Event::Message);
            }
            for e in self.js8.inbox.entries.iter_mut().filter(|e| e.dial_hz == 0.0) {
                e.dial_hz = dial;
            }
            self.js8_save();
        }
    }

    /// The "📥 Inbox" section of the JS8 window.
    pub(crate) fn js8_inbox_ui(&mut self, ui: &mut egui::Ui) {
        self.js8_load();
        let call = self.prefs.tx.call.trim().to_uppercase();
        let unread = self.js8.inbox.entries.iter().filter(|e| !e.read).count();
        let title = if unread > 0 { format!("📥 Inbox ({unread} new)") } else { "📥 Inbox".to_string() };
        let mut changed = false;
        let mut send: Option<String> = None;
        // A reply started from an entry's Reply menu, for the transmit box.
        let mut compose: Option<String> = None;
        let can_send = self.tx_ready().is_some() && !self.tx.busy();
        let grid = self.prefs.tx.grid.clone();
        egui::CollapsingHeader::new(RichText::new(title).strong())
            .id_salt("js8_inbox")
            .default_open(true)
            .show(ui, |ui| {
                if call.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Set your callsign to see messages for you:").color(theme::TEXT_DIM));
                        if ui.link("Settings › Transmit…").clicked() {
                            self.show_settings = true;
                            self.settings_tab = SettingsTab::Transmit;
                        }
                    });
                    return;
                }
                let ib = &mut self.js8.inbox;
                if ib.entries.is_empty() && ib.previews.is_empty() && ib.held.is_empty() {
                    ui.label(RichText::new(format!("Nothing for {call} yet. Messages to you, relays and the replies JS8Call would send show here.")).color(theme::TEXT_DIM));
                }
                if !ib.entries.is_empty() || ib.held.iter().any(|h| h.delivered) {
                    ui.horizontal(|ui| {
                        if ui.small_button("Mark all read").clicked() {
                            ib.entries.iter_mut().for_each(|e| e.read = true);
                            changed = true;
                        }
                        if ui.small_button("Delete read").on_hover_text("Delete the messages you have opened, and held messages ticked as sent").clicked() {
                            ib.entries.retain(|e| !e.read);
                            ib.held.retain(|h| !h.delivered);
                            changed = true;
                        }
                    });
                }
                let mut delete = None;
                egui::ScrollArea::vertical().id_salt("js8_inbox_list").max_height(260.0).show(ui, |ui| {
                    for (i, e) in ib.entries.iter_mut().enumerate().rev().take(50) {
                        let mut head = format!("{} · {} · {}", e.kind.label(), e.from, hms(e.utc));
                        if e.count > 1 {
                            head += &format!(" · heard {}×", e.count);
                        }
                        if e.closed {
                            head += " · fetched";
                        }
                        let text = RichText::new(head);
                        let shown = egui::CollapsingHeader::new(if e.read { text } else { text.strong().color(theme::ACCENT) })
                            .id_salt(("js8_entry", i))
                            .show(ui, |ui| {
                                let freq = if e.dial_hz > 0.0 { fmt_hz(e.dial_hz + e.offset_hz) } else { format!("{:.0} Hz", e.offset_hz) };
                                ui.label(RichText::new(format!("to {} · {freq} · {:+} dB", e.to, e.snr)).small().color(theme::TEXT_DIM));
                                if !e.text.is_empty() {
                                    ui.add(egui::Label::new(RichText::new(&e.text).monospace()).wrap());
                                }
                                if !e.note.is_empty() {
                                    ui.label(RichText::new(&e.note).small());
                                }
                                if !e.suggest.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&e.suggest).monospace());
                                        if ui.small_button("📋 Copy").on_hover_text("Copy this command").clicked() {
                                            ui.ctx().copy_text(e.suggest.clone());
                                        }
                                    });
                                }
                                ui.horizontal(|ui| {
                                    let replies = e.replies();
                                    if !replies.is_empty() {
                                        ui.menu_button("↩ Reply ⏷", |ui| {
                                            for (label, text) in replies {
                                                if ui.button(label).clicked() {
                                                    compose = Some(text);
                                                    ui.close();
                                                }
                                            }
                                        })
                                        .response
                                        .on_hover_text("Start a reply in the transmit box: type the message after it and press Send. A message that names its originator can go back to them through the sender, or straight to them.");
                                    }
                                    if ui.small_button("Delete").clicked() {
                                        delete = Some(i);
                                    }
                                });
                            });
                        if shown.body_returned.is_some() && !e.read {
                            e.read = true;
                            changed = true;
                        }
                    }
                    if let Some(i) = delete {
                        ib.entries.remove(i);
                        changed = true;
                    }
                    if !ib.held.is_empty() && theme::fold(ui, "Held for others", "Messages left with you for another station, to pass on when they ask") {
                        for h in ib.held.iter_mut().rev() {
                            ui.horizontal(|ui| {
                                changed |= ui.checkbox(&mut h.delivered, "sent").on_hover_text("Tick once you have sent it to them (a QUERY MSG answer)").changed();
                                ui.label(RichText::new(format!("#{} for {} from {}: {}", h.id, h.to, h.from, h.text)).monospace());
                            });
                        }
                    }
                    let answers = !ib.previews.is_empty() && theme::fold(ui, "What JS8Call would answer", "With its default settings JS8Call answers these by itself (after you confirm). RustSDR never does: copy the text, or click Send.");
                    for (i, p) in ib.previews.iter().enumerate().take(if answers { 20 } else { 0 }) {
                        ui.label(RichText::new(format!("{}  {}", hms(p.utc), p.request.replace(sdr_ch_js8::js8::message::EOT, &self.prefs.js8.eot))).monospace().small().color(theme::TEXT_DIM));
                        let (label, text) = match &p.outcome {
                            Outcome::Reply(t) => ("Would reply", t),
                            Outcome::Forward(t) => ("Would forward", t),
                            Outcome::NoReply(why) => {
                                ui.label(format!("Would not reply: {why}"));
                                continue;
                            }
                        };
                        // Encoded only on hover.
                        let frames = |ui: &mut egui::Ui| {
                            let f = build_frames(text, &call, &grid, None, p.submode).iter().map(|f| format!("{} ({})", f.text, f.i3)).collect::<Vec<_>>().join("\n");
                            ui.label(format!("Frames:\n{f}"));
                        };
                        ui.horizontal(|ui| {
                            ui.label(format!("{label}:"));
                            ui.label(RichText::new(text).monospace().strong()).on_hover_ui(frames);
                            if ui.small_button("📋 Copy").on_hover_text("Copy the reply text").clicked() {
                                ui.ctx().copy_text(text.clone());
                            }
                            if can_send {
                                let b = ui.push_id(("js8_send", i), |ui| ui.small_button("Send")).inner;
                                if b.on_hover_text("Send this through the transmit box above, in the next period").clicked() {
                                    send = Some(text.clone());
                                }
                            }
                        });
                        let offset = if p.hb { "a random free offset 500–1000 Hz" } else { "your own offset" };
                        let mut how = format!("Checks passed (auto-reply on): JS8Call would send this after you confirm, on {offset}, from {} UTC", hms(p.at));
                        if p.approximate {
                            how += " (approximate: RustSDR does not know your idle time or JS8Call version)";
                        }
                        if p.submode != Submode::Normal {
                            how += &format!(" ({})", p.submode.name());
                        }
                        ui.label(RichText::new(how).small().color(theme::TEXT_DIM));
                    }
                });
            });
        if changed {
            self.js8_save();
        }
        if let Some(text) = compose
            && !self.tx.busy()
        {
            self.tx.to = None;
            self.tx.text = text;
        }
        if let Some(text) = send
            && let Some((dial, mode)) = self.tx_ready()
        {
            self.tx.to = None;
            self.tx.text = text.clone();
            self.start_tx(mode, text, dial, None);
        }
        ui.separator();
    }
}
