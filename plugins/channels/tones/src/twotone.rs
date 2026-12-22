//! Two-tone sequential paging (fire and EMS pagers): one steady tone A, then tone B, each a single
//! audio tone. Motorola Quick Call II sends A for 1 s and B for 3 s (tone-only pagers 0.4 s and
//! 0.8 s); Plectron duotone sends A for 0.75 or 3 s and B for 0.25 s. Both tones are measured and
//! matched to the Motorola Quick Call II reed groups and the Plectron tone list (the published
//! charts, see KNOWLEDGE.md), with the Motorola pager code when both tones fit its encoding plan.
//!
//! The audio is cut into 40 ms blocks; a block holds a tone when one frequency (from interpolated
//! zero crossings) carries at least half its power. Blocks within 1 % of each other make a tone;
//! a tone ends after more than 80 ms without one.

use serde_json::{Value, json};

const BLOCK_S: f64 = 0.04;
/// A tone this short is a glitch (selcall digits, voice), not a paging tone.
const MIN_BLOCKS: usize = 4;
/// Blocks without the tone that a tone survives (fades, noise).
const HANG_BLOCKS: usize = 2;
/// Longest pause between A and B.
const MAX_GAP_S: f64 = 0.25;
/// Shortest tones: Quick Call II tone-only A is 0.4 s, Plectron B 0.25 s.
const MIN_A_S: f64 = 0.35;
const MIN_B_S: f64 = 0.2;
/// A tone matches a table entry this close (half the 2.7 % spacing of the interleaved
/// Motorola groups).
const MATCH: f64 = 0.013;

/// Motorola Quick Call II reed groups: (group, frequencies of tones 1..9 then 0).
const QC2: [(u8, [f64; 10]); 8] = [
    (1, [349.0, 368.5, 389.0, 410.8, 433.7, 457.9, 483.5, 510.5, 539.0, 330.5]),
    (2, [600.9, 634.5, 669.9, 707.3, 746.8, 788.5, 832.5, 879.0, 928.1, 569.1]),
    (3, [288.5, 296.5, 304.7, 313.0, 953.7, 979.9, 1006.9, 1034.7, 1063.2, 1092.4]),
    (4, [339.6, 358.6, 378.6, 399.8, 422.1, 445.7, 470.5, 496.8, 524.6, 321.7]),
    (5, [584.8, 617.4, 651.9, 688.3, 726.8, 767.4, 810.2, 855.5, 903.2, 553.9]),
    (6, [1153.4, 1185.2, 1217.8, 1251.4, 1285.8, 1321.2, 1357.6, 1395.0, 1433.4, 1122.5]),
    (10, [1513.5, 1555.2, 1598.0, 1642.0, 1687.2, 1733.7, 1781.5, 1830.5, 1881.0, 1472.9]),
    (11, [1989.0, 2043.8, 2094.5, 2155.6, 2212.2, 2271.7, 2334.6, 2401.0, 2468.2, 1930.2]),
];

/// Motorola general encoding plan: the pager code's first digit for (group of A, group of B).
const QC2_PLAN: [((u8, u8), char); 11] = [
    ((1, 1), '1'),
    ((2, 2), '2'),
    ((1, 2), '3'),
    ((4, 4), '4'),
    ((5, 5), '5'),
    ((2, 1), '6'),
    ((4, 5), '7'),
    ((5, 4), '8'),
    ((2, 4), '9'),
    ((4, 2), '0'),
    ((3, 3), 'A'),
];

/// Plectron tones by code 1..=56 (no groups: any two tones pair).
// shortcut: the three Plectron tones above 3062 Hz have no published code here; add them with one.
const PLECTRON: [f64; 56] = [
    643.0, 672.0, 701.0, 732.0, 765.0, 799.0, 834.0, 871.0, 910.0, 950.0, 992.0, 1036.0, 1082.0, 1130.0,
    1180.0, 1232.0, 1287.0, 1344.0, 1403.0, 1465.0, 1530.0, 1598.0, 1669.0, 1743.0, 1820.0, 1901.0, 1985.0,
    2073.0, 2164.0, 2260.0, 2361.0, 2465.0, 2575.0, 2688.0, 2807.0, 2932.0, 3062.0, 282.2, 294.7, 307.8,
    321.4, 335.6, 350.5, 366.0, 382.3, 399.2, 416.9, 435.3, 454.6, 474.8, 495.8, 517.8, 540.7, 564.7, 589.7,
    615.8,
];

fn near(f: f64, t: f64) -> bool {
    (f - t).abs() <= t * MATCH
}

/// The Quick Call II (group, tone digit) a frequency matches.
pub fn qc2(f: f64) -> Option<(u8, u8)> {
    QC2.iter().find_map(|(g, tones)| tones.iter().position(|&t| near(f, t)).map(|i| (*g, ((i + 1) % 10) as u8)))
}

/// The Plectron code a frequency matches.
pub fn plectron(f: f64) -> Option<u8> {
    PLECTRON.iter().position(|&t| near(f, t)).map(|i| i as u8 + 1)
}

/// What a tone matches, for the text: "group 3, tone 9", "Plectron 012", both, or nothing.
fn describe(f: f64) -> String {
    let mut m = Vec::new();
    if let Some((g, t)) = qc2(f) {
        m.push(format!("group {g}, tone {t}"));
    }
    if let Some(c) = plectron(f) {
        m.push(format!("Plectron {c:03}"));
    }
    let m = if m.is_empty() { String::new() } else { format!(" ({})", m.join("; ")) };
    format!("{f:.1} Hz{m}")
}

/// The `twotone` event of a tone pair: frequencies and lengths, what each matches, the pager
/// code(s) and one line of text.
pub fn payload(a_hz: f64, a_s: f64, b_hz: f64, b_s: f64) -> Value {
    let mut codes = Vec::new();
    if let (Some((ga, ta)), Some((gb, tb))) = (qc2(a_hz), qc2(b_hz))
        && let Some((_, d)) = QC2_PLAN.iter().find(|(p, _)| *p == (ga, gb))
    {
        codes.push(format!("Quick Call II {d}{ta}{tb}"));
    }
    if let (Some(a), Some(b)) = (plectron(a_hz), plectron(b_hz)) {
        codes.push(format!("Plectron {a:03}-{b:03}"));
    }
    let mut text = format!("A {}, B {}", describe(a_hz), describe(b_hz));
    if !codes.is_empty() {
        text += &format!(": pager {}", codes.join(" or "));
    }
    json!({
        "a_hz": (a_hz * 10.0).round() / 10.0,
        "a_s": (a_s * 100.0).round() / 100.0,
        "b_hz": (b_hz * 10.0).round() / 10.0,
        "b_s": (b_s * 100.0).round() / 100.0,
        "codes": codes,
        "text": text,
    })
}

/// One tone: summed block frequencies, block count, first and last block.
#[derive(Clone, Copy)]
struct Seg {
    sum: f64,
    n: usize,
    start: usize,
    end: usize,
}

impl Seg {
    fn mean(&self) -> f64 {
        self.sum / self.n as f64
    }

    fn secs(&self) -> f64 {
        (self.end + 1 - self.start) as f64 * BLOCK_S
    }
}

/// Audio in, `twotone` payloads out.
pub struct TwoTone {
    rate: f64,
    len: usize,
    buf: Vec<f32>,
    block: usize,
    cur: Option<Seg>,
    /// The last finished tone, waiting for a B.
    prev: Option<Seg>,
}

impl TwoTone {
    pub fn new(rate: f64) -> Self {
        let len = (BLOCK_S * rate).round() as usize;
        Self { rate, len, buf: Vec::with_capacity(len), block: 0, cur: None, prev: None }
    }

    /// Whether a tone is being heard.
    pub fn busy(&self) -> bool {
        self.cur.is_some() || self.prev.is_some()
    }

    pub fn process(&mut self, audio: &[f32], out: &mut Vec<Value>) {
        for &x in audio {
            self.buf.push(x);
            if self.buf.len() == self.len {
                let f = tone(&self.buf, self.rate);
                self.buf.clear();
                self.step(f, out);
                self.block += 1;
            }
        }
    }

    fn step(&mut self, f: Option<f64>, out: &mut Vec<Value>) {
        let b = self.block;
        match (f, &mut self.cur) {
            (Some(f), Some(s)) if (f - s.mean()).abs() <= s.mean() * 0.01 => {
                (s.sum, s.n, s.end) = (s.sum + f, s.n + 1, b);
            }
            (Some(f), _) => {
                self.finish(out);
                self.cur = Some(Seg { sum: f, n: 1, start: b, end: b });
            }
            (None, Some(s)) if b - s.end > HANG_BLOCKS => self.finish(out),
            (None, _) => {}
        }
        // A waiting A with no B after it is dropped.
        if self.prev.is_some_and(|p| self.cur.is_none() && (b - p.end) as f64 * BLOCK_S > MAX_GAP_S + 0.1) {
            self.prev = None;
        }
    }

    fn finish(&mut self, out: &mut Vec<Value>) {
        let Some(s) = self.cur.take() else { return };
        if s.n < MIN_BLOCKS {
            return;
        }
        if let Some(a) = self.prev.take()
            && (s.start - a.end - 1) as f64 * BLOCK_S <= MAX_GAP_S
            && a.secs() >= MIN_A_S
            && s.secs() >= MIN_B_S
        {
            out.push(payload(a.mean(), a.secs(), s.mean(), s.secs()));
            return;
        }
        self.prev = Some(s);
    }
}

/// The frequency of the one tone in a block, if one tone carries at least half its power.
fn tone(x: &[f32], rate: f64) -> Option<f64> {
    let mean = x.iter().sum::<f32>() / x.len() as f32;
    let (mut first, mut last, mut n) = (0.0, 0.0, 0usize);
    for i in 1..x.len() {
        let (p, q) = (x[i - 1] - mean, x[i] - mean);
        if p < 0.0 && q >= 0.0 {
            let t = (i - 1) as f64 + (-p / (q - p)) as f64;
            if n == 0 {
                first = t;
            }
            (last, n) = (t, n + 1);
        }
    }
    if n < 3 {
        return None;
    }
    let f = (n - 1) as f64 * rate / (last - first);
    let power = sdr_dsp::tone::ac_power(x);
    let g = sdr_dsp::tone::goertzel(x, sdr_dsp::tone::goertzel_coef(f, rate));
    (power > 1e-4 && g >= power).then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(parts: &[(f64, f64)]) -> Vec<Value> {
        let rate = 8_000.0;
        let mut audio = vec![0.0; 4_000];
        let mut ph = 0.0f64;
        for &(f, secs) in parts {
            for _ in 0..(secs * rate) as usize {
                ph += std::f64::consts::TAU * f / rate;
                audio.push(if f > 0.0 { 0.6 * ph.sin() as f32 } else { 0.0 });
            }
        }
        audio.extend(vec![0.0; 8_000]);
        let mut d = TwoTone::new(rate);
        let mut out = Vec::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn tables() {
        assert_eq!(qc2(1063.2), Some((3, 9)));
        assert_eq!(qc2(330.5), Some((1, 0)));
        assert_eq!(plectron(643.0), Some(1));
        assert_eq!(plectron(615.8), Some(56));
        assert_eq!(qc2(3000.0), None);
    }

    #[test]
    fn quick_call_ii_pair() {
        // Group 1 tone 4 then group 2 tone 5: plan digit 3, pager 345.
        let ev = run(&[(410.8, 1.0), (746.8, 3.0)]);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["text"], "A 410.8 Hz (group 1, tone 4), B 746.8 Hz (group 2, tone 5): pager Quick Call II 345");
        assert!((ev[0]["a_s"].as_f64().unwrap() - 1.0).abs() < 0.1 && (ev[0]["b_s"].as_f64().unwrap() - 3.0).abs() < 0.1, "{ev:?}");
    }

    #[test]
    fn one_percent_off_still_matches() {
        for k in [0.99, 1.01] {
            let ev = run(&[(1063.2 * k, 1.0), (1153.4 * k, 3.0)]);
            assert_eq!(ev.len(), 1, "{ev:?}");
            assert_eq!(qc2(ev[0]["a_hz"].as_f64().unwrap()), Some((3, 9)), "{ev:?}");
            assert_eq!(qc2(ev[0]["b_hz"].as_f64().unwrap()), Some((6, 1)), "{ev:?}");
            // Groups 3 and 6 are not a plan pair: no Quick Call II code.
            assert!(!ev[0]["text"].as_str().unwrap().contains("Quick Call"), "{ev:?}");
        }
    }

    #[test]
    fn order_is_as_heard_and_plectron_codes() {
        let ev = run(&[(746.8, 1.0), (410.8, 3.0)]);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert!(ev[0]["text"].as_str().unwrap().ends_with("pager Quick Call II 654"), "{ev:?}");
        let ev = run(&[(1036.0, 3.0), (2073.0, 0.25)]);
        assert_eq!(ev[0]["codes"], json!(["Plectron 012-028"]), "{ev:?}");
    }

    #[test]
    fn too_short_or_single_is_ignored() {
        assert!(run(&[(410.8, 0.1), (746.8, 0.1)]).is_empty());
        assert!(run(&[(410.8, 0.2), (746.8, 3.0)]).is_empty());
        assert!(run(&[(746.8, 8.0)]).is_empty());
        // A gap of a second between them: two unrelated tones.
        assert!(run(&[(410.8, 1.0), (0.0, 1.0), (746.8, 3.0)]).is_empty());
    }
}
