//! Z-Wave (ITU-T G.9959). Three receivers run on the channel at once:
//! - R1: 9.6 kbit/s Manchester FSK, ±20 kHz, centred 20 kHz above the channel (868.42 MHz in the EU);
//! - R2: 40 kbit/s NRZ FSK, ±20 kHz, on the channel (868.40 MHz);
//! - R3: 100 kbit/s GFSK BT 0.6, ±29 kHz, on the channel (heard when it is placed on 869.85 MHz).
//!
//! Frame: preamble 0x55…, SOF 0xF0, HomeID (4), source node, frame control (2), length,
//! [R3: sequence number], destination node, payload, then an XOR checksum (R1/R2) or CRC-16 (R3).
//! Bytes are sent MSB first; NRZ 0 is the higher frequency, Manchester 0 is a low-to-high step.

use crate::phy::{Fsk, Grab, bits_of, manchester};
use crate::zwave_sec::Security;
use crate::{bytes_msb, crc_failed, hex};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

pub const MIN_RATE: f64 = 400e3;
/// Carrier error a cheap stick brings: about 40 ppm at 868 MHz.
const CRYSTAL_HZ: f64 = 35e3;
/// R1's carrier offset above the R2 / channel centre.
pub const R1_OFFSET: f64 = 20e3;
const SOF: u64 = 0xF0;

/// The three data rates: (bit rate, symbol rate, deviation, Gaussian BT, shortest/longest length byte).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    R1,
    R2,
    R3,
}

impl Rate {
    fn symbol_rate(self) -> f64 {
        match self {
            Rate::R1 => 19.2e3,
            Rate::R2 => 40e3,
            Rate::R3 => 100e3,
        }
    }
    fn dev(self) -> f64 {
        if self == Rate::R3 { 29e3 } else { 20e3 }
    }
    fn label(self) -> &'static str {
        match self {
            Rate::R1 => "R1 9.6 kbit/s",
            Rate::R2 => "R2 40 kbit/s",
            Rate::R3 => "R3 100 kbit/s",
        }
    }
    /// Valid values of the length byte: whole MPDU, header to checksum (Table 8-18 maxima).
    fn lengths(self) -> std::ops::RangeInclusive<usize> {
        if self == Rate::R3 { 12..=170 } else { 10..=64 }
    }
}

/// Sync in bit space: three preamble bytes and the SOF.
fn sync_bits() -> u64 {
    0x55_5555 << 8 | SOF
}

/// Symbols the frame needs: 8 header bytes, then the length byte's worth (Manchester doubles it).
fn need(rate: Rate, syms: &[bool]) -> usize {
    let per_byte = if rate == Rate::R1 { 16 } else { 8 };
    if syms.len() < 8 * per_byte {
        return 8 * per_byte;
    }
    let len = if rate == Rate::R1 {
        match manchester(&syms[7 * 16..8 * 16]) {
            Some(b) => crate::phy::word(&b) as usize,
            None => return 0,
        }
    } else {
        crate::phy::word(&syms[56..64]) as usize
    };
    if rate.lengths().contains(&len) {
        len * per_byte
    } else {
        0
    }
}

pub struct Rx {
    rx: [(Rate, Fsk, Grab); 3],
    /// The user's network keys and the nonces / SPANs heard, for decryption.
    sec: Security,
    /// Seconds of signal processed: the clock for nonce lifetimes.
    t: f64,
    rate: f64,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        let mk = |r: Rate| {
            let off = if r == Rate::R1 { R1_OFFSET } else { 0.0 };
            let grab = if r == Rate::R1 {
                let chips = crate::phy::synth::manchester(bits_of(sync_bits(), 16));
                Grab::new(crate::phy::word(&chips), 32)
            } else {
                Grab::new(sync_bits(), 32)
            };
            // The filter takes the deviation as its width: room for a stick 40 ppm off (35 kHz at
            // 868 MHz) too; the slicer follows the shifted levels.
            (r, Fsk::new(rate, off, r.symbol_rate(), r.dev() + CRYSTAL_HZ), grab)
        };
        Self {
            rx: [mk(Rate::R1), mk(Rate::R2), mk(Rate::R3)],
            sec: Security::default(),
            t: 0.0,
            rate,
        }
    }

    /// With settings: the user's keys (see `Security::set`).
    pub fn with_settings(rate: f64, v: &Value) -> Result<Self> {
        let mut rx = Self::new(rate);
        rx.sec.set(v)?;
        Ok(rx)
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.t += iq.len() as f64 / self.rate;
        for (rate, fsk, grab) in &mut self.rx {
            let rate = *rate;
            let mut frames = Vec::new();
            fsk.process(iq, |high| {
                // NRZ 1 is the lower frequency; Manchester chips stay as frequencies (high first = 1).
                let s = if rate == Rate::R1 { high } else { !high };
                frames.extend(grab.push(s, |f| need(rate, f)));
                grab.busy()
            });
            for f in frames {
                let bytes = if rate == Rate::R1 {
                    manchester(&f).map(|b| bytes_msb(&b))
                } else {
                    Some(bytes_msb(&f))
                };
                let payload = bytes
                    .and_then(|b| {
                        let mut p = decode_with(&b, rate, &mut self.sec, self.t)?;
                        p["frame_hex"] = crate::hex(&b).into(); // as received, for the bit view
                        Some(p)
                    })
                    .unwrap_or_else(|| crc_failed("Z-Wave"));
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "zwave".into(),
                    payload,
                });
            }
        }
    }

    /// Which keys are set, never their values.
    fn settings(&self) -> Value {
        self.sec.masked()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        self.sec.set(&v)
    }
}

/// G.9959 8.1.3.8: XOR of every byte, starting from 0xFF.
pub fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0xFF, |a, x| a ^ x)
}

/// G.9959 8.1.3.9: CRC-16, x^16 + x^12 + x^5 + 1, initial value 0x1D0F, MSB first, no final XOR.
pub fn crc16(b: &[u8]) -> u16 {
    sdr_dsp::crc::crc16(b, 0x1021, 0x1D0F)
}

/// Decodes one MPDU (header to checksum) without keys. `None` if the checksum fails.
pub fn decode(b: &[u8], rate: Rate) -> Option<Value> {
    decode_with(b, rate, &mut Security::default(), 0.0)
}

/// Decodes one MPDU, decrypting with `sec`'s keys; `now` in seconds for nonce lifetimes.
pub fn decode_with(b: &[u8], rate: Rate, sec: &mut Security, now: f64) -> Option<Value> {
    let r3 = rate == Rate::R3;
    let n = b.len();
    let ok = if r3 {
        n >= 12 && crc16(&b[..n - 2]) == u16::from_be_bytes([b[n - 2], b[n - 1]])
    } else {
        n >= 10 && checksum(&b[..n - 1]) == b[n - 1]
    };
    if !ok {
        return None;
    }
    let home = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let (src, fc0, fc1) = (b[4], b[5], b[6]);
    let header = fc0 & 0x0F;
    // R1/R2: routed flag in bit 7 and sequence number in the second byte; R3: its own byte.
    let (seq, mut at) = if r3 { (b[8], 9) } else { (fc1 & 0x0F, 8) };
    let end = n - if r3 { 2 } else { 1 };
    let routed = header == 8 || (!r3 && fc0 & 0x80 != 0);
    let mut dst = Vec::new();
    let frame = match header {
        2 => {
            // Multicast: control byte (address offset, mask length) and a bit mask of node IDs.
            let ctrl = b[at];
            let (base, len) = ((ctrl >> 5) as usize * 32, (ctrl & 0x1F) as usize);
            for (i, m) in b
                .get(at + 1..(at + 1 + len).min(end))
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
                dst.extend(
                    (0..8)
                        .filter(|k| m >> k & 1 == 1)
                        .map(|k| base + i * 8 + k + 1),
                );
            }
            at += 1 + len;
            "multicast"
        }
        3 => {
            dst.push(b[at] as usize);
            at += 1;
            "ack"
        }
        _ => {
            dst.push(b[at] as usize);
            at += 1;
            match (routed, b[at - 1]) {
                (true, _) => "routed",
                // Explorer frames (header type 5) are not publicly specified: payload shown raw.
                _ if header == 5 => "explorer",
                (_, 0xFF) => "broadcast",
                _ if header == 1 => "singlecast",
                _ => "other",
            }
        }
    };
    let payload = b.get(at..end).unwrap_or(&[]);
    let mut p = json!({
        "protocol": "Z-Wave",
        "rate": rate.label(),
        "crc_ok": true,
        "home_id": format!("{home:08X}"),
        "src": src,
        "dst": dst,
        "frame": frame,
        "ack_req": fc0 & 0x40 != 0,
        "seq": seq,
        "payload": hex(payload),
        "encrypted": false,
        "id": format!("home {home:08X} · node {src}"),
    });
    let to = match (frame, dst.as_slice()) {
        ("broadcast", _) => "› all".to_string(),
        ("multicast", d) => format!(
            "› nodes {}",
            d.iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (_, [d]) => format!("› node {d}"),
        _ => String::new(),
    };
    let mut summary = format!("{frame} {to}");
    let mut payload = payload;
    // Routed R1/R2 frames start with a routing header: status, repeater count (high nibble) and
    // hop index, then the repeaters' node IDs; the command follows (routed acks have none).
    // shortcut: layout read from recordings (not in G.9959); R3 routed frames (header type 8) are not unpacked.
    if routed && !r3 && payload.len() >= 2 {
        let n = (payload[1] >> 4) as usize;
        if let Some(via) = payload.get(2..2 + n) {
            p["via"] = json!(via);
            summary = format!(
                "{summary} via {}",
                via.iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            payload = &payload[2 + n..];
        }
    }
    if (!routed || p["via"].is_array()) && !matches!(frame, "ack" | "explorer") && !payload.is_empty() {
        let group = matches!(frame, "multicast" | "broadcast");
        let to = dst.first().copied().unwrap_or(0) as u8;
        let mut cx = crate::zwave_cc::Cx::new(home, src, to, group, now, sec);
        let tail = crate::zwave_cc::decode(payload, &mut cx);
        let secret = cx.secret;
        for (k, v) in cx.out {
            p[k] = v;
        }
        // A User Code or a network key: not even the raw bytes are kept.
        if secret {
            p.as_object_mut().map(|o| o.remove("payload"));
        }
        summary = format!("{summary} · {tail}");
    }
    p["summary"] = json!(summary.trim_end().replace("  ", " "));
    Some(p)
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::phy::synth as phy;

    /// A singlecast MPDU (header type 1) with its checksum (R1/R2) or CRC (R3).
    pub fn singlecast(home: u32, src: u8, dst: u8, seq: u8, payload: &[u8], rate: Rate) -> Vec<u8> {
        let r3 = rate == Rate::R3;
        let len = 9 + payload.len() + if r3 { 3 } else { 1 };
        let mut b = home.to_be_bytes().to_vec();
        b.extend([src, 0x41, if r3 { 0 } else { seq & 0x0F }, len as u8]);
        if r3 {
            b.push(seq);
        }
        b.push(dst);
        b.extend(payload);
        if r3 {
            let c = crc16(&b);
            b.extend(c.to_be_bytes());
        } else {
            b.push(checksum(&b));
        }
        b
    }

    /// Frequency track (Hz from the channel centre) of the whole transmission at `rate`.
    pub fn freq(mpdu: &[u8], rate: Rate, sample_rate: f64) -> Vec<f32> {
        let pre = if rate == Rate::R3 { 24 } else { 10 };
        let bits: Vec<bool> = std::iter::repeat_n(0x55u8, pre)
            .chain([SOF as u8])
            .chain(mpdu.iter().copied())
            .flat_map(|b| bits_of(b as u64, 8))
            .collect();
        let syms = if rate == Rate::R1 {
            let mut c = phy::manchester(bits);
            c.extend([true; 16]); // EOF: eight symbols without a transition
            c
        } else {
            bits.iter().map(|b| !b).collect()
        };
        let bt = (rate == Rate::R3).then_some(0.6);
        let off = if rate == Rate::R1 {
            R1_OFFSET as f32
        } else {
            0.0
        };
        phy::fsk(&syms, rate.symbol_rate(), sample_rate, rate.dev(), bt)
            .into_iter()
            .map(|f| f + off)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::phy::synth::{iq, noisy};
    use sdr_plugin_api::RxChannel;

    #[test]
    fn check_values() {
        // CRC-16 with initial value 0x1D0F (CRC-16/AUG-CCITT) check value for "123456789".
        assert_eq!(crc16(b"123456789"), 0xE5CC);
        assert_eq!(checksum(&[]), 0xFF);
        assert_eq!(checksum(&[0xFF, 0x0F]), 0x0F);
    }

    #[test]
    fn decodes_header_and_command() {
        let f = singlecast(0xC0FF_EE01, 5, 1, 3, &[0x25, 0x03, 0xFF], Rate::R2);
        let p = decode(&f, Rate::R2).unwrap();
        assert_eq!(
            (p["home_id"].as_str(), p["src"].as_u64(), p["seq"].as_u64()),
            (Some("C0FFEE01"), Some(5), Some(3))
        );
        assert_eq!(
            p["summary"],
            "singlecast › node 1 · Switch Binary Report · on"
        );
        assert_eq!(p["ack_req"], true);
        let mut bad = f.clone();
        bad[9] ^= 1;
        assert!(decode(&bad, Rate::R2).is_none());

        let f = singlecast(0xDEAD_BEEF, 9, 0xFF, 200, &[0x80, 0x03, 57], Rate::R3);
        let p = decode(&f, Rate::R3).unwrap();
        assert_eq!(
            (p["seq"].as_u64(), p["frame"].as_str()),
            (Some(200), Some("broadcast"))
        );
        assert_eq!(p["value"], "57 %");

        let f = singlecast(1, 2, 3, 1, &[0x9F, 0x03, 1, 2, 3], Rate::R1);
        assert_eq!(decode(&f, Rate::R1).unwrap()["encrypted"], true);
    }

    /// Frames seen in a real R1 recording (home C42EE6CA): a routed singlecast with no command
    /// (a routed acknowledgement), and a battery report routed via two repeaters (R2).
    #[test]
    fn routed_frames_from_a_recording() {
        let f = [
            0xC4, 0x2E, 0xE6, 0xCA, 0x01, 0x81, 0x04, 0x0D, 0x18, 0x03, 0x10, 0x22, 0x99,
        ];
        assert_eq!(checksum(&f[..12]), 0x99);
        let p = decode(&f, Rate::R1).unwrap();
        assert_eq!(
            (p["id"].as_str(), p["summary"].as_str()),
            (
                Some("home C42EE6CA · node 1"),
                Some("routed › node 24 via 34")
            )
        );
        let mut f = vec![
            0xC4, 0x2E, 0xE6, 0xCA, 0x07, 0x81, 0x01, 0x10, 0x01, 0x10, 0x20, 0x0B, 0x0D, 0x80,
            0x03, 0x56,
        ];
        f[7] = f.len() as u8 + 1;
        f.push(checksum(&f));
        let p = decode(&f, Rate::R2).unwrap();
        assert_eq!(
            p["summary"],
            "routed › node 1 via 11, 13 · Battery Report · 86 %"
        );
    }

    /// The recording's R1 frame through the radio path (noise, R1 20 kHz above the channel).
    #[test]
    fn recorded_r1_frame_round_trip() {
        let rate = 512e3;
        let f = [
            0xC4, 0x2E, 0xE6, 0xCA, 0x01, 0x81, 0x04, 0x0D, 0x18, 0x03, 0x10, 0x22, 0x99,
        ];
        let mut x = noisy(&iq(&freq(&f, Rate::R1, rate), rate, 0.0), 5000, 0.3, 4);
        let mut ch = Rx::new(rate);
        let mut out = ChannelOutput::default();
        for c in x.chunks_mut(4096) {
            ch.process(c, &mut out);
        }
        assert_eq!(out.events.len(), 1, "{:?}", out.events);
        assert_eq!(out.events[0].payload["summary"], "routed › node 24 via 34");
    }

    #[test]
    fn multicast_mask() {
        let mut b = vec![0, 0, 0, 1, 7, 0x02, 0x01, 0, 0x01, 0xC5, 0x20, 0x01, 0x00];
        b[7] = b.len() as u8 + 1;
        b.push(checksum(&b));
        let p = decode(&b, Rate::R2).unwrap();
        assert_eq!(p["dst"], json!([1, 3, 7, 8]));
        assert_eq!(
            p["summary"],
            "multicast › nodes 1, 3, 7, 8 · Basic Set · off"
        );
    }

    /// A stick without a TCXO, 40 ppm off at 868 MHz: every rate still decodes 35 kHz off either way
    /// (a real one decoded 1 of 11 R1 frames before its ppm was corrected, 98 of 105 after).
    #[test]
    fn a_stick_40_ppm_off() {
        let rate = 409.6e3;
        for r in [Rate::R1, Rate::R2, Rate::R3] {
            for off in [-35e3, 35e3] {
                let f = singlecast(0x0123_4567, 3, 1, 7, &[0x20, 0x01, 0x63], r);
                let mut x = noisy(&iq(&freq(&f, r, rate), rate, off), 3000, 0.35, 9);
                let mut ch = Rx::new(rate);
                let mut out = ChannelOutput::default();
                for c in x.chunks_mut(2500) {
                    ch.process(c, &mut out);
                }
                let ok = out.events.iter().filter(|e| e.payload["crc_ok"] == true).count();
                assert_eq!(ok, 1, "{r:?} {off}: {:?}", out.events);
            }
        }
    }

    /// All three rates through one channel, with noise and a carrier offset; R1 above R2 as on air.
    #[test]
    fn round_trip_all_rates() {
        let rate = 409.6e3;
        for (r, off) in [(Rate::R1, 6e3), (Rate::R2, -9e3), (Rate::R3, 11e3)] {
            let f = singlecast(0x0123_4567, 3, 1, 7, &[0x20, 0x01, 0x63], r);
            let mut x = noisy(&iq(&freq(&f, r, rate), rate, off), 3000, 0.35, 9);
            let mut ch = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(2500) {
                ch.process(c, &mut out);
            }
            let ok: Vec<&Value> = out
                .events
                .iter()
                .map(|e| &e.payload)
                .filter(|p| p["crc_ok"] == true)
                .collect();
            assert_eq!(ok.len(), 1, "{r:?}: {:?}", out.events);
            assert_eq!(ok[0]["rate"], r.label());
            assert_eq!(ok[0]["summary"], "singlecast › node 1 · Basic Set · 99 %");
            assert_eq!(ok[0]["id"], "home 01234567 · node 3");
        }
    }
}
