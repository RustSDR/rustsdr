//! Transmitter side: builds whole downlink slots (255 symbols each) with the real burst layouts and
//! coding, for the unit tests and the demo radio (`plugins/devices/demo`). Slots sent back to back form
//! a continuous downlink.

use crate::burst::{self, normal_burst, sync_burst};
use crate::coding::{self, BSCH, BSCH_SEED, FULL, HALF};
use crate::pdu::{self, Sync, SysInfo};
use num_complex::Complex32;

fn aach(seed: u32, traffic: Option<u8>) -> Vec<bool> {
    coding::encode_aach(pdu::build_access_assign(traffic), seed)
}

/// A synchronisation burst: SYNC (BSCH, timeslot 1 of frame 1), the AACH and SYSINFO (BNCH).
pub fn sb_burst(cc: u8, mcc: u16, mnc: u16, carrier: u16, la: u16, aie: bool) -> Vec<u8> {
    let seed = coding::colour_seed(mcc, mnc, cc);
    let sync = Sync { colour_code: cc, tn: 1, frame: 1, multiframe: 1, mcc, mnc };
    let sb1 = coding::encode_block(&pdu::build_sync(&sync), BSCH, BSCH_SEED);
    let bkn2 = coding::encode_block(&pdu::build_sysinfo(&SysInfo { carrier, la, aie }), HALF, seed);
    burst::bits_to_dibits(&sync_burst(&sb1, &aach(seed, None), &bkn2))
}

/// A normal burst carrying one full-slot block (SCH/F or traffic), with the AACH marking `traffic`.
fn full_slot(seed: u32, type1: &[bool], traffic: Option<u8>) -> Vec<u8> {
    let b = coding::encode_block(type1, FULL, seed);
    burst::bits_to_dibits(&normal_burst(&b[..216], &aach(seed, traffic), &b[216..], false))
}

/// A normal burst with a MAC-RESOURCE (SCH/F) carrying the CMCE PDU `cmce`, addressed to `ssi` (with a
/// usage marker when the call gets a traffic channel) and with the clear encryption-mode field.
pub fn ndb_resource(mcc: u16, mnc: u16, cc: u8, ssi: u32, usage_marker: Option<u8>, enc_mode: u8, cmce: &[bool]) -> Vec<u8> {
    let type1 = pdu::build_resource(ssi, usage_marker, enc_mode, cmce, FULL.type1);
    full_slot(coding::colour_seed(mcc, mnc, cc), &type1, None)
}

/// A traffic slot for the call on `usage_marker` (4..=63) carrying one 137-bit speech frame. The frame
/// rides the SCH/F coding: this is the demo's own speech format, not TCH/S speech coding.
pub fn tch_burst(mcc: u16, mnc: u16, cc: u8, usage_marker: u8, speech: &[bool]) -> Vec<u8> {
    let mut type1 = speech.to_vec();
    type1.resize(FULL.type1, false);
    full_slot(coding::colour_seed(mcc, mnc, cc), &type1, Some(usage_marker))
}

/// Modulates a dibit stream to complex baseband at `rate`, offset by `offset` Hz.
pub fn modulate(dibits: &[u8], rate: f64, offset: f64) -> Vec<Complex32> {
    burst::modulate(dibits, rate, offset)
}
