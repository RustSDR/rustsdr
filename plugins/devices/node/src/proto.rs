//! Node wire format, version 1 (spec: docs/specs/node-protocol.md). Shared by this client and the
//! `rustsdr-node` server. Every message is a frame: `[kind u8][len u32 LE][payload]`.

use sdr_core::{Complex32, DeviceInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

pub const VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 7373;
/// mDNS service type the nodes announce.
pub const SERVICE: &str = "_rustsdr._tcp.local.";

/// Server → client, first frame: [`Hello`].
pub const HELLO: u8 = 1;
/// Client → server: [`Auth`].
pub const AUTH: u8 = 2;
/// Client → server: [`Cmd`].
pub const CMD: u8 = 3;
/// Server → client: [`Reply`], one per AUTH or CMD.
pub const REPLY: u8 = 4;
/// Server → client: samples, see [`encode_iq`].
pub const IQ: u8 = 5;
/// Server → client, every 2 s: [`Status`].
pub const STATUS: u8 = 6;
/// Node → client on a feed connection: one decoded message ([`Decoded`]).
pub const EVENT: u8 = 7;
/// The `Auth::device` that asks for the feed of decoders running on the node instead of a radio.
pub const FEED: &str = "@decoded";

const MAX_FRAME: usize = 16 << 20;

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&head)?;
    w.write_all(payload)
}

pub fn write_json(w: &mut impl Write, kind: u8, v: &impl Serialize) -> io::Result<()> {
    write_frame(w, kind, &serde_json::to_vec(v).expect("serializable"))
}

pub fn read_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    read_frame_max(r, MAX_FRAME)
}

/// Like [`read_frame`], refusing payloads over `max` bytes (e.g. AUTH before the peer is known).
pub fn read_frame_max(r: &mut impl Read, max: usize) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_le_bytes(head[1..].try_into().unwrap()) as usize;
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

pub fn parse<T: for<'de> Deserialize<'de>>(payload: &[u8]) -> io::Result<T> {
    serde_json::from_slice(payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    /// Stable id of this node (random, made on first start).
    pub node_id: String,
    pub name: String,
    pub devices: Vec<NodeDevice>,
    /// Random hex; the client proves it knows the pairing code with `mac(code, nonce)`.
    pub nonce: String,
    /// Decoders running on the node by themselves, e.g. "adsb @ 1090.000 MHz".
    #[serde(default)]
    pub feeds: Vec<String>,
}

/// A message a decoder on the node found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decoded {
    /// Unix time, seconds.
    pub time: f64,
    pub kind: String,
    pub data: Value,
}

/// Status, meters and pictures: not messages, and too frequent or too large to forward.
pub fn is_message(kind: &str) -> bool {
    !matches!(
        kind,
        "level"
            | "adsb"
            | "modes_frame"
            | "uat_status"
            | "analysis"
            | "video"
            | "atv_status"
            | "wxsat_line"
            | "wxsat_soft"
            | "digital_symbols"
            | "sstv_line"
            | "fax_line"
            | "wxsat_status"
            | "gsm_block"
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeDevice {
    pub info: DeviceInfo,
    /// Already used by another client (or reserved for rtl_tcp).
    pub busy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Auth {
    pub mac: String,
    /// Device id on the node to open (empty: the first free one).
    pub device: String,
    /// The client's UDP port: IQ comes as datagrams to it (from the TCP peer's address) instead of
    /// on the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Cmd {
    SetFrequency { hz: f64 },
    SetRate { hz: f64 },
    SetSettings { settings: Value },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Reply {
    pub ok: bool,
    pub error: Option<String>,
    pub state: Option<State>,
}

/// What the client needs to mirror the remote device.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub info: DeviceInfo,
    pub freq: f64,
    /// Rate on the wire (after the node's decimation).
    pub rate: f64,
    pub rates: Vec<f64>,
    /// Network use of each rate in `rates`, Mbit/s.
    pub rates_mbps: Vec<f64>,
    pub settings: Value,
    /// Bumped on every retune or rate change; IQ frames carry it so stale samples can be dropped.
    pub generation: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Status {
    /// SoC temperature (Raspberry Pi and most Linux boards).
    pub temp_c: Option<f32>,
    /// Supply voltage too low right now (Raspberry Pi firmware flag).
    pub under_voltage: bool,
    /// Under-voltage happened since boot.
    pub under_voltage_seen: bool,
    /// IQ frames the node had to drop because the network could not keep up.
    pub dropped: u64,
    /// Sent over the network, Mbit/s.
    pub mbps: f32,
}

/// Samples on the wire. cs8 for full-rate streams (the radios are 8-bit anyway); cs16 once the node
/// decimates by more than 2, where 8 bits would throw away the gain the narrower filter brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Cs8 = 1,
    Cs16 = 2,
}

impl Format {
    pub fn for_decimation(factor: usize) -> Self {
        if factor > 2 { Self::Cs16 } else { Self::Cs8 }
    }
    pub fn bytes(self) -> usize {
        match self {
            Self::Cs8 => 2,
            Self::Cs16 => 4,
        }
    }
}

/// Network use of a stream, Mbit/s.
pub fn mbps(rate: f64, format: Format) -> f64 {
    rate * format.bytes() as f64 * 8.0 / 1e6
}

/// IQ payload: generation u32, sequence u64, format u8, then interleaved I/Q (LE for cs16).
pub fn encode_iq(
    generation: u32,
    seq: u64,
    format: Format,
    samples: &[Complex32],
    out: &mut Vec<u8>,
) {
    out.clear();
    out.extend_from_slice(&generation.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.push(format as u8);
    match format {
        Format::Cs8 => {
            let q = |v: f32| (v * 127.0).round().clamp(-127.0, 127.0) as i8 as u8;
            out.extend(samples.iter().flat_map(|s| [q(s.re), q(s.im)]));
        }
        Format::Cs16 => {
            let q = |v: f32| ((v * 32767.0).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes();
            out.extend(samples.iter().flat_map(|s| {
                let (i, q) = (q(s.re), q(s.im));
                [i[0], i[1], q[0], q[1]]
            }));
        }
    }
}

/// (generation, sequence) and the samples appended to `out`; `None` if malformed.
pub fn decode_iq(p: &[u8], out: &mut Vec<Complex32>) -> Option<(u32, u64)> {
    let generation = u32::from_le_bytes(p.get(..4)?.try_into().ok()?);
    let seq = u64::from_le_bytes(p.get(4..12)?.try_into().ok()?);
    let data = p.get(13..)?;
    match *p.get(12)? {
        1 => out.extend(
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|c| Complex32::new(c[0] as i8 as f32 / 127.0, c[1] as i8 as f32 / 127.0)),
        ),
        2 => out.extend(data.as_chunks::<4>().0.iter().map(|c| {
            Complex32::new(
                i16::from_le_bytes([c[0], c[1]]) as f32 / 32767.0,
                i16::from_le_bytes([c[2], c[3]]) as f32 / 32767.0,
            )
        })),
        _ => return None,
    }
    Some((generation, seq))
}

/// Most bytes of an IQ datagram: inside one Ethernet frame, so a lost piece loses only itself.
pub const DATAGRAM: usize = 1400;

/// The IQ datagrams of one connection back in order. Over UDP `seq` is the number of the
/// datagram's first sample in the connection's stream, so a datagram that skips ahead is
/// preceded by zeros for the samples lost (timing holds) and counted in `lost`; a late or repeated
/// one is dropped.
#[derive(Debug, Default)]
pub struct Gaps {
    at: Option<(u32, u64)>,
    /// Samples lost on the way, filled with zeros.
    pub lost: u64,
}

impl Gaps {
    /// Longest gap filled: beyond it (a node restart, a bad datagram) the stream starts afresh.
    const MAX_FILL: u64 = 1 << 22;

    /// The generation and samples of datagram `p`, after the zeros for any gap before it.
    pub fn put(&mut self, p: &[u8]) -> Option<(u32, Vec<Complex32>)> {
        let mut samples = Vec::new();
        let (g, seq) = decode_iq(p, &mut samples)?;
        let next = match self.at {
            Some((ag, next)) if ag == g => next,
            _ => seq,
        };
        let gap = seq.checked_sub(next)?;
        let fill = if gap > Self::MAX_FILL { 0 } else { gap as usize };
        self.lost += gap;
        self.at = Some((g, seq + samples.len() as u64));
        let mut out = vec![Complex32::default(); fill];
        out.append(&mut samples);
        Some((g, out))
    }
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |b: u8| k.map(|x| x ^ b);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .into()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The proof a client sends: HMAC of the nonce under the (normalized) pairing code. The code itself
/// never crosses the network.
pub fn mac(code: &str, nonce: &str) -> String {
    hex(&hmac_sha256(normalize(code).as_bytes(), nonce.as_bytes()))
}

/// Constant-time comparison, so the check does not leak how many characters matched.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A pairing code from 13 random bytes: 20 Crockford base-32 characters (100 bits) in groups of
/// four, e.g. `7K2Q-M9XD-...`. Easy to read aloud and type: no I, L, O or U.
pub fn new_code(random: &[u8; 13]) -> String {
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = String::new();
    for &b in random {
        bits = (bits << 8) | b as u32;
        n += 8;
        while n >= 5 && out.chars().filter(|c| *c != '-').count() < 20 {
            n -= 5;
            if out.len() % 5 == 4 {
                out.push('-');
            }
            out.push(CROCKFORD[((bits >> n) & 31) as usize] as char);
        }
    }
    out
}

/// Typing slips forgiven: case, dashes, spaces, and the letters that look like digits.
pub fn normalize(code: &str) -> String {
    code.chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

/// Highest rate the node decimates from: the top native rate up to 2.4 MS/s (dongles drop samples
/// above it, and a Pi need not filter 20 MS/s to send 150 kS/s), else the lowest native rate.
pub fn base_rate(allowed: &[f64]) -> Option<f64> {
    allowed
        .iter()
        .copied()
        .filter(|r| *r <= 2.4e6 + 1.0)
        .reduce(f64::max)
        .or_else(|| allowed.iter().copied().reduce(f64::min))
}

/// Rates a node offers: the device's own, plus the base rate halved repeatedly (done on the node,
/// so a slow link only carries what is needed), all at most `max`.
pub fn offered_rates(native: &[f64], max: Option<f64>) -> Vec<f64> {
    let ok = |r: f64| max.is_none_or(|m| r <= m + 1.0);
    let mut rates: Vec<f64> = native.iter().copied().filter(|r| ok(*r)).collect();
    if let Some(base) = base_rate(&rates) {
        let mut r = base / 2.0;
        while r >= 40_000.0 {
            if !rates.iter().any(|n| (n - r).abs() < r * 0.01) {
                rates.push(r);
            }
            r /= 2.0;
        }
    }
    rates.sort_by(f64::total_cmp);
    rates
}

/// How the node delivers `hz`: (device rate, decimation factor), matching [`offered_rates`].
pub fn plan_rate(native: &[f64], max: Option<f64>, hz: f64) -> Option<(f64, usize)> {
    let allowed: Vec<f64> = native
        .iter()
        .copied()
        .filter(|r| max.is_none_or(|m| *r <= m + 1.0))
        .collect();
    if let Some(r) = allowed.iter().find(|r| (*r - hz).abs() < 1.0) {
        return Some((*r, 1));
    }
    let base = base_rate(&allowed)?;
    let mut f = 2;
    while base / f as f64 >= 40_000.0 {
        if (base / f as f64 - hz).abs() < 1.0 {
            return Some((base, f));
        }
        f *= 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn codes_are_typable_and_forgiving() {
        let code = new_code(&[0xff; 13]);
        assert_eq!(code.len(), 24);
        assert_eq!(code.matches('-').count(), 4);
        let code = new_code(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]);
        let typed = code
            .to_lowercase()
            .replace('-', " ")
            .replace('1', "l")
            .replace('0', "o");
        assert_eq!(mac(&typed, "n"), mac(&code, "n"));
        assert_ne!(mac(&code, "n"), mac(&new_code(&[0; 13]), "n"));
        assert!(same("ab", "ab") && !same("ab", "ac") && !same("ab", "abc"));
    }

    #[test]
    fn frames_and_iq_round_trip() {
        let mut wire = Vec::new();
        write_json(&mut wire, CMD, &Cmd::SetFrequency { hz: 433.92e6 }).unwrap();
        let s = [Complex32::new(0.5, -1.0), Complex32::new(-0.25, 0.0)];
        for format in [Format::Cs8, Format::Cs16] {
            let mut p = Vec::new();
            encode_iq(7, 42, format, &s, &mut p);
            write_frame(&mut wire, IQ, &p).unwrap();
        }
        let mut r = wire.as_slice();
        let (k, p) = read_frame(&mut r).unwrap();
        assert_eq!(
            (k, parse::<Cmd>(&p).unwrap()),
            (CMD, Cmd::SetFrequency { hz: 433.92e6 })
        );
        for tol in [0.01, 0.0001] {
            let (k, p) = read_frame(&mut r).unwrap();
            let mut out = Vec::new();
            assert_eq!((k, decode_iq(&p, &mut out)), (IQ, Some((7, 42))));
            assert!(
                out.iter().zip(&s).all(|(a, b)| (a - b).norm() < tol),
                "{out:?}"
            );
        }
        assert!(read_frame(&mut r).is_err());
        let mut big = Vec::new();
        write_frame(&mut big, AUTH, &[b' '; 4097]).unwrap();
        assert!(read_frame_max(&mut big.as_slice(), 4096).is_err());
        assert!(read_frame_max(&mut big.as_slice(), 4097).is_ok());
    }

    /// Datagrams lost and one arriving late: zeros where the lost ones were, the total unchanged.
    #[test]
    fn udp_gaps_become_zeros() {
        let block: Vec<Complex32> = (0..1000).map(|i| Complex32::new(0.5, (i % 7) as f32 / 10.0)).collect();
        let dgrams: Vec<Vec<u8>> = block
            .chunks(100)
            .enumerate()
            .map(|(k, c)| {
                let mut p = Vec::new();
                encode_iq(3, 5000 + 100 * k as u64, Format::Cs16, c, &mut p);
                p
            })
            .collect();
        let mut gaps = Gaps::default();
        let mut out = Vec::new();
        // Datagrams 2 and 6 never arrive; 4 comes again after 5.
        for k in [0, 1, 3, 4, 5, 4, 7, 8, 9] {
            if let Some((g, s)) = gaps.put(&dgrams[k]) {
                assert_eq!(g, 3);
                out.extend(s);
            }
        }
        assert_eq!((out.len(), gaps.lost), (1000, 200));
        for (i, (a, b)) in out.iter().zip(&block).enumerate() {
            let want = if (200..300).contains(&i) || (600..700).contains(&i) { Complex32::default() } else { *b };
            assert!((a - want).norm() < 1e-3, "{i}: {a} {want}");
        }
        // A new generation starts its own count; garbage is ignored.
        let mut p = Vec::new();
        encode_iq(4, 0, Format::Cs8, &block[..10], &mut p);
        assert_eq!(gaps.put(&p).map(|(g, s)| (g, s.len())), Some((4, 10)));
        assert!(gaps.put(&[1, 2, 3]).is_none());
        assert_eq!(gaps.lost, 200);
    }

    #[test]
    fn rates_add_halvings_without_duplicates() {
        let rtl = [250e3, 1.024e6, 2.048e6, 2.4e6, 3.2e6];
        assert_eq!(
            offered_rates(&rtl, None),
            [
                75e3, 150e3, 250e3, 300e3, 600e3, 1.024e6, 1.2e6, 2.048e6, 2.4e6, 3.2e6
            ]
        );
        assert_eq!(
            offered_rates(&rtl, Some(1.2e6)),
            [64e3, 128e3, 250e3, 256e3, 512e3, 1.024e6]
        );
        assert!((mbps(2.4e6, Format::Cs8) - 38.4).abs() < 1e-9);
        // HackRF: halvings start from its lowest rate, 2 MS/s.
        assert_eq!(
            offered_rates(&[2e6, 8e6, 20e6], None)[..3],
            [62.5e3, 125e3, 250e3]
        );
        assert_eq!(plan_rate(&rtl, None, 2.048e6), Some((2.048e6, 1)));
        assert_eq!(plan_rate(&rtl, None, 300e3), Some((2.4e6, 8)));
        assert_eq!(plan_rate(&rtl, Some(1.2e6), 2.4e6), None);
    }
}
