//! rtl_433 "flex" general-purpose decoder: user-defined OOK/FSK devices described by a spec string
//! (no code), and whole `conf/*.conf` files of `decoder { … }` blocks. A spec names a modulation and
//! its timings, constraints on the sliced bits, and `get=` fields to pull out; a matching burst is
//! turned into an `ism` event like any built-in decoder. Users point a setting at their own conf
//! files at runtime ([`crate::Settings::flex_conf`]); none are bundled.
//!
//! Ported from rtl_433 `src/devices/flex.c` (GPL-2.0-or-later, © Christian Zuckschwerdt and the
//! rtl_433 authors), with the bit-row syntax from `src/bitbuffer.c` (`bitbuffer_parse`). The pulse
//! slicers it drives are RustSDR's own ([`crate::weather`]) and already match rtl_433's conventions:
//! PWM short pulse = 1, PPM short gap = 0, Manchester-zerobit, and NRZ for PCM.
//!
//! Supported: modulations OOK/FSK PWM, PPM, PCM and MC_ZEROBIT; short/long/sync/reset/gap; bits,
//! bits>=, bits<=, rows, rows>=, rows<=, repeats>= (and repeats, repeats<=); invert; match=;
//! preamble=; get=@off:{len}:name with a `%x`/`%d`-style format and a `[k:v …]` value map.
//!
//! shortcut: these rtl_433 flex features are not ported and a spec that uses them is rejected at
//! parse time (clear "unsupported …" error) — modulations OOK_RZ, OOK_DMC, OOK_PIWM_RAW,
//! OOK_PIWM_DC, OOK_MC_OSV1, PSK_DBPSK; keys reflect, decode_uart, decode_dm, decode_mc and
//! symbol_zero/one/sync. Accepted but ignored: priority, unique, countonly, tolerance (the slicers
//! use fixed mid-point thresholds). Each flex match reports one representative row (the repeated one
//! if `repeats>=` is set, else the first that fits), not every row; getter masks with a non-zero
//! value are read as a plain `{len}` extract; value maps must use spaces, not commas, between
//! entries. Add any of these when a real conf needs it.

use crate::decoders::Decoded;
use serde_json::{Map, Value};

/// Pulse coding; the OOK and FSK forms share a slicer because the front end demodulates both to the
/// same pulse train.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mod {
    Pwm,
    Ppm,
    Pcm,
    Mc,
}

/// Output format of a `get=` field.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fmt {
    Dec,
    Hex { width: usize, upper: bool },
}

#[derive(Debug, Clone, PartialEq)]
struct Getter {
    name: String,
    offset: usize,
    len: usize,
    fmt: Fmt,
    /// `value → label` map (`[0:OFF 1:ON]`); the first match wins.
    map: Vec<(u64, String)>,
}

impl Getter {
    fn render(&self, v: u64) -> Value {
        if let Some((_, s)) = self.map.iter().find(|(k, _)| *k == v) {
            return Value::String(s.clone());
        }
        match self.fmt {
            Fmt::Dec => Value::from(v),
            Fmt::Hex { width, upper: true } => Value::String(format!("{v:0width$X}")),
            Fmt::Hex { width, upper: false } => Value::String(format!("{v:0width$x}")),
        }
    }
    fn render_string(&self, v: u64) -> String {
        match self.render(v) {
            Value::String(s) => s,
            other => other.to_string(),
        }
    }
}

/// A parsed flex decoder.
#[derive(Debug, Clone, PartialEq)]
pub struct FlexSpec {
    /// Leaked to `'static` at parse time so a flex decode shares the built-in [`Decoded`] shape;
    /// conf files are loaded once per receiver, so this is a handful of process-lifetime strings.
    name: &'static str,
    modulation: Mod,
    short: u32,
    long: u32,
    sync: u32,
    reset: u32,
    gap: u32,
    /// 0 means unset.
    min_bits: usize,
    max_bits: usize,
    min_rows: usize,
    max_rows: usize,
    min_repeats: usize,
    invert: bool,
    /// Empty means unset.
    match_bits: Vec<bool>,
    preamble: Vec<bool>,
    getters: Vec<Getter>,
}

// ---------------------------------------------------------------------------------------------
// Parsing

fn parse_int(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16),
        None => s.parse(),
    };
    r.map_err(|_| format!("flex: bad number '{s}'"))
}

/// A bit row in rtl_433's syntax (`bitbuffer_parse`): an optional `{N}` bit count then hex nibbles
/// (`0x` ignored, spaces skipped), MSB first. `{N}` truncates to or zero-pads to N bits.
fn parse_bitrow(code: &str) -> Vec<bool> {
    let mut width: Option<usize> = None;
    let mut bits = Vec::new();
    let mut it = code.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            ' ' | '\t' => {}
            '{' => {
                let mut num = String::new();
                while let Some(&d) = it.peek() {
                    it.next();
                    if d == '}' {
                        break;
                    }
                    num.push(d);
                }
                width = num.trim().parse().ok();
            }
            '0' if matches!(it.peek(), Some('x' | 'X')) => {
                it.next();
            }
            _ => {
                if let Some(d) = c.to_digit(16) {
                    for i in (0..4).rev() {
                        bits.push((d >> i) & 1 == 1);
                    }
                }
            }
        }
    }
    if let Some(w) = width {
        bits.resize(w, false);
    }
    bits
}

/// `get=` value: colon-separated tokens in any order — `@offset`, `{len}`, `%format`, a `[k:v …]`
/// map, and the bare field name.
fn parse_getter(val: &str) -> Result<Getter, String> {
    let (mut name, mut offset, mut len, mut fmt, mut map) = (None, 0usize, 0usize, Fmt::Dec, Vec::new());
    let mut rest = val.to_string();
    // A value map holds spaces and colons, so lift it out before the colon split.
    if let (Some(a), Some(b)) = (rest.find('['), rest.find(']'))
        && a < b
    {
        for e in rest[a + 1..b].split_whitespace() {
            if let Some((k, v)) = e.split_once(':') {
                map.push((parse_int(k)?, v.trim().to_string()));
            }
        }
        rest.replace_range(a..=b, "");
    }
    for tok in rest.split(':') {
        let tok = tok.trim();
        let Some(first) = tok.chars().next() else { continue };
        if let Some(n) = tok.strip_prefix('@') {
            offset = parse_int(n)? as usize;
        } else if first == '{' || first.is_ascii_digit() {
            len = parse_bitrow(tok).len();
        } else if let Some(f) = tok.strip_prefix('%') {
            fmt = parse_fmt(f);
        } else {
            name = Some(tok.to_string());
        }
    }
    let name = name.ok_or("flex get= missing field name")?;
    if len == 0 {
        return Err(format!("flex get= '{name}' missing bit length"));
    }
    Ok(Getter { name, offset, len: len.min(64), fmt, map })
}

/// A printf-style conversion (`04x`, `x`, `X`, `d`): the `x`/`X` family is a hex string with the
/// given zero-pad width, everything else a decimal number.
fn parse_fmt(f: &str) -> Fmt {
    match f.find(['x', 'X']) {
        Some(pos) => {
            let width = f[..pos].chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0);
            Fmt::Hex { width, upper: f.as_bytes()[pos] == b'X' }
        }
        None => Fmt::Dec,
    }
}

fn parse_modulation(s: &str) -> Result<Mod, String> {
    Ok(match s.to_ascii_uppercase().as_str() {
        "OOK_PWM" | "FSK_PWM" => Mod::Pwm,
        "OOK_PPM" => Mod::Ppm,
        "OOK_PCM" | "FSK_PCM" => Mod::Pcm,
        "OOK_MC_ZEROBIT" | "FSK_MC_ZEROBIT" => Mod::Mc,
        other => return Err(format!("flex: unsupported modulation '{other}'")),
    })
}

/// Parse one flex spec (the part after `decoder`, with or without the surrounding `{ }`).
pub fn parse(spec: &str) -> Result<FlexSpec, String> {
    let mut s = spec.trim();
    if let Some(r) = s.strip_prefix("decoder").map(str::trim) {
        s = r;
    }
    s = s.trim();
    if let Some(inner) = s.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        s = inner;
    }

    let mut name = String::new();
    let (mut modulation, mut short, mut long, mut sync, mut reset, mut gap) = (None, 0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut min_bits, mut max_bits, mut min_rows, mut max_rows, mut min_repeats) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut invert, mut match_bits, mut preamble, mut getters) = (false, Vec::new(), Vec::new(), Vec::new());

    for tok in s.split(['\n', ',']) {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        let (key, val) = match tok.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (tok, ""),
        };
        let num = || val.trim().parse::<f64>().map(|x| x.round() as u32).map_err(|_| format!("flex: bad number for '{key}'"));
        let count = || val.trim().parse::<usize>().map_err(|_| format!("flex: bad count for '{key}'"));
        match key.to_ascii_lowercase().as_str() {
            "n" | "name" => name = val.to_string(),
            "m" | "modulation" => modulation = Some(parse_modulation(val)?),
            "s" | "short" => short = num()?,
            "l" | "long" => long = num()?,
            "y" | "sync" => sync = num()?,
            "r" | "reset" => reset = num()?,
            "g" | "gap" => gap = num()?,
            "t" | "tolerance" | "prio" | "priority" | "unique" | "countonly" => {}
            "bits>" => min_bits = count()?,
            "bits<" => max_bits = count()?,
            "bits" => {
                min_bits = count()?;
                max_bits = min_bits;
            }
            "rows>" => min_rows = count()?,
            "rows<" => max_rows = count()?,
            "rows" => {
                min_rows = count()?;
                max_rows = min_rows;
            }
            "repeats>" => min_repeats = count()?,
            "repeats<" => {} // max_repeats: not enforced upstream either
            "repeats" => min_repeats = count()?,
            "invert" => invert = val.is_empty() || val != "0",
            "match" => match_bits = parse_bitrow(val),
            "preamble" => preamble = parse_bitrow(val),
            "get" => getters.push(parse_getter(val)?),
            "reflect" | "decode_uart" | "decode_dm" | "decode_mc" | "symbol_zero" | "symbol_one" | "symbol_sync" => {
                return Err(format!("flex: unsupported key '{key}'"));
            }
            _ => return Err(format!("flex: unknown key '{key}'")),
        }
    }

    if name.is_empty() {
        return Err("flex: missing name".into());
    }
    let modulation = modulation.ok_or("flex: missing modulation")?;
    if short == 0 {
        return Err("flex: missing short width".into());
    }
    if long == 0 && modulation != Mod::Mc {
        return Err("flex: missing long width".into());
    }
    if reset == 0 {
        return Err("flex: missing reset limit".into());
    }
    // rtl_433: a bit/match constraint implies at least one repeat; match widens min_bits.
    min_bits = min_bits.max(match_bits.len());
    if min_bits > 0 {
        min_repeats = min_repeats.max(1);
    }

    Ok(FlexSpec {
        name: Box::leak(name.into_boxed_str()),
        modulation,
        short,
        long,
        sync,
        reset,
        gap,
        min_bits,
        max_bits,
        min_rows,
        max_rows,
        min_repeats,
        invert,
        match_bits,
        preamble,
        getters,
    })
}

/// Parse every `decoder` block of a conf file (braced, multi-line, or a one-line `-X` style spec).
/// `#` comment lines are dropped. Each block is parsed on its own so one bad block does not sink the
/// rest.
pub fn load_conf(text: &str) -> Vec<Result<FlexSpec, String>> {
    let cleaned: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = Vec::new();
    let mut rest = cleaned.as_str();
    while let Some(k) = rest.find("decoder") {
        let before_ok = k == 0 || rest.as_bytes()[k - 1].is_ascii_whitespace();
        let after = &rest[k + "decoder".len()..];
        if !before_ok || !after.starts_with([' ', '\t', '\n', '{']) {
            rest = after;
            continue;
        }
        let after = after.trim_start();
        if let Some(body) = after.strip_prefix('{') {
            // Match the closing brace by depth: `{N}` getter/match counts nest inside the block.
            let mut depth = 1;
            let end = body.char_indices().find_map(|(i, c)| {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(i)
            });
            match end {
                Some(end) => {
                    out.push(parse(&body[..end]));
                    rest = &body[end + 1..];
                }
                None => break,
            }
        } else {
            let end = after.find('\n').unwrap_or(after.len());
            out.push(parse(&after[..end]));
            rest = &after[end..];
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Decoding

impl FlexSpec {
    pub fn protocol(&self) -> &'static str {
        self.name
    }

    /// Slice `p` into bit rows by the modulation.
    fn slice(&self, p: &[u32]) -> Vec<Vec<bool>> {
        let gap = if self.gap > 0 { self.gap } else { self.reset };
        match self.modulation {
            Mod::Pwm => crate::weather::pwm(p, self.short, self.long, self.sync, gap),
            Mod::Ppm => crate::weather::ppm(p, self.short, self.long),
            Mod::Mc => crate::weather::mc_zerobit(p, self.short, self.reset),
            // PCM is NRZ at the bit period (long, else short); the `invert` key picks the polarity.
            Mod::Pcm => crate::tpms::line(p, if self.long > 0 { self.long } else { self.short } as f64, false)
                .into_iter()
                .collect(),
        }
    }

    /// Decode a burst, or `None` if it does not match the modulation, timing and constraints.
    pub fn decode(&self, p: &[u32]) -> Option<Decoded> {
        let mut rows = self.slice(p);
        if self.invert {
            for r in &mut rows {
                for b in r.iter_mut() {
                    *b = !*b;
                }
            }
        }
        if rows.len() < self.min_rows || (self.max_rows > 0 && rows.len() > self.max_rows) {
            return None;
        }
        let fits = |len: usize| len >= self.min_bits && (self.max_bits == 0 || len <= self.max_bits);
        let has = |r: &[bool], pat: &[bool]| !pat.is_empty() && r.windows(pat.len()).any(|w| w == pat);
        let cands: Vec<&Vec<bool>> = rows
            .iter()
            .filter(|r| fits(r.len()) && (self.match_bits.is_empty() || has(r, &self.match_bits)))
            .collect();

        // The repeated row if repeats>= asks for one, else the first candidate.
        let row = if self.min_repeats > 1 {
            *cands.iter().find(|r| cands.iter().filter(|x| x == r).count() >= self.min_repeats)?
        } else {
            *cands.first()?
        };

        let mut bits = row.clone();
        if !self.preamble.is_empty() {
            let at = bits.windows(self.preamble.len()).position(|w| w == self.preamble)?;
            bits.drain(..at + self.preamble.len());
        }

        let mut values = Map::new();
        let mut id = None;
        for g in &self.getters {
            let v = (0..g.len).fold(0u64, |a, i| (a << 1) | bits.get(g.offset + i).copied().unwrap_or(false) as u64);
            if g.name == "id" {
                id = Some(g.render_string(v));
            } else {
                values.insert(g.name.clone(), g.render(v));
            }
        }
        let mut d = Decoded::new(self.name, id.unwrap_or_else(|| "-".into()));
        d.values = values;
        Some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OOK PWM burst built to flex's convention: a 1 is a `short` mark, a 0 a `long` mark, with a
    /// small gap between and a long closing gap.
    fn pwm_burst(bits: &[bool], short: u32, long: u32) -> Vec<u32> {
        let mut p: Vec<u32> = bits.iter().flat_map(|&b| [if b { short } else { long }, 200]).collect();
        *p.last_mut().unwrap() = 20_000;
        p
    }

    fn bits_of(v: u64, n: usize) -> Vec<bool> {
        (0..n).rev().map(|i| (v >> i) & 1 == 1).collect()
    }

    /// Line bits (MSB first) → an FSK/NRZ pulse train at `us` per bit, first mark, long closing gap.
    fn nrz_burst(bits: &[bool], us: u32) -> Vec<u32> {
        let start = bits.iter().position(|&b| b).unwrap();
        let mut p: Vec<u32> = bits[start..]
            .chunk_by(|a, b| a == b)
            .map(|r| r.len() as u32 * us)
            .collect();
        if p.len() % 2 == 1 {
            p.push(20_000);
        }
        *p.last_mut().unwrap() = 20_000;
        p
    }

    #[test]
    fn parses_and_decodes_ook_pwm_with_getters() {
        let spec =
            "decoder {name=MyDev, modulation=OOK_PWM, short=400, long=800, reset=2000, bits>=24, get=@0:{8}:id, get=@8:{16}:value}";
        let s = parse(spec).unwrap();
        assert_eq!((s.protocol(), s.modulation, s.short, s.long), ("MyDev", Mod::Pwm, 400, 800));
        assert_eq!(s.min_bits, 24);

        let mut bits = bits_of(0xA3, 8);
        bits.extend(bits_of(0x1234, 16));
        let d = s.decode(&pwm_burst(&bits, 400, 800)).unwrap();
        assert_eq!(d.protocol, "MyDev");
        assert_eq!(d.id, "163"); // 0xA3, decimal (no format on the id getter)
        assert_eq!(d.values["value"], Value::from(0x1234u64));

        // Too few bits: rejected.
        assert!(s.decode(&pwm_burst(&bits[..16], 400, 800)).is_none());
    }

    #[test]
    fn hex_format_and_value_map() {
        let s = parse("n=d,m=OOK_PWM,s=400,l=800,r=2000,bits=12,get=code:@0:{8}:%04x,get=state:@8:{1}:[0:off 1:on]").unwrap();
        let mut bits = bits_of(0x2F, 8);
        bits.push(true);
        bits.extend([false, false, false]);
        let d = s.decode(&pwm_burst(&bits, 400, 800)).unwrap();
        assert_eq!(d.values["code"], Value::String("002f".into())); // %04x is lowercase
        assert_eq!(d.values["state"], Value::String("on".into()));
    }

    #[test]
    fn preamble_aligns_and_match_gates() {
        // CAME-style: a leading 1 (short) sync pulse as a 1-bit preamble, then a 12-bit code.
        let s = parse("name=came,modulation=OOK_PWM,short=320,long=640,reset=10000,bits=13,gap=830,preamble={1}8,get=@0:{12}:code").unwrap();
        let mut bits = vec![true]; // preamble bit
        bits.extend(bits_of(0x5A5, 12));
        let d = s.decode(&pwm_burst(&bits, 320, 640)).unwrap();
        assert_eq!(d.values["code"], Value::from(0x5A5u64));

        // match={2}8 is bits "10"; a code that never shows "1 then 0" is rejected.
        let m = parse("n=x,m=OOK_PWM,s=320,l=640,r=10000,bits=13,gap=830,match={2}8,get=@0:{13}:code").unwrap();
        assert!(m.decode(&pwm_burst(&bits_of(0, 13), 320, 640)).is_none());
        assert!(m.decode(&pwm_burst(&bits_of(0x1555, 13), 320, 640)).is_some());
    }

    #[test]
    fn fsk_pcm_with_preamble() {
        let s = parse("n=fskdev,m=FSK_PCM,s=100,l=100,r=5000,bits>=16,preamble={16}aa2d,get=@0:{16}:value").unwrap();
        assert_eq!(s.modulation, Mod::Pcm);
        // Line bits: 0xAA2D sync then the 16-bit value, at 100 µs a bit.
        let mut bits = bits_of(0xAA2D, 16);
        bits.extend(bits_of(0xBEEF, 16));
        bits.extend([false, false]); // a little trailing zero so the last mark ends
        let d = s.decode(&nrz_burst(&bits, 100)).unwrap();
        assert_eq!(d.values["value"], Value::from(0xBEEFu64));
    }

    #[test]
    fn invert_flips_bits() {
        let s = parse("n=d,m=OOK_PWM,s=400,l=800,r=2000,bits=8,invert,get=@0:{8}:v").unwrap();
        let d = s.decode(&pwm_burst(&bits_of(0xA5, 8), 400, 800)).unwrap();
        assert_eq!(d.values["v"], Value::from(0x5Au64));
    }

    #[test]
    fn loads_a_multi_decoder_conf() {
        let conf = "\
# My devices
decoder {
    name=DevOne,
    modulation=OOK_PWM,
    short=300,
    long=930,
    reset=11000,
    gap=1500,
    bits=25,
    repeats>=4,
    get=@0:{20}:id,
}

# a second one, FSK
decoder {
    name=DevTwo,
    modulation=FSK_PCM,
    short=104,
    long=104,
    reset=5000,
    bits>=32,
    get=@0:{32}:payload
}
";
        let specs: Vec<FlexSpec> = load_conf(conf).into_iter().map(Result::unwrap).collect();
        assert_eq!(specs.len(), 2);
        assert_eq!((specs[0].protocol(), specs[0].modulation), ("DevOne", Mod::Pwm));
        assert_eq!((specs[1].protocol(), specs[1].modulation), ("DevTwo", Mod::Pcm));
        assert_eq!(specs[0].min_repeats, 4);
        assert_eq!(specs[0].getters[0].len, 20);
    }

    #[test]
    fn unsupported_and_malformed_specs_are_errors() {
        assert!(parse("n=d,m=OOK_DMC,s=400,l=800,r=2000").unwrap_err().contains("unsupported modulation"));
        assert!(parse("n=d,m=OOK_PWM,s=400,l=800,r=2000,reflect").unwrap_err().contains("unsupported key"));
        assert!(parse("n=d,m=OOK_PWM,s=400,l=800,r=2000,symbol_zero=5").is_err());
        assert!(parse("n=d,m=OOK_PWM,s=400,l=800,r=2000,wat=1").unwrap_err().contains("unknown key"));
        assert!(parse("m=OOK_PWM,s=400,l=800,r=2000").unwrap_err().contains("missing name"));
        assert!(parse("n=d,m=OOK_PWM,s=400,r=2000").unwrap_err().contains("long"));
        assert!(parse("n=d,m=OOK_PWM,s=400,l=800").unwrap_err().contains("reset"));
    }
}
