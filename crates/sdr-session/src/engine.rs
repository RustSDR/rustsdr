//! Real-time driver for a `Session`: paces sample processing by wall clock and mixes channel audio.
//! Shared by every frontend (desktop app, CLI, web server).

use crate::transmit::{Plan, Sending, Sent, Transmitter, TxLog};
use std::sync::{Arc, Mutex, MutexGuard};
use crate::{ChannelAudio, Session};
use sdr_core::{Command, Complex32, DeviceInfo, Event};
use sdr_plugin_api::Registry;

/// Longest backlog we try to catch up on; beyond this, samples are skipped.
const MAX_BACKLOG_S: f64 = 0.2;
/// The same for the radio's samples: a decoder busy for longer than 0.2 s (the DVB-T search takes
/// 0.35 s) must be caught up on from the radio's queue, or every such spell loses samples.
const IQ_BACKLOG_S: f64 = 1.0;

/// The rate of the mix and of every sink: what the channels produce.
pub const AUDIO_RATE: f64 = 48_000.0;

/// Where mixed channel audio goes (sound card ring, WAV file, network stream…).
/// Interleaved stereo (L,R frames) at `AUDIO_RATE`; mono channels are sent to both sides.
pub type AudioSink = Box<dyn FnMut(&[f32]) + Send>;

/// Gets one channel's own audio (before mixing), each block as the channel produced it.
/// It takes ownership of the block, so tapping costs no copy.
pub type ChannelTap = Box<dyn FnMut(ChannelAudio) + Send>;

/// Gets every channel's own audio of one pump (each receiver recorded to its own file).
pub type ChannelsSink = Box<dyn FnMut(&[ChannelAudio]) + Send>;

/// Adds sound to the mix: interleaved stereo frames at [`AUDIO_RATE`] (a sound file playing);
/// returns false once it has finished.
pub type AudioSource = Box<dyn FnMut(&mut [f32]) -> bool + Send>;

/// Adds one channel's block to `mix` (interleaved stereo; a mono channel goes to both sides).
fn add(mix: &mut Vec<f32>, ch: &ChannelAudio) {
    let len = if ch.stereo { ch.samples.len() } else { 2 * ch.samples.len() };
    if mix.len() < len {
        mix.resize(len, 0.0);
    }
    if ch.stereo {
        mix.iter_mut().zip(&ch.samples).for_each(|(m, s)| *m += s);
    } else {
        mix.as_chunks_mut::<2>().0.iter_mut().zip(&ch.samples).for_each(|([l, r], s)| (*l, *r) = (*l + s, *r + s));
    }
}

/// Drives a `Session` in real time and mixes all channel audio into one sink.
pub struct Engine {
    session: Session,
    audio: Option<AudioSink>,
    taps: Vec<(u32, ChannelTap)>,
    /// Receivers that play through their own sound output instead of the mix.
    outputs: Vec<(u32, AudioSink, Vec<f32>)>,
    /// Also gets the mix that goes to the speakers (recording what you hear).
    recorder: Option<AudioSink>,
    /// Gets each channel's audio (recording receivers to separate files).
    channels_rec: Option<ChannelsSink>,
    /// Played into the mix, also when no radio runs.
    player: Option<AudioSource>,
    owed: f64,
    /// Audio frames the player owes while no radio runs.
    play_owed: f64,
    mix: Vec<f32>,
    /// The transmit gate: off at every start. Shared, so a window can check plans and read the
    /// log while a transmission runs on another thread.
    tx: Arc<Mutex<Transmitter>>,
    /// The receiver's radio while it transmits, to open again as it was: (radio, rate, Hz, settings).
    tx_rx: Option<(DeviceInfo, f64, f64, serde_json::Value)>,
}

impl Engine {
    pub fn new(registry: Registry) -> Self {
        Self::from_session(Session::new(registry))
    }

    /// Wraps a session that is already set up (device opened, channels added).
    pub fn from_session(session: Session) -> Self {
        Self { session, audio: None, taps: Vec::new(), outputs: Vec::new(), recorder: None, channels_rec: None, player: None, owed: 0.0, play_owed: 0.0, mix: Vec::new(), tx: Arc::default(), tx_rx: None }
    }

    pub fn handle(&mut self, cmd: Command) {
        self.session.handle(cmd);
    }

    pub fn set_audio(&mut self, sink: AudioSink) {
        self.audio = Some(sink);
    }

    /// Sends channel `id`'s audio to `tap` as well as to the mix; `None` removes the tap.
    pub fn set_channel_tap(&mut self, id: u32, tap: Option<ChannelTap>) {
        self.taps.retain(|(i, _)| *i != id);
        if let Some(t) = tap {
            self.taps.push((id, t));
        }
    }

    /// Plays channel `id` through `sink` (interleaved stereo at [`AUDIO_RATE`]) instead of the
    /// mix; `None` puts it back in the mix.
    pub fn set_channel_output(&mut self, id: u32, sink: Option<AudioSink>) {
        self.outputs.retain(|(i, ..)| *i != id);
        if let Some(s) = sink {
            self.outputs.push((id, s, Vec::new()));
        }
    }

    /// Sends the mix that goes to the speakers to `rec` too (None: stop).
    pub fn set_recorder(&mut self, rec: Option<AudioSink>) {
        self.recorder = rec;
    }

    /// Sends each channel's own audio to `rec` too (None: stop).
    pub fn set_channels_recorder(&mut self, rec: Option<ChannelsSink>) {
        self.channels_rec = rec;
    }

    /// Plays `src` through the mix until it finishes (None: stop).
    pub fn set_player(&mut self, src: Option<AudioSource>) {
        self.player = src;
        self.play_owed = 0.0;
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Transmit's enable, mode, timeout, ON AIR, Stop and log.
    pub fn transmitter(&self) -> MutexGuard<'_, Transmitter> {
        self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The same gate, for another thread (a window's live verdict, log and Stop).
    pub fn shared_transmitter(&self) -> Arc<Mutex<Transmitter>> {
        self.tx.clone()
    }

    /// Sends `plan` on `radio` through the gate ([`Transmitter::transmit`]). Half-duplex: a
    /// receiver on the same radio lets go of it while it transmits and takes it back after, at the
    /// same rate, frequency and settings; its receivers stay. Blocks until the transmission ends;
    /// [`Engine::start_transmit`] and [`Engine::finish_transmit`] are the same in two halves.
    pub fn transmit(&mut self, radio: &DeviceInfo, plan: &Plan, source: &mut dyn FnMut(&mut [Complex32]) -> usize) -> Result<TxLog, String> {
        let sending = self.start_transmit(radio, plan)?;
        let sent = sending.run(source);
        self.finish_transmit(sent)
    }

    /// Checks `plan` and opens `radio` for it (a receiver on that radio lets go of it). Run the
    /// [`Sending`] on any thread while this engine goes on stepping (other radios keep
    /// receiving), then give what it returns to [`Engine::finish_transmit`].
    pub fn start_transmit(&mut self, radio: &DeviceInfo, plan: &Plan) -> Result<Sending, String> {
        // A refused plan leaves the receiver alone.
        self.transmitter().check(plan)?;
        match self.session.take_device() {
            Some(d) if d.info().driver == radio.driver && (radio.id.is_empty() || d.info().id == radio.id) => {
                self.tx_rx = Some((d.info().clone(), d.sample_rate(), d.frequency(), d.settings()));
            }
            Some(d) => self.session.return_device(d),
            None => {}
        }
        let session = &self.session;
        let r = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).start(plan, || session.registry().device(&radio.driver).ok_or_else(|| sdr_core::Error::NotFound(format!("device plugin {}", radio.driver)))?.open_tx(radio));
        if r.is_err() {
            self.reopen_receiver();
        }
        r
    }

    /// Logs a transmission [`Engine::start_transmit`] began, and gives the receiver its radio back.
    pub fn finish_transmit(&mut self, sent: Sent) -> Result<TxLog, String> {
        let r = self.transmitter().finish(sent);
        self.reopen_receiver();
        r
    }

    fn reopen_receiver(&mut self) {
        if let Some((info, rate, hz, settings)) = self.tx_rx.take() {
            self.session.reopen_device(&info, rate, hz, settings);
        }
    }

    /// Processes `elapsed_s` worth of samples and returns the events produced.
    // Paced by the wall clock; the sound output (`sdr_audio`) takes up the drift against the sound card.
    pub fn step(&mut self, elapsed_s: f64) -> Vec<Event> {
        if let (true, Some(rate)) = (self.session.is_running(), self.session.sample_rate()) {
            let block = (rate / 100.0).max(1.0) as usize;
            self.owed = (self.owed + elapsed_s * rate).min(rate * IQ_BACKLOG_S);
            while self.owed >= block as f64 {
                self.owed -= block as f64;
                let out = self.session.pump(block);
                self.mix.clear();
                for ch in &out {
                    match self.outputs.iter_mut().find(|(i, ..)| *i == ch.id) {
                        Some((_, sink, buf)) => {
                            buf.clear();
                            add(buf, ch);
                            buf.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
                            sink(buf);
                        }
                        None => add(&mut self.mix, ch),
                    }
                }
                if let Some(p) = &mut self.player {
                    let want = 2 * (block as f64 / rate * AUDIO_RATE).round() as usize;
                    if self.mix.len() < want {
                        self.mix.resize(want, 0.0);
                    }
                    if !p(&mut self.mix[..want]) {
                        self.player = None;
                    }
                }
                self.mix.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
                if let Some(sink) = &mut self.audio {
                    sink(&self.mix);
                }
                if let Some(rec) = &mut self.recorder {
                    rec(&self.mix);
                }
                if let Some(rec) = &mut self.channels_rec {
                    rec(&out);
                }
                if !self.taps.is_empty() {
                    for ch in out {
                        if let Some((_, tap)) = self.taps.iter_mut().find(|(i, _)| *i == ch.id) {
                            tap(ch);
                        }
                    }
                }
            }
        } else {
            self.owed = 0.0;
            self.play_alone(elapsed_s);
        }
        self.session.drain_events()
    }

    /// With no radio running, a playing file still reaches the speakers, 10 ms at a time.
    fn play_alone(&mut self, elapsed_s: f64) {
        let Some(p) = &mut self.player else { return };
        let frames = (AUDIO_RATE / 100.0) as usize;
        self.play_owed = (self.play_owed + elapsed_s * AUDIO_RATE).min(AUDIO_RATE * MAX_BACKLOG_S);
        while self.play_owed >= frames as f64 {
            self.play_owed -= frames as f64;
            self.mix.clear();
            self.mix.resize(2 * frames, 0.0);
            let more = p(&mut self.mix);
            self.mix.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
            if let Some(sink) = &mut self.audio {
                sink(&self.mix);
            }
            if let Some(rec) = &mut self.recorder {
                rec(&self.mix);
            }
            if !more {
                self.player = None;
                return;
            }
        }
    }
}

