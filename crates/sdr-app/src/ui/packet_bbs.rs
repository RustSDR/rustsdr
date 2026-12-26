//! The Packet BBS tab (desktop only): a radio BBS gateway. Packet callers connect over the air to
//! the user's callsign-SSID and are bridged to a telnet BBS (OxideBBS or any other); a KISS TNC
//! serves other packet software. Receive from an SDR receiver in NFM or the rig's sound card;
//! transmit only through the user's own rig (Settings › Transmit), only while armed. The arm
//! switch is never saved, so every start of the app begins disarmed. The station itself, its
//! checks and limits live in `sdr_packet` and `sdr_rig::packet`; this file is the switches.

use super::settings::SettingsTab;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText};
use sdr_packet::ax25::Address;
use sdr_packet::{Config, Input, Limits, Output};
use sdr_rig::Link;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct PacketPrefs {
    /// The BBS's telnet listener.
    pub bbs: String,
    /// The gateway's SSID after the callsign from Settings › Transmit.
    pub ssid: u8,
    /// The packet channel (Hz; 0 = not set).
    pub dial_hz: f64,
    /// Receive from the selected SDR receiver (else the sound card).
    pub sdr_input: bool,
    pub audio_in: Option<String>,
    pub plain: bool,
    pub max_sessions: usize,
    pub idle_min: f64,
    pub kiss: bool,
    pub kiss_addr: String,
    pub duty_pct: f64,
    /// Comma-separated callsigns.
    pub allow: String,
    pub deny: String,
    /// Write the outgoing audio to a WAV file instead of keying.
    pub dry_run: bool,
    /// 1200 (AFSK) or 9600 (G3RUH).
    pub baud: u32,
    /// Accept AX.25 2.2 modulo 128 links (SABME, XID).
    pub mod128: bool,
    /// Repeat frames addressed via the gateway (armed only).
    pub digipeat: bool,
    /// Minutes between ID beacons (armed only; 0 = off).
    pub beacon_min: f64,
    pub beacon_text: String,
}

impl Default for PacketPrefs {
    fn default() -> Self {
        Self {
            bbs: "127.0.0.1:2323".into(),
            ssid: 1,
            dial_hz: 0.0,
            sdr_input: true,
            audio_in: None,
            plain: true,
            max_sessions: 2,
            idle_min: 10.0,
            kiss: true,
            kiss_addr: "127.0.0.1:8001".into(),
            duty_pct: 50.0,
            allow: String::new(),
            deny: String::new(),
            dry_run: false,
            baud: 1200,
            mod128: false,
            digipeat: false,
            beacon_min: 0.0,
            beacon_text: "packet gateway to a BBS".into(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Packet {
    pub open: bool,
    run: Option<sdr_packet::Handle>,
    /// The receiver whose audio feeds the station.
    tap: Option<u32>,
    /// The user's arm switch (never saved).
    pub armed: bool,
    /// VOX: the dial the user confirmed the rig is on, this session.
    vox_dial: Option<f64>,
    /// The tab in front: 0 the station, 1 its traffic, 2 its settings.
    tab: u8,
}

impl Packet {
    pub(crate) fn running(&self) -> bool {
        self.run.is_some()
    }
}

fn list(s: &str) -> Vec<String> {
    s.split([',', ' ']).map(str::trim).filter(|c| !c.is_empty()).map(str::to_uppercase).collect()
}

impl App {
    fn packet_call(&self) -> Result<Address, String> {
        let mut a = Address::parse(&self.prefs.tx.call).map_err(|_| "set your callsign in Settings › Transmit".to_string())?;
        a.ssid = self.prefs.packet.ssid.min(15);
        Ok(a)
    }

    /// Why the station cannot be armed now, if it cannot.
    fn packet_why_not(&self) -> Option<String> {
        let p = &self.prefs.packet;
        if p.dial_hz <= 0.0 {
            return Some("set the packet frequency".into());
        }
        if !self.prefs.tx.sets_dial() && !p.dry_run && self.packet.vox_dial != Some(p.dial_hz) {
            return Some(format!("without CAT, tick that your rig is on {} FM", fmt_hz(p.dial_hz)));
        }
        self.packet.run.as_ref().and_then(|r| r.status().error)
    }

    fn packet_start(&mut self) -> Result<(), String> {
        let p = self.prefs.packet.clone();
        let call = self.packet_call()?;
        let mut cfg = Config::new(call, &p.bbs);
        cfg.plain = p.plain;
        cfg.max_sessions = p.max_sessions.max(1);
        cfg.idle_s = p.idle_min.max(1.0) * 60.0;
        cfg.allow = list(&p.allow);
        cfg.deny = list(&p.deny);
        cfg.kiss = p.kiss.then(|| p.kiss_addr.clone());
        cfg.baud = p.baud;
        cfg.link.modulo128 = p.mod128;
        cfg.digipeat = p.digipeat;
        cfg.beacon_min = p.beacon_min;
        cfg.beacon_text = p.beacon_text.clone();
        let t = &self.prefs.tx;
        let output = if p.dry_run {
            let path = crate::app::config_dir().ok_or("no settings folder for the dry-run file")?.join("packet-bbs-dry-run.wav");
            Output::DryRun { path, level: t.level }
        } else {
            self.rigctld_starter()()?;
            let t = &self.prefs.tx;
            Output::Rig { link: t.link(), audio_out: t.output.clone(), level: t.level }
        };
        let (input, tap) = if p.sdr_input {
            let id = self.rig.selected.ok_or("select the receiver tuned to the packet channel (NFM) first")?;
            if self.rig.stt.is_on(id) {
                return Err("that receiver is being transcribed; stop that first".into());
            }
            let (tx, rx) = std::sync::mpsc::channel();
            self.rig.engine.set_tap(
                id,
                Some(Box::new(move |a| {
                    let mono = if a.stereo { a.samples.chunks(2).map(|f| f[0]).collect() } else { a.samples };
                    let _ = tx.send((a.rate, mono));
                })),
            );
            (Input::Feed(rx), Some(id))
        } else {
            (Input::SoundCard(p.audio_in.clone()), None)
        };
        let ctx = self.ctx.clone();
        let limits = Limits { duty: (p.duty_pct / 100.0).clamp(0.01, 1.0), ..Limits::default() };
        match sdr_packet::start(cfg, self.operator(), p.dial_hz, limits, input, output, false, move || ctx.request_repaint()) {
            Ok(h) => {
                self.packet.run = Some(h);
                self.packet.tap = tap;
                Ok(())
            }
            Err(e) => {
                if let Some(id) = tap {
                    self.rig.engine.set_tap(id, None);
                }
                Err(e)
            }
        }
    }

    pub(crate) fn packet_stop(&mut self) {
        self.packet.armed = false;
        if let Some(id) = self.packet.tap.take() {
            self.rig.engine.set_tap(id, None);
        }
        // Dropping the handle waits for the station thread, which releases PTT.
        self.packet.run = None;
    }

    /// Stop: PTT released, every session dropped, disarmed; the station keeps listening.
    fn packet_halt(&mut self) {
        self.packet.armed = false;
        if let Some(r) = &self.packet.run {
            r.stop_all();
        }
    }

    /// The arm switch, here and in Settings › Transmit.
    pub(crate) fn packet_arm_switch(&mut self, ui: &mut egui::Ui) {
        let why = self.packet_why_not().or_else(|| (!self.packet.running()).then(|| "start the station in the Packet BBS tab first".into()));
        let mut on = self.packet.armed;
        let r = ui
            .add_enabled(why.is_none() || on, egui::Checkbox::new(&mut on, RichText::new("Radio BBS gateway: answer callers automatically").strong()))
            .on_hover_text("While ticked, the station answers packet callers and KISS clients, and digipeats and beacons if those are on, by transmitting through your rig, without asking each time. Never saved: off again when RustSDR starts.")
            .on_disabled_hover_text(why.clone().unwrap_or_default());
        if r.changed() {
            self.packet.armed = on;
        }
        if let Some(w) = why {
            ui.label(RichText::new(format!("Cannot arm: {w}")).small().color(theme::WARN));
        }
    }

    /// Every frame: keeps the station's arm state in step and drops it when its thread ended.
    pub(crate) fn packet_frame(&mut self, ctx: &egui::Context) {
        if let Some(r) = &self.packet.run {
            let s = r.status();
            if !s.running {
                let e = s.error.unwrap_or_else(|| "stopped".into());
                self.packet_stop();
                self.error(format!("Packet BBS: {e}"));
            } else {
                let arm = self.packet.armed && self.packet_why_not().is_none();
                r.set_armed(arm);
                if self.packet.armed && !arm {
                    self.packet.armed = false;
                }
            }
        }
        if !self.packet.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "packet_bbs", "📟  Packet BBS", &mut open, [820.0, 700.0], |app, ui| app.packet_body(ui));
        if !open {
            self.packet.open = false;
        }
    }

    /// The bar across the top while the gateway is armed: red while keyed. Stop drops PTT and every session.
    pub(crate) fn packet_bar(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.packet.run else { return };
        let s = r.status();
        if !s.armed && !s.keyed {
            return;
        }
        let text = if s.keyed {
            "ON AIR: packet BBS gateway".to_string()
        } else {
            format!("Packet BBS armed: answering callers on {}  ({} connected)", fmt_hz(self.prefs.packet.dial_hz), s.sessions.len())
        };
        let mut stop = false;
        egui::Panel::top("packet_armed")
            .exact_size(34.0)
            .frame(egui::Frame::new().fill(if s.keyed { *theme::BAD } else { Color32::from_rgb(120, 80, 20) }).inner_margin(egui::Margin::symmetric(12, 0)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new(text).strong().color(Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        stop = ui
                            .add(egui::Button::new(RichText::new("■  Stop").strong().color(theme::BAD)).fill(Color32::WHITE))
                            .on_hover_text("Release PTT now, end every session and disarm")
                            .clicked();
                        if ui.small_button("Open").clicked() {
                            self.packet.open = true;
                            self.go_to("packet_bbs");
                        }
                    });
                });
            });
        if stop {
            self.packet_halt();
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }

    fn packet_body(&mut self, ui: &mut egui::Ui) {
        let status = self.packet.run.as_ref().map(|r| r.status());
        let running = status.is_some();
        theme::page(ui, "Packet BBS", "Let packet radio callers reach a BBS through your rig.", "Packet callers connect over the air (AX.25, 1200 or 9600 baud) to your callsign-SSID and are passed to a telnet BBS on this computer or your network. Other packet software can use RustSDR as a KISS TNC. Transmits only through your own rig, only while armed.");
        ui.horizontal(|ui| {
            if running {
                if ui.button("Stop the station").on_hover_text("Stop listening; releases PTT and ends every session").clicked() {
                    self.packet_stop();
                }
                // Only something to stop while armed, on air or with callers connected.
                let live = status.as_ref().is_some_and(|s| s.armed || s.keyed || !s.sessions.is_empty());
                if ui
                    .add_enabled(live, egui::Button::new(RichText::new("■  Stop transmitting").strong().color(Color32::WHITE)).fill(theme::BAD))
                    .on_hover_text("Release PTT now, end every session and disarm; keep listening")
                    .on_disabled_hover_text("Nothing to stop: the station is not armed, not on air and has no callers. It is only listening; Stop the station ends that.")
                    .clicked()
                {
                    self.packet_halt();
                }
            } else if ui.add(super::sweep::primary("▶  Start the station", false)).on_hover_text("Listen on the packet channel (and serve KISS). Answering callers needs the arm switch too.").clicked()
                && let Err(e) = self.packet_start()
            {
                self.error(format!("Packet BBS: {e}"));
            }
        });
        self.packet_arm_switch(ui);
        if let Some(s) = &status {
            packet_status(ui, s, self.prefs.packet.dial_hz);
        }
        let callers = status.as_ref().map_or(0, |s| s.sessions.len());
        let callers = if callers > 0 { format!("Callers ({callers})") } else { "Callers".to_string() };
        theme::tabs(
            ui,
            &mut self.packet.tab,
            &[
                (0, callers.as_str(), "Who is connected to the BBS through your rig"),
                (1, "Traffic", "What the station sent and heard"),
                (2, "Station settings", "Channel, receive, transmit, the BBS and limits"),
            ],
        );
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            match (self.packet.tab, &status) {
                (2, _) => {}
                (0, Some(s)) => return packet_sessions(ui, s),
                (_, Some(s)) => return packet_traffic(ui, s),
                (_, None) => {
                    ui.label(RichText::new("The station is off. Press Start the station to listen on the packet channel; set it up under Station settings first.").color(theme::TEXT_DIM));
                    return;
                }
            }
            if theme::fold(ui, "Channel", "") {
            let p = &mut self.prefs.packet;
            ui.horizontal(|ui| {
                ui.label("Frequency");
                let mut mhz = p.dial_hz / 1e6;
                if ui.add_enabled(!running, egui::DragValue::new(&mut mhz).range(0.0..=1300.0).speed(0.0125).max_decimals(4).suffix(" MHz")).on_hover_text("The packet channel: your band plan's packet segment (2 m: not 144.800, which is APRS)").changed() {
                    p.dial_hz = (mhz * 1e6).round();
                }
                if let Some(c) = self.rig.selected.and_then(|id| self.rig.channels.iter().find(|c| c.id == id)) {
                    let f = self.rig.center_hz + c.offset_hz;
                    if ui.add_enabled(!running, egui::Button::new(format!("Use the selected receiver ({})", fmt_hz(f)))).clicked() {
                        p.dial_hz = f;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Speed");
                ui.add_enabled_ui(!running, |ui| {
                    ui.radio_value(&mut self.prefs.packet.baud, 1200, "1200 baud (AFSK)");
                    ui.radio_value(&mut self.prefs.packet.baud, 9600, "9600 baud (G3RUH)").on_hover_text("Needs the rig's 9600 data port (not the microphone or speaker) and a sound card at 48 kHz");
                });
            });
            let width = if self.prefs.packet.baud == 9600 { "9600 baud packet uses FM: the whole 25 kHz channel, on 2 m and up," } else { "1200 baud packet uses FM: the whole 12.5 kHz channel" };
            ui.label(RichText::new("Must lie in an amateur band your licence allows.").small().color(theme::TEXT_DIM)).on_hover_text(format!("{width} must lie in an amateur band your licence allows (Settings › Transmit)."));
            ui.horizontal(|ui| {
                ui.label("Gateway");
                ui.label(RichText::new(format!("{}-", self.prefs.tx.call.trim().to_uppercase())).monospace());
                ui.add_enabled(!running, egui::DragValue::new(&mut self.prefs.packet.ssid).range(0..=15)).on_hover_text("SSID: callers connect to your callsign with this suffix");
            });
            }

            if theme::fold(ui, "Receive", "") {
            let p = &mut self.prefs.packet;
            ui.add_enabled_ui(!running, |ui| {
                ui.radio_value(&mut p.sdr_input, true, "The selected SDR receiver").on_hover_text("Put a receiver on the packet channel in NFM (25 kHz wide for 9600 baud) and select it before starting");
                ui.radio_value(&mut p.sdr_input, false, "The rig's sound card");
                if !p.sdr_input {
                    egui::ComboBox::from_id_salt("packet_in")
                        .selected_text(p.audio_in.clone().unwrap_or("System default".into()))
                        .width(300.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut p.audio_in, None, "System default");
                            for name in sdr_audio::inputs() {
                                ui.selectable_value(&mut p.audio_in, Some(name.clone()), name);
                            }
                        });
                }
            });
            }

            if theme::fold(ui, "Transmit", "") {
            let t = &self.prefs.tx;
            let rig = match t.link() {
                Link::Vox => "VOX (no CAT): set the rig's dial and FM by hand".to_string(),
                Link::Command(_) => "a PTT command (no CAT): set the rig's dial and FM by hand".to_string(),
                Link::Cat(_) if !t.sets_dial() => format!("rigctld at {} keys PTT (no CAT): set the rig's dial and FM by hand", t.rigctld),
                Link::Cat(a) => format!("rigctld at {a}: sets the dial and FM and keys PTT"),
            };
            ui.horizontal(|ui| {
                ui.label(format!("Your rig: {rig}; sound to the radio and level as in Settings › Transmit."));
                if ui.link("Transmit settings…").clicked() {
                    self.show_settings = true;
                    self.settings_tab = SettingsTab::Transmit;
                }
            });
            let dial = self.prefs.packet.dial_hz;
            if !self.prefs.tx.sets_dial() && dial > 0.0 {
                let mut on = self.packet.vox_dial == Some(dial);
                if ui.checkbox(&mut on, format!("My rig is on {} FM", fmt_hz(dial))).on_hover_text("No CAT: RustSDR cannot see or set your rig. Asked again when the frequency changes.").changed() {
                    self.packet.vox_dial = on.then_some(dial);
                }
            }
            ui.add_enabled(!running, egui::Checkbox::new(&mut self.prefs.packet.dry_run, "Dry run: write the audio to a WAV file instead of keying"))
                .on_hover_text("packet-bbs-dry-run.wav in the settings folder; every check and limit still applies");
            }

            let p = &mut self.prefs.packet;
            theme::more(ui, "station settings: BBS, limits, beacon and KISS", |ui| {
            ui.add_enabled_ui(!running, |ui| {
                egui::Grid::new("packet_settings").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label("BBS (telnet)");
                    ui.add(egui::TextEdit::singleline(&mut p.bbs).hint_text("127.0.0.1:2323").desired_width(200.0)).on_hover_text("host:port of the BBS's telnet listener (OxideBBS: [telnet] bind, 127.0.0.1:2323 by default)");
                    ui.end_row();
                    ui.label("Plain text");
                    ui.checkbox(&mut p.plain, "Strip ANSI colours, CP437 as ASCII").on_hover_text("Radio is slow: colour codes and box drawing cost airtime and most packet terminals cannot show them");
                    ui.end_row();
                    ui.label("Callers at once");
                    ui.add(egui::DragValue::new(&mut p.max_sessions).range(1..=8));
                    ui.end_row();
                    ui.label("Idle timeout");
                    ui.add(egui::DragValue::new(&mut p.idle_min).range(1.0..=120.0).suffix(" min"));
                    ui.end_row();
                    ui.label("Duty cycle");
                    ui.add(egui::DragValue::new(&mut p.duty_pct).range(1.0..=100.0).suffix(" % of 10 min")).on_hover_text("The transmitter is never keyed longer than this share of any 10 minutes, nor longer than 10 s at a time");
                    ui.end_row();
                    ui.label("Only these may connect");
                    ui.add(egui::TextEdit::singleline(&mut p.allow).hint_text("empty: anyone").desired_width(200.0)).on_hover_text("Callsigns without SSID, separated by commas");
                    ui.end_row();
                    ui.label("Never these");
                    ui.add(egui::TextEdit::singleline(&mut p.deny).desired_width(200.0));
                    ui.end_row();
                    ui.label("Modulo 128");
                    ui.checkbox(&mut p.mod128, "Accept AX.25 2.2 extended links (SABME, XID)").on_hover_text("Callers may use sequence numbers up to 127: more frames per acknowledgement, which helps at 9600 baud. Callers that ask for it without this get the usual modulo 8 link.");
                    ui.end_row();
                    ui.label("Digipeater");
                    ui.checkbox(&mut p.digipeat, "Repeat frames sent via this callsign-SSID").on_hover_text("Off by default. Only while armed, with the same limits as every other transmission. Only frames whose next hop is your gateway's callsign-SSID.");
                    ui.end_row();
                    ui.label("ID beacon");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut p.beacon_min).range(0.0..=240.0).speed(1.0).suffix(" min")).on_hover_text("0: off. Only while armed; never more often than every 10 minutes.");
                        ui.add_enabled(p.beacon_min > 0.0, egui::TextEdit::singleline(&mut p.beacon_text).desired_width(200.0)).on_hover_text("Sent after your callsign-SSID as a UI frame to ID");
                    });
                    if p.beacon_min > 0.0 && p.beacon_min < 10.0 {
                        p.beacon_min = 10.0;
                    }
                    ui.end_row();
                    ui.label("KISS TNC");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut p.kiss, "");
                        ui.add_enabled(p.kiss, egui::TextEdit::singleline(&mut p.kiss_addr).desired_width(150.0)).on_hover_text("Other packet programs connect here (KISS over TCP). This computer only (127.0.0.1); their frames go out only while armed and only from your callsign.");
                    });
                    ui.end_row();
                });
            });
            if running {
                ui.label(RichText::new("Stop the station to change these.").small().color(theme::TEXT_DIM));
            }
            });
        });
    }
}

fn packet_status(ui: &mut egui::Ui, s: &sdr_packet::Status, dial_hz: f64) {
    ui.horizontal_wrapped(|ui| {
        let lamp = |ui: &mut egui::Ui, on: bool, text: &str, colour: Color32| ui.label(RichText::new(text).strong().color(if on { colour } else { *theme::TEXT_DIM }));
        lamp(ui, s.keyed, "ON AIR", *theme::BAD);
        lamp(ui, s.armed, "ARMED", *theme::WARN);
        lamp(ui, s.dcd, "Channel busy", *theme::GOOD).on_hover_text("Carrier detect: someone sends packet now; RustSDR waits");
        ui.label(format!("{} · {} waiting · keyed {:.0} s of the last 10 min", fmt_hz(dial_hz), s.waiting, s.keyed_s));
        if s.input_rate > 0.0 {
            ui.label(RichText::new(format!("audio in {:.0} Hz", s.input_rate)).small().color(theme::TEXT_DIM));
        } else {
            ui.label(RichText::new("no audio coming in").small().color(theme::WARN));
        }
        if let Some(k) = &s.kiss {
            ui.label(RichText::new(format!("KISS {k} ({} connected)", s.kiss_clients)).small());
        }
        if s.locked_out {
            ui.label(RichText::new("Locked out after rig failures: stop and start the station").color(theme::BAD));
        }
    });
}

fn packet_sessions(ui: &mut egui::Ui, s: &sdr_packet::Status) {
    if s.sessions.is_empty() {
        let why = if s.armed { "Nobody connected yet: callers appear here when they connect to your callsign." } else { "Nobody connected. Tick the gateway switch above to answer callers." };
        ui.label(RichText::new(why).color(theme::TEXT_DIM));
    }
    egui::Grid::new("packet_sessions").num_columns(5).striped(true).show(ui, |ui| {
        if !s.sessions.is_empty() {
            for h in ["Caller", "BBS", "To BBS", "From BBS", "Idle"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
        }
        for x in &s.sessions {
            ui.label(RichText::new(&x.call).monospace());
            ui.label(if x.bbs { "connected" } else { "closing" });
            ui.label(format!("{} B", x.up));
            ui.label(format!("{} B", x.down));
            ui.label(format!("{:.0} s", x.idle_s));
            ui.end_row();
        }
    });
}

fn packet_traffic(ui: &mut egui::Ui, s: &sdr_packet::Status) {
    if theme::fold(ui, "Transmissions", "The last 20, newest first") {
    if s.log.is_empty() {
        ui.label(RichText::new("Nothing sent yet").small().color(theme::TEXT_DIM));
    }
    for r in s.log.iter().rev().take(20) {
        let t = chrono::DateTime::from_timestamp(r.utc as i64, 0).map_or(String::new(), |d| d.format("%H:%M:%S UTC").to_string());
        let (res, colour) = match &r.result {
            Ok(band) => (band.clone(), theme::TEXT),
            Err(e) => (e.clone(), theme::WARN),
        };
        ui.label(RichText::new(format!("{t}  {}  {:.1} s  {} B  to {}  {res}", fmt_hz(r.dial_hz), r.secs, r.bytes, r.to.join(", "))).monospace().small().color(colour));
    }
    }
    if theme::fold(ui, "Heard on the channel", "Every packet frame heard, newest at the bottom") {
    if s.monitor.is_empty() {
        ui.label(RichText::new("Nothing heard yet").small().color(theme::TEXT_DIM));
    }
    egui::ScrollArea::vertical().id_salt("packet_monitor").max_height(260.0).stick_to_bottom(true).show(ui, |ui| {
        for l in &s.monitor {
            ui.label(RichText::new(l).monospace().small());
        }
    });
    }
}
