//! Satellites on the map: where one is, its next orbit, the area that can hear it, the next passes
//! over you, one click to tune its downlinks (with Doppler correction), and an alarm before passes.
//! The list is built in plus the user's own satellites.json (`sdr_sat::catalogue`). Orbit elements
//! come from CelesTrak when you ask (and for satellites with an alarm, at most once a day) and are cached, unless
//! an entry carries its own TLE lines. Both go through `platform::Store` (the browser's storage on the web).

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_radio::Mode;
use sdr_sat::catalogue::{Downlink, Entry};
use sdr_sat::{Geo, Pass, Satellite};
use crate::platform::{Download, Got, Store};
use std::collections::{HashMap, HashSet};

const MAX_AGE_S: f64 = 24.0 * 3600.0;
/// Pass alarm: how long before the satellite comes up, and the lowest pass worth a notice.
const ALARM_LEAD_S: f64 = 5.0 * 60.0;
const ALARM_MIN_EL: f64 = 10.0;

pub(crate) fn tle_url(norad: u64) -> String {
    format!("https://celestrak.org/NORAD/elements/gp.php?CATNR={norad}&FORMAT=tle")
}

pub(crate) use super::decoders::unix_now;

pub(crate) fn cache_name(norad: u64) -> String {
    format!("{norad}.txt")
}

/// The orbit of `e`: its own TLE lines, else the download cached in `store`'s "tle" folder.
pub(crate) fn load_orbit(e: &Entry, store: &Store) -> Option<Satellite> {
    if let Some([l1, l2]) = &e.tle {
        return Satellite::from_tle(Some(e.name.clone()), l1, l2).ok();
    }
    let text = store.sub("tle").read(&cache_name(e.norad))?;
    sdr_sat::parse_tle(&text).into_iter().next()
}

/// The receiver mode for a downlink's `mode` text.
fn downlink_mode(d: &Downlink) -> Mode {
    match d.mode.to_ascii_lowercase().as_str() {
        "wfm" => Mode::Wfm,
        "am" => Mode::Am,
        "usb" => Mode::Usb,
        "lsb" => Mode::Lsb,
        "cw" => Mode::Cw,
        "dsb" => Mode::Dsb,
        _ => Mode::Nfm,
    }
}

/// The first pass of `passes` worth an alarm now, not yet in `done`.
fn alarm_due<'a>(passes: &'a [Pass], now: f64, done: &HashSet<i64>) -> Option<&'a Pass> {
    passes.iter().find(|p| {
        p.max_elevation >= ALARM_MIN_EL && p.rise > now && p.rise - now <= ALARM_LEAD_S && !done.contains(&(p.rise as i64))
    })
}

#[derive(Default)]
pub(crate) struct Space {
    pub(crate) sat: Option<Satellite>,
    status: String,
    fetching: Option<Download>,
    /// When each satellite's orbit was last downloaded this session (no second automatic try
    /// within a day when CelesTrak has nothing newer).
    fetched: HashMap<u64, f64>,
    /// Ground track for the next orbit and when it was computed.
    track: Vec<(f64, f64)>,
    passes: Vec<Pass>,
    pub(crate) computed: f64,
    /// Downlink (Hz) the selected VFO follows with Doppler correction.
    pub follow: Option<f64>,
    last_follow: f64,
    /// NORAD number of the satellite shown and tracked (0: the first in the list).
    selected: u64,
    /// The satellite list (built in + satellites.json), any error reading the user file, and that
    /// file's text when last read (re-read when it changes).
    pub(crate) cat: Vec<Entry>,
    cat_err: Option<String>,
    cat_read: (f64, Option<String>),
    /// Tests point this elsewhere; `None` = the user's (satellites.json, and the "tle" folder).
    pub(crate) store: Option<Store>,
    /// Pass alarms: orbit and passes per alarmed satellite (recomputed every 10 min), and the
    /// passes already announced (NORAD, rise).
    alarm: HashMap<u64, (Satellite, Vec<Pass>, f64)>,
    alerted: HashSet<(u64, i64)>,
    /// Set by the Update button to download now, ignoring the cache age.
    force_fetch: bool,
    /// Rise time of the pass picked in the pass table (its sky path is drawn); else the headline pass.
    pass_sel: Option<f64>,
}

/// What the map draws for the selected satellite.
pub(crate) struct SatOverlay {
    pub name: String,
    pub pos: Geo,
    pub track: Vec<(f64, f64)>,
    pub footprint: Vec<(f64, f64)>,
}

impl Space {
    /// The selected satellite's entry.
    pub(crate) fn entry(&self) -> Option<&Entry> {
        self.cat.iter().find(|e| e.norad == self.selected).or(self.cat.first())
    }

    pub(crate) fn store(&self) -> Store {
        self.store.clone().unwrap_or_else(Store::user)
    }

    /// Reads the list at start and whenever satellites.json changes (checked every 2 s).
    pub(crate) fn refresh_catalogue(&mut self, now: f64) {
        if !self.cat.is_empty() && now - self.cat_read.0 < 2.0 {
            return;
        }
        let text = self.store().read(USER_FILE);
        if self.cat.is_empty() || text != self.cat_read.1 {
            (self.cat, self.cat_err) = sdr_sat::catalogue::catalogue(text.as_deref());
            self.alarm.clear();
            // The entry may now carry other orbit lines: load the orbit again.
            self.sat = None;
            self.computed = 0.0;
        }
        self.cat_read = (now, text);
    }
}

const USER_FILE: &str = "satellites.json";

impl App {
    /// Tests: keep satellites.json and the orbit cache in `dir` instead of the config folder.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_satellites_dir(&mut self, dir: std::path::PathBuf) {
        self.space.store = Some(Store::at(dir));
        self.space.cat.clear();
    }

    /// Your satellites.json, created with an example entry if it does not exist yet: opened in
    /// the system's editor on the desktop; in the browser, a file you pick replaces it.
    pub(crate) fn edit_satellites(&mut self) {
        let store = self.space.store();
        if store.read(USER_FILE).is_none()
            && let Err(e) = store.write(USER_FILE, sdr_sat::catalogue::EXAMPLE, false)
        {
            return self.error(format!("Could not create {USER_FILE}: {e}"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = store.path(USER_FILE) {
            crate::ui::channel_lists::reveal(&path);
        }
        #[cfg(target_arch = "wasm32")]
        self.choose_file("Satellite list (satellites.json)", &["json"], |app, _, bytes| {
            let text = String::from_utf8_lossy(&bytes);
            match app.space.store().write(USER_FILE, &text, false) {
                Ok(()) => app.space.cat.clear(),
                Err(e) => app.error(e),
            }
        });
    }

    /// Per frame (from the main loop, so it works with the map closed): a notice a few minutes
    /// before each pass of an alarmed satellite that gets at least 10° up.
    // shortcut: alarms use the cached orbit and do not download a newer one; the panel shows its age.
    pub(crate) fn sat_alarms_poll(&mut self) {
        let Some(obs) = self.observer() else { return };
        if self.prefs.sat_alarms.is_empty() {
            return;
        }
        let now = unix_now();
        self.space.refresh_catalogue(now);
        let mut notes = Vec::new();
        for &norad in &self.prefs.sat_alarms {
            let sp = &mut self.space;
            let Some(e) = sp.cat.iter().find(|e| e.norad == norad) else { continue };
            if sp.alarm.get(&norad).is_none_or(|a| now - a.2 > 600.0) {
                let Some(sat) = load_orbit(e, &sp.store()) else { continue };
                let passes = sat.passes(obs, now, 24.0);
                sp.alarm.insert(norad, (sat, passes, now));
            }
            let (sat, passes, _) = &sp.alarm[&norad];
            let done: HashSet<i64> = sp.alerted.iter().filter(|a| a.0 == norad).map(|a| a.1).collect();
            if let Some(p) = alarm_due(passes, now, &done) {
                sp.alerted.insert((norad, p.rise as i64));
                let listen = e.downlinks.first().map(|d| format!(" · {} {}", d.label, fmt_hz(d.hz))).unwrap_or_default();
                notes.push((
                    format!("{} comes up {}", e.name, countdown(p.rise - now)),
                    format!("Up to {:.0}°, {}{listen}", p.max_elevation, path(sat, obs, p)),
                ));
            }
        }
        for (title, text) in notes {
            self.toast(format!("🔔 {title}: {text}"), false);
            #[cfg(not(target_arch = "wasm32"))]
            crate::ui::sweep::system_notice(&title, &text);
        }
    }

    /// Loads the selected satellite's orbit: its own TLE lines, else the cache. Alarmed
    /// satellites (the user asked for their passes) refresh themselves when the cache is old; the
    /// others download only when the user presses "Update orbit" (`force_fetch`).
    fn ensure_sat(&mut self) {
        self.space.refresh_catalogue(unix_now());
        let Some(e) = self.space.entry().cloned() else { return };
        let norad = e.norad;
        let alarmed = self.prefs.sat_alarms.contains(&norad);
        let sp = &mut self.space;
        if e.tle.is_some() {
            if sp.sat.is_none() {
                sp.sat = load_orbit(&e, &sp.store());
                if sp.sat.is_none() {
                    sp.status = "The TLE lines in your satellites.json could not be read.".into();
                }
            }
            return;
        }
        let cache = sp.store().sub("tle");
        if let Some(d) = &sp.fetching {
            match d.check() {
                Got::Done(Ok(bytes)) => {
                    sp.fetching = None;
                    let text = String::from_utf8_lossy(&bytes);
                    sp.sat = sdr_sat::parse_tle(&text).into_iter().next();
                    // Only real orbit data replaces the cache (not "No GP data found").
                    if sp.sat.is_some() {
                        let _ = cache.write(&cache_name(norad), &text, false);
                    }
                    sp.computed = 0.0;
                    sp.status = if sp.sat.is_some() {
                        String::new()
                    } else {
                        "The orbit data could not be read.".into()
                    };
                }
                Got::Done(Err(e)) => {
                    sp.fetching = None;
                    if sp.sat.is_none() {
                        sp.status = format!("Could not download the orbit data ({e}). Check the internet connection.");
                    }
                }
                Got::Gone => sp.fetching = None,
                Got::Waiting => {}
            }
            return;
        }
        if sp.sat.is_none()
            && let Some(text) = cache.read(&cache_name(norad))
        {
            sp.sat = sdr_sat::parse_tle(&text).into_iter().next();
        }
        let now = unix_now();
        let stale = sp.sat.as_ref().is_none_or(|s| now - s.epoch_unix() > MAX_AGE_S * 2.0);
        let tried = sp.fetched.get(&norad).is_some_and(|t| now - t < MAX_AGE_S);
        // Tests (no audio) never download or write the cache.
        let auto = self.audio_enabled && alarmed && stale && !tried && sp.status.is_empty();
        if sp.force_fetch || auto {
            sp.force_fetch = false;
            sp.fetched.insert(norad, now);
            sp.fetching = Some(crate::platform::download(&self.ctx, &tle_url(norad)));
            if sp.sat.is_none() {
                sp.status = "Downloading the orbit…".into();
            }
        }
    }

    /// The picked satellite's two TLE lines (its own, else the cached download).
    pub(crate) fn sat_tle(&self) -> Option<[String; 2]> {
        let e = self.space.entry()?;
        if let Some(t) = &e.tle {
            return Some(t.clone());
        }
        let text = self.space.store().sub("tle").read(&cache_name(e.norad))?;
        let mut lines = text.lines().map(str::trim).filter(|l| l.starts_with("1 ") || l.starts_with("2 "));
        Some([lines.next()?.to_string(), lines.next()?.to_string()])
    }

    fn observer(&self) -> Option<Geo> {
        self.prefs.location.map(|(lat, lon)| Geo {
            lat,
            lon,
            alt_km: 0.0,
        })
    }

    /// Per frame: keep the orbit loaded, refresh track and passes, follow Doppler.
    pub(crate) fn update_space(&mut self) {
        self.ensure_sat();
        let now = unix_now();
        let obs = self.observer();
        let Some(sat) = &self.space.sat else { return };
        if now - self.space.computed > 20.0 {
            self.space.track = sat
                .track(now - 10.0 * 60.0, now + 95.0 * 60.0, 30.0)
                .iter()
                .map(|g| (g.lat, g.lon))
                .collect();
            self.space.passes = obs
                .map(|o| sat.passes(o, now - 15.0 * 60.0, 24.0))
                .unwrap_or_default();
            self.space.passes.retain(|p| p.set > now);
            self.space.computed = now;
        }
    }

    /// Keeps the receiver on the followed satellite's Doppler-shifted frequency, whichever tab is
    /// in front (once a second).
    pub(crate) fn sat_follow(&mut self) {
        let now = unix_now();
        let obs = self.observer();
        let Some(sat) = &self.space.sat else { return };
        if let (Some(hz), Some(o)) = (self.space.follow, obs)
            && now - self.space.last_follow > 1.0
            && let Some(look) = sat.look(o, now)
        {
            self.space.last_follow = now;
            if look.elevation > -2.0 {
                self.tune_to(look.doppler(hz).round());
            }
        }
    }

    /// The satellite picked in the Map: its name, azimuth and elevation from your location now.
    pub(crate) fn sat_look_now(&self) -> Option<(String, f64, f64)> {
        let sat = self.space.sat.as_ref()?;
        let look = sat.look(self.observer()?, unix_now())?;
        let name = self.space.entry().map_or_else(|| sat.name.clone(), |e| e.name.clone());
        Some((name, look.azimuth, look.elevation))
    }

    pub(crate) fn sat_overlay(&self) -> Option<SatOverlay> {
        let sat = self.space.sat.as_ref()?;
        let pos = sat.position(unix_now())?;
        Some(SatOverlay {
            name: self.space.entry().map_or_else(|| sat.name.clone(), |e| e.name.clone()),
            pos,
            track: self.space.track.clone(),
            footprint: sdr_sat::footprint(pos, 72),
        })
    }

    pub(crate) fn apply_space(&mut self, a: SpaceAction) {
        match a {
            SpaceAction::EditList => self.edit_satellites(),
            SpaceAction::Alarm(norad, on) => {
                self.prefs.sat_alarms.retain(|&n| n != norad);
                if on {
                    self.prefs.sat_alarms.push(norad);
                }
                self.save_prefs();
            }
            SpaceAction::SelectSat(i) => {
                let sp = &mut self.space;
                sp.selected = i;
                sp.sat = None;
                sp.track.clear();
                sp.passes.clear();
                sp.status.clear();
                sp.fetching = None;
                sp.follow = None;
                sp.computed = 0.0;
                sp.pass_sel = None;
            }
            SpaceAction::SelectPass(rise) => self.space.pass_sel = Some(rise),
            SpaceAction::Fetch => {
                self.space.force_fetch = true;
                self.space.status.clear();
            }
            SpaceAction::Unfollow => self.space.follow = None,
            // The current VFO frequency is the downlink: nudge it for Doppler without changing mode,
            // so weather-satellite modes (wxsat APT/LRPT) and any other mode keep their settings.
            SpaceAction::Follow(hz) => {
                self.claim_radio("sat");
                self.space.follow = self.prefs.location.map(|_| hz);
            }
            SpaceAction::Tune(d) => {
                let hz = d.hz;
                if let Some(c) = self.selected_channel() {
                    let (id, mut s) = (c.id, c.settings.clone());
                    s.mode = downlink_mode(&d);
                    s.bandwidth_hz = d.bandwidth_hz.unwrap_or(if s.mode == Mode::Nfm { 15_000.0 } else { s.mode.default_bandwidth() });
                    self.send_settings(id, s);
                }
                self.tune_centred(hz);
                self.space.follow = self.prefs.location.map(|_| hz);
            }
        }
    }
}

pub(crate) enum SpaceAction {
    SelectSat(u64),
    SelectPass(f64),
    Fetch,
    Tune(Downlink),
    EditList,
    Alarm(u64, bool),
    Follow(f64),
    Unfollow,
}

/// "Today 21:42", "Tomorrow 03:10", "Tue 14:05", in local time.
fn clock(t: f64, now: f64) -> String {
    let (at, today) = (crate::platform::local(t), crate::platform::local(now));
    let day = match (at.date_naive() - today.date_naive()).num_days() {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        _ => at.format("%a").to_string(),
    };
    format!("{day} {}", at.format("%H:%M"))
}

/// "21:42" in local time.
fn hhmm(t: f64) -> String {
    crate::platform::local(t).format("%H:%M").to_string()
}

/// "in 25 min", "in 3 h 05 min".
fn countdown(secs: f64) -> String {
    let m = (secs / 60.0).ceil().max(0.0) as i64;
    if m < 60 {
        format!("in {m} min")
    } else {
        format!("in {} h {:02} min", m / 60, m % 60)
    }
}

/// Compass point for an azimuth in degrees (0 = north, 90 = east).
fn compass(az: f64) -> &'static str {
    const P: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    P[((az.rem_euclid(360.0) + 22.5) / 45.0) as usize % 8]
}

/// `sat.look` for the fixed times of a pass (rise, set, peak, the sky arc), remembered: the pass
/// list and sky chart are drawn every frame but their points only change with new passes.
fn pass_look(sat: &Satellite, obs: Geo, t: f64) -> Option<sdr_sat::Look> {
    // The orbit's epoch too: a new download of the same satellite must not get old answers.
    type Key = (u64, u64, u64, u64, u64);
    thread_local! {
        static SEEN: std::cell::RefCell<HashMap<Key, Option<sdr_sat::Look>>> = Default::default();
    }
    let key = (sat.norad_id, sat.epoch_unix().to_bits(), obs.lat.to_bits(), obs.lon.to_bits(), t.to_bits());
    SEEN.with_borrow_mut(|m| {
        if m.len() > 4096 {
            m.clear();
        }
        *m.entry(key).or_insert_with(|| sat.look(obs, t))
    })
}

/// "SW to NE": where a pass comes up and goes down.
fn path(sat: &Satellite, obs: Geo, p: &Pass) -> String {
    let at = |t| pass_look(sat, obs, t).map_or("?", |l| compass(l.azimuth));
    format!("{} to {}", at(p.rise), at(p.set))
}

/// How easy a pass is to hear, by its highest point: good (30° up or more), fair (10°), low.
fn quality(max_el: f64) -> (&'static str, egui::Color32) {
    if max_el >= 30.0 {
        ("good", *theme::GOOD)
    } else if max_el >= 10.0 {
        ("fair", *theme::TEXT)
    } else {
        ("low", *theme::TEXT_DIM)
    }
}

/// "55.3°N 9.9°E".
fn latlon(lat: f64, lon: f64) -> String {
    format!(
        "{:.1}°{} {:.1}°{}",
        lat.abs(),
        if lat >= 0.0 { "N" } else { "S" },
        lon.abs(),
        if lon >= 0.0 { "E" } else { "W" }
    )
}

/// The satellite section of the map's side panel, in the order you use it: which satellite, when it
/// is over you, what to listen to, all passes, then the housekeeping (your location, orbit data).
/// `map_centre` can become the user's location; `tuned_hz` is the selected receiver's frequency,
/// used to track Doppler on any mode.
pub(crate) fn space_panel(
    sp: &Space,
    location: Option<(f64, f64)>,
    ui: &mut egui::Ui,
    tuned_hz: Option<f64>,
    alarms: &[u64],
) -> Option<SpaceAction> {
    let mut action = None;
    let dim = |t: String| RichText::new(t).small().color(theme::TEXT_DIM);
    let open = theme::fold(ui, "Satellite", "Which satellite, and when it is over you next");
    let entry = sp.entry()?;
    if open {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("sat-pick")
                .width(ui.available_width().min(260.0))
                .selected_text(entry.name.as_str())
                .show_ui(ui, |ui| {
                    for e in &sp.cat {
                        let bell = if alarms.contains(&e.norad) { "🔔 " } else { "" };
                        if ui.selectable_label(e.norad == entry.norad, format!("{bell}{}", e.name)).clicked() && e.norad != entry.norad {
                            action = Some(SpaceAction::SelectSat(e.norad));
                        }
                    }
                })
                .response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Satellite"));
            if ui.button("✏  My satellites…").on_hover_text("Add satellites yourself: opens satellites.json in your editor (made with one example the first time). Each entry needs a NORAD number and a name; downlinks (label, hz, mode: fm, usb, lsb, cw, am, wfm) and two TLE lines are optional. Saved changes show up here at once.").clicked() {
                action = Some(SpaceAction::EditList);
            }
        });
        if let Some(e) = &sp.cat_err {
            ui.label(RichText::new(e).small().color(theme::WARN));
        }
        if !entry.about.is_empty() {
            ui.label(dim(entry.about.clone()));
        }
        ui.add_space(8.0);
    }

    let now = unix_now();
    let Some(sat) = sp.sat.as_ref() else {
        ui.label(if sp.fetching.is_some() { "Downloading its orbit…" } else { "No orbit data for it yet." });
        if !sp.status.is_empty() {
            ui.label(dim(sp.status.clone()));
        }
        if sp.fetching.is_none()
            && ui.button("⬇  Download orbit").on_hover_text("Download this satellite's orbit from CelesTrak (a few hundred bytes).").clicked()
        {
            action = Some(SpaceAction::Fetch);
        }
        return action;
    };
    let Some(obs) = location.map(|(lat, lon)| Geo { lat, lon, alt_km: 0.0 }) else {
        // Everything below (times, directions, Doppler) depends on where you are: ask first.
        ui.label(RichText::new("Where are you?").strong());
        ui.label(dim("Pass times, directions and Doppler correction need it: press Set your location above the map.".into()));
        return action;
    };

    // The headline: overhead now, or the next pass worth listening to.
    let current = sp.passes.iter().find(|p| p.rise <= now && now < p.set);
    let next_good = sp.passes.iter().find(|p| p.rise > now && p.max_elevation >= 30.0);
    let headline = current.or(next_good).or(sp.passes.first());
    if open {
        if let Some(l) = sat.look(obs, now).filter(|l| l.elevation > 0.0) {
            ui.label(RichText::new(format!("Overhead now · {:.0}° up in the {}", l.elevation, compass(l.azimuth))).size(16.0).strong().color(theme::GOOD))
                .on_hover_text("How high above the horizon it is, and which way to look or point a directional antenna.");
            if let Some(p) = current {
                ui.label(dim(format!("Goes down in the {} at {} ({})", path(sat, obs, p).rsplit(' ').next().unwrap_or(""), hhmm(p.set), countdown(p.set - now))));
            }
        } else if let Some(p) = headline {
            ui.label(dim(if p.max_elevation >= 30.0 { "Next good pass".into() } else { "Next pass".into() }));
            ui.label(RichText::new(format!("{}  ·  {}", clock(p.rise, now), countdown(p.rise - now))).size(16.0).strong());
            ui.label(format!("{:.0} min · up to {:.0}° · {}", (p.set - p.rise) / 60.0, p.max_elevation, path(sat, obs, p)))
                .on_hover_text("How long it is above your horizon, how high it gets (90° is straight overhead; 30° or more is easy to hear), and where it comes up and goes down.");
        } else {
            ui.label(dim("No passes over you in the next 24 hours.".into()));
        }
        let mut on = alarms.contains(&entry.norad);
        if ui
            .checkbox(&mut on, "🔔  Tell me 5 min before each pass")
            .on_hover_text("A notice (also from the system when RustSDR is in the background) five minutes before every pass that gets at least 10° up. Works while the map is closed.")
            .changed()
        {
            action = Some(SpaceAction::Alarm(entry.norad, on));
        }
        ui.add_space(8.0);
    }

    // What to do with it: the main action, right under the headline.
    let listen = theme::fold(ui, "Listen", "Tune to it and follow its Doppler shift while it passes");
    if listen && !entry.downlinks.is_empty() {
        for d in &entry.downlinks {
            let (label, hz) = (&d.label, d.hz);
            let mode = d.mode.to_ascii_uppercase();
            let following = sp.follow == Some(hz);
            let text = if following { format!("■  {label} · {} · following Doppler", fmt_hz(hz)) } else { format!("▶  {label} · {} {mode}", fmt_hz(hz)) };
            if ui
                .add(egui::Button::selectable(following, text))
                .on_hover_text("Tune the selected receiver to this downlink in its mode and keep correcting for Doppler shift (up to about ±10 kHz on 70 cm) while it passes. Click again to stop following.")
                .clicked()
            {
                action = Some(if following { SpaceAction::Unfollow } else { SpaceAction::Tune(d.clone()) });
            }
        }
    } else if listen {
        ui.label(dim("Tune it yourself or start a decoder in the Decode tab (the weather-satellite decoder tunes its own downlink), then turn on Doppler tracking here while it passes.".into()));
        if let Some(hz) = tuned_hz {
            let following = sp.follow.is_some();
            let text = if following { "■  Stop tracking Doppler".to_string() } else { format!("▶  Track Doppler on {}", fmt_hz(hz)) };
            if ui.add(egui::Button::selectable(following, text)).on_hover_text("Nudge the tuning to cancel the Doppler shift while the satellite passes.").clicked() {
                action = Some(if following { SpaceAction::Unfollow } else { SpaceAction::Follow(hz) });
            }
        }
    }
    ui.add_space(8.0);

    // Every pass; click one to see its path across the sky.
    if !sp.passes.is_empty() && theme::fold(ui, "Passes in the next 24 hours", "Click one to see its path across the sky") {
        let picked = sp.pass_sel.and_then(|r| sp.passes.iter().find(|p| (p.rise - r).abs() < 120.0)).or(headline);
        egui::Grid::new("passes").num_columns(4).spacing([12.0, 4.0]).show(ui, |ui| {
            for h in ["When", "Length", "Height", "Path"] {
                ui.label(dim(h.into()));
            }
            ui.end_row();
            for p in sp.passes.iter().take(8) {
                let (q, col) = quality(p.max_elevation);
                let on = picked.is_some_and(|s| s.rise == p.rise);
                if ui.selectable_label(on, clock(p.rise, now)).on_hover_text("Show this pass's path across the sky").clicked() {
                    action = Some(SpaceAction::SelectPass(p.rise));
                }
                ui.label(format!("{:.0} min", (p.set - p.rise) / 60.0));
                ui.label(RichText::new(format!("{:.0}° {q}", p.max_elevation)).color(col));
                ui.label(path(sat, obs, p));
                ui.end_row();
            }
        });
        if let Some(p) = picked {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Path across the sky, {}", clock(p.rise, now))).strong());
            ui.label(dim("Centre: straight overhead · edge: the horizon · green: comes up · red: goes down".into()));
            draw_sky_track(ui, sat, obs, p);
        }
    }

    // Housekeeping, out of the way.
    ui.add_space(6.0);
    let age_days = (now - sat.epoch_unix()) / 86_400.0;
    // Old orbit data is worth seeing in Simple mode too.
    if age_days > 7.0 && !theme::advanced() {
        ui.label(RichText::new(format!("Orbit data: {age_days:.0} days old (update it under More orbit details)")).small().color(theme::WARN));
    }
    theme::more(ui, "orbit details", |ui| {
        ui.horizontal_wrapped(|ui| {
            let age = if age_days < 1.0 { "less than a day".to_string() } else { format!("{age_days:.0} days") };
            let text = RichText::new(format!("Orbit data: {age} old")).small();
            ui.label(if age_days > 7.0 { text.color(theme::WARN) } else { text.color(theme::TEXT_DIM) })
                .on_hover_text("Positions drift as the orbit data ages; update it if it is more than a week old.");
            if sp.fetching.is_some() {
                ui.label(dim("downloading…".into()));
            } else if ui.small_button("Update").on_hover_text("Download this satellite's latest orbit from CelesTrak now.").clicked() {
                action = Some(SpaceAction::Fetch);
            }
        });
        if !sp.status.is_empty() {
            ui.label(dim(sp.status.clone()));
        }
        if let Some(p) = sat.position(now) {
            ui.label(dim(format!("Right now over {}, {:.0} km up (the dot on the map)", latlon(p.lat, p.lon), p.alt_km)));
        }
    });
    action
}

/// Draws a polar sky chart (north up, horizon at the edge, zenith at the centre) with the arc the
/// satellite traces from rise to set, as seen from `obs`, and the clock times where it comes up
/// and goes down.
fn draw_sky_track(ui: &mut egui::Ui, sat: &Satellite, obs: Geo, pass: &Pass) {
    use egui::{Align2, Color32, FontId, Pos2, Sense, Stroke, Vec2};
    let size = ui.available_width().clamp(160.0, 260.0);
    let (resp, painter) = ui.allocate_painter(Vec2::splat(size), Sense::hover());
    let c = resp.rect.center();
    let r = size * 0.38;
    // Horizon and elevation rings at 30° and 60°.
    for el in [0.0_f32, 30.0, 60.0] {
        painter.circle_stroke(c, r * (90.0 - el) / 90.0, Stroke::new(1.0, theme::TEXT_FAINT));
    }
    // Position on the chart for an azimuth/elevation, in degrees.
    let sky = |az: f64, el: f64| {
        let rad = r as f64 * (90.0 - el).max(0.0) / 90.0;
        let a = az.to_radians();
        Pos2::new(c.x + (rad * a.sin()) as f32, c.y - (rad * a.cos()) as f32)
    };
    for (az, lbl) in [(0.0, "N"), (90.0, "E"), (180.0, "S"), (270.0, "W")] {
        painter.text(sky(az, -6.0), Align2::CENTER_CENTER, lbl, FontId::proportional(11.0), *theme::TEXT_DIM);
    }
    let n = 60;
    let pts: Vec<Pos2> = (0..=n)
        .filter_map(|i| {
            let t = pass.rise + (pass.set - pass.rise) * i as f64 / n as f64;
            let l = pass_look(sat, obs, t)?;
            (l.elevation >= 0.0).then(|| sky(l.azimuth, l.elevation))
        })
        .collect();
    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, theme::ACCENT)));
    let down = Color32::from_rgb(230, 80, 80);
    for (p, t, col) in [(pts.first(), pass.rise, *theme::GOOD), (pts.last(), pass.set, down)] {
        if let Some(p) = p {
            painter.circle_filled(*p, 4.0, col);
            // Put the time on the side of the dot away from the centre, so it stays off the arc.
            let out = (*p - c).normalized() * 14.0;
            painter.text(*p + out, Align2::CENTER_CENTER, hhmm(t), FontId::proportional(11.0), col);
        }
    }
    if let Some(l) = pass_look(sat, obs, pass.peak) {
        let top = sky(l.azimuth, l.elevation);
        painter.circle_stroke(top, 3.0, Stroke::new(1.0, theme::TEXT));
        painter.text(top + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, format!("{:.0}°", l.elevation), FontId::proportional(11.0), *theme::TEXT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    // Embedded so the test never touches the network (the well-known 2008 ISS element set).
    const ISS_TLE: &str = "ISS (ZARYA)
1 25544U 98067A   08264.51782528 -.00002182  00000-0 -11606-4 0  2927
2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.72125391563537";

    #[test]
    fn alarm_fires_once_a_few_minutes_before_a_high_pass() {
        let pass = |rise: f64, el: f64| Pass { rise, peak: rise + 300.0, set: rise + 600.0, max_elevation: el };
        let passes = [pass(1_000.0, 5.0), pass(2_000.0, 40.0)];
        let mut done = HashSet::new();
        assert!(alarm_due(&passes, 1_000.0 - 200.0, &done).is_none(), "a low pass gets no alarm");
        assert!(alarm_due(&passes, 2_000.0 - 400.0, &done).is_none(), "too early");
        let p = alarm_due(&passes, 2_000.0 - 200.0, &done).expect("due");
        done.insert(p.rise as i64);
        assert!(alarm_due(&passes, 2_000.0 - 100.0, &done).is_none(), "only once");
    }

    #[test]
    fn pass_list_and_sky_track_render_for_a_known_tle() {
        let sat = sdr_sat::parse_tle(ISS_TLE).into_iter().next().unwrap();
        let here = (55.68_f64, 12.57_f64);
        let obs = Geo {
            lat: here.0,
            lon: here.1,
            alt_km: 0.0,
        };
        let passes = sat.passes(obs, sat.epoch_unix(), 24.0);
        assert!(!passes.is_empty(), "the TLE should yield passes over the day");
        // Remembered look-ups give what the orbit gives, the second time too.
        let peak = passes[0].peak;
        assert_eq!(pass_look(&sat, obs, peak), sat.look(obs, peak));
        assert_eq!(pass_look(&sat, obs, peak), sat.look(obs, peak));
        let sp = Space {
            sat: Some(sat),
            passes,
            selected: 0,
            cat: sdr_sat::catalogue::catalogue(None).0,
            ..Default::default()
        };
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            let _ = space_panel(&sp, Some(here), ui, Some(145.8e6), &[sdr_sat::ISS_ID]);
        });
        h.run();
        assert!(h.query_all_by_label_contains("APRS digipeater · 145.825").next().is_some(), "downlink buttons missing");
        assert!(h.query_all_by_label_contains("5 min before each pass").next().is_some(), "alarm toggle missing");
        assert!(
            h.query_all_by_label_contains("Path across the sky").next().is_some(),
            "sky-path caption missing"
        );
        assert!(
            h.query_all_by_label_contains("PASSES IN THE NEXT 24 HOURS").next().is_some()
                && h.query_all_by_label_contains(" min").next().is_some(),
            "pass table missing"
        );
    }
}
