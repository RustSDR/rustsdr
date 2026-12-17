//! NXDN (NXDN TS 1-A): FDMA frames of 384 bits (80 ms at 4800 bps, 40 ms at 9600 bps): frame sync
//! word, LICH, SACCH (60) and 4 × 72 voice bits or FACCH1 (2 × 144). Traffic channels, the
//! Type-C trunking control channel's CAC (TS 1-C; docs/specs/nxdn-cc.md): call assignments, site
//! information, and the Type-D (IDAS) SCCH that replaces the SACCH on its repeaters (TS 1-E).

use crate::fec::*;
use crate::{Digital, Found, Front, HANG, Levels, Voice, air, secs};

/// Frame sync word (table 4.4-2).
pub const FSW: u64 = 0xCDF59;
pub const FRAME_SYMS: i64 = 192;
/// Message types (table 6.4-1).
pub const VCALL: u8 = 0x01;
pub const VCALL_ASSGN: u8 = 0x04;
pub const VCALL_ASSGN_DUP: u8 = 0x05;
pub const TX_REL: u8 = 0x08;
pub const DCALL_ASSGN_DUP: u8 = 0x0D;
pub const DCALL_ASSGN: u8 = 0x0E;
pub const DISC: u8 = 0x11;
pub const SITE_INFO: u8 = 0x18;
pub const SRV_INFO: u8 = 0x19;
pub const CCH_INFO: u8 = 0x1A;
pub const ADJ_SITE_INFO: u8 = 0x1B;
pub const FAIL_STAT_INFO: u8 = 0x1C;
pub const GRP_REG_RESP: u8 = 0x24;
const CAC_P: ([bool; 7], [bool; 7]) = ([true; 7], [true, false, true, true, true, false, true]);
const SACCH_P: ([bool; 6], [bool; 6]) = ([true; 6], [true, true, false, true, true, false]);
const FACCH1_P: ([bool; 2], [bool; 2]) = ([true; 2], [false, true]);

/// Block interleaver: written in rows of `cols`, read in columns (figure 4.5-11).
pub fn interleave(b: &[bool], cols: usize) -> Vec<bool> {
    let rows = b.len() / cols;
    (0..b.len())
        .map(|k| b[(k % rows) * cols + k / rows])
        .collect()
}

fn deinterleave(b: &[bool], cols: usize) -> Vec<bool> {
    let rows = b.len() / cols;
    let mut out = vec![false; b.len()];
    for (k, &x) in b.iter().enumerate() {
        out[(k % rows) * cols + k / rows] = x;
    }
    out
}

/// LICH: 7 bits + even parity over the 4 most significant (figure 4.5-7).
pub fn lich_bits(lich: u8) -> Vec<bool> {
    let mut b = bits(lich as u64, 7);
    b.push(b[..4].iter().filter(|&&x| x).count() % 2 == 1);
    b
}

/// SACCH: SR (8) + 18 message bits → CRC-6 → tail → convolutional → punctured to 60 → interleaved.
pub fn sacch_encode(sr: u8, data: &[bool]) -> Vec<bool> {
    let mut b = bits(sr as u64, 8);
    b.extend_from_slice(&data[..18]);
    b.extend(bits(crc(&b, 0x27, 6, 0x3F), 6));
    b.extend([false; 4]);
    interleave(&puncture(&conv_encode(&b), &SACCH_P.0, &SACCH_P.1), 12)
}

pub fn sacch_decode(tx: &[bool]) -> Option<(u8, Vec<bool>)> {
    let d = viterbi(&depuncture(
        &deinterleave(tx, 12),
        72,
        &SACCH_P.0,
        &SACCH_P.1,
    ));
    (crc(&d[..26], 0x27, 6, 0x3F) == val(&d[26..32]))
        .then(|| (val(&d[..8]) as u8, d[8..26].to_vec()))
}

/// FACCH1: 80 message bits → CRC-12 → tail → convolutional → punctured to 144 → interleaved.
pub fn facch1_encode(msg: &[u8; 10]) -> Vec<bool> {
    let mut b = bytes_to_bits(msg);
    b.extend(bits(crc(&b, 0x80F, 12, 0xFFF), 12));
    b.extend([false; 4]);
    interleave(&puncture(&conv_encode(&b), &FACCH1_P.0, &FACCH1_P.1), 16)
}

pub fn facch1_decode(tx: &[bool]) -> Option<[u8; 10]> {
    let d = viterbi(&depuncture(
        &deinterleave(tx, 16),
        192,
        &FACCH1_P.0,
        &FACCH1_P.1,
    ));
    (crc(&d[..80], 0x80F, 12, 0xFFF) == val(&d[80..92]))
        .then(|| bits_to_bytes(&d[..80]).try_into().ok())
        .flatten()
}

/// CAC (TS 1-A §4.5.1.1): SR + 18 octets + 3 null bits → CRC-16 → tail → K = 5 code →
/// punctured to 300 → interleaved in rows of 12 (direction confirmed, nxdn-cc.md P6).
pub fn cac_encode(sr: u8, l3: &[u8; 18]) -> Vec<bool> {
    let mut b = bits(sr as u64, 8);
    b.extend(bytes_to_bits(l3));
    b.extend([false; 3]);
    b.extend(bits(crc(&b, 0x1021, 16, 0xFFFF), 16));
    b.extend([false; 4]);
    interleave(&puncture(&conv_encode(&b), &CAC_P.0, &CAC_P.1), 12)
}

pub fn cac_decode(tx: &[bool]) -> Option<(u8, [u8; 18])> {
    let d = viterbi(&depuncture(&deinterleave(tx, 12), 350, &CAC_P.0, &CAC_P.1));
    (crc(&d[..155], 0x1021, 16, 0xFFFF) == val(&d[155..171]))
        .then(|| {
            Some((
                val(&d[..8]) as u8,
                bits_to_bytes(&d[8..152]).try_into().ok()?,
            ))
        })
        .flatten()
}

/// Type-D SCCH (TS 1-E §4.5.1.1): 25 bits + CRC-7 + tail → K = 5 code → SACCH puncturing → 60.
pub fn scch_decode(tx: &[bool]) -> Option<u32> {
    let d = viterbi(&depuncture(
        &deinterleave(tx, 12),
        72,
        &SACCH_P.0,
        &SACCH_P.1,
    ));
    (crc(&d[..25], 0x09, 7, 0x7F) == val(&d[25..32])).then(|| val(&d[..25]) as u32)
}

/// Location ID (24 bits) → category letter, system code, site code.
fn loc_parts(id: u32) -> (&'static str, u32, u32) {
    let (cat, sys_bits) = match id >> 22 {
        0 => ("G", 10),
        2 => ("R", 14),
        1 => ("L", 17),
        _ => ("?", 10),
    };
    let rest = id & 0x3F_FFFF;
    (
        cat,
        rest >> (22 - sys_bits),
        rest & ((1 << (22 - sys_bits)) - 1),
    )
}

/// Location ID (24 bits) → "G 5/17" (category, system code, site code).
pub fn location(id: u32) -> String {
    let (cat, sys, site) = loc_parts(id);
    format!("{cat} {sys}/{site}")
}

/// Direct Frequency Assignment [U] (nxdn-cc.md §6.2): Channel Access Information (24 bits) and a
/// frequency number → Hz. `None` for system-defined steps/bases and the uncertain 750 MHz base.
pub fn dfa_hz(cai: u32, n: u16) -> Option<f64> {
    let step = match cai >> 21 & 3 {
        2 => 1250.0,
        3 => 3125.0,
        _ => return None,
    };
    let base = match cai >> 18 & 7 {
        1 => 100e6,
        2 => 330e6,
        3 => 400e6,
        _ => return None,
    };
    Some(base + n as f64 * step)
}

/// Unit or group ID, special values by name (§5.7).
fn id_name(v: u32) -> String {
    match v {
        0xFFF0 => "TC".into(),
        0xFFF1 | 0xFFF5 => "PSTN".into(),
        0xFFFF => "all".into(),
        _ => v.to_string(),
    }
}

/// Call Timer (6 bits).
fn call_timer(n: u8) -> String {
    match n {
        0 => "unspecified".into(),
        1..=12 => format!("{} s", 15 * n as u32),
        13..=26 => format!("{} s", 180 + 30 * (n as u32 - 12)),
        _ => "reserved".into(),
    }
}

/// Cause (DISC) and Cause (MM): type (bits 6–4) and indication (3–0).
fn cause(c: u8) -> String {
    match (c >> 4 & 7, c & 0xF) {
        (0, 1) => "accepted",
        (0, 4) => "location accepted, group failed",
        (0, 5) => "location accepted, group refused",
        (0, 6) => "failed",
        (0, 8) => "refused",
        (1, 0) => "by the user",
        (1, 1) => "by PSTN",
        (1, 4) => "unit timer",
        (1, _) => "by the unit",
        (2, 0) => "TC timer",
        (2, _) => "by the TC",
        (5, 0) => "channel unavailable",
        (5, _) => "resource unavailable",
        (6, 1) => "unsupported service",
        (6, _) => "service unavailable",
        (7, _) => "procedure error",
        _ => return format!("cause {c:#04X}"),
    }
    .into()
}

/// Service Information (16 flags, SIF1 = MSB).
fn services(f: u32) -> String {
    const SIF: [&str; 12] = [
        "multi-site",
        "multi-system",
        "location registration",
        "group registration",
        "authentication",
        "composite control channel",
        "voice",
        "data",
        "short data",
        "status",
        "PSTN",
        "IP",
    ];
    let s: Vec<&str> = (0..12)
        .filter(|i| f >> (15 - i) & 1 == 1)
        .map(|i| SIF[i])
        .collect();
    s.join(", ")
}

/// Restriction Information (24 bits): what is set, or empty.
fn restrictions(r: u32) -> String {
    let s: Vec<&str> = [
        (23, "access restricted"),
        (22, "maintenance"),
        (11, "location registration restricted"),
        (10, "calls restricted"),
        (0, "isolated"),
    ]
    .into_iter()
    .filter(|(b, _)| r >> b & 1 == 1)
    .map(|(_, n)| n)
    .collect();
    s.join(", ")
}

struct Call {
    group: bool,
    src: u32,
    dst: u32,
    encrypted: bool,
    /// 9600 bit/s full-rate voice (EFR): followed and shown, audio not supported.
    efr: bool,
    start: i64,
    last: i64,
}

pub struct Nxdn {
    name: &'static str,
    lv: Levels,
    pending: Option<i64>,
    call: Option<Call>,
    sacch: [Option<Vec<bool>>; 4],
    ran: Option<u8>,
    /// Type-C site (location ID) from SITE_INFO.
    site: Option<u32>,
    /// SITE_INFO's Channel Access Information (bit 23 = DFA mode [U]); `None` before SITE_INFO.
    cai: Option<u32>,
    /// The site's 1st and 2nd control channel (0 = none).
    ccs: [u16; 2],
    /// RF channel type 11 with a SACCH: a Type-C composite control channel carrying a call.
    composite: bool,
    /// Type-D Site ID (8-bit reading, nxdn-cc.md open question 4).
    d_site: Option<u8>,
    /// When the last SCCH decoded.
    d_last: Option<i64>,
    /// Control messages reported lately (assignments repeat every Tr_dup).
    seen: Vec<(String, i64)>,
    pub voice: Vec<Voice>,
}

impl Nxdn {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            lv: Levels { dc: 0.0, gain: 1.0 },
            pending: None,
            call: None,
            sacch: Default::default(),
            ran: None,
            site: None,
            cai: None,
            ccs: [0; 2],
            composite: false,
            d_site: None,
            d_last: None,
            seen: Vec::new(),
            voice: Vec::new(),
        }
    }

    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        if self
            .pending
            .is_none_or(|p| (s.start - p).abs() <= 2 * f.sps)
        {
            self.pending = Some(s.start);
            self.lv = s.lv;
        }
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        let now = f.now();
        if let Some(s) = self.pending
            && now >= s + (FRAME_SYMS - 1) * f.sps + f.sps / 2
        {
            self.pending = None;
            self.frame(f, s, out);
        }
        if now % 480 == 0 && self.call.as_ref().is_some_and(|c| now - c.last > HANG) {
            self.end(out);
        }
    }

    fn ev(&self, kind: &str) -> Digital {
        let mut d = Digital {
            protocol: self.name.into(),
            kind: kind.into(),
            ran: self.ran,
            ..Default::default()
        };
        if let Some(c) = &self.call {
            d.call = if c.group { "group" } else { "private" }.into();
            (d.src, d.dst, d.encrypted) = (c.src, c.dst, c.encrypted);
            d.duration_s = Some(secs(c.last - c.start) + 0.08);
        }
        d
    }

    fn end(&mut self, out: &mut Vec<Digital>) {
        if self.call.is_some() {
            out.push(self.ev("voice_end"));
        }
        self.call = None;
        self.sacch = Default::default();
    }

    fn frame(&mut self, f: &Front, s: i64, out: &mut Vec<Digital>) {
        let Some(mut d) = f.dibits(s + 10 * f.sps, 182, &self.lv) else {
            return;
        };
        // The scrambler inverts symbols (flips the sign bit of the dibit).
        for (x, inv) in d.iter_mut().zip(nxdn_scramble_seq(182)) {
            *x ^= (inv as u8) << 1;
        }
        let b: Vec<bool> = d.iter().flat_map(|&x| [x >> 1 == 1, x & 1 == 1]).collect();
        let lich: Vec<bool> = d[..8].iter().map(|&x| x >> 1 == 1).collect();
        if lich_bits(val(&lich[..7]) as u8) != lich {
            return;
        }
        let l = val(&lich[..7]) as u8;
        let (rf, usc, steal) = (l >> 5, l >> 3 & 3, l >> 1 & 3);
        if rf == 0 {
            // Outbound CAC only (direction bit 1, functional 00; normal, idle or common data).
            // Inbound frames are coded differently.
            if l & 1 == 1
                && usc == 0
                && steal != 3
                && let Some((sr, l3)) = cac_decode(&b[16..316])
            {
                self.ran = Some(sr & 0x3F);
                // SR bit 6: dual format, two 9-octet messages.
                if sr & 0x40 != 0 {
                    self.control(s, &l3[..9], out);
                    self.control(s, &l3[9..], out);
                } else {
                    self.control(s, &l3, out);
                }
            }
            return;
        }
        // UDCH frames (functional 01) have no SACCH; Type-D's single SCCH sits there anyway.
        let sacch = if usc == 1 {
            None
        } else {
            sacch_decode(&b[16..76])
        };
        // RF type 11: Type-C composite control (SACCH CRC-6 passes) or Type-D (SCCH CRC-7).
        self.composite = rf == 3 && sacch.is_some();
        if rf == 3
            && sacch.is_none()
            && let Some(v) = scch_decode(&b[16..76])
        {
            // CRC-7 alone passes on noise 1 time in 128: believe two SCCHs in a row.
            if self.d_last.is_some_and(|t| s - t <= 2 * FRAME_SYMS * f.sps) {
                self.scch(s, v, out);
            }
            self.d_last = Some(s);
        }
        // shortcut: data frames (UDCH/FACCH2) are not decoded.
        if usc == 1 {
            return;
        }
        if let Some(c) = &mut self.call {
            c.last = s;
        }
        if let Some((sr, data)) = sacch {
            self.ran = Some(sr & 0x3F);
            // Superframe SACCH: four 18-bit quarters, structure 3 (first) … 0 (last).
            if usc >= 2 {
                let q = 3 - (sr >> 6) as usize;
                if q == 0 {
                    self.sacch = Default::default();
                }
                self.sacch[q] = Some(data);
                if q == 3 && self.sacch.iter().all(Option::is_some) {
                    let m: Vec<bool> = self.sacch.iter().flatten().flatten().copied().collect();
                    self.message(s, &bits_to_bytes(&m), out);
                }
            }
        }
        for (half, at) in [(0b10u8, 76), (0b01, 220)] {
            // Steal flag: 11 = voice only, 10 = second half FACCH1, 01 = first half, 00 = both.
            if steal & half == 0 {
                if let Some(m) = facch1_decode(&b[at..at + 144]) {
                    self.message(s, &m, out);
                }
            } else if let Some(c) = self.call.as_ref().filter(|c| !c.efr) {
                // Two AMBE+2 frames; muted until the call (and its cipher type) is known.
                for f in b[at..at + 144].chunks(72) {
                    self.voice.push(Voice {
                        protocol: self.name,
                        slot: 0,
                        frame: air(f),
                        encrypted: c.encrypted,
                    });
                }
            }
        }
    }

    fn message(&mut self, s: i64, m: &[u8], out: &mut Vec<Digital>) {
        let t = m[0] & 0x3F;
        // A composite control channel sends control messages in its SACCH/FACCH1 (§3.2).
        if self.composite
            && matches!(
                t,
                VCALL_ASSGN | VCALL_ASSGN_DUP | SRV_INFO | CCH_INFO | ADJ_SITE_INFO
            )
        {
            return self.control(s, m, out);
        }
        match t {
            VCALL => {
                let call_type = m[2] >> 5;
                let src = u16::from_be_bytes([m[3], m[4]]) as u32;
                let dst = u16::from_be_bytes([m[5], m[6]]) as u32;
                if self
                    .call
                    .as_ref()
                    .is_some_and(|c| (c.src, c.dst) == (src, dst))
                {
                    return;
                }
                if self.call.is_some() {
                    self.end(out);
                }
                self.call = Some(Call {
                    // Broadcast and conference calls are group calls (table 6.5-8).
                    group: call_type <= 1,
                    src,
                    dst,
                    encrypted: m[7] >> 6 != 0,
                    efr: m[2] & 7 == 3,
                    start: s,
                    last: s,
                });
                let mut d = self.ev("voice_start");
                if m[2] & 7 == 3 {
                    d.info = Some("full-rate voice (EFR): audio not supported".into());
                }
                out.push(d);
            }
            TX_REL | DISC => {
                let mut d = self.ev("release");
                (d.trunk, d.system) = (Some("nxdn".into()), self.system());
                out.push(d);
                self.end(out);
            }
            _ => {}
        }
    }

    /// System key: channel tables and talkgroups serve every site of a system, so the site code
    /// is left out (nxdn-cc.md §7.1); the site is in the `site` event's info.
    fn system(&self) -> Option<String> {
        Some(match self.site {
            Some(l) => {
                let (cat, sys, _) = loc_parts(l);
                format!("NXDN {cat} {sys}")
            }
            None => format!("NXDN RAN {}", self.ran?),
        })
    }

    /// A channel number, or its frequency when the air gave one.
    fn chan(ch: u16, hz: Option<f64>) -> String {
        match hz {
            Some(f) => format!("{:.5} MHz", f / 1e6),
            None => format!("channel {ch}"),
        }
    }

    /// One RCCH message (Type-C), single format (18 octets) or one half of a dual (9 octets).
    fn control(&mut self, s: i64, m: &[u8], out: &mut Vec<Digital>) {
        let mut d = Digital {
            protocol: self.name.into(),
            kind: "control".into(),
            ran: self.ran,
            trunk: Some("nxdn".into()),
            ..Default::default()
        };
        let at = |i: usize| m.get(i).copied().unwrap_or(0);
        let u16at = |i: usize| u16::from_be_bytes([at(i), at(i + 1)]);
        let u24at = |i: usize| (at(i) as u32) << 16 | (u16at(i + 1) as u32);
        let ch10 = |i: usize| u16at(i) & 0x3FF;
        let dfa = self.cai.filter(|c| c >> 23 == 1);
        let info = match at(0) & 0x3F {
            op @ (VCALL_ASSGN | VCALL_ASSGN_DUP | DCALL_ASSGN | DCALL_ASSGN_DUP) => {
                let data = matches!(op, DCALL_ASSGN | DCALL_ASSGN_DUP);
                let group = m[2] >> 5 <= 1;
                d.call = if data {
                    "data"
                } else if group {
                    "group"
                } else {
                    "private"
                }
                .into();
                (d.src, d.dst) = (u16at(3) as u32, u16at(5) as u32);
                d.emergency = m[1] & 0x80 != 0;
                d.late_entry = matches!(op, VCALL_ASSGN_DUP | DCALL_ASSGN_DUP);
                // shortcut: before the first SITE_INFO the v1.3 channel mode is assumed (the spec
                // would hold the grant); a DFA system shows wrong channels until SITE_INFO, which
                // comes every superframe.
                let ch = match dfa {
                    // DFA [U]: OFN in octets 8–9, so at least 12 octets (single format).
                    Some(cai) if m.len() >= 12 => {
                        d.freq_hz = dfa_hz(cai, u16at(8));
                        u16at(8)
                    }
                    Some(_) => return,
                    None => ch10(7),
                };
                d.channel = (ch != 0).then_some(ch);
                // Voice/Data Call Option bits 2–0: the traffic channel's rate, per grant.
                let (rate, mode) = match m[2] & 7 {
                    0 => (Some("NXDN48"), "4800 bit/s"),
                    2 => (Some("NXDN96"), "9600 bit/s"),
                    3 if !data => (Some("NXDN96"), "9600 bit/s EFR, audio not supported"),
                    _ => (None, "reserved mode"),
                };
                // A grant on the control channel's own number is the composite control channel
                // (we hear it here already); a reserved mode is shown, not tuned.
                if let Some(r) = rate
                    && d.channel.is_some_and(|c| !self.ccs.contains(&c))
                {
                    // The voice receiver takes the grant's protocol: the call's rate.
                    (d.kind, d.protocol) = ("grant".into(), r.into());
                }
                format!(
                    "{} call assignment: {} › {}{} on {} ({mode}, call timer {})",
                    if data { "data" } else { "voice" },
                    id_name(d.src),
                    if group { "group " } else { "" },
                    id_name(d.dst),
                    Self::chan(ch, d.freq_hz),
                    call_timer(m[7] >> 2)
                )
            }
            // On the RCCH a DISC cancels a service for one radio; no channel is freed (P3).
            DISC => {
                (d.src, d.dst) = (u16at(3) as u32, u16at(5) as u32);
                format!(
                    "service cancelled for {} ({})",
                    id_name(d.dst),
                    cause(at(7))
                )
            }
            SITE_INFO if m.len() >= 18 => {
                let l = u24at(1);
                self.site = Some(l);
                let cai = u24at(11);
                self.cai = Some(cai);
                let (_, _, site) = loc_parts(l);
                let adj = m[15] >> 4;
                let mut i = format!("site {}", location(l));
                if cai >> 23 == 1 {
                    // [U] In DFA mode octets 15–17 are not channel numbers.
                    self.ccs = [0; 2];
                    i += ": direct frequency assignment";
                } else {
                    // 1st control channel: octet 15 bits 3–0 ‖ octet 16 bits 7–2 (P2).
                    let cc1 = (u16at(15) >> 2) & 0x3FF;
                    let cc2 = ch10(16);
                    self.ccs = [cc1, cc2];
                    d.channel = (cc1 != 0).then_some(cc1);
                    i += &format!(": control channel {cc1}");
                    if cc2 != 0 {
                        i += &format!(", {cc2}");
                    }
                }
                i += &format!("; {adj} adjacent sites; {}", services(u16at(6) as u32));
                let r = restrictions(u24at(8));
                if !r.is_empty() {
                    i += &format!("; {r}");
                }
                // On trunked systems RAN = site code mod 64.
                if self.ran.is_some_and(|r| r as u32 != site % 64) {
                    i += &format!("; RAN {} ≠ site code", self.ran.unwrap_or(0));
                }
                d.kind = "site".into();
                i
            }
            SRV_INFO => {
                let r = restrictions(u24at(6));
                format!(
                    "services at {}: {}{}{r}",
                    location(u24at(1)),
                    services(u16at(4) as u32),
                    if r.is_empty() { "" } else { "; " }
                )
            }
            CCH_INFO => {
                let l = u24at(1);
                let f = at(4) >> 4;
                let (c1, c2, h1) = match dfa {
                    // [U] DFA: OFN1 in octets 5–6.
                    Some(cai) => (u16at(5), 0, dfa_hz(cai, u16at(5))),
                    None => (ch10(4), ch10(6), None),
                };
                let cc = Self::chan(c1, h1);
                let i = match f {
                    8 if c2 != 0 => format!("current control {cc}, {c2}"),
                    8 => format!("current control {cc}"),
                    4 => format!("control channel moving to {cc}"),
                    2 => format!("new candidate control channel {cc}"),
                    1 => format!("{cc} no longer a control channel"),
                    _ => format!("control channel information {f:#X}"),
                };
                // "New" on our own site: the control-channel hunter goes there.
                // shortcut: moves at once instead of when the present channel goes quiet.
                if f == 4 && self.site == Some(l) {
                    (d.kind, d.channel, d.freq_hz) = ("site".into(), Some(c1), h1);
                }
                format!("{} {i}", location(l))
            }
            ADJ_SITE_INFO => {
                // 5-octet entries (6 in DFA mode); stop at the first all-zero one.
                let n = if dfa.is_some() { 6 } else { 5 };
                let sites: Vec<String> = (1..m.len().saturating_sub(n - 1))
                    .step_by(n)
                    .map(|i| &m[i..i + n])
                    .take_while(|e| e.iter().any(|&x| x != 0))
                    .map(|e| {
                        let ch = match dfa {
                            Some(cai) => {
                                Self::chan(0, dfa_hz(cai, u16::from_be_bytes([e[4], e[5]])))
                            }
                            None => Self::chan(u16::from_be_bytes([e[3], e[4]]) & 0x3FF, None),
                        };
                        let l = (e[0] as u32) << 16 | (e[1] as u32) << 8 | e[2] as u32;
                        format!("{} (site {}) on {ch}", location(l), e[3] >> 2 & 0xF)
                    })
                    .collect();
                format!("adjacent sites: {}", sites.join("; "))
            }
            FAIL_STAT_INFO => format!(
                "site {}{}",
                location(u24at(1)),
                if at(4) & 0x80 != 0 {
                    " in fail-soft"
                } else {
                    ": failure status"
                }
            ),
            GRP_REG_RESP => {
                (d.call, d.src, d.dst) = ("group".into(), u16at(2) as u32, u16at(4) as u32);
                format!(
                    "group registration: unit {} › group {}: {}",
                    id_name(d.src),
                    id_name(d.dst),
                    cause(at(6))
                )
            }
            // Shown by name only.
            t @ (0x01..=0x03 | 0x09 | 0x0A | 0x20 | 0x22 | 0x23 | 0x30..=0x35) => match t {
                0x01 => "voice call response",
                0x02 => "individual call paging",
                0x03 => "voice call connect response",
                0x09 => "data call response",
                0x0A => "data call paging",
                0x20 => "registration response",
                0x22 => "registration clear response",
                0x23 => "registration command",
                _ => "status / remote control",
            }
            .into(),
            // IDLE, authentication, short data, vendor and unknown messages: nothing to show.
            // shortcut: unknown types are not counted (the spec suggests a counter).
            _ => return,
        };
        (d.info, d.system) = (Some(info), self.system());
        self.report(s, d, out);
    }

    /// Reports `d` once while it keeps repeating (assignments every Tr_dup, site information every
    /// superframe); a change is a new event.
    fn report(&mut self, s: i64, d: Digital, out: &mut Vec<Digital>) {
        let key = format!(
            "{} {:?} {} {} {:?} {:?}",
            d.kind, d.system, d.src, d.dst, d.channel, d.info
        );
        self.seen.retain(|(_, t)| s - t < 2 * HANG);
        if let Some(e) = self.seen.iter_mut().find(|(k, _)| *k == key) {
            e.1 = s;
            return;
        }
        self.seen.push((key, s));
        out.push(d);
    }

    /// One Type-D SCCH message (25 bits; nxdn-cc.md §8.3).
    fn scch(&mut self, s: i64, v: u32, out: &mut Vec<Digital>) {
        let f = |at: u32, n: u32| v >> (25 - at - n) & ((1 << n) - 1);
        let (structure, f1, f2, id, last) = (f(0, 2), f(3, 5), f(8, 5), f(13, 11), f(24, 1));
        let mut d = Digital {
            protocol: self.name.into(),
            kind: "control".into(),
            trunk: Some("nxdn-d".into()),
            ..Default::default()
        };
        let info = match (structure, id) {
            (0, 2041) => {
                // Open question 4: 8-bit site code (octet 0 bits 2–0 ‖ octet 1 bits 7–3) or only
                // the 5 bits in octet 1; both shown, the 8-bit one keys the system.
                let code = f(5, 8) as u8;
                self.d_site = Some(code);
                d.kind = "site".into();
                let zone = ["?", "wide", "middle", "narrow"][f(3, 2) as usize];
                format!("Type-D site {code} (5-bit reading {f2}), {zone} zone")
            }
            (0, 2044) => format!("free repeaters {f1}, {f2}"),
            (0, 2045) => format!("repeaters {f1}, {f2} halted"),
            (0, 2046) => format!("idle repeaters {f1}, {f2}"),
            // Busy Repeater (INFO4/INFO2): the destination's call is on repeater `f1`.
            (0 | 2, 0..=2040) => {
                (d.call, d.dst) = (
                    if last == 0 { "group" } else { "private" }.into(),
                    f2 * 2048 + id,
                );
                let to = format!("{}{f2}-{id}", if last == 0 { "group " } else { "unit " });
                match f1 {
                    1..=30 if last == 0 => {
                        (d.kind, d.channel) = ("grant".into(), Some(f1 as u16));
                        format!("{to} on repeater {f1}")
                    }
                    31 => {
                        d.kind = "release".into();
                        format!("{to}: end of transmission")
                    }
                    0 if last == 1 => format!("registration command for {to}"),
                    _ => format!("{to} on repeater {f1}"),
                }
            }
            // INFO1: cipher of the call on this repeater (flag only, never decrypted).
            (3, _) => {
                if f(16, 2) != 0
                    && let Some(c) = &mut self.call
                {
                    c.encrypted = true;
                }
                return;
            }
            // shortcut: INFO3 (source unit) is not shown.
            _ => return,
        };
        d.info = Some(info);
        d.system = Some(match self.d_site {
            Some(c) => format!("NXDN-D site {c}"),
            None => "NXDN-D".into(),
        });
        self.report(s, d, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fsw_symbols() {
        // −3, +1, −3, +3, −3, −3, +3, +3, −1, +3.
        let s: Vec<f32> = crate::dibits_of(&bits(FSW, 20))
            .into_iter()
            .map(crate::symbol)
            .collect();
        assert_eq!(s, [-3.0, 1.0, -3.0, 3.0, -3.0, -3.0, 3.0, 3.0, -1.0, 3.0]);
    }

    #[test]
    fn interleaver_matches_figure() {
        // 300 bits in rows of 12: Y1 Y13 Y25 … Y289 Y2 …
        let b: Vec<bool> = (0..300).map(|i| i == 12).collect();
        assert!(interleave(&b, 12)[1]);
    }

    /// Trunking spec vector D1: a dual-format CAC with VCALL_ASSGN and its duplicate.
    #[test]
    fn d1_cac_voice_call_assignment() {
        let l3 = [
            0x04, 0x00, 0x20, 0x03, 0xE9, 0x00, 0xC8, 0x10, 0x11, 0x05, 0x00, 0x20, 0x03, 0xE9,
            0x00, 0xC8, 0x10, 0x11,
        ];
        let mut b = bits(0x45, 8);
        b.extend(bytes_to_bits(&l3));
        b.extend([false; 3]);
        assert_eq!(crc(&b, 0x1021, 16, 0xFFFF), 0x253E);
        let mut tx = cac_encode(0x45, &l3);
        assert_eq!(tx.len(), 300);
        tx[10] ^= true;
        tx[200] ^= true;
        assert_eq!(cac_decode(&tx), Some((0x45, l3)));
        let mut n = Nxdn::new("NXDN48");
        let mut out = Vec::new();
        n.ran = Some(5);
        n.control(0, &l3[..9], &mut out);
        n.control(0, &l3[9..], &mut out);
        assert_eq!(out.len(), 1, "the duplicate is the same call: {out:?}");
        let g = &out[0];
        assert_eq!(
            (g.kind.as_str(), g.call.as_str(), g.src, g.dst, g.channel),
            ("grant", "group", 1001, 200, Some(17))
        );
        assert_eq!(g.system.as_deref(), Some("NXDN RAN 5"));
        assert_eq!(location(0x00_5011), "G 5/17");
    }

    #[test]
    fn sacch_and_facch1_round_trip_with_errors() {
        let data: Vec<bool> = (0..18).map(|i| i % 4 == 1).collect();
        let mut tx = sacch_encode(0xC5, &data);
        assert_eq!(tx.len(), 60);
        tx[7] ^= true;
        assert_eq!(sacch_decode(&tx), Some((0xC5, data)));
        let msg = [1, 0, 0x20, 0x12, 0x34, 0, 0x2A, 0x80, 0, 0];
        let mut tx = facch1_encode(&msg);
        assert_eq!(tx.len(), 144);
        tx[3] ^= true;
        tx[100] ^= true;
        assert_eq!(facch1_decode(&tx), Some(msg));
        assert!(!lich_bits(0b1010111)[7]);
        assert!(lich_bits(0b1000001)[7]);
    }

    fn hex_bits(h: &str, n: usize) -> Vec<bool> {
        let b: Vec<bool> = h
            .chars()
            .flat_map(|c| bits(c.to_digit(16).unwrap() as u64, 4))
            .collect();
        b[..n].to_vec()
    }

    fn hex_bytes(h: &str) -> [u8; 18] {
        let v: Vec<u8> = h
            .split(' ')
            .map(|x| u8::from_str_radix(x, 16).unwrap())
            .collect();
        v.try_into().unwrap()
    }

    /// The pre-fix scrambler (Galois form), for the negative test.
    fn old_scramble_seq(n: usize) -> Vec<bool> {
        let mut s = 0x0E4u16;
        (0..n)
            .map(|_| {
                let out = s & 1 == 1;
                s >>= 1;
                if out {
                    s ^= 0x108;
                }
                out
            })
            .collect()
    }

    /// LICH + CAC as received (316 bits) → descrambled with `seq` → the 300 CAC bits.
    fn unscramble(rx: &[bool], seq: &[bool]) -> Vec<bool> {
        let mut b = rx.to_vec();
        for (i, &inv) in seq.iter().take(158).enumerate() {
            b[2 * i] ^= inv;
        }
        b[16..].to_vec()
    }

    /// (SR, layer 3, CRC-16, punctured, sent, LICH + CAC after scrambling) of W1–W3 (spec §9).
    const W: [(u8, &str, u64, &str, &str, &str); 3] = [
        (
            0x91,
            "18 00 50 11 49 01 93 00 00 00 00 00 00 00 01 2A 95 3C",
            0x77E6,
            "CB20C4D8001AF60CC2ECA7839D15B80000000000000000000000002AEDBDBBD6A31DFCD086C",
            "AE8019D7A00A82C00B0538034E7C03F274001E2100F321803612403AA0001D65C009803003C",
            "5D77A608B9DD8A82AA682B27388BEC76A9DA5482368BA071A902B492409A88221FEDE2A322322BC",
        ),
        (
            0x51,
            "04 80 22 03 E9 00 C8 12 A5 1B 00 50 12 09 3C 00 00 00",
            0x7CBB,
            "2DE0DB4CF00562F075992780E75A1976E77487DC037D41AA7996AD4E00000000001DA550BFB",
            "02CC0094DB70A27CB02066707E303E2F25D11C32E5838DB507E869C2DE5D203A8940AF99981",
            "5D770A44A09EF1F88AD4900266F8DC3A9407055334984501053785686962F67F22B2ABEA0D9BB01",
        ),
        (
            0x51,
            "1A 00 50 11 82 A5 01 3C 00 10 00 00 00 00 00 00 00 00",
            0x2B78,
            "2DE0C415801AF60CC4D9ADCEF60CAD4E000356000000000000000000000000000006F5994E0",
            "0FC00007F400E220000571002C76001F6D401423A00B640002B3400362A00124C400800A006",
            "5D770748A00DDE88CA88202771888E7CAA374DC23C890089EC82803340A34A8203ACE6AA2208286",
        ),
    ];

    #[test]
    fn scrambled_lich_vector() {
        // §9.1: outbound normal CAC, LICH 0x01 → +3 +3 −3 +3 +3 −3 +3 −3 after scrambling.
        let sent: Vec<bool> = lich_bits(0x01)
            .iter()
            .zip(nxdn_scramble_seq(8))
            .map(|(&b, s)| b ^ s)
            .collect();
        let neg = |i: usize| sent[i];
        assert_eq!(
            (0..8).map(neg).collect::<Vec<_>>(),
            [false, false, true, false, false, true, false, true]
        );
    }

    #[test]
    fn worked_examples_w1_to_w3_coding() {
        for (sr, l3, crc16, punct, tx, rx) in W {
            let l3 = hex_bytes(l3);
            let mut b = bits(sr as u64, 8);
            b.extend(bytes_to_bits(&l3));
            b.extend([false; 3]);
            assert_eq!(crc(&b, 0x1021, 16, 0xFFFF), crc16);
            let sent = hex_bits(tx, 300);
            assert_eq!(cac_encode(sr, &l3), sent, "SR {sr:02X}");
            assert_eq!(interleave(&hex_bits(punct, 300), 12), sent);
            // The synthesiser's frame: FSW, then LICH + CAC scrambled.
            let f = crate::bits_of(&crate::synth::nxdn_cac(0x01, sr, &l3));
            assert_eq!(f[20..336], hex_bits(rx, 316)[..]);
            // Received: descramble; three scattered channel errors still decode.
            let mut cac = unscramble(&hex_bits(rx, 316), &nxdn_scramble_seq(182));
            assert_eq!(cac, sent);
            for i in [7, 140, 290] {
                cac[i] ^= true;
            }
            assert_eq!(cac_decode(&cac), Some((sr, l3)));
            // P1: the old scrambler fails the CRC.
            let old = unscramble(&hex_bits(rx, 316), &old_scramble_seq(182));
            assert_eq!(cac_decode(&old), None, "SR {sr:02X}");
            // Any single flipped bit of the 171 CRC-covered ones is caught.
            b.extend(bits(crc16, 16));
            for i in 0..171 {
                let mut x = b.clone();
                x[i] ^= true;
                assert_ne!(crc(&x[..155], 0x1021, 16, 0xFFFF), val(&x[155..171]));
            }
        }
    }

    fn feed(n: &mut Nxdn, sr: u8, l3: &[u8; 18]) -> Vec<Digital> {
        let mut out = Vec::new();
        n.ran = Some(sr & 0x3F);
        if sr & 0x40 != 0 {
            n.control(0, &l3[..9], &mut out);
            n.control(0, &l3[9..], &mut out);
        } else {
            n.control(0, l3, &mut out);
        }
        out
    }

    #[test]
    fn worked_examples_w1_to_w3_messages() {
        // W1: SITE_INFO, 1st control channel 677 (not 316: P2).
        let mut n = Nxdn::new("NXDN48");
        let e = feed(&mut n, W[0].0, &hex_bytes(W[0].1));
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(
            (e[0].kind.as_str(), e[0].channel, e[0].system.as_deref()),
            ("site", Some(677), Some("NXDN G 5"))
        );
        assert_eq!(
            e[0].info.as_deref(),
            Some(
                "site G 5/17: control channel 677, 316; 2 adjacent sites; multi-site, group registration, voice, data"
            )
        );
        assert_eq!(
            feed(&mut n, W[0].0, &hex_bytes(W[0].1)),
            [],
            "once per change"
        );

        // W2 (on its own, as computed): VCALL_ASSGN + ADJ_SITE_INFO.
        let mut n = Nxdn::new("NXDN48");
        let e = feed(&mut n, W[1].0, &hex_bytes(W[1].1));
        assert_eq!(e.len(), 2, "{e:?}");
        let g = &e[0];
        assert_eq!(
            (
                g.kind.as_str(),
                g.protocol.as_str(),
                g.call.as_str(),
                g.src,
                g.dst,
                g.channel,
                g.emergency,
                g.late_entry
            ),
            (
                "grant",
                "NXDN96",
                "group",
                1001,
                200,
                Some(677),
                true,
                false
            )
        );
        assert_eq!(
            g.info.as_deref(),
            Some(
                "voice call assignment: 1001 › group 200 on channel 677 (9600 bit/s, call timer 60 s)"
            )
        );
        assert_eq!(
            e[1].info.as_deref(),
            Some("adjacent sites: G 5/18 (site 2) on channel 316")
        );

        // W3: CCH_INFO (Curr) + IDLE (nothing).
        let mut n = Nxdn::new("NXDN48");
        let e = feed(&mut n, W[2].0, &hex_bytes(W[2].1));
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(
            (e[0].kind.as_str(), e[0].info.as_deref()),
            ("control", Some("G 5/17 current control channel 677, 316"))
        );

        // After W1, a grant on the site's own control channel is the composite case: no retune.
        let mut n = Nxdn::new("NXDN48");
        feed(&mut n, W[0].0, &hex_bytes(W[0].1));
        let e = feed(&mut n, W[1].0, &hex_bytes(W[1].1));
        assert_eq!(e[0].kind, "control");
        assert_eq!(e[0].system.as_deref(), Some("NXDN G 5"));
    }

    #[test]
    fn rcch_disc_is_not_a_release() {
        // P3: group-call DISC on the RCCH: TC → one unit.
        let m = [DISC, 0, 0x20, 0xFF, 0xF0, 0x03, 0xE9, 0x10, 0];
        let mut n = Nxdn::new("NXDN48");
        let mut out = Vec::new();
        n.control(0, &m, &mut out);
        assert_eq!(
            (out[0].kind.as_str(), out[0].info.as_deref()),
            ("control", Some("service cancelled for 1001 (by the user)"))
        );
    }

    #[test]
    fn dfa_arithmetic() {
        // §9.6 [U]: CAI CC 00 00 → RCN 1, 1250 Hz steps from 400 MHz.
        assert_eq!(dfa_hz(0xCC_0000, 0x2A30), Some(413_500_000.0));
        assert_eq!(dfa_hz(0xCC_0000, 0x1F40), Some(410_000_000.0));
        // The uncertain 750 MHz base and system-defined steps give no frequency.
        assert_eq!(dfa_hz(0xD0_0000, 1), None);
        assert_eq!(dfa_hz(0x8C_0000, 1), None);
        let mut n = Nxdn::new("NXDN48");
        n.cai = Some(0xCC_0000);
        let e = feed(
            &mut n,
            0x11,
            &hex_bytes("04 00 20 03 E9 00 C8 11 2A 30 1F 40 00 00 00 00 00 00"),
        );
        assert_eq!(
            (e[0].kind.as_str(), e[0].dst, e[0].src, e[0].freq_hz),
            ("grant", 200, 1001, Some(413_500_000.0))
        );
    }

    #[test]
    fn type_d_scch_vector() {
        // §9.7: Busy Repeater INFO4, go to repeater 5, group 3-100.
        let v = val(&bits_from("0000010100011000011001000")) as u32;
        let mut b = bits(v as u64, 25);
        assert_eq!(crc(&b, 0x09, 7, 0x7F), 0x03);
        b.extend(bits(3, 7));
        assert_eq!(val(&b), 0x0518_6403);
        b.extend([false; 4]);
        let punct = puncture(&conv_encode(&b), &SACCH_P.0, &SACCH_P.1);
        assert_eq!(punct, hex_bits("005B48BE34B039B", 60));
        let mut tx = hex_bits("609AD3B0C34C0B5", 60);
        assert_eq!(interleave(&punct, 12), tx);
        tx[20] ^= true;
        assert_eq!(scch_decode(&tx), Some(v));
        // A SACCH decoder does not take it (CRC-6), so RF type 11 tells Type-C from Type-D.
        assert_eq!(sacch_decode(&hex_bits("609AD3B0C34C0B5", 60)), None);
        let mut n = Nxdn::new("NXDN96");
        let mut out = Vec::new();
        n.scch(0, v, &mut out);
        assert_eq!(
            (
                out[0].kind.as_str(),
                out[0].dst,
                out[0].channel,
                out[0].trunk.as_deref(),
                out[0].info.as_deref()
            ),
            (
                "grant",
                6244,
                Some(5),
                Some("nxdn-d"),
                Some("group 3-100 on repeater 5")
            )
        );
        // Go to Repeater 31: end of that transmission.
        n.scch(0, v | 31 << 17, &mut out);
        assert_eq!(out[1].kind, "release");
    }

    fn bits_from(s: &str) -> Vec<bool> {
        s.chars().map(|c| c == '1').collect()
    }
}
