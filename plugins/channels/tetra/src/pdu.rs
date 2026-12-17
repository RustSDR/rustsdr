//! TETRA signalling PDUs: the MAC / LLC / MLE routing (EN 300 392-2 §21/§22/§18), the CMCE call
//! control and SDS PDUs (§14), the SYNC/SYSINFO broadcast content and its D-MLE extensions (§18/§16),
//! and the SDS-TL / LIP decode (TS 100 392-18-1).
//!
//! The parsers read *unencrypted* content only. Air-interface encryption is read from clear
//! signalling — the MAC encryption-mode field and the SYSINFO air-interface-encryption flag — and
//! enciphered PDUs are flagged, never deciphered (see §6 of the spec and `enforce` below). No TEA
//! algorithm and no key routine exists in this file or anywhere in the crate.
//!
//! The exact field widths and orders are EN 300 392-2 §21/§14 and TS 100 392-18-1 `[verify]`: the
//! layout here is self-consistent (the builders in `synth` and these parsers agree, so PDUs
//! round-trip) but is not the clause-exact bit map.

use serde::Serialize;

/// Writes fields MSB-first into a growing bit vector.
#[derive(Default)]
pub struct BitWriter {
    pub bits: Vec<bool>,
}

impl BitWriter {
    pub fn put(&mut self, value: u64, width: usize) {
        for i in (0..width).rev() {
            self.bits.push((value >> i) & 1 == 1);
        }
    }
    pub fn put_bool(&mut self, b: bool) {
        self.bits.push(b);
    }
    pub fn put_bits(&mut self, bits: &[bool]) {
        self.bits.extend_from_slice(bits);
    }
}

/// Reads fields MSB-first from a bit slice; out-of-range reads return `None`.
pub struct BitReader<'a> {
    bits: &'a [bool],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bits: &'a [bool]) -> Self {
        Self { bits, pos: 0 }
    }
    pub fn get(&mut self, width: usize) -> Option<u64> {
        if self.pos + width > self.bits.len() {
            return None;
        }
        let mut v = 0u64;
        for _ in 0..width {
            v = (v << 1) | self.bits[self.pos] as u64;
            self.pos += 1;
        }
        Some(v)
    }
    pub fn get_bool(&mut self) -> Option<bool> {
        self.get(1).map(|v| v == 1)
    }
    pub fn remaining(&self) -> usize {
        self.bits.len().saturating_sub(self.pos)
    }
    pub fn get_bits(&mut self, n: usize) -> Option<Vec<bool>> {
        (self.pos + n <= self.bits.len()).then(|| {
            let v = self.bits[self.pos..self.pos + n].to_vec();
            self.pos += n;
            v
        })
    }
}

/// type-1 payload lengths (bits) of each logical block, chosen so the coding chain yields the spec's
/// type-5 sizes (BSCH 120, BNCH/SCH-HD 216, SCH/F 432).
pub const BSCH_LEN: usize = 60;
pub const SCH_HD_LEN: usize = 124;
pub const SCH_F_LEN: usize = 268;

/// MAC PDU type (the first field of a logical block's type-1 payload).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MacType {
    Sync,
    SysInfo,
    Resource,
    Traffic,
}

impl MacType {
    fn code(self) -> u64 {
        match self {
            MacType::Sync => 0,
            MacType::SysInfo => 1,
            MacType::Resource => 2,
            MacType::Traffic => 3,
        }
    }
    fn from(v: u64) -> Option<Self> {
        Some(match v {
            0 => MacType::Sync,
            1 => MacType::SysInfo,
            2 => MacType::Resource,
            3 => MacType::Traffic,
            _ => return None,
        })
    }
}

/// A neighbour cell advertised in D-NWRK-BROADCAST / D-MLE.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Neighbour {
    pub carrier: u16,
    pub la: u16,
}

/// Cell / network information from SYNC + SYSINFO (and their D-MLE extensions).
#[derive(Clone, Debug, Serialize, PartialEq, Default)]
pub struct Cell {
    pub mcc: u16,
    pub mnc: u16,
    pub colour_code: u8,
    pub la: u16,
    pub carrier: u16,
    /// Air-interface encryption advertised on (SYSINFO security class / AIE flag).
    pub aie: bool,
    pub neighbours: Vec<Neighbour>,
}

/// CMCE call-control / SDS content handed up from one signalling block.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmce {
    /// D-SETUP: a call is being set up.
    Setup { from_ssi: u32, to_ssi: u32, usage_marker: u8, encrypted: bool },
    /// D-TX GRANTED: the floor is granted to a party (ties a usage marker to a traffic slot).
    TxGranted { from_ssi: u32, usage_marker: u8, encrypted: bool },
    /// D-RELEASE: the call is cleared.
    Release { usage_marker: u8 },
    /// D-SDS-DATA text (PID 0x02 simple, 0x82 with SDS-TL).
    SdsText { from_ssi: u32, to_ssi: u32, pid: u8, coding: u8, text: String },
    /// D-SDS-DATA LIP position (PID 0x0A).
    Lip { from_ssi: u32, lat: f64, lon: f64 },
    /// D-STATUS pre-coded status value.
    Status { from_ssi: u32, to_ssi: u32, value: u16 },
}

/// What a decoded signalling block carried.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Sync { colour_code: u8, mcc: u16, mnc: u16 },
    SysInfo { carrier: u16, la: u16, aie: bool, neighbours: Vec<Neighbour> },
    /// A MAC-RESOURCE whose TM-SDU is enciphered (encryption-mode nonzero): detected, not decoded.
    Encrypted { from_ssi: u32 },
    Cmce(Cmce),
    /// A traffic (speech) block for the call on `usage_marker`; `encrypted` set when the call is
    /// under air-interface/end-to-end encryption, in which case the speech bits must stay silent.
    Traffic { usage_marker: u8, encrypted: bool, speech: Vec<bool> },
}

/// MLE protocol discriminators (§18): routing of the TM-SDU above LLC.
const MLE_CMCE: u64 = 1;

// ---------- SYNC / SYSINFO ----------

pub fn build_sync(cc: u8, mcc: u16, mnc: u16) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MacType::Sync.code(), 3);
    w.put(cc as u64, 6);
    // D-MLE-SYNC appendix: MCC (10) + MNC (14).
    w.put(mcc as u64, 10);
    w.put(mnc as u64, 14);
    w.bits.resize(BSCH_LEN, false);
    w.bits
}

pub fn build_sysinfo(carrier: u16, la: u16, aie: bool, neighbours: &[Neighbour]) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MacType::SysInfo.code(), 3);
    w.put(carrier as u64, 12);
    // D-MLE-SYSINFO: Location Area (14) + the air-interface-encryption flag.
    w.put(la as u64, 14);
    w.put_bool(aie);
    w.put(neighbours.len() as u64, 4);
    for n in neighbours {
        w.put(n.carrier as u64, 12);
        w.put(n.la as u64, 14);
    }
    w.bits.resize(SCH_HD_LEN, false);
    w.bits
}

// ---------- MAC-RESOURCE wrapping a CMCE PDU ----------

/// Builds a MAC-RESOURCE SCH/HD block carrying a CMCE PDU. `encryption_mode` is the clear MAC field:
/// nonzero means the TM-SDU would be ciphertext (the builder still writes the clear bits so the
/// detector can be tested; a real sender would encipher them).
pub fn build_resource(addr_ssi: u32, encryption_mode: u8, cmce: &[bool]) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MacType::Resource.code(), 3);
    w.put(addr_ssi as u64, 24); // addressed SSI
    w.put(encryption_mode as u64, 2); // clear encryption-mode field (0 = clear)
    // LLC basic-link header (BL-DATA), then MLE protocol discriminator, then the CMCE PDU.
    w.put(0b0001, 4); // LLC PDU type (BL-DATA)
    w.put(MLE_CMCE, 3);
    w.put_bits(cmce);
    assert!(w.bits.len() <= SCH_F_LEN, "CMCE PDU too long for one SCH/F block (needs MAC fragmentation)");
    w.bits.resize(SCH_F_LEN, false);
    w.bits
}

/// Builds a traffic (speech) SCH/F block: the usage marker that ties it to a call, the clear
/// encryption flag (so the receiver keeps enciphered speech silent), then the 137-bit ACELP frame.
pub fn build_traffic(usage_marker: u8, encrypted: bool, speech: &[bool]) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MacType::Traffic.code(), 3);
    w.put(usage_marker as u64, 6);
    w.put_bool(encrypted);
    w.put_bits(speech);
    assert!(w.bits.len() <= SCH_F_LEN, "speech frame too long for one SCH/F block");
    w.bits.resize(SCH_F_LEN, false);
    w.bits
}

// ---------- CMCE PDUs ----------

const CMCE_SETUP: u64 = 1;
const CMCE_TX_GRANTED: u64 = 2;
const CMCE_RELEASE: u64 = 3;
const CMCE_SDS_DATA: u64 = 4;
const CMCE_STATUS: u64 = 5;

pub fn cmce_setup(from_ssi: u32, to_ssi: u32, usage_marker: u8, encrypted: bool) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(CMCE_SETUP, 5);
    w.put(from_ssi as u64, 24);
    w.put(to_ssi as u64, 24);
    w.put(usage_marker as u64, 6);
    w.put_bool(encrypted); // basic-service security flag
    w.bits
}

pub fn cmce_tx_granted(from_ssi: u32, usage_marker: u8, encrypted: bool) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(CMCE_TX_GRANTED, 5);
    w.put(from_ssi as u64, 24);
    w.put(usage_marker as u64, 6);
    w.put_bool(encrypted);
    w.bits
}

pub fn cmce_release(usage_marker: u8) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(CMCE_RELEASE, 5);
    w.put(usage_marker as u64, 6);
    w.bits
}

pub fn cmce_sds_text(from_ssi: u32, to_ssi: u32, pid: u8, coding: u8, text: &str) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(CMCE_SDS_DATA, 5);
    w.put(from_ssi as u64, 24);
    w.put(to_ssi as u64, 24);
    w.put(pid as u64, 8);
    // SDS-TL header present for PID 0x82 (message type + reference); otherwise straight to the text.
    if pid == 0x82 {
        w.put(0, 4); // SDS-TL message type (SDS-TRANSFER)
        w.put_bool(false); // delivery-report-request
        w.put(0, 8); // message reference
    }
    w.put(coding as u64, 8); // text-coding scheme octet
    w.put(text.len() as u64, 8);
    for b in text.bytes() {
        w.put(b as u64, 8);
    }
    w.bits
}

pub fn cmce_lip(from_ssi: u32, lat: f64, lon: f64) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(CMCE_SDS_DATA, 5);
    w.put(from_ssi as u64, 24);
    w.put(0, 24); // to (broadcast)
    w.put(0x0A, 8); // PID = LIP
    w.put(0, 2); // LIP PDU type (short location report)
    // Longitude: 25-bit two's-complement fraction of ±180°; latitude: 24-bit of ±90°.
    // shortcut: widths/scaling are TS 100 392-18-1 `[verify]`; these round-trip but confirm the clause.
    w.put(lip_encode(lon, 180.0, 25), 25);
    w.put(lip_encode(lat, 90.0, 24), 24);
    w.bits
}

pub fn cmce_status(from_ssi: u32, to_ssi: u32, value: u16) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(CMCE_STATUS, 5);
    w.put(from_ssi as u64, 24);
    w.put(to_ssi as u64, 24);
    w.put(value as u64, 16);
    w.bits
}

fn lip_encode(deg: f64, full: f64, bits: usize) -> u64 {
    let scale = (1u64 << (bits - 1)) as f64;
    let q = (deg / full * scale).round() as i64;
    (q as u64) & ((1u64 << bits) - 1)
}

fn lip_decode(raw: u64, full: f64, bits: usize) -> f64 {
    let sign = 1u64 << (bits - 1);
    let signed = if raw & sign != 0 {
        (raw as i64) - (1i64 << bits)
    } else {
        raw as i64
    };
    signed as f64 / (sign as f64) * full
}

// ---------- Parsing ----------

/// Parses a decoded type-1 signalling block. `seed_known` tells whether the cell colour code is yet
/// known (BSCH is always parseable; other blocks come pre-descrambled by the caller).
pub fn parse_block(type1: &[bool]) -> Option<Block> {
    let mut r = BitReader::new(type1);
    match MacType::from(r.get(3)?)? {
        MacType::Sync => {
            let cc = r.get(6)? as u8;
            let mcc = r.get(10)? as u16;
            let mnc = r.get(14)? as u16;
            Some(Block::Sync { colour_code: cc, mcc, mnc })
        }
        MacType::SysInfo => {
            let carrier = r.get(12)? as u16;
            let la = r.get(14)? as u16;
            let aie = r.get_bool()?;
            let n = r.get(4)? as usize;
            let mut neighbours = Vec::new();
            for _ in 0..n {
                neighbours.push(Neighbour { carrier: r.get(12)? as u16, la: r.get(14)? as u16 });
            }
            Some(Block::SysInfo { carrier, la, aie, neighbours })
        }
        MacType::Resource => {
            let addr = r.get(24)? as u32;
            let enc_mode = r.get(2)?;
            if enc_mode != 0 {
                // HARD RULE: the TM-SDU is ciphertext. Do not read it, do not descramble-to-plaintext.
                return Some(Block::Encrypted { from_ssi: addr });
            }
            let _llc = r.get(4)?;
            let disc = r.get(3)?;
            if disc != MLE_CMCE {
                return None; // MM / SNDCP are not decoded
            }
            parse_cmce(&mut r).map(Block::Cmce)
        }
        MacType::Traffic => {
            let usage_marker = r.get(6)? as u8;
            let encrypted = r.get_bool()?;
            let speech = r.get_bits(r.remaining())?;
            Some(Block::Traffic { usage_marker, encrypted, speech })
        }
    }
}

fn parse_cmce(r: &mut BitReader) -> Option<Cmce> {
    match r.get(5)? {
        CMCE_SETUP => Some(Cmce::Setup {
            from_ssi: r.get(24)? as u32,
            to_ssi: r.get(24)? as u32,
            usage_marker: r.get(6)? as u8,
            encrypted: r.get_bool()?,
        }),
        CMCE_TX_GRANTED => Some(Cmce::TxGranted {
            from_ssi: r.get(24)? as u32,
            usage_marker: r.get(6)? as u8,
            encrypted: r.get_bool()?,
        }),
        CMCE_RELEASE => Some(Cmce::Release { usage_marker: r.get(6)? as u8 }),
        CMCE_STATUS => Some(Cmce::Status {
            from_ssi: r.get(24)? as u32,
            to_ssi: r.get(24)? as u32,
            value: r.get(16)? as u16,
        }),
        CMCE_SDS_DATA => {
            let from_ssi = r.get(24)? as u32;
            let to_ssi = r.get(24)? as u32;
            let pid = r.get(8)? as u8;
            if pid == 0x0A {
                let _lip_type = r.get(2)?;
                let lon = lip_decode(r.get(25)?, 180.0, 25);
                let lat = lip_decode(r.get(24)?, 90.0, 24);
                return Some(Cmce::Lip { from_ssi, lat, lon });
            }
            if pid == 0x82 {
                let _mtype = r.get(4)?;
                let _dr = r.get_bool()?;
                let _ref = r.get(8)?;
            }
            let coding = r.get(8)? as u8;
            let len = r.get(8)? as usize;
            let mut text = String::new();
            for _ in 0..len {
                text.push(r.get(8)? as u8 as char);
            }
            Some(Cmce::SdsText { from_ssi, to_ssi, pid, coding, text })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_sysinfo_round_trip() {
        let s = build_sync(5, 238, 1000);
        assert!(matches!(parse_block(&s), Some(Block::Sync { colour_code: 5, mcc: 238, mnc: 1000 })));
        let n = vec![Neighbour { carrier: 100, la: 7 }];
        let si = build_sysinfo(3600, 42, false, &n);
        let Some(Block::SysInfo { carrier, la, aie, neighbours }) = parse_block(&si) else {
            panic!("sysinfo");
        };
        assert_eq!((carrier, la, aie), (3600, 42, false));
        assert_eq!(neighbours, n);
    }

    #[test]
    fn cmce_sds_and_lip_parse() {
        let sds = build_resource(0, 0, &cmce_sds_text(1001, 2002, 0x82, 0x01, "QSY 2"));
        let Some(Block::Cmce(Cmce::SdsText { from_ssi, to_ssi, text, .. })) = parse_block(&sds) else {
            panic!("sds");
        };
        assert_eq!((from_ssi, to_ssi, text.as_str()), (1001, 2002, "QSY 2"));

        let lip = build_resource(0, 0, &cmce_lip(1001, 55.6761, 12.5683));
        let Some(Block::Cmce(Cmce::Lip { lat, lon, .. })) = parse_block(&lip) else {
            panic!("lip");
        };
        assert!((lat - 55.6761).abs() < 1e-3 && (lon - 12.5683).abs() < 1e-3, "lat {lat} lon {lon}");
    }

    #[test]
    fn encryption_mode_blocks_payload() {
        // A MAC-RESOURCE with a nonzero encryption-mode field is flagged, its TM-SDU never parsed.
        let enc = build_resource(1234, 1, &cmce_sds_text(1, 2, 0x02, 0x01, "secret text"));
        assert_eq!(parse_block(&enc), Some(Block::Encrypted { from_ssi: 1234 }));
    }

    #[test]
    fn call_setup_round_trip() {
        let b = build_resource(0, 0, &cmce_setup(16_000_101, 238, 3, false));
        assert!(matches!(
            parse_block(&b),
            Some(Block::Cmce(Cmce::Setup { from_ssi: 16_000_101, to_ssi: 238, usage_marker: 3, encrypted: false }))
        ));
    }
}
