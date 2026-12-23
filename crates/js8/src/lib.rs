//! JS8, the over-the-air protocol of JS8Call, implemented from the clean-room spec
//! `docs/specs/js8.md` (+ `js8-tables.md`).
//!
//! - [`modem`]: submodes, CRC-12, LDPC(174,87), tones and the transmit waveform.
//! - [`decode`]: finds and decodes JS8 signals in a period of 12 kHz audio.
//! - [`message`]: frames ↔ callsigns, commands and text; turning a typed line into frames.
//! - [`directed`]: what a reassembled message means: inbox, relay paths, the reply JS8Call would send.

pub mod decode;
pub mod directed;
mod jsc;
pub mod ldpc;
pub mod message;
pub mod modem;

pub use decode::{Decoded, decode};
pub use jsc::{complete, is_word};
pub use message::{Kind, Message, Reassembler, build_frames, unpack};
pub use modem::{Frame, Submode};
