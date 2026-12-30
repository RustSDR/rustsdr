//! Signal analyser channel. Captures `capture_ms` of the signal around its offset, then emits one
//! "analysis" event with [`Measurements`]: spectrum shape, occupied bandwidth, on/off pulse timing
//! (OOK/ASK), FSK tone levels, symbol-rate estimate, the PSK order from the x², x⁴ and x⁸ spectra,
//! the cyclostationary spectrum's cycle frequency and a local modulation guess ("QPSK at 2400 Bd").
//! The numbers are what an AI provider sees; no audio or raw IQ ever leaves the app.

pub mod detect;
pub mod group;
pub mod report;

use num_complex::Complex32;
use rustfft::FftPlanner;
use sdr_core::{PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::baud::{BaudEstimator, BaudMethod};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AnalyserPlugin);
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Width to analyse around the offset.
    pub bandwidth_hz: f64,
    pub capture_ms: f64,
    /// 0: capture at once. Otherwise wait up to this long for the signal to come on (10 dB over
    /// the noise) and capture from just before it; a signal already on is captured at once.
    pub wait_ms: f64,
    /// Also send the captured IQ ("analysis_iq" event) so the user can keep it. It is a separate
    /// event so the measurements, which may go to an AI provider, never carry it.
    pub keep_iq: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            bandwidth_hz: 50_000.0,
            capture_ms: 1500.0,
            wait_ms: 0.0,
            keep_iq: false,
        }
    }
}

/// Waiting for the signal: a first look at the noise, then a power trigger.
struct Wait {
    /// The first 200 ms: is the signal already on?
    first: Vec<Complex32>,
    /// Mean noise power per sample, once known.
    floor: Option<f32>,
    /// The last 20 ms, kept so the capture starts just before the trigger.
    pre: std::collections::VecDeque<Complex32>,
    pre_len: usize,
    /// Power summed over the current 5 ms block.
    block: (f32, usize),
    block_len: usize,
    seen: usize,
    limit: usize,
}

/// A group of similar durations (µs) and how often they occur.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Cluster {
    pub us: f64,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Measurements {
    pub sample_rate_hz: f64,
    pub capture_ms: f64,
    /// 64 bins across the analysed width, dB relative to the strongest bin.
    pub spectrum_db: Vec<f32>,
    pub spectrum_span_hz: f64,
    pub noise_floor_db: f32,
    pub peak_db: f32,
    pub snr_db: f32,
    /// Width where the spectrum is within 20 dB of its peak.
    pub occupied_bw_hz: f64,
    /// Spectral peaks (offset from the VFO in Hz, dB above noise), strongest first.
    pub peaks: Vec<(f64, f32)>,
    /// Envelope variation while the signal is on (0 = constant envelope like FM/FSK/PSK).
    pub envelope_depth: f32,
    /// Fraction of the capture in which the signal is on.
    pub duty_cycle: f32,
    pub bursts: usize,
    pub mark_us: Vec<Cluster>,
    pub gap_us: Vec<Cluster>,
    /// Frequency levels seen while on (Hz offsets), for FSK.
    pub freq_levels_hz: Vec<Cluster>,
    pub fsk_shift_hz: Option<f64>,
    pub symbol_rate_baud: Option<f64>,
    /// Lags (ms) at which the signal repeats itself, strongest first: frame periods.
    pub acf_ms: Vec<f64>,
    /// PSK order (2, 4 or 8): the lowest of x², x⁴, x⁸ with a spectral line, when x has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psk_order: Option<u32>,
    /// The carrier offset that line gives (Hz from the VFO).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier_offset_hz: Option<f64>,
    /// The strongest cycle frequency of the cyclostationary spectrum (Hz): a digital signal's symbol rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_hz: Option<f64>,
    /// What the analyser itself thinks, e.g. "OOK", "2-FSK", "QPSK at 2400 Bd", "AM", "unmodulated carrier".
    pub local_guess: String,
    /// The start of the on/off train (µs, mark then gap), so bits can be read from it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulses_us: Vec<u64>,
    /// A swept-chirp jammer: how wide it sweeps (Hz) and how many times a second. See `sdr_dsp::chirp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chirp_sweep: Option<(f64, f64)>,
}

struct AnalyserPlugin;

impl RxChannelPlugin for AnalyserPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "analyser",
            name: "Signal analyser",
            min_sample_rate: 250_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Analyser::new(s, input_rate)))
    }
}

struct Analyser {
    settings: Settings,
    dec: Decimator,
    rate: f64,
    buf: Vec<Complex32>,
    want: usize,
    done: bool,
    wait: Option<Wait>,
    fresh: Vec<Complex32>,
}

impl Analyser {
    fn new(settings: Settings, input_rate: f64) -> Self {
        // The session hands us ≥ 250 kS/s; keep ~2.5× the analysed width so pulse edges survive.
        let factor =
            ((input_rate / (2.5 * settings.bandwidth_hz.max(1_000.0))).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let want = (rate * settings.capture_ms.clamp(50.0, 10_000.0) / 1e3) as usize;
        let wait_ms = settings.wait_ms;
        Self {
            settings,
            dec: Decimator::new(factor),
            rate,
            buf: Vec::with_capacity(want),
            want,
            done: false,
            wait: (wait_ms > 0.0).then(|| Wait {
                first: Vec::new(),
                floor: None,
                pre: Default::default(),
                pre_len: (rate * 0.02) as usize,
                block: (0.0, 0),
                // Short blocks, so a burst of a few hundred µs (ADS-B, a sensor) still stands out.
                block_len: ((rate * 0.000_1) as usize).max(32),
                seen: 0,
                limit: (rate * wait_ms / 1e3) as usize,
            }),
            fresh: Vec::new(),
        }
    }

    /// While waiting: feeds new samples; true once the capture has begun (`buf` holds its start).
    fn armed(&mut self, out: &mut ChannelOutput) -> bool {
        let Some(w) = &mut self.wait else { return true };
        let fresh = std::mem::take(&mut self.fresh);
        let Some(floor) = w.floor else {
            w.first.extend_from_slice(&fresh);
            if w.first.len() < (self.rate * 0.2) as usize {
                return false;
            }
            let m = measure(&w.first, self.rate, self.settings.bandwidth_hz);
            if m.snr_db >= 10.0 {
                // Already on (a broadcast, a carrier): capture from now.
                self.buf = std::mem::take(&mut w.first);
                self.wait = None;
                return true;
            }
            let p = w.first.iter().map(|z| z.norm_sqr()).sum::<f32>() / w.first.len() as f32;
            w.floor = Some(p.max(1e-20));
            let keep = w.first.len().saturating_sub(w.pre_len);
            w.pre.extend(w.first.drain(keep..));
            return false;
        };
        for (i, z) in fresh.iter().enumerate() {
            w.pre.push_back(*z);
            if w.pre.len() > w.pre_len {
                w.pre.pop_front();
            }
            w.block.0 += z.norm_sqr();
            w.block.1 += 1;
            w.seen += 1;
            if w.block.1 < w.block_len {
                continue;
            }
            let p = w.block.0 / w.block.1 as f32;
            w.block = (0.0, 0);
            if p > floor * 4.0 {
                self.buf.extend(w.pre.drain(..));
                self.buf.extend_from_slice(&fresh[i + 1..]);
                self.wait = None;
                out.events.push(PluginEvent { source: 0, kind: "analysis_started".into(), payload: serde_json::Value::Null });
                return true;
            }
            if w.seen >= w.limit {
                self.done = true;
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "analysis_timeout".into(),
                    payload: serde_json::json!({ "waited_ms": w.seen as f64 / self.rate * 1e3 }),
                });
                return false;
            }
            // Follow a slowly changing noise level, not the signal.
            if p < floor * 2.0 {
                w.floor = Some(floor * 0.99 + p * 0.01);
            }
        }
        false
    }
}

impl RxChannel for Analyser {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        if self.done {
            return;
        }
        if self.wait.is_some() {
            self.dec.process(iq, &mut self.fresh);
            if !self.armed(out) {
                return;
            }
        } else {
            self.dec.process(iq, &mut self.buf);
        }
        if self.buf.len() >= self.want {
            self.buf.truncate(self.want);
            self.done = true;
            let m = measure(&self.buf, self.rate, self.settings.bandwidth_hz);
            if self.settings.keep_iq {
                // Interleaved little-endian f32 I/Q, as a .cf32 file holds it.
                let bytes: Vec<u8> = self.buf.iter().flat_map(|z| [z.re.to_le_bytes(), z.im.to_le_bytes()]).flatten().collect();
                use base64::Engine;
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "analysis_iq".into(),
                    payload: serde_json::json!({
                        "rate_hz": self.rate,
                        "cf32": base64::engine::general_purpose::STANDARD.encode(bytes),
                    }),
                });
            }
            out.events.push(PluginEvent {
                source: 0,
                kind: "analysis".into(),
                payload: serde_json::to_value(&m).unwrap_or_default(),
            });
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        self.settings = serde_json::from_value(settings)
            .map_err(|e| sdr_core::Error::InvalidArgument(e.to_string()))?;
        Ok(())
    }
}

/// Groups durations that are within 25 % of each other; biggest groups first.
fn clusters(mut v: Vec<f64>) -> Vec<Cluster> {
    v.sort_by(f64::total_cmp);
    let mut out: Vec<(f64, usize)> = Vec::new();
    for x in v {
        match out.last_mut() {
            Some((sum, n)) if x <= (*sum / *n as f64) * 1.25 => {
                *sum += x;
                *n += 1;
            }
            _ => out.push((x, 1)),
        }
    }
    let mut c: Vec<Cluster> = out
        .into_iter()
        .map(|(s, n)| Cluster {
            us: (s / n as f64 * 10.0).round() / 10.0,
            count: n,
        })
        .collect();
    c.sort_by_key(|c| std::cmp::Reverse(c.count));
    c.truncate(6);
    c
}

/// Measures a captured signal (complex baseband at `rate`, centred on the VFO).
pub fn measure(iq: &[Complex32], rate: f64, bandwidth_hz: f64) -> Measurements {
    let mut m = Measurements {
        sample_rate_hz: rate,
        capture_ms: iq.len() as f64 / rate * 1e3,
        ..Default::default()
    };
    if iq.len() < 256 {
        m.local_guess = "too short to analyse".into();
        return m;
    }
    m.chirp_sweep = sdr_dsp::chirp::swept_chirp(iq, rate).map(|s| (s.span_hz, s.rate_hz));

    // Averaged power spectrum (Hann, 1024 points).
    let n = 1024.min(iq.len().next_power_of_two() / 2).max(256);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let win: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    let mut psd = vec![0f32; n];
    let mut frames = 0;
    for chunk in iq.chunks_exact(n) {
        let mut b: Vec<Complex32> = chunk.iter().zip(&win).map(|(s, w)| s * w).collect();
        fft.process(&mut b);
        for (p, v) in psd.iter_mut().zip(&b) {
            *p += v.norm_sqr();
        }
        frames += 1;
    }
    // FFT order → −rate/2..rate/2, in dB.
    let db: Vec<f32> = (0..n)
        .map(|i| 10.0 * (psd[(i + n / 2) % n] / frames as f32 + 1e-20).log10())
        .collect();
    let hz_of = |i: usize| (i as f64 - n as f64 / 2.0) * rate / n as f64;
    // Only the requested width counts.
    let half = (bandwidth_hz / 2.0).min(rate / 2.0);
    let idx: Vec<usize> = (0..n).filter(|&i| hz_of(i).abs() <= half).collect();
    let mut sorted: Vec<f32> = idx.iter().map(|&i| db[i]).collect();
    sorted.sort_by(f32::total_cmp);
    let noise = sorted[sorted.len() / 5];
    let peak = *sorted.last().unwrap();
    m.noise_floor_db = noise;
    m.peak_db = peak;
    m.snr_db = peak - noise;
    m.spectrum_span_hz = 2.0 * half;
    m.spectrum_db = (0..64)
        .map(|k| {
            let a = idx[k * idx.len() / 64];
            let b = idx[((k + 1) * idx.len() / 64).min(idx.len() - 1)].max(a);
            (a..=b).map(|i| db[i]).fold(f32::MIN, f32::max) - peak
        })
        .map(|v| (v * 10.0).round() / 10.0)
        .collect();
    let above: Vec<usize> = idx
        .iter()
        .copied()
        .filter(|&i| db[i] > peak - 20.0)
        .collect();
    if let (Some(&a), Some(&b)) = (above.first(), above.last()) {
        m.occupied_bw_hz = hz_of(b) - hz_of(a) + rate / n as f64;
    }
    // Local maxima at least 10 dB above noise, merged within 3 bins.
    let mut peaks: Vec<(f64, f32)> = Vec::new();
    for w in idx.windows(3) {
        let (l, c, r) = (db[w[0]], db[w[1]], db[w[2]]);
        if c > l && c >= r && c - noise > 10.0 {
            match peaks.last_mut() {
                Some(p) if (hz_of(w[1]) - p.0).abs() < 3.0 * rate / n as f64 => {
                    if c - noise > p.1 {
                        *p = (hz_of(w[1]), c - noise);
                    }
                }
                _ => peaks.push((hz_of(w[1]), c - noise)),
            }
        }
    }
    peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
    peaks.truncate(5);
    m.peaks = peaks
        .iter()
        .map(|&(f, d)| (f.round(), (d * 10.0).round() / 10.0))
        .collect();

    // Envelope, smoothed over ~1/20 of the analysed width's period.
    let avg = ((rate / bandwidth_hz.max(1.0) / 2.0).round() as usize).clamp(1, 64);
    let mag: Vec<f32> = iq.iter().map(|s| s.norm()).collect();
    let env: Vec<f32> = mag
        .windows(avg)
        .map(|w| w.iter().sum::<f32>() / avg as f32)
        .collect();
    let mut es = env.clone();
    es.sort_by(f32::total_cmp);
    let (lo, hi) = (es[es.len() / 10], es[es.len() * 99 / 100]);
    let thr = lo + (hi - lo) * 0.5;
    // A flat envelope with a clear signal (FM, FSK, PSK) is "on" the whole time.
    let constant = hi <= lo * 2.0;
    let on: Vec<bool> = env
        .iter()
        .map(|&e| if constant { m.snr_db > 6.0 } else { e > thr })
        .collect();
    let us = 1e6 / rate;
    let (mut marks, mut gaps) = (Vec::new(), Vec::new());
    let mut run = 1usize;
    let mut seen_edge = false;
    for i in 1..on.len() {
        if on[i] == on[i - 1] {
            run += 1;
            continue;
        }
        // Runs touching the capture edges are incomplete; skip the first.
        if seen_edge {
            if on[i - 1] {
                marks.push(run as f64 * us)
            } else {
                gaps.push(run as f64 * us)
            }
            // Starts with a mark; at most 1000 entries.
            if (on[i - 1] || !m.pulses_us.is_empty()) && m.pulses_us.len() < 1000 {
                m.pulses_us.push((run as f64 * us).round() as u64);
            }
        }
        seen_edge = true;
        run = 1;
    }
    let on_count = on.iter().filter(|&&b| b).count();
    m.duty_cycle = on_count as f32 / on.len().max(1) as f32;
    m.bursts = marks.len();
    // Long silences are between transmissions, not symbols.
    gaps.retain(|&g| g < 50_000.0);
    m.mark_us = clusters(marks);
    m.gap_us = clusters(gaps);
    let on_env: Vec<f32> = env
        .iter()
        .zip(&on)
        .filter(|(_, o)| **o)
        .map(|(e, _)| *e)
        .collect();
    if !on_env.is_empty() {
        let mean = on_env.iter().sum::<f32>() / on_env.len() as f32;
        let var = on_env.iter().map(|e| (e - mean).powi(2)).sum::<f32>() / on_env.len() as f32;
        m.envelope_depth = (var.sqrt() / mean.max(1e-12) * 100.0).round() / 100.0;
    }

    // Instantaneous frequency while on → FSK levels.
    let mut freqs = Vec::new();
    for i in 1..iq.len().min(on.len()) {
        if on[i] && on[i - 1] {
            let d = (iq[i] * iq[i - 1].conj()).arg() as f64 * rate / std::f64::consts::TAU;
            freqs.push(d);
        }
    }
    if freqs.len() > 100 {
        // Histogram 100 bins over ±half; pick local maxima with ≥ 8 % of samples.
        let bins = 100;
        let mut h = vec![0usize; bins];
        for f in &freqs {
            let b = (((f + half) / (2.0 * half)) * bins as f64).floor();
            if (0.0..bins as f64).contains(&b) {
                h[b as usize] += 1;
            }
        }
        let total = freqs.len();
        let mut levels = Vec::new();
        for b in 0..bins {
            let l = if b > 0 { h[b - 1] } else { 0 };
            let r = if b + 1 < bins { h[b + 1] } else { 0 };
            if h[b] > l && h[b] >= r && h[b] * 100 / total >= 8 {
                levels.push(Cluster {
                    us: ((b as f64 + 0.5) / bins as f64 * 2.0 * half - half).round(),
                    count: h[b],
                });
            }
        }
        levels.sort_by_key(|c| std::cmp::Reverse(c.count));
        levels.truncate(4);
        if levels.len() >= 2 {
            m.fsk_shift_hz = Some((levels[0].us - levels[1].us).abs());
        }
        m.freq_levels_hz = levels;
    }

    // Symbol rate: shortest common duration of marks/gaps (OOK) or of frequency runs (FSK).
    let shortest = |c: &[Cluster]| {
        c.iter()
            .filter(|c| c.count >= 3)
            .map(|c| c.us)
            .fold(f64::INFINITY, f64::min)
    };
    let mut unit = shortest(&m.mark_us).min(shortest(&m.gap_us));
    if let Some(shift) = m.fsk_shift_hz.filter(|_| m.envelope_depth < 0.3) {
        let mid = (m.freq_levels_hz[0].us + m.freq_levels_hz[1].us) / 2.0;
        let sign: Vec<bool> = freqs
            .iter()
            .map(|&f| (f > mid) == (m.freq_levels_hz[0].us > mid))
            .collect();
        let mut runs = Vec::new();
        let mut r = 1;
        for i in 1..sign.len() {
            if sign[i] == sign[i - 1] {
                r += 1;
            } else {
                runs.push(r as f64 * us);
                r = 1;
            }
        }
        let c = clusters(runs.into_iter().filter(|&x| x > 2.0 * us).collect());
        unit = shortest(&c);
        let _ = shift;
    }
    if unit.is_finite() && unit > 0.0 {
        m.symbol_rate_baud = Some((1e6 / unit).round());
    }

    m.acf_ms = sdr_dsp::acf::acf_peaks(iq, rate, 3)
        .iter()
        .map(|p| (p.0 * 100.0).round() / 100.0)
        .collect();
    if m.snr_db >= 6.0 {
        use sdr_dsp::cyclo;
        m.cycle_hz = cyclo::cycle_frequency(iq, rate).map(f64::round);
        if let Some((order, offset)) = cyclo::psk_order(iq, rate) {
            (m.psk_order, m.carrier_offset_hz) = (Some(order), Some(offset.round()));
            // Pulse and tone timing mean nothing here: the baud estimator's line, else the cycle frequency.
            let size = (iq.len() / 4).clamp(1024, 65_536);
            let mut est = BaudEstimator::new(BaudMethod::Nonlinear, 1 << (usize::BITS - 1 - size.leading_zeros()), rate);
            let mut baud = None;
            est.push(iq, |b| baud = b.or(baud));
            m.symbol_rate_baud = baud.or(m.cycle_hz).map(f64::round);
        }
    }
    m.local_guess = guess(&m);
    m
}

fn guess(m: &Measurements) -> String {
    if m.snr_db < 6.0 {
        return "no clear signal (noise)".into();
    }
    let pulsed = m.duty_cycle < 0.85 && m.mark_us.len() + m.gap_us.len() >= 2 && m.bursts >= 4;
    if m.fsk_shift_hz.is_some() && m.envelope_depth < 0.3 {
        return format!("{}-FSK", m.freq_levels_hz.len().max(2));
    }
    // Before the pulse checks: a BPSK envelope dips at each phase change, but OOK has a carrier line, so no order.
    if let Some(order) = m.psk_order {
        let name = match order {
            2 => "BPSK",
            4 => "QPSK",
            _ => "8PSK",
        };
        return m.symbol_rate_baud.map_or(name.into(), |b| format!("{name} at {b:.0} Bd"));
    }
    if pulsed && m.mark_us.len() >= 2 {
        return "OOK (pulse-width coded)".into();
    }
    if pulsed {
        return "OOK (pulse-position or Manchester coded)".into();
    }
    if m.occupied_bw_hz < 300.0 {
        return "unmodulated carrier".into();
    }
    if m.envelope_depth > 0.3 {
        return "AM / ASK (amplitude modulated)".into();
    }
    "FM / PSK (constant envelope)".into()
}

/// A heuristic guess at what a signal is: a hint from a small table of public, legal signal
/// types, not an identification. Receive-only; it never names a protocol it cannot see.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Candidate {
    pub name: String,
    /// 0..1: how well the measured features fit this type.
    pub confidence: f32,
    pub why: String,
}

fn cand(name: impl Into<String>, confidence: f32, why: String) -> Candidate {
    Candidate { name: name.into(), confidence, why }
}

/// Candidate signal types for a measurement at `freq_hz`, best first. Matches the RF band and
/// the measured modulation, bandwidth and burst timing against a small table of public signal
/// types (broadcast, land-mobile voice, sub-GHz ISM devices). Empty when nothing rises above
/// the noise. A coarse hint to pair with `identify_signal`'s database, not a decoder.
pub fn classify(freq_hz: f64, m: &Measurements) -> Vec<Candidate> {
    let mut out = Vec::new();
    if m.snr_db < 6.0 {
        return out;
    }
    let mhz = freq_hz / 1e6;
    let bw_khz = m.occupied_bw_hz / 1e3;
    let band = |lo: f64, hi: f64| mhz >= lo && mhz <= hi;
    let constant = m.envelope_depth < 0.3;
    let pulsed = m.envelope_depth > 0.3 && m.duty_cycle < 0.85 && m.bursts >= 4;
    let fsk = m.fsk_shift_hz.is_some();

    if let Some((span, srate)) = m.chirp_sweep {
        let near_gnss = [1575.42, 1227.6, 1176.45, 1602.0].iter().any(|g| (mhz - g).abs() < 5.0);
        let note = if near_gnss { " on a GNSS band — a GPS/GNSS jammer" } else { "" };
        out.push(cand(
            "Swept-chirp jammer",
            if near_gnss { 0.85 } else { 0.6 },
            format!("a tone sweeping ~{:.1} MHz about {srate:.0} times a second{note}", span / 1e6),
        ));
    }

    if band(87.5, 108.0) && constant && bw_khz > 100.0 {
        out.push(cand("Broadcast FM radio", 0.9, format!("88–108 MHz, constant envelope, ~{bw_khz:.0} kHz wide")));
    }
    if band(174.0, 240.0) && constant && bw_khz > 1000.0 {
        out.push(cand("DAB digital radio", 0.8, format!("Band III, ~{:.1} MHz-wide OFDM", bw_khz / 1e3)));
    }
    if band(108.0, 137.0) && m.envelope_depth > 0.3 && bw_khz < 12.0 {
        out.push(cand("Airband AM voice", 0.7, format!("108–137 MHz, amplitude-modulated, ~{bw_khz:.0} kHz")));
    }
    let ism = if band(433.05, 434.79) {
        Some("433 MHz")
    } else if band(313.0, 316.0) {
        Some("315 MHz")
    } else if band(863.0, 870.0) {
        Some("868 MHz")
    } else {
        None
    };
    if let Some(b) = ism {
        if pulsed {
            // A remote that repeats the same short burst is usually fixed-code; rolling-code
            // (KeeLoq-style) sends a different code each press. One capture can't tell them
            // apart, so the hint names both.
            out.push(cand(
                format!("{b} ISM device (remote, sensor, TPMS, weather station…)"),
                0.6,
                format!("OOK bursts in the {b} ISM band, ~{bw_khz:.0} kHz, {} repeats — fixed-code remotes repeat identically, rolling-code change each press", m.bursts),
            ));
        } else if fsk {
            out.push(cand(
                format!("{b} ISM device (FSK: meter, sensor, TPMS…)"),
                0.55,
                format!("FSK in the {b} ISM band, ~{bw_khz:.0} kHz"),
            ));
        }
    }
    // Pager: narrow 2-FSK at a standard baud in a paging band.
    let baud = m.symbol_rate_baud.unwrap_or(0.0);
    let pager_baud = [512.0, 1200.0, 1600.0, 2400.0, 3200.0, 6400.0]
        .iter()
        .any(|&r| (baud - r).abs() < r * 0.1);
    if fsk && bw_khz < 25.0 && pager_baud && (band(137.0, 174.0) || band(929.0, 932.0)) {
        out.push(cand("Pager (POCSAG / FLEX)", 0.5, format!("2-FSK, ~{baud:.0} baud, ~{bw_khz:.0} kHz in a paging band — try the pager decoder")));
    }
    // Narrowband land-mobile channel: analog NFM, or a constant-envelope digital-voice mode.
    if constant && (6.0..=20.0).contains(&bw_khz) && (band(136.0, 174.0) || band(400.0, 470.0)) {
        out.push(cand(
            "Narrowband FM voice, or digital voice (DMR/P25/NXDN/TETRA)",
            0.4,
            format!("~{bw_khz:.0} kHz constant-envelope channel in a land-mobile band — try NFM, then a digital-voice decoder"),
        ));
    }
    // Specific services by frequency and shape (public band plans and standards).
    let near = |list: &[f64], khz: f64| list.iter().any(|&f| (mhz - f).abs() * 1e3 <= khz);
    let bursty = pulsed || m.bursts >= 2;
    if near(&[1090.0], 1500.0) && bursty {
        out.push(cand("Aircraft transponder (ADS-B / Mode S)", 0.85, "1090 MHz pulses (1 Mbit/s pulse-position) — try the Aircraft (ADS-B) decoder".into()));
    }
    if near(&[161.975, 162.025], 15.0) && bw_khz < 30.0 {
        out.push(cand("Ships (AIS)", 0.8, "AIS channel 87B/88B (161.975 / 162.025 MHz), 9600 baud GMSK bursts — try the Ships (AIS) decoder".into()));
    }
    if near(&[144.8, 144.39, 144.575], 10.0) && constant && bw_khz < 20.0 {
        out.push(cand("APRS (amateur radio packets)", 0.7, "the APRS channel, 1200 baud AFSK over NFM — try the APRS decoder".into()));
    }
    if near(&[131.525, 131.725, 131.825, 131.85, 129.125, 130.025, 130.425, 130.45, 131.125, 131.475, 131.55], 5.0) && m.envelope_depth > 0.3 {
        out.push(cand("ACARS (aircraft data link)", 0.7, "an ACARS channel, 2400 baud MSK on AM — try the ACARS decoder".into()));
    }
    if near(&[136.975, 136.725, 136.775, 136.825, 136.875], 15.0) && bw_khz < 30.0 {
        out.push(cand("VDL Mode 2 (aircraft data link)", 0.65, "a VDL2 channel, 10.5 kbaud D8PSK bursts — try the ACARS & VDL2 decoder".into()));
    }
    if band(137.0, 138.0) && (80.0..=200.0).contains(&bw_khz) {
        out.push(cand("Weather satellite (Meteor-M LRPT)", 0.65, format!("137 MHz, ~{bw_khz:.0} kHz QPSK during a satellite pass — try the weather satellite decoder")));
    }
    if band(400.0, 406.0) && (3.0..=20.0).contains(&bw_khz) {
        out.push(cand("Radiosonde (weather balloon)", 0.6, "400–406 MHz, a narrow GFSK telemetry carrier sending every second — try the Radiosondes decoder".into()));
    }
    if band(446.0, 446.2) && (4.0..=16.0).contains(&bw_khz) {
        let what = if fsk { "dPMR446 / DMR (digital walkie-talkie)" } else { "PMR446 walkie-talkie" };
        out.push(cand(what, 0.7, "the licence-free 446.0–446.2 MHz walkie-talkie band".into()));
    }
    if (band(380.0, 400.0) || band(410.0, 430.0)) && (15.0..=30.0).contains(&bw_khz) {
        out.push(cand("TETRA (professional radio)", 0.55, format!("~{bw_khz:.0} kHz channel in a TETRA band (25 kHz π/4-DQPSK) — try the TETRA decoder")));
    }
    if band(156.0, 162.6) && !near(&[161.975, 162.025], 15.0) && constant && (6.0..=20.0).contains(&bw_khz) {
        out.push(cand("Marine VHF voice", 0.5, "the marine VHF band, NFM voice (channel 16 = 156.8 MHz)".into()));
    }
    if (band(144.0, 146.0) || band(430.0, 440.0)) && constant && (6.0..=20.0).contains(&bw_khz) {
        out.push(cand("Amateur radio (FM voice or digital voice)", 0.45, "the 2 m / 70 cm amateur band, a narrow FM-width channel".into()));
    }
    if band(26.96, 27.41) && bw_khz < 12.0 {
        out.push(cand("CB radio", 0.5, "the 27 MHz Citizens Band, AM or FM voice".into()));
    }
    if band(1880.0, 1900.0) && bursty {
        out.push(cand("DECT cordless phone / baby monitor", 0.8, "1880–1900 MHz, 1.7 MHz-wide TDMA bursts — try the DECT decoder".into()));
    }
    if (band(925.0, 960.0) || band(1805.0, 1880.0)) && (150.0..=300.0).contains(&bw_khz) {
        out.push(cand("GSM mobile mast (downlink)", 0.7, "a 200 kHz GMSK carrier in a GSM downlink band — try GSM cell info".into()));
    }
    if (band(880.0, 915.0) || band(1710.0, 1785.0) || band(832.0, 862.0)) && bursty {
        out.push(cand("Mobile phone sending (GSM / LTE uplink)", 0.6, "bursts in a phone-to-mast uplink band: a phone (or a device with a SIM) nearby is transmitting".into()));
    }
    if (band(791.0, 821.0) || band(925.0, 960.0) || band(1805.0, 1880.0) || band(2110.0, 2170.0)) && bw_khz > 1400.0 {
        out.push(cand("LTE / 5G mobile mast (downlink)", 0.7, format!("~{:.1} MHz-wide OFDM in a mobile downlink band", bw_khz / 1e3)));
    }
    if band(470.0, 694.0) && bw_khz > 3000.0 {
        out.push(cand("Digital TV (DVB-T/T2)", 0.8, format!("~{:.1} MHz-wide OFDM in the UHF TV band — try Digital TV (DVB-T)", bw_khz / 1e3)));
    }
    if (band(863.0, 870.0) || band(433.05, 434.79) || band(902.0, 928.0)) && constant && !fsk && (100.0..=550.0).contains(&bw_khz) {
        out.push(cand("LoRa (Meshtastic, LoRaWAN sensors)", 0.55, format!("~{bw_khz:.0} kHz constant-envelope chirps in an ISM band — try the LoRa decoder")));
    }
    if (near(&[868.3], 150.0) || near(&[868.95], 100.0) || near(&[169.4], 50.0)) && fsk {
        out.push(cand("Wireless M-Bus utility meter", 0.6, "FSK on a Wireless M-Bus channel (868.3 / 868.95 / 169.4 MHz) — try Utility meters".into()));
    }
    if near(&[868.4, 868.42, 869.85, 908.4, 916.0], 60.0) && fsk {
        out.push(cand("Z-Wave smart home", 0.6, "FSK on a Z-Wave channel — try the Z-Wave decoder".into()));
    }
    if near(&[868.13], 100.0) && bw_khz < 1.0 {
        out.push(cand("Sigfox sensor", 0.5, "an ultra-narrow (~100 Hz) burst around 868.13 MHz — try the Sigfox decoder".into()));
    }
    if band(1525.0, 1559.0) && bw_khz < 40.0 {
        out.push(cand("Inmarsat satellite (STD-C, AERO)", 0.5, "a narrow L-band carrier from an Inmarsat satellite — try Inmarsat STD-C".into()));
    }
    if band(1616.0, 1626.5) && bursty {
        out.push(cand("Iridium satellite phone / pager", 0.6, "bursts in the Iridium band (1616–1626.5 MHz)".into()));
    }
    if band(1200.0, 1360.0) && bw_khz > 4000.0 {
        out.push(cand("Analog video sender (1.2 GHz)", 0.5, format!("~{:.1} MHz-wide FM in the 1.2–1.3 GHz video-sender band — try Analog TV", bw_khz / 1e3)));
    }
    if band(2.3, 26.1) && m.envelope_depth > 0.3 && (5.0..=12.0).contains(&bw_khz) {
        out.push(cand("Shortwave AM broadcast", 0.5, "an AM station on shortwave (~9–10 kHz wide)".into()));
    }
    if out.is_empty() {
        out.push(cand(format!("Unknown {} signal", m.local_guess), 0.2, format!("at {mhz:.3} MHz, ~{bw_khz:.0} kHz wide")));
    }
    out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn noise(n: usize, amp: f32) -> Vec<Complex32> {
        let mut x = 12345u32;
        (0..n)
            .map(|_| {
                let mut r = || {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as f32 / u32::MAX as f32 - 0.5
                };
                Complex32::new(r(), r()) * amp
            })
            .collect()
    }

    /// Runs `iq` through an analyser with `settings` in 4096-sample chunks; returns its events.
    fn run(settings: Value, rate: f64, iq: &[Complex32]) -> Vec<PluginEvent> {
        let mut a = AnalyserPlugin.create(settings, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            a.process(c, &mut out);
        }
        out.events
    }

    #[test]
    fn waits_for_a_burst_and_keeps_its_iq() {
        let rate = 250_000.0;
        // 1 s of noise, then a 300 ms carrier burst 20 kHz off, then noise.
        let mut iq = noise((rate * 2.0) as usize, 0.01);
        for (i, z) in iq.iter_mut().enumerate().skip(rate as usize).take((rate * 0.3) as usize) {
            *z += Complex32::from_polar(0.5, TAU * 20e3 / rate as f32 * i as f32);
        }
        let ev = run(serde_json::json!({"bandwidth_hz": 50e3, "capture_ms": 200.0, "wait_ms": 5000.0, "keep_iq": true}), rate, &iq);
        let kinds: Vec<&str> = ev.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["analysis_started", "analysis_iq", "analysis"]);
        let m: Measurements = serde_json::from_value(ev[2].payload.clone()).unwrap();
        // Captured during the burst (from ≤ 20 ms before it), so mostly on.
        assert!(m.snr_db > 20.0 && m.duty_cycle > 0.8, "{m:?}");
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(ev[1].payload["cf32"].as_str().unwrap()).unwrap();
        let r = ev[1].payload["rate_hz"].as_f64().unwrap();
        assert_eq!(bytes.len(), (r * 0.2) as usize * 8);
    }

    #[test]
    fn a_signal_already_on_is_captured_at_once() {
        let rate = 250_000.0;
        let iq: Vec<Complex32> = (0..(rate * 0.6) as usize)
            .map(|i| Complex32::from_polar(0.5, TAU * 10e3 / rate as f32 * i as f32) + noise(1, 0.01)[0])
            .collect();
        let ev = run(serde_json::json!({"bandwidth_hz": 50e3, "capture_ms": 300.0, "wait_ms": 120000.0}), rate, &iq);
        assert_eq!(ev.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["analysis"]);
    }

    /// ADS-B-like: 120 µs replies a few dB above the noise, now and then.
    #[test]
    fn short_weak_bursts_start_the_capture() {
        let rate = 250_000.0;
        let mut iq = noise((rate * 2.0) as usize, 0.01);
        let (every, len) = ((rate * 0.05) as usize, (rate * 120e-6) as usize);
        for (i, z) in iq.iter_mut().enumerate().skip(rate as usize) {
            if i % every < len {
                *z += Complex32::from_polar(0.012, 0.0); // about 9 dB above the noise
            }
        }
        let ev = run(serde_json::json!({"bandwidth_hz": 200e3, "capture_ms": 300.0, "wait_ms": 120000.0}), rate, &iq);
        assert_eq!(ev.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["analysis_started", "analysis"]);
    }

    #[test]
    fn noise_alone_times_out() {
        let rate = 250_000.0;
        let ev = run(serde_json::json!({"bandwidth_hz": 50e3, "capture_ms": 200.0, "wait_ms": 500.0}), rate, &noise((rate * 1.0) as usize, 0.01));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, "analysis_timeout");
    }

    #[test]
    fn ook_pwm_remote() {
        // 433 MHz-style remote: 350 µs short, 1050 µs long marks, 10 repeats.
        let rate = 250_000.0;
        let us = |t: f64| (t * rate / 1e6) as usize;
        let mut sig = vec![Complex32::default(); us(5000.0)];
        for _ in 0..10 {
            for bit in 0..24 {
                let (m, g) = if bit % 3 == 0 {
                    (1050.0, 350.0)
                } else {
                    (350.0, 1050.0)
                };
                sig.extend(std::iter::repeat_n(Complex32::new(1.0, 0.0), us(m)));
                sig.extend(std::iter::repeat_n(Complex32::default(), us(g)));
            }
            sig.extend(std::iter::repeat_n(Complex32::default(), us(10_000.0)));
        }
        let nz = noise(sig.len(), 0.05);
        for (s, n) in sig.iter_mut().zip(nz) {
            *s += n;
        }
        let m = measure(&sig, rate, 50_000.0);
        assert!(m.local_guess.starts_with("OOK"), "{}", m.local_guess);
        let marks: Vec<f64> = m.mark_us.iter().map(|c| c.us).collect();
        assert!(
            marks.iter().any(|&u| (u - 350.0).abs() < 40.0)
                && marks.iter().any(|&u| (u - 1050.0).abs() < 80.0),
            "{marks:?}"
        );
        let baud = m.symbol_rate_baud.unwrap();
        assert!((baud - 2857.0).abs() < 300.0, "baud {baud}");
    }

    #[test]
    fn two_fsk() {
        // 2-FSK, ±20 kHz deviation, 4800 baud.
        let rate = 200_000.0f32;
        let spb = (rate / 4800.0) as usize;
        let mut ph = 0f32;
        let mut x = 7u32;
        let mut sig = Vec::new();
        for _ in 0..2000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let f = if (x >> 16) & 1 == 1 {
                20_000.0
            } else {
                -20_000.0
            };
            for _ in 0..spb {
                ph += TAU * f / rate;
                sig.push(Complex32::from_polar(1.0, ph));
            }
        }
        let nz = noise(sig.len(), 0.05);
        for (s, n) in sig.iter_mut().zip(nz) {
            *s += n;
        }
        let m = measure(&sig, rate as f64, 80_000.0);
        assert_eq!(m.local_guess, "2-FSK", "{m:?}");
        let shift = m.fsk_shift_hz.unwrap();
        assert!((shift - 40_000.0).abs() < 3_000.0, "shift {shift}");
        let baud = m.symbol_rate_baud.unwrap();
        assert!((baud - 4800.0).abs() < 500.0, "baud {baud}");
    }

    /// Random M-PSK, RRC-shaped (roll-off 0.35) at 10 samples a symbol, 400 Hz off, with noise.
    fn mpsk(m: u32, n: usize) -> Vec<Complex32> {
        let mut x = 99u32;
        let mut syms: Vec<Complex32> = (0..n)
            .flat_map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let s = Complex32::from_polar(10.0, TAU * ((x >> 16) % m) as f32 / m as f32);
                std::iter::once(s).chain(std::iter::repeat_n(Complex32::default(), 9))
            })
            .collect();
        sdr_dsp::Fir::new(sdr_dsp::rrc_taps(10.0, 0.35, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect()).process(&mut syms);
        let nz = noise(syms.len(), 0.05);
        syms.iter().zip(nz).enumerate().map(|(i, (s, n))| s * Complex32::from_polar(1.0, TAU * 400.0 / 48_000.0 * i as f32) + n).collect()
    }

    /// Identify says "QPSK at 4800 Bd": the order from x⁴, the rate from the baud estimator, the
    /// cycle frequency at the symbol rate and the carrier 400 Hz off.
    #[test]
    fn psk_order_and_baud() {
        for (m, name) in [(2, "BPSK"), (4, "QPSK"), (8, "8PSK")] {
            let r = measure(&mpsk(m, 8_000), 48_000.0, 20_000.0);
            assert_eq!(r.psk_order, Some(m), "{r:?}");
            let baud = r.symbol_rate_baud.unwrap();
            assert!((baud / 4800.0 - 1.0).abs() < 0.01, "{name}: {baud} Bd");
            assert!(r.local_guess.starts_with(&format!("{name} at 4")), "{}", r.local_guess);
            assert!((r.cycle_hz.unwrap() / 4800.0 - 1.0).abs() < 0.01, "{r:?}");
            assert!((r.carrier_offset_hz.unwrap() - 400.0).abs() < 20.0, "{r:?}");
        }
    }

    #[test]
    fn noise_is_noise() {
        let m = measure(&noise(100_000, 1.0), 100_000.0, 50_000.0);
        assert!(m.local_guess.contains("noise"), "{}", m.local_guess);
        assert_eq!((m.psk_order, m.cycle_hz), (None, None));
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&AnalyserPlugin);
    }

    #[test]
    fn classify_matches_the_band_and_the_features() {
        // Wide constant-envelope signal in the FM band → broadcast FM on top.
        let fm = Measurements { snr_db: 30.0, envelope_depth: 0.05, occupied_bw_hz: 150_000.0, ..Default::default() };
        assert_eq!(classify(98.5e6, &fm)[0].name, "Broadcast FM radio");

        // OOK bursts at 433.92 MHz → a 433 MHz ISM device.
        let ook = Measurements { snr_db: 20.0, envelope_depth: 0.9, duty_cycle: 0.2, bursts: 8, occupied_bw_hz: 20_000.0, ..Default::default() };
        assert!(classify(433.92e6, &ook)[0].name.starts_with("433 MHz ISM"), "{:?}", classify(433.92e6, &ook));

        // Narrow 2-FSK at 1200 baud at 153 MHz → a pager is among the candidates.
        let pager = Measurements { snr_db: 20.0, envelope_depth: 0.05, fsk_shift_hz: Some(4500.0), symbol_rate_baud: Some(1200.0), occupied_bw_hz: 12_000.0, ..Default::default() };
        assert!(classify(153.0e6, &pager).iter().any(|c| c.name.contains("Pager")), "{:?}", classify(153.0e6, &pager));

        // Services by frequency and shape.
        let top = |mhz: f64, m: &Measurements| classify(mhz * 1e6, m)[0].name.clone();
        let burst = |bw: f64| Measurements { snr_db: 20.0, envelope_depth: 0.9, duty_cycle: 0.1, bursts: 6, occupied_bw_hz: bw, ..Default::default() };
        let steady = |bw: f64| Measurements { snr_db: 20.0, envelope_depth: 0.05, occupied_bw_hz: bw, ..Default::default() };
        let fsk = |bw: f64| Measurements { snr_db: 20.0, envelope_depth: 0.05, fsk_shift_hz: Some(50e3), occupied_bw_hz: bw, ..Default::default() };
        assert!(top(1090.0, &burst(2e6)).contains("ADS-B"));
        assert_eq!(top(162.025, &fsk(12e3)), "Ships (AIS)");
        assert_eq!(top(446.00625, &steady(11e3)), "PMR446 walkie-talkie");
        assert!(top(1888.0, &burst(1.5e6)).contains("DECT"));
        assert!(top(586.0, &steady(7.6e6)).contains("DVB-T"));
        assert!(top(868.1, &steady(125e3)).contains("LoRa"));
        assert!(top(868.95, &fsk(150e3)).contains("M-Bus"));
        assert!(top(144.8, &steady(12e3)).contains("APRS"));
        assert!(top(880.5, &burst(200e3)).contains("uplink"));

        // Below the noise floor → no guess at all.
        let noise = Measurements { snr_db: 3.0, ..Default::default() };
        assert!(classify(433.92e6, &noise).is_empty());
    }

    #[test]
    fn a_swept_chirp_is_flagged_as_a_jammer() {
        let m = Measurements { snr_db: 30.0, chirp_sweep: Some((20e6, 1000.0)), ..Default::default() };
        let on_l1 = classify(1575.42e6, &m);
        let c = on_l1.iter().find(|c| c.name == "Swept-chirp jammer").expect("flagged on L1");
        assert!(c.why.contains("GNSS"), "names the GNSS band: {}", c.why);
        // Still flagged away from GNSS, without the GNSS note.
        let elsewhere = classify(100e6, &m);
        assert!(elsewhere.iter().any(|c| c.name == "Swept-chirp jammer" && !c.why.contains("GNSS")));
    }
}
