//! 77-bit payloads ↔ human-readable messages (QEX paper section 2, Tables 1, 2 and 7,
//! Appendix A and its public-domain programs `std_call_to_c28`, `hashcodes`, `grid4_to_g15`,
//! `grid6_to_g25`, `nonstd_to_c58`, `free_text_to_f71`).
//!
//! Implemented types: 0.0 free text, 0.1 DXpedition, 0.3/0.4 Field Day, 0.5 telemetry,
//! 1 standard (/R), 2 EU VHF (/P), 3 RTTY Roundup, 4 nonstandard call, 5 EU VHF with hashes,
//! and 0.6, the 50-bit WSPR-style message FST4W sends (WSJT-X `packjt77.f90`, GPL-3.0).

use serde::Serialize;
use std::collections::BTreeMap;

const NTOKENS: u32 = 2_063_592;
const MAX22: u32 = 4_194_304;
const MAXGRID4: u32 = 32_400;
const A1: &[u8] = b" 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const A2: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const A3: &[u8] = b"0123456789";
const A4: &[u8] = b" ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// Nonstandard calls and hashes.
const C38: &[u8] = b" 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ/";
/// Free text.
const C42: &[u8] = b" 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ+-./?";
const SECTIONS: [&str; 84] = [
    "AB", "AK", "AL", "AR", "AZ", "BC", "CO", "CT", "DE", "EB", "EMA", "ENY", "EPA", "EWA", "GA",
    "GTA", "IA", "ID", "IL", "IN", "KS", "KY", "LA", "LAX", "MAR", "MB", "MDC", "ME", "MI", "MN",
    "MO", "MS", "MT", "NC", "ND", "NE", "NFL", "NH", "NL", "NLI", "NM", "NNJ", "NNY", "NT", "NTX",
    "NV", "OH", "OK", "ONE", "ONN", "ONS", "OR", "ORG", "PAC", "PR", "QC", "RI", "SB", "SC", "SCV",
    "SD", "SDG", "SF", "SFL", "SJV", "SK", "SNJ", "STX", "SV", "TN", "UT", "VA", "VI", "VT", "WCF",
    "WI", "WMA", "WNY", "WPA", "WTX", "WV", "WWA", "WY", "DX",
];
const STATES: [&str; 65] = [
    "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "FL", "GA", "HI", "ID", "IL", "IN", "IA", "KS",
    "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE", "NV", "NH", "NJ", "NM", "NY",
    "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD", "TN", "TX", "UT", "VT", "VA", "WA", "WV",
    "WI", "WY", "NB", "NS", "QC", "ON", "MB", "SK", "AB", "BC", "NWT", "NF", "LB", "NU", "YT",
    "PEI", "DC",
];

/// A decoded message: display text plus the parts a logbook or map wants.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Message {
    pub text: String,
    /// The station addressed (None for CQ/QRZ/DE or an unresolved hash).
    pub call_to: Option<String>,
    /// The sending station.
    pub call_de: Option<String>,
    /// Maidenhead locator (4 or 6 characters).
    pub grid: Option<String>,
    /// Signal report (dB).
    pub report_db: Option<i32>,
}

/// Callsigns seen in full, by their 22-bit hash, to resolve `<...>` in later messages: the
/// [`CALLS_KEPT`] heard most recently.
#[derive(Clone, Debug, Default)]
pub struct CallHashes {
    /// Hash: (call, when it was last heard, counting inserts).
    calls: BTreeMap<u32, (String, u64)>,
    inserts: u64,
}

/// Calls [`CallHashes`] keeps; the one heard longest ago makes room.
pub const CALLS_KEPT: usize = 1000;

impl CallHashes {
    pub fn insert(&mut self, call: &str) {
        let Some(h) = hash22(call) else { return };
        self.inserts += 1;
        self.calls.insert(h, (call.to_string(), self.inserts));
        if self.calls.len() > CALLS_KEPT
            && let Some(old) = self.calls.iter().min_by_key(|(_, v)| v.1).map(|(k, _)| *k)
        {
            self.calls.remove(&old);
        }
    }
    /// Looks up an `bits`-bit hash (10, 12 or 22): the shorter ones are prefixes of the 22-bit one.
    fn get(&self, h: u32, bits: u32) -> Option<&str> {
        let shift = 22 - bits;
        self.calls
            .range(h << shift..=(h << shift) | ((1 << shift) - 1))
            .next()
            .map(|(_, v)| v.0.as_str())
    }
    fn show(&self, h: u32, bits: u32) -> String {
        format!("<{}>", self.get(h, bits).unwrap_or("..."))
    }
}

/// 22-bit hash of a callsign (program `hashcodes`); 10/12-bit hashes are its top bits.
pub fn hash22(call: &str) -> Option<u32> {
    let call = call.trim();
    if call.is_empty() || call.len() > 11 {
        return None;
    }
    let mut n: u64 = 0;
    for i in 0..11 {
        let c = call.as_bytes().get(i).copied().unwrap_or(b' ');
        n = 38 * n + C38.iter().position(|x| *x == c)? as u64;
    }
    Some((47_055_833_459u64.wrapping_mul(n) >> (64 - 22)) as u32)
}

/// Bits MSB first ↔ integer.
fn to_bits(v: u128) -> [u8; 77] {
    std::array::from_fn(|i| ((v >> (76 - i)) & 1) as u8)
}
fn from_bits(b: &[u8; 77]) -> u128 {
    b.iter().fold(0, |a, x| a << 1 | *x as u128)
}

/// Appends fields left to right.
#[derive(Default)]
struct W(u128);
impl W {
    fn put(mut self, v: impl Into<u128>, n: u32) -> Self {
        self.0 = self.0 << n | (v.into() & ((1u128 << n) - 1));
        self
    }
}

/// Reads fields left to right from a 77-bit payload.
struct R(u128, u32);
impl R {
    fn take(&mut self, n: u32) -> u32 {
        self.1 -= n;
        ((self.0 >> self.1) & ((1u128 << n) - 1)) as u32
    }
}

fn pos(table: &[u8], c: u8) -> Option<u32> {
    table.iter().position(|x| *x == c).map(|p| p as u32)
}

/// A standard callsign (no suffix) → 28-bit value (program `std_call_to_c28`).
fn std_call(call: &str) -> Option<u32> {
    let b = call.as_bytes();
    if !(3..=6).contains(&b.len())
        || !b
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return None;
    }
    // Align the call-area digit to the third position.
    let s = if b[2].is_ascii_digit() && b.len() > 3 {
        format!("{call:<6}")
    } else if b[1].is_ascii_digit() {
        format!(" {call:<5}")
    } else {
        return None;
    };
    let s = s.as_bytes();
    if s.len() != 6 || !s[3].is_ascii_uppercase() || s[3..].iter().any(|c| c.is_ascii_digit()) {
        return None;
    }
    // No gap inside the suffix.
    if s[3..].windows(2).any(|w| w[0] == b' ' && w[1] != b' ') {
        return None;
    }
    let (i1, i2, i3) = (pos(A1, s[0])?, pos(A2, s[1])?, pos(A3, s[2])?);
    let (i4, i5, i6) = (pos(A4, s[3])?, pos(A4, s[4])?, pos(A4, s[5])?);
    Some(
        NTOKENS
            + MAX22
            + 36 * 10 * 27 * 27 * 27 * i1
            + 10 * 27 * 27 * 27 * i2
            + 27 * 27 * 27 * i3
            + 27 * 27 * i4
            + 27 * i5
            + i6,
    )
}

fn is_cq_modifier(w: &str) -> bool {
    (w.len() == 3 && w.bytes().all(|c| c.is_ascii_digit()))
        || ((1..=4).contains(&w.len()) && w.bytes().all(|c| c.is_ascii_uppercase()))
}

/// A c28 word: DE, QRZ, CQ [modifier], `<call>` (22-bit hash) or a standard call.
fn c28(w: &str) -> Option<u32> {
    match w {
        "DE" => return Some(0),
        "QRZ" => return Some(1),
        "CQ" => return Some(2),
        _ => {}
    }
    if let Some(m) = w.strip_prefix("CQ ") {
        if !is_cq_modifier(m) {
            return None;
        }
        if let Ok(n) = m.parse::<u32>() {
            return Some(3 + n);
        }
        return Some(1003 + m.bytes().fold(0, |a, c| a * 27 + pos(A4, c).unwrap()));
    }
    if let Some(inner) = w.strip_prefix('<').and_then(|x| x.strip_suffix('>')) {
        return Some(NTOKENS + hash22(inner)?);
    }
    std_call(w)
}

fn is_token(n: u32) -> bool {
    n < NTOKENS
}

/// c28 → text; standard calls are added to the hash table.
fn show_c28(n: u32, h: &mut CallHashes) -> Option<String> {
    if n < NTOKENS {
        return match n {
            0 => Some("DE".into()),
            1 => Some("QRZ".into()),
            2 => Some("CQ".into()),
            3..=1002 => Some(format!("CQ {:03}", n - 3)),
            1004..=532_443 => {
                let mut m = n - 1003;
                let mut s = [b' '; 4];
                for c in s.iter_mut().rev() {
                    *c = A4[(m % 27) as usize];
                    m /= 27;
                }
                Some(format!("CQ {}", std::str::from_utf8(&s).ok()?.trim()))
            }
            _ => None,
        };
    }
    let n = n - NTOKENS;
    if n < MAX22 {
        return Some(h.show(n, 22));
    }
    let mut n = n - MAX22;
    let i6 = n % 27;
    n /= 27;
    let i5 = n % 27;
    n /= 27;
    let i4 = n % 27;
    n /= 27;
    let i3 = n % 10;
    n /= 10;
    let i2 = n % 36;
    n /= 36;
    let s: Vec<u8> = vec![
        *A1.get(n as usize)?,
        A2[i2 as usize],
        A3[i3 as usize],
        A4[i4 as usize],
        A4[i5 as usize],
        A4[i6 as usize],
    ];
    let call = String::from_utf8(s).ok()?.trim().to_string();
    h.insert(&call);
    Some(call)
}

/// Callsign without the angle brackets, if it is one (not CQ/QRZ/DE, not an unresolved hash).
fn as_call(s: &str) -> Option<String> {
    let s = s.trim_start_matches('<').trim_end_matches('>');
    (s != "..." && !s.starts_with("CQ") && s != "QRZ" && s != "DE").then(|| s.to_string())
}

fn is_grid4(w: &str) -> bool {
    let b = w.as_bytes();
    w.len() == 4
        && (b'A'..=b'R').contains(&b[0])
        && (b'A'..=b'R').contains(&b[1])
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && w != "RR73"
}

fn is_grid6(w: &str) -> bool {
    let b = w.as_bytes();
    w.len() == 6
        && is_grid4(&w[..4])
        && (b'A'..=b'X').contains(&b[4])
        && (b'A'..=b'X').contains(&b[5])
}

/// Signal report "+05" / "-11" (also without a sign for positive values).
fn report(w: &str) -> Option<i32> {
    if !(2..=3).contains(&w.len()) || !w[w.len() - 2..].bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    w.parse().ok()
}

/// g15: 4-character grid, report, RRR, RR73, 73 or blank (program `grid4_to_g15`).
fn g15(w: &str) -> Option<u32> {
    if is_grid4(w) {
        let b: Vec<u32> = w.bytes().map(|c| c as u32).collect();
        return Some((b[0] - 65) * 1800 + (b[1] - 65) * 100 + (b[2] - 48) * 10 + (b[3] - 48));
    }
    let irpt = match w {
        "" => 1,
        "RRR" => 2,
        "RR73" => 3,
        "73" => 4,
        _ if w.starts_with(['+', '-']) => {
            let r = report(w)?;
            if !(-30..=99).contains(&r) {
                return None;
            }
            (r + 35) as u32
        }
        _ => return None,
    };
    Some(MAXGRID4 + irpt)
}

/// (text, grid, report) of a g15 value.
fn show_g15(g: u32) -> Option<(String, Option<String>, Option<i32>)> {
    if g < MAXGRID4 {
        let grid = format!(
            "{}{}{}{}",
            (b'A' + (g / 1800) as u8) as char,
            (b'A' + (g / 100 % 18) as u8) as char,
            g / 10 % 10,
            g % 10
        );
        return Some((grid.clone(), Some(grid), None));
    }
    Some(match g - MAXGRID4 {
        1 => (String::new(), None, None),
        2 => ("RRR".into(), None, None),
        3 => ("RR73".into(), None, None),
        4 => ("73".into(), None, None),
        r @ 5..=134 => {
            let db = r as i32 - 35;
            (format!("{db:+03}"), None, Some(db))
        }
        _ => return None,
    })
}

fn g25(w: &str) -> u32 {
    let b: Vec<u32> = w.bytes().map(|c| c as u32).collect();
    (b[0] - 65) * 18 * 10 * 10 * 24 * 24
        + (b[1] - 65) * 10 * 10 * 24 * 24
        + (b[2] - 48) * 10 * 24 * 24
        + (b[3] - 48) * 24 * 24
        + (b[4] - 65) * 24
        + (b[5] - 65)
}

fn show_g25(mut g: u32) -> String {
    let mut out = [0u8; 6];
    for (i, (base, first)) in [
        (24, b'A'),
        (24, b'A'),
        (10, b'0'),
        (10, b'0'),
        (18, b'A'),
        (18, b'A'),
    ]
    .iter()
    .enumerate()
    {
        out[5 - i] = first + (g % base) as u8;
        g /= base;
    }
    String::from_utf8(out.to_vec()).unwrap()
}

/// A nonstandard call (up to 11 characters) → c58 (program `nonstd_to_c58`).
fn c58(call: &str) -> Option<u64> {
    if call.is_empty() || call.len() > 11 {
        return None;
    }
    let mut n = 0u64;
    for i in 0..11 {
        n = n * 38 + pos(C38, call.as_bytes().get(i).copied().unwrap_or(b' '))? as u64;
    }
    Some(n)
}

fn show_c58(mut n: u64) -> String {
    let mut s = [b' '; 11];
    for c in s.iter_mut().rev() {
        *c = C38[(n % 38) as usize];
        n /= 38;
    }
    String::from_utf8_lossy(&s).trim().to_string()
}

fn bracketed(w: &str) -> Option<&str> {
    w.strip_prefix('<').and_then(|x| x.strip_suffix('>'))
}

/// Text → 77-bit payload, trying the structured types before free text.
pub fn pack(text: &str) -> Option<[u8; 77]> {
    let text = text.trim().to_ascii_uppercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let v = pack_dxpedition(&text)
        .or_else(|| pack_std(&words))
        .or_else(|| pack_nonstd(&words))
        .or_else(|| pack_field_day(&words))
        .or_else(|| pack_rtty(&text))
        .or_else(|| pack_eu_vhf(&words))
        .or_else(|| pack_telemetry(&text))
        .or_else(|| pack_free_text(&text))?;
    Some(to_bits(v))
}

/// `CALL GRID4 DBM` → a type 0.6 payload (WSPR Type 1, as FST4W sends it): c28, g15 and the
/// power in 5 bits as round(0.3 dBm). Packed only on request: the same words are free text to [`pack`].
pub fn pack_wspr(text: &str) -> Option<[u8; 77]> {
    let text = text.trim().to_ascii_uppercase();
    let [call, grid, dbm] = text.split_whitespace().collect::<Vec<_>>()[..] else { return None };
    let dbm: u32 = dbm.parse().ok().filter(|d| *d <= 60)?;
    if !is_grid4(grid) {
        return None;
    }
    let v = W::default()
        .put(std_call(call)?, 28)
        .put(g15(grid)?, 15)
        .put((dbm as f64 * 0.3).round() as u32, 5)
        .put(0u8, 2)
        .put(0u32, 21)
        .put(6u8, 3)
        .put(0u8, 3);
    Some(to_bits(v.0))
}

/// Type 0.6 (WSPR Types 1–3) → message.
fn unpack_wspr(v: u128, hashes: &mut CallHashes, m: &mut Message) -> Option<()> {
    let mut r = R(v, 77);
    let dbm = |p: u32| Some((p as f64 * 10.0 / 3.0).round() as u32).filter(|d| *d <= 60);
    match (v >> 27) & 7 {
        // Type 2: a call with a prefix or suffix, and power.
        b if b & 1 == 1 => {
            let call = show_c28(r.take(28), hashes)?;
            let mut x = r.take(16);
            let p = dbm(r.take(5))?;
            let full = if x < 46_656 {
                let mut pfx = String::new();
                loop {
                    pfx.insert(0, A2[(x % 36) as usize] as char);
                    x /= 36;
                    if x == 0 {
                        break;
                    }
                }
                format!("{pfx}/{call}")
            } else {
                let x = x - 46_656;
                let sfx = match x {
                    0..=35 => (A2[x as usize] as char).to_string(),
                    36..=1295 => format!("{}{}", A2[(x / 36) as usize] as char, A2[(x % 36) as usize] as char),
                    1296..=12_959 => format!(
                        "{}{}{}",
                        A2[(x / 360) as usize] as char,
                        A2[(x / 10 % 36) as usize] as char,
                        A2[(x % 10) as usize] as char
                    ),
                    _ => return None,
                };
                format!("{call}/{sfx}")
            };
            hashes.insert(&full);
            m.text = format!("{full} {p}");
            m.call_de = Some(full);
        }
        // Type 1: call, 4-character grid, power.
        0b000 | 0b100 => {
            let call = show_c28(r.take(28), hashes)?;
            let g = r.take(15);
            let p = dbm(r.take(5))?;
            if g >= MAXGRID4 {
                return None;
            }
            let grid = show_g15(g)?.0;
            m.text = format!("{call} {grid} {p}");
            (m.call_de, m.grid) = (Some(call), Some(grid));
        }
        // Type 3: a hashed call and a 6-character grid.
        0b010 => {
            let call = show_c28(r.take(22) + NTOKENS, hashes)?;
            let mut g = r.take(25);
            let mut d = [0u32; 6];
            for (i, base) in [25, 25, 10, 10, 18, 18].into_iter().enumerate() {
                d[5 - i] = g % base;
                g /= base;
            }
            if g != 0 {
                return None;
            }
            let mut grid: String = [b'A' + d[0] as u8, b'A' + d[1] as u8, b'0' + d[2] as u8, b'0' + d[3] as u8]
                .iter()
                .map(|c| *c as char)
                .collect();
            if (d[4], d[5]) != (24, 24) {
                grid.push((b'A' + d[4] as u8) as char);
                grid.push((b'A' + d[5] as u8) as char);
            }
            m.text = format!("{call} {grid}");
            (m.call_de, m.grid) = (as_call(&call), Some(grid));
        }
        _ => return None,
    }
    Some(())
}

/// Splits a trailing /R or /P from a call: (call, suffix).
fn suffix(w: &str) -> (&str, Option<char>) {
    match w
        .strip_suffix("/R")
        .map(|c| (c, 'R'))
        .or_else(|| w.strip_suffix("/P").map(|c| (c, 'P')))
    {
        Some((c, s)) => (c, Some(s)),
        None => (w, None),
    }
}

/// Types 1 and 2: `CALL1 CALL2 [R] [GRID|REPORT|RRR|RR73|73]`.
fn pack_std(words: &[&str]) -> Option<u128> {
    let mut w: Vec<String> = words.iter().map(|s| s.to_string()).collect();
    if w.len() >= 3 && w[0] == "CQ" && is_cq_modifier(&w[1]) && std_call(suffix(&w[2]).0).is_some()
    {
        let m = w.remove(1);
        w[0] = format!("CQ {m}");
    }
    if !(2..=4).contains(&w.len()) {
        return None;
    }
    let (c1, s1) = suffix(&w[0]);
    let (c2, s2) = suffix(&w[1]);
    let n1 = c28(c1)?;
    let n2 = c28(c2)?;
    if is_token(n2) || (is_token(n1) && s1.is_some()) {
        return None;
    }
    let i3 = match (s1, s2) {
        (Some('P'), Some('R')) | (Some('R'), Some('P')) => return None,
        (Some('P'), _) | (_, Some('P')) => 2u8,
        _ => 1,
    };
    let (ack, g) = match &w[2..] {
        [] => (false, g15("")?),
        [r, x] if r == "R" && is_grid4(x) => (true, g15(x)?),
        [x] if x.starts_with("R+") || x.starts_with("R-") => (true, g15(&x[1..])?),
        [x] => (false, g15(x)?),
        _ => return None,
    };
    Some(
        W::default()
            .put(n1, 28)
            .put(s1.is_some(), 1)
            .put(n2, 28)
            .put(s2.is_some(), 1)
            .put(ack, 1)
            .put(g, 15)
            .put(i3, 3)
            .0,
    )
}

fn r2(w: Option<&&str>) -> Option<u8> {
    match w.copied() {
        None => Some(0),
        Some("RRR") => Some(1),
        Some("RR73") => Some(2),
        Some("73") => Some(3),
        _ => None,
    }
}

/// Type 4: `CQ CALL`, or `<CALL1> CALL2 [RRR|RR73|73]` / `CALL1 <CALL2> ...` with one hashed call.
fn pack_nonstd(words: &[&str]) -> Option<u128> {
    let done = |h12: u32, n58: u64, h1: bool, r: u8, cq: bool| {
        Some(
            W::default()
                .put(h12, 12)
                .put(n58, 58)
                .put(h1, 1)
                .put(r, 2)
                .put(cq, 1)
                .put(4u8, 3)
                .0,
        )
    };
    match words {
        ["CQ", call] if bracketed(call).is_none() => done(0, c58(call)?, false, 0, true),
        [a, b, rest @ ..] if rest.len() <= 1 => {
            let r = r2(rest.first())?;
            if let (Some(h), None) = (bracketed(a), bracketed(b)) {
                done(hash22(h)? >> 10, c58(b)?, false, r, false)
            } else if let (None, Some(h)) = (bracketed(a), bracketed(b)) {
                done(hash22(h)? >> 10, c58(a)?, true, r, false)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Type 0.1: `CALL1 RR73; CALL2 <DXCALL> REPORT`.
fn pack_dxpedition(text: &str) -> Option<u128> {
    let (a, b) = text.split_once(';')?;
    let (c1, rr) = a.trim().split_once(' ')?;
    let w: Vec<&str> = b.split_whitespace().collect();
    let [c2, dx, rpt] = w.as_slice() else {
        return None;
    };
    let r = report(rpt)?;
    if rr != "RR73" || r % 2 != 0 || !(-30..=32).contains(&r) {
        return None;
    }
    Some(
        W::default()
            .put(std_call(c1)?, 28)
            .put(std_call(c2)?, 28)
            .put(hash22(bracketed(dx)?)? >> 12, 10)
            .put(((r + 30) / 2) as u32, 5)
            .put(1u8, 3)
            .put(0u8, 3)
            .0,
    )
}

/// Types 0.3/0.4: `CALL1 CALL2 [R] <transmitters><class> SECTION`.
fn pack_field_day(words: &[&str]) -> Option<u128> {
    let (c1, c2, ack, exch, sec) = match words {
        [a, b, "R", e, s] => (a, b, true, e, s),
        [a, b, e, s] => (a, b, false, e, s),
        _ => return None,
    };
    let (num, class) = exch.split_at(exch.len().checked_sub(1)?);
    let ntx: u32 = num.parse().ok()?;
    let k = (class.as_bytes()[0] as u32)
        .checked_sub(b'A' as u32)
        .filter(|k| *k < 6)?;
    let s = SECTIONS.iter().position(|x| x == sec)? as u32;
    let (n4, n3) = match ntx {
        1..=16 => (ntx - 1, 3u8),
        17..=32 => (ntx - 17, 4),
        _ => return None,
    };
    Some(
        W::default()
            .put(std_call(c1)?, 28)
            .put(std_call(c2)?, 28)
            .put(ack, 1)
            .put(n4, 4)
            .put(k, 3)
            .put(s, 7)
            .put(n3, 3)
            .put(0u8, 3)
            .0,
    )
}

/// RST "5x9" → r3.
fn rst(w: &str) -> Option<u32> {
    let b = w.as_bytes();
    (w.len() == 3 && b[0] == b'5' && b[2] == b'9' && (b'2'..=b'9').contains(&b[1]))
        .then(|| (b[1] - b'2') as u32)
}

/// Type 3: `[TU;] CALL1 CALL2 [R] 5x9 SERIAL|STATE`.
fn pack_rtty(text: &str) -> Option<u128> {
    let (tu, rest) = match text.strip_prefix("TU;") {
        Some(r) => (true, r),
        None => (false, text),
    };
    let w: Vec<&str> = rest.split_whitespace().collect();
    let (c1, c2, ack, r, ex) = match w.as_slice() {
        [a, b, "R", r, e] => (a, b, true, r, e),
        [a, b, r, e] => (a, b, false, r, e),
        _ => return None,
    };
    let s13 = if ex.len() == 4 && ex.bytes().all(|c| c.is_ascii_digit()) {
        ex.parse::<u32>().ok().filter(|n| *n < 8000)?
    } else {
        8001 + STATES.iter().position(|x| x == ex)? as u32
    };
    Some(
        W::default()
            .put(tu, 1)
            .put(std_call(c1)?, 28)
            .put(std_call(c2)?, 28)
            .put(ack, 1)
            .put(rst(r)?, 3)
            .put(s13, 13)
            .put(3u8, 3)
            .0,
    )
}

/// Type 5: `<CALL1> <CALL2> [R] <report 52–59><serial 0000–2047> GRID6`.
fn pack_eu_vhf(words: &[&str]) -> Option<u128> {
    let (a, b, ack, ex, g) = match words {
        [a, b, "R", e, g] => (a, b, true, e, g),
        [a, b, e, g] => (a, b, false, e, g),
        _ => return None,
    };
    let eb = ex.as_bytes();
    if ex.len() != 6
        || !eb.iter().all(|c| c.is_ascii_digit())
        || eb[0] != b'5'
        || eb[1] < b'2'
        || !is_grid6(g)
    {
        return None;
    }
    let serial: u32 = ex[2..].parse().ok().filter(|s| *s < 2048)?;
    Some(
        W::default()
            .put(hash22(bracketed(a)?)? >> 10, 12)
            .put(hash22(bracketed(b)?)?, 22)
            .put(ack, 1)
            .put((eb[1] - b'2') as u32, 3)
            .put(serial, 11)
            .put(g25(g), 25)
            .put(5u8, 3)
            .0,
    )
}

/// Type 0.5: 14–18 hex digits (first ≤ 7 when 18).
// shortcut: shorter hex strings go out as free text, which also fits them; add an explicit flag if telemetry users need them.
fn pack_telemetry(text: &str) -> Option<u128> {
    if !(14..=18).contains(&text.len()) || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u128::from_str_radix(text, 16).ok()?;
    (v < 1 << 71).then(|| W::default().put(v, 71).put(5u8, 3).put(0u8, 3).0)
}

/// Type 0.0: up to 13 characters, right-aligned, base 42 (program `free_text_to_f71`).
fn pack_free_text(text: &str) -> Option<u128> {
    if text.len() > 13 {
        return None;
    }
    let mut v = 0u128;
    for c in format!("{text:>13}").bytes() {
        v = v * 42 + pos(C42, c)? as u128;
    }
    Some(W::default().put(v, 71).put(0u8, 3).put(0u8, 3).0)
}

/// 77-bit payload → message; full callsigns seen are added to `hashes`. None for unused types.
pub fn unpack(bits: &[u8; 77], hashes: &mut CallHashes) -> Option<Message> {
    let v = from_bits(bits);
    let i3 = (v & 7) as u8;
    let n3 = ((v >> 3) & 7) as u8;
    let mut r = R(v, 77);
    let mut m = Message::default();
    let ack = |a: u32| if a == 1 { "R " } else { "" };
    match (i3, n3) {
        (0, 0) => {
            let mut f = (v >> 6) & ((1 << 71) - 1);
            let mut s = [b' '; 13];
            for c in s.iter_mut().rev() {
                *c = C42[(f % 42) as usize];
                f /= 42;
            }
            if f != 0 {
                return None;
            }
            m.text = String::from_utf8_lossy(&s).trim().to_string();
        }
        (0, 1) => {
            let c1 = show_c28(r.take(28), hashes)?;
            let c2 = show_c28(r.take(28), hashes)?;
            let dx = hashes.show(r.take(10), 10);
            let db = r.take(5) as i32 * 2 - 30;
            m.text = format!("{c1} RR73; {c2} {dx} {db:+03}");
            (m.call_to, m.call_de, m.report_db) = (as_call(&c2), as_call(&dx), Some(db));
        }
        (0, 3 | 4) => {
            let c1 = show_c28(r.take(28), hashes)?;
            let c2 = show_c28(r.take(28), hashes)?;
            let a = r.take(1);
            let ntx = r.take(4) + if n3 == 3 { 1 } else { 17 };
            let class = (b'A' + r.take(3) as u8) as char;
            let sec = SECTIONS.get(r.take(7) as usize)?;
            if class > 'F' {
                return None;
            }
            m.text = format!("{c1} {c2} {}{ntx}{class} {sec}", ack(a));
            (m.call_to, m.call_de) = (as_call(&c1), as_call(&c2));
        }
        (0, 5) => {
            m.text = format!("{:X}", (v >> 6) & ((1 << 71) - 1));
        }
        (0, 6) => unpack_wspr(v, hashes, &mut m)?,
        (1 | 2, _) => {
            let mut call = |r: &mut R| -> Option<String> {
                let n = r.take(28);
                let s = r.take(1);
                let c = show_c28(n, hashes)?;
                Some(if s == 1 {
                    format!("{c}/{}", if i3 == 1 { 'R' } else { 'P' })
                } else {
                    c
                })
            };
            let c1 = call(&mut r)?;
            let c2 = call(&mut r)?;
            let a = r.take(1);
            let (g, grid, db) = show_g15(r.take(15))?;
            m.text = match (a, g.is_empty(), grid.is_some()) {
                (_, true, _) => format!("{c1} {c2}"),
                (1, _, true) => format!("{c1} {c2} R {g}"),
                (1, _, _) => format!("{c1} {c2} R{g}"),
                _ => format!("{c1} {c2} {g}"),
            };
            (m.call_to, m.call_de, m.grid, m.report_db) = (as_call(&c1), as_call(&c2), grid, db);
        }
        (3, _) => {
            let tu = r.take(1);
            let c1 = show_c28(r.take(28), hashes)?;
            let c2 = show_c28(r.take(28), hashes)?;
            let a = r.take(1);
            let rs = r.take(3) + 2;
            let s = r.take(13);
            let ex = match s {
                0..=7999 => format!("{s:04}"),
                8001..=8065 => STATES[(s - 8001) as usize].to_string(),
                _ => return None,
            };
            m.text = format!(
                "{}{c1} {c2} {}5{rs}9 {ex}",
                if tu == 1 { "TU; " } else { "" },
                ack(a)
            );
            (m.call_to, m.call_de) = (as_call(&c1), as_call(&c2));
        }
        (4, _) => {
            let h = hashes.show(r.take(12), 12);
            let call = show_c58(r.take_u64(58));
            hashes.insert(&call);
            let h1 = r.take(1);
            let rr = ["", " RRR", " RR73", " 73"][r.take(2) as usize];
            if r.take(1) == 1 {
                m.text = format!("CQ {call}");
                m.call_de = Some(call);
            } else {
                let (c1, c2) = if h1 == 1 { (call, h) } else { (h, call) };
                m.text = format!("{c1} {c2}{rr}");
                (m.call_to, m.call_de) = (as_call(&c1), as_call(&c2));
            }
        }
        (5, _) => {
            let c1 = hashes.show(r.take(12), 12);
            let c2 = hashes.show(r.take(22), 22);
            let a = r.take(1);
            let rs = r.take(3) + 2;
            let serial = r.take(11);
            let grid = show_g25(r.take(25));
            m.text = format!("{c1} {c2} {}5{rs}{serial:04} {grid}", ack(a));
            (m.call_to, m.call_de, m.grid) = (as_call(&c1), as_call(&c2), Some(grid));
        }
        _ => return None,
    }
    Some(m)
}

impl R {
    fn take_u64(&mut self, n: u32) -> u64 {
        self.1 -= n;
        ((self.0 >> self.1) & ((1u128 << n) - 1)) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(text: &str, i3: u8, n3: Option<u8>) -> Message {
        let bits = pack(text).unwrap_or_else(|| panic!("pack {text}"));
        let v = from_bits(&bits);
        assert_eq!((v & 7) as u8, i3, "{text}");
        if let Some(n3) = n3 {
            assert_eq!(((v >> 3) & 7) as u8, n3, "{text}");
        }
        let mut h = CallHashes::default();
        for c in ["W9XYZ", "KH1/KH7Z", "G4ABC", "PA9XYZ", "K1ABC", "PJ4/K1ABC"] {
            h.insert(c);
        }
        let m = unpack(&bits, &mut h).unwrap_or_else(|| panic!("unpack {text}"));
        assert_eq!(m.text, text);
        m
    }

    #[test]
    fn wspr_messages_of_type_0_6() {
        let mut h = CallHashes::default();
        let bits = pack_wspr("K1ABC FN42 37").unwrap();
        let m = unpack(&bits, &mut h).unwrap();
        assert_eq!((m.text.as_str(), m.call_de.as_deref(), m.grid.as_deref()), ("K1ABC FN42 37", Some("K1ABC"), Some("FN42")));
        assert!(pack_wspr("K1ABC FN42 61").is_none() && pack_wspr("K1ABC 37").is_none());
        // Type 2 (a prefix) and type 3 (the hash of a call heard before, 6-character grid).
        let t2 = W::default().put(std_call("K1ABC").unwrap(), 28).put(25u32 * 1296 + 19 * 36 + 4, 16).put(11u8, 5).put(1u8, 1).put(0u32, 21).put(6u8, 3).put(0u8, 3);
        assert_eq!(unpack(&to_bits(t2.0), &mut h).unwrap().text, "PJ4/K1ABC 37");
        let g6: u32 = ((((5 * 18 + 13) * 10 + 4) * 10 + 2) * 25) * 25 + 23;
        let t3 = W::default().put(hash22("PJ4/K1ABC").unwrap(), 22).put(g6, 25).put(2u8, 3).put(0u32, 21).put(6u8, 3).put(0u8, 3);
        let m = unpack(&to_bits(t3.0), &mut h).unwrap();
        assert_eq!((m.text.as_str(), m.call_de.as_deref()), ("<PJ4/K1ABC> FN42AX", Some("PJ4/K1ABC")));
    }

    #[test]
    fn paper_table1_examples_roundtrip() {
        roundtrip("TNX BOB 73 GL", 0, Some(0));
        let m = roundtrip("K1ABC RR73; W9XYZ <KH1/KH7Z> -08", 0, Some(1));
        assert_eq!(
            (m.call_de.as_deref(), m.report_db),
            (Some("KH1/KH7Z"), Some(-8))
        );
        roundtrip("K1ABC W9XYZ 6A WI", 0, Some(3));
        roundtrip("W9XYZ K1ABC R 17B EMA", 0, Some(4));
        roundtrip("123456789ABCDEF012", 0, Some(5));
        let m = roundtrip("K1ABC/R W9XYZ/R R EN37", 1, None);
        assert_eq!(
            (
                m.call_to.as_deref(),
                m.call_de.as_deref(),
                m.grid.as_deref()
            ),
            (Some("K1ABC/R"), Some("W9XYZ/R"), Some("EN37"))
        );
        roundtrip("G4ABC/P PA9XYZ JO22", 2, None);
        roundtrip("K1ABC W9XYZ 579 WI", 3, None);
        let m = roundtrip("<W9XYZ> PJ4/K1ABC RRR", 4, None);
        assert_eq!(
            (m.call_to.as_deref(), m.call_de.as_deref()),
            (Some("W9XYZ"), Some("PJ4/K1ABC"))
        );
        let m = roundtrip("<G4ABC> <PA9XYZ> R 570007 JO22DB", 5, None);
        assert_eq!(m.grid.as_deref(), Some("JO22DB"));
    }

    #[test]
    fn more_roundtrips() {
        for t in [
            "CQ K1ABC FN42",
            "CQ DX K1ABC FN42",
            "CQ 123 W9XYZ EN37",
            "QRZ W9XYZ",
            "K1ABC W9XYZ -11",
            "K1ABC W9XYZ R+05",
            "K1ABC W9XYZ RR73",
            "K1ABC W9XYZ 73",
            "K1ABC <PJ4/K1ABC> RRR",
            "W1AW K1ABC RRR",
            "CQ PJ4/K1ABC",
            "PJ4/K1ABC <W9XYZ> 73",
            "TU; K1ABC W9XYZ R 559 0013",
            "K1ABC W9XYZ 599 MA",
            "HELLO WORLD",
            "A",
        ] {
            let i3 = from_bits(&pack(t).unwrap()) as u8 & 7;
            roundtrip(t, i3, None);
        }
        let m = roundtrip("K1ABC W9XYZ -11", 1, None);
        assert_eq!((m.report_db, m.grid), (Some(-11), None));
        assert_eq!(roundtrip("CQ DX K1ABC FN42", 1, None).call_to, None);
    }

    #[test]
    fn paper_crc_example_is_cq_k1jt_fn20() {
        // The example message from program gen_crc14.
        let bits: Vec<u8> =
            "00000000000000000000000000100000010011011111110011011100100010100001010000001"
                .bytes()
                .map(|c| c - b'0')
                .collect();
        let m = unpack(&bits.try_into().unwrap(), &mut CallHashes::default()).unwrap();
        assert_eq!(m.text, "CQ K1JT FN20");
    }

    #[test]
    fn the_call_table_keeps_the_calls_heard_last() {
        let mut h = CallHashes::default();
        // K0AAA, K1AAA, … K9AAA, K0AAB, …: a digit and three letters.
        let letter = |n: usize| (b'A' + (n % 26) as u8) as char;
        let call = |i: usize| format!("K{}{}{}{}", i % 10, letter(i / 6760), letter(i / 260), letter(i / 10));
        let calls: Vec<String> = (0..CALLS_KEPT + 50).map(call).collect();
        let hashes: Vec<u32> = calls.iter().map(|c| hash22(c).unwrap()).collect();
        assert_eq!(hashes.iter().collect::<std::collections::BTreeSet<_>>().len(), calls.len(), "test calls hash apart");
        h.insert(&calls[0]);
        for c in &calls[1..] {
            h.insert(&calls[0]); // heard again and again: never the oldest
            h.insert(c);
        }
        assert_eq!(h.calls.len(), CALLS_KEPT);
        assert_eq!(h.get(hashes[0], 22), Some(calls[0].as_str()));
        assert_eq!(h.get(hashes[1], 22), None, "heard longest ago: gone");
        let last = calls.last().unwrap();
        assert_eq!(h.get(hashes.last().unwrap() >> 10, 12), Some(last.as_str()));
    }

    #[test]
    fn hashes_match_reference_definition_and_resolve() {
        // h10/h12 are the top bits of h22, and an unresolved hash shows as <...>.
        let h = hash22("PJ4/K1ABC").unwrap();
        assert!(h < 1 << 22);
        let bits = pack("<PJ4/K1ABC> W9XYZ -11").unwrap();
        let mut hashes = CallHashes::default();
        let m = unpack(&bits, &mut hashes).unwrap();
        assert_eq!(m.text, "<...> W9XYZ -11");
        assert_eq!(m.call_to, None);
        // Seeing the call in full (type 4) fills the table.
        unpack(&pack("CQ PJ4/K1ABC").unwrap(), &mut hashes).unwrap();
        assert_eq!(
            unpack(&bits, &mut hashes).unwrap().text,
            "<PJ4/K1ABC> W9XYZ -11"
        );
    }

    #[test]
    fn std_call_values_match_table7_offsets() {
        assert_eq!(c28("CQ"), Some(2));
        assert_eq!(c28("CQ 000"), Some(3));
        assert_eq!(c28("CQ 999"), Some(1002));
        assert_eq!(c28("CQ A"), Some(1004));
        assert_eq!(c28("CQ ZZ"), Some(1731));
        assert_eq!(c28("CQ AAA"), Some(1760));
        assert_eq!(c28("CQ AAAA"), Some(21443));
        assert_eq!(c28("CQ ZZZZ"), Some(532443));
        assert!(
            std_call("KH1/KH7Z").is_none()
                && std_call("K1").is_none()
                && std_call("YW18FIFA").is_none()
        );
        assert_eq!(g15("FN20").unwrap(), 5 * 1800 + 13 * 100 + 20);
        assert_eq!(
            g25("IO91NP"),
            (8 * 18 * 100 + 14 * 100 + 91) * 576 + 13 * 24 + 15
        );
    }
}
