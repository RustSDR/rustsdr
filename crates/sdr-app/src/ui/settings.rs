//! App menu (☰), the Settings window and About.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Vec2};
use sdr_core::Command;

/// Which events play a short sound with their notice (all off by default).
#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Sounds {
    /// Satellite pass alarms.
    pub(crate) alarms: bool,
    /// Monitor and device alerts: getting closer, the overnight watch.
    pub(crate) alerts: bool,
    /// New JS8 messages for you.
    pub(crate) messages: bool,
    /// Error notices.
    pub(crate) errors: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Event {
    Alarm,
    Alert,
    /// JS8 is desktop only.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Message,
    Error,
}

impl Event {
    /// The event a notice stands for, by how the app words it: errors, "🔔" pass alarms and
    /// "🚨" alerts. Watch alerts and JS8 messages say so themselves.
    pub(crate) fn of_toast(text: &str, error: bool) -> Option<Self> {
        if error {
            Some(Self::Error)
        } else if text.starts_with('🔔') {
            Some(Self::Alarm)
        } else if text.starts_with('🚨') {
            Some(Self::Alert)
        } else {
            None
        }
    }

    /// Tones (Hz, s) to play, if the user chose this event.
    pub(crate) fn tones(self, s: &Sounds) -> &'static [(f32, f32)] {
        match self {
            Self::Alarm if s.alarms => &[(880.0, 0.15), (0.0, 0.08), (880.0, 0.15)],
            Self::Alert if s.alerts => &[(1200.0, 0.25)],
            Self::Message if s.messages => &[(660.0, 0.12), (880.0, 0.18)],
            Self::Error if s.errors => &[(330.0, 0.3)],
            _ => &[],
        }
    }
}

impl App {
    /// The sound for `e`, when chosen in Settings › Sound.
    pub(crate) fn notify_sound(&mut self, e: Event) {
        let tones = e.tones(&self.prefs.sounds);
        self.play_tones(tones);
    }

    /// Plays tones (Hz, s; 0 Hz is a pause) on the notification output, or the default one.
    pub(crate) fn play_tones(&mut self, tones: &[(f32, f32)]) {
        let Some(name) = self.prefs.notify_output.clone().filter(|_| self.audio_enabled && !tones.is_empty()) else {
            for &(hz, secs) in tones {
                self.sweep_beep(hz, secs);
            }
            return;
        };
        if self.notify_out.as_ref().is_none_or(|o| o.0 != name) {
            self.notify_out = sdr_audio::start(sdr_ch_radio::AUDIO_RATE as u32, 1.0, Some(&name)).ok().map(|(a, p)| (name, a, p));
        }
        if let Some((_, _, p)) = &mut self.notify_out {
            for &(hz, secs) in tones {
                super::sweep::push_tone(p, hz, secs);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsTab {
    #[default]
    Tuning,
    Display,
    Window,
    Sound,
    Ai,
    #[cfg(not(target_arch = "wasm32"))]
    Network,
    #[cfg(not(target_arch = "wasm32"))]
    Transcription,
    #[cfg(not(target_arch = "wasm32"))]
    Transmit,
    #[cfg(not(target_arch = "wasm32"))]
    Assistants,
    #[cfg(not(target_arch = "wasm32"))]
    Licences,
    Saved,
}

/// Listen's side-panel tabs.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SideTab {
    #[default]
    Tune,
    Sound,
    Station,
    Receivers,
}

/// Cmd on macOS, Ctrl elsewhere, for menu hints.
pub(crate) fn cmd(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

impl App {
    pub(crate) fn app_menu(&mut self, ui: &mut egui::Ui) {
        let item = |ui: &mut egui::Ui, label: &str, shortcut: &str| {
            ui.add(
                egui::Button::new(label)
                    .shortcut_text(shortcut)
                    .min_size(Vec2::new(250.0, 0.0)),
            )
        };
        let menu = ui.menu_button(RichText::new("☰").size(18.0), |ui| {
            if item(ui, "📁  Open a recording…", &cmd("O"))
                .on_hover_text("Play back an IQ file in this tab as if it were a live radio")
                .clicked()
            {
                self.pick_file(ui.ctx());
                ui.close();
            }
            if item(ui, "✨  Demo band", "")
                .on_hover_text("A built-in test band with FM, AM, SSB and Morse. No hardware needed.")
                .clicked()
            {
                self.open_demo();
                ui.close();
            }
            if item(ui, "➕  New source tab", &cmd("T"))
                .on_hover_text("Use another radio or recording at the same time, in its own tab")
                .clicked()
            {
                self.add_rig();
                ui.close();
            }
            ui.separator();
            let has = self.rig.device.is_some();
            if ui
                .add_enabled(
                    has,
                    egui::Button::new("📻  Presets…")
                        .shortcut_text("C")
                        .min_size(Vec2::new(250.0, 0.0)),
                )
                .on_hover_text("Tune to a known channel: airband, marine, PMR446, amateur…")
                .on_disabled_hover_text("Open a source first")
                .clicked()
            {
                self.channels.open = true;
                self.channels.focus = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    has,
                    egui::Button::new("✈  Aircraft map").min_size(Vec2::new(250.0, 0.0)),
                )
                .on_hover_text("Retune this radio to 1090 MHz and show nearby planes on a map. Needs an RTL-SDR or HackRF.")
                .on_disabled_hover_text("Open a radio first")
                .clicked()
            {
                self.start_adsb();
                ui.close();
            }
            if ui
                .add(egui::Button::new("🗺  Map").min_size(Vec2::new(250.0, 0.0)))
                .on_hover_text("The map: the space station with its passes over you, APRS stations, mesh nodes and aircraft from the running decoders")
                .clicked()
            {
                self.show_map();
                ui.close();
            }
            if ui
                .add(egui::Button::new("🔢  Big frequency display").min_size(Vec2::new(250.0, 0.0)))
                .on_hover_text("The selected receiver's frequency in big digits, readable across the room; on the desktop it can also speak it")
                .clicked()
            {
                self.bigfreq.show = true;
                ui.close();
            }
            if ui
                .add(egui::Button::new("📊  Packet error rate test").min_size(Vec2::new(250.0, 0.0)))
                .on_hover_text("Count decoded test packets (APRS, ISM, pagers…) from another transmitter against how many it sent")
                .clicked()
            {
                self.per.show = true;
                ui.close();
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                if ui
                    .add(egui::Button::new("🔬  Identify…").min_size(Vec2::new(250.0, 0.0)))
                    .on_hover_text("What could this signal be? The Signal Identification Wiki database (downloaded on request) and your own signals")
                    .clicked()
                {
                    self.open_sigid();
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("☀  Space weather…").min_size(Vec2::new(250.0, 0.0)))
                    .on_hover_text("Solar flares, geomagnetic storms and radio blackouts now, from NOAA")
                    .clicked()
                {
                    self.space_weather.show = true;
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("🔌  Bench instruments (SCPI)…").min_size(Vec2::new(250.0, 0.0)))
                    .on_hover_text("Signal generators and spectrum analysers on the network (LXI, port 5025): type SCPI commands, set a generator to the receiver's frequency, read a marker")
                    .clicked()
                {
                    self.scpi.show = true;
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("🏠  IoT devices…").min_size(Vec2::new(250.0, 0.0)))
                    .on_hover_text("Switch your own MQTT devices (Tasmota, Shelly, Zigbee2MQTT, Home Assistant switches) and read sensors over the MQTT broker; a command goes out only when you click it")
                    .clicked()
                {
                    self.iot.show = true;
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("📶  LimeRFE front end…").min_size(Vec2::new(250.0, 0.0)))
                    .on_hover_text("Lime Microsystems' RF front end over USB serial: RX band filter, attenuator and notch in front of the radio, power and SWR reads. Receive only")
                    .clicked()
                {
                    self.limerfe.show = true;
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("🌐  Connections").min_size(Vec2::new(250.0, 0.0)))
                    .on_hover_text("Every network server and client RustSDR has open (rigctl, MCP, UDP audio, MAVLink, network radios…), with its state and address")
                    .clicked()
                {
                    self.show_connections = true;
                    ui.close();
                }
            }
            ui.separator();
            if item(ui, "⚙  Settings…", &cmd(","))
                .on_hover_text("Tuning, display, sound, AI analysis and network options")
                .clicked()
            {
                self.show_settings = true;
                ui.close();
            }
            if item(ui, "⌨  Help and shortcuts", "?")
                .on_hover_text("How the screen works and every keyboard and mouse shortcut")
                .clicked()
            {
                self.show_help = true;
                ui.close();
            }
            if item(ui, "ℹ  About RustSDR", "")
                .on_hover_text("Version, licence and source code")
                .clicked()
            {
                self.show_about = true;
                ui.close();
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                ui.separator();
                if item(ui, "Quit", &cmd("Q"))
                    .on_hover_text("Close RustSDR. Settings are saved first.")
                    .clicked()
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        });
        theme::named(menu.response.on_hover_text("Menu: open a recording or the demo, new tab, channels, aircraft map, settings, help"), "Menu");
    }

    /// Cmd/Ctrl shortcuts; work even while a text field has focus.
    pub(crate) fn menu_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let sc = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        let (open, tab, settings, quit) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&sc(Key::O)),
                i.consume_shortcut(&sc(Key::T)),
                i.consume_shortcut(&sc(Key::Comma)),
                i.consume_shortcut(&sc(Key::Q)),
            )
        });
        if open {
            self.pick_file(ctx);
        }
        if tab {
            self.add_rig();
        }
        if settings {
            self.show_settings = !self.show_settings;
        }
        if quit && !cfg!(target_arch = "wasm32") {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub(crate) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "settings", "⚙  Settings", &mut open, [600.0, 380.0], |app, ui| app.settings_body(ui));
        self.show_settings = open;
    }

    fn settings_body(&mut self, ui: &mut egui::Ui) {
        let pages = [
                    (
                        SettingsTab::Tuning,
                        "🎯  Tuning",
                        "What a click in the spectrum does, and how to type a frequency",
                    ),
                    (
                        SettingsTab::Display,
                        "🖥  Display",
                        "Spectrum resolution, zoom and waterfall brightness",
                    ),
                    (
                        SettingsTab::Window,
                        "🎨  Window",
                        "How RustSDR looks, its keys and mouse, saved set-ups and updates",
                    ),
                    (
                        SettingsTab::Sound,
                        "🎧  Sound",
                        "Which speakers or headphones play the sound",
                    ),
                    (
                        SettingsTab::Ai,
                        "🔬  AI analysis",
                        "The AI model that explains unknown signals",
                    ),
                    #[cfg(not(target_arch = "wasm32"))]
                    (
                        SettingsTab::Network,
                        "🌐  Network",
                        "Home Assistant, other programs on this computer and the ham radio networks",
                    ),
                    #[cfg(not(target_arch = "wasm32"))]
                    (
                        SettingsTab::Transcription,
                        "💬  Transcription",
                        "Speech-to-text: the speech model, language and where recordings go",
                    ),
                    #[cfg(not(target_arch = "wasm32"))]
                    (
                        SettingsTab::Transmit,
                        "📡  Transmit (radio)",
                        "Send JS8 and FT8 through your transceiver: callsign, licence, rig control and its sound card",
                    ),
                    #[cfg(not(target_arch = "wasm32"))]
                    (
                        SettingsTab::Assistants,
                        "✨  Assistants (MCP)",
                        "Let Claude, ChatGPT, Cursor or VS Code use this radio: add RustSDR to them with one click",
                    ),
                    #[cfg(not(target_arch = "wasm32"))]
                    (
                        SettingsTab::Licences,
                        "📜  Licences",
                        "Who is licensed to transmit on a frequency: download official open registers (USA, Canada, Finland)",
                    ),
                    (
                        SettingsTab::Saved,
                        "💾  Saved settings",
                        "Where settings are stored, and resetting them",
                    ),
                ];
        // The menu's right edge drags to make it wider.
        egui::Panel::left("settings_nav").resizable(true).default_size(190.0).min_size(130.0).max_size(420.0).show(ui, |ui| {
                for &(tab, label, tip) in &pages {
                    let sel = self.settings_tab == tab;
                    if ui
                        .add(
                            egui::Button::selectable(sel, label)
                                .min_size(Vec2::new(ui.available_width() - 8.0, 30.0)),
                        )
                        .on_hover_text(tip)
                        .clicked()
                    {
                        self.settings_tab = tab;
                    }
                }
        });
        egui::Frame::new().inner_margin(egui::Margin { left: 16, ..Default::default() }).show(ui, |ui| egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                // The page's name and what it is for, as the menu says it.
                if let Some(&(_, label, tip)) = pages.iter().find(|p| p.0 == self.settings_tab) {
                    ui.vertical(|ui| theme::page(ui, label.split_once("  ").map_or(label, |l| l.1), tip, ""));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.button("✖  Close settings").on_hover_text("Back to where you were (or ✖ on the Settings tab)").clicked() {
                        self.tabs.close = Some("settings");
                    }
                });
            });
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.set_min_size(Vec2::new(420.0, 330.0));
                match self.settings_tab {
                    SettingsTab::Tuning => self.tuning_settings(ui),
                    SettingsTab::Display => self.display_settings(ui),
                    SettingsTab::Window => self.window_settings(ui),
                    SettingsTab::Sound => self.sound_settings(ui),
                    SettingsTab::Ai => self.ai_settings(ui),
                    #[cfg(not(target_arch = "wasm32"))]
                    SettingsTab::Network => self.network_settings(ui),
                    #[cfg(not(target_arch = "wasm32"))]
                    SettingsTab::Transcription => self.transcription_settings(ui),
                    #[cfg(not(target_arch = "wasm32"))]
                    SettingsTab::Transmit => self.transmit_settings(ui),
                    #[cfg(not(target_arch = "wasm32"))]
                    SettingsTab::Assistants => self.assistant_settings(ui),
                    #[cfg(not(target_arch = "wasm32"))]
                    SettingsTab::Licences => self.licence_settings(ui),
                    SettingsTab::Saved => self.saved_settings(ui),
                }
            });
        }));
    }

    fn tuning_settings(&mut self, ui: &mut egui::Ui) {
        if theme::fold(ui, "Clicking in the spectrum", "What happens when you click a signal in the spectrum or the waterfall.") {
        ui.radio_value(&mut self.prefs.click_centres, false, "Keep the view still")
            .on_hover_text("The receiver jumps to where you click; the spectrum does not move. Best for hopping between signals you can see.");
        ui.radio_value(
            &mut self.prefs.click_centres,
            true,
            "Centre the view on the click",
        )
        .on_hover_text(
            "On a radio this retunes the receiver so the clicked frequency is in the middle, which lets you walk along a band. In a recording it only moves the view.",
        );
        ui.add_space(4.0);
        ui.checkbox(
            &mut self.prefs.snap_clicks,
            "Snap clicks to the tuning step",
        )
        .on_hover_text("Clicks land on the nearest channel (a multiple of the tuning step in the Sound tab), e.g. exactly 145.500 MHz instead of 145.4987 MHz. Off: tune exactly where you click. Hold Shift while clicking for the opposite.");
        }
        if theme::fold(ui, "Typing a frequency", "Just start typing digits anywhere (or press Enter). 433.92 and 145.5 are MHz; add k, M or G for other units: 7074k, 1.09G.") {
            ui.label(RichText::new("Type digits anywhere: 145.5 is MHz, 7074k is kHz.").color(theme::TEXT_DIM));
        }

        theme::more(ui, "tuning settings", |ui| {
            if theme::fold(ui, "Tuning range", "")
                && ui
                .checkbox(&mut self.prefs.no_limits, "No limits: tune outside the radio's stated range")
                .on_hover_text("Lets any frequency through to the radio. Many tuners still work somewhat past what their driver states; where they do not, the radio just hears nothing. Off: frequencies outside the range are refused with a message.")
                .changed()
                && self.rig.device.is_some()
            {
                let on = self.prefs.no_limits;
                self.rig.engine.send(sdr_core::Command::SetDeviceSettings(serde_json::json!({ "no_limits": on })));
            }

            if theme::fold(ui, "Decoder sound", "") {
            ui.checkbox(
                &mut self.prefs.hear_data_audio,
                "Play raw audio from data decoders",
            )
            .on_hover_text("Data-only decoders (ADS-B, AIS, pagers, radiosondes, FT8/JS8/WSPR, ISM, GNSS…) carry no sound of their own, so their raw demod is just hiss or buzz. Off (default) keeps the speaker silent while one runs; on lets you hear the raw signal. Voice and broadcast decoders (digital voice, TETRA, DRM, DAB, ATV) always play their own decoded audio instead.");
            }
            #[cfg(not(target_arch = "wasm32"))]
            self.jog_settings(ui);

            if theme::fold(ui, "DJI DroneID", "") {
            ui.checkbox(&mut self.prefs.droneid, "Allow the DJI DroneID decoder (off by default)")
                .on_hover_text("DJI drones send their position, their take-off point and where the pilot's phone is. Switch this on only where you may receive it, for drones you have a reason to watch. Serial numbers are never shown, and pilot and take-off positions are rounded to about 1 km unless you choose otherwise in the drone list. Needs a HackRF at 15.36 MS/s.");
            }
        });
    }

    fn display_settings(&mut self, ui: &mut egui::Ui) {
        if self.rig.device.is_none() {
            ui.label(RichText::new("Open a source to change how its spectrum is shown.").color(theme::TEXT_DIM));
            if ui.button("✨  Open the demo radio").on_hover_text("A virtual radio, to try these settings on").clicked() {
                self.open_demo();
            }
            return;
        }
        if theme::fold(ui, "Waterfall colours", "Turn up colour gain to make weak signals stand out; noise darkness hides the noise. Also under 🎨 Colours below the waterfall.") {
            self.colour_controls_in(ui, true);
        }
        if theme::fold(ui, "Zoom", "How far the spectrum is zoomed in around the selected receiver.") {
        let mut zoom = (self.rig.rate / self.rig.view.span).max(1.0);
        if ui
            .add(
                egui::Slider::new(&mut zoom, 1.0..=512.0)
                    .logarithmic(true)
                    .suffix("×")
                    .max_decimals(1),
            )
            .on_hover_text("How far the spectrum is zoomed in around the selected receiver. Or scroll over the spectrum; right-drag to pan, double-click to zoom out fully.")
            .changed()
            && self.rig.rate > 0.0
        {
            self.zoom(self.rig.rate / zoom / self.rig.view.span, None);
        }
        }
        ui.add_space(6.0);
        theme::more(ui, "display settings", |ui| {
            egui::Grid::new("display")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    ui.label("Resolution");
                    egui::ComboBox::from_id_salt("fft")
                        .selected_text(format!("{}", self.rig.fft_size))
                        .show_ui(ui, |ui| {
                            for n in [1024, 2048, 4096, 8192, 16384] {
                                let per_bin = if self.rig.rate > 0.0 {
                                    format!(
                                        "  ({} per bin)",
                                        crate::app::fmt_hz(self.rig.rate / n as f64)
                                    )
                                } else {
                                    String::new()
                                };
                                if ui
                                    .selectable_value(
                                        &mut self.rig.fft_size,
                                        n,
                                        format!("{n}{per_bin}"),
                                    )
                                    .changed()
                                {
                                    self.rig.engine.send(Command::SetFftSize(n));
                                    self.rig.waterfall.clear();
                                }
                            }
                        })
                        .response
                        .on_hover_text("How many points the spectrum has across the band. More points show finer detail and separate close signals, but use more CPU and the waterfall scrolls slower.")
                        .widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Resolution")
                        });
                    ui.end_row();
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        ui.label("Last minute");
                        ui.vertical(|ui| {
                            ui.set_max_width(420.0);
                            if ui.checkbox(&mut self.prefs.keep_iq, "Keep the last minute of radio").on_hover_text("Keeps the raw radio of the last minute in memory (up to 320 MB), so you can Option-drag a box around a signal in the waterfall after it has gone and listen to it or look it up. Off by default: it adds work for every block the radio sends, which can slow a busy computer. The one-radio radar turns it on by itself while it runs.").changed() {
                                self.save_prefs();
                            }
                        });
                        ui.end_row();
                    }
                });
            self.spectrum_settings(ui);
            ui.add_space(6.0);
            ui.label(
                RichText::new("Resolution, zoom, colours and the level range apply to the current source tab; the rest to every tab.")
                    .small()
                    .color(theme::TEXT_DIM),
            );
        });
    }

    /// Waterfall colours: automatic with colour gain and noise brightness, or a fixed range. In
    /// Settings › Display and under 🎨 Colours below the spectrum. `across`: explanations on hover,
    /// otherwise stacked with each explanation shown under its control.
    pub(crate) fn colour_controls_in(&mut self, ui: &mut egui::Ui, across: bool) {
        let explain = |ui: &mut egui::Ui, r: egui::Response, text: &str| {
            if across {
                r.on_hover_text(text);
            } else {
                ui.add(egui::Label::new(RichText::new(text).small().color(theme::TEXT_DIM)).wrap());
                ui.add_space(4.0);
            }
        };
        let r = ui.checkbox(&mut self.rig.auto_range, "Automatic");
        explain(ui, r, "Follows the band as it changes: the noise stays dark blue and the strongest signal is the hottest colour. New lines of the waterfall use the colours; older lines keep theirs.");
        if self.rig.auto_range {
            let top = (self.rig.db_range.1 - self.rig.db_range.0 - 12.0 + self.prefs.noise_shift_db).max(0.0);
            let r = ui.add(egui::Slider::new(&mut self.prefs.colour_gain_db, 0.0..=40.0).text("colour gain").suffix(" dB").fixed_decimals(0));
            explain(ui, r, &format!(
                "Turn it up to see weak stations: the colours climb faster, so a signal a few dB above the noise is already green or yellow instead of blue. Strong stations then all look red. Now: the hottest colour is {top:.0} dB above the noise."
            ));
            let r = ui.add(egui::Slider::new(&mut self.prefs.noise_shift_db, -15.0..=15.0).text("noise darkness").suffix(" dB").fixed_decimals(0));
            explain(ui, r, "Up: the noise turns black, so only real signals show (a very weak one may vanish with it). Down: the noise turns lighter blue, to see faint things inside it.");
            if ui.small_button("Reset").on_hover_text("Colour gain and noise darkness back to 0").clicked() {
                (self.prefs.colour_gain_db, self.prefs.noise_shift_db) = (0.0, 0.0);
            }
            if across {
                ui.label(RichText::new(format!("red = {top:.0} dB above the noise")).small().color(theme::TEXT_DIM));
            }
        } else {
            let r = ui.add(egui::Slider::new(&mut self.rig.db_range.1, -100.0..=20.0).text("brightest").suffix(" dB"));
            explain(ui, r, "Signals at or above this level are the hottest colour. Lower it to make weak signals stand out.");
            let r = ui.add(egui::Slider::new(&mut self.rig.db_range.0, -160.0..=-20.0).text("darkest").suffix(" dB"));
            explain(ui, r, "Anything at or below this level is black. Raise it to just above the noise to hide the noise.");
        }
    }

    fn sound_settings(&mut self, ui: &mut egui::Ui) {
        if theme::fold(ui, "Play sound through", "Which speakers or headphones play the sound of every source.") {
        if ui
            .radio(self.audio_output.is_none(), "System default")
            .on_hover_text("Follow the output chosen in your operating system's sound settings")
            .clicked()
        {
            self.set_audio_output(None);
        }
        for name in sdr_audio::outputs() {
            if ui
                .radio(self.audio_output.as_deref() == Some(&name), &name)
                .on_hover_text("Play the sound of every tab through this device")
                .clicked()
            {
                self.set_audio_output(Some(name));
            }
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new("Each receiver has its own volume (top bar). M mutes.")
                .small()
                .color(theme::TEXT_DIM),
        );
        }
        self.recording_settings(ui);
        if theme::fold(ui, "Blocked station pictures", "Pictures you blocked with a right-click on the DAB slideshow (stations send adverts as art). They stay hidden until unblocked here.") {
            if self.prefs.blocked_art.is_empty() {
                ui.label(RichText::new("None. Right-click a slideshow picture to block it.").small().color(theme::TEXT_DIM));
            }
            let mut unblock = None;
            for (i, hash) in self.prefs.blocked_art.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(&hash[..hash.len().min(12)]).on_hover_text(hash.as_str());
                    if ui.small_button("Unblock").clicked() {
                        unblock = Some(i);
                    }
                });
            }
            if let Some(i) = unblock {
                self.prefs.blocked_art.remove(i);
            }
            if self.prefs.blocked_art.len() > 1 && ui.button("Clear the list").on_hover_text("Show every blocked picture again").clicked() {
                self.prefs.blocked_art.clear();
            }
        }
        theme::more(ui, "sound settings", |ui| {
            if theme::fold(ui, "Notification sounds", "A short tone with the notice, through the sound output above or one of their own. All off by default.") {
            ui.horizontal_wrapped(|ui| {
                let s = &mut self.prefs.sounds;
                ui.checkbox(&mut s.alarms, "Satellite pass alarms");
                ui.checkbox(&mut s.alerts, "Device and watch alerts").on_hover_text("A device getting closer, and the Monitor's overnight watch");
                ui.checkbox(&mut s.messages, "JS8 messages for you");
                ui.checkbox(&mut s.errors, "Error notices");
            });
            let out = &mut self.prefs.notify_output;
            egui::ComboBox::from_label("Play them through")
                .selected_text(out.clone().unwrap_or("The sound output".into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(out, None, "The sound output");
                    for name in sdr_audio::outputs() {
                        ui.selectable_value(out, Some(name.clone()), name);
                    }
                })
                .response
                .on_hover_text("A sound card of their own (JS8Call's notification audio device), e.g. the computer's speaker while the radio's sound goes to headphones or a rig");
            }
        });
    }

    fn saved_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Everything is saved by itself.").color(theme::TEXT_DIM))
            .on_hover_text("RustSDR remembers, per kind of radio, the frequency, gain, sample rate and receivers, plus your sound output and the options here.");
        if let Some(dir) = crate::app::config_dir() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Stored in").color(theme::TEXT_DIM));
                ui.label(
                    RichText::new(dir.join("settings.json").display().to_string())
                        .monospace()
                        .small(),
                );
            });
        }
        ui.add_space(12.0);
        if ui
            .button("↺  Reset all settings…")
            .on_hover_text("Forget saved frequencies, gains, receivers and the sound output, and reopen the source with defaults. Asks first.")
            .clicked()
        {
            self.confirm_reset = true;
        }
    }

    pub(crate) fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_about;
        egui::Window::new("About RustSDR").open(&mut open).collapsible(false).resizable(false).default_width(420.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("RustSDR").size(26.0).strong());
                ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(theme::TEXT_DIM));
            });
            ui.add_space(8.0);
            ui.label("Copyright © the RustSDR contributors.");
            ui.label("RustSDR is free software: you can redistribute it and/or modify it under the terms of the GNU Affero General Public License version 3. It comes with ABSOLUTELY NO WARRANTY.");
            ui.add_space(6.0);
            ui.hyperlink_to("Source code", "https://github.com/RustSDR/rustsdr").on_hover_text("Opens github.com/RustSDR/rustsdr in your browser");
            ui.hyperlink_to("GNU AGPL-3.0 license text", "https://www.gnu.org/licenses/agpl-3.0.html").on_hover_text("Opens the full licence on gnu.org in your browser");
            ui.add_space(6.0);
            ui.label(RichText::new("Feature ideas from SDR++, SDRangel, gqrx and JS8Call. Map data © OpenStreetMap contributors.").small().color(theme::TEXT_DIM));
        });
        self.show_about = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chosen_events_make_a_sound() {
        assert_eq!(Event::of_toast("🔔 ISS comes up in 5 min: …", false), Some(Event::Alarm));
        assert_eq!(Event::of_toast("🚨  Device #3 is getting closer", false), Some(Event::Alert));
        assert_eq!(Event::of_toast("Saved Club net", false), None);
        assert_eq!(Event::of_toast("Could not save", true), Some(Event::Error));
        let off = Sounds::default();
        assert!([Event::Alarm, Event::Alert, Event::Message, Event::Error].iter().all(|e| e.tones(&off).is_empty()), "all off by default");
        let alerts = Sounds { alerts: true, ..off };
        assert!(!Event::Alert.tones(&alerts).is_empty() && Event::Error.tones(&alerts).is_empty());
    }
}
