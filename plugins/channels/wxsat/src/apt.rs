//! NOAA APT (NOAA KLM User's Guide §4.2): FM carrier (±17 kHz) → 2400 Hz AM subcarrier →
//! 4160 words/s → lines of 2080 words, two per second. Each line: sync A (39 words, 7 cycles
//! of 1040 Hz), space A (47), image A (909), telemetry A (45), then the same for channel B
//! with sync B (7 pulses at 832 pps).

use num_complex::Complex32;
use sdr_dsp::Decimator;
use sdr_dsp::audio::{Biquad, FmDiscriminator};
use std::f32::consts::TAU;

pub const WORD_RATE: f64 = 4160.0;
pub const LINE: usize = 2080;
pub const SUBCARRIER: f32 = 2400.0;
pub const DEVIATION: f64 = 17_000.0;
/// Offset of channel B within a line.
pub const HALF: usize = 1040;
const SYNC: usize = 39;

/// Sync A: 4 low words, 7 × (2 high, 2 low), 7 low.
pub fn sync_a() -> [bool; SYNC] {
    std::array::from_fn(|i| (4..32).contains(&i) && (i - 4) % 4 < 2)
}

/// Sync B: 4 low words, 7 × (3 high, 2 low).
pub fn sync_b() -> [bool; SYNC] {
    std::array::from_fn(|i| (4..39).contains(&i) && (i - 4) % 5 < 3)
}

fn template(s: [bool; SYNC]) -> [f32; SYNC] {
    let mean = s.iter().filter(|&&b| b).count() as f32 / SYNC as f32;
    s.map(|b| b as u8 as f32 - mean)
}

pub struct Line {
    pub pixels: Vec<u8>,
    pub locked: bool,
}

pub struct Apt {
    dec: Decimator,
    fm: FmDiscriminator,
    lo: (f32, f32),
    lp: [Biquad; 4],
    frac: f64,
    step: f64,
    prev: f32,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
    words: Vec<f32>,
    ta: [f32; SYNC],
    tb: [f32; SYNC],
    cal: Option<(f32, f32)>,
    pub snr_db: f32,
    pub locked: bool,
}

impl Apt {
    pub fn new(input_rate: f64) -> Self {
        // ~50 kS/s holds the whole FM signal (Carson ≈ 2 × (17 + 2.4 + 2) kHz).
        let factor = ((input_rate / 50_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let lp = || Biquad::lowpass(rate, 2_200.0, std::f64::consts::FRAC_1_SQRT_2);
        Self {
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, DEVIATION),
            lo: (0.0, TAU * SUBCARRIER / rate as f32),
            lp: [lp(), lp(), lp(), lp()],
            frac: 0.0,
            step: rate / WORD_RATE,
            prev: 0.0,
            iq: Vec::new(),
            audio: Vec::new(),
            words: Vec::new(),
            ta: template(sync_a()),
            tb: template(sync_b()),
            cal: None,
            snr_db: 0.0,
            locked: false,
        }
    }

    pub fn process(&mut self, iq: &[Complex32], lines: &mut Vec<Line>) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.audio.clear();
        self.fm.process(&self.iq, &mut self.audio);
        for &a in &self.audio {
            // AM envelope: mix the subcarrier to DC, low-pass I and Q, magnitude.
            let (s, c) = self.lo.0.sin_cos();
            self.lo.0 = (self.lo.0 + self.lo.1) % TAU;
            let i = self.lp[0].run(a * c);
            let i = self.lp[1].run(i);
            let q = self.lp[2].run(a * s);
            let q = self.lp[3].run(q);
            let env = 2.0 * (i * i + q * q).sqrt();
            // Linear resampling to the word rate.
            while self.frac <= 1.0 {
                self.words
                    .push(self.prev + (env - self.prev) * self.frac as f32);
                self.frac += self.step;
            }
            self.frac -= 1.0;
            self.prev = env;
        }
        self.cut(lines);
    }

    /// The protocol half on its own: the subcarrier's envelope at `WORD_RATE` (as a flowgraph's
    /// blocks give it) to lines, as `process` does with the IQ.
    pub fn push_words(&mut self, words: &[f32], lines: &mut Vec<Line>) {
        self.words.extend_from_slice(words);
        self.cut(lines);
    }

    fn cut(&mut self, lines: &mut Vec<Line>) {
        while self.words.len() >= 2 * LINE {
            lines.push(self.line());
        }
    }

    /// Aligns on the best sync A + sync B position within the next line and cuts one line.
    fn line(&mut self) -> Line {
        let w = &self.words;
        let corr =
            |t: &[f32; SYNC], at: usize| t.iter().zip(&w[at..]).map(|(a, b)| a * b).sum::<f32>();
        // Once locked the next sync sits at word 8 (see the drain below); search ±8 around it.
        let range = if self.locked { 0..16 } else { 0..LINE };
        let p = range
            .max_by(|&a, &b| {
                let s = |p| corr(&self.ta, p) + corr(&self.tb, p + HALF);
                s(a).total_cmp(&s(b))
            })
            .unwrap_or(0);
        // Correlation coefficient of the two sync patterns at p decides lock.
        let (sa, sb) = (sync_a(), sync_b());
        let pairs: Vec<(f32, f32)> = (0..SYNC)
            .map(|i| (sa[i] as u8 as f32, w[p + i]))
            .chain((0..SYNC).map(|i| (sb[i] as u8 as f32, w[p + HALF + i])))
            .collect();
        let n = pairs.len() as f32;
        let (mx, my) = pairs
            .iter()
            .fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
        let (sxy, sxx, syy) = pairs.iter().fold((0.0, 0.0, 0.0), |a, p| {
            let (dx, dy) = (p.0 - mx, p.1 - my);
            (a.0 + dx * dy, a.1 + dx * dx, a.2 + dy * dy)
        });
        let r = sxy / (sxx * syy).sqrt().max(1e-12);
        self.locked = r > 0.6;

        // Levels from sync A, skipping the words next to each edge.
        let mean = |f: &dyn Fn(usize) -> bool| {
            let v: Vec<f32> = (0..SYNC).filter(|&i| f(i)).map(|i| w[p + i]).collect();
            v.iter().sum::<f32>() / v.len().max(1) as f32
        };
        let high = mean(&|i| (4..32).contains(&i) && (i - 4) % 4 < 2);
        let low = mean(&|i| !(3..=33).contains(&i));
        if self.locked || self.cal.is_none() {
            self.cal = Some(match self.cal {
                Some((l, h)) if self.locked => (l + (low - l) * 0.2, h + (high - h) * 0.2),
                _ => (low, high),
            });
        }
        let (low, high) = self.cal.unwrap_or((0.0, 1.0));
        let span = (high - low).abs().max(1e-6);
        // Noise from the flat middle of space A.
        let space = &w[p + SYNC + 5..p + SYNC + 42];
        let m = space.iter().sum::<f32>() / space.len() as f32;
        let var = space.iter().map(|v| (v - m).powi(2)).sum::<f32>() / space.len() as f32;
        self.snr_db = 20.0 * (span / var.sqrt().max(1e-6)).log10();

        let pixels = w[p..p + LINE]
            .iter()
            .map(|&v| ((v - low) / span * 255.0).round().clamp(0.0, 255.0) as u8)
            .collect();
        self.words.drain(..p + LINE - 8);
        Line {
            pixels,
            locked: self.locked,
        }
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// One APT line of word values 0..=255 with sync, an image row for A and B, and grey wedges.
    pub fn line_words(a: &[u8], b: &[u8]) -> Vec<u8> {
        let mut l = Vec::with_capacity(LINE);
        for (sync, img) in [(sync_a(), a), (sync_b(), b)] {
            l.extend(sync.iter().map(|&s| if s { 255 } else { 0 }));
            l.extend([0u8; 47]);
            l.extend_from_slice(img);
            l.extend([128u8; 45]);
        }
        l
    }

    /// Instantaneous FM frequency (Hz) of the APT signal for `words` at `rate`.
    pub fn freq(words: &[u8], rate: f64) -> Vec<f32> {
        let n = (words.len() as f64 * rate / WORD_RATE) as usize;
        (0..n)
            .map(|k| {
                let t = k as f64 / rate;
                let w = words[((t * WORD_RATE) as usize).min(words.len() - 1)] as f32 / 255.0;
                // 87 % modulation depth.
                DEVIATION as f32 * (TAU * SUBCARRIER * t as f32).sin() * (0.13 + 0.87 * w)
            })
            .collect()
    }
}

#[cfg(test)]
pub mod tests {
    pub use super::synth::*;
    use super::*;

    /// FM-modulated APT IQ at `rate` with additive noise of amplitude `noise`.
    pub fn modulate(words: &[u8], rate: f64, noise: f32) -> Vec<Complex32> {
        let n = (words.len() as f64 * rate / WORD_RATE) as usize;
        let (mut ph, mut x) = (0f32, 12345u32);
        (0..n)
            .map(|k| {
                let t = k as f64 / rate;
                let w = words[((t * WORD_RATE) as usize).min(words.len() - 1)] as f32 / 255.0;
                // 87 % modulation depth.
                let a = (TAU * SUBCARRIER * t as f32).sin() * (0.13 + 0.87 * w);
                ph = (ph + TAU * DEVIATION as f32 * a / rate as f32) % TAU;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let r = (x as f32 / u32::MAX as f32 - 0.5) * noise;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let i = (x as f32 / u32::MAX as f32 - 0.5) * noise;
                Complex32::from_polar(1.0, ph) + Complex32::new(r, i)
            })
            .collect()
    }

    #[test]
    fn sync_patterns() {
        assert_eq!(sync_a().iter().filter(|&&b| b).count(), 14);
        assert_eq!(sync_b().iter().filter(|&&b| b).count(), 21);
        assert_eq!(line_words(&[0; 909], &[0; 909]).len(), LINE);
    }

    /// An FM-demodulated APT pass (16-bit mono WAV, as noaa-apt takes it), FM-modulated again to
    /// feed the decoder; the levels come from the sync words, so the deviation used is free.
    /// `RUSTSDR_APT_WAV=path cargo test -p sdr-ch-wxsat real_apt_recording -- --ignored --nocapture`;
    /// `RUSTSDR_APT_MIN=n`: at least n locked lines (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_apt_recording() {
        let wav = std::fs::read(std::env::var("RUSTSDR_APT_WAV").expect("RUSTSDR_APT_WAV")).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let mut ph = 0f32;
        let iq: Vec<Complex32> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| {
                ph = (ph + i16::from_le_bytes(b) as f32 / 32768.0) % TAU;
                Complex32::from_polar(1.0, ph)
            })
            .collect();
        let mut apt = Apt::new(rate);
        let mut lines = Vec::new();
        for c in iq.chunks(8192) {
            apt.process(c, &mut lines);
        }
        let locked = lines.iter().filter(|l| l.locked).count();
        println!("{locked} of {} lines locked, {:.0} s of audio, SNR {:.1} dB", lines.len(), iq.len() as f64 / rate, apt.snr_db);
        let min = std::env::var("RUSTSDR_APT_MIN").map_or(1, |v| v.parse().unwrap());
        assert!(locked >= min, "{locked} locked lines, want {min}");
    }
}
