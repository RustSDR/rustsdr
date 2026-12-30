//! IEEE 802.15.4g SUN-FSK PHY (IEEE 802.15.4-2015 § 20), the radio of Wi-SUN smart meters and
//! street lights on 863–870 MHz, feeding the 802.15.4 MAC decoder of `zigbee`.
//!
//! 2-FSK at 50, 100 and 150 kbit/s, all three at once on the channel centre. Preamble 01010101…
//! (at least 4 bytes), a 16-bit SFD (0x904E, or 0x7A0E for phySunFskSfd 1; 0x6F4E and 0x632D when
//! the frame is coded), then the 16-bit PHR as sent: mode switch, two reserved bits, FCS type (1 =
//! 2-byte CRC-16, 0 = 4-byte CRC-32), data whitening, an 11-bit length (PSDU with its FCS). The
//! hunt takes the last two preamble bytes with the SFD and drops PHRs with a reserved bit set: on
//! a recording of the 868 MHz band, a 24-bit match found about one frame a minute in plain noise,
//! every one failing its check. PSDU bytes are sent LSB first; with whitening on, each is XORed
//! with the PN9 sequence (x^9 + x^5 + 1 from all ones). The FCS is the 802.15.4 CRC-16 or the IEEE 802.3 CRC-32, low byte first.
//!
//! Wi-SUN FAN frames carry a Wi-SUN header IE (element 0x2A) whose UTT-IE (sub-ID 1) names the
//! frame type (PAN advertisement, data, EAPOL…); those are shown as "Wi-SUN". Wi-SUN data is
//! secured with group keys the network hands out over EAPOL, which no user can enter, so it
//! stays "encrypted". Extended addresses become "device #N" as in `zigbee`.
//!
//! Coded frames (802.15.4-2020 § 19.2, checked against the encoding examples of the 802.15.4g annex):
//! PHR, PSDU, 3 tail bits that bring the encoder back to state 0 and pad bits up to a whole
//! interleaver block go through a rate-1/2 K=4 code, either NRNSC (b0 = !(u ⊕ M1 ⊕ M2), b1 = !(u ⊕
//! M0 ⊕ M1 ⊕ M2)) or RSC (w = u ⊕ M0 ⊕ M1 ⊕ M2 into the register, sent as parity w ⊕ M1 ⊕ M2 then u).
//! Blocks of 16 code-bit pairs are interleaved (pair k goes to 15 − 4·(k mod 4) − ⌊k/4⌋; always
//! for NRNSC, optional for RSC), then the code bits after the PHR's 32 are whitened. Which scheme a
//! network uses is not signalled, so the PHR is decoded under each and the closest kept.
//!
//! A mode switch PHR (first bit set) is followed by a frame in another mode: the Wi-SUN form has two
//! zero bits and the 8-bit PhyModeId of that mode, the 802.15.4 form a parameter entry, the new
//! mode's FEC bit and page / modulation / mode; then a BCH(15,11) checksum (x^4 + x + 1 over the
//! first 11 bits, first sent = highest power) and an even parity bit over all 16. Those with a
//! failing check are dropped like noise.

use crate::phy::{Fsk, Grab, pn9, word};
use crate::{Labels, bytes_lsb, crc_failed, zigbee};
use sdr_dsp::viterbi::Trellis;
use sdr_core::{Complex32, PluginEvent};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

/// 4 samples per symbol at 150 kbit/s.
pub const MIN_RATE: f64 = 600e3;
/// (bit rate, deviation): 50 kbit/s with modulation index 0.5 or 1, 100 kbit/s with 0.5 or 1
/// (a deviation between them), 150 kbit/s with 0.5.
pub const MODES: [(f64, f64); 3] = [(50e3, 25e3), (100e3, 37.5e3), (150e3, 37.5e3)];
/// The last two preamble bytes and the SFD for phySunFskSfd 0 and 1, uncoded then coded.
const SYNC: [u64; 4] = [0x5555_904E, 0x5555_7A0E, 0x5555_6F4E, 0x5555_632D];
/// FEC schemes as (name, RSC, interleaved).
const FEC: [(&str, bool, bool); 3] = [("NRNSC", false, true), ("RSC, interleaved", true, true), ("RSC", true, false)];
/// aMaxPhyPacketSize for SUN PHYs.
const MAX_LEN: usize = 2047;

/// The IEEE 802.3 CRC-32 (the 802.15.4 4-byte FCS).
pub fn crc32(b: &[u8]) -> u32 {
    !sdr_dsp::crc::crc32_lsb(b, 0xEDB8_8320, !0)
}

pub struct Rx {
    /// Per rate: the demodulator, a hunter per SFD and, for the coded ones, the frame length their PHR gave.
    rx: Vec<(Fsk, [Grab; 4], [usize; 2])>,
    labels: Labels,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            rx: MODES
                .iter()
                .map(|&(baud, dev)| (Fsk::new(rate, 0.0, baud, dev), SYNC.map(|w| Grab::new(w, 32)), [0; 2]))
                .collect(),
            labels: Labels::default(),
        }
    }
}

/// Symbols after the SFD: the PHR, then the length it gives; 0 for PHRs with a reserved bit set or
/// a mode switch PHR whose check fails.
fn need(s: &[bool]) -> usize {
    if s.len() < 16 {
        return 16;
    }
    let phr = word(&s[..16]);
    phr_need(phr).map_or(0, |n| 16 + n)
}

/// Symbols the PHR says follow it, uncoded: `None` for no frame.
fn phr_need(phr: u64) -> Option<usize> {
    let len = (phr & 0x7FF) as usize;
    if phr & 0x8000 != 0 {
        switch_ok(phr).then_some(0)
    } else {
        (phr & 0x6000 == 0 && (5..=MAX_LEN).contains(&len)).then_some(8 * len)
    }
}

/// Code bits after the SFD of a coded frame, worked out once its PHR's 32 are in (`known`).
fn need_fec(s: &[bool], known: &mut usize) -> usize {
    if s.len() == 32 {
        *known = fec_phrs(s)
            .iter()
            .filter_map(|&(_, phr)| phr_need(phr).map(|n| if n == 0 { 32 } else { 2 * info_bits(n / 8) }))
            .max()
            .unwrap_or(0);
    }
    if s.len() < 32 { 32 } else { *known }
}

/// Bits into the encoder for a PSDU of `len` bytes: PHR, PSDU, tail and pad to whole interleaver blocks.
fn info_bits(len: usize) -> usize {
    (16 + 8 * len + 3).next_multiple_of(16)
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut frames = Vec::new();
        for (k, (fsk, g, known)) in self.rx.iter_mut().enumerate() {
            fsk.process(iq, |s| {
                for (j, g) in g.iter_mut().enumerate() {
                    let f = match j {
                        0 | 1 => g.push(s, need),
                        _ => g.push(s, |s| need_fec(s, &mut known[j - 2])),
                    };
                    frames.extend(f.map(|f| (k, j > 1, f)));
                }
                g.iter().any(Grab::busy)
            });
        }
        for (k, coded, f) in frames {
            let baud = MODES[k].0;
            let p = if coded { frame_fec(&f, baud, &mut self.labels) } else { frame(&f, baud, &mut self.labels) };
            if let Some(payload) = p {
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
    if phr & 0x8000 != 0 {
        return Some(mode_switch(phr, baud));
    }
    let mut b = bytes_lsb(&s[16..]);
    if phr & 0x0800 != 0 {
        let k = pn9(b.len());
        b.iter_mut().zip(k).for_each(|(x, k)| *x ^= k);
    }
    psdu(phr, &b, baud, labels)
}

/// One coded frame from its PHR's code bits on, decoded under each FEC scheme its PHR fits.
pub fn frame_fec(s: &[bool], baud: f64, labels: &mut Labels) -> Option<Value> {
    let mut failed = None;
    for (f, phr) in fec_phrs(s) {
        if phr & 0x8000 != 0 {
            return Some(mode_switch(phr, baud));
        }
        let len = (phr & 0x7FF) as usize;
        let Some(c) = s.get(..2 * info_bits(len)) else { continue };
        let mut c = c.to_vec();
        if phr & 0x0800 != 0 {
            whiten(&mut c[32..]);
        }
        let u = fec_decode(&c, f, 16 + 8 * len + 3, Some(0));
        let mut p = psdu(phr, &bytes_lsb(&u[16..16 + 8 * len]), baud, labels)?;
        if p["crc_ok"] != false {
            p["fec"] = json!(FEC[f].0);
            return Some(p);
        }
        failed = Some(p);
    }
    failed
}

/// The PSDU after its PHR: the FCS checked, then the MAC frame.
fn psdu(phr: u64, b: &[u8], baud: f64, labels: &mut Labels) -> Option<Value> {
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

/// The BCH(15,11) checksum (x^4 + x + 1) and even parity of a mode switch PHR hold.
fn switch_ok(phr: u64) -> bool {
    synth::switch_phr(phr & 0xFFE0) == phr
}

/// A mode switch PHR: the mode the next frame comes in.
fn mode_switch(phr: u64, baud: f64) -> Value {
    let mode = if phr & 0x6000 == 0 {
        phy_mode((phr >> 5) as u8)
    } else {
        let scheme = ["FSK", "OFDM", "O-QPSK", "additional modes"][(phr >> 9 & 3) as usize];
        let fec = if phr & 0x1000 != 0 { ", FEC" } else { "" };
        format!("page {}, {scheme} mode {}{fec} (entry {})", 7 + (phr >> 11 & 1), phr >> 5 & 0xF, phr >> 13 & 3)
    };
    json!({
        "protocol": "802.15.4g",
        "id": "",
        "crc_ok": true,
        "summary": format!("mode switch › {mode}"),
        "new_mode": mode,
        "rate": format!("{} kbit/s", baud / 1e3),
    })
}

/// A Wi-SUN PhyModeId: PHY type (FSK, FSK with FEC, OFDM options 1–4) and operating mode.
fn phy_mode(id: u8) -> String {
    const FSK: [&str; 8] = [
        "#1a, 50 ksym/s, h 0.5",
        "#1b, 50 ksym/s, h 1",
        "#2a, 100 ksym/s, h 0.5",
        "#2b, 100 ksym/s, h 1",
        "#3, 150 ksym/s, h 0.5",
        "#4a, 200 ksym/s, h 0.5",
        "#4b, 200 ksym/s, h 1",
        "#5, 300 ksym/s, h 0.5",
    ];
    let (t, m) = (id >> 4, (id & 0xF) as usize);
    match t {
        0 | 1 if (1..=8).contains(&m) => format!("FSK{} {}", if t == 1 { " with FEC" } else { "" }, FSK[m - 1]),
        2..=5 => format!("OFDM option {} MCS {m}", t - 1),
        _ => format!("PhyModeId {id}"),
    }
}

/// The convolutional code without NRNSC's inversion: a pair per bit into the register (u for
/// NRNSC, w for RSC), from state 0.
fn conv(x: &[bool]) -> Vec<bool> {
    let mut r = 0u32;
    x.iter()
        .flat_map(|&b| {
            r = (r << 1 | b as u32) & 0xF;
            [(r & 0xD).count_ones() % 2 == 1, r.count_ones() % 2 == 1]
        })
        .collect()
}

/// RSC: the bits that go into the register (w) for input `u`, and back.
fn rsc(u: &[bool]) -> Vec<bool> {
    let mut w: Vec<bool> = Vec::with_capacity(u.len());
    for (i, &b) in u.iter().enumerate() {
        w.push((1..4).filter(|&d| d <= i).fold(b, |a, d| a ^ w[i - d]));
    }
    w
}

fn unrsc(w: &[bool]) -> Vec<bool> {
    (0..w.len()).map(|i| (1..4).filter(|&d| d <= i).fold(w[i], |a, d| a ^ w[i - d])).collect()
}

/// Swaps code-bit pairs within each block of 16 (its own inverse).
fn interleave(c: &mut [bool]) {
    for blk in c.as_chunks_mut::<32>().0 {
        let b = *blk;
        for k in 0..16 {
            let l = 15 - 4 * (k % 4) - k / 4;
            blk[2 * l..2 * l + 2].copy_from_slice(&b[2 * k..2 * k + 2]);
        }
    }
}

/// XORs code bits with PN9, its bits in the order the uncoded PSDU's are sent.
fn whiten(c: &mut [bool]) {
    let k = pn9(c.len().div_ceil(8));
    c.iter_mut().enumerate().for_each(|(j, x)| *x ^= k[j / 8] >> (j % 8) & 1 == 1);
}

/// Encodes `u` (from state 0, no tail added) with FEC scheme `f`.
fn fec_encode(u: &[bool], f: usize) -> Vec<bool> {
    let (_, is_rsc, il) = FEC[f];
    let mut c = if is_rsc { conv(&rsc(u)) } else { conv(u).into_iter().map(|b| !b).collect() };
    if il {
        interleave(&mut c);
    }
    c
}

/// Hard-decision Viterbi decoding of the first `n` bits of code bits `c` (whole interleaver
/// blocks) under scheme `f`, ending in state `end` or, without one, the most likely.
fn fec_decode(c: &[bool], f: usize, n: usize, end: Option<usize>) -> Vec<bool> {
    let (_, is_rsc, il) = FEC[f];
    let mut c = c.to_vec();
    if il {
        interleave(&mut c);
    }
    let mut t = Trellis::newest_low(4, |s, x| {
        let r = (s << 1 | x) as u32;
        (((r & 0xD).count_ones() % 2) | ((r.count_ones() % 2) << 1)) as u8
    });
    t.start_at(0);
    let mut bm = [0f32; 4];
    for p in c[..2 * n].as_chunks::<2>().0 {
        // NRNSC sends both bits inverted.
        let v = |b: bool| if b != is_rsc { 1.0 } else { -1.0 };
        Trellis::branch_metrics(&[v(p[0]), v(p[1])], &mut bm);
        t.step(&bm);
    }
    let mut x = Vec::new();
    t.traceback(end.unwrap_or_else(|| t.best()), 0, &mut x);
    let x: Vec<bool> = x.into_iter().map(|b| b == 1).collect();
    if is_rsc { unrsc(&x) } else { x }
}

/// The PHR of a coded frame under each FEC scheme, keeping those whose re-encoding is closest to
/// the 32 code bits received, at most 2 bits off.
fn fec_phrs(s: &[bool]) -> Vec<(usize, u64)> {
    let all: Vec<(usize, u64, usize)> = (0..FEC.len())
        .map(|f| {
            let u = fec_decode(&s[..32], f, 16, None);
            let d = fec_encode(&u, f).iter().zip(&s[..32]).filter(|(a, b)| a != b).count();
            (f, word(&u), d)
        })
        .collect();
    let best = all.iter().map(|x| x.2).min().unwrap_or(99);
    all.into_iter().filter(|x| x.2 == best && best <= 2).map(|(f, phr, _)| (f, phr)).collect()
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

    /// Symbols of a coded PPDU with FEC scheme `fec` (index into `FEC`): preamble, coded SFD
    /// (`sfd1`: 0x632D), then PHR, PSDU (`mpdu` and a CRC-16), tail and pad bits encoded,
    /// interleaved and, when `whiten`, the code bits after the PHR whitened.
    pub fn ppdu_fec(mpdu: &[u8], sfd1: bool, whiten: bool, fec: usize) -> Vec<bool> {
        let mut b = mpdu.to_vec();
        b.extend(zigbee::fcs(mpdu).to_le_bytes());
        let phr = 1 << 12 | (whiten as u64) << 11 | b.len() as u64;
        let mut u: Vec<bool> = bits_of(phr, 16).chain(b.iter().flat_map(|&x| (0..8).map(move |i| x >> i & 1 == 1))).collect();
        let mut c = coded(&mut u, fec);
        if whiten {
            super::whiten(&mut c[32..]);
        }
        std::iter::repeat_n(0x55, 8)
            .flat_map(|x| bits_of(x, 8))
            .chain(bits_of(SYNC[2 + sfd1 as usize] & 0xFFFF, 16))
            .chain(c)
            .chain(bits_of(0x55, 8))
            .collect()
    }

    /// `u` with its tail (back to state 0) and pad bits added, then encoded with scheme `fec`.
    /// shortcut: pad bits repeat the annex example's 0 1 0 1 1; the receiver never reads them.
    pub fn coded(u: &mut Vec<bool>, fec: usize) -> Vec<bool> {
        let n = u.len() + 3;
        let pad = (0..n.next_multiple_of(16) - n).map(|i| [false, true, false, true, true][i % 5]);
        if FEC[fec].1 {
            // Tail bits that put w = 0 into the register three times.
            let mut w = rsc(u);
            w.extend([false; 3]);
            let tail = unrsc(&w)[u.len()..].to_vec();
            u.extend(tail);
        } else {
            u.extend([false; 3]);
        }
        u.extend(pad);
        fec_encode(u, fec)
    }

    /// A mode switch PHR from its first 11 bits (in place): checksum and parity added.
    pub fn switch_phr(top: u64) -> u64 {
        let mut c = top >> 1;
        for i in (4..15).rev() {
            if c >> i & 1 == 1 {
                c ^= 0b10011 << (i - 4);
            }
        }
        let phr = top | c << 1;
        phr | (phr.count_ones() % 2) as u64
    }

    /// Symbols of a mode switch PPDU, uncoded (SFD 0x904E), to Wi-SUN PhyModeId `id`.
    pub fn mode_switch_ppdu(id: u8) -> Vec<bool> {
        std::iter::repeat_n(0x55, 8)
            .flat_map(|x| bits_of(x, 8))
            .chain(bits_of(SYNC[0] & 0xFFFF, 16))
            .chain(bits_of(switch_phr(0x8000 | (id as u64) << 5), 16))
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

    fn bits(s: &str) -> Vec<bool> {
        s.chars().filter(|c| !c.is_whitespace()).map(|c| c == '1').collect()
    }

    /// The 802.15.4g annex's coded examples (an acknowledgement, 4-byte FCS): PHR, PSDU, tail and
    /// pad bits, and what goes on air after the SFD for NRNSC (interleaved), RSC, RSC interleaved.
    #[test]
    fn annex_fec_examples() {
        const PSDU: &str = "0100 0000 0000 0000 0101 0110 0101 1101 0010 1001 1111 1010 0010 1000";
        let cases = [
            (0, "0000 1011", "1011 1111 0111 1111 0011 1111 1111 1111 1111 1100 1111 1101 1111 1100 1111 0010 0011 0111 1010 1010 1011 1100 1011 0111 0101 1110 0001 0011 1010 0100 0101 1101 1011 0010 1111 0000 1011 0100 0011 1100"),
            (2, "1100 1011", "0000 0000 0000 0000 0000 0000 0011 0111 0001 0010 0010 0010 0010 0010 0010 0010 0001 1011 1011 1100 0011 1001 0111 1011 0010 0110 0100 0001 1111 1101 1100 0100 1000 0110 1110 0010 1111 0000 1110 0101"),
            (1, "1100 1011", "1100 0000 0100 0000 1100 0000 0000 0000 1010 1010 0000 0000 1010 1001 0000 0000 1101 0011 1010 1110 1111 1101 0100 1000 0001 0110 0111 0001 0011 0010 1111 0100 0100 1010 0100 0001 1011 1000 1111 1110"),
        ];
        for (f, tail_pad, air) in cases {
            let input = bits(&format!("0000 0000 0000 0111 {PSDU} {tail_pad}"));
            let air = bits(air);
            let mut u = input[..72].to_vec();
            let c = coded(&mut u, f);
            assert_eq!((&u[..75], &c), (&input[..75], &air), "{}", FEC[f].0);
            assert_eq!(fec_phrs(&air), [(f, 7)]);
            assert_eq!(fec_decode(&air, f, 75, Some(0)), input[..75]);
            // The annex's four FCS bytes are not the CRC-32 of the three before them.
            assert_eq!(frame_fec(&air, 50e3, &mut Labels::default()), Some(crc_failed("802.15.4g")));
        }
    }

    #[test]
    fn coded_frames_every_rate_scheme_and_whitening() {
        let pa = wisun(0, 0xBEEF, SRC, None, false, &[]);
        let data = wisun(4, 0xBEEF, SRC, Some(DST), true, &[0x5A; 25]);
        for (k, &(baud, dev)) in MODES.iter().enumerate() {
            for (f, &(name, ..)) in FEC.iter().enumerate() {
                let mut syms = ppdu_fec(&pa, k == 1, f != 0, f);
                syms.extend(ppdu_fec(&data, k != 1, f == 0, f));
                let ev = run(&syms, baud, dev, 6e3);
                let s: Vec<&str> = ev.iter().filter_map(|e| e["summary"].as_str()).collect();
                assert_eq!(s, ["PAN advertisement", "data › device #2 · encrypted"], "{baud} {name}: {ev:?}");
                assert!(ev.iter().all(|e| e["fec"] == name && e["protocol"] == "Wi-SUN"));
            }
        }
    }

    /// Code bits flipped on air are put right by the decoder; too many fail the FCS.
    #[test]
    fn fec_corrects_bit_errors() {
        let pa = wisun(0, 0xBEEF, SRC, None, false, &[]);
        let mut syms = ppdu_fec(&pa, false, true, 0);
        let start = 64 + 16 + 32;
        for i in [10, 60, 130, 200] {
            syms[start + i] ^= true;
        }
        let ev = run(&syms, 100e3, 50e3, 0.0);
        assert_eq!(ev[0]["summary"], "PAN advertisement");
        for i in 0..40 {
            syms[start + 100 + i] ^= true;
        }
        let ev = run(&syms, 100e3, 50e3, 0.0);
        assert_eq!((ev.len(), &ev[0]["crc_ok"]), (1, &json!(false)));
    }

    #[test]
    fn mode_switch_names_the_new_mode() {
        // PhyModeId 3 (FSK #2a): the PHR a Wi-SUN radio builds for it.
        assert_eq!(switch_phr(0x8000 | 3 << 5), 0x8079);
        assert!(switch_ok(0x8079));
        assert!((0..16).all(|i| !switch_ok(0x8079 ^ 1 << i)));
        let mut syms = mode_switch_ppdu(0x13);
        syms.extend(ppdu(&wisun(0, 0xBEEF, SRC, None, false, &[]), false, true, true));
        let ev = run(&syms, 50e3, 25e3, 0.0);
        assert_eq!(ev[0]["summary"], "mode switch › FSK with FEC #2a, 100 ksym/s, h 0.5");
        assert_eq!(ev[1]["summary"], "PAN advertisement");
        assert_eq!(run(&mode_switch_ppdu(0x22), 150e3, 37.5e3, 0.0)[0]["new_mode"], "OFDM option 1 MCS 2");
        // The 802.15.4 form: parameter entry 1, FEC, page 7, FSK mode 2.
        let phr = switch_phr(0x8000 | 1 << 13 | 1 << 12 | 2 << 5);
        assert_eq!(mode_switch(phr, 50e3)["new_mode"], "page 7, FSK mode 2, FEC (entry 1)");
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
