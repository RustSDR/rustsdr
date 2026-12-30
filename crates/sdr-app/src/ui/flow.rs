//! The Flowgraph tab: build a GNU Radio-style graph of DSP blocks on a canvas and run it on the
//! selected receiver, where it counts as that receiver's decoder (the `flow` channel plugin).
//! Probes draw inside their own boxes; Text out lines list on the right, with the variables'
//! live controls and the report of a GNU Radio (.grc) import.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};
use sdr_ch_flow::{BlockSpec, Control, GROUPS, Graph, KINDS, Kind, PortType, Variable, kind_of, ports};
use sdr_core::Command;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub(crate) struct FlowView {
    pub(crate) open: bool,
    graph: Graph,
    selected: Option<String>,
    /// How far the canvas is panned (drag the background).
    pan: Vec2,
    /// An edge being dragged from (block, output port).
    wire: Option<(String, usize)>,
    /// The graph the running channel has, to send changes on.
    sent: Option<Graph>,
    /// Latest `flow_probe` payload per probe block, and Text out lines (newest first).
    probes: BTreeMap<String, Value>,
    texts: VecDeque<String>,
    /// What a .grc import left out or changed.
    report: Vec<String>,
    /// IQ marked in the waterfall to run the graph on: its rate, samples and a description.
    pub(crate) marked: Option<(f64, Vec<sdr_core::Complex32>, String)>,
    /// The run over the marked IQ, off the UI thread, while it goes.
    marked_run: Option<std::sync::mpsc::Receiver<crate::engine::FlowRun>>,
}

const BOX: Vec2 = vec2(130.0, 44.0);
const PROBE_BOX: Vec2 = vec2(170.0, 110.0);
const TEXT_MAX: usize = 500;

fn port_color(t: PortType) -> Color32 {
    match t {
        PortType::Complex => *theme::ACCENT,
        PortType::Real => *theme::GOOD,
        PortType::Bytes => *theme::WARN,
        PortType::Packets => Color32::from_rgb(190, 140, 255),
    }
}

fn is_probe(k: &Kind) -> bool {
    k.group == "Probes"
}

/// A block's box on the canvas, `origin` being the canvas's top left.
fn block_rect(b: &BlockSpec, origin: Pos2) -> Rect {
    let size = if kind_of(&b.kind).is_some_and(is_probe) { PROBE_BOX } else { BOX };
    Rect::from_min_size(origin + vec2(b.pos[0], b.pos[1]), size)
}

/// A block's title: its kind's name, or for a Decoder block the decoder's.
fn block_title(b: &BlockSpec, k: &Kind) -> String {
    let plugin = b.text("plugin");
    match crate::plugins::decoder_names().iter().find(|d| d.0 == plugin) {
        Some((_, name)) if b.kind == "decoder" => name.chars().take(18).collect(),
        _ => k.name.to_string(),
    }
}

/// Where port `i` of `n` sits on the left (inputs) or right (outputs) edge.
fn port_pos(r: Rect, i: usize, n: usize, output: bool) -> Pos2 {
    let y = r.top() + r.height() * (i as f32 + 1.0) / (n as f32 + 1.0);
    pos2(if output { r.right() } else { r.left() }, y)
}

/// A variable's value as the text field shows it.
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn wire(p: &egui::Painter, a: Pos2, b: Pos2, color: Color32) {
    let dx = ((b.x - a.x).abs() / 2.0).max(30.0);
    let pts = [a, a + vec2(dx, 0.0), b - vec2(dx, 0.0), b];
    p.add(egui::epaint::CubicBezierShape::from_points_stroke(pts, false, Color32::TRANSPARENT, Stroke::new(2.0, color)));
}

impl FlowView {
    pub(crate) fn on_event(&mut self, kind: &str, p: Value) {
        let block = p["block"].as_str().unwrap_or_default().to_string();
        if kind == "flow_probe" {
            self.probes.insert(block, p);
        } else if let Some(t) = p["text"].as_str() {
            self.texts.push_front(format!("{block}: {t}"));
            self.texts.truncate(TEXT_MAX);
        }
    }

    pub(crate) fn load(&mut self, g: Graph) {
        self.graph = g;
        self.selected = None;
        self.pan = Vec2::ZERO;
        self.probes.clear();
        self.report.clear();
    }

    /// A new block of `kind` below the others, with `base` and a number as its id.
    fn add_block(&mut self, base: &str, kind: &str, params: BTreeMap<String, Value>) {
        let id = (1..).map(|n| format!("{base}{n}")).find(|id| !self.graph.blocks.iter().any(|b| &b.id == id)).unwrap_or_default();
        let y = self.graph.blocks.iter().map(|b| b.pos[1]).fold(-60.0, f32::max) + 70.0;
        self.graph.blocks.push(BlockSpec { id: id.clone(), kind: kind.into(), params, pos: [20.0, y.max(20.0)] });
        self.selected = Some(id);
    }

    fn add(&mut self, kind: &Kind) {
        self.add_block(kind.id, kind.id, BTreeMap::new());
    }

    fn delete(&mut self, id: &str) {
        self.graph.blocks.retain(|b| b.id != id);
        self.graph.edges.retain(|e| e.0 != id && e.2 != id);
        self.probes.remove(id);
        self.selected = None;
    }
}

impl App {
    pub(crate) fn flow_frame(&mut self, ctx: &egui::Context) {
        self.flow_marked_done();
        if self.running_flow() && self.flow.sent.as_ref() != Some(&self.flow.graph) && sdr_ch_flow::check(&self.flow.graph).is_ok() {
            // Live: parameters change in place, new wiring rebuilds the graph in the plugin.
            if let Some(id) = self.rig.dec.channel {
                let settings = serde_json::to_value(&self.flow.graph).unwrap_or_default();
                self.rig.engine.send(Command::SetChannelSettings { id, settings });
                self.flow.sent = Some(self.flow.graph.clone());
            }
        }
        if !self.flow.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "flow", "🔀  Flowgraph", &mut open, [1100.0, 640.0], |app, ui| app.flow_body(ui));
        if !open {
            self.flow.open = false;
        }
    }

    fn running_flow(&self) -> bool {
        self.rig.dec.running == Some("flow")
    }

    /// Runs the graph on the selected receiver, as its decoder.
    fn flow_run(&mut self) {
        if let Err(e) = sdr_ch_flow::check(&self.flow.graph) {
            self.error(format!("The flowgraph cannot run: {e}"));
            return;
        }
        self.claim_radio("flow");
        if self.rig.dec.running.is_some() {
            self.stop_decoder();
        }
        let Some(c) = self.selected_channel() else {
            self.add_vfo(0.0);
            self.toast("Added a receiver; press Run again once it appears", false);
            return;
        };
        let (vfo, offset_hz) = (c.id, c.offset_hz);
        let settings = serde_json::to_value(&self.flow.graph).unwrap_or_default();
        self.rig.engine.send(Command::AddChannel { plugin: "flow".into(), offset_hz, settings });
        let st = &mut self.rig.dec;
        (st.running, st.vfo, st.channel) = (Some("flow"), Some(vfo), None);
        self.flow.sent = Some(self.flow.graph.clone());
        self.flow.probes.clear();
        self.flow.texts.clear();
    }

    /// Runs the graph once over the marked IQ, as fast as it goes, off the UI thread (a long mark
    /// through a heavy graph takes seconds); probes and text show as from a receiver (the probes'
    /// last view of it) once it is done.
    pub(crate) fn flow_run_marked(&mut self) {
        let Some((rate, iq, _)) = &self.flow.marked else { return };
        if self.flow.graph.blocks.is_empty() {
            return self.toast("Add blocks to the graph first (or pick an example), then run it on the marked signal", true);
        }
        if let Err(e) = sdr_ch_flow::check(&self.flow.graph) {
            return self.error(format!("The flowgraph cannot run: {e}"));
        }
        let (rate, iq) = (*rate, iq.clone());
        self.flow.marked_run = Some(self.rig.engine.run_flow(&self.ctx, self.flow.graph.clone(), iq, rate));
    }

    /// Identify's "Inspect in flowgraph": a graph that takes the measured signal apart (PSK, FSK or
    /// on/off, as measured), run at once on the measured IQ when there is some.
    pub(crate) fn flow_inspect(&mut self) {
        let Some(a) = &self.analysis else { return };
        let Some(m) = &a.measurements else { return };
        let (name, g) = sdr_ch_flow::inspector(m);
        let what = format!("signal at {} ({name})", crate::app::fmt_hz(a.freq_hz));
        let iq = a.iq.as_ref().and_then(|(rate, b64)| {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
            let f = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            Some((*rate, bytes.as_chunks::<8>().0.iter().map(|c| sdr_core::Complex32::new(f(&c[..4]), f(&c[4..]))).collect::<Vec<_>>()))
        });
        self.flow.load(g);
        self.flow.open = true;
        self.go_to("flow");
        if let Some((rate, iq)) = iq {
            self.flow.marked = Some((rate, iq, what));
            self.flow_run_marked();
        } else {
            self.toast(format!("Inspector for the {what}: run it on the receiver"), false);
        }
    }

    /// Each frame: the marked run's probes and text, once it is done.
    fn flow_marked_done(&mut self) {
        let Some(rx) = &self.flow.marked_run else { return };
        let run = match rx.try_recv() {
            Ok(run) => run,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the radio worker went away".into()),
        };
        self.flow.marked_run = None;
        match run {
            Ok(events) => {
                self.flow.probes.clear();
                self.flow.texts.clear();
                for (kind, p) in events {
                    self.flow.on_event(&kind, p);
                }
                let what = self.flow.marked.as_ref().map(|m| m.2.clone()).unwrap_or_default();
                self.toast(format!("Ran the graph on the marked {what}"), false);
            }
            Err(e) => self.error(format!("The flowgraph cannot run: {e}")),
        }
    }

    fn flow_body(&mut self, ui: &mut egui::Ui) {
        let check = sdr_ch_flow::check(&self.flow.graph);
        theme::page(ui, "Flowgraph", "Wire signal blocks on a canvas and run them on a receiver.", "Pick blocks on the left, drag from an output dot to an input dot to connect them, and set each block on the right. Run on receiver makes the graph the selected receiver's decoder; changes apply while it runs.");
        ui.horizontal(|ui| {
            if self.running_flow() {
                if ui.button("⏹ Stop").clicked() {
                    self.stop_decoder();
                }
                ui.label(RichText::new("Running on the selected receiver; changes apply as you make them").color(theme::GOOD));
            } else {
                let run = ui.add_enabled(check.is_ok() && !self.flow.graph.blocks.is_empty(), super::analysis::primary("▶ Run on receiver"));
                if run.on_hover_text("Run this graph on the selected receiver, as its decoder: drag the receiver to retune it").clicked() {
                    self.flow_run();
                }
            }
            if let Some((_, _, what)) = &self.flow.marked {
                let hint = format!("Run this graph again on the marked {what}, as fast as it goes (mark another with {} in the waterfall)", super::mark::MARK_KEY);
                if self.flow.marked_run.is_some() {
                    ui.spinner();
                    ui.label(RichText::new("Running on the marked signal…").color(theme::TEXT_DIM));
                } else if ui.add_enabled(check.is_ok() && !self.running_flow(), egui::Button::new("▶ Run on marked signal")).on_hover_text(hint).clicked() {
                    self.flow_run_marked();
                }
            }
            ui.separator();
            let mut pick = None;
            ui.menu_button("Examples ⏷", |ui| {
                for (name, g) in sdr_ch_flow::examples() {
                    if ui.button(name).clicked() {
                        pick = Some(g);
                        ui.close();
                    }
                    example_note(ui, name);
                }
                ui.separator();
                ui.label(RichText::new("Decoders as flowgraphs").small().color(theme::TEXT_DIM));
                for (_, name, g) in sdr_ch_flow::decoder_graphs() {
                    if ui.button(name).on_hover_text("The decoder's signal processing as blocks, ending in its protocol block; what it decodes shows in the decoder's usual view").clicked() {
                        pick = Some(g);
                        ui.close();
                    }
                    example_note(ui, name);
                }
            });
            if let Some(g) = pick {
                self.flow.load(g);
            }
            ui.separator();
            if ui.button("📂 Open…").on_hover_text("Open a flowgraph saved as JSON").clicked() {
                self.choose_file("Flowgraph", &["json"], |app, name, bytes| match serde_json::from_slice::<Graph>(&bytes) {
                    Ok(g) => app.flow.load(g),
                    Err(e) => app.error(format!("{name} is not a flowgraph: {e}")),
                });
            }
            if ui.button("📂 Import .grc…").on_hover_text("Open a GNU Radio Companion flowgraph; a block with no match here becomes a placeholder").clicked() {
                self.choose_file("GNU Radio flowgraph", &["grc"], |app, name, bytes| match sdr_ch_flow::import_grc(&String::from_utf8_lossy(&bytes)) {
                    Ok((g, report)) => {
                        app.flow.load(g);
                        app.flow.report = report;
                    }
                    Err(e) => app.error(format!("{name}: {e}")),
                });
            }
            if ui.button("💾 Save…").on_hover_text("Save this flowgraph as JSON").clicked() {
                let bytes = serde_json::to_vec_pretty(&self.flow.graph).unwrap_or_default();
                self.save_as("flowgraph.json", &bytes);
            }
            if ui.button("🗋 New").on_hover_text("Start an empty graph").clicked() {
                self.flow.load(Graph::default());
            }
            #[cfg(not(target_arch = "wasm32"))]
            if self.flow.graph.blocks.iter().any(|b| b.kind == "radio_sink")
                && ui.add_enabled(check.is_ok(), egui::Button::new("📶 Send graph…")).on_hover_text("Open this graph in the Transmit tab: it is sent only through the transmit gate, after Enable transmit and a click on Send").clicked()
            {
                self.flow_to_transmit();
            }
        });
        if !self.running_flow() {
            let (text, color) = match &check {
                Err(e) if !self.flow.graph.blocks.is_empty() => (e.as_str(), theme::BAD),
                _ if self.flow.graph.blocks.is_empty() => ("Start from Examples, or add blocks from the list on the left.", theme::TEXT_DIM),
                _ => ("Drag from an output dot to an input dot to connect; drag the background to pan.", theme::TEXT_DIM),
            };
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        }
        ui.add_space(4.0);
        let full = ui.available_rect_before_wrap();
        let left = Rect::from_min_size(full.min, vec2(150.0, full.height()));
        let right = Rect::from_min_max(pos2(full.right() - 250.0, full.top()), full.max);
        let canvas = Rect::from_min_max(pos2(left.right() + 6.0, full.top()), pos2(right.left() - 6.0, full.bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| self.flow_palette(ui));
        ui.scope_builder(egui::UiBuilder::new().max_rect(canvas), |ui| self.flow_canvas(ui, canvas));
        ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| self.flow_params(ui));
    }

    /// Hands the graph to the Transmit tab as `flow:` a copy in the settings folder; nothing is sent.
    #[cfg(not(target_arch = "wasm32"))]
    fn flow_to_transmit(&mut self) {
        let Some(dir) = crate::app::config_dir() else { return self.error("no settings folder for the graph to transmit") };
        let path = dir.join("transmit-graph.json");
        let bytes = serde_json::to_vec_pretty(&self.flow.graph).unwrap_or_default();
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, bytes)) {
            Ok(()) => {
                self.sdr_tx.signal = format!("flow:{}", path.display());
                // The same file name with a changed graph: measure it again.
                self.sdr_tx.measured = None;
                self.go_to("sdr_tx");
            }
            Err(e) => self.error(format!("{}: {e}", path.display())),
        }
    }

    fn flow_palette(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().id_salt("flow_palette").show(ui, |ui| {
            for group in GROUPS {
                ui.label(RichText::new(*group).small().color(theme::TEXT_DIM));
                if *group == "Decoders" {
                    // Every decoder as one block, by its name.
                    for &(id, name) in crate::plugins::decoder_names() {
                        if ui.add_sized([140.0, 20.0], egui::Button::new(name).truncate()).on_hover_text(kind_of("decoder").map_or("", |k| k.help)).clicked() {
                            self.flow.add_block(id, "decoder", [("plugin".to_string(), json!(id))].into());
                        }
                    }
                    ui.add_space(2.0);
                }
                for k in KINDS.iter().filter(|k| k.group == *group && k.id != "decoder") {
                    if ui.add_sized([140.0, 20.0], egui::Button::new(k.name)).on_hover_text(k.help).clicked() {
                        self.flow.add(k);
                    }
                }
                if *group == "Sub-graph" {
                    let help = "Add a saved flowgraph as one block: its pads become the ports, its variables the parameters";
                    if ui.add_sized([140.0, 20.0], egui::Button::new("📂 Graph as block…")).on_hover_text(help).clicked() {
                        self.choose_file("Flowgraph", &["json"], |app, name, bytes| match serde_json::from_slice::<Graph>(&bytes) {
                            Ok(g) => {
                                let base: String = name.trim_end_matches(".json").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                                let params = [("graph".to_string(), serde_json::to_value(&g).unwrap_or_default())].into();
                                app.flow.add_block(if base.is_empty() { "sub" } else { &base }, "hier", params);
                            }
                            Err(e) => app.error(format!("{name} is not a flowgraph: {e}")),
                        });
                    }
                }
                ui.add_space(4.0);
            }
        });
    }

    fn flow_canvas(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let bg = ui.interact(rect, egui::Id::unique("flow_bg"), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, theme::BG);
        let f = &mut self.flow;
        if bg.clicked() {
            f.selected = None;
        }
        if bg.dragged() {
            f.pan += bg.drag_delta();
        }
        let origin = rect.min + f.pan;
        // Edges under the blocks.
        for (from, op, to, ip) in &f.graph.edges {
            let (Some(a), Some(b)) = (f.graph.blocks.iter().find(|b| &b.id == from), f.graph.blocks.iter().find(|b| &b.id == to)) else { continue };
            let (outs, ins) = (ports(a).1, ports(b).0);
            let color = outs.get(*op).map_or(*theme::BAD, |t| port_color(*t));
            wire(&painter, port_pos(block_rect(a, origin), *op, outs.len(), true), port_pos(block_rect(b, origin), *ip, ins.len(), false), color);
        }
        let mut connect: Option<(String, usize, String, usize)> = None;
        let mut disconnect = None;
        for i in 0..f.graph.blocks.len() {
            let b = &f.graph.blocks[i];
            let Some(k) = kind_of(&b.kind) else { continue };
            let (inputs, outputs) = ports(b);
            let r = block_rect(b, origin);
            let resp = ui.interact(r, egui::Id::unique(("flow_block", &b.id)), Sense::click_and_drag());
            let selected = f.selected.as_deref() == Some(b.id.as_str());
            painter.rect_filled(r, 0.0, if selected { theme::HOVER } else { theme::RAISED });
            painter.rect_stroke(r, 0.0, Stroke::new(1.0, if selected { theme::ACCENT } else { theme::BORDER }), egui::StrokeKind::Inside);
            painter.text(r.left_top() + vec2(8.0, 5.0), egui::Align2::LEFT_TOP, block_title(b, k), egui::FontId::proportional(13.0), *theme::TEXT);
            painter.text(r.left_top() + vec2(8.0, 22.0), egui::Align2::LEFT_TOP, &b.id, egui::FontId::proportional(11.0), *theme::TEXT_FAINT);
            if is_probe(k) {
                let plot = Rect::from_min_max(r.left_top() + vec2(8.0, 38.0), r.right_bottom() - vec2(8.0, 6.0));
                draw_probe(&painter, plot, f.probes.get(&b.id));
            }
            for (j, t) in inputs.iter().enumerate() {
                let p = port_pos(r, j, inputs.len(), false);
                painter.circle_filled(p, 5.0, port_color(*t));
                let pr = ui.interact(Rect::from_center_size(p, Vec2::splat(14.0)), egui::Id::unique(("flow_in", &b.id, j)), Sense::click());
                if pr.on_hover_text(format!("Input: {}. Drag a wire from an output dot to here; click to disconnect", t.help())).clicked() {
                    disconnect = Some((b.id.clone(), j));
                }
            }
            for (j, t) in outputs.iter().enumerate() {
                let p = port_pos(r, j, outputs.len(), true);
                painter.circle_filled(p, 5.0, port_color(*t));
                let pr = ui.interact(Rect::from_center_size(p, Vec2::splat(14.0)), egui::Id::unique(("flow_out", &b.id, j)), Sense::drag());
                let pr = pr.on_hover_text(format!("Output: {}. Drag from here to another block's input dot to connect", t.help()));
                if pr.drag_started() {
                    f.wire = Some((b.id.clone(), j));
                }
                if pr.dragged() && let Some(to) = pr.interact_pointer_pos() {
                    wire(&painter, p, to, port_color(*t));
                }
                if pr.drag_stopped()
                    && let Some(at) = pr.interact_pointer_pos()
                    && let Some((from, op)) = f.wire.take()
                {
                    // The input dot under the pointer, if any.
                    connect = f.graph.blocks.iter().find_map(|d| {
                        let (n, rd) = (ports(d).0.len(), block_rect(d, origin));
                        (0..n).find(|&q| port_pos(rd, q, n, false).distance(at) < 10.0).map(|q| (from.clone(), op, d.id.clone(), q))
                    });
                }
            }
            if resp.clicked() || resp.drag_started() {
                f.selected = Some(f.graph.blocks[i].id.clone());
            }
            if resp.dragged() {
                let d = resp.drag_delta();
                let b = &mut f.graph.blocks[i];
                b.pos = [(b.pos[0] + d.x).max(0.0), (b.pos[1] + d.y).max(0.0)];
            }
        }
        if let Some((to, ip)) = disconnect {
            f.graph.edges.retain(|e| !(e.2 == to && e.3 == ip));
        }
        if let Some(e) = connect {
            // A new edge replaces the one that fed that input.
            f.graph.edges.retain(|x| !(x.2 == e.2 && x.3 == e.3));
            f.graph.edges.push(e);
        }
        if let Some(id) = f.selected.clone()
            && ui.input(|i| i.key_pressed(egui::Key::Delete))
            && !ui.ctx().egui_wants_keyboard_input()
        {
            f.delete(&id);
        }
        let font = egui::FontId::proportional(14.0);
        if f.graph.blocks.is_empty() {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Pick a block on the left, or load one of the Examples", font.clone(), *theme::TEXT_DIM);
            painter.text(rect.center() + vec2(0.0, 22.0), egui::Align2::CENTER_CENTER, CONNECT_HINT, font, *theme::TEXT_FAINT);
        } else if f.graph.blocks.iter().any(|b| (0..ports(b).0.len()).any(|q| !f.graph.edges.iter().any(|e| e.2 == b.id && e.3 == q))) {
            // A block still waits for a signal on an input.
            painter.text(rect.center_bottom() - vec2(0.0, 10.0), egui::Align2::CENTER_BOTTOM, CONNECT_HINT, font, *theme::TEXT_DIM);
        }
    }

    fn flow_params(&mut self, ui: &mut egui::Ui) {
        let mut save = None;
        egui::ScrollArea::vertical().id_salt("flow_params").show(ui, |ui| {
            let f = &mut self.flow;
            let sel = f.selected.clone().and_then(|id| f.graph.blocks.iter().position(|b| b.id == id));
            match sel {
                Some(i) => {
                    let (b, vars) = (&mut f.graph.blocks[i], &f.graph.variables);
                    let Some(k) = kind_of(&b.kind) else { return };
                    theme::section(ui, k.name);
                    ui.label(RichText::new(k.help).small().color(theme::TEXT_DIM));
                    let (ins, outs) = ports(b);
                    let takes = format!("Takes: {}", ports_text(&ins, "nothing (it is a source: it makes its own signal)"));
                    let gives = format!("Gives: {}", ports_text(&outs, "nothing (it ends the graph: it shows, plays, saves or decodes)"));
                    for t in [takes, gives] {
                        ui.add(egui::Label::new(RichText::new(t).small()).wrap()).on_hover_text(port_glossary());
                    }
                    egui::Grid::new("flow_param_grid").num_columns(2).show(ui, |ui| {
                        for p in k.params {
                            ui.horizontal(|ui| {
                                ui.label(p.label);
                                ui.label(RichText::new("?").small().color(theme::TEXT_FAINT));
                            })
                            .response
                            .on_hover_text(p.help);
                            if p.text.is_some() {
                                let mut t = b.text(p.key);
                                let edit = if p.key == "code" { egui::TextEdit::multiline(&mut t).code_editor().desired_rows(6).desired_width(170.0) } else { egui::TextEdit::singleline(&mut t) };
                                if ui.add(edit).changed() {
                                    b.params.insert(p.key.into(), t.into());
                                }
                            } else if p.choices.is_empty() {
                                ui.horizontal(|ui| {
                                    let expr = matches!(b.params.get(p.key), Some(Value::String(_)));
                                    if expr {
                                        let mut t = b.text(p.key);
                                        if ui.add(egui::TextEdit::singleline(&mut t).desired_width(110.0)).on_hover_text("A variable's name, or arithmetic on the variables such as rate / 4").changed() {
                                            b.params.insert(p.key.into(), t.into());
                                        }
                                    } else {
                                        let mut v = b.num(p.key);
                                        let speed = ((p.range.1 - p.range.0) / 2000.0).max(0.01);
                                        if ui.add(egui::DragValue::new(&mut v).range(p.range.0..=p.range.1).speed(speed)).changed() {
                                            b.params.insert(p.key.into(), v.into());
                                        }
                                    }
                                    let (label, hint) = if expr {
                                        ("123", "Back to a plain number")
                                    } else {
                                        ("x=", "Set this from a variable instead of a fixed number: type a variable's name or arithmetic such as rate / 4. Add variables under Variables below; moving a variable's slider then changes this while the graph runs")
                                    };
                                    if ui.small_button(label).on_hover_text(hint).clicked() {
                                        let v = if expr { json!(p.default) } else { json!(b.num(p.key).to_string()) };
                                        b.params.insert(p.key.into(), v);
                                    }
                                });
                            } else {
                                // A choice, or a variable that holds one.
                                let cur = b.params.get(p.key).and_then(Value::as_str).map_or_else(|| p.choices[b.choice(p.key)].to_string(), str::to_string);
                                let mut pick = None;
                                egui::ComboBox::from_id_salt(("flow_choice", p.key)).selected_text(&cur).show_ui(ui, |ui| {
                                    for name in p.choices.iter().map(|c| c.to_string()).chain(vars.iter().map(|v| v.name.clone())) {
                                        if ui.selectable_label(cur == name, &name).clicked() {
                                            pick = Some(name);
                                        }
                                    }
                                });
                                if let Some(name) = pick {
                                    b.params.insert(p.key.into(), name.into());
                                }
                            }
                            ui.end_row();
                        }
                        // A sub-graph's variables are its parameters.
                        for v in b.inner().map(|g| g.variables).unwrap_or_default() {
                            ui.label(&v.name);
                            let mut t = value_text(b.params.get(&v.name).unwrap_or(&v.value));
                            if ui.text_edit_singleline(&mut t).on_hover_text("A number, or arithmetic on this graph's variables").changed() {
                                b.params.insert(v.name.clone(), t.into());
                            }
                            ui.end_row();
                        }
                    });
                    if b.kind == "fir_design" {
                        match f.probes.get(&b.id) {
                            Some(v) => draw_filter(ui, v),
                            None => {
                                ui.label(RichText::new("Run the graph to see the taps and the response at this block's rate.").small().color(theme::TEXT_DIM));
                            }
                        }
                    }
                    if b.kind == "symbol_recorder" {
                        let p = f.probes.get(&b.id);
                        let (count, length) = p.map_or((0, 0), |v| (v["count"].as_u64().unwrap_or(0), v["length"].as_u64().unwrap_or(0)));
                        ui.label(RichText::new(format!("{count} of {length} symbols recorded")).small().color(theme::TEXT_DIM));
                        if let Some(text) = p.and_then(|v| v["text"].as_str())
                            && ui.button("💾 Save symbols…").on_hover_text("The recorded symbols as text, one hex digit each").clicked()
                        {
                            save = Some(text.to_string());
                        }
                    }
                    ui.add_space(6.0);
                    let id = b.id.clone();
                    if ui.button("🗑 Delete block").on_hover_text("Also the Delete key").clicked() {
                        f.delete(&id);
                    }
                }
                None => {
                    theme::section(ui, "Block");
                    ui.label(RichText::new("Click a block to see and change its settings.").small().color(theme::TEXT_DIM))
                        .on_hover_text("Hover a parameter's name for help. While the graph runs, changes apply live.");
                }
            }
            flow_variables(ui, f);
            if !f.report.is_empty() && theme::fold(ui, "GNU Radio import", "") {
                for r in &f.report {
                    ui.add(egui::Label::new(RichText::new(r).small().color(theme::WARN)).wrap());
                }
                if ui.small_button("Clear").clicked() {
                    f.report.clear();
                }
            }
            if (!f.texts.is_empty() || f.graph.blocks.iter().any(|b| b.kind == "text_out")) && theme::fold(ui, "Text out", "") {
                if f.texts.is_empty() {
                    ui.label(RichText::new("Nothing yet").small().color(theme::TEXT_DIM));
                }
                for t in &f.texts {
                    ui.add(egui::Label::new(RichText::new(t).monospace().small()).wrap());
                }
            }
        });
        if let Some(text) = save {
            self.save_as("symbols.txt", text.as_bytes());
        }
    }
}

const CONNECT_HINT: &str = "To connect: drag from a block's output dot (right side) to another block's input dot (left side)";

/// A list of ports in words: `none` when there are none.
fn ports_text(ts: &[PortType], none: &str) -> String {
    match ts {
        [] => none.to_string(),
        [t] => t.help().to_string(),
        _ => ts.iter().enumerate().map(|(i, t)| format!("{}) {}", i + 1, t.help())).collect::<Vec<_>>().join("; "),
    }
}

/// What each kind of port carries, for the ports' hover text.
fn port_glossary() -> String {
    let lines = PortType::ALL.iter().map(|t| format!("{}: {}", t.name(), t.help()));
    std::iter::once("What flows between blocks; only dots of one colour connect.".to_string()).chain(lines).collect::<Vec<_>>().join("\n")
}

/// An Examples entry's one-line description, under its button.
fn example_note(ui: &mut egui::Ui, name: &str) {
    let about = sdr_ch_flow::example_about(name);
    if !about.is_empty() {
        ui.label(RichText::new(about).small().color(theme::TEXT_DIM));
    }
}

/// The Filter designer's report: its size and measured ripple and attenuation, the response (dB,
/// 0 Hz to half the rate) and the taps.
fn draw_filter(ui: &mut egui::Ui, v: &Value) {
    let nums = |k: &str| -> Vec<f32> { v[k].as_array().map(|a| a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect()).unwrap_or_default() };
    let (db, taps) = (nums("points"), nums("taps"));
    let (ripple, atten) = (v["ripple_db"].as_f64().unwrap_or(0.0), v["atten_db"].as_f64().unwrap_or(0.0));
    let half = v["rate"].as_f64().unwrap_or(0.0) / 2.0;
    ui.label(RichText::new(format!("{} taps · ripple {ripple:.2} dB · attenuation {atten:.1} dB", taps.len())).small());
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 120.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 0.0, theme::BG);
    // 0 dB at the top, −120 dB at the bottom, a faint line every 20 dB.
    let y = |d: f32| r.top() + r.height() * (-d.clamp(-120.0, 0.0)) / 120.0;
    for d in (1..6).map(|k| -20.0 * k as f32) {
        p.hline(r.x_range(), y(d), Stroke::new(1.0, theme::TEXT_FAINT.gamma_multiply(0.3)));
    }
    let n = (db.len().max(2) - 1) as f32;
    p.line(db.iter().enumerate().map(|(i, &d)| pos2(r.left() + r.width() * i as f32 / n, y(d))).collect(), Stroke::new(1.0, theme::GOOD));
    let font = egui::FontId::proportional(9.0);
    p.text(r.left_top(), egui::Align2::LEFT_TOP, "0 dB", font.clone(), *theme::TEXT_FAINT);
    p.text(r.left_bottom(), egui::Align2::LEFT_BOTTOM, "−120 dB", font.clone(), *theme::TEXT_FAINT);
    p.text(r.right_bottom(), egui::Align2::RIGHT_BOTTOM, format!("{:.1} kHz", half / 1e3), font, *theme::TEXT_FAINT);
    ui.label(RichText::new("Taps").small().color(theme::TEXT_DIM));
    let (r, _) = ui.allocate_exact_size(vec2(w, 60.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 0.0, theme::BG);
    let peak = taps.iter().fold(1e-9f32, |m, t| m.max(t.abs()));
    let step = r.width() / taps.len().max(1) as f32;
    for (i, t) in taps.iter().enumerate() {
        let x = r.left() + step * (i as f32 + 0.5);
        p.vline(x, r.center().y..=r.center().y - r.height() / 2.0 * t / peak, Stroke::new(1.0, theme::GOOD));
    }
}

/// The graph's variables with their live controls (slider, choice or entry): a change retunes the
/// blocks that use them while the graph runs.
fn flow_variables(ui: &mut egui::Ui, f: &mut FlowView) {
    if !theme::fold(ui, "Variables", "Named values the blocks' settings can use; a slider changes them while the graph runs") {
        return;
    }
    let mut remove = None;
    for (i, v) in f.graph.variables.iter_mut().enumerate() {
        ui.push_id(("flow_var", i), |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut v.name).desired_width(70.0)).on_hover_text("The name parameters use");
                match v.control {
                    Control::Slider => {
                        let mut x = v.value.as_f64().unwrap_or(v.min);
                        if ui.add(egui::Slider::new(&mut x, v.min..=v.max.max(v.min))).changed() {
                            v.value = json!(x);
                        }
                    }
                    Control::Choice => {
                        egui::ComboBox::from_id_salt("choice").selected_text(value_text(&v.value)).show_ui(ui, |ui| {
                            for c in v.choices.iter().filter(|c| !value_text(c).is_empty()) {
                                if ui.selectable_label(*c == v.value, value_text(c)).clicked() {
                                    v.value = c.clone();
                                }
                            }
                        });
                    }
                    Control::Entry => {
                        let mut t = value_text(&v.value);
                        if ui.add(egui::TextEdit::singleline(&mut t).desired_width(90.0)).on_hover_text("A number, text, or arithmetic on other variables").changed() {
                            v.value = t.into();
                        }
                    }
                }
                if ui.small_button("🗑").on_hover_text("Remove this variable").clicked() {
                    remove = Some(i);
                }
            });
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("control").width(70.0).selected_text(format!("{:?}", v.control)).show_ui(ui, |ui| {
                    for c in [Control::Entry, Control::Slider, Control::Choice] {
                        ui.selectable_value(&mut v.control, c, format!("{c:?}"));
                    }
                });
                match v.control {
                    Control::Slider => {
                        ui.label("from");
                        ui.add(egui::DragValue::new(&mut v.min).speed(1.0));
                        ui.label("to");
                        ui.add(egui::DragValue::new(&mut v.max).speed(1.0));
                    }
                    Control::Choice => {
                        let mut t = v.choices.iter().map(value_text).collect::<Vec<_>>().join(",");
                        if ui.add(egui::TextEdit::singleline(&mut t).desired_width(120.0)).on_hover_text("The options, commas between them").changed() {
                            v.choices = t.split(',').map(|c| c.trim().parse::<f64>().map_or_else(|_| json!(c.trim()), |x| json!(x))).collect();
                        }
                    }
                    Control::Entry => {}
                }
            });
        });
    }
    if let Some(i) = remove {
        f.graph.variables.remove(i);
    }
    if ui.button("➕ Variable").on_hover_text("A value that parameters can use; set a parameter to x= and type its name").clicked() {
        let name = (1..).map(|n| format!("var{n}")).find(|n| !f.graph.variables.iter().any(|v| &v.name == n)).unwrap_or_default();
        f.graph.variables.push(Variable { name, value: json!(0.0), max: 1.0, ..Default::default() });
    }
}

/// A probe's last update drawn into `r`: scope and spectrum as lines, constellation as dots, eye
/// as two-symbol traces on top of each other, histogram as bars, bit raster as rows of lit cells,
/// number as text, time probe as coloured traces with the trigger dashed.
pub(crate) fn draw_probe(p: &egui::Painter, r: Rect, v: Option<&Value>) {
    p.rect_filled(r, 0.0, theme::BG);
    let Some(v) = v else {
        p.text(r.center(), egui::Align2::CENTER_CENTER, "no data yet", egui::FontId::proportional(10.0), *theme::TEXT_FAINT);
        return;
    };
    let pts = v["points"].as_array().map(Vec::as_slice).unwrap_or_default();
    let nums: Vec<f32> = pts.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
    let stroke = Stroke::new(1.0, theme::GOOD);
    let line = |ys: &[f32], lo: f32, hi: f32| -> Vec<Pos2> {
        let span = (hi - lo).max(1e-9);
        let n = (ys.len().max(2) - 1) as f32;
        ys.iter().enumerate().map(|(i, y)| pos2(r.left() + r.width() * i as f32 / n, r.bottom() - r.height() * (y - lo) / span)).collect()
    };
    let peak = nums.iter().fold(1e-9f32, |m, v| m.max(v.abs()));
    match v["probe"].as_str() {
        Some("spectrum") => {
            let (lo, hi) = nums.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            p.line(line(&nums, lo, hi), stroke);
        }
        Some("constellation") => {
            let iq: Vec<(f32, f32)> = pts.iter().filter_map(|x| Some((x[0].as_f64()? as f32, x[1].as_f64()? as f32))).collect();
            let peak = iq.iter().fold(1e-9f32, |m, (i, q)| m.max(i.abs()).max(q.abs()));
            let s = r.height().min(r.width()) / 2.0 / peak;
            for (i, q) in iq {
                p.circle_filled(r.center() + vec2(i * s, -q * s), 1.0, theme::GOOD);
            }
        }
        Some("histogram") => {
            let top = nums.iter().fold(1.0f32, |m, &v| m.max(v));
            let w = r.width() / nums.len().max(1) as f32;
            for (i, &v) in nums.iter().enumerate() {
                let x = r.left() + w * i as f32;
                p.rect_filled(Rect::from_min_max(pos2(x, r.bottom() - r.height() * v / top), pos2(x + w, r.bottom())), 0.0, theme::GOOD);
            }
        }
        Some("bit_raster" | "symbols") => {
            // Bits, or symbols shaded by their value.
            let width = v["width"].as_u64().unwrap_or(64).max(1) as usize;
            let rows = nums.len().div_ceil(width).max(1);
            let cell = vec2(r.width() / width as f32, r.height() / rows as f32);
            let top = nums.iter().fold(1.0f32, |m, &b| m.max(b));
            for (i, &b) in nums.iter().enumerate() {
                if b > 0.0 {
                    let at = r.min + vec2(cell.x * (i % width) as f32, cell.y * (i / width) as f32);
                    p.rect_filled(Rect::from_min_size(at, cell), 0.0, theme::GOOD.gamma_multiply(b / top));
                }
            }
        }
        Some("time") => {
            // Each trace in its own colour on one scale, the trigger level and point dashed.
            let traces: Vec<Vec<f32>> = pts.iter().map(|t| t.as_array().map(|a| a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect()).unwrap_or_default()).collect();
            let peak = traces.iter().flatten().fold(1e-9f32, |m, v| m.max(v.abs()));
            let colors = [*theme::GOOD, *theme::ACCENT, *theme::WARN, Color32::from_rgb(190, 140, 255)];
            if v["trigger"] == "level" {
                let y = r.center().y - r.height() / 2.0 * v["level"].as_f64().unwrap_or(0.0) as f32 / peak;
                p.add(egui::Shape::dashed_line(&[pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, theme::TEXT_FAINT.gamma_multiply(0.6)), 3.0, 3.0));
            }
            if v["trigger"] != "free" {
                let n = traces.first().map_or(1, Vec::len).max(2) - 1;
                let x = r.left() + r.width() * v["pre"].as_f64().unwrap_or(0.0) as f32 / n as f32;
                p.add(egui::Shape::dashed_line(&[pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, theme::TEXT_FAINT.gamma_multiply(0.6)), 3.0, 3.0));
            }
            for (t, c) in traces.iter().zip(colors) {
                p.line(line(t, -peak, peak), Stroke::new(1.0, c));
            }
        }
        Some("number") => {
            let text = nums.first().map_or_else(String::new, |v| format!("{v}"));
            p.text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::monospace(22.0), *theme::GOOD);
        }
        Some("eye") => {
            let sps = v["sps"].as_f64().unwrap_or(1.0).max(1.0);
            let mut k = 0.0;
            while (k + 2.0 * sps) as usize <= nums.len() {
                let trace = &nums[k as usize..(k + 2.0 * sps) as usize];
                p.line(line(trace, -peak, peak), Stroke::new(1.0, theme::GOOD.gamma_multiply(0.5)));
                k += sps;
            }
        }
        _ => {
            p.line(line(&nums, -peak, peak), stroke);
        }
    }
}
