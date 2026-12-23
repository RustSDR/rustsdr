//! Packet radio station through the operator's own transceiver: AX.25 over AFSK 1200 or G3RUH
//! 9600, a KISS TNC on TCP for other packet software, an optional digipeater and ID beacon, and a gateway that lets callers connect over the air to a
//! telnet BBS (one BBS connection per caller). [`station`] is the logic without devices; [`start`]
//! runs it on a thread with a sound input (or audio fed in, e.g. an SDR receiver's) and keys the
//! rig through `sdr_rig::packet`, or writes the audio to a WAV file in dry-run mode.
//! Nothing is sent unless the station is armed, and every burst is logged. Desktop only.
#![cfg(not(target_arch = "wasm32"))]

pub mod station;
pub mod telnet;

pub use ax25;
pub use sdr_rig::packet::Limits;
pub use station::{Access, Config, SessionInfo, Station};

use sdr_rig::packet::Keyer;
use sdr_rig::transmit::RATE;
use sdr_rig::{Link, Operator};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub enum Input {
    /// A sound input wired to the rig's audio out (`None` = system default).
    SoundCard(Option<String>),
    /// Mono audio blocks `(rate, samples)`, e.g. from an SDR receiver in NFM.
    Feed(mpsc::Receiver<(f64, Vec<f32>)>),
}

pub enum Output {
    /// Key the rig (CAT or VOX) and play through this sound output at `level` (0–1).
    Rig { link: Link, audio_out: Option<String>, level: f32 },
    /// Write every burst to this WAV file instead of keying (all checks still apply).
    DryRun { path: PathBuf, level: f32 },
}

/// One transmission, for the log.
#[derive(Clone, Debug, PartialEq)]
pub struct TxRecord {
    /// UTC seconds.
    pub utc: f64,
    pub dial_hz: f64,
    pub secs: f64,
    pub bytes: usize,
    pub to: Vec<String>,
    /// The band, or why it did not go out.
    pub result: Result<String, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub running: bool,
    /// Why the station stopped, or why it cannot be armed.
    pub error: Option<String>,
    pub armed: bool,
    pub dcd: bool,
    pub keyed: bool,
    /// Frames waiting for the channel.
    pub waiting: usize,
    pub sessions: Vec<SessionInfo>,
    pub monitor: Vec<String>,
    /// Lines ever added to the monitor: the last `monitor_total - seen` lines are new.
    pub monitor_total: u64,
    pub log: Vec<TxRecord>,
    pub locked_out: bool,
    /// Seconds keyed in the duty-cycle window.
    pub keyed_s: f64,
    pub kiss: Option<String>,
    pub kiss_clients: usize,
    pub input_rate: f64,
}

pub struct Handle {
    stop: Arc<AtomicBool>,
    armed: Arc<AtomicBool>,
    drop_all: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Handle {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Answer callers and send (true), or not (false: every session ends, nothing goes out).
    pub fn set_armed(&self, on: bool) {
        self.armed.store(on, Ordering::Relaxed);
    }

    /// Stop: PTT released now, every session and queued frame dropped, disarmed.
    pub fn stop_all(&self) {
        self.armed.store(false, Ordering::Relaxed);
        self.drop_all.store(true, Ordering::Relaxed);
    }
}

impl Drop for Handle {
    /// Waits for the thread, which releases PTT on its way out.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.drop_all.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts the station. `dial_hz` is the packet channel (with CAT the rig is set to it). Without a
/// callsign, amateur licence or a dial inside an amateur band the station still listens, but
/// cannot be armed (the reason is in [`Status::error`]). `kiss_any` allows a KISS address that is
/// not loopback. `changed` is called when the status changed (to repaint a UI).
#[allow(clippy::too_many_arguments)]
pub fn start(cfg: Config, op: Operator, dial_hz: f64, limits: Limits, input: Input, output: Output, kiss_any: bool, changed: impl Fn() + Send + 'static) -> Result<Handle, String> {
    let link = match &output {
        Output::Rig { link, .. } => link.clone(),
        Output::DryRun { .. } => Link::Vox,
    };
    let keyer = Keyer::new(op, link, dial_hz, cfg.baud, limits);
    let station = Station::new(cfg, RATE, kiss_any)?;
    let (stop, armed, drop_all) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let status = Arc::new(Mutex::new(Status { running: true, kiss: station.kiss_addr().map(|a| a.to_string()), ..Default::default() }));
    let (ready_tx, ready_rx) = mpsc::channel();
    let (s, a, d, st) = (stop.clone(), armed.clone(), drop_all.clone(), status.clone());
    let thread = std::thread::Builder::new()
        .name("packet".into())
        .spawn(move || {
            let r = run(station, keyer, dial_hz, input, output, &s, &a, &d, &st, &changed, ready_tx);
            let mut st = st.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
            st.armed = false;
            st.keyed = false;
            if let Err(e) = r {
                st.error = Some(e);
            }
            changed();
        })
        .map_err(|e| e.to_string())?;
    // The audio devices open on the thread (their streams stay there); wait for the verdict.
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Handle { stop, armed, drop_all, status, thread: Some(thread) }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err("the packet station stopped".into()),
    }
}

/// Where the received audio comes from, on the station thread.
enum Source {
    Sound(sdr_audio::Consumer<f32>, f64),
    Feed(mpsc::Receiver<(f64, Vec<f32>)>),
}

impl Source {
    /// Everything that arrived since the last call, with its rate.
    fn take(&mut self) -> Vec<(f64, Vec<f32>)> {
        match self {
            Source::Sound(c, rate) => {
                let n = c.slots();
                if n == 0 {
                    return Vec::new();
                }
                vec![(*rate, (0..n).filter_map(|_| c.pop().ok()).collect())]
            }
            Source::Feed(rx) => rx.try_iter().collect(),
        }
    }
}

enum Sink {
    Sound(sdr_audio::Producer<f32>, f32),
    Wav(hound::WavWriter<std::io::BufWriter<std::fs::File>>, f32),
}

#[allow(clippy::too_many_arguments)]
fn run(
    mut station: Station,
    mut keyer: Result<Keyer, String>,
    dial_hz: f64,
    input: Input,
    output: Output,
    stop: &AtomicBool,
    armed: &AtomicBool,
    drop_all: &AtomicBool,
    status: &Mutex<Status>,
    changed: &dyn Fn(),
    ready: mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    // The streams live as long as these (they cannot move to another thread).
    let (mut _capture, mut _playback) = (None, None);
    let opened = || -> Result<(Source, Sink), String> {
        let source = match input {
            Input::SoundCard(name) => {
                let (s, c, rate) = sdr_audio::capture(name.as_deref())?;
                _capture = Some(s);
                Source::Sound(c, rate)
            }
            Input::Feed(rx) => Source::Feed(rx),
        };
        let sink = match output {
            Output::Rig { audio_out, level, .. } => {
                let (out, ring) = sdr_audio::start(RATE as u32, 12.0, audio_out.as_deref())?;
                _playback = Some(out);
                Sink::Sound(ring, level)
            }
            Output::DryRun { path, level } => {
                let spec = hound::WavSpec { channels: 1, sample_rate: RATE as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
                Sink::Wav(hound::WavWriter::create(&path, spec).map_err(|e| format!("{}: {e}", path.display()))?, level)
            }
        };
        Ok((source, sink))
    };
    let (mut source, mut sink) = match opened() {
        Ok(x) => {
            let _ = ready.send(Ok(()));
            x
        }
        Err(e) => {
            let _ = ready.send(Err(e.clone()));
            return Err(e);
        }
    };
    let t0 = Instant::now();
    let mut log: Vec<TxRecord> = Vec::new();
    let mut published = -1.0;
    let mut why_not: Option<String> = keyer.as_ref().err().cloned();
    let mut input_rate = 0.0;
    while !stop.load(Ordering::Relaxed) {
        let now = t0.elapsed().as_secs_f64();
        for (rate, block) in source.take() {
            input_rate = rate;
            station.audio(&block, rate, now);
        }
        if drop_all.swap(false, Ordering::Relaxed) {
            station.stop();
        }
        let want = armed.load(Ordering::Relaxed);
        let can = match &keyer {
            Ok(k) if k.locked_out() => Err("transmit locked out after failed rig operations".to_string()),
            Ok(_) => Ok(()),
            Err(e) => Err(e.clone()),
        };
        if want && let Err(e) = &can {
            armed.store(false, Ordering::Relaxed);
            why_not = Some(e.clone());
        }
        station.set_armed(want && can.is_ok());
        station.poll(now);
        if let Some(b) = station.burst(now)
            && let Ok(k) = &mut keyer
        {
            status.lock().unwrap_or_else(|e| e.into_inner()).keyed = true;
            changed();
            let secs = b.audio.len() as f64 / RATE;
            let halt = || stop.load(Ordering::Relaxed) || drop_all.load(Ordering::Relaxed);
            let result = k.key(&b.audio, RATE, now, |audio, abort| play(&mut sink, audio, &|| abort.load(Ordering::Relaxed) || halt()));
            eprintln!(
                "packet TX {:.4} MHz {secs:.1} s {} bytes to {}: {}",
                dial_hz / 1e6,
                b.frames.iter().map(Vec::len).sum::<usize>(),
                b.to.join(","),
                result.as_deref().unwrap_or_else(|e| e)
            );
            log.push(TxRecord { utc: sdr_rig::transmit::now(), dial_hz, secs, bytes: b.frames.iter().map(Vec::len).sum(), to: b.to, result });
            if log.len() > 500 {
                log.remove(0);
            }
            // What came in while keyed is our own signal (or nothing): not a caller.
            source.take();
            published = -1.0;
        }
        if now - published > 0.1 {
            published = now;
            let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
            *st = Status {
                running: true,
                error: why_not.clone(),
                armed: station.armed(),
                dcd: station.dcd(),
                keyed: false,
                waiting: station.waiting(),
                sessions: station.sessions(now),
                monitor: station.monitor.iter().cloned().collect(),
                monitor_total: station.monitor_total,
                log: log.clone(),
                locked_out: keyer.as_ref().is_ok_and(Keyer::locked_out),
                keyed_s: keyer.as_mut().map_or(0.0, |k| k.keyed_s(now)),
                kiss: st.kiss.clone(),
                kiss_clients: station.kiss_clients(),
                input_rate,
            };
            drop(st);
            changed();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Sink::Wav(w, _) = sink {
        w.finalize().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Plays one burst and returns when it has been heard (or `halt` says stop: watchdog or Stop).
fn play(sink: &mut Sink, audio: &[f32], halt: &dyn Fn() -> bool) -> Result<(), String> {
    match sink {
        Sink::Wav(w, level) => {
            for s in audio {
                w.write_sample(((s * *level).clamp(-1.0, 1.0) * 32767.0) as i16).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Sink::Sound(ring, level) => {
            for s in audio {
                let s = s * level.clamp(0.0, 1.0);
                let _ = ring.push(s);
                let _ = ring.push(s);
            }
            while ring.slots() < ring.buffer().capacity() && !halt() {
                std::thread::sleep(Duration::from_millis(5));
            }
            // The device's own buffer.
            std::thread::sleep(Duration::from_millis(60));
            if halt() { Err("stopped".into()) } else { Ok(()) }
        }
    }
}

#[cfg(test)]
mod tests;
