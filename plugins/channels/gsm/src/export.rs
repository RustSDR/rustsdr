//! GSMTAP + libpcap framing for the export sink. Pure byte-layout code written from the spec
//! (`docs/specs/gsm.md` §4–§6): the GSMTAP v2 header, the classic libpcap global/record headers,
//! the two link-type modes, and the synthetic Ethernet/IPv4/UDP wrapper for mode B. No external
//! code was read for the wire layout — libosmocore `gsmtap.h` is a documented wire format and the
//! field table in the spec is implemented directly.
//!
//! Privacy boundary (spec §0): only broadcast channels are exportable. [`exportable`] rejects any
//! paging (PCH) frame, so a PCH payload can never reach a pcap or the loopback.

use std::io::{self, Write};

/// `LINKTYPE_GSMTAP_UM` (tcpdump.org/linktypes.html): mode A, one bare GSMTAP packet per record.
pub const LINKTYPE_GSMTAP_UM: u32 = 217;
/// `LINKTYPE_ETHERNET`: mode B, a synthetic Eth/IP/UDP frame per record so mixed decoders share one file.
pub const LINKTYPE_ETHERNET: u32 = 1;
/// Wireshark auto-dissects UDP/4729 as gsmtap.
pub const GSMTAP_UDP_PORT: u16 = 4729;

/// GSMTAP channel (`sub_type`) values used on the broadcast path (spec §4.2).
pub const CHANNEL_BCCH: u8 = 0x01;
pub const CHANNEL_CCCH: u8 = 0x02;
/// Paging: present only so [`exportable`] can refuse it. Never produced by this crate.
pub const CHANNEL_PCH: u8 = 0x05;
/// ORed into a channel for SACCH; dedicated, never broadcast.
pub const CHANNEL_SACCH_FLAG: u8 = 0x80;

/// Mode-B UDP ports for the non-GSM decoders (a RustSDR convention, not a standard; spec §6.3).
// shortcut: stock Wireshark shows these as raw UDP data; a Decode-As mapping or Lua dissector is
// needed to pretty-print them. Upgrade when users ask for native dissection.
pub const PORT_ADSB: u16 = 30003;
pub const PORT_AIS: u16 = 20_400;
pub const PORT_POCSAG: u16 = 20_401;
pub const PORT_OTHER: u16 = 20_499;

/// Which of the two pcap framings to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `LINKTYPE_GSMTAP_UM` (217): bare GSMTAP packets; GSM only.
    GsmtapUm,
    /// `LINKTYPE_ETHERNET` (1): Eth/IP/UDP-wrapped; GSM (UDP/4729) plus other decoders.
    EthernetMixed,
}

impl Mode {
    pub fn link_type(self) -> u32 {
        match self {
            Mode::GsmtapUm => LINKTYPE_GSMTAP_UM,
            Mode::EthernetMixed => LINKTYPE_ETHERNET,
        }
    }
}

/// A GSMTAP v2 header (spec §4.1). 16 bytes, network byte order.
#[derive(Clone, Copy, Debug)]
pub struct Gsmtap {
    pub arfcn: u16,
    pub uplink: bool,
    pub pcs: bool,
    pub timeslot: u8,
    pub frame_number: u32,
    pub signal_dbm: i8,
    pub snr_db: i8,
    /// Logical channel, a `CHANNEL_*` value.
    pub sub_type: u8,
}

impl Gsmtap {
    /// A downlink BCCH header for ARFCN `arfcn` on timeslot 0.
    pub fn bcch(arfcn: u16, frame_number: u32, signal_dbm: i8, snr_db: i8) -> Self {
        Self { arfcn, uplink: false, pcs: false, timeslot: 0, frame_number, signal_dbm, snr_db, sub_type: CHANNEL_BCCH }
    }

    /// The 16 header bytes, big-endian (spec §4.1 field table).
    pub fn header(&self) -> [u8; 16] {
        let arfcn = (self.arfcn & 0x3FFF) | if self.pcs { 1 << 15 } else { 0 } | if self.uplink { 1 << 14 } else { 0 };
        let mut h = [0u8; 16];
        h[0] = 0x02; // version
        h[1] = 0x04; // hdr_len, 4 x 32-bit words = 16 bytes
        h[2] = 0x01; // GSMTAP_TYPE_UM
        h[3] = self.timeslot;
        h[4..6].copy_from_slice(&arfcn.to_be_bytes());
        h[6] = self.signal_dbm as u8;
        h[7] = self.snr_db as u8;
        h[8..12].copy_from_slice(&self.frame_number.to_be_bytes());
        h[12] = self.sub_type;
        // h[13] antenna_nr, h[14] sub_slot, h[15] res all 0
        h
    }

    /// The full GSMTAP packet: header followed by the L3 payload.
    pub fn packet(&self, payload: &[u8]) -> Vec<u8> {
        let mut v = self.header().to_vec();
        v.extend_from_slice(payload);
        v
    }
}

/// Whether a GSMTAP channel may be exported (spec §0.5): broadcast only, never paging or dedicated.
pub fn exportable(sub_type: u8) -> bool {
    sub_type & CHANNEL_SACCH_FLAG == 0 && matches!(sub_type, CHANNEL_BCCH | CHANNEL_CCCH)
}

/// One frame to write: a GSM broadcast message, or another decoder's bytes (mode B only).
pub enum Frame {
    /// A GSMTAP broadcast frame; `l3` is the 23-octet SI message.
    Gsm { tap: Gsmtap, l3: Vec<u8> },
    /// Any other decoder's frame, wrapped to `port` in mode B (dropped in mode A).
    Other { port: u16, bytes: Vec<u8> },
}

/// Classic libpcap global header, 24 bytes (spec §5.1), little-endian; the magic tells the reader.
pub fn pcap_global_header(link_type: u32, snaplen: u32, nanos: bool) -> [u8; 24] {
    let magic: u32 = if nanos { 0xa1b2_3c4d } else { 0xa1b2_c3d4 };
    let mut h = [0u8; 24];
    h[0..4].copy_from_slice(&magic.to_le_bytes());
    h[4..6].copy_from_slice(&2u16.to_le_bytes()); // version_major
    h[6..8].copy_from_slice(&4u16.to_le_bytes()); // version_minor
    // thiszone (i32) = 0, sigfigs (u32) = 0
    h[16..20].copy_from_slice(&snaplen.to_le_bytes());
    h[20..24].copy_from_slice(&link_type.to_le_bytes());
    h
}

/// libpcap record header, 16 bytes (spec §5.2), little-endian.
fn pcap_record_header(ts: f64, incl: u32, orig: u32, nanos: bool) -> [u8; 16] {
    let secs = ts.max(0.0).floor() as u32;
    let frac = ((ts - secs as f64) * if nanos { 1e9 } else { 1e6 }) as u32;
    let mut h = [0u8; 16];
    h[0..4].copy_from_slice(&secs.to_le_bytes());
    h[4..8].copy_from_slice(&frac.to_le_bytes());
    h[8..12].copy_from_slice(&incl.to_le_bytes());
    h[12..16].copy_from_slice(&orig.to_le_bytes());
    h
}

/// One's-complement IPv4 header checksum (RFC 1071).
fn ip_checksum(header: &[u8]) -> u16 {
    let mut sum = 0u32;
    for w in header.chunks(2) {
        sum += u16::from_be_bytes([w[0], *w.get(1).unwrap_or(&0)]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Synthetic Ethernet(14) + IPv4(20) + UDP(8) + payload, 127.0.0.1 → 127.0.0.1 (spec §5.3 mode B).
pub fn eth_ip_udp(src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
    let mac = [0x02, 0, 0, 0, 0, 0];
    let mut f = Vec::with_capacity(42 + payload.len());
    // Ethernet II
    f.extend_from_slice(&mac); // dst
    f.extend_from_slice(&mac); // src
    f.extend_from_slice(&0x0800u16.to_be_bytes()); // IPv4

    let total_len = (20 + 8 + payload.len()) as u16;
    let mut ip = [0u8; 20];
    ip[0] = 0x45; // IPv4, IHL 5
    ip[2..4].copy_from_slice(&total_len.to_be_bytes());
    ip[6..8].copy_from_slice(&0x4000u16.to_be_bytes()); // Don't Fragment
    ip[8] = 64; // TTL
    ip[9] = 17; // UDP
    ip[12..16].copy_from_slice(&[127, 0, 0, 1]); // src
    ip[16..20].copy_from_slice(&[127, 0, 0, 1]); // dst
    let csum = ip_checksum(&ip);
    ip[10..12].copy_from_slice(&csum.to_be_bytes());
    f.extend_from_slice(&ip);

    f.extend_from_slice(&src_port.to_be_bytes());
    f.extend_from_slice(&dst_port.to_be_bytes());
    f.extend_from_slice(&(8 + payload.len() as u16).to_be_bytes());
    f.extend_from_slice(&0u16.to_be_bytes()); // UDP checksum 0 (allowed for IPv4)
    f.extend_from_slice(payload);
    f
}

/// Fixed source port for the synthetic frames (arbitrary, a RustSDR convention).
const SRC_PORT: u16 = 2427;
/// Default snaplen (spec §5.1 example).
pub const SNAPLEN: u32 = 262_144;

/// Writes a classic pcap to `w`: a global header, then one record per exportable frame.
///
/// `frames` are `(timestamp_s, frame)`. In mode A only GSM frames are written (one link-type per
/// classic pcap); other frames are skipped. Paging frames are refused by [`exportable`] everywhere.
/// Returns the number of records written.
pub fn write_pcap<W: Write>(w: &mut W, mode: Mode, nanos: bool, frames: &[(f64, Frame)]) -> io::Result<usize> {
    w.write_all(&pcap_global_header(mode.link_type(), SNAPLEN, nanos))?;
    let mut n = 0;
    for (ts, frame) in frames {
        let Some(body) = record_body(mode, frame) else { continue };
        let len = body.len() as u32;
        w.write_all(&pcap_record_header(*ts, len.min(SNAPLEN), len, nanos))?;
        w.write_all(&body[..body.len().min(SNAPLEN as usize)])?;
        n += 1;
    }
    Ok(n)
}

/// The record body for one frame in one mode, or `None` if it is not exportable in that mode.
fn record_body(mode: Mode, frame: &Frame) -> Option<Vec<u8>> {
    match (mode, frame) {
        (_, Frame::Gsm { tap, .. }) if !exportable(tap.sub_type) => None,
        (Mode::GsmtapUm, Frame::Gsm { tap, l3 }) => Some(tap.packet(l3)),
        (Mode::EthernetMixed, Frame::Gsm { tap, l3 }) => Some(eth_ip_udp(SRC_PORT, GSMTAP_UDP_PORT, &tap.packet(l3))),
        (Mode::GsmtapUm, Frame::Other { .. }) => None, // one link-type per classic pcap
        (Mode::EthernetMixed, Frame::Other { port, bytes }) => Some(eth_ip_udp(SRC_PORT, *port, bytes)),
    }
}

/// The whole pcap as bytes (used by the UI to write a file or hand to a test).
pub fn pcap_bytes(mode: Mode, nanos: bool, frames: &[(f64, Frame)]) -> Vec<u8> {
    let mut v = Vec::new();
    let _ = write_pcap(&mut v, mode, nanos, frames);
    v
}

/// Live GSMTAP: send one datagram per broadcast frame to a loopback listener (Wireshark on
/// `gsmtap`). Non-GSM and paging frames are not sent. Native only (no UDP in the browser).
#[cfg(not(target_arch = "wasm32"))]
pub fn send_loopback(sock: &std::net::UdpSocket, frame: &Frame) -> io::Result<()> {
    if let Frame::Gsm { tap, l3 } = frame
        && exportable(tap.sub_type)
    {
        sock.send(&tap.packet(l3))?;
    }
    Ok(())
}

/// A UDP socket connected to 127.0.0.1:4729 for [`send_loopback`].
#[cfg(not(target_arch = "wasm32"))]
pub fn loopback_socket() -> io::Result<std::net::UdpSocket> {
    let sock = std::net::UdpSocket::bind("127.0.0.1:0")?;
    sock.connect(("127.0.0.1", GSMTAP_UDP_PORT))?;
    Ok(sock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gsmtap_header_bytes_match_spec() {
        // ARFCN 871 downlink, TS 0, FN 0x0012_3456, −61 dBm, 9 dB SNR, BCCH.
        let tap = Gsmtap { arfcn: 871, uplink: false, pcs: false, timeslot: 0, frame_number: 0x0012_3456, signal_dbm: -61, snr_db: 9, sub_type: CHANNEL_BCCH };
        let h = tap.header();
        assert_eq!(h[0], 0x02, "version");
        assert_eq!(h[1], 0x04, "hdr_len");
        assert_eq!(h[2], 0x01, "GSMTAP_TYPE_UM");
        assert_eq!(h[3], 0x00, "timeslot");
        assert_eq!(&h[4..6], &871u16.to_be_bytes(), "arfcn, flags clear");
        assert_eq!(h[6] as i8, -61);
        assert_eq!(h[7] as i8, 9);
        assert_eq!(&h[8..12], &0x0012_3456u32.to_be_bytes());
        assert_eq!(h[12], CHANNEL_BCCH);
        assert_eq!(&h[13..16], &[0, 0, 0], "antenna, sub_slot, res");
        // PCS + uplink flags set the two top bits.
        let up = Gsmtap { pcs: true, uplink: true, arfcn: 512, ..tap };
        assert_eq!(u16::from_be_bytes([up.header()[4], up.header()[5]]), (1 << 15) | (1 << 14) | 512);
    }

    #[test]
    fn pcap_global_header_bytes() {
        let g = pcap_global_header(LINKTYPE_GSMTAP_UM, SNAPLEN, false);
        assert_eq!(&g[0..4], &0xa1b2_c3d4u32.to_le_bytes(), "µs magic");
        assert_eq!(&g[4..6], &2u16.to_le_bytes());
        assert_eq!(&g[6..8], &4u16.to_le_bytes());
        assert_eq!(&g[8..12], &[0; 4], "thiszone");
        assert_eq!(&g[12..16], &[0; 4], "sigfigs");
        assert_eq!(&g[16..20], &SNAPLEN.to_le_bytes());
        assert_eq!(&g[20..24], &217u32.to_le_bytes(), "GSMTAP-UM link type");
        // Nanosecond magic and Ethernet link type.
        let n = pcap_global_header(LINKTYPE_ETHERNET, 100, true);
        assert_eq!(&n[0..4], &0xa1b2_3c4du32.to_le_bytes());
        assert_eq!(&n[20..24], &1u32.to_le_bytes());
    }

    #[test]
    fn pcap_record_header_bytes() {
        let r = pcap_record_header(1_700_000_000.5, 39, 39, false);
        assert_eq!(&r[0..4], &1_700_000_000u32.to_le_bytes());
        assert_eq!(&r[4..8], &500_000u32.to_le_bytes(), "half a second in µs");
        assert_eq!(&r[8..12], &39u32.to_le_bytes());
        assert_eq!(&r[12..16], &39u32.to_le_bytes());
        assert_eq!(&pcap_record_header(2.25, 1, 1, true)[4..8], &250_000_000u32.to_le_bytes(), "ns fraction");
    }

    #[test]
    fn eth_ip_udp_lengths_and_checksum() {
        let payload = [0xAA; 23];
        let f = eth_ip_udp(SRC_PORT, GSMTAP_UDP_PORT, &payload);
        assert_eq!(f.len(), 14 + 20 + 8 + 23);
        assert_eq!(&f[12..14], &0x0800u16.to_be_bytes(), "ethertype IPv4");
        assert_eq!(f[14], 0x45);
        assert_eq!(u16::from_be_bytes([f[16], f[17]]), (20 + 8 + 23) as u16, "IP total length");
        assert_eq!(f[23], 17, "protocol UDP");
        // The IPv4 header (with its checksum in place) must checksum to zero.
        assert_eq!(ip_checksum(&f[14..34]), 0, "valid IPv4 checksum");
        assert_eq!(&f[34..36], &SRC_PORT.to_be_bytes());
        assert_eq!(&f[36..38], &GSMTAP_UDP_PORT.to_be_bytes());
        assert_eq!(u16::from_be_bytes([f[38], f[39]]), (8 + 23) as u16, "UDP length");
    }

    #[test]
    fn mode_a_record_is_bare_gsmtap_mode_b_is_wrapped() {
        let tap = Gsmtap::bcch(871, 42, -70, 5);
        let l3 = vec![0x49; 23];
        let gsm = (0.0, Frame::Gsm { tap, l3: l3.clone() });

        let a = pcap_bytes(Mode::GsmtapUm, false, std::slice::from_ref(&gsm));
        // 24 global + 16 record + 16 gsmtap + 23 payload.
        assert_eq!(a.len(), 24 + 16 + 16 + 23);
        assert_eq!(a[24 + 16], 0x02, "record body starts with the GSMTAP version byte");

        let b = pcap_bytes(Mode::EthernetMixed, false, &[gsm]);
        assert_eq!(b.len(), 24 + 16 + 42 + 16 + 23);
        assert_eq!(b[24 + 16 + 12..24 + 16 + 14], 0x0800u16.to_be_bytes(), "record body starts with Ethernet");
    }

    #[test]
    fn paging_is_never_exported() {
        assert!(exportable(CHANNEL_BCCH) && exportable(CHANNEL_CCCH));
        assert!(!exportable(CHANNEL_PCH), "PCH must be refused");
        assert!(!exportable(CHANNEL_BCCH | CHANNEL_SACCH_FLAG), "SACCH must be refused");
        // A PCH frame produces no record in either mode.
        let pch = Gsmtap { sub_type: CHANNEL_PCH, ..Gsmtap::bcch(871, 1, 0, 0) };
        let frames = [(0.0, Frame::Gsm { tap: pch, l3: vec![0; 23] })];
        assert!(pcap_bytes(Mode::GsmtapUm, false, &frames).len() == 24, "only the global header, no record");
        assert!(pcap_bytes(Mode::EthernetMixed, false, &frames).len() == 24);
    }

    #[test]
    fn mode_a_drops_non_gsm_mode_b_keeps_it() {
        let other = (0.0, Frame::Other { port: PORT_AIS, bytes: b"!AIVDM".to_vec() });
        assert_eq!(pcap_bytes(Mode::GsmtapUm, false, std::slice::from_ref(&other)).len(), 24, "mode A is GSM only");
        assert!(pcap_bytes(Mode::EthernetMixed, false, &[other]).len() > 24, "mode B carries other decoders");
    }
}
