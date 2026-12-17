//! Transmitting through a transceiver ("rig"): [`rigctld`] talks to Hamlib's rigctld (dial, mode,
//! PTT) and [`transmit`] sends JS8 / FT8 / FT4 messages in their UTC time slots, with VOX as the
//! fallback for rigs without CAT. Desktop only (empty in the browser build).
#![cfg(not(target_arch = "wasm32"))]

pub mod rigctld;
pub mod transmit;

pub use rigctld::Rigctld;
pub use transmit::{Job, Link, Mode, Operator, Status};
pub use {ft8, js8};
