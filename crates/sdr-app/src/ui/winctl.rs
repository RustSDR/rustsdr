//! Tool views (map, activity, signal ID, …) as main-area tabs under a compact spectrum strip, or
//! popped out into a real OS window (own title bar, minimize, maximize, move to another screen).
//! The browser has a single canvas, so there they are tabs only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Rect};

#[derive(Default, Clone, Copy)]
pub(crate) struct WinState {
    popped: bool,
}

/// The main-area tabs: which view shows, and the docked views that drew last frame.
#[derive(Default)]
pub(crate) struct Tabs {
    /// The view shown under the spectrum strip; `None` is the full spectrum.
    pub(crate) active: Option<&'static str>,
    /// Docked views in tab-bar order: (key, title).
    pub(crate) list: Vec<(&'static str, String)>,
    seen: Vec<(&'static str, String)>,
    /// Where the active view draws, set by the central panel each frame.
    pub(crate) rect: Option<Rect>,
    /// ✖ was clicked on this tab: its view closes on its next draw.
    pub(crate) close: Option<&'static str>,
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
}

/// The main views, always in the tab bar (key, label). Other tool views add a tab when opened.
const MAIN: &[(&str, &str)] = &[
    ("decoded", "🔍  Decoded"),
    ("aircraft", "🗺  Map"),
    ("sweep", "🛡  Sweep"),
    ("band_monitor", "📶  Monitor"),
    ("identify", "🔬  Identify"),
    #[cfg(not(target_arch = "wasm32"))]
    ("radar", "📡  Radar"),
    #[cfg(not(target_arch = "wasm32"))]
    ("transcript", "💬  Transcript"),
];

/// Views used now and then: in the Tools menu, a tab only while open.
const TOOLS: &[(&str, &str)] = &[
    ("antenna", "📐  Antenna"),
    ("schedule", "🕑  Schedule"),
    ("keys", "🔑  Decryption keys"),
    ("settings", "⚙  Settings"),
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
                    .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(10))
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
            if let Some(rect) = self.tabs.rect.filter(|_| *open && self.tabs.active == Some(key)) {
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

    /// 📻 Spectrum, the main views and any open tool views; ✖ closes a view, ⬈ pops it out.
    pub(crate) fn main_tab_bar(&mut self, ui: &mut egui::Ui) {
        let tab = |ui: &mut egui::Ui, on: bool, enabled: bool, label: &str| {
            ui.add_enabled(enabled, egui::Button::selectable(on, label))
        };
        let close = |ui: &mut egui::Ui| {
            theme::named(
                ui.add(egui::Button::new(egui::RichText::new("✖").small()).frame(false))
                    .on_hover_text("Close this view"),
                "Close tab",
            )
            .clicked()
        };
        // Wraps onto a second row rather than pushing tabs (and their ✖) off screen.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if tab(ui, self.tabs.active.is_none(), true, "📻  Spectrum")
                .on_hover_text("The full spectrum and waterfall")
                .clicked()
            {
                self.tabs.active = None;
            }
            for &(key, label) in MAIN {
                let open = self.tabs.list.iter().any(|t| t.0 == key);
                let (can, why) = self.can_open(key);
                let r = tab(ui, self.tabs.active == Some(key), open || can, label)
                    .on_disabled_hover_text(why);
                if r.clicked() {
                    if open {
                        // Clicking the tab in front again goes back to the spectrum.
                        self.tabs.active = (self.tabs.active != Some(key)).then_some(key);
                    } else {
                        self.open_view(key);
                    }
                }
                if open && close(ui) {
                    self.tabs.close = Some(key);
                }
                ui.add_space(6.0);
            }
            let mut pick = None;
            ui.menu_button("Tools ⏷", |ui| {
                for &(key, label) in TOOLS {
                    if ui.button(label).clicked() {
                        pick = Some(key);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Antenna calculator, background schedule, decryption keys and settings");
            if let Some(key) = pick {
                if self.tabs.list.iter().any(|t| t.0 == key) {
                    self.tabs.active = Some(key);
                } else {
                    self.open_view(key);
                }
            }
            ui.add_space(6.0);
            let tools: Vec<(&'static str, String)> = self
                .tabs
                .list
                .iter()
                .filter(|t| !MAIN.iter().any(|m| m.0 == t.0))
                .cloned()
                .collect();
            if !tools.is_empty() {
                ui.separator();
            }
            for (key, title) in tools {
                if tab(ui, self.tabs.active == Some(key), true, &title).clicked() {
                    self.tabs.active = (self.tabs.active != Some(key)).then_some(key);
                }
                if close(ui) {
                    self.tabs.close = Some(key);
                }
                ui.add_space(6.0);
            }
            if let Some(key) = self.tabs.active
                && !ui.ctx().embed_viewports()
            {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("⬈  Pop out")
                        .on_hover_text("Open this view in its own window: move it to another screen, minimize or maximize it")
                        .clicked()
                    {
                        self.windows.entry(key).or_default().popped = true;
                    }
                });
            }
        });
    }

    /// Whether a main view's tab can open now, and why not.
    fn can_open(&self, key: &str) -> (bool, &'static str) {
        match key {
            "decoded" => (self.rig.dec.running.is_some(), "Start a decoder first (the Decode tab on the left)"),
            "sweep" => (self.rig.device.is_some(), "Open a radio (or the demo) first"),
            _ => (true, ""),
        }
    }

    /// Opens a main view; its tab appears (and is shown) when it next draws.
    fn open_view(&mut self, key: &str) {
        match key {
            "decoded" => self.rig.dec.show = true,
            "aircraft" => self.show_aircraft = true,
            "settings" => self.show_settings = true,
            "antenna" => self.antenna.open = true,
            "schedule" => self.schedule.open = true,
            "sweep" => self.open_sweep(),
            "band_monitor" => self.rig.sweep.monitor_open = true,
            // On the measurement when there is one, else (desktop) the database.
            #[cfg(not(target_arch = "wasm32"))]
            "identify" if self.analysis.is_none() => self.open_sigid(),
            "identify" => self.show_identify(false),
            #[cfg(not(target_arch = "wasm32"))]
            "radar" => self.radar.open = true,
            #[cfg(not(target_arch = "wasm32"))]
            "transcript" => self.transcripts.show = true,
            "keys" => self.keys.show = true,
            _ => {}
        }
    }
}
