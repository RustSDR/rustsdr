//! The station ID on the slow-data carriers (`docs/waveform.md`, "Slow data"): a 28-bit callsign
//! and a 15-bit grid, CRC-11, a rate-1/2 K=7 tail-biting code, a 12-bit sync word, interleaved
//! over 120 bits that repeat every 4.8 s.

use crate::ID_BLOCK;
use sdr_dsp::viterbi::Viterbi;

const A1: &[u8] = b" 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const A4: &[u8] = b" ABCDEFGHIJKLMNOPQRSTUVWXYZ";
pub(crate) const SYNC: [u8; 12] = [1, 1, 1, 0, 0, 0, 1, 0, 0, 1, 0, 1];
const INFO: usize = 43;
const CRC: usize = 11;
const K: usize = INFO + CRC;
/// No grid.
const NO_GRID: u32 = 32_400;
const G1: u8 = 0o133;
const G2: u8 = 0o171;

fn pack_call(call: &str) -> Option<u32> {
    let u = call.trim().to_ascii_uppercase().into_bytes();
    let n = u.len();
    let off = if n >= 3 && u[2].is_ascii_digit() {
        0
    } else if n >= 2 && u[1].is_ascii_digit() {
        1
    } else {
        return None;
    };
    if n + off > 6 {
        return None;
    }
    let mut c = [b' '; 6];
    c[off..off + n].copy_from_slice(&u);
    let at = |a: &[u8], ch: u8| a.iter().position(|&x| x == ch).map(|i| i as u32);
    let (i0, i1, i2) = (at(A1, c[0])?, at(&A1[1..], c[1])?, at(&A1[1..], c[2])?);
    if i2 > 9 {
        return None;
    }
    c[3..].iter().try_fold((i0 * 36 + i1) * 10 + i2, |v, &ch| Some(v * 27 + at(A4, ch)?))
}

fn unpack_call(mut v: u32) -> String {
    let mut s = [b' '; 6];
    for i in (3..6).rev() {
        s[i] = A4[(v % 27) as usize];
        v /= 27;
    }
    s[2] = b'0' + (v % 10) as u8;
    v /= 10;
    s[1] = A1[1 + (v % 36) as usize];
    v /= 36;
    s[0] = if v < 37 { A1[v as usize] } else { b'?' };
    String::from_utf8_lossy(&s).trim().to_string()
}

fn pack_grid(g: &str) -> u32 {
    let g = g.as_bytes();
    if g.len() < 4 {
        return NO_GRID;
    }
    let (a, b) = ((g[0] | 32).wrapping_sub(b'a'), (g[1] | 32).wrapping_sub(b'a'));
    if a > 17 || b > 17 || !g[2].is_ascii_digit() || !g[3].is_ascii_digit() {
        return NO_GRID;
    }
    (a as u32 * 18 + b as u32) * 100 + (g[2] - b'0') as u32 * 10 + (g[3] - b'0') as u32
}

fn unpack_grid(v: u32) -> String {
    if v >= NO_GRID {
        return String::new();
    }
    let c = |x: u32, base: u8| (base + x as u8) as char;
    [c(v / 1800, b'A'), c(v / 100 % 18, b'A'), c(v % 100 / 10, b'0'), c(v % 10, b'0')].iter().collect()
}

/// x^11 + x^9 + x^8 + x^7 + x^2 + 1, start 0, result XOR 0x5A5 (so idle all-zero is no block).
fn crc(bits: &[u8]) -> u32 {
    let mut r = 0u32;
    for &b in bits {
        r ^= (b as u32) << (CRC - 1);
        r = if r & 1 << (CRC - 1) != 0 { (r << 1) ^ 0x385 } else { r << 1 } & ((1 << CRC) - 1);
    }
    r ^ 0x5A5
}

fn parity(v: u32) -> u8 {
    (v.count_ones() & 1) as u8
}

/// The 120 transmitted bits (as ±1, 0 sent as +1) for a callsign and grid, already interleaved;
/// `None` for a callsign that cannot be sent (up to two characters, a digit, up to three letters).
pub fn encode(call: &str, grid: &str) -> Option<[f32; ID_BLOCK]> {
    let (c, g) = (pack_call(call)?, pack_grid(grid));
    let mut info = [0u8; K];
    (0..28).for_each(|i| info[i] = (c >> (27 - i) & 1) as u8);
    (0..15).for_each(|i| info[28 + i] = (g >> (14 - i) & 1) as u8);
    let r = crc(&info[..INFO]);
    (0..CRC).for_each(|i| info[INFO + i] = (r >> (CRC - 1 - i) & 1) as u8);
    let mut cw = [0u8; ID_BLOCK];
    cw[..12].copy_from_slice(&SYNC);
    let mut state = info[K - 6..].iter().fold(0u32, |s, &b| ((s << 1) | b as u32) & 0x3F);
    for (i, &b) in info.iter().enumerate() {
        let reg = (state << 1) | b as u32;
        cw[12 + 2 * i] = parity(reg & G1 as u32);
        cw[12 + 2 * i + 1] = parity(reg & G2 as u32);
        state = reg & 0x3F;
    }
    let mut out = [0.0; ID_BLOCK];
    for (i, &b) in cw.iter().enumerate() {
        out[(i * 49) % ID_BLOCK] = 1.0 - 2.0 * b as f32;
    }
    Some(out)
}

/// Looks for a block in the accumulated soft bits (`acc[n]`: positive is 0, summed over every
/// repeat, written from wherever the receiver started): tries the six best sync positions and
/// returns (callsign, grid) when the CRC holds.
pub(crate) fn decode(acc: &[f32; ID_BLOCK]) -> Option<(String, String)> {
    let at = |i: usize, a: usize| acc[((i * 49) % ID_BLOCK + 3 * a) % ID_BLOCK];
    let mut score: Vec<f32> = (0..ID_BLOCK / 3).map(|a| (0..12).map(|i| at(i, a) * (1.0 - 2.0 * SYNC[i] as f32)).sum()).collect();
    for _ in 0..6 {
        let a = (0..score.len()).max_by(|&x, &y| score[x].total_cmp(&score[y]))?;
        score[a] = f32::NEG_INFINITY;
        let llr: Vec<f32> = (12..ID_BLOCK).map(|i| at(i, a)).collect();
        // Tail-biting: three laps round the block, the middle one kept.
        let mut v = Viterbi::new(G1, G2);
        for _ in 0..3 {
            for &[a, b] in llr.as_chunks::<2>().0 {
                v.push(-a, -b);
            }
        }
        let m = v.metric();
        let best = (0..64).max_by(|&x, &y| m[x].total_cmp(&m[y])).unwrap_or(0);
        let mut all = Vec::new();
        v.traceback(best, 0, &mut all);
        let bits = &all[K..2 * K];
        let got = bits[INFO..].iter().fold(0u32, |c, &b| (c << 1) | b as u32);
        if crc(&bits[..INFO]) != got {
            continue;
        }
        let call = bits[..28].iter().fold(0u32, |c, &b| (c << 1) | b as u32);
        let grid = bits[28..INFO].iter().fold(0u32, |c, &b| (c << 1) | b as u32);
        if call >= 37 * 36 * 10 * 27 * 27 * 27 {
            continue;
        }
        return Some((unpack_call(call), unpack_grid(grid)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_and_grids_round_trip() {
        for c in ["W1AW", "K1ABC", "OZ1RST", "G4X", "9A1AA"] {
            assert_eq!(unpack_call(pack_call(c).unwrap()), c);
        }
        assert_eq!(pack_call("TOOLONG1"), None);
        assert_eq!(pack_call("ABC"), None);
        assert_eq!(unpack_grid(pack_grid("FN31")), "FN31");
        assert_eq!(unpack_grid(pack_grid("")), "");
    }

    /// A block read from any starting point, with a few bits flipped and the rest weak, decodes.
    #[test]
    fn a_noisy_block_decodes_from_any_start() {
        let tx = encode("W1AW", "FN31").unwrap();
        let mut acc = [0.0; ID_BLOCK];
        for (n, a) in acc.iter_mut().enumerate() {
            // The receiver started 21 bits into the block; every 13th bit is wrong.
            let b = tx[(n + 21) % ID_BLOCK];
            *a = if n % 13 == 0 { -0.5 * b } else { 0.7 * b };
        }
        assert_eq!(decode(&acc), Some(("W1AW".into(), "FN31".into())));
        assert_eq!(decode(&[1.0; ID_BLOCK]), None, "idle bits are no station");
    }
}
