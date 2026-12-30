//! 🎯 Position (Tools): where this receiver is, worked out from fixed transmitters whose positions
//! are known (`sdr-position`): VOR bearings, DAB single-frequency-network delays (TDOA), cell frame
//! timing calibrated at a known place, and signal strength, each with its error ellipse on the Map
//! and combined. The decoders' `vor`, `dab_tii`, `dvbt_sfn` and `cell` events gather here while
//! they run.
//!
//! The transmitter list is never bundled: VOR navaids come from OurAirports (public domain) and
//! cells from OpenCellID (CC BY-SA 4.0, the user's own token), only when the user asks, or from a
//! CSV the user imports or rows typed in. They and the cell calibrations are kept in
//! `<config>/position/` (the browser's storage on the web).
//!
//! Workbench › Aircraft Doppler (`flyover.rs`, desktop) adds a fix from the Doppler curves of
//! aircraft a recording caught; the Satellite Doppler section (`position_sat.rs`) one from passes
//! of low-orbit satellites.
//!
//! The estimated position is the user's own: it stays in this window and on the Map unless
//! Settings › Network › "Share my estimated position" is on, which sends it to the MQTT broker and
//! to connected assistants (MCP).

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use crate::platform::{Download, Got, Pending, download, open_file};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use sdr_position::{Calibration, Collector, Kind, Method, Options, Report, Transmitter, db};
use serde_json::Value;

const DIR: &str = "position";
const TX_FILE: &str = "transmitters.json";
const CAL_FILE: &str = "calibration.json";
/// The OpenCellID token's name among the secrets.
#[cfg(not(target_arch = "wasm32"))]
const TOKEN: &str = "opencellid";
const BY_HAND: &str = "Added by hand";

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Navaids,
    #[cfg(not(target_arch = "wasm32"))]
    Cells,
}

/// The add/edit form, as typed.
#[derive(Clone, Default)]
struct Form {
    kind: Kind,
    id: String,
    name: String,
    at: String,
    freq_mhz: String,
    var_deg: String,
    eirp_dbm: String,
    delay_us: String,
    synchronised: bool,
}

impl Form {
    fn from(t: &Transmitter) -> Self {
        let o = |v: Option<f64>| v.map_or_else(String::new, |v| format!("{v}"));
        Form {
            kind: t.kind,
            id: t.id.clone(),
            name: t.name.clone(),
            at: format!("{:.6}, {:.6}", t.lat, t.lon),
            freq_mhz: o(t.freq_hz.map(|f| f / 1e6)),
            var_deg: o(t.mag_var_deg),
            eirp_dbm: o(t.eirp_dbm),
            delay_us: o(t.delay_us),
            synchronised: t.synchronised,
        }
    }

    /// The transmitter, or what is wrong with the form.
    fn transmitter(&self) -> Result<Transmitter, &'static str> {
        let opt = |s: &str| -> Result<Option<f64>, &'static str> {
            let s = s.trim();
            if s.is_empty() { Ok(None) } else { s.parse::<f64>().ok().filter(|v| v.is_finite()).map(Some).ok_or("a number field holds something else") }
        };
        let id = self.id.trim().to_ascii_uppercase();
        if id.is_empty() {
            return Err("give the id its measurements carry");
        }
        let (lat, lon) = crate::ui::location::parse(&self.at).ok_or("give the position, e.g. 55.676, 12.568")?;
        Ok(Transmitter {
            kind: self.kind,
            name: if self.name.trim().is_empty() { id.clone() } else { self.name.trim().into() },
            id,
            lat,
            lon,
            freq_hz: opt(&self.freq_mhz)?.map(|f| f * 1e6),
            mag_var_deg: opt(&self.var_deg)?,
            eirp_dbm: opt(&self.eirp_dbm)?,
            delay_us: opt(&self.delay_us)?,
            synchronised: self.synchronised,
            source: BY_HAND.into(),
        })
    }
}

/// The Position page's tabs: the answer, the ways to measure, and the transmitters they use.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Result,
    Measure,
    Transmitters,
}

#[derive(Default)]
pub(crate) struct Position {
    pub(crate) open: bool,
    tab: Tab,
    col: Collector,
    db: Vec<Transmitter>,
    loaded: bool,
    cal: Vec<Calibration>,
    report: Option<Report>,
    pub(crate) dirty: bool,
    solved_at: f64,
    #[cfg(not(target_arch = "wasm32"))]
    shared_at: f64,
    jobs: Vec<(Job, Download)>,
    import: Option<Pending<(String, Vec<u8>)>>,
    status: Option<String>,
    /// "Calibrate here": the known position as typed.
    known: String,
    #[cfg(not(target_arch = "wasm32"))]
    token: String,
    #[cfg(not(target_arch = "wasm32"))]
    mcc: String,
    form: Form,
    /// The hand-added row being edited (its index in `db`).
    editing: Option<usize>,
    /// Licence register rows for the form's frequency: (summary, position).
    #[cfg(not(target_arch = "wasm32"))]
    found: Vec<(String, (f64, f64))>,
    /// Wi-Fi and Bluetooth (BeaconDB or the user's access point list).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) nearby: super::position_wifi::Nearby,
    /// The acoustic fix and how many flyovers it came from, fused with the others.
    pub(crate) acoustic: Option<(sdr_position::Fix, usize)>,
    /// Satellite Doppler: measured passes, planned ones and the fix.
    pub(crate) sat: super::position_sat::SatFix,
}

/// A finished download as text: OpenCellID's comes gzipped.
fn job_text(job: Job, b: Vec<u8>) -> Result<String, String> {
    match job {
        Job::Navaids => Ok(String::from_utf8_lossy(&b).into_owned()),
        #[cfg(not(target_arch = "wasm32"))]
        Job::Cells => {
            use std::io::Read;
            let mut s = String::new();
            // shortcut: decompressed and parsed on the UI thread, once per download the user asked for.
            // Not gzip: the server's own message (a bad token) is shown instead.
            flate2::read::GzDecoder::new(b.as_slice()).take(1 << 30).read_to_string(&mut s).map_err(|_| String::from_utf8_lossy(&b).chars().take(200).collect::<String>())?;
            Ok(s)
        }
    }
}

/// A way to measure, with its details: in view in Advanced mode, folded under its title in Simple
/// mode; what it does shows on the title's hover.
pub(super) fn method(ui: &mut egui::Ui, title: &str, help: &str, body: impl FnOnce(&mut egui::Ui)) {
    if theme::advanced() {
        if theme::fold(ui, title, help) {
            body(ui);
        }
        return;
    }
    egui::CollapsingHeader::new(title).id_salt(("position-method", title)).default_open(false).show(ui, body).header_response.on_hover_text(help);
}

/// Map colours per method; the combined fix is red.
fn colour(m: Option<Method>) -> Color32 {
    match m {
        Some(Method::Bearings) => Color32::from_rgb(40, 110, 230),
        Some(Method::Tdoa) => Color32::from_rgb(230, 130, 20),
        Some(Method::Timing) => Color32::from_rgb(150, 70, 200),
        Some(Method::Strength) => Color32::from_gray(110),
        Some(Method::Wifi) => Color32::from_rgb(20, 150, 120),
        Some(Method::Acoustic) => Color32::from_rgb(20, 160, 120),
        Some(Method::Satellite) => Color32::from_rgb(200, 160, 20),
        None => Color32::from_rgb(220, 30, 30),
    }
}

/// "within 850 m" or "within 2.4 km" for a 95 % ellipse's long half-axis.
fn within(f: &sdr_position::Fix) -> String {
    let r = sdr_position::solve::K95 * f.ellipse.major_m;
    if r < 1000.0 { format!("within {r:.0} m") } else { format!("within {:.1} km", r / 1000.0) }
}

fn fix_text(f: &sdr_position::Fix) -> String {
    format!("{}  {} (95 %){}", crate::ui::location::format(f.lat, f.lon), within(f), if f.coarse { ", coarse" } else { "" })
}

/// What one method (or the combined fix) draws on the Map.
pub(crate) struct Layer {
    colour: Color32,
    label: String,
    centre: Option<(f64, f64)>,
    ring: Vec<(f64, f64)>,
    curve: Vec<(f64, f64)>,
}

/// The fixes with their 95 % ellipses and two-transmitter curves.
pub(crate) fn paint(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, layers: &[Layer]) {
    for l in layers {
        let stroke = Stroke::new(if l.label.starts_with("Combined") { 2.5 } else { 1.5 }, l.colour);
        for line in [&l.ring, &l.curve] {
            if line.len() > 1 {
                painter.add(egui::Shape::line(line.iter().map(|p| pt(p.0, p.1)).collect(), stroke));
            }
        }
        if let Some(c) = l.centre.map(|c| pt(c.0, c.1)) {
            painter.circle_filled(c, 4.0, l.colour);
            painter.circle_stroke(c, 4.0, Stroke::new(1.0, Color32::WHITE));
            painter.text(c + Vec2::new(7.0, -7.0), egui::Align2::LEFT_BOTTOM, &l.label, egui::FontId::proportional(11.5), l.colour);
        }
    }
}

impl App {
    /// A decoder event: the measurements the Position tab uses are kept (every tab, all the time).
    pub(crate) fn position_observe(&mut self, source: u32, kind: &str, p: &Value) {
        #[cfg(not(target_arch = "wasm32"))]
        self.workbench.flyover.hear(kind, p, unix_now());
        if kind == "sat_doppler" {
            self.position.sat.take(p);
        }
        if kind == "iridium" {
            self.position.sat.take_burst(p);
        }
        if matches!(kind, "vor" | "dab_tii" | "dvbt_sfn" | "cell" | "gsm") {
            let dial = self.decoder_dial();
            self.position.dirty |= self.position.col.observe_from(source, kind, p, dial, unix_now());
        }
    }

    /// Tests: a transmitter list (CSV) and decoder events, as if downloaded and heard.
    pub fn inject_position(&mut self, csv: &str, events: &[(&str, Value)]) {
        self.position.loaded = true;
        self.position.db = db::parse_csv(csv).unwrap_or_default();
        for (k, p) in events {
            self.position_observe(0, k, p);
        }
    }

    /// The fixes for the Map (nothing while the Position tab has not been used).
    pub(crate) fn position_layers(&self) -> Vec<Layer> {
        let Some(r) = &self.position.report else { return Vec::new() };
        let mut out: Vec<Layer> = r
            .methods
            .iter()
            .map(|m| Layer {
                colour: colour(Some(m.method)),
                label: m.method.name().into(),
                centre: m.fix.as_ref().map(|f| (f.lat, f.lon)),
                ring: m.fix.as_ref().map(sdr_position::Fix::ring).unwrap_or_default(),
                curve: m.hyperbola.clone(),
            })
            .filter(|l| l.centre.is_some() || !l.curve.is_empty())
            .collect();
        // Mirror places: drawn, but not a method's fix until one is settled.
        if let [_, _, ..] = self.position.sat.fixes.as_slice() {
            for (i, f) in self.position.sat.fixes.iter().enumerate() {
                let fix = super::position_sat::SatFix::as_fix(f);
                out.push(Layer { colour: colour(Some(Method::Satellite)), label: format!("Satellite Doppler, place {}", i + 1), centre: Some((f.lat, f.lon)), ring: fix.ring(), curve: Vec::new() });
            }
        }
        if let Some(c) = &r.combined {
            out.push(Layer { colour: colour(None), label: "Combined".into(), centre: Some((c.fix.lat, c.fix.lon)), ring: c.fix.ring(), curve: Vec::new() });
        }
        out
    }

    fn position_store(&self) -> Option<crate::platform::Store> {
        // Tests and other runs without the user's files (`audio` off) neither read nor write them.
        self.audio_enabled.then(|| crate::platform::Store::user().sub(DIR))
    }

    fn position_load(&mut self) {
        if std::mem::replace(&mut self.position.loaded, true) {
            return;
        }
        if let Some(s) = self.position_store() {
            // shortcut: read and parsed on the UI thread once (a country of cells is a few tens of MB); move to a thread if the hitch matters.
            self.position.db = s.read(TX_FILE).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            self.position.cal = s.read(CAL_FILE).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        }
    }

    fn position_save(&mut self, cal: bool) {
        self.position.dirty = true;
        let Some(s) = self.position_store() else { return };
        let (name, text) = if cal { (CAL_FILE, serde_json::to_string(&self.position.cal)) } else { (TX_FILE, serde_json::to_string(&self.position.db)) };
        if let Err(e) = text.map_err(|e| e.to_string()).and_then(|t| s.write(name, &t, false)) {
            self.error(e);
        }
    }

    /// New transmitters from a download or import: each source's old rows give way.
    fn position_take(&mut self, new: Vec<Transmitter>) {
        let n = new.len();
        let sources: std::collections::BTreeSet<String> = new.iter().map(|t| t.source.clone()).collect();
        for s in &sources {
            self.position.db.retain(|t| &t.source != s);
        }
        self.position.db.extend(new);
        self.position.status = Some(format!("{n} transmitters from {}", sources.into_iter().collect::<Vec<_>>().join(", ")));
        self.position_save(false);
    }

    fn position_poll(&mut self) {
        let mut i = 0;
        while i < self.position.jobs.len() {
            let got = match self.position.jobs[i].1.check() {
                Got::Waiting => {
                    i += 1;
                    continue;
                }
                Got::Done(r) => r,
                Got::Gone => Err("the download stopped".into()),
            };
            let job = self.position.jobs.remove(i).0;
            let parsed = got.and_then(|b| job_text(job, b)).and_then(|t| db::parse_csv(&t));
            match parsed {
                Ok(t) => self.position_take(t),
                Err(e) => self.position.status = Some(format!("Download failed: {e}")),
            }
        }
        match self.position.import.as_ref().map(Pending::check) {
            Some(Got::Done((name, bytes))) => {
                self.position.import = None;
                match db::parse_csv(&String::from_utf8_lossy(&bytes)) {
                    Ok(t) => self.position_take(t),
                    Err(e) => self.position.status = Some(format!("{name}: {e}")),
                }
            }
            Some(Got::Gone) => self.position.import = None,
            _ => {}
        }
    }

    /// Solves again when new measurements came in, at most once a second.
    fn position_solve(&mut self) {
        let now = unix_now();
        let p = &mut self.position;
        if p.dirty && now - p.solved_at >= 1.0 {
            (p.dirty, p.solved_at) = (false, now);
            p.report = Some(sdr_position::solve(&p.col, &p.db, &p.cal, &Options::default(), self.prefs.location, now));
            if let (Some(r), Some((f, n))) = (&mut p.report, p.acoustic.clone()) {
                r.add(Method::Acoustic, f, n);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let (Some(r), Some((f, n))) = (&mut p.report, p.nearby.fix.clone()) {
                r.add(Method::Wifi, f, n);
            }
            let used = p.sat.obs.len();
            match (&mut p.report, p.sat.fixes.as_slice()) {
                (Some(r), [f]) => r.add(Method::Satellite, super::position_sat::SatFix::as_fix(f), used),
                (Some(r), many @ [_, _, ..]) => r.methods.push(sdr_position::MethodResult {
                    method: Method::Satellite,
                    fix: None,
                    note: format!("{} mirror places fit: not combined until a pass of another satellite settles it", many.len()),
                    degenerate: false,
                    hyperbola: Vec::new(),
                    used,
                }),
                _ => {}
            }
        }
    }

    /// With "Share my estimated position" on: the combined fix every 10 s to MQTT and assistants.
    #[cfg(not(target_arch = "wasm32"))]
    fn position_share(&mut self) {
        let now = self.now;
        let Some(c) = self.position.report.as_ref().and_then(|r| r.combined.clone()) else { return };
        if now - self.position.shared_at < 10.0 {
            return;
        }
        self.position.shared_at = now;
        let accuracy = (sdr_position::solve::K95 * c.fix.ellipse.major_m).round();
        let methods: Vec<String> = c.methods.iter().map(|m| m.name().to_string()).collect();
        let payload = serde_json::json!({ "lat": c.fix.lat, "lon": c.fix.lon, "accuracy_m": accuracy, "methods": methods });
        self.mcp_event(&sdr_core::Event::Plugin(sdr_core::PluginEvent { source: 0, kind: "position_fix".into(), payload }));
        let mut values = serde_json::Map::new();
        values.insert("accuracy_m".into(), accuracy.into());
        let position = serde_json::json!({ "latitude": c.fix.lat, "longitude": c.fix.lon, "gps_accuracy": accuracy });
        let d = sdr_mqtt::ha::Device {
            key: "position/0/estimated".into(),
            name: "RustSDR estimated position".into(),
            manufacturer: "RustSDR".into(),
            model: "Position estimate".into(),
            values,
            cmd: None,
            position: position.as_object().cloned(),
        };
        let ha = &mut self.prefs.mqtt.ha;
        if let Some(link) = self.mqtt.link(ha) {
            link.send(ha.send(d, now));
        }
    }

    /// The opt-in switch, in Settings › Network.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn position_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Your estimated position", "Where the Position tool works out this receiver is, and who may see it") {
            return;
        }
        ui.checkbox(&mut self.prefs.share_position, "Share my estimated position")
            .on_hover_text("Off: the position the 🎯 Position tab works out stays in that tab and on the Map. On: its combined fix goes to your MQTT broker (as a device tracker) and to connected assistants every 10 s.");
    }

    pub(crate) fn position_frame(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        let share = self.prefs.share_position;
        #[cfg(target_arch = "wasm32")]
        let share = false;
        self.satfix_poll(ctx);
        if self.position.open || share {
            self.position_load();
            self.position_poll();
            #[cfg(not(target_arch = "wasm32"))]
            self.nearby_poll();
            self.satfix_solve();
            self.position_solve();
            if self.position.dirty {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if share {
            self.position_share();
        }
        if !self.position.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "position", "🎯  Position", &mut open, [980.0, 640.0], |app, ui| {
            theme::page(
                ui,
                "Position",
                "Where is this receiver? Worked out from transmitters whose places are known.",
                "From the bearings of two or more VORs, the delays between DAB transmitters of one network, cell timing against a calibration made at a known place, (roughly) signal strengths, satellite Doppler, and Wi-Fi networks. Start a way to measure under Measure; what it measures gathers under Where you are, from any tab.\n\nYour estimated position stays on this computer: it is not sent to MQTT or assistants unless you turn on Settings › Network › Share my estimated position.",
            );
            theme::tabs(
                ui,
                &mut app.position.tab,
                &[
                    (Tab::Result, "🎯 Where you are", "The fix from each way of measuring, combined, and what was measured"),
                    (Tab::Measure, "▶ Measure", "Start a way to measure: VOR, DAB, cell timing, satellite Doppler or Wi-Fi"),
                    (Tab::Transmitters, "📡 Transmitters", "The places of the VORs, DAB transmitters and cells the measurements are worked out from"),
                ],
            );
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.position.tab {
                Tab::Result => app.position_result(ui),
                Tab::Measure => app.position_measure(ui),
                Tab::Transmitters => app.position_transmitters_body(ui),
            });
        });
        self.position.open = open;
    }

    /// Where you are: each way's fix, the combined one, and what was measured.
    fn position_result(&mut self, ui: &mut egui::Ui) {
        let mut goto = None;
        match self.position.report.clone() {
            None => {
                ui.add_space(8.0);
                ui.label(RichText::new("Nothing measured yet.").strong());
                ui.label(RichText::new("Start a way to measure: what it hears gathers here.").color(theme::TEXT_DIM));
                ui.add_space(6.0);
                if ui.add(theme::primary("▶  Start measuring", false)).on_hover_text("Pick a way to measure: VOR, DAB, cell timing, satellite Doppler or Wi-Fi").clicked() {
                    self.position.tab = Tab::Measure;
                }
            }
            Some(r) if theme::fold(ui, "Your position", "Each way's fix and the combined one, with its 95 % circle") => {
                egui::Grid::new("position_fixes").num_columns(2).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
                    for m in &r.methods {
                        ui.label(RichText::new(m.method.name()).color(colour(Some(m.method))));
                        let text = match &m.fix {
                            Some(f) => fix_text(f),
                            None if m.degenerate => format!("no fix: {}", m.note),
                            None => m.note.clone(),
                        };
                        ui.label(text);
                        ui.end_row();
                    }
                    match &r.combined {
                        Some(c) => {
                            let names: Vec<&str> = c.methods.iter().map(|m| m.name()).collect();
                            ui.label(RichText::new("Combined").strong().color(colour(None))).on_hover_text(format!("From: {}", names.join(", ")));
                            ui.label(RichText::new(fix_text(&c.fix)).strong());
                            goto = Some((c.fix.lat, c.fix.lon));
                        }
                        None => {
                            ui.label(RichText::new("Combined").strong());
                            ui.label("no fix yet");
                        }
                    }
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(goto.is_some(), egui::Button::new("🗺  Show on map")).on_hover_text("The fixes and their 95 % ellipses on the Map").clicked() {
                        self.rig.dec.map_goto = goto;
                    }
                    if ui.button("Clear measurements").clicked() {
                        self.position.col = Collector::default();
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            self.position.nearby.fix = None;
                        }
                        (self.position.report, self.position.dirty) = (None, true);
                    }
                });
                if !theme::fold(ui, "Measurements", "What each decoder measured, and the transmitter it was matched to") {
                    return;
                }
                egui::Grid::new("position_rows").num_columns(4).spacing([16.0, 3.0]).striped(true).show(ui, |ui| {
                    for h in ["Method", "Heard", "Measured", "Transmitter"] {
                        ui.label(RichText::new(h).small().strong());
                    }
                    ui.end_row();
                    for w in &r.rows {
                        ui.label(RichText::new(w.method.name()).small());
                        ui.label(&w.label);
                        ui.label(&w.value);
                        match &w.transmitter {
                            Some(t) => ui.label(t),
                            None => ui.label(RichText::new("not in the list").color(theme::WARN)).on_hover_text("Add it under Transmitters (by hand or a download) to use this measurement"),
                        };
                        ui.end_row();
                    }
                });
            }
            Some(_) => {}
        }
    }

    /// The ways to measure: each starts its decoder or shows its own steps.
    fn position_measure(&mut self, ui: &mut egui::Ui) {
        let empty = self.position.report.is_none();
        let mut start = None;
        if theme::fold(ui, "Ways to measure", "Each decoder measures while it runs, in any tab. VOR, DAB and cell timing need the transmitters' places: download or import them under Transmitters.") {
            egui::Grid::new("position_ways").num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                for (i, (m, what, id, button)) in [
                    (Method::Bearings, "Radials of two or more VOR beacons (108–118 MHz)", "vor", "Start VOR"),
                    (Method::Tdoa, "Delays between DAB transmitters of one network", "dab", "Start DAB"),
                    (Method::Tdoa, "Delays between DVB-T transmitters of one network (wideband radio). The signal names no site: add each as a DVB-T transmitter with id MHz-path, 1 = the earliest", "dvbt", "Start DVB-T"),
                    (Method::Timing, "Mobile cell timing, after calibrating at a known place", "cellscan", "Start cell scan"),
                ]
                .into_iter()
                .enumerate()
                {
                    ui.label(RichText::new(m.name()).color(colour(Some(m))));
                    ui.label(RichText::new(what).color(theme::TEXT_DIM));
                    // The first way is the page's first step while nothing is measured.
                    let b = egui::Button::new(button);
                    let b = if empty && i == 0 { b.fill(theme::ACCENT.linear_multiply(0.5)) } else { b };
                    if ui.add(b).on_hover_text("Start this decoder on the radio of this tab").clicked() {
                        start = Some(id);
                    }
                    ui.end_row();
                }
            });
        }
        if let Some(id) = start {
            self.start_decoder(id);
        }
        self.position_sat_ui(ui);
        #[cfg(not(target_arch = "wasm32"))]
        self.position_wifi_ui(ui);
        self.position_calibrate_ui(ui);
    }

    fn position_calibrate_ui(&mut self, ui: &mut egui::Ui) {
        method(ui, "Calibrate here", "GSM and most LTE cells keep their own time. Where you know your position, store each cell's frame timing; elsewhere the change against it gives a fix. Base station clocks drift, so a calibration is used for 24 hours. Timings are compared only within one decoder run (one receive clock); the receiver's own clock error is taken out with the cells' carrier offset.", |ui| self.position_calibrate_body(ui));
    }

    fn position_calibrate_body(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("For cell timing: store each cell's timing where you know your position.").small().color(theme::TEXT_DIM));
        ui.horizontal_wrapped(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.position.known).hint_text("55.676, 12.568").desired_width(200.0));
            theme::named(r, "Known position");
            if let Some((la, lo)) = self.prefs.location
                && ui.button("Use my location").on_hover_text("Your location from the Map").clicked()
            {
                self.position.known = format!("{la:.6}, {lo:.6}");
            }
            let at = crate::ui::location::parse(&self.position.known);
            if ui.add_enabled(at.is_some(), egui::Button::new("Calibrate here")).clicked()
                && let Some(at) = at
            {
                let p = &mut self.position;
                let n = sdr_position::calibrate(&p.col, &p.db, at, &mut p.cal, unix_now());
                self.position_save(true);
                self.toast(if n == 0 { "No timed cell from the list heard yet: start the cell scan first".to_string() } else { format!("{n} cells calibrated here") }, n == 0);
            }
            let fresh = self.position.cal.iter().filter(|c| unix_now() - c.at_unix <= Options::default().calibration_max_age_s).count();
            ui.label(RichText::new(format!("{fresh} cells calibrated")).small().color(theme::TEXT_DIM));
        });
    }

    /// The transmitters' places: never bundled, downloaded when you ask, imported from a CSV, or typed in.
    fn position_transmitters_body(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
        for t in &self.position.db {
            *counts.entry(t.source.as_str()).or_default() += 1;
        }
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            if counts.is_empty() {
                ui.label("None yet: download a list, import a CSV or add them by hand.");
            }
            for (s, n) in &counts {
                ui.label(format!("{s}: {n}"));
                if ui.small_button("Remove").on_hover_text(format!("Forget the transmitters from {s}")).clicked() {
                    remove = Some(s.to_string());
                }
                ui.separator();
            }
        });
        if let Some(s) = remove {
            self.position.db.retain(|t| t.source != s);
            self.position_save(false);
        }
        let busy = |p: &Position, j: Job| p.jobs.iter().any(|x| x.0 == j);
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!busy(&self.position, Job::Navaids), egui::Button::new("Download VORs (OurAirports)")).on_hover_text("OurAirports' navaids.csv (about 2 MB, public domain): every VOR's frequency, ident, position and magnetic variation").clicked() {
                self.position.jobs.push((Job::Navaids, download(&ctx, db::NAVAIDS_URL)));
            }
            if ui.button("Import CSV…").on_hover_text("Columns: kind (vor, dab, dvbt, cell), id, name, lat, lon, and any of freq_hz, mag_var_deg, eirp_dbm, delay_us, synchronised. DAB rows may give eid, main and sub instead of id. OurAirports and OpenCellID files work too.").clicked() {
                self.position.import = Some(open_file(&ctx, "Transmitter list", &["csv", "txt"]));
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            ui.horizontal_wrapped(|ui| {
                ui.label("OpenCellID");
                if self.position.token.is_empty() {
                    self.position.token = self.ai_keys.get(TOKEN).cloned().unwrap_or_default();
                }
                let r = ui.add(egui::TextEdit::singleline(&mut self.position.token).password(true).hint_text("your API token").desired_width(180.0));
                theme::named(r, "OpenCellID token");
                let r = ui.add(egui::TextEdit::singleline(&mut self.position.mcc).hint_text("country code, e.g. 238").desired_width(150.0));
                theme::named(r, "Mobile country code");
                let mcc = self.position.mcc.trim().parse::<u16>().ok();
                let ready = mcc.is_some() && !self.position.token.trim().is_empty() && !busy(&self.position, Job::Cells);
                if ui.add_enabled(ready, egui::Button::new("Download cells")).on_hover_text("Every cell OpenCellID knows in that country (CC BY-SA 4.0). Needs your own free token from opencellid.org; it is kept with your other keys.").clicked()
                    && let Some(mcc) = mcc
                {
                    let token = self.position.token.trim().to_string();
                    self.ai_keys.insert(TOKEN.into(), token.clone());
                    if let Err(e) = self.save_secrets() {
                        self.error(e);
                    }
                    self.position.jobs.push((Job::Cells, download(&ctx, &db::opencellid_url(&token, mcc))));
                }
            });
        }
        if !self.position.jobs.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Downloading…").small().color(theme::TEXT_DIM));
            });
        }
        if let Some(s) = &self.position.status {
            ui.label(RichText::new(s).small().color(theme::TEXT_DIM));
        }
        self.position_form_ui(ui);
    }

    fn position_form_ui(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, if self.position.editing.is_some() { "Edit transmitter" } else { "Add a transmitter" }, "") {
            return;
        }
        let f = &mut self.position.form;
        egui::Grid::new("position_form").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
            ui.label("Kind");
            egui::ComboBox::from_id_salt("position_kind").selected_text(f.kind.name()).show_ui(ui, |ui| {
                for k in Kind::ALL {
                    ui.selectable_value(&mut f.kind, k, k.name());
                }
            });
            ui.end_row();
            let hint = match f.kind {
                Kind::Vor => "ident, e.g. KAS",
                Kind::Dab => "EID-MAIN-SUB, e.g. E0C1-3-1",
                Kind::Dvbt => "MHz-path, e.g. 546-2 (path 2 from the earliest)",
                Kind::Cell => "MCC-MNC-AREA-CELL or PCI123@6300",
                Kind::Other => "id",
            };
            for (label, text, hint) in [
                ("Id", &mut f.id, hint),
                ("Name", &mut f.name, "optional"),
                ("Position", &mut f.at, "55.676, 12.568"),
                ("Frequency MHz", &mut f.freq_mhz, "optional"),
                ("Magnetic variation °E", &mut f.var_deg, "VOR: west is negative"),
                ("EIRP dBm", &mut f.eirp_dbm, "optional"),
                ("Static delay µs", &mut f.delay_us, "network sites: optional"),
            ] {
                ui.label(label);
                let r = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(240.0));
                theme::named(r, label);
                ui.end_row();
            }
            ui.label("");
            ui.checkbox(&mut f.synchronised, "Synchronised cell (frame timing locked to the others)");
            ui.end_row();
        });
        let parsed = self.position.form.transmitter();
        ui.horizontal(|ui| {
            let label = if self.position.editing.is_some() { "Save" } else { "Add" };
            if ui.add_enabled(parsed.is_ok(), egui::Button::new(label)).clicked()
                && let Ok(t) = parsed.clone()
            {
                match self.position.editing.take().filter(|&i| i < self.position.db.len()) {
                    Some(i) => self.position.db[i] = t,
                    None => self.position.db.push(t),
                }
                self.position.form = Form::default();
                self.position_save(false);
            }
            if self.position.editing.is_some() && ui.button("Cancel").clicked() {
                (self.position.editing, self.position.form) = (None, Form::default());
            }
            if let Err(e) = &parsed
                && !self.position.form.id.is_empty()
            {
                ui.label(RichText::new(*e).small().color(theme::WARN));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Ok(f) = self.position.form.freq_mhz.trim().parse::<f64>()
                && ui.button("Look up in licence registers").on_hover_text("Licensed stations on this frequency in the registers downloaded in Settings › Licences, nearest your location first: their positions, not their TII codes").clicked()
                && let Some(cfg) = crate::app::config_dir()
            {
                let hits = sdr_licences::lookup(&cfg, (f * 1e6) as u64, 5_000, self.prefs.location, 8);
                self.position.found = hits.iter().filter_map(|l| Some((l.summary(), l.lat_lon?))).collect();
                if self.position.found.is_empty() {
                    self.position.status = Some("No licensed station with a position on that frequency in the downloaded registers".into());
                }
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut pick = None;
            for (s, at) in &self.position.found {
                ui.horizontal(|ui| {
                    if ui.small_button("Use").clicked() {
                        pick = Some(*at);
                    }
                    ui.label(RichText::new(s).small());
                });
            }
            if let Some((la, lo)) = pick {
                (self.position.form.at, self.position.found) = (format!("{la:.6}, {lo:.6}"), Vec::new());
            }
        }
        let mine: Vec<usize> = (0..self.position.db.len()).filter(|&i| self.position.db[i].source == BY_HAND).collect();
        if mine.is_empty() {
            return;
        }
        let (mut edit, mut delete) = (None, None);
        egui::Grid::new("position_mine").num_columns(4).spacing([12.0, 3.0]).striped(true).show(ui, |ui| {
            for &i in &mine {
                let t = &self.position.db[i];
                ui.label(t.kind.name());
                ui.label(format!("{} ({})", t.name, t.id));
                ui.label(crate::ui::location::format(t.lat, t.lon));
                ui.horizontal(|ui| {
                    if ui.small_button("Edit").clicked() {
                        edit = Some(i);
                    }
                    if ui.small_button("Delete").clicked() {
                        delete = Some(i);
                    }
                });
                ui.end_row();
            }
        });
        if let Some(i) = edit {
            (self.position.editing, self.position.form) = (Some(i), Form::from(&self.position.db[i]));
        }
        if let Some(i) = delete {
            self.position.db.remove(i);
            self.position.editing = None;
            self.position_save(false);
        }
    }
}
