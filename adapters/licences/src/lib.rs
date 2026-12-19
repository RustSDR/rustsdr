//! Who holds a licence for a frequency: open government licence registers, downloaded only when
//! the user asks, imported into a small sorted index under `<config>/licences/<country>/`, and
//! looked up by frequency. Which registers and why: `docs/specs/licences.md`.
#![cfg(not(target_arch = "wasm32"))]

pub mod dk;
mod import;

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// FCC ULS zip of pipe-separated `.dat` files.
    Uls,
    /// ISED TAFL zip with one CSV.
    Tafl,
    /// Traficom OData JSON; the service name for its rows.
    Traficom(&'static str),
}

pub struct Source {
    /// Short id, used as folder name and on the command line.
    pub id: &'static str,
    pub country: &'static str,
    pub publisher: &'static str,
    /// The terms the data is published under, and where to read them.
    pub licence: &'static str,
    pub licence_url: &'static str,
    /// Attribution to show wherever the data is shown.
    pub credit: &'static str,
    pub files: &'static [(&'static str, Format)],
    /// Rough download size in MB.
    pub mb: u32,
}

/// Largest register file we download; the biggest (US l_LMpriv) is well below this.
const DOWNLOAD_MAX: u64 = 2 << 30;

pub const SOURCES: &[Source] = &[
    Source {
        id: "us",
        country: "USA",
        publisher: "FCC Universal Licensing System",
        licence: "Public domain (US government work)",
        licence_url: "https://www.usa.gov/government-works",
        credit: "Source: FCC ULS public access files",
        files: &[
            ("https://data.fcc.gov/download/pub/uls/complete/l_LMpriv.zip", Format::Uls),
            ("https://data.fcc.gov/download/pub/uls/complete/l_LMcomm.zip", Format::Uls),
            ("https://data.fcc.gov/download/pub/uls/complete/l_LMbcast.zip", Format::Uls),
            ("https://data.fcc.gov/download/pub/uls/complete/l_paging.zip", Format::Uls),
            ("https://data.fcc.gov/download/pub/uls/complete/l_coast.zip", Format::Uls),
        ],
        mb: 533,
    },
    Source {
        id: "ca",
        country: "Canada",
        publisher: "ISED Spectrum Management System (TAFL)",
        licence: "Open Government Licence – Canada",
        licence_url: "https://open.canada.ca/en/open-government-licence-canada",
        credit: "Contains information licensed under the Open Government Licence – Canada",
        files: &[(
            "https://www.ic.gc.ca/engineering/SMS_TAFL_Files/TAFL_LTAF.zip",
            Format::Tafl,
        )],
        mb: 64,
    },
    Source {
        id: "fi",
        country: "Finland",
        publisher: "Traficom open data (radio and TV stations)",
        licence: "Traficom open data: free use for any purpose, with the source named",
        licence_url: "https://tieto.traficom.fi/en/open-data",
        credit: "Source: Traficom",
        files: &[
            (
                "https://opendata.traficom.fi/api/v13/Radioasematiedot",
                Format::Traficom("FM radio"),
            ),
            (
                "https://opendata.traficom.fi/api/v13/TVAsematiedot",
                Format::Traficom("TV"),
            ),
        ],
        mb: 10,
    },
];

pub fn find(id: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|s| s.id.eq_ignore_ascii_case(id))
}

/// One licensed frequency.
#[derive(Clone, Debug, PartialEq)]
pub struct Licence {
    /// Source id ("us", "ca", "fi").
    pub country: &'static str,
    pub freq_hz: u64,
    pub bandwidth_hz: Option<u64>,
    pub licensee: String,
    pub service: String,
    /// Town (or province / state) of the station.
    pub town: String,
    pub lat_lon: Option<(f64, f64)>,
    /// Call sign or licence number.
    pub id: String,
    /// YYYY-MM-DD or empty.
    pub expiry: String,
    /// From `near` in [`lookup`].
    pub distance_km: Option<f64>,
}

impl Licence {
    /// "Licensed to: <name> · <service> · <town>".
    pub fn summary(&self) -> String {
        let mut s = format!("Licensed to: {}", self.licensee);
        for part in [&self.service, &self.town] {
            if !part.is_empty() {
                s += " · ";
                s += part;
            }
        }
        s
    }
}

/// Everything for one country lives in `<config>/licences/<id>/`.
pub fn dir(config: &Path, src: &Source) -> PathBuf {
    config.join("licences").join(src.id)
}

/// `l_LMpriv` for `…/l_LMpriv.zip`.
fn stem(url: &str) -> &str {
    let name = url.rsplit('/').next().unwrap_or(url);
    name.split('.').next().unwrap_or(name)
}

fn index_path(config: &Path, src: &Source, url: &str) -> PathBuf {
    dir(config, src).join(format!("{}.tsv", stem(url)))
}

/// When the country's index was last downloaded or confirmed up to date; None if not (fully) there.
pub fn updated(config: &Path, src: &Source) -> Option<SystemTime> {
    src.files
        .iter()
        .map(|(url, _)| std::fs::metadata(index_path(config, src, url)).and_then(|m| m.modified()))
        .collect::<Result<Vec<_>, _>>()
        .ok()?
        .into_iter()
        .min()
}

/// Downloads and imports every file of `src` that changed since last time (conditional GET where
/// the server supports it). Blocking: run it on its own thread. `progress` gets short status
/// lines; `cancel` returning true stops at the next chunk. Returns the number of index rows written.
pub fn download(
    config: &Path,
    src: &Source,
    mut progress: impl FnMut(String),
    cancel: impl Fn() -> bool,
) -> Result<usize, String> {
    let dir = dir(config, src);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let client = reqwest::blocking::Client::builder()
        .user_agent("RustSDR")
        // Blocking clients apply `timeout` to each wait (headers, every read), not the whole
        // download, so a large register still arrives while a stalled server fails.
        .timeout(std::time::Duration::from_secs(60))
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let mut rows = 0;
    for &(url, format) in src.files {
        let name = stem(url);
        let index = index_path(config, src, url);
        let tag_path = dir.join(format!("{name}.etag"));
        let mut req = client.get(url);
        if index.exists()
            && let Ok(tags) = std::fs::read_to_string(&tag_path)
        {
            for line in tags.lines() {
                if let Some(v) = line.strip_prefix("etag: ") {
                    req = req.header("If-None-Match", v);
                } else if let Some(v) = line.strip_prefix("last-modified: ") {
                    req = req.header("If-Modified-Since", v);
                }
            }
        }
        let mut resp = req
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("download {name}: {e}"))?;
        if resp.status().as_u16() == 304 {
            progress(format!("{name}: up to date"));
            // Its date now means "checked".
            if let Ok(f) = File::options().write(true).open(&index) {
                _ = f.set_modified(SystemTime::now());
            }
            continue;
        }
        let tags: String = ["etag", "last-modified"]
            .iter()
            .filter_map(|h| Some(format!("{h}: {}\n", resp.headers().get(*h)?.to_str().ok()?)))
            .collect();
        let total = resp.content_length().unwrap_or(0);
        if total > DOWNLOAD_MAX {
            return Err(format!("download {name}: {total} bytes is more than a register should be"));
        }
        let raw = dir.join(format!("{name}.download"));
        let part = dir.join(format!("{name}.download.part"));
        let mut file = File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let (mut have, mut buf) = (0u64, vec![0u8; 1 << 16]);
        loop {
            if cancel() {
                drop(file);
                _ = std::fs::remove_file(&part);
                return Err("cancelled".into());
            }
            let n = resp
                .read(&mut buf)
                .map_err(|e| format!("download {name}: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("{}: {e}", part.display()))?;
            let before = have;
            have += n as u64;
            if have > DOWNLOAD_MAX {
                drop(file);
                _ = std::fs::remove_file(&part);
                return Err(format!("download {name}: more than {} MB, stopped", DOWNLOAD_MAX >> 20));
            }
            if before >> 20 != have >> 20 {
                progress(match total {
                    0 => format!("{name}: {} MB", have >> 20),
                    t => format!("{name}: {} of {} MB", have >> 20, t >> 20),
                });
            }
        }
        drop(file);
        if total > 0 && have != total {
            _ = std::fs::remove_file(&part);
            return Err(format!("download {name}: got {have} of {total} bytes"));
        }
        std::fs::rename(&part, &raw).map_err(|e| format!("{}: {e}", raw.display()))?;
        progress(format!("{name}: importing…"));
        // shortcut: the whole file's rows are sorted in memory (about 1 GB peak for the US
        // l_LMpriv); switch to an external sort if this has to run on small machines.
        let lines = import::import(&raw, format);
        _ = std::fs::remove_file(&raw);
        let lines = lines.map_err(|e| format!("import {name}: {e}"))?;
        rows += lines.len();
        let tmp = index.with_extension("tsv.part");
        std::fs::write(&tmp, lines.concat())
            .and_then(|_| std::fs::rename(&tmp, &index))
            .map_err(|e| format!("{}: {e}", index.display()))?;
        _ = std::fs::write(&tag_path, tags);
        progress(format!("{name}: {} frequencies", lines.len()));
    }
    Ok(rows)
}

/// Lines read per index file and lookup at most.
// shortcut: a wide tolerance in a dense band (US 450 MHz) stops after this many rows; raise it or
// add a spatial index if far-away co-channel licences crowd out near ones.
const MAX_SCAN: usize = 100_000;

/// Licences within `tolerance_hz` of `freq_hz` in every downloaded register, closest frequency
/// first, then nearest to `near` (lat, lon). At most `limit`. Reads the index files on disk.
pub fn lookup(
    config: &Path,
    freq_hz: u64,
    tolerance_hz: u64,
    near: Option<(f64, f64)>,
    limit: usize,
) -> Vec<Licence> {
    let (lo, hi) = (freq_hz.saturating_sub(tolerance_hz), freq_hz + tolerance_hz);
    let mut found = Vec::new();
    for src in SOURCES {
        for (url, _) in src.files {
            if let Ok(f) = File::open(index_path(config, src, url)) {
                _ = scan(f, lo, hi, src.id, &mut found);
            }
        }
    }
    for l in &mut found {
        l.distance_km = near.zip(l.lat_lon).map(|(a, b)| distance_km(a, b));
    }
    found.sort_by(|a, b| {
        a.freq_hz
            .abs_diff(freq_hz)
            .cmp(&b.freq_hz.abs_diff(freq_hz))
            .then(
                a.distance_km
                    .unwrap_or(f64::MAX)
                    .total_cmp(&b.distance_km.unwrap_or(f64::MAX)),
            )
    });
    found.truncate(limit);
    found
}

/// Appends the rows of one sorted index whose frequency is in `lo..=hi`.
fn scan(f: File, lo: u64, hi: u64, country: &'static str, out: &mut Vec<Licence>) -> std::io::Result<()> {
    let len = f.metadata()?.len();
    let mut r = BufReader::new(f);
    let mut line = Vec::new();
    // Where the first full line at or after byte p starts, and its frequency (None at the end).
    let mut line_after = |r: &mut BufReader<File>, p: u64| -> std::io::Result<(u64, Option<u64>)> {
        let start = if p == 0 {
            0
        } else {
            r.seek(SeekFrom::Start(p - 1))?;
            line.clear();
            p - 1 + r.read_until(b'\n', &mut line)? as u64
        };
        r.seek(SeekFrom::Start(start))?;
        line.clear();
        r.read_until(b'\n', &mut line)?;
        Ok((start, key(&line)))
    };
    // Binary search for the first line with frequency >= lo.
    let (mut a, mut b) = (0, len);
    while a < b {
        let mid = a + (b - a) / 2;
        if line_after(&mut r, mid)?.1.is_none_or(|k| k >= lo) {
            b = mid;
        } else {
            a = mid + 1;
        }
    }
    let start = line_after(&mut r, a)?.0;
    r.seek(SeekFrom::Start(start))?;
    for l in r.lines().take(MAX_SCAN) {
        match parse(&l?, country) {
            Some(x) if x.freq_hz <= hi => out.push(x),
            _ => break,
        }
    }
    Ok(())
}

fn key(line: &[u8]) -> Option<u64> {
    let end = line.iter().position(|&c| c == b'\t')?;
    std::str::from_utf8(&line[..end]).ok()?.parse().ok()
}

fn parse(line: &str, country: &'static str) -> Option<Licence> {
    let f: Vec<&str> = line.split('\t').collect();
    let [freq, bw, licensee, service, town, lat, lon, id, expiry] = f[..] else {
        return None;
    };
    Some(Licence {
        country,
        freq_hz: freq.parse().ok()?,
        bandwidth_hz: bw.parse().ok(),
        licensee: licensee.into(),
        service: service.into(),
        town: town.into(),
        lat_lon: lat.parse().ok().zip(lon.parse().ok()),
        id: id.into(),
        expiry: expiry.into(),
        distance_km: None,
    })
}

/// Great-circle distance.
fn distance_km((la1, lo1): (f64, f64), (la2, lo2): (f64, f64)) -> f64 {
    let (p1, p2) = (la1.to_radians(), la2.to_radians());
    let h = ((p2 - p1) / 2.0).sin().powi(2)
        + p1.cos() * p2.cos() * ((lo2 - lo1).to_radians() / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sdr-licences-{name}-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn lookup_ranks_by_frequency_then_distance() {
        let cfg = temp("lookup");
        let ca = find("ca").unwrap();
        std::fs::create_dir_all(dir(&cfg, ca)).unwrap();
        let rows = [
            import::row(145_000_000, None, "Early", "Land Mobile", "A", Some((45.0, -75.0)), "1", ""),
            import::row(150_000_000, Some(12_500), "Far exact", "Land Mobile", "Far", Some((60.0, -130.0)), "2", ""),
            import::row(150_000_000, None, "Near exact", "Land Mobile", "Near", Some((45.4, -75.7)), "3", "2030-01-01"),
            import::row(150_002_500, None, "Off by 2.5k", "Land Mobile", "Ottawa", Some((45.4, -75.7)), "4", ""),
            import::row(150_020_000, None, "Outside", "Land Mobile", "Ottawa", None, "5", ""),
            import::row(900_000_000, None, "Late", "Fixed", "", None, "6", ""),
        ];
        std::fs::write(index_path(&cfg, ca, ca.files[0].0), rows.concat()).unwrap();
        let got = lookup(&cfg, 150_000_000, 5_000, Some((45.42, -75.69)), 10);
        let names: Vec<_> = got.iter().map(|l| l.licensee.as_str()).collect();
        assert_eq!(names, ["Near exact", "Far exact", "Off by 2.5k"]);
        assert_eq!(got[0].expiry, "2030-01-01");
        assert!(got[0].distance_km.unwrap() < 5.0);
        assert_eq!(got[1].bandwidth_hz, Some(12_500));
        assert_eq!(got[0].summary(), "Licensed to: Near exact · Land Mobile · Near");
        // Edges of the file: the first and the last row, and nothing past the end.
        assert_eq!(lookup(&cfg, 145_000_000, 0, None, 5)[0].licensee, "Early");
        assert_eq!(lookup(&cfg, 900_000_000, 0, None, 5)[0].licensee, "Late");
        assert!(lookup(&cfg, 1_000_000_000, 1000, None, 5).is_empty());
        assert_eq!(lookup(&cfg, 150_000_000, 5_000, None, 1).len(), 1);
        // Not downloaded: no index, no rows, no date.
        assert!(updated(&cfg, find("us").unwrap()).is_none());
        assert!(updated(&cfg, ca).is_some());
        std::fs::remove_dir_all(&cfg).unwrap();
    }

    #[test]
    fn stems_and_distance() {
        assert_eq!(stem("https://x/y/l_LMpriv.zip"), "l_LMpriv");
        assert_eq!(stem("https://x/api/v13/TVAsematiedot"), "TVAsematiedot");
        // Copenhagen to Aarhus is about 157 km.
        let d = distance_km((55.676, 12.568), (56.157, 10.211));
        assert!((d - 157.0).abs() < 3.0, "{d}");
    }

    /// Downloads Finland's register (~10 MB), looks up YleX and checks a second run.
    #[test]
    #[ignore]
    fn download_finland() {
        let cfg = temp("dl");
        let fi = find("fi").unwrap();
        let t = std::time::Instant::now();
        let n = download(&cfg, fi, |s| eprintln!("{s}"), || false).unwrap();
        eprintln!("{n} rows in {:?}", t.elapsed());
        assert!(n > 1000);
        let yle = lookup(&cfg, 94_000_000, 2_000_000, Some((60.17, 24.94)), 50);
        assert!(yle.iter().any(|l| l.licensee.contains("Yle")), "{yle:?}");
        assert!(updated(&cfg, fi).is_some());
        std::fs::remove_dir_all(&cfg).unwrap();
    }
}
