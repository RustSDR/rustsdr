//! WSPR (Weak Signal Propagation Reporter) receive, and the transmit side for tests, from the
//! published protocol description (K1JT): a 50-bit message (28-bit callsign, 15-bit grid, 7-bit
//! power), a K=32 r=1/2 convolutional code (polynomials 0xF2D05351, 0xE4613C47) over 50 + 31
//! zero tail bits, bit-reversal interleaving, and 162 continuous-phase 4-FSK symbols at
//! 12000/8192 baud and tone spacing, each carrying one sync bit (LSB) and one data bit (MSB).
//!
//! - [`message`]: Type 1 messages ↔ 50 bits.
//! - [`fec`]: encoder, interleaver, sync vector and a Fano sequential decoder.
//! - [`decode`]: finds and decodes every signal in one 2-minute slot of 12 kHz audio.

pub mod decode;
pub mod fec;
pub mod message;

pub use decode::{Decoded, decode};
pub use message::{Message, pack, unpack};
