//! Z-Wave application layer (docs/specs/zwave-commands.md): encapsulations unwrapped outer to
//! inner (CRC-16, Multi Channel, Supervision, Multi Command, Security S0/S2), the protocol class
//! with the Node Information Frame, and the application command classes with their values and
//! units. Starts at the first payload byte of an MPDU whose checksum is good.
//!
//! Privacy (§8): User Code PINs and transferred network keys are never shown, not even as hex.

use crate::hex;
use crate::zwave::crc16;
use crate::zwave_sec::{Miss, Security};
use serde_json::{Map, Value, json};

/// Where a payload was heard, the security state to decrypt it, and what was found.
pub struct Cx<'a> {
    pub home: u32,
    pub src: u8,
    pub dst: u8,
    /// Sent as multicast or broadcast (S2 frames then use a group nonce, not decrypted).
    pub group: bool,
    pub now: f64,
    pub sec: &'a mut Security,
    pub encap: Vec<String>,
    /// Event fields: command_class, command, command_name, fields, value, endpoint, encrypted,
    /// decrypted, security_class, crc16_ok, …
    pub out: Map<String, Value>,
    /// The payload held a User Code or a network key: the raw bytes must not be shown.
    pub secret: bool,
}

impl<'a> Cx<'a> {
    pub fn new(home: u32, src: u8, dst: u8, group: bool, now: f64, sec: &'a mut Security) -> Self {
        Cx {
            home,
            src,
            dst,
            group,
            now,
            sec,
            encap: Vec::new(),
            out: Map::new(),
            secret: false,
        }
    }
    fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.out.insert(k.into(), v.into());
    }
}

/// Decodes one application payload; returns the summary tail (encap tags, class, command, value).
pub fn decode(b: &[u8], cx: &mut Cx) -> String {
    let tail = if b == [0] {
        cx.set("command_class", "No Operation");
        "NOP".to_string()
    } else {
        cmd(b, cx, 0)
    };
    if !cx.encap.is_empty() {
        cx.set("encap", cx.encap.clone());
    }
    cx.encap
        .iter()
        .cloned()
        .chain([tail])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One command, unwrapping encapsulations (at most 8 deep).
fn cmd(b: &[u8], cx: &mut Cx, depth: usize) -> String {
    if depth > 8 {
        return format!("nested too deep · {}", hex(b));
    }
    let (Some(&cc), Some(&c)) = (b.first(), b.get(1)) else {
        return leaf(b, cx);
    };
    let n = b.len();
    match (cc, c) {
        (0x56, 0x01) if n >= 4 => {
            let ok = crc16(&b[..n - 2]) == u16::from_be_bytes([b[n - 2], b[n - 1]]);
            cx.set("crc16_ok", ok);
            cx.encap.push(if ok { "CRC-16" } else { "CRC-16 ✖" }.into());
            cmd(&b[2..n - 2], cx, depth + 1)
        }
        (0x60, 0x0D) if n >= 5 => {
            let (s, t) = (b[2] & 0x7F, b[3]);
            let (dst, tag) = if t & 0x80 != 0 {
                let eps: Vec<u8> = (0..7).filter(|k| t >> k & 1 == 1).map(|k| k + 1).collect();
                let l = eps.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
                (json!(eps), format!("ep {s}›{{{l}}}"))
            } else {
                (json!(t), format!("ep {s}›{t}"))
            };
            cx.set("endpoint", json!({ "src": s, "dst": dst }));
            cx.encap.push(tag);
            cmd(&b[4..], cx, depth + 1)
        }
        (0x60, 0x06) if n >= 4 => {
            let i = b[2] & 0x7F;
            cx.set("endpoint", json!({ "instance": i }));
            cx.encap.push(format!("instance {i}"));
            cmd(&b[3..], cx, depth + 1)
        }
        (0x6C, 0x01) if n >= 5 => {
            let len = b[3] as usize;
            let tag = format!(
                "supervised #{}{}",
                b[2] & 0x3F,
                if b[2] & 0x80 != 0 { " +updates" } else { "" }
            );
            if 4 + len != n {
                cx.set("length_mismatch", true);
            }
            cx.encap.push(tag);
            cmd(&b[4..(4 + len).min(n)], cx, depth + 1)
        }
        (0x8F, 0x01) if n >= 3 => {
            cx.encap.push("multi".into());
            let (mut at, mut tails, mut all) = (3, Vec::new(), Vec::new());
            for _ in 0..b[2] {
                let Some(inner) = b.get(at).and_then(|&l| b.get(at + 1..at + 1 + l as usize))
                else {
                    break;
                };
                tails.push(cmd(inner, cx, depth + 1));
                all.push(json!({
                    "command_class": cx.out.get("command_class"),
                    "command_name": cx.out.get("command_name"),
                    "fields": cx.out.get("fields"),
                    "value": cx.out.get("value"),
                }));
                at += 1 + inner.len();
            }
            cx.set("commands", all);
            tails.join(" + ")
        }
        (0x98, 0x81 | 0xC1) => match cx.sec.s0_open(cx.home, cx.src, cx.dst, b, cx.now) {
            Ok(inner) => {
                decrypted(cx, "S0");
                cx.encap.push("S0".into());
                cmd(&inner, cx, depth + 1)
            }
            Err(Miss::FirstPart) => {
                decrypted(cx, "S0");
                cx.encap.push("S0".into());
                cx.set("command_class", "Security S0");
                "first part of two".into()
            }
            Err(m) => {
                missed(cx, m);
                leaf(b, cx)
            }
        },
        (0x9F, 0x03) => s2_encap(b, cx, depth),
        _ => leaf(b, cx),
    }
}

/// A secured frame that stayed encrypted although a key was entered: say why.
fn missed(cx: &mut Cx, m: Miss) {
    match m {
        Miss::KeyError => cx.set("key_error", "key does not fit"),
        Miss::NoNonce => cx.set(
            "key_note",
            "waiting for a nonce exchange between these nodes",
        ),
        _ => {}
    }
}

fn decrypted(cx: &mut Cx, class: &str) {
    cx.set("encrypted", false);
    cx.set("decrypted", true);
    cx.set("security_class", class);
}

/// S2 Message Encapsulation: unencrypted extensions, then decryption if a key and the SPAN are known.
fn s2_encap(b: &[u8], cx: &mut Cx, depth: usize) -> String {
    let n = b.len();
    if n < 12 {
        return leaf(b, cx);
    }
    let (seq, flags) = (b[2], b[3]);
    let (mut at, mut exts, mut sei, mut group) = (4, Vec::new(), None, None);
    if flags & 1 != 0 {
        for _ in 0..8 {
            let len = b[at] as usize;
            if len < 2 || at + len > n - 8 {
                return leaf(b, cx);
            }
            let (t, data) = (b[at + 1], &b[at + 2..at + len]);
            exts.push(match t & 0x3F {
                1 => {
                    sei = data.try_into().ok();
                    "SPAN".to_string()
                }
                3 => {
                    group = data.first().copied();
                    format!("MGRP group {}", group.unwrap_or(0))
                }
                4 => "MOS".into(),
                x => format!("extension 0x{x:02X}"),
            });
            at += len;
            if t & 0x80 == 0 {
                break;
            }
        }
    }
    let res = if cx.group {
        Err(Miss::NoKey)
    } else {
        cx.sec.s2_open(cx.home, (cx.src, cx.dst), b, at, sei, cx.now)
    };
    match res {
        Err(m) => missed(cx, m),
        Ok((pt, class)) => {
            let mut inner = &pt[..];
            // Encrypted extensions: an MPAN carries a group's nonce state, which is never shown.
            if flags & 2 != 0 {
                for _ in 0..8 {
                    let Some((&len, &t)) = inner.first().zip(inner.get(1)) else {
                        break;
                    };
                    if len < 2 || len as usize > inner.len() {
                        break;
                    }
                    if t & 0x3F == 2 {
                        cx.set("mpan_group", inner.get(2).copied());
                    }
                    inner = &inner[len as usize..];
                    if t & 0x80 == 0 {
                        break;
                    }
                }
            }
            decrypted(cx, class);
            cx.encap
                .push(format!("S2 #{seq} {}", class.trim_start_matches("S2 ")));
            return cmd(inner, cx, depth + 1);
        }
    }
    let mut d = D::default();
    d.put("seq", seq);
    d.put("extensions", exts.clone());
    d.put("ciphertext_len", n - 8 - at);
    let text = if cx.group {
        d.head = Some("S2 multicast".into());
        format!(
            "group {} · encrypted",
            group.map_or("?".into(), |g| g.to_string())
        )
    } else {
        d.head = Some(format!("Security 2 Message Encap #{seq}"));
        exts.iter()
            .cloned()
            .chain([format!("encrypted ({} bytes)", n - 8 - at)])
            .collect::<Vec<_>>()
            .join(" · ")
    };
    d.val(text);
    cx.set("encrypted", true);
    finish(cx, 0x9F, 0x03, "Message Encapsulation".into(), d)
}

/// Reads parameters; every read is optional so short (older-version) commands still decode.
struct R<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> R<'a> {
    fn u8(&mut self) -> Option<u8> {
        let x = *self.b.get(self.i)?;
        self.i += 1;
        Some(x)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.i..self.i + n)?;
        self.i += n;
        Some(s)
    }
    fn be(&mut self, n: usize) -> Option<u64> {
        Some(self.take(n)?.iter().fold(0, |a, &x| a << 8 | x as u64))
    }
    fn u16(&mut self) -> Option<u16> {
        self.be(2).map(|v| v as u16)
    }
    /// Signed big-endian integer of 1 to 8 bytes.
    fn signed(&mut self, n: usize) -> Option<i64> {
        let sh = 64 - 8 * n as u32;
        Some(((self.be(n)? << sh) as i64) >> sh)
    }
    fn rest(&mut self) -> &'a [u8] {
        let s = &self.b[self.i.min(self.b.len())..];
        self.i = self.b.len();
        s
    }
    fn left(&self) -> usize {
        self.b.len().saturating_sub(self.i)
    }
}

/// A decoded command: fields, value parts (joined with " · ") and an optional summary head.
#[derive(Default)]
struct D {
    f: Map<String, Value>,
    v: Vec<String>,
    head: Option<String>,
    /// Holds a user code: the raw payload must not be kept.
    secret: bool,
}

impl D {
    fn put(&mut self, k: &str, v: impl Into<Value>) {
        self.f.insert(k.into(), v.into());
    }
    fn val(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !s.is_empty() {
            self.v.push(s);
        }
    }
}

/// Runs a decoding step that may stop early when the command is short.
fn opt(f: impl FnOnce() -> Option<()>) {
    f();
}

/// The innermost command.
fn leaf(b: &[u8], cx: &mut Cx) -> String {
    let Some(&first) = b.first() else {
        return String::new();
    };
    let ext = first >= 0xF1 && b.len() >= 2;
    let (cc, at) = if ext {
        (u16::from_be_bytes([first, b[1]]), 2)
    } else {
        (first as u16, 1)
    };
    let name = cc_name(cc);
    for k in ["command", "command_name", "fields", "value"] {
        cx.out.remove(k);
    }
    cx.set("command_class", name.clone());
    if cc == 0x91 {
        // Manufacturer Proprietary: the maker's id, then its own bytes.
        let mut r = R { b: &b[1..], i: 0 };
        let mut d = D::default();
        if let Some(m) = r.u16() {
            d.put("manufacturer_id", format!("{m:04X}"));
            d.val(format!("{m:04X}"));
        }
        d.put("data", hex(r.rest()));
        d.val(hex(&b[b.len().min(3)..]));
        d.head = Some(name);
        return finish(cx, 0x91, b.get(1).copied().unwrap_or(0), String::new(), d);
    }
    let Some(&c) = b.get(at) else { return name };
    let mut r = R {
        b: &b[at + 1..],
        i: 0,
    };
    let mut d = D::default();
    let known = if ext {
        None
    } else {
        decode_cc(cc as u8, c, &mut r, &mut d, cx)
    };
    if d.secret || cc == 0x63 || matches!((cc, c), (0x98, 0x06) | (0x9F, 0x0A)) {
        cx.secret = true;
        r.rest();
    }
    if r.left() > 0 {
        let h = hex(r.rest());
        if known.is_none() {
            d.val(h.clone());
        }
        d.put(if known.is_some() { "extra" } else { "data" }, h);
    }
    let cname = known.map_or_else(|| format!("0x{c:02X}"), str::to_string);
    finish(cx, cc, c, cname, d)
}

fn finish(cx: &mut Cx, cc: u16, c: u8, cname: String, d: D) -> String {
    let head = d
        .head
        .unwrap_or_else(|| format!("{} {cname}", cc_name(cc)).trim_end().to_string());
    cx.set("command", c);
    if !cname.is_empty() {
        cx.set("command_name", cname);
    }
    if !d.f.is_empty() {
        cx.set("fields", d.f);
    }
    if d.v.is_empty() {
        return head;
    }
    let v = d.v.join(" · ");
    cx.set("value", v.clone());
    format!("{head} · {v}")
}

/// Name of a command without its parameters ("Basic Set"), for command lists.
fn cmd_name(cc: u8, c: u8) -> String {
    let mut s = Security::default();
    let mut cx = Cx::new(0, 0, 0, false, 0.0, &mut s);
    let n = decode_cc(cc, c, &mut R { b: &[], i: 0 }, &mut D::default(), &mut cx);
    format!(
        "{} {}",
        cc_name(cc as u16),
        n.map_or_else(|| format!("0x{c:02X}"), str::to_string)
    )
}

// ---------------------------------------------------------------------------------------------
// Shared encodings (§1.1, §6)

fn level(v: u8, report: bool, binary: bool) -> String {
    match v {
        0 => "off".into(),
        1..=0x63 if binary => "on".into(),
        1..=0x63 => format!("{v} %"),
        0xFE if report => "unknown".into(),
        0xFF => "on".into(),
        _ => format!("0x{v:02X}"),
    }
}

fn dur(v: u8, report: bool) -> String {
    match v {
        0 if report => "done".into(),
        0 => "instant".into(),
        1..=0x7F => format!("{v} s"),
        0xFE if report => "unknown".into(),
        0x80..=0xFE => format!("{} min", v - 0x7F),
        _ if report => "0xFF".into(),
        _ => "default".into(),
    }
}

/// A level (or anything) followed by how long it takes.
fn with_dur(s: String, d: Option<u8>, report: bool) -> String {
    match d {
        None | Some(0) if report => s,
        None => s,
        Some(0) => format!("{s} instantly"),
        Some(0xFF) if !report => format!("{s} (default duration)"),
        Some(x) => format!("{s} in {}", dur(x, report)),
    }
}

/// A number with `prec` decimals.
fn num(raw: i64, prec: u8) -> String {
    if prec == 0 {
        return raw.to_string();
    }
    let p = 10u64.pow(prec as u32);
    let a = raw.unsigned_abs();
    format!(
        "{}{}.{:0w$}",
        if raw < 0 { "-" } else { "" },
        a / p,
        a % p,
        w = prec as usize
    )
}

/// Precision/scale/size byte and the value after it.
struct Num {
    prec: u8,
    scale: u8,
    raw: i64,
}

impl Num {
    fn read(r: &mut R) -> Option<Num> {
        let b = r.u8()?;
        let size = (b & 7) as usize;
        if !matches!(size, 1 | 2 | 4) {
            return None;
        }
        Some(Num {
            prec: b >> 5,
            scale: b >> 3 & 3,
            raw: r.signed(size)?,
        })
    }
    fn text(&self) -> String {
        num(self.raw, self.prec)
    }
    fn f64(&self) -> f64 {
        self.raw as f64 / 10f64.powi(self.prec as i32)
    }
}

/// At most 8 items, then "… (+n)".
fn list(items: &[String]) -> String {
    let mut s = items.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > 8 {
        s = format!("{s} … (+{})", items.len() - 8);
    }
    s
}

/// Bit k of byte i set → value first + 8i + k.
fn bits(mask: &[u8], first: usize) -> Vec<usize> {
    mask.iter()
        .enumerate()
        .flat_map(|(i, m)| {
            (0..8)
                .filter(move |k| m >> k & 1 == 1)
                .map(move |k| first + 8 * i + k)
        })
        .collect()
}

/// Text from the air: control characters stripped, at most 64 characters, in double quotes.
fn text(s: &str) -> String {
    format!(
        "\"{}\"",
        s.chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect::<String>()
    )
}

fn utf8(b: &[u8]) -> String {
    text(&String::from_utf8_lossy(b))
}

/// Name from a table indexed from `first`, or the number in hex.
fn named(t: &[&str], first: usize, v: usize) -> String {
    v.checked_sub(first)
        .and_then(|i| t.get(i))
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("0x{v:02X}"), |s| s.to_string())
}

fn names(t: &[&str], first: usize, vs: &[usize]) -> Vec<String> {
    vs.iter().map(|&v| named(t, first, v)).collect()
}

/// Supported (before the 0xEF mark) and controlled command classes of a NIF-style list.
fn cc_list(b: &[u8]) -> (Vec<String>, Vec<String>) {
    let (mut sup, mut ctl, mut marked, mut i) = (Vec::new(), Vec::new(), false, 0);
    while i < b.len() {
        let (id, w) = if b[i] >= 0xF1 && i + 1 < b.len() {
            (u16::from_be_bytes([b[i], b[i + 1]]), 2)
        } else {
            (b[i] as u16, 1)
        };
        i += w;
        if id == 0xEF {
            marked = true;
        } else if marked {
            ctl.push(cc_name(id));
        } else {
            sup.push(cc_name(id));
        }
    }
    (sup, ctl)
}

fn ccs(d: &mut D, b: &[u8]) {
    let (s, c) = cc_list(b);
    if !s.is_empty() {
        d.val(format!("supported: {}", list(&s)));
    }
    if !c.is_empty() {
        d.val(format!("controlled: {}", list(&c)));
    }
    d.put("supported", s);
    d.put("controlled", c);
}

fn hms(s: u64) -> String {
    let (h, m, x) = (s / 3600, s / 60 % 60, s % 60);
    let tail = if x > 0 {
        format!(" {x} s")
    } else {
        String::new()
    };
    match (h, s / 60) {
        (1.., _) => format!("{h} h {m} min{tail}"),
        (0, 1..) => format!("{m} min{tail}"),
        _ => format!("{x} s"),
    }
}

fn nodes(b: &[u8]) -> String {
    b.iter().map(u8::to_string).collect::<Vec<_>>().join(", ")
}

fn hhmm(h: u8, m: u8) -> String {
    format!("{h:02}:{m:02}")
}

// ---------------------------------------------------------------------------------------------
// Command classes

/// Decodes the parameters of command `c` of class `cc`; returns the command's name, or `None`
/// for an unknown command.
fn decode_cc(cc: u8, c: u8, r: &mut R, d: &mut D, cx: &mut Cx) -> Option<&'static str> {
    Some(match cc {
        0x01 => protocol(c, r, d)?,
        0x20 => levels(c, r, d, false)?,
        0x25 => levels(c, r, d, true)?,
        0x26 => switch_multilevel(c, r, d)?,
        0x22 => app_status(c, r, d)?,
        0x27 => switch_all(c, r, d)?,
        0x2B => scene_activation(c, r, d)?,
        0x30 => sensor_binary(c, r, d)?,
        0x31 => sensor_multilevel(c, r, d)?,
        0x32 => meter(c, r, d)?,
        0x33 => switch_color(c, r, d)?,
        0x40 => thermostat_mode(c, r, d)?,
        0x42 => thermostat_state(c, r, d)?,
        0x43 => setpoint(c, r, d)?,
        0x44 => fan_mode(c, r, d)?,
        0x45 => fan_state(c, r, d)?,
        0x50 => basic_window(c, r, d)?,
        0x55 => transport(c, r, d)?,
        0x56 if c == 1 => "CRC-16 Encap",
        0x59 => agi(c, r, d)?,
        0x5A if c == 1 => "Notification",
        0x5B => central_scene(c, r, d)?,
        0x5E => zwave_plus(c, r, d)?,
        0x60 => multi_channel(c, r, d)?,
        0x62 => door_lock(c, r, d)?,
        0x63 => user_code(c, r, d)?,
        0x66 => barrier(c, r, d)?,
        0x6A => window_covering(c, r, d)?,
        0x6C => supervision(c, r, d)?,
        0x70 => configuration(c, r, d)?,
        0x71 => notification(c, r, d)?,
        0x72 => manufacturer(c, r, d)?,
        0x73 => powerlevel(c, r, d)?,
        0x75 => protection(c, r, d)?,
        0x77 => naming(c, r, d)?,
        0x7A => firmware(c, r, d)?,
        0x80 => battery(c, r, d)?,
        0x81 => clock(c, r, d)?,
        0x82 if c == 1 => "Hail",
        0x84 => wake_up(c, r, d)?,
        0x85 => association(c, r, d, false)?,
        0x8E => association(c, r, d, true)?,
        0x86 => version(c, r, d)?,
        0x87 => indicator(c, r, d)?,
        0x8A => time(c, r, d)?,
        0x8B => time_parameters(c, r, d)?,
        0x8F if c == 1 => "Encapsulated",
        0x98 => s0(c, r, d, cx)?,
        0x9F => s2(c, r, d, cx)?,
        _ => return None,
    })
}

fn protocol(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let mask = |r: &mut R, d: &mut D| {
        opt(|| {
            let len = (r.u8()? & 0x1F) as usize;
            let m = r.take(len.min(r.left()))?;
            let n: Vec<String> = bits(m, 1).iter().map(usize::to_string).collect();
            d.put("nodes", bits(m, 1));
            d.val(format!("nodes {}", list(&n)));
            Some(())
        })
    };
    let rest_hex = |r: &mut R, d: &mut D| {
        if r.left() > 0 {
            d.put("data", hex(r.rest()));
        }
    };
    Some(match c {
        0x01 => {
            nif(r, d);
            d.head = Some("Node Info".into());
            "Node Information Frame"
        }
        0x02 => "Request Node Info",
        0x03 => {
            opt(|| {
                let node = r.u8()?;
                let home = r.be(4)?;
                d.put("node", node);
                d.put("home_id", format!("{home:08X}"));
                d.val(format!("assign node {node} home {home:08X}"));
                Some(())
            });
            "Assign IDs"
        }
        0x04 => {
            mask(r, d);
            rest_hex(r, d);
            "Find Nodes In Range"
        }
        0x05 => "Get Nodes In Range",
        0x06 => {
            mask(r, d);
            if let Some(s) = d.v.last_mut() {
                *s = format!("in range: {}", s.trim_start_matches("nodes "));
            }
            rest_hex(r, d);
            "Range Info"
        }
        0x07 => {
            opt(|| {
                d.put("seq", r.u8()?);
                Some(())
            });
            "Command Complete"
        }
        0x0D | 0x0E | 0x11 | 0x16 => {
            opt(|| {
                let n = r.u8()?;
                d.put("node", n);
                d.val(format!("node {n}"));
                Some(())
            });
            if c == 0x0E {
                mask(r, d);
            }
            rest_hex(r, d);
            match c {
                0x0D => "New Node Registered",
                0x0E => "New Range Registered",
                0x11 => "SUC Node ID",
                _ => "Lost",
            }
        }
        0x08..=0x29 => {
            rest_hex(r, d);
            match c {
                0x08 => "Transfer Presentation",
                0x09 => "Transfer Node Info",
                0x0A => "Transfer Range Info",
                0x0B => "Transfer End",
                0x0C => "Assign Return Route",
                0x0F => "Transfer New Primary Complete",
                0x10 => "Automatic Controller Update Start",
                0x12 => "Set SUC",
                0x13 => "Set SUC Ack",
                0x14 => "Assign SUC Return Route",
                0x15 => "Static Route Request",
                0x17 => "Accept Lost",
                0x18 => "NOP Power",
                0x19 => "Reserve Node IDs",
                0x1A => "Reserved IDs",
                0x20 => "Nodes Exist",
                0x21 => "Nodes Exist Reply",
                0x23 => "Set NWI Mode",
                0x24 => "Exclude Request",
                0x25 => "Assign Return Route Priority",
                0x26 => "Assign SUC Return Route Priority",
                0x27 => "Included Node Info",
                0x28 => "Smart Start Prime",
                0x29 => "Smart Start Include",
                _ => return None,
            }
        }
        _ => return None,
    })
}

const GENERIC: [(u8, &str); 26] = [
    (0x01, "remote controller"),
    (0x02, "static controller"),
    (0x03, "AV control point"),
    (0x04, "display"),
    (0x05, "network extender"),
    (0x06, "appliance"),
    (0x07, "sensor notification"),
    (0x08, "thermostat"),
    (0x09, "window covering"),
    (0x0F, "repeater end node"),
    (0x10, "switch binary"),
    (0x11, "switch multilevel"),
    (0x12, "switch remote"),
    (0x13, "switch toggle"),
    (0x15, "Z/IP node"),
    (0x16, "ventilation"),
    (0x17, "security panel"),
    (0x18, "wall controller"),
    (0x20, "sensor binary"),
    (0x21, "sensor multilevel"),
    (0x30, "meter pulse"),
    (0x31, "meter"),
    (0x40, "entry control"),
    (0x50, "semi-interoperable"),
    (0xA1, "sensor alarm"),
    (0xFF, "non-interoperable"),
];

fn generic(g: u8) -> String {
    GENERIC
        .iter()
        .find(|x| x.0 == g)
        .map_or_else(|| format!("generic 0x{g:02X}"), |x| x.1.to_string())
}

fn specific(g: u8, s: u8) -> Option<&'static str> {
    Some(match (g, s) {
        (0x10, 1) | (0x11, 1) => "power switch",
        (0x11, 6) => "motor control class A",
        (0x11, 7) => "motor control class B",
        (0x11, 8) => "motor control class C",
        (0x07, 1) => "notification sensor",
        (0x20, 1) | (0x21, 1) => "routing sensor",
        (0x31, 1) => "simple meter",
        (0x08, 6) => "thermostat general v2",
        (0x40, 3) => "secure keypad door lock",
        (0x02, 7) => "gateway",
        (0x18, 1) => "basic wall controller",
        (0x0F, 1) => "repeater",
        _ => return None,
    })
}

/// Device class: generic name, with the specific one when known.
fn device_class(d: &mut D, g: u8, s: u8) -> String {
    d.put("generic_class", generic(g));
    d.put("specific_class", format!("0x{g:02X}/0x{s:02X}"));
    match specific(g, s) {
        Some(n) => format!("{} ({n})", generic(g)),
        None => generic(g),
    }
}

/// Node Information Frame (§3.2).
fn nif(r: &mut R, d: &mut D) {
    opt(|| {
        let (cap, sec) = (r.u8()?, r.u8()?);
        let speed = r.u8()?;
        let (basic, g) = (r.u8()?, r.u8()?);
        let s = r.u8().unwrap_or(0);
        let basic_name = named(
            &[
                "controller", "static controller", "end node", "routing end node",
            ],
            1,
            basic as usize,
        );
        d.put("basic_class", basic_name.clone());
        let class = device_class(d, g, s);
        d.val(format!("{basic_name}, {class}"));
        let flirs = match (sec & 0x40 != 0, sec & 0x20 != 0) {
            (_, true) => Some("250 ms"),
            (true, _) => Some("1000 ms"),
            _ => None,
        };
        let mut f = Vec::new();
        for (on, name) in [
            (cap & 0x80 != 0, "listening"),
            (cap & 0x40 != 0, "routing"),
            (flirs.is_some(), "FLiRS"),
            (sec & 0x10 != 0, "beam"),
            (sec & 0x02 != 0, "controller"),
            (sec & 0x01 != 0, "security"),
        ] {
            if on {
                f.push(if name == "FLiRS" {
                    format!("FLiRS {}", flirs.unwrap_or(""))
                } else {
                    name.to_string()
                });
            }
        }
        let speeds: Vec<&str> = [
            (cap & 0x08 != 0, "9.6k"),
            (cap & 0x10 != 0, "40k"),
            (speed & 1 != 0, "100k"),
        ]
        .into_iter()
        .filter(|x| x.0)
        .map(|x| x.1)
        .collect();
        d.put("listening", cap & 0x80 != 0);
        d.put("routing", cap & 0x40 != 0);
        d.put("flirs", flirs);
        d.put("beam", sec & 0x10 != 0);
        d.put("controller", sec & 0x02 != 0);
        d.put("security", sec & 0x01 != 0);
        d.put("speeds", speeds.clone());
        d.put("protocol_version", cap & 7);
        d.val(f.join(", "));
        d.val(speeds.join("/"));
        d.val(format!("protocol version {}", cap & 7));
        ccs(d, r.rest());
        Some(())
    });
}

/// Basic (binary = false) and Switch Binary (binary = true).
fn levels(c: u8, r: &mut R, d: &mut D, binary: bool) -> Option<&'static str> {
    Some(match c {
        1 => {
            level_set(r, d, binary);
            "Set"
        }
        2 => "Get",
        3 => {
            level_report(r, d, binary);
            "Report"
        }
        _ => return None,
    })
}

fn level_set(r: &mut R, d: &mut D, binary: bool) {
    opt(|| {
        let v = r.u8()?;
        d.put("value", v);
        let du = r.u8();
        if let Some(x) = du {
            d.put("duration", dur(x, false));
        }
        d.val(with_dur(level(v, false, binary), du, false));
        Some(())
    });
}

fn level_report(r: &mut R, d: &mut D, binary: bool) {
    opt(|| {
        let cur = r.u8()?;
        d.put("current", cur);
        let mut s = level(cur, true, binary);
        if let Some(t) = r.u8() {
            d.put("target", t);
            s = format!("{s} › {}", level(t, true, binary));
            if let Some(x) = r.u8() {
                d.put("duration", dur(x, true));
                s = with_dur(s, Some(x), true);
            }
        }
        d.val(s);
        Some(())
    });
}

const SWITCH_TYPES: [&str; 7] = [
    "off/on", "down/up", "close/open", "counter-clockwise/clockwise", "left/right", "reverse/forward", "pull/push",
];

fn switch_multilevel(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1..=3 => levels(c, r, d, false)?,
        4 => {
            opt(|| {
                let f = r.u8()?;
                let dir = match f >> 6 {
                    0 => "up",
                    1 => "down",
                    3 => "none",
                    _ => "reserved",
                };
                d.put("direction", dir);
                d.put("ignore_start_level", f & 0x20 != 0);
                d.val(dir);
                let start = r.u8()?;
                d.put("start_level", start);
                if f & 0x20 == 0 {
                    d.val(format!("from {}", level(start, false, false)));
                }
                d.put("duration", dur(r.u8()?, false));
                d.put(
                    "inc_dec",
                    ["increment", "decrement", "reserved", "none"][(f >> 3 & 3) as usize],
                );
                d.put("step", r.u8()?);
                Some(())
            });
            "Start Level Change"
        }
        5 => "Stop Level Change",
        6 => "Supported Get",
        7 => {
            opt(|| {
                let p = named(&SWITCH_TYPES, 1, (r.u8()? & 0x1F) as usize);
                d.put("primary", p.clone());
                d.val(p);
                d.put(
                    "secondary",
                    named(&SWITCH_TYPES, 1, (r.u8()? & 0x1F) as usize),
                );
                Some(())
            });
            "Supported Report"
        }
        _ => return None,
    })
}

const COLORS: [&str; 9] = [
    "warm white", "cold white", "red", "green", "blue", "amber", "cyan", "purple", "indexed colour",
];

fn switch_color(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => "Supported Get",
        2 => {
            opt(|| {
                let n = names(&COLORS, 0, &bits(r.take(2)?, 0));
                d.val(list(&n));
                d.put("components", n);
                Some(())
            });
            "Supported Report"
        }
        3 | 7 => {
            opt(|| {
                let n = named(&COLORS, 0, r.u8()? as usize);
                d.val(n.clone());
                d.put("component", n);
                Some(())
            });
            if c == 3 { "Get" } else { "Stop Level Change" }
        }
        4 => {
            opt(|| {
                let n = named(&COLORS, 0, r.u8()? as usize);
                let v = r.u8()?;
                d.put("component", n.clone());
                d.put("value", v);
                let mut s = format!("{n} {v}");
                if let Some(t) = r.u8() {
                    d.put("target", t);
                    s = format!("{s} › {t}");
                    let du = r.u8();
                    if let Some(x) = du {
                        d.put("duration", dur(x, true));
                    }
                    s = with_dur(s, du, true);
                }
                d.val(s);
                Some(())
            });
            "Report"
        }
        5 => {
            opt(|| {
                let n = r.u8()? & 0x1F;
                let (mut parts, mut set) = (Vec::new(), Map::new());
                let mut rgb = [None; 3];
                for _ in 0..n {
                    let (id, v) = (r.u8()?, r.u8()?);
                    let name = named(&COLORS, 0, id as usize);
                    if (2..=4).contains(&id) {
                        rgb[id as usize - 2] = Some(v);
                    }
                    parts.push(format!("{name} {v}"));
                    set.insert(name, json!(v));
                }
                d.put("components", set);
                d.val(parts.join(", "));
                if let [Some(r_), Some(g), Some(b)] = rgb
                    && n == 3
                {
                    d.val(format!("#{r_:02X}{g:02X}{b:02X}"));
                }
                if let Some(x) = r.u8() {
                    d.put("duration", dur(x, false));
                }
                Some(())
            });
            "Set"
        }
        6 => {
            opt(|| {
                let f = r.u8()?;
                let dir = if f & 0x40 != 0 { "down" } else { "up" };
                d.put("direction", dir);
                let n = named(&COLORS, 0, r.u8()? as usize);
                d.val(format!("{n} {dir}"));
                d.put("component", n);
                d.put("start_level", r.u8()?);
                d.put("duration", dur(r.u8()?, false));
                Some(())
            });
            "Start Level Change"
        }
        _ => return None,
    })
}

const BINARY_SENSORS: [&str; 13] = [
    "general purpose", "smoke", "CO", "CO2", "heat", "water", "freeze", "tamper", "aux", "door/window", "tilt",
    "motion", "glass break",
];

fn sensor_binary(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let ty = |t: u8| {
        if t == 0xFF {
            "first supported".to_string()
        } else {
            named(&BINARY_SENSORS, 1, t as usize)
        }
    };
    Some(match c {
        1 => "Supported Get Sensor",
        2 => {
            opt(|| {
                let t = ty(r.u8()?);
                d.val(t.clone());
                d.put("sensor_type", t);
                Some(())
            });
            "Get"
        }
        3 => {
            opt(|| {
                let v = r.u8()?;
                let t = r.u8();
                let on = v != 0;
                d.put("detected", on);
                let state = match (t, on) {
                    (Some(0x0A), true) => "open",
                    (Some(0x0A), false) => "closed",
                    (_, true) => "detected",
                    _ => "idle",
                };
                d.put("state", state);
                if let Some(t) = t {
                    d.put("sensor_type", ty(t));
                }
                d.val(t.map_or_else(|| state.to_string(), |t| format!("{} {state}", ty(t))));
                Some(())
            });
            "Report"
        }
        4 => {
            let n = names(&BINARY_SENSORS, 1, &bits(r.rest(), 0));
            d.val(list(&n));
            d.put("types", n);
            "Supported Sensor Report"
        }
        _ => return None,
    })
}

/// Sensor Multilevel types from 0x01, with their scales' units.
const SENSORS: &[(&str, &[&str])] = &[
    ("air temperature", &["°C", "°F"]),
    ("general purpose", &["%", ""]),
    ("illuminance", &["%", "lux"]),
    ("power", &["W", "Btu/h"]),
    ("humidity", &["%", "g/m³"]),
    ("velocity", &["m/s", "mph"]),
    ("direction", &["°"]),
    ("atmospheric pressure", &["kPa", "inHg"]),
    ("barometric pressure", &["kPa", "inHg"]),
    ("solar radiation", &["W/m²"]),
    ("dew point", &["°C", "°F"]),
    ("rain rate", &["mm/h", "in/h"]),
    ("tide level", &["m", "ft"]),
    ("weight", &["kg", "lb"]),
    ("voltage", &["V", "mV"]),
    ("current", &["A", "mA"]),
    ("CO2 level", &["ppm"]),
    ("air flow", &["m³/h", "cfm"]),
    ("tank capacity", &["l", "m³", "US gal"]),
    ("distance", &["m", "cm", "ft"]),
    (
        "angle position",
        &["%", "° rel. north pole", "° rel. south pole"],
    ),
    ("rotation", &["rpm", "Hz"]),
    ("water temperature", &["°C", "°F"]),
    ("soil temperature", &["°C", "°F"]),
    ("seismic intensity", &["Mercalli", "EMS", "Liedu", "Shindo"]),
    ("seismic magnitude", &["ML", "MW", "MS", "MB"]),
    ("ultraviolet", &["UV index"]),
    ("electrical resistivity", &["Ω·m"]),
    ("electrical conductivity", &["S/m"]),
    ("loudness", &["dB", "dBA"]),
    ("moisture", &["%", "m³/m³", "kΩ", "aw"]),
    ("frequency", &["Hz", "kHz"]),
    ("time", &["s"]),
    ("target temperature", &["°C", "°F"]),
    ("particulate matter 2.5", &["mol/m³", "µg/m³"]),
    ("formaldehyde (CH2O)", &["mol/m³"]),
    ("radon concentration", &["Bq/m³", "pCi/l"]),
    ("methane (CH4) density", &["mol/m³"]),
    ("volatile organic compounds", &["mol/m³", "ppm"]),
    ("carbon monoxide (CO)", &["mol/m³", "ppm"]),
    ("soil humidity", &["%"]),
    ("soil reactivity", &["pH"]),
    ("soil salinity", &["mol/m³"]),
    ("heart rate", &["bpm"]),
    ("blood pressure", &["mmHg systolic", "mmHg diastolic"]),
    ("muscle mass", &["kg"]),
    ("fat mass", &["kg"]),
    ("bone mass", &["kg"]),
    ("total body water", &["kg"]),
    ("basal metabolic rate", &["J"]),
    ("body mass index", &["BMI"]),
    ("acceleration X", &["m/s²"]),
    ("acceleration Y", &["m/s²"]),
    ("acceleration Z", &["m/s²"]),
    ("smoke density", &["%"]),
    ("water flow", &["l/h"]),
    ("water pressure", &["kPa"]),
    ("RF signal strength", &["%", "dBm"]),
    ("particulate matter 10", &["mol/m³", "µg/m³"]),
    ("respiratory rate", &["breaths/min"]),
    ("relative modulation level", &["%"]),
    ("boiler water temperature", &["°C", "°F"]),
    ("domestic hot water temperature", &["°C", "°F"]),
    ("outside temperature", &["°C", "°F"]),
    ("exhaust temperature", &["°C", "°F"]),
    ("water chlorine level", &["mg/l"]),
    ("water acidity", &["pH"]),
    ("water oxidation reduction potential", &["mV"]),
    ("heart rate LF/HF ratio", &[""]),
    ("motion direction", &["°"]),
    ("applied force", &["N"]),
    ("return air temperature", &["°C", "°F"]),
    ("supply air temperature", &["°C", "°F"]),
    ("condenser coil temperature", &["°C", "°F"]),
    ("evaporator coil temperature", &["°C", "°F"]),
    ("liquid line temperature", &["°C", "°F"]),
    ("discharge line temperature", &["°C", "°F"]),
    ("suction pressure", &["kPa", "psi"]),
    ("discharge pressure", &["kPa", "psi"]),
    ("defrost temperature", &["°C", "°F"]),
    ("ozone", &["µg/m³"]),
    ("sulfur dioxide", &["µg/m³"]),
    ("nitrogen dioxide", &["µg/m³"]),
    ("ammonia", &["µg/m³"]),
    ("lead", &["µg/m³"]),
    ("particulate matter 1", &["µg/m³"]),
    ("person counter (entering)", &["count"]),
    ("person counter (exiting)", &["count"]),
];

fn sensor(t: u8) -> Option<&'static (&'static str, &'static [&'static str])> {
    SENSORS.get((t as usize).wrapping_sub(1))
}

/// "air temperature 21.5 °C"; unknown type or scale: "type 0xNN scale s 21.5".
fn sensor_value(d: &mut D, t: u8, n: &Num) -> String {
    let unit = sensor(t).and_then(|s| s.1.get(n.scale as usize));
    d.put(
        "sensor_type",
        sensor(t).map_or_else(|| format!("0x{t:02X}"), |s| s.0.to_string()),
    );
    d.put("scale", n.scale);
    d.put("unit", unit.copied().unwrap_or(""));
    d.put("value", n.f64());
    d.put("precision", n.prec);
    match (sensor(t), unit) {
        (Some(s), Some(u)) => format!("{} {} {u}", s.0, n.text()).trim_end().to_string(),
        _ => format!("type 0x{t:02X} scale {} {}", n.scale, n.text()),
    }
}

fn sensor_multilevel(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let tname = |t: u8| sensor(t).map_or_else(|| format!("type 0x{t:02X}"), |s| s.0.to_string());
    Some(match c {
        1 => "Supported Sensor Get",
        2 => {
            let n: Vec<String> = bits(r.rest(), 1)
                .into_iter()
                .map(|t| tname(t as u8))
                .collect();
            d.val(list(&n));
            d.put("types", n);
            "Supported Sensor Report"
        }
        3 | 4 => {
            opt(|| {
                let t = r.u8()?;
                d.put("sensor_type", tname(t));
                d.val(tname(t));
                d.put("scale", r.u8()? >> 3 & 3);
                Some(())
            });
            if c == 3 { "Supported Scale Get" } else { "Get" }
        }
        5 => {
            opt(|| {
                let t = r.u8()?;
                let n = Num::read(r)?;
                let s = sensor_value(d, t, &n);
                d.val(s);
                Some(())
            });
            "Report"
        }
        6 => {
            opt(|| {
                let t = r.u8()?;
                let m = r.u8()? & 0x0F;
                let units: Vec<String> = bits(&[m], 0)
                    .into_iter()
                    .map(|k| {
                        sensor(t)
                            .and_then(|s| s.1.get(k))
                            .map_or_else(|| format!("scale {k}"), |u| u.to_string())
                    })
                    .collect();
                d.put("sensor_type", tname(t));
                d.val(format!("{}: {}", tname(t), units.join(", ")));
                d.put("units", units);
                Some(())
            });
            "Supported Scale Report"
        }
        _ => return None,
    })
}

const METERS: [&str; 5] = ["electric", "gas", "water", "heating", "cooling"];

fn meter_unit(t: u8, scale: u8, scale2: Option<u8>) -> Option<&'static str> {
    let u: &[&str] = match t {
        1 => &["kWh", "kVAh", "W", "pulses", "V", "A", "power factor"],
        2 => &["m³", "ft³", "", "pulses"],
        3 => &["m³", "ft³", "US gal", "pulses"],
        4 | 5 => &["kWh"],
        _ => &[],
    };
    match (t, scale, scale2) {
        (1, 7, Some(0)) => Some("kVar"),
        (1, 7, Some(1)) => Some("kVarh"),
        _ => u.get(scale as usize).copied().filter(|s| !s.is_empty()),
    }
}

fn meter(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let rate = |x: u8| ["", "import", "export", "import+export"][x as usize & 3];
    Some(match c {
        1 => {
            opt(|| {
                let b = r.u8()?;
                d.put("scale", b >> 3 & 7);
                d.put("rate_type", rate(b >> 6));
                Some(())
            });
            "Get"
        }
        2 => {
            opt(|| {
                let b = r.u8()?;
                let t = b & 0x1F;
                let pss = *r.b.get(r.i)?;
                let size = (pss & 7) as usize;
                let n = Num::read(r)?;
                let scale = (b >> 5 & 4) | n.scale;
                let tname = named(&METERS, 1, t as usize);
                d.put("meter_type", tname.clone());
                d.put("rate_type", rate(b >> 5 & 3));
                d.put("scale", scale);
                d.put("value", n.f64());
                d.put("precision", n.prec);
                let mut prev = None;
                if let Some(dt) = r.u16() {
                    d.put("delta_time_s", dt);
                    if dt != 0 {
                        let p = r.signed(size)?;
                        d.put("previous_value", p as f64 / 10f64.powi(n.prec as i32));
                        prev = Some(format!("was {}, {dt} s ago", num(p, n.prec)));
                    }
                }
                let scale2 = if scale == 7 { r.u8() } else { None };
                let unit = meter_unit(t, scale, scale2);
                d.put("unit", unit.unwrap_or(""));
                let rt = rate(b >> 5 & 3);
                let mut s = format!(
                    "{tname} {} {}",
                    n.text(),
                    unit.map_or_else(|| format!("(scale {scale})"), str::to_string)
                );
                if !rt.is_empty() {
                    s = format!("{s} ({rt})");
                }
                d.val(s);
                d.val(prev.unwrap_or_default());
                Some(())
            });
            "Report"
        }
        3 => "Supported Get",
        4 => {
            opt(|| {
                let a = r.u8()?;
                let t = a & 0x1F;
                let b = r.u8()?;
                let mut m = vec![b & 0x7F];
                if b & 0x80 != 0 {
                    let n = r.u8()? as usize;
                    m.extend(r.take(n.min(r.left()))?);
                }
                let units: Vec<String> = bits(&m, 0)
                    .into_iter()
                    .map(|k| {
                        meter_unit(t, k as u8, None)
                            .map_or_else(|| format!("scale {k}"), str::to_string)
                    })
                    .collect();
                d.put("meter_type", named(&METERS, 1, t as usize));
                d.put("resettable", a & 0x80 != 0);
                d.put("rate_type", rate(a >> 5));
                d.val(format!(
                    "{}: {}",
                    named(&METERS, 1, t as usize),
                    units.join(", ")
                ));
                d.put("units", units);
                Some(())
            });
            "Supported Report"
        }
        5 => "Reset",
        _ => return None,
    })
}

const NOTIFICATIONS: [&str; 22] = [
    "smoke", "CO", "CO2", "heat", "water", "access control", "home security", "power management", "system",
    "emergency", "clock", "appliance", "home health", "siren", "water valve", "weather", "irrigation", "gas",
    "pest control", "light sensor", "water quality monitoring", "home monitoring",
];

fn notification_type(t: u8) -> String {
    if t == 0xFF {
        "first pending".into()
    } else {
        named(&NOTIFICATIONS, 1, t as usize)
    }
}

fn event_name(t: u8, e: u8) -> String {
    let list: &[&str] = match t {
        1 => &[
            "smoke detected (location)", "smoke detected", "smoke alarm test", "replacement required",
            "replacement required (end of life)", "alarm silenced", "maintenance required (periodic inspection)",
            "maintenance required (dust in device)",
        ],
        2 | 3 => &[
            "detected (location)", "detected", "test", "replacement required", "replacement required (end of life)",
            "alarm silenced", "maintenance required (periodic inspection)",
        ],
        4 => &[
            "overheat (location)", "overheat", "rapid temperature rise (location)", "rapid temperature rise",
            "underheat (location)", "underheat", "heat alarm test", "replacement required (end of life)",
            "alarm silenced", "maintenance required (dust)", "maintenance required (periodic inspection)",
            "rapid temperature fall (location)", "rapid temperature fall",
        ],
        5 => &[
            "water leak (location)", "water leak", "water level dropped (location)", "water level dropped",
            "replace water filter", "water flow alarm", "water pressure alarm", "water temperature alarm",
            "water level alarm", "sump pump active", "sump pump failure",
        ],
        6 if e >= 0x40 => {
            return named(
                &[
                    "barrier initialising", "barrier force exceeded", "barrier motor time limit exceeded",
                    "barrier mechanical limits exceeded", "barrier operation refused (UL)",
                    "barrier unattended operation disabled (UL)", "barrier malfunction", "barrier vacation mode",
                    "barrier safety beam obstacle", "barrier sensor not detected", "barrier sensor low battery",
                    "barrier wall station short circuit", "barrier non-Z-Wave remote",
                ],
                0x40,
                e as usize,
            )
            .replace("0x", "event 0x");
        }
        6 if e == 0x20 => return "messaging user code entered".into(),
        6 => &[
            "manual lock", "manual unlock", "RF lock", "RF unlock", "keypad lock", "keypad unlock",
            "manual not fully locked", "RF not fully locked", "auto lock locked", "auto lock not fully locked",
            "lock jammed", "all user codes deleted", "single user code deleted", "new user code added",
            "new user code not added (duplicate)", "keypad temporarily disabled", "keypad busy",
            "new program code entered", "user code entry exceeds limit", "RF unlock with invalid user code",
            "RF lock with invalid user code", "window/door open", "window/door closed", "window/door handle open",
            "window/door handle closed",
        ],
        7 => &[
            "intrusion (location)", "intrusion", "tampering (cover removed)", "tampering (invalid code)",
            "glass breakage (location)", "glass breakage", "motion detection (location)", "motion detection",
            "tampering (product moved)", "impact detected", "magnetic field interference", "RF jamming detected",
        ],
        8 => &[
            "power applied", "AC mains disconnected", "AC mains reconnected", "surge detected", "voltage drop/drift",
            "over-current", "over-voltage", "over-load", "load error", "replace battery soon", "replace battery now",
            "battery charging", "battery fully charged", "charge battery soon", "charge battery now",
            "backup battery low", "battery fluid low", "backup battery disconnected",
        ],
        9 => &[
            "hardware failure", "software failure", "hardware failure (manufacturer code in parameter)",
            "software failure (manufacturer code in parameter)", "heartbeat", "tampering (cover removed)",
            "emergency shutoff",
        ],
        0x0A => &[
            "contact police", "contact fire service", "contact medical service",
        ],
        0x0B => &["wake up alert", "timer ended", "time remaining"],
        0x0E => &["siren active"],
        0x0F => &["valve operation", "master valve operation"],
        0x10 => &["rain alarm", "moisture alarm", "freeze alarm"],
        0x12 => &[
            "combustible gas (location)", "combustible gas", "toxic gas (location)", "toxic gas", "gas alarm test",
            "replacement required",
        ],
        _ => &[],
    };
    match e {
        0 => "idle".into(),
        0xFE => "unknown event".into(),
        _ => match list.get(e as usize - 1) {
            Some(n) if matches!(t, 2 | 3) => format!("{} {n}", ["CO", "CO2"][t as usize - 2]),
            Some(n) => n.to_string(),
            None => format!("event 0x{e:02X}"),
        },
    }
}

fn notification(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let t = notification_type(r.u8()?);
                d.val(t.clone());
                d.put("notification_type", t);
                Some(())
            });
            "Event Supported Get"
        }
        2 => {
            opt(|| {
                let t = r.u8()?;
                let len = (r.u8()? & 0x1F) as usize;
                let ev: Vec<String> = bits(r.take(len.min(r.left()))?, 0)
                    .into_iter()
                    .filter(|&e| e > 0)
                    .map(|e| event_name(t, e as u8))
                    .collect();
                d.put("notification_type", notification_type(t));
                d.val(format!("{}: {}", notification_type(t), list(&ev)));
                d.put("events", ev);
                Some(())
            });
            "Event Supported Report"
        }
        4 => {
            opt(|| {
                d.put("v1_type", r.u8()?);
                let t = r.u8()?;
                d.put("notification_type", notification_type(t));
                d.val(notification_type(t));
                d.put("event", event_name(t, r.u8()?));
                Some(())
            });
            "Get"
        }
        5 => {
            notification_report(r, d);
            "Report"
        }
        6 => {
            opt(|| {
                let t = notification_type(r.u8()?);
                let on = r.u8()? != 0;
                d.put("notification_type", t.clone());
                d.put("status", if on { "on" } else { "off" });
                d.val(format!("{t} {}", if on { "on" } else { "off" }));
                Some(())
            });
            "Set"
        }
        7 => "Supported Get",
        8 => {
            opt(|| {
                let b = r.u8()?;
                let t: Vec<String> = bits(r.take(((b & 0x1F) as usize).min(r.left()))?, 0)
                    .into_iter()
                    .filter(|&t| t > 0)
                    .map(|t| notification_type(t as u8))
                    .collect();
                d.put("v1_alarm", b & 0x80 != 0);
                d.val(list(&t));
                d.put("types", t);
                Some(())
            });
            "Supported Report"
        }
        _ => return None,
    })
}

fn notification_report(r: &mut R, d: &mut D) {
    opt(|| {
        let (v1t, v1l) = (r.u8()?, r.u8()?);
        d.put("v1_type", v1t);
        d.put("v1_level", v1l);
        if r.left() < 4 {
            d.head = Some("Alarm Report".into());
            d.val(format!("type {v1t} level {v1l}"));
            return None;
        }
        r.u8()?;
        let status = r.u8()?;
        let t = r.u8()?;
        let e = r.u8()?;
        d.put(
            "status",
            match status {
                0 => "off".to_string(),
                0xFF => "on".into(),
                0xFE => "no pending notifications".into(),
                x => format!("0x{x:02X}"),
            },
        );
        d.put("notification_type", notification_type(t));
        let mut what = event_name(t, e);
        d.put("event", what.clone());
        let mut extra = None;
        if let Some(pb) = r.u8() {
            let p = r.take(((pb & 0x1F) as usize).min(r.left()))?;
            if pb & 0x80 != 0 {
                d.put("sequence", r.u8());
            }
            extra = match (t, e, p) {
                // An embedded User Code command: only the user, never the code.
                (_, _, [0x63, rest @ ..]) => {
                    d.secret = true;
                    (rest.first() == Some(&3)).then(|| format!("user {}", rest.get(1).copied().unwrap_or(0)))
                }
                (_, 0, [idle]) => {
                    what = format!("{} idle", event_name(t, *idle));
                    None
                }
                (6, 5 | 6, [user]) => Some(format!("user {user}")),
                (5, 6 | 7, [x]) => Some(named(
                    &[
                        "no data", "below low threshold", "above high threshold", "max",
                    ],
                    1,
                    *x as usize,
                )),
                (_, _, p)
                    if event_name(t, e).ends_with("(location)")
                        && !p.is_empty()
                        && p.iter().all(|c| (0x20..0x7F).contains(c)) =>
                {
                    Some(utf8(p))
                }
                (_, _, []) => None,
                (_, _, p) => {
                    d.put("params", hex(p));
                    None
                }
            };
            if let Some(x) = &extra {
                d.put("params", x.clone());
            }
        }
        d.val(match status {
            0xFE => "no pending notifications".to_string(),
            _ => format!(
                "{}: {what}{}",
                notification_type(t),
                if status == 0 { " (off)" } else { "" }
            ),
        });
        d.val(extra.unwrap_or_default());
        Some(())
    });
}

fn battery(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        2 => "Get",
        3 => {
            opt(|| {
                let l = r.u8()?;
                d.put("level", l);
                d.val(if l == 0xFF {
                    "low".to_string()
                } else {
                    format!("{l} %")
                });
                let f1 = r.u8()?;
                let charging =
                    ["discharging", "charging", "maintaining", "0x3"][(f1 >> 6) as usize];
                d.put("charging", charging);
                d.put("rechargeable", f1 & 0x20 != 0);
                d.put("backup", f1 & 0x10 != 0);
                d.put("overheating", f1 & 0x08 != 0);
                d.put("low_fluid", f1 & 0x04 != 0);
                let replace = ["", "replace soon", "replace now", ""][(f1 & 3) as usize];
                d.put("replace", if replace.is_empty() { "ok" } else { replace });
                for (on, s) in [
                    (f1 >> 6 == 1 || f1 >> 6 == 2, charging),
                    (f1 & 8 != 0, "overheating"),
                    (f1 & 4 != 0, "low fluid"),
                ] {
                    if on {
                        d.val(s);
                    }
                }
                d.val(replace);
                let f2 = r.u8()?;
                d.put("low_temperature", f2 & 2 != 0);
                d.put("disconnected", f2 & 1 != 0);
                if f2 & 1 != 0 {
                    d.val("disconnected");
                }
                if f2 & 2 != 0 {
                    d.val("low temperature");
                }
                Some(())
            });
            "Report"
        }
        4 => "Health Get",
        5 => {
            opt(|| {
                let cap = r.u8()?;
                d.put(
                    "max_capacity",
                    if cap == 0xFF {
                        json!("unknown")
                    } else {
                        json!(cap)
                    },
                );
                if cap != 0xFF {
                    d.val(format!("capacity {cap} %"));
                }
                let b = *r.b.get(r.i)?;
                if b & 7 == 0 {
                    r.u8();
                    return Some(());
                }
                let n = Num::read(r)?;
                d.put("temperature_c", n.f64());
                d.val(format!("{} °C", n.text()));
                Some(())
            });
            "Health Report"
        }
        _ => return None,
    })
}

fn wake_up(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        4 | 6 => {
            opt(|| {
                let s = r.be(3)?;
                d.put("interval_s", s);
                let node = r.u8()?;
                d.put("node", node);
                d.val(format!("every {} › node {node}", hms(s)));
                Some(())
            });
            if c == 4 {
                "Interval Set"
            } else {
                "Interval Report"
            }
        }
        5 => "Interval Get",
        7 => "Notification",
        8 => "No More Information",
        9 => "Interval Capabilities Get",
        0x0A => {
            opt(|| {
                let v: Vec<u64> = (0..4).map(|_| r.be(3)).collect::<Option<_>>()?;
                for (k, x) in ["min_s", "max_s", "default_s", "step_s"].iter().zip(&v) {
                    d.put(k, *x);
                }
                d.val(format!(
                    "{} to {}, default {}",
                    hms(v[0]),
                    hms(v[1]),
                    hms(v[2])
                ));
                d.put("on_demand", r.u8()? & 1 != 0);
                Some(())
            });
            "Interval Capabilities Report"
        }
        _ => return None,
    })
}

const MODES: [&str; 16] = [
    "off", "heat", "cool", "auto", "auxiliary heat", "resume", "fan only", "furnace", "dry air", "moist air",
    "auto changeover", "energy save heat", "energy save cool", "away", "", "full power",
];

fn mode_name(m: u8) -> String {
    if m == 0x1F {
        "manufacturer specific".into()
    } else {
        named(&MODES, 0, m as usize)
    }
}

fn thermostat_mode(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let b = r.u8()?;
                let m = mode_name(b & 0x1F);
                d.put("mode", m.clone());
                d.val(m);
                let n = (b >> 5) as usize;
                if n > 0 {
                    d.put("manufacturer_data", hex(r.take(n.min(r.left()))?));
                }
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => "Get",
        4 => "Supported Get",
        5 => {
            let m: Vec<String> = bits(r.rest(), 0)
                .into_iter()
                .map(|m| mode_name(m as u8))
                .collect();
            d.val(list(&m));
            d.put("modes", m);
            "Supported Report"
        }
        _ => return None,
    })
}

const SETPOINTS: [&str; 15] = [
    "heating", "cooling", "", "", "", "", "furnace", "dry air", "moist air", "auto changeover", "energy save heating",
    "energy save cooling", "away heating", "away cooling", "full power",
];

fn temp(n: &Num) -> String {
    format!(
        "{} {}",
        n.text(),
        ["°C", "°F", "scale 2", "scale 3"][n.scale as usize]
    )
}

fn setpoint(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let t = named(&SETPOINTS, 1, (r.u8()? & 0x0F) as usize);
                d.put("setpoint_type", t.clone());
                let n = Num::read(r)?;
                d.put("value", n.f64());
                d.put("unit", ["°C", "°F", "", ""][n.scale as usize]);
                d.val(format!("{t} {}", temp(&n)));
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 | 9 => {
            opt(|| {
                let t = named(&SETPOINTS, 1, (r.u8()? & 0x0F) as usize);
                d.val(t.clone());
                d.put("setpoint_type", t);
                Some(())
            });
            if c == 2 { "Get" } else { "Capabilities Get" }
        }
        4 => "Supported Get",
        5 => {
            // Old devices number these bits differently: show the raw bits too (spec open question).
            let raw = r.rest();
            let t = names(
                &SETPOINTS,
                1,
                &bits(raw, 0)
                    .into_iter()
                    .filter(|&b| b > 0)
                    .collect::<Vec<_>>(),
            );
            d.put("bits", hex(raw));
            d.val(list(&t));
            d.put("types", t);
            "Supported Report"
        }
        0x0A => {
            opt(|| {
                let t = named(&SETPOINTS, 1, (r.u8()? & 0x0F) as usize);
                let (a, b) = (Num::read(r)?, Num::read(r)?);
                d.put("setpoint_type", t.clone());
                d.put("min", a.f64());
                d.put("max", b.f64());
                d.val(format!("{t} {} to {}", temp(&a), temp(&b)));
                Some(())
            });
            "Capabilities Report"
        }
        _ => return None,
    })
}

fn thermostat_state(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    const S: [&str; 12] = [
        "idle", "heating", "cooling", "fan only", "pending heat", "pending cool", "vent/economiser", "aux heating",
        "2nd stage heating", "2nd stage cooling", "2nd stage aux heat", "3rd stage aux heat",
    ];
    Some(match c {
        1 => "Logging Supported Get",
        2 => "Get",
        3 => {
            opt(|| {
                let s = named(&S, 0, (r.u8()? & 0x0F) as usize);
                d.put("state", s.clone());
                d.val(s);
                Some(())
            });
            "Report"
        }
        4 => "Logging Supported Report",
        5 => "Logging Get",
        6 => "Logging Report",
        _ => return None,
    })
}

const FAN_MODES: [&str; 12] = [
    "auto low", "low", "auto high", "high", "auto medium", "medium", "circulation", "humidity circulation",
    "left and right", "up and down", "quiet", "external circulation",
];

fn fan_mode(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let b = r.u8()?;
                let m = named(&FAN_MODES, 0, (b & 0x0F) as usize);
                d.put("mode", m.clone());
                d.put("off", b & 0x80 != 0);
                d.val(m);
                if b & 0x80 != 0 {
                    d.val("off");
                }
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => "Get",
        4 => "Supported Get",
        5 => {
            let m = names(&FAN_MODES, 0, &bits(r.rest(), 0));
            d.val(list(&m));
            d.put("modes", m);
            "Supported Report"
        }
        _ => return None,
    })
}

fn fan_state(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    const S: [&str; 9] = [
        "idle", "running low", "running high", "running medium", "circulation", "humidity circulation",
        "right-left circulation", "up-down circulation", "quiet circulation",
    ];
    Some(match c {
        2 => "Get",
        3 => {
            opt(|| {
                let s = named(&S, 0, (r.u8()? & 0x0F) as usize);
                d.put("state", s.clone());
                d.val(s);
                Some(())
            });
            "Report"
        }
        _ => return None,
    })
}

const KEYS: [&str; 7] = [
    "pressed 1×", "released", "held down", "pressed 2×", "pressed 3×", "pressed 4×", "pressed 5×",
];

fn central_scene(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => "Supported Get",
        2 => {
            opt(|| {
                let n = r.u8()?;
                d.put("scenes", n);
                d.val(format!("{n} scenes"));
                let b = r.u8()?;
                d.put("slow_refresh", b & 0x80 != 0);
                d.put("identical", b & 1 != 0);
                let w = (b >> 1 & 3) as usize;
                let sets = if b & 1 != 0 { 1 } else { n as usize };
                let mut all = Vec::new();
                for _ in 0..sets {
                    all.push(names(&KEYS, 0, &bits(r.take(w)?, 0)));
                }
                if let Some(k) = all.first().filter(|_| b & 1 != 0) {
                    d.val(list(k));
                }
                d.put("key_attributes", all);
                Some(())
            });
            "Supported Report"
        }
        3 => {
            opt(|| {
                let seq = r.u8()?;
                let k = r.u8()?;
                let s = r.u8()?;
                d.put("sequence", seq);
                d.put("scene", s);
                let a = named(&KEYS, 0, (k & 7) as usize);
                d.put("key", a.clone());
                d.put("slow_refresh", k & 0x80 != 0);
                d.val(format!("scene {s} {a}"));
                Some(())
            });
            "Notification"
        }
        4 | 6 => {
            opt(|| {
                let on = r.u8()? & 0x80 != 0;
                d.put("slow_refresh", on);
                d.val(if on {
                    "slow refresh on"
                } else {
                    "slow refresh off"
                });
                Some(())
            });
            if c == 4 {
                "Configuration Set"
            } else {
                "Configuration Report"
            }
        }
        5 => "Configuration Get",
        _ => return None,
    })
}

fn scene_activation(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    (c == 1).then(|| {
        opt(|| {
            let s = r.u8()?;
            d.put("scene", s);
            let du = r.u8();
            if let Some(x) = du {
                d.put("duration", dur(x, false));
            }
            d.val(with_dur(format!("scene {s}"), du, false));
            Some(())
        });
        "Set"
    })
}

fn lock_mode(m: u8) -> String {
    match m {
        0x00 => "unsecured".into(),
        0x01 => "unsecured with timeout".into(),
        0x10 => "inside handles unsecured".into(),
        0x11 => "inside handles unsecured with timeout".into(),
        0x20 => "outside handles unsecured".into(),
        0x21 => "outside handles unsecured with timeout".into(),
        0xFE => "unknown".into(),
        0xFF => "secured".into(),
        _ => format!("0x{m:02X}"),
    }
}

fn handles(b: u8) -> (Vec<usize>, Vec<usize>) {
    (bits(&[b >> 4], 1), bits(&[b & 0x0F], 1))
}

fn timeout(d: &mut D, m: u8, s: u8) {
    d.put(
        "timeout",
        if (m, s) == (0xFE, 0xFE) {
            "none".to_string()
        } else {
            format!("{m} min {s} s")
        },
    );
}

fn door_lock(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let m = lock_mode(r.u8()?);
                d.put("mode", m.clone());
                d.val(m);
                Some(())
            });
            "Operation Set"
        }
        2 => "Operation Get",
        3 => {
            opt(|| {
                let m = lock_mode(r.u8()?);
                d.put("mode", m.clone());
                d.val(m);
                let (o, i) = handles(r.u8()?);
                d.put("outside_handles", o);
                d.put("inside_handles", i);
                let cond = r.u8()?;
                let parts = [
                    format!("door {}", if cond & 1 != 0 { "closed" } else { "open" }),
                    format!("bolt {}", if cond & 2 != 0 { "unlocked" } else { "locked" }),
                    format!("latch {}", if cond & 4 != 0 { "closed" } else { "open" }),
                ];
                d.put("door_condition", parts.join(", "));
                d.val(parts.join(", "));
                timeout(d, r.u8()?, r.u8()?);
                let t = lock_mode(r.u8()?);
                d.put("target_mode", t);
                d.put("duration", dur(r.u8()?, true));
                Some(())
            });
            "Operation Report"
        }
        4 | 6 => {
            opt(|| {
                let t = r.u8()?;
                let op = match t {
                    1 => "constant".to_string(),
                    2 => "timed".into(),
                    x => format!("0x{x:02X}"),
                };
                d.put("operation_type", op.clone());
                d.val(op);
                let (o, i) = handles(r.u8()?);
                d.put("outside_handles", o);
                d.put("inside_handles", i);
                timeout(d, r.u8()?, r.u8()?);
                d.put("auto_relock_s", r.u16()?);
                d.put("hold_and_release_s", r.u16()?);
                let f = r.u8()?;
                d.put("block_to_block", f & 2 != 0);
                d.put("twist_assist", f & 1 != 0);
                Some(())
            });
            if c == 4 {
                "Configuration Set"
            } else {
                "Configuration Report"
            }
        }
        5 => "Configuration Get",
        7 => "Capabilities Get",
        8 => {
            d.put("data", hex(r.rest()));
            "Capabilities Report"
        }
        _ => return None,
    })
}

fn user_code(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let u = r.u8()?;
                let s = match r.u8()? {
                    0 => "available".to_string(),
                    1 => "occupied".into(),
                    2 => "disabled".into(),
                    x => format!("status 0x{x:02X}"),
                };
                d.put("user", u);
                d.put("status", s.clone());
                d.val(format!("user {u} {s}"));
                d.val("code hidden");
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => {
            opt(|| {
                let u = r.u8()?;
                d.put("user", u);
                d.val(format!("user {u}"));
                Some(())
            });
            "Get"
        }
        4 => "Users Number Get",
        5 => {
            opt(|| {
                let n = r.u8()?;
                d.put("users", n);
                d.val(format!("{n} users"));
                Some(())
            });
            "Users Number Report"
        }
        _ => return None,
    })
}

fn barrier(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let t = if r.u8()? == 0 { "close" } else { "open" };
                d.put("target", t);
                d.val(t);
                Some(())
            });
            "Set"
        }
        2 => "Get",
        3 => {
            opt(|| {
                let s = match r.u8()? {
                    0 => "closed".to_string(),
                    p @ 1..=0x63 => format!("{p} % open"),
                    0xFC => "closing".into(),
                    0xFD => "stopped".into(),
                    0xFE => "opening".into(),
                    0xFF => "open".into(),
                    x => format!("0x{x:02X}"),
                };
                d.put("state", s.clone());
                d.val(s);
                Some(())
            });
            "Report"
        }
        _ => return None,
    })
}

const WINDOW_PARAMS: [&str; 12] = [
    "outbound left", "outbound right", "inbound left", "inbound right", "inbound right/left", "vertical slats angle",
    "outbound bottom", "outbound top", "inbound bottom", "inbound top", "inbound top/bottom", "horizontal slats angle",
];

fn window_param(p: u8) -> String {
    match WINDOW_PARAMS.get(p as usize / 2) {
        Some(n) if p & 1 == 1 => format!("{n} position"),
        Some(n) => n.to_string(),
        None => format!("parameter 0x{p:02X}"),
    }
}

fn window_covering(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => "Supported Get",
        2 => {
            opt(|| {
                let n = (r.u8()? & 0x0F) as usize;
                let p: Vec<String> = bits(r.take(n.min(r.left()))?, 0)
                    .into_iter()
                    .map(|p| window_param(p as u8))
                    .collect();
                d.val(list(&p));
                d.put("parameters", p);
                Some(())
            });
            "Supported Report"
        }
        3 | 7 => {
            opt(|| {
                let p = window_param(r.u8()?);
                d.val(p.clone());
                d.put("parameter", p);
                Some(())
            });
            if c == 3 { "Get" } else { "Stop Level Change" }
        }
        4 => {
            opt(|| {
                let p = window_param(r.u8()?);
                let (cur, tgt, du) = (r.u8()?, r.u8()?, r.u8()?);
                d.put("parameter", p.clone());
                d.put("current", cur);
                d.put("target", tgt);
                d.put("duration", dur(du, true));
                d.val(with_dur(format!("{p} {cur} › {tgt}"), Some(du), true));
                Some(())
            });
            "Report"
        }
        5 => {
            opt(|| {
                let n = r.u8()? & 0x1F;
                let mut parts = Vec::new();
                for _ in 0..n {
                    let (p, v) = (window_param(r.u8()?), r.u8()?);
                    parts.push(format!("{p} {v}"));
                }
                d.put("values", parts.clone());
                let du = r.u8();
                d.val(with_dur(parts.join(", "), du, false));
                Some(())
            });
            "Set"
        }
        6 => {
            opt(|| {
                let dir = if r.u8()? & 0x40 != 0 {
                    "down/close"
                } else {
                    "up/open"
                };
                let p = window_param(r.u8()?);
                d.put("direction", dir);
                d.val(format!("{p} {dir}"));
                d.put("parameter", p);
                d.put("duration", dur(r.u8()?, false));
                Some(())
            });
            "Start Level Change"
        }
        _ => return None,
    })
}

fn basic_window(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let dir = if r.u8()? & 0x40 != 0 { "close" } else { "open" };
                d.put("direction", dir);
                d.val(dir);
                Some(())
            });
            "Start Level Change"
        }
        2 => "Stop Level Change",
        _ => return None,
    })
}

fn supervision(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => "Get",
        2 => {
            opt(|| {
                let b = r.u8()?;
                let s = b & 0x3F;
                d.put("session", s);
                d.head = Some(format!("Supervision Report #{s}"));
                let st = r.u8()?;
                let status = match st {
                    0 => "no support".to_string(),
                    1 => "working".into(),
                    2 => "fail".into(),
                    0xFF => "success".into(),
                    x => format!("0x{x:02X}"),
                };
                d.put("status", status.clone());
                d.val(status);
                if let Some(du) = r.u8() {
                    d.put("duration", dur(du, true));
                    if st == 1 && du != 0 {
                        d.val(format!("{} left", dur(du, true)));
                    }
                }
                d.put("more_updates", b & 0x80 != 0);
                d.put("wake_up_request", b & 0x40 != 0);
                if b & 0x80 != 0 {
                    d.val("more to come");
                }
                Some(())
            });
            "Report"
        }
        _ => return None,
    })
}

/// Transport Service: the command is the upper 5 bits; segments are identified, not reassembled.
fn transport(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let crc_ok = |r: &R, c: u8| {
        let n = r.b.len();
        n >= 2
            && crc16(&[&[0x55, c], &r.b[..n - 2]].concat())
                == u16::from_be_bytes([r.b[n - 2], r.b[n - 1]])
    };
    Some(match c & 0xF8 {
        0xC0 | 0xE0 => {
            let first = c & 0xF8 == 0xC0;
            let ok = crc_ok(r, c);
            opt(|| {
                let size = (c as usize & 7) << 8 | r.u8()? as usize;
                let b = r.u8()?;
                let session = b >> 4;
                let offset = if first {
                    0
                } else {
                    (b as usize & 7) << 8 | r.u8()? as usize
                };
                if b & 8 != 0 {
                    let n = r.u8()? as usize;
                    r.take(n)?;
                }
                let payload = r.left().saturating_sub(2);
                r.rest();
                d.put("session", session);
                d.put("size", size);
                d.put("offset", offset);
                d.put("payload_len", payload);
                d.put("crc16_ok", ok);
                d.val(format!("session {session}"));
                d.val(if first {
                    format!("{offset}/{size} bytes")
                } else {
                    format!("offset {offset}")
                });
                if !ok {
                    d.val("CRC-16 ✖");
                }
                Some(())
            });
            if first {
                "First Segment"
            } else {
                "Subsequent Segment"
            }
        }
        0xC8 => {
            opt(|| {
                let b = r.u8()?;
                let off = (b as usize & 7) << 8 | r.u8()? as usize;
                d.put("session", b >> 4);
                d.put("offset", off);
                d.val(format!("session {} · offset {off}", b >> 4));
                Some(())
            });
            "Segment Request"
        }
        0xE8 => {
            opt(|| {
                let s = r.u8()? >> 4;
                d.put("session", s);
                d.val(format!("session {s}"));
                Some(())
            });
            "Segment Complete"
        }
        0xF0 => {
            opt(|| {
                let p = r.u8()?;
                d.put("pending", p);
                d.val(format!("{p} pending"));
                Some(())
            });
            "Segment Wait"
        }
        _ => return None,
    })
}

const PROFILES: [(u8, &str); 5] = [
    (0x20, "control key"),
    (0x31, "sensor"),
    (0x71, "notification"),
    (0x32, "meter"),
    (0x6B, "irrigation channel"),
];

fn agi(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let g = r.u8()?;
                d.put("group", g);
                d.val(format!("group {g}"));
                Some(())
            });
            "Group Name Get"
        }
        2 => {
            opt(|| {
                let g = r.u8()?;
                let n = r.u8()? as usize;
                let name = utf8(r.take(n.min(r.left()))?);
                d.put("group", g);
                d.put("name", name.trim_matches('"').to_string());
                d.val(format!("group {g} {name}"));
                Some(())
            });
            "Group Name Report"
        }
        3 | 5 => {
            opt(|| {
                r.u8()?;
                let g = r.u8()?;
                d.put("group", g);
                d.val(format!("group {g}"));
                Some(())
            });
            if c == 3 {
                "Group Info Get"
            } else {
                "Command List Get"
            }
        }
        4 => {
            opt(|| {
                let b = r.u8()?;
                d.put("dynamic", b & 0x40 != 0);
                let mut groups = Vec::new();
                for _ in 0..b & 0x3F {
                    let e = r.take(7)?;
                    let profile = match (e[2], e[3]) {
                        (0, 0) => "not applicable".to_string(),
                        (0, 1) => "lifeline".into(),
                        (m, l) => match PROFILES.iter().find(|p| p.0 == m) {
                            Some((0x31, _)) => format!(
                                "sensor {}",
                                sensor(l).map_or_else(|| l.to_string(), |s| s.0.to_string())
                            ),
                            Some((0x71, _)) => format!("notification {}", notification_type(l)),
                            Some((0x32, _)) => format!("meter {}", named(&METERS, 1, l as usize)),
                            Some((_, n)) => format!("{n} {l}"),
                            None => format!("profile 0x{m:02X}{l:02X}"),
                        },
                    };
                    groups.push(format!("group {}: {profile}", e[0]));
                }
                d.val(list(&groups));
                d.put("groups", groups);
                Some(())
            });
            "Group Info Report"
        }
        6 => {
            opt(|| {
                let g = r.u8()?;
                let n = r.u8()? as usize;
                let l = r.take(n.min(r.left()))?;
                let (mut i, mut cmds) = (0, Vec::new());
                while i + 1 < l.len() {
                    if l[i] >= 0xF1 {
                        cmds.push(format!(
                            "{} 0x{:02X}",
                            cc_name(u16::from_be_bytes([l[i], l[i + 1]])),
                            l.get(i + 2).copied().unwrap_or(0)
                        ));
                        i += 3;
                    } else {
                        cmds.push(cmd_name(l[i], l[i + 1]));
                        i += 2;
                    }
                }
                d.put("group", g);
                d.val(format!("group {g} › {}", list(&cmds)));
                d.put("commands", cmds);
                Some(())
            });
            "Command List Report"
        }
        _ => return None,
    })
}

fn zwave_plus(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    const ROLES: [&str; 9] = [
        "central static controller", "sub static controller", "portable controller", "portable reporting controller",
        "portable end node", "always-on end node", "sleeping reporting end node",
        "sleeping listening end node (FLiRS)", "network-aware end node",
    ];
    const ICONS: [&str; 27] = [
        "central controller", "display", "door lock keypad", "fan switch", "gateway", "light dimmer switch",
        "on/off power switch", "power strip", "AV remote", "multipurpose remote", "simple remote",
        "notification sensor", "multilevel sensor", "set-top box", "siren", "sub energy meter",
        "sub-system controller", "HVAC thermostat", "setback thermostat", "TV", "valve", "wall controller",
        "whole-home meter", "window covering (no position)", "window covering (end-point aware)",
        "window covering (position aware)", "repeater",
    ];
    Some(match c {
        1 => "Get",
        2 => {
            opt(|| {
                let v = r.u8()?;
                let role = named(&ROLES, 0, r.u8()? as usize);
                let node = match r.u8()? {
                    0 => "Z-Wave Plus node".to_string(),
                    2 => "Z-Wave Plus for IP gateway".into(),
                    x => format!("0x{x:02X}"),
                };
                let icon = r.u16()?;
                let iname = named(&ICONS, 1, (icon >> 8) as usize);
                d.put("zwave_plus_version", v);
                d.put("role", role.clone());
                d.put("node_type", node);
                d.put("installer_icon", format!("{iname} (0x{icon:04X})"));
                d.val(format!("v{v}"));
                d.val(role);
                d.val(format!("icon {iname} (0x{icon:04X})"));
                let u = r.u16()?;
                d.put(
                    "user_icon",
                    format!("{} (0x{u:04X})", named(&ICONS, 1, (u >> 8) as usize)),
                );
                Some(())
            });
            "Report"
        }
        _ => return None,
    })
}

fn multi_channel(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        4 => {
            opt(|| {
                let cc = cc_name(r.u8()? as u16);
                d.val(cc.clone());
                d.put("command_class", cc);
                Some(())
            });
            "Multi Instance Get"
        }
        5 => {
            opt(|| {
                let cc = cc_name(r.u8()? as u16);
                let n = r.u8()? & 0x7F;
                d.put("command_class", cc.clone());
                d.put("instances", n);
                d.val(format!("{cc} × {n}"));
                Some(())
            });
            "Multi Instance Report"
        }
        6 => "Multi Instance Cmd Encap",
        7 => "End Point Get",
        8 => {
            opt(|| {
                let f = r.u8()?;
                let n = r.u8()? & 0x7F;
                d.put("end_points", n);
                d.put("dynamic", f & 0x80 != 0);
                d.put("identical", f & 0x40 != 0);
                let fl: Vec<&str> = [(f & 0x80 != 0, "dynamic"), (f & 0x40 != 0, "identical")]
                    .into_iter()
                    .filter(|x| x.0)
                    .map(|x| x.1)
                    .collect();
                d.val(if fl.is_empty() {
                    format!("{n} end points")
                } else {
                    format!("{n} end points ({})", fl.join(", "))
                });
                d.put("aggregated", r.u8()? & 0x7F);
                Some(())
            });
            "End Point Report"
        }
        9 | 0x0E => {
            opt(|| {
                let e = r.u8()? & 0x7F;
                d.put("end_point", e);
                d.val(format!("end point {e}"));
                Some(())
            });
            if c == 9 {
                "Capability Get"
            } else {
                "Aggregated Members Get"
            }
        }
        0x0A => {
            opt(|| {
                let b = r.u8()?;
                let (g, s) = (r.u8()?, r.u8()?);
                d.put("end_point", b & 0x7F);
                d.put("dynamic", b & 0x80 != 0);
                d.val(format!("end point {}", b & 0x7F));
                let class = device_class(d, g, s);
                d.val(class);
                ccs(d, r.rest());
                Some(())
            });
            "Capability Report"
        }
        0x0B => {
            opt(|| {
                let (g, s) = (r.u8()?, r.u8()?);
                let class = if g == 0xFF {
                    "any".to_string()
                } else {
                    device_class(d, g, s)
                };
                d.val(class);
                Some(())
            });
            "End Point Find"
        }
        0x0C => {
            opt(|| {
                d.put("reports_to_follow", r.u8()?);
                let (g, s) = (r.u8()?, r.u8()?);
                let class = device_class(d, g, s);
                let eps: Vec<u8> = r.rest().iter().map(|e| e & 0x7F).collect();
                d.val(format!("{class}: end points {}", nodes(&eps)));
                d.put("end_points", eps);
                Some(())
            });
            "End Point Find Report"
        }
        0x0D => "Cmd Encap",
        0x0F => {
            opt(|| {
                let e = r.u8()? & 0x7F;
                let n = r.u8()? as usize;
                let m = bits(r.take(n.min(r.left()))?, 1);
                d.put("end_point", e);
                d.val(format!(
                    "end point {e}: {}",
                    m.iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                d.put("members", m);
                Some(())
            });
            "Aggregated Members Report"
        }
        _ => return None,
    })
}

/// A Multi Channel Association destination: node.endpoint, or node.{1,3} for a mask.
fn node_ep(n: u8, e: u8) -> String {
    if e & 0x80 != 0 {
        let eps: Vec<String> = bits(&[e & 0x7F], 1).iter().map(usize::to_string).collect();
        format!("{n}.{{{}}}", eps.join(","))
    } else {
        format!("{n}.{e}")
    }
}

fn association(c: u8, r: &mut R, d: &mut D, multi: bool) -> Option<&'static str> {
    let members = |r: &mut R, d: &mut D| {
        let rest = r.rest();
        let cut = if multi {
            rest.iter().position(|&x| x == 0).unwrap_or(rest.len())
        } else {
            rest.len()
        };
        let mut all: Vec<String> = rest[..cut].iter().map(u8::to_string).collect();
        all.extend(
            rest.get(cut + 1..)
                .unwrap_or(&[])
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| node_ep(p[0], p[1])),
        );
        d.put("nodes", all.clone());
        if all.is_empty() {
            "no nodes".to_string()
        } else {
            format!("nodes {}", list(&all))
        }
    };
    Some(match c {
        1 | 4 => {
            opt(|| {
                let g = r.u8()?;
                d.put("group", g);
                let m = members(r, d);
                d.val(if g == 0 && c == 4 {
                    format!("all groups: {m}")
                } else {
                    format!("group {g}: {m}")
                });
                Some(())
            });
            if c == 1 { "Set" } else { "Remove" }
        }
        2 => {
            opt(|| {
                let g = r.u8()?;
                d.put("group", g);
                d.val(format!("group {g}"));
                Some(())
            });
            "Get"
        }
        3 => {
            opt(|| {
                let (g, max) = (r.u8()?, r.u8()?);
                d.put("group", g);
                d.put("max_nodes", max);
                d.put("reports_to_follow", r.u8()?);
                let m = members(r, d);
                d.val(format!("group {g} (max {max}): {m}"));
                Some(())
            });
            "Report"
        }
        5 => "Groupings Get",
        6 => {
            opt(|| {
                let n = r.u8()?;
                d.put("groups", n);
                d.val(format!("{n} groups"));
                Some(())
            });
            "Groupings Report"
        }
        0x0B if !multi => "Specific Group Get",
        0x0C if !multi => {
            opt(|| {
                let g = r.u8()?;
                d.put("group", g);
                d.val(format!("group {g}"));
                Some(())
            });
            "Specific Group Report"
        }
        _ => return None,
    })
}

fn configuration(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let value = |r: &mut R, size: usize| -> Option<(i64, String)> {
        if !matches!(size, 1 | 2 | 4) {
            return None;
        }
        let v = r.signed(size)?;
        let raw = (v as u64) & (u64::MAX >> (64 - 8 * size));
        Some((
            v,
            format!(
                "{v} (0x{raw:0w$X}, {size} byte{})",
                if size == 1 { "" } else { "s" },
                w = 2 * size
            ),
        ))
    };
    Some(match c {
        1 => "Default Reset",
        4 | 6 => {
            opt(|| {
                let p = r.u8()?;
                let f = r.u8()?;
                d.put("parameter", p);
                if c == 4 && f & 0x80 != 0 {
                    d.put("default", true);
                    d.val(format!("parameter {p} = default"));
                    r.rest();
                    return Some(());
                }
                let (v, s) = value(r, (f & 7) as usize)?;
                d.put("value", v);
                d.put("size", f & 7);
                d.val(format!("parameter {p} = {s}"));
                Some(())
            });
            if c == 4 { "Set" } else { "Report" }
        }
        5 => {
            opt(|| {
                let p = r.u8()?;
                d.put("parameter", p);
                d.val(format!("parameter {p}"));
                Some(())
            });
            "Get"
        }
        7 | 9 => {
            opt(|| {
                let off = r.u16()?;
                let n = r.u8()?;
                if c == 9 {
                    d.put("reports_to_follow", r.u8()?);
                }
                let f = r.u8()?;
                d.put("first", off);
                d.put("default", f & 0x80 != 0);
                d.put("handshake", f & 0x40 != 0);
                let mut vals = Vec::new();
                for _ in 0..n {
                    vals.push(value(r, (f & 7) as usize)?.0);
                }
                d.val(format!(
                    "parameters {off}–{} = {}",
                    off as usize + (n as usize).max(1) - 1,
                    vals.iter()
                        .map(i64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                d.put("values", vals);
                Some(())
            });
            if c == 7 { "Bulk Set" } else { "Bulk Report" }
        }
        8 => {
            opt(|| {
                let off = r.u16()?;
                let n = r.u8()?;
                d.put("first", off);
                d.put("count", n);
                d.val(format!(
                    "parameters {off}–{}",
                    off as usize + (n as usize).max(1) - 1
                ));
                Some(())
            });
            "Bulk Get"
        }
        0x0A | 0x0C | 0x0E => {
            opt(|| {
                let p = r.u16()?;
                d.put("parameter", p);
                d.val(format!("parameter {p}"));
                Some(())
            });
            match c {
                0x0A => "Name Get",
                0x0C => "Info Get",
                _ => "Properties Get",
            }
        }
        0x0B | 0x0D => {
            opt(|| {
                let p = r.u16()?;
                d.put("parameter", p);
                d.put("reports_to_follow", r.u8()?);
                let t = utf8(r.rest());
                d.put(
                    if c == 0x0B { "name" } else { "info" },
                    t.trim_matches('"').to_string(),
                );
                d.val(format!("parameter {p} {t}"));
                Some(())
            });
            if c == 0x0B {
                "Name Report"
            } else {
                "Info Report"
            }
        }
        0x0F => {
            opt(|| {
                let p = r.u16()?;
                let f = r.u8()?;
                let size = (f & 7) as usize;
                let format = named(
                    &["signed", "unsigned", "enumerated", "bit field"],
                    0,
                    (f >> 3 & 7) as usize,
                );
                d.put("parameter", p);
                d.put("format", format.clone());
                d.put("size", size);
                d.put("read_only", f & 0x40 != 0);
                d.put("alters_capabilities", f & 0x80 != 0);
                if size == 0 {
                    d.val(format!("parameter {p} unused"));
                } else {
                    let unsigned = f >> 3 & 7 != 0;
                    let mut v = Vec::new();
                    for _ in 0..3 {
                        let s = r.signed(size)?;
                        v.push(if unsigned {
                            s & (i64::MAX >> (63 - 8 * size as u32))
                        } else {
                            s
                        });
                    }
                    d.put("min", v[0]);
                    d.put("max", v[1]);
                    d.put("default", v[2]);
                    d.val(format!(
                        "parameter {p} · {format} {} to {}, default {}",
                        v[0], v[1], v[2]
                    ));
                }
                d.put("next", r.u16()?);
                let x = r.u8()?;
                d.put("advanced", x & 1 != 0);
                d.put("no_bulk_support", x & 2 != 0);
                Some(())
            });
            "Properties Report"
        }
        _ => return None,
    })
}

fn manufacturer(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        4 => "Get",
        5 => {
            opt(|| {
                let (m, t, p) = (r.u16()?, r.u16()?, r.u16()?);
                d.put("manufacturer_id", format!("{m:04X}"));
                d.put("product_type", format!("{t:04X}"));
                d.put("product_id", format!("{p:04X}"));
                d.val(format!("{m:04X}-{t:04X}-{p:04X}"));
                Some(())
            });
            "Report"
        }
        6 | 7 => {
            opt(|| {
                let t = named(
                    &["factory default", "serial number", "pseudo-random"],
                    0,
                    (r.u8()? & 7) as usize,
                );
                d.put("id_type", t.clone());
                d.val(t);
                let f = r.u8()?;
                let data = r.take(((f & 0x1F) as usize).min(r.left()))?;
                d.val(if f >> 5 == 0 { utf8(data) } else { hex(data) });
                d.put(
                    "device_id",
                    if f >> 5 == 0 {
                        String::from_utf8_lossy(data).into_owned()
                    } else {
                        hex(data)
                    },
                );
                Some(())
            });
            if c == 6 {
                "Device Specific Get"
            } else {
                "Device Specific Report"
            }
        }
        _ => return None,
    })
}

fn version(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    const LIBS: [&str; 11] = [
        "static controller", "controller", "enhanced end node", "end node", "installer", "routing end node",
        "bridge controller", "device under test", "not applicable", "AV remote", "AV device",
    ];
    Some(match c {
        0x11 => "Get",
        0x12 => {
            opt(|| {
                let lib = named(&LIBS, 1, r.u8()? as usize);
                d.put("library", lib.clone());
                d.val(lib);
                let p = format!("{}.{}", r.u8()?, r.u8()?);
                d.put("protocol", p.clone());
                d.val(format!("protocol {p}"));
                let f = format!("{}.{}", r.u8()?, r.u8()?);
                let v1 = r.left() == 0;
                d.put(if v1 { "application" } else { "firmware" }, f.clone());
                d.val(format!(
                    "{} {f}",
                    if v1 { "application" } else { "firmware" }
                ));
                let hw = r.u8()?;
                d.put("hardware", hw);
                d.val(format!("hardware {hw}"));
                let n = r.u8()?;
                let t: Vec<String> = (0..n)
                    .map_while(|_| Some(format!("{}.{}", r.u8()?, r.u8()?)))
                    .collect();
                d.put("firmware_targets", t);
                Some(())
            });
            "Report"
        }
        0x13 | 0x14 => {
            opt(|| {
                let cc = cc_name(r.u8()? as u16);
                d.put("command_class", cc.clone());
                match r.u8() {
                    Some(v) => {
                        d.put("version", v);
                        d.val(format!("{cc} v{v}"));
                    }
                    None => d.val(cc),
                }
                Some(())
            });
            if c == 0x13 {
                "Command Class Get"
            } else {
                "Command Class Report"
            }
        }
        0x15 => "Capabilities Get",
        0x16 => {
            opt(|| {
                let f = r.u8()?;
                d.put("zwave_software", f & 4 != 0);
                d.put("command_class", f & 2 != 0);
                d.put("version", f & 1 != 0);
                Some(())
            });
            "Capabilities Report"
        }
        0x17 => "Z-Wave Software Get",
        0x18 => {
            opt(|| {
                let v3 = |r: &mut R| -> Option<String> {
                    let b = r.take(3)?;
                    Some(if b == [0, 0, 0] {
                        String::new()
                    } else {
                        format!("{}.{}.{}", b[0], b[1], b[2])
                    })
                };
                let sdk = v3(r)?;
                d.put("sdk", sdk.clone());
                d.val(format!("SDK {sdk}"));
                for (k, build) in [
                    ("application_framework", true),
                    ("host_interface", true),
                    ("protocol", true),
                    ("application", true),
                ] {
                    let v = v3(r)?;
                    if build {
                        let b = r.u16()?;
                        if !v.is_empty() {
                            d.put(k, format!("{v} build {b}"));
                            if matches!(k, "protocol" | "application") {
                                d.val(format!("{} {v}", k));
                            }
                        }
                    }
                }
                Some(())
            });
            "Z-Wave Software Report"
        }
        _ => return None,
    })
}

fn powerlevel(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    let pl = |v: u8| {
        if v == 0 {
            "normal".to_string()
        } else {
            format!("-{v} dBm")
        }
    };
    Some(match c {
        1 | 3 => {
            opt(|| {
                let p = pl(r.u8()?);
                d.put("power", p.clone());
                d.val(p);
                let t = r.u8()?;
                d.put("timeout_s", t);
                if t > 0 {
                    d.val(format!("for {t} s"));
                }
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => "Get",
        4 => {
            opt(|| {
                let n = r.u8()?;
                let p = pl(r.u8()?);
                let k = r.u16()?;
                d.put("node", n);
                d.put("power", p.clone());
                d.put("frames", k);
                d.val(format!("node {n} · {p} · {k} frames"));
                Some(())
            });
            "Test Node Set"
        }
        5 => "Test Node Get",
        6 => {
            opt(|| {
                let n = r.u8()?;
                let s = named(&["failed", "success", "in progress"], 0, r.u8()? as usize);
                let k = r.u16()?;
                d.put("node", n);
                d.put("status", s.clone());
                d.put("acks", k);
                d.val(format!("node {n} · {s} · {k} acks"));
                Some(())
            });
            "Test Node Report"
        }
        _ => return None,
    })
}

fn time(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => "Time Get",
        2 => {
            opt(|| {
                let h = r.u8()?;
                let (m, s) = (r.u8()?, r.u8()?);
                let t = format!("{}:{s:02}", hhmm(h & 0x1F, m));
                d.put("time", t.clone());
                d.put("rtc_failure", h & 0x80 != 0);
                d.val(t);
                if h & 0x80 != 0 {
                    d.val("RTC failure");
                }
                Some(())
            });
            "Time Report"
        }
        3 => "Date Get",
        4 => {
            opt(|| {
                let t = format!("{}-{:02}-{:02}", r.u16()?, r.u8()?, r.u8()?);
                d.put("date", t.clone());
                d.val(t);
                Some(())
            });
            "Date Report"
        }
        5 | 7 => {
            opt(|| {
                let a = r.u8()?;
                let m = r.u8()?;
                let dst = r.u8()?;
                let tz = format!(
                    "UTC{}{}:{m:02}",
                    if a & 0x80 != 0 { "-" } else { "+" },
                    a & 0x7F
                );
                let off = format!(
                    "{}{} min",
                    if dst & 0x80 != 0 { "-" } else { "+" },
                    dst & 0x7F
                );
                d.put("time_zone", tz.clone());
                d.put("dst_offset", off.clone());
                d.val(tz);
                let s = r.take(3)?;
                let e = r.take(3)?;
                let range = format!(
                    "{:02}-{:02} {}:00 to {:02}-{:02} {}:00",
                    s[0], s[1], s[2], e[0], e[1], e[2]
                );
                d.put("dst", range.clone());
                d.val(format!("DST {off} from {range}"));
                Some(())
            });
            if c == 5 {
                "Time Offset Set"
            } else {
                "Time Offset Report"
            }
        }
        6 => "Time Offset Get",
        _ => return None,
    })
}

fn clock(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        4 | 6 => {
            opt(|| {
                let a = r.u8()?;
                let m = r.u8()?;
                let day = named(
                    &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
                    1,
                    (a >> 5) as usize,
                );
                let t = hhmm(a & 0x1F, m);
                d.put("time", t.clone());
                if a >> 5 != 0 {
                    d.put("weekday", day.clone());
                    d.val(format!("{day} {t}"));
                } else {
                    d.val(t);
                }
                Some(())
            });
            if c == 4 { "Set" } else { "Report" }
        }
        5 => "Get",
        _ => return None,
    })
}

fn time_parameters(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let y = r.u16()?;
                let b = r.take(5)?;
                let t = format!(
                    "{y}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
                    b[0], b[1], b[2], b[3], b[4]
                );
                d.put("utc", t.clone());
                d.val(t);
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => "Get",
        _ => return None,
    })
}

fn firmware(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => "Meta Data Get",
        2 | 3 => {
            opt(|| {
                let (m, f, k) = (r.u16()?, r.u16()?, r.u16()?);
                d.put("manufacturer_id", format!("{m:04X}"));
                d.put("firmware_id", format!("{f:04X}"));
                d.put("checksum", format!("{k:04X}"));
                d.val(format!("{m:04X} / firmware {f:04X} · checksum {k:04X}"));
                if c == 3 {
                    d.put("target", r.u8()?);
                    d.put("fragment_size", r.u16()?);
                } else {
                    d.put("upgradable", r.u8()? != 0);
                    let n = r.u8()?;
                    d.put("max_fragment_size", r.u16()?);
                    let ids: Vec<String> = (0..n)
                        .map_while(|_| r.u16().map(|x| format!("{x:04X}")))
                        .collect();
                    d.put("other_targets", ids);
                    d.put("hardware", r.u8()?);
                }
                Some(())
            });
            if c == 2 {
                "Meta Data Report"
            } else {
                "Request Get"
            }
        }
        4 | 7 => {
            opt(|| {
                let s = r.u8()?;
                let ok = s == 0xFF;
                d.put("status", format!("0x{s:02X}"));
                d.val(match (c, ok) {
                    (4, true) => "valid".to_string(),
                    (_, true) => "success".into(),
                    _ => format!("status 0x{s:02X}"),
                });
                if c == 7 {
                    d.put("wait_s", r.u16()?);
                }
                Some(())
            });
            if c == 4 {
                "Request Report"
            } else {
                "Status Report"
            }
        }
        5 => {
            opt(|| {
                let n = r.u8()?;
                let k = r.u16()? & 0x7FFF;
                d.put("reports", n);
                d.put("fragment", k);
                d.val(format!("fragment {k} (×{n})"));
                Some(())
            });
            "Get"
        }
        6 => {
            opt(|| {
                let w = r.u16()?;
                let len = r.rest().len();
                d.put("fragment", w & 0x7FFF);
                d.put("last", w & 0x8000 != 0);
                d.put("bytes", len);
                d.val(format!(
                    "fragment {}, {len} bytes{}",
                    w & 0x7FFF,
                    if w & 0x8000 != 0 { " (last)" } else { "" }
                ));
                Some(())
            });
            "Report"
        }
        8..=0x0B => {
            if r.left() > 0 {
                d.put("data", hex(r.rest()));
            }
            [
                "Activation Set", "Activation Status Report", "Prepare Get", "Prepare Report",
            ][c as usize - 8]
        }
        _ => return None,
    })
}

fn app_status(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let s = r.u8()?;
                let w = r.u8()?;
                d.put("wait_s", w);
                d.val(match s {
                    0 => "try again later".to_string(),
                    1 => format!("retry in {w} s"),
                    2 => "request queued".into(),
                    x => format!("status 0x{x:02X}"),
                });
                Some(())
            });
            "Busy"
        }
        2 => {
            opt(|| {
                d.put("status", r.u8()?);
                Some(())
            });
            "Rejected Request"
        }
        _ => return None,
    })
}

fn switch_all(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let m = match r.u8()? {
                    0 => "excluded".to_string(),
                    1 => "off only".into(),
                    2 => "on only".into(),
                    0xFF => "on and off".into(),
                    x => format!("0x{x:02X}"),
                };
                d.put("mode", m.clone());
                d.val(m);
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => "Get",
        4 => "On",
        5 => "Off",
        _ => return None,
    })
}

fn protection(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let l = named(
                    &["unprotected", "by sequence", "no operation"],
                    0,
                    r.u8()? as usize,
                );
                d.put("local", l.clone());
                d.val(format!("local {l}"));
                let rf = named(
                    &["unprotected", "no RF control", "no RF response"],
                    0,
                    r.u8()? as usize,
                );
                d.put("rf", rf.clone());
                d.val(format!("RF {rf}"));
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 => "Get",
        _ => return None,
    })
}

fn naming(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 | 4 | 6 => {
            opt(|| {
                let enc = r.u8()? & 7;
                let b = r.rest();
                let s = match enc {
                    1 => b.iter().map(|&x| x as char).collect(),
                    2 => String::from_utf16_lossy(
                        &b.as_chunks::<2>()
                            .0
                            .iter()
                            .map(|p| u16::from_be_bytes(*p))
                            .collect::<Vec<_>>(),
                    ),
                    _ => String::from_utf8_lossy(b).into_owned(),
                };
                let t = text(&s);
                d.put(
                    if c <= 3 { "name" } else { "location" },
                    t.trim_matches('"').to_string(),
                );
                d.val(t);
                Some(())
            });
            [
                "Name Set", "", "Name Report", "Location Set", "", "Location Report",
            ][c as usize - 1]
        }
        2 => "Name Get",
        5 => "Location Get",
        _ => return None,
    })
}

fn indicator(c: u8, r: &mut R, d: &mut D) -> Option<&'static str> {
    Some(match c {
        1 | 3 => {
            opt(|| {
                let v = r.u8()?;
                d.put("value", v);
                let Some(n) = r.u8() else {
                    d.val(level(v, c == 3, false));
                    return Some(());
                };
                let mut by: Vec<(u8, Vec<String>)> = Vec::new();
                for _ in 0..n & 0x1F {
                    let (id, p, x) = (r.u8()?, r.u8()?, r.u8()?);
                    let s = match p {
                        1 => level(x, c == 3, false),
                        2 => {
                            if x == 0 {
                                "off".into()
                            } else {
                                "on".into()
                            }
                        }
                        3 => format!("on/off period {}", num(x as i64, 1)) + " s",
                        4 => format!("{x} cycles"),
                        5 => format!("on time {}", num(x as i64, 1)) + " s",
                        6 => format!("timeout {x} h"),
                        7 => format!("timeout {x} min"),
                        8 => format!("timeout {x} s"),
                        9 => format!("timeout {x}/100 s"),
                        0x0A => format!("sound level {x}"),
                        0x0B => {
                            if x == 0 {
                                "normal power".into()
                            } else {
                                "low power".into()
                            }
                        }
                        _ => format!("property 0x{p:02X} = {x}"),
                    };
                    match by.iter_mut().find(|b| b.0 == id) {
                        Some(b) => b.1.push(s),
                        None => by.push((id, vec![s])),
                    }
                }
                let parts: Vec<String> = by
                    .iter()
                    .map(|(id, s)| format!("{}: {}", indicator_name(*id), s.join(", ")))
                    .collect();
                if parts.is_empty() {
                    d.val(level(v, c == 3, false));
                }
                d.put("indicators", parts.clone());
                d.val(parts.join("; "));
                Some(())
            });
            if c == 1 { "Set" } else { "Report" }
        }
        2 | 4 | 6 => {
            opt(|| {
                let n = indicator_name(r.u8()?);
                d.put("indicator", n.clone());
                d.val(n);
                Some(())
            });
            ["Get", "", "Supported Get", "", "Description Get"][c as usize - 2]
        }
        5 => {
            opt(|| {
                let n = indicator_name(r.u8()?);
                d.put("indicator", n.clone());
                d.put("next", r.u8()?);
                let len = (r.u8()? & 0x1F) as usize;
                let props = names(
                    &[
                        "multilevel", "binary", "on/off period", "on/off cycles", "on time", "timeout hours",
                        "timeout minutes", "timeout seconds", "timeout 1/100 s", "sound level", "low power",
                    ],
                    1,
                    &bits(r.take(len.min(r.left()))?, 0)
                        .into_iter()
                        .filter(|&p| p > 0)
                        .collect::<Vec<_>>(),
                );
                d.val(format!("{n}: {}", list(&props)));
                d.put("properties", props);
                Some(())
            });
            "Supported Report"
        }
        7 => {
            opt(|| {
                let n = indicator_name(r.u8()?);
                let len = r.u8()? as usize;
                let t = utf8(r.take(len.min(r.left()))?);
                d.put("indicator", n.clone());
                d.put("description", t.trim_matches('"').to_string());
                d.val(format!("{n} {t}"));
                Some(())
            });
            "Description Report"
        }
        _ => return None,
    })
}

fn indicator_name(id: u8) -> String {
    const A: [&str; 22] = [
        "armed", "not armed", "ready", "fault", "busy", "enter id", "enter PIN", "code accepted", "code not accepted",
        "armed stay", "armed away", "alarming", "alarming burglar", "alarming smoke/fire", "alarming CO",
        "bypass challenge", "entry delay", "exit delay", "alarming medical", "alarming freeze", "alarming water leak",
        "alarming panic",
    ];
    match id {
        0x01..=0x16 => A[id as usize - 1].into(),
        0x20..=0x27 => format!("zone {} armed", id - 0x1F),
        0x30 => "LCD backlight".into(),
        0x40 => "button backlit letters".into(),
        0x41 => "button backlit digits".into(),
        0x42 => "button backlit commands".into(),
        0x43..=0x4E => format!("button {} indication", id - 0x42),
        0x50 => "node identify".into(),
        0x60..=0x7F => format!("generic event sound {}", id - 0x5F),
        0xF0 => "buzzer".into(),
        _ => format!("indicator 0x{id:02X}"),
    }
}

const KEY_BITS: [(u8, &str); 4] = [
    (0x04, "S2 Access Control"),
    (0x02, "S2 Authenticated"),
    (0x01, "S2 Unauthenticated"),
    (0x80, "S0"),
];

fn key_names(m: u8) -> Vec<String> {
    KEY_BITS
        .iter()
        .filter(|k| m & k.0 != 0)
        .map(|k| k.1.to_string())
        .collect()
}

fn schemes(r: &mut R, d: &mut D) {
    opt(|| {
        let s = r.u8()?;
        d.put("schemes", format!("0x{s:02X}"));
        d.val(if s == 0 {
            "scheme 0".to_string()
        } else {
            format!("schemes 0x{s:02X}")
        });
        Some(())
    });
}

fn s0(c: u8, r: &mut R, d: &mut D, cx: &mut Cx) -> Option<&'static str> {
    d.head = None;
    let name = match c {
        2 => "Commands Supported Get",
        3 => {
            opt(|| {
                d.put("reports_to_follow", r.u8()?);
                ccs(d, r.rest());
                Some(())
            });
            "Commands Supported Report"
        }
        4 | 5 | 8 => {
            schemes(r, d);
            ["Scheme Get", "Scheme Report", "", "", "Scheme Inherit"][c as usize - 4]
        }
        6 => "Network Key Set",
        7 => "Network Key Verify",
        0x40 => "Nonce Get",
        0x80 => {
            opt(|| {
                let n: [u8; 8] = r.take(8)?.try_into().ok()?;
                cx.sec.s0_nonce(cx.home, cx.src, cx.dst, n, cx.now);
                d.put("nonce_id", format!("0x{:02X}", n[0]));
                d.put("nonce", hex(&n));
                d.val(format!("nonce id 0x{:02X}", n[0]));
                Some(())
            });
            "Nonce Report"
        }
        0x81 | 0xC1 => {
            opt(|| {
                let n = r.b.len();
                if n < 18 {
                    return None;
                }
                let ct = n - 17;
                d.put("sender_nonce", hex(r.take(8)?));
                r.take(ct)?;
                let id = r.u8()?;
                d.put("receiver_nonce_id", format!("0x{id:02X}"));
                d.put("ciphertext_len", ct);
                d.put("mac", hex(r.take(8)?));
                d.val(format!("encrypted ({ct} bytes)"));
                d.val(format!("nonce id 0x{id:02X}"));
                cx.set("encrypted", true);
                Some(())
            });
            if c == 0x81 {
                "Message Encap"
            } else {
                "Message Encap Nonce Get"
            }
        }
        _ => return None,
    };
    Some(name)
}

fn s2(c: u8, r: &mut R, d: &mut D, cx: &mut Cx) -> Option<&'static str> {
    Some(match c {
        1 => {
            opt(|| {
                let s = r.u8()?;
                d.put("seq", s);
                d.head = Some(format!("Security 2 Nonce Get #{s}"));
                Some(())
            });
            "Nonce Get"
        }
        2 => {
            opt(|| {
                let s = r.u8()?;
                let f = r.u8()?;
                d.put("seq", s);
                d.head = Some(format!("Security 2 Nonce Report #{s}"));
                d.put("sos", f & 1 != 0);
                d.put("mos", f & 2 != 0);
                if f & 1 != 0 {
                    d.val("SOS (new SPAN)");
                }
                if f & 2 != 0 {
                    d.val("MOS (multicast out of sync)");
                }
                if f & 1 != 0 {
                    let rei: [u8; 16] = r.take(16)?.try_into().ok()?;
                    d.put("rei", hex(&rei));
                    cx.sec.s2_rei(cx.home, cx.src, cx.dst, rei, cx.now);
                }
                Some(())
            });
            "Nonce Report"
        }
        3 => {
            cx.set("encrypted", true);
            "Message Encapsulation"
        }
        4 => "KEX Get",
        5 | 6 => {
            opt(|| {
                let f = r.u8()?;
                d.put("echo", f & 1 != 0);
                d.put(
                    if c == 5 { "request_csa" } else { "permit_csa" },
                    f & 2 != 0,
                );
                let (sch, prof, keys) = (r.u8()?, r.u8()?, r.u8()?);
                d.put("kex_schemes", format!("0x{sch:02X}"));
                d.put("ecdh_profiles", format!("0x{prof:02X}"));
                let k = key_names(keys);
                d.val(format!(
                    "{} {}",
                    if c == 5 { "requests" } else { "grants" },
                    k.join(", ")
                ));
                if f & 1 != 0 {
                    d.val("echo");
                }
                d.put("keys", k);
                Some(())
            });
            if c == 5 { "KEX Report" } else { "KEX Set" }
        }
        7 => {
            opt(|| {
                let t = match r.u8()? {
                    1 => "KEX_KEY".to_string(),
                    2 => "KEX_SCHEME".into(),
                    3 => "KEX_CURVES".into(),
                    5 => "DECRYPT".into(),
                    6 => "CANCEL".into(),
                    7 => "AUTH".into(),
                    8 => "KEY_GET".into(),
                    9 => "KEY_VERIFY".into(),
                    0x0A => "KEY_REPORT".into(),
                    x => format!("0x{x:02X}"),
                };
                d.put("fail_type", t.clone());
                d.val(t);
                Some(())
            });
            "KEX Fail"
        }
        8 => {
            opt(|| {
                d.put("including_node", r.u8()? & 1 != 0);
                r.rest();
                d.val("public key, 32 bytes");
                Some(())
            });
            "Public Key Report"
        }
        9 => {
            opt(|| {
                let k = key_names(r.u8()?);
                d.val(k.join(", "));
                d.put("key", k);
                Some(())
            });
            "Network Key Get"
        }
        0x0A => "Network Key Report",
        0x0B => "Network Key Verify",
        0x0C => {
            opt(|| {
                let f = r.u8()?;
                d.put("key_verified", f & 2 != 0);
                d.put("key_request_complete", f & 1 != 0);
                if f & 2 != 0 {
                    d.val("key verified");
                }
                if f & 1 != 0 {
                    d.val("key request complete");
                }
                Some(())
            });
            "Transfer End"
        }
        0x0D => "Commands Supported Get",
        0x0E => {
            ccs(d, r.rest());
            "Commands Supported Report"
        }
        _ => return None,
    })
}

/// Command class names (§5); unknown ids as `class 0xNN`.
pub fn cc_name(cc: u16) -> String {
    let n = match cc {
        0x00 => "No Operation",
        0x01 => "Z-Wave protocol",
        0x20 => "Basic",
        0x21 => "Controller Replication",
        0x22 => "Application Status",
        0x23 => "Z/IP",
        0x24 => "Security Panel Mode",
        0x25 => "Switch Binary",
        0x26 => "Switch Multilevel",
        0x27 => "Switch All",
        0x28 => "Switch Toggle Binary",
        0x29 => "Switch Toggle Multilevel",
        0x2A => "Chimney Fan",
        0x2B => "Scene Activation",
        0x2C => "Scene Actuator Configuration",
        0x2D => "Scene Controller Configuration",
        0x2E => "Security Panel Zone",
        0x2F => "Security Panel Zone Sensor",
        0x30 => "Sensor Binary",
        0x31 => "Sensor Multilevel",
        0x32 => "Meter",
        0x33 => "Switch Color",
        0x34 => "Network Management Inclusion",
        0x35 => "Meter Pulse",
        0x36 => "Basic Tariff Information",
        0x37 => "HRV Status",
        0x38 => "Thermostat Heating",
        0x39 => "HRV Control",
        0x3A => "DCP Configuration",
        0x3B => "DCP Monitor",
        0x3C => "Meter Table Configuration",
        0x3D => "Meter Table Monitor",
        0x3E => "Meter Table Push Configuration",
        0x3F => "Prepayment",
        0x40 => "Thermostat Mode",
        0x41 => "Prepayment Encapsulation",
        0x42 => "Thermostat Operating State",
        0x43 => "Thermostat Setpoint",
        0x44 => "Thermostat Fan Mode",
        0x45 => "Thermostat Fan State",
        0x46 => "Climate Control Schedule",
        0x47 => "Thermostat Setback",
        0x48 => "Rate Table Configuration",
        0x49 => "Rate Table Monitor",
        0x4A => "Tariff Table Configuration",
        0x4B => "Tariff Table Monitor",
        0x4C => "Door Lock Logging",
        0x4D => "Network Management Basic Node",
        0x4E => "Schedule Entry Lock",
        0x4F => "Z/IP 6LoWPAN",
        0x50 => "Basic Window Covering",
        0x51 => "Move To Position Window Covering",
        0x52 => "Network Management Proxy",
        0x53 => "Schedule",
        0x54 => "Network Management Primary",
        0x55 => "Transport Service",
        0x56 => "CRC-16 Encapsulation",
        0x57 => "Application Capability",
        0x58 => "Z/IP ND",
        0x59 => "Association Group Info",
        0x5A => "Device Reset Locally",
        0x5B => "Central Scene",
        0x5C => "IP Association",
        0x5D => "Anti-Theft",
        0x5E => "Z-Wave Plus Info",
        0x5F => "Z/IP Gateway",
        0x60 => "Multi Channel",
        0x61 => "Z/IP Portal",
        0x62 => "Door Lock",
        0x63 => "User Code",
        0x64 => "Humidity Control Setpoint",
        0x65 => "DMX",
        0x66 => "Barrier Operator",
        0x67 => "Network Management Installation and Maintenance",
        0x68 => "Z/IP Naming and Location",
        0x69 => "Mailbox",
        0x6A => "Window Covering",
        0x6B => "Irrigation",
        0x6C => "Supervision",
        0x6D => "Humidity Control Mode",
        0x6E => "Humidity Control Operating State",
        0x6F => "Entry Control",
        0x70 => "Configuration",
        0x71 => "Notification",
        0x72 => "Manufacturer Specific",
        0x73 => "Powerlevel",
        0x74 => "Inclusion Controller",
        0x75 => "Protection",
        0x76 => "Lock",
        0x77 => "Node Naming",
        0x78 => "Node Provisioning",
        0x79 => "Sound Switch",
        0x7A => "Firmware Update Meta Data",
        0x7B => "Grouping Name",
        0x7C => "Remote Association Activate",
        0x7D => "Remote Association Configuration",
        0x7E => "Anti-Theft Unlock",
        0x80 => "Battery",
        0x81 => "Clock",
        0x82 => "Hail",
        0x84 => "Wake Up",
        0x85 => "Association",
        0x86 => "Version",
        0x87 => "Indicator",
        0x88 => "Proprietary",
        0x89 => "Language",
        0x8A => "Time",
        0x8B => "Time Parameters",
        0x8C => "Geographic Location",
        0x8E => "Multi Channel Association",
        0x8F => "Multi Command",
        0x90 => "Energy Production",
        0x91 => "Manufacturer Proprietary",
        0x92 => "Screen Meta Data",
        0x93 => "Screen Attributes",
        0x94 => "Simple AV Control",
        0x95 => "AV Content Directory Meta Data",
        0x96 => "AV Renderer Status",
        0x97 => "AV Content Search Meta Data",
        0x98 => "Security S0",
        0x99 => "AV Tagging Meta Data",
        0x9A => "IP Configuration",
        0x9B => "Association Command Configuration",
        0x9C => "Sensor Alarm",
        0x9D => "Silence Alarm",
        0x9E => "Sensor Configuration",
        0x9F => "Security 2",
        0xA0 => "IR Repeater",
        0xA1 => "Authentication",
        0xA2 => "Authentication Media Write",
        0xA3 => "Generic Schedule",
        0xEF => "Mark",
        0xF0 => "Non-Interoperable",
        0xF100 => "Security Scheme 0 Mark",
        x if x > 0xFF => return format!("class 0x{x:04X}"),
        x => return format!("class 0x{x:02X}"),
    };
    n.to_string()
}

#[cfg(test)]
mod tests {
    use crate::zwave::synth::singlecast;
    use crate::zwave::{Rate, decode, decode_with};
    use crate::zwave_sec::Security;
    use serde_json::{Value, json};

    fn h(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
    /// Payload from node 1 to node 2 of home C0FFEE01; the summary after the frame part.
    fn run(payload: &str) -> (String, Value) {
        let p = decode(&singlecast(0xC0FF_EE01, 1, 2, 1, &h(payload), Rate::R2), Rate::R2).unwrap();
        let s = p["summary"].as_str().unwrap().strip_prefix("singlecast › node 2 · ").unwrap().to_string();
        (s, p)
    }

    /// The spec's test vectors (§7); `→` is shown as `›` (the app's fonts have no arrow).
    #[test]
    fn spec_vectors() {
        for (payload, want) in [
            ("31 05 01 22 00 D7", "Sensor Multilevel Report · air temperature 21.5 °C"),
            ("32 02 21 44 00 01 E2 40 00 3C 00 01 E0 DC", "Meter Report · electric 1234.56 kWh (import) · was 1231.00, 60 s ago"),
            ("71 05 00 00 00 FF 07 08 00", "Notification Report · home security: motion detection"),
            ("71 05 00 00 00 FF 06 06 01 03", "Notification Report · access control: keypad unlock · user 3"),
            ("71 05 00 00 00 FF 07 00 01 08", "Notification Report · home security: motion detection idle"),
            ("26 03 32 63 05", "Switch Multilevel Report · 50 % › 99 % in 5 s"),
            ("84 06 00 0E 10 01", "Wake Up Interval Report · every 1 h 0 min › node 1"),
            ("72 05 00 86 00 02 00 64", "Manufacturer Specific Report · 0086-0002-0064"),
            ("86 12 03 07 12 01 02 01 00", "Version Report · enhanced end node · protocol 7.18 · firmware 1.2 · hardware 1"),
            ("5E 02 02 05 00 07 00 07 00", "Z-Wave Plus Info Report · v2 · always-on end node · icon on/off power switch (0x0700)"),
            ("5B 03 2A 03 02", "Central Scene Notification · scene 2 pressed 2×"),
            ("43 03 01 22 00 D2", "Thermostat Setpoint Report · heating 21.0 °C"),
            ("62 03 FF 00 05 FE FE", "Door Lock Operation Report · secured · door closed, bolt locked, latch closed"),
            ("70 06 0D 02 FF 38", "Configuration Report · parameter 13 = -200 (0xFF38, 2 bytes)"),
            ("85 03 01 05 00 01", "Association Report · group 1 (max 5): nodes 1"),
            ("80 03 FF", "Battery Report · low"),
            ("60 0D 02 01 31 05 01 22 00 D7", "ep 2›1 · Sensor Multilevel Report · air temperature 21.5 °C"),
            ("6C 01 85 03 25 01 FF", "supervised #5 +updates · Switch Binary Set · on"),
            ("6C 02 05 FF 00", "Supervision Report #5 · success"),
            ("56 01 20 02 4D 26", "CRC-16 · Basic Get"),
            ("56 01 31 05 01 22 00 D7 7E 04", "CRC-16 · Sensor Multilevel Report · air temperature 21.5 °C"),
            ("56 01 31 05 01 22 00 D6 7E 04", "CRC-16 ✖ · Sensor Multilevel Report · air temperature 21.4 °C"),
            (
                "8F 01 02 03 80 03 64 06 31 05 01 22 00 D7",
                "multi · Battery Report · 100 % + Sensor Multilevel Report · air temperature 21.5 °C",
            ),
            (
                "01 01 D3 9C 01 04 10 01 5E 25 85 59 86 72 5A 73",
                "Node Info · routing end node, switch binary (power switch) · listening, routing, beam · 40k/100k · \
                 protocol version 3 · supported: Z-Wave Plus Info, Switch Binary, Association, Association Group Info, \
                 Version, Manufacturer Specific, Device Reset Locally, Powerlevel",
            ),
            ("00", "NOP"),
            ("9F 02 11 01 E0 E1 E2 E3 E4 E5 E6 E7 E8 E9 EA EB EC ED EE EF", "Security 2 Nonce Report #17 · SOS (new SPAN)"),
            ("98 80 A1 B2 C3 D4 E5 F6 07 18", "Security S0 Nonce Report · nonce id 0xA1"),
            ("9F 05 00 02 01 87", "Security 2 KEX Report · requests S2 Access Control, S2 Authenticated, S2 Unauthenticated, S0"),
            ("63 03 03 01 31 32 33 34", "User Code Report · user 3 occupied · code hidden"),
            ("20 07 01 02", "Basic 0x07 · 0102"),
            ("C5 01", "class 0xC5 0x01"),
        ] {
            assert_eq!(run(payload).0, want, "{payload}");
        }
    }

    #[test]
    fn fields() {
        let (_, p) = run("31 05 01 22 00 D7");
        assert_eq!(p["command_name"], "Report");
        assert_eq!(p["command"], 5);
        assert_eq!(p["fields"]["unit"], "°C");
        assert_eq!(p["fields"]["value"], 21.5);
        assert_eq!(p["value"], "air temperature 21.5 °C");
        let (_, p) = run("60 0D 02 01 31 05 01 22 00 D7");
        assert_eq!(p["endpoint"], json!({ "src": 2, "dst": 1 }));
        assert_eq!(p["encap"], json!(["ep 2›1"]));
        let (_, p) = run("56 01 20 02 4D 27");
        assert_eq!(p["crc16_ok"], false);
        let (_, p) = run("32 02 21 44 00 01 E2 40 00 3C 00 01 E0 DC");
        assert_eq!((p["fields"]["delta_time_s"].as_u64(), p["fields"]["previous_value"].as_f64()), (Some(60), Some(1231.0)));
        // Short (older-version) and trailing bytes never panic.
        for n in 1..14 {
            run(&"32 02 21 44 00 01 E2 40 00 3C 00 01 E0 DC 99"[..3 * n - 1]);
        }
        assert_eq!(run("80 03 50 00 00 AA").1["fields"]["extra"], "AA");
    }

    /// User codes are never shown, not even in the raw payload.
    #[test]
    fn user_code_hidden() {
        for payload in ["63 03 03 01 31 32 33 34", "63 0B 31 32 33 34", "71 05 00 00 00 FF 06 0E 05 63 03 07 01 39"] {
            let (s, p) = run(payload);
            assert!(p.get("payload").is_none(), "{payload}");
            assert!(!p.to_string().contains("3132") && !p.to_string().contains("39\""), "{payload}: {p}");
            assert!(!s.contains("31"), "{s}");
        }
        assert!(run("71 05 00 00 00 FF 06 0E 05 63 03 07 01 39").0.ends_with("new user code added · user 7"));
    }

    #[test]
    fn encrypted_without_key() {
        let (s, p) = run("98 81 11 22 33 44 55 66 77 88 2F 67 B8 F9 A1 BD 43 76 83 3F DF 9F 6C");
        assert_eq!(s, "Security S0 Message Encap · encrypted (4 bytes) · nonce id 0xA1");
        assert_eq!((p["encrypted"].as_bool(), p["home_id"].as_str()), (Some(true), Some("C0FFEE01")));
        let (s, p) = run("9F 03 2A 01 12 41 10 11 12 13 14 15 16 17 18 19 1A 1B 1C 1D 1E 1F 85 84 47 12 69 21 6E 11 EB F5 7A");
        assert_eq!(s, "Security 2 Message Encap #42 · SPAN · encrypted (3 bytes)");
        assert_eq!(p["encrypted"], true);
        assert!(p.get("key_error").is_none());
    }

    const NK: &str = "000102030405060708090A0B0C0D0E0F";

    fn frame(sec: &mut Security, src: u8, dst: u8, payload: &str, t: f64) -> Value {
        decode_with(&singlecast(0xC0FF_EE01, src, dst, 1, &h(payload), Rate::R2), Rate::R2, sec, t).unwrap()
    }

    #[test]
    fn s0_decrypts_with_the_users_key() {
        let mut sec = Security::default();
        sec.set(&json!({ "keys": { "C0FFEE01": { "s0": NK } } })).unwrap();
        let enc = "98 81 11 22 33 44 55 66 77 88 2F 67 B8 F9 A1 BD 43 76 83 3F DF 9F 6C";
        assert_eq!(frame(&mut sec, 1, 2, enc, 0.0)["encrypted"], true);
        frame(&mut sec, 2, 1, "98 80 A1 B2 C3 D4 E5 F6 07 18", 1.0);
        let p = frame(&mut sec, 1, 2, enc, 1.5);
        assert_eq!(p["summary"], "singlecast › node 2 · S0 · Switch Binary Set · on");
        assert_eq!((&p["encrypted"], &p["decrypted"], &p["security_class"]), (&json!(false), &json!(true), &json!("S0")));
        // A key that does not fit.
        let mut bad = Security::default();
        bad.set(&json!({ "keys": { "C0FFEE01": { "s0": "0F0E0D0C0B0A09080706050403020100" } } })).unwrap();
        frame(&mut bad, 2, 1, "98 80 A1 B2 C3 D4 E5 F6 07 18", 1.0);
        let p = frame(&mut bad, 1, 2, enc, 1.5);
        assert_eq!((&p["encrypted"], &p["key_error"]), (&json!(true), &json!("key does not fit")));
    }

    #[test]
    fn s2_follows_a_span() {
        let mut sec = Security::default();
        sec.set(&json!({ "keys": { "C0FFEE01": { "s2_auth": NK } } })).unwrap();
        frame(&mut sec, 2, 1, "9F 02 11 01 E0 E1 E2 E3 E4 E5 E6 E7 E8 E9 EA EB EC ED EE EF", 0.0);
        let p = frame(
            &mut sec,
            1,
            2,
            "9F 03 2A 01 12 41 10 11 12 13 14 15 16 17 18 19 1A 1B 1C 1D 1E 1F 85 84 47 12 69 21 6E 11 EB F5 7A",
            0.1,
        );
        assert_eq!(p["summary"], "singlecast › node 2 · S2 #42 Authenticated · Switch Binary Set · on");
        assert_eq!((&p["decrypted"], &p["security_class"]), (&json!(true), &json!("S2 Authenticated")));
        let p = frame(&mut sec, 2, 1, "9F 03 07 00 84 0B 12 E4 8F 19 8C 10 B8 0A 15", 0.2);
        assert_eq!(p["summary"], "singlecast › node 1 · S2 #7 Authenticated · Switch Binary Report · on");
    }

    #[test]
    fn sensor_table_is_complete() {
        assert_eq!(super::SENSORS.len(), 0x58);
        assert_eq!(super::num(-5, 2), "-0.05");
        assert_eq!(super::hms(90), "1 min 30 s");
    }
}
