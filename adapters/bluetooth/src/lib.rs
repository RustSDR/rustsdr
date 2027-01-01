//! The computer's own Bluetooth (built in, or any dongle the OS sees) as a receive-only sensor,
//! no SDR needed. It scans for advertisements and sends, as plugin events:
//! - `remote_id`: drone Remote ID (service data UUID 0xFFFA), the same payload as the SDR
//!   receiver's, with `source: "Bluetooth"`;
//! - `ble_device`: a device list entry (name, services, maker, Apple advert type, signal strength,
//!   and [`classify`]'s type, confidence and finder-tag verdict), with `key`: a salted hash of the
//!   address that stays the same across sessions for the same salt, so a device can be recognised
//!   without its address being kept; sensor readings (`model`, `values`) when the advert carries a
//!   known format (the SDR decoder's `ble_sensors`); and, only when the app sends devices to Home
//!   Assistant, `stable_id`: the same AES keyed hash under the install's salt as the SDR decoder's;
//!   and for the popup-spam watch its families, a payload hash without the address, an iBeacon
//!   identity and the Eddystone flag ([`spam`]);
//! - `bluetooth_status`: `{state: "scanning" | "error", message}`.
//!
//! Device addresses are never sent: each becomes "BT #N", numbered per session (see
//! [`sdr_ch_packets::Labels`]). Desktop only; on wasm `Scanner::start` reports an error.
//! macOS asks the user for Bluetooth access the first time (the app bundle needs
//! `NSBluetoothAlwaysUsageDescription` in its Info.plist; see README).

pub mod classify;
pub mod spam;

use sdr_core::PluginEvent;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

/// A running scan; dropping it stops the scan.
pub struct Scanner {
    rx: mpsc::Receiver<PluginEvent>,
    stop: Arc<AtomicBool>,
}

impl Scanner {
    /// Starts scanning on the first Bluetooth adapter, on a thread of its own, with a key salt of
    /// its own (keys last this session only). `stable_salt` (32 hex digits, the Home Assistant
    /// bridge's) adds `stable_id` to the adverts that name what sent them.
    pub fn start(stable_salt: Option<&str>) -> Self {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        Self::start_keyed(t ^ (std::process::id() as u64).rotate_left(32), stable_salt.and_then(sdr_ch_packets::ble::salt))
    }

    /// Like [`start`](Self::start), with device keys made from `salt`: the same salt gives the
    /// same key for a device in every session.
    pub fn start_keyed(salt: u64, stable: Option<[u8; 16]>) -> Self {
        // Bounded: a UI that stops polling loses events instead of growing without limit.
        let (tx, rx) = mpsc::sync_channel(2048);
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let s = stop.clone();
            let spawned = std::thread::Builder::new()
                .name("bluetooth".into())
                .spawn(move || {
                    let err = tx.clone();
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    let res = match rt {
                        Ok(rt) => rt.block_on(native::run(tx, s, salt, stable)),
                        Err(e) => Err(e.to_string()),
                    };
                    if let Err(e) = res {
                        let _ = err.try_send(status("error", &e));
                    }
                });
            if let Err(e) = spawned {
                let (tx, rx) = mpsc::sync_channel(1);
                let _ = tx.try_send(status("error", &e.to_string()));
                return Self { rx, stop };
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (salt, stable, tx.try_send(status(
            "error",
            "Bluetooth scanning is not available in the browser",
        )));
        Self { rx, stop }
    }

    /// Events received since the last call.
    pub fn poll(&self) -> Vec<PluginEvent> {
        self.rx.try_iter().collect()
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent {
        source: 0,
        kind: kind.into(),
        payload,
    }
}

fn status(state: &str, message: &str) -> PluginEvent {
    event(
        "bluetooth_status",
        json!({ "state": state, "message": message }),
    )
}

/// A device's lasting key: FNV-1a over the salt and the platform's id (MAC address or OS UUID).
/// One-way: the key does not give the address back without the salt.
pub fn key(salt: u64, platform_id: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in salt.to_le_bytes().iter().chain(platform_id.as_bytes()) {
        h = (h ^ *b as u64).wrapping_mul(0x0000_0100_0000_01B3);
    }
    format!("{h:016x}")
}

/// The `remote_id` event for Remote ID service data (the bytes after the UUID), if it is one.
pub fn remote_id(label: &str, service_data: &[u8], rssi: Option<i16>) -> Option<PluginEvent> {
    let msgs = sdr_remoteid::from_ble_service_data(service_data)?;
    let mut p = sdr_remoteid::to_json(&msgs);
    p["source"] = json!("Bluetooth");
    p["transport"] = json!("Bluetooth LE");
    p["device"] = json!(label);
    if let Some(r) = rssi {
        p["rssi_dbm"] = json!(r);
    }
    Some(event("remote_id", p))
}

/// Adds an advert's sensor readings (`model`, `values`), and with the install's salt `stable_id`
/// for adverts that name what sent them (a model, a local name or a known maker).
pub fn sensor(p: &mut Value, service_data: &[(u16, &[u8])], manufacturer: &[(u16, &[u8])], stable: Option<([u8; 16], &str)>) {
    if let Some((model, values)) = sdr_ch_packets::ble_sensors::decode_keyed(service_data, manufacturer, p["name"].as_str(), None) {
        p["model"] = json!(model);
        p["values"] = Value::Object(values);
    }
    if let Some((salt, id)) = stable
        && (sdr_ch_packets::ble::named(p) || p["maker"].is_string())
    {
        p["stable_id"] = json!(sdr_ch_packets::ble::stable_id(&salt, id.as_bytes()));
    }
}

/// Scans for `secs` seconds and returns each device's public address and signal, for a position
/// lookup only: the caller holds them in memory for that one request and never shows, logs or
/// stores them. Random (private, rotating) addresses are left out. macOS gives apps no addresses,
/// so there it is an error. Not on the [`Scanner`]'s events, which stay hashed.
#[cfg(not(target_arch = "wasm32"))]
pub fn beacons(secs: u64) -> Result<Vec<(String, i16)>, String> {
    if cfg!(target_os = "macos") {
        return Err("macOS does not give apps Bluetooth addresses, so Bluetooth beacons cannot be used here".into());
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(native::beacons(secs))
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use btleplug::api::bleuuid::{BleUuid, uuid_from_u16};
    use btleplug::api::{Central, CentralEvent, Manager as _, Peripheral, ScanFilter};
    use btleplug::platform::Manager;
    use futures::StreamExt;
    use std::time::Duration;

    pub async fn run(
        tx: mpsc::SyncSender<PluginEvent>,
        stop: Arc<AtomicBool>,
        salt: u64,
        stable: Option<[u8; 16]>,
    ) -> Result<(), String> {
        let e = |e: btleplug::Error| e.to_string();
        let manager = Manager::new().await.map_err(e)?;
        let adapter = manager
            .adapters()
            .await
            .map_err(e)?
            .into_iter()
            .next()
            .ok_or("no Bluetooth adapter found")?;
        let mut events = adapter.events().await.map_err(e)?;
        // shortcut: btleplug has no passive-scan switch; the OS may send scan requests (BlueZ does), still receive-only for Remote ID.
        adapter.start_scan(ScanFilter::default()).await.map_err(e)?;
        let _ = tx.try_send(status(
            "scanning",
            "Scanning for Bluetooth LE advertisements",
        ));
        let rid = uuid_from_u16(sdr_remoteid::BLE_UUID);
        let mut labels = sdr_ch_packets::Labels::default();
        while !stop.load(Ordering::Relaxed) {
            let Ok(next) = tokio::time::timeout(Duration::from_millis(250), events.next()).await
            else {
                continue;
            };
            let Some(ev) = next else { break };
            let (id, service_data) = match ev {
                CentralEvent::ServiceDataAdvertisement { id, service_data } => {
                    (id, Some(service_data))
                }
                CentralEvent::DeviceDiscovered(id) | CentralEvent::DeviceUpdated(id) => (id, None),
                _ => continue,
            };
            // The label and key replace the platform's id (a MAC address on Linux and Windows).
            let platform_id = format!("{id:?}");
            let label = labels.label(platform_id.as_bytes()).replace("device", "BT");
            let key = super::key(salt, &platform_id);
            let props = match adapter.peripheral(&id).await {
                Ok(p) => p.properties().await.ok().flatten(),
                Err(_) => None,
            };
            let rssi = props.as_ref().and_then(|p| p.rssi);
            if let Some(data) = service_data.as_ref().and_then(|d| d.get(&rid))
                && let Some(ev) = remote_id(&label, data, rssi)
            {
                let _ = tx.try_send(ev);
            }
            if let Some(p) = props {
                let services: Vec<String> = p
                    .services
                    .iter()
                    .chain(p.service_data.keys())
                    .map(|u| {
                        u.to_ble_u16()
                            .map_or_else(|| "128-bit UUID".into(), |s| format!("UUID 0x{s:04X}"))
                    })
                    .collect();
                let company = p
                    .manufacturer_data
                    .keys()
                    .next()
                    .map(|c| format!("company 0x{c:04X}"));
                let name = p.local_name.clone().or(p.advertisement_name.clone());
                let advert = super::classify::Advert {
                    name: name.clone(),
                    services: p.services.iter().filter_map(|u| u.to_ble_u16()).collect(),
                    service_data: p.service_data.iter().filter_map(|(u, d)| Some((u.to_ble_u16()?, d.clone()))).collect(),
                    manufacturer: p.manufacturer_data.clone(),
                };
                let c = super::classify::classify(&advert);
                let mut payload = json!({
                        "protocol": "BLE",
                        "id": label,
                        "key": key,
                        "name": name,
                        // Random (rotating or private) address; unknown where the OS hides it (macOS).
                        "random_address": p.address_type.map(|t| t == btleplug::api::AddressType::Random),
                        "kind": c.kind,
                        "confidence": c.confidence,
                        "why": c.why,
                        "maker": c.maker,
                        "tracker": c.tracker,
                        "separated": c.separated,
                        "rssi_dbm": rssi,
                        "tx_power_dbm": p.tx_power_level,
                        "services": services,
                        "company": company,
                        // Apple's advert type (0x12 = Find My, e.g. an AirTag away from its owner): a kind, not an identity.
                        "apple_type": p.manufacturer_data.get(&0x004C).and_then(|d| d.first()),
                        "remote_id": p.service_data.contains_key(&rid),
                });
                let sd: Vec<(u16, &[u8])> = advert.service_data.iter().map(|(u, d)| (*u, d.as_slice())).collect();
                let mfg: Vec<(u16, &[u8])> = advert.manufacturer.iter().map(|(c, d)| (*c, d.as_slice())).collect();
                sensor(&mut payload, &sd, &mfg, stable.map(|k| (k, platform_id.as_str())));
                spam::annotate(&mut payload, &advert);
                let _ = tx.try_send(event("ble_device", payload));
            }
        }
        let _ = adapter.stop_scan().await;
        Ok(())
    }

    pub async fn beacons(secs: u64) -> Result<Vec<(String, i16)>, String> {
        let e = |e: btleplug::Error| e.to_string();
        let adapter = Manager::new().await.map_err(e)?.adapters().await.map_err(e)?.into_iter().next().ok_or("no Bluetooth adapter found")?;
        adapter.start_scan(ScanFilter::default()).await.map_err(e)?;
        tokio::time::sleep(Duration::from_secs(secs)).await;
        let mut out = Vec::new();
        for p in adapter.peripherals().await.map_err(e)? {
            let Ok(Some(props)) = p.properties().await else { continue };
            if let (Some(rssi), Some(btleplug::api::AddressType::Public)) = (props.rssi, props.address_type)
                && props.address != btleplug::api::BDAddr::default()
            {
                out.push((props.address.to_string(), rssi));
            }
        }
        let _ = adapter.stop_scan().await;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_remoteid::{Message, ble_ad, encode};

    /// A BTHome v2 temperature advert gets its readings; the stable ID only with the salt and a name.
    #[test]
    fn sensor_readings_and_stable_id() {
        let sd = [(0xFCD2u16, &[0x40u8, 0x02, 0xCA, 0x09][..])];
        let mut p = json!({ "name": null, "maker": null });
        sensor(&mut p, &sd, &[], Some(([1; 16], "PeripheralId(1)")));
        assert!(p["model"].is_string() && p["values"]["temperature_c"].as_f64().is_some(), "{p}");
        assert_eq!(p["stable_id"].as_str().map(str::len), Some(16));
        let mut p = json!({ "name": null, "maker": null });
        sensor(&mut p, &[], &[], Some(([1; 16], "PeripheralId(1)")));
        assert!(p.get("stable_id").is_none() && p.get("values").is_none());
        let mut p = json!({ "name": "Kitchen", "maker": null });
        sensor(&mut p, &sd, &[], None);
        assert!(p.get("stable_id").is_none());
    }

    #[test]
    fn service_data_becomes_remote_id() {
        let msg = encode(
            1,
            &Message::OperatorId {
                id_type: 0,
                id: "OP1".into(),
            },
        );
        let ad = ble_ad(4, &msg);
        // btleplug hands over the service data without length, AD type and UUID.
        let ev = remote_id("BT #2", &ad[4..], Some(-71)).unwrap();
        assert_eq!(ev.kind, "remote_id");
        let p = &ev.payload;
        assert_eq!(
            (p["source"].as_str(), p["device"].as_str()),
            (Some("Bluetooth"), Some("BT #2"))
        );
        assert_eq!(
            (p["operator_id"].as_str(), p["rssi_dbm"].as_i64()),
            (Some("OP1"), Some(-71))
        );
        assert!(remote_id("BT #2", &[1, 2, 3], None).is_none());
    }
}
