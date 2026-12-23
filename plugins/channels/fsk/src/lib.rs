//! Text modes on 2-FSK, written from the public standards: RTTY (ITU-T S.2 / ITA2), NAVTEX
//! (ITU-R M.476 / M.625 SITOR-B with FEC mode B, message format of M.540) and DSC (ITU-R M.493).
//! Three channel plugins, each emitting its own event kind:
//! - `rtty` {text, baud, shift}: 45.45/50/75 Bd, 170/425/450/850 Hz, either polarity, all found automatically.
//! - `navtex` {station, type, type_name, number, text, complete}: 100 Bd, 170 Hz.
//! - `dsc` {format, category, from_mmsi, to, nature, lat, lon, text, ecc_ok}: VHF channel 70
//!   (FM, 1200 Bd, 1300/2100 Hz) or MF/HF (100 Bd, 170 Hz).
//! - `skimmer` {mode, freq_hz, call, ...}: every CW or RTTY signal in the channel at once (see
//!   [`skimmer`]).
//!
//! The shortwave modes demodulate SSB themselves from the channel's IQ and look for the tone pair
//! anywhere within ±3 kHz, so both a USB dial frequency (tones at 1–2.5 kHz) and tuning onto the
//! signal work.

pub mod code;
pub mod dsc;
pub mod navtex;
pub mod rtty;
pub mod skimmer;
pub mod synth;

use num_complex::{Complex32, Complex64};
use sdr_dsp::{Decimator, PowerAverager, hann};
use sdr_plugin_api::Registry;
use std::collections::VecDeque;
use std::f64::consts::TAU;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(rtty::RttyPlugin);
    reg.add_rx_channel(navtex::NavtexPlugin);
    reg.add_rx_channel(dsc::DscPlugin);
    reg.add_rx_channel(skimmer::SkimmerPlugin);
}

/// Decimates the channel IQ by an integer factor to about `target` S/s.
struct Front {
    dec: Decimator,
    out: Vec<Complex32>,
    rate: f64,
}

impl Front {
    fn new(input_rate: f64, target: f64) -> Self {
        let factor = ((input_rate / target).floor() as usize).max(1);
        Self {
            dec: Decimator::new(factor),
            out: Vec::new(),
            rate: input_rate / factor as f64,
        }
    }

    fn process(&mut self, iq: &[Complex32]) -> &[Complex32] {
        self.out.clear();
        self.dec.process(iq, &mut self.out);
        &self.out
    }
}

/// Non-coherent 2-FSK detector: the energy at each tone over the last bit. Returns
/// (high − low) / (high + low) in −1..1, positive for the higher tone.
struct ToneDetector {
    rate: f64,
    step: [f64; 2],
    phase: [f64; 2],
    hist: VecDeque<[Complex64; 2]>,
    sum: [Complex64; 2],
}

impl ToneDetector {
    fn new(rate: f64, baud: f64) -> Self {
        let len = (rate / baud).round().max(1.0) as usize;
        Self {
            rate,
            step: [0.0; 2],
            phase: [0.0; 2],
            hist: VecDeque::from(vec![[Complex64::default(); 2]; len]),
            sum: [Complex64::default(); 2],
        }
    }

    fn set_tones(&mut self, lo: f64, hi: f64) {
        self.step = [-TAU * lo / self.rate, -TAU * hi / self.rate];
    }

    fn push(&mut self, x: Complex32) -> f32 {
        let x = Complex64::new(x.re as f64, x.im as f64);
        let old = self.hist.pop_front().unwrap_or_default();
        let mut new = [Complex64::default(); 2];
        for k in 0..2 {
            new[k] = x * Complex64::from_polar(1.0, self.phase[k]);
            self.phase[k] = (self.phase[k] + self.step[k]) % TAU;
            self.sum[k] += new[k] - old[k];
        }
        self.hist.push_back(new);
        let (lo, hi) = (self.sum[0].norm_sqr(), self.sum[1].norm_sqr());
        ((hi - lo) / (hi + lo + 1e-30)) as f32
    }
}

/// Bit clock for a detector output that is one bit long: it crosses zero half a bit after each
/// transition, so bits are taken half a bit after the crossings.
struct Clock {
    phase: f32,
    step: f32,
    last: f32,
}

impl Clock {
    fn new(rate: f64, baud: f64) -> Self {
        Self {
            phase: 0.0,
            step: (baud / rate) as f32,
            last: 0.0,
        }
    }

    /// The bit (true = higher tone) at each bit centre.
    fn push(&mut self, d: f32) -> Option<bool> {
        if (d > 0.0) != (self.last > 0.0) {
            self.phase += (0.5 - self.phase) * 0.2;
        }
        self.last = d;
        self.phase += self.step;
        (self.phase >= 1.0).then(|| {
            self.phase -= 1.0;
            d > 0.0
        })
    }
}

/// What [`Tuner::push`] found.
#[derive(PartialEq, Debug)]
enum Tuned {
    Same,
    /// The tones moved (drift or another signal).
    Moved,
    /// First found after silence: the recent history should be decoded too.
    Found,
    Lost,
}

/// Finds the strongest pair of tones `shift` apart within ±`range` Hz from an averaged spectrum,
/// once a second, and keeps the last two seconds of samples for decoding from before it was found.
struct Tuner {
    avg: PowerAverager,
    block: Vec<Complex32>,
    spec: Vec<f32>,
    blocks: usize,
    every: usize,
    rate: f64,
    shifts: Vec<f64>,
    range: f64,
    /// (low tone Hz, high tone Hz, shift Hz).
    tones: Option<(f64, f64, f64)>,
    hist: VecDeque<Complex32>,
}

impl Tuner {
    fn new(rate: f64, shifts: Vec<f64>, range: f64) -> Self {
        let n = ((rate / 8.0) as usize).next_power_of_two();
        Self {
            avg: PowerAverager::new(&hann(n)),
            block: Vec::with_capacity(n),
            spec: Vec::new(),
            blocks: 0,
            every: (rate / n as f64).round().max(1.0) as usize,
            rate,
            shifts,
            range,
            tones: None,
            hist: VecDeque::new(),
        }
    }

    fn push(&mut self, x: &[Complex32]) -> Tuned {
        let keep = (2.0 * self.rate) as usize;
        self.hist.extend(x);
        if self.hist.len() > keep {
            self.hist.drain(..self.hist.len() - keep);
        }
        let mut res = Tuned::Same;
        for &s in x {
            self.block.push(s);
            if self.block.len() == self.avg.size() {
                self.avg.add(&self.block);
                self.block.clear();
                self.blocks += 1;
                if self.blocks == self.every {
                    self.blocks = 0;
                    let r = self.estimate();
                    if r != Tuned::Same {
                        res = r;
                    }
                }
            }
        }
        res
    }

    fn estimate(&mut self) -> Tuned {
        let p = self.avg.take_mean();
        if self.spec.len() != p.len() {
            self.spec = p;
        } else {
            self.spec
                .iter_mut()
                .zip(p)
                .for_each(|(s, p)| *s = 0.5 * *s + 0.5 * p);
        }
        let n = self.spec.len() as isize;
        let hz = self.rate / n as f64;
        let bin = |f: f64| ((f / hz).round() as isize + n / 2).clamp(1, n - 2);
        let s = &self.spec;
        let m = |i: isize| s[i as usize - 1].max(s[i as usize]).max(s[i as usize + 1]);
        let (lo, hi) = (bin(-self.range), bin(self.range));
        let mut sorted = s[lo as usize..hi as usize].to_vec();
        sorted.sort_by(f32::total_cmp);
        let floor = sorted[sorted.len() / 2].max(1e-30);
        // Coarse: the pair with the strongest weaker tone, for each allowed shift.
        let mut best: Option<(f32, isize, isize)> = None;
        for &sh in &self.shifts {
            let k = (sh / hz).round() as isize;
            for i in lo..=hi - k {
                let sc = m(i).min(m(i + k));
                if best.is_none_or(|b| sc > b.0) {
                    best = Some((sc, i, i + k));
                }
            }
        }
        let held = self.tones.map(|(a, b, _)| (m(bin(a)), m(bin(b))));
        let Some((sc, i, j)) = best.filter(|b| b.0 > 10.0 * floor) else {
            // Both tones gone (one alone is an idle or steady carrier).
            if held.is_some_and(|(a, b)| a.max(b) < 4.0 * floor) {
                self.tones = None;
                return Tuned::Lost;
            }
            return Tuned::Same;
        };
        // Fine: each tone's peak, interpolated, then the allowed shift closest to their distance.
        let peak = |c: isize| {
            let w = ((25.0 / hz).ceil() as isize).max(1);
            let k = (c - w..=c + w)
                .filter(|&k| k > 0 && k < n - 1)
                .max_by(|&a, &b| s[a as usize].total_cmp(&s[b as usize]))
                .unwrap_or(c);
            let (a, b, c) = (s[k as usize - 1], s[k as usize], s[k as usize + 1]);
            let d = (a - c) / (2.0 * (a - 2.0 * b + c)).min(-1e-30);
            (k - n / 2) as f64 * hz + (d as f64).clamp(-0.5, 0.5) * hz
        };
        let (f0, f1) = (peak(i), peak(j));
        let shift = *self
            .shifts
            .iter()
            .min_by(|a, b| ((f1 - f0) - **a).abs().total_cmp(&((f1 - f0) - **b).abs()))
            .unwrap_or(&(f1 - f0));
        let c = (f0 + f1) / 2.0;
        let new = (c - shift / 2.0, c + shift / 2.0, shift);
        match (self.tones, held) {
            (None, _) => {
                self.tones = Some(new);
                Tuned::Found
            }
            // The same signal drifting: follow it.
            (Some((a, b, sh)), Some((ha, hb)))
                if sh == shift && ((a + b) / 2.0 - c).abs() < shift / 2.0 =>
            {
                if ((a + b) / 2.0 - c).abs() > 2.0 && ha.min(hb) > 0.3 * sc {
                    self.tones = Some(new);
                    return Tuned::Moved;
                }
                Tuned::Same
            }
            // Another, clearly stronger signal.
            (Some(_), Some((ha, hb))) if ha.min(hb) < 0.5 * sc => {
                self.tones = Some(new);
                Tuned::Moved
            }
            _ => Tuned::Same,
        }
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    /// Complex baseband at `rate` from a frequency track (Hz), with silence around it, a carrier
    /// offset and Gaussian-ish noise (std ≈ 0.577 × `noise` per component; signal amplitude 1).
    pub fn modulate(
        freq: &[f32],
        rate: f64,
        offset: f32,
        noise: f32,
        pad_s: f64,
    ) -> Vec<Complex32> {
        let (mut ph, mut x) = (0f64, 0x1234_5678u32);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let pad = (pad_s * rate) as usize;
        std::iter::repeat_n(None, pad)
            .chain(freq.iter().map(|&f| Some(f)))
            .chain(std::iter::repeat_n(None, pad))
            .map(|f| {
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                let n = Complex32::new(g(), g());
                match f {
                    Some(f) => {
                        ph = (ph + TAU * (f + offset) as f64 / rate) % TAU;
                        Complex32::from_polar(1.0, ph as f32) + n
                    }
                    None => n,
                }
            })
            .collect()
    }

    /// Runs a channel plugin over `iq` in 10 ms chunks; the payloads of its events.
    pub fn run(
        plugin: &dyn sdr_plugin_api::RxChannelPlugin,
        settings: serde_json::Value,
        rate: f64,
        iq: &[Complex32],
    ) -> Vec<serde_json::Value> {
        let mut ch = plugin.create(settings, rate).unwrap();
        let mut out = sdr_plugin_api::ChannelOutput::default();
        for c in iq.chunks((rate / 100.0) as usize) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }
}
