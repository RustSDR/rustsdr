//! Thread on IEEE 802.15.4 (read by the `zigbee` receiver): MAC security with the network key the
//! user entered, 6LoWPAN (RFC 4944 mesh and fragment headers, RFC 6282 IPHC and UDP compression)
//! as far as the UDP ports, MLE (port 19788) with its own encryption, CoAP on the Thread
//! management port (61631) by URI path, and Matter (port 5540) by port only.
//!
//! Keys: HMAC-SHA256(network key, key sequence (4 bytes, big-endian) ‖ "Thread"); the first 16
//! bytes are the MLE key, the last 16 the MAC key. A MAC frame names its key by key index =
//! (key sequence mod 128) + 1; an MLE message carries the whole key sequence. AES-CCM* nonce: the
//! sender's extended address (big-endian), the frame counter (big-endian), the security level.
//! MLE authenticates the sender's and the receiver's IPv6 address and its own security header.
//! Facts from the Thread specification as implemented by OpenThread (BSD-3-Clause); written
//! anew, test vectors from OpenThread's tests (THIRD_PARTY.md).
//!
//! Matter sessions have keys of their own, not the network key: Matter stays "encrypted".
//!
//! Privacy: extended addresses are kept in memory only to build nonces; neither they nor the
//! IPv6 interface IDs made from them are ever put in an event.

use crate::zwave_sec::{Block, ccm_open};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub const MLE_PORT: u16 = 19788;
pub const TMF_PORT: u16 = 61631;
pub const MATTER_PORT: u16 = 5540;

/// HMAC-SHA256 (RFC 2104) with a key of at most 64 bytes.
pub fn hmac_sha256(key: &[u8], msg: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    k[..key.len()].copy_from_slice(key);
    let mut h = Sha256::new().chain_update(k.map(|b| b ^ 0x36));
    for m in msg {
        h.update(m);
    }
    let inner = h.finalize();
    Sha256::new()
        .chain_update(k.map(|b| b ^ 0x5C))
        .chain_update(inner)
        .finalize()
        .into()
}

/// (MLE key, MAC key) for a key sequence.
pub fn keys_for(network_key: &Block, seq: u32) -> (Block, Block) {
    let h = hmac_sha256(network_key, &[&seq.to_be_bytes(), b"Thread"]);
    let (mle, mac) = h.split_at(16);
    (mle.try_into().unwrap_or_default(), mac.try_into().unwrap_or_default())
}

/// The AES-CCM* nonce of IEEE 802.15.4.
pub fn nonce(ext_be: &[u8; 8], counter: u32, level: u8) -> [u8; 13] {
    let mut n = [0u8; 13];
    n[..8].copy_from_slice(ext_be);
    n[8..12].copy_from_slice(&counter.to_be_bytes());
    n[12] = level;
    n
}

/// MIC length of a security level.
pub fn mic_len(level: u8) -> usize {
    [0, 4, 8, 16][(level & 3) as usize]
}

/// The user's Thread network key and what has been learnt with it (memory only).
#[derive(Default)]
pub struct Thread {
    key: Option<Block>,
    /// Extended address (big-endian) by short address, from decrypted MLE Source Address TLVs.
    ext_of: HashMap<u16, [u8; 8]>,
    /// The latest whole key sequence seen in MLE: a MAC key index gives only its low 7 bits.
    seq: u32,
}

impl Thread {
    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// `"<32 hex digits>"` sets the key; anything else clears it.
    pub fn set_key(&mut self, hex: Option<&str>) {
        self.key = hex.and_then(|h| {
            let h = h.trim();
            (h.len() == 32 && h.is_ascii())
                .then(|| (0..16).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok()).collect::<Option<Vec<u8>>>())
                .flatten()
                .and_then(|v| v.try_into().ok())
        });
        self.ext_of.clear();
    }

    /// The extended address (big-endian) of a MAC source as sent: 8 bytes reversed, or a short
    /// address learnt from MLE.
    pub fn ext_of(&self, src: &[u8]) -> Option<[u8; 8]> {
        match src.len() {
            8 => {
                let mut e: [u8; 8] = src.try_into().ok()?;
                e.reverse();
                Some(e)
            }
            2 => self.ext_of.get(&u16::from_le_bytes([src[0], src[1]])).copied(),
            _ => None,
        }
    }

    /// Opens a MAC payload under key index `index`: `header` is authenticated, `body` holds the
    /// ciphertext and its MIC. `None` without a key, without the sender's address or on a bad MIC.
    pub fn open_mac(&self, header: &[u8], body: &[u8], ext_be: &[u8; 8], counter: u32, level: u8, index: u8) -> Option<Vec<u8>> {
        let nk = self.key.as_ref()?;
        let m = mic_len(level);
        // shortcut: CCM* without a MIC (levels 0 and 4) is not used by Thread and is not opened.
        if m == 0 || body.len() < m || index == 0 {
            return None;
        }
        // The key sequence: the low 7 bits from the index, the rest from the last MLE message.
        let low = (index - 1) as u32 & 0x7F;
        let seq = (self.seq & !0x7F) | low;
        let (_, mac) = keys_for(nk, seq);
        let n = nonce(ext_be, counter, level);
        let (data, tag) = body.split_at(body.len() - m);
        if level & 4 != 0 {
            ccm_open(&mac, &n, header, data, tag)
        } else {
            ccm_open(&mac, &n, &[header, data].concat(), &[], tag).map(|_| data.to_vec())
        }
    }
}

/// IPv6 link-local address of a MAC address as sent (8 bytes: EUI-64 with the U/L bit flipped;
/// 2 bytes: fe80::ff:fe00:short).
fn link_local(mac: &[u8]) -> Option<[u8; 16]> {
    let mut a = [0u8; 16];
    a[..2].copy_from_slice(&[0xFE, 0x80]);
    match mac.len() {
        8 => {
            for (i, b) in mac.iter().rev().enumerate() {
                a[8 + i] = *b;
            }
            a[8] ^= 2;
        }
        2 => a[11..16].copy_from_slice(&[0xFF, 0xFE, 0, mac[1], mac[0]]),
        _ => return None,
    }
    Some(a)
}

/// What the 6LoWPAN headers say: the IPv6 addresses when they can be rebuilt (not with a
/// context the network sets), the next header and the UDP ports, and where the payload starts.
#[derive(Default, Debug, PartialEq)]
pub struct Ip {
    pub src: Option<[u8; 16]>,
    pub dst: Option<[u8; 16]>,
    pub next: u8,
    pub ports: Option<(u16, u16)>,
    pub at: usize,
}

fn take<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Option<&'a [u8]> {
    let s = b.get(*at..*at + n)?;
    *at += n;
    Some(s)
}

/// An IPHC header (RFC 6282) at `at`, with the MAC addresses for the elided parts.
pub fn iphc(b: &[u8], mut at: usize, mac_src: &[u8], mac_dst: &[u8]) -> Option<Ip> {
    let (h0, h1) = (*b.get(at)?, *b.get(at + 1)?);
    if h0 >> 5 != 3 {
        return None;
    }
    at += 2;
    if h1 & 0x80 != 0 {
        at += 1; // context identifiers
    }
    at += [4, 3, 1, 0][((h0 >> 3) & 3) as usize];
    let nh = h0 & 4 != 0;
    let next = if nh { 0 } else { *take(b, &mut at, 1)?.first()? };
    if h0 & 3 == 0 {
        at += 1; // hop limit
    }
    // Unicast address: mode 0 inline, 1 the last 8 bytes, 2 the last 2, 3 from the MAC address.
    let unicast = |at: &mut usize, ctx: bool, mode: u8, mac: &[u8]| -> Option<Option<[u8; 16]>> {
        let mut a = [0u8; 16];
        a[..2].copy_from_slice(&[0xFE, 0x80]);
        Some(match (ctx, mode) {
            (false, 0) => Some(take(b, at, 16)?.try_into().ok()?),
            (true, 0) => Some([0; 16]), // the unspecified address
            (ctx, 1) => {
                a[8..].copy_from_slice(take(b, at, 8)?);
                (!ctx).then_some(a)
            }
            (ctx, 2) => {
                a[11..14].copy_from_slice(&[0xFF, 0xFE, 0]);
                a[14..].copy_from_slice(take(b, at, 2)?);
                (!ctx).then_some(a)
            }
            (ctx, _) => link_local(mac).filter(|_| !ctx),
        })
    };
    let src = unicast(&mut at, h1 & 0x40 != 0, (h1 >> 4) & 3, mac_src)?;
    let (m, dac, dam) = (h1 & 8 != 0, h1 & 4 != 0, h1 & 3);
    let dst = if !m {
        unicast(&mut at, dac, dam, mac_dst)?
    } else {
        let mut a = [0u8; 16];
        a[0] = 0xFF;
        match (dac, dam) {
            (false, 0) => Some(take(b, &mut at, 16)?.try_into().ok()?),
            (false, 1) => {
                let s = take(b, &mut at, 6)?;
                a[1] = s[0];
                a[11..].copy_from_slice(&s[1..]);
                Some(a)
            }
            (false, 2) => {
                let s = take(b, &mut at, 4)?;
                a[1] = s[0];
                a[13..].copy_from_slice(&s[1..]);
                Some(a)
            }
            (false, _) => {
                a[1] = 2;
                a[15] = *take(b, &mut at, 1)?.first()?;
                Some(a)
            }
            (true, _) => {
                at += 6; // unicast-prefix-based multicast
                None
            }
        }
    };
    let mut ip = Ip { src, dst, next, ports: None, at };
    if !nh {
        if next == 17 {
            let u = take(b, &mut ip.at, 8)?;
            ip.ports = Some((u16::from_be_bytes([u[0], u[1]]), u16::from_be_bytes([u[2], u[3]])));
        }
        return Some(ip);
    }
    // Compressed next headers: IPv6 extension headers (1110 EEE N), then UDP (11110 C PP).
    loop {
        let d = *take(b, &mut ip.at, 1)?.first()?;
        if d & 0xF0 == 0xE0 {
            if d & 1 == 0 {
                ip.at += 1; // the next header, inline
            }
            let len = *take(b, &mut ip.at, 1)?.first()? as usize;
            ip.at += len;
            continue;
        }
        if d & 0xF8 != 0xF0 {
            return None;
        }
        ip.next = 17;
        let u16be = |s: &[u8]| u16::from_be_bytes([s[0], s[1]]);
        ip.ports = Some(match d & 3 {
            0 => (u16be(take(b, &mut ip.at, 2)?), u16be(take(b, &mut ip.at, 2)?)),
            1 => (u16be(take(b, &mut ip.at, 2)?), 0xF000 | *take(b, &mut ip.at, 1)?.first()? as u16),
            2 => (0xF000 | *take(b, &mut ip.at, 1)?.first()? as u16, u16be(take(b, &mut ip.at, 2)?)),
            _ => {
                let p = *take(b, &mut ip.at, 1)?.first()? as u16;
                (0xF0B0 | p >> 4, 0xF0B0 | (p & 15))
            }
        });
        if d & 4 == 0 {
            ip.at += 2; // checksum
        }
        return Some(ip);
    }
}

/// 6LoWPAN fragments (RFC 4944 § 5.3) waiting for the rest of their datagram, by sender and tag.
/// A datagram not complete 60 s after its first piece came is dropped (the RFC's reassembly
/// timeout); at most 8 wait at once, each at most 1280 bytes (the IPv6 minimum MTU).
#[derive(Default)]
pub struct Reassembly {
    /// Seconds, kept by the receiver.
    pub now: f64,
    open: Vec<Datagram>,
}

struct Datagram {
    src: Vec<u8>,
    tag: u16,
    size: usize,
    since: f64,
    /// FRAG1's content (from the IPHC header on), and FRAGN's by offset in bytes.
    first: Option<Vec<u8>>,
    rest: Vec<(usize, Vec<u8>)>,
}

impl Reassembly {
    const TIMEOUT_S: f64 = 60.0;
    const MAX_OPEN: usize = 8;
    const MAX_SIZE: usize = 1280;

    /// A fragment `b` (from its FRAG1 or FRAGN header) from `mac_src` to `mac_dst`: once its
    /// datagram is whole, the datagram (IPHC header on) and how many fragments it came in.
    pub fn add(&mut self, b: &[u8], mac_src: &[u8], mac_dst: &[u8]) -> Option<(Vec<u8>, usize)> {
        let now = self.now;
        self.open.retain(|d| now - d.since < Self::TIMEOUT_S);
        let size = (u16::from_be_bytes([*b.first()?, *b.get(1)?]) & 0x7FF) as usize;
        let tag = u16::from_be_bytes([*b.get(2)?, *b.get(3)?]);
        if size > Self::MAX_SIZE {
            return None;
        }
        let i = match self.open.iter().position(|d| d.src == mac_src && d.tag == tag) {
            Some(i) if self.open[i].size == size => i,
            found => {
                // A new datagram with this tag replaces an old one; the oldest makes room.
                if let Some(i) = found {
                    self.open.remove(i);
                }
                if self.open.len() == Self::MAX_OPEN {
                    self.open.remove(0);
                }
                self.open.push(Datagram { src: mac_src.to_vec(), tag, size, since: now, first: None, rest: Vec::new() });
                self.open.len() - 1
            }
        };
        let d = &mut self.open[i];
        if b[0] & 0xF8 == 0xC0 {
            d.first = Some(b[4..].to_vec());
        } else {
            let (off, data) = (*b.get(4)? as usize * 8, b.get(5..)?);
            if off + data.len() <= size && !d.rest.iter().any(|r| r.0 == off) {
                d.rest.push((off, data.to_vec()));
            }
        }
        let whole = d.assemble(mac_src, mac_dst)?;
        let n = 1 + self.open.remove(i).rest.len();
        Some((whole, n))
    }
}

impl Datagram {
    /// The datagram once every piece is in. FRAGN offsets count the uncompressed datagram, in
    /// which the first fragment's compressed headers are the IPv6 and UDP headers in full (48 bytes).
    /// shortcut: IPv6 extension headers in the first fragment are not counted; add them if a sender uses them.
    fn assemble(&mut self, mac_src: &[u8], mac_dst: &[u8]) -> Option<Vec<u8>> {
        let first = self.first.as_ref()?;
        let ip = iphc(first, 0, mac_src, mac_dst).filter(|ip| ip.ports.is_some())?;
        let mut covered = 48 + first.len().checked_sub(ip.at)?;
        let mut out = first.clone();
        self.rest.sort_by_key(|r| r.0);
        for (off, data) in &self.rest {
            if *off > covered {
                return None;
            }
            if *off == covered {
                out.extend(data);
                covered += data.len();
            }
        }
        (covered == self.size).then_some(out)
    }
}

/// Reads a 6LoWPAN MAC payload and adds what it says to `p`; returns summary parts. The MLE
/// layer is opened with `th`'s key, and teaches `th` the extended address of a short one.
pub fn lowpan(b: &[u8], mac_src: &[u8], mac_dst: &[u8], th: &mut Thread, p: &mut Value) -> Vec<String> {
    let mut at = 0;
    loop {
        match b.get(at) {
            Some(0x80..=0xBF) => {
                // Mesh header: originator and final address (short or extended), hops left.
                let d = b[at];
                at += 1 + if d & 0x20 != 0 { 2 } else { 8 } + if d & 0x10 != 0 { 2 } else { 8 };
                if d & 15 == 15 {
                    at += 1;
                }
            }
            Some(0x50) => at += 2, // broadcast sequence number
            Some(0xC0..=0xC7) => at += 4,
            Some(0xE0..=0xE7) => {
                p["lowpan"] = json!("fragment");
                return vec!["6LoWPAN fragment".into()];
            }
            _ => break,
        }
    }
    let Some(ip) = iphc(b, at, mac_src, mac_dst) else {
        return vec!["6LoWPAN".into()];
    };
    let mut out = Vec::new();
    match (ip.next, ip.ports) {
        (17, Some((sp, dp))) => {
            p["udp_src_port"] = json!(sp);
            p["udp_dst_port"] = json!(dp);
            let data = b.get(ip.at..).unwrap_or(&[]);
            if sp == MLE_PORT && dp == MLE_PORT {
                p["service"] = json!("MLE");
                out.push(mle(data, &ip, mac_src, th, p));
            } else if dp == TMF_PORT || sp == TMF_PORT {
                p["service"] = json!("CoAP");
                out.push(coap(data, p).0);
            } else if dp == MATTER_PORT || sp == MATTER_PORT {
                p["service"] = json!("Matter");
                out.push("Matter, encrypted session".into());
            } else {
                out.push(format!("UDP {sp} › {dp}"));
            }
        }
        (58, _) => {
            let t = b.get(ip.at).copied().unwrap_or(0);
            let kind = match t {
                1 => "destination unreachable",
                128 => "echo request",
                129 => "echo reply",
                133 => "router solicitation",
                134 => "router advertisement",
                135 => "neighbour solicitation",
                136 => "neighbour advertisement",
                _ => "message",
            };
            out.push(format!("ICMPv6 {kind}"));
        }
        (n, _) => out.push(format!("IPv6 next header {n}")),
    }
    out
}

const MLE_COMMANDS: [&str; 18] = [
    "Link Request",
    "Link Accept",
    "Link Accept and Request",
    "Link Reject",
    "Advertisement",
    "Update",
    "Update Request",
    "Data Request",
    "Data Response",
    "Parent Request",
    "Parent Response",
    "Child ID Request",
    "Child ID Response",
    "Child Update Request",
    "Child Update Response",
    "Announce",
    "Discovery Request",
    "Discovery Response",
];

/// An MLE message (UDP payload): security suite 255 is plain, 0 is AES-CCM with the MLE key.
fn mle(d: &[u8], ip: &Ip, mac_src: &[u8], th: &mut Thread, p: &mut Value) -> String {
    let plain = match d.first() {
        Some(255) => d[1..].to_vec(),
        Some(0) if d.len() >= 11 + 4 && d[1] == 0x15 => {
            let hdr = &d[1..11];
            let counter = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
            let seq = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]);
            p["encrypted"] = json!(true);
            let (Some(src), Some(dst), Some(nk)) = (ip.src, ip.dst, th.key) else {
                return "MLE, encrypted".into();
            };
            let mut ext: [u8; 8] = src[8..].try_into().unwrap_or_default();
            ext[0] ^= 2;
            let (mle_key, _) = keys_for(&nk, seq);
            let body = &d[11..];
            let (ct, tag) = body.split_at(body.len() - 4);
            let aad = [&src[..], &dst, hdr].concat();
            match ccm_open(&mle_key, &nonce(&ext, counter, 5), &aad, ct, tag) {
                Some(pt) => {
                    th.seq = seq;
                    p["decrypted"] = json!(true);
                    p["key_sequence"] = json!(seq);
                    // The sender's short address (its RLOC16, or the MAC source) and extended one, for MAC nonces.
                    if let Some(s) = source_tlv(pt.get(1..).unwrap_or(&[])) {
                        th.ext_of.insert(s, ext);
                    }
                    if mac_src.len() == 2 {
                        th.ext_of.insert(u16::from_le_bytes([mac_src[0], mac_src[1]]), ext);
                    }
                    pt
                }
                None => {
                    p["key_error"] = json!("the network key does not fit");
                    return "MLE, encrypted (key does not fit)".into();
                }
            }
        }
        _ => return "MLE".into(),
    };
    let Some(&cmd) = plain.first() else { return "MLE".into() };
    let name = MLE_COMMANDS.get(cmd as usize).copied().unwrap_or("command");
    p["mle"] = json!(name);
    let mut parts = vec![format!("MLE {name}")];
    let mut at = 1;
    while let (Some(&t), Some(&l)) = (plain.get(at), plain.get(at + 1)) {
        let v = plain.get(at + 2..at + 2 + l as usize).unwrap_or(&[]);
        at += 2 + l as usize;
        match (t, v.len()) {
            (0, 2) => {
                let r = u16::from_be_bytes([v[0], v[1]]);
                p["rloc16"] = json!(format!("0x{r:04X}"));
            }
            (9, 9..) => {
                let n: u32 = v[1..9].iter().map(|b| b.count_ones()).sum();
                p["routers"] = json!(n);
                parts.push(format!("{n} routers"));
            }
            (11, 8) => {
                p["leader_router"] = json!(v[7]);
                parts.push(format!("leader router {}", v[7]));
            }
            _ => {}
        }
    }
    parts.join(" · ")
}

/// The RLOC16 of an MLE Source Address TLV in `tlvs`.
fn source_tlv(tlvs: &[u8]) -> Option<u16> {
    let mut at = 0;
    while let (Some(&t), Some(&l)) = (tlvs.get(at), tlvs.get(at + 1)) {
        if t == 0 && l == 2 {
            return Some(u16::from_be_bytes([*tlvs.get(at + 2)?, *tlvs.get(at + 3)?]));
        }
        at += 2 + l as usize;
    }
    None
}

/// A CoAP message (RFC 7252): method or response code and the URI path, and the payload.
pub(crate) fn coap<'a>(d: &'a [u8], p: &mut Value) -> (String, &'a [u8]) {
    let (Some(&h), Some(&code)) = (d.first(), d.get(1)) else { return ("CoAP".into(), &[]) };
    let mut at = 4 + (h & 15) as usize;
    let mut num = 0u32;
    let mut path = Vec::new();
    let mut payload: &[u8] = &[];
    while let Some(&o) = d.get(at) {
        if o == 0xFF {
            payload = &d[at + 1..];
            break;
        }
        at += 1;
        let mut ext = |n: u8| -> Option<u32> {
            Some(match n {
                13 => 13 + *take(d, &mut at, 1)?.first()? as u32,
                14 => 269 + u16::from_be_bytes(take(d, &mut at, 2)?.try_into().ok()?) as u32,
                15 => return None,
                n => n as u32,
            })
        };
        let (Some(delta), Some(len)) = (ext(o >> 4), ext(o & 15)) else { break };
        num += delta;
        let Some(v) = take(d, &mut at, len as usize) else { break };
        if num == 11 {
            path.push(String::from_utf8_lossy(v).into_owned());
        }
    }
    let method = match code {
        1 => "GET".to_string(),
        2 => "POST".into(),
        3 => "PUT".into(),
        4 => "DELETE".into(),
        0 => "empty".into(),
        c => format!("{}.{:02}", c >> 5, c & 31),
    };
    let uri = path.join("/");
    p["coap"] = json!(method);
    if !uri.is_empty() {
        p["uri"] = json!(uri);
    }
    (format!("CoAP {method} {uri}").trim_end().to_string(), payload)
}

/// AES-CCM sealing, for tests: ciphertext, then an `m`-byte tag.
#[cfg(test)]
pub fn ccm_seal(key: &Block, nonce: &[u8], aad: &[u8], pt: &[u8], m: usize) -> Vec<u8> {
    use crate::zwave_sec::ecb;
    let l = 15 - nonce.len();
    let block = |flags: u8, v: usize| {
        let mut a = [0u8; 16];
        a[0] = flags;
        a[1..1 + nonce.len()].copy_from_slice(nonce);
        a[16 - l..].copy_from_slice(&(v as u128).to_be_bytes()[16 - l..]);
        a
    };
    let xor = |mut a: Block, b: &[u8]| {
        a.iter_mut().zip(b).for_each(|(x, y)| *x ^= y);
        a
    };
    let flags = if aad.is_empty() { 0 } else { 0x40 } | (((m as u8 - 2) / 2) << 3) | (l as u8 - 1);
    let mut x = ecb(key, block(flags, pt.len()));
    let a = [&(aad.len() as u16).to_be_bytes()[..], aad].concat();
    for part in [if aad.is_empty() { &[][..] } else { &a[..] }, pt] {
        for c in part.chunks(16) {
            x = ecb(key, xor(x, c));
        }
    }
    let mut out: Vec<u8> = pt
        .chunks(16)
        .enumerate()
        .flat_map(|(i, c)| xor(ecb(key, block(l as u8 - 1, i + 1)), c)[..c.len()].to_vec())
        .collect();
    out.extend(&xor(x, &ecb(key, block(l as u8 - 1, 0)))[..m]);
    out
}

/// Test vectors © The OpenThread Authors, BSD-3-Clause (THIRD_PARTY.md).
#[cfg(test)]
mod tests {
    use super::*;

    fn hx(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const NK: Block = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];

    /// OpenThread's key derivation vectors (`tests/scripts/thread-cert/test_crypto.py`).
    #[test]
    fn key_derivation() {
        let (mle, mac) = keys_for(&NK, 0);
        assert_eq!(mle.to_vec(), hx("5445f4158fd75912175809f8b57a66a4"));
        assert_eq!(mac.to_vec(), hx("de89c53af382b421e0fde5a9bae3bef0"));
        let (mle, mac) = keys_for(&NK, 1);
        assert_eq!(mle.to_vec(), hx("8f4cd1a27d95c07d12db8974bd615c13"));
        assert_eq!(mac.to_vec(), hx("9be0d1af7bd87350deabcdd07febb9d5"));
        // RFC 4231 test case 2.
        assert_eq!(
            hmac_sha256(b"Jefe", &[b"what do ya want ", b"for nothing?"]).to_vec(),
            hx("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
    }

    /// An IPHC header for MLE: link-local from the MAC source, to ff02::1, UDP 19788 compressed.
    pub fn mle_iphc() -> Vec<u8> {
        vec![0x7F, 0x3B, 0x01, 0xF0, 0x4D, 0x4C, 0x4D, 0x4C, 0x00, 0x00]
    }

    #[test]
    fn iphc_cases() {
        let ext = [0xE8, 0x07, 0x7A, 0xD7, 0x94, 0xCC, 0x35, 0x00];
        // Addresses from the MAC, multicast ff02::1, UDP ports inline in NHC with a checksum.
        let ip = iphc(&mle_iphc(), 0, &ext, &[0xFF, 0xFF]).unwrap();
        assert_eq!(ip.src.unwrap().to_vec(), hx("fe800000000000000235cc94d77a07e8"));
        assert_eq!(ip.dst.unwrap().to_vec(), hx("ff020000000000000000000000000001"));
        assert_eq!((ip.next, ip.ports, ip.at), (17, Some((19788, 19788)), 10));
        // Short MAC source; dst inline 16 bytes; UDP inline (next header 17) after a hop limit.
        let mut b = vec![0x78, 0x30, 17, 0x40];
        b.extend([0xFF; 16]);
        b.extend([0x16, 0x33, 0xF0, 0xBF, 0, 8, 0, 0]);
        let ip = iphc(&b, 0, &[0x00, 0x04], &[]).unwrap();
        assert_eq!(ip.src.unwrap().to_vec(), hx("fe80000000000000000000fffe000400"));
        assert_eq!(ip.ports, Some((5683, 61631)));
        // Context-based source: the address cannot be rebuilt; 4-bit NHC ports.
        let ip = iphc(&[0x7E, 0x77, 0xF7, 0x12], 0, &ext, &[]).unwrap();
        assert_eq!((ip.src, ip.ports), (None, Some((0xF0B1, 0xF0B2))));
        // Not IPHC, or cut short.
        assert!(iphc(&[0x41, 0x60], 0, &ext, &[]).is_none());
        assert!(iphc(&[0x78, 0x30, 17], 0, &ext, &[]).is_none());
    }

    /// OpenThread's MLE vector: an Advertisement from 0035cc94d77a07e8 to ff02::2.
    #[test]
    fn mle_decrypts_and_reads_tlvs() {
        let ext_air = [0xE8, 0x07, 0x7A, 0xD7, 0x94, 0xCC, 0x35, 0x00];
        let mut b = vec![0x7F, 0x3B, 0x02, 0xF0, 0x4D, 0x4C, 0x4D, 0x4C, 0x00, 0x00];
        b.extend([0x00, 0x15, 0x15, 0x00, 0x04, 0x00, 0, 0, 0, 0, 0x01]);
        b.extend(hx("9a5a9a5bba259c5e58a27e7574ef79bc4fa3f9aea834f6f237219360e1b5a253"));
        let mut th = Thread::default();
        let mut p = json!({});
        let s = lowpan(&b, &ext_air, &[0xFF, 0xFF], &mut th, &mut p);
        assert_eq!(s, ["MLE, encrypted"]);
        th.set_key(Some("00112233445566778899AABBCCDDEEFF"));
        let s = lowpan(&b, &ext_air, &[0xFF, 0xFF], &mut th, &mut p);
        assert_eq!(s, ["MLE Advertisement · 2 routers · leader router 49"]);
        assert_eq!((p["decrypted"].as_bool(), p["rloc16"].as_str()), (Some(true), Some("0x0000")));
        // The short address 0x0000 now has an extended address for MAC nonces.
        assert_eq!(th.ext_of(&[0, 0]), Some([0x00, 0x35, 0xCC, 0x94, 0xD7, 0x7A, 0x07, 0xE8]));
        // One bit off in the MIC: refused.
        let n = b.len();
        b[n - 1] ^= 1;
        let mut p = json!({});
        assert_eq!(lowpan(&b, &ext_air, &[0xFF, 0xFF], &mut th, &mut p), ["MLE, encrypted (key does not fit)"]);
        // Another key: refused too.
        th.set_key(Some("000102030405060708090A0B0C0D0E0F"));
        b[n - 1] ^= 1;
        assert_eq!(lowpan(&b, &ext_air, &[0xFF, 0xFF], &mut th, &mut p), ["MLE, encrypted (key does not fit)"]);
    }

    #[test]
    fn coap_matter_and_fragments() {
        let mut p = json!({});
        // CoAP POST a/as (token 2 bytes) on the management port, after a FRAG1 header.
        let mut b = vec![0xC0, 0x50, 0x12, 0x34];
        b.extend([0x7E, 0x33, 0xF4, 0x16, 0x33, 0xF0, 0xBF]);
        b.extend([0x52, 0x02, 0x00, 0x01, 0xAA, 0xBB, 0xB1, b'a', 0x02, b'a', b's', 0xFF, 1]);
        let mut th = Thread::default();
        assert_eq!(lowpan(&b, &[1, 0], &[2, 0], &mut th, &mut p), ["CoAP POST a/as"]);
        assert_eq!(p["uri"], "a/as");
        let b = [0x7E, 0x33, 0xF0, 0x15, 0xA4, 0x15, 0xA4, 0, 0, 0];
        assert_eq!(lowpan(&b, &[1, 0], &[2, 0], &mut th, &mut p), ["Matter, encrypted session"]);
        assert_eq!(lowpan(&[0xE0, 0x50, 0x12, 0x34, 9, 1, 2], &[1, 0], &[2, 0], &mut th, &mut p), ["6LoWPAN fragment"]);
        assert_eq!(lowpan(&[0x41, 0x60], &[1, 0], &[2, 0], &mut th, &mut p), ["6LoWPAN"]);
    }
}
