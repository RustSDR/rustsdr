//! IEEE 802.15.4g SUN-FSK PHY (IEEE 802.15.4-2015 § 20), the radio of Wi-SUN smart meters and
//! street lights on 863–870 MHz, feeding the 802.15.4 MAC decoder of `zigbee`.
//!
//! 2-FSK at 50, 100 and 150 kbit/s, all three at once on the channel centre. Preamble 01010101…
//! (at least 4 bytes), a 16-bit SFD (0x904E, or 0x7A0E for phySunFskSfd 1; the coded SFDs 0x6F4E
//! and 0x632D are not taken, as FEC frames are not decoded), then the 16-bit PHR as sent: mode
//! switch, two reserved bits, FCS type (1 = 2-byte CRC-16, 0 = 4-byte CRC-32), data whitening, an
//! 11-bit length (PSDU with its FCS). The hunt takes the last two preamble bytes with the SFD and
//! drops PHRs with a reserved bit set: on a recording of the 868 MHz band, a 24-bit match found
//! about one frame a minute in plain noise, every one failing its check. PSDU bytes are sent LSB
//! first; with whitening on, each is XORed with the PN9 sequence (x^9 + x^5 + 1 from all ones).
//! The FCS is the 802.15.4 CRC-16 or the IEEE 802.3 CRC-32, low byte first.
//!
//! Wi-SUN FAN frames carry a Wi-SUN header IE (element 0x2A) whose UTT-IE (sub-ID 1) names the
//! frame type (PAN advertisement, data, EAPOL…); those are shown as "Wi-SUN". Wi-SUN data is
//! secured with group keys the network hands out over EAPOL, which no user can enter, so it
//! stays "encrypted". Extended addresses become "device #N" as in `zigbee`.
//!
//! shortcut: no FEC (coded SFDs) and no mode switch PHRs; add them with a recording that uses them.

use crate::phy::{Fsk, Grab, pn9, word};
use crate::{Labels, bytes_lsb, crc_failed, zigbee};
use sdr_core::{Complex32, PluginEvent};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

/// 4 samples per symbol at 150 kbit/s.
pub const MIN_RATE: f64 = 600e3;
/// (bit rate, deviation): 50 kbit/s with modulation index 0.5 or 1, 100 kbit/s with 0.5 or 1
/// (a deviation between them), 150 kbit/s with 0.5.
pub const MODES: [(f64, f64); 3] = [(50e3, 25e3), (100e3, 37.5e3), (150e3, 37.5e3)];
/// The last two preamble bytes and the SFD for phySunFskSfd 0 and 1 (uncoded).
const SYNC: [u64; 2] = [0x5555_904E, 0x5555_7A0E];
/// aMaxPhyPacketSize for SUN PHYs.
const MAX_LEN: usize = 2047;

/// The IEEE 802.3 CRC-32 (the 802.15.4 4-byte FCS).
pub fn crc32(b: &[u8]) -> u32 {
    !sdr_dsp::crc::crc32_lsb(b, 0xEDB8_8320, !0)
}

pub struct Rx {
    rx: Vec<(Fsk, Grab, Grab)>,
    labels: Labels,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            rx: MODES
                .iter()
                .map(|&(baud, dev)| (Fsk::new(rate, 0.0, baud, dev), Grab::new(SYNC[0], 32), Grab::new(SYNC[1], 32)))
                .collect(),
            labels: Labels::default(),
        }
    }
}

/// Symbols after the SFD: the PHR, then the length it gives; 0 for mode switch PHRs and PHRs
/// with a reserved bit set.
fn need(s: &[bool]) -> usize {
    if s.len() < 16 {
        return 16;
    }
    let phr = word(&s[..16]) as usize;
    let len = phr & 0x7FF;
    if phr & 0xE000 != 0 || !(5..=MAX_LEN).contains(&len) { 0 } else { 16 + 8 * len }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut frames = Vec::new();
        for (k, (fsk, g0, g1)) in self.rx.iter_mut().enumerate() {
            fsk.process(iq, |s| {
                frames.extend(g0.push(s, need).into_iter().chain(g1.push(s, need)).map(|f| (k, f)));
                g0.busy() || g1.busy()
            });
        }
        for (k, f) in frames {
            if let Some(payload) = frame(&f, MODES[k].0, &mut self.labels) {
                out.events.push(PluginEvent { source: 0, kind: "wisun".into(), payload });
            }
        }
    }

    fn settings(&self) -> Value {
        crate::no_settings()
    }

    fn set_settings(&mut self, v: Value) -> sdr_core::Result<()> {
        crate::check_settings(&v)
    }
}

/// One frame from its PHR on; `None` for frames that name no sender (acknowledgements).
pub fn frame(s: &[bool], baud: f64, labels: &mut Labels) -> Option<Value> {
    let phr = word(&s[..16]);
    let mut b = bytes_lsb(&s[16..]);
    if phr & 0x0800 != 0 {
        let k = pn9(b.len());
        b.iter_mut().zip(k).for_each(|(x, k)| *x ^= k);
    }
    let n = if phr & 0x1000 != 0 { 2 } else { 4 };
    let (m, f) = b.split_at(b.len() - n);
    let ok = if n == 2 { zigbee::fcs(m).to_le_bytes()[..] == *f } else { crc32(m).to_le_bytes()[..] == *f };
    if !ok {
        return Some(crc_failed("802.15.4g"));
    }
    let mut p = zigbee::decode(m, labels)?;
    p["rate"] = json!(format!("{} kbit/s", baud / 1e3));
    p["frame_hex"] = crate::hex(&zigbee::masked(m)).into();
    match utt(m) {
        Some(t) => {
            let name = FRAME_TYPES.get(t as usize).copied().unwrap_or("frame");
            p["protocol"] = json!("Wi-SUN");
            p["frame"] = json!(name);
            let s = p["summary"].as_str().unwrap_or("");
            p["summary"] = json!(format!("{name}{}", s.strip_prefix("data").unwrap_or(s)));
        }
        None if p["protocol"] == "802.15.4" => p["protocol"] = json!("802.15.4g"),
        None => {}
    }
    Some(p)
}

/// Wi-SUN UTT-IE frame types.
const FRAME_TYPES: [&str; 7] = [
    "PAN advertisement",
    "PAN advertisement solicit",
    "PAN configuration",
    "PAN configuration solicit",
    "data",
    "acknowledgement",
    "EAPOL",
];

/// The frame type in a Wi-SUN UTT-IE (header IE 0x2A, sub-ID 1), if the frame has one.
fn utt(m: &[u8]) -> Option<u8> {
    let h = zigbee::mhr(m)?;
    if !h.ie {
        return None;
    }
    let mut at = h.at + if h.secured { zigbee::aux(m.get(h.at..)?)?.len } else { 0 };
    while let Some(d) = m.get(at..at + 2).map(|d| u16::from_le_bytes([d[0], d[1]])) {
        let (len, id) = ((d & 0x7F) as usize, (d >> 7) & 0xFF);
        if id == 0x2A && m.get(at + 2) == Some(&1) {
            return m.get(at + 3).map(|t| t & 0x0F);
        }
        if id == 0x7E || id == 0x7F {
            return None;
        }
        at += 2 + len;
    }
    None
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::phy::bits_of;

    /// Symbols of a PPDU: preamble (8 × 01010101), SFD (`sfd1`: 0x7A0E), PHR, PSDU (`mpdu` and its
    /// FCS, `crc16` or CRC-32), whitened when `whiten`.
    pub fn ppdu(mpdu: &[u8], sfd1: bool, crc16: bool, whiten: bool) -> Vec<bool> {
        let mut b = mpdu.to_vec();
        if crc16 {
            b.extend(zigbee::fcs(mpdu).to_le_bytes());
        } else {
            b.extend(crc32(mpdu).to_le_bytes());
        }
        if whiten {
            let k = pn9(b.len());
            b.iter_mut().zip(k).for_each(|(x, k)| *x ^= k);
        }
        let phr = (crc16 as u64) << 12 | (whiten as u64) << 11 | b.len() as u64;
        std::iter::repeat_n(0x55, 8)
            .flat_map(|x| bits_of(x, 8))
            .chain(bits_of(SYNC[sfd1 as usize] & 0xFFFF, 16))
            .chain(bits_of(phr, 16))
            .chain(b.iter().flat_map(|&x| (0..8).map(move |i| x >> i & 1 == 1)))
            .chain(bits_of(0x55, 8))
            .collect()
    }

    /// A Wi-SUN frame (version 2, no sequence number) from an extended `src` with a UTT-IE of
    /// `kind`: to `dst` (extended) or, without one, with the source PAN; `secured`: key id mode
    /// 1 and `body` as the sealed payload and 8-byte MIC.
    pub fn wisun(kind: u8, pan: u16, src: [u8; 8], dst: Option<[u8; 8]>, secured: bool, body: &[u8]) -> Vec<u8> {
        let fc: u16 = 0x0001
            | if secured { 0x0008 } else { 0 }
            | 0x0100
            | 0x0200
            | if dst.is_some() { 3 << 10 | 0x0040 } else { 0 }
            | 2 << 12
            | 3 << 14;
        let mut b = fc.to_le_bytes().to_vec();
        if let Some(d) = dst {
            b.extend(d);
        } else {
            b.extend(pan.to_le_bytes());
        }
        b.extend(src);
        if secured {
            b.extend([0x0E, 0x01, 0x00, 0x00, 0x00, 0x01]);
        }
        b.extend((5u16 | 0x2A << 7).to_le_bytes());
        b.extend([0x01, kind, 0x12, 0x34, 0x56]);
        b.extend((0x7Fu16 << 7).to_le_bytes());
        b.extend(body);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::phy::bits_of;
    use crate::phy::synth::{fsk, iq, noisy};

    const SRC: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    const DST: [u8; 8] = [0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xF0, 0x01];

    fn run(syms: &[bool], baud: f64, dev: f64, off: f64) -> Vec<Value> {
        let rate = MIN_RATE;
        let x = noisy(&iq(&fsk(syms, baud, rate, dev, Some(1.0)), rate, off), 3000, 0.3, 5);
        let mut rx = Rx::new(rate);
        let mut out = ChannelOutput::default();
        for c in x.chunks(4096) {
            rx.process(c, &mut out);
        }
        assert!(out.events.iter().all(|e| e.kind == "wisun"));
        out.events.into_iter().map(|e| e.payload).collect()
    }

    /// The published check values: CRC-32 of "123456789" is CBF43926; the PN9 sequence starts
    /// 1111 1111 1000 0111 (sent LSB first: FF E1).
    #[test]
    fn check_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(pn9(2), [0xFF, 0xE1]);
    }

    #[test]
    fn every_rate_sfd_fcs_and_whitening() {
        let pa = wisun(0, 0xBEEF, SRC, None, false, &[]);
        let data = wisun(4, 0xBEEF, SRC, Some(DST), true, &[0x5A; 24]);
        for (k, &(baud, dev)) in MODES.iter().enumerate() {
            let (sfd1, crc16, whiten) = (k == 1, k != 2, k != 0);
            let mut syms = ppdu(&pa, sfd1, crc16, whiten);
            syms.extend(ppdu(&data, !sfd1, !crc16, !whiten));
            let ev = run(&syms, baud, dev * if k == 0 { 0.5 } else { 1.0 }, 12e3 - 8e3 * k as f64);
            let s: Vec<&str> = ev.iter().filter_map(|e| e["summary"].as_str()).collect();
            assert_eq!(s, ["PAN advertisement", "data › device #2 · encrypted"], "{baud}: {ev:?}");
            assert_eq!(ev[0]["id"], "PAN BEEF · device #1");
            assert!(ev.iter().all(|e| e["protocol"] == "Wi-SUN" && e["rate"] == format!("{} kbit/s", baud / 1e3)));
            // The extended addresses appear in no event, not even in the bit view.
            assert!(!ev.iter().any(|e| e.to_string().contains("8877") || e.to_string().contains("1122334455")));
        }
    }

    #[test]
    fn bad_fcs_and_mode_switch() {
        let pa = wisun(0, 0xBEEF, SRC, None, false, &[]);
        let mut syms = ppdu(&pa, false, true, true);
        let n = syms.len();
        syms[n - 30] ^= true;
        let ev = run(&syms, 50e3, 25e3, 0.0);
        assert_eq!((ev.len(), &ev[0]["crc_ok"]), (1, &json!(false)));
        // A mode switch PHR is not taken; a Zigbee frame over SUN-FSK keeps its name; an ack names no one.
        let mut ms = ppdu(&pa, false, true, false);
        ms[64 + 16] = true;
        assert!(run(&ms, 50e3, 25e3, 0.0).is_empty());
        let plain = crate::zigbee::synth::zigbee_data(0x1A62, 0x0001, 0x0000, true, 0);
        let ev = run(&ppdu(&plain, false, true, false), 100e3, 50e3, 0.0);
        assert_eq!((ev[0]["protocol"].as_str(), ev[0]["id"].as_str()), (Some("Zigbee"), Some("PAN 1A62 · 0x0001")));
        let ack = [0x02, 0x00, 0x05];
        assert!(run(&ppdu(&ack, false, true, false), 100e3, 50e3, 0.0).is_empty());
    }

    /// What noise once passed for a frame: one 0x55 before the SFD, or a PHR with a reserved bit
    /// set, followed by bits that fail the check. Neither is taken now.
    #[test]
    fn noise_shaped_like_a_header_is_not_a_frame() {
        let body: Vec<bool> = (0..8 * 40).map(|i| (i * 7 + i / 3) % 5 < 2).collect();
        let frame = |lead: u64, phr: u64| -> Vec<bool> {
            bits_of(lead, 16)
                .chain(bits_of(0x55, 8))
                .chain(bits_of(0x904E, 16))
                .chain(bits_of(phr, 16))
                .chain(body.iter().copied())
                .collect()
        };
        // One preamble byte after other bits, a sane PHR (CRC-16, 38 bytes).
        assert!(run(&frame(0x33CC, 0x1026), 150e3, 37.5e3, 0.0).is_empty());
        // A full preamble, but both reserved bits set in the PHR.
        assert!(run(&frame(0x5555, 0x7026), 150e3, 37.5e3, 0.0).is_empty());
    }
}
