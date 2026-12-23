//! Service and Programme Information (SPI, the programme guide): TS 102 818 schedules in the
//! binary encoding of TS 102 371, carried as MOT directory files (content type 7, subtype 1).
//! Gives each service's programmes (name, start, duration, description) for a now/next view.
//!
//! Ported from SDRangel `modemdr/spi.cpp` (GPL-3.0-or-later, © Jon Beniston, M7RCE).
// shortcut: programme information (PI) only; service information (SI: station names, logos)
// and genres are skipped.

use crate::mot::File;
use std::collections::BTreeMap;

const CDATA: u8 = 0x01;
const EPG: u8 = 0x02;
const TOKEN_TABLE: u8 = 0x04;
const SHORT_NAME: u8 = 0x10;
const MEDIUM_NAME: u8 = 0x11;
const LONG_NAME: u8 = 0x12;
const MEDIA_DESCRIPTION: u8 = 0x13;
const LOCATION: u8 = 0x19;
const SHORT_DESCRIPTION: u8 = 0x1A;
const LONG_DESCRIPTION: u8 = 0x1B;
const PROGRAMME: u8 = 0x1C;
const SCHEDULE: u8 = 0x21;
const SCOPE: u8 = 0x24;
const SERVICE_SCOPE: u8 = 0x25;
const TIME: u8 = 0x2C;
const BEARER: u8 = 0x2D;
/// MOT parameter ScopeId: the service a PI object is for (TS 102 371 table 10).
const SCOPE_ID: u8 = 0x27;
/// Limits for untrusted objects.
const MAX_DEPTH: usize = 16;
const MAX_PROGRAMMES: usize = 512;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Programme {
    pub name: String,
    pub description: String,
    /// UTC, seconds since 1970.
    pub start: i64,
    pub duration: i64,
}

#[derive(Default)]
struct Element {
    tag: u8,
    attrs: BTreeMap<u8, Vec<u8>>,
    cdata: String,
    children: Vec<Element>,
}

impl Element {
    fn child(&self, tag: u8) -> impl Iterator<Item = &Element> {
        self.children.iter().filter(move |c| c.tag == tag)
    }

    fn int(&self, tag: u8) -> Option<i64> {
        let v = self.attrs.get(&tag).filter(|v| !v.is_empty() && v.len() <= 4)?;
        Some(v.iter().fold(0, |a, &b| (a << 8) | b as i64))
    }
}

/// One tag, length and value (§5.2): the length is 8 bits, or 0xFE and 16, or 0xFF and 24.
fn tlv<'a>(d: &'a [u8], i: &mut usize) -> Option<(u8, &'a [u8])> {
    let (tag, l) = (*d.get(*i)?, *d.get(*i + 1)?);
    *i += 2;
    let n = match l {
        0xFE => 2,
        0xFF => 3,
        _ => 0,
    };
    let len = if n == 0 {
        l as usize
    } else {
        let b = d.get(*i..*i + n)?;
        *i += n;
        b.iter().fold(0, |a, &x| (a << 8) | x as usize)
    };
    let v = d.get(*i..*i + len)?;
    *i += len;
    Some((tag, v))
}

/// String data: UTF-8 with tokens (§5.5) for bytes 0x01–0x13 other than tab, LF and CR.
fn expand(d: &[u8], tokens: &[Vec<u8>; 20]) -> String {
    let mut out = Vec::new();
    for &c in d {
        match c {
            0 => {}
            0x01..=0x13 if !matches!(c, 0x09 | 0x0A | 0x0D) => out.extend(&tokens[c as usize]),
            c => out.push(c),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn content(d: &[u8], e: &mut Element, tokens: &mut [Vec<u8>; 20], depth: usize) -> Option<()> {
    let mut i = 0;
    while i < d.len() {
        let (tag, v) = tlv(d, &mut i)?;
        match tag {
            CDATA => e.cdata += &expand(v, tokens),
            TOKEN_TABLE if depth == 0 => {
                let mut p = 0;
                while p + 2 <= v.len() {
                    let (t, n) = (v[p] as usize, v[p + 1] as usize);
                    let s = v.get(p + 2..p + 2 + n)?;
                    if t < tokens.len() {
                        tokens[t] = s.to_vec();
                    }
                    p += 2 + n;
                }
            }
            0x80.. => {
                e.attrs.insert(tag, v.to_vec());
            }
            0x10..=0x7E if depth < MAX_DEPTH => {
                let mut c = Element { tag, ..Default::default() };
                content(v, &mut c, tokens, depth + 1)?;
                e.children.push(c);
            }
            _ => {}
        }
    }
    Some(())
}

fn parse(d: &[u8]) -> Option<Element> {
    let mut i = 0;
    let (tag, v) = tlv(d, &mut i)?;
    let mut e = Element { tag, ..Default::default() };
    content(v, &mut e, &mut Default::default(), 0)?;
    Some(e)
}

/// A service's binary id (§5.4.5.1): flags (Ens, long SId, SCIdS), then ECC and EId if Ens, then the SId.
fn bearer_sid(id: &[u8]) -> Option<u32> {
    let f = *id.first()?;
    let at = if f & 0x40 != 0 { 4 } else { 1 };
    let n = if f & 0x10 != 0 { 4 } else { 2 };
    Some(id.get(at..at + n)?.iter().fold(0, |a, &b| (a << 8) | b as u32))
}

/// A time point (§5.4.5.2): MJD, flags, hours and minutes, seconds in the long form. UTC seconds.
pub(crate) fn time(t: &[u8]) -> Option<i64> {
    let v = u32::from_be_bytes(t.get(..4)?.try_into().ok()?);
    let mjd = ((v >> 14) & 0x1_FFFF) as i64;
    let (h, m) = (((v >> 6) & 31) as i64, (v & 63) as i64);
    let s = if v & 0x800 != 0 { t.get(4).map_or(0, |b| (b >> 2) as i64) } else { 0 };
    (h < 24 && m < 60 && s < 60).then_some((mjd - 40_587) * 86_400 + h * 3600 + m * 60 + s)
}

/// Medium name, else long, else short; a medium name cut short with "~" gives way to the long one.
fn names(e: &Element) -> (String, String) {
    let get = |tag| e.child(tag).next().map(|c| c.cdata.trim().to_string()).unwrap_or_default();
    let (short, medium, long) = (get(SHORT_NAME), get(MEDIUM_NAME), get(LONG_NAME));
    let name = if !medium.is_empty() && !(medium.ends_with('~') && !long.is_empty()) {
        medium
    } else if !long.is_empty() {
        long
    } else {
        short
    };
    let desc = |tag| {
        e.child(MEDIA_DESCRIPTION)
            .flat_map(|m| m.child(tag))
            .map(|c| c.cdata.trim().to_string())
            .next()
            .unwrap_or_default()
    };
    let long_desc = desc(LONG_DESCRIPTION);
    (name, if long_desc.is_empty() { desc(SHORT_DESCRIPTION) } else { long_desc })
}

/// Adds one PI object's programmes to `out` (by SId). `scope` is the object's ScopeId service.
fn programme_info(d: &[u8], scope: Option<u32>, out: &mut BTreeMap<u32, Vec<Programme>>) -> Option<()> {
    let root = parse(d).filter(|r| r.tag == EPG)?;
    for sched in root.child(SCHEDULE) {
        let sched_sid = sched
            .child(SCOPE)
            .flat_map(|s| s.child(SERVICE_SCOPE))
            .find_map(|s| bearer_sid(s.attrs.get(&0x80)?))
            .or(scope);
        for p in sched.child(PROGRAMME) {
            let loc = p.child(LOCATION);
            let mut sid = sched_sid;
            let mut when = None;
            for l in loc {
                if when.is_none() {
                    when = l.child(TIME).find_map(|t| Some((time(t.attrs.get(&0x80)?)?, t.int(0x81).unwrap_or(0))));
                }
                if let Some(s) = l.child(BEARER).find_map(|b| bearer_sid(b.attrs.get(&0x80)?)) {
                    sid = Some(s);
                }
            }
            let (Some(sid), Some((start, duration))) = (sid, when) else { continue };
            let (name, description) = names(p);
            let list = out.entry(sid).or_default();
            let prog = Programme { name, description, start, duration };
            if let Some(q) = list.iter_mut().find(|q| q.start == start) {
                *q = prog;
            } else if list.len() < MAX_PROGRAMMES {
                list.push(prog);
            }
        }
    }
    Some(())
}

/// The schedules in a set of MOT directory files, by SId, each in start order.
pub fn schedules(files: &BTreeMap<String, File>) -> BTreeMap<u32, Vec<Programme>> {
    let mut out = BTreeMap::new();
    for f in files.values().filter(|f| f.content == (7, 1)) {
        let scope = f.params.get(&SCOPE_ID).and_then(|v| bearer_sid(v));
        programme_info(&f.data, scope, &mut out);
    }
    for l in out.values_mut() {
        l.sort_by_key(|p| p.start);
    }
    out
}

/// The programme on at `t` and the one after it.
pub fn now_next(list: &[Programme], t: i64) -> (Option<&Programme>, Option<&Programme>) {
    let now = list.iter().find(|p| p.start <= t && t < p.start + p.duration);
    let after = now.map_or(t, |p| p.start + p.duration - 1);
    (now, list.iter().find(|p| p.start > after))
}

/// A PI object for one service (2-byte SId) with programmes (name, start, duration): the binary
/// encoding with a token for the repeated text, for tests and the demo.
pub fn build_pi(sid: u16, programmes: &[(&str, i64, u16)]) -> Vec<u8> {
    fn el(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![tag];
        if body.len() < 0xFE {
            v.push(body.len() as u8);
        } else {
            v.push(0xFE);
            v.extend((body.len() as u16).to_be_bytes());
        }
        v.extend(body);
        v
    }
    let mut sched = el(SCOPE, &el(SERVICE_SCOPE, &el(0x80, &[0x00, (sid >> 8) as u8, sid as u8])));
    for &(name, start, dur) in programmes {
        let mjd = (start.div_euclid(86_400) + 40_587) as u32;
        let s = start.rem_euclid(86_400) as u32;
        let t = (mjd << 14) | ((s / 3600) << 6) | (s / 60 % 60);
        let when = [el(0x80, &t.to_be_bytes()), el(0x81, &dur.to_be_bytes())].concat();
        // "RustSDR " is token 1.
        let text: Vec<u8> = name.replacen("RustSDR ", "\x01", 1).into_bytes();
        let prog = [el(MEDIUM_NAME, &el(CDATA, &text)), el(LOCATION, &el(TIME, &when))].concat();
        sched.extend(el(PROGRAMME, &prog));
    }
    let tokens = el(TOKEN_TABLE, &[&[1u8, 8][..], b"RustSDR "].concat());
    el(EPG, &[tokens, el(SCHEDULE, &sched)].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PI object by hand from TS 102 371 §5 and annex D: a token table, one schedule scoped to
    /// SId D201 with two programmes (one with a long length field), and the now/next choice.
    #[test]
    fn programme_information_now_next() {
        let start = 1_677_328_200; // 12:30 UTC, MJD 60000
        let pi = build_pi(0xD201, &[("RustSDR Morning", start, 1800), ("News", start + 1800, 600)]);
        assert_eq!(&pi[..2], &[0x02, pi.len() as u8 - 2]);
        assert_eq!(&pi[2..14], &[0x04, 10, 1, 8, b'R', b'u', b's', b't', b'S', b'D', b'R', b' ']);
        let file = File { tid: 1, content: (7, 1), params: BTreeMap::new(), data: pi };
        let files = BTreeMap::from([("pi.bin".to_string(), file)]);
        let s = schedules(&files);
        let l = &s[&0xD201];
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].name.as_str(), l[0].start, l[0].duration), ("RustSDR Morning", start, 1800));
        let (now, next) = now_next(l, start + 60);
        assert_eq!((now.unwrap().name.as_str(), next.unwrap().name.as_str()), ("RustSDR Morning", "News"));
        let (now, next) = now_next(l, start - 60);
        assert_eq!((now, next.map(|p| p.name.as_str())), (None, Some("RustSDR Morning")));
        // 16-bit length fields, long-form time with seconds, and a long description.
        let el16 = |tag: u8, body: &[u8]| [&[tag, 0xFE][..], &(body.len() as u16).to_be_bytes(), body].concat();
        let mut t = vec![0x80, 0x05];
        t.extend(((60000u32 << 14) | 0x800 | (12 << 6) | 30).to_be_bytes());
        t.extend([30 << 2, 0x81, 0x02, 0x00, 0x3C]);
        let desc = el16(0x13, &el16(0x1B, &el16(0x01, &[b'x'; 255])));
        let prog = el16(0x1C, &[el16(0x19, &el16(0x2C, &t)), desc].concat());
        let epg = el16(0x02, &el16(0x21, &prog));
        let mut out = BTreeMap::new();
        programme_info(&epg, Some(0xD202), &mut out).unwrap();
        let p = &out[&0xD202][0];
        assert_eq!((p.start, p.duration, p.description.len()), (start + 30, 60, 255));
        assert!(parse(&epg[..epg.len() - 1]).is_none(), "a cut object is rejected");
    }
}
