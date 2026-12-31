//! Meshtastic over-the-air packets: 16-byte clear header, AES-CTR payload holding a `Data` protobuf.
//! Sources: meshtastic.org docs (mesh algorithm, encryption technical reference), the
//! meshtastic/protobufs definitions and the firmware's region table and frequency slot rule
//! (see KNOWLEDGE.md § Provenance, THIRD_PARTY.md).

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use base64::Engine;
use sdr_plugin_api::Labels;
use serde_json::{Map, Value, json};

/// The published default channel key (`AQ==`, PSK index 1).
pub const DEFAULT_KEY: [u8; 16] = [
    0xd4, 0xf1, 0xbb, 0x3a, 0x20, 0x29, 0x07, 0x59, 0xf0, 0xbc, 0xff, 0xab, 0xcf, 0x4e, 0x69, 0x01,
];

/// Channel names of the modem presets; the default channel is named after its preset (LongModerate's is "LongMod").
pub const PRESET_CHANNELS: &[&str] = &[
    "LongFast",
    "LongSlow",
    "LongMod",
    "LongTurbo",
    "VLongSlow",
    "MediumSlow",
    "MediumFast",
    "ShortSlow",
    "ShortFast",
    "ShortTurbo",
];

/// Region band edges in kHz, from the firmware's region table: (protobuf RegionCode, name, start, end).
/// Every region there has zero channel spacing, so the channels sit one bandwidth apart.
pub const REGIONS: &[(u64, &str, u32, u32)] = &[
    (1, "US", 902_000, 928_000),
    (2, "EU_433", 433_000, 434_000),
    (3, "EU_868", 869_400, 869_650),
    (4, "CN", 470_000, 510_000),
    (5, "JP", 920_500, 923_500),
    (6, "ANZ", 915_000, 928_000),
    (7, "KR", 920_000, 923_000),
    (8, "TW", 920_000, 925_000),
    (9, "RU", 868_700, 869_200),
    (10, "IN", 865_000, 867_000),
    (11, "NZ_865", 864_000, 868_000),
    (12, "TH", 920_000, 925_000),
    (14, "UA_433", 433_000, 434_700),
    (15, "UA_868", 868_000, 868_600),
    (16, "MY_433", 433_000, 435_000),
    (17, "MY_919", 919_000, 924_000),
    (18, "SG_923", 917_000, 925_000),
    (19, "PH_433", 433_000, 434_700),
    (20, "PH_868", 868_000, 869_400),
    (21, "PH_915", 915_000, 918_000),
    (22, "ANZ_433", 433_050, 434_790),
    (23, "KZ_433", 433_075, 434_775),
    (24, "KZ_863", 863_000, 868_000),
    (25, "NP_865", 865_000, 868_000),
    (26, "BR_902", 902_000, 907_500),
];

/// Modem preset names (as in `crate::PRESETS`) in protobuf ModemPreset order.
const MODEM_PRESETS: &[&str] = &[
    "LongFast",
    "LongSlow",
    "VeryLongSlow",
    "MediumSlow",
    "MediumFast",
    "ShortSlow",
    "ShortFast",
    "LongModerate",
    "ShortTurbo",
    "LongTurbo",
];

/// The firmware's channel-name hash (djb2).
fn djb2(s: &str) -> u32 {
    s.bytes().fold(5381u32, |h, c| h.wrapping_mul(33).wrapping_add(c as u32))
}

/// Centre frequency, Hz, of a channel on a region (`REGIONS` name) and preset (`crate::PRESETS` name):
/// slot = hash of the channel name mod the channels that fit, as the firmware picks it. An empty
/// channel name is the preset's default channel. None for an unknown region or preset, or one wider than the region.
pub fn frequency_hz(region: &str, preset: &str, channel: &str) -> Option<f64> {
    let &(_, _, start, end) = REGIONS.iter().find(|r| r.1 == region)?;
    let bw = crate::PRESETS.iter().find(|p| p.0 == preset && p.3 == crate::SYNC_MESHTASTIC)?.2 / 1e3;
    let n = ((end - start) as f64 / bw).floor() as u32;
    let name = match channel {
        "" if preset == "LongModerate" => "LongMod",
        "" => preset,
        c => c,
    };
    let slot = djb2(name).checked_rem(n)?;
    Some((start as f64 + bw / 2.0 + slot as f64 * bw) * 1e3)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub channel: String,
    /// Empty: no encryption.
    pub key: Vec<u8>,
    pub hash: u8,
}

impl Key {
    pub fn new(channel: &str, key: Vec<u8>) -> Self {
        let hash = channel
            .bytes()
            .chain(key.iter().copied())
            .fold(0, |a, b| a ^ b);
        Self {
            channel: channel.into(),
            key,
            hash,
        }
    }

    /// From a base64 PSK as shown in the apps; a 1-byte PSK n selects the default key with n-1 added to its last byte.
    pub fn parse(channel: &str, b64: &str) -> Result<Self, String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("key for {channel}: {e}"))?;
        let key = match raw.len() {
            0 => Vec::new(),
            1 if raw[0] == 0 => Vec::new(),
            1 => {
                let mut k = DEFAULT_KEY.to_vec();
                k[15] = k[15].wrapping_add(raw[0] - 1);
                k
            }
            16 | 32 => raw,
            n => return Err(format!("key for {channel}: {n} bytes, need 1, 16 or 32")),
        };
        Ok(Self::new(channel, key))
    }
}

/// Default-key candidates for every preset channel name (tests; the channel tries only user keys).
pub fn default_keys() -> Vec<Key> {
    PRESET_CHANNELS
        .iter()
        .map(|c| Key::new(c, DEFAULT_KEY.to_vec()))
        .collect()
}

/// AES-CTR with nonce = packet id (u64 LE) | sender (u32 LE) | block counter (u32 BE). Encrypts and decrypts.
pub fn crypt(key: &[u8], id: u32, from: u32, data: &[u8]) -> Vec<u8> {
    match key.len() {
        16 => ctr(
            &aes::Aes128::new_from_slice(key).expect("16-byte key"),
            id,
            from,
            data,
        ),
        32 => ctr(
            &aes::Aes256::new_from_slice(key).expect("32-byte key"),
            id,
            from,
            data,
        ),
        _ => data.to_vec(),
    }
}

fn ctr(cipher: &impl BlockCipherEncrypt<BlockSize = aes::cipher::consts::U16>, id: u32, from: u32, data: &[u8]) -> Vec<u8> {
    data.chunks(16)
        .enumerate()
        .flat_map(|(i, chunk)| {
            let mut block = [0u8; 16];
            block[..8].copy_from_slice(&(id as u64).to_le_bytes());
            block[8..12].copy_from_slice(&from.to_le_bytes());
            block[12..].copy_from_slice(&(i as u32).to_be_bytes());
            cipher.encrypt_block((&mut block).into());
            chunk
                .iter()
                .zip(block)
                .map(|(a, b)| a ^ b)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Minimal protobuf reader: (field number, value).
#[derive(Debug, Clone, Copy)]
enum Pb<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    I32(u32),
    I64,
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let (&x, rest) = b.split_first()?;
        *b = rest;
        v |= ((x & 0x7F) as u64) << shift;
        if x & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (h, t) = (b.get(..n)?, b.get(n..)?);
    *b = t;
    Some(h)
}

fn fields(mut b: &[u8]) -> Option<Vec<(u64, Pb<'_>)>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let tag = varint(&mut b)?;
        let v = match tag & 7 {
            0 => Pb::Int(varint(&mut b)?),
            1 => take(&mut b, 8).map(|_| Pb::I64)?,
            2 => {
                let n = varint(&mut b)? as usize;
                Pb::Bytes(take(&mut b, n)?)
            }
            5 => Pb::I32(u32::from_le_bytes(take(&mut b, 4)?.try_into().ok()?)),
            _ => return None,
        };
        if tag >> 3 == 0 {
            return None;
        }
        out.push((tag >> 3, v));
    }
    Some(out)
}

fn get<'a>(f: &[(u64, Pb<'a>)], n: u64) -> Option<Pb<'a>> {
    f.iter().rev().find(|x| x.0 == n).map(|x| x.1)
}

fn bytes<'a>(f: &[(u64, Pb<'a>)], n: u64) -> Option<&'a [u8]> {
    match get(f, n)? {
        Pb::Bytes(b) => Some(b),
        _ => None,
    }
}

fn string(f: &[(u64, Pb<'_>)], n: u64) -> Option<String> {
    bytes(f, n).map(|b| String::from_utf8_lossy(b).into_owned())
}

fn int(f: &[(u64, Pb<'_>)], n: u64) -> Option<u64> {
    match get(f, n)? {
        Pb::Int(v) => Some(v),
        _ => None,
    }
}

fn fixed32(f: &[(u64, Pb<'_>)], n: u64) -> Option<u32> {
    match get(f, n)? {
        Pb::I32(v) => Some(v),
        _ => None,
    }
}

fn float(f: &[(u64, Pb<'_>)], n: u64) -> Option<f64> {
    fixed32(f, n).map(|v| f32::from_bits(v) as f64)
}

/// A repeated fixed32 field, packed or not.
fn fixed32s(f: &[(u64, Pb<'_>)], n: u64) -> Vec<u32> {
    f.iter()
        .filter(|x| x.0 == n)
        .flat_map(|x| match x.1 {
            Pb::I32(v) => vec![v],
            Pb::Bytes(b) => b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// A repeated int32 field, packed or not.
fn int32s(f: &[(u64, Pb<'_>)], n: u64) -> Vec<i32> {
    f.iter()
        .filter(|x| x.0 == n)
        .flat_map(|x| match x.1 {
            Pb::Int(v) => vec![v as i32],
            Pb::Bytes(mut b) => std::iter::from_fn(|| varint(&mut b)).map(|v| v as i32).collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// A RouteDiscovery (traceroute): the nodes each way as labels, SNRs in dB (sent ×4).
fn route(f: &[(u64, Pb<'_>)], labels: &mut Labels, m: &mut Map<String, Value>) {
    let mut nodes = |n| fixed32s(f, n).iter().map(|id| crate::node_label(labels, &id.to_le_bytes())).collect::<Vec<_>>();
    let (towards, back) = (nodes(1), nodes(3));
    let snr = |n| int32s(f, n).iter().map(|v| *v as f64 / 4.0).collect::<Vec<_>>();
    m.insert("route".into(), json!(towards));
    m.insert("snr_towards_db".into(), json!(snr(2)));
    m.insert("route_back".into(), json!(back));
    m.insert("snr_back_db".into(), json!(snr(4)));
}

const ROUTING_ERRORS: &[(u64, &str)] = &[
    (1, "no route"),
    (2, "negative acknowledgement"),
    (3, "timeout"),
    (4, "no interface"),
    (5, "max retransmit"),
    (6, "no channel"),
    (7, "too large"),
    (8, "no response"),
    (9, "duty cycle limit"),
    (32, "bad request"),
    (33, "not authorized"),
    (34, "PKI failed"),
    (35, "PKI unknown public key"),
    (36, "admin bad session key"),
    (37, "admin public key unauthorized"),
    (38, "rate limit exceeded"),
    (39, "PKI send failed (public key)"),
];

/// Decodes a received packet into the `mesh` event payload. None if it is too short to be Meshtastic.
/// Node numbers become per-session labels; positions are rounded to about 1 km.
pub fn decode(pkt: &[u8], keys: &[Key], labels: &mut Labels) -> Option<Value> {
    if pkt.len() < 16 {
        return None;
    }
    let u32_at = |i: usize| u32::from_le_bytes(pkt[i..i + 4].try_into().unwrap());
    let (to, from, id, flags, hash) = (u32_at(0), u32_at(4), u32_at(8), pkt[12], pkt[13]);
    let mut m = Map::new();
    m.insert("network".into(), json!("meshtastic"));
    m.insert("from".into(), json!(crate::node_label(labels, &from.to_le_bytes())));
    let to = if to == u32::MAX { "broadcast".into() } else { crate::node_label(labels, &to.to_le_bytes()) };
    m.insert("to".into(), json!(to));
    m.insert("id".into(), json!(id));
    m.insert("hop_limit".into(), json!(flags & 7));
    m.insert("hop_start".into(), json!(flags >> 5));
    m.insert("want_ack".into(), json!(flags & 8 != 0));
    m.insert("channel_hash".into(), json!(hash));
    // A wrong key still "decrypts"; the protobuf has to parse and carry a port number to count.
    let found = keys.iter().filter(|k| k.hash == hash).find_map(|k| {
        let plain = crypt(&k.key, id, from, &pkt[16..]);
        let f = fields(&plain)?;
        let port = int(&f, 1).filter(|p| *p > 0)?;
        Some((k, port, bytes(&f, 2).unwrap_or_default().to_vec()))
    });
    let Some((key, port, payload)) = found else {
        m.insert("kind".into(), json!("encrypted"));
        return Some(Value::Object(m));
    };
    m.insert("channel".into(), json!(key.channel));
    m.insert("portnum".into(), json!(port));
    let f = fields(&payload).unwrap_or_default();
    let deg = |f: &[(u64, Pb<'_>)], n| fixed32(f, n).map(|v| crate::round_1km(v as i32 as f64 * 1e-7));
    let kind = match port {
        1 => {
            m.insert("text".into(), json!(String::from_utf8_lossy(&payload)));
            "text"
        }
        3 => {
            m.insert("lat".into(), json!(deg(&f, 1)));
            m.insert("lon".into(), json!(deg(&f, 2)));
            m.insert("alt_m".into(), json!(int(&f, 3).map(|v| v as i32)));
            "position"
        }
        4 => {
            m.insert("name".into(), json!(string(&f, 2)));
            m.insert("short_name".into(), json!(string(&f, 3)));
            m.insert("hw_model".into(), json!(int(&f, 5)));
            "nodeinfo"
        }
        5 => match (int(&f, 3), bytes(&f, 1).or(bytes(&f, 2)).and_then(fields)) {
            (Some(0), _) => "ack",
            (Some(e), _) => {
                let name = ROUTING_ERRORS.iter().find(|r| r.0 == e).map_or(json!(e), |r| json!(r.1));
                m.insert("error".into(), name);
                "routing error"
            }
            (None, Some(r)) => {
                route(&r, labels, &mut m);
                if bytes(&f, 1).is_some() { "route request" } else { "route reply" }
            }
            (None, None) => "routing",
        },
        8 => {
            // The waypoint's own place, not the sender's: kept apart from lat/lon so the map does not move the node.
            m.insert(
                "waypoint".into(),
                json!({ "name": string(&f, 6), "description": string(&f, 7), "lat": deg(&f, 2), "lon": deg(&f, 3) }),
            );
            "waypoint"
        }
        70 => {
            route(&f, labels, &mut m);
            "traceroute"
        }
        71 => {
            let neighbours: Vec<Value> = f
                .iter()
                .filter(|x| x.0 == 4)
                .filter_map(|x| match x.1 {
                    Pb::Bytes(b) => fields(b),
                    _ => None,
                })
                .map(|n| {
                    let node = int(&n, 1).map(|id| crate::node_label(labels, &(id as u32).to_le_bytes()));
                    json!({ "node": node, "snr_db": float(&n, 2) })
                })
                .collect();
            m.insert("neighbours".into(), json!(neighbours));
            "neighbour info"
        }
        73 => {
            m.insert("name".into(), json!(string(&f, 1)));
            m.insert("short_name".into(), json!(string(&f, 2)));
            m.insert("hw_model".into(), json!(int(&f, 4)));
            m.insert("firmware".into(), json!(string(&f, 5)));
            let region = int(&f, 6).unwrap_or(0);
            m.insert("region".into(), REGIONS.iter().find(|r| r.0 == region).map_or(json!(region), |r| json!(r.1)));
            let preset = int(&f, 7).unwrap_or(0);
            m.insert("modem_preset".into(), MODEM_PRESETS.get(preset as usize).map_or(json!(preset), |p| json!(p)));
            m.insert("default_channel".into(), json!(int(&f, 8) == Some(1)));
            m.insert("lat".into(), json!(deg(&f, 9)));
            m.insert("lon".into(), json!(deg(&f, 10)));
            m.insert("alt_m".into(), json!(int(&f, 11).map(|v| v as i32)));
            m.insert("online_nodes".into(), json!(int(&f, 13)));
            "map report"
        }
        67 => {
            if let Some(d) = bytes(&f, 2).and_then(fields) {
                m.insert("battery".into(), json!(int(&d, 1)));
                m.insert("voltage".into(), json!(float(&d, 2)));
                m.insert("channel_util".into(), json!(float(&d, 3)));
                m.insert("air_util_tx".into(), json!(float(&d, 4)));
                m.insert("uptime_s".into(), json!(int(&d, 5)));
            }
            if let Some(e) = bytes(&f, 3).and_then(fields) {
                m.insert("temperature".into(), json!(float(&e, 1)));
                m.insert("humidity".into(), json!(float(&e, 2)));
                m.insert("pressure".into(), json!(float(&e, 3)));
            }
            // Particles in µg/m³ (PM1.0, PM2.5, PM10, standard), CO₂ in ppm.
            if let Some(a) = bytes(&f, 4).and_then(fields) {
                for (n, k) in [(1, "pm1_0"), (2, "pm2_5"), (3, "pm10"), (13, "co2")] {
                    if let Some(v) = int(&a, n) {
                        m.insert(k.into(), json!(v));
                    }
                }
            }
            // Volts and milliamps of the power monitor's first three channels.
            if let Some(p) = bytes(&f, 5).and_then(fields) {
                for (n, k) in (1..).zip(["ch1_voltage", "ch1_current", "ch2_voltage", "ch2_current", "ch3_voltage", "ch3_current"]) {
                    if let Some(v) = float(&p, n) {
                        m.insert(k.into(), json!(v));
                    }
                }
            }
            "telemetry"
        }
        _ => "other",
    };
    m.insert("kind".into(), json!(kind));
    Some(Value::Object(m))
}

/// Protobuf and packet building, for tests and the demo radio.
pub mod synth {
    use super::*;

    fn varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return out;
            }
            out.push(b | 0x80);
        }
    }

    pub fn pb_int(n: u64, v: u64) -> Vec<u8> {
        let mut out = varint(n << 3);
        out.extend(varint(v));
        out
    }

    pub fn pb_bytes(n: u64, b: &[u8]) -> Vec<u8> {
        let mut out = varint(n << 3 | 2);
        out.push(b.len() as u8);
        out.extend(b);
        out
    }

    pub fn pb_fixed32(n: u64, v: u32) -> Vec<u8> {
        let mut out = varint(n << 3 | 5);
        out.extend(v.to_le_bytes());
        out
    }

    /// A broadcast packet from `from` on the default LongFast channel carrying `portnum`/`payload`.
    pub fn packet(from: u32, id: u32, portnum: u64, payload: &[u8]) -> Vec<u8> {
        packet_on(&Key::new("LongFast", DEFAULT_KEY.to_vec()), from, id, portnum, payload)
    }

    /// The same on the channel `key` (three hops, as the apps send).
    pub fn packet_on(key: &Key, from: u32, id: u32, portnum: u64, payload: &[u8]) -> Vec<u8> {
        let mut data = pb_int(1, portnum);
        data.extend(pb_bytes(2, payload));
        let mut pkt = Vec::new();
        pkt.extend(u32::MAX.to_le_bytes());
        pkt.extend(from.to_le_bytes());
        pkt.extend(id.to_le_bytes());
        pkt.extend([0x63, key.hash, 0, 0]);
        pkt.extend(crypt(&key.key, id, from, &data));
        pkt
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn varint_helper() {
        assert_eq!(pb_int(1, 300), [0x08, 0xAC, 0x02]);
    }

    #[test]
    fn default_key_and_hash() {
        assert_eq!(Key::parse("LongFast", "AQ==").unwrap().key, DEFAULT_KEY);
        assert_eq!(
            Key::parse("LongFast", "1PG7OiApB1nwvP+rz05pAQ==")
                .unwrap()
                .key,
            DEFAULT_KEY
        );
        // LongFast on the default key is channel hash 8 (the well-known value for the default channel).
        assert_eq!(Key::new("LongFast", DEFAULT_KEY.to_vec()).hash, 8);
    }

    #[test]
    fn text_round_trip() {
        let pkt = packet(0x1234_5678, 0xCAFE, 1, b"hello mesh");
        let v = decode(&pkt, &default_keys(), &mut Labels::default()).unwrap();
        assert_eq!(v["kind"], "text");
        assert_eq!(v["text"], "hello mesh");
        assert_eq!(v["from"], "Node #1");
        assert_eq!(v["to"], "broadcast");
        assert_eq!(v["channel"], "LongFast");
        assert_eq!(v["hop_limit"], 3);
        assert_eq!(v["hop_start"], 3);
    }

    #[test]
    fn position_nodeinfo_telemetry() {
        let mut pos = pb_fixed32(1, (55.6761 * 1e7) as i32 as u32);
        pos.extend(pb_fixed32(2, (12.5683 * 1e7) as i32 as u32));
        pos.extend(pb_int(3, 42));
        let labels = &mut Labels::default();
        let v = decode(&packet(1, 2, 3, &pos), &default_keys(), labels).unwrap();
        assert_eq!(v["kind"], "position");
        assert_eq!((v["lat"].as_f64(), v["lon"].as_f64()), (Some(55.68), Some(12.57)));
        assert_eq!(v["alt_m"], 42);

        let mut user = pb_bytes(1, b"!00000001");
        user.extend(pb_bytes(2, b"Base camp"));
        user.extend(pb_bytes(3, b"BC"));
        let v = decode(&packet(1, 3, 4, &user), &default_keys(), labels).unwrap();
        assert_eq!((v["from"].as_str(), v.get("node_id")), (Some("Node #1"), None));
        assert_eq!(
            (
                v["kind"].as_str(),
                v["name"].as_str(),
                v["short_name"].as_str()
            ),
            (Some("nodeinfo"), Some("Base camp"), Some("BC"))
        );

        let mut dev = pb_int(1, 87);
        dev.extend(pb_fixed32(2, 3.9f32.to_bits()));
        let mut tel = pb_fixed32(1, 1_700_000_000);
        tel.extend(pb_bytes(2, &dev));
        let v = decode(&packet(1, 4, 67, &tel), &default_keys(), labels).unwrap();
        assert_eq!(v["kind"], "telemetry");
        assert_eq!(v["battery"], 87);
        assert!((v["voltage"].as_f64().unwrap() - 3.9).abs() < 1e-6);
    }

    fn dec(port: u64, payload: &[u8], labels: &mut Labels) -> Value {
        decode(&packet(1, 9, port, payload), &default_keys(), labels).unwrap()
    }

    #[test]
    fn traceroute_and_routing() {
        let labels = &mut Labels::default();
        dec(1, b"hi", labels); // node 1 is "Node #1"
        // Packed fixed32 route, packed int32 SNRs (dB × 4, one negative).
        let route: Vec<u8> = [2u32, 3].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut rd = pb_bytes(1, &route);
        rd.extend(pb_bytes(2, &[24, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01]));
        rd.extend(pb_fixed32(3, 1));
        let v = dec(70, &rd, labels);
        assert_eq!(v["kind"], "traceroute");
        assert_eq!(v["route"], json!(["Node #2", "Node #3"]));
        assert_eq!(v["snr_towards_db"], json!([6.0, -2.0]));
        assert_eq!(v["route_back"], json!(["Node #1"]));

        assert_eq!(dec(5, &pb_int(3, 0), labels)["kind"], "ack");
        let v = dec(5, &pb_int(3, 3), labels);
        assert_eq!((v["kind"].as_str(), v["error"].as_str()), (Some("routing error"), Some("timeout")));
        let v = dec(5, &pb_bytes(2, &pb_fixed32(1, 2)), labels);
        assert_eq!((v["kind"].as_str(), v["route"].clone()), (Some("route reply"), json!(["Node #2"])));
    }

    #[test]
    fn waypoint_and_neighbours() {
        let labels = &mut Labels::default();
        let mut wp = pb_int(1, 0xABCD);
        wp.extend(pb_fixed32(2, (51.5007 * 1e7) as i32 as u32));
        wp.extend(pb_fixed32(3, (-0.1246 * 1e7) as i32 as u32));
        wp.extend(pb_bytes(6, b"Camp"));
        wp.extend(pb_bytes(7, b"Tents here"));
        let v = dec(8, &wp, labels);
        assert_eq!(v["kind"], "waypoint");
        assert_eq!(v["waypoint"], json!({ "name": "Camp", "description": "Tents here", "lat": 51.5, "lon": -0.12 }));
        assert_eq!(v.get("lat"), None);

        let mut nb = pb_int(1, 0x9999);
        nb.extend(pb_fixed32(2, 5.25f32.to_bits()));
        let mut ni = pb_int(1, 1);
        ni.extend(pb_bytes(4, &nb));
        ni.extend(pb_bytes(4, &pb_int(1, 1)));
        let v = dec(71, &ni, labels);
        assert_eq!(v["kind"], "neighbour info");
        assert_eq!(
            v["neighbours"],
            json!([{ "node": "Node #2", "snr_db": 5.25 }, { "node": "Node #1", "snr_db": null }])
        );
    }

    #[test]
    fn map_report() {
        let mut mr = pb_bytes(1, b"Hilltop");
        mr.extend(pb_bytes(2, b"HT"));
        mr.extend(pb_int(4, 43));
        mr.extend(pb_bytes(5, b"2.5.0"));
        mr.extend(pb_int(6, 3));
        mr.extend(pb_int(7, 4));
        mr.extend(pb_int(8, 1));
        mr.extend(pb_fixed32(9, (48.8584 * 1e7) as i32 as u32));
        mr.extend(pb_fixed32(10, (2.2945 * 1e7) as i32 as u32));
        mr.extend(pb_int(13, 12));
        let v = dec(73, &mr, &mut Labels::default());
        assert_eq!(v["kind"], "map report");
        assert_eq!((v["name"].as_str(), v["firmware"].as_str()), (Some("Hilltop"), Some("2.5.0")));
        assert_eq!((v["region"].as_str(), v["modem_preset"].as_str()), (Some("EU_868"), Some("MediumFast")));
        assert_eq!((v["lat"].as_f64(), v["lon"].as_f64()), (Some(48.86), Some(2.29)));
        assert_eq!((v["default_channel"].as_bool(), v["online_nodes"].as_u64()), (Some(true), Some(12)));
    }

    #[test]
    fn power_and_air_quality_telemetry() {
        let mut pw = pb_fixed32(1, 12.5f32.to_bits());
        pw.extend(pb_fixed32(2, 250.0f32.to_bits()));
        let v = dec(67, &pb_bytes(5, &pw), &mut Labels::default());
        assert_eq!((v["ch1_voltage"].as_f64(), v["ch1_current"].as_f64(), v.get("ch2_voltage")), (Some(12.5), Some(250.0), None));

        let mut aq = pb_int(2, 12);
        aq.extend(pb_int(3, 20));
        aq.extend(pb_int(13, 415));
        let v = dec(67, &pb_bytes(4, &aq), &mut Labels::default());
        assert_eq!(v["kind"], "telemetry");
        assert_eq!((v["pm2_5"].as_u64(), v["pm10"].as_u64(), v["co2"].as_u64()), (Some(12), Some(20), Some(415)));
    }

    #[test]
    fn frequency_slot() {
        let mhz = |r, p, c| frequency_hz(r, p, c).map(|f| (f / 1e3).round() / 1e3);
        assert_eq!(mhz("EU_868", "LongFast", ""), Some(869.525));
        assert_eq!(mhz("US", "LongFast", ""), Some(906.875));
        assert_eq!(mhz("US", "LongFast", "LongFast"), Some(906.875));
        assert_eq!(mhz("EU_433", "LongFast", ""), Some(433.875));
        assert_eq!(mhz("US", "MediumFast", ""), Some(913.125));
        // A private channel name moves to its own slot; the 500 kHz presets do not fit EU_868.
        assert_eq!(mhz("US", "LongFast", "Hikers"), Some(902.125 + (djb2("Hikers") % 104) as f64 * 0.25));
        assert_eq!(mhz("EU_868", "ShortTurbo", ""), None);
        assert_eq!(mhz("XX", "LongFast", ""), None);
        // The band list's Meshtastic entries name their region in brackets and sit on its default slot.
        let bands: Value = serde_json::from_str(include_str!("../../../../config/decoder-bands.json")).unwrap();
        let lora = bands.as_array().unwrap().iter().find(|d| d["decoder"] == "lora").unwrap();
        let mut checked = 0;
        for b in lora["bands"].as_array().unwrap().iter().filter(|b| b["label"].as_str().unwrap().starts_with("Meshtastic")) {
            let region = b["about"].as_str().unwrap().split(['(', ')']).nth(1).unwrap();
            let f = frequency_hz(region, b["preset"].as_str().unwrap(), "");
            assert_eq!(f, b["hz"].as_f64(), "{b}");
            checked += 1;
        }
        assert_eq!(checked, 3);
    }

    #[test]
    fn unknown_key_is_reported_encrypted() {
        let pkt = packet(1, 5, 1, b"secret");
        let other = Key::parse("Private", "AAAAAAAAAAAAAAAAAAAAAA==").unwrap();
        assert_eq!(decode(&pkt, &[other], &mut Labels::default()).unwrap()["kind"], "encrypted");
        // No key typed in: even the public default channel stays encrypted.
        assert_eq!(decode(&pkt, &[], &mut Labels::default()).unwrap()["kind"], "encrypted");
    }
}
