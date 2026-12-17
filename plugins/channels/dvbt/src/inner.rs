//! Inner interleaving (EN 300 744 §4.3.4, non-hierarchical): bit demultiplexing into v streams,
//! six 126-bit block interleavers, and the per-symbol carrier permutation H(q).

use crate::ofdm::Mode;

const SHIFT: [usize; 6] = [0, 63, 105, 42, 21, 84];

/// H(q) of the symbol interleaver (§4.3.4.2, tables 3a/3b).
pub fn symbol_permutation(mode: Mode) -> Vec<usize> {
    let (nr, nmax) = (mode.fft().trailing_zeros() as usize, mode.cells());
    // R' bit j moves to R bit perm[j] (tables 3a/3b, R' bit positions listed from the MSB).
    let (perm, taps): (&[usize], &[usize]) = match mode {
        Mode::K2 => (&[4, 3, 9, 6, 2, 8, 1, 5, 7, 0], &[0, 3]),
        Mode::K8 => (&[7, 1, 4, 2, 9, 6, 8, 10, 0, 3, 11, 5], &[0, 1, 4, 6]),
    };
    let mut h = Vec::with_capacity(nmax);
    let mut r = 0usize;
    for i in 0..1usize << nr {
        r = match i {
            0 | 1 => 0,
            2 => 1,
            _ => (r >> 1) | (taps.iter().fold(0, |a, &t| a ^ (r >> t & 1)) << (nr - 2)),
        };
        let v = (i % 2) << (nr - 1) | (0..nr - 1).map(|j| (r >> j & 1) << perm[j]).sum::<usize>();
        if v < nmax {
            h.push(v);
        }
    }
    h
}

/// Bit stream `x` (v × 126 bits per block, any number of blocks) → v-bit words, y0 first in each.
pub fn bit_interleave(x: &[u8], v: usize) -> Vec<u8> {
    let mut words = vec![0u8; x.len()];
    for (blk, xs) in x.chunks_exact(126 * v).enumerate() {
        let base = blk * 126 * v;
        for (di, &bit) in xs.iter().enumerate() {
            let (e, d) = demux(di, v);
            // a_{e,w} = b_{e,H_e(w)}: bit d of stream e lands at w with H_e(w) = d.
            let w = (d + 126 - SHIFT[e]) % 126;
            words[base + w * v + e] = bit;
        }
    }
    words
}

/// Inverse of [`bit_interleave`] on soft values.
pub fn bit_deinterleave(y: &[f32], v: usize, out: &mut Vec<f32>) {
    for ys in y.chunks_exact(126 * v) {
        out.extend((0..126 * v).map(|di| {
            let (e, d) = demux(di, v);
            ys[(d + 126 - SHIFT[e]) % 126 * v + e]
        }));
    }
}

/// Input bit `di` of a block → (stream e, bit number within the stream's 126).
fn demux(di: usize, v: usize) -> (usize, usize) {
    let h = v / 2;
    ((di % v) / h + 2 * (di % h), di / v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_permutation_is_a_permutation() {
        for mode in [Mode::K2, Mode::K8] {
            let mut h = symbol_permutation(mode);
            assert_eq!(h.len(), mode.cells());
            h.sort();
            assert!(h.iter().enumerate().all(|(i, &v)| i == v), "{mode:?}");
        }
        // The first addresses for 2K, worked by hand from the recursion: i = 0..3 give R = 0, 0, 1<<4, ...
        let h = symbol_permutation(Mode::K2);
        assert_eq!(&h[..3], &[0, 1024, 16]);
    }

    #[test]
    fn bit_interleaver_round_trip_and_demux_order() {
        for v in [2, 4, 6] {
            let x: Vec<u8> = (0..126 * v * 3).map(|i| ((i * 7 + i / 5) % 3 == 0) as u8).collect();
            let y = bit_interleave(&x, v);
            let soft: Vec<f32> = y.iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
            let mut back = Vec::new();
            bit_deinterleave(&soft, v, &mut back);
            assert_eq!(back.iter().map(|&s| (s < 0.0) as u8).collect::<Vec<_>>(), x);
        }
        // 16-QAM: x0→b0, x1→b2, x2→b1, x3→b3 (§4.3.4.1).
        assert_eq!((0..4).map(|d| demux(d, 4).0).collect::<Vec<_>>(), [0, 2, 1, 3]);
        assert_eq!((0..6).map(|d| demux(d, 6).0).collect::<Vec<_>>(), [0, 2, 4, 1, 3, 5]);
    }
}
