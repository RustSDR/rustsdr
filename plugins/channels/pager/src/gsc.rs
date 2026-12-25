//! GSC (Golay Sequential Code) pagers: 600 baud 2-FSK. A transmission is a preamble (a comma,
//! then 18 copies of one of ten Golay(23,12) preamble words), the start code, the address (two
//! Golay words: W1 names the group digits, W2 the address digits; sending either inverted gives
//! the function), then tone only, a voice message, or data blocks of eight interleaved BCH(15,7)
//! words carrying numeric (4-bit) or alpha (6-bit) characters. Golay words are sent bit by bit
//! twice, least significant bit first.
//!
//! Ported from multimon-ng `demod_gsc.c` (GPL-2.0-or-later, © Vasyl Samoilov, who credits Andreas
//! Eversberg's GSC encoder in osmocom-analog) and `bch.c` (the
//! Golay(23,12) and BCH(15,7) parts; public domain): code tables, address arithmetic, block
//! layout, character tables and the numeric/alpha scoring.
// shortcut: voice pages report the start only (not the end), and a new preamble inside a running
// transmission is not watched for; add both from `demod_gsc.c` if captures need them.

use crate::Page;

pub const BAUD: u32 = 600;
const COMMA: usize = 28;
const DUP: usize = 46;
const BLOCK: usize = 120;
const START_CODE: u16 = 713;
const ACTIVATION: u16 = 2563;
const MAX_BLOCKS: usize = 32;
/// Bits after the preamble lock that can still belong to the message.
const MAX_BITS: usize = 18 * DUP + 3 * (COMMA + 2 * DUP + 1) + MAX_BLOCKS * (BLOCK + 1) + 968;
/// The tone-only ending: eight 121-bit comma blocks.
const TONE_COMMA: usize = 121 * 8;

pub const PREAMBLES: [u16; 10] = [2030, 1628, 3198, 647, 191, 3315, 1949, 2540, 1560, 2335];
pub const WORD1: [u16; 50] = [
    721, 2731, 2952, 1387, 1578, 1708, 2650, 1747, 2580, 1376, 2692, 696, 1667, 3800, 3552, 3424, 1384, 3595, 876, 3124, 2285, 2608, 899, 3684, 3129, 2124, 1287, 2616, 1647, 3216, 375, 1232, 2824, 1840, 408,
    3127, 3387, 882, 3468, 3267, 1575, 3463, 3152, 2572, 1252, 2592, 1552, 835, 1440, 160,
];
const ALPHA: &[u8; 64] = b" !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\r]\0_";
const NUMERIC: &[u8; 16] = b"0123456789\0U -*\0";
const NUMERIC_SHIFT: &[u8; 16] = b"ABCDE FGHJ\0LNPR?";
/// Illegal A2A1A0 per G1G0 half (the W2 arithmetic would collide with reserved words).
const ILLEGAL_LOW: [u16; 16] = [0, 25, 51, 103, 206, 340, 363, 412, 445, 530, 642, 726, 782, 810, 825, 877];
const ILLEGAL_HIGH: [u16; 7] = [0, 292, 425, 584, 631, 841, 851];

/// Remainder of `cw` (`len` bits) divided by the generator `poly` of degree `deg`.
fn remainder(mut cw: u32, len: u32, poly: u32, deg: u32) -> u32 {
    for b in (deg..len).rev() {
        if cw >> b & 1 == 1 {
            cw ^= poly << (b - deg);
        }
    }
    cw
}

/// Codeword: data in the low bits, check bits above them.
fn code(data: u32, k: u32, poly: u32, deg: u32) -> u32 {
    data | remainder(data << deg, k + deg, poly, deg) << k
}

/// Error pattern per syndrome, lightest first, for errors of up to `t` bits; 0 = none.
fn syndromes(k: u32, poly: u32, deg: u32, t: u32) -> Vec<u32> {
    let n = k + deg;
    let mut table = vec![0u32; 1 << deg];
    let mut fill = |e: u32| {
        let s = remainder(e, n, poly, deg) as usize;
        if table[s] == 0 {
            table[s] = e;
        }
    };
    for i in 0..n {
        fill(1 << i);
    }
    for i in 0..n {
        for j in i + 1..n {
            fill(1 << i | 1 << j);
            if t >= 3 {
                for l in j + 1..n {
                    fill(1 << i | 1 << j | 1 << l);
                }
            }
        }
    }
    table
}

/// The data of a codeword and the bits corrected.
fn correct(cw: u32, k: u32, poly: u32, deg: u32, table: &[u32]) -> Option<(u32, u32)> {
    let syn = remainder(cw, k + deg, poly, deg);
    let e = if syn == 0 { 0 } else { Some(table[syn as usize]).filter(|&e| e != 0)? };
    Some(((cw ^ e) & ((1 << k) - 1), e.count_ones()))
}

/// Golay(23,12), x^11+x^9+x^7+x^6+x^5+x+1.
pub fn golay(data: u16) -> u32 {
    code(data as u32 & 0xFFF, 12, 0xC75, 11)
}

fn golay_correct(cw: u32) -> Option<(u16, u32)> {
    static T: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    correct(cw & 0x7F_FFFF, 12, 0xC75, 11, T.get_or_init(|| syndromes(12, 0xC75, 11, 3))).map(|(d, n)| (d as u16, n))
}

/// BCH(15,7), x^8+x^4+x^2+x+1.
pub fn bch(data: u8) -> u16 {
    code(data as u32 & 0x7F, 7, 0x117, 8) as u16
}

fn bch_correct(cw: u16) -> Option<(u8, u32)> {
    static T: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    correct(cw as u32 & 0x7FFF, 7, 0x117, 8, T.get_or_init(|| syndromes(7, 0x117, 8, 2))).map(|(d, n)| (d as u8, n))
}

/// The Golay word whose 46 doubled bits start at `p` (first copy of each bit).
fn dup_word(bits: &[u8], p: usize) -> u32 {
    (0..23).fold(0, |a, i| a | (bits[p + 2 * i] as u32) << i)
}

/// A2A1A0 from W2 within the given G1G0 half; `None` for an illegal address.
fn address_digits(w2: u16, high: bool) -> Option<u16> {
    let raw = w2.checked_sub(if high { 50 } else { 0 })?;
    let ap = raw / 100 * 100 + raw % 100 * 2;
    let (a2, a1, a0) = (ap / 200, ap / 20 % 10, ap / 2 % 10);
    let a = a2 * 100 + a1 * 10 + a0;
    let illegal: &[u16] = if high { &ILLEGAL_HIGH } else { &ILLEGAL_LOW };
    (a2 <= 9 && !illegal.contains(&a)).then_some(a)
}

/// The receiver after the slicer: hunts the preamble, then buffers the message and decodes it.
#[derive(Default)]
pub struct Gsc {
    /// The last 46 bits while hunting, newest at bit 0.
    shift: u64,
    /// The last preamble word seen while hunting: (index, inverted, in a row, bits ago).
    seen: Option<(usize, bool, u32, usize)>,
    /// Locked: (preamble index, inverted) and the bits since the lock, as received.
    lock: Option<(usize, bool)>,
    bits: Vec<u8>,
    /// Same bits in a row: a long run is the end of the transmission.
    run: usize,
}

impl Gsc {
    /// One bit (true = the higher frequency); the pages of a transmission once it is complete.
    pub fn push(&mut self, b: bool) -> Vec<Page> {
        let Some((pre, inv)) = self.lock else {
            self.shift = (self.shift << 1 | b as u64) & ((1 << DUP) - 1);
            // Bit i of the word is its first copy, 46 - 2i bits back.
            let word = (0..23).fold(0u32, |a, i| a | ((self.shift >> (DUP - 1 - 2 * i)) as u32 & 1) << i);
            if let Some(s) = &mut self.seen {
                s.3 += 1;
            }
            for inv in [false, true] {
                let Some(i) = golay_correct(word ^ if inv { 0x7F_FFFF } else { 0 }).and_then(|(d, _)| PREAMBLES.iter().position(|&p| p == d)) else { continue };
                // Three in a row, one word apart, lock: one alone matches noise every few hundred bits.
                // The same word one bit later reads the second copies: not a new word.
                let n = match self.seen {
                    Some((j, v, _, ago)) if (j, v) == (i, inv) && ago < DUP => return Vec::new(),
                    Some((j, v, n, DUP)) if (j, v) == (i, inv) => n + 1,
                    _ => 1,
                };
                if n < 3 {
                    self.seen = Some((i, inv, n, 0));
                    return Vec::new();
                }
                (self.lock, self.seen, self.run) = (Some((i, inv)), None, 0);
                self.bits.clear();
                return Vec::new();
            }
            return Vec::new();
        };
        self.run = if self.bits.last() == Some(&(b as u8)) { self.run + 1 } else { 0 };
        self.bits.push(b as u8);
        let end = self.run >= 48 || self.bits.len() >= MAX_BITS;
        // Try every 23 bits, and once more when the transmission ends.
        if !end && !self.bits.len().is_multiple_of(23) {
            return Vec::new();
        }
        // Batch mode inverts only the preamble, so its polarity does not tell the rest's: try both.
        let view = |flip: bool| self.bits.iter().map(|&x| x ^ flip as u8).collect::<Vec<_>>();
        let tries: Vec<_> = [inv, !inv].into_iter().map(|flip| decode(&view(flip), pre, end)).collect();
        let done = match tries.iter().find(|t| t.as_ref().is_some_and(|p| !p.is_empty())) {
            Some(t) => t.clone(),
            None if tries.iter().any(Option::is_none) => None,
            None => Some(Vec::new()),
        };
        match done {
            Some(pages) => {
                (self.lock, self.shift) = (None, 0);
                pages
            }
            None => Vec::new(),
        }
    }
}

/// The pages in `bits` (from just after a preamble word with index `pre`, polarity fixed).
/// `None` while more bits are needed (unless `force`).
pub fn decode(bits: &[u8], pre: usize, force: bool) -> Option<Vec<Page>> {
    let golay_at = |p: usize| (p + DUP <= bits.len()).then(|| golay_correct(dup_word(bits, p))).flatten();
    let data_at = |p: usize| golay_at(p).map(|(d, _)| d);
    // The start code (then its complement) follows the remaining preamble words and a comma.
    let start = (0..bits.len().saturating_sub(COMMA + 2 * DUP + 1)).find(|&p| data_at(p) == Some(START_CODE) && data_at(p + DUP + 1) == Some(START_CODE ^ 0xFFF));
    let Some(p) = start else { return (force || bits.len() > 19 * DUP + COMMA + 2 * DUP).then(Vec::new) };
    let mut pos = p + 2 * DUP + 1 + COMMA;
    // Either address word may be sent inverted.
    let word = |p: usize| [false, true].into_iter().filter_map(move |inv| (p + DUP <= bits.len()).then(|| golay_correct(dup_word(bits, p) ^ if inv { 0x7F_FFFF } else { 0 })).flatten().map(|(d, n)| (d, n, inv)));
    let w1 = |p: usize| word(p).find_map(|(d, n, inv)| WORD1.iter().position(|&w| w == d).map(|g| (g as u16, n, inv)));
    // Data: blocks of an inverted comma bit and 8 interleaved BCH words, the eighth a checksum.
    let block = |p: usize| -> Option<([u8; 8], u32)> {
        let mut d = [0u8; 8];
        let mut n = 0;
        for (k, v) in d.iter_mut().enumerate() {
            let cw = (0..15).fold(0u16, |a, j| a | (bits[p + 1 + j * 8 + k] as u16) << j);
            let (x, e) = bch_correct(cw)?;
            (*v, n) = (x, n + e);
        }
        let sum = d[..7].iter().fold(0u32, |s, &x| s + bch(x) as u32) as u8 & 0x7F;
        (sum == d[7]).then_some((d, n))
    };
    let mut pages = Vec::new();
    loop {
        // Address: W1, an inverted comma bit, W2.
        if pos + 2 * DUP + 1 > bits.len() {
            return force.then_some(pages);
        }
        let Some((g1g0, n1, inv1)) = w1(pos) else { return Some(pages) };
        pos += DUP + 1;
        let Some((g1g0, a, n2, inv2)) = word(pos).find_map(|(d, n, inv)| {
            let high = d % 100 >= 50;
            address_digits(d, high).map(|a| (g1g0 + if high { 50 } else { 0 }, a, n, inv))
        }) else {
            return Some(pages);
        };
        pos += DUP;
        let mut errors = n1 + n2;
        let function = (inv1 as u8) << 1 | inv2 as u8;
        let index = (pre as u16 + 10 - g1g0 % 10) % 10;
        let page = |kind: &str, suffix: u8, text: String, errors: u32| Page {
            protocol: "GSC".into(),
            baud: BAUD,
            address: (index as u64 * 100 + g1g0 as u64) * 10_000 + a as u64 * 10 + suffix as u64,
            function: function + 1,
            kind: kind.into(),
            text,
            errors_corrected: errors,
            freq_hz: 0.0,
            phase: String::new(),
        };
        let tone = || page("tone", b"9034"[function as usize] - b'0', String::new(), n1 + n2);
        // Voice: a comma and the activation code, then speech: nothing else follows.
        if data_at(pos + COMMA) == Some(ACTIVATION) {
            pages.push(page("voice", 1 + function, String::new(), errors));
            return Some(pages);
        }
        if pos + BLOCK + 1 > bits.len() {
            if !force {
                return None;
            }
            pages.push(tone());
            return Some(pages);
        }
        if block(pos).is_none() {
            // Tone only: a long comma, or straight on to the next address of a batch.
            if !force && bits.len() < pos + TONE_COMMA && w1(pos + COMMA).is_none() {
                return None;
            }
            pages.push(tone());
        } else {
            let mut streams = Vec::new();
            loop {
                if pos + BLOCK + 1 > bits.len() {
                    if !force {
                        return None;
                    }
                    break;
                }
                // A damaged block keeps its place, as zeros.
                let (d, n) = block(pos).unwrap_or(([0; 8], 0));
                errors += n;
                pos += BLOCK + 1;
                let s = d[..7].iter().enumerate().fold(0u64, |a, (k, &x)| a | (x as u64) << (7 * k));
                streams.push(s);
                if s >> 48 & 1 == 0 || streams.len() >= MAX_BLOCKS {
                    break;
                }
            }
            let (kind, text) = content(&streams);
            pages.push(page(kind, 5 + function, text, errors));
        }
        // Batch: after a comma, another address may follow, or the start code pair again.
        loop {
            if pos + COMMA + DUP > bits.len() {
                return force.then_some(pages);
            }
            if w1(pos + COMMA).is_some() {
                pos += COMMA;
                break;
            }
            if data_at(pos + COMMA) != Some(START_CODE) {
                return Some(pages);
            }
            pos += COMMA + 2 * DUP + 1;
        }
    }
}

/// Alpha (8 six-bit characters per block) or numeric (12 nibbles), whichever reads better.
fn content(streams: &[u64]) -> (&'static str, String) {
    let (mut alpha, mut alpha_fill) = (String::new(), 0i32);
    let (mut numeric, mut nibbles, mut numeric_fill, mut shifted) = (String::new(), Vec::new(), 0i32, false);
    for (b, s) in streams.iter().enumerate() {
        for i in 0..8 {
            let c = (s >> (6 * i) & 0x3F) as usize;
            if c == 0x3E {
                alpha_fill += 1;
            } else if ALPHA[c] == b'\r' {
                alpha.push('\n');
            } else if ALPHA[c] != 0 {
                alpha.push(ALPHA[c] as char);
            }
        }
        // Numeric messages are at most two blocks.
        if b < 2 {
            for i in 0..12 {
                let n = (s >> (4 * i) & 0xF) as usize;
                nibbles.push(n);
                match n {
                    0xA => numeric_fill += 1,
                    0xF => shifted = true,
                    _ => {
                        let c = if std::mem::take(&mut shifted) { NUMERIC_SHIFT[n] } else { NUMERIC[n] };
                        if c != 0 {
                            numeric.push(c as char);
                        }
                    }
                }
            }
        }
    }
    let alpha = alpha.trim_end().to_string();
    if streams.len() > 2 {
        return ("alpha", alpha);
    }
    let mut a_score: i32 = alpha.chars().map(|c| if c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ' { 3 } else if (' '..='~').contains(&c) { -2 } else { -5 }).sum();
    a_score += alpha_fill * alpha_fill * 2;
    let content: Vec<usize> = nibbles.into_iter().filter(|&n| n != 0xA).collect();
    let urgent = content.iter().filter(|&&n| n == 0xB).count() == 1 && content.first() == Some(&0xB);
    let mut n_score: i32 = content
        .iter()
        .enumerate()
        .map(|(i, &n)| match n {
            0..=9 if i < 12 => 5,
            0..=9 => 1,
            0xB if urgent => -1,
            0xB | 0xE => -15,
            _ => -2,
        })
        .sum();
    n_score += numeric_fill * numeric_fill;
    let is_numeric = if (a_score - n_score).abs() > 10 { n_score > a_score } else if numeric_fill != alpha_fill { numeric_fill > alpha_fill } else { n_score > a_score };
    if is_numeric { ("numeric", numeric.trim_end().to_string()) } else { ("alpha", alpha) }
}

/// Transmitter side, for tests and the demo radio: bits with 1 = the higher frequency.
pub mod synth {
    use super::*;

    fn comma(out: &mut Vec<bool>, n: usize) {
        out.extend((0..n).map(|i| i % 2 == 0));
    }

    fn dup(out: &mut Vec<bool>, word: u32, inverted: bool) {
        let w = if inverted { !word & 0x7F_FFFF } else { word };
        out.extend((0..23).flat_map(|i| [w >> i & 1 == 1; 2]));
    }

    /// An inverted comma bit: the opposite of the last bit sent.
    fn flip(out: &mut Vec<bool>) {
        let last = out.last().copied().unwrap_or(false);
        out.push(!last);
    }

    /// One page to the 7-digit `address` (index, two group digits, three address digits, and the
    /// function digit: 5–8 data, 9/0/3/4 tone, 1–4 voice). `text`: `Some((numeric, text))` for a
    /// data message, `None` for tone only.
    pub fn page(address: u32, text: Option<(bool, &str)>) -> Vec<bool> {
        transmission(&[(address, text)], false)
    }

    /// Pages after one preamble (taken from the first address); `batch` sends the preamble
    /// inverted, as batch-mode transmitters do.
    pub fn transmission(pages: &[(u32, Option<(bool, &str)>)], batch: bool) -> Vec<bool> {
        let digits = |address: u32| -> Vec<u16> { format!("{address:07}").bytes().map(|c| (c - b'0') as u16).collect() };
        let first = digits(pages[0].0);
        let mut out = Vec::new();
        comma(&mut out, COMMA);
        for _ in 0..18 {
            dup(&mut out, golay(PREAMBLES[((first[0] + first[2]) % 10) as usize]), batch);
        }
        comma(&mut out, COMMA);
        dup(&mut out, golay(START_CODE), false);
        flip(&mut out);
        dup(&mut out, golay(START_CODE), true);
        for (n, &(address, text)) in pages.iter().enumerate() {
            let d = digits(address);
            let (g1g0, a, suffix) = (d[1] * 10 + d[2], d[3] * 100 + d[4] * 10 + d[5], d[6] as u8);
            let function = match (text, suffix) {
                (Some(_), s) => s - 5,
                (None, s) => b"9034".iter().position(|&c| c - b'0' == s).unwrap_or(0) as u8,
            };
            let ap = a / 100 * 200 + a / 10 % 10 * 20 + a % 10 * 2;
            let w2 = ap / 100 * 100 + ap % 100 / 2 + if g1g0 >= 50 { 50 } else { 0 };
            comma(&mut out, COMMA);
            dup(&mut out, golay(WORD1[(g1g0 % 50) as usize]), function & 2 != 0);
            flip(&mut out);
            dup(&mut out, golay(w2), function & 1 != 0);
            if let Some((numeric, text)) = text {
                let (width, per, fill) = if numeric { (4, 12, 0xA) } else { (6, 8, 0x3E) };
                let table: &[u8] = if numeric { NUMERIC } else { ALPHA };
                let codes: Vec<u64> = text.bytes().map(|c| table.iter().position(|&t| t == if c == b'\n' { b'\r' } else { c }).unwrap_or(0) as u64).collect();
                let blocks: Vec<&[u64]> = codes.chunks(per).collect();
                for (b, chunk) in blocks.iter().enumerate() {
                    let mut s = (0..per).fold(0u64, |a, i| a | chunk.get(i).copied().unwrap_or(fill) << (width * i));
                    if b + 1 < blocks.len() {
                        s |= 1 << 48;
                    }
                    let mut d: Vec<u8> = (0..7).map(|k| (s >> (7 * k) & 0x7F) as u8).collect();
                    d.push((d.iter().map(|&x| bch(x) as u32).sum::<u32>() & 0x7F) as u8);
                    let cws: Vec<u16> = d.iter().map(|&x| bch(x)).collect();
                    flip(&mut out);
                    for j in 0..15 {
                        out.extend(cws.iter().map(|cw| cw >> j & 1 == 1));
                    }
                }
            }
            if n + 1 == pages.len() {
                comma(&mut out, if text.is_some() { 121 } else { TONE_COMMA });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_correct() {
        for d in [0u16, 713, 2563, 4095] {
            let mut cw = golay(d);
            assert_eq!(golay_correct(cw), Some((d, 0)));
            cw ^= 1 << 3 | 1 << 11 | 1 << 22;
            assert_eq!(golay_correct(cw), Some((d, 3)));
        }
        // multimon-ng's table gives this codeword for the start code.
        assert_eq!(golay(713), 0x2032C9);
        assert_eq!(bch(5), 0x2585);
        assert_eq!(bch_correct(bch(100) ^ 0b100_0000_0001), Some((100, 2)));
        // Three errors are beyond BCH(15,7): never read back as the data sent.
        assert_ne!(bch_correct(bch(100) ^ 0b111).map(|r| r.0), Some(100));
    }

    fn run(bits: &[bool], inverted: bool) -> Vec<Page> {
        let mut g = Gsc::default();
        // Noise first, so the hunt starts mid-stream.
        let noise = (0..300u32).map(|i| i.wrapping_mul(2_654_435_761) >> 13 & 1 == 1);
        noise.chain(bits.iter().copied()).chain(std::iter::repeat_n(false, 60)).flat_map(|b| g.push(b != inverted)).collect()
    }

    /// The addresses and messages multimon-ng's test suite expects from its GSC capture.
    #[test]
    fn decodes_the_reference_messages() {
        for (address, text, kind) in [
            (2_345_675, Some((true, "555-1234")), "numeric"),
            (3_456_785, Some((true, "123456789012345678901234")), "numeric"),
            (3_333_335, Some((false, "CALL 555-1234")), "alpha"),
            (1_234_565, Some((false, "THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG")), "alpha"),
            (5_050_059, None, "tone"),
            (2_345_684, None, "tone"),
        ] {
            for inverted in [false, true] {
                let p = run(&synth::page(address, text), inverted);
                assert_eq!(p.len(), 1, "{address}: {p:?}");
                assert_eq!((p[0].address, p[0].kind.as_str(), p[0].text.as_str()), (address as u64, kind, text.map_or("", |t| t.1)), "{address} {inverted}");
            }
        }
    }

    /// Several addresses after one inverted preamble, as the Swiss financial service sends them.
    #[test]
    fn decodes_a_batch() {
        let pages = [(11_015, Some((false, "CHF 1.5347/52"))), (10_015, Some((false, "CHF1.5347/52 DEM1.6699/06"))), (10_119, None), (11_016, Some((true, "0123")))];
        for inverted in [false, true] {
            let p = run(&synth::transmission(&pages, true), inverted);
            let got: Vec<_> = p.iter().map(|p| (p.address as u32, p.text.as_str())).collect();
            assert_eq!(got, pages.iter().map(|&(a, t)| (a, t.map_or("", |t| t.1))).collect::<Vec<_>>(), "{inverted}");
        }
    }

    #[test]
    fn corrects_bit_errors_and_drops_noise() {
        let mut bits = synth::page(3_333_335, Some((false, "CALL 555-1234")));
        // Two errors in one BCH word and one in each copy of a Golay bit.
        // The last data block ends 121 bits before the end; W1 starts at bit 1005.
        let n = bits.len();
        for i in [n - 200, n - 192, 1_005 + 4, 1_005 + 10] {
            bits[i] = !bits[i];
        }
        let p = run(&bits, false);
        assert_eq!((p[0].text.as_str(), p[0].errors_corrected > 0), ("CALL 555-1234", true), "{p:?}");
        // Noise alone never locks into a page.
        let noise: Vec<bool> = (0..20_000u32).map(|i| (i.wrapping_mul(2_246_822_519) >> 7) & 1 == 1).collect();
        assert!(run(&noise, false).is_empty());
    }
}
