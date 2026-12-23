//! The analog TV card's FPV band scan: borrows the radio (like the DVB-T scan), sweeps the 5.8 GHz
//! and 1.2/1.3 GHz FPV channels with `sdr_session::fpv`, and lists each busy channel as analog or
//! digital. Clicking one starts the video decoder there. Receive only. Also the video decoder's
//! settings (sound carrier, noise reduction, de-emphasis, deviation) and recording to PNG frames.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use super::scan;
use sdr_core::Command;
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct Fpv {
    /// One per busy channel (its strongest signal): channel, hz (the channel's), kind, power_db.
    pub(crate) found: Vec<Value>,
    /// Where the video decoder's Start tunes: a channel clicked in the list (else the band preset).
    pub(crate) tune: Option<f64>,
    /// The video decoder's settings: used at start and sent on change while it runs.
    set: sdr_ch_atv::Settings,
    #[cfg(not(target_arch = "wasm32"))]
    rec: Option<rec::Rec>,
    note: String,
    scan: Option<scan::Run>,
}

impl Fpv {
    /// A decoded picture: written to the recording, if one runs.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn record(&mut self, img: &egui::ColorImage) {
        if let Some(r) = &mut self.rec {
            r.push(img);
        }
    }
}

impl App {
    /// The video decoder's start settings: the card's controls with the band's demodulator.
    pub(crate) fn atv_settings(&mut self, preset: &str) -> serde_json::Value {
        let s = &mut self.rig.dec.fpv.set;
        if let Ok(d) = serde_json::from_value(serde_json::json!(preset)) {
            s.demod = d;
        }
        serde_json::to_value(&*s).unwrap_or_default()
    }

    /// Sound carrier, noise reduction, de-emphasis, deviation; recording.
    fn video_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Video settings").strong());
        let before = self.rig.dec.fpv.set.clone();
        let s = &mut self.rig.dec.fpv.set;
        ui.horizontal_wrapped(|ui| {
            ui.label("Sound carrier").on_hover_text("FM sound above the picture: 6.5 MHz on most FPV cameras, 6.0 or 5.5 MHz on some. Needs a sample rate above twice it (about 14 MS/s for 6.5 MHz).");
            for (hz, label) in [(0.0, "off"), (5.5e6, "5.5"), (6.0e6, "6.0"), (6.5e6, "6.5 MHz")] {
                ui.selectable_value(&mut s.audio_subcarrier_hz, hz, label);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::DragValue::new(&mut s.nr_frames).range(1..=4).prefix("Noise reduction ").suffix(" frame(s)"))
                .on_hover_text("Average each pixel over this many pictures (1 = off). Motion passes straight through.");
            ui.checkbox(&mut s.deemphasis, "De-emphasis").on_hover_text("For transmitters that pre-emphasise the video (14 dB shelf); off for most FPV cameras");
            let mut mhz = s.fm_deviation_hz / 1e6;
            ui.add(egui::DragValue::new(&mut mhz).range(0.5..=15.0).speed(0.05).fixed_decimals(1).prefix("Deviation ").suffix(" MHz"))
                .on_hover_text("FM peak deviation; only scales the picture (levels come from the sync pulses). 5 MHz suits most FPV cameras.");
            s.fm_deviation_hz = mhz * 1e6;
        });
        let st = &self.rig.dec;
        if st.fpv.set != before
            && st.running == Some("atv")
            && let Some(id) = st.channel
        {
            let settings = serde_json::to_value(&st.fpv.set).unwrap_or_default();
            self.rig.engine.send(Command::SetChannelSettings { id, settings });
        }
        #[cfg(not(target_arch = "wasm32"))]
        ui.horizontal(|ui| {
            let fpv = &mut self.rig.dec.fpv;
            match &fpv.rec {
                Some(r) => {
                    let text = format!("{} frame(s) in {}", r.frames(), r.dir.display());
                    if ui.button("■  Stop recording").clicked() {
                        fpv.rec = None;
                    }
                    ui.label(RichText::new(text).small().color(theme::TEXT_DIM));
                }
                None => {
                    let running = self.rig.dec.running == Some("atv");
                    if ui
                        .add_enabled(running, egui::Button::new("⏺  Record video"))
                        .on_hover_text("Save every picture as a PNG in a new folder under Movies/RustSDR in your home folder")
                        .on_disabled_hover_text("Start the video decoder first")
                        .clicked()
                    {
                        match rec::Rec::start() {
                            Ok(r) => self.rig.dec.fpv.rec = Some(r),
                            Err(e) => self.toast(format!("Could not record: {e}"), true),
                        }
                    }
                }
            }
        });
    }

    /// Scan button and the channels found, under the analog TV card.
    pub(crate) fn fpv_card(&mut self, ui: &mut egui::Ui, hw: bool) {
        self.video_controls(ui);
        ui.separator();
        ui.label(RichText::new("FPV band scan").strong());
        ui.add(
            egui::Label::new(
                RichText::new("Sweeps the 5.8 GHz bands R, A, B, E, F, L and the 1.2/1.3 GHz channels, then marks each busy channel analog (FM video with TV line sync) or digital (OFDM). Receive only. 5.8 GHz needs a HackRF.")
                    .small()
                    .color(theme::TEXT_DIM),
            )
            .wrap(),
        );
        {
            let scanning = self.rig.dec.fpv.scan.is_some();
            ui.horizontal(|ui| {
                if scanning {
                    if ui.button("■  Stop FPV scan").clicked()
                        && let Some(run) = &self.rig.dec.fpv.scan
                    {
                        run.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    ui.spinner();
                } else if ui
                    .add_enabled(hw, egui::Button::new("🔍  Scan FPV channels"))
                    .on_hover_text("One sweep over 1.0–1.37 and 5.32–5.96 GHz. The radio is busy for a few seconds.")
                    .on_disabled_hover_text("Needs a radio (or the demo), not a recording")
                    .clicked()
                {
                    self.claim_radio("atv");
                    let st = &mut self.rig.dec.fpv;
                    st.found.clear();
                    st.note = "Sweeping…".into();
                    let (run, job) = scan::start(self.ctx.clone(), fpv_plan());
                    st.scan = Some(run);
                    self.rig.engine.run_job(job);
                }
                ui.label(RichText::new(&self.rig.dec.fpv.note).small().color(theme::TEXT_DIM));
            });
        }
        let mut tune = None;
        for f in &self.rig.dec.fpv.found {
            let (kind, hz) = (f["kind"].as_str().unwrap_or(""), f["hz"].as_f64().unwrap_or(0.0));
            let text = format!(
                "{:<8} {:<10} {:7.1} MHz  {:6.1} dB",
                kind,
                f["channel"].as_str().unwrap_or(""),
                hz / 1e6,
                f["power_db"].as_f64().unwrap_or(0.0)
            );
            let colour = if kind == "analog" {
                theme::GOOD
            } else {
                theme::TEXT_DIM
            };
            let resp = ui.add(
                egui::Label::new(RichText::new(text).monospace().color(colour))
                    .sense(egui::Sense::click()),
            );
            if resp
                .on_hover_text("Click to show the video there")
                .clicked()
            {
                tune = Some(hz);
            }
        }
        if let Some(hz) = tune {
            self.rig.dec.fpv.tune = Some(hz);
            self.start_decoder("atv");
        }
    }

    /// Polled every frame: scan progress and its result.
    pub(crate) fn fpv_poll(&mut self) {
        let Some(run) = &self.rig.dec.fpv.scan else {
            return;
        };
        let msgs: Vec<scan::Msg> = run.rx.try_iter().collect();
        for msg in msgs {
            let st = &mut self.rig.dec.fpv;
            match msg {
                scan::Msg::Note(n) => st.note = n,
                scan::Msg::Found(f) => {
                    // One line per channel: the strongest signal on it.
                    let p = |v: &Value| v["power_db"].as_f64().unwrap_or(f64::NEG_INFINITY);
                    match st.found.iter_mut().find(|o| o["hz"] == f["hz"]) {
                        Some(o) if p(o) < p(&f) => *o = f,
                        Some(_) => {}
                        None => st.found.push(f),
                    }
                    st.found.sort_by(|a, b| a["hz"].as_f64().unwrap_or(0.0).total_cmp(&b["hz"].as_f64().unwrap_or(0.0)));
                }
                scan::Msg::Done(err) => {
                    st.scan = None;
                    st.note = err.unwrap_or_else(|| format!("Scan done: {} busy channel(s)", st.found.len()));
                }
            }
        }
    }
}

/// The FPV scan on the shared engine: sweep each range, look at each signal a megahertz or more
/// wide near a channel for one snippet, and name it analog or digital.
fn fpv_plan() -> scan::Plan {
    use sdr_session::fpv;
    let segments = fpv::RANGES.iter().map(|&(from, to)| scan::Segment::span(format!("Sweeping {:.2}–{:.2} GHz…", from / 1e9, to / 1e9), from, to)).collect();
    let gate = scan::Gate::Signals(Box::new(|rows, _| {
        fpv::signals(rows).into_iter().map(|(channel, _, peak, width, centre)| (scan::Channel { label: channel, fc: centre, bw: width }, peak as f64)).collect()
    }));
    let detect = scan::whole(|iq, rate, ch| {
        let (kind, confidence) = fpv::kind(iq, rate, ch.bw);
        let (channel, hz) = fpv::nearest(ch.fc)?;
        Some(json!({ "channel": channel, "hz": hz, "width_hz": ch.bw, "kind": kind, "confidence": confidence }))
    });
    // One snippet (~25 ms) per signal.
    let mut plan = scan::Plan::new(segments, gate, 0.025, detect);
    plan.sweep = |from, to, _| fpv::sweep_config(from, to);
    plan
}

/// Video recording: one PNG per picture, written by a thread so the UI never waits on the disk.
#[cfg(not(target_arch = "wasm32"))]
mod rec {
    use eframe::egui::ColorImage;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{SyncSender, sync_channel};

    pub(super) struct Rec {
        pub(super) dir: PathBuf,
        written: Arc<AtomicU64>,
        queued: u64,
        tx: SyncSender<(u64, ColorImage)>,
    }

    impl Rec {
        /// A new folder `Movies/RustSDR/fpv-<unix time>` and its writer thread.
        pub(super) fn start() -> Result<Self, String> {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let dir = std::env::home_dir()
                .ok_or("no home folder")?
                .join("Movies")
                .join("RustSDR")
                .join(format!("fpv-{secs}"));
            Self::start_in(dir)
        }

        pub(super) fn start_in(dir: PathBuf) -> Result<Self, String> {
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            // A short queue: if the disk falls behind, pictures are dropped rather than piling up.
            let (tx, rx) = sync_channel::<(u64, ColorImage)>(16);
            let written = Arc::new(AtomicU64::new(0));
            let (out, count) = (dir.clone(), written.clone());
            std::thread::Builder::new()
                .name("video rec".into())
                .spawn(move || {
                    for (n, img) in rx {
                        let rgb: Vec<u8> = img.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
                        let [w, h] = img.resolution();
                        let path = out.join(format!("frame-{n:06}.png"));
                        if image::save_buffer(&path, &rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8).is_err() {
                            return;
                        }
                        count.fetch_add(1, Ordering::Relaxed);
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(Self { dir, written, queued: 0, tx })
        }

        pub(super) fn push(&mut self, img: &ColorImage) {
            if self.tx.try_send((self.queued, img.clone())).is_ok() {
                self.queued += 1;
            }
        }

        /// Pictures on disk so far.
        pub(super) fn frames(&self) -> u64 {
            self.written.load(Ordering::Relaxed)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn frames_land_as_pngs() {
            let dir = std::env::temp_dir().join(format!("rustsdr-rec-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut r = super::Rec::start_in(dir.clone()).unwrap();
            let img = super::ColorImage::filled([4, 3], eframe::egui::Color32::RED);
            r.push(&img);
            r.push(&img);
            for _ in 0..200 {
                if r.frames() == 2 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(r.frames(), 2);
            assert!(dir.join("frame-000001.png").exists());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// The flag that stops the FPV band scan, while it runs (`ui::radio_use`).
impl Fpv {
    pub(super) fn scan_stop(&self) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.scan.as_ref().map(|r| &r.stop)
    }
}
