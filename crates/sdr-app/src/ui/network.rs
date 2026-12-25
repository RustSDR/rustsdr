//! Remote control and audio for other programs: a gqrx-compatible rigctl server (gpredict,
//! Hamlib clients, loggers) and UDP audio (decoders such as multimon-ng, fldigi, WSJT-X helpers);
//! Home Assistant over MQTT has its section here too (`ui::mqtt`).
//! Desktop only. Both follow the radio tab in front.

use super::record::Kind;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::{Command, Event};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct NetPrefs {
    pub rigctl: bool,
    pub rigctl_port: u16,
    pub udp: bool,
    pub udp_target: String,
    /// Upload what the FT8/JS8 decoders hear to PSK Reporter, and WSPR decodes to WSPRnet (`ui::spots`).
    pub pskreporter: bool,
    pub wsprnet: bool,
    /// JS8 spots to JS8Call's JS8NET, and `@APRSIS GRID` reports to APRS-IS (`ui::spots`).
    pub js8net: bool,
    pub aprsis: bool,
}

impl Default for NetPrefs {
    fn default() -> Self {
        Self {
            rigctl: false,
            rigctl_port: 7356,
            udp: false,
            udp_target: "127.0.0.1:7355".into(),
            pskreporter: false,
            wsprnet: false,
            js8net: false,
            aprsis: false,
        }
    }
}

pub(crate) struct Rigctl {
    rig: Arc<Mutex<sdr_rigctl::Rig>>,
    _server: sdr_rigctl::net::Server,
    commands: Receiver<Command>,
    /// Which tab the rig state describes.
    tab: usize,
}

/// One UDP target for the whole app; every tab's sound sink sends through it.
pub(crate) static UDP: Mutex<Option<sdr_audio::UdpAudio>> = Mutex::new(None);
impl App {
    /// Tests: serve rigctl on this port (as the Settings switch does).
    pub fn serve_rigctl(&mut self, port: u16) {
        (self.prefs.net.rigctl, self.prefs.net.rigctl_port) = (true, port);
        self.apply_network();
    }

    /// Starts or stops the servers to match the preferences. Errors are shown and the switch turned off.
    pub(crate) fn apply_network(&mut self) {
        self.apply_js8_api();
        let want = self.prefs.net.clone();
        match (&self.rigctl, want.rigctl) {
            (None, true) => {
                let rig = Arc::new(Mutex::new(sdr_rigctl::Rig::new()));
                let (tx, rx) = channel();
                let ctx = self.ctx.clone();
                match sdr_rigctl::net::spawn(
                    ("127.0.0.1", want.rigctl_port),
                    rig.clone(),
                    move |c| {
                        _ = tx.send(c);
                        ctx.request_repaint();
                    },
                ) {
                    Ok(server) => {
                        self.rigctl = Some(Rigctl {
                            rig,
                            _server: server,
                            commands: rx,
                            tab: usize::MAX,
                        });
                    }
                    Err(e) => {
                        self.prefs.net.rigctl = false;
                        self.error(format!("Remote control port {}: {e}", want.rigctl_port));
                    }
                }
            }
            (Some(_), false) => self.rigctl = None,
            _ => {}
        }
        let mut udp = UDP.lock().unwrap();
        if want.udp && udp.is_none() {
            match sdr_audio::UdpAudio::new(want.udp_target.trim()) {
                Ok(u) => *udp = Some(u),
                Err(e) => {
                    drop(udp);
                    self.prefs.net.udp = false;
                    self.error(format!("UDP audio to {}: {e}", want.udp_target));
                }
            }
        } else if !want.udp {
            *udp = None;
        }
    }

    /// Per frame: run commands from remote clients on the radio in front.
    pub(crate) fn poll_rigctl(&mut self) {
        let Some(r) = &mut self.rigctl else { return };
        if r.tab != self.active {
            // New tab in front: describe it from scratch.
            let mut rig = sdr_rigctl::Rig::new();
            let s = &self.rig;
            rig.update(&Event::DeviceCaps {
                sample_rates: s.sample_rates.clone(),
                settings: s.dev_settings.clone(),
                frequency_ranges: s.frequency_ranges.clone(),
            });
            rig.update(&Event::FrequencyChanged { hz: s.center_hz });
            rig.update(&Event::SampleRateChanged { hz: s.rate });
            rig.update(&Event::Running(s.running));
            let (sound, iq) = s.rec.kinds();
            rig.set_recording(sound, iq);
            for c in &s.channels {
                rig.update(&Event::ChannelAdded {
                    id: c.id,
                    plugin: "radio".into(),
                    offset_hz: c.offset_hz,
                    settings: serde_json::to_value(&c.settings).unwrap_or_default(),
                });
            }
            *r.rig.lock().unwrap() = rig;
            r.tab = self.active;
        }
        r.rig.lock().unwrap().select(self.rig.selected);
        let cmds: Vec<Command> = r.commands.try_iter().collect();
        let asked = r.rig.lock().unwrap().recording();
        for c in cmds {
            self.rig.engine.send(c);
        }
        // The rig's flags mirror the recorder each frame, so a difference is a client's request
        // (gpredict's AOS/LOS, gqrx's RECORD and IQRECORD); one recording runs at a time, I/Q first.
        let have = self.rig.rec.kinds();
        if asked != have {
            let want = if asked.1 { Some(Kind::Iq) } else if asked.0 { Some(Kind::Sound) } else { None };
            let running = if have.1 { Some(Kind::Iq) } else if have.0 { Some(Kind::Sound) } else { None };
            if want != running {
                self.stop_recording(None);
                if let Some(k) = want {
                    self.start_recording(k);
                }
            }
        }
        let (sound, iq) = self.rig.rec.kinds();
        if let Some(r) = &self.rigctl {
            r.rig.lock().unwrap().set_recording(sound, iq);
        }
    }

    /// Feeds an event of the radio in front to the rigctl state.
    pub(crate) fn rigctl_event(&mut self, ev: &Event) {
        if !self.in_background
            && let Some(r) = &self.rigctl
        {
            r.rig.lock().unwrap().update(ev);
        }
    }

    pub(crate) fn network_settings(&mut self, ui: &mut egui::Ui) {
        // Home Assistant first: the most asked-for link; the programs' links after it.
        self.mqtt_settings(ui);
        theme::section_help(ui, "Remote control (rigctl)", "Lets other programs tune this radio over the network, the same way they control gqrx: gpredict for satellite Doppler, Hamlib clients, loggers.");
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(&mut self.prefs.net.rigctl, "Allow remote control on port")
                .on_hover_text("Runs a gqrx-compatible rigctl server so programs such as gpredict can read and set the frequency and mode of the tab in front, and start or stop a recording as in gqrx (AOS/LOS and RECORD for sound, IQRECORD for the raw radio). Only programs on this computer can connect.")
                .changed();
            ui.add_enabled(
                !self.prefs.net.rigctl,
                egui::DragValue::new(&mut self.prefs.net.rigctl_port).range(1024..=65535),
            )
            .on_hover_text("TCP port for rigctl. gqrx uses 7356; set the same number in the other program.")
            .on_disabled_hover_text("Turn remote control off to change the port");
        });
        let status = match &self.rigctl {
            Some(_) => (
                format!(
                    "Listening on 127.0.0.1:{} (this computer only)",
                    self.prefs.net.rigctl_port
                ),
                theme::GOOD,
            ),
            None => ("Off".into(), theme::TEXT_DIM),
        };
        ui.label(RichText::new(status.0).small().color(status.1));

        theme::section_help(ui, "Audio over the network (UDP)", "Sends what you hear as 16-bit mono 48 kHz UDP packets, like gqrx, for decoder programs such as multimon-ng or fldigi.");
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(&mut self.prefs.net.udp, "Send audio to")
                .on_hover_text("Streams the sound you hear to another program as UDP packets, while it keeps playing here")
                .changed();
            ui.add_enabled(
                !self.prefs.net.udp,
                egui::TextEdit::singleline(&mut self.prefs.net.udp_target)
                    .hint_text("127.0.0.1:7355")
                    .desired_width(160.0),
            )
            .on_hover_text("Address and port the audio goes to, e.g. 127.0.0.1:7355 (gqrx's default) for a decoder on this computer")
            .on_disabled_hover_text("Turn sending off to change the address");
        });
        if UDP.lock().unwrap().is_some() {
            ui.label(
                RichText::new(format!("Sending to {}", self.prefs.net.udp_target))
                    .small()
                    .color(theme::GOOD),
            );
        }

        if changed {
            self.apply_network();
        }
        theme::more(ui, "network settings", |ui| self.more_network_settings(ui));
    }

    /// The rarer links: the JS8Call API and log, spotting networks, position, DX cluster, iGate.
    fn more_network_settings(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        theme::section(ui, "JS8Call API");
        changed |= ui
            .checkbox(&mut self.prefs.js8.api, format!("Serve the JS8Call API on port {}", super::js8call::PORT))
            .on_hover_text("For programs written for JS8Call: JSON messages over TCP on 127.0.0.1:2242 and by UDP to 127.0.0.1:2242, this computer only. They get what the JS8 decoder hears (RX.ACTIVITY, RX.DIRECTED, RX.SPOT) and can ask for your callsign, grid, frequency, band and call activity. A TX.SEND_MESSAGE only puts the text in the transmit box: nothing goes out until you press Send.")
            .changed();
        if self.js8api.is_some() {
            ui.label(RichText::new(format!("Listening on 127.0.0.1:{} (this computer only)", super::js8call::PORT)).small().color(theme::GOOD));
        }
        self.js8_log_settings(ui);

        if changed {
            self.apply_network();
        }
        theme::section_help(ui, "Share this radio (rtl_tcp)", "Radio tab › Share this radio lends it to programs on your network. To use a radio another computer shares, add a source and open More ways to connect.");
        ui.label(RichText::new("On the Radio tab: Share this radio.").color(theme::TEXT_DIM));
        self.spots_settings(ui);
        self.position_settings(ui);
        self.dx_settings(ui);
        self.igate_settings(ui);
    }
}
