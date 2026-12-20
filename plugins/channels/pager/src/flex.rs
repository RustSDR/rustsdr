//! FLEX paging: receiver and decoder.
//!
//! Ported from multimon-ng `demod_flex_next.c` (GPL-3.0-or-later, © Free Software Foundation,
//! Craig Shelley, Vasyl Samoilov and the multimon-ng authors): the symbol clock and slicer, Sync 1
//! and the Frame Information Word, the phase layout of each mode, the block, address and vector
//! fields, long addresses, the message types, fragment reassembly and the K and signature checks.
//!
//! - 1.875 s frames. Sync 1 at 1600 baud 2-level: a 16-bit A code naming the mode, the marker
//!   0xA6C6AAAA and the A code inverted (a 1 is the low tone here), 16 bits, then the FIW (a 1 is
//!   the high tone from here on). Then 25 ms of Sync 2 and 11 blocks of 160 ms at the mode's speed.
//! - Modes (A code: baud, levels): 0x870C 1600/2, 0xB068 1600/4, 0x7B18 3200/2, 0xDEA0 and
//!   0x4C7C 3200/4. That is 1600, 3200, 3200 and 6400 bit/s. 4-level FSK sends ±4.8 kHz outer
//!   and ±1.6 kHz inner symbols, Gray coded (+outer 10, +inner 11, −inner 01, −outer 00).
//! - At 1600 baud the first bit of each symbol goes to phase A and the second to phase C. At
//!   3200 baud even symbols go to A (and B), odd ones to C (and D).
//! - 32-bit words: 21 information bits sent first, then BCH(31,21) check bits and even parity
//!   (the POCSAG code with the bit order reversed). Each block holds 8 words per phase,
//!   interleaved bit by bit.
//! - Per phase: the Block Information Word, the address field (one word per short address, two
//!   per long address), one vector word per address word, then the message words.
//!
//! Not ported: group pages are shown under their temporary address, not resolved to the member
//! capcodes; secure and instruction vectors, duplicate merging, the second (integrate-and-dump)
//! slicer and network time are left out.

use super::{Page, TRUNCATED, correct, encode};

/// Data rates (bit/s) FLEX can run at.
pub const BPS: [u32; 3] = [1600, 3200, 6400];
/// Sync 1 A codes: (code, baud, levels).
const MODES: [(u16, u32, u32); 5] = [
    (0x870C, 1600, 2),
    (0xB068, 1600, 4),
    (0x7B18, 3200, 2),
    (0xDEA0, 3200, 4),
    (0x4C7C, 3200, 4),
];
const MARKER: u32 = 0xA6C6_AAAA;
const WORDS: usize = 88;
/// Information bits of an idle word.
const IDLE: u32 = 0x1F_FFFF;
const BCD: &[u8; 16] = b"0123456789.U -][";
const PHASE_NAMES: [&str; 4] = ["A", "B", "C", "D"];
/// 4-level slicing threshold as a share of the outer level.
const SLICE: f32 = 0.667;
/// Symbols without a zero crossing before the symbol clock counts as lost.
const TIMEOUT: u32 = 100;
/// The next fragment of a page may come this many frames later.
const FRAGMENT_FRAMES: f64 = 32.0;
const FRAME_S: f64 = 1.875;
/// Highest long-address capcode.
const MAX_CAPCODE: u64 = 4_297_068_542;

/// 21 information bits → the transmitted word (bit 0 first).
pub fn word(info: u32) -> u32 {
    encode((info & 0x1F_FFFF).reverse_bits() >> 11).reverse_bits()
}

/// Corrects a received word (bit 0 first); its 21 information bits and the errors fixed.
pub fn info(w: u32) -> Option<(u32, u32)> {
    let (c, n) = correct(w.reverse_bits())?;
    Some(((c >> 11).reverse_bits() >> 11, n))
}

/// The 4-bit checksum of FIW, BIW and vector words: all nibbles plus bit 20 sum to 0xF.
fn checksum_ok(info: u32) -> bool {
    ((0..5).map(|k| info >> (4 * k) & 0xF).sum::<u32>() + (info >> 20)) % 16 == 15
}

/// Sets bits 0–3 so that [`checksum_ok`] holds.
fn with_checksum(info: u32) -> u32 {
    let info = info & 0x1F_FFF0;
    let sum: u32 = (1..5).map(|k| info >> (4 * k) & 0xF).sum::<u32>() + (info >> 20);
    info | (0xF - sum % 16)
}

/// Sum of a word's 8-, 8- and 5-bit groups, for the K checksums.
fn groups(w: u32) -> u32 {
    (w & 0xFF) + (w >> 8 & 0xFF) + (w >> 16 & 0x1F)
}

/// Phases a mode carries.
fn phases(baud: u32, levels: u32) -> &'static [usize] {
    match (baud, levels) {
        (1600, 2) => &[0],
        (1600, _) | (_, 2) => &[0, 2],
        _ => &[0, 1, 2, 3],
    }
}

/// The phases the two bits of symbol `k` go to.
fn layout(baud: u32, k: usize) -> (usize, usize) {
    match (baud, k % 2) {
        (1600, _) => (0, 2),
        (_, 0) => (0, 1),
        _ => (2, 3),
    }
}

/// Sync 1 in the last 64 bits: the mode's (baud, levels).
fn sync_mode(b: u64) -> Option<(u32, u32)> {
    let (code, marker, inv) = ((b >> 48) as u16, (b >> 16) as u32, !(b as u16));
    ((marker ^ MARKER).count_ones() < 4 && (code ^ inv).count_ones() < 4)
        .then(|| MODES.iter().find(|m| (m.0 ^ code).count_ones() < 4))
        .flatten()
        .map(|m| (m.1, m.2))
}

#[derive(PartialEq)]
enum State {
    Sync1,
    Fiw,
    Sync2,
    Data,
}

/// An alphanumeric page whose later fragments are still to come.
struct Pending {
    page: Page,
    /// Message number N.
    n: u32,
    /// The F field the next fragment should carry.
    next_f: u32,
    /// Received signature and the character sum so far; `None` once a word was lost.
    sig: Option<(u32, u32)>,
    /// Sample index it was last added to.
    at: u64,
}

/// FLEX receiver on FM-demodulated audio (normalised so ±4.5 kHz = ±1).
pub struct Flex {
    rate: f64,
    n: u64,
    // Symbol clock and slicer.
    baud: u32,
    phase: f64,
    zero: f32,
    envelope: f32,
    /// Mean of the middle of each symbol, for the last 64 symbols.
    acc: (f32, u32),
    means: std::collections::VecDeque<f32>,
    last: f32,
    votes: [u32; 4],
    locked: bool,
    lock_buf: u64,
    timeout: u32,
    // Frame.
    state: State,
    sync: u64,
    inv: bool,
    mode: (u32, u32),
    count: usize,
    fiw: u32,
    words: [[u32; WORDS]; 4],
    bit: usize,
    odd: bool,
    /// Carrier offset measured on Sync 1.
    freq_hz: f32,
    pending: Vec<Pending>,
}

impl Flex {
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            n: 0,
            baud: 1600,
            phase: 0.0,
            zero: 0.0,
            envelope: 0.0,
            acc: (0.0, 0),
            means: Default::default(),
            last: 0.0,
            votes: [0; 4],
            locked: false,
            lock_buf: 0,
            timeout: 0,
            state: State::Sync1,
            sync: 0,
            inv: false,
            mode: (1600, 2),
            count: 0,
            fiw: 0,
            words: [[0; WORDS]; 4],
            bit: 0,
            odd: false,
            freq_hz: 0.0,
            pending: Vec::new(),
        }
    }

    /// One audio sample; returns the pages of a frame once it has been received.
    pub fn push(&mut self, a: f32, inverted: Option<bool>) -> Vec<Page> {
        self.n += 1;
        if self.state == State::Sync1 {
            // 10 ms DC filter for the symbol clock; Sync 1 then sets the level exactly.
            let k = (self.rate * 0.010) as f32;
            self.zero = (self.zero * k + a) / (k + 1.0);
        }
        let x = a - self.zero;
        if !self.locked {
            (self.baud, self.timeout, self.state) = (1600, 0, State::Sync1);
        }
        let p = self.phase;
        if p > 0.25 && p < 0.75 {
            self.acc = (self.acc.0 + a, self.acc.1 + 1);
        }
        // Majority vote over the middle 80 % of the symbol.
        if p > 0.1 && p < 0.9 {
            let t = self.envelope * SLICE;
            let s = match x {
                x if x > t => 3,
                x if x > 0.0 => 2,
                x if x < -t => 0,
                _ => 1,
            };
            self.votes[s] += 1;
        }
        // A zero crossing pulls the clock towards the nearest symbol edge.
        if (self.last < 0.0) != (x < 0.0) {
            let err = if p < 0.5 { p } else { p - 1.0 };
            self.phase -= err * if self.locked { 0.045 } else { 0.05 };
            self.timeout = 0;
        }
        self.last = x;
        self.phase += self.baud as f64 / self.rate;
        if self.phase <= 1.0 {
            return Vec::new();
        }
        self.phase -= 1.0;
        self.means.push_back(self.acc.0 / self.acc.1.max(1) as f32);
        if self.means.len() > 64 {
            self.means.pop_front();
        }
        self.acc = (0.0, 0);
        let sym = (0..4).rev().max_by_key(|&j| self.votes[j]).unwrap_or(0);
        self.votes = [0; 4];
        let mut out = Vec::new();
        if self.locked {
            self.symbol(sym, inverted, &mut out);
        } else {
            // Lock on 24 symbols of 1010… bit sync.
            self.lock_buf = self.lock_buf << 2 | (sym ^ 1) as u64;
            let d = (self.lock_buf ^ 0x6666_6666_6666_6666) & ((1 << 48) - 1);
            if d == 0 || d == (1 << 48) - 1 {
                (self.locked, self.lock_buf) = (true, 0);
            }
        }
        self.timeout += 1;
        if self.timeout > TIMEOUT {
            if self.locked && self.state == State::Data && self.count > 0 {
                out.extend(self.decode());
            }
            self.locked = false;
        }
        out
    }

    fn symbol(&mut self, sym: usize, inverted: Option<bool>, out: &mut Vec<Page>) {
        let rect = if self.inv { 3 - sym } else { sym };
        match self.state {
            State::Sync1 => {
                self.sync = self.sync << 1 | (sym < 2) as u64;
                for inv in [false, true] {
                    if inverted.is_some_and(|i| i != inv) {
                        continue;
                    }
                    let b = if inv { !self.sync } else { self.sync };
                    if let Some(mode) = sync_mode(b) {
                        // Sync 1 holds as many ones as zeros: its mean is the carrier, its
                        // spread the outer level. (multimon-ng uses a 10 ms filter, which the
                        // sync word itself pulls off.)
                        let m = &self.means;
                        self.zero = m.iter().sum::<f32>() / m.len() as f32;
                        self.envelope =
                            m.iter().map(|v| (v - self.zero).abs()).sum::<f32>() / m.len() as f32;
                        (self.inv, self.mode, self.state) = (inv, mode, State::Fiw);
                        (self.count, self.fiw) = (0, 0);
                        break;
                    }
                }
            }
            State::Fiw => {
                self.count += 1;
                if self.count >= 16 {
                    self.fiw = self.fiw >> 1 | ((rect > 1) as u32) << 31;
                }
                if self.count == 48 {
                    self.count = 0;
                    self.state = match info(self.fiw).filter(|&(i, _)| checksum_ok(i)) {
                        Some(_) => {
                            self.baud = self.mode.0;
                            self.freq_hz = self.zero * super::DEVIATION as f32;
                            State::Sync2
                        }
                        None => State::Sync1,
                    };
                }
            }
            State::Sync2 => {
                self.count += 1;
                // shortcut: Sync 2 is counted blind; multimon-ng also finds its C pattern to fix
                // an off-by-one symbol boundary. Upgrade if real frames lose their first word.
                if self.count == self.baud as usize * 25 / 1000 {
                    (self.state, self.count) = (State::Data, 0);
                    (self.words, self.bit, self.odd) = ([[0; WORDS]; 4], 0, false);
                }
            }
            State::Data => {
                let (a, b) = (rect > 1, rect == 1 || rect == 2);
                let (pa, pb) = layout(self.baud, self.odd as usize);
                let i = (self.bit >> 5 & !7) | (self.bit & 7);
                for (p, v) in [(pa, a), (pb, b)] {
                    self.words[p][i] = self.words[p][i] >> 1 | (v as u32) << 31;
                }
                if self.baud == 1600 || self.odd {
                    self.bit += 1;
                }
                self.odd = self.baud != 1600 && !self.odd;
                self.count += 1;
                if self.count == self.baud as usize * 1760 / 1000 {
                    out.extend(self.decode());
                    (self.baud, self.state, self.count) = (1600, State::Sync1, 0);
                }
            }
        }
    }

    /// The pages of the frame just received, fragments joined.
    fn decode(&mut self) -> Vec<Page> {
        let (baud, levels) = self.mode;
        let bps = baud * levels / 2;
        let mut out = Vec::new();
        let wait = (FRAGMENT_FRAMES * FRAME_S * self.rate) as u64;
        let n = self.n;
        self.pending.retain_mut(|p| {
            let keep = n - p.at < wait;
            if !keep {
                p.page.text += TRUNCATED;
                out.push(p.page.clone());
            }
            keep
        });
        for &p in phases(baud, levels) {
            for piece in parse(&self.words[p], bps, p, self.freq_hz) {
                out.extend(self.assemble(piece));
            }
        }
        for p in &mut out {
            p.text = p.text.trim().into();
        }
        out
    }

    /// Joins fragments of alphanumeric pages (F/C flags and message number of the header).
    fn assemble(&mut self, pc: Piece) -> Vec<Page> {
        let Some(fr) = pc.frag else {
            return vec![pc.page];
        };
        let (mut page, mut sig, mut out) = (pc.page, fr.sig, Vec::new());
        let initial = fr.f == 3;
        let mut gap = false;
        let found = self
            .pending
            .iter()
            .position(|p| p.page.address == page.address && p.n == fr.n);
        match found.map(|k| self.pending.remove(k)) {
            // A new message replaces one whose end never came.
            Some(mut old) if initial => {
                old.page.text += TRUNCATED;
                out.push(old.page);
            }
            Some(old) => {
                gap = fr.f != old.next_f;
                let mark = if gap { TRUNCATED } else { "" };
                page.text = format!("{}{mark}{}", old.page.text, page.text);
                page.errors_corrected += old.page.errors_corrected;
                sig = old.sig.zip(sig).map(|((rx, a), (_, b))| (rx, a + b));
            }
            // Its start was lost.
            None if !initial => {
                page.text = format!("{}{}", TRUNCATED.trim_start(), page.text);
                sig = None;
            }
            None => {}
        }
        if fr.more {
            let next_f = if initial { 0 } else { (fr.f + 1) % 3 };
            self.pending.push(Pending {
                page,
                n: fr.n,
                next_f,
                sig,
                at: self.n,
            });
            return out;
        }
        // The signature covers every character of the message.
        if let Some((rx, sum)) = sig.filter(|_| !gap)
            && rx != !sum & 0x7F
        {
            if initial {
                return out; // a whole page that fails is a wrong decode
            }
            page.text += TRUNCATED;
        }
        out.push(page);
        out
    }
}

/// Fragment fields of an alphanumeric piece.
struct Frag {
    /// Message number N.
    n: u32,
    /// F: 3 for the first piece, then 0, 1, 2, 0, …
    f: u32,
    /// C: more pieces follow.
    more: bool,
    /// Received signature (first piece) and the sum of this piece's characters; `None` if a
    /// word was lost.
    sig: Option<(u32, u32)>,
}

struct Piece {
    page: Page,
    frag: Option<Frag>,
}

/// The pages in one phase of a frame.
fn parse(words: &[u32; WORDS], bps: u32, phase: usize, freq_hz: f32) -> Vec<Piece> {
    let dec: Vec<Option<(u32, u32)>> = words.iter().map(|&w| info(w)).collect();
    let get = |i: usize| dec.get(i).copied().flatten();
    let Some((biw, _)) = get(0).filter(|&(b, _)| checksum_ok(b)) else {
        return Vec::new();
    };
    let (aoff, voff) = (1 + (biw >> 8 & 3) as usize, (biw >> 10 & 0x3F) as usize);
    if voff < aoff {
        return Vec::new();
    }
    let vectors = (voff - aoff).min(WORDS - voff);
    let mut out = Vec::new();
    let (mut i, mut used) = (aoff, 0);
    while i < voff {
        // A lost address word still tells its width by its received bits.
        let a = get(i).map_or(words[i] & IDLE, |(a, _)| a);
        let long = (1..=0x8000).contains(&a) || (0x1F_7FFF..=0x1F_FFFE).contains(&a);
        let piece = (|| {
            let (a, ea) = get(i).filter(|&(a, _)| a != 0 && a != IDLE)?;
            let (address, ea) = if long {
                let (w2, e2) = get(i + 1).filter(|_| i + 1 < voff)?;
                (long_capcode(a, w2)?, ea + e2)
            } else if (0x1F_0001..=0x1F_27FF).contains(&a) || (0x1F_7820..=0x1F_7FFE).contains(&a) {
                return None; // reserved
            } else {
                ((a - 0x8000) as u64, ea)
            };
            let page = |kind: &str, function: u32, text: String, errors: u32| Page {
                protocol: "FLEX".into(),
                baud: bps,
                address,
                function: function as u8,
                kind: kind.into(),
                text,
                errors_corrected: errors,
                freq_hz,
                phase: PHASE_NAMES[phase].into(),
            };
            let j = voff + used;
            if used >= vectors || j >= WORDS {
                // Tone-only addresses have no vector word.
                return (!long).then(|| Piece {
                    page: page("tone", 2, String::new(), ea),
                    frag: None,
                });
            }
            let (v, ev) = get(j)?;
            let vtype = v >> 4 & 7;
            let errs = ea + ev;
            if vtype == 2 {
                let (kind, text, errs) = short_message(v, long.then(|| get(j + 1)), errs)?;
                return Some(Piece {
                    page: page(kind, 2, text, errs),
                    frag: None,
                });
            }
            // Secure and instruction vectors carry no page for the user.
            if vtype < 3 {
                return None;
            }
            let numeric = matches!(vtype, 3 | 4 | 7);
            let b = (v >> 7 & 0x7F) as usize;
            let total = if numeric {
                (v >> 14 & 7) + 1
            } else {
                v >> 14 & 0x7F
            } as usize;
            if total == 0 {
                return None;
            }
            // A long address carries the first message word in its second vector word.
            let idx: Vec<usize> = if long {
                std::iter::once(j + 1)
                    .chain(b..b + total - 1)
                    .filter(|&k| k < WORDS)
                    .collect()
            } else {
                (b..b + total).filter(|&k| k < WORDS).collect()
            };
            let msg: Vec<Option<u32>> = idx.iter().map(|&k| get(k).map(|w| w.0)).collect();
            let errs = errs + idx.iter().filter_map(|&k| get(k)).map(|w| w.1).sum::<u32>();
            Some(match vtype {
                5 => {
                    let (text, frag) = alpha(&msg)?;
                    Piece {
                        page: page("alpha", 5, text, errs),
                        frag: Some(frag),
                    }
                }
                6 => Piece {
                    page: page("binary", 6, binary(&msg)?, errs),
                    frag: None,
                },
                _ => Piece {
                    page: page("numeric", vtype, numeric_text(&msg, v, vtype)?, errs),
                    frag: None,
                },
            })
        })();
        out.extend(piece);
        let step = if long { 2 } else { 1 };
        (i, used) = (i + step, used + step);
    }
    out
}

/// Capcode of a long address from its two words.
fn long_capcode(w1: u32, w2: u32) -> Option<u64> {
    let (w1, w2) = (w1 as u64, w2 as u64);
    let la1 = (1..=0x8000).contains(&w1);
    let la2 = |w: u64| (2_064_383..=2_097_150).contains(&w);
    let la34 = (1_966_081..=2_031_616).contains(&w2);
    let c = if la1 && la2(w2) {
        w1 + (2_097_151 - w2) * 32_768 + 2_068_480
    } else if la1 && la34 {
        w1 + (w2 - 1_933_312) * 32_768 + 2_068_480
    } else if la2(w1) && la34 {
        (w1 - 2_064_383) + (w2 - 1_867_776) * 32_768 + 2_068_479
    } else {
        return None;
    };
    (c <= MAX_CAPCODE).then_some(c)
}

/// Header word, then the text words. Drops a page whose K checksum fails on clean words; lost
/// words show as "???".
fn alpha(msg: &[Option<u32>]) -> Option<(String, Frag)> {
    let (&h, body) = msg.split_first()?;
    let h = h?;
    let (f, more, n) = (h >> 11 & 3, h >> 10 & 1 == 1, h >> 13 & 0x3F);
    let clean = body.iter().all(Option::is_some);
    let k = !body
        .iter()
        .flatten()
        .fold(groups(h & !0x3FF), |s, &w| s + groups(w))
        & 0x3FF;
    if clean && k != h & 0x3FF {
        return None;
    }
    let (mut text, mut rx, mut sum) = (String::new(), 0, 0);
    for (i, w) in body.iter().enumerate() {
        let Some(w) = *w else {
            text += "???";
            continue;
        };
        for slot in 0..3 {
            let c = w >> (7 * slot) & 0x7F;
            if i == 0 && slot == 0 && f == 3 {
                rx = c;
                continue;
            }
            if c != 3 {
                sum += c;
            }
            let c = c as u8 as char;
            if c == '\n' || c == '\t' || c.is_ascii_graphic() || c == ' ' {
                text.push(c);
            }
        }
    }
    Some((
        text,
        Frag {
            n,
            f,
            more,
            sig: clean.then_some((rx, sum)),
        },
    ))
}

/// Digits, 4 bits each sent first-bit-low, after the 2 checksum bits (10 header bits for numbered
/// numeric). Drops a page whose 6-bit K checksum fails on clean words.
fn numeric_text(msg: &[Option<u32>], v: u32, vtype: u32) -> Option<String> {
    let first = (*msg.first()?)?;
    if msg.iter().all(Option::is_some) {
        let s = msg
            .iter()
            .flatten()
            .enumerate()
            .fold(0, |s, (i, &w)| s + groups(if i == 0 { w & !3 } else { w }))
            & 0xFF;
        let k = !((s & 0x3F) + (s >> 6)) & 0x3F;
        if k != ((first & 3) << 4 | (v >> 17 & 0xF)) {
            return None;
        }
    }
    let bits: Vec<Option<bool>> = msg
        .iter()
        .flat_map(|w| (0..21).map(move |b| w.map(|w| w >> b & 1 == 1)))
        .collect();
    let skip = if vtype == 7 { 10 } else { 2 };
    let text: String = bits[skip..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            c.iter()
                .rev()
                .try_fold(0, |d, b| b.map(|b| d << 1 | b as usize))
                .map_or('?', |d| BCD[d] as char)
        })
        .collect();
    Some(text.trim_end().to_string())
}

/// Short message vector: 3 digits (8 with a long address) or a source code; all spaces = tone.
fn short_message(
    v: u32,
    second: Option<Option<(u32, u32)>>,
    errs: u32,
) -> Option<(&'static str, String, u32)> {
    let digits = |w: u32, from: u32, n: u32| {
        (0..n).map(move |k| BCD[(w >> (from + 4 * k) & 0xF) as usize] as char)
    };
    match v >> 7 & 3 {
        0 => {
            let mut t: String = digits(v, 9, 3).collect();
            let mut errs = errs;
            match second {
                Some(Some((w, e))) => {
                    t.extend(digits(w, 0, 5));
                    errs += e;
                }
                Some(None) => t += "?????",
                None => {}
            }
            let t = t.trim_end().to_string();
            Some(if t.is_empty() {
                ("tone", t, errs)
            } else {
                ("numeric", t, errs)
            })
        }
        1 | 2 => Some(("tone", format!("source {}", v >> 9 & 7), errs)),
        _ => None,
    }
}

/// Binary message: the words after the header, in hex.
fn binary(msg: &[Option<u32>]) -> Option<String> {
    msg.first()?.as_ref()?;
    Some(
        msg[1..]
            .iter()
            .map(|w| w.map_or("??????".into(), |w| format!("{w:06X}")))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// One page: (phase 0–3, capcode, kind, text). Kind is "numeric", "tone", "alpha", or
    /// "alpha k/n" to send part k of n of the text as fragment k (one per frame).
    pub type FlexPage<'a> = (usize, u32, &'a str, &'a str);

    /// Address words of a capcode: one for a short address, two for a long one.
    fn address_words(capcode: u32) -> Vec<u32> {
        if capcode <= 0x1F_7FFE - 0x8000 {
            return vec![capcode + 0x8000];
        }
        let c = capcode - 2_068_481;
        let (w1, q) = (c % 32_768 + 1, c / 32_768);
        assert!((1..=98_304).contains(&q), "not a FLEX capcode");
        vec![
            w1,
            if q <= 32_768 {
                2_097_151 - q
            } else {
                q + 1_933_312
            },
        ]
    }

    /// Message words (first = header or first digits) and the vector word without its start and
    /// checksum.
    fn message(kind: &str, text: &str) -> (Vec<u32>, u32) {
        match kind {
            "tone" => (Vec::new(), 2 << 4 | 0xCCC << 9),
            "numeric" => {
                let mut bits = vec![0, 0];
                for c in text.bytes() {
                    let d = BCD.iter().position(|&b| b == c).expect("a FLEX digit") as u32;
                    bits.extend((0..4).map(|k| d >> k & 1));
                }
                while !bits.len().is_multiple_of(21) {
                    bits.push([0, 0, 1, 1][(bits.len() - 2) % 4]);
                }
                let mut w: Vec<u32> = bits
                    .chunks(21)
                    .map(|c| c.iter().rev().fold(0, |a, &b| a << 1 | b))
                    .collect();
                let s = w.iter().map(|&w| groups(w)).sum::<u32>() & 0xFF;
                let k = !((s & 0x3F) + (s >> 6)) & 0x3F;
                w[0] |= k >> 4;
                let n = w.len() as u32 - 1;
                (w, 3 << 4 | (n | (k & 0xF) << 3) << 14)
            }
            _ => {
                let (part, parts) = kind
                    .strip_prefix("alpha ")
                    .and_then(|p| p.split_once('/'))
                    .map_or((1, 1), |(k, n)| (k.parse().unwrap(), n.parse().unwrap()));
                let chars: Vec<u32> = text.bytes().map(u32::from).collect();
                let size = chars.len().div_ceil(parts);
                let mine = chars.chunks(size.max(1)).nth(part - 1).unwrap_or_default();
                let (f, more) = (
                    if part == 1 { 3 } else { (part as u32 - 2) % 3 },
                    part < parts,
                );
                let mut c: Vec<u32> = if part == 1 {
                    vec![!chars.iter().sum::<u32>() & 0x7F]
                } else {
                    Vec::new()
                };
                c.extend(mine);
                while !c.len().is_multiple_of(3) {
                    c.push(3);
                }
                let mut w = vec![(more as u32) << 10 | f << 11 | 5 << 13];
                w.extend(c.chunks(3).map(|c| c[0] | c[1] << 7 | c[2] << 14));
                w[0] |= !w.iter().map(|&w| groups(w)).sum::<u32>() & 0x3FF;
                let n = w.len() as u32;
                (w, 5 << 4 | n << 14)
            }
        }
    }

    /// One phase of a frame: 88 words of information bits.
    pub(crate) fn phase_words(pages: &[FlexPage]) -> Vec<u32> {
        let addrs: Vec<Vec<u32>> = pages.iter().map(|p| address_words(p.1)).collect();
        let voff = 1 + addrs.iter().map(Vec::len).sum::<usize>();
        let mut mf = voff + (voff - 1);
        let mut w = vec![with_checksum((voff as u32) << 10)];
        w.extend(addrs.iter().flatten());
        let mut msgs = Vec::new();
        for (p, a) in pages.iter().zip(&addrs) {
            let (mut body, v) = message(p.2, p.3);
            let long = a.len() == 2;
            let second = if long {
                Some(if body.is_empty() {
                    0xC_CCCC
                } else {
                    body.remove(0)
                })
            } else {
                None
            };
            // A tone vector carries digits where others carry the message start.
            w.push(with_checksum(if v >> 4 & 7 == 2 {
                v
            } else {
                v | (mf as u32) << 7
            }));
            w.extend(second);
            mf += body.len();
            msgs.extend(body);
        }
        w.extend(msgs);
        assert!(w.len() <= WORDS, "too much for one FLEX frame");
        w.resize(WORDS, IDLE);
        w
    }

    /// One frame as (level, baud) symbols: level ±1 = ±4.8 kHz, ±1/3 the 4-level inner symbols;
    /// positive = high frequency. `errors(k)` is XORed into transmitted word `k` of each phase.
    pub fn flex_frame(
        bps: u32,
        levels: u32,
        cycle: u32,
        frame: u32,
        pages: &[FlexPage],
        errors: &dyn Fn(usize) -> u32,
    ) -> Vec<(f32, u32)> {
        let baud = bps * 2 / levels;
        let code = MODES
            .iter()
            .find(|m| (m.1, m.2) == (baud, levels))
            .expect("a FLEX mode")
            .0;
        let s = (code as u64) << 48 | (MARKER as u64) << 16 | !code as u64;
        let dots = |n: usize| (0..n).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 });
        // Sync 1 sends a 1 as the low tone.
        let mut out: Vec<(f32, u32)> = dots(32)
            .chain(
                (0..64)
                    .rev()
                    .map(|b| if s >> b & 1 == 1 { -1.0 } else { 1.0 }),
            )
            .chain(dots(16))
            .map(|l| (l, 1600))
            .collect();
        let fiw = word(with_checksum(cycle << 4 | frame << 8));
        out.extend((0..32).map(|b| (if fiw >> b & 1 == 1 { 1.0 } else { -1.0 }, 1600)));
        out.extend(dots(baud as usize * 25 / 1000).map(|l| (l, baud)));
        let streams: Vec<Vec<bool>> = (0..4)
            .map(|p| {
                let mine: Vec<FlexPage> = pages.iter().filter(|pg| pg.0 == p).copied().collect();
                let words: Vec<u32> = phase_words(&mine)
                    .iter()
                    .enumerate()
                    .map(|(k, &i)| word(i) ^ errors(k))
                    .collect();
                (0..WORDS * 32)
                    .map(|i| {
                        let (blk, q) = (i / 256, i % 256);
                        words[blk * 8 + q % 8] >> (q / 8) & 1 == 1
                    })
                    .collect()
            })
            .collect();
        let mut pos = [0usize; 4];
        for k in 0..baud as usize * 1760 / 1000 {
            let mut take = |p: usize| {
                pos[p] += 1;
                streams[p][pos[p] - 1]
            };
            let (pa, pb) = layout(baud, k);
            let level = match (take(pa), levels == 4 && take(pb)) {
                (true, false) => 1.0,
                (true, true) => 1.0 / 3.0,
                (false, true) => -1.0 / 3.0,
                (false, false) => -1.0,
            };
            out.push((level, baud));
        }
        out
    }

    /// 1600 baud bit sync to lead a transmission in (receivers lock before the first frame).
    pub fn flex_preamble() -> Vec<(f32, u32)> {
        (0..160)
            .map(|i| (if i % 2 == 0 { 1.0 } else { -1.0 }, 1600))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::PagerPlugin;
    use num_complex::Complex32;
    use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
    use std::f32::consts::TAU;

    #[test]
    fn bch_words_and_checksums() {
        for i in [0, 1, 0x1F_FFFF, 0x12_3456, 0x8000 + 1_234_567 % 0x10_0000] {
            let w = word(i);
            assert_eq!(info(w), Some((i, 0)));
            assert_eq!(info(w ^ 1 << 3 ^ 1 << 30), Some((i, 2)));
            assert_eq!(info(w ^ 1 << 25), Some((i, 1)));
        }
        assert_eq!(info(word(0x1234) ^ 0b111 << 5), None);
        // The information sits in bits 0–20, sent first.
        assert_eq!(word(0x15_5555) & 0x1F_FFFF, 0x15_5555);
        assert!(checksum_ok(with_checksum(0x1A_BCD0)));
        assert!(!checksum_ok(0) && !checksum_ok(IDLE));
    }

    #[test]
    fn long_addresses_both_sets() {
        // Set 1-2 (the recorded US page) and set 1-3.
        for c in [7_831_826, 2_101_249, 1_100_000_000] {
            let w = synth::phase_words(&[(0, c, "alpha", "x")]);
            assert_eq!(long_capcode(w[1], w[2]), Some(c as u64));
        }
    }

    /// FM at 48 kS/s of (level, baud) symbols (level 1 = +4.8 kHz) with an offset and noise.
    fn modulate(sym: &[(f32, u32)], inverted: bool, offset: f32, noise: f32) -> Vec<Complex32> {
        let rate = 48_000.0;
        let (mut ph, mut x) = (0f32, 0x9876_5432u32);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let freqs = std::iter::repeat_n(0.0, 10_000)
            .chain(sym.iter().flat_map(|&(l, b)| {
                let f = if inverted { -l } else { l } * 4_800.0;
                std::iter::repeat_n(f, (rate / b as f32) as usize)
            }))
            .chain(std::iter::repeat_n(0.0, 10_000))
            .collect::<Vec<_>>();
        freqs
            .into_iter()
            .map(|f| {
                ph = (ph + TAU * (f + offset) / rate) % TAU;
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                Complex32::from_polar(1.0, ph) + Complex32::new(g(), g())
            })
            .collect()
    }

    fn decode(iq: &[Complex32]) -> Vec<Page> {
        let mut ch = PagerPlugin
            .create(serde_json::Value::Null, 48_000.0)
            .unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(4096) {
            ch.process(chunk, &mut out);
        }
        out.events
            .iter()
            .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
            .collect()
    }

    const TEXT: &str = "FLEX test: Engine 7 to Main St 12,\nsmoke reported!";

    fn words(pages: &[FlexPage]) -> [u32; WORDS] {
        synth::phase_words(pages)
            .into_iter()
            .map(word)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap()
    }

    #[test]
    fn lost_alpha_word_shows_as_question_marks() {
        let mut w = words(&[(0, 1_234_567, "alpha", "ABCDEFGHIJK")]);
        w[6] ^= 0b111; // "FGH": three bit errors, beyond the BCH's reach
        let p = parse(&w, 1600, 0, 0.0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].page.text, "ABCDE???IJK");
    }

    #[test]
    fn checksums_drop_wrong_pages() {
        for kind in ["alpha", "numeric"] {
            let pages = [(0, 1_234_567, kind, "12345")];
            let good = synth::phase_words(&pages);
            assert_eq!(parse(&words(&pages), 1600, 0, 0.0).len(), 1);
            // A wrong bit that the BCH cannot see: the message word is re-encoded.
            let mut bad = good.clone();
            bad[3] ^= 1 << 12;
            let w: [u32; WORDS] = bad
                .into_iter()
                .map(word)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert!(parse(&w, 1600, 0, 0.0).is_empty(), "{kind}");
        }
    }

    #[test]
    fn fragments_join_across_frames() {
        let text = "Trauma alert, 1 patient, ETA 4 min";
        let mut f = Flex::new(24_000.0);
        let mut got = Vec::new();
        for k in 1..=3 {
            let kind = format!("alpha {k}/3");
            for pc in parse(&words(&[(0, 7_831_826, &kind, text)]), 3200, 0, 0.0) {
                got.extend(f.assemble(pc));
            }
            assert_eq!(got.is_empty(), k < 3);
        }
        assert_eq!((got[0].address, got[0].text.as_str()), (7_831_826, text));
        // The second piece missing: the gap is marked.
        let mut got = Vec::new();
        for k in [1, 3] {
            let kind = format!("alpha {k}/3");
            for pc in parse(&words(&[(0, 42, &kind, text)]), 1600, 0, 0.0) {
                got.extend(f.assemble(pc));
            }
        }
        assert_eq!(got.len(), 1);
        assert!(got[0].text.contains(TRUNCATED), "{}", got[0].text);
    }

    #[test]
    fn frame_round_trip_every_speed() {
        for (bps, levels) in [(1600, 2), (3200, 2), (3200, 4), (6400, 4)] {
            let ph = phases(bps * 2 / levels, levels);
            let last = *ph.last().unwrap();
            let pages: [FlexPage; 5] = [
                (0, 1_234_567, "alpha", TEXT),
                (0, 200_002, "numeric", "0123456789 -[]U."),
                (last, 42_424, "tone", ""),
                (last, 7_831_826, "alpha", "Long address"),
                (last, 7, "alpha", "Hi"),
            ];
            // One or two bit errors in every word of every phase.
            let errs = |k: usize| {
                1u32 << (k * 7 % 32)
                    | if k % 2 == 1 {
                        1 << ((k * 7 + 11) % 32)
                    } else {
                        0
                    }
            };
            for inverted in [false, true] {
                let mut sym = flex_preamble();
                sym.extend(flex_frame(bps, levels, 3, 17, &pages, &errs));
                let got = decode(&modulate(&sym, inverted, 700.0, 0.15));
                let flex: Vec<&Page> = got.iter().filter(|p| p.protocol == "FLEX").collect();
                assert_eq!(flex.len(), 5, "{bps}/{levels} inv {inverted}: {got:?}");
                for (want, p) in pages.iter().zip(&flex) {
                    assert_eq!(
                        (p.address, p.kind.as_str(), p.text.as_str()),
                        (want.1 as u64, want.2, want.3),
                        "{bps}/{levels}"
                    );
                    assert_eq!(p.phase, PHASE_NAMES[want.0]);
                    assert_eq!(p.baud, bps);
                    assert!(p.errors_corrected > 0);
                    assert!((p.freq_hz - 700.0).abs() < 150.0, "{}", p.freq_hz);
                }
            }
        }
    }
}
