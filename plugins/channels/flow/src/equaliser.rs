//! SigDigger's inspector blocks: the CMA equaliser (blind, for constant-modulus signals such as
//! PSK) and the symbol recorder (records a run of symbols, shows them as a raster and gives them
//! as text to save), and the inspector graphs that use them.

use crate::blocks::Block;
use crate::{BlockSpec, Buf, Graph};
use num_complex::Complex32;
use sdr_core::PluginEvent;
use sdr_plugin_api::ChannelOutput;
use serde_json::{Value, json};
use std::collections::VecDeque;

type Made = Result<(Box<dyn Block>, f64), String>;

/// Symbols the recorder sends while it records (the raster), at most 15 times a second.
const SHOWN: usize = 1024;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "cma" => {
            let taps = (n("taps") as usize).clamp(1, 127);
            let sps = (n("sps") as usize).clamp(1, 8);
            let mut w = vec![Complex32::default(); taps];
            w[taps / 2] = Complex32::new(1.0, 0.0);
            let cma = Cma { w, x: VecDeque::from(vec![Complex32::default(); taps]), mu: n("mu").clamp(0.0, 0.5) as f32, r2: (n("modulus") * n("modulus")) as f32, sps, phase: 0 };
            (Box::new(cma), rate / sps as f64)
        }
        "symbol_recorder" => {
            let length = (n("length") as usize).clamp(16, 1 << 20);
            let rec = Recorder { id: spec.id.clone(), rate, length, width: (n("width") as usize).clamp(8, 512), symbols: Vec::new(), every: (rate / 15.0).max(1.0) as usize, since: 0, done: false };
            (Box::new(rec), rate)
        }
        _ => return crate::channelize::make(spec, rate),
    };
    Ok(b)
}

/// SigDigger's "Inspect": a graph that takes a measured signal apart, picked by what Identify
/// measured (`sdr_ch_analyser`'s measurements as JSON): PSK (carrier to 0 Hz, AGC, RRC, symbol
/// sync, CMA, Costas, constellation, symbols), FSK (FM, a one-symbol average, clock, slicer) or
/// on/off and ASK (magnitude, average, clock, slicer), each ending in a symbol recorder. Its name
/// and the graph.
pub fn inspector(m: &Value) -> (String, Graph) {
    let f = |k: &str| m[k].as_f64().filter(|v| v.is_finite());
    let baud = f("symbol_rate_baud").or(f("cycle_hz")).filter(|&b| b >= 1.0).unwrap_or(1_200.0);
    let shift = f("fsk_shift_hz").filter(|&s| s > 0.0);
    let wide = f("occupied_bw_hz").unwrap_or(0.0).max(4.0 * shift.unwrap_or(0.0));
    let rate = (16.0 * baud).max(2.0 * wide).clamp(1_000.0, f("sample_rate_hz").unwrap_or(2.5e6).max(1_000.0));
    let sps = (rate / baud).round().max(1.0);
    let pos = |i: usize| json!([10 + 155 * (i % 3), 20 + 80 * (i / 3)]);
    let (name, chain, extra) = if let Some(order) = m["psk_order"].as_u64().filter(|o| [2, 4, 8].contains(o)) {
        let ty = match order {
            2 => "bpsk",
            4 => "qpsk",
            _ => "8psk",
        };
        let chain = vec![
            ("shift", json!({ "kind": "shift", "params": { "freq_hz": f("carrier_offset_hz").unwrap_or(0.0) } })),
            ("agc", json!({ "kind": "complex_agc", "params": {} })),
            ("rrc", json!({ "kind": "rrc", "params": { "baud": baud, "rolloff": 0.35 } })),
            ("sync", json!({ "kind": "symbol_sync", "params": { "baud": baud } })),
            ("cma", json!({ "kind": "cma", "params": { "taps": 11, "sps": 1 } })),
            ("costas", json!({ "kind": "costas", "params": { "order": ty } })),
            ("decide", json!({ "kind": "constellation_decoder", "params": { "type": ty } })),
            ("symbols", json!({ "kind": "repack", "params": { "k": 1, "l": order.trailing_zeros() } })),
        ];
        (format!("{} at {baud:.0} Bd", ty.to_uppercase()), chain, vec![("constellation", "constellation", "costas"), ("spectrum", "spectrum", "shift")])
    } else if let Some(shift) = shift {
        let levels: Vec<f64> = m["freq_levels_hz"].as_array().into_iter().flatten().take(2).filter_map(|c| c["us"].as_f64()).collect();
        let centre = if levels.len() == 2 { (levels[0] + levels[1]) / 2.0 } else { 0.0 };
        let chain = vec![
            ("shift", json!({ "kind": "shift", "params": { "freq_hz": centre } })),
            ("fm", json!({ "kind": "fm_demod", "params": { "deviation_hz": shift / 2.0 } })),
            ("average", json!({ "kind": "moving_average", "params": { "length": sps } })),
            ("clock", json!({ "kind": "clock_recovery", "params": { "baud": baud } })),
            ("symbols", json!({ "kind": "slicer", "params": {} })),
        ];
        (format!("2-FSK at {baud:.0} Bd, {shift:.0} Hz shift"), chain, vec![("eye", "eye", "average"), ("levels", "histogram", "clock")])
    } else {
        let chain = vec![
            ("magnitude", json!({ "kind": "complex_to", "params": { "part": "magnitude" } })),
            ("average", json!({ "kind": "moving_average", "params": { "length": sps } })),
            ("dc", json!({ "kind": "dc_block", "params": { "cutoff_hz": (baud / 100.0).clamp(0.1, 1_000.0) } })),
            ("clock", json!({ "kind": "clock_recovery", "params": { "baud": baud } })),
            ("symbols", json!({ "kind": "slicer", "params": {} })),
        ];
        (format!("on/off at {baud:.0} Bd"), chain, vec![("scope", "scope", "average"), ("levels", "histogram", "clock")])
    };
    let mut blocks = vec![json!({ "id": "iq", "kind": "iq_in", "params": { "rate_hz": rate }, "pos": pos(0) })];
    let mut edges = Vec::new();
    let mut prev = "iq";
    for (id, mut b) in chain {
        b["id"] = id.into();
        b["pos"] = pos(blocks.len());
        blocks.push(b);
        edges.push(json!([prev, 0, id, 0]));
        prev = id;
    }
    blocks.push(json!({ "id": "recorder", "kind": "symbol_recorder", "params": { "length": 4_096, "width": 64 }, "pos": pos(blocks.len()) }));
    edges.push(json!([prev, 0, "recorder", 0]));
    for (id, kind, from) in extra {
        blocks.push(json!({ "id": id, "kind": kind, "params": { "baud": baud }, "pos": pos(blocks.len()) }));
        edges.push(json!([from, 0, id, 0]));
    }
    (name, serde_json::from_value(json!({ "blocks": blocks, "edges": edges })).unwrap_or_default())
}

/// Constant-modulus equaliser (Godard, p = 2): y = wᴴx once per `sps` samples, then
/// w += μ·x·e* with e = y(R² − |y|²), which pulls |y| to R whatever the carrier's phase.
struct Cma {
    w: Vec<Complex32>,
    /// The newest sample first.
    x: VecDeque<Complex32>,
    mu: f32,
    r2: f32,
    sps: usize,
    phase: usize,
}
impl Block for Cma {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        for &s in &ins[0].c {
            self.x.pop_back();
            self.x.push_front(if s.is_finite() { s } else { Complex32::default() });
            self.phase += 1;
            if self.phase < self.sps {
                continue;
            }
            self.phase = 0;
            let y: Complex32 = self.w.iter().zip(&self.x).map(|(w, x)| w.conj() * x).sum();
            let e = y * (self.r2 - y.norm_sqr());
            for (w, x) in self.w.iter_mut().zip(&self.x) {
                *w += self.mu * x * e.conj();
            }
            // A step too large blows the taps up: start again from a centre spike.
            if !self.w.iter().all(|w| w.is_finite() && w.norm_sqr() < 1e6) {
                let mid = self.w.len() / 2;
                self.w.iter_mut().enumerate().for_each(|(i, w)| *w = Complex32::new(f32::from(u8::from(i == mid)), 0.0));
            }
            outs[0].c.push(if y.is_finite() { y } else { Complex32::default() });
        }
    }
}

/// Records `length` symbols (each byte a symbol, as a slicer or constellation decoder gives
/// them), sending the latest as a raster while it records and all of them as text (one hex digit
/// each, `?` above 15) once full; a rebuild of the graph records again.
struct Recorder {
    id: String,
    rate: f64,
    length: usize,
    width: usize,
    symbols: Vec<u8>,
    every: usize,
    since: usize,
    done: bool,
}
impl Block for Recorder {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        if self.done {
            return;
        }
        let b = &ins[0].b;
        let take = b.len().min(self.length - self.symbols.len());
        self.symbols.extend(&b[..take]);
        self.since += take;
        let full = self.symbols.len() == self.length;
        if self.since < self.every && !full || self.symbols.is_empty() {
            return;
        }
        self.since = 0;
        let shown = &self.symbols[self.symbols.len().saturating_sub(SHOWN)..];
        let skip = shown.len() % self.width;
        let mut p = json!({ "block": self.id, "probe": "symbols", "rate": self.rate, "width": self.width, "count": self.symbols.len(), "length": self.length, "points": shown[skip..] });
        if full {
            self.done = true;
            p["text"] = self.symbols.iter().map(|&s| char::from_digit(s.into(), 16).unwrap_or('?')).collect::<String>().into();
        }
        out.events.push(PluginEvent { source: 0, kind: "flow_probe".into(), payload: p });
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{cplx, runs, spec};
    use crate::{Buf, blocks};
    use num_complex::Complex32;
    use sdr_plugin_api::ChannelOutput;
    use serde_json::json;

    /// QPSK at one sample a symbol through a channel with an echo and a turned carrier.
    fn qpsk_with_echo(n: usize) -> Vec<Complex32> {
        let mut x = 0x1357_9BDFu32;
        let sym: Vec<Complex32> = (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                Complex32::from_polar(1.0, std::f32::consts::FRAC_PI_4 * (2 * (x % 4) + 1) as f32)
            })
            .collect();
        let (h0, h1) = (Complex32::from_polar(1.0, 0.7), Complex32::new(0.35, 0.2));
        (0..n).map(|i| h0 * sym[i] + if i > 0 { h1 * sym[i - 1] } else { Complex32::default() }).collect()
    }

    /// How far the modulus strays from 1: the mean of (|y|² − 1)².
    fn dispersion(y: &[Complex32]) -> f32 {
        y.iter().map(|s| (s.norm_sqr() - 1.0).powi(2)).sum::<f32>() / y.len() as f32
    }

    #[test]
    fn cma_opens_the_eye_of_qpsk_through_an_echo() {
        let x = qpsk_with_echo(20_000);
        let before = dispersion(&x[10_000..]);
        let chunks: Vec<[Buf; 1]> = x.chunks(1_000).map(|c| [cplx(c)]).collect();
        let ins: Vec<&[Buf]> = chunks.iter().map(|c| c.as_slice()).collect();
        let y: Vec<Complex32> = runs("cma", json!({ "taps": 7, "mu": 0.01 }), 2_400.0, &ins).into_iter().flat_map(|mut o| o.remove(0).c).collect();
        assert_eq!(y.len(), x.len());
        let after = dispersion(&y[10_000..]);
        assert!(before > 0.1 && after < 0.01, "dispersion {before} before, {after} after");
        // Two samples a symbol in, one out.
        assert_eq!(runs("cma", json!({ "sps": 2 }), 4_800.0, &[&[cplx(&x[..100])]])[0][0].c.len(), 50);
        assert_eq!(blocks::make(&spec("cma", json!({ "sps": 2 })), 4_800.0).unwrap().1, 2_400.0);
    }

    #[test]
    fn cma_stays_finite_on_bad_input() {
        let mut x = vec![Complex32::new(f32::NAN, 0.0), Complex32::new(1e30, -1e30)];
        x.extend(vec![Complex32::default(); 100]);
        x.extend(qpsk_with_echo(200));
        let y = runs("cma", json!({ "mu": 0.5 }), 1e3, &[&[cplx(&x)]]).remove(0).remove(0).c;
        assert!(y.iter().all(|s| s.is_finite()), "{y:?}");
    }

    /// The inspector picks PSK, FSK or on/off from the measurements; each graph checks, and the
    /// QPSK one records the symbols of a QPSK signal.
    #[test]
    fn inspector_graphs_check_and_record_symbols() {
        let cases = [
            (json!({ "psk_order": 4, "symbol_rate_baud": 2_400.0, "carrier_offset_hz": 0.0, "sample_rate_hz": 48_000.0 }), "QPSK at 2400 Bd"),
            (json!({ "fsk_shift_hz": 1_000.0, "symbol_rate_baud": 1_200.0, "freq_levels_hz": [{ "us": -500.0 }, { "us": 500.0 }] }), "2-FSK at 1200 Bd, 1000 Hz shift"),
            (json!({ "symbol_rate_baud": 300.0 }), "on/off at 300 Bd"),
            // Bad or empty measurements still give a graph that runs.
            (json!({}), "on/off at 1200 Bd"),
            (json!({ "psk_order": 3, "symbol_rate_baud": -5.0, "occupied_bw_hz": "wide" }), "on/off at 1200 Bd"),
        ];
        for (m, want) in &cases {
            let (name, g) = super::inspector(m);
            assert_eq!(name, *want);
            crate::check(&g).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        let (_, g) = super::inspector(&cases[0].0);
        let mut x = 0x2468_ACE1u32;
        let bits: Vec<bool> = (0..12_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x & 1 == 1
            })
            .collect();
        let iq = crate::tests::sdr_ch_wxsat_like_qpsk(&bits, 48_000.0, 2_400.0);
        let mut f = crate::Flow::new(g, 48_000.0).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4_096) {
            f.process(c, &mut out);
        }
        let rec = out.events.iter().rev().find(|e| e.payload["block"] == "recorder").expect("symbols");
        let text = rec.payload["text"].as_str().expect("full");
        assert_eq!(text.len(), 4_096);
        assert!(text.chars().all(|c| "0123".contains(c)) && "0123".chars().all(|c| text.contains(c)), "{}", &text[..64]);
    }

    #[test]
    fn symbol_recorder_records_shows_and_gives_text() {
        let (mut b, _) = blocks::make(&spec("symbol_recorder", json!({ "length": 20, "width": 8 })), 1_200.0).unwrap();
        let mut run = |sym: &[u8]| {
            let mut out = ChannelOutput::default();
            b.work(&[], &[&Buf { b: sym.to_vec(), ..Default::default() }], &mut [], &mut out);
            out.events.into_iter().map(|e| e.payload).collect::<Vec<_>>()
        };
        assert!(run(&[0, 1, 2]).is_empty(), "under 1/15 s of symbols: nothing yet");
        let ev = run(&[3; 100]);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["text"], format!("012{}", "3".repeat(17)));
        assert_eq!((ev[0]["count"].as_u64(), ev[0]["points"].as_array().unwrap().len()), (Some(20), 16), "whole rows of 8");
        assert!(run(&[1; 500]).is_empty(), "full: done");
        // Values above 15 are '?'; an empty input sends nothing.
        let (mut b, _) = blocks::make(&spec("symbol_recorder", json!({ "length": 16 })), 1_200.0).unwrap();
        let mut out = ChannelOutput::default();
        b.work(&[], &[&Buf::default()], &mut [], &mut out);
        assert!(out.events.is_empty());
        b.work(&[], &[&Buf { b: [15, 16, 255].repeat(6), ..Default::default() }], &mut [], &mut out);
        assert_eq!(out.events[0].payload["text"], "f??f??f??f??f??f");
    }
}
