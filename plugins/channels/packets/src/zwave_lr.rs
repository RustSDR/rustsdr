//! Z-Wave Long Range (US channels A 912 MHz and B 920 MHz): 100 kbit/s O-QPSK DSSS at 800
//! kchip/s, 32 chips per 4-bit symbol, 8 chips per bit.
//!
//! The spreading code is built like IEEE 802.15.4's (symbols 1–7 rotate symbol 0 by 4 chips each,
//! 8–15 invert the odd chips; see `zigbee::chips_of`) from symbol 0 = 0x491EBB13 (c0 first). PPDU:
//! 80 × symbol 0, SFD byte 0x5E (symbols E, 5), then the MPDU, bytes LSB first (low nibble first).
//! Source: the Z-Wave LR PHY of the EFR32 radio configurator (chip code 0xC8DD7892 stored LSB
//! first, the same way as 802.15.4's 0x744AC39B; preamble 320 bits of 0; sync 0x7A sent MSB first).
//!
//! MPDU (Z-Wave Zniffer frame definition, BSD-3-Clause): HomeID (4), source node (12 bits) then
//! destination node (12 bits, 0xFFF = broadcast), length, frame control (bit 7 ack requested, bit 6
//! extended, bits 2–0 header type: 1 singlecast, 3 acknowledgement), sequence number, noise floor,
//! TX power (signed dBm), then [ack: the received RSSI] or [extended: a header extension (bits 2–0
//! its length)] and the payload; CRC-16/AUG-CCITT as for R3 (initial 0x1D0F), high byte first.
//!
//! Payloads go through the Z-Wave command-class decoder; LR frames are not decrypted.

use crate::zigbee::{self, Dsss};
use crate::zwave::crc16;
use crate::zwave_sec::Security;
use crate::hex;
use sdr_core::{Complex32, PluginEvent};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

/// 2 samples per chip.
pub const MIN_RATE: f64 = 1.6e6;
const CHIP_RATE: f64 = 800e3;
/// Symbol 0's chips c0…c31.
const SYMBOL0: u32 = 0x491E_BB13;
const SFD: [u8; 2] = [0xE, 0x5];
/// Bytes before the payload of a singlecast frame: HomeID, nodes, length, control, sequence,
/// noise floor, TX power.
const HEADER: usize = 12;

pub struct Rx {
    dsss: Dsss,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self { dsss: Dsss::new(rate, CHIP_RATE, SYMBOL0, SFD) }
    }
}

/// Symbols the frame takes: the 8 bytes up to the length byte, then the frame it names.
// shortcut: the length byte is read as the whole MPDU (as R3) or as what follows the first 8 bytes
// (as the radio configurator's maximum of 184 suggests); the CRC picks; settle it from a recording.
fn need(s: &[u8]) -> usize {
    if s.len() < 16 {
        return 16;
    }
    let len = (s[14] | s[15] << 4) as usize;
    if (6..=192).contains(&len) { 2 * (len + 8) } else { 0 }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut chips = Vec::new();
        self.dsss.fsk.process(iq, |c| {
            chips.push(c);
            false
        });
        for c in chips {
            let Some(s) = self.dsss.push(c, need) else { continue };
            let b = zigbee::bytes(&s);
            let payload = decode(&b).unwrap_or_else(|| crate::crc_failed("Z-Wave LR"));
            out.events.push(PluginEvent { source: 0, kind: "zwave_lr".into(), payload });
        }
    }

    fn settings(&self) -> Value {
        crate::no_settings()
    }

    fn set_settings(&mut self, v: Value) -> sdr_core::Result<()> {
        crate::check_settings(&v)
    }
}

/// One frame (MPDU with CRC, perhaps followed by more bytes) → its event; `None` if no length
/// reading gives a good CRC.
pub fn decode(b: &[u8]) -> Option<Value> {
    let len = *b.get(7)? as usize;
    let n = [len, len + 8]
        .into_iter()
        .find(|&n| n >= HEADER + 2 && n <= b.len() && crc16(&b[..n - 2]) == u16::from_be_bytes([b[n - 2], b[n - 1]]))?;
    let b = &b[..n - 2];
    let home = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let nodes = u32::from_be_bytes([0, b[4], b[5], b[6]]);
    let (src, dst) = (nodes >> 12, nodes & 0xFFF);
    let fc = b[8];
    let (seq, noise, tx) = (b[9], b[10] as i8, b[11] as i8);
    let mut at = HEADER;
    let frame = match fc & 7 {
        3 => "ack",
        1 if dst == 0xFFF => "broadcast",
        1 => "singlecast",
        _ => "other",
    };
    let mut p = json!({
        "protocol": "Z-Wave LR",
        "rate": "LR 100 kbit/s",
        "crc_ok": true,
        "home_id": format!("{home:08X}"),
        "src": src,
        "dst": [dst],
        "frame": frame,
        "ack_req": fc & 0x80 != 0,
        "seq": seq,
        "tx_power_dbm": tx,
        "encrypted": false,
        "id": format!("home {home:08X} · node {src}"),
    });
    // 127: not measured (the Z-Wave convention for RSSI values).
    if noise != 127 {
        p["noise_floor_dbm"] = json!(noise);
    }
    let to = if frame == "broadcast" { "› all".to_string() } else { format!("› node {dst}") };
    let mut summary = format!("{frame} {to} · TX {tx} dBm");
    if frame == "ack" {
        if let Some(&r) = b.get(at) {
            p["ack_rssi_dbm"] = json!(r as i8);
            summary = format!("{summary} · heard at {} dBm", r as i8);
        }
        at += 1;
    } else if fc & 0x40 != 0 {
        at += 1 + (*b.get(at)? & 7) as usize;
    }
    let payload = b.get(at..).unwrap_or(&[]);
    p["payload"] = json!(hex(payload));
    if frame != "ack" && !payload.is_empty() {
        // shortcut: no keys for LR (S2 there uses 16-bit node IDs); encrypted frames stay opaque.
        let mut sec = Security::default();
        let mut cx = crate::zwave_cc::Cx::new(home, 0, 0, frame == "broadcast", 0.0, &mut sec);
        let tail = crate::zwave_cc::decode(payload, &mut cx);
        let secret = cx.secret;
        for (k, v) in cx.out {
            p[k] = v;
        }
        if secret {
            p.as_object_mut().map(|o| o.remove("payload"));
        }
        summary = format!("{summary} · {tail}");
    }
    p["summary"] = json!(summary);
    Some(p)
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// A singlecast frame (or broadcast to 0xFFF) with its CRC; the length byte is the whole MPDU.
    pub fn singlecast(home: u32, src: u16, dst: u16, seq: u8, tx_dbm: i8, payload: &[u8]) -> Vec<u8> {
        let nodes = (src as u32 & 0xFFF) << 12 | dst as u32 & 0xFFF;
        let mut b = home.to_be_bytes().to_vec();
        b.extend(&nodes.to_be_bytes()[1..]);
        b.extend([(HEADER + payload.len() + 2) as u8, 0x81, seq, 0xA6, tx_dbm as u8]);
        b.extend(payload);
        b.extend(crc16(&b).to_be_bytes());
        b
    }

    /// The PPDU's chips.
    pub fn ppdu_chips(mpdu: &[u8]) -> Vec<bool> {
        let syms = std::iter::repeat_n(0, 80)
            .chain(SFD)
            .chain(mpdu.iter().flat_map(|b| [b & 15, b >> 4]));
        syms.flat_map(|s| zigbee::chips_of(SYMBOL0, s)).collect()
    }

    /// The baseband at `rate`, `offset` Hz off.
    pub fn iq(mpdu: &[u8], rate: f64, offset: f64) -> Vec<Complex32> {
        zigbee::synth::oqpsk_at(&ppdu_chips(mpdu), CHIP_RATE, rate, offset)
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn decodes_the_header() {
        let f = singlecast(0xC0FF_EE01, 1234, 1, 9, -6, &[0x25, 0x03, 0xFF]);
        let p = decode(&f).unwrap();
        assert_eq!((p["src"].as_u64(), p["seq"].as_u64(), p["tx_power_dbm"].as_i64()), (Some(1234), Some(9), Some(-6)));
        assert_eq!(p["noise_floor_dbm"], -90);
        assert_eq!(p["id"], "home C0FFEE01 · node 1234");
        assert_eq!(p["summary"], "singlecast › node 1 · TX -6 dBm · Switch Binary Report · on");
        // The other length reading: the byte counts what follows the first 8 bytes.
        let mut g = f[..f.len() - 2].to_vec();
        g[7] -= 8;
        g.extend(crc16(&g).to_be_bytes());
        assert_eq!(decode(&g).unwrap()["summary"], p["summary"]);
        let mut bad = f.clone();
        bad[12] ^= 1;
        assert!(decode(&bad).is_none());
        // An acknowledgement carries the RSSI it heard the frame at; an extended header is skipped.
        let mut a = f[..HEADER].to_vec();
        (a[7], a[8]) = (15, 0x03);
        a.push(0xB5);
        a.extend(crc16(&a).to_be_bytes());
        assert_eq!(decode(&a).unwrap()["summary"], "ack › node 1 · TX -6 dBm · heard at -75 dBm");
        let mut e = f[..HEADER].to_vec();
        (e[7], e[8]) = (19, 0xC1);
        e.extend([0x11, 0xAA, 0x25, 0x03, 0x00]);
        e[5] |= 0x0F;
        e[6] = 0xFF;
        e.extend(crc16(&e).to_be_bytes());
        assert_eq!(decode(&e).unwrap()["summary"], "broadcast › all · TX -6 dBm · Switch Binary Report · off");
    }

    #[test]
    fn templates_tell_symbols_apart() {
        let rx = Rx::new(MIN_RATE);
        let t = rx.dsss.tmpl;
        // The LR code is less spread out than 802.15.4's (12): 9 frequency chips at the closest.
        for a in 0..16 {
            for b in a + 1..16 {
                assert!((t[a] ^ t[b]).count_ones() >= 9, "{a} {b}");
            }
        }
    }

    #[test]
    fn round_trip_with_noise_and_offset() {
        let rate = MIN_RATE;
        let f = singlecast(0x0123_4567, 2051, 1, 7, 14, &[0x20, 0x01, 0x63]);
        for (k, off) in [0.0, 30e3, -25e3].into_iter().enumerate() {
            let x = crate::phy::synth::noisy(&iq(&f, rate, off), 3000, 0.35, k as u32 + 5);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks(5000) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{off}: {:?}", out.events);
            let p = &out.events[0].payload;
            assert_eq!(p["summary"], "singlecast › node 1 · TX 14 dBm · Basic Set · 99 %", "{off}");
            assert_eq!(p["id"], "home 01234567 · node 2051");
        }
    }
}
