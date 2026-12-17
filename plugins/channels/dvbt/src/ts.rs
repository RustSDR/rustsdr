//! MPEG transport stream (ITU-T H.222.0): packet headers, PSI sections (PAT, PMT) and the DVB
//! Service Description Table (EN 300 468), turned into a service list; and a filter that keeps
//! one service (with a PAT listing only it) for recording.

use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

pub const PACKET: usize = 188;
const PID_PAT: u16 = 0;
const PID_SDT: u16 = 0x11;

/// CRC-32/MPEG-2 (poly 0x04C11DB7, init all ones, no reflection): 0 over a whole section.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04C1_1DB7 } else { crc << 1 };
        }
    }
    crc
}

/// A long-form section: header, `body`, CRC.
pub fn section(table_id: u8, ext: u16, version: u8, body: &[u8]) -> Vec<u8> {
    let len = 5 + body.len() + 4;
    let mut s = vec![table_id, 0xB0 | (len >> 8) as u8 & 0x0F, len as u8, (ext >> 8) as u8, ext as u8, 0xC1 | (version & 31) << 1, 0, 0];
    s.extend_from_slice(body);
    let crc = crc32(&s);
    s.extend_from_slice(&crc.to_be_bytes());
    s
}

/// Packets carrying one section (pointer field 0, stuffed with 0xFF); `cc` is the PID's counter.
pub fn packetize(pid: u16, sec: &[u8], cc: &mut u8) -> Vec<[u8; PACKET]> {
    let mut out = Vec::new();
    let mut data = vec![0u8];
    data.extend_from_slice(sec);
    for (i, chunk) in data.chunks(PACKET - 4).enumerate() {
        let mut p = [0xFFu8; PACKET];
        p[0] = 0x47;
        p[1] = if i == 0 { 0x40 } else { 0 } | (pid >> 8) as u8 & 0x1F;
        p[2] = pid as u8;
        p[3] = 0x10 | (*cc & 15);
        *cc = cc.wrapping_add(1);
        p[4..4 + chunk.len()].copy_from_slice(chunk);
        out.push(p);
    }
    out
}

pub fn pid(p: &[u8]) -> u16 {
    ((p[1] as u16 & 0x1F) << 8) | p[2] as u16
}

/// Payload of a packet (after the adaptation field), and whether a unit starts in it.
fn payload(p: &[u8]) -> Option<(&[u8], bool)> {
    let afc = p[3] >> 4 & 3;
    if afc & 1 == 0 {
        return None;
    }
    let start = if afc & 2 != 0 { 5 + p[4] as usize } else { 4 };
    (start < PACKET).then(|| (&p[start..], p[1] & 0x40 != 0))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stream {
    pub pid: u16,
    pub stream_type: u8,
    pub codec: String,
    pub lang: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    pub id: u16,
    pub name: String,
    pub provider: String,
    pub service_type: u8,
    pub pmt_pid: u16,
    pub pcr_pid: u16,
    pub streams: Vec<Stream>,
}

impl Service {
    pub fn kind(&self) -> &'static str {
        match self.service_type {
            0x01 | 0x11 | 0x16 | 0x19 | 0x1F => "TV",
            0x02 | 0x0A => "Radio",
            0x0C => "Data",
            0 => "",
            _ => "Other",
        }
    }
    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "provider": self.provider, "type": self.kind(), "pmt_pid": self.pmt_pid,
            "streams": self.streams.iter().map(|s| json!({"pid": s.pid, "codec": s.codec, "lang": s.lang})).collect::<Vec<_>>(),
        })
    }
}

/// What a PMT elementary stream carries (H.222.0 table 2-34; DVB descriptors per TS 101 154 / EN 300 468).
fn codec(stream_type: u8, descriptors: &[(u8, &[u8])]) -> String {
    let has = |tag: u8| descriptors.iter().any(|d| d.0 == tag);
    match stream_type {
        0x01 => "MPEG-1 video",
        0x02 => "MPEG-2 video",
        0x03 | 0x04 => "MPEG audio (MP2)",
        0x0F => "AAC",
        0x11 => "HE-AAC (LATM)",
        0x1B => "H.264",
        0x24 => "HEVC",
        0x06 if has(0x6A) => "AC-3",
        0x06 if has(0x7A) => "E-AC-3",
        0x06 if has(0x7C) => "AAC",
        0x06 if has(0x56) => "Teletext",
        0x06 if has(0x59) => "Subtitles",
        0x05 | 0x0B | 0x0C | 0x0D => "Data",
        _ => "Other",
    }
    .to_string()
}

fn descriptors(mut d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut v = Vec::new();
    while d.len() >= 2 && d.len() >= 2 + d[1] as usize {
        v.push((d[0], &d[2..2 + d[1] as usize]));
        d = &d[2 + d[1] as usize..];
    }
    v
}

/// DVB text (EN 300 468 annex A). Latin-1 is used for the default table and ISO 8859 parts, which
/// is right for ASCII and close for Western European names.
// shortcut: ISO 6937 accents and non-Latin ISO 8859 parts come out as Latin-1; add their tables when a service name looks wrong.
pub fn dvb_text(b: &[u8]) -> String {
    let (b, utf8) = match b.first() {
        Some(0x15) => (&b[1..], true),
        Some(0x10) => (b.get(3..).unwrap_or(&[]), false),
        Some(&c) if c < 0x20 => (&b[1..], false),
        _ => (b, false),
    };
    let s = if utf8 { String::from_utf8_lossy(b).into_owned() } else { b.iter().map(|&c| c as char).collect() };
    s.chars().filter(|c| !matches!(*c as u32, 0x80..=0x9F) && !c.is_control()).collect::<String>().trim().to_string()
}

/// Reassembles sections from packets of one PID.
#[derive(Default)]
struct Sections {
    buf: Vec<u8>,
    started: bool,
}

impl Sections {
    fn push(&mut self, p: &[u8], out: &mut Vec<Vec<u8>>) {
        let Some((mut data, pusi)) = payload(p) else { return };
        if pusi {
            let ptr = data[0] as usize;
            if 1 + ptr > data.len() {
                self.started = false;
                return;
            }
            if self.started {
                self.buf.extend_from_slice(&data[1..1 + ptr]);
                self.take(out);
            }
            self.buf.clear();
            self.started = true;
            data = &data[1 + ptr..];
        } else if !self.started {
            return;
        }
        self.buf.extend_from_slice(data);
        self.take(out);
    }

    /// Moves every complete section out of the buffer.
    fn take(&mut self, out: &mut Vec<Vec<u8>>) {
        loop {
            if self.buf.len() < 3 || self.buf[0] == 0xFF {
                if self.buf.first() == Some(&0xFF) {
                    self.buf.clear();
                    self.started = false;
                }
                return;
            }
            let len = 3 + (((self.buf[1] as usize) & 0x0F) << 8 | self.buf[2] as usize);
            if self.buf.len() < len {
                return;
            }
            let s: Vec<u8> = self.buf.drain(..len).collect();
            if crc32(&s) == 0 {
                out.push(s);
            }
        }
    }
}

/// Builds the service list from PAT, PMTs and SDT.
#[derive(Default)]
pub struct Demux {
    sections: HashMap<u16, Sections>,
    /// program number → PMT PID.
    pat: BTreeMap<u16, u16>,
    pub services: BTreeMap<u16, Service>,
    pub ts_id: Option<u16>,
    /// Set when the service list changed; the caller clears it.
    pub changed: bool,
}

impl Demux {
    pub fn push(&mut self, p: &[u8]) {
        let pid = pid(p);
        if p[1] & 0x80 != 0 || !(pid == PID_PAT || pid == PID_SDT || self.pat.values().any(|&v| v == pid)) {
            return;
        }
        let mut secs = Vec::new();
        self.sections.entry(pid).or_default().push(p, &mut secs);
        for s in secs {
            self.section(&s);
        }
    }

    fn section(&mut self, s: &[u8]) {
        if s.len() < 12 {
            return;
        }
        let ext = u16::from_be_bytes([s[3], s[4]]);
        let body = &s[8..s.len() - 4];
        match s[0] {
            0x00 => {
                self.ts_id = Some(ext);
                for e in body.as_chunks::<4>().0 {
                    let (prog, pmt) = (u16::from_be_bytes([e[0], e[1]]), u16::from_be_bytes([e[2], e[3]]) & 0x1FFF);
                    if prog != 0 && self.pat.insert(prog, pmt) != Some(pmt) {
                        let sv = self.services.entry(prog).or_insert_with(|| Service { id: prog, ..Default::default() });
                        sv.pmt_pid = pmt;
                        self.changed = true;
                    }
                }
            }
            0x02 if body.len() >= 4 => {
                let pcr = u16::from_be_bytes([body[0], body[1]]) & 0x1FFF;
                let info = (u16::from_be_bytes([body[2], body[3]]) & 0x0FFF) as usize;
                let mut es = body.get(4 + info..).unwrap_or(&[]);
                let mut streams = Vec::new();
                while es.len() >= 5 {
                    let st = es[0];
                    let pid = u16::from_be_bytes([es[1], es[2]]) & 0x1FFF;
                    let n = (u16::from_be_bytes([es[3], es[4]]) & 0x0FFF) as usize;
                    let d = es.get(5..5 + n).unwrap_or(&[]);
                    let ds = descriptors(d);
                    let lang = ds.iter().find(|d| d.0 == 0x0A && d.1.len() >= 3).map(|d| String::from_utf8_lossy(&d.1[..3]).into_owned());
                    streams.push(Stream { pid, stream_type: st, codec: codec(st, &ds), lang });
                    es = es.get(5 + n..).unwrap_or(&[]);
                }
                let sv = self.services.entry(ext).or_insert_with(|| Service { id: ext, ..Default::default() });
                if sv.streams != streams || sv.pcr_pid != pcr {
                    (sv.streams, sv.pcr_pid) = (streams, pcr);
                    self.changed = true;
                }
            }
            0x42 if body.len() >= 3 => {
                let mut l = &body[3..];
                while l.len() >= 5 {
                    let id = u16::from_be_bytes([l[0], l[1]]);
                    let n = (u16::from_be_bytes([l[3], l[4]]) & 0x0FFF) as usize;
                    for (tag, d) in descriptors(l.get(5..5 + n).unwrap_or(&[])) {
                        if tag != 0x48 || d.len() < 3 {
                            continue;
                        }
                        let pl = d[1] as usize;
                        let provider = dvb_text(d.get(2..2 + pl).unwrap_or(&[]));
                        let nl = *d.get(2 + pl).unwrap_or(&0) as usize;
                        let name = dvb_text(d.get(3 + pl..3 + pl + nl).unwrap_or(&[]));
                        let sv = self.services.entry(id).or_insert_with(|| Service { id, ..Default::default() });
                        if sv.name != name || sv.provider != provider || sv.service_type != d[0] {
                            (sv.name, sv.provider, sv.service_type) = (name, provider, d[0]);
                            self.changed = true;
                        }
                    }
                    l = l.get(5 + n..).unwrap_or(&[]);
                }
            }
            _ => {}
        }
    }
}

/// Keeps one service's packets and replaces the PAT by one that lists only it.
pub struct ServiceFilter {
    pub service: u16,
    cc: u8,
}

impl ServiceFilter {
    pub fn new(service: u16) -> Self {
        Self { service, cc: 0 }
    }

    /// Packets to write for `p` (none, the packet itself, or a new PAT in place of the old one).
    pub fn filter(&mut self, p: &[u8; PACKET], demux: &Demux) -> Vec<[u8; PACKET]> {
        let Some(sv) = demux.services.get(&self.service).filter(|s| s.pmt_pid != 0) else { return Vec::new() };
        let pid = pid(p);
        if pid == PID_PAT {
            if p[1] & 0x40 == 0 {
                return Vec::new();
            }
            let mut body = self.service.to_be_bytes().to_vec();
            body.extend_from_slice(&(0xE000 | sv.pmt_pid).to_be_bytes());
            let sec = section(0x00, demux.ts_id.unwrap_or(1), 0, &body);
            return packetize(PID_PAT, &sec, &mut self.cc);
        }
        let keep = pid == sv.pmt_pid || pid == sv.pcr_pid || pid == PID_SDT || sv.streams.iter().any(|s| s.pid == pid);
        if keep { vec![*p] } else { Vec::new() }
    }
}

/// PAT, PMT and SDT packets for a stream with these services: (service id, name, video PID,
/// audio PID). The PMT of service `id` is on PID 0x100 + id. For tests and the synthesiser.
pub fn psi(ts_id: u16, services: &[(u16, &str, u16, u16)], cc: &mut [u8; 3]) -> Vec<[u8; PACKET]> {
    let mut out = Vec::new();
    let pat: Vec<u8> = services.iter().flat_map(|s| [(s.0 >> 8) as u8, s.0 as u8, 0xE0 | ((0x100 + s.0) >> 8) as u8, (0x100 + s.0) as u8]).collect();
    out.extend(packetize(PID_PAT, &section(0x00, ts_id, 0, &pat), &mut cc[0]));
    for &(id, _, v, a) in services {
        let mut b = vec![0xE0 | (v >> 8) as u8, v as u8, 0xF0, 0];
        b.extend([0x1B, 0xE0 | (v >> 8) as u8, v as u8, 0xF0, 0]);
        b.extend([0x03, 0xE0 | (a >> 8) as u8, a as u8, 0xF0, 5, 0x0A, 3, b'd', b'a', b'n']);
        out.extend(packetize(0x100 + id, &section(0x02, id, 0, &b), &mut cc[1]));
    }
    let mut sdt = vec![0x20, 0x85, 0xFF];
    for &(id, name, _, _) in services {
        let prov = b"RustSDR";
        let mut d = vec![0x48, (3 + prov.len() + name.len()) as u8, 0x01, prov.len() as u8];
        d.extend_from_slice(prov);
        d.push(name.len() as u8);
        d.extend_from_slice(name.as_bytes());
        sdt.extend([(id >> 8) as u8, id as u8, 0xFC, 0x80 | (d.len() >> 8) as u8, d.len() as u8]);
        sdt.extend(d);
    }
    out.extend(packetize(PID_SDT, &section(0x42, ts_id, 0, &sdt), &mut cc[2]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_check_value() {
        // CRC-32/MPEG-2 of "123456789".
        assert_eq!(crc32(b"123456789"), 0x0376_E6E7);
    }

    #[test]
    fn services_from_psi_and_filter() {
        let mut cc = [0; 3];
        let pk = psi(0x1234, &[(1, "DR1", 0x111, 0x112), (2, "TV 2 Danmark", 0x211, 0x212)], &mut cc);
        let mut d = Demux::default();
        // PAT first, then PMTs (only listened to once the PAT names them), then SDT.
        for p in pk.iter().chain(pk.iter()) {
            d.push(p);
        }
        assert_eq!(d.ts_id, Some(0x1234));
        let s = &d.services[&2];
        assert_eq!((s.name.as_str(), s.provider.as_str(), s.kind(), s.pmt_pid), ("TV 2 Danmark", "RustSDR", "TV", 0x102));
        assert_eq!(s.streams.iter().map(|x| (x.pid, x.codec.as_str(), x.lang.as_deref())).collect::<Vec<_>>(), [(0x211, "H.264", None), (0x212, "MPEG audio (MP2)", Some("dan"))]);
        let mut f = ServiceFilter::new(2);
        let mut video = [0xFFu8; PACKET];
        video[..4].copy_from_slice(&[0x47, 0x02, 0x11, 0x10]);
        let mut other = video;
        (other[1], other[2]) = (0x01, 0x12);
        assert_eq!(f.filter(&video, &d).len(), 1);
        assert!(f.filter(&other, &d).is_empty());
        // The new PAT lists only service 2.
        let pat = f.filter(&pk[0], &d);
        let mut d2 = Demux::default();
        d2.push(&pat[0]);
        assert_eq!(d2.services.keys().copied().collect::<Vec<_>>(), [2]);
        assert_eq!(dvb_text(b"\x15Gr\xc3\xb8n"), "Grøn");
        assert_eq!(dvb_text(b"DR\x86 K\x87"), "DR K");
    }
}
