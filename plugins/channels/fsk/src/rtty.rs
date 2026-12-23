//! RTTY: asynchronous ITA2 (start bit, 5 data bits, stop bits) on 2-FSK. Emits `rtty`
//! {text, baud, shift, inverted} with each new piece of text.
//!
//! The shift comes from the spectrum (the strongest tone pair 170, 425, 450 or 850 Hz apart).
//! Baud rate and polarity are found by decoding with every candidate at once: the right one has
//! its stop bits where they belong and its space runs whole multiples of a bit long.

use crate::code::Ita2;
use crate::{Front, ToneDetector, Tuned, Tuner};
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f32::consts::TAU;

pub const BAUDS: [f64; 3] = [45.45, 50.0, 75.0];
pub const SHIFTS: [f64; 4] = [170.0, 425.0, 450.0, 850.0];
/// Candidates need this many characters before they can be chosen.
const MIN_CHARS: u32 = 8;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// `None` finds it.
    pub baud: Option<f64>,
    pub shift: Option<f64>,
    /// Mark on the lower tone. `None` finds it.
    pub inverted: Option<bool>,
    /// Back to letters after a space, as most amateur stations expect.
    pub unshift_on_space: bool,
    /// "DWD": the German weather service, 50 Bd, 450 Hz.
    pub preset: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            baud: None,
            shift: None,
            inverted: None,
            unshift_on_space: true,
            preset: String::new(),
        }
    }
}

pub(crate) struct RttyPlugin;

impl RxChannelPlugin for RttyPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "rtty",
            name: "RTTY",
            min_sample_rate: 8_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut s: Settings = serde_json::from_value(settings).unwrap_or_default();
        if s.preset.eq_ignore_ascii_case("dwd") {
            s.baud.get_or_insert(50.0);
            s.shift.get_or_insert(450.0);
        }
        Ok(Box::new(Rtty::new(s, input_rate)))
    }
}

/// One candidate (baud rate, polarity): an asynchronous character framer on its detector.
struct Framer {
    det: usize,
    baud: f64,
    inv: bool,
    /// Samples per bit.
    len: f32,
    /// Since the start bit's zero crossing: samples, the next bit's sampling time and its number.
    t: Option<(f32, f32, u32)>,
    code: u8,
    prev: f32,
    /// Running length of the current space run, and the mean phasor of run lengths in bits.
    run: f32,
    coh: Complex32,
    /// Share of characters with a good start and stop bit.
    q: f32,
    chars: u32,
    ita2: Ita2,
    pending: String,
}

impl Framer {
    fn new(det: usize, baud: f64, inv: bool, rate: f64, unshift_on_space: bool) -> Self {
        Self {
            det,
            baud,
            inv,
            len: (rate / baud) as f32,
            t: None,
            code: 0,
            prev: 0.0,
            run: 0.0,
            coh: Complex32::default(),
            q: 0.0,
            chars: 0,
            ita2: Ita2::new(unshift_on_space),
            pending: String::new(),
        }
    }

    fn push(&mut self, d: f32) {
        let d = if self.inv { -d } else { d };
        if d < 0.0 {
            self.run += 1.0;
        } else if self.run > 0.0 {
            if self.run > 0.5 * self.len {
                let p = Complex32::from_polar(1.0, TAU * self.run / self.len);
                self.coh += (p - self.coh) * 0.05;
            }
            self.run = 0.0;
        }
        match &mut self.t {
            None => {
                if self.prev >= 0.0 && d < 0.0 {
                    // The detector is one bit long: its zero crossing is half a bit into the start
                    // bit, so bit k is best sampled k + ½ bits later.
                    self.t = Some((0.0, 0.5 * self.len, 0));
                    self.code = 0;
                }
            }
            Some((t, next, k)) => {
                *t += 1.0;
                if *t >= *next {
                    let mark = d > 0.0;
                    *next += self.len;
                    *k += 1;
                    match *k {
                        1 if mark => self.t = None,
                        1 => {}
                        2..=6 => self.code |= (mark as u8) << (*k - 2),
                        _ => {
                            self.t = None;
                            self.q += (mark as u8 as f32 - self.q) * 0.1;
                            if mark {
                                self.chars += 1;
                                if let Some(c) = self.ita2.decode(self.code) {
                                    self.pending.push(c);
                                    if self.pending.len() > 4_000 {
                                        self.pending.drain(..2_000);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        self.prev = d;
    }

    fn score(&self) -> f32 {
        if self.chars < MIN_CHARS {
            0.0
        } else {
            // Runs a whole number of bits long point the phasor to 1; other bit lengths turn it.
            self.q * self.coh.re.max(0.0)
        }
    }
}

/// RTTY's protocol half on its own: a one-bit-long mark-minus-space level (> 0 is mark) at `rate`
/// to text, for a flowgraph that does the demodulation with its own blocks.
pub struct RttyLevels(Framer);

impl RttyLevels {
    pub fn new(rate: f64, baud: f64, inverted: bool) -> Self {
        Self(Framer::new(0, baud, inverted, rate, true))
    }

    /// The levels; the text they finished.
    pub fn push(&mut self, levels: &[f32]) -> String {
        levels.iter().for_each(|&d| self.0.push(d));
        std::mem::take(&mut self.0.pending)
    }
}

pub(crate) struct Rtty {
    settings: Settings,
    front: Front,
    tuner: Tuner,
    bauds: Vec<f64>,
    dets: Vec<ToneDetector>,
    framers: Vec<Framer>,
    active: Option<usize>,
    replay: Vec<Complex32>,
}

impl Rtty {
    pub(crate) fn new(settings: Settings, input_rate: f64) -> Self {
        let front = Front::new(input_rate, 8_000.0);
        let rate = front.rate;
        let shifts = settings.shift.map_or(SHIFTS.to_vec(), |s| vec![s]);
        let bauds: Vec<f64> = settings.baud.map_or(BAUDS.to_vec(), |b| vec![b]);
        let mut rtty = Self {
            tuner: Tuner::new(rate, shifts, 3_000.0),
            dets: bauds.iter().map(|&b| ToneDetector::new(rate, b)).collect(),
            bauds,
            framers: Vec::new(),
            active: None,
            replay: Vec::new(),
            front,
            settings,
        };
        rtty.reset();
        rtty
    }

    fn reset(&mut self) {
        let (rate, bauds) = (self.front.rate, &self.bauds);
        self.active = None;
        self.framers = (0..bauds.len())
            .flat_map(|det| [false, true].map(|inv| (det, inv)))
            .filter(|(_, inv)| self.settings.inverted.is_none_or(|i| i == *inv))
            .map(|(det, inv)| Framer::new(det, bauds[det], inv, rate, self.settings.unshift_on_space))
            .collect();
    }
}

impl RxChannel for Rtty {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let x = self.front.process(iq);
        let old_shift = self.tuner.tones.map(|t| t.2);
        let tuned = self.tuner.push(x);
        let Some((lo, hi, shift)) = self.tuner.tones else {
            return;
        };
        if tuned != Tuned::Same {
            self.dets.iter_mut().for_each(|d| d.set_tones(lo, hi));
        }
        // A new signal: start the candidates over.
        let src = if tuned == Tuned::Found || old_shift.is_some_and(|s| s != shift) {
            self.replay = self.tuner.hist.iter().copied().collect();
            self.reset();
            &self.replay
        } else {
            self.front.out.as_slice()
        };
        for &s in src {
            for (i, det) in self.dets.iter_mut().enumerate() {
                let d = det.push(s);
                self.framers
                    .iter_mut()
                    .filter(|f| f.det == i)
                    .for_each(|f| f.push(d));
            }
        }
        let score = |i: &usize| self.framers[*i].score();
        if let Some(best) = (0..self.framers.len()).max_by(|a, b| score(a).total_cmp(&score(b)))
            && score(&best) > 0.35
            && self.active.is_none_or(|a| score(&best) > score(&a) + 0.15)
        {
            self.active = Some(best);
        }
        let Some(a) = self.active else { return };
        let text = std::mem::take(&mut self.framers[a].pending);
        self.framers.iter_mut().for_each(|f| f.pending.clear());
        if !text.is_empty() {
            let f = &self.framers[a];
            out.events.push(PluginEvent {
                source: 0,
                kind: "rtty".into(),
                payload: json!({ "text": text, "baud": f.baud, "shift": shift, "inverted": f.inv }),
            });
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s != self.settings {
            *self = Self::new(s, self.front.rate * self.front.dec.factor() as f64);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use crate::test_util::{modulate, run};

    const TEXT: &str =
        "RYRYRYRYRY CQ CQ CQ DE OZ1RST OZ1RST PSE K\nTNX FER QSO, 599 IN JO65/55.7N 12.5E = 73 ";

    fn decode(baud: f64, shift: f64, inverted: bool, centre: f32, settings: Value) -> Vec<Value> {
        let rate = 48_000.0;
        let freq = synth::rtty(TEXT, baud, shift, inverted, rate);
        run(
            &RttyPlugin,
            settings,
            rate,
            &modulate(&freq, rate, centre, 0.5, 0.5),
        )
    }

    fn text(ev: &[Value]) -> String {
        ev.iter().map(|e| e["text"].as_str().unwrap()).collect()
    }

    #[test]
    fn finds_baud_shift_and_polarity() {
        for (baud, shift, inverted, centre) in [
            (45.45, 170.0, false, 1_500.0),
            (50.0, 450.0, true, -800.0),
            (50.0, 425.0, false, 2_000.0),
            (75.0, 850.0, false, 300.0),
        ] {
            for mistune in [-20.0, 20.0] {
                let ev = decode(baud, shift, inverted, centre + mistune, Value::Null);
                let got = text(&ev);
                assert!(
                    got.contains(&TEXT[12..]),
                    "{baud} {shift} {inverted}: {got:?}"
                );
                let last = ev.last().unwrap();
                assert_eq!(
                    (last["baud"].as_f64(), last["shift"].as_f64()),
                    (Some(baud), Some(shift))
                );
                assert_eq!(last["inverted"], inverted);
            }
        }
    }

    #[test]
    fn preset_pins_baud_and_shift() {
        let ev = decode(50.0, 450.0, false, 1_000.0, json!({"preset": "DWD"}));
        assert!(text(&ev).contains(&TEXT[12..]));
        // Pinned to the wrong polarity: nothing readable comes out.
        let ev = decode(45.45, 170.0, false, 1_000.0, json!({"inverted": true}));
        assert!(!text(&ev).contains("CQ CQ"), "{}", text(&ev));
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&RttyPlugin);
    }
}
