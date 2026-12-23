//! AX.25 frames (AX.25 2.2 §3–§4): the address field, the control field (one byte, or two for I
//! and S frames modulo 128), PID and info, and the XID parameter field (§4.3.3.7).
//! Bytes here are without the FCS: `sdr_dsp::packet::with_fcs` adds it, the HDLC deframer checks
//! and strips it.

use std::fmt;

/// A station: callsign (1–6 letters and digits) and SSID 0–15.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    pub call: String,
    pub ssid: u8,
}

impl Address {
    /// "OZ1ABC", "oz1abc-1".
    pub fn parse(s: &str) -> Result<Address, String> {
        let s = s.trim().to_ascii_uppercase();
        let (call, ssid) = match s.split_once('-') {
            Some((c, n)) => (c, n.parse::<u8>().map_err(|_| format!("bad SSID in {s}"))?),
            None => (s.as_str(), 0),
        };
        if call.is_empty() || call.len() > 6 || !call.bytes().all(|b| b.is_ascii_alphanumeric()) || ssid > 15 {
            return Err(format!("{s} is not a callsign-SSID (1–6 letters and digits, SSID 0–15)"));
        }
        Ok(Address { call: call.to_string(), ssid })
    }

    /// Seven bytes: the callsign shifted left one bit and space-padded, then the SSID byte with
    /// `bit7` (C or H), the two reserved bits set, and the extension bit on the last address.
    fn encode(&self, out: &mut Vec<u8>, bit7: bool, last: bool) {
        out.extend((0..6).map(|i| self.call.as_bytes().get(i).copied().unwrap_or(b' ') << 1));
        out.push((bit7 as u8) << 7 | 0x60 | self.ssid << 1 | last as u8);
    }

    fn decode(b: &[u8]) -> Option<(Address, bool)> {
        let call = b[..6].iter().map(|&c| (c >> 1) as char).collect::<String>();
        let call = call.trim_end();
        if call.is_empty() || !call.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        Some((Address { call: call.to_string(), ssid: (b[6] >> 1) & 15 }, b[6] & 0x80 != 0))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.ssid {
            0 => write!(f, "{}", self.call),
            n => write!(f, "{}-{n}", self.call),
        }
    }
}

/// Frame type and its sequence numbers (modulo 8, or 128 when the frame's `ext` is set).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    I { ns: u8, nr: u8 },
    Rr { nr: u8 },
    Rnr { nr: u8 },
    Rej { nr: u8 },
    Srej { nr: u8 },
    Sabm,
    Sabme,
    Disc,
    Dm,
    Ua,
    Frmr,
    Ui,
    Xid,
    Test,
}

/// The U frame control bytes with P/F clear.
const U: [(Kind, u8); 9] = [
    (Kind::Sabme, 0x6F),
    (Kind::Sabm, 0x2F),
    (Kind::Disc, 0x43),
    (Kind::Dm, 0x0F),
    (Kind::Ua, 0x63),
    (Kind::Frmr, 0x87),
    (Kind::Ui, 0x03),
    (Kind::Xid, 0xAF),
    (Kind::Test, 0xE3),
];

/// The usual PID: no layer 3.
pub const PID_NONE: u8 = 0xF0;

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub dest: Address,
    pub src: Address,
    /// Digipeaters in order, each with its has-been-repeated (H) bit.
    pub digis: Vec<(Address, bool)>,
    /// A command (destination C bit set, source clear); else a response.
    pub command: bool,
    pub kind: Kind,
    /// Modulo 128 (after SABME): I and S frames have a two-byte control field. The bytes do not
    /// say which, so the link that receives a frame decodes it with [`Frame::decode_with`].
    pub ext: bool,
    /// Poll (in a command) or final (in a response).
    pub pf: bool,
    /// I and UI frames only.
    pub pid: Option<u8>,
    pub info: Vec<u8>,
}

impl Frame {
    pub fn new(src: &Address, dest: &Address, path: &[Address], command: bool, kind: Kind, pf: bool) -> Frame {
        let pid = matches!(kind, Kind::I { .. } | Kind::Ui).then_some(PID_NONE);
        Frame { dest: dest.clone(), src: src.clone(), digis: path.iter().map(|a| (a.clone(), false)).collect(), command, kind, ext: false, pf, pid, info: Vec::new() }
    }

    /// A UI frame (unconnected: beacons, APRS).
    pub fn ui(src: &Address, dest: &Address, path: &[Address], info: &[u8]) -> Frame {
        Frame { info: info.to_vec(), ..Frame::new(src, dest, path, true, Kind::Ui, false) }
    }

    /// The control field: one byte, or two for I and S frames modulo 128 (AX.25 2.2 Figure 4.1b:
    /// N(S) or the S bits in the first byte, N(R) and P/F in the second).
    fn control(&self, out: &mut Vec<u8>) {
        let pf = self.pf as u8;
        let (first, nr) = match self.kind {
            Kind::I { ns, nr } => ((ns & 0x7F) << 1, nr),
            Kind::Rr { nr } => (0x01, nr),
            Kind::Rnr { nr } => (0x05, nr),
            Kind::Rej { nr } => (0x09, nr),
            Kind::Srej { nr } => (0x0D, nr),
            k => return out.push(U.iter().find(|u| u.0 == k).map_or(0, |u| u.1) | pf << 4),
        };
        if self.ext {
            out.extend([first, (nr & 0x7F) << 1 | pf]);
        } else {
            out.push((first & 0x0F) | pf << 4 | (nr & 7) << 5);
        }
    }

    /// The frame's bytes without the FCS.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + 7 * self.digis.len() + self.info.len());
        self.dest.encode(&mut out, self.command, false);
        self.src.encode(&mut out, !self.command, self.digis.is_empty());
        for (i, (a, h)) in self.digis.iter().enumerate() {
            a.encode(&mut out, *h, i + 1 == self.digis.len());
        }
        self.control(&mut out);
        out.extend(self.pid);
        out.extend(&self.info);
        out
    }

    /// Parses a frame (without FCS) modulo 8; `None` if the address field or control byte is malformed.
    pub fn decode(b: &[u8]) -> Option<Frame> {
        Frame::decode_with(b, false)
    }

    /// Parses a frame; `ext`: I and S frames have the two-byte modulo 128 control field.
    pub fn decode_with(b: &[u8], ext: bool) -> Option<Frame> {
        let mut addrs = Vec::new();
        let mut i = 0;
        loop {
            let a = b.get(i..i + 7)?;
            addrs.push(Address::decode(a)?);
            i += 7;
            if a[6] & 1 != 0 {
                break;
            }
            if addrs.len() == 10 {
                return None;
            }
        }
        if addrs.len() < 2 {
            return None;
        }
        let ctl = *b.get(i)?;
        i += 1;
        let (kind, pf) = if ext && ctl & 3 != 3 {
            let c2 = *b.get(i)?;
            i += 1;
            let nr = c2 >> 1;
            let kind = if ctl & 1 == 0 {
                Kind::I { ns: ctl >> 1, nr }
            } else if ctl & 0xF0 != 0 {
                return None;
            } else {
                [Kind::Rr { nr }, Kind::Rnr { nr }, Kind::Rej { nr }, Kind::Srej { nr }][(ctl >> 2 & 3) as usize]
            };
            (kind, c2 & 1 != 0)
        } else {
            let nr = ctl >> 5;
            let kind = if ctl & 1 == 0 {
                Kind::I { ns: (ctl >> 1) & 7, nr }
            } else if ctl & 3 == 1 {
                [Kind::Rr { nr }, Kind::Rnr { nr }, Kind::Rej { nr }, Kind::Srej { nr }][(ctl >> 2 & 3) as usize]
            } else {
                U.iter().find(|u| u.1 == ctl & !0x10)?.0
            };
            (kind, ctl & 0x10 != 0)
        };
        let pid = match kind {
            Kind::I { .. } | Kind::Ui => {
                i += 1;
                Some(*b.get(i - 1)?)
            }
            _ => None,
        };
        let info = b[i..].to_vec();
        if !info.is_empty() && !matches!(kind, Kind::I { .. } | Kind::Ui | Kind::Frmr | Kind::Xid | Kind::Test) {
            return None;
        }
        let mut it = addrs.into_iter();
        let (dest, dc) = it.next()?;
        let (src, _) = it.next()?;
        Some(Frame { dest, src, digis: it.collect(), command: dc, kind, ext, pf, pid, info })
    }

    /// Every digipeater has repeated it (or there are none): it is on its last hop.
    pub fn delivered(&self) -> bool {
        self.digis.iter().all(|d| d.1)
    }

    /// The path back to the sender: the digipeaters in reverse order.
    pub fn return_path(&self) -> Vec<Address> {
        self.digis.iter().rev().map(|d| d.0.clone()).collect()
    }

    /// One line for a traffic monitor: `OZ1ABC>OZ2BBS-1,DIGI*: <I C P S2 R1> text`.
    pub fn describe(&self) -> String {
        let path: String = self.digis.iter().map(|(a, h)| format!(",{a}{}", if *h { "*" } else { "" })).collect();
        let cr = if self.command { "C" } else { "R" };
        let pf = match (self.pf, self.command) {
            (false, _) => "",
            (true, true) => " P",
            (true, false) => " F",
        };
        let kind = match self.kind {
            Kind::I { ns, nr } => format!("I {cr}{pf} S{ns} R{nr}"),
            Kind::Rr { nr } => format!("RR {cr}{pf} R{nr}"),
            Kind::Rnr { nr } => format!("RNR {cr}{pf} R{nr}"),
            Kind::Rej { nr } => format!("REJ {cr}{pf} R{nr}"),
            Kind::Srej { nr } => format!("SREJ {cr}{pf} R{nr}"),
            k => format!("{} {cr}{pf}", format!("{k:?}").to_uppercase()),
        };
        let text: String = self.info.iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else if c == b'\r' { '|' } else { '.' }).collect();
        format!("{}>{}{path}: <{kind}> {text}", self.src, self.dest).trim_end().to_string()
    }
}

/// The XID parameters AX.25 2.2 negotiates (§4.3.3.7, §6.3.2). `None`: not sent (keep the
/// current value). Only implicit reject (REJ) and half duplex are offered: that is what [`crate::Link`] does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Xid {
    /// Modulo 128 (else 8).
    pub modulo128: bool,
    /// Longest info field the sender takes, in bytes (sent as bits).
    pub n1: Option<usize>,
    /// Window the sender takes (k).
    pub k: Option<usize>,
    /// Acknowledgement timer T1, milliseconds.
    pub t1_ms: Option<u32>,
    /// Retries (N2).
    pub n2: Option<u32>,
}

impl Xid {
    /// The info field: FI 0x82, GI 0x80, the group length, then PI/PL/PV in ascending order.
    /// Bit fields follow the spec's Figure 4.6 byte by byte; numbers are high byte first.
    pub fn encode(&self) -> Vec<u8> {
        let mut p = vec![2, 2, 0x00, 0x21, 3, 3, 0x82, if self.modulo128 { 0xA8 } else { 0xA4 }, 0x02];
        let mut num = |pi: u8, v: u32| {
            let bytes = v.to_be_bytes();
            let skip = bytes.iter().take(3).take_while(|&&b| b == 0).count();
            p.push(pi);
            p.push((4 - skip) as u8);
            p.extend(&bytes[skip..]);
        };
        if let Some(n1) = self.n1 {
            num(6, (n1 * 8).min(u32::MAX as usize) as u32);
        }
        if let Some(k) = self.k {
            num(8, k.min(127) as u32);
        }
        if let Some(t) = self.t1_ms {
            num(9, t);
        }
        if let Some(n) = self.n2 {
            num(10, n);
        }
        let mut out = vec![0x82, 0x80];
        out.extend((p.len() as u16).to_be_bytes());
        out.extend(p);
        out
    }

    /// Reads an XID info field; `None` if it is not the general-purpose parameter group. Unknown
    /// parameters are skipped, as the spec asks.
    pub fn decode(b: &[u8]) -> Option<Xid> {
        if b.len() < 4 || b[0] != 0x82 || b[1] != 0x80 {
            return None;
        }
        let gl = u16::from_be_bytes([b[2], b[3]]) as usize;
        let mut p = b.get(4..4 + gl)?;
        let mut x = Xid::default();
        while p.len() >= 2 {
            let (pi, pl) = (p[0], p[1] as usize);
            let v = p.get(2..2 + pl)?;
            let num = || v.iter().fold(0u32, |a, &b| a.wrapping_shl(8) | u32::from(b));
            match pi {
                3 if pl >= 2 => x.modulo128 = v[1] & 0x08 != 0 && v[1] & 0x04 == 0,
                6 if pl > 0 => x.n1 = Some(num() as usize / 8),
                8 if pl > 0 => x.k = Some((num() & 0x7F) as usize),
                9 if pl > 0 => x.t1_ms = Some(num()),
                10 if pl > 0 => x.n2 = Some(num()),
                _ => {}
            }
            p = &p[2 + pl..];
        }
        Some(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Address {
        Address::parse(s).unwrap()
    }

    #[test]
    fn addresses() {
        assert_eq!(a("oz1abc-1"), Address { call: "OZ1ABC".into(), ssid: 1 });
        assert_eq!(a("OZ1ABC").to_string(), "OZ1ABC");
        assert_eq!(a("N0CALL-15").to_string(), "N0CALL-15");
        for bad in ["", "TOOLONG1", "OZ1ABC-16", "OZ1-X", "OZ/1"] {
            assert!(Address::parse(bad).is_err(), "{bad}");
        }
    }

    /// A UI frame laid out byte by byte as in AX.25 2.2 §3.12: shifted ASCII, SSID bytes with the
    /// reserved bits, command bits on the destination, the extension bit on the last digipeater.
    #[test]
    fn ui_frame_bytes() {
        let mut f = Frame::ui(&a("OZ1ABC-9"), &a("APRS"), &[a("WIDE1-1")], b">hi");
        f.digis[0].1 = true;
        let b = f.encode();
        let want = [
            b'A' << 1, b'P' << 1, b'R' << 1, b'S' << 1, b' ' << 1, b' ' << 1, 0xE0,
            b'O' << 1, b'Z' << 1, b'1' << 1, b'A' << 1, b'B' << 1, b'C' << 1, 0x72,
            b'W' << 1, b'I' << 1, b'D' << 1, b'E' << 1, b'1' << 1, b' ' << 1, 0xE3,
            0x03, 0xF0, b'>', b'h', b'i',
        ];
        assert_eq!(b, want);
        assert_eq!(Frame::decode(&b).unwrap(), f);
        assert_eq!(f.describe(), "OZ1ABC-9>APRS,WIDE1-1*: <UI C> >hi");
        assert!(f.delivered());
    }

    #[test]
    fn control_fields_round_trip() {
        let (me, you) = (a("OZ1ABC"), a("OZ2BBS-1"));
        let kinds = [
            Kind::I { ns: 5, nr: 3 }, Kind::Rr { nr: 7 }, Kind::Rnr { nr: 0 }, Kind::Rej { nr: 2 }, Kind::Srej { nr: 1 },
            Kind::Sabm, Kind::Sabme, Kind::Disc, Kind::Dm, Kind::Ua, Kind::Frmr, Kind::Ui, Kind::Xid, Kind::Test,
        ];
        for k in kinds {
            for (command, pf) in [(true, true), (false, false), (false, true)] {
                let mut f = Frame::new(&me, &you, &[a("DIGI"), a("RELAY-2")], command, k, pf);
                if matches!(k, Kind::I { .. } | Kind::Ui) {
                    f.info = b"data".to_vec();
                }
                assert_eq!(Frame::decode(&f.encode()).as_ref(), Some(&f), "{k:?}");
            }
        }
        // Known control bytes: SABM with P, UA with F, RR R5 response, I S2 R1.
        let ctl = |k, pf| Frame::new(&me, &you, &[], true, k, pf).encode()[14];
        assert_eq!([ctl(Kind::Sabm, true), ctl(Kind::Ua, true), ctl(Kind::Rr { nr: 5 }, false), ctl(Kind::I { ns: 2, nr: 1 }, false)], [0x3F, 0x73, 0xA1, 0x24]);
        // The shortest frame (RR, 15 bytes + FCS) still deframes.
        let rr = Frame::new(&me, &you, &[], false, Kind::Rr { nr: 0 }, false).encode();
        assert_eq!(rr.len(), 15);
        let mut d = crate::HdlcDeframer::default();
        let got: Vec<_> = crate::hdlc_bits(&[&crate::with_fcs(&rr)], 2, 2).into_iter().filter_map(|b| d.push(b)).collect();
        assert_eq!(got, vec![rr]);
    }

    /// Modulo 128: two-byte control fields for I and S frames (AX.25 2.2 Figure 4.1b), one byte for U.
    #[test]
    fn modulo_128_control_fields() {
        let (me, you) = (a("OZ1ABC"), a("OZ2BBS-1"));
        let ctl = |k, pf| {
            let mut f = Frame::new(&me, &you, &[], true, k, pf);
            f.ext = true;
            f.encode()[14..].to_vec()
        };
        // I N(S)=100 N(R)=77 P: bits 1–7 N(S), bit 8 P, bits 9–15 N(R).
        assert_eq!(ctl(Kind::I { ns: 100, nr: 77 }, true)[..2], [100 << 1, 77 << 1 | 1]);
        assert_eq!(ctl(Kind::Rej { nr: 127 }, false), [0x09, 0xFE]);
        assert_eq!(ctl(Kind::Sabme, true), [0x7F]);
        for k in [Kind::I { ns: 99, nr: 120 }, Kind::Rr { nr: 64 }, Kind::Rnr { nr: 3 }, Kind::Srej { nr: 126 }, Kind::Ua, Kind::Disc] {
            for pf in [false, true] {
                let mut f = Frame::new(&me, &you, &[a("DIGI")], false, k, pf);
                f.ext = true;
                if matches!(k, Kind::I { .. }) {
                    f.info = b"data".to_vec();
                }
                assert_eq!(Frame::decode_with(&f.encode(), true).as_ref(), Some(&f), "{k:?}");
            }
        }
        // A modulo 128 RR read as modulo 8 has a stray byte: refused rather than misread.
        let mut rr = Frame::new(&me, &you, &[], false, Kind::Rr { nr: 64 }, false);
        rr.ext = true;
        assert!(Frame::decode(&rr.encode()).is_none());
        // Reserved bits in a modulo 128 S frame.
        let mut bad = rr.encode();
        bad[14] |= 0x40;
        assert!(Frame::decode_with(&bad, true).is_none());
    }

    /// The XID info field of the spec's Figure 4.6 reads back; ours round-trips; junk is refused.
    #[test]
    fn xid_parameters() {
        let fig = [0x82, 0x80, 0x00, 0x17, 0x02, 0x02, 0x00, 0x20, 0x03, 0x03, 0x86, 0xA8, 0x02, 0x06, 0x02, 0x04, 0x00, 0x08, 0x01, 0x02, 0x09, 0x02, 0x10, 0x00, 0x0A, 0x01, 0x03];
        assert_eq!(Xid::decode(&fig), Some(Xid { modulo128: true, n1: Some(128), k: Some(2), t1_ms: Some(4096), n2: Some(3) }));
        let x = Xid { modulo128: false, n1: Some(256), k: Some(7), t1_ms: Some(3000), n2: Some(10) };
        assert_eq!(Xid::decode(&x.encode()), Some(x.clone()));
        assert_eq!(&x.encode()[4..9], [2, 2, 0x00, 0x21, 3], "classes: balanced ABM, half duplex");
        assert_eq!(Xid::decode(&[0x82, 0x80, 0, 0]), Some(Xid::default()));
        assert!(Xid::decode(&[0x81, 0x80, 0, 0]).is_none());
        assert!(Xid::decode(&[0x82, 0x80, 0, 9, 6, 2, 1]).is_none(), "shorter than its group length");
    }

    #[test]
    fn rejects_malformed() {
        let f = Frame::ui(&a("OZ1ABC"), &a("CQ"), &[], b"x").encode();
        assert!(Frame::decode(&f[..10]).is_none(), "short address");
        let mut one = f.clone();
        one[6] |= 1; // address field ends after the destination
        assert!(Frame::decode(&one).is_none());
        let mut bad = f.clone();
        bad[14] = 0xFF; // no such U frame
        assert!(Frame::decode(&bad).is_none());
        let mut rr = Frame::new(&a("OZ1ABC"), &a("CQ"), &[], true, Kind::Rr { nr: 1 }, false).encode();
        rr.push(1); // info on an S frame
        assert!(Frame::decode(&rr).is_none());
    }
}
