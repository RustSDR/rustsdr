//! "Calibrate this radio": measure the clock error against a reference and keep the correction
//! for this one dongle (driver + serial), so it is applied whenever that dongle is opened.
//!
//! References: a steady signal whose exact frequency the user knows (a carrier or Morse beacon;
//! an FM station to about ±2 ppm) (works on any radio and band), or a
//! GSM/LTE mast through the cell-scanner card. The known-signal measurement averages the full
//! spectrum for one second at a time and takes the power-weighted centre of the signal above the
//! local noise floor, eight times; the spread of those eight is shown as the uncertainty.

use super::decoders::unix_now;
use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::Command;
use web_time::{Duration, Instant};

/// One-second readings per measurement. An FM station's centre wanders with its audio (several
/// ppm from one second to the next), so it gets more of them than a steady carrier.
const SECONDS: usize = 8;
const SECONDS_FM: usize = 20;

/// A correction kept for one dongle.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Calibration {
    /// The `ppm` device setting to use.
    pub(crate) ppm: i64,
    /// How it was found, e.g. "103.900 MHz FM station, ±0.3 ppm" or "set by hand".
    pub(crate) how: String,
    /// Unix seconds.
    pub(crate) when: u64,
}

struct Run {
    f_true: f64,
    half: f64,
    /// Linear power summed over this second's frames, and their count.
    acc: Vec<f64>,
    frames: usize,
    /// Spectrum layout the sums belong to.
    center: f64,
    rate: f64,
    second: Instant,
    started: Instant,
    /// ppm seen in each finished second, and how many to take.
    seen: Vec<f64>,
    want: usize,
}

#[derive(Default)]
pub(crate) struct Calibrate {
    pub(crate) open: bool,
    freq_mhz: f64,
    /// FM broadcast (±100 kHz) rather than a narrow carrier (±6 kHz).
    wide: bool,
    run: Option<Run>,
    /// (ppm seen, spread) of the last measurement, or why it failed.
    result: Option<Result<(f64, f64), String>>,
}

impl Calibrate {
    pub(crate) fn set_reference(&mut self, mhz: f64, wide: bool) {
        (self.freq_mhz, self.wide) = (mhz, wide);
    }
    pub(crate) fn result(&self) -> Option<Result<(f64, f64), String>> {
        self.result.clone()
    }
}

/// Power-weighted centre, in Hz from the spectrum centre, of what stands above the floor within
/// `±half` of `off`. `lin` is linear power, bin `i` at `(i − n/2)·rate/n`. `None` if nothing there
/// is at least 6 dB above the floor (the 20th percentile of the bins within `±2·half`).
pub(crate) fn centroid(lin: &[f64], rate: f64, off: f64, half: f64) -> Option<f64> {
    let n = lin.len() as f64;
    let hz = |i: usize| (i as f64 - n / 2.0) * rate / n;
    let near = |i: &usize, w: f64| (hz(*i) - off).abs() <= w;
    let mut ring: Vec<f64> = (0..lin.len())
        .filter(|i| near(i, 2.0 * half))
        .map(|i| lin[i])
        .collect();
    if ring.len() < 5 {
        return None;
    }
    ring.sort_by(f64::total_cmp);
    let floor = ring[ring.len() / 5];
    let (mut w, mut wf, mut peak) = (0.0, 0.0, 0.0f64);
    for i in (0..lin.len()).filter(|i| near(i, half)) {
        let p = (lin[i] - floor).max(0.0);
        w += p;
        wf += p * hz(i);
        peak = peak.max(lin[i]);
    }
    (peak >= 4.0 * floor && w > 0.0).then(|| wf / w)
}

/// "driver:id" of the open radio; `None` for recordings. (The demo radio counts, to try it out.)
pub(crate) fn dongle_key(app: &App) -> Option<String> {
    let d = app.rig.device.as_ref()?;
    (d.driver != "file").then(|| format!("{}:{}", d.driver, d.id))
}

impl App {
    /// Set the radio's correction and keep it for this dongle.
    pub(crate) fn keep_correction(&mut self, ppm: i64, how: String) {
        if self.rig.dev_settings["ppm"].as_i64() != Some(ppm) {
            self.rig.dev_settings["ppm"] = ppm.into();
            self.rig
                .engine
                .send(Command::SetDeviceSettings(self.rig.dev_settings.clone()));
        }
        if let Some(key) = dongle_key(self) {
            self.prefs.calibrations.insert(
                key,
                Calibration {
                    ppm,
                    how,
                    when: unix_now() as u64,
                },
            );
        }
    }

    /// Called for every spectrum frame while a measurement runs.
    pub(crate) fn calibrate_feed(&mut self, center: f64, rate: f64, db: &[f32]) {
        let Some(r) = self.rig.calibrate.run.as_mut() else {
            return;
        };
        if r.center != center || r.rate != rate || r.acc.len() != db.len() {
            // New layout (e.g. just retuned): start this second again.
            (r.center, r.rate, r.frames) = (center, rate, 0);
            r.acc = vec![0.0; db.len()];
            r.second = Instant::now();
        }
        for (a, d) in r.acc.iter_mut().zip(db) {
            *a += 10f64.powf(*d as f64 / 10.0);
        }
        r.frames += 1;
        if r.second.elapsed() >= Duration::from_secs(1) {
            if let Some(c) = centroid(&r.acc, rate, r.f_true - center, r.half) {
                r.seen.push((center + c - r.f_true) / r.f_true * 1e6);
            }
            r.acc.iter_mut().for_each(|a| *a = 0.0);
            (r.frames, r.second) = (0, Instant::now());
        }
        let want = r.want;
        let timed_out = r.started.elapsed() > Duration::from_secs(want as u64 * 2 + 4);
        if r.seen.len() >= want || timed_out {
            let seen = std::mem::take(&mut r.seen);
            let f = r.f_true;
            self.rig.calibrate.run = None;
            self.rig.calibrate.result = Some(if seen.len() < want / 2 {
                Err(format!(
                    "No steady signal found at {:.6} MHz. Check the frequency, the antenna, or try the other signal type.",
                    f / 1e6
                ))
            } else {
                let mean = seen.iter().sum::<f64>() / seen.len() as f64;
                let n = seen.len() as f64;
                let var = seen.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / (n - 1.0);
                // Uncertainty of the mean, not the spread of single seconds.
                Ok((mean, (var / n).sqrt()))
            });
        }
    }

    fn start_measuring(&mut self) {
        self.claim_radio("calibrate");
        let f_true = self.rig.calibrate.freq_mhz * 1e6;
        let (half, want) = if self.rig.calibrate.wide {
            (100e3, SECONDS_FM)
        } else {
            (6e3, SECONDS)
        };
        let (center, rate) = (self.rig.center_hz, self.rig.rate);
        // Keep the reference inside the view and clear of the zero-IF spike at the centre.
        let off = f_true - center;
        if off.abs() > 0.4 * rate - half || off.abs() < half + 25e3 {
            self.rig.engine.send(Command::SetFrequency {
                hz: f_true - rate / 4.0,
            });
        }
        if !self.rig.running {
            self.set_running(true);
        }
        let now = Instant::now();
        self.rig.calibrate.result = None;
        self.rig.calibrate.run = Some(Run {
            f_true,
            half,
            acc: Vec::new(),
            frames: 0,
            center: f64::NAN,
            rate,
            second: now,
            started: now,
            seen: Vec::new(),
            want,
        });
    }

    pub(crate) fn calibrate_window(&mut self, ctx: &egui::Context) {
        if !self.rig.calibrate.open {
            return;
        }
        if self.rig.calibrate.run.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let mut open = true;
        self.managed_window(
            ctx,
            "calibrate",
            "🎯  Calibrate this radio",
            &mut open,
            [460.0, 420.0],
            |app, ui| app.calibrate_body(ui),
        );
        if !open {
            self.rig.calibrate.open = false;
            self.rig.calibrate.run = None;
        }
    }

    fn calibrate_body(&mut self, ui: &mut egui::Ui) {
        let Some(key) = dongle_key(self) else {
            ui.label("Open a radio first. Recordings need no calibration.");
            return;
        };
        let Some(cur) = self.rig.dev_settings["ppm"].as_i64() else {
            ui.label("This radio has no frequency correction setting.");
            return;
        };
        let label = self
            .rig
            .device
            .as_ref()
            .map_or(String::new(), |d| d.label.clone());
        ui.label(RichText::new(label).strong());
        ui.label(format!("Correction now: {cur:+} ppm"));
        match self.prefs.calibrations.get(&key).cloned() {
            Some(c) => {
                ui.horizontal_wrapped(|ui| {
                    let age = ((unix_now() as u64).saturating_sub(c.when)) / 86_400;
                    let when = if age == 0 { "today".to_string() } else { format!("{age} days ago") };
                    ui.label(RichText::new(format!("Kept for this dongle: {:+} ppm ({}, {when})", c.ppm, c.how)).color(theme::TEXT_DIM))
                        .on_hover_text(format!("Applied every time {key} is opened. Crystals drift with temperature and age; measure again now and then."));
                    if ui.small_button("Forget").on_hover_text("Stop applying a correction for this dongle").clicked() {
                        self.prefs.calibrations.remove(&key);
                    }
                });
            }
            None => {
                ui.label(RichText::new("Nothing kept for this dongle yet.").color(theme::TEXT_DIM));
            }
        }
        ui.separator();

        ui.label(RichText::new("1. A signal whose exact frequency you know").strong());
        ui.add(egui::Label::new(RichText::new("Best: an unmodulated carrier or a Morse beacon whose frequency is published (narrow). An FM broadcast station works too, but only to about ±2 ppm. Avoid tone-modulated signals: the tone biases the centre. Works on every radio and band.").small().color(theme::TEXT_DIM)).wrap());
        let measuring = self.rig.calibrate.run.is_some();
        ui.add_enabled_ui(!measuring, |ui| {
            ui.horizontal(|ui| {
                ui.label("Frequency");
                let here = (self.rig.center_hz + self.selected_channel().map_or(0.0, |v| v.offset_hz)) / 1e6;
                if self.rig.calibrate.freq_mhz == 0.0 {
                    self.rig.calibrate.freq_mhz = here;
                }
                ui.add(egui::DragValue::new(&mut self.rig.calibrate.freq_mhz).range(0.1..=6000.0).speed(0.001).max_decimals(6).suffix(" MHz"));
                if ui.small_button("Use receiver").on_hover_text("Take the selected receiver's frequency").clicked() {
                    self.rig.calibrate.freq_mhz = (self.rig.center_hz + self.selected_channel().map_or(0.0, |v| v.offset_hz)) / 1e6;
                }
            });
            ui.horizontal(|ui| {
                let c = &mut self.rig.calibrate;
                ui.radio_value(&mut c.wide, false, "Narrow carrier").on_hover_text("A beacon, a pilot carrier or an unmodulated signal (±6 kHz)");
                ui.radio_value(&mut c.wide, true, "FM broadcast").on_hover_text("A broadcast FM station: its centre is the average of its spectrum over 20 s (±100 kHz). Rougher (about ±2 ppm), because the centre wanders with the audio.");
            });
        });
        ui.horizontal(|ui| {
            if measuring {
                let (n, want) = self.rig.calibrate.run.as_ref().map_or((0, 1), |r| (r.seen.len(), r.want));
                ui.add(egui::ProgressBar::new(n as f32 / want as f32).desired_width(200.0).text(format!("Measuring… {n}/{want} s")));
                if ui.button("Cancel").clicked() {
                    self.rig.calibrate.run = None;
                }
            } else if ui.button("▶  Measure").on_hover_text(format!("Listens for {SECONDS} s ({SECONDS_FM} s for an FM station). The radio retunes if needed so the signal sits away from the centre spike.")).clicked() {
                self.start_measuring();
            }
        });
        match self.rig.calibrate.result.clone() {
            Some(Ok((seen, spread))) => {
                let new = cur - seen.round() as i64;
                let f = self.rig.calibrate.freq_mhz;
                ui.label(
                    RichText::new(format!("Clock error: {:+.2} ppm (±{spread:.2})", -seen))
                        .strong(),
                )
                .on_hover_text(format!(
                    "The signal appears {:+.0} Hz from {f:.6} MHz",
                    seen * f
                ));
                ui.horizontal(|ui| {
                    let what = if self.rig.calibrate.wide { "FM station" } else { "carrier" };
                    if ui
                        .add_enabled(spread < 1.5, egui::Button::new(format!("Save {new:+} ppm for this dongle")))
                        .on_hover_text("Set the correction and apply it whenever this dongle is opened. Measure again afterwards: it should read near 0.")
                        .on_disabled_hover_text("Uncertain by more than 1.5 ppm: measure again, or use a steadier or stronger signal")
                        .clicked()
                    {
                        self.keep_correction(new, format!("{f:.3} MHz {what}, ±{spread:.1} ppm"));
                        self.rig.calibrate.result = None;
                        self.toast(format!("Correction {new:+} ppm kept for this dongle"), false);
                    }
                });
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::BAD));
            }
            None => {}
        }
        ui.separator();
        ui.label(RichText::new("2. A mobile phone mast (most precise)").strong());
        ui.add(egui::Label::new(RichText::new("GSM 900 and LTE masts are accurate to 0.05 ppm. Opens the Calibrate card: pick a channel with a strong carrier, then press Apply there; the result is kept for this dongle too. Needs a radio that reaches 935–960 MHz (GSM) or the LTE band.").small().color(theme::TEXT_DIM)).wrap());
        if ui.button("Open the mast measurement").clicked() {
            self.start_decoder("cellscan");
        }
    }
}

impl Calibrate {
    /// A measurement is running (`ui::radio_use`).
    pub(super) fn measuring(&self) -> bool {
        self.run.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.run = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centroid_finds_a_carrier_between_bins() {
        // 4096 bins over 2.048 MS/s (500 Hz each); a carrier at +100 125 Hz spread over two bins.
        let (n, rate) = (4096, 2.048e6);
        let mut lin = vec![1.0; n];
        let bin = |hz: f64| (hz / (rate / n as f64) + n as f64 / 2.0) as usize;
        lin[bin(100_000.0)] += 750.0;
        lin[bin(100_500.0)] += 250.0;
        let c = centroid(&lin, rate, 100e3, 6e3).unwrap();
        assert!((c - 100_125.0).abs() < 1.0, "{c}");
        assert!(centroid(&vec![1.0; n], rate, 100e3, 6e3).is_none());
    }
}
