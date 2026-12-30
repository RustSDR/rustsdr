//! The amateur digital TV (DVB-S/S2) card's decoded window: what is received, the input stream
//! followed, the services or GSE packets and the recording of the whole transport stream.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use serde_json::{Value, json};

/// The symbol rates hams use, kS/s.
const RATES: [u32; 9] = [66, 125, 250, 333, 500, 1000, 1500, 2000, 4000];

#[derive(Default)]
pub(crate) struct Datv {
    pub(crate) status: Value,
    pub(crate) services: Vec<Value>,
    /// The .ts file being written.
    pub(crate) recording: Option<String>,
    /// The input stream asked for (`None`: the first one seen).
    pub(crate) isi: Option<u8>,
    /// The latest GSE PDUs, oldest first.
    pub(crate) gse: Vec<Value>,
}

impl Datv {
    pub(crate) fn on_event(&mut self, kind: &str, p: Value) {
        match kind {
            "datv_status" => self.status = p,
            "datv_services" => self.services = p["services"].as_array().cloned().unwrap_or_default(),
            "datv_gse" => {
                self.gse.push(p);
                if self.gse.len() > 50 {
                    self.gse.remove(0);
                }
            }
            _ => {}
        }
    }
}

/// "DVB-S2 · QPSK 4/5 · short, pilots · 1500 kS/s · MER 9.1 dB · +1.2 kHz".
pub(crate) fn line(s: &Value) -> String {
    let mut parts: Vec<String> = [&s["standard"], &s["modulation"], &s["frame"]].iter().filter_map(|v| v.as_str().map(String::from)).collect();
    if let Some(i) = s["isi"].as_u64() {
        parts.push(format!("stream {i}"));
    }
    if s["stream"] == "GSE" {
        parts.push("GSE".into());
    }
    parts.push(format!("{:.0} kS/s", s["symbol_rate"].as_f64().unwrap_or(0.0) / 1e3));
    if let Some(m) = s["mer_db"].as_f64() {
        parts.push(format!("MER {m:.1} dB"));
    }
    if let Some(o) = s["offset_hz"].as_f64() {
        parts.push(format!("{:+.1} kHz", o / 1e3));
    }
    parts.join(" · ")
}

impl App {
    /// The decoded window: standard and MODCOD, reception, services, symbol rate and recording.
    pub(crate) fn datv_body(&mut self, ui: &mut egui::Ui) {
        let st = &self.rig.dec.datv;
        let s = st.status.clone();
        let rate = s["symbol_rate"].as_f64().unwrap_or(0.0);
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label("Symbol rate");
            egui::ComboBox::from_id_salt("datv_rate").selected_text(format!("{:.0} kS/s", rate / 1e3)).show_ui(ui, |ui| {
                for r in RATES {
                    let hz = r as f64 * 1e3;
                    if ui.selectable_label((hz - rate).abs() < 1.0, format!("{r} kS/s")).clicked() {
                        pick = Some(hz);
                    }
                }
            })
            .response
            .on_hover_text("The transmitter's symbol rate: the receiver does not find it by itself. The radio must run at 1.5 times it or more.");
        });
        if s["locked"] == true {
            ui.label(RichText::new(line(&s)).strong());
            let mut state = format!("Receiving · {} packets · {} damaged", s["packets"].as_u64().unwrap_or(0), s["errors"].as_u64().unwrap_or(0));
            if s["standard"] == "DVB-S2" {
                state += &format!(" · {} frames, {} lost", s["frames"].as_u64().unwrap_or(0), s["bad_frames"].as_u64().unwrap_or(0));
            }
            ui.label(RichText::new(state).color(theme::TEXT_DIM)).on_hover_text("Transport stream packets after error correction; damaged ones could not be repaired. MER is the signal quality: QPSK needs about 4 dB, 8PSK about 8, 16APSK about 11, 32APSK about 14.");
        } else if s.is_null() {
            ui.label(RichText::new("Starting…").color(theme::TEXT_DIM));
        } else {
            ui.label(RichText::new("Looking for DVB-S2 frame headers and DVB-S sync bytes at this symbol rate…").color(theme::TEXT_DIM));
        }
        if let Some(e) = s["error"].as_str() {
            ui.label(RichText::new(e).color(theme::BAD));
        }
        let isis: Vec<u64> = s["isis"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
        let mut isi = None;
        if !isis.is_empty() {
            ui.horizontal(|ui| {
                ui.label("Stream");
                let shown = st.isi.map_or("first seen".to_string(), |i| i.to_string());
                egui::ComboBox::from_id_salt("datv_isi").selected_text(shown).show_ui(ui, |ui| {
                    if ui.selectable_label(st.isi.is_none(), "first seen").clicked() {
                        isi = Some(None);
                    }
                    for &i in &isis {
                        if ui.selectable_label(st.isi == Some(i as u8), i.to_string()).clicked() {
                            isi = Some(Some(i as u8));
                        }
                    }
                })
                .response
                .on_hover_text("This signal carries several input streams, each with its number (ISI). Only the one picked is decoded.");
            });
        }
        if !st.gse.is_empty() && theme::fold(ui, "GSE packets", "") {
            ui.label(RichText::new(format!("{} PDUs in all", s["pdus"].as_u64().unwrap_or(0))).color(theme::TEXT_DIM));
            egui::Grid::new("datv_gse").striped(true).num_columns(4).spacing([12.0, 4.0]).show(ui, |ui| {
                for g in st.gse.iter().rev().take(20) {
                    ui.label(RichText::new(g["protocol"].as_str().unwrap_or("")).strong());
                    ui.label(g["label"].as_str().unwrap_or("broadcast"));
                    ui.label(format!("{} bytes", g["length"].as_u64().unwrap_or(0)));
                    ui.label(match (g["src"].as_str(), g["dst"].as_str()) {
                        (Some(a), Some(b)) => format!("{a} → {b}"),
                        _ => String::new(),
                    });
                    ui.end_row();
                }
            });
        }
        if theme::fold(ui, "Services", "") {
        if st.services.is_empty() {
            ui.label(RichText::new("The list appears once the service tables have been received.").color(theme::TEXT_DIM));
        }
        egui::Grid::new("datv_services").striped(true).num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
            for sv in &st.services {
                ui.label(RichText::new(sv["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("(no name)")).strong());
                ui.label(sv["provider"].as_str().unwrap_or(""));
                let codecs: Vec<&str> = sv["streams"].as_array().into_iter().flatten().filter_map(|x| x["codec"].as_str()).collect();
                ui.label(RichText::new(codecs.join(", ")).small());
                ui.end_row();
            }
        });
        }
        let mut record = None;
        if !cfg!(target_arch = "wasm32") {
            ui.add_space(6.0);
            match &st.recording {
                Some(path) => {
                    ui.label(RichText::new(format!("Recording to {path} · {:.1} MB", s["recorded_bytes"].as_f64().unwrap_or(0.0) / 1e6)).small());
                    if ui.button("■ Stop recording").clicked() {
                        record = Some(false);
                    }
                }
                None => {
                    if ui.button("Record TS").on_hover_text("Write the whole transport stream to a .ts file in Movies/RustSDR (VLC and ffmpeg play it). Pictures and sound are not decoded in RustSDR itself.").clicked() {
                        record = Some(true);
                    }
                }
            }
        }
        if let Some(i) = isi {
            self.rig.dec.datv.isi = i;
        }
        if pick.is_some() || record.is_some() || isi.is_some() {
            self.datv_settings(pick.unwrap_or(rate), record);
        }
    }

    /// New symbol rate, and starts (`Some(true)`) or stops (`Some(false)`) the recording.
    fn datv_settings(&mut self, rate: f64, record: Option<bool>) {
        let Some(ch) = self.rig.dec.channel else { return };
        let mut path = self.rig.dec.datv.recording.clone();
        match record {
            Some(false) => path = None,
            Some(true) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    path = std::env::home_dir().map(|h| h.join("Movies").join("RustSDR")).filter(|d| std::fs::create_dir_all(d).is_ok()).map(|dir| {
                        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        dir.join(format!("datv-{secs}.ts")).to_string_lossy().into_owned()
                    });
                }
            }
            None => {}
        }
        self.rig.engine.send(Command::SetChannelSettings { id: ch, settings: json!({ "symbol_rate": rate, "record": path, "isi": self.rig.dec.datv.isi }) });
        if record == Some(true)
            && let Some(p) = &path
        {
            self.toast(format!("Recording to {p}"), false);
        }
        let st = &mut self.rig.dec.datv;
        st.recording = path;
        if (st.status["symbol_rate"].as_f64().unwrap_or(0.0) - rate).abs() > 1.0 {
            (st.status, st.services) = (Value::Null, Vec::new());
        }
    }
}
