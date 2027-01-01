//! The main area shows one job at a time: the rail picks it (Listen, Decode, Identify, Survey, Map,
//! Tools, Settings) and nothing piles up. A view opened from inside a job (a decoder's page, the
//! Radio page, an aircraft's instruments) gets a Back row to its job. In Advanced mode a view can
//! pop out into its own OS window, for a second screen; the browser has one canvas, so not there.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Rect};

#[derive(Default, Clone, Copy)]
pub(crate) struct WinState {
    popped: bool,
}

/// The view in front, and the docked views that drew last frame (kept, so going back keeps their state).
#[derive(Default)]
pub(crate) struct Tabs {
    /// The view shown under the spectrum strip; `None` is the full spectrum.
    pub(crate) active: Option<&'static str>,
    /// Docked views in tab-bar order: (key, title).
    pub(crate) list: Vec<(&'static str, String)>,
    seen: Vec<(&'static str, String)>,
    /// Where the active view draws, set by the central panel each frame.
    pub(crate) rect: Option<Rect>,
    /// Back was clicked on this view: it closes on its next draw.
    pub(crate) close: Option<&'static str>,
    /// The live spectrum strip was drawn above the active view this frame.
    pub(crate) strip: bool,
}

impl Tabs {
    /// After every view has drawn: keep the tabs of views still open, add new ones at the end.
    pub(crate) fn end_frame(&mut self) {
        let seen = std::mem::take(&mut self.seen);
        self.list.retain(|t| seen.iter().any(|s| s.0 == t.0));
        for (key, title) in seen {
            match self.list.iter_mut().find(|t| t.0 == key) {
                Some(t) => t.1 = title,
                None => self.list.push((key, title)),
            }
        }
        if self.active.is_some_and(|k| !self.list.iter().any(|t| t.0 == k)) {
            self.active = None;
        }
    }

    /// Where view `key` draws: all of `rect` when it is in front, nowhere otherwise.
    pub(crate) fn place(&self, key: &str, rect: Rect) -> Option<Rect> {
        (self.active == Some(key)).then_some(rect)
    }
}

/// The rail job a view belongs to (the rail lights it up; `None` is Listen). A view that is not a
/// job itself gets a Back row to its job.
pub(crate) fn job_of(key: &str) -> Option<&'static str> {
    match key {
        "decode" | "decoded" | crate::ui::catalogue::PAGE | "directory" | "repeaters" => Some("decode"),
        "identify" => Some("identify"),
        "sweep" => Some("sweep"),
        "aircraft" | "instruments" | "drones" | "space-weather" => Some("aircraft"),
        "settings" => Some("settings"),
        k if k == "tools" || TOOLS.iter().any(|t| t.0 == k) => Some("tools"),
        _ => None,
    }
}

/// The views that are rail jobs themselves, so they need no Back row. A tool is a page under the
/// Tools home: its Back row closes it, which lets go of what it holds (an analyser, a sweep).
fn is_job(key: &str) -> bool {
    matches!(key, "decode" | "identify" | "sweep" | "aircraft" | "settings" | "tools")
}

/// The views that show the live spectrum strip above them: those you use while the radio receives.
pub(crate) fn wants_strip(key: &str) -> bool {
    matches!(key, "decode" | "decoded" | crate::ui::catalogue::PAGE | "identify" | "sweep" | "fox" | "sid" | "fieldstrength" | "flow" | "transcript" | "calibrate" | "channels" | "radar" | "qrss")
}

/// Views used now and then, listed under Tools in the rail; a tab only while open
/// (key, rail label, full name for the hover text).
/// The rail's tools: (key, label, tip, group), grouped by what you would use them for.
pub(crate) const TOOLS: &[(&str, &str, &str, &str)] = &[
    #[cfg(not(target_arch = "wasm32"))]
    ("transcript", "💬 Transcript", "Transcript: speech from the receivers as text", "RECORD AND FOLLOW"),
    ("schedule", "🕑 Schedule", "Schedule: recordings and decoders that start by themselves", "RECORD AND FOLLOW"),
    #[cfg(not(target_arch = "wasm32"))]
    ("eibi", "📻 Broadcast schedule", "Broadcast schedule (EiBi shortwave): the station on your frequency and what is on air now in Listen, and a scan that logs which scheduled broadcasts were heard per band", "RECORD AND FOLLOW"),
    #[cfg(not(target_arch = "wasm32"))]
    ("packet_bbs", "📟 Packet BBS", "Packet BBS: packet radio callers reach a telnet BBS through your own rig; a KISS TNC", "RECORD AND FOLLOW"),
    ("keys", "🔑 Keys", "Decryption keys for your own meters and devices", "RECORD AND FOLLOW"),
    ("calibrate", "🎯 Calibrate", "Calibrate: measure the radio's frequency error step by step (FM stations, a known carrier, a phone mast, GPS or by hand) and keep the correction per dongle, with every saved correction listed, named and exported", "MEASURE"),
    ("fox", "📊 Level meter", "Level meter and fox hunt: a large meter with peak hold and a tone, and a bug detector that steps through the GSM, LTE, ISM and 2.4 GHz bands", "MEASURE"),
    ("vna", "📉 Antenna analyser", "Antenna analyser: SWR, impedance, Smith chart and cable length with a NanoVNA, or your radio with a noise source and bridge", "MEASURE"),
    ("antenna", "📐 Antenna", "Antenna calculator: lengths for dipoles, verticals and more", "MEASURE"),
    ("position", "🎯 Position", "Position: where this receiver is, from VOR bearings, DAB network delays, cell timing and signal strengths", "MEASURE"),
    ("fieldstrength", "⚡ Field strength", "Field strength: the field at the antenna in dBµV/m from your antenna factor and cable loss, logged to CSV", "MEASURE"),
    ("spectro3d", "🗻 3D spectrogram", "3D spectrogram: the waterfall as a surface, frequency across, time going back and level up; drag to turn it", "LOOK CLOSER"),
    ("qrss", "🔬 QRSS", "QRSS slow waterfall: integrates each row over seconds so very slow CW (QRSS), DFCW and slow Hell beacons on the grabber frequencies draw out", "LOOK CLOSER"),
    ("sid", "📈 SID chart", "SID chart: a VLF transmitter's level over the day, to see solar flares", "LOOK CLOSER"),
    ("sky", "🔭 Sky", "Sky map, star tracker and antenna rotator: the Sun, Moon, stars, radio sources and satellites from your location", "LOOK CLOSER"),
    ("meteors", "☄ Meteors", "Meteor showers: which are active, their expected rate, and the radiant's altitude tonight at the forward-scatter point for meteor-scatter listening", "LOOK CLOSER"),
    #[cfg(not(target_arch = "wasm32"))]
    ("radar", "📡 Radar", "Passive radar: see aircraft by their echoes of FM or TV transmitters", "LOOK CLOSER"),
    ("workbench", "🔧 Workbench", "Signal workbench: find and analyse every emission in an IQ recording; line up a device's messages, decode their bits, name fields, find the checksum", "BUILD AND TEST"),
    ("flow", "🔀 Flowgraph", "Flowgraph: wire DSP blocks on a canvas and run them on a receiver", "BUILD AND TEST"),
    ("sdr_tx", "📶 Transmit", "Transmit: test signals from a HackRF, for learning, through the transmit gate", "BUILD AND TEST"),
];

impl App {
    /// Shows `body` as the main-area tab `key` (or in its own OS window once popped out). Closing it
    /// (✖ on the tab, or the OS window's close button) sets `open` to false.
    pub(crate) fn managed_window(
        &mut self,
        ctx: &egui::Context,
        key: &'static str,
        title: &str,
        open: &mut bool,
        size: [f32; 2],
        mut body: impl FnMut(&mut App, &mut egui::Ui),
    ) {
        let mut st = self.windows.get(key).copied().unwrap_or_default();
        if st.popped && !ctx.embed_viewports() {
            let builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size(size)
                .with_min_inner_size([480.0, 320.0]);
            ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(key), builder, |ui, _| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(*theme::PANEL).inner_margin(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .button("⬅  Back into the main window")
                                        .on_hover_text("Dock this view as a tab in RustSDR again")
                                        .clicked()
                                    {
                                        st.popped = false;
                                    }
                                },
                            );
                        });
                        body(self, ui);
                    });
                if ui.ctx().input(|i| i.viewport().close_requested()) {
                    *open = false;
                    st.popped = false;
                }
            });
        } else {
            if self.tabs.close == Some(key) {
                self.tabs.close = None;
                *open = false;
            } else if !self.tabs.list.iter().any(|t| t.0 == key) {
                // Just opened (or docked back): show it.
                self.tabs.active = Some(key);
                ctx.request_repaint();
            }
            if *open {
                self.tabs.seen.push((key, title.to_string()));
            }
            if let Some(rect) = self.tabs.rect.filter(|_| *open).and_then(|r| self.tabs.place(key, r)) {
                // Drawn after the central panel, on its layer, into the space it left for the tab.
                let mut ui = egui::Ui::new(
                    ctx.clone(),
                    egui::Id::unique(("tab", key)),
                    egui::UiBuilder::new()
                        .layer_id(egui::LayerId::background())
                        .max_rect(rect),
                );
                ui.set_clip_rect(rect);
                body(self, &mut ui);
            }
        }
        self.windows.insert(key, st);
    }

    /// The row above a view: Back to its job for a view opened from inside one, and (Advanced mode,
    /// desktop) Open in a window. Nothing for a job's own page in Simple mode.
    pub(crate) fn needs_page_bar(&self, ctx: &egui::Context) -> bool {
        self.tabs.active.is_some_and(|k| !is_job(k) || (self.prefs.advanced && !ctx.embed_viewports()))
    }

    pub(crate) fn page_bar(&mut self, ui: &mut egui::Ui) {
        let Some(key) = self.tabs.active else { return };
        ui.horizontal(|ui| {
            if !is_job(key) {
                let back = match job_of(key) {
                    Some("decode") if key == "decoded" || key == crate::ui::catalogue::PAGE => "All decoders",
                    Some("decode") => "Decode",
                    Some("aircraft") => "Map",
                    Some("tools") => "Tools",
                    _ => "Listen",
                };
                if ui.button(format!("⬅  {back}")).on_hover_text(format!("Close this and go back to {back}")).clicked() {
                    self.tabs.close = Some(key);
                    match job_of(key) {
                        Some("decode") if key == "decoded" || key == crate::ui::catalogue::PAGE => self.go_to("decode"),
                        Some(job) => self.go_to(job),
                        None => self.tabs.active = None,
                    }
                }
                // Most pages open with their own title; these few are named here instead.
                if matches!(key, "channels" | "directory" | "repeaters" | "instruments")
                    && let Some((_, title)) = self.tabs.list.iter().find(|t| t.0 == key)
                {
                    ui.label(egui::RichText::new(title).strong());
                }
            }
            if self.prefs.advanced && !ui.ctx().embed_viewports() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("⬈  Open in a window")
                        .on_hover_text("Show this page in its own window: move it to another screen, minimize or maximize it")
                        .clicked()
                    {
                        self.windows.entry(key).or_default().popped = true;
                        self.tabs.active = None;
                    }
                });
            }
        });
    }

    /// Shows a view: brings its tab forward, or opens it (its tab appears when it next draws).
    pub(crate) fn go_to(&mut self, key: &str) {
        match self.tabs.list.iter().find(|t| t.0 == key) {
            Some(t) => self.tabs.active = Some(t.0),
            None => self.open_view(key),
        }
    }

    /// Opens a main view; its tab appears (and is shown) when it next draws.
    fn open_view(&mut self, key: &str) {
        match key {
            "decoded" => self.rig.dec.show = true,
            "decode" => self.decode_open = true,
            "tools" => self.tools_home = true,
            "radio" => self.radio_open = true,
            "aircraft" => self.show_aircraft = true,
            "settings" => self.show_settings = true,
            "antenna" => self.antenna.open = true,
            "fox" => self.fox.open = true,
            "vna" => self.vna.open = true,
            "sky" => self.sky.open = true,
            "meteors" => self.meteors.open = true,
            "sid" => self.sid.open = true,
            "fieldstrength" => self.fieldstrength.open = true,
            "position" => self.position.open = true,
            "spectro3d" => self.spectro3d.open = true,
            "qrss" => self.qrss.open = true,
            "schedule" => self.schedule.open = true,
            #[cfg(not(target_arch = "wasm32"))]
            "eibi" => self.eibi.open = true,
            "flow" => self.flow.open = true,
            "workbench" => self.workbench.open = true,
            "sweep" => self.open_sweep(),
            // On the measurement when there is one, else (desktop) the database.
            #[cfg(not(target_arch = "wasm32"))]
            "identify" if self.analysis.is_none() => self.open_sigid(),
            "identify" => self.show_identify(false),
            #[cfg(not(target_arch = "wasm32"))]
            "radar" => self.radar.open = true,
            #[cfg(not(target_arch = "wasm32"))]
            "transcript" => self.transcripts.show = true,
            #[cfg(not(target_arch = "wasm32"))]
            "packet_bbs" => self.packet.open = true,
            "keys" => self.keys.show = true,
            "calibrate" => self.rig.calibrate.open = true,
            "sdr_tx" => self.sdr_tx.open = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_view_in_front() {
        let r = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(206.0, 100.0));
        let mut t = Tabs::default();
        assert_eq!(t.place("sid", r), None, "the spectrum is in front");
        t.active = Some("sid");
        assert_eq!(t.place("sid", r), Some(r));
        assert_eq!(t.place("sky", r), None);
        assert_eq!(job_of("sid"), Some("tools"));
        assert_eq!(job_of("decoded"), Some("decode"));
        assert_eq!(job_of("radio"), None);
        assert!(!is_job("decoded") && !is_job("sid") && is_job("tools"));
    }
}
