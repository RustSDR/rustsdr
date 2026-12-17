//! Direct-path and clutter cancellation: subtract from the surveillance channel its least-squares
//! fit onto delayed copies of the reference (ECA, Colone et al. 2009), or an adaptive NLMS filter.

use num_complex::Complex64;
use sdr_core::Complex32;

fn c64(z: Complex32) -> Complex64 {
    Complex64::new(z.re as f64, z.im as f64)
}

/// ECA with `taps` zero-Doppler taps (delays 0..taps samples). Returns the cleaned surveillance.
/// shortcut: no Doppler-shifted taps and no batching (ECA-B/ECA-S); add them if slowly moving clutter (sea, rain) remains.
pub fn eca(reference: &[Complex32], surveillance: &[Complex32], taps: usize) -> Vec<Complex32> {
    let n = reference.len().min(surveillance.len());
    let (x, s) = (&reference[..n], &surveillance[..n]);
    if taps == 0 || n <= taps {
        return s.to_vec();
    }
    // Normal equations R w = p. R[i][j] = Σ x*[k-i] x[k-j] = a(i-j) with a(l) = Σ x*[k] x[k+l]
    // (Toeplitz; the few edge samples it miscounts do not matter for n ≫ taps).
    let a: Vec<Complex64> = (0..taps)
        .map(|l| (0..n - l).map(|k| c64(x[k]).conj() * c64(x[k + l])).sum())
        .collect();
    let p: Vec<Complex64> = (0..taps)
        .map(|i| (i..n).map(|k| c64(x[k - i]).conj() * c64(s[k])).sum())
        .collect();
    let r = |i: usize, j: usize| if i >= j { a[i - j] } else { a[j - i].conj() };
    let load = a[0].re * 1e-9; // diagonal loading keeps the solve stable on narrowband references (FM)
    let mut m: Vec<Vec<Complex64>> = (0..taps)
        .map(|i| {
            let mut row: Vec<Complex64> = (0..taps).map(|j| r(i, j)).collect();
            row[i] += load;
            row.push(p[i]);
            row
        })
        .collect();
    let w = solve(&mut m);
    (0..n)
        .map(|k| {
            let fit: Complex64 = (0..taps.min(k + 1)).map(|i| w[i] * c64(x[k - i])).sum();
            let e = c64(s[k]) - fit;
            Complex32::new(e.re as f32, e.im as f32)
        })
        .collect()
}

/// Gaussian elimination with partial pivoting on an augmented matrix [A | b].
fn solve(m: &mut [Vec<Complex64>]) -> Vec<Complex64> {
    let n = m.len();
    for c in 0..n {
        let piv = (c..n)
            .max_by(|&i, &j| m[i][c].norm().total_cmp(&m[j][c].norm()))
            .unwrap_or(c);
        m.swap(c, piv);
        if m[c][c].norm() == 0.0 {
            continue;
        }
        let (top, rest) = m.split_at_mut(c + 1);
        let pivot = &top[c];
        for row in rest {
            let f = row[c] / pivot[c];
            for (x, p) in row[c..].iter_mut().zip(&pivot[c..]) {
                *x -= f * p;
            }
        }
    }
    let mut w = vec![Complex64::default(); n];
    for c in (0..n).rev() {
        let acc: Complex64 = (c + 1..n).map(|k| m[c][k] * w[k]).sum();
        w[c] = if m[c][c].norm() == 0.0 {
            Complex64::default()
        } else {
            (m[c][n] - acc) / m[c][c]
        };
    }
    w
}

/// Normalised LMS with `taps` taps and step `mu` (0 < mu < 2; ~0.1 typical). Adapts sample by
/// sample, so it tracks slowly changing clutter but cancels less deeply than ECA.
pub fn nlms(
    reference: &[Complex32],
    surveillance: &[Complex32],
    taps: usize,
    mu: f32,
) -> Vec<Complex32> {
    let n = reference.len().min(surveillance.len());
    let mut w = vec![Complex32::default(); taps];
    let mut energy = 0f32;
    (0..n)
        .map(|k| {
            energy += reference[k].norm_sqr();
            if k >= taps {
                energy -= reference[k - taps].norm_sqr();
            }
            let tap = |i: usize| {
                if k >= i {
                    reference[k - i]
                } else {
                    Complex32::default()
                }
            };
            let y: Complex32 = (0..taps).map(|i| w[i] * tap(i)).sum();
            let e = surveillance[k] - y;
            let g = mu / (energy.max(0.0) + 1e-6);
            for (i, wi) in w.iter_mut().enumerate() {
                *wi += tap(i).conj() * e * g;
            }
            e
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::scene3;

    /// Direct path + clutter power in, over what cancellation leaves of it (output minus the
    /// target + noise it should keep), in dB.
    fn suppression(s: &[Complex32], e: &[Complex32], rest: &[Complex32]) -> f64 {
        let p =
            |v: &mut dyn Iterator<Item = Complex32>| v.map(|z| z.norm_sqr() as f64).sum::<f64>();
        let before = p(&mut s.iter().zip(rest).map(|(a, b)| a - b));
        let left = p(&mut e.iter().zip(rest).map(|(a, b)| a - b));
        10.0 * (before / left).log10()
    }

    #[test]
    fn eca_removes_direct_path_and_clutter() {
        let (x, s, rest) = scene3(1 << 16, 1e6, 37, 31.25, 1);
        let e = eca(&x, &s, 16);
        let db = suppression(&s, &e, &rest);
        eprintln!("ECA direct-path + clutter suppression {db:.1} dB");
        assert!(db > 30.0, "{db}");
    }

    #[test]
    fn nlms_cancels_direct_path() {
        let (x, s, rest) = scene3(1 << 16, 1e6, 37, 31.25, 2);
        let e = nlms(&x, &s, 16, 0.05);
        let h = e.len() / 2; // after convergence
        let db = suppression(&s[h..], &e[h..], &rest[h..]);
        eprintln!("NLMS direct-path + clutter suppression {db:.1} dB");
        assert!(db > 20.0, "{db}");
    }
}
