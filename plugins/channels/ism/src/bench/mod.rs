//! Signal workbench: the logic behind the app's Workbench tab and `rustsdr bits`, for 433/868 MHz
//! transmissions no decoder reads. Pulse trains (µs, mark and gap alternating, as the front end
//! gives them) → bits per message ([`Demod`]) → the decoding chain the user builds ([`chain`]) →
//! a table of the messages lined up on their sync word, with the bits that change between them
//! ([`Table`]), named fields ([`fields`]) and the checksum ([`crc`]). Pulse files from other tools
//! come in through [`import`]. Receive only: nothing here builds a signal to send.

pub mod chain;
pub mod crc;
pub mod fields;
pub mod import;

use serde::{Deserialize, Serialize};

/// How pulse widths carry the bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Coding {
    /// Every mark and gap is a whole number of bit periods: marks are 1s, gaps 0s.
    #[default]
    Nrz,
    /// The mark's width is the bit: a short mark is 1, a long one 0.
    Pwm,
    /// The gap's width is the bit: a short gap is 0, a long one 1.
    Ppm,
}

/// Demodulation settings for one group of bursts: found by [`Demod::auto`], editable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Demod {
    pub coding: Coding,
    /// NRZ: one bit period (µs).
    pub symbol_us: f64,
    /// PWM and PPM: the width between short and long (µs).
    pub split_us: u32,
    /// A gap this long or longer ends a message (µs).
    pub pause_us: u32,
    /// NRZ: a run further than this from a whole number of bit periods counts as an error.
    pub tolerance: f64,
}

impl Default for Demod {
    fn default() -> Self {
        Self { coding: Coding::Nrz, symbol_us: 100.0, split_us: 0, pause_us: 5_000, tolerance: 0.3 }
    }
}

/// One message of a burst: its bits and how many runs did not fit the settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message {
    pub bits: Vec<bool>,
    pub errors: usize,
}

impl Demod {
    /// Settings that fit `pulses`: the pause is the first big jump in the gap lengths; PWM when
    /// marks come in two widths and each mark plus gap lasts the same, PPM when marks are all one
    /// width and gaps come in two, otherwise NRZ at the bit period the runs fit best.
    pub fn auto(pulses: &[u32]) -> Self {
        let runs = &pulses[..pulses.len().saturating_sub(1)];
        let shortest = runs.iter().copied().min().unwrap_or(1).max(1);
        let mut gaps: Vec<u32> = runs.iter().skip(1).step_by(2).copied().collect();
        gaps.sort_unstable();
        // A message pause is much longer than any gap inside a message.
        let pause = gaps
            .windows(2)
            .find(|w| w[1] >= w[0].max(1) * 3 && w[1] >= shortest * 10)
            .map_or(pulses.last().copied().unwrap_or(10_000), |w| w[1]);
        let inside = |i: usize, w: u32| i.is_multiple_of(2) || w < pause;
        let marks = clusters(runs.iter().step_by(2).copied());
        let data_gaps = clusters(runs.iter().enumerate().filter(|&(i, &w)| i % 2 == 1 && inside(i, w)).map(|(_, &w)| w));
        let periods = clusters(runs.chunks(2).filter(|c| c.len() == 2 && c[1] < pause).map(|c| c[0] + c[1]));
        let two = |c: &[(u32, usize)], n: usize| c.len() >= 2 && c[0].1 + c[1].1 >= n * 9 / 10 && c[1].1 * 10 >= n;
        let split = |c: &[(u32, usize)]| ((c[0].0 as f64 * c[1].0 as f64).sqrt()) as u32;
        let n_marks = runs.len().div_ceil(2);
        let n_gaps: usize = data_gaps.iter().map(|c| c.1).sum();
        let mut d = Demod { pause_us: pause, ..Default::default() };
        if two(&marks, n_marks) && periods.first().is_some_and(|p| p.1 * 10 >= n_gaps * 8) {
            (d.coding, d.split_us) = (Coding::Pwm, split(&marks));
        } else if marks.first().is_some_and(|m| m.1 * 10 >= n_marks * 9) && two(&data_gaps, n_gaps) {
            (d.coding, d.split_us) = (Coding::Ppm, split(&data_gaps));
        } else {
            let inner: Vec<u32> = runs.iter().enumerate().filter(|&(i, &w)| inside(i, w)).map(|(_, &w)| w).collect();
            d.symbol_us = Some(&inner).filter(|v| !v.is_empty()).and_then(|v| crate::fsk::bit_unit(v)).unwrap_or(shortest as f64);
        }
        d
    }

    /// The messages in `pulses`, split at pauses; empty ones dropped.
    pub fn demodulate(&self, pulses: &[u32]) -> Vec<Message> {
        let mut out = Vec::new();
        let mut m = Message::default();
        for (i, &w) in pulses.iter().enumerate() {
            let mark = i % 2 == 0;
            if !mark && w >= self.pause_us {
                out.push(std::mem::take(&mut m));
                continue;
            }
            match self.coding {
                Coding::Nrz => {
                    let k = w as f64 / self.symbol_us.max(0.1);
                    if (k - k.round()).abs() > self.tolerance || k < 0.5 {
                        m.errors += 1;
                    }
                    m.bits.extend(std::iter::repeat_n(mark, (k.round() as usize).clamp(1, 256)));
                }
                Coding::Pwm if mark => m.bits.push(w < self.split_us),
                Coding::Ppm if !mark => m.bits.push(w >= self.split_us),
                _ => {}
            }
        }
        out.push(m);
        out.retain(|m| !m.bits.is_empty());
        out
    }
}

/// Widths within 30 % of each other as (median, count), most common first.
fn clusters(v: impl Iterator<Item = u32>) -> Vec<(u32, usize)> {
    let mut v: Vec<u32> = v.collect();
    v.sort_unstable();
    let mut groups: Vec<Vec<u32>> = Vec::new();
    for x in v {
        match groups.last_mut() {
            Some(g) if x as u64 * 10 <= g[0] as u64 * 13 => g.push(x),
            _ => groups.push(vec![x]),
        }
    }
    let mut c: Vec<(u32, usize)> = groups.iter().map(|g| (g[g.len() / 2], g.len())).collect();
    c.sort_by_key(|a| std::cmp::Reverse(a.1));
    c
}

/// A bit pattern typed as bits (`0110`) or hex (`0x2DD4`), or both in words split by spaces
/// (`1010 0x2DD4`). None if empty or invalid.
pub fn parse_bits(s: &str) -> Option<Vec<bool>> {
    let mut bits = Vec::new();
    for w in s.split_whitespace() {
        if let Some(h) = w.strip_prefix("0x").or(w.strip_prefix("0X")) {
            for c in h.chars() {
                let v = c.to_digit(16)?;
                bits.extend((0..4).rev().map(|i| v >> i & 1 == 1));
            }
        } else {
            for c in w.chars() {
                bits.push(match c {
                    '0' => false,
                    '1' => true,
                    _ => return None,
                });
            }
        }
    }
    (!bits.is_empty()).then_some(bits)
}

/// Where `pat` first starts in `bits`.
pub fn find(bits: &[bool], pat: &[bool]) -> Option<usize> {
    if pat.is_empty() {
        return None;
    }
    bits.windows(pat.len()).position(|w| w == pat)
}

/// Where a preamble (12 or more alternating bits, starting in the first 16) ends.
pub fn preamble_end(bits: &[bool]) -> Option<usize> {
    let (mut start, mut len) = (0, 0);
    for s in 0..16.min(bits.len()) {
        let n = bits[s..].windows(2).take_while(|w| w[0] != w[1]).count() + 1;
        if n > len {
            (start, len) = (s, n);
        }
    }
    (len >= 12).then_some(start + len)
}

/// The sync word: the 16 bits after the preamble of the first message that has one, if at least
/// half the messages hold it.
pub fn auto_sync(msgs: &[Vec<bool>]) -> Option<Vec<bool>> {
    msgs.iter().find_map(|m| {
        let e = preamble_end(m)?;
        let sync = m.get(e..e + 16)?.to_vec();
        (msgs.iter().filter(|x| find(x, &sync).is_some()).count() * 2 >= msgs.len()).then_some(sync)
    })
}

/// Messages lined up in columns: each row is a message moved right so its sync word (or, without
/// one, its preamble end) starts in column `data_col` − sync length, a whole byte from the left.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub rows: Vec<Vec<Option<bool>>>,
    /// Where the sync word starts, if there is one.
    pub sync_col: Option<usize>,
    /// Where the data after the sync word (or preamble) starts.
    pub data_col: usize,
    /// Columns whose bit is not the same in every message that reaches them.
    pub changes: Vec<bool>,
}

impl Table {
    pub fn new(msgs: &[Vec<bool>], sync: Option<&[bool]>) -> Self {
        let anchor = |m: &Vec<bool>| match sync {
            Some(s) => find(m, s),
            None => preamble_end(m),
        };
        let at: Vec<Option<usize>> = msgs.iter().map(anchor).collect();
        let found = at.iter().any(Option::is_some);
        let max = at.iter().flatten().copied().max().unwrap_or(0);
        let col = max.div_ceil(8) * 8;
        let rows: Vec<Vec<Option<bool>>> = msgs
            .iter()
            .zip(&at)
            .map(|(m, a)| {
                let pad = a.map_or(0, |a| col - a);
                std::iter::repeat_n(None, pad).chain(m.iter().map(|&b| Some(b))).collect()
            })
            .collect();
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        let changes = (0..width)
            .map(|c| {
                let mut v = rows.iter().filter_map(|r| r.get(c).copied().flatten());
                let first = v.next();
                v.any(|b| Some(b) != first)
            })
            .collect();
        let sync_col = (found && sync.is_some()).then_some(col);
        let data_col = if found { col + sync.map_or(0, <[bool]>::len) } else { 0 };
        Self { rows, sync_col, data_col, changes }
    }

    /// Whole bytes of each row from the data column on (a partial last byte dropped).
    pub fn frames(&self) -> Vec<Vec<u8>> {
        self.rows.iter().map(|r| bytes(r.get(self.data_col..).unwrap_or_default())).collect()
    }
}

/// Bits as bytes, MSB first, stopping at the first missing bit or partial byte.
pub fn bytes(bits: &[Option<bool>]) -> Vec<u8> {
    bits.as_chunks::<8>()
        .0
        .iter()
        .map_while(|c| c.iter().try_fold(0u8, |a, b| Some(a << 1 | b.map(u8::from)?)))
        .collect()
}

/// A row as text: `0`/`1`, or one hex digit per 4 columns, or one character per 8 (`.` when not
/// printable); a space for columns the message does not reach.
pub fn show(row: &[Option<bool>], view: View) -> String {
    match view {
        View::Bits => row.iter().map(|b| b.map_or(' ', |b| if b { '1' } else { '0' })).collect(),
        View::Hex | View::Ascii => {
            let n = if view == View::Hex { 4 } else { 8 };
            row.chunks(n)
                .map(|c| {
                    let v = c.iter().try_fold(0u32, |a, b| Some(a << 1 | b.map(u32::from)?)).filter(|_| c.len() == n);
                    match (v, view) {
                        (None, _) => ' ',
                        (Some(v), View::Hex) => char::from_digit(v, 16).unwrap_or('?').to_ascii_uppercase(),
                        (Some(v), _) => Some(v as u8).filter(|b| b.is_ascii_graphic() || *b == b' ').map_or('.', char::from),
                    }
                })
                .collect()
        }
    }
}

/// How the burst table shows its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum View {
    #[default]
    Bits,
    Hex,
    Ascii,
}

/// What two presses of one button say about a remote's code. Only the kind: the bits themselves
/// are neither returned nor kept (rolling and hopping codes are never shown, stored or replayed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeKind {
    /// The same bits both times.
    Fixed,
    /// The same length, many bits different: the code changes each press.
    Rolling,
    /// Different lengths, or a few bits apart (another button, a counter, a reading).
    Unknown,
}

impl CodeKind {
    pub fn text(self) -> &'static str {
        match self {
            CodeKind::Fixed => "fixed code: both presses send the same bits",
            CodeKind::Rolling => "rolling code: the bits change with each press",
            CodeKind::Unknown => "code kind unknown: the presses differ in length or in a few bits",
        }
    }
}

/// Compares two presses (pulse trains, µs) demodulated with the settings found from the first:
/// each one's longest message, lined up within 2 bits. At most 2 % of the bits different is a
/// fixed code; 15 % or more at one length (a hopping code changes about half of its bits), a
/// rolling code.
pub fn code_kind(a: &[u32], b: &[u32]) -> CodeKind {
    let d = Demod::auto(a);
    let longest = |p: &[u32]| d.demodulate(p).into_iter().map(|m| m.bits).max_by_key(Vec::len).unwrap_or_default();
    let (x, y) = (longest(a), longest(b));
    if x.len() < 8 || x.len().abs_diff(y.len()) > 2 {
        return CodeKind::Unknown;
    }
    let differ = (-2i32..=2)
        .filter_map(|s| {
            let (x, y) = if s >= 0 { (&x[s as usize..], &y[..]) } else { (&x[..], &y[(-s) as usize..]) };
            let n = x.len().min(y.len());
            (n >= 8).then(|| x.iter().zip(y).filter(|(p, q)| p != q).count() as f64 / n as f64)
        })
        .fold(1.0, f64::min);
    match differ {
        d if d <= 0.02 => CodeKind::Fixed,
        d if d >= 0.15 && x.len() == y.len() => CodeKind::Rolling,
        _ => CodeKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two presses of a PWM remote: the same 24 bits is fixed; a 66-bit frame whose first 32 bits
    /// change (as a hopping code does) is rolling; one bit changed (a button) or another length is
    /// unknown; noise-like trains are unknown.
    #[test]
    fn fixed_or_rolling_from_two_presses() {
        let pwm = |bits: &[bool]| -> Vec<u32> { bits.iter().flat_map(|&b| if b { [350, 1050] } else { [1050, 350] }).chain([10_000]).collect() };
        let mut r = 0x1234_5678u32;
        let mut rnd = move || {
            r ^= r << 13;
            r ^= r >> 17;
            r ^= r << 5;
            r & 1 == 1
        };
        let code: Vec<bool> = (0..24).map(|_| rnd()).collect();
        assert_eq!(code_kind(&pwm(&code), &pwm(&code)), CodeKind::Fixed);
        let mut other = code.clone();
        other[20] = !other[20];
        assert_eq!(code_kind(&pwm(&code), &pwm(&other)), CodeKind::Unknown);
        let fixed: Vec<bool> = (0..34).map(|_| rnd()).collect();
        let press = |rnd: &mut dyn FnMut() -> bool| -> Vec<bool> { (0..32).map(|_| rnd()).chain(fixed.iter().copied()).collect() };
        let (p1, p2) = (press(&mut rnd), press(&mut rnd));
        assert_eq!(code_kind(&pwm(&p1), &pwm(&p2)), CodeKind::Rolling);
        assert_eq!(code_kind(&pwm(&code), &pwm(&p1)), CodeKind::Unknown, "other lengths");
        let noise: Vec<u32> = (0..40).map(|i| 100 + (i * 7919 % 2000) as u32).chain([10_000]).collect();
        assert_eq!(code_kind(&noise, &noise[..10]), CodeKind::Unknown);
    }

    /// Line bits → pulses at `us` per bit, with a closing gap.
    pub(crate) fn nrz(bits: &[bool], us: u32, close: u32) -> Vec<u32> {
        let mut p = Vec::new();
        let start = bits.iter().position(|&b| b).unwrap();
        let mut level = true;
        let mut run = 0;
        for &b in &bits[start..] {
            if b != level {
                p.push(run * us);
                (level, run) = (b, 0);
            }
            run += 1;
        }
        p.push(run * us);
        if level {
            p.push(close);
        } else {
            *p.last_mut().unwrap() = close;
        }
        p
    }

    fn b(s: &str) -> Vec<bool> {
        parse_bits(s).unwrap()
    }

    #[test]
    fn nrz_bursts_demodulate_at_their_bit_period() {
        let msg = b("1010101010101010 0010110111010100 1100101000001111");
        let mut p = nrz(&msg, 52, 8_000);
        // The same message again after a 4 ms pause.
        *p.last_mut().unwrap() = 4_000;
        p.extend(nrz(&msg, 52, 10_000));
        let d = Demod::auto(&p);
        assert_eq!(d.coding, Coding::Nrz);
        assert!((d.symbol_us - 52.0).abs() < 2.0, "{d:?}");
        assert_eq!(d.pause_us, 4_000);
        let m = d.demodulate(&p);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].bits, msg);
        assert_eq!(m[0].errors, 0);
    }

    #[test]
    fn pwm_and_ppm_are_told_apart() {
        // PWM: short mark (300) 1, long mark (900) 0, period 1200.
        let bits = b("1101001011010010110100101101");
        let mut p: Vec<u32> = bits.iter().flat_map(|&x| if x { [300, 900] } else { [900, 300] }).collect();
        *p.last_mut().unwrap() = 9_000;
        let d = Demod::auto(&p);
        assert_eq!(d.coding, Coding::Pwm, "{d:?}");
        assert_eq!(d.demodulate(&p)[0].bits, bits);
        // PPM: marks 500, gaps 1000 (0) or 2000 (1).
        let mut p: Vec<u32> = bits.iter().flat_map(|&x| [500, if x { 2000 } else { 1000 }]).collect();
        *p.last_mut().unwrap() = 9_000;
        let d = Demod::auto(&p);
        assert_eq!(d.coding, Coding::Ppm, "{d:?}");
        assert_eq!(d.demodulate(&p)[0].bits, bits[..bits.len() - 1]);
    }

    #[test]
    fn table_lines_up_on_the_sync_and_marks_changes() {
        let a = b("101010101010101010 0x2DD4 0x12 0x34");
        let c = b("1010101010101010 0x2DD4 0x12 0x35");
        let sync = auto_sync(&[a.clone(), c.clone()]).unwrap();
        assert_eq!(sync, b("0x2DD4"));
        let t = Table::new(&[a, c], Some(&sync));
        assert_eq!(t.sync_col, Some(24));
        assert_eq!(t.frames(), vec![vec![0x12, 0x34], vec![0x12, 0x35]]);
        let changed: Vec<usize> = t.changes.iter().enumerate().filter(|c| *c.1).map(|c| c.0).collect();
        assert_eq!(changed, [t.data_col + 15]);
        assert_eq!(show(&t.rows[1][t.data_col..], View::Hex), "1235");
        assert_eq!(show(&[Some(false), Some(true), Some(false), Some(false), Some(false), Some(false), Some(false), Some(true)], View::Ascii), "A");
        // No sync anywhere: not lined up.
        let t = Table::new(&[b("0011")], Some(&b("1111")));
        assert_eq!((t.sync_col, t.data_col), (None, 0));
        assert!(parse_bits("0x2G").is_none() && parse_bits("012").is_none() && parse_bits(" ").is_none());
    }
}
