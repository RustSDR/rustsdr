//! A Wi-Fi dongle in monitor mode as a receive-only drone sensor (Linux only: libpcap on an
//! interface with radiotap headers; elsewhere [`Sensor::start`] only reports that it needs Linux).
//! Only radiotap, 802.11 headers and management elements are read, never data payloads. It sends,
//! as plugin events:
//! - `remote_id`: drone Remote ID in beacons (vendor element FA-0B-BC) and NAN service discovery
//!   frames, `source: "Wi-Fi"`;
//! - `wifi_hint`: a transmitter whose maker prefix (IEEE OUI) or network name looks like a drone
//!   or its controller (a hint only: both can be spoofed);
//! - `wifi_fpv`: a Wi-Fi FPV link (wfb-ng/OpenIPC style: injected broadcast data frames on a
//!   fixed channel): channel, signal, packet rate;
//! - `wifi_channels`: frames and distinct transmitters per channel, every second;
//! - `wifi_status`: `{state: "scanning" | "error", message}`.
//!
//! On macOS, [`MacScanner`] uses the Mac's own Wi-Fi instead (CoreWLAN scans, no dongle) and sends
//! `wifi_scan`: `{networks: [{id, ssid, channel, band, rssi_dbm, noise_dbm}]}` (see [`scan_event`]).
//!
//! MAC addresses are never sent: transmitters become "Wi-Fi #N" per session, and the per-channel
//! counts use hashes keyed with a random per-session key.

use sdr_ch_packets::Labels;
use sdr_core::PluginEvent;
use serde_json::{Value, json};
use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

pub const CHANNELS_24: [u16; 13] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];
pub const CHANNELS_5: [u16; 24] = [
    36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 149,
    153, 157, 161, 165,
];
/// Broadcast data frames per second from one transmitter on one channel taken as an FPV link.
const FPV_MIN_RATE: f64 = 30.0;
/// IEEE OUI public registry (standards-oui.ieee.org): drone makers' prefixes.
const MAKERS: &[([u8; 3], &str)] = &[
    ([0x60, 0x60, 0x1F], "DJI"),
    ([0x48, 0x1C, 0xB9], "DJI"),
    ([0x8C, 0x58, 0x23], "DJI"),
    ([0x0C, 0x9A, 0xE6], "DJI"),
    ([0xE4, 0x7A, 0x2C], "DJI"),
    ([0x88, 0x29, 0x85], "DJI"),
    ([0x58, 0xB8, 0x58], "DJI"),
    ([0x34, 0xD2, 0x62], "DJI"),
    ([0x04, 0xA8, 0x5A], "DJI"),
    ([0x4C, 0x43, 0xF6], "DJI"),
    ([0x9C, 0x5A, 0x8A], "DJI"),
    ([0xC8, 0xA1, 0x62], "DJI"),
    ([0xEC, 0x72, 0xF7], "DJI"),
    ([0x34, 0x91, 0xF0], "DJI"),
    ([0x90, 0x3A, 0xE6], "Parrot"),
    ([0x00, 0x12, 0x1C], "Parrot"),
    ([0x90, 0x03, 0xB7], "Parrot"),
    ([0xA0, 0x14, 0x3D], "Parrot"),
    ([0x00, 0x26, 0x7E], "Parrot"),
    ([0x38, 0x1D, 0x14], "Skydio"),
];
/// Network names drones and their controllers commonly use (upper case, matched anywhere).
const SSIDS: &[(&str, &str)] = &[
    ("DJI", "DJI"),
    ("MAVIC", "DJI"),
    ("PHANTOM", "DJI"),
    ("TELLO", "Ryze/DJI Tello"),
    ("ANAFI", "Parrot"),
    ("BEBOP", "Parrot"),
    ("PARROT", "Parrot"),
    ("SKYDIO", "Skydio"),
    ("AUTEL", "Autel"),
    ("OPENIPC", "OpenIPC FPV"),
    ("OPENHD", "OpenHD FPV"),
];
/// NAN service discovery: public action frame, vendor specific, Wi-Fi Alliance OUI, type 0x13.
const NAN_HEADER: [u8; 6] = [0x04, 0x09, 0x50, 0x6F, 0x9A, 0x13];

pub fn channel_of(freq_mhz: u16) -> u16 {
    match freq_mhz {
        2484 => 14,
        2412..=2472 => (freq_mhz - 2407) / 5,
        5000..=5900 => (freq_mhz - 5000) / 5,
        5925..=7125 => (freq_mhz - 5950) / 5,
        _ => 0,
    }
}

struct Radiotap {
    len: usize,
    freq: Option<u16>,
    dbm: Option<i8>,
    fcs: bool,
}

/// The radiotap fields we use (radiotap.org): Flags (FCS at end), Channel and antenna signal.
fn radiotap(b: &[u8]) -> Option<Radiotap> {
    if b.len() < 8 || b[0] != 0 {
        return None;
    }
    let len = u16::from_le_bytes([b[2], b[3]]) as usize;
    let present = u32::from_le_bytes(b[4..8].try_into().ok()?);
    let mut at = 8;
    let mut word = present;
    // Further presence words follow while bit 31 is set; their fields come after ours.
    while word & 1 << 31 != 0 {
        word = u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?);
        at += 4;
    }
    let h = b.get(..len)?;
    let mut r = Radiotap {
        len,
        freq: None,
        dbm: None,
        fcs: false,
    };
    // (bit, size, alignment): TSFT, Flags, Rate, Channel, FHSS, dBm antenna signal.
    for (bit, size, align) in [
        (0, 8, 8),
        (1, 1, 1),
        (2, 1, 1),
        (3, 4, 2),
        (4, 2, 1),
        (5, 1, 1),
    ] {
        if present & 1 << bit == 0 {
            continue;
        }
        at = at.next_multiple_of(align);
        let f = h.get(at..at + size)?;
        match bit {
            1 => r.fcs = f[0] & 0x10 != 0,
            3 => r.freq = Some(u16::from_le_bytes([f[0], f[1]])),
            5 => r.dbm = Some(f[0] as i8),
            _ => {}
        }
        at += size;
    }
    Some(r)
}

/// Information elements: (id, body).
fn elements(mut b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let (&id, &n) = (b.first()?, b.get(1)?);
        let body = b.get(2..2 + n as usize)?;
        b = &b[2 + n as usize..];
        Some((id, body))
    })
}

/// Service info of the Remote ID service in NAN attributes (Service Descriptor Attribute 0x03).
/// shortcut: field order of the Service Descriptor Attribute from general knowledge of the Wi-Fi Aware spec, unverified against the specification text.
fn nan_service_info(mut a: &[u8]) -> Option<&[u8]> {
    while a.len() >= 3 {
        let n = u16::from_le_bytes([a[1], a[2]]) as usize;
        let (id, body) = (a[0], a.get(3..3 + n)?);
        a = &a[3 + n..];
        if id != 0x03 || body.len() < 9 || body[..6] != sdr_remoteid::NAN_SERVICE_ID {
            continue;
        }
        let ctl = body[8];
        let mut at = 9;
        if ctl & 0x40 != 0 {
            at += 2; // binding bitmap
        }
        for present in [0x04, 0x08] {
            // matching filter, service response filter
            if ctl & present != 0 {
                at += 1 + *body.get(at)? as usize;
            }
        }
        if ctl & 0x10 == 0 {
            continue;
        }
        let n = *body.get(at)? as usize;
        return body.get(at + 1..at + 1 + n);
    }
    None
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent {
        source: 0,
        kind: kind.into(),
        payload,
    }
}

#[derive(Default)]
struct Occupancy {
    frames: u32,
    devices: HashSet<u64>,
    rssi_max: Option<i8>,
}

/// Turns captured frames (radiotap + 802.11) into events. No I/O: the capture loop feeds it.
#[derive(Default)]
pub struct Analyzer {
    labels: Labels,
    key: RandomState,
    channels: BTreeMap<u16, Occupancy>,
    /// Broadcast data frames per (transmitter, frequency) and the last signal strength.
    links: HashMap<(String, u16), (u32, Option<i8>)>,
    hinted: HashSet<String>,
}

impl Analyzer {
    pub fn frame(&mut self, raw: &[u8]) -> Vec<PluginEvent> {
        let mut out = Vec::new();
        let Some(rt) = radiotap(raw) else { return out };
        let mut f = &raw[rt.len..];
        if rt.fcs && f.len() >= 4 {
            f = &f[..f.len() - 4];
        }
        if f.len() < 24 {
            return out;
        }
        let fc = u16::from_le_bytes([f[0], f[1]]);
        let (ty, sub, flags) = ((fc >> 2) & 3, (fc >> 4) & 0xF, fc >> 8);
        let freq = rt.freq.unwrap_or(0);
        let ta = &f[10..16];
        let label = self.labels.label(ta).replace("device", "Wi-Fi");
        let occ = self.channels.entry(freq).or_default();
        occ.frames += 1;
        occ.devices.insert(self.key.hash_one(ta));
        occ.rssi_max = occ.rssi_max.max(rt.dbm);
        let common = |mut p: Value| {
            p["device"] = json!(label);
            p["channel"] = json!(channel_of(freq));
            p["freq_mhz"] = json!(freq);
            if let Some(d) = rt.dbm {
                p["rssi_dbm"] = json!(d);
            }
            p
        };
        let mut rid = |msgs: Vec<sdr_remoteid::Message>, transport: &str| {
            let mut p = common(sdr_remoteid::to_json(&msgs));
            p["source"] = json!("Wi-Fi");
            p["transport"] = json!(transport);
            out.push(event("remote_id", p));
        };
        let mut ssid = None;
        match (ty, sub) {
            (0, 8) | (0, 5) => {
                for (id, d) in elements(f.get(36..).unwrap_or(&[])) {
                    match id {
                        0 => ssid = Some(String::from_utf8_lossy(d).to_string()),
                        221 => {
                            if let Some(m) = sdr_remoteid::from_wifi_vendor_ie(d) {
                                rid(m, "Wi-Fi beacon");
                            }
                        }
                        _ => {}
                    }
                }
            }
            (0, 13) | (0, 14) if f[24..].starts_with(&NAN_HEADER) => {
                if let Some(m) =
                    nan_service_info(&f[30..]).and_then(sdr_remoteid::from_nan_service_info)
                {
                    rid(m, "Wi-Fi NAN");
                }
            }
            // Injected FPV video: broadcast data outside any network (neither to nor from a DS).
            (2, _) if f[4..10] == [0xFF; 6] && flags & 3 == 0 => {
                let l = self.links.entry((label.clone(), freq)).or_default();
                (l.0, l.1) = (l.0 + 1, rt.dbm.or(l.1));
            }
            _ => {}
        }
        if ty == 0 && !self.hinted.contains(&label) {
            // Locally administered (randomised) addresses carry no maker prefix.
            let maker = (ta[0] & 2 == 0)
                .then(|| MAKERS.iter().find(|(o, _)| ta[..3] == *o))
                .flatten()
                .map(|(_, m)| (*m, "maker prefix (OUI)"));
            let by_name = ssid.as_deref().and_then(|s| {
                let up = s.to_uppercase();
                SSIDS
                    .iter()
                    .find(|(p, _)| up.contains(p))
                    .map(|(_, m)| (*m, "network name"))
            });
            if let Some((maker, by)) = maker.or(by_name) {
                self.hinted.insert(label.clone());
                let mut p = common(
                    json!({ "maker": maker, "by": by, "note": "hint only: addresses and names can be spoofed" }),
                );
                if let Some(s) = ssid {
                    p["ssid"] = json!(s);
                }
                out.push(event("wifi_hint", p));
            }
        }
        out
    }

    /// Channel occupancy and FPV links over the last `secs` seconds; starts a new interval.
    pub fn summary(&mut self, secs: f64) -> Vec<PluginEvent> {
        let secs = secs.max(1e-3);
        let chans: Vec<Value> = self
            .channels
            .iter()
            .map(|(f, o)| {
                json!({
                    "channel": channel_of(*f),
                    "freq_mhz": f,
                    "frames": o.frames,
                    "frames_per_s": o.frames as f64 / secs,
                    "devices": o.devices.len(),
                    "rssi_max_dbm": o.rssi_max,
                })
            })
            .collect();
        let mut out = vec![event(
            "wifi_channels",
            json!({ "seconds": secs, "channels": chans }),
        )];
        for ((label, f), (n, dbm)) in self.links.drain() {
            let rate = n as f64 / secs;
            if rate >= FPV_MIN_RATE {
                out.push(event(
                    "wifi_fpv",
                    json!({
                        "device": label,
                        "channel": channel_of(f),
                        "freq_mhz": f,
                        "rssi_dbm": dbm,
                        "packets_per_s": rate,
                        "note": "Wi-Fi FPV link (wfb-ng/OpenIPC-like): presence only, the video is encrypted and not read",
                    }),
                ));
            }
        }
        self.channels.clear();
        out
    }
}

/// A running capture; dropping it stops the capture.
pub struct Sensor {
    rx: mpsc::Receiver<PluginEvent>,
    stop: Arc<AtomicBool>,
}

impl Sensor {
    /// Captures on `iface` (already in monitor mode), hopping over `channels` with `iw` every
    /// `dwell_ms`; one channel stays fixed, none leaves the interface where it is.
    pub fn start(iface: &str, channels: &[u16], dwell_ms: u64) -> Self {
        let (tx, rx) = mpsc::sync_channel(4096);
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(all(target_os = "linux", feature = "monitor"))]
        {
            let (iface, channels, s) = (iface.to_string(), channels.to_vec(), stop.clone());
            let err = tx.clone();
            let spawned = std::thread::Builder::new()
                .name("wifi".into())
                .spawn(move || {
                    if let Err(e) = linux::run(&iface, &channels, dwell_ms, &tx, &s) {
                        let _ = tx.try_send(status("error", &e));
                    }
                });
            if let Err(e) = spawned {
                let _ = err.try_send(status("error", &e.to_string()));
            }
        }
        #[cfg(not(all(target_os = "linux", feature = "monitor")))]
        {
            let _ = (iface, channels, dwell_ms);
            let _ = tx.try_send(status(
                "error",
                "The Wi-Fi sensor needs Linux and a dongle in monitor mode: run it on a Linux PC or the Raspberry Pi node.",
            ));
        }
        Self { rx, stop }
    }

    /// Events received since the last call.
    pub fn poll(&self) -> Vec<PluginEvent> {
        self.rx.try_iter().collect()
    }
}

impl Drop for Sensor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn status(state: &str, message: &str) -> PluginEvent {
    event("wifi_status", json!({ "state": state, "message": message }))
}

/// A network from the Mac's own Wi-Fi scan, before its address is replaced by a label.
pub struct ScannedNetwork {
    /// Withheld by macOS without Location access; never sent on.
    pub bssid: Option<String>,
    pub ssid: Option<String>,
    pub channel: u16,
    /// CoreWLAN's channel band: 1 = 2.4 GHz, 2 = 5 GHz, 3 = 6 GHz, 0 = unknown.
    pub band: isize,
    pub rssi_dbm: isize,
    pub noise_dbm: isize,
}

/// "2.4 GHz", "5 GHz" or "6 GHz": CoreWLAN's band, or the channel number's when unknown.
pub fn band_name(band: isize, channel: u16) -> &'static str {
    match (band, channel) {
        (1, _) | (0, 1..=14) => "2.4 GHz",
        (3, _) => "6 GHz",
        _ => "5 GHz",
    }
}

/// The `wifi_scan` event. A BSSID becomes "Wi-Fi #N" (numbered per session, kept in memory only)
/// and is never sent; without one (no Location access) a network keeps only channel and levels,
/// with `id: null`.
pub fn scan_event(labels: &mut Labels, nets: &[ScannedNetwork]) -> PluginEvent {
    let networks: Vec<Value> = nets
        .iter()
        .map(|n| {
            let id = n
                .bssid
                .as_deref()
                .filter(|b| !b.is_empty())
                .map(|b| labels.label(b.to_ascii_lowercase().as_bytes()).replace("device", "Wi-Fi"));
            json!({
                "id": id,
                "ssid": n.ssid.as_deref().filter(|s| !s.is_empty()),
                "channel": n.channel,
                "band": band_name(n.band, n.channel),
                "rssi_dbm": n.rssi_dbm,
                // macOS reports 0 when it did not measure the noise.
                "noise_dbm": (n.noise_dbm != 0).then_some(n.noise_dbm),
            })
        })
        .collect();
    event("wifi_scan", json!({ "networks": networks }))
}

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::{Location, MacScanner, location_status, request_location, scan};

/// One scan of nearby networks through NetworkManager (`nmcli`), as the Linux desktop has it.
#[cfg(target_os = "linux")]
pub fn scan() -> Result<Vec<ScannedNetwork>, String> {
    let out = std::process::Command::new("nmcli")
        .args(["-t", "-f", "BSSID,SSID,CHAN,FREQ,SIGNAL", "device", "wifi", "list"])
        .output()
        .map_err(|e| format!("cannot run nmcli (NetworkManager) for a Wi-Fi scan: {e}"))?;
    if !out.status.success() {
        return Err(format!("nmcli: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(parse_nmcli(&String::from_utf8_lossy(&out.stdout)))
}

/// `nmcli -t -f BSSID,SSID,CHAN,FREQ,SIGNAL device wifi list` lines (`:` between fields, `\:`
/// inside them). nmcli gives the signal as 0-100 %; taken as dBm = % / 2 - 100, its own mapping.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_nmcli(text: &str) -> Vec<ScannedNetwork> {
    text.lines()
        .filter_map(|line| {
            let mut f = vec![String::new()];
            let mut esc = false;
            for c in line.chars() {
                match (esc, c) {
                    (false, '\\') => esc = true,
                    (false, ':') => f.push(String::new()),
                    _ => {
                        esc = false;
                        f.last_mut()?.push(c);
                    }
                }
            }
            let [bssid, ssid, chan, freq, signal] = f.as_slice() else { return None };
            let freq: u32 = freq.split_whitespace().next()?.parse().ok()?;
            Some(ScannedNetwork {
                bssid: Some(bssid.clone()).filter(|b| !b.is_empty()),
                ssid: Some(ssid.clone()).filter(|s| !s.is_empty()),
                channel: chan.parse().ok()?,
                band: match freq { ..3000 => 1, 5925.. => 3, _ => 2 },
                rssi_dbm: signal.parse::<isize>().ok()? / 2 - 100,
                noise_dbm: 0,
            })
        })
        .collect()
}

/// A channel's centre frequency in MHz from CoreWLAN's band (see [`ScannedNetwork::band`]) and
/// its number; 0 when unknown.
pub fn freq_of(band: isize, channel: u16) -> u32 {
    let ch = channel as u32;
    match (band_name(band, channel), ch) {
        (_, 0) => 0,
        ("2.4 GHz", 14) => 2484,
        ("2.4 GHz", _) => 2407 + 5 * ch,
        ("6 GHz", _) => 5950 + 5 * ch,
        _ => 5000 + 5 * ch,
    }
}

#[cfg(all(target_os = "linux", feature = "monitor"))]
mod linux {
    use super::*;
    use std::time::{Duration, Instant};

    fn set_channel(iface: &str, ch: u16) -> Result<(), String> {
        let s = std::process::Command::new("iw")
            .args(["dev", iface, "set", "channel", &ch.to_string()])
            .status()
            .map_err(|e| format!("cannot run iw: {e}"))?;
        s.success()
            .then_some(())
            .ok_or_else(|| format!("iw could not set {iface} to channel {ch}"))
    }

    pub fn run(
        iface: &str,
        channels: &[u16],
        dwell_ms: u64,
        tx: &mpsc::SyncSender<PluginEvent>,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        let e = |e: pcap::Error| format!("{iface}: {e}");
        let mut cap = pcap::Capture::from_device(iface)
            .map_err(e)?
            .immediate_mode(true)
            .timeout(100)
            .open()
            .map_err(e)?;
        if cap.get_datalink() != pcap::Linktype::IEEE802_11_RADIOTAP {
            return Err(format!(
                "{iface} is not in monitor mode (try: sudo ip link set {iface} down; sudo iw dev {iface} set type monitor; sudo ip link set {iface} up)"
            ));
        }
        let mut hop = !channels.is_empty();
        if let Some(&c) = channels.first()
            && let Err(m) = set_channel(iface, c)
        {
            let _ = tx.try_send(status(
                "error",
                &format!("{m}; staying on the current channel"),
            ));
            hop = false;
        }
        hop &= channels.len() > 1;
        let _ = tx.try_send(status("scanning", &format!("Listening on {iface}")));
        let mut a = Analyzer::default();
        let (mut hopped, mut summed, mut k) = (Instant::now(), Instant::now(), 0);
        let dwell = Duration::from_millis(dwell_ms.max(50));
        while !stop.load(Ordering::Relaxed) {
            match cap.next_packet() {
                Ok(p) => a
                    .frame(p.data)
                    .into_iter()
                    .for_each(|ev| _ = tx.try_send(ev)),
                Err(pcap::Error::TimeoutExpired) => {}
                Err(err) => return Err(e(err)),
            }
            if hop && hopped.elapsed() >= dwell {
                k = (k + 1) % channels.len();
                if let Err(m) = set_channel(iface, channels[k]) {
                    let _ = tx.try_send(status("error", &format!("{m}; channel hopping stopped")));
                    hop = false;
                }
                hopped = Instant::now();
            }
            if summed.elapsed() >= Duration::from_secs(1) {
                let secs = summed.elapsed().as_secs_f64();
                a.summary(secs)
                    .into_iter()
                    .for_each(|ev| _ = tx.try_send(ev));
                summed = Instant::now();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_remoteid::{Location, Message, encode};

    #[test]
    fn nmcli_lines_and_frequencies() {
        let n = parse_nmcli("00\\:11\\:22\\:33\\:44\\:55:Caf\\:e:6:2437 MHz:70\n00\\:11\\:22\\:33\\:44\\:66::36:5180 MHz:40\nbroken line\n");
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].bssid.as_deref(), Some("00:11:22:33:44:55"));
        assert_eq!(n[0].ssid.as_deref(), Some("Caf:e"));
        assert_eq!((n[0].channel, n[0].band, n[0].rssi_dbm), (6, 1, -65));
        assert_eq!((n[1].ssid.as_deref(), n[1].band, n[1].rssi_dbm), (None, 2, -80));
        assert_eq!(freq_of(1, 6), 2437);
        assert_eq!(freq_of(0, 14), 2484);
        assert_eq!(freq_of(2, 36), 5180);
        assert_eq!(freq_of(3, 5), 5975);
        assert_eq!(freq_of(0, 0), 0);
        for f in [2412u16, 2484, 5180, 5975] {
            let b = if f < 3000 { 1 } else if f >= 5925 { 3 } else { 2 };
            assert_eq!(freq_of(b, channel_of(f)), f as u32);
        }
    }

    /// Radiotap: Flags (FCS present), Channel, antenna signal; 8 + 1 + pad + 4 + 1 = 15 bytes.
    fn radiotap_hdr(freq: u16, dbm: i8) -> Vec<u8> {
        let present: u32 = 1 << 1 | 1 << 3 | 1 << 5;
        let mut h = vec![0, 0, 0, 0];
        h.extend(present.to_le_bytes());
        h.push(0x10); // Flags: FCS at the end
        h.push(0); // pad to 2
        h.extend(freq.to_le_bytes());
        h.extend(0x00A0u16.to_le_bytes());
        h.push(dbm as u8);
        let n = h.len() as u16;
        h[2..4].copy_from_slice(&n.to_le_bytes());
        h
    }

    fn mgmt(sub: u8, ta: [u8; 6], body: &[u8]) -> Vec<u8> {
        let mut f = vec![sub << 4, 0, 0, 0];
        f.extend([0xFF; 6]);
        f.extend(ta);
        f.extend(ta);
        f.extend([0, 0]);
        f.extend(body);
        f
    }

    fn beacon(ta: [u8; 6], ssid: &str, extra: &[u8]) -> Vec<u8> {
        let mut body = vec![0; 8];
        body.extend([0x64, 0, 0x21, 0]);
        body.extend([0, ssid.len() as u8]);
        body.extend(ssid.as_bytes());
        body.extend(extra);
        mgmt(8, ta, &body)
    }

    fn captured(freq: u16, dbm: i8, frame: &[u8]) -> Vec<u8> {
        let mut v = radiotap_hdr(freq, dbm);
        v.extend(frame);
        v.extend([0xDE, 0xAD, 0xBE, 0xEF]); // FCS
        v
    }

    fn pack() -> Vec<u8> {
        let l = Location {
            status: 2,
            lat: Some(55.7),
            lon: Some(12.6),
            height_m: Some(40.0),
            ..Location::default()
        };
        encode(
            2,
            &Message::Pack(vec![
                Message::BasicId {
                    id_type: 1,
                    ua_type: 2,
                    id: "SN-WIFI-1".into(),
                },
                Message::Location(l),
            ]),
        )
    }

    #[test]
    fn remote_id_beacon_and_hints_without_addresses() {
        let mut ie = vec![221, 0, 0xFA, 0x0B, 0xBC, 0x0D, 1];
        ie.extend(pack());
        ie[1] = (ie.len() - 2) as u8;
        let dji = [0x60, 0x60, 0x1F, 0x12, 0x34, 0x56];
        let mut a = Analyzer::default();
        let ev = a.frame(&captured(2437, -48, &beacon(dji, "SN-WIFI-1", &ie)));
        let kinds: Vec<&str> = ev.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["remote_id", "wifi_hint"]);
        let r = &ev[0].payload;
        assert_eq!(
            (
                r["id"].as_str(),
                r["source"].as_str(),
                r["transport"].as_str()
            ),
            (Some("SN-WIFI-1"), Some("Wi-Fi"), Some("Wi-Fi beacon"))
        );
        assert_eq!(
            (
                r["channel"].as_u64(),
                r["rssi_dbm"].as_i64(),
                r["height_m"].as_f64()
            ),
            (Some(6), Some(-48), Some(40.0))
        );
        assert_eq!(
            (
                ev[1].payload["maker"].as_str(),
                ev[1].payload["device"].as_str()
            ),
            (Some("DJI"), Some("Wi-Fi #1"))
        );
        // Hints come once per transmitter; names are hints too.
        assert_eq!(
            a.frame(&captured(2437, -48, &beacon(dji, "x", &[]))).len(),
            0
        );
        let ev = a.frame(&captured(
            2412,
            -60,
            &beacon([2, 0, 0, 0, 0, 9], "TELLO-AB12CD", &[]),
        ));
        assert_eq!(
            (
                ev[0].payload["maker"].as_str(),
                ev[0].payload["by"].as_str()
            ),
            (Some("Ryze/DJI Tello"), Some("network name"))
        );
        let all = format!("{:?}", ev);
        assert!(
            !all.contains("60:60")
                && !all.contains("60601F")
                && !all.to_lowercase().contains("60601f")
        );
    }

    #[test]
    fn remote_id_in_nan() {
        let mut info = vec![5];
        info.extend(pack());
        let mut sda = sdr_remoteid::NAN_SERVICE_ID.to_vec();
        sda.extend([1, 0, 0x10, info.len() as u8]); // instance, requestor, control: service info present
        sda.extend(&info);
        let mut body = NAN_HEADER.to_vec();
        body.extend([0x03]);
        body.extend((sda.len() as u16).to_le_bytes());
        body.extend(&sda);
        let mut a = Analyzer::default();
        let ev = a.frame(&captured(5745, -70, &mgmt(13, [2, 1, 1, 1, 1, 1], &body)));
        assert_eq!(ev.len(), 1);
        assert_eq!(
            (
                ev[0].payload["transport"].as_str(),
                ev[0].payload["channel"].as_u64()
            ),
            (Some("Wi-Fi NAN"), Some(149))
        );
        assert_eq!(ev[0].payload["lat"], 55.7);
    }

    #[test]
    fn fpv_link_and_occupancy() {
        let mut a = Analyzer::default();
        let data = |ta: [u8; 6]| {
            let mut f = vec![0x08, 0, 0, 0];
            f.extend([0xFF; 6]);
            f.extend(ta);
            f.extend(ta);
            f.extend([0, 0]);
            f.extend([0x55; 100]); // payload: never read
            f
        };
        for _ in 0..80 {
            a.frame(&captured(5805, -55, &data([0x57, 0x42, 1, 2, 3, 4])));
        }
        a.frame(&captured(5805, -80, &data([2, 9, 9, 9, 9, 9])));
        let ev = a.summary(1.0);
        assert_eq!(ev.len(), 2);
        let ch = &ev[0].payload["channels"][0];
        assert_eq!(
            (
                ch["channel"].as_u64(),
                ch["frames"].as_u64(),
                ch["devices"].as_u64()
            ),
            (Some(161), Some(81), Some(2))
        );
        let fpv = &ev[1].payload;
        assert_eq!(
            (
                fpv["device"].as_str(),
                fpv["packets_per_s"].as_f64(),
                fpv["rssi_dbm"].as_i64()
            ),
            (Some("Wi-Fi #1"), Some(80.0), Some(-55))
        );
        assert_eq!(a.summary(1.0).len(), 1, "a new interval starts empty");
        // Truncated or foreign captures are ignored.
        assert!(a.frame(&[0, 0, 200, 0, 0, 0, 0, 0]).is_empty() && a.frame(&[1; 30]).is_empty());
    }
    #[test]
    fn mac_scan_labels_networks_and_hides_addresses() {
        let net = |bssid: Option<&str>, ssid: &str, channel, band, rssi| ScannedNetwork {
            bssid: bssid.map(Into::into),
            ssid: Some(ssid.into()),
            channel,
            band,
            rssi_dbm: rssi,
            noise_dbm: -92,
        };
        let mut labels = Labels::default();
        let nets = [
            net(Some("aa:bb:cc:00:11:22"), "Home", 6, 1, -50),
            net(Some("AA:BB:CC:00:11:22"), "Home", 6, 1, -52),
            net(Some("aa:bb:cc:00:11:33"), "", 37, 3, -70),
            net(None, "", 36, 0, -80),
        ];
        let ev = scan_event(&mut labels, &nets);
        assert_eq!(ev.kind, "wifi_scan");
        let text = ev.payload.to_string();
        assert!(!text.to_lowercase().contains("aa:bb"), "a BSSID leaked: {text}");
        let n = ev.payload["networks"].as_array().unwrap();
        let ids: Vec<Option<&str>> = n.iter().map(|x| x["id"].as_str()).collect();
        assert_eq!(ids, [Some("Wi-Fi #1"), Some("Wi-Fi #1"), Some("Wi-Fi #2"), None]);
        let bands: Vec<&str> = n.iter().map(|x| x["band"].as_str().unwrap()).collect();
        assert_eq!(bands, ["2.4 GHz", "2.4 GHz", "6 GHz", "5 GHz"]);
        assert!(n[2]["ssid"].is_null() && n[3]["rssi_dbm"].as_i64() == Some(-80));
        assert_eq!(band_name(0, 11), "2.4 GHz");
    }
}
