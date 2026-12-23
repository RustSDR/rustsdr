//! The mobile cell scan on the GSM card: it borrows the radio (like the DAB scan), sweeps the
//! common European LTE, UMTS and 5G NR bands with the shared scan engine, and on every raster
//! point with a flat signal looks once for a cell (`sdr_ch_cellscan::detect`). Only what every
//! phone reads before it connects: cell numbers, levels and the LTE MIB.

use super::theme;
#[cfg(not(target_arch = "wasm32"))]
use super::scan;
use crate::app::App;
use eframe::egui::{self, RichText};
#[cfg(not(target_arch = "wasm32"))]
use sdr_ch_cellscan::{lte, nr, umts};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Cells {
    /// Cells found, by frequency, technology and cell number.
    pub(crate) found: BTreeMap<String, Value>,
    #[cfg(not(target_arch = "wasm32"))]
    scan: Option<scan::Run>,
    #[cfg(not(target_arch = "wasm32"))]
    note: String,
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
                None => String::new(),
            };
            format!("LTE {band} · {mhz:.1} MHz · PCI {}{mib} · RSRP {:.1} dB", p["pci"], f("rsrp_db"))
        }
        Some("umts") => format!("UMTS {band} · {mhz:.1} MHz · PSC {} · RSCP {:.1} dB · Ec/No {:.1} dB", p["psc"], f("rscp_db"), f("ec_no_db")),
        _ => format!("5G NR {band} · {mhz:.2} MHz · PCI {} · {} kHz · SS-RSRP {:.1} dB", p["pci"], p["scs_khz"], f("ss_rsrp_db")),
    }
}

/// Channels of the scan: every LTE EARFCN and UMTS UARFCN of the bands, and every NR GSCN (the
/// 30 kHz n78 only from 3.84 MS/s up: its PSS is 3.8 MHz wide).
#[cfg(not(target_arch = "wasm32"))]
fn plan(rate: f64) -> Vec<scan::Segment> {
    let mut plan = Vec::new();
    for (band, _, _, first, last) in lte::BANDS {
        let channels = (first..=last).filter_map(|n| lte::earfcn_hz(n).map(|e| scan::Channel { label: format!("LTE {band} EARFCN {n}"), fc: e.1, bw: 1.08e6 })).collect();
        plan.push(scan::Segment { note: format!("Sweeping LTE {band}…"), channels });
    }
    for (band, _, first, last) in umts::BANDS {
        let channels = (first..=last).filter_map(|n| umts::uarfcn_hz(n).map(|u| scan::Channel { label: format!("UMTS {band} UARFCN {n}"), fc: u.1, bw: 3.84e6 })).collect();
        plan.push(scan::Segment { note: format!("Sweeping UMTS {band}…"), channels });
    }
    for (band, scs, first, last) in nr::BANDS.into_iter().filter(|b| b.1 < 20e3 || rate >= 3.84e6 * 0.999) {
        let channels = (first..=last).map(|g| scan::Channel { label: format!("NR {band} GSCN {g}"), fc: nr::gscn_hz(g), bw: 240.0 * scs }).collect();
        plan.push(scan::Segment { note: format!("Sweeping 5G {band}…"), channels });
    }
    plan
}

impl App {
    /// Scan button, explanation and the cells found, under the GSM card.
    pub(crate) fn cells_card(&mut self, ui: &mut egui::Ui, hw: bool) {
        ui.label(RichText::new("LTE, UMTS and 5G cells").strong());
        ui.add(egui::Label::new(RichText::new("Scan sweeps the common European 4G, 3G and 5G bands and lists every cell it can synchronise to: its cell number, level and, on LTE, bandwidth and antenna count from the Master Information Block. Only the broadcast every phone reads before it connects. The radio is busy for several minutes; it needs 1.92 MS/s or more (3.84 MS/s for UMTS and 5G n78).").small().color(theme::TEXT_DIM)).wrap());
        #[cfg(target_arch = "wasm32")]
        let _ = hw; // the scan borrows the radio from the engine, which the browser build does not do
        #[cfg(not(target_arch = "wasm32"))]
        ui.horizontal(|ui| {
            if self.rig.dec.cells.scan.is_some() {
                if ui.button("■  Stop scan").clicked() {
                    self.cells_stop_scan();
                }
                ui.spinner();
            } else if ui
                .add_enabled(hw, egui::Button::new("🔍  Scan cells"))
                .on_hover_text("Sweeps LTE B1, B3, B7, B8, B20, B28, UMTS B1, B8 and 5G n1, n3, n7, n8, n20, n28, n78 and looks for a cell on every channel with a signal. Bands the radio cannot reach are skipped.")
                .on_disabled_hover_text("Needs a radio (or the demo), not a recording")
                .clicked()
            {
                self.cells_scan();
            }
            ui.label(RichText::new(&self.rig.dec.cells.note).small().color(theme::TEXT_DIM));
        });
        for p in self.rig.dec.cells.found.values() {
            ui.label(RichText::new(line(p)).monospace().color(theme::GOOD));
        }
    }

    /// Polled every frame: scan progress, and the radio coming back.
    pub(crate) fn cells_poll(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(run) = &self.rig.dec.cells.scan else { return };
            let msgs: Vec<scan::Msg> = run.rx.try_iter().collect();
            let mut done = None;
            for msg in msgs {
                match msg {
                    scan::Msg::Note(n) => self.rig.dec.cells.note = n,
                    scan::Msg::Found(p) => {
                        let id = p["pci"].as_u64().or(p["psc"].as_u64()).unwrap_or(0);
                        let key = format!("{:013.0} {} {id:04}", p["freq_hz"].as_f64().unwrap_or(0.0), p["tech"].as_str().unwrap_or(""));
                        self.rig.dec.cells.found.insert(key, p);
                    }
                    scan::Msg::Done(dev, err) => done = Some((dev, err)),
                }
            }
            if let Some((dev, err)) = done {
                drop(dev); // the radio goes back to the engine as it drops
                let st = &mut self.rig.dec.cells;
                st.scan = None;
                let n = st.found.len();
                st.note = err.unwrap_or_else(|| format!("Scan done: {n} cell{}", if n == 1 { "" } else { "s" }));
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn cells_scan(&mut self) {
        self.claim_radio("gsm");
        // 3.84 MS/s carries a whole UMTS channel and an n78 PSS; else the fastest above 1.92 MS/s.
        let rates = &self.rig.sample_rates;
        let rate = rates.iter().copied().filter(|r| *r >= 3.84e6 * 0.999).reduce(f64::min).or_else(|| rates.iter().copied().filter(|r| *r >= 1.92e6 * 0.999).reduce(f64::max)).unwrap_or(self.rig.rate);
        if rate != self.rig.rate {
            self.rig.engine.send(sdr_core::Command::SetSampleRate { hz: rate });
        }
        let detect: scan::Detect = Box::new(|iq, rate, ch| {
            let tech = match ch.label.split(' ').next()? {
                "LTE" => "lte",
                "UMTS" => "umts",
                _ if ch.bw > 5e6 => "nr30",
                _ => "nr15",
            };
            let mut cell = sdr_ch_cellscan::detect(tech, iq, rate, ch.fc)?;
            // shortcut: an LTE hit counts only with a CRC-checked MIB, which also proves this raster point is the carrier centre (a PSS can correlate a few points off); weak cells without a MIB are dropped, list them by PSS/SSS alone if that matters.
            if tech == "lte" && cell["n_rb"].is_null() {
                return None;
            }
            if tech.starts_with("nr") {
                cell["band"] = ch.label.split(' ').nth(1).into();
            }
            Some(cell)
        });
        let lent = self.rig.engine.lend_device();
        let st = &mut self.rig.dec.cells;
        st.found.clear();
        st.note = "Sweeping…".into();
        // 25 ms of NR or UMTS, a little more for the resampler and the radio's first samples.
        st.scan = Some(scan::start(lent, self.ctx.clone(), plan(rate), 0.03, detect));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn cells_stop_scan(&mut self) {
        if let Some(run) = &self.rig.dec.cells.scan {
            run.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// The flag that stops the cell scan, while it runs (`ui::radio_use`).
#[cfg(not(target_arch = "wasm32"))]
impl Cells {
    pub(super) fn scan_stop(&self) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.scan.as_ref().map(|r| &r.stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_per_technology() {
        let lte = json!({"tech": "lte", "band": "B20", "freq_hz": 806e6, "pci": 77, "bandwidth_mhz": 10.0, "ports": 2, "rsrp_db": -71.24});
        assert_eq!(line(&lte), "LTE B20 · 806.0 MHz · PCI 77 · 10 MHz, 2 ports · RSRP -71.2 dB");
        let umts = json!({"tech": "umts", "band": "B1", "freq_hz": 2140e6, "psc": 200, "rscp_db": -80.0, "ec_no_db": -9.5});
        assert_eq!(line(&umts), "UMTS B1 · 2140.0 MHz · PSC 200 · RSCP -80.0 dB · Ec/No -9.5 dB");
        assert!(line(&json!({"tech": "nr", "band": "n78", "freq_hz": 3499.68e6, "pci": 333, "scs_khz": 30.0})).starts_with("5G NR n78 · 3499.68 MHz · PCI 333 · 30.0 kHz"));
    }

    #[cfg(not(target_arch = "wasm32"))]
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
