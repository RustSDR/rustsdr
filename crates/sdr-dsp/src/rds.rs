//! RDS (IEC 62106 / EN 50067): a 57 kHz BPSK subcarrier in the FM multiplex carrying
//! differentially encoded, biphase (Manchester) coded data at 1187.5 bit/s.
//!
//! Receive path: mix 57 kHz to 0 Hz → decimate to ~19 kHz → low-pass → Costas loop →
//! integrate-and-dump at the 2375/s chip rate with early-late timing → pair chips into bits →
//! differential decode → block sync on the 10-bit offset words → error correction → groups.
//! Decoded: PI, PTY (RDS or North American RBDS names), TP, TA, PS (0A/0B), alternative
//! frequencies (0A, methods A and B), extended country code and programme item number (1A/1B),
//! RadioText (2A/2B), RadioText+ and enhanced RadioText (via 3A), clock-time (4A), programme type
//! name (10A), other networks (EON, 14A/14B), long PS (15A), the North American call sign from the
//! PI, and TMC traffic messages (8A, see [`tmc`]). Text uses the full RDS character table, so
//! accented letters come out right. A 15B group whose block B is lost is read from its block D.
//!
//! Ported from redsea (github.com/windytan/redsea, `src/text/rdsstring.cc`, `src/tables.cc`,
//! `src/station.cc`, `src/group.cc`, `src/util/util.cc`; ISC/MIT, © Oona Räisänen): the G0
//! character table, the RBDS PTY names and call letters, the ECC country table, the RadioText+
//! content types, the AF list rules, the group 1A/3A/10A/14/15A and eRT layouts and the 15B
//! block D fallback. The tests use redsea's `test/components-hex.cc` groups.

pub mod tmc;

use crate::{Decimator, Fir};
use num_complex::Complex32;
use std::collections::BTreeMap;
use std::f64::consts::TAU;

const SUBCARRIER_HZ: f64 = 57_000.0;
const BIT_RATE: f64 = 1187.5;
const CHIP_RATE: f64 = 2.0 * BIT_RATE;
/// g(x) = x^10 + x^8 + x^7 + x^5 + x^4 + x^3 + 1.
const POLY: u32 = 0x5B9;
/// Offset words A, B, C, D and C'.
const OFFSETS: [u16; 5] = [0x0FC, 0x198, 0x168, 0x1B4, 0x350];

/// Remainder of a 26-bit block modulo g(x). For an error-free block it equals the offset word.
fn syndrome(mut r: u32) -> u16 {
    for i in (10..26).rev() {
        if r & (1 << i) != 0 {
            r ^= POLY << (i - 10);
        }
    }
    r as u16
}

/// Builds a 26-bit block: 16 data bits then the checkword (offset index 0..5 = A, B, C, D, C').
pub fn block(data: u16, offset: usize) -> u32 {
    let m = (data as u32) << 10;
    m | (syndrome(m) ^ OFFSETS[offset]) as u32
}

/// Programme type names (RDS, Europe).
pub const PTY_NAMES: [&str; 32] = [
    "None",
    "News",
    "Current Affairs",
    "Information",
    "Sport",
    "Education",
    "Drama",
    "Culture",
    "Science",
    "Varied",
    "Pop Music",
    "Rock Music",
    "Easy Listening",
    "Light Classical",
    "Serious Classical",
    "Other Music",
    "Weather",
    "Finance",
    "Children's Programmes",
    "Social Affairs",
    "Religion",
    "Phone-In",
    "Travel",
    "Leisure",
    "Jazz Music",
    "Country Music",
    "National Music",
    "Oldies Music",
    "Folk Music",
    "Documentary",
    "Alarm Test",
    "Alarm",
];

/// Programme type names (RBDS, North America); 27 and 28 are unassigned.
#[rustfmt::skip]
pub const RBDS_PTY_NAMES: [&str; 32] = [
    "None", "News", "Information", "Sports", "Talk", "Rock", "Classic Rock", "Adult Hits",
    "Soft Rock", "Top 40", "Country", "Oldies", "Soft", "Nostalgia", "Jazz", "Classical",
    "Rhythm and Blues", "Soft Rhythm and Blues", "Language", "Religious Music", "Religious Talk",
    "Personality", "Public", "College", "Spanish Talk", "Spanish Music", "Hip Hop", "", "",
    "Weather", "Emergency Test", "Emergency",
];

/// RDS G0 character table (EN 50067 Annex E): byte → character.
#[rustfmt::skip]
const G0: [char; 256] = [
    ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', '\n', ' ', ' ', '\r', ' ', ' ',
    ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', '\u{00AD}',
    ' ', '!', '"', '#', '¤', '%', '&', '\'', '(', ')', '*', '+', ',', '-', '.', '/',
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ':', ';', '<', '=', '>', '?',
    '@', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O',
    'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '[', '\\', ']', '―', '_',
    '‖', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o',
    'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', '{', '|', '}', '¯', ' ',
    'á', 'à', 'é', 'è', 'í', 'ì', 'ó', 'ò', 'ú', 'ù', 'Ñ', 'Ç', 'Ş', 'β', '¡', 'Ĳ',
    'â', 'ä', 'ê', 'ë', 'î', 'ï', 'ô', 'ö', 'û', 'ü', 'ñ', 'ç', 'ş', 'ǧ', 'ı', 'ĳ',
    'ª', 'α', '©', '‰', 'Ǧ', 'ě', 'ň', 'ő', 'π', '€', '£', '$', '←', '↑', '→', '↓',
    'º', '¹', '²', '³', '±', 'İ', 'ń', 'ű', 'µ', '¿', '÷', '°', '¼', '½', '¾', '§',
    'Á', 'À', 'É', 'È', 'Í', 'Ì', 'Ó', 'Ò', 'Ú', 'Ù', 'Ř', 'Č', 'Š', 'Ž', 'Ð', 'Ŀ',
    'Â', 'Ä', 'Ê', 'Ë', 'Î', 'Ï', 'Ô', 'Ö', 'Û', 'Ü', 'ř', 'č', 'š', 'ž', 'đ', 'ŀ',
    'Ã', 'Å', 'Æ', 'Œ', 'ŷ', 'Ý', 'Õ', 'Ø', 'Þ', 'Ŋ', 'Ŕ', 'Ć', 'Ś', 'Ź', 'Ŧ', 'ð',
    'ã', 'å', 'æ', 'œ', 'ŵ', 'ý', 'õ', 'ø', 'þ', 'ŋ', 'ŕ', 'ć', 'ś', 'ź', 'ŧ', ' ',
];

/// Countries by extended country code (group 1A), then the PI's first digit 1–F; checked against
/// IEC 62106-4:2018 tables 1–3 (Nigeria is D1 F there).
#[rustfmt::skip]
const ECC_COUNTRIES: [(u8, &str); 23] = [
    (0xA0, "United States|United States|United States|United States|United States|United States|United States|United States|United States|United States|United States||United States|United States|"),
    (0xA1, "||||||||||Canada|Canada|Canada|Canada|Greenland"),
    (0xA2, "Anguilla|Antigua and Barbuda|Ecuador|Falkland Islands|Barbados|Belize|Cayman Islands|Costa Rica|Cuba|Argentina|Brazil|Bermuda|Netherlands Antilles|Guadeloupe|Bahamas"),
    (0xA3, "Bolivia|Colombia|Jamaica|Martinique|French Guiana|Paraguay|Nicaragua||Panama|Dominica|Dominican Republic|Chile|Grenada|Turks and Caicos Islands|Guyana"),
    (0xA4, "Guatemala|Honduras|Aruba||Montserrat|Trinidad and Tobago|Peru|Suriname|Uruguay|Saint Kitts and Nevis|Saint Lucia|El Salvador|Haiti|Venezuela|British Virgin Islands"),
    (0xA5, "||||||||||Mexico|Saint Vincent and the Grenadines|Mexico|Mexico|Mexico"),
    (0xA6, "||||||||||||||Saint Pierre and Miquelon"),
    (0xD0, "Cameroon|Central African Republic|Djibouti|Madagascar|Mali|Angola|Equatorial Guinea|Gabon|Guinea|South Africa|Burkina Faso|Congo|Togo|Benin|Malawi"),
    (0xD1, "Namibia|Liberia|Ghana|Mauritania|São Tomé and Príncipe|Cape Verde|Senegal|Gambia|Burundi|Ascension Island|Botswana|Comoros|Tanzania|Ethiopia|Nigeria"),
    (0xD2, "Sierra Leone|Zimbabwe|Mozambique|Uganda|Eswatini|Kenya|Somalia|Niger|Chad|Guinea-Bissau|DR Congo|Côte d'Ivoire|Tanzania|Zambia|Eritrea"),
    (0xD3, "||Western Sahara|Cabinda|Rwanda|Lesotho||Seychelles||Mauritius||Sudan|||"),
    (0xD4, "||||||||||South Sudan||||"),
    (0xE0, "Germany|Algeria|Andorra|Israel|Italy|Belgium|Russia|Palestine|Albania|Austria|Hungary|Malta|Germany||Egypt"),
    (0xE1, "Greece|Cyprus|San Marino|Switzerland|Jordan|Finland|Luxembourg|Bulgaria|Denmark|Gibraltar|Iraq|United Kingdom|Libya|Romania|France"),
    (0xE2, "Morocco|Czechia|Poland|Vatican|Slovakia|Syria|Tunisia||Liechtenstein|Iceland|Monaco|Lithuania|Serbia|Spain|Norway"),
    (0xE3, "Montenegro|Ireland|Turkey||Tajikistan|||Netherlands|Latvia|Lebanon|Azerbaijan|Croatia|Kazakhstan|Sweden|Belarus"),
    (0xE4, "Moldova|Estonia|North Macedonia|||Ukraine|Kosovo|Portugal|Slovenia|Armenia|Uzbekistan|Georgia||Turkmenistan|Bosnia and Herzegovina"),
    (0xE5, "||Kyrgyzstan||||||||||||"),
    (0xF0, "Australia|Australia|Australia|Australia|Australia|Australia|Australia|Australia|Saudi Arabia|Afghanistan|Myanmar|China|North Korea|Bahrain|Malaysia"),
    (0xF1, "Kiribati|Bhutan|Bangladesh|Pakistan|Fiji|Oman|Nauru|Iran|New Zealand|Solomon Islands|Brunei|Sri Lanka|Taiwan|South Korea|Hong Kong"),
    (0xF2, "Kuwait|Qatar|Cambodia|Samoa|India|Macao|Vietnam|Philippines|Japan|Singapore|Maldives|Indonesia|United Arab Emirates|Nepal|Vanuatu"),
    (0xF3, "Laos|Thailand|Tonga||||||Papua New Guinea||Yemen|||Micronesia|Mongolia"),
    (0xF4, "||||||||||Marshall Islands||||"),
];

/// RadioText+ content types (RDS Forum R06/040_1).
#[rustfmt::skip]
const RT_PLUS_TYPES: [&str; 64] = [
    "dummy_class", "item.title", "item.album", "item.tracknumber", "item.artist", "item.composition",
    "item.movement", "item.conductor", "item.composer", "item.band", "item.comment", "item.genre",
    "info.news", "info.news.local", "info.stockmarket", "info.sport", "info.lottery", "info.horoscope",
    "info.daily_diversion", "info.health", "info.event", "info.scene", "info.cinema", "info.tv",
    "info.date_time", "info.weather", "info.traffic", "info.alarm", "info.advertisement", "info.url",
    "info.other", "stationname.short", "stationname.long", "programme.now", "programme.next",
    "programme.part", "programme.host", "programme.editorial_staff", "programme.frequency",
    "programme.homepage", "programme.subchannel", "phone.hotline", "phone.studio", "phone.other",
    "sms.studio", "sms.other", "email.hotline", "email.studio", "email.other", "mms.other", "chat",
    "chat.centre", "vote.question", "vote.centre", "unknown", "unknown", "unknown", "unknown",
    "unknown", "place", "appointment", "identifier", "purchase", "get_data",
];

/// North American three-letter call signs, by PI (NRSC-4-B D.7).
#[rustfmt::skip]
const RBDS_THREE_LETTER: [(u16, &str); 72] = [
    (0x9950, "KEX"), (0x9951, "KFH"), (0x9952, "KFI"), (0x9953, "KGA"), (0x9954, "KGO"), (0x9955, "KGU"),
    (0x9956, "KGW"), (0x9957, "KGY"), (0x9958, "KID"), (0x9959, "KIT"), (0x995A, "KJR"), (0x995B, "KLO"),
    (0x995C, "KLZ"), (0x995D, "KMA"), (0x995E, "KMJ"), (0x995F, "KNX"), (0x9960, "KOA"), (0x9964, "KQV"),
    (0x9965, "KSL"), (0x9966, "KUJ"), (0x9967, "KVI"), (0x9968, "KWG"), (0x996B, "KYW"), (0x996D, "WBZ"),
    (0x996E, "WDZ"), (0x996F, "WEW"), (0x9971, "WGL"), (0x9972, "WGN"), (0x9973, "WGR"), (0x9975, "WHA"),
    (0x9976, "WHB"), (0x9977, "WHK"), (0x9978, "WHO"), (0x997A, "WIP"), (0x997B, "WJR"), (0x997C, "WKY"),
    (0x997D, "WLS"), (0x997E, "WLW"), (0x9981, "WOC"), (0x9983, "WOL"), (0x9984, "WOR"), (0x9988, "WWJ"),
    (0x9989, "WWL"), (0x9990, "KDB"), (0x9991, "KGB"), (0x9992, "KOY"), (0x9993, "KPQ"), (0x9994, "KSD"),
    (0x9995, "KUT"), (0x9996, "KXL"), (0x9997, "KXO"), (0x9999, "WBT"), (0x999A, "WGH"), (0x999B, "WGY"),
    (0x999C, "WHP"), (0x999D, "WIL"), (0x999E, "WMC"), (0x999F, "WMT"), (0x99A0, "WOI"), (0x99A1, "WOW"),
    (0x99A2, "WRR"), (0x99A3, "WSB"), (0x99A4, "WSM"), (0x99A5, "KBW"), (0x99A6, "KCY"), (0x99A7, "KDF"),
    (0x99AA, "KHQ"), (0x99AB, "KOB"), (0x99B3, "WIS"), (0x99B4, "WJW"), (0x99B5, "WJZ"), (0x99B9, "WRC"),
];

/// The call sign a North American (RBDS) PI code stands for (NRSC-4-B D.7), or the network of a
/// nationally linked code (B, area digit, network number).
pub fn rbds_call_sign(pi: u16) -> Option<String> {
    // A zero digit is sent moved behind an A or AF prefix.
    let pi = if pi & 0xFFF0 == 0xAFA0 && pi & 15 < 10 {
        pi << 12
    } else if pi & 0xFF00 == 0xAF00 {
        pi << 8
    } else if pi & 0xF000 == 0xA000 {
        (pi & 0x0F00) << 4 | pi & 0xFF
    } else {
        pi
    };
    let letters = |n: u16| (b'A' + (n % 26) as u8) as char;
    match pi {
        0x1000..=0x994F => {
            let (first, n) = if pi <= 0x54A7 { ('K', pi - 0x1000) } else { ('W', pi - 0x54A8) };
            Some([first, letters(n / 676), letters(n / 26), letters(n)].iter().collect())
        }
        0x9950..=0x9EFF => RBDS_THREE_LETTER.iter().find(|r| r.0 == pi).map(|r| r.1.to_string()),
        _ if pi >> 12 == 0xB => match pi & 0xFF {
            0x001 => Some("NPR-1".into()),
            0x002 => Some("CBC Radio One".into()),
            0x003 => Some("CBC Radio Two".into()),
            0x004 => Some("Radio-Canada Première".into()),
            0x005 => Some("Radio-Canada Espace musique".into()),
            0x006..=0x009 => Some("CBC".into()),
            n @ 0x00A..=0x00E => Some(format!("NPR-{}", n - 8)),
            _ => None,
        },
        _ => None,
    }
}

/// Another station of the same broadcaster (EON, group 14).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OtherNetwork {
    ps: [u8; 8],
    /// Its frequencies in kHz, sorted.
    pub af: Vec<u32>,
    pub pty: Option<u8>,
    pub tp: bool,
    pub ta: bool,
}

impl OtherNetwork {
    pub fn ps(&self) -> String {
        text(&self.ps).trim().to_string()
    }
}

/// What has been decoded so far.
#[derive(Debug, Clone, PartialEq)]
pub struct RdsState {
    pub pi: Option<u16>,
    pub pty: u8,
    pub tp: bool,
    pub ta: bool,
    ps: [u8; 8],
    rt: [u8; 64],
    rt_ab: Option<bool>,
    /// Local time as ISO 8601, e.g. "2026-12-12T11:30+01:00".
    pub ct: Option<String>,
    /// Alternative frequencies of this programme in kHz (AF methods A and B), sorted.
    pub af: Vec<u32>,
    /// Regional variants in kHz (AF method B), sorted.
    pub af_regional: Vec<u32>,
    /// Extended country code (group 1A).
    pub ecc: Option<u8>,
    ptyn: [u8; 8],
    ptyn_ab: Option<bool>,
    long_ps: [u8; 32],
    /// Other stations of the same broadcaster (EON), by PI.
    pub eon: BTreeMap<u16, OtherNetwork>,
    /// RadioText+ tags: (content type, text), e.g. ("item.title", "…").
    pub rt_plus: Vec<(&'static str, String)>,
    /// North American PTY names (RBDS). Set by the receiver (75 µs de-emphasis); a North
    /// American extended country code also selects them.
    pub rbds: bool,
    /// TMC location table number, once the station announces TMC (0: locations encrypted).
    pub tmc_ltn: Option<u8>,
    /// TMC traffic messages, oldest first; an update of an event at a location replaces it.
    pub tmc: Vec<tmc::TmcMessage>,
    /// When the current programme item started (group 1, block D): (day of month, hour, minute).
    pub pin: Option<(u8, u8, u8)>,
    ert: [u8; 128],
}

/// One RDS byte through the G0 table.
pub fn g0(b: u8) -> char {
    G0[b as usize]
}

/// RDS bytes to text through the G0 table.
fn text(b: &[u8]) -> String {
    b.iter().map(|&c| G0[c as usize]).collect()
}

/// Kilohertz for an AF code (EN 50067 3.2.1.6): FM 87.6–107.9 MHz, or LF/MF after code 250.
fn af_khz(code: u8, lf_mf: bool) -> Option<u32> {
    let c = code as u32;
    match (lf_mf, code) {
        (false, 1..=204) => Some(87_500 + 100 * c),
        (true, 1..=15) => Some(144 + 9 * c),
        (true, 16..=135) => Some(522 + 9 * (c - 15)),
        _ => None,
    }
}

/// An AF list being received two codes at a time (redsea `AltFreqList`).
#[derive(Debug, Clone, Default, PartialEq)]
struct AfList {
    expected: usize,
    got: Vec<u32>,
    lf_mf: bool,
}

impl AfList {
    fn push(&mut self, code: u8) {
        let khz = af_khz(code, std::mem::take(&mut self.lf_mf));
        match (khz, code) {
            (Some(k), _) if self.expected > 0 => {
                if self.got.len() < self.expected {
                    self.got.push(k);
                } else {
                    *self = Self::default();
                }
            }
            // Filler, or "no AF exists".
            (_, 205 | 224) => {}
            (_, 225..=249) => {
                self.expected = code as usize - 224;
                self.got.clear();
            }
            (_, 250) => self.lf_mf = true,
            _ => *self = Self::default(),
        }
    }

    /// The whole list once all its frequencies are in; then it starts over.
    fn take(&mut self) -> Option<Vec<u32>> {
        (self.expected > 0 && self.got.len() == self.expected).then(|| std::mem::take(self).got)
    }
}

/// Splits a complete AF list into (same programme, regional variants). Method A is one plain
/// list. Method B starts with the tuned frequency and pairs every other one with it; a pair in
/// descending order marks a regional variant. A method B list with repeats is dropped (noise).
fn split_af(list: &[u32]) -> Option<(Vec<u32>, Vec<u32>)> {
    let tuned = list[0];
    let (pairs, _) = list[1..].as_chunks::<2>();
    let method_b = list.len() >= 3
        && list.len() % 2 == 1
        && pairs.iter().all(|&[a, b]| a == tuned || b == tuned);
    if !method_b {
        return Some((list.to_vec(), Vec::new()));
    }
    let (mut same, mut regional) = (vec![tuned], Vec::new());
    for &[a, b] in pairs {
        let other = if a == tuned { b } else { a };
        if a < b { &mut same } else { &mut regional }.push(other);
    }
    let mut unique: Vec<u32> = same[1..].iter().chain(&regional).copied().collect();
    unique.sort_unstable();
    unique.dedup();
    (unique.len() == list.len() / 2).then_some((same, regional))
}

/// Adds `new` to a sorted list; true when anything was added.
fn merge(list: &mut Vec<u32>, new: &[u32]) -> bool {
    let n = list.len();
    for &f in new {
        if let Err(i) = list.binary_search(&f) {
            list.insert(i, f);
        }
    }
    list.len() != n
}

impl Default for RdsState {
    fn default() -> Self {
        Self {
            pi: None,
            pty: 0,
            tp: false,
            ta: false,
            ps: [b' '; 8],
            rt: [b' '; 64],
            rt_ab: None,
            ct: None,
            af: Vec::new(),
            af_regional: Vec::new(),
            ecc: None,
            ptyn: [b' '; 8],
            ptyn_ab: None,
            long_ps: [0; 32],
            eon: BTreeMap::new(),
            rt_plus: Vec::new(),
            rbds: false,
            tmc_ltn: None,
            tmc: Vec::new(),
            pin: None,
            ert: [0; 128],
        }
    }
}

impl RdsState {
    pub fn ps(&self) -> String {
        text(&self.ps)
    }

    /// RadioText up to the 0x0D end marker, trailing spaces trimmed.
    pub fn rt(&self) -> String {
        let end = self.rt.iter().position(|&c| c == 0x0D).unwrap_or(64);
        text(&self.rt[..end]).trim_end().to_string()
    }

    /// Programme type name (group 10A), e.g. a music style more precise than the PTY.
    pub fn ptyn(&self) -> String {
        let end = self.ptyn.iter().position(|&c| c == 0x0D).unwrap_or(8);
        text(&self.ptyn[..end]).trim().to_string()
    }

    /// Long PS (group 15A): up to 32 bytes of UTF-8, ended by 0x0D or zero padding.
    pub fn long_ps(&self) -> String {
        let end = self
            .long_ps
            .iter()
            .position(|&c| c == 0x0D || c == 0)
            .unwrap_or(32);
        String::from_utf8_lossy(&self.long_ps[..end])
            .trim()
            .to_string()
    }

    /// Enhanced RadioText (eRT): up to 128 bytes of UTF-8, ended by 0x0D or zero padding.
    // shortcut: an eRT service flagged UCS-2 in its 3A group is read as UTF-8; decode UCS-2 if a station sends it.
    pub fn ert(&self) -> String {
        let end = self.ert.iter().position(|&c| c == 0x0D || c == 0).unwrap_or(128);
        String::from_utf8_lossy(&self.ert[..end]).trim().to_string()
    }

    /// The station's call sign, worked out from its PI code; only for North American (RBDS) stations.
    pub fn callsign(&self) -> Option<String> {
        self.pi.filter(|_| self.is_rbds()).and_then(rbds_call_sign)
    }

    /// Country from the extended country code and the PI's first digit.
    pub fn country(&self) -> Option<&'static str> {
        let (ecc, cc) = (self.ecc?, (self.pi? >> 12) as usize);
        let row = ECC_COUNTRIES.iter().find(|r| r.0 == ecc)?.1;
        row.split('|')
            .nth(cc.checked_sub(1)?)
            .filter(|s| !s.is_empty())
    }

    /// True when PTY codes use the North American (RBDS) names.
    pub fn is_rbds(&self) -> bool {
        self.rbds || matches!(self.ecc, Some(0xA0..=0xA6))
    }

    /// Name of a PTY code in this station's table (RDS or RBDS).
    pub fn pty_label(&self, pty: u8) -> &'static str {
        let table = if self.is_rbds() {
            &RBDS_PTY_NAMES
        } else {
            &PTY_NAMES
        };
        table[pty as usize & 31]
    }

    pub fn pty_name(&self) -> &'static str {
        self.pty_label(self.pty)
    }
}

/// Converts a Modified Julian Date to (year, month, day) (IEC 62106 Annex G formula).
fn mjd_to_date(mjd: u32) -> (i32, u32, u32) {
    let mjd = mjd as f64;
    let y1 = ((mjd - 15078.2) / 365.25) as i32;
    let m1 = ((mjd - 14956.1 - (y1 as f64 * 365.25).floor()) / 30.6001) as i32;
    let d = mjd as i32 - 14956 - (y1 as f64 * 365.25) as i32 - (m1 as f64 * 30.6001) as i32;
    let k = (m1 == 14 || m1 == 15) as i32;
    (y1 + k + 1900, (m1 - 1 - k * 12) as u32, d as u32)
}

/// Block sync and group decoding from a stream of (differentially decoded) bits.
#[derive(Default)]
pub struct RdsDecoder {
    reg: u32,
    bits: u64,
    synced: bool,
    /// Bits until the next block boundary, and which block (0..4 = A, B, C, D) it is.
    left: u32,
    next: usize,
    /// Last offset seen while hunting: (block index, bit count).
    hunt: Option<(usize, u64)>,
    bad: u32,
    group: [Option<u16>; 4],
    c_prime: bool,
    /// Syndrome → error pattern for bursts of up to 2 bits.
    fixes: Vec<u32>,
    pub state: RdsState,
    changed: bool,
    af_list: AfList,
    eon_af: BTreeMap<u16, AfList>,
    /// Group type code (type << 1 | version B) that carries RadioText+, from group 3A.
    rt_plus_group: Option<u16>,
    /// RadioText+ item toggle and item-running bits.
    rt_plus_item: Option<(bool, bool)>,
    /// Group type code that carries TMC, from group 3A, and the message being assembled.
    tmc_group: Option<u16>,
    tmc: tmc::Assembler,
    /// Group type code that carries enhanced RadioText, from group 3A.
    ert_group: Option<u16>,
    /// The PI of the last group, so a station is only taken once two groups in a row agree.
    last_pi: Option<u16>,
    /// Which blocks of the current group needed error correction.
    fixed: [bool; 4],
    /// The C and D blocks last seen after each B block: a corrected block counts once it repeats.
    seen: BTreeMap<u16, [Option<u16>; 2]>,
}

impl RdsDecoder {
    pub fn new() -> Self {
        let mut fixes = vec![0u32; 1024];
        for burst in [1u32, 3] {
            for shift in 0..26 {
                let e = (burst << shift) & 0x3FF_FFFF;
                let s = syndrome(e) as usize;
                if fixes[s] == 0 {
                    fixes[s] = e;
                }
            }
        }
        Self {
            fixes,
            ..Default::default()
        }
    }

    pub fn synced(&self) -> bool {
        self.synced
    }

    /// True once after anything in `state` changed.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn push_bit(&mut self, bit: bool) {
        self.reg = ((self.reg << 1) | bit as u32) & 0x3FF_FFFF;
        self.bits += 1;
        if !self.synced {
            let s = syndrome(self.reg);
            let Some(kind) = OFFSETS.iter().position(|&o| o == s) else {
                return;
            };
            let kind = if kind == 4 { 2 } else { kind };
            if let Some((k0, b0)) = self.hunt {
                let gap = self.bits - b0;
                if gap.is_multiple_of(26)
                    && gap <= 26 * 8
                    && (gap / 26) as usize % 4 == (kind + 4 - k0) % 4
                {
                    self.synced = true;
                    self.bad = 0;
                    self.left = 26;
                    self.next = (kind + 1) % 4;
                    self.group = [None; 4];
                    self.fixed = [false; 4];
                    self.store(kind, (self.reg >> 10) as u16, s == OFFSETS[4]);
                }
            }
            self.hunt = Some((kind, self.bits));
            return;
        }
        self.left -= 1;
        if self.left > 0 {
            return;
        }
        self.left = 26;
        let kind = self.next;
        self.next = (kind + 1) % 4;
        let s = syndrome(self.reg);
        let candidates: &[usize] = if kind == 2 { &[2, 4] } else { &[kind] };
        // Exact matches first, so a C' block is never "corrected" into a C block.
        let found = candidates
            .iter()
            .find(|&&o| s == OFFSETS[o])
            .map(|&o| (self.reg >> 10, o == 4, false))
            .or_else(|| {
                candidates.iter().find_map(|&o| {
                    let e = self.fixes[(s ^ OFFSETS[o]) as usize];
                    (e != 0).then_some(((self.reg ^ e) >> 10, o == 4, true))
                })
            });
        match found {
            Some((data, cp, fixed)) => {
                self.bad = self.bad.saturating_sub(1);
                self.store(kind, data as u16, cp);
                self.fixed[kind] = fixed;
            }
            None => {
                self.bad += 2;
                self.group[kind] = None;
                if self.bad > 20 {
                    self.synced = false;
                    self.hunt = None;
                }
            }
        }
        if kind == 3 {
            self.decode_group();
            self.group = [None; 4];
        }
    }

    fn store(&mut self, kind: usize, data: u16, c_prime: bool) {
        self.group[kind] = Some(data);
        if kind == 2 {
            self.c_prime = c_prime;
        }
    }

    fn set<T: PartialEq>(field: &mut T, v: T, changed: &mut bool) {
        if *field != v {
            *field = v;
            *changed = true;
        }
    }

    fn decode_group(&mut self) {
        let [a, b, mut c, mut d] = self.group;
        let fixed = std::mem::take(&mut self.fixed);
        let ch = &mut self.changed;
        let st = &mut self.state;
        // Noise passes the block check now and then: a group counts only when its PI is the one the
        // group before it carried (or, without a PI block, once a station is known).
        let pi = a.or(c.filter(|_| self.c_prime));
        let confirmed = match pi {
            Some(pi) => self.last_pi.replace(pi) == Some(pi),
            None => st.pi.is_some(),
        };
        if !confirmed {
            return;
        }
        if let Some(pi) = pi {
            Self::set(&mut st.pi, Some(pi), ch);
        }
        // A 15B group repeats block B in block D, so a lost B comes back from D when C' says version B.
        let (b, b_fixed) = match b {
            Some(b) => (b, fixed[1]),
            None => match d.filter(|d| self.c_prime && c.is_some() && d >> 11 == 0x1F) {
                Some(d) => (d, fixed[3]),
                None => return,
            },
        };
        // A correction of a noisy block is wrong now and then: a corrected B block may name the
        // wrong group or segment, and a corrected C or D block is only taken when it repeats.
        if b_fixed {
            return;
        }
        let before = self.seen.insert(b, [c, d]).unwrap_or_default();
        if fixed[2] && before[0] != c {
            c = None;
        }
        if fixed[3] && before[1] != d {
            d = None;
        }
        let (gtype, version_b) = (b >> 12, b >> 11 & 1 == 1);
        Self::set(&mut st.tp, b >> 10 & 1 == 1, ch);
        Self::set(&mut st.pty, (b >> 5 & 31) as u8, ch);
        match gtype {
            0 => {
                Self::set(&mut st.ta, b >> 4 & 1 == 1, ch);
                if !version_b {
                    match c {
                        Some(c) => {
                            self.af_list.push((c >> 8) as u8);
                            self.af_list.push(c as u8);
                        }
                        // A lost block would mix two lists.
                        None => self.af_list = AfList::default(),
                    }
                    if let Some((same, regional)) =
                        self.af_list.take().as_deref().and_then(split_af)
                    {
                        *ch |= merge(&mut st.af, &same) | merge(&mut st.af_regional, &regional);
                    }
                }
                if let Some(d) = d {
                    let i = (b & 3) as usize * 2;
                    Self::set(&mut st.ps[i], (d >> 8) as u8, ch);
                    Self::set(&mut st.ps[i + 1], d as u8, ch);
                }
            }
            1 => {
                // Programme item number: day 5 bits, hour 5, minute 6; 0 means none.
                if let Some(d) = d {
                    let (day, hour, minute) = ((d >> 11) as u8, (d >> 6 & 31) as u8, (d & 63) as u8);
                    if d == 0 {
                        Self::set(&mut st.pin, None, ch);
                    } else if day >= 1 && hour <= 23 && minute <= 59 {
                        Self::set(&mut st.pin, Some((day, hour, minute)), ch);
                    }
                }
                // Slow labelling code variant 0: the extended country code.
                if let Some(c) = c.filter(|c| !version_b && c >> 12 & 7 == 0 && c & 0xFF != 0) {
                    Self::set(&mut st.ecc, Some(c as u8), ch);
                }
            }
            2 => {
                let ab = b >> 4 & 1 == 1;
                if st.rt_ab != Some(ab) {
                    st.rt_ab = Some(ab);
                    st.rt = [b' '; 64];
                    *ch = true;
                }
                let seg = (b & 15) as usize;
                let words: [(usize, Option<u16>); 2] = if version_b {
                    [(seg * 2, d), (64, None)]
                } else {
                    [(seg * 4, c), (seg * 4 + 2, d)]
                };
                for (i, w) in words {
                    if let (Some(w), true) = (w, i < 64) {
                        Self::set(&mut st.rt[i], (w >> 8) as u8, ch);
                        Self::set(&mut st.rt[i + 1], w as u8, ch);
                    }
                }
            }
            3 if !version_b => {
                // Open data application announcement: RadioText+ (AID 0x4BD7), enhanced RadioText
                // (0x6552) and TMC (0xCD46/0xCD47, whose system message variant 0 carries the
                // location table).
                match d {
                    Some(0x4BD7) => self.rt_plus_group = Some(b & 31),
                    Some(0x6552) => self.ert_group = Some(b & 31),
                    Some(0xCD46 | 0xCD47) => {
                        self.tmc_group = Some(b & 31);
                        if let Some(c) = c.filter(|c| c >> 14 == 0) {
                            Self::set(&mut st.tmc_ltn, Some((c >> 6 & 63) as u8), ch);
                        }
                    }
                    _ => {}
                }
            }
            4 if !version_b => {
                if let (Some(c), Some(d)) = (c, d) {
                    let mjd = ((b as u32 & 3) << 15) | (c as u32 >> 1);
                    let (hour, minute) =
                        ((((c & 1) << 4) | (d >> 12)) as i32, (d >> 6 & 63) as i32);
                    let offset = (d & 31) as i32 * 30 * if d >> 5 & 1 == 1 { -1 } else { 1 };
                    // Earlier MJDs give negative dates.
                    if mjd >= 15079 && hour <= 23 && minute <= 59 && offset.abs() <= 14 * 60 {
                        let local = hour * 60 + minute + offset;
                        let day = mjd as i32 + local.div_euclid(1440);
                        let (y, m, dd) = mjd_to_date(day as u32);
                        let local = local.rem_euclid(1440);
                        let ct = format!(
                            "{y:04}-{m:02}-{dd:02}T{:02}:{:02}{}{:02}:{:02}",
                            local / 60,
                            local % 60,
                            if offset < 0 { '-' } else { '+' },
                            offset.abs() / 60,
                            offset.abs() % 60
                        );
                        Self::set(&mut st.ct, Some(ct), ch);
                    }
                }
            }
            10 if !version_b => {
                let ab = b >> 4 & 1 == 1;
                if st.ptyn_ab != Some(ab) {
                    st.ptyn_ab = Some(ab);
                    st.ptyn = [b' '; 8];
                    *ch = true;
                }
                if let (Some(c), Some(d)) = (c, d) {
                    let i = (b & 1) as usize * 4;
                    for (k, byte) in c
                        .to_be_bytes()
                        .into_iter()
                        .chain(d.to_be_bytes())
                        .enumerate()
                    {
                        Self::set(&mut st.ptyn[i + k], byte, ch);
                    }
                }
            }
            14 => {
                let Some(on_pi) = d else { return };
                // Bounds the map if corrupted PIs slip through.
                if st.eon.len() >= 32 && !st.eon.contains_key(&on_pi) {
                    return;
                }
                let mut on = st.eon.get(&on_pi).cloned().unwrap_or_default();
                on.tp = b >> 4 & 1 == 1;
                if version_b {
                    on.ta = b >> 3 & 1 == 1;
                } else if let Some(c) = c {
                    match b & 15 {
                        v @ 0..=3 => on.ps[v as usize * 2..v as usize * 2 + 2]
                            .copy_from_slice(&c.to_be_bytes()),
                        4 => {
                            let list = self.eon_af.entry(on_pi).or_default();
                            list.push((c >> 8) as u8);
                            list.push(c as u8);
                            if let Some(af) = list.take() {
                                merge(&mut on.af, &af);
                            }
                        }
                        // Mapped frequencies: tuned (high byte) → the other network's (low byte).
                        5..=9 => {
                            merge(&mut on.af, af_khz(c as u8, false).as_slice());
                        }
                        13 => {
                            on.pty = Some((c >> 11 & 31) as u8);
                            on.ta = c & 1 == 1;
                        }
                        _ => {}
                    }
                }
                if st.eon.get(&on_pi) != Some(&on) {
                    st.eon.insert(on_pi, on);
                    *ch = true;
                }
            }
            _ if self.tmc_group == Some(b >> 11) && st.tmc_ltn.is_some() => {
                let (Some(c), Some(d)) = (c, d) else { return };
                let Some(m) = self.tmc.push(b & 31, c, d, st.tmc_ltn == Some(0)) else { return };
                let same = |o: &tmc::TmcMessage| o.location == m.location && o.events[0] == m.events[0];
                if st.tmc.contains(&m) {
                    return;
                }
                st.tmc.retain(|o| !same(o));
                if st.tmc.len() >= 32 {
                    st.tmc.remove(0);
                }
                st.tmc.push(m);
                *ch = true;
            }
            // Enhanced RadioText: 32 segments of 4 bytes.
            _ if self.ert_group == Some(b >> 11) => {
                let i = (b & 31) as usize * 4;
                for (k, w) in [(0, c), (2, d)] {
                    if let Some(w) = w {
                        Self::set(&mut st.ert[i + k], (w >> 8) as u8, ch);
                        Self::set(&mut st.ert[i + k + 1], w as u8, ch);
                    }
                }
            }
            _ if self.rt_plus_group == Some(b >> 11) => {
                let item = (b >> 4 & 1 == 1, b >> 3 & 1 == 1);
                if self.rt_plus_item != Some(item) {
                    self.rt_plus_item = Some(item);
                    Self::set(&mut st.rt_plus, Vec::new(), ch);
                }
                let Some(c) = c else { return };
                // (content type, start, length); the length field counts additional characters.
                let mut tags = vec![(
                    ((b & 7) << 3 | c >> 13) as usize,
                    (c >> 7 & 63) as usize,
                    (c >> 1 & 63) as usize + 1,
                )];
                if let Some(d) = d {
                    tags.push((
                        ((c & 1) << 5 | d >> 11) as usize,
                        (d >> 5 & 63) as usize,
                        (d & 31) as usize + 1,
                    ));
                }
                // Some encoders count the length one too long, so trailing spaces are trimmed.
                let tags: Vec<(&'static str, String)> = tags
                    .into_iter()
                    .filter(|&(kind, start, _)| kind != 0 && start < 64)
                    .map(|(kind, start, len)| {
                        (
                            RT_PLUS_TYPES[kind],
                            text(&st.rt[start..(start + len).min(64)])
                                .trim_end()
                                .to_string(),
                        )
                    })
                    .filter(|t| !t.1.is_empty())
                    .collect();
                if !tags.is_empty() {
                    Self::set(&mut st.rt_plus, tags, ch);
                }
            }
            15 if version_b => Self::set(&mut st.ta, b >> 4 & 1 == 1, ch),
            15 => {
                let i = (b & 7) as usize * 4;
                for (k, w) in [(0, c), (2, d)] {
                    if let Some(w) = w {
                        Self::set(&mut st.long_ps[i + k], (w >> 8) as u8, ch);
                        Self::set(&mut st.long_ps[i + k + 1], w as u8, ch);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Recovers RDS bits from the FM multiplex and feeds them to an `RdsDecoder`.
pub struct Rds {
    /// Down from the 57 kHz subcarrier: a rotating phasor, not a sine per sample.
    nco: crate::Nco,
    mixed: Vec<Complex32>,
    decim: Decimator,
    lpf: Fir,
    base: Vec<Complex32>,
    // Costas loop.
    phase: f32,
    freq: f32,
    alpha: f32,
    beta: f32,
    power: f32,
    power_k: f32,
    // Chip timing: real baseband history, end of the next chip window, chip length.
    hist: Vec<f32>,
    t_next: f64,
    sps: f64,
    // Chip pairing and differential decoding.
    prev_chip: f32,
    chip_index: u64,
    pair_score: [f32; 2],
    prev_bit: bool,
    pub decoder: RdsDecoder,
}

impl Rds {
    pub fn new(mpx_rate: f64) -> Self {
        let factor = ((mpx_rate / 19_000.0).round() as usize).max(1);
        let rate = mpx_rate / factor as f64;
        let wn = TAU * 15.0 / rate;
        let sps = rate / CHIP_RATE;
        Self {
            nco: crate::Nco::new(SUBCARRIER_HZ, mpx_rate),
            mixed: Vec::new(),
            decim: Decimator::new(factor),
            lpf: Fir::lowpass(((8.0 * rate / 2_400.0) as usize) | 1, 2_400.0 / rate),
            base: Vec::new(),
            phase: 0.0,
            freq: 0.0,
            alpha: (2.0 * 0.707 * wn) as f32,
            beta: (wn * wn) as f32,
            power: 0.0,
            power_k: (1.0 / (rate * 0.05)) as f32,
            hist: Vec::new(),
            t_next: sps + 4.0,
            sps,
            prev_chip: 0.0,
            chip_index: 0,
            pair_score: [0.0; 2],
            prev_bit: false,
            decoder: RdsDecoder::new(),
        }
    }

    pub fn process(&mut self, mpx: &[f32]) {
        self.mixed.clear();
        self.mixed
            .extend(mpx.iter().map(|&x| Complex32::new(x, 0.0)));
        self.nco.mix(&mut self.mixed);
        self.base.clear();
        self.decim.process(&self.mixed, &mut self.base);
        self.lpf.process(&mut self.base);
        for i in 0..self.base.len() {
            let (s, c) = self.phase.sin_cos();
            let z = self.base[i] * Complex32::new(c, -s);
            let p = z.norm_sqr();
            self.power = if self.power == 0.0 {
                p
            } else {
                self.power + (p - self.power) * self.power_k
            };
            // BPSK Costas detector, normalised by the average power.
            let err = (z.re * z.im / self.power.max(1e-20)).clamp(-1.0, 1.0);
            self.freq = (self.freq + self.beta * err).clamp(-0.05, 0.05);
            self.phase = (self.phase + self.freq + self.alpha * err) % std::f32::consts::TAU;
            self.hist.push(z.re);
        }
        self.chips();
    }

    /// Sum of the `len` samples ending just before position `end` (rounded).
    fn window(&self, end: f64) -> f32 {
        let e = end.round() as usize;
        let len = self.sps.round() as usize;
        self.hist[e - len..e].iter().sum()
    }

    fn chips(&mut self) {
        let d = self.sps / 4.0;
        while self.t_next + d + 1.0 < self.hist.len() as f64 {
            let (early, chip, late) = (
                self.window(self.t_next - d).abs(),
                self.window(self.t_next),
                self.window(self.t_next + d).abs(),
            );
            // Move the window towards where the chip integral is largest.
            let e = (late - early) / (late + early + 1e-20);
            self.t_next += self.sps + 0.5 * e as f64;
            self.on_chip(chip);
            if self.t_next > 4096.0 {
                self.hist.drain(..2048);
                self.t_next -= 2048.0;
            }
        }
    }

    fn on_chip(&mut self, chip: f32) {
        // The two chips of a bit always have opposite signs; across a bit boundary only half the
        // time. The pairing phase with the larger average difference is the bit phase.
        let parity = (self.chip_index & 1) as usize;
        let diff = (chip - self.prev_chip).abs() / (chip.abs() + self.prev_chip.abs() + 1e-20);
        self.pair_score[parity] += (diff - self.pair_score[parity]) * 0.02;
        let bit_phase = (self.pair_score[1] > self.pair_score[0]) as usize;
        if parity == bit_phase {
            let raw = self.prev_chip > chip;
            self.decoder.push_bit(raw != self.prev_bit);
            self.prev_bit = raw;
        }
        self.prev_chip = chip;
        self.chip_index += 1;
    }
}

/// RDS subcarrier for test signals and the FM transmitter: `groups` (blocks A, B, C/C', D;
/// C' is used when the B-block says version B) differentially and biphase coded on 57 kHz.
// Rectangular chips, no IEC 62106 shaping: the transmitter (`modulate::Baseband::wfm`) band-limits them.
pub fn modulate(groups: &[[u16; 4]], rate: f64, amplitude: f32) -> Vec<f32> {
    let mut bits = Vec::new();
    for g in groups {
        let version_b = g[1] >> 11 & 1 == 1;
        for (i, &data) in g.iter().enumerate() {
            let b = block(data, if i == 2 && version_b { 4 } else { i });
            bits.extend((0..26).rev().map(|k| b >> k & 1 == 1));
        }
    }
    let mut e = false;
    let chips: Vec<f32> = bits
        .iter()
        .flat_map(|&d| {
            e ^= d;
            let v = if e { 1.0 } else { -1.0 };
            [v, -v]
        })
        .collect();
    let n = (chips.len() as f64 * rate / CHIP_RATE) as usize;
    (0..n)
        .map(|i| {
            amplitude
                * chips[(i as f64 * CHIP_RATE / rate) as usize]
                * (TAU * SUBCARRIER_HZ * i as f64 / rate).cos() as f32
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// PI 0x9201, PTY 10, TP, PS "RUSTSDR!", RT "HELLO WORLD", CT 2023-02-25 10:30 UTC +01:00.
    pub fn sample_groups() -> Vec<[u16; 4]> {
        let pi = 0x9201;
        let b0 = (10 << 5) | (1 << 10);
        let ps = b"RUSTSDR!";
        let mut g: Vec<[u16; 4]> = (0..4)
            .map(|s| {
                [
                    pi,
                    b0 | s,
                    0xE0CD,
                    u16::from_be_bytes([ps[s as usize * 2], ps[s as usize * 2 + 1]]),
                ]
            })
            .collect();
        let rt = b"HELLO WORLD\r    ";
        g.extend((0..4).map(|s: usize| {
            let w = |o: usize| u16::from_be_bytes([rt[s * 4 + o], rt[s * 4 + o + 1]]);
            [pi, (2 << 12) | b0 | s as u16, w(0), w(2)]
        }));
        let mjd: u32 = 60000;
        let (h, m, off) = (10u16, 30u16, 2u16);
        g.push([
            pi,
            (4 << 12) | b0 | (mjd >> 15) as u16,
            ((mjd & 0x7FFF) << 1) as u16 | (h >> 4),
            ((h & 15) << 12) | (m << 6) | off,
        ]);
        g
    }

    fn check(st: &RdsState) {
        assert_eq!(st.pi, Some(0x9201));
        assert_eq!(st.ps(), "RUSTSDR!");
        assert_eq!(st.rt(), "HELLO WORLD");
        assert_eq!((st.pty, st.pty_name(), st.tp), (10, "Pop Music", true));
        assert_eq!(st.ct.as_deref(), Some("2023-02-25T11:30+01:00"));
    }

    #[test]
    fn mjd_matches_the_standard_example() {
        assert_eq!(mjd_to_date(60000), (2023, 2, 25));
        assert_eq!(mjd_to_date(45218), (1982, 9, 6));
    }

    #[test]
    fn decoder_syncs_and_corrects_bit_errors() {
        let mut dec = RdsDecoder::new();
        let mut n = 0;
        for _ in 0..3 {
            for g in sample_groups() {
                let version_b = g[1] >> 11 & 1 == 1;
                for (i, &data) in g.iter().enumerate() {
                    // Flip one bit in every 7th block once in sync, and two adjacent bits in another.
                    let mut b = block(data, if i == 2 && version_b { 4 } else { i });
                    n += 1;
                    if n > 12 && n % 7 == 0 {
                        b ^= 1 << (n % 26);
                    } else if n > 12 && n % 11 == 0 {
                        b ^= 3 << (n % 25);
                    }
                    (0..26).rev().for_each(|k| dec.push_bit(b >> k & 1 == 1));
                }
            }
        }
        assert!(dec.synced());
        check(&dec.state);
    }

    #[test]
    fn demodulates_the_subcarrier() {
        let rate = 250_000.0;
        let groups: Vec<[u16; 4]> = sample_groups().into_iter().cycle().take(36).collect();
        // Add a mono programme and pilot so the demodulator has to reject them.
        let mut x = 0x2468_ace1u32;
        let mpx: Vec<f32> = modulate(&groups, rate, 0.04)
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let t = i as f64 / rate;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                s + 0.4 * (TAU * 1000.0 * t).sin() as f32
                    + 0.09 * (TAU * 19_000.0 * t).sin() as f32
                    + 0.02 * (x as f32 / u32::MAX as f32 - 0.5)
            })
            .collect();
        let mut rds = Rds::new(rate);
        for c in mpx.chunks(5000) {
            rds.process(c);
        }
        assert!(rds.decoder.synced());
        check(&rds.decoder.state);
    }

    /// Groups from redsea's `test/components-hex.cc` (real stations), checked against the values
    /// redsea's JSON gives for them.
    #[rustfmt::skip]
    #[test]
    fn a_corrected_block_counts_once_it_repeats() {
        let mut dec = RdsDecoder::new();
        dec.last_pi = Some(0x9201);
        let mut group = |d: u16, fixed: [bool; 4]| {
            dec.group = [Some(0x9201), Some(0x0548), Some(0), Some(d)];
            dec.fixed = fixed;
            dec.decode_group();
            dec.state.ps()[..2].to_string()
        };
        assert_eq!(group(u16::from_be_bytes(*b"DR"), [false; 4]), "DR");
        // A wrong correction of the D block, then of the B block: neither changes the name.
        assert_eq!(group(u16::from_be_bytes(*b"-Y"), [false, false, false, true]), "DR");
        assert_eq!(group(u16::from_be_bytes(*b"XX"), [false, true, false, false]), "DR");
        // The same corrected D block twice in a row is taken.
        assert_eq!(group(u16::from_be_bytes(*b"P2"), [false, false, false, true]), "DR");
        assert_eq!(group(u16::from_be_bytes(*b"P2"), [false, false, false, true]), "P2");
    }

    #[test]
    fn noise_names_no_station() {
        // Minutes of random bits: blocks pass the check by chance, but no two groups agree on a PI.
        let mut dec = RdsDecoder::new();
        let mut x = 0x1234_5678u32;
        for _ in 0..1187 * 600 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            dec.push_bit(x & 1 == 1);
        }
        assert_eq!(dec.state.pi, None);
        assert!(!dec.take_changed());
    }

    mod redsea {
        use super::super::*;

        /// The vectors are slices of a running station: the group before the first carried its PI.
        fn feed(dec: &mut RdsDecoder, groups: &[u64]) {
            if let Some(&g) = groups.first() {
                dec.last_pi.get_or_insert((g >> 48) as u16);
            }
            for &g in groups {
                dec.group = [3, 2, 1, 0].map(|k| Some((g >> (16 * k)) as u16));
                dec.c_prime = false;
                dec.decode_group();
            }
        }

        fn hex(groups: &[u64]) -> RdsState {
            let mut dec = RdsDecoder::new();
            feed(&mut dec, groups);
            dec.state
        }

        #[test]
        fn ps_and_pty() {
            let st = hex(&[0x6204_0130_966B_594C, 0x6204_0131_93CD_4520, 0x6204_0132_E472_5833, 0x6204_0137_966B_4D20]);
            assert_eq!((st.ps().as_str(), st.pty_name(), st.tp, st.ta), ("YLE X3M ", "Varied", false, true));
            let st = hex(&[0x9423_0800_0000_2020, 0x9423_0801_0000_4B52, 0x9423_0802_0000_4B41, 0x9423_0807_0000_2020]);
            assert_eq!(st.ps(), "  KRKA  ");
        }

        #[test]
        fn radiotext_with_accents() {
            let mut g = vec![0x6205_2440_5665_6761, 0x6205_2441_204B_7691, 0x6205_2442_6C6C_2020];
            g.extend((3..16).map(|s| 0x6205_2440_2020_2020 | (s << 32)));
            assert_eq!(hex(&g).rt(), "Vega Kväll");
        }

        #[test]
        fn g0_table_has_nordic_letters() {
            assert_eq!(text(&[0xF1, 0xF7, 0xE1, 0xE7, 0xE2, 0xF2]), "åøÅØÆæ");
            assert_eq!(text(&[0x91, 0x97, 0x99, 0x8D]), "äöüβ");
        }

        #[test]
        fn ptyn() {
            assert_eq!(hex(&[0x3ABC_A750_4352_492E, 0x3ABC_A751_434E_0D0D]).ptyn(), "CRI.CN");
        }

        #[test]
        fn ecc_country() {
            let st = hex(&[0x6201_10E0_00E1_7C54, 0x6201_10E0_3027_7C54]);
            assert_eq!((st.ecc, st.country()), (Some(0xE1), Some("Finland")));
            for (_, row) in ECC_COUNTRIES {
                assert_eq!(row.split('|').count(), 15, "{row}");
            }
            // Denmark: PI 9xxx, ECC E1.
            let st = RdsState { pi: Some(0x9201), ecc: Some(0xE1), ..Default::default() };
            assert_eq!(st.country(), Some("Denmark"));
            // IEC 62106-4:2018 table 1.
            for (pi, ecc, name) in [(0xF201, 0xD1, "Nigeria"), (0x3201, 0xE4, "North Macedonia"), (0x3201, 0xE5, "Kyrgyzstan")] {
                let st = RdsState { pi: Some(pi), ecc: Some(ecc), ..Default::default() };
                assert_eq!(st.country(), Some(name));
            }
            let st = RdsState { pi: Some(0x4201), ecc: Some(0xE3), ..Default::default() };
            assert_eq!(st.country(), None);
        }

        #[test]
        fn rbds_pty_names() {
            // PTY 6: Drama in Europe, Classic Rock in North America.
            let mut st = hex(&[0x4569_40DD_CD92_3BAE]);
            assert_eq!(st.pty_name(), "Drama");
            st.rbds = true;
            assert_eq!(st.pty_name(), "Classic Rock");
            let st = RdsState { pty: 9, ecc: Some(0xA0), ..Default::default() };
            assert_eq!(st.pty_name(), "Top 40");
        }

        #[test]
        fn radiotext_plus() {
            let mut g = vec![0x53C5_3558_0000_4BD7, 0x53C5_C548_8020_0A6A];
            g.extend([
                0x53C5_2550_4649_4F52, 0x53C5_2551_454C_4C41, 0x53C5_2552_204D_414E, 0x53C5_2553_4E4F_4941,
                0x53C5_2554_202D_2047, 0x53C5_2555_4C49_2041, 0x53C5_2556_4D41_4E54, 0x53C5_2557_4920_2020,
            ]);
            g.extend((8..16).map(|s| 0x53C5_2550_2020_2020 | (s << 32)));
            g.push(0x53C5_C548_8020_0A6A);
            let tags = hex(&g).rt_plus;
            assert_eq!(tags, [("item.artist", "FIORELLA MANNOIA".into()), ("item.title", "GLI AMANTI".into())]);

            // Characters, not UTF-8 bytes, count: "Stürmer".
            let g = [
                0xD318_3558_0000_4BD7, 0xD318_C558_8D20_0DCF, 0xD318_2540_6A65_747A, 0xD318_2541_7420_6175,
                0xD318_2542_6620_414E, 0xD318_2543_5445_4E4E, 0xD318_2544_4520_4241, 0xD318_2545_5945_524E,
                0xD318_2546_3A20_4368, 0xD318_2547_7269_7374, 0xD318_2548_696E_6120, 0xD318_2549_5374_9972,
                0xD318_254A_6D65_7220, 0xD318_254B_2D20_4569, 0xD318_254C_6E20_5465, 0xD318_254D_696C_2076,
                0xD318_254E_6F6E_206D, 0xD318_254F_6972_2020, 0xD318_C558_8D20_0DCF,
            ];
            let tags = hex(&g).rt_plus;
            assert_eq!(tags, [("item.artist", "Christina Stürmer".into()), ("item.title", "Ein Teil von mir".into())]);
        }

        #[test]
        fn long_ps() {
            let st = hex(&[
                0x49B1_F180_4272_6565, 0x49B1_F181_7A65_2031, 0x49B1_F182_3030_2E36, 0x49B1_F183_2047_6F6C,
                0x49B1_F184_6420_436F, 0x49B1_F185_6173_7400, 0x49B1_F186_0000_0000, 0x49B1_F187_0000_0000,
            ]);
            assert_eq!(st.long_ps(), "Breeze 100.6 Gold Coast");
            let st = hex(&[0x6255_F520_4AC3_A452, 0x6255_F521_5649_5241, 0x6255_F522_4449_4F0D]);
            assert_eq!(st.long_ps(), "JäRVIRADIO");
        }

        #[test]
        fn alternative_frequencies() {
            // Method A.
            let st = hex(&[0x6201_00F7_E704_5349, 0x6201_00F0_2217_594C, 0x6201_00F1_1139_4520, 0x6201_00F2_0A14_594B]);
            assert_eq!(st.af, [87_900, 88_500, 89_200, 89_500, 89_800, 90_900, 93_200]);
            assert!(st.af_regional.is_empty());
            let a = [87_900, 90_900, 89_800, 89_200, 93_200, 88_500, 89_500];
            assert_eq!(split_af(&a), Some((a.to_vec(), vec![])));

            // Method B: 94.0 MHz's list.
            let st = hex(&[
                0x6403_0447_F741_4920, 0x6403_0440_415F_594C, 0x6403_0441_4441_4520, 0x6403_0442_5541_484B,
                0x6403_0447_1C41_4920, 0x6403_0440_6841_594C, 0x6403_0441_5E41_4520, 0x6403_0442_414B_484B,
                0x6403_0447_4156_4920, 0x6403_0440_CB41_594C, 0x6403_0441_B741_4520, 0x6403_0442_4174_484B,
            ]);
            let codes = [0x41, 0x41, 0x5F, 0x44, 0x41, 0x55, 0x41, 0x1C, 0x41, 0x68, 0x41, 0x5E, 0x41, 0x41, 0x4B, 0x41, 0x56, 0xCB, 0x41, 0xB7, 0x41, 0x41, 0x74];
            let list: Vec<u32> = codes.iter().map(|&c| af_khz(c, false).unwrap()).collect();
            let (same, regional) = split_af(&list).unwrap();
            assert_eq!(same, [94_000, 97_000, 90_300, 95_000, 96_100, 99_100]);
            assert_eq!(regional, [94_300, 96_000, 97_900, 96_900, 107_800, 105_800]);
            assert_eq!(st.af, [90_300, 94_000, 95_000, 96_100, 97_000, 99_100]);
            assert_eq!(st.af_regional, [94_300, 96_000, 96_900, 97_900, 105_800, 107_800]);
        }

        #[test]
        fn clock_time() {
            let ct = |g: u64| hex(&[g]).ct;
            assert_eq!(ct(0xD314_41C1_C3EF_5AC4).as_deref(), Some("2017-04-04T23:43+02:00"));
            assert_eq!(ct(0xD42A_4541_C86E_D482).as_deref(), Some("2018-11-01T14:18+01:00"));
            assert_eq!(ct(0x4569_40DD_CD92_3BAE).as_deref(), Some("2020-08-19T20:46-07:00"));
            assert_eq!(ct(0x22E1_4581_C1E7_4280).as_deref(), Some("2016-07-18T20:10+00:00"));
            assert_eq!(ct(0xF201_441D_D299_5EC4).as_deref(), Some("2022-05-25T23:59+02:00"));
            assert_eq!(ct(0xF201_441D_D299_6004).as_deref(), Some("2022-05-26T00:00+02:00"));
            assert_eq!(ct(0xF201_441D_D299_7EC4).as_deref(), Some("2022-05-26T01:59+02:00"));
            assert_eq!(ct(0xF201_441D_D29A_0004).as_deref(), Some("2022-05-26T02:00+02:00"));
            assert_eq!(ct(0xD314_41C0_7530_5AC4), None, "MJD 15000 is invalid");
        }

        /// redsea's `test/components-tmc.cc` groups (Danish and Austrian stations).
        #[test]
        fn tmc() {
            let st = hex(&[0x9602_3410_0267_CD46, 0x9602_8405_C852_2550, 0x9602_8405_48F4_0000]);
            assert_eq!(st.tmc_ltn, Some(9));
            let m = &st.tmc[0];
            assert_eq!((m.events.as_slice(), m.location, m.extent, m.negative), (&[82][..], Some(9552), 1, true));
            assert_eq!(m.describe(), "Roadworks, heavy traffic expected.");
            assert_eq!(m.stop.map(tmc::time_text).as_deref(), Some("mid-July"));

            let st = hex(&[0x9602_3410_0267_CD46, 0x9602_8406_D2BD_06DB, 0x9602_8406_4384_7E00]);
            let m = &st.tmc[0];
            assert_eq!((m.events.as_slice(), m.location, m.extent, m.speed_limit_kmh), (&[701][..], Some(1755), 2, Some(80)));
            assert_eq!(m.stop.map(tmc::time_text).as_deref(), Some("mid-November"));

            let st = hex(&[0xA502_3410_0064_CD46, 0xA502_8405_C201_7BEB, 0xA502_8405_415D_2C8C]);
            let m = &st.tmc[0];
            assert_eq!((m.events.as_slice(), m.location, m.extent), (&[513, 803][..], Some(31723), 0));
            assert_eq!(m.describe(), "One lane, traffic in turns. Construction work.");

            // Ö1 (Austria): a quantified delay, then stationary traffic.
            let st = hex(&[0xA201_3010_0064_CD46, 0xA201_8003_C641_8097, 0xA201_8003_441F_4865]);
            assert_eq!(st.tmc[0].describe(), "Delays (up to 15 minutes). Stationary traffic.");

            let st = hex(&[0xA201_3010_0064_CD46, 0xA201_8003_C641_8097, 0xA201_8003_441F_4865]);
            assert_eq!(st.tmc[0].events, [1601, 101]);

            // No TMC announcement (3A): 8A groups are not read.
            assert!(hex(&[0x9602_8405_C852_2550, 0x9602_8405_48F4_0000]).tmc.is_empty());
            // Location table 0: the service encrypts its locations, which stay hidden.
            let st = hex(&[0x9602_3410_0007_CD46, 0x9602_840D_0065_2550]);
            assert_eq!((st.tmc_ltn, st.tmc[0].location, st.tmc[0].events[0]), (Some(0), None, 101));
        }

        #[test]
        fn eon() {
            let st = hex(&[
                0x6202_E150_594C_6203, 0x6202_E151_4553_6203, 0x6202_E152_554F_6203, 0x6202_E153_4D49_6203,
                0x6202_E155_2C41_6203, 0x6202_E15C_0000_6203, 0x6202_E15D_4800_6203, 0x6202_E15E_7C83_6203,
            ]);
            let on = &st.eon[&0x6203];
            assert_eq!((on.ps().as_str(), on.af.as_slice(), on.tp, on.ta), ("YLESUOMI", &[94_000][..], true, false));
            assert_eq!(on.pty.map(|p| st.pty_label(p)), Some("Varied"));

            let st = hex(&[0xD220_EA90_D220_D313]);
            let on = &st.eon[&0xD313];
            assert_eq!((on.tp, on.ta), (true, false));

            let st = hex(&[0x53C5_E554_E2AD_53C6, 0x53C5_E554_C2CD_53C6]);
            assert_eq!(st.eon[&0x53C6].af, [104_800, 106_900]);
        }

        #[test]
        fn enhanced_radiotext() {
            // 3A announces eRT (AID 0x6552, UTF-8) on group 12A; then six 12A segments.
            let st = hex(&[
                0x6255_3538_0001_6552, 0x6255_C520_4AC3_A472, 0x6255_C521_7669_7261, 0x6255_C522_6469_6F20,
                0x6255_C523_5244_5332, 0x6255_C524_2045_5254, 0x6255_C525_0D0D_0D0D,
            ]);
            assert_eq!(st.ert(), "Järviradio RDS2 ERT");
            // Without the announcement the 12A groups mean nothing.
            assert_eq!(hex(&[0x6255_C520_4AC3_A472]).ert(), "");
        }

        #[test]
        fn programme_item_number() {
            // PIN 0x7C54: day 15, 17:20.
            assert_eq!(hex(&[0x6201_10E0_00E1_7C54]).pin, Some((15, 17, 20)));
            // 0 means no programme item; day 0 is not valid and is ignored.
            assert_eq!(hex(&[0x6201_10E0_00E1_7C54, 0x6201_10E0_00E1_0000]).pin, None);
            assert_eq!(hex(&[0x6201_10E0_00E1_7C54, 0x6201_10E0_00E1_0454]).pin, Some((15, 17, 20)));
        }

        #[test]
        fn call_signs() {
            let mut st = hex(&[0x4569_00C8_CDCD_416E]);
            assert_eq!(st.callsign(), None, "only for RBDS stations");
            st.rbds = true;
            assert_eq!(st.callsign().as_deref(), Some("KUFX"));
            assert_eq!(rbds_call_sign(0x16C6).as_deref(), Some("KCOS"));
            assert_eq!(rbds_call_sign(0xB203).as_deref(), Some("CBC Radio Two"));
        }

        #[test]
        fn type_b_group_with_block_b_lost() {
            // A 15B group, block B not received: C' carries the PI and D repeats B (PTY 9, no TP).
            let mut dec = RdsDecoder::new();
            for _ in 0..3 {
                for b in [block(0x7827, 0), 0, block(0x7827, 4), block(0xF928, 3)] {
                    (0..26).rev().for_each(|k| dec.push_bit(b >> k & 1 == 1));
                }
            }
            assert_eq!((dec.state.pi, dec.state.pty, dec.state.tp), (Some(0x7827), 9, false));
            // Blocks A and B both lost: the station stays and TA comes from D.
            dec.group = [None, None, Some(0x7827), Some(0xF938)];
            dec.c_prime = true;
            dec.decode_group();
            assert_eq!((dec.state.pi, dec.state.ta), (Some(0x7827), true));
        }
    }

    /// Expectations from the NRSC-4-B D.7 rules: K stations are 0x1000 + 676·L2 + 26·L3 + L4 and W
    /// stations 0x54A8 + the same (A = 0 … Z = 25); a zero digit is sent behind an A or AF prefix;
    /// three-letter calls come from their table.
    #[test]
    fn rbds_call_signs_follow_the_rules() {
        for (pi, call) in [
            (0x1000, "KAAA"), (0x54A7, "KZZZ"), (0x54A8, "WAAA"), (0x994F, "WZZZ"),
            // 0x1000 + 676·6 + 26·19 + 21 = 0x21DB; 0x54A6 is one below KZZZ.
            (0x21DB, "KGTV"), (0x54A6, "KZZY"), (0x54C4, "WABC"),
            // AFA1 → 1000, A1B2 → 10B2 (0xB2 = 26·6 + 22), AF12 → 1200 (0x200 = 26·19 + 18).
            (0xAFA1, "KAAA"), (0xA1B2, "KAGW"), (0xAF12, "KATS"),
            (0x9978, "WHO"), (0x99B9, "WRC"), (0xB10A, "NPR-2"),
        ] {
            assert_eq!(rbds_call_sign(pi).as_deref(), Some(call), "{pi:04X}");
        }
        for pi in [0x0FFF, 0x9961, 0x9EFF, 0xC201, 0xB0FF] {
            assert_eq!(rbds_call_sign(pi), None, "{pi:04X}");
        }
    }
}
