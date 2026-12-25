//! The check for a newer RustSDR release: a plain GET of GitHub's "latest release" answer, at
//! start and then every day on the desktop (every 6 hours in the browser), unless switched off in
//! Settings › Window. A newer version shows a one-line notice until it is dismissed.

use super::theme;
use crate::app::App;
use crate::platform::{Download, Got};
use eframe::egui::{self, RichText};

const LATEST: &str = "https://api.github.com/repos/RustSDR/rustsdr/releases/latest";
const PAGE: &str = "https://github.com/RustSDR/rustsdr/releases/latest";
/// Seconds between automatic checks while the app stays open.
#[cfg(not(target_arch = "wasm32"))]
const EVERY: f64 = 24.0 * 3600.0;
#[cfg(target_arch = "wasm32")]
const EVERY: f64 = 6.0 * 3600.0;

/// A release newer than this build.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    /// "1.2.3", without the v.
    pub version: String,
    /// The release page.
    pub page: String,
    /// The package for this system, when the release has one.
    pub download: Option<String>,
}

/// The update check's state (not saved).
#[derive(Default)]
pub(crate) struct UpdateState {
    /// The check on its way; true when started by "Check now".
    pending: Option<(Download, bool)>,
    /// When (`egui` time) the last automatic check started.
    last: Option<f64>,
    /// The newest release, when newer than this build.
    pub found: Option<Release>,
    /// What "Check now" found.
    text: Option<String>,
}

/// "v1.2.3" or "1.2.3" as numbers; anything else is `None`.
fn version(tag: &str) -> Option<[u64; 3]> {
    let mut p = tag.trim().trim_start_matches('v').split('.').map(|n| n.parse::<u64>().ok());
    let v = [p.next()??, p.next()??, p.next()??];
    p.next().is_none().then_some(v)
}

/// `tag` is a later version than `than`; a tag that does not read is never later.
fn newer(tag: &str, than: &str) -> bool {
    version(tag).is_some_and(|t| version(than).is_none_or(|o| t > o))
}

/// The package for `os` and `arch` (`std::env::consts`), named as release.yml names them.
fn asset_for<'a>(assets: &'a [serde_json::Value], os: &str, arch: &str) -> Option<&'a str> {
    let end = match os {
        "macos" => format!("-macos-{arch}.zip"),
        "windows" => format!("-windows-{arch}.zip"),
        "linux" => format!("-linux-{arch}.tar.gz"),
        _ => return None,
    };
    assets.iter().find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(&end)))?["browser_download_url"].as_str()
}

/// What a check found: `Ok(Some)` a newer release, `Ok(None)` nothing newer (or a tag that does
/// not read), `Err` why it failed.
fn outcome(r: Result<Vec<u8>, String>, current: &str, os: &str, arch: &str) -> Result<Option<Release>, String> {
    let body = r.map_err(|e| if e.contains("404") { "No release published yet".to_string() } else { e })?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if !newer(tag, current) {
        return Ok(None);
    }
    let assets = v["assets"].as_array().map_or(&[][..], Vec::as_slice);
    Ok(Some(Release {
        version: tag.trim().trim_start_matches('v').to_string(),
        page: v["html_url"].as_str().unwrap_or(PAGE).to_string(),
        download: asset_for(assets, os, arch).map(str::to_string),
    }))
}

/// An automatic check is due: none yet, or the last one `every` seconds ago.
fn due(last: Option<f64>, now: f64, every: f64) -> bool {
    last.is_none_or(|l| now - l >= every)
}

impl App {
    fn update_start(&mut self, by_hand: bool) {
        self.win.update.pending = Some((crate::platform::download(&self.ctx, LATEST), by_hand));
    }

    /// Each frame: starts the automatic check when due, takes in a finished one.
    pub(crate) fn update_poll(&mut self) {
        let u = &mut self.win.update;
        // Not in tests (no sound): they never go online.
        if self.audio_enabled && self.prefs.window.check_updates && u.pending.is_none() {
            if due(u.last, self.now, EVERY) {
                u.last = Some(self.now);
                self.update_start(false);
            } else if let Some(l) = u.last {
                self.ctx.request_repaint_after(std::time::Duration::from_secs_f64((l + EVERY - self.now).max(1.0)));
            }
        }
        let u = &mut self.win.update;
        let Some((d, by_hand)) = &u.pending else { return };
        let by_hand = *by_hand;
        let r = match d.check() {
            Got::Waiting => return,
            Got::Done(r) => r,
            Got::Gone => Err("the check stopped".into()),
        };
        u.pending = None;
        match outcome(r, env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH) {
            Ok(Some(rel)) => {
                u.text = by_hand.then(|| format!("RustSDR v{} is available (you have {}).", rel.version, env!("CARGO_PKG_VERSION")));
                u.found = Some(rel);
            }
            Ok(None) => u.text = by_hand.then(|| format!("You have the newest version ({}).", env!("CARGO_PKG_VERSION"))),
            // The automatic check stays silent when offline.
            Err(e) => u.text = by_hand.then(|| if e.starts_with("No release") { e } else { format!("Could not check: {e}") }),
        }
    }

    /// The one-line notice of a newer version, until it is dismissed.
    pub(crate) fn update_bar(&mut self, ui: &mut egui::Ui) {
        let Some(rel) = self.win.update.found.clone() else { return };
        if !newer(&rel.version, &self.prefs.window.dismissed_update) {
            return;
        }
        egui::Panel::top("update")
            .frame(egui::Frame::new().fill(*theme::PANEL).inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("RustSDR v{} is available", rel.version)).strong().color(theme::GOOD));
                    links(ui, &rel);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Dismiss").on_hover_text("Hide this until a newer version comes out").clicked() {
                            self.prefs.window.dismissed_update = rel.version.clone();
                            self.save_prefs();
                        }
                    });
                });
            });
    }

    /// Settings › Window › Updates.
    pub(crate) fn update_settings(&mut self, ui: &mut egui::Ui) {
        let when = if cfg!(target_arch = "wasm32") { "when the page loads and every 6 hours" } else { "at start and once a day" };
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut self.prefs.window.check_updates, "Check for new versions")
                .on_hover_text(format!("Asks GitHub which RustSDR release is the newest, {when}. A plain request: nothing about you or this computer is sent."))
                .changed()
            {
                self.save_prefs();
            }
            if ui.add_enabled(self.win.update.pending.is_none(), egui::Button::new("Check now")).on_hover_text("Asks GitHub now which RustSDR release is the newest").clicked() {
                self.update_start(true);
            }
            if self.win.update.pending.is_some() {
                ui.spinner();
            }
        });
        if let Some(text) = &self.win.update.text {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(theme::TEXT_DIM));
                if let Some(rel) = &self.win.update.found {
                    links(ui, rel);
                }
            });
        }
    }
}

/// Where to get `rel`: the package for this system on the desktop; in the browser a reload,
/// which loads the newest build.
fn links(ui: &mut egui::Ui, rel: &Release) {
    #[cfg(not(target_arch = "wasm32"))]
    ui.hyperlink_to("Download", rel.download.as_deref().unwrap_or(&rel.page));
    #[cfg(target_arch = "wasm32")]
    {
        if ui.small_button("Reload").on_hover_text("Load the newest version of this page").clicked()
            && let Some(w) = web_sys::window()
        {
            _ = w.location().reload();
        }
        ui.hyperlink_to("Release page", &rel.page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A release answer with packages named as release.yml names them.
    fn answer(tag: &str) -> Vec<u8> {
        let assets: Vec<_> = ["macos-aarch64.zip", "macos-x86_64.zip", "windows-x86_64.zip", "linux-x86_64.tar.gz", "linux-x86_64.deb", "linux-aarch64.tar.gz", "linux-aarch64.deb", "web.zip"]
            .iter()
            .map(|s| serde_json::json!({ "name": format!("RustSDR-{tag}-{s}"), "browser_download_url": format!("https://example.invalid/{s}") }))
            .collect();
        serde_json::json!({ "tag_name": tag, "html_url": "https://example.invalid/page", "assets": assets }).to_string().into_bytes()
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(version("v1.2.3"), Some([1, 2, 3]));
        assert_eq!(version("0.10.0"), Some([0, 10, 0]));
        for junk in ["", "v", "nightly", "1.2", "1.2.3.4", "v1.x.3", "1.2.3-rc1"] {
            assert_eq!(version(junk), None, "{junk}");
        }
        assert!(newer("v0.10.0", "0.9.3") && newer("1.0.0", "0.99.99"));
        assert!(!newer("v0.9.3", "0.9.3") && !newer("0.9.2", "0.9.3"));
        assert!(!newer("nightly", "0.1.0"), "a junk tag is ignored");
        assert!(newer("0.2.0", ""), "nothing dismissed yet");
    }

    #[test]
    fn picks_the_package_for_each_system() {
        let v: serde_json::Value = serde_json::from_slice(&answer("v1.2.3")).unwrap();
        let a = v["assets"].as_array().unwrap();
        let url = |os, arch| asset_for(a, os, arch).map(|u| u.trim_start_matches("https://example.invalid/").to_string());
        assert_eq!(url("macos", "aarch64").as_deref(), Some("macos-aarch64.zip"));
        assert_eq!(url("macos", "x86_64").as_deref(), Some("macos-x86_64.zip"));
        assert_eq!(url("windows", "x86_64").as_deref(), Some("windows-x86_64.zip"));
        assert_eq!(url("linux", "x86_64").as_deref(), Some("linux-x86_64.tar.gz"));
        assert_eq!(url("linux", "aarch64").as_deref(), Some("linux-aarch64.tar.gz"));
        assert_eq!(url("windows", "aarch64"), None, "no package: the release page instead");
        assert_eq!(url("freebsd", "x86_64"), None);
    }

    #[test]
    fn outcomes() {
        let r = outcome(Ok(answer("v1.2.3")), "1.2.2", "windows", "aarch64").unwrap().unwrap();
        assert_eq!(r, Release { version: "1.2.3".into(), page: "https://example.invalid/page".into(), download: None });
        assert_eq!(outcome(Ok(answer("v1.2.3")), "1.2.2", "linux", "aarch64").unwrap().unwrap().download.as_deref(), Some("https://example.invalid/linux-aarch64.tar.gz"));
        assert_eq!(outcome(Ok(answer("v1.2.3")), "1.2.3", "linux", "x86_64"), Ok(None));
        assert_eq!(outcome(Ok(answer("junk")), "0.1.0", "linux", "x86_64"), Ok(None));
        assert_eq!(outcome(Err("HTTP status client error (404 Not Found) for url".into()), "0.1.0", "linux", "x86_64"), Err("No release published yet".into()));
        assert!(outcome(Err("offline".into()), "0.1.0", "linux", "x86_64").is_err());
        assert!(outcome(Ok(b"<html>".to_vec()), "0.1.0", "linux", "x86_64").is_err());
    }

    #[test]
    fn checks_at_start_then_on_the_interval() {
        assert!(due(None, 5.0, 86400.0));
        assert!(!due(Some(5.0), 86000.0, 86400.0));
        assert!(due(Some(5.0), 86405.0, 86400.0));
    }

    #[test]
    fn the_notice_shows_until_dismissed() {
        use crate::app::Options;
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440.0, 900.0))
            .build_eframe(|cc| App::new(cc, Options { open: None, audio: false }));
        assert!(h.state().prefs.window.check_updates, "on by default");
        h.state_mut().win.update.found = Some(Release { version: "99.0.0".into(), page: PAGE.into(), download: None });
        h.step();
        assert!(h.query_by_label("RustSDR v99.0.0 is available").is_some());
        h.get_by_label("Dismiss").click();
        h.step();
        h.step();
        assert!(h.query_by_label("RustSDR v99.0.0 is available").is_none());
        assert_eq!(h.state().prefs.window.dismissed_update, "99.0.0");
        // A newer one shows again.
        h.state_mut().win.update.found = Some(Release { version: "99.0.1".into(), page: PAGE.into(), download: None });
        h.step();
        assert!(h.query_by_label("RustSDR v99.0.1 is available").is_some());
    }
}
