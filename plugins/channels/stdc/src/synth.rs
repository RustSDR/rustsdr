//! Transmitter side of the STD-C chain, for the unit tests and the demo radio. It is the exact
//! inverse of the `frame` decode pipeline, so a round trip through both is bit-exact. The constants
//! follow the spec as confirmed from the reference; a real capture is still needed end to end.

use crate::frame::*;
use num_complex::Complex32;
use std::f64::consts::TAU;

/// Convolutional encode (K=7 r=1/2): bytes (MSB first) → 2 coded bits per input bit.
pub fn conv_encode(bytes: &[u8]) -> Vec<bool> {
    let mut state = 0u8;
    let mut out = Vec::with_capacity(bytes.len() * 16);
    for &b in bytes {
        for i in (0..8).rev() {
            let (ns, o1, o2) = conv_step(state, (b >> i) & 1);
            state = ns;
            out.push(o1 == 1);
            out.push(o2 == 1);
        }
    }
    out
}

/// Modular inverse of 23 mod 64 (= 39), so the synthesiser can place logical block i at its on-air
/// position. 23·39 = 897 = 14·64 + 1.
const DEPERMUTE_INV: usize = 39;

/// 640 descrambled packet bytes → an aligned 10368-symbol frame (hard bits, normal polarity).
pub fn encode_frame(packet_bytes: &[u8]) -> Vec<bool> {
    assert_eq!(packet_bytes.len(), FRAME_BYTES);
    // Pre-scramble so the decoder's final descramble recovers the packet bytes (self-inverse).
    let mut scrambled = packet_bytes.to_vec();
    descramble(&mut scrambled);
    let coded = conv_encode(&scrambled); // 10240 bits
    debug_assert_eq!(coded.len(), DATA_SYMS);
    // Interleave: inverse of deinterleave_src.
    let mut data = vec![false; DATA_SYMS];
    for (m, &c) in coded.iter().enumerate() {
        data[deinterleave_src(m)] = c;
    }
    // Lay data into on-air blocks (logical block i → on-air block (i·23)%64) and insert UW heads.
    let uw = uw_bits();
    let mut frame = vec![false; FRAME_SYMS];
    for b in 0..BLOCKS {
        frame[b * BLOCK_SYMS] = uw[UW_PER_BLOCK * b];
        frame[b * BLOCK_SYMS + 1] = uw[UW_PER_BLOCK * b + 1];
    }
    for i in 0..BLOCKS {
        let j = (i * DEPERMUTE) % BLOCKS;
        for k in 0..160 {
            frame[j * BLOCK_SYMS + UW_PER_BLOCK + k] = data[i * 160 + k];
        }
    }
    let _ = DEPERMUTE_INV; // documented for readers; the forward map above is what we need
    frame
}

/// Build one 0xB1/0xB2 EGC medium packet (spec §5), ending in its check value (spec §4). Text
/// bytes are sent as given.
#[allow(clippy::too_many_arguments)]
pub fn egc_packet(
    desc: u8,
    service_code: u8,
    priority: u8,
    continuation: bool,
    message_id: u16,
    packet_number: u8,
    address: &[u8],
    text: &[u8],
    ia5: bool,
) -> Vec<u8> {
    let flags = ((continuation as u8) << 7) | ((priority & 0b11) << 5);
    let mut body = vec![
        desc,
        0, // length placeholder
        service_code,
        flags,
        (message_id >> 8) as u8,
        message_id as u8,
        packet_number,
        if ia5 { 0 } else { 1 },
    ];
    body.extend_from_slice(address);
    body.extend_from_slice(text);
    body.extend_from_slice(&[0, 0]);
    body[1] = (body.len() - 2) as u8; // medium length = value + 2
    let n = body.len();
    [body[n - 2], body[n - 1]] = checksum(&body);
    body
}

/// Assemble a 640-byte frame: a Bulletin Board (0x7D, 14 bytes) carrying the frame number at bytes
/// [2],[3] (spec §3.5), then the given packets, then an end byte, zero-padded.
pub fn frame_bytes(frame_no: u16, packets: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0x7D, 0x00, (frame_no >> 8) as u8, frame_no as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    [b[12], b[13]] = checksum(&b);
    for p in packets {
        b.extend_from_slice(p);
    }
    b.push(0x00);
    b.resize(FRAME_BYTES, 0);
    b
}

/// Split an EGC packet into a 0xBD start and 0xBE continues (spec §4.1): its own check value is not
/// sent, `cuts` are the sizes of the first pieces and the last piece takes the rest.
pub fn multiframe(inner: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
    let mut rest = &inner[..inner.len() - 2];
    let mut out = Vec::new();
    for (k, &n) in cuts.iter().chain(std::iter::once(&usize::MAX)).enumerate() {
        let (piece, r) = rest.split_at(n.min(rest.len()));
        rest = r;
        let mut p = vec![if k == 0 { 0xBD } else { 0xBE }, (piece.len() + 2) as u8];
        p.extend_from_slice(piece);
        p.extend([0, 0]);
        let n = p.len();
        [p[n - 2], p[n - 1]] = checksum(&p);
        out.push(p);
    }
    out
}

/// A ready-made demo frame: one SafetyNET NAVAREA warning as a 0xB1/0xB2 double header (text split
/// across the two halves, to exercise the join).
pub fn demo_frame_bytes(frame_no: u16) -> Vec<u8> {
    let b1 = egc_packet(
        0xB1, 0x31, 1, true, 0x0101, 1, &[0x00, 0x01, 0x00, 0x00], b"NAVAREA I 001/26 ", true,
    );
    let b2 = egc_packet(
        0xB2, 0x31, 1, false, 0x0101, 2, &[0x00, 0x01, 0x00, 0x00], b"NORTH SEA GALE WARNING", true,
    );
    frame_bytes(frame_no, &[b1, b2])
}

/// BPSK-modulate a frame of hard symbol bits to complex baseband: 0 → +1, 1 → −1, `sps` samples
/// per symbol, with an optional carrier `offset_hz`.
pub fn bpsk_iq(frame: &[bool], rate: f64, sps: usize, offset_hz: f64) -> Vec<Complex32> {
    let mut out = Vec::with_capacity(frame.len() * sps);
    let dph = TAU * offset_hz / rate;
    let mut ph = 0f64;
    for &bit in frame {
        let s = if bit { -1.0f32 } else { 1.0 };
        for _ in 0..sps {
            out.push(Complex32::from_polar(1.0, ph as f32) * s);
            ph += dph;
        }
    }
    out
}

/// One full demo EGC frame as IQ at `rate` (symbol rate 1200), zero carrier offset.
pub fn demo_frame_iq(rate: f64, frame_no: u16) -> Vec<Complex32> {
    let sps = (rate / 1200.0).round() as usize;
    bpsk_iq(&encode_frame(&demo_frame_bytes(frame_no)), rate, sps, 0.0)
}
