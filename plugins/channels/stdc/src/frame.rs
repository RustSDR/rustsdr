//! STD-C frame pipeline: aligned 10368-symbol frame → 640 descrambled packet bytes, and the
//! packet walk / EGC parse on top. Written from `docs/specs/stdc.md` §3–§5 only. Everything here
//! is pure (no DSP), so the synthesiser (`synth`) can round-trip it in unit tests without hardware.

// ---- Frame geometry (spec §3, all confirmed) ----
pub const FRAME_SYMS: usize = 10368; // 64 blocks × 162
pub const BLOCKS: usize = 64;
pub const BLOCK_SYMS: usize = 162; // 2 UW + 160 data
pub const UW_PER_BLOCK: usize = 2;
pub const DATA_SYMS: usize = 10240; // 64 × 160
pub const FRAME_BYTES: usize = 640; // 10240 coded symbols ÷ 2 (rate 1/2)
pub const UW_SYMS: usize = BLOCKS * UW_PER_BLOCK; // 128

/// Depermute multiplier: source block for output block i is (i·23) mod 64 (spec §3.2).
pub const DEPERMUTE: usize = 23;

/// Descrambler register seed (spec §3.5; 0x40 in older docs was wrong).
pub const SCRAMBLE_SEED: u8 = 0x80;

/// Normal-polarity unique word, the 64-bit pattern of spec §3.1 (MSB first): bit j for on-air block j.
const UW64: u64 = 0x07EA_CDDA_4E2F_28C2;

/// The 128 UW symbol bits, normal polarity: both symbols at the head of on-air block j are UW bit j
/// (spec §3.1). The pattern is not periodic, so a frame shifted by whole blocks (half a frame
/// included) is ≥ 56 symbols off.
pub fn uw_bits() -> [bool; UW_SYMS] {
    let mut out = [false; UW_SYMS];
    for (i, b) in out.iter_mut().enumerate() {
        *b = (UW64 >> (63 - i / UW_PER_BLOCK)) & 1 == 1;
    }
    out
}

/// Symbol index of the n-th UW symbol within a frame (block n/2, head slot n%2).
pub fn uw_pos(n: usize) -> usize {
    (n / UW_PER_BLOCK) * BLOCK_SYMS + (n % UW_PER_BLOCK)
}

/// Hamming distance of a candidate frame's UW symbols against `uw`; `invert` flips the candidate
/// (BPSK 180° ambiguity). `sym(pos)` returns the hard bit at a frame symbol index.
pub fn uw_distance(sym: impl Fn(usize) -> bool, uw: &[bool; UW_SYMS], invert: bool) -> u32 {
    (0..UW_SYMS)
        .filter(|&n| (sym(uw_pos(n)) ^ invert) != uw[n])
        .count() as u32
}

/// Convolutional taps (spec §3.4), as masks over the register below (bit k = input k steps ago):
/// first symbol u[t]⊕u[t−2]⊕u[t−3]⊕u[t−5]⊕u[t−6] (octal 133 in MSB-current order), second
/// u[t]⊕u[t−1]⊕u[t−2]⊕u[t−3]⊕u[t−6] (171). Neither output is inverted.
pub const G1: u8 = 0x6D;
pub const G2: u8 = 0x4F;

/// One convolutional step shared by encoder and Viterbi: 6-bit `state` + input `bit` →
/// (next state, output bit 1, output bit 2). `sr` is the 7-bit register, newest bit in bit 0.
#[inline]
pub fn conv_step(state: u8, bit: u8) -> (u8, u8, u8) {
    let sr = ((state << 1) | bit) & 0x7F;
    let o1 = (G1 & sr).count_ones() as u8 & 1;
    let o2 = (G2 & sr).count_ones() as u8 & 1;
    (sr & 0x3F, o1, o2)
}

// ---- Block permutation / interleave index maps (pure index math; see synth for the inverse) ----

/// Source block index for output block i (spec §3.2).
#[inline]
pub fn depermute_src(i: usize) -> usize {
    (i * DEPERMUTE) % BLOCKS
}

/// Deinterleave read index: coded symbol m = 64·c + i comes from row i, column c, i.e. input index
/// i·160 + c (64 rows × 160 cols, written row by row, read column by column; spec §3.3).
#[inline]
pub fn deinterleave_src(m: usize) -> usize {
    (m % BLOCKS) * 160 + m / BLOCKS
}

// ---- The decode pipeline ----

/// Depermute the 64 blocks and drop the 2 UW symbols at each block head → 10240 data symbols
/// (hard bits), in logical block order.
pub fn depermute_strip(frame: &[bool]) -> Vec<bool> {
    debug_assert_eq!(frame.len(), FRAME_SYMS);
    let mut out = Vec::with_capacity(DATA_SYMS);
    for i in 0..BLOCKS {
        let base = depermute_src(i) * BLOCK_SYMS;
        out.extend_from_slice(&frame[base + UW_PER_BLOCK..base + BLOCK_SYMS]);
    }
    out
}

/// Block deinterleave: 10240 → 10240 data symbols.
pub fn deinterleave(data: &[bool]) -> Vec<bool> {
    debug_assert_eq!(data.len(), DATA_SYMS);
    (0..DATA_SYMS).map(|m| data[deinterleave_src(m)]).collect()
}

/// Hard-decision Viterbi, K=7 rate-1/2: 10240 coded symbols → 640 bytes (5120 bits).
///
/// shortcut: hard-decision only. Spec §3.4 wants soft-decision with erasures for weak-signal
/// coding gain; that is not implemented, so marginal frames that soft-decision would recover are
/// lost here. Enough for clean captures and the synthetic round-trip.
pub fn viterbi(coded: &[bool]) -> Vec<u8> {
    let mut v = sdr_dsp::viterbi::Viterbi::starting_at(G1, G2, 0); // encoder starts in state 0
    for &[a, b] in coded.as_chunks::<2>().0 {
        let s = |c: bool| if c { 1.0 } else { -1.0 };
        v.push(s(a), s(b));
    }
    // Trace back from the best final state (the lowest-numbered one on a tie); no tail is assumed.
    let m = v.metric();
    let best = m.iter().copied().fold(f32::MIN, f32::max);
    let state = (0..64).find(|&s| m[s] == best).unwrap_or(0);
    let mut bits = Vec::new();
    v.traceback(state, 0, &mut bits);
    // Pack 5120 bits → 640 bytes, MSB first.
    bits.chunks(8)
        .map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b))
        .collect()
}

/// Descramble (spec §3.5): reverse the bit order of every byte (bytes are sent LSB first), then
/// complement each 4-byte group whose flag is set. Flags: 8-bit register, seed 0x80, flag = bit 0,
/// new bit 7 = parity of bits 0, 2, 3, 4 (mask 0x1D), reset every frame. Both steps commute and are
/// self-inverse, so `synth` applies the same function.
pub fn descramble(bytes: &mut [u8]) {
    debug_assert_eq!(bytes.len(), FRAME_BYTES);
    let mut reg = SCRAMBLE_SEED;
    for group in bytes.chunks_mut(4) {
        let flag = reg & 1 == 1;
        let fb = (reg & 0x1D).count_ones() as u8 & 1;
        reg = (reg >> 1) | (fb << 7);
        for b in group {
            *b = b.reverse_bits() ^ if flag { 0xFF } else { 0 };
        }
    }
}

/// Aligned 10368-symbol frame (hard bits, polarity already resolved) → 640 descrambled bytes.
pub fn decode_frame(frame: &[bool]) -> Vec<u8> {
    let mut bytes = viterbi(&deinterleave(&depermute_strip(frame)));
    descramble(&mut bytes);
    bytes
}

/// Frame number carried in the descrambled stream (spec §3.5): bytes[2]<<8 | bytes[3].
pub fn frame_no(bytes: &[u8]) -> u16 {
    ((bytes[2] as u16) << 8) | bytes[3] as u16
}

// ---- Packet walk (spec §4) ----

/// A walked packet: descriptor, the bytes from the descriptor to the packet end, and whether its
/// check value passed (a failed 0xBD/0xBE must still be seen, to drop its pending buffer, spec §4.1.3).
pub struct Packet<'a> {
    pub desc: u8,
    pub body: &'a [u8],
    pub ok: bool,
}

/// Packet check value (spec §4): two running 8-bit sums over the packet with its last two bytes
/// taken as 0; CB1 = C0 − C1, CB2 = C1 − 2·C0 (mod 256).
pub fn checksum(pkt: &[u8]) -> [u8; 2] {
    let (mut c0, mut c1) = (0u8, 0u8);
    for &b in pkt[..pkt.len().saturating_sub(2)].iter().chain(&[0, 0]) {
        c0 = c0.wrapping_add(b);
        c1 = c1.wrapping_add(c0);
    }
    [c0.wrapping_sub(c1), c1.wrapping_sub(c0.wrapping_mul(2))]
}

/// The stored check value matches, or is 0x0000 ("not computed", spec §4).
fn checksum_ok(pkt: &[u8]) -> bool {
    let stored = &pkt[pkt.len() - 2..];
    stored == [0, 0] || stored == checksum(pkt)
}

/// Walk the 640-byte frame into packets (spec §4 length rules), stopping at 0x00 or the end.
/// Short/medium packets whose check value fails are returned with `ok: false`.
pub fn walk(frame: &[u8]) -> Vec<Packet<'_>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < frame.len() {
        let desc = frame[pos];
        if desc == 0x00 {
            break;
        }
        let len = if desc & 0x80 == 0 {
            (desc & 0x0F) as usize + 1 // short
        } else if desc >> 6 == 0b10 {
            // medium: second byte is a length
            match frame.get(pos + 1) {
                Some(&l) => l as usize + 2,
                None => break,
            }
        } else {
            frame.len() - pos // long / fill: consume the remainder
        };
        if len == 0 || pos + len > frame.len() {
            break;
        }
        let body = &frame[pos..pos + len];
        if desc >> 6 != 0b10 && desc & 0x80 != 0 {
            out.push(Packet { desc, body, ok: true });
            break; // consumed the remainder
        }
        if len >= 2 {
            out.push(Packet { desc, body, ok: checksum_ok(body) });
        }
        pos += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    #[test]
    fn descramble_is_self_inverse_and_deterministic() {
        let mut data: Vec<u8> = (0..FRAME_BYTES).map(|i| (i * 7 + 1) as u8).collect();
        let orig = data.clone();
        descramble(&mut data);
        assert_ne!(data, orig, "descramble must change the data");
        descramble(&mut data);
        assert_eq!(data, orig, "descramble must be its own inverse");

        // All zeros descramble to the spec §3.5 flag table, one 4-byte group per flag.
        const FLAGS: [u8; 20] = [
            0x01, 0x1C, 0x4B, 0x81, 0x92, 0x6E, 0x41, 0x5B, 0x59, 0x61, 0xF6, 0xF5, 0xD1, 0x0D, 0x8F, 0x39, 0x8B,
            0x48, 0xA5, 0x4E,
        ];
        let mut zero = vec![0u8; FRAME_BYTES];
        descramble(&mut zero);
        for (g, group) in zero.chunks(4).enumerate() {
            let flag = FLAGS[g / 8] >> (7 - g % 8) & 1 == 1;
            assert_eq!(group, [if flag { 0xFF } else { 0 }; 4], "group {g}");
        }
        assert_eq!(zero.iter().filter(|&&b| b == 0xFF).count(), 74 * 4);
        // Bytes are sent LSB first.
        let mut one = vec![0u8; FRAME_BYTES];
        one[0] = 0x01;
        descramble(&mut one);
        assert_eq!(one[0], 0x80);
    }

    /// Spec §3.1: the 128 UW symbols in transmission order, and no whole-block shift (half a frame
    /// included) or polarity flip comes within the tolerance.
    #[test]
    fn unique_word_is_doubled_bits_and_not_periodic() {
        let want = "00000000001111111111110011001100111100001111001111110011110011000011000011111100000011001111111100001100110000001111000000001100";
        let uw = uw_bits();
        assert_eq!(uw.iter().map(|&b| if b { '1' } else { '0' }).collect::<String>(), want);
        for shift in 1..BLOCKS {
            for invert in [false, true] {
                let d = (0..UW_SYMS).filter(|&n| (uw[(n + shift * UW_PER_BLOCK) % UW_SYMS] ^ invert) != uw[n]).count();
                assert!(d >= 56, "shift {shift} blocks, inverted {invert}: {d}");
            }
        }
    }

    /// Spec §3.4: the first coded symbol taps u[t], u[t−2], u[t−3], u[t−5], u[t−6]; the second u[t],
    /// u[t−1], u[t−2], u[t−3], u[t−6]. A single 1 bit gives each tap's response in turn.
    #[test]
    fn code_taps_match_the_spec() {
        let coded = synth::conv_encode(&[0x80, 0x00]);
        let first: Vec<u8> = (0..7).map(|t| coded[2 * t] as u8).collect();
        let second: Vec<u8> = (0..7).map(|t| coded[2 * t + 1] as u8).collect();
        assert_eq!(first, [1, 0, 1, 1, 0, 1, 1]);
        assert_eq!(second, [1, 1, 1, 1, 0, 0, 1]);
    }

    #[test]
    fn viterbi_recovers_a_synthetic_coded_block() {
        // 640 known bytes → encode → decode must round-trip exactly on a clean block.
        let bytes: Vec<u8> = (0..FRAME_BYTES).map(|i| (i as u8).wrapping_mul(31).wrapping_add(5)).collect();
        let coded = synth::conv_encode(&bytes);
        assert_eq!(coded.len(), DATA_SYMS);
        assert_eq!(viterbi(&coded), bytes);
    }

    #[test]
    fn viterbi_corrects_a_bit_error() {
        let bytes: Vec<u8> = (0..FRAME_BYTES).map(|i| i as u8).collect();
        let mut coded = synth::conv_encode(&bytes);
        coded[100] = !coded[100]; // a single symbol error the FEC should fix
        coded[101] = !coded[101];
        assert_eq!(viterbi(&coded), bytes);
    }

    #[test]
    fn frame_pipeline_round_trips() {
        let mut bytes = vec![0u8; FRAME_BYTES];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(97).wrapping_add(3);
        }
        let frame = synth::encode_frame(&bytes); // 10368 hard bits, normal polarity
        assert_eq!(frame.len(), FRAME_SYMS);
        assert_eq!(decode_frame(&frame), bytes);

        // UW aligns with distance 0 at offset 0, and inverted polarity is detected too.
        let uw = uw_bits();
        assert_eq!(uw_distance(|p| frame[p], &uw, false), 0);
        let inv: Vec<bool> = frame.iter().map(|b| !b).collect();
        assert_eq!(uw_distance(|p| inv[p], &uw, true), 0);
    }

    #[test]
    fn walk_applies_length_rules() {
        // short (len 3), medium (len value+2), then end 0x00.
        let mut f = vec![0u8; FRAME_BYTES];
        f[0] = 0x02; // short: (0x02 & 0x0F)+1 = 3, check value 0x0000 = not computed
        f[3] = 0xB1; // medium
        f[4] = 0x04; // length byte → packet len 6
        f[5] = 0x02; // service code
        f[6] = 0x11;
        [f[7], f[8]] = checksum(&f[3..9]);
        // 0x00 terminator after the medium packet ends at pos 3+6=9
        let pkts = walk(&f);
        assert_eq!(pkts.len(), 2);
        assert_eq!((pkts[0].desc, pkts[0].body.len()), (0x02, 3));
        assert_eq!((pkts[1].desc, pkts[1].body.len()), (0xB1, 6));
        // A corrupted byte fails the check: that packet is flagged, the walk goes on past it.
        f[6] ^= 0x40;
        let pkts = walk(&f);
        assert_eq!(pkts.len(), 2);
        assert!(pkts[0].ok && !pkts[1].ok);
    }
}
