//! Transmitter side: builds complete downlink bursts (preamble + training + coded, scrambled
//! payload) and modulates them to IQ. Used by the unit tests and by the demo radio (`plugins/devices/
//! demo`). Everything here is the inverse of the receive chain, so synthetic bursts round-trip.

use crate::burst::{self, BurstKind, PREAMBLE};
use crate::coding::{self, Rate};
use crate::pdu::{self, Neighbour, BSCH_LEN, SCH_F_LEN, SCH_HD_LEN};
use num_complex::Complex32;

/// The seed for the cell colour code (BSCH always uses the default colour-code-0 seed).
fn cell_seed(mcc: u16, mnc: u16, cc: u8) -> u32 {
    coding::colour_seed(mcc, mnc, cc)
}

/// Prepends the run-in and training sequence, returning the burst's dibit stream.
fn frame_dibits(kind: BurstKind, payload_type5: &[bool]) -> Vec<u8> {
    let mut d = PREAMBLE.to_vec();
    d.extend(kind.training());
    d.extend(burst::bits_to_dibits(payload_type5));
    d
}

/// A synchronisation burst: BSCH (SYNC, scrambled with colour code 0) + BNCH (SYSINFO, scrambled
/// with the cell colour code).
pub fn sb_burst(
    cc: u8,
    mcc: u16,
    mnc: u16,
    carrier: u16,
    la: u16,
    aie: bool,
    neighbours: &[Neighbour],
) -> Vec<u8> {
    let bsch = coding::encode_block(&pdu::build_sync(cc, mcc, mnc), Rate::R23, coding::colour_seed(0, 0, 0));
    let bnch = coding::encode_block(
        &pdu::build_sysinfo(carrier, la, aie, neighbours),
        Rate::R23,
        cell_seed(mcc, mnc, cc),
    );
    debug_assert_eq!(bsch.len(), coding::type5_len(BSCH_LEN, Rate::R23));
    debug_assert_eq!(bnch.len(), coding::type5_len(SCH_HD_LEN, Rate::R23));
    let mut payload = bsch;
    payload.extend(bnch);
    frame_dibits(BurstKind::Sb, &payload)
}

/// A normal downlink burst carrying one MAC-RESOURCE SCH/F block with a CMCE PDU (`cmce`), addressed
/// to `addr_ssi`, with the clear MAC encryption-mode field `enc_mode`.
pub fn ndb_resource(mcc: u16, mnc: u16, cc: u8, addr_ssi: u32, enc_mode: u8, cmce: &[bool]) -> Vec<u8> {
    let type1 = pdu::build_resource(addr_ssi, enc_mode, cmce);
    let type5 = coding::encode_block(&type1, Rate::R23, cell_seed(mcc, mnc, cc));
    debug_assert_eq!(type5.len(), coding::type5_len(SCH_F_LEN, Rate::R23));
    frame_dibits(BurstKind::Ndb, &type5)
}

/// A traffic burst carrying one 137-bit ACELP speech frame for the call on `usage_marker`.
pub fn tch_burst(mcc: u16, mnc: u16, cc: u8, usage_marker: u8, encrypted: bool, speech: &[bool]) -> Vec<u8> {
    let type1 = pdu::build_traffic(usage_marker, encrypted, speech);
    let type5 = coding::encode_block(&type1, Rate::R23, cell_seed(mcc, mnc, cc));
    frame_dibits(BurstKind::Tch, &type5)
}

/// Modulates a dibit stream to complex baseband at `rate`, offset by `offset` Hz.
pub fn modulate(dibits: &[u8], rate: f64, offset: f64) -> Vec<Complex32> {
    burst::modulate(dibits, rate, offset)
}
