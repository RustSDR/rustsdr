//! Sequential-tone selective calling (selcall): 5 (or more) single tones back to back, one per
//! digit; a digit equal to the one before is sent as the repeat tone 'E'. Tone tables are the
//! published ones per standard; the tone lengths are the usual ones for each.
//!
//! Each standard has a Goertzel bank over its 16 tones on windows half a tone long, every eighth
//! of a tone. A tone counts when it wins at least two windows in a row; a pause of one tone
//! length ends the call. In automatic mode every standard listens and the one whose measured tone
//! length fits best wins (ties: table order).

use crate::tone::{ac_power, goertzel, goertzel_coef};

pub struct Standard {
    pub name: &'static str,
    /// Hz for 0–9, then A–F; E is the repeat tone.
    pub tones: [f32; 16],
    pub tone_ms: f32,
}

const REPEAT: usize = 14;

#[rustfmt::skip]
pub const STANDARDS: [Standard; 8] = [
    Standard { name: "CCIR", tone_ms: 100.0, tones: [1981.0, 1124.0, 1197.0, 1275.0, 1358.0, 1446.0, 1540.0, 1640.0, 1747.0, 1860.0, 2400.0, 930.0, 2247.0, 991.0, 2110.0, 1055.0] },
    Standard { name: "ZVEI1", tone_ms: 70.0, tones: [2400.0, 1060.0, 1160.0, 1270.0, 1400.0, 1530.0, 1670.0, 1830.0, 2000.0, 2200.0, 2800.0, 810.0, 970.0, 885.0, 2600.0, 680.0] },
    Standard { name: "ZVEI2", tone_ms: 70.0, tones: [2400.0, 1060.0, 1160.0, 1270.0, 1400.0, 1530.0, 1670.0, 1830.0, 2000.0, 2200.0, 885.0, 825.0, 740.0, 680.0, 970.0, 2600.0] },
    Standard { name: "ZVEI3", tone_ms: 70.0, tones: [2400.0, 1060.0, 1160.0, 1270.0, 1400.0, 1530.0, 1670.0, 1830.0, 2000.0, 2200.0, 885.0, 810.0, 2800.0, 680.0, 970.0, 2600.0] },
    Standard { name: "PZVEI", tone_ms: 70.0, tones: [2400.0, 1060.0, 1160.0, 1270.0, 1400.0, 1530.0, 1670.0, 1830.0, 2000.0, 2200.0, 970.0, 810.0, 2800.0, 885.0, 2600.0, 680.0] },
    Standard { name: "DZVEI", tone_ms: 100.0, tones: [2200.0, 970.0, 1060.0, 1160.0, 1270.0, 1400.0, 1530.0, 1670.0, 1830.0, 2000.0, 825.0, 740.0, 2600.0, 885.0, 2400.0, 680.0] },
    Standard { name: "EEA", tone_ms: 40.0, tones: [1981.0, 1124.0, 1197.0, 1275.0, 1358.0, 1446.0, 1540.0, 1640.0, 1747.0, 1860.0, 1055.0, 930.0, 2400.0, 991.0, 2110.0, 2247.0] },
    Standard { name: "EIA", tone_ms: 33.0, tones: [600.0, 741.0, 882.0, 1023.0, 1164.0, 1305.0, 1446.0, 1587.0, 1728.0, 1869.0, 2151.0, 2433.0, 2010.0, 2292.0, 459.0, 1091.0] },
];

/// A standard by name, ignoring case.
pub fn standard(name: &str) -> Option<&'static Standard> {
    STANDARDS.iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

impl Standard {
    /// The tones (Hz) that send `code` (digits only), with repeats as the 'E' tone.
    pub fn encode(&self, code: &str) -> Option<Vec<f32>> {
        let mut prev = None;
        code.chars()
            .map(|c| {
                let d = c.to_digit(10)? as usize;
                // The tone sent last: "333" goes out as 3, E, 3.
                let t = if prev == Some(d) { REPEAT } else { d };
                prev = Some(t);
                Some(self.tones[t])
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub standard: &'static str,
    pub code: String,
    /// Measured mean tone length.
    pub tone_ms: f32,
}

/// One standard's detector: which tone each window holds, and the calls they spell.
struct Detector {
    std: &'static Standard,
    rate: f32,
    /// Window length and step, samples.
    n: usize,
    hop: usize,
    /// Windows analysed so far (the clock, in hops).
    hops: u64,
    /// Tone being heard: (tone index, windows, first window).
    cur: Option<(usize, u32, u64)>,
    tones: Vec<usize>,
    first: u64,
    last: u64,
    silent: u32,
}

impl Detector {
    fn new(std: &'static Standard, rate: f64) -> Self {
        let n = (rate * std.tone_ms as f64 / 2000.0).round() as usize;
        Self {
            std,
            rate: rate as f32,
            n,
            hop: (n / 4).max(1),
            hops: 0,
            cur: None,
            tones: Vec::new(),
            first: 0,
            last: 0,
            silent: 0,
        }
    }

    fn busy(&self) -> bool {
        self.cur.is_some() && self.silent == 0
    }

    /// One window: `p` its power at each of the standard's 16 tones, `ac` its total power.
    fn step(&mut self, p: [f32; 16], ac: f32, out: &mut Vec<Call>) {
        let best = (0..16).fold(0, |b, i| if p[i] > p[b] { i } else { b });
        // The tone that carries most of the window's power, if any.
        let tone = (p[best] / 2.0 > 0.6 * ac).then_some(best);
        self.hops += 1;
        match tone {
                Some(t) => {
                self.silent = 0;
                match &mut self.cur {
                    Some((c, k, _)) if *c == t => *k += 1,
                    _ => {
                        self.close_tone();
                        self.cur = Some((t, 1, self.hops));
                    }
                }
                self.last = self.hops;
            }
            None => {
                self.silent += 1;
                // One tone length of silence ends the call.
                if self.silent == 8 {
                    self.close_tone();
                    out.extend(self.finish());
                }
            }
        }
    }

    fn close_tone(&mut self) {
        if let Some((t, k, start)) = self.cur.take()
            && k >= 2
        {
            if self.tones.is_empty() {
                self.first = start;
            }
            self.tones.push(t);
        }
    }

    fn finish(&mut self) -> Option<Call> {
        let tones = std::mem::take(&mut self.tones);
        if tones.len() < 5 {
            return None;
        }
        let mut code = String::new();
        for &t in &tones {
            match t {
                0..=9 => code.push(char::from(b'0' + t as u8)),
                REPEAT => code.push(code.chars().last()?),
                // A–D, F are not digits of a call.
                _ => return None,
            }
        }
        // From the start of the first window to the end of the last one.
        let samples = (self.last - self.first) as usize * self.hop + self.n;
        Some(Call {
            standard: self.std.name,
            code,
            tone_ms: samples as f32 / tones.len() as f32 / self.rate * 1000.0,
        })
    }
}

/// Detectors with the same window length, fed from one buffer: each tone frequency's power is
/// worked out once per window for all of them (ZVEI1/2/3 and PZVEI share most of theirs).
struct Group {
    n: usize,
    hop: usize,
    buf: Vec<f32>,
    /// Each distinct frequency (Hz) and its Goertzel coefficient, and its power in the last window.
    coef: Vec<(f32, f32)>,
    power: Vec<f32>,
    /// Each detector, with where its 16 tones are in `coef`.
    dets: Vec<(Detector, [usize; 16])>,
}

impl Group {
    /// Puts `det` in the group with its window length, or a new one.
    fn add(groups: &mut Vec<Group>, det: Detector, rate: f64) {
        let g = match groups.iter().position(|g| g.n == det.n) {
            Some(g) => g,
            None => {
                groups.push(Group { n: det.n, hop: det.hop, buf: Vec::with_capacity(det.n), coef: Vec::new(), power: Vec::new(), dets: Vec::new() });
                groups.len() - 1
            }
        };
        let group = &mut groups[g];
        let at = det.std.tones.map(|hz| {
            group.coef.iter().position(|c| c.0 == hz).unwrap_or_else(|| {
                group.coef.push((hz, goertzel_coef(hz as f64, rate)));
                group.coef.len() - 1
            })
        });
        group.power.resize(group.coef.len(), 0.0);
        group.dets.push((det, at));
    }

    fn process(&mut self, audio: &[f32], out: &mut Vec<Call>) {
        for &x in audio {
            self.buf.push(x);
            if self.buf.len() < self.n {
                continue;
            }
            for (p, &(_, c)) in self.power.iter_mut().zip(&self.coef) {
                *p = goertzel(&self.buf, c);
            }
            let ac = ac_power(&self.buf);
            self.buf.drain(..self.hop);
            for (d, at) in &mut self.dets {
                d.step(at.map(|i| self.power[i]), ac, out);
            }
        }
    }
}

/// Selcall decoder for one standard, or all of them (automatic).
pub struct SelcallDetector {
    groups: Vec<Group>,
    pending: Vec<Call>,
    /// Samples left before the best pending call is chosen.
    wait: usize,
    hold: usize,
}

impl SelcallDetector {
    /// `standard`: `None` listens for every standard.
    pub fn new(standard: Option<&'static Standard>, sample_rate: f64) -> Self {
        let mut groups = Vec::new();
        for s in standard.map_or(&STANDARDS[..], std::slice::from_ref) {
            Group::add(&mut groups, Detector::new(s, sample_rate), sample_rate);
        }
        Self { groups, pending: Vec::new(), wait: 0, hold: (sample_rate * 0.3) as usize }
    }

    /// True while a tone of a possible call is being heard.
    pub fn busy(&self) -> bool {
        self.groups.iter().flat_map(|g| &g.dets).any(|(d, _)| d.busy())
    }

    /// Appends each call heard to `out`.
    pub fn process(&mut self, audio: &[f32], out: &mut Vec<Call>) {
        let had = !self.pending.is_empty();
        for g in &mut self.groups {
            g.process(audio, &mut self.pending);
        }
        if self.pending.is_empty() {
            return;
        }
        if !had {
            // Wait for the slower standards (longer tones end their calls later).
            self.wait = self.hold;
        }
        self.wait = self.wait.saturating_sub(audio.len());
        if self.wait == 0 || self.groups.iter().map(|g| g.dets.len()).sum::<usize>() == 1 {
            let fit = |c: &Call| {
                let nominal = standard(c.standard).map_or(1.0, |s| s.tone_ms);
                (c.tone_ms / nominal).ln().abs()
            };
            let best = self.pending.iter().min_by(|a, b| fit(a).total_cmp(&fit(b)));
            out.extend(best.cloned());
            self.pending.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: f64 = 8_000.0;

    #[test]
    fn standards_with_one_window_length_share_their_tones() {
        let d = SelcallDetector::new(None, RATE);
        let seventy = d.groups.iter().find(|g| g.dets.len() == 4).expect("ZVEI1/2/3 and PZVEI together");
        assert!(seventy.coef.len() < 4 * 16, "{} Goertzels instead of 64", seventy.coef.len());
        assert_eq!(d.groups.iter().map(|g| g.dets.len()).sum::<usize>(), STANDARDS.len());
    }

    fn call(std: &Standard, code: &str, noise: f32) -> Vec<f32> {
        let mut seed = 0x1234_5679u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 - 0.5
        };
        let n = (std.tone_ms as f64 / 1000.0 * RATE) as usize;
        let mut ph = 0.0;
        let mut x = vec![0.0; 4000];
        for f in std.encode(code).unwrap() {
            x.extend((0..n).map(|_| {
                ph += TAU * f as f64 / RATE;
                (0.5 * ph.sin()) as f32
            }));
        }
        x.extend(vec![0.0; 8000]);
        x.iter().map(|v| v + noise * (0..4).map(|_| rnd()).sum::<f32>()).collect()
    }

    fn detect(std: Option<&'static Standard>, x: &[f32]) -> Vec<Call> {
        let mut d = SelcallDetector::new(std, RATE);
        let mut out = Vec::new();
        for c in x.chunks(256) {
            d.process(c, &mut out);
        }
        out
    }

    #[test]
    fn every_standard_round_trips() {
        for s in &STANDARDS {
            for code in ["12345", "90017", "33333", "550612"] {
                let got = detect(Some(s), &call(s, code, 0.1));
                assert_eq!(got.len(), 1, "{} {code}: {got:?}", s.name);
                assert_eq!((got[0].standard, got[0].code.as_str()), (s.name, code));
                assert!((got[0].tone_ms / s.tone_ms - 1.0).abs() < 0.25, "{} {got:?}", s.name);
            }
        }
    }

    #[test]
    fn automatic_finds_the_standard() {
        // Standards that share tones and tone length (ZVEI1/PZVEI, ZVEI2/ZVEI3) cannot be told
        // apart; the first in the table is reported.
        for (s, code) in [("CCIR", "12345"), ("EEA", "12345"), ("ZVEI1", "21447"), ("ZVEI2", "21447"), ("DZVEI", "80013"), ("EIA", "55012")] {
            let std = standard(s).unwrap();
            let got = detect(None, &call(std, code, 0.1));
            assert_eq!(got.len(), 1, "{s}: {got:?}");
            assert_eq!((got[0].standard, got[0].code.as_str()), (s, code));
        }
    }

    #[test]
    fn short_sequences_and_dtmf_are_not_calls() {
        let s = standard("ZVEI1").unwrap();
        assert!(detect(None, &call(s, "1234", 0.0)).is_empty());
        let dtmf: Vec<f32> = (0..8000)
            .map(|i| {
                let t = i as f64 / RATE;
                (0.3 * ((TAU * 1060.0 * t).sin() + (TAU * 1400.0 * t).sin())) as f32
            })
            .collect();
        assert!(detect(None, &dtmf).is_empty());
    }
}
