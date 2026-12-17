//! Wireless M-Bus (EN 13757-4, as profiled by OMS): utility meters sending to a collector.
//! - T1 and C1 share 868.95 MHz, 100 kchip/s 2-FSK and the sync chips `…0101 0000111101`
//!   (0x543D). C1 follows them with 0x54CD (frame format A) or 0x543D (format B), then NRZ bytes;
//!   T1 goes straight on in 3-out-of-6 code.
//! - S1 is 32.768 kchip/s Manchester on 868.3 MHz after the sync chips 000111011010010110.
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
const S_CHIP_RATE: f64 = 32.768e3;
const DEV: f64 = 50e3;
/// Last 32 chips of the T/C header: preamble 01… then 0000111101.
const TC_SYNC: u64 = 0x5555_543D;
const C_FORMAT_A: u64 = 0x54CD;
const C_FORMAT_B: u64 = 0x543D;
/// Last 32 chips of the S header: preamble 01… then 000111011010010110.
const S_SYNC: u64 = 0b01010101010101_000111011010010110;

/// 3-out-of-6 code of each nibble (EN 13757-4 T mode).
const THREE_OF_SIX: [u8; 16] = [
    0x16, 0x0D, 0x0E, 0x0B, 0x1C, 0x19, 0x1A, 0x13, 0x2C, 0x25, 0x26, 0x23, 0x34, 0x31, 0x32, 0x29,
];

/// CRC-16/EN-13757: x^16+x^13+x^12+x^11+x^10+x^8+x^6+x^5+x^2+1 (0x3D65), initial 0, result inverted.
pub fn crc16(b: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &x in b {
        crc ^= (x as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x3D65
            } else {
                crc << 1
            };
        }
    }
    !crc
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
fn blocks_a(b: &[u8]) -> Option<Vec<u8>> {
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

fn need_s(s: &[bool]) -> usize {
    if s.len() < 192 {
        return 192;
    }
    s_convention(s)
        .and_then(|inv| len_a(word(&s_bits(&s[..16], inv)?) as usize))
        .map_or(0, |n| 16 * n)
}

pub struct Rx {
    tc: (Fsk, Grab),
    s: (Fsk, Grab),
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
                events.push(frame_s(&f, keys));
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
fn parse_key(s: &str) -> Option<[u8; 16]> {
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
    data.map_or_else(|| crc_failed(&format!("wM-Bus {mode}")), |d| with_frame(decode(&d, mode, keys), &d))
}

fn frame_s(s: &[bool], keys: &Keys) -> Value {
    s_convention(s)
        .and_then(|inv| blocks_a(&bytes_msb(&s_bits(s, inv)?)))
        .map_or_else(|| crc_failed("wM-Bus S1"), |d| with_frame(decode(&d, "S1", keys), &d))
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
        let (data, enc) = (p["data"].as_str().unwrap_or(""), p["encrypted_data"].as_str().unwrap_or(""));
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
