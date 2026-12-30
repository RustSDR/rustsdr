//! FT8 and FT4 receive (and transmit waveform) from Franke, Somerville and Taylor, "The FT4 and
//! FT8 Communication Protocols", QEX July/August 2020, and its public-domain reference files.
//!
//! - [`modem`]: modes, CRC-14, tones and the GFSK waveform.
//! - [`ldpc`]: the (174,91) code.
//! - [`message`]: 77-bit payloads ↔ text, with a callsign hash table.
//! - [`decode`]: finds and decodes signals in one period of 12 kHz audio.
//! - [`fst4`], [`msk144`]: WSJT-X's FST4/FST4W codes and the MSK144 meteor-scatter modem.

pub mod decode;
pub mod fst4;
pub mod ldpc;
pub mod message;
pub mod modem;
pub mod msk144;

pub use decode::{Decoded, decode};
pub use message::{CallHashes, Message, pack, unpack};
pub use modem::Mode;
