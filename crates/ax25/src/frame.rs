//! AX.25 frames (AX.25 2.2 §3–§4): the address field, the mod-8 control field, PID and info.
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

/// Frame type and its sequence numbers (modulo 8).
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
    /// Poll (in a command) or final (in a response).
    pub pf: bool,
    /// I and UI frames only.
    pub pid: Option<u8>,
    pub info: Vec<u8>,
}

impl Frame {
    pub fn new(src: &Address, dest: &Address, path: &[Address], command: bool, kind: Kind, pf: bool) -> Frame {
        let pid = matches!(kind, Kind::I { .. } | Kind::Ui).then_some(PID_NONE);
        Frame { dest: dest.clone(), src: src.clone(), digis: path.iter().map(|a| (a.clone(), false)).collect(), command, kind, pf, pid, info: Vec::new() }
    }

    /// A UI frame (unconnected: beacons, APRS).
    pub fn ui(src: &Address, dest: &Address, path: &[Address], info: &[u8]) -> Frame {
        Frame { info: info.to_vec(), ..Frame::new(src, dest, path, true, Kind::Ui, false) }
    }

    fn control(&self) -> u8 {
        let pf = (self.pf as u8) << 4;
        let s = |ss: u8, nr: u8| 0x01 | ss << 2 | pf | (nr & 7) << 5;
        match self.kind {
            Kind::I { ns, nr } => (ns & 7) << 1 | pf | (nr & 7) << 5,
            Kind::Rr { nr } => s(0, nr),
            Kind::Rnr { nr } => s(1, nr),
            Kind::Rej { nr } => s(2, nr),
            Kind::Srej { nr } => s(3, nr),
            k => U.iter().find(|u| u.0 == k).map_or(0, |u| u.1) | pf,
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
        out.push(self.control());
        out.extend(self.pid);
        out.extend(&self.info);
        out
    }

    /// Parses a frame (without FCS); `None` if the address field or control byte is malformed.
    pub fn decode(b: &[u8]) -> Option<Frame> {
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
        let pf = ctl & 0x10 != 0;
        let nr = ctl >> 5;
        let kind = if ctl & 1 == 0 {
            Kind::I { ns: (ctl >> 1) & 7, nr }
        } else if ctl & 3 == 1 {
            [Kind::Rr { nr }, Kind::Rnr { nr }, Kind::Rej { nr }, Kind::Srej { nr }][(ctl >> 2 & 3) as usize]
        } else {
            U.iter().find(|u| u.1 == ctl & !0x10)?.0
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
        Some(Frame { dest, src, digis: it.collect(), command: dc, kind, pf, pid, info })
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
