//! M17 (spec.m17project.org): 4-FSK at 4800 symbols/s, 40 ms frames of an 8-symbol sync burst and
//! 368 payload bits (K = 5 convolutional code, punctured P1/P2/P3, QPP interleaver, randomizer).
//! The link setup frame (LSF: destination, source, TYPE, META, CRC) starts every transmission and
//! is repeated 40 bits at a time in each stream frame's LICH (Golay (24,12)) for late entry.
//! Packet mode carries up to 33 frames of 25 octets; protocol 0x05 is a text message.
//! A stream frame's payload is a frame number and 16 octets: two Codec 2 3200 frames (voice) or
//! one Codec 2 1600 frame and 8 octets of data (voice + data), played as the channel's audio.

use crate::fec::*;
use crate::{Digital, Found, Front, Gps, HANG, Jobs, Voice, bits_of, secs};

/// Sync bursts (with what must precede them, as bits): LSF after the end of the preamble, stream,
/// packet, end of transmission (twice).
pub const SYNCS: [(u64, usize); 4] = [
    (0x7777_55F7, 32),
    (0xFF5D, 16),
    (0x75FF, 16),
    (0x555D_555D, 32),
];
pub const PREAMBLE: u8 = 0x77;
pub const EOT: u16 = 0x555D;
/// Symbols per frame (sync + payload).
pub const FRAME_SYMS: i64 = 192;
const RANDOMIZER: [u8; 46] = [
    0xD6, 0xB5, 0xE2, 0x30, 0x82, 0xFF, 0x84, 0x62, 0xBA, 0x4E, 0x96, 0x90, 0xD8, 0x98, 0xDD, 0x5D,
    0x0C, 0xC8, 0x52, 0x43, 0x91, 0x1D, 0xF8, 0x6E, 0x68, 0x2F, 0x35, 0xDA, 0x14, 0xEA, 0xCD, 0x76,
    0x19, 0x8D, 0xD5, 0x80, 0xD1, 0x33, 0x87, 0x13, 0x57, 0x18, 0x2D, 0x29, 0x78, 0xC3,
];
const ALPHABET: &[u8; 40] = b" ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-/.";

fn p1() -> Vec<bool> {
    std::iter::once(true)
        .chain((0..15).flat_map(|_| [true, false, true, true]))
        .collect()
}
const P2: [bool; 12] = [
    true, true, true, true, true, true, true, true, true, true, true, false,
];
const P3: [bool; 8] = [true, true, true, true, true, true, true, false];

pub fn crc16(b: &[u8]) -> u16 {
    crc(&bytes_to_bits(b), 0x5935, 16, 0xFFFF) as u16
}

/// Base-40 address → text ("@ALL" for broadcast, "#…" for hash addresses).
pub fn callsign(v: u64) -> String {
    const H: u64 = 40u64.pow(9);
    let (mut v, prefix) = match v {
        0xFFFF_FFFF_FFFF => return "@ALL".into(),
        v if v > H && v < H + 40u64.pow(8) => (v - H, "#"),
        v if v >= H => return format!("{v:012X}"),
        v => (v, ""),
    };
    let mut s = prefix.to_string();
    while v > 0 {
        s.push(ALPHABET[(v % 40) as usize] as char);
        v /= 40;
    }
    s
}

pub fn encode_callsign(s: &str) -> u64 {
    if s == "@ALL" {
        return 0xFFFF_FFFF_FFFF;
    }
    s.bytes().rev().fold(0, |a, c| {
        let i = ALPHABET
            .iter()
            .position(|&x| x == c.to_ascii_uppercase())
            .unwrap_or(0);
        a * 40 + i as u64
    })
}

/// QPP interleaver: where type 3 bit `i` goes.
fn qpp(i: usize) -> usize {
    (45 * i + 92 * i * i) % 368
}

/// Type 3 bits → randomized, interleaved type 4 payload (as dibits after `sync`).
pub fn frame(sync: u16, type3: &[bool]) -> Vec<u8> {
    let mut t4 = vec![false; 368];
    for (i, &b) in type3.iter().enumerate() {
        t4[qpp(i)] = b;
    }
    let r = bytes_to_bits(&RANDOMIZER);
    let mut b = bits(sync as u64, 16);
    b.extend(t4.iter().zip(r).map(|(&x, r)| x ^ r));
    crate::dibits_of(&b)
}

fn type3(payload: &[u8]) -> Vec<bool> {
    let r = bytes_to_bits(&RANDOMIZER);
    let t4: Vec<bool> = bits_of(payload)
        .iter()
        .zip(r)
        .map(|(&x, r)| x ^ r)
        .collect();
    (0..368).map(|i| t4[qpp(i)]).collect()
}

fn conv(b: &[bool], pat: &[bool]) -> Vec<bool> {
    let mut b = b.to_vec();
    b.extend([false; 4]);
    puncture_seq(&conv_encode(&b), pat)
}

fn unconv(t3: &[bool], n: usize, pat: &[bool]) -> Vec<bool> {
    viterbi(&depuncture_seq(t3, 2 * (n + 4), pat))[..n].to_vec()
}

/// Link setup data (28 octets) + CRC.
pub fn lsf(dst: &str, src: &str, typ: u16, meta: &[u8; 14]) -> [u8; 30] {
    let mut l = [0u8; 30];
    l[..6].copy_from_slice(&encode_callsign(dst).to_be_bytes()[2..]);
    l[6..12].copy_from_slice(&encode_callsign(src).to_be_bytes()[2..]);
    l[12..14].copy_from_slice(&typ.to_be_bytes());
    l[14..28].copy_from_slice(meta);
    let c = crc16(&l[..28]);
    l[28..].copy_from_slice(&c.to_be_bytes());
    l
}

pub fn lsf_frame(l: &[u8; 30]) -> Vec<u8> {
    frame(0x55F7, &conv(&bytes_to_bits(l), &p1()))
}

/// Stream frame: LICH (chunk `cnt` of the LSF) and frame number + 16 payload octets.
pub fn stream_frame(l: &[u8; 30], cnt: usize, fn_: u16, payload: &[u8; 16]) -> Vec<u8> {
    let mut lich = l[5 * cnt..5 * cnt + 5].to_vec();
    lich.push((cnt as u8) << 5);
    let mut t3: Vec<bool> = bytes_to_bits(&lich)
        .chunks(12)
        .flat_map(|c| bits(GOLAY_24_12.encode(val(c) as u32) as u64, 24))
        .collect();
    let mut s = bytes_to_bits(&fn_.to_be_bytes());
    s.extend(bytes_to_bits(payload));
    t3.extend(conv(&s, &P2));
    frame(0xFF5D, &t3)
}

/// Packet frames for `data` (CRC appended here).
pub fn packet_frames(data: &[u8]) -> Vec<Vec<u8>> {
    let mut d = data.to_vec();
    d.extend(crc16(data).to_be_bytes());
    let n = d.len().div_ceil(25);
    d.chunks(25)
        .enumerate()
        .map(|(k, c)| {
            let mut p = c.to_vec();
            p.resize(25, 0);
            let meta = if k + 1 == n {
                0x80 | (c.len() as u8) << 2
            } else {
                (k as u8) << 2
            };
            let mut b = bytes_to_bits(&p);
            b.extend(bits(meta as u64 >> 2, 6));
            frame(0x75FF, &conv(&b, &P3))
        })
        .collect()
}

fn lsf_decode(t3: &[bool]) -> Option<[u8; 30]> {
    let l: [u8; 30] = bits_to_bytes(&unconv(t3, 240, &p1())).try_into().ok()?;
    (crc16(&l) == 0).then_some(l)
}

/// The LICH: (LSF chunk, counter), if all four Golay words decode.
fn lich_decode(t3: &[bool]) -> Option<([u8; 5], usize)> {
    let b: Vec<bool> = t3[..96]
        .chunks(24)
        .map(|c| {
            GOLAY_24_12
                .golay(val(c) as u32)
                .map(|d| bits(d as u64, 12))
        })
        .collect::<Option<Vec<_>>>()?
        .concat();
    let l = bits_to_bytes(&b);
    let cnt = (l[5] >> 5) as usize;
    (cnt < 6).then(|| (l[..5].try_into().unwrap(), cnt))
}

/// The LSF's TYPE field, in words.
fn kind_of(typ: u16) -> (bool, Option<String>) {
    let (stream, dt, et, es) = (typ & 1 == 1, typ >> 1 & 3, typ >> 3 & 3, typ >> 5 & 3);
    let mut info = Vec::new();
    if stream {
        info.push(["", "data stream", "voice", "voice + data"][dt as usize].to_string());
    }
    match et {
        1 => info.push(format!("scrambler {}-bit", 8 * (es + 1))),
        2 => info.push(format!("AES-{}", 128 + 64 * es)),
        3 => info.push("encrypted (other)".into()),
        _ => {}
    }
    if typ >> 11 & 1 == 1 {
        info.push("signed".into());
    }
    info.push(format!("CAN {}", typ >> 7 & 15));
    let info: Vec<String> = info.into_iter().filter(|s| !s.is_empty()).collect();
    (et != 0, Some(info.join(" · ")))
}

/// Frames after `from` that a frame starting at `s` is, if it is on that frame grid: an 8-symbol
/// sync burst also matches noise every few frames, so frames are only trusted in step.
fn frames_after(s: i64, from: i64, sps: i64) -> Option<i64> {
    let len = FRAME_SYMS * sps;
    let k = (s - from + len / 2).div_euclid(len);
    ((s - from - k * len).abs() <= 2 * sps).then_some(k)
}

fn i24(b: &[u8]) -> f64 {
    (((b[0] as i32) << 24 | (b[1] as i32) << 16 | (b[2] as i32) << 8) >> 8) as f64
}

/// A packet transmission: LSF, frames by number, where the LSF started.
type Packet = ([u8; 30], Vec<Option<Vec<u8>>>, i64);

struct Call {
    lsf: [u8; 30],
    /// Text META blocks, and which blocks the message uses.
    text: [Option<[u8; 13]>; 4],
    used: u8,
    /// Text and position last reported.
    reported: (Option<String>, Option<Gps>),
    start: i64,
    last: i64,
    /// Signed stream (TYPE bit 11). The frames that go into the hash (number ‖ 16-octet payload, in
    /// order, the 0x7FFB authentication frame included), the 64-octet signature as its four frames
    /// arrive (0x7FFC–0x7FFE and 0xFFFF), and which of the four arrived.
    signed: bool,
    hashed: Vec<(u16, [u8; 16])>,
    sig: [u8; 64],
    sig_have: u8,
}

#[derive(Default)]
pub struct M17 {
    jobs: Jobs,
    call: Option<Call>,
    /// LSF chunks from the LICH of the last superframe or so: (chunk, counter, where its frame
    /// started). Several per counter: a sync matched inside a frame can decode a false LICH.
    lich: Vec<([u8; 5], usize, i64)>,
    /// The packet transmission in progress.
    packet: Option<Packet>,
    /// Codec 2 frames: 16 octets (two 3200 frames) or 8 (one 1600 frame).
    pub voice: Vec<Voice>,
    /// Signer callsign → the secp256r1 public key the user added for them, to check stream
    /// signatures. Native only: the browser build cannot run the check.
    pub keys: Vec<(String, Vec<u8>)>,
}

impl M17 {
    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        // The LSF pattern starts 8 symbols early, with the end of the preamble.
        let start = s.start + if s.id == 0 { 8 * f.sps } else { 0 };
        if s.id == 3 {
            self.jobs.add(f, s, start, 16);
        } else {
            self.jobs.add(f, s, start, FRAME_SYMS);
        }
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        for (s, id, lv) in self.jobs.due(f) {
            if id == 3 {
                self.end(out);
                continue;
            }
            let Some(d) = f.dibits(s + 8 * f.sps, 184, &lv) else {
                continue;
            };
            let t3 = type3(&d);
            match id {
                0 => {
                    if let Some(l) = lsf_decode(&t3) {
                        self.lsf(s, l, out);
                    }
                }
                1 => self.stream(s, f.sps, &t3, out),
                _ => self.packet_frame(s, f.sps, &t3, out),
            }
        }
        let now = f.now();
        if now % 480 == 0 && self.call.as_ref().is_some_and(|c| now - c.last > HANG) {
            self.end(out);
        }
    }

    /// An event with the LSF's addresses, TYPE and META.
    fn ev(&self, kind: &str, l: &[u8; 30]) -> Digital {
        let addr = |b: &[u8]| callsign(val(&bytes_to_bits(b)));
        let typ = u16::from_be_bytes([l[12], l[13]]);
        let (encrypted, info) = kind_of(typ);
        let mut d = Digital {
            protocol: "M17".into(),
            kind: kind.into(),
            src_call: Some(addr(&l[6..12])),
            dst_call: Some(addr(&l[..6])),
            encrypted,
            info,
            ..Default::default()
        };
        let m = &l[14..28];
        if !encrypted {
            match typ >> 5 & 3 {
                1 if m[1] & 0x80 != 0 => {
                    let full = ((1 << 23) - 1) as f64;
                    d.gps = Some(Gps {
                        lat: i24(&m[3..6]) * 90.0 / full,
                        lon: i24(&m[6..9]) * 180.0 / full,
                    });
                }
                2 => {
                    let (a, b) = (addr(&m[..6]), addr(&m[6..12]));
                    let via = if b.is_empty() {
                        a
                    } else {
                        format!("{a} via {b}")
                    };
                    d.info = Some(format!("{} · from {via}", d.info.unwrap_or_default()));
                }
                _ => {}
            }
        }
        if let Some(c) = &self.call {
            d.duration_s = Some(secs(c.last - c.start) + 0.04);
            let used = (0..4).filter(|k| c.used & 1 << k != 0);
            if c.used != 0 && used.clone().all(|k| c.text[k].is_some()) {
                let t: Vec<u8> = used.flat_map(|k| c.text[k].unwrap_or_default()).collect();
                d.text = Some(String::from_utf8_lossy(&t).trim().to_string());
            }
        }
        d
    }

    fn end(&mut self, out: &mut Vec<Digital>) {
        // `ev` reads `self.call` for the duration and text, so the call stays set until after it.
        if let Some(signed) = self.call.as_ref().map(|c| c.signed) {
            let lsf = self.call.as_ref().unwrap().lsf;
            let mut d = self.ev("voice_end", &lsf);
            if signed {
                d.info = Some(format!("{} · {}", d.info.unwrap_or_default(), self.verdict(self.call.as_ref().unwrap())));
            }
            out.push(d);
        }
        self.call = None;
        self.lich.clear();
    }

    /// A signed stream's verdict: who signed it and whether the signature checks out under a public
    /// key the user added. Native only; the browser build cannot run the check.
    #[cfg(not(target_arch = "wasm32"))]
    fn verdict(&self, c: &Call) -> String {
        if c.sig_have != 0b1111 || c.hashed.is_empty() {
            return "signature incomplete".into();
        }
        // The authentication frame 0x7FFB opens with the signer's callsign (6 octets).
        let signer = c.hashed.iter().find(|(n, _)| *n == 0x7FFB).map(|(_, p)| callsign(val(&bytes_to_bits(&p[..6]))));
        match signer.filter(|s| !s.is_empty()) {
            Some(s) => match self.keys.iter().find(|(name, _)| name.eq_ignore_ascii_case(&s)) {
                Some((_, key)) if crate::m17sig::verify(&c.hashed, &c.sig, key) => format!("signed by {s}, valid"),
                Some(_) => format!("signed by {s}, INVALID"),
                None => format!("signed by {s}, no key added for them"),
            },
            None => "signed, signer unknown".into(),
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn verdict(&self, _c: &Call) -> String {
        "signed (checked on the desktop app)".into()
    }

    fn lsf(&mut self, s: i64, l: [u8; 30], out: &mut Vec<Digital>) {
        let typ = u16::from_be_bytes([l[12], l[13]]);
        if typ & 1 == 0 {
            self.packet = Some((l, Vec::new(), s));
            return;
        }
        // A new call unless only META changed (it may, at superframe boundaries).
        let new = !self.call.as_ref().is_some_and(|c| c.lsf[..14] == l[..14]);
        if new {
            self.end(out);
            self.call = Some(Call {
                lsf: l,
                text: [None; 4],
                used: 0,
                reported: (None, None),
                start: s,
                last: s,
                signed: typ >> 11 & 1 == 1,
                hashed: Vec::new(),
                sig: [0; 64],
                sig_have: 0,
            });
        }
        let Some(c) = &mut self.call else { return };
        c.lsf = l;
        // Text META: control octet = blocks used ‖ this block, then 13 octets.
        if typ >> 3 & 15 == 0 && l[14] != 0 {
            let this = l[14] & 15;
            c.used = l[14] >> 4;
            if let Some(k) = (0..4).find(|k| this == 1 << k) {
                c.text[k] = l[15..28].try_into().ok();
            }
        }
        let d = self.ev(if new { "voice_start" } else { "voice" }, &l);
        let Some(c) = &mut self.call else { return };
        let now = (d.text.clone(), d.gps.clone());
        if new || now != c.reported {
            c.reported = now;
            out.push(d);
        }
    }

    fn stream(&mut self, s: i64, sps: i64, t3: &[bool], out: &mut Vec<Digital>) {
        let Some((chunk, cnt)) = lich_decode(t3) else {
            return;
        };
        if let Some(c) = &mut self.call
            && let Some(k) = frames_after(s, c.last, sps).filter(|k| (1..=6).contains(k))
        {
            c.last = s;
            // FN (2 octets), then the payload. Only frames whose LICH decoded: an 8-symbol sync
            // also matches noise.
            let typ = u16::from_be_bytes([c.lsf[12], c.lsf[13]]);
            let n = match typ >> 1 & 3 {
                2 => 16,
                3 => 8,
                _ => 0,
            };
            // The 18-octet frame (number ‖ 16-octet payload); needed for voice and for the signature.
            let p = (n > 0 || c.signed).then(|| bits_to_bytes(&unconv(&t3[96..], 144, &P2)));
            if n > 0 {
                // Frames lost in a fade play as 40 ms of silence each (an empty frame), so the
                // speech after them keeps its timing.
                for _ in 1..k {
                    self.voice.push(Voice { protocol: "M17", slot: 0, frame: Vec::new(), encrypted: typ >> 3 & 3 != 0 });
                }
                self.voice.push(Voice {
                    protocol: "M17",
                    slot: 0,
                    frame: p.as_ref().map(|p| p[2..2 + n].to_vec()).unwrap_or_default(),
                    encrypted: typ >> 3 & 3 != 0,
                });
            }
            // A signed stream's signature is in its last four frames (0x7FFC–0x7FFE and 0xFFFF, the
            // last with the end-of-stream bit set); every other frame, the 0x7FFB authentication
            // frame included, goes into the hash. A frame lost in a fade leaves a gap, so the hash
            // will not match and the stream reads as not verified — which is the honest result.
            if let Some(p) = p.filter(|_| c.signed) {
                let fn_ = u16::from_be_bytes([p[0], p[1]]);
                let pay: [u8; 16] = p[2..18].try_into().unwrap_or([0; 16]);
                match fn_ & 0x7FFF {
                    i @ 0x7FFC..=0x7FFF => {
                        let i = i as usize - 0x7FFC;
                        c.sig[i * 16..i * 16 + 16].copy_from_slice(&pay);
                        c.sig_have |= 1 << i;
                    }
                    _ => c.hashed.push((fn_, pay)),
                }
            }
        }
        self.lich.retain(|&(.., at)| s - at < 6 * FRAME_SYMS * sps);
        self.lich.push((chunk, cnt, s));
        if cnt == 5 {
            // The six chunks of one superframe, each from its own frame slot.
            let lich = &self.lich;
            let l: Vec<u8> = (0..6)
                .filter_map(|k| {
                    lich.iter().find(|&&(_, n, at)| {
                        n == k && frames_after(s, at, sps) == Some(5 - k as i64)
                    })
                })
                .flat_map(|(c, ..)| *c)
                .collect();
            if let Ok(l) = <[u8; 30]>::try_from(l)
                && crc16(&l) == 0
            {
                self.lsf(s, l, out);
            }
        }
    }

    fn packet_frame(&mut self, s: i64, sps: i64, t3: &[bool], out: &mut Vec<Digital>) {
        let Some((l, frames, at)) = &mut self.packet else {
            return;
        };
        if s - *at > 2 * HANG {
            self.packet = None;
            return;
        }
        let Some(k) = frames_after(s, *at, sps).filter(|k| (1..=33).contains(k)) else {
            return;
        };
        let k = k as usize - 1;
        let b = unconv(t3, 206, &P3);
        let p = bits_to_bytes(&b[..200]);
        let (eof, n) = (b[200], val(&b[201..206]) as usize);
        if !eof && n != k || eof && !(1..=25).contains(&n) {
            return;
        }
        if frames.len() <= k {
            frames.resize(k + 1, None);
        }
        frames[k] = Some(if eof { p[..n].to_vec() } else { p });
        if !eof {
            return;
        }
        let l = *l;
        let data: Option<Vec<u8>> = frames[..=k]
            .iter()
            .cloned()
            .collect::<Option<Vec<_>>>()
            .map(|v| v.concat());
        let Some(data) = data.filter(|d| d.len() > 2 && crc16(d) == 0) else {
            return;
        };
        self.packet = None;
        let body = &data[..data.len() - 2];
        let mut d = self.ev("data", &l);
        (d.text, d.duration_s) = (None, None);
        if body[0] == 0x05 {
            let t = body[1..].split(|&c| c == 0).next().unwrap_or_default();
            d.text = Some(String::from_utf8_lossy(t).into_owned());
        } else {
            d.info = Some(format!("packet type {}, {} octets", body[0], body.len()));
        }
        out.push(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_examples() {
        assert_eq!(encode_callsign("AB1CD"), 10_476_881);
        assert_eq!(callsign(10_476_881), "AB1CD");
        assert_eq!(callsign(encode_callsign("@ALL")), "@ALL");
        assert_eq!(callsign(40u64.pow(9) + encode_callsign("M17")), "#M17");
        assert_eq!(crc16(b""), 0xFFFF);
        assert_eq!(crc16(b"A"), 0x206E);
        assert_eq!(crc16(b"123456789"), 0x772B);
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(crc16(&all), 0x1C31);
        let p = p1();
        assert_eq!((p.len(), p.iter().filter(|&&x| x).count()), (61, 46));
        // QPP interleaver: input 1 → output 137, 3 → 227 (appendix table).
        assert_eq!((qpp(1), qpp(3), qpp(287)), (137, 227, 127));
        let mut seen = [false; 368];
        (0..368).for_each(|i| seen[qpp(i)] = true);
        assert!(seen.iter().all(|&x| x));
    }

    #[test]
    fn lsf_stream_packet_round_trip() {
        let l = lsf("ALL", "OZ9TST", 0b101, &[0; 14]);
        let t3 = type3(&lsf_frame(&l)[8..]);
        assert_eq!(lsf_decode(&t3), Some(l));
        let mut f = stream_frame(&l, 3, 7, &[0xAB; 16]);
        f[40] ^= 2;
        let t3 = type3(&f[8..]);
        assert_eq!(lich_decode(&t3), Some((l[15..20].try_into().unwrap(), 3)));
        let fr = packet_frames(b"\x05Hej\0");
        assert_eq!(fr.len(), 1);
        let b = unconv(&type3(&fr[0][8..]), 206, &P3);
        assert!(b[200]);
        assert_eq!(val(&b[201..206]), 7);
        assert_eq!(fr[0].len(), 192);
    }
}
