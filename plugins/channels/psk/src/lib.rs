//! PSK31 to PSK500 (BPSK with varicode), QPSK31 and QPSK63, and the robust PSK125R, PSK250R and
//! PSK500R, receive only. Every PSK signal within ±3 kHz of the channel is decoded at once, each on
//! its own line: emits `psk` {ch, freq_hz, mode ("BPSK31", "QPSK63", "PSK125R", ...), text,
//! quality} with each new piece of text of channel `ch`.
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
//! PSKR is BPSK at 125, 250 or 500 Bd whose bits went through a rate 1/2, K=7 convolutional code
//! and a 2x2xN convolutional interleaver, with MFSK varicode for the text. Its BPSK demodulator
//! also feeds a PSKR decoder, which tries both ways of pairing the symbols. Plain BPSK text and
//! PSKR differ in how well the code fits: PSKR fits one pairing far better than the other, while
//! plain text fits neither better (idle reversals and steady carrier fit both, so only text tells).
//!
//! The varicode table is ported from fldigi `src/psk/pskvaricode.cxx` (GPL-3.0-or-later,
//! © Dave Freese W1HKJ); the AFC step, the "00" character split, the QPSK code polynomials and the
//! mapping of code bits to phase steps follow fldigi `src/psk/psk.cxx` and `src/filters/viterbi.cxx`.
//! PSKR follows fldigi `psk.cxx` (`rx_pskr`, `tx_bit`, the PSKR mode table and preamble),
//! `src/mfsk/interleave.cxx` and `src/mfsk/mfskvaricode.cxx` (its decode table, ASCII part), all
//! GPL-3.0-or-later, © Dave Freese W1HKJ and the fldigi authors.

pub mod mfsk;
pub mod rsid;

use num_complex::{Complex32, Complex64};
use sdr_core::{PluginEvent, Result};
use sdr_dsp::{Decimator, Fir, PowerAverager, Resampler, hann};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::f64::consts::TAU;

pub const BAUDS: [f64; 5] = [31.25, 62.5, 125.0, 250.0, 500.0];
/// The speeds (indices into [`BAUDS`]) also sent as QPSK.
const QPSK_BAUDS: usize = 2;
/// The first speed (index into [`BAUDS`]) also sent as PSKR: 125 Bd and up.
const PSKR_FROM: usize = 2;
/// QPSK convolutional code: constraint length 5, the two generator polynomials (fldigi).
const POLY: [u32; 2] = [0x17, 0x19];
/// PSKR convolutional code: constraint length 7 (fldigi `PSKR_POLY1`, `PSKR_POLY2`).
const PSKR_POLY: [u32; 2] = [0x6d, 0x4f];
/// Bits the Viterbi decoder waits before it decides one (about six constraint lengths).
const DELAY: u32 = 32;
const PSKR_DELAY: u32 = 45;
/// The PSKR pairing must fit the code this much better than the other one (share of symbols).
const PSKR_FIT: f64 = 0.15;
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

/// MFSK (IZ8BLY) varicode, ASCII 0–127, each code with its two closing zeros (fldigi
/// `mfskvaricode.cxx` `varidecode`).
#[rustfmt::skip]
const MFSK_VARICODE: [u16; 128] = [
    0x75C, 0x760, 0x768, 0x76C, 0x770, 0x774, 0x778, 0x77C, 0x0A8, 0x780, 0x7A0, 0x7A8, 0x7AC, 0x0AC, 0x7B0, 0x7B4,
    0x7B8, 0x7BC, 0x7C0, 0x7D0, 0x7D4, 0x7D8, 0x7DC, 0x7E0, 0x7E8, 0x7EC, 0x7F0, 0x7F4, 0x7F8, 0x7FC, 0x800, 0xA00,
    0x004, 0x1C0, 0x1FC, 0x2D8, 0x2A8, 0x2A0, 0x200, 0x1BC, 0x1F4, 0x1F0, 0x2B4, 0x1E0, 0x0A0, 0x1D8, 0x1D4, 0x1E8,
    0x0E0, 0x0F0, 0x140, 0x154, 0x174, 0x160, 0x16C, 0x1A0, 0x180, 0x1AC, 0x1EC, 0x1F8, 0x2C0, 0x1DC, 0x2BC, 0x1D0,
    0x280, 0x0BC, 0x100, 0x0D4, 0x0DC, 0x0B8, 0x0F8, 0x150, 0x158, 0x0C0, 0x1B4, 0x17C, 0x0F4, 0x0E8, 0x0FC, 0x0D0,
    0x0EC, 0x1B0, 0x0D8, 0x0B4, 0x0B0, 0x15C, 0x1A8, 0x168, 0x170, 0x178, 0x1B8, 0x2E8, 0x2D0, 0x2EC, 0x2D4, 0x2B0,
    0x2AC, 0x014, 0x060, 0x038, 0x034, 0x008, 0x050, 0x058, 0x030, 0x018, 0x080, 0x070, 0x02C, 0x040, 0x01C, 0x010,
    0x054, 0x078, 0x020, 0x028, 0x00C, 0x03C, 0x06C, 0x068, 0x074, 0x05C, 0x07C, 0x2DC, 0x2B8, 0x2E0, 0x2F0, 0xA80,
];

/// A printable character (or a line break) from a varicode table, or None.
fn printable(table: &[u16; 128], code: u32) -> Option<char> {
    let c = table.iter().position(|&v| v as u32 == code)?;
    (c == 10 || (32..127).contains(&c)).then_some(c as u8 as char)
}

/// The PSKR interleaver depth (pairs): 2x2x40 at 125 Bd, doubling with the speed (fldigi).
fn pskr_depth(baud: f64) -> usize {
    (baud / 125.0 * 40.0).round() as usize
}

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

/// Viterbi decoder for a rate 1/2 code: survivor paths as bit histories.
struct Viterbi {
    polys: [u32; 2],
    delay: u32,
    metric: Vec<f64>,
    paths: Vec<u64>,
    /// Whether each symbol was clean, delayed with the bits.
    clean: u64,
    n: u32,
    /// How much the best path gained on the last symbol.
    gain: f64,
}

/// The two code bits (bit 0 from the first polynomial) for the last input bits, newest lowest.
fn conv(polys: [u32; 2], reg: u32) -> usize {
    ((polys[0] & reg).count_ones() & 1 | ((polys[1] & reg).count_ones() & 1) << 1) as usize
}

/// The QPSK code bits as the phase step number 0..3.
fn code(reg: u32) -> usize {
    conv(POLY, reg)
}

impl Viterbi {
    /// Constraint length `k`.
    fn new(k: u32, polys: [u32; 2], delay: u32) -> Self {
        let states = 1 << (k - 1);
        Self {
            polys,
            delay,
            metric: vec![0.0; states],
            paths: vec![0; states],
            clean: 0,
            n: 0,
            gain: 0.0,
        }
    }

    /// One symbol's metric per code output; the bit decided `delay` bits ago and whether its
    /// symbol was clean.
    fn push(&mut self, m: [f64; 4], clean: bool) -> Option<(bool, bool)> {
        let states = self.metric.len();
        let (mut metric, mut paths) = (vec![f64::NEG_INFINITY; states], vec![0u64; states]);
        for s in 0..states as u32 {
            for b in 0..2 {
                let reg = s << 1 | b;
                let v = self.metric[s as usize] + m[conv(self.polys, reg)];
                let next = reg as usize & (states - 1);
                if v > metric[next] {
                    metric[next] = v;
                    paths[next] = self.paths[s as usize] << 1 | b as u64;
                }
            }
        }
        let best = (0..states)
            .max_by(|&a, &b| metric[a].total_cmp(&metric[b]))
            .unwrap_or(0);
        let top = metric[best];
        self.gain = top;
        metric.iter_mut().for_each(|v| *v -= top);
        self.metric = metric;
        let d = self.delay;
        let bit = paths[best] >> d & 1 == 1;
        self.paths = paths;
        self.clean = self.clean << 1 | clean as u64;
        self.n += 1;
        (self.n > d).then(|| (bit, self.clean >> d & 1 == 1))
    }
}

/// One way of pairing PSKR symbols into code bit pairs: its deinterleaver, decoder and text.
struct Pairing {
    /// The second symbol of each pair, delayed by the interleaver depth (fldigi `INTERLEAVE_REV`;
    /// starts as erasures).
    late: VecDeque<f64>,
    vit: Viterbi,
    /// How well the code fits: the best path's gain per symbol pair over the most it could gain.
    fit: f64,
    sr: u32,
    clean: bool,
    text: String,
}

/// The PSKR decoder fed by a BPSK demodulator (fldigi `rx_pskr`): both pairings run, and the one
/// the code fits better is read.
struct Pskr {
    pairs: [Pairing; 2],
    prev: f64,
    /// Which pairing the next symbol closes, and how many clean symbols came in a row.
    odd: bool,
    run: usize,
    depth: usize,
    /// The pairing read: the last one the code fitted clearly better.
    pick: usize,
}

impl Pskr {
    fn new(depth: usize) -> Self {
        let p = || Pairing {
            late: VecDeque::from(vec![0.0; depth]),
            vit: Viterbi::new(7, PSKR_POLY, PSKR_DELAY),
            // As if idle: neither pairing is preferred before the text tells them apart.
            fit: 1.0,
            sr: 1,
            clean: false,
            text: String::new(),
        };
        Self {
            pairs: [p(), p()],
            prev: 0.0,
            odd: false,
            run: 0,
            depth,
            pick: 0,
        }
    }

    /// One soft symbol (positive: no reversal, a 1).
    fn push(&mut self, s: f64, clean: bool) {
        self.run = if clean { self.run + 1 } else { 0 };
        // Both symbols of a pair, the one the interleaver held back, and enough before them for
        // the decoder to leave the junk it read while the interleaver filled, must be clean.
        let clean = self.run > 2 * (self.depth + 32);
        let p = &mut self.pairs[self.odd as usize];
        self.odd = !self.odd;
        p.late.push_back(s);
        let (a, b) = (self.prev, p.late.pop_front().unwrap_or(0.0));
        self.prev = s;
        let m = [-a - b, a - b, b - a, a + b];
        let Some((bit, clean)) = p.vit.push(m, clean) else {
            return;
        };
        // Only once the interleaver holds signal: what it started with fits neither pairing.
        let most = a.abs() + b.abs();
        if most > 1e-9 && self.run > 2 * self.depth {
            p.fit += (p.vit.gain / most - p.fit) * 0.05;
        }
        if let Some(i) = self.locked() {
            self.pick = i;
        }
        let i = !self.odd as usize;
        // A pairing the code fits clearly worse than the other reads junk.
        let worse = self.pairs[i].fit < self.pairs[1 - i].fit - PSKR_FIT;
        let p = &mut self.pairs[i];
        // MFSK varicode: a character ends at "00", and the 1 after it starts the next.
        p.clean &= clean && !worse;
        p.sr = (p.sr << 1 | bit as u32) & 0xffff;
        if p.sr & 7 == 1 {
            if p.clean
                && let Some(c) = printable(&MFSK_VARICODE, p.sr >> 1)
            {
                p.text.push(c);
            }
            // The next character starts clean only if its first 1 is.
            p.sr = 1;
            p.clean = clean;
        }
    }

    /// The pairing the code fits clearly better than the other, if one does.
    fn locked(&self) -> Option<usize> {
        let [a, b] = [self.pairs[0].fit, self.pairs[1].fit];
        ((a - b).abs() > PSKR_FIT).then_some((b > a) as usize)
    }
}

/// One speed's demodulator on one carrier.
struct Demod {
    baud: f64,
    /// QPSK: the Viterbi decoder; None for BPSK.
    vit: Option<Viterbi>,
    /// BPSK at 125 Bd and up: the PSKR decoder reading the same symbols.
    pskr: Option<Pskr>,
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
    peak: f64,
}

impl Demod {
    fn new(baud: f64, rate: f64, freq: f64, qpsk: bool) -> Self {
        let len = (rate / baud).round() as usize;
        Self {
            baud,
            vit: qpsk.then(|| Viterbi::new(5, POLY, DELAY)),
            pskr: (!qpsk && baud >= BAUDS[PSKR_FROM]).then(|| Pskr::new(pskr_depth(baud))),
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
            peak: 0.0,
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
        // Without dips (a long run of 1s, as PSKR's flush sends) its line fades and its phase
        // wanders: keep the last timing then.
        if self.env.norm() > 0.02 * self.mean {
            self.peak = -self.env.arg() / TAU;
        }
        let d = (self.clk - self.peak).rem_euclid(1.0);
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
            None => {
                self.bit(d.re > 0.0, clean);
                if let Some(p) = &mut self.pskr {
                    p.push(d.re / amp, clean);
                }
            }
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
            // Printable text and line breaks; other control characters are dropped.
            if code != 0
                && self.clean
                && let Some(c) = printable(&VARICODE, code)
            {
                self.text.push(c);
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
    /// Index into [`BAUDS`] of the speed in use, whether it is QPSK and whether it is PSKR (None:
    /// not known yet).
    active: Option<usize>,
    qpsk: Option<bool>,
    pskr: Option<bool>,
    /// The envelope of a fast filter, which passes the slower speeds too, has a line at the
    /// symbol rate in use (where its dips repeat) and none at the others: per speed, its phase
    /// step, phase and averaged line, and the mean envelope. Speeds up to 125 Bd use the 125 Bd
    /// filter, which lets less noise through than the 500 Bd one.
    step: Vec<f64>,
    phase: Vec<f64>,
    lines: Vec<Complex64>,
    means: Vec<f64>,
    /// Seconds processed, since the last good signal, and since the speed in use last changed.
    age: f64,
    quiet: f64,
    stable: f64,
}

impl Chan {
    fn centre(&self) -> f64 {
        self.demods[0].centre
    }

    fn process(&mut self, x: &[Complex32], rate: f64) {
        let a = 1.0 / (2.0 * rate);
        for &s in x {
            self.demods.iter_mut().for_each(|d| d.push(s));
            let env = [PSKR_FROM, BAUDS.len() - 1].map(|i| self.demods[i].sum.norm_sqr());
            for (i, (((l, p), st), m)) in self
                .lines
                .iter_mut()
                .zip(&mut self.phase)
                .zip(&self.step)
                .zip(&mut self.means)
                .enumerate()
            {
                let e = env[(i > PSKR_FROM) as usize];
                *m += (e - *m) * a;
                *l += (e * Complex64::cis(-*p) - *l) * a;
                *p = (*p + st) % TAU;
            }
        }
        let dt = x.len() as f64 / rate;
        self.age += dt;
        self.quiet += dt;
        self.stable += dt;
        let was = self.active;
        if self.demods.iter().any(Demod::good) {
            self.quiet = 0.0;
        }
        // The slower speeds settle in about a second; before that the faster ones look good too.
        let dips = |i: usize| self.lines[i].norm() / self.means[i].max(1e-30);
        let good = |i: usize| {
            self.demods[i].good() || (i < QPSK_BAUDS && self.demods[BAUDS.len() + i].good())
        };
        // PSKR's preamble repeats every four symbols, which looks like a slower speed's dips: a
        // speed whose PSKR decoder fits one pairing clearly better is the one in use.
        // The best fit wins, and a PSKR speed in use stays while it reads well.
        let spread = |i: usize| {
            let d = &self.demods[i];
            let p = d
                .pskr
                .as_ref()
                .filter(|p| d.good() && p.locked().is_some())?;
            Some((p.pairs[0].fit - p.pairs[1].fit).abs())
        };
        let pskr = (PSKR_FROM..BAUDS.len())
            .filter_map(|i| Some((i, spread(i)?)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let held = self.pskr == Some(true) && self.active.is_some_and(|a| self.demods[a].good());
        if held {
        } else if let Some((i, _)) = pskr.filter(|_| self.pskr != Some(false)) {
            self.active = Some(i);
        } else if self.age > 1.5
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
        if self.active != was {
            self.stable = 0.0;
        }
        // At 125 Bd and up: PSKR once the code fits one pairing clearly better than the other,
        // plain BPSK once its text has gone on a while with neither pairing fitting better.
        if let Some(a) = self
            .active
            .filter(|&a| a >= PSKR_FROM && self.pskr.is_none())
        {
            let d = &self.demods[a];
            if let Some(p) = &d.pskr {
                if p.locked().is_some() {
                    self.pskr = Some(true);
                } else if d.text.len() >= 40 && p.pairs.iter().all(|p| p.fit < 1.0 - PSKR_FIT) {
                    self.pskr = Some(false);
                }
            }
        }
    }

    /// New text of the speed in use, as an event.
    fn take(&mut self) -> Option<Value> {
        // The others keep their recent text, in case they turn out to be the speed in use.
        let trim = |t: &mut String| {
            if t.len() > 300 {
                t.drain(..t.len() - 300);
            }
        };
        for d in &mut self.demods {
            trim(&mut d.text);
            d.pskr
                .iter_mut()
                .flat_map(|p| &mut p.pairs)
                .for_each(|p| trim(&mut p.text));
        }
        // A PSKR preamble first looks like a slower speed, and its sidebands like other
        // carriers: show a speed only once it has held a second.
        if self.stable < 1.0 {
            return None;
        }
        let a = self.active?;
        if a >= PSKR_FROM {
            let r = self.pskr?;
            let d = &mut self.demods[a];
            let p = d.pskr.as_mut()?;
            // Read the pairing that fits; the other one and the plain BPSK text are garbage.
            let mut text = String::new();
            for (i, pair) in p.pairs.iter_mut().enumerate() {
                let t = std::mem::take(&mut pair.text);
                if r && p.pick == i {
                    text = t;
                }
            }
            let plain = std::mem::take(&mut d.text);
            if !r {
                text = plain;
            }
            return (!text.is_empty()).then(|| {
                json!({
                    "ch": self.id,
                    "freq_hz": (d.freq * 10.0).round() / 10.0,
                    "mode": if r { format!("PSK{}R", d.baud.round()) } else { format!("BPSK{}", d.baud.round()) },
                    "text": text,
                    "quality": (d.q.clamp(0.0, 1.0) * 100.0).round(),
                })
            });
        }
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
    /// RSID burst detector, fed the real part of the baseband resampled to 11025 Hz. It names the
    /// mode and centre offset of a signal that is about to start, so the app can switch to it.
    rsid: rsid::Rsid,
    rsid_resampler: Resampler,
    rsid_audio: Vec<f32>,
    rsid_real: Vec<f32>,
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
            rsid: rsid::Rsid::new(),
            rsid_resampler: Resampler::new(rate, rsid::RSID_SAMPLE_RATE),
            rsid_audio: Vec::new(),
            rsid_real: Vec::new(),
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
        let power = |c: isize| {
            (c - w..=c + w)
                .map(|k| plain[k.clamp(0, n - 1) as usize])
                .sum::<f32>()
                > 6.0 * fl_plain * (2 * w + 1) as f32
        };
        // PSKR's preamble has no power at its carrier, only an eighth of its symbol rate either
        // side.
        let has_power = |i: isize| {
            let c = (i - n / 2) / 2 + n / 2;
            power(c)
                || BAUDS[PSKR_FROM..].iter().any(|b| {
                    let o = (b / 8.0 / hz).round() as isize;
                    power(c - o) && power(c + o)
                })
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
        // RSID: the real part of the baseband, resampled to 11025 Hz, is a one-sided audio signal
        // for the detector. shortcut: a baseband tone and its mirror both land at |offset|, so the
        // reported offset is unsigned; a proper USB/LSB-aware front end would resolve the side.
        self.rsid_real.clear();
        self.rsid_real.extend(self.buf.iter().map(|c| c.re));
        self.rsid_audio.clear();
        self.rsid_resampler
            .process(&self.rsid_real, &mut self.rsid_audio);
        if let Some(d) = self.rsid.push(&self.rsid_audio) {
            out.events.push(PluginEvent {
                source: 0,
                kind: "rsid".into(),
                payload: json!({ "mode": d.mode, "freq_hz": (d.freq_hz * 10.0).round() / 10.0 }),
            });
        }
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
                // PSKR's preamble repeats every four symbols, which adds lines at multiples of an
                // eighth of its symbol rate.
                let near = |g: f64| {
                    let d = (g - f).abs();
                    d < 30.0
                        || BAUDS.iter().any(|b| (d - b / 2.0).abs() < 3.0)
                        || BAUDS[PSKR_FROM..].iter().any(|b| {
                            (1..=4).any(|k| (d - k as f64 * b / 8.0).abs() < (b / 32.0).max(3.0))
                        })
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
                    pskr: None,
                    step: BAUDS.iter().map(|b| TAU * b / self.rate).collect(),
                    phase: vec![0.0; BAUDS.len()],
                    lines: vec![Complex64::default(); BAUDS.len()],
                    means: vec![0.0; BAUDS.len()],
                    age: 0.0,
                    quiet: 0.0,
                    stable: 0.0,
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
    use super::{MFSK_VARICODE, PSKR_POLY, VARICODE, code, conv, pskr_depth};
    use num_complex::Complex32;
    use std::collections::VecDeque;

    /// The symbols a PSKR transmitter sends (true: no reversal), as fldigi's: preamble of 1010...
    /// through the coder, a NUL, the text in MFSK varicode, then 11... to flush it. Each bit gives
    /// two code bits; the first is held back by the interleaver depth.
    pub fn pskr_bits(text: &str, baud: f64) -> Vec<bool> {
        let n = (baud.round() as usize).next_power_of_two() / 2;
        let mut data: Vec<bool> = (0..n).flat_map(|_| [true, false]).collect();
        for c in std::iter::once(0).chain(text.bytes().filter(u8::is_ascii)) {
            let v = MFSK_VARICODE[c as usize];
            data.extend((0..16 - v.leading_zeros()).rev().map(|i| v >> i & 1 == 1));
        }
        data.extend(vec![true; 2 * n]);
        let mut late = VecDeque::from(vec![false; pskr_depth(baud)]);
        let mut reg = 0u32;
        let mut out = Vec::new();
        for b in data {
            reg = reg << 1 | b as u32;
            let o = conv(PSKR_POLY, reg & 0x7f);
            late.push_back(o & 1 == 1);
            out.extend([late.pop_front().unwrap_or(false), o & 2 == 2]);
        }
        out
    }

    /// PSKR's real baseband amplitude at `rate`.
    pub fn pskr(text: &str, baud: f64, rate: f64) -> Vec<f32> {
        shape(&pskr_bits(text, baud), baud, rate)
    }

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
        shape(&bits(text, baud), baud, rate)
    }

    /// Symbols as a real baseband amplitude: a 0 is a cosine-shaped reversal.
    fn shape(bits: &[bool], baud: f64, rate: f64) -> Vec<f32> {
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
            (250.0, 1_901.3, 0.6),
            (500.0, -654.3, 0.6),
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

    fn pskr_track(baud: f64, rate: f64, text: &str) -> Vec<Complex32> {
        synth::pskr(text, baud, rate)
            .into_iter()
            .map(|a| Complex32::new(a, 0.0))
            .collect()
    }

    #[test]
    fn decodes_pskr_at_each_speed() {
        let rate = 48_000.0;
        for (baud, f) in [(125.0, 1_234.5), (250.0, -803.2), (500.0, 1_500.7)] {
            let l = lines(&decode_iq(
                &[(f, pskr_track(baud, rate, TEXT))],
                0.6,
                rate,
                0.7,
            ));
            assert_eq!(l.len(), 1, "{baud}: {l:?}");
            assert_eq!(l[0].0, format!("PSK{baud}R"), "{l:?}");
            assert_eq!(l[0].2, TEXT, "{baud}: {l:?}");
            assert!((l[0].1 - f).abs() < 2.0, "{baud}: {}", l[0].1);
        }
    }

    #[test]
    fn pskr_beside_plain_bpsk_at_the_same_speed() {
        // PSK125 and PSK125R side by side: each read in its own mode.
        let rate = 48_000.0;
        let plain: Vec<Complex32> = synth::bpsk(TEXT, 125.0, rate)
            .into_iter()
            .map(|a| Complex32::new(a, 0.0))
            .collect();
        let tracks = [(700.0, pskr_track(125.0, rate, TEXT)), (1_800.0, plain)];
        let mut l = lines(&decode_iq(&tracks, 0.6, rate, 0.7));
        l.sort_by(|a, b| a.1.total_cmp(&b.1));
        let got: Vec<(&str, &str)> = l.iter().map(|l| (l.0.as_str(), l.2.as_str())).collect();
        assert_eq!(got, [("PSK125R", TEXT), ("BPSK125", TEXT)], "{l:?}");
    }

    #[test]
    fn pskr_corrects_a_burst_of_wrong_symbols() {
        // 8 symbols in a row read backwards: the interleaver splits them into two runs of 4 bits,
        // far apart, and the code mends each.
        let bits = synth::pskr_bits(TEXT, 125.0);
        let mut p = Pskr::new(pskr_depth(125.0));
        let mut sent = bits.clone();
        let start = 256 + 300;
        sent[start..start + 8].iter_mut().for_each(|b| *b = !*b);
        for b in sent.iter().chain(&vec![true; 200]) {
            p.push(if *b { 1.0 } else { -1.0 }, true);
        }
        assert_eq!(p.pairs[p.pick].text, TEXT, "{:?}", p.pairs[1 - p.pick].text);
        // Without the code's help (the same burst on plain BPSK text) letters are lost; and a
        // stream that is not PSKR fits neither pairing.
        let mut q = Pskr::new(pskr_depth(125.0));
        for b in synth::bits(TEXT, 125.0).iter().chain(&vec![true; 200]) {
            q.push(if *b { 1.0 } else { -1.0 }, true);
        }
        assert!(
            q.locked().is_none(),
            "{} {}",
            q.pairs[0].fit,
            q.pairs[1].fit
        );
        assert!(q.pairs.iter().all(|p| p.text != TEXT));
    }

    #[test]
    fn mfsk_varicode_codes_end_in_00_only() {
        for v in MFSK_VARICODE {
            let bits = 16 - v.leading_zeros();
            assert!(v >> (bits - 1) == 1 && v & 3 == 0, "{v:b}");
            // No "001" inside, so a character ends exactly where the next one's 1 follows "00".
            assert!((0..bits - 2).all(|i| v >> i & 7 != 1), "{v:b}");
        }
    }

    #[test]
    fn viterbi_round_trip() {
        let bits: Vec<bool> = (0..200u32).map(|i| (i * 7 + i / 3) % 5 < 2).collect();
        let (mut reg, mut v, mut got) = (0u32, Viterbi::new(5, POLY, DELAY), Vec::new());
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
