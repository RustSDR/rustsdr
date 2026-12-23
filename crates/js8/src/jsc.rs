//! JSC text compression (spec 3.6.3): a 262 144-word dictionary (table T9) with an (s, c)-dense
//! code, s = 7, c = 9, 4-bit nibbles plus a "space follows" bit.

use std::collections::HashMap;
use std::sync::OnceLock;

const SIZE: usize = 262_144;
/// Entries the reference never picks when encoding (spec 3.6.3 "two reference quirks").
const NEVER_ENCODE: [u32; 2] = [81, 262_143];

struct Dict {
    words: Vec<String>,
    index: HashMap<String, u32>,
    max_chars: usize,
}

fn dict() -> &'static Dict {
    static D: OnceLock<Dict> = OnceLock::new();
    D.get_or_init(|| {
        let words: Vec<String> = include_str!("../data/jsc.txt")
            .lines()
            .map(unescape)
            .collect();
        assert_eq!(words.len(), SIZE);
        let mut index = HashMap::with_capacity(SIZE);
        for (i, w) in words.iter().enumerate() {
            if !NEVER_ENCODE.contains(&(i as u32)) {
                index.entry(w.clone()).or_insert(i as u32);
            }
        }
        let max_chars = words.iter().map(|w| w.chars().count()).max().unwrap_or(1);
        Dict {
            words,
            index,
            max_chars,
        }
    })
}

/// Whether `word` (upper case) is one dictionary entry, so it goes out as a single code word.
pub fn is_word(word: &str) -> bool {
    dict().index.contains_key(word)
}

/// Up to `n` dictionary words that start with `prefix` (upper case) and are longer, most common
/// first (the dictionary is in rough frequency order after its single characters).
pub fn complete(prefix: &str, n: usize) -> Vec<&'static str> {
    if prefix.is_empty() {
        return Vec::new();
    }
    dict().words.iter().filter(|w| w.len() > prefix.len() && w.starts_with(prefix)).take(n).map(String::as_str).collect()
}

/// `\xHH` escapes are Latin-1 bytes.
fn unescape(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(p) = rest.find("\\x") {
        out.push_str(&rest[..p]);
        out.push(char::from(
            u8::from_str_radix(&rest[p + 2..p + 4], 16).expect("hex escape"),
        ));
        rest = &rest[p + 4..];
    }
    out.push_str(rest);
    out
}

/// One code word: its bits and how many characters of the input text it stands for.
pub struct Code {
    pub bits: Vec<u8>,
    pub chars: usize,
}

fn code_bits(index: u32, sep: bool) -> Vec<u8> {
    let mut nibbles = Vec::new();
    let mut x = index / 7;
    while x > 0 {
        x -= 1;
        nibbles.push((x % 9 + 7) as u8);
        x /= 9;
    }
    nibbles.reverse();
    let mut bits: Vec<u8> = nibbles
        .iter()
        .flat_map(|n| (0..4).rev().map(move |b| (n >> b) & 1))
        .collect();
    let last = ((index % 7) << 1) as u8 | sep as u8;
    bits.extend((0..5).rev().map(|b| (last >> b) & 1));
    bits
}

/// `c` can be sent on its own: it is a single-character dictionary entry (ASCII and the Latin-1
/// letters the reference allows).
pub fn sendable(c: char) -> bool {
    dict().index.contains_key(c.encode_utf8(&mut [0; 4]) as &str)
}

/// Splits `text` into dictionary code words (sender side).
pub fn encode(text: &str) -> Vec<Code> {
    let d = dict();
    let words: Vec<&str> = text.split(' ').collect();
    let mut out = Vec::new();
    for (wi, word) in words.iter().enumerate() {
        let last_word = wi + 1 == words.len();
        if word.is_empty() {
            if !last_word {
                out.push(Code {
                    bits: code_bits(67, false),
                    chars: 1,
                });
            }
            continue;
        }
        let chars: Vec<char> = word.chars().collect();
        let mut pos = 0;
        while pos < chars.len() {
            let found = (1..=d.max_chars.min(chars.len() - pos))
                .rev()
                .find_map(|n| {
                    let s: String = chars[pos..pos + n].iter().collect();
                    d.index.get(&s).map(|i| (*i, n))
                });
            let Some((index, n)) = found else { break };
            pos += n;
            let sep = pos == chars.len() && !last_word;
            out.push(Code {
                bits: code_bits(index, sep),
                chars: n + sep as usize,
            });
        }
    }
    out
}

/// Decodes a bit string of code words to text.
pub fn decode(bits: &[u8]) -> String {
    const BASE: [u64; 8] = [0, 7, 70, 637, 5740, 51_667, 465_010, 4_185_097];
    let d = dict();
    let mut out = String::new();
    let mut i = 0;
    let mut j: u64 = 0;
    let mut k = 0;
    while i + 4 <= bits.len() {
        let nib = bits[i..i + 4].iter().fold(0u64, |a, b| a * 2 + *b as u64);
        i += 4;
        if nib >= 7 {
            j = j * 9 + (nib - 7);
            k += 1;
            if k >= BASE.len() || j >= SIZE as u64 {
                break;
            }
            continue;
        }
        let sep = bits.get(i).copied().unwrap_or(0) == 1;
        i += 1;
        let index = j * 7 + nib + BASE[k];
        if index >= SIZE as u64 {
            break;
        }
        out.push_str(&d.words[index as usize]);
        if sep {
            out.push(' ');
        }
        j = 0;
        k = 0;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_counts_characters() {
        for text in [
            "HELLO WORLD",
            "K1ABC: HELLO ",
            "A  B",
            "CQ CQ DE K1ABC/MM 599 TNX!",
            "ÀÉ HI",
        ] {
            let codes = encode(text);
            let bits: Vec<u8> = codes.iter().flat_map(|c| c.bits.clone()).collect();
            assert_eq!(decode(&bits), text);
            assert_eq!(
                codes.iter().map(|c| c.chars).sum::<usize>(),
                text.chars().count(),
                "{text}"
            );
        }
    }

    #[test]
    fn latin1_letters_are_sendable_others_not() {
        for c in ['A', '9', ' ', '?', '/', 'Å', 'Ø', 'Ü'] {
            assert!(sendable(c), "{c}");
        }
        for c in ['å', '€', '😀', 'ß'] {
            assert!(!sendable(c), "{c}");
        }
    }

    #[test]
    fn dictionary_words_and_completions() {
        assert!(is_word("HELLO") && !is_word("HELLOZQX") && !is_word("hello"));
        let c = complete("HEL", 3);
        assert_eq!(c.len(), 3);
        assert!(c.iter().all(|w| w.starts_with("HEL") && w.len() > 3), "{c:?}");
        assert!(complete("", 3).is_empty() && complete("QZXQZXQZX", 3).is_empty());
    }

    #[test]
    fn quirk_entries_still_decode() {
        assert_eq!(decode(&code_bits(81, true)), "@ALLCALL ");
        assert_eq!(decode(&code_bits(262_143, false)), "ROSIDS");
        assert!(encode("ROSIDS").len() > 1);
    }
}
