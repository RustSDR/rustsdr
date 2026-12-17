//! System Information parsing beyond the location/identity fields that `cellscan::gsm::parse_si`
//! already decodes (MCC/MNC/LAC/CI). Written from 3GPP TS 44.018 §9.1.31/35/36 and the referenced
//! information elements §10.5.2.4 (Cell Selection Parameters), §10.5.2.11 (Control Channel
//! Description) and §10.5.2.22/§10.5.2.1b (Neighbour / Cell Channel Description).
//!
//! Only broadcast network data (nothing subscriber-specific) is ever produced here.

/// RR protocol discriminator is in the low nibble of octet 1 (TS 44.018), message type in octet 2.
fn si_type(m: &[u8; 23]) -> Option<u8> {
    (m[1] & 0x0F == 0x06).then_some(m[2])
}

pub const TYPE_SI2: u8 = 0x1A;
pub const TYPE_SI3: u8 = 0x1B;

/// The network-infrastructure parameters carried in System Information Type 3.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Si3Params {
    /// CCCH-CONF == 001: BCCH combined with SDCCH/4 on the same timeslot.
    pub ccch_combined: bool,
    /// Access-grant blocks reserved (BS-AG-BLKS-RES, 0..7).
    pub bs_ag_blks_res: u8,
    /// Paging multiframes (BS-PA-MFRMS field + 2 = number of 51-multiframes between pagings).
    pub bs_pa_mfrms: u8,
    /// Periodic location-update timer T3212 in minutes (0 = disabled). Coded in decihours (×6 min).
    pub t3212_min: u16,
    /// MS maximum TX power on the CCH, as the raw power-control level (band-dependent dBm).
    pub ms_txpwr_max_cch: u8,
    /// Minimum received level for access, raw 0..63 (dBm ≈ −110 + level).
    pub rxlev_access_min: u8,
}

impl Si3Params {
    pub fn rxlev_access_min_dbm(&self) -> i16 {
        -110 + self.rxlev_access_min as i16
    }
}

/// Parse the fixed SI3 fields. Field offsets (octets from the message start): CI m[3..5], LAI
/// m[5..10], Control Channel Description m[10..13], Cell Options m[13], Cell Selection Parameters
/// m[14..16], RACH Control m[16..19], rest octets m[19..23].
pub fn parse_si3(m: &[u8; 23]) -> Option<Si3Params> {
    if si_type(m)? != TYPE_SI3 {
        return None;
    }
    // Control Channel Description (§10.5.2.11), octet 2 = m[10], octet 4 = m[12].
    let ccch_conf = m[10] & 0x07;
    let bs_ag_blks_res = (m[10] >> 4) & 0x07;
    let bs_pa_mfrms = (m[11] & 0x07) + 2;
    let t3212_min = m[12] as u16 * 6; // decihours → minutes
    // Cell Selection Parameters (§10.5.2.4): MS-TXPWR-MAX-CCH = m[14] low 5 bits, RXLEV-ACCESS-MIN
    // = m[15] low 6 bits.
    let ms_txpwr_max_cch = m[14] & 0x1F;
    let rxlev_access_min = m[15] & 0x3F;
    Some(Si3Params { ccch_combined: ccch_conf == 0b001, bs_ag_blks_res, bs_pa_mfrms, t3212_min, ms_txpwr_max_cch, rxlev_access_min })
}

/// Neighbour-cell BCCH ARFCNs from System Information Type 2 (the 16-octet Neighbour Cell
/// Description, m[3..19]).
///
// shortcut: bitmap-0 Cell Channel Description only (the common GSM-900 case); the 1024/512/256/128
// range and variable-bitmap formats are not decoded, and this is verified by round trip, not yet
// against an off-air capture. Upgrade when a real SI2 using another format needs its neighbours.
pub fn parse_si2_neighbours(m: &[u8; 23]) -> Option<Vec<u16>> {
    if si_type(m)? != TYPE_SI2 {
        return None;
    }
    let field: [u8; 16] = m[3..19].try_into().ok()?;
    Some(bitmap0_arfcns(&field))
}

/// ARFCNs set in a bitmap-0 field: ARFCN n (1..=124) is present iff bit n is set, bit 0 being the
/// least-significant bit of the last octet. The top bits (format id / EXT / BA indicators) are 0.
pub fn bitmap0_arfcns(field: &[u8; 16]) -> Vec<u16> {
    (1..=124u16)
        .filter(|&n| {
            let bit = n as usize;
            field[15 - bit / 8] >> (bit % 8) & 1 == 1
        })
        .collect()
}

/// Inverse of [`bitmap0_arfcns`] — for the demo transmitter and the round-trip test.
pub fn set_bitmap0(arfcns: &[u16]) -> [u8; 16] {
    let mut field = [0u8; 16];
    for &n in arfcns.iter().filter(|&&n| (1..=124).contains(&n)) {
        let bit = n as usize;
        field[15 - bit / 8] |= 1 << (bit % 8);
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build an SI3 with known parameters at the documented offsets, then recover them.
    #[test]
    fn si3_params_round_trip() {
        let mut m = [0x2Bu8; 23];
        m[1] = 0x06; // RR PD
        m[2] = TYPE_SI3;
        m[10] = (1 << 7) | (3 << 4) | 0b001; // ATT (b8), BS-AG-BLKS-RES 3 (b6-b4), CCCH-CONF combined
        m[11] = 0x05; // BS-PA-MFRMS field 5 → 7
        m[12] = 20; // T3212 = 20 decihours = 120 min
        m[14] = 0x07; // MS-TXPWR-MAX-CCH 7
        m[15] = 0x12; // RXLEV-ACCESS-MIN 18 → −92 dBm
        let p = parse_si3(&m).unwrap();
        assert_eq!(
            p,
            Si3Params { ccch_combined: true, bs_ag_blks_res: 3, bs_pa_mfrms: 7, t3212_min: 120, ms_txpwr_max_cch: 7, rxlev_access_min: 18 }
        );
        assert_eq!(p.rxlev_access_min_dbm(), -92);
        // A non-combined cell.
        m[10] = 0b000;
        assert!(!parse_si3(&m).unwrap().ccch_combined);
        // Not an SI3 message.
        m[2] = TYPE_SI2;
        assert!(parse_si3(&m).is_none());
    }

    #[test]
    fn si2_neighbour_bitmap_round_trip() {
        let arfcns = vec![1u16, 5, 23, 60, 124];
        let field = set_bitmap0(&arfcns);
        assert_eq!(bitmap0_arfcns(&field), arfcns);
        let mut m = [0x2Bu8; 23];
        m[1] = 0x06;
        m[2] = TYPE_SI2;
        m[3..19].copy_from_slice(&field);
        assert_eq!(parse_si2_neighbours(&m), Some(arfcns));
        // Out-of-range ARFCNs are ignored by the encoder.
        assert_eq!(bitmap0_arfcns(&set_bitmap0(&[0, 200, 124])), vec![124]);
    }
}
