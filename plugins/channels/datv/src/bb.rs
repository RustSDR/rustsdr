//! DVB-S2 base band (EN 302 307-1 §5.1–5.2) in normal mode: the BBHEADER with its CRC-8, the
//! input stream it belongs to (several in one signal: MIS with ISI), transport streams whose user
//! packets' sync byte carries the CRC-8 of the packet before, generic streams carrying GSE, and
//! BB scrambling. The framer and deframer follow leandvb (`leansdr/dvbs2.h`, `s2_framer`,
//! `s2_deframer`; © Pierre Brugere (pabr), GPL-3.0).

use crate::gse;
use sdr_ch_dvbt::fec::{Prbs15, TS};
use std::collections::BTreeSet;

/// CRC-8, polynomial x⁸+x⁷+x⁶+x⁴+x²+1, MSB first, start 0 (§5.1.4).
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |c, &b| (0..8).fold(c ^ b, |c, _| if c & 0x80 != 0 { c << 1 ^ 0xD5 } else { c << 1 }))
}

/// BB scrambling (the same PRBS as DVB energy dispersal, restarted every frame). Its own inverse.
pub fn scramble(frame: &mut [u8]) {
    let mut p = Prbs15::new("100101010000000");
    frame.iter_mut().for_each(|b| *b ^= p.byte());
}

/// A BBHEADER with its CRC-8: MATYPE-1 and -2 (the ISI), UPL, DFL, SYNC and SYNCD.
pub fn header(matype: [u8; 2], upl: u16, dfl: u16, sync: u8, syncd: u16) -> Vec<u8> {
    let mut h = [&matype[..], &upl.to_be_bytes(), &dfl.to_be_bytes(), &[sync], &syncd.to_be_bytes()].concat();
    h.push(crc8(&h));
    h
}

/// What a BBHEADER says that the receiver uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// TS/GS: 3 transport stream, 1 generic continuous, 0 generic packetized.
    pub ts_gs: u8,
    /// The input stream identifier when the signal carries several streams.
    pub isi: Option<u8>,
    pub upl: usize,
    pub dfl: usize,
}

impl Header {
    /// `None` if the frame is too short or the CRC-8 fails.
    pub fn parse(f: &[u8]) -> Option<Self> {
        if f.len() < 10 || crc8(&f[..9]) != f[9] {
            return None;
        }
        let w = |i: usize| u16::from_be_bytes([f[i], f[i + 1]]) as usize;
        Some(Self { ts_gs: f[0] >> 6, isi: (f[0] & 0x20 == 0).then_some(f[1]), upl: w(2), dfl: w(4) })
    }
}

/// Transmit side: TS packets → BBFRAMEs (unscrambled bytes).
#[derive(Default)]
pub struct Framer {
    crc: u8,
    /// The rest of the packet the last frame cut.
    rest: Vec<u8>,
}

impl Framer {
    /// One frame of `kbch / 8` bytes, pulling packets from `next`.
    pub fn frame(&mut self, kbch: usize, next: &mut dyn FnMut() -> [u8; TS]) -> Vec<u8> {
        let len = kbch / 8;
        let dfl = (len - 10) * 8;
        let syncd = self.rest.len() * 8;
        // MATYPE-1: transport stream, single stream, constant coding, roll-off 0.35.
        let mut f = header([0xF0, 0], 1504, dfl as u16, 0x47, syncd as u16);
        f.append(&mut self.rest);
        while f.len() < len {
            let p = next();
            f.push(self.crc);
            self.crc = crc8(&p[1..]);
            let take = (len - f.len()).min(TS - 1);
            f.extend_from_slice(&p[1..1 + take]);
            self.rest = p[1 + take..].to_vec();
        }
        f
    }
}

/// Receive side: descrambled BBFRAMEs → TS packets.
#[derive(Default)]
pub struct Deframer {
    /// The start of a packet the last frame cut (its first byte is the CRC of the one before).
    part: Vec<u8>,
    synced: bool,
}

impl Deframer {
    /// Whether the BBHEADER was good; calls `out` with each packet and whether its CRC held.
    pub fn push(&mut self, frame: &[u8], out: &mut dyn FnMut(&[u8; TS], bool)) -> bool {
        if frame.len() < 10 || crc8(&frame[..9]) != frame[9] {
            self.synced = false;
            return false;
        }
        let h = &frame[..10];
        let upl = u16::from_be_bytes([h[2], h[3]]) as usize;
        let dfl = u16::from_be_bytes([h[4], h[5]]) as usize;
        let syncd = u16::from_be_bytes([h[7], h[8]]) as usize;
        if h[0] >> 6 != 3 || upl != 8 * TS || !dfl.is_multiple_of(8) || !syncd.is_multiple_of(8) || 10 + dfl / 8 > frame.len() {
            // shortcut: TS with ISSY or null-packet deletion (other packet lengths) is not read; amateur TV uses neither.
            self.synced = false;
            return true;
        }
        let data = &frame[10..10 + dfl / 8];
        let mut pos = 0;
        if !self.synced || syncd / 8 != TS - self.part.len() {
            if syncd / 8 > data.len() {
                self.synced = false;
                return true;
            }
            (pos, self.synced) = (syncd / 8, true);
            self.part.clear();
        }
        while pos + (TS - self.part.len()) < data.len() {
            let need = TS - self.part.len();
            let mut p = [0u8; TS];
            p[..self.part.len()].copy_from_slice(&self.part);
            p[self.part.len()..].copy_from_slice(&data[pos..pos + need]);
            p[0] = h[6];
            let ok = data[pos + need] == crc8(&p[1..]);
            if !ok {
                p[1] |= 0x80;
            }
            out(&p, ok);
            pos += need;
            self.part.clear();
        }
        self.part.extend_from_slice(&data[pos..]);
        true
    }
}

/// Every BBFRAME of a signal: picks the input stream to follow and reads it as a transport
/// stream or as GSE.
#[derive(Default)]
pub struct Streams {
    /// The ISI to follow when there are several; `None`: the first one seen.
    wanted: Option<u8>,
    /// The ISIs seen, and the one followed (`None` for a single stream).
    pub isis: BTreeSet<u8>,
    pub isi: Option<u8>,
    /// "TS", "GSE" or "generic packets" (the last not read).
    pub kind: Option<&'static str>,
    deframer: Deframer,
    gse: gse::Reassembler,
    /// GSE PDUs not yet taken, and how many there were in all.
    pub pdus: Vec<gse::Pdu>,
    pub pdu_count: u64,
}

impl Streams {
    pub fn set_wanted(&mut self, isi: Option<u8>) {
        if isi != self.wanted {
            (self.wanted, self.isi, self.kind) = (isi, None, None);
            (self.deframer, self.gse) = Default::default();
        }
    }

    /// A descrambled BBFRAME; calls `out` with each TS packet. False if its header is bad.
    pub fn push(&mut self, frame: &[u8], out: &mut dyn FnMut(&[u8; TS], bool)) -> bool {
        let Some(h) = Header::parse(frame) else {
            self.deframer.synced = false;
            return false;
        };
        if let Some(isi) = h.isi {
            self.isis.insert(isi);
            if self.wanted.or(self.isi).is_some_and(|w| w != isi) {
                return true;
            }
        }
        self.isi = h.isi;
        match h.ts_gs {
            3 => {
                self.kind = Some("TS");
                self.deframer.push(frame, out);
            }
            1 | 0 if h.ts_gs == 1 || h.upl == 0 => {
                self.kind = Some("GSE");
                let n = self.pdus.len();
                self.gse.push(&frame[10..(10 + h.dfl / 8).min(frame.len())], &mut self.pdus);
                self.pdu_count += (self.pdus.len() - n) as u64;
            }
            _ => self.kind = Some("generic packets"),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc8_check_value() {
        // CRC-8/DVB-S2 of "123456789".
        assert_eq!(crc8(b"123456789"), 0xBC);
    }

    #[test]
    fn framer_deframer_round_trip_and_damage() {
        let pkt = |i: u64| sdr_ch_dvbt::synth::test_packet(i);
        let (mut tx, mut rx) = (Framer::default(), Deframer::default());
        let mut i = 0;
        let mut got = Vec::new();
        for kbch in [7032, 7032, 3072, 7032, 7032] {
            let mut f = tx.frame(kbch, &mut || {
                i += 1;
                pkt(i - 1)
            });
            assert_eq!(f.len(), kbch / 8);
            scramble(&mut f);
            scramble(&mut f);
            assert!(rx.push(&f, &mut |p, ok| got.push((*p, ok))));
        }
        // The first frame starts on a packet; every packet whose CRC has arrived comes out whole.
        assert!(got.len() >= 15, "{}", got.len());
        for (n, (p, ok)) in got.iter().enumerate() {
            assert!(ok, "{n}");
            assert_eq!(*p, pkt(n as u64), "{n}");
        }
        // A bad header is refused; a damaged byte fails its packet's CRC and sets the error flag.
        let mut f = tx.frame(7032, &mut || pkt(0));
        f[0] ^= 1;
        assert!(!rx.push(&f, &mut |_, _| {}));
        let mut f = tx.frame(7032, &mut || pkt(0));
        f[300] ^= 0x10;
        let mut bad = Vec::new();
        assert!(rx.push(&f, &mut |p, ok| bad.push((p[1] & 0x80 != 0, ok))));
        assert!(bad.iter().any(|&(tei, ok)| tei && !ok));
    }

    #[test]
    fn several_streams_and_gse() {
        // ISI 1: a transport stream; ISI 2: GSE with one IPv4 PDU per frame.
        let mut tx = Framer::default();
        let mut i = 0;
        let ts = |tx: &mut Framer, i: &mut u64| {
            let mut f = tx.frame(7032, &mut || {
                *i += 1;
                sdr_ch_dvbt::synth::test_packet(*i - 1)
            });
            f[0] &= !0x20; // MIS
            f[1] = 1;
            f[9] = crc8(&f[..9]);
            f
        };
        let pdu = |n: u8| gse::Pdu { protocol: 0x0800, label: vec![], data: [vec![0x45, 0, 0, 0, 0, 0, 0, 0, 0, 17, 0, 0, 192, 0, 2, n, 239, 0, 0, 1], vec![n; 80]].concat() };
        let gse_frame = |n: u8| {
            let data = gse::encapsulate(&pdu(n), 0, 4096).concat();
            let mut f = header([0x40, 2], 0, (data.len() * 8) as u16, 0, 0);
            f.extend(data);
            f.resize(879, 0); // padding to the frame's end
            f
        };
        let mut rx = Streams::default();
        let mut pkts = 0;
        for n in 0..4 {
            assert!(rx.push(&ts(&mut tx, &mut i), &mut |_, ok| pkts += usize::from(ok)));
            assert!(rx.push(&gse_frame(n), &mut |_, _| panic!("GSE gives no TS packets")));
        }
        // The first stream seen is followed; both are listed.
        assert_eq!((rx.isi, rx.kind, rx.isis.iter().copied().collect::<Vec<_>>()), (Some(1), Some("TS"), vec![1, 2]));
        assert!(pkts > 10 && rx.pdus.is_empty());
        rx.set_wanted(Some(2));
        for n in 4..7 {
            assert!(rx.push(&ts(&mut tx, &mut i), &mut |_, _| panic!("ISI 1 is not followed now")));
            assert!(rx.push(&gse_frame(n), &mut |_, _| {}));
        }
        assert_eq!((rx.isi, rx.kind, rx.pdu_count), (Some(2), Some("GSE"), 3));
        assert_eq!(rx.pdus, [pdu(4), pdu(5), pdu(6)]);
        assert_eq!(rx.pdus[2].json()["src"].as_str(), Some("192.0.2.6"));
    }
}
