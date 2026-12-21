//! Cuts a receiver's audio into transmissions. A closed squelch gives digital silence, so one
//! energy threshold handles both squelch close and pauses in speech. With the squelch open, the
//! noise floor is tracked: it drops at once to a quieter frame and rises over seconds, so steady
//! noise stops counting while speech, which dips between syllables, keeps standing out.

/// Frames quieter than this RMS are silence (about -40 dBFS).
const THRESHOLD: f32 = 0.01;
/// Sound counts when its RMS is this many times the noise floor (about 10 dB).
const OVER_FLOOR: f32 = 3.0;
/// How far the floor rises toward a louder frame, per frame (about a 5 s time constant).
const FLOOR_RISE: f32 = 0.004;
const FRAME_S: f64 = 0.02;
/// Silence this long ends a transmission.
pub const SILENCE_S: f64 = 0.6;
/// Longer transmissions are cut here (Whisper works on 30 s windows).
pub const MAX_S: f64 = 25.0;
/// Shorter bursts of sound (clicks, squelch tails) are ignored.
const MIN_VOICED_S: f64 = 0.25;
/// Audio kept before the first loud frame and after the last one.
const PAD_S: f64 = 0.3;

/// One transmission: mono audio at `rate` with wall-clock times.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub start_unix: f64,
    pub end_unix: f64,
    pub rate: f64,
    pub samples: Vec<f32>,
}

#[derive(Default)]
pub struct Segmenter {
    rate: f64,
    frame: usize,
    /// Current transmission, or the pre-roll while waiting for one.
    buf: Vec<f32>,
    acc: f32,
    n: usize,
    /// Frame RMS of the noise floor.
    floor: f32,
    active: bool,
    voiced: usize,
    silence: usize,
    /// Wall-clock time of the end of `buf`.
    now: f64,
}

impl Segmenter {
    /// Feeds mono audio whose last sample was heard at `end_unix`; finished transmissions go to `out`.
    pub fn push(&mut self, x: &[f32], rate: f64, end_unix: f64, out: &mut Vec<Chunk>) {
        if rate != self.rate {
            self.boundary(out);
            *self = Self {
                rate,
                frame: ((rate * FRAME_S) as usize).max(1),
                ..Default::default()
            };
        }
        let t0 = end_unix - x.len() as f64 / rate;
        for (i, &s) in x.iter().enumerate() {
            self.buf.push(s);
            self.acc += s * s;
            self.n += 1;
            if self.n == self.frame {
                self.now = t0 + (i + 1) as f64 / rate;
                self.end_frame(out);
            }
        }
        self.now = end_unix;
    }

    /// Ends the current transmission now (squelch closed, receiver retuned, transcription stopped).
    pub fn boundary(&mut self, out: &mut Vec<Chunk>) {
        if self.active {
            self.emit(0, out);
        }
        self.reset();
    }

    fn end_frame(&mut self, out: &mut Vec<Chunk>) {
        let rms = (self.acc / self.n as f32).sqrt();
        self.floor = if rms < self.floor { rms } else { self.floor + (rms - self.floor) * FLOOR_RISE };
        let loud = rms > THRESHOLD.max(self.floor * OVER_FLOOR);
        let frame = self.n;
        (self.acc, self.n) = (0.0, 0);
        let s = |secs: f64| (secs * self.rate) as usize;
        if !self.active {
            if loud {
                (self.active, self.voiced, self.silence) = (true, frame, 0);
            } else if self.buf.len() > s(PAD_S) {
                self.buf.drain(..self.buf.len() - s(PAD_S));
            }
            return;
        }
        if loud {
            self.voiced += frame;
            self.silence = 0;
        } else {
            self.silence += frame;
        }
        if self.silence >= s(SILENCE_S) {
            self.emit(self.silence.saturating_sub(s(PAD_S)), out);
            self.reset();
        } else if self.buf.len() >= s(MAX_S) {
            self.emit(0, out);
            (self.voiced, self.silence) = (0, 0);
        }
    }

    /// Sends the buffer minus its last `trim` samples, if it held enough sound.
    fn emit(&mut self, trim: usize, out: &mut Vec<Chunk>) {
        let end = self.buf.len() - trim.min(self.buf.len());
        if self.voiced as f64 >= MIN_VOICED_S * self.rate {
            out.push(Chunk {
                start_unix: self.now - self.buf.len() as f64 / self.rate,
                end_unix: self.now - trim as f64 / self.rate,
                rate: self.rate,
                samples: self.buf[..end].to_vec(),
            });
        }
        self.buf.clear();
    }

    fn reset(&mut self) {
        (self.active, self.voiced, self.silence) = (false, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 12_000.0;

    /// Speech-like sound: a tone whose loudness rises and falls four times a second (syllables).
    fn tone(secs: f64) -> Vec<f32> {
        (0..(secs * RATE) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                0.3 * (0.55 + 0.45 * (std::f32::consts::TAU * 4.0 * t).sin()) * (i as f32 * 0.2).sin()
            })
            .collect()
    }

    /// Hiss at about `rms`, as an open squelch gives.
    fn noise(secs: f64, rms: f32, seed: u32) -> Vec<f32> {
        let mut x = seed;
        (0..(secs * RATE) as usize)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                rms * 1.73 * ((x >> 8) as f32 / (1 << 23) as f32 - 1.0)
            })
            .collect()
    }

    fn quiet(secs: f64) -> Vec<f32> {
        vec![0.0; (secs * RATE) as usize]
    }

    /// Feeds `audio` in odd-sized blocks, as the engine does, starting at t = 1000 s.
    fn run(audio: &[f32]) -> Vec<Chunk> {
        let mut seg = Segmenter::default();
        let mut out = Vec::new();
        let mut t = 1000.0;
        for block in audio.chunks(117) {
            t += block.len() as f64 / RATE;
            seg.push(block, RATE, t, &mut out);
        }
        seg.boundary(&mut out);
        out
    }

    #[test]
    fn two_transmissions_split_by_squelch_close() {
        let audio = [quiet(1.0), tone(2.0), quiet(1.0), tone(1.5), quiet(2.0)].concat();
        let out = run(&audio);
        assert_eq!(
            out.len(),
            2,
            "{:?}",
            out.iter()
                .map(|c| (c.start_unix, c.end_unix))
                .collect::<Vec<_>>()
        );
        // Starts about PAD_S before the sound, ends about PAD_S after it.
        assert!(
            (out[0].start_unix - 1000.7).abs() < 0.05,
            "{}",
            out[0].start_unix
        );
        assert!(
            (out[0].end_unix - 1003.3).abs() < 0.05,
            "{}",
            out[0].end_unix
        );
        assert!(
            (out[1].start_unix - 1003.7).abs() < 0.05,
            "{}",
            out[1].start_unix
        );
        let len = out[1].samples.len() as f64 / RATE;
        assert!((len - (out[1].end_unix - out[1].start_unix)).abs() < 0.01);
    }

    #[test]
    fn short_pauses_stay_in_one_transmission() {
        let audio = [tone(1.0), quiet(0.4), tone(1.0), quiet(1.0)].concat();
        assert_eq!(run(&audio).len(), 1);
    }

    #[test]
    fn clicks_and_silence_give_nothing() {
        let audio = [quiet(1.0), tone(0.1), quiet(1.0), tone(0.1), quiet(1.0)].concat();
        assert!(run(&audio).is_empty());
    }

    #[test]
    fn long_speech_is_cut_at_max_length() {
        let out = run(&tone(60.0));
        assert_eq!(out.len(), 3, "{}", out.len());
        assert!(
            out.iter()
                .all(|c| c.samples.len() as f64 <= MAX_S * RATE + 1.0)
        );
    }

    #[test]
    fn an_open_squelch_on_noise_is_not_speech_but_speech_over_it_is() {
        // 30 s of hiss: at most one short piece while the floor settles.
        let out = run(&noise(30.0, 0.1, 1));
        assert!(out.len() <= 1 && out.iter().all(|c| c.end_unix - c.start_unix < 5.0), "{:?}", out.iter().map(|c| c.end_unix - c.start_unix).collect::<Vec<_>>());
        // Speech 10 s into the hiss is found, starting near where it starts.
        let mut audio = noise(30.0, 0.05, 2);
        for (a, s) in audio[(10.0 * RATE) as usize..].iter_mut().zip(tone(3.0)) {
            *a += s;
        }
        let out = run(&audio);
        let speech: Vec<_> = out.iter().filter(|c| c.start_unix > 1005.0).collect();
        assert_eq!(speech.len(), 1, "{:?}", out.iter().map(|c| (c.start_unix, c.end_unix)).collect::<Vec<_>>());
        assert!((speech[0].start_unix - 1009.7).abs() < 0.3, "{}", speech[0].start_unix);
    }

    #[test]
    fn rate_change_ends_the_transmission() {
        let mut seg = Segmenter::default();
        let mut out = Vec::new();
        seg.push(&tone(1.0), RATE, 1.0, &mut out);
        assert!(out.is_empty());
        seg.push(&tone(1.0), 48_000.0, 2.0, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].rate, RATE);
    }
}
