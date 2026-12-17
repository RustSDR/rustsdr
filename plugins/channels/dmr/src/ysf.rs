//! Yaesu System Fusion (Yaesu's public C4FM "System Fusion" description): 4800 symbols/s, 100 ms
//! frames of 480 symbols: frame sync (20), FICH (100: CRC-16, Golay (24,12), K = 5 convolutional
//! code, 20 × 5 interleave) and the payload of data channel (DCH) and voice blocks. Header and
//! terminator carry the callsigns in two DCHs (CSD1: destination and source, CSD2: downlink and
//! uplink); in V/D mode 2 frames 0–3 of each rolling cycle carry one callsign each (late entry).
// shortcut: the DT (data) frames of V/D mode and the Data FR payload are not decoded, so no GPS or
// text yet; add them once their content format is known from a capture or a public description.

use crate::fec::*;
use crate::{Digital, Found, Front, HANG, Jobs, Levels, Voice, air, dibits_of, secs};

pub const SYNC: u64 = 0xD4_71C9_634D;
pub const FRAME_SYMS: i64 = 480;
/// FICH frame information: header, communication, terminator.
pub const HC: u8 = 0;
pub const CC: u8 = 1;
pub const TC: u8 = 2;
/// FICH data types.
pub const VD1: u8 = 0;
pub const DFR: u8 = 1;
pub const VD2: u8 = 2;
pub const VFR: u8 = 3;
const MODES: [&str; 4] = ["V/D mode 1", "Data FR", "V/D mode 2", "Voice FR"];

/// Frame information channel fields (32 bits).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fich {
    pub fi: u8,
    pub cs: u8,
    /// Call mode: 0 group/CQ, 1 radio ID, 3 individual.
    pub cm: u8,
    pub bn: u8,
    pub bt: u8,
    pub fn_: u8,
    pub ft: u8,
    pub dev: bool,
    pub mr: u8,
    pub voip: bool,
    pub dt: u8,
    pub sql: bool,
    pub sc: u8,
}

/// Field widths, most significant first (one reserved bit after FT).
const FIELDS: [usize; 14] = [2, 2, 2, 2, 2, 3, 3, 1, 1, 3, 1, 2, 1, 7];

impl Fich {
    fn values(&self) -> [u64; 14] {
        [
            self.fi,
            self.cs,
            self.cm,
            self.bn,
            self.bt,
            self.fn_,
            self.ft,
            0,
            self.dev as u8,
            self.mr,
            self.voip as u8,
            self.dt,
            self.sql as u8,
            self.sc,
        ]
        .map(u64::from)
    }

    pub fn to_bits(self) -> Vec<bool> {
        FIELDS
            .iter()
            .zip(self.values())
            .flat_map(|(&n, v)| bits(v, n))
            .collect()
    }

    fn from_bits(b: &[bool]) -> Self {
        let mut at = 0;
        let v: Vec<u8> = FIELDS
            .iter()
            .map(|&n| {
                at += n;
                val(&b[at - n..at]) as u8
            })
            .collect();
        Fich {
            fi: v[0],
            cs: v[1],
            cm: v[2],
            bn: v[3],
            bt: v[4],
            fn_: v[5],
            ft: v[6],
            dev: v[8] == 1,
            mr: v[9],
            voip: v[10] == 1,
            dt: v[11],
            sql: v[12] == 1,
            sc: v[13],
        }
    }
}

/// Written in rows of `cols` dibits (20 rows), read in columns.
fn interleave(d: &[u8], cols: usize) -> Vec<u8> {
    let rows = d.len() / cols;
    (0..d.len())
        .map(|k| d[(k % rows) * cols + k / rows])
        .collect()
}

fn deinterleave(d: &[u8], cols: usize) -> Vec<u8> {
    let rows = d.len() / cols;
    let mut out = vec![0; d.len()];
    for (k, &x) in d.iter().enumerate() {
        out[(k % rows) * cols + k / rows] = x;
    }
    out
}

/// CRC-CCITT, registers zero, inverted at the end.
fn crc16(b: &[bool]) -> u64 {
    crc(b, 0x1021, 16, 0) ^ 0xFFFF
}

/// Viterbi over interleaved dibits.
fn unconv(d: &[u8], cols: usize) -> Vec<bool> {
    let coded: Vec<Option<bool>> = deinterleave(d, cols)
        .iter()
        .flat_map(|&x| [Some(x >> 1 == 1), Some(x & 1 == 1)])
        .collect();
    viterbi(&coded)
}

/// FICH → 100 dibits.
pub fn fich_encode(f: &Fich) -> Vec<u8> {
    let mut b = f.to_bits();
    b.extend(bits(crc16(&b), 16));
    let mut g: Vec<bool> = b
        .chunks(12)
        .flat_map(|c| bits(GOLAY_24_12.encode(val(c) as u32) as u64, 24))
        .collect();
    g.extend([false; 4]);
    interleave(&dibits_of(&conv_encode(&g)), 5)
}

pub fn fich_decode(d: &[u8]) -> Option<Fich> {
    let g = unconv(d, 5);
    let b: Vec<bool> = g[..96]
        .chunks(24)
        .flat_map(|c| {
            let w = val(c) as u32;
            bits(GOLAY_24_12.golay(w).unwrap_or(w >> 12) as u64, 12)
        })
        .collect();
    (crc16(&b[..32]) == val(&b[32..48])).then(|| Fich::from_bits(&b[..32]))
}

/// PN (9,5) whitening, registers preset to 1 1100 1001, restarted for each unit.
fn whiten(b: &mut [bool]) {
    let mut s = 0x1C9u16;
    for x in b {
        *x ^= s & 1 == 1;
        let fb = (s ^ s >> 4) & 1;
        s = s >> 1 | fb << 8;
    }
}

/// A DCH unit of 20 or 10 octets → whitening, CRC, convolutional code, interleave: 180 or 100
/// dibits.
pub fn dch_encode(data: &[u8]) -> Vec<u8> {
    let mut b = bytes_to_bits(data);
    whiten(&mut b);
    b.extend(bits(crc16(&b), 16));
    b.extend([false; 4]);
    let cols = if data.len() == 20 { 9 } else { 5 };
    interleave(&dibits_of(&conv_encode(&b)), cols)
}

pub fn dch_decode(d: &[u8]) -> Option<Vec<u8>> {
    let n = d.len() - 20;
    let mut b = unconv(d, if d.len() == 180 { 9 } else { 5 });
    if crc16(&b[..n]) != val(&b[n..n + 16]) {
        return None;
    }
    whiten(&mut b[..n]);
    Some(bits_to_bytes(&b[..n]))
}

/// Payload layout (bits after FICH) of 5 blocks: (DCH-1 bits, DCH-2 bits, voice bits) per block.
fn layout(f: &Fich) -> (usize, usize, usize) {
    match (f.fi, f.dt) {
        (CC, VD1) => (72, 0, 72),
        (CC, VD2) => (40, 0, 104),
        (CC, VFR) => (0, 0, 144),
        _ => (72, 72, 0),
    }
}

/// A whole frame as dibits: sync, FICH, then the DCH units and voice bits spread over 5 blocks.
pub fn frame(f: &Fich, dch1: &[u8], dch2: &[u8], voice: &[bool]) -> Vec<u8> {
    let (a, b, v) = layout(f);
    let (d1, d2) = (crate::bits_of(dch1), crate::bits_of(dch2));
    let mut p = Vec::with_capacity(720);
    for k in 0..5 {
        p.extend_from_slice(&d1[a * k..a * (k + 1)]);
        p.extend_from_slice(&d2[b * k..b * (k + 1)]);
        p.extend_from_slice(&voice[v * k..v * (k + 1)]);
    }
    let mut d = dibits_of(&bits(SYNC, 40));
    d.extend(fich_encode(f));
    d.extend(dibits_of(&p));
    d
}

/// The DCH units of a payload, as dibits.
fn dchs(f: &Fich, p: &[bool]) -> (Vec<u8>, Vec<u8>) {
    let (a, b, v) = layout(f);
    let (mut d1, mut d2) = (Vec::new(), Vec::new());
    for blk in p.chunks(a + b + v).take(5) {
        d1.extend_from_slice(&blk[..a]);
        d2.extend_from_slice(&blk[a..a + b]);
    }
    (dibits_of(&d1), dibits_of(&d2))
}

/// 10 octets of callsign text, trailing spaces removed.
fn callsign(b: &[u8]) -> String {
    b.iter()
        .map(|&c| {
            if c.is_ascii_graphic() || c == b' ' {
                c as char
            } else {
                '?'
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

struct Call {
    fich: Fich,
    /// Destination, source, downlink, uplink.
    calls: [String; 4],
    start: i64,
    last: i64,
}

#[derive(Default)]
pub struct Ysf {
    jobs: Jobs,
    call: Option<Call>,
    /// Callsigns from V/D mode 2 frames heard before the call could start.
    late: [Option<String>; 4],
    pub voice: Vec<Voice>,
}

impl Ysf {
    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        self.jobs.add(f, s, s.start, FRAME_SYMS);
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        for (s, _, lv) in self.jobs.due(f) {
            self.frame(f, s, &lv, out);
        }
        let now = f.now();
        if now % 480 == 0 && self.call.as_ref().is_some_and(|c| now - c.last > HANG) {
            self.end(out);
        }
    }

    fn ev(&self, kind: &str) -> Digital {
        let mut d = Digital {
            protocol: "YSF".into(),
            kind: kind.into(),
            ..Default::default()
        };
        if let Some(c) = &self.call {
            d.call = match c.fich.cm {
                0 => "group",
                3 => "private",
                _ => "",
            }
            .into();
            let [dst, src, down, up] = &c.calls;
            d.src_call = Some(src.clone());
            d.dst_call = (!dst.is_empty()).then(|| dst.clone());
            let mut info = vec![MODES[c.fich.dt as usize & 3].to_string()];
            if !down.is_empty() {
                info.push(format!("DL {down}"));
            }
            if !up.is_empty() {
                info.push(format!("UL {up}"));
            }
            if c.fich.voip {
                info.push("via internet".into());
            }
            d.info = Some(info.join(" · "));
            d.duration_s = Some(secs(c.last - c.start) + 0.1);
        }
        d
    }

    fn end(&mut self, out: &mut Vec<Digital>) {
        if self.call.is_some() {
            out.push(self.ev("voice_end"));
        }
        self.call = None;
        self.late = Default::default();
    }

    /// Starts a call from `src` unless it is the one in progress.
    fn start(&mut self, s: i64, fich: Fich, calls: [String; 4], out: &mut Vec<Digital>) {
        if calls[1].is_empty() {
            return;
        }
        if let Some(c) = &mut self.call
            && c.calls[1] == calls[1]
        {
            return;
        }
        self.end(out);
        self.call = Some(Call {
            fich,
            calls,
            start: s,
            last: s,
        });
        out.push(self.ev("voice_start"));
    }

    fn frame(&mut self, f: &Front, s: i64, lv: &Levels, out: &mut Vec<Digital>) {
        let Some(d) = f.dibits(s, FRAME_SYMS as usize, lv) else {
            return;
        };
        let Some(fich) = fich_decode(&d[20..120]) else {
            return;
        };
        if let Some(c) = &mut self.call {
            c.last = s;
            c.fich.dt = fich.dt;
        }
        let p = crate::bits_of(&d[120..]);
        let (a, _, v) = layout(&fich);
        if v > 0 {
            // Voice FR: the first frame of a cycle (FT 1, FN 0) has 6 × 72 bits of DCH first.
            let frames: Vec<&[bool]> = if fich.dt == VFR && fich.ft == 1 && fich.fn_ == 0 {
                p[432..].chunks(144).collect()
            } else {
                p.chunks(144).map(|b| &b[a..]).collect()
            };
            for f in frames {
                self.voice.push(Voice {
                    protocol: "YSF",
                    slot: 0,
                    frame: air(f),
                    encrypted: false,
                });
            }
        }
        let (d1, d2) = dchs(&fich, &p);
        match (fich.fi, fich.dt) {
            (TC, _) => self.end(out),
            // The header, and the first frame of a Data FR cycle, carry CSD1 and CSD2.
            (HC, _) | (CC, DFR) if fich.fi == HC || fich.fn_ == 0 => {
                if let (Some(c1), Some(c2)) = (dch_decode(&d1), dch_decode(&d2)) {
                    let calls = [&c1[..10], &c1[10..], &c2[..10], &c2[10..]].map(callsign);
                    self.start(s, fich, calls, out);
                }
            }
            (CC, VD1) if fich.fn_ < 2 => {
                let Some(c) = dch_decode(&d1) else { return };
                let k = 2 * fich.fn_ as usize;
                self.late[k] = Some(callsign(&c[..10]));
                self.late[k + 1] = Some(callsign(&c[10..]));
                self.late_entry(s, fich, out);
            }
            (CC, VD2) if fich.fn_ < 4 => {
                let Some(c) = dch_decode(&d1) else { return };
                self.late[fich.fn_ as usize] = Some(callsign(&c));
                self.late_entry(s, fich, out);
            }
            _ => {}
        }
    }

    fn late_entry(&mut self, s: i64, fich: Fich, out: &mut Vec<Digital>) {
        if self.call.is_none() && self.late[1].is_some() {
            let calls = self.late.clone().map(Option::unwrap_or_default);
            self.start(s, fich, calls, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fich_round_trip_with_errors() {
        let f = Fich {
            fi: CC,
            cs: 2,
            cm: 0,
            bn: 0,
            bt: 0,
            fn_: 3,
            ft: 6,
            dev: false,
            mr: 1,
            voip: false,
            dt: VD2,
            sql: true,
            sc: 0,
        };
        assert_eq!(f.to_bits().len(), 32);
        let mut d = fich_encode(&f);
        assert_eq!(d.len(), 100);
        d[4] ^= 3;
        d[57] ^= 1;
        assert_eq!(fich_decode(&d), Some(f));
    }

    #[test]
    fn dch_round_trip_both_sizes() {
        let csd: Vec<u8> = b"ALL       OZ9TST    ".to_vec();
        let mut d = dch_encode(&csd);
        assert_eq!(d.len(), 180);
        d[11] ^= 2;
        assert_eq!(dch_decode(&d), Some(csd));
        let d = dch_encode(b"OZ9TST    ");
        assert_eq!(d.len(), 100);
        assert_eq!(dch_decode(&d).as_deref(), Some(&b"OZ9TST    "[..]));
    }

    #[test]
    fn whitening_is_pn9() {
        let mut a = vec![false; 1022];
        whiten(&mut a);
        assert_eq!(a[..511], a[511..]);
        assert!(a[0] && !a[1]);
    }
}
