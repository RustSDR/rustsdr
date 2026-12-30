//! The Position tab's "Satellite Doppler" section: the coming passes of satellites whose carrier the
//! `satdoppler` channel can follow, "Measure this pass" (a timer while the app runs: at the pass it
//! tunes the radio and starts the channel, and stops it after the satellite sets), the measured
//! Doppler curve against the one predicted for the map location, and the fix
//! (`sdr_sat::doppler_fix`) joined to the others as `Method::Satellite`. One pass leaves two mirror
//! places either side of the ground track: both are drawn, and neither goes into the combined fix
//! until another pass settles it. Orbits are the Map's (`space.rs`), downloaded on request only.
//! Iridium ring alerts heard by the Iridium card count too: each burst's frequency goes to the
//! Iridium satellite whose predicted Doppler fits (`doppler_fix::match_bursts`), once the Iridium
//! orbits are downloaded.

use super::decoders::{def, unix_now};
use super::space::{cache_name, load_orbit, tle_url};
use super::theme;
use crate::app::{App, fmt_hz};
use crate::platform::{Download, Got};
use eframe::egui::{self, Color32, RichText, Stroke};
use sdr_core::Command;
use sdr_sat::doppler_fix::{self, SatDoppler};
use sdr_sat::{Geo, Satellite};
use serde_json::Value;

/// Passes lower than this (°) give a large ellipse or several far-apart places.
const MIN_EL: f64 = 15.0;
/// Measurements kept, oldest dropped first (a pass is about 600–900).
const MAX_OBS: usize = 20_000;
/// The Iridium orbits' download key in `SatFix::downloads` (no satellite has NORAD 0) and file.
const IRIDIUM: u64 = 0;
const IRIDIUM_FILE: &str = "iridium-next.txt";
const IRIDIUM_URL: &str = "https://celestrak.org/NORAD/elements/gp.php?GROUP=iridium-NEXT&FORMAT=tle";

/// A satellite the `satdoppler` channel can follow: its downlink and how its carrier shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Usable {
    pub norad: u64,
    pub name: String,
    pub hz: f64,
    /// The channel's mode: carrier, bpsk, qpsk or fm.
    pub mode: &'static str,
    pub label: String,
}

/// A pass to measure: the satellite and its window (Unix s).
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    sat: Usable,
    rise: f64,
    set: f64,
}

#[derive(Default)]
pub(crate) struct SatFix {
    /// Every `sat_doppler` measurement heard, until "Clear passes".
    pub(crate) obs: Vec<SatDoppler>,
    /// Iridium ring alerts (satellite number, Unix s, Hz), matched to orbits at each solve.
    bursts: Vec<(u32, f64, f64)>,
    /// The last spot-beam centre heard: where to predict the Doppler from without a map location.
    beam: Option<Geo>,
    /// Passes waiting for their time, earliest first.
    plans: Vec<Plan>,
    /// The pass being measured and its channel, once the session made it.
    active: Option<(Plan, Option<u32>)>,
    /// The solver's places, best first; more than one is the mirror ambiguity.
    pub(crate) fixes: Vec<doppler_fix::Fix>,
    dirty: bool,
    solved_at: f64,
    downloads: Vec<(u64, Download)>,
    status: Option<String>,
}

impl SatFix {
    /// Keeps one `sat_doppler` event; false when it is not one.
    pub(crate) fn take(&mut self, p: &Value) -> bool {
        let Ok(o) = serde_json::from_value::<SatDoppler>(p.clone()) else { return false };
        if o.norad == 0 || !(o.freq_hz.is_finite() && o.freq_hz > 0.0 && o.unix_s.is_finite()) {
            return false;
        }
        self.obs.push(o);
        if self.obs.len() > MAX_OBS {
            self.obs.drain(..self.obs.len() - MAX_OBS);
        }
        self.dirty = true;
        true
    }

    /// Keeps an `iridium` ring alert's frequency and time, if it has them.
    pub(crate) fn take_burst(&mut self, p: &Value) {
        if p["satellite"] == false
            && let (Some(lat), Some(lon)) = (p["lat"].as_f64(), p["lon"].as_f64())
        {
            self.beam = Some(Geo { lat, lon, alt_km: 0.0 });
        }
        let (Some(sat), Some(t), Some(hz)) = (p["sat"].as_u64(), p["unix_s"].as_f64(), p["freq_hz"].as_f64()) else { return };
        // A channel started without the time gives seconds since its start: no use.
        if t > 1e9 && hz > 0.0 {
            self.bursts.push((sat as u32, t, hz));
            if self.bursts.len() > MAX_OBS {
                self.bursts.drain(..self.bursts.len() - MAX_OBS);
            }
            self.dirty = true;
        }
    }

    pub(crate) fn channel(&self) -> Option<u32> {
        self.active.as_ref().and_then(|a| a.1)
    }

    pub(crate) fn measuring(&self) -> bool {
        self.active.is_some()
    }

    /// The fix as the position fusion takes it.
    pub(crate) fn as_fix(f: &doppler_fix::Fix) -> sdr_position::Fix {
        let e = &f.ellipse;
        sdr_position::Fix::ellipse95(f.lat, f.lon, e.semi_major_m, e.semi_minor_m, e.angle_deg)
    }
}

/// The satellites of the list the channel can follow: the weather satellites by their APT or LRPT
/// band, and others by a downlink that is a carrier, a beacon or a mode the channel names.
pub(crate) fn usable(cat: &[sdr_sat::catalogue::Entry]) -> Vec<Usable> {
    let bands = def("wxsat").map_or(&[][..], |d| d.bands());
    cat.iter()
        .filter_map(|e| {
            if let Some(b) = bands.iter().find(|b| matches!(b.3, "apt" | "lrpt") && b.0.starts_with(&e.name)) {
                let (mode, kind) = if b.3 == "lrpt" { ("qpsk", "LRPT") } else { ("fm", "APT") };
                return Some(Usable { norad: e.norad, name: e.name.clone(), hz: b.1, mode, label: kind.into() });
            }
            e.downlinks.iter().find_map(|d| {
                let beacon = d.label.to_ascii_lowercase().contains("beacon");
                let mode = match d.mode.to_ascii_lowercase().as_str() {
                    "carrier" | "cw" => "carrier",
                    "bpsk" => "bpsk",
                    "qpsk" => "qpsk",
                    // Telemetry beacons heard in SSB are BPSK (FUNcube and its kind).
                    "usb" | "lsb" if beacon => "bpsk",
                    "fm" if beacon => "fm",
                    _ => return None,
                };
                Some(Usable { norad: e.norad, name: e.name.clone(), hz: d.hz, mode, label: d.label.clone() })
            })
        })
        .collect()
}

/// How far the carrier may wander from the downlink: the largest Doppler shift of a low orbit
/// (7.5 km/s), and for FM half the signal's width too.
fn span_hz(hz: f64, mode: &str) -> f64 {
    hz * 2.5e-5 + if mode == "fm" { 20e3 } else { 1.5e3 }
}

fn clock(t: f64) -> String {
    crate::platform::local(t).format("%a %H:%M").to_string()
}

impl App {
    /// The orbit of satellite `norad`: its list entry's, else a cached download.
    fn satfix_orbit(&mut self, norad: u64) -> Option<Satellite> {
        self.space.refresh_catalogue(unix_now());
        let store = self.space.store();
        match self.space.cat.iter().find(|e| e.norad == norad) {
            Some(e) => load_orbit(e, &store),
            None => sdr_sat::parse_tle(&store.sub("tle").read(&cache_name(norad))?).into_iter().next(),
        }
    }

    /// Every frame, tab open or not: start a planned pass when it comes, end it after the satellite
    /// sets, keep downloads moving and solve after new measurements.
    pub(crate) fn satfix_poll(&mut self, ctx: &egui::Context) {
        let now = unix_now();
        if self.position.sat.active.as_ref().is_some_and(|a| now >= a.0.set) {
            self.satfix_stop();
        }
        if self.position.sat.active.is_none()
            && let Some(i) = self.position.sat.plans.iter().position(|p| p.rise <= now)
        {
            let p = self.position.sat.plans.remove(i);
            if now < p.set - 30.0 {
                self.satfix_start(p);
            }
        }
        if let Some(next) = self.position.sat.plans.first().map(|p| p.rise) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((next - now).clamp(1.0, 30.0)));
        }
        if self.position.sat.active.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        let mut i = 0;
        while i < self.position.sat.downloads.len() {
            let got = match self.position.sat.downloads[i].1.check() {
                Got::Waiting => {
                    i += 1;
                    continue;
                }
                Got::Done(r) => r,
                Got::Gone => Err("the download stopped".into()),
            };
            let norad = self.position.sat.downloads.remove(i).0;
            let text = got.map(|b| String::from_utf8_lossy(&b).into_owned());
            let file = if norad == IRIDIUM { IRIDIUM_FILE.into() } else { cache_name(norad) };
            match text {
                // Only real orbit data replaces the cache (not "No GP data found").
                Ok(t) if !sdr_sat::parse_tle(&t).is_empty() => {
                    self.position.sat.dirty |= norad == IRIDIUM;
                    if let Err(e) = self.space.store().sub("tle").write(&file, &t, false) {
                        self.position.sat.status = Some(e);
                    }
                    self.schedule.passes.remove(&norad);
                    self.space.computed = 0.0;
                }
                Ok(_) => self.position.sat.status = Some(format!("CelesTrak has no orbit for NORAD {norad}")),
                Err(e) => self.position.sat.status = Some(format!("Orbit download failed: {e}")),
            }
        }
    }

    /// Solves again after new measurements, when no pass is being measured (at most every 2 s).
    pub(crate) fn satfix_solve(&mut self) {
        let now = unix_now();
        let s = &self.position.sat;
        if !s.dirty || s.active.is_some() || now - s.solved_at < 2.0 {
            return;
        }
        let norads: std::collections::BTreeSet<u64> = s.obs.iter().map(|o| o.norad).collect();
        let mut sats: Vec<Satellite> = norads.into_iter().filter_map(|n| self.satfix_orbit(n)).collect();
        let mut obs = self.position.sat.obs.clone();
        let near = self.prefs.location.map(|(lat, lon)| Geo { lat, lon, alt_km: 0.0 }).or(self.position.sat.beam);
        if let (false, Some(near)) = (self.position.sat.bursts.is_empty(), near) {
            let iridium = sdr_sat::parse_tle(&self.space.store().sub("tle").read(IRIDIUM_FILE).unwrap_or_default());
            obs.extend(doppler_fix::match_bursts(&self.position.sat.bursts, &iridium, near, sdr_ch_iridium::RA_HZ));
            sats.extend(iridium);
        }
        // shortcut: solved on the UI thread (some tens of ms per solve, once per pass); move to a thread if it hitches.
        let fixes = doppler_fix::solve(&obs, &sats, 0.0);
        let s = &mut self.position.sat;
        (s.dirty, s.solved_at, s.fixes) = (false, now, fixes);
        self.position.dirty = true;
    }

    fn satfix_start(&mut self, p: Plan) {
        let Some(dev) = self.rig.device.as_ref() else {
            self.position.sat.status = Some(format!("{} at {}: missed, no radio was open.", p.sat.name, clock(p.rise)));
            return;
        };
        let file = dev.driver == "file";
        let (hz, span) = (p.sat.hz, span_hz(p.sat.hz, p.sat.mode));
        let mut off = hz - self.rig.center_hz;
        // Away from the DC spike and the band edges, else move the radio.
        if off.abs() < 20e3 || off.abs() + span + 20e3 > 0.45 * self.rig.rate {
            if file {
                self.position.sat.status = Some(format!("{} is outside this recording.", fmt_hz(hz)));
                return;
            }
            self.claim_radio("satfix");
            off = self.rig.rate / 4.0;
            self.rig.engine.send(Command::SetFrequency { hz: hz - off });
        } else {
            self.claim_radio("satfix");
        }
        if !self.rig.running {
            self.rig.engine.send(Command::SetRunning(true));
        }
        let settings = serde_json::json!({ "norad": p.sat.norad, "name": p.sat.name, "rf_hz": hz, "unix": unix_now(), "mode": p.sat.mode, "span_hz": span });
        self.rig.engine.send(Command::AddChannel { plugin: "satdoppler".into(), offset_hz: off, settings });
        self.position.sat.status = None;
        self.toast(format!("Satellite Doppler: measuring {} until {}.", p.sat.name, clock(p.set)), false);
        self.position.sat.active = Some((p, None));
    }

    /// Ends the pass being measured (its channel goes) and solves with what it gave.
    pub(crate) fn satfix_stop(&mut self) {
        if let Some((_, id)) = self.position.sat.active.take() {
            if let Some(id) = id {
                self.rig.engine.send(Command::RemoveChannel { id });
            }
            self.position.sat.dirty = true;
        }
    }

    /// The session made a `satdoppler` channel: ours, or a stale one to remove.
    pub(crate) fn satfix_added(&mut self, id: u32) {
        match &mut self.position.sat.active {
            Some((_, ch @ None)) => *ch = Some(id),
            _ => self.rig.engine.send(Command::RemoveChannel { id }),
        }
    }

    /// The session removed our channel by itself (the source changed).
    pub(crate) fn satfix_removed(&mut self) {
        self.position.sat.active = None;
        self.position.sat.dirty = true;
    }

    pub(crate) fn position_sat_ui(&mut self, ui: &mut egui::Ui) {
        super::position::method(
            ui,
            "Satellite Doppler",
            "A low-orbit satellite's downlink slides in frequency as it passes, and the shape of the slide depends on where you are. Measure a few passes of the satellites below and their known orbits give your position, with no transmitter list.\n\nOne pass fits two mirror places either side of the satellite's track; a pass of another satellite settles it. The computer's clock must be right (NTP) and the orbits fresh (a day or two old).",
            |ui| self.position_sat_body(ui),
        );
    }

    fn position_sat_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        let now = unix_now();
        ui.label(dim("Measure passes of two satellites: their slide in frequency gives your place."));
        self.space.refresh_catalogue(now);
        let sats = usable(&self.space.cat);
        let store = self.space.store();
        let stale: Vec<u64> = sats.iter().filter(|s| self.space.cat.iter().find(|e| e.norad == s.norad).and_then(|e| load_orbit(e, &store)).is_none_or(|o| now - o.epoch_unix() > 2.0 * 86_400.0)).map(|s| s.norad).collect();
        let ctx = ui.ctx().clone();
        if !stale.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{} of {} satellites have no orbit or one older than two days.", stale.len(), sats.len())).small().color(theme::WARN));
                let busy = !self.position.sat.downloads.is_empty();
                if ui.add_enabled(!busy, egui::Button::new("Download orbits (CelesTrak)")).on_hover_text("Their element sets from celestrak.org, kept with the Map's satellite orbits").clicked() {
                    for n in stale {
                        self.position.sat.downloads.push((n, crate::platform::download(&ctx, &tle_url(n))));
                    }
                }
                if busy {
                    ui.spinner();
                }
            });
        }
        let mut rows: Vec<(Usable, f64, f64, f64)> = Vec::new();
        for s in &sats {
            match self.pass_windows(s.norad, now) {
                None => break,
                Some(p) => rows.extend(p.iter().filter(|p| p.1 > now && p.2 >= MIN_EL).map(|p| (s.clone(), p.0, p.1, p.2))),
            }
        }
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        if self.prefs.location.is_none() {
            ui.label(dim("Set a rough location on the Map to see the coming passes (it only predicts them; the fix does not use it)."));
            if ui.button("Open the Map").clicked() {
                self.show_map();
            }
        } else if rows.is_empty() {
            ui.label(dim(&format!("No pass above {MIN_EL:.0}° within a day, or the orbits are not downloaded yet.")));
        } else {
            let mut plan = None;
            let mut cancel = None;
            egui::Grid::new("satfix_passes").num_columns(4).spacing([14.0, 3.0]).striped(true).show(ui, |ui| {
                for h in ["Pass", "Highest", "Downlink", ""] {
                    ui.label(RichText::new(h).small().strong());
                }
                ui.end_row();
                for (s, rise, set, el) in rows.iter().take(8) {
                    ui.label(format!("{}  {}–{}", s.name, clock(*rise), crate::platform::local(*set).format("%H:%M")));
                    ui.label(format!("{el:.0}°"));
                    ui.label(format!("{} {} ({})", s.label, fmt_hz(s.hz), s.mode));
                    // Passes are worked out again every 10 min: the same one may move by a second.
                    let same = |p: &Plan| p.sat.norad == s.norad && (p.rise - rise).abs() < 120.0;
                    let active = self.position.sat.active.as_ref().is_some_and(|a| same(&a.0));
                    let planned = self.position.sat.plans.iter().position(same);
                    if active {
                        ui.label(RichText::new("measuring").color(theme::GOOD));
                    } else if let Some(i) = planned {
                        if ui.small_button("Cancel").on_hover_text("Do not measure this pass").clicked() {
                            cancel = Some(i);
                        }
                    } else if ui.small_button("Measure this pass").on_hover_text("At the pass (now if it has begun) RustSDR tunes the radio to the downlink and measures its carrier until the satellite sets").clicked() {
                        plan = Some(Plan { sat: s.clone(), rise: *rise, set: *set });
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = cancel {
                self.position.sat.plans.remove(i);
            }
            if let Some(p) = plan {
                let plans = &mut self.position.sat.plans;
                plans.push(p);
                plans.sort_by(|a, b| a.rise.total_cmp(&b.rise));
            }
        }
        if let Some((p, _)) = &self.position.sat.active {
            ui.label(RichText::new(format!("Measuring {} until {}. Keep RustSDR open and the radio free.", p.sat.name, clock(p.set))).color(theme::GOOD));
        }
        if !self.position.sat.plans.is_empty() {
            ui.label(RichText::new(format!("{} passes planned. RustSDR must stay open with the radio free at those times: it tunes the radio itself and stops what else uses it.", self.position.sat.plans.len())).small().color(theme::WARN));
        }
        self.satfix_iridium(ui);
        self.satfix_plot(ui);
        let fixes = self.position.sat.fixes.clone();
        let heard: std::collections::BTreeSet<&str> = self.position.sat.obs.iter().map(|o| o.name.as_str()).collect();
        if !self.position.sat.obs.is_empty() {
            ui.label(format!("{} measurements of {} satellites", self.position.sat.obs.len(), heard.len()));
        }
        match fixes.as_slice() {
            [] if self.position.sat.obs.is_empty() => {}
            [] => _ = ui.label(dim("No fix yet: too few measurements match a downloaded orbit.")),
            [f] => _ = ui.label(format!("Fix: {}  {} (95 %), {:.1} Hz misfit", crate::ui::location::format(f.lat, f.lon), within(f), f.residual_hz)),
            many => {
                ui.label(RichText::new(format!("{} places fit, either side of the satellite's track; measure a pass of another satellite to settle it. Not in the combined fix until then.", many.len())).color(theme::WARN));
                for (i, f) in many.iter().enumerate() {
                    ui.label(format!("Place {}: {}  {} (95 %)", i + 1, crate::ui::location::format(f.lat, f.lon), within(f)));
                }
            }
        }
        ui.horizontal(|ui| {
            if !(self.position.sat.obs.is_empty() && self.position.sat.bursts.is_empty()) && ui.button("Clear passes").on_hover_text("Forget every satellite measurement and its fix").clicked() {
                let s = &mut self.position.sat;
                (s.obs, s.bursts, s.fixes) = (Vec::new(), Vec::new(), Vec::new());
                self.position.dirty = true;
            }
            if self.position.sat.measuring() && ui.button("Stop measuring").clicked() {
                self.satfix_stop();
            }
        });
        if let Some(s) = &self.position.sat.status {
            ui.label(dim(s));
        }
    }

    /// Ring alerts heard on the Iridium card, and the Iridium orbits they need.
    fn satfix_iridium(&mut self, ui: &mut egui::Ui) {
        let n = self.position.sat.bursts.len();
        if n == 0 {
            return;
        }
        let have = self.space.store().sub("tle").read(IRIDIUM_FILE).is_some();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{n} Iridium ring alerts heard"));
            let busy = self.position.sat.downloads.iter().any(|d| d.0 == IRIDIUM);
            let label = if have { "Update Iridium orbits (CelesTrak)" } else { "Download Iridium orbits (CelesTrak)" };
            if ui.add_enabled(!busy, egui::Button::new(label)).on_hover_text("The Iridium NEXT element sets from celestrak.org, to tell which satellite sent each ring alert").clicked() {
                let ctx = ui.ctx().clone();
                self.position.sat.downloads.push((IRIDIUM, crate::platform::download(&ctx, IRIDIUM_URL)));
            }
        });
        if self.prefs.location.is_none() && self.position.sat.beam.is_none() {
            ui.label(RichText::new("Set a rough location on the Map, or wait for a spot-beam position, to tell the satellites apart.").small().color(theme::TEXT_DIM));
        }
    }

    /// The latest pass's measured points against the curve its orbit predicts for the map location,
    /// both about their own mean (the radio's frequency error drops out).
    fn satfix_plot(&mut self, ui: &mut egui::Ui) {
        let Some(last) = self.position.sat.obs.last().cloned() else { return };
        let pts: Vec<(f64, f64)> = self.position.sat.obs.iter().filter(|o| o.norad == last.norad && last.unix_s - o.unix_s < 1200.0).map(|o| (o.unix_s, o.freq_hz)).collect();
        if pts.len() < 2 {
            return;
        }
        let mean = pts.iter().map(|p| p.1).sum::<f64>() / pts.len() as f64;
        let (t0, t1) = (pts[0].0, pts[pts.len() - 1].0.max(pts[0].0 + 1.0));
        let at = self.prefs.location.map(|(lat, lon)| Geo { lat, lon, alt_km: 0.0 });
        let orbit = at.and_then(|_| self.satfix_orbit(last.norad));
        let predicted: Vec<(f64, f64)> = match (orbit, at) {
            (Some(o), Some(g)) => {
                let shift = |t: f64| o.look(g, t).map(|l| l.doppler(mean) - mean);
                let off = pts.iter().filter_map(|p| shift(p.0)).sum::<f64>() / pts.len() as f64;
                (0..=100).filter_map(|i| {
                    let t = t0 + (t1 - t0) * i as f64 / 100.0;
                    Some((t, shift(t)? - off))
                })
                .collect()
            }
            _ => Vec::new(),
        };
        let ys = pts.iter().map(|p| p.1 - mean).chain(predicted.iter().map(|p| p.1));
        let (lo, hi) = ys.fold((f64::MAX, f64::MIN), |a, y| (a.0.min(y), a.1.max(y)));
        let (lo, hi) = (lo - 1.0, hi + 1.0);
        let (resp, painter) = ui.allocate_painter(egui::vec2(ui.available_width().min(640.0), 120.0), egui::Sense::hover());
        let r = resp.rect;
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, theme::TEXT_DIM.gamma_multiply(0.4)), egui::StrokeKind::Inside);
        let pt = |t: f64, y: f64| egui::pos2(r.left() + ((t - t0) / (t1 - t0)) as f32 * r.width(), r.bottom() - ((y - lo) / (hi - lo)) as f32 * r.height());
        if predicted.len() > 1 {
            painter.add(egui::Shape::line(predicted.iter().map(|p| pt(p.0, p.1)).collect(), Stroke::new(1.5, Color32::from_rgb(200, 160, 20))));
        }
        for p in &pts {
            painter.circle_filled(pt(p.0, p.1 - mean), 1.5, *theme::ACCENT);
        }
        let font = egui::FontId::proportional(10.5);
        painter.text(r.left_top() + egui::vec2(4.0, 2.0), egui::Align2::LEFT_TOP, format!("{:+.0} Hz", hi), font.clone(), *theme::TEXT_DIM);
        painter.text(r.left_bottom() + egui::vec2(4.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{:+.0} Hz", lo), font, *theme::TEXT_DIM);
        let what = if predicted.is_empty() { "set a location on the Map for the predicted curve" } else { "line: predicted for your map location" };
        ui.label(RichText::new(format!("{}: measured carrier (dots) about {}; {what}", last.name, fmt_hz(mean))).small().color(theme::TEXT_DIM));
    }
}

/// "within 850 m" for a 95 % ellipse's long half-axis.
fn within(f: &doppler_fix::Fix) -> String {
    let r = f.ellipse.semi_major_m;
    if r < 1000.0 { format!("within {r:.0} m") } else { format!("within {:.1} km", r / 1000.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sat_doppler_events_are_collected() {
        let mut s = SatFix::default();
        let ev = serde_json::json!({ "norad": 57166, "name": "METEOR-M2 3", "unix_s": 1000.0, "freq_hz": 137.9e6, "snr_db": 20.0 });
        assert!(s.take(&ev) && s.obs.len() == 1 && s.dirty);
        assert!(!s.take(&serde_json::json!({ "norad": 57166 })), "incomplete");
        assert!(!s.take(&serde_json::json!({ "norad": 0, "name": "", "unix_s": 1.0, "freq_hz": 1e6, "snr_db": 1.0 })), "no satellite");
        assert!(!s.take(&serde_json::json!({ "norad": 1, "name": "", "unix_s": 1.0, "freq_hz": -1.0, "snr_db": 1.0 })), "no frequency");
        assert_eq!(s.obs.len(), 1);
        // Ring alerts: kept with their time, the beam centre remembered, untimed ones dropped.
        let ra = serde_json::json!({ "sat": 16, "beam": 3, "lat": 47.0, "lon": 9.0, "satellite": false, "freq_hz": 1_626_280_000.0, "unix_s": 1.8e9 });
        s.take_burst(&ra);
        s.take_burst(&serde_json::json!({ "sat": 16, "satellite": true, "lat": 50.0, "lon": 9.0, "freq_hz": 1_626_280_000.0, "unix_s": 3.0 }));
        assert_eq!((s.bursts.as_slice(), s.beam.map(|g| g.lat)), (&[(16, 1.8e9, 1_626_280_000.0)][..], Some(47.0)));
    }

    #[test]
    fn meteor_and_beacons_are_usable_the_iss_voice_is_not() {
        let (cat, _) = sdr_sat::catalogue::catalogue(None);
        let u = usable(&cat);
        let m3 = u.iter().find(|s| s.norad == 57166).expect("Meteor-M N2-3");
        assert_eq!((m3.hz, m3.mode), (137.9e6, "qpsk"));
        assert!(u.iter().any(|s| s.norad == 44909 && s.mode == "carrier"), "RS-44's CW beacon: {u:?}");
        assert!(!u.iter().any(|s| s.norad == sdr_sat::ISS_ID || s.norad == 38771), "{u:?}");
        assert!((span_hz(137.9e6, "fm") - 23_447.5).abs() < 1.0);
    }
}
