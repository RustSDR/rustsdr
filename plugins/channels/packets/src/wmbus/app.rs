//! Wireless M-Bus above the link layer (docs/specs/wmbus-application.md): extended link layer
//! (ELL), authentication and fragmentation layer (AFL), transport layer (TPL) with its security
//! modes, and the records. Decrypts only with a key the owner entered for that very meter: no
//! built-in keys, no guessing, no key tried on another meter.

use super::{crc16, crypto, records};
use crate::hex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// Owner-entered AES-128 keys by meter identity, exactly as the event's "id" ("DME 75893112").
pub type Keys = HashMap<String, [u8; 16]>;

/// Manufacturer code: three letters packed 5 bits each (FLAG ids); hex when a letter is not A–Z.
pub fn manufacturer(m: u16) -> String {
    let s: String = [10, 5, 0]
        .iter()
        .map(|s| (((m >> s) & 0x1F) as u8 + 64) as char)
        .collect();
    if s.chars().all(|c| c.is_ascii_uppercase()) {
        s
    } else {
        format!("0x{:04X}", m & 0x7FFF)
    }
}

/// OMS Vol. 2 Tables 2–4.
pub fn device_type(t: u8) -> &'static str {
    match t {
        0x00 => "Other",
        0x01 => "Oil meter",
        0x02 => "Electricity meter",
        0x03 => "Gas meter",
        0x04 => "Heat meter",
        0x05 => "Steam meter",
        0x06 => "Warm water meter",
        0x07 => "Water meter",
        0x08 => "Heat cost allocator",
        0x09 => "Compressed air meter",
        0x0A | 0x0B => "Cooling meter",
        0x0C => "Heat meter (flow)",
        0x0D => "Heat / cooling meter",
        0x0E => "Bus / system component",
        0x0F => "Unknown device type",
        0x10 => "Irrigation water meter",
        0x11 => "Water data logger",
        0x12 => "Gas data logger",
        0x13 => "Gas converter",
        0x14 => "Calorific value",
        0x15 => "Hot water meter",
        0x16 => "Cold water meter",
        0x17 => "Dual water meter",
        0x18 => "Pressure meter",
        0x19 => "A/D converter",
        0x1A => "Smoke alarm",
        0x1B => "Room sensor",
        0x1C => "Gas detector",
        0x1D => "Carbon monoxide alarm",
        0x1E => "Heat alarm",
        0x1F => "Sensor device",
        0x20 => "Breaker",
        0x21 => "Valve",
        0x25 => "Display unit",
        0x28 => "Waste water meter",
        0x29 => "Garbage",
        0x31 => "Communication controller",
        0x32 => "Unidirectional repeater",
        0x33 => "Bidirectional repeater",
        0x36 => "Radio converter (system side)",
        0x37 => "Radio converter (meter side)",
        0x38 => "Wired adapter",
        0xFF => "Wildcard",
        _ => "Unknown device",
    }
}

/// C field (OMS Tables 15/16).
fn c_name(c: u8) -> String {
    match c {
        0x44 => "SND-NR",
        0x46 => "SND-IR",
        0x47 => "ACC-NR",
        0x48 => "ACC-DMD",
        0x00 | 0x10 | 0x20 | 0x30 => "ACK",
        0x01 | 0x11 | 0x21 | 0x31 => "NACK",
        0x08 | 0x18 | 0x28 | 0x38 => "RSP-UD",
        0x40 => "SND-NKE",
        0x43 => "SND-UD2",
        0x53 | 0x73 => "SND-UD",
        0x5A | 0x7A => "REQ-UD1",
        0x5B | 0x7B => "REQ-UD2",
        0x06 => "CNF-IR",
        _ => return format!("0x{c:02X}"),
    }
    .into()
}

#[derive(Clone, Copy, PartialEq)]
enum Tpl {
    Bare,
    Short,
    Long,
}

/// Name and transport-layer header of an application CI (spec §2); `None` for the rest.
fn ci_info(ci: u8) -> Option<(&'static str, Tpl)> {
    use Tpl::*;
    Some(match ci {
        0x50 => ("Application reset / select", Bare),
        0x53 => ("Application reset / select", Long),
        0x57 => ("Application reset / select", Short),
        0x51 | 0x5A => ("Command (M-Bus)", if ci == 0x51 { Bare } else { Short }),
        0x5B => ("Command (M-Bus)", Long),
        0x52 => ("Selection of device", Bare),
        0x54 => ("Request of selected application", Bare),
        0x55 => ("Request of selected application", Long),
        0x56 => ("Request of selected application", Short),
        0x5F => ("Security management command", Long),
        0x60 => ("Command (DLMS)", Long),
        0x61 => ("Command (DLMS)", Short),
        0x62 => ("Time sync", Short),
        0x64 => ("Command (SML)", Long),
        0x65 => ("Command (SML)", Short),
        0x66 => ("Response of selected application", Bare),
        0x67 => ("Response of selected application", Short),
        0x68 => ("Response of selected application", Long),
        0x6C | 0x6D => ("Time sync", Long),
        0x6E => ("Application error", Short),
        0x6F => ("Application error", Long),
        0x70 => ("Application error", Bare),
        0x71 => ("Alarm", Bare),
        0x72 => ("Response (M-Bus)", Long),
        0x73 => ("Fixed data structure response", Bare),
        0x74 => ("Alarm", Short),
        0x75 => ("Alarm", Long),
        0x78 => ("Response (M-Bus)", Bare),
        0x7A => ("Response (M-Bus)", Short),
        0x7C => ("Response (DLMS)", Long),
        0x7D => ("Response (DLMS)", Short),
        0x7E => ("Response (SML)", Long),
        0x7F => ("Response (SML)", Short),
        0x80 => ("Pure transport layer", Long),
        0x82 | 0x87 => ("Network management", Long),
        0x92 | 0x88 => ("Network management", Short),
        0x8A | 0x93 => ("Pure transport layer", Short),
        0x8B => ("Pure transport layer", Long),
        0x9E => ("Security management response", Short),
        0x9F => ("Security management response", Long),
        0xB8 | 0xBB | 0xBD | 0xBE | 0xBF => ("Set baud rate", Bare),
        0xC0 => ("Image transfer command", Long),
        0xC7 => ("Image transfer command", Short),
        0xC1 => ("Image transfer response", Short),
        0xC2 => ("Image transfer response", Long),
        0xC3 => ("Security information transport command", Long),
        0xC6 => ("Security information transport command", Short),
        0xC4 => ("Security information transport response", Short),
        0xC5 => ("Security information transport response", Long),
        0xCF => ("M-Bus adaptation layer", Bare),
        _ => return None,
    })
}

/// Status byte flags (OMS Table 17), only those set.
fn status_flags(s: u8) -> Vec<String> {
    let mut v: Vec<String> = [
        (4, "battery low"),
        (8, "permanent error"),
        (16, "temporary error"),
    ]
    .iter()
    .filter(|(b, _)| s & b != 0)
    .map(|(_, t)| t.to_string())
    .collect();
    if let Some(t) =
        [None, Some("busy"), Some("application error"), Some("alarm")][(s & 3) as usize]
    {
        v.push(t.into());
    }
    if s >> 5 != 0 {
        v.push(format!("mfr bits 0b{:03b}", s >> 5));
    }
    v
}

/// Accessibility from the B and A bits (OMS Table 10).
fn access(b: bool, a: bool) -> &'static str {
    match (b, a) {
        (false, false) => "unidirectional",
        (false, true) => "bidirectional, no access window",
        (true, false) => "bidirectional, short access window",
        (true, true) => "bidirectional, open for access",
    }
}

fn unsupported(mode: u8) -> String {
    match mode {
        2 | 3 => format!("encrypted (mode {mode}, DES, not supported)"),
        8 => "encrypted (mode 8, AES-CTR, not supported)".into(),
        9 => "encrypted (mode 9, AES-GCM, not supported)".into(),
        10 => "encrypted (mode 10, AES-CCM, not supported)".into(),
        13 => "TLS-encrypted (mode 13)".into(),
        16..=31 => format!("manufacturer-specific encryption (mode {mode})"),
        _ => format!("encrypted (mode {mode}, not supported)"),
    }
}

/// Application error codes (OMS Table 40, M-Bus Table 6).
fn app_error(c: u8) -> &'static str {
    match c {
        0x00 => "unspecified",
        0x01 => "unimplemented CI field",
        0x02 => "buffer too long",
        0x03 => "too many records",
        0x04 => "premature end of record",
        0x05 => "more than 10 DIFEs",
        0x06 => "more than 10 VIFEs",
        0x08 => "application busy",
        0x09 => "too many readouts",
        0x10 => "command not yet finished",
        0x11 => "function not implemented",
        0x12 => "data error (data not available)",
        0x15 => "parameter error",
        0x17 => "message structure error",
        0x20 => "security error",
        0x21 => "security mechanism not supported",
        _ => "reserved",
    }
}

/// A device address as transmitted in the link layer: M (2), ID (4, BCD LE), version, type.
#[derive(Clone, Copy, PartialEq)]
struct Addr([u8; 8]);

impl Addr {
    fn maker(&self) -> String {
        manufacturer(u16::from_le_bytes([self.0[0], self.0[1]]))
    }
    fn number(&self) -> String {
        format!(
            "{:02X}{:02X}{:02X}{:02X}",
            self.0[5], self.0[4], self.0[3], self.0[2]
        )
    }
    fn id(&self) -> String {
        format!("{} {}", self.maker(), self.number())
    }
}

/// The AFL fields decryption and the MAC check need.
struct Afl {
    mcl: Option<u8>,
    mcr: Option<[u8; 4]>,
    ml: Option<[u8; 2]>,
    mac: Option<Vec<u8>>,
}

const KEY_DOES_NOT_FIT: &str = "key does not fit";

/// The walk through the layers of one frame.
struct Walk<'k> {
    keys: &'k Keys,
    dll: Addr,
    meter: Addr,
    ev: Map<String, Value>,
    /// Summary items after the device type and status.
    notes: Vec<String>,
    status: Vec<String>,
    /// Security result for the summary (spec §4.6).
    sec: Option<String>,
    encrypted: bool,
    decrypted: bool,
    app_ci: Option<u8>,
    /// The bytes shown as "data": records (plaintext once decrypted), ciphertext, or raw.
    data: Vec<u8>,
    /// The bytes as received, when they were decrypted (shown beside the plaintext).
    cipher: Option<Vec<u8>>,
    records: Option<Vec<u8>>,
}

impl Walk<'_> {
    fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.ev.insert(k.into(), v.into());
    }

    fn key_failed(&mut self, why: &str) {
        self.sec = Some(KEY_DOES_NOT_FIT.into());
        self.set("key_error", KEY_DOES_NOT_FIT);
        self.set("security", why);
    }

    fn truncated(&mut self, what: &str) {
        self.notes.push(format!("truncated {what}"));
    }

    fn run(&mut self, d: &mut Vec<u8>) {
        let mut at = 10;
        let mut afl = None;
        while let Some(&ci) = d.get(at) {
            self.app_ci = Some(ci);
            let next = match ci {
                0x8C..=0x8F => self.ell(d, at),
                0x90 => self.afl(d, at).map(|(a, next)| {
                    afl = Some(a);
                    next
                }),
                _ => return self.tpl(d, at, afl.as_ref()),
            };
            match next {
                Some(n) => at = n,
                None => return,
            }
        }
    }

    /// Extended link layer at `at`: the index of the next CI, or `None` where the walk stops.
    fn ell(&mut self, d: &mut Vec<u8>, at: usize) -> Option<usize> {
        let ci = d[at];
        let (long, sn) = (ci & 2 != 0, ci & 1 != 0);
        let n = 2 + 8 * long as usize + 6 * sn as usize;
        let Some(h) = d.get(at + 1..at + 1 + n).map(<[u8]>::to_vec) else {
            self.truncated("extended link layer");
            return None;
        };
        let next = at + 1 + n;
        let cc = h[0];
        let bit = |b: u8| cc & 1 << b != 0;
        let mut text = vec![access(bit(7), bit(2)).to_string()];
        for (b, t) in [
            (6, "response delay"),
            (5, "synchronous"),
            (4, "repeated (hop)"),
            (3, "priority"),
            (1, "repeated access"),
        ] {
            if bit(b) {
                text.push(t.into());
            }
        }
        text.push(format!("ACC {}", h[1]));
        let mut e = json!({ "ci": ci, "cc": cc, "acc": h[1] });
        if long {
            // shortcut: 0x8F's receiver address is read like 0x8E's (unverified layout, spec §2.1).
            e["receiver"] = json!(Addr(h[2..10].try_into().unwrap()).id());
        }
        if !sn {
            e["text"] = json!(text.join(", "));
            self.set("ell", e);
            return Some(next);
        }
        let s: [u8; 4] = h[n - 6..n - 2].try_into().unwrap();
        let v = u32::from_le_bytes(s);
        let (enc, minute, session) = (v >> 29, v >> 4 & 0x1FF_FFFF, v & 15);
        text.push(format!(
            "session {session} at minute {minute}{}",
            if enc == 1 { ", AES-CTR" } else { "" }
        ));
        e["text"] = json!(text.join(", "));
        e["session"] = json!(session);
        e["minute"] = json!(minute);
        e["enc"] = json!(enc);
        // PayloadCRC over the plaintext after it; byte order unverified, so either is accepted.
        let crc_ok = |c: &[u8], rest: &[u8]| {
            let x = crc16(rest);
            c == x.to_be_bytes() || c == x.to_le_bytes()
        };
        match enc {
            0 => {
                // shortcut: assumes the PayloadCRC is present when ENC = 0 (unverified, spec open questions).
                e["payload_crc_ok"] = json!(crc_ok(&d[next - 2..next], &d[next..]));
                self.set("ell", e);
                Some(next)
            }
            1 => {
                self.set("ell", e);
                self.encrypted = true;
                let Some(k) = self.keys.get(&self.dll.id()) else {
                    self.sec = Some("encrypted (link layer) · add key".into());
                    self.data = d[next - 2..].to_vec();
                    return None;
                };
                // Lower confidence: the counter block follows a 2013 description of a draft
                // (spec §4.4): DLL M and A, CC without R (then also without H), SN, FN 0, block 0.
                let pt = [cc & !0x02, cc & !0x12].into_iter().find_map(|c| {
                    let mut ctr = [0; 16];
                    ctr[..8].copy_from_slice(&self.dll.0);
                    ctr[8] = c;
                    ctr[9..13].copy_from_slice(&s);
                    let p = crypto::ctr(k, ctr, &d[next - 2..]);
                    crc_ok(&p[..2], &p[2..]).then_some(p)
                });
                let Some(p) = pt else {
                    self.key_failed("key does not fit this meter (link-layer CRC check failed)");
                    return None;
                };
                self.cipher = Some(d[next - 2..].to_vec());
                d.truncate(next - 2);
                d.extend(p);
                self.decrypted = true;
                self.sec = Some("decrypted".into());
                Some(next)
            }
            _ => {
                self.set("ell", e);
                self.encrypted = true;
                self.sec = Some(format!("encrypted (link layer, ENC {enc}, not supported)"));
                None
            }
        }
    }

    /// Authentication and fragmentation layer at `at`.
    fn afl(&mut self, d: &[u8], at: usize) -> Option<(Afl, usize)> {
        let len = d.get(at + 1).copied().unwrap_or(0) as usize;
        let Some(b) = d.get(at + 2..at + 2 + len).filter(|b| b.len() >= 2) else {
            self.truncated("authentication layer");
            return None;
        };
        let next = at + 2 + len;
        let fcl = u16::from_le_bytes([b[0], b[1]]);
        let mut q = 2;
        let mut field = |bit: u16, n: usize| {
            if fcl & bit == 0 {
                return None;
            }
            q += n;
            b.get(q - n..q)
        };
        let mcl = field(0x2000, 1).map(|x| x[0]);
        field(0x0200, 2); // KI: key information, skipped (bit position unverified)
        let mcr: Option<[u8; 4]> = field(0x0800, 4).map(|x| x.try_into().unwrap());
        let ml: Option<[u8; 2]> = field(0x1000, 2).map(|x| x.try_into().unwrap());
        let mac_len = match mcl.map(|m| m & 15) {
            Some(6) => 12,
            Some(7) => 16,
            _ => 8,
        };
        let mac = field(0x0400, mac_len).map(<[u8]>::to_vec);
        let (more, fid) = (fcl & 0x4000 != 0, fcl & 0xFF);
        let mut e =
            json!({ "fcl": fcl, "fragment": fid, "more_fragments": more, "mac": mac.is_some() });
        if let Some(c) = mcr {
            e["message_counter"] = json!(u32::from_le_bytes(c));
        }
        if let Some(m) = mcl {
            e["mcl"] = json!(m);
        }
        self.set("afl", e);
        if more || fid > 1 {
            // Fragments come only in bidirectional sessions: not reassembled.
            self.notes.push(format!(
                "fragment {fid}{}",
                if more { " (more follow)" } else { "" }
            ));
            self.data = d[next..].to_vec();
            return None;
        }
        Some((Afl { mcl, mcr, ml, mac }, next))
    }

    /// Transport layer and application data from the CI at `at`.
    fn tpl(&mut self, d: &[u8], at: usize, afl: Option<&Afl>) {
        let ci = d[at];
        let Some((name, hdr)) = ci_info(ci) else {
            self.notes.push(if (0xA0..=0xB7).contains(&ci) {
                format!("maker's own data format (CI 0x{ci:02X})")
            } else {
                format!("unknown CI 0x{ci:02X}")
            });
            self.data = d[at + 1..].to_vec();
            return;
        };
        self.set("ci_name", name);
        let mut p = at + 1;
        if hdr == Tpl::Long {
            let Some(h) = d.get(p..p + 8) else {
                return self.truncated("transport header");
            };
            self.meter = Addr([h[4], h[5], h[0], h[1], h[2], h[3], h[6], h[7]]);
            p += 8;
        }
        let (mut mode, mut blocks, mut acc, mut key_id) = (0u8, 0usize, 0u8, 0u8);
        if hdr != Tpl::Bare {
            let Some(h) = d.get(p..p + 4) else {
                return self.truncated("transport header");
            };
            let (sts, cf) = (h[1], u16::from_le_bytes([h[2], h[3]]));
            acc = h[0];
            p += 4;
            mode = (cf >> 8 & 0x1F) as u8;
            self.status = status_flags(sts);
            self.set("access_number", acc);
            self.set("status", sts);
            self.set("config", cf);
            self.set("security_mode", mode);
            let bit = |b: u8| cf & 1 << b != 0;
            match mode {
                0 | 4 | 5 => {
                    blocks = (cf >> 4 & 15) as usize;
                    self.set("accessibility", access(bit(15), bit(14)));
                    self.set("synchronous", bit(13));
                }
                7 => {
                    blocks = (cf >> 4 & 15) as usize;
                    self.set("content", cf >> 14);
                    self.set("content_index", cf & 7);
                    let Some(&cfe) = d.get(p) else {
                        return self.truncated("transport header");
                    };
                    p += 1;
                    key_id = cfe & 15;
                    self.set("key_id", key_id);
                    self.set("kdf", cfe >> 4 & 3);
                    if cfe >> 4 & 3 != 1 {
                        self.encrypted = true;
                        self.sec = Some(format!(
                            "encrypted (mode 7, KDF {}, not supported)",
                            cfe >> 4 & 3
                        ));
                        self.data = d[p..].to_vec();
                        return;
                    }
                }
                _ => {}
            }
            if blocks > 0 {
                self.set("encrypted_blocks", blocks);
            }
        }
        let rest = &d[p..];
        let body = match mode {
            0 => rest.to_vec(),
            4 | 5 | 7 if blocks == 0 => rest.to_vec(),
            4 | 5 | 7 => {
                self.encrypted = true;
                let len = if blocks == 15 {
                    rest.len()
                } else {
                    16 * blocks
                };
                if len == 0 || rest.len() < len || len % 16 != 0 {
                    self.sec = Some("truncated encrypted data".into());
                    self.data = rest.to_vec();
                    return;
                }
                let (ct, tail) = rest.split_at(len);
                match self.keys.get(&self.meter.id()) {
                    None if tail.is_empty() => {
                        self.sec = Some(format!("encrypted (mode {mode}) · add key"));
                        self.data = rest.to_vec();
                        return;
                    }
                    None => {
                        self.sec = Some("partly encrypted".into());
                        tail.to_vec()
                    }
                    Some(k) => {
                        let pt = match mode {
                            5 => {
                                let mut iv = [acc; 16];
                                iv[..8].copy_from_slice(&self.meter.0);
                                crypto::cbc_decrypt(k, iv, ct)
                            }
                            4 => crypto::cbc_decrypt(k, [0; 16], ct),
                            _ => match mode7_key(k, afl, self.meter, &d[at..]) {
                                Ok(kenc) => crypto::cbc_decrypt(&kenc, [0; 16], ct),
                                Err(why) => {
                                    self.data = rest.to_vec();
                                    if why.starts_with("key") {
                                        self.key_failed(why);
                                    } else {
                                        self.sec = Some(why.into());
                                    }
                                    return;
                                }
                            },
                        };
                        if pt[..2] != [0x2F, 0x2F] {
                            self.data = rest.to_vec();
                            let why = if key_id != 0 {
                                format!(
                                    "key does not fit this meter (the frame uses key id {key_id})"
                                )
                            } else {
                                "key does not fit this meter (decryption check failed)".into()
                            };
                            return self.key_failed(&why);
                        }
                        self.decrypted = true;
                        self.sec = Some("decrypted".into());
                        self.cipher = Some(rest.to_vec());
                        [&pt[2..], tail].concat()
                    }
                }
            }
            m => {
                self.encrypted = true;
                self.sec = Some(unsupported(m));
                self.data = rest.to_vec();
                return;
            }
        };
        self.data = body.clone();
        match ci {
            0x72 | 0x78 | 0x7A => self.records = Some(body),
            0x6E..=0x70 => {
                if let Some(&c) = body.first() {
                    self.set("app_error", c);
                    self.notes
                        .push(format!("application error: {}", app_error(c)));
                }
            }
            _ => {}
        }
    }
}

/// Mode 7 (OMS 9.2.5, 9.3.6): Kenc from the AFL message counter and the meter ID, after
/// checking the AFL MAC with Kmac where the frame has one. `msg` runs from the TPL CI to the end.
fn mode7_key(
    k: &[u8; 16],
    afl: Option<&Afl>,
    meter: Addr,
    msg: &[u8],
) -> Result<[u8; 16], &'static str> {
    const NO_COUNTER: &str = "mode 7 without message counter, cannot decrypt";
    let c = afl.and_then(|a| a.mcr).ok_or(NO_COUNTER)?;
    let derive = |kind: u8| {
        let mut m = [7u8; 16];
        m[0] = kind;
        m[1..5].copy_from_slice(&c);
        m[5..9].copy_from_slice(&meter.0[2..6]);
        crypto::cmac(k, &m)
    };
    if let Some(Afl {
        mcl: Some(mcl),
        mac: Some(mac),
        ml,
        ..
    }) = afl
    {
        let mut m = vec![*mcl];
        m.extend(c);
        if mcl & 0x40 != 0 {
            m.extend(ml.unwrap_or_default());
        }
        m.extend(msg);
        if crypto::cmac(&derive(1), &m)[..mac.len()] != mac[..] {
            return Err("key does not fit this meter (MAC check failed)");
        }
    }
    Ok(derive(0))
}

/// Order in the summary: energy, volume, HCA units, temperatures, power, flow, other values;
/// text, dates and identifiers last.
fn rank(r: &Value) -> u8 {
    if !r["value"].is_number() {
        return 8;
    }
    match r["quantity"].as_str().unwrap_or("") {
        "energy" => 0,
        "volume" => 1,
        "heat cost units" => 2,
        "flow temperature" => 3,
        "return temperature" => 4,
        "power" => 5,
        "volume flow" => 6,
        "fabrication number" | "identification" | "bus address" | "access number" => 8,
        _ => 7,
    }
}

/// Up to 4 current records (storage 0, tariff 0, subunit 0, instantaneous), or due-date ones.
pub(super) fn headline(recs: &[Value]) -> Vec<String> {
    let current = |r: &&Value, st: u64| {
        r["storage"] == st
            && r["tariff"] == 0
            && r["subunit"] == 0
            && r["function"] == "instantaneous"
    };
    let mut v: Vec<&Value> = recs.iter().filter(|r| current(r, 0)).collect();
    if v.is_empty() {
        v = recs.iter().filter(|r| current(r, 1)).collect();
    }
    v.sort_by_key(|r| rank(r));
    v.iter()
        .take(4)
        .filter_map(|r| r["text"].as_str().map(str::to_string))
        .collect()
}

/// Decodes a frame's data (CRCs removed), from L on; `keys` are the owner's, by meter identity.
pub fn decode(frame: &[u8], mode: &str, keys: &Keys) -> Value {
    let dll = Addr(
        frame[2..10]
            .try_into()
            .expect("a frame has a 10-byte header"),
    );
    let mut w = Walk {
        keys,
        dll,
        meter: dll,
        ev: Map::new(),
        notes: Vec::new(),
        status: Vec::new(),
        sec: None,
        encrypted: false,
        decrypted: false,
        app_ci: None,
        data: Vec::new(),
        cipher: None,
        records: None,
    };
    let mut d = frame.to_vec();
    w.run(&mut d);
    let meter = w.meter;
    let kind = device_type(meter.0[7]);
    let walked = w.records.as_deref().map(records::walk).unwrap_or_default();
    let mut summary = vec![kind.to_string()];
    if meter != dll {
        summary.push(format!("via {}", dll.id()));
        w.set("via", dll.id());
    }
    summary.extend(w.status.iter().cloned());
    summary.extend(w.sec.clone());
    summary.extend(w.notes.iter().cloned());
    summary.extend(headline(&walked.records));
    if let Some((b, more)) = &walked.mfr {
        w.set("manufacturer_data", hex(b));
        if *more {
            w.set("more_records_follow", true);
        }
    }
    if let Some((why, rest)) = &walked.error {
        w.set("record_error", why.as_str());
        w.set("record_rest", hex(rest));
    }
    if !w.status.is_empty() {
        w.set("status_text", w.status.clone());
    }
    let mut ev = json!({
        "protocol": format!("wM-Bus {mode}"),
        "crc_ok": true,
        "manufacturer": meter.maker(),
        "meter_id": meter.number(),
        "version": meter.0[6],
        "device_type": kind,
        "device_type_code": meter.0[7],
        "c_field": frame[1],
        "c_name": c_name(frame[1]),
        "ci": frame.get(10),
        "app_ci": w.app_ci,
        "data": hex(&w.data),
        "encrypted_data": w.cipher.as_deref().map(hex),
        "encrypted": w.encrypted,
        "decrypted": w.decrypted,
        "records": walked.records,
        "id": meter.id(),
        "summary": summary.join(" · "),
    });
    if u16::from_le_bytes([meter.0[0], meter.0[1]]) & 0x8000 != 0 {
        ev["manufacturer_bit15"] = json!(true);
    }
    ev.as_object_mut().unwrap().extend(w.ev);
    ev
}

#[cfg(test)]
mod tests {
    use super::super::blocks_a;
    use super::super::records::tests::h;
    use super::*;

    fn key(s: &str) -> [u8; 16] {
        h(s).try_into().unwrap()
    }

    fn keys(id: &str, k: &str) -> Keys {
        Keys::from([(id.to_string(), key(k))])
    }

    fn texts(p: &Value) -> Vec<&str> {
        p["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["text"].as_str().unwrap())
            .collect()
    }

    const N21: &str = "2E 44 93 15 78 56 34 12 33 03 33 63 | 7A 2A 00 20 25 59 23 C9 5A AA 26 D1 B2 E7 49 3B C2 AD | 01 3E C4 A6 F6 D3 52 9B 52 0E DF F0 EA 6D EF C9 55 B2 | 9D 6D 69 EB F3 EC 8A";
    const N23: &str = "43 44 93 15 78 56 34 12 33 03 7A C9 | 8C 20 75 90 0F 00 2C 25 B3 0A 00 00 21 92 4D 4F BA 37 | 2F B6 6E 01 7A 75 00 20 07 10 90 58 47 5F 4B C9 D1 28 | 1D F8 78 B8 0A 1B 0F 98 B6 29 02 4A AC 72 79 42 93 98 | BF C5 49 23 3C 01 40 82 9B 93 BA A1";
    const N63: &str = "30 44 93 44 44 33 22 11 55 37 A3 52 | 8C 00 75 72 88 77 66 55 93 44 55 08 00 04 10 05 1B 2F | 00 DF E2 A7 82 14 6D 15 13 58 1C D2 F8 3F 39 04 D7 57 | 0C FD 10 78 56 34 12 FB 35";
    const OMS_GAS: [&str; 3] = [
        "Volume 28504.27 m³",
        "Date and time 2008-05-31 23:50",
        "Error flags 0x0000",
    ];

    fn frame(format_a: &str) -> Vec<u8> {
        blocks_a(&h(format_a)).expect("block CRCs")
    }

    /// Spec §7.1: OMS Annex N.2.1, mode 5.
    #[test]
    fn oms_mode5() {
        let d = frame(N21);
        let p = decode(
            &d,
            "T1",
            &keys(
                "ELS 12345678",
                "01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F 11",
            ),
        );
        assert_eq!(
            (p["id"].as_str(), p["device_type"].as_str()),
            (Some("ELS 12345678"), Some("Gas meter"))
        );
        assert_eq!(
            (
                p["access_number"].as_u64(),
                p["security_mode"].as_u64(),
                p["encrypted_blocks"].as_u64()
            ),
            (Some(0x2A), Some(5), Some(2))
        );
        assert_eq!(
            (p["encrypted"].as_bool(), p["decrypted"].as_bool()),
            (Some(true), Some(true))
        );
        assert_eq!(texts(&p), OMS_GAS);
        assert_eq!(
            p["summary"],
            "Gas meter · decrypted · Volume 28504.27 m³ · Date and time 2008-05-31 23:50 · Error flags 0x0000"
        );

        // Without a key: header only, the payload stays encrypted.
        let p = decode(&d, "T1", &Keys::new());
        assert_eq!(p["summary"], "Gas meter · encrypted (mode 5) · add key");
        assert!(p["records"].as_array().unwrap().is_empty());
        // A key for another meter is never tried.
        let p = decode(
            &d,
            "T1",
            &keys(
                "ELS 12345679",
                "01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F 11",
            ),
        );
        assert_eq!(p["decrypted"], false);
        // The wrong key is caught by the 2F 2F check.
        let p = decode(
            &d,
            "T1",
            &keys("ELS 12345678", "00000000000000000000000000000000"),
        );
        assert_eq!(
            (p["key_error"].as_str(), p["summary"].as_str()),
            (
                Some("key does not fit"),
                Some("Gas meter · key does not fit")
            )
        );
        assert!(p["records"].as_array().unwrap().is_empty());
    }

    /// Spec §7.2: OMS Annex N.2.3, mode 7 with AFL and short ELL.
    #[test]
    fn oms_mode7() {
        let mk = key("00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F");
        let mut m = h("00 B3 0A 00 00 78 56 34 12 07 07 07 07 07 07 07");
        assert_eq!(
            crypto::cmac(&mk, &m).to_vec(),
            h("EC CF 39 D4 75 D7 30 B8 28 4F DF DC 19 95 D5 2F")
        );
        m[0] = 1;
        assert_eq!(
            crypto::cmac(&mk, &m).to_vec(),
            h("C9 CD 19 FF 5A 9A AD 5A 6B BD A1 3B D2 C4 C7 AD")
        );

        let d = frame(N23);
        let p = decode(
            &d,
            "T1",
            &keys("ELS 12345678", "000102030405060708090A0B0C0D0E0F"),
        );
        assert_eq!(p["afl"]["message_counter"], 2739);
        assert_eq!(p["ell"]["acc"], 0x75);
        assert_eq!(
            (p["security_mode"].as_u64(), p["decrypted"].as_bool()),
            (Some(7), Some(true))
        );
        assert_eq!(texts(&p), OMS_GAS);

        // A wrong key fails the MAC check before anything is decrypted.
        let p = decode(
            &d,
            "T1",
            &keys("ELS 12345678", "000102030405060708090A0B0C0D0E00"),
        );
        assert_eq!(p["key_error"], "key does not fit");
        assert_eq!(
            p["security"],
            "key does not fit this meter (MAC check failed)"
        );
    }

    /// Spec §7.3: OMS Annex N.6.3, partly encrypted mode 5 behind an RF adapter.
    #[test]
    fn oms_mode5_partly_encrypted_via_adapter() {
        let d = frame(N63);
        let k = keys("QDS 55667788", "000102030405060708090A0B0C0D0E0F");
        let p = decode(&d, "T1", &k);
        assert_eq!(
            (p["id"].as_str(), p["via"].as_str()),
            (Some("QDS 55667788"), Some("QDS 11223344"))
        );
        assert_eq!(
            texts(&p),
            [
                "Heat cost units 1234",
                "Date 2007-04-30 (due date)",
                "Heat cost units 23456 (due date)",
                "Customer location 12345678"
            ]
        );
        assert_eq!(
            p["summary"],
            "Heat cost allocator · via QDS 11223344 · battery low · decrypted · Heat cost units 1234 · Customer location 12345678"
        );
        // Without the key: the plain tail only.
        let p = decode(&d, "T1", &Keys::new());
        assert_eq!(texts(&p), ["Customer location 12345678"]);
        assert!(p["summary"].as_str().unwrap().contains("partly encrypted"));
        // The adapter's key does not decrypt the meter's data.
        let p = decode(
            &d,
            "T1",
            &keys("QDS 11223344", "000102030405060708090A0B0C0D0E0F"),
        );
        assert_eq!(p["decrypted"], false);
    }

    /// Spec §7.4: constructed mode 5 heat meter.
    #[test]
    fn constructed_heat_meter() {
        let d = h(
            "4E 44 43 04 13 12 26 20 01 04 7A 5C 00 40 25 8A C5 D6 6B 5F C7 AC DB B6 20 95 B7 23 05 CD F1 71 E5 A1 E0 29 67 C6 9D C2 1F 92 D7 9F 10 D5 2C A6 66 20 31 D6 B7 D6 DC D4 3F 31 8F 5C 72 42 FE 4D AD C7 78 BE 16 0C 7A FD FF A4 9C 1B 9D 27 94",
        );
        assert_eq!(
            frame(
                "4E 44 43 04 13 12 26 20 01 04 1F 93 | 7A 5C 00 40 25 8A C5 D6 6B 5F C7 AC DB B6 20 95 A8 39 | B7 23 05 CD F1 71 E5 A1 E0 29 67 C6 9D C2 1F 92 F0 B2 | D7 9F 10 D5 2C A6 66 20 31 D6 B7 D6 DC D4 3F 31 7F E2 | 8F 5C 72 42 FE 4D AD C7 78 BE 16 0C 7A FD FF A4 FF E2 | 9C 1B 9D 27 94 EF 02"
            ),
            d
        );
        let p = decode(
            &d,
            "C1",
            &keys(
                "ABC 20261213",
                "4B 1C 9E 30 A2 77 D5 08 61 F3 2D 94 C0 5A E8 17",
            ),
        );
        assert_eq!(
            texts(&p),
            [
                "Energy 4.567 MWh",
                "Volume 1234.56 m³",
                "Flow temperature 55.3 °C",
                "Return temperature 31.2 °C",
                "Temperature difference 24.10 K",
                "Power 12.000 kW",
                "Date and time 2026-12-13 14:05",
                "Energy 4.000 MWh (due date)",
                "Date 2026-12-01 (due date)",
                "Remaining battery lifetime 3650 days",
            ]
        );
        assert_eq!(
            p["summary"],
            "Heat meter · decrypted · Energy 4.567 MWh · Volume 1234.56 m³ · Flow temperature 55.3 °C · Return temperature 31.2 °C"
        );
        let p = decode(
            &d,
            "C1",
            &keys("ABC 20261213", "00000000000000000000000000000000"),
        );
        assert_eq!(p["summary"], "Heat meter · key does not fit");
    }

    /// Spec §7.5: constructed ELL 0x8D AES-CTR (encodes the spec's unverified assumptions).
    #[test]
    fn constructed_ell_ctr() {
        let d = h(
            "23 44 43 04 26 59 41 31 02 07 8D 20 33 03 24 1E 20 73 02 A8 23 CC 38 AF E7 52 20 D7 FF 40 31 3C 80 A8 46 22",
        );
        assert_eq!(
            frame(
                "23 44 43 04 26 59 41 31 02 07 F0 6B | 8D 20 33 03 24 1E 20 73 02 A8 23 CC 38 AF E7 52 47 74 | 20 D7 FF 40 31 3C 80 A8 46 22 FC F6"
            ),
            d
        );
        let p = decode(
            &d,
            "T1",
            &keys("ABC 31415926", "000102030405060708090A0B0C0D0E0F"),
        );
        assert_eq!(
            (p["ell"]["minute"].as_u64(), p["ell"]["session"].as_u64()),
            (Some(123456), Some(3))
        );
        assert_eq!(
            texts(&p),
            [
                "Volume 98.765 m³",
                "Date 2026-12-01 (due date)",
                "Volume 91.000 m³ (due date)"
            ]
        );
        assert_eq!(p["app_ci"], 0x78);
        let p = decode(&d, "T1", &Keys::new());
        assert_eq!(
            p["summary"],
            "Water meter · encrypted (link layer) · add key"
        );
        let p = decode(
            &d,
            "T1",
            &keys("ABC 31415926", "000102030405060708090A0B0C0D0E00"),
        );
        assert_eq!(p["key_error"], "key does not fit");
    }

    /// The owner's water meter as heard (DME, T1): short ELL, AFL with counter and MAC, short
    /// TPL in mode 7 with 4 encrypted blocks. Without a key it stays encrypted.
    #[test]
    fn owners_water_meter_without_key() {
        let mut d = h("00 44 A5 11 12 31 89 75 76 07");
        d.extend(h(
            "8C 20 25 90 0F 00 2C 25 A7 3E 1E 00 42 5D D8 00 1E D1 4D 47 7A 25 00 41 07 10",
        ));
        d.extend([0x4B; 64]);
        d[0] = (d.len() - 1) as u8;
        let p = decode(&d, "T1", &Keys::new());
        assert_eq!(p["id"], "DME 75893112");
        assert_eq!(
            (
                p["security_mode"].as_u64(),
                p["encrypted_blocks"].as_u64(),
                p["key_id"].as_u64()
            ),
            (Some(7), Some(4), Some(0))
        );
        assert_eq!(
            (
                p["afl"]["message_counter"].as_u64(),
                p["afl"]["mac"].as_bool()
            ),
            (Some(0x001E_3EA7), Some(true))
        );
        assert_eq!(
            (p["encrypted"].as_bool(), p["decrypted"].as_bool()),
            (Some(true), Some(false))
        );
        assert_eq!(p["summary"], "Water meter · encrypted (mode 7) · add key");
        // Some key that is not the meter's: the MAC check says so.
        let p = decode(
            &d,
            "T1",
            &keys("DME 75893112", "000102030405060708090A0B0C0D0E0F"),
        );
        assert_eq!(p["key_error"], "key does not fit");
    }

    /// Random frames (biased towards the layer CIs) never panic, with or without a key.
    #[test]
    fn random_frames_do_not_panic() {
        let mut x = 0x1234_5678u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let cis = [0x8C, 0x8D, 0x8E, 0x8F, 0x90, 0x7A, 0x72, 0x78, 0x6E, 0xA1];
        for _ in 0..20_000 {
            let n = 10 + rnd() as usize % 120;
            let mut d: Vec<u8> = (0..n).map(|_| rnd() as u8).collect();
            for k in [10, 13, 14, 24] {
                if k < n && rnd() % 2 == 0 {
                    d[k] = cis[rnd() as usize % cis.len()];
                }
            }
            let id = Addr(d[2..10].try_into().unwrap()).id();
            decode(&d, "T1", &Keys::new());
            decode(&d, "T1", &Keys::from([(id, [7; 16])]));
            records::walk(&d[10..]);
        }
    }

    #[test]
    fn headers_and_names() {
        // §7.7: manufacturer codes.
        for (b, m) in [
            ([0x93, 0x15], "ELS"),
            ([0x93, 0x44], "QDS"),
            ([0x43, 0x04], "ABC"),
            ([0x24, 0x40], "PAD"),
        ] {
            assert_eq!(manufacturer(u16::from_le_bytes(b)), m);
        }
        assert_eq!(crc16(&h("2E 44 93 15 78 56 34 12 33 03")), 0x3363);
        assert_eq!(device_type(0x31), "Communication controller");
        assert_eq!(device_type(0x37), "Radio converter (meter side)");
        assert_eq!(status_flags(0x04), ["battery low"]);
        assert_eq!(status_flags(0x23), ["alarm", "mfr bits 0b001"]);
        // Application error CI.
        let mut d = h("00 44 93 15 78 56 34 12 33 03 6E 01 00 00 00 20");
        d[0] = (d.len() - 1) as u8;
        let p = decode(&d, "T1", &Keys::new());
        assert_eq!(
            p["summary"],
            "Gas meter · application error: security error"
        );
        // A fragment is named, not reassembled.
        let mut d = h("00 44 93 15 78 56 34 12 33 03 90 03 01 78 25 AA BB");
        d[0] = (d.len() - 1) as u8;
        let p = decode(&d, "T1", &Keys::new());
        assert_eq!(p["summary"], "Gas meter · fragment 1 (more follow)");
    }
}
