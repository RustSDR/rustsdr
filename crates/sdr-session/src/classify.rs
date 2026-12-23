//! Drone-link classifier: what kind of transmitter a short IQ snippet taken at a detected signal
//! looks like. The answer is a hint with a confidence, never a verdict: plenty of other things hop,
//! chirp or use OFDM. Receive only: nothing here transmits.
//!
//! Features (see `docs/specs/drone-links.md` for the sources):
//! - occupied bandwidth and spectral flatness (averaged periodogram);
//! - bursts: duty cycle, burst length, burst period and how many different frequencies the bursts
//!   sit on (frequency hopping seen inside the snippet);
//! - LoRa chirps: dechirping with every standard bandwidth / spreading factor turns a chirp into
//!   a tone;
//! - OFDM: cyclic-prefix correlation, a lone peak of the autocorrelation at the useful symbol time
//!   (3.2 µs for 802.11a/g/n/ac at 20 MHz);
//! - analog FM video: the FM-demodulated signal repeats every TV line (64 µs PAL, 63.56 µs NTSC);
//! - hop pattern across sweeps: other narrow signals of the same width nearby ([`Links`]).

use crate::activity::Tracker;
use rustfft::FftPlanner;
use sdr_core::{Complex32, Device, Error, Narrow, Result, format_hz};
use std::f64::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Label {
    Fhss,
    Lora,
    Ofdm,
    AnalogFpv,
    Wifi,
    /// A 433/868 MHz device the ISM identifier named (`Hint::name`).
    Ism,
    Unknown,
}

impl Label {
    pub fn text(self) -> &'static str {
        match self {
            Label::Fhss => "FHSS control link (ELRS/FrSky-like)",
            Label::Lora => "LoRa control link (ELRS/Crossfire-like)",
            Label::Ofdm => "OFDM video/data link (DJI/Wi-Fi-like)",
            Label::AnalogFpv => "analog FPV video",
            Label::Wifi => "Wi-Fi",
            Label::Ism => "433/868 MHz device",
            Label::Unknown => "unknown",
        }
    }
}

/// A label and how sure the classifier is, 0..1.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Hint {
    pub label: Label,
    pub confidence: f32,
    /// Burst timing from a dwell on the signal (dwell mode), if one was made.
    pub dwell: Option<Dwell>,
    /// [`Label::Ism`]: the protocol's name (never its codes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Hint {
    /// "LoRa control link (ELRS/Crossfire-like) · 80 % · 50 packets/s", or "unknown".
    pub fn text(&self) -> String {
        let rates = self.dwell.as_ref().map_or(String::new(), |d| {
            format!(" · {:.0} packets/s · {:.0} hops/s on {} channel(s)", d.packets_per_s, d.hops_per_s, d.channels)
        });
        match self.label {
            Label::Unknown => format!("unknown{rates}"),
            Label::Ism => format!("{} ({}) · {:.0} %", self.name.as_deref().unwrap_or("?"), Label::Ism.text(), self.confidence * 100.0),
            l => format!("{} · {:.0} %{rates}", l.text(), self.confidence * 100.0),
        }
    }
}

/// What a dwell of 100–500 ms on one signal shows (bursts inside the radio's span around it).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Dwell {
    /// Bursts per second.
    pub packets_per_s: f64,
    /// Bursts on another frequency (150 kHz or more) than the burst before, per second.
    pub hops_per_s: f64,
    /// Different frequencies the bursts sat on.
    pub channels: usize,
}

/// What one snippet shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    /// Bandwidth more than 6 dB above the snippet's noise floor, Hz.
    pub occupied_hz: f64,
    /// Geometric over arithmetic mean of the power spectrum's middle 80 % (1 = white).
    pub flatness: f32,
    /// Share of the snippet with a burst on, and the median burst length and start-to-start period (s).
    pub duty: f32,
    pub burst_s: f64,
    pub period_s: f64,
    /// Different centre frequencies (150 kHz apart or more) the bursts sit on.
    pub burst_freqs: usize,
    /// Cyclic-prefix correlation: (useful symbol time s, correlation 0..1).
    pub cp: Option<(f64, f32)>,
    /// TV line repetition of the FM-demodulated signal (0 = none, ~0.3–0.8 for video).
    pub line: f32,
    /// LoRa chirp: (bandwidth Hz, spreading factor, peak-to-mean after dechirping).
    pub chirp: Option<(f64, u8, f32)>,
    /// Noise power per periodogram bin (the burst threshold's reference).
    pub noise_bin: f32,
}

/// Snippet length for a sample rate: ~25 ms (a few hundred TV lines, OFDM symbols or LoRa symbols).
pub fn snippet_len(rate: f64) -> usize {
    ((rate * 0.025) as usize)
        .next_power_of_two()
        .clamp(1 << 14, 1 << 19)
}

/// Tunes to `hz` and reads one snippet (after 10 ms for the tuner to settle).
pub fn snippet(dev: &mut dyn Device, hz: f64) -> Result<Vec<Complex32>> {
    let n = snippet_len(dev.sample_rate());
    capture(dev, hz, n)
}

/// Tunes to `hz` and reads `n` samples after 10 ms for the tuner to settle.
pub fn capture(dev: &mut dyn Device, hz: f64, n: usize) -> Result<Vec<Complex32>> {
    Capture::new(hz, n)
        .poll(dev, usize::MAX)?
        .ok_or_else(|| sdr_core::Error::Device("the device returned no samples".into()))
}

/// [`capture`] a piece at a time, for a radio that delivers samples between frames (browser).
pub struct Capture {
    hz: f64,
    n: usize,
    /// Samples still to skip while the tuner settles; `None` until tuned.
    settle: Option<usize>,
    /// How long the tuner settles after retuning.
    settle_s: f64,
    /// Samples a narrow radio may still take to arrive ([`sdr_core::Narrow`]); `None` once there.
    arrive: Option<usize>,
    out: Vec<Complex32>,
    got: usize,
}

impl Capture {
    pub fn new(hz: f64, n: usize) -> Self {
        Self { hz, n, settle: None, settle_s: 0.01, arrive: None, out: Vec::new(), got: 0 }
    }

    /// Lets the tuner settle `seconds` (10 ms unless set) before the capture starts.
    pub fn settle(self, seconds: f64) -> Self {
        Self { settle_s: seconds, ..self }
    }

    /// One [`snippet`] at `hz`.
    pub fn snippet(dev: &dyn Device, hz: f64) -> Self {
        Self::new(hz, snippet_len(dev.sample_rate()))
    }

    /// Goes on reading at most about `budget` samples; the capture once complete. `None`: not yet
    /// (the budget is used up, or the radio has no samples waiting).
    pub fn poll(&mut self, dev: &mut dyn Device, budget: usize) -> Result<Option<Vec<Complex32>>> {
        // Short reads: the demo radio repeats its shortest schedules (32 ms) once per read at most.
        const CHUNK: usize = 16_384;
        let mut left = budget;
        if self.settle.is_none() {
            dev.set_frequency(self.hz)?;
            self.out = vec![Complex32::default(); self.n.max(CHUNK)];
            let rate = dev.sample_rate();
            let narrow = Narrow::of(&dev.settings());
            if narrow.as_ref().is_some_and(|n| !n.tunable) {
                return Err(Error::Device("the radio does not answer its remote, so it cannot be tuned from here".into()));
            }
            let narrow = narrow.is_some();
            self.arrive = narrow.then_some((rate * Narrow::ARRIVE_S) as usize);
            self.settle = Some((rate * if narrow { self.settle_s.max(Narrow::SETTLE_S) } else { self.settle_s }) as usize);
        }
        // A narrow radio tunes in its own time: read on until it says it is there.
        while let Some(wait) = self.arrive {
            match Narrow::of(&dev.settings()) {
                Some(n) if n.tuning => {
                    if wait == 0 {
                        return Err(Error::Device(format!("the radio did not get to {} within {} s", format_hz(self.hz), Narrow::ARRIVE_S)));
                    }
                    let k = wait.min(CHUNK).min(left);
                    let r = if k == 0 { 0 } else { dev.read(&mut self.out[..k])? };
                    if r == 0 {
                        return Ok(None);
                    }
                    left -= r.min(left);
                    self.arrive = Some(wait - r.min(wait));
                }
                n => {
                    self.arrive = None;
                    // It gave up, or its step stops it elsewhere: not the dial asked for.
                    let at = dev.frequency();
                    if n.is_some_and(|n| (at - self.hz).abs() > n.width() / 2.0) {
                        return Err(Error::Device(format!("the radio stopped at {}, not {}", format_hz(at), format_hz(self.hz))));
                    }
                }
            }
        }
        let Some(settle) = &mut self.settle else { unreachable!("tuned above") };
        while *settle > 0 || self.got < self.n {
            let k = if *settle > 0 { (*settle).min(CHUNK) } else { (self.n - self.got).min(CHUNK) }.min(left);
            let at = if *settle > 0 { 0 } else { self.got };
            let r = if k == 0 { 0 } else { dev.read(&mut self.out[at..at + k])? };
            if r == 0 {
                return Ok(None);
            }
            left -= r.min(left);
            if *settle > 0 {
                *settle -= r.min(*settle);
            } else {
                self.got += r;
            }
        }
        let mut out = std::mem::take(&mut self.out);
        out.truncate(self.n);
        Ok(Some(out))
    }
}

/// Features of a snippet centred on a signal `width_hz` wide (from the sweep). Bursts are measured
/// over the whole span (hops land beside the signal); everything else only within the signal's
/// own band, so a neighbour in the span does not lend it its chirps or video lines.
pub fn features(iq: &[Complex32], rate: f64, width_hz: f64) -> Features {
    let mut f = Features::default();
    if iq.len() < 4096 {
        return f;
    }
    let mean = iq.iter().sum::<Complex32>() / iq.len() as f32;
    let x: Vec<Complex32> = iq.iter().map(|&v| v - mean).collect();
    // Each FFT size is planned once per thread: snippets are large and mostly not powers of two.
    thread_local!(static PLANNER: std::cell::RefCell<FftPlanner<f32>> = std::cell::RefCell::new(FftPlanner::new()));
    PLANNER.with_borrow_mut(|planner| measure(&mut f, &x, rate, width_hz, planner));
    f
}

fn measure(f: &mut Features, x: &[Complex32], rate: f64, width_hz: f64, planner: &mut FftPlanner<f32>) {
    let own = own_band(x, rate, (0.6 * width_hz).max(25e3), planner);

    // Averaged periodogram, 512 bins, Hann.
    const N: usize = 512;
    let fft = planner.plan_fft_forward(N);
    let win: Vec<f32> = (0..N)
        .map(|i| (0.5 - 0.5 * (TAU * i as f64 / N as f64).cos()) as f32)
        .collect();
    let mut psd = vec![0f32; N];
    let mut buf = vec![Complex32::default(); N];
    let segs = x.len() / N;
    for s in 0..segs {
        buf.iter_mut()
            .zip(&x[s * N..])
            .zip(&win)
            .for_each(|((b, &v), &w)| *b = v * w);
        fft.process(&mut buf);
        psd.iter_mut()
            .zip(&buf)
            .for_each(|(p, b)| *p += b.norm_sqr());
    }
    // Parseval: mean bin = mean |x|² × Σw²/N, so total noise power = floor bin × N / Σw².
    let wpow: f32 = win.iter().map(|w| w * w).sum();
    psd.iter_mut().for_each(|p| *p /= segs as f32 * wpow);
    let mut sorted = psd.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[N / 5].max(1e-30);
    f.occupied_hz = psd.iter().filter(|&&p| p > 4.0 * floor).count() as f64 * rate / N as f64;
    // FFT order: bins 0..N/2 positive; the middle 80 % of the band are the bins away from N/2.
    let mid: Vec<f32> = psd
        .iter()
        .enumerate()
        .filter(|(k, _)| (*k as i64 - N as i64 / 2).unsigned_abs() as usize > N / 10)
        .map(|(_, &p)| p.max(1e-30))
        .collect();
    let am = mid.iter().sum::<f32>() / mid.len() as f32;
    let gm = (mid.iter().map(|p| p.ln()).sum::<f32>() / mid.len() as f32).exp();
    f.flatness = gm / am;
    f.noise_bin = floor;

    bursts(f, x, rate, floor);
    f.chirp = chirp(&own, rate, width_hz, planner);
    f.line = line_score(&own, rate);
    f.cp = cyclic_prefix(&own, rate, planner);
}

/// `x` with everything more than `half_hz` from the centre removed (brick wall over the whole
/// snippet); unchanged when that is most of the span anyway.
fn own_band(
    x: &[Complex32],
    rate: f64,
    half_hz: f64,
    planner: &mut FftPlanner<f32>,
) -> Vec<Complex32> {
    if half_hz >= 0.4 * rate {
        return x.to_vec();
    }
    let n = x.len();
    let mut y = x.to_vec();
    planner.plan_fft_forward(n).process(&mut y);
    let keep = (half_hz / rate * n as f64).ceil() as usize;
    y[keep + 1..n - keep].fill(Complex32::default());
    planner.plan_fft_inverse(n).process(&mut y);
    y.iter_mut().for_each(|v| *v /= n as f32);
    y
}

/// 20 µs blocks of `x`: (more than 6 dB above the noise power from the spectrum's floor, the sum
/// of phase steps inside the block). Appending the blocks of consecutive reads gives one series.
fn blocks(x: &[Complex32], rate: f64, floor_bin: f32, out: &mut Vec<(bool, Complex32)>) {
    let b = block_len(rate);
    let thr = 4.0 * floor_bin * b as f32;
    out.extend(x.chunks_exact(b).map(|c| {
        let on = c.iter().map(|v| v.norm_sqr()).sum::<f32>() > thr;
        (on, c.windows(2).map(|w| w[1] * w[0].conj()).sum())
    }));
}

fn block_len(rate: f64) -> usize {
    ((rate * 20e-6) as usize).max(1)
}

/// Bursts in a block series: runs of at least two blocks (gaps of one block do not split a burst)
/// as (first block, blocks, centre frequency Hz from the mean phase step).
fn runs(on: &[(bool, Complex32)], rate: f64) -> Vec<(usize, usize, f64)> {
    let mut runs = Vec::new();
    let mut k = 0;
    while k < on.len() {
        if !on[k].0 {
            k += 1;
            continue;
        }
        let start = k;
        while k < on.len() && (on[k].0 || (k + 1 < on.len() && on[k + 1].0)) {
            k += 1;
        }
        if k - start >= 2 {
            let acc: Complex32 = on[start..k].iter().map(|b| b.1).sum();
            runs.push((start, k - start, acc.arg() as f64 * rate / TAU));
        }
    }
    runs
}

/// Different frequencies (150 kHz or more apart) among the bursts.
fn channels(runs: &[(usize, usize, f64)]) -> usize {
    let mut hz: Vec<f64> = runs.iter().map(|r| r.2).collect();
    hz.sort_by(f64::total_cmp);
    usize::from(!hz.is_empty()) + hz.windows(2).filter(|w| w[1] - w[0] > 150e3).count()
}

fn bursts(f: &mut Features, x: &[Complex32], rate: f64, floor_bin: f32) {
    let mut on = Vec::new();
    blocks(x, rate, floor_bin, &mut on);
    if on.is_empty() {
        return;
    }
    f.duty = on.iter().filter(|o| o.0).count() as f32 / on.len() as f32;
    let runs = runs(&on, rate);
    if runs.is_empty() {
        return;
    }
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let blk = block_len(rate) as f64 / rate;
    f.burst_s = median(runs.iter().map(|r| r.1 as f64 * blk).collect());
    if runs.len() > 1 {
        f.period_s = median(
            runs.windows(2)
                .map(|w| (w[1].0 - w[0].0) as f64 * blk)
                .collect(),
        );
    }
    f.burst_freqs = channels(&runs);
}

/// Stays `seconds` on the frequency the device is tuned to and times the bursts (threshold from
/// `noise_bin`, as [`Features::noise_bin`] gives it for this place and rate).
pub fn dwell(dev: &mut dyn Device, seconds: f64, noise_bin: f32) -> Result<Dwell> {
    let rate = dev.sample_rate();
    let total = (seconds * rate) as usize;
    let mut buf = vec![Complex32::default(); 16_384 / block_len(rate) * block_len(rate)];
    let (mut on, mut got) = (Vec::new(), 0);
    while got < total {
        let k = (total - got).min(buf.len());
        let r = dev.read(&mut buf[..k])?;
        if r == 0 {
            return Err(sdr_core::Error::Device("the device returned no samples".into()));
        }
        blocks(&buf[..r], rate, noise_bin, &mut on);
        got += r;
    }
    let runs = runs(&on, rate);
    let secs = got as f64 / rate;
    let hops = runs.windows(2).filter(|w| (w[1].2 - w[0].2).abs() > 150e3).count();
    Ok(Dwell {
        packets_per_s: runs.len() as f64 / secs,
        hops_per_s: hops as f64 / secs,
        channels: channels(&runs),
    })
}

/// The hint refined by what a dwell saw: hopping bursts back an FHSS label (or make an unknown
/// narrow signal one); a LoRa link at a control-link packet rate (ExpressLRS: 25–1000 Hz) is more
/// likely one; an FHSS label without a single hop in the dwell is less sure.
pub fn refine(mut h: Hint, d: Dwell) -> Hint {
    let hopping = d.channels >= 3 && d.hops_per_s >= 20.0;
    match h.label {
        Label::Fhss | Label::Unknown if hopping => {
            (h.label, h.confidence) = (Label::Fhss, h.confidence.max(0.4) + 0.2);
        }
        Label::Fhss if d.hops_per_s == 0.0 => h.confidence -= 0.15,
        Label::Lora if (4.0..=1000.0).contains(&d.packets_per_s) && d.hops_per_s * 2.0 < d.packets_per_s => {
            h.confidence += 0.1
        }
        _ => {}
    }
    h.confidence = h.confidence.clamp(0.0, 0.95);
    h.dwell = Some(d);
    h
}

/// Standard LoRa bandwidths: SX127x (125/250/500 kHz) and SX128x (203/406/812/1625 kHz).
const LORA_BW: [f64; 7] = [125e3, 250e3, 500e3, 203.125e3, 406.25e3, 812.5e3, 1625e3];

/// Best dechirped peak-to-mean over every bandwidth and spreading factor that fits (the rate, and
/// within 3× of the signal's measured width), on the three strongest symbol-long windows. A matching chirp becomes one tone (two across its wrap); a
/// steady tone also peaks a little (by the oversampling, rate / bandwidth), so the same window
/// dechirped the other way must stay low.
fn chirp(x: &[Complex32], rate: f64, width_hz: f64, planner: &mut FftPlanner<f32>) -> Option<(f64, u8, f32)> {
    // Reference chirps per (rate, bandwidth, spreading factor), kept: every snippet uses the same ones.
    type Key = (u64, u64, u8);
    thread_local!(static REFS: std::cell::RefCell<std::collections::HashMap<Key, std::rc::Rc<[Complex32]>>> = Default::default());
    let mut energy = vec![0f64; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        energy[i + 1] = energy[i] + v.norm_sqr() as f64;
    }
    let mut best: Option<(f64, u8, f32)> = None;
    for bw in LORA_BW {
        if bw > rate * 0.95 || (width_hz > 0.0 && !(width_hz / 3.0..=width_hz * 3.0).contains(&bw)) {
            continue;
        }
        for sf in 5u8..=12 {
            let t = (1u32 << sf) as f64 / bw;
            let m = (t * rate).round() as usize;
            if m < 32 || m > x.len() / 3 {
                continue;
            }
            let fft = planner.plan_fft_forward(m);
            // Slope bw/t Hz/s; reference exp(-iπ k τ²) (its conjugate is the mirror test).
            let k = bw / t;
            let reference = REFS.with_borrow_mut(|refs| {
                if refs.len() > 256 {
                    refs.clear(); // the rate changed many times
                }
                refs.entry((rate.to_bits(), bw.to_bits(), sf))
                    .or_insert_with(|| {
                        (0..m)
                            .map(|i| {
                                let tau = i as f64 / rate;
                                Complex32::from_polar(1.0, (-PI * k * tau * tau).rem_euclid(TAU) as f32)
                            })
                            .collect()
                    })
                    .clone()
            });
            let peak = |s: usize, conj: bool| {
                let mut y: Vec<Complex32> = x[s..s + m]
                    .iter()
                    .zip(reference.iter())
                    .map(|(a, r)| a * if conj { r.conj() } else { *r })
                    .collect();
                fft.process(&mut y);
                let p: Vec<f32> = y.iter().map(|v| v.norm_sqr()).collect();
                let mean = p.iter().sum::<f32>() / m as f32;
                p.iter().copied().fold(0.0, f32::max) / mean.max(1e-30)
            };
            let mut starts: Vec<usize> =
                (0..=(x.len() - m) / (m / 2)).map(|i| i * (m / 2)).collect();
            starts.sort_by(|a, b| {
                (energy[b + m] - energy[*b]).total_cmp(&(energy[a + m] - energy[*a]))
            });
            let mut used: Vec<usize> = Vec::new();
            for s in starts {
                if used.len() == 3 {
                    break;
                }
                if used.iter().any(|u| u.abs_diff(s) < m) {
                    continue;
                }
                used.push(s);
                // A tone or FSK spreads the same either way; only an upchirp of this slope peaks
                // for the downchirp reference alone.
                let (down, up) = (peak(s, false), peak(s, true));
                if down > 6.0 * up && best.is_none_or(|b| down > b.2) {
                    best = Some((bw, sf, down));
                }
            }
        }
    }
    // Noise: the largest of ~10⁷ exponential bins stays below ~25.
    best.filter(|b| b.2 > 40.0)
}

/// Correlation of the FM-demodulated signal one TV line apart, minus its mean half a line either
/// side (a slow sweep or chirp correlates there too; only line-periodic video stands out).
fn line_score(x: &[Complex32], rate: f64) -> f32 {
    let d: Vec<f32> = x.windows(2).map(|w| (w[1] * w[0].conj()).arg()).collect();
    let m = d.iter().sum::<f32>() / d.len() as f32;
    let d: Vec<f32> = d.iter().map(|v| v - m).collect();
    let var = d.iter().map(|v| v * v).sum::<f32>() / d.len() as f32;
    if var <= 0.0 {
        return 0.0;
    }
    let c = |lag: usize| {
        if lag == 0 || lag >= d.len() / 2 {
            return 0.0;
        }
        let n = d.len() - lag;
        d[..n]
            .iter()
            .zip(&d[lag..])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            / (n as f32 * var)
    };
    [64e-6, 63.5556e-6]
        .iter()
        .map(|line| {
            let l = line * rate;
            c(l.round() as usize)
                - 0.5 * (c((l / 2.0).round() as usize) + c((1.5 * l).round() as usize))
        })
        .fold(0.0, f32::max)
}

/// Lone autocorrelation peak at the OFDM useful symbol time: above 0.04, at least 4× the median
/// from half to one and a half times that lag, and not repeated at twice the lag (pulse trains,
/// repeated preambles and video lines are).
fn cyclic_prefix(x: &[Complex32], rate: f64, planner: &mut FftPlanner<f32>) -> Option<(f64, f32)> {
    let n = x.len();
    let nfft = (2 * n).next_power_of_two();
    let mut y = x.to_vec();
    y.resize(nfft, Complex32::default());
    planner.plan_fft_forward(nfft).process(&mut y);
    y.iter_mut()
        .for_each(|v| *v = Complex32::new(v.norm_sqr(), 0.0));
    planner.plan_fft_inverse(nfft).process(&mut y);
    let r0 = y[0].re.max(1e-30);
    let hi = (n / 4).min((4e-3 * rate) as usize);
    let rho: Vec<f32> = (0..=2 * hi)
        .map(|t| y[t].norm() / (r0 * (n - t) as f32 / n as f32))
        .collect();
    let lo = ((2e-6 * rate).ceil() as usize).max(4);
    let mut peaks: Vec<usize> = (lo..hi)
        .filter(|&t| rho[t] > 0.04 && rho[t] >= rho[t - 1] && rho[t] >= rho[t + 1])
        .collect();
    peaks.sort_by(|a, b| rho[*b].total_cmp(&rho[*a]));
    peaks.truncate(8);
    peaks.into_iter().find_map(|t| {
        let mut around: Vec<f32> = (t / 2..=3 * t / 2)
            .filter(|&u| u.abs_diff(t) > 2)
            .map(|u| rho[u])
            .collect();
        let k = around.len() / 2;
        let med = *around.select_nth_unstable_by(k, f32::total_cmp).1;
        (rho[t] > 4.0 * med && rho[2 * t] < 0.6 * rho[t]).then_some((t as f64 / rate, rho[t]))
    })
}

/// The hint for a signal with these snippet features, `width_hz` wide in the sweep, with
/// `neighbours` other narrow signals of about its width seen nearby lately (hop pattern).
pub fn classify(f: &Features, width_hz: f64, neighbours: usize) -> Hint {
    let hint = |label, confidence: f32| Hint {
        label,
        confidence: confidence.clamp(0.0, 0.95),
        dwell: None,
        name: None,
    };
    if let Some((_, _, peak)) = f.chirp {
        return hint(Label::Lora, 0.6 + peak / 400.0);
    }
    if f.line > 0.15 {
        return hint(Label::AnalogFpv, 0.5 + f.line);
    }
    // OFDM links are 1 MHz wide or more; narrow FSK with modulation index 1 also correlates at lags.
    if let Some((tu, rho)) = f.cp.filter(|_| width_hz >= 1e6) {
        return if (tu - 3.2e-6).abs() < 0.3e-6 {
            hint(Label::Wifi, 0.6 + rho)
        } else {
            hint(Label::Ofdm, 0.55 + 2.0 * rho)
        };
    }
    let hops_here = f.burst_freqs >= 2;
    let hops_around = neighbours >= 4 && f.duty < 0.6;
    if width_hz < 2e6 && (hops_here || hops_around) {
        return hint(
            Label::Fhss,
            0.35 + if hops_here { 0.3 } else { 0.0 } + if neighbours >= 4 { 0.25 } else { 0.0 },
        );
    }
    // Too wide for this sample rate to see a cyclic prefix: a wide flat block is OFDM-like.
    if (8e6..=45e6).contains(&width_hz) && f.flatness > 0.7 {
        return hint(Label::Ofdm, 0.35);
    }
    hint(Label::Unknown, 0.0)
}

/// Drone-links mode for the activity monitor: labels each new signal from a snippet at its centre.
#[derive(Default)]
pub struct Links {
    /// (time, centre, width) of every signal seen in the last 10 s, for the hop pattern.
    seen: Vec<(f64, f64, f64)>,
    /// Dwell mode: seconds (0.1–0.5) to stay on each new narrow signal and time its bursts; 0 = off.
    pub dwell_s: f64,
}

/// Snippets taken per sweep at most; the rest wait for the next sweep.
const PER_SWEEP: usize = 8;

impl Links {
    pub fn new() -> Self {
        Self::default()
    }

    /// Call after [`Tracker::update`] with the same time: retunes `dev` for each unlabelled signal
    /// (and in dwell mode stays on each narrow one for `dwell_s`).
    pub fn label(&mut self, dev: &mut dyn Device, tracker: &mut Tracker, t_s: f64) -> Result<()> {
        self.seen.extend(
            tracker
                .active()
                .iter()
                .filter(|s| s.last_s == t_s)
                .map(|s| (t_s, s.center_hz(), s.width_hz())),
        );
        self.seen.retain(|s| t_s - s.0 <= 10.0);
        let mut grabbed = 0;
        for i in 0..tracker.active().len() {
            if grabbed == PER_SWEEP {
                break;
            }
            let s = &tracker.active()[i];
            if s.hint.is_some() {
                continue;
            }
            let (hz, width) = (s.center_hz(), s.width_hz());
            let iq = snippet(dev, hz)?;
            let f = features(&iq, dev.sample_rate(), width);
            let mut h = classify(&f, width, self.neighbours(hz, width));
            // Control links are narrow and bursty; video and Wi-Fi links are on all the time.
            if self.dwell_s > 0.0 && width < 2e6 {
                h = refine(h, dwell(dev, self.dwell_s.clamp(0.1, 0.5), f.noise_bin)?);
            }
            tracker.active_mut()[i].hint = Some(h);
            grabbed += 1;
        }
        Ok(())
    }

    /// Distinct narrow signals of about this width within 40 MHz.
    fn neighbours(&self, hz: f64, width: f64) -> usize {
        if width >= 2e6 {
            return 0;
        }
        let mut c: Vec<f64> = self
            .seen
            .iter()
            .filter(|s| {
                (s.1 - hz).abs() > width.max(100e3)
                    && (s.1 - hz).abs() < 40e6
                    && (0.5..=2.0).contains(&(s.2 / width))
            })
            .map(|s| s.1)
            .collect();
        c.sort_by(f64::total_cmp);
        c.dedup_by(|a, b| (*a - *b).abs() < width / 2.0);
        c.len()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: f64 = 2.4e6;

    /// Counts its samples (0, 1, 2, …) and has none waiting on every third read.
    struct Counter(sdr_core::DeviceInfo, u64, u32);
    impl Device for Counter {
        fn info(&self) -> &sdr_core::DeviceInfo {
            &self.0
        }
        fn sample_rate(&self) -> f64 {
            1e6
        }
        fn set_sample_rate(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            0.0
        }
        fn set_frequency(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            self.2 += 1;
            if self.2.is_multiple_of(3) {
                return Ok(0);
            }
            for s in buf.iter_mut() {
                *s = Complex32::new(self.1 as f32, 0.0);
                self.1 += 1;
            }
            Ok(buf.len())
        }
    }

    #[test]
    fn capture_resumes_across_empty_reads_and_budgets() {
        let mut dev = Counter(sdr_core::DeviceInfo { driver: String::new(), id: String::new(), label: String::new() }, 0, 0);
        let mut c = Capture::new(0.0, 40_000);
        let out = loop {
            if let Some(out) = c.poll(&mut dev, 3_000).unwrap() {
                break out;
            }
        };
        // 10 ms skipped while the tuner settles (10 000 samples at 1 MS/s), then every sample once.
        assert_eq!(out.len(), 40_000);
        assert!(out.iter().enumerate().all(|(i, z)| z.re == (10_000 + i) as f32));
    }

    /// A narrow radio at 10 kS/s that counts its samples and arrives `.2` samples after a retune,
    /// at `.3` (`None`: where it was asked).
    /// `.5`: tunable from here.
    pub(crate) struct Slow(pub sdr_core::DeviceInfo, pub f64, pub u64, pub Option<f64>, u64, bool);
    impl Slow {
        pub(crate) fn new(arrive: u64, stops_at: Option<f64>) -> Self {
            Slow(sdr_core::DeviceInfo { driver: String::new(), id: String::new(), label: String::new() }, 0.0, arrive, stops_at, 0, true)
        }
    }
    impl Device for Slow {
        fn info(&self) -> &sdr_core::DeviceInfo {
            &self.0
        }
        fn sample_rate(&self) -> f64 {
            10e3
        }
        fn set_sample_rate(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.3.unwrap_or(self.1)
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            (self.1, self.4) = (hz, 0);
            Ok(())
        }
        fn settings(&self) -> serde_json::Value {
            serde_json::json!({ "narrow": { "passband_hz": [0.0, 3000.0], "tuning": self.4 < self.2, "tunable": self.5, "level_db": (self.1 / 1e6).round() } })
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            for s in buf.iter_mut() {
                *s = Complex32::new(self.4 as f32, 0.0);
                self.4 += 1;
            }
            Ok(buf.len())
        }
    }

    #[test]
    fn capture_waits_for_a_narrow_radio_to_arrive() {
        let run = |dev: &mut Slow| {
            let mut c = Capture::new(7.074e6, 1_000).settle(0.05);
            loop {
                if let Some(out) = c.poll(dev, 3_000).transpose() {
                    break out;
                }
            }
        };
        // 1.5 s to get there, then half a second for the old audio to drain.
        let out = run(&mut Slow::new(15_000, None)).unwrap();
        assert_eq!((out.len(), out[0].re), (1_000, 15_000.0 + 5_000.0));
        // Stopped 5 kHz off, never got there in 20 s, or cannot be tuned from here at all.
        let e = run(&mut Slow::new(100, Some(7.079e6))).unwrap_err().to_string();
        assert!(e.contains("stopped at 7.079 MHz, not 7.074 MHz"), "{e}");
        let e = run(&mut Slow::new(1_000_000, None)).unwrap_err().to_string();
        assert!(e.contains("did not get to 7.074 MHz within 20 s"), "{e}");
        let mut deaf = Slow::new(0, None);
        deaf.5 = false;
        let e = run(&mut deaf).unwrap_err().to_string();
        assert!(e.contains("does not answer its remote"), "{e}");
    }

    struct Rng(u64);
    impl Rng {
        fn f(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
        fn noise(&mut self, sigma: f32) -> Complex32 {
            Complex32::new(
                (self.f() + self.f() + self.f() - 1.5) * 2.0 * sigma,
                (self.f() + self.f() + self.f() - 1.5) * 2.0 * sigma,
            )
        }
    }

    fn with_noise(mut x: Vec<Complex32>, sigma: f32, seed: u64) -> Vec<Complex32> {
        let mut r = Rng(seed);
        x.iter_mut().for_each(|v| *v += r.noise(sigma));
        x
    }

    /// Constant-envelope signal from an instantaneous frequency track (Hz).
    fn fm(freq: impl Iterator<Item = f64>, rate: f64) -> Vec<Complex32> {
        let mut ph = 0.0f64;
        freq.map(|f| {
            ph = (ph + TAU * f / rate).rem_euclid(TAU);
            Complex32::from_polar(1.0, ph as f32)
        })
        .collect()
    }

    fn label(x: &[Complex32], rate: f64, width: f64, neighbours: usize) -> Hint {
        let f = features(x, rate, width);
        let h = classify(&f, width, neighbours);
        eprintln!("{f:?} -> {h:?}");
        h
    }

    #[test]
    fn lora_chirps() {
        // SF7 at 500 kHz (an ELRS-900-like rate): 10 upchirps from random symbols, then silence.
        let (bw, sf) = (500e3, 7);
        let t = (1 << sf) as f64 / bw;
        let n = snippet_len(RATE);
        let mut r = Rng(5);
        let syms: Vec<f64> = (0..30).map(|_| (r.f() * 128.0).floor() as f64).collect();
        let x = fm(
            (0..n).map(|i| {
                let tt = i as f64 / RATE;
                let k = (tt / t) as usize;
                if k >= syms.len() {
                    return 0.0;
                }
                let into = tt - k as f64 * t;
                (syms[k] / 128.0 * bw + bw / t * into).rem_euclid(bw) - bw / 2.0
            }),
            RATE,
        );
        let x: Vec<Complex32> = x
            .iter()
            .enumerate()
            .map(|(i, v)| {
                if (i as f64) < 30.0 * t * RATE {
                    *v
                } else {
                    Complex32::default()
                }
            })
            .collect();
        let x = with_noise(x, 0.1, 1);
        let h = label(&x, RATE, 500e3, 0);
        assert_eq!(h.label, Label::Lora, "{h:?}");
        assert!(h.confidence > 0.6);
        // The signal's width rules bandwidths out: no LoRa bandwidth is within 3× of 20 kHz.
        let mut planner = FftPlanner::new();
        assert_eq!(chirp(&x, RATE, 500e3, &mut planner).map(|c| (c.0, c.1)), Some((500e3, 7)));
        assert_eq!(chirp(&x, RATE, 20e3, &mut planner), None);
    }

    /// Composite-like line: sync tip, then a ramp and a bar of picture, FM ±600 kHz.
    fn video(rate: f64, line_s: f64, n: usize) -> Vec<Complex32> {
        fm(
            (0..n).map(|i| {
                let u = (i as f64 / rate / line_s).fract();
                let v = if u < 0.074 {
                    0.0
                } else if u < 0.18 {
                    0.3
                } else {
                    0.3 + 0.7
                        * ((u - 0.18) / 0.82)
                        * if (0.5..0.6).contains(&u) { 0.2 } else { 1.0 }
                };
                (2.0 * v - 1.0) * 600e3
            }),
            rate,
        )
    }

    #[test]
    fn analog_fpv_video_pal_and_ntsc() {
        for (line, seed) in [(64e-6, 2), (63.5556e-6, 3)] {
            let h = label(
                &with_noise(video(RATE, line, snippet_len(RATE)), 0.2, seed),
                RATE,
                1.2e6,
                0,
            );
            assert_eq!(h.label, Label::AnalogFpv, "{h:?}");
        }
    }

    /// Random-QPSK OFDM: `fft` carriers (`used` of them on), cyclic prefix `cp`, at `rate`.
    fn ofdm(fft: usize, used: usize, cp: usize, n: usize, seed: u64) -> Vec<Complex32> {
        let ifft = FftPlanner::<f32>::new().plan_fft_inverse(fft);
        let mut r = Rng(seed);
        let mut out = Vec::with_capacity(n + fft + cp);
        while out.len() < n {
            let mut s = vec![Complex32::default(); fft];
            for k in 0..used {
                let bin = (k + fft - used / 2) % fft;
                if bin != 0 {
                    s[bin] = Complex32::new(
                        if r.f() < 0.5 { 1.0 } else { -1.0 },
                        if r.f() < 0.5 { 1.0 } else { -1.0 },
                    );
                }
            }
            ifft.process(&mut s);
            out.extend_from_slice(&s[fft - cp..]);
            out.extend_from_slice(&s);
        }
        out.truncate(n);
        let p = (out.iter().map(|v| v.norm_sqr()).sum::<f32>() / n as f32).sqrt();
        out.iter().map(|v| v / p).collect()
    }

    #[test]
    fn ofdm_video_link() {
        // 1024 carriers, 1/4 guard, 2.4 MS/s: a 2 MHz OFDM block with a 427 µs symbol.
        let h = label(
            &with_noise(ofdm(1024, 840, 256, snippet_len(RATE), 4), 0.3, 4),
            RATE,
            2e6,
            0,
        );
        assert_eq!(h.label, Label::Ofdm, "{h:?}");
        assert!(h.confidence > 0.6);
    }

    #[test]
    fn wifi_20_mhz() {
        // 802.11a/g: 64 carriers (52 used) at 20 MS/s, 0.8 µs guard: 3.2 µs useful symbol.
        let rate = 20e6;
        let h = label(
            &with_noise(ofdm(64, 52, 16, snippet_len(rate), 5), 0.3, 5),
            rate,
            17e6,
            0,
        );
        assert_eq!(h.label, Label::Wifi, "{h:?}");
    }

    #[test]
    fn fhss_bursts_on_several_channels() {
        // 2-FSK bursts (100 kbit/s, ±25 kHz) of 1 ms every 2 ms on channels 0.5 MHz apart, mostly inside the span.
        let n = snippet_len(RATE);
        let chans = [
            -0.75e6, 0.25e6, -0.25e6, 0.75e6, 1.75e6, 0.0, -1.75e6, 0.5e6,
        ];
        let x: Vec<Complex32> = fm(
            (0..n).map(|i| {
                let t = i as f64 / RATE;
                let slot = (t / 2e-3) as usize;
                chans[slot % chans.len()]
                    + if ((t * 100e3) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 63 == 0 {
                        25e3
                    } else {
                        -25e3
                    }
            }),
            RATE,
        )
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let t = i as f64 / RATE;
            let slot = (t / 2e-3) as usize;
            let on = (t / 2e-3).fract() < 0.5 && chans[slot % chans.len()].abs() < 1.1e6;
            if on { v * 0.3 } else { Complex32::default() }
        })
        .collect();
        let h = label(&with_noise(x, 0.01, 6), RATE, 200e3, 0);
        assert_eq!(h.label, Label::Fhss, "{h:?}");
        // An empty snippet with a hop pattern around it is still a (weaker) FHSS hint.
        let quiet = with_noise(vec![Complex32::default(); n], 0.01, 7);
        let h = label(&quiet, RATE, 200e3, 6);
        assert_eq!(h.label, Label::Fhss, "{h:?}");
        assert!(h.confidence < 0.7);
    }

    /// Plays a looped recording.
    struct Playback(Vec<Complex32>, usize, sdr_core::DeviceInfo);
    impl Device for Playback {
        fn info(&self) -> &sdr_core::DeviceInfo {
            &self.2
        }
        fn sample_rate(&self) -> f64 {
            RATE
        }
        fn set_sample_rate(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            0.0
        }
        fn set_frequency(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            for v in buf.iter_mut() {
                *v = self.0[self.1 % self.0.len()];
                self.1 += 1;
            }
            Ok(buf.len())
        }
    }

    #[test]
    fn dwell_times_hops_and_packets() {
        // 1 ms bursts every 4 ms (250/s) cycling over 4 channels 0.5 MHz apart: every burst hops.
        let chans = [-0.75e6, 0.25e6, -0.25e6, 0.75e6];
        let n = (0.016 * RATE) as usize;
        let slot = |i: usize| (i as f64 / RATE / 4e-3) as usize;
        let x: Vec<Complex32> = fm((0..n).map(|i| chans[slot(i) % 4] + 25e3), RATE)
            .iter()
            .enumerate()
            .map(|(i, v)| if (i as f64 / RATE / 4e-3).fract() < 0.25 { v * 0.3 } else { Complex32::default() })
            .collect();
        let x = with_noise(x, 0.01, 10);
        let f = features(&x, RATE, 60e3);
        let mut dev = Playback(x, 0, sdr_core::DeviceInfo { driver: "test".into(), id: String::new(), label: String::new() });
        let d = dwell(&mut dev, 0.2, f.noise_bin).unwrap();
        eprintln!("{d:?}");
        assert!((240.0..=260.0).contains(&d.packets_per_s), "{d:?}");
        assert!((235.0..=260.0).contains(&d.hops_per_s), "{d:?}");
        assert_eq!(d.channels, 4);
        // An unknown narrow signal that hops becomes an FHSS hint; a steady LoRa rate firms up LoRa.
        let h = refine(Hint { label: Label::Unknown, confidence: 0.0, dwell: None, name: None }, d.clone());
        assert_eq!(h.label, Label::Fhss);
        assert!(h.text().contains("250 packets/s"), "{}", h.text());
        let lora = Dwell { packets_per_s: 50.0, hops_per_s: 0.0, channels: 1 };
        assert!(refine(Hint { label: Label::Lora, confidence: 0.7, dwell: None, name: None }, lora).confidence > 0.75);
    }

    #[test]
    fn noise_and_a_steady_carrier_are_unknown() {
        let n = snippet_len(RATE);
        assert_eq!(
            label(
                &with_noise(vec![Complex32::default(); n], 0.01, 8),
                RATE,
                10e3,
                0
            )
            .label,
            Label::Unknown
        );
        // An FM voice-like carrier: steady, one frequency, even with narrow neighbours around.
        let x = fm(
            (0..n).map(|i| 3e3 * (TAU * 1e3 * i as f64 / RATE).sin()),
            RATE,
        );
        assert_eq!(
            label(&with_noise(x, 0.01, 9), RATE, 12e3, 6).label,
            Label::Unknown
        );
    }

    #[test]
    fn hop_pattern_counts_distinct_neighbours() {
        let mut l = Links::new();
        for k in 0..6 {
            l.seen.push((0.0, 2.44e9 + k as f64 * 1e6, 300e3));
            l.seen.push((1.0, 2.44e9 + k as f64 * 1e6 + 10e3, 300e3)); // the same channel again
        }
        l.seen.push((0.0, 2.43e9, 10e6)); // too wide to count
        assert_eq!(l.neighbours(2.44e9, 300e3), 5);
        assert_eq!(l.neighbours(2.44e9, 5e6), 0);
    }
}
