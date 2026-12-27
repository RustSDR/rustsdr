//! Getting a season's sked CSV from eibispace.de, only when these functions are called.

use std::io::{Read, Write};
use std::path::Path;

/// A sked CSV is a few MB; anything much larger is refused.
const FILE_MAX: u64 = 64 << 20;

#[derive(Debug, PartialEq)]
pub enum Fetched {
    /// A fresh copy of this many bytes.
    Updated(u64),
}

/// Downloads `season`'s sked CSV into `<config>/eibi/`, replacing the old copy only once all of
/// it arrived. Blocking: run it on its own thread. `progress(done, total)` as bytes arrive (total
/// 0 when the server sends no length); `cancel` returning true stops it and keeps the old copy.
pub fn download(
    config: &Path,
    season: &str,
    progress: impl FnMut(u64, u64),
    cancel: impl Fn() -> bool,
) -> Result<Fetched, String> {
    if !crate::season_ok(season) {
        return Err(format!("odd season code {season:?}"));
    }
    let dir = crate::dir(config);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    fetch(&crate::url(season), &crate::path(config, season), progress, cancel)
}

/// [`download`] from any URL into `dest`, writing a `.part` first and renaming when complete.
fn fetch(
    url: &str,
    dest: &Path,
    mut progress: impl FnMut(u64, u64),
    cancel: impl Fn() -> bool,
) -> Result<Fetched, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent("RustSDR")
        .connect_timeout(std::time::Duration::from_secs(30))
        // Blocking clients apply this to each wait (headers, every read), not the whole download.
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("EiBi schedule: {e}"))?;
    let total = resp.content_length().unwrap_or(0);
    if total > FILE_MAX {
        return Err(format!("EiBi schedule: {total} bytes is more than a schedule should be"));
    }
    let part = dest.with_extension("part");
    let mut f = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    let (mut buf, mut done) = (vec![0u8; 1 << 16], 0u64);
    loop {
        if cancel() {
            _ = std::fs::remove_file(&part);
            return Err("cancelled".into());
        }
        let n = resp.read(&mut buf).map_err(|e| format!("EiBi schedule: {e}"))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > FILE_MAX {
            _ = std::fs::remove_file(&part);
            return Err("EiBi schedule: larger than a schedule should be".into());
        }
        f.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", part.display()))?;
        progress(done, total);
    }
    f.flush().map_err(|e| e.to_string())?;
    if total > 0 && done != total {
        _ = std::fs::remove_file(&part);
        return Err(format!("EiBi schedule: got {done} of {total} bytes; try again"));
    }
    std::fs::rename(&part, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(Fetched::Updated(done))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    /// Serves `body` once over a local socket so the whole download loop runs without the internet.
    #[test]
    fn fetch_writes_and_renames() {
        let cfg = std::env::temp_dir().join(format!("sdr-eibi-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&cfg);
        std::fs::create_dir_all(crate::dir(&cfg)).unwrap();
        let body = b"6155;0500-0730;;AUT;ORF;G;Eu;Moosbrunn;;;;\n".to_vec();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/sked-b24.csv", server.local_addr().unwrap());
        let body2 = body.clone();
        let t = std::thread::spawn(move || {
            let (mut conn, _) = server.accept().unwrap();
            for line in BufReader::new(conn.try_clone().unwrap()).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body2.len()
            );
            conn.write_all(head.as_bytes()).unwrap();
            conn.write_all(&body2).unwrap();
        });
        let dest = crate::path(&cfg, "b24");
        let mut last = (0, 0);
        assert_eq!(
            fetch(&url, &dest, |d, tot| last = (d, tot), || false),
            Ok(Fetched::Updated(body.len() as u64))
        );
        t.join().unwrap();
        assert_eq!(last, (body.len() as u64, body.len() as u64));
        assert!(!dest.with_extension("part").exists());
        assert_eq!(crate::load(&cfg, "b24")[0].station, "ORF");
        // season_ok guards the real download's URL and file name.
        assert!(download(&cfg, "../evil", |_, _| {}, || false).is_err());
        _ = std::fs::remove_dir_all(&cfg);
    }
}
