//! RF front end: complex baseband → pulse trains.
//!
//! OOK path: magnitude envelope, noise-floor tracking, adaptive threshold with hysteresis (half the
//! burst's peak, at least 12 dB over the noise). FSK path: while a carrier is present, the
//! instantaneous frequency is sliced around the middle of its recent min/max, high = mark. Both give
//! the same pulse-train type: alternating mark/gap widths in µs, first a mark, last the closing gap.

use sdr_core::Complex32;

/// Bursts with fewer pulses are noise, unless a protocol row accepts fewer (its pulse-count gate
/// is its own minimum, Linear Delta-3: 16): such short bursts go only to those rows, never raw.
pub const MIN_PULSES: usize = 20;
/// The shortest burst any protocol row accepts.
static SHORTEST: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::decoders::shortest().min(MIN_PULSES));
/// Longer bursts are cut (the longest documented frames, ERT IDM meter readings, have ~1100 pulses).
pub const MAX_PULSES: usize = 2048;
/// Envelope / frequency smoothing time constant (µs).
const SMOOTH_US: f64 = 4.0;
/// Noise floor = the quietest of the last `NOISE_BLOCKS` mean levels over `NOISE_BLOCK_US`, so bursts
/// (which always leave quiet blocks around them) do not lift it, but a lasting change does.
const NOISE_BLOCK_US: f64 = 1_000.0;
const NOISE_BLOCKS: usize = 128;
/// Lowest noise floor, so digital silence does not make every bit of noise a burst.
const NOISE_MIN: f32 = 1e-5;
/// Peak-level decay time constant (µs).
const PEAK_US: f64 = 10_000.0;
/// FSK min/max tracker decay time constant (µs).
const FSK_SPAN_US: f64 = 5_000.0;
/// The FSK burst ends after the carrier has been gone this long (µs).
const FSK_HANG_US: f64 = 100.0;
/// Smallest FSK deviation considered a signal (Hz).
const FSK_MIN_DEV_HZ: f64 = 5_000.0;
/// DC-removal time constant (µs). A zero-IF radio's centre spike (and any LO leak) inside the
/// channel adds to every sample and buries OOK pulses under a constant level; carriers more than
/// a few Hz off it pass untouched.
const DC_US: f64 = 20_000.0;
/// Shorter FSK marks or spaces are glitches (µs).
const FSK_MIN_PULSE_US: f64 = 6.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Burst {
    /// µs, alternating mark/gap, starting with a mark; the last entry is the closing gap.
    pub pulses: Vec<u32>,
    /// Mean mark (or carrier) level, dBFS.
    pub rssi_db: f32,
    /// Carrier offset from the channel centre (Hz).
    pub freq_hz: f32,
    pub fsk: bool,
}

/// Turns a stream of levels into pulse trains (in samples): drops glitches, splits bursts.
#[derive(Default)]
pub(crate) struct Pulser {
    level: bool,
    run: u32,
    pulses: Vec<u32>,
    active: bool,
}

impl Pulser {
    pub(crate) fn push(&mut self, level: bool, min: u32, max_gap: u32) -> Option<Vec<u32>> {
        if level == self.level {
            self.run = self.run.saturating_add(1);
            return (!level && self.active && self.run >= max_gap)
                .then(|| self.finish(max_gap))
                .flatten();
        }
        let ended = self.run;
        self.level = level;
        self.run = 1;
        if !self.active {
            self.active = level;
            return None;
        }
        if ended < min {
            // A glitch: rejoin the interval before it (or, for a first short mark, drop the burst).
            match self.pulses.pop() {
                Some(prev) => self.run += prev + ended,
                None => self.active = false,
            }
            return None;
        }
        self.pulses.push(ended);
        (self.pulses.len() + 2 >= MAX_PULSES)
            .then(|| self.finish(max_gap))
            .flatten()
    }

    /// Ends the burst; the closing gap is reported as `max_gap`.
    fn finish(&mut self, max_gap: u32) -> Option<Vec<u32>> {
        if !self.active {
            return None;
        }
        if self.level {
            self.pulses.push(self.run);
        }
        self.pulses.push(max_gap);
        let p = std::mem::take(&mut self.pulses);
        (self.active, self.run) = (false, 0);
        (p.len() >= *SHORTEST).then_some(p)
    }
}

#[derive(Default)]
struct Stats {
    mag: f64,
    phase: f64,
    n: u32,
}

impl Stats {
    fn add(&mut self, mag: f32, dphi: f32) {
        self.mag += mag as f64;
        self.phase += dphi as f64;
        self.n += 1;
    }
}

pub struct FrontEnd {
    rate: f64,
    dt_us: f64,
    min_samples: u32,
    max_gap_samples: u32,
    /// FSK data runs much faster than OOK pulse widths (12 µs chips at 868 MHz): its own glitch limit.
    fsk_min_samples: u32,
    a_smooth: f32,
    block_len: u32,
    block_sum: f32,
    block_n: u32,
    blocks: std::collections::VecDeque<f32>,
    peak_decay: f32,
    span_decay: f32,
    dc_a: f32,
    dc: Complex32,
    prev: Complex32,
    env: f32,
    noise: f32,
    peak: f32,
    f_lp: f32,
    ook_on: bool,
    ook: Pulser,
    ook_stats: Stats,
    fsk_on: bool,
    carrier_off: u32,
    fmax: f32,
    fmin: f32,
    fsk_level: bool,
    /// Samples left before the discriminator output is trusted after the carrier appears.
    fsk_settle: u32,
    fsk: Pulser,
    fsk_stats: Stats,
    /// Mean of the slicing level over the burst: the carrier frequency.
    mid_sum: f64,
    mid_n: u32,
}

impl FrontEnd {
    pub fn new(rate: f64, min_pulse_us: u32, max_gap_us: u32) -> Self {
        let dt_us = 1e6 / rate;
        let a = |tau_us: f64| (1.0 - (-dt_us / tau_us).exp()) as f32;
        Self {
            rate,
            dt_us,
            min_samples: ((min_pulse_us as f64 / dt_us).round() as u32).max(1),
            max_gap_samples: ((max_gap_us as f64 / dt_us).round() as u32).max(2),
            fsk_min_samples: ((FSK_MIN_PULSE_US / dt_us).round() as u32)
                .clamp(2, ((min_pulse_us as f64 / dt_us).round() as u32).max(2)),
            a_smooth: a(SMOOTH_US),
            block_len: ((NOISE_BLOCK_US / dt_us).round() as u32).max(1),
            block_sum: 0.0,
            block_n: 0,
            blocks: Default::default(),
            peak_decay: 1.0 - a(PEAK_US),
            span_decay: a(FSK_SPAN_US),
            dc_a: a(DC_US),
            dc: Complex32::default(),
            prev: Complex32::default(),
            env: 0.0,
            noise: 0.0,
            peak: 0.0,
            f_lp: 0.0,
            ook_on: false,
            ook: Pulser::default(),
            ook_stats: Stats::default(),
            fsk_on: false,
            carrier_off: 0,
            fmax: 0.0,
            fmin: 0.0,
            fsk_level: false,
            fsk_settle: 0,
            fsk: Pulser::default(),
            fsk_stats: Stats::default(),
            mid_sum: 0.0,
            mid_n: 0,
        }
    }

    fn burst(&self, p: Vec<u32>, s: &Stats, fsk: bool) -> Burst {
        let n = s.n.max(1) as f64;
        Burst {
            pulses: p
                .iter()
                .map(|&x| (x as f64 * self.dt_us).round() as u32)
                .collect(),
            rssi_db: (20.0 * (s.mag / n).max(1e-9).log10()) as f32,
            freq_hz: (s.phase / n * self.rate / std::f64::consts::TAU) as f32,
            fsk,
        }
    }

    /// Feeds IQ samples; finished bursts are appended to `out`.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<Burst>) {
        for &raw in iq {
            self.dc += (raw - self.dc) * self.dc_a;
            let x = raw - self.dc;
            let mag = x.norm();
            let dphi = (x * self.prev.conj()).arg();
            self.prev = x;
            self.env += self.a_smooth * (mag - self.env);
            self.f_lp += self.a_smooth * (dphi - self.f_lp);
            self.block_sum += self.env;
            self.block_n += 1;
            if self.block_n == self.block_len {
                if self.blocks.len() == NOISE_BLOCKS {
                    self.blocks.pop_front();
                }
                self.blocks.push_back(self.block_sum / self.block_n as f32);
                self.noise = self
                    .blocks
                    .iter()
                    .copied()
                    .fold(f32::INFINITY, f32::min)
                    .max(NOISE_MIN);
                (self.block_sum, self.block_n) = (0.0, 0);
            }
            if self.noise == 0.0 {
                continue; // no noise floor yet
            }

            // OOK: threshold at half the burst peak, but at least 12 dB over the noise; 0.6 hysteresis.
            let hi = (self.noise * 4.0).max(self.peak * 0.5);
            self.ook_on = if self.ook_on {
                self.env > hi * 0.6
            } else {
                self.env > hi
            };
            if self.ook_on {
                self.peak = self.peak.max(self.env);
            } else {
                self.peak *= self.peak_decay;
            }
            if !self.ook.active {
                self.ook_stats = Stats::default();
            }
            let done = self
                .ook
                .push(self.ook_on, self.min_samples, self.max_gap_samples);
            if self.ook_on {
                self.ook_stats.add(mag, dphi);
            }
            if let Some(p) = done {
                out.push(self.burst(p, &self.ook_stats, false));
                self.peak = 0.0;
            }

            self.fsk_step(mag, dphi, out);
        }
    }

    fn fsk_step(&mut self, mag: f32, dphi: f32, out: &mut Vec<Burst>) {
        let f = self.f_lp;
        if !self.fsk_on {
            if !self.ook_on {
                return;
            }
            self.fsk_on = true;
            self.fsk_level = false;
            self.fsk_settle = (5.0 * SMOOTH_US / self.dt_us).ceil() as u32;
            self.fsk = Pulser::default();
            self.fsk_stats = Stats::default();
            (self.mid_sum, self.mid_n) = (0.0, 0);
        }
        self.carrier_off = if self.ook_on { 0 } else { self.carrier_off + 1 };
        if self.carrier_off as f64 * self.dt_us > FSK_HANG_US {
            self.fsk_on = false;
            // The hang time is not part of the last pulse.
            self.fsk.run = self.fsk.run.saturating_sub(self.carrier_off).max(1);
            if let Some(p) = self.fsk.finish(self.max_gap_samples) {
                let mut b = self.burst(p, &self.fsk_stats, true);
                b.freq_hz = (self.mid_sum / self.mid_n.max(1) as f64 * self.rate
                    / std::f64::consts::TAU) as f32;
                out.push(b);
            }
            return;
        }
        if self.fsk_settle > 0 {
            self.fsk_settle -= 1;
            (self.fmax, self.fmin) = (f, f);
        } else if self.ook_on {
            let span = self.fmax - self.fmin;
            self.fmax = f.max(self.fmax - span * self.span_decay);
            self.fmin = f.min(self.fmin + span * self.span_decay);
            let mid = (self.fmax + self.fmin) / 2.0;
            let dev = (self.fmax - self.fmin) / 2.0;
            let min_dev = (std::f64::consts::TAU * FSK_MIN_DEV_HZ / self.rate) as f32;
            // Smoothed phase-difference noise: ~ (noise / level) / (samples per time constant).
            let sigma =
                (self.noise / self.env.max(1e-9)) * 1.5 / (SMOOTH_US / self.dt_us).max(1.0) as f32;
            let h = (0.3 * dev).max(4.0 * sigma);
            if dev < min_dev {
                self.fsk_level = false;
            } else {
                self.mid_sum += mid as f64;
                self.mid_n += 1;
                if f > mid + h {
                    self.fsk_level = true;
                } else if f < mid - h {
                    self.fsk_level = false;
                }
            }
            self.fsk_stats.add(mag, dphi);
        }
        // The pulse train never ends on its own here: the carrier drop above closes it.
        let level = self.fsk_level;
        let _ = self.fsk.push(level, self.fsk_min_samples, u32::MAX);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Simple xorshift noise source, roughly Gaussian (sum of 4 uniforms), std ≈ `sigma`.
    pub struct Noise(pub u32);
    impl Noise {
        pub fn next(&mut self, sigma: f32) -> f32 {
            let mut s = 0.0;
            for _ in 0..4 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 17;
                self.0 ^= self.0 << 5;
                s += self.0 as f32 / u32::MAX as f32 - 0.5;
            }
            s * sigma * 1.732
        }
    }

    /// Renders pulse trains (each frame: mark, gap, ...; every frame's last gap included) as IQ.
    /// OOK: carrier on during marks. FSK: carrier at +dev during marks and −dev during gaps, after a
    /// 1 ms lead-in at −dev; each frame's last gap is silence.
    pub fn render(
        frames: &[Vec<u32>],
        rate: f64,
        fsk: bool,
        offset_hz: f64,
        noise: f32,
    ) -> Vec<Complex32> {
        let mut levels: Vec<(f64, Option<f64>)> = vec![(20_000.0, None)];
        for f in frames {
            if fsk {
                levels.push((1000.0, Some(-1.0)));
            }
            for (k, &d) in f.iter().enumerate() {
                let last = k + 1 == f.len();
                let on = if k % 2 == 0 {
                    Some(1.0)
                } else if fsk && !last {
                    Some(-1.0)
                } else {
                    None
                };
                levels.push((d as f64, on));
            }
        }
        levels.push((20_000.0, None));
        let dev = 25_000.0;
        let mut n = Noise(12345);
        let mut out = Vec::new();
        let mut phase = 0.0f64;
        let mut t = 0.0;
        let mut i = 0usize;
        let total: f64 = levels.iter().map(|l| l.0).sum();
        let mut edge = levels[0].0;
        while t < total {
            while t >= edge && i + 1 < levels.len() {
                i += 1;
                edge += levels[i].0;
            }
            let (amp, df) = match levels[i].1 {
                None => (0.0, 0.0),
                Some(s) if fsk => (0.5, s * dev),
                Some(_) => (0.5, 0.0),
            };
            phase += std::f64::consts::TAU * (offset_hz + df) / rate;
            out.push(Complex32::new(
                (amp * phase.cos()) as f32 + n.next(noise),
                (amp * phase.sin()) as f32 + n.next(noise),
            ));
            t += 1e6 / rate;
        }
        out
    }

    fn run(iq: &[Complex32], rate: f64) -> Vec<Burst> {
        let mut fe = FrontEnd::new(rate, 25, 7000);
        let mut out = Vec::new();
        for c in iq.chunks(4096) {
            fe.process(c, &mut out);
        }
        out
    }

    fn close(a: &[u32], b: &[u32], tol: u32) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .take(a.len() - 1)
                .all(|(x, y)| x.abs_diff(*y) <= tol)
    }

    #[test]
    fn ook_pulse_train_at_several_rates() {
        let frame: Vec<u32> = (0..30)
            .flat_map(|k| if k % 3 == 0 { [900, 300] } else { [300, 900] })
            .chain([300, 9000])
            .collect();
        for rate in [250_000.0, 1_000_000.0, 2_400_000.0] {
            let bursts = run(
                &render(&[frame.clone(), frame.clone()], rate, false, 30_000.0, 0.03),
                rate,
            );
            assert_eq!(bursts.len(), 2, "{rate}");
            for b in &bursts {
                assert!(!b.fsk);
                assert!(close(&b.pulses, &frame, 12), "{rate}: {:?}", b.pulses);
                assert_eq!(*b.pulses.last().unwrap(), 7000);
                assert!((b.rssi_db - -6.0).abs() < 1.0, "{}", b.rssi_db);
                assert!((b.freq_hz - 30_000.0).abs() < 1000.0, "{}", b.freq_hz);
            }
        }
    }

    #[test]
    fn fsk_pulse_train() {
        let frame: Vec<u32> = (0..30)
            .flat_map(|k| if k % 3 == 0 { [200, 100] } else { [100, 200] })
            .chain([100, 9000])
            .collect();
        for rate in [250_000.0, 1_000_000.0] {
            let bursts = run(
                &render(std::slice::from_ref(&frame), rate, true, -10_000.0, 0.03),
                rate,
            );
            let fsk: Vec<_> = bursts.iter().filter(|b| b.fsk).collect();
            assert_eq!(fsk.len(), 1, "{rate}: {bursts:?}");
            assert!(
                close(&fsk[0].pulses, &frame, 12),
                "{rate}: {:?}",
                fsk[0].pulses
            );
            assert!(
                (fsk[0].freq_hz - -10_000.0).abs() < 3000.0,
                "{}",
                fsk[0].freq_hz
            );
        }
    }

    #[test]
    fn noise_alone_gives_nothing() {
        let rate = 1_000_000.0;
        let mut n = Noise(99);
        let iq: Vec<Complex32> = (0..500_000)
            .map(|_| Complex32::new(n.next(0.05), n.next(0.05)))
            .collect();
        assert!(run(&iq, rate).is_empty());
    }
}
