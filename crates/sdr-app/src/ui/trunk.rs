//! Following trunked calls from the digital-voice card: runs `sdr_session::trunk::Follower` on
//! the decoder's events and carries out what it asks (a second digital receiver on the voice
//! channel, or a retune), and the per-system channel table (LCN → frequency) with DSD+ import.

use super::decoders::unix_now;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_core::Command;
use sdr_session::trunk::{Action, State, View};

/// The demo radio's Capacity Plus site sends no frequencies (as on air): its table.
const DEMO_TABLES: [(&str, u16, f64); 2] =
    [("Cap+ CC 1", 1, 455.0125e6), ("Cap+ CC 1", 2, 455.0375e6)];

impl App {
    /// Where the control receiver (the decoder's VFO) listens.
    fn trunk_view(&self) -> View {
        let off = self
            .rig
            .dec
            .vfo
            .and_then(|v| self.rig.channels.iter().find(|c| c.id == v))
            .map_or(0.0, |c| c.offset_hz);
        View {
            center_hz: self.rig.center_hz,
            rate: self.rig.rate,
            control_hz: self.rig.center_hz + off,
        }
    }

    /// A `digital` event from channel `source`.
    pub(crate) fn trunk_event(&mut self, source: u32, p: &serde_json::Value) {
        if !self.rig.dec.follow {
            return;
        }
        let control = self.rig.dec.channel;
        let view = self.trunk_view();
        let f = &mut self.rig.dec.trunk;
        if source != control.unwrap_or(0) && !f.is_voice(source, control) {
            return;
        }
        f.set_view(view);
        let from_voice = f.is_voice(source, control);
        // Wall-clock time: the follower's timeouts are real, and the frame clock runs on its own in tests.
        let a = f.on_event(unix_now(), from_voice, p);
        self.trunk_do(a);
    }

    /// Every frame: the follower's timeouts.
    pub(crate) fn trunk_tick(&mut self) {
        if !self.rig.dec.follow || self.rig.dec.channel.is_none() {
            return;
        }
        let view = self.trunk_view();
        self.rig.dec.trunk.set_view(view);
        let a = self.rig.dec.trunk.tick(unix_now());
        self.trunk_do(a);
    }

    /// Following off (or the decoder stopped): voice receiver closed, back on the control channel.
    pub(crate) fn trunk_stop(&mut self) {
        let a = self.rig.dec.trunk.stop();
        self.trunk_do(a);
    }

    fn trunk_do(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Open {
                    offset_hz,
                    mut settings,
                } => {
                    settings["voice"] = (!self.rig.dec.speech_off).into();
                    settings["wav_dir"] = self.call_wav_dir().into();
                    self.rig.engine.send(Command::AddChannel {
                        plugin: "digital".into(),
                        offset_hz,
                        settings,
                    });
                }
                Action::Move {
                    offset_hz,
                    mut settings,
                } => {
                    if let Some(id) = self.rig.dec.trunk.voice_id() {
                        settings["voice"] = (!self.rig.dec.speech_off).into();
                        settings["wav_dir"] = self.call_wav_dir().into();
                        self.rig
                            .engine
                            .send(Command::SetChannelOffset { id, offset_hz });
                        self.rig
                            .engine
                            .send(Command::SetChannelSettings { id, settings });
                    }
                }
                Action::Close => {
                    if let Some(id) = self.rig.dec.trunk.voice_id() {
                        self.rig.engine.send(Command::RemoveChannel { id });
                    }
                }
                Action::Center { hz } => self.rig.engine.send(Command::SetFrequency { hz }),
                Action::Control { hz } => {
                    let Some(v) = self.rig.dec.vfo else { continue };
                    let off = hz - self.rig.center_hz;
                    if off.abs() < self.rig.rate / 2.0 - 12.5e3 {
                        self.set_offset(v, off);
                    } else {
                        let now = self.trunk_view();
                        self.rig.engine.send(Command::SetFrequency {
                            hz: hz - (now.control_hz - now.center_hz),
                        });
                    }
                }
            }
        }
    }

    /// The tables saved in the settings (and the demo's), as the follower uses them.
    fn trunk_tables_sync(&mut self) {
        let mut t = self.prefs.trunk_tables.clone();
        if self.is_demo() {
            for (sys, ch, hz) in DEMO_TABLES {
                t.entry(sys.into()).or_default().entry(ch).or_insert(hz);
            }
        }
        self.rig.dec.trunk.tables = t;
    }

    fn set_follow(&mut self, on: bool) {
        if on != self.rig.dec.follow {
            self.rig.dec.follow = on;
            if on {
                self.trunk_tables_sync();
            } else {
                self.trunk_stop();
            }
        }
    }

    /// For assistants (MCP) and tests: the card's follow switch (`None`: leave it) and what is
    /// followed now.
    pub fn follow_trunk(&mut self, on: Option<bool>) -> Result<serde_json::Value, String> {
        if self.rig.dec.running != Some("digital") || self.rig.dec.channel.is_none() {
            return Err("start the digital decoder on a trunked control or rest channel first (start_decoder digital)".into());
        }
        if let Some(on) = on {
            self.set_follow(on);
        }
        let mut r = self.rig.dec.trunk.report();
        r["following"] = self.rig.dec.follow.into();
        Ok(r)
    }

    /// On the digital-voice card: follow switch, system, followed call, channel table.
    pub(crate) fn trunk_controls(&mut self, ui: &mut egui::Ui) {
        let mut on = self.rig.dec.follow;
        ui.checkbox(&mut on, "Follow trunked calls").on_hover_text(
            "Stay on the control channel and listen to each call on its voice channel: a second receiver when the channel is inside the radio's view, otherwise the radio retunes and comes back when the call ends. Works with DMR Tier III, Capacity Plus, Connect Plus, Hytera XPT, P25 and NXDN control channels. Encrypted calls stay silent.",
        );
        self.set_follow(on);
        if !on {
            return;
        }
        let f = &self.rig.dec.trunk;
        let dim = |t: String| RichText::new(t).small().color(theme::TEXT_DIM);
        ui.label(dim(match (&f.system, &f.site) {
            (Some(s), Some(i)) => format!("System {s} · {i}"),
            (Some(s), None) => format!("System {s}"),
            _ => "No trunked system heard yet: tune to a control or rest channel".into(),
        }));
        let now = match &f.call {
            Some((g, hz, _)) => {
                let to = if g.call == "group" { "TG " } else { "" };
                let slot = g.slot.map(|s| format!(" slot {s}")).unwrap_or_default();
                let what = match f.state {
                    State::Tuning => "Tuning to",
                    State::Hang => "Holding",
                    _ => "Following",
                };
                RichText::new(format!("{what} {to}{} · {}{slot}", g.dst, fmt_hz(*hz)))
                    .small()
                    .color(theme::GOOD)
            }
            None => dim("Waiting for a call".into()),
        };
        ui.label(now);
        egui::CollapsingHeader::new("Channel table")
            .id_salt("trunk_table")
            .show(ui, |ui| self.trunk_table_body(ui));
    }

    /// The channels of a DSD+ .frequencies file, added to the table of the system heard.
    fn import_trunk_table(&mut self, _name: String, bytes: Vec<u8>) {
        let sys = self.rig.dec.trunk.system.clone().unwrap_or_else(|| "default".into());
        let lines = sdr_session::trunk::parse_frequencies(&String::from_utf8_lossy(&bytes));
        self.toast(format!("{} channels imported", lines.len()), false);
        let table = self.prefs.trunk_tables.entry(sys).or_default();
        table.extend(lines.into_iter().map(|l| (l.channel, l.hz)));
        self.trunk_tables_sync();
    }

    /// LCN (or LPCN / NXDN channel) → downlink frequency for the system heard, saved in the
    /// settings. Tier III and P25 systems send their frequencies themselves.
    fn trunk_table_body(&mut self, ui: &mut egui::Ui) {
        let sys = self
            .rig
            .dec
            .trunk
            .system
            .clone()
            .unwrap_or_else(|| "default".into());
        ui.label(RichText::new(format!("For {sys}. Capacity Plus, Connect Plus, XPT and NXDN systems do not send their frequencies: enter each channel number and its (repeater output) frequency.")).small().color(theme::TEXT_DIM));
        let mut rows: Vec<(u16, f64)> = self
            .prefs
            .trunk_tables
            .get(&sys)
            .map(|t| t.iter().map(|(&c, &h)| (c, h)).collect())
            .unwrap_or_default();
        let before = rows.clone();
        let mut remove = None;
        egui::Grid::new("trunk_rows").num_columns(3).show(ui, |ui| {
            for (i, (ch, hz)) in rows.iter_mut().enumerate() {
                ui.add(egui::DragValue::new(ch).range(0..=4095).prefix("ch "));
                let mut mhz = *hz / 1e6;
                ui.add(
                    egui::DragValue::new(&mut mhz)
                        .range(25.0..=6000.0)
                        .speed(0.0125)
                        .max_decimals(5)
                        .suffix(" MHz"),
                );
                *hz = (mhz * 1e6).round();
                if ui
                    .small_button("✖")
                    .on_hover_text("Remove this channel")
                    .clicked()
                {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            rows.remove(i);
        }
        ui.horizontal(|ui| {
            if ui
                .small_button("➕ Channel")
                .on_hover_text(
                    "Add a channel: its number as the system sends it, and its frequency",
                )
                .clicked()
            {
                let next = rows.iter().map(|r| r.0).max().unwrap_or(0) + 1;
                rows.push((
                    next,
                    rows.last()
                        .map_or(self.trunk_view().control_hz, |r| r.1 + 25e3),
                ));
            }
            if ui
                .small_button("Import DSD+ …")
                .on_hover_text("Read the channels of a DSD+ .frequencies file into this table")
                .clicked()
            {
                self.choose_file("DSD+ frequencies", &["frequencies", "txt"], App::import_trunk_table);
            }
        });
        if rows != before {
            self.prefs
                .trunk_tables
                .insert(sys, rows.into_iter().collect());
            self.trunk_tables_sync();
        }
    }
}
