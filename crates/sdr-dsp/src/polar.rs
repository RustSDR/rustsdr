//! Polar codes of 3GPP TS 38.212 §5.3.1 and §5.4.1, as the 5G PBCH uses them (no parity-check
//! bits, no coded-bit interleaving): the code from the reliability sequence, the input
//! interleaver, encoding with rate matching, and a CRC-aided successive-cancellation list
//! decoder (min-sum).

/// Polar sequence Q (Table 5.3.1.2-1): bit indices in ascending reliability.
const Q: [u16; 1024] = [
    0, 1, 2, 4, 8, 16, 32, 3, 5, 64, 9, 6, 17, 10, 18, 128, 12, 33, 65, 20, 256, 34, 24, 36, 7, 129, 66, 512, 11, 40, 68, 130,
    19, 13, 48, 14, 72, 257, 21, 132, 35, 258, 26, 513, 80, 37, 25, 22, 136, 260, 264, 38, 514, 96, 67, 41, 144, 28, 69, 42, 516, 49, 74, 272,
    160, 520, 288, 528, 192, 544, 70, 44, 131, 81, 50, 73, 15, 320, 133, 52, 23, 134, 384, 76, 137, 82, 56, 27, 97, 39, 259, 84, 138, 145, 261, 29,
    43, 98, 515, 88, 140, 30, 146, 71, 262, 265, 161, 576, 45, 100, 640, 51, 148, 46, 75, 266, 273, 517, 104, 162, 53, 193, 152, 77, 164, 768, 268, 274,
    518, 54, 83, 57, 521, 112, 135, 78, 289, 194, 85, 276, 522, 58, 168, 139, 99, 86, 60, 280, 89, 290, 529, 524, 196, 141, 101, 147, 176, 142, 530, 321,
    31, 200, 90, 545, 292, 322, 532, 263, 149, 102, 105, 304, 296, 163, 92, 47, 267, 385, 546, 324, 208, 386, 150, 153, 165, 106, 55, 328, 536, 577, 548, 113,
    154, 79, 269, 108, 578, 224, 166, 519, 552, 195, 270, 641, 523, 275, 580, 291, 59, 169, 560, 114, 277, 156, 87, 197, 116, 170, 61, 531, 525, 642, 281, 278,
    526, 177, 293, 388, 91, 584, 769, 198, 172, 120, 201, 336, 62, 282, 143, 103, 178, 294, 93, 644, 202, 592, 323, 392, 297, 770, 107, 180, 151, 209, 284, 648,
    94, 204, 298, 400, 608, 352, 325, 533, 155, 210, 305, 547, 300, 109, 184, 534, 537, 115, 167, 225, 326, 306, 772, 157, 656, 329, 110, 117, 212, 171, 776, 330,
    226, 549, 538, 387, 308, 216, 416, 271, 279, 158, 337, 550, 672, 118, 332, 579, 540, 389, 173, 121, 553, 199, 784, 179, 228, 338, 312, 704, 390, 174, 554, 581,
    393, 283, 122, 448, 353, 561, 203, 63, 340, 394, 527, 582, 556, 181, 295, 285, 232, 124, 205, 182, 643, 562, 286, 585, 299, 354, 211, 401, 185, 396, 344, 586,
    645, 593, 535, 240, 206, 95, 327, 564, 800, 402, 356, 307, 301, 417, 213, 568, 832, 588, 186, 646, 404, 227, 896, 594, 418, 302, 649, 771, 360, 539, 111, 331,
    214, 309, 188, 449, 217, 408, 609, 596, 551, 650, 229, 159, 420, 310, 541, 773, 610, 657, 333, 119, 600, 339, 218, 368, 652, 230, 391, 313, 450, 542, 334, 233,
    555, 774, 175, 123, 658, 612, 341, 777, 220, 314, 424, 395, 673, 583, 355, 287, 183, 234, 125, 557, 660, 616, 342, 316, 241, 778, 563, 345, 452, 397, 403, 207,
    674, 558, 785, 432, 357, 187, 236, 664, 624, 587, 780, 705, 126, 242, 565, 398, 346, 456, 358, 405, 303, 569, 244, 595, 189, 566, 676, 361, 706, 589, 215, 786,
    647, 348, 419, 406, 464, 680, 801, 362, 590, 409, 570, 788, 597, 572, 219, 311, 708, 598, 601, 651, 421, 792, 802, 611, 602, 410, 231, 688, 653, 248, 369, 190,
    364, 654, 659, 335, 480, 315, 221, 370, 613, 422, 425, 451, 614, 543, 235, 412, 343, 372, 775, 317, 222, 426, 453, 237, 559, 833, 804, 712, 834, 661, 808, 779,
    617, 604, 433, 720, 816, 836, 347, 897, 243, 662, 454, 318, 675, 618, 898, 781, 376, 428, 665, 736, 567, 840, 625, 238, 359, 457, 399, 787, 591, 678, 434, 677,
    349, 245, 458, 666, 620, 363, 127, 191, 782, 407, 436, 626, 571, 465, 681, 246, 707, 350, 599, 668, 790, 460, 249, 682, 573, 411, 803, 789, 709, 365, 440, 628,
    689, 374, 423, 466, 793, 250, 371, 481, 574, 413, 603, 366, 468, 655, 900, 805, 615, 684, 710, 429, 794, 252, 373, 605, 848, 690, 713, 632, 482, 806, 427, 904,
    414, 223, 663, 692, 835, 619, 472, 455, 796, 809, 714, 721, 837, 716, 864, 810, 606, 912, 722, 696, 377, 435, 817, 319, 621, 812, 484, 430, 838, 667, 488, 239,
    378, 459, 622, 627, 437, 380, 818, 461, 496, 669, 679, 724, 841, 629, 351, 467, 438, 737, 251, 462, 442, 441, 469, 247, 683, 842, 738, 899, 670, 783, 849, 820,
    728, 928, 791, 367, 901, 630, 685, 844, 633, 711, 253, 691, 824, 902, 686, 740, 850, 375, 444, 470, 483, 415, 485, 905, 795, 473, 634, 744, 852, 960, 865, 693,
    797, 906, 715, 807, 474, 636, 694, 254, 717, 575, 913, 798, 811, 379, 697, 431, 607, 489, 866, 723, 486, 908, 718, 813, 476, 856, 839, 725, 698, 914, 752, 868,
    819, 814, 439, 929, 490, 623, 671, 739, 916, 463, 843, 381, 497, 930, 821, 726, 961, 872, 492, 631, 729, 700, 443, 741, 845, 920, 382, 822, 851, 730, 498, 880,
    742, 445, 471, 635, 932, 687, 903, 825, 500, 846, 745, 826, 732, 446, 962, 936, 475, 853, 867, 637, 907, 487, 695, 746, 828, 753, 854, 857, 504, 799, 255, 964,
    909, 719, 477, 915, 638, 748, 944, 869, 491, 699, 754, 858, 478, 968, 383, 910, 815, 976, 870, 917, 727, 493, 873, 701, 931, 756, 860, 499, 731, 823, 922, 874,
    918, 502, 933, 743, 760, 881, 494, 702, 921, 501, 876, 847, 992, 447, 733, 827, 934, 882, 937, 963, 747, 505, 855, 924, 734, 829, 965, 938, 884, 506, 749, 945,
    966, 755, 859, 940, 830, 911, 871, 639, 888, 479, 946, 750, 969, 508, 861, 757, 970, 919, 875, 862, 758, 948, 977, 923, 972, 761, 877, 952, 495, 703, 935, 978,
    883, 762, 503, 925, 878, 735, 993, 885, 939, 994, 980, 926, 764, 941, 967, 886, 831, 947, 507, 889, 984, 751, 942, 996, 971, 890, 509, 949, 973, 1000, 892, 950,
    863, 759, 1008, 510, 979, 953, 763, 974, 954, 879, 981, 982, 927, 995, 765, 956, 887, 985, 997, 986, 943, 891, 998, 766, 511, 988, 1001, 951, 1002, 893, 975, 894,
    1009, 955, 1004, 1010, 957, 983, 958, 987, 1012, 999, 1016, 767, 989, 1003, 990, 1005, 959, 1011, 1013, 895, 1006, 1014, 1017, 1018, 991, 1020, 1007, 1015, 1019, 1021, 1022, 1023,
];

/// Interleaving pattern Π_IL^max (Table 5.3.1.1-1).
const PI_IL: [u8; 164] = [
    0, 2, 4, 7, 9, 14, 19, 20, 24, 25, 26, 28, 31, 34, 42, 45, 49, 50, 51, 53, 54, 56, 58, 59, 61, 62, 65, 66, 67, 69, 70, 71, 72, 76, 77, 81, 82, 83, 87, 88, 89,
    91, 93, 95, 98, 101, 104, 106, 108, 110, 111, 113, 115, 118, 119, 120, 122, 123, 126, 127, 129, 132, 134, 138, 139, 140, 1, 3, 5, 8, 10, 15, 21, 27, 29, 32, 35, 43, 46, 52, 55, 57,
    60, 63, 68, 73, 78, 84, 90, 92, 94, 96, 99, 102, 105, 107, 109, 112, 114, 116, 121, 124, 128, 130, 133, 135, 141, 6, 11, 16, 22, 30, 33, 36, 44, 47, 64, 74, 79, 85, 97, 100, 103,
    117, 125, 131, 136, 142, 12, 17, 23, 37, 48, 75, 80, 86, 137, 143, 13, 18, 38, 144, 39, 145, 40, 146, 41, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163,
];

/// Sub-block interleaver pattern P(i) (Table 5.4.1.1-1).
const P: [usize; 32] = [0, 1, 2, 4, 3, 5, 6, 7, 8, 16, 9, 17, 10, 18, 11, 19, 12, 20, 13, 21, 14, 22, 15, 23, 24, 25, 26, 28, 27, 29, 30, 31];

/// A polar code carrying K bits (the CRC included) in E rate-matched bits.
pub struct Polar {
    /// Mother code length N.
    pub n: usize,
    e: usize,
    /// Information bit indices of u, ascending.
    info: Vec<usize>,
    frozen: Vec<bool>,
    /// The input interleaver: c'_k = c[il[k]].
    il: Vec<usize>,
}

impl Polar {
    /// K bits into E, N at most 2^`n_max`; `interleave` is I_IL.
    // shortcut: repetition only (E ≥ N, as on the PBCH); add puncturing and shortening (§5.4.1.1) when a channel with E < N is decoded.
    pub fn new(k: usize, e: usize, n_max: u32, interleave: bool) -> Self {
        Self::try_new(k, e, n_max, interleave).unwrap_or_else(|| panic!("polar code K {k}, E {e} not supported"))
    }

    /// As `new`; `None` for a K and E it does not support (E below N, K above N or above 164).
    pub fn try_new(k: usize, e: usize, n_max: u32, interleave: bool) -> Option<Self> {
        if k == 0 || e < 2 {
            return None;
        }
        let log_e = e.next_power_of_two().trailing_zeros();
        let n1 = if (e as f64) <= 9.0 / 8.0 * (1u64 << (log_e - 1)) as f64 && (k as f64) < 9.0 / 16.0 * e as f64 { log_e - 1 } else { log_e };
        let n2 = (8 * k).next_power_of_two().trailing_zeros();
        let n = 1usize << n1.min(n2).min(n_max).max(5);
        if !(e >= n && k <= n && k <= PI_IL.len()) {
            return None;
        }
        let mut info: Vec<usize> = Q.iter().map(|&q| q as usize).filter(|&q| q < n).rev().take(k).collect();
        info.sort_unstable();
        let mut frozen = vec![true; n];
        info.iter().for_each(|&i| frozen[i] = false);
        let skip = PI_IL.len() - k;
        let il = if interleave { PI_IL.iter().filter(|&&p| p as usize >= skip).map(|&p| p as usize - skip).collect() } else { (0..k).collect() };
        Some(Self { n, e, info, frozen, il })
    }

    /// Position in d of rate-matched bit `k` (sub-block interleaver, then repetition).
    fn j(&self, k: usize) -> usize {
        let (k, b) = (k % self.n, self.n / 32);
        P[k / b] * b + k % b
    }

    /// K bits → E bits.
    pub fn encode(&self, c: &[u8]) -> Vec<u8> {
        let mut d = vec![0u8; self.n];
        for (k, &i) in self.info.iter().enumerate() {
            d[i] = c[self.il[k]];
        }
        // d = u G_N, G_N the n-th Kronecker power of [1 0; 1 1].
        let mut h = 1;
        while h < self.n {
            for i in (0..self.n).step_by(2 * h) {
                for j in i..i + h {
                    d[j] ^= d[j + h];
                }
            }
            h *= 2;
        }
        (0..self.e).map(|k| d[self.j(k)]).collect()
    }

    /// E soft bits (positive = 0) → the K bits of the most likely of `list` paths that pass `ok`.
    pub fn decode(&self, llr: &[f32], list: usize, ok: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
        let (n, m) = (self.n, self.n.trailing_zeros() as usize);
        let mut root = vec![0f32; n];
        for (k, &v) in llr.iter().enumerate().take(self.e) {
            root[self.j(k)] += v;
        }
        let mut alpha: Vec<Vec<f32>> = (0..=m).map(|d| vec![0f32; n >> d]).collect();
        alpha[0] = root;
        let mut paths = vec![Path { alpha, left: (0..=m).map(|d| vec![0u8; n >> d]).collect(), u: Vec::with_capacity(n), pm: 0.0 }];
        for i in 0..n {
            let start = if i == 0 { 1 } else { m - i.trailing_zeros() as usize };
            let lam: Vec<f32> = paths.iter_mut().map(|p| p.descend(i, start, m)).collect();
            if self.frozen[i] {
                for (p, l) in paths.iter_mut().zip(lam) {
                    p.pm += if l < 0.0 { -l } else { 0.0 };
                    p.decide(i, 0, m);
                }
                continue;
            }
            let mut cand: Vec<(f32, usize, u8)> = lam.iter().enumerate().flat_map(|(p, &l)| [0u8, 1].map(|b| (paths[p].pm + if (l < 0.0) != (b == 1) { l.abs() } else { 0.0 }, p, b))).collect();
            cand.sort_by(|a, b| a.0.total_cmp(&b.0));
            cand.truncate(list.max(1));
            paths = cand
                .iter()
                .map(|&(pm, p, b)| {
                    let mut q = paths[p].clone();
                    q.pm = pm;
                    q.decide(i, b, m);
                    q
                })
                .collect();
        }
        paths.sort_by(|a, b| a.pm.total_cmp(&b.pm));
        paths.iter().find_map(|p| {
            let mut c = vec![0u8; self.il.len()];
            for (k, &i) in self.info.iter().enumerate() {
                c[self.il[k]] = p.u[i];
            }
            ok(&c).then_some(c)
        })
    }
}

/// One decoding path: the LLRs and the left siblings' partial sums at each depth of the tree.
#[derive(Clone)]
struct Path {
    alpha: Vec<Vec<f32>>,
    left: Vec<Vec<u8>>,
    u: Vec<u8>,
    pm: f32,
}

impl Path {
    /// LLRs from depth `start` down to leaf `i`; the leaf's LLR.
    fn descend(&mut self, i: usize, start: usize, m: usize) -> f32 {
        for d in start..=m {
            let (up, down) = self.alpha.split_at_mut(d);
            let (prev, cur) = (&up[d - 1], &mut down[0]);
            let half = cur.len();
            if i >> (m - d) & 1 == 1 {
                for j in 0..half {
                    cur[j] = prev[half + j] + if self.left[d][j] == 1 { -prev[j] } else { prev[j] };
                }
            } else {
                for j in 0..half {
                    let (a, b) = (prev[j], prev[half + j]);
                    cur[j] = a.abs().min(b.abs()) * if (a < 0.0) != (b < 0.0) { -1.0 } else { 1.0 };
                }
            }
        }
        self.alpha[m][0]
    }

    /// Leaf `i` is `b`: partial sums up the tree.
    fn decide(&mut self, i: usize, b: u8, m: usize) {
        self.u.push(b);
        let (mut beta, mut d) = (vec![b], m);
        while d > 0 && i >> (m - d) & 1 == 1 {
            beta = self.left[d].iter().zip(&beta).map(|(a, b)| a ^ b).chain(beta.iter().copied()).collect();
            d -= 1;
        }
        if d > 0 {
            self.left[d] = beta;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc_ok(c: &[u8]) -> bool {
        let k = c.len() - 24;
        crate::crc::crc24_bits(c[..k].iter().map(|&b| b == 1), 0xB2_B117, 0) == c[k..].iter().fold(0u32, |v, &b| v << 1 | b as u32)
    }

    fn with_crc(a: &[u8]) -> Vec<u8> {
        let crc = crate::crc::crc24_bits(a.iter().map(|&b| b == 1), 0xB2_B117, 0);
        a.iter().copied().chain((0..24).map(|i| (crc >> (23 - i) & 1) as u8)).collect()
    }

    #[test]
    fn pbch_code_shape_and_tables() {
        let p = Polar::new(56, 864, 9, true);
        assert_eq!(p.n, 512);
        let mut il = p.il.clone();
        il.sort_unstable();
        assert_eq!(il, (0..56).collect::<Vec<_>>());
        let mut q: Vec<u16> = Q.to_vec();
        q.sort_unstable();
        assert!(q.iter().enumerate().all(|(i, &v)| i == v as usize));
        // A smaller code without interleaving: N = 2^ceil(log2(8K)) when E is large.
        assert_eq!(Polar::new(20, 400, 9, false).n, 256);
    }

    #[test]
    fn round_trip_with_noise_and_garbage() {
        let p = Polar::new(56, 864, 9, true);
        let mut x = 0x1234_5678u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for _ in 0..5 {
            let a: Vec<u8> = (0..32).map(|_| (rnd() & 1) as u8).collect();
            let c = with_crc(&a);
            let e = p.encode(&c);
            assert_eq!(e.len(), 864);
            // BPSK at about -3 dB per coded bit: a third of the hard decisions wrong in places.
            let llr: Vec<f32> = e.iter().map(|&b| (1.0 - 2.0 * b as f32) + 1.4 * ((rnd() % 2001) as f32 / 1000.0 - 1.0) * 1.7).collect();
            assert_eq!(p.decode(&llr, 8, crc_ok).as_deref(), Some(&c[..]));
        }
        // Noise only: no path passes the CRC.
        let noise: Vec<f32> = (0..864).map(|_| (rnd() % 2001) as f32 / 1000.0 - 1.0).collect();
        assert_eq!(p.decode(&noise, 8, crc_ok), None);
        // A wrong CRC on a clean code word is never accepted.
        let mut c = with_crc(&[1; 32]);
        c[55] ^= 1;
        let llr: Vec<f32> = p.encode(&c).iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
        assert_eq!(p.decode(&llr, 8, crc_ok), None);
    }
}
