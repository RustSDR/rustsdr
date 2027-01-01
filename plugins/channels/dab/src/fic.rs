//! Fast Information Channel: FIB check and FIG parsing into the ensemble's service list
//! (EN 300 401 §5.2, §6.2.1, §6.3.1, §6.4.1, §8.1.13–14), and FIB building for the test modulator.
//! Also packet-mode components and user applications (FIG 0/3, 0/8, 0/13), the time (0/10),
//! announcements (0/18, 0/19) and service following (0/6, 0/21, 0/24), kept as data for the view.
//!
//! FIG 0/3, 0/6, 0/8, 0/10, 0/13, 0/18, 0/19, 0/21 and 0/24 ported from SDRangel
//! `modemdab/dabensemble.cpp` (GPL-3.0-or-later, © Jon Beniston, M7RCE).

use crate::fec::{Protection, crc_ok, crc16};
use crate::tables::EBU_LATIN;
use std::collections::BTreeMap;

/// ASCTy of DAB+ audio (TS 101 756 table 2a); 0 is MPEG Layer II.
pub const ASCTY_DAB_PLUS: u8 = 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subchannel {
    pub id: u8,
    pub start: u16,
    pub prot: Protection,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Service {
    pub sid: u32,
    pub label: String,
    /// Primary audio component: sub-channel and ASCTy.
    pub audio: Option<(u8, u8)>,
}

/// A packet-mode service component (FIG 0/3): sub-channel, packet address, data groups used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketComponent {
    pub subch: u8,
    pub address: u16,
    pub data_groups: bool,
}

/// A linkage set (FIG 0/6): services that carry the same programme elsewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Linkage {
    pub lsn: u16,
    pub active: bool,
    pub hard: bool,
    pub international: bool,
    pub key: u32,
    pub ids: Vec<u32>,
}

/// Announcement types (EN 300 401 table 14), by flag bit.
pub const ANNOUNCEMENTS: [&str; 11] = [
    "Alarm",
    "Road traffic",
    "Transport",
    "Warning",
    "News",
    "Weather",
    "Event",
    "Special event",
    "Programme information",
    "Sport",
    "Finance",
];

/// Names of the announcement flags set in `flags`.
pub fn announcement_names(flags: u16) -> Vec<&'static str> {
    (0..ANNOUNCEMENTS.len())
        .filter(|b| flags & (1 << b) != 0)
        .map(|b| ANNOUNCEMENTS[b])
        .collect()
}

/// User application types of the slideshow, SPI and Journaline (TS 101 756 table 16).
pub const UA_SLIDESHOW: u16 = 2;
pub const UA_SPI: u16 = 7;
pub const UA_JOURNALINE: u16 = 0x44A;

/// A short name for a user application type (TS 101 756 table 16).
pub fn app_name(ty: u16) -> String {
    match ty {
        2 => "Slideshow".into(),
        3 => "Broadcast Website".into(),
        4 => "TPEG".into(),
        5 => "DGPS".into(),
        6 => "TMC".into(),
        7 => "SPI (programme guide)".into(),
        8 => "DAB Java".into(),
        9 => "DMB".into(),
        UA_JOURNALINE => "Journaline".into(),
        t => format!("application 0x{t:03X}"),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ensemble {
    pub eid: Option<u16>,
    pub label: String,
    pub subchannels: BTreeMap<u8, Subchannel>,
    /// In order of first appearance.
    pub services: Vec<Service>,
    /// Packet-mode components of each service (FIG 0/2 TMId 3): (SId, SCId, primary).
    pub packet_services: Vec<(u32, u16, bool)>,
    /// FIG 0/3, by SCId.
    pub packets: BTreeMap<u16, PacketComponent>,
    /// FIG 0/8, by (SId, SCIdS): `Ok(SubChId)` (short form) or `Err(SCId)` (long form).
    pub globals: BTreeMap<(u32, u8), std::result::Result<u8, u16>>,
    /// FIG 0/13 user application types, by (SId, SCIdS).
    pub apps: BTreeMap<(u32, u8), Vec<u16>>,
    /// FIG 0/10: UTC, seconds since 1970.
    pub time: Option<i64>,
    /// FIG 0/18: announcement types each service supports (flags) and its clusters.
    pub announce_support: BTreeMap<u32, (u16, Vec<u8>)>,
    /// FIG 0/19: announcements on now, by cluster: (flags, sub-channel).
    pub announcements: BTreeMap<u8, (u16, u8)>,
    /// FIG 0/6, by (P/D, S/H, ILS, LSN).
    pub links: BTreeMap<(bool, bool, bool, u16), Linkage>,
    /// FIG 0/21 frequency lists, by (other ensemble, R&M, id): Hz.
    pub frequencies: BTreeMap<(bool, u8, u32), Vec<u64>>,
    /// FIG 0/24: other ensembles that carry a service, by SId.
    pub other_ensembles: BTreeMap<u32, Vec<u16>>,
}

impl Ensemble {
    fn service(&mut self, sid: u32) -> &mut Service {
        if let Some(i) = self.services.iter().position(|s| s.sid == sid) {
            return &mut self.services[i];
        }
        self.services.push(Service {
            sid,
            ..Default::default()
        });
        self.services.last_mut().unwrap()
    }

    /// Takes one 32-byte FIB; false when its CRC fails.
    pub fn fib(&mut self, fib: &[u8]) -> bool {
        if fib.len() != 32 || !crc_ok(fib) {
            return false;
        }
        let mut d = &fib[..30];
        while let Some((&h, rest)) = d.split_first() {
            if h == 0xFF {
                break;
            }
            let (ty, len) = (h >> 5, (h & 31) as usize);
            if len == 0 || len > rest.len() {
                break;
            }
            let (body, next) = rest.split_at(len);
            match ty {
                0 => self.fig0(body),
                1 => self.fig1(body),
                _ => {}
            }
            d = next;
        }
        true
    }

    fn fig0(&mut self, b: &[u8]) {
        let (cn, oe, pd, ext) = (b[0] >> 7, b[0] & 0x40 != 0, (b[0] >> 5) & 1, b[0] & 31);
        let d = &b[1..];
        match ext {
            3 if cn == 0 => self.fig0_3(d),
            6 => self.fig0_6(d, cn != 0, pd != 0),
            8 if cn == 0 => self.fig0_8(d, pd != 0),
            10 => self.fig0_10(d),
            13 if cn == 0 => self.fig0_13(d, pd != 0),
            18 if !oe => self.fig0_18(d),
            19 if !oe => self.fig0_19(d),
            21 => self.fig0_21(d, cn != 0, oe),
            24 => self.fig0_24(d, cn != 0, pd != 0),
            0 if d.len() >= 2 => self.eid = Some(u16::from_be_bytes([d[0], d[1]])),
            1 if cn == 0 => {
                let mut d = d;
                while d.len() >= 3 {
                    let id = d[0] >> 2;
                    let start = ((d[0] as u16 & 3) << 8) | d[1] as u16;
                    let (prot, n) = if d[2] & 0x80 == 0 {
                        (Protection::Uep(d[2] & 63), 3)
                    } else {
                        if d.len() < 4 {
                            break;
                        }
                        let opt = (d[2] >> 4) & 7;
                        let level = ((d[2] >> 2) & 3) + 1;
                        let size = ((d[2] as u16 & 3) << 8) | d[3] as u16;
                        if opt > 1 {
                            d = &d[4..];
                            continue;
                        }
                        (
                            Protection::Eep {
                                set_b: opt == 1,
                                level,
                                size,
                            },
                            4,
                        )
                    };
                    if d[2] & 0xC0 != 0x40 {
                        self.subchannels.insert(id, Subchannel { id, start, prot });
                    }
                    d = &d[n..];
                }
            }
            2 if cn == 0 && pd == 0 => {
                let mut d = d;
                while d.len() >= 3 {
                    let sid = u16::from_be_bytes([d[0], d[1]]) as u32;
                    let n = (d[2] & 15) as usize;
                    let comps = &d[3..];
                    if comps.len() < 2 * n {
                        break;
                    }
                    let mut audio = None;
                    for c in comps[..2 * n].chunks(2) {
                        // TMId 00: stream audio; ASCTy, SubChId, P/S, CA.
                        if c[0] >> 6 == 0 {
                            let a = (c[1] >> 2, c[0] & 63);
                            if c[1] & 2 != 0 || audio.is_none() {
                                audio = Some(a);
                            }
                        }
                        // TMId 11: packet data; SCId, P/S, CA.
                        if c[0] >> 6 == 3 {
                            let p = (sid, ((c[0] as u16 & 63) << 6) | (c[1] >> 2) as u16, c[1] & 2 != 0);
                            if !self.packet_services.iter().any(|q| q.0 == p.0 && q.1 == p.1) {
                                self.packet_services.push(p);
                            }
                        }
                    }
                    if audio.is_some() {
                        self.service(sid).audio = audio;
                    }
                    d = &comps[2 * n..];
                }
            }
            _ => {}
        }
    }

    /// FIG 0/3: packet-mode component → sub-channel and packet address.
    fn fig0_3(&mut self, d: &[u8]) {
        let mut d = d;
        while d.len() >= 5 {
            let scid = ((d[0] as u16) << 4) | (d[1] >> 4) as u16;
            let pc = PacketComponent {
                data_groups: d[2] & 0x80 == 0,
                subch: d[3] >> 2,
                address: ((d[3] as u16 & 3) << 8) | d[4] as u16,
            };
            let n = 5 + if d[1] & 1 != 0 { 2 } else { 0 };
            self.packets.insert(scid, pc);
            d = d.get(n..).unwrap_or(&[]);
        }
    }

    /// FIG 0/6: service linking.
    fn fig0_6(&mut self, d: &[u8], cn: bool, pd: bool) {
        let mut i = 0;
        while i + 2 <= d.len() {
            let (id_list, active, hard, intl) =
                (d[i] & 0x80 != 0, d[i] & 0x40 != 0, d[i] & 0x20 != 0, d[i] & 0x10 != 0);
            let lsn = ((d[i] as u16 & 15) << 8) | d[i + 1] as u16;
            i += 2;
            let key = (pd, hard, intl, lsn);
            if !id_list {
                // Change event: the set is being changed.
                self.links.remove(&key);
                continue;
            }
            let Some(&h) = d.get(i) else { return };
            let (idlq, count) = ((h >> 5) & 3, (h & 15) as usize);
            i += 1;
            let size = if pd { 4 } else if intl { 3 } else { 2 };
            let Some(list) = d.get(i..i + count * size) else { return };
            i += count * size;
            let ids: Vec<u32> = list
                .chunks(size)
                .map(|c| match size {
                    4 => u32::from_be_bytes([c[0], c[1], c[2], c[3]]) & if idlq == 3 { 0xFF_FFFF } else { !0 },
                    // Short-form international: the ECC byte is the identifier's MSB for DRM only.
                    3 => (u16::from_be_bytes([c[1], c[2]]) as u32) | if idlq == 3 { (c[0] as u32) << 16 } else { 0 },
                    _ => u16::from_be_bytes([c[0], c[1]]) as u32,
                })
                .collect();
            if lsn == 0 || ids.is_empty() || (self.links.len() >= 64 && !self.links.contains_key(&key)) {
                continue;
            }
            let set = self.links.entry(key).or_default();
            (set.lsn, set.active, set.hard, set.international) = (lsn, active, hard, intl);
            let mut rest = &ids[..];
            if !cn {
                // The start of the set: the key service, then the others.
                set.key = ids[0];
                set.ids.clear();
                rest = &ids[1..];
            }
            for &id in rest {
                if !set.ids.contains(&id) && set.ids.len() < 64 {
                    set.ids.push(id);
                }
            }
        }
    }

    /// FIG 0/8: service component global definition.
    fn fig0_8(&mut self, d: &[u8], pd: bool) {
        let sl = if pd { 4 } else { 2 };
        let mut i = 0;
        while i + sl + 2 <= d.len() {
            let sid = sid(&d[i..i + sl]);
            i += sl;
            let (ext, scids) = (d[i] & 0x80 != 0, d[i] & 15);
            i += 1;
            let v = if d[i] & 0x80 == 0 {
                i += 1;
                Ok(d[i - 1] & 63)
            } else {
                let Some(b) = d.get(i + 1) else { break };
                i += 2;
                Err(((d[i - 2] as u16 & 15) << 8) | *b as u16)
            };
            i += ext as usize;
            self.globals.insert((sid, scids), v);
        }
    }

    /// FIG 0/10: date and time (MJD, UTC).
    fn fig0_10(&mut self, d: &[u8]) {
        if d.len() < 4 {
            return;
        }
        let mjd = ((d[0] as i64 & 0x7F) << 10) | ((d[1] as i64) << 2) | (d[2] >> 6) as i64;
        let long = d[2] & 0x08 != 0;
        let (h, m) = (((d[2] as i64 & 7) << 2) | (d[3] >> 6) as i64, (d[3] & 63) as i64);
        let s = if long && d.len() >= 6 { (d[4] >> 2) as i64 } else { 0 };
        if h < 24 && m < 60 && s < 60 {
            self.time = Some((mjd - 40_587) * 86_400 + h * 3600 + m * 60 + s);
        }
    }

    /// FIG 0/13: user applications of a service component.
    fn fig0_13(&mut self, d: &[u8], pd: bool) {
        let sl = if pd { 4 } else { 2 };
        let mut i = 0;
        while i + sl < d.len() {
            let sid = sid(&d[i..i + sl]);
            i += sl;
            let (scids, n) = (d[i] >> 4, d[i] & 15);
            i += 1;
            let mut apps = Vec::new();
            for _ in 0..n {
                let Some(h) = d.get(i..i + 2) else { break };
                apps.push(((h[0] as u16) << 3) | (h[1] >> 5) as u16);
                i += 2 + (h[1] & 31) as usize;
            }
            self.apps.insert((sid, scids), apps);
        }
    }

    /// FIG 0/18: announcement support.
    fn fig0_18(&mut self, d: &[u8]) {
        let mut d = d;
        while d.len() >= 5 {
            let sid = u16::from_be_bytes([d[0], d[1]]) as u32;
            let n = (d[4] & 31) as usize;
            let Some(clusters) = d.get(5..5 + n) else { return };
            if self.announce_support.len() < 64 || self.announce_support.contains_key(&sid) {
                self.announce_support
                    .insert(sid, (u16::from_be_bytes([d[2], d[3]]), clusters.to_vec()));
            }
            d = &d[5 + n..];
        }
    }

    /// FIG 0/19: announcement switching; flags 0 ends the cluster's announcement.
    fn fig0_19(&mut self, d: &[u8]) {
        let mut d = d;
        while d.len() >= 4 {
            let (cluster, flags) = (d[0], u16::from_be_bytes([d[1], d[2]]));
            let subch = d[3] & 63;
            d = d.get(if d[3] & 0x40 != 0 { 5 } else { 4 }..).unwrap_or(&[]);
            if cluster == 0 {
                continue;
            }
            // One type at a time; alarms only in cluster 0xFF.
            if flags == 0 || !flags.is_power_of_two() || (cluster == 0xFF) != (flags == 1) {
                self.announcements.remove(&cluster);
            } else {
                self.announcements.insert(cluster, (flags, subch));
            }
        }
    }

    /// FIG 0/21: frequency information (other ensembles, FM, DRM, AMSS).
    fn fig0_21(&mut self, d: &[u8], cn: bool, oe: bool) {
        let mut i = 0;
        while i + 2 <= d.len() {
            let end = d.len().min(i + 2 + (d[i + 1] & 31) as usize);
            i += 2;
            while i + 3 <= end {
                let mut id = u16::from_be_bytes([d[i], d[i + 1]]) as u32;
                let (rm, n) = (d[i + 2] >> 4, (d[i + 2] & 7) as usize);
                i += 3;
                let Some(list) = d.get(i..i + n).filter(|_| i + n <= end) else { return };
                i += n;
                let freqs: Vec<u64> = match rm {
                    0 => list
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .map(|c| (((c[0] as u64 & 7) << 16) | ((c[1] as u64) << 8) | c[2] as u64) * 16_000)
                        .filter(|&f| f > 0)
                        .collect(),
                    8 => list
                        .iter()
                        .filter(|&&b| (1..=204).contains(&b))
                        .map(|&b| 87_500_000 + b as u64 * 100_000)
                        .collect(),
                    6 | 14 if !list.is_empty() => {
                        id |= (list[0] as u32) << 16;
                        list[1..]
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| {
                                let f = (((c[0] & 0x7F) as u64) << 8) | c[1] as u64;
                                f * if rm == 6 && c[0] & 0x80 != 0 { 10_000 } else { 1_000 }
                            })
                            .filter(|&f| f > 0)
                            .collect()
                    }
                    _ => continue,
                };
                let key = (oe, rm, id);
                if n == 0 {
                    self.frequencies.remove(&key);
                    continue;
                }
                if self.frequencies.len() >= 64 && !self.frequencies.contains_key(&key) {
                    continue;
                }
                let e = self.frequencies.entry(key).or_default();
                if !cn {
                    e.clear();
                }
                for f in freqs {
                    if !e.contains(&f) && e.len() < 64 {
                        e.push(f);
                    }
                }
            }
            i = end;
        }
    }

    /// FIG 0/24: the other ensembles a service is in.
    fn fig0_24(&mut self, d: &[u8], cn: bool, pd: bool) {
        let sl = if pd { 4 } else { 2 };
        let mut i = 0;
        while i + sl < d.len() {
            let sid = sid(&d[i..i + sl]);
            let n = (d[i + sl] & 15) as usize;
            i += sl + 1;
            let Some(list) = d.get(i..i + 2 * n) else { return };
            i += 2 * n;
            if n == 0 {
                self.other_ensembles.remove(&sid);
                continue;
            }
            if self.other_ensembles.len() >= 64 && !self.other_ensembles.contains_key(&sid) {
                continue;
            }
            let e = self.other_ensembles.entry(sid).or_default();
            if !cn {
                e.clear();
            }
            for c in list.as_chunks::<2>().0 {
                let eid = u16::from_be_bytes([c[0], c[1]]);
                if !e.contains(&eid) && e.len() < 64 {
                    e.push(eid);
                }
            }
        }
    }

    /// The packet component carrying user application `ua` for service `sid` (any service if
    /// `None`): (SId, component).
    pub fn find_app(&self, ua: u16, want: Option<u32>) -> Option<(u32, PacketComponent)> {
        self.apps.iter().find_map(|(&(sid, scids), apps)| {
            if !apps.contains(&ua) || want.is_some_and(|w| w != sid) {
                return None;
            }
            let scid = match self.globals.get(&(sid, scids)) {
                Some(Err(scid)) => *scid,
                Some(Ok(_)) => return None,
                // Without FIG 0/8 only the primary component (SCIdS 0) is known.
                None if scids == 0 => self.packet_services.iter().find(|p| p.0 == sid && p.2)?.1,
                None => return None,
            };
            Some((sid, *self.packets.get(&scid)?))
        })
    }

    fn fig1(&mut self, b: &[u8]) {
        let (charset, ext) = (b[0] >> 4, b[0] & 7);
        let label = |id_len: usize| {
            b.get(1 + id_len..1 + id_len + 16)
                .map(|t| text(charset, t).trim().to_string())
        };
        match ext {
            0 if b.len() >= 19 => {
                if let Some(l) = label(2) {
                    self.label = l;
                }
            }
            1 if b.len() >= 19 => {
                let sid = u16::from_be_bytes([b[1], b[2]]) as u32;
                if let Some(l) = label(2) {
                    self.service(sid).label = l;
                }
            }
            _ => {}
        }
    }
}

/// A 16- or 32-bit SId.
fn sid(b: &[u8]) -> u32 {
    b.iter().fold(0, |a, &x| (a << 8) | x as u32)
}

/// Text in a DAB character set (TS 101 756 table 1): 0 EBU Latin, 6 UTF-16 BE, 15 UTF-8. Stops at
/// the first NUL; the line-break codes become spaces.
pub fn text(charset: u8, bytes: &[u8]) -> String {
    let s: String = match charset {
        6 => char::decode_utf16(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_be_bytes(c))
                .take_while(|&u| u != 0),
        )
        .map(|c| c.unwrap_or('?'))
        .collect(),
        _ => {
            let bytes = &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())];
            if charset == 15 {
                String::from_utf8_lossy(bytes).into_owned()
            } else if charset == 4 {
                // ISO 8859-1: the byte is the code point.
                bytes.iter().map(|&b| b as char).collect()
            } else {
                bytes
                    .iter()
                    .filter_map(|&b| char::from_u32(EBU_LATIN[b as usize] as u32))
                    .collect()
            }
        }
    };
    s.chars()
        .filter_map(|c| match c {
            '\n' | '\u{0B}' => Some(' '),
            '\u{1F}' => None,
            c => Some(c),
        })
        .collect()
}

/// FIG builders for the test modulator (EBU Latin labels must be ASCII here).
pub mod build {
    use super::*;

    fn fig(ty: u8, body: Vec<u8>) -> Vec<u8> {
        let mut v = vec![(ty << 5) | body.len() as u8];
        v.extend(body);
        v
    }

    pub fn ensemble_info(eid: u16) -> Vec<u8> {
        let [a, b] = eid.to_be_bytes();
        fig(0, vec![0x00, a, b, 0x00, 0x00])
    }

    pub fn subchannels(subs: &[Subchannel]) -> Vec<u8> {
        let mut body = vec![0x01];
        for s in subs {
            body.push((s.id << 2) | (s.start >> 8) as u8);
            body.push(s.start as u8);
            match s.prot {
                Protection::Uep(i) => body.push(i & 63),
                Protection::Eep { set_b, level, size } => {
                    body.push(0x80 | ((set_b as u8) << 4) | ((level - 1) << 2) | (size >> 8) as u8);
                    body.push(size as u8);
                }
            }
        }
        fig(0, body)
    }

    /// Programme services, each with one primary audio component (sub-channel, ASCTy).
    pub fn services(list: &[(u16, u8, u8)]) -> Vec<u8> {
        let mut body = vec![0x02];
        for &(sid, subch, ascty) in list {
            body.extend(sid.to_be_bytes());
            body.push(1);
            body.push(ascty & 63);
            body.push((subch << 2) | 2);
        }
        fig(0, body)
    }

    /// FIG 0/2 for a data service with one packet-mode component (primary).
    pub fn packet_service(sid: u16, scid: u16) -> Vec<u8> {
        let [a, b] = sid.to_be_bytes();
        fig(0, vec![0x02, a, b, 0x01, 0xC0 | (scid >> 6) as u8, ((scid as u8 & 63) << 2) | 2])
    }

    /// FIG 0/3: a packet-mode component in data groups (DSCTy 60, MOT).
    pub fn packet_component(scid: u16, subch: u8, address: u16) -> Vec<u8> {
        fig(0, vec![0x03, (scid >> 4) as u8, (scid as u8 & 15) << 4, 60, (subch << 2) | (address >> 8) as u8, address as u8])
    }

    /// FIG 0/13: one user application without data for the primary component of `sid`.
    pub fn user_app(sid: u16, ua: u16) -> Vec<u8> {
        let [a, b] = sid.to_be_bytes();
        fig(0, vec![0x0D, a, b, 0x01, (ua >> 3) as u8, (ua as u8 & 7) << 5])
    }

    /// FIG 0/10, short form: date and time (UTC seconds; whole minutes are sent).
    pub fn time(utc: i64) -> Vec<u8> {
        let mjd = (utc.div_euclid(86_400) + 40_587) as u32;
        let s = utc.rem_euclid(86_400) as u32;
        let (h, m) = (s / 3600, s / 60 % 60);
        fig(0, vec![0x0A, (mjd >> 10) as u8 & 0x7F, (mjd >> 2) as u8, ((mjd & 3) << 6) as u8 | (h >> 2) as u8, ((h & 3) << 6) as u8 | m as u8])
    }

    /// FIG 1/0 (`sid` = None, `id` = EId) or 1/1 label, 16 characters padded with spaces.
    pub fn label(ext: u8, id: u16, text: &str) -> Vec<u8> {
        let mut body = vec![ext];
        body.extend(id.to_be_bytes());
        let mut t: Vec<u8> = text.bytes().take(16).collect();
        t.resize(16, b' ');
        body.extend(t);
        body.extend([0xFF, 0x00]);
        fig(1, body)
    }

    /// Packs FIGs into a FIB (end marker, padding, CRC). Panics if they do not fit.
    pub fn fib(figs: &[Vec<u8>]) -> [u8; 32] {
        let mut d: Vec<u8> = figs.concat();
        assert!(d.len() <= 30, "FIGs too long for one FIB");
        if d.len() < 30 {
            d.push(0xFF);
        }
        d.resize(30, 0);
        let c = crc16(&d);
        d.extend(c.to_be_bytes());
        d.try_into().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figs_round_trip() {
        let subs = [
            Subchannel {
                id: 1,
                start: 0,
                prot: Protection::Uep(16),
            },
            Subchannel {
                id: 2,
                start: 48,
                prot: Protection::Eep {
                    set_b: false,
                    level: 3,
                    size: 36,
                },
            },
        ];
        let fibs = [
            build::fib(&[
                build::ensemble_info(0xE123),
                build::label(0, 0xE123, "RustSDR DAB"),
            ]),
            build::fib(&[
                build::subchannels(&subs),
                build::services(&[(0xD101, 1, 0), (0xD102, 2, 63)]),
            ]),
            build::fib(&[build::label(1, 0xD101, "Tone MP2")]),
            build::fib(&[build::label(1, 0xD102, "Tone DAB+")]),
        ];
        let mut e = Ensemble::default();
        for f in &fibs {
            assert!(e.fib(f));
        }
        assert_eq!((e.eid, e.label.as_str()), (Some(0xE123), "RustSDR DAB"));
        assert_eq!(e.subchannels[&1], subs[0]);
        assert_eq!(e.subchannels[&2].prot.kbps(), 48);
        assert_eq!(e.services.len(), 2);
        assert_eq!(
            (
                e.services[0].sid,
                e.services[0].label.as_str(),
                e.services[0].audio
            ),
            (0xD101, "Tone MP2", Some((1, 0)))
        );
        assert_eq!(e.services[1].audio, Some((2, ASCTY_DAB_PLUS)));
        let mut bad = fibs[0];
        bad[3] ^= 1;
        assert!(!Ensemble::default().fib(&bad));
    }

    /// Hand-built FIGs, field by field from EN 300 401 §6, §8.1.
    #[test]
    fn data_service_and_service_following_figs() {
        let fig = |body: &[u8]| [&[body.len() as u8][..], body].concat();
        let figs = [
            // 0/2: SId D301, one component, TMId 3 SCId 0x005, primary.
            fig(&[0x02, 0xD3, 0x01, 0x01, 0xC0, 0x16]),
            // 0/3: SCId 0x005 → sub-channel 9, packet address 0x101, data groups.
            fig(&[0x03, 0x00, 0x50, 0x3C, (9 << 2) | 1, 0x01]),
            // 0/13: SId D301 SCIdS 0, one application: type 7 with 2 bytes of data.
            fig(&[0x0D, 0xD3, 0x01, 0x01, 0x00, 0xE2, 0xAA, 0xBB]),
            // 0/10: MJD 60000, 12:34 UTC, short form.
            fig(&[0x0A, (60000u32 >> 10) as u8, (60000u32 >> 2) as u8, ((60000u32 & 3) << 6) as u8 | 3, 34]),
        ];
        let figs2 = [
            // 0/18: SId D201 supports road traffic and news (bits 1 and 4), cluster 3.
            fig(&[0x12, 0xD2, 0x01, 0x00, 0x12, 0x01, 0x03]),
            // 0/19: cluster 3 is on now: news, sub-channel 2.
            fig(&[0x13, 0x03, 0x00, 0x10, 0x02]),
            // 0/24: SId D201 is also in ensembles E1 and E2.
            fig(&[0x18, 0xD2, 0x01, 0x02, 0xE0, 0x01, 0xE0, 0x02]),
        ];
        let figs3 = [
            // 0/6: LSN 0x123, active, hard, IdList with key D201 and one more, D901.
            fig(&[0x06, 0xE1, 0x23, 0x02, 0xD2, 0x01, 0xD9, 0x01]),
            // 0/21: other ensemble 0xE002 on 202.928 MHz (12683 × 16 kHz), and FM 99.9 MHz for PI D201.
            fig(&[0x55, 0x00, 0x0A, 0xE0, 0x02, 0x03, 0x00, 0x31, 0x8B, 0xD2, 0x01, 0x81, 124]),
        ];
        let mut e = Ensemble::default();
        for f in [&figs[..], &figs2[..], &figs3[..]] {
            assert!(e.fib(&build::fib(f)));
        }
        let (sid, pc) = e.find_app(UA_SPI, None).expect("SPI component");
        assert_eq!((sid, pc.subch, pc.address, pc.data_groups), (0xD301, 9, 0x101, true));
        assert_eq!(e.find_app(UA_SPI, Some(0xD301)).map(|a| a.1), Some(pc), "by its service");
        assert_eq!(e.find_app(UA_SPI, Some(0xD201)), None, "not another service's");
        assert_eq!(e.time, Some(1_677_328_440));
        assert_eq!(e.announce_support[&0xD201], (0x12, vec![3]));
        assert_eq!(announcement_names(0x12), ["Road traffic", "News"]);
        assert_eq!(e.announcements[&3], (0x10, 2));
        assert_eq!(e.other_ensembles[&0xD201], [0xE001, 0xE002]);
        let l = &e.links[&(false, true, false, 0x123)];
        assert_eq!((l.active, l.key, &l.ids[..]), (true, 0xD201, &[0xD901][..]));
        assert_eq!(e.frequencies[&(true, 0, 0xE002)], [202_928_000]);
        assert_eq!(e.frequencies[&(true, 8, 0xD201)], [99_900_000]);
        // 0/19 with no flags ends the announcement; 0/8 long form maps SCIdS 1 to SCId 5.
        assert!(e.fib(&build::fib(&[
            fig(&[0x13, 0x03, 0x00, 0x00, 0x02]),
            fig(&[0x08, 0xD3, 0x01, 0x01, 0x80, 0x05]),
        ])));
        assert!(e.announcements.is_empty());
        assert_eq!(e.globals[&(0xD301, 1)], Err(5));
    }

    #[test]
    fn character_sets() {
        assert_eq!(text(0, b"K\xF7benhavn\x00\x00"), "København");
        assert_eq!(text(0, &[0x8D, 0x24, 0xA9]), "ß\u{0142}€");
        assert_eq!(text(15, "Grüß".as_bytes()), "Grüß");
        assert_eq!(text(6, &[0, b'A', 0x20, 0xAC]), "A€");
    }
}
