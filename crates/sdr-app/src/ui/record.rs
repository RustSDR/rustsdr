//! Record from the app, while the radio keeps running: the raw radio (IQ) as a 2-channel 16-bit WAV
//! that RustSDR and other SDR programs open again (sample rate in the header, frequency in the name),
//! or the sound you hear as a stereo WAV. Files go to ~/RustSDR/Recordings; in the browser the file
//! is kept in memory and downloaded when the recording stops.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_core::Complex32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
type Out = std::io::BufWriter<std::fs::File>;
#[cfg(target_arch = "wasm32")]
type Out = Mem;
type Wav = hound::WavWriter<Out>;

/// WAV sizes are 32-bit: stop a little before 4 GiB. The browser holds the file in memory until
/// it is downloaded, so it stops sooner there.
#[cfg(not(target_arch = "wasm32"))]
const MAX_BYTES: (u64, &str) = (4_000_000_000, "4 GB size limit of a WAV file");
#[cfg(target_arch = "wasm32")]
const MAX_BYTES: (u64, &str) = (500_000_000, "500 MB the browser keeps for a recording");

/// The file being written, in memory (browser); a clone reads it back once finished.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Default)]
pub(crate) struct Mem(Arc<Mutex<std::io::Cursor<Vec<u8>>>>);

#[cfg(target_arch = "wasm32")]
impl std::io::Write for Mem {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
impl std::io::Seek for Mem {
    fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.lock().unwrap().seek(p)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Iq,
    Sound,
}

pub(crate) struct Recording {
    kind: Kind,
    /// Desktop: the file. Browser: its name (the download's).
    path: PathBuf,
    #[cfg(target_arch = "wasm32")]
    mem: Mem,
    started: f64,
    writer: Arc<Mutex<Option<Wav>>>,
    bytes: Arc<AtomicU64>,
    /// Why it stopped by itself: retuned, write error, size limit.
    halted: Arc<Mutex<Option<String>>>,
}

#[derive(Default)]
pub(crate) struct Recorder {
    now: Option<Recording>,
    /// Where files go; `None` = ~/RustSDR/Recordings (tests set a temp folder).
    pub(crate) dir: Option<PathBuf>,
}

impl Recorder {
    /// An IQ recording is running (it and the workbench's level trigger both read the raw radio).
    pub(crate) fn recording_iq(&self) -> bool {
        self.now.as_ref().is_some_and(|r| r.kind == Kind::Iq)
    }

    /// (sound, I/Q): which recording is running (for rigctl, which the browser has not).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn kinds(&self) -> (bool, bool) {
        let kind = self.now.as_ref().map(|r| r.kind);
        (kind == Some(Kind::Sound), kind == Some(Kind::Iq))
    }
}

/// Writes `samples` (already ±1) as 16-bit; false (and a reason in `halted`) when it must stop.
fn write(w: &mut Wav, samples: impl ExactSizeIterator<Item = f32>, bytes: &AtomicU64, halted: &Mutex<Option<String>>) -> bool {
    let n = samples.len();
    let mut out = w.get_i16_writer(n as u32);
    for s in samples {
        out.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    let why = if let Err(e) = out.flush() {
        Some(format!("could not write the file ({e}); is the disk full?"))
    } else if bytes.fetch_add(2 * n as u64, Ordering::Relaxed) > MAX_BYTES.0 {
        Some(format!("it reached the {}", MAX_BYTES.1))
    } else {
        None
    };
    why.map(|w| *halted.lock().unwrap() = Some(w)).is_none()
}

impl App {
    /// Tests keep recordings out of the real folder.
    pub fn set_recordings_dir(&mut self, dir: PathBuf) {
        self.rig.rec.dir = Some(dir);
    }

    pub(crate) fn start_recording(&mut self, kind: Kind) {
        #[cfg(not(target_arch = "wasm32"))]
        let Some(dir) = self.rig.rec.dir.clone().or_else(sdr_mcp::recordings_dir) else {
            return self.toast("No home folder to save recordings in", true);
        };
        #[cfg(target_arch = "wasm32")]
        let dir = PathBuf::new();
        let (freq, rate) = (self.rig.center_hz, self.rig.rate);
        let unix = crate::ui::decoders::unix_now() as u64;
        let (name, wav_rate) = match kind {
            // `_<freq>Hz_` is the SDR++ naming RustSDR's file player reads the frequency from.
            Kind::Iq => (format!("rustsdr_{unix}_{freq:.0}Hz_{rate:.0}sps.wav"), rate as u32),
            Kind::Sound => {
                let heard = self.selected_channel().map_or(freq, |c| freq + c.offset_hz);
                (format!("rustsdr_sound_{unix}_{heard:.0}Hz.wav"), sdr_ch_radio::AUDIO_RATE as u32)
            }
        };
        let path = dir.join(name);
        let spec = hound::WavSpec { channels: 2, sample_rate: wav_rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        // Never over an earlier recording: a new name (`-2`) when one started within the same second.
        #[cfg(not(target_arch = "wasm32"))]
        let made = std::fs::create_dir_all(&dir)
            .and_then(|_| sdr_stt::record::create_new(&path))
            .map_err(|e| e.to_string())
            .and_then(|(p, f)| Ok((hound::WavWriter::new(std::io::BufWriter::new(f), spec).map_err(|e| e.to_string())?, p)));
        #[cfg(target_arch = "wasm32")]
        let mem = Mem::default();
        #[cfg(target_arch = "wasm32")]
        let made = hound::WavWriter::new(mem.clone(), spec).map(|w| (w, path.clone())).map_err(|e| e.to_string());
        let (w, path) = match made {
            Ok(w) => w,
            Err(e) => return self.toast(format!("Could not start recording: {}: {e}", path.display()), true),
        };
        let writer = Arc::new(Mutex::new(Some(w)));
        let (bytes, halted) = (Arc::new(AtomicU64::new(0)), Arc::new(Mutex::new(None)));
        let (wr, b, h) = (writer.clone(), bytes.clone(), halted.clone());
        // The raw radio has one tap: an IQ recording takes it from the workbench's level trigger.
        if kind == Kind::Iq {
            self.workbench.iq.armed = None;
        }
        match kind {
            Kind::Iq => self.rig.engine.set_iq_tap(Some(Box::new(move |f, r, block: &[Complex32]| {
                let mut g = wr.lock().unwrap();
                let Some(w) = g.as_mut() else { return };
                if (f, r) != (freq, rate) {
                    // One file holds one frequency and rate: its name and header say which.
                    *h.lock().unwrap() = Some("the radio was retuned (a recording keeps one frequency)".into());
                } else if write(w, (0..2 * block.len()).map(|k| if k % 2 == 0 { block[k / 2].re } else { block[k / 2].im }), &b, &h) {
                    return;
                }
                *g = None; // dropping the writer finishes the file
            }))),
            Kind::Sound => self.rig.engine.set_recorder(Some(Box::new(move |mix: &[f32]| {
                let mut g = wr.lock().unwrap();
                if let Some(w) = g.as_mut()
                    && !write(w, mix.iter().copied(), &b, &h)
                {
                    *g = None;
                }
            }))),
        }
        self.rig.rec.now = Some(Recording {
            kind,
            path,
            #[cfg(target_arch = "wasm32")]
            mem,
            started: self.now,
            writer,
            bytes,
            halted,
        });
    }

    pub(crate) fn stop_recording(&mut self, why: Option<String>) {
        let Some(r) = self.rig.rec.now.take() else { return };
        match r.kind {
            Kind::Iq => self.rig.engine.set_iq_tap(None),
            Kind::Sound => self.rig.engine.set_recorder(None),
        }
        let done = r.writer.lock().unwrap().take().map_or(Ok(()), |w| w.finalize());
        let file = r.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        #[cfg(target_arch = "wasm32")]
        if done.is_ok() {
            let wav = std::mem::take(r.mem.0.lock().unwrap().get_mut());
            if let Some(w) = &why {
                self.toast(format!("Recording stopped because {w}."), true);
            }
            self.save_as(&file, &wav);
            return;
        }
        match (done, why) {
            (Err(e), _) => self.toast(format!("Recording {file} may be cut short: {e}"), true),
            (Ok(()), Some(w)) => self.toast(format!("Recording stopped because {w}. Saved {file} in Recordings."), true),
            (Ok(()), None) => self.toast(format!("Saved {file} in Recordings"), false),
        }
    }

    /// Each frame: stop a recording that halted by itself, or whose radio went away.
    pub(crate) fn record_poll(&mut self) {
        let Some(r) = &self.rig.rec.now else { return };
        let why = r.halted.lock().unwrap().take();
        if why.is_some() || self.rig.device.is_none() {
            self.stop_recording(why.or(Some("the radio was closed".into())));
        }
    }

    /// The status bar's ⏺ Record menu, or the running recording with its Stop button.
    pub(crate) fn record_button(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = &self.rig.rec.now {
            let secs = (self.now - r.started).max(0.0) as u64;
            let mb = r.bytes.load(Ordering::Relaxed) as f64 / 1e6;
            let what = if r.kind == Kind::Iq { "IQ" } else { "sound" };
            let text = RichText::new(format!("⏹  Recording {what} {}:{:02} · {mb:.0} MB", secs / 60, secs % 60)).color(theme::BAD);
            let at = if cfg!(target_arch = "wasm32") { "it downloads when it stops".to_string() } else { format!("saving to {}", r.path.display()) };
            if ui.button(text).on_hover_text(format!("Click to stop; {at}")).clicked() {
                self.stop_recording(None);
            }
            return;
        }
        let rate = self.rig.rate;
        ui.menu_button("⏺  Record", |ui| {
            let iq = format!("Saves the radio's raw samples across the whole {:.1} MHz view at {} as a WAV file you can open again in RustSDR (Sources) or other SDR programs, to listen and decode later. About {:.0} MB a minute; a file stops at 4 GB. Retuning ends it.", rate / 1e6, fmt_hz(self.rig.center_hz), rate * 4.0 * 60.0 / 1e6);
            if ui.button("📻  Raw radio (IQ)").on_hover_text(iq).clicked() {
                self.start_recording(Kind::Iq);
                ui.close();
            }
            if ui.button("🔊  Sound (what you hear)").on_hover_text("Saves what comes out of the speakers, every receiver mixed, as a 48 kHz stereo WAV. About 11 MB a minute.").clicked() {
                self.start_recording(Kind::Sound);
                ui.close();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button("📂  Open the Recordings folder").clicked() {
                if let Some(dir) = self.rig.rec.dir.clone().or_else(sdr_mcp::recordings_dir) {
                    crate::ui::channel_lists::reveal(&dir);
                }
                ui.close();
            }
        });
    }
}
