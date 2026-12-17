//! Meshtastic over-the-air packets: 16-byte clear header, AES-CTR payload holding a `Data` protobuf.
//! Sources: meshtastic.org docs (mesh algorithm, encryption technical reference) and the
//! meshtastic/protobufs definitions (see KNOWLEDGE.md § Provenance).

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use base64::Engine;
use sdr_plugin_api::Labels;
use serde_json::{Map, Value, json};

/// The published default channel key (`AQ==`, PSK index 1).
pub const DEFAULT_KEY: [u8; 16] = [
    0xd4, 0xf1, 0xbb, 0x3a, 0x20, 0x29, 0x07, 0x59, 0xf0, 0xbc, 0xff, 0xab, 0xcf, 0x4e, 0x69, 0x01,
];

/// Channel names of the modem presets; the default channel is named after its preset.
pub const PRESET_CHANNELS: &[&str] = &[
    "LongFast",
    "LongSlow",
    "LongModerate",
    "LongTurbo",
    "VLongSlow",
    "MediumSlow",
    "MediumFast",
    "ShortSlow",
    "ShortFast",
    "ShortTurbo",
];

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
    let kind = match port {
        1 => {
            m.insert("text".into(), json!(String::from_utf8_lossy(&payload)));
            "text"
        }
        3 => {
            let deg = |n| fixed32(&f, n).map(|v| crate::round_1km(v as i32 as f64 * 1e-7));
            m.insert("lat".into(), json!(deg(1)));
            m.insert("lon".into(), json!(deg(2)));
            m.insert("alt_m".into(), json!(int(&f, 3).map(|v| v as i32)));
            "position"
        }
        4 => {
            m.insert("name".into(), json!(string(&f, 2)));
            m.insert("short_name".into(), json!(string(&f, 3)));
            m.insert("hw_model".into(), json!(int(&f, 5)));
            "nodeinfo"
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
        let mut data = pb_int(1, portnum);
        data.extend(pb_bytes(2, payload));
        let mut pkt = Vec::new();
        pkt.extend(u32::MAX.to_le_bytes());
        pkt.extend(from.to_le_bytes());
        pkt.extend(id.to_le_bytes());
        pkt.extend([0x63, Key::new("LongFast", DEFAULT_KEY.to_vec()).hash, 0, 0]);
        pkt.extend(crypt(&DEFAULT_KEY, id, from, &data));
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

    #[test]
    fn unknown_key_is_reported_encrypted() {
        let pkt = packet(1, 5, 1, b"secret");
        let other = Key::parse("Private", "AAAAAAAAAAAAAAAAAAAAAA==").unwrap();
        assert_eq!(decode(&pkt, &[other], &mut Labels::default()).unwrap()["kind"], "encrypted");
        // No key typed in: even the public default channel stays encrypted.
        assert_eq!(decode(&pkt, &[], &mut Labels::default()).unwrap()["kind"], "encrypted");
    }
}
