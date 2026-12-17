//! Fast Information Channel: FIB check and FIG parsing into the ensemble's service list
//! (EN 300 401 §5.2, §6.2.1, §6.3.1, §6.4.1, §8.1.13–14), and FIB building for the test modulator.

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ensemble {
    pub eid: Option<u16>,
    pub label: String,
    pub subchannels: BTreeMap<u8, Subchannel>,
    /// In order of first appearance.
    pub services: Vec<Service>,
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
        let (cn, pd, ext) = (b[0] >> 7, (b[0] >> 5) & 1, b[0] & 31);
        let d = &b[1..];
        match ext {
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

    #[test]
    fn character_sets() {
        assert_eq!(text(0, b"K\xF7benhavn\x00\x00"), "København");
        assert_eq!(text(0, &[0x8D, 0x24, 0xA9]), "ß\u{0142}€");
        assert_eq!(text(15, "Grüß".as_bytes()), "Grüß");
        assert_eq!(text(6, &[0, b'A', 0x20, 0xAC]), "A€");
    }
}
