//! TETRA signalling PDUs, bit-exact: SYNC and SYSINFO (EN 300 392-2 §21.4.4, D-MLE-SYNC/-SYSINFO §18),
//! ACCESS-ASSIGN (§21.4.7), MAC-RESOURCE with its address and channel allocation (§21.4.3.1, §21.5.2),
//! the LLC basic link (§22), MLE routing (§18), and the CMCE call-control and SDS PDUs (§14) with
//! SDS-TL text and LIP short location reports (TS 100 392-18-1).
//!
//! MAC field layouts ported from osmo-tetra `src/tetra_mac_pdu.c`, `src/tetra_upper_mac.c`,
//! `src/tetra_llc_pdu.c` and `src/lower_mac/tetra_lower_mac.c` (AGPL-3.0-or-later, © Harald Welte); CMCE,
//! SDS-TL and LIP layouts ported from dsd-neo `src/protocol/tetra/tetra_mle.c` (GPL-3.0-or-later) and
//! `src/core/gps/dsd_gps.c` (ISC), © the dsd-neo contributors.
//!
//! Only *unencrypted* content is read. A MAC-RESOURCE whose encryption mode is set has its TM-SDU left
//! unread ([`Resource::encrypted`]); no cipher or key routine exists anywhere in this crate.

use serde::Serialize;

/// Writes fields MSB-first into a growing bit vector.
#[derive(Default)]
pub struct BitWriter {
    pub bits: Vec<bool>,
}

impl BitWriter {
    pub fn put(&mut self, value: u64, width: usize) {
        self.bits.extend((0..width).rev().map(|i| (value >> i) & 1 == 1));
    }
    pub fn put_bool(&mut self, b: bool) {
        self.bits.push(b);
    }
}

/// Reads fields MSB-first from a bit slice; out-of-range reads return `None`.
pub struct BitReader<'a> {
    bits: &'a [bool],
    pub pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bits: &'a [bool]) -> Self {
        Self { bits, pos: 0 }
    }
    pub fn get(&mut self, width: usize) -> Option<u64> {
        let v = self.bits.get(self.pos..self.pos + width)?;
        self.pos += width;
        Some(v.iter().fold(0, |a, &b| a << 1 | b as u64))
    }
    pub fn get_bool(&mut self) -> Option<bool> {
        self.get(1).map(|v| v == 1)
    }
    pub fn remaining(&self) -> usize {
        self.bits.len().saturating_sub(self.pos)
    }
}

/// Cell / network information from SYNC + SYSINFO.
#[derive(Clone, Debug, Serialize, PartialEq, Default)]
pub struct Cell {
    pub mcc: u16,
    pub mnc: u16,
    pub colour_code: u8,
    pub la: u16,
    /// Main carrier number (SYSINFO).
    pub carrier: u16,
    /// Air-interface encryption advertised in the BS service details.
    pub aie: bool,
    /// Neighbour cells advertised in D-NWRK-BROADCAST (§18.4.1.4.1), empty until one is heard.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub neighbours: Vec<Neighbour>,
}

/// One neighbour cell from D-NWRK-BROADCAST (§18.5.17, table 18.47). A type-2 field left off air is
/// `None`, which the spec defines as "same as the serving cell". The main carrier number is kept raw
/// (like [`Cell::carrier`]); converting it to Hz needs the serving cell's band, which is not decoded.
#[derive(Clone, Debug, Serialize, PartialEq, Default)]
pub struct Neighbour {
    /// Cell identifier (serving-cell-relative, 5 bits).
    pub cell_id: u8,
    /// Main carrier number (12 bits).
    pub carrier: u16,
    /// Whether the neighbour is synchronised to the serving cell.
    pub synced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcc: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mnc: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub la: Option<u16>,
}

// ---------- SYNC (BSCH, 60 bits) ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sync {
    pub colour_code: u8,
    /// Timeslot 1..=4, frame 1..=18, multiframe 1..=60 of this burst.
    pub tn: u8,
    pub frame: u8,
    pub multiframe: u8,
    pub mcc: u16,
    pub mnc: u16,
}

pub fn build_sync(s: &Sync) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(0, 4); // system code
    w.put(s.colour_code as u64, 6);
    w.put(s.tn.saturating_sub(1) as u64, 2);
    w.put(s.frame as u64, 5);
    w.put(s.multiframe as u64, 6);
    w.put(0, 8); // sharing mode, TS reserved frames, U-plane DTX, frame 18 extension, reserved
    w.put(s.mcc as u64, 10);
    w.put(s.mnc as u64, 14);
    w.put(0, 5); // neighbour cell broadcast, cell service level, late entry
    w.bits
}

pub fn parse_sync(b: &[bool]) -> Option<Sync> {
    let mut r = BitReader::new(b);
    r.get(4)?;
    let colour_code = r.get(6)? as u8;
    let tn = r.get(2)? as u8 + 1;
    let frame = r.get(5)? as u8;
    let multiframe = r.get(6)? as u8;
    r.get(8)?;
    let mcc = r.get(10)? as u16;
    let mnc = r.get(14)? as u16;
    Some(Sync { colour_code, tn, frame, multiframe, mcc, mnc })
}

// ---------- SYSINFO (BNCH, 124 bits) ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SysInfo {
    pub carrier: u16,
    pub la: u16,
    pub aie: bool,
}

/// BS service details bit for air-interface encryption.
const SERVICE_AIE: u64 = 1 << 1;

pub fn build_sysinfo(si: &SysInfo) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(0b10, 2); // MAC broadcast
    w.put(0b00, 2); // SYSINFO
    w.put(si.carrier as u64, 12);
    w.put(4, 4); // frequency band (400 MHz)
    w.put(0, 2 + 3 + 1 + 2 + 3 + 4 + 4 + 4); // offset, duplex, reverse, CSCH, power, rxlev, access, timeout
    w.put(0, 1 + 16); // hyperframe number follows; hyperframe 0
    w.put(0, 2 + 20); // optional field: even multiframe definition
    // D-MLE-SYSINFO: location area, subscriber class, BS service details.
    w.put(si.la as u64, 14);
    w.put(0xFFFF, 16);
    w.put(if si.aie { SERVICE_AIE } else { 0 } | 1 << 5, 12);
    debug_assert_eq!(w.bits.len(), 124);
    w.bits
}

pub fn parse_sysinfo(b: &[bool]) -> Option<SysInfo> {
    let mut r = BitReader::new(b.get(..124)?);
    if r.get(4)? != 0b1000 {
        return None;
    }
    let carrier = r.get(12)? as u16;
    r.pos = 82;
    let la = r.get(14)? as u16;
    r.get(16)?;
    let services = r.get(12)?;
    Some(SysInfo { carrier, la, aie: services & SERVICE_AIE != 0 })
}

// ---------- ACCESS-ASSIGN (AACH, 14 bits) ----------

/// ACCESS-ASSIGN for a slot: with a traffic usage marker (4..=63) the downlink slot carries that
/// call's traffic, otherwise it is common control.
pub fn build_access_assign(traffic: Option<u8>) -> u16 {
    match traffic {
        Some(um) => 3 << 12 | (um as u16 & 0x3F) << 6,
        None => 0,
    }
}

/// The downlink traffic usage marker an ACCESS-ASSIGN gives its slot, if any. In frame 18 both
/// fields are access fields, so there is none.
pub fn access_assign_traffic(info: u16, frame18: bool) -> Option<u8> {
    let (header, field1) = (info >> 12 & 3, (info >> 6 & 0x3F) as u8);
    (!frame18 && header != 0 && field1 >= 4).then_some(field1)
}

// ---------- MAC-RESOURCE ----------

/// A MAC-RESOURCE: who it addresses, whether its TM-SDU is enciphered, and the TM-SDU when clear.
#[derive(Clone, Debug, PartialEq)]
pub struct Resource {
    /// PDU length in bits; `None` when it fills the rest of the block (fragment start, stolen slot).
    pub length: Option<usize>,
    pub encrypted: bool,
    pub ssi: Option<u32>,
    pub usage_marker: Option<u8>,
    /// The TM-SDU (an LLC PDU); empty when encrypted.
    pub sdu: Vec<bool>,
}

/// Builds a MAC-RESOURCE carrying the MLE PDU `cmce` (from the `cmce_*` builders) in an LLC BL-UDATA, padded with null bits to `block_len`.
/// A nonzero `encryption_mode` marks the TM-SDU as enciphered (the builder still writes it clear so the
/// receiver's refusal to read it can be tested).
pub fn build_resource(ssi: u32, usage_marker: Option<u8>, encryption_mode: u8, cmce: &[bool], block_len: usize) -> Vec<bool> {
    let mut sdu = BitWriter::default();
    sdu.put(0b0010, 4); // LLC BL-UDATA
    sdu.bits.extend_from_slice(cmce);
    let header = 16 + if usage_marker.is_some() { 30 } else { 24 } + 3;
    let total = header + sdu.bits.len();
    let octets = total.div_ceil(8);
    let mut w = BitWriter::default();
    w.put(0b00, 2);
    w.put_bool(octets * 8 != total); // fill bits
    w.put_bool(false); // position of grant
    w.put(encryption_mode as u64, 2);
    w.put_bool(false); // random access flag
    w.put(octets as u64, 6);
    match usage_marker {
        Some(um) => {
            w.put(6, 3);
            w.put(ssi as u64, 24);
            w.put(um as u64, 6);
        }
        None => {
            w.put(1, 3);
            w.put(ssi as u64, 24);
        }
    }
    w.put(0, 3); // no power control, slot granting or channel allocation
    w.bits.extend(sdu.bits);
    if octets * 8 != total {
        w.put_bool(true);
    }
    assert!(octets <= 0x3A && octets * 8 <= block_len, "PDU too long for one block (needs fragmentation)");
    w.bits.resize(block_len, false);
    w.bits
}

/// Parses the MAC-RESOURCE at the start of `b`. `None` for a null PDU or a malformed one.
pub fn parse_resource(b: &[bool]) -> Option<Resource> {
    let mut r = BitReader::new(b);
    if r.get(2)? != 0 {
        return None;
    }
    let fill = r.get_bool()?;
    r.get(1)?;
    let encrypted = r.get(2)? != 0;
    r.get(1)?;
    let length = match r.get(6)? as usize {
        li @ 1..=0x3A => Some(li * 8),
        0x3E | 0x3F => None,
        _ => return None,
    };
    let (ssi, usage_marker) = match r.get(3)? {
        0 => return None,
        1 | 3 | 4 => (Some(r.get(24)? as u32), None),
        2 => {
            r.get(10)?; // event label only
            (None, None)
        }
        6 => (Some(r.get(24)? as u32), Some(r.get(6)? as u8)),
        _ => {
            let ssi = r.get(24)? as u32;
            r.get(10)?;
            (Some(ssi), None)
        }
    };
    let mut end = length.map_or(b.len(), |l| l.min(b.len()));
    if fill {
        // Fill bits: a 1 then zeros up to the PDU's end.
        while end > r.pos && !b[end - 1] {
            end -= 1;
        }
        end = end.saturating_sub(1);
    }
    if r.get_bool()? {
        r.get(4)?; // power control
    }
    if r.get_bool()? {
        r.get(8)?; // slot granting
    }
    let chan_alloc = r.get_bool()?;
    if encrypted {
        // HARD RULE: the rest (channel allocation included) is ciphertext; it is not read.
        return Some(Resource { length, encrypted, ssi, usage_marker, sdu: Vec::new() });
    }
    if chan_alloc {
        skip_chan_alloc(&mut r)?;
    }
    let sdu = b.get(r.pos..end).unwrap_or_default().to_vec();
    Some(Resource { length, encrypted, ssi, usage_marker, sdu })
}

/// Steps over a channel allocation element (§21.5.2).
fn skip_chan_alloc(r: &mut BitReader) -> Option<()> {
    r.get(2 + 4)?; // allocation type, timeslot
    let ul_dl = r.get(2)?;
    r.get(1 + 1 + 12)?; // CLCH permission, cell change, carrier
    if r.get_bool()? {
        r.get(10)?; // extended carrier numbering
    }
    if r.get(2)? == 0 {
        r.get(2)?; // frame 18 monitoring
    }
    if ul_dl == 0 {
        r.get(2 + 3 + 3 + 3 + 3 + 3 + 4 + 5)?; // augmented channel allocation
        if r.get(2)? == 1 {
            r.get(11)?; // napping information
        }
        r.get(4)?;
        for _ in 0..2 {
            if r.get_bool()? {
                r.get(16)?;
            }
        }
        r.get(1)?;
    }
    Some(())
}

// ---------- LLC / MLE ----------

/// The TL-SDU (MLE PDU) of a basic-link LLC PDU; `None` for advanced-link PDUs (not decoded).
pub fn llc_tl_sdu(b: &[bool]) -> Option<&[bool]> {
    let t = BitReader::new(b).get(4)?;
    let header = [6, 5, 4, 5][t as usize % 4];
    let fcs = match t {
        0..=3 => 0,
        4..=7 => 32,
        _ => return None,
    };
    b.get(header..b.len().checked_sub(fcs)?)
}

/// MLE protocol discriminator of CMCE (§18.5.21, table 18.60: `010`).
const MLE_CMCE: u64 = 2;
/// MLE protocol discriminator of the MLE's own PDUs (§18.5.21: `101`).
const MLE_MLE: u64 = 5;
/// Downlink MLE PDU type of D-NWRK-BROADCAST (§18.4.1.4.1, table 18.2: `010`).
const D_NWRK_BROADCAST: u64 = 2;

// ---------- CMCE ----------

/// CMCE content of one TL-SDU. Parties are SSIs; the addressed party is the MAC-RESOURCE's SSI.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmce {
    /// D-SETUP; `encrypted` is the basic service's end-to-end encryption flag.
    Setup { call_id: u16, calling: Option<u32>, encrypted: bool },
    /// D-TX GRANTED; `encrypted` is its encryption control.
    TxGranted { call_id: u16, party: Option<u32>, encrypted: bool },
    /// D-RELEASE.
    Release { call_id: u16 },
    /// D-SDS-DATA text (PIDs 2, 9 simple; 130, 137 with SDS-TL).
    SdsText { calling: Option<u32>, pid: u8, coding: u8, text: String },
    /// D-SDS-DATA LIP short location report (PID 10).
    Lip { calling: Option<u32>, lat: f64, lon: f64 },
    /// D-STATUS pre-coded status.
    Status { calling: Option<u32>, value: u16 },
}

const D_RELEASE: u64 = 6;
const D_SETUP: u64 = 7;
const D_STATUS: u64 = 8;
const D_TX_GRANTED: u64 = 11;
const D_SDS_DATA: u64 = 15;
const PID_LIP: u8 = 10;

/// The CMCE PDU in an MLE PDU (TL-SDU), if it is one this decoder reads.
pub fn parse_mle(tl_sdu: &[bool]) -> Option<Cmce> {
    let mut r = BitReader::new(tl_sdu);
    if r.get(3)? != MLE_CMCE {
        return None; // MM, SNDCP and MLE are not decoded
    }
    match r.get(5)? {
        D_SETUP => {
            let call_id = r.get(14)? as u16;
            r.get(4 + 1 + 1)?; // call time-out, hook method, simplex/duplex
            let basic = r.get(8)?;
            r.get(2 + 1 + 4)?; // transmission grant, request permission, priority
            let mut calling = None;
            if r.get_bool()? {
                type2(&mut r, 6)?; // notification indicator
                type2(&mut r, 24)?; // temporary address
                if r.get_bool()? {
                    calling = party(&mut r)?;
                }
            }
            Some(Cmce::Setup { call_id, calling, encrypted: basic >> 4 & 1 == 1 })
        }
        D_TX_GRANTED => {
            let call_id = r.get(14)? as u16;
            r.get(2 + 1)?; // transmission grant, request permission
            let encrypted = r.get_bool()?;
            r.get(1)?;
            let mut party_ssi = None;
            if r.get_bool()? {
                type2(&mut r, 6)?;
                if r.get_bool()? {
                    party_ssi = party(&mut r)?;
                }
            }
            Some(Cmce::TxGranted { call_id, party: party_ssi, encrypted })
        }
        D_RELEASE => Some(Cmce::Release { call_id: r.get(14)? as u16 }),
        D_STATUS => {
            let calling = party(&mut r)?;
            Some(Cmce::Status { calling, value: r.get(16)? as u16 })
        }
        D_SDS_DATA => {
            let calling = party(&mut r)?;
            if r.get(2)? != 3 {
                return None; // user-defined data 1..3 (no protocol identifier)
            }
            let len = r.get(11)? as usize;
            let start = r.pos;
            let data = tl_sdu.get(start..start + len)?;
            sds_user_data(data, calling)
        }
        _ => None,
    }
}

/// A type-2 element: its P-bit, then `width` bits when present.
fn type2(r: &mut BitReader, width: usize) -> Option<Option<u64>> {
    Some(if r.get_bool()? { Some(r.get(width)?) } else { None })
}

/// A party type identifier and its address: an SSI (01) or an SSI with extension (10). `None` for a
/// reserved type, whose address length is unknown.
fn party(r: &mut BitReader) -> Option<Option<u32>> {
    match r.get(2)? {
        1 => Some(Some(r.get(24)? as u32)),
        2 => {
            let ssi = r.get(24)? as u32;
            r.get(24)?;
            Some(Some(ssi))
        }
        _ => None,
    }
}

// ---------- MLE D-NWRK-BROADCAST (neighbour cells) ----------

/// The neighbour cells in a D-NWRK-BROADCAST TL-SDU (§18.4.1.4.1, table 18.2), or `None` if the
/// TL-SDU is not one. The serving-cell re-select parameters, service level and network time are
/// read past but not kept; only the neighbour list is returned.
pub fn parse_nwrk(tl_sdu: &[bool]) -> Option<Vec<Neighbour>> {
    let mut r = BitReader::new(tl_sdu);
    if r.get(3)? != MLE_MLE || r.get(3)? != D_NWRK_BROADCAST {
        return None;
    }
    r.get(16)?; // cell re-select parameters (type 1)
    r.get(2)?; // cell service level (type 1)
    type2(&mut r, 48)?; // TETRA network time
    let count = type2(&mut r, 3)?.unwrap_or(0); // number of neighbour cells (absent: none follow)
    (0..count).map(|_| parse_neighbour(&mut r)).collect()
}

/// One neighbour cell information element (§18.5.17, table 18.47): five type-1 fields, then ten
/// type-2 fields each with its own P-bit, in order.
fn parse_neighbour(r: &mut BitReader) -> Option<Neighbour> {
    let cell_id = r.get(5)? as u8;
    r.get(2)?; // cell reselection types supported
    let synced = r.get_bool()?;
    r.get(2)?; // cell service level
    let carrier = r.get(12)? as u16;
    type2(r, 10)?; // main carrier number extension
    let mcc = type2(r, 10)?.map(|v| v as u16);
    let mnc = type2(r, 14)?.map(|v| v as u16);
    let la = type2(r, 14)?.map(|v| v as u16);
    type2(r, 3)?; // maximum MS transmit power
    type2(r, 4)?; // minimum RX access level
    type2(r, 16)?; // subscriber class
    type2(r, 12)?; // BS service details
    type2(r, 5)?; // timeshare cell and AI encryption information
    type2(r, 6)?; // TDMA frame offset
    Some(Neighbour { cell_id, carrier, synced, mcc, mnc, la })
}

/// The SDS user data of type 4: protocol identifier, the SDS-TL header for PIDs ≥ 128, then text or
/// a LIP short location report.
fn sds_user_data(data: &[bool], calling: Option<u32>) -> Option<Cmce> {
    let mut r = BitReader::new(data);
    let pid = r.get(8)? as u8;
    if pid >= 128 {
        // SDS-TL: only SDS-TRANSFER carries a message; reports and acks are not shown.
        if r.get(4)? != 0 {
            return None;
        }
        r.get(3)?; // delivery report request, service selection
        if r.get_bool()? {
            return None; // shortcut: store-and-forward addressing not read; add it when seen on air.
        }
        r.get(8)?; // message reference
    }
    match pid {
        2 | 9 | 130 | 137 => {
            let timestamp = r.get_bool()?;
            let coding = r.get(7)? as u8;
            if timestamp && pid >= 128 {
                r.get(24)?;
            }
            let text = text(&mut r, coding)?;
            Some(Cmce::SdsText { calling, pid, coding, text })
        }
        PID_LIP => {
            if r.get(2)? != 0 {
                return None; // long location reports are not decoded
            }
            r.get(2)?; // time elapsed
            let lon = lip_decode(r.get(25)?, 180.0, 25);
            let lat = lip_decode(r.get(24)?, 90.0, 24);
            Some(Cmce::Lip { calling, lat, lon })
        }
        _ => None,
    }
}

/// Text in an 8-bit coding (read as Latin-1) or UCS-2 (26).
// shortcut: the 8-bit codings other than ISO 8859-1 (1) are shown as Latin-1 and the GSM 7-bit
// alphabet (0) is not decoded; add their tables when messages in them turn up.
fn text(r: &mut BitReader, coding: u8) -> Option<String> {
    match coding {
        1..=25 | 27 => Some((0..r.remaining() / 8).filter_map(|_| r.get(8)).map(|b| b as u8 as char).collect()),
        26 => char::decode_utf16((0..r.remaining() / 16).filter_map(|_| r.get(16).map(|u| u as u16)))
            .collect::<Result<String, _>>()
            .ok(),
        _ => None,
    }
}

fn lip_encode(deg: f64, full: f64, bits: usize) -> u64 {
    let q = (deg / full * (1u64 << (bits - 1)) as f64).round() as i64;
    (q as u64) & ((1u64 << bits) - 1)
}

/// A two's-complement fraction of ±`full` degrees.
fn lip_decode(raw: u64, full: f64, bits: usize) -> f64 {
    let sign = 1u64 << (bits - 1);
    let signed = if raw & sign != 0 { raw as i64 - (1i64 << bits) } else { raw as i64 };
    signed as f64 / sign as f64 * full
}

// ---------- CMCE builders (the synthetic transmitter) ----------

fn put_party(w: &mut BitWriter, ssi: u32) {
    w.put(1, 2);
    w.put(ssi as u64, 24);
}

/// A type-2 element on transmit: the P-bit, then `width` bits when `value` is `Some`.
fn put_type2(w: &mut BitWriter, value: Option<u64>, width: usize) {
    match value {
        Some(v) => {
            w.put_bool(true);
            w.put(v, width);
        }
        None => w.put_bool(false),
    }
}

/// Builds a D-NWRK-BROADCAST TL-SDU advertising `cells` (§18.4.1.4.1 / §18.5.17). Serving-cell
/// parameters and network time are sent empty; each neighbour carries its type-1 fields and its
/// optional MCC/MNC/LA, the other type-2 fields absent.
pub fn nwrk_broadcast(cells: &[Neighbour]) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MLE_MLE, 3);
    w.put(D_NWRK_BROADCAST, 3);
    w.put(0, 16); // cell re-select parameters
    w.put(0, 2); // cell service level
    w.put_bool(false); // no TETRA network time
    put_type2(&mut w, Some(cells.len() as u64), 3); // number of neighbour cells
    for c in cells {
        w.put(c.cell_id as u64, 5);
        w.put(0, 2); // cell reselection types supported
        w.put_bool(c.synced);
        w.put(0, 2); // cell service level
        w.put(c.carrier as u64, 12);
        put_type2(&mut w, None, 10); // main carrier number extension
        put_type2(&mut w, c.mcc.map(u64::from), 10);
        put_type2(&mut w, c.mnc.map(u64::from), 14);
        put_type2(&mut w, c.la.map(u64::from), 14);
        for width in [3, 4, 16, 12, 5, 6] {
            put_type2(&mut w, None, width); // power, access, subclass, BS details, timeshare/AIE, TDMA offset
        }
    }
    w.bits
}

pub fn cmce_setup(call_id: u16, calling: u32, encrypted: bool) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MLE_CMCE, 3);
    w.put(D_SETUP, 5);
    w.put(call_id as u64, 14);
    w.put(0, 4 + 1 + 1);
    // Basic service: speech (000), encryption flag, point-to-multipoint (01), TCH/S (00).
    w.put((encrypted as u64) << 4 | 1 << 2, 8);
    w.put(0, 2 + 1 + 4);
    w.put_bool(true); // O-bit
    w.put(0, 2); // no notification indicator, no temporary address
    w.put_bool(true);
    put_party(&mut w, calling);
    w.put_bool(false); // no type-3 elements
    w.bits
}

pub fn cmce_tx_granted(call_id: u16, party: u32, encrypted: bool) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MLE_CMCE, 3);
    w.put(D_TX_GRANTED, 5);
    w.put(call_id as u64, 14);
    w.put(0, 3);
    w.put_bool(encrypted);
    w.put(0, 1);
    w.put_bool(true);
    w.put(0, 1);
    w.put_bool(true);
    put_party(&mut w, party);
    w.put_bool(false);
    w.bits
}

pub fn cmce_release(call_id: u16) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MLE_CMCE, 3);
    w.put(D_RELEASE, 5);
    w.put(call_id as u64, 14);
    w.put(0, 5); // disconnect cause
    w.put_bool(false);
    w.bits
}

fn sds_data(calling: u32, user_data: &[bool]) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MLE_CMCE, 3);
    w.put(D_SDS_DATA, 5);
    put_party(&mut w, calling);
    w.put(3, 2);
    w.put(user_data.len() as u64, 11);
    w.bits.extend_from_slice(user_data);
    w.put_bool(false);
    w.bits
}

/// An SDS text in coding `coding` (1 = Latin-1); PIDs ≥ 128 get an SDS-TL SDS-TRANSFER header.
pub fn cmce_sds_text(calling: u32, pid: u8, coding: u8, text: &str) -> Vec<bool> {
    let mut u = BitWriter::default();
    u.put(pid as u64, 8);
    if pid >= 128 {
        u.put(0, 4 + 3 + 1 + 8); // SDS-TRANSFER, no report, no store-and-forward, reference 0
    }
    u.put_bool(false); // no time stamp
    u.put(coding as u64, 7);
    for c in text.chars() {
        u.put(c as u64 & 0xFF, 8);
    }
    sds_data(calling, &u.bits)
}

/// A LIP short location report (76 bits).
pub fn cmce_lip(calling: u32, lat: f64, lon: f64) -> Vec<bool> {
    let mut u = BitWriter::default();
    u.put(PID_LIP as u64, 8);
    u.put(0, 2 + 2); // short report, time elapsed < 5 s
    u.put(lip_encode(lon, 180.0, 25), 25);
    u.put(lip_encode(lat, 90.0, 24), 24);
    u.put(2, 3); // position error < 20 m
    u.put(0, 7 + 4 + 1 + 8); // velocity, direction, reason for sending
    sds_data(calling, &u.bits)
}

pub fn cmce_status(calling: u32, value: u16) -> Vec<bool> {
    let mut w = BitWriter::default();
    w.put(MLE_CMCE, 3);
    w.put(D_STATUS, 5);
    put_party(&mut w, calling);
    w.put(value as u64, 16);
    w.put_bool(false);
    w.bits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmce_of(block: &[bool]) -> Option<Cmce> {
        parse_mle(llc_tl_sdu(&parse_resource(block)?.sdu)?)
    }

    #[test]
    fn sync_sysinfo_round_trip() {
        let s = Sync { colour_code: 44, tn: 1, frame: 18, multiframe: 7, mcc: 250, mnc: 13 };
        let b = build_sync(&s);
        assert_eq!(b.len(), 60);
        assert_eq!(parse_sync(&b), Some(s));
        let si = SysInfo { carrier: 3600, la: 42, aie: true };
        assert_eq!(parse_sysinfo(&build_sysinfo(&si)), Some(si));
    }

    #[test]
    fn access_assign_marks_traffic() {
        assert_eq!(access_assign_traffic(build_access_assign(Some(6)), false), Some(6));
        assert_eq!(access_assign_traffic(build_access_assign(Some(6)), true), None);
        assert_eq!(access_assign_traffic(build_access_assign(None), false), None);
    }

    #[test]
    fn nwrk_broadcast_round_trips() {
        let cells = vec![
            Neighbour { cell_id: 1, carrier: 3600, synced: true, mcc: Some(250), mnc: Some(13), la: Some(42) },
            Neighbour { cell_id: 7, carrier: 120, synced: false, mcc: None, mnc: None, la: None },
        ];
        // Carried in a MAC-RESOURCE, as on air; a non-D-NWRK TL-SDU is ignored.
        let block = build_resource(0, None, 0, &nwrk_broadcast(&cells), 268);
        let res = parse_resource(&block).unwrap();
        let sdu = llc_tl_sdu(&res.sdu).unwrap();
        assert_eq!(parse_nwrk(sdu), Some(cells));
        assert_eq!(parse_nwrk(&cmce_release(5)), None);
    }

    #[test]
    fn cmce_round_trips() {
        let sds = build_resource(2002, None, 0, &cmce_sds_text(1001, 130, 1, "QSY 2"), 268);
        let r = parse_resource(&sds).unwrap();
        assert_eq!((r.ssi, r.encrypted), (Some(2002), false));
        assert_eq!(
            cmce_of(&sds),
            Some(Cmce::SdsText { calling: Some(1001), pid: 130, coding: 1, text: "QSY 2".into() })
        );
        let Some(Cmce::Lip { lat, lon, .. }) = cmce_of(&build_resource(0, None, 0, &cmce_lip(1001, 55.6761, 12.5683), 268))
        else {
            panic!("lip");
        };
        assert!((lat - 55.6761).abs() < 1e-3 && (lon - 12.5683).abs() < 1e-3, "lat {lat} lon {lon}");
        let setup = build_resource(238, Some(6), 0, &cmce_setup(77, 16_000_101, true), 268);
        assert_eq!(parse_resource(&setup).unwrap().usage_marker, Some(6));
        assert_eq!(cmce_of(&setup), Some(Cmce::Setup { call_id: 77, calling: Some(16_000_101), encrypted: true }));
        let grant = build_resource(238, None, 0, &cmce_tx_granted(77, 5, false), 124);
        assert_eq!(cmce_of(&grant), Some(Cmce::TxGranted { call_id: 77, party: Some(5), encrypted: false }));
        assert_eq!(cmce_of(&build_resource(1, None, 0, &cmce_release(77), 124)), Some(Cmce::Release { call_id: 77 }));
        assert_eq!(
            cmce_of(&build_resource(1, None, 0, &cmce_status(9, 0x8002), 124)),
            Some(Cmce::Status { calling: Some(9), value: 0x8002 })
        );
    }

    /// A MAC-RESOURCE with a nonzero encryption mode is flagged and its TM-SDU never read.
    #[test]
    fn encryption_mode_blocks_payload() {
        let r = parse_resource(&build_resource(1234, Some(5), 1, &cmce_sds_text(1, 2, 1, "secret"), 268)).unwrap();
        assert!(r.encrypted && r.sdu.is_empty());
        assert_eq!((r.ssi, r.usage_marker), (Some(1234), Some(5)));
    }
}
