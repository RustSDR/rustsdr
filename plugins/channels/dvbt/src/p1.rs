//! DVB-T2 P1 preamble (ETSI EN 302 755 §9.8): a 1K OFDM symbol 'A' with frequency-shifted copies
//! of its first 542 T ('C', before it) and its last 482 T ('B', after it). Only detected here, to
//! tell DVB-T2 multiplexes apart; S1/S2 are not decoded.

use crate::fec::Prbs15;
use num_complex::{Complex32, Complex64};
use rustfft::FftPlanner;
use std::f64::consts::TAU;

/// Table 68: the 384 active carriers of the 1K symbol.
const CARRIERS: [u16; 384] = [
    44, 45, 47, 51, 54, 59, 62, 64, 65, 66, 70, 75, 78, 80, 81, 82, 84, 85, 87, 88, 89, 90, 94, 96, 97, 98, 102, 107, 110, 112, 113, 114, 116, 117, 119, 120, 121, 122, 124, 125, 127,
    131, 132, 133, 135, 136, 137, 138, 142, 144, 145, 146, 148, 149, 151, 152, 153, 154, 158, 160, 161, 162, 166, 171, 172, 173, 175, 179, 182, 187, 190, 192, 193, 194, 198, 203,
    206, 208, 209, 210, 212, 213, 215, 216, 217, 218, 222, 224, 225, 226, 230, 235, 238, 240, 241, 242, 244, 245, 247, 248, 249, 250, 252, 253, 255, 259, 260, 261, 263, 264, 265,
    266, 270, 272, 273, 274, 276, 277, 279, 280, 281, 282, 286, 288, 289, 290, 294, 299, 300, 301, 303, 307, 310, 315, 318, 320, 321, 322, 326, 331, 334, 336, 337, 338, 340, 341,
    343, 344, 345, 346, 350, 352, 353, 354, 358, 363, 364, 365, 367, 371, 374, 379, 382, 384, 385, 386, 390, 395, 396, 397, 399, 403, 406, 411, 412, 413, 415, 419, 420, 421, 423,
    424, 425, 426, 428, 429, 431, 435, 438, 443, 446, 448, 449, 450, 454, 459, 462, 464, 465, 466, 468, 469, 471, 472, 473, 474, 478, 480, 481, 482, 486, 491, 494, 496, 497, 498,
    500, 501, 503, 504, 505, 506, 508, 509, 511, 515, 516, 517, 519, 520, 521, 522, 526, 528, 529, 530, 532, 533, 535, 536, 537, 538, 542, 544, 545, 546, 550, 555, 558, 560, 561,
    562, 564, 565, 567, 568, 569, 570, 572, 573, 575, 579, 580, 581, 583, 584, 585, 586, 588, 589, 591, 595, 598, 603, 604, 605, 607, 611, 612, 613, 615, 616, 617, 618, 622, 624,
    625, 626, 628, 629, 631, 632, 633, 634, 636, 637, 639, 643, 644, 645, 647, 648, 649, 650, 654, 656, 657, 658, 660, 661, 663, 664, 665, 666, 670, 672, 673, 674, 678, 683, 684,
    689, 692, 696, 698, 699, 701, 702, 703, 704, 706, 707, 708, 712, 714, 715, 717, 718, 719, 720, 722, 723, 725, 726, 727, 729, 733, 734, 735, 736, 738, 739, 740, 744, 746, 747,
    748, 753, 756, 760, 762, 763, 765, 766, 767, 768, 770, 771, 772, 776, 778, 779, 780, 785, 788, 792, 794, 795, 796, 801, 805, 806, 807, 809,
];

/// Table 69, S1 = 000 and S2 = 0000 (T2 SISO; the only pattern the synthesiser sends).
const S1_000: &str = "124721741D482E7B";
const S2_0000: &str = "121D4748212E747B1D1248472E217B7412E247B721D174841DED48B82EDE7B8B";

/// Modulation of the 384 carriers (§9.8.2.2: CSS_S1, CSS_S2, CSS_S1 → DBPSK → scrambled).
fn carriers() -> Vec<f32> {
    let bits = |hex: &str| -> Vec<u8> { hex.chars().flat_map(|c| { let v = c.to_digit(16).unwrap_or(0); (0..4).rev().map(move |i| (v >> i & 1) as u8) }).collect() };
    let seq: Vec<u8> = [bits(S1_000), bits(S2_0000), bits(S1_000)].concat();
    let mut prbs = Prbs15::new("100111001000110");
    let mut d = 1.0;
    seq.iter()
        .map(|&b| {
            if b == 1 {
                d = -d;
            }
            d * (1.0 - 2.0 * prbs.bit() as f32)
        })
        .collect()
}

/// The P1 symbol at the elementary rate (2048 samples, mean power ≈ 1).
pub fn symbol() -> Vec<Complex32> {
    let mut a = vec![Complex32::default(); 1024];
    for (&k, v) in CARRIERS.iter().zip(carriers()) {
        a[(k as usize + 1024 - 426) % 1024] = Complex32::new(v, 0.0);
    }
    FftPlanner::new().plan_fft_inverse(1024).process(&mut a);
    let scale = 1.0 / (384f32).sqrt();
    let shift = |n: usize| Complex32::from_polar(1.0, (TAU * n as f64 / 1024.0) as f32);
    let mut out = Vec::with_capacity(2048);
    out.extend((0..542).map(|n| a[n] * shift(n) * scale));
    out.extend(a.iter().map(|&s| s * scale));
    out.extend((1566..2048).map(|n| a[n - 1024] * shift(n) * scale));
    out
}

/// Strength (0–1) of the best P1 in `x`, sampled at `r` × the elementary rate (r ≤ 1). Both the
/// C–A and the B–A correlations must agree on the position.
pub fn detect(x: &[Complex32], r: f64) -> f64 {
    let (lc, lb, n1) = ((542.0 * r).round() as usize, (482.0 * r).round() as usize, 1024.0 * r);
    let n1i = n1.round() as usize;
    if x.len() < 2 * n1i + 4 {
        return 0.0;
    }
    // s = x shifted down by f_SH (one 1K carrier); the shifted parts then match 'A' exactly.
    let s: Vec<Complex64> = x.iter().enumerate().map(|(n, v)| Complex64::new(v.re as f64, v.im as f64) * Complex64::from_polar(1.0, -TAU * n as f64 / n1)).collect();
    let xc = |n: usize| Complex64::new(x[n].re as f64, x[n].im as f64);
    // Prefix sums of the two lag products and their energies.
    let prefix = |lag: usize, ahead: bool| {
        let len = x.len() - lag;
        let mut p = vec![(Complex64::default(), 0.0); len + 1];
        for m in 0..len {
            let (a, b) = if ahead { (s[m], xc(m + lag)) } else { (s[m + lag], xc(m)) };
            p[m + 1] = (p[m].0 + a * b.conj(), p[m].1 + 0.5 * (a.norm_sqr() + b.norm_sqr()));
        }
        p
    };
    let ca = prefix(lc, true);
    let ba = prefix(lb, false);
    let win = |p: &[(Complex64, f64)], a: usize, len: usize| {
        let (c, e) = (p[a + len].0 - p[a].0, p[a + len].1 - p[a].1);
        if e > 0.0 { c.norm() / e } else { 0.0 }
    };
    let mut best = 0.0f64;
    // P1 starting at n: C = [n, n+lc) against A at +lc; B = [n+lc+n1, +lb) against A at −lb.
    for n in 0..x.len().saturating_sub(lc + n1i + lb + 1) {
        let c = win(&ca, n, lc);
        if c < 0.4 {
            continue;
        }
        let b = win(&ba, n + lc + n1i - lb, lb);
        best = best.max(c.min(b));
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carriers_match_the_worked_example() {
        let c = carriers();
        // EN 302 755 §9.8.2.2 example, S1 = 000, S2 = 0000: c44 = −1, c45 = 1, c47 = −1, c51 = −1,
        // c171 = 1, c172 = −1, c173 = −1, c175 = −1, c683 = 1, c684 = 1, c805..c809 = 1.
        assert_eq!(&c[..4], &[-1.0, 1.0, -1.0, -1.0]);
        assert_eq!((c[63], c[64], c[65], c[66], c[319], c[320]), (1.0, -1.0, -1.0, -1.0, 1.0, 1.0));
        assert_eq!(&c[380..], &[1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn finds_p1_in_noise_at_full_and_partial_rate() {
        let p1 = symbol();
        let mut seed = 7u64;
        let mut noise = |a: f32| {
            let mut u = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 11) as f32 / (1u64 << 53) as f32 - 0.5
            };
            Complex32::new(u() + u() + u(), u() + u() + u()) * a
        };
        let mut x: Vec<Complex32> = (0..20_000).map(|_| noise(0.4)).collect();
        for (i, s) in p1.iter().enumerate() {
            x[7000 + i] += *s;
        }
        assert!(detect(&x, 1.0) > 0.7, "{}", detect(&x, 1.0));
        let quiet: Vec<Complex32> = (0..20_000).map(|_| noise(1.0)).collect();
        assert!(detect(&quiet, 1.0) < 0.4);
        // A quarter-band view, as a narrow receiver sees it (the lags are then not whole samples).
        let mut f = x.clone();
        sdr_dsp::Fir::lowpass(63, 0.11).process(&mut f);
        let dec: Vec<Complex32> = f.iter().step_by(4).copied().collect();
        assert!(detect(&dec, 0.25) > 0.5, "{}", detect(&dec, 0.25));
    }
}
