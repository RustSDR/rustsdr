//! Remote control and audio for other programs: a gqrx-compatible rigctl server (gpredict,
//! Hamlib clients, loggers) and UDP or TCP audio (decoders such as multimon-ng, fldigi, WSJT-X helpers);
//! Settings › Network shows them in tabs with Home Assistant over MQTT (`ui::mqtt`) and the amateur
//! radio networks.
//! Desktop only. Both follow the radio tab in front.

use super::record::Kind;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_ch_adsb::feed::Feed;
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
    /// Network audio (UDP and TCP) as interleaved L,R instead of mono.
    pub audio_stereo: bool,
    /// Audio over TCP: a port each client gets the same 16-bit PCM on, this computer only unless `tcp_audio_lan`.
    pub tcp_audio: bool,
    pub tcp_audio_port: u16,
    pub tcp_audio_lan: bool,
    /// Upload what the FT8/JS8 decoders hear to PSK Reporter, and WSPR decodes to WSPRnet (`ui::spots`).
    pub pskreporter: bool,
    pub wsprnet: bool,
    /// JS8 spots to JS8Call's JS8NET, and `@APRSIS GRID` reports to APRS-IS (`ui::spots`).
    pub js8net: bool,
    pub aprsis: bool,
    /// Relay the APRS messages JS8 stations send to `@APRSIS CMD`, and offer APRS-IS messages for
    /// JS8 stations heard as replies to send (`ui::spots`).
    pub aprsis_cmd: bool,
    pub aprsis_inbound: bool,
    /// Mondrian stations heard to the public map hamdv.rfcake.com (`ui::hamdv`).
    pub hamdv: bool,
    /// The aircraft decoder's frames as dump1090 serves them: Beast binary and BaseStation (SBS) text.
    pub beast: bool,
    pub beast_port: u16,
    pub sbs: bool,
    pub sbs_port: u16,
    /// Let other computers connect to those two ports (else this computer only).
    pub adsb_lan: bool,
    /// GDL90 traffic over UDP for flight apps (ForeFlight, Garmin Pilot, SkyDemon), and where it goes.
    pub gdl90: bool,
    pub gdl90_target: String,
}

impl Default for NetPrefs {
    fn default() -> Self {
        Self {
            rigctl: false,
            rigctl_port: 7356,
            udp: false,
            udp_target: "127.0.0.1:7355".into(),
            audio_stereo: false,
            tcp_audio: false,
            tcp_audio_port: 7355,
            tcp_audio_lan: false,
            pskreporter: false,
            wsprnet: false,
            js8net: false,
            aprsis: false,
            aprsis_cmd: false,
            aprsis_inbound: false,
            hamdv: false,
            beast: false,
            beast_port: 30005,
            sbs: false,
            sbs_port: 30003,
            adsb_lan: false,
            gdl90: false,
            gdl90_target: "255.255.255.255:4000".into(),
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

/// Settings › Network's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NetTab {
    #[default]
    Home,
    Programs,
    Ham,
}

/// One UDP target for the whole app; every tab's sound sink sends through it.
pub(crate) static UDP: Mutex<Option<sdr_audio::UdpAudio>> = Mutex::new(None);
/// The TCP audio port (and whether it sends stereo), likewise for the whole app.
pub(crate) static TCP_AUDIO: Mutex<Option<(sdr_ch_adsb::feed::Broadcast, bool)>> = Mutex::new(None);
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
        let host = if want.adsb_lan { std::net::Ipv4Addr::UNSPECIFIED } else { std::net::Ipv4Addr::LOCALHOST };
        let at = |on: bool, port: u16| on.then(|| std::net::SocketAddr::from((host, port)));
        if let Err(e) = Feed::serve(&mut self.adsb_feed.beast, at(want.beast, want.beast_port)) {
            self.prefs.net.beast = false;
            self.error(format!("Beast output port {}: {e}", want.beast_port));
        }
        if let Err(e) = Feed::serve(&mut self.adsb_feed.sbs, at(want.sbs, want.sbs_port)) {
            self.prefs.net.sbs = false;
            self.error(format!("SBS output port {}: {e}", want.sbs_port));
        }
        let gdl90 = match want.gdl90.then(|| want.gdl90_target.trim().parse::<std::net::SocketAddr>()).transpose() {
            Ok(at) => Feed::serve_gdl90(&mut self.adsb_feed.gdl90, at, None).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = gdl90 {
            self.prefs.net.gdl90 = false;
            self.error(format!("GDL90 output to {}: {e}", want.gdl90_target));
        }
        let mut udp = UDP.lock().unwrap();
        if want.udp && udp.is_none() {
            match sdr_audio::UdpAudio::new(want.udp_target.trim()) {
                Ok(mut u) => {
                    u.stereo = want.audio_stereo;
                    *udp = Some(u);
                }
                Err(e) => {
                    drop(udp);
                    self.prefs.net.udp = false;
                    self.error(format!("UDP audio to {}: {e}", want.udp_target));
                }
            }
        } else if !want.udp {
            *udp = None;
        } else if let Some(u) = udp.as_mut() {
            u.stereo = want.audio_stereo;
        }
        let at = want.tcp_audio.then(|| std::net::SocketAddr::from((if want.tcp_audio_lan { std::net::Ipv4Addr::UNSPECIFIED } else { std::net::Ipv4Addr::LOCALHOST }, want.tcp_audio_port)));
        let mut tcp = TCP_AUDIO.lock().unwrap();
        let mut server = tcp.take().map(|(b, _)| b);
        match Feed::serve(&mut server, at) {
            Ok(()) => *tcp = server.map(|b| (b, want.audio_stereo)),
            Err(e) => {
                drop(tcp);
                self.prefs.net.tcp_audio = false;
                self.error(format!("TCP audio port {}: {e}", want.tcp_audio_port));
            }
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

    /// One link per tab: Home Assistant first (the most asked-for), then programs on this computer,
    /// then the amateur radio networks.
    pub(crate) fn network_settings(&mut self, ui: &mut egui::Ui) {
        theme::tabs(
            ui,
            &mut self.win.net_tab,
            &[
                (NetTab::Home, "🏠 Home Assistant", "Decoded devices to an MQTT broker, and your estimated position"),
                (NetTab::Programs, "🔌 Other programs", "Remote control (rigctl), audio over UDP, the JS8Call API and logging programs"),
                (NetTab::Ham, "📶 Ham networks", "Report what you hear, the DX cluster and the APRS-IS iGate"),
            ],
        );
        match self.win.net_tab {
            NetTab::Home => {
                self.mqtt_settings(ui);
                #[cfg(not(target_arch = "wasm32"))]
                self.decodewatch_settings(ui);
                self.position_settings(ui);
            }
            NetTab::Programs => self.program_links(ui),
            NetTab::Ham => {
                self.call_lookup_settings(ui);
                self.spots_settings(ui);
                self.sondehub_settings(ui);
                self.dx_settings(ui);
                self.igate_settings(ui);
            }
        }
    }

    /// Which callbook a right-click on a callsign opens.
    fn call_lookup_settings(&mut self, ui: &mut egui::Ui) {
        use super::calllookup::{CallLookup, SITES};
        if !theme::fold(ui, "Callsign lookup", "Right-click a callsign in the FT8, JS8, WSPR, APRS, CW, PSK and RTTY decodes or the JS8 call activity to open its callbook page in your browser. Nothing is sent until you click.") {
            return;
        }
        let t = &mut self.prefs.call_lookup;
        let name = SITES.iter().find(|s| s.1 == t.0).map_or(if t.0.is_empty() { "Off" } else { "Your own" }, |s| s.0);
        ui.horizontal(|ui| {
            egui::ComboBox::from_label("Callbook").selected_text(name).show_ui(ui, |ui| {
                for (n, u) in SITES {
                    ui.selectable_value(t, CallLookup(u.into()), n);
                }
                ui.selectable_value(t, CallLookup(String::new()), "Off");
            });
            ui.add(egui::TextEdit::singleline(&mut t.0).hint_text("https://…/{call}").desired_width(260.0))
                .on_hover_text("Or your own: the page address with {call} where the callsign goes");
        });
    }

    /// rigctl, UDP audio, the JS8Call API and log, and where the radio itself is shared.
    fn program_links(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        if theme::fold(ui, "Remote control (rigctl)", "Lets other programs tune this radio over the network, the same way they control gqrx: gpredict for satellite Doppler, Hamlib clients, loggers.") {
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
        }

        if theme::fold(ui, "Audio over the network (UDP, TCP)", "Sends what you hear as 16-bit 48 kHz audio, mono or stereo, in UDP packets like gqrx or to TCP clients like SDR++, for decoder programs such as multimon-ng or fldigi.") {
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
        let net = &mut self.prefs.net;
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(&mut net.tcp_audio, "Serve audio on TCP port")
                .on_hover_text("Every program that connects to this port gets the sound you hear as a stream of raw 16-bit little-endian samples at 48 kHz, as SDR++'s network sink sends it. A program that falls behind loses audio, never holds up the radio.")
                .changed();
            ui.add_enabled(!net.tcp_audio, egui::DragValue::new(&mut net.tcp_audio_port).range(1024..=65535))
                .on_hover_text("TCP port the audio is served on")
                .on_disabled_hover_text("Turn it off to change the port");
        });
        changed |= ui
            .add_enabled(!net.tcp_audio, egui::Checkbox::new(&mut net.tcp_audio_lan, "Let other computers connect"))
            .on_hover_text("Off: only programs on this computer can connect to the TCP audio. On: any computer that can reach this one.")
            .on_disabled_hover_text("Turn TCP audio off to change this")
            .changed();
        changed |= ui
            .checkbox(&mut net.audio_stereo, "Stereo")
            .on_hover_text("Sends left and right interleaved (L, R, L, R…), as gqrx and SDR++ do in stereo, over UDP and TCP; set the receiving program to two channels. Off: one mono channel, (L+R)/2.")
            .changed();
        if let Some((b, _)) = TCP_AUDIO.lock().unwrap().as_ref() {
            ui.label(RichText::new(format!("Listening on {}: {} connected", b.addr(), b.clients())).small().color(theme::GOOD));
        }
        }

        if theme::fold(ui, "Aircraft feed (Beast, SBS)", "Serves what the aircraft decoder receives the way dump1090 does, for feeders and plotting programs: Virtual Radar Server, tar1090, PlanePlotter, FlightAware and ADS-B Exchange feeders.") {
            let net = &mut self.prefs.net;
            for (on, port, label, tip) in [
                (&mut net.beast, &mut net.beast_port, "Beast on port", "Every Mode S frame the aircraft decoder receives, in the Beast binary format, like dump1090's port 30005: for feeders and tar1090/readsb."),
                (&mut net.sbs, &mut net.sbs_port, "BaseStation (SBS) on port", "Text lines in the BaseStation format, like dump1090's port 30003: for Virtual Radar Server, PlanePlotter and similar programs."),
            ] {
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(on, label).on_hover_text(tip).changed();
                    ui.add_enabled(!*on, egui::DragValue::new(port).range(1024..=65535))
                        .on_hover_text("TCP port; dump1090 uses 30005 for Beast and 30003 for SBS")
                        .on_disabled_hover_text("Turn it off to change the port");
                });
            }
            changed |= ui
                .checkbox(&mut net.adsb_lan, "Let other computers connect")
                .on_hover_text("Off: only programs on this computer can connect. On: any computer that can reach this one, for a feeder or plotter elsewhere on your network.")
                .changed();
            let running: Vec<String> = [&self.adsb_feed.beast, &self.adsb_feed.sbs].into_iter().flatten().map(|b| b.addr().to_string()).collect();
            let status = match running.is_empty() {
                true => ("Off".into(), theme::TEXT_DIM),
                false => (format!("Listening on {}. Start the aircraft decoder for data.", running.join(" and ")), theme::GOOD),
            };
            ui.label(RichText::new(status.0).small().color(status.1));
        }

        if theme::fold(ui, "Flight apps (GDL90)", "Sends the aircraft the decoder tracks as GDL90 traffic over UDP, the format ForeFlight, Garmin Pilot and SkyDemon read on port 4000, so an electronic flight bag on your tablet shows the traffic you receive.") {
            let net = &mut self.prefs.net;
            ui.horizontal(|ui| {
                changed |= ui
                    .checkbox(&mut net.gdl90, "Send GDL90 traffic to")
                    .on_hover_text("Broadcasts a GDL90 heartbeat once a second and one traffic report per aircraft over UDP, for flight apps on your network. They listen on UDP port 4000.")
                    .changed();
                ui.add_enabled(
                    !net.gdl90,
                    egui::TextEdit::singleline(&mut net.gdl90_target).hint_text("255.255.255.255:4000").desired_width(170.0),
                )
                .on_hover_text("Address and UDP port the GDL90 goes to. The default 255.255.255.255:4000 reaches every device on your network; or give one tablet's address, e.g. 192.168.1.50:4000.")
                .on_disabled_hover_text("Turn it off to change the address");
            });
            let status = match self.adsb_feed.gdl90.is_some() {
                true => (format!("Sending to {}. Start the aircraft decoder for traffic.", self.prefs.net.gdl90_target), theme::GOOD),
                false => ("Off".into(), theme::TEXT_DIM),
            };
            ui.label(RichText::new(status.0).small().color(status.1));
        }

        theme::more(ui, "links for JS8 programs", |ui| {
        if theme::fold(ui, "JS8Call API", "") {
        changed |= ui
            .checkbox(&mut self.prefs.js8.api, format!("Serve the JS8Call API on port {}", super::js8call::PORT))
            .on_hover_text("For programs written for JS8Call: JSON messages over TCP on 127.0.0.1:2242 and by UDP to 127.0.0.1:2242, this computer only. They get what the JS8 decoder hears (RX.ACTIVITY, RX.DIRECTED, RX.SPOT) and can ask for your callsign, grid, frequency, band and call activity. A TX.SEND_MESSAGE only puts the text in the transmit box: nothing goes out until you press Send.")
            .changed();
        if self.js8api.is_some() {
            ui.label(RichText::new(format!("Listening on 127.0.0.1:{} (this computer only)", super::js8call::PORT)).small().color(theme::GOOD));
        }
        }
        self.js8_log_settings(ui);
        });

        if changed {
            self.apply_network();
        }
        if theme::fold(ui, "Share this radio (rtl_tcp)", "The Radio page's Share tab lends it to programs on your network. To use a radio another computer shares, add a source and open More ways to connect.") {
            ui.label(RichText::new("On the Radio page (the source button at the top): Share.").color(theme::TEXT_DIM));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tcp_audio_reaches_each_client_as_interleaved_s16le() {
        use std::io::Read;
        let server = sdr_ch_adsb::feed::Broadcast::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let mut clients: Vec<_> = (0..2).map(|_| std::net::TcpStream::connect(server.addr()).unwrap()).collect();
        let t0 = std::time::Instant::now();
        while server.clients() < 2 {
            assert!(t0.elapsed().as_secs() < 5, "clients not accepted");
            std::thread::yield_now();
        }
        // What the sound sink sends (`engine::ring_sink`): the L,R mix as 16-bit PCM.
        server.send(&sdr_audio::pcm16(&[1.0, -1.0, 0.5, 0.0], true));
        server.send(&sdr_audio::pcm16(&[0.5, 0.5], false));
        for c in &mut clients {
            let mut buf = [0u8; 10];
            c.read_exact(&mut buf).unwrap();
            assert_eq!(buf, [0xff, 0x7f, 0x01, 0x80, 0xff, 0x3f, 0, 0, 0xff, 0x3f]);
        }
    }
}
