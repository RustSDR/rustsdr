//! Packet decoders for smart-home radios and utility meters, one channel plugin each:
//! - `zwave`: Z-Wave (ITU-T G.9959) R1 9.6 kbit/s Manchester, R2 40 kbit/s NRZ, R3 100 kbit/s GFSK.
//! - `wmbus`: Wireless M-Bus (EN 13757-4 / OMS) modes T1, C1, F2 and N (frame formats A and B), S1
//!   and R2, and RADIAN walk-by meters.
//! - `ble_adv`: Bluetooth LE advertising (LE 1M, LE 2M and LE Coded; channels 37/38/39 and the
//!   extended adverts' secondary channels).
//! - `zigbee`: IEEE 802.15.4 2.4 GHz O-QPSK with Zigbee NWK/APS headers and Thread (6LoWPAN, MLE,
//!   CoAP), decrypted with the user's Thread network key.
//! - `nrf24`: nRF24L01+ (Enhanced) ShockBurst links at 250 kbit/s, 1 or 2 Mbit/s; MySensors values.
//! - `ant`: ANT / ANT+ sports sensors (1 Mbit/s GFSK, 2457 MHz).
//! - `badger_orion`: Badger Meter ORION Endpoint GIF2020 water meters (902–928 MHz, 200 kbit/s FSK).
//! - `homeauto`: 868 MHz home automation: eQ-3 MAX!, Homematic BidCoS and KNX RF on 868.3 MHz, ELV
//!   PCA 301 energy plugs on 868.95 MHz, tado° V3+ on 868.32 MHz (readings with the owner's network key).
//! - `zwave_lr`: Z-Wave Long Range (912 / 920 MHz, 100 kbit/s O-QPSK DSSS).
//! - `zigbee_subghz`: IEEE 802.15.4 BPSK on 868.3 MHz (20 kbit/s) and 906–924 MHz (40 kbit/s)
//!   into the 802.15.4 MAC decoder of `zigbee`.
//! - `wisun`: IEEE 802.15.4g SUN-FSK (Wi-SUN smart meters and street lights, 863–870 MHz, 50/100/150
//!   kbit/s) into the 802.15.4 MAC decoder of `zigbee`.
//! - `remote_id`: drone Remote ID (ASTM F3411) in BLE adverts; the `ble_adv` receiver reporting
//!   only `remote_id` events (`ble_adv` sends them too, next to its own).
//! - `droneid`: DJI DroneID bursts (OFDM, 15.36 MS/s) as `remote_id` events; opt-in.
//! - `sigfox`: Sigfox uplink (868.034–868.226 MHz, 100 bit/s D-BPSK, ~100 Hz wide bursts).
//! - `wifi_beacon`: Wi-Fi beacons sent with 802.11b DSSS at 1 Mbit/s (2.4 GHz, 11 MS/s or more).
//!
//! Each sends events of its own kind with at least `{protocol, id, crc_ok, summary}`; frames whose
//! check fails are reported with `crc_ok: false` and no decoded content. Written from the public
//! specifications only; see docs/specs/packets.md.
//!
//! Z-Wave frames are decrypted only with network keys the user enters for their own network,
//! passed as the channel's settings: `{"keys": {"<HomeID hex>": {"s0": "<32 hex>", "s2_unauth": …,
//! "s2_auth": …, "s2_access": …}}}`. The settings read back say only which keys are set.
//! Bluetooth sensors likewise take a key per device address or stable ID (see `ble`), the
//! 802.15.4 receiver one Thread network key (see `thread`), and tado° its system's network key by
//! stable ID (see `homeauto`).
//!
//! Privacy: Bluetooth device addresses, 802.15.4 extended (64-bit) addresses and the 868 MHz
//! home-automation addresses are never put in an event. They become "device #N", numbered in order of first appearance per channel, so a
//! device can be told apart within one session but not recognised in the next.

pub mod ble;
pub mod droneid;
pub mod ant;
pub mod ble_sensors;
mod ble_sensors_b;
mod ble_sensors_c;
mod ble_sensors_d;
mod ble_sensors_mi;
mod ble_sensors_sb;
pub mod homeauto;
pub mod nrf24;
pub mod orion;
pub mod phy;
pub mod sigfox;
pub mod wmbus;
pub mod thread;
pub mod wifi;
pub mod wisun;
pub mod zigbee;
pub mod zigbee_subghz;
pub mod zwave;
pub mod zwave_cc;
pub mod zwave_lr;
pub mod zwave_sec;

use sdr_core::{Error, Result};
use sdr_plugin_api::{ChannelDescriptor, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    for p in [
        Proto::ZWave,
        Proto::WMBus,
        Proto::Ble,
        Proto::Zigbee,
        Proto::RemoteId,
        Proto::DroneId,
        Proto::Nrf24,
        Proto::Ant,
        Proto::Orion,
        Proto::HomeAuto,
        Proto::WiSun,
        Proto::ZigbeeSubGhz,
        Proto::ZWaveLr,
        Proto::Sigfox,
        Proto::WifiBeacon,
    ] {
        reg.add_rx_channel(Plugin(p));
    }
}

#[derive(Clone, Copy)]
enum Proto {
    ZWave,
    WMBus,
    Ble,
    Zigbee,
    RemoteId,
    DroneId,
    Nrf24,
    Ant,
    Orion,
    HomeAuto,
    WiSun,
    ZigbeeSubGhz,
    ZWaveLr,
    Sigfox,
    WifiBeacon,
}

struct Plugin(Proto);

impl RxChannelPlugin for Plugin {
    fn descriptor(&self) -> ChannelDescriptor {
        let (id, name, min_sample_rate) = match self.0 {
            Proto::ZWave => (
                "zwave",
                "Z-Wave (868.40 / 908.40 MHz, R3 on 869.85 / 916 MHz)",
                zwave::MIN_RATE,
            ),
            Proto::WMBus => (
                "wmbus",
                "Wireless M-Bus meters (T1/C1 868.95 MHz, S1/R2 868.3 MHz, F2 and RADIAN 433.82 MHz, N 169.4 MHz)",
                wmbus::MIN_RATE,
            ),
            Proto::Ble => (
                "ble_adv",
                "Bluetooth LE advertising (2402/2426/2480 MHz)",
                ble::MIN_RATE,
            ),
            Proto::Zigbee => (
                "zigbee",
                "Zigbee / IEEE 802.15.4 (2.4 GHz)",
                zigbee::MIN_RATE,
            ),
            Proto::RemoteId => (
                "remote_id",
                "Drone Remote ID over Bluetooth LE (2402/2426/2480 MHz)",
                ble::MIN_RATE,
            ),
            Proto::DroneId => (
                "droneid",
                "DJI DroneID, opt-in (2.4 / 5.8 GHz, 15.36 MS/s)",
                droneid::RATE,
            ),
            Proto::Nrf24 => ("nrf24", "nRF24L01+ links (2.4 GHz)", nrf24::MIN_RATE),
            Proto::Ant => ("ant", "ANT / ANT+ sports sensors (2457 MHz)", ant::MIN_RATE),
            Proto::Orion => (
                "badger_orion",
                "Badger ORION Endpoint water meters (904–925 MHz, 200 kbit/s)",
                orion::MIN_RATE,
            ),
            Proto::HomeAuto => (
                "homeauto",
                "868 MHz home automation (MAX!, Homematic, KNX-RF, PCA 301, tado°)",
                homeauto::MIN_RATE,
            ),
            Proto::WiSun => (
                "wisun",
                "Wi-SUN / IEEE 802.15.4g SUN-FSK (863–870 MHz)",
                wisun::MIN_RATE,
            ),
            Proto::ZigbeeSubGhz => (
                "zigbee_subghz",
                "Zigbee / IEEE 802.15.4 BPSK (868.3 MHz, 906–924 MHz)",
                zigbee_subghz::MIN_RATE,
            ),
            Proto::ZWaveLr => ("zwave_lr", "Z-Wave Long Range (912 / 920 MHz)", zwave_lr::MIN_RATE),
            Proto::Sigfox => ("sigfox", "Sigfox sensors (868.13 MHz)", sigfox::MIN_RATE),
            Proto::WifiBeacon => ("wifi_beacon", "Wi-Fi beacons, 802.11b DSSS (2.4 GHz)", wifi::MIN_RATE),
        };
        ChannelDescriptor {
            id,
            name,
            min_sample_rate,
        }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        match self.0 {
            Proto::Nrf24 => Some(nrf24::MAX_RATE),
            Proto::Ant => Some(ant::MAX_RATE),
            _ => None,
        }
    }

    fn create(&self, settings: Value, rate: f64) -> Result<Box<dyn RxChannel>> {
        check_settings(&settings)?;
        Ok(match self.0 {
            Proto::ZWave => Box::new(zwave::Rx::with_settings(rate, &settings)?),
            Proto::WMBus => {
                // The owner's meter keys (see `wmbus`).
                let mut rx = wmbus::Rx::new(rate);
                rx.set_settings(settings)?;
                Box::new(rx)
            }
            Proto::Ble => {
                // The owner's sensor keys and, while devices go to Home Assistant, the install's salt (see `ble`).
                let mut rx = ble::Rx::new(rate);
                rx.set_settings(settings)?;
                Box::new(rx)
            }
            Proto::Zigbee => {
                // The owner's Thread network key (see `thread`).
                let mut rx = zigbee::Rx::new(rate);
                rx.set_settings(settings)?;
                Box::new(rx)
            }
            Proto::RemoteId => Box::new(ble::Rx::remote_id(rate)),
            // Does nothing without `{"opt_in": true}` (see `droneid`).
            Proto::DroneId => Box::new(droneid::Rx::new(rate, &settings)),
            Proto::Nrf24 => Box::new(nrf24::Rx::with_settings(rate, &settings)?),
            Proto::Ant => {
                let mut rx = ant::Rx::new(rate);
                rx.set_settings(settings)?;
                Box::new(rx)
            }
            Proto::Orion => Box::new(orion::Rx::new(rate)),
            Proto::HomeAuto => {
                let mut rx = homeauto::Rx::new(rate);
                rx.set_settings(settings)?;
                Box::new(rx)
            }
            Proto::WiSun => Box::new(wisun::Rx::new(rate)),
            Proto::ZigbeeSubGhz => Box::new(zigbee_subghz::Rx::new(rate)),
            Proto::ZWaveLr => Box::new(zwave_lr::Rx::new(rate)),
            Proto::Sigfox => Box::new(sigfox::Rx::new(rate)),
            Proto::WifiBeacon => Box::new(wifi::Rx::new(rate)),
        })
    }
}

/// No settings: every rate and mode of a protocol runs at once. The app's `{preset}` is ignored.
/// Z-Wave alone also takes the user's network keys (`zwave_sec::Security::set`); nRF24 takes its
/// rate as `preset` and the ShockBurst payload length.
fn check_settings(v: &Value) -> Result<()> {
    if v.is_null() || v.is_object() {
        Ok(())
    } else {
        Err(Error::InvalidArgument("settings must be an object".into()))
    }
}

fn no_settings() -> Value {
    json!({})
}

pub use sdr_plugin_api::Labels;

/// Bytes as hex, for payloads.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Bits (first transmitted first) to bytes, MSB first in each byte.
pub fn bytes_msb(bits: &[bool]) -> Vec<u8> {
    bits.as_chunks::<8>()
        .0
        .iter()
        .map(|c| c.iter().fold(0, |a, &b| (a << 1) | b as u8))
        .collect()
}

/// Bits to bytes, LSB first in each byte (Bluetooth, 802.15.4).
pub fn bytes_lsb(bits: &[bool]) -> Vec<u8> {
    bits.as_chunks::<8>()
        .0
        .iter()
        .map(|c| c.iter().rev().fold(0, |a, &b| (a << 1) | b as u8))
        .collect()
}

/// An event for a frame whose check failed: nothing in it can be trusted.
fn crc_failed(protocol: &str) -> Value {
    json!({ "protocol": protocol, "id": "", "crc_ok": false, "summary": "check failed" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conformance() {
        let mut reg = Registry::default();
        register(&mut reg);
        assert_eq!(reg.rx_channels().len(), 15);
        for p in reg.rx_channels() {
            sdr_plugin_api::test_rx_channel(p.as_ref());
        }
    }

    #[test]
    fn labels_number_devices_without_keeping_addresses() {
        let mut l = Labels::default();
        assert_eq!(l.label(&[1, 2, 3, 4, 5, 6]), "device #1");
        assert_eq!(l.label(&[6, 5, 4, 3, 2, 1]), "device #2");
        assert_eq!(l.label(&[1, 2, 3, 4, 5, 6]), "device #1");
    }

    #[test]
    fn bit_orders() {
        let bits = [true, false, false, false, false, false, false, true];
        assert_eq!(bytes_msb(&bits), [0x81]);
        let bits = [true, true, false, false, false, false, false, false];
        assert_eq!(
            (bytes_msb(&bits), bytes_lsb(&bits)),
            (vec![0xC0], vec![0x03])
        );
    }
}

/// Real recordings, not committed: `PACKETS_CU8=<file> PACKETS_RATE=1024000 PACKETS_SHIFT=<Hz from
/// the recording's centre to the channel centre> PACKETS_PLUGIN=zwave cargo test -p sdr-ch-packets -- --ignored --nocapture`.
#[cfg(test)]
mod recordings {
    use super::*;
    use sdr_core::Complex32;
    use sdr_plugin_api::ChannelOutput;

    pub fn run(path: &str, rate: f64, shift: f64, plugin: &str) -> Vec<Value> {
        let raw = std::fs::read(path).expect("recording");
        let mut iq: Vec<Complex32> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| Complex32::new((p[0] as f32 - 127.5) / 128.0, (p[1] as f32 - 127.5) / 128.0))
            .collect();
        sdr_dsp::Nco::new(shift, rate).mix(&mut iq);
        let mut reg = Registry::default();
        register(&mut reg);
        let p = reg.rx_channel(plugin).unwrap();
        let factor = ((rate / p.descriptor().min_sample_rate).floor() as usize).max(1);
        let mut dec = sdr_dsp::Decimator::new(factor);
        let mut ch = p.create(Value::Null, rate / factor as f64).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(65_536) {
            let mut d = Vec::new();
            dec.process(c, &mut d);
            ch.process(&d, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    #[test]
    #[ignore]
    fn recording() {
        let Ok(path) = std::env::var("PACKETS_CU8") else {
            return;
        };
        let num = |k: &str, d: f64| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        let plugin = std::env::var("PACKETS_PLUGIN").unwrap_or("zwave".into());
        let ev = run(
            &path,
            num("PACKETS_RATE", 1.024e6),
            num("PACKETS_SHIFT", 0.0),
            &plugin,
        );
        let ok = ev.iter().filter(|e| e["crc_ok"] == true).count();
        for e in &ev {
            println!("{e}");
        }
        println!("{ok} of {} frames passed their check", ev.len());
    }
}
