//! Daily decode logs: every decoded message as one JSON line in
//! `<recordings>/Decoded/<decoder>-<local date>.jsonl`, for any decoder, when switched on.

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Not messages: status, meters, picture lines and slides (large, and saved as pictures instead).
pub(crate) fn logged(kind: &str) -> bool {
    sdr_dev_node::proto::is_message(kind)
        && !kind.ends_with("_status")
        && !matches!(kind, "dect_occupancy" | "lora_heard" | "dab_slide" | "picture")
}

/// The file name and the line for one message heard at `unix` (seconds).
fn entry(decoder: &str, kind: &str, p: &Value, unix: f64) -> (String, String) {
    let t = crate::platform::local(unix);
    let file = format!("{decoder}-{}.jsonl", t.format("%Y-%m-%d"));
    let line = json!({ "time": t.to_rfc3339(), "kind": kind, "data": p });
    (file, line.to_string())
}

/// shortcut: opens the file for each line; fine at message rates, keep it open if a decoder ever logs hundreds a second.
fn append(dir: &Path, file: &str, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(file))?;
    writeln!(f, "{line}")
}

impl App {
    fn decode_log_dir(&self) -> Option<PathBuf> {
        Some(self.rig.rec.dir.clone().or_else(sdr_mcp::recordings_dir)?.join("Decoded"))
    }

    /// Called for every decoded event; writes it when logging is on.
    pub(crate) fn log_decoded(&mut self, kind: &str, p: &Value) {
        if !self.prefs.decode_log || !logged(kind) {
            return;
        }
        let Some(dir) = self.decode_log_dir() else {
            return;
        };
        let decoder = self.rig.dec.running.unwrap_or(kind);
        let (file, line) = entry(decoder, kind, p, crate::ui::decoders::unix_now());
        self.decode_log_error = append(&dir, &file, &line).err().map(|e| format!("{}: {e}", dir.join(&file).display()));
    }

    /// The switch on each decoder's card.
    pub(crate) fn decode_log_card(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.prefs.decode_log, "Save every decode to a daily log file")
                .on_hover_text("Each decoded message as one JSON line (JSONL) with its local time, in Recordings/Decoded, one file per decoder and day. The same switch for every decoder.");
            if let Some(dir) = self.decode_log_dir()
                && ui.small_button("Open folder").clicked()
            {
                crate::ui::channel_lists::reveal(&dir);
            }
        });
        if let Some(e) = self.decode_log_error.as_ref().filter(|_| self.prefs.decode_log) {
            ui.label(RichText::new(format!("Not saved: {e}")).small().color(theme::BAD));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_per_message_in_a_daily_file() {
        let dir = std::env::temp_dir().join(format!("sdr-decode-log-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let p = json!({ "text": "CQ" });
        let (file, line) = entry("ft8", "ft8", &p, 1.7e9);
        assert!(file.starts_with("ft8-") && file.ends_with(".jsonl") && file.len() == "ft8-2023-11-14.jsonl".len(), "{file}");
        append(&dir, &file, &line).unwrap();
        append(&dir, &file, &line).unwrap();
        let text = std::fs::read_to_string(dir.join(&file)).unwrap();
        let rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0]["kind"], &rows[0]["data"]), (&json!("ft8"), &p));
        assert!(rows[0]["time"].as_str().unwrap().contains('T'));
        assert!(logged("tetra_sds") && !logged("dab_status") && !logged("level") && !logged("dab_slide"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
