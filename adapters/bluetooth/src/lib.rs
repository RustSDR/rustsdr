//! The computer's own Bluetooth (built in, or any dongle the OS sees) as a receive-only sensor,
//! no SDR needed. It scans for advertisements and sends, as plugin events:
//! - `remote_id`: drone Remote ID (service data UUID 0xFFFA), the same payload as the SDR
//!   receiver's, with `source: "Bluetooth"`;
//! - `ble_device`: a device list entry (name, services, maker, Apple advert type, signal strength);
//! - `bluetooth_status`: `{state: "scanning" | "error", message}`.
//!
//! Device addresses are never sent: each becomes "BT #N", numbered per session (see
//! [`sdr_ch_packets::Labels`]). Desktop only; on wasm `Scanner::start` reports an error.
//! macOS asks the user for Bluetooth access the first time (the app bundle needs
//! `NSBluetoothAlwaysUsageDescription` in its Info.plist; see README).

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
    /// Starts scanning on the first Bluetooth adapter, on a thread of its own.
    pub fn start() -> Self {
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
                        Ok(rt) => rt.block_on(native::run(tx, s)),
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
        let _ = tx.try_send(status(
            "error",
            "Bluetooth scanning is not available in the browser",
        ));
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
            // The label replaces the platform's id (a MAC address on Linux and Windows).
            let label = labels
                .label(format!("{id:?}").as_bytes())
                .replace("device", "BT");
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
                let _ = tx.try_send(event(
                    "ble_device",
                    json!({
                        "protocol": "BLE",
                        "id": label,
                        "name": p.local_name.or(p.advertisement_name),
                        "rssi_dbm": rssi,
                        "tx_power_dbm": p.tx_power_level,
                        "services": services,
                        "company": company,
                        // Apple's advert type (0x12 = Find My, e.g. an AirTag away from its owner): a kind, not an identity.
                        "apple_type": p.manufacturer_data.get(&0x004C).and_then(|d| d.first()),
                        "remote_id": p.service_data.contains_key(&rid),
                    }),
                ));
            }
        }
        let _ = adapter.stop_scan().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_remoteid::{Message, ble_ad, encode};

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
