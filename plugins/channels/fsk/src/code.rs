//! ITA2 (ITU-T S.2) and the CCIR 476 7-unit code of ITU-R M.476 Table 1, transcribed from the
//! Recommendation: Z = 1 (mark), first element = bit 0; B = 1 (higher frequency), first element = bit 0.

use std::sync::OnceLock;

pub const LTRS: u8 = 31;
pub const FIGS: u8 = 27;
const CR: u8 = 8;
const LF: u8 = 2;
const SPACE: u8 = 4;
/// Figure-case characters ITA2 leaves unassigned, and who-are-you / bell.
const NONE: char = '\0';
const WRU: char = '\u{5}';
const BELL: char = '\u{7}';

/// (letter case, figure case, ITA2 code, CCIR 476 7-unit signal), M.476 Table 1 combinations 1–26.
const TABLE: [(char, char, &str, &str); 26] = [
    ('A', '-', "ZZAAA", "BBBYYYB"),
    ('B', '?', "ZAAZZ", "YBYYBBB"),
    ('C', ':', "AZZZA", "BYBBBYY"),
    ('D', WRU, "ZAAZA", "BBYYBYB"),
    ('E', '3', "ZAAAA", "YBBYBYB"),
    ('F', NONE, "ZAZZA", "BBYBBYY"),
    ('G', NONE, "AZAZZ", "BYBYBBY"),
    ('H', NONE, "AAZAZ", "BYYBYBB"),
    ('I', '8', "AZZAA", "BYBBYYB"),
    ('J', BELL, "ZZAZA", "BBBYBYY"),
    ('K', '(', "ZZZZA", "YBBBBYY"),
    ('L', ')', "AZAAZ", "BYBYYBB"),
    ('M', '.', "AAZZZ", "BYYBBBY"),
    ('N', ',', "AAZZA", "BYYBBYB"),
    ('O', '9', "AAAZZ", "BYYYBBB"),
    ('P', '0', "AZZAZ", "BYBBYBY"),
    ('Q', '1', "ZZZAZ", "YBBBYBY"),
    ('R', '4', "AZAZA", "BYBYBYB"),
    ('S', '\'', "ZAZAA", "BBYBYYB"),
    ('T', '5', "AAAAZ", "YYBYBBB"),
    ('U', '7', "ZZZAA", "YBBBYYB"),
    ('V', '=', "AZZZZ", "YYBBBBY"),
    ('W', '2', "ZZAAZ", "BBBYYBY"),
    ('X', '/', "ZAZZZ", "YBYBBBY"),
    ('Y', '6', "ZAZAZ", "BBYBYBY"),
    ('Z', '+', "ZAAAZ", "BBYYYBB"),
];
/// Combinations 27–32: carriage return, line feed, letter shift, figure shift, space, unperforated tape.
const CONTROL: [(u8, &str); 6] = [
    (CR, "YYYBBBB"),
    (LF, "YYBBYBB"),
    (LTRS, "YBYBBYB"),
    (FIGS, "YBBYBBY"),
    (SPACE, "YYBBBYB"),
    (0, "YBYBYBB"),
];
/// Service signals (Table 2): idle α = phasing signal 1, idle β, signal repetition = phasing signal 2.
pub const ALPHA: u8 = bits("BBBBYYY");
pub const BETA: u8 = bits("BBYYBBY");
pub const RQ: u8 = bits("YBBYYBB");

const fn bits(s: &str) -> u8 {
    let b = s.as_bytes();
    let mut v = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'B' || b[i] == b'Z' {
            v |= 1 << i;
        }
        i += 1;
    }
    v
}

struct Tables {
    letters: [char; 32],
    figures: [char; 32],
    /// 7-unit signal → ITA2 code, 0xFF for the 93 invalid patterns and the service signals.
    from476: [u8; 128],
    to476: [u8; 32],
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tables {
            letters: [NONE; 32],
            figures: [NONE; 32],
            from476: [0xFF; 128],
            to476: [0; 32],
        };
        let mut put = |code: u8, sig: &str| {
            t.from476[bits(sig) as usize] = code;
            t.to476[code as usize] = bits(sig);
        };
        for (l, f, ita, sig) in TABLE {
            let c = bits(ita);
            (t.letters[c as usize], t.figures[c as usize]) = (l, f);
            put(c, sig);
        }
        for (c, sig) in CONTROL {
            put(c, sig);
        }
        for (c, ch) in [(CR, '\r'), (LF, '\n'), (SPACE, ' ')] {
            (t.letters[c as usize], t.figures[c as usize]) = (ch, ch);
        }
        t
    })
}

/// The ITA2 code of a CCIR 476 signal, if it is one of the 32 traffic signals.
pub fn from_476(sig: u8) -> Option<u8> {
    Some(tables().from476[sig as usize & 0x7F]).filter(|&c| c != 0xFF)
}

pub fn to_476(code: u8) -> u8 {
    tables().to476[code as usize & 31]
}

/// Whether a 7-unit signal has the 4 B : 3 Y ratio of a valid signal.
pub fn valid_476(sig: u8) -> bool {
    sig < 128 && sig.count_ones() == 4
}

/// ITA2 receiver: letter/figure shift state, optionally unshift-on-space (common on amateur RTTY).
pub struct Ita2 {
    figs: bool,
    usos: bool,
}

impl Ita2 {
    pub fn new(usos: bool) -> Self {
        Self { figs: false, usos }
    }

    /// The printable character for a code, `\n` for line feed; shifts, CR and unassigned give `None`.
    pub fn decode(&mut self, code: u8) -> Option<char> {
        match code & 31 {
            LTRS => self.figs = false,
            FIGS => self.figs = true,
            SPACE if self.usos => self.figs = false,
            _ => {}
        }
        let t = tables();
        let c = if self.figs { t.figures } else { t.letters }[code as usize & 31];
        // shortcut: ITA2 figure case; US-TTY variants ($ ! & # " ;) print as ITA2, upgrade if amateurs ask.
        (c != NONE && c != '\r' && c != WRU && c != BELL).then_some(c)
    }
}

/// ITA2 codes for `text` (upper-cased; `\n` becomes CR LF), starting in letter case. Characters
/// without a code are skipped. `usos`: the receiver drops to letters after a space.
pub fn encode(text: &str, usos: bool) -> Vec<u8> {
    let t = tables();
    let mut out = vec![LTRS];
    let mut figs = false;
    for ch in text.chars().map(|c| c.to_ascii_uppercase()) {
        match ch {
            '\n' => out.extend([CR, LF]),
            ' ' => {
                out.push(SPACE);
                figs &= !usos;
            }
            _ => {
                if let Some(c) = t
                    .letters
                    .iter()
                    .position(|&l| l == ch && l.is_ascii_uppercase())
                {
                    if figs {
                        out.push(LTRS);
                        figs = false;
                    }
                    out.push(c as u8);
                } else if let Some(c) = t.figures.iter().position(|&f| f == ch && f != NONE) {
                    if !figs {
                        out.push(FIGS);
                        figs = true;
                    }
                    out.push(c as u8);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ita2_table() {
        let t = tables();
        let letters: String = t.letters.iter().collect();
        assert_eq!(&letters[1..], "E\nA SIU\rDRJNFCKTZLWHYPQOBG\0MXV\0");
        let figs: String = t
            .figures
            .iter()
            .map(|&c| if c == NONE { '_' } else { c })
            .collect();
        assert_eq!(&figs[1..], "3\n- '87\r\u{5}4\u{7},_:(5+)2_6019?__./=_");
        let mut rx = Ita2::new(false);
        let text: String = encode("CQ DE OZ1RST 599/73?", false)
            .into_iter()
            .filter_map(|c| rx.decode(c))
            .collect();
        assert_eq!(text, "CQ DE OZ1RST 599/73?");
        // Unshift on space: the encoder repeats FIGS after each space.
        let mut rx = Ita2::new(true);
        let text: String = encode("1 2\nA", true)
            .into_iter()
            .filter_map(|c| rx.decode(c))
            .collect();
        assert_eq!(text, "1 2\nA");
    }

    #[test]
    fn ccir476_table() {
        // All 35 combinations of 4 B and 3 Y are used exactly once: 32 traffic + α, β, RQ.
        let mut seen = std::collections::HashSet::new();
        for c in 0..32u8 {
            let s = to_476(c);
            assert!(valid_476(s), "{c}");
            assert_eq!(from_476(s), Some(c));
            seen.insert(s);
        }
        for s in [ALPHA, BETA, RQ] {
            assert!(valid_476(s) && from_476(s).is_none());
            seen.insert(s);
        }
        assert_eq!(seen.len(), 35);
        assert_eq!((0..128u8).filter(|&s| valid_476(s)).count(), 35);
        // Spot checks against M.476 Table 1: A = BBBYYYB, space = YYBBBYB.
        assert_eq!(to_476(3), 0b1000111);
        assert_eq!(to_476(4), 0b1011100);
    }
}
