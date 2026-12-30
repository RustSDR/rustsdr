//! IEEE 802.15.4 2.4 GHz PHY (O-QPSK, 2 Mchip/s, 32-chip sequences per 4-bit symbol, half-sine
//! pulses) with the MAC header and the Zigbee NWK/APS headers.
//!
//! O-QPSK with half-sine pulses is MSK: over each chip interval the phase turns ±90°, so an FM
//! discriminator gives one "frequency chip" per interval. Interval k depends on chips k−1 and k;
//! the receiver matches 31 of each symbol's 32 frequency chips (the first depends on the symbol
//! before). Preamble 8 × symbol 0, SFD 0xA7, PHR (frame length), PSDU; low nibble first.
//!
//! MAC frames of every version are read (802.15.4-2015 frame version 2 too: PAN ID rules, header
//! and payload IEs, the auxiliary security header). Data frames are Zigbee (NWK header) or
//! 6LoWPAN (Thread); MAC-secured Thread frames are opened with the network key the user entered
//! (settings `{"keys": {"thread": "<32 hex digits>"}}`, see `thread`).
//!
//! Extended (64-bit) addresses are never reported: each becomes "device #N".

use crate::phy::Fsk;
use crate::thread::{self, Thread};
use crate::{Labels, crc_failed, hex};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};
use std::f64::consts::{PI, TAU};

pub const MIN_RATE: f64 = 4e6;
const CHIP_RATE: f64 = 2e6;
/// Symbol 0's chips c0…c31 (IEEE 802.15.4, 2450 MHz band).
const SYMBOL0: u32 = 0b1101_1001_1100_0011_0101_0010_0010_1110;
/// Frequency-chip mismatches tolerated in the 64-chip SFD (symbols 7, A).
const SFD_ERRORS: u32 = 8;

/// Chips of `sym`: 1–7 rotate symbol 0 right by 4 chips each; 8–15 are 0–7 with odd chips inverted.
pub fn chips(sym: u8) -> [bool; 32] {
    chips_of(SYMBOL0, sym)
}

/// [`chips`] for another code built the same way from its symbol 0 `s0` (c0 = bit 31).
pub fn chips_of(s0: u32, sym: u8) -> [bool; 32] {
    let base = s0.rotate_right(4 * (sym as u32 & 7));
    std::array::from_fn(|k| ((base >> (31 - k)) & 1 == 1) ^ (sym >= 8 && k % 2 == 1))
}

/// Symbols of bytes, low nibble first.
fn symbols(bytes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    bytes.iter().flat_map(|b| [b & 15, b >> 4])
}

/// Frequency chips (first interval = MSB) of `syms`'s last `n` symbols, from the modulator itself.
fn freq_chips(s0: u32, syms: &[u8], n: usize) -> u64 {
    let rate = 8.0 * CHIP_RATE;
    let c: Vec<bool> = syms.iter().flat_map(|&s| chips_of(s0, s)).collect();
    let x = synth::oqpsk(&c, rate, 0.0);
    let first = (syms.len() - n) * 32;
    (first..syms.len() * 32).fold(0, |a, k| {
        let i = ((k as f64 + 0.5) * 8.0) as usize;
        (a << 1) | ((x[i] * x[i - 1].conj()).arg() > 0.0) as u64
    })
}

/// 802.15.4 FCS: CRC-16 x^16+x^12+x^5+1, initial 0, bits LSB first (CRC-16/KERMIT); sent low byte first.
pub fn fcs(b: &[u8]) -> u16 {
    sdr_dsp::crc::crc16_lsb(b, 0x8408, 0)
}

pub struct Rx {
    dsss: Dsss,
    labels: Labels,
    thread: Thread,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            dsss: Dsss::new(rate, CHIP_RATE, SYMBOL0, [7, 0xA]),
            labels: Labels::default(),
            thread: Thread::default(),
        }
    }
}

/// An O-QPSK receiver for 32-chip codes built like 802.15.4's (see [`chips_of`]): preamble of
/// symbol 0, a two-symbol SFD, then symbols low nibble first.
pub(crate) struct Dsss {
    pub fsk: Fsk,
    /// Frequency-chip templates; bit 31 (the interval that depends on the previous symbol) masked.
    pub tmpl: [u32; 16],
    sfd: u64,
    reg: u64,
    inv: Option<bool>,
    chips: u32,
    nchips: u32,
    syms: Vec<u8>,
}

impl Dsss {
    pub fn new(rate: f64, chip_rate: f64, s0: u32, sfd: [u8; 2]) -> Self {
        Self {
            fsk: Fsk::new(rate, 0.0, chip_rate, chip_rate / 4.0),
            tmpl: std::array::from_fn(|s| freq_chips(s0, &[0, s as u8], 1) as u32 & 0x7FFF_FFFF),
            sfd: freq_chips(s0, &[0, 0, sfd[0], sfd[1]], 2),
            reg: 0,
            inv: None,
            chips: 0,
            nchips: 0,
            syms: Vec::new(),
        }
    }

    /// One frequency chip; returns the symbols after the SFD when `need` (symbols the frame has,
    /// from those so far; 0 = not a frame) is reached.
    pub fn push(&mut self, c: bool, need: impl Fn(&[u8]) -> usize) -> Option<Vec<u8>> {
        let Some(inv) = self.inv else {
            self.reg = (self.reg << 1) | c as u64;
            if (self.reg ^ self.sfd).count_ones() <= SFD_ERRORS {
                self.inv = Some(false);
            } else if (!self.reg ^ self.sfd).count_ones() <= SFD_ERRORS {
                self.inv = Some(true);
            }
            return None;
        };
        self.chips = (self.chips << 1) | (c ^ inv) as u32;
        self.nchips += 1;
        if self.nchips < 32 {
            return None;
        }
        self.nchips = 0;
        let w = self.chips & 0x7FFF_FFFF;
        let s = (0..16)
            .min_by_key(|&s| (w ^ self.tmpl[s]).count_ones())
            .unwrap_or(0);
        self.syms.push(s as u8);
        let n = need(&self.syms);
        if n > self.syms.len() {
            return None;
        }
        self.inv = None;
        self.reg = 0;
        let s = std::mem::take(&mut self.syms);
        (n > 0).then_some(s)
    }
}

/// Symbols back to bytes, low nibble first.
pub(crate) fn bytes(syms: &[u8]) -> Vec<u8> {
    syms.as_chunks::<2>().0.iter().map(|[a, b]| a | b << 4).collect()
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut chips = Vec::new();
        self.dsss.fsk.process(iq, |c| {
            chips.push(c);
            false
        });
        // shortcut: the slicer threshold is not frozen during a frame; MSK frequency chips are balanced enough.
        for c in chips {
            // PHR: bits 6–0 the PSDU length; shorter than 5 bytes is no MAC frame.
            let need = |s: &[u8]| match s {
                [a, b, ..] if (a | b << 4) & 0x7F >= 5 => 2 + 2 * ((a | b << 4) & 0x7F) as usize,
                [_, _, ..] => 0,
                _ => 2,
            };
            let Some(s) = self.dsss.push(c, need) else { continue };
            let f = bytes(&s[2..]);
            let Some(payload) = psdu(&f, &mut self.labels, &mut self.thread) else { continue };
            out.events.push(PluginEvent {
                source: 0,
                kind: "zigbee".into(),
                payload,
            });
        }
    }

    /// Says only whether a Thread network key is set, never the key.
    fn settings(&self) -> Value {
        if self.thread.has_key() { json!({ "keys_set": 1 }) } else { json!({}) }
    }

    /// `{"keys": {"thread": "<32 hex digits>"}}` sets the Thread network key, `{"keys": {}}`
    /// clears it; settings without "keys" leave it as it is.
    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)?;
        if let Some(k) = v.get("keys") {
            let hex = k.get("thread").and_then(Value::as_str);
            self.thread.set_key(hex);
            if hex.is_some() && !self.thread.has_key() {
                return Err(sdr_core::Error::InvalidArgument("the Thread network key must be 32 hex digits".into()));
            }
        }
        Ok(())
    }
}

/// A PSDU with its FCS → its event; `None` for acknowledgements and frames without a source address.
pub fn psdu(f: &[u8], labels: &mut Labels, th: &mut Thread) -> Option<Value> {
    let n = f.len();
    if fcs(&f[..n - 2]) != u16::from_le_bytes([f[n - 2], f[n - 1]]) {
        return Some(crc_failed("802.15.4"));
    }
    let mut p = decode_with(&f[..n - 2], labels, th)?;
    p["frame_hex"] = crate::hex(&masked(&f[..n - 2])).into(); // for the bit view
    Some(p)
}

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// The MAC header of an MPDU (IEEE 802.15.4-2015 § 7.2.2; PAN IDs by table 7-2 for frame version
/// 2). Addresses as sent (LSB first); `at`: where the auxiliary security header, the header IEs or
/// the payload start.
pub struct Mhr<'a> {
    pub ftype: u16,
    pub secured: bool,
    /// Header IEs follow (frame version 2 only).
    pub ie: bool,
    pub version: u16,
    pub seq: Option<u8>,
    /// The source PAN, or the destination's when the source's is left out.
    pub pan: Option<u16>,
    pub dst: &'a [u8],
    pub src: &'a [u8],
    pub at: usize,
}

/// `None` for frame types 4–7 (multipurpose, fragment, extended: other layouts), reserved
/// address modes or version 3, and frames cut short.
/// The frame with its 64-bit (extended) addresses zeroed: they are MACs, never shown.
pub(crate) fn masked(b: &[u8]) -> Vec<u8> {
    let mut out = b.to_vec();
    if let Some(h) = mhr(b) {
        for a in [h.dst, h.src].into_iter().filter(|a| a.len() == 8) {
            let at = a.as_ptr() as usize - b.as_ptr() as usize;
            out[at..at + 8].fill(0);
        }
    }
    out
}

pub fn mhr(b: &[u8]) -> Option<Mhr<'_>> {
    let fc = u16le(b, 0)?;
    let (ftype, version, comp) = (fc & 7, (fc >> 12) & 3, fc & 0x40 != 0);
    let (dm, sm) = ((fc >> 10) & 3, (fc >> 14) & 3);
    if ftype > 3 || dm == 1 || sm == 1 || version == 3 {
        return None;
    }
    let mut at = 2;
    let seq = if version == 2 && fc & 0x100 != 0 {
        None
    } else {
        at = 3;
        Some(*b.get(2)?)
    };
    let (dpan, span) = if version < 2 {
        (dm != 0, sm != 0 && !comp)
    } else {
        match (dm, sm) {
            (0, 0) => (comp, false),
            (0, _) => (false, !comp),
            (_, 0) => (!comp, false),
            (3, 3) => (!comp, false),
            _ => (true, !comp),
        }
    };
    let size = |m: u16| if m == 3 { 8 } else { m as usize };
    let dst_pan = if dpan { Some(u16le(b, at)?) } else { None };
    at += 2 * dpan as usize;
    let dst = b.get(at..at + size(dm))?;
    at += dst.len();
    let src_pan = if span { Some(u16le(b, at)?) } else { None };
    at += 2 * span as usize;
    let src = b.get(at..at + size(sm))?;
    at += src.len();
    Some(Mhr { ftype, secured: fc & 8 != 0, ie: version == 2 && fc & 0x200 != 0, version, seq, pan: src_pan.or(dst_pan), dst, src, at })
}

/// The auxiliary security header.
pub struct Aux {
    pub level: u8,
    pub key_mode: u8,
    pub counter: Option<u32>,
    pub key_index: Option<u8>,
    pub len: usize,
}

pub fn aux(b: &[u8]) -> Option<Aux> {
    let sc = *b.first()?;
    let key_mode = (sc >> 3) & 3;
    // Bit 5: frame counter suppressed (2015).
    let counter = if sc & 0x20 == 0 { Some(u32::from_le_bytes(b.get(1..5)?.try_into().ok()?)) } else { None };
    let len = 1 + 4 * counter.is_some() as usize + [0, 1, 5, 9][key_mode as usize];
    let key_index = (key_mode != 0).then(|| b.get(len - 1).copied()).flatten();
    (b.len() >= len).then_some(Aux { level: sc & 7, key_mode, counter, key_index, len })
}

/// Skips header IEs from `at` (to `end` at most); also says whether payload IEs follow (HT1).
fn header_ies(b: &[u8], mut at: usize, end: usize) -> (usize, bool) {
    while at + 2 <= end {
        let d = u16le(b, at).unwrap_or(0);
        at += 2 + (d & 0x7F) as usize;
        match (d >> 7) & 0xFF {
            0x7E => return (at, true),
            0x7F => return (at, false),
            _ => {}
        }
    }
    (at.min(end), false)
}

/// Where the payload proper starts after payload IEs (up to and including a termination IE).
fn payload_ies(b: &[u8]) -> usize {
    let mut at = 0;
    while let Some(d) = u16le(b, at) {
        at += 2 + (d & 0x7FF) as usize;
        if (d >> 11) & 15 == 15 {
            break;
        }
    }
    at.min(b.len())
}

fn cluster(c: u16) -> String {
    match c {
        0x0000 => "Basic".into(),
        0x0001 => "Power Configuration".into(),
        0x0006 => "On/Off".into(),
        0x0008 => "Level Control".into(),
        0x0019 => "OTA Upgrade".into(),
        0x0300 => "Color Control".into(),
        0x0402 => "Temperature Measurement".into(),
        0x0405 => "Relative Humidity".into(),
        0x0406 => "Occupancy Sensing".into(),
        0x0500 => "IAS Zone".into(),
        0x0702 => "Metering".into(),
        _ => format!("cluster 0x{c:04X}"),
    }
}

/// A short address as hex, an extended one as its label.
fn addr_name(a: &[u8], labels: &mut Labels) -> String {
    match a.len() {
        2 => format!("0x{:04X}", u16le(a, 0).unwrap_or(0)),
        8 => labels.label(a),
        _ => String::new(),
    }
}

/// Decodes an MPDU without its FCS, without a Thread key. `None` for frames that name no sender
/// (acknowledgements, beacon requests), which add nothing to a device list.
pub fn decode(b: &[u8], labels: &mut Labels) -> Option<Value> {
    decode_with(b, labels, &mut Thread::default())
}

/// [`decode`], opening MAC-secured (Thread) frames with `th`'s network key.
pub fn decode_with(b: &[u8], labels: &mut Labels, th: &mut Thread) -> Option<Value> {
    let h = mhr(b)?;
    if h.src.is_empty() || h.ftype == 2 {
        return None;
    }
    let (dst, src) = (addr_name(h.dst, labels), addr_name(h.src, labels));
    let pan = h.pan.map_or_else(|| "?".into(), |p| format!("{p:04X}"));
    let kind = ["beacon", "data", "ack", "command"][h.ftype as usize];
    let mut p = json!({
        "protocol": "802.15.4",
        "crc_ok": true,
        "frame": kind,
        "pan": pan,
        "src": src,
        "dst": dst,
        "encrypted": h.secured,
        "id": format!("PAN {pan} · {src}"),
    });
    if let Some(s) = h.seq {
        p["seq"] = json!(s);
    }
    let mut summary = vec![if dst.is_empty() { kind.to_string() } else { format!("{kind} › {dst}") }];
    let mut at = h.at;
    let sec = if h.secured {
        let a = aux(b.get(at..)?)?;
        at += a.len;
        Some(a)
    } else {
        None
    };
    let end = b.len().checked_sub(sec.as_ref().map_or(0, |a| thread::mic_len(a.level)))?;
    let mut pies = false;
    if h.ie {
        (at, pies) = header_ies(b, at, end);
    }
    let mut payload = b.get(at..end)?.to_vec();
    if let Some(a) = &sec {
        p["security_level"] = json!(a.level);
        if let Some(i) = a.key_index {
            p["key_index"] = json!(i);
        }
        // Thread names its MAC keys by index (key id mode 1); Zigbee does not secure the MAC.
        if a.key_mode == 1 {
            p["protocol"] = json!("Thread");
        }
        // Before 2015 a command's identifier stays in the clear.
        let open = if h.ftype == 3 && h.version < 2 && at < end { 1 } else { 0 };
        let ext = th.ext_of(h.src);
        let opened = match (ext, a.counter, a.key_mode) {
            (Some(e), Some(c), 1) => th.open_mac(&b[..at + open], &b[at + open..], &e, c, a.level, a.key_index.unwrap_or(0)),
            _ => None,
        };
        let Some(pt) = opened else {
            summary.push(match (th.has_key() && a.key_mode == 1, ext) {
                (false, _) => "encrypted".into(),
                (true, None) => "encrypted (sender's long address not heard yet)".to_string(),
                (true, Some(_)) => {
                    p["key_error"] = json!("the network key does not fit");
                    "encrypted (key does not fit)".into()
                }
            });
            p["summary"] = json!(summary.join(" · "));
            return Some(p);
        };
        p["decrypted"] = json!(true);
        payload = [&b[at..at + open], &pt[..]].concat();
    }
    if pies {
        payload.drain(..payload_ies(&payload));
    }
    if h.ftype == 3 {
        let cmd = match payload.first() {
            Some(1) => "association request",
            Some(2) => "association response",
            Some(4) => "data request",
            Some(7) => "beacon request",
            _ => "other command",
        };
        summary.push(cmd.into());
    } else if h.ftype == 1 {
        let zigbee = !h.secured && is_nwk(&payload);
        let dispatch = matches!(payload.first(), Some(0x41 | 0x50 | 0x60..=0xC7 | 0xE0..=0xE7));
        if !zigbee && dispatch {
            summary.extend(thread::lowpan(&payload, h.src, h.dst, th, &mut p));
            if p["protocol"] == "802.15.4" {
                let thread = matches!(p["service"].as_str(), Some("MLE" | "CoAP"));
                p["protocol"] = json!(if thread { "Thread" } else { "6LoWPAN" });
            }
        } else {
            summary.extend(nwk(&payload, &mut p, labels));
        }
    }
    p["summary"] = json!(summary.join(" · "));
    Some(p)
}

/// A Zigbee NWK frame control: data or command frame, protocol version 1 or 2.
fn is_nwk(b: &[u8]) -> bool {
    u16le(b, 0).is_some_and(|fc| (1..=2).contains(&((fc >> 2) & 0x0F)) && fc & 3 <= 1 && b.len() >= 8)
}

/// Zigbee NWK header and, when not secured, the APS header. Returns summary parts.
fn nwk(b: &[u8], p: &mut Value, labels: &mut Labels) -> Vec<String> {
    let Some(fc) = u16le(b, 0) else {
        return Vec::new();
    };
    let version = (fc >> 2) & 0x0F;
    if !(1..=2).contains(&version) || b.len() < 8 || fc & 3 > 1 {
        p["payload"] = json!(hex(b));
        return Vec::new();
    }
    p["protocol"] = json!("Zigbee");
    let (dst, src) = (u16le(b, 2).unwrap_or(0), u16le(b, 4).unwrap_or(0));
    let mut at = 8;
    for bit in [0x0800, 0x1000] {
        if fc & bit != 0 {
            let _ = b.get(at..at + 8).map(|a| labels.label(a));
            at += 8;
        }
    }
    if fc & 0x0100 != 0 {
        at += 1;
    }
    if fc & 0x0400 != 0 {
        at += 2 + 2 * *b.get(at).unwrap_or(&0) as usize;
    }
    p["nwk_src"] = json!(format!("0x{src:04X}"));
    p["nwk_dst"] = json!(format!("0x{dst:04X}"));
    let mut out = vec![format!("NWK 0x{src:04X} › 0x{dst:04X}")];
    if fc & 3 == 1 {
        out.push("NWK command".into());
    }
    if fc & 0x0200 != 0 {
        p["encrypted"] = json!(true);
        out.push("encrypted".into());
        return out;
    }
    // APS data frame: control, endpoint or group, cluster, profile, source endpoint, counter.
    let Some(&afc) = b.get(at) else { return out };
    if afc & 3 != 0 || afc & 0x20 != 0 {
        if afc & 0x20 != 0 {
            p["encrypted"] = json!(true);
            out.push("encrypted".into());
        }
        return out;
    }
    let skip = if (afc >> 2) & 3 == 3 { 2 } else { 1 };
    if let (Some(c), Some(pr)) = (u16le(b, at + 1 + skip), u16le(b, at + 3 + skip)) {
        p["cluster"] = json!(c);
        p["profile"] = json!(pr);
        out.push(cluster(c));
    }
    out
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// O-QPSK, half-sine pulses: even chips on I, odd chips on Q delayed by one chip.
    pub fn oqpsk(chips: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        oqpsk_at(chips, CHIP_RATE, rate, offset)
    }

    /// [`oqpsk`] at another chip rate.
    pub fn oqpsk_at(chips: &[bool], chip_rate: f64, rate: f64, offset: f64) -> Vec<Complex32> {
        let n = ((chips.len() + 1) as f64 * rate / chip_rate) as usize;
        let c = |j: i64| match chips.get(j as usize) {
            Some(&b) if j >= 0 => {
                if b {
                    1.0
                } else {
                    -1.0
                }
            }
            _ => 0.0,
        };
        (0..n)
            .map(|i| {
                let u = i as f64 * chip_rate / rate;
                let k = u.floor() as i64;
                let (e, o) = if k % 2 == 0 { (k, k - 1) } else { (k - 1, k) };
                let pulse = |j: i64| (PI * (u - j as f64) / 2.0).sin();
                let ph = TAU * offset * i as f64 / rate;
                Complex32::new((c(e) * pulse(e)) as f32, (c(o) * pulse(o)) as f32)
                    * Complex32::from_polar(1.0, ph as f32)
            })
            .collect()
    }

    /// PPDU chips: preamble (four zero bytes), SFD 0xA7, PHR, then the MPDU with its FCS appended.
    pub fn ppdu_chips(mpdu: &[u8]) -> Vec<bool> {
        let mut m = mpdu.to_vec();
        m.extend(fcs(mpdu).to_le_bytes());
        let mut bytes = vec![0, 0, 0, 0, 0xA7, m.len() as u8];
        bytes.extend(m);
        symbols(&bytes).flat_map(chips).collect()
    }

    /// A Zigbee data frame: MAC (PAN ID compression, short addresses), NWK, APS with `cluster`.
    pub fn zigbee_data(pan: u16, src: u16, dst: u16, nwk_secure: bool, cluster: u16) -> Vec<u8> {
        let mut b = vec![0x41, 0x88, 0x17];
        b.extend(pan.to_le_bytes());
        b.extend(dst.to_le_bytes());
        b.extend(src.to_le_bytes());
        let nfc: u16 = 0x0008 | if nwk_secure { 0x0200 } else { 0 };
        b.extend(nfc.to_le_bytes());
        b.extend(dst.to_le_bytes());
        b.extend(src.to_le_bytes());
        b.extend([30, 0x42]);
        b.extend([0x00, 0x01]);
        b.extend(cluster.to_le_bytes());
        b.extend([0x04, 0x01, 0x01, 0x07, 0x18, 0x01, 0x0A]);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn chip_table() {
        let s = |v: &[bool; 32]| {
            v.iter()
                .map(|&b| if b { '1' } else { '0' })
                .collect::<String>()
        };
        assert_eq!(s(&chips(0)), "11011001110000110101001000101110");
        assert_eq!(s(&chips(1)), "11101101100111000011010100100010");
        assert_eq!(s(&chips(8)), "10001100100101100000011101111011");
        assert_eq!(s(&chips(15)), "11001001011000000111011110111000");
        // CRC-16/KERMIT check value for "123456789".
        assert_eq!(fcs(b"123456789"), 0x2189);
    }

    #[test]
    fn templates_tell_symbols_apart() {
        let rx = Rx::new(MIN_RATE);
        for a in 0..16 {
            for b in a + 1..16 {
                assert!((rx.dsss.tmpl[a] ^ rx.dsss.tmpl[b]).count_ones() >= 12, "{a} {b}");
            }
        }
    }

    #[test]
    fn decodes_mac_nwk_aps() {
        let mut l = Labels::default();
        let p = decode(&zigbee_data(0x1A62, 0x0001, 0x0000, false, 0x0006), &mut l).unwrap();
        assert_eq!(p["id"], "PAN 1A62 · 0x0001");
        assert_eq!(p["summary"], "data › 0x0000 · NWK 0x0001 › 0x0000 · On/Off");
        let p = decode(&zigbee_data(0x1A62, 0x0001, 0x0000, true, 0x0006), &mut l).unwrap();
        assert_eq!(
            (p["protocol"].as_str(), p["encrypted"].as_bool()),
            (Some("Zigbee"), Some(true))
        );
        // Extended source address › label; the address bytes do not appear.
        let mut b = vec![0x43, 0xC8, 0x05, 0x62, 0x1A, 0xFF, 0xFF];
        b.extend([0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        b.push(0x04);
        let p = decode(&b, &mut l).unwrap();
        assert_eq!(
            (p["id"].as_str(), p["summary"].as_str()),
            (
                Some("PAN 1A62 · device #1"),
                Some("command › 0xFFFF · data request")
            )
        );
        // An acknowledgement has no sender.
        assert!(decode(&[0x02, 0x00, 0x05], &mut l).is_none());
    }

    fn hx(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// IEEE 802.15.4-2006 Annex C.2.3 (as in OpenThread's `test_aes.cpp`, © The OpenThread
    /// Authors, BSD-3-Clause): a MAC command frame, ENC-MIC-64, command identifier in the clear.
    #[test]
    fn ieee_ccm_star_vector() {
        let f = hx("2BDC842143020000000048DEACFFFF010000000048DEAC060500000001");
        let h = mhr(&f).unwrap();
        let a = aux(&f[h.at..]).unwrap();
        assert_eq!((h.at, a.level, a.key_mode, a.counter, a.len), (23, 6, 0, Some(5), 5));
        let ext = [0xAC, 0xDE, 0x48, 0, 0, 0, 0, 1];
        let n = thread::nonce(&ext, 5, 6);
        let key: [u8; 16] = std::array::from_fn(|i| 0xC0 + i as u8);
        let sealed = thread::ccm_seal(&key, &n, &f, &[0xCE], 8);
        assert_eq!(sealed, hx("D84FDE529061F9C6F1"));
        assert_eq!(crate::zwave_sec::ccm_open(&key, &n, &f, &sealed[..1], &sealed[1..]), Some(vec![0xCE]));
    }

    /// A Thread data frame (2006 layout, key id mode 1) from an extended source to broadcast,
    /// carrying CoAP to the management port, sealed with the MAC key of key sequence 0.
    fn thread_frame(src_short: bool) -> Vec<u8> {
        let fc: u16 = 0x0001 | 0x0008 | 0x0040 | 2 << 10 | 1 << 12 | if src_short { 2 } else { 3 } << 14;
        let mut b = fc.to_le_bytes().to_vec();
        b.extend([0x42, 0xCE, 0xFA, 0xFF, 0xFF]);
        if src_short {
            b.extend([0x00, 0x04]);
        } else {
            b.extend([0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        }
        b.extend([0x0D, 0x2A, 0, 0, 0, 0x01]);
        let mut pt = vec![0x7E, 0x33, 0xF4, 0x16, 0x33, 0xF0, 0xBF];
        pt.extend([0x52, 0x02, 0x00, 0x01, 0xAA, 0xBB, 0xB1, b'a', 0x02, b'a', b's', 0xFF, 1]);
        let (_, mac) = thread::keys_for(&std::array::from_fn(|i| (i as u8) * 0x11), 0);
        let n = thread::nonce(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88], 42, 5);
        let sealed = thread::ccm_seal(&mac, &n, &b, &pt, 4);
        b.extend(sealed);
        b
    }

    #[test]
    fn thread_frames_with_and_without_the_key() {
        let mut l = Labels::default();
        let mut th = Thread::default();
        let f = thread_frame(false);
        let p = decode_with(&f, &mut l, &mut th).unwrap();
        assert_eq!((p["protocol"].as_str(), p["key_index"].as_u64()), (Some("Thread"), Some(1)));
        assert_eq!(p["summary"], "data › 0xFFFF · encrypted");
        assert_eq!(p["id"], "PAN FACE · device #1");
        th.set_key(Some("00112233445566778899aabbccddeeff"));
        let p = decode_with(&f, &mut l, &mut th).unwrap();
        assert_eq!(p["summary"], "data › 0xFFFF · CoAP POST a/as");
        assert_eq!((p["decrypted"].as_bool(), p["uri"].as_str()), (Some(true), Some("a/as")));
        // The extended address never appears in the event.
        assert!(!p.to_string().contains("8877") && !p.to_string().contains("1122334455"));
        // A bit flipped in the MIC; another key; a short sender never heard in MLE.
        let mut bad = f.clone();
        *bad.last_mut().unwrap() ^= 1;
        let p = decode_with(&bad, &mut l, &mut th).unwrap();
        assert_eq!(p["summary"], "data › 0xFFFF · encrypted (key does not fit)");
        let p = decode_with(&thread_frame(true), &mut l, &mut th).unwrap();
        assert_eq!(p["summary"], "data › 0xFFFF · encrypted (sender's long address not heard yet)");
        th.set_key(Some("ffeeddccbbaa99887766554433221100"));
        assert_eq!(decode_with(&f, &mut l, &mut th).unwrap()["key_error"], "the network key does not fit");
    }

    /// Frame version 2: no sequence number, no PAN IDs (both extended, compressed), a header IE
    /// and the HT2 termination, then an unsecured MLE Discovery Request.
    #[test]
    fn frame_version_2_with_header_ies() {
        let fc: u16 = 0x0001 | 0x0040 | 0x0100 | 0x0200 | 3 << 10 | 2 << 12 | 3 << 14;
        let mut b = fc.to_le_bytes().to_vec();
        b.extend([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
        b.extend([0x04, 0x0D, 0x10, 0x00, 0x35, 0x0C, 0x80, 0x3F]);
        b.extend([0x7F, 0x3B, 0x01, 0xF0, 0x4D, 0x4C, 0x4D, 0x4C, 0x00, 0x00, 0xFF, 16]);
        let h = mhr(&b).unwrap();
        assert_eq!((h.seq, h.pan, h.at, h.version), (None, None, 18, 2));
        let p = decode(&b, &mut Labels::default()).unwrap();
        assert_eq!(p["summary"], "data › device #1 · MLE Discovery Request");
        assert_eq!((p["protocol"].as_str(), p["pan"].as_str()), (Some("Thread"), Some("?")));
        // Version 2 PAN rules: short destination, extended source, not compressed: both PAN IDs.
        let fc: u16 = 0x0001 | 2 << 10 | 2 << 12 | 3 << 14;
        let mut b = fc.to_le_bytes().to_vec();
        b.extend([7, 0x34, 0x12, 0xFF, 0xFF, 0x78, 0x56, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(mhr(&b).unwrap().pan, Some(0x5678));
        // Multipurpose frames and reserved modes have other layouts; a cut frame is refused.
        assert!(mhr(&[0x25, 0xD7, 0xCD, 0xAB]).is_none());
        assert!(mhr(&b[..10]).is_none());
    }

    #[test]
    fn round_trip_with_noise_and_offset() {
        let rate = 4e6;
        for (k, off) in [0.0, 80e3, -60e3].into_iter().enumerate() {
            let iq = oqpsk(
                &ppdu_chips(&zigbee_data(0x1A62, 0x1234, 0x0000, true, 0)),
                rate,
                off,
            );
            let mut x = crate::phy::synth::noisy(&iq, 3000, 0.35, k as u32 + 11);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(7000) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{off}: {:?}", out.events);
            assert_eq!(out.events[0].payload["id"], "PAN 1A62 · 0x1234");
            assert_eq!(out.events[0].payload["encrypted"], true);
        }
    }
    #[test]
    fn bit_view_hides_extended_addresses() {
        // Data frame, 2006 version, dst short 0xFFFF, src extended, PAN compressed.
        let mut f = vec![0x41, 0xC8, 0x07, 0x34, 0x12, 0xFF, 0xFF];
        f.extend([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
        f.extend([0xAB, 0xCD]);
        let m = masked(&f);
        assert_eq!(&m[7..15], &[0; 8]);
        assert_eq!((&m[..7], &m[15..]), (&f[..7], &f[15..]));
    }

}
