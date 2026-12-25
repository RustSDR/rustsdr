//! The Decode side tab as a short catalogue (search always on top, what runs pinned, suggestions for
//! the frequency the radio is on, folding groups of one-line rows), and a page per decoder as a
//! main-area tab: its full card to use it, and its background text from `docs/decoders/<id>.md`.

use super::decoders::{DecoderDef, Search, DECODERS};
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Vec2};
use sdr_ch_radio::Mode;

/// Every decoder and signal tool the Decode tab offers.
#[derive(Clone, Copy)]
pub(crate) enum Card {
    Adsb,
    Cw,
    What,
    Activity,
    #[cfg(not(target_arch = "wasm32"))]
    Radar,
    Dec(&'static DecoderDef),
}

/// Group names, in the order shown (as in docs/decoders/README.md).
const GROUPS: &[&str] = &[
    "Aviation",
    "Marine",
    "Amateur radio",
    "Digital voice",
    "Broadcast and TV",
    "Smart home, meters and mesh radio",
    "Weather and satellites",
    "Pagers and tones",
    "Drones",
    "Mobile networks",
    "Tools",
];

/// Background text per decoder id; a decoder without one shows its short description.
const DOCS: &[(&str, &str)] = &[
    ("acars", include_str!("../../../../docs/decoders/acars.md")),
    ("hfdl", include_str!("../../../../docs/decoders/hfdl.md")),
    ("uat", include_str!("../../../../docs/decoders/uat.md")),
    ("activity", include_str!("../../../../docs/decoders/activity.md")),
    ("adsb", include_str!("../../../../docs/decoders/adsb.md")),
    ("ais", include_str!("../../../../docs/decoders/ais.md")),
    ("analysis", include_str!("../../../../docs/decoders/analysis.md")),
    ("aprs", include_str!("../../../../docs/decoders/aprs.md")),
    ("atv", include_str!("../../../../docs/decoders/atv.md")),
    ("ant", include_str!("../../../../docs/decoders/ant.md")),
    ("badger_orion", include_str!("../../../../docs/decoders/badger_orion.md")),
    ("ble_adv", include_str!("../../../../docs/decoders/ble_adv.md")),
    ("cw", include_str!("../../../../docs/decoders/cw.md")),
    ("cubesat", include_str!("../../../../docs/decoders/cubesat.md")),
    ("dab", include_str!("../../../../docs/decoders/dab.md")),
    ("dect", include_str!("../../../../docs/decoders/dect.md")),
    ("digital", include_str!("../../../../docs/decoders/digital.md")),
    ("drm", include_str!("../../../../docs/decoders/drm.md")),
    ("dsc", include_str!("../../../../docs/decoders/dsc.md")),
    ("datv", include_str!("../../../../docs/decoders/datv.md")),
    ("dvbt", include_str!("../../../../docs/decoders/dvbt.md")),
    ("ft8", include_str!("../../../../docs/decoders/ft8.md")),
    ("gnss", include_str!("../../../../docs/decoders/gnss.md")),
    ("gsm", include_str!("../../../../docs/decoders/gsm.md")),
    ("homeauto", include_str!("../../../../docs/decoders/homeauto.md")),
    ("ism", include_str!("../../../../docs/decoders/ism.md")),
    ("js8", include_str!("../../../../docs/decoders/js8.md")),
    ("lora", include_str!("../../../../docs/decoders/lora.md")),
    ("navtex", include_str!("../../../../docs/decoders/navtex.md")),
    ("nrf24", include_str!("../../../../docs/decoders/nrf24.md")),
    ("pager", include_str!("../../../../docs/decoders/pager.md")),
    ("radar", include_str!("../../../../docs/decoders/radar.md")),
    ("remote_id", include_str!("../../../../docs/decoders/remote_id.md")),
    ("droneid", include_str!("../../../../docs/decoders/remote_id.md")),
    ("psk", include_str!("../../../../docs/decoders/psk.md")),
    ("rtty", include_str!("../../../../docs/decoders/rtty.md")),
    ("skimmer", include_str!("../../../../docs/decoders/skimmer.md")),
    ("sonde", include_str!("../../../../docs/decoders/sonde.md")),
    ("sarsat", include_str!("../../../../docs/decoders/sarsat.md")),
    ("iridium", include_str!("../../../../docs/decoders/iridium.md")),
    ("vor", include_str!("../../../../docs/decoders/vor.md")),
    ("sstv", include_str!("../../../../docs/decoders/sstv.md")),
    ("stdc", include_str!("../../../../docs/decoders/stdc.md")),
    ("tetra", include_str!("../../../../docs/decoders/tetra.md")),
    ("freedv", include_str!("../../../../docs/decoders/freedv.md")),
    ("timesig", include_str!("../../../../docs/decoders/timesig.md")),
    ("tones", include_str!("../../../../docs/decoders/tones.md")),
    ("wisun", include_str!("../../../../docs/decoders/wisun.md")),
    ("wmbus", include_str!("../../../../docs/decoders/wmbus.md")),
    ("wspr", include_str!("../../../../docs/decoders/wspr.md")),
    ("wxsat", include_str!("../../../../docs/decoders/wxsat.md")),
    ("zigbee", include_str!("../../../../docs/decoders/zigbee.md")),
    ("zwave", include_str!("../../../../docs/decoders/zwave.md")),
];

/// The tab key of the decoder page.
pub(crate) const PAGE: &str = "decoder_page";

impl PartialEq for Card {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Card {
    /// All cards, sorted by title.
    pub(crate) fn all() -> Vec<Card> {
        let mut v = vec![Card::Adsb, Card::Cw, Card::What];
        v.push(Card::Activity);
        #[cfg(not(target_arch = "wasm32"))]
        v.push(Card::Radar);
        // The phone-mast measurement lives with the other ways to calibrate (Radio › Calibrate…).
        v.extend(DECODERS.iter().filter(|d| d.id != "cellscan").map(Card::Dec));
        v.sort_by_cached_key(|c| c.title().to_lowercase());
        v
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Card::Adsb => "adsb",
            Card::Cw => "cw",
            Card::What => "analysis",
            Card::Activity => "activity",
            #[cfg(not(target_arch = "wasm32"))]
            Card::Radar => "radar",
            Card::Dec(d) => d.id,
        }
    }

    /// The title without its icon.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Card::Adsb => "Aircraft (ADS-B)",
            Card::Cw => "Morse (CW)",
            Card::What => "What is this signal?",
            Card::Activity => "Band monitor",
            #[cfg(not(target_arch = "wasm32"))]
            Card::Radar => "Passive radar",
            Card::Dec(d) => d.title,
        }
    }

    fn what(self) -> &'static str {
        match self {
            Card::Adsb => "Shows planes around you on a map. Retunes this radio to 1090 MHz; an antenna made for 1090 MHz works best.",
            Card::Cw => "Turns Morse code into text in a panel at the bottom. Switches the selected receiver to CW; tune so the tone sits in the middle of the filter.",
            Card::What => "Waits for the signal under the selected receiver to come on (up to 2 minutes), records it and measures it (bandwidth, pulses, FSK tones, symbol rate). It matches it against your own signals and the Signal Identification Wiki database (downloaded once, about 300 MB) and, if set up in Settings, asks an AI model what it probably is. Save it to My signals with its recording and waterfall to classify it yourself.",
            Card::Activity => "Watches a frequency range and logs when and where signals appear, with how long they lasted. A range wider than the radio sees at once is swept, which needs the radio to itself: the spectrum and receivers pause meanwhile.",
            #[cfg(not(target_arch = "wasm32"))]
            Card::Radar => "Finds aircraft, cars and ships live by the echoes of a broadcast transmitter (FM, DAB, DVB-T). Full radar needs two receivers sharing a clock (a KrakenSDR or two RTL-SDRs); one radio can test that echoes come in. Can also play a recording. Receive only.",
            Card::Dec(d) => d.what,
        }
    }

    /// Frequencies it listens on (for "suggested for this frequency").
    fn freqs(self) -> Vec<f64> {
        match self {
            Card::Adsb => vec![1_090e6],
            Card::Dec(d) => d.bands().iter().map(|b| b.1).filter(|&f| f > 0.0).collect(),
            _ => Vec::new(),
        }
    }

    /// Words a search matches: title, description and band labels.
    fn texts(self) -> Vec<&'static str> {
        let mut t = vec![self.title(), self.what()];
        if let Card::Dec(d) = self {
            t.extend(d.bands().iter().map(|b| b.0));
        }
        t
    }

    pub(crate) fn group(self) -> &'static str {
        match self.key() {
            "adsb" | "uat" | "acars" | "hfdl" | "vor" => "Aviation",
            "ais" | "navtex" | "dsc" | "stdc" | "sarsat" => "Marine",
            "aprs" | "ft8" | "wspr" | "js8" | "rtty" | "psk" | "skimmer" | "cw" | "sstv" => "Amateur radio",
            "digital" | "tetra" | "dect" | "freedv" => "Digital voice",
            "dab" | "dvbt" | "datv" | "drm" | "atv" | "timesig" => "Broadcast and TV",
            "ism" | "zwave" | "wmbus" | "zigbee" | "ble_adv" | "nrf24" | "ant" | "badger_orion" | "homeauto" | "wisun" | "lora" => "Smart home, meters and mesh radio",
            "wxsat" | "cubesat" | "sonde" | "gnss" | "iridium" => "Weather and satellites",
            "pager" | "tones" => "Pagers and tones",
            "remote_id" | "droneid" => "Drones",
            "cellscan" | "gsm" => "Mobile networks",
            _ => "Tools",
        }
    }

    fn doc(self) -> Option<&'static str> {
        DOCS.iter().find(|d| d.0 == self.key()).map(|d| d.1)
    }
}

/// A card's description cut to its first sentence (or the part before a colon in a long one); the
/// whole text goes in the hover.
pub(crate) fn summary(text: &str) -> &str {
    let first = text.find(". ").map_or(text, |i| &text[..=i]);
    match first.find(": ") {
        Some(i) if first.len() > 140 => &first[..i],
        _ => first,
    }
}

/// The description line of a card: its first sentence, all of it on hover.
pub(crate) fn summary_label(ui: &mut egui::Ui, text: &str) {
    let r = ui.add(egui::Label::new(RichText::new(summary(text)).small().color(theme::TEXT_DIM)).wrap());
    if summary(text).len() < text.len() {
        r.on_hover_text(text);
    }
}

/// The cards the Decode list offers first in Simple mode: what most people come for.
const POPULAR: &[&str] = &["adsb", "ais", "ism", "pager", "wxsat", "sonde", "aprs", "ft8"];

/// One full card: title, what it does, a Start/Stop button and its status. Returns true when pressed.
fn simple_card(ui: &mut egui::Ui, title: &str, what: &str, on: bool, status: &str, why_not: Option<&str>) -> bool {
    let mut pressed = false;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, fill) = if on { ("Stop", theme::BAD.linear_multiply(0.6)) } else { ("Start", theme::ACCENT.linear_multiply(0.5)) };
                let btn = egui::Button::new(RichText::new(label).strong()).fill(fill).min_size(Vec2::new(64.0, 26.0));
                let tip = if on { "Stop this decoder." } else { "Start this decoder. Only one decoder runs at a time, so any other one stops." };
                let name = format!("{label} {}", title.trim_start_matches(|c: char| !c.is_alphanumeric()).trim());
                pressed = theme::named(ui.add_enabled(why_not.is_none(), btn).on_hover_text(tip).on_disabled_hover_text(why_not.unwrap_or_default()), &name).clicked();
                // The title takes what the button leaves, wrapping instead of running under it.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(title).strong().size(14.5)).wrap());
                });
            });
        });
        summary_label(ui, what);
        if on && !status.is_empty() {
            ui.label(RichText::new(status).small().color(theme::GOOD));
        }
    });
    ui.add_space(6.0);
    pressed
}

impl App {
    fn hw(&self) -> bool {
        self.rig.device.as_ref().is_some_and(|d| d.driver != "file")
    }

    pub(crate) fn card_on(&self, c: Card) -> bool {
        match c {
            Card::Adsb => self.rig.adsb.is_some() || self.rig.adsb_pending,
            Card::Cw => self.rig.channels.iter().any(|c| c.settings.mode == Mode::Cw),
            Card::What => self.show_analysis,
            // Running means using the radio now (as the status bar says), not just an open tab.
            Card::Activity => self.rig.sweep.watching() || self.activity_running(),
            #[cfg(not(target_arch = "wasm32"))]
            Card::Radar => self.radar.busy(),
            Card::Dec(d) => self.rig.dec.running == Some(d.id),
        }
    }

    /// Why it cannot start now, if it cannot.
    fn card_blocked(&self, c: Card) -> Option<&'static str> {
        let on = self.card_on(c);
        match c {
            Card::Adsb => (!self.hw()).then_some("Needs a radio (RTL-SDR or HackRF), not a recording"),
            Card::What => self.selected_channel().is_none().then_some("Add a receiver and put it on a signal first"),
            Card::Activity => (!self.hw()).then_some("Needs a radio (or the demo), not a recording"),
            Card::Dec(d) if d.id == "droneid" && !self.prefs.droneid && !on => Some("Off by default: switch DJI DroneID on in Settings › Tuning first."),
            Card::Dec(_) => (!self.hw() && !on).then_some("Needs a radio (RTL-SDR, HackRF…) or the demo radio: a recording cannot be retuned to this frequency."),
            _ => None,
        }
    }

    /// Start it (stopping any other) or stop it.
    fn card_toggle(&mut self, c: Card) {
        let on = self.card_on(c);
        match c {
            Card::Adsb => {
                if on {
                    self.stop_adsb()
                } else {
                    self.stop_decoders();
                    self.start_adsb()
                }
            }
            Card::Cw => {
                if !on {
                    self.stop_decoders();
                }
                self.toggle_cw(on);
            }
            Card::What => {
                if on {
                    self.show_analysis = false;
                } else {
                    self.stop_decoders();
                    self.start_analysis();
                }
            }
            Card::Activity => {
                if on {
                    self.stop_monitors();
                } else {
                    // Only opens the tab: its Start takes the radio and stops the others.
                    self.open_monitor();
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Card::Radar => {
                if on {
                    self.radar_stop();
                } else {
                    self.radar.open = true;
                }
            }
            Card::Dec(d) => {
                if on {
                    self.stop_decoder();
                } else {
                    self.start_decoder(d.id);
                }
            }
        }
    }

    /// A card in full: band, settings, scans, Start/Stop and its status.
    fn full_card(&mut self, ui: &mut egui::Ui, c: Card) {
        if let Card::Dec(d) = c {
            return self.decoder_card(ui, &mut Search::new(""), d);
        }
        let on = self.card_on(c);
        let status = match c {
            Card::Adsb => format!("{} aircraft · {} messages", self.rig.aircraft.len(), self.rig.adsb_messages),
            Card::Cw => {
                let wpm = self.rig.channels.iter().find(|c| c.settings.mode == Mode::Cw).map_or(0.0, |c| c.wpm);
                if wpm > 0.0 { format!("about {wpm:.0} words per minute") } else { "listening…".into() }
            }
            Card::What => String::new(),
            _ => if on { "running: see its tab".into() } else { String::new() },
        };
        let title = match c {
            Card::Adsb => "✈  Aircraft (ADS-B)",
            Card::What => "🔬  What is this signal?",
            Card::Activity => "📶  Band monitor",
            #[cfg(not(target_arch = "wasm32"))]
            Card::Radar => "📡  Passive radar",
            _ => c.title(),
        };
        if simple_card(ui, title, c.what(), on, &status, self.card_blocked(c)) {
            self.card_toggle(c);
        }
        if c == Card::Adsb && on && !self.show_aircraft && ui.button("Show the map").on_hover_text("Open the window with the aircraft map and list.").clicked() {
            self.show_map();
        }
    }

    /// One line: the name (opens its page) and Start.
    fn card_row(&mut self, ui: &mut egui::Ui, c: Card, page: Option<&str>) {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if page == Some(c.key()) {
                    ui.label(RichText::new("open").small().color(theme::TEXT_DIM));
                } else {
                    let why = self.card_blocked(c);
                    let b = ui.add_enabled(why.is_none(), egui::Button::new("Start").small()).on_hover_text("Start this decoder. Only one decoder runs at a time, so any other one stops.").on_disabled_hover_text(why.unwrap_or_default());
                    if theme::named(b, &format!("Start {}", c.title())).clicked() {
                        self.card_toggle(c);
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let r = ui.add(egui::Button::new(c.title()).frame(false).truncate()).on_hover_text(format!("{}\n\nClick to open its page: how to use it, frequencies and background.", c.what()));
                    if r.clicked() {
                        self.open_page(c);
                    }
                });
            });
        });
    }

    pub(crate) fn open_page(&mut self, c: Card) {
        self.dec_page = Some(c.key());
        self.tabs.active = Some(PAGE);
    }

    /// The running decoders: pinned above the scroll area so they stay in view, or unpinned at the
    /// top of the list so a tall card can scroll.
    pub(crate) fn decode_running(&mut self, ui: &mut egui::Ui) {
        let page = self.dec_page.filter(|_| self.tabs.active == Some(PAGE));
        let running: Vec<Card> = Card::all().into_iter().filter(|&c| self.card_on(c)).collect();
        if running.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            theme::section(ui, "Running");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let pinned = !self.running_unpinned;
                let (name, tip) = if pinned {
                    ("Unpin the running decoders", "Pinned: stays at the top while the list scrolls. Click to let it scroll with the list.")
                } else {
                    ("Pin the running decoders", "Scrolls with the list. Click to keep it at the top.")
                };
                let b = ui.add(egui::Button::selectable(pinned, RichText::new("📌").color(egui::Color32::TRANSPARENT)).frame_when_inactive(false)).on_hover_text(tip);
                // The glyph leans; pinned stands it upright (pushed in), turned about the button's centre.
                let col = if pinned { ui.visuals().selection.stroke.color } else { ui.visuals().text_color() };
                let galley = ui.painter().layout_no_wrap("📌".into(), egui::TextStyle::Button.resolve(ui.style()), col);
                let angle = if pinned { -std::f32::consts::FRAC_PI_4 } else { 0.0 };
                let pos = b.rect.center() - egui::emath::Rot2::from_angle(angle) * (galley.size() / 2.0);
                ui.painter().add(egui::epaint::TextShape::new(pos, galley, col).with_angle(angle));
                if theme::named(b, name).clicked() {
                    self.running_unpinned = pinned;
                }
            });
        });
        for c in running {
            if page == Some(c.key()) {
                ui.label(RichText::new(format!("{}: open in the tab", c.title())).color(theme::GOOD));
            } else {
                self.full_card(ui, c);
            }
        }
        ui.add_space(4.0);
    }

    /// The Decode side tab's list, under the search field and the running decoders.
    pub(crate) fn decode_catalogue(&mut self, ui: &mut egui::Ui) {
        let page = self.dec_page.filter(|_| self.tabs.active == Some(PAGE));
        let mut search = Search::new(&self.decoder_search);
        let searching = !self.decoder_search.trim().is_empty();
        let cards = Card::all();
        let running: Vec<Card> = cards.iter().copied().filter(|&c| self.card_on(c)).collect();
        let rest: Vec<Card> = cards.into_iter().filter(|c| !running.contains(c) && search.shows(&c.texts())).collect();
        let (lo, hi) = (self.rig.center_hz - self.rig.rate / 2.0, self.rig.center_hz + self.rig.rate / 2.0);
        let here = |c: &Card| self.rig.rate > 0.0 && c.freqs().iter().any(|f| (lo..=hi).contains(f));
        let (suggested, rest): (Vec<Card>, Vec<Card>) = rest.into_iter().partition(here);
        if self.running_unpinned {
            self.decode_running(ui);
        }
        if !suggested.is_empty() {
            theme::section(ui, "Suggested for this frequency");
            for c in suggested {
                self.card_row(ui, c, page);
            }
        }
        let advanced = theme::advanced();
        if !advanced && !searching {
            theme::section(ui, "Popular");
            for &k in POPULAR {
                if let Some(&c) = rest.iter().find(|c| c.key() == k) {
                    self.card_row(ui, c, page);
                }
            }
            ui.add_space(4.0);
            theme::section(ui, "Everything, by topic");
        }
        for g in GROUPS {
            let items: Vec<Card> = rest.iter().copied().filter(|c| c.group() == *g).collect();
            if items.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(RichText::new(format!("{g}  ({})", items.len())).strong())
                .id_salt(("decode-group", *g, advanced))
                .default_open(advanced)
                .open(searching.then_some(true))
                .show(ui, |ui| {
                    for c in items {
                        self.card_row(ui, c, page);
                    }
                });
        }
        if search.shown == 0 && running.is_empty() {
            ui.label(RichText::new(format!("No decoder matches \u{201c}{}\u{201d}.", self.decoder_search.trim())).strong());
            ui.label(RichText::new("Try a name (FM, aircraft, pager), a band (433, airband) or a frequency in MHz.").small().color(theme::TEXT_DIM));
        }
    }

    /// The page of the decoder last opened from the catalogue, as a main-area tab.
    pub(crate) fn decoder_page_window(&mut self, ctx: &egui::Context) {
        let Some(c) = self.dec_page.and_then(|k| Card::all().into_iter().find(|c| c.key() == k)) else {
            return;
        };
        let mut open = true;
        self.managed_window(ctx, PAGE, c.title(), &mut open, [820.0, 640.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(760.0);
                ui.heading(c.title());
                ui.label(RichText::new(c.group()).small().color(theme::TEXT_DIM));
                theme::section(ui, "Use");
                app.full_card(ui, c);
                theme::section(ui, "About");
                match c.doc() {
                    Some(text) => markdown(ui, text),
                    None => {
                        ui.add(egui::Label::new(c.what()).wrap());
                    }
                }
            });
        });
        if !open {
            self.dec_page = None;
        }
    }
}

/// Just enough Markdown for the decoder docs: `##` headings, `- ` bullets, paragraphs, `**bold**`,
/// `` `code` `` and `[text](url)` links.
fn markdown(ui: &mut egui::Ui, text: &str) {
    let mut para = String::new();
    let flush = |ui: &mut egui::Ui, para: &mut String| {
        if !para.trim().is_empty() {
            inline(ui, para.trim(), "");
            ui.add_space(4.0);
        }
        para.clear();
    };
    for line in text.lines() {
        if line.starts_with("# ") {
            continue; // the page heading already shows the title
        } else if let Some(h) = line.strip_prefix("## ") {
            flush(ui, &mut para);
            theme::section(ui, h);
        } else if let Some(b) = line.strip_prefix("- ") {
            flush(ui, &mut para);
            inline(ui, b, "•  ");
        } else if line.trim().is_empty() {
            flush(ui, &mut para);
        } else {
            para.push_str(line.trim());
            para.push(' ');
        }
    }
    flush(ui, &mut para);
}

/// One paragraph or bullet: plain text with its links clickable.
fn inline(ui: &mut egui::Ui, s: &str, lead: &str) {
    let plain = |t: &str| t.replace("**", "").replace('`', "");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if !lead.is_empty() {
            ui.label(lead);
        }
        let mut rest = s;
        while let Some(open) = rest.find('[') {
            let Some((close, url_end)) = rest[open..].find("](").and_then(|c| rest[open + c..].find(')').map(|u| (open + c, open + c + u))) else {
                break;
            };
            ui.label(plain(&rest[..open]));
            ui.hyperlink_to(plain(&rest[open + 1..close]), &rest[close + 2..url_end]);
            rest = &rest[url_end + 1..];
        }
        ui.label(plain(rest));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every card sits in a named group, has a unique key, and a doc (when it has one) is found.
    /// The AI can suggest every decoder (so it names RustSDR's own, not other programs).
    #[test]
    fn the_ai_knows_every_decoder() {
        for d in super::DECODERS {
            assert!(sdr_ai::DECODERS.contains(&d.id), "{} missing from sdr_ai::DECODERS", d.id);
        }
    }

    #[test]
    fn a_summary_is_the_first_sentence() {
        assert_eq!(summary("Ships report their position. Ships in range appear."), "Ships report their position.");
        assert_eq!(summary("One sentence only"), "One sentence only");
        let long = format!("Radio amateurs talking with FreeDV: {}. Then more.", "x".repeat(150));
        assert_eq!(summary(&long), "Radio amateurs talking with FreeDV");
        for k in POPULAR {
            assert!(Card::all().iter().any(|c| c.key() == *k), "{k} is not a card");
        }
    }

    #[test]
    fn every_card_has_a_group_and_a_unique_key() {
        let all = Card::all();
        for c in &all {
            assert!(GROUPS.contains(&c.group()), "{}", c.key());
            assert_eq!(all.iter().filter(|o| o.key() == c.key()).count(), 1, "{}", c.key());
        }
        for (id, _) in DOCS {
            assert!(all.iter().any(|c| c.key() == *id), "doc for unknown decoder {id}");
        }
        let titles: Vec<&str> = all.iter().map(|c| c.title()).collect();
        let mut sorted = titles.clone();
        sorted.sort_by_key(|t| t.to_lowercase());
        assert_eq!(titles, sorted);
    }
}
