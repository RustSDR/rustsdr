//! The LTE turbo code (3GPP TS 36.212 §5.1.3.2): two 8-state recursive systematic encoders,
//! g0 = 1 + D² + D³ (feedback) and g1 = 1 + D + D³, joined by the QPP interleaver, with trellis
//! termination; its rate matching (§5.1.4.1); and an iterative max-log-MAP decoder. Soft values
//! are log-likelihood ratios, positive meaning bit 0, as everywhere in this crate.

/// (K, f1, f2) of the QPP interleaver Π(i) = (f1·i + f2·i²) mod K (TS 36.212 Table 5.1.3-3).
pub const QPP: [(u16, u16, u16); 188] = [
    (40, 3, 10), (48, 7, 12), (56, 19, 42), (64, 7, 16), (72, 7, 18), (80, 11, 20), (88, 5, 22), (96, 11, 24),
    (104, 7, 26), (112, 41, 84), (120, 103, 90), (128, 15, 32), (136, 9, 34), (144, 17, 108), (152, 9, 38), (160, 21, 120),
    (168, 101, 84), (176, 21, 44), (184, 57, 46), (192, 23, 48), (200, 13, 50), (208, 27, 52), (216, 11, 36), (224, 27, 56),
    (232, 85, 58), (240, 29, 60), (248, 33, 62), (256, 15, 32), (264, 17, 198), (272, 33, 68), (280, 103, 210), (288, 19, 36),
    (296, 19, 74), (304, 37, 76), (312, 19, 78), (320, 21, 120), (328, 21, 82), (336, 115, 84), (344, 193, 86), (352, 21, 44),
    (360, 133, 90), (368, 81, 46), (376, 45, 94), (384, 23, 48), (392, 243, 98), (400, 151, 40), (408, 155, 102), (416, 25, 52),
    (424, 51, 106), (432, 47, 72), (440, 91, 110), (448, 29, 168), (456, 29, 114), (464, 247, 58), (472, 29, 118), (480, 89, 180),
    (488, 91, 122), (496, 157, 62), (504, 55, 84), (512, 31, 64), (528, 17, 66), (544, 35, 68), (560, 227, 420), (576, 65, 96),
    (592, 19, 74), (608, 37, 76), (624, 41, 234), (640, 39, 80), (656, 185, 82), (672, 43, 252), (688, 21, 86), (704, 155, 44),
    (720, 79, 120), (736, 139, 92), (752, 23, 94), (768, 217, 48), (784, 25, 98), (800, 17, 80), (816, 127, 102), (832, 25, 52),
    (848, 239, 106), (864, 17, 48), (880, 137, 110), (896, 215, 112), (912, 29, 114), (928, 15, 58), (944, 147, 118), (960, 29, 60),
    (976, 59, 122), (992, 65, 124), (1008, 55, 84), (1024, 31, 64), (1056, 17, 66), (1088, 171, 204), (1120, 67, 140), (1152, 35, 72),
    (1184, 19, 74), (1216, 39, 76), (1248, 19, 78), (1280, 199, 240), (1312, 21, 82), (1344, 211, 252), (1376, 21, 86), (1408, 43, 88),
    (1440, 149, 60), (1472, 45, 92), (1504, 49, 846), (1536, 71, 48), (1568, 13, 28), (1600, 17, 80), (1632, 25, 102), (1664, 183, 104),
    (1696, 55, 954), (1728, 127, 96), (1760, 27, 110), (1792, 29, 112), (1824, 29, 114), (1856, 57, 116), (1888, 45, 354), (1920, 31, 120),
    (1952, 59, 610), (1984, 185, 124), (2016, 113, 420), (2048, 31, 64), (2112, 17, 66), (2176, 171, 136), (2240, 209, 420), (2304, 253, 216),
    (2368, 367, 444), (2432, 265, 456), (2496, 181, 468), (2560, 39, 80), (2624, 27, 164), (2688, 127, 504), (2752, 143, 172), (2816, 43, 88),
    (2880, 29, 300), (2944, 45, 92), (3008, 157, 188), (3072, 47, 96), (3136, 13, 28), (3200, 111, 240), (3264, 443, 204), (3328, 51, 104),
    (3392, 51, 212), (3456, 451, 192), (3520, 257, 220), (3584, 57, 336), (3648, 313, 228), (3712, 271, 232), (3776, 179, 236), (3840, 331, 120),
    (3904, 363, 244), (3968, 375, 248), (4032, 127, 168), (4096, 31, 64), (4160, 33, 130), (4224, 43, 264), (4288, 33, 134), (4352, 477, 408),
    (4416, 35, 138), (4480, 233, 280), (4544, 357, 142), (4608, 337, 480), (4672, 37, 146), (4736, 71, 444), (4800, 71, 120), (4864, 37, 152),
    (4928, 39, 462), (4992, 127, 234), (5056, 39, 158), (5120, 39, 80), (5184, 31, 96), (5248, 113, 902), (5312, 41, 166), (5376, 251, 336),
    (5440, 43, 170), (5504, 21, 86), (5568, 43, 174), (5632, 45, 176), (5696, 45, 178), (5760, 161, 120), (5824, 89, 182), (5888, 323, 184),
    (5952, 47, 186), (6016, 23, 94), (6080, 47, 190), (6144, 263, 480),
];

/// The smallest turbo block size that holds `b` bits.
pub fn block_size(b: usize) -> Option<usize> {
    QPP.iter().map(|q| q.0 as usize).find(|&k| k >= b)
}

/// Π(i) for block size `k`, if `k` is one of the table's.
pub fn interleaver(k: usize) -> Option<Vec<usize>> {
    let &(_, f1, f2) = QPP.iter().find(|q| q.0 as usize == k)?;
    let (f1, f2, k) = (f1 as u64, f2 as u64, k as u64);
    Some((0..k).map(|i| ((f1 * i + f2 * i * i) % k) as usize).collect())
}

/// One step of a constituent encoder in state `s` (bit 0 the newest register): (parity, next).
fn rsc(s: usize, x: u8) -> (u8, usize) {
    let r = |i: usize| (s >> i & 1) as u8;
    let a = x ^ r(1) ^ r(2);
    (a ^ r(0) ^ r(2), (s << 1 | a as usize) & 7)
}

/// The input that drives the encoder in state `s` towards zero (its feedback cancelled).
fn tail_input(s: usize) -> u8 {
    ((s >> 1 ^ s >> 2) & 1) as u8
}

/// Encodes one block of a turbo block size (filler bits as 0): the three streams d(0), d(1),
/// d(2) of K + 4 bits, the last four of each the termination (§5.1.3.2.2).
pub fn encode(c: &[u8]) -> Option<[Vec<u8>; 3]> {
    let k = c.len();
    let pi = interleaver(k)?;
    let run = |input: &mut dyn Iterator<Item = u8>| {
        let (mut s, mut z) = (0, Vec::with_capacity(k));
        for x in input {
            let (p, n) = rsc(s, x);
            z.push(p);
            s = n;
        }
        // Three tail steps: (x, z) each.
        let tail: Vec<(u8, u8)> = (0..3)
            .map(|_| {
                let x = tail_input(s);
                let (p, n) = rsc(s, x);
                s = n;
                (x, p)
            })
            .collect();
        (z, tail)
    };
    let (z1, t1) = run(&mut c.iter().copied());
    let (z2, t2) = run(&mut pi.iter().map(|&i| c[i]));
    let mut d = [c.to_vec(), z1, z2];
    d[0].extend([t1[0].0, t1[1].1, t2[0].0, t2[1].1]);
    d[1].extend([t1[0].1, t1[2].0, t2[0].1, t2[2].0]);
    d[2].extend([t1[1].0, t1[2].1, t2[1].0, t2[2].1]);
    Some(d)
}

/// The systematic and parity soft values of each encoder's three tail steps, from the twelve
/// termination values of the three streams (the inverse of the mapping in [`encode`]).
fn tails(d: [&[f32]; 3], k: usize) -> [[(f32, f32); 3]; 2] {
    let t = |s: usize, i: usize| d[s][k + i];
    [[(t(0, 0), t(1, 0)), (t(2, 0), t(0, 1)), (t(1, 1), t(2, 1))], [(t(0, 2), t(1, 2)), (t(2, 2), t(0, 3)), (t(1, 3), t(2, 3))]]
}

/// Max-log-MAP pass over one constituent code: systematic `sys`, a priori `apr`, parity `par`
/// (K each) and the tail; returns the extrinsic values.
fn bcjr(sys: &[f32], apr: &[f32], par: &[f32], tail: &[(f32, f32); 3]) -> Vec<f32> {
    let k = sys.len();
    let n = k + 3;
    let (s_at, p_at, a_at) = (|i: usize| if i < k { sys[i] } else { tail[i - k].0 }, |i: usize| if i < k { par[i] } else { tail[i - k].1 }, |i: usize| if i < k { apr[i] } else { 0.0 });
    // Branch metric of input x with parity p at step i.
    let gamma = |i: usize, x: u8, p: u8| 0.5 * (if x == 0 { 1.0 } else { -1.0 } * (s_at(i) + a_at(i)) + if p == 0 { 1.0 } else { -1.0 } * p_at(i));
    const NEG: f32 = -1e30;
    let mut alpha = vec![[NEG; 8]; n + 1];
    alpha[0][0] = 0.0;
    for i in 0..n {
        let mut next = [NEG; 8];
        for (s, &a) in alpha[i].iter().enumerate().filter(|(_, a)| **a > NEG) {
            for x in 0..2u8 {
                let (p, ns) = rsc(s, x);
                next[ns] = next[ns].max(a + gamma(i, x, p));
            }
        }
        let m = next.iter().copied().fold(NEG, f32::max);
        alpha[i + 1] = next.map(|v| v - m);
    }
    let mut beta = [NEG; 8];
    beta[0] = 0.0;
    let mut ext = vec![0f32; k];
    for i in (0..n).rev() {
        let mut best = [NEG; 2];
        let mut prev = [NEG; 8];
        for s in 0..8 {
            for x in 0..2u8 {
                let (p, ns) = rsc(s, x);
                let g = gamma(i, x, p);
                prev[s] = prev[s].max(g + beta[ns]);
                best[x as usize] = best[x as usize].max(alpha[i][s] + g + beta[ns]);
            }
        }
        if i < k {
            ext[i] = best[0] - best[1] - sys[i] - apr[i];
        }
        let m = prev.iter().copied().fold(NEG, f32::max);
        beta = prev.map(|v| v - m);
    }
    ext
}

/// Iterative decoding of the three streams of K + 4 soft values each: after every iteration the
/// hard decisions (K bits) go to `done`, and the first it accepts (a CRC) is returned.
pub fn decode(d: [&[f32]; 3], iterations: usize, mut done: impl FnMut(&[u8]) -> bool) -> Option<Vec<u8>> {
    let k = d[0].len().checked_sub(4)?;
    let pi = interleaver(k)?;
    let t = tails(d, k);
    let sys = &d[0][..k];
    let sys2: Vec<f32> = pi.iter().map(|&i| sys[i]).collect();
    let mut apr1 = vec![0f32; k];
    for _ in 0..iterations {
        let e1 = bcjr(sys, &apr1, &d[1][..k], &t[0]);
        // Max-log extrinsic values are over-confident; scaling them is the usual remedy.
        let apr2: Vec<f32> = pi.iter().map(|&i| 0.7 * e1[i]).collect();
        let e2 = bcjr(&sys2, &apr2, &d[2][..k], &t[1]);
        let mut bits = vec![0u8; k];
        for (j, &i) in pi.iter().enumerate() {
            apr1[i] = 0.7 * e2[j];
            bits[i] = u8::from(sys2[j] + apr2[j] + e2[j] < 0.0);
        }
        if done(&bits) {
            return Some(bits);
        }
    }
    None
}

/// Inter-column permutation of the turbo sub-block interleaver (TS 36.212 Table 5.1.4-1).
const P: [usize; 32] = [0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30, 1, 17, 9, 25, 5, 21, 13, 29, 3, 19, 11, 27, 7, 23, 15, 31];

/// The circular buffer of a block of `k` bits with `filler` filler bits (§5.1.4.1.1, 5.1.4.1.2):
/// (stream, index into d) per position, `None` where the buffer holds <NULL>.
fn circular(k: usize, filler: usize) -> Vec<Option<(usize, usize)>> {
    let d = k + 4;
    let r = d.div_ceil(32);
    let kp = 32 * r;
    let nd = kp - d;
    let at = |s: usize, y: usize| (y >= nd && (s == 2 || y - nd >= filler)).then_some((s, y - nd));
    let v = |s: usize, i: usize| {
        let y = P[i / r] + 32 * (i % r);
        at(s, if s == 2 { (y + 1) % kp } else { y })
    };
    (0..kp).map(|i| v(0, i)).chain((0..kp).flat_map(|i| [v(1, i), v(2, i)])).collect()
}

/// Positions in the three streams of the `e` bits sent for redundancy version `rv`.
fn selection(k: usize, filler: usize, e: usize, rv: usize) -> Vec<(usize, usize)> {
    let w = circular(k, filler);
    let r = w.len() / 96;
    let k0 = r * (2 * w.len().div_ceil(8 * r) * rv + 2);
    w.iter().cycle().skip(k0).flatten().take(e).copied().collect()
}

/// Rate matching of one encoded block to `e` bits.
pub fn rate_match(d: &[Vec<u8>; 3], filler: usize, e: usize, rv: usize) -> Vec<u8> {
    selection(d[0].len() - 4, filler, e, rv).into_iter().map(|(s, i)| d[s][i]).collect()
}

/// The inverse: the received soft values summed back into the three streams of a block of `k`
/// bits; filler bits come back as certain zeros.
pub fn rate_recover(e: &[f32], k: usize, filler: usize, rv: usize) -> [Vec<f32>; 3] {
    let mut d = [vec![0f32; k + 4], vec![0f32; k + 4], vec![0f32; k + 4]];
    for ((s, i), &v) in selection(k, filler, e.len(), rv).into_iter().zip(e) {
        d[s][i] += v;
    }
    for s in &mut d[..2] {
        s[..filler].fill(100.0);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(seed: u32, n: usize) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 7 & 1) as u8
            })
            .collect()
    }

    #[test]
    fn table_and_interleaver() {
        assert_eq!(QPP.first(), Some(&(40, 3, 10)));
        assert_eq!(QPP.last(), Some(&(6144, 263, 480)));
        assert_eq!(block_size(41), Some(48));
        assert_eq!(block_size(6145), None);
        for &(k, _, _) in &QPP {
            let mut p = interleaver(k as usize).unwrap();
            p.sort_unstable();
            assert!(p.iter().enumerate().all(|(i, &v)| i == v), "K {k} is not a permutation");
        }
    }

    /// A K = 40 block against a separate reference encoder written from TS 36.212 §5.1.3.2.
    #[test]
    fn known_block() {
        let c: Vec<u8> = (0..40).map(|i| u8::from(i % 3 == 0 || i == 7)).collect();
        let d = encode(&c).unwrap();
        let s = |v: &[u8]| v.iter().map(|b| char::from(b'0' + b)).collect::<String>();
        assert_eq!(s(&d[0]), "10010011010010010010010010010010010010010100");
        assert_eq!(s(&d[1]), "11101110111000001010110011101111000001010111");
        assert_eq!(s(&d[2]), "11000010011000000100111100000000000000010111");
    }

    #[test]
    fn decodes_through_noise_and_rate_matching() {
        let k = 344;
        let filler = 8;
        let mut c = bits(7, k);
        c[..filler].fill(0);
        let d = encode(&c).unwrap();
        let mut rng = 12345u64;
        let mut gauss = || {
            let mut u = || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng >> 11) as f64 / (1u64 << 53) as f64
            };
            let (a, b) = (u().max(1e-12), u());
            ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
        };
        for (rv, e) in [(0, 1200), (2, 900), (1, 1500)] {
            let tx = rate_match(&d, filler, e, rv);
            // About 1 dB Es/N0: the code alone recovers what a hard decision cannot.
            let rx: Vec<f32> = tx.iter().map(|&b| 2.0 * ((1.0 - 2.0 * b as f32) + 0.9 * gauss()) / 0.81).collect();
            let hard_errors = rx.iter().zip(&tx).filter(|(v, b)| (**v < 0.0) != (**b == 1)).count();
            assert!(hard_errors > 20, "{hard_errors}");
            let soft = rate_recover(&rx, k, filler, rv);
            let got = decode([&soft[0], &soft[1], &soft[2]], 8, |b| b == c.as_slice()).unwrap_or_else(|| panic!("rv {rv}"));
            assert_eq!(got, c);
        }
        // Pure noise never matches.
        let rx: Vec<f32> = (0..1200).map(|_| gauss()).collect();
        let soft = rate_recover(&rx, k, filler, 0);
        assert_eq!(decode([&soft[0], &soft[1], &soft[2]], 4, |b| b == c.as_slice()), None);
    }

    #[test]
    fn buffer_has_every_bit_once() {
        let (k, filler) = (40, 4);
        let w = circular(k, filler);
        assert_eq!(w.len(), 3 * 64);
        let mut all: Vec<(usize, usize)> = w.into_iter().flatten().collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 3 * (k + 4) - 2 * filler);
    }
}
