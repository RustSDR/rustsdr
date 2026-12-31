//! Signal generator for the transmitter: carrier, tones, two-tone, linear sweep, chirp, white
//! noise and modulated audio ([`Baseband`]) as IQ blocks at a given sample rate, never above a
//! given peak level.

pub use crate::modulate::{Baseband, Refused};
use crate::Resampler;
use num_complex::Complex32;
use std::f64::consts::TAU;

#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    /// An unmodulated carrier at the centre.
    Carrier,
    /// One tone this many Hz from the centre.
    Tone(f64),
    /// Two tones at these offsets, each at half the level.
    TwoTone(f64, f64),
    /// From one offset to the other, linearly, over `period_s`, then again. A chirp is a fast sweep.
    Sweep { from_hz: f64, to_hz: f64, period_s: f64 },
    /// White Gaussian noise across the whole sample rate.
    Noise,
    /// Voice, a digital mode's audio or a keyed carrier, modulated and resampled to the IQ rate
    /// (`crate::modulate`; `sdr_txmodes::parse` builds them from text).
    Baseband(Baseband),
    /// A message `times` times, each followed by `gap_s` of silence (the transmitter off); 0 times
    /// is until stopped, an endless signal the transmission's length bounds (see [`Signal::fit_s`]).
    Repeat { signal: Box<Signal>, times: u32, gap_s: f64 },
}

/// A chirp's period: 1 ms.
pub const CHIRP_S: f64 = 1e-3;

impl Signal {
    /// `carrier`, `tone:HZ`, `two-tone:HZ,HZ`, `sweep:FROM,TO` (over 1 s), `chirp:FROM,TO` (over
    /// 1 ms) or `noise`. Offsets are plain Hz, negative below the centre.
    pub fn parse(s: &str) -> Result<Self, String> {
        let (kind, args) = s.split_once(':').unwrap_or((s, ""));
        let nums: Vec<f64> = if args.is_empty() { Vec::new() } else { args.split(',').map(|a| a.trim().parse::<f64>().map_err(|_| format!("not a number of Hz: {a}"))).collect::<Result<_, _>>()? };
        Ok(match (kind, nums.as_slice()) {
            ("carrier", []) => Signal::Carrier,
            ("tone", [f]) => Signal::Tone(*f),
            ("two-tone", [a, b]) => Signal::TwoTone(*a, *b),
            ("sweep", [a, b]) => Signal::Sweep { from_hz: *a, to_hz: *b, period_s: 1.0 },
            ("chirp", [a, b]) => Signal::Sweep { from_hz: *a, to_hz: *b, period_s: CHIRP_S },
            ("noise", []) => Signal::Noise,
            _ => return Err(format!("unknown signal {s}: use carrier, tone:HZ, two-tone:HZ,HZ, sweep:FROM,TO, chirp:FROM,TO or noise")),
        })
    }

    /// The signal lies within the centre ± this, Hz.
    pub fn half_width_hz(&self, rate: f64) -> f64 {
        match self {
            Signal::Carrier => 0.0,
            Signal::Tone(f) => f.abs(),
            Signal::TwoTone(a, b) => a.abs().max(b.abs()),
            Signal::Sweep { from_hz, to_hz, .. } => from_hz.abs().max(to_hz.abs()),
            Signal::Noise => rate / 2.0,
            Signal::Baseband(b) => b.half_width_hz,
            Signal::Repeat { signal, .. } => signal.half_width_hz(rate),
        }
    }

    /// The over-the-air transmit modes that may not send it; the signal generator's are sent in every mode.
    pub fn refused(&self) -> Refused {
        match self {
            Signal::Baseband(b) => b.refused,
            Signal::Repeat { signal, .. } => signal.refused(),
            _ => Refused::default(),
        }
    }

    /// A broadcast test signal, which the transmit gate sends only into a cable or dummy load.
    pub fn conducted_only(&self) -> bool {
        self.refused() == Refused::CONDUCTED_ONLY
    }

    /// How long the signal lasts, s; `None` for the endless test signals and a repeat until stopped.
    pub fn duration_s(&self) -> Option<f64> {
        match self {
            Signal::Baseband(b) => Some(b.duration_s()),
            Signal::Repeat { times: 0, .. } => None,
            Signal::Repeat { signal, times, gap_s } => signal.duration_s().map(|d| f64::from(*times) * (d + gap_s)),
            _ => None,
        }
    }

    /// The length to send when at most `wanted_s` is asked for: a message's own length, an endless
    /// test signal (a broadcast one too) `wanted_s`, and a message repeated until stopped as many
    /// whole rounds as fit (so the length's end never cuts a message), or why none fits.
    pub fn fit_s(&self, wanted_s: f64) -> Result<f64, String> {
        match (self, self.duration_s()) {
            (_, Some(d)) => Ok(d),
            (Signal::Repeat { signal, gap_s, .. }, None) if !self.conducted_only() => {
                let round = signal.duration_s().unwrap_or(0.0) + gap_s;
                let rounds = (wanted_s / round + 1e-9).floor();
                if rounds < 1.0 {
                    return Err(format!("one round of the repeat takes {round:.1} s, more than the {wanted_s:.1} s to send"));
                }
                Ok(rounds * round)
            }
            _ => Ok(wanted_s),
        }
    }
}

/// Zeros after a baseband's end, to push its last samples through the resampler.
const FLUSH: usize = 64;

/// A [`Baseband`] resampled to the IQ rate, block by block.
struct Upsampler {
    re: Resampler,
    im: Resampler,
    /// Next baseband sample to resample.
    pos: usize,
    i: Vec<f32>,
    q: Vec<f32>,
    /// Next of `i`/`q` to send.
    at: usize,
    /// FM: radians per sample at full swing, and the phase.
    step: f64,
    phase: f64,
}

pub struct Generator {
    signal: Signal,
    rate: f64,
    level: f32,
    phase: [f64; 2],
    /// Samples since the start (the sweep's position).
    n: u64,
    rng: u64,
    up: Option<Upsampler>,
    rep: Option<Box<Repeat>>,
}

/// A [`Signal::Repeat`] under way: each round lasts exactly the message plus the gap, so the whole
/// takes the length the gate was told (a message's resampler tail runs into the gap).
struct Repeat {
    inner: Generator,
    /// Samples per round, samples into this one, and rounds left.
    period: usize,
    at: usize,
    left: u32,
}

impl Generator {
    /// `level` is the peak amplitude, 0–1 of full scale. Every offset must lie inside ± rate / 2.
    pub fn new(signal: Signal, rate: f64, level: f32) -> Result<Self, String> {
        if !(rate > 0.0 && rate.is_finite()) || !(0.0..=1.0).contains(&level) {
            return Err("the rate must be positive and the level 0–1".into());
        }
        if signal.half_width_hz(rate) > rate / 2.0 {
            return Err(format!("{signal:?} does not fit in {} Hz of bandwidth (± half the sample rate)", rate));
        }
        if matches!(signal, Signal::Sweep { period_s, .. } if period_s * rate < 2.0 || period_s.is_nan()) {
            return Err("a sweep needs at least two samples per period".into());
        }
        let up = match &signal {
            Signal::Baseband(b) => Some(Upsampler {
                re: Resampler::new(b.rate, rate),
                im: Resampler::new(b.rate, rate),
                pos: 0,
                i: Vec::new(),
                q: Vec::new(),
                at: 0,
                step: TAU * b.fm_deviation_hz.unwrap_or(0.0) / rate,
                phase: 0.0,
            }),
            _ => None,
        };
        let rep = match &signal {
            Signal::Repeat { signal: inner, times, gap_s } => {
                let d = inner.duration_s().ok_or("only a message can be repeated, not an endless signal")?;
                if !(gap_s.is_finite() && *gap_s >= 0.0) {
                    return Err("the gap must be 0 s or more".into());
                }
                let period = (((d + gap_s) * rate).round() as usize).max(1);
                // Until stopped: more rounds than any transmission's timeout allows.
                let left = if *times == 0 { u32::MAX } else { *times };
                Some(Box::new(Repeat { inner: Generator::new((**inner).clone(), rate, level)?, period, at: 0, left }))
            }
            _ => None,
        };
        Ok(Self { signal, rate, level, phase: [0.0; 2], n: 0, rng: 0x9E37_79B9_7F4A_7C15, up, rep })
    }

    fn step(&mut self, i: usize, hz: f64) -> Complex32 {
        let p = self.phase[i];
        self.phase[i] = (p + TAU * hz / self.rate) % TAU;
        Complex32::new(p.cos() as f32, p.sin() as f32)
    }

    /// A uniform number in (0, 1] (xorshift64).
    fn uniform(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 11) as f64 + 1.0) / (1u64 << 53) as f64
    }

    /// Fills `out` and returns how many samples it wrote: all of them, until a [`Baseband`] ends.
    pub fn fill(&mut self, out: &mut [Complex32]) -> usize {
        let level = self.level;
        if let (Some(up), Signal::Baseband(b)) = (&mut self.up, &self.signal) {
            return up.fill(b, level, out);
        }
        if let (Some(r), Signal::Repeat { signal, .. }) = (&mut self.rep, &self.signal) {
            let mut n = 0;
            while n < out.len() && r.left > 0 {
                let k = (r.period - r.at).min(out.len() - n);
                let got = r.inner.fill(&mut out[n..n + k]);
                out[n + got..n + k].fill(Complex32::default());
                (n, r.at) = (n + k, r.at + k);
                if r.at == r.period {
                    (r.at, r.left) = (0, r.left - 1);
                    r.inner = Generator::new((**signal).clone(), self.rate, level).expect("built once already");
                }
            }
            return n;
        }
        for s in out.iter_mut() {
            *s = match self.signal {
                Signal::Carrier => Complex32::new(level, 0.0),
                Signal::Tone(f) => self.step(0, f) * level,
                Signal::TwoTone(a, b) => (self.step(0, a) + self.step(1, b)) * (level / 2.0),
                Signal::Sweep { from_hz, to_hz, period_s } => {
                    let len = (period_s * self.rate).round() as u64;
                    let f = from_hz + (to_hz - from_hz) * (self.n % len) as f64 / len as f64;
                    self.step(0, f) * level
                }
                Signal::Noise => {
                    // Box-Muller; rms a third of the peak, the rare peaks beyond it clipped.
                    let (r, a) = ((-2.0 * self.uniform().ln()).sqrt() * level as f64 / 3.0 / 2f64.sqrt(), TAU * self.uniform());
                    let c = |v: f64| (v as f32).clamp(-level, level);
                    Complex32::new(c(r * a.cos()), c(r * a.sin()))
                }
                Signal::Baseband(_) | Signal::Repeat { .. } => unreachable!("generated above"),
            };
            self.n += 1;
        }
        out.len()
    }
}

impl Upsampler {
    fn fill(&mut self, b: &Baseband, level: f32, out: &mut [Complex32]) -> usize {
        let fm = b.fm_deviation_hz.is_some();
        let mut n = 0;
        while n < out.len() {
            if self.at == self.i.len() {
                let end = b.samples.len() + FLUSH;
                if self.pos >= end {
                    break;
                }
                let to = (self.pos + 256).min(end);
                let (re, im): (Vec<f32>, Vec<f32>) = (self.pos..to).map(|k| b.samples.get(k).map_or((0.0, 0.0), |c| (c.re, c.im))).unzip();
                self.pos = to;
                self.at = 0;
                self.i.clear();
                self.q.clear();
                self.re.process(&re, &mut self.i);
                if !fm {
                    self.im.process(&im, &mut self.q);
                }
                continue;
            }
            let k = self.at;
            self.at += 1;
            out[n] = if fm {
                self.phase = (self.phase + self.step * self.i[k] as f64) % TAU;
                Complex32::new(self.phase.cos() as f32, self.phase.sin() as f32) * level
            } else {
                // The resampler may overshoot full scale a little between samples.
                let c = Complex32::new(self.i[k], self.q[k]);
                c / c.norm().max(1.0) * level
            };
            n += 1;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustfft::FftPlanner;

    const RATE: f64 = 1e6;
    const N: usize = 4096;

    /// Power per FFT bin, bin 0 = DC, negative frequencies in the upper half.
    fn spectrum(s: Signal) -> Vec<f32> {
        let mut g = Generator::new(s, RATE, 0.8).unwrap();
        let mut b = vec![Complex32::default(); N];
        g.fill(&mut b);
        FftPlanner::new().plan_fft_forward(N).process(&mut b);
        b.iter().map(|c| c.norm_sqr()).collect()
    }

    fn bin(hz: f64) -> usize {
        ((hz / RATE * N as f64).round() as i64).rem_euclid(N as i64) as usize
    }

    fn peaks(p: &[f32], k: usize) -> Vec<usize> {
        let mut i: Vec<usize> = (0..p.len()).collect();
        i.sort_by(|a, b| p[*b].total_cmp(&p[*a]));
        let mut top = i[..k].to_vec();
        top.sort();
        top
    }

    #[test]
    fn tones_land_on_their_bins() {
        assert_eq!(peaks(&spectrum(Signal::Carrier), 1), [0]);
        assert_eq!(peaks(&spectrum(Signal::Tone(125e3)), 1), [bin(125e3)]);
        assert_eq!(peaks(&spectrum(Signal::Tone(-62_500.0)), 1), [bin(-62_500.0)]);
        let two = spectrum(Signal::TwoTone(-125e3, 250e3));
        assert_eq!(peaks(&two, 2), [bin(250e3), bin(-125e3)]);
        assert!((two[bin(250e3)] / two[bin(-125e3)] - 1.0).abs() < 0.01, "equal tones");
    }

    #[test]
    fn sweep_covers_its_span_and_stays_at_level() {
        // Over one 4096-sample period from -200 to +200 kHz the power spreads across that span only.
        let p = spectrum(Signal::Sweep { from_hz: -200e3, to_hz: 200e3, period_s: N as f64 / RATE });
        let total: f32 = p.iter().sum();
        let inside: f32 = (0..N).filter(|&k| { let f = if k < N / 2 { k as f64 } else { k as f64 - N as f64 } * RATE / N as f64; f.abs() <= 210e3 }).map(|k| p[k]).sum();
        assert!(inside / total > 0.98, "{}", inside / total);
        let mut g = Generator::new(Signal::Sweep { from_hz: 0.0, to_hz: 100e3, period_s: CHIRP_S }, RATE, 0.5).unwrap();
        let mut b = vec![Complex32::default(); 2000];
        g.fill(&mut b);
        assert!(b.iter().all(|s| (s.norm() - 0.5).abs() < 1e-4));
        // Instantaneous frequency halfway through the first chirp: 50 kHz.
        let f = (b[501] * b[500].conj()).arg() as f64 * RATE / TAU;
        assert!((f - 50e3).abs() < 200.0, "{f}");
        // The next period starts again at 0 Hz.
        let f = (b[1001] * b[1000].conj()).arg() as f64 * RATE / TAU;
        assert!(f.abs() < 200.0, "{f}");
    }

    #[test]
    fn noise_is_flat_and_never_above_the_level() {
        let mut g = Generator::new(Signal::Noise, RATE, 0.6).unwrap();
        let mut b = vec![Complex32::default(); 1 << 16];
        g.fill(&mut b);
        assert!(b.iter().all(|s| s.re.abs() <= 0.6 && s.im.abs() <= 0.6));
        let rms = (b.iter().map(|s| s.norm_sqr()).sum::<f32>() / b.len() as f32).sqrt();
        assert!((rms - 0.2).abs() < 0.01, "{rms}");
        // Each quarter of the band holds about a quarter of the power.
        FftPlanner::new().plan_fft_forward(b.len()).process(&mut b);
        let q: Vec<f32> = b.chunks(b.len() / 4).map(|c| c.iter().map(|s| s.norm_sqr()).sum()).collect();
        let mean = q.iter().sum::<f32>() / 4.0;
        assert!(q.iter().all(|x| (x / mean - 1.0).abs() < 0.1), "{q:?}");
    }

    #[test]
    fn parse_and_refuse() {
        assert_eq!(Signal::parse("tone:1000"), Ok(Signal::Tone(1000.0)));
        assert_eq!(Signal::parse("two-tone:-700,1900"), Ok(Signal::TwoTone(-700.0, 1900.0)));
        assert_eq!(Signal::parse("chirp:-1e5,1e5"), Ok(Signal::Sweep { from_hz: -1e5, to_hz: 1e5, period_s: CHIRP_S }));
        assert_eq!(Signal::parse("noise").unwrap().half_width_hz(2e6), 1e6);
        for bad in ["tone", "tone:x", "two-tone:5", "carrier:3", "square"] {
            assert!(Signal::parse(bad).is_err(), "{bad}");
        }
        assert!(Generator::new(Signal::Tone(600e3), RATE, 0.5).is_err(), "beyond Nyquist");
        assert!(Generator::new(Signal::Carrier, RATE, 1.5).is_err());
    }
}
