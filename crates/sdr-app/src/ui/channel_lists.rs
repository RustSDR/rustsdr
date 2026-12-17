//! Adapter for the channel-list port: user lists are `*.jsonl` files in `<config>/channels/` on the
//! desktop and `localStorage` entries in the browser; tests keep them in memory. Also the Channels
//! view's editor: "Save as channel", edit, delete, import and export.

use crate::app::{App, fmt_hz};
use crate::ui::theme;
use eframe::egui::{self, RichText};
use sdr_ch_radio::Mode;
use sdr_ch_radio::presets::{self, ChannelStore, Entry, Preset};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The list the app edits. Later files win, so edits made here beat `imported-*.jsonl`.
pub(crate) const MINE: &str = "my-channels.jsonl";

#[derive(Default)]
pub(crate) struct UserStore {
    memory: Option<Mutex<BTreeMap<String, String>>>,
}

impl UserStore {
    /// Lists that live only as long as the app (tests must not touch the user's files).
    pub(crate) fn in_memory() -> Self {
        Self {
            memory: Some(Mutex::default()),
        }
    }

    fn read(&self, name: &str) -> String {
        self.lists()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t)
            .unwrap_or_default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn folder() -> Option<std::path::PathBuf> {
    crate::app::config_dir().map(|d| d.join("channels"))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// Prefix of the browser's localStorage keys that hold channel lists.
#[cfg(target_arch = "wasm32")]
const KEY: &str = "rustsdr.channels/";

impl ChannelStore for UserStore {
    fn lists(&self) -> Vec<(String, String)> {
        if let Some(m) = &self.memory {
            return m.lock().unwrap().clone().into_iter().collect();
        }
        #[cfg(target_arch = "wasm32")]
        {
            let Some(s) = local_storage() else {
                return Vec::new();
            };
            let mut out: Vec<(String, String)> = (0..s.length().unwrap_or(0))
                .filter_map(|i| s.key(i).ok().flatten())
                .filter_map(|k| {
                    let name = k.strip_prefix(KEY)?.to_string();
                    Some((name, s.get_item(&k).ok()??))
                })
                .collect();
            out.sort();
            out
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = folder() else {
                return Vec::new();
            };
            let mut files: Vec<_> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                .collect();
            files.sort(); // apply in name order, so later files win
            files
                .into_iter()
                .filter_map(|p| {
                    Some((
                        p.file_name()?.to_string_lossy().into_owned(),
                        std::fs::read_to_string(&p).ok()?,
                    ))
                })
                .collect()
        }
    }

    fn save(&self, name: &str, contents: &str) -> Result<(), String> {
        if let Some(m) = &self.memory {
            m.lock().unwrap().insert(name.into(), contents.into());
            return Ok(());
        }
        #[cfg(target_arch = "wasm32")]
        {
            local_storage()
                .ok_or("this browser keeps no local storage")?
                .set_item(&format!("{KEY}{name}"), contents)
                .map_err(|_| "the browser's storage is full or blocked".to_string())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = folder().ok_or("no config folder")?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(dir.join(name), contents).map_err(|e| e.to_string())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Writes a starter file the first time, so users see the format next to the built-in list.
pub(crate) fn export_builtin(store: &UserStore) -> Result<std::path::PathBuf, String> {
    let dir = folder().ok_or("no config folder")?;
    if !dir.join(MINE).exists() {
        store.save(
            MINE,
            "// Your own channels, one JSON object per line. Lines starting with // are notes.\n\
             // mode: WFM NFM AM DSB USB LSB CW (default NFM). bandwidth_hz, squelch_db and decoder are optional.\n\
             // Same group and name as a built-in channel replaces it; \"hide\":true removes it.\n\
             // A range: \"mhz\" (or \"from_mhz\"), \"to_mhz\" and \"step_khz\".\n\
             // {\"group\":\"Airband\",\"name\":\"Copenhagen Tower\",\"mhz\":118.105,\"mode\":\"AM\",\"note\":\"EKCH\"}\n\
             // {\"group\":\"PMR446\",\"name\":\"PMR ch 1\",\"mhz\":446.00625,\"hide\":true}\n\
             // {\"group\":\"Scan\",\"name\":\"Airband\",\"mhz\":118.0,\"to_mhz\":137.0,\"step_khz\":25,\"mode\":\"AM\"}\n",
        )?;
    }
    // Saved with a name that is not loaded, so it never shadows later fixes to the built-in list.
    store.save("built-in.jsonl.txt", &presets::to_jsonl(&presets::all()))?;
    Ok(dir)
}

/// Shows a folder in the system file manager.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn reveal(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(dir).spawn();
}

/// A channel being added or edited in the Channels view.
pub(crate) struct Draft {
    /// Group and name of the channel being edited; `None` adds a new one.
    original: Option<(String, String)>,
    entry: Entry,
    mode: Mode,
    range: bool,
    to_mhz: f64,
    step_khz: f64,
    error: Option<String>,
}

impl Draft {
    pub(crate) fn of(p: &Preset, editing: bool) -> Self {
        let (to_mhz, step_khz) = p.range.map_or((p.hz / 1e6 + 1.0, 25.0), |(to, step)| {
            (to / 1e6, step / 1e3)
        });
        Self {
            original: editing.then(|| (p.group.clone(), p.name.clone())),
            entry: presets::entry(p),
            mode: p.mode,
            range: p.range.is_some(),
            to_mhz,
            step_khz,
            error: None,
        }
    }

    /// The line to save, or why it cannot be saved.
    fn finish(&self) -> Result<Entry, String> {
        let mut e = self.entry.clone();
        (e.group, e.name) = (e.group.trim().into(), e.name.trim().into());
        if e.group.is_empty() || e.name.is_empty() {
            return Err("Give the channel a name and a group".into());
        }
        e.mode = Some(presets::mode_name(self.mode).into());
        (e.to_mhz, e.step_khz) = if self.range {
            (Some(self.to_mhz), Some(self.step_khz))
        } else {
            (None, None)
        };
        let (_, bad) = presets::parse_jsonl(&serde_json::to_string(&e).map_err(|x| x.to_string())?);
        bad.first()
            .map_or(Ok(e), |b| Err(b.trim_start_matches("line 1: ").to_string()))
    }
}

/// Only letters, digits, '-' and '_' from a file name, so an import cannot pick its own path or key.
fn import_name(file: &str) -> String {
    let stem = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let stem = stem.strip_suffix(".jsonl").unwrap_or(stem);
    let clean: String = stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(60)
        .collect();
    format!(
        "imported-{}.jsonl",
        if clean.is_empty() { "list" } else { &clean }
    )
}

impl App {
    /// Built-ins plus the user's lists, and any problems with those lists.
    pub(crate) fn reload_channels(&mut self) {
        let p = &mut self.channels;
        (p.all, p.problems) = presets::load(&p.store);
        p.groups = presets::groups(&p.all);
    }

    /// Writes `entry` into the app's list in place of the channel `group`/`name` (or removes it).
    /// A removed channel that still comes from the built-ins or another file gets a `hide` line.
    fn put_channel(&mut self, group: &str, name: &str, entry: Option<Entry>) -> Result<(), String> {
        let text =
            presets::edit_jsonl(&self.channels.store.read(MINE), group, name, entry.as_ref());
        self.channels.store.save(MINE, &text)?;
        let before = self
            .channels
            .all
            .iter()
            .find(|p| p.group == group && p.name == name)
            .cloned();
        self.reload_channels();
        if entry.is_none()
            && let Some(p) = before.filter(|_| {
                self.channels
                    .all
                    .iter()
                    .any(|p| p.group == group && p.name == name)
            })
        {
            let hide = Entry {
                hide: true,
                ..presets::entry(&p)
            };
            self.channels
                .store
                .save(MINE, &presets::edit_jsonl(&text, group, name, Some(&hide)))?;
            self.reload_channels();
        }
        Ok(())
    }

    /// The selected receiver as a new channel: frequency, mode, filter, squelch and its decoder.
    pub(crate) fn draft_from_receiver(&mut self) {
        let Some(c) = self.selected_channel() else {
            self.toast("Add a receiver first", true);
            return;
        };
        let hz = (self.rig.center_hz + c.offset_hz).round();
        let decoder = self
            .rig
            .dec
            .running
            .filter(|_| self.rig.dec.vfo == Some(c.id));
        let p = Preset {
            group: "Favourites".into(),
            name: format!("{} {}", fmt_hz(hz), presets::mode_name(c.settings.mode)),
            hz,
            mode: c.settings.mode,
            bandwidth_hz: c.settings.bandwidth_hz,
            note: String::new(),
            range: None,
            squelch_db: c.settings.squelch_db,
            decoder: decoder.map(Into::into),
        };
        self.channels.draft = Some(Draft::of(&p, false));
    }

    pub(crate) fn delete_channel(&mut self, p: &Preset) {
        match self.put_channel(&p.group, &p.name, None) {
            Ok(()) => self.toast(format!("Deleted {}", p.name), false),
            Err(e) => self.toast(format!("Could not save your channels: {e}"), true),
        }
    }

    /// The add/edit form, shown above the list while a channel is being edited.
    pub(crate) fn channel_editor(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &mut self.channels.draft else {
            return;
        };
        let (mut save, mut delete, mut cancel) = (false, false, false);
        ui.label(
            RichText::new(if d.original.is_some() {
                "EDIT CHANNEL"
            } else {
                "NEW CHANNEL"
            })
            .small()
            .strong()
            .color(theme::TEXT_DIM),
        );
        egui::Grid::new("channel_edit").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut d.entry.name).desired_width(f32::INFINITY));
            ui.end_row();
            ui.label("Group");
            ui.add(egui::TextEdit::singleline(&mut d.entry.group).desired_width(f32::INFINITY)).on_hover_text("A new group gets its own filter button");
            ui.end_row();
            ui.label(if d.range { "From MHz" } else { "MHz" });
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut d.entry.mhz).speed(0.001).max_decimals(6).range(0.001..=100_000.0));
                ui.checkbox(&mut d.range, "Range").on_hover_text("Many channels at once (start, stop and step), for scanning and the activity monitor");
                if d.range {
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut d.to_mhz).speed(0.001).max_decimals(6).range(0.001..=100_000.0));
                    ui.label("MHz, step");
                    ui.add(egui::DragValue::new(&mut d.step_khz).speed(0.1).max_decimals(3).range(0.001..=100_000.0));
                    ui.label("kHz");
                }
            });
            ui.end_row();
            ui.label("Mode");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("channel_mode").selected_text(presets::mode_name(d.mode)).show_ui(ui, |ui| {
                    for m in Mode::ALL {
                        ui.selectable_value(&mut d.mode, m, presets::mode_name(m));
                    }
                });
                let mut khz = d.entry.bandwidth_hz.unwrap_or(d.mode.default_bandwidth()) / 1e3;
                ui.label("Filter");
                if ui.add(egui::DragValue::new(&mut khz).speed(0.1).max_decimals(2).range(0.05..=1_000.0).suffix(" kHz")).changed() {
                    d.entry.bandwidth_hz = Some(khz * 1e3);
                }
            });
            ui.end_row();
            ui.label("Squelch");
            ui.horizontal(|ui| {
                let mut on = d.entry.squelch_db.is_some();
                if ui.checkbox(&mut on, "").on_hover_text("Mute the sound below this level").changed() {
                    d.entry.squelch_db = on.then_some(-60.0);
                }
                if let Some(sq) = &mut d.entry.squelch_db {
                    ui.add(egui::DragValue::new(sq).speed(0.5).range(-140.0..=0.0).suffix(" dB"));
                }
                if let Some(id) = d.entry.decoder.clone() {
                    let mut keep = true;
                    let title = crate::ui::decoders::def(&id).map_or(id.as_str(), |d| d.title);
                    if ui.checkbox(&mut keep, format!("Start the {title} decoder")).changed() && !keep {
                        d.entry.decoder = None;
                    }
                }
            });
            ui.end_row();
            ui.label("Note");
            ui.add(egui::TextEdit::singleline(&mut d.entry.note).desired_width(f32::INFINITY));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            save = ui
                .button("💾  Save")
                .on_hover_text("Save to your channel list")
                .clicked();
            if d.original.is_some() {
                delete = ui
                    .button("🗑  Delete")
                    .on_hover_text(
                        "Remove this channel from the list (built-in channels are hidden)",
                    )
                    .clicked();
            }
            cancel = ui.button("Cancel").clicked();
            if let Some(e) = &d.error {
                ui.colored_label(theme::WARN, e);
            }
        });
        ui.separator();
        if cancel {
            self.channels.draft = None;
        } else if delete {
            let d = self.channels.draft.take().unwrap();
            let (group, name) = d.original.unwrap();
            if let Some(p) = self
                .channels
                .all
                .iter()
                .find(|p| p.group == group && p.name == name)
                .cloned()
            {
                self.delete_channel(&p);
            }
        } else if save {
            let d = self.channels.draft.as_mut().unwrap();
            let entry = match d.finish() {
                Ok(e) => e,
                Err(e) => {
                    d.error = Some(e);
                    return;
                }
            };
            let original = d.original.clone();
            let renamed = original
                .as_ref()
                .filter(|(g, n)| (g, n) != (&entry.group, &entry.name));
            let done = renamed
                .map_or(Ok(()), |(g, n)| self.put_channel(g, n, None))
                .and_then(|_| {
                    self.put_channel(
                        &entry.group.clone(),
                        &entry.name.clone(),
                        Some(entry.clone()),
                    )
                });
            match done {
                Ok(()) => {
                    self.channels.draft = None;
                    // Show it: the list may be long.
                    self.channels.query = entry.name.clone();
                    self.channels.group = None;
                    self.toast(format!("Saved {}", entry.name), false);
                }
                Err(e) => {
                    self.channels.draft.as_mut().unwrap().error =
                        Some(format!("Could not save: {e}"))
                }
            }
        }
    }

    /// Reads a channel list file into the user's lists as `imported-<name>.jsonl`.
    pub(crate) fn import_channels(&mut self, file: &str, text: &str) {
        let (ok, bad) = presets::parse_jsonl(text);
        if ok.is_empty() {
            let why = bad
                .first()
                .map_or("it has no channel lines".to_string(), Clone::clone);
            return self.toast(format!("Nothing imported from {file}: {why}"), true);
        }
        match self.channels.store.save(&import_name(file), text) {
            Ok(()) => {
                self.reload_channels();
                let skipped = if bad.is_empty() {
                    String::new()
                } else {
                    format!(" ({} line(s) skipped)", bad.len())
                };
                self.toast(
                    format!("Imported {} channel(s) from {file}{skipped}", ok.len()),
                    false,
                );
            }
            Err(e) => self.toast(format!("Could not import {file}: {e}"), true),
        }
    }

    /// Import/export buttons: a `.jsonl` file in, the channels shown right now out.
    pub(crate) fn channel_files(&mut self, ui: &mut egui::Ui) {
        if ui
            .small_button("📥  Import…")
            .on_hover_text(
                "Add a channel list file (.jsonl, one JSON object per line, as exported here)",
            )
            .clicked()
        {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Channel list", &["jsonl"])
                .pick_file()
            {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                match std::fs::read_to_string(&path) {
                    Ok(text) => self.import_channels(&name, &text),
                    Err(e) => self.toast(format!("Could not read {}: {e}", path.display()), true),
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let (into, ctx) = (self.channels.imported.clone(), ui.ctx().clone());
                wasm_bindgen_futures::spawn_local(async move {
                    if let Some(f) = rfd::AsyncFileDialog::new()
                        .add_filter("Channel list", &["jsonl"])
                        .pick_file()
                        .await
                    {
                        let text = String::from_utf8_lossy(&f.read().await).into_owned();
                        *into.lock().unwrap() = Some((f.file_name(), text));
                        ctx.request_repaint();
                    }
                });
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let picked = self.channels.imported.lock().unwrap().take();
            if let Some((name, text)) = picked {
                self.import_channels(&name, &text);
            }
        }
        if ui
            .small_button("📤  Export…")
            .on_hover_text(
                "Save the channels shown (pick a group or search first) as a .jsonl list",
            )
            .clicked()
        {
            let p = &self.channels;
            let shown: Vec<Preset> = presets::search(&p.all, p.group.as_deref(), &p.query)
                .into_iter()
                .cloned()
                .collect();
            let text = presets::to_jsonl(&shown);
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Channel list", &["jsonl"])
                .set_file_name("channels.jsonl")
                .save_file()
            {
                match std::fs::write(&path, text) {
                    Ok(()) => self.toast(
                        format!("Saved {} channel(s) to {}", shown.len(), path.display()),
                        false,
                    ),
                    Err(e) => self.toast(format!("Could not save {}: {e}", path.display()), true),
                }
            }
            // shortcut: the browser build copies the list instead of downloading a file; add a download if users ask.
            #[cfg(target_arch = "wasm32")]
            {
                ui.ctx().copy_text(text);
                self.toast(
                    format!("Copied {} channel(s) as a .jsonl list", shown.len()),
                    false,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_cannot_choose_their_path() {
        assert_eq!(import_name("../../etc/passwd"), "imported-passwd.jsonl");
        assert_eq!(import_name("C:\\x\\My list.jsonl"), "imported-Mylist.jsonl");
        assert_eq!(import_name("..."), "imported-list.jsonl");
    }
}
