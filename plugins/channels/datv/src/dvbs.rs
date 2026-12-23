//! DVB-S (EN 300 421): QPSK carrying the DVB outer and inner coding that DVB-T also uses
//! (energy dispersal, RS(204,188), the Forney interleaver, the K = 7 code punctured to 1/2–7/8),
//! so this reuses `sdr_ch_dvbt::fec`. The receiver finds the code rate, the puncturing phase and
//! the QPSK phase by decoding a stretch under every guess and looking for sync bytes every 204.

use num_complex::Complex32;
use sdr_ch_dvbt::fec::{self, ConvEncoder, Dispersal, Forney, Outer, Viterbi};
use sdr_ch_dvbt::ofdm::CodeRate;
use sdr_dsp::sync::Costas;
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

pub const RATES: [CodeRate; 5] = [CodeRate::R12, CodeRate::R23, CodeRate::R34, CodeRate::R56, CodeRate::R78];
/// Symbols decoded under each guess while searching.
const SEARCH: usize = 12_000;

/// Transmitter: TS packets → QPSK symbols (one per output, unit power).
pub struct Tx {
    disp: Dispersal,
    forney: Forney,
    enc: ConvEncoder,
    bits: Vec<u8>,
}

impl Tx {
    pub fn new(rate: CodeRate) -> Self {
        Self { disp: Dispersal::default(), forney: Forney::new(false), enc: ConvEncoder::new(rate), bits: Vec::new() }
    }

    pub fn symbols(&mut self, n: usize, next: &mut dyn FnMut() -> [u8; fec::TS]) -> Vec<Complex32> {
        while self.bits.len() < 2 * n {
            let mut pkt = next();
            self.disp.scramble(&mut pkt);
            for (i, &b) in fec::rs_encode(&pkt).iter().enumerate() {
                if i == 0 {
                    self.forney.reset_branch();
                }
                let o = self.forney.push(b);
                (0..8).rev().for_each(|j| self.enc.push(o >> j & 1, &mut self.bits));
            }
        }
        let a = |b: u8| if b == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 };
        let out = self.bits[..2 * n].chunks(2).map(|p| Complex32::new(a(p[0]), a(p[1]))).collect();
        self.bits.drain(..2 * n);
        out
    }
}

/// How the stream was found: turned a quarter turn, bits inverted (a half turn), code rate.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Guess {
    quarter: bool,
    invert: bool,
    rate: CodeRate,
}

fn period_bits(rate: CodeRate) -> usize {
    rate.pattern().iter().map(|&(x, y)| x as usize + y as usize).sum()
}

/// Soft bits (> 0 for 0) of a symbol, turned a quarter turn if asked.
fn soft(z: Complex32, quarter: bool, out: &mut Vec<f32>) {
    let z = if quarter { z * Complex32::new(0.0, 1.0) } else { z };
    out.extend([z.re, z.im]);
}

/// The guess and how many soft bits to skip, if a stretch of soft bits decodes to sync bytes
/// every 204 under it. A half turn decodes to inverted bits (both generators have odd weight),
/// so only two turns are tried and the polarity of the sync bytes tells the other two.
fn search(sym: &[Complex32], rates: &[CodeRate]) -> Option<(Guess, usize)> {
    let byte = |bits: &[u8], i: usize| bits[i..i + 8].iter().fold(0u8, |a, &b| a << 1 | b);
    let period = 8 * fec::RS_N;
    for quarter in [false, true] {
        let mut s = Vec::with_capacity(2 * sym.len());
        sym.iter().for_each(|&z| soft(z, quarter, &mut s));
        for &rate in rates {
            for skip in 0..period_bits(rate) {
                let mut bits = Vec::new();
                Viterbi::new(rate).push(&s[skip..], &mut bits);
                let n = (bits.len().saturating_sub(period + 8)) / period;
                if n < 5 {
                    continue;
                }
                for off in 0..period {
                    let hits: Vec<u8> = (0..n).map(|k| byte(&bits, off + k * period)).collect();
                    let (pos, neg) = (hits.iter().filter(|&&b| b == 0x47).count(), hits.iter().filter(|&&b| b == 0xB8).count());
                    // Most sync bytes in place (the first ones may fall before the loops settled).
                    if 4 * (pos + neg) >= 3 * n {
                        return Some((Guess { quarter, invert: neg > pos, rate }, skip));
                    }
                }
            }
        }
    }
    None
}

/// Symbol-rate FLL: the fourth power strips the QPSK data, so its turn per symbol over a block
/// is four times the carrier offset (±1/8 of the symbol rate).
#[derive(Default)]
struct Fll {
    freq: f32,
    phase: f32,
    prev: Complex32,
    acc: Complex32,
    n: usize,
}

impl Fll {
    fn process(&mut self, z: &mut [Complex32]) {
        for s in z {
            *s *= Complex32::from_polar(1.0, -self.phase);
            self.phase = (self.phase + self.freq) % TAU;
            let w = s.powi(4);
            self.acc += w * self.prev.conj();
            self.prev = w;
            self.n += 1;
            if self.n == 256 {
                self.freq += 0.5 * self.acc.arg() / 4.0;
                (self.acc, self.n) = (Complex32::default(), 0);
            }
        }
    }
}

pub struct Rx {
    fll: Fll,
    costas: Costas,
    rates: Vec<CodeRate>,
    /// Symbols kept while searching.
    hold: Vec<Complex32>,
    guess: Option<Guess>,
    vit: Viterbi,
    outer: Outer,
    /// Symbols since the last good packet, and to wait before the next search.
    since_good: usize,
    pause: usize,
    soft: Vec<f32>,
    mer: (f32, f32, f32),
    pub symbol_rate: f64,
}

impl Rx {
    /// `rate`: the code rate if known (else all five are tried).
    pub fn new(symbol_rate: f64, rate: Option<CodeRate>) -> Self {
        Self {
            fll: Fll::default(),
            costas: Costas::new(4, TAU / 200.0),
            rates: rate.map_or(RATES.to_vec(), |r| vec![r]),
            hold: Vec::new(),
            guess: None,
            vit: Viterbi::new(CodeRate::R12),
            outer: Outer::default(),
            since_good: 0,
            // Let the carrier loops settle before the first search.
            pause: SEARCH / 4,
            soft: Vec::new(),
            mer: (0.0, 0.0, 0.0),
            symbol_rate,
        }
    }

    pub fn code_rate(&self) -> Option<&'static str> {
        self.guess.map(|g| g.rate.name())
    }

    pub fn locked(&self) -> bool {
        self.guess.is_some() && self.outer.locked
    }

    /// (packets, damaged packets).
    pub fn counts(&self) -> (u64, u64) {
        (self.outer.packets, self.outer.errors)
    }

    /// The carrier offset it follows, radians per symbol.
    pub fn freq(&self) -> f32 {
        self.fll.freq + self.costas.freq()
    }

    /// Modulation error ratio from the spread of the decided QPSK points.
    pub fn mer_db(&self) -> Option<f32> {
        (self.mer.2 > 0.0).then(|| 10.0 * (self.mer.0 * self.mer.0 / self.mer.2).log10())
    }

    /// Whether a search is due (the caller can skip feeding while it is not and nothing is locked).
    pub fn searching(&self) -> bool {
        self.guess.is_none()
    }

    /// Symbols at one per symbol, any phase → TS packets.
    pub fn push(&mut self, sym: &[Complex32], out: &mut dyn FnMut(&[u8; fec::TS], bool)) {
        let mut z = sym.to_vec();
        self.fll.process(&mut z);
        self.costas.process(&mut z);
        for s in &z {
            let a = (s.re.abs() + s.im.abs()) * 0.5;
            self.mer.0 += (a - self.mer.0) * 1e-3;
            let e = (s.re.abs() - self.mer.0).powi(2) + (s.im.abs() - self.mer.0).powi(2);
            self.mer.2 += (e * 0.5 - self.mer.2) * 1e-3;
        }
        let Some(g) = self.guess else {
            let skip = self.pause.min(z.len());
            self.pause -= skip;
            self.hold.extend_from_slice(&z[skip..]);
            if self.hold.len() < SEARCH {
                return;
            }
            let hold = std::mem::take(&mut self.hold);
            match search(&hold, &self.rates) {
                Some((g, skip)) => {
                    (self.guess, self.vit, self.outer, self.since_good) = (Some(g), Viterbi::new(g.rate), Outer::default(), 0);
                    self.soft.clear();
                    hold.iter().for_each(|&s| soft(s, g.quarter, &mut self.soft));
                    self.soft.drain(..skip);
                    self.decode(g, out);
                }
                // A search costs about as much as decoding a second of 333k symbols: at most one a
                // second.
                None => self.pause = SEARCH.max(self.symbol_rate as usize),
            }
            return;
        };
        self.soft.clear();
        z.iter().for_each(|&s| soft(s, g.quarter, &mut self.soft));
        self.since_good += z.len();
        self.decode(g, out);
        // Lost: no good packet for two search windows (or a second of signal) → search again.
        if self.since_good > (2 * SEARCH).max(self.symbol_rate as usize) {
            self.guess = None;
            self.outer.locked = false;
        }
    }

    fn decode(&mut self, g: Guess, out: &mut dyn FnMut(&[u8; fec::TS], bool)) {
        let start = self.outer.bits.len();
        self.vit.push(&self.soft, &mut self.outer.bits);
        if g.invert {
            self.outer.bits[start..].iter_mut().for_each(|b| *b ^= 1);
        }
        let since = &mut self.since_good;
        self.outer.push(&mut |p, ok| {
            if ok {
                *since = 0;
            }
            out(p, ok)
        });
    }
}
