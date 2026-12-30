//! Sources, extra filters and the stream tools (GNU Radio's add, delay, head, FFT, Goertzel …).
//! The sources make samples at their own rate, paced by the receiver's IQ: nothing is transmitted.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use sdr_core::{Device, DeviceInfo};
use sdr_dsp::tone::{goertzel, goertzel_coef};
use sdr_dsp::{Fir, Nco, hann, lowpass_taps};
use sdr_plugin_api::{ChannelOutput, DevicePlugin};
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::sync::Arc;

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let count = |k: &str| n(k).max(0.0) as u64;
    let taps = || (n("taps") as usize).clamp(9, 1023) | 1;
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "signal_source" | "noise_source" => {
            let to = n("rate_hz").max(1.0);
            let src = if spec.kind == "signal_source" {
                Src::Signal { wave: spec.choice("wave"), step: n("freq_hz") / to, phase: 0.0, amp: n("amplitude") as f32 }
            } else {
                Src::Noise { uniform: spec.choice("dist") == 1, amp: n("amplitude") as f32, rng: Rng::default() }
            };
            (Box::new(Source { pace: Pace::new(rate, to), src }), to)
        }
        "file_source" => {
            let path = spec.text("path");
            if path.trim().is_empty() {
                return Err(format!("{}: choose a file", spec.id));
            }
            let info = DeviceInfo { driver: "file".into(), id: path.trim().into(), label: String::new() };
            let dev = sdr_dev_file::FileDevices::default().open(&info).map_err(|e| format!("{}: {e}", spec.id))?;
            let to = dev.sample_rate();
            (Box::new(FileSource { pace: Pace::new(rate, to), dev, failed: false }), to)
        }
        "xlating_fir" => {
            let factor = (n("factor") as usize).max(1);
            let lp = Fir::lowpass(taps(), (n("cutoff_hz") / rate).min(0.5));
            (Box::new(Xlating { nco: Nco::new(n("freq_hz"), rate), fir: lp, keep: Keep::new(factor), buf: Vec::new() }), rate / factor as f64)
        }
        "interp_fir" => {
            let l = (n("factor") as usize).clamp(1, 64);
            // Zero stuffing leaves 1/L of the power in the band: the taps make it up.
            let t = lowpass_taps(taps(), 0.5 / l as f64).into_iter().map(|t| Complex32::new(t * l as f32, 0.0)).collect();
            (Box::new(Interp { fir: Fir::new(t), l }), rate * l as f64)
        }
        "iir" => {
            let (b, a) = (taps_of(&spec.text("b")), taps_of(&spec.text("a")));
            let (Some(b), Some(a)) = (b, a) else { return Err(format!("{}: taps must be numbers with commas between them", spec.id)) };
            if a.first().is_none_or(|&a0| a0 == 0.0) || b.is_empty() {
                return Err(format!("{}: b needs a tap and a0 must not be 0", spec.id));
            }
            let (x, y) = (VecDeque::from(vec![0.0; b.len()]), VecDeque::from(vec![0.0; a.len() - 1]));
            (Box::new(Iir { b, a, x, y }), rate)
        }
        "single_pole_iir" => (Box::new(SinglePole(n("alpha").clamp(0.0, 1.0), 0.0)), rate),
        "add" | "multiply" | "selector" => {
            let op = match spec.kind.as_str() {
                "add" => 0,
                "multiply" => 1,
                _ => 2 + spec.choice("input"),
            };
            (Box::new(TwoC(op, Pair::default())), rate)
        }
        "conjugate" => (Box::new(Map(|s| s.conj())), rate),
        "float_to_complex" => (Box::new(ToComplex(Pair::default())), rate),
        "integrate" => {
            let len = count("length").max(1) as usize;
            (Box::new(Integrate { len, n: 0, sum: Complex32::default() }), rate / len as f64)
        }
        "threshold" => (Box::new(Threshold { lo: n("low") as f32, hi: n("high") as f32, on: false }), rate),
        "fft" => {
            let size = (n("size") as usize).clamp(2, 65_536);
            let window = if spec.choice("window") == 0 { hann(size) } else { vec![1.0; size] };
            (Box::new(FftBlock { fft: FftPlanner::new().plan_fft_forward(size), window, buf: Vec::new() }), rate)
        }
        "goertzel" => {
            let len = count("length").max(2) as usize;
            (Box::new(Goertzel { coef: goertzel_coef(n("freq_hz"), rate), len, buf: Vec::new() }), rate / len as f64)
        }
        "delay" => (Box::new(Delay(VecDeque::from(vec![Complex32::default(); count("samples") as usize]))), rate),
        "skip_head" => (Box::new(Head { skip: true, left: count("samples") }), rate),
        "head" => (Box::new(Head { skip: false, left: count("samples") }), rate),
        "keep_1_in_n" => {
            let k = count("n").max(1) as usize;
            (Box::new(KeepBlock(Keep::new(k))), rate / k as f64)
        }
        "interleave" => (Box::new(Interleave(Pair::default())), rate * 2.0),
        "deinterleave" => (Box::new(Deinterleave(false)), rate / 2.0),
        "valve" => (Box::new(Valve(spec.choice("state") == 0)), rate),
        "sample_and_hold" => (Box::new(Hold(Pair::default(), 0.0)), rate),
        "peak_detector" => (Box::new(Peak { threshold: n("threshold") as f32, last: [f32::NEG_INFINITY; 2] }), rate),
        _ => return crate::fec::make(spec, rate),
    };
    Ok(b)
}

/// Numbers separated by commas or spaces; `None` if one is not a number.
fn taps_of(s: &str) -> Option<Vec<f64>> {
    s.split([',', ' ', ';']).filter(|t| !t.is_empty()).map(|t| t.parse().ok()).collect()
}

/// How many samples a source makes per IQ block: its rate over the channel's, fractions carried.
pub(crate) struct Pace {
    ratio: f64,
    acc: f64,
}
impl Pace {
    pub(crate) fn new(input_rate: f64, rate: f64) -> Self {
        Self { ratio: rate / input_rate, acc: 0.0 }
    }
    pub(crate) fn take(&mut self, iq_len: usize) -> usize {
        self.acc += iq_len as f64 * self.ratio;
        let n = self.acc.floor();
        self.acc -= n;
        n as usize
    }
}

enum Src {
    Signal { wave: usize, step: f64, phase: f64, amp: f32 },
    Noise { uniform: bool, amp: f32, rng: Rng },
}

struct Source {
    pace: Pace,
    src: Src,
}
impl Block for Source {
    fn work(&mut self, iq: &[Complex32], _: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let n = self.pace.take(iq.len());
        let out = &mut outs[0].c;
        match &mut self.src {
            Src::Signal { wave, step, phase, amp } => {
                for _ in 0..n {
                    let p = *phase;
                    let v = match wave {
                        0 => Complex32::from_polar(1.0, (TAU * p) as f32),
                        1 => Complex32::new(1.0, 0.0),
                        2 => Complex32::new(if p < 0.5 { 1.0 } else { -1.0 }, 0.0),
                        3 => Complex32::new((1.0 - 4.0 * (p - 0.5).abs()) as f32, 0.0),
                        _ => Complex32::new((2.0 * p - 1.0) as f32, 0.0),
                    };
                    out.push(v * *amp);
                    *phase = (p + *step).rem_euclid(1.0);
                }
            }
            Src::Noise { uniform, amp, rng } => {
                for _ in 0..n {
                    let v = if *uniform { Complex32::new((2.0 * rng.uniform() - 1.0) as f32, (2.0 * rng.uniform() - 1.0) as f32) } else { rng.gauss() };
                    out.push(v * *amp);
                }
            }
        }
    }
}

/// Seeded noise, so a graph tried twice gives the same samples.
pub(crate) struct Rng(u64);
impl Default for Rng {
    fn default() -> Self {
        Self(0x9E37_79B9_7F4A_7C15)
    }
}
impl Rng {
    /// xorshift64*, uniform in [0, 1).
    pub(crate) fn uniform(&mut self) -> f64 {
        let s = &mut self.0;
        *s ^= *s >> 12;
        *s ^= *s << 25;
        *s ^= *s >> 27;
        (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Complex Gaussian noise by Box-Muller; each part has variance 1/2, so the RMS is 1.
    pub(crate) fn gauss(&mut self) -> Complex32 {
        let (r, a) = ((-(1.0 - self.uniform()).ln()).sqrt(), TAU * self.uniform());
        Complex32::from_polar(r as f32, a as f32)
    }
}

/// A recording through the file device (SigMF, WAV, raw), which loops at the end.
struct FileSource {
    pace: Pace,
    dev: Box<dyn Device>,
    failed: bool,
}
impl Block for FileSource {
    fn work(&mut self, iq: &[Complex32], _: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let n = self.pace.take(iq.len());
        if self.failed || n == 0 {
            return;
        }
        let out = &mut outs[0].c;
        out.resize(n, Complex32::default());
        let mut got = 0;
        while got < n {
            match self.dev.read(&mut out[got..]) {
                Ok(k) if k > 0 => got += k,
                // A read error or an empty file: stop rather than spin.
                _ => {
                    self.failed = true;
                    break;
                }
            }
        }
        out.truncate(got);
    }
}

/// Keeps one sample in `n`, the phase carried across blocks.
struct Keep {
    n: usize,
    at: usize,
}
impl Keep {
    fn new(n: usize) -> Self {
        Self { n, at: 0 }
    }
    fn run<T: Copy>(&mut self, x: &[T], out: &mut Vec<T>) {
        for &s in x {
            if self.at == 0 {
                out.push(s);
            }
            self.at = (self.at + 1) % self.n;
        }
    }
}

struct Xlating {
    nco: Nco,
    fir: Fir,
    keep: Keep,
    buf: Vec<Complex32>,
}
impl Block for Xlating {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.buf.clear();
        self.buf.extend_from_slice(&ins[0].c);
        self.nco.mix(&mut self.buf);
        self.fir.process(&mut self.buf);
        self.keep.run(&self.buf, &mut outs[0].c);
    }
}

struct Interp {
    fir: Fir,
    l: usize,
}
impl Block for Interp {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let out = &mut outs[0].c;
        for &s in &ins[0].c {
            out.push(s);
            out.extend(std::iter::repeat_n(Complex32::default(), self.l - 1));
        }
        self.fir.process(out);
    }
}

/// Direct form I; `x` and `y` hold the latest inputs and outputs, newest first.
struct Iir {
    b: Vec<f64>,
    a: Vec<f64>,
    x: VecDeque<f64>,
    y: VecDeque<f64>,
}
impl Block for Iir {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].r {
            self.x.pop_back();
            self.x.push_front(s as f64);
            let ff: f64 = self.b.iter().zip(&self.x).map(|(b, x)| b * x).sum();
            let fb: f64 = self.a[1..].iter().zip(&self.y).map(|(a, y)| a * y).sum();
            let v = (ff - fb) / self.a[0];
            if !self.y.is_empty() {
                self.y.pop_back();
                self.y.push_front(v);
            }
            outs[0].r.push(v as f32);
        }
    }
}

struct SinglePole(f64, f64);
impl Block for SinglePole {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].r {
            self.1 += self.0 * (s as f64 - self.1);
            outs[0].r.push(self.1 as f32);
        }
    }
}

/// Pairs the samples of two inputs one to one; what one input has ahead waits for the other.
struct Pair<A, B>(VecDeque<A>, VecDeque<B>);
impl<A, B> Default for Pair<A, B> {
    fn default() -> Self {
        Self(VecDeque::new(), VecDeque::new())
    }
}
impl<A: Copy, B: Copy> Pair<A, B> {
    fn take(&mut self, a: &[A], b: &[B]) -> impl Iterator<Item = (A, B)> + '_ {
        self.0.extend(a);
        self.1.extend(b);
        let n = self.0.len().min(self.1.len());
        self.0.drain(..n).zip(self.1.drain(..n))
    }
}

/// Add (0), multiply (1), or pick the first (2) or second (3) input.
struct TwoC(usize, Pair<Complex32, Complex32>);
impl Block for TwoC {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let op = self.0;
        outs[0].c.extend(self.1.take(&ins[0].c, &ins[1].c).map(|(a, b)| match op {
            0 => a + b,
            1 => a * b,
            2 => a,
            _ => b,
        }));
    }
}

struct Map(fn(Complex32) -> Complex32);
impl Block for Map {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(ins[0].c.iter().map(|&s| (self.0)(s)));
    }
}

struct ToComplex(Pair<f32, f32>);
impl Block for ToComplex {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(self.0.take(&ins[0].r, &ins[1].r).map(|(i, q)| Complex32::new(i, q)));
    }
}

struct Integrate {
    len: usize,
    n: usize,
    sum: Complex32,
}
impl Block for Integrate {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].c {
            self.sum += s;
            self.n += 1;
            if self.n == self.len {
                outs[0].c.push(std::mem::take(&mut self.sum));
                self.n = 0;
            }
        }
    }
}

struct Threshold {
    lo: f32,
    hi: f32,
    on: bool,
}
impl Block for Threshold {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].r {
            self.on = if self.on { s >= self.lo } else { s > self.hi };
            outs[0].r.push(if self.on { 1.0 } else { 0.0 });
        }
    }
}

struct FftBlock {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
}
impl Block for FftBlock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let size = self.window.len();
        self.buf.extend_from_slice(&ins[0].c);
        let whole = self.buf.len() / size * size;
        for frame in self.buf[..whole].chunks_exact_mut(size) {
            frame.iter_mut().zip(&self.window).for_each(|(s, w)| *s *= w);
            self.fft.process(frame);
            frame.rotate_left(size / 2);
        }
        outs[0].c.extend(self.buf.drain(..whole));
    }
}

struct Goertzel {
    coef: f32,
    len: usize,
    buf: Vec<f32>,
}
impl Block for Goertzel {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.buf.extend_from_slice(&ins[0].r);
        let whole = self.buf.len() / self.len * self.len;
        outs[0].r.extend(self.buf[..whole].chunks_exact(self.len).map(|x| goertzel(x, self.coef)));
        self.buf.drain(..whole);
    }
}

struct Delay(VecDeque<Complex32>);
impl Block for Delay {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let n = ins[0].c.len();
        self.0.extend(&ins[0].c);
        outs[0].c.extend(self.0.drain(..n));
    }
}

/// Skip head (drops the first `left` samples) or Head (passes only them).
struct Head {
    skip: bool,
    left: u64,
}
impl Block for Head {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = &ins[0].c;
        let k = (self.left.min(x.len() as u64)) as usize;
        self.left -= k as u64;
        outs[0].c.extend_from_slice(if self.skip { &x[k..] } else { &x[..k] });
    }
}

struct KeepBlock(Keep);
impl Block for KeepBlock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.run(&ins[0].c, &mut outs[0].c);
    }
}

struct Interleave(Pair<f32, f32>);
impl Block for Interleave {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].r.extend(self.0.take(&ins[0].r, &ins[1].r).flat_map(|(a, b)| [a, b]));
    }
}

/// `true` when the next sample goes to the second output.
struct Deinterleave(bool);
impl Block for Deinterleave {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].r {
            outs[usize::from(self.0)].r.push(s);
            self.0 = !self.0;
        }
    }
}

struct Valve(bool);
impl Block for Valve {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        if self.0 {
            outs[0].c.extend_from_slice(&ins[0].c);
        }
    }
}

struct Hold(Pair<f32, u8>, f32);
impl Block for Hold {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for (x, take) in self.0.take(&ins[0].r, &ins[1].b) {
            if take != 0 {
                self.1 = x;
            }
            outs[0].r.push(self.1);
        }
    }
}

/// `last`: the two samples before the current one, oldest first.
struct Peak {
    threshold: f32,
    last: [f32; 2],
}
impl Block for Peak {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].r {
            let [a, b] = self.last;
            outs[0].b.push(u8::from(b >= self.threshold && b > a && b >= s));
            self.last = [b, s];
        }
    }
}
