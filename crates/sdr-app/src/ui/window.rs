//! Settings › Window: the theme, the size of everything, receiver colours, keys, named
//! configurations, the panel layout and a check for a newer release. Also the keys themselves.

use super::theme::{self, Theme};
use crate::app::{App, Prefs};
use crate::platform::{Download, Got, Store};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, RichText};
use std::collections::BTreeMap;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct WindowPrefs {
    pub theme: Theme,
    /// Size of everything on screen, on top of the display's own scale.
    pub scale: f32,
    /// Receiver colours, when changed from the default.
    pub vfo_colors: Option<[[u8; 3]; 6]>,
    /// Keys changed from their defaults: action → shortcuts ("Cmd+D, Space"; empty = none).
    pub keys: BTreeMap<String, String>,
    /// The mouse wheel over the spectrum tunes by the step; with Cmd/Ctrl held it zooms.
    pub scroll_tunes: bool,
    /// Outer sizes of the side panel, the rail and the bottom panel.
    pub panels: BTreeMap<String, f32>,
    /// The side panel's tabs, by their place in the default order.
    pub side_order: Vec<usize>,
}

impl Default for WindowPrefs {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            scale: 1.0,
            vfo_colors: None,
            keys: BTreeMap::new(),
            scroll_tunes: false,
            panels: BTreeMap::new(),
            side_order: Vec::new(),
        }
    }
}

impl WindowPrefs {
    /// The saved size of panel `id`, or `default`.
    pub(crate) fn panel(&self, id: &str, default: f32) -> f32 {
        self.panels.get(id).copied().unwrap_or(default)
    }

    /// The shortcuts of `action`: the user's, or the default.
    pub(crate) fn keys_of(&self, action: &str) -> Vec<KeyboardShortcut> {
        let default = ACTIONS.iter().find(|a| a.0 == action).map_or("", |a| a.2);
        parse(self.keys.get(action).map_or(default, String::as_str))
    }

    /// The side panel's tab order: a permutation of `0..n`.
    pub(crate) fn side_order(&self, n: usize) -> Vec<usize> {
        let mut o: Vec<usize> = self.side_order.iter().copied().filter(|&i| i < n).collect();
        o.dedup();
        if o.len() != n || (0..n).any(|i| !o.contains(&i)) {
            o = (0..n).collect();
        }
        o
    }
}

/// What a key can do: (id, what it does, default keys). gqrx's keys where they do the same thing
/// (F11, F, Z, R, Delete, the mode letters, Cmd+D); C stays the channel list, so CW is Shift+C.
pub(crate) const ACTIONS: &[(&str, &str, &str)] = &[
    ("run", "Start or stop the radio", "Space, Cmd+D"),
    ("pause", "Freeze or unfreeze the picture", "P"),
    ("tune_down", "Tune down one step", "ArrowLeft"),
    ("tune_up", "Tune up one step", "ArrowRight"),
    ("zoom_in", "Zoom in", "ArrowUp, Plus, Equals"),
    ("zoom_out", "Zoom out", "ArrowDown, Minus"),
    ("mute", "Mute or unmute", "M"),
    ("help", "Help and shortcuts", "Questionmark, F1"),
    ("channels", "Presets (the channel list)", "C"),
    ("close", "Close help and settings", "Escape"),
    ("fullscreen", "Full screen", "F11"),
    ("frequency", "Type a frequency", "F"),
    ("zero", "Receiver to the middle of the view (zero offset)", "Z"),
    ("record", "Start or stop recording the sound", "R"),
    ("clear", "Clear the waterfall", "Delete"),
    ("am", "Mode AM", "A"),
    ("nfm", "Mode NFM", "N"),
    ("wfm", "Mode WFM", "W"),
    ("lsb", "Mode LSB", "S"),
    ("usb", "Mode USB", "Shift+S"),
    ("cw", "Mode CW", "Shift+C"),
];

/// "Cmd+Shift+D, F11" as shortcuts; unknown parts are left out. Cmd is Ctrl outside macOS.
pub(crate) fn parse(text: &str) -> Vec<KeyboardShortcut> {
    text.split(',')
        .filter_map(|one| {
            let parts: Vec<&str> = one.split('+').map(str::trim).collect();
            let (key, mods) = parts.split_last()?;
            let mut m = Modifiers::NONE;
            for p in mods {
                m |= match *p {
                    "Cmd" | "Ctrl" => Modifiers::COMMAND,
                    "Shift" => Modifiers::SHIFT,
                    "Alt" => Modifiers::ALT,
                    _ => return None,
                };
            }
            Some(KeyboardShortcut::new(m, Key::from_name(key)?))
        })
        .collect()
}

/// The text [`parse`] reads back.
pub(crate) fn unparse(keys: &[KeyboardShortcut]) -> String {
    keys.iter().map(|k| shortcut_text(k, false)).collect::<Vec<_>>().join(", ")
}

/// `for_people`: Ctrl or Cmd as on this computer, and the key's symbol where it has a plain one.
fn shortcut_text(k: &KeyboardShortcut, for_people: bool) -> String {
    let mut s = String::new();
    if k.modifiers.command {
        s += if !for_people || cfg!(target_os = "macos") { "Cmd+" } else { "Ctrl+" };
    }
    if k.modifiers.shift {
        s += "Shift+";
    }
    if k.modifiers.alt {
        s += "Alt+";
    }
    let sym = k.logical_key.symbol_or_name();
    s + if for_people && sym.len() == 1 { sym } else { k.logical_key.name() }
}

/// Shift is part of typing ? or + on most keyboards, so it counts only for letters and the like.
fn shift_counts(k: Key) -> bool {
    k.symbol_or_name().chars().all(char::is_alphanumeric)
}

/// `sc` was pressed (or released) this frame, with exactly its modifiers.
fn hit(i: &egui::InputState, sc: &KeyboardShortcut, released: bool) -> bool {
    let k = sc.logical_key;
    let m = i.modifiers;
    (if released { i.key_released(k) } else { i.key_pressed(k) })
        && m.command == sc.modifiers.command
        && m.alt == sc.modifiers.alt
        && (!shift_counts(k) || m.shift == sc.modifiers.shift)
}

/// Window state that is not saved.
#[derive(Default)]
pub(crate) struct WindowState {
    /// The action waiting for its new key.
    pub capture: Option<&'static str>,
    pub config_name: String,
    /// The layout was reset: panel sizes are not kept again until the next start.
    pub reset_layout: bool,
    release: Option<Download>,
    release_text: Option<(String, bool)>,
}

impl App {
    /// True when `action`'s key went down this frame. Space acts on release (Space+drag pans).
    pub(crate) fn key_hit(&self, ctx: &egui::Context, action: &str) -> bool {
        ctx.input(|i| {
            self.prefs.window.keys_of(action).iter().any(|sc| {
                let space = sc.logical_key == Key::Space && sc.modifiers.is_none();
                hit(i, sc, space)
            })
        })
    }

    /// The new keys: full screen, frequency entry, zero offset, record, clear, modes. The older ones
    /// are in `App::keyboard`.
    pub(crate) fn window_keys(&mut self, ctx: &egui::Context) {
        if self.key_hit(ctx, "fullscreen") {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
        if self.rig.device.is_none() {
            return;
        }
        if self.key_hit(ctx, "frequency") {
            super::freq::open_entry(ctx);
        }
        if self.key_hit(ctx, "clear") {
            self.rig.waterfall.clear();
        }
        if self.key_hit(ctx, "record") {
            if self.rig.rec.is_recording() {
                self.stop_recording(None);
            } else {
                self.start_recording(super::record::Kind::Sound);
            }
        }
        let Some(c) = self.selected_channel() else { return };
        let (id, mut s) = (c.id, c.settings.clone());
        if self.key_hit(ctx, "zero") {
            self.set_offset(id, 0.0);
        }
        use sdr_ch_radio::Mode;
        for (action, m) in [("am", Mode::Am), ("nfm", Mode::Nfm), ("wfm", Mode::Wfm), ("lsb", Mode::Lsb), ("usb", Mode::Usb), ("cw", Mode::Cw)] {
            if self.key_hit(ctx, action) && s.mode != m {
                // As the mode buttons: a typical filter and step.
                s.mode = m;
                s.bandwidth_hz = m.default_bandwidth();
                self.rig.step_hz = crate::app::mode_info(m).3;
                self.send_settings(id, s.clone());
            }
        }
    }

    /// Sets the size of everything as the Settings slider does (for UI tests).
    #[doc(hidden)]
    pub fn set_ui_scale(&mut self, scale: f32) {
        self.prefs.window.scale = scale;
        self.apply_window();
    }

    /// The theme's name and the panel colour in use (for UI tests).
    #[doc(hidden)]
    pub fn theme_in_use(&self) -> (&'static str, Color32) {
        (theme::current_theme().name(), *theme::PANEL)
    }

    /// Remembers the size of panel `id` (as it is drawn).
    pub(crate) fn keep_panel(&mut self, id: &str, size: f32) {
        if !self.win.reset_layout {
            self.prefs.window.panels.insert(id.into(), size);
        }
    }

    /// Puts the saved theme, scale and receiver colours into effect.
    pub(crate) fn apply_window(&mut self) {
        let w = &self.prefs.window;
        theme::set_theme(&self.ctx, w.theme);
        self.ctx.set_zoom_factor(w.scale.clamp(0.5, 3.0));
        theme::set_vfo_colors(w.vfo_colors.map_or(theme::VFO_COLORS, |c| c.map(|[r, g, b]| Color32::from_rgb(r, g, b))));
        for c in &mut self.rig.channels {
            c.color = theme::vfo_color(c.id as usize - 1);
        }
    }

    pub(crate) fn window_settings(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        theme::section(ui, "Theme");
        ui.horizontal(|ui| {
            for t in Theme::ALL {
                changed |= ui.selectable_value(&mut self.prefs.window.theme, t, t.name()).on_hover_text(match t {
                    Theme::Dark => "Dark panels, light text (the default)",
                    Theme::Light => "Light panels, dark text, for bright rooms",
                    Theme::Night => "Only dim reds, so your eyes stay used to the dark at night",
                }).changed();
            }
        });

        theme::section(ui, "Size of everything");
        ui.horizontal(|ui| {
            let r = ui.add(egui::Slider::new(&mut self.prefs.window.scale, 0.5..=3.0).step_by(0.05).fixed_decimals(2).suffix("×"));
            // Apply on release: rescaling while dragging moves the slider under the pointer.
            changed |= r.drag_stopped() || (r.changed() && !r.dragged());
            r.on_hover_text("Text and controls bigger or smaller, on top of your display's own scaling: for a high-resolution screen, or to see more at once. Cmd/Ctrl with + and − change it too.");
            if ui.button("1×").on_hover_text("Back to the display's own size").clicked() {
                self.prefs.window.scale = 1.0;
                changed = true;
            }
        });

        theme::section(ui, "Receiver colours");
        ui.horizontal(|ui| {
            let mut cols = self.prefs.window.vfo_colors.unwrap_or(theme::VFO_COLORS.map(|c| [c.r(), c.g(), c.b()]));
            for (i, c) in cols.iter_mut().enumerate() {
                if ui.color_edit_button_srgb(c).on_hover_text(format!("Receiver {} (and every sixth after it)", i + 1)).changed() {
                    self.prefs.window.vfo_colors = Some(cols);
                    changed = true;
                    break;
                }
            }
            if self.prefs.window.vfo_colors.is_some() && ui.button("Default").on_hover_text("The original colours").clicked() {
                self.prefs.window.vfo_colors = None;
                changed = true;
            }
        });

        theme::section(ui, "Mouse wheel over the spectrum");
        ui.radio_value(&mut self.prefs.window.scroll_tunes, false, "Zooms").on_hover_text("Scroll to zoom around the pointer");
        ui.radio_value(&mut self.prefs.window.scroll_tunes, true, "Tunes by the step (Cmd/Ctrl + wheel zooms)").on_hover_text("Like a tuning knob: each notch moves the selected receiver one tuning step");

        theme::section_help(ui, "Keys", "Click a key to change it, then press the new one (Esc cancels). Most are gqrx's. Keys do nothing while you type in a field.");
        self.key_table(ui);

        theme::section_help(ui, "Named configurations", "Every setting under a name of your own (theme, keys, tools, radios, network), to switch between set-ups such as 'Portable' and 'Home'. Loading one reopens the radio with its settings.");
        self.configurations(ui);

        theme::section(ui, "Layout");
        ui.label(RichText::new("The panel widths and the order of the side panel's tabs (drag a tab onto another) are kept.").small().color(theme::TEXT_DIM));
        if ui.button("Reset the layout").on_hover_text("The side tabs back to their first order now, the panels to their first sizes from the next start").clicked() {
            self.win.reset_layout = true;
            self.prefs.window.panels.clear();
            self.prefs.window.side_order.clear();
        }

        theme::section(ui, "Updates");
        self.release_check(ui);

        if changed {
            self.apply_window();
            self.save_prefs();
        }
    }

    fn key_table(&mut self, ui: &mut egui::Ui) {
        if let Some(action) = self.win.capture {
            let got = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some(KeyboardShortcut::new(*modifiers, *key)),
                    _ => None,
                })
            });
            if let Some(sc) = got {
                if sc.logical_key != Key::Escape {
                    let mods = Modifiers { command: sc.modifiers.command, shift: sc.modifiers.shift && shift_counts(sc.logical_key), alt: sc.modifiers.alt, ..Modifiers::NONE };
                    self.prefs.window.keys.insert(action.into(), unparse(&[KeyboardShortcut::new(mods, sc.logical_key)]));
                }
                self.win.capture = None;
            }
        }
        // Which shortcuts more than one action has.
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for a in ACTIONS {
            for k in self.prefs.window.keys_of(a.0) {
                *seen.entry(unparse(&[k])).or_default() += 1;
            }
        }
        egui::Grid::new("keys").num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
            for &(id, what, default) in ACTIONS {
                ui.label(what);
                let keys = self.prefs.window.keys_of(id);
                let text = if self.win.capture == Some(id) {
                    "Press a key…".to_string()
                } else if keys.is_empty() {
                    "None".into()
                } else {
                    keys.iter().map(|k| shortcut_text(k, true)).collect::<Vec<_>>().join("  or  ")
                };
                let clash = keys.iter().any(|k| seen.get(&unparse(&[*k])).is_some_and(|&n| n > 1));
                let label = if clash { RichText::new(text).color(theme::WARN) } else { RichText::new(text) };
                let r = ui.add(egui::Button::new(label).min_size(egui::vec2(130.0, 0.0)));
                let r = if clash { r.on_hover_text("Another action has this key too: both happen") } else { r.on_hover_text("Click, then press the new key") };
                if r.clicked() {
                    self.win.capture = Some(id);
                }
                ui.horizontal(|ui| {
                    if self.prefs.window.keys.contains_key(id) && ui.small_button("Default").on_hover_text(format!("Back to {default}")).clicked() {
                        self.prefs.window.keys.remove(id);
                    }
                    if !keys.is_empty() && ui.small_button("None").on_hover_text("No key for this").clicked() {
                        self.prefs.window.keys.insert(id.into(), String::new());
                    }
                });
                ui.end_row();
            }
        });
    }

    fn configurations(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.win.config_name).hint_text("Name").desired_width(180.0));
            let ok = config_file(&self.win.config_name).is_some();
            if ui.add_enabled(ok, egui::Button::new("Save")).on_hover_text("Keep every setting as it is now under this name (replaces one with the same name)").on_disabled_hover_text("Type a name first").clicked() {
                let name = self.win.config_name.trim().to_string();
                match self.configuration("save", &name, false) {
                    Ok(_) => self.toast(format!("Saved the configuration {name}"), false),
                    Err(e) => self.error(e),
                }
            }
        });
        for name in self.configuration_names() {
            ui.horizontal(|ui| {
                ui.label(&name);
                if ui.small_button("Load").on_hover_text("Use these settings now").clicked() {
                    match self.configuration("load", &name, false) {
                        Ok(_) => self.toast(format!("Loaded the configuration {name}"), false),
                        Err(e) => self.error(e),
                    }
                }
                if ui.small_button("Delete").on_hover_text("Forget this configuration").clicked() {
                    _ = self.configuration("delete", &name, false);
                }
            });
        }
    }

    fn configuration_names(&self) -> Vec<String> {
        Store::user().sub("configurations").list().iter().filter_map(|f| f.strip_suffix(".json").map(str::to_string)).collect()
    }

    /// Named configurations, for the list above and for assistants: `list`, or `save`, `load` or
    /// `delete` the one called `name`. With `keep_assistants` a load leaves the assistant settings
    /// as they are, so an assistant cannot widen its own access by loading one.
    pub(crate) fn configuration(&mut self, action: &str, name: &str, keep_assistants: bool) -> Result<serde_json::Value, String> {
        let store = Store::user().sub("configurations");
        if action != "list" {
            let file = config_file(name).ok_or("A configuration name is letters, digits, spaces, - and _ (at most 60)")?;
            let name = name.trim();
            match action {
                "save" => {
                    self.save_prefs();
                    store.write(&file, &serde_json::to_string_pretty(&self.prefs).unwrap_or_default(), false)?;
                }
                "load" => {
                    let text = store.read(&file).ok_or_else(|| format!("There is no configuration {name}"))?;
                    #[allow(unused_mut)]
                    let mut p: Prefs = serde_json::from_str(&text).map_err(|e| format!("The configuration {name} could not be read: {e}"))?;
                    #[cfg(not(target_arch = "wasm32"))]
                    if keep_assistants {
                        p.mcp = self.prefs.mcp.clone();
                    }
                    #[cfg(target_arch = "wasm32")]
                    let _ = keep_assistants;
                    self.replace_prefs(p);
                }
                "delete" if store.read(&file).is_some() => store.remove(&file),
                "delete" => return Err(format!("There is no configuration {name}")),
                _ => return Err(format!("unknown action {action}")),
            }
        }
        Ok(serde_json::json!({ "configurations": self.configuration_names() }))
    }

    fn release_check(&mut self, ui: &mut egui::Ui) {
        if let Some(Got::Done(r)) = self.win.release.as_ref().map(Download::check) {
            self.win.release = None;
            self.win.release_text = Some(match r.and_then(|b| latest_tag(&b)) {
                Ok(tag) if newer(&tag, env!("CARGO_PKG_VERSION")) => (format!("Version {tag} is out (you have {}).", env!("CARGO_PKG_VERSION")), true),
                Ok(_) => (format!("You have the newest version ({}).", env!("CARGO_PKG_VERSION")), false),
                Err(e) => (format!("Could not check: {e}"), false),
            });
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(self.win.release.is_none(), egui::Button::new("Check for a newer version")).on_hover_text("Asks GitHub once, now, which RustSDR release is the newest. Nothing is checked on its own.").clicked() {
                self.win.release = Some(crate::platform::download(&self.ctx, "https://api.github.com/repos/RustSDR/rustsdr/releases/latest"));
            }
            if self.win.release.is_some() {
                ui.spinner();
            }
        });
        if let Some((text, new)) = &self.win.release_text {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(if *new { theme::GOOD } else { theme::TEXT_DIM }));
                if *new {
                    ui.hyperlink_to("Download", "https://github.com/RustSDR/rustsdr/releases/latest");
                }
            });
        }
    }
}

/// The file for a configuration named `name`: letters, digits, spaces, - and _ only.
fn config_file(name: &str) -> Option<String> {
    let n = name.trim();
    (!n.is_empty() && n.len() <= 60 && n.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))).then(|| format!("{n}.json"))
}

/// The tag of GitHub's "latest release" answer, without a leading v.
fn latest_tag(body: &[u8]) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    v["tag_name"].as_str().map(|t| t.trim_start_matches('v').to_string()).ok_or_else(|| "no release found".into())
}

/// `a` is a later version than `b` (dotted numbers; anything else counts as 0).
fn newer(a: &str, b: &str) -> bool {
    let nums = |s: &str| s.split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    nums(a) > nums(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_read_and_write() {
        let k = parse("Cmd+D, F11, Shift+S, Questionmark");
        assert_eq!(k.len(), 4);
        assert_eq!(k[0], KeyboardShortcut::new(Modifiers::COMMAND, Key::D));
        assert_eq!(k[2], KeyboardShortcut::new(Modifiers::SHIFT, Key::S));
        assert_eq!(unparse(&k), "Cmd+D, F11, Shift+S, Questionmark");
        // Unknown keys and modifiers are left out; empty is none.
        assert_eq!(parse("Hyper+D, Nokey, , A").len(), 1);
        assert!(parse("").is_empty());
    }

    #[test]
    fn every_default_key_parses() {
        for (id, _, keys) in ACTIONS {
            assert_eq!(parse(keys).len(), keys.split(',').count(), "{id}");
        }
    }

    #[test]
    fn configuration_names_and_versions() {
        assert_eq!(config_file(" Home 2 ").as_deref(), Some("Home 2.json"));
        assert_eq!(config_file("../etc"), None);
        assert_eq!(config_file(""), None);
        assert!(newer("0.10.0", "0.9.3") && !newer("0.9.3", "0.9.3"));
        assert_eq!(latest_tag(br#"{"tag_name":"v1.2.3"}"#).as_deref(), Ok("1.2.3"));
        assert!(latest_tag(b"{}").is_err());
    }

    #[test]
    fn side_order_falls_back_when_damaged() {
        let mut w = WindowPrefs::default();
        assert_eq!(w.side_order(4), [0, 1, 2, 3]);
        w.side_order = vec![3, 0, 1, 2];
        assert_eq!(w.side_order(4), [3, 0, 1, 2]);
        w.side_order = vec![3, 3, 1, 9];
        assert_eq!(w.side_order(4), [0, 1, 2, 3]);
    }
}
