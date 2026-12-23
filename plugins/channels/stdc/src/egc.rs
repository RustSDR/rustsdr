//! EGC (Enhanced Group Call) broadcast parsing: the 0xB1/0xB2 double-header packets only
//! (spec §5). SafetyNET and FleetNET are open maritime-safety / commercial broadcasts addressed
//! to areas and groups — never to one vessel.
//!
//! HARD BOUNDARY (spec Scope): only EGC broadcast is surfaced. Addressed / private LES
//! store-and-forward traffic (0xA3 poll, 0xAA message, 0xA8 confirmation, login/ack/distress-ack)
//! is walked for correct framing but NEVER decoded into content, and no individual-vessel
//! position or identity is ever produced.

use serde::{Deserialize, Serialize};

/// A decoded EGC broadcast, as surfaced to the user.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Egc {
    /// Service / message type, human-readable (spec §5.1).
    pub service: String,
    pub service_code: u8,
    /// UI category: sar, nav_warning, met_warning, coastal, navarea, fleetnet, chart, system.
    pub category: String,
    /// Routine, Safety, Urgency, Distress (spec §5, priority bits).
    pub priority: String,
    pub priority_num: u8,
    /// 16-bit message id / sequence (spec §5, offset +4..+5).
    pub message_id: u16,
    /// NAVAREA / METAREA number (1–21) when the service carries one, else null.
    pub navarea: Option<u8>,
    /// Raw address bytes (hex).
    pub address_hex: String,
    /// The circle or rectangle a SafetyNET area broadcast is addressed to (spec §5.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Area>,
    /// IA5 (7-bit) broadcast text, or a hex dump when the payload is marked/looks binary.
    pub text: String,
    /// True when the text was presented as a hex dump (binary payload).
    pub binary: bool,
    /// True when the rest of the message never arrived (a B1 whose continuation is missing, or a
    /// multiframe packet that timed out, spec §4.1.3), so the text is only the part received.
    #[serde(default)]
    pub truncated: bool,
}

/// The geographic area of a circular or rectangular SafetyNET broadcast: an area, never a vessel.
/// Layout from spec §5.2 (the reference decoder's, after the C2 byte at A[0]).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Area {
    /// Centre (circle) or south-west corner (rectangle), whole degrees, south and west negative.
    pub lat: f64,
    pub lon: f64,
    /// Circle radius, nautical miles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_nm: Option<u16>,
    /// Rectangle extent north and east. The reference reads nautical miles, the SafetyNET manual
    /// degrees; which one is not checked on air yet, so it is shown as a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extent: Option<[u8; 2]>,
}

/// The area of a circle (0x14, 0x24, 0x44) or rectangle (0x04, 0x34) service; `None` for others
/// and for impossible positions.
fn area(code: u8, address: &[u8]) -> Option<Area> {
    let circle = matches!(code, 0x14 | 0x24 | 0x44);
    if !circle && !matches!(code, 0x04 | 0x34) {
        return None;
    }
    let &[_, a, b, c, d, ..] = address else { return None };
    let lat = (a & 0x7F) as f64 * if a & 0x80 != 0 { -1.0 } else { 1.0 };
    let lon = b as f64 * if c & 0x80 != 0 { -1.0 } else { 1.0 };
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    Some(Area {
        lat,
        lon,
        radius_nm: circle.then_some(((c & 0x7F) as u16) << 8 | d as u16),
        extent: (!circle).then_some([c & 0x7F, d]),
    })
}

/// Service code → (name, address byte count, UI category). Spec §5.1.
fn service(code: u8) -> (&'static str, usize, &'static str) {
    match code {
        0x00 => ("System — all-ships general call", 3, "system"),
        0x02 => ("FleetNET group call", 5, "fleetnet"),
        0x04 => ("SafetyNET navigational warning (rectangular)", 7, "nav_warning"),
        0x11 => ("Inmarsat system message", 4, "system"),
        0x13 => ("SafetyNET coastal warning", 6, "coastal"),
        0x14 => ("SafetyNET shore-to-ship distress (circular)", 7, "sar"),
        0x23 => ("EGC system message", 6, "system"),
        0x24 => ("SafetyNET warning (circular)", 7, "nav_warning"),
        0x31 => ("SafetyNET NAVAREA/METAREA warning", 4, "navarea"),
        0x33 => ("System — download group identity", 6, "system"),
        0x34 => ("SafetyNET SAR (rectangular)", 7, "sar"),
        0x44 => ("SafetyNET SAR (circular)", 7, "sar"),
        0x72 => ("FleetNET chart correction service", 5, "chart"),
        0x73 => ("SafetyNET chart correction (fixed areas)", 6, "chart"),
        _ => ("Unknown EGC service", 3, "system"),
    }
}

fn priority(num: u8) -> &'static str {
    match num {
        0 => "Routine",
        1 => "Safety",
        2 => "Urgency",
        _ => "Distress",
    }
}

/// The EGC header fields split out of a 0xB1/0xB2 packet body (descriptor at body[0]).
pub struct Header {
    pub service_code: u8,
    pub priority_num: u8,
    pub continuation: bool,
    pub message_id: u16,
    pub packet_number: u8,
    pub ia5: bool,
    pub address: Vec<u8>,
    pub text_bytes: Vec<u8>,
}

/// Parse a 0xB1/0xB2 medium packet (spec §5). Returns None if the body is too short for its fields.
pub fn parse_header(body: &[u8]) -> Option<Header> {
    // body = [desc, length, service, flags, id_hi, id_lo, pkt_no, present, address..., text...]
    if body.len() < 8 {
        return None;
    }
    let service_code = body[2];
    let (_, addr_len, _) = service(service_code);
    let flags = body[3];
    let priority_num = (flags >> 5) & 0b11;
    let continuation = (flags >> 7) & 1 == 1;
    let message_id = ((body[4] as u16) << 8) | body[5] as u16;
    let packet_number = body[6];
    let ia5 = body[7] == 0; // 0 = IA5 text
    let addr_start = 8;
    let addr_end = addr_start + addr_len;
    // The last two bytes are the packet check value (spec §4), not text.
    if addr_end + 2 > body.len() {
        return None;
    }
    let address = body[addr_start..addr_end].to_vec();
    let text_bytes = body[addr_end..body.len() - 2].to_vec();
    Some(Header {
        service_code,
        priority_num,
        continuation,
        message_id,
        packet_number,
        ia5,
        address,
        text_bytes,
    })
}

/// NAVAREA number from the address, for the area services that carry one (spec §5.2). A[0] is not
/// interpreted; A[1] is the NAVAREA/METAREA number (1–21).
fn navarea(code: u8, address: &[u8]) -> Option<u8> {
    if matches!(code, 0x13 | 0x31) {
        let n = address.get(1).copied().unwrap_or(0);
        (1..=21).contains(&n).then_some(n)
    } else {
        None
    }
}

/// Decode IA5 text (spec §5.3): mask each byte with 0x7F. If the payload is marked binary, or
/// control characters outside the printable/newline set appear, present a hex dump instead.
fn decode_text(ia5: bool, bytes: &[u8]) -> (String, bool) {
    let printable = |b: u8| b == b'\n' || b == b'\r' || (0x20..=0x7E).contains(&b);
    let looks_binary = !ia5
        || bytes
            .iter()
            .filter(|&&b| !printable(b & 0x7F))
            .count()
            * 5
            > bytes.len(); // >20% non-printable → treat as binary
    if looks_binary {
        let hex = bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
        (hex, true)
    } else {
        let s: String = bytes
            .iter()
            .map(|&b| (b & 0x7F) as char)
            .filter(|&c| c != '\0')
            .collect();
        // Normalise CR/LF and trim trailing padding/whitespace.
        (s.replace("\r\n", "\n").replace('\r', "\n").trim_end().to_string(), false)
    }
}

/// Build the user-visible EGC from one or more joined headers (part 1 + part 2, text concatenated).
pub fn build(first: &Header, text_bytes: &[u8]) -> Egc {
    let (name, _, category) = service(first.service_code);
    let (text, binary) = decode_text(first.ia5, text_bytes);
    Egc {
        service: name.to_string(),
        service_code: first.service_code,
        category: category.to_string(),
        priority: priority(first.priority_num).to_string(),
        priority_num: first.priority_num,
        message_id: first.message_id,
        navarea: navarea(first.service_code, &first.address),
        address_hex: first.address.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "),
        area: area(first.service_code, &first.address),
        text,
        binary,
        truncated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    #[test]
    fn parses_egc_header_and_ia5_text() {
        // SafetyNET NAVAREA warning (0x31, 4 address bytes), Safety priority, NAVAREA I.
        let body = synth::egc_packet(
            0xB1,
            0x31,
            1,     // priority Safety
            false, // not a continuation
            0x1234,
            1,
            &[0x00, 0x01, 0x00, 0x00], // address: NAVAREA 1
            b"TEST NAVAREA WARNING 001",
            true,
        );
        let h = parse_header(&body).unwrap();
        assert_eq!(h.service_code, 0x31);
        assert_eq!(h.priority_num, 1);
        assert_eq!(h.message_id, 0x1234);
        assert_eq!(h.address.len(), 4);
        let egc = build(&h, &h.text_bytes);
        assert_eq!(egc.priority, "Safety");
        assert_eq!(egc.category, "navarea");
        assert_eq!(egc.navarea, Some(1));
        assert_eq!(egc.text, "TEST NAVAREA WARNING 001");
        assert!(!egc.binary);
    }

    #[test]
    fn distress_priority_and_sar_category() {
        let body = synth::egc_packet(
            0xB1, 0x34, 3, false, 7, 1, &[0; 7], b"MAYDEX RELAY", true,
        );
        let h = parse_header(&body).unwrap();
        let egc = build(&h, &h.text_bytes);
        assert_eq!(egc.priority, "Distress");
        assert_eq!(egc.priority_num, 3);
        assert_eq!(egc.category, "sar");
        assert_eq!(egc.area, Some(Area { lat: 0.0, lon: 0.0, radius_nm: None, extent: Some([0, 0]) }));
    }

    #[test]
    fn area_addresses() {
        let egc = |code, addr: &[u8]| {
            let h = parse_header(&synth::egc_packet(0xB1, code, 1, false, 1, 1, addr, b"X", true)).unwrap();
            build(&h, &h.text_bytes)
        };
        // The manual's circle 56N 034W, 35 nm: west flag on the radius byte.
        let c = egc(0x24, &[0x24, 56, 34, 0x80, 35, 0, 0]).area.unwrap();
        assert_eq!((c.lat, c.lon, c.radius_nm, c.extent), (56.0, -34.0, Some(35), None));
        // Rectangle with its SW corner 60N 010W and extent 30 × 25; south and east.
        let r = egc(0x04, &[0x04, 60, 10, 0x80 | 30, 25, 0, 0]).area.unwrap();
        assert_eq!((r.lat, r.lon, r.extent), (60.0, -10.0, Some([30, 25])));
        let r = egc(0x34, &[0x34, 0x80 | 33, 151, 2, 3, 0, 0]).area.unwrap();
        assert_eq!((r.lat, r.lon), (-33.0, 151.0));
        // Not an area service, or a position off the globe.
        assert_eq!(egc(0x31, &[0, 1, 0, 0]).area, None);
        assert_eq!(egc(0x24, &[0x24, 95, 10, 0, 5, 0, 0]).area, None);
        assert_eq!(egc(0x24, &[0x24, 10, 200, 0, 5, 0, 0]).area, None);
    }

    #[test]
    fn ia5_high_bit_is_masked() {
        // IA5 text with the 8th bit set on air must decode to clean ASCII.
        let raw: Vec<u8> = b"HELLO".iter().map(|&c| c | 0x80).collect();
        let body = synth::egc_packet(0xB1, 0x02, 0, false, 1, 1, &[0; 5], &raw, true);
        let h = parse_header(&body).unwrap();
        let egc = build(&h, &h.text_bytes);
        assert_eq!(egc.text, "HELLO");
    }

    #[test]
    fn binary_payload_becomes_hex() {
        let body = synth::egc_packet(
            0xB1, 0x02, 0, false, 1, 1, &[0; 5], &[0x01, 0x02, 0x7F, 0x03], false,
        );
        let h = parse_header(&body).unwrap();
        let egc = build(&h, &h.text_bytes);
        assert!(egc.binary);
        assert!(egc.text.contains("01 02"));
    }
}
