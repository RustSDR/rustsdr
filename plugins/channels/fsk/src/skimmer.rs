//! Skimmers: every CW or RTTY signal in the channel decoded at once, listing who is on the air
//! and where. Once a second an averaged spectrum finds the signals (a CW carrier, or an RTTY tone
//! pair 170 Hz apart, standing 10 dB over the noise floor). Each one gets its own narrow
//! receiver: mixed to 0 Hz, filtered, and fed to the ordinary Morse decoder
//! ([`sdr_dsp::cw::CwDecoder`]) or RTTY decoder ([`crate::rtty`]). The last two seconds are kept,
//! so a signal's first characters are decoded too. A callsign is spotted when it follows "DE" or
//! appears twice. Emits `skimmer` {mode, freq_hz, call, wpm | baud, text} once per call and
//! signal; `freq_hz` is the offset from the channel centre (the carrier, or the RTTY mark/space
//! centre).

use crate::rtty::{self, Rtty};
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::cw::CwDecoder;
use sdr_dsp::{Decimator, Fir, Nco, PowerAverager, hann};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

/// Wider channels are decimated to about this rate.
const MAX_RATE: f64 = 96_000.0;
const MAX_SIGNALS: usize = 32;
/// A signal goes after this many seconds unseen.
const LINGER_S: f64 = 15.0;
/// A peak must stand this far over the median of the spectrum (power ratio, 10 dB).
const SNR: f32 = 10.0;
/// A peak this much weaker (25 dB) than one within 500 Hz is taken for its key clicks.
const CLICKS: f32 = 316.0;
/// A call spotted again within this many Hz and seconds is the same spot.
const SAME_SPOT: (f64, f64) = (500.0, 120.0);
const RTTY_SHIFT: f64 = 170.0;
/// Text kept per signal for finding calls.
const KEEP_CHARS: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// "cw" or "rtty".
    pub mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { mode: "cw".into() }
    }
}

pub(crate) struct SkimmerPlugin;

impl RxChannelPlugin for SkimmerPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "skimmer", name: "CW / RTTY skimmer", min_sample_rate: 8_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Skimmer::new(serde_json::from_value(settings).unwrap_or_default(), input_rate).map(|s| Box::new(s) as Box<dyn RxChannel>)
    }
}

enum Decoder {
    Cw(CwDecoder),
    Rtty(Box<Rtty>, ChannelOutput),
}

/// One signal's receiver.
struct Signal {
    freq: f64,
    nco: Nco,
    dec: Decimator,
    fir: Fir,
    buf: Vec<Complex32>,
    decoder: Decoder,
    seen: f64,
    text: String,
    spotted: Vec<String>,
    /// RTTY: the speed its decoder found.
    baud: f64,
}

impl Signal {
    fn new(cw: bool, freq: f64, rate: f64, now: f64) -> Self {
        // CW: ~500 S/s, then ±80 Hz. RTTY: ~8 kS/s for the RTTY decoder, then ±300 Hz.
        let target = if cw { 500.0 } else { 8_000.0 };
        let factor = ((rate / target).floor() as usize).max(1);
        let out = rate / factor as f64;
        let decoder = if cw {
            Decoder::Cw(CwDecoder::new(out))
        } else {
            let s = rtty::Settings { shift: Some(RTTY_SHIFT), ..Default::default() };
            Decoder::Rtty(Box::new(Rtty::new(s, out)), ChannelOutput::default())
        };
        Self {
            freq,
            nco: Nco::new(freq, rate),
            dec: Decimator::new(factor),
            fir: if cw { Fir::lowpass(63, 80.0 / out) } else { Fir::lowpass(129, 300.0 / out) },
            buf: Vec::new(),
            decoder,
            seen: now,
            text: String::new(),
            spotted: Vec::new(),
            baud: 0.0,
        }
    }

    fn process(&mut self, iq: &[Complex32]) {
        let mut x = iq.to_vec();
        self.nco.mix(&mut x);
        self.buf.clear();
        self.dec.process(&x, &mut self.buf);
        self.fir.process(&mut self.buf);
        let text = match &mut self.decoder {
            Decoder::Cw(d) => {
                d.process(&self.buf);
                d.take_text()
            }
            Decoder::Rtty(d, out) => {
                d.process(&self.buf, out);
                let mut text = String::new();
                for e in out.events.drain(..) {
                    self.baud = e.payload["baud"].as_f64().unwrap_or(self.baud);
                    text += e.payload["text"].as_str().unwrap_or("");
                }
                text
            }
        };
        self.text.push_str(&text.to_ascii_uppercase());
        if let Some(cut) = self.text.char_indices().rev().nth(KEEP_CHARS).map(|(i, _)| i) {
            self.text.drain(..cut);
        }
    }
}

/// A callsign: a prefix of one to three letters and digits with at least one letter, a digit,
/// then one to four letters (OZ1ABC, 9A1AA, 2E0XYZ, K1A). Portable suffixes are dropped.
pub fn is_call(t: &str) -> bool {
    let t = t.split('/').max_by_key(|p| p.len()).unwrap_or("");
    let Some(d) = t.rfind(|c: char| c.is_ascii_digit()) else { return false };
    let (prefix, suffix) = (&t[..d], &t[d + 1..]);
    (1..=3).contains(&prefix.len())
        && prefix.chars().all(|c| c.is_ascii_alphanumeric())
        && prefix.chars().any(|c| c.is_ascii_alphabetic())
        && (1..=4).contains(&suffix.len())
        && suffix.chars().all(|c| c.is_ascii_alphabetic())
}

/// The calls in `text`: those after "DE", and those sent at least twice. A word still being
/// received (no space after it yet) does not count.
pub fn calls(text: &str) -> Vec<String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '/';
    let done = text.trim_end_matches(word);
    let words: Vec<&str> = done.split(|c: char| !word(c)).filter(|w| !w.is_empty()).collect();
    let mut out: Vec<String> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let after_de = i > 0 && words[i - 1] == "DE";
        if is_call(w) && (after_de || words.iter().filter(|x| *x == w).count() >= 2) && !out.iter().any(|c| c == w) {
            out.push(w.to_string());
        }
    }
    out
}

struct Skimmer {
    settings: Settings,
    cw: bool,
    dec: Decimator,
    rate: f64,
    x: Vec<Complex32>,
    avg: PowerAverager,
    block: Vec<Complex32>,
    blocks: usize,
    every: usize,
    hist: VecDeque<Complex32>,
    signals: Vec<Signal>,
    /// Recent spots: (call, Hz, seconds).
    spots: Vec<(String, f64, f64)>,
    t: f64,
}

impl Skimmer {
    fn new(settings: Settings, input_rate: f64) -> Result<Self> {
        let cw = match settings.mode.as_str() {
            "cw" => true,
            "rtty" => false,
            m => return Err(Error::InvalidArgument(format!("unknown skimmer mode {m}: cw or rtty"))),
        };
        let factor = (input_rate / MAX_RATE).ceil().max(1.0) as usize;
        let rate = input_rate / factor as f64;
        // About 6 Hz bins, a spectrum every second.
        let n = ((rate / 6.0) as usize).next_power_of_two();
        Ok(Self {
            settings,
            cw,
            dec: Decimator::new(factor),
            rate,
            x: Vec::new(),
            avg: PowerAverager::new(&hann(n)),
            block: Vec::with_capacity(n),
            blocks: 0,
            every: (rate / n as f64).round().max(1.0) as usize,
            hist: VecDeque::new(),
            signals: Vec::new(),
            spots: Vec::new(),
            t: 0.0,
        })
    }

    /// Signal frequencies (Hz from the centre) in the averaged spectrum, strongest first.
    fn find(&mut self) -> Vec<f64> {
        let s = self.avg.take_mean();
        let n = s.len();
        let hz = self.rate / n as f64;
        let mut sorted = s.clone();
        sorted.sort_by(f32::total_cmp);
        let floor = sorted[n / 2].max(1e-30);
        let edge = (n as f64 * 0.05) as usize + 1;
        let (score, near): (Vec<f32>, usize) = if self.cw {
            (s.clone(), (40.0 / hz).ceil() as usize)
        } else {
            let k = (RTTY_SHIFT / hz).round() as usize;
            ((0..n).map(|i| if i + k < n { s[i].min(s[i + k]) } else { 0.0 }).collect(), (100.0 / hz).ceil() as usize)
        };
        let mut peaks: Vec<(f32, usize)> = (edge..n - edge)
            .filter(|&i| score[i] > SNR * floor && (i.saturating_sub(near)..(i + near + 1).min(n)).all(|j| score[j] < score[i] || (score[j] == score[i] && j >= i)))
            .map(|i| (score[i], i))
            .collect();
        peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
        // Key clicks and splatter beside a strong signal are not signals of their own.
        let wide = (500.0 / hz) as usize;
        let all = peaks.clone();
        peaks.retain(|&(p, i)| !all.iter().any(|&(q, j)| q > CLICKS * p && i.abs_diff(j) < wide));
        peaks.truncate(MAX_SIGNALS);
        let shift_bins = if self.cw { 0.0 } else { RTTY_SHIFT / hz / 2.0 };
        peaks.iter().map(|&(_, i)| (i as f64 + shift_bins - (n / 2) as f64) * hz).collect()
    }
}

impl RxChannel for Skimmer {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.x.clear();
        self.dec.process(iq, &mut self.x);
        let x = std::mem::take(&mut self.x);
        self.t += x.len() as f64 / self.rate;
        let keep = (2.0 * self.rate) as usize;
        self.hist.extend(&x);
        if self.hist.len() > keep {
            self.hist.drain(..self.hist.len() - keep);
        }
        for &v in &x {
            self.block.push(v);
            if self.block.len() == self.avg.size() {
                self.avg.add(&self.block);
                self.block.clear();
                self.blocks += 1;
                if self.blocks == self.every {
                    self.blocks = 0;
                    let tol = if self.cw { 30.0 } else { 60.0 };
                    for f in self.find() {
                        if let Some(s) = self.signals.iter_mut().find(|s| (s.freq - f).abs() < tol) {
                            s.seen = self.t;
                        } else if self.signals.len() < MAX_SIGNALS {
                            // A new signal: decode the recent past first.
                            let mut s = Signal::new(self.cw, f, self.rate, self.t);
                            let past: Vec<Complex32> = self.hist.iter().copied().collect();
                            s.process(&past[..past.len().saturating_sub(x.len())]);
                            self.signals.push(s);
                        }
                    }
                    self.signals.retain(|s| self.t - s.seen < LINGER_S);
                }
            }
        }
        let t = self.t;
        self.spots.retain(|s| t - s.2 < SAME_SPOT.1);
        for s in &mut self.signals {
            s.process(&x);
            for call in calls(&s.text) {
                if s.spotted.contains(&call) {
                    continue;
                }
                s.spotted.push(call.clone());
                if self.spots.iter().any(|(c, f, _)| *c == call && (f - s.freq).abs() < SAME_SPOT.0) {
                    continue;
                }
                self.spots.push((call.clone(), s.freq, t));
                let mut p = json!({
                    "mode": if self.cw { "CW" } else { "RTTY" },
                    "freq_hz": (s.freq * 10.0).round() / 10.0,
                    "call": call,
                    "text": s.text.trim(),
                });
                match &s.decoder {
                    Decoder::Cw(d) => p["wpm"] = json!(d.wpm.round()),
                    Decoder::Rtty(..) => p["baud"] = json!(s.baud),
                }
                out.events.push(PluginEvent { source: 0, kind: "skimmer".into(), payload: p });
            }
        }
        self.x = x;
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s != self.settings {
            *self = Self::new(s, self.rate * self.dec.factor() as f64)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use crate::test_util::run;
    use std::f64::consts::TAU;

    #[test]
    fn finds_calls() {
        assert!(["OZ1ABC", "9A1AA", "2E0XYZ", "K1A", "DL/OZ1ABC", "OZ1ABC/P", "W1AW"].iter().all(|c| is_call(c)));
        assert!(!["CQ", "599", "TEST", "73", "JO65", "QRZ", "1ABC", "OZ12"].iter().any(|c| is_call(c)));
        assert_eq!(calls("CQ CQ DE OZ1ABC OZ1ABC K"), ["OZ1ABC"]);
        assert_eq!(calls("DL2XYZ UR 599 599 BK"), Vec::<String>::new());
        assert_eq!(calls("TEST SM5AAA TEST SM5AAA "), ["SM5AAA"]);
        assert_eq!(calls("CQ DE OZ1A"), Vec::<String>::new());
    }

    /// Keying with 5 ms edges, as transmitters shape it.
    fn shaped(on: &[bool], rate: f64) -> Vec<f32> {
        let n = (0.005 * rate) as usize;
        let mut sum = 0.0;
        (0..on.len())
            .map(|i| {
                sum += on[i] as u8 as f32 - if i >= n { on[i - n] as u8 as f32 } else { 0.0 };
                sum / n as f32
            })
            .collect()
    }

    /// Several signals at once, each with noise between them; and noise alone spots nothing.
    fn band(cw: bool, signals: &[(f64, &str)], rate: f64) -> Vec<Complex32> {
        let parts: Vec<Vec<f32>> = signals
            .iter()
            .map(|&(_, text)| if cw { shaped(&sdr_dsp::cw::keying(text, 22.0, rate), rate) } else { synth::rtty(text, 45.45, RTTY_SHIFT, false, rate) })
            .collect();
        let len = parts.iter().map(Vec::len).max().unwrap_or(0) + rate as usize;
        let mut x = 0x2545_F491u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let mut phases = vec![0.0f64; signals.len()];
        (0..len)
            .map(|i| {
                let mut v = Complex32::new(rnd() * 0.3, rnd() * 0.3);
                for (k, (&(f, _), p)) in signals.iter().zip(&parts).enumerate() {
                    let (amp, dev) = if cw { (p.get(i).copied().unwrap_or(0.0), 0.0) } else { (if i < p.len() { 1.0 } else { 0.0 }, p.get(i).copied().unwrap_or(0.0) as f64) };
                    phases[k] = (phases[k] + TAU * (f + dev) / rate) % TAU;
                    v += Complex32::from_polar(amp, phases[k] as f32);
                }
                v
            })
            .collect()
    }

    #[test]
    fn skims_every_cw_signal() {
        let rate = 48_000.0;
        let sigs = [(-9_000.0, "CQ CQ DE OZ1ABC OZ1ABC K"), (-1_200.0, "CQ TEST DE DL2XYZ DL2XYZ TEST"), (300.0, "CQ CQ DE SM5AAA K"), (500.0, "CQ DE PA3BBB PA3BBB K"), (7_500.0, "UR 599 599 BK")];
        let ev = run(&SkimmerPlugin, Value::Null, rate, &band(true, &sigs, rate));
        let mut got: Vec<(String, f64)> = ev.iter().map(|e| (e["call"].as_str().unwrap().to_string(), e["freq_hz"].as_f64().unwrap())).collect();
        got.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["OZ1ABC", "DL2XYZ", "SM5AAA", "PA3BBB"], "{ev:?}");
        for ((_, f), want) in got.iter().zip([-9_000.0, -1_200.0, 300.0, 500.0]) {
            assert!((f - want).abs() < 15.0, "{f} {want}");
        }
        assert!(run(&SkimmerPlugin, Value::Null, rate, &band(true, &[], rate)).is_empty());
    }

    #[test]
    fn skims_every_rtty_signal() {
        let rate = 24_000.0;
        let sigs = [(-4_000.0, "RYRYRY CQ CQ DE OZ1RST OZ1RST PSE K "), (1_500.0, "RYRYRY CQ TEST DE W1AW W1AW TEST ")];
        let ev = run(&SkimmerPlugin, json!({"mode": "rtty"}), rate, &band(false, &sigs, rate));
        let got: Vec<(&str, f64)> = ev.iter().map(|e| (e["call"].as_str().unwrap(), e["freq_hz"].as_f64().unwrap())).collect();
        assert_eq!(got.len(), 2, "{ev:?}");
        assert!(ev.iter().all(|e| e["baud"] == 45.45), "{ev:?}");
        for (call, f) in [("OZ1RST", -4_000.0), ("W1AW", 1_500.0)] {
            assert!(got.iter().any(|g| g.0 == call && (g.1 - f).abs() < 20.0), "{call} {got:?}");
        }
        assert!(SkimmerPlugin.create(json!({"mode": "psk"}), rate).is_err());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&SkimmerPlugin);
    }
}
