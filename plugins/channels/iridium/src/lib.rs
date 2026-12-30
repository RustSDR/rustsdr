//! Iridium Ring Alert bursts on 1626.270833 MHz (the simplex ring alert channel).
//!
//! A burst is a short unmodulated preamble, the 12-symbol unique word and the frame, DQPSK at
//! 25 ksym/s with root-raised-cosine pulses (α 0.4), shifted up to ±36 kHz by the satellite's
//! Doppler. Receive path: bursts found by power against a tracked noise floor → carrier from the
//! preamble (a DFT over a 100 Hz grid) → mix to 0 Hz and matched filter → symbol timing by
//! maximum energy → residual frequency from the fourth power → differential decoding → unique word
//! → [`frame::parse`]. Facts (25 ksym/s, the unique word, the differential bit mapping, the 0.4
//! roll-off) from gr-iridium (GPL-3.0-or-later) `lib/iridium.h`, `lib/iridium_qpsk_demod_impl.cc`
//! and `lib/burst_downmix_impl.cc`; the receiver here is our own.
//!
//! Emits `iridium` events: [`frame::RingAlert`] plus the burst's measured carrier `freq_hz` and its
//! start `unix_s`, from the settings `rf_hz` (the channel's centre, default [`RA_HZ`]) and `unix`
//! (the time of the first sample; default 0, so seconds since the channel started), for satellite
//! Doppler (`sdr_sat::doppler_fix::match_bursts`). A ring alert also pages phones by their temporary
//! identity (TMSI); those are dropped in the parser and never leave it, only their number does.

pub mod frame;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::Value;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
use std::f64::consts::TAU;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(IridiumPlugin);
}

/// The ring alert channel.
pub const RA_HZ: f64 = 1_626_270_833.0;
pub const SYMBOL_RATE: f64 = 25_000.0;
const ALPHA: f32 = 0.4;
/// Preamble symbols the synthesiser sends (downlink short preamble; simplex bursts may send more).
const PREAMBLE: usize = 16;
/// Burst length limits in symbols: a one-page ring alert is about 80, the longest 444.
const MIN_SYMS: usize = 40;
const MAX_SYMS: usize = 600;
/// Power over the noise floor that counts as a burst.
const THRESHOLD: f32 = 4.0;
/// Blocks below the threshold that end a burst (the envelope of filtered QPSK dips now and then).
const GAP: usize = 3;

struct IridiumPlugin;

impl RxChannelPlugin for IridiumPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        // ±36 kHz Doppler plus half the 35 kHz signal.
        ChannelDescriptor { id: "iridium", name: "Iridium ring alerts", min_sample_rate: 125_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut ch = Iridium::new(input_rate);
        ch.set_settings(settings)?;
        Ok(Box::new(ch))
    }
}

pub struct Iridium {
    rate: f64,
    rf_hz: f64,
    unix: f64,
    /// Samples dropped from the front of `buf` so far.
    dropped: u64,
    /// Samples per detection block (about one symbol).
    w: usize,
    buf: Vec<Complex32>,
    /// Next block to look at, in `buf`.
    pos: usize,
    floor: f32,
    /// The burst being heard: (first sample, blocks above the threshold, blocks below since).
    run: Option<(usize, usize, usize)>,
}

impl Iridium {
    pub fn new(rate: f64) -> Self {
        Self { rate, rf_hz: RA_HZ, unix: 0.0, dropped: 0, w: ((rate / SYMBOL_RATE).round() as usize).max(1), buf: Vec::new(), pos: 0, floor: 0.0, run: None }
    }

    /// Ring alerts with their carrier frequency (Hz) and start time (Unix s).
    pub fn process(&mut self, iq: &[Complex32]) -> Vec<(frame::RingAlert, f64, f64)> {
        self.buf.extend_from_slice(iq);
        let mut found = Vec::new();
        while self.pos + self.w <= self.buf.len() {
            let m = self.buf[self.pos..self.pos + self.w].iter().map(|c| c.norm_sqr()).sum::<f32>() / self.w as f32;
            let above = m > self.floor * THRESHOLD;
            // Down quickly, up slowly (about 0.4 s), so a burst hardly lifts the floor.
            let k = if m < self.floor || self.floor == 0.0 { 0.05 } else { 1e-4 };
            self.floor = if self.floor == 0.0 { m } else { self.floor + (m - self.floor) * k };
            self.run = match (self.run, above) {
                (None, true) => Some((self.pos, 1, 0)),
                (Some((s, n, _)), true) => Some((s, n + 1, 0)),
                (Some((s, n, gap)), false) if gap + 1 < GAP => Some((s, n, gap + 1)),
                (Some((s, n, _)), false) => {
                    if (MIN_SYMS..=MAX_SYMS).contains(&n) {
                        let from = s.saturating_sub(4 * self.w);
                        let to = self.pos + self.w;
                        let t = self.unix + (self.dropped + s as u64) as f64 / self.rate;
                        found.extend(demod(&self.buf[from..to], self.rate, s - from).map(|(ra, hz)| (ra, self.rf_hz + hz, t)));
                    }
                    None
                }
                (None, false) => None,
            };
            self.pos += self.w;
        }
        // Keep what a burst in progress still needs, and a few symbols before it.
        let keep = self.run.map_or(self.pos, |r| r.0).saturating_sub(4 * self.w);
        let keep = keep.max(self.pos.saturating_sub((MAX_SYMS + 8) * self.w));
        if self.run.is_some_and(|r| r.1 > MAX_SYMS) {
            // A steady carrier, not a burst: stop holding its samples.
            self.run = Some((self.pos, MAX_SYMS + 1, 0));
        }
        self.buf.drain(..keep);
        self.dropped += keep as u64;
        self.pos -= keep;
        if let Some(r) = &mut self.run {
            r.0 = r.0.saturating_sub(keep);
        }
        found
    }
}

/// Linear interpolation of `y` at fractional index `t`.
fn at(y: &[Complex32], t: f64) -> Complex32 {
    let i = t.floor() as usize;
    let f = (t - i as f64) as f32;
    match (y.get(i), y.get(i + 1)) {
        (Some(a), Some(b)) => a * (1.0 - f) + b * f,
        (Some(a), None) => *a,
        _ => Complex32::default(),
    }
}

/// Bits of a differential symbol step of k·90°: 0 → 00, 1 → 10, 2 → 11, 3 → 01.
const STEP_BITS: [[u8; 2]; 4] = [[0, 0], [1, 0], [1, 1], [0, 1]];

/// Decodes one burst; `start` is where its power rose. Also gives its carrier's offset (Hz).
fn demod(w: &[Complex32], rate: f64, start: usize) -> Option<(frame::RingAlert, f64)> {
    let sps = rate / SYMBOL_RATE;
    // The carrier: the preamble is unmodulated, so a DFT over its first symbols peaks on it.
    let pre = &w[(start + (2.0 * sps) as usize).min(w.len())..];
    let pre = &pre[..pre.len().min((12.0 * sps) as usize)];
    let power = |f: f64| {
        pre.iter()
            .enumerate()
            .map(|(k, z)| z * sdr_dsp::cis(-TAU * f * k as f64 / rate))
            .sum::<Complex32>()
            .norm_sqr()
    };
    // Doppler (±36 kHz) and the radio's own error fit in ±60 kHz.
    let half = (rate.min(120e3) / 2.0 / 100.0) as i32;
    let f0 = (-half..=half).map(|i| i as f64 * 100.0).max_by(|&a, &b| power(a).total_cmp(&power(b)))?;
    // Mix to 0 Hz, matched filter.
    let taps = sdr_dsp::rrc_taps(sps as f32, ALPHA, 4.0);
    let delay = (taps.len() - 1) / 2;
    let mut x: Vec<Complex32> = w.iter().enumerate().map(|(k, z)| z * sdr_dsp::cis(-TAU * f0 * k as f64 / rate)).collect();
    x.extend(std::iter::repeat_n(Complex32::default(), delay));
    sdr_dsp::Fir::new(taps.iter().map(|&t| Complex32::new(t, 0.0)).collect()).process(&mut x);
    let y = &x[delay..];
    // Symbol timing: the phase (of 16 per symbol) where the symbols carry the most energy.
    let n = ((y.len() as f64 - 1.0) / sps) as usize;
    let energy = |t0: f64| (0..n).map(|k| at(y, t0 + k as f64 * sps).norm_sqr()).sum::<f32>();
    let t0 = (0..16).map(|i| i as f64 * sps / 16.0).max_by(|&a, &b| energy(a).total_cmp(&energy(b)))?;
    let s: Vec<Complex32> = (0..n).map(|k| at(y, t0 + k as f64 * sps)).collect();
    // Residual frequency: QPSK to the fourth power is a plain carrier.
    let d4 = s.windows(2).map(|p| p[1].powi(4) * p[0].powi(4).conj()).sum::<Complex32>();
    let rot = Complex32::from_polar(1.0, -d4.arg() / 4.0);
    let hz = f0 + d4.arg() as f64 / 4.0 * SYMBOL_RATE / TAU;
    let steps: Vec<usize> = s
        .windows(2)
        .map(|p| ((p[1] * p[0].conj() * rot).arg() / FRAC_PI_2).round().rem_euclid(4.0) as usize)
        .collect();
    // The unique word within the first symbols (after the preamble), up to 3 bits wrong.
    let bits: Vec<u8> = steps.iter().flat_map(|&k| STEP_BITS[k]).collect();
    let uw = (0..steps.len().min(PREAMBLE + 80).saturating_sub(12))
        .map(|i| (frame::UW_BITS.iter().zip(&bits[2 * i..]).filter(|(a, b)| a != b).count(), i))
        .min()
        .filter(|&(d, _)| d <= 3)?
        .1;
    // The unique word reads the same either way round; the frame says which way I and Q are.
    frame::parse(&bits[2 * uw + 24..])
        .or_else(|| {
            let flipped: Vec<u8> = steps[uw + 12..].iter().flat_map(|&k| STEP_BITS[(4 - k) % 4]).collect();
            frame::parse(&flipped)
        })
        .map(|ra| (ra, hz))
}

impl RxChannel for Iridium {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for (ra, hz, t) in Iridium::process(self, iq) {
            let mut p = serde_json::to_value(&ra).unwrap_or_default();
            (p["freq_hz"], p["unix_s"]) = (hz.into(), t.into());
            out.events.push(PluginEvent { source: 0, kind: "iridium".into(), payload: p });
        }
    }

    fn settings(&self) -> Value {
        serde_json::json!({ "rf_hz": self.rf_hz, "unix": self.unix })
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let Value::Object(m) = settings else {
            return if settings.is_null() { Ok(()) } else { Err(Error::InvalidArgument("iridium settings are an object".into())) };
        };
        for (k, v) in m {
            match (k.as_str(), v.as_f64()) {
                ("rf_hz", Some(f)) if f > 0.0 => self.rf_hz = f,
                ("unix", Some(t)) => self.unix = t,
                _ => return Err(Error::InvalidArgument(format!("iridium: {k} {v} (settings: rf_hz, unix)"))),
            }
        }
        Ok(())
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// One burst at `rate` (complex baseband, peak about 1): the preamble, the unique word and
    /// `bits` (from [`frame::build`]), RRC-shaped.
    pub fn iq(bits: &[u8], rate: f64) -> Vec<Complex32> {
        let mut q = 0usize;
        let mut syms = vec![Complex32::from_polar(1.0, FRAC_PI_4); PREAMBLE];
        for p in frame::UW_BITS.chunks(2).chain(bits.chunks(2)) {
            q = (q + STEP_BITS.iter().position(|b| b == p).unwrap_or(0)) % 4;
            syms.push(Complex32::from_polar(1.0, FRAC_PI_4 + q as f32 * FRAC_PI_2));
        }
        let sps = rate / SYMBOL_RATE;
        let span = 4.0;
        let n = ((syms.len() as f64 + 2.0 * span) * sps) as usize;
        let peak = sdr_dsp::rrc(0.0, ALPHA);
        (0..n)
            .map(|i| {
                let t = i as f64 / sps - span;
                let k0 = (t - span).ceil().max(0.0) as usize;
                let k1 = ((t + span).floor() as usize).min(syms.len().saturating_sub(1));
                (k0..=k1).map(|k| syms[k] * sdr_dsp::rrc((t - k as f64) as f32, ALPHA)).sum::<Complex32>() / peak
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One burst shifted by `cfo` Hz with noise and silence around it, through the plugin.
    fn run(burst: &[Complex32], rate: f64, cfo: f64, noise: f32) -> Vec<PluginEvent> {
        let mut x = 99u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * noise
        };
        let lead = (0.03 * rate) as usize;
        let iq: Vec<Complex32> = (0..lead + burst.len() + lead)
            .map(|k| {
                let s = k.checked_sub(lead).and_then(|i| burst.get(i)).map_or(Complex32::default(), |&s| s * sdr_dsp::cis(TAU * cfo * k as f64 / rate));
                s + Complex32::new(rnd(), rnd())
            })
            .collect();
        let mut ch = IridiumPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(3_217) {
            ch.process(c, &mut out);
        }
        out.events
    }

    #[test]
    fn ring_alert_burst_end_to_end() {
        let tmsi = 0x113D_BAF8u32;
        let bits = frame::build(16, 37, [1396, 711, 862], 7, &[tmsi]);
        // The last case has I and Q swapped.
        for (rate, cfo, swap) in [(2_400_000.0 / 19.0, 21_300.0, false), (250_000.0, -34_000.0, false), (125_000.0, 3_000.0, true)] {
            let burst: Vec<Complex32> = synth::iq(&bits, rate).iter().map(|c| if swap { Complex32::new(c.im, c.re) } else { *c }).collect();
            let ev = run(&burst, rate, cfo, 0.3);
            assert_eq!(ev.len(), 1, "{rate} {cfo}: {ev:?}");
            let p = &ev[0].payload;
            assert_eq!((p["sat"].as_u64(), p["beam"].as_u64(), p["pages"].as_u64(), p["satellite"].as_bool()), (Some(16), Some(37), Some(1), Some(true)), "{p}");
            assert_eq!(((p["lat"].as_f64().unwrap() * 100.0).round(), p["alt_km"].as_f64().unwrap().round()), (2882.0, 797.0), "{p}");
            // The carrier to a few Hz, the start within a few symbols of the 30 ms lead.
            assert!((p["freq_hz"].as_f64().unwrap() - (RA_HZ + cfo)).abs() < 5.0, "{p}");
            assert!((p["unix_s"].as_f64().unwrap() - 0.03).abs() < 2e-4, "{p}");
            let text = p.to_string();
            assert!(!text.contains(&tmsi.to_string()) && !text.to_lowercase().contains("113dbaf8"), "{text}");
        }
    }

    #[test]
    fn noise_and_a_damaged_burst_give_nothing() {
        let rate = 125_000.0;
        assert!(run(&[], rate, 0.0, 0.3).is_empty());
        let mut bits = frame::build(3, 1, frame::xyz(56.0, 11.0, 780.0), 2, &[]);
        for i in (0..60).step_by(4) {
            bits[i] ^= 1;
        }
        assert!(run(&synth::iq(&bits, rate), rate, 5_000.0, 0.3).is_empty());
        // A steady carrier is not a burst.
        assert!(run(&vec![Complex32::new(0.7, 0.7); rate as usize / 2], rate, 1_000.0, 0.3).is_empty());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&IridiumPlugin);
    }
}
