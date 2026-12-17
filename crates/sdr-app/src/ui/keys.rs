//! Decryption keys: every encrypted device heard, in one place, with the key its owner entered.
//! Keys live in the secrets file (0600, never exported or sent to another computer) as
//! "wmbus:<MAN> <ID>" and "zwave:<HOME ID>:<class>".

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The key fields each kind of device has: (setting name, label).
fn slots(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "zwave" => &[
            ("s0", "S0"),
            ("s2_unauth", "S2 Unauthenticated"),
            ("s2_auth", "S2 Authenticated"),
            ("s2_access", "S2 Access Control"),
        ],
        _ => &[("", "AES-128 key")],
    }
}

/// Where a key is kept in the secrets file.
fn secret(kind: &str, id: &str, slot: &str) -> String {
    if slot.is_empty() { format!("{kind}:{id}") } else { format!("{kind}:{id}:{slot}") }
}

/// A key as typed (spaces, colons and dashes allowed) → 32 upper-case hex digits, or None.
pub(crate) fn clean(s: &str) -> Option<String> {
    let h: String = s.chars().filter(|c| !matches!(c, ' ' | ':' | '-')).collect();
    (h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_ascii_uppercase())
}

/// One encrypted device heard this session.
pub(crate) struct Heard {
    what: String,
    count: u32,
    seen: f64,
    /// What the decoder said about the key: Ok(decrypted) or Err(why not).
    status: Option<Result<(), String>>,
    /// The latest event: readings once decrypted, and both the bytes as heard and decrypted.
    last: Value,
}

#[derive(Default)]
pub(crate) struct Keys {
    pub show: bool,
    /// (kind, id) → what was heard. Kind is the decoder: "wmbus" or "zwave".
    heard: BTreeMap<(String, String), Heard>,
    /// What is typed into each key field (secret name → text) until it is saved.
    typing: BTreeMap<String, String>,
}

impl App {
    /// A meter or Z-Wave event: list the device if it is encrypted.
    pub(crate) fn keys_heard(&mut self, kind: &str, p: &Value) {
        let decrypted = p["decrypted"] == true;
        // A Z-Wave key waiting for a nonce exchange reads like an error until one is heard.
        let err = p["key_error"].as_str().or(p["key_note"].as_str());
        if p["encrypted"] != true && !decrypted && err.is_none() {
            return;
        }
        let (id, what) = match kind {
            "wmbus" => (p["id"].as_str(), p["device_type"].as_str().unwrap_or("Meter").to_string()),
            "zwave" => (p["home_id"].as_str(), "Z-Wave network".to_string()),
            _ => return,
        };
        let Some(id) = id else { return };
        let key = (kind.to_string(), id.to_string());
        // At most 2000 devices: a new one pushes out the one heard longest ago.
        if self.keys.heard.len() >= 2000
            && !self.keys.heard.contains_key(&key)
            && let Some(old) = self.keys.heard.iter().min_by(|a, b| a.1.seen.total_cmp(&b.1.seen)).map(|(k, _)| k.clone())
        {
            self.keys.heard.remove(&old);
        }
        let h = self.keys.heard.entry(key).or_insert(Heard {
            what,
            count: 0,
            seen: self.now,
            status: None,
            last: Value::Null,
        });
        h.last = p.clone();
        h.count += 1;
        h.seen = self.now;
        if decrypted {
            h.status = Some(Ok(()));
        } else if let Some(e) = err {
            h.status = Some(Err(e.to_string()));
        }
    }

    /// The `keys` setting for a wM-Bus or Z-Wave decoder, from the saved keys.
    pub(crate) fn key_settings(&self, kind: &str) -> Value {
        let mut out = Map::new();
        for (name, hex) in &self.ai_keys {
            let Some(rest) = name.strip_prefix(kind).and_then(|r| r.strip_prefix(':')) else { continue };
            if kind == "zwave" {
                let Some((home, slot)) = rest.rsplit_once(':') else { continue };
                if let Some(o) = out.entry(home).or_insert_with(|| json!({})).as_object_mut() {
                    o.insert(slot.into(), hex.clone().into());
                }
            } else {
                out.insert(rest.into(), hex.clone().into());
            }
        }
        Value::Object(out)
    }

    /// Hand the saved keys to the running wM-Bus and Z-Wave decoders (every source).
    fn send_keys(&mut self) {
        let keys = [("wmbus", self.key_settings("wmbus")), ("zwave", self.key_settings("zwave"))];
        for rig in std::iter::once(&mut self.rig).chain(self.rigs.iter_mut().flatten()) {
            let Some((_, k)) = keys.iter().find(|(kind, _)| rig.dec.running == Some(*kind)) else { continue };
            for id in rig.dec.channel.into_iter().chain(rig.dec.extra.iter().copied()) {
                rig.engine.send(Command::SetChannelSettings { id, settings: json!({ "keys": k }) });
            }
        }
    }

    pub(crate) fn keys_frame(&mut self, ctx: &egui::Context) {
        let mut open = self.keys.show;
        if open {
            self.managed_window(ctx, "keys", "🔑  Decryption keys", &mut open, [620.0, 460.0], |app, ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| app.keys_body(ui));
            });
        }
        self.keys.show = open;
    }

    fn keys_body(&mut self, ui: &mut egui::Ui) {
        ui.heading("Decryption keys");
        ui.label(
            "Encrypted meters and Z-Wave networks heard by the decoders. Enter the key for your own \
             device and its readings are decoded like any other. Your water, heat or electricity \
             supplier gives you the key for your meter on request; a Z-Wave controller can export \
             its network keys.",
        );
        ui.label(
            RichText::new("Keys are stored on this computer only, in a file only you can read. They are never shown again, exported, or sent anywhere.")
                .small()
                .color(theme::TEXT_DIM),
        );
        ui.add_space(6.0);
        // Heard this session, plus devices with a saved key that have not been heard yet.
        let mut rows: Vec<(String, String)> = self.keys.heard.keys().cloned().collect();
        for name in self.ai_keys.keys() {
            for kind in ["wmbus", "zwave"] {
                if let Some(rest) = name.strip_prefix(kind).and_then(|r| r.strip_prefix(':')) {
                    let id = if kind == "zwave" { rest.rsplit_once(':').map_or(rest, |r| r.0) } else { rest };
                    if !rows.iter().any(|r| r.0 == kind && r.1 == id) {
                        rows.push((kind.into(), id.into()));
                    }
                }
            }
        }
        if rows.is_empty() {
            ui.label(
                RichText::new("No encrypted device heard yet. Start Utility meters (Wireless M-Bus) or Z-Wave smart home in the Decode tab; encrypted ones appear here.")
                    .color(theme::TEXT_DIM),
            );
            return;
        }
        let mut changed = false;
        for (kind, id) in rows {
            theme::section(ui, if kind == "zwave" { "Z-Wave" } else { "Wireless M-Bus" });
            let heard = self.keys.heard.get(&(kind.clone(), id.clone()));
            ui.horizontal(|ui| {
                ui.label(RichText::new(&id).monospace().strong());
                if let Some(h) = heard {
                    ui.label(format!("{} · heard {}× · {:.0} s ago", h.what, h.count, (self.now - h.seen).max(0.0)));
                    match &h.status {
                        Some(Ok(())) => {
                            ui.label(RichText::new("✔ decrypted").color(theme::GOOD));
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(format!("⚠ {e}")).color(theme::WARN));
                        }
                        None => {}
                    }
                } else {
                    ui.label(RichText::new("not heard since RustSDR started").color(theme::TEXT_DIM));
                }
            });
            if let Some(h) = heard {
                // The latest message: what it says, and a copy of all of it (encrypted and decrypted bytes).
                ui.horizontal(|ui| {
                    theme::copy_json(ui, &h.last);
                    let s = h.last["summary"].as_str().unwrap_or("");
                    ui.add(egui::Label::new(RichText::new(s).color(theme::TEXT_DIM)).truncate())
                        .on_hover_text(serde_json::to_string_pretty(&h.last).unwrap_or_default());
                });
            }
            for &(slot, label) in slots(&kind) {
                let name = secret(&kind, &id, slot);
                let saved = self.ai_keys.contains_key(&name);
                ui.horizontal(|ui| {
                    ui.add_sized([150.0, 20.0], egui::Label::new(label));
                    if saved {
                        ui.label(RichText::new("•••• saved").color(theme::GOOD));
                        let r = ui.button("🗑").on_hover_text("Forget this key");
                        if theme::named(r, &format!("Forget key {id} {label}")).clicked() {
                            self.ai_keys.remove(&name);
                            changed = true;
                        }
                        return;
                    }
                    let text = self.keys.typing.entry(name.clone()).or_default();
                    let r = ui.add(
                        egui::TextEdit::singleline(text)
                            .password(true)
                            .hint_text("32 hex digits")
                            .desired_width(280.0),
                    );
                    theme::named(r, &format!("Key {id} {label}"));
                    let ok = clean(text);
                    let save = ui.add_enabled(ok.is_some(), egui::Button::new("Save"));
                    if !text.is_empty() && ok.is_none() {
                        ui.label(RichText::new("needs 32 hex digits (16 bytes)").small().color(theme::WARN));
                    }
                    if theme::named(save, &format!("Save key {id} {label}")).clicked()
                        && let Some(hex) = ok
                    {
                        self.ai_keys.insert(name.clone(), hex);
                        self.keys.typing.remove(&name);
                        changed = true;
                    }
                });
            }
        }
        if changed {
            // Tests (no audio) never touch the real secrets file.
            if self.save_secrets().is_err() {
                self.toast("Could not save the key file", true);
            }
            self.send_keys();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_are_32_hex_digits() {
        assert_eq!(super::clean("00112233 44556677:8899aabb-ccddeeff").as_deref(), Some("00112233445566778899AABBCCDDEEFF"));
        assert_eq!(super::clean("0011"), None);
        assert_eq!(super::clean("zz112233445566778899aabbccddeeff"), None);
    }
}
