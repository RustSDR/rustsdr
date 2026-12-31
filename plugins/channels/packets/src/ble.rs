//! Bluetooth LE advertising (Core Specification, Vol 6 Part B): 1 Mbit/s GFSK (BT 0.5, ±250 kHz),
//! preamble, access address 0x8E89BED6, whitened PDU and CRC-24, all LSB first. The receiver
//! de-whitens with the seeds of all 40 channels and keeps the one whose CRC passes, so it works
//! on whichever channel it is placed: legacy and extended adverts on 37, 38 and 39, and the
//! extended adverts' AUX_ADV_IND on the secondary channels 0–36.
//!
//! Three PHYs at once: LE 1M; LE 2M (2 Mbit/s GFSK, ±500 kHz, 16-bit preamble), which only the
//! secondary channels carry; and LE Coded (§ 2.2, § 3.3): the 1 Msym/s GFSK of LE 1M, an 80-symbol
//! preamble (00111100 × 10), then FEC block 1 (access address, 2-bit coding indicator CI, 3 zero
//! TERM1 bits) at S=8 and FEC block 2 (whitened PDU and CRC, 3 zero TERM2 bits) at S=8 (CI 0) or
//! S=2 (CI 1). Both blocks go through one rate-1/2, K=4 convolutional encoder from the zero state,
//! G0 = 1 + D + D² + D³ and G1 = 1 + D² + D³, G0's bit sent first; at S=8 the pattern mapper sends
//! each coded bit 0 as 0011 and 1 as 1100, at S=2 as itself. The receiver takes the coded access
//! address's last 64 symbols with up to 6 wrong as the sync, picks the CI that fits best, and
//! decodes block 2 with the shared Viterbi decoder, soft values counting the symbols that fit.
//!
//! Device addresses are never reported: each becomes "device #N" (see [`crate::Labels`]).
//!
//! Sensors whose adverts are encrypted are decrypted only with a key the owner entered for that
//! device: settings `{"keys": {"AA:BB:CC:DD:EE:FF": "<32 hex digits>"}}`, the address as the
//! device's own app writes it, or `{"keys": {"sid:<stable ID>": …}}` with the [`stable_id`] the
//! app got for the device's row (needs `stable_salt`). The address is matched here, before it
//! becomes a label; the settings read back say only how many keys are set. With a key, an
//! advert that stays encrypted says `"key_error"`, one that opened `"decrypted": true`.

use crate::phy::{Fsk, Grab};
use crate::{Labels, bytes_lsb};
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

/// The owner's sensor keys by device address (MSB first, as written).
pub type Keys = HashMap<[u8; 6], [u8; 16]>;

pub const MIN_RATE: f64 = 4e6;
pub const ACCESS_ADDRESS: u32 = 0x8E89_BED6;
pub const BIT_RATE: f64 = 1e6;
const DEV: f64 = 250e3;
/// Every channel: 37–39 primary, 0–36 secondary (AUX_ADV_IND).
const CHANNELS: [u8; 40] = {
    let mut c = [0; 40];
    let mut i = 0;
    while i < 40 {
        c[i] = 39 - i as u8;
        i += 1;
    }
    c
};
const BIT_RATE_2M: f64 = 2e6;
const DEV_2M: f64 = 500e3;
/// Coded PHY: CI and TERM1 at S=8 after the sync (5 bits × 2 × 4 symbols).
const CI_SYMS: usize = 40;
/// Symbols of the coded access address that form the sync.
const CODED_SYNC: u32 = 64;

fn lsb_bits(v: u64, n: usize) -> impl Iterator<Item = bool> {
    (0..n).map(move |i| (v >> i) & 1 == 1)
}

/// Whitening sequence: 7-bit LFSR x^7 + x^4 + 1; position 0 starts at 1 and positions 1–6 hold
/// the channel index, MSB in position 1. Each output is position 6, which is fed back into
/// position 0 and XORed into position 4.
pub fn whitening(channel: u8) -> impl Iterator<Item = bool> {
    let mut reg: u8 = 1 | (0..6).fold(0, |a, k| a | (((channel >> (5 - k)) & 1) << (k + 1)));
    std::iter::from_fn(move || {
        let out = reg >> 6 & 1;
        reg = (reg << 1) & 0x7F;
        reg ^= out | out << 4;
        Some(out == 1)
    })
}

/// CRC-24, x^24+x^10+x^9+x^6+x^4+x^3+x+1, over bits in air order; the register is preset to
/// `init` (0x555555 on advertising channels). Returns the register: position 23 is sent first.
pub fn crc24(bits: &[bool], init: u32) -> u32 {
    let mut r = init;
    for &b in bits {
        let fb = b ^ (r >> 23 & 1 == 1);
        r = (r << 1) & 0xFF_FFFF;
        if fb {
            r ^= 0x00_065B;
        }
    }
    r
}

fn crc_bits(r: u32) -> impl Iterator<Item = bool> {
    (0..24).rev().map(move |i| (r >> i) & 1 == 1)
}

/// PDU length byte under each channel's whitening (header bits 8–15).
fn length(bits: &[bool], channel: u8) -> usize {
    let h: Vec<bool> = bits[..16]
        .iter()
        .zip(whitening(channel))
        .map(|(b, w)| b ^ w)
        .collect();
    bytes_lsb(&h)[1] as usize
}

/// The channel whose de-whitened PDU (complete in `bits`) passes the CRC.
fn channel(bits: &[bool]) -> Option<u8> {
    CHANNELS.iter().copied().find(|&c| {
        let n = 16 + 8 * length(bits, c);
        bits.len() == n + 24 && {
            let d: Vec<bool> = bits.iter().zip(whitening(c)).map(|(b, w)| b ^ w).collect();
            crc_bits(crc24(&d[..n], 0x55_5555)).eq(d[n..].iter().copied())
        }
    })
}

/// Each channel's whitening gives another length; the frame ends at the first one whose CRC
/// passes. Lengths no channel can still reach end the hunt (nothing is reported).
fn need(bits: &[bool]) -> usize {
    if bits.len() < 16 {
        return 16;
    }
    if channel(bits).is_some() {
        return bits.len();
    }
    CHANNELS
        .iter()
        .map(|&c| 16 + 8 * length(bits, c) + 24)
        .filter(|&n| n > bits.len())
        .min()
        .unwrap_or(0)
}

/// One input bit through the K=4 encoder in `state` (the last three bits, newest in bit 0):
/// (G0 bit, G1 bit, next state).
fn conv(state: usize, b: bool) -> (bool, bool, usize) {
    let (b, s0, s1, s2) = (b as usize, state & 1, state >> 1 & 1, state >> 2 & 1);
    ((b ^ s0 ^ s1 ^ s2) == 1, (b ^ s1 ^ s2) == 1, (state << 1 | b) & 7)
}

/// Encoder and pattern mapper: `bits` from `state` to symbols (`s8`: 0 › 0011, 1 › 1100); and the state after.
fn coded(bits: impl IntoIterator<Item = bool>, mut state: usize, s8: bool) -> (Vec<bool>, usize) {
    let mut out = Vec::new();
    for b in bits {
        let (a0, a1, n) = conv(state, b);
        state = n;
        for a in [a0, a1] {
            if s8 {
                out.extend([a, a, !a, !a]);
            } else {
                out.push(a);
            }
        }
    }
    (out, state)
}

/// The coded access address: its symbols, and the encoder state after it.
fn coded_aa() -> (Vec<bool>, usize) {
    coded(lsb_bits(ACCESS_ADDRESS as u64, 32), 0, true)
}

/// S of FEC block 2 (symbols per bit) from the CI and TERM1 symbols that follow the sync; `None` when neither
/// CI 0 nor 1 is close.
fn coded_s(s: &[bool]) -> Option<usize> {
    let state = coded_aa().1;
    let (d, ci) = (0..2)
        .map(|ci| {
            let want = coded(lsb_bits(ci, 2).chain([false; 3]), state, true).0;
            (want.iter().zip(s).filter(|(a, b)| a != b).count(), ci)
        })
        .min()?;
    (d <= 8).then_some(if ci == 0 { 8 } else { 2 })
}

/// Viterbi decoding of block 2's symbols at `s` (2 or 8) from the zero state. A coded bit's soft
/// value counts its symbols (4 at S=8, 1 at S=2) that fit 0's pattern less those that fit 1's.
fn viterbi(sym: &[bool], s: usize) -> Vec<bool> {
    use sdr_dsp::viterbi::Trellis;
    let per = if s == 8 { 4 } else { 1 };
    let soft: Vec<f32> = sym
        .chunks_exact(per)
        .map(|c| c.iter().enumerate().map(|(i, &x)| if x == (per == 1 || i < 2) { -1.0 } else { 1.0 }).sum())
        .collect();
    let mut t = Trellis::newest_low(4, |st, b| {
        let (a0, a1, _) = conv(st, b == 1);
        a0 as u8 | (a1 as u8) << 1
    });
    t.start_at(0);
    let mut bm = [0.0; 4];
    for p in soft.as_chunks::<2>().0 {
        Trellis::branch_metrics(p, &mut bm);
        t.step(&bm);
    }
    let mut out = Vec::new();
    t.traceback(t.best(), 0, &mut out);
    out.into_iter().map(|b| b == 1).collect()
}

/// A coded frame (symbols after the sync) → its whitened PDU and CRC bits and S, when it ends
/// where a channel's length says and that channel's CRC passes.
fn coded_frame(s: &[bool]) -> Option<(Vec<bool>, usize)> {
    let sf = coded_s(s.get(..CI_SYMS)?)?;
    let b2 = &s[CI_SYMS..];
    if !b2.len().is_multiple_of(sf) || b2.len() < sf * 43 {
        return None;
    }
    let mut bits = viterbi(b2, sf);
    bits.truncate(bits.len() - 3);
    channel(&bits).map(|_| (bits, sf))
}

/// [`need`] for coded frames: CI and TERM1, enough of block 2 for the header, then each
/// channel's frame length in turn (worked out once per frame, in `lens`).
fn coded_need(s: &[bool], lens: &mut Vec<usize>) -> usize {
    if s.len() < CI_SYMS {
        return CI_SYMS;
    }
    let Some(sf) = coded_s(&s[..CI_SYMS]) else { return 0 };
    // 16 header bits and 8 more, so the decoder has settled on them.
    let hdr = CI_SYMS + 24 * sf;
    if s.len() < hdr {
        return hdr;
    }
    if lens.is_empty() {
        let h = viterbi(&s[CI_SYMS..hdr], sf);
        lens.extend(CHANNELS.iter().map(|&c| CI_SYMS + (16 + 8 * length(&h, c) + 24 + 3) * sf));
    }
    if lens.contains(&s.len()) && coded_frame(s).is_some() {
        return s.len();
    }
    lens.iter().copied().filter(|&n| n > s.len()).min().unwrap_or(0)
}

pub struct Rx {
    fsk: Fsk,
    grab: Grab,
    /// LE 2M.
    fsk2: Fsk,
    grab2: Grab,
    /// LE Coded, on the LE 1M symbols, and the frame lengths its header allows.
    coded: Grab,
    coded_lens: Vec<usize>,
    labels: Labels,
    /// Only `remote_id` events (the Drones card), no `ble_adv`.
    remote_id_only: bool,
    keys: Keys,
    /// Keys by the [`stable_id`] of the device they were entered for.
    sid_keys: HashMap<String, [u8; 16]>,
    /// The install's salt for [`stable_id`] (setting `stable_salt`).
    stable: Option<[u8; 16]>,
    /// The loudest 64-sample block's power since the current frame began.
    peak: f32,
    scan: ScanCache,
}

/// The last scan response data of up to 256 advertisers, merged into their next advert before
/// the sensor decoders read it (SwitchBot sends its model in one and its readings in the other).
/// Keyed by address inside the decoder only; the address is never output.
#[derive(Default)]
pub struct ScanCache(VecDeque<([u8; 6], Vec<u8>)>);

impl ScanCache {
    fn put(&mut self, addr: [u8; 6], data: &[u8]) {
        self.0.retain(|e| e.0 != addr);
        if self.0.len() == 256 {
            self.0.pop_front();
        }
        self.0.push_back((addr, data.to_vec()));
    }
    fn get(&self, addr: &[u8; 6]) -> Option<&[u8]> {
        self.0.iter().find(|e| &e.0 == addr).map(|e| &e.1[..])
    }
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        let sync = crate::phy::word(&lsb_bits(ACCESS_ADDRESS as u64, 32).collect::<Vec<_>>());
        let aa = coded_aa().0;
        let coded_sync = crate::phy::word(&aa[aa.len() - CODED_SYNC as usize..]);
        Self {
            fsk: Fsk::new(rate, 0.0, BIT_RATE, DEV),
            grab: Grab::new(sync, 32),
            fsk2: Fsk::new(rate, 0.0, BIT_RATE_2M, DEV_2M),
            grab2: Grab::new(sync, 32),
            coded: Grab::with_errors(coded_sync, CODED_SYNC, 6),
            coded_lens: Vec::new(),
            labels: Labels::default(),
            remote_id_only: false,
            keys: Keys::new(),
            sid_keys: HashMap::new(),
            stable: None,
            peak: 0.0,
            scan: ScanCache::default(),
        }
    }

    /// The drone Remote ID receiver: the same adverts, reported only when they carry Remote ID.
    pub fn remote_id(rate: f64) -> Self {
        Self {
            remote_id_only: true,
            ..Self::new(rate)
        }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut frames = Vec::new();
        // An advert lasts at least 80 µs, several blocks of 64 samples at 4 MS/s: the loudest
        // block while the frame came in is its level.
        for c in iq.chunks(64) {
            let p = c.iter().map(|z| z.norm_sqr()).sum::<f32>() / c.len() as f32;
            self.peak = if self.grab.busy() || self.grab2.busy() || self.coded.busy() {
                self.peak.max(p)
            } else {
                p
            };
            let (grab, coded, lens, peak) = (&mut self.grab, &mut self.coded, &mut self.coded_lens, self.peak);
            self.fsk.process(c, |b| {
                frames.extend(grab.push(b, need).map(|f| (f, "1M", peak)));
                if !coded.busy() {
                    lens.clear();
                }
                let f = coded.push(b, |s| coded_need(s, lens)).and_then(|f| coded_frame(&f));
                frames.extend(f.map(|(f, s)| (f, if s == 8 { "Coded S=8" } else { "Coded S=2" }, peak)));
                grab.busy() || coded.busy()
            });
            let grab2 = &mut self.grab2;
            self.fsk2.process(c, |b| {
                frames.extend(grab2.push(b, need).map(|f| (f, "2M", peak)));
                grab2.busy()
            });
        }
        for (f, phy, peak) in frames {
            let Some(c) = channel(&f) else { continue };
            let d: Vec<bool> = f.iter().zip(whitening(c)).map(|(b, w)| b ^ w).collect();
            let pdu = bytes_lsb(&d[..d.len() - 24]);
            // A key entered on the device's row: by its stable ID, matched to the address here only.
            let one: Keys;
            let keys = match (self.stable.as_ref(), adv_addr(&pdu)) {
                (Some(k), Some(a)) if !self.sid_keys.is_empty() => match self.sid_keys.get(&stable_id(k, a)) {
                    Some(key) => {
                        one = Keys::from([(std::array::from_fn(|i| a[5 - i]), *key)]);
                        &one
                    }
                    None => &self.keys,
                },
                _ => &self.keys,
            };
            let mut payload = decode_with(&pdu, c, &mut self.labels, keys, &mut self.scan);
            payload["rssi_db"] = json!((100.0 * (peak.max(1e-12) as f64).log10()).round() / 10.0);
            payload["phy"] = json!(phy);
            // Adverts that name a model, a local name or a known vendor: a stable ID for Home
            // Assistant, never the address.
            if let (Some(k), Some(a)) = (&self.stable, adv_addr(&pdu))
                && named(&payload)
            {
                payload["stable_id"] = json!(stable_id(k, a));
            }
            if let Some(mut r) = payload.get("remote_id").cloned() {
                r["source"] = json!("SDR");
                r["transport"] = json!("Bluetooth LE");
                r["device"] = payload["id"].clone();
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "remote_id".into(),
                    payload: r,
                });
            }
            if !self.remote_id_only {
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "ble_adv".into(),
                    payload,
                });
            }
        }
    }

    fn settings(&self) -> Value {
        match self.keys.len() + self.sid_keys.len() {
            0 => json!({}),
            n => json!({ "keys_set": n }),
        }
    }

    /// `{"keys": {...}}` replaces every key; settings without "keys" leave them as they are.
    /// `"stable_salt": "<32 hex digits>"` turns on [`stable_id`] (anything else there turns it
    /// off); settings without it leave it as it is.
    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)?;
        if let Some(s) = v.get("stable_salt") {
            self.stable = s.as_str().and_then(salt);
        }
        let Some(keys) = v.get("keys") else {
            return Ok(());
        };
        let bad = |m: &str| Error::InvalidArgument(m.into());
        let obj = keys
            .as_object()
            .ok_or_else(|| bad("\"keys\" must map device addresses to 32 hex digits"))?;
        let (by_sid, by_addr): (serde_json::Map<_, _>, serde_json::Map<_, _>) = obj.clone().into_iter().partition(|(n, _)| n.starts_with("sid:"));
        let sid_keys = sid_keys(&Value::Object(by_sid))?.into_iter().collect();
        let mut new = Keys::new();
        for (addr, k) in &by_addr {
            if k.is_null() || k == "" {
                continue;
            }
            // Neither the address nor the key is echoed in an error.
            let mac = mac(addr).ok_or_else(|| bad("a device address is 12 hex digits"))?;
            let key = k
                .as_str()
                .and_then(crate::wmbus::parse_key)
                .ok_or_else(|| bad("a Bluetooth sensor key must be 32 hex digits"))?;
            new.insert(mac, key);
        }
        self.keys = new;
        self.sid_keys = sid_keys;
        Ok(())
    }
}

/// `{"sid:<16 hex digits>": "<32 hex digits>"}` → (stable ID, key) pairs. Empty keys are skipped;
/// an error never echoes the ID or the key.
pub(crate) fn sid_keys(keys: &Value) -> Result<Vec<(String, [u8; 16])>> {
    let bad = |m: &str| Error::InvalidArgument(m.into());
    let sid = |n: &str| {
        let s = n.strip_prefix("sid:")?.to_ascii_lowercase();
        (s.len() == 16 && s.chars().all(|c| c.is_ascii_hexdigit())).then_some(s)
    };
    keys.as_object()
        .ok_or_else(|| bad("\"keys\" must map device IDs to 32 hex digits"))?
        .iter()
        .filter(|(_, k)| !k.is_null() && *k != "")
        .map(|(n, k)| {
            let id = sid(n).ok_or_else(|| bad("a device ID is \"sid:\" and 16 hex digits"))?;
            let key = k.as_str().and_then(crate::wmbus::parse_key).ok_or_else(|| bad("a key must be 32 hex digits"))?;
            Ok((id, key))
        })
        .collect()
}

/// "a4:c1:38-56 53 84" → the 6 address bytes, MSB first.
fn mac(s: &str) -> Option<[u8; 6]> {
    let d: Vec<u8> = s
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ':' | '-'))
        .map(|c| c.to_digit(16).map(|v| v as u8))
        .collect::<Option<_>>()?;
    (d.len() == 12).then(|| std::array::from_fn(|i| d[2 * i] << 4 | d[2 * i + 1]))
}

/// The advert names what sent it: a sensor model, a local name or a vendor from the table.
pub fn named(p: &Value) -> bool {
    [&p["model"], &p["name"], &p["company"]]
        .into_iter()
        .filter_map(Value::as_str)
        .any(|s| !s.is_empty() && !s.starts_with("company 0x"))
}

/// 32 hex digits → 16 bytes.
pub fn salt(s: &str) -> Option<[u8; 16]> {
    let b: Option<Vec<u8>> = (0..16)
        .map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect();
    b.filter(|_| s.len() == 32)?.try_into().ok()
}

/// The advertiser's address in a PDU (header first), for the PDU types that carry one first or second.
fn adv_addr(pdu: &[u8]) -> Option<&[u8]> {
    let at = match pdu.first()? & 0x0F {
        0..=2 | 4 | 6 => 0,
        3 | 5 => 6,
        7 => return ext(pdu.get(2..)?)?.adv,
        _ => return None,
    };
    pdu.get(2 + at..2 + at + 6)
}

/// The Common Extended Advertising Payload of PDU type 7 (ADV_EXT_IND, AUX_ADV_IND …): the
/// extended header's AdvA, ADI, AuxPtr and TxPower, and the AdvData after it.
pub struct Ext<'a> {
    pub adv: Option<&'a [u8]>,
    /// Advertising set (SID) and data ID (DID).
    pub adi: Option<(u8, u16)>,
    /// Where the AUX_ADV_IND follows: channel index and PHY (0 1M, 1 2M, 2 Coded).
    pub aux: Option<(u8, u8)>,
    pub tx_power: Option<i8>,
    pub data: &'a [u8],
}

/// `None` when the extended header runs past the PDU.
pub fn ext(body: &[u8]) -> Option<Ext<'_>> {
    let len = (*body.first()? & 0x3F) as usize;
    let h = body.get(1..1 + len)?;
    // Flag bits 0–6: AdvA, TargetA, CTEInfo, ADI, AuxPtr, SyncInfo, TxPower, in that order; ACAD after.
    let mut f: [Option<&[u8]>; 7] = [None; 7];
    if let Some((&flags, _)) = h.split_first() {
        let mut at = 1;
        for (i, n) in [6, 6, 1, 2, 3, 18, 1].into_iter().enumerate() {
            if flags >> i & 1 == 1 {
                f[i] = Some(h.get(at..at + n)?);
                at += n;
            }
        }
    }
    Some(Ext {
        adv: f[0],
        adi: f[3].map(|a| (a[1] >> 4, u16::from_le_bytes([a[0], a[1]]) & 0x0FFF)),
        aux: f[4].map(|a| (a[0] & 0x3F, a[2] >> 5)),
        tx_power: f[6].map(|a| a[0] as i8),
        data: &body[1 + len..],
    })
}

/// An advertiser's address → 16 hex digits that stay the same for this install and cannot be turned
/// back into the address without the salt: AES-128 under the salt, as a keyed hash (CBC-MAC, so
/// a 6-byte address is one block and a longer id, such as the OS's device UUID, is chained).
pub fn stable_id(salt: &[u8; 16], addr: &[u8]) -> String {
    let mut block = [0; 16];
    for chunk in addr.chunks(16) {
        block.iter_mut().zip(chunk).for_each(|(b, x)| *b ^= x);
        block = crate::zwave_sec::ecb(salt, block);
    }
    crate::hex(&block[..8]).to_lowercase()
}

/// A few company identifiers from the Bluetooth SIG assigned numbers.
fn company(id: u16) -> String {
    match id {
        0x0006 => "Microsoft".into(),
        0x000D => "Texas Instruments".into(),
        0x004C => "Apple".into(),
        0x0059 => "Nordic Semiconductor".into(),
        0x0075 => "Samsung".into(),
        0x0087 => "Garmin".into(),
        0x00E0 => "Google".into(),
        0x02E5 => "Espressif".into(),
        _ => format!("company 0x{id:04X}"),
    }
}

/// A few 16-bit service UUIDs from the assigned numbers.
fn service(uuid: u16) -> String {
    match uuid {
        0x180D => "Heart Rate".into(),
        0x180F => "Battery".into(),
        0x181A => "Environmental Sensing".into(),
        0xFEAA => "Eddystone".into(),
        0xFD6F => "Exposure Notification".into(),
        0xFFFA => "ASTM Remote ID".into(),
        _ => format!("UUID 0x{uuid:04X}"),
    }
}

const PDU_TYPES: [&str; 8] = [
    "ADV_IND",
    "ADV_DIRECT_IND",
    "ADV_NONCONN_IND",
    "SCAN_REQ",
    "SCAN_RSP",
    "CONNECT_IND",
    "ADV_SCAN_IND",
    "ADV_EXT_IND",
];

/// Decodes an advertising PDU (header + payload) heard on `channel`; a sensor whose address has
/// a key in `keys` is decrypted with it.
pub fn decode(pdu: &[u8], channel: u8, labels: &mut Labels, keys: &Keys) -> Value {
    decode_with(pdu, channel, labels, keys, &mut ScanCache::default())
}

/// [`decode`], remembering scan responses in `scan` and reading an advert together with the last
/// scan response of the same advertiser.
pub fn decode_with(
    pdu: &[u8],
    channel: u8,
    labels: &mut Labels,
    keys: &Keys,
    scan: &mut ScanCache,
) -> Value {
    let ty = (pdu[0] & 0x0F) as usize;
    let random = pdu[0] & 0x40 != 0;
    let body = &pdu[2..];
    let ext = if ty == 7 { ext(body) } else { None };
    // Type 7 on a secondary channel follows an ADV_EXT_IND (or is a scan response or chain).
    let name = match ty {
        7 if channel < 37 => "AUX_ADV_IND",
        _ => PDU_TYPES.get(ty).copied().unwrap_or("reserved"),
    };
    // Where the advertiser's address sits; the other address (if any) is only counted, never shown.
    let adv_at = match ty {
        0..=2 | 4 | 6 => Some(0),
        3 | 5 => Some(6),
        _ => None,
    };
    let adv = adv_at.and_then(|a| body.get(a..a + 6)).or(ext.as_ref().and_then(|e| e.adv));
    let id = adv.map_or_else(String::new, |a| labels.label(a));
    // Sent LSB first; keys are by the address as written. Used for the nonce only, never output.
    let key = adv.and_then(|a| {
        let m: [u8; 6] = std::array::from_fn(|i| a[5 - i]);
        keys.get(&m).map(|k| (m, *k))
    });
    let mut p = json!({
        "protocol": "BLE",
        "crc_ok": true,
        "channel": channel,
        "pdu": name,
        "address": if random { "random" } else { "public" },
        "id": id,
    });
    let mut summary = vec![name.to_string()];
    if let Some(e) = &ext {
        if let Some((sid, did)) = e.adi {
            p["set"] = json!(sid);
            p["data_id"] = json!(did);
        }
        if let Some((ch, phy)) = e.aux {
            let phy = ["1M", "2M", "Coded"].get(phy as usize).copied().unwrap_or("reserved");
            p["aux_channel"] = json!(ch);
            p["aux_phy"] = json!(phy);
            summary.push(format!("› channel {ch} {phy}"));
        }
        if let Some(t) = e.tx_power {
            p["tx_power_dbm"] = json!(t);
        }
    }
    if matches!(ty, 0 | 2 | 4 | 6) || ext.is_some() {
        let mut services = Vec::new();
        let (mut sd, mut mfg, mut local) = (Vec::new(), Vec::new(), None);
        let own = match &ext {
            Some(e) => e.data,
            None => body.get(6..).unwrap_or(&[]),
        };
        let addr: Option<[u8; 6]> = adv.and_then(|a| a.try_into().ok());
        // The last scan response of this advertiser, read with an advert for the sensors only.
        let extra = match (ty, addr) {
            (4, Some(a)) if !own.is_empty() => {
                scan.put(a, own);
                Vec::new()
            }
            (0 | 6, Some(a)) => scan.get(&a).map(<[u8]>::to_vec).unwrap_or_default(),
            _ => Vec::new(),
        };
        for (mut ad, merged) in [(own, false), (&extra[..], true)] {
            while let [len, rest @ ..] = ad {
                let len = *len as usize;
                if len == 0 || rest.len() < len {
                    break;
                }
                let (t, data) = (rest[0], &rest[1..len]);
                match t {
                    0x08 | 0x09 if merged => {
                        local.get_or_insert_with(|| String::from_utf8_lossy(data).to_string());
                    }
                    0x16 if merged && data.len() >= 2 => {
                        sd.push((u16::from_le_bytes([data[0], data[1]]), &data[2..]))
                    }
                    0xFF if merged && data.len() >= 2 => {
                        mfg.push((u16::from_le_bytes([data[0], data[1]]), &data[2..]))
                    }
                    _ if merged => {}
                    0x01 if !data.is_empty() => p["flags"] = json!(data[0]),
                    0x02 | 0x03 => services.extend(
                        data.as_chunks::<2>()
                            .0
                            .iter()
                            .map(|u| service(u16::from_le_bytes([u[0], u[1]]))),
                    ),
                    0x06 | 0x07 => services.extend(
                        data.as_chunks::<16>()
                            .0
                            .iter()
                            .map(|_| "128-bit UUID".to_string()),
                    ),
                    0x08 | 0x09 => {
                        let n = String::from_utf8_lossy(data).to_string();
                        summary.push(format!("\"{n}\""));
                        p["name"] = json!(n);
                        local = Some(n);
                    }
                    0x0A if !data.is_empty() => p["tx_power_dbm"] = json!(data[0] as i8),
                    0x16 if data.len() >= 2 => {
                        let uuid = u16::from_le_bytes([data[0], data[1]]);
                        if uuid == sdr_remoteid::BLE_UUID
                            && let Some(m) = sdr_remoteid::from_ble_service_data(&data[2..])
                        {
                            p["remote_id"] = sdr_remoteid::to_json(&m);
                        }
                        sd.push((uuid, &data[2..]));
                        services.push(service(uuid))
                    }
                    0xFF if data.len() >= 2 => {
                        let cid = u16::from_le_bytes([data[0], data[1]]);
                        mfg.push((cid, &data[2..]));
                        let c = company(cid);
                        // Apple's iBeacon layout: type 0x02, length 0x15.
                        let beacon = data.len() >= 4 && data[..4] == [0x4C, 0x00, 0x02, 0x15];
                        summary.push(if beacon { "iBeacon".into() } else { c.clone() });
                        p["company"] = json!(c);
                    }
                    _ => {}
                }
                ad = &rest[len..];
            }
        }
        if let Some((model, values)) =
            crate::ble_sensors::decode_keyed(&sd, &mfg, local.as_deref(), key)
        {
            // With a key: did it open the advert?
            if key.is_some() {
                if values.contains_key("encrypted") {
                    p["key_error"] = json!("the key does not fit");
                } else if crate::ble_sensors::decode_keyed(&sd, &mfg, local.as_deref(), None).is_some_and(|(_, v)| v.contains_key("encrypted")) {
                    p["decrypted"] = json!(true);
                }
            }
            summary.push(model.into());
            p["model"] = json!(model);
            p["values"] = Value::Object(values);
        }
        summary.extend(services.iter().cloned());
        p["services"] = json!(services);
    }
    p["summary"] = json!(summary.join(" · "));
    p
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::phy::synth as phy;

    /// ADV_IND (or another type with AdvA first) PDU: header, address (LSB first), AD structures.
    pub fn adv(ty: u8, addr: [u8; 6], random: bool, ad: &[u8]) -> Vec<u8> {
        let mut p = vec![ty | if random { 0x40 } else { 0 }, (6 + ad.len()) as u8];
        p.extend(addr);
        p.extend(ad);
        p
    }

    /// AUX_ADV_IND (or ADV_EXT_IND): extended header with AdvA, ADI (set 3, data ID 0x123),
    /// AuxPtr to (channel, PHY) when given, then AD structures.
    pub fn ext_adv(addr: [u8; 6], random: bool, aux: Option<(u8, u8)>, ad: &[u8]) -> Vec<u8> {
        let mut h = vec![0x01 | 0x08 | if aux.is_some() { 0x10 } else { 0 }];
        h.extend(addr);
        h.extend(0x3123u16.to_le_bytes());
        if let Some((ch, phy)) = aux {
            h.extend([ch, 0x10, phy << 5]);
        }
        let mut p = vec![7 | if random { 0x40 } else { 0 }, (1 + h.len() + ad.len()) as u8, h.len() as u8];
        p.extend(h);
        p.extend(ad);
        p
    }

    /// Whitened PDU and CRC bits.
    fn whitened(pdu: &[u8], channel: u8) -> Vec<bool> {
        let data: Vec<bool> = pdu.iter().flat_map(|&b| lsb_bits(b as u64, 8)).collect();
        let crc: Vec<bool> = crc_bits(crc24(&data, 0x55_5555)).collect();
        data.into_iter().chain(crc).zip(whitening(channel)).map(|(b, w)| b ^ w).collect()
    }

    /// Air bits: preamble, access address, whitened PDU and CRC.
    pub fn bits(pdu: &[u8], channel: u8) -> Vec<bool> {
        air(pdu, channel, 8)
    }

    /// LE 2M air bits: the same with a 16-bit preamble.
    pub fn bits_2m(pdu: &[u8], channel: u8) -> Vec<bool> {
        air(pdu, channel, 16)
    }

    fn air(pdu: &[u8], channel: u8, preamble: usize) -> Vec<bool> {
        let aa_lsb = ACCESS_ADDRESS & 1 == 1;
        (0..preamble)
            .map(|i| (i % 2 == 0) == aa_lsb)
            .chain(lsb_bits(ACCESS_ADDRESS as u64, 32))
            .chain(whitened(pdu, channel))
            .collect()
    }

    /// LE Coded symbols (1 Msym/s, sent like LE 1M bits): preamble, FEC block 1 at S=8, block 2 at S=8 or S=2.
    pub fn coded_symbols(pdu: &[u8], channel: u8, s8: bool) -> Vec<bool> {
        let mut out: Vec<bool> = (0..80).map(|i| matches!(i % 8, 2..=5)).collect();
        let ci = if s8 { 0 } else { 1 };
        let (b1, state) = coded(lsb_bits(ACCESS_ADDRESS as u64, 32).chain(lsb_bits(ci, 2)).chain([false; 3]), 0, true);
        out.extend(b1);
        out.extend(coded(whitened(pdu, channel).into_iter().chain([false; 3]), state, s8).0);
        out
    }

    pub fn iq_2m(bits: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        phy::iq(&phy::fsk(bits, BIT_RATE_2M, rate, DEV_2M, Some(0.5)), rate, offset)
    }

    /// Instantaneous frequency (Hz) of the air bits at `rate`.
    pub fn freq(bits: &[bool], rate: f64) -> Vec<f32> {
        phy::fsk(bits, BIT_RATE, rate, DEV, Some(0.5))
    }

    pub fn iq(bits: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        phy::iq(
            &phy::fsk(bits, BIT_RATE, rate, DEV, Some(0.5)),
            rate,
            offset,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn check_values() {
        // CRC-24/BLE (reflected form) check value for "123456789".
        let bits: Vec<bool> = b"123456789"
            .iter()
            .flat_map(|&b| lsb_bits(b as u64, 8))
            .collect();
        let r = crc24(&bits, 0x55_5555);
        assert_eq!(r.reverse_bits() >> 8, 0xC2_5A56);
        // The sequence repeats every 127 bits, and channel 0 would be all zeros but position 0.
        let w: Vec<bool> = whitening(37).take(254).collect();
        assert_eq!(w[..127], w[127..]);
        assert_eq!(w.iter().filter(|&&b| b).count(), 128);
        // Channel 37 = 100101, worked by hand from the register description: outputs 0–2 are
        // positions 6, 5, 4 of the preset (1, 0, 1); from then on each also carries the output
        // three steps earlier, fed into position 4.
        assert_eq!(
            whitening(37).take(7).collect::<Vec<_>>(),
            [true, false, true, true, false, false, false]
        );
    }

    #[test]
    fn decodes_ad_structures_without_addresses() {
        let ad = [
            2, 0x01, 0x06, 5, 0x09, b'T', b'a', b'g', b'1', 3, 0x03, 0x0F, 0x18, 5, 0xFF, 0x4C,
            0x00, 0x12, 0x02,
        ];
        let addr = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let mut l = Labels::default();
        let p = decode(&adv(0, addr, true, &ad), 38, &mut l, &Keys::new());
        assert_eq!(p["summary"], "ADV_IND · \"Tag1\" · Apple · Battery");
        assert_eq!(
            (p["id"].as_str(), p["address"].as_str()),
            (Some("device #1"), Some("random"))
        );
        let text = p.to_string().to_lowercase();
        for b in addr {
            assert!(
                !text.contains(&format!("{b:02x}:"))
                    && !text.contains("112233")
                    && !text.contains("665544")
            );
        }
    }

    #[test]
    fn sensor_values() {
        // BTHome v2 service data: battery 74 %, 17.94 °C, 60.72 %.
        let ad = [
            2, 0x01, 0x06, 12, 0x16, 0xD2, 0xFC, 0x40, 0x01, 0x4A, 0x02, 0x02, 0x07, 0x03, 0xB8,
            0x17,
        ];
        let p = decode(
            &adv(0, [1, 2, 3, 4, 5, 6], false, &ad),
            37,
            &mut Labels::default(),
            &Keys::new(),
        );
        assert_eq!(p["model"], "bthome");
        assert_eq!(p["values"]["temperature_c"], 17.94);
        assert_eq!(p["summary"], "ADV_IND · bthome · UUID 0xFCD2");
    }

    /// Two manufacturer records in one advert: the Govee record is read although Apple's iBeacon
    /// comes after it.
    #[test]
    fn every_manufacturer_record() {
        let mut ad = vec![9, 0xFF, 0x88, 0xEC, 0x00, 0x03, 0x41, 0xC2, 0x64, 0x00, 26, 0xFF];
        ad.extend([0x4C, 0x00, 0x02, 0x15]);
        ad.extend([0x11; 16]);
        ad.extend([0, 1, 0, 2, 0xC5]);
        let p = decode(&adv(0, [1, 2, 3, 4, 5, 6], false, &ad), 37, &mut Labels::default(), &Keys::new());
        assert_eq!(p["values"]["temperature_c"], 21.3, "{p}");
        assert_eq!(p["values"]["battery_pct"], 100);
    }

    /// A SwitchBot hub names its model in the scan response and sends its readings in the advert:
    /// the two are read together, per advertiser, and the address stays out of the event.
    #[test]
    fn scan_response_merged() {
        let mut ad = vec![20, 0xFF, 0x69, 0x09];
        ad.extend([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0xFF, 0x66, 0x54, 0x1A, 0xF1, 0x82]);
        ad.extend([0x07, 0x9A, 0x32, 0x00]);
        let rsp = [5, 0x16, 0x3D, 0xFD, 0x76, 0x00];
        let (hub, other) = ([0x31, 0x32, 0x33, 0x34, 0x35, 0x36], [9, 8, 7, 6, 5, 4]);
        let (mut l, k, mut scan) = (Labels::default(), Keys::new(), ScanCache::default());
        let p = decode_with(&adv(0, hub, false, &ad), 37, &mut l, &k, &mut scan);
        assert_ne!(p["model"], "switchbot_hub2");
        decode_with(&adv(4, hub, false, &rsp), 37, &mut l, &k, &mut scan);
        let p = decode_with(&adv(0, hub, false, &ad), 37, &mut l, &k, &mut scan);
        assert_eq!(p["model"], "switchbot_hub2", "{p}");
        assert_eq!(p["values"]["temperature_c"], 26.7);
        assert!(!p.to_string().contains("3132"), "{p}");
        // Another advertiser does not get this one's scan response.
        let p = decode_with(&adv(0, other, false, &ad), 37, &mut l, &k, &mut scan);
        assert_ne!(p["model"], "switchbot_hub2");
        // The cache holds at most 256 advertisers.
        for i in 0..300u16 {
            let [a, b] = i.to_le_bytes();
            decode_with(&adv(4, [a, b, 0, 0, 0, 1], false, &rsp), 37, &mut l, &k, &mut scan);
        }
        assert_eq!(scan.0.len(), 256);
    }

    /// The bthome.io encrypted example: decrypted only for the address the key was entered for,
    /// and neither the address nor the key is in the event or the settings read back.
    #[test]
    fn sensor_key_by_address() {
        let ad = [
            18, 0x16, 0xD2, 0xFC, 0x41, 0xE4, 0x45, 0xF3, 0xC9, 0x96, 0x2B, 0x33, 0x22, 0x11, 0x00,
            0x6C, 0x7C, 0x45, 0x19,
        ];
        let mut rx = Rx::new(4e6);
        let key = "231D39C1D7CC1AB1AEE224CD096DB932";
        rx.set_settings(json!({ "keys": { "54:48:e6:8f:80:a5": key } }))
            .unwrap();
        assert_eq!(rx.settings(), json!({ "keys_set": 1 }));
        let air = [0xA5, 0x80, 0x8F, 0xE6, 0x48, 0x54];
        let p = decode(&adv(0, air, false, &ad), 37, &mut rx.labels, &rx.keys);
        assert_eq!(
            p["values"],
            json!({"temperature_c": 25.06, "humidity": 50.55})
        );
        let text = p.to_string().to_lowercase();
        assert!(!text.contains("a5") && !text.contains("231d"), "{text}");
        let p = decode(
            &adv(0, [1, 2, 3, 4, 5, 6], false, &ad),
            37,
            &mut rx.labels,
            &rx.keys,
        );
        assert_eq!(p["values"], json!({"encrypted": true}));
        // Bad entries are refused without echoing them; settings without "keys" keep the keys.
        for bad in [
            json!({ "AB:CD": key }),
            json!({ "54:48:E6:8F:80:A5": "secret12" }),
        ] {
            let e = rx
                .set_settings(json!({ "keys": bad }))
                .unwrap_err()
                .to_string();
            assert!(!e.contains("AB:CD") && !e.contains("secret12"), "{e}");
        }
        rx.set_settings(json!({ "preset": "x" })).unwrap();
        assert_eq!(rx.keys.len(), 1);
        rx.set_settings(json!({ "keys": {} })).unwrap();
        assert_eq!(rx.settings(), json!({}));
    }

    /// An OS device UUID (longer than a block) is chained: every byte counts, and an address keeps its one-block ID.
    #[test]
    fn stable_id_of_long_ids() {
        let k = [7u8; 16];
        let uuid = b"6F1D2C3A-0B4E-4F5A-9C8D-7E6F5A4B3C2D";
        let a = stable_id(&k, uuid);
        assert_eq!((a.len(), a.clone()), (16, stable_id(&k, uuid)));
        assert_ne!(a, stable_id(&k, &uuid[..35]));
        assert_ne!(a, stable_id(&k, b"6F1D2C3A-0B4E-4F5A-9C8D-7E6F5A4B3C2E"));
        let mut block = [0u8; 16];
        block[..6].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(stable_id(&k, &[1, 2, 3, 4, 5, 6]), crate::hex(&crate::zwave_sec::ecb(&k, block)[..8]).to_lowercase());
    }

    /// A key entered on a row, by the row's stable ID: decrypts that device only and says so; a
    /// wrong one says it does not fit. No address, ID or key in the event or the settings.
    #[test]
    fn sensor_key_by_stable_id() {
        let ad = [
            18, 0x16, 0xD2, 0xFC, 0x41, 0xE4, 0x45, 0xF3, 0xC9, 0x96, 0x2B, 0x33, 0x22, 0x11, 0x00,
            0x6C, 0x7C, 0x45, 0x19,
        ];
        let air = [0xA5, 0x80, 0x8F, 0xE6, 0x48, 0x54];
        let salt = "00112233445566778899aabbccddeeff";
        let sid = stable_id(&super::salt(salt).unwrap(), &air);
        let run = |key: &str, addr: [u8; 6]| {
            let mut rx = Rx::new(4e6);
            rx.set_settings(json!({ "stable_salt": salt, "keys": { format!("sid:{}", sid.to_uppercase()): key } })).unwrap();
            assert_eq!(rx.settings(), json!({ "keys_set": 1 }));
            let mut out = ChannelOutput::default();
            rx.process(&crate::phy::synth::noisy(&iq(&bits(&adv(0, addr, false, &ad), 37), 4e6, 0.0), 2000, 0.1, 3), &mut out);
            out.events[0].payload.clone()
        };
        let p = run("231D39C1D7CC1AB1AEE224CD096DB932", air);
        assert_eq!((&p["values"], &p["decrypted"], &p["stable_id"]), (&json!({"temperature_c": 25.06, "humidity": 50.55}), &json!(true), &json!(sid)));
        let text = p.to_string().to_lowercase();
        assert!(!text.contains("a5808f") && !text.contains("231d"), "{text}");
        let p = run("00000000000000000000000000000000", air);
        assert_eq!((&p["values"], &p["key_error"]), (&json!({"encrypted": true}), &json!("the key does not fit")));
        // Another device with the same advert: no key, no status.
        let p = run("231D39C1D7CC1AB1AEE224CD096DB932", [1, 2, 3, 4, 5, 6]);
        assert!(p.get("key_error").is_none() && p.get("decrypted").is_none() && p["values"]["encrypted"] == true);
        // A bad ID is refused without echoing it.
        let e = Rx::new(4e6).set_settings(json!({ "keys": { "sid:0123": "231D39C1D7CC1AB1AEE224CD096DB932" } })).unwrap_err().to_string();
        assert!(!e.contains("0123") && !e.contains("231D"), "{e}");
    }

    /// With the install's salt, a sensor advert carries a stable hash of its address: the same for
    /// every receiver with that salt, another under another salt, never the address itself.
    #[test]
    fn stable_sensor_id() {
        let ad = [
            2, 0x01, 0x06, 12, 0x16, 0xD2, 0xFC, 0x40, 0x01, 0x4A, 0x02, 0x02, 0x07, 0x03, 0xB8,
            0x17,
        ];
        let bits = bits(&adv(0, [1, 2, 3, 4, 5, 6], false, &ad), 37);
        let run = |settings: Value| {
            let mut rx = Rx::new(4e6);
            rx.set_settings(settings).unwrap();
            let mut out = ChannelOutput::default();
            rx.process(
                &crate::phy::synth::noisy(&iq(&bits, 4e6, 0.0), 2000, 0.1, 3),
                &mut out,
            );
            out.events[0].payload["stable_id"].clone()
        };
        let a = run(json!({ "stable_salt": "00112233445566778899aabbccddeeff" }));
        let id = a.as_str().unwrap();
        assert_eq!(id.len(), 16);
        assert!(!id.contains("010203") && !id.contains("060504"));
        assert_eq!(
            run(json!({ "stable_salt": "00112233445566778899AABBCCDDEEFF" })),
            a
        );
        assert_ne!(
            run(json!({ "stable_salt": "ffeeddccbbaa99887766554433221100" })),
            a
        );
        assert!(run(json!({})).is_null());
        assert!(run(json!({ "stable_salt": "0011" })).is_null());
        // An advert that names nothing gets none.
        let plain = synth::bits(
            &adv(2, [1, 2, 3, 4, 5, 6], false, &[3, 0xFF, 0x34, 0x12]),
            38,
        );
        let mut rx = Rx::new(4e6);
        rx.set_settings(json!({ "stable_salt": "00112233445566778899aabbccddeeff" }))
            .unwrap();
        let mut out = ChannelOutput::default();
        rx.process(
            &crate::phy::synth::noisy(&iq(&plain, 4e6, 0.0), 2000, 0.1, 4),
            &mut out,
        );
        assert!(out.events[0].payload.get("stable_id").is_none());
        // A local name is enough (a phone, tag or watch without readings); every advert has its level.
        let mut out = ChannelOutput::default();
        rx.process(
            &crate::phy::synth::noisy(&iq(&bits_of_plain(), 4e6, 0.0), 2000, 0.1, 5),
            &mut out,
        );
        let p = &out.events[0].payload;
        assert_eq!(p["stable_id"].as_str().map(str::len), Some(16));
        let rssi = p["rssi_db"].as_f64().unwrap();
        assert!((-8.0..2.0).contains(&rssi), "{rssi}");
    }

    fn bits_of_plain() -> Vec<bool> {
        bits(
            &adv(
                2,
                [1, 2, 3, 4, 5, 6],
                false,
                &[8, 0x09, b'S', b'e', b'n', b's', b'o', b'r', b'7'],
            ),
            38,
        )
    }

    /// One advert on each channel, GFSK with noise and up to ±60 kHz offset.
    #[test]
    fn round_trip_each_channel() {
        let rate = 4e6;
        let ad = [8, 0x09, b'S', b'e', b'n', b's', b'o', b'r', b'7'];
        for (k, (ch, off)) in [(37, 60e3), (38, -45e3), (39, 0.0)].into_iter().enumerate() {
            let bits = bits(&adv(2, [1, 2, 3, 4, 5, 6], false, &ad), ch);
            let mut x = crate::phy::synth::noisy(&iq(&bits, rate, off), 2000, 0.3, k as u32 + 5);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(5000) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{:?}", out.events);
            let p = &out.events[0].payload;
            assert_eq!(
                (p["crc_ok"].as_bool(), p["channel"].as_u64()),
                (Some(true), Some(ch as u64))
            );
            assert_eq!(p["summary"], "ADV_NONCONN_IND · \"Sensor7\"");
        }
    }

    /// Extended adverts on each PHY: an ADV_EXT_IND at S=8 on channel 37 pointing to channel 12,
    /// AUX_ADV_INDs on LE 2M and at S=2 on secondary channels, and the coded encoder against a
    /// worked value.
    #[test]
    fn extended_adverts_on_each_phy() {
        // Coded 1 › 1100, then G0 = 1+D+D²+D³, G1 = 1+D²+D³ from the zero state: input 1, 0, 0, 0
        // gives the impulse responses 11, 10, 11, 11.
        let pairs: Vec<bool> = coded([true, false, false, false], 0, false).0;
        assert_eq!(pairs, [true, true, true, false, true, true, true, true]);
        assert_eq!(coded([true], 0, true).0, [true, true, false, false, true, true, false, false]);
        let rate = 4e6;
        let ad = [8, 0x09, b'S', b'e', b'n', b's', b'o', b'r', b'7'];
        let addr = [1, 2, 3, 4, 5, 6];
        let cases = [
            ("Coded S=8", 37, Some((12, 1)), "ADV_EXT_IND · › channel 12 2M · \"Sensor7\""),
            ("2M", 12, None, "AUX_ADV_IND · \"Sensor7\""),
            ("Coded S=2", 5, None, "AUX_ADV_IND · \"Sensor7\""),
        ];
        for (k, (phy, ch, aux, summary)) in cases.into_iter().enumerate() {
            let pdu = ext_adv(addr, true, aux, &ad);
            let sig = match phy {
                "2M" => iq_2m(&bits_2m(&pdu, ch), rate, -70e3),
                "Coded S=8" => iq(&coded_symbols(&pdu, ch, true), rate, 40e3),
                _ => iq(&coded_symbols(&pdu, ch, false), rate, -30e3),
            };
            let mut x = crate::phy::synth::noisy(&sig, 3000, 0.3, k as u32 + 21);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(5000) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{phy}: {:?}", out.events);
            let p = &out.events[0].payload;
            assert_eq!((p["phy"].as_str(), p["channel"].as_u64()), (Some(phy), Some(ch as u64)), "{p}");
            assert_eq!((p["summary"].as_str(), p["id"].as_str(), p["set"].as_u64()), (Some(summary), Some("device #1"), Some(3)));
        }
    }

    /// A Remote ID Basic ID advert over the air: `remote_id` from both receivers, `ble_adv` only from the general one.
    #[test]
    fn remote_id_advert() {
        use sdr_remoteid::{Message, ble_ad, encode};
        let rate = 4e6;
        let msg = encode(
            2,
            &Message::BasicId {
                id_type: 1,
                ua_type: 2,
                id: "1596F0000DEMO".into(),
            },
        );
        let bits = bits(&adv(2, [9, 8, 7, 6, 5, 4], true, &ble_ad(1, &msg)), 37);
        let x = crate::phy::synth::noisy(&iq(&bits, rate, 20e3), 2000, 0.2, 3);
        for (mut rx, kinds) in [(Rx::new(rate), 2), (Rx::remote_id(rate), 1)] {
            let mut out = ChannelOutput::default();
            rx.process(&x, &mut out);
            assert_eq!(out.events.len(), kinds, "{:?}", out.events);
            let r = &out
                .events
                .iter()
                .find(|e| e.kind == "remote_id")
                .unwrap()
                .payload;
            assert_eq!(
                (r["id"].as_str(), r["source"].as_str()),
                (Some("1596F0000DEMO"), Some("SDR"))
            );
            assert_eq!(r["device"], "device #1");
        }
    }
}
