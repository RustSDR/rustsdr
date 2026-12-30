//! The mobile cell scan on the GSM card: it borrows the radio (like the DAB scan, also in the browser), sweeps the
//! common European LTE, UMTS and 5G NR bands with the shared scan engine, and on every raster
//! point with a flat signal looks once for a cell (`sdr_ch_cellscan::detect`). Only what every
//! phone reads before it connects: cell numbers, levels and the LTE and NR MIB.

use super::theme;
use super::scan;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_ch_cellscan::{lte, nr, umts};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Cells {
    /// Cells found, by frequency, technology and cell number.
    pub(crate) found: BTreeMap<String, Value>,
    scan: Option<scan::Run>,
    note: String,
    /// Paste buffer for importing a tower CSV.
    import: String,
}

/// "LTE B20 · 806.0 MHz · PCI 77 · 10 MHz, 2 ports · RSRP -71.2 dB".
pub(crate) fn line(p: &Value) -> String {
    let f = |k: &str| p[k].as_f64().unwrap_or(0.0);
    let band = p["band"].as_str().unwrap_or("");
    let mhz = f("freq_hz") / 1e6;
    match p["tech"].as_str() {
        Some("lte") => {
            let mib = match p["bandwidth_mhz"].as_f64() {
                Some(bw) => format!(" · {bw} MHz, {} port{}", p["ports"], if p["ports"] == 1 { "" } else { "s" }),
                None if p["no_mib"] == true => " · no MIB".into(),
                None => String::new(),
            };
            let sib1 = match (p["mcc"].as_str(), p["mnc"].as_str(), p["cid"].as_u64()) {
                (Some(mcc), Some(mnc), Some(cid)) => format!(" · {mcc}-{mnc} · TAC {} · eNB {}, cell {}{}", p["tac"], cid >> 8, cid & 0xFF, if p["cell_barred"] == true { " · barred" } else { "" }),
                _ => String::new(),
            };
            format!("LTE {band} · {mhz:.1} MHz · PCI {}{mib} · RSRP {:.1} dB{sib1}", p["pci"], f("rsrp_db"))
        }
        Some("umts") => format!("UMTS {band} · {mhz:.1} MHz · PSC {} · RSCP {:.1} dB · Ec/No {:.1} dB", p["psc"], f("rscp_db"), f("ec_no_db")),
        _ => {
            let mib = match p["sfn"].as_u64() {
                Some(sfn) => format!(" · SFN {sfn}{}", if p["cell_barred"] == true { " · barred" } else { "" }),
                None => String::new(),
            };
            format!("5G NR {band} · {mhz:.2} MHz · PCI {} · {} kHz · SS-RSRP {:.1} dB{mib}", p["pci"], p["scs_khz"], f("ss_rsrp_db"))
        }
    }
}

/// A short, stable name for a cell, for the tower list and CSV: "LTE B20 806.0MHz #77".
pub(crate) fn cell_key(p: &Value) -> String {
    let id = p["pci"].as_u64().or(p["psc"].as_u64()).unwrap_or(0);
    format!("{} {} {:.1}MHz #{id}", p["tech"].as_str().unwrap_or("?").to_uppercase(), p["band"].as_str().unwrap_or(""), p["freq_hz"].as_f64().unwrap_or(0.0) / 1e6)
}

/// A cell's level (dB), whichever measure its technology carries.
pub(crate) fn cell_level_db(p: &Value) -> Option<f64> {
    p["rsrp_db"].as_f64().or_else(|| p["rscp_db"].as_f64()).or_else(|| p["ss_rsrp_db"].as_f64())
}

/// Channels of the scan: every LTE EARFCN and UMTS UARFCN of the bands, and every NR GSCN (the
/// 30 kHz n78 only from 3.84 MS/s up: its PSS is 3.8 MHz wide).
fn plan(rate: f64) -> Vec<scan::Segment> {
    let mut plan = Vec::new();
    for (band, _, _, first, last) in lte::BANDS {
        let channels = (first..=last).filter_map(|n| lte::earfcn_hz(n).map(|e| scan::Channel { label: format!("LTE {band} EARFCN {n}"), fc: e.1, bw: 1.08e6 })).collect();
        plan.push(scan::Segment::new(format!("Sweeping LTE {band}…"), channels));
    }
    for (band, _, first, last) in umts::BANDS {
        let channels = (first..=last).filter_map(|n| umts::uarfcn_hz(n).map(|u| scan::Channel { label: format!("UMTS {band} UARFCN {n}"), fc: u.1, bw: 3.84e6 })).collect();
        plan.push(scan::Segment::new(format!("Sweeping UMTS {band}…"), channels));
    }
    for (band, scs, first, last) in nr::BANDS.into_iter().filter(|b| b.1 < 20e3 || rate >= 3.84e6 * 0.999) {
        let channels = (first..=last).map(|g| scan::Channel { label: format!("NR {band} GSCN {g}"), fc: nr::gscn_hz(g), bw: 240.0 * scs }).collect();
        plan.push(scan::Segment::new(format!("Sweeping 5G {band}…"), channels));
    }
    plan
}

impl App {
    /// Scan button, explanation and the cells found, under the GSM card.
    pub(crate) fn cells_card(&mut self, ui: &mut egui::Ui, hw: bool) {
        ui.label(RichText::new("LTE, UMTS and 5G cells").strong());
        ui.add(egui::Label::new(RichText::new("Scan sweeps the common European 4G, 3G and 5G bands and lists every cell it can synchronise to: its cell number, level and, from the Master Information Block, the bandwidth and antenna count on LTE and the frame number and whether the cell is barred on 5G. When the radio is fast enough for a whole LTE cell (a HackRF), also its network, tracking area and cell identity from SIB1. Only the broadcast every phone reads before it connects. The radio is busy for several minutes; it needs 1.92 MS/s or more (3.84 MS/s for UMTS and 5G n78).").small().color(theme::TEXT_DIM)).wrap());
        ui.horizontal(|ui| {
            if self.rig.dec.cells.scan.is_some() {
                if ui.button("■  Stop scan").clicked() {
                    self.cells_stop_scan();
                }
                ui.spinner();
            } else if ui
                .add_enabled(hw && self.narrow().is_none(), egui::Button::new("🔍  Scan cells"))
                .on_hover_text("Sweeps LTE B1, B3, B7, B8, B20, B28, UMTS B1, B8 and 5G n1, n3, n7, n8, n20, n28, n78 and looks for a cell on every channel with a signal. Bands the radio cannot reach are skipped.")
                .on_disabled_hover_text(self.no_scan_why())
                .clicked()
            {
                self.cells_scan();
            }
            ui.label(RichText::new(&self.rig.dec.cells.note).small().color(theme::TEXT_DIM));
        });
        let cells: Vec<Value> = self.rig.dec.cells.found.values().cloned().collect();
        for p in &cells {
            let resp = ui.add(egui::Label::new(RichText::new(line(p)).monospace().color(theme::GOOD)).sense(egui::Sense::click()));
            if resp.on_hover_text("Click to tune the radio here").clicked()
                && let Some(hz) = p["freq_hz"].as_f64()
            {
                self.tune_centred(hz);
            }
        }
        self.cell_towers_ui(ui);
    }

    /// Towers estimated from cells heard at several of your places, with CSV export and import.
    fn cell_towers_ui(&mut self, ui: &mut egui::Ui) {
        let n = self.prefs.cell_towers.len();
        if n == 0 {
            return;
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Estimated towers ({n})")).strong());
            if ui.small_button("Copy CSV").on_hover_text("Copy the estimated towers as CSV: cell, latitude, longitude, places heard, best level.").clicked() {
                ui.ctx().copy_text(self.prefs.cell_towers.to_csv());
            }
            if ui.small_button("Clear").on_hover_text("Forget every cell sighting and tower estimate.").clicked() {
                self.prefs.cell_towers = Default::default();
                self.save_prefs();
            }
        });
        ui.label(RichText::new("A cell heard at several of your places is placed at the signal-weighted centre of them — roughly its tower. Scan from a few spots to sharpen it. Kept on this computer; shared only when you press Copy CSV.").small().color(theme::TEXT_DIM));
        egui::CollapsingHeader::new("Import CSV").show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut self.rig.dec.cells.import).hint_text("Paste tower CSV here").desired_rows(3));
            if ui.small_button("Import").clicked() {
                let text = std::mem::take(&mut self.rig.dec.cells.import);
                let added = self.prefs.cell_towers.import_csv(&text);
                self.rig.dec.cells.note = format!("Imported {added} tower{}", if added == 1 { "" } else { "s" });
                self.save_prefs();
            }
        });
        for t in self.prefs.cell_towers.towers().iter().take(30) {
            let places = if t.places == 1 { "place" } else { "places" };
            ui.label(RichText::new(format!("{} — {:.4}, {:.4} · {} {places} · {:.0} dB", t.key, t.lat, t.lon, t.places, t.best_db)).monospace().small());
        }
    }

    /// Polled every frame: scan progress, and the radio coming back.
    pub(crate) fn cells_poll(&mut self) {
        let Some(run) = &self.rig.dec.cells.scan else { return };
        let msgs: Vec<scan::Msg> = run.rx.try_iter().collect();
        let mut finished = false;
        for msg in msgs {
            let st = &mut self.rig.dec.cells;
            match msg {
                scan::Msg::Note(n) | scan::Msg::Skipped(n) => st.note = n,
                scan::Msg::Found(p) => {
                    let id = p["pci"].as_u64().or(p["psc"].as_u64()).unwrap_or(0);
                    let key = format!("{:013.0} {} {id:04}", p["freq_hz"].as_f64().unwrap_or(0.0), p["tech"].as_str().unwrap_or(""));
                    st.found.insert(key, p);
                }
                scan::Msg::Done(err) => {
                    st.scan = None;
                    let n = st.found.len();
                    st.note = err.unwrap_or_else(|| format!("Scan done: {n} cell{}", if n == 1 { "" } else { "s" }));
                    finished = true;
                }
            }
        }
        if finished {
            self.record_cell_towers();
        }
    }

    /// When a scan finishes and your location is known, record each cell heard here, so a cell heard
    /// at several places can have its tower estimated (`sdr_session::cell_towers`).
    fn record_cell_towers(&mut self) {
        let Some((lat, lon)) = self.prefs.location else { return };
        let now = self.now;
        let obs: Vec<(String, f64)> = self.rig.dec.cells.found.values().filter_map(|p| Some((cell_key(p), cell_level_db(p)?))).collect();
        for (key, level) in obs {
            self.prefs.cell_towers.observe(&key, lat, lon, level, now);
        }
        self.save_prefs();
    }

    fn cells_scan(&mut self) {
        self.claim_radio("gsm");
        // The fastest up to 20 MS/s: 3.84 MS/s carries a whole UMTS channel and an n78 PSS, 19.2 MS/s
        // a whole 20 MHz LTE cell for its SIB1; at least 1.92 MS/s.
        let rates = &self.rig.sample_rates;
        let usable = || rates.iter().copied().filter(|r| *r >= 1.92e6 * 0.999);
        let rate = usable().filter(|r| *r <= 20e6).reduce(f64::max).or_else(|| usable().reduce(f64::min)).unwrap_or(self.rig.rate);
        if rate != self.rig.rate {
            self.rig.engine.send(sdr_core::Command::SetSampleRate { hz: rate });
        }
        let run = self.start_scan(scan::ScanSpec::Cells(rate));
        let st = &mut self.rig.dec.cells;
        st.found.clear();
        st.note = "Sweeping…".into();
        st.scan = Some(run);
    }

    fn cells_stop_scan(&mut self) {
        if let Some(run) = &self.rig.dec.cells.scan {
            run.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// The flag that stops the cell scan, while it runs (`ui::radio_use`).
impl Cells {
    pub(super) fn scan_stop(&self) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.scan.as_ref().map(|r| &r.stop)
    }
}

/// The cell scan on the shared engine at the radio's `rate`: each flat-topped carrier of the plan
/// listened to for its cell.
pub(super) fn scan_plan(rate: f64) -> scan::Plan {
    let detect = scan::whole(|iq, rate, ch| {
        let tech = match ch.label.split(' ').next()? {
            "LTE" => "lte",
            "UMTS" => "umts",
            _ if ch.bw > 5e6 => "nr30",
            _ => "nr15",
        };
        // An LTE cell without a MIB (PSS and SSS only) is kept, marked "no MIB": the PSS search
        // reaches ±45 kHz, so a carrier does not show again on the raster point 100 kHz beside it.
        let mut cell = sdr_ch_cellscan::detect(tech, iq, rate, ch.fc)?;
        if tech.starts_with("nr") {
            cell["band"] = ch.label.split(' ').nth(1).into();
        }
        Some(cell)
    });
    // 25 ms of NR or UMTS, 35 ms for an LTE SIB1.
    scan::Plan::new(plan(rate), scan::Gate::FlatTop, 0.035, detect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_per_technology() {
        let lte = json!({"tech": "lte", "band": "B20", "freq_hz": 806e6, "pci": 77, "bandwidth_mhz": 10.0, "ports": 2, "rsrp_db": -71.24});
        assert_eq!(line(&lte), "LTE B20 · 806.0 MHz · PCI 77 · 10 MHz, 2 ports · RSRP -71.2 dB");
        let sib1 = json!({"tech": "lte", "band": "B20", "freq_hz": 806e6, "pci": 77, "rsrp_db": -71.24, "mcc": "238", "mnc": "02", "tac": 3841, "cid": 0x123_4567});
        assert_eq!(line(&sib1), "LTE B20 · 806.0 MHz · PCI 77 · RSRP -71.2 dB · 238-02 · TAC 3841 · eNB 74565, cell 103");
        let weak = json!({"tech": "lte", "band": "B3", "freq_hz": 1842.5e6, "pci": 152, "rsrp_db": -90.04, "no_mib": true});
        assert_eq!(line(&weak), "LTE B3 · 1842.5 MHz · PCI 152 · no MIB · RSRP -90.0 dB");
        let umts = json!({"tech": "umts", "band": "B1", "freq_hz": 2140e6, "psc": 200, "rscp_db": -80.0, "ec_no_db": -9.5});
        assert_eq!(line(&umts), "UMTS B1 · 2140.0 MHz · PSC 200 · RSCP -80.0 dB · Ec/No -9.5 dB");
        assert!(line(&json!({"tech": "nr", "band": "n78", "freq_hz": 3499.68e6, "pci": 333, "scs_khz": 30.0})).starts_with("5G NR n78 · 3499.68 MHz · PCI 333 · 30.0 kHz"));
        let nr = json!({"tech": "nr", "band": "n78", "freq_hz": 3499.68e6, "pci": 333, "scs_khz": 30.0, "ss_rsrp_db": -60.0, "sfn": 40, "cell_barred": true});
        assert_eq!(line(&nr), "5G NR n78 · 3499.68 MHz · PCI 333 · 30.0 kHz · SS-RSRP -60.0 dB · SFN 40 · barred");
    }

    #[test]
    fn plan_skips_n78_below_3_84_ms() {
        let notes = |rate: f64| plan(rate).iter().map(|s| s.note.clone()).collect::<Vec<_>>();
        assert!(notes(3.84e6).iter().any(|n| n.contains("n78")));
        assert!(!notes(2.4e6).iter().any(|n| n.contains("n78")));
        let p = plan(2.4e6);
        assert_eq!(p[0].channels.len(), 600); // LTE B1, EARFCN 0..599
        assert_eq!(p[0].channels[0].label, "LTE B1 EARFCN 0");
    }
}
