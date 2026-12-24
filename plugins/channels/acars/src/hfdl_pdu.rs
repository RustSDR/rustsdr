//! HFDL link layers (ARINC 635): the squitter (SPDU) a ground station sends every 32 s, the
//! MPDU with its LPDUs (logon, logoff, data), and the HFNPDUs inside data LPDUs: performance
//! and frequency data with the aircraft's position, the system table, and enveloped ACARS.
//! Every PDU ends in a CRC-16/X-25 (low byte first). Ground stations are named only by their
//! ID; their positions and frequencies come from the system table once it has been heard.
//!
//! Ported from xng `crates/xng-mode-hfdl/src/{pdu,systable,ac_cache}.rs` (MIT OR Apache-2.0,
//! © Kevin Elliott and the xng contributors); its built-in station names and system table are
//! not used.

use serde_json::{Value, json};
use std::collections::HashMap;

/// An aircraft's ID → ICAO address, learnt from its logon confirm, kept this long (s).
const AC_TTL_S: f64 = 3_600.0;

/// What one PDU gave: an ACARS block (mode character through the BCS) with the link fields
/// to add, or an `hfdl` event.
#[derive(Debug, PartialEq)]
pub enum Out {
    Acars(Vec<u8>, Value),
    Event(Value),
}

fn fcs(data: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_lsb(data, 0x8408, 0xFFFF)
}

fn fcs_ok(data: &[u8], trailer: &[u8]) -> bool {
    trailer.len() >= 2 && fcs(data) == u16::from_le_bytes([trailer[0], trailer[1]])
}

/// Header length, LPDU sizes and, for an uplink, the aircraft ID of each LPDU; `None` when
/// the header does not fit or fails its check.
fn mpdu_header(p: &[u8]) -> Option<(usize, Vec<usize>, Vec<u8>)> {
    let (hdr, sizes, dst) = if p[0] & 2 != 0 {
        let n = ((p[0] >> 2) & 0x0F) as usize;
        let sizes = p.get(6..6 + n)?.iter().map(|&s| s as usize + 1).collect();
        (6 + n, sizes, Vec::new())
    } else {
        let (mut i, mut sizes, mut dst) = (2, Vec::new(), Vec::new());
        for _ in 0..((p[0] >> 4) & 7) + 1 {
            let (&ac, &n) = (p.get(i)?, p.get(i + 1)?);
            let n = (n >> 4) as usize;
            sizes.extend(p.get(i + 2..i + 2 + n)?.iter().map(|&s| s as usize + 1));
            dst.extend(std::iter::repeat_n(ac, n));
            i += 2 + n;
        }
        (i, sizes, dst)
    };
    fcs_ok(&p[..hdr], p.get(hdr..)?).then_some((hdr, sizes, dst))
}

/// Whether a burst's payload passes the check of its squitter or MPDU header.
pub fn frame_ok(p: &[u8]) -> bool {
    match p.first() {
        Some(b) if b & 1 == 0 => p.len() >= 66 && fcs_ok(&p[..64], &p[64..66]),
        Some(_) => mpdu_header(p).is_some(),
        None => false,
    }
}

/// Whether every LPDU of an MPDU passes its check too, not only the header.
pub fn frame_whole(p: &[u8]) -> bool {
    let Some((hdr, sizes, _)) = p.first().filter(|&&b| b & 1 == 1).and_then(|_| mpdu_header(p)) else { return frame_ok(p) };
    let mut off = hdr + 2;
    sizes.into_iter().all(|n| {
        let l = p.get(off..off + n);
        off += n;
        l.is_some_and(|l| l.len() >= 3 && fcs_ok(&l[..l.len() - 2], &l[l.len() - 2..]))
    })
}

/// 20-bit two's complement, 180/2^19 degrees per step.
fn coordinate(v: u32) -> f64 {
    (((v << 12) as i32) >> 12) as f64 * 180.0 / (1 << 19) as f64
}

/// Latitude and longitude packed in 5 octets.
fn lat_lon(b: &[u8]) -> (f64, f64) {
    (
        coordinate(b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32 & 0x0F) << 16),
        coordinate((b[2] as u32) >> 4 | (b[3] as u32) << 4 | (b[4] as u32) << 12),
    )
}

/// A ground station from the system table.
#[derive(Clone, Debug, PartialEq)]
pub struct Station {
    pub id: u8,
    pub lat: f64,
    pub lon: f64,
    pub khz: Vec<f64>,
}

/// The system table body: one record per ground station, frequencies in BCD (100 Hz units).
fn parse_stations(mut b: &[u8]) -> Option<Vec<Station>> {
    let mut out = Vec::new();
    while b.len() >= 8 {
        let n = (b[6] >> 3) as usize;
        if n > 20 || b.len() < 7 + 4 * n {
            return None;
        }
        let (lat, lon) = lat_lon(&b[1..6]);
        let bcd = |f: &[u8]| f.iter().rev().fold(0u32, |a, &x| a * 100 + (x >> 4) as u32 * 10 + (x & 0x0F) as u32);
        let khz = (0..n).map(|f| bcd(&b[7 + 4 * f..10 + 4 * f]) as f64 / 10.0).collect();
        out.push(Station { id: b[0] & 0x7F, lat, lon, khz });
        b = &b[7 + 4 * n..];
    }
    (!out.is_empty()).then_some(out)
}

#[derive(Default)]
pub struct Parser {
    /// Aircraft ID → (ICAO address, when heard).
    aircraft: HashMap<u8, (String, f64)>,
    /// System table parts being collected: version and parts.
    parts: (u16, Vec<Option<Vec<u8>>>),
    /// The system table heard on this channel.
    pub stations: Vec<Station>,
}

impl Parser {
    fn icao_of(&self, id: u8, now: f64) -> Option<&str> {
        self.aircraft.get(&id).filter(|(_, t)| now - t < AC_TTL_S).map(|(i, _)| i.as_str())
    }

    /// Frequencies of a 20-bit in-use bitmap: in kHz when the system table is known, else as IDs.
    fn freqs(&self, gs: u8, bitmap: u32) -> Vec<String> {
        let st = self.stations.iter().find(|s| s.id == gs);
        (0..20)
            .filter(|i| bitmap >> i & 1 == 1)
            .map(|i| match st.and_then(|s| s.khz.get(i)) {
                Some(k) => format!("{k} kHz"),
                None => format!("#{i}"),
            })
            .collect()
    }

    /// One burst's payload; `now` is the channel clock in seconds.
    pub fn parse(&mut self, p: &[u8], bps: u32, now: f64) -> Vec<Out> {
        let mut out = Vec::new();
        if !frame_ok(p) {
            return out;
        }
        if p[0] & 1 == 0 {
            self.squitter(p, bps, &mut out);
            return out;
        }
        let Some((hdr, sizes, dst)) = mpdu_header(p) else { return out };
        let downlink = p[0] & 2 != 0;
        let gs = p[1] & 0x7F;
        let mut off = hdr + 2;
        for (i, size) in sizes.into_iter().enumerate() {
            let Some(l) = p.get(off..off + size) else { break };
            off += size;
            let ac = if downlink { p[2] } else { dst[i] };
            let who = json!({ "gs_id": gs, "aircraft_id": ac, "dir": if downlink { "down" } else { "up" }, "bps": bps });
            self.lpdu(l, who, now, &mut out);
        }
        out
    }

    fn squitter(&mut self, p: &[u8], bps: u32, out: &mut Vec<Out>) {
        let gs = p[1] & 0x7F;
        let bitmap = |a: u8, b: u8, c: u8| (a >> 4) as u32 | (b as u32) << 4 | (c as u32) << 12;
        // The sender and two other stations, each with its frequencies in use.
        let others = [
            (p[57] & 0x7F, p[58] as u32 | (p[59] as u32) << 8 | (p[60] as u32 & 0x0F) << 16),
            ((p[60] >> 4) | (p[61] & 0x07) << 4, bitmap(p[61], p[62], p[63])),
        ];
        let mut text = format!("Squitter: frequencies in use {}", self.freqs(gs, bitmap(p[54], p[55], p[56])).join(", "));
        for (id, map) in others.into_iter().filter(|&(id, _)| id != 0) {
            text += &format!(" · GS {id}: {}", self.freqs(id, map).join(", "));
        }
        let mut e = json!({
            "type": "squitter", "gs_id": gs, "utc_sync": p[1] & 0x80 != 0, "bps": bps,
            "frame_index": p[2] as u16 | (p[3] as u16 & 0x0F) << 8,
            "systable_version": p[53] as u16 | (p[54] as u16 & 0x0F) << 8, "text": text,
        });
        if let Some(s) = self.stations.iter().find(|s| s.id == gs) {
            (e["lat"], e["lon"]) = (s.lat.into(), s.lon.into());
        }
        out.push(Out::Event(e));
    }

    fn lpdu(&mut self, l: &[u8], mut who: Value, now: f64, out: &mut Vec<Out>) {
        if l.len() < 3 || !fcs_ok(&l[..l.len() - 2], &l[l.len() - 2..]) {
            return;
        }
        let b = &l[..l.len() - 2];
        let icao = |x: &[u8]| format!("{:02X}{:02X}{:02X}", x[0].reverse_bits(), x[1].reverse_bits(), x[2].reverse_bits());
        let ac = who["aircraft_id"].as_u64().unwrap_or(0) as u8;
        if let Some(i) = self.icao_of(ac, now) {
            who["icao"] = i.into();
        }
        let event = |t: &str, icao: &str, text: String| {
            let mut e = who.clone();
            (e["type"], e["icao"], e["text"]) = (t.into(), icao.into(), text.into());
            Out::Event(e)
        };
        // Logon and logoff LPDUs may carry an HFNPDU after their fixed part.
        let (fixed, icao) = match b[0] {
            0x0D | 0x1D => (1, None),
            0x8F | 0xBF | 0x4F if b.len() >= 4 => {
                let i = icao(&b[1..4]);
                let what = if b[0] == 0x4F { "Logon resume" } else { "Logon request" };
                out.push(event("logon", &i, format!("{what} from {i}")));
                (4, Some(i))
            }
            0x9F | 0x5F if b.len() >= 5 => {
                let i = icao(&b[1..4]);
                self.aircraft.retain(|_, (x, _)| *x != i);
                self.aircraft.insert(b[4], (i.clone(), now));
                out.push(event("logon_confirm", &i, format!("Logon confirmed: {i} is aircraft {}", b[4])));
                (b.len().min(8), Some(i))
            }
            0x3F | 0x2F if b.len() >= 5 => {
                let i = icao(&b[1..4]);
                self.aircraft.retain(|_, (x, _)| *x != i);
                let (what, why) = if b[0] == 0x3F {
                    ("Logoff", match b[4] {
                        1 => "not within slot boundaries",
                        2 => "downlink in an uplink slot",
                        3 => "protocol error",
                        4 => "invalid aircraft ID",
                        5 => "station does not support RLS",
                        6 => "other",
                        _ => "reserved",
                    })
                } else {
                    ("Logon denied", if b[4] == 1 { "aircraft ID not available" } else { "other" })
                };
                out.push(event("logoff", &i, format!("{what}: {i} ({why})")));
                (5, Some(i))
            }
            _ => return,
        };
        if let Some(i) = icao {
            who["icao"] = i.into();
        }
        if b.len() > fixed {
            self.hfnpdu(&b[fixed..], who, out);
        }
    }

    fn hfnpdu(&mut self, h: &[u8], who: Value, out: &mut Vec<Out>) {
        if h.len() < 2 || h[0] != 0xFF {
            return;
        }
        let mut e = who.clone();
        match h[1] {
            // Enveloped ACARS: SOH, then the block as on VHF.
            0xFF => {
                let block = h[2..].strip_prefix(&[crate::message::SOH][..]).unwrap_or(&h[2..]);
                out.push(Out::Acars(block.to_vec(), who));
                return;
            }
            // Performance and frequency data: flight, position and UTC at the same places.
            0xD1 | 0xD5 if h.len() >= 15 => {
                let flight: String = h[2..8].iter().map(|&c| (c & 0x7F) as char).collect::<String>().trim().to_string();
                let (lat, lon) = lat_lon(&h[8..13]);
                let t = u16::from_le_bytes([h[13], h[14]]) as u32 * 2;
                let what = if h[1] == 0xD1 { "Performance data" } else { "Frequency data" };
                let mut text = format!("{what} {flight} at {:02}:{:02}:{:02} UTC", t / 3600, t / 60 % 60, t % 60);
                // (0, 0) is "no fix yet".
                if lat != 0.0 || lon != 0.0 {
                    text += &format!(", position {lat:.3}, {lon:.3}");
                    (e["lat"], e["lon"]) = (lat.into(), lon.into());
                }
                if h[1] == 0xD1 && h.len() >= 47 {
                    text += &format!(", logged on to GS {} frequency #{}", h[17] & 0x7F, h[18]);
                }
                (e["type"], e["flight"]) = (if h[1] == 0xD1 { "performance" } else { "frequency_data" }.into(), flight.into());
                e["text"] = text.into();
            }
            0xD0 if h.len() >= 5 => {
                let (seq, total) = ((h[2] & 0x0F) as usize, (h[2] >> 4) as usize + 1);
                let version = (h[3] >> 4) as u16 | (h[4] as u16) << 4;
                if seq >= total {
                    return;
                }
                if self.parts.0 != version || self.parts.1.len() != total {
                    self.parts = (version, vec![None; total]);
                }
                self.parts.1[seq] = Some(h[5..].to_vec());
                if self.parts.1.iter().any(Option::is_none) {
                    return;
                }
                let body: Vec<u8> = std::mem::take(&mut self.parts.1).into_iter().flatten().flatten().collect();
                let Some(st) = parse_stations(&body) else { return };
                e["type"] = "systable".into();
                e["text"] = format!("System table version {version}: {} ground stations", st.len()).into();
                e["stations"] = st.iter().map(|s| json!({ "gs_id": s.id, "lat": s.lat, "lon": s.lon, "khz": s.khz })).collect();
                self.stations = st;
            }
            _ => return,
        }
        out.push(Out::Event(e));
    }
}

/// PDU builders for tests and the demo.
pub mod build {
    use super::fcs;

    fn with_fcs(mut v: Vec<u8>) -> Vec<u8> {
        v.extend(fcs(&v).to_le_bytes());
        v
    }

    /// A squitter from `gs` with frequencies 0 and 4 in use.
    pub fn squitter(gs: u8, frame: u16, systable_version: u16) -> Vec<u8> {
        let mut p = vec![0u8; 64];
        p[0] = 0b100;
        p[1] = gs & 0x7F | 0x80;
        p[2..4].copy_from_slice(&(frame & 0xFFF).to_le_bytes());
        p[53] = systable_version as u8;
        p[54] = (systable_version >> 8) as u8 & 0x0F | 0x10;
        p[55] = 0x01;
        with_fcs(p)
    }

    /// A downlink MPDU from aircraft `ac` to `gs`.
    pub fn downlink(gs: u8, ac: u8, lpdus: &[Vec<u8>]) -> Vec<u8> {
        let mut p = vec![0b11 | (lpdus.len() as u8) << 2, gs & 0x7F, ac, 0, 0, 0];
        p.extend(lpdus.iter().map(|l| (l.len() - 1) as u8));
        let mut p = with_fcs(p);
        p.extend(lpdus.concat());
        p
    }

    /// An uplink MPDU to aircraft `ac`.
    pub fn uplink(gs: u8, ac: u8, lpdus: &[Vec<u8>]) -> Vec<u8> {
        let mut p = vec![1, gs & 0x7F, ac, (lpdus.len() as u8) << 4];
        p.extend(lpdus.iter().map(|l| (l.len() - 1) as u8));
        let mut p = with_fcs(p);
        p.extend(lpdus.concat());
        p
    }

    /// Unnumbered data carrying an HFNPDU.
    pub fn data(hfnpdu: &[u8]) -> Vec<u8> {
        with_fcs([&[0x0D][..], hfnpdu].concat())
    }

    /// An ACARS block (mode character through BCS) as enveloped data.
    pub fn acars(block: &[u8]) -> Vec<u8> {
        data(&[&[0xFF, 0xFF, super::super::message::SOH][..], block].concat())
    }

    /// Logon confirm: `icao` is now aircraft `id`.
    pub fn logon_confirm(icao: u32, id: u8) -> Vec<u8> {
        let b = icao.to_be_bytes();
        with_fcs(vec![0x9F, b[1].reverse_bits(), b[2].reverse_bits(), b[3].reverse_bits(), id])
    }

    /// Performance data from `flight` at a position, 12:00:00 UTC.
    pub fn performance(flight: &str, lat: f64, lon: f64) -> Vec<u8> {
        let q = |d: f64| ((d * (1 << 19) as f64 / 180.0).round() as i32 as u32) & 0xF_FFFF;
        let (la, lo) = (q(lat), q(lon));
        let mut h = vec![0xFF, 0xD1];
        h.extend(format!("{flight:<6}").bytes().take(6));
        h.extend([la as u8, (la >> 8) as u8, (la >> 16) as u8 & 0x0F | (lo as u8) << 4, (lo >> 4) as u8, (lo >> 12) as u8]);
        h.extend(21_600u16.to_le_bytes());
        h.extend([1, 1, 7, 3]);
        h.resize(47, 0);
        data(&h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(p: &[u8], parser: &mut Parser) -> Vec<Value> {
        parser.parse(p, 300, 0.0).into_iter().filter_map(|o| if let Out::Event(e) = o { Some(e) } else { None }).collect()
    }

    #[test]
    fn squitter_logon_and_position() {
        let mut p = Parser::default();
        let e = events(&build::squitter(4, 2397, 52), &mut p);
        assert_eq!((e[0]["type"].as_str(), e[0]["gs_id"].as_u64(), e[0]["frame_index"].as_u64()), (Some("squitter"), Some(4), Some(2397)));
        assert!(e[0]["text"].as_str().unwrap().contains("#0, #4"), "{}", e[0]);
        let e = events(&build::uplink(7, 0x21, &[build::logon_confirm(0x4CA9F2, 0x21)]), &mut p);
        assert_eq!((e[0]["type"].as_str(), e[0]["icao"].as_str()), (Some("logon_confirm"), Some("4CA9F2")));
        let e = events(&build::downlink(7, 0x21, &[build::performance("EI123", 55.62, -12.5)]), &mut p);
        assert_eq!((e[0]["type"].as_str(), e[0]["icao"].as_str(), e[0]["flight"].as_str()), (Some("performance"), Some("4CA9F2"), Some("EI123")));
        assert!((e[0]["lat"].as_f64().unwrap() - 55.62).abs() < 1e-3 && (e[0]["lon"].as_f64().unwrap() + 12.5).abs() < 1e-3, "{}", e[0]);
        // A damaged MPDU is dropped.
        let mut bad = build::downlink(7, 0x21, &[build::performance("EI123", 55.62, -12.5)]);
        bad[3] ^= 1;
        assert!(!frame_ok(&bad) && p.parse(&bad, 300, 0.0).is_empty());
    }

    #[test]
    fn system_table_names_frequencies() {
        // One station: GS 7 at 52.7 N 8.9 W on 8977.0 and 11384.0 kHz.
        let q = |d: f64| ((d * (1 << 19) as f64 / 180.0).round() as i32 as u32) & 0xF_FFFF;
        let (la, lo) = (q(52.7), q(-8.9));
        let mut rec = vec![0x87, la as u8, (la >> 8) as u8, (la >> 16) as u8 & 0x0F | (lo as u8) << 4, (lo >> 4) as u8, (lo >> 12) as u8, 2 << 3];
        rec.extend([0x70, 0x97, 0x08, 0, 0x40, 0x38, 0x11, 1]);
        let mut p = Parser::default();
        let e = events(&build::uplink(7, 0xFF, &[build::data(&[&[0xFF, 0xD0, 0x00, 0x40, 0x03][..], &rec].concat())]), &mut p);
        assert_eq!(e[0]["type"], "systable");
        assert_eq!(p.stations[0].khz, vec![8977.0, 11384.0]);
        assert!((p.stations[0].lat - 52.7).abs() < 1e-3);
        let e = events(&build::squitter(7, 1, 52), &mut p);
        assert!(e[0]["text"].as_str().unwrap().contains("8977 kHz"), "{}", e[0]);
        assert!(e[0]["lat"].is_f64());
    }
}
