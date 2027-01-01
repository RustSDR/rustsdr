//! ⚡ Field strength (Tools): the electric field at the antenna in dBµV/m, from the selected
//! receiver's level, the antenna factor you enter and your cable loss. Logs readings over time and
//! saves them as CSV.
//!
//! The standard relation is E (dBµV/m) = V (dBµV at the receiver input) + AF (dB/m) + cable loss
//! (dB). V comes from the receiver's level in dBm plus 107 (1 µV into 50 Ω is −107 dBm, so
//! dBµV = dBm + 107). The dBm itself rests on the spectrum calibration (0 dBFS = cal_db dBm, set in
//! Spectrum options from a source of known power); without that calibration the figure is relative,
//! not a true field strength, and the panel says so.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};

/// Most rows kept; past it the oldest goes.
// shortcut: in-memory only; export to CSV to keep a run.
const MAX: usize = 20_000;

/// E in dBµV/m from the receiver-input level in dBµV, the antenna factor (dB/m) and the cable loss
/// (dB). The textbook relation E = V + AF + cable loss.
pub(crate) fn field_strength_dbuv_per_m(level_dbuv: f64, af_db_per_m: f64, cable_loss_db: f64) -> f64 {
    level_dbuv + af_db_per_m + cable_loss_db
}

/// The receiver-input level in dBµV from a dBFS reading and the 0-dBFS-in-dBm calibration, into
/// 50 Ω (dBµV = dBm + 107).
fn level_dbuv(level_dbfs: f32, cal_dbm_at_0dbfs: f32) -> f64 {
    f64::from(level_dbfs + cal_dbm_at_0dbfs) + 107.0
}

/// Antenna factor (dB/m) at `mhz`: linear interpolation in `table` (ascending by frequency, clamped
/// to its ends), or the single `af` when the table is empty.
pub(crate) fn af_at(mhz: f64, af: f64, table: &[(f64, f64)]) -> f64 {
    let [first, .., last] = table else {
        return table.first().map_or(af, |t| t.1);
    };
    if mhz <= first.0 {
        return first.1;
    }
    if mhz >= last.0 {
        return last.1;
    }
    for w in table.windows(2) {
        if mhz <= w[1].0 {
            let (f0, a0, f1, a1) = (w[0].0, w[0].1, w[1].0, w[1].1);
            return a0 + (mhz - f0) / (f1 - f0) * (a1 - a0);
        }
    }
    last.1
}

/// One logged measurement.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    unix: f64,
    freq_hz: f64,
    /// Receiver-input level, dBµV.
    level_dbuv: f64,
    af: f64,
    cable: f64,
    /// Field strength, dBµV/m.
    e: f64,
}

/// One CSV cell, quoted per RFC 4180 when it holds a comma, quote or newline.
pub(crate) fn cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// The whole log as CSV, with a header row.
fn csv(rows: &[Row]) -> String {
    let mut s = String::from("Unix seconds,UTC time,Frequency MHz,Level dBµV,Antenna factor dB/m,Cable loss dB,Field strength dBµV/m\n");
    for r in rows {
        let time = sdr_ch_js8::utc_stamp(r.unix);
        let fields = [
            format!("{:.0}", r.unix),
            time[9..].to_string(),
            format!("{:.6}", r.freq_hz / 1e6),
            format!("{:.1}", r.level_dbuv),
            format!("{:.2}", r.af),
            format!("{:.2}", r.cable),
            format!("{:.1}", r.e),
        ];
        s.push_str(&fields.iter().map(|f| cell(f)).collect::<Vec<_>>().join(","));
        s.push('\n');
    }
    s
}

#[derive(Default)]
pub(crate) struct FieldStrength {
    pub(crate) open: bool,
    pub(crate) recording: bool,
    /// Antenna factor used when no table is given, dB/m.
    af_db_per_m: f64,
    cable_loss_db: f64,
    use_table: bool,
    /// (frequency MHz, antenna factor dB/m), kept sorted ascending.
    table: Vec<(f64, f64)>,
    rows: Vec<Row>,
}

impl FieldStrength {
    fn af(&self, mhz: f64) -> f64 {
        af_at(mhz, self.af_db_per_m, if self.use_table { &self.table } else { &[] })
    }

    /// Records one reading: the receiver's `dbfs` level at `hz`, with `cal` the 0-dBFS dBm.
    fn log(&mut self, unix: f64, hz: f64, dbfs: f32, cal: f32) {
        let v = level_dbuv(dbfs, cal);
        let af = self.af(hz / 1e6);
        let e = field_strength_dbuv_per_m(v, af, self.cable_loss_db);
        self.rows.push(Row { unix, freq_hz: hz, level_dbuv: v, af, cable: self.cable_loss_db, e });
        if self.rows.len() > MAX {
            self.rows.drain(..self.rows.len() - MAX);
        }
    }
}

impl App {
    pub(crate) fn fieldstrength_frame(&mut self, ctx: &egui::Context) {
        if self.fieldstrength.recording {
            if let Some((hz, dbfs)) = self.selected_channel().map(|c| (self.rig.center_hz + c.offset_hz, c.level_db)) {
                let cal = self.prefs.spec.cal_db;
                self.fieldstrength.log(unix_now(), hz, dbfs, cal);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if !self.fieldstrength.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "fieldstrength", "⚡  Field strength", &mut open, [840.0, 620.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.fieldstrength_body(ui));
        });
        self.fieldstrength.open = open;
    }

    fn fieldstrength_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        theme::page(
            ui,
            "Field strength",
            "The electric field at the antenna in dBµV/m, from the receiver's level, your antenna factor and cable loss.",
            "E (dBµV/m) = received level (dBµV) + antenna factor (dB/m) + cable loss (dB). The antenna factor is a property of your antenna at each frequency, from its data sheet or a calibration; enter one value, or a frequency table the app reads off against the tuned frequency. Cable loss is the loss of the feeder between antenna and receiver.",
        );

        self.fieldstrength.table.sort_by(|a, b| a.0.total_cmp(&b.0));
        let tuned = self.selected_channel().map(|c| (self.rig.center_hz + c.offset_hz, c.level_db));
        let cal = self.prefs.spec.cal_db;

        // What the dBµV reference means — never fake the calibration.
        if cal == 0.0 {
            ui.label(RichText::new("⚠  Not calibrated: 0 dBFS is taken as 0 dBm, so the level and field strength are RELATIVE, not absolute. For real dBµV/m, calibrate against a source of known power in Spectrum options (0 dBFS in dBm).").small().color(theme::WARN));
        } else {
            ui.label(dim(&format!("Reference: 0 dBFS = {cal:.1} dBm (set in Spectrum options). 1 µV into 50 Ω = −107 dBm, so dBµV = dBm + 107.")));
        }
        ui.add_space(4.0);

        let fs = &mut self.fieldstrength;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut fs.use_table, "Antenna factor table").on_hover_text("Off: one antenna factor at all frequencies. On: a frequency table the app interpolates at the tuned frequency.");
            if !fs.use_table {
                ui.label("Antenna factor");
                ui.add(egui::DragValue::new(&mut fs.af_db_per_m).range(-20.0..=80.0).speed(0.1).suffix(" dB/m").max_decimals(2))
                    .on_hover_text("Your antenna's factor at this frequency, from its data sheet or calibration.");
            }
            ui.add_space(12.0);
            ui.label("Cable loss");
            ui.add(egui::DragValue::new(&mut fs.cable_loss_db).range(0.0..=60.0).speed(0.05).suffix(" dB").max_decimals(2))
                .on_hover_text("Loss of the feeder between antenna and receiver at this frequency.");
        });

        if fs.use_table {
            ui.add_space(4.0);
            ui.label(dim("Frequency (MHz) and antenna factor (dB/m); interpolated at the tuned frequency, held flat outside the table."));
            let mut remove = None;
            egui::Grid::new("fs_af_table").num_columns(3).spacing([10.0, 2.0]).show(ui, |ui| {
                for (i, (mhz, af)) in fs.table.iter_mut().enumerate() {
                    ui.add(egui::DragValue::new(mhz).range(0.001..=6000.0).speed(0.1).suffix(" MHz").max_decimals(3));
                    ui.add(egui::DragValue::new(af).range(-20.0..=80.0).speed(0.1).suffix(" dB/m").max_decimals(2));
                    if ui.small_button("✖").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                fs.table.remove(i);
            }
            if ui.small_button("➕  Add a frequency").clicked() {
                let next = fs.table.last().map_or(100.0, |t| t.0 * 2.0);
                fs.table.push((next, fs.table.last().map_or(0.0, |t| t.1)));
            }
        }
        ui.add_space(6.0);

        // The live reading.
        match tuned {
            Some((hz, dbfs)) => {
                let v = level_dbuv(dbfs, cal);
                let af = self.fieldstrength.af(hz / 1e6);
                let e = field_strength_dbuv_per_m(v, af, self.fieldstrength.cable_loss_db);
                let uv_per_m = 10f64.powf(e / 20.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(dim(&format!("{} · level {v:.1} dBµV · AF {af:.2} dB/m ·", crate::app::fmt_hz(hz))));
                    ui.label(RichText::new(format!("E = {e:.1} dBµV/m")).strong().heading());
                    ui.label(dim(&format!("= {}", fmt_uv_per_m(uv_per_m))));
                });
            }
            None => {
                ui.label(dim("No receiver selected — tune and select a receiver to read a level."));
            }
        }
        ui.add_space(6.0);

        let any = !self.fieldstrength.rows.is_empty();
        ui.horizontal(|ui| {
            let label = if self.fieldstrength.recording { "■  Stop logging" } else { "⏺  Log over time" };
            if ui.add_enabled(self.fieldstrength.recording || tuned.is_some(), super::sweep::primary(label, self.fieldstrength.recording)).on_hover_text("Records a row about once a second while running.").clicked() {
                self.fieldstrength.recording = !self.fieldstrength.recording;
            }
            if let Some((hz, dbfs)) = tuned
                && ui.button("Log one reading").clicked()
            {
                self.fieldstrength.log(unix_now(), hz, dbfs, cal);
            }
            ui.label(dim(&format!("{} rows", self.fieldstrength.rows.len())));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(any, egui::Button::new("Clear")).clicked() {
                    self.fieldstrength.rows.clear();
                }
                if ui.add_enabled(any, egui::Button::new("💾  Export CSV…")).clicked() {
                    let text = csv(&self.fieldstrength.rows);
                    self.save_as("field-strength.csv", text.as_bytes());
                }
            });
        });

        if any {
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                egui::Grid::new("fs_rows").num_columns(4).spacing([14.0, 2.0]).striped(true).show(ui, |ui| {
                    for r in self.fieldstrength.rows.iter().rev().take(60) {
                        ui.label(RichText::new(sdr_ch_js8::utc_stamp(r.unix)[9..].to_string()).small().color(theme::TEXT_DIM));
                        ui.label(RichText::new(crate::app::fmt_hz(r.freq_hz)).small());
                        ui.label(RichText::new(format!("{:.1} dBµV", r.level_dbuv)).small());
                        ui.label(RichText::new(format!("{:.1} dBµV/m", r.e)).strong());
                        ui.end_row();
                    }
                });
            });
        }
    }
}

/// A field strength in µV/m, V/m or mV/m, whichever reads cleanest.
fn fmt_uv_per_m(uv: f64) -> String {
    if uv >= 1e6 {
        format!("{:.3} V/m", uv / 1e6)
    } else if uv >= 1e3 {
        format!("{:.3} mV/m", uv / 1e3)
    } else {
        format!("{uv:.3} µV/m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_adds_level_af_and_cable() {
        assert_eq!(field_strength_dbuv_per_m(20.0, 10.0, 2.0), 32.0);
        // No antenna factor, no cable: E equals the received level.
        assert_eq!(field_strength_dbuv_per_m(15.0, 0.0, 0.0), 15.0);
    }

    #[test]
    fn level_in_dbuv_from_dbfs_and_calibration() {
        // −87 dBFS, 0 dBFS = 0 dBm: −87 dBm + 107 = 20 dBµV.
        assert_eq!(level_dbuv(-87.0, 0.0), 20.0);
        // The same −87 dBm from a −100 dBFS reading with 0 dBFS = +13 dBm.
        assert_eq!(level_dbuv(-100.0, 13.0), 20.0);
    }

    #[test]
    fn af_table_interpolates_and_clamps() {
        let table = [(100.0, 10.0), (200.0, 20.0)];
        assert_eq!(af_at(150.0, 0.0, &table), 15.0);
        assert_eq!(af_at(100.0, 0.0, &table), 10.0);
        assert_eq!(af_at(50.0, 0.0, &table), 10.0); // below the table: held flat
        assert_eq!(af_at(300.0, 0.0, &table), 20.0); // above the table: held flat
        assert_eq!(af_at(150.0, 7.0, &[]), 7.0); // empty table: the single value
        assert_eq!(af_at(150.0, 0.0, &[(144.0, 9.0)]), 9.0); // one entry: that value
    }

    #[test]
    fn csv_has_header_and_a_known_row() {
        let rows = [Row { unix: 1_700_000_040.0, freq_hz: 100_000_000.0, level_dbuv: 20.0, af: 10.0, cable: 2.0, e: 32.0 }];
        let out = csv(&rows);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "Unix seconds,UTC time,Frequency MHz,Level dBµV,Antenna factor dB/m,Cable loss dB,Field strength dBµV/m");
        assert_eq!(lines[1], "1700000040,221400,100.000000,20.0,10.00,2.00,32.0");
    }
}
