//! The coherent CPM demodulator: maximum-likelihood sequence detection on the CPM trellis
//! (textbook CPM, as in Anderson, Aulin and Sundberg), where the CPM demod block is a
//! discriminator. For an index h = k/p the carrier's phase takes 2p values (multiples of π/p); a
//! state is that phase and the last L − 1 symbols, and each branch is the waveform the next
//! symbol makes from there. Viterbi keeps the path whose waveforms correlate best with the input,
//! each path tracking the carrier's phase on its own (per-survivor processing).

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_plugin_api::ChannelOutput;
use std::collections::VecDeque;
use std::f64::consts::PI;

type Made = Result<(Box<dyn Block>, f64), String>;

/// How much of a branch's phase error its survivor takes on each symbol.
const PHASE_GAIN: f32 = 0.1;

/// The largest trellis (states × symbols) the block builds.
const MAX_BRANCHES: usize = 8_192;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let id = &spec.id;
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "cpm_coherent" => {
            let baud = spec.num("baud").max(1.0);
            let sps = (rate / baud).round() as usize;
            if sps < 2 || (rate / baud - sps as f64).abs() > 0.01 {
                return Err(format!("{id}: needs a whole number (2 or more) of samples a symbol; the rate before it gives {:.3}", rate / baud));
            }
            let h = spec.num("index");
            let Some((k, p)) = (1..=16).find_map(|p| {
                let k = (h * p as f64).round();
                (k >= 1.0 && (h - k / p as f64).abs() < 1e-3).then_some((k as i64, p as i64))
            }) else {
                return Err(format!("{id}: the index must be a fraction k/p with p up to 16 (0.5, 0.25, 2/3 …)"));
            };
            let levels = [2, 4, 8][spec.choice("levels")];
            let l = (spec.num("length") as u32).clamp(1, 4);
            let q = phase_pulse([2, 0, 1][spec.choice("pulse")], l as usize, sps, spec.num("bt").clamp(0.1, 2.0));
            let t = Trellis::new(k, p, levels, l, sps, &q).ok_or_else(|| format!("{id}: the trellis is too large; use fewer levels or a shorter pulse"))?;
            let depth = (spec.num("depth") as usize).clamp(4, 1_024);
            let skip = (spec.num("offset") as usize).min(sps - 1);
            let (metric, turn) = (vec![0.0; t.states], vec![Complex32::new(1.0, 0.0); t.states]);
            (Box::new(Coherent { t, metric, paths: VecDeque::new(), depth, turn, buf: Vec::new(), skip }), baud)
        }
        other => return Err(format!("{id}: unknown block kind \"{other}\"")),
    };
    Ok(b)
}

/// erf(x) (Abramowitz–Stegun 7.1.26, within 1.5e-7).
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let y = 1.0 - t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429)))) * (-x * x).exp();
    y.copysign(x)
}

/// The phase pulse q at `sps` points a symbol over its L symbols (L·sps + 1 values, from 0 to
/// ½): the integral of the frequency pulse of `pulse` (0 rectangular, 1 raised cosine, 2
/// Gaussian with this BT, centred and cut to L symbols).
pub(crate) fn phase_pulse(pulse: usize, l: usize, sps: usize, bt: f64) -> Vec<f64> {
    let lf = l as f64;
    let sigma = 2f64.ln().sqrt() / (2.0 * PI * bt);
    let phi = |x: f64| 0.5 * (1.0 + erf(x / (sigma * 2f64.sqrt())));
    let g = |t: f64| match pulse {
        0 => 1.0 / (2.0 * lf),
        1 => (1.0 - (2.0 * PI * t / lf).cos()) / (2.0 * lf),
        _ => 0.5 * (phi(t - lf / 2.0 + 0.5) - phi(t - lf / 2.0 - 0.5)),
    };
    // Midpoint rule, 32 steps a sample, scaled so the pulse ends at exactly ½.
    const FINE: usize = 32;
    let dt = 1.0 / (sps * FINE) as f64;
    let mut q = vec![0.0];
    let mut acc = 0.0;
    for j in 0..l * sps {
        for f in 0..FINE {
            acc += g(((j * FINE + f) as f64 + 0.5) * dt) * dt;
        }
        q.push(acc);
    }
    q.iter().map(|v| v * 0.5 / acc).collect()
}

/// Every branch's waveform and next state. State = phase · M^(L−1) + the last L − 1 symbols
/// (the newest in the lowest digit, base M).
struct Trellis {
    states: usize,
    levels: usize,
    sps: usize,
    /// Per state and input: the next state and the waveform's conjugate (`sps` samples).
    next: Vec<usize>,
    wave: Vec<Vec<Complex32>>,
}

impl Trellis {
    fn new(k: i64, p: i64, levels: usize, l: u32, sps: usize, q: &[f64]) -> Option<Self> {
        let corr = levels.pow(l - 1);
        let states = 2 * p as usize * corr;
        if states * levels > MAX_BRANCHES {
            return None;
        }
        let h = k as f64 / p as f64;
        let value = |u: usize| (2 * u) as i64 - (levels as i64 - 1);
        let (mut next, mut wave) = (Vec::new(), Vec::new());
        for s in 0..states {
            let (m, c) = ((s / corr) as i64, s % corr);
            // The earlier symbols still under their pulse, newest first.
            let before: Vec<i64> = (0..l as usize - 1).map(|i| value(c / levels.pow(i as u32) % levels)).collect();
            for u in 0..levels {
                let a = value(u);
                let w = (0..sps)
                    .map(|t| {
                        let tail: f64 = before.iter().enumerate().map(|(i, &b)| b as f64 * q[t + (i + 1) * sps]).sum();
                        let ph = PI * m as f64 / p as f64 + 2.0 * PI * h * (a as f64 * q[t] + tail);
                        Complex32::from_polar(1.0, -ph as f32)
                    })
                    .collect();
                // The symbol whose pulse ends now turns the phase by πh times it.
                let done = if l == 1 { a } else { *before.last().unwrap_or(&a) };
                let m2 = (m + k * done).rem_euclid(2 * p) as usize;
                let c2 = (c * levels + u) % corr;
                next.push(m2 * corr + c2);
                wave.push(w);
            }
        }
        Some(Self { states, levels, sps, next, wave })
    }
}

/// Viterbi on the trellis, one step a symbol; a symbol comes out `depth` symbols late.
struct Coherent {
    t: Trellis,
    metric: Vec<f32>,
    /// Per step, each state's (previous state, input) on its best path; oldest first.
    paths: VecDeque<Vec<(u32, u8)>>,
    depth: usize,
    /// Each survivor's estimate of the carrier's phase, as a turn.
    turn: Vec<Complex32>,
    buf: Vec<Complex32>,
    /// Samples still to skip to line up with the symbol clock.
    skip: usize,
}

impl Coherent {
    fn step(&mut self, r: &[Complex32]) -> Option<f32> {
        let t = &self.t;
        let mut new = vec![f32::NEG_INFINITY; t.states];
        let mut from = vec![(0u32, 0u8); t.states];
        let mut turn = vec![Complex32::new(1.0, 0.0); t.states];
        for s in 0..t.states {
            for u in 0..t.levels {
                let b = s * t.levels + u;
                let corr = r.iter().zip(&t.wave[b]).map(|(x, w)| x * w).sum::<Complex32>() * self.turn[s].conj();
                let v = self.metric[s] + corr.re;
                let n = t.next[b];
                if v > new[n] {
                    new[n] = v;
                    from[n] = (s as u32, u as u8);
                    // Per-survivor phase tracking: the path's carrier turns by a share of what is left.
                    turn[n] = self.turn[s] * Complex32::from_polar(1.0, PHASE_GAIN * corr.arg());
                }
            }
        }
        self.turn = turn;
        let best = new.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        // Kept near 0 so the metrics never lose precision; noise-only input stays finite.
        self.metric = new.iter().map(|v| if v.is_finite() && best.is_finite() { v - best } else { -1e9 }).collect();
        self.paths.push_back(from);
        if self.paths.len() <= self.depth {
            return None;
        }
        let mut s = (0..t.states).max_by(|&a, &b| self.metric[a].total_cmp(&self.metric[b])).unwrap_or(0);
        let mut u = 0;
        for step in self.paths.iter().rev() {
            (s, u) = (step[s].0 as usize, step[s].1);
        }
        self.paths.pop_front();
        Some((2 * u as i32 - (t.levels as i32 - 1)) as f32)
    }
}

impl Block for Coherent {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let skip = self.skip.min(ins[0].c.len());
        self.skip -= skip;
        self.buf.extend(ins[0].c[skip..].iter().map(|s| if s.is_finite() { *s } else { Complex32::default() }));
        let sps = self.t.sps;
        let whole = self.buf.len() / sps * sps;
        for i in (0..whole).step_by(sps) {
            let r: Vec<Complex32> = self.buf[i..i + sps].to_vec();
            if let Some(a) = self.step(&r) {
                outs[0].r.push(a);
            }
        }
        self.buf.drain(..whole);
    }
}

#[cfg(test)]
mod tests {
    use super::phase_pulse;
    use crate::tests::{cplx, runs, spec};
    use crate::{Buf, blocks};
    use num_complex::Complex32;
    use serde_json::{Value, json};
    use std::f64::consts::PI;

    fn rnd(seed: u32) -> impl FnMut() -> u32 {
        let mut x = seed;
        move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        }
    }

    /// Complex Gaussian noise of this RMS (Box–Muller).
    fn noise(seed: u32, rms: f32) -> impl FnMut() -> Complex32 {
        let mut r = rnd(seed);
        move || {
            let u = (r() as f32 + 1.0) / (u32::MAX as f32 + 2.0);
            let v = r() as f32 / u32::MAX as f32;
            Complex32::from_polar(rms * (-u.ln()).sqrt(), std::f32::consts::TAU * v)
        }
    }

    /// CPM of `a` through the phase pulse `q` (L·sps + 1 points), turned by `turn` radians, with noise.
    fn modulate(a: &[i64], h: f64, q: &[f64], sps: usize, turn: f64, rms: f32) -> Vec<Complex32> {
        let l = (q.len() - 1) / sps;
        let mut n = noise(5, rms);
        (0..a.len() * sps)
            .map(|i| {
                let (sym, t) = (i / sps, i % sps);
                let ph: f64 = (0..=sym).map(|j| a[j] as f64 * q[((sym - j) * sps + t).min(l * sps)]).sum::<f64>();
                Complex32::from_polar(1.0, (2.0 * PI * h * ph + turn) as f32) + n()
            })
            .collect()
    }

    fn demod(p: Value, rate: f64, x: &[Complex32]) -> Vec<f32> {
        let chunks: Vec<[Buf; 1]> = x.chunks(777).map(|c| [cplx(c)]).collect();
        let ins: Vec<&[Buf]> = chunks.iter().map(|c| c.as_slice()).collect();
        runs("cpm_coherent", p, rate, &ins).into_iter().flat_map(|mut o| o.remove(0).r).collect()
    }

    fn wrong(got: &[f32], a: &[i64], from: usize) -> usize {
        got.iter().zip(a).skip(from).filter(|(g, a)| **g as i64 != **a).count()
    }

    #[test]
    fn cpm_coherent_decodes_msk_cpfsk_and_gmsk() {
        let mut r = rnd(9);
        // MSK and 4-level CPFSK (h = 1/4) with a straight-line phase, independent of the block's pulse code.
        for (levels, h, choice, rms) in [(2i64, 0.5, "2", 0.9f32), (4, 0.25, "4", 0.5)] {
            let a: Vec<i64> = (0..2_000).map(|_| 2 * (r() % levels as u32) as i64 - (levels - 1)).collect();
            let q: Vec<f64> = (0..=8).map(|t| t as f64 / 16.0).collect();
            let x = modulate(&a, h, &q, 8, 1.0, rms);
            let got = demod(json!({ "baud": 1_200, "index": h, "levels": choice, "pulse": "rectangular", "length": 1 }), 9_600.0, &x);
            assert_eq!(got.len(), a.len() - 32);
            assert!(wrong(&got, &a, 1) <= 2, "{levels} levels: {} wrong", wrong(&got, &a, 1));
        }
        // GMSK, BT 0.3 over 3 symbols, through the same noise.
        let a: Vec<i64> = (0..2_000).map(|_| if r() & 1 == 1 { 1 } else { -1 }).collect();
        let x = modulate(&a, 0.5, &phase_pulse(2, 3, 8, 0.3), 8, -0.4, 0.8);
        let got = demod(json!({ "baud": 1_200, "index": 0.5, "pulse": "gaussian", "length": 3, "bt": 0.3 }), 9_600.0, &x);
        assert!(wrong(&got, &a, 3) <= 2, "GMSK: {} wrong", wrong(&got, &a, 3));
    }

    #[test]
    fn cpm_coherent_bad_input() {
        let mut n = noise(3, 1.0);
        let x: Vec<Complex32> = (0..8_000).map(|_| n()).chain([Complex32::new(f32::NAN, 0.0)]).collect();
        let got = demod(json!({ "baud": 1_000 }), 8_000.0, &x);
        assert!(got.iter().all(|v| v.abs() == 1.0) && got.len() == 1_000 - 32, "noise gives symbols, never NaN");
        let err = |p: Value, rate: f64| blocks::make(&spec("cpm_coherent", p), rate).err().unwrap();
        assert!(err(json!({ "baud": 1_000 }), 7_500.0).contains("whole number"));
        assert!(err(json!({ "index": 0.29 }), 9_600.0).contains("fraction"));
        assert!(err(json!({ "index": 0.0625, "levels": "8", "length": 4 }), 9_600.0).contains("too large"));
    }
}
