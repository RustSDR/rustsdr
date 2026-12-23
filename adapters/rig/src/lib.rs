//! Transmitting through a transceiver ("rig"): [`rigctld`] talks to Hamlib's rigctld (dial, mode,
//! split, PTT) and can start rigctld with the rig's serial settings, [`transmit`] sends JS8 / FT8 /
//! FT4 messages in their UTC time slots, with a PTT command or VOX for rigs without CAT, and
//! [`packet`] keys the rig for packet radio bursts under hard limits; [`rotator`] turns an antenna
//! rotator (rotctld, GS-232, SPID). Desktop only (empty in the browser build).
#![cfg(not(target_arch = "wasm32"))]

pub mod packet;
pub mod rigctld;
pub mod rotator;
pub mod transmit;

pub use rigctld::Rigctld;
pub use transmit::{Job, Link, Mode, Operator, Split, Status};
pub use {ft8, js8};
