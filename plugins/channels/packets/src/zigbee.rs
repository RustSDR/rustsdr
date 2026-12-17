//! IEEE 802.15.4 2.4 GHz PHY (O-QPSK, 2 Mchip/s, 32-chip sequences per 4-bit symbol, half-sine
//! pulses) with the MAC header and the Zigbee NWK/APS headers.
//!
//! O-QPSK with half-sine pulses is MSK: over each chip interval the phase turns ±90°, so an FM
//! discriminator gives one "frequency chip" per interval. Interval k depends on chips k−1 and k;
//! the receiver matches 31 of each symbol's 32 frequency chips (the first depends on the symbol
//! before). Preamble 8 × symbol 0, SFD 0xA7, PHR (frame length), PSDU; low nibble first.
//!
//! Extended (64-bit) addresses are never reported: each becomes "device #N".

use crate::phy::Fsk;
use crate::{Labels, crc_failed, hex, no_settings};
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
    let base = SYMBOL0.rotate_right(4 * (sym as u32 & 7));
    std::array::from_fn(|k| ((base >> (31 - k)) & 1 == 1) ^ (sym >= 8 && k % 2 == 1))
}

/// Symbols of bytes, low nibble first.
fn symbols(bytes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    bytes.iter().flat_map(|b| [b & 15, b >> 4])
}

/// Frequency chips (first interval = MSB) of `syms`'s last `n` symbols, from the modulator itself.
fn freq_chips(syms: &[u8], n: usize) -> u64 {
    let rate = 8.0 * CHIP_RATE;
    let c: Vec<bool> = syms.iter().flat_map(|&s| chips(s)).collect();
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
    fsk: Fsk,
    /// Frequency-chip templates; bit 31 (the interval that depends on the previous symbol) masked.
    tmpl: [u32; 16],
    sfd: u64,
    reg: u64,
    inv: Option<bool>,
    chips: u32,
    nchips: u32,
    syms: Vec<u8>,
    labels: Labels,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            fsk: Fsk::new(rate, 0.0, CHIP_RATE, CHIP_RATE / 4.0),
            tmpl: std::array::from_fn(|s| freq_chips(&[0, s as u8], 1) as u32 & 0x7FFF_FFFF),
            sfd: freq_chips(&[0, 0, 7, 0xA], 2),
            reg: 0,
            inv: None,
            chips: 0,
            nchips: 0,
            syms: Vec::new(),
            labels: Labels::default(),
        }
    }

    /// One frequency chip; returns a complete PSDU (bytes, FCS included) when one ends.
    fn push(&mut self, c: bool) -> Option<Vec<u8>> {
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
        let len = match self.syms[..] {
            [a, b, ..] => (a | b << 4) as usize & 0x7F,
            _ => return None,
        };
        let done = len < 5 || self.syms.len() == 2 + 2 * len;
        if !done {
            return None;
        }
        self.inv = None;
        self.reg = 0;
        let s = std::mem::take(&mut self.syms);
        (len >= 5).then(|| s[2..].chunks(2).map(|p| p[0] | p[1] << 4).collect())
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut chips = Vec::new();
        self.fsk.process(iq, |c| {
            chips.push(c);
            false
        });
        // shortcut: the slicer threshold is not frozen during a frame; MSK frequency chips are balanced enough.
        for c in chips {
            let Some(f) = self.push(c) else { continue };
            let n = f.len();
            let payload = if fcs(&f[..n - 2]) == u16::from_le_bytes([f[n - 2], f[n - 1]]) {
                match decode(&f[..n - 2], &mut self.labels) {
                    Some(mut p) => {
                        p["frame_hex"] = crate::hex(&f[..n - 2]).into(); // as received, for the bit view
                        p
                    }
                    None => continue, // acknowledgements and frames without a source address
                }
            } else {
                crc_failed("802.15.4")
            };
            out.events.push(PluginEvent {
                source: 0,
                kind: "zigbee".into(),
                payload,
            });
        }
    }

    fn settings(&self) -> Value {
        no_settings()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)
    }
}

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// A 2- or 8-byte address, the latter replaced by its label.
fn addr(b: &[u8], at: usize, mode: u16, labels: &mut Labels) -> Option<(String, usize)> {
    match mode {
        2 => Some((format!("0x{:04X}", u16le(b, at)?), 2)),
        3 => Some((labels.label(b.get(at..at + 8)?), 8)),
        _ => Some((String::new(), 0)),
    }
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

/// Decodes an MPDU without its FCS. `None` for frames that name no sender (acknowledgements,
/// beacon requests), which add nothing to a device list.
pub fn decode(b: &[u8], labels: &mut Labels) -> Option<Value> {
    let fc = u16le(b, 0)?;
    let ftype = fc & 7;
    let secured = fc & 0x08 != 0;
    let pan_compressed = fc & 0x40 != 0;
    let (dm, sm) = ((fc >> 10) & 3, (fc >> 14) & 3);
    let mut at = 3;
    // shortcut: 2006/2003 addressing only; frame version 2 (802.15.4-2015) PAN ID rules and header IEs are not read.
    let dst_pan = if dm != 0 {
        at += 2;
        u16le(b, at - 2)
    } else {
        None
    };
    let (dst, n) = addr(b, at, dm, labels)?;
    at += n;
    let src_pan = if sm != 0 && !pan_compressed {
        at += 2;
        u16le(b, at - 2)
    } else {
        dst_pan
    };
    let (src, n) = addr(b, at, sm, labels)?;
    at += n;
    if src.is_empty() || ftype == 2 {
        return None;
    }
    let pan = src_pan.map_or_else(|| "?".into(), |p| format!("{p:04X}"));
    let kind = ["beacon", "data", "ack", "command"]
        .get(ftype as usize)
        .copied()
        .unwrap_or("other");
    let mut p = json!({
        "protocol": "802.15.4",
        "crc_ok": true,
        "frame": kind,
        "seq": b[2],
        "pan": pan,
        "src": src,
        "dst": dst,
        "encrypted": secured,
        "id": format!("PAN {pan} · {src}"),
    });
    let mut summary = vec![if dst.is_empty() {
        kind.to_string()
    } else {
        format!("{kind} › {dst}")
    }];
    let payload = b.get(at..).unwrap_or(&[]);
    if secured {
        summary.push("encrypted".into());
    } else if ftype == 3 {
        let cmd = match payload.first() {
            Some(1) => "association request",
            Some(2) => "association response",
            Some(4) => "data request",
            Some(7) => "beacon request",
            _ => "other command",
        };
        summary.push(cmd.into());
    } else if ftype == 1 {
        summary.extend(nwk(payload, &mut p, labels));
    }
    p["summary"] = json!(summary.join(" · "));
    Some(p)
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
        let n = ((chips.len() + 1) as f64 * rate / CHIP_RATE) as usize;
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
                let u = i as f64 * CHIP_RATE / rate;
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
                assert!((rx.tmpl[a] ^ rx.tmpl[b]).count_ones() >= 12, "{a} {b}");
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
}
