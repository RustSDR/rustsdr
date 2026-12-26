//! Background decoding on a schedule (like OpenWebRX's background decoders): each job runs one
//! decoder on one of its bands, either every day between two times or during every pass of a
//! satellite that gets high enough. When a job starts, RustSDR remembers how you were tuned; when it
//! ends it stops the decoder and puts the tuning back. A job never interrupts a decoder you started
//! yourself, and if you change decoder while one runs, the job lets go without restoring anything.
//! Decoded lines land where they always do (Decoded, Transcript, saved pictures).

use super::decoders::{DECODERS, def};
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_ch_radio::Settings as RadioSettings;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum When {
    /// Every day from `start` to `end`, minutes after local midnight (end < start runs past midnight).
    Daily { start: u16, end: u16 },
    /// During passes of the satellite `norad` that reach `min_el` degrees.
    Passes { norad: u64, min_el: f64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Job {
    pub decoder: String,
    /// Index into the decoder's bands.
    pub band: usize,
    pub when: When,
    pub on: bool,
}

/// What a running job changed: its index, the source tab it runs on, its window (start, end, Unix s),
/// and the tuning to put back: radio centre and the selected receiver's id, offset and settings.
pub(crate) struct Active {
    job: usize,
    rig: usize,
    window: (f64, f64),
    restore: (f64, Option<(u32, f64, RadioSettings)>),
}

/// A pass: rise, set (Unix s) and highest elevation (°).
type PassWindow = (f64, f64, f64);

#[derive(Default)]
pub(crate) struct Schedule {
    pub(crate) open: bool,
    pub(crate) active: Option<Active>,
    /// Windows already run (job index, window key from `job_window`), so a stopped job is not restarted in them.
    done: HashSet<(usize, i64)>,
    checked: f64,
    /// Satellite pass windows per NORAD number and when they were computed.
    pub(crate) passes: std::collections::HashMap<u64, (Vec<PassWindow>, f64)>,
}

/// The window of a daily job that contains `now` (local time), if any, and the local date it opened on.
pub(crate) fn daily_window(start: u16, end: u16, now: f64) -> Option<(f64, f64, chrono::NaiveDate)> {
    let today = crate::platform::local(now).date_naive();
    daily_window_in(start, end, now, today, crate::platform::from_local)
}

/// `daily_window` with the time zone as `resolve` (local time to Unix s). The window opens once per
/// local date: at the first moment of an hour that repeats (autumn), or as long after a start that
/// does not exist as the clocks jumped (spring), and lasts `end - start` minutes.
fn daily_window_in(
    start: u16,
    end: u16,
    now: f64,
    today: chrono::NaiveDate,
    resolve: impl Fn(chrono::NaiveDateTime) -> chrono::LocalResult<i64>,
) -> Option<(f64, f64, chrono::NaiveDate)> {
    let len = if end > start { end - start } else { end + 1440 - start } as f64 * 60.0;
    let at = chrono::NaiveTime::from_hms_opt(start as u32 / 60, start as u32 % 60, 0)?;
    // Today's or yesterday's window (one that runs past midnight).
    [today, today.pred_opt()?].into_iter().find_map(|d| {
        let open = d.and_time(at);
        // In a gap: the start at yesterday's offset, which lands as far past the gap's end as the
        // start lay past its beginning, whatever the gap's length.
        let t = resolve(open).earliest().or_else(|| Some(resolve(open - chrono::Duration::days(1)).earliest()? + 86_400))? as f64;
        (t <= now && now < t + len).then_some((t, t + len, d))
    })
}

impl App {
    /// Tests: a daily job for `decoder` whose window is open now; `end_now` closes the running one.
    pub fn schedule_job_now(&mut self, decoder: &str) {
        use chrono::Timelike;
        let t = crate::platform::local(crate::ui::space::unix_now());
        let m = (t.hour() * 60 + t.minute()) as u16;
        self.prefs.schedule.push(Job { decoder: decoder.into(), band: 0, when: When::Daily { start: m, end: (m + 2) % 1440 }, on: true });
        self.schedule.checked = 0.0;
    }

    pub fn schedule_end_now(&mut self) {
        if let Some(a) = &mut self.schedule.active {
            a.window.1 = crate::ui::space::unix_now();
        }
        self.schedule.checked = 0.0;
    }

    /// Stop a job's decoder and put the tuning back.
    fn schedule_finish(&mut self, a: Active, title: &str) {
        self.stop_decoder();
        let (centre, rx) = a.restore;
        self.rig.engine.send(sdr_core::Command::SetFrequency { hz: centre });
        if let Some((id, off, s)) = rx {
            self.send_settings(id, s);
            self.set_offset(id, off);
        }
        self.toast(format!("Schedule: {title} finished; tuning put back."), false);
    }

    /// Tests: the decoder running now, if any.
    pub fn decoder_running(&self) -> Option<&'static str> {
        self.rig.dec.running
    }

    /// The window of job `j` that contains `now`, if any, and its key in `done`: the local date (in
    /// days) for a daily job, so it runs at most once per day even when the clocks go back, or the
    /// pass's rise.
    fn job_window(&mut self, j: &Job, now: f64) -> Option<((f64, f64), i64)> {
        use chrono::Datelike;
        match j.when {
            When::Daily { start, end } => daily_window(start, end, now).map(|w| ((w.0, w.1), w.2.num_days_from_ce() as i64)),
            When::Passes { norad, min_el } => self.pass_windows(norad, now)?.iter().find(|p| p.2 >= min_el && p.0 <= now && now < p.1).map(|p| ((p.0, p.1), p.0 as i64)),
        }
    }

    /// The passes of satellite `norad` from an hour ago to a day ahead (worked out again every 10
    /// min); none without its orbit, `None` without your location.
    pub(crate) fn pass_windows(&mut self, norad: u64, now: f64) -> Option<&[PassWindow]> {
        let loc = self.prefs.location?;
        let obs = sdr_sat::Geo { lat: loc.0, lon: loc.1, alt_km: 0.0 };
        self.space.refresh_catalogue(now);
        let sc = &mut self.schedule;
        if sc.passes.get(&norad).is_none_or(|p| now - p.1 > 600.0) {
            let sat = self.space.cat.iter().find(|e| e.norad == norad).and_then(|e| crate::ui::space::load_orbit(e, &self.space.store()));
            let list = sat.map(|s| s.passes(obs, now - 3600.0, 24.0).iter().map(|p| (p.rise, p.set, p.max_elevation)).collect()).unwrap_or_default();
            sc.passes.insert(norad, (list, now));
        }
        Some(&sc.passes[&norad].0)
    }

    /// The weather-satellite card: the next passes of the APT and LRPT satellites, and a switch that
    /// decodes every pass by itself (Schedule jobs: the decoder starts as the satellite rises and
    /// stops after it sets, and the tuning is put back).
    pub(crate) fn wx_passes_card(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t).small().color(theme::TEXT_DIM);
        let now = crate::ui::space::unix_now();
        self.space.refresh_catalogue(now);
        let sats = wx_sats(&self.space.cat);
        ui.label(RichText::new("Next passes").strong());
        for (norad, name, _) in &sats {
            let line = match self.pass_windows(*norad, now) {
                None => break,
                Some(p) => {
                    let next: Vec<String> = p.iter().filter(|p| p.1 > now && p.2 >= WX_MIN_EL).take(3).map(|p| format!("{} up to {:.0}°", crate::platform::local(p.0).format("%a %H:%M"), p.2)).collect();
                    if next.is_empty() { format!("{name}: none above {WX_MIN_EL:.0}° within a day, or its orbit is not downloaded yet (Map, satellite view)") } else { format!("{name}: {}", next.join(" · ")) }
                }
            };
            ui.label(RichText::new(line).monospace());
        }
        if self.prefs.location.is_none() {
            ui.label(dim("Set your location on the map to see when they pass."));
        }
        let ours = |j: &Job, n: u64| j.decoder == "wxsat" && matches!(j.when, When::Passes { norad, .. } if norad == n);
        let mut auto = !sats.is_empty() && sats.iter().all(|s| self.prefs.schedule.iter().any(|j| j.on && ours(j, s.0)));
        if ui.checkbox(&mut auto, "Decode every pass by itself").on_hover_text(format!("Starts this decoder as a satellite above rises (passes reaching {WX_MIN_EL:.0}° or higher) and stops it after it sets. The jobs are in the Schedule.")).changed() {
            if auto {
                for &(n, _, band) in &sats {
                    match self.prefs.schedule.iter_mut().find(|j| ours(j, n)) {
                        Some(j) => j.on = true,
                        None => self.prefs.schedule.push(Job { decoder: "wxsat".into(), band, when: When::Passes { norad: n, min_el: WX_MIN_EL }, on: true }),
                    }
                }
            } else {
                for i in (0..self.prefs.schedule.len()).rev() {
                    if sats.iter().any(|s| ours(&self.prefs.schedule[i], s.0)) {
                        let gone = self.prefs.schedule.remove(i);
                        self.schedule_removed(i, &gone);
                    }
                }
            }
            self.schedule.done.clear();
            self.save_prefs();
        }
        if auto {
            ui.label(dim("On: the Schedule starts the decoder at each pass and stops it after, while the radio runs and you are not decoding something else."));
        }
    }

    /// Turns the weather picture north up by itself, once 20 s of it show which way the satellite
    /// of the band decoded flew; without its orbit the picture stays as sent.
    pub(crate) fn wx_auto_flip(&mut self) {
        let Some((_, _, times)) = self.rig.dec.wx_scan().filter(|_| self.rig.dec.wx_flip.is_none()) else { return };
        let (t0, t1) = (times[0], times[times.len() - 1]);
        if t1 - t0 < 20.0 {
            return;
        }
        self.space.refresh_catalogue(crate::ui::space::unix_now());
        let band = self.rig.dec.band.get("wxsat").copied().unwrap_or(0);
        let sat = wx_sats(&self.space.cat)
            .into_iter()
            .find(|s| s.2 == band)
            .and_then(|s| self.space.cat.iter().find(|e| e.norad == s.0))
            .and_then(|e| crate::ui::space::load_orbit(e, &self.space.store()));
        let north = sat.and_then(|s| Some(s.position(t1)?.lat > s.position(t0)?.lat));
        self.rig.dec.wx_flip = Some(north.unwrap_or(false));
    }

    /// Every few seconds: end the running job when its window closes, or start the first job whose
    /// window is open (only with the radio running and no decoder of yours on).
    pub(crate) fn schedule_poll(&mut self) {
        let now = crate::ui::space::unix_now();
        if self.prefs.schedule.is_empty() || now - self.schedule.checked < 5.0 {
            return;
        }
        self.schedule.checked = now;
        if let Some(a) = &self.schedule.active {
            if a.rig != self.active {
                // The job's tab is in the background: judge it when it is shown again.
                return;
            }
            let id = self.prefs.schedule.get(a.job).map(|j| j.decoder.clone()).unwrap_or_default();
            if self.rig.dec.running != def(&id).map(|d| d.id) {
                // You changed decoder: the job lets go, nothing restored.
                self.schedule.active = None;
            } else if now >= a.window.1 {
                let a = self.schedule.active.take().expect("checked");
                self.schedule_finish(a, def(&id).map_or("?", |d| d.title));
            }
            return;
        }
        if !self.rig.running || self.rig.dec.running.is_some() {
            return;
        }
        let jobs = self.prefs.schedule.clone();
        for (i, j) in jobs.iter().enumerate().filter(|(_, j)| j.on) {
            let Some((w, key)) = self.job_window(j, now) else { continue };
            let Some(d) = def(&j.decoder) else { continue };
            if now >= w.1 - 10.0 || !self.schedule.done.insert((i, key)) {
                continue;
            }
            let rx = self.selected_channel().map(|c| (c.id, c.offset_hz, c.settings.clone()));
            self.schedule.active = Some(Active { job: i, rig: self.active, window: w, restore: (self.rig.center_hz, rx) });
            self.rig.dec.band.insert(d.id, j.band.min(d.bands().len().saturating_sub(1)));
            self.start_decoder(d.id);
            self.toast(format!("Schedule: started {} until {}.", d.title, clock(w.1)), false);
            break;
        }
    }

    pub(crate) fn schedule_frame(&mut self, ctx: &egui::Context) {
        if !self.prefs.schedule.is_empty() {
            self.schedule_poll();
            ctx.request_repaint_after(std::time::Duration::from_secs(5));
        }
        if !self.schedule.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "schedule", "🕑  Schedule", &mut open, [720.0, 560.0], |app, ui| app.schedule_body(ui));
        if !open {
            self.schedule.open = false;
        }
    }

    fn schedule_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t).small().color(theme::TEXT_DIM);
        theme::page(ui, "Schedule", "Run a decoder by itself at set times or on every satellite pass.", "For example FT8 every evening or Meteor weather pictures on every good pass. RustSDR starts it, then stops it and puts your tuning back. It waits while you are decoding something yourself, and only runs while the radio is on.");
        let add = ui.add(super::sweep::primary("➕  Add a job", false)).clicked();
        match &self.schedule.active {
            Some(a) => {
                let name = self.prefs.schedule.get(a.job).and_then(|j| def(&j.decoder)).map_or("?", |d| d.title);
                ui.label(RichText::new(format!("Running now: {name} until {}", clock(a.window.1))).color(theme::GOOD));
            }
            None if !self.rig.running => {
                ui.label(RichText::new("The radio is off: scheduled jobs wait until you press Start.").color(theme::WARN));
            }
            None if self.prefs.schedule.is_empty() => {
                ui.label(RichText::new("No jobs yet. Press Add a job: it starts as FT8 every evening, which you can change.").color(theme::TEXT_DIM));
            }
            None => {}
        }
        self.space.refresh_catalogue(crate::ui::space::unix_now());
        let sats: Vec<(u64, String)> = self.space.cat.iter().map(|e| (e.norad, e.name.clone())).collect();
        let mut remove = None;
        let mut changed = false;
        for (i, j) in self.prefs.schedule.iter_mut().enumerate() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    changed |= ui.checkbox(&mut j.on, "").on_hover_text("Run this job").changed();
                    let title = def(&j.decoder).map_or("?", |d| d.title);
                    egui::ComboBox::from_id_salt(("sched-dec", i)).selected_text(title).width(220.0).show_ui(ui, |ui| {
                        for d in DECODERS {
                            if ui.selectable_label(j.decoder == d.id, d.title).clicked() {
                                (j.decoder, j.band) = (d.id.to_string(), 0);
                                changed = true;
                            }
                        }
                    });
                    if let Some(d) = def(&j.decoder) {
                        let band = d.bands().get(j.band).map_or("?", |b| b.0);
                        egui::ComboBox::from_id_salt(("sched-band", i)).selected_text(band).width(200.0).show_ui(ui, |ui| {
                            for (k, b) in d.bands().iter().enumerate() {
                                changed |= ui.selectable_value(&mut j.band, k, b.0).changed();
                            }
                        });
                    }
                    if ui.small_button("✖").on_hover_text("Delete this job").clicked() {
                        remove = Some(i);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let daily = matches!(j.when, When::Daily { .. });
                    if ui.selectable_label(daily, "Every day").clicked() && !daily {
                        j.when = When::Daily { start: 19 * 60, end: 21 * 60 };
                        changed = true;
                    }
                    if ui.selectable_label(!daily, "During satellite passes").clicked() && daily {
                        j.when = When::Passes { norad: sats.get(1).map_or(sdr_sat::ISS_ID, |s| s.0), min_el: 20.0 };
                        changed = true;
                    }
                    match &mut j.when {
                        When::Daily { start, end } => {
                            for (label, m) in [("from", start), ("to", end)] {
                                ui.label(label);
                                let (mut h, mut mi) = (*m / 60, *m % 60);
                                let a = ui.add(egui::DragValue::new(&mut h).range(0..=23).custom_formatter(|v, _| format!("{v:02}")));
                                ui.label(":");
                                let b = ui.add(egui::DragValue::new(&mut mi).range(0..=59).speed(0.5).custom_formatter(|v, _| format!("{v:02}")));
                                if a.changed() || b.changed() {
                                    *m = h * 60 + mi;
                                    changed = true;
                                }
                            }
                            ui.label(dim("local time"));
                        }
                        When::Passes { norad, min_el } => {
                            let name = sats.iter().find(|s| s.0 == *norad).map_or("?", |s| s.1.as_str());
                            egui::ComboBox::from_id_salt(("sched-sat", i)).selected_text(name).width(200.0).show_ui(ui, |ui| {
                                for (n, s) in &sats {
                                    changed |= ui.selectable_value(norad, *n, s).changed();
                                }
                            });
                            ui.label("at least");
                            changed |= ui.add(egui::DragValue::new(min_el).range(0.0..=90.0).suffix("°")).changed();
                            ui.label(dim("up")).on_hover_text("Needs your location on the map, and the satellite's orbit downloaded");
                        }
                    }
                });
            });
        }
        if let Some(i) = remove {
            let gone = self.prefs.schedule.remove(i);
            self.schedule_removed(i, &gone);
            changed = true;
        }
        if add {
            self.prefs.schedule.push(Job { decoder: "ft8".into(), band: 0, when: When::Daily { start: 19 * 60, end: 21 * 60 }, on: true });
            changed = true;
        }
        if changed {
            self.schedule.done.clear();
            self.save_prefs();
        }
    }
}

impl Schedule {
    /// Source tab `i` was closed: a job running there ends with it, one on a later tab moves down.
    pub(crate) fn tab_closed(&mut self, i: usize) {
        match &mut self.active {
            Some(a) if a.rig == i => self.active = None,
            Some(a) if a.rig > i => a.rig -= 1,
            _ => {}
        }
    }


    /// Job `i` was deleted: the running job's index shifts down past it; if it was the running job,
    /// it is handed back to be ended.
    fn removed(&mut self, i: usize) -> Option<Active> {
        match self.active.as_mut() {
            Some(a) if a.job == i => self.active.take(),
            Some(a) => {
                a.job -= usize::from(a.job > i);
                None
            }
            None => None,
        }
    }
}

impl App {
    fn schedule_removed(&mut self, i: usize, gone: &Job) {
        let Some(a) = self.schedule.removed(i) else { return };
        let d = def(&gone.decoder);
        // Ended only if it still runs its decoder on the tab shown; otherwise it just lets go.
        if a.rig == self.active && self.rig.dec.running.is_some() && self.rig.dec.running == d.map(|d| d.id) {
            self.schedule_finish(a, d.map_or("?", |d| d.title));
        }
    }
}

/// Passes this high (°) are decoded by themselves: lower ones give little picture.
const WX_MIN_EL: f64 = 20.0;

/// The weather-satellite card's satellites: each one in the satellite list whose name starts an APT
/// or LRPT band of the card (NORAD number, name, band index).
fn wx_sats(cat: &[sdr_sat::catalogue::Entry]) -> Vec<(u64, String, usize)> {
    let Some(d) = def("wxsat") else { return Vec::new() };
    cat.iter().filter_map(|e| Some((e.norad, e.name.clone(), d.bands().iter().position(|b| matches!(b.3, "apt" | "lrpt") && b.0.starts_with(&e.name))?))).collect()
}

/// "21:42" in local time.
fn clock(t: f64) -> String {
    crate::platform::local(t).format("%H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};

    #[test]
    fn daily_windows_including_past_midnight() {
        let at = |h: u32, m: u32| Local.with_ymd_and_hms(2026, 12, 15, h, m, 0).single().unwrap().timestamp() as f64;
        let w = daily_window(19 * 60, 21 * 60, at(20, 0)).expect("inside");
        assert_eq!((w.0, w.1), (at(19, 0), at(21, 0)));
        assert!(daily_window(19 * 60, 21 * 60, at(21, 0)).is_none());
        assert!(daily_window(19 * 60, 21 * 60, at(18, 59)).is_none());
        // 23:00–01:00, at 00:30: opened yesterday 23:00.
        let w = daily_window(23 * 60, 60, at(0, 30)).expect("past midnight");
        assert_eq!(w.1 - w.0, 7200.0);
        assert_eq!(w.1, at(1, 0));
        assert_eq!(w.2, chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap());
    }

    /// A zone at UTC+1, UTC+2 in summer: 02:00–03:00 is skipped on 29 March and repeated on 25 October.
    fn cet(n: chrono::NaiveDateTime) -> chrono::LocalResult<i64> {
        use chrono::{LocalResult, NaiveDate, Timelike};
        let (spring, autumn) = (NaiveDate::from_ymd_opt(2026, 3, 29).unwrap(), NaiveDate::from_ymd_opt(2026, 10, 25).unwrap());
        let utc = |h: i64| n.and_utc().timestamp() - h * 3600;
        match (n.date(), n.hour()) {
            (d, 2) if d == spring => LocalResult::None,
            (d, 2) if d == autumn => LocalResult::Ambiguous(utc(2), utc(1)),
            _ if n > spring.and_hms_opt(2, 0, 0).unwrap() && n < autumn.and_hms_opt(2, 0, 0).unwrap() => LocalResult::Single(utc(2)),
            _ => LocalResult::Single(utc(1)),
        }
    }

    #[test]
    fn daily_window_on_dst_changes() {
        use chrono::NaiveDate;
        let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        let utc = |m, d, h, mi| day(m, d).and_hms_opt(h, mi, 0).unwrap().and_utc().timestamp() as f64;
        // Autumn: 02:15–02:45 opens at the first 02:15 (00:15 UTC) and not again at the second (01:15 UTC).
        let w = daily_window_in(135, 165, utc(10, 25, 0, 30), day(10, 25), cet).expect("first 02:30");
        assert_eq!(w, (utc(10, 25, 0, 15), utc(10, 25, 0, 45), day(10, 25)));
        assert!(daily_window_in(135, 165, utc(10, 25, 1, 30), day(10, 25), cet).is_none(), "second 02:30");
        // Spring: 02:15 does not exist, so the window opens an hour later, 03:15 local (01:15 UTC).
        let w = daily_window_in(135, 165, utc(3, 29, 1, 30), day(3, 29), cet).expect("spring");
        assert_eq!(w, (utc(3, 29, 1, 15), utc(3, 29, 1, 45), day(3, 29)));
        // A two-hour jump (UTC+0 to UTC+2, 01:00–03:00 skipped): 01:30 opens at 03:30 local (01:30 UTC).
        let troll = |n: chrono::NaiveDateTime| {
            use chrono::{LocalResult, Timelike};
            let t = n.and_utc().timestamp();
            match (n.date() == day(3, 29), n.hour()) {
                (true, 1 | 2) => LocalResult::None,
                (true, h) if h >= 3 => LocalResult::Single(t - 7200),
                _ => LocalResult::Single(t),
            }
        };
        let w = daily_window_in(90, 120, utc(3, 29, 1, 40), day(3, 29), troll).expect("two-hour gap");
        assert_eq!(w, (utc(3, 29, 1, 30), utc(3, 29, 2, 0), day(3, 29)));
    }

    /// Meteor-M N2-3 and N2-4 decode on their LRPT bands; MetOp (AHRPT, a dish) and the ISS do not.
    #[test]
    fn weather_satellites_find_their_bands() {
        let (cat, _) = sdr_sat::catalogue::catalogue(None);
        let sats: Vec<(u64, usize)> = wx_sats(&cat).into_iter().map(|s| (s.0, s.2)).collect();
        assert_eq!(sats, [(57166, 0), (59051, 1)]);
        assert!(wx_sats(&cat[..1]).is_empty());
    }

    #[test]
    fn deleting_a_job_keeps_the_running_one() {
        let active = |job| Active { job, rig: 0, window: (0.0, 1.0), restore: (0.0, None) };
        let mut s = Schedule { active: Some(active(2)), ..Default::default() };
        assert!(s.removed(0).is_none());
        assert_eq!(s.active.as_ref().map(|a| a.job), Some(1), "shifted down");
        assert!(s.removed(3).is_none());
        assert_eq!(s.active.as_ref().map(|a| a.job), Some(1), "deleting a later job changes nothing");
        assert_eq!(s.removed(1).map(|a| a.job), Some(1), "the running job is handed back to end");
        assert!(s.active.is_none());
    }
}
