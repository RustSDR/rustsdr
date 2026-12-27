//! A general heard log: one row per decoded contact (callsign or station id, mode, band,
//! frequency, time, receiver), filled from the common decode path — not per decoder — and
//! exported as ADIF, CSV or the SOTA database's SWL CSV. A bounded in-memory list, no file kept.

use super::decode_log::logged;
use super::js8log::{ascii, band, field};
use crate::app::App;
use crate::ui::theme;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::VecDeque;

/// Rows kept in memory; past it the oldest goes.
// shortcut: in-memory only; add a rolling file if someone wants a permanent log.
const MAX: usize = 2000;

/// One heard station.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// Callsign or station id, as the decode carried it.
    pub id: String,
    /// The decoder/mode (the event kind).
    pub mode: String,
    /// The receiver's dial frequency, Hz (0 if not known).
    pub freq_hz: f64,
    pub unix: f64,
    /// What was listening: the running decoder, or the source.
    pub receiver: String,
}

/// The callsign or station id a decode carries, as a string; `None` if it names no station.
pub(crate) fn station_id(p: &Value) -> Option<String> {
    // In priority order: a callsign first, then the usual station identifiers.
    for k in ["call", "callsign", "flight", "ident", "tail", "from", "src", "mmsi", "icao", "hex", "serial", "id"] {
        match &p[k] {
            Value::String(s) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Value::Number(n) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

/// The SOTA band label (e.g. `14MHz`) for a frequency, or `""` outside the amateur HF/VHF bands.
fn sota_band(hz: f64) -> &'static str {
    match band(hz) {
        Some("160m") => "1.8MHz",
        Some("80m") => "3.5MHz",
        Some("60m") => "5MHz",
        Some("40m") => "7MHz",
        Some("30m") => "10MHz",
        Some("20m") => "14MHz",
        Some("17m") => "18MHz",
        Some("15m") => "21MHz",
        Some("12m") => "24MHz",
        Some("10m") => "28MHz",
        Some("6m") => "50MHz",
        Some("2m") => "144MHz",
        _ => "",
    }
}

/// The SOTA mode enumeration the import expects: CW, SSB, AM, FM, or Data for everything digital.
fn sota_mode(mode: &str) -> &'static str {
    match mode.to_ascii_lowercase().as_str() {
        "cw" => "CW",
        "ssb" | "usb" | "lsb" => "SSB",
        "am" => "AM",
        "fm" | "nfm" | "wfm" => "FM",
        _ => "Data",
    }
}

/// One CSV cell, quoted per RFC 4180 when it holds a comma, quote or newline.
fn cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// `(YYYYMMDD, HHMMSS)` in UTC for a Unix time.
fn stamp(unix: f64) -> (String, String) {
    let s = sdr_ch_js8::utc_stamp(unix);
    (s[..8].to_string(), s[9..].to_string())
}

/// The whole log as an ADIF file: a header and one `<EOR>` record per entry. `my_call` is the
/// listener's own callsign (left out when empty).
pub(crate) fn adif(entries: &[Entry], my_call: &str) -> String {
    let mut out = String::from("Heard log from RustSDR\n<ADIF_VER:5>3.1.4 <PROGRAMID:7>RustSDR <EOH>\n");
    for e in entries {
        let (date, time) = stamp(e.unix);
        let mut r = String::new();
        field(&mut r, "CALL", &ascii(&e.id.to_uppercase()));
        field(&mut r, "MODE", &ascii(&e.mode.to_uppercase()));
        field(&mut r, "BAND", band(e.freq_hz).unwrap_or(""));
        if e.freq_hz > 0.0 {
            field(&mut r, "FREQ", &format!("{:.6}", e.freq_hz / 1e6));
        }
        field(&mut r, "QSO_DATE", &date);
        field(&mut r, "TIME_ON", &time);
        field(&mut r, "OPERATOR", &ascii(&my_call.to_uppercase()));
        field(&mut r, "COMMENT", &ascii(&e.receiver));
        r.push_str("<EOR>");
        out.push_str(&r);
        out.push('\n');
    }
    out
}

/// The whole log as CSV, with a header row.
pub(crate) fn csv(entries: &[Entry]) -> String {
    let mut out = String::from("Call/ID,Mode,Band,Frequency MHz,Date,Time UTC,Receiver\n");
    for e in entries {
        let (date, time) = stamp(e.unix);
        let freq = if e.freq_hz > 0.0 { format!("{:.6}", e.freq_hz / 1e6) } else { String::new() };
        let row = [e.id.as_str(), e.mode.as_str(), band(e.freq_hz).unwrap_or(""), freq.as_str(), date.as_str(), time.as_str(), e.receiver.as_str()].map(cell);
        out.push_str(&row.join(","));
        out.push('\n');
    }
    out
}

/// The whole log as the SOTA database's SWL CSV (V2 layout): version, your call, your summit
/// (blank for an SWL), date `dd/mm/yy`, time `HHMM`, band, mode, the station heard, its summit
/// (blank), notes.
pub(crate) fn sota_swl(entries: &[Entry], my_call: &str) -> String {
    let mut out = String::new();
    for e in entries {
        let (date, time) = stamp(e.unix);
        let dmy = format!("{}/{}/{}", &date[6..8], &date[4..6], &date[2..4]);
        let row = ["V2", my_call, "", dmy.as_str(), &time[..4], sota_band(e.freq_hz), sota_mode(&e.mode), e.id.as_str(), "", e.receiver.as_str()];
        out.push_str(&row.iter().map(|s| cell(s)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    out
}

impl App {
    /// A decoded event: records a heard-log row when it names a station and is a real message
    /// (not status, a meter reading or a picture line).
    pub(crate) fn heardlog_note(&mut self, kind: &str, p: &Value) {
        if !logged(kind) {
            return;
        }
        let Some(id) = station_id(p) else { return };
        let receiver = self.rig.dec.running.unwrap_or(kind).to_string();
        self.heardlog.push_back(Entry { id, mode: kind.to_string(), freq_hz: self.decoder_dial().unwrap_or(0.0), unix: super::decoders::unix_now(), receiver });
        while self.heardlog.len() > MAX {
            self.heardlog.pop_front();
        }
    }

    /// The "Heard log" card: the most recent rows and the three export buttons.
    pub(crate) fn heardlog_card(&mut self, ui: &mut egui::Ui) {
        let call = self.prefs.tx.call.trim().to_uppercase();
        ui.label(RichText::new(format!("{} heard so far (newest first). A row for each decode that names a station.", self.heardlog.len())).small());
        if self.heardlog.is_empty() {
            ui.label(RichText::new("Nothing yet — start a decoder.").small().color(theme::TEXT_DIM));
        } else {
            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                egui::Grid::new("heardlog_rows").num_columns(4).spacing([10.0, 2.0]).striped(true).show(ui, |ui| {
                    for e in self.heardlog.iter().rev().take(30) {
                        ui.label(RichText::new(&e.id).strong());
                        ui.label(RichText::new(&e.mode).small());
                        ui.label(RichText::new(band(e.freq_hz).unwrap_or("")).small());
                        ui.label(RichText::new(stamp(e.unix).1).small().color(theme::TEXT_DIM));
                        ui.end_row();
                    }
                });
            });
        }
        let any = !self.heardlog.is_empty();
        ui.horizontal(|ui| {
            if ui.add_enabled(any, egui::Button::new("💾  Export ADIF…")).clicked() {
                let text = adif(self.heardlog.make_contiguous(), &call);
                self.save_as("heard-log.adi", text.as_bytes());
            }
            if ui.add_enabled(any, egui::Button::new("💾  Export CSV…")).clicked() {
                let text = csv(self.heardlog.make_contiguous());
                self.save_as("heard-log.csv", text.as_bytes());
            }
            if ui.add_enabled(any, egui::Button::new("💾  Export SOTA SWL CSV…")).on_hover_text("The SOTA database's SWL CSV (V2) layout; put your listener callsign in Settings first.").clicked() {
                let text = sota_swl(self.heardlog.make_contiguous(), &call);
                self.save_as("heard-log-sota-swl.csv", text.as_bytes());
            }
            if ui.add_enabled(any, egui::Button::new("Clear")).clicked() {
                self.heardlog.clear();
            }
        });
    }
}

/// Bounded, in-memory heard log.
pub(crate) type HeardLog = VecDeque<Entry>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn log() -> Vec<Entry> {
        vec![
            Entry { id: "K1ABC".into(), mode: "ft8".into(), freq_hz: 14_074_000.0, unix: 1_700_000_040.0, receiver: "ft8".into() },
            Entry { id: "2380101".into(), mode: "dmr".into(), freq_hz: 0.0, unix: 1_700_000_040.0, receiver: "digital".into() },
        ]
    }

    #[test]
    fn station_id_from_the_usual_fields() {
        assert_eq!(station_id(&json!({ "text": "CQ", "call": "K1ABC" })).as_deref(), Some("K1ABC"));
        assert_eq!(station_id(&json!({ "mmsi": 211234560 })).as_deref(), Some("211234560"));
        assert_eq!(station_id(&json!({ "icao": "4CA2D1", "flight": "SAS123" })).as_deref(), Some("SAS123"));
        assert_eq!(station_id(&json!({ "snr": -12 })), None);
        assert_eq!(station_id(&json!({ "call": "  " })), None);
    }

    #[test]
    fn adif_has_header_and_a_record_per_entry() {
        let r = adif(&log(), "OZ7TST");
        assert!(r.contains("<EOH>"));
        assert_eq!(r.matches("<EOR>").count(), 2);
        assert!(r.contains("<CALL:5>K1ABC "), "{r}");
        assert!(r.contains("<MODE:3>FT8 ") && r.contains("<BAND:3>20m ") && r.contains("<FREQ:9>14.074000 "), "{r}");
        assert!(r.contains("<QSO_DATE:8>20231114 ") && r.contains("<TIME_ON:6>221400 "), "{r}");
        assert!(r.contains("<OPERATOR:6>OZ7TST ") && r.contains("<COMMENT:3>ft8 "), "{r}");
        // No band or frequency for the zero-frequency row.
        assert!(r.contains("<CALL:7>2380101 <MODE:3>DMR <QSO_DATE"), "{r}");
    }

    #[test]
    fn csv_has_header_and_quotes_commas() {
        let c = csv(&log());
        let lines: Vec<&str> = c.lines().collect();
        assert_eq!(lines[0], "Call/ID,Mode,Band,Frequency MHz,Date,Time UTC,Receiver");
        assert_eq!(lines[1], "K1ABC,ft8,20m,14.074000,20231114,221400,ft8");
        assert_eq!(lines[2], "2380101,dmr,,,20231114,221400,digital");
        assert!(csv(&[Entry { receiver: "a, b".into(), ..log()[0].clone() }]).contains("\"a, b\""));
    }

    #[test]
    fn sota_swl_v2_columns() {
        let s = sota_swl(&log(), "OZ7TST");
        let first = s.lines().next().unwrap();
        // V2, your call, (blank summit), dd/mm/yy, HHMM, band, mode, their call, (blank summit), notes.
        assert_eq!(first, "V2,OZ7TST,,14/11/23,2214,14MHz,Data,K1ABC,,ft8");
        assert_eq!(sota_mode("cw"), "CW");
        assert_eq!(sota_mode("usb"), "SSB");
        assert_eq!(sota_band(7_040_000.0), "7MHz");
        assert_eq!(sota_band(0.0), "");
    }
}
