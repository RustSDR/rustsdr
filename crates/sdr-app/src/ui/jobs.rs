//! Pages the frame itself owns: the decoder list (Decode with nothing running), the Tools home and
//! the Radio page (sources and the radio's settings, opened from the source button).

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Sense, Vec2};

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
            let n = app.rigs.len();
            let sources = if n > 1 { format!("🔌 Sources ({n})") } else { "🔌 Sources".to_string() };
            theme::tabs(
                ui,
                &mut app.radio_sources,
                &[
                    (true, sources.as_str(), "The radios and recordings that are open: switch between them, close one, or add another. All of them keep receiving in the background."),
                    (false, "📡 Radio", "The radio hardware: gain, view width (sample rate), frequency correction and antenna power, and sharing it on the network."),
                ],
            );
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if app.radio_sources {
                    app.sources_section(ui);
                } else {
                    app.radio_settings(ui);
                }
            });
        });
        self.radio_open = open;
    }
}
