//! Speech: vocoder frames from the protocol decoders → 8 kHz PCM per stream (call or DMR slot)
//! → audio at [`RATE`], paced one output sample per demodulated sample.

use crate::{HANG, RATE, Voice, VoiceCodec};
use sdr_dsp::Resampler;
use sdr_vocoder::codec2::{Codec2, Mode};
use sdr_vocoder::{Codec, Decoder};
use std::collections::VecDeque;

/// The software vocoder ([`sdr_vocoder`]); the codec follows the protocol and frame length.
#[derive(Default)]
pub struct Mbe(Option<Decoder>, Option<Codec2>);

impl VoiceCodec for Mbe {
    fn decode(&mut self, protocol: &str, frame: &[u8], pcm: &mut Vec<i16>) {
        if protocol == "M17" {
            // An empty frame stands for one lost in a fade: 40 ms of silence.
            if frame.is_empty() {
                pcm.extend([0; 320]);
                return;
            }
            let mode = if frame.len() == 16 {
                Mode::C3200
            } else {
                Mode::C1600
            };
            let d = match &mut self.1 {
                Some(d) if d.mode() == mode => d,
                slot => slot.insert(Codec2::new(mode)),
            };
            for f in frame.as_chunks::<8>().0 {
                pcm.extend(d.decode(f));
            }
            return;
        }
        let bits: Vec<bool> = frame.iter().map(|&b| b != 0).collect();
        let (codec, info) = match (protocol, frame.len()) {
            ("D-Star", _) => (Codec::Ambe2400, sdr_vocoder::dstar(frame)),
            (_, 144) => (Codec::Imbe, sdr_vocoder::imbe(&bits)),
            (_, 104) => (Codec::Ambe2450, sdr_vocoder::vd2(&bits)),
            _ => (Codec::Ambe2450, sdr_vocoder::ambe2450(&bits)),
        };
        let d = match &mut self.0 {
            Some(d) if d.codec() == codec => d,
            slot => slot.insert(Decoder::new(codec)),
        };
        pcm.extend(d.decode(&info));
    }
}

/// Bit errors the vocoder's FEC found in one frame, and the bits that FEC covers (Golay and
/// Hamming code words, YSF's repetition code); `None` for M17, whose Codec 2 has none.
pub(crate) fn frame_errors(v: &Voice) -> Option<(u32, u32)> {
    let bits: Vec<bool> = v.frame.iter().map(|&b| b != 0).collect();
    Some(match (v.protocol, v.frame.len()) {
        ("M17", _) => return None,
        ("D-Star", _) => (sdr_vocoder::dstar(&v.frame).et, 48),
        (_, 144) => (sdr_vocoder::imbe(&bits).et, 4 * 23 + 3 * 15),
        (_, 104) => (sdr_vocoder::vd2(&bits).et, 81),
        _ => (sdr_vocoder::ambe2450(&bits).et, 24 + 23),
    })
}

/// Playback starts this long after a stream's first frame, so frames that arrive in batches (a
/// DMR burst is 60 ms, a P25 LDU 180 ms, a D-STAR superframe 420 ms) play without gaps.
const START: usize = (0.1 * RATE) as usize;
/// Longest backlog kept; older audio is dropped.
const MAX_FIFO: usize = (2.0 * RATE) as usize;

struct Stream {
    protocol: &'static str,
    slot: u8,
    codec: Mbe,
    up: Resampler,
    fifo: VecDeque<f32>,
    /// Samples left before playback starts.
    wait: Option<usize>,
    playing: bool,
    /// Samples since its last frame.
    idle: usize,
    /// Its call's rank ([`crate::rank`]): in "current call" mode the highest is heard.
    rank: u32,
}

impl Stream {
    fn has_audio(&self) -> bool {
        self.playing || self.wait.is_some()
    }
}

#[derive(Default)]
pub struct Speech {
    streams: Vec<Stream>,
    /// Stream heard when the DMR slot choice is "the slot with the current call".
    owner: Option<usize>,
    pcm: Vec<i16>,
    up: Vec<f32>,
    /// Each call saved as its own WAV file, when asked for.
    pub(crate) wav: Option<crate::callwav::CallWavs>,
}

impl Speech {
    /// One frame of a call ranked `rank` ([`crate::rank`]; `None` = locked out, not played).
    pub fn frame(&mut self, v: Voice, rank: Option<u32>) {
        let i = match self
            .streams
            .iter()
            .position(|s| (s.protocol, s.slot) == (v.protocol, v.slot))
        {
            Some(i) => i,
            None => {
                self.streams.push(Stream {
                    protocol: v.protocol,
                    slot: v.slot,
                    codec: Mbe::default(),
                    up: Resampler::new(sdr_vocoder::RATE, RATE),
                    fifo: VecDeque::new(),
                    wait: None,
                    playing: false,
                    idle: usize::MAX,
                    rank: 0,
                });
                self.streams.len() - 1
            }
        };
        let s = &mut self.streams[i];
        // A new call starts from a fresh decoder (ambe.md section 12).
        if s.idle > HANG as usize {
            s.codec = Mbe::default();
        }
        s.idle = 0;
        // Encrypted and locked-out voice is never decoded.
        let Some(rank) = rank.filter(|_| !v.encrypted) else {
            return;
        };
        s.rank = rank;
        self.pcm.clear();
        s.codec.decode(v.protocol, &v.frame, &mut self.pcm);
        if let Some(w) = &mut self.wav {
            w.write(v.protocol, v.slot, &self.pcm);
        }
        let x: Vec<f32> = self.pcm.iter().map(|&p| p as f32 / 32768.0).collect();
        self.up.clear();
        s.up.process(&x, &mut self.up);
        s.fifo.extend(&self.up);
        if s.fifo.len() > MAX_FIFO {
            s.fifo.drain(..s.fifo.len() - MAX_FIFO);
        }
        if !s.has_audio() {
            s.wait = Some(START);
        }
    }

    /// Appends `n` samples: the streams `slot` picks (DMR slot 1 or 2, 3 = both mixed, anything
    /// else = the slot with the current call, a higher-ranked call taking over), mixed.
    pub fn play(&mut self, n: usize, slot: u8, out: &mut Vec<f32>) {
        let start = out.len();
        out.resize(start + n, 0.0);
        let best = (self.streams.iter().enumerate())
            .filter(|(_, s)| s.has_audio() && s.idle <= HANG as usize)
            .min_by_key(|(_, s)| std::cmp::Reverse(s.rank))
            .map(|(i, _)| i);
        let s = &self.streams;
        self.owner = self
            .owner
            .filter(|&o| s[o].idle <= HANG as usize && best.is_none_or(|b| s[b].rank <= s[o].rank))
            .or(best);
        for (i, s) in self.streams.iter_mut().enumerate() {
            s.idle = s.idle.saturating_add(n);
            let heard = match slot {
                1 | 2 => s.slot == 0 || s.slot == slot,
                3 => true,
                _ => self.owner == Some(i),
            };
            let mut from = 0;
            if let Some(w) = s.wait {
                if w > n {
                    s.wait = Some(w - n);
                    continue;
                }
                (s.wait, s.playing, from) = (None, true, w);
            }
            if !s.playing {
                continue;
            }
            for o in &mut out[start + from..] {
                let Some(x) = s.fifo.pop_front() else {
                    s.playing = false;
                    break;
                };
                if heard {
                    *o += x;
                }
            }
        }
    }
}
