//! Decryption keys: every encrypted device heard, in one place, with the key its owner entered.
//! Keys live in the secrets file (0600, never exported or sent to another computer) as
//! "wmbus:<MAN> <ID>", "zwave:<HOME ID>:<class>", "ble_adv:<device address>" and
//! "zigbee:thread" (the Thread network key). A key entered on a device row of a decoder that
//! never shows addresses (Bluetooth, tado°) is kept by the row's stable ID instead:
//! "ble_adv:sid:<stable ID>", "homeauto:sid:<stable ID>". The stable ID is a keyed hash of the
//! address under the install's salt ("mqtt:salt"), made by the decoder; the app never sees the address.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The install's salt for stable device IDs (Home Assistant and keys entered on device rows).
pub(crate) const SALT: &str = "mqtt:salt";

/// `n` random bytes as hex.
pub(crate) fn random_hex(n: usize) -> Result<String, String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// What a device row's key editor stores: (secret name, label) per key field, whether the field
/// takes a Thread dataset too, and one line on what the key opens and where to find it.
#[derive(Debug, PartialEq)]
pub(crate) struct RowKey {
    pub slots: Vec<(String, &'static str)>,
    pub thread: bool,
    pub help: &'static str,
}

/// The latest event of a row says it is encrypted, or what a key did to it.
pub(crate) fn row_encrypted(last: &Value) -> bool {
    last["encrypted"] == true || last["values"]["encrypted"] == true || last["decrypted"] == true || last.get("key_error").is_some()
}

/// A device row's key: where it is kept, or why none can be entered. Network-wide keys (Z-Wave,
/// Thread) go where the Decryption keys tab keeps them; Bluetooth and tado° keys by the row's
/// stable ID `sid` (a tado° key is the system's: entered on one device it opens all of them).
pub(crate) fn row_key(kind: &str, protocol: &str, last: &Value, sid: Option<&str>) -> Result<RowKey, &'static str> {
    let one = |name: String, label, help| Ok(RowKey { slots: vec![(name, label)], thread: false, help });
    let no_sid = "This device has no stable ID yet: wait for its next transmission.";
    match (kind, protocol) {
        ("wmbus", _) => match last["id"].as_str() {
            Some(id) => one(format!("wmbus:{id}"), "AES-128 key", "Opens this meter's readings. The meter's AES key comes from your water, heat or electricity supplier on request."),
            None => Err("This meter sent no ID."),
        },
        ("zwave", _) => match last["home_id"].as_str() {
            Some(home) => Ok(RowKey {
                slots: slots("zwave").iter().map(|(slot, label)| (secret("zwave", home, slot), *label)).collect(),
                thread: false,
                help: "Opens every secured device of this Z-Wave network. The S0 and S2 network keys come from your own controller (Z-Wave JS, Home Assistant and most others can export them).",
            }),
            None => Err("This frame names no Z-Wave network."),
        },
        ("ble_adv", _) => match sid {
            Some(sid) => one(format!("ble_adv:sid:{sid}"), "AES-128 key", "Opens this sensor's readings. Xiaomi: the bindkey from your Xiaomi account; BTHome and Shelly BLU: the key set in its app; Victron: VictronConnect, Product info, Instant readout, Show encryption data."),
            None => Err(no_sid),
        },
        ("zigbee", "Thread") => Ok(RowKey {
            slots: vec![("zigbee:thread".into(), "Network key")],
            thread: true,
            help: "Opens every Thread device of your network (MLE and network management; Matter keeps keys of its own). The network key comes from your border router's dataset: ot-ctl networkkey, or the active dataset in hex.",
        }),
        ("zigbee", _) => Err("Zigbee network-layer decryption is not available yet; only Thread frames open with a key."),
        ("homeauto", "tado°") => match sid {
            Some(sid) => one(format!("homeauto:sid:{sid}"), "Network key", "Opens every device of this tado° system (temperatures, set point, heat demand, battery). It is your system's own 16-byte network key; the bridge and tado's cloud keep it and do not show it."),
            None => Err(no_sid),
        },
        _ => Err("Decryption is not available for this kind of device."),
    }
}

/// The inline editor under a device row: one field per key, Save and Remove, and the help line.
/// Returns a change to make: (secret name, new key or `None` to remove).
pub(crate) fn row_key_ui(ui: &mut egui::Ui, keys: &mut Keys, saved: &BTreeMap<String, String>, rk: &Result<RowKey, &'static str>, row: &str) -> Option<(String, Option<String>)> {
    let rk = match rk {
        Ok(rk) => rk,
        Err(why) => {
            ui.label(RichText::new(*why).small().color(theme::TEXT_DIM));
            return None;
        }
    };
    let mut change = None;
    for (name, label) in &rk.slots {
        ui.horizontal(|ui| {
            ui.label(*label);
            if saved.contains_key(name) {
                ui.label(RichText::new("•••• Key saved").color(theme::GOOD));
                if theme::named(ui.button("Remove"), &format!("Remove key {row} {label}")).clicked() {
                    change = Some((name.clone(), None));
                }
                return;
            }
            let text = keys.typing.entry(name.clone()).or_default();
            let hint = if rk.thread { "32 hex digits, or dataset hex" } else { "32 hex digits" };
            theme::named(ui.add(egui::TextEdit::singleline(text).password(true).hint_text(hint).desired_width(240.0)), &format!("Key {row} {label}"));
            let ok = if rk.thread { thread_key(text) } else { clean(text) };
            if theme::named(ui.add_enabled(ok.is_some(), egui::Button::new("Save")), &format!("Save key {row} {label}")).clicked() {
                change = Some((name.clone(), ok));
                keys.typing.remove(name);
            } else if !text.is_empty() && ok.is_none() {
                ui.label(RichText::new("needs 32 hex digits (16 bytes)").small().color(theme::WARN));
            }
        });
    }
    ui.label(RichText::new(rk.help).small().color(theme::TEXT_DIM));
    change
}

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
    /// The device row whose key editor is open in a decoder's device list ("<protocol> <id>").
    pub row: Option<String>,
    /// The tab in front: 0 meters and Z-Wave, 1 mesh channels, 2 Bluetooth, 3 Thread.
    tab: u8,
    /// Open last frame, to see it being opened.
    was_open: bool,
}

impl App {
    /// The install's salt, made the first time it is needed.
    pub(crate) fn install_salt(&mut self) -> Result<String, String> {
        if let Some(s) = self.ai_keys.get(SALT) {
            return Ok(s.clone());
        }
        let s = random_hex(16)?;
        self.ai_keys.insert(SALT.into(), s.clone());
        self.save_secrets().map_err(|e| format!("cannot save the salt: {e}"))?;
        Ok(s)
    }

    /// Saves (`Some`) or forgets (`None`) a key and hands the keys to the running decoders.
    pub(crate) fn set_key(&mut self, name: String, key: Option<String>) {
        match key {
            Some(k) => _ = self.ai_keys.insert(name, k),
            None => _ = self.ai_keys.remove(&name),
        }
        if self.save_secrets().is_err() {
            self.toast("Could not save the key file", true);
        }
        self.send_keys();
    }

    /// Keys entered on device rows by stable ID (Bluetooth, tado°): the protocol, the row it is
    /// for now ("device #N", if heard this session) and the ID's first 8 digits; never an address.
    fn row_keys_ui(&mut self, ui: &mut egui::Ui) {
        let names: Vec<String> = self.ai_keys.keys().filter(|n| n.contains(":sid:")).cloned().collect();
        if names.is_empty() {
            return;
        }
        if !theme::fold(ui, "Keys entered on device rows", "") {
            return;
        }
        for name in names {
            let Some((kind, sid)) = name.split_once(":sid:") else { continue };
            let what = if kind == "ble_adv" { "Bluetooth" } else { "tado°" };
            let row = self.rig.dec.devices.values().find(|d| d.kind == kind && d.sid.as_deref() == Some(sid));
            let at = row.map_or("not heard this session".into(), |d| format!("{} {}", d.protocol, d.id));
            let short = &sid[..sid.len().min(8)];
            let mut forget = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{what} · {at}")).strong());
                ui.label(RichText::new(format!("id {short}…")).monospace().color(theme::TEXT_DIM))
                    .on_hover_text("A hash of the device's address under this install's own salt: it names the device here without its address.");
                ui.label(RichText::new("•••• saved").color(theme::GOOD));
                forget = theme::named(ui.button("🗑").on_hover_text("Forget this key"), &format!("Forget key {what} {short}")).clicked();
            });
            if forget {
                self.set_key(name, None);
            }
        }
    }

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

    /// M17 stream-signature public keys the user saved: (signer callsign, hex of the key).
    pub(crate) fn m17_keys(&self) -> Vec<(String, String)> {
        self.ai_keys.iter().filter_map(|(name, hex)| Some((name.strip_prefix("m17sig:")?.to_string(), hex.clone()))).collect()
    }

    /// Meshtastic and MeshCore channels: the saved ones, one click for the public channels, and a
    /// row to add another (channel name and its base64 key from the app's channel settings).
    fn mesh_keys_ui(&mut self, ui: &mut egui::Ui) -> bool {
        if !theme::fold(ui, "Mesh channels (Meshtastic, MeshCore)", "LoRa mesh messages are encrypted per channel. The public default channels use published keys; add them to read what is sent there, and your own channel with the key your Meshtastic or MeshCore app shows.") {
            return false;
        }
        egui::CollapsingHeader::new("How to add a key, key formats and where to listen").id_salt("mesh-keys-help").show(ui, |ui| {
            for line in [
                "Channel name: exactly as in the app; capitals matter. A Meshtastic default channel is named after its preset (LongFast, MediumFast, …).",
                "Meshtastic key: the PSK from the app's channel settings, in base64. AQ== is the published default; a full key is 16 or 32 bytes.",
                "MeshCore key: 16 bytes, in base64 or hex (32 hex digits). A hashtag channel needs no key: type its name with the # (e.g. #test) and leave the key empty.",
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
        // Tune to a channel's exact slot from region, preset and channel name
        // (meshtastic::frequency_hz; a blank name is the preset's default channel).
        ui.separator();
        ui.label(RichText::new("Tune to a Meshtastic channel's frequency").strong());
        let mut tune = None;
        {
            let t = &mut self.keys.typing;
            let region = t.entry("mesh:region".into()).or_insert_with(|| "EU_868".into()).clone();
            let preset = t.entry("mesh:preset".into()).or_insert_with(|| "LongFast".into()).clone();
            let name = t.entry("mesh:slot".into()).or_default().trim().to_string();
            let freq = sdr_ch_lora::meshtastic::frequency_hz(&region, &preset, &name);
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("mesh_region").selected_text(region.as_str()).show_ui(ui, |ui| {
                    for &(_, r, _, _) in sdr_ch_lora::meshtastic::REGIONS {
                        ui.selectable_value(t.get_mut("mesh:region").unwrap(), r.into(), r);
                    }
                });
                egui::ComboBox::from_id_salt("mesh_preset").selected_text(preset.as_str()).show_ui(ui, |ui| {
                    for p in sdr_ch_lora::PRESETS {
                        ui.selectable_value(t.get_mut("mesh:preset").unwrap(), p.0.into(), p.0);
                    }
                });
                theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("mesh:slot").unwrap()).hint_text("channel name (blank = default)").desired_width(180.0)), "Meshtastic channel name to tune");
            });
            ui.horizontal(|ui| match freq {
                Some(hz) => {
                    ui.label(RichText::new(format!("{:.3} MHz", hz / 1e6)).color(theme::GOOD));
                    if theme::named(ui.button("Tune").on_hover_text("Tune the receiver to this channel's slot"), "Tune the receiver to this Meshtastic channel").clicked() {
                        tune = Some(hz);
                    }
                }
                None => {
                    ui.label(RichText::new("This preset is wider than the region's band.").small().color(theme::WARN));
                }
            });
        }
        if let Some(hz) = tune {
            self.tune_centred(hz);
        }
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
        let mut key = mesh_b64(t.entry("mesh:key".into()).or_default());
        // A MeshCore hashtag channel's key is derived from its name.
        if net == "meshcore" && channel.starts_with('#') && key.is_empty() {
            key = sdr_ch_lora::meshcore::hashtag_key(&channel);
        }
        let ok = if channel.is_empty() || key.is_empty() {
            Err(String::new())
        } else if net == "meshtastic" {
            sdr_ch_lora::meshtastic::Key::parse(&channel, &key).map(|_| ())
        } else {
            sdr_ch_lora::meshcore::Key::parse(&channel, &key).map(|_| ())
        };
        ui.horizontal(|ui| {
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("mesh:channel").unwrap()).hint_text("channel name").desired_width(140.0)), "Mesh channel name");
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("mesh:key").unwrap()).password(true).hint_text("key, base64 or hex (none for a #channel)").desired_width(240.0)), "Mesh channel key");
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
        if !theme::fold(ui, "Bluetooth sensors (Xiaomi, BTHome, Victron)", "Encrypted Xiaomi MiBeacon, BTHome (Shelly BLU) and Victron Instant Readout adverts are read with the key of your own device. The Bluetooth decoder never shows addresses, so type the device's address as its app shows it.") {
            return false;
        }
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
        let saved: Vec<String> = self.ai_keys.keys().filter_map(|n| n.strip_prefix("ble_adv:").filter(|a| !a.starts_with("sid:")).map(str::to_string)).collect();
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

    /// M17 stream signatures: a signer's callsign and their secp256r1 public key. A signed M17 voice
    /// stream from them then shows "signed by X, valid" or "invalid"; without a key, only "signed".
    fn m17_keys_ui(&mut self, ui: &mut egui::Ui) -> bool {
        if !theme::fold(ui, "M17 stream signatures", "M17 voice streams can be signed. Add a station's public key and a signed stream from them reads as valid or invalid; without a key it only shows as signed.") {
            return false;
        }
        egui::CollapsingHeader::new("Key format").id_salt("m17-keys-help").show(ui, |ui| {
            for line in [
                "Callsign: the signer's M17 callsign, exactly as sent.",
                "Key: the secp256r1 (NIST P-256) public key, 128 hex digits (the 64-octet key, X then Y), or 130 with the leading 04.",
                "Signatures are checked on the desktop app; the browser build shows a stream as signed but cannot verify it.",
            ] {
                ui.label(RichText::new(format!("•  {line}")).small());
            }
        });
        let mut changed = false;
        for (signer, _) in self.m17_keys() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&signer).monospace().strong());
                ui.label(RichText::new("•••• saved").color(theme::GOOD));
                if theme::named(ui.button("🗑").on_hover_text("Forget this key"), &format!("Forget M17 key {signer}")).clicked() {
                    self.ai_keys.remove(&format!("m17sig:{signer}"));
                    changed = true;
                }
            });
        }
        let t = &mut self.keys.typing;
        let signer = t.entry("m17:signer".into()).or_default().trim().to_string();
        let key: String = t.entry("m17:key".into()).or_default().chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
        let ok = !signer.is_empty() && key.bytes().all(|b| b.is_ascii_hexdigit()) && (key.len() == 128 || (key.len() == 130 && key.starts_with("04")));
        ui.horizontal(|ui| {
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("m17:signer").unwrap()).hint_text("signer callsign").desired_width(140.0)), "M17 signer callsign");
            theme::named(ui.add(egui::TextEdit::singleline(t.get_mut("m17:key").unwrap()).hint_text("public key, hex").desired_width(300.0)), "M17 public key (hex)");
            if theme::named(ui.add_enabled(ok, egui::Button::new("Save")), "Save M17 signature key").clicked() {
                // Store the 64-octet form (drop a 130-digit key's leading 04 tag).
                let hex = if key.len() == 130 { &key[2..] } else { &key[..] };
                self.ai_keys.insert(format!("m17sig:{signer}"), hex.to_string());
                t.remove("m17:signer");
                t.remove("m17:key");
                changed = true;
            }
            let typed = |k: &str| t.get(k).is_some_and(|s| !s.is_empty());
            if !ok && typed("m17:key") && typed("m17:signer") {
                ui.label(RichText::new("needs 128 hex digits (a 64-byte key)").small().color(theme::WARN));
            }
        });
        changed
    }

    /// Thread: one network key for the 802.15.4 decoder. It opens the MAC layer and MLE; Matter's
    /// own session keys are not the network key, so Matter stays encrypted.
    fn thread_key_ui(&mut self, ui: &mut egui::Ui) -> bool {
        if !theme::fold(ui, "Thread network", "Thread devices (Matter over Thread, tado° X, Nanoleaf, Eve and others) encrypt every frame with the network key of their Thread network. With the key of your own network, the Zigbee / IEEE 802.15.4 decoder shows what the frames carry: MLE (who is router or leader) and network management messages. Matter messages have keys of their own and stay encrypted.") {
            return false;
        }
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

    /// Hand the saved keys to the running wM-Bus, Z-Wave, Bluetooth, 802.15.4 and 868 MHz home
    /// automation decoders (every source); a running LoRa decoder restarts with the new mesh keys.
    fn send_keys(&mut self) {
        if self.rig.dec.running == Some("lora") {
            self.start_decoder("lora");
        }
        // M17 stream-signature keys ride the digital decoder's settings; restart it to apply them.
        if self.rig.dec.running == Some("digital") {
            self.start_decoder("digital");
        }
        let keys = [
            ("wmbus", self.key_settings("wmbus")),
            ("zwave", self.key_settings("zwave")),
            ("ble_adv", self.key_settings("ble_adv")),
            ("zigbee", self.key_settings("zigbee")),
            ("homeauto", self.key_settings("homeauto")),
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
        if open && !self.keys.was_open {
            // Just opened: on the tab for the decoder that runs, so its keys are in front.
            self.keys.tab = match self.rig.dec.running {
                Some("lora") => 1,
                Some("ble_adv") => 2,
                Some("zigbee") => 3,
                Some("wmbus" | "zwave") => 0,
                _ => self.keys.tab,
            };
        }
        if open {
            self.managed_window(ctx, "keys", "🔑  Decryption keys", &mut open, [620.0, 460.0], |app, ui| {
                theme::page(ui, "Decryption keys", "Read your own encrypted devices: enter the key for your meter, network or sensor.", "Encrypted meters, Z-Wave networks, mesh channels, Bluetooth sensors and Thread networks heard by the decoders. Enter the key for your own device and its readings are decoded like any other. Your water, heat or electricity supplier gives you the key for your meter on request; a Z-Wave controller can export its network keys.");
                ui.label(RichText::new("🔒 Kept on this computer only: never shown again, exported or sent.").small().color(theme::TEXT_DIM))
                    .on_hover_text("Keys are stored in a file only you can read.");
                theme::tabs(
                    ui,
                    &mut app.keys.tab,
                    &[
                        (0, "Meters and Z-Wave", "Utility meters (Wireless M-Bus) and Z-Wave networks heard by the decoders"),
                        (1, "Mesh channels", "Meshtastic and MeshCore channel keys"),
                        (2, "Bluetooth", "Xiaomi, BTHome and Victron sensors, and keys entered on device rows"),
                        (3, "Thread", "The network key of your own Thread network"),
                        (4, "M17 signatures", "Public keys that check signed M17 voice streams"),
                    ],
                );
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let changed = match app.keys.tab {
                        0 => return app.keys_body(ui),
                        1 => app.mesh_keys_ui(ui),
                        2 => {
                            let c = app.ble_keys_ui(ui);
                            app.row_keys_ui(ui);
                            c
                        }
                        3 => app.thread_key_ui(ui),
                        _ => app.m17_keys_ui(ui),
                    };
                    if changed {
                        if app.save_secrets().is_err() {
                            app.toast("Could not save the key file", true);
                        }
                        app.send_keys();
                    }
                });
            });
        }
        self.keys.show = open;
        self.keys.was_open = open;
    }

    fn keys_body(&mut self, ui: &mut egui::Ui) {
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
            ui.label(RichText::new("No encrypted meter or Z-Wave device heard yet. Start Utility meters (Wireless M-Bus) or Z-Wave smart home; encrypted ones appear here.").color(theme::TEXT_DIM));
            if ui.button("🔍  Open Decode").on_hover_text("The decoder list, to start one").clicked() {
                self.go_to("decode");
            }
        }
        let mut changed = false;
        for (kind, id) in rows {
            if !theme::fold(ui, &format!("{} {id}", if kind == "zwave" { "Z-Wave" } else { "Wireless M-Bus" }), "") {
                continue;
            }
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
    /// A row's key goes where its decoder looks for it: Bluetooth and tado° by the row's stable
    /// ID, network keys where the Decryption keys tab keeps them; plain rows have no Key button.
    #[test]
    fn row_keys_by_stable_id_or_network() {
        use super::{row_encrypted, row_key};
        use serde_json::json;
        let names = |kind: &str, proto: &str, last: serde_json::Value, sid: Option<&str>| {
            row_key(kind, proto, &last, sid).map(|k| k.slots.into_iter().map(|s| s.0).collect::<Vec<_>>())
        };
        let enc = json!({ "values": { "encrypted": true } });
        assert_eq!(names("ble_adv", "BLE", enc.clone(), Some("0123456789abcdef")), Ok(vec!["ble_adv:sid:0123456789abcdef".into()]));
        assert!(names("ble_adv", "BLE", enc.clone(), None).is_err());
        assert_eq!(names("homeauto", "tado°", json!({ "encrypted": true }), Some("00aa")), Ok(vec!["homeauto:sid:00aa".into()]));
        assert!(names("homeauto", "MAX!", json!({}), Some("00aa")).is_err());
        assert_eq!(names("zigbee", "Thread", json!({ "encrypted": true }), None), Ok(vec!["zigbee:thread".into()]));
        assert!(row_key("zigbee", "Thread", &json!({}), None).unwrap().thread);
        assert!(names("zigbee", "Zigbee", json!({ "encrypted": true }), None).is_err());
        assert_eq!(names("zwave", "Z-Wave", json!({ "home_id": "C0FFEE01" }), None).unwrap()[0], "zwave:C0FFEE01:s0");
        assert_eq!(names("wmbus", "wM-Bus", json!({ "id": "DEM 27182818" }), None), Ok(vec!["wmbus:DEM 27182818".into()]));
        // The key the Decryption keys tab hands to the decoder: the stable ID as the setting's name.
        assert_eq!(super::secret("ble_adv", "sid:0123", "").strip_prefix("ble_adv:"), Some("sid:0123"));
        assert!(row_encrypted(&enc) && row_encrypted(&json!({ "encrypted": true })) && row_encrypted(&json!({ "key_error": "x" })));
        assert!(!row_encrypted(&json!({ "values": { "temperature_c": 20.0 } })) && !row_encrypted(&json!({ "encrypted": false })));
    }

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
