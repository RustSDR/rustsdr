//! AX.25 2.2 packet radio without I/O: [`frame`] (addresses with SSID and C/H bits, up to 8
//! digipeaters, modulo 8 and 128 control fields, PID, FCS, XID parameters), [`link`] (the
//! connected-mode data link: SABM/SABME/UA/DM/DISC/FRMR/XID, I/RR/RNR/REJ, T1 with a smoothed
//! round-trip estimate, T3, N2, window k, paclen, P/F), and [`kiss`] (the KISS TNC framing). HDLC bit framing (flags, stuffing, NRZI) and the FCS
//! are shared with the receivers in `sdr_dsp::packet`. Written from the public TAPR AX.25 v2.2
//! specification and the KISS TNC description; event driven so it is tested without a clock.

pub mod frame;
pub mod kiss;
pub mod link;

pub use frame::{Address, Frame, Kind, Xid};
pub use link::{Config, Event, Link, State};
pub use sdr_dsp::packet::{HdlcDeframer, crc16_x25, hdlc_bits, with_fcs};
