//! Getting the database from GitHub: the latest release tag, then that tag's source archive,
//! unpacked on the fly. Only the GitHub API and codeload.github.com are contacted, and only when
//! these functions are called.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

const REPO: &str = "AresValley/Artemis-Database";
/// About the size of the archive (v74); codeload sends no length, so progress bars use this.
pub const APPROX_BYTES: u64 = 300_000_000;
/// No single file in the database comes near this; anything bigger is skipped.
const MAX_ENTRY: u64 = 50 << 20;

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        // Blocking clients apply this to each wait (headers, every read), not the whole download.
        .timeout(std::time::Duration::from_secs(60))
        // GitHub's API refuses requests without a User-Agent.
        .user_agent("rustsdr")
        .build()
        .map_err(|e| e.to_string())
}

/// The latest release tag, e.g. "v74".
pub fn latest() -> Result<String, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = client()?
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .map_err(|e| format!("signal database: {e}"))?;
    let v: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("signal database: {e}"))?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    // It goes into a URL and a file: plain characters only.
    let ok = !tag.is_empty()
        && tag.len() < 40
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    ok.then(|| tag.to_string())
        .ok_or(format!("signal database: odd release tag {tag:?}"))
}

/// Downloads release `tag` into `<config>/sigid/`, replacing what is there only once all of it
/// arrived. `progress(bytes)` counts compressed bytes (about [`APPROX_BYTES`] in all). Blocking:
/// run it on its own thread. `cancel` returning true stops it and keeps the old database.
/// A download that stops partway (cancelled, or the network went) resumes where it stopped next
/// time, if the server sends ranges; else it starts over. Returns the number of signals.
pub fn download(
    config: &Path,
    tag: &str,
    progress: impl FnMut(u64),
    cancel: impl Fn() -> bool,
) -> Result<usize, String> {
    let url = format!("https://codeload.github.com/{REPO}/tar.gz/refs/tags/{tag}");
    download_from(&url, config, tag, progress, cancel)
}

fn download_from(
    url: &str,
    config: &Path,
    tag: &str,
    mut progress: impl FnMut(u64),
    cancel: impl Fn() -> bool,
) -> Result<usize, String> {
    let part = config.join(format!("sigid-{tag}.tar.gz.part"));
    let io = |e: std::io::Error| format!("{}: {e}", part.display());
    std::fs::create_dir_all(config).map_err(io)?;
    let have = std::fs::metadata(&part).map_or(0, |m| m.len());
    let mut req = client()?.get(url);
    if have > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let resp = req.send().map_err(|e| format!("signal database: {e}"))?;
    // 416: the part already holds the whole archive.
    let whole = resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && have > 0;
    if !whole {
        let resp = resp.error_for_status().map_err(|e| format!("signal database: {e}"))?;
        let resumed = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&part)
            .map_err(io)?;
        let mut reader = Counted {
            inner: resp,
            done: if resumed { have } else { 0 },
            progress: &mut progress,
            cancel: &cancel,
        };
        std::io::copy(&mut reader, &mut file)
            .map_err(|e| if cancel() { "cancelled".into() } else { format!("signal database: {e}") })?;
    }
    let archive = std::fs::File::open(&part).map_err(io)?;
    let r = install(std::io::BufReader::new(archive), config, tag);
    // Installed, or not an archive at all: either way the next try starts afresh.
    _ = std::fs::remove_file(&part);
    r
}

/// Counts bytes read and stops with an error once `cancel` says so.
struct Counted<'a, R, P, C> {
    inner: R,
    done: u64,
    progress: &'a mut P,
    cancel: &'a C,
}

impl<R: Read, P: FnMut(u64), C: Fn() -> bool> Read for Counted<'_, R, P, C> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if (self.cancel)() {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        (self.progress)(self.done);
        Ok(n)
    }
}

/// Unpacks a database `.tar.gz` into `<config>/sigid.new/`, then swaps it in as
/// `<config>/sigid/` with `tag` in its `version` file. On failure the old database stays.
pub fn install(archive: impl Read, config: &Path, tag: &str) -> Result<usize, String> {
    let (live, new, old) = (
        crate::dir(config),
        config.join("sigid.new"),
        config.join("sigid.old"),
    );
    _ = std::fs::remove_dir_all(&new);
    let r = extract(flate2::read::GzDecoder::new(archive), &new).and_then(|n| {
        if n == 0 {
            return Err("signal database: the download held no signals".into());
        }
        let io = |e: std::io::Error| format!("{}: {e}", live.display());
        std::fs::write(new.join("version"), tag).map_err(io)?;
        _ = std::fs::remove_dir_all(&old);
        if live.exists() {
            std::fs::rename(&live, &old).map_err(io)?;
        }
        std::fs::rename(&new, &live).map_err(io)?;
        _ = std::fs::remove_dir_all(&old);
        Ok(n)
    });
    if r.is_err() {
        _ = std::fs::remove_dir_all(&new);
    }
    r
}

/// Exports the user's own signals as a `.tar` in the database's layout (`<top>/static/<id>/…`).
pub fn export_mine(config: &Path, to: &Path) -> Result<(), String> {
    let io = |e: std::io::Error| format!("{}: {e}", to.display());
    let mut b = tar::Builder::new(std::fs::File::create(to).map_err(io)?);
    b.follow_symlinks(false);
    b.append_dir_all("RustSDR-signals/static", crate::mine_dir(config))
        .and_then(|_| b.finish())
        .map_err(io)
}

/// Adds the signals in a `.tar` made by [`export_mine`] (or in the database's layout) to the
/// user's own; one with the same id is replaced. Returns how many.
pub fn import_mine(archive: impl Read, config: &Path) -> Result<usize, String> {
    let (mine, tmp) = (crate::mine_dir(config), config.join("sigid-mine.import"));
    _ = std::fs::remove_dir_all(&tmp);
    let r = extract(archive, &tmp).and_then(|n| {
        for e in std::fs::read_dir(&tmp).into_iter().flatten().flatten() {
            let to = mine.join(e.file_name());
            let io = |e: std::io::Error| format!("{}: {e}", to.display());
            std::fs::create_dir_all(&mine).map_err(io)?;
            _ = std::fs::remove_dir_all(&to);
            std::fs::rename(e.path(), &to).map_err(io)?;
        }
        Ok(n)
    });
    _ = std::fs::remove_dir_all(&tmp);
    r
}

/// Writes the allowed files of a tar stream under `dest`; returns how many `signal.json` it wrote.
fn extract(tar: impl Read, dest: &Path) -> Result<usize, String> {
    let err = |e: std::io::Error| format!("signal database: {e}");
    let mut ar = tar::Archive::new(tar);
    let mut n = 0;
    for entry in ar.entries().map_err(err)? {
        let mut entry = entry.map_err(err)?;
        if !entry.header().entry_type().is_file() || entry.size() > MAX_ENTRY {
            continue;
        }
        let Some(rel) = allowed(&entry.path().map_err(err)?) else {
            continue;
        };
        let to = dest.join(&rel);
        let io = |e: std::io::Error| format!("{}: {e}", to.display());
        std::fs::create_dir_all(to.parent().unwrap_or(dest)).map_err(io)?;
        let mut file = std::fs::File::create(&to).map_err(io)?;
        std::io::copy(&mut entry, &mut file).map_err(err)?;
        n += rel.ends_with("signal.json") as usize;
    }
    Ok(n)
}

/// Where an archive path goes under `<config>/sigid/`, if it is one we keep:
/// `<top>/static/<digits>/signal.json` or `<top>/static/<digits>/media/<name>.png|.ogg|.wav`.
/// Anything else (`..`, absolute paths, other files) is not unpacked.
fn allowed(path: &Path) -> Option<PathBuf> {
    let parts: Vec<&str> = path
        .components()
        .map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let id = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let media = |s: &str| {
        matches!(s.rsplit_once('.'), Some((stem, "png" | "ogg" | "wav"))
            if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
    };
    match parts.as_slice() {
        [_, "static", d, "signal.json"] if id(d) => Some(Path::new(d).join("signal.json")),
        [_, "static", d, "media", f] if id(d) && media(f) => {
            Some(Path::new(d).join("media").join(f))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sdr-sigid-{name}-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A small .tar.gz: two good signals, a stray file, a link and a `../` path.
    fn archive(title: &str) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let mut add = |name: &[u8], data: &[u8], kind: tar::EntryType| {
            let mut h = tar::Header::new_gnu();
            // Raw name bytes: the builder's own path setters refuse `..`.
            h.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name);
            h.set_entry_type(kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append(&h, data).unwrap();
        };
        let json =
            format!(r#"{{"pageid":"7","title":"{title}","frequency":[{{"value":4625000}}]}}"#);
        let file = tar::EntryType::Regular;
        add(b"DB-1/static/index.json", b"{}", file);
        add(b"DB-1/static/7/signal.json", json.as_bytes(), file);
        add(b"DB-1/static/7/media/1.png", b"png", file);
        add(b"DB-1/static/7/media/1.ogg", b"ogg", file);
        add(
            b"DB-1/static/8/signal.json",
            br#"{"pageid":"8","title":"B"}"#,
            file,
        );
        add(b"DB-1/static/8/media/run.sh", b"#!/bin/sh", file);
        add(b"DB-1/static/8/media/1.png", b"", tar::EntryType::Symlink);
        add(b"DB-1/static/../../../evil/signal.json", b"x", file);
        add(b"DB-1/static/x9/signal.json", b"{}", file);
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn installs_only_allowed_files_and_swaps() {
        let cfg = temp("install");
        let n = install(&archive("Buzzer")[..], &cfg, "v1").unwrap();
        assert_eq!(n, 2);
        let db = crate::dir(&cfg);
        assert_eq!(crate::installed(&cfg).as_deref(), Some("v1"));
        let sigs = crate::load(&db);
        assert_eq!(
            sigs.iter().map(|s| &s.title[..]).collect::<Vec<_>>(),
            ["B", "Buzzer"]
        );
        assert!(sigs[1].waterfall().is_some() && sigs[1].audio().is_some());
        assert!(sigs[0].waterfall().is_none(), "links are not unpacked");
        assert!(!db.join("8/media/run.sh").exists() && !db.join("index.json").exists());
        assert!(!cfg.parent().unwrap().join("evil").exists());
        assert!(!db.join("x9").exists());
        // An update replaces the whole folder; leftovers are gone.
        install(&archive("Buzzer 2")[..], &cfg, "v2").unwrap();
        assert_eq!(crate::installed(&cfg).as_deref(), Some("v2"));
        assert_eq!(crate::load(&db)[1].title, "Buzzer 2");
        assert!(!cfg.join("sigid.new").exists() && !cfg.join("sigid.old").exists());
        // A broken download keeps the old database.
        assert!(install(&b"not gzip"[..], &cfg, "v3").is_err());
        assert_eq!(crate::installed(&cfg).as_deref(), Some("v2"));
        std::fs::remove_dir_all(&cfg).unwrap();
    }

    /// The first answer breaks off halfway; the next request asks for the rest with a Range
    /// header and gets it as 206, and the joined archive installs.
    #[test]
    fn a_broken_download_resumes() {
        use std::io::{BufRead, BufReader, Write};
        let cfg = temp("resume");
        let body = archive("Resumed");
        let half = body.len() / 2;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/db.tar.gz", server.local_addr().unwrap());
        let body2 = body.clone();
        let t = std::thread::spawn(move || {
            let mut ranges = Vec::new();
            for (k, conn) in server.incoming().take(2).enumerate() {
                let mut conn = conn.unwrap();
                let mut range = None;
                for line in BufReader::new(conn.try_clone().unwrap()).lines() {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(r) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = r.trim_end_matches('-').parse::<usize>().ok();
                    }
                }
                ranges.push(range);
                if k == 0 {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body2.len());
                    conn.write_all(head.as_bytes()).unwrap();
                    conn.write_all(&body2[..half]).unwrap();
                } else {
                    let from = range.unwrap_or(0);
                    let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body2.len() - from);
                    conn.write_all(head.as_bytes()).unwrap();
                    conn.write_all(&body2[from..]).unwrap();
                }
            }
            ranges
        });
        assert!(download_from(&url, &cfg, "v9", |_| {}, || false).is_err(), "the cut-off download fails");
        assert_eq!(std::fs::metadata(cfg.join("sigid-v9.tar.gz.part")).unwrap().len(), half as u64);
        let mut last = 0;
        assert_eq!(download_from(&url, &cfg, "v9", |n| last = n, || false), Ok(2));
        assert_eq!(t.join().unwrap(), [None, Some(half)]);
        assert_eq!(last, body.len() as u64, "progress counts the part already there");
        assert_eq!(crate::installed(&cfg).as_deref(), Some("v9"));
        assert!(!cfg.join("sigid-v9.tar.gz.part").exists());
        std::fs::remove_dir_all(&cfg).unwrap();
    }

    #[test]
    fn path_rules() {
        // Paths compare by component, so this holds with Windows separators too.
        let ok = |p: &str| allowed(Path::new(p));
        assert_eq!(ok("A-74/static/102/signal.json"), Some(PathBuf::from("102/signal.json")));
        assert_eq!(ok("A-74/static/102/media/1.ogg"), Some(PathBuf::from("102/media/1.ogg")));
        for bad in [
            "/static/102/signal.json",
            "A-74/static/../signal.json",
            "A-74/static/102/../signal.json",
            "A-74/static/102/media/.png",
            "A-74/static/102/media/a b.png",
            "A-74/static/102/media/1.jpg",
            "A-74/static/1a/signal.json",
            "A-74/static/102/sub/signal.json",
            "A-74/other/102/signal.json",
        ] {
            assert_eq!(ok(bad), None, "{bad}");
        }
    }

    #[test]
    fn own_signals_export_and_import() {
        let (a, b) = (temp("export-a"), temp("export-b"));
        let s = crate::Signal {
            pageid: "1700000000000".into(),
            title: "Mine".into(),
            ..Default::default()
        };
        let d = crate::save_mine(&a, &s).unwrap();
        std::fs::write(d.join("media/1.wav"), b"RIFF").unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let tar = b.join("mine.tar");
        export_mine(&a, &tar).unwrap();
        assert_eq!(
            import_mine(std::fs::File::open(&tar).unwrap(), &b).unwrap(),
            1
        );
        // Importing again replaces it instead of adding a copy.
        assert_eq!(
            import_mine(std::fs::File::open(&tar).unwrap(), &b).unwrap(),
            1
        );
        let all = crate::load_all(&b);
        assert_eq!(all.len(), 1);
        assert!(all[0].mine && all[0].audio().is_some());
        assert!(!b.join("sigid-mine.import").exists());
        std::fs::remove_dir_all(&a).unwrap();
        std::fs::remove_dir_all(&b).unwrap();
    }

    /// Downloads the real database (about 300 MB). Needs the internet.
    #[test]
    #[ignore]
    fn downloads_latest() {
        let cfg = temp("download");
        let tag = latest().unwrap();
        let n = download(&cfg, &tag, |_| {}, || false).unwrap();
        assert!(n > 500, "{n} signals");
        assert_eq!(crate::installed(&cfg), Some(tag));
        let all = crate::load(&crate::dir(&cfg));
        let f = crate::Filter {
            freq: Some((4_625e3, 0.0)),
            ..Default::default()
        };
        assert!(crate::find(&all, &f)[0].signal.title.contains("Buzzer"));
        std::fs::remove_dir_all(&cfg).unwrap();
    }
}
