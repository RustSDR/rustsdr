//! MOT slideshow (EN 300 401 §5.3.3 data groups; EN 301 234 MOT; TS 101 499 SlideShow): MSC data
//! groups from X-PAD → segments per transport id → header + body → a JPEG or PNG slide with its
//! name. Header mode for the slideshow (each picture is one header and one body); scrambled bodies
//! are not handled. A slide whose TriggerTime is in the future waits for it ([`Mot::due`]).
//! See docs/specs/dab.md "MOT slideshow".
//!
//! [`Directory`] is MOT directory mode (EN 301 234 §7.2), as SPI uses it: a directory (data group
//! type 6) lists every object's header, and bodies (type 4) are matched to it by transport id. Ported
//! from SDRangel `modemdr/mot.cpp` `MOTDirectoryDecoder` (GPL-3.0-or-later, © Jon Beniston, M7RCE).
// shortcut: compressed directories (type 7) and gzip bodies are dropped; add a deflate decoder
// if stations send them.

use crate::fec::crc_ok;
use crate::fic::text;
use std::collections::{BTreeMap, VecDeque};

/// Largest picture kept (TS 101 499 allows 50 kB; some stations send more).
const MAX_BODY: usize = 256 * 1024;
/// Objects collected at once, and finished transport ids remembered (so repeats are not re-shown).
const OBJECTS: usize = 4;
const DONE: usize = 16;

/// A finished picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Slide {
    pub name: String,
    pub mime: &'static str,
    pub data: Vec<u8>,
    /// TriggerTime, UTC seconds; `None` = show at once.
    pub trigger: Option<i64>,
}

/// Slides kept waiting for their TriggerTime (the newest).
const HELD: usize = 4;

#[derive(Default)]
struct Segs {
    parts: BTreeMap<u16, Vec<u8>>,
    last: Option<u16>,
}

impl Segs {
    fn put(&mut self, n: u16, last: bool, d: &[u8]) {
        self.parts.entry(n).or_insert_with(|| d.to_vec());
        if last {
            self.last = Some(n);
        }
    }

    /// All segments 0..=last, joined.
    fn whole(&self) -> Option<Vec<u8>> {
        let n = self.last?;
        (0..=n).map(|k| self.parts.get(&k)).collect::<Option<Vec<_>>>().map(|v| v.into_iter().flatten().copied().collect())
    }
}

#[derive(Default)]
struct Obj {
    tid: u16,
    header: Segs,
    body: Segs,
}

#[derive(Default)]
pub struct Mot {
    objs: VecDeque<Obj>,
    done: VecDeque<u16>,
    held: Vec<Slide>,
}

/// What a MOT header says about its body.
struct Header {
    body_size: usize,
    header_size: usize,
    content: (u8, u16),
    name: String,
    /// Every header extension parameter, by id.
    params: BTreeMap<u8, Vec<u8>>,
}

fn parse_header(h: &[u8]) -> Option<Header> {
    let core = h.get(..7)?;
    let body_size = (u32::from_be_bytes([core[0], core[1], core[2], core[3]]) >> 4) as usize;
    let header_size = (((core[3] & 0x0F) as usize) << 9) | ((core[4] as usize) << 1) | (core[5] >> 7) as usize;
    let content = ((core[5] >> 1) & 0x3F, (((core[5] & 1) as u16) << 8) | core[6] as u16);
    let ext = h.get(7..header_size)?;
    let (mut i, mut name, mut params) = (0, String::new(), BTreeMap::new());
    while i < ext.len() {
        let (pli, id) = (ext[i] >> 6, ext[i] & 0x3F);
        i += 1;
        let len = match pli {
            0 => 0,
            1 => 1,
            2 => 4,
            _ => {
                let b = *ext.get(i)?;
                i += 1;
                if b & 0x80 == 0 {
                    (b & 0x7F) as usize
                } else {
                    i += 1;
                    (((b & 0x7F) as usize) << 8) | *ext.get(i - 1)? as usize
                }
            }
        };
        let d = ext.get(i..i + len)?;
        if id == 0x0C && !d.is_empty() {
            name = text(d[0] >> 4, &d[1..]);
        }
        params.insert(id, d.to_vec());
        i += len;
    }
    Some(Header { body_size, header_size, content, name, params })
}

/// One MOT segment of an MSC data group of a type in `kinds`: (type, last, number, transport id, data).
fn segment(g: &[u8], kinds: &[u8]) -> Option<(u8, bool, u16, u16, Vec<u8>)> {
    let (b0, len) = (*g.first()?, g.len());
    let (ext, crc, seg, ua, kind) = (b0 & 0x80 != 0, b0 & 0x40 != 0, b0 & 0x20 != 0, b0 & 0x10 != 0, b0 & 15);
    if !(seg && ua && kinds.contains(&kind)) || len < 4 || (crc && !crc_ok(g)) {
        return None;
    }
    let g = &g[..len - if crc { 2 } else { 0 }];
    let mut i = 2 + if ext { 2 } else { 0 };
    let s = u16::from_be_bytes([*g.get(i)?, *g.get(i + 1)?]);
    i += 2;
    let u = *g.get(i)?;
    let (has_tid, ulen) = (u & 0x10 != 0, (u & 15) as usize);
    if !has_tid || ulen < 2 {
        return None;
    }
    let tid = u16::from_be_bytes([*g.get(i + 1)?, *g.get(i + 2)?]);
    i += 1 + ulen;
    let size = (u16::from_be_bytes([*g.get(i)?, *g.get(i + 1)?]) & 0x1FFF) as usize;
    let data = g.get(i + 2..i + 2 + size)?;
    Some((kind, s & 0x8000 != 0, s & 0x7FFF, tid, data.to_vec()))
}

/// JPEG or PNG, by the content type or else by the file's own signature.
fn mime(content: Option<(u8, u16)>, data: &[u8]) -> Option<&'static str> {
    match content {
        Some((2, 1)) => Some("image/jpeg"),
        Some((2, 3)) => Some("image/png"),
        _ if data.starts_with(&[0xFF, 0xD8]) => Some("image/jpeg"),
        _ if data.starts_with(&[0x89, b'P', b'N', b'G']) => Some("image/png"),
        _ => None,
    }
}

impl Mot {
    /// One MSC data group from X-PAD; a slide when it completes one.
    pub fn group(&mut self, g: &[u8]) -> Option<Slide> {
        let (kind, last, n, tid, data) = segment(g, &[3, 4])?;
        let data = &data[..];
        if self.done.contains(&tid) {
            return None;
        }
        if !self.objs.iter().any(|o| o.tid == tid) {
            if self.objs.len() == OBJECTS {
                self.objs.pop_front();
            }
            self.objs.push_back(Obj { tid, ..Default::default() });
        }
        let o = self.objs.iter_mut().find(|o| o.tid == tid)?;
        let set = if kind == 3 { &mut o.header } else { &mut o.body };
        set.put(n, last, data);
        let body = o.body.whole()?;
        // Header mode: wait for the header; one that does not parse still lets a plain JPEG/PNG through.
        let header = parse_header(&o.header.whole()?);
        if body.len() > MAX_BODY || header.as_ref().is_some_and(|h| h.body_size != body.len()) {
            self.forget(tid);
            return None;
        }
        let mime = mime(header.as_ref().map(|h| h.content), &body);
        self.forget(tid);
        // TriggerTime (EN 301 234): validity flag, then the SPI time layout; flag 0 means now.
        let trigger = header.as_ref().and_then(|h| h.params.get(&0x05)).filter(|t| t.first().is_some_and(|b| b & 0x80 != 0));
        let trigger = trigger.and_then(|t| crate::spi::time(t));
        Some(Slide { name: header.map(|h| h.name).unwrap_or_default(), mime: mime?, data: body, trigger })
    }

    /// The slides to show at `now` (UTC seconds; `None` when the ensemble sends no time): those of
    /// `new` whose TriggerTime is not in the future, and held ones whose time has come. The rest wait.
    pub fn due(&mut self, new: Vec<Slide>, now: Option<i64>) -> Vec<Slide> {
        self.held.extend(new);
        let (due, wait): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.held).into_iter().partition(|s| s.trigger.zip(now).is_none_or(|(t, n)| t <= n));
        self.held = wait;
        if self.held.len() > HELD {
            self.held.drain(..self.held.len() - HELD);
        }
        due
    }

    fn forget(&mut self, tid: u16) {
        self.objs.retain(|o| o.tid != tid);
        if self.done.len() == DONE {
            self.done.pop_front();
        }
        self.done.push_back(tid);
    }
}

/// A file of an MOT directory.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub tid: u16,
    pub content: (u8, u16),
    /// Header parameters, by id (the application's own are 0x25 and up).
    pub params: BTreeMap<u8, Vec<u8>>,
    pub data: Vec<u8>,
}

/// The listing of one directory entry, without its body.
struct Entry {
    name: String,
    content: (u8, u16),
    params: BTreeMap<u8, Vec<u8>>,
    body_size: usize,
}

/// Bodies being collected at once, and the most bytes kept in files (broadcast data is untrusted).
const BODIES: usize = 64;
const MAX_FILES_BYTES: usize = 8 * 1024 * 1024;

/// MOT directory mode: the files of the current directory received so far, by ContentName.
#[derive(Default)]
pub struct Directory {
    dir: Option<(u16, Segs)>,
    dir_tid: Option<u16>,
    entries: BTreeMap<u16, Entry>,
    bodies: BTreeMap<u16, Segs>,
    pub files: BTreeMap<String, File>,
}

impl Directory {
    /// One MSC data group; true when a file arrived or the directory changed.
    pub fn group(&mut self, g: &[u8]) -> bool {
        let Some((kind, last, n, tid, data)) = segment(g, &[4, 6]) else {
            return false;
        };
        if kind == 6 {
            if self.dir_tid == Some(tid) {
                return false; // a repeat of the current directory
            }
            if self.dir.as_ref().is_none_or(|d| d.0 != tid) {
                self.dir = Some((tid, Segs::default()));
            }
            let (_, segs) = self.dir.as_mut().expect("set above");
            segs.put(n, last, &data);
            let Some(whole) = segs.whole() else { return false };
            self.dir = None;
            return self.apply(tid, &whole);
        }
        if self.files.values().any(|f| f.tid == tid) {
            return false;
        }
        if !self.bodies.contains_key(&tid) && self.bodies.len() >= BODIES {
            self.bodies.pop_first();
        }
        let b = self.bodies.entry(tid).or_default();
        b.put(n, last, &data);
        b.whole().is_some() && self.file(tid)
    }

    /// Files a complete body if the directory lists it.
    fn file(&mut self, tid: u16) -> bool {
        let (Some(e), Some(body)) = (self.entries.get(&tid), self.bodies.get(&tid).and_then(Segs::whole)) else {
            return false;
        };
        self.bodies.remove(&tid);
        let used: usize = self.files.values().map(|f| f.data.len()).sum();
        // Scrambled (CAInfo) and compressed (CompressionType) objects are not decoded.
        if body.len() != e.body_size
            || e.params.contains_key(&0x23)
            || e.params.get(&0x11).is_some_and(|c| c.first() != Some(&0))
            || e.name.is_empty()
            || used + body.len() > MAX_FILES_BYTES
        {
            return false;
        }
        let f = File { tid, content: e.content, params: e.params.clone(), data: body };
        self.files.insert(e.name.clone(), f);
        true
    }

    /// A complete directory (EN 301 234 §7.2.3): size, objects, carousel period, segment size and
    /// the extension, then per object its transport id and header.
    fn apply(&mut self, tid: u16, d: &[u8]) -> bool {
        if d.len() < 13 || d[0] & 0xC0 != 0 {
            return false;
        }
        let size = (u32::from_be_bytes([d[0] & 0x3F, d[1], d[2], d[3]]) as usize).min(d.len());
        let objects = u16::from_be_bytes([d[4], d[5]]) as usize;
        let mut i = 13 + u16::from_be_bytes([d[11], d[12]]) as usize;
        let mut entries = BTreeMap::new();
        for _ in 0..objects {
            let Some(h) = d.get(i + 2..size).and_then(parse_header) else {
                return false;
            };
            let name = h.name.trim_start_matches('/').to_string();
            entries.insert(
                u16::from_be_bytes([d[i], d[i + 1]]),
                Entry { name, content: h.content, params: h.params, body_size: h.body_size },
            );
            i += 2 + h.header_size;
        }
        self.dir_tid = Some(tid);
        // Files the new directory no longer lists are gone; a new version replaces one on arrival.
        self.files.retain(|name, f| entries.get(&f.tid).is_some_and(|e| &e.name == name));
        self.entries = entries;
        let waiting: Vec<u16> = self.bodies.keys().copied().collect();
        for t in waiting {
            self.file(t);
        }
        true
    }
}

/// MOT data groups (MSC data group format) for a picture in header mode, segments of `seg` bytes:
/// the header group(s) first, then the body. For the test modulator and the demo.
pub fn groups(tid: u16, name: &str, png: bool, body: &[u8], seg: usize) -> Vec<Vec<u8>> {
    let mut ext = vec![0xC0 | 0x0C, (name.len() + 1) as u8, 4 << 4];
    ext.extend(name.bytes());
    ext.extend([0x80 | 0x05, 0, 0, 0, 0]); // TriggerTime: now
    let hsize = 7 + ext.len();
    let core = ((body.len() as u64) << 28) | ((hsize as u64) << 15) | (2 << 9) | if png { 3 } else { 1 };
    let mut header = core.to_be_bytes()[1..].to_vec();
    header.extend(ext);
    let mut out = Vec::new();
    for (kind, data) in [(3u8, &header[..]), (4, body)] {
        let parts: Vec<&[u8]> = data.chunks(seg).collect();
        for (n, part) in parts.iter().enumerate() {
            let last = n + 1 == parts.len();
            let mut g = vec![0x70 | kind, 0];
            g.extend(((last as u16) << 15 | n as u16).to_be_bytes());
            g.extend([0x12]);
            g.extend(tid.to_be_bytes());
            g.extend((part.len() as u16).to_be_bytes());
            g.extend_from_slice(part);
            let c = crate::fec::crc16(&g);
            g.extend(c.to_be_bytes());
            out.push(g);
        }
    }
    out
}

/// A file for [`directory_groups`]: name, content type, extra header parameters, body.
pub type DirFile<'a> = (&'a str, (u8, u16), Vec<(u8, Vec<u8>)>, &'a [u8]);

/// MOT data groups for a directory listing `files` (name, content type, extra parameters, body)
/// and the bodies, in segments of `seg` bytes, with transport ids from 1 (the directory's is 0).
/// For tests and the demo.
pub fn directory_groups(files: &[DirFile], seg: usize) -> Vec<Vec<u8>> {
    let mut entries = Vec::new();
    for (k, (name, (ty, sub), params, body)) in files.iter().enumerate() {
        let mut ext = vec![0xC0 | 0x0C, (name.len() + 1) as u8, 0];
        ext.extend(name.bytes());
        for (id, v) in params {
            ext.extend([0xC0 | id, v.len() as u8]);
            ext.extend(v);
        }
        let core = ((body.len() as u64) << 28) | (((7 + ext.len()) as u64) << 15) | ((*ty as u64) << 9) | *sub as u64;
        entries.extend((k as u16 + 1).to_be_bytes());
        entries.extend(&core.to_be_bytes()[1..]);
        entries.extend(ext);
    }
    let mut dir = (13 + entries.len() as u32).to_be_bytes().to_vec();
    dir.extend((files.len() as u16).to_be_bytes());
    dir.extend([0, 0, 10, 0, 0, 0, 0]); // carousel period 1 s, segment size, no extension
    dir.extend(entries);
    let mut out = Vec::new();
    let objects = std::iter::once((6u8, 0u16, &dir[..])).chain(files.iter().enumerate().map(|(k, f)| (4, k as u16 + 1, f.3)));
    for (kind, tid, data) in objects {
        let parts: Vec<&[u8]> = data.chunks(seg).collect();
        for (n, part) in parts.iter().enumerate() {
            let mut g = vec![0x70 | kind, 0];
            g.extend((((n + 1 == parts.len()) as u16) << 15 | n as u16).to_be_bytes());
            g.push(0x12);
            g.extend(tid.to_be_bytes());
            g.extend((part.len() as u16).to_be_bytes());
            g.extend_from_slice(part);
            let c = crate::fec::crc16(&g);
            g.extend(c.to_be_bytes());
            out.push(g);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory with two files, bodies before and after it, a repeat, and a new directory that
    /// drops one file.
    #[test]
    fn directory_mode() {
        let g = directory_groups(
            &[
                ("/a.bin", (7, 1), vec![(0x27, vec![0x00, 0xD2, 0x01])], b"first body"),
                ("b.png", (2, 3), vec![], &[9u8; 100]),
            ],
            40,
        );
        // The directory's segments, then the bodies: 1 + 3 segments.
        let (dir, bodies) = g.split_at(g.len() - 4);
        let mut d = Directory::default();
        assert!(!d.group(&bodies[0]), "a body before its directory waits");
        let changed: Vec<bool> = dir.iter().map(|x| d.group(x)).collect();
        assert_eq!(changed.last(), Some(&true));
        assert_eq!(d.files["a.bin"].data, b"first body");
        assert_eq!(d.files["a.bin"].content, (7, 1));
        assert_eq!(d.files["a.bin"].params[&0x27], [0x00, 0xD2, 0x01]);
        assert!(bodies[1..].iter().any(|x| d.group(x)));
        assert_eq!(d.files["b.png"].data.len(), 100);
        assert!(!d.group(&bodies[0]), "a repeat changes nothing");
        assert!(!d.group(&dir[0]), "nor does the same directory");
        let g2 = directory_groups(&[("a.bin", (7, 1), vec![], b"first body")], 200);
        // A new directory (another transport id) that lists only a.bin.
        let mut new_dir = g2[0].clone();
        new_dir[6] = 9; // directory transport id 0x0009
        let n = new_dir.len();
        let c = crate::fec::crc16(&new_dir[..n - 2]);
        new_dir[n - 2..].copy_from_slice(&c.to_be_bytes());
        assert!(d.group(&new_dir));
        assert_eq!(d.files.keys().collect::<Vec<_>>(), ["a.bin"]);
    }

    /// The worked example in docs/specs/dab.md: body "ABCDE" (transport id 0x1234) and its header
    /// (JPEG, "a.jpg", trigger now).
    #[test]
    fn spec_example_bytes() {
        let body = [0x74, 0x00, 0x80, 0x00, 0x12, 0x12, 0x34, 0x00, 0x05, 0x41, 0x42, 0x43, 0x44, 0x45, 0x01, 0x7A];
        let g = groups(0x1234, "a.jpg", false, b"ABCDE", 64);
        assert_eq!(g[1], body);
        assert_eq!(g[0].len(), 31);
        assert_eq!(&g[0][..9], &[0x73, 0x00, 0x80, 0x00, 0x12, 0x12, 0x34, 0x00, 0x14]);
        assert_eq!(&g[0][9..16], &[0x00, 0x00, 0x00, 0x50, 0x0A, 0x04, 0x01]);
        assert_eq!(&g[0][29..], &[0xDD, 0xDB]);
        let mut m = Mot::default();
        assert_eq!(m.group(&g[0]), None);
        let s = m.group(&g[1]).expect("a slide");
        assert_eq!((s.name.as_str(), s.mime, &s.data[..]), ("a.jpg", "image/jpeg", &b"ABCDE"[..]));
        assert_eq!(m.group(&g[1]), None, "a repeat is not shown again");
    }

    /// Segments in any order, with repeats, and a body before its header.
    #[test]
    fn segments_reassemble_in_any_order() {
        let pic: Vec<u8> = [&[0x89, b'P', b'N', b'G'][..], &[7u8; 300]].concat();
        let mut g = groups(9, "logo.png", true, &pic, 64);
        g.reverse();
        g.push(g[0].clone());
        let mut m = Mot::default();
        let slides: Vec<Slide> = g.iter().filter_map(|x| m.group(x)).collect();
        assert_eq!(slides.len(), 1);
        assert_eq!((slides[0].name.as_str(), slides[0].mime, slides[0].data.len()), ("logo.png", "image/png", 304));
        // A body without its header is not shown yet.
        let g = groups(11, "late.png", true, &pic, 64);
        let mut m = Mot::default();
        assert!(g.iter().skip(1).all(|x| m.group(x).is_none()));
        assert_eq!(m.group(&g[0]).map(|s| s.name), Some("late.png".into()));
        let mut bad = groups(10, "x.jpg", false, b"\xFF\xD8abc", 64);
        bad[1][10] ^= 1;
        let mut m = Mot::default();
        assert!(bad.iter().all(|x| m.group(x).is_none()), "a bad CRC is dropped");
    }

    /// A slide in its own packet-mode sub-channel: MOT data groups split into packets, the packets'
    /// CRC checked, the groups joined again and the picture put together; a packet with a bad CRC
    /// loses its data group.
    #[test]
    fn slideshow_in_packet_mode() {
        let pic: Vec<u8> = [&[0xFF, 0xD8][..], &[5u8; 400]].concat();
        let mut cont = 0;
        let stream: Vec<u8> = groups(3, "news.jpg", false, &pic, 120)
            .iter()
            .flat_map(|g| crate::msc::packets(0x2A, g, 48, &mut cont))
            .collect();
        let (mut p, mut m) = (crate::msc::Packets::new(0x2A), Mot::default());
        let slides: Vec<Slide> = stream.chunks(96).flat_map(|lf| p.frame(lf)).filter_map(|g| m.group(&g)).collect();
        assert_eq!(slides.len(), 1);
        assert_eq!((slides[0].name.as_str(), slides[0].data.len(), slides[0].trigger), ("news.jpg", 402, None));
        let mut bad = stream.clone();
        bad[stream.len() - 30] ^= 0x10; // inside the last packet
        let (mut p, mut m) = (crate::msc::Packets::new(0x2A), Mot::default());
        assert!(bad.chunks(96).flat_map(|lf| p.frame(lf)).all(|g| m.group(&g).is_none()));
    }

    /// A TriggerTime in the future holds the slide until the ensemble time reaches it.
    #[test]
    fn trigger_time_holds_a_slide() {
        let at = 1_677_328_200; // 12:30 UTC, MJD 60000
        let mut g = groups(4, "later.png", true, &[0x89, b'P', b'N', b'G', 1, 2], 64);
        // TriggerTime is the header's last parameter: validity 1, MJD, UTC flag 0, hours, minutes.
        let v = 1u32 << 31 | 60_000 << 14 | 12 << 6 | 30;
        let n = g[0].len();
        g[0][n - 6..n - 2].copy_from_slice(&v.to_be_bytes());
        let c = crate::fec::crc16(&g[0][..n - 2]);
        g[0][n - 2..].copy_from_slice(&c.to_be_bytes());
        let mut m = Mot::default();
        let new: Vec<Slide> = g.iter().filter_map(|x| m.group(x)).collect();
        assert_eq!(new[0].trigger, Some(at));
        assert!(m.due(new, Some(at - 60)).is_empty(), "held before its time");
        assert!(m.due(vec![], Some(at - 1)).is_empty());
        assert_eq!(m.due(vec![], Some(at)).len(), 1, "shown at its time");
        assert!(m.due(vec![], Some(at + 60)).is_empty(), "and only once");
        // Without an ensemble time a slide shows at once.
        let mut m = Mot::default();
        let new: Vec<Slide> = g.iter().filter_map(|x| m.group(x)).collect();
        assert_eq!(m.due(new, None).len(), 1);
    }
}
