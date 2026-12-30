//! GNU Radio's analog and digital blocks (PLL, CTCSS squelch, feed-forward AGC, constellation
//! decoder, CPM demod, polyphase clock sync, header/payload demux, repack bits, symbol maps), the
//! filter designer and SigDigger's estimators and inspectors (symbol rate, x², x⁴, x⁸, the
//! cyclostationary product, carrier drift and power). Each wraps `sdr-dsp`.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_core::PluginEvent;
use sdr_dsp::audio::{Boxcar, CarrierPll, DcBlock, FmDiscriminator};
use sdr_dsp::baud::{BaudEstimator, BaudMethod};
use sdr_dsp::constellation::Constellation;
use sdr_dsp::design::{self, Band, Method, Spec};
use sdr_dsp::filter::{FeedForwardAgc, FftFilter};
use sdr_dsp::sync::{PfbClockSync, SymbolSync, Ted};
use sdr_dsp::tone::CtcssDetector;
use sdr_dsp::Fir;
use sdr_plugin_api::ChannelOutput;
use serde_json::json;

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let baud = || n("baud").clamp(1.0, rate / 2.0);
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "pll" => (Box::new(Pll { pll: CarrierPll::new(rate, n("loop_hz"), n("max_hz")), rate: rate as f32 }), rate),
        "ctcss_squelch" => (Box::new(CtcssSquelch { det: CtcssDetector::new(rate), tone: n("tone_hz") as f32 }), rate),
        "ff_agc" => (Box::new(FfAgc(FeedForwardAgc::new(n("samples") as usize, n("reference") as f32))), rate),
        "constellation_decoder" | "psk_slicer" => {
            let c = Constellation::new(spec.choice(if spec.kind == "psk_slicer" { "order" } else { "type" }));
            let bits = c.bits();
            (Box::new(Decoder(c)), rate * bits as f64)
        }
        "cpm_demod" => {
            let (baud, h) = (baud(), n("index").max(0.01));
            let levels = 2usize << spec.choice("levels");
            let sps = rate / baud;
            // The discriminator reads 1 at the frequency of symbol +1: h · baud / 2.
            let dev = h * baud / 2.0;
            let reach = (levels - 1) as f64 * dev + 0.8 * baud;
            let fir = Fir::lowpass(((4.0 * sps) as usize).clamp(31, 255) | 1, (reach / rate).min(0.45));
            let cpm = Cpm { fir, fm: FmDiscriminator::new(rate, dev), dc: DcBlock::new(rate, baud / 500.0), avg: Boxcar::new(sps.round() as usize), sync: SymbolSync::new(sps as f32, Ted::Gardner, n("loop_bw") as f32), c: Vec::new(), r: Vec::new() };
            (Box::new(cpm), baud)
        }
        "pfb_sync" => {
            let baud = baud();
            let s = PfbClockSync::new((rate / baud) as f32, n("rolloff") as f32, n("arms") as usize, n("loop_bw") as f32);
            (Box::new(Pfb(s)), baud)
        }
        "header_payload" => {
            let d = Demux { header: n("header") as usize, at: n("at") as usize, width: (n("width") as usize).clamp(1, 4), scale: n("scale"), extra: n("extra") };
            (Box::new(d), rate)
        }
        "repack" => {
            let (k, l) = ((n("k") as u32).clamp(1, 8), (n("l") as u32).clamp(1, 8));
            (Box::new(Repack { k, l, lsb: spec.choice("order") == 1, bits: Vec::new() }), rate * k as f64 / l as f64)
        }
        "symbol_map" => {
            let t = list(&spec.text("table"), |s| s.parse::<u8>().ok()).ok_or_else(|| format!("{}: the table is whole numbers 0 to 255 with commas between them", spec.id))?;
            (Box::new(SymbolMap(t)), rate)
        }
        "chunks_to_symbols" => {
            let t = list(&spec.text("table"), |s| s.replace(' ', "").parse::<Complex32>().ok()).ok_or_else(|| format!("{}: the table is complex numbers (1, -1, 0.7+0.7j …) with commas between them", spec.id))?;
            (Box::new(ToSymbols(t)), rate)
        }
        "fir_design" => {
            let s = Spec {
                band: [Band::LowPass, Band::HighPass, Band::BandPass, Band::BandReject][spec.choice("band")],
                f1: n("f1_hz") / rate,
                f2: n("f2_hz") / rate,
                transition: n("transition_hz") / rate,
                ripple_db: n("ripple_db"),
                atten_db: n("atten_db"),
            };
            let m = [Method::Equiripple, Method::Kaiser, Method::Hamming, Method::Hann, Method::Blackman][spec.choice("method")];
            let taps = design::design(&s, m, n("taps") as usize).map_err(|e| format!("{}: {e}", spec.id))?;
            let (ripple, atten) = design::measure(&s, &taps);
            let round = |v: f64| (v * 100.0).round() / 100.0;
            let report = PluginEvent {
                source: 0,
                kind: "flow_probe".into(),
                payload: json!({ "block": spec.id, "probe": "filter", "rate": rate, "taps": taps, "ripple_db": round(ripple), "atten_db": round(atten),
                                 "points": design::response_db(&taps, 512).iter().map(|v| (v * 100.0).round() / 100.0).collect::<Vec<_>>() }),
            };
            let c: Vec<Complex32> = taps.iter().map(|&t| Complex32::new(t, 0.0)).collect();
            // Long filters by fast convolution: the same output for less work.
            let filter = if c.len() > 128 { Filter::Fft(FftFilter::new(&c)) } else { Filter::Direct(Fir::new(c)) };
            (Box::new(Designed { filter, report: Some(report) }), rate)
        }
        "baud_estimator" => {
            let size = (n("size") as usize).clamp(1024, 1 << 20).next_power_of_two();
            let m = if spec.choice("method") == 0 { BaudMethod::Fac } else { BaudMethod::Nonlinear };
            (Box::new(Baud(BaudEstimator::new(m, size, rate))), rate / size as f64)
        }
        "power" => (Box::new(Power(2 << spec.choice("power"))), rate),
        "cyclo" => (Box::new(Cyclo { lag: (n("lag") as usize).clamp(1, 64), past: Vec::new() }), rate),
        "drift" | "power_meter" => {
            let size = (n("size") as usize).clamp(16, 1 << 20);
            let power = if spec.kind == "drift" { Some(1 << spec.choice("power")) } else { None };
            (Box::new(Window { size, power, rate, buf: Vec::with_capacity(size) }), rate / size as f64)
        }
        _ => return crate::bursts::make(spec, rate),
    };
    Ok(b)
}

/// Comma-separated values; None when one does not parse or there are none.
pub(crate) fn list<T>(s: &str, f: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    let v = s.split(',').map(|t| f(t.trim())).collect::<Option<Vec<T>>>()?;
    (!v.is_empty()).then_some(v)
}

/// The signal with its carrier turned to 0 Hz, and the carrier's frequency (Hz).
struct Pll {
    pll: CarrierPll,
    rate: f32,
}
impl Block for Pll {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let (a, b) = outs.split_at_mut(1);
        for &s in &ins[0].c {
            let mut z = [s];
            self.pll.process(&mut z);
            a[0].c.push(z[0]);
            b[0].r.push(self.pll.freq() * self.rate);
        }
    }
}

/// Audio while the CTCSS tone is there (any tone at 0 Hz), silence otherwise.
struct CtcssSquelch {
    det: CtcssDetector,
    tone: f32,
}
impl Block for CtcssSquelch {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = &ins[0].r;
        self.det.process(x);
        let open = self.det.tone().is_some_and(|t| self.tone <= 0.0 || (t - self.tone).abs() < 0.5);
        if open {
            outs[0].r.extend_from_slice(x);
        } else {
            outs[0].r.resize(x.len(), 0.0);
        }
    }
}

struct FfAgc(FeedForwardAgc);
impl Block for FfAgc {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].c);
    }
}

/// Hard bits on the first output; soft bits (> 0 is 1) on the second, when there is one.
struct Decoder(Constellation);
impl Block for Decoder {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let (hard, soft) = outs.split_at_mut(1);
        for &s in &ins[0].c {
            self.0.hard(s, &mut hard[0].b);
            if let Some(o) = soft.first_mut() {
                self.0.soft(s, &mut o.r);
            }
        }
    }
}

/// Non-coherent CPM: low-pass, FM discriminator scaled so the symbols read ±1, ±3 …, the
/// carrier offset taken out (slowly, so runs of one symbol stay), a one-symbol average, then
/// Gardner timing on the real signal.
struct Cpm {
    fir: Fir,
    fm: FmDiscriminator,
    dc: DcBlock,
    avg: Boxcar,
    sync: SymbolSync,
    c: Vec<Complex32>,
    r: Vec<f32>,
}
impl Block for Cpm {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.c.clear();
        self.c.extend_from_slice(&ins[0].c);
        self.fir.process(&mut self.c);
        self.r.clear();
        self.fm.process(&self.c, &mut self.r);
        self.dc.process(&mut self.r);
        self.avg.process(&mut self.r);
        self.c.clear();
        self.c.extend(self.r.iter().map(|&v| Complex32::new(v, 0.0)));
        let mut sym = Vec::new();
        self.sync.process(&self.c, &mut sym);
        outs[0].r.extend(sym.iter().map(|z| z.re));
    }
}

struct Pfb(PfbClockSync);
impl Block for Pfb {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].c);
    }
}

/// Splits each frame into a header of `header` bytes and a payload whose length is the
/// big-endian field of `width` bytes at byte `at`, times `scale`, plus `extra`. Frames too short
/// for their payload are dropped.
struct Demux {
    header: usize,
    at: usize,
    width: usize,
    scale: f64,
    extra: f64,
}
impl Block for Demux {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for f in &ins[0].p {
            let Some(field) = f.get(self.at..self.at + self.width) else { continue };
            let len = field.iter().fold(0u64, |a, &b| a << 8 | b as u64) as f64 * self.scale + self.extra;
            let end = self.header as f64 + len;
            if len < 0.0 || end > f.len() as f64 || self.header > f.len() {
                continue;
            }
            outs[0].p.push(f[..self.header].to_vec());
            outs[1].p.push(f[self.header..end as usize].to_vec());
        }
    }
}

/// The low `k` bits of each input byte, regrouped `l` bits to an output byte.
struct Repack {
    k: u32,
    l: u32,
    lsb: bool,
    bits: Vec<u8>,
}
impl Block for Repack {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &b in &ins[0].b {
            let one = |i: u32| b >> i & 1;
            if self.lsb {
                self.bits.extend((0..self.k).map(one));
            } else {
                self.bits.extend((0..self.k).rev().map(one));
            }
            while self.bits.len() >= self.l as usize {
                let chunk: Vec<u8> = self.bits.drain(..self.l as usize).collect();
                let v = chunk.iter().enumerate().fold(0u8, |a, (i, &bit)| a | bit << if self.lsb { i } else { self.l as usize - 1 - i });
                outs[0].b.push(v);
            }
        }
    }
}

/// Each value through a table; values past its end are dropped.
struct SymbolMap(Vec<u8>);
impl Block for SymbolMap {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].b.extend(ins[0].b.iter().filter_map(|&v| self.0.get(v as usize)));
    }
}

/// Each value to the complex point at that place in the table; values past its end are dropped.
struct ToSymbols(Vec<Complex32>);
impl Block for ToSymbols {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(ins[0].b.iter().filter_map(|&v| self.0.get(v as usize)));
    }
}

enum Filter {
    Direct(Fir),
    Fft(FftFilter),
}

/// The designed filter; it reports its taps and response once, as a `filter` probe.
struct Designed {
    filter: Filter,
    report: Option<PluginEvent>,
}
impl Block for Designed {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], out: &mut ChannelOutput) {
        out.events.extend(self.report.take());
        match &mut self.filter {
            Filter::Direct(f) => {
                outs[0].c.extend_from_slice(&ins[0].c);
                f.process(&mut outs[0].c);
            }
            Filter::Fft(f) => f.process(&ins[0].c, &mut outs[0].c),
        }
    }
}

/// One estimate (baud) per window; 0 when it finds none.
struct Baud(BaudEstimator);
impl Block for Baud {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let o = &mut outs[0].r;
        self.0.push(&ins[0].c, |b| o.push(b.unwrap_or(0.0) as f32));
    }
}

/// x to the power n, magnitude kept: PSK of n phases becomes a carrier at n times its offset.
struct Power(i32);
impl Block for Power {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let n = self.0;
        outs[0].c.extend(ins[0].c.iter().map(|s| Complex32::from_polar(s.norm(), s.arg() * n as f32)));
    }
}

/// x[n] · x*[n − lag]; the last `lag` samples carry over to the next block.
struct Cyclo {
    lag: usize,
    past: Vec<Complex32>,
}
impl Block for Cyclo {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = &ins[0].c;
        if self.past.len() < self.lag {
            self.past.resize(self.lag, Complex32::default());
        }
        let at = |i: usize| if i < self.lag { self.past[i] } else { x[i - self.lag] };
        outs[0].c.extend(x.iter().enumerate().map(|(i, s)| s * at(i).conj()));
        let all: Vec<Complex32> = self.past.iter().chain(x).copied().collect();
        self.past = all[all.len() - self.lag..].to_vec();
    }
}

/// One value per `size` samples: the carrier offset from the line of x to the `power` (Hz, 0 when
/// none), or without a power the mean power (dBFS).
struct Window {
    size: usize,
    power: Option<u32>,
    rate: f64,
    buf: Vec<Complex32>,
}
impl Block for Window {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].c {
            self.buf.push(s);
            if self.buf.len() < self.size {
                continue;
            }
            let v = match self.power {
                Some(n) => sdr_dsp::cyclo::power_line(&self.buf, n, self.rate).map_or(0.0, |l| l.hz / n as f64) as f32,
                None => 10.0 * (self.buf.iter().map(|z| z.norm_sqr()).sum::<f32>() / self.size as f32).max(1e-20).log10(),
            };
            outs[0].r.push(v);
            self.buf.clear();
        }
    }
}
