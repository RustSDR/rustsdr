//! Real-time driver for a `Session`: paces sample processing by wall clock and mixes channel audio.
//! Shared by every frontend (desktop app, CLI, web server).

use crate::{ChannelAudio, Session};
use sdr_core::{Command, Event};
use sdr_plugin_api::Registry;

/// Longest backlog we try to catch up on; beyond this, samples are skipped.
const MAX_BACKLOG_S: f64 = 0.2;

/// Where mixed channel audio goes (sound card ring, WAV file, network stream…).
/// Interleaved stereo (L,R frames) at `AUDIO_RATE`; mono channels are sent to both sides.
pub type AudioSink = Box<dyn FnMut(&[f32]) + Send>;

/// Gets one channel's own audio (before mixing), each block as the channel produced it.
/// It takes ownership of the block, so tapping costs no copy.
pub type ChannelTap = Box<dyn FnMut(ChannelAudio) + Send>;

/// Drives a `Session` in real time and mixes all channel audio into one sink.
pub struct Engine {
    session: Session,
    audio: Option<AudioSink>,
    taps: Vec<(u32, ChannelTap)>,
    /// Also gets the mix that goes to the speakers (recording what you hear).
    recorder: Option<AudioSink>,
    owed: f64,
    mix: Vec<f32>,
}

impl Engine {
    pub fn new(registry: Registry) -> Self {
        Self::from_session(Session::new(registry))
    }

    /// Wraps a session that is already set up (device opened, channels added).
    pub fn from_session(session: Session) -> Self {
        Self { session, audio: None, taps: Vec::new(), recorder: None, owed: 0.0, mix: Vec::new() }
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

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Processes `elapsed_s` worth of samples and returns the events produced.
    // shortcut: paced by wall clock, so file playback and the sound card can drift; the ring drops or
    // pads the difference. Pace by ring fill level if audible glitches show up.
    pub fn step(&mut self, elapsed_s: f64) -> Vec<Event> {
        if let (true, Some(rate)) = (self.session.is_running(), self.session.sample_rate()) {
            let block = (rate / 100.0).max(1.0) as usize;
            self.owed = (self.owed + elapsed_s * rate).min(rate * MAX_BACKLOG_S);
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
                self.mix.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
                if let Some(sink) = &mut self.audio {
                    sink(&self.mix);
                }
                if let Some(rec) = &mut self.recorder {
                    rec(&self.mix);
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
        }
        self.session.drain_events()
    }
}

