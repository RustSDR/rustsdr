//! The messages between the page and the radio's Web Worker (docs/specs/web-worker.md). A batch
//! crosses `postMessage` as a JSON head plus byte blocks: every sample array (spectrum rows, sound,
//! IQ, file bytes) is lifted out of the JSON into its own block, which the browser transfers
//! without copying. The head keeps an empty array in its place, and decoding puts it back.

use sdr_core::{Command, Event};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Page to worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToWorker {
    Cmd(Command),
    /// The tab's master volume (0 when muted).
    Master(f32),
    /// The page has speakers: send the mix.
    Speakers,
    /// Start (true) or stop sending one kind of data.
    Sub(Sub, bool),
    /// Sound to play through the mix (interleaved stereo at the engine's audio rate); `end` once
    /// the sound has no more.
    Play { samples: Vec<f32>, end: bool },
    /// Stop playing now.
    PlayStop,
    /// A file the user opened, so the worker can play it as a radio.
    File { name: String, bytes: Vec<u8> },
    FileGone(String),
}

/// What the page can subscribe to; the data comes back as [`FromWorker`] messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Sub {
    /// The raw IQ, by tap name.
    Iq(String),
    /// One channel's own IQ.
    ChannelIq(u32),
    /// The speaker mix, for recording.
    Recorder,
    /// Every channel's own audio, for recording.
    Channels,
    /// The raw IQ for the last-minute history.
    History,
}

/// Where a block of IQ goes on the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IqTo {
    Tap(String),
    Channel(u32),
    History,
}

/// One channel's sound (`sdr_session::ChannelAudio`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chan {
    pub id: u32,
    pub rate: f64,
    pub stereo: bool,
    pub samples: Vec<f32>,
}

/// Worker to page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FromWorker {
    /// One engine step's events.
    Events(Vec<Event>),
    /// The speaker mix, master volume applied.
    Speakers(Vec<f32>),
    /// IQ as interleaved I, Q.
    Iq { to: IqTo, hz: f64, rate: f64, iq: Vec<f32> },
    Recorder(Vec<f32>),
    Channels(Vec<Chan>),
}

/// A batch of messages as it crosses `postMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wire {
    pub head: String,
    pub blocks: Vec<Vec<u8>>,
}

/// A sample array inside a message, lifted out into a block.
pub enum Slot<'a> {
    F32(&'a mut Vec<f32>),
    U8(&'a mut Vec<u8>),
}

pub trait Bulk: Serialize + DeserializeOwned {
    /// The message's sample arrays, always in the same order.
    fn slots(&mut self) -> Vec<Slot<'_>>;
}

impl Bulk for ToWorker {
    fn slots(&mut self) -> Vec<Slot<'_>> {
        match self {
            ToWorker::Play { samples, .. } => vec![Slot::F32(samples)],
            ToWorker::File { bytes, .. } => vec![Slot::U8(bytes)],
            _ => Vec::new(),
        }
    }
}

impl Bulk for FromWorker {
    fn slots(&mut self) -> Vec<Slot<'_>> {
        match self {
            FromWorker::Events(ev) => ev
                .iter_mut()
                .filter_map(|e| match e {
                    Event::Spectrum { db, .. } => Some(Slot::F32(db)),
                    _ => None,
                })
                .collect(),
            FromWorker::Speakers(s) | FromWorker::Recorder(s) | FromWorker::Iq { iq: s, .. } => vec![Slot::F32(s)],
            FromWorker::Channels(chs) => chs.iter_mut().map(|c| Slot::F32(&mut c.samples)).collect(),
        }
    }
}

pub fn encode<T: Bulk>(mut msgs: Vec<T>) -> Wire {
    let blocks = msgs
        .iter_mut()
        .flat_map(|m| m.slots())
        .map(|s| match s {
            Slot::F32(v) => std::mem::take(v).iter().flat_map(|x| x.to_le_bytes()).collect(),
            Slot::U8(v) => std::mem::take(v),
        })
        .collect();
    // Non-finite floats would turn into null and fail to decode; the engine's events have none.
    Wire { head: serde_json::to_string(&msgs).unwrap_or_default(), blocks }
}

pub fn decode<T: Bulk>(w: Wire) -> Result<Vec<T>, String> {
    let mut msgs: Vec<T> = serde_json::from_str(&w.head).map_err(|e| format!("radio worker message: {e}"))?;
    let mut blocks = w.blocks.into_iter();
    for s in msgs.iter_mut().flat_map(|m| m.slots()) {
        let b = blocks.next().ok_or("radio worker message: a block is missing")?;
        match s {
            Slot::F32(v) => *v = b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
            Slot::U8(v) => *v = b,
        }
    }
    match blocks.next() {
        Some(_) => Err("radio worker message: a block too many".into()),
        None => Ok(msgs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_travel_as_blocks_and_come_back() {
        let spectrum = |db: Vec<f32>| Event::Spectrum { center_hz: 100e6, sample_rate: 2.4e6, db };
        let msgs = vec![
            FromWorker::Events(vec![spectrum(vec![-80.0, -20.5]), Event::Running(true), spectrum(vec![1.0])]),
            FromWorker::Speakers(vec![0.25, -0.25]),
            FromWorker::Iq { to: IqTo::Tap("record".into()), hz: 1e6, rate: 2e6, iq: vec![1.0, 2.0] },
            FromWorker::Channels(vec![Chan { id: 3, rate: 48e3, stereo: false, samples: vec![0.5] }]),
        ];
        let w = encode(msgs.clone());
        assert_eq!(w.blocks.len(), 5);
        assert_eq!(w.blocks[0].len(), 8, "two f32 bins");
        assert!(!w.head.contains("-20.5"), "sample arrays stay out of the JSON: {}", w.head);
        assert_eq!(decode::<FromWorker>(w), Ok(msgs));

        let to = vec![ToWorker::Cmd(Command::SetRunning(true)), ToWorker::File { name: "a.wav".into(), bytes: vec![1, 2, 3] }, ToWorker::Sub(Sub::Iq("udp".into()), true)];
        assert_eq!(decode::<ToWorker>(encode(to.clone())), Ok(to));
    }

    #[test]
    fn a_damaged_batch_is_an_error() {
        let mut w = encode(vec![FromWorker::Speakers(vec![1.0])]);
        w.blocks.push(Vec::new());
        assert!(decode::<FromWorker>(w.clone()).is_err(), "a block too many");
        w.blocks.clear();
        assert!(decode::<FromWorker>(w).is_err(), "a block missing");
        assert!(decode::<ToWorker>(Wire { head: "[{\"Nope\":1}]".into(), blocks: Vec::new() }).is_err());
    }
}
