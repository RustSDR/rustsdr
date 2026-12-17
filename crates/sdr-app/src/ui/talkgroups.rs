//! Digital voice directory: names, priorities and lockouts for talkgroups and radios. An entry is
//! saved with the settings only when the user names, prioritises or locks one out; IDs merely
//! heard stay in the session's call list and are never written to disk. Imports DSD+ `.groups`
//! and `.radios` files. Radio IDs without a name show their RadioID.net callsign when the user
//! downloaded those lists ([`Names`]).

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Entry {
    /// As in the decoder's events: DMR, dPMR, NXDN48, NXDN96 or P25.
    pub protocol: String,
    /// Colour code, RAN or NAC of the system it was named on; `None` = any system.
    pub network: Option<u32>,
    /// A talkgroup, or a radio.
    pub group: bool,
    pub id: u32,
    pub alias: String,
    /// 1 = most important … 99; 0 = none.
    pub priority: u32,
    /// Its calls are never played.
    pub lockout: bool,
}

impl Entry {
    fn key(&self) -> (&str, Option<u32>, bool, u32) {
        (&self.protocol, self.network, self.group, self.id)
    }

    /// Worth keeping: named, prioritised or locked out.
    fn kept(&self) -> bool {
        !self.alias.trim().is_empty() || self.priority > 0 || self.lockout
    }

    fn describe(&self) -> String {
        let net = match (self.network, self.protocol.as_str()) {
            (None, _) => " · any system".to_string(),
            (Some(n), "P25") => format!(" · NAC {n:03X}"),
            (Some(n), p) if p.starts_with("NXDN") => format!(" · RAN {n}"),
            (Some(n), _) => format!(" · CC {n}"),
        };
        let what = if self.group { "talkgroup" } else { "radio" };
        format!("{}{net} · {what} {}", self.protocol, self.id)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use super::radioid::RadioId as Names;

/// The browser build has no RadioID lists.
#[cfg(target_arch = "wasm32")]
pub(crate) struct Names;

#[cfg(target_arch = "wasm32")]
impl Names {
    pub(crate) fn new(_: bool, _: &egui::Context) -> Self {
        Self
    }

    pub(crate) fn name(&self, _: &str, _: u32) -> Option<String> {
        None
    }
}

/// Session state: the entry being edited and the Directory window.
#[derive(Default)]
pub(crate) struct Talk {
    pub show: bool,
    edit: Option<Entry>,
    focused: bool,
}

impl Talk {
    /// Opens the editor for `e`.
    pub(crate) fn show_edit(&mut self, e: Entry) {
        (self.edit, self.focused) = (Some(e), false);
    }
}

/// The colour code, RAN or NAC of a call event.
fn network(p: &Value) -> Option<u32> {
    ["color_code", "ran", "nac"]
        .iter()
        .find_map(|k| p[k].as_u64())
        .and_then(|v| u32::try_from(v).ok())
}

/// The entry for one side of a call (a talkgroup when `group`, else a radio); one named on this
/// system wins over one for any system.
/// One lookup per event (naming calls as they arrive, desktop); a whole list uses an [`Index`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn find<'a>(dir: &'a [Entry], p: &Value, group: bool, id: u32) -> Option<&'a Entry> {
    let (proto, net) = (p["protocol"].as_str()?, network(p));
    dir.iter()
        .filter(|e| e.protocol == proto && e.group == group && e.id == id)
        .filter(|e| e.network.is_none_or(|n| net == Some(n)))
        .max_by_key(|e| e.network.is_some())
}

/// The directory by (protocol, talkgroup or radio, ID): built once for a whole call list, so
/// each row looks its IDs up directly instead of scanning a directory of thousands (DSD+ import).
pub(crate) struct Index<'a>(std::collections::HashMap<(&'a str, bool, u32), Vec<&'a Entry>>);

impl<'a> Index<'a> {
    pub(crate) fn new(dir: &'a [Entry]) -> Self {
        let mut m = std::collections::HashMap::<_, Vec<_>>::new();
        for e in dir {
            m.entry((e.protocol.as_str(), e.group, e.id)).or_default().push(e);
        }
        Self(m)
    }

    /// As [`find`].
    fn find(&self, p: &Value, group: bool, id: u32) -> Option<&'a Entry> {
        let (proto, net) = (p["protocol"].as_str()?, network(p));
        self.0
            .get(&(proto, group, id))?
            .iter()
            .copied()
            .filter(|e| e.network.is_none_or(|n| net == Some(n)))
            .max_by_key(|e| e.network.is_some())
    }
}

/// The user's alias, else (radios) the RadioID callsign and first name.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn name(dir: &[Entry], names: &Names, p: &Value, group: bool, id: u32) -> Option<String> {
    alias_or_name(find(dir, p, group, id), names, p, group, id)
}

fn alias_or_name(e: Option<&Entry>, names: &Names, p: &Value, group: bool, id: u32) -> Option<String> {
    let alias = e.map(|e| e.alias.trim()).filter(|a| !a.is_empty());
    alias
        .map(str::to_string)
        .or_else(|| (!group).then(|| names.name(p["protocol"].as_str()?, id)).flatten())
}

fn ids(p: &Value) -> [(bool, u32); 2] {
    let n = |k: &str| p[k].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
    [(false, n("src")), (p["call"] == "group", n("dst"))]
}

/// A call whose talkgroup or caller is locked out.
pub(crate) fn locked(dir: &Index, p: &Value) -> bool {
    ids(p).iter().any(|&(g, id)| dir.find(p, g, id).is_some_and(|e| e.lockout))
}

/// The "From › To" cell of a call: each ID with its name, clickable to edit its entry. Returns
/// the entry to edit when one was clicked.
pub(crate) fn who(ui: &mut egui::Ui, p: &Value, dir: &Index, names: &Names) -> Option<Entry> {
    if let Some(f) = p["src_call"].as_str() {
        ui.label(RichText::new(format!("{f} › {}", p["dst_call"].as_str().unwrap_or(""))).monospace());
        return None;
    }
    if p["kind"] == "control" && p["src"] == 0 {
        ui.label("");
        return None;
    }
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        for (i, (group, id)) in ids(p).into_iter().enumerate() {
            if i == 1 {
                ui.label(RichText::new("›").monospace());
            }
            let e = dir.find(p, group, id);
            let named = alias_or_name(e, names, p, group, id).map(|n| format!(" ({n})"));
            let tg = if group { "TG " } else { "" };
            let mut text = RichText::new(format!("{tg}{id}{}", named.unwrap_or_default())).monospace();
            if e.is_some_and(|e| e.lockout) {
                text = text.strikethrough().color(theme::TEXT_FAINT);
            } else if e.is_some_and(|e| e.priority > 0) {
                text = text.strong();
            }
            let tip = "Click to name it, give it a priority or lock it out";
            if ui.add(egui::Label::new(text).sense(egui::Sense::click())).on_hover_text(tip).clicked() {
                let protocol = p["protocol"].as_str().unwrap_or("").to_string();
                let new = Entry { protocol, network: network(p), group, id, ..Default::default() };
                clicked = Some(e.cloned().unwrap_or(new));
            }
        }
    });
    clicked
}

/// DSD+ protocol name → the decoder's. Trunked DMR flavours use DMR IDs.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))] // the browser build has no file import
fn protocol(dsd: &str) -> Option<&'static str> {
    Some(match dsd.to_ascii_uppercase().as_str() {
        "DMR" | "CAP+" | "CON+" | "XPT" | "TIIISTD" => "DMR",
        "DPMR" => "dPMR",
        "NEXEDGE48" => "NXDN48",
        "NEXEDGE96" => "NXDN96",
        "P25" => "P25",
        // IDAS (NXDN at either rate), D-Star and Fusion (callsigns) are not mapped.
        _ => return None,
    })
}

/// Entries from a DSD+ `.groups` file (`protocol, networkID, group, priority, override, hits,
/// timestamp, "alias"`) or `.radios` file (`protocol, networkID, group, radio, priority, …`).
/// Priority: DSD+ ranks lower numbers first like this directory; its default 50 means none,
/// override HIGH is 1, and override L/O or a negative priority is a lockout. Records with no
/// alias, priority or lockout (only "heard" counts) are skipped: they are not the user's names.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn parse_dsdplus(text: &str, radios: bool) -> Vec<Entry> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(';')) {
        let (head, alias) = match line.find('"') {
            Some(q) => (&line[..q], line[q + 1..].trim_end().trim_end_matches('"')),
            None => (line, ""),
        };
        let f: Vec<&str> = head.split(',').map(str::trim).collect();
        let at = if radios { 3 } else { 2 };
        let (Some(proto), Some(id), Some(prio)) = (
            f.first().and_then(|p| protocol(p)),
            f.get(at).and_then(|s| s.parse::<u32>().ok()),
            f.get(at + 1).and_then(|s| s.parse::<i64>().ok()),
        ) else {
            continue;
        };
        let over = f.get(at + 2).map_or(String::new(), |s| s.to_ascii_uppercase());
        // shortcut: DSD+ network IDs are system-specific (not always a colour code), so imported
        // entries apply on every system; map them per protocol if people mix systems.
        let e = Entry {
            protocol: proto.into(),
            network: None,
            group: !radios,
            id,
            alias: alias.chars().filter(|c| !c.is_control()).take(64).collect::<String>().trim().into(),
            priority: if over == "HIGH" { 1 } else if prio == 50 || prio <= 0 { 0 } else { prio.min(99) as u32 },
            lockout: over == "L/O" || prio < 0,
        };
        if e.kept() {
            out.push(e);
        }
    }
    out
}

impl App {
    /// The digital card's row: open the directory (and, natively, the repeater list).
    pub(crate) fn directory_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let n = self.prefs.talkgroups.len();
            if ui
                .button(format!("Directory ({n})"))
                .on_hover_text("Names, priorities and lockouts of talkgroups and radios. Click an ID in the call list to add one.")
                .clicked()
            {
                self.talk.show = !self.talk.show;
            }
            #[cfg(not(target_arch = "wasm32"))]
            self.repeaters_button(ui);
        });
    }

    /// Every frame: the entry editor and the Directory window.
    pub(crate) fn directory_window(&mut self, ctx: &egui::Context) {
        self.entry_editor(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.radioid_frame(ctx);
        if !self.talk.show {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "directory", "Talkgroups and radios", &mut open, [640.0, 440.0], |app, ui| {
            app.directory_body(ui)
        });
        self.talk.show = open;
    }


    fn save_entry(&mut self, e: Entry) {
        let dir = &mut self.prefs.talkgroups;
        dir.retain(|x| x.key() != e.key());
        if e.kept() {
            dir.push(e);
        }
        dir.sort_by(|a, b| (&a.protocol, !a.group, a.id).cmp(&(&b.protocol, !b.group, b.id)));
        self.resend_speech();
    }

    fn entry_editor(&mut self, ctx: &egui::Context) {
        let Some(mut e) = self.talk.edit.take() else { return };
        let existed = self.prefs.talkgroups.iter().any(|x| x.key() == e.key());
        let mut done = None;
        egui::Window::new("Directory entry")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(e.describe()).strong());
                let r = ui.add(
                    egui::TextEdit::singleline(&mut e.alias)
                        .hint_text(if e.group { "Name, e.g. Denmark" } else { "Name or callsign" })
                        .char_limit(64),
                );
                if !self.talk.focused {
                    r.request_focus();
                    self.talk.focused = true;
                }
                ui.horizontal(|ui| {
                    ui.label("Priority");
                    ui.add(egui::DragValue::new(&mut e.priority).range(0..=99)).on_hover_text(
                        "1 = most important … 99; 0 = none. With DMR slot “Current call”, the most important call on air is the one played.",
                    );
                });
                ui.checkbox(&mut e.lockout, "Locked out: never played")
                    .on_hover_text("Its calls are muted and greyed in the list, so you can unlock it here.");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        done = Some(true);
                    }
                    if existed && ui.button("Delete").on_hover_text("Remove it from the directory").clicked() {
                        (e.alias, e.priority, e.lockout) = (String::new(), 0, false);
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
        match done {
            None => self.talk.edit = Some(e),
            Some(true) => self.save_entry(e),
            Some(false) => {}
        }
    }

    fn directory_body(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Talkgroups and radios you named, prioritised or locked out; only these are saved. IDs merely heard are listed in the call list and forgotten when RustSDR closes.")
                .small()
                .color(theme::TEXT_DIM),
        );
        if ui
            .button("Import DSD+ file…")
            .on_hover_text("Names, priorities and lockouts from a DSD+ .groups or .radios file (records without any are skipped)")
            .clicked()
        {
            self.choose_file("DSD+ groups or radios", &["groups", "radios"], Self::import_dsdplus);
        }
        let (mut edit, mut delete) = (None, None);
        egui::ScrollArea::vertical().max_height(260.0).id_salt("directory").show(ui, |ui| {
            egui::Grid::new("directory").striped(true).num_columns(5).spacing([12.0, 4.0]).show(ui, |ui| {
                for h in ["Entry", "Name", "Priority", "", ""] {
                    ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
                }
                ui.end_row();
                for (i, e) in self.prefs.talkgroups.iter().enumerate() {
                    ui.label(RichText::new(e.describe()).monospace());
                    ui.label(&e.alias);
                    ui.label(if e.priority > 0 { e.priority.to_string() } else { String::new() });
                    ui.label(if e.lockout { RichText::new("locked out").color(theme::BAD) } else { RichText::new("") });
                    ui.horizontal(|ui| {
                        if ui.small_button("Edit").clicked() {
                            edit = Some(e.clone());
                        }
                        if ui.small_button("🗑").on_hover_text("Remove it").clicked() {
                            delete = Some(i);
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some(e) = edit {
            self.talk.show_edit(e);
        }
        if let Some(i) = delete {
            self.prefs.talkgroups.remove(i);
            self.resend_speech();
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.radioid_section(ui);
    }

    fn import_dsdplus(&mut self, name: String, bytes: Vec<u8>) {
        let radios = name.to_ascii_lowercase().ends_with(".radios");
        let text = String::from_utf8_lossy(&bytes);
        let new = parse_dsdplus(&text, radios);
        let n = new.len();
        // One pass, not a scan of the directory per line: a later line for the same ID wins,
        // over an earlier one and over what was there.
        let mut last = std::collections::HashMap::new();
        for (i, e) in new.iter().enumerate() {
            last.insert(e.key(), i);
        }
        self.prefs.talkgroups.retain(|x| !last.contains_key(&x.key()));
        let keep: Vec<bool> = new.iter().enumerate().map(|(i, e)| last[&e.key()] == i).collect();
        self.prefs.talkgroups.extend(new.iter().zip(keep).filter(|(_, k)| *k).map(|(e, _)| e.clone()));
        self.save_entry(Entry::default()); // sorts and sends the rules
        self.toast(format!("Imported {n} entries from {name}"), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsdplus_groups_and_radios() {
        let groups = "; protocol, networkID, group, priority, override, hits, timestamp, \"group alias\"
DMR, 1, 238, 50, Normal, 12, 2026/01/02 10:00, \"Denmark\"
DMR, 1, 91, 50, L/O, 3, 2026/01/02 10:00, \"\"
Cap+, 0, 9, 20, Normal, 1, 2026/01/02 10:00, \"Dispatch, north\"
NEXEDGE48, 5, 100, 50, HIGH, 0, 2026/01/02 10:00, \"Taxi\"
P25, 16B7E.02E, 1505, -1, Normal, 26, 2018/05/16 15:29, \"P25 user\"
DMR, 1, 777, 50, Normal, 99, 2026/01/02 10:00, \"\"
Fusion, 0, 1, 50, Normal, 0, 2026/01/02 10:00, \"skipped\"
DMR, 1, not-a-number, 50, Normal
";
        let g = parse_dsdplus(groups, false);
        let row = |e: &Entry| (e.protocol.clone(), e.id, e.alias.clone(), e.priority, e.lockout, e.group);
        assert_eq!(
            g.iter().map(row).collect::<Vec<_>>(),
            vec![
                ("DMR".into(), 238, "Denmark".into(), 0, false, true),
                ("DMR".into(), 91, "".into(), 0, true, true),
                ("DMR".into(), 9, "Dispatch, north".into(), 20, false, true),
                ("NXDN48".into(), 100, "Taxi".into(), 1, false, true),
                ("P25".into(), 1505, "P25 user".into(), 0, true, true),
            ]
        );
        assert!(g.iter().all(|e| e.network.is_none()));
        let radios = "; protocol, networkID, group, radio, priority, override, hits, timestamp, \"radio alias\"
DMR, 1, 238, 2620001, 50, Normal, 4, 2026/01/02 10:00, \"OZ1ABC Lars\"
DMR, 1, -1, 2620002, 50, Normal, 9, 2026/01/02 10:00, \"\"
";
        let r = parse_dsdplus(radios, true);
        assert_eq!(r.iter().map(row).collect::<Vec<_>>(), vec![("DMR".into(), 2620001, "OZ1ABC Lars".into(), 0, false, false)]);
    }

    #[test]
    fn lookups_prefer_this_systems_entry() {
        let e = |network, alias: &str| Entry { protocol: "DMR".into(), network, group: true, id: 238, alias: alias.into(), ..Default::default() };
        let dir = [e(None, "Any"), e(Some(1), "CC1"), Entry { lockout: true, group: false, id: 5, ..e(None, "") }];
        let call = |cc: u32, src: u32| serde_json::json!({"protocol": "DMR", "color_code": cc, "call": "group", "src": src, "dst": 238});
        assert_eq!(find(&dir, &call(1, 1), true, 238).unwrap().alias, "CC1");
        assert_eq!(find(&dir, &call(2, 1), true, 238).unwrap().alias, "Any");
        assert!(find(&dir, &call(1, 1), false, 238).is_none(), "a radio 238 is not TG 238");
        let index = Index::new(&dir);
        assert!(locked(&index, &call(1, 5)) && !locked(&index, &call(1, 6)));
        assert_eq!(index.find(&call(1, 1), true, 238).unwrap().alias, "CC1");
        assert_eq!(index.find(&call(2, 1), true, 238).unwrap().alias, "Any");
    }
}
