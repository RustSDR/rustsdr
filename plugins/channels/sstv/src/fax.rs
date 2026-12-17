//! HF radiofax (WMO / ITU-T T.4-era analogue fax): 800 Hz shift around 1900 Hz, black 1500 Hz,
//! white 2300 Hz, 120 lines per minute. A start tone (black/white alternating at 300 Hz for
//! IOC 576, 675 Hz for IOC 288) opens a chart, then phasing lines (black with a white pulse
//! over the first 5 % of the line) mark where a line begins; a 450 Hz stop tone ends it.

use crate::{BLACK, Freqs, Out, WHITE};
use sdr_dsp::tone::{ac_power, goertzel, goertzel_coef};

/// shortcut: 120 lines per minute only; add 60/90/240 LPM if a station using them matters.
pub const LINE_S: f64 = 0.5;
pub const START_576: f32 = 300.0;
pub const START_288: f32 = 675.0;
pub const STOP: f32 = 450.0;
/// White phasing pulse, as a fraction of the line.
pub const PULSE: f64 = 0.05;
/// Tone detection block (s), and how many blocks in a row make a start or stop tone.
const BLOCK_S: f64 = 0.25;
const TONE_BLOCKS: usize = 4;
/// Phasing lines folded together to find the line start.
const PHASING_LINES: usize = 16;
const MAX_ROWS: usize = 3000;

/// Pixels per line: π × IOC.
pub fn width(ioc: u32) -> usize {
    (std::f64::consts::PI * ioc as f64).round() as usize
}

fn level(f: f32) -> u8 {
    ((f - BLACK) / (WHITE - BLACK) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

enum State {
    Idle,
    /// Folding phasing lines from `from` into `profile` (one line long).
    Phasing {
        from: f64,
        profile: Vec<f32>,
        n: usize,
    },
    Image {
        next: f64,
        row: usize,
        started: bool,
    },
}

pub struct Decoder {
    rate: f64,
    block: usize,
    next_block: usize,
    /// Tone of the current run of blocks (0 = none), its length and summed block means.
    run: (f32, usize, f64),
    ioc: u32,
    offset: f32,
    state: State,
}

impl Decoder {
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            block: (BLOCK_S * rate) as usize,
            next_block: 0,
            run: (0.0, 0, 0.0),
            ioc: 576,
            offset: 0.0,
            state: State::Idle,
        }
    }

    /// The start or stop tone filling `len` samples from `at`, and their mean frequency.
    fn tone(&self, fr: &Freqs, at: usize) -> Option<(f32, f32)> {
        let x: Vec<f32> = (at..at + self.block).map(|i| fr.at(i)).collect();
        let ac = ac_power(&x);
        if ac < 1e4 {
            return None;
        }
        let mean = x.iter().sum::<f32>() / x.len() as f32;
        [START_576, STOP, START_288]
            .into_iter()
            .find(|&f| goertzel(&x, goertzel_coef(f as f64, self.rate)) / (2.0 * ac) > 0.4)
            .map(|f| (f, mean))
    }

    fn finish(&mut self, out: &mut Vec<Out>) {
        if let State::Image {
            row, started: true, ..
        } = self.state
        {
            out.push(Out::Done {
                mode: self.mode(),
                width: width(self.ioc),
                height: row,
            });
        }
        self.state = State::Idle;
    }

    fn mode(&self) -> String {
        format!("Fax IOC {}", self.ioc)
    }

    pub fn process(&mut self, fr: &Freqs, out: &mut Vec<Out>) {
        while self.next_block.max(fr.start() as usize) + self.block <= fr.end() as usize {
            let at = self.next_block.max(fr.start() as usize);
            self.next_block = at + self.block;
            let t = self.tone(fr, at);
            if t.is_none_or(|t| t.0 != self.run.0) {
                let (f, n, sum) = self.run;
                if n >= TONE_BLOCKS && f != STOP {
                    // A start tone just ended: phasing follows (skip this block, partly tone).
                    self.offset = (sum / n as f64) as f32 - 1900.0;
                    self.ioc = if f == START_576 { 576 } else { 288 };
                    let len = (LINE_S * self.rate) as usize;
                    self.state = State::Phasing {
                        from: (at + self.block) as f64,
                        profile: vec![0.0; len],
                        n: 0,
                    };
                }
                self.run = (t.map_or(0.0, |t| t.0), 0, 0.0);
            }
            if let Some((_, mean)) = t {
                self.run.1 += 1;
                self.run.2 += mean as f64;
                if self.run.1 == TONE_BLOCKS {
                    // Either tone ends the chart being received.
                    self.finish(out);
                }
            }
        }
        let line = LINE_S * self.rate;
        if let State::Phasing { from, profile, n } = &mut self.state {
            while *n < PHASING_LINES && *from + (*n + 1) as f64 * line <= fr.end() {
                let s = *from + *n as f64 * line;
                *n += 1;
                if s < fr.start() {
                    continue; // already dropped from the history (one very long block)
                }
                for (i, p) in profile.iter_mut().enumerate() {
                    *p += fr.at(s as usize + i);
                }
            }
            if *n == PHASING_LINES {
                // The pulse: the circular window of PULSE × line with the highest frequency.
                let len = profile.len();
                let pw = ((PULSE * len as f64) as usize).max(1);
                let mut sum: f32 = profile[..pw].iter().sum();
                let (mut best, mut p) = (sum, 0);
                for i in 1..len {
                    sum += profile[(i + pw - 1) % len] - profile[i - 1];
                    if sum > best {
                        (best, p) = (sum, i);
                    }
                }
                let mut next = *from + p as f64;
                while next < fr.start() {
                    next += line;
                }
                self.state = State::Image {
                    next,
                    row: 0,
                    started: false,
                };
            }
        }
        let w = width(self.ioc);
        let (offset, mode) = (self.offset, self.mode());
        let mut full = false;
        if let State::Image { next, row, started } = &mut self.state {
            while *next + line <= fr.end() {
                let px: Vec<u8> = (0..w)
                    .map(|i| {
                        level(
                            fr.mean(
                                *next + line * i as f64 / w as f64,
                                *next + line * (i + 1) as f64 / w as f64,
                            ) - offset,
                        )
                    })
                    .collect();
                *next += line;
                if !*started {
                    let pw = (PULSE * w as f64) as usize;
                    let mean = |p: &[u8]| p.iter().map(|&v| v as f32).sum::<f32>() / p.len() as f32;
                    if mean(&px[..pw]) > 160.0 && mean(&px[2 * pw..w - pw]) < 60.0 {
                        continue; // still phasing
                    }
                    *started = true;
                    out.push(Out::Started {
                        mode: mode.clone(),
                        width: w,
                        height: 0,
                    });
                }
                out.push(Out::Row {
                    kind: "fax_line",
                    row: *row,
                    width: w,
                    px,
                });
                *row += 1;
                if *row >= MAX_ROWS {
                    full = true;
                    break;
                }
            }
        }
        if full {
            self.finish(out);
        }
    }
}
