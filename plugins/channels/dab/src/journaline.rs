//! Journaline (ETSI TS 102 979): the text news service carried over MOT. Each JML ("Journaline
//! Markup Language") object is one MSC data group (clause 8.1.1: 2-byte header, no session header,
//! CRC) that the same X-PAD / packet plumbing as the slideshow delivers. An object is a 3-byte
//! standard header (object ID, type, static/compress/revision) followed by a UTF-8 content section
//! structured by 1-byte JML codes (title, menu link items, body text, list items). Object 0x0000 is
//! the root menu / point of entry. Written from the public standard; no decoder source was read.
//! See docs/specs/dab.md "Journaline".
//
// shortcut: compressed objects (compress flag, deflate per RFC 1951) are dropped — no deflate
// decoder in the crate yet; add one (shared with the MOT type-7 directory) if stations send them.
// shortcut: the extended header is assumed absent (length 0); wire the length from FIG 0/13 user
// application data (TS 102 979 clause 8.1.2) if a service signals one.
// shortcut: management data blocks (data group type 6: TOC, clause 6) are skipped — JML objects are
// self-describing, so the service renders without them.

use crate::fec::crc_ok;
use std::collections::VecDeque;

/// Largest JML object (clause 5.1); and the most objects cached (a bound on untrusted broadcast).
const MAX_OBJECT: usize = 4092;
const CACHE: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Menu,
    PlainText,
    TitleOnly,
    List,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Menu => "menu",
            Kind::PlainText => "text",
            Kind::TitleOnly => "ticker",
            Kind::List => "list",
        }
    }
}

/// A menu link item: the object ID it points at and the label shown for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub target: u16,
    pub label: String,
}

/// One decoded JML object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub id: u16,
    pub kind: Kind,
    /// Favourite/bookmark allowed (object keeps this kind of content).
    pub still: bool,
    pub title: String,
    /// Menu link items (empty for the other kinds).
    pub items: Vec<Link>,
    /// Body text (plain-text message) or the list lines joined by '\n' (list message); empty for a
    /// menu or a title-only message.
    pub text: String,
}

/// Decodes Journaline MSC data groups and caches the object tree, keyed by object ID.
#[derive(Default)]
pub struct Journaline {
    cache: std::collections::BTreeMap<u16, Object>,
    order: VecDeque<u16>,
}

impl Journaline {
    /// One MSC data group (as the slideshow path collects it). Returns the object when it is new or
    /// its content changed, so the caller emits it once per change.
    pub fn group(&mut self, g: &[u8]) -> Option<Object> {
        let (kind, field) = parse_group(g)?;
        if kind != 0 {
            return None; // data group type 6 = management data; skipped (shortcut)
        }
        let obj = parse_object(field)?;
        if self.cache.get(&obj.id) == Some(&obj) {
            return None; // an unchanged carousel repeat
        }
        if !self.cache.contains_key(&obj.id) {
            if self.order.len() >= CACHE && let Some(old) = self.order.pop_front() {
                self.cache.remove(&old);
            }
            self.order.push_back(obj.id);
        }
        self.cache.insert(obj.id, obj.clone());
        Some(obj)
    }
}

/// An MSC data group carrying one Journaline entity (TS 102 979 clause 8.1.1): header fixed to
/// 2 bytes, Ext/Segment/UserAccess flags 0, CRC flag 1. Returns (data group type, entity bytes).
fn parse_group(g: &[u8]) -> Option<(u8, &[u8])> {
    // 2-byte header + a 3-byte minimum object + 2-byte CRC.
    if g.len() < 7 || g[0] & 0xF0 != 0x40 || !crc_ok(g) {
        return None;
    }
    let field = &g[2..g.len() - 2];
    (field.len() <= MAX_OBJECT).then(|| (g[0] & 0x0F, field))
}

/// A JML object (clause 5): standard header then the content section.
fn parse_object(d: &[u8]) -> Option<Object> {
    let id = u16::from_be_bytes([*d.first()?, *d.get(1)?]);
    let desc = *d.get(2)?;
    let kind = match desc >> 5 {
        1 => Kind::Menu,
        2 => Kind::PlainText,
        3 => Kind::TitleOnly,
        4 => Kind::List,
        _ => return None, // reserved/unknown object type: ignore (clause 5.2)
    };
    if desc & 0x08 != 0 {
        return None; // compressed content dropped (shortcut)
    }
    let content = d.get(3..)?; // extended header assumed length 0 (shortcut)
    let (title, items, text) = parse_content(content, kind);
    // A title block with at least one character is mandatory for every object (clause 5.3.1).
    (!title.is_empty()).then_some(Object { id, kind, still: desc & 0x10 != 0, title, items, text })
}

/// The content section (clause 5.3): 1-byte JML codes (0x00–0x0F) split it into blocks; escape
/// sequences (0x10–0x1F) carry formatting and are skipped. Text is UTF-8. Returns (title, menu
/// items, body/list text).
fn parse_content(c: &[u8], kind: Kind) -> (String, Vec<Link>, String) {
    // Blocks collected in order: (JML code, link target, raw text bytes).
    let mut blocks: Vec<(u8, u16, Vec<u8>)> = Vec::new();
    let mut i = 0;
    while let Some(&b) = c.get(i) {
        match b {
            0x01 | 0x03 | 0x04 => {
                blocks.push((b, 0, Vec::new()));
                i += 1;
            }
            0x02 => {
                // Link item: 2-byte target object ID, then the label text.
                let (Some(&hi), Some(&lo)) = (c.get(i + 1), c.get(i + 2)) else { break };
                blocks.push((0x02, u16::from_be_bytes([hi, lo]), Vec::new()));
                i += 3;
            }
            0x05 => {
                // List column separator: a tab keeps columns apart in the joined line.
                if let Some(blk) = blocks.last_mut() {
                    blk.2.push(b'\t');
                }
                i += 1;
            }
            0x00 | 0x06..=0x0F => i += 1, // end, or a reserved JML code: ignore the code byte
            0x10 => {
                // Preferred line break -> a newline inside the current block.
                if let Some(blk) = blocks.last_mut() {
                    blk.2.push(b'\n');
                }
                i += 1;
            }
            0x1A | 0x1B => {
                // Data section: 1 length byte, then (len+1) payload bytes; all skipped.
                let Some(&len) = c.get(i + 1) else { break };
                i += 2 + len as usize + 1;
            }
            0x1C | 0x1D => i += 2, // extended code: code + 1 extended-code byte
            0x11..=0x19 | 0x1E | 0x1F => i += 1, // other escape codes: single byte (shortcut)
            _ => {
                // Visible UTF-8 text (every byte >= 0x20, so control codes never split a character).
                if let Some(blk) = blocks.last_mut() {
                    blk.2.push(b);
                }
                i += 1;
            }
        }
    }
    let decode = |v: &[u8]| String::from_utf8_lossy(v).trim().to_string();
    let title = blocks.iter().find(|b| b.0 == 0x01).map(|b| decode(&b.2)).unwrap_or_default();
    let items = if kind == Kind::Menu {
        blocks.iter().filter(|b| b.0 == 0x02).map(|b| Link { target: b.1, label: decode(&b.2) }).collect()
    } else {
        Vec::new()
    };
    let text = match kind {
        Kind::PlainText => blocks.iter().find(|b| b.0 == 0x03).map(|b| decode(&b.2)).unwrap_or_default(),
        Kind::List => blocks.iter().filter(|b| b.0 == 0x04).map(|b| decode(&b.2)).collect::<Vec<_>>().join("\n"),
        Kind::Menu | Kind::TitleOnly => String::new(),
    };
    (title, items, text)
}

/// A JML object wrapped in its MSC data group (header + CRC), for the test modulator and the demo.
pub fn group_bytes(obj: &Object) -> Vec<u8> {
    let otype = match obj.kind {
        Kind::Menu => 1u8,
        Kind::PlainText => 2,
        Kind::TitleOnly => 3,
        Kind::List => 4,
    };
    let mut jml = obj.id.to_be_bytes().to_vec();
    jml.push((otype << 5) | if obj.still { 0x10 } else { 0 });
    jml.extend([0x01]); // title block
    jml.extend(obj.title.bytes());
    for it in &obj.items {
        jml.push(0x02);
        jml.extend(it.target.to_be_bytes());
        jml.extend(it.label.bytes());
    }
    match obj.kind {
        Kind::PlainText => {
            jml.push(0x03);
            jml.extend(obj.text.bytes());
        }
        Kind::List => {
            for line in obj.text.split('\n') {
                jml.push(0x04);
                jml.extend(line.bytes());
            }
        }
        _ => {}
    }
    jml.push(0x00); // end
    let mut g = vec![0x40, 0x00]; // Ext 0, CRC 1, Segment 0, UserAccess 0, type 0 (JML object)
    g.extend(jml);
    g.extend(crate::fec::crc16(&g).to_be_bytes());
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trip a synthetic root menu (object 0x0000) with two link items, plus the linked plain-
    /// text message, through the decoder.
    #[test]
    fn root_menu_and_linked_text() {
        let menu = Object {
            id: 0,
            kind: Kind::Menu,
            still: true,
            title: "Sports — Germany".into(),
            items: vec![
                Link { target: 0x0010, label: "Bundesliga 32nd Round".into() },
                Link { target: 0x0011, label: "Regional League North".into() },
            ],
            text: String::new(),
        };
        let article = Object {
            id: 0x0010,
            kind: Kind::PlainText,
            still: false,
            title: "Germany tops EU report (17:13)".into(),
            items: vec![],
            text: "Research by Eurostat placed Germany top of the EU productivity league.".into(),
        };

        let mut j = Journaline::default();
        assert_eq!(j.group(&group_bytes(&menu)).as_ref(), Some(&menu));
        assert_eq!(j.group(&group_bytes(&menu)), None, "an unchanged repeat is not re-emitted");
        assert_eq!(j.group(&group_bytes(&article)).as_ref(), Some(&article));
        // The menu's links point at the article and its sibling.
        let got = j.group(&group_bytes(&menu)); // still no change
        assert_eq!(got, None);
        assert_eq!(menu.items[0].target, article.id);

        // A changed title is re-emitted.
        let mut menu2 = menu.clone();
        menu2.title = "Sports — Germany (live)".into();
        assert_eq!(j.group(&group_bytes(&menu2)).as_ref(), Some(&menu2));
    }

    /// A bad CRC, a non-Journaline data group, and an unknown object type are all rejected.
    #[test]
    fn rejects_bad_input() {
        let obj = Object {
            id: 5,
            kind: Kind::TitleOnly,
            still: false,
            title: "Home prices spiked 7 percent".into(),
            items: vec![],
            text: String::new(),
        };
        let mut j = Journaline::default();
        let mut g = group_bytes(&obj);
        let n = g.len();
        g[n - 1] ^= 1;
        assert_eq!(j.group(&g), None, "a bad CRC is dropped");

        let mut g = group_bytes(&obj);
        g[0] = 0x46; // data group type 6 = management data, skipped
        let c = crate::fec::crc16(&g[..g.len() - 2]);
        let n = g.len();
        g[n - 2..].copy_from_slice(&c.to_be_bytes());
        assert_eq!(j.group(&g), None);

        let mut g = group_bytes(&obj);
        g[4] = 0 << 5; // object type 0 is reserved
        let c = crate::fec::crc16(&g[..g.len() - 2]);
        let n = g.len();
        g[n - 2..].copy_from_slice(&c.to_be_bytes());
        assert_eq!(j.group(&g), None);
    }

    /// A list message with columns, and escape sequences stripped from the text.
    #[test]
    fn list_and_escapes() {
        // Title "Soccer", two result lines with a column break (0x05) and a data section (0x1A).
        let mut jml = vec![0x00u8, 0x00, (4u8 << 5)]; // id 0, type 4 (list)
        jml.push(0x01);
        jml.extend(b"Soccer");
        jml.push(0x04);
        jml.extend(b"TSV");
        jml.push(0x05); // column
        jml.extend(b"3:0");
        jml.push(0x1A); // data section start, length byte then (len+1) bytes
        jml.push(0x01);
        jml.extend([0xAB, 0xCD]); // 2 skipped payload bytes
        jml.push(0x04);
        jml.extend(b"Hertha");
        jml.push(0x05);
        jml.extend(b"3:6");
        jml.push(0x00);
        let mut g = vec![0x40u8, 0x00];
        g.extend(jml);
        g.extend(crate::fec::crc16(&g).to_be_bytes());

        let mut j = Journaline::default();
        let o = j.group(&g).expect("a list object");
        assert_eq!(o.kind, Kind::List);
        assert_eq!(o.title, "Soccer");
        assert_eq!(o.text, "TSV\t3:0\nHertha\t3:6");
    }
}
