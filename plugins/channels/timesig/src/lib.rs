//! Radio time signals: DCF77 (77.5 kHz), MSF (60 kHz), TDF (162 kHz) and WWVB (60 kHz) read to a
//! date and time. Tune the carrier to the channel centre.
//!
//! The carrier is brought down to about 1 kS/s. DCF77, MSF and WWVB lower the carrier at the start
//! of each second; TDF modulates its phase instead. Both are sliced into "active" spans, a second
//! starts where one begins, and each second is read as ten 100 ms slots ([`code`]). All codes are
//! tried on every second; a minute counts only when its structure, parity and date check.
//! Emits `timesig` per minute: [`code::Time::payload`].

pub mod code;

use code::{MARK, Station};
use num_complex::Complex32;
use sdr_core::{PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(TimeSigPlugin);
}

const RATE: f64 = 1_000.0;

struct TimeSigPlugin;

impl RxChannelPlugin for TimeSigPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "timesig",
            name: "Time signals (DCF77, MSF, TDF, WWVB)",
            min_sample_rate: 4_000.0,
        }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let factor = ((input_rate / RATE).floor() as usize).max(1);
        Ok(Box::new(TimeSig::new(input_rate / factor as f64, factor)))
    }
}

/// Moving average over `n` samples.
struct Boxcar {
    buf: VecDeque<f32>,
    n: usize,
    sum: f32,
}

impl Boxcar {
    fn new(n: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(n + 1),
            n: n.max(1),
            sum: 0.0,
        }
    }
    fn push(&mut self, x: f32) -> f32 {
        self.buf.push_back(x);
        self.sum += x;
        if self.buf.len() > self.n {
            self.sum -= self.buf.pop_front().unwrap_or(0.0);
        }
        self.sum / self.buf.len() as f32
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Gap {
    /// One second after the previous start.
    One,
    /// Two seconds: the silent second 59 of DCF77 and TDF.
    Two,
    /// Anything else: the count starts again.
    Lost,
}

struct Symbol {
    gap: Gap,
    /// Active at 50, 150, … 850 ms after the start.
    slots: [bool; 9],
}

/// Turns an active/quiet stream into seconds.
struct Slicer {
    rate: f64,
    n: u64,
    active: bool,
    hist: VecDeque<bool>,
    /// Sample number of `hist[0]`.
    base: u64,
    last: Option<u64>,
    pending: VecDeque<(u64, Gap)>,
}

impl Slicer {
    fn new(rate: f64) -> Self {
        Self {
            rate,
            n: 0,
            active: false,
            hist: VecDeque::new(),
            base: 0,
            last: None,
            pending: VecDeque::new(),
        }
    }

    fn push(&mut self, active: bool, out: &mut Vec<Symbol>) {
        let r = self.rate;
        self.hist.push_back(active);
        if self.hist.len() as f64 > 2.5 * r {
            self.hist.pop_front();
            self.base += 1;
        }
        // A second starts where activity begins, but not within the first 0.7 s of the last one
        // (MSF's "01" second has two dips).
        if active && !self.active && self.last.is_none_or(|l| (self.n - l) as f64 >= 0.7 * r) {
            let gap = match self.last.map(|l| (self.n - l) as f64 / r) {
                Some(d) if (d - 1.0).abs() < 0.06 => Gap::One,
                Some(d) if (d - 2.0).abs() < 0.06 => Gap::Two,
                _ => Gap::Lost,
            };
            self.pending.push_back((self.n, gap));
            self.last = Some(self.n);
        }
        self.active = active;
        while let Some(&(start, gap)) = self.pending.front() {
            if (self.n as f64) < start as f64 + 0.9 * r {
                break;
            }
            self.pending.pop_front();
            let slots = std::array::from_fn(|k| {
                let i = start + ((0.05 + 0.1 * k as f64) * r) as u64;
                i.checked_sub(self.base)
                    .and_then(|i| self.hist.get(i as usize).copied())
                    .unwrap_or(false)
            });
            out.push(Symbol { gap, slots });
        }
        self.n += 1;
    }
}

/// DCF77 and TDF: 100 ms for a 0, 200 ms for a 1, no second 59.
fn dcf_second(bits: &mut Vec<bool>, sym: &Symbol, station: Station) -> Option<code::Time> {
    let s = sym.slots;
    if !s[0] || s[2] {
        bits.clear();
        return None;
    }
    let mut t = None;
    match sym.gap {
        Gap::Two => {
            t = code::dcf(bits, station);
            bits.clear();
        }
        Gap::Lost => bits.clear(),
        Gap::One if bits.len() >= 59 => bits.clear(),
        Gap::One => {}
    }
    bits.push(s[1]);
    t
}

/// MSF: 500 ms at the minute mark, else 100 ms, then the A and B bits in the next two slots.
fn msf_second(f: &mut Vec<(bool, bool)>, sym: &Symbol) -> Option<code::Time> {
    let s = sym.slots;
    if sym.gap != Gap::One {
        f.clear();
    }
    if s[..5].iter().all(|&a| a) && !s[6] {
        let t = code::msf(f);
        f.clear();
        f.push((false, false));
        return t;
    }
    if s[0] && !s[3] && !f.is_empty() && f.len() < 61 {
        f.push((s[1], s[2]));
    } else {
        f.clear();
    }
    None
}

/// WWVB: 200 ms for a 0, 500 ms for a 1, 800 ms for a marker; two markers start a minute.
fn wwvb_second(f: &mut Vec<u8>, sym: &Symbol) -> Option<code::Time> {
    let s = sym.slots;
    if sym.gap != Gap::One {
        f.clear();
    }
    let v = match () {
        _ if !s[0] => None,
        _ if s[1] && !s[2] => Some(code::ZERO),
        _ if s[4] && !s[5] => Some(code::ONE),
        _ if s[7] && !s[8] => Some(MARK),
        _ => None,
    };
    let Some(v) = v else {
        f.clear();
        return None;
    };
    let mut t = None;
    if v == MARK && f.last() == Some(&MARK) {
        t = code::wwvb(f);
        f.clear();
    }
    if f.len() > 60 {
        f.clear();
    }
    f.push(v);
    t
}

/// JJY keys the carrier low at the end of each second, so this reads the inverted signal: a full
/// start of 200 ms is a marker, 500 ms a 1, 800 ms a 0 (WWVB's widths with 0 and marker swapped);
/// two markers start a minute.
fn jjy_second(f: &mut Vec<u8>, sym: &Symbol) -> Option<code::Time> {
    let s = sym.slots;
    if sym.gap != Gap::One {
        f.clear();
    }
    let v = match () {
        _ if !s[0] => None,
        _ if s[1] && !s[2] => Some(MARK),
        _ if s[4] && !s[5] => Some(code::ONE),
        _ if s[7] && !s[8] => Some(code::ZERO),
        _ => None,
    };
    let Some(v) = v else {
        f.clear();
        return None;
    };
    let mut t = None;
    if v == MARK && f.last() == Some(&MARK) {
        t = code::jjy(f);
        f.clear();
    }
    if f.len() > 60 {
        f.clear();
    }
    f.push(v);
    t
}

struct TimeSig {
    rate: f64,
    dec: Decimator,
    iq: Vec<Complex32>,
    env: Boxcar,
    hi: f32,
    lo: f32,
    am_active: bool,
    prev: Complex32,
    /// Carrier offset (rad per sample).
    freq: f32,
    count: f32,
    phase: f32,
    phase_lp: Boxcar,
    phase_act: Boxcar,
    pm_active: bool,
    am: Slicer,
    pm: Slicer,
    /// JJY is full-at-second-start, so it slices the inverted AM signal into its own stream.
    jjy_sl: Slicer,
    am_syms: Vec<Symbol>,
    pm_syms: Vec<Symbol>,
    jjy_syms: Vec<Symbol>,
    dcf: Vec<bool>,
    msf: Vec<(bool, bool)>,
    wwvb: Vec<u8>,
    jjy: Vec<u8>,
    tdf: Vec<bool>,
}

impl TimeSig {
    fn new(rate: f64, factor: usize) -> Self {
        let ms = |t: f64| (t * rate / 1000.0).round() as usize;
        Self {
            rate,
            dec: Decimator::new(factor),
            iq: Vec::new(),
            env: Boxcar::new(ms(20.0)),
            hi: 0.0,
            lo: 0.0,
            am_active: false,
            prev: Complex32::new(1.0, 0.0),
            freq: 0.0,
            count: 0.0,
            phase: 0.0,
            phase_lp: Boxcar::new(ms(10.0)),
            phase_act: Boxcar::new(ms(50.0)),
            pm_active: false,
            am: Slicer::new(rate),
            pm: Slicer::new(rate),
            jjy_sl: Slicer::new(rate),
            am_syms: Vec::new(),
            pm_syms: Vec::new(),
            jjy_syms: Vec::new(),
            dcf: Vec::new(),
            msf: Vec::new(),
            wwvb: Vec::new(),
            jjy: Vec::new(),
            tdf: Vec::new(),
        }
    }

    fn sample(&mut self, z: Complex32) {
        let k = 1.0 / (3.0 * self.rate) as f32;
        let e = self.env.push(z.norm());
        self.count += 1.0;
        // The first 0.1 s (filter start-up) only sets the levels.
        if self.count < 0.1 * self.rate as f32 {
            (self.hi, self.lo) = (e, e);
        }
        self.hi = if e > self.hi {
            e
        } else {
            self.hi + (e - self.hi) * k
        };
        self.lo = if e < self.lo {
            e
        } else {
            self.lo + (e - self.lo) * k
        };
        let (mid, h) = ((self.hi + self.lo) / 2.0, (self.hi - self.lo) * 0.15);
        // Keyed carriers drop by 16 dB or more; a steady one never counts as keyed.
        self.am_active = self.hi > 3.0 * self.lo
            && if self.am_active {
                e < mid + h
            } else {
                e < mid - h
            };
        self.am.push(self.am_active, &mut self.am_syms);
        // JJY's carrier is full at the second start, so its boundaries are where the inverted
        // signal rises.
        self.jjy_sl.push(!self.am_active, &mut self.jjy_syms);

        let d = (z * self.prev.conj()).arg();
        self.prev = z;
        // A plain mean (after the start-up) until it is 3 s long, so it settles quickly.
        let n = self.count - (0.1 * self.rate) as f32;
        self.freq += if n < 1.0 {
            0.0
        } else {
            (d - self.freq) * k.max(1.0 / n)
        };
        // The phase around the carrier, high-passed (0.1 s) so a phase step fades. TDF's ±1 rad
        // triangles make |phase| repeat every 50 ms: over 50 ms it averages 0.5 while modulated.
        self.phase += if n < 1.0 { 0.0 } else { d - self.freq };
        self.phase -= self.phase / (0.1 * self.rate) as f32;
        let act = self.phase_act.push(self.phase_lp.push(self.phase).abs()) * 2.0;
        // TDF's carrier is steady: on a keyed one the phase is only noise in its dips.
        let flat = self.hi < 2.0 * self.lo;
        self.pm_active = flat
            && if self.pm_active {
                act > 0.35
            } else {
                act > 0.6
            };
        self.pm.push(self.pm_active, &mut self.pm_syms);
    }
}

impl RxChannel for TimeSig {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        for i in 0..self.iq.len() {
            self.sample(self.iq[i]);
        }
        let mut found = Vec::new();
        for s in std::mem::take(&mut self.am_syms) {
            found.extend(dcf_second(&mut self.dcf, &s, Station::Dcf77));
            found.extend(msf_second(&mut self.msf, &s));
            found.extend(wwvb_second(&mut self.wwvb, &s));
        }
        for s in std::mem::take(&mut self.jjy_syms) {
            found.extend(jjy_second(&mut self.jjy, &s));
        }
        for s in std::mem::take(&mut self.pm_syms) {
            found.extend(dcf_second(&mut self.tdf, &s, Station::Tdf));
        }
        for t in found {
            out.events.push(PluginEvent {
                source: 0,
                kind: "timesig".into(),
                payload: t.payload(),
            });
        }
    }

    fn settings(&self) -> Value {
        json!({})
    }

    fn set_settings(&mut self, _settings: Value) -> Result<()> {
        Ok(())
    }
}

/// Signals for tests and the demo radio.
pub mod synth {
    use super::code::{Station, slots};

    /// Amplitude and frequency (Hz) tracks at `rate` of `minutes` whole frames whose decodes report
    /// the station-time minute `first`, `first + 1`, … (each once the next frame begins). One of
    /// the two is empty: DCF77, MSF and WWVB key the amplitude, TDF the phase.
    pub fn modulation(
        station: Station,
        first: i64,
        minutes: usize,
        summer: bool,
        rate: f64,
    ) -> (Vec<f32>, Vec<f32>) {
        let active: Vec<bool> = slots(station, first, minutes, summer)
            .into_iter()
            .flat_map(|sec| (0..rate as usize).map(move |i| sec[(i as f64 * 10.0 / rate) as usize]))
            .collect();
        let low = match station {
            Station::Dcf77 => 0.15,
            Station::Msf => 0.0,
            Station::Wwvb => 0.14,
            Station::Jjy => 0.1,
            Station::Tdf => {
                // ±1 rad triangles: +40 rad/s for 25 ms, -40 for 50 ms, +40 for 25 ms per 100 ms slot.
                let dev = (40.0 / std::f64::consts::TAU) as f32;
                let freq = active
                    .iter()
                    .enumerate()
                    .map(|(i, &a)| {
                        let ms = (i as f64 * 1000.0 / rate) % 100.0;
                        if !a {
                            0.0
                        } else if (25.0..75.0).contains(&ms) {
                            -dev
                        } else {
                            dev
                        }
                    })
                    .collect();
                return (Vec::new(), freq);
            }
        };
        (
            active
                .into_iter()
                .map(|a| if a { low } else { 1.0 })
                .collect(),
            Vec::new(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use code::days_from_civil;
    use std::f32::consts::TAU;

    const IN_RATE: f64 = 8_000.0;

    /// IQ at `IN_RATE`, carrier at `offset` Hz, Gaussian-ish noise of `noise` per component.
    fn to_iq(amp: &[f32], freq: &[f32], offset: f32, noise: f32) -> Vec<Complex32> {
        let (mut ph, mut x) = (0f32, 0x1357_9BDFu32);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        (0..amp.len().max(freq.len()))
            .map(|i| {
                ph = (ph + TAU * (offset + freq.get(i).copied().unwrap_or(0.0)) / IN_RATE as f32)
                    % TAU;
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                Complex32::from_polar(amp.get(i).copied().unwrap_or(1.0), ph)
                    + Complex32::new(g(), g())
            })
            .collect()
    }

    /// A second of plain carrier, then the frames. JJY idles with the carrier full; its lead is a
    /// full second (to set the levels; the inverted signal's unavoidable start-up pulse reads as
    /// full carrier and is dropped) then a lowered half-second, like P0's tail, so the first frame
    /// gets a clean rising edge at second 0 as on the air. TDF keys the phase, so its lead is 0.
    fn modulation(station: Station, first: i64, minutes: usize) -> (Vec<f32>, Vec<f32>) {
        let n = IN_RATE as usize;
        let lead: Vec<f32> = match station {
            Station::Tdf => vec![0.0; n],
            Station::Jjy => [vec![1.0; n], vec![0.1; n / 2]].concat(),
            _ => vec![1.0; n],
        };
        let (amp, freq) = synth::modulation(station, first, minutes, false, IN_RATE);
        let pad = |v: Vec<f32>| {
            if v.is_empty() {
                v
            } else {
                [lead.clone(), v].concat()
            }
        };
        (pad(amp), pad(freq))
    }

    fn iq(station: Station, first: i64, minutes: usize, offset: f32, noise: f32) -> Vec<Complex32> {
        let (amp, freq) = modulation(station, first, minutes);
        to_iq(&amp, &freq, offset, noise)
    }

    fn decode(iq: &[Complex32]) -> Vec<Value> {
        let mut ch = TimeSigPlugin.create(Value::Null, IN_RATE).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(1000) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    fn minute(y: i64, m: u32, d: u32, h: i64, mi: i64) -> i64 {
        days_from_civil(y, m, d) * 1440 + h * 60 + mi
    }

    #[test]
    fn every_station_over_the_air() {
        let first = minute(2030, 2, 28, 23, 59);
        for (st, text) in [
            (Station::Dcf77, "DCF77 Thu 2030-02-28 23:59 CET"),
            (Station::Msf, "MSF   Thu 2030-02-28 23:59 GMT"),
            (Station::Wwvb, "WWVB  Thu 2030-02-28 23:59 UTC"),
            (Station::Tdf, "TDF   Thu 2030-02-28 23:59 CET"),
            (Station::Jjy, "JJY   Thu 2030-02-28 23:59 JST"),
        ] {
            let ev = decode(&iq(st, first, 3, -310.0, 0.6));
            let texts: Vec<&str> = ev.iter().filter_map(|p| p["text"].as_str()).collect();
            assert_eq!(
                texts,
                [
                    text,
                    &text
                        .replace("02-28 23:59", "03-01 00:00")
                        .replace("Thu", "Fri")
                ],
                "{st:?}"
            );
        }
    }

    #[test]
    fn noise_and_a_broken_minute_give_nothing() {
        let r = IN_RATE as usize;
        assert!(decode(&to_iq(&vec![0.0; 125 * r], &[], 0.0, 0.5)).is_empty());
        let first = minute(2030, 2, 28, 23, 59);
        let (mut amp, _) = modulation(Station::Dcf77, first, 2);
        assert_eq!(decode(&to_iq(&amp, &[], 50.0, 0.1)).len(), 1);
        // Second 30 (an hour bit) read the other way: the hour parity fails.
        let s30 = r + 30 * r;
        for a in &mut amp[s30 + r / 10..s30 + r / 5] {
            *a = if *a < 0.5 { 1.0 } else { 0.15 };
        }
        assert!(decode(&to_iq(&amp, &[], 50.0, 0.1)).is_empty());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&TimeSigPlugin);
    }
}
