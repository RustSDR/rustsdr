//! Pages the frame itself owns: the decoder list (Decode with nothing running), the Tools home and
//! the Radio page (sources, the radio's settings and sharing, opened from the source button).

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Vec2};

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
        // What a tool has running while its page is closed, shown on its card.
        let running = |app: &App, key: &str| match key {
            "fox" => app.fox.hunt.is_some(),
            "calibrate" => app.rig.calibrate.measuring(),
            "sid" => app.sid.recording,
            "fieldstrength" => app.fieldstrength.recording,
            "schedule" => app.schedule.active.is_some(),
            "vna" => app.vna.continuous,
            "flow" => app.rig.dec.running == Some("flow"),
            #[cfg(not(target_arch = "wasm32"))]
            "sdr_tx" => app.sdr_tx.sending.is_some(),
            #[cfg(not(target_arch = "wasm32"))]
            "packet_bbs" => app.packet.running(),
            #[cfg(not(target_arch = "wasm32"))]
            "radar" => app.radar.run.is_some(),
            #[cfg(not(target_arch = "wasm32"))]
            "transcript" => std::iter::once(&app.rig).chain(app.rigs.iter().flatten()).any(|r| !r.stt.0.is_empty()),
            _ => false,
        };
        // No width cap: a row of cards is wider than one, and every heading bar must match.
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            theme::page(ui, "Tools", "Measure, record, look closer and build: pick a tool to open it.", "");
            let groups: Vec<&str> = super::winctl::TOOLS.iter().fold(Vec::new(), |mut g, t| {
                if !g.contains(&t.3) {
                    g.push(t.3);
                }
                g
            });
            for group in groups {
                if !theme::fold(ui, group, "") {
                    continue;
                }
                // Rows counted by hand: egui cannot wrap a framed card, whose width it learns only
                // after placing it, so the last card of a full row ran off the edge.
                let cards: Vec<_> = super::winctl::TOOLS.iter().filter(|t| t.3 == group).collect();
                let per_row = ((ui.available_width() + 8.0) / (280.0 + 24.0 + 8.0)).max(1.0) as usize;
                for row in cards.chunks(per_row) {
                    // Top-aligned, so the cards of a row line up.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), |ui| {
                        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                        for &&(key, label, tip, _) in row {
                            let what = tip.split_once(": ").map_or(tip, |t| t.1);
                            let what = what[..1].to_uppercase() + &what[1..];
                            let (icon, name) = label.split_once(' ').unwrap_or(("", label));
                            let on = running(self, key);
                            let frame = egui::Frame::new().fill(*theme::RAISED).inner_margin(12);
                            let card = theme::clickable(ui, frame, true, label, |ui| {
                                ui.set_width(280.0);
                                ui.set_min_height(52.0);
                                ui.horizontal(|ui| {
                                    ui.add_sized([34.0, 34.0], egui::Label::new(RichText::new(icon).size(24.0).color(*theme::ACCENT)).selectable(false));
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.add(egui::Label::new(RichText::new(name).size(15.0).strong()).selectable(false));
                                            if on {
                                                ui.label(RichText::new("• running").small().color(theme::GOOD));
                                            }
                                        });
                                        // One line; all of it on hover.
                                        ui.add(egui::Label::new(RichText::new(what).small().color(theme::TEXT_DIM)).truncate().selectable(false));
                                    });
                                });
                            });
                            if card.on_hover_text(tip).clicked() {
                                self.go_to(key);
                            }
                        }
                    });
                    ui.add_space(8.0);
                }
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
