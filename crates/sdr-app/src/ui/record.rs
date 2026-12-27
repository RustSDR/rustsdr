//! Record from the app, while the radio keeps running: the raw radio (IQ) as a 2-channel 16-bit WAV
//! (sample rate in the header, frequency in the name), a SigMF pair or an SDRangel `.sdriq`, all of
//! which RustSDR and other SDR programs open again; or the sound you hear as a stereo WAV, mixed
//! or one file per receiver, leaving out silence or squelched stretches if asked. Files go to
//! ~/RustSDR/Recordings or a folder chosen in Settings › Sound; in the browser each file is kept
//! in memory and downloaded when the recording stops. Recordings can also start and stop on a
//! daily schedule. A sound WAV can be played back through the speakers. One receiver's own IQ can
//! also be recorded, as SigMF.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_core::Complex32;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
type Out = std::io::BufWriter<std::fs::File>;
#[cfg(target_arch = "wasm32")]
type Out = Mem;
type Wav = hound::WavWriter<Out>;

/// WAV sizes are 32-bit: stop a little before 4 GiB. The browser holds the file in memory until
/// it is downloaded, so it stops sooner there, whatever the format.
#[cfg(not(target_arch = "wasm32"))]
const MAX_BYTES: (u64, &str) = (4_000_000_000, "4 GB size limit of a WAV file");
#[cfg(target_arch = "wasm32")]
const MAX_BYTES: (u64, &str) = (500_000_000, "500 MB the browser keeps for a recording");

/// Below this peak (−50 dBFS) a block of sound counts as silence.
const SILENCE: f32 = 0.003_16;

/// Squelch-gated IQ keeps this much before the squelch opens (s) and goes on this long after it
/// closes (s), so the start and tail of a transmission are not clipped (the decoders' pre-roll/hang).
const PREROLL_S: f64 = 0.5;
const HANG_S: f64 = 1.5;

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
    /// One receiver's IQ, after its mixing and decimation, as SigMF.
    Channel(u32),
}

/// How raw radio recordings are written.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub(crate) enum IqFormat {
    /// 2-channel 16-bit WAV, frequency in the name (SDR++ style).
    #[default]
    Wav,
    /// `.sigmf-data` (ci16_le) with its `.sigmf-meta`.
    Sigmf,
    /// SDRangel's `.sdriq`: a 32-byte header, then 16-bit I/Q.
    Sdriq,
}

/// Which stretches of sound are left out of a recording.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub(crate) enum Skip {
    #[default]
    Never,
    /// Blocks quieter than −50 dBFS.
    Silence,
    /// Blocks the squelch muted (exactly silent).
    Squelched,
}

/// Record a daily window (minutes after local midnight; end before start runs past midnight).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) struct RecSchedule {
    pub start: u16,
    pub end: u16,
    pub iq: bool,
}

/// Recording options, kept with the settings.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RecPrefs {
    /// Where files go; `None` = ~/RustSDR/Recordings.
    pub dir: Option<PathBuf>,
    pub iq_format: IqFormat,
    /// Sound: one file per receiver instead of the mix.
    pub per_receiver: bool,
    pub skip: Skip,
    /// Sound: record 6 dB lower, so loud passages do not clip.
    pub headroom: bool,
    pub schedule: Option<RecSchedule>,
    /// Roll a long recording over to a fresh file once a day at this hour (0–23, local) instead of
    /// at midnight; `None` = one file until the size limit.
    pub rollover_hour: Option<u8>,
}

/// What every writer of one recording shares with the screen.
#[derive(Default)]
struct Shared {
    bytes: AtomicU64,
    /// Peak of the latest block written (f32 bits), for the level meter.
    peak: AtomicU32,
    /// Why it stopped by itself: retuned, write error, size limit.
    halted: Mutex<Option<String>>,
    /// A receiver's recording: its frequency and rate, once the first block came.
    at: Mutex<Option<(f64, f64)>>,
    /// The selected receiver's squelch is open (the app writes it each frame): the IQ squelch gate.
    sq_open: AtomicBool,
}

enum Sink {
    Wav(Wav),
    /// Interleaved 16-bit little-endian samples after whatever header was written.
    Raw(Out),
}

struct RecFile {
    /// The receiver it holds, for one file per receiver.
    id: Option<u32>,
    /// Desktop: the file. Browser: its name (the download's).
    path: PathBuf,
    sink: Option<Sink>,
    #[cfg(target_arch = "wasm32")]
    mem: Mem,
}

pub(crate) struct Recording {
    kind: Kind,
    started: f64,
    files: Arc<Mutex<Vec<RecFile>>>,
    shared: Arc<Shared>,
    /// Started by the schedule (which also stops it).
    scheduled: bool,
    /// The rollover segment it was opened in (`roll_segment`); a change means a new file is due.
    seg: i64,
    /// Browser: a SigMF metadata file to download with the samples.
    #[cfg(target_arch = "wasm32")]
    meta: Option<(String, Vec<u8>)>,
}

/// A sound file playing through the speakers.
pub(crate) struct Playing {
    name: String,
    frames: Arc<AtomicU64>,
    total: u64,
    done: Arc<AtomicBool>,
}

#[derive(Default)]
pub(crate) struct Recorder {
    now: Option<Recording>,
    /// Where files go; `None` = the settings' folder or ~/RustSDR/Recordings (tests set a temp folder).
    pub(crate) dir: Option<PathBuf>,
    /// The schedule window (its start, Unix s) already recorded, so a stopped one is not restarted.
    sched_done: Option<f64>,
    playing: Option<Playing>,
}

impl Recorder {
    /// (sound, I/Q): which recording is running (for rigctl, which the browser has not).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn kinds(&self) -> (bool, bool) {
        let kind = self.now.as_ref().map(|r| r.kind);
        (kind == Some(Kind::Sound), kind == Some(Kind::Iq))
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.now.is_some()
    }
}

/// Which daily segment a local time falls in for a recording that rolls over at `hour` (0–23,
/// local) each day instead of at midnight. It steps up by one at each rollover instant, so a roll
/// is due whenever it differs from the segment a file was opened in. Shifting the clock back by
/// `hour` turns "rolls at `hour`" into "rolls at the shifted midnight", i.e. the calendar day.
fn roll_segment(local: chrono::DateTime<chrono::FixedOffset>, hour: u8) -> i64 {
    use chrono::Datelike;
    (local - chrono::Duration::hours(hour.min(23) as i64)).date_naive().num_days_from_ce() as i64
}

/// The IQ squelch gate's running state: samples still to write after the squelch closed (the hang).
struct Gate {
    hang: usize,
}

impl Gate {
    /// One block: given the squelch state, this block's length and the rate, keep the hang timer and
    /// say whether to write the block now (open, or still within the hang) or buffer it as pre-roll.
    fn step(&mut self, open: bool, len: usize, rate: f64) -> bool {
        if open {
            self.hang = (HANG_S * rate) as usize;
        }
        if self.hang > 0 {
            self.hang = self.hang.saturating_sub(len);
            true
        } else {
            false
        }
    }
}

/// Whether `skip` leaves this block of sound out.
fn skipped(block: &[f32], skip: Skip) -> bool {
    match skip {
        Skip::Never => false,
        Skip::Silence => block.iter().all(|s| s.abs() < SILENCE),
        Skip::Squelched => block.iter().all(|s| *s == 0.0),
    }
}

/// Writes `samples` (already ±1) as 16-bit; false (and a reason in `halted`) when it must stop.
fn write(sink: &mut Sink, samples: impl ExactSizeIterator<Item = f32>, sh: &Shared) -> bool {
    let n = samples.len();
    let mut peak = 0f32;
    let mut q = |s: f32| {
        peak = peak.max(s.abs());
        (s.clamp(-1.0, 1.0) * 32767.0) as i16
    };
    let err = match sink {
        Sink::Wav(w) => {
            let mut out = w.get_i16_writer(n as u32);
            for s in samples {
                out.write_sample(q(s));
            }
            out.flush().err().map(|e| e.to_string())
        }
        Sink::Raw(o) => {
            let bytes: Vec<u8> = samples.flat_map(|s| q(s).to_le_bytes()).collect();
            o.write_all(&bytes).err().map(|e| e.to_string())
        }
    };
    sh.peak.store(peak.to_bits(), Ordering::Relaxed);
    let limited = cfg!(target_arch = "wasm32") || matches!(sink, Sink::Wav(_));
    let why = if let Some(e) = err {
        Some(format!("could not write the file ({e}); is the disk full?"))
    } else if sh.bytes.fetch_add(2 * n as u64, Ordering::Relaxed) > MAX_BYTES.0 && limited {
        Some(format!("it reached the {}", MAX_BYTES.1))
    } else {
        None
    };
    why.map(|w| *sh.halted.lock().unwrap() = Some(w)).is_none()
}

/// The `.sdriq` header: rate, frequency, start time (ms), 16-bit samples, CRC-32 of the rest.
fn sdriq_header(rate: f64, freq: f64, unix_ms: u64) -> Vec<u8> {
    let mut h: Vec<u8> = [&(rate as u32).to_le_bytes()[..], &(freq as u64).to_le_bytes(), &unix_ms.to_le_bytes(), &16u32.to_le_bytes(), &[0; 4]].concat();
    h.extend((!sdr_dsp::crc::crc32_lsb(&h, 0xEDB8_8320, !0)).to_le_bytes());
    h
}

/// The `.sigmf-meta` of a ci16 recording.
fn sigmf_meta(rate: f64, freq: f64, unix: f64) -> Vec<u8> {
    let when = chrono::DateTime::from_timestamp(unix as i64, 0).map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string());
    let meta = serde_json::json!({
        "global": { "core:datatype": "ci16_le", "core:sample_rate": rate, "core:version": "1.0.0", "core:recorder": "RustSDR" },
        "captures": [{ "core:sample_start": 0, "core:frequency": freq, "core:datetime": when }],
        "annotations": [],
    });
    serde_json::to_vec_pretty(&meta).unwrap_or_default()
}

/// Plays a sound WAV (any rate, mono or stereo) into the mix at 48 kHz; `frames` counts what has played.
fn player<R: std::io::Read + Send + 'static>(mut wav: hound::WavReader<R>, frames: Arc<AtomicU64>, stop: Arc<AtomicBool>) -> sdr_session::AudioSource {
    let spec = wav.spec();
    let chans = spec.channels.max(1) as usize;
    let float = spec.sample_format == hound::SampleFormat::Float;
    let scale = 1.0 / (1u64 << spec.bits_per_sample.clamp(1, 32).saturating_sub(1)) as f32;
    let rate = spec.sample_rate as f64;
    let mut rs = [sdr_dsp::Resampler::new(rate, sdr_session::AUDIO_RATE), sdr_dsp::Resampler::new(rate, sdr_session::AUDIO_RATE)];
    let (mut ins, mut outs) = ([Vec::new(), Vec::new()], [Vec::new(), Vec::new()]);
    let mut queue = std::collections::VecDeque::<f32>::new();
    let mut ended = false;
    Box::new(move |mix: &mut [f32]| {
        while queue.len() < mix.len() && !ended {
            ins.iter_mut().for_each(Vec::clear);
            'read: for _ in 0..4096 {
                for c in 0..chans {
                    let v = if float { wav.samples::<f32>().next().map(|v| v.ok()) } else { wav.samples::<i32>().next().map(|v| v.ok().map(|v| v as f32 * scale)) };
                    let Some(Some(v)) = v else {
                        ended = true;
                        break 'read;
                    };
                    if let Some(side) = ins.get_mut(c) {
                        side.push(v);
                    }
                }
                if chans == 1 {
                    ins[1].push(ins[0][ins[0].len() - 1]);
                }
            }
            let n = ins[0].len().min(ins[1].len());
            for k in 0..2 {
                outs[k].clear();
                rs[k].process(&ins[k][..n], &mut outs[k]);
            }
            queue.extend(outs[0].iter().zip(&outs[1]).flat_map(|(l, r)| [*l, *r]));
        }
        let n = mix.len().min(queue.len()) & !1;
        for (m, s) in mix.iter_mut().zip(queue.drain(..n)) {
            *m += s;
        }
        frames.fetch_add(n as u64 / 2, Ordering::Relaxed);
        let more = !(ended && queue.is_empty()) && !stop.load(Ordering::Relaxed);
        if !more {
            stop.store(true, Ordering::Relaxed);
        }
        more
    })
}

impl App {
    /// Tests keep recordings out of the real folder.
    pub fn set_recordings_dir(&mut self, dir: PathBuf) {
        self.rig.rec.dir = Some(dir);
    }

    /// Tests: how raw radio is written ("wav", "sigmf", "sdriq") and whether sound goes one file
    /// per receiver.
    pub fn set_recording_format(&mut self, iq: &str, per_receiver: bool) {
        self.prefs.rec.iq_format = match iq {
            "sigmf" => IqFormat::Sigmf,
            "sdriq" => IqFormat::Sdriq,
            _ => IqFormat::Wav,
        };
        self.prefs.rec.per_receiver = per_receiver;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn recordings_dir(&self) -> Option<PathBuf> {
        self.rig.rec.dir.clone().or_else(|| self.prefs.rec.dir.clone()).or_else(sdr_mcp::recordings_dir)
    }

    pub(crate) fn start_recording(&mut self, kind: Kind) {
        #[cfg(not(target_arch = "wasm32"))]
        let Some(dir) = self.recordings_dir() else {
            return self.toast("No home folder to save recordings in", true);
        };
        #[cfg(target_arch = "wasm32")]
        let dir = PathBuf::new();
        let (freq, rate) = (self.rig.center_hz, self.rig.rate);
        let unix_f = crate::ui::decoders::unix_now();
        let unix = unix_f as u64;
        let rp = self.prefs.rec.clone();
        // (receiver, file name, header bytes); `_<freq>Hz_` is the SDR++ naming RustSDR's file player reads.
        let mut plan: Vec<(Option<u32>, String, Vec<u8>)> = Vec::new();
        match kind {
            Kind::Iq => {
                let base = format!("rustsdr_{unix}_{freq:.0}Hz_{rate:.0}sps");
                plan.push(match rp.iq_format {
                    IqFormat::Wav => (None, format!("{base}.wav"), Vec::new()),
                    IqFormat::Sigmf => (None, format!("{base}.sigmf-data"), Vec::new()),
                    IqFormat::Sdriq => (None, format!("{base}.sdriq"), sdriq_header(rate, freq, (unix_f * 1e3) as u64)),
                });
            }
            Kind::Sound if rp.per_receiver => {
                for c in &self.rig.channels {
                    plan.push((Some(c.id), format!("rustsdr_sound_{unix}_{:.0}Hz.wav", freq + c.offset_hz), Vec::new()));
                }
            }
            // Never here: a receiver's IQ goes to `start_channel_recording`.
            Kind::Sound | Kind::Channel(_) => {
                let heard = self.selected_channel().map_or(freq, |c| freq + c.offset_hz);
                plan.push((None, format!("rustsdr_sound_{unix}_{heard:.0}Hz.wav"), Vec::new()));
            }
        }
        let wav_rate = if kind == Kind::Iq { rate as u32 } else { sdr_ch_radio::AUDIO_RATE as u32 };
        let spec = hound::WavSpec { channels: 2, sample_rate: wav_rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut files = Vec::new();
        for (id, name, head) in plan {
            let path = dir.join(&name);
            let wav = name.ends_with(".wav");
            let make = |mut out: Out| -> Result<Sink, String> {
                if wav {
                    return hound::WavWriter::new(out, spec).map(Sink::Wav).map_err(|e| e.to_string());
                }
                out.write_all(&head).map_err(|e| e.to_string())?;
                Ok(Sink::Raw(out))
            };
            // Never over an earlier recording: a new name (`-2`) when one started within the same second.
            #[cfg(not(target_arch = "wasm32"))]
            let made = std::fs::create_dir_all(&dir)
                .and_then(|_| sdr_stt::record::create_new(&path))
                .map_err(|e| e.to_string())
                .and_then(|(p, f)| Ok((make(std::io::BufWriter::new(f))?, p)));
            #[cfg(target_arch = "wasm32")]
            let mem = Mem::default();
            #[cfg(target_arch = "wasm32")]
            let made = make(mem.clone()).map(|w| (w, path.clone()));
            match made {
                Ok((sink, path)) => files.push(RecFile {
                    id,
                    path,
                    sink: Some(sink),
                    #[cfg(target_arch = "wasm32")]
                    mem,
                }),
                Err(e) => {
                    // Finish what was opened so nothing is left half-written.
                    files.into_iter().filter_map(|f: RecFile| f.sink).for_each(|s| _ = finish(s));
                    return self.toast(format!("Could not start recording: {}: {e}", path.display()), true);
                }
            }
        }
        if files.is_empty() {
            return self.toast("No receiver to record", true);
        }
        let meta = (kind == Kind::Iq && rp.iq_format == IqFormat::Sigmf).then(|| (files[0].path.with_extension("sigmf-meta"), sigmf_meta(rate, freq, unix_f)));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((p, m)) = &meta
            && let Err(e) = std::fs::write(p, m)
        {
            self.toast(format!("Could not write {}: {e}", p.display()), true);
        }
        let files = Arc::new(Mutex::new(files));
        let shared = Arc::new(Shared::default());
        // Record from the start until the app's first frame reports the squelch (never clip the open).
        shared.sq_open.store(true, Ordering::Relaxed);
        let (fs, sh) = (files.clone(), shared.clone());
        let gain = if rp.headroom { 0.5 } else { 1.0 };
        match kind {
            Kind::Iq => {
                // `Skip::Squelched` records the raw radio only while the selected receiver's squelch
                // is open, with a pre-roll ring buffer and a hang so a transmission is not clipped.
                let gate = rp.skip == Skip::Squelched;
                let mut state = Gate { hang: 0 };
                let mut preroll: std::collections::VecDeque<Vec<Complex32>> = std::collections::VecDeque::new();
                let mut pre_samples = 0usize;
                self.rig.engine.set_iq_tap("record", Some(Box::new(move |f, r, block: &[Complex32]| {
                    let mut g = fs.lock().unwrap();
                    // Empty once stopped: the engine may call this once more before it drops it.
                    let Some(f0) = g.first_mut() else { return };
                    let Some(sink) = f0.sink.as_mut() else { return };
                    if (f, r) != (freq, rate) {
                        // One file holds one frequency and rate: its name and header say which.
                        *sh.halted.lock().unwrap() = Some("the radio was retuned (a recording keeps one frequency)".into());
                        f0.sink = None; // dropping the writer finishes the file
                        return;
                    }
                    let wr = |sink: &mut Sink, b: &[Complex32]| write(sink, (0..2 * b.len()).map(|k| if k % 2 == 0 { b[k / 2].re } else { b[k / 2].im }), &sh);
                    if !gate {
                        if !wr(sink, block) {
                            f0.sink = None;
                        }
                    } else if state.step(sh.sq_open.load(Ordering::Relaxed), block.len(), r) {
                        // Open (or still in the hang): flush the buffered pre-roll, then this block.
                        while let Some(b) = preroll.pop_front() {
                            pre_samples -= b.len();
                            if !wr(sink, &b) {
                                f0.sink = None;
                                return;
                            }
                        }
                        if !wr(sink, block) {
                            f0.sink = None;
                        }
                    } else {
                        // Squelch closed and the hang is over: keep the last PREROLL_S seconds ready.
                        pre_samples += block.len();
                        preroll.push_back(block.to_vec());
                        let cap = (PREROLL_S * r) as usize;
                        while pre_samples > cap {
                            if let Some(b) = preroll.pop_front() {
                                pre_samples -= b.len();
                            }
                        }
                    }
                })))
            }
            Kind::Sound if rp.per_receiver => self.rig.engine.set_channels_recorder(Some(Box::new(move |chs: &[sdr_session::ChannelAudio]| {
                let mut g = fs.lock().unwrap();
                for ch in chs {
                    let Some(f) = g.iter_mut().find(|f| f.id == Some(ch.id)) else { continue };
                    let Some(sink) = f.sink.as_mut() else { continue };
                    if skipped(&ch.samples, rp.skip) {
                        continue;
                    }
                    let frames = if ch.stereo { ch.samples.len() } else { 2 * ch.samples.len() };
                    let samples = (0..frames).map(|k| gain * if ch.stereo { ch.samples[k] } else { ch.samples[k / 2] });
                    if !write(sink, samples, &sh) {
                        f.sink = None;
                    }
                }
            }))),
            Kind::Sound | Kind::Channel(_) => self.rig.engine.set_recorder(Some(Box::new(move |mix: &[f32]| {
                let mut g = fs.lock().unwrap();
                if let Some(f0) = g.first_mut()
                    && let Some(sink) = f0.sink.as_mut()
                    && !skipped(mix, rp.skip)
                    && !write(sink, mix.iter().map(|s| s * gain), &sh)
                {
                    f0.sink = None;
                }
            }))),
        }
        self.rig.rec.now = Some(Recording {
            kind,
            started: self.now,
            files,
            shared,
            scheduled: false,
            seg: self.prefs.rec.rollover_hour.map_or(0, |h| roll_segment(crate::platform::local(unix_f), h)),
            #[cfg(target_arch = "wasm32")]
            meta: meta.map(|(p, m)| (p.display().to_string(), m)),
        });
    }

    /// Records the selected receiver's own IQ (at its rate, centred on it) as SigMF.
    pub(crate) fn start_channel_recording(&mut self) {
        let Some(id) = self.rig.selected.filter(|id| self.rig.channels.iter().any(|c| c.id == *id)) else {
            return self.toast("Select a receiver to record first", true);
        };
        let name = format!("rustsdr_rx{id}_{}", crate::ui::decoders::unix_now() as u64);
        #[cfg(not(target_arch = "wasm32"))]
        let file = {
            let Some(dir) = self.recordings_dir() else {
                return self.toast("No home folder to save recordings in", true);
            };
            let base = dir.join(&name);
            let (path, file) = match std::fs::create_dir_all(&dir).and_then(|_| sdr_dev_file::create_sigmf(&base)) {
                Ok(m) => m,
                Err(e) => return self.toast(format!("Could not start recording: {}: {e}", base.display()), true),
            };
            RecFile { id: Some(id), path, sink: Some(Sink::Raw(file)) }
        };
        // The browser keeps the samples in memory; the metadata is made when it stops.
        #[cfg(target_arch = "wasm32")]
        let file = {
            let mem = Mem::default();
            RecFile { id: Some(id), path: PathBuf::from(format!("{name}.sigmf-data")), sink: Some(Sink::Raw(mem.clone())), mem }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let data = file.path.clone();
        let files = Arc::new(Mutex::new(vec![file]));
        let shared = Arc::new(Shared::default());
        let (fs, sh) = (files.clone(), shared.clone());
        // The receiver's rate is known once its first block arrives: the desktop writes the metadata then.
        let mut buf = Vec::new();
        self.rig.engine.set_channel_iq_tap(id, "record", Some(Box::new(move |f, r, block: &[Complex32]| {
            let mut g = fs.lock().unwrap();
            let Some(f0) = g.first_mut() else { return };
            let Some(Sink::Raw(w)) = f0.sink.as_mut() else { return };
            let was = sh.at.lock().unwrap().replace((f, r));
            let why = match was {
                #[cfg(not(target_arch = "wasm32"))]
                None => sdr_dev_file::write_sigmf_meta(&data, r, f, &format!("RustSDR receiver {id}")).err().map(|e| format!("could not write the metadata ({e})")),
                Some(was) if was != (f, r) => Some("the receiver moved or the radio was retuned (a recording keeps one frequency)".into()),
                _ => None,
            };
            let why = why.or_else(|| {
                buf.clear();
                sdr_core::iq::encode(sdr_core::iq::IqFormat::Cf32, block, &mut buf);
                let total = sh.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
                if cfg!(target_arch = "wasm32") && total > MAX_BYTES.0 {
                    return Some(format!("it reached the {}", MAX_BYTES.1));
                }
                w.write_all(&buf).err().map(|e| format!("could not write the file ({e}); is the disk full?"))
            });
            if why.is_some() {
                *sh.halted.lock().unwrap() = why;
                f0.sink = None;
            }
        })));
        self.rig.rec.now = Some(Recording {
            kind: Kind::Channel(id),
            started: self.now,
            files,
            shared,
            scheduled: false,
            seg: 0, // a receiver's recording ends on retune, so it never rolls over.
            #[cfg(target_arch = "wasm32")]
            meta: None,
        });
    }

    pub(crate) fn stop_recording(&mut self, why: Option<String>) {
        let Some(r) = self.rig.rec.now.take() else { return };
        match r.kind {
            Kind::Iq => self.rig.engine.set_iq_tap("record", None),
            Kind::Sound => {
                self.rig.engine.set_recorder(None);
                self.rig.engine.set_channels_recorder(None);
            }
            Kind::Channel(id) => self.rig.engine.set_channel_iq_tap(id, "record", None),
        }
        let files: Vec<RecFile> = std::mem::take(&mut *r.files.lock().unwrap());
        let mut names = Vec::new();
        let mut failed = None;
        for f in files {
            let done = f.sink.map_or(Ok(()), finish);
            let file = f.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            #[cfg(target_arch = "wasm32")]
            if done.is_ok() {
                let bytes = std::mem::take(f.mem.0.lock().unwrap().get_mut());
                self.save_as(&file, &bytes);
            }
            if let Err(e) = done {
                failed = Some(format!("Recording {file} may be cut short: {e}"));
            }
            names.push(file);
        }
        #[cfg(target_arch = "wasm32")]
        if let Some((name, m)) = &r.meta {
            self.save_as(name, m);
        }
        // A receiver's recording: its metadata, now that its rate is known.
        #[cfg(target_arch = "wasm32")]
        if let (Kind::Channel(id), Some((f, rate)), Some(data)) = (r.kind, *r.shared.at.lock().unwrap(), names.first()) {
            let meta = sdr_dev_file::sigmf_meta_bytes(rate, f, &format!("RustSDR receiver {id}"));
            self.save_as(&data.replace(".sigmf-data", ".sigmf-meta"), &meta);
        }
        // The browser's download already says where each file went.
        let file = names.join(", ");
        let at = if cfg!(target_arch = "wasm32") { "" } else { " in Recordings" };
        match (failed, why) {
            (Some(e), _) => self.toast(e, true),
            (None, Some(w)) => self.toast(format!("Recording stopped because {w}. Saved {file}{at}."), true),
            (None, None) if !cfg!(target_arch = "wasm32") => self.toast(format!("Saved {file}{at}"), false),
            _ => {}
        }
    }

    /// Each frame: stop a recording that halted by itself, or whose radio went away; start and
    /// stop the scheduled one; let go of a sound file that has finished playing.
    pub(crate) fn record_poll(&mut self) {
        if self.rig.rec.playing.as_ref().is_some_and(|p| p.done.load(Ordering::Relaxed)) {
            self.rig.rec.playing = None;
        }
        if let Some(sc) = self.prefs.rec.schedule {
            let window = crate::ui::schedule::daily_window(sc.start, sc.end, crate::ui::decoders::unix_now()).map(|w| w.0);
            match (&self.rig.rec.now, window) {
                (None, Some(start)) if self.rig.rec.sched_done != Some(start) && self.rig.device.is_some() => {
                    self.rig.rec.sched_done = Some(start);
                    self.start_recording(if sc.iq { Kind::Iq } else { Kind::Sound });
                    if let Some(r) = &mut self.rig.rec.now {
                        r.scheduled = true;
                    }
                }
                (Some(r), None) if r.scheduled => self.stop_recording(Some("its scheduled time ended".into())),
                _ => {}
            }
        }
        let Some(r) = &self.rig.rec.now else { return };
        let (kind, seg, scheduled) = (r.kind, r.seg, r.scheduled);
        // Feed the IQ squelch gate the selected receiver's squelch state (open when no squelch is set).
        r.shared.sq_open.store(self.selected_channel().is_none_or(|c| c.squelch_open), Ordering::Relaxed);
        let why = r.shared.halted.lock().unwrap().take();
        // Roll over to a fresh file at the configured hour of day.
        if let Some(h) = self.prefs.rec.rollover_hour
            && matches!(kind, Kind::Iq | Kind::Sound)
            && seg != roll_segment(crate::platform::local(crate::ui::decoders::unix_now()), h)
        {
            self.stop_recording(Some(format!("it rolled over to a new file at {h:02}:00")));
            self.start_recording(kind);
            if let Some(r) = &mut self.rig.rec.now {
                r.scheduled = scheduled;
            }
        } else if why.is_some() || self.rig.device.is_none() {
            self.stop_recording(why.or(Some("the radio was closed".into())));
        } else if let Kind::Channel(id) = kind
            && !self.rig.channels.iter().any(|c| c.id == id)
        {
            self.stop_recording(Some("the receiver was closed".into()));
        }
    }

    /// Plays a sound WAV through the speakers (the Record menu's Play).
    fn play_sound(&mut self, name: String, bytes: Vec<u8>) {
        let wav = match hound::WavReader::new(std::io::Cursor::new(bytes)) {
            Ok(w) => w,
            Err(e) => return self.toast(format!("{name} is not a WAV sound file: {e}"), true),
        };
        let total = (wav.duration() as f64 * sdr_session::AUDIO_RATE / wav.spec().sample_rate.max(1) as f64) as u64;
        let (frames, done) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        self.rig.engine.set_player(Some(player(wav, frames.clone(), done.clone())));
        self.rig.rec.playing = Some(Playing { name, frames, total, done });
    }

    fn stop_sound(&mut self) {
        if let Some(p) = self.rig.rec.playing.take() {
            p.done.store(true, Ordering::Relaxed);
            self.rig.engine.set_player(None);
        }
    }

    /// The status bar's ⏺ Record menu, or the running recording with its Stop button.
    pub(crate) fn record_button(&mut self, ui: &mut egui::Ui) {
        if let Some(p) = &self.rig.rec.playing {
            let clock = |f: u64| {
                let s = f as f64 / sdr_session::AUDIO_RATE;
                format!("{}:{:02}", (s / 60.0) as u64, s as u64 % 60)
            };
            let text = format!("⏹  Playing {} {} / {}", p.name, clock(p.frames.load(Ordering::Relaxed)), clock(p.total));
            if ui.button(text).on_hover_text("Click to stop playing the sound file").clicked() {
                self.stop_sound();
            }
        }
        if let Some(r) = &self.rig.rec.now {
            let secs = (self.now - r.started).max(0.0) as u64;
            let mb = r.shared.bytes.load(Ordering::Relaxed) as f64 / 1e6;
            let what = match r.kind {
                Kind::Iq => "IQ",
                Kind::Sound => "sound",
                Kind::Channel(_) => "receiver IQ",
            };
            let peak = f32::from_bits(r.shared.peak.load(Ordering::Relaxed));
            let level = if peak > 0.0 { format!("{:.0} dB", 20.0 * peak.log10()) } else { "silent".into() };
            let colour = if peak > 0.98 { theme::WARN } else { theme::BAD };
            let text = RichText::new(format!("⏹  Recording {what} {}:{:02} · {mb:.0} MB · {level}", secs / 60, secs % 60)).color(colour);
            let files = r.files.lock().unwrap();
            let at = if cfg!(target_arch = "wasm32") {
                "it downloads when it stops".to_string()
            } else {
                format!("saving to {}", files.iter().map(|f| f.path.display().to_string()).collect::<Vec<_>>().join(", "))
            };
            drop(files);
            if ui.button(text).on_hover_text(format!("Click to stop; {at}. The level is the latest peak in dB of full scale: near 0 dB the recording clips.")).clicked() {
                self.stop_recording(None);
            }
            return;
        }
        let rate = self.rig.rate;
        ui.menu_button("⏺  Record", |ui| {
            let fmt = match self.prefs.rec.iq_format {
                IqFormat::Wav => "a WAV file",
                IqFormat::Sigmf => "a SigMF pair (.sigmf-data and .sigmf-meta)",
                IqFormat::Sdriq => "an SDRangel .sdriq file",
            };
            ui.label(RichText::new("What to record").small().color(theme::TEXT_DIM));
            let sound = if self.prefs.rec.per_receiver {
                "Saves each receiver's sound to its own 48 kHz stereo WAV. About 11 MB a minute each. Options in Settings › Sound."
            } else {
                "Saves what comes out of the speakers, every receiver mixed, as a 48 kHz stereo WAV. About 11 MB a minute. Options in Settings › Sound."
            };
            if ui.button("🔊  Sound (what you hear)").on_hover_text(sound).clicked() {
                self.start_recording(Kind::Sound);
                ui.close();
            }
            if ui
                .add_enabled(self.selected_channel().is_some(), egui::Button::new("📡  This receiver's IQ (SigMF)"))
                .on_hover_text("Saves only the selected receiver's own band, at its own sample rate and centred on it, as a SigMF recording (.sigmf-meta and .sigmf-data) that RustSDR, SDR++, inspectrum and GNU Radio open. Much smaller than the whole view. Moving the receiver or retuning ends it.")
                .on_disabled_hover_text("Select a receiver first")
                .clicked()
            {
                self.start_channel_recording();
                ui.close();
            }
            let iq = format!("Saves the radio's raw samples across the whole {:.1} MHz view at {} as {fmt} you can open again in RustSDR (Sources) or other SDR programs, to listen and decode later. About {:.0} MB a minute. Retuning ends it. The format is in Settings › Sound.", rate / 1e6, fmt_hz(self.rig.center_hz), rate * 4.0 * 60.0 / 1e6);
            if ui.button("📻  Raw radio (IQ)").on_hover_text(iq).clicked() {
                self.start_recording(Kind::Iq);
                ui.close();
            }
            ui.separator();
            if ui.button("▶  Play a sound file…").on_hover_text("Plays a WAV sound recording through the speakers, with this tab's volume. To decode a recording of the raw radio, open it under Sources instead.").clicked() {
                self.choose_file("a sound recording", &["wav"], |app, name, bytes| app.play_sound(name, bytes));
                ui.close();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button("📂  Open the Recordings folder").clicked() {
                if let Some(dir) = self.recordings_dir() {
                    crate::ui::channel_lists::reveal(&dir);
                }
                ui.close();
            }
        });
    }

    /// Settings › Sound › Recording.
    pub(crate) fn recording_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Recording", "") {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        ui.horizontal(|ui| {
            let dir = self.prefs.rec.dir.clone().or_else(sdr_mcp::recordings_dir);
            ui.label(RichText::new(dir.map_or("(no folder)".into(), |d| d.display().to_string())).monospace().small()).on_hover_text("Recordings made with ⏺ Record go here");
            if ui.small_button("Choose…").on_hover_text("Pick another folder for recordings").clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.prefs.rec.dir = Some(d);
            }
            if self.prefs.rec.dir.is_some() && ui.small_button("Default").on_hover_text("Back to ~/RustSDR/Recordings").clicked() {
                self.prefs.rec.dir = None;
            }
        });
        let mut on = self.prefs.rec.schedule.is_some();
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, "Record every day from").on_hover_text("Starts a recording on its own at the first time and stops it at the second, every day, on the radio tab in front while the app runs.").changed() {
                self.prefs.rec.schedule = on.then_some(RecSchedule { start: 22 * 60, end: 23 * 60, iq: false });
            }
            if let Some(sc) = &mut self.prefs.rec.schedule {
                let hhmm = |ui: &mut egui::Ui, m: &mut u16| {
                    ui.add(egui::DragValue::new(m).range(0..=1439).speed(5.0).custom_formatter(|v, _| format!("{:02}:{:02}", v as u16 / 60, v as u16 % 60)).custom_parser(|t| {
                        let (h, m) = t.split_once(':')?;
                        Some((h.trim().parse::<f64>().ok()? * 60.0 + m.trim().parse::<f64>().ok()?).clamp(0.0, 1439.0))
                    }));
                };
                hhmm(ui, &mut sc.start);
                ui.label("to");
                hhmm(ui, &mut sc.end);
                ui.selectable_value(&mut sc.iq, false, "sound");
                ui.selectable_value(&mut sc.iq, true, "raw radio");
            }
        });
        theme::more(ui, "recording settings", |ui| {
            ui.horizontal(|ui| {
                ui.label("Raw radio as");
                let r = &mut self.prefs.rec.iq_format;
                ui.selectable_value(r, IqFormat::Wav, "WAV").on_hover_text("2-channel 16-bit WAV, the frequency in the file name (SDR++ style). Stops at 4 GB.");
                ui.selectable_value(r, IqFormat::Sigmf, "SigMF").on_hover_text("A .sigmf-data file of 16-bit samples with a .sigmf-meta file that says the rate, frequency and time. Opens in most signal tools. No size limit.");
                ui.selectable_value(r, IqFormat::Sdriq, ".sdriq").on_hover_text("SDRangel's format: a short header with the rate, frequency and time, then 16-bit samples. No size limit.");
            });
            ui.checkbox(&mut self.prefs.rec.per_receiver, "Sound: one file per receiver").on_hover_text("Each receiver (VFO) to its own WAV instead of the mix you hear. Receivers added during a recording are not included.");
            ui.horizontal(|ui| {
                ui.label("Leave out");
                let s = &mut self.prefs.rec.skip;
                ui.selectable_value(s, Skip::Never, "nothing").on_hover_text("Record everything, also the quiet stretches.");
                ui.selectable_value(s, Skip::Silence, "silence").on_hover_text("Leave out stretches quieter than −50 dB: a long recording keeps only what was heard.");
                ui.selectable_value(s, Skip::Squelched, "squelched").on_hover_text("Record only while the squelch is open (set a squelch in the Listen tab). Raw-radio (IQ) recordings keep a 0.5 s pre-roll before the squelch opens and 1.5 s after it closes, so a transmission is not clipped.");
            });
            ui.checkbox(&mut self.prefs.rec.headroom, "Sound: record 6 dB lower (headroom)").on_hover_text("Leaves room above loud passages so they do not clip in the file.");
            ui.horizontal(|ui| {
                let mut on = self.prefs.rec.rollover_hour.is_some();
                if ui.checkbox(&mut on, "Start a new file each day at").on_hover_text("A long raw-radio or sound recording rolls over to a fresh file once a day at this hour (local) instead of at midnight.").changed() {
                    self.prefs.rec.rollover_hour = on.then_some(0);
                }
                if let Some(h) = &mut self.prefs.rec.rollover_hour {
                    ui.add(egui::DragValue::new(h).range(0..=23).custom_formatter(|v, _| format!("{:02}:00", v as u8)));
                }
            });
        });
    }
}

/// Finishes a file: the WAV header's sizes, or the last buffered bytes.
fn finish(s: Sink) -> Result<(), String> {
    match s {
        Sink::Wav(w) => w.finalize().map_err(|e| e.to_string()),
        Sink::Raw(mut o) => o.flush().map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_rules() {
        assert!(skipped(&[0.0; 8], Skip::Squelched) && skipped(&[0.001; 8], Skip::Silence));
        assert!(!skipped(&[0.001; 8], Skip::Squelched) && !skipped(&[0.1, 0.0], Skip::Silence));
        assert!(!skipped(&[0.0; 8], Skip::Never));
    }

    #[test]
    fn rollover_rolls_at_the_set_hour_not_midnight() {
        use chrono::TimeZone;
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        let at = |d, h, mi| roll_segment(utc.with_ymd_and_hms(2026, 1, d, h, mi, 0).single().unwrap(), 6);
        // Rolls at 06:00: just before is the previous segment, 06:00 is the next.
        assert_eq!(at(2, 6, 0), at(2, 5, 59) + 1, "a roll is due exactly at the configured hour");
        // Not midnight: crossing 00:00 with a 06:00 rollover stays in the same file.
        assert_eq!(at(2, 23, 30), at(3, 1, 0), "midnight is not a boundary when rolling at 06:00");
        // Hour 0 is the classic midnight roll.
        let mid = |d, h, mi| roll_segment(utc.with_ymd_and_hms(2026, 1, d, h, mi, 0).single().unwrap(), 0);
        assert_eq!(mid(3, 0, 0), mid(2, 23, 59) + 1);
    }

    #[test]
    fn squelch_gate_covers_the_hang_then_buffers_pre_roll() {
        let (len, rate) = (100usize, 1000.0); // 0.1 s blocks, hang 1.5 s = 1500 samples
        let mut g = Gate { hang: 0 };
        assert!(!g.step(false, len, rate), "closed with no hang: buffer, do not write");
        assert!(g.step(true, len, rate), "open: write");
        // After the opening block, writing continues through the rest of the 1.5 s hang.
        let wrote = (0..30).filter(|_| g.step(false, len, rate)).count();
        assert_eq!(wrote, 14, "14 more blocks plus the opening one cover the 1.5 s hang, then it stops");
    }

    #[test]
    fn sdriq_header_reads_back_in_the_file_player() {
        let mut f = sdriq_header(250_000.0, 145_500_000.0, 1);
        assert_eq!(f.len(), 32);
        f.extend([16384i16, -16384].iter().flat_map(|v| v.to_le_bytes()));
        let dev = sdr_dev_file::FileDevices::default();
        dev.add_bytes("t.sdriq", f);
        use sdr_plugin_api::DevicePlugin;
        let mut d = dev.open(&sdr_core::DeviceInfo { driver: "file".into(), id: "t.sdriq".into(), label: String::new() }).unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (250_000.0, 145_500_000.0));
        let mut buf = [Complex32::default(); 1];
        d.read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(0.5, -0.5));
        let meta: serde_json::Value = serde_json::from_slice(&sigmf_meta(1e6, 1e8, 0.0)).unwrap();
        assert_eq!((meta["global"]["core:datatype"].as_str(), meta["captures"][0]["core:frequency"].as_f64()), (Some("ci16_le"), Some(1e8)));
    }

    /// A 24 kHz mono 1 kHz tone plays at 48 kHz on both sides, at its own level, then ends.
    #[test]
    fn player_resamples_a_mono_wav_to_the_mix() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let spec = hound::WavSpec { channels: 1, sample_rate: 24_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
        for i in 0..24_000 {
            w.write_sample((16384.0 * (std::f64::consts::TAU * 1000.0 * i as f64 / 24_000.0).sin()) as i16).unwrap();
        }
        w.finalize().unwrap();
        let (frames, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let mut p = player(hound::WavReader::new(std::io::Cursor::new(bytes.into_inner())).unwrap(), frames.clone(), stop.clone());
        let mut out = Vec::new();
        let mut more = true;
        while more && out.len() < 200_000 {
            let mut mix = vec![0.0f32; 960];
            more = p(&mut mix);
            out.extend(mix);
        }
        assert!(!more && stop.load(Ordering::Relaxed), "ends with the file");
        assert!(frames.load(Ordering::Relaxed).abs_diff(48_000) < 200, "{}", frames.load(Ordering::Relaxed));
        let (l, r): (Vec<f32>, Vec<f32>) = out[20_000..80_000].chunks(2).map(|c| (c[0], c[1])).unzip();
        assert_eq!(l, r);
        // The 1 kHz tone at 0.5, by a single-bin DFT at 48 kHz.
        let (mut re, mut im) = (0.0, 0.0);
        for (i, s) in l.iter().enumerate() {
            let ph = std::f64::consts::TAU * 1000.0 * i as f64 / 48_000.0;
            (re, im) = (re + *s as f64 * ph.cos(), im + *s as f64 * ph.sin());
        }
        let amp = 2.0 * (re * re + im * im).sqrt() / l.len() as f64;
        assert!((amp - 0.5).abs() < 0.02, "{amp}");
    }
}
