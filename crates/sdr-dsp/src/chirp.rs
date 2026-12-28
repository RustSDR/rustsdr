//! Swept-chirp detector (item: GNSS band watch). A cheap GPS/GNSS jammer sweeps a tone across tens
//! of megahertz many times a second — a sawtooth in frequency. In the baseband's instantaneous
//! frequency it shows as a value that ramps steadily and then resets, over and over. This finds that
//! pattern and reports how wide the sweep is and how often it repeats. It is deliberately strict —
//! a false "jammer" is worse than a miss — so it needs a clean, fast, repeating ramp.

use num_complex::Complex32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sweep {
    /// How wide the sweep is, in hertz (within the captured band).
    pub span_hz: f64,
    /// How many sweeps per second.
    pub rate_hz: f64,
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Look for a swept-chirp jammer in `iq` sampled at `rate` Hz. Returns the sweep when the
/// instantaneous frequency ramps steadily and resets regularly across the band; None otherwise.
/// shortcut: sorts the whole capture for medians, so keep the input to a short window (the analyser
/// already caps it); switch to a streaming quantile if that ever changes.
pub fn swept_chirp(iq: &[Complex32], rate: f64) -> Option<Sweep> {
    if iq.len() < 512 || rate <= 0.0 {
        return None;
    }
    // Instantaneous frequency (Hz) between consecutive samples.
    let k = rate / std::f64::consts::TAU;
    let f: Vec<f64> = iq
        .windows(2)
        .map(|w| {
            let d = w[1] * w[0].conj();
            (d.im as f64).atan2(d.re as f64) * k
        })
        .collect();
    // Steps between consecutive frequencies: a chirp ramps by a near-constant step, with a big jump
    // each time it wraps round the band.
    let reset = rate * 0.25;
    let mut ramps: Vec<f64> = Vec::new();
    let mut resets = 0usize;
    for w in f.windows(2) {
        let d = w[1] - w[0];
        if d.abs() > reset {
            resets += 1;
        } else {
            ramps.push(d);
        }
    }
    // Needs to repeat (several resets) and to be mostly a clean ramp.
    if resets < 3 || ramps.len() < f.len() * 4 / 5 {
        return None;
    }
    let m = median(&mut ramps.clone());
    if m.abs() < 1e-9 {
        return None; // a steady tone, not a sweep.
    }
    // The ramp must be consistent: spread small next to its step (noise and FM voice are not).
    let mut dev: Vec<f64> = ramps.iter().map(|d| (d - m).abs()).collect();
    if median(&mut dev) > 0.5 * m.abs() {
        return None;
    }
    // How wide it sweeps, and how often (full band crossings per second).
    let mut fs = f.clone();
    fs.sort_by(|a, b| a.total_cmp(b));
    let span = (fs[fs.len() * 19 / 20] - fs[fs.len() / 20]).max(1.0);
    let rate_hz = rate * m.abs() / span;
    // "Many times a second", not a slow drift and not an artefact above the sample rate.
    if !(20.0..=1_000_000.0).contains(&rate_hz) {
        return None;
    }
    Some(Sweep { span_hz: span, rate_hz })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::siggen::{Generator, Signal};

    fn make(signal: Signal, rate: f64, n: usize) -> Vec<Complex32> {
        let mut g = Generator::new(signal, rate, 1.0).unwrap();
        let mut out = vec![Complex32::default(); n];
        g.fill(&mut out);
        out
    }

    #[test]
    fn a_fast_sweep_is_found() {
        let rate = 2.0e6;
        // Sweep across most of the band, 1000 times a second (1 ms period, like a chirp).
        let iq = make(Signal::Sweep { from_hz: -0.8e6, to_hz: 0.8e6, period_s: 0.001 }, rate, 40_000);
        let s = swept_chirp(&iq, rate).expect("a clean fast sweep is a chirp");
        assert!(s.span_hz > 1.0e6, "span {}", s.span_hz);
        assert!((s.rate_hz - 1000.0).abs() < 300.0, "rate {}", s.rate_hz);
    }

    #[test]
    fn a_steady_tone_and_noise_are_not_chirps() {
        let rate = 2.0e6;
        assert!(swept_chirp(&make(Signal::Tone(50_000.0), rate, 40_000), rate).is_none());
        assert!(swept_chirp(&make(Signal::Noise, rate, 40_000), rate).is_none());
    }
}
