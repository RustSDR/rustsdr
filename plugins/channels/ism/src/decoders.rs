//! Protocol decoders, the router and the identify engine.
//!
//! A pulse train is `[mark, gap, mark, gap, …, closing gap]` in µs, so its length (the pulse count)
//! is twice the number of marks. The router gates on the pulse count, then on the first mark (sync
//! hint), then tries the decoders in table order; a decoder only accepts after its own timing and
//! checksum tests, so the first accepted decode wins.
//!
//! shortcut: families whose encoding, field layout or check is not stated in the protocol facts
//! are listed for identification only, not decoded: HomeEasy EU, Eurodomest, Blyss, Conrad RSL,
//! TRC02, Home Confort, FA500, Powerfix, Koppla, Maclean, Aster, Europe, Unitec, Halemeier,
//! R546, EMW100, Velleman, Novatys, Steffen, Livolo,
//! Brel, HRC, Koch, Kingpin, Forest, DIYA, Gaposa, Warema, Oregon v1/OWL, Alecto
//! V1/V2/V4/V5/1300, LaCrosse V2/V3/V4b, UPM, Mebus, the older Auriol models, Eurochron, the TFA
//! models not in [`weather`], FineOffset WH3/WH5029, Acurite, InoValley, Marimex, Krippl, Tunex,
//! Biowin, Biltema, RFTech, BL999, SL109, FT004, F007, Beurer,
//! X2D, and smoke/doorbell/PIR models with no stated frame. Add
//! each when its frame is known (ideally from a capture). Weather sensors are in [`weather`].

use crate::{tpms, weather};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub protocol: &'static str,
    pub id: String,
    pub channel: Option<String>,
    pub cmd: Option<String>,
    pub values: Map<String, Value>,
    /// One packet's fixed part of a code sent over two bursts (Security+): (packet 0 or 1, value).
    /// Only the receiver joins the two ([`crate::gates::join`]); never shown on its own.
    pub(crate) half: Option<(u8, u64)>,
}

impl Decoded {
    pub(crate) fn new(protocol: &'static str, id: String) -> Self {
        Self {
            protocol,
            id,
            channel: None,
            cmd: None,
            values: Map::new(),
            half: None,
        }
    }
    pub(crate) fn channel(mut self, c: impl ToString) -> Self {
        self.channel = Some(c.to_string());
        self
    }
    pub(crate) fn cmd(mut self, c: impl ToString) -> Self {
        self.cmd = Some(c.to_string());
        self
    }
    pub(crate) fn value(mut self, k: &str, v: Value) -> Self {
        self.values.insert(k.into(), v);
        self
    }
}

/// Nominal bit timing, for the identify engine: PWM = bit in the mark width, PPM = in the gap width.
#[derive(Debug, Clone, Copy)]
pub enum Timing {
    Pwm(u32, u32),
    Ppm(u32, u32),
    Any,
}

pub type DecodeFn = fn(&[u32]) -> Option<Decoded>;

pub struct Proto {
    pub name: &'static str,
    /// Accepted pulse counts (inclusive ranges).
    pub counts: &'static [(usize, usize)],
    /// Accepted first-mark width (µs), if the frame starts with a sync mark.
    pub sync: Option<(u32, u32)>,
    pub timing: Timing,
    pub decode: Option<DecodeFn>,
}

pub(crate) const fn p(
    name: &'static str,
    counts: &'static [(usize, usize)],
    sync: Option<(u32, u32)>,
    timing: Timing,
    decode: Option<DecodeFn>,
) -> Proto {
    Proto {
        name,
        counts,
        sync,
        timing,
        decode,
    }
}

use Timing::*;

/// Decoders in priority order (specific before generic), then identify-only entries.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "newkaku",
        &[(130, 132), (146, 148)],
        None,
        Ppm(275, 1375),
        Some(newkaku),
    ),
    p(
        "dooya_v4",
        &[(130, 132)],
        Some((3900, 5700)),
        Pwm(300, 600),
        Some(dooya_v4),
    ),
    p("kambrook", &[(96, 96)], None, Pwm(300, 600), Some(kambrook)),
    p(
        "conrad_pool",
        &[(80, 82)],
        None,
        Pwm(1800, 5500),
        Some(conrad_pool),
    ),
    p(
        "alecto_v3",
        &[(92, 98), (126, 126)],
        None,
        Any,
        Some(alecto_v3),
    ),
    p(
        "keeloq",
        &[(140, 200)],
        None,
        Pwm(400, 800),
        Some(keeloq),
    ),
    p("wavin_ahc8000", &[(180, 640)], None, Any, Some(wavin_ahc8000)),
    p("tr009", &[(32, 32)], None, Pwm(300, 870), Some(tr009)),
    p("arc", &[(50, 50)], None, Pwm(350, 1050), Some(arc)),
    p("pt2262", &[(50, 50)], None, Pwm(350, 1050), Some(pt2262)),
    p("ev1527", &[(50, 50)], None, Pwm(350, 1050), Some(ev1527)),
    p("ht6p20", &[(58, 58)], None, Any, Some(ht6p20)),
    p("novy_hood", &[(26, 26), (38, 38)], None, Any, Some(crate::gates::novy)),
    p("bosch", &[(38, 38)], None, Any, Some(bosch)),
    // Identify only (see the shortcut note at the top).
    p("homeeasy_eu", &[(116, 116), (130, 130)], None, Any, None),
    p("eurodomest", &[(50, 50)], None, Any, None),
    p("blyss", &[(106, 106)], None, Any, None),
    p("conrad_rsl", &[(66, 68)], None, Any, None),
    p("trc02", &[(138, 168), (180, 186)], None, Any, None),
    p("home_confort", &[(100, 100)], None, Any, None),
    p(
        "fa500",
        &[(26, 26), (58, 58)],
        Some((2000, 20_000)),
        Any,
        None,
    ),
    p("powerfix", &[(42, 44)], None, Any, None),
    p("ikea_koppla", &[(36, 52)], None, Any, None),
    p("maclean", &[(84, 91)], None, Any, None),
    p("aster", &[(26, 26)], None, Pwm(270, 600), None),
    p("europe", &[(52, 52)], None, Pwm(450, 840), None),
    p("unitec", &[(50, 50)], None, Pwm(345, 615), None),
    p("halemeier", &[(50, 50)], None, Pwm(345, 615), None),
    p("r546", &[(84, 84)], None, Any, None),
    p("emw100", &[(104, 106)], None, Pwm(330, 660), None),
    p("velleman", &[(66, 66)], None, Pwm(450, 720), None),
    p("novatys", &[(138, 138)], None, Any, None),
    p("steffen", &[(52, 52)], None, Pwm(400, 930), None),
    p("livolo", &[(23, 48)], None, Pwm(100, 300), None),
    p(
        "brel_motor",
        &[(82, 82)],
        Some((3990, 10_000)),
        Pwm(300, 600),
        None,
    ),
    p("hrc_motor", &[(98, 100)], None, Pwm(300, 600), None),
    p("koch", &[(113, 117)], None, Pwm(300, 780), None),
    p("kingpin", &[(114, 114)], None, Pwm(390, 780), None),
    p("forest", &[(48, 50)], None, Pwm(700, 1300), None),
    p("diya", &[(122, 122)], None, Pwm(500, 1100), None),
    p(
        "gaposa",
        &[(130, 130)],
        Some((1980, 3030)),
        Pwm(400, 840),
        None,
    ),
    p("warema", &[(48, 50)], None, Pwm(420, 840), None),
    p("liwin", &[(272, 272)], None, Any, None),
    p(
        "alecto_v5",
        &[(126, 130), (142, 144)],
        None,
        Pwm(300, 600),
        None,
    ),
    p("alecto_1300", &[(132, 132)], None, Ppm(1050, 2010), None),
    p("alecto_v2", &[(284, 286)], None, Any, None),
    p(
        "lacrosse_v3",
        &[
            (82, 82),
            (92, 92),
            (112, 112),
            (122, 122),
            (132, 132),
            (152, 152),
            (162, 162),
        ],
        None,
        Any,
        None,
    ),
    p("mebus", &[(58, 58)], None, Any, None),
    p("auriol", &[(66, 66)], None, Any, None),
    p("auriol_v3", &[(82, 82)], None, Any, None),
    p("tfa", &[(136, 136)], None, Any, None),
    p(
        "wh3",
        &[(108, 108), (112, 112), (118, 118)],
        None,
        Any,
        None,
    ),
    p("acurite_v2", &[(122, 124)], None, Any, None),
    p("inovalley", &[(86, 86)], None, Any, None),
    p("marimex", &[(76, 76)], None, Any, None),
    p("krippl", &[(90, 90)], None, Pwm(300, 600), None),
    p("tunex", &[(74, 76)], None, Ppm(780, 1785), None),
    p("biowin", &[(84, 84)], None, Ppm(1740, 3800), None),
    p("biltema", &[(44, 44)], None, Ppm(630, 2100), None),
    p("bl999", &[(74, 74)], None, Any, None),
    p("beurer", &[(168, 178)], None, Pwm(500, 840), Some(beurer)),
];

fn gated(x: &Proto, p: &[u32]) -> bool {
    let n = p.len();
    x.counts.iter().any(|&(lo, hi)| (lo..=hi).contains(&n))
        && x.sync
            .is_none_or(|(lo, hi)| p.first().is_some_and(|m| (lo..=hi).contains(m)))
}

fn enabled(x: &Proto, disabled: &[String]) -> bool {
    !disabled.iter().any(|d| d.eq_ignore_ascii_case(x.name))
}

/// These protocols, the weather sensors, then the tyre sensors.
pub(crate) fn all() -> impl Iterator<Item = &'static Proto> {
    PROTOCOLS.iter().chain(weather::PROTOCOLS).chain(tpms::PROTOCOLS).chain(crate::remotes::PROTOCOLS).chain(crate::weather_a::PROTOCOLS).chain(crate::weather_fsk::PROTOCOLS).chain(crate::blinds::PROTOCOLS).chain(crate::alarms::PROTOCOLS).chain(crate::weather_b::PROTOCOLS).chain(crate::heating::PROTOCOLS).chain(crate::energy::PROTOCOLS).chain(crate::weather_c::PROTOCOLS).chain(crate::sensors::PROTOCOLS).chain(crate::meters::PROTOCOLS).chain(crate::remotes_b::PROTOCOLS).chain(crate::weather_d::PROTOCOLS).chain(crate::sensors_b::PROTOCOLS).chain(crate::carkeys::PROTOCOLS).chain(crate::gates::PROTOCOLS).chain(crate::devices_e::PROTOCOLS)
}

/// The fewest pulses any row's gate accepts.
pub(crate) fn shortest() -> usize {
    all().flat_map(|x| x.counts.iter().map(|c| c.0)).min().unwrap_or(0)
}

/// Every protocol name `protocols_disabled` can hold, in routing order.
pub fn names() -> impl Iterator<Item = &'static str> {
    all().map(|x| x.name)
}

/// Pulse-count gate → sync hint → decoders in priority order; the first accepted decode wins.
/// `key` hashes tyre-sensor IDs (see [`tpms`]): use one per receiver.
pub fn route(p: &[u32], disabled: &[String], key: &tpms::Key) -> Option<Decoded> {
    all()
        .filter(|x| enabled(x, disabled) && gated(x, p))
        .find_map(|x| x.decode.and_then(|d| d(p)))
        .map(|d| tpms::hide_id(key, d))
}

/// A burst holding a frame several times (most sensors repeat theirs with only a few ms between,
/// shorter than the gap that ends a burst): split it at its pauses and decode each part. Each
/// pause length of 2 ms or more is tried as the separator; the split that decodes most wins.
pub fn route_frames(p: &[u32], disabled: &[String], key: &tpms::Key) -> Vec<Decoded> {
    let mut pauses: Vec<u32> = p.iter().skip(1).step_by(2).copied().filter(|&g| g >= 2000).collect();
    pauses.sort_unstable_by(|a, b| b.cmp(a));
    pauses.dedup_by(|a, b| *a * 10 >= *b * 9);
    let mut best = Vec::new();
    for &pause in pauses.iter().take(8) {
        let cut = pause * 9 / 10;
        let (mut start, mut found) = (0, Vec::new());
        for i in (1..p.len()).step_by(2) {
            if p[i] >= cut {
                found.extend(route(&p[start..=i], disabled, key));
                start = i + 1;
            }
        }
        if found.len() > best.len() {
            best = found;
        }
    }
    best
}

/// Every device in a burst: the whole burst first, else its parts between pauses.
pub fn decode_all(p: &[u32], disabled: &[String], key: &tpms::Key) -> Vec<Decoded> {
    match route(p, disabled, key) {
        Some(d) => vec![d],
        None => route_frames(p, disabled, key),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Guess {
    pub protocol: String,
    /// 0–100.
    pub score: u32,
}

/// Ranks candidate protocols for an undecoded burst: pulse count (exact 40, within 4: 15), first
/// mark sync (20), timing (up to 40: share of marks (PWM) or gaps (PPM) within ±25 % of nominal).
pub fn identify(p: &[u32]) -> Vec<Guess> {
    let n = p.len();
    let within = |v: u32, nominal: u32| v.abs_diff(nominal) * 4 <= nominal;
    let share = |vals: &[u32], s: u32, l: u32| {
        let ok = vals
            .iter()
            .filter(|&&v| within(v, s) || within(v, l))
            .count();
        ok as f64 / vals.len().max(1) as f64
    };
    let marks: Vec<u32> = p.iter().step_by(2).copied().collect();
    let gaps: Vec<u32> = p
        .iter()
        .skip(1)
        .step_by(2)
        .take((n / 2).saturating_sub(1))
        .copied()
        .collect();
    let mut g: Vec<Guess> = all()
        .filter_map(|x| {
            // The weather decoders take any length: only their timing counts.
            let count = if x.counts == weather::ANY {
                0
            } else if x.counts.iter().any(|&(lo, hi)| (lo..=hi).contains(&n)) {
                40
            } else if x.counts.iter().any(|&(lo, hi)| n + 4 >= lo && n <= hi + 4) {
                15
            } else {
                return None;
            };
            let sync = if x.sync.is_some_and(|(lo, hi)| p.first().is_some_and(|f| (lo..=hi).contains(f))) {
                20
            } else {
                0
            };
            let timing = match x.timing {
                Pwm(s, l) => 40.0 * share(&marks, s, l),
                Ppm(s, l) => 40.0 * share(&gaps, s, l),
                Any => 0.0,
            };
            Some(Guess {
                protocol: x.name.into(),
                score: count + sync + timing.round() as u32,
            })
        })
        .filter(|g| g.score > 0)
        .collect();
    g.sort_by_key(|a| std::cmp::Reverse(a.score));
    g.truncate(5);
    g
}

// ---------------------------------------------------------------------------------------------
// Helpers

fn median(mut v: Vec<u32>) -> u32 {
    v.sort_unstable();
    v.get(v.len() / 2).copied().unwrap_or(0)
}

/// Bits, MSB first, as an integer.
pub(crate) fn word(bits: &[bool]) -> u64 {
    bits.iter().fold(0, |a, &b| (a << 1) | b as u64)
}

/// Bits, MSB first in each byte.
pub(crate) fn bytes(bits: &[bool]) -> Vec<u8> {
    bits.chunks(8).map(|c| word(c) as u8).collect()
}

/// CRC-8, MSB first, init 0.
pub fn crc8(data: &[u8], poly: u8) -> u8 {
    data.iter().fold(0u8, |mut c, &b| {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 {
                (c << 1) ^ poly
            } else {
                c << 1
            };
        }
        c
    })
}

/// (mark, gap) pairs.
fn pairs(p: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    p.as_chunks::<2>().0.iter().map(|&[m, g]| (m, g))
}

/// `n` bits of the generic remote-chip shape: each bit is a (mark, gap) pair of period 4T, a long
/// mark (3T + T) = 1 and a short mark (T + 3T) = 0, followed by a short sync mark and the closing gap.
fn chip_bits(p: &[u32], n: usize) -> Option<Vec<bool>> {
    if p.len() != 2 * n + 2 {
        return None;
    }
    let period = median(pairs(&p[..2 * n]).map(|(m, g)| m + g).collect());
    if !(600..=2800).contains(&period) {
        return None;
    }
    let bits = pairs(&p[..2 * n])
        .map(|(m, g)| {
            let ok = (m + g).abs_diff(period) * 3 <= period && m.max(g) >= 2 * m.min(g);
            ok.then_some(m > g)
        })
        .collect::<Option<Vec<bool>>>()?;
    (p[2 * n] * 2 < period).then_some(bits)
}

/// The 12 tri-state symbols of a PT2262-type frame: bit pairs 00 = '0', 11 = '1', 01 = 'F'.
fn trits(p: &[u32]) -> Option<Vec<char>> {
    chip_bits(p, 24)?
        .chunks(2)
        .map(|b| match (b[0], b[1]) {
            (false, false) => Some('0'),
            (true, true) => Some('1'),
            (false, true) => Some('F'),
            (true, false) => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Decoders

/// ARC / Kaku code wheel: tri-state frame using only 0 and F. House = trits 0–3, unit = trits 4–7
/// (F = 1, first trit = LSB), last trit = command (F = ON).
fn arc(p: &[u32]) -> Option<Decoded> {
    let t = trits(p)?;
    if t.contains(&'1') {
        return None;
    }
    let val = |r: &[char]| {
        r.iter()
            .enumerate()
            .fold(0u8, |a, (i, &c)| a | (((c == 'F') as u8) << i))
    };
    let house = (b'A' + val(&t[0..4])) as char;
    let unit = val(&t[4..8]) + 1;
    Some(
        Decoded::new("arc", house.to_string())
            .channel(unit)
            .cmd(if t[11] == 'F' { "ON" } else { "OFF" }),
    )
}

/// PT2262-type tri-state encoder: the 12-symbol code is the ID.
fn pt2262(p: &[u32]) -> Option<Decoded> {
    let t = trits(p)?;
    t.contains(&'1')
        .then(|| Decoded::new("pt2262", t.iter().collect()))
}

/// EV1527 learning code: 20-bit address + 4 data bits.
fn ev1527(p: &[u32]) -> Option<Decoded> {
    let v = word(&chip_bits(p, 24)?);
    Some(Decoded::new("ev1527", format!("{:05X}", v >> 4)).channel(format!("{:X}", v & 0xF)))
}

/// HT6P20: 28 PWM bits; the whole code is reported.
fn ht6p20(p: &[u32]) -> Option<Decoded> {
    let v = word(&chip_bits(p, 28)?);
    Some(Decoded::new("ht6p20", format!("{v:07X}")))
}

/// NewKaku / AC: optional start (T, ~10T), then 32 (or 36 with dim) bits of 4 pulses — 0 = T,T,T,5T;
/// 1 = T,5T,T,T; dim marker = T,T,T,T in the on/off position — then a stop mark.
/// Fields: address 26 b, group 1 b, on/off 1 b, unit 4 b, [dim 4 b].
fn newkaku(p: &[u32]) -> Option<Decoded> {
    let t = median(p.iter().step_by(2).copied().collect());
    if !(150..=500).contains(&t) {
        return None;
    }
    let start = if p[1] > 6 * t { 2 } else { 0 };
    let body = &p[start..p.len() - 2];
    if body.len() != 128 && body.len() != 144 {
        return None;
    }
    let short = |x: u32| x * 2 < 5 * t;
    let long = |x: u32| x > 3 * t && x < 8 * t;
    let mut bits = Vec::with_capacity(36);
    let mut dim = false;
    for (k, q) in body.as_chunks::<4>().0.iter().enumerate() {
        if !short(q[0]) || !short(q[2]) {
            return None;
        }
        bits.push(match (short(q[1]), long(q[1]), short(q[3]), long(q[3])) {
            (true, _, _, true) => false,
            (_, true, true, _) => true,
            (true, _, true, _) if k == 27 && body.len() == 144 => {
                dim = true;
                false
            }
            _ => return None,
        });
    }
    if !short(p[p.len() - 2]) || (body.len() == 144) != dim {
        return None;
    }
    let addr = word(&bits[..26]);
    let group = bits[26];
    let unit = word(&bits[28..32]);
    let cmd = match (dim, group, bits[27]) {
        (true, ..) => "DIM",
        (_, true, true) => "ALLON",
        (_, true, false) => "ALLOFF",
        (_, false, true) => "ON",
        (_, false, false) => "OFF",
    };
    let mut d = Decoded::new("newkaku", format!("{addr:07X}"))
        .channel(unit)
        .cmd(cmd);
    if dim {
        d = d.value("dim", json!(word(&bits[32..36])));
    }
    Some(d)
}

/// Kambrook: 48 PWM bits (mark ≥ 420 µs = 1), MSB first: sync 0x55, address 24 b, command 8 b,
/// trailer 0xFF. Channel letter = command >> 4, sub-channel from bits 1–3, state = bit 0.
fn kambrook(p: &[u32]) -> Option<Decoded> {
    let bits: Vec<bool> = p.iter().step_by(2).map(|&m| m >= 420).collect();
    if p.iter().step_by(2).any(|&m| m > 1500) {
        return None;
    }
    let b = bytes(&bits);
    if b[0] != 0x55 || b[5] != 0xFF {
        return None;
    }
    let addr = (b[1] as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32;
    let cmd = b[4];
    let on = cmd & 1 == 1;
    let sub = ((cmd >> 1) & 7) + 1 - (!on) as u8;
    let letter = (b'A' + (cmd >> 4)) as char;
    Some(
        Decoded::new("kambrook", format!("{addr:06X}"))
            .channel(format!("{letter}{sub}"))
            .cmd(if on { "ON" } else { "OFF" }),
    )
}

/// Bosch-type remote: 18 bits from (gap, following mark) pairs, bit = mark < gap, every pulse
/// < 840 µs. ID = bits 17–3 (15 b), switch code = bits 2–0.
fn bosch(p: &[u32]) -> Option<Decoded> {
    let mut v = 0u32;
    for j in 1..=18 {
        let (g, m) = (p[2 * j - 1], p[2 * j]);
        if g >= 840 || m >= 840 || m.max(g) * 2 < m.min(g) * 3 {
            return None;
        }
        v = (v << 1) | (m < g) as u32;
    }
    let sw = v & 7;
    let switch = match sw {
        6 => 0,
        2 | 4 => 1,
        _ => 2,
    };
    let cmd = match sw {
        4 => "UP".into(),
        2 => "DOWN".into(),
        5 | 6 => "ON".into(),
        1 => "OFF".into(),
        x => format!("{x:X}"),
    };
    Some(
        Decoded::new("bosch", format!("{:04X}", (v >> 3) & 0x7FFF))
            .channel(switch)
            .cmd(cmd),
    )
}

/// TR009: 16 PWM bits (mark 780–960 µs = 1, < 420 µs = 0); check (v >> 10) & 0x1F == 0x0D.
/// ID = high byte, switch = low byte.
fn tr009(p: &[u32]) -> Option<Decoded> {
    let bits = p
        .iter()
        .step_by(2)
        .map(|&m| match m {
            0..420 => Some(false),
            780..=960 => Some(true),
            _ => None,
        })
        .collect::<Option<Vec<bool>>>()?;
    let v = word(&bits) as u32;
    ((v >> 10) & 0x1F == 0x0D).then(|| {
        Decoded::new("tr009", format!("{:02X}", v >> 8)).channel(format!("{:02X}", v & 0xFF))
    })
}

/// Conrad 9771 pool thermometer: 40 PWM bits (mark > 4980 µs = 1, ≤ 2280 µs = 0), first 8 bits 0,
/// nibble at bit 4 = 1. ID = bits 39–24, temperature = bits 23–14 − 500, in 0.1 °C.
fn conrad_pool(p: &[u32]) -> Option<Decoded> {
    [0, 2]
        .iter()
        .filter(|&&o| p.len() >= o + 80)
        .find_map(|&o| {
            let q = &p[o..o + 80];
            let bits = pairs(q)
                .enumerate()
                .map(|(k, (m, g))| {
                    let last = k == 39;
                    if m > 4980 && (last || g <= 4980) {
                        Some(true)
                    } else if m <= 2280 && (last || g >= 2280) {
                        Some(false)
                    } else {
                        None
                    }
                })
                .collect::<Option<Vec<bool>>>()?;
            let v = word(&bits);
            if v >> 32 != 0 || (v >> 4) & 0xF != 1 {
                return None;
            }
            let temp = ((v >> 14) & 0x3FF) as i32 - 500;
            Some(
                Decoded::new("conrad_pool", format!("{:04X}", (v >> 24) & 0xFFFF))
                    .value("temperature_c", json!(temp as f64 / 10.0)),
            )
        })
}

/// Alecto V3 / Fine Offset family: PWM, the frame is the last 40 bits (5 bytes), byte 4 =
/// CRC-8 (poly 0x31) of bytes 0–3. Layout: type 4 b, ID 8 b, temperature 12 b (bit 11 = sign,
/// 0.1 °C), humidity 8 b. Which mark width is 1 is not stated: both polarities are tried, the CRC decides.
fn alecto_v3(p: &[u32]) -> Option<Decoded> {
    let marks: Vec<u32> = p.iter().step_by(2).copied().collect();
    let (lo, hi) = (*marks.iter().min()?, *marks.iter().max()?);
    // 47 bits (7-bit preamble) is a Fine Offset WH5, whose temperature is offset, not signed: see `weather_a`.
    if hi < lo * 3 / 2 || hi > 3000 || marks.len() == 47 {
        return None;
    }
    let thr = (lo + hi) / 2;
    let bits: Vec<bool> = marks[marks.len() - 40..].iter().map(|&m| m > thr).collect();
    [false, true].iter().find_map(|&inv| {
        let b = bytes(&bits.iter().map(|&x| x ^ inv).collect::<Vec<_>>());
        // Type 3 with humidity FF is the WG-PB12V1 probe (`weather_d`).
        if crc8(&b[..4], 0x31) != b[4] || b[..4].iter().all(|&x| x == 0) || (b[0] >> 4 == 3 && b[3] == 0xFF) {
            return None;
        }
        let id = (b[0] & 0x0F) << 4 | b[1] >> 4;
        let raw = ((b[1] & 0x0F) as i32) << 8 | b[2] as i32;
        let temp = if raw & 0x800 != 0 {
            -(raw & 0x7FF)
        } else {
            raw
        };
        Some(
            Decoded::new("alecto_v3", format!("{id:02X}"))
                .value("temperature_c", json!(temp as f64 / 10.0))
                .value("humidity", json!(b[3])),
        )
    })
}

/// Dooya v4 blinds: sync mark 3900–5700 µs + gap, then 64 PWM bits (300/600 µs) = 8 bytes;
/// sum(bytes 0–6) mod 256 = byte 7. ID = bytes 0–3, switch = byte 4, command code = byte 5.
fn dooya_v4(p: &[u32]) -> Option<Decoded> {
    let data = &p[2..130];
    if data.iter().step_by(2).any(|&m| m > 1000) {
        return None;
    }
    [false, true].iter().find_map(|&inv| {
        let bits: Vec<bool> = data.iter().step_by(2).map(|&m| (m >= 450) ^ inv).collect();
        let b = bytes(&bits);
        let sum = b[..7].iter().fold(0u8, |a, &x| a.wrapping_add(x));
        (sum == b[7]).then(|| {
            Decoded::new(
                "dooya_v4",
                format!("{:02X}{:02X}{:02X}{:02X}", b[0], b[1], b[2], b[3]),
            )
            .channel(format!("{:02X}", b[4]))
            .value("code", json!(b[5]))
        })
    })
}

/// KeeLoq code-hopping remotes (Microchip HCS encoders; gates, garages, alarms, car keys): PWM at
/// T = 150–1000 µs (1 = T mark + 2T gap, 0 = 2T mark + T gap), a preamble of T/T pairs, a 10 T header
/// gap, then the bits LSB first: 32-bit hopping code, 28-bit serial, buttons S3 S0 S1 S2, battery low,
/// then either the repeat flag (HCS200/300/301, 66 bits) or a 2-bit CRC (HCS361/362, 67 bits). Only the
/// fixed part is shown: the hopping code is encrypted and stays unread and unstored.
fn keeloq(p: &[u32]) -> Option<Decoded> {
    let t = median(p[..16].to_vec());
    if !(150..=1000).contains(&t) {
        return None;
    }
    // Header gap: the first gap well over T after at least 8 preamble pairs.
    let h = (1..p.len().min(80)).step_by(2).find(|&i| p[i] > 4 * t)?;
    if h < 15 || p[..h].iter().any(|&x| x.abs_diff(t) * 2 > t) || p.len() < h + 1 + 132 {
        return None;
    }
    let data = &p[h + 1..];
    // Within ±40 % of n·T.
    let near = |x: u32, n: u32| x.abs_diff(n * t) * 5 <= 2 * n * t;
    let mut bits = Vec::new();
    for (k, (m, g)) in pairs(data).take(67).enumerate() {
        let one = if near(m, 1) {
            true
        } else if near(m, 2) {
            false
        } else {
            break;
        };
        // The last bit's gap is the pause before the next frame.
        if k < 65 && !near(g, if one { 2 } else { 1 }) {
            return None;
        }
        bits.push(one);
    }
    let model = match bits.len() {
        67 if hcs_crc(&bits[..65]) == [bits[65], bits[66]] => "HCS361/362",
        66 | 67 => "HCS200/300/301",
        _ => return None,
    };
    Some(keeloq_fixed(&bits, model))
}

/// The fixed part of a KeeLoq frame (`bits` LSB first, at least 66, checked by the caller).
pub(crate) fn keeloq_fixed(bits: &[bool], model: &'static str) -> Decoded {
    let v = bits.iter().take(64).enumerate().fold(0u64, |v, (k, &b)| v | (b as u64) << k);
    let serial = (v >> 32) & 0x0FFF_FFFF;
    // Bits 60–63 are S3, S0, S1, S2: as the button number S3 S2 S1 S0.
    let (s3, s0, s1, s2) = (v >> 60 & 1, v >> 61 & 1, v >> 62 & 1, v >> 63 & 1);
    let button = s3 << 3 | s2 << 2 | s1 << 1 | s0;
    let mut d = Decoded::new("keeloq", format!("{serial:07X}"))
        .channel(button)
        .value("model", json!(model))
        .value("battery_low", json!(bits[64]));
    if model == "HCS200/300/301" {
        d = d.value("repeat", json!(bits[65]));
    }
    // All four buttons at once puts the remote in learn mode.
    if button == 0xF { d.cmd("learn") } else { d }
}

/// The HCS361/362 2-bit CRC over the first 65 bits, as [CRC0, CRC1].
pub(crate) fn hcs_crc(bits: &[bool]) -> [bool; 2] {
    let (mut c0, mut c1) = (false, false);
    for &d in bits {
        (c0, c1) = (c0 ^ d ^ c1, c0 ^ d);
    }
    [c0, c1]
}

/// Beurer BG64 / BF100 body scale (433 MHz OOK PWM: a mark under ~690 µs is 0, 690–990 µs is 1):
/// 80 bits `00 00 Ax WW WW II II x6 00 ..`, weight in 0.1 kg, impedance in ohms, and the nibbles of
/// bytes 2–6 summing to 6 (mod 16). The scale sends no ID of its own.
fn beurer(p: &[u32]) -> Option<Decoded> {
    weather::pwm(p, 500, 840, 0, 1500).into_iter().find_map(|r| {
        let r: Vec<bool> = r.iter().map(|b| !b).collect();
        (0..=r.len().checked_sub(80)?).find_map(|at| {
            let b = weather::take(&r, at, 10);
            let ok = b[0] == 0 && b[1] == 0 && b[2] & 0xF0 == 0xA0 && b[8] == 0 && b[7] & 0xF == 6;
            (ok && weather::nibble_sum(&b[2..7]) & 0xF == 6).then(|| {
                Decoded::new("beurer", "-".into())
                    .value("weight_kg", json!(((b[3] as u32) << 8 | b[4] as u32) as f64 / 10.0))
                    .value("impedance_ohm", json!((b[5] as u32) << 8 | b[6] as u32))
            })
        })
    })
}

/// Wavin AHC 8000 wireless room thermostat (868.45 MHz FSK, ±20 kHz; from captures of one): 9.6 kchip/s
/// Manchester, 3–4 copies of [4 preamble bits, a high sync violation, 66 data bits, a low violation],
/// sent when its setting is changed. The data differs in every transmission, even for the same
/// setting (rolling or encrypted), so only the transmission is reported. Two equal copies make a decode.
fn wavin_ahc8000(p: &[u32]) -> Option<Decoded> {
    let l = tpms::line(p, 1e6 / 9_600.0, false)?;
    let found = (0..2).any(|phase| {
        let pairs = l[phase..].as_chunks::<2>().0;
        let copies: Vec<&[[bool; 2]]> = pairs
            .windows(68)
            .filter(|w| w[0] == [true, true] && w[67] == [false, false] && w[1..67].iter().all(|c| c[0] != c[1]))
            .map(|w| &w[1..67])
            .collect();
        copies.len() >= 2 && copies.iter().all(|c| c == &copies[0])
    });
    found.then(|| Decoded::new("wavin_ahc8000", "-".into()).cmd("setting changed"))
}

/// Pulse trains (µs: mark, gap, mark, …) of the devices above, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// Generic remote-chip frame: bits as (3T, T) / (T, 3T), then sync mark T and the closing gap.
    pub fn chip(bits: &[bool], t: u32) -> Vec<u32> {
        bits.iter()
            .flat_map(|&b| if b { [3 * t, t] } else { [t, 3 * t] })
            .chain([t, 31 * t])
            .collect()
    }

    /// A counter-based car-alarm remote: bits as (3T, T) / (T, 3T) at `t` µs a chip, no preamble or
    /// sync, then a 30T pause.
    pub fn counter_alarm(bits: &[bool], t: u32) -> Vec<u32> {
        let mut p: Vec<u32> = bits.iter().flat_map(|&b| if b { [3 * t, t] } else { [t, 3 * t] }).collect();
        *p.last_mut().unwrap() = 30 * t;
        p
    }

    pub fn bits_of(v: u64, n: usize) -> Vec<bool> {
        (0..n).rev().map(|i| (v >> i) & 1 == 1).collect()
    }

    pub fn trit_frame(code: &str, t: u32) -> Vec<u32> {
        let bits: Vec<bool> = code
            .chars()
            .flat_map(|c| match c {
                '0' => [false, false],
                '1' => [true, true],
                _ => [false, true],
            })
            .collect();
        chip(&bits, t)
    }

    pub fn newkaku_frame(
        addr: u32,
        group: bool,
        on: bool,
        unit: u8,
        dim: Option<u8>,
        t: u32,
    ) -> Vec<u32> {
        let mut p = vec![t, 10 * t];
        let bit = |p: &mut Vec<u32>, b: Option<bool>| {
            p.extend(match b {
                Some(false) => [t, t, t, 5 * t],
                Some(true) => [t, 5 * t, t, t],
                None => [t, t, t, t],
            })
        };
        for b in bits_of(addr as u64, 26) {
            bit(&mut p, Some(b));
        }
        bit(&mut p, Some(group));
        bit(&mut p, if dim.is_some() { None } else { Some(on) });
        for b in bits_of(unit as u64, 4) {
            bit(&mut p, Some(b));
        }
        if let Some(d) = dim {
            for b in bits_of(d as u64, 4) {
                bit(&mut p, Some(b));
            }
        }
        p.extend([t, 40 * t]);
        p
    }

    /// PWM frame: 1 = (long, short), 0 = (short, long); the last gap is `end`.
    pub fn pwm(bits: &[bool], s: u32, l: u32, end: u32) -> Vec<u32> {
        let mut p: Vec<u32> = bits
            .iter()
            .flat_map(|&b| if b { [l, s] } else { [s, l] })
            .collect();
        *p.last_mut().unwrap() = end;
        p
    }

    pub fn alecto_frame(id: u8, temp_tenths: i32, hum: u8) -> Vec<u32> {
        let raw = if temp_tenths < 0 {
            0x800 | (-temp_tenths) as u32
        } else {
            temp_tenths as u32
        };
        let b = [
            0x40 | id >> 4,
            (id & 0xF) << 4 | (raw >> 8) as u8,
            raw as u8,
            hum,
        ];
        let crc = crc8(&b, 0x31);
        let mut bits = vec![true; 8];
        for x in b.iter().chain([&crc]) {
            bits.extend(bits_of(*x as u64, 8));
        }
        // Short mark (500 µs) = 1, long (1500 µs) = 0, gap 1000 µs.
        let mut p: Vec<u32> = bits
            .iter()
            .flat_map(|&b| [if b { 500 } else { 1500 }, 1000])
            .collect();
        *p.last_mut().unwrap() = 20_000;
        p
    }

    pub fn conrad_frame(id: u16, temp_tenths: i32) -> Vec<u32> {
        let v = (id as u64) << 24 | ((temp_tenths + 500) as u64 & 0x3FF) << 14 | 0x1 << 4;
        pwm(&bits_of(v, 40), 1500, 5500, 20_000)
    }

    pub fn dooya_frame(id: u32, sw: u8, code: u8) -> Vec<u32> {
        let mut b = id.to_be_bytes().to_vec();
        b.extend([sw, code, 0x00]);
        b.push(b.iter().fold(0u8, |a, &x| a.wrapping_add(x)));
        let bits: Vec<bool> = b.iter().flat_map(|x| bits_of(*x as u64, 8)).collect();
        let mut p = vec![4500, 1500];
        p.extend(pwm(&bits, 300, 600, 600));
        p.extend([300, 20_000]);
        p
    }

    /// A Wavin AHC 8000 transmission: per copy [preamble, sync violation, its 66 data bits,
    /// violation] at 9.6 kchip/s.
    pub fn wavin_frame(copies: &[u128]) -> Vec<u32> {
        let mut line = Vec::new();
        for &data in copies {
            line.extend([true, false].repeat(4));
            line.extend([true, true]);
            line.extend((0..66).rev().flat_map(|i| [data >> i & 1 == 1, data >> i & 1 == 0]));
            line.extend([false, false]);
        }
        let mut p: Vec<u32> = Vec::new();
        let mut level = true;
        let mut run = 0;
        for b in line {
            if b != level {
                p.push(run);
                (level, run) = (b, 0);
            }
            run += 104;
        }
        p.push(run);
        if level {
            p.push(7000);
        } else {
            *p.last_mut().unwrap() = 7000;
        }
        p
    }

    /// A KeeLoq frame: `bits` (LSB first) after the preamble and header, T = 400 µs.
    pub fn keeloq_frame(bits: &[bool]) -> Vec<u32> {
        let t = 400;
        let mut p = Vec::new();
        for _ in 0..11 {
            p.extend([t, t]);
        }
        p.extend([t, 10 * t]);
        for &b in bits {
            p.extend(if b { [t, 2 * t] } else { [2 * t, t] });
        }
        *p.last_mut().unwrap() = 39 * t;
        p
    }

    /// The 66 bits of an HCS200/300/301 frame.
    pub fn hcs300_bits(hop: u32, serial: u32, buttons: u8, battery_low: bool, repeat: bool) -> Vec<bool> {
        let v: u128 = hop as u128 | (serial as u128) << 32 | (buttons as u128) << 60 | (battery_low as u128) << 64 | (repeat as u128) << 65;
        (0..66).map(|k| v >> k & 1 == 1).collect()
    }
}

#[cfg(test)]
pub mod tests {
    pub use super::synth::*;
    use super::*;

    pub const END: u32 = 7000;

    fn dec(p: &[u32]) -> Decoded {
        let mut q = p.to_vec();
        *q.last_mut().unwrap() = END;
        route(&q, &[], &Default::default()).unwrap_or_else(|| panic!("no decode for {} pulses: {q:?}", q.len()))
    }

    /// One 36-bit thermo-hygro frame as heard: ~485 µs marks, ~945 / ~1926 µs gaps, then a mark
    /// and a ~3.9 ms pause.
    fn th36(word: u64) -> Vec<u32> {
        let mut p: Vec<u32> = (0..36).rev().flat_map(|i| [484, if word >> i & 1 == 1 { 1926 } else { 945 }]).collect();
        p.extend([484, 3867]);
        p
    }

    #[test]
    fn thermo_hygro_36_bit_sensors_repeating_their_frame() {
        // Two Nexus-protocol sensors heard on 433.92 MHz: a freezer and one outdoors.
        for (word, id, ch, t, h) in [(0xE7AF3AF31u64, "E7", "3", -19.8, 49), (0x32A04BF38, "32", "3", 7.5, 56)] {
            // Twelve repeats in one burst (pauses shorter than the burst end), after a stray pulse.
            let mut burst = vec![23, 6352];
            (0..12).for_each(|_| burst.extend(th36(word)));
            *burst.last_mut().unwrap() = END;
            let d = route(&burst, &[], &Default::default()).unwrap();
            assert_eq!((d.protocol, d.id.as_str(), d.channel.as_deref()), ("nexus", id, Some(ch)));
            assert_eq!((d.values["temperature_c"].as_f64(), d.values["humidity"].as_u64()), (Some(t), Some(h)));
            // One frame alone has no check: not enough.
            assert!(route(&th36(word), &[], &Default::default()).is_none());
        }
        // The fixed nibble must be 0xF.
        let mut burst = Vec::new();
        (0..12).for_each(|_| burst.extend(th36(0xE7AF3AE31)));
        assert!(route(&burst, &[], &Default::default()).is_none());
    }

    #[test]
    fn beurer_scale_weight_and_impedance() {
        // Four long preamble marks, then 80 bits: 1 = 840 µs mark, 0 = 500 µs mark, 600 µs gaps.
        let train = |b: &[u8]| {
            let mut p = vec![1500, 600, 1500, 600, 1500, 600, 1500, 600];
            for i in 0..80 {
                p.extend([if b[i / 8] >> (7 - i % 8) & 1 == 1 { 840 } else { 500 }, 600]);
            }
            p
        };
        let good = [0x00, 0x00, 0xA0, 0x01, 0x12, 0x21, 0x32, 0x06, 0x00, 0x00];
        let d = dec(&train(&good));
        assert_eq!((d.protocol, d.id.as_str()), ("beurer", "-"));
        assert_eq!((d.values["weight_kg"].clone(), d.values["impedance_ohm"].clone()), (json!(27.4), json!(8498)));
        let mut bad = good;
        bad[6] ^= 0x01;
        let mut q = train(&bad);
        *q.last_mut().unwrap() = END;
        assert!(beurer(&q).is_none());
    }

    #[test]
    fn wavin_thermostat_transmission() {
        let data = 0x1_53E9_2982_9710_0E51u128;
        let d = dec(&wavin_frame(&[data; 4]));
        assert_eq!((d.protocol, d.cmd.as_deref()), ("wavin_ahc8000", Some("setting changed")));
        assert_eq!(dec(&wavin_frame(&[data; 2])).protocol, "wavin_ahc8000");
        // Copies that differ, or a single copy, are not enough.
        for p in [wavin_frame(&[data, data ^ 1 << 9]), wavin_frame(&[data, data, data ^ 1 << 9])] {
            assert!(route(&p, &[], &Default::default()).is_none_or(|d| d.protocol != "wavin_ahc8000"));
        }
    }

    #[test]
    fn arc_code_wheel() {
        // House C (2 = 0F00 LSB first), unit 3 (2 = 0F00), fixed 0FF, F = ON.
        let d = dec(&trit_frame("0F000F000FFF", 350));
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                d.cmd.as_deref()
            ),
            ("arc", "C", Some("3"), Some("ON"))
        );
        let d = dec(&trit_frame("0F000F000FF0", 300));
        assert_eq!(d.cmd.as_deref(), Some("OFF"));
    }

    #[test]
    fn pt2262_and_ev1527_share_the_50_pulse_gate() {
        let d = dec(&trit_frame("01F10FF0110F", 400));
        assert_eq!((d.protocol, d.id.as_str()), ("pt2262", "01F10FF0110F"));
        // A '10' bit pair is not a tri-state symbol, so this one is a learning code.
        let d = dec(&chip(&bits_of(0xA5C3E7, 24), 320));
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("ev1527", "A5C3E", Some("7"))
        );
    }

    /// A plain EV1527 learning-code remote is always reported generically, never as some specific
    /// device. rtl_433 has decoders (its Akhan-100F14 blind remote, its GS558 smoke detector) that
    /// claim almost any 24-bit learning code and so cry "smoke"/"blind" at every garage fob; RustSDR
    /// has no such loose decoder, and its device-specific OOK decoders gate on exact pulse counts
    /// (52, 73, 82…) a 50-pulse EV1527 frame cannot meet. This locks that in: whatever ID, the
    /// generic `ev1527` wins, so a future decoder cannot quietly start false-hitting these.
    #[test]
    fn a_plain_ev1527_remote_is_never_a_specific_device() {
        // Whatever the ID, it stays one of the generic learning-code protocols (arc/pt2262/ev1527,
        // the 50-pulse group) — never a named device. An all-0/F code is arc's by design.
        for id in [0xA5C3E7u64, 0x000001, 0xFFFFFF, 0x13579B, 0xABCDEF] {
            let d = dec(&chip(&bits_of(id, 24), 320));
            assert!(
                d.protocol == "arc" || d.protocol == "pt2262" || d.protocol == "ev1527",
                "id {id:06X} decoded as the specific device {}",
                d.protocol
            );
        }
    }

    #[test]
    fn ht6p20_code() {
        let d = dec(&chip(&bits_of(0x9A3_C5B5, 28), 450));
        assert_eq!((d.protocol, d.id.as_str()), ("ht6p20", "9A3C5B5"));
    }

    #[test]
    fn newkaku_frames() {
        let d = dec(&newkaku_frame(0x12_3456, false, true, 5, None, 275));
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                d.cmd.as_deref()
            ),
            ("newkaku", "0123456", Some("5"), Some("ON"))
        );
        let d = dec(&newkaku_frame(0x3FF_FFFF, true, false, 0, None, 300));
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref()),
            ("3FFFFFF", Some("ALLOFF"))
        );
        let d = dec(&newkaku_frame(0x0AB_CDEF, false, true, 15, Some(9), 260));
        assert_eq!(
            (d.cmd.as_deref(), d.values["dim"].as_u64()),
            (Some("DIM"), Some(9))
        );
        // Without the start pair (130 pulses).
        let d = dec(&newkaku_frame(0x12_3456, false, false, 1, None, 275)[2..]);
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("0123456", Some("OFF")));
    }

    #[test]
    fn kambrook_frame() {
        // address 0x1A2B3C, channel C (2), sub-channel bits 2 → 3, state ON.
        let cmd = 0x20 | 2 << 1 | 1;
        let v = 0x55u64 << 40 | 0x1A2B3C << 16 | cmd << 8 | 0xFF;
        let d = dec(&pwm(&bits_of(v, 48), 250, 600, END));
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                d.cmd.as_deref()
            ),
            ("kambrook", "1A2B3C", Some("C3"), Some("ON"))
        );
    }

    #[test]
    fn bosch_frame() {
        let v: u32 = 0x1234 << 3 | 4;
        let mut p = vec![300];
        for b in bits_of(v as u64, 18) {
            p.extend(if b { [600, 300] } else { [300, 600] });
        }
        p.push(END);
        let d = dec(&p);
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                d.cmd.as_deref()
            ),
            ("bosch", "1234", Some("1"), Some("UP"))
        );
    }

    #[test]
    fn tr009_frame_and_check() {
        let v = 0x0D << 10 | 0x2 << 8 | 0x41;
        let d = dec(&pwm(&bits_of(v, 16), 300, 870, END));
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("tr009", "36", Some("41"))
        );
        assert!(route(&pwm(&bits_of(0x1234, 16), 300, 870, END), &[], &Default::default()).is_none());
    }

    #[test]
    fn conrad_pool_frame() {
        let d = dec(&conrad_frame(0x00AB, 253));
        assert_eq!((d.protocol, d.id.as_str()), ("conrad_pool", "00AB"));
        assert_eq!(d.values["temperature_c"].as_f64(), Some(25.3));
        assert_eq!(
            dec(&conrad_frame(0x0012, -45)).values["temperature_c"].as_f64(),
            Some(-4.5)
        );
    }

    #[test]
    fn alecto_v3_frame_and_crc() {
        let d = dec(&alecto_frame(0xB7, -123, 56));
        assert_eq!((d.protocol, d.id.as_str()), ("alecto_v3", "B7"));
        assert_eq!(
            (
                d.values["temperature_c"].as_f64(),
                d.values["humidity"].as_u64()
            ),
            (Some(-12.3), Some(56))
        );
        let mut bad = alecto_frame(0xB7, 215, 40);
        bad[40] = if bad[40] == 500 { 1500 } else { 500 };
        assert!(route(&bad, &[], &Default::default()).is_none_or(|d| d.protocol != "alecto_v3"));
    }

    #[test]
    fn dooya_frame_and_checksum() {
        let d = dec(&dooya_frame(0xDEAD_BEEF, 0x01, 0x33));
        assert_eq!(
            (d.protocol, d.id.as_str(), d.channel.as_deref()),
            ("dooya_v4", "DEADBEEF", Some("01"))
        );
        assert_eq!(d.values["code"].as_u64(), Some(0x33));
        let mut bad = dooya_frame(0xDEAD_BEEF, 0x01, 0x33);
        bad[10] = if bad[10] == 300 { 600 } else { 300 };
        assert!(route(&bad, &[], &Default::default()).is_none());
    }

    #[test]
    fn keeloq_fixed_part_only() {
        // Bits 60–63 = S3 S0 S1 S2: 0b0010 is S0, button 1.
        let d = dec(&keeloq_frame(&hcs300_bits(0xCAFE_F00D, 0x0AB_CDEF, 0b0010, true, false)));
        assert_eq!((d.protocol, d.id.as_str(), d.channel.as_deref(), d.cmd.as_deref()), ("keeloq", "0ABCDEF", Some("1"), None));
        assert_eq!((d.values["model"].as_str(), d.values["battery_low"].as_bool(), d.values["repeat"].as_bool()), (Some("HCS200/300/301"), Some(true), Some(false)));
        assert!(!d.values.values().any(|v| v.as_str().is_some_and(|s| s.contains("CAFEF00D"))), "the hopping code is never shown");
        // S3 alone is button 8; all four is learn mode.
        assert_eq!(dec(&keeloq_frame(&hcs300_bits(1, 2, 0b0001, false, true))).channel.as_deref(), Some("8"));
        assert_eq!(dec(&keeloq_frame(&hcs300_bits(1, 2, 0b1111, false, false))).cmd.as_deref(), Some("learn"));
        // HCS361: 65 bits + CRC0, CRC1; a wrong CRC falls back to the 66-bit reading of its first bits.
        let mut b = hcs300_bits(0x1234_5678, 0x765_4321, 0b0100, false, false)[..65].to_vec();
        b.extend(hcs_crc(&b));
        let d = dec(&keeloq_frame(&b));
        assert_eq!((d.id.as_str(), d.channel.as_deref(), d.values["model"].as_str()), ("7654321", Some("2"), Some("HCS361/362")));
        assert!(d.values.get("repeat").is_none());
        let n = b.len();
        b[n - 1] = !b[n - 1];
        assert_eq!(dec(&keeloq_frame(&b)).values["model"].as_str(), Some("HCS200/300/301"));
    }

    #[test]
    fn router_ambiguous_counts() {
        // 132 pulses: NewKaku (short first mark) vs Dooya (sync first mark).
        assert_eq!(
            dec(&newkaku_frame(1, false, true, 0, None, 275)).protocol,
            "newkaku"
        );
        assert_eq!(dec(&dooya_frame(1, 2, 3)).protocol, "dooya_v4");
        // 50 pulses: ARC beats PT2262 beats EV1527 for a 0/F-only code.
        let arc = trit_frame("FFFF00000FFF", 350);
        assert_eq!(dec(&arc).protocol, "arc");
        let disabled = vec!["ARC".to_string()];
        let mut q = arc.clone();
        *q.last_mut().unwrap() = END;
        assert_eq!(route(&q, &disabled, &Default::default()).unwrap().protocol, "ev1527");
        // Wrong count: nothing.
        assert!(route(&q[2..], &[], &Default::default()).is_none());
    }

    #[test]
    fn identify_ranks_by_count_sync_and_timing() {
        let mut p = dooya_frame(1, 2, 3);
        p[0] = 2500; // sync outside Dooya's range, so no decode; Gaposa-shaped
        let g = identify(&p);
        assert!(!g.is_empty() && g.iter().all(|x| x.score <= 100));
        assert!(g.windows(2).all(|w| w[0].score >= w[1].score));
        assert!(g.iter().any(|x| x.protocol == "gaposa"), "{g:?}");
        let g = identify(&pwm(&bits_of(0x5_5555_5555_5555, 52), 330, 660, END));
        assert_eq!(g[0].protocol, "emw100", "{g:?}");
        // No pulses (a silent capture): no guess, no panic.
        assert!(identify(&[]).iter().all(|g| g.score <= 40));
    }
}
