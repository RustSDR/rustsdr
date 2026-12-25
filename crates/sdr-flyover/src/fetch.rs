//! One UTC day of adsb.lol history (the `globe_history_<year>` releases on GitHub, about 4 GB a
//! day), streamed and filtered to a bounding box on the fly: nothing but the kept tracks is
//! stored. Only api.github.com and GitHub's download hosts are contacted, and only when called.
// Ported from dopplertrack (fetch.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::tracks::{Track, file::parse_bytes};
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub const DEFAULT_POD: &str = "planes-readsb-prod-0";
/// No trace file comes near this; bigger entries are skipped.
const MAX_ENTRY: u64 = 64 << 20;

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        // Blocking clients apply this to each wait (headers, every read), not the whole download.
        .timeout(std::time::Duration::from_secs(120))
        // GitHub's API refuses requests without a User-Agent.
        .user_agent("rustsdr")
        .build()
        .map_err(|e| e.to_string())
}

/// "YYYY-MM-DD" checked, as it goes into a URL.
fn check_date(date: &str) -> Result<(&str, &str, &str), String> {
    let p: Vec<&str> = date.split('-').collect();
    match p[..] {
        [y, m, d] if y.len() == 4 && m.len() == 2 && d.len() == 2 && date.bytes().all(|b| b.is_ascii_digit() || b == b'-') => Ok((y, m, d)),
        _ => Err(format!("date {date:?}: give it as YYYY-MM-DD")),
    }
}

/// Download URLs of the (possibly split) tar of one UTC day, in order.
pub fn asset_urls(date: &str, pod: &str) -> Result<Vec<String>, String> {
    let (y, m, d) = check_date(date)?;
    if !pod.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(format!("pod {pod:?}: letters, digits and dashes only"));
    }
    let url = format!("https://api.github.com/repos/adsblol/globe_history_{y}/releases/tags/v{y}.{m}.{d}-{pod}");
    let body = client()?.get(url).send().and_then(|r| r.error_for_status()).and_then(|r| r.text()).map_err(|e| format!("adsb.lol {date}: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| format!("adsb.lol: {e}"))?;
    let mut assets: Vec<(String, String)> = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?.to_string(), a["browser_download_url"].as_str()?.to_string())))
        .filter(|(n, u)| n.contains(".tar") && u.starts_with("https://github.com/"))
        .collect();
    assets.sort();
    if assets.is_empty() {
        return Err(format!("adsb.lol has no archive for {date}"));
    }
    Ok(assets.into_iter().map(|a| a.1).collect())
}

/// One stream over several URLs in turn, resuming with a Range request where a connection dropped.
struct Chained {
    urls: Vec<String>,
    i: usize,
    pos: u64,
    resp: Option<reqwest::blocking::Response>,
    total: Arc<AtomicU64>,
    client: reqwest::blocking::Client,
}

impl Chained {
    fn open(&mut self) -> std::io::Result<()> {
        let mut last = String::new();
        for k in 0..20u32 {
            let mut req = self.client.get(&self.urls[self.i]);
            if self.pos > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={}-", self.pos));
            }
            match req.send() {
                Ok(r) if r.status() == reqwest::StatusCode::PARTIAL_CONTENT || (r.status().is_success() && self.pos == 0) => {
                    self.resp = Some(r);
                    return Ok(());
                }
                Ok(r) if r.status().is_success() => {
                    return Err(std::io::Error::other("the server ignored the range; cannot resume"));
                }
                Ok(r) => last = r.status().to_string(),
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(std::time::Duration::from_secs(2u64.pow(k).min(60)));
        }
        Err(std::io::Error::other(last))
    }
}

impl Read for Chained {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.i >= self.urls.len() {
                return Ok(0);
            }
            if self.resp.is_none() {
                self.open()?;
            }
            match self.resp.as_mut().map(|r| r.read(buf)) {
                Some(Ok(0)) => {
                    self.i += 1;
                    self.pos = 0;
                    self.resp = None;
                }
                Some(Ok(n)) => {
                    self.pos += n as u64;
                    self.total.fetch_add(n as u64, Ordering::Relaxed);
                    return Ok(n);
                }
                _ => self.resp = None, // reopen with Range at pos
            }
        }
    }
}

/// The day's traces that touch `bbox` (lat_min, lat_max, lon_min, lon_max), streamed.
/// `progress(trace files seen, bytes read)`; `cancel` returning true stops it.
pub fn fetch_day(date: &str, bbox: [f64; 4], pod: &str, mut progress: impl FnMut(usize, u64), cancel: impl Fn() -> bool) -> Result<Vec<Track>, String> {
    let urls = asset_urls(date, pod)?;
    let total = Arc::new(AtomicU64::new(0));
    let stream = Chained { urls, i: 0, pos: 0, resp: None, total: total.clone(), client: client()? };
    let mut ar = tar::Archive::new(std::io::BufReader::with_capacity(1 << 22, stream));
    let mut out = Vec::new();
    let mut seen = 0;
    for e in ar.entries().map_err(|e| format!("adsb.lol archive: {e}"))? {
        if cancel() {
            return Err("cancelled".into());
        }
        let mut e = e.map_err(|e| format!("adsb.lol archive: {e}"))?;
        let path = e.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let name = path.rsplit('/').next().unwrap_or("");
        if !(name.starts_with("trace_full_") && name.ends_with(".json")) || e.size() > MAX_ENTRY {
            continue;
        }
        seen += 1;
        let mut b = Vec::with_capacity(e.size() as usize);
        if e.read_to_end(&mut b).is_err() {
            continue;
        }
        // a corrupt document is treated as missing
        out.extend(parse_bytes(&b).into_iter().flatten().filter(|t| t.touches(bbox)));
        if seen % 2000 == 0 {
            progress(seen, total.load(Ordering::Relaxed));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates_are_checked() {
        assert!(super::check_date("2025-06-01").is_ok());
        assert!(super::check_date("2025-6-1").is_err() && super::check_date("2025-06-01/../x").is_err());
    }
}
