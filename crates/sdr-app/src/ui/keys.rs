//! Decryption keys: every encrypted device heard, in one place, with the key its owner entered.
//! Keys live in the secrets file (0600, never exported or sent to another computer) as
//! "wmbus:<MAN> <ID>", "zwave:<HOME ID>:<class>", "ble_adv:<device address>" and
//! "zigbee:thread" (the Thread network key).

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

/// A Bluetooth device address as typed (any of ':', '-' or spaces between bytes) → "AA:BB:CC:DD:EE:FF".
pub(crate) fn clean_mac(s: &str) -> Option<String> {
    let h: String = s.chars().filter(|c| !matches!(c, ' ' | ':' | '-')).collect();
    (h.len() == 12 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| (0..6).map(|i| h[2 * i..2 * i + 2].to_ascii_uppercase()).collect::<Vec<_>>().join(":"))
}

/// A Thread network key as typed: 32 hex digits, or an active operational dataset in hex
/// (`ot-ctl dataset active -x`), whose network key TLV (type 5, 16 bytes) is taken.
pub(crate) fn thread_key(s: &str) -> Option<String> {
    clean(s).or_else(|| {
        let h: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if !h.len().is_multiple_of(2) || !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let b: Vec<u8> = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0)).collect();
        let mut at = 0;
        while let (Some(&t), Some(&l)) = (b.get(at), b.get(at + 1)) {
            if t == 5 && l == 16 {
                return b.get(at + 2..at + 18).map(|k| k.iter().map(|x| format!("{x:02X}")).collect());
            }
            at += 2 + l as usize;
        }
        None
    })
}

/// A mesh channel key as typed → base64, as the decoders take it. Hex (16 or 32 bytes, spaces,
/// colons and dashes allowed) is converted; anything else is kept for the decoder to check.
pub(crate) fn mesh_b64(s: &str) -> String {
    use base64::Engine;
    let h: String = s.chars().filter(|c| !matches!(c, ' ' | ':' | '-')).collect();
    if (h.len() == 32 || h.len() == 64) && h.chars().all(|c| c.is_ascii_hexdigit()) {
        let bytes: Vec<u8> = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0)).collect();
        return base64::engine::general_purpose::STANDARD.encode(bytes);
    }
    s.trim().to_string()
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

    /// Mesh channel keys the user saved for `net` ("meshtastic" or "meshcore"): (channel, base64).
    pub(crate) fn mesh_keys(&self, net: &str) -> Vec<(String, String)> {
        self.ai_keys.iter().filter_map(|(name, b64)| Some((name.strip_prefix(net)?.strip_prefix(':')?.to_string(), b64.clone()))).collect()
    }

    /// Meshtastic and MeshCore channels: the saved ones, one click for the public channels, and a
    /// row to add another (channel name and its base64 key from the app's channel settings).
    fn mesh_keys_ui(&mut self, ui: &mut egui::Ui) -> bool {
        theme::section(ui, "Mesh channels (Meshtastic, MeshCore)");
        ui.label(RichText::new("LoRa mesh messages are encrypted per channel. The public default channels use published keys; add them to read what is sent there, and your own channel with the key your Meshtastic or MeshCore app shows.").small().color(theme::TEXT_DIM));
        egui::CollapsingHeader::new("How to add a key, key formats and where to listen").id_salt("mesh-keys-help").show(ui, |ui| {
            for line in [
                "Channel name: exactly as in the app; capitals matter. A Meshtastic default channel is named after its preset (LongFast, MediumFast, …).",
                "Meshtastic key: the PSK from the app's channel settings, in base64. AQ== is the published default; a full key is 16 or 32 bytes.",
                "MeshCore key: 16 bytes, in base64 or hex (32 hex digits).",
                "Hex keys are accepted for both and saved as base64.",
                "Meshtastic Europe: 869.525 MHz, LongFast (SF11, 250 kHz). Some areas run MediumFast on the same frequency: add the MediumFast channel and pick that preset on the decoder card.",
                "Meshtastic 433 MHz: 433.875 MHz. Meshtastic US: 906.875 MHz.",
                "MeshCore Europe and UK: 869.618 MHz, 62.5 kHz, SF8 (the Narrow preset). MeshCore US: 910.525 MHz.",
                "LoRa APRS (433.775 MHz) is not encrypted and needs no key.",
                "Private channels and direct messages stay encrypted unless you add their key. No key helps if nothing is heard: check the antenna, gain and preset.",
            ] {
                ui.label(RichText::new(format!("•  {line}")).small());
            }
        });
        let mut changed = false;
        for net in ["meshtastic", "meshcore"] {
            for (channel, _) in self.mesh_keys(net) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} · {channel}", if net == "meshtastic" { "Meshtastic" } else { "MeshCore" })).strong());
                    ui.label(RichText::new("•••• saved").color(theme::GOOD));
                    if theme::named(ui.button("🗑").on_hover_text("Forget this channel key"), &format!("Forget {net} {channel}")).clicked() {
                        self.ai_keys.remove(&format!("{net}:{channel}"));
                        changed = true;
                    }
                });
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (net, channel, key, label) in [
                ("meshtastic", "LongFast", "AQ==", "➕  Public Meshtastic channel (LongFast)"),
                ("meshtastic", "MediumFast", "AQ==", "➕  Public Meshtastic channel (MediumFast)"),
                ("meshcore", "Public", "izOH6cXN6mrJ5e26oRXNcg==", "➕  Public MeshCore channel"),
            ] {
                let name = format!("{net}:{channel}");
                if !self.ai_keys.contains_key(&name) && ui.button(label).on_hover_text("The default channel's key is published by the project; everyone on that channel can read it.").clicked() {
                    self.ai_keys.insert(name, key.into());
                    changed = true;
                }
            }
        });
        let t = &mut self.keys.typing;
        ui.horizontal(|ui| {
            let net = t.entry("mesh:net".into()).or_insert_with(|| "meshtastic".into());
            egui::ComboBox::from_id_salt("mesh_net").selected_text(if net == "meshtastic" { "Meshtastic" } else { "MeshCore" }).show_ui(ui, |ui| {
                ui.selectable_value(net, "meshtastic".into(), "Meshtastic");
                ui.selectable_value(net, "meshcore".into(), "MeshCore");
            });
        });
        let net = t["mesh:net"].clone();
        let channel = t.entry("mesh:channel".into()).or_default().trim().to_string();
        let key = mesh_b64(t.entry("mesh:key".into()).or_default());
        let ok = if channel.is_empty() || key.is_empty() {
            Err(String::new())
        } else if net == "meshtastic" {
            sdr_ch_lora::meshtastic::Key::parse(&channel, &key).map(|_| ())
        } else {
            sdr_ch_lora::meshcore::Key::parse(&channel, &key).map(|_| ())
        };
        ui.horizontal(|ui| {
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("mesh:channel").unwrap()).hint_text("channel name").desired_width(140.0)), "Mesh channel name");
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("mesh:key").unwrap()).password(true).hint_text("key, base64 or hex").desired_width(240.0)), "Mesh channel key");
            if theme::named(ui.add_enabled(ok.is_ok(), egui::Button::new("Save")), "Save mesh channel key").clicked() {
                self.ai_keys.insert(format!("{net}:{channel}"), key.clone());
                t.remove("mesh:channel");
                t.remove("mesh:key");
                changed = true;
            }
            if let Err(e) = &ok && !e.is_empty() {
                ui.label(RichText::new(e).small().color(theme::WARN));
            }
        });
        changed
    }

    /// Bluetooth sensors (Xiaomi MiBeacon, BTHome, Victron): a key per device address. The address
    /// is shown only here, where the owner typed it; the decoder never reports addresses.
    fn ble_keys_ui(&mut self, ui: &mut egui::Ui) -> bool {
        theme::section(ui, "Bluetooth sensors (Xiaomi, BTHome, Victron)");
        ui.label(RichText::new("Encrypted Xiaomi MiBeacon, BTHome (Shelly BLU) and Victron Instant Readout adverts are read with the key of your own device. The Bluetooth decoder never shows addresses, so type the device's address as its app shows it.").small().color(theme::TEXT_DIM));
        egui::CollapsingHeader::new("Where to find the key").id_salt("ble-keys-help").show(ui, |ui| {
            for line in [
                "Xiaomi: the 32-digit bind key of a MiBeacon v4/v5 sensor (LYWSD03MMC and others), from your Xiaomi account's device list.",
                "BTHome and Shelly BLU: the encryption key set in the device's app when encryption was turned on.",
                "Victron: in VictronConnect, the device's Product info page, Instant readout via Bluetooth, Show encryption data.",
            ] {
                ui.label(RichText::new(format!("•  {line}")).small());
            }
        });
        let mut changed = false;
        let saved: Vec<String> = self.ai_keys.keys().filter_map(|n| n.strip_prefix("ble_adv:").map(str::to_string)).collect();
        for addr in saved {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&addr).monospace().strong());
                ui.label(RichText::new("•••• saved").color(theme::GOOD));
                if theme::named(ui.button("🗑").on_hover_text("Forget this sensor key"), &format!("Forget Bluetooth key {addr}")).clicked() {
                    self.ai_keys.remove(&format!("ble_adv:{addr}"));
                    changed = true;
                }
            });
        }
        let t = &mut self.keys.typing;
        let addr = clean_mac(t.entry("ble:addr".into()).or_default());
        let key = clean(t.entry("ble:key".into()).or_default());
        ui.horizontal(|ui| {
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("ble:addr").unwrap()).hint_text("device address").desired_width(140.0)), "Bluetooth sensor address");
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("ble:key").unwrap()).password(true).hint_text("key, 32 hex digits").desired_width(240.0)), "Bluetooth sensor key");
            if theme::named(ui.add_enabled(addr.is_some() && key.is_some(), egui::Button::new("Save")), "Save Bluetooth sensor key").clicked()
                && let (Some(a), Some(k)) = (&addr, &key)
            {
                self.ai_keys.insert(format!("ble_adv:{a}"), k.clone());
                t.remove("ble:addr");
                t.remove("ble:key");
                changed = true;
            }
            // After a save both fields are gone.
            let typed = |k: &str| t.get(k).is_some_and(|s| !s.is_empty());
            if typed("ble:addr") && addr.is_none() {
                ui.label(RichText::new("an address is 12 hex digits").small().color(theme::WARN));
            } else if typed("ble:key") && key.is_none() {
                ui.label(RichText::new("needs 32 hex digits (16 bytes)").small().color(theme::WARN));
            }
        });
        changed
    }

    /// Thread: one network key for the 802.15.4 decoder. It opens the MAC layer and MLE; Matter's
    /// own session keys are not the network key, so Matter stays encrypted.
    fn thread_key_ui(&mut self, ui: &mut egui::Ui) -> bool {
        theme::section(ui, "Thread network");
        ui.label(RichText::new("Thread devices (Matter over Thread, tado° X, Nanoleaf, Eve and others) encrypt every frame with the network key of their Thread network. With the key of your own network, the Zigbee / IEEE 802.15.4 decoder shows what the frames carry: MLE (who is router or leader) and network management messages. Matter messages have keys of their own and stay encrypted.").small().color(theme::TEXT_DIM));
        egui::CollapsingHeader::new("Where to find the key").id_salt("thread-key-help").show(ui, |ui| {
            for line in [
                "OpenThread border router (Home Assistant's OpenThread Border Router add-on, a Raspberry Pi with a Thread radio): ot-ctl networkkey prints the 32-digit key.",
                "Or paste the whole active dataset in hex (ot-ctl dataset active -x, or the dataset your border router exports): RustSDR takes the network key from it.",
                "Apple, Google and Amazon border routers do not show the key. tado° X keeps it inside its Bridge X, so tado° X frames stay encrypted.",
            ] {
                ui.label(RichText::new(format!("•  {line}")).small());
            }
        });
        let mut changed = false;
        if self.ai_keys.contains_key("zigbee:thread") {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Network key").strong());
                ui.label(RichText::new("•••• saved").color(theme::GOOD));
                if theme::named(ui.button("🗑").on_hover_text("Forget the Thread network key"), "Forget Thread network key").clicked() {
                    self.ai_keys.remove("zigbee:thread");
                    changed = true;
                }
            });
            return changed;
        }
        let t = &mut self.keys.typing;
        let key = thread_key(t.entry("thread:key".into()).or_default());
        ui.horizontal(|ui| {
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("thread:key").unwrap()).password(true).hint_text("network key, 32 hex digits, or dataset hex").desired_width(320.0)), "Thread network key");
            if theme::named(ui.add_enabled(key.is_some(), egui::Button::new("Save")), "Save Thread network key").clicked()
                && let Some(k) = &key
            {
                self.ai_keys.insert("zigbee:thread".into(), k.clone());
                t.remove("thread:key");
                changed = true;
            }
            if t.get("thread:key").is_some_and(|s| !s.is_empty()) && key.is_none() {
                ui.label(RichText::new("needs 32 hex digits, or a dataset with a network key").small().color(theme::WARN));
            }
        });
        changed
    }

    /// Hand the saved keys to the running wM-Bus, Z-Wave, Bluetooth and 802.15.4 decoders (every source); a running
    /// LoRa decoder restarts with the new mesh keys.
    fn send_keys(&mut self) {
        if self.rig.dec.running == Some("lora") {
            self.start_decoder("lora");
        }
        let keys = [
            ("wmbus", self.key_settings("wmbus")),
            ("zwave", self.key_settings("zwave")),
            ("ble_adv", self.key_settings("ble_adv")),
            ("zigbee", self.key_settings("zigbee")),
        ];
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
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    app.keys_body(ui);
                    // Last, below the devices heard, so their rows keep their place.
                    if app.thread_key_ui(ui) {
                        if app.save_secrets().is_err() {
                            app.toast("Could not save the key file", true);
                        }
                        app.send_keys();
                    }
                });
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
        if self.mesh_keys_ui(ui) | self.ble_keys_ui(ui) {
            if self.save_secrets().is_err() {
                self.toast("Could not save the key file", true);
            }
            self.send_keys();
        }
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

    #[test]
    fn addresses_are_12_hex_digits() {
        assert_eq!(super::clean_mac("a4:c1:38-02 83f4").as_deref(), Some("A4:C1:38:02:83:F4"));
        assert_eq!(super::clean_mac("a4:c1:38:02:83"), None);
        assert_eq!(super::clean_mac("g4:c1:38:02:83:f4"), None);
    }

    #[test]
    fn thread_key_from_hex_or_dataset() {
        assert_eq!(super::thread_key("00112233445566778899aabbccddeeff").as_deref(), Some("00112233445566778899AABBCCDDEEFF"));
        // An active dataset: channel (0), PAN ID (1), network key (5), network name (3).
        let ds = "000300000f0102face0510ffeeddccbbaa998877665544332211000304616263";
        assert_eq!(super::thread_key(ds).as_deref(), Some("FFEEDDCCBBAA99887766554433221100"));
        assert_eq!(super::thread_key("000300000f0102face"), None);
        assert_eq!(super::thread_key("0510ffee"), None);
        assert_eq!(super::thread_key("not hex"), None);
    }

    #[test]
    fn mesh_keys_take_hex_or_base64() {
        // The MeshCore public key, as its docs print it in hex, is the base64 the decoder takes.
        assert_eq!(super::mesh_b64("8b3387e9c5cdea6ac9e5edbaa115cd72"), "izOH6cXN6mrJ5e26oRXNcg==");
        assert_eq!(super::mesh_b64(" AQ== "), "AQ==");
        assert_eq!(super::mesh_b64("d4f1bb3a20290759f0bcffabcf4e6901"), "1PG7OiApB1nwvP+rz05pAQ==");
    }
}
