//! P25 Phase 2 (TDMA) outbound traffic channel, written from docs/specs/p25p2.md: H-DQPSK at
//! 6000 symbols/s, received through the FM discriminator as four levels (±750, ±2250 Hz). A 360 ms
//! superframe is 12 timeslots of ISCH (40 bits) + burst (320 bits) for two logical channels (LCH
//! 0/1 = slot 1/2): 4V/2V voice (AMBE+2, the DMR frame coding) with the encryption sync (ESS),
//! and FACCH/SACCH MAC PDUs (shortened RS(63,35) + CRC-12), scrambled with a sequence seeded from
//! WACN ‖ SYSID ‖ NAC. Coding and burst layout for both directions; the receiver is in `p25`.

use crate::fec::*;
use crate::p25::{hexes, unhex};

/// S-ISCH (sync), in front of timeslots 2, 3, 6, 7, 10 and 11.
pub const S_ISCH: u64 = 0x57_5D57_F7FF;
/// Symbols per timeslot: ISCH 20 + burst 160.
pub const SLOT_SYMS: usize = 180;

/// Burst DUIDs (§4). 3 and 9 are scrambled, 12 and 15 the same channels unscrambled.
pub const D_4V: u8 = 0;
pub const D_SACCH: u8 = 3;
pub const D_2V: u8 = 6;
pub const D_FACCH: u8 = 9;
pub const D_SACCH_CLEAR: u8 = 12;
pub const D_FACCH_CLEAR: u8 = 15;

/// MAC PDU types (header bits 0–2).
pub const MAC_PTT: u8 = 1;
pub const MAC_END_PTT: u8 = 2;
pub const MAC_IDLE: u8 = 3;
pub const MAC_ACTIVE: u8 = 4;
pub const MAC_HANGTIME: u8 = 6;

/// First bit of each AMBE+2 frame in a 4V (all four) or 2V (the first two).
pub const VOICE_AT: [usize; 4] = [2, 76, 172, 246];

const DUID_CW: [u8; 16] = [
    0x00, 0x17, 0x2E, 0x39, 0x4B, 0x5C, 0x65, 0x72, 0x8D, 0x9A, 0xA3, 0xB4, 0xC6, 0xD1, 0xE8, 0xFF,
];
const DUID_AT: [usize; 8] = [0, 1, 74, 75, 244, 245, 318, 319];

const ISCH_BASE: u64 = 0x18_4229_D461;
const ISCH_ROWS: [u64; 9] = [
    0x88_16CE_36D7,
    0x20_1DFD_4F64,
    0x10_0F4B_1758,
    0x0C_00DE_D18E,
    0x02_0807_F7FF,
    0x09_048D_9B72,
    0x00_9DA3_A171,
    0x00_58CB_AA4E,
    0x00_343D_8597,
];

/// I-ISCH codeword of 9 info bits (i0 = MSB): LCH type, channel, location, flag, superframe count.
pub fn isch(info: u16) -> u64 {
    (0..9)
        .filter(|k| info >> (8 - k) & 1 == 1)
        .fold(ISCH_BASE, |w, k| w ^ ISCH_ROWS[k])
}

/// Info bits of the I-ISCH in front of voice-channel timeslot `ts` (0, 1, 4, 5, 8, 9) in
/// superframe `sf` of the ultraframe.
pub fn isch_info(ts: usize, sf: usize) -> u16 {
    ((ts % 4) << 5 | (ts / 4) << 3 | (sf % 4)) as u16
}

/// The timeslot after an I-ISCH: 4 × location + channel.
pub fn isch_slot(info: u16) -> usize {
    4 * (info >> 3 & 3) as usize + (info >> 5 & 3) as usize
}

/// Nearest I-ISCH codeword within 7 bit errors, reserved location 3 skipped: its info bits.
pub fn isch_decode(w: u64) -> Option<u16> {
    (0..512u16)
        .filter(|i| i >> 3 & 3 != 3)
        .map(|i| ((isch(i) ^ w).count_ones(), i))
        .min()
        .filter(|b| b.0 <= 7)
        .map(|b| b.1)
}

/// A burst's DUID (never scrambled), within one bit error.
pub fn duid_decode(b: &[bool]) -> Option<u8> {
    let w = DUID_AT.iter().fold(0u8, |w, &i| w << 1 | b[i] as u8);
    (0..16u8).find(|&d| (DUID_CW[d as usize] ^ w).count_ones() <= 1)
}

fn set_duid(b: &mut [bool], duid: u8) {
    for (k, &at) in DUID_AT.iter().enumerate() {
        b[at] = DUID_CW[duid as usize] >> (7 - k) & 1 == 1;
    }
}

pub fn scrambled(duid: u8) -> bool {
    matches!(duid, D_4V | D_SACCH | D_2V | D_FACCH)
}

/// The scrambling sequence of one superframe (4320 bits) for seed WACN·2^24 + SYSID·2^12 + NAC:
/// a 44-bit Fibonacci LFSR, x^44 + x^40 + x^35 + x^29 + x^24 + x^10 + 1, output from the top.
pub fn sequence(seed: u64) -> Vec<bool> {
    const MASK: u64 = (1 << 44) - 1;
    let mut r = seed & MASK;
    (0..4320)
        .map(|_| {
            let out = r >> 43 & 1;
            let f = (r >> 43 ^ r >> 33 ^ r >> 19 ^ r >> 14 ^ r >> 8 ^ r >> 3) & 1;
            r = (r << 1 | f) & MASK;
            out == 1
        })
        .collect()
}

/// XORs timeslot `ts`'s mask into a burst; the DUID bits stay as they are. Its own inverse.
pub fn descramble(b: &mut [bool], seq: &[bool], ts: usize) {
    for (k, x) in b.iter_mut().enumerate() {
        if !DUID_AT.contains(&k) {
            *x ^= seq[20 + 360 * ts + k];
        }
    }
}

// ---------- Voice and ESS ----------

/// A 4V (four 72-bit frames, 4 ESS-B hexbits) or 2V (two frames, the 28 ESS-A hexbits) burst.
pub fn voice_burst(frames: &[Vec<bool>], ess: &[u8]) -> Vec<bool> {
    let mut b = vec![false; 320];
    for (f, &at) in frames.iter().zip(&VOICE_AT) {
        b[at..at + 72].copy_from_slice(f);
    }
    let e = unhex(ess);
    if frames.len() == 4 {
        b[148..172].copy_from_slice(&e);
        set_duid(&mut b, D_4V);
    } else {
        b[148..244].copy_from_slice(&e[..96]);
        b[246..318].copy_from_slice(&e[96..]);
        set_duid(&mut b, D_2V);
    }
    b
}

/// The ESS hexbits of a (descrambled) 4V or 2V.
pub fn ess_of(b: &[bool], four: bool) -> Vec<u8> {
    if four {
        hexes(&b[148..172])
    } else {
        hexes(&[&b[148..244], &b[246..318]].concat())
    }
}

/// ALGID, KID, MI → RS(44,16,29): 16 information then 28 parity hexbits.
pub fn ess_encode(algid: u8, kid: u16, mi: &[u8; 9]) -> Vec<u8> {
    let mut d = vec![algid];
    d.extend(kid.to_be_bytes());
    d.extend(mi);
    rs64_encode(&hexes(&bytes_to_bits(&d)), 28)
}

/// ESS-B ‖ ESS-A (44 hexbits) → (ALGID, KID), at most 13 symbols corrected.
pub fn ess_decode(w: &[u8]) -> Option<(u8, u16)> {
    let mut c = w.to_vec();
    let fixed = rs64_decode(&mut c, 28) && c.iter().zip(w).filter(|(a, b)| a != b).count() <= 13;
    fixed.then(|| {
        let d = bits_to_bytes(&unhex(&c[..16]));
        (d[0], u16::from_be_bytes([d[1], d[2]]))
    })
}

// ---------- FACCH / SACCH ----------

/// Burst bits of the FACCH (270) or SACCH (312) codeword.
fn xcch_at(facch: bool) -> impl Iterator<Item = usize> {
    let r: &[std::ops::Range<usize>] = if facch {
        &[2..74, 76..138, 180..244, 246..318]
    } else {
        &[2..74, 76..244, 246..318]
    };
    r.iter().cloned().flatten()
}

/// CRC-12 (x^12 + x^11 + x^7 + x^4 + x^2 + x + 1, inverted) over the MAC bits.
pub fn crc12(b: &[bool]) -> u64 {
    crc(b, 0x897, 12, 0) ^ 0xFFF
}

/// The 45 (FACCH, 18-octet PDU) or 52 (SACCH, 21 octets) transmitted hexbits of a MAC PDU:
/// PDU ‖ CRC-12 → RS(63,35) shortened, the last 9 or 6 parity symbols punctured.
pub fn mac_hexbits(pdu: &[u8]) -> Vec<u8> {
    let mut m = bytes_to_bits(pdu);
    m.extend(bits(crc12(&m), 12));
    let mut h = rs64_encode(&hexes(&m), 28);
    h.truncate(if pdu.len() == 18 { 45 } else { 52 });
    h
}

/// A MAC PDU in a FACCH (18 octets) or SACCH (21 octets) burst with DUID `duid`, unscrambled.
pub fn mac_burst(pdu: &[u8], duid: u8) -> Vec<bool> {
    let mut b = vec![false; 320];
    for (at, x) in xcch_at(pdu.len() == 18).zip(unhex(&mac_hexbits(pdu))) {
        b[at] = x;
    }
    set_duid(&mut b, duid);
    b
}

/// The MAC PDU of a (descrambled) FACCH or SACCH burst when RS and CRC-12 hold.
pub fn mac_decode(b: &[bool], facch: bool) -> Option<Vec<u8>> {
    let mut h = hexes(&xcch_at(facch).map(|i| b[i]).collect::<Vec<_>>());
    // shortcut: the punctured parity symbols are zero-filled and count as unknown errors (at
    // least 5 FACCH / 8 SACCH channel errors left); add erasure decoding if weak signals need it.
    h.resize(if facch { 54 } else { 58 }, 0);
    if !rs64_decode(&mut h, 28) {
        return None;
    }
    let m = unhex(&h[..if facch { 26 } else { 30 }]);
    let n = m.len() - 12;
    (crc12(&m[..n]) == val(&m[n..])).then(|| bits_to_bytes(&m[..n]))
}

/// Header (type, offset) + body, zero-filled to a FACCH (18) or SACCH (21 octets) PDU.
pub fn mac_pdu(typ: u8, offset: u8, body: &[u8], sacch: bool) -> Vec<u8> {
    let mut p = vec![typ << 5 | (offset & 7) << 2];
    p.extend(body);
    p.resize(if sacch { 21 } else { 18 }, 0);
    p
}

/// MAC_PTT body: MI, ALGID, KID, source, group.
pub fn ptt_body(mi: &[u8; 9], algid: u8, kid: u16, src: u32, group: u16) -> Vec<u8> {
    let mut b = mi.to_vec();
    b.push(algid);
    b.extend(kid.to_be_bytes());
    b.extend(&src.to_be_bytes()[1..]);
    b.extend(group.to_be_bytes());
    b
}

/// MAC_END_PTT body: colour code (NAC), source, group.
pub fn end_ptt_body(nac: u16, src: u32, group: u16) -> Vec<u8> {
    let mut b = vec![(nac >> 8) as u8 & 0xF, nac as u8];
    b.resize(12, 0);
    b.extend(&src.to_be_bytes()[1..]);
    b.extend(group.to_be_bytes());
    b
}

/// MAC message 0x01, group voice channel user (abbreviated).
pub fn group_user(so: u8, group: u16, src: u32) -> Vec<u8> {
    let mut m = vec![0x01, so];
    m.extend(group.to_be_bytes());
    m.extend(&src.to_be_bytes()[1..]);
    m
}

/// MAC message 0x7B, network status broadcast (LRA, channel and service class 0).
pub fn net_status(wacn: u32, sysid: u16, nac: u16) -> Vec<u8> {
    let mut b = bits(0x7B00, 16);
    b.extend(bits(wacn as u64, 20));
    b.extend(bits(sysid as u64, 12));
    b.extend(bits(0, 28));
    b.extend(bits(nac as u64, 12));
    bits_to_bytes(&b)
}

/// MAC message lengths in octets, opcode included (§8.4); `None` stops the walk.
pub fn mac_len(m: &[u8]) -> Option<usize> {
    const LENS: &[(u8, u8)] = &[
        (0x01, 7), (0x02, 8), (0x03, 7), (0x05, 16), (0x21, 14), (0x22, 15), (0x25, 15),
        (0x30, 5), (0x31, 7), (0x40, 9), (0x41, 7), (0x42, 9), (0x44, 9), (0x45, 8), (0x46, 9),
        (0x48, 10), (0x49, 10), (0x4A, 9), (0x4C, 10), (0x54, 9), (0x55, 7), (0x58, 10),
        (0x5A, 7), (0x5C, 10), (0x5D, 8), (0x5E, 14), (0x5F, 7), (0x60, 9), (0x61, 9), (0x64, 9),
        (0x67, 9), (0x68, 10), (0x6A, 7), (0x6B, 10), (0x6C, 10), (0x6D, 7), (0x6F, 9), (0x70, 9),
        (0x72, 9), (0x73, 9), (0x74, 9), (0x75, 9), (0x76, 10), (0x77, 13), (0x78, 9), (0x79, 9),
        (0x7A, 9), (0x7B, 11), (0x7C, 9), (0x7D, 9), (0xC0, 11), (0xC3, 8), (0xC4, 15),
        (0xC5, 12), (0xC6, 15), (0xC8, 12), (0xC9, 12), (0xD6, 9),
    ];
    let op = *m.first()?;
    let n = match op {
        // Null (avoid zero bias) and manufacturer messages carry their own length.
        0x08 => m.get(1)? & 0x3F,
        _ if op >> 6 == 2 => m.get(2)? & 0x3F,
        _ => LENS.iter().find(|l| l.0 == op)?.1,
    };
    (n > 0).then_some(n as usize)
}

/// One superframe: ISCHs and the 12 bursts (DUIDs set), each scrambled if its DUID says so.
pub fn superframe(bursts: &[Vec<bool>], seq: &[bool], sf: usize) -> Vec<bool> {
    let mut out = Vec::with_capacity(4320);
    for (ts, b) in bursts.iter().enumerate() {
        let w = if ts % 4 >= 2 {
            S_ISCH
        } else {
            isch(isch_info(ts, sf))
        };
        out.extend(bits(w, 40));
        let mut b = b.clone();
        if duid_decode(&b).is_some_and(scrambled) {
            descramble(&mut b, seq, ts);
        }
        out.extend(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<bool> {
        s.chars()
            .flat_map(|c| bits(c.to_digit(16).unwrap() as u64, 4))
            .collect()
    }

    fn to_hex(b: &[bool]) -> String {
        b.chunks(4).map(|c| format!("{:X}", val(c))).collect()
    }

    fn octets(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|x| u8::from_str_radix(x, 16).unwrap())
            .collect()
    }

    const SEED: u64 = 0xBEE00 << 24 | 0x3A1 << 12 | 0x293;

    /// T1: the S-ISCH symbols and its inverted form.
    #[test]
    fn t1_sync() {
        let d = crate::dibits_of(&bits(S_ISCH, 40));
        let s: Vec<i32> = d.iter().map(|&x| crate::symbol(x) as i32).collect();
        assert_eq!(
            s,
            [3, 3, 3, -3, 3, 3, -3, 3, 3, 3, 3, -3, -3, -3, 3, -3, -3, -3, -3, -3]
        );
        assert_eq!(S_ISCH ^ 0xAA_AAAA_AAAA, 0xFD_F7FD_5D55);
        // The nearest I-ISCH is 14 bits away.
        let near = (0..512u16).map(|i| (isch(i) ^ S_ISCH).count_ones()).min();
        assert_eq!(near, Some(14));
    }

    /// T2: I-ISCH codewords, distance 16, decoding within 7 errors.
    #[test]
    fn t2_isch() {
        let want = [
            (0, 0x18_4229_D461),
            (1, 0x14_42F7_05EF),
            (4, 0x11_46A4_4F13),
            (5, 0x1D_467A_9E9D),
            (8, 0x1A_4A2E_239E),
            (9, 0x16_4AF0_F210),
        ];
        for (ts, w) in want {
            assert_eq!(isch(isch_info(ts, 0)), w, "timeslot {ts}");
            assert_eq!(isch_slot(isch_decode(w ^ 0x80_4020_1005).unwrap()), ts);
        }
        assert_eq!(isch(isch_info(0, 1)), 0x18_7614_51F6);
        let min = (1..512u16).map(|i| (isch(i) ^ isch(0)).count_ones()).min();
        assert_eq!(min, Some(16));
        assert_eq!(isch_decode(0x18_4229_D461 ^ 0xFF), None);
    }

    /// T3: the DUID codewords, decoded within one bit error.
    #[test]
    fn t3_duid() {
        let mut b = vec![false; 320];
        for d in 0..16u8 {
            set_duid(&mut b, d);
            assert_eq!(duid_decode(&b), Some(d));
            b[244] ^= true;
            assert_eq!(duid_decode(&b), Some(d));
        }
    }

    /// T4, T5: scrambling sequences.
    #[test]
    fn t4_t5_scrambler() {
        let l = sequence(SEED);
        let at = |i: usize, n: usize| to_hex(&l[i..i + n]);
        assert_eq!(at(0, 32), "BEE003A1");
        assert_eq!(at(20, 32), "3A1293CF");
        assert_eq!(at(380, 32), "95E11FE1");
        assert_eq!(at(740, 32), "ADFC699F");
        assert_eq!(at(3980, 32), "A3CB9C6D");
        assert_eq!(
            at(20, 320),
            "3A1293CFF85DFBA30B237BC27E1E5DEA2A1E69AC70D2511D5AD814369CCF69F56D4DE2149D9AB86D"
        );
        let l = sequence(0x00001 << 24 | 0x018 << 12 | 0x293);
        assert_eq!(to_hex(&l[..32]), "00001018");
        assert_eq!(to_hex(&l[20..52]), "01829362");
        assert_eq!(to_hex(&l[380..412]), "D8321811");
    }

    /// T6: the scrambled 4V silence burst.
    #[test]
    fn t6_silence_4v() {
        let silence = hex("B9E881526173002A6B")[..72].to_vec();
        let b = voice_burst(&vec![silence; 4], &[0x20, 0, 0, 0]);
        let before = "2E7A2054985CC00A9ACB9E881526173002A6B800000B9E881526173002A6B2E7A2054985CC00A9AC";
        assert_eq!(to_hex(&b), before);
        let tx = "1468B39B60013BA991C8E54A6B384ADA28B8D1AC70D9CF954FFE03069E69D312CF48AB91519A11C0";
        let mut s = b.clone();
        descramble(&mut s, &sequence(SEED), 0);
        assert_eq!(to_hex(&s), tx);
        // Receive: DUID from the raw bits, descramble, four silence frames, ESS-B.
        let mut r = hex(tx);
        assert_eq!(duid_decode(&r), Some(D_4V));
        descramble(&mut r, &sequence(SEED), 0);
        assert_eq!(to_hex(&r), before);
        for at in VOICE_AT {
            let i = sdr_vocoder::ambe2450(&r[at..at + 72]);
            let mut d = i.d.clone();
            d.resize(56, false);
            assert_eq!((to_hex(&d).as_str(), i.e0, i.et), ("F801A99F8CE080", 0, 0));
        }
        assert_eq!(ess_of(&r, true), [0x20, 0, 0, 0]);
    }

    /// T7: encryption sync, encrypted and clear, decoded with errors.
    #[test]
    fn t7_ess() {
        let mi = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x00];
        let e = ess_encode(0x84, 0x1234, &mi);
        assert_eq!(e[..16], octets("21 01 08 34 00 12 0D 05 19 38 26 2B 33 1E 3C 00"));
        assert_eq!(
            e[16..],
            octets("27 18 1C 0E 32 2D 04 24 10 26 1F 33 15 04 0E 05 14 23 3F 03 1A 2D 00 12 17 3B 0C 1D")
        );
        let c = ess_encode(0x80, 0, &[0; 9]);
        assert_eq!(c[..2], [0x20, 0]);
        assert_eq!(
            c[16..],
            octets("0D 0D 08 3C 04 1D 07 35 2A 10 0D 0C 38 05 1D 0F 0B 0F 1F 3C 15 20 2C 2B 3B 09 0C 03")
        );
        let mut bad = e.clone();
        for i in [0, 7, 20, 43] {
            bad[i] ^= 0x15;
        }
        assert_eq!(ess_decode(&bad), Some((0x84, 0x1234)));
        // Through a 4V + 2V pair.
        let f = vec![false; 72];
        let b4 = voice_burst(&vec![f.clone(); 4], &c[4..8]);
        let b2 = voice_burst(&vec![f; 2], &c[16..]);
        assert_eq!((ess_of(&b4, true), ess_of(&b2, false)), (c[4..8].to_vec(), c[16..].to_vec()));
        assert_eq!(ess_decode(&c), Some((0x80, 0)));
    }

    /// T8, T9: the RS(63,35) generator and CRC-12 checks.
    #[test]
    fn t8_t9_generator_and_crc() {
        assert_eq!(
            rs64_encode(&[1], 28)[1..],
            octets("16 2D 35 0A 29 37 23 0A 16 1D 17 0D 3D 2D 22 37 28 25 2E 31 22 29 09 2B 07 14 0B 1C")
        );
        assert_eq!(crc12(&[false; 144]), 0xFFF);
        let first = |n: usize| {
            let mut b = vec![false; n];
            b[0] = true;
            crc(&b, 0x897, 12, 0)
        };
        assert_eq!((first(144), first(168)), (0x256, 0x47B));
    }

    /// T10–T14: the worked MAC PDUs: CRC-12 and transmitted hexbits.
    #[test]
    fn t10_t14_mac_pdus() {
        let mac_crc = |p: &[u8]| crc12(&bytes_to_bits(p));
        let a = octets("24 00 00 00 00 00 00 00 00 00 80 00 00 12 D6 87 03 E9");
        assert_eq!(a, mac_pdu(MAC_PTT, 1, &ptt_body(&[0; 9], 0x80, 0, 1_234_567, 1001), false));
        assert_eq!(mac_crc(&a), 0x543);
        assert_eq!(
            mac_hexbits(&a),
            octets("09 00 00 00 00 00 00 00 00 00 00 00 00 08 00 00 00 01 0B 16 21 30 0F 29 15 03 16 2E 25 2E 2B 12 16 0C 1E 28 2E 10 26 27 33 38 12 14 1A")
        );
        let full = rs64_encode(&hexes(&[bytes_to_bits(&a), bits(0x543, 12)].concat()), 28);
        assert_eq!(full[45..], octets("20 33 1E 01 14 0B 35 3E 33"));
        let b = octets("80 01 00 03 E9 12 D6 87 00 00 00 00 00 00 00 00 00 00 00 00 00");
        assert_eq!(b, mac_pdu(MAC_ACTIVE, 0, &group_user(0, 1001, 1_234_567), true));
        assert_eq!(mac_crc(&b), 0x372);
        let h = mac_hexbits(&b);
        assert_eq!(
            h[..30],
            octets("20 00 04 00 00 3E 24 12 35 28 1C 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 0D 32")
        );
        assert_eq!(
            h[30..],
            octets("1C 02 0D 2B 16 21 02 32 20 20 2E 02 1A 24 06 23 35 1F 11 13 35 31")
        );
        let d = octets("C0 05 00 30 11 07 D2 40 30 12 0B BB 00 00 00 00 00 00");
        assert_eq!(mac_crc(&d), 0x540);
        assert_eq!(
            mac_hexbits(&d),
            octets("30 00 14 00 0C 01 04 07 34 24 00 30 04 20 2E 3B 00 00 00 00 00 00 00 00 15 00 3E 12 0A 23 09 2C 06 3F 37 2E 1B 2B 11 1A 0C 02 3D 39 28")
        );
        let mi = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x00];
        let e = octets("20 01 23 45 67 89 AB CD EF 00 84 12 34 12 D6 87 07 D2");
        assert_eq!(e, mac_pdu(MAC_PTT, 0, &ptt_body(&mi, 0x84, 0x1234, 1_234_567, 2002), false));
        assert_eq!(mac_crc(&e), 0x6BB);
        assert_eq!(
            mac_hexbits(&e),
            octets("08 00 04 23 11 16 1E 09 2A 3C 37 2F 00 08 10 12 0D 01 0B 16 21 30 1F 12 1A 3B 34 0D 2E 07 15 18 37 3D 2B 0F 19 0A 3B 18 1B 2C 3C 18 14")
        );
        let f = octets("40 02 93 00 00 00 00 00 00 00 00 00 00 12 D6 87 03 E9");
        assert_eq!(f, mac_pdu(MAC_END_PTT, 0, &end_ptt_body(0x293, 1_234_567, 1001), false));
        assert_eq!(mac_crc(&f), 0x45C);
        assert_eq!(
            mac_hexbits(&f),
            octets("10 00 0A 13 00 00 00 00 00 00 00 00 00 00 00 00 00 01 0B 16 21 30 0F 29 11 1C 20 06 25 13 37 33 1F 29 03 22 39 25 16 27 0B 2B 37 2F 2F")
        );
        // Each decodes back from its burst, with channel errors.
        for (p, facch) in [(&a, true), (&b, false), (&d, true), (&e, true), (&f, true)] {
            let mut x = mac_burst(p, if facch { D_FACCH } else { D_SACCH });
            for i in [3, 40, 100, 300] {
                x[i] ^= true;
            }
            assert_eq!(mac_decode(&x, facch).as_ref(), Some(p));
        }
    }

    /// T13 (A): the FACCH burst before and after scrambling in timeslot 2.
    #[test]
    fn t10_facch_burst() {
        let a = mac_pdu(MAC_PTT, 1, &ptt_body(&[0; 9], 0x80, 0, 1_234_567, 1001), false);
        let mut b = mac_burst(&a, D_FACCH);
        assert_eq!(
            to_hex(&b),
            "89000000000000000010080000012D687000000000000FA550D6BA5BAB4968C7A8B909A7CF84946A"
        );
        descramble(&mut b, &sequence(SEED), 2);
        let tx = "A4FC699F443399D4E6D26123FE3231C7BE23633C9E980DA4D8DED9C3E0C7CA3ECE92E93F423DD5E2";
        assert_eq!(to_hex(&b), tx);
        let mut r = hex(tx);
        assert_eq!(duid_decode(&r), Some(D_FACCH));
        descramble(&mut r, &sequence(SEED), 2);
        assert_eq!(mac_decode(&r, true), Some(a));
    }

    #[test]
    fn mac_message_lengths() {
        assert_eq!(mac_len(&[0x7B]), Some(11));
        assert_eq!(mac_len(&[0x08, 0x05]), Some(5));
        assert_eq!(mac_len(&[0x90, 0x90, 0x07]), Some(7));
        assert_eq!(mac_len(&[0xC7]), None);
        let n = net_status(0xBEE00, 0x3A1, 0x293);
        assert_eq!(n, [0x7B, 0, 0xBE, 0xE0, 0x03, 0xA1, 0, 0, 0, 0x02, 0x93]);
    }
}
