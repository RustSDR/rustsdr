//! Real-time driver for a `Session`: paces sample processing by wall clock and mixes channel audio.
//! Shared by every frontend (desktop app, CLI, web server).

use crate::transmit::{Plan, Transmitter, TxLog};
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

/// Drives a `Session` in real time and mixes all channel audio into one sink.
pub struct Engine {
    session: Session,
    audio: Option<AudioSink>,
    taps: Vec<(u32, ChannelTap)>,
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
    /// The transmit gate: off at every start.
    tx: Transmitter,
}

impl Engine {
    pub fn new(registry: Registry) -> Self {
        Self::from_session(Session::new(registry))
    }

    /// Wraps a session that is already set up (device opened, channels added).
    pub fn from_session(session: Session) -> Self {
        Self { session, audio: None, taps: Vec::new(), recorder: None, channels_rec: None, player: None, owed: 0.0, play_owed: 0.0, mix: Vec::new(), tx: Transmitter::new() }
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
    pub fn transmitter(&mut self) -> &mut Transmitter {
        &mut self.tx
    }

    /// Sends `plan` on `radio` through the gate ([`Transmitter::transmit`]). Half-duplex: a
    /// receiver on the same radio lets go of it while it transmits and takes it back after, at the
    /// same rate, frequency and settings; its receivers stay. Blocks until the transmission ends.
    pub fn transmit(&mut self, radio: &DeviceInfo, plan: &Plan, source: &mut dyn FnMut(&mut [Complex32]) -> usize) -> Result<TxLog, String> {
        // A refused plan leaves the receiver alone.
        self.tx.check(plan)?;
        let rx = self.session.take_device();
        let (other, was) = match rx {
            Some(d) if d.info().driver == radio.driver && (radio.id.is_empty() || d.info().id == radio.id) => {
                let was = (d.info().clone(), d.sample_rate(), d.frequency(), d.settings());
                drop(d);
                (None, Some(was))
            }
            d => (d, None),
        };
        let session = &self.session;
        let r = self.tx.transmit(plan, || session.registry().device(&radio.driver).ok_or_else(|| sdr_core::Error::NotFound(format!("device plugin {}", radio.driver)))?.open_tx(radio), source);
        match (other, was) {
            (Some(d), _) => self.session.return_device(d),
            (None, Some((info, rate, hz, settings))) => self.session.reopen_device(&info, rate, hz, settings),
            (None, None) => {}
        }
        r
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
                    let len = if ch.stereo { ch.samples.len() } else { 2 * ch.samples.len() };
                    if self.mix.len() < len {
                        self.mix.resize(len, 0.0);
                    }
                    if ch.stereo {
                        self.mix.iter_mut().zip(&ch.samples).for_each(|(m, s)| *m += s);
                    } else {
                        self.mix.as_chunks_mut::<2>().0.iter_mut().zip(&ch.samples).for_each(|([l, r], s)| (*l, *r) = (*l + s, *r + s));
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

