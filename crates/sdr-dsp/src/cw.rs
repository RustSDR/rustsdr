//! Morse (CW) decoder: envelope → adaptive on/off threshold → mark/space timing with an
//! automatically tracked dit length → letters. Textbook approach (ITU-R M.1677 timing:
//! dah = 3 dits, letter gap = 3, word gap = 7).

use num_complex::Complex32;

/// Envelope sample rate: 2.5 ms resolution, enough for ~50 WPM.
const ENV_RATE: f64 = 400.0;

pub struct CwDecoder {
    decim: usize,
    acc: f32,
    n: usize,
    /// `None` until the first envelope sample.
    noise: Option<f32>,
    peak: f32,
    on: bool,
    /// Consecutive envelope samples disagreeing with `on` (debounce).
    flip: u32,
    /// Length of the current mark or space, in envelope samples.
    run: u32,
    /// Recent mark lengths, to tell dits from dahs.
    marks: Vec<u32>,
    dit: f32,
    symbol: String,
    /// The current gap has already produced its letter / word break.
    flushed_char: bool,
    flushed_word: bool,
    text: String,
    pub wpm: f32,
    decay: f32,
}

impl CwDecoder {
    pub fn new(input_rate: f64) -> Self {
        let decim = ((input_rate / ENV_RATE).round() as usize).max(1);
        let env_rate = input_rate / decim as f64;
        Self {
            decim,
            acc: 0.0,
            n: 0,
            noise: None,
            peak: 0.0,
            on: false,
            flip: 0,
            run: 0,
            marks: Vec::new(),
            dit: (0.06 * env_rate) as f32, // 20 WPM until we learn better
            symbol: String::new(),
            flushed_char: true,
            flushed_word: true,
            text: String::new(),
            wpm: 20.0,
            // Peak/noise trackers forget over ~2 s.
            decay: (-1.0 / (2.0 * env_rate)).exp() as f32,
        }
    }

    /// Feed narrowband baseband samples (the CW carrier near 0 Hz).
    pub fn process(&mut self, iq: &[Complex32]) {
        for s in iq {
            self.acc += s.norm();
            self.n += 1;
            if self.n == self.decim {
                let e = self.acc / self.n as f32;
                (self.acc, self.n) = (0.0, 0);
                self.envelope(e);
            }
        }
    }

    /// Text decoded since the last call.
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.text)
    }

    fn envelope(&mut self, e: f32) {
        // Peak follows quickly upward and decays slowly; noise follows quickly downward and rises slowly.
        self.peak = if e > self.peak { e } else { self.peak * self.decay + e * (1.0 - self.decay) * 0.05 };
        let noise = match self.noise {
            Some(n) if e >= n => n + (e - n) * (1.0 - self.decay),
            _ => e,
        };
        self.noise = Some(noise);
        let span = self.peak - noise;
        // Need ~8 dB between the tone and the noise before trusting any key-down.
        let usable = self.peak > noise * 2.5;
        let level = if self.on { noise + 0.35 * span } else { noise + 0.6 * span };
        let want_on = usable && e > level;
        self.run += 1;
        if want_on != self.on {
            self.flip += 1;
            // Two samples (5 ms) of agreement before switching, against noise spikes.
            if self.flip >= 2 {
                let len = self.run - self.flip;
                if self.on {
                    self.mark_ended(len);
                }
                self.on = want_on;
                self.run = self.flip;
                self.flip = 0;
            }
        } else {
            self.flip = 0;
        }
        if !self.on {
            self.space_tick();
        }
    }

    fn mark_ended(&mut self, len: u32) {
        // Spikes far shorter than a dit are noise, not keying.
        if len < 2 || (len as f32) < 0.3 * self.dit {
            return;
        }
        self.marks.push(len);
        if self.marks.len() > 24 {
            self.marks.remove(0);
        }
        if let Some(dit) = estimate_dit(&self.marks, self.dit) {
            self.dit = dit;
        }
        self.wpm = (1.2 * ENV_RATE as f32 / self.dit).clamp(5.0, 60.0);
        self.symbol.push(if (len as f32) < 2.0 * self.dit { '.' } else { '-' });
        self.flushed_char = false;
        self.flushed_word = false;
    }

    /// Letter after 2 dits of silence, word space after 5 (between the 3 and 7 of perfect timing).
    fn space_tick(&mut self) {
        let gap = self.run as f32;
        if !self.flushed_char && gap > 2.0 * self.dit {
            self.flushed_char = true;
            let letter = decode(&self.symbol).unwrap_or("*");
            self.text.push_str(letter);
            self.symbol.clear();
        }
        if !self.flushed_word && gap > 5.0 * self.dit {
            self.flushed_word = true;
            self.text.push(' ');
        }
    }
}

/// Dit length from recent mark lengths: split them into two groups (best split on a log
/// scale); if the group means are about 3× apart they are dits and dahs. With only one
/// kind of mark, re-estimate only when it clearly cannot match the current speed.
fn estimate_dit(marks: &[u32], dit: f32) -> Option<f32> {
    let mut v: Vec<f32> = marks.iter().map(|m| (*m as f32).ln()).collect();
    v.sort_by(f32::total_cmp);
    let n = v.len();
    let mean = |s: &[f32]| s.iter().sum::<f32>() / s.len() as f32;
    let best = (1..n).max_by(|&a, &b| {
        let score = |k: usize| (k * (n - k)) as f32 * (mean(&v[k..]) - mean(&v[..k])).powi(2);
        score(a).total_cmp(&score(b))
    });
    if let Some(k) = best {
        let (short, long) = (mean(&v[..k]).exp(), mean(&v[k..]).exp());
        if (2.0..=5.0).contains(&(long / short)) {
            return Some((short + long / 3.0) / 2.0);
        }
    }
    let all = mean(&v).exp();
    if v[n - 1] - v[0] < 2f32.ln() {
        if all < 0.6 * dit {
            return Some(all);
        }
        if all > 4.5 * dit {
            return Some(all / 3.0);
        }
    }
    None
}

/// International Morse code.
fn decode(sym: &str) -> Option<&'static str> {
    Some(match sym {
        ".-" => "A", "-..." => "B", "-.-." => "C", "-.." => "D", "." => "E", "..-." => "F", "--." => "G", "...." => "H", ".." => "I",
        ".---" => "J", "-.-" => "K", ".-.." => "L", "--" => "M", "-." => "N", "---" => "O", ".--." => "P", "--.-" => "Q", ".-." => "R",
        "..." => "S", "-" => "T", "..-" => "U", "...-" => "V", ".--" => "W", "-..-" => "X", "-.--" => "Y", "--.." => "Z",
        "-----" => "0", ".----" => "1", "..---" => "2", "...--" => "3", "....-" => "4", "....." => "5", "-...." => "6", "--..." => "7",
        "---.." => "8", "----." => "9",
        ".-.-.-" => ".", "--..--" => ",", "..--.." => "?", "-..-." => "/", "-...-" => "=", ".-.-." => "+", "-....-" => "-",
        ".----." => "'", "-.--." => "(", "-.--.-" => ")", "---..." => ":", ".-..-." => "\"", ".--.-." => "@", "-.-.--" => "!",
        "...-.-" => "<SK>", ".-..." => "<AS>", "-.-.-" => "<KA>", "...-." => "<SN>", "........" => "<ERR>",
        _ => return None,
    })
}

/// The Morse code of an upper-case letter or digit, as dots and dashes.
pub fn code(c: char) -> Option<&'static str> {
    const ALL: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    const CODES: [&str; 36] = [
        ".-", "-...", "-.-.", "-..", ".", "..-.", "--.", "....", "..", ".---", "-.-", ".-..", "--", "-.", "---", ".--.", "--.-", ".-.", "...", "-", "..-", "...-",
        ".--", "-..-", "-.--", "--..", "-----", ".----", "..---", "...--", "....-", ".....", "-....", "--...", "---..", "----.",
    ];
    ALL.find(c).map(|i| CODES[i])
}

/// Key-down per sample for `text` (letters, digits, spaces) at `wpm`, sample rate `rate`, with
/// 10 dits of silence after it: for tests and the demo radio.
pub fn keying(text: &str, wpm: f64, rate: f64) -> Vec<bool> {
    let unit = (1.2 / wpm * rate) as usize;
    let mut on = Vec::new();
    for word in text.split(' ') {
        for c in word.chars().filter_map(code) {
            for e in c.chars() {
                on.extend(std::iter::repeat_n(true, if e == '.' { unit } else { 3 * unit }));
                on.extend(std::iter::repeat_n(false, unit));
            }
            on.extend(std::iter::repeat_n(false, 2 * unit));
        }
        on.extend(std::iter::repeat_n(false, 4 * unit));
    }
    on.extend(std::iter::repeat_n(false, 10 * unit));
    on
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keyed carrier at baseband with noise: `text` at `wpm`, sample rate `rate`.
    fn key(text: &str, wpm: f64, rate: f64, noise: f32) -> Vec<Complex32> {
        let on = keying(text, wpm, rate);
        // Deterministic pseudo-random noise.
        let mut x = 12345u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        on.iter().map(|k| Complex32::new(if *k { 0.1 } else { 0.0 } + noise * rnd(), noise * rnd())).collect()
    }

    fn run(text: &str, wpm: f64, noise: f32) -> (String, f32) {
        let rate = 12_000.0;
        let mut d = CwDecoder::new(rate);
        // Two passes: the first lets it learn the speed, like a real operator calling CQ twice.
        let sig = key(&format!("{text} {text}"), wpm, rate, noise);
        for chunk in sig.chunks(1000) {
            d.process(chunk);
        }
        (d.take_text(), d.wpm)
    }

    #[test]
    fn decodes_at_common_speeds() {
        for wpm in [12.0, 20.0, 30.0] {
            let (text, est) = run("CQ DE RUST 73", wpm, 0.0);
            assert!(text.ends_with("CQ DE RUST 73 "), "{wpm} WPM: {text:?}");
            assert!((est as f64 - wpm).abs() < wpm * 0.15, "{wpm} WPM estimated as {est}");
        }
    }

    #[test]
    fn decodes_in_noise() {
        let (text, _) = run("PARIS 5NN", 18.0, 0.06);
        assert!(text.contains("PARIS 5NN"), "{text:?}");
    }

    /// Regression: a short noise spike before the message used to be taken as a dit, so the
    /// speed estimate collapsed and real dits printed as `T T T`.
    #[test]
    fn glitches_do_not_break_speed_tracking() {
        let rate = 12_000.0;
        let mut d = CwDecoder::new(rate);
        let mut sig = key("RUST RUST RUST", 16.0, rate, 0.0);
        // 10 ms spikes before and inside the message.
        for start in [600, 30_000, 90_000] {
            for s in &mut sig[start..start + 120] {
                *s = Complex32::new(0.1, 0.0);
            }
        }
        let mut lead = vec![Complex32::new(0.0, 0.0); 6000];
        for s in &mut lead[1000..1100] {
            *s = Complex32::new(0.1, 0.0);
        }
        lead.extend(sig);
        for chunk in lead.chunks(1000) {
            d.process(chunk);
        }
        let text = d.take_text();
        assert!(text.matches("RUST").count() >= 2, "{text:?}");
        assert!(!text.contains("TTT"), "{text:?}");
    }

    #[test]
    fn silence_and_noise_print_nothing() {
        let rate = 12_000.0;
        let mut d = CwDecoder::new(rate);
        let mut x = 99u32;
        let noise: Vec<Complex32> = (0..(rate as usize * 3))
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                Complex32::new((x >> 16) as f32 / 65536.0 * 0.02 - 0.01, 0.0)
            })
            .collect();
        d.process(&noise);
        assert!(d.take_text().trim().len() <= 2, "noise produced text");
    }
}
