//! PSK31, PSK63 and PSK125 (BPSK with varicode) and QPSK31 and QPSK63, receive only. Every PSK
//! signal within ±3 kHz of the channel is decoded at once, each on its own line: emits `psk` {ch,
//! freq_hz, mode ("BPSK31", "QPSK63", ...), text, quality} with each new piece of text of channel
//! `ch`.
//!
//! Finding the carriers: squaring BPSK removes the ±1 modulation, so the spectrum of x² has a line
//! at twice each carrier. Per carrier, one demodulator for each speed runs. A phase reversal makes
//! the amplitude dip between two symbols, so the envelope repeats at the symbol rate in use, and
//! that speed's text is shown. Symbol timing comes from the same dips. Bits are differential: a
//! reversal is 0, none is 1. Characters are varicode, separated by "00". The phase error left
//! after each decision tunes the carrier (AFC) and, averaged, is the quality that squelches noise.
//!
//! QPSK sends each varicode bit through a rate 1/2, K=5 convolutional code; the two code bits pick
//! one of four phase steps (0, 90, 180, 270 degrees). A Viterbi decoder with soft metrics from the
//! phase step turns them back into bits. A carrier is QPSK while many of its steps are near 90 or
//! 270 degrees, which BPSK never sends; both send the same reversals before the text and the same
//! steady carrier after it, so the carrier is found the same way.
//!
//! The varicode table is ported from fldigi `src/psk/pskvaricode.cxx` (GPL-3.0-or-later,
//! © Dave Freese W1HKJ); the AFC step, the "00" character split, the QPSK code polynomials and the
//! mapping of code bits to phase steps follow fldigi `src/psk/psk.cxx` and `src/filters/viterbi.cxx`.

use num_complex::{Complex32, Complex64};
use sdr_core::{PluginEvent, Result};
use sdr_dsp::{Decimator, Fir, PowerAverager, hann};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::f64::consts::TAU;

pub const BAUDS: [f64; 3] = [31.25, 62.5, 125.0];
/// The speeds (indices into [`BAUDS`]) also sent as QPSK.
const QPSK_BAUDS: usize = 2;
/// QPSK convolutional code: constraint length 5, the two generator polynomials (fldigi).
const POLY: [u32; 2] = [0x17, 0x19];
/// Bits the Viterbi decoder waits before it decides one (about six constraint lengths).
const DELAY: u32 = 32;
/// A symbol sum's share of each neighbour: a one-symbol sum over raised-cosine steps that last a
/// whole symbol gets (1/4 - 1/2π) of each neighbour against (1/2 + 1/π) of its own.
const ISI: f64 = 0.111;
/// Carriers are searched within ± this many Hz of the channel centre.
const RANGE: f64 = 3_000.0;
/// x² of ±3 kHz spans ±6 kHz: 12 kHz keeps it from folding over.
const RATE: f64 = 12_000.0;
const MAX_CHANNELS: usize = 24;
/// Mean cos(2 × phase error) a demodulator needs before its characters count.
const SQUELCH: f32 = 0.5;
/// Envelope line at the symbol rate relative to the mean envelope that marks the speed in use.
const DIPS: f64 = 0.03;
/// A channel goes after this many seconds without a good signal.
const LINGER_S: f64 = 8.0;

/// PSK31 varicode, ASCII 0–127 (fldigi `pskvaricode.cxx`).
#[rustfmt::skip]
const VARICODE: [u16; 128] = [
    0b1010101011, 0b1011011011, 0b1011101101, 0b1101110111, 0b1011101011, 0b1101011111, 0b1011101111, 0b1011111101,
    0b1011111111, 0b11101111, 0b11101, 0b1101101111, 0b1011011101, 0b11111, 0b1101110101, 0b1110101011,
    0b1011110111, 0b1011110101, 0b1110101101, 0b1110101111, 0b1101011011, 0b1101101011, 0b1101101101, 0b1101010111,
    0b1101111011, 0b1101111101, 0b1110110111, 0b1101010101, 0b1101011101, 0b1110111011, 0b1011111011, 0b1101111111,
    0b1, 0b111111111, 0b101011111, 0b111110101, 0b111011011, 0b1011010101, 0b1010111011, 0b101111111,
    0b11111011, 0b11110111, 0b101101111, 0b111011111, 0b1110101, 0b110101, 0b1010111, 0b110101111,
    0b10110111, 0b10111101, 0b11101101, 0b11111111, 0b101110111, 0b101011011, 0b101101011, 0b110101101,
    0b110101011, 0b110110111, 0b11110101, 0b110111101, 0b111101101, 0b1010101, 0b111010111, 0b1010101111,
    0b1010111101, 0b1111101, 0b11101011, 0b10101101, 0b10110101, 0b1110111, 0b11011011, 0b11111101,
    0b101010101, 0b1111111, 0b111111101, 0b101111101, 0b11010111, 0b10111011, 0b11011101, 0b10101011,
    0b11010101, 0b111011101, 0b10101111, 0b1101111, 0b1101101, 0b101010111, 0b110110101, 0b101011101,
    0b101110101, 0b101111011, 0b1010101101, 0b111110111, 0b111101111, 0b111111011, 0b1010111111, 0b101101101,
    0b1011011111, 0b1011, 0b1011111, 0b101111, 0b101101, 0b11, 0b111101, 0b1011011,
    0b101011, 0b1101, 0b111101011, 0b10111111, 0b11011, 0b111011, 0b1111, 0b111,
    0b111111, 0b110111111, 0b10101, 0b10111, 0b101, 0b110111, 0b1111011, 0b1101011,
    0b11011111, 0b1011101, 0b111010101, 0b1010110111, 0b110111011, 0b1010110101, 0b1011010111, 0b1110110101,
];

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(PskPlugin);
}

struct PskPlugin;

impl RxChannelPlugin for PskPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "psk",
            name: "PSK31",
            min_sample_rate: RATE,
        }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Psk::new(input_rate)))
    }
}

/// Viterbi decoder for the QPSK code: 16 states, survivor paths as bit histories.
struct Viterbi {
    metric: [f64; 16],
    paths: [u64; 16],
    /// Whether each symbol was clean, delayed with the bits.
    clean: u64,
    n: u32,
}

/// The two code bits (as the phase step number 0..3) for the last five input bits, newest lowest.
fn code(reg: u32) -> usize {
    ((POLY[0] & reg).count_ones() & 1 | ((POLY[1] & reg).count_ones() & 1) << 1) as usize
}

impl Viterbi {
    fn new() -> Self {
        Self {
            metric: [0.0; 16],
            paths: [0; 16],
            clean: 0,
            n: 0,
        }
    }

    /// One symbol's metric per step number; the bit decided [`DELAY`] bits ago and whether its
    /// symbol was clean.
    fn push(&mut self, m: [f64; 4], clean: bool) -> Option<(bool, bool)> {
        let (mut metric, mut paths) = ([f64::NEG_INFINITY; 16], [0u64; 16]);
        for s in 0..16u32 {
            for b in 0..2 {
                let reg = s << 1 | b;
                let v = self.metric[s as usize] + m[code(reg)];
                let next = (reg & 15) as usize;
                if v > metric[next] {
                    metric[next] = v;
                    paths[next] = self.paths[s as usize] << 1 | b as u64;
                }
            }
        }
        let best = (0..16)
            .max_by(|&a, &b| metric[a].total_cmp(&metric[b]))
            .unwrap_or(0);
        let top = metric[best];
        self.metric = metric.map(|v| v - top);
        self.paths = paths;
        self.clean = self.clean << 1 | clean as u64;
        self.n += 1;
        (self.n > DELAY).then(|| (paths[best] >> DELAY & 1 == 1, self.clean >> DELAY & 1 == 1))
    }
}

/// One speed's demodulator on one carrier.
struct Demod {
    baud: f64,
    /// QPSK: the Viterbi decoder; None for BPSK.
    vit: Option<Viterbi>,
    /// Share of recent phase steps near 90 or 270 degrees.
    quad: f32,
    /// QPSK: the last two symbol sums, for the neighbour correction.
    pend: [Complex64; 2],
    rate: f64,
    freq: f64,
    /// The carrier as measured from the spectrum: the AFC stays within an eighth of the symbol
    /// rate of it, well inside its pull-in range (a quarter), even on noise.
    centre: f64,
    nco: f64,
    /// One symbol of mixed-down samples and their sum: the matched filter.
    hist: VecDeque<Complex64>,
    sum: Complex64,
    /// Symbol clock (0..1), the envelope's line at the symbol rate and the mean envelope.
    clk: f64,
    env: Complex64,
    mean: f64,
    last: f64,
    prev: Complex64,
    q: f32,
    /// Symbols so far: the AFC waits for the timing to settle.
    n: u32,
    /// Mean symbol power, and whether every symbol of the character so far was clean (quality
    /// above the squelch, no sudden drop in power): no junk as a signal starts or stops.
    amp: f64,
    clean: bool,
    sr: u32,
    text: String,
}

impl Demod {
    fn new(baud: f64, rate: f64, freq: f64, qpsk: bool) -> Self {
        let len = (rate / baud).round() as usize;
        Self {
            baud,
            vit: qpsk.then(Viterbi::new),
            quad: 0.0,
            pend: [Complex64::default(); 2],
            rate,
            freq,
            centre: freq,
            nco: 0.0,
            hist: VecDeque::from(vec![Complex64::default(); len]),
            sum: Complex64::default(),
            clk: 0.0,
            env: Complex64::default(),
            mean: 0.0,
            last: 0.0,
            prev: Complex64::default(),
            q: 0.0,
            n: 0,
            amp: 0.0,
            clean: false,
            sr: 0,
            text: String::new(),
        }
    }

    fn push(&mut self, x: Complex32) {
        let y = Complex64::new(x.re as f64, x.im as f64) * Complex64::cis(-self.nco);
        self.nco = (self.nco + TAU * self.freq / self.rate) % TAU;
        let old = self.hist.pop_front().unwrap_or_default();
        self.hist.push_back(y);
        self.sum += y - old;
        let e = self.sum.norm_sqr();
        // About 16 symbols: steady timing through runs of 1s (no dips).
        let a = self.baud / self.rate / 16.0;
        self.env += (e * Complex64::cis(-TAU * self.clk) - self.env) * a;
        self.mean += (e - self.mean) * a;
        self.clk = (self.clk + self.baud / self.rate) % 1.0;
        // The envelope peaks where the window holds one whole symbol: take the symbol there.
        let peak = -self.env.arg() / TAU;
        let d = (self.clk - peak).rem_euclid(1.0);
        if d < self.last {
            if self.vit.is_some() {
                // Each sum holds a ninth of either neighbour (the pulse spans two symbols), which
                // turns quarter steps by up to 25 degrees: take it off, one symbol late.
                let z = self.pend[1] - (self.pend[0] + self.sum) * ISI;
                self.pend = [self.pend[1], self.sum];
                self.symbol(z);
            } else {
                self.symbol(self.sum);
            }
        }
        self.last = d;
    }

    fn symbol(&mut self, z: Complex64) {
        let d = z * self.prev.conj();
        self.prev = z;
        // BPSK steps are 0 or 180 degrees, QPSK steps multiples of 90: the step to the power of
        // 2 or 4 is then 1, and its angle is the phase error.
        let m = if self.vit.is_some() { 4 } else { 2 };
        let dd = d.powi(m);
        let err = dd.arg() / m as f64;
        self.q += ((dd.re / dd.norm().max(1e-30)) as f32 - self.q) * 0.1;
        let quad = d.im.abs() > d.re.abs();
        self.quad += (quad as u8 as f32 - self.quad) * 0.05;
        self.n += 1;
        let p = z.norm_sqr();
        let clean = self.q >= SQUELCH && p > 0.2 * self.amp && (self.vit.is_some() || !quad);
        let amp = self.amp.max(1e-30);
        self.amp += (p - self.amp) * 0.05;
        if self.n > 32 {
            // fldigi `phaseafc`: a share of the residual rotation per symbol, in Hz.
            let f = self.freq + err * self.baud / TAU / 8.0;
            self.freq = f.clamp(self.centre - self.baud / 8.0, self.centre + self.baud / 8.0);
        }
        match &mut self.vit {
            None => self.bit(d.re > 0.0, clean),
            // Step number k turns the phase by 180 - 90 k degrees (fldigi's mapping).
            Some(v) => {
                let s = d / amp;
                if let Some((b, clean)) = v.push([-s.re, s.im, s.re, -s.im], clean) {
                    self.bit(b, clean);
                }
            }
        }
    }

    /// One varicode bit: characters end at "00".
    fn bit(&mut self, b: bool, clean: bool) {
        self.clean &= clean;
        self.sr = (self.sr << 1 | b as u32) & 0xffff;
        if self.sr & 3 == 0 {
            let code = self.sr >> 2;
            if code != 0
                && self.clean
                && let Some(c) = VARICODE.iter().position(|&v| v as u32 == code)
                // Printable text and line breaks; other control characters are dropped.
                && (c == 10 || (32..127).contains(&c))
            {
                self.text.push(c as u8 as char);
            }
            self.sr = 0;
            self.clean = true;
        }
    }

    fn good(&self) -> bool {
        self.q >= SQUELCH
    }
}

/// One carrier: a demodulator per speed (BPSK for each of [`BAUDS`], then QPSK for the first
/// [`QPSK_BAUDS`]) and the speed in use.
struct Chan {
    id: u32,
    demods: Vec<Demod>,
    /// Index into [`BAUDS`] of the speed in use, and whether it is QPSK (None: not known yet).
    active: Option<usize>,
    qpsk: Option<bool>,
    /// The envelope of the fastest speed's filter, which passes every speed, has a line at the
    /// symbol rate in use (where its dips repeat) and none at the others: per speed, its phase
    /// step, phase and averaged line, and the mean envelope.
    step: Vec<f64>,
    phase: Vec<f64>,
    lines: Vec<Complex64>,
    mean: f64,
    /// Seconds processed and since the last good signal.
    age: f64,
    quiet: f64,
}

impl Chan {
    fn centre(&self) -> f64 {
        self.demods[0].centre
    }

    fn process(&mut self, x: &[Complex32], rate: f64) {
        let a = 1.0 / (2.0 * rate);
        for &s in x {
            self.demods.iter_mut().for_each(|d| d.push(s));
            let e = self.demods[BAUDS.len() - 1].sum.norm_sqr();
            self.mean += (e - self.mean) * a;
            for ((l, p), st) in self.lines.iter_mut().zip(&mut self.phase).zip(&self.step) {
                *l += (e * Complex64::cis(-*p) - *l) * a;
                *p = (*p + st) % TAU;
            }
        }
        let dt = x.len() as f64 / rate;
        self.age += dt;
        self.quiet += dt;
        if self.demods.iter().any(Demod::good) {
            self.quiet = 0.0;
        }
        // The slower speeds settle in about a second; before that the faster ones look good too.
        let dips = |i: usize| self.lines[i].norm() / self.mean.max(1e-30);
        let good = |i: usize| {
            self.demods[i].good() || (i < QPSK_BAUDS && self.demods[BAUDS.len() + i].good())
        };
        if self.age > 1.5
            && let Some(i) = (0..BAUDS.len())
                .filter(|&i| good(i) && dips(i) > DIPS)
                .max_by(|&a, &b| dips(a).total_cmp(&dips(b)))
            && self.active.is_none_or(|a| dips(i) > 1.5 * dips(a))
        {
            self.active = Some(i);
        }
        // A carrier is BPSK once BPSK reads clean text with few quarter steps, and QPSK once many
        // steps are quarter turns and only QPSK reads them well. It stays what it was found to be
        // (once a signal ends, noise and neighbours can look like either).
        if let Some(a) = self
            .active
            .filter(|&a| a < QPSK_BAUDS && self.qpsk.is_none())
        {
            let b = &self.demods[a];
            if b.quad < 0.1 && !b.text.is_empty() {
                self.qpsk = Some(false);
            } else if b.quad > 0.25 && self.demods[BAUDS.len() + a].q > 0.7 && !b.good() {
                self.qpsk = Some(true);
            } else if b.good() {
                // The reversals before the text: what QPSK read so far is start-up noise, and its
                // text comes only a Viterbi delay after BPSK has stopped reading well.
                self.demods[BAUDS.len() + a].text.clear();
            }
        }
    }

    /// New text of the speed in use, as an event.
    fn take(&mut self) -> Option<Value> {
        // The others keep their recent text, in case they turn out to be the speed in use.
        for d in &mut self.demods {
            if d.text.len() > 300 {
                d.text.drain(..d.text.len() - 300);
            }
        }
        let a = self.active?;
        // The other modulation at this speed reads the same signal as garbage.
        let (a, other) = match (a < QPSK_BAUDS, self.qpsk) {
            (true, Some(true)) => (BAUDS.len() + a, Some(a)),
            (true, Some(false)) => (a, Some(BAUDS.len() + a)),
            (true, None) => return None,
            _ => (a, None),
        };
        if let Some(o) = other {
            self.demods[o].text.clear();
        }
        let text = std::mem::take(&mut self.demods[a].text);
        let d = &self.demods[a];
        (!text.is_empty()).then(|| {
            json!({
                "ch": self.id,
                "freq_hz": (d.freq * 10.0).round() / 10.0,
                "mode": format!("{}PSK{}", if d.vit.is_some() { "Q" } else { "B" }, d.baud.round()),
                "text": text,
                "quality": (d.q.clamp(0.0, 1.0) * 100.0).round(),
            })
        })
    }
}

struct Psk {
    dec: Decimator,
    rate: f64,
    buf: Vec<Complex32>,
    /// The last two seconds, decoded by a carrier as soon as it is found.
    hist: VecDeque<Complex32>,
    /// Spectra of x² and of x, averaged, after a low-pass to ±3 kHz: squared noise from outside
    /// would bury weak lines.
    fir: Fir,
    avg: [PowerAverager; 2],
    block: Vec<Complex32>,
    blocks: usize,
    every: usize,
    spec: [Vec<f32>; 2],
    /// Lines of the last pass: a new carrier must show in two passes in a row (one alone can
    /// be a signal switching on within the FFT block).
    lines: Vec<f64>,
    chans: Vec<Chan>,
    next_id: u32,
}

impl Psk {
    fn new(input_rate: f64) -> Self {
        let factor = ((input_rate / RATE).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let n = ((rate / 3.0) as usize).next_power_of_two();
        Self {
            dec: Decimator::new(factor),
            rate,
            buf: Vec::new(),
            hist: VecDeque::new(),
            fir: Fir::lowpass(63, (RANGE + 200.0) / rate),
            avg: [PowerAverager::new(&hann(n)), PowerAverager::new(&hann(n))],
            block: Vec::with_capacity(n),
            blocks: 0,
            every: (rate / n as f64 / 2.0).round().max(1.0) as usize,
            spec: [Vec::new(), Vec::new()],
            lines: Vec::new(),
            chans: Vec::new(),
            next_id: 0,
        }
    }

    /// Carrier frequencies, strongest first, from the lines in the spectrum of x², and whether x
    /// itself has power there (a line between two signals or an idle carrier's has none).
    fn carriers(&mut self) -> Vec<(f64, bool)> {
        for (avg, spec) in self.avg.iter_mut().zip(&mut self.spec) {
            let p = avg.take_mean();
            if spec.len() != p.len() {
                *spec = p;
            } else {
                spec.iter_mut()
                    .zip(p)
                    .for_each(|(s, p)| *s = 0.75 * *s + 0.25 * p);
            }
        }
        let [s, plain] = &self.spec;
        let n = s.len() as isize;
        let hz = self.rate / n as f64;
        let bin = |f: f64| ((f / hz).round() as isize + n / 2).clamp(2, n - 3);
        let floor = |s: &[f32], f: f64| {
            let mut v = s[bin(-f) as usize..bin(f) as usize].to_vec();
            v.sort_by(f32::total_cmp);
            v[v.len() / 2].max(1e-30)
        };
        let (fl, fl_plain) = (floor(s, 2.0 * RANGE), floor(plain, RANGE));
        let w = (16.0 / hz).ceil() as isize;
        let has_power = |i: isize| {
            let c = (i - n / 2) / 2 + n / 2;
            (c - w..=c + w)
                .map(|k| plain[k.clamp(0, n - 1) as usize])
                .sum::<f32>()
                > 6.0 * fl_plain * (2 * w + 1) as f32
        };
        let (lo, hi) = (bin(-2.0 * RANGE), bin(2.0 * RANGE));
        let mut peaks: Vec<(f32, f64, bool)> = (lo..hi)
            .filter(|&i| {
                let v = s[i as usize];
                // A line, not the top of a strong signal's broad x² spectrum.
                let mut near: Vec<f32> = (i - 64..=i + 64)
                    .map(|k| s[k.clamp(0, n - 1) as usize])
                    .collect();
                near.sort_by(f32::total_cmp);
                v > 6.0 * fl
                    && v > 8.0 * near[near.len() / 2]
                    && (i - 2..=i + 2).all(|k| k == i || s[k as usize] < v)
            })
            .map(|i| {
                let (a, b, c) = (s[i as usize - 1], s[i as usize], s[i as usize + 1]);
                let d = (a - c) / (2.0 * (a - 2.0 * b + c)).min(-1e-30);
                let f2 = (i - n / 2) as f64 * hz + (d as f64).clamp(-0.5, 0.5) * hz;
                (b, f2 / 2.0, has_power(i))
            })
            .collect();
        peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
        peaks.into_iter().map(|p| (p.1, p.2)).collect()
    }
}

impl RxChannel for Psk {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.buf.clear();
        self.dec.process(iq, &mut self.buf);
        for c in &mut self.chans {
            c.process(&self.buf, self.rate);
        }
        self.hist.extend(&self.buf);
        let keep = (2.0 * self.rate) as usize;
        if self.hist.len() > keep {
            self.hist.drain(..self.hist.len() - keep);
        }
        for i in 0..self.buf.len() {
            self.block.push(self.buf[i]);
            if self.block.len() < self.avg[0].size() {
                continue;
            }
            self.fir.process(&mut self.block);
            self.avg[1].add(&self.block);
            self.block.iter_mut().for_each(|x| *x *= *x);
            self.avg[0].add(&self.block);
            self.block.clear();
            self.blocks += 1;
            if self.blocks < self.every {
                continue;
            }
            self.blocks = 0;
            let mut seen: Vec<f64> = Vec::new();
            let found = self.carriers();
            let before = std::mem::replace(&mut self.lines, found.iter().map(|l| l.0).collect());
            for (f, power) in found {
                // Strongest first: a weaker line half a symbol rate away from a stronger one is
                // its sideband (x² has lines at the carrier ± the symbol rate).
                let near = |g: f64| {
                    let d = (g - f).abs();
                    d < 30.0 || BAUDS.iter().any(|b| (d - b / 2.0).abs() < 3.0)
                };
                if seen.iter().any(|&g| near(g)) {
                    continue;
                }
                seen.push(f);
                // A known carrier: put its demodulators that are not locked back on the measured
                // frequency, which the AFC can lose while the timing settles. (QPSK text leaves no
                // clean line in x², so a locked demodulator keeps its own.)
                if let Some(c) = self
                    .chans
                    .iter_mut()
                    .find(|c| (c.centre() - f).abs() < 30.0)
                {
                    c.demods
                        .iter_mut()
                        .filter(|d| !d.good())
                        .for_each(|d| (d.freq, d.centre) = (f, f));
                    continue;
                }
                if !power
                    || !before.iter().any(|&g| (g - f).abs() < 3.0)
                    || self.chans.len() >= MAX_CHANNELS
                    || self.chans.iter().any(|c| near(c.centre()))
                {
                    continue;
                }
                let mut c = Chan {
                    id: self.next_id,
                    demods: BAUDS
                        .iter()
                        .map(|&b| Demod::new(b, self.rate, f, false))
                        .chain(
                            BAUDS[..QPSK_BAUDS]
                                .iter()
                                .map(|&b| Demod::new(b, self.rate, f, true)),
                        )
                        .collect(),
                    active: None,
                    qpsk: None,
                    step: BAUDS.iter().map(|b| TAU * b / self.rate).collect(),
                    phase: vec![0.0; BAUDS.len()],
                    lines: vec![Complex64::default(); BAUDS.len()],
                    mean: 0.0,
                    age: 0.0,
                    quiet: 0.0,
                };
                self.next_id += 1;
                let (a, b) = self.hist.as_slices();
                c.process(a, self.rate);
                c.process(b, self.rate);
                self.chans.push(c);
            }
        }
        // Gone quiet, or within the bandwidth of an older carrier whose speed is known: it would
        // only decode that signal a second time.
        let baud = |c: &Chan| c.active.map_or(0.0, |a| BAUDS[a]);
        let keep: Vec<bool> = (0..self.chans.len())
            .map(|i| {
                let c = &self.chans[i];
                c.quiet < LINGER_S
                    && !self.chans[..i].iter().any(|o| {
                        o.quiet < LINGER_S
                            && o.active.is_some()
                            && (o.centre() - c.centre()).abs() < baud(o).max(baud(c))
                    })
            })
            .collect();
        let mut keep = keep.into_iter();
        self.chans.retain(|_| keep.next().unwrap_or(true));
        for c in &mut self.chans {
            if let Some(payload) = c.take() {
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "psk".into(),
                    payload,
                });
            }
        }
    }

    fn settings(&self) -> Value {
        Value::Null
    }

    fn set_settings(&mut self, _settings: Value) -> Result<()> {
        Ok(())
    }
}

/// Test signals: varicode bits and the BPSK amplitude or QPSK baseband a PSK31 transmitter sends.
pub mod synth {
    use super::{VARICODE, code};
    use num_complex::Complex32;

    /// About a second of reversals (the idle a transmitter starts with), the text, then steady
    /// carrier for as long.
    pub fn bits(text: &str, baud: f64) -> Vec<bool> {
        let idle = (baud + 0.5) as usize;
        let mut b = vec![false; idle];
        for c in text.bytes().filter(|c| c.is_ascii()) {
            let v = VARICODE[c as usize];
            let n = 16 - v.leading_zeros();
            b.extend((0..n).rev().map(|i| v >> i & 1 == 1));
            b.extend([false, false]);
        }
        b.extend(vec![true; idle]);
        b
    }

    /// QPSK baseband at `rate`: the bits through the convolutional code, each pair of code bits a
    /// phase step, each step a raised-cosine blend from the last symbol to the next.
    pub fn qpsk(text: &str, baud: f64, rate: f64) -> Vec<Complex32> {
        let mut reg = 0u32;
        let mut ph = Complex32::new(1.0, 0.0);
        let len = rate / baud;
        let mut out = Vec::new();
        for b in bits(text, baud) {
            reg = (reg << 1 | b as u32) & 31;
            let step = [
                Complex32::new(-1.0, 0.0),
                Complex32::new(0.0, 1.0),
                Complex32::new(1.0, 0.0),
                Complex32::new(0.0, -1.0),
            ];
            let next = ph * step[code(reg)];
            let (t0, t1) = (
                (out.len() as f64),
                ((out.len() as f64 / len).round() + 1.0) * len,
            );
            out.extend((t0 as usize..t1 as usize).map(|n| {
                let w = 0.5 + 0.5 * (std::f64::consts::PI * (n as f64 - t0) / (t1 - t0)).cos();
                ph * w as f32 + next * (1.0 - w) as f32
            }));
            ph = next;
        }
        out
    }

    /// The real baseband amplitude (±1, cosine-shaped through each reversal) at `rate`.
    pub fn bpsk(text: &str, baud: f64, rate: f64) -> Vec<f32> {
        let bits = bits(text, baud);
        let len = rate / baud;
        let mut sign = 1.0f32;
        (0..(bits.len() as f64 * len) as usize)
            .map(|n| {
                let t = n as f64 / len;
                let k = t as usize;
                let frac = t - k as f64;
                let rev = !bits[k];
                let a = if rev {
                    sign * (std::f64::consts::PI * frac).cos() as f32
                } else {
                    sign
                };
                if rev && (n + 1) as f64 / len >= (k + 1) as f64 {
                    sign = -sign;
                }
                a
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(audio Hz, baud, text)` signals at `rate` with Gaussian-ish noise of std ≈ 0.577 × `noise`
    /// per component (each signal amplitude 1), run through the plugin in 10 ms chunks.
    fn decode(signals: &[(f64, f64, &str)], noise: f32, rate: f64, pad_s: f64) -> Vec<Value> {
        let tracks: Vec<(f64, Vec<Complex32>)> = signals
            .iter()
            .map(|s| {
                (
                    s.0,
                    synth::bpsk(s.2, s.1, rate)
                        .into_iter()
                        .map(|a| Complex32::new(a, 0.0))
                        .collect(),
                )
            })
            .collect();
        decode_iq(&tracks, noise, rate, pad_s)
    }

    /// Like [`decode`], for baseband tracks at their audio frequencies.
    fn decode_iq(
        tracks: &[(f64, Vec<Complex32>)],
        noise: f32,
        rate: f64,
        pad_s: f64,
    ) -> Vec<Value> {
        let mut x = 0x1234_5678u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let pad = (pad_s * rate) as usize;
        let len = tracks.iter().map(|t| t.1.len()).max().unwrap_or(0) + 2 * pad;
        let iq: Vec<Complex32> = (0..len)
            .map(|n| {
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                let mut s = Complex32::new(g(), g());
                for (f, t) in tracks {
                    if let Some(a) = n.checked_sub(pad).and_then(|i| t.get(i)) {
                        s += *a
                            * Complex32::from_polar(1.0, (TAU * f * n as f64 / rate + 1.0) as f32);
                    }
                }
                s
            })
            .collect();
        let mut ch = PskPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks((rate / 100.0) as usize) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    /// Text per channel id, with the mode and last frequency.
    fn lines(ev: &[Value]) -> Vec<(String, f64, String)> {
        let mut m = std::collections::BTreeMap::<u64, (String, f64, String)>::new();
        for e in ev {
            let l = m.entry(e["ch"].as_u64().unwrap()).or_default();
            l.0 = e["mode"].as_str().unwrap().into();
            l.1 = e["freq_hz"].as_f64().unwrap();
            l.2 += e["text"].as_str().unwrap();
        }
        m.into_values().collect()
    }

    const TEXT: &str = "CQ CQ CQ de OZ1RST OZ1RST pse k\nTNX fer QSO, 599 in JO65 = 73 ";

    #[test]
    fn varicode_is_prefix_free_of_00() {
        for v in VARICODE {
            let bits = 16 - v.leading_zeros();
            assert!(v & 1 == 1 && v >> (bits - 1) == 1, "{v:b}");
            assert!((0..bits - 1).all(|i| v >> i & 3 != 0), "{v:b}");
        }
    }

    #[test]
    fn decodes_each_speed_with_noise_and_offset() {
        // SNR in 3 kHz: about +18 dB, and -4 dB for PSK31 alone.
        for (baud, f, noise) in [
            (31.25, 1_234.5, 0.6),
            (62.5, 803.2, 0.6),
            (125.0, -1_500.7, 0.6),
            (31.25, 2_345.6, 8.0),
        ] {
            let l = lines(&decode(&[(f, baud, TEXT)], noise, 48_000.0, 0.7));
            assert!(!l.is_empty(), "{baud}: nothing");
            assert_eq!(l[0].2, TEXT, "{baud}: {l:?}");
            assert_eq!(l[0].0, format!("BPSK{}", baud.round()));
            assert!((l[0].1 - f).abs() < 1.0, "{baud}: {}", l[0].1);
            assert_eq!(l.len(), 1, "{l:?}");
        }
    }

    #[test]
    fn decodes_every_signal_in_the_passband() {
        let sig = [
            (700.0, 31.25, "first station here "),
            (1_000.0, 62.5, "second one at 63 baud "),
            (1_600.0, 31.25, "and a third, CQ DX "),
        ];
        let mut l = lines(&decode(&sig, 0.3, 48_000.0, 0.7));
        l.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(l.len(), 3, "{l:?}");
        for (got, want) in l.iter().zip(sig) {
            assert_eq!(got.2, want.2, "{got:?}");
            assert!((got.1 - want.0).abs() < 1.0);
        }
    }

    #[test]
    fn qpsk_beside_bpsk_with_noise() {
        // QPSK31 and QPSK63 next to a BPSK31 signal: each read in its own mode.
        let rate = 48_000.0;
        let q = |f: f64, baud: f64, text: &str| (f, synth::qpsk(text, baud, rate));
        let b = (
            1_900.0,
            synth::bpsk(TEXT, 31.25, rate)
                .into_iter()
                .map(|a| Complex32::new(a, 0.0))
                .collect(),
        );
        let tracks = [q(900.0, 31.25, TEXT), q(-1_234.5, 62.5, TEXT), b];
        let mut l = lines(&decode_iq(&tracks, 0.6, rate, 0.7));
        l.sort_by(|a, b| a.1.total_cmp(&b.1));
        let got: Vec<(&str, &str)> = l.iter().map(|l| (l.0.as_str(), l.2.as_str())).collect();
        assert_eq!(
            got,
            [("QPSK63", TEXT), ("QPSK31", TEXT), ("BPSK31", TEXT)],
            "{l:?}"
        );
        // The code corrects: a few steps turned a quarter turn too far still read right.
        let mut t = synth::qpsk(TEXT, 31.25, rate);
        let sym = (rate / 31.25) as usize;
        for k in [60, 90, 130] {
            t[k * sym..].iter_mut().for_each(|z| *z *= Complex32::i());
        }
        let l = lines(&decode_iq(&[(700.0, t)], 0.3, rate, 0.7));
        assert_eq!(
            (l.len(), l[0].0.as_str(), l[0].2.as_str()),
            (1, "QPSK31", TEXT),
            "{l:?}"
        );
    }

    #[test]
    fn viterbi_round_trip() {
        let bits: Vec<bool> = (0..200u32).map(|i| (i * 7 + i / 3) % 5 < 2).collect();
        let (mut reg, mut v, mut got) = (0u32, Viterbi::new(), Vec::new());
        for (i, &b) in bits.iter().chain(&[false; 40]).enumerate() {
            reg = (reg << 1 | b as u32) & 31;
            let mut m = [0.0; 4];
            // Every 9th symbol is wrong outright.
            m[if i % 9 == 4 { code(reg) ^ 3 } else { code(reg) }] = 1.0;
            got.extend(v.push(m, true).map(|r| r.0));
        }
        assert_eq!(&got[..200], &bits[..]);
    }

    #[test]
    fn noise_alone_stays_quiet() {
        assert!(decode(&[], 1.0, 48_000.0, 5.0).is_empty());
    }

    /// A 16-bit mono WAV of USB audio (`RUSTSDR_PSK_WAV`), made one-sided (positive frequencies
    /// only, as the channel IQ is): prints every line.
    #[test]
    #[ignore]
    fn real_recording() {
        let var = "RUSTSDR_PSK_WAV";
        let wav =
            std::fs::read(std::env::var(var).unwrap_or_else(|_| panic!("set {var}"))).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let mut iq: Vec<Complex32> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| Complex32::new(i16::from_le_bytes(*b) as f32 / 32768.0, 0.0))
            .collect();
        Fir::bandpass(255, 100.0 / rate, 3_200.0 / rate).process(&mut iq);
        let mut ch = PskPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks((rate / 100.0) as usize) {
            ch.process(c, &mut out);
        }
        let ev: Vec<Value> = out.events.into_iter().map(|e| e.payload).collect();
        let l = lines(&ev);
        for (mode, f, text) in &l {
            println!("{mode} {f:.1} Hz: {text:?}");
        }
        assert!(!l.is_empty());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&PskPlugin);
    }
}
