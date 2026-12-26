//! Workbench tab. The Analyse page (`analyse`, the default) finds and analyses every emission in
//! an IQ recording. The Aircraft Doppler page (`flyover`, desktop) finds where an audio recording
//! was made from the aircraft flyovers it caught. The Protocol page here takes a closer look at the 433/868 MHz transmissions no
//! decoder reads, at a pulse file from a Flipper Zero (.sub RAW) or URH (bit export), or at bits
//! sent from the Analyse page. Each group's messages are lined up in a table on their sync word
//! with the changing bits marked; the user sets the demodulation and builds a decoding chain,
//! marks fields and finds the checksum. What is set is kept per group. Receive only: nothing here
//! makes a signal to send. The logic is in `sdr_ch_ism::bench`.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, text::LayoutJob};
use sdr_ch_ism::bench::{self, Demod, Table, View, chain::Step, crc, fields, fields::Field};
use serde::{Deserialize, Serialize};

/// The group name used for a loaded file.
const FILE: &str = "file";
/// Rows shown at most.
const MAX_ROWS: usize = 120;

/// What the user set for one group, kept between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Setup {
    /// None: found from the newest burst.
    pub demod: Option<Demod>,
    pub chain: Vec<Step>,
    /// Sync word to line up on (bits or 0x hex); empty: found.
    pub sync: String,
    pub fields: Vec<Field>,
}

/// The tab's pages.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Page {
    #[default]
    Analyse,
    Bursts,
    Flyover,
}

#[derive(Default)]
pub(crate) struct Workbench {
    pub(crate) open: bool,
    /// Shown as Identify's Workbench tab (Advanced mode).
    pub(crate) in_identify: bool,
    pub(crate) page: Page,
    pub(crate) iq: super::iqview::IqView,
    pub(crate) an: super::analyse::Analyse,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) flyover: super::flyover::Flyover,
    /// The group shown: a "Not decoded yet" line of the 433/868 MHz decoder, or [`FILE`].
    pub(crate) group: Option<String>,
    /// A loaded file: its name, pulse trains (Flipper) or bit messages (URH), and what the decoders read.
    file: Option<Loaded>,
    view: View,
    found: Vec<crc::Found>,
    note: String,
    /// URH bits through the pulse decoders: µs per bit.
    bit_us: u32,
}

struct Loaded {
    name: String,
    pulses: Vec<Vec<u32>>,
    bits: Vec<Vec<bool>>,
    decoded: Vec<String>,
}

impl App {
    pub(crate) fn workbench_frame(&mut self, ctx: &egui::Context) {
        if !self.workbench.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "workbench", "🔧  Workbench", &mut open, [980.0, 760.0], |app, ui| app.workbench_body(ui, true));
        if !open {
            self.workbench.open = false;
        }
    }

    /// Opens the tab on a group of undecoded bursts.
    pub(crate) fn open_workbench(&mut self, group: String) {
        self.workbench.page = Page::Bursts;
        self.workbench.group = Some(group);
        self.workbench.found.clear();
        self.workbench.open = true;
        self.go_to("workbench");
    }

    fn workbench_load(&mut self, name: String, bytes: Vec<u8>) {
        let text = String::from_utf8_lossy(&bytes);
        let lower = name.to_lowercase();
        let bit_us = if self.workbench.bit_us == 0 { 100 } else { self.workbench.bit_us };
        let r = if lower.ends_with(".sub") {
            bench::import::flipper_sub(&text).map(|(_, p)| (p, Vec::new()))
        } else {
            bench::import::urh_bits(&text).map(|b| (b.iter().map(|m| bench::import::nrz_pulses(m, bit_us)).collect(), b))
        };
        match r {
            Ok((pulses, bits)) => self.workbench_pulses(name, pulses, bits),
            Err(e) => self.toast(format!("{name}: {e}"), true),
        }
    }

    /// Shows pulse trains (or URH bit messages with their pulses) as the file group of the Bursts
    /// page, with what the 433/868 MHz decoders read in them.
    pub(crate) fn workbench_pulses(&mut self, name: String, pulses: Vec<Vec<u32>>, bits: Vec<Vec<bool>>) {
        let wb = &mut self.workbench;
        let key = sdr_ch_ism::tpms::Key::new();
        let decoded = pulses
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let o = bench::import::decode(p, &key);
                let what = if o.decoded.is_empty() {
                    let close = o.guess.first().filter(|g| g.score >= 50).map_or(String::new(), |g| format!(", closest {} ({} %)", g.protocol, g.score));
                    format!("not decoded{close}")
                } else {
                    o.decoded.iter().map(|d| format!("{} {} {}", d.protocol, d.id, serde_json::Value::Object(d.values.clone()))).collect::<Vec<_>>().join(" · ")
                };
                format!("{}. {} pulses: {what}", i + 1, p.len())
            })
            .collect();
        wb.file = Some(Loaded { name, pulses, bits, decoded });
        wb.group = Some(FILE.into());
        wb.found.clear();
        wb.page = Page::Bursts;
    }

    /// The Workbench's tabs and page; `titled` on its own page (not as Identify's tab).
    pub(crate) fn workbench_body(&mut self, ui: &mut egui::Ui, titled: bool) {
        let open = !self.workbench.an.id.is_empty();
        if titled {
            theme::page(ui, "Workbench", "Look closely at recorded signals: what each emission is, what a device sends, where a recording was made.", "");
        }
        theme::tabs(
            ui,
            &mut self.workbench.page,
            &[
                (Page::Analyse, "Analyse", "Find every emission in a recording and work out what each one is"),
                (Page::Bursts, "Protocol", "Line up the messages of one device bit by bit, decode them and find their fields and checksum"),
                (Page::Flyover, "Aircraft Doppler", "Where an audio recording was made, from the propeller aircraft and helicopters it caught"),
            ],
        );
        // How the page works in one line (the empty Analyse page shows its steps large).
        match self.workbench.page {
            Page::Analyse if open => super::analyse::steps(ui, &["Open or capture a recording", "Pick a signal", "Read its card"], "Open a recording or capture a few seconds from the receiver: every emission in it is found, boxed and analysed. Pick one to see what it is, its numbers, why, its bits and who may use the band."),
            Page::Bursts => super::analyse::steps(ui, &["Pick a device's messages", "Line them up", "Find fields and checksum"], "Line up the messages of a 433/868 MHz device no decoder reads, decode their bits step by step, name the fields and find the checksum. Groups come from the 433/868 MHz decoder's \"Not decoded yet\" list, or open a pulse file."),
            _ => {}
        }
        match self.workbench.page {
            Page::Analyse => {
                egui::ScrollArea::vertical().id_salt("wb_iq").auto_shrink([false, false]).show(ui, |ui| self.analyse_body(ui));
                return;
            }
            Page::Flyover => {
                #[cfg(not(target_arch = "wasm32"))]
                egui::ScrollArea::vertical().id_salt("wb_flyover").auto_shrink([false, false]).show(ui, |ui| self.flyover_ui(ui));
                #[cfg(target_arch = "wasm32")]
                ui.label("Aircraft Doppler runs in the desktop app.");
                return;
            }
            Page::Bursts => {}
        }
        let dial = self.decoder_dial();
        // (group, pulse trains oldest first)
        let mut groups: Vec<(String, Vec<Vec<u32>>)> = Vec::new();
        for (_, r) in self.rig.dec.raw.iter().rev() {
            let k = super::decoders::raw_kind(r, dial);
            let p: Vec<u32> = r["pulses_us"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect()).unwrap_or_default();
            match groups.iter_mut().find(|g| g.0 == k) {
                Some(g) => g.1.push(p),
                None => groups.push((k, vec![p])),
            }
        }
        let mut pick_file = false;
        let mut start_ism = false;
        let has_radio = self.rig.device.is_some();
        let (wb, prefs) = (&mut self.workbench, &mut self.prefs.workbench);
        let mut changed = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let file_label = wb.file.as_ref().map_or("file".to_string(), |f| format!("📂 {}", f.name));
                let label = |g: &str| if g == FILE { file_label.clone() } else { g.to_string() };
                egui::ComboBox::from_id_salt("wb_group").width(420.0).selected_text(wb.group.as_deref().map_or("Choose a group…".to_string(), label)).show_ui(ui, |ui| {
                    for (g, b) in &groups {
                        if ui.selectable_label(wb.group.as_deref() == Some(g), format!("{g}  ·  {}×", b.len())).clicked() {
                            wb.group = Some(g.clone());
                            wb.found.clear();
                        }
                    }
                    if wb.file.is_some() && ui.selectable_label(wb.group.as_deref() == Some(FILE), label(FILE)).clicked() {
                        wb.group = Some(FILE.into());
                        wb.found.clear();
                    }
                });
                if ui.button("📂  Open pulse file…").on_hover_text("A Flipper Zero .sub RAW capture, or a URH bit export (.proto, .proto.xml, or .txt with one message per line). Read for decoding only.").clicked() {
                    pick_file = true;
                }
                if wb.bit_us == 0 {
                    wb.bit_us = 100;
                }
                if wb.file.is_some() {
                    ui.add(egui::DragValue::new(&mut wb.bit_us).range(1..=100_000).suffix(" µs/bit")).on_hover_text("URH bit files have no timing: the bit length they are given before going through the 433/868 MHz decoders. Open the file again after changing it.");
                }
            });
            if let Some(f) = wb.file.as_ref().filter(|_| wb.group.as_deref() == Some(FILE))
                && theme::fold(ui, "What the 433/868 MHz decoders read", &format!("In {}", f.name))
            {
                for l in f.decoded.iter().take(50) {
                    ui.label(RichText::new(l).small().monospace());
                }
            }
            let Some(group) = wb.group.clone() else {
                ui.add_space(8.0);
                if groups.is_empty() {
                    ui.label(RichText::new("Nothing to look at yet.").strong());
                    ui.label(RichText::new("Start the 433/868 MHz decoder and wait for a transmission it does not read, or open a pulse file.").color(theme::TEXT_DIM));
                    start_ism = ui
                        .add_enabled(has_radio, super::analysis::primary("🔍  Start the 433/868 MHz decoder"))
                        .on_hover_text("Its transmissions that no decoder reads show up in the list above, one group per kind")
                        .on_disabled_hover_text("Open a radio, or the demo radio, first")
                        .clicked();
                } else {
                    ui.label(RichText::new(format!("{} groups of messages are waiting: choose one above.", groups.len())).color(theme::TEXT_DIM));
                }
                return;
            };
            let (pulses, bit_msgs): (Vec<Vec<u32>>, Vec<Vec<bool>>) = match (&wb.file, group == FILE) {
                (Some(f), true) => (f.pulses.clone(), f.bits.clone()),
                (None, true) => return,
                _ => (groups.iter().find(|g| g.0 == group).map(|g| g.1.clone()).unwrap_or_default(), Vec::new()),
            };
            let setup = prefs.entry(group).or_default();
            let before = setup.clone();
            group_body(ui, wb, setup, &pulses, &bit_msgs);
            changed = *setup != before;
        });
        if pick_file {
            self.choose_file("Pulse files", &["sub", "proto", "xml", "txt"], |app, name, bytes| app.workbench_load(name, bytes));
        }
        if changed {
            self.save_prefs();
        }
        if start_ism {
            self.start_decoder("ism");
        }
    }
}

/// Demodulation, decoding chain, burst table, fields and checksum of one group.
fn group_body(ui: &mut egui::Ui, wb: &mut Workbench, setup: &mut Setup, pulses: &[Vec<u32>], bit_msgs: &[Vec<bool>]) {
    // Demodulation.
    let auto = pulses.last().map(|p| Demod::auto(p)).unwrap_or_default();
    let urh = !bit_msgs.is_empty();
    theme::more(ui, "demodulation and decoding steps", |ui| {
        if !urh && theme::fold(ui, "Demodulation", "How the pulse widths become bits. Found from the newest burst; change any value and it stays for this group.") {
            let mut d = setup.demod.clone().unwrap_or_else(|| auto.clone());
            ui.horizontal_wrapped(|ui| {
                use bench::Coding;
                for (c, name, tip) in [(Coding::Nrz, "NRZ", "Every mark and gap a whole number of bits"), (Coding::Pwm, "PWM", "The mark width is the bit: short 1, long 0"), (Coding::Ppm, "PPM", "The gap width is the bit: short 0, long 1")] {
                    ui.radio_value(&mut d.coding, c, name).on_hover_text(tip);
                }
                ui.separator();
                match d.coding {
                    Coding::Nrz => {
                        ui.label("Bit");
                        ui.add(egui::DragValue::new(&mut d.symbol_us).range(0.5..=100_000.0).speed(0.5).suffix(" µs").max_decimals(1));
                        ui.label(RichText::new(format!("{:.2} kbit/s", 1e3 / d.symbol_us.max(0.1))).small().color(theme::TEXT_DIM));
                        ui.label("Tolerance");
                        ui.add(egui::DragValue::new(&mut d.tolerance).range(0.05..=0.5).speed(0.01).max_decimals(2)).on_hover_text("How far from a whole number of bits a run may be before it counts as an error");
                    }
                    _ => {
                        ui.label("Short below");
                        ui.add(egui::DragValue::new(&mut d.split_us).range(1..=100_000).suffix(" µs"));
                    }
                }
                ui.label("Pause");
                ui.add(egui::DragValue::new(&mut d.pause_us).range(1..=1_000_000).suffix(" µs")).on_hover_text("A gap this long or longer ends a message");
                if setup.demod.is_some() && ui.button("Auto").on_hover_text("Back to the settings found from the newest burst").clicked() {
                    setup.demod = None;
                } else if d != auto || setup.demod.is_some() {
                    setup.demod = Some(d);
                }
            });
        }
        if theme::fold(ui, "Decoding", "Steps applied to every message in order, top first.") {
            chain_editor(ui, &mut setup.chain);
        }
    });
    let demod = setup.demod.clone().unwrap_or(auto);
    let demodulated: Vec<bench::Message> = pulses.iter().flat_map(|p| demod.demodulate(p)).collect();
    let errors: usize = demodulated.iter().map(|m| m.errors).sum();
    let mut msgs: Vec<Vec<bool>> = if urh { bit_msgs.to_vec() } else { demodulated.into_iter().map(|m| m.bits).collect() };

    // Decoding chain (edited above).
    for m in &mut msgs {
        *m = bench::chain::run(&setup.chain, m);
    }
    msgs.retain(|m| !m.is_empty());
    let skip = msgs.len().saturating_sub(MAX_ROWS);
    let msgs = &msgs[skip..];

    // Burst table.
    let found_sync = bench::auto_sync(msgs);
    let sync = bench::parse_bits(&setup.sync).or(found_sync.clone());
    let table = Table::new(msgs, sync.as_deref());
    if theme::fold(ui, "Messages", "Every message of the group, oldest first, lined up on the sync word. Columns that differ between messages are yellow: what changes is the reading or the button.") {
        ui.horizontal_wrapped(|ui| {
            ui.label("Sync");
            let hint = found_sync.as_ref().map_or("none found".to_string(), |s| format!("found: 0x{}", bench::show(&s.iter().map(|&b| Some(b)).collect::<Vec<_>>(), View::Hex)));
            ui.add(egui::TextEdit::singleline(&mut setup.sync).hint_text(hint).desired_width(160.0)).on_hover_text("Bits (0110…) or hex (0x2DD4) to line the messages up on; empty: found by itself");
            ui.separator();
            for (v, name) in [(View::Bits, "Bits"), (View::Hex, "Hex"), (View::Ascii, "ASCII")] {
                ui.radio_value(&mut wb.view, v, name);
            }
            ui.label(RichText::new(format!("{} messages{}{}", msgs.len(), if skip > 0 { format!(" (the newest {MAX_ROWS})") } else { String::new() }, if errors > 0 { format!(" · {errors} runs off the bit grid") } else { String::new() })).small().color(theme::TEXT_DIM));
        });
        if let [.., a, b] = pulses {
            ui.label(RichText::new(format!("The last two bursts: {}", bench::code_kind(a, b).text()))).on_hover_text("Press the remote's button twice: the same bits mean a fixed code; many changed bits mean it changes on every press");
        }
        burst_table(ui, &table, &setup.fields, wb.view);
    }

    // Fields.
    if theme::fold(ui, "Fields", "Name the parts of the message. Positions count bits from the table's left edge.") {
        ui.horizontal(|ui| {
            if ui.button("Find fields").on_hover_text("Preamble and sync from the lining-up, then a length byte, constant bytes (an address), the checksum (if found below) and the changing data").clicked() {
                setup.fields = fields::auto(&table, wb.found.first());
            }
            if ui.button("Add field").clicked() {
                setup.fields.push(Field::new(fields::Kind::Data, table.data_col, 8));
            }
        });
        fields_editor(ui, &mut setup.fields, &table);
    }

    // Checksum.
    if !theme::fold(ui, "Checksum", "Which check sits at the end of the messages: the bytes after the sync are tried against common CRCs, sums and XORs, or every CRC-8/16 polynomial.") {
        return;
    }
    let frames = table.frames();
    ui.horizontal_wrapped(|ui| {
        if ui.button("Try common checks").clicked() {
            wb.found = crc::known(&frames);
            wb.note = if wb.found.is_empty() { "None of the common checks fits every message.".into() } else { String::new() };
        }
        for w in [8u8, 16] {
            // shortcut: runs on the UI thread (well under a second on the desktop for CRC-16); move to a thread if it stutters.
            if ui.button(format!("Search CRC-{w}")).on_hover_text("Every polynomial, both bit and byte orders; needs three or more different messages of one length").clicked() {
                wb.found = crc::search(&frames, w);
                wb.note = if wb.found.is_empty() { format!("No CRC-{w} fits (it needs three or more different messages of one length).") } else { String::new() };
            }
        }
    });
    if !wb.note.is_empty() {
        ui.label(RichText::new(&wb.note).color(theme::TEXT_DIM));
    }
    let n = frames.iter().map(Vec::len).min().unwrap_or(0);
    for f in wb.found.iter().take(12) {
        ui.horizontal(|ui| {
            let (a, b) = f.span(n);
            ui.label(RichText::new(format!("{}{} over bytes {}–{}, check in bytes {}–{}", f.name, if f.little_endian { " (little-endian)" } else { "" }, f.start, a.saturating_sub(1), a, b.saturating_sub(1))).monospace());
            if ui.small_button("Mark as field").clicked() {
                setup.fields.retain(|x| x.kind != fields::Kind::Checksum);
                setup.fields.push(Field { name: f.name.clone(), ..Field::new(fields::Kind::Checksum, table.data_col + a * 8, (b - a) * 8) });
            }
        });
    }
}

/// One coloured monospace row: changed columns yellow, field columns tinted.
fn burst_table(ui: &mut egui::Ui, t: &Table, fields: &[Field], view: View) {
    let per = match view {
        View::Bits => 1,
        View::Hex => 4,
        View::Ascii => 8,
    };
    let font = egui::FontId::monospace(12.0);
    let tint = |c: usize| fields.iter().position(|f| (f.start..f.start + f.len).contains(&c)).map(|i| theme::VFO_COLORS[i % theme::VFO_COLORS.len()].gamma_multiply(0.25));
    egui::ScrollArea::horizontal().id_salt("wb_table").show(ui, |ui| {
        for row in &t.rows {
            let text = bench::show(row, view);
            let mut job = LayoutJob::default();
            for (i, ch) in text.chars().enumerate() {
                let cols = i * per..(i + 1) * per;
                let changed = cols.clone().any(|c| t.changes.get(c).copied().unwrap_or(false));
                let color = if changed { *theme::WARN } else if t.sync_col.is_some_and(|s| cols.start >= s && cols.start < t.data_col) { *theme::ACCENT } else { *theme::TEXT };
                let background = tint(cols.start).unwrap_or(Color32::TRANSPARENT);
                job.append(&ch.to_string(), 0.0, egui::TextFormat { font_id: font.clone(), color, background, ..Default::default() });
            }
            ui.add(egui::Label::new(job).extend());
        }
    });
}

fn chain_editor(ui: &mut egui::Ui, chain: &mut Vec<Step>) {
    let mut remove = None;
    for (i, s) in chain.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("{}. {}", i + 1, s.name()));
            let pattern = |ui: &mut egui::Ui, p: &mut String, hint: &str| ui.add(egui::TextEdit::singleline(p).hint_text(hint).desired_width(140.0));
            match s {
                Step::Repeat(n) => _ = ui.add(egui::DragValue::new(n).range(2..=16).suffix("×")),
                Step::CutBefore(p) | Step::CutAfter(p) => _ = pattern(ui, p, "bits or 0x hex"),
                Step::Substitute(rules) => {
                    let mut text: String = rules.iter().map(|(a, b)| format!("{a}={b}")).collect::<Vec<_>>().join(" / ");
                    if ui.add(egui::TextEdit::singleline(&mut text).hint_text("1000=0 / 1110=1").desired_width(220.0)).changed() {
                        *rules = text.split('/').filter_map(|r| r.split_once('=')).map(|(a, b)| (a.trim().to_string(), b.trim().to_string())).collect();
                    }
                }
                Step::Whiten { after, bits, taps, seed } => {
                    ui.label("after");
                    pattern(ui, after, "sync (empty: from the start)");
                    ui.label("LFSR");
                    ui.add(egui::DragValue::new(bits).range(2..=32).suffix(" bits"));
                    ui.label("taps");
                    ui.add(egui::DragValue::new(taps).hexadecimal(1, false, true));
                    ui.label("seed");
                    ui.add(egui::DragValue::new(seed).hexadecimal(1, false, true));
                }
                _ => {}
            }
            if theme::named(ui.small_button("✖"), "Remove step").on_hover_text("Remove this step").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        chain.remove(i);
    }
    egui::ComboBox::from_id_salt("wb_add_step").selected_text("Add a step…").show_ui(ui, |ui| {
        let steps = [
            Step::NrzI,
            Step::ManchesterI,
            Step::ManchesterII,
            Step::DiffManchester,
            Step::Invert,
            Step::LsbFirst,
            Step::Repeat(3),
            Step::CutBefore(String::new()),
            Step::CutAfter(String::new()),
            Step::Substitute(vec![("1000".into(), "0".into()), ("1110".into(), "1".into())]),
            Step::pn9(""),
        ];
        for s in steps {
            let label = if matches!(s, Step::Whiten { .. }) { "Data whitening (CC1101 PN9, or set your own LFSR)" } else { s.name() };
            if ui.selectable_label(false, label).clicked() {
                chain.push(s);
            }
        }
    });
}

fn fields_editor(ui: &mut egui::Ui, list: &mut Vec<Field>, t: &Table) {
    if list.is_empty() {
        return;
    }
    let mut remove = None;
    egui::Grid::new("wb_fields").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
        for h in ["", "Name", "Kind", "From bit", "Bits", "Show as", "Values (newest last)", ""] {
            ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
        }
        ui.end_row();
        let width = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        for (i, f) in list.iter_mut().enumerate() {
            ui.label(RichText::new("■").color(theme::VFO_COLORS[i % theme::VFO_COLORS.len()]));
            ui.add(egui::TextEdit::singleline(&mut f.name).desired_width(110.0));
            egui::ComboBox::from_id_salt(("wb_kind", i)).selected_text(f.kind.name()).show_ui(ui, |ui| {
                for k in fields::Kind::ALL {
                    ui.selectable_value(&mut f.kind, k, k.name());
                }
            });
            ui.add(egui::DragValue::new(&mut f.start).range(0..=width.max(1)));
            ui.add(egui::DragValue::new(&mut f.len).range(1..=256));
            egui::ComboBox::from_id_salt(("wb_show", i)).selected_text(f.show.name()).show_ui(ui, |ui| {
                for s in fields::Show::ALL {
                    ui.selectable_value(&mut f.show, s, s.name());
                }
            });
            let vals: Vec<String> = t.rows.iter().rev().take(6).rev().map(|r| f.value(r).unwrap_or_else(|| "–".into())).collect();
            ui.label(RichText::new(vals.join("  ")).monospace().small());
            if theme::named(ui.small_button("✖"), "Remove field").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = remove {
        list.remove(i);
    }
}
