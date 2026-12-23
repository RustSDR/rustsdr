//! Record from the app, while the radio keeps running: the raw radio (IQ) as a 2-channel 16-bit WAV
//! that RustSDR and other SDR programs open again (sample rate in the header, frequency in the name),
//! the sound you hear as a stereo WAV, or (desktop) one receiver's own IQ as SigMF. Files go to ~/RustSDR/Recordings; in the browser the file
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
    /// One receiver's IQ, after its mixing and decimation, as SigMF (desktop).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Channel(u32),
}

/// What a recording writes to.
pub(crate) enum Sink {
    Wav(Wav),
    #[cfg(not(target_arch = "wasm32"))]
    Sigmf(std::io::BufWriter<std::fs::File>),
}

impl Sink {
    fn finish(self) -> Result<(), String> {
        match self {
            Sink::Wav(w) => w.finalize().map_err(|e| e.to_string()),
            #[cfg(not(target_arch = "wasm32"))]
            Sink::Sigmf(mut f) => std::io::Write::flush(&mut f).map_err(|e| e.to_string()),
        }
    }
}

pub(crate) struct Recording {
    kind: Kind,
    /// Desktop: the file. Browser: its name (the download's).
    path: PathBuf,
    #[cfg(target_arch = "wasm32")]
    mem: Mem,
    started: f64,
    writer: Arc<Mutex<Option<Sink>>>,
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
            // Never here: a receiver's IQ goes to `start_channel_recording`.
            Kind::Sound | Kind::Channel(_) => {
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
        let writer = Arc::new(Mutex::new(Some(Sink::Wav(w))));
        let (bytes, halted) = (Arc::new(AtomicU64::new(0)), Arc::new(Mutex::new(None)));
        let (wr, b, h) = (writer.clone(), bytes.clone(), halted.clone());
        match kind {
            Kind::Iq => self.rig.engine.set_iq_tap("record", Some(Box::new(move |f, r, block: &[Complex32]| {
                let mut g = wr.lock().unwrap();
                let Some(Sink::Wav(w)) = g.as_mut() else { return };
                if (f, r) != (freq, rate) {
                    // One file holds one frequency and rate: its name and header say which.
                    *h.lock().unwrap() = Some("the radio was retuned (a recording keeps one frequency)".into());
                } else if write(w, (0..2 * block.len()).map(|k| if k % 2 == 0 { block[k / 2].re } else { block[k / 2].im }), &b, &h) {
                    return;
                }
                *g = None; // dropping the writer finishes the file
            }))),
            Kind::Sound | Kind::Channel(_) => self.rig.engine.set_recorder(Some(Box::new(move |mix: &[f32]| {
                let mut g = wr.lock().unwrap();
                if let Some(Sink::Wav(w)) = g.as_mut()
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

    /// Records the selected receiver's own IQ (at its rate, centred on it) as SigMF.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_channel_recording(&mut self) {
        let Some(dir) = self.rig.rec.dir.clone().or_else(sdr_mcp::recordings_dir) else {
            return self.toast("No home folder to save recordings in", true);
        };
        let Some(id) = self.rig.selected.filter(|id| self.rig.channels.iter().any(|c| c.id == *id)) else {
            return self.toast("Select a receiver to record first", true);
        };
        let base = dir.join(format!("rustsdr_rx{id}_{}", crate::ui::decoders::unix_now() as u64));
        let (path, file) = match std::fs::create_dir_all(&dir).and_then(|_| sdr_dev_file::create_sigmf(&base)) {
            Ok(m) => m,
            Err(e) => return self.toast(format!("Could not start recording: {}: {e}", base.display()), true),
        };
        let writer = Arc::new(Mutex::new(Some(Sink::Sigmf(file))));
        let (bytes, halted) = (Arc::new(AtomicU64::new(0)), Arc::new(Mutex::new(None)));
        let (wr, b, h, data) = (writer.clone(), bytes.clone(), halted.clone(), path.clone());
        // The receiver's rate is known once its first block arrives: the metadata is written then.
        let mut at: Option<(f64, f64)> = None;
        let mut buf = Vec::new();
        self.rig.engine.set_channel_iq_tap(id, Some(Box::new(move |f, r, block: &[Complex32]| {
            let mut g = wr.lock().unwrap();
            let Some(Sink::Sigmf(w)) = g.as_mut() else { return };
            let why = match at {
                None => sdr_dev_file::write_sigmf_meta(&data, r, f, &format!("RustSDR receiver {id}")).err().map(|e| format!("could not write the metadata ({e})")),
                Some(was) if was != (f, r) => Some("the receiver moved or the radio was retuned (a recording keeps one frequency)".into()),
                Some(_) => None,
            };
            at = Some((f, r));
            let why = why.or_else(|| {
                buf.clear();
                sdr_core::iq::encode(sdr_core::iq::IqFormat::Cf32, block, &mut buf);
                b.fetch_add(buf.len() as u64, Ordering::Relaxed);
                std::io::Write::write_all(w, &buf).err().map(|e| format!("could not write the file ({e}); is the disk full?"))
            });
            if why.is_some() {
                *h.lock().unwrap() = why;
                *g = None;
            }
        })));
        self.rig.rec.now = Some(Recording { kind: Kind::Channel(id), path, started: self.now, writer, bytes, halted });
    }

    pub(crate) fn stop_recording(&mut self, why: Option<String>) {
        let Some(r) = self.rig.rec.now.take() else { return };
        match r.kind {
            Kind::Iq => self.rig.engine.set_iq_tap("record", None),
            Kind::Sound => self.rig.engine.set_recorder(None),
            Kind::Channel(id) => self.rig.engine.set_channel_iq_tap(id, None),
        }
        let done = r.writer.lock().unwrap().take().map_or(Ok(()), Sink::finish);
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
        } else if let Kind::Channel(id) = r.kind
            && !self.rig.channels.iter().any(|c| c.id == id)
        {
            self.stop_recording(Some("the receiver was closed".into()));
        }
    }

    /// The status bar's ⏺ Record menu, or the running recording with its Stop button.
    pub(crate) fn record_button(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = &self.rig.rec.now {
            let secs = (self.now - r.started).max(0.0) as u64;
            let mb = r.bytes.load(Ordering::Relaxed) as f64 / 1e6;
            let what = match r.kind {
                Kind::Iq => "IQ",
                Kind::Sound => "sound",
                Kind::Channel(_) => "receiver IQ",
            };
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
            if ui
                .add_enabled(self.selected_channel().is_some(), egui::Button::new("📡  This receiver's IQ (SigMF)"))
                .on_hover_text("Saves only the selected receiver's own band, at its own sample rate and centred on it, as a SigMF recording (.sigmf-meta and .sigmf-data) that RustSDR, SDR++, inspectrum and GNU Radio open. Much smaller than the whole view. Moving the receiver or retuning ends it.")
                .on_disabled_hover_text("Select a receiver first")
                .clicked()
            {
                self.start_channel_recording();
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
