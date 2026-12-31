//! MeshCore packets: header (route/payload type), optional transport codes, path, payload.
//! Adverts (name, position) and group text on the public channel (AES-128-ECB, 2-byte HMAC-SHA256).
//! Sources: MeshCore docs/packet_format.md, docs/payloads.md and src/Utils.cpp (MIT), see KNOWLEDGE.md § Provenance.

use aes::cipher::{BlockCipherDecrypt, KeyInit};
use base64::Engine;
use sdr_plugin_api::Labels;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// A group channel key the user entered.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub channel: String,
    pub key: [u8; 16],
}

impl Key {
    /// From a base64 16-byte key as shown in the apps (the "Public" channel's is
    /// `izOH6cXN6mrJ5e26oRXNcg==`).
    pub fn parse(channel: &str, b64: &str) -> Result<Self, String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("key for {channel}: {e}"))?;
        let key = raw
            .try_into()
            .map_err(|r: Vec<u8>| format!("key for {channel}: {} bytes, need 16", r.len()))?;
        Ok(Self { channel: channel.into(), key })
    }
}

const TYPES: [&str; 16] = [
    "req",
    "response",
    "txt_msg",
    "ack",
    "advert",
    "grp_txt",
    "grp_data",
    "anon_req",
    "path",
    "trace",
    "multipart",
    "control",
    "reserved",
    "reserved",
    "reserved",
    "raw_custom",
];
const ROUTES: [&str; 4] = ["transport_flood", "flood", "direct", "transport_direct"];

/// A hashtag channel's key, in base64: anyone who knows the name (with its `#`) can join, so the
/// key is the first 16 bytes of SHA-256 of the name as typed (meshcore_py `set_channel`, MIT).
pub fn hashtag_key(name: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(&Sha256::digest(name.as_bytes())[..16])
}

/// Channel hash: first byte of SHA-256 of the key.
pub fn channel_hash(key: &[u8]) -> u8 {
    Sha256::digest(key)[0]
}

/// HMAC-SHA256 keyed with the 32-byte secret (the 16-byte key zero-padded), truncated to 2 bytes.
pub fn mac(key: &[u8; 16], data: &[u8]) -> [u8; 2] {
    let mut k = [0u8; 64];
    k[..16].copy_from_slice(key);
    let pad = |x: u8| k.iter().map(|b| b ^ x).collect::<Vec<_>>();
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(data)
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    [outer[0], outer[1]]
}

/// Decodes a received packet into the `mesh` event payload. None if it is not a valid MeshCore packet.
/// Group text is decrypted only with `keys` the user entered; public keys become per-session node
/// labels and positions are rounded to about 1 km.
pub fn decode(pkt: &[u8], keys: &[Key], labels: &mut Labels, repeaters: &mut Labels) -> Option<Value> {
    let (&h, mut rest) = pkt.split_first()?;
    let (route, ptype, version) = (h & 3, (h >> 2) & 0xF, h >> 6);
    if version != 0 {
        return None;
    }
    if route == 0 || route == 3 {
        rest = rest.get(4..)?;
    }
    let (&pl, rest) = rest.split_first()?;
    let (hops, hsize) = ((pl & 0x3F) as usize, (pl >> 6) as usize + 1);
    if hsize == 4 {
        return None;
    }
    let path = rest.get(..hops * hsize)?;
    let payload = &rest[hops * hsize..];
    let mut m = Map::new();
    m.insert("network".into(), json!("meshcore"));
    m.insert("route".into(), json!(ROUTES[route as usize]));
    let kind = match ptype {
        4 => {
            // public key 32, timestamp 4, signature 64, then app data.
            let (&flags, mut app) = payload.get(100..)?.split_first()?;
            m.insert("from".into(), json!(crate::node_label(labels, &payload[..32])));
            m.insert(
                "timestamp".into(),
                json!(u32::from_le_bytes(payload[32..36].try_into().unwrap())),
            );
            m.insert(
                "node_type".into(),
                json!(
                    ["none", "chat", "repeater", "room", "sensor"]
                        .get((flags & 0xF) as usize)
                        .copied()
                        .unwrap_or("unknown")
                ),
            );
            let i32_at = |a: &mut &[u8]| {
                let v = i32::from_le_bytes(a.get(..4)?.try_into().ok()?);
                *a = &a[4..];
                Some(crate::round_1km(v as f64 / 1e6))
            };
            if flags & 0x10 != 0 {
                m.insert("lat".into(), json!(i32_at(&mut app)?));
                m.insert("lon".into(), json!(i32_at(&mut app)?));
            }
            for bit in [0x20, 0x40] {
                if flags & bit != 0 {
                    app = app.get(2..)?;
                }
            }
            if flags & 0x80 != 0 {
                m.insert(
                    "name".into(),
                    json!(String::from_utf8_lossy(app).trim_end_matches('\0')),
                );
            }
            "advert"
        }
        5 => {
            let (&hash, body) = payload.split_first()?;
            m.insert("channel_hash".into(), json!(hash));
            let ct = body.get(2..)?;
            let key = keys.iter().find(|k| {
                hash == channel_hash(&k.key)
                    && !ct.is_empty()
                    && ct.len() % 16 == 0
                    && mac(&k.key, ct) == body[..2]
            });
            if let Some(k) = key {
                let aes = aes::Aes128::new(&k.key.into());
                let mut plain = ct.to_vec();
                for b in plain.as_chunks_mut::<16>().0 {
                    aes.decrypt_block(b.into());
                }
                m.insert("channel".into(), json!(k.channel));
                m.insert(
                    "timestamp".into(),
                    json!(u32::from_le_bytes(plain[..4].try_into().unwrap())),
                );
                let text = String::from_utf8_lossy(&plain[5..])
                    .trim_end_matches('\0')
                    .to_string();
                // Group text is "<sender name>: <message>".
                match text.split_once(": ") {
                    Some((from, msg)) => {
                        m.insert("from".into(), json!(from));
                        m.insert("text".into(), json!(msg));
                    }
                    None => {
                        m.insert("text".into(), json!(text));
                    }
                }
                "text"
            } else {
                "encrypted"
            }
        }
        t => TYPES[t as usize],
    };
    // Each hop is a prefix of a repeater's public key, stable for the session: label it, never show it.
    // Repeaters count on their own, so the first repeater heard is #1 whatever nodes came before.
    let hop = |h: &[u8]| format!("Repeater #{}", repeaters.number(h));
    m.insert("path".into(), json!(path.chunks(hsize).map(hop).collect::<Vec<_>>()));
    m.insert("kind".into(), json!(kind));
    Some(Value::Object(m))
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    /// A flooded node advert (one hop through 0xAB, no signature) with a name and position.
    pub fn advert(name: &str, lat: f64, lon: f64) -> Vec<u8> {
        let mut p = vec![4 << 2 | 1, 0x01, 0xAB]; // flood, one hop through 0xAB
        p.extend((0..32).map(|i| i as u8 + 0x10));
        p.extend(1_700_000_000u32.to_le_bytes());
        p.extend([0u8; 64]);
        p.push(0x80 | 0x10 | 0x01);
        p.extend(((lat * 1e6).round() as i32).to_le_bytes());
        p.extend(((lon * 1e6).round() as i32).to_le_bytes());
        p.extend(name.as_bytes());
        p
    }

    /// Flooded group text on the channel `key`: `text` is "sender: message", as the apps send it.
    pub fn group_text(key: &[u8; 16], timestamp: u32, text: &str) -> Vec<u8> {
        use aes::cipher::{BlockCipherEncrypt, KeyInit};
        let mut plain = timestamp.to_le_bytes().to_vec();
        plain.push(0);
        plain.extend(text.as_bytes());
        plain.resize(plain.len().div_ceil(16) * 16, 0);
        let aes = aes::Aes128::new(key.into());
        for b in plain.as_chunks_mut::<16>().0 {
            aes.encrypt_block(b.into());
        }
        let mut p = vec![5 << 2 | 1, 0x00, super::channel_hash(key)];
        p.extend(super::mac(key, &plain));
        p.extend(plain);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::synth::advert;
    use super::*;

    /// The well-known "Public" channel key, as a user would type it.
    const PUBLIC_KEY: [u8; 16] = [
        0x8b, 0x33, 0x87, 0xe9, 0xc5, 0xcd, 0xea, 0x6a, 0xc9, 0xe5, 0xed, 0xba, 0xa1, 0x15, 0xcd, 0x72,
    ];

    /// The `#` is part of what is hashed, and the key reads back as a channel key.
    #[test]
    fn hashtag_channel_key() {
        assert_eq!(hashtag_key("#test"), "nNj88ipHMztZHZaiuEi3Pw==");
        assert_ne!(hashtag_key("#test"), hashtag_key("test"));
        assert!(Key::parse("#test", &hashtag_key("#test")).is_ok());
    }

    fn public() -> Vec<Key> {
        vec![Key::parse("Public", "izOH6cXN6mrJ5e26oRXNcg==").unwrap()]
    }

    pub fn group_text(text: &str) -> Vec<u8> {
        super::synth::group_text(&PUBLIC_KEY, 1_700_000_000, text)
    }

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        // RFC 4231 test case 2 uses a 4-byte key; our helper zero-pads, which HMAC does anyway.
        let mut key = [0u8; 16];
        key[..4].copy_from_slice(b"Jefe");
        assert_eq!(mac(&key, b"what do ya want for nothing?"), [0x5b, 0xdc]);
    }

    #[test]
    fn parses_advert() {
        let v = decode(&advert("Hilltop rpt", 51.5072, -0.1276), &[], &mut Labels::default(), &mut Labels::default()).unwrap();
        assert_eq!(v["kind"], "advert");
        assert_eq!(v["name"], "Hilltop rpt");
        assert_eq!(v["node_type"], "chat");
        assert_eq!(v["route"], "flood");
        assert_eq!(v["path"], json!(["Repeater #1"]));
        assert_eq!((v["from"].as_str(), v.get("pubkey")), (Some("Node #1"), None));
        assert_eq!((v["lat"].as_f64(), v["lon"].as_f64()), (Some(51.51), Some(-0.13)));
        // The same hop keeps its label within the session.
        let (labels, hops) = (&mut Labels::default(), &mut Labels::default());
        decode(&advert("a", 0.0, 0.0), &[], labels, hops).unwrap();
        assert_eq!(decode(&advert("a", 0.0, 0.0), &[], labels, hops).unwrap()["path"], json!(["Repeater #1"]));
    }

    #[test]
    fn decrypts_public_group_text() {
        assert_eq!(public()[0].key, PUBLIC_KEY);
        let labels = &mut Labels::default();
        let v = decode(&group_text("alice: hello from the hill"), &public(), labels, &mut Labels::default()).unwrap();
        assert_eq!(v["kind"], "text");
        assert_eq!(v["from"], "alice");
        assert_eq!(v["text"], "hello from the hill");
        assert_eq!(v["channel"], "Public");
        // A corrupted MAC is not trusted.
        let mut bad = group_text("alice: hi");
        bad[3] ^= 1;
        assert_eq!(decode(&bad, &public(), labels, &mut Labels::default()).unwrap()["kind"], "encrypted");
        // No key typed in: the public channel stays encrypted.
        assert_eq!(decode(&group_text("alice: hi"), &[], labels, &mut Labels::default()).unwrap()["kind"], "encrypted");
    }
}
