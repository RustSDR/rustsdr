//! Blocks that work on tagged bursts: Burst to PDU, Wpcr (whole-packet clock recovery) and the
//! IL2P deframer. IL2P's layout (header fields, block sizes, scrambler, Reed-Solomon code) follows
//! the IL2P specification as Dire Wolf implements it.

use crate::blocks::Block;
use crate::fec::pack;
use crate::{BlockSpec, Buf, Tag};
use num_complex::Complex32;
use rustfft::FftPlanner;
use sdr_dsp::rs::rs_decode;
use sdr_plugin_api::ChannelOutput;
use serde_json::json;
use std::f64::consts::TAU;

pub fn make(spec: &BlockSpec, rate: f64) -> Result<(Box<dyn Block>, f64), String> {
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "burst_to_pdu" => {
            let max = (spec.num("length") as usize).clamp(1, 65_536);
            (Box::new(BurstToPdu { start: spec.text("start"), end: spec.text("end"), max, order: spec.choice("order"), cur: None }), rate)
        }
        "wpcr" => (Box::new(Wpcr { rate, max: (spec.num("max") as usize).clamp(16, 1 << 22), buf: None }), rate),
        "header_payload_tags" => {
            let d = TagDemux {
                trigger: spec.text("trigger"),
                length_key: spec.text("length_key"),
                end: spec.text("end"),
                header: (spec.num("header") as usize).min(1 << 20),
                payload: (spec.num("payload") as usize).min(1 << 24),
                scale: spec.num("scale").max(0.0),
                state: Part::Idle,
            };
            (Box::new(d), rate)
        }
        "il2p" => (Box::new(Il2p::default()), rate),
        _ => return crate::decoders::make(spec, rate),
    };
    Ok(b)
}

/// A burst being collected: its items, how many it may have, and its start tag.
struct Burst {
    items: Vec<u8>,
    len: usize,
    tag: Tag,
}

struct BurstToPdu {
    start: String,
    end: String,
    max: usize,
    /// 0 items as they are, 1 bits packed MSB first, 2 LSB first.
    order: usize,
    cur: Option<Burst>,
}
impl BurstToPdu {
    fn finish(&mut self, out: &mut Buf) {
        let Some(b) = self.cur.take() else { return };
        if b.items.is_empty() {
            return;
        }
        out.tags.push(Tag { at: out.p.len(), ..b.tag });
        out.p.push(if self.order == 0 { b.items } else { pack(&b.items, self.order == 2) });
    }
}
impl Block for BurstToPdu {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = ins[0];
        for (i, &v) in x.b.iter().enumerate() {
            if x.tags_at(i).any(|t| t.key == self.end) {
                self.finish(&mut outs[0]);
            }
            if let Some(t) = x.tags_at(i).find(|t| t.key == self.start) {
                self.finish(&mut outs[0]);
                let len = x.tags_at(i).find(|t| t.key == "length").and_then(|t| t.value.as_u64()).map_or(self.max, |n| (n as usize).clamp(1, self.max));
                self.cur = Some(Burst { items: Vec::new(), len, tag: t.clone() });
            }
            if let Some(b) = &mut self.cur {
                b.items.push(v);
                if b.items.len() >= b.len {
                    self.finish(&mut outs[0]);
                }
            }
        }
    }

    fn passes_tags(&self) -> bool {
        false
    }
}

/// Where the tag-steered demux is: waiting for a trigger, in a header (items left, the payload's
/// length once a length tag gave it) or in a payload (items left).
enum Part {
    Idle,
    Header(usize, Option<usize>),
    /// Items left, and the `packet_len` tag its first item still needs.
    Payload(usize, Option<serde_json::Value>),
}

/// Header/payload demux on samples: a trigger tag starts a header of fixed length on the first
/// output; the payload follows on the second, as long as a length tag (on the trigger or inside
/// the header) times the scale says, else the fixed length, cut short by an end tag; 0 runs to
/// the end tag. The trigger tag marks the header's first item, `packet_len` the payload's.
struct TagDemux {
    trigger: String,
    length_key: String,
    end: String,
    header: usize,
    payload: usize,
    scale: f64,
    state: Part,
}
impl Block for TagDemux {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = ins[0];
        for (i, &s) in x.c.iter().enumerate() {
            if x.tags_at(i).any(|t| t.key == self.end) && matches!(self.state, Part::Payload(..)) {
                self.state = Part::Idle;
            }
            if let Some(t) = x.tags_at(i).find(|t| t.key == self.trigger) {
                outs[0].tags.push(Tag { at: outs[0].c.len(), ..t.clone() });
                self.state = Part::Header(self.header, None);
            }
            let length = x.tags_at(i).find(|t| t.key == self.length_key).and_then(|t| t.value.as_f64()).map(|n| (n * self.scale).round().max(0.0) as usize);
            if let (Part::Header(_, len), Some(n)) = (&mut self.state, length) {
                *len = Some(n);
            }
            if let Part::Header(0, len) = self.state {
                self.state = self.start_payload(len);
            }
            match &mut self.state {
                Part::Idle => {}
                Part::Header(left, _) => {
                    outs[0].c.push(s);
                    *left -= 1;
                }
                Part::Payload(left, tag) => {
                    if let Some(v) = tag.take() {
                        outs[1].tags.push(Tag::new(outs[1].c.len(), "packet_len", v));
                    }
                    outs[1].c.push(s);
                    *left -= 1;
                }
            }
            match self.state {
                Part::Header(0, len) => self.state = self.start_payload(len),
                Part::Payload(0, _) => self.state = Part::Idle,
                _ => {}
            }
        }
    }

    fn passes_tags(&self) -> bool {
        false
    }
}

impl TagDemux {
    fn start_payload(&self, len: Option<usize>) -> Part {
        match len.unwrap_or(self.payload) {
            // Up to the end tag.
            0 if len.is_none() => Part::Payload(usize::MAX, Some(json!(null))),
            0 => Part::Idle,
            n => Part::Payload(n, Some(json!(n))),
        }
    }
}

struct Wpcr {
    rate: f64,
    max: usize,
    buf: Option<Vec<f32>>,
}
impl Wpcr {
    fn finish(&mut self, out: &mut Buf) {
        let Some((bits, cps)) = self.buf.take().and_then(|a| wpcr(&a)) else { return };
        let at = out.b.len();
        out.tags.push(Tag::new(at, "burst", json!((cps * self.rate * 10.0).round() / 10.0)));
        out.tags.push(Tag::new(at, "length", json!(bits.len())));
        out.b.extend(bits);
    }
}
impl Block for Wpcr {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = ins[0];
        for (i, &s) in x.r.iter().enumerate() {
            for t in x.tags_at(i) {
                if t.key == "burst_end" || t.key == "burst" {
                    self.finish(&mut outs[0]);
                }
                if t.key == "burst" {
                    self.buf = Some(Vec::new());
                }
            }
            if let Some(b) = &mut self.buf {
                b.push(s);
                if b.len() >= self.max {
                    self.finish(&mut outs[0]);
                }
            }
        }
    }

    fn passes_tags(&self) -> bool {
        false
    }
}

/// Whole-packet clock recovery on one burst: slice at the middle of the two levels, find the
/// symbol rate as the lowest strong peak in the spectrum of the transitions (harmonics lie above
/// it), take the clock phase from that bin, and keep one slice per symbol at the symbol centres.
/// Returns the bits and the symbol rate in cycles per sample.
pub(crate) fn wpcr(a: &[f32]) -> Option<(Vec<u8>, f64)> {
    let n = a.len();
    if n < 4 {
        return None;
    }
    let mean = a.iter().sum::<f32>() / n as f32;
    let level = |high: bool| {
        let (sum, count) = a.iter().filter(|&&x| (x > mean) == high).fold((0.0, 0), |(s, c), &x| (s + x, c + 1));
        sum / count.max(1) as f32
    };
    let mid = (level(true) + level(false)) / 2.0;
    let sliced: Vec<bool> = a.iter().map(|&x| x > mid).collect();
    let mut d: Vec<Complex32> = sliced.windows(2).map(|w| Complex32::new(f32::from(u8::from(w[0] != w[1])), 0.0)).collect();
    if d.iter().filter(|c| c.re > 0.0).count() < 2 {
        return None;
    }
    d.resize(n, Complex32::default());
    FftPlanner::new().plan_fft_forward(n).process(&mut d);
    let mag: Vec<f32> = d[..n / 2].iter().map(|c| c.norm()).collect();
    let top = mag.get(2..)?.iter().fold(0f32, |m, &v| m.max(v));
    let p = (2..mag.len()).find(|&k| mag[k] > 0.8 * top && mag[k] >= mag[k - 1] && mag.get(k + 1).is_none_or(|&r| mag[k] >= r))?;
    let cps = p as f64 / n as f64;
    let mut phase = 0.5 + d[p].arg() as f64 / TAU;
    if phase <= 0.5 {
        phase += 1.0;
    }
    let mut bits = Vec::new();
    for &s in &sliced {
        if phase >= 1.0 {
            phase -= 1.0;
            bits.push(u8::from(s));
        }
        phase += cps;
    }
    Some((bits, cps))
}

const IL2P_SYNC: u32 = 0xF1_5E48;
/// Header bytes before parity, and its parity bytes.
const HEADER: usize = 13;
const HEADER_PARITY: usize = 2;
/// AX.25 PID of each 4-bit IL2P PID.
const AX25_PID: [u8; 16] = [0xF0, 0xF0, 0x20, 0x01, 0x06, 0x07, 0x08, 0xF0, 0xF0, 0xF0, 0xF0, 0xCC, 0xCD, 0xCE, 0xCF, 0xF0];
/// AX.25 control byte of each IL2P U-frame opcode: SABM, DISC, DM, UA, FRMR, UI, XID, TEST.
const AX25_U: [u8; 8] = [0x2F, 0x43, 0x0F, 0x63, 0x87, 0x03, 0xAF, 0xE3];

/// Searching for the sync word while `invert` is `None`; then collecting `need` bytes.
#[derive(Default)]
struct Il2p {
    acc: u32,
    invert: Option<bool>,
    bits: u8,
    byte: u8,
    bytes: Vec<u8>,
    need: usize,
    /// The corrected, descrambled header and the bytes RS corrected so far.
    header: Option<Vec<u8>>,
    corrected: usize,
}

impl Il2p {
    fn reset(&mut self) {
        (self.acc, self.invert, self.header) = (0, None, None);
    }

    /// A whole header or payload has come in: the frame when one is complete.
    fn got(&mut self) -> Option<Vec<u8>> {
        let Some(h) = &self.header else {
            let mut cw = self.bytes[..HEADER + HEADER_PARITY].to_vec();
            self.corrected = rs_decode(&mut cw, HEADER_PARITY)?;
            let h = descramble(&cw[..HEADER]);
            let count = field(&h, 7, 11, 10);
            if count == 0 {
                return frame(&h, &[]);
            }
            self.need = HEADER + HEADER_PARITY + blocks(count, field(&h, 7, 0, 1) == 1).iter().map(|(d, p)| d + p).sum::<usize>();
            self.header = Some(h);
            return None;
        };
        let (mut at, mut payload) = (HEADER + HEADER_PARITY, Vec::new());
        for (data, parity) in blocks(field(h, 7, 11, 10), field(h, 7, 0, 1) == 1) {
            let mut cw = self.bytes[at..at + data + parity].to_vec();
            self.corrected += rs_decode(&mut cw, parity)?;
            payload.extend(descramble(&cw[..data]));
            at += data + parity;
        }
        frame(h, &payload)
    }
}

impl Block for Il2p {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &b in &ins[0].b {
            let b = b & 1;
            let Some(invert) = self.invert else {
                self.acc = (self.acc << 1 | b as u32) & 0xFF_FFFF;
                for inv in [false, true] {
                    let acc = if inv { !self.acc & 0xFF_FFFF } else { self.acc };
                    if (acc ^ IL2P_SYNC).count_ones() <= 1 {
                        (self.invert, self.bits, self.need, self.header) = (Some(inv), 0, HEADER + HEADER_PARITY, None);
                        self.bytes.clear();
                        break;
                    }
                }
                continue;
            };
            self.byte = self.byte << 1 | (b ^ u8::from(invert));
            self.bits += 1;
            if self.bits < 8 {
                continue;
            }
            self.bits = 0;
            self.bytes.push(self.byte);
            if self.bytes.len() < self.need {
                continue;
            }
            let header = self.header.is_none();
            match self.got() {
                Some(f) => {
                    outs[0].tags.push(Tag::new(outs[0].p.len(), "corrected", self.corrected.into()));
                    outs[0].p.push(f);
                    self.reset();
                }
                // A good header waits for its payload; anything else starts the search again.
                None if header && self.header.is_some() => {}
                None => self.reset(),
            }
        }
    }

    fn passes_tags(&self) -> bool {
        false
    }
}

/// Undoes IL2P's scrambler (x^9 + x^4 + 1, from 0x1F0 for each block), MSB first.
pub(crate) fn descramble(d: &[u8]) -> Vec<u8> {
    let mut s: u32 = 0x1F0;
    d.iter()
        .map(|&byte| {
            (0..8).rev().fold(0u8, |o, k| {
                let i = (byte >> k & 1) as u32;
                let out = (i ^ s) & 1;
                s = ((s >> 1) | (i << 8)) ^ (i << 3);
                o << 1 | out as u8
            })
        })
        .collect()
}

/// A header field: bit `bit` of bytes `lsb + 1 − width` … `lsb`, most significant first.
pub(crate) fn field(h: &[u8], bit: u8, lsb: usize, width: usize) -> usize {
    (lsb + 1 - width..=lsb).fold(0, |v, i| v << 1 | (h[i] >> bit & 1) as usize)
}

/// The payload's (data, parity) blocks, the larger ones first.
pub(crate) fn blocks(count: usize, max_fec: bool) -> Vec<(usize, usize)> {
    let n = count.div_ceil(if max_fec { 239 } else { 247 });
    let small = count / n;
    let parity = match small {
        _ if max_fec => 16,
        0..=61 => 2,
        62..=123 => 4,
        124..=185 => 6,
        _ => 8,
    };
    (0..n).map(|k| (if k < count - n * small { small + 1 } else { small }, parity)).collect()
}

/// The AX.25 frame (without its CRC): the payload itself for header type 0; for type 1 the
/// addresses, control and PID from the header, then the payload.
fn frame(h: &[u8], payload: &[u8]) -> Option<Vec<u8>> {
    if field(h, 7, 1, 1) == 0 {
        return (!payload.is_empty()).then(|| payload.to_vec());
    }
    let call = |r: std::ops::Range<usize>| {
        let c: String = h[r].iter().map(|&c| ((c & 0x3F) + 0x20) as char).collect::<String>().trim_end().to_string();
        (!c.is_empty() && c.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())).then_some(c)
    };
    let (dst, src) = (call(0..6)?, call(6..12)?);
    let (pid, ctl) = (field(h, 6, 4, 4), field(h, 6, 11, 7) as u8);
    let (pf, cmd) = ((ctl >> 6) & 1, ctl & 4 != 0);
    let (control, l3, cmd) = match pid {
        0 => (((ctl >> 3) & 7) << 5 | pf << 4 | (ctl & 3) << 2 | 1, None, cmd),
        1 => (AX25_U[(ctl >> 3 & 7) as usize] | pf << 4, None, cmd),
        _ if field(h, 6, 0, 1) == 1 => (0x03 | pf << 4, Some(AX25_PID[pid]), cmd),
        _ => (((ctl >> 3) & 7) << 5 | pf << 4 | (ctl & 7) << 1, Some(AX25_PID[pid]), true),
    };
    let addr = |c: &str, ssid: u8, c_bit: bool, last: bool| {
        let mut a: Vec<u8> = format!("{c:<6}").bytes().map(|b| b << 1).collect();
        a.push(0x60 | ssid << 1 | if c_bit { 0x80 } else { 0 } | u8::from(last));
        a
    };
    let mut f = addr(&dst, h[12] >> 4, cmd, false);
    f.extend(addr(&src, h[12] & 0x0F, !cmd, true));
    f.push(control);
    f.extend(l3);
    f.extend_from_slice(payload);
    Some(f)
}
