//! Pages the frame itself owns: the decoder list (Decode with nothing running), the Tools home and
//! the Radio page (sources, the radio's settings and sharing, opened from the source button).

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Sense, Vec2};

/// The Radio page's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RadioTab {
    Sources,
    #[default]
    Settings,
    Share,
}

impl App {
    pub(crate) fn decode_frame(&mut self, ctx: &egui::Context) {
        if !self.decode_open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "decode", "🔍  Decode", &mut open, [820.0, 640.0], |app, ui| {
            ui.set_max_width(900.0);
            theme::page(ui, "Decode", "Turn signals into data: pick what you want to receive. One decoder runs at a time.", "");
            theme::search_field(ui, &mut app.decoder_search, "Search decoders: a name, band or MHz", "Search decoders");
            ui.add_space(4.0);
            app.decode_running(ui);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.decode_catalogue(ui));
        });
        self.decode_open = open;
    }

    pub(crate) fn tools_frame(&mut self, ctx: &egui::Context) {
        if !self.tools_home {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "tools", "🛠  Tools", &mut open, [820.0, 640.0], |app, ui| app.tools_body(ui));
        self.tools_home = open;
    }

    /// Every tool as a card, grouped by what you would use it for; a card opens the tool's page.
    fn tools_body(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(980.0);
            theme::page(ui, "Tools", "Measure, record, look closer and build: each tool opens on a page of its own.", "");
            let groups: Vec<&str> = super::winctl::TOOLS.iter().fold(Vec::new(), |mut g, t| {
                if !g.contains(&t.3) {
                    g.push(t.3);
                }
                g
            });
            for group in groups {
                theme::section(ui, group);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                    for &(key, label, tip, _) in super::winctl::TOOLS.iter().filter(|t| t.3 == group) {
                        let what = tip.split_once(": ").map_or(tip, |t| t.1);
                        let card = egui::Frame::new().fill(*theme::RAISED).corner_radius(6).inner_margin(12).show(ui, |ui| {
                            ui.set_width(280.0);
                            ui.set_min_height(64.0);
                            let b = ui.add(egui::Button::new(RichText::new(label).size(15.0).strong()).frame(false)).on_hover_text(tip);
                            super::catalogue::summary_label(ui, what);
                            b.clicked()
                        });
                        let whole = ui.interact(card.response.rect, egui::Id::unique(("tool-card", key)), Sense::click());
                        if card.inner || whole.clicked() {
                            self.go_to(key);
                        }
                    }
                });
            }
        });
    }

    pub(crate) fn radio_frame(&mut self, ctx: &egui::Context) {
        if !self.radio_open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "radio", "📡  Radio and sources", &mut open, [820.0, 640.0], |app, ui| {
            ui.set_max_width(760.0);
            theme::page(ui, "Radio", &format!("{}: its sources, its settings and sharing it.", app.rig.title()), "Everything about the radio itself. Listen's side panel has what you hear; this page has where it comes from.");
            let n = app.rigs.len();
            let sources = if n > 1 { format!("🔌 Sources ({n})") } else { "🔌 Sources".to_string() };
            theme::tabs(
                ui,
                &mut app.radio_tab,
                &[
                    (RadioTab::Sources, sources.as_str(), "The radios and recordings that are open: switch between them, close one, or add another. All of them keep receiving in the background."),
                    (RadioTab::Settings, "📡 Radio settings", "The radio hardware: gain, view width (sample rate), frequency correction and antenna power."),
                    (RadioTab::Share, "📤 Share", "Pass the radio or a receiver's IQ to other programs: rtl_tcp, UDP or a loopback."),
                ],
            );
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.radio_tab {
                RadioTab::Sources => app.sources_section(ui),
                RadioTab::Settings => app.radio_settings(ui),
                RadioTab::Share => app.share_tab(ui),
            });
        });
        self.radio_open = open;
    }

    #[cfg(target_arch = "wasm32")]
    fn share_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("IQ out (UDP, rtl_tcp) is desktop-only: a web page cannot open UDP or TCP sockets. A `rustsdr serve` server sends receivers' IQ over its /api/iq WebSocket instead.").color(theme::TEXT_DIM));
    }
}
