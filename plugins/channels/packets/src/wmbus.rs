//! Wireless M-Bus (EN 13757-4, as profiled by OMS): utility meters sending to a collector.
//! - T1 and C1 share 868.95 MHz, 100 kchip/s 2-FSK and the sync chips `…0101 0000111101`
//!   (0x543D). C1 follows them with 0x54CD (frame format A) or 0x543D (format B), then NRZ bytes;
//!   T1 goes straight on in 3-out-of-6 code.
//! - S1 is 32.768 kchip/s Manchester on 868.3 MHz after the sync chips 000111011010010110; R2
//!   is the same at 4.8 kchip/s on 868.33 MHz (and its 60 kHz channels).
//! - F2 is 2.4 kchip/s NRZ on 433.82 MHz: preamble 01…, F6, then 8D (frame format A) or 72 (B).
//! - N (169.40–169.47 MHz, 12.5 kHz channels) has F2's header and framing as GFSK at 4.8 kbit/s
//!   (channels a, b, e, f), heard as "N", or at 2.4 kbit/s (channels c, d), which F2's receiver
//!   takes and reports as F2. Channel g (169.4375 MHz) is 4-GFSK at 9.6 ksym/s (19.2 kbit/s):
//!   preamble, F6 and the format byte on the outer frequencies (1 › +7.2 kHz, 0 › −7.2 kHz, as
//!   2-FSK), then two bits per symbol, the first sent first: 11 › +7.2, 10 › +2.4, 00 › −2.4 and
//!   01 › −7.2 kHz (Gray code). Its frames are "N" with `channel` "g".
//! - Itron / Sappel RADIAN walk-by meters share the F2 radio: after 4 low and 32 high chips, UART
//!   bytes (start bit, 8 bits LSB first, 2 stop bits): length, control, receiver and sender
//!   addresses (5 bytes each, in one variant each after a 00), a body holding a wired M-Bus
//!   telegram (68 L L 68 C A CI … sum 16), and a CRC-16/KERMIT over the rest, low byte first.
//!
//! Data link layer: L, C, M (manufacturer), A (ID, version, device type), CI, with a CRC-16 per
//! block. Above it (`app`): extended link layer, authentication layer, transport layer, records,
//! and decryption (security modes 5 and 7, link-layer AES-CTR) with keys the owner entered.
//!
//! Settings: `{"keys": {"<MAN> <ID>": "<32 hex digits>"}}`, the meter identity exactly as the
//! event's "id". `settings()` shows keys masked; a masked value given back keeps that meter's
//! key, `""` or `null` removes it, and settings without "keys" leave the keys as they are.

mod app;
mod crypto;
mod records;

pub use app::{Keys, decode, device_type, manufacturer};

use crate::phy::{Fsk, Grab, bits_of, manchester, word};
use crate::{bytes_msb, crc_failed};
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Map, Value, json};

pub const MIN_RATE: f64 = 400e3;
const TC_CHIP_RATE: f64 = 100e3;
pub(crate) const S_CHIP_RATE: f64 = 32.768e3;
const DEV: f64 = 50e3;
const R_CHIP_RATE: f64 = 4.8e3;
const R_DEV: f64 = 6e3;
const F_CHIP_RATE: f64 = 2.4e3;
const F_DEV: f64 = 5.5e3;
/// N channel g: symbol rate and outer deviation (inner ±2.4 kHz).
const G_BAUD: f64 = 9.6e3;
const G_DEV: f64 = 7.2e3;
/// Last 24 chips of the F header: preamble 01… then F6.
const F_SYNC: u64 = 0x55_55F6;
const F_FORMAT_A: u64 = 0x8D;
const F_FORMAT_B: u64 = 0x72;
/// RADIAN: 4 low chips, then 32 high ones before the first start bit.
const RADIAN_SYNC: u64 = 0x0_FFFF_FFFF;
/// Last 32 chips of the T/C header: preamble 01… then 0000111101.
const TC_SYNC: u64 = 0x5555_543D;
const C_FORMAT_A: u64 = 0x54CD;
const C_FORMAT_B: u64 = 0x543D;
/// Last 32 chips of the S header: preamble 01… then 000111011010010110.
pub(crate) const S_SYNC: u64 = 0b01010101010101_000111011010010110;

/// 3-out-of-6 code of each nibble (EN 13757-4 T mode).
const THREE_OF_SIX: [u8; 16] = [
    0x16, 0x0D, 0x0E, 0x0B, 0x1C, 0x19, 0x1A, 0x13, 0x2C, 0x25, 0x26, 0x23, 0x34, 0x31, 0x32, 0x29,
];

/// CRC-16/EN-13757: x^16+x^13+x^12+x^11+x^10+x^8+x^6+x^5+x^2+1 (0x3D65), initial 0, result inverted.
pub fn crc16(b: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16(b, 0x3D65, 0)
}

/// 12 chips › one byte (high nibble first); `None` for chips that are not a code word.
fn three_of_six(chips: &[bool]) -> Option<u8> {
    let nib = |c: &[bool]| {
        THREE_OF_SIX
            .iter()
            .position(|&v| v as u64 == word(c))
            .map(|n| n as u8)
    };
    Some(nib(&chips[..6])? << 4 | nib(&chips[6..12])?)
}

fn decode_3of6(chips: &[bool]) -> Option<Vec<u8>> {
    chips
        .as_chunks::<12>()
        .0
        .iter()
        .map(|c| three_of_six(c))
        .collect()
}

/// Bytes on air of a format A frame with length field `l` (CRCs after the first 10 bytes and
/// after every 16 bytes that follow).
fn len_a(l: usize) -> Option<usize> {
    (l >= 9).then(|| 12 + (l - 9) + 2 * (l - 9).div_ceil(16))
}

/// Strips and checks the block CRCs of a format A frame; `None` if any fails.
pub(crate) fn blocks_a(b: &[u8]) -> Option<Vec<u8>> {
    fn take(blk: &[u8]) -> Option<&[u8]> {
        let (d, c) = blk.split_at(blk.len() - 2);
        (crc16(d) == u16::from_be_bytes([c[0], c[1]])).then_some(d)
    }
    let mut out = take(b.get(..12)?)?.to_vec();
    for blk in b[12..].chunks(18) {
        if blk.len() < 3 {
            return None;
        }
        out.extend(take(blk)?);
    }
    Some(out)
}

/// Format B: L counts the CRCs. One CRC ends block 2 (at most 128 bytes from L); a longer frame
/// has a third block with its own CRC.
fn blocks_b(b: &[u8]) -> Option<Vec<u8>> {
    let n = b.len();
    let check = |d: &[u8], c: &[u8]| crc16(d) == u16::from_be_bytes([c[0], c[1]]);
    if n <= 128 {
        check(&b[..n - 2], &b[n - 2..]).then(|| b[..n - 2].to_vec())
    } else {
        (check(&b[..126], &b[126..128]) && check(&b[128..n - 2], &b[n - 2..]))
            .then(|| [&b[..126], &b[128..n - 2]].concat())
    }
}

/// T/C: symbols needed after the sync, 0 = not a frame.
fn need_tc(s: &[bool]) -> usize {
    if s.len() < 24 {
        return 24;
    }
    let l = word(&s[16..24]) as usize;
    match word(&s[..16]) {
        C_FORMAT_A => len_a(l).map_or(0, |n| 16 + 8 * n),
        C_FORMAT_B if l >= 12 => 16 + 8 * (l + 1),
        _ => match three_of_six(&s[..12]).map(|l| len_a(l as usize)) {
            Some(Some(n)) => 12 * n,
            _ => 0,
        },
    }
}

/// The two Manchester conventions: chips as they are, and inverted.
fn s_bits(chips: &[bool], inv: bool) -> Option<Vec<bool>> {
    let c: Vec<bool> = chips.iter().map(|&c| c ^ inv).collect();
    manchester(&c)
}

/// The convention under which the first block (12 bytes, 192 chips) passes its CRC.
fn s_convention(s: &[bool]) -> Option<bool> {
    [false, true]
        .into_iter()
        .find(|&inv| s_bits(&s[..192], inv).is_some_and(|b| blocks_a(&bytes_msb(&b)).is_some()))
}

pub(crate) fn need_s(s: &[bool]) -> usize {
    if s.len() < 192 {
        return 192;
    }
    s_convention(s)
        .and_then(|inv| len_a(word(&s_bits(&s[..16], inv)?) as usize))
        .map_or(0, |n| 16 * n)
}

/// F: symbols needed after the sync (0 = not a frame), as for C1 but with one format byte.
fn need_f(s: &[bool]) -> usize {
    if s.len() < 16 {
        return 16;
    }
    let l = word(&s[8..16]) as usize;
    match word(&s[..8]) {
        F_FORMAT_A => len_a(l).map_or(0, |n| 8 + 8 * n),
        F_FORMAT_B if l >= 12 => 8 + 8 * (l + 1),
        _ => 0,
    }
}

/// Tells N channel g's four frequencies apart after its sync. The receiver's levels follow the
/// 2-level preamble, whose alternating symbols lose some swing to the Gaussian filter, and its
/// threshold drifts on the sync's runs; so the format byte (always four symbols high and four
/// low, on the outer frequencies) sets the four levels afresh, and each data symbol nudges the
/// one it was taken for.
#[derive(Default)]
struct Levels4 {
    /// Symbols since the sync; the format byte's values; levels from lowest to highest.
    k: usize,
    format: Vec<f32>,
    lv: [f32; 4],
}

impl Levels4 {
    /// A symbol's bits: one (the outer frequency's) before the data, two in it.
    fn symbol(&mut self, v: f32, in_frame: bool) -> [bool; 2] {
        if !in_frame {
            self.k = 0;
            self.format.clear();
            return [v > 0.0, false];
        }
        self.k += 1;
        if self.k <= 8 {
            self.format.push(v);
            if self.k == 8 {
                let mean = |hi: bool| {
                    let x: Vec<f32> = self.format.iter().copied().filter(|&x| (x > 0.0) == hi).collect();
                    x.iter().sum::<f32>() / x.len().max(1) as f32
                };
                let (c, a) = ((mean(true) + mean(false)) / 2.0, (mean(true) - mean(false)) / 2.0);
                self.lv = [c - a, c - a / 3.0, c + a / 3.0, c + a];
            }
            return [v > 0.0, false];
        }
        let i = (0..4).min_by(|&a, &b| (v - self.lv[a]).abs().total_cmp(&(v - self.lv[b]).abs())).unwrap_or(0);
        self.lv[i] += 0.05 * (v - self.lv[i]);
        // From lowest: 01, 00, 10, 11.
        [i >= 2, i == 0 || i == 3]
    }
}

/// One UART 8N2 byte from 11 symbols: start 0, 8 data bits LSB first, two stop 1s.
fn uart(c: &[bool]) -> Option<u8> {
    (!c[0] && c[9] && c[10]).then(|| (1..9).rev().fold(0, |a, i| a << 1 | c[i] as u8))
}

/// RADIAN: idle 1s, then `length` UART bytes.
fn need_radian(s: &[bool]) -> usize {
    match s.iter().position(|&b| !b) {
        None if s.len() < 64 => s.len() + 1,
        None => 0,
        Some(k) if s.len() < k + 11 => k + 11,
        Some(k) => match uart(&s[k..k + 11]) {
            Some(l) if l >= 6 => k + 11 * l as usize,
            _ => 0,
        },
    }
}

pub struct Rx {
    tc: (Fsk, Grab),
    s: (Fsk, Grab),
    /// R2 and N at 4.8 kbit/s.
    r: (Fsk, Grab, Grab),
    /// F2 and RADIAN.
    f: (Fsk, Grab, Grab),
    /// N channel g. shortcut: its clock is not followed inside a frame; a meter 100 ppm off drifts
    /// 0.12 symbol over the longest frame; follow it from the decisions if long frames fail.
    g: (Fsk, Grab, Levels4),
    keys: Keys,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            tc: (
                Fsk::new(rate, 0.0, TC_CHIP_RATE, DEV),
                Grab::new(TC_SYNC, 32),
            ),
            s: (Fsk::new(rate, 0.0, S_CHIP_RATE, DEV), Grab::new(S_SYNC, 32)),
            r: (
                Fsk::new(rate, 0.0, R_CHIP_RATE, R_DEV),
                Grab::new(S_SYNC, 32),
                Grab::new(F_SYNC, 24),
            ),
            f: (
                Fsk::new(rate, 0.0, F_CHIP_RATE, F_DEV),
                Grab::new(F_SYNC, 24),
                Grab::new(RADIAN_SYNC, 36),
            ),
            g: (Fsk::new(rate, 0.0, G_BAUD, G_DEV).hold_clock_in_frames(), Grab::new(F_SYNC, 24), Levels4::default()),
            keys: Keys::new(),
        }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut events = Vec::new();
        let keys = &self.keys;
        let (fsk, grab) = &mut self.tc;
        fsk.process(iq, |c| {
            if let Some(f) = grab.push(c, need_tc) {
                events.push(frame_tc(&f, keys));
            }
            grab.busy()
        });
        let (fsk, grab) = &mut self.s;
        fsk.process(iq, |c| {
            if let Some(f) = grab.push(c, need_s) {
                events.extend(frame_s(&f, "S1", keys));
            }
            grab.busy()
        });
        let (fsk, grab, ng) = &mut self.r;
        fsk.process(iq, |c| {
            if let Some(f) = grab.push(c, need_s) {
                events.extend(frame_s(&f, "R2", keys));
            }
            if let Some(f) = ng.push(c, need_f) {
                events.push(frame_f(&f, "N", keys));
            }
            grab.busy() || ng.busy()
        });
        let (fsk, fg, rg) = &mut self.f;
        fsk.process(iq, |c| {
            if let Some(f) = fg.push(c, need_f) {
                events.push(frame_f(&f, "F2", keys));
            }
            if let Some(f) = rg.push(c, need_radian) {
                events.push(radian(&f));
            }
            fg.busy() || rg.busy()
        });
        let (fsk, grab, lv) = &mut self.g;
        fsk.process_soft(iq, |v| {
            let pair = lv.symbol(v, grab.busy());
            for &b in &pair[..1 + (lv.k > 8) as usize] {
                if let Some(f) = grab.push(b, need_f) {
                    let mut e = frame_f(&f, "N", keys);
                    e["channel"] = json!("g");
                    events.push(e);
                }
            }
            grab.busy()
        });
        out.events
            .extend(events.into_iter().map(|payload| PluginEvent {
                source: 0,
                kind: "wmbus".into(),
                payload,
            }));
    }

    fn settings(&self) -> Value {
        let keys: Map<String, Value> = self
            .keys
            .iter()
            .map(|(id, k)| (id.clone(), json!(mask(k))))
            .collect();
        json!({ "keys": keys })
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)?;
        let Some(keys) = v.get("keys") else {
            return Ok(());
        };
        let bad = |m: String| Error::InvalidArgument(m);
        let obj = keys
            .as_object()
            .ok_or_else(|| bad("\"keys\" must map \"<MAN> <ID>\" to 32 hex digits".into()))?;
        let mut new = Keys::new();
        for (id, k) in obj {
            let id = meter_id(id).ok_or_else(|| {
                bad(format!(
                    "\"{id}\" is not a meter identity like \"ABC 12345678\""
                ))
            })?;
            match k.as_str() {
                None if k.is_null() => {}
                Some("") => {}
                Some(s) if s.starts_with(MASK) => {
                    if let Some(&old) = self.keys.get(&id) {
                        new.insert(id, old);
                    }
                }
                // Never echo the key itself in the error.
                s => {
                    let key = s
                        .and_then(parse_key)
                        .ok_or_else(|| bad(format!("the key for {id} must be 32 hex digits")))?;
                    new.insert(id, key);
                }
            }
        }
        self.keys = new;
        Ok(())
    }
}

const MASK: &str = "••••";

/// A stored key as shown: masked but for its last 4 hex digits.
fn mask(k: &[u8; 16]) -> String {
    format!("{MASK} {MASK} {:02X}{:02X}", k[14], k[15])
}

/// 32 hex digits; spaces, ':' and '-' are ignored, anything else is refused.
pub(crate) fn parse_key(s: &str) -> Option<[u8; 16]> {
    let d: Vec<u8> = s
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ':' | '-'))
        .map(|c| c.to_digit(16).map(|v| v as u8))
        .collect::<Option<_>>()?;
    (d.len() == 32).then(|| std::array::from_fn(|i| d[2 * i] << 4 | d[2 * i + 1]))
}

/// "abc 20261213" › "ABC 20261213": three letters and 8 hex digits, as in the event's "id".
fn meter_id(s: &str) -> Option<String> {
    let mut p = s.split_whitespace();
    let (m, n) = (p.next()?, p.next()?);
    (p.next().is_none()
        && m.len() == 3
        && m.chars().all(|c| c.is_ascii_alphabetic())
        && n.len() == 8
        && n.chars().all(|c| c.is_ascii_hexdigit()))
    .then(|| format!("{} {}", m.to_ascii_uppercase(), n.to_ascii_uppercase()))
}

fn frame_tc(s: &[bool], keys: &Keys) -> Value {
    let (mode, data) = match word(&s[..16]) {
        C_FORMAT_A => ("C1", blocks_a(&bytes_msb(&s[16..]))),
        C_FORMAT_B => ("C1", blocks_b(&bytes_msb(&s[16..]))),
        _ => ("T1", decode_3of6(s).and_then(|b| blocks_a(&b))),
    };
    data.map_or_else(
        || crc_failed(&format!("wM-Bus {mode}")),
        |d| with_frame(decode(&d, mode, keys), &d),
    )
}

/// S/R frame bytes as on air (block CRCs still in), in the Manchester convention whose first
/// block passes its CRC.
pub(crate) fn s_raw(s: &[bool]) -> Option<Vec<u8>> {
    s_convention(s).and_then(|inv| Some(bytes_msb(&s_bits(s, inv)?)))
}

/// KNX RF 1.1 shares the S1 radio and block layout; its C field 0x44 and Esc 0xFF (no
/// manufacturer code ends in 0xFF) mark it. The `homeauto` channel decodes it.
pub(crate) fn is_knx(raw: &[u8]) -> bool {
    raw.len() > 2 && raw[1] == 0x44 && raw[2] == 0xFF
}

fn frame_s(s: &[bool], mode: &str, keys: &Keys) -> Option<Value> {
    let raw = s_raw(s);
    if raw.as_deref().is_some_and(is_knx) {
        return None;
    }
    Some(raw.and_then(|r| blocks_a(&r)).map_or_else(
        || crc_failed(&format!("wM-Bus {mode}")),
        |d| with_frame(decode(&d, mode, keys), &d),
    ))
}

fn frame_f(s: &[bool], mode: &str, keys: &Keys) -> Value {
    let b = bytes_msb(&s[8..]);
    let data = if word(&s[..8]) == F_FORMAT_A {
        blocks_a(&b)
    } else {
        blocks_b(&b)
    };
    data.map_or_else(
        || crc_failed(&format!("wM-Bus {mode}")),
        |d| with_frame(decode(&d, mode, keys), &d),
    )
}

/// A RADIAN frame: addresses, control, and the records of the wired M-Bus telegram in its body
/// (CI 0x72, 0x7A or 0x78; with an encryption mode set in its configuration word, `encrypted` only).
fn radian(s: &[bool]) -> Value {
    let k = s.iter().position(|&b| !b).unwrap_or(0);
    let b: Vec<u8> = s[k..].as_chunks::<11>().0.iter().map_while(|c| uart(c)).collect();
    let n = b.len();
    if n < 14
        || n != b[0] as usize
        || sdr_dsp::crc::crc16_lsb(&b[..n - 2], 0x8408, 0)
            != u16::from_le_bytes([b[n - 2], b[n - 1]])
    {
        return crc_failed("RADIAN");
    }
    let (a, sp, body) = if n >= 18 && b[2] == 0 && b[8] == 0 && b[14] == 0 {
        (3, 1, 15)
    } else {
        (2, 0, 12)
    };
    let body = &b[body.min(n - 2)..n - 2];
    // The wired telegram: C, A, CI and its data, found by its length, sum and stop byte.
    let wired = (0..body.len()).find_map(|i| {
        let l = *body.get(i + 1)? as usize;
        let t = body.get(i + 4..i + 4 + l)?;
        let ok = body[i] == 0x68
            && body[i + 2] == l as u8
            && body[i + 3] == 0x68
            && body.get(i + 4 + l..i + 6 + l)
                == Some(&[t.iter().fold(0u8, |x, &y| x.wrapping_add(y)), 0x16][..]);
        (ok && l >= 3).then_some(t)
    });
    let control = match b[1] {
        0x06 => "ack",
        0x10 => "request",
        0x11 => "response",
        _ => "other",
    };
    let mut summary = vec![format!("RADIAN {control}")];
    let mut ev = json!({
        "protocol": "RADIAN",
        "crc_ok": true,
        "id": crate::hex(&b[a + 5 + sp..a + 10 + sp]),
        "receiver": crate::hex(&b[a..a + 5]),
        "control": b[1],
        "body": crate::hex(body),
        "frame_hex": crate::hex(&b),
    });
    if let Some(t) = wired {
        // Header after CI, and where its configuration word sits.
        let hdr = match t[2] {
            0x72 => Some((12, Some(13))),
            0x7A => Some((4, Some(5))),
            0x78 => Some((0, None)),
            _ => None,
        };
        let mode = hdr
            .and_then(|(_, cw)| t.get(cw? + 1))
            .map_or(0, |&x| x & 0x1F);
        ev["ci"] = json!(t[2]);
        if mode != 0 {
            ev["encrypted"] = json!(true);
            summary.push(format!("encrypted (mode {mode})"));
        } else if let Some(d) = hdr.and_then(|(h, _)| t.get(3 + h..)) {
            let recs = records::walk(d).records;
            summary.extend(app::headline(&recs));
            ev["records"] = json!(recs);
        }
    }
    ev["summary"] = json!(summary.join(" · "));
    ev
}

/// Adds the frame as received (still encrypted if it was), for the bit view.
fn with_frame(mut p: Value, d: &[u8]) -> Value {
    p["frame_hex"] = crate::hex(d).into();
    p
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::phy::synth as phy;

    /// Data link header + CI 0x7A (short transport layer, ACC 1) + `records`. With `enc_mode`
    /// set, the config field says that mode and `records.len() / 16` encrypted blocks.
    pub fn frame(
        m: &str,
        id: u32,
        version: u8,
        dev_type: u8,
        enc_mode: u8,
        records: &[u8],
    ) -> Vec<u8> {
        let mc = m.bytes().fold(0u16, |a, c| (a << 5) | (c - 64) as u16);
        let mut d = vec![0, 0x44];
        d.extend(mc.to_le_bytes());
        let bcd: u32 = (0..8).map(|k| ((id / 10u32.pow(k)) % 10) << (4 * k)).sum();
        d.extend(bcd.to_le_bytes());
        let blocks = if enc_mode == 0 {
            0
        } else {
            (records.len() / 16).min(15) as u8
        };
        d.extend([
            version,
            dev_type,
            0x7A,
            0x01,
            0x00,
            blocks << 4,
            enc_mode & 0x1F,
        ]);
        d.extend(records);
        d[0] = (d.len() - 1) as u8;
        d
    }

    /// `frame` in security mode 5: `records` behind 2F 2F, filled with 2F to whole blocks and
    /// encrypted (AES-CBC, IV from the address and ACC 1) with `key`.
    pub fn frame_mode5(
        m: &str,
        id: u32,
        version: u8,
        dev_type: u8,
        key: &[u8; 16],
        records: &[u8],
    ) -> Vec<u8> {
        let mut p = vec![0x2F, 0x2F];
        p.extend(records);
        p.resize(p.len().next_multiple_of(16), 0x2F);
        let mut d = frame(m, id, version, dev_type, 5, &p);
        let mut iv = [0x01; 16];
        iv[..8].copy_from_slice(&d[2..10]);
        let ct = crypto::cbc_encrypt(key, iv, &p);
        d[15..].copy_from_slice(&ct);
        d
    }

    /// Format A on air: CRC after the first 10 bytes and after each 16 that follow.
    pub fn format_a(d: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for blk in std::iter::once(&d[..10]).chain(d[10..].chunks(16)) {
            out.extend(blk);
            out.extend(crc16(blk).to_be_bytes());
        }
        out
    }

    /// Format B on air (frames up to 125 data bytes): L counts the CRC, which ends the frame.
    pub fn format_b(d: &[u8]) -> Vec<u8> {
        let mut out = d.to_vec();
        out[0] += 2;
        let c = crc16(&out);
        out.extend(c.to_be_bytes());
        out
    }

    fn preamble(pairs: usize) -> impl Iterator<Item = bool> {
        (0..pairs).flat_map(|_| [false, true])
    }

    /// T1 chips: preamble, 0000111101, 3-out-of-6 bytes, postamble.
    pub fn t_chips(d: &[u8]) -> Vec<bool> {
        preamble(24)
            .chain(bits_of(0b0000111101, 10))
            .chain(format_a(d).into_iter().flat_map(|b| {
                bits_of(THREE_OF_SIX[(b >> 4) as usize] as u64, 6)
                    .chain(bits_of(THREE_OF_SIX[(b & 15) as usize] as u64, 6))
            }))
            .chain(preamble(2))
            .collect()
    }

    /// C1 chips: preamble, 0x543D, 0x54CD (A) or 0x543D (B), NRZ bytes.
    pub fn c_chips(d: &[u8], format_b_: bool) -> Vec<bool> {
        let (second, body) = if format_b_ {
            (C_FORMAT_B, format_b(d))
        } else {
            (C_FORMAT_A, format_a(d))
        };
        preamble(16)
            .chain(bits_of(0b0000111101, 10))
            .chain(bits_of(second, 16))
            .chain(body.into_iter().flat_map(|b| bits_of(b as u64, 8)))
            .chain(preamble(2))
            .collect()
    }

    /// S1 chips: preamble, 000111011010010110, Manchester bytes (1 › 10, or 01 when `inverted`).
    pub fn s_chips(d: &[u8], inverted: bool) -> Vec<bool> {
        let data = phy::manchester(format_a(d).into_iter().flat_map(|b| bits_of(b as u64, 8)));
        preamble(40)
            .chain(bits_of(0b000111011010010110, 18))
            .chain(data.into_iter().map(|c| c ^ inverted))
            .chain(preamble(2))
            .collect()
    }

    /// F2 chips: preamble, F6, 8D (A) or 72 (B), NRZ bytes.
    pub fn f_chips(d: &[u8], format_b_: bool) -> Vec<bool> {
        let (second, body) = if format_b_ {
            (F_FORMAT_B, format_b(d))
        } else {
            (F_FORMAT_A, format_a(d))
        };
        preamble(16)
            .chain(bits_of(0xF6, 8))
            .chain(bits_of(second, 8))
            .chain(body.into_iter().flat_map(|b| bits_of(b as u64, 8)))
            .chain(preamble(2))
            .collect()
    }

    /// Frequency track (Hz) at `rate` of `f_chips` sent on N channel g: preamble, F6 and the
    /// format byte on the outer frequencies, then the bytes two bits per 4-GFSK symbol.
    pub fn g_freq(chips: &[bool], rate: f64) -> Vec<f32> {
        let (head, body) = chips.split_at(32 + 16);
        let levels: Vec<f64> = head
            .iter()
            .map(|&b| if b { 1.0 } else { -1.0 })
            .chain(body[..body.len() - 4].as_chunks::<2>().0.iter().map(|p| match p {
                [true, true] => 1.0,
                [true, false] => 1.0 / 3.0,
                [false, false] => -1.0 / 3.0,
                [false, true] => -1.0,
            }))
            .chain([-1.0, 1.0, -1.0, 1.0])
            .collect();
        phy::fsk_levels(&levels, G_BAUD, rate, G_DEV, Some(0.5))
    }

    /// RADIAN chips: preamble, 4 low and 32 high chips, `frame` (length byte to CRC) in UART 8N2.
    pub fn radian_chips(frame: &[u8]) -> Vec<bool> {
        preamble(20)
            .chain(bits_of(RADIAN_SYNC, 36))
            .chain(frame.iter().flat_map(|&b| {
                std::iter::once(false)
                    .chain((0..8).map(move |i| b >> i & 1 == 1))
                    .chain([true, true])
            }))
            .chain([true; 8])
            .collect()
    }

    /// Frequency track (Hz) of T1/C1 (100 kchip/s) or S1 (32.768 kchip/s) chips at `rate`.
    pub fn freq(chips: &[bool], s_mode: bool, rate: f64) -> Vec<f32> {
        phy::fsk(
            chips,
            if s_mode { S_CHIP_RATE } else { TC_CHIP_RATE },
            rate,
            DEV,
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::phy::synth::{iq, noisy};

    /// Energy 12345 Wh (int32), volume 123.456 m³ (8-digit BCD, 1 l), flow temperature 55.3 °C,
    /// a due-date value (storage 1, kept but not in the summary).
    const RECORDS: [u8; 22] = [
        0x04, 0x03, 0x39, 0x30, 0x00, 0x00, 0x0C, 0x13, 0x56, 0x34, 0x12, 0x00, 0x02, 0x5A, 0x29,
        0x02, 0x44, 0x13, 1, 0, 0, 0,
    ];

    #[test]
    fn check_values() {
        // CRC-16/EN-13757 check value for "123456789".
        assert_eq!(crc16(b"123456789"), 0xC2B7);
        // Each code word has three ones, and all 16 differ.
        assert!(THREE_OF_SIX.iter().all(|c| c.count_ones() == 3));
        let mut s = THREE_OF_SIX.to_vec();
        s.dedup();
        assert_eq!(s.len(), 16);
        assert_eq!(manufacturer(0x2C2D), "KAM");
        assert_eq!(len_a(9), Some(12));
        assert_eq!(len_a(10), Some(15));
        assert_eq!(len_a(25), Some(30));
        assert_eq!(len_a(26), Some(33));
    }

    #[test]
    fn records_and_header() {
        let mut r = RECORDS.to_vec();
        r.extend([0x0F, 1, 2, 3]);
        let d = frame("KAM", 12345678, 0x1B, 0x07, 0, &r);
        let none = Keys::new();
        let p = decode(&d, "T1", &none);
        assert_eq!(
            (p["manufacturer"].as_str(), p["meter_id"].as_str()),
            (Some("KAM"), Some("12345678"))
        );
        assert_eq!(p["device_type"], "Water meter");
        let texts: Vec<&str> = p["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            texts,
            [
                "Energy 12.345 kWh",
                "Volume 123.456 m³",
                "Flow temperature 55.3 °C",
                "Volume 0.001 m³ (due date)"
            ]
        );
        assert_eq!(
            p["summary"],
            "Water meter · Energy 12.345 kWh · Volume 123.456 m³ · Flow temperature 55.3 °C"
        );
        assert_eq!(p["manufacturer_data"], "010203");

        let p = decode(&frame("KAM", 1, 1, 0x04, 5, &[0xAA; 16]), "C1", &none);
        assert_eq!(
            (p["encrypted"].as_bool(), p["summary"].as_str()),
            (
                Some(true),
                Some("Heat meter · encrypted (mode 5) · add key")
            )
        );

        // The synthetic mode 5 frame decrypts with its key, and only with it.
        let key = *b"0123456789abcdef";
        let d5 = frame_mode5("KAM", 7, 1, 0x04, &key, &RECORDS);
        let p = decode(&d5, "C1", &Keys::from([("KAM 00000007".to_string(), key)]));
        assert_eq!(p["decrypted"], true);
        assert_eq!(p["records"].as_array().map(Vec::len), Some(4));
        // Both forms are kept: the plaintext as "data", the bytes as heard as "encrypted_data".
        let (data, enc) = (
            p["data"].as_str().unwrap_or(""),
            p["encrypted_data"].as_str().unwrap_or(""),
        );
        assert!(!enc.is_empty() && data != enc, "{data} / {enc}");
        let p = decode(
            &d5,
            "C1",
            &Keys::from([("KAM 00000007".to_string(), [0; 16])]),
        );
        assert_eq!(p["key_error"], "key does not fit");

        // Short extended link layer, then a maker's own CI: said so, bytes shown.
        let mut d2 = frame("DME", 75893112, 0x76, 0x07, 0, &[]);
        d2.truncate(10);
        d2.extend([0x8C, 0x20, 0x55, 0xA1, 0x01, 0x02, 0x03]);
        let p = decode(&d2, "T1", &none);
        assert_eq!(
            (
                p["app_ci"].as_u64(),
                p["data"].as_str(),
                p["summary"].as_str()
            ),
            (
                Some(0xA1),
                Some("010203"),
                Some("Water meter · maker's own data format (CI 0xA1)")
            )
        );

        // The water meter heard on the air: ELL, AFL (0x90, 15 bytes), then 0x7A with security
        // mode 7: encrypted, not "unknown CI 0x90".
        let mut d3 = frame("DME", 75893112, 0x76, 0x07, 0, &[]);
        d3.truncate(10);
        d3.extend([
            0x8C, 0x20, 0x25, 0x90, 0x0F, 0x00, 0x2C, 0x25, 0xA7, 0x3E, 0x1E, 0x00,
        ]);
        d3.extend([
            0x42, 0x5D, 0xD8, 0x00, 0x1E, 0xD1, 0x4D, 0x47, 0x7A, 0x25, 0x00, 0x41, 0x07, 0x10,
        ]);
        d3.extend([0x4B; 64]);
        let p = decode(&d3, "T1", &none);
        assert_eq!(
            (p["app_ci"].as_u64(), p["encrypted"].as_bool()),
            (Some(0x7A), Some(true))
        );
        assert_eq!(p["summary"], "Water meter · encrypted (mode 7) · add key");

        // A flipped bit in any block fails that block's CRC.
        let mut a = format_a(&d);
        assert!(blocks_a(&a).is_some_and(|x| x == d));
        a[20] ^= 0x10;
        assert!(blocks_a(&a).is_none());
        assert_eq!(
            blocks_b(&format_b(&d)).map(|mut x| {
                x[0] -= 2;
                x
            }),
            Some(d)
        );
    }

    /// Golden: a real on-air T1 link-layer frame from the wmbusmeters project's reference
    /// telegrams (GPLv3, simulations/simulation_izars.txt — a Diehl/IZAR water meter). Our parse
    /// of the meter's identity must match wmbusmeters'. Diehl wraps the reading in its own
    /// scrambled payload (CI 0xA2), which we leave to the owner as maker's-own data rather than
    /// implement, so only the standard link-layer fields are the golden here.
    #[test]
    fn golden_wmbusmeters_izar() {
        let telegram = [
            0x19, 0x44, 0x30, 0x4C, 0x72, 0x24, 0x24, 0x21, 0xD4, 0x01, 0xA2, 0x01, 0x3D, 0x40,
            0x13, 0xDD, 0x8B, 0x46, 0xA4, 0x99, 0x9C, 0x12, 0x93, 0xE5, 0x82, 0xCC,
        ];
        let p = decode(&telegram, "T1", &Keys::new());
        assert_eq!(
            (p["manufacturer"].as_str(), p["meter_id"].as_str(), p["app_ci"].as_u64()),
            (Some("SAP"), Some("21242472"), Some(0xA2)),
        );
    }

    /// T1, C1 (A and B) and S1 (both Manchester conventions, inverted FSK) with noise and offset.
    #[test]
    fn round_trip_all_modes() {
        let rate = 409.6e3;
        let d = frame("ELS", 87654321, 0x33, 0x03, 0, &RECORDS);
        let cases = [
            (t_chips(&d), false, "wM-Bus T1", 15e3),
            (c_chips(&d, false), false, "wM-Bus C1", -12e3),
            (c_chips(&d, true), false, "wM-Bus C1", 5e3),
            (s_chips(&d, false), true, "wM-Bus S1", 10e3),
            (
                s_chips(&d, true).iter().map(|c| !c).collect(),
                true,
                "wM-Bus S1",
                -8e3,
            ),
        ];
        for (k, (chips, s, proto, off)) in cases.into_iter().enumerate() {
            let mut x = noisy(
                &iq(&freq(&chips, s, rate), rate, off),
                4000,
                0.3,
                k as u32 + 1,
            );
            let mut ch = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(3000) {
                ch.process(c, &mut out);
            }
            let ok: Vec<&Value> = out
                .events
                .iter()
                .map(|e| &e.payload)
                .filter(|p| p["crc_ok"] == true)
                .collect();
            assert_eq!(ok.len(), 1, "case {k}: {:?}", out.events);
            assert_eq!(
                (ok[0]["protocol"].as_str(), ok[0]["id"].as_str()),
                (Some(proto), Some("ELS 87654321")),
                "case {k}"
            );
            assert_eq!(ok[0]["records"].as_array().map(Vec::len), Some(4));
        }
    }

    /// R2 (S framing at 4.8 kchip/s), F2 in both frame formats, N at 4.8 kbit/s, and a RADIAN frame wrapping a
    /// wired M-Bus telegram, through the receiver with noise and offset.
    #[test]
    fn round_trip_r2_f2_radian() {
        use crate::phy::synth::fsk;
        let rate = 409.6e3;
        let d = frame("ELS", 87654321, 0x33, 0x03, 0, &RECORDS);
        let mut wired = vec![
            0x08, 0x05, 0x72, 0x78, 0x56, 0x34, 0x12, 0x93, 0x15, 0x01, 0x07, 0x2A, 0x00, 0x00,
            0x00,
        ];
        wired.extend(RECORDS);
        let mut body = vec![
            0x01,
            0x02,
            0x03,
            0x04,
            0x68,
            wired.len() as u8,
            wired.len() as u8,
            0x68,
        ];
        body.extend(&wired);
        body.push(wired.iter().fold(0u8, |a, &x| a.wrapping_add(x)));
        body.push(0x16);
        let mut rad = vec![0, 0x11, 1, 2, 3, 4, 5, 0x10, 0x20, 0x30, 0x40, 0x50];
        rad.extend(&body);
        rad[0] = (rad.len() + 2) as u8;
        rad.extend(sdr_dsp::crc::crc16_lsb(&rad, 0x8408, 0).to_le_bytes());
        let cases = [
            (
                fsk(&s_chips(&d, false), R_CHIP_RATE, rate, R_DEV, None),
                "wM-Bus R2",
                3e3,
            ),
            (
                fsk(&f_chips(&d, false), F_CHIP_RATE, rate, F_DEV, None),
                "wM-Bus F2",
                -2e3,
            ),
            (
                fsk(&f_chips(&d, true), F_CHIP_RATE, rate, F_DEV, None)
                    .iter()
                    .map(|f| -f)
                    .collect(),
                "wM-Bus F2",
                1e3,
            ),
            (
                fsk(&radian_chips(&rad), F_CHIP_RATE, rate, F_DEV, None),
                "RADIAN",
                2e3,
            ),
            // N at 4.8 kbit/s: GFSK, ±2.4 kHz.
            (
                fsk(&f_chips(&d, true), R_CHIP_RATE, rate, 2.4e3, Some(0.5)),
                "wM-Bus N",
                1.5e3,
            ),
        ];
        for (k, (track, proto, off)) in cases.into_iter().enumerate() {
            let mut x = noisy(&iq(&track, rate, off), 4000, 0.3, k as u32 + 7);
            let mut ch = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(3000) {
                ch.process(c, &mut out);
            }
            let ok: Vec<&Value> = out
                .events
                .iter()
                .map(|e| &e.payload)
                .filter(|p| p["crc_ok"] == true)
                .collect();
            assert_eq!(ok.len(), 1, "case {k}: {:?}", out.events);
            assert_eq!(ok[0]["protocol"].as_str(), Some(proto), "case {k}");
            assert_eq!(
                ok[0]["records"].as_array().map(Vec::len),
                Some(4),
                "case {k}"
            );
            if proto == "RADIAN" {
                assert_eq!(
                    (ok[0]["id"].as_str(), ok[0]["receiver"].as_str()),
                    (Some("1020304050"), Some("0102030405"))
                );
                assert!(
                    ok[0]["summary"]
                        .as_str()
                        .unwrap()
                        .contains("Volume 123.456 m³"),
                    "{}",
                    ok[0]["summary"]
                );
            } else {
                assert_eq!(ok[0]["id"].as_str(), Some("ELS 87654321"), "case {k}");
            }
        }
        // A flipped bit in an N frame fails its block CRC.
        let mut c = f_chips(&d, false);
        c[60] ^= true;
        let mut ch = Rx::new(rate);
        let mut out = ChannelOutput::default();
        ch.process(&iq(&fsk(&c, R_CHIP_RATE, rate, 2.4e3, Some(0.5)), rate, 0.0), &mut out);
        assert_eq!(out.events.iter().map(|e| (e.payload["protocol"].as_str(), e.payload["crc_ok"].as_bool())).collect::<Vec<_>>(), [(Some("wM-Bus N"), Some(false))]);
        // A flipped bit fails the RADIAN CRC.
        let mut bad = rad.clone();
        bad[20] ^= 4;
        let s: Vec<bool> = radian_chips(&bad)[40 + 36..].to_vec();
        assert_eq!(radian(&s[..need_radian(&s)])["crc_ok"], false);
    }

    /// N channel g (4-GFSK) in both frame formats, with noise and offset; a flipped bit fails its CRC.
    #[test]
    fn round_trip_n_channel_g() {
        let rate = 409.6e3;
        let d = frame("ELS", 87654321, 0x33, 0x03, 0, &RECORDS);
        let run = |chips: &[bool], off: f64| {
            let mut x = noisy(&iq(&g_freq(chips, rate), rate, off), 4000, 0.2, 3);
            let mut ch = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks_mut(3000) {
                ch.process(c, &mut out);
            }
            out.events.into_iter().map(|e| e.payload).collect::<Vec<_>>()
        };
        for (fb, off) in [(false, 1.5e3), (true, -2e3)] {
            let ev = run(&f_chips(&d, fb), off);
            assert_eq!(ev.len(), 1, "{ev:?}");
            assert_eq!((ev[0]["protocol"].as_str(), ev[0]["channel"].as_str()), (Some("wM-Bus N"), Some("g")));
            assert_eq!((ev[0]["id"].as_str(), ev[0]["records"].as_array().map(Vec::len)), (Some("ELS 87654321"), Some(4)));
        }
        let mut c = f_chips(&d, false);
        c[100] ^= true;
        let ev = run(&c, 0.0);
        assert_eq!(ev.iter().map(|p| (p["channel"].as_str(), p["crc_ok"].as_bool())).collect::<Vec<_>>(), [(Some("g"), Some(false))]);
    }

    /// Keys: strict hex, never echoed, masked in settings(), kept when given back masked.
    #[test]
    fn key_settings() {
        let mut rx = Rx::new(400e3);
        let secret = "4B1C9E30A277D50861F32D94C05AE817";
        rx.set_settings(json!({ "keys": { "abc 20261213": "4B 1C 9E 30 A2 77 D5 08 61-F3:2D 94 C0 5A E8 17" } })).unwrap();
        let s = rx.settings();
        assert_eq!(s, json!({ "keys": { "ABC 20261213": "•••• •••• E817" } }));
        assert!(!s.to_string().contains(&secret[..28]));
        // Given back masked: the key stays; other settings leave keys alone.
        rx.set_settings(s.clone()).unwrap();
        rx.set_settings(json!({ "preset": "T1" })).unwrap();
        assert_eq!(rx.keys["ABC 20261213"][0], 0x4B);
        // Bad input is refused without echoing it, and changes nothing.
        for bad in [
            json!("4B1C"),
            json!(format!("{secret}00")),
            json!("ZZ1C9E30A277D50861F32D94C05AE817"),
            json!(5),
        ] {
            let e = rx
                .set_settings(json!({ "keys": { "ABC 20261213": bad } }))
                .unwrap_err()
                .to_string();
            assert!(!e.contains("4B1C") && !e.contains("ZZ1C"), "{e}");
        }
        assert!(
            rx.set_settings(json!({ "keys": { "ABC 2026": secret } }))
                .is_err()
        );
        assert_eq!(rx.keys.len(), 1);
        rx.set_settings(json!({ "keys": { "ABC 20261213": "" } }))
            .unwrap();
        assert!(rx.keys.is_empty());
    }
}
