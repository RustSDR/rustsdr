//! Digital voice scan list and survey, shown inline on the digital-voice card. The scan list is
//! kept in the settings; the scanner ([`sdr_session::scan::Scanner`]) tunes each entry, dwells, and
//! stays while the decoder reports a call. The survey borrows the radio (like the FPV scan), sweeps
//! a band and names the protocol on each carrier with `sdr_ch_dmr::identify`. Receive only.

use super::scan;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use sdr_session::scan::Scanner;
use sdr_session::survey::Found;
use serde_json::Value;

/// Seconds on a quiet entry, and after the last call or message.
const DWELL_S: f64 = 2.0;
const HANG_S: f64 = 3.0;

/// One line of the scan list.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct ScanEntry {
    pub hz: f64,
    /// The decoder's protocol setting (dmr, dpmr, nxdn48, …); empty = auto.
    pub protocol: String,
    /// Colour code, RAN or NAC to stay for; calls with another code are passed over.
    pub code: Option<u16>,
    pub name: String,
    pub locked_out: bool,
}

/// A DSD+-style scan list: one frequency (MHz, or Hz) per line, optionally followed by a name;
/// `;` starts a comment, and a `;` before a frequency locks that line out.
pub(crate) fn parse_scan_list(text: &str) -> Vec<ScanEntry> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let locked_out = line.starts_with(';');
            let rest = line.trim_start_matches(';').trim_start();
            // A comma before a digit is a decimal comma ("446,00625"), any other ends the number.
            let end = rest
                .char_indices()
                .find(|&(i, c)| c.is_whitespace() || c == ';' || (c == ',' && !rest[i + 1..].starts_with(|d: char| d.is_ascii_digit())))
                .map_or(rest.len(), |(i, _)| i);
            let hz = crate::ui::freq::parse_freq(&rest[..end]).filter(|v| *v > 0.0)?;
            let name = rest[end..]
                .trim_start_matches([',', ';', ' ', '\t'])
                .trim()
                .to_string();
            Some(ScanEntry {
                hz,
                name,
                locked_out,
                ..Default::default()
            })
        })
        .collect()
}

/// Survey name ("D-Star") → the decoder's protocol setting ("dstar").
fn setting_of(protocol: &str) -> String {
    protocol.to_lowercase().replace('-', "")
}

/// "CC 1" / "RAN 12" → 1 / 12; "NAC F7E" → 0xF7E.
fn code_of(code: &str) -> Option<u16> {
    let (kind, v) = code.split_once(' ')?;
    u16::from_str_radix(v, if kind == "NAC" { 16 } else { 10 }).ok()
}

/// The colour code, RAN or NAC a `digital` event carries.
fn event_code(p: &Value) -> Option<u64> {
    ["color_code", "ran", "nac"]
        .iter()
        .find_map(|k| p[*k].as_u64())
}

pub(crate) struct DvScan {
    pub(crate) scanner: Option<Scanner>,
    add: String,
    from_mhz: f64,
    to_mhz: f64,
    pub(crate) found: Vec<Found>,
    note: String,
    survey: Option<scan::Run>,
}

impl Default for DvScan {
    fn default() -> Self {
        Self {
            scanner: None,
            add: String::new(),
            // The 70 cm band's repeater outputs (and the demo's DMR repeater).
            from_mhz: 438.0,
            to_mhz: 439.0,
            found: Vec::new(),
            note: String::new(),
            survey: None,
        }
    }
}

impl App {
    /// The scan-list entry being listened to.
    fn scan_entry(&self) -> Option<&ScanEntry> {
        self.prefs
            .scan_list
            .get(self.rig.dec.dvscan.scanner.as_ref()?.current()?)
    }

    /// The decoder's protocol setting: the scan entry's hint while scanning, else auto.
    pub(crate) fn scan_protocol(&self) -> String {
        self.scan_entry()
            .map(|e| e.protocol.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "auto".into())
    }

    /// A `digital` event from the decoder: holds the scanner while a call with the right code lasts.
    pub(crate) fn scan_heard(&mut self, p: &Value) {
        let want = self.scan_entry().and_then(|e| e.code);
        if want.is_some_and(|c| event_code(p).is_some_and(|x| x != c as u64)) {
            return;
        }
        let now = self.now;
        if let Some(s) = &mut self.rig.dec.dvscan.scanner {
            s.heard(
                now,
                matches!(p["kind"].as_str(), Some("voice_start" | "voice")),
            );
        }
    }

    /// Every frame: moves the scanner on, and takes in survey results.
    pub(crate) fn dvscan_poll(&mut self) {
        if self.rig.dec.running != Some("digital") {
            self.rig.dec.dvscan.scanner = None;
        }
        // The scan list is copied for the scanner only (this runs every frame, on every tab).
        let list: Vec<(f64, bool)> = if self.rig.dec.dvscan.scanner.is_some() {
            self.prefs.scan_list.iter().map(|e| (e.hz, e.locked_out)).collect()
        } else {
            Vec::new()
        };
        let now = self.now;
        if let Some((_, hz)) = self
            .rig
            .dec
            .dvscan
            .scanner
            .as_mut()
            .and_then(|s| s.tick(now, &list))
        {
            self.tune_centred(hz);
            if let Some(id) = self.rig.dec.channel {
                let settings = self.speech_settings();
                self.rig
                    .engine
                    .send(Command::SetChannelSettings { id, settings });
            }
        }
        if let Some(run) = &self.rig.dec.dvscan.survey {
            let msgs: Vec<scan::Msg> = run.rx.try_iter().collect();
            for msg in msgs {
                let st = &mut self.rig.dec.dvscan;
                match msg {
                    scan::Msg::Note(n) => st.note = n,
                    scan::Msg::Found(p) => {
                        let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
                        let (hz, peak) = (p["freq_hz"].as_f64().unwrap_or(0.0), p["power_db"].as_f64().unwrap_or(-200.0) as f32);
                        sdr_session::survey::merge(&mut st.found, hz, peak, s("what"), s("code"));
                        st.found.sort_by(|a, b| a.hz.total_cmp(&b.hz));
                        let found = std::mem::take(&mut self.rig.dec.dvscan.found);
                        self.heard_survey(&found);
                        self.rig.dec.dvscan.found = found;
                    }
                    scan::Msg::Done(err) => {
                        st.survey = None;
                        st.note = err.unwrap_or_else(|| {
                            format!("Survey stopped: {} carrier(s)", st.found.len())
                        });
                    }
                }
            }
        }
    }

    /// Scan list and survey, under the digital-voice card.
    pub(crate) fn dvscan_body(&mut self, ui: &mut egui::Ui, hw: bool) {
        ui.label(RichText::new("Scan list").strong());
        ui.add(
            egui::Label::new(
                RichText::new(format!("Tunes each line in turn for {DWELL_S:.0} s, stays while a call is heard (and {HANG_S:.0} s after), then moves on. Locked-out lines are skipped; a code makes it stay only for that colour code, RAN or NAC. Encrypted calls stay silent."))
                    .small()
                    .color(theme::TEXT_DIM),
            )
            .wrap(),
        );
        let current = self
            .rig
            .dec
            .dvscan
            .scanner
            .as_ref()
            .and_then(Scanner::current);
        let mut remove = None;
        egui::Grid::new("scan_list")
            .num_columns(6)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                let h = ui.spacing().interact_size.y;
                for (i, e) in self.prefs.scan_list.iter_mut().enumerate() {
                    if theme::off_screen(ui, h) {
                        ui.end_row();
                        continue;
                    }
                    let mhz = RichText::new(format!("{:.5} MHz", e.hz / 1e6)).monospace();
                    ui.label(if current == Some(i) {
                        mhz.color(theme::GOOD).strong()
                    } else {
                        mhz
                    });
                    ui.label(if e.protocol.is_empty() {
                        "auto"
                    } else {
                        &e.protocol
                    });
                    ui.label(e.code.map(|c| format!("code {c}")).unwrap_or_default());
                    ui.label(&e.name);
                    ui.checkbox(&mut e.locked_out, "Lock out")
                        .on_hover_text("Skip this line when scanning");
                    if ui
                        .small_button("✖")
                        .on_hover_text("Remove from the scan list")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        if let Some(i) = remove {
            self.prefs.scan_list.remove(i);
        }
        ui.horizontal(|ui| {
            let st = &mut self.rig.dec.dvscan;
            ui.add(egui::TextEdit::singleline(&mut st.add).hint_text("MHz").desired_width(90.0));
            if ui.button("➕  Add").on_hover_text("Add this frequency to the scan list").clicked()
                && let Some(e) = parse_scan_list(&st.add).pop()
            {
                st.add.clear();
                self.prefs.scan_list.push(e);
            }
            if ui
                .button("📂  Import…")
                .on_hover_text("A DSD+-style scan list: one frequency per line, ; for comments and locked-out lines")
                .clicked()
            {
                self.choose_file("Scan list", &["txt", "csv", "lst"], |app, _, bytes| {
                    let mut v = parse_scan_list(&String::from_utf8_lossy(&bytes));
                    app.toast(format!("{} frequencies imported", v.len()), false);
                    app.prefs.scan_list.append(&mut v);
                });
            }
            if self.rig.dec.dvscan.scanner.is_some() {
                if ui.button("■  Stop scan").clicked() {
                    self.rig.dec.dvscan.scanner = None;
                }
            } else if ui
                .add_enabled(!self.prefs.scan_list.is_empty(), egui::Button::new("▶  Scan"))
                .on_hover_text("Start the digital-voice decoder and scan the list")
                .clicked()
            {
                if self.rig.dec.running != Some("digital") {
                    self.start_decoder("digital");
                }
                self.rig.dec.dvscan.scanner = Some(Scanner::new(DWELL_S, HANG_S));
            }
        });
        ui.add_space(6.0);
        self.survey_body(ui, hw);
    }

    fn survey_body(&mut self, ui: &mut egui::Ui, hw: bool) {
        ui.label(RichText::new("Survey").strong());
        ui.add(
            egui::Label::new(
                RichText::new("Sweeps a band again and again, listens to each carrier for a moment and names its protocol (DMR, dPMR, NXDN, P25, YSF, D-Star, M17) with its colour code, NAC or RAN when a frame gives it. Receive only; the radio is busy until you stop.")
                    .small()
                    .color(theme::TEXT_DIM),
            )
            .wrap(),
        );
        let st = &mut self.rig.dec.dvscan;
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut st.from_mhz)
                    .speed(0.1)
                    .range(0.1..=6000.0)
                    .suffix(" MHz")
                    .max_decimals(3),
            );
            ui.label("to");
            ui.add(
                egui::DragValue::new(&mut st.to_mhz)
                    .speed(0.1)
                    .range(0.1..=6000.0)
                    .suffix(" MHz")
                    .max_decimals(3),
            );
        });
        ui.horizontal(|ui| {
            if let Some(run) = &self.rig.dec.dvscan.survey {
                if ui.button("■  Stop survey").clicked() {
                    run.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                ui.spinner();
            } else if ui
                .add_enabled(hw, egui::Button::new("🔍  Survey"))
                .on_disabled_hover_text("Needs a radio (or the demo), not a recording")
                .clicked()
            {
                self.claim_radio("digital");
                self.rig.dec.dvscan.scanner = None;
                let st = &mut self.rig.dec.dvscan;
                let (from, to) = (st.from_mhz * 1e6, st.to_mhz * 1e6);
                st.found.clear();
                st.note = "Sweeping…".into();
                let (run, job) = scan::start(self.ctx.clone(), survey_plan(from.min(to), from.max(to)));
                st.survey = Some(run);
                self.rig.engine.run_job(job);
            }
            ui.label(
                RichText::new(&self.rig.dec.dvscan.note)
                    .small()
                    .color(theme::TEXT_DIM),
            );
        });
        if self.rig.dec.dvscan.found.is_empty() {
            return;
        }
        let mut add = None;
        egui::Grid::new("survey")
            .striped(true)
            .num_columns(6)
            .spacing([12.0, 2.0])
            .show(ui, |ui| {
                for h in ["MHz", "Protocol", "Code", "Level", "Seen", ""] {
                    ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM));
                }
                ui.end_row();
                for f in &self.rig.dec.dvscan.found {
                    ui.label(RichText::new(format!("{:.5}", f.hz / 1e6)).monospace());
                    ui.label(if f.what.is_empty() {
                        "no digital sync"
                    } else {
                        &f.what
                    });
                    ui.label(&f.code);
                    ui.label(format!("{:.0} dB", f.peak_db));
                    ui.label(format!("{}×", f.seen));
                    if ui
                        .small_button("➕  Scan list")
                        .on_hover_text("Add to the scan list with this protocol and code")
                        .clicked()
                    {
                        add = Some(ScanEntry {
                            hz: f.hz,
                            protocol: setting_of(&f.what),
                            code: code_of(&f.code),
                            name: f.what.clone(),
                            locked_out: false,
                        });
                    }
                    ui.end_row();
                }
            });
        if let Some(e) = add {
            self.toast(
                format!("{:.5} MHz added to the scan list", e.hz / 1e6),
                false,
            );
            self.prefs.scan_list.push(e);
        }
        if ui.button("💾  Export CSV…").clicked() {
            let csv = sdr_session::survey::csv(&self.rig.dec.dvscan.found);
            self.save_as("rustsdr-survey.csv", csv.as_bytes());
        }
    }
}

/// The survey on the shared scan engine: sweeps the band again and again, listens to each narrow
/// carrier for a moment (beside the centre spike) and names its protocol with `sdr_ch_dmr::identify`.
fn survey_plan(from: f64, to: f64) -> scan::Plan {
    use sdr_session::survey;
    let gate = scan::Gate::Signals(Box::new(|rows, _| {
        survey::carriers(rows).into_iter().map(|(hz, peak)| (scan::Channel { label: format!("{:.5} MHz", hz / 1e6), fc: hz, bw: 12.5e3 }, peak as f64)).collect()
    }));
    // Every carrier is listed, named or not ("no digital sync").
    let detect = scan::whole(|iq, rate, _| {
        let (what, code) = sdr_ch_dmr::identify(iq, rate).map(|i| (i.protocol.to_string(), i.code())).unwrap_or_default();
        Some(serde_json::json!({ "what": what, "code": code }))
    });
    let segment = scan::Segment::span(format!("Sweeping {:.3}–{:.3} MHz…", from / 1e6, to / 1e6), from, to);
    let mut plan = scan::Plan::new(vec![segment], gate, survey::LISTEN_S, detect);
    (plan.sweep, plan.beside, plan.repeat) = (survey::sweep_config, true, true);
    plan
}

/// The flag that stops the survey, while it runs (`ui::radio_use`).
impl DvScan {
    pub(super) fn survey_stop(&self) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.survey.as_ref().map(|r| &r.stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsdplus_scan_list() {
        let text = "; DSD+ scan list\n;\n438.6125 Repeater A\n;446.103125 dPMR ch 1\n145.6625\n  ; just a comment\n769243750, P25\n";
        let v = parse_scan_list(text);
        let got: Vec<(f64, &str, bool)> = v
            .iter()
            .map(|e| (e.hz, e.name.as_str(), e.locked_out))
            .collect();
        assert_eq!(
            got,
            [
                (438.6125e6, "Repeater A", false),
                (446.103125e6, "dPMR ch 1", true),
                (145.6625e6, "", false),
                (769_243_750.0, "P25", false),
            ]
        );
        assert_eq!(
            (
                code_of("CC 1"),
                code_of("NAC F7E"),
                code_of("RAN 12"),
                code_of("")
            ),
            (Some(1), Some(0xF7E), Some(12), None)
        );
        assert_eq!(setting_of("D-Star"), "dstar");
        let e = &parse_scan_list("446,00625")[0];
        assert_eq!((e.hz, e.name.as_str()), (446.00625e6, ""));
        let e = &parse_scan_list("446,00625, PMR 1")[0];
        assert_eq!((e.hz, e.name.as_str()), (446.00625e6, "PMR 1"));
    }
}
