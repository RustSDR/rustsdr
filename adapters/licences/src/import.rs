//! Turns downloaded register files into index lines (see `docs/specs/licences.md` for the
//! formats and which fields are kept). Street addresses, phone numbers, e-mail and contact
//! persons are never read into the index.

use crate::Format;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Where the parsers put index lines.
pub(crate) trait Rows {
    fn push(&mut self, row: String);
}

impl Rows for Vec<String> {
    fn push(&mut self, row: String) {
        Vec::push(self, row);
    }
}

/// Index lines sorted and deduplicated on disk: runs of up to `limit` bytes are sorted in memory
/// and written next to the index, then merged into it, so a large register (the US land mobile
/// file, about 1 GB of lines) never sits in memory whole. Its run files go when it is dropped.
pub(crate) struct Sorter {
    dir: PathBuf,
    run: Vec<String>,
    bytes: usize,
    limit: usize,
    spills: Vec<PathBuf>,
    error: Option<io::Error>,
}

/// Bytes of lines sorted in memory at a time.
const RUN_BYTES: usize = 64 << 20;

impl Rows for Sorter {
    fn push(&mut self, row: String) {
        self.bytes += row.len();
        self.run.push(row);
        if self.bytes >= self.limit && self.error.is_none() {
            self.error = self.spill().err();
        }
    }
}

impl Sorter {
    pub(crate) fn new(dir: &Path, limit: usize) -> Self {
        Self { dir: dir.into(), run: Vec::new(), bytes: 0, limit, spills: Vec::new(), error: None }
    }

    fn sorted_run(&mut self) -> Vec<String> {
        let mut run = std::mem::take(&mut self.run);
        self.bytes = 0;
        run.sort_unstable();
        run.dedup();
        run
    }

    fn spill(&mut self) -> io::Result<()> {
        let path = self.dir.join(format!("sort-{}.part", self.spills.len()));
        self.spills.push(path.clone());
        let mut w = BufWriter::new(File::create(&path)?);
        for line in self.sorted_run() {
            w.write_all(line.as_bytes())?;
        }
        w.flush()
    }

    /// Writes every line, sorted and without duplicates, to `to`; the number of lines.
    pub(crate) fn finish(mut self, to: &Path) -> io::Result<usize> {
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        let mut w = BufWriter::new(File::create(to)?);
        let mut n = 0;
        if self.spills.is_empty() {
            for line in self.sorted_run() {
                w.write_all(line.as_bytes())?;
                n += 1;
            }
            w.flush()?;
            return Ok(n);
        }
        self.spill()?;
        let mut runs = self.spills.iter().map(|p| File::open(p).map(BufReader::new)).collect::<io::Result<Vec<_>>>()?;
        let next = |r: &mut BufReader<File>| -> io::Result<Option<String>> {
            let mut line = String::new();
            Ok((r.read_line(&mut line)? > 0).then_some(line))
        };
        let mut heap = BinaryHeap::new();
        for (i, r) in runs.iter_mut().enumerate() {
            if let Some(l) = next(r)? {
                heap.push(Reverse((l, i)));
            }
        }
        let mut last = String::new();
        while let Some(Reverse((line, i))) = heap.pop() {
            if line != last {
                w.write_all(line.as_bytes())?;
                n += 1;
                last = line;
            }
            if let Some(l) = next(&mut runs[i])? {
                heap.push(Reverse((l, i)));
            }
        }
        w.flush()?;
        Ok(n)
    }
}

impl Drop for Sorter {
    fn drop(&mut self) {
        for p in &self.spills {
            _ = std::fs::remove_file(p);
        }
    }
}

/// Imports one downloaded file into the index `to` (lines sorted by frequency, duplicates
/// removed, run files in `to`'s folder meanwhile); the number of lines.
pub(crate) fn import(path: &Path, format: Format, to: &Path) -> io::Result<usize> {
    let mut out = Sorter::new(to.parent().unwrap_or(Path::new(".")), RUN_BYTES);
    match format {
        Format::Uls => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).map_err(io::Error::other)?;
            let mut uls = Uls::default();
            uls.hd(member(&mut zip, "HD.dat")?)?;
            uls.en(member(&mut zip, "EN.dat")?)?;
            uls.lo(member(&mut zip, "LO.dat")?)?;
            uls.fr(member(&mut zip, "FR.dat")?, &mut out)?;
        }
        Format::Tafl => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).map_err(io::Error::other)?;
            let csv = zip
                .file_names()
                .filter_map(Result::ok)
                .find(|n| n.to_ascii_lowercase().ends_with(".csv"))
                .map(|n| n.into_owned())
                .ok_or_else(|| io::Error::other("no CSV in the zip"))?;
            tafl(BufReader::new(zip.by_name(&csv).map_err(io::Error::other)?), &mut out)?;
        }
        Format::Traficom(service) => traficom(BufReader::new(File::open(path)?), service, &mut out)?,
    }
    out.finish(to)
}

fn member<'a>(zip: &'a mut zip::ZipArchive<File>, name: &str) -> io::Result<impl BufRead + 'a> {
    zip.by_name(name).map(BufReader::new).map_err(|e| io::Error::other(format!("{name}: {e}")))
}

/// One index line. The frequency is zero-padded so the text sort is the numeric sort.
#[allow(clippy::too_many_arguments)]
pub(crate) fn row(
    freq_hz: u64,
    bw_hz: Option<u64>,
    licensee: &str,
    service: &str,
    town: &str,
    lat_lon: Option<(f64, f64)>,
    id: &str,
    expiry: &str,
) -> String {
    let clean = |s: &str| s.trim().replace(['\t', '\r', '\n'], " ");
    let (lat, lon) = lat_lon.map_or((String::new(), String::new()), |(a, b)| (format!("{a:.5}"), format!("{b:.5}")));
    format!(
        "{freq_hz:012}\t{}\t{}\t{}\t{}\t{lat}\t{lon}\t{}\t{}\n",
        bw_hz.map(|b| b.to_string()).unwrap_or_default(),
        clean(licensee),
        clean(service),
        clean(town),
        clean(id),
        clean(expiry),
    )
}

fn mhz_to_hz(s: &str) -> Option<u64> {
    let mhz: f64 = s.trim().parse().ok()?;
    (mhz > 0.0).then(|| (mhz * 1e6).round() as u64)
}

/// Each line split on `|`, CR removed; files are ASCII with the odd Latin-1 byte.
fn records(r: impl BufRead, mut f: impl FnMut(&[&str])) -> io::Result<()> {
    for line in r.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        let fields: Vec<&str> = line.trim_end_matches('\r').split('|').collect();
        f(&fields);
    }
    Ok(())
}

type Place = (String, Option<(f64, f64)>);

struct Header {
    call: String,
    service: String,
    expiry: String,
    name: String,
    individual: bool,
}

/// FCC ULS: read HD, EN and LO into maps, then stream FR (the big one) into lines.
#[derive(Default)]
pub(crate) struct Uls {
    licences: HashMap<u64, Header>,
    /// (licence, location number) -> (town, coordinates).
    places: HashMap<(u64, u32), Place>,
}

impl Uls {
    /// Active licences only (status A).
    pub(crate) fn hd(&mut self, r: impl BufRead) -> io::Result<()> {
        records(r, |f| {
            if f.len() > 8 && f[0] == "HD" && f[5] == "A"
                && let Ok(id) = f[1].parse()
            {
                let expiry = match f[8].split('/').collect::<Vec<_>>()[..] {
                    [m, d, y] => format!("{y}-{m}-{d}"),
                    _ => String::new(),
                };
                let service = uls_service(f[6]);
                self.licences.insert(id, Header { call: f[4].into(), service, expiry, name: String::new(), individual: false });
            }
        })
    }

    /// The licensee's name only; individuals are flagged so their coordinates are dropped.
    pub(crate) fn en(&mut self, r: impl BufRead) -> io::Result<()> {
        records(r, |f| {
            if f.len() > 23 && f[0] == "EN" && f[5] == "L"
                && let Some(h) = f[1].parse().ok().and_then(|id: u64| self.licences.get_mut(&id))
            {
                h.name = if f[7].trim().is_empty() {
                    format!("{} {}", f[8].trim(), f[10].trim())
                } else {
                    f[7].into()
                };
                h.individual = f[23] == "I";
            }
        })
    }

    /// Town and coordinates of each location; the street address column is skipped.
    pub(crate) fn lo(&mut self, r: impl BufRead) -> io::Result<()> {
        records(r, |f| {
            if f.len() > 26 && f[0] == "LO"
                && let (Ok(id), Ok(n)) = (f[1].parse::<u64>(), f[8].parse::<u32>())
                && let Some(h) = self.licences.get(&id)
            {
                let town = match (f[12].trim(), f[14].trim()) {
                    ("", s) => s.to_string(),
                    (c, "") => c.to_string(),
                    (c, s) => format!("{c}, {s}"),
                };
                let deg = |d: &str, m: &str, s: &str, neg: bool| -> Option<f64> {
                    let v = d.parse::<f64>().ok()? + m.parse::<f64>().unwrap_or(0.0) / 60.0 + s.parse::<f64>().unwrap_or(0.0) / 3600.0;
                    Some(if neg { -v } else { v })
                };
                let at = deg(f[19], f[20], f[21], f[22] == "S").zip(deg(f[23], f[24], f[25], f[26] == "W"));
                self.places.insert((id, n), (town, at.filter(|_| !h.individual)));
            }
        })
    }

    pub(crate) fn fr(&self, r: impl BufRead, out: &mut impl Rows) -> io::Result<()> {
        records(r, |f| {
            if f.len() > 10 && f[0] == "FR"
                && let Ok(id) = f[1].parse::<u64>()
                && let Some(h) = self.licences.get(&id)
                && let Some(hz) = mhz_to_hz(f[10])
            {
                let (town, at) = f[6]
                    .parse()
                    .ok()
                    .and_then(|n: u32| self.places.get(&(id, n)))
                    .map_or(("", None), |(t, a)| (t.as_str(), *a));
                out.push(row(hz, None, &h.name, &h.service, town, at, &h.call, &h.expiry));
            }
        })
    }
}

/// The radio service codes most often seen in the land mobile, paging and coast files.
fn uls_service(code: &str) -> String {
    match code {
        "PW" => "Public safety",
        "YW" => "Public safety, trunked",
        "GE" => "Public safety 800 MHz",
        "GF" => "Public safety 800 MHz, trunked",
        "IG" => "Business/industrial",
        "YG" => "Business/industrial, trunked",
        "GB" => "Business 800 MHz",
        "CD" => "Paging",
        "CP" => "Commercial mobile",
        "MC" => "Coast station",
        "MA" => "Marine auxiliary ground",
        "AF" => "Aeronautical ground",
        "RP" => "Broadcast remote pickup",
        "LP" => "Broadcast auxiliary, low power",
        other => return format!("FCC service {other}"),
    }
    .into()
}

/// One CSV record per call. Quoted fields may hold commas, `""` and line breaks; a quote inside
/// a quoted field that is not followed by a comma or the line end is kept as text (as the TAFL
/// file has a few of those).
fn csv_records(mut r: impl BufRead, mut f: impl FnMut(&[String])) -> io::Result<()> {
    let mut raw = Vec::new();
    let (mut fields, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    loop {
        raw.clear();
        if r.read_until(b'\n', &mut raw)? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&raw);
        let mut chars = line.trim_start_matches('\u{feff}').trim_end_matches(['\r', '\n']).chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if !quoted && cur.is_empty() => quoted = true,
                '"' if quoted => match chars.peek() {
                    Some('"') => {
                        cur.push('"');
                        chars.next();
                    }
                    None | Some(',') => quoted = false,
                    Some(_) => cur.push('"'),
                },
                ',' if !quoted => fields.push(std::mem::take(&mut cur)),
                c => cur.push(c),
            }
        }
        // A line break inside quotes continues the record (bounded, in case a quote never closes).
        if quoted && cur.len() < 4096 {
            cur.push('\n');
            continue;
        }
        quoted = false;
        fields.push(std::mem::take(&mut cur));
        f(&fields);
        fields.clear();
    }
    Ok(())
}

/// A TAFL station location without anything that looks like a street address: bracketed parts
/// with a digit and comma-separated parts with a digit (house numbers) are dropped.
/// "KINGSTON, ON (1124 MACADOO LANE)" -> "KINGSTON, ON"; "305 SOURIS AVE, WEYBURN, SK" -> "WEYBURN, SK".
fn town_without_address(place: &str) -> String {
    let mut kept = String::new();
    let mut rest = place;
    while let Some(open) = rest.find('(') {
        let close = rest[open..].find(')').map_or(rest.len(), |c| open + c + 1);
        kept += &rest[..open];
        if !rest[open..close].contains(|c: char| c.is_ascii_digit()) {
            kept += &rest[open..close];
        }
        rest = &rest[close..];
    }
    kept += rest;
    kept.split(',')
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty() && !p.contains(|c: char| c.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// ISED TAFL: granted authorizations only. The licensee address and account are not read; a
/// contact person after "Attn" is cut off; a station location that is a street address is
/// replaced by the province.
pub(crate) fn tafl(r: impl BufRead, out: &mut impl Rows) -> io::Result<()> {
    csv_records(r, |f| {
        if f.len() < 55 || !matches!(f[51].as_str(), "G" | "P" | "11" | "12" | "13" | "14" | "15" | "16") {
            return;
        }
        let Some(hz) = mhz_to_hz(&f[1]) else { return };
        let bw = f[10].trim().parse::<f64>().ok().filter(|&k| k > 0.0).map(|k| (k * 1e3).round() as u64);
        let service = match f[48].as_str() {
            "1" => "Broadcast",
            "2" => "Fixed",
            "3" => "Land Mobile",
            "5" => "Maritime",
            "8" => "Aeronautical",
            "9" => "Satellite",
            "85" => "Spectrum licence",
            _ => "",
        };
        let town = town_without_address(&f[31]);
        let town = if town.is_empty() { f[39].trim().to_string() } else { town };
        let name = &f[54];
        let name = match name.to_ascii_lowercase().find("attn") {
            Some(i) => name[..i].trim_end_matches([' ', '-', ',', '/', '(']),
            None => name,
        };
        let at = f[40].trim().parse().ok().zip(f[41].trim().parse().ok());
        // The authorization number, not the call sign: receive rows have no call sign.
        out.push(row(hz, bw, name, service, &town, at, &f[47], ""));
    })
}

/// Traficom OData JSON: `{"value": [{Frequency, StationName, Municipality, Latitude, …}]}`.
pub(crate) fn traficom(r: impl Read, service: &str, out: &mut impl Rows) -> io::Result<()> {
    let v: serde_json::Value = serde_json::from_reader(r).map_err(io::Error::other)?;
    let s = |x: &serde_json::Value, k: &str| x[k].as_str().unwrap_or("").to_string();
    for x in v["value"].as_array().into_iter().flatten() {
        let Some(hz) = x["Frequency"].as_u64().filter(|&f| f > 0) else { continue };
        let at = dms(&s(x, "Latitude")).zip(dms(&s(x, "Longitude")));
        let expiry: String = s(x, "EndingDate").chars().take(10).collect();
        let service = format!("{service} {}", s(x, "StationName"));
        out.push(row(hz, None, &s(x, "LicenseOwner"), &service, &s(x, "Municipality"), at, &s(x, "LicenseNumber"), &expiry));
    }
    Ok(())
}

/// "62N5005" = 62°50'05" N, "23E5608" = 23°56'08" E (S and W negative).
fn dms(s: &str) -> Option<f64> {
    let i = s.find(['N', 'S', 'E', 'W'])?;
    let (d, rest) = s.split_at(i);
    let ms = &rest[1..];
    let v = d.parse::<f64>().ok()? + ms.get(..2)?.parse::<f64>().ok()? / 60.0 + ms.get(2..4).unwrap_or("0").parse::<f64>().ok()? / 3600.0;
    Some(if matches!(&rest[..1], "S" | "W") { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(line: &str) -> Vec<String> {
        line.trim_end().split('\t').map(String::from).collect()
    }

    #[test]
    fn uls_keeps_active_licences_without_addresses() {
        let hd = "HD|101|0001|EBF|WQAB123|A|PW|01/02/2020|05/06/2030|||\r\n\
                  HD|102|0002||KCANCEL|C|IG|01/02/2010|05/06/2015|||\r\n\
                  HD|103|0003||WQXY999|A|IG|01/02/2020|07/08/2031|||\r\n";
        // A pipe record with the given 0-based fields set.
        let rec = |n: usize, set: &[(usize, &str)]| {
            let mut f = vec![""; n];
            for &(i, v) in set {
                f[i] = v;
            }
            f.join("|") + "\n"
        };
        let en = [
            rec(30, &[(0, "EN"), (1, "101"), (4, "WQAB123"), (5, "L"), (7, "County of Example"), (12, "555-1234"), (14, "x@example.org"), (15, "1 Main St"), (16, "Springfield"), (17, "IL"), (23, "G")]),
            rec(30, &[(0, "EN"), (1, "101"), (4, "WQAB123"), (5, "CL"), (7, "Contact Person"), (12, "555-9999"), (15, "2 Side St"), (23, "I")]),
            rec(30, &[(0, "EN"), (1, "103"), (4, "WQXY999"), (5, "L"), (8, "Jane"), (9, "Q"), (10, "Doe"), (15, "3 Home Rd"), (16, "Smalltown"), (17, "OH"), (23, "I")]),
        ]
        .concat();
        let lo = [
            rec(51, &[(0, "LO"), (1, "101"), (4, "WQAB123"), (8, "1"), (11, "100 TOWER RD"), (12, "SPRINGFIELD"), (14, "IL"), (19, "39"), (20, "47"), (21, "60.0"), (22, "N"), (23, "89"), (24, "39"), (25, "0.0"), (26, "W")]),
            rec(51, &[(0, "LO"), (1, "103"), (4, "WQXY999"), (8, "1"), (11, "3 HOME RD"), (12, "SMALLTOWN"), (14, "OH"), (19, "41"), (20, "0"), (21, "0.0"), (22, "N"), (23, "81"), (24, "0"), (25, "0.0"), (26, "W")]),
        ]
        .concat();
        let fr = "FR|101|||WQAB123||1|1|FB2||155.475000|||\n\
                  FR|101|||WQAB123||2|1|MO||155.475000|||\n\
                  FR|102|||KCANCEL||1|1|FB||151.000000|||\n\
                  FR|103|||WQXY999||1|1|FB||462.550000|||\n";
        let mut uls = Uls::default();
        uls.hd(hd.as_bytes()).unwrap();
        uls.en(en.as_bytes()).unwrap();
        uls.lo(lo.as_bytes()).unwrap();
        let mut out = Vec::new();
        uls.fr(fr.as_bytes(), &mut out).unwrap();
        assert_eq!(out.len(), 3, "{out:?}");
        let a = fields(&out[0]);
        assert_eq!(a[0], "000155475000");
        assert_eq!(&a[2..5], ["County of Example", "Public safety", "SPRINGFIELD, IL"]);
        assert!((a[5].parse::<f64>().unwrap() - 39.8).abs() < 1e-3 && (a[6].parse::<f64>().unwrap() + 89.65).abs() < 1e-3);
        assert_eq!((a[7].as_str(), a[8].as_str()), ("WQAB123", "2030-05-06"));
        // The mobile location (no LO row) has no place.
        assert_eq!((fields(&out[1])[4].as_str(), fields(&out[1])[5].as_str()), ("", ""));
        // An individual keeps name and town but no coordinates; no address anywhere.
        let c = fields(&out[2]);
        assert_eq!(&c[2..7], ["Jane Doe", "Business/industrial", "SMALLTOWN, OH", "", ""]);
        let all = out.concat();
        for secret in ["Main St", "HOME RD", "TOWER RD", "555-", "example.org", "Contact Person"] {
            assert!(!all.contains(secret), "{secret} leaked");
        }
    }

    #[test]
    fn tafl_drops_addresses_contacts_and_cancelled() {
        let row = |status: &str, loc: &str, name: &str, freq: &str| {
            let mut f = vec![String::new(); 61];
            f[0] = "TX".into();
            f[1] = freq.into();
            f[10] = "12.5".into();
            f[31] = loc.into();
            f[33] = "VAZ5756".into();
            f[39] = "NS".into();
            f[40] = "44.66344444".into();
            f[41] = "-63.56933333".into();
            f[47] = "010898935-002".into();
            f[48] = "3".into();
            f[51] = status.into();
            f[54] = name.into();
            f[55] = "P.O. Box 1749,Halifax,NS,B3J 3A5".into();
            f.iter().map(|s| format!("\"{}\"", s.replace('"', "\"\""))).collect::<Vec<_>>().join(",") + "\r\n"
        };
        let csv = format!(
            "\u{feff}{}{}{}",
            row("G", "Kjipuktuk", "HALIFAX FIRE SERVICES-Attn: Mark Burgess", "866.2125"),
            row("G", "305 SOURIS AVE, WEYBURN, SK", "Say \"Hi\" Radio, Inc.", "150.5"),
            row("-4", "Gone", "Cancelled Co", "151.0"),
        ) + &row("G", "KINGSTON, ON (1124 MACADOO LANE) (JAKE LAKE)", "Environment Canada", "162.4");
        let mut out = Vec::new();
        tafl(csv.as_bytes(), &mut out).unwrap();
        assert_eq!(out.len(), 3, "{out:?}");
        let a = fields(&out[0]);
        assert_eq!(&a[..5], ["000866212500", "12500", "HALIFAX FIRE SERVICES", "Land Mobile", "Kjipuktuk"]);
        assert_eq!(a[7], "010898935-002");
        let b = fields(&out[1]);
        assert_eq!((b[2].as_str(), b[4].as_str()), ("Say \"Hi\" Radio, Inc.", "WEYBURN, SK"));
        assert_eq!(fields(&out[2])[4], "KINGSTON, ON (JAKE LAKE)");
        assert_eq!(town_without_address("9803 KING STREET"), "");
        let all = out.concat();
        for secret in ["Burgess", "SOURIS", "Box 1749", "Cancelled", "MACADOO"] {
            assert!(!all.contains(secret), "{secret} leaked");
        }
    }

    #[test]
    fn sorting_on_disk_matches_sorting_in_memory() {
        let dir = std::env::temp_dir().join(format!("rustsdr-sorter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lines: Vec<String> = (0..500u64).map(|i| format!("{:012}\tx\n", (i * 7919) % 211)).collect();
        // Tiny runs: many run files, merged; the same lines once each.
        let mut s = Sorter::new(&dir, 100);
        for l in &lines {
            Rows::push(&mut s, l.clone());
        }
        let n = s.finish(&dir.join("index.tsv")).unwrap();
        let mut want = lines.clone();
        want.sort();
        want.dedup();
        assert_eq!((n, std::fs::read_to_string(dir.join("index.tsv")).unwrap()), (want.len(), want.concat()));
        // All in memory when it fits; the run files are gone either way.
        let mut s = Sorter::new(&dir, usize::MAX);
        lines.iter().for_each(|l| Rows::push(&mut s, l.clone()));
        assert_eq!(s.finish(&dir.join("small.tsv")).unwrap(), want.len());
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["index.tsv", "small.tsv"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn csv_record_spanning_lines() {
        let mut got = Vec::new();
        csv_records("\"a\",\"b\nc\",\"d\"\n\"e\"\n\"12\" mast\",\"\",\"x\"\"y\"\n".as_bytes(), |f| got.push(f.to_vec())).unwrap();
        assert_eq!(got, [vec!["a", "b\nc", "d"], vec!["e"], vec!["12\" mast", "", "x\"y"]]);
    }

    #[test]
    fn traficom_stations() {
        let json = r#"{"@odata.context":"x","value":[
            {"ID":1067,"Municipality":"Alajärvi","StationName":"Aito Iskelmä","Frequency":101100000,"Latitude":"62N5005","Longitude":"23E5608","LicenseNumber":"BC1237960","LicenseOwner":"Sanoma Media Finland Oy","EndingDate":"2029-12-31T00:00:00+02:00"},
            {"ID":2,"Municipality":"X","StationName":"No frequency","Frequency":null,"LicenseOwner":"Nobody"}]}"#;
        let mut out = Vec::new();
        traficom(json.as_bytes(), "FM radio", &mut out).unwrap();
        assert_eq!(out.len(), 1);
        let a = fields(&out[0]);
        assert_eq!(&a[..5], ["000101100000", "", "Sanoma Media Finland Oy", "FM radio Aito Iskelmä", "Alajärvi"]);
        assert!((a[5].parse::<f64>().unwrap() - (62.0 + 50.0 / 60.0 + 5.0 / 3600.0)).abs() < 1e-4);
        assert!((a[6].parse::<f64>().unwrap() - (23.0 + 56.0 / 60.0 + 8.0 / 3600.0)).abs() < 1e-4);
        assert_eq!((a[7].as_str(), a[8].as_str()), ("BC1237960", "2029-12-31"));
        assert_eq!(dms("33S1500"), Some(-33.25));
    }
}
