//! α-β tracker on bistatic range (Kalata 1984 / Brookner, *Tracking and Kalman Filtering Made
//! Easy*): predict range by range rate, correct both from the nearest detection in the gate.
//! Nearest-neighbour association; tracks are confirmed after `CONFIRM` hits and dropped after
//! `MISSES` consecutive misses.

use serde::Serialize;

const CONFIRM: u32 = 3;
const MISSES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Track {
    pub id: u32,
    /// Bistatic range, m.
    pub range_m: f64,
    /// Bistatic range rate, m/s (negative = closing).
    pub rate_m_s: f64,
    pub hits: u32,
    pub misses: u32,
    pub confirmed: bool,
}

pub struct Tracker {
    pub alpha: f64,
    pub beta: f64,
    /// Association gate, m.
    pub gate_m: f64,
    tracks: Vec<Track>,
    next_id: u32,
}

impl Tracker {
    pub fn new(alpha: f64, beta: f64, gate_m: f64) -> Self {
        Self {
            alpha,
            beta,
            gate_m,
            tracks: Vec::new(),
            next_id: 1,
        }
    }

    /// One CPI: `meas` is (bistatic range m, range rate m/s from Doppler), `dt` the time since the last.
    pub fn update(&mut self, meas: &[(f64, f64)], dt: f64) -> &[Track] {
        let mut used = vec![false; meas.len()];
        for t in &mut self.tracks {
            let pred = t.range_m + t.rate_m_s * dt;
            let best = meas
                .iter()
                .enumerate()
                .filter(|(i, m)| !used[*i] && (m.0 - pred).abs() < self.gate_m)
                .min_by(|a, b| (a.1.0 - pred).abs().total_cmp(&(b.1.0 - pred).abs()));
            match best {
                Some((i, m)) => {
                    used[i] = true;
                    let res = m.0 - pred;
                    t.range_m = pred + self.alpha * res;
                    t.rate_m_s += self.beta * res / dt;
                    t.hits += 1;
                    t.misses = 0;
                    t.confirmed |= t.hits >= CONFIRM;
                }
                None => {
                    t.range_m = pred;
                    t.misses += 1;
                }
            }
        }
        self.tracks.retain(|t| t.misses < MISSES);
        for (m, _) in meas.iter().zip(&used).filter(|(_, u)| !**u) {
            self.tracks.push(Track {
                id: self.next_id,
                range_m: m.0,
                rate_m_s: m.1,
                hits: 1,
                misses: 0,
                confirmed: false,
            });
            self.next_id += 1;
        }
        &self.tracks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::Rng;

    #[test]
    fn follows_a_moving_target() {
        let mut rng = Rng(5);
        let mut tr = Tracker::new(0.5, 0.2, 1500.0);
        let (r0, v, dt) = (20_000.0, -120.0, 1.0);
        let mut last = Vec::new();
        for k in 0..30 {
            let truth = r0 + v * dt * k as f64;
            let mut meas = Vec::new();
            if k % 7 != 3 {
                // a missed detection now and then, ±60 m noise, Doppler-derived rate ±10 m/s
                meas.push((
                    truth + 120.0 * (rng.uniform() as f64 - 0.5),
                    v + 20.0 * (rng.uniform() as f64 - 0.5),
                ));
            }
            // a false alarm somewhere else every CPI
            meas.push((5_000.0 + 40_000.0 * rng.uniform() as f64, 0.0));
            last = tr.update(&meas, dt).to_vec();
        }
        let truth = r0 + v * 29.0;
        // False alarms may briefly form short tracks; only the target lives the whole run.
        let t: Vec<_> = last.iter().filter(|t| t.confirmed && t.hits > 20).collect();
        assert_eq!(t.len(), 1, "{last:?}");
        assert_eq!(t[0].id, 1);
        assert!((t[0].range_m - truth).abs() < 60.0, "{:?}", t[0]);
        assert!((t[0].rate_m_s - v).abs() < 10.0, "{:?}", t[0]);
    }
}
