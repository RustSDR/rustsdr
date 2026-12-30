//! Wavelet denoising: a discrete wavelet transform (Haar or Daubechies, periodic at the block's
//! ends) of each block of samples, soft thresholding of the detail coefficients at the universal
//! threshold σ·√(2 ln N) (σ from the median of the finest details), and the inverse transform.
//! Noise spreads thinly over every coefficient while a signal gathers in a few large ones, so
//! shrinking the small ones removes noise and keeps edges that a low-pass would smear.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_plugin_api::ChannelOutput;

type Made = Result<(Box<dyn Block>, f64), String>;

/// Scaling (low-pass) filters, orthonormal: Haar, Daubechies with 4 taps (db2) and with 8 (db4).
const HAAR: [f32; 2] = [std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2];
const DB2: [f32; 4] = [0.482_962_9, 0.836_516_3, 0.224_143_87, -0.129_409_52];
const DB4: [f32; 8] = [0.230_377_81, 0.714_846_57, 0.630_880_8, -0.027_983_77, -0.187_034_81, 0.030_841_38, 0.032_883_01, -0.010_597_4];

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "wavelet_denoise" => {
            let h: &'static [f32] = [&HAAR[..], &DB2, &DB4][spec.choice("wavelet")];
            let size = (spec.num("size") as usize).clamp(64, 65_536).next_power_of_two();
            // The coarsest level still holds a whole filter.
            let most = (size / h.len()).ilog2() as usize;
            let levels = (spec.num("levels") as usize).clamp(1, most);
            let d = Denoise { h, levels, size, scale: spec.num("threshold").max(0.0) as f32, buf: Vec::new(), tmp: Vec::new() };
            (Box::new(d), rate)
        }
        _ => return crate::net::make(spec, rate),
    };
    Ok(b)
}

/// The wavelet (high-pass) filter of scaling filter `h`: g[k] = (−1)^k · h[L − 1 − k].
fn g(h: &[f32], k: usize) -> f32 {
    let v = h[h.len() - 1 - k];
    if k.is_multiple_of(2) { v } else { -v }
}

/// `levels` steps of the periodic DWT in place: each step splits the first `len` values into
/// `len/2` approximations then `len/2` details, and goes on with the approximations.
fn forward(x: &mut [f32], h: &[f32], levels: usize, tmp: &mut Vec<f32>) {
    let mut len = x.len();
    for _ in 0..levels {
        let half = len / 2;
        tmp.clear();
        tmp.resize(len, 0.0);
        for i in 0..half {
            for k in 0..h.len() {
                let s = x[(2 * i + k) % len];
                tmp[i] += h[k] * s;
                tmp[half + i] += g(h, k) * s;
            }
        }
        x[..len].copy_from_slice(tmp);
        len = half;
    }
}

/// Undoes `forward`: the transform is orthonormal, so its inverse is its transpose.
fn inverse(x: &mut [f32], h: &[f32], levels: usize, tmp: &mut Vec<f32>) {
    let mut len = x.len() >> (levels - 1);
    for _ in 0..levels {
        let half = len / 2;
        tmp.clear();
        tmp.resize(len, 0.0);
        for i in 0..half {
            for k in 0..h.len() {
                tmp[(2 * i + k) % len] += h[k] * x[i] + g(h, k) * x[half + i];
            }
        }
        x[..len].copy_from_slice(tmp);
        len *= 2;
    }
}

// shortcut: blocks are transformed one by one, periodic at their ends, so a step at a block edge leaks a little; overlap blocks if that shows.
struct Denoise {
    h: &'static [f32],
    levels: usize,
    size: usize,
    /// Times the universal threshold; 0 passes the signal unchanged.
    scale: f32,
    buf: Vec<f32>,
    tmp: Vec<f32>,
}
impl Denoise {
    fn block(&mut self, x: &mut [f32]) {
        forward(x, self.h, self.levels, &mut self.tmp);
        let n = x.len();
        // σ from the finest details, where a smooth signal leaves almost nothing but noise.
        let mut fine: Vec<f32> = x[n / 2..].iter().map(|v| v.abs()).collect();
        let mid = fine.len() / 2;
        let sigma = *fine.select_nth_unstable_by(mid, f32::total_cmp).1 / 0.6745;
        let t = self.scale * sigma * (2.0 * (n as f32).ln()).sqrt();
        let approx = n >> self.levels;
        for v in &mut x[approx..] {
            *v = v.signum() * (v.abs() - t).max(0.0);
        }
        inverse(x, self.h, self.levels, &mut self.tmp);
    }
}
impl Block for Denoise {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.buf.extend_from_slice(&ins[0].r);
        let mut done = 0;
        while self.buf.len() - done >= self.size {
            let mut x = self.buf[done..done + self.size].to_vec();
            self.block(&mut x);
            outs[0].r.extend_from_slice(&x);
            done += self.size;
        }
        self.buf.drain(..done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{real, runs};
    use serde_json::json;

    #[test]
    fn filters_are_orthonormal_and_the_transform_inverts() {
        for h in [&HAAR[..], &DB2, &DB4] {
            // Unit energy, sum √2, and orthogonal to themselves moved by an even number of taps.
            assert!((h.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-5);
            assert!((h.iter().sum::<f32>() - std::f32::consts::SQRT_2).abs() < 1e-5);
            for m in (2..h.len()).step_by(2) {
                assert!(h.iter().zip(&h[m..]).map(|(a, b)| a * b).sum::<f32>().abs() < 1e-5);
            }
            let x: Vec<f32> = (0..256).map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0).collect();
            let (mut y, mut tmp) = (x.clone(), Vec::new());
            forward(&mut y, h, 5, &mut tmp);
            // Orthonormal: the energy is kept.
            assert!((y.iter().map(|v| v * v).sum::<f32>() / x.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-4);
            inverse(&mut y, h, 5, &mut tmp);
            assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-4));
        }
    }

    #[test]
    fn wavelet_denoise_cleans_a_noisy_signal() {
        // A slow sine with a step: smooth parts and an edge, under noise of σ 0.2.
        let n = 8_192;
        let clean: Vec<f32> = (0..n).map(|i| (i as f32 / 300.0).sin() + if (n / 3..n / 2).contains(&i) { 1.0 } else { 0.0 }).collect();
        let mut rng = crate::stream::Rng::default();
        let noisy: Vec<f32> = clean.iter().map(|&c| c + rng.gauss().re * 0.2 * std::f32::consts::SQRT_2).collect();
        let mse = |y: &[f32]| y.iter().zip(&clean).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() / y.len() as f32;
        let before = mse(&noisy);
        for w in ["haar", "db2", "db4"] {
            let pieces: Vec<Vec<Buf>> = noisy.chunks(1_000).map(|c| vec![real(c)]).collect();
            let ins: Vec<&[Buf]> = pieces.iter().map(|v| v.as_slice()).collect();
            let y: Vec<f32> = runs("wavelet_denoise", json!({ "wavelet": w, "levels": 5, "size": 1024 }), 48e3, &ins).into_iter().flat_map(|mut o| o.remove(0).r).collect();
            assert_eq!(y.len(), n);
            let gain = 10.0 * (before / mse(&y)).log10();
            assert!(gain > 8.0, "{w}: {gain:.1} dB");
        }
        // Threshold 0: the signal comes out as it went in.
        let same = runs("wavelet_denoise", json!({ "wavelet": "db4", "threshold": 0 }), 48e3, &[&[real(&noisy[..2048])]]).remove(0).remove(0).r;
        assert!(same.iter().zip(&noisy).all(|(a, b)| (a - b).abs() < 1e-4));
    }
}
