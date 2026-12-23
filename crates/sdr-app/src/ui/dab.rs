//! The DAB card's ensemble scan: it borrows the radio (like the DVB-T scan and the activity
//! monitor), on the desktop and in the browser, sweeps the Band III blocks with `sdr_session::sweep`, and decodes the ensemble
//! (label, services, quality) on every block that looks like a flat DAB multiplex.

use super::theme;
use super::scan;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct DabScan {
    /// Latest found ensemble per EID (or block centre as a fallback key).
    pub(crate) found: BTreeMap<u64, Value>,
    scan: Option<scan::Run>,
    note: String,
}

/// "RustSDR DAB · 5A · 2 stations · 31 dB".
fn line(p: &Value) -> String {
    let n = p["services"].as_array().map_or(0, Vec::len);
    let mut parts = vec![
        p["label"].as_str().filter(|s| !s.is_empty()).unwrap_or("(no label)").to_string(),
        p["block"].as_str().unwrap_or("").to_string(),
        format!("{n} station{}", if n == 1 { "" } else { "s" }),
    ];
    if let Some(snr) = p["snr_db"].as_f64() {
        parts.push(format!("{snr:.0} dB"));
    }
    parts.retain(|s| !s.is_empty());
    parts.join(" · ")
}

impl App {
    /// Scan button, explanation and the ensembles found, under the DAB card's block picker.
    pub(crate) fn dab_card(&mut self, ui: &mut egui::Ui, hw: bool) {
        ui.add(egui::Label::new(RichText::new("Scan sweeps the Band III blocks and lists every DAB ensemble it hears, with its stations and signal quality. The radio is busy for 20–90 s.").small().color(theme::TEXT_DIM)).wrap());
        let scanning = self.rig.dec.dab_scan.scan.is_some();
        ui.horizontal(|ui| {
            if scanning {
                if ui.button("■  Stop scan").clicked() {
                    self.dab_stop_scan();
                }
                ui.spinner();
            } else if ui
                .add_enabled(hw && self.narrow().is_none(), egui::Button::new("🔍  Scan ensembles"))
                .on_hover_text("Sweeps Band III (174–240 MHz) and decodes the ensemble on every block that carries DAB. The radio is busy for 20–90 s.")
                .on_disabled_hover_text(self.no_scan_why())
                .clicked()
            {
                self.dab_scan();
            }
            ui.label(RichText::new(&self.rig.dec.dab_scan.note).small().color(theme::TEXT_DIM));
        });
        let rows: Vec<Value> = self.rig.dec.dab_scan.found.values().cloned().collect();
        for p in rows {
            let resp = ui.add(egui::Label::new(RichText::new(line(&p)).monospace().color(theme::GOOD)).sense(egui::Sense::click()));
            if resp.on_hover_text("Click to tune there and listen").clicked()
                && let Some(hz) = p["freq_hz"].as_f64()
            {
                self.dab_tune(hz);
            }
        }
    }

    /// Tune the DAB card to the block nearest `hz` and start playing it.
    fn dab_tune(&mut self, hz: f64) {
        if let Some(d) = super::decoders::def("dab") {
            let idx = d
                .bands()
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1.1 - hz).abs().total_cmp(&(b.1.1 - hz).abs()))
                .map(|(i, _)| i);
            if let Some(i) = idx {
                self.rig.dec.band.insert("dab", i);
            }
        }
        self.start_decoder("dab");
    }

    /// Polled every frame: scan progress, and the radio coming back.
    pub(crate) fn dab_poll(&mut self) {
        let Some(run) = &self.rig.dec.dab_scan.scan else { return };
        let msgs: Vec<scan::Msg> = run.rx.try_iter().collect();
        for msg in msgs {
            let st = &mut self.rig.dec.dab_scan;
            match msg {
                scan::Msg::Note(n) | scan::Msg::Skipped(n) => st.note = n,
                scan::Msg::Found(p) => {
                    let key = p["eid"].as_u64().unwrap_or((p["freq_hz"].as_f64().unwrap_or(0.0) / 1e3) as u64);
                    st.found.insert(key, p);
                }
                scan::Msg::Done(err) => {
                    st.scan = None;
                    let n = st.found.len();
                    st.note = err.unwrap_or_else(|| format!("Scan done: {n} ensemble{}", if n == 1 { "" } else { "s" }));
                }
            }
        }
    }

    fn dab_scan(&mut self) {
        self.claim_radio("dab");
        // DAB needs 2.048 MS/s or more; take a rate the plugin can resample from.
        let ok = |r: &f64| (2.046e6..=3.2e6).contains(r); // radios round 2.048 MS/s slightly down
        if !ok(&self.rig.rate)
            && let Some(r) = self.rig.sample_rates.iter().copied().find(|r| *r == 2.048e6).or_else(|| self.rig.sample_rates.iter().copied().filter(ok).reduce(f64::min))
        {
            self.rig.engine.send(sdr_core::Command::SetSampleRate { hz: r });
        }
        let run = self.start_scan(scan::ScanSpec::Dab);
        let st = &mut self.rig.dec.dab_scan;
        st.found.clear();
        st.note = "Sweeping…".into();
        st.scan = Some(run);
    }

    fn dab_stop_scan(&mut self) {
        if let Some(run) = &self.rig.dec.dab_scan.scan {
            run.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// The flag that stops the ensemble scan, while it runs (`ui::radio_use`).
impl DabScan {
    pub(super) fn scan_stop(&self) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.scan.as_ref().map(|r| &r.stop)
    }
}

/// The DAB scan on the shared engine: Band III swept as one segment (a block is 1.536 MHz wide),
/// then each flat-topped block listened to for its ensemble.
pub(super) fn scan_plan() -> scan::Plan {
    let channels: Vec<scan::Channel> = super::decoders::def("dab")
        .map(|d| d.bands().iter().map(|b| scan::Channel { label: b.0.to_string(), fc: b.1, bw: 1.536e6 }).collect())
        .unwrap_or_default();
    let plan = vec![scan::Segment::new("Sweeping Band III…", channels)];
    let detect = scan::whole(|iq, rate, ch| {
        let mut e = sdr_ch_dab::scan_ensemble(iq, rate);
        if e.is_null() {
            return None;
        }
        e["block"] = ch.label.split(' ').next().unwrap_or(&ch.label).to_string().into();
        Some(e)
    });
    scan::Plan::new(plan, scan::Gate::FlatTop, sdr_ch_dab::SCAN_S + 0.1, detect)
}
