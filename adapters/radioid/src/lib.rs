//! RadioID.net's public amateur lists: DMR IDs (`user.csv`), NXDN IDs (`nxdn.csv`) and DMR
//! repeaters (`rptrs.json`). They are downloaded only when the user asks ([`download`], with
//! a conditional GET so an unchanged list is not fetched again) into `<config>/radioid/`, and read
//! offline: [`Names`] looks radio IDs up in a compact sorted [`Index`]; [`repeaters`] lists the
//! repeaters. Everything read from the files is untrusted: bad rows are skipped, fields capped.
#![cfg(not(target_arch = "wasm32"))]

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The lists: file name and what it holds.
pub const LISTS: [(&str, &str); 3] = [
    ("user.csv", "DMR IDs"),
    ("nxdn.csv", "NXDN IDs"),
    ("rptrs.json", "DMR repeaters"),
];

/// Credit to show wherever the data is used.
pub const CREDIT: &str = "Data: RadioID.net";

/// Longest text kept from any field.
const FIELD_MAX: usize = 40;
/// A list larger than this is refused (the biggest is ~17 MB).
const FILE_MAX: u64 = 200 << 20;

pub fn dir(config: &Path) -> PathBuf {
    config.join("radioid")
}

pub fn url(file: &str) -> String {
    format!("https://radioid.net/static/{file}")
}

/// What the server said about the copy on disk, kept next to it as `<file>.meta`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

fn meta_path(path: &Path) -> PathBuf {
    path.with_extension(format!(
        "{}.meta",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ))
}

/// The ETag and Last-Modified of a downloaded list, if it is there.
pub fn meta(config: &Path, file: &str) -> Option<Meta> {
    read_meta(&dir(config).join(file))
}

fn read_meta(path: &Path) -> Option<Meta> {
    path.exists().then_some(())?;
    let v: Value = std::fs::read(meta_path(path))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let s = |k: &str| v[k].as_str().map(|s| cap(s, 64));
    Some(Meta {
        etag: s("etag"),
        last_modified: s("last_modified"),
    })
}

/// Request headers for an update of a copy described by `m`: the server answers 304 when the
/// list has not changed.
pub fn conditional_headers(m: Option<&Meta>) -> Vec<(&'static str, String)> {
    let m = m.cloned().unwrap_or_default();
    (m.etag.map(|e| ("If-None-Match", e)).into_iter())
        .chain(m.last_modified.map(|d| ("If-Modified-Since", d)))
        .collect()
}

#[derive(Debug, PartialEq)]
pub enum Fetched {
    /// A new copy of this many bytes.
    Updated(u64),
    /// The server says ours is current (304).
    Unchanged,
}

/// Downloads `file` (one of [`LISTS`]) into `<config>/radioid/`, or checks that ours is current.
/// Blocking; `progress(done, total)` as bytes arrive (total 0 when unknown); `cancel` returning
/// true stops it.
pub fn download(
    config: &Path,
    file: &str,
    progress: impl FnMut(u64, u64),
    cancel: impl Fn() -> bool,
) -> Result<Fetched, String> {
    std::fs::create_dir_all(dir(config)).map_err(|e| format!("{}: {e}", dir(config).display()))?;
    fetch(&url(file), &dir(config).join(file), progress, cancel)
}

/// [`download`] from any URL into `dest`, writing `.part` first and renaming when complete.
pub fn fetch(
    url: &str,
    dest: &Path,
    mut progress: impl FnMut(u64, u64),
    cancel: impl Fn() -> bool,
) -> Result<Fetched, String> {
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("list");
    let client = reqwest::blocking::Client::builder()
        .user_agent("RustSDR")
        .connect_timeout(std::time::Duration::from_secs(30))
        // Blocking clients apply this to each wait (headers, every read), not the whole download.
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.get(url);
    for (k, v) in conditional_headers(read_meta(dest).as_ref()) {
        req = req.header(k, v);
    }
    let mut resp = req
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("download {name}: {e}"))?;
    if resp.status().as_u16() == 304 {
        return Ok(Fetched::Unchanged);
    }
    let header = |k: &str| {
        resp.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .map(|s| cap(s, 64))
    };
    let new = json!({ "etag": header("etag"), "last_modified": header("last-modified") });
    let total = resp.content_length().unwrap_or(0);
    if total > FILE_MAX {
        return Err(format!(
            "download {name}: {total} bytes is more than a list should be"
        ));
    }
    let part = dest.with_extension("part");
    let mut f = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    let (mut buf, mut done) = (vec![0u8; 1 << 16], 0u64);
    loop {
        if cancel() {
            _ = std::fs::remove_file(&part);
            return Err("cancelled".into());
        }
        let n = resp
            .read(&mut buf)
            .map_err(|e| format!("download {name}: {e}"))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > FILE_MAX {
            _ = std::fs::remove_file(&part);
            return Err(format!("download {name}: larger than a list should be"));
        }
        f.write_all(&buf[..n])
            .map_err(|e| format!("{}: {e}", part.display()))?;
        progress(done, total);
    }
    f.flush().map_err(|e| e.to_string())?;
    if total > 0 && done != total {
        _ = std::fs::remove_file(&part);
        return Err(format!(
            "download {name}: got {done} of {total} bytes; try again"
        ));
    }
    std::fs::rename(&part, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    std::fs::write(meta_path(dest), new.to_string())
        .map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(Fetched::Updated(done))
}

/// At most `n` characters of `s`, without control characters, trimmed.
fn cap(s: &str, n: usize) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(n)
        .collect::<String>()
        .trim()
        .to_string()
}

/// One CSV line's fields: commas separate, double quotes may wrap a field (`""` inside is `"`).
fn csv_fields(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// A radio ID's entry: callsign, first name, city, country.
#[derive(Debug, PartialEq)]
pub struct Person<'a> {
    pub callsign: &'a str,
    pub first_name: &'a str,
    pub city: &'a str,
    pub country: &'a str,
}

impl Person<'_> {
    /// "OZ1ABC Lars": what a call shows.
    pub fn label(&self) -> String {
        format!("{} {}", self.callsign, self.first_name)
            .trim()
            .to_string()
    }
}

/// Radio ID → person, sorted by ID: one string with the fields and 12 bytes per row, so the
/// ~300 000 DMR IDs take about 15 MB and a look-up is a binary search.
#[derive(Default)]
pub struct Index {
    /// (id, start, end) into `text`.
    rows: Vec<(u32, u32, u32)>,
    text: String,
}

const SEP: char = '\u{1f}';

impl Index {
    /// From a RadioID CSV (`RADIO_ID,CALLSIGN,FIRST_NAME,LAST_NAME,CITY,STATE,COUNTRY`). The
    /// header and rows without a numeric ID or a callsign are skipped.
    pub fn parse_csv(text: &str) -> Self {
        let mut ix = Index::default();
        for line in text.lines() {
            let f = csv_fields(line);
            let Some(id) = f.first().and_then(|s| s.trim().parse::<u32>().ok()) else {
                continue;
            };
            let get = |i: usize| {
                f.get(i)
                    .map_or(String::new(), |s| cap(s, FIELD_MAX).replace(SEP, ""))
            };
            let call = get(1);
            if call.is_empty() || ix.text.len() > u32::MAX as usize - 1024 {
                continue;
            }
            let start = ix.text.len() as u32;
            for (k, s) in [call, get(2), get(4), get(6)].iter().enumerate() {
                if k > 0 {
                    ix.text.push(SEP);
                }
                ix.text.push_str(s);
            }
            ix.rows.push((id, start, ix.text.len() as u32));
        }
        ix.rows.sort_unstable_by_key(|r| r.0);
        ix.rows.dedup_by_key(|r| r.0);
        ix
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, id: u32) -> Option<Person<'_>> {
        let i = self.rows.binary_search_by_key(&id, |r| r.0).ok()?;
        let (_, a, b) = self.rows[i];
        let mut f = self.text[a as usize..b as usize].split(SEP);
        let mut next = || f.next().unwrap_or("");
        Some(Person {
            callsign: next(),
            first_name: next(),
            city: next(),
            country: next(),
        })
    }
}

/// The ID lists of `<config>/radioid/`, each read and indexed on first use.
pub struct Names {
    dir: PathBuf,
    dmr: OnceLock<Index>,
    nxdn: OnceLock<Index>,
}

impl Names {
    pub fn new(config: &Path) -> Self {
        Self {
            dir: dir(config),
            dmr: OnceLock::new(),
            nxdn: OnceLock::new(),
        }
    }

    fn list(&self, protocol: &str) -> Option<(&OnceLock<Index>, &'static str)> {
        match protocol {
            "DMR" => Some((&self.dmr, "user.csv")),
            p if p.starts_with("NXDN") => Some((&self.nxdn, "nxdn.csv")),
            _ => None,
        }
    }

    /// The person with this radio ID (DMR: user.csv; NXDN: nxdn.csv). The first call for a
    /// protocol reads its list (a fraction of a second; nothing if it is not downloaded).
    pub fn get(&self, protocol: &str, id: u32) -> Option<Person<'_>> {
        let (cell, file) = self.list(protocol)?;
        cell.get_or_init(|| {
            std::fs::read(self.dir.join(file))
                .map(|b| Index::parse_csv(&String::from_utf8_lossy(&b)))
                .unwrap_or_default()
        })
        .get(id)
    }

    /// [`Names::get`] without reading a list that is not loaded yet.
    pub fn peek(&self, protocol: &str, id: u32) -> Option<Person<'_>> {
        self.list(protocol)?.0.get()?.get(id)
    }

    /// Reads both lists now (on a background thread, so later look-ups do not wait).
    pub fn load(&self) {
        self.get("DMR", 0);
        self.get("NXDN", 0);
    }
}

/// A DMR repeater from rptrs.json.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeater {
    pub callsign: String,
    pub city: String,
    pub country: String,
    /// Output (what you receive).
    pub freq_hz: f64,
    /// Input offset as listed, e.g. "-7.600" (MHz).
    pub offset: String,
    pub color_code: u8,
    /// Network it links to (BrandMeister, DMR+, …).
    pub network: String,
}

/// Repeaters from rptrs.json (`{"rptrs":[{callsign, city, country, frequency, offset,
/// color_code, ipsc_network, …}]}`); entries without a callsign or a usable frequency are
/// skipped.
pub fn parse_repeaters(text: &str) -> Vec<Repeater> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    let s = |r: &Value, k: &str| match &r[k] {
        Value::String(s) => cap(s, FIELD_MAX),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let mut out: Vec<Repeater> = (v["rptrs"].as_array().into_iter().flatten())
        .filter_map(|r| {
            let mhz: f64 = s(r, "frequency").parse().ok()?;
            let cc = s(r, "color_code").parse::<u8>().ok().filter(|c| *c <= 15)?;
            Some(Repeater {
                callsign: Some(s(r, "callsign")).filter(|c| !c.is_empty())?,
                city: s(r, "city"),
                country: s(r, "country"),
                freq_hz: (1.0..=10_000.0).contains(&mhz).then_some(mhz * 1e6)?,
                offset: s(r, "offset"),
                color_code: cc,
                network: s(r, "ipsc_network"),
            })
        })
        .collect();
    out.sort_by(|a, b| (&a.country, &a.callsign).cmp(&(&b.country, &b.callsign)));
    out
}

/// The downloaded repeater list (empty when it is not there).
pub fn repeaters(config: &Path) -> Vec<Repeater> {
    std::fs::read(dir(config).join("rptrs.json"))
        .map(|b| parse_repeaters(&String::from_utf8_lossy(&b)))
        .unwrap_or_default()
}

/// Adds `from_name` / `to_name` to a DMR or NXDN `digital` event: `name(protocol, group, id)`
/// gives the user's alias or the RadioID callsign and first name. Nothing else about a person
/// is added.
pub fn annotate(p: &mut Value, name: impl Fn(&str, bool, u32) -> Option<String>) {
    let proto = p["protocol"].as_str().unwrap_or("").to_string();
    if proto != "DMR" && !proto.starts_with("NXDN") {
        return;
    }
    let id = |k: &str| {
        p[k].as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0)
    };
    let from = id("src").and_then(|s| name(&proto, false, s));
    let to = id("dst").and_then(|d| name(&proto, p["call"] == "group", d));
    if let Some(f) = from {
        p["from_name"] = f.into();
    }
    if let Some(t) = to {
        p["to_name"] = t.into();
    }
}

/// The RadioID name of a radio (never a talkgroup) for [`annotate`].
pub fn radio_name(names: &Names, protocol: &str, group: bool, id: u32) -> Option<String> {
    (!group)
        .then(|| names.get(protocol, id).map(|p| p.label()))
        .flatten()
}

#[cfg(test)]
mod tests;
