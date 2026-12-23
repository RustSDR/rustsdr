//! Message layer (spec section 3): frames ↔ callsigns, grids, commands and text, the frame
//! builder for a typed line, and receive-side reassembly of multi-frame messages.

use crate::jsc;
use crate::modem::{DATA, FIRST, Frame, LAST, Submode};
use serde::Serialize;
use std::collections::VecDeque;

const ALNUM: &[u8; 39] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ /@";
const B41: &[u8; 41] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ+-./?";
const NBASE: u32 = 37 * 36 * 10 * 27 * 27 * 27;
/// The callsign placeholder for "carried in a separate compound frame".
pub const PLACEHOLDER: &str = "<....>";

/// Table T7, offsets 1 … 54.
const GROUPS: [&str; 54] = [
    "<....>",
    "@ALLCALL",
    "@JS8NET",
    "@DX/NA",
    "@DX/SA",
    "@DX/EU",
    "@DX/AS",
    "@DX/AF",
    "@DX/OC",
    "@DX/AN",
    "@REGION/1",
    "@REGION/2",
    "@REGION/3",
    "@GROUP/0",
    "@GROUP/1",
    "@GROUP/2",
    "@GROUP/3",
    "@GROUP/4",
    "@GROUP/5",
    "@GROUP/6",
    "@GROUP/7",
    "@GROUP/8",
    "@GROUP/9",
    "@COMMAND",
    "@CONTROL",
    "@NET",
    "@NTS",
    "@RESERVE/0",
    "@RESERVE/1",
    "@RESERVE/2",
    "@RESERVE/3",
    "@RESERVE/4",
    "@APRSIS",
    "@RAGCHEW",
    "@JS8",
    "@EMCOMM",
    "@ARES",
    "@MARS",
    "@AMRRON",
    "@RACES",
    "@RAYNET",
    "@RADAR",
    "@SKYWARN",
    "@CQ",
    "@HB",
    "@QSO",
    "@QSOPARTY",
    "@CONTEST",
    "@FIELDDAY",
    "@SOTA",
    "@IOTA",
    "@POTA",
    "@QRP",
    "@QRO",
];

/// Table T8.
const CQS: [&str; 8] = [
    "CQ CQ CQ",
    "CQ DX",
    "CQ QRP",
    "CQ CONTEST",
    "CQ FIELD",
    "CQ FD",
    "CQ CQ",
    "CQ",
];

/// Table T6: (code, text). The first text for a code is the one shown.
const COMMANDS: [(u8, &str); 35] = [
    (0, " SNR?"),
    (0, "?"),
    (1, " DIT DIT"),
    (2, " NACK"),
    (3, " HEARING?"),
    (4, " GRID?"),
    (5, ">"),
    (6, " STATUS?"),
    (7, " STATUS"),
    (8, " HEARING"),
    (9, " MSG"),
    (10, " MSG TO:"),
    (11, " QUERY"),
    (12, " QUERY MSGS"),
    (12, " QUERY MSGS?"),
    (13, " QUERY CALL"),
    (14, " ACK"),
    (15, " GRID"),
    (16, " INFO?"),
    (17, " INFO"),
    (18, " FB"),
    (19, " HW CPY?"),
    (20, " SK"),
    (21, " RR"),
    (22, " QSL?"),
    (23, " QSL"),
    (24, " CMD"),
    (25, " SNR"),
    (26, " NO"),
    (27, " YES"),
    (28, " 73"),
    (29, " HEARTBEAT SNR"),
    (30, " AGN?"),
    (31, " "),
    (31, "  "),
];

/// Table T5.
const HUFFMAN: [(char, &str); 44] = [
    (' ', "01"),
    ('E', "100"),
    ('T', "1101"),
    ('A', "0011"),
    ('O', "11111"),
    ('I', "11100"),
    ('N', "10111"),
    ('S', "10100"),
    ('H', "00011"),
    ('R', "00000"),
    ('D', "111011"),
    ('L', "110011"),
    ('C', "110001"),
    ('U', "101101"),
    ('M', "101011"),
    ('W', "001011"),
    ('F', "001001"),
    ('G', "000101"),
    ('Y', "000011"),
    ('P', "1111011"),
    ('B', "1111001"),
    ('.', "1110100"),
    ('V', "1100101"),
    ('K', "1100100"),
    ('-', "1100001"),
    ('+', "1100000"),
    ('?', "1011001"),
    ('!', "1011000"),
    ('"', "1010101"),
    ('X', "1010100"),
    ('0', "0010101"),
    ('J', "0010100"),
    ('1', "0010001"),
    ('Q', "0010000"),
    ('2', "0001001"),
    ('Z', "0001000"),
    ('3', "0000101"),
    ('5', "0000100"),
    ('4', "11110101"),
    ('9', "11110100"),
    ('8', "11110001"),
    ('6', "11110000"),
    ('7', "11101011"),
    ('/', "11101010"),
];

/// The text shown for a command code (first T6 entry), with its leading space.
pub fn command_text(code: u8) -> &'static str {
    COMMANDS.iter().find(|c| c.0 == code).map_or("", |c| c.1)
}

/// The code of a T6 command text (any of its spellings, with its leading space).
pub fn command_code(text: &str) -> Option<u8> {
    COMMANDS.iter().find(|c| c.1 == text).map(|c| c.0)
}

pub(crate) fn has_checksum(code: u8) -> bool {
    matches!(code, 5 | 9 | 10 | 11 | 12 | 13 | 24)
}

pub(crate) fn is_snr_cmd(code: u8) -> bool {
    matches!(code, 25 | 29)
}

/// SNR as JS8 writes it: sign always, at least two digits (`+05`, `-12`).
pub fn format_snr(snr: i32) -> String {
    if (-60..=60).contains(&snr) {
        format!("{}{:02}", if snr < 0 { '-' } else { '+' }, snr.abs())
    } else {
        String::new()
    }
}

/// What a frame (or, after reassembly, a whole message) says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Kind {
    Heartbeat,
    Cq,
    /// Announces a compound callsign (and grid) for the directed frame that follows.
    Compound,
    /// Destination + command; the sender came in the preceding compound frame.
    CompoundDirected,
    Directed,
    /// Free text.
    Data,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Message {
    pub kind: Kind,
    pub from: Option<String>,
    pub to: Option<String>,
    /// T6 command code.
    pub cmd: Option<u8>,
    /// The number of `SNR`-type commands (already −31).
    pub num: Option<i32>,
    pub grid: Option<String>,
    /// Data text; for a CQ the CQ text (T8).
    pub text: String,
    /// A frame with LAST ended it (false: closed by the 60 s timeout, or not ended yet).
    pub last: bool,
    /// Reassembled messages: where their frames came from (`js8-messaging.md` 1.3 gap 1).
    pub head: Option<Head>,
}

/// The `now_s` / `freq_hz` given to [`Reassembler::push`] for a message's frames: when its first
/// frame came, and when and where its directed (header) frame came.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Head {
    pub start_s: f64,
    pub at_s: f64,
    pub freq_hz: f64,
}

impl Message {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            from: None,
            to: None,
            cmd: None,
            num: None,
            grid: None,
            text: String::new(),
            last: false,
            head: None,
        }
    }

    /// The command as a word (`SNR?`, `MSG`, `HEARTBEAT`, `CQ DX` …), empty for free text.
    pub fn command(&self) -> String {
        match self.kind {
            Kind::Heartbeat => "HEARTBEAT".into(),
            Kind::Cq => self.text.clone(),
            _ => self.cmd.map_or("", command_text).trim().into(),
        }
    }

    fn num_text(&self) -> String {
        match (self.num, self.cmd) {
            (Some(n), Some(c)) if is_snr_cmd(c) => format!(" {}", format_snr(n)),
            (Some(n), _) => format!(" {n}"),
            _ => String::new(),
        }
    }

    /// The text JS8Call shows for one frame.
    pub fn display(&self) -> String {
        let s = |o: &Option<String>| o.clone().unwrap_or_default();
        let cmd = self.cmd.map_or("", command_text);
        match self.kind {
            Kind::Heartbeat => format!("{}: @HB HEARTBEAT {} ", s(&self.from), s(&self.grid)),
            Kind::Cq => format!(
                "{}: @ALLCALL {} {} ",
                s(&self.from),
                self.text,
                s(&self.grid)
            ),
            Kind::Compound => format!("{}: ", s(&self.from)),
            Kind::CompoundDirected => format!("{}{cmd}{} ", s(&self.to), self.num_text()),
            Kind::Directed => format!(
                "{}: {}{cmd}{} ",
                s(&self.from),
                s(&self.to),
                self.num_text()
            ),
            Kind::Data => self.text.clone(),
        }
    }
}

// ---------------------------------------------------------------- field encodings

fn alnum(c: char) -> Option<u64> {
    ALNUM.iter().position(|a| *a as char == c).map(|p| p as u64)
}

/// 28-bit standard callsign (3.2.1) and its portable flag.
fn pack_call(call: &str) -> Option<(u32, bool)> {
    if let Some(i) = GROUPS.iter().position(|g| *g == call) {
        return Some((NBASE + 1 + i as u32, false));
    }
    let (mut c, portable) = match call.strip_suffix("/P") {
        Some(base) => (base.to_string(), true),
        None => (call.to_string(), false),
    };
    if let Some(rest) = c.strip_prefix("3DA0") {
        c = format!("3D0{rest}");
    } else if c.starts_with("3X") && c[2..].starts_with(|ch: char| ch.is_ascii_uppercase()) {
        c = format!("Q{}", &c[2..]);
    }
    if !(2..=6).contains(&c.len()) || !c.is_ascii() {
        return None;
    }
    let padded = if c.as_bytes().get(2).is_some_and(u8::is_ascii_digit) {
        format!("{c:<6}")
    } else {
        format!(" {c:<5}")
    };
    let b: Vec<char> = padded.chars().collect();
    if b.len() != 6 {
        return None;
    }
    let ok = (b[0].is_ascii_digit() || b[0].is_ascii_uppercase() || b[0] == ' ')
        && (b[1].is_ascii_digit() || b[1].is_ascii_uppercase())
        && b[2].is_ascii_digit()
        && b[3..]
            .iter()
            .all(|ch| ch.is_ascii_uppercase() || *ch == ' ');
    if !ok {
        return None;
    }
    let a = |ch: char| alnum(ch).unwrap() as u32;
    let mut v = a(b[0]);
    v = 36 * v + a(b[1]);
    v = 10 * v + a(b[2]);
    for ch in &b[3..] {
        v = 27 * v + a(*ch) - 10;
    }
    Some((v, portable))
}

fn unpack_call(mut v: u32, portable: bool) -> String {
    if v >= NBASE {
        return GROUPS
            .get((v - NBASE) as usize - 1)
            .copied()
            .unwrap_or("")
            .to_string();
    }
    let mut b = [' '; 6];
    for i in (3..6).rev() {
        b[i] = ALNUM[(v % 27 + 10) as usize] as char;
        v /= 27;
    }
    b[2] = ALNUM[(v % 10) as usize] as char;
    v /= 10;
    b[1] = ALNUM[(v % 36) as usize] as char;
    b[0] = ALNUM[(v / 36).min(38) as usize] as char;
    let mut c: String = b.iter().collect::<String>().trim().to_string();
    if let Some(rest) = c.strip_prefix("3D0") {
        c = format!("3DA0{rest}");
    } else if c.starts_with('Q') && c[1..].starts_with(|ch: char| ch.is_ascii_uppercase()) {
        c = format!("3X{}", &c[1..]);
    }
    if portable {
        c.push_str("/P");
    }
    c
}

/// 50-bit compound callsign (3.2.2).
fn pack_compound(call: &str) -> Option<u64> {
    let mut c: Vec<char> = call
        .chars()
        .filter(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || " /@".contains(*ch))
        .collect();
    if c.len() > 3 && c[3] != '/' {
        c.insert(3, ' ');
    }
    if c.len() > 7 && c[7] != '/' {
        c.insert(7, ' ');
    }
    c.resize(11, ' ');
    let mut v = alnum(c[0])?;
    for (i, ch) in c.iter().enumerate().skip(1) {
        v = match i {
            3 | 7 => v * 2 + (*ch == '/') as u64,
            _ => v * 38 + alnum(*ch).filter(|x| *x < 38)?,
        };
    }
    (v != 0).then_some(v)
}

fn unpack_compound(mut v: u64) -> String {
    let mut c = [' '; 11];
    for i in (1..11).rev() {
        c[i] = match i {
            3 | 7 => {
                if v % 2 == 1 {
                    '/'
                } else {
                    ' '
                }
            }
            _ => ALNUM[(v % 38) as usize] as char,
        };
        v /= if i == 3 || i == 7 { 2 } else { 38 };
    }
    c[0] = ALNUM[(v % 39) as usize] as char;
    c.iter().filter(|ch| **ch != ' ').collect()
}

/// A standard (directed-frame) callsign or group.
fn is_standard(call: &str) -> bool {
    pack_call(call).is_some()
}

/// Anything we accept as a callsign: standard, a group, or a compound call one part of which is standard.
pub(crate) fn is_callsign(call: &str) -> bool {
    is_standard(call)
        || (call.len() > 1
            && call.starts_with('@')
            && call[1..]
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '/'))
        || (call.contains('/') && call.len() <= 11 && call.split('/').any(is_standard))
}

/// Grid locator → 15 bits (3.2.3); `None` = not a grid.
pub(crate) fn pack_grid(grid: &str) -> Option<u16> {
    let g = grid.as_bytes();
    if g.len() < 4
        || !(b'A'..=b'R').contains(&g[0])
        || !(b'A'..=b'R').contains(&g[1])
        || !g[2].is_ascii_digit()
        || !g[3].is_ascii_digit()
    {
        return None;
    }
    let (l1, l2, d1, d2) = (
        (g[0] - b'A') as u16,
        (g[1] - b'A') as u16,
        (g[2] - b'0') as u16,
        (g[3] - b'0') as u16,
    );
    Some((179 - 10 * l1 - d1) * 180 + 10 * l2 + d2)
}

fn unpack_grid(v: u16) -> Option<String> {
    if v > 32_400 {
        return None;
    }
    let (q, r) = (v / 180, v % 180);
    let l1 = (179u16.checked_sub(q)? / 10).min(17);
    let d1 = (179 - q) % 10;
    let ch = |x: u16, base: u8| (base + x as u8) as char;
    Some(
        [
            ch(l1, b'A'),
            ch((r / 10).min(17), b'A'),
            ch(d1, b'0'),
            ch(r % 10, b'0'),
        ]
        .iter()
        .collect(),
    )
}

// ---------------------------------------------------------------- bits

#[derive(Default)]
struct Bits(Vec<u8>);

impl Bits {
    fn put(&mut self, v: u64, width: usize) -> &mut Self {
        self.0
            .extend((0..width).rev().map(|b| ((v >> b) & 1) as u8));
        self
    }
}

fn get(bits: &[u8], from: usize, width: usize) -> u64 {
    bits[from..from + width]
        .iter()
        .fold(0, |a, b| a * 2 + *b as u64)
}

/// Appends a `0` and `1`s up to 72 bits.
fn pad(mut bits: Vec<u8>) -> Vec<u8> {
    bits.push(0);
    bits.resize(72, 1);
    bits
}

/// The content before the last 0 bit (the padding), from `start`.
fn unpad(bits: &[u8], start: usize) -> &[u8] {
    let end = bits.iter().rposition(|b| *b == 0).unwrap_or(0);
    if end > start { &bits[start..end] } else { &[] }
}

fn huffman_code(c: char) -> Option<&'static str> {
    HUFFMAN.iter().find(|h| h.0 == c).map(|h| h.1)
}

fn huffman_decode(bits: &[u8]) -> String {
    let mut out = String::new();
    let mut cur = String::new();
    for b in bits {
        cur.push(if *b == 1 { '1' } else { '0' });
        if let Some(h) = HUFFMAN.iter().find(|h| h.1 == cur) {
            out.push(h.0);
            cur.clear();
        } else if cur.len() >= 8 {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------- unpack

/// Reads one frame (spec 3.1). `None` if it carries nothing we can show.
pub fn unpack(frame: &Frame) -> Option<Message> {
    let bits = frame.payload_bits();
    if bits.len() != 72 {
        return None;
    }
    let data = |text: String| {
        (!text.is_empty()).then(|| Message {
            text,
            ..Message::new(Kind::Data)
        })
    };
    let fast = || {
        (frame.i3 & DATA != 0)
            .then(|| data(jsc::decode(unpad(&bits, 0))))
            .flatten()
    };
    let normal = || {
        (frame.i3 & DATA == 0 && bits[0] == 1).then(|| {
            let content = unpad(&bits, 2);
            data(if bits[1] == 1 {
                jsc::decode(content)
            } else {
                huffman_decode(content)
            })
        })?
    };
    fast()
        .or_else(normal)
        .or_else(|| structured(&bits, frame.i3))
}

fn structured(bits: &[u8], i3: u8) -> Option<Message> {
    let ty = get(bits, 0, 3);
    if ty != 0 && i3 & DATA != 0 {
        return None;
    }
    match ty {
        0..=2 => {
            let call = unpack_compound(get(bits, 3, 50));
            let extra = get(bits, 53, 16) as u16;
            let b3 = get(bits, 69, 3) as usize;
            match ty {
                0 => {
                    let cq = extra & 0x8000 != 0;
                    let mut m = Message::new(if cq { Kind::Cq } else { Kind::Heartbeat });
                    m.grid = unpack_grid(extra & 0x7FFF);
                    m.to = Some(if cq { "@ALLCALL" } else { "@HB" }.into());
                    if cq {
                        m.text = CQS[b3].into();
                    }
                    m.from = Some(call);
                    Some(m)
                }
                1 => Some(Message {
                    from: Some(call),
                    grid: unpack_grid(extra),
                    ..Message::new(Kind::Compound)
                }),
                _ => {
                    let c = extra.checked_sub(32_410).filter(|c| *c < 357)?;
                    let (code, n) = if c & 128 != 0 {
                        (
                            if c & 64 != 0 { 29 } else { 25 },
                            Some((c & 63) as i32 - 31),
                        )
                    } else {
                        ((c & 127).min(31) as u8, None)
                    };
                    Some(Message {
                        from: Some(PLACEHOLDER.into()),
                        to: Some(call),
                        cmd: Some(code),
                        num: n,
                        ..Message::new(Kind::CompoundDirected)
                    })
                }
            }
        }
        3 => {
            let from = unpack_call(get(bits, 3, 28) as u32, bits[64] == 1);
            let to = unpack_call(get(bits, 31, 28) as u32, bits[65] == 1);
            let n = get(bits, 66, 6) as i32;
            if from.is_empty() || to.is_empty() {
                return None;
            }
            Some(Message {
                from: Some(from),
                to: Some(to),
                cmd: Some(get(bits, 59, 5) as u8),
                num: (n != 0).then_some(n - 31),
                ..Message::new(Kind::Directed)
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------- build

/// The characters of `text` that cannot be sent (after upper-casing), each once, in order.
pub fn unsendable(text: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    for c in text.to_uppercase().chars().filter(|c| !crate::jsc::sendable(*c) && *c != '\n') {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// CRC-16/KERMIT over the Latin-1 bytes of `text`, as 3 B41 characters (spec 3.8).
pub fn checksum(text: &str) -> String {
    let mut crc: u16 = 0;
    for c in text.chars() {
        crc ^= (c as u32 & 0xFF) as u16;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0x8408
            } else {
                crc >> 1
            };
        }
    }
    let v = crc as usize;
    [B41[v / 1681], B41[(v % 1681) / 41], B41[v % 41]]
        .iter()
        .map(|b| *b as char)
        .collect()
}

/// `s` starts with `word` followed by a space or the end.
fn starts_word(s: &str, word: &str) -> bool {
    s.strip_prefix(word)
        .is_some_and(|r| r.is_empty() || r.starts_with(' '))
}

/// A heartbeat or CQ at the start of `line`: (payload, characters used).
fn parse_heartbeat(line: &str, my_call: &str) -> Option<(Vec<u8>, usize)> {
    let rest = line
        .strip_prefix("@ALLCALL ")
        .or_else(|| line.strip_prefix("@HB "))
        .unwrap_or(line);
    let (cq, word) = if let Some(i) = CQS.iter().position(|c| starts_word(rest, c)) {
        (Some(i), CQS[i])
    } else if starts_word(rest, "HEARTBEAT") && !rest.starts_with("HEARTBEAT SNR") {
        (None, "HEARTBEAT")
    } else if starts_word(rest, "HB") {
        (None, "HB")
    } else {
        return None;
    };
    let mut used = line.len() - rest.len() + word.len();
    let after = &line[used..];
    let token = after
        .strip_prefix(' ')
        .and_then(|t| t.split(' ').next())
        .unwrap_or("");
    let grid = pack_grid(token).filter(|_| token.len() <= 8);
    if grid.is_some() {
        used += 1 + token.len();
    }
    let extra = grid.unwrap_or(32_767) | if cq.is_some() { 0x8000 } else { 0 };
    let mut b = Bits::default();
    b.put(0, 3)
        .put(pack_compound(my_call)?, 50)
        .put(extra as u64, 16)
        .put(cq.unwrap_or(0) as u64, 3);
    Some((b.0, used))
}

/// A back-tick compound announcement: `` `CALL GRID``.
fn parse_compound(line: &str) -> Option<(Vec<u8>, usize)> {
    let rest = line.strip_prefix('`')?;
    let mut words = rest.split(' ');
    let call = words.next()?;
    let grid_word = words.next().unwrap_or("");
    let grid = pack_grid(grid_word);
    let used = 1
        + call.len()
        + if grid.is_some() {
            1 + grid_word.len()
        } else {
            0
        };
    let mut b = Bits::default();
    b.put(1, 3)
        .put(pack_compound(call)?, 50)
        .put(grid.unwrap_or(32_767) as u64, 16)
        .put(0, 3);
    Some((b.0, used))
}

struct Directed {
    to: String,
    code: u8,
    num: Option<i32>,
    used: usize,
}

/// `TO` + command (+ number) at the start of `line` (spec 3.7 step 4).
fn parse_directed(line: &str, my_call: &str) -> Option<Directed> {
    const PLAIN: [&str; 10] = [
        "AGN?",
        "QSL?",
        "HW CPY?",
        "MSG TO:",
        "SNR?",
        "INFO?",
        "GRID?",
        "STATUS?",
        "QUERY MSGS?",
        "HEARING?",
    ];
    const WORDS: [&str; 21] = [
        "STATUS",
        "HEARING",
        "QUERY CALL",
        "QUERY MSGS",
        "QUERY",
        "CMD",
        "MSG",
        "NACK",
        "ACK",
        "73",
        "YES",
        "NO",
        "HEARTBEAT SNR",
        "SNR",
        "QSL",
        "RR",
        "SK",
        "FB",
        "INFO",
        "GRID",
        "DIT DIT",
    ];
    let to_len = line
        .char_indices()
        .find(|(i, c)| {
            !(c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '/' || (*c == '@' && *i == 0))
        })
        .map_or(line.len(), |(i, _)| i);
    let to = &line[..to_len];
    if to.is_empty() || to == my_call || !is_callsign(to) {
        return None;
    }
    let after = &line[to_len..];
    let try_cmd = |s: &str| -> Option<(String, usize)> {
        if let Some(w) = PLAIN.iter().find(|w| s.starts_with(**w)) {
            return Some((format!(" {w}"), w.len()));
        }
        if let Some(w) = WORDS.iter().find(|w| starts_word(s, w)) {
            return Some((format!(" {w}"), w.len()));
        }
        match s.chars().next()? {
            c @ ('?' | '>') => Some((c.to_string(), 1)),
            ' ' => Some((" ".into(), 1)),
            _ => None,
        }
    };
    let (cmd, mut used) = match after.strip_prefix(' ').and_then(try_cmd) {
        Some((c, n)) => (c, n + 1),
        None => try_cmd(after)?,
    };
    let code = COMMANDS.iter().find(|c| c.1 == cmd).map(|c| c.0)?;
    let mut num = None;
    if is_snr_cmd(code) {
        let s = &after[used..];
        let sp = s.starts_with(' ') as usize;
        let t = &s[sp..];
        let sign = t.starts_with(['+', '-']) as usize;
        let digits = t[sign..].chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && t[sign + digits..].chars().next().is_none_or(|c| c == ' ') {
            num = t[..sign + digits]
                .parse::<i32>()
                .ok()
                .map(|n| n.clamp(-30, 31));
            used += sp + sign + digits;
        }
    }
    Some(Directed {
        to: to.into(),
        code,
        num,
        used: to_len + used,
    })
}

/// A part of a typed line the composer shows as a pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pill {
    /// The station it is for.
    Call,
    /// A group (`@NAME`, `@ALLCALL`).
    Group,
    /// A relay path (`RELAY>FINAL`, `R1>R2>FINAL`).
    Relay,
    /// A directed command (`SNR?`, `MSG`, `ACK`…), with its number.
    Command,
}

/// The pills of a typed line: the addressee and the command at its start, as byte ranges, when
/// the line would go out as a directed message (spec 3.7 step 4). Empty for anything else.
pub fn pills(text: &str, my_call: &str) -> Vec<(std::ops::Range<usize>, Pill)> {
    if !text.is_ascii() {
        return Vec::new();
    }
    let lead = text.len() - text.trim_start().len();
    let line = text[lead..].to_uppercase();
    let Some(d) = parse_directed(&line, &my_call.trim().to_uppercase()) else { return Vec::new() };
    let to = lead..lead + d.to.len();
    if d.code == 5 {
        let path = line.find(' ').unwrap_or(line.len());
        return vec![(lead..lead + path, Pill::Relay)];
    }
    let mut out = vec![(to.clone(), if d.to.starts_with('@') { Pill::Group } else { Pill::Call })];
    let from = to.end + line[d.to.len()..].starts_with(' ') as usize;
    // Directed free text (a space as the command) has nothing to show.
    if d.code != 31 && from < lead + d.used {
        out.push((from..lead + d.used, Pill::Command));
    }
    out
}

/// One data frame's payload from the start of `text`, and how many characters it holds.
fn data_frame(text: &str, mode: Submode) -> (Vec<u8>, usize) {
    let fill = |mut bits: Vec<u8>, codes: &mut dyn Iterator<Item = (Vec<u8>, usize)>| {
        let mut chars = 0;
        for (code, n) in codes {
            if bits.len() + code.len() >= 72 {
                break;
            }
            bits.extend(code);
            chars += n;
        }
        (pad(bits), chars)
    };
    let jsc_codes = jsc::encode(text);
    let mut jsc_iter = jsc_codes.into_iter().map(|c| (c.bits, c.chars));
    if mode != Submode::Normal {
        return fill(Vec::new(), &mut jsc_iter);
    }
    let jsc = fill(vec![1, 1], &mut jsc_iter);
    let huff = text.chars().all(|c| huffman_code(c).is_some()).then(|| {
        let mut it = text.chars().map(|c| {
            (
                huffman_code(c).unwrap().bytes().map(|b| b - b'0').collect(),
                1,
            )
        });
        fill(vec![1, 0], &mut it)
    });
    match huff {
        Some(h) if h.1 > jsc.1 => h,
        _ => jsc,
    }
}

/// Turns one typed line into frames (spec 3.7). `selected` is the callsign selected in the UI.
pub fn build_frames(
    text: &str,
    my_call: &str,
    my_grid: &str,
    selected: Option<&str>,
    mode: Submode,
) -> Vec<Frame> {
    let my_call = my_call.trim().to_uppercase();
    let my_grid = my_grid.trim().to_uppercase();
    let mut line = text.trim().to_uppercase();
    for sep in [":", " "] {
        if let Some(rest) = line.strip_prefix(&format!("{my_call}{sep}")) {
            line = rest.trim_start().to_string();
            break;
        }
    }
    if let Some(sel) = selected.map(str::to_uppercase).filter(|s| !s.is_empty()) {
        let first = line.split([' ', '>', '?']).next().unwrap_or("");
        let skip = line.starts_with(&sel)
            || line.starts_with('`')
            || line.starts_with("@ALLCALL")
            || CQS.iter().any(|c| starts_word(&line, c))
            || starts_word(&line, "HB")
            || (first.len() > 3 && is_callsign(first));
        if !skip {
            line = format!("{sel} {line}");
        }
    }
    let mut frames = build(&line, &my_call, &my_grid, mode);
    if frames.first().is_some_and(|f| f.1) && !line.contains(&my_call) {
        frames = build(&format!("{my_call}: {line}"), &my_call, &my_grid, mode);
    }
    let n = frames.len();
    frames
        .into_iter()
        .enumerate()
        .map(|(i, (bits, data))| {
            let mut i3 = 0;
            if i == 0 {
                i3 |= FIRST;
            }
            if i + 1 == n {
                i3 |= LAST;
            }
            if data && mode != Submode::Normal {
                i3 |= DATA;
            }
            Frame::from_payload_bits(&bits, i3)
        })
        .collect()
}

/// (payload, is data) for each frame of `line`.
fn build(line: &str, my_call: &str, my_grid: &str, mode: Submode) -> Vec<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut rest = line.to_string();
    let mut structured = true;
    while !rest.is_empty() {
        if structured {
            if let Some((bits, used)) =
                parse_heartbeat(&rest, my_call).or_else(|| parse_compound(&rest))
            {
                out.push((bits, false));
                rest = rest[used..].trim_start().to_string();
                continue;
            }
            if let Some(d) = parse_directed(&rest, my_call) {
                structured = false;
                let cmd_num = d.num.map_or(0, |n| (n + 31) as u64);
                match (pack_call(my_call), pack_call(&d.to)) {
                    (Some((from, from_p)), Some((to, to_p))) => {
                        let mut b = Bits::default();
                        b.put(3, 3)
                            .put(from as u64, 28)
                            .put(to as u64, 28)
                            .put(d.code as u64, 5)
                            .put(from_p as u64, 1)
                            .put(to_p as u64, 1)
                            .put(cmd_num, 6);
                        out.push((b.0, false));
                    }
                    _ => {
                        let (Some(me), Some(to)) = (pack_compound(my_call), pack_compound(&d.to))
                        else {
                            return out;
                        };
                        let mut b = Bits::default();
                        b.put(1, 3)
                            .put(me, 50)
                            .put(pack_grid(my_grid).unwrap_or(32_767) as u64, 16)
                            .put(0, 3);
                        out.push((b.0, false));
                        let c = if is_snr_cmd(d.code) {
                            128 + 64 * (d.code == 29) as u64 + (cmd_num & 63)
                        } else {
                            d.code as u64 & 127
                        };
                        let mut b = Bits::default();
                        b.put(2, 3).put(to, 50).put(32_410 + c, 16).put(0, 3);
                        out.push((b.0, false));
                    }
                }
                rest = rest[d.used..].trim_start().to_string();
                if has_checksum(d.code) && !rest.is_empty() {
                    rest = format!("{rest} {}", checksum(&rest));
                }
                continue;
            }
        }
        structured = false;
        let (bits, chars) = data_frame(&rest, mode);
        // A character no code can carry is dropped rather than looping forever.
        let skip = rest
            .char_indices()
            .nth(chars.max(1))
            .map_or(rest.len(), |(i, _)| i);
        if chars > 0 {
            out.push((bits, true));
        }
        rest = rest[skip..].to_string();
    }
    out
}

// ---------------------------------------------------------------- reassembly

struct Buffer {
    freq_hz: f64,
    last_s: f64,
    head: Head,
    cmd: Option<Message>,
    compounds: VecDeque<String>,
    text: String,
}

/// Joins the frames of multi-frame messages (spec 3.9), per audio offset. Feed it every decoded
/// frame of one submode in time order; it returns what is ready to show.
pub struct Reassembler {
    mode: Submode,
    buffers: Vec<Buffer>,
    seen: Vec<(String, f64)>,
}

/// An end-of-transmission marker appended to free text whose frame had LAST.
pub const EOT: char = '♢';

impl Reassembler {
    pub fn new(mode: Submode) -> Self {
        Self {
            mode,
            buffers: Vec::new(),
            seen: Vec::new(),
        }
    }

    /// `now_s`: any monotonic time in seconds (used for duplicate suppression and timeouts).
    pub fn push(&mut self, frame: &Frame, freq_hz: f64, now_s: f64) -> Vec<Message> {
        let half = self.mode.period_s() as f64 / 2.0;
        self.seen.retain(|(_, t)| now_s - *t < half);
        if self.seen.iter().any(|(f, _)| *f == frame.text) {
            return Vec::new();
        }
        self.seen.push((frame.text.clone(), now_s));
        let mut out = self.expire(now_s);
        let Some(mut msg) = unpack(frame) else { return out };
        let last = frame.i3 & LAST != 0;
        msg.last = last;
        msg.head = Some(Head { start_s: now_s, at_s: now_s, freq_hz });
        let thr = self.mode.rx_threshold();
        let mut idx = self
            .buffers
            .iter()
            .position(|b| (b.freq_hz - freq_hz).abs() <= thr);
        if let Some(i) = idx {
            if frame.i3 & FIRST != 0 {
                self.buffers.remove(i);
                idx = None;
            } else {
                self.buffers[i].freq_hz = freq_hz;
                self.buffers[i].last_s = now_s;
            }
        }
        let open = |bufs: &mut Vec<Buffer>| -> usize {
            idx.unwrap_or_else(|| {
                bufs.push(Buffer {
                    freq_hz,
                    last_s: now_s,
                    head: Head { start_s: now_s, at_s: now_s, freq_hz },
                    cmd: None,
                    compounds: VecDeque::new(),
                    text: String::new(),
                });
                bufs.len() - 1
            })
        };
        match msg.kind {
            Kind::Heartbeat | Kind::Cq => out.push(msg),
            Kind::Compound => {
                let i = open(&mut self.buffers);
                self.buffers[i]
                    .compounds
                    .push_back(msg.from.unwrap_or_default());
            }
            Kind::Directed | Kind::CompoundDirected => {
                let placeholder = msg.from.as_deref() == Some(PLACEHOLDER)
                    || msg.to.as_deref() == Some(PLACEHOLDER);
                // Every command but `?` (code 0 written as `?`, never sent as such) is buffered.
                if !last || placeholder {
                    let i = open(&mut self.buffers);
                    (self.buffers[i].head.at_s, self.buffers[i].head.freq_hz) = (now_s, freq_hz);
                    self.buffers[i].cmd = Some(msg);
                    self.buffers[i].text.clear();
                    if last {
                        out.extend(Self::finish(self.buffers.remove(i), true));
                    }
                } else {
                    out.push(msg);
                }
            }
            Kind::Data => match idx.filter(|i| self.buffers[*i].cmd.is_some()) {
                Some(i) => {
                    self.buffers[i].text.push_str(&msg.text);
                    if last {
                        out.extend(Self::finish(self.buffers.remove(i), true));
                    }
                }
                None => out.push(Message {
                    text: if last {
                        format!("{}{EOT}", msg.text)
                    } else {
                        msg.text
                    },
                    ..msg
                }),
            },
        }
        out
    }

    /// Directed messages still arriving (header heard, last frame not yet): (from, to, audio
    /// offset). JS8Call holds its own transmission while one of these is for its station.
    pub fn receiving(&self) -> Vec<(String, String, f64)> {
        self.buffers
            .iter()
            .filter_map(|b| {
                let m = b.cmd.as_ref()?;
                Some((m.from.clone().unwrap_or_default(), m.to.clone().unwrap_or_default(), b.freq_hz))
            })
            .collect()
    }

    /// Closes buffers that have been quiet for 60 s as if their last frame had arrived.
    pub fn expire(&mut self, now_s: f64) -> Vec<Message> {
        let (old, keep) = std::mem::take(&mut self.buffers)
            .into_iter()
            .partition(|b: &Buffer| now_s - b.last_s > 60.0);
        self.buffers = keep;
        old.into_iter().filter_map(|b| Self::finish(b, false)).collect()
    }

    fn finish(mut b: Buffer, last: bool) -> Option<Message> {
        let mut m = b.cmd?;
        (m.last, m.head) = (last, Some(b.head));
        for slot in [&mut m.from, &mut m.to] {
            if slot.as_deref() == Some(PLACEHOLDER)
                && let Some(c) = b.compounds.pop_front()
            {
                *slot = Some(c);
            }
        }
        m.kind = Kind::Directed;
        let text = b.text.trim_end();
        m.text = if m.cmd.is_some_and(has_checksum) && !text.is_empty() {
            let t = text.trim_start();
            let n = t.chars().count();
            if n < 4 {
                return None;
            }
            let (body, sum) = t.split_at(t.char_indices().nth(n - 3).unwrap().0);
            let body = body.strip_suffix(' ').unwrap_or(body);
            if checksum(body) != sum {
                return None;
            }
            body.to_string()
        } else {
            text.to_string()
        };
        Some(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (my call, selected, text, mode, frames (text, i3), display per frame) from the spec.
    type Case = (
        &'static str,
        Option<&'static str>,
        &'static str,
        Submode,
        &'static [(&'static str, u8)],
        &'static [&'static str],
    );
    const CASES: &[Case] = &[
        (
            "K1ABC",
            None,
            "K1ABC: HEARTBEAT FN42",
            Submode::Normal,
            &[("2URtg4DOOiD0", 3)],
            &["K1ABC: @HB HEARTBEAT FN42 "],
        ),
        (
            "K1ABC",
            None,
            "W9XYZ SNR?",
            Submode::Normal,
            &[("Vk64SVBkzs00", 3)],
            &["K1ABC: W9XYZ SNR? "],
        ),
        (
            "K1ABC",
            None,
            "HELLO WORLD",
            Submode::Normal,
            &[("v9O7ZdLQNYuM", 1), ("tkKF++++++++", 2)],
            &["K1ABC: HELLO ", "WORLD"],
        ),
        (
            "K1ABC",
            None,
            "HELLO WORLD",
            Submode::Fast,
            &[("abWUETLfUBXR", 5), ("UvG+++++++++", 6)],
            &["K1ABC: HELLO ", "WORLD"],
        ),
        (
            "K1ABC",
            None,
            "W9XYZ MSG HELLO THERE",
            Submode::Turbo,
            &[("Vk64SVBkzsa0", 1), ("UBXVqUcOQ1F+", 6)],
            &["K1ABC: W9XYZ MSG ", "HELLO THERE J8F"],
        ),
        (
            "K1ABC",
            None,
            "CQ CQ CQ FN42",
            Submode::Slow,
            &[("2URtg4DOPiD0", 3)],
            &["K1ABC: @ALLCALL CQ CQ CQ FN42 "],
        ),
        (
            "W9XYZ",
            None,
            "K1ABC SNR -07",
            Submode::Normal,
            &[("VoxlT-uOHnaO", 3)],
            &["W9XYZ: K1ABC SNR -07 "],
        ),
        (
            "K1ABC/MM",
            None,
            "HEARTBEAT FN42",
            Submode::Normal,
            &[("2URtg4urWiD0", 3)],
            &["K1ABC/MM: @HB HEARTBEAT FN42 "],
        ),
        (
            "K1ABC/P",
            None,
            "W9XYZ SNR?",
            Submode::Normal,
            &[("Vk64SVBkzs20", 3)],
            &["K1ABC/P: W9XYZ SNR? "],
        ),
        (
            "K1ABC",
            None,
            "W9XYZ/MM SNR?",
            Submode::Normal,
            &[("AURtg4DOOiD0", 1), ("J+8PCiY-W+JG", 2)],
            &["K1ABC: ", "W9XYZ/MM SNR? "],
        ),
        (
            "K1ABC",
            None,
            "@ALLCALL CQ",
            Submode::Normal,
            &[("2URtg4DOP+++", 3)],
            &["K1ABC: @ALLCALL CQ  "],
        ),
        (
            "K1ABC",
            None,
            "W9XYZ HELLO",
            Submode::Normal,
            &[("Vk64SVBkzty0", 1), ("tYuK++++++++", 2)],
            &["K1ABC: W9XYZ  ", "HELLO"],
        ),
        (
            "K1ABC",
            None,
            "W9XYZ>K2DEF HI THERE",
            Submode::Normal,
            &[
                ("Vk64SVBkzsK0", 1),
                ("v9PddQMu4+Ht", 0),
                ("y9PYF+++++++", 2),
            ],
            &["K1ABC: W9XYZ> ", "K2DEF HI THERE ", "92A"],
        ),
        (
            "K1ABC",
            Some("W9XYZ"),
            "GOOD MORNING",
            Submode::Normal,
            &[("Vk64SVBkzty0", 1), ("zqCJO7++++++", 2)],
            &["K1ABC: W9XYZ  ", "GOOD MORNING"],
        ),
    ];

    #[test]
    fn spec_frames_build_and_unpack() {
        for (call, sel, text, mode, frames, display) in CASES {
            let built = build_frames(text, call, "FN42", *sel, *mode);
            let want: Vec<Frame> = frames.iter().map(|(t, i3)| Frame::new(*t, *i3)).collect();
            assert_eq!(built, want, "{call} {text:?}");
            let shown: Vec<String> = want
                .iter()
                .map(|f| unpack(f).expect("unpacks").display())
                .collect();
            assert_eq!(shown, *display, "{call} {text:?}");
        }
    }

    #[test]
    fn pills_mark_the_addressee_and_command() {
        assert_eq!(pills("W9XYZ SNR?", "K1ABC"), [(0..5, Pill::Call), (6..10, Pill::Command)]);
        assert_eq!(pills(" w9xyz snr -07 hi", "K1ABC"), [(1..6, Pill::Call), (7..14, Pill::Command)]);
        assert_eq!(pills("@ARES MSG HELLO", "K1ABC"), [(0..5, Pill::Group), (6..9, Pill::Command)]);
        assert_eq!(pills("W9XYZ>K2DEF HI THERE", "K1ABC"), [(0..11, Pill::Relay)]);
        assert_eq!(pills("W9XYZ HELLO", "K1ABC"), [(0..5, Pill::Call)]);
        assert!(pills("HELLO WORLD", "K1ABC").is_empty());
        assert!(pills("K1ABC SNR?", "K1ABC").is_empty());
        assert!(pills("W9XYZ SNR? ♢", "K1ABC").is_empty());
    }

    #[test]
    fn checksum_matches_spec() {
        assert_eq!(checksum("HELLO THERE"), "J8F");
        assert_eq!(checksum("K2DEF HI THERE"), "92A");
        // Lower case is sent upper-cased; Latin-1 letters go, other characters do not.
        assert!(unsendable("hej Søren, 73!").is_empty());
        assert_eq!(unsendable("50 € or 5™ €"), ['€', '™']);
    }

    #[test]
    fn callsign_and_grid_fields_round_trip() {
        for c in [
            "K1ABC", "W9XYZ", "3DA0XY", "3XA1B", "G4AB", "@ALLCALL", "K1ABC/P",
        ] {
            let (v, p) = pack_call(c).unwrap_or_else(|| panic!("{c}"));
            assert_eq!(unpack_call(v, p), c);
        }
        for c in ["VK2/K1ABC", "K1ABC/MM", "@MYGROUP"] {
            assert_eq!(unpack_compound(pack_compound(c).unwrap()), c);
        }
        assert_eq!(pack_grid("FN42"), Some(22_632));
        assert_eq!(unpack_grid(22_632).as_deref(), Some("FN42"));
        assert_eq!(
            unpack_grid(pack_grid("AA00").unwrap()).as_deref(),
            Some("AA00")
        );
        assert_eq!(
            unpack_grid(pack_grid("RR99").unwrap()).as_deref(),
            Some("RR99")
        );
        assert_eq!(unpack_grid(32_767), None);
    }

    #[test]
    fn huffman_and_long_text_round_trip() {
        // Text only from the Huffman table makes Normal mode choose Huffman for some frames.
        let text = "THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG 0123456789 ?!+-./";
        for mode in Submode::ALL {
            let frames = build_frames(text, "K1ABC", "FN42", None, mode);
            let joined: String = frames.iter().map(|f| unpack(f).unwrap().text).collect();
            assert_eq!(joined, format!("K1ABC: {text}"), "{mode:?}");
        }
        assert_eq!(huffman_decode(&[0, 0, 0, 1, 1, 1, 0, 0]), "HE");
    }

    #[test]
    fn reassembles_directed_messages() {
        let feed = |frames: &[Frame], mode| {
            let mut r = Reassembler::new(mode);
            let mut out = Vec::new();
            for (k, f) in frames.iter().enumerate() {
                out.extend(r.push(f, 1500.0 + k as f64, k as f64 * mode.period_s() as f64));
            }
            out
        };
        let frames = build_frames("W9XYZ MSG HELLO THERE", "K1ABC", "FN42", None, Submode::Turbo);
        // Between the header frame and the last one the message counts as being received.
        let mut r = Reassembler::new(Submode::Turbo);
        assert!(r.push(&frames[0], 1500.0, 0.0).is_empty());
        assert_eq!(r.receiving(), [("K1ABC".to_string(), "W9XYZ".to_string(), 1500.0)]);
        assert_eq!(r.push(&frames[1], 1501.0, 6.0).len(), 1);
        assert!(r.receiving().is_empty());
        let out = feed(&frames, Submode::Turbo);
        assert_eq!(out.len(), 1);
        let m = &out[0];
        assert_eq!(
            (m.from.as_deref(), m.to.as_deref(), m.cmd, m.text.as_str()),
            (Some("K1ABC"), Some("W9XYZ"), Some(9), "HELLO THERE")
        );

        // Compound sender: the placeholder is filled from the compound frame.
        let out = feed(
            &build_frames("W9XYZ SNR -12", "VK2/K1ABC", "QF56", None, Submode::Normal),
            Submode::Normal,
        );
        assert_eq!(
            (out[0].from.as_deref(), out[0].to.as_deref(), out[0].num),
            (Some("VK2/K1ABC"), Some("W9XYZ"), Some(-12))
        );

        // A corrupted checksum drops the message.
        let mut frames = build_frames(
            "W9XYZ MSG HELLO THERE",
            "K1ABC",
            "FN42",
            None,
            Submode::Fast,
        );
        let last = frames.len() - 1;
        frames[last] = build_frames(
            "W9XYZ MSG HELLO THERX",
            "K1ABC",
            "FN42",
            None,
            Submode::Fast,
        )[last]
            .clone();
        assert!(feed(&frames, Submode::Fast).is_empty());

        // Free text: per frame, end marked; duplicates ignored.
        let f = build_frames("HELLO WORLD", "K1ABC", "FN42", None, Submode::Normal);
        let mut r = Reassembler::new(Submode::Normal);
        assert_eq!(r.push(&f[0], 1000.0, 0.0)[0].text, "K1ABC: HELLO ");
        assert!(r.push(&f[0], 1000.0, 1.0).is_empty());
        assert_eq!(r.push(&f[1], 1000.0, 15.0)[0].text, format!("WORLD{EOT}"));

        let hb = feed(
            &build_frames("CQ DX FN42", "K1ABC", "FN42", None, Submode::Normal),
            Submode::Normal,
        );
        assert_eq!(
            (hb[0].kind, hb[0].command().as_str(), hb[0].grid.as_deref()),
            (Kind::Cq, "CQ DX", Some("FN42"))
        );
    }
}
