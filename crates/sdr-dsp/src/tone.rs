//! Sub-audible tone squelch detectors for FM voice: CTCSS (continuous tone) and DCS (digital code).
//! CTCSS: the 50 standard EIA/TIA-603 tones, detected with a Goertzel filter bank.
//! DCS: a 23-bit Golay(23,12) codeword sent continuously as NRZ at 134.4 bit/s, LSB first.
//! Each word is 9 code bits (three octal digits), the fixed bits 1,0,0 (bit 9..11 = 0,0,1),
//! then 11 parity bits.

use crate::audio::Biquad;

/// The 50 standard CTCSS tones in Hz.
pub const CTCSS_TONES: [f32; 50] = [
    67.0, 69.3, 71.9, 74.4, 77.0, 79.7, 82.5, 85.4, 88.5, 91.5, 94.8, 97.4, 100.0, 103.5, 107.2,
    110.9, 114.8, 118.8, 123.0, 127.3, 131.8, 136.5, 141.3, 146.2, 151.4, 156.7, 159.8, 162.2,
    165.5, 167.9, 171.3, 173.8, 177.3, 179.9, 183.5, 186.2, 189.9, 192.8, 196.6, 199.5, 203.5,
    206.5, 210.7, 218.1, 225.7, 229.1, 233.6, 241.8, 250.3, 254.1,
];

/// Goertzel coefficient for `freq` at `rate`.
pub fn goertzel_coef(freq: f64, rate: f64) -> f32 {
    (2.0 * (std::f64::consts::TAU * freq / rate).cos()) as f32
}

/// Goertzel power of `x` at a coefficient from [`goertzel_coef`], scaled so a sine of amplitude A gives A².
pub fn goertzel(x: &[f32], coef: f32) -> f32 {
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &v in x {
        let s0 = v + coef * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let n = x.len() as f32;
    4.0 * (s1 * s1 + s2 * s2 - coef * s1 * s2) / (n * n)
}

/// Mean square of `x` around its mean (a sine of amplitude A gives A²/2).
pub fn ac_power(x: &[f32]) -> f32 {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n
}

/// Two cascaded biquads: 4th-order low-pass that keeps the sub-audible band and drops voice.
fn subaudio_lowpass(rate: f64) -> [Biquad; 2] {
    [
        Biquad::lowpass(rate, 300.0, 0.541),
        Biquad::lowpass(rate, 300.0, 1.307),
    ]
}

pub struct CtcssDetector {
    lp: [Biquad; 2],
    /// The tone filters see every `step`-th low-passed sample (about 2 kHz).
    step: usize,
    skip: usize,
    coef: Vec<f32>,
    state: Vec<(f32, f32)>,
    block: usize,
    n: usize,
    energy: f32,
    tone: Option<f32>,
}

impl CtcssDetector {
    pub fn new(sample_rate: f64) -> Self {
        // The 300 Hz low-pass leaves nothing near 2 kHz that could alias onto the tones (67–254 Hz).
        let step = ((sample_rate / 2000.0) as usize).max(1);
        let rate = sample_rate / step as f64;
        let coef = CTCSS_TONES
            .iter()
            .map(|f| (2.0 * (std::f64::consts::TAU * *f as f64 / rate).cos()) as f32)
            .collect();
        // 0.4 s blocks resolve the closest tones (2.4 Hz apart) to about one bin.
        // shortcut: ~0.4–0.8 s to open; add a faster coarse pre-detector if users find it slow.
        Self {
            lp: subaudio_lowpass(sample_rate),
            step,
            skip: 0,
            coef,
            state: vec![(0.0, 0.0); CTCSS_TONES.len()],
            block: (rate * 0.4) as usize,
            n: 0,
            energy: 0.0,
            tone: None,
        }
    }

    /// The tone found in the last complete block, if any.
    pub fn tone(&self) -> Option<f32> {
        self.tone
    }

    pub fn process(&mut self, audio: &[f32]) {
        for &x in audio {
            let y = self.lp[0].run(x);
            let y = self.lp[1].run(y);
            self.skip += 1;
            if self.skip < self.step {
                continue;
            }
            self.skip = 0;
            self.energy += y * y;
            for (c, (s1, s2)) in self.coef.iter().zip(&mut self.state) {
                let s0 = y + c * *s1 - *s2;
                *s2 = *s1;
                *s1 = s0;
            }
            self.n += 1;
            if self.n == self.block {
                let (best, power) = self
                    .coef
                    .iter()
                    .zip(&self.state)
                    .map(|(c, (s1, s2))| s1 * s1 + s2 * s2 - c * s1 * s2)
                    .enumerate()
                    .fold((0, 0.0f32), |b, (i, p)| if p > b.1 { (i, p) } else { b });
                // A pure tone gives |X|² = (A·N/2)² and energy A²·N/2, so this ratio is 1.
                let share = 2.0 * power / (self.n as f32 * self.energy.max(1e-20));
                self.tone = (share > 0.5).then_some(CTCSS_TONES[best]);
                self.state.iter_mut().for_each(|s| *s = (0.0, 0.0));
                self.n = 0;
                self.energy = 0.0;
            }
        }
    }
}

/// The 104 standard DCS codes, written with their octal digits (23 = "D023"). Rotations of one
/// codeword can look like other, non-standard codes, so only these are reported.
pub const DCS_CODES: [u16; 104] = [
    23, 25, 26, 31, 32, 36, 43, 47, 51, 53, 54, 65, 71, 72, 73, 74, 114, 115, 116, 122, 125, 131,
    132, 134, 143, 145, 152, 155, 156, 162, 165, 172, 174, 205, 212, 223, 225, 226, 243, 244, 245,
    246, 251, 252, 255, 261, 263, 265, 266, 271, 274, 306, 311, 315, 325, 331, 332, 343, 346, 351,
    356, 364, 365, 371, 411, 412, 413, 423, 431, 432, 445, 446, 452, 454, 455, 462, 464, 465, 466,
    503, 506, 516, 523, 526, 532, 546, 565, 606, 612, 624, 627, 631, 632, 654, 662, 664, 703, 712,
    723, 731, 732, 734, 743, 754,
];

const GOLAY_POLY: u32 = 0xC75; // x^11 + x^10 + x^6 + x^5 + x^4 + x^2 + 1
const DCS_BAUD: f64 = 134.4;
const WORD: u32 = (1 << 23) - 1;

/// Converts a code written with octal digits (e.g. 23 for "D023") to its 9-bit value.
pub fn dcs_from_digits(code: u16) -> Option<u16> {
    let (a, b, c) = (code / 100, code / 10 % 10, code % 10);
    (code < 1000 && a < 8 && b < 8 && c < 8).then_some(a * 64 + b * 8 + c)
}

/// The 23-bit word for a 9-bit code, bit 0 sent first.
pub fn dcs_codeword(code: u16) -> u32 {
    let data = (code as u32 & 0x1FF) | (0b100 << 9);
    let mut r = data << 11;
    for i in (11..23).rev() {
        if r & (1 << i) != 0 {
            r ^= GOLAY_POLY << (i - 11);
        }
    }
    data | (r << 12)
}

/// The code a received word carries, as octal digits (23 = "D023"), if it is a valid DCS word.
pub fn dcs_decode(word: u32) -> Option<u16> {
    let code = (word & 0x1FF) as u16;
    (word & 0xE00 == 0b100 << 9 && dcs_codeword(code) == word)
        .then_some((code >> 6) * 100 + (code >> 3 & 7) * 10 + (code & 7))
}

pub struct DcsDetector {
    lp: [Biquad; 2],
    /// Bit clock phase in bits (0..1); the bit is sampled at 0.5.
    phase: f32,
    step: f32,
    prev: bool,
    word: u32,
    bits: u64,
    /// Codes seen recently: (code, bit index last seen, confirmed one word later).
    seen: Vec<(u16, u64, bool)>,
}

impl DcsDetector {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            lp: subaudio_lowpass(sample_rate),
            phase: 0.0,
            step: (DCS_BAUD / sample_rate) as f32,
            prev: false,
            word: 0,
            bits: 0,
            seen: Vec::new(),
        }
    }

    /// True if `code` (octal digits) has been received twice in a row within the last 3 words.
    pub fn has(&self, code: u16) -> bool {
        self.seen.iter().any(|&(c, _, ok)| ok && c == code)
    }

    /// The most recently confirmed code (octal digits).
    pub fn code(&self) -> Option<u16> {
        self.seen
            .iter()
            .filter(|s| s.2)
            .max_by_key(|s| s.1)
            .map(|s| s.0)
    }

    pub fn process(&mut self, audio: &[f32]) {
        for &x in audio {
            let y = self.lp[0].run(x);
            let y = self.lp[1].run(y);
            let bit = y > 0.0;
            // Nudge the clock so transitions land on bit boundaries (phase 0).
            if bit != self.prev {
                self.phase -= 0.1
                    * if self.phase < 0.5 {
                        self.phase
                    } else {
                        self.phase - 1.0
                    };
                self.prev = bit;
            }
            let before = self.phase;
            self.phase += self.step;
            if before < 0.5 && self.phase >= 0.5 {
                self.push(bit);
            }
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
        }
    }

    fn push(&mut self, bit: bool) {
        self.word = (self.word >> 1) | ((bit as u32) << 22);
        self.bits += 1;
        let now = self.bits;
        self.seen.retain(|s| now - s.1 <= 3 * 23);
        if let Some(code) = dcs_decode(self.word & WORD).filter(|c| DCS_CODES.contains(c)) {
            match self.seen.iter_mut().find(|s| s.0 == code) {
                Some(s) => {
                    s.2 |= now - s.1 == 23;
                    s.1 = now;
                }
                None => self.seen.push((code, now, false)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: f64 = 15_625.0;

    fn voice(i: usize, rate: f64) -> f32 {
        let t = i as f64 / rate;
        (0.5 * (TAU * 700.0 * t).sin() + 0.3 * (TAU * 1300.0 * t).sin()) as f32
    }

    #[test]
    fn table_has_50_ascending_tones() {
        assert!(CTCSS_TONES.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn ctcss_finds_the_tone_under_voice() {
        // A narrow FM channel's rate and a sound card's (more samples skipped before the tone filters).
        for rate in [RATE, 48_000.0] {
            let voice = |i: usize| voice(i, rate);
            for f in [67.0f32, 159.8, 162.2, 254.1] {
                let mut d = CtcssDetector::new(rate);
                let x: Vec<f32> = (0..rate as usize)
                    .map(|i| 0.1 * (TAU * f as f64 * i as f64 / rate).sin() as f32 + voice(i))
                    .collect();
                d.process(&x);
                assert_eq!(d.tone(), Some(f), "{f} Hz at {rate} Hz");
            }
            let mut d = CtcssDetector::new(rate);
            d.process(&(0..rate as usize).map(voice).collect::<Vec<_>>());
            assert_eq!(d.tone(), None);
        }
    }

    #[test]
    fn dcs_codewords_round_trip() {
        assert_eq!(dcs_from_digits(23), Some(0o23));
        assert_eq!(dcs_from_digits(28), None);
        let w = dcs_codeword(0o23);
        assert_eq!(dcs_decode(w), Some(23));
        assert_eq!(dcs_decode(w ^ 1 << 15), None);
        // No rotation of a standard code is another standard code.
        for c in DCS_CODES {
            let w = dcs_codeword(dcs_from_digits(c).unwrap());
            for k in 1..23 {
                let r = (w >> k | w << (23 - k)) & WORD;
                assert!(
                    dcs_decode(r).is_none_or(|d| !DCS_CODES.contains(&d)),
                    "{c} rotated {k}"
                );
            }
        }
    }

    #[test]
    fn dcs_detects_a_continuous_code() {
        let word = dcs_codeword(dcs_from_digits(754).unwrap());
        let mut d = DcsDetector::new(RATE);
        let x: Vec<f32> = (0..2 * RATE as usize)
            .map(|i| {
                let bit = (i as f64 * DCS_BAUD / RATE) as u64;
                let level = if word >> (bit % 23) & 1 == 1 {
                    0.1
                } else {
                    -0.1
                };
                level + 0.3 * voice(i, RATE)
            })
            .collect();
        d.process(&x);
        assert!(d.has(754) && d.code() == Some(754));
        assert!(!d.has(23));
    }
}
