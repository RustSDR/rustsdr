//! Generic Stream Encapsulation (ETSI TS 102 606-1) in DVB-S2 generic continuous streams: GSE
//! packets with their start/end flags, label types and fragment IDs, reassembled into PDUs with
//! their CRC-32, and the addresses of IPv4 and IPv6 PDUs.

use sdr_ch_dvbt::ts::crc32;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

/// One reassembled PDU.
#[derive(Clone, Debug, PartialEq)]
pub struct Pdu {
    pub protocol: u16,
    /// 6 or 3 bytes; empty for broadcast.
    pub label: Vec<u8>,
    pub data: Vec<u8>,
}

impl Pdu {
    /// {protocol, protocol_type, label, length, src, dst} (addresses for IPv4 and IPv6 only).
    pub fn json(&self) -> Value {
        let d = &self.data;
        let (name, src, dst) = match self.protocol {
            0x0800 if d.len() >= 20 && d[0] >> 4 == 4 => {
                let a = |i: usize| Ipv4Addr::new(d[i], d[i + 1], d[i + 2], d[i + 3]).to_string();
                ("IPv4".to_string(), Some(a(12)), Some(a(16)))
            }
            0x86DD if d.len() >= 40 && d[0] >> 4 == 6 => {
                let a = |i: usize| Ipv6Addr::from(<[u8; 16]>::try_from(&d[i..i + 16]).unwrap_or_default()).to_string();
                ("IPv6".to_string(), Some(a(8)), Some(a(24)))
            }
            0x0800 => ("IPv4".into(), None, None),
            0x86DD => ("IPv6".into(), None, None),
            p if p < 0x0600 => (format!("extension header 0x{p:04X}"), None, None),
            p => (format!("0x{p:04X}"), None, None),
        };
        let label = (!self.label.is_empty()).then(|| self.label.iter().map(|b| format!("{b:02x}")).collect::<String>());
        json!({ "protocol": name, "protocol_type": self.protocol, "label": label, "length": d.len(), "src": src, "dst": dst })
    }
}

/// A PDU being reassembled: the bytes from Total Length on as sent (what the CRC covers), the
/// label bytes among them, and its label (a re-used one written out).
struct Part {
    bytes: Vec<u8>,
    label_len: usize,
    label: Vec<u8>,
}

#[derive(Default)]
pub struct Reassembler {
    parts: HashMap<u8, Part>,
    /// Packets refused: bad length, unknown fragment, CRC.
    pub errors: u64,
}

impl Reassembler {
    /// One BBFRAME's data field: appends each completed PDU to `out`.
    pub fn push(&mut self, mut d: &[u8], out: &mut Vec<Pdu>) {
        let mut last_label: Option<Vec<u8>> = None;
        while d.len() >= 2 {
            let (s, e, lt) = (d[0] & 0x80 != 0, d[0] & 0x40 != 0, d[0] >> 4 & 3);
            if !s && !e && lt == 0 {
                return; // padding: the rest of the frame
            }
            let len = (u16::from_be_bytes([d[0], d[1]]) & 0xFFF) as usize;
            if 2 + len > d.len() {
                self.errors += 1;
                return;
            }
            let (pkt, rest) = d[2..].split_at(len);
            d = rest;
            if self.packet(s, e, lt, pkt, &mut last_label, out).is_none() {
                self.errors += 1;
            }
        }
    }

    fn packet(&mut self, s: bool, e: bool, lt: u8, mut p: &[u8], last_label: &mut Option<Vec<u8>>, out: &mut Vec<Pdu>) -> Option<()> {
        let frag = if s && e { None } else { Some(take(&mut p, 1)?[0]) };
        let label_len = [6, 3, 0, 0][lt as usize];
        match (s, e, frag) {
            (true, true, _) => {
                let head = take(&mut p, 2 + label_len)?;
                let label = self.label(lt, &head[2..], last_label)?;
                out.push(Pdu { protocol: u16::from_be_bytes([head[0], head[1]]), label, data: p.to_vec() });
            }
            (true, false, Some(id)) => {
                let total = take(&mut p, 2)?;
                let head = take(&mut p, 2 + label_len)?;
                let label = self.label(lt, &head[2..], last_label)?;
                let bytes = [total, head, p].concat();
                self.parts.insert(id, Part { bytes, label_len, label });
            }
            (false, _, Some(id)) => {
                let mut part = self.parts.remove(&id)?;
                let n = if e { p.len().checked_sub(4)? } else { p.len() };
                let body = take(&mut p, n)?;
                part.bytes.extend_from_slice(body);
                if part.bytes.len() > 2 + 0xFFFF {
                    return None;
                }
                if !e {
                    self.parts.insert(id, part);
                    return Some(());
                }
                let b = &part.bytes;
                let total = u16::from_be_bytes([b[0], b[1]]) as usize;
                if crc32(b) != u32::from_be_bytes(p.try_into().ok()?) || total != b.len() - 2 || b.len() < 4 + part.label_len {
                    return None;
                }
                out.push(Pdu { protocol: u16::from_be_bytes([b[2], b[3]]), data: b[4 + part.label_len..].to_vec(), label: part.label });
            }
            _ => return None,
        }
        Some(())
    }

    /// The label of a start packet: its own (remembered for re-use), none, or the frame's last one.
    fn label(&self, lt: u8, own: &[u8], last: &mut Option<Vec<u8>>) -> Option<Vec<u8>> {
        match lt {
            0 | 1 => {
                *last = Some(own.to_vec());
                Some(own.to_vec())
            }
            2 => {
                *last = Some(Vec::new());
                Some(Vec::new())
            }
            _ => last.clone(),
        }
    }
}

/// The first `n` bytes of `p`, moving it past them.
fn take<'a>(p: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = (p.get(..n)?, p.get(n..)?);
    *p = b;
    Some(a)
}

/// Transmit side (tests and demos): a PDU as GSE packets of at most `max` bytes each.
pub fn encapsulate(pdu: &Pdu, frag_id: u8, max: usize) -> Vec<Vec<u8>> {
    let lt: u8 = match pdu.label.len() {
        6 => 0,
        3 => 1,
        _ => 2,
    };
    let head = [&pdu.protocol.to_be_bytes()[..], &pdu.label].concat();
    let whole = 2 + head.len() + pdu.data.len();
    let packet = |s: bool, e: bool, lt: u8, body: &[u8]| -> Vec<u8> {
        let hdr = (s as u16) << 15 | (e as u16) << 14 | (lt as u16) << 12 | body.len() as u16;
        [&hdr.to_be_bytes()[..], body].concat()
    };
    if whole <= max {
        return vec![packet(true, true, lt, &[&head[..], &pdu.data].concat())];
    }
    // Total Length, protocol type, label and PDU, cut into fragments; the CRC after the last.
    // Later fragments carry LT = 11 (all-zero S, E and LT would read as padding).
    let all = [&((head.len() + pdu.data.len()) as u16).to_be_bytes()[..], &head, &pdu.data].concat();
    let crc = crc32(&all).to_be_bytes();
    let mut out = Vec::new();
    let mut rest: &[u8] = &all;
    let mut first = true;
    loop {
        let room = max - 3;
        if rest.len() + 4 <= room {
            out.push(packet(false, true, 3, &[&[frag_id][..], rest, &crc].concat()));
            return out;
        }
        let n = room.min(rest.len());
        out.push(packet(first, false, if first { lt } else { 3 }, &[&[frag_id][..], &rest[..n]].concat()));
        (rest, first) = (&rest[n..], false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ipv4(len: usize) -> Vec<u8> {
        let mut d = vec![0u8; len];
        d[0] = 0x45;
        d[9] = 17;
        d[12..16].copy_from_slice(&[10, 0, 0, 1]);
        d[16..20].copy_from_slice(&[239, 1, 2, 3]);
        d.iter_mut().enumerate().skip(20).for_each(|(i, b)| *b = i as u8);
        d
    }

    #[test]
    fn whole_and_fragmented_pdus_with_labels() {
        let a = Pdu { protocol: 0x0800, label: vec![1, 2, 3, 4, 5, 6], data: ipv4(100) };
        let mut v6 = vec![0u8; 60];
        v6[0] = 0x60;
        v6[23] = 1;
        v6[24] = 0xFF;
        v6[25] = 0x02;
        v6[39] = 1;
        let b = Pdu { protocol: 0x86DD, label: vec![], data: v6 };
        let c = Pdu { protocol: 0x0800, label: vec![9, 8, 7], data: ipv4(1400) };
        // Frame 1: a whole, b whole, c's first fragment; frame 2: c's middle and end, padding.
        let fc = encapsulate(&c, 7, 600);
        assert_eq!(fc.len(), 3);
        let f1 = [encapsulate(&a, 0, 4096).concat(), encapsulate(&b, 0, 4096).concat(), fc[0].clone()].concat();
        let f2 = [fc[1].clone(), fc[2].clone(), vec![0; 40]].concat();
        let mut r = Reassembler::default();
        let mut out = Vec::new();
        r.push(&f1, &mut out);
        assert_eq!(out, [a.clone(), b.clone()]);
        r.push(&f2, &mut out);
        assert_eq!(out, [a.clone(), b, c.clone()]);
        assert_eq!(r.errors, 0);
        let j = out[0].json();
        assert_eq!((j["protocol"].as_str(), j["label"].as_str(), j["length"].as_u64()), (Some("IPv4"), Some("010203040506"), Some(100)));
        assert_eq!((j["src"].as_str(), j["dst"].as_str()), (Some("10.0.0.1"), Some("239.1.2.3")));
        let j = out[1].json();
        assert_eq!((j["protocol"].as_str(), j["src"].as_str(), j["dst"].as_str(), &j["label"]), (Some("IPv6"), Some("::1"), Some("ff02::1"), &Value::Null));
        assert_eq!(out[2].json()["label"].as_str(), Some("090807"));
        // A damaged fragment fails the CRC; an end without its start is refused.
        let mut bad = fc[1].clone();
        bad[10] ^= 1;
        out.clear();
        r.push(&fc[0], &mut out);
        r.push(&[bad, fc[2].clone()].concat(), &mut out);
        r.push(&fc[2], &mut out);
        assert!(out.is_empty() && r.errors == 2, "{}", r.errors);
    }

    #[test]
    fn label_reuse_in_one_frame() {
        let a = Pdu { protocol: 0x0800, label: vec![1, 2, 3], data: ipv4(40) };
        let mut second = encapsulate(&Pdu { label: vec![], ..a.clone() }, 0, 4096).concat();
        second[0] |= 0x30; // LT = 11: the label before
        let mut r = Reassembler::default();
        let mut out = Vec::new();
        r.push(&[encapsulate(&a, 0, 4096).concat(), second.clone()].concat(), &mut out);
        assert_eq!(out, [a.clone(), a]);
        // Re-use with nothing before it in the frame is an error.
        out.clear();
        r.push(&second, &mut out);
        assert!(out.is_empty() && r.errors == 1);
    }
}
