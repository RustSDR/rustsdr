//! The decoding chain a user builds per group: steps applied in order to each message's bits.

use super::{find, parse_bits};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Step {
    /// A level change is 1, no change 0.
    NrzI,
    /// Bit pairs: 10 is 1, 01 is 0 (G. E. Thomas).
    ManchesterI,
    /// Bit pairs: 01 is 1, 10 is 0 (IEEE 802.3).
    ManchesterII,
    /// Bit pairs, always a change in the middle: no change at the start is 1, a change 0.
    DiffManchester,
    Invert,
    /// Each group of 8 bits reversed.
    LsbFirst,
    /// Each bit sent this many times: keep the majority of each group.
    Repeat(usize),
    /// Drop everything before the first match of this pattern (the pattern stays).
    CutBefore(String),
    /// Drop everything after the end of the first match of this pattern.
    CutAfter(String),
    /// Replace bit groups, first matching rule wins (`1000` → `0`, `1110` → `1` for PWM chips);
    /// bits no rule matches pass unchanged.
    Substitute(Vec<(String, String)>),
    /// XOR with an LFSR sequence after the first match of `after` (from the start if empty):
    /// `bits` long, feedback from the `taps` mask, shifted right, first state `seed`; each output
    /// byte (LSB first) XORs one data byte. CC1101 PN9 is 9 bits, taps 0x21, seed 0x1FF.
    Whiten { after: String, bits: u8, taps: u32, seed: u32 },
}

impl Step {
    /// CC1101 PN9 whitening after the first match of `after`.
    pub fn pn9(after: &str) -> Step {
        Step::Whiten { after: after.into(), bits: 9, taps: 0x21, seed: 0x1FF }
    }

    /// A short name for menus.
    pub fn name(&self) -> &'static str {
        match self {
            Step::NrzI => "NRZ-I",
            Step::ManchesterI => "Manchester I",
            Step::ManchesterII => "Manchester II",
            Step::DiffManchester => "Differential Manchester",
            Step::Invert => "Invert",
            Step::LsbFirst => "LSB first",
            Step::Repeat(_) => "Bit repetition",
            Step::CutBefore(_) => "Cut before",
            Step::CutAfter(_) => "Cut after",
            Step::Substitute(_) => "Substitution",
            Step::Whiten { .. } => "Data whitening",
        }
    }

    pub fn apply(&self, b: &[bool]) -> Vec<bool> {
        match self {
            Step::NrzI => {
                let mut prev = false;
                b.iter().map(|&x| std::mem::replace(&mut prev, x) != x).collect()
            }
            Step::ManchesterI | Step::ManchesterII => {
                let one = matches!(self, Step::ManchesterI);
                let mut out = Vec::with_capacity(b.len() / 2);
                let mut i = 0;
                while i + 1 < b.len() {
                    if b[i] != b[i + 1] {
                        out.push(b[i] == one);
                        i += 2;
                    } else {
                        i += 1; // not a valid pair: slip half a bit to find the phase again
                    }
                }
                out
            }
            Step::DiffManchester => {
                let mut prev = false;
                b.as_chunks::<2>().0.iter().map(|c| std::mem::replace(&mut prev, c[1]) == c[0]).collect()
            }
            Step::Invert => b.iter().map(|x| !x).collect(),
            Step::LsbFirst => b.chunks(8).flat_map(|c| c.iter().rev().copied()).collect(),
            Step::Repeat(n) => {
                let n = (*n).max(1);
                b.chunks(n).map(|c| c.iter().filter(|&&x| x).count() * 2 > c.len()).collect()
            }
            Step::CutBefore(p) => match parse_bits(p).and_then(|p| find(b, &p)) {
                Some(i) => b[i..].to_vec(),
                None => b.to_vec(),
            },
            Step::CutAfter(p) => match parse_bits(p).and_then(|p| Some(find(b, &p)? + p.len())) {
                Some(i) => b[..i].to_vec(),
                None => b.to_vec(),
            },
            Step::Substitute(rules) => {
                let rules: Vec<(Vec<bool>, Vec<bool>)> = rules
                    .iter()
                    .filter_map(|(f, t)| Some((parse_bits(f)?, if t.trim().is_empty() { Vec::new() } else { parse_bits(t)? })))
                    .collect();
                let mut out = Vec::new();
                let mut i = 0;
                while i < b.len() {
                    match rules.iter().find(|(f, _)| b[i..].starts_with(f)) {
                        Some((f, t)) => {
                            out.extend(t);
                            i += f.len();
                        }
                        None => {
                            out.push(b[i]);
                            i += 1;
                        }
                    }
                }
                out
            }
            Step::Whiten { after, bits, taps, seed } => {
                let start = match parse_bits(after) {
                    Some(p) => match find(b, &p) {
                        Some(i) => i + p.len(),
                        None => return b.to_vec(),
                    },
                    None => 0,
                };
                let n = (*bits).clamp(2, 32) as u32;
                let mask = if n == 32 { u32::MAX } else { (1 << n) - 1 };
                let mut reg = seed & mask;
                let mut out = b[..start].to_vec();
                for chunk in b[start..].chunks(8) {
                    let mut w = 0u8;
                    for k in 0..8 {
                        w |= ((reg & 1) as u8) << k;
                        let fb = (reg & taps).count_ones() & 1;
                        reg = (reg >> 1) | (fb << (n - 1));
                    }
                    out.extend(chunk.iter().enumerate().map(|(j, &x)| x ^ (w >> (7 - j) & 1 == 1)));
                }
                out
            }
        }
    }
}

/// Runs every step in order.
pub fn run(steps: &[Step], bits: &[bool]) -> Vec<bool> {
    steps.iter().fold(bits.to_vec(), |b, s| s.apply(&b))
}

/// Parses a chain written as text, steps separated by commas (the command line's `--chain`):
/// `nrzi`, `man1`, `man2`, `diffman`, `invert`, `lsb`, `repeat:3`, `before:<bits>`,
/// `after:<bits>`, `sub:1000=0/1110=1`, `pn9`, `pn9:<sync>`, `lfsr:<bits>:<taps>:<seed>[:<sync>]`
/// (taps and seed in hex).
pub fn parse(s: &str) -> Result<Vec<Step>, String> {
    s.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(|x| {
            let (name, arg) = x.split_once(':').unwrap_or((x, ""));
            let hex = |v: &str| u32::from_str_radix(v.trim_start_matches("0x"), 16).map_err(|_| format!("'{v}' is not hex"));
            Ok(match name.to_ascii_lowercase().as_str() {
                "nrzi" => Step::NrzI,
                "man1" | "manchester" => Step::ManchesterI,
                "man2" => Step::ManchesterII,
                "diffman" => Step::DiffManchester,
                "invert" => Step::Invert,
                "lsb" => Step::LsbFirst,
                "repeat" => Step::Repeat(arg.parse().map_err(|_| format!("repeat needs a count: {x}"))?),
                "before" => Step::CutBefore(arg.into()),
                "after" => Step::CutAfter(arg.into()),
                "sub" => Step::Substitute(arg.split('/').filter_map(|r| r.split_once('=')).map(|(a, b)| (a.into(), b.into())).collect()),
                "pn9" => Step::pn9(arg),
                "lfsr" => {
                    let p: Vec<&str> = arg.split(':').collect();
                    if p.len() < 3 {
                        return Err(format!("lfsr needs bits:taps:seed: {x}"));
                    }
                    Step::Whiten { bits: p[0].parse().map_err(|_| format!("bad LFSR length in {x}"))?, taps: hex(p[1])?, seed: hex(p[2])?, after: p.get(3).unwrap_or(&"").to_string() }
                }
                _ => return Err(format!("unknown step '{name}'")),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> Vec<bool> {
        parse_bits(s).unwrap()
    }

    #[test]
    fn line_codes() {
        assert_eq!(Step::NrzI.apply(&b("0011101")), b("0010011"));
        assert_eq!(Step::ManchesterI.apply(&b("10 01 10 10")), b("1011"));
        assert_eq!(Step::ManchesterII.apply(&b("10 01 10 10")), b("0100"));
        // A bad pair (11) slips half a bit and decoding goes on.
        assert_eq!(Step::ManchesterI.apply(&b("10 1 10 01")), b("110"));
        // Differential, from a low level: no change at a bit's start is 1, a change 0.
        assert_eq!(Step::DiffManchester.apply(&b("01 01 10 10")), b("1010"));
        assert_eq!(Step::Invert.apply(&b("0110")), b("1001"));
        assert_eq!(Step::LsbFirst.apply(&b("0x01 0x80")), b("0x80 0x01"));
        assert_eq!(Step::Repeat(3).apply(&b("111 010 000")), b("100"));
    }

    #[test]
    fn cuts_and_substitution() {
        assert_eq!(Step::CutBefore("0x2D".into()).apply(&b("0101 0x2D 11")), b("0x2D 11"));
        assert_eq!(Step::CutAfter("0x2D".into()).apply(&b("0101 0x2D 11")), b("0101 0x2D"));
        assert_eq!(Step::CutBefore("1111".into()).apply(&b("0101")), b("0101"), "no match: unchanged");
        let pwm = Step::Substitute(vec![("1000".into(), "0".into()), ("1110".into(), "1".into())]);
        assert_eq!(pwm.apply(&b("1000 1110 1110 11")), b("0 1 1 11"));
    }

    #[test]
    fn pn9_whitening_matches_the_cc1101_sequence() {
        // Whitening zeros gives the sequence itself: FF E1 1D 9A (TI DN509).
        let zeros = vec![false; 32];
        assert_eq!(Step::pn9("").apply(&zeros), b("0xFFE11D9A"));
        // After a sync word only, and twice is the identity.
        let w = Step::pn9("0xD391");
        let data = b("0xAA 0xD391 0x12 0x34");
        let once = w.apply(&data);
        assert_eq!(&once[..24], &data[..24]);
        assert_eq!(once[24..], b("0xED 0xD5"));
        assert_eq!(w.apply(&once), data);
        assert_eq!(w.apply(&b("0x00")), b("0x00"), "no sync: untouched");
    }

    #[test]
    fn chain_text() {
        let c = parse("man1, invert, sub:1000=0/1110=1, pn9:0xD391, lfsr:7:0x09:0x7F, repeat:2").unwrap();
        assert_eq!(c.len(), 6);
        assert_eq!(c[2], Step::Substitute(vec![("1000".into(), "0".into()), ("1110".into(), "1".into())]));
        assert_eq!(c[4], Step::Whiten { after: String::new(), bits: 7, taps: 9, seed: 0x7F });
        assert_eq!(run(&c[..2], &b("1001")), b("01"));
        assert!(parse("bogus").is_err() && parse("repeat:x").is_err() && parse("lfsr:7").is_err());
    }
}
