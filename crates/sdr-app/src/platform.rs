//! What the app needs from the platform it runs on, each with a desktop and a browser version:
//! downloads, kept files, local time, and saving or opening a file the user picks. UI code uses
//! these instead of `reqwest`, `std::fs`, chrono's `Local` or file dialogs, so it runs in both.

use crate::app::App;
#[cfg(not(target_arch = "wasm32"))]
use chrono::TimeZone;
use eframe::egui;
use serde_json::Value;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

/// A result on its way (a download, a file the user is picking, background work); the UI polls it
/// each frame and is woken when it arrives.
pub(crate) struct Pending<T>(Receiver<T>);

/// Where a [`Pending`] result is.
pub(crate) enum Got<T> {
    Waiting,
    Done(T),
    /// Gone without a result: a picker closed without a file, or the work panicked.
    Gone,
}

impl<T> Pending<T> {
    pub(crate) fn check(&self) -> Got<T> {
        match self.0.try_recv() {
            Ok(v) => Got::Done(v),
            Err(TryRecvError::Empty) => Got::Waiting,
            Err(TryRecvError::Disconnected) => Got::Gone,
        }
    }

}

/// A sender that wakes the UI after each send.
fn waking<T>(ctx: &egui::Context) -> (impl Fn(T) + 'static, Pending<T>)
where
    T: Send + 'static,
{
    let (tx, rx): (Sender<T>, _) = channel();
    let ctx = ctx.clone();
    (
        move |v| {
            _ = tx.send(v);
            ctx.request_repaint();
        },
        Pending(rx),
    )
}

/// A download on its way: the bytes, or why not.
pub(crate) type Download = Pending<Result<Vec<u8>, String>>;

/// Starts downloading `url`. In the browser the site must allow downloads from web pages (CORS);
/// many do not, and then the error says so.
pub(crate) fn download(ctx: &egui::Context, url: &str) -> Download {
    download_with(ctx, url, &[])
}

/// [`download`] with extra request headers. An `Accept-Encoding: gzip` answer is unpacked (the
/// browser does that itself, and sets that header on its own).
pub(crate) fn download_with(ctx: &egui::Context, url: &str, headers: &[(&str, &str)]) -> Download {
    let (done, pending) = waking(ctx);
    let url = url.to_string();
    let headers: Vec<(String, String)> = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || done(get_with(&url, &headers)));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move { done(web::fetch(&url, &headers).await) });
    pending
}

/// Asks the AI model about `measurements` off the UI thread: the desktop through `sdr_ai`'s own
/// HTTP client, the browser with fetch(), the key going straight from the page to the provider.
pub(crate) fn ask_ai(ctx: &egui::Context, cfg: sdr_ai::Config, freq_hz: f64, measurements: Value) -> Receiver<Result<sdr_ai::Analysis, String>> {
    let (done, pending) = waking(ctx);
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || done(sdr_ai::analyse(&cfg, freq_hz, &measurements)));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move { done(sdr_ai::analyse_with(&web::Fetch, &cfg, freq_hz, &measurements).await) });
    pending.0
}

/// Downloads `url` now with extra request headers (desktop: blocks the calling thread); a gzip'd
/// answer is unpacked.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn get_with(url: &str, headers: &[(String, String)]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let r = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        // Name and version only: some servers (OpenStreetMap's Overpass) refuse a bare name.
        .user_agent(concat!("RustSDR/", env!("CARGO_PKG_VERSION")))
        .build()
        .and_then(|c| headers.iter().fold(c.get(url), |q, (k, v)| q.header(k, v)).send())
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let gzip = r.headers().get("content-encoding").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"));
    let b = r.bytes().map_err(|e| e.to_string())?;
    if !gzip {
        return Ok(b.to_vec());
    }
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&b[..]).read_to_end(&mut out).map_err(|e| format!("unreadable gzip answer: {e}"))?;
    Ok(out)
}

/// Posts `json` to `url` off the UI thread. Best effort: an alert webhook that fails is not retried.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn post_json(url: &str, json: String) {
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .user_agent("RustSDR")
            .build()
            .and_then(|c| c.post(url).header("content-type", "application/json").body(json).send());
    });
}

/// A PUT's answer: the status, its Retry-After in seconds (when given as seconds) and its text.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Put = Pending<Result<(u16, Option<f64>, String), String>>;

/// PUTs a JSON `body` (gzip'd when `gzip`) to `url` off the UI thread, with a `Date` header (a
/// server may use it to correct for this computer's clock) and `agent` as the User-Agent.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn put_json(ctx: &egui::Context, url: &str, body: Vec<u8>, gzip: bool, agent: String) -> Put {
    let (done, pending) = waking(ctx);
    let url = url.to_string();
    std::thread::spawn(move || {
        let date = chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let r = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent(agent)
            .build()
            .and_then(|c| {
                let req = c.put(url).header("content-type", "application/json").header("date", date);
                if gzip { req.header("content-encoding", "gzip") } else { req }.body(body).send()
            })
            .map_err(|e| e.to_string())
            .map(|r| {
                let after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
                (r.status().as_u16(), after, r.text().unwrap_or_default())
            });
        done(r)
    });
    pending
}

/// Posts an `application/x-www-form-urlencoded` body to `url` now (blocks the calling thread).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn post_form(url: &str, body: String) -> Result<(), String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("RustSDR")
        .build()
        .and_then(|c| c.post(url).header("content-type", "application/x-www-form-urlencoded").body(body).send())
        .and_then(|r| r.error_for_status())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Saves `bytes` as a file the user picks (desktop: a save dialog; browser: a download named
/// `name`). `Ok(None)`: the user cancelled. `Ok(Some(where))`: saved, and where.
pub(crate) fn save_file(name: &str, bytes: &[u8]) -> Result<Option<String>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(path) = rfd::FileDialog::new().set_file_name(name).save_file() else { return Ok(None) };
        std::fs::write(&path, bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(Some(path.display().to_string()))
    }
    #[cfg(target_arch = "wasm32")]
    web::save(name, bytes).map(|()| Some(format!("{name} (your browser's downloads)")))
}

/// Lets the user pick a file to open (`what` names it in the picker, `exts` are the extensions
/// shown): its name and contents. Nothing arrives if the picker is closed without one.
pub(crate) fn open_file(ctx: &egui::Context, what: &str, exts: &[&str]) -> Pending<(String, Vec<u8>)> {
    let (done, pending) = waking(ctx);
    // Desktop: the dialog opens on the UI thread (macOS requires it) and blocks it, as a dialog does.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = rfd::FileDialog::new().add_filter(what, exts).pick_file()
        && let Ok(bytes) = std::fs::read(&path)
    {
        done((path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()), bytes));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let dialog = rfd::AsyncFileDialog::new().add_filter(what, exts);
        wasm_bindgen_futures::spawn_local(async move {
            if let Some(f) = dialog.pick_file().await {
                done((f.file_name(), f.read().await));
            }
        });
    }
    pending
}

/// Small files the app keeps, by name such as `Home.json`: in the settings folder (or a
/// subfolder) on the desktop, in the browser's local storage (a few MB in all, per site) on the
/// web. Tests point one at a temporary folder, so they never touch the user's files.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    /// Desktop: the folder (None without a home folder). Browser: the key prefix.
    #[cfg(not(target_arch = "wasm32"))]
    root: Option<std::path::PathBuf>,
    #[cfg(target_arch = "wasm32")]
    root: String,
}

impl Store {
    /// The user's own: the settings folder, or the browser's storage for this site.
    pub(crate) fn user() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        return Self { root: crate::app::config_dir() };
        #[cfg(target_arch = "wasm32")]
        Self { root: "rustsdr/".into() }
    }

    /// Files in folder `dir` (one level, no '/').
    pub(crate) fn sub(&self, dir: &str) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        return Self { root: self.root.as_ref().map(|r| r.join(dir)) };
        #[cfg(target_arch = "wasm32")]
        Self { root: format!("{}{dir}/", self.root) }
    }

    /// Files in `dir` instead (tests).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn at(dir: std::path::PathBuf) -> Self {
        Self { root: Some(dir) }
    }

    /// Where the desktop keeps `name` (None without a home folder, and in the browser).
    pub(crate) fn path(&self, name: &str) -> Option<std::path::PathBuf> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.root.as_ref().map(|r| r.join(name));
        #[cfg(target_arch = "wasm32")]
        {
            let _ = name;
            None
        }
    }

    pub(crate) fn read(&self, name: &str) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        return web::local()?.get_item(&format!("{}{name}", self.root)).ok()?;
        #[cfg(not(target_arch = "wasm32"))]
        std::fs::read_to_string(self.path(name)?).ok()
    }

    /// Replaces `name` whole (a crash mid-write never leaves half a file). `private`: readable by
    /// this user alone on the desktop (keys and tokens).
    pub(crate) fn write(&self, name: &str, text: &str, private: bool) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = private;
            web::local()
                .and_then(|s| s.set_item(&format!("{}{name}", self.root), text).ok())
                .ok_or_else(|| format!("Could not keep {name} in the browser's storage (it may be full)"))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let path = self.path(name).ok_or_else(|| format!("Could not save {name}: no settings folder"))?;
            let err = |e: std::io::Error| format!("Could not write {}: {e}", path.display());
            std::fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(err)?;
            let tmp = crate::app::tmp_path(&path);
            _ = std::fs::remove_file(&tmp);
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            if private {
                std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            }
            #[cfg(not(unix))]
            let _ = private;
            std::io::Write::write_all(&mut opts.open(&tmp).map_err(err)?, text.as_bytes()).map_err(err)?;
            std::fs::rename(&tmp, &path).map_err(err)
        }
    }

    /// Keeps `name` as `to` instead (a damaged file set aside before it is overwritten).
    pub(crate) fn rename(&self, name: &str, to: &str) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let s = web::local().ok_or("no browser storage")?;
            let text = self.read(name).ok_or_else(|| format!("{name} is not there"))?;
            s.set_item(&format!("{}{to}", self.root), &text).map_err(|_| "the browser's storage is full".to_string())?;
            _ = s.remove_item(&format!("{}{name}", self.root));
            Ok(())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (a, b) = self.path(name).zip(self.path(to)).ok_or("no settings folder")?;
            std::fs::rename(a, b).map_err(|e| e.to_string())
        }
    }

    /// Deletes `name` (nothing happens when it is not there).
    pub(crate) fn remove(&self, name: &str) {
        #[cfg(target_arch = "wasm32")]
        if let Some(s) = web::local() {
            _ = s.remove_item(&format!("{}{name}", self.root));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = self.path(name) {
            _ = std::fs::remove_file(p);
        }
    }

    /// The names of its files (not those in subfolders), sorted.
    pub(crate) fn list(&self) -> Vec<String> {
        #[cfg(target_arch = "wasm32")]
        let mut v: Vec<String> = {
            let Some(s) = web::local() else { return Vec::new() };
            (0..s.length().unwrap_or(0))
                .filter_map(|i| s.key(i).ok().flatten())
                .filter_map(|k| k.strip_prefix(&self.root).filter(|n| !n.contains('/')).map(str::to_string))
                .collect()
        };
        #[cfg(not(target_arch = "wasm32"))]
        let mut v: Vec<String> = self
            .root
            .as_ref()
            .and_then(|d| std::fs::read_dir(d).ok())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

/// Older browser builds kept the settings and channel lists under other keys: moves them, once.
#[cfg(target_arch = "wasm32")]
pub(crate) fn move_old_browser_keys() {
    let Some(s) = web::local() else { return };
    let keys: Vec<String> = (0..s.length().unwrap_or(0)).filter_map(|i| s.key(i).ok().flatten()).collect();
    for k in keys {
        let new = match k.strip_prefix("rustsdr.channels/") {
            Some(n) => format!("rustsdr/channels/{n}"),
            None if k == "rustsdr.settings" => "rustsdr/settings.json".into(),
            None => continue,
        };
        if let Ok(Some(v)) = s.get_item(&k)
            && s.set_item(&new, &v).is_ok()
        {
            _ = s.remove_item(&k);
        }
    }
}

/// `unix` (seconds) as a local date and time, in this computer's time zone.
pub(crate) fn local(unix: f64) -> chrono::DateTime<chrono::FixedOffset> {
    let utc = chrono::DateTime::from_timestamp(unix.floor() as i64, 0).unwrap_or_default();
    #[cfg(not(target_arch = "wasm32"))]
    let offset_s = chrono::Local.offset_from_utc_datetime(&utc.naive_utc()).local_minus_utc();
    #[cfg(target_arch = "wasm32")]
    let offset_s = -(js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(unix * 1e3)).get_timezone_offset() * 60.0) as i32;
    utc.with_timezone(&chrono::FixedOffset::east_opt(offset_s).unwrap_or(chrono::FixedOffset::east_opt(0).expect("zero offset")))
}

/// A local date and time as Unix seconds: none in a spring-forward gap (the browser moves it past
/// the gap instead), the earlier of two when the clocks go back.
pub(crate) fn from_local(n: chrono::NaiveDateTime) -> chrono::LocalResult<i64> {
    #[cfg(not(target_arch = "wasm32"))]
    return chrono::TimeZone::from_local_datetime(&chrono::Local, &n).map(|t| t.timestamp());
    #[cfg(target_arch = "wasm32")]
    {
        use chrono::{Datelike, Timelike};
        let d = js_sys::Date::new_with_year_month_day_hr_min_sec(n.year() as u32, n.month0() as i32, n.day() as i32, n.hour() as i32, n.minute() as i32, n.second() as i32);
        chrono::LocalResult::Single((d.get_time() / 1e3).floor() as i64)
    }
}

/// A file being picked, and what to do with it: [`App::choose_file`].
pub(crate) type Pick = (Pending<(String, Vec<u8>)>, fn(&mut App, String, Vec<u8>));

impl App {
    /// Saves `bytes` as a file the user picks, named `name`, and says where (or why not).
    /// True once saved.
    pub(crate) fn save_as(&mut self, name: &str, bytes: &[u8]) -> bool {
        match save_file(name, bytes) {
            Ok(Some(at)) => {
                self.toast(format!("Saved {at}"), false);
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.error(e);
                false
            }
        }
    }

    /// Lets the user pick a file (`what`, with extensions `exts`); `then` gets its name and
    /// contents once it is read (in the browser, a frame or more later).
    pub(crate) fn choose_file(&mut self, what: &str, exts: &[&str], then: fn(&mut App, String, Vec<u8>)) {
        let p = open_file(&self.ctx, what, exts);
        self.picks.push((p, then));
    }

    /// Hands picked files on; drops pickers that were closed without one.
    pub(crate) fn picks_frame(&mut self) {
        let mut i = 0;
        while i < self.picks.len() {
            match self.picks[i].0.check() {
                Got::Waiting => i += 1,
                Got::Done((name, bytes)) => {
                    let (_, then) = self.picks.remove(i);
                    then(self, name, bytes);
                }
                Got::Gone => _ = self.picks.remove(i),
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;

    pub(super) fn local() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    fn text(e: JsValue) -> String {
        e.as_string().unwrap_or_else(|| format!("{e:?}"))
    }

    pub(super) async fn fetch(url: &str, extra: &[(String, String)]) -> Result<Vec<u8>, String> {
        let w = web_sys::window().ok_or("no browser window")?;
        let headers = web_sys::Headers::new().map_err(text)?;
        // The browser asks for compression itself and refuses to be told.
        for (k, v) in extra.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("accept-encoding")) {
            headers.set(k, v).map_err(text)?;
        }
        let init = web_sys::RequestInit::new();
        init.set_headers(&headers);
        let request = web_sys::Request::new_with_str_and_init(url, &init).map_err(text)?;
        let resp: web_sys::Response = JsFuture::from(w.fetch_with_request(&request))
            .await
            .map_err(|_| format!("Could not download {url}: the site is offline, or it does not allow downloads from a web page (the desktop app has no such limit)"))?
            .dyn_into()
            .map_err(text)?;
        if !resp.ok() {
            return Err(format!("{url}: HTTP {}", resp.status()));
        }
        let buf = JsFuture::from(resp.array_buffer().map_err(text)?).await.map_err(text)?;
        Ok(js_sys::Uint8Array::new(&buf).to_vec())
    }

    /// fetch() for the AI providers: a JSON POST, answered with its status and JSON body.
    pub(crate) struct Fetch;

    impl sdr_ai::Http for Fetch {
        async fn post(&self, req: sdr_ai::Request) -> Result<(u16, serde_json::Value), String> {
            let w = web_sys::window().ok_or("no browser window")?;
            let headers = web_sys::Headers::new().map_err(text)?;
            headers.set("content-type", "application/json").map_err(text)?;
            for (k, v) in &req.headers {
                headers.set(k, v).map_err(text)?;
            }
            let init = web_sys::RequestInit::new();
            init.set_method("POST");
            init.set_headers(&headers);
            init.set_body(&JsValue::from_str(&req.body.to_string()));
            let request = web_sys::Request::new_with_str_and_init(&req.url, &init).map_err(text)?;
            let resp: web_sys::Response = JsFuture::from(w.fetch_with_request(&request))
                .await
                .map_err(|e| format!("{} (the provider may not accept calls from a web page, or the network is down)", text(e)))?
                .dyn_into()
                .map_err(text)?;
            let body = JsFuture::from(resp.text().map_err(text)?).await.map_err(text)?.as_string().unwrap_or_default();
            let json = serde_json::from_str(&body).map_err(|e| format!("unreadable reply (HTTP {}): {e}", resp.status()))?;
            Ok((resp.status(), json))
        }
    }

    /// Hands `bytes` to the browser as a download named `name`.
    pub(super) fn save(name: &str, bytes: &[u8]) -> Result<(), String> {
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
        let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).map_err(text)?;
        let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(text)?;
        let doc = web_sys::window().and_then(|w| w.document()).ok_or("no browser window")?;
        let a: web_sys::HtmlAnchorElement = doc.create_element("a").map_err(text)?.dyn_into().map_err(|_| "no link element")?;
        a.set_href(&url);
        a.set_download(name);
        a.click();
        web_sys::Url::revoke_object_url(&url).map_err(text)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn store_writes_reads_lists_and_renames() {
        let dir = std::env::temp_dir().join(format!("rustsdr-store-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let s = Store::at(dir.clone()).sub("places");
        assert_eq!(s.read("Home.json"), None);
        s.write("Home.json", "{}", false).unwrap();
        s.write("Car.json", "[1]", true).unwrap();
        s.write("Home.json", "{\"a\":1}", false).unwrap();
        assert_eq!(s.read("Home.json").as_deref(), Some("{\"a\":1}"), "replaced whole");
        assert_eq!(s.list(), ["Car.json", "Home.json"], "sorted, no temp files left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(s.path("Car.json").unwrap()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "private: this user only");
        }
        s.rename("Home.json", "Home.json.bad").unwrap();
        assert_eq!(s.read("Home.json"), None);
        assert!(s.rename("Home.json", "x").is_err());
        assert_eq!(s.list(), ["Car.json", "Home.json.bad"]);
        _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_time_keeps_the_instant() {
        let t = 1_700_000_000.0;
        assert_eq!(local(t).timestamp(), 1_700_000_000);
    }
}
