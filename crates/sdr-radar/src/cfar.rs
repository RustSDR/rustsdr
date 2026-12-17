//! Two-dimensional cell-averaging CFAR (Richards, *Fundamentals of Radar Signal Processing*, ch. 6):
//! a cell is a detection when its power exceeds the mean of the training ring around it by
//! `threshold_db`, and it is the largest cell within its guard window (one detection per peak).

use crate::Map;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Detection {
    /// Delay, samples (bistatic range = delay · c / fs).
    pub delay: usize,
    /// Doppler bin in the map (dopplers / 2 = 0 Hz).
    pub doppler: usize,
    pub snr_db: f32,
}

/// `guard` and `train` are half-widths in cells as (delay, Doppler).
pub fn cfar(
    map: &Map,
    guard: (usize, usize),
    train: (usize, usize),
    threshold_db: f32,
) -> Vec<Detection> {
    let (h, w) = (map.delays, map.dopplers);
    // Summed-area table: box sums in O(1).
    let mut sat = vec![0f64; (h + 1) * (w + 1)];
    for d in 0..h {
        for k in 0..w {
            sat[(d + 1) * (w + 1) + k + 1] =
                map.at(d, k) as f64 + sat[d * (w + 1) + k + 1] + sat[(d + 1) * (w + 1) + k]
                    - sat[d * (w + 1) + k];
        }
    }
    // Sum and cell count of the box centred on (d, k) with half-widths (a, b), clipped to the map.
    let boxsum = |d: usize, k: usize, a: usize, b: usize| {
        let (d0, d1) = (d.saturating_sub(a), (d + a + 1).min(h));
        let (k0, k1) = (k.saturating_sub(b), (k + b + 1).min(w));
        let s = sat[d1 * (w + 1) + k1] - sat[d0 * (w + 1) + k1] - sat[d1 * (w + 1) + k0]
            + sat[d0 * (w + 1) + k0];
        (s, ((d1 - d0) * (k1 - k0)) as f64)
    };
    let gain = 10f64.powf(threshold_db as f64 / 10.0);
    let mut out = Vec::new();
    for d in 0..h {
        for k in 0..w {
            let p = map.at(d, k) as f64;
            let (outer, no) = boxsum(d, k, guard.0 + train.0, guard.1 + train.1);
            let (inner, ni) = boxsum(d, k, guard.0, guard.1);
            if no <= ni {
                continue;
            }
            let noise = (outer - inner) / (no - ni);
            if p <= gain * noise || noise <= 0.0 {
                continue;
            }
            let peak = (d.saturating_sub(guard.0)..(d + guard.0 + 1).min(h)).all(|dd| {
                (k.saturating_sub(guard.1)..(k + guard.1 + 1).min(w))
                    .all(|kk| (dd, kk) == (d, k) || (map.at(dd, kk) as f64) < p)
            });
            if peak {
                out.push(Detection {
                    delay: d,
                    doppler: k,
                    snr_db: (10.0 * (p / noise).log10()) as f32,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::scene;
    use crate::{caf, eca};

    #[test]
    fn cfar_finds_exactly_the_target() {
        let (fs, batch, batches) = (1e6, 1000, 128);
        let step = fs / (batch * batches) as f64;
        let (x, s) = scene(batch * batches, fs, 37, -9.0 * step, 4);
        let m = caf(&x, &eca(&x, &s, 16), fs, batch, 64);
        let det = cfar(&m, (2, 3), (4, 8), 15.0);
        eprintln!("{det:?}");
        assert_eq!(det.len(), 1, "{det:?}");
        assert_eq!((det[0].delay, det[0].doppler), (37, m.dopplers / 2 - 9));
        assert!(det[0].snr_db > 25.0);
    }
}
