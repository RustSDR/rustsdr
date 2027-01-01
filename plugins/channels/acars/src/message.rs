//! ACARS air-ground character protocol (ARINC 618): 7-bit characters with odd parity, the block
//! from the mode character to ETX/ETB, and its block check sequence (BCS, CRC-16).

pub const SOH: u8 = 0x01;
pub const STX: u8 = 0x02;
pub const ETX: u8 = 0x03;
pub const ETB: u8 = 0x17;
pub const SYN: u8 = 0x16;
pub const DEL: u8 = 0x7F;
pub const NAK: u8 = 0x15;

/// One ACARS block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub mode: char,
    /// Aircraft registration, without the leading dots that pad it to 7 characters.
    pub reg: String,
    /// Technical acknowledgement character (NAK = none).
    pub ack: char,
    pub label: String,
    /// Block identifier: '0'–'9' from the aircraft (downlink), letters from the ground.
    pub block: char,
    /// Downlink only: message sequence number (4 characters) and flight id (6 characters).
    pub msg_no: String,
    pub flight: String,
    pub text: String,
    /// Ended with ETB: more blocks of this message follow.
    pub more: bool,
}

impl Message {
    /// A downlink (aircraft → ground) block.
    pub fn downlink(reg: &str, flight: &str, label: &str, msg_no: &str, text: &str) -> Self {
        Self {
            mode: '2',
            reg: reg.into(),
            ack: NAK as char,
            label: label.into(),
            block: '1',
            msg_no: msg_no.into(),
            flight: flight.into(),
            text: text.into(),
            more: false,
        }
    }

    pub fn is_downlink(&self) -> bool {
        self.block.is_ascii_digit()
    }
}

/// `c` with its odd-parity bit (bit 8) set as needed.
pub fn with_parity(c: u8) -> u8 {
    let c = c & 0x7F;
    if c.count_ones().is_multiple_of(2) { c | 0x80 } else { c }
}

pub fn parity_ok(c: u8) -> bool {
    c.count_ones() % 2 == 1
}

/// BCS: CRC-16 with polynomial x^16 + x^12 + x^5 + 1, bits taken lsb first (the order they are sent), initial value 0.
// Checked on a real recording: all 8 ACARS blocks of JAERO's 600 bit/s aero sample match.
pub fn crc16(data: &[u8]) -> u16 {
    sdr_dsp::crc::crc16_lsb(data, 0x8408, 0)
}

/// The block from the mode character to ETX/ETB, with parity, followed by the two BCS octets.
pub fn encode(m: &Message) -> Vec<u8> {
    let mut s = Vec::new();
    s.push(m.mode as u8);
    s.extend(format!("{:.>7}", m.reg).bytes().take(7));
    s.push(m.ack as u8);
    s.extend(format!("{:<2}", m.label).bytes().take(2));
    s.push(m.block as u8);
    let body = if m.is_downlink() {
        format!("{:<4}{:<6}{}", m.msg_no, m.flight, m.text)
    } else {
        m.text.clone()
    };
    if !body.is_empty() {
        s.push(STX);
        s.extend(body.bytes());
    }
    s.push(if m.more { ETB } else { ETX });
    let mut out: Vec<u8> = s.into_iter().map(with_parity).collect();
    let crc = crc16(&out);
    out.extend(crc.to_le_bytes());
    out
}

/// Parses a block from the mode character through ETX/ETB and the two BCS octets. Returns the
/// message and whether the BCS matched; a single bit error in a character with bad parity is
/// repaired. `None` when the block is too short or not ACARS.
pub fn decode(block: &[u8]) -> Option<(Message, bool)> {
    let end = block.iter().position(|&c| matches!(c & 0x7F, ETX | ETB))?;
    if end < 12 || block.len() < end + 3 {
        return None;
    }
    let mut chars = block[..=end].to_vec();
    let bcs = u16::from_le_bytes([block[end + 1], block[end + 2]]);
    let mut ok = crc16(&chars) == bcs;
    if !ok {
        let bad: Vec<usize> = (0..end).filter(|&i| !parity_ok(chars[i])).collect();
        if let [i] = bad[..] {
            for bit in 0..8 {
                chars[i] ^= 1 << bit;
                if crc16(&chars) == bcs {
                    ok = true;
                    break;
                }
                chars[i] ^= 1 << bit;
            }
        }
    }
    let t: Vec<u8> = chars.iter().map(|c| c & 0x7F).collect();
    let printable = |b: &[u8]| -> String {
        b.iter().map(|&c| if (0x20..0x7F).contains(&c) || c == b'\r' || c == b'\n' { c as char } else { '.' }).collect()
    };
    let mut m = Message {
        mode: t[0] as char,
        reg: printable(&t[1..8]).trim_start_matches('.').trim().to_string(),
        ack: t[8] as char,
        // The label of a general response is "_" DEL, written "_d".
        label: t[9..11].iter().map(|&c| if c == DEL { 'd' } else { c as char }).collect(),
        block: t[11] as char,
        more: t[end] == ETB,
        ..Default::default()
    };
    if t[12] == STX {
        let body = &t[13..end];
        if m.is_downlink() && body.len() >= 10 {
            m.msg_no = printable(&body[..4]).trim().to_string();
            m.flight = printable(&body[4..10]).trim().to_string();
            m.text = printable(&body[10..]);
        } else {
            m.text = printable(body);
        }
    }
    Some((m, ok))
}

/// Latitude, longitude (degrees) and altitude (ft) of an ADS-C downlink whose first group is a
/// basic report (periodic, event or emergency), from text like `/AKLCDYA.ADS.N705DN07EEE1…19F4`:
/// after the ground address, "ADS", the 7-character registration, the report in hex and a CRC-16
/// over "ADS", the registration and the report octets. Layout and scales as JAERO
/// `JAERO/arincparse.cpp` (MIT, © Jonathan Olds) reads them.
pub fn adsc_position(text: &str) -> Option<(f64, f64, i32)> {
    let (_, rest) = text.split_once('/')?.1.split_once('.')?;
    let rest = rest.trim_end();
    if !rest.starts_with("ADS") || rest.len() < 3 + 7 + 22 + 4 || !rest.is_ascii() {
        return None;
    }
    let (head, crc) = rest.split_at(rest.len() - 4);
    let hex = &head[10..];
    let oct: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()).collect::<Option<_>>()?;
    let sum = [&head.as_bytes()[..10], &oct].concat();
    if !sdr_dsp::crc::crc16(&sum, 0x1021, 0xFFFF) != u16::from_str_radix(crc, 16).ok()? || !matches!(oct[0], 7 | 9 | 10 | 18 | 19 | 20) {
        return None;
    }
    let v = oct[1..11].iter().fold(0u128, |a, &b| (a << 8) | b as u128);
    let field = |at: u32, n: u32| {
        let x = ((v >> (80 - at - n)) & ((1 << n) - 1)) as i64;
        if x >> (n - 1) == 1 { x - (1 << n) } else { x }
    };
    let deg = 180.0 / (1 << 20) as f64;
    Some((field(0, 21) as f64 * deg, field(21, 21) as f64 * deg, field(42, 16) as i32 * 4))
}

/// Built-in alert keywords, matched as whole words by [`alert_keyword`]; the user's setting starts
/// with these.
pub const ALERT_KEYWORDS: &[&str] =
    &["emergency", "mayday", "pan-pan", "medical", "diversion", "divert", "fire", "smoke", "security", "severe weather"];

/// Link-level / acknowledgement labels (ARINC 618 housekeeping, not message content): the general
/// response `_d`, the link test `Q0` and the squitter `SQ`.
pub const LINK_LEVEL_LABELS: &[&str] = &["_d", "Q0", "SQ"];

/// The first of `keywords` that appears in `text` as a whole word (case-insensitive): bounded by a
/// non-alphanumeric character or an end of the text, so "fire" matches "ENGINE FIRE" and "fire."
/// but not "fired" or "acquired". A keyword may hold spaces or hyphens ("severe weather", "pan-pan")
/// and then matches that literal run. `None` for no match.
pub fn alert_keyword<'a>(text: &str, keywords: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let hay = text.to_ascii_lowercase();
    let bytes = hay.as_bytes();
    let boundary = |at: usize| bytes.get(at).is_none_or(|c| !c.is_ascii_alphanumeric());
    keywords.into_iter().find(|kw| {
        let needle = kw.trim().to_ascii_lowercase();
        !needle.is_empty() && hay.match_indices(&needle).any(|(i, _)| (i == 0 || boundary(i - 1)) && boundary(i + needle.len()))
    })
}

/// Whether `label` is a link-level/acknowledgement label (see [`LINK_LEVEL_LABELS`]), housekeeping
/// to hide from the message list unless asked for.
pub fn is_link_level(label: &str) -> bool {
    LINK_LEVEL_LABELS.contains(&label)
}

/// A second copy of one message within this long (s) is the same message: several receivers, or
/// ACARS and VDL2 carrying it, hear it within seconds.
pub const COPY_WINDOW_S: f64 = 60.0;
/// Messages remembered for merging copies and for their "heard by".
const MAX_COPIES: usize = 5_000;

/// The key that merges copies of a message event: who sent it (registration without its padding
/// dots, else flight, else ICAO address), its label and a hash of its text (whitespace folded).
/// `None` without a label or a sender.
pub fn copy_key(p: &serde_json::Value) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let s = |k: &str| p[k].as_str().map(|v| v.trim().trim_start_matches('.').to_ascii_uppercase()).filter(|v| !v.is_empty());
    let who = s("reg").or_else(|| s("flight")).or_else(|| s("icao"))?;
    let label = s("label")?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p["text"].as_str().unwrap_or("").split_whitespace().for_each(|w| w.hash(&mut h));
    Some(format!("{who}|{label}|{:016x}", h.finish()))
}

/// Copies of one message heard by several receivers (radio tabs, a Pi node, or ACARS and VDL2):
/// the first is kept and the later ones only add where they were heard.
#[derive(Default)]
pub struct Copies {
    /// Key → when first heard and where, first first.
    seen: std::collections::HashMap<String, (f64, Vec<String>)>,
}

impl Copies {
    /// Message `p` heard by `by` at `now` (seconds). Returns whether it is a copy of one heard within
    /// [`COPY_WINDOW_S`], to be merged into that one's row rather than listed again.
    pub fn heard(&mut self, p: &serde_json::Value, by: &str, now: f64) -> bool {
        let Some(key) = copy_key(p) else { return false };
        if let Some((t, by_list)) = self.seen.get_mut(&key)
            && now - *t <= COPY_WINDOW_S
        {
            if !by_list.iter().any(|b| b == by) {
                by_list.push(by.to_string());
            }
            return true;
        }
        if self.seen.len() >= MAX_COPIES {
            let mut times: Vec<f64> = self.seen.values().map(|v| v.0).collect();
            times.sort_by(f64::total_cmp);
            let cut = times[times.len() / 2];
            self.seen.retain(|_, v| v.0 > cut);
        }
        self.seen.insert(key, (now, vec![by.to_string()]));
        false
    }

    /// Where message `p` was heard, first first (empty if not remembered).
    pub fn heard_by(&self, p: &serde_json::Value) -> &[String] {
        copy_key(p).and_then(|k| self.seen.get(&k)).map_or(&[], |v| &v.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_from_several_receivers_are_one_message() {
        use serde_json::json;
        let mut c = Copies::default();
        let acars = json!({ "source": "acars", "reg": ".SE-ROA", "flight": "SK0123", "label": "H1", "text": "POS N55 E012\r\n" });
        let vdl2 = json!({ "source": "vdl2", "reg": "SE-ROA", "flight": "SK0123", "label": "H1", "text": "POS N55  E012" });
        assert!(!c.heard(&acars, "RTL-SDR ACARS", 100.0));
        // The same message over VDL2 and from a second tab: merged, each place listed once.
        assert!(c.heard(&vdl2, "Airspy VDL2", 102.0));
        assert!(c.heard(&acars, "Pi node ACARS", 103.0));
        assert!(c.heard(&acars, "Pi node ACARS", 104.0));
        assert_eq!(c.heard_by(&acars), ["RTL-SDR ACARS", "Airspy VDL2", "Pi node ACARS"]);
        // Another text, label or aircraft is its own message.
        assert!(!c.heard(&json!({ "reg": "SE-ROA", "label": "H1", "text": "POS N56 E012" }), "RTL-SDR ACARS", 105.0));
        assert!(!c.heard(&json!({ "reg": "SE-ROA", "label": "5Z", "text": "POS N55 E012" }), "RTL-SDR ACARS", 105.0));
        assert!(!c.heard(&json!({ "reg": "SE-ROB", "label": "H1", "text": "POS N55 E012" }), "RTL-SDR ACARS", 105.0));
        // The same text again after the window is a new message.
        assert!(!c.heard(&acars, "RTL-SDR ACARS", 100.0 + COPY_WINDOW_S + 1.0));
        assert_eq!(c.heard_by(&acars), ["RTL-SDR ACARS"]);
        // Without a label or a sender there is nothing to merge on.
        assert!(!c.heard(&json!({ "text": "squitter" }), "x", 200.0));
        assert!(!c.heard(&json!({ "text": "squitter" }), "y", 200.0));
    }

    #[test]
    fn parity_is_odd() {
        for c in 0..128u8 {
            assert!(parity_ok(with_parity(c)), "{c}");
            assert_eq!(with_parity(c) & 0x7F, c);
        }
        assert_eq!(with_parity(SYN), 0x16);
        assert_eq!(with_parity(b'+'), 0xAB);
        assert_eq!(with_parity(ETX), 0x83);
    }

    #[test]
    fn crc_detects_and_parity_repairs() {
        // CRC-16/KERMIT check value.
        assert_eq!(crc16(b"123456789"), 0x2189);
        let m = Message::downlink("OY-RSA", "SK1234", "H1", "M01A", "HELLO FROM THE DEMO");
        let b = encode(&m);
        assert_eq!(decode(&b), Some((m.clone(), true)));
        for (i, bit) in [(3, 0), (20, 6), (12, 7)] {
            let mut bad = b.clone();
            bad[i] ^= 1 << bit;
            assert_eq!(decode(&bad), Some((m.clone(), true)), "{i} {bit}");
        }
        // Two errors: reported, not hidden.
        let mut bad = b.clone();
        bad[20] ^= 1;
        bad[21] ^= 1;
        assert!(!decode(&bad).unwrap().1);
    }

    /// The basic report quoted in JAERO's ADS-C parser, its CRC intact; one wrong digit fails it.
    #[test]
    fn adsc_basic_report() {
        let t = "/AKLCDYA.ADS.N705DN07EEE19454DAC7D010D21D0DEEEC44556208024029F0588C71D7884D000E13B90F00000F12C1A280001029305F1019F4";
        let (lat, lon, alt) = adsc_position(t).unwrap();
        assert!((lat + 24.07345).abs() < 1e-4 && (lon + 165.08417).abs() < 1e-4 && alt == 32_000, "{lat} {lon} {alt}");
        assert_eq!(adsc_position(&t.replace("19F4", "19F5")), None);
        assert_eq!(adsc_position("/BNECAYA.ADS.HL82170801140A241FAA"), None);
    }

    #[test]
    fn alert_keywords_are_whole_words() {
        let k = || ALERT_KEYWORDS.iter().copied();
        assert_eq!(alert_keyword("ENGINE FIRE WARNING", k()), Some("fire"));
        assert_eq!(alert_keyword("REQUIRE MEDICAL", k()), Some("medical"));
        assert_eq!(alert_keyword("SMOKE IN CABIN", k()), Some("smoke"));
        assert_eq!(alert_keyword("END OF FIRE.", k()), Some("fire"));
        assert_eq!(alert_keyword("SEVERE WEATHER AHEAD", k()), Some("severe weather"));
        // No substring hits: "fire" is inside "acquired"/"fired", "quire" inside "acquired".
        assert_eq!(alert_keyword("ACQUIRED", k()), None);
        assert_eq!(alert_keyword("FIRED UP", k()), None);
        assert_eq!(alert_keyword("ACQUIRED", ["quire"]), None);
        assert_eq!(alert_keyword("", k()), None);
    }

    #[test]
    fn link_level_labels_are_classified() {
        for l in ["_d", "Q0", "SQ"] {
            assert!(is_link_level(l), "{l}");
        }
        for l in ["H1", "5Z", "B6", ""] {
            assert!(!is_link_level(l), "{l}");
        }
    }

    #[test]
    fn uplink_and_empty_blocks() {
        let up = Message { mode: '2', reg: "D-ARSD".into(), ack: NAK as char, label: "_d".into(), block: 'A', ..Default::default() };
        let mut b = encode(&up);
        b[10] = with_parity(DEL);
        let crc = crc16(&b[..b.len() - 2]);
        let n = b.len();
        b[n - 2..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(decode(&b), Some((up.clone(), true)));
        let up = Message { text: "CLEARED TO EKCH".into(), label: "C1".into(), more: true, ..up };
        assert_eq!(decode(&encode(&up)), Some((up, true)));
        assert!(decode(&[b'2', ETX, 0, 0]).is_none());
    }
}
