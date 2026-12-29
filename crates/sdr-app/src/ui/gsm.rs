//! The GSM decoder's view: a cell-info panel (network/cell identity decoded from the broadcast
//! System Information — nothing subscriber-specific) and the pcap/GSMTAP export control.
//!
//! Receive-only, broadcast-only. No identity fields, no voice, no "decrypt" affordance — the same
//! boundary as `cellscan`. Export carries only BCCH/SI frames; paging is refused in `export`.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_ch_gsm::export::{self, Frame, Gsmtap, Mode};
use serde_json::Value;
use std::collections::BTreeMap;

/// Decoded BCCH blocks kept for export (a short rolling window; never paging, never identities).
const BLOCKS_MAX: usize = 4000;

#[derive(Default)]
pub(crate) struct Gsm {
    /// Latest cell record per cell key (ARFCN · LAC · CID), with when it last refreshed.
    pub(crate) cells: BTreeMap<String, (f64, Value)>,
    /// The cell whose panel is open.
    pub(crate) selected: Option<String>,
    /// Watches the cells for IMSI-catcher / fake-base-station signs.
    rogue: sdr_session::rogue_cell::Watch,
    /// BCCH blocks as export frames (timestamp 0), for the pcap/GSMTAP export.
    blocks: Vec<(f64, Frame)>,
    mode_ethernet: bool,
    nanos: bool,
    written: usize,
    /// Live GSMTAP loopback to 127.0.0.1:4729 (native only).
    #[cfg(not(target_arch = "wasm32"))]
    loopback: Option<std::net::UdpSocket>,
}

/// Opens Wireshark capturing the loopback, only the GSMTAP port, decoded as GSMTAP.
#[cfg(target_os = "macos")]
const WIRESHARK: &str = r#"/Applications/Wireshark.app/Contents/MacOS/Wireshark -k -i lo0 -f "udp port 4729" -Y gsmtap"#;
#[cfg(target_os = "windows")]
const WIRESHARK: &str = r#""C:\Program Files\Wireshark\Wireshark.exe" -k -i "Adapter for loopback traffic capture" -f "udp port 4729" -Y gsmtap"#;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_arch = "wasm32")))]
const WIRESHARK: &str = r#"wireshark -k -i lo -f "udp port 4729" -Y gsmtap"#;

/// One BCCH block payload → an export frame (the 23-octet SI as a GSMTAP-UM packet).
fn block_frame(b: &Value) -> Option<Frame> {
    let data = b["data"].as_str()?;
    if data.len() != 46 {
        return None;
    }
    let l3: Vec<u8> = (0..46).step_by(2).map(|i| u8::from_str_radix(&data[i..i + 2], 16).ok()).collect::<Option<_>>()?;
    let arfcn = b["arfcn"].as_u64().unwrap_or(0) as u16;
    let fn_ = b["fn"].as_u64().unwrap_or(0) as u32;
    Some(Frame::Gsm { tap: Gsmtap::bcch(arfcn, fn_, 0, 0), l3 })
}

impl Gsm {
    pub(crate) fn mode(&self) -> Mode {
        if self.mode_ethernet { Mode::EthernetMixed } else { Mode::GsmtapUm }
    }

    pub(crate) fn on_cell(&mut self, p: Value, now: f64) {
        let key = format!(
            "{} · LAC {} · CID {}",
            p["arfcn"].as_u64().map_or("?".into(), |a| a.to_string()),
            p["lac"].as_u64().map_or("?".into(), |l| l.to_string()),
            p["cid"].as_u64().map_or("?".into(), |c| c.to_string()),
        );
        self.selected.get_or_insert_with(|| key.clone());
        self.rogue.observe(&sdr_session::rogue_cell::Cell {
            key: key.clone(),
            mcc: p["mcc"].as_str().unwrap_or("").to_string(),
            mnc: p["mnc"].as_str().unwrap_or("").to_string(),
            lac: p["lac"].as_u64(),
            neighbours: p["neighbours"].as_array().map(|a| a.len()),
            t3212_min: p["t3212_min"].as_u64(),
            rxlev_access_min_dbm: p["rxlev_access_min_dbm"].as_f64(),
            now,
        });
        self.cells.insert(key, (now, p));
    }

    pub(crate) fn on_block(&mut self, p: Value) {
        let Some(frame) = block_frame(&p) else { return };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(sock) = &self.loopback {
            let _ = export::send_loopback(sock, &frame);
        }
        self.blocks.push((0.0, frame));
        if self.blocks.len() > BLOCKS_MAX {
            self.blocks.drain(..self.blocks.len() - BLOCKS_MAX);
        }
    }

    /// The collected blocks as a Wireshark-readable pcap (pure; used by the Save button and tests).
    pub(crate) fn build_pcap(&self) -> Vec<u8> {
        export::pcap_bytes(self.mode(), self.nanos, &self.blocks)
    }
}

impl App {
    /// The collected GSM broadcast blocks as pcap bytes (what the Save control writes). Public so a
    /// UI test can check the export without opening a file dialog.
    pub fn gsm_pcap(&self) -> Vec<u8> {
        self.rig.dec.gsm.build_pcap()
    }

    pub(crate) fn gsm_body(&mut self, ui: &mut egui::Ui) {
        let now = self.now;
        let ago = |t: f64| crate::ui::decoders::clock(now, t);
        let g = &mut self.rig.dec.gsm;
        if g.cells.is_empty() {
            super::decoders::waiting(ui, "Listening… a GSM cell broadcasts its System Information continuously, so a locked cell appears within a few seconds once you are tuned to a strong 200 kHz beacon carrier. Only the public network and cell identity is decoded — never calls, messages or any subscriber identity. The demo radio has a cell on 947.0 MHz.");
        }
        // IMSI-catcher / fake-base-station warnings, from the broadcast only.
        let warnings = g.rogue.warnings();
        if !warnings.is_empty() {
            for w in &warnings {
                ui.label(RichText::new(format!("⚠ {} — possible fake base station: {}", w.key, w.reasons.join("; "))).color(theme::WARN));
            }
            ui.label(RichText::new("Signs a cell may be a fake base station (IMSI catcher), read from its public broadcast only. Any one sign can be innocent; these cells trip two or more. Not proof — a prompt to be careful.").small().color(theme::TEXT_DIM));
        }
        // Cell list (most recently refreshed first).
        if !g.cells.is_empty() {
            let mut rows: Vec<(&String, &(f64, Value))> = g.cells.iter().collect();
            rows.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
            egui::Grid::new("gsm_cells").striped(true).num_columns(6).spacing([14.0, 4.0]).show(ui, |ui| {
                ui.label("");
                for (h, tip) in [
                    ("Cell", "ARFCN (C0), location area code and cell id"),
                    ("Network", "MCC-MNC (country and operator)"),
                    ("BSIC", "Base station identity code: NCC (network colour) / BCC (base colour)"),
                    ("Band", "GSM band of the carrier"),
                    ("Last", "Date and time of the last System Information block"),
                ] {
                    ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                }
                ui.end_row();
                for (key, (t, p)) in &rows {
                    theme::copy_json(ui, p);
                    let sel = g.selected.as_deref() == Some(key.as_str());
                    if ui.selectable_label(sel, RichText::new(*key).monospace()).clicked() {
                        g.selected = Some((*key).clone());
                    }
                    ui.label(match (p["mcc"].as_str(), p["mnc"].as_str()) {
                        (Some(mcc), Some(mnc)) => RichText::new(format!("{mcc}-{mnc}")).monospace(),
                        _ => RichText::new("–").color(theme::TEXT_DIM),
                    });
                    ui.label(p["bsic"].as_u64().map_or("–".into(), |b| format!("{}/{}", b >> 3 & 7, b & 7)));
                    ui.label(p["band"].as_str().unwrap_or("–"));
                    ui.label(RichText::new(ago(*t)).color(theme::TEXT_DIM));
                    ui.end_row();
                }
            });
        }
        // Cell-info panel for the selected cell.
        if let Some((_, p)) = g.selected.as_ref().and_then(|k| g.cells.get(k))
            && theme::fold(ui, "Cell info", "What the picked cell broadcasts about itself")
        {
            let num = |k: &str| p[k].as_i64().or(p[k].as_u64().map(|v| v as i64));
            egui::Grid::new("gsm_cell_info").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                let mut row = |label: &str, value: String| {
                    ui.label(RichText::new(label).color(theme::TEXT_DIM));
                    ui.label(RichText::new(value).monospace());
                    ui.end_row();
                };
                row("ARFCN (C0)", p["arfcn"].as_u64().map_or("–".into(), |a| format!("{a} ({})", p["band"].as_str().unwrap_or("?"))));
                row("MCC / MNC", match (p["mcc"].as_str(), p["mnc"].as_str()) {
                    (Some(a), Some(b)) => format!("{a} / {b}"),
                    _ => "–".into(),
                });
                row("LAC", num("lac").map_or("–".into(), |v| format!("{v} (0x{v:04X})")));
                row("Cell ID", num("cid").map_or("–".into(), |v| format!("{v} (0x{v:04X})")));
                row("BSIC (NCC/BCC)", p["bsic"].as_u64().map_or("–".into(), |b| format!("{}/{} (0x{b:02X})", b >> 3 & 7, b & 7)));
                row("RXLEV access min", match (num("rxlev_access_min"), num("rxlev_access_min_dbm")) {
                    (Some(l), Some(d)) => format!("{l} (≈ {d} dBm)"),
                    _ => "–".into(),
                });
                row("MS TXPWR max CCH", num("ms_txpwr_max_cch").map_or("–".into(), |v| v.to_string()));
                row("T3212 (periodic update)", num("t3212_min").map_or("–".into(), |v| if v == 0 { "disabled".into() } else { format!("{v} min") }));
                row("CCCH config", match p["ccch_combined"].as_bool() {
                    Some(true) => "combined (with SDCCH/4)".into(),
                    Some(false) => "non-combined".into(),
                    None => "–".into(),
                });
                row("Paging-channel activity", match p["ccch_blocks"].as_u64() {
                    Some(b) if b > 0 => format!(
                        "{} paging · {} assignments / {b} blocks",
                        p["paging"].as_u64().unwrap_or(0),
                        p["immediate_assignment"].as_u64().unwrap_or(0),
                    ),
                    _ => "–".into(),
                });
                row("Neighbours (ARFCN)", match p["neighbours"].as_array() {
                    Some(a) if !a.is_empty() => a.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", "),
                    _ => "–".into(),
                });
                row("Power", p["power_db"].as_f64().map_or("–".into(), |d| format!("{d:.0} dB")));
            });
            ui.label(RichText::new("Network infrastructure data from the cell's public broadcast only. No subscriber identity (IMSI/TMSI) is ever decoded, shown, logged or exported.").small().color(theme::TEXT_DIM));
        }
        self.gsm_export(ui);
    }

    /// The pcap / GSMTAP export control (tab body, not a pop-up).
    fn gsm_export(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Export (pcap / GSMTAP)", "Write the decoded System Information blocks to a Wireshark-readable .pcap as GSMTAP, or stream them live to Wireshark on the loopback. Only BCCH/SI broadcast frames are written.") {
            return;
        }
        let g = &mut self.rig.dec.gsm;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut g.mode_ethernet, false, "GSMTAP-UM (217)").on_hover_text("Native: each record is a bare GSMTAP packet. GSM only.");
            ui.selectable_value(&mut g.mode_ethernet, true, "Ethernet-mixed (1)").on_hover_text("Each record is Eth/IP/UDP to port 4729, so one file can also carry other RustSDR decoders.");
            ui.checkbox(&mut g.nanos, "ns timestamps").on_hover_text("Nanosecond instead of microsecond timestamps in the pcap.");
        });
        let link = if g.mode_ethernet { "LINKTYPE_ETHERNET" } else { "LINKTYPE_GSMTAP_UM" };
        ui.label(RichText::new(format!("{} block(s) ready · link-type {link} · {} written", g.blocks.len(), g.written)).small().color(theme::TEXT_DIM));
        {
            let blocks = g.blocks.len();
            ui.horizontal(|ui| {
                if ui.add_enabled(blocks > 0, egui::Button::new("Save pcap…")).on_hover_text("Write the collected GSMTAP blocks to a .pcap file").clicked() {
                    let pcap = self.rig.dec.gsm.build_pcap();
                    if self.save_as("rustsdr-gsm.pcap", &pcap) {
                        self.rig.dec.gsm.written = blocks;
                    }
                }
                // A web page cannot send UDP: live GSMTAP is desktop only.
                #[cfg(not(target_arch = "wasm32"))]
                {
                let g = &mut self.rig.dec.gsm;
                let mut live = g.loopback.is_some();
                if ui.checkbox(&mut live, "Stream to 127.0.0.1:4729").on_hover_text("Live GSMTAP: watch System Information arrive in Wireshark. Copy the command and run it in a terminal.").changed() {
                    g.loopback = live.then(|| export::loopback_socket().ok()).flatten();
                }
                if ui.button("📋  Copy Wireshark command").on_hover_text(WIRESHARK).clicked() {
                    ui.ctx().copy_text(WIRESHARK.into());
                    self.toast("Copied. Paste it into a terminal; Wireshark opens already capturing", false);
                }
                }
            });
        }
    }
}
