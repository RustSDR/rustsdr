//! Speech-to-text for receiver audio with a local Whisper model (whisper.cpp through whisper-rs).
//! - [`models`]: which models exist, where they live, downloading them.
//! - [`vad`]: cuts the audio stream into transmissions (squelch close or silence).
//! - [`Transcriber`]: a thread that turns audio into text [`Segment`]s.
//! - [`record`]: WAV per transmission plus `.srt` and a `.jsonl` log.
#![cfg(not(target_arch = "wasm32"))]

pub mod models;
pub mod record;
mod transcriber;
pub mod vad;

pub use transcriber::{Config, Input, Segment, Transcriber, is_noise_text, to_16k};
