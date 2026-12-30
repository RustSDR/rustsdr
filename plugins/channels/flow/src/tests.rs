use super::*;
use serde_json::json;
use std::f32::consts::TAU;

fn graph(v: Value) -> Graph {
    serde_json::from_value(v).unwrap()
}

fn example(name: &str) -> Graph {
    examples().into_iter().find(|e| e.0.starts_with(name)).unwrap().1
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&FlowPlugin);
}

/// The host is asked for the highest rate a Receiver IQ wants, and for the least with none.
#[test]
fn asks_the_host_for_its_receiver_rate() {
    let g = json!({
        "blocks": [{ "id": "a", "kind": "iq_in", "params": { "rate_hz": 96000 } }, { "id": "b", "kind": "iq_in", "params": { "rate_hz": "r * 2" } }],
        "variables": [{ "name": "r", "value": 125000 }]
    });
    assert_eq!(FlowPlugin.sample_rate_for(&g), Some(250_000.0));
    assert_eq!(FlowPlugin.sample_rate_for(&json!({ "blocks": [{ "id": "s", "kind": "signal_source" }] })), Some(48_000.0));
    assert_eq!(FlowPlugin.sample_rate_for(&json!({ "blocks": [{ "id": "a", "kind": "iq_in", "params": { "rate_hz": 8000 } }] })), Some(48_000.0));
    assert_eq!(FlowPlugin.sample_rate_for(&json!("not a graph")), None);
}

#[test]
fn examples_load_and_check() {
    assert_eq!(examples().len(), 3);
    for (name, g) in examples() {
        check(&g).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// Every block and parameter explains itself in plain words, and every example says what it does.
#[test]
fn every_block_and_parameter_has_help() {
    for k in KINDS {
        assert!(k.help.chars().count() >= 60, "{}: help shorter than 60 characters", k.id);
        for p in k.params {
            assert!(!p.help.is_empty(), "{}: parameter {} has no help", k.id, p.key);
        }
    }
    let names = examples().into_iter().map(|e| e.0).chain(decoder_graphs().into_iter().map(|d| d.1));
    for name in names {
        assert!(!example_about(name).is_empty(), "{name}: no description");
    }
}

/// Blocks run sources first whatever order the list has them in.
#[test]
fn runs_in_topological_order() {
    let g = graph(json!({
        "blocks": [
            { "id": "out", "kind": "scope" },
            { "id": "fm", "kind": "fm_demod" },
            { "id": "iq", "kind": "iq_in" },
        ],
        "edges": [["fm", 0, "out", 0], ["iq", 0, "fm", 0]]
    }));
    assert_eq!(check(&g).unwrap().0, vec![2, 1, 0]);
}

#[test]
fn rejects_bad_graphs() {
    let err = |v: Value| check(&graph(v)).unwrap_err();
    let iq = json!({ "id": "iq", "kind": "iq_in" });
    let e = err(json!({ "blocks": [iq, { "id": "s", "kind": "scope" }], "edges": [["iq", 0, "s", 0]] }));
    assert!(e.contains("complex output into a real input"), "{e}");
    assert!(e.contains("Complex to real"), "the hint names a converter: {e}");
    let e = err(json!({ "blocks": [{ "id": "fm", "kind": "fm_demod" }] }));
    assert!(e.contains("not connected") && e.contains("to fm's input dot"), "{e}");
    let e = err(json!({ "blocks": [iq, { "id": "sum", "kind": "add" }], "edges": [["iq", 0, "sum", 0]] }));
    assert!(e.contains("input 2 of 2 is not connected"), "{e}");
    let e = err(json!({ "blocks": [{ "id": "x", "kind": "warp_drive" }] }));
    assert!(e.contains("unknown block kind"), "{e}");
    let e = err(json!({
        "blocks": [{ "id": "a", "kind": "math" }, { "id": "b", "kind": "math" }],
        "edges": [["a", 0, "b", 0], ["b", 0, "a", 0]]
    }));
    assert!(e.contains("loop"), "{e}");
    let e = err(json!({
        "blocks": [iq, { "id": "x", "kind": "shift" }, { "id": "y", "kind": "shift" }],
        "edges": [["iq", 0, "y", 0], ["x", 0, "y", 0], ["iq", 0, "x", 0]]
    }));
    assert!(e.contains("connected twice"), "{e}");
    assert!(FlowPlugin.create(json!({ "blocks": [{ "id": "x", "kind": "nope" }] }), 48e3).is_err());
}

/// Receiver IQ ➡ FM demod: a carrier 1 kHz up reads 1.0 with a 1 kHz deviation.
#[test]
fn two_block_chain() {
    let g = graph(json!({
        "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "fm", "kind": "fm_demod", "params": { "deviation_hz": 1000 } }],
        "edges": [["iq", 0, "fm", 0]]
    }));
    let mut f = Flow::new(g, 48_000.0).unwrap();
    let iq: Vec<Complex32> = (0..4800).map(|i| Complex32::from_polar(1.0, TAU * 1000.0 * i as f32 / 48_000.0)).collect();
    f.process(&iq, &mut ChannelOutput::default());
    let fm = &f.nodes[1].outs[0].r;
    assert_eq!(fm.len(), 4800);
    assert!(fm[100..].iter().all(|v| (v - 1.0).abs() < 1e-3), "{:?}", &fm[100..110]);
    assert_eq!(f.rates()["fm"], 48_000.0);
}

/// The AFSK1200 example decodes the frame the APRS decoder's test sends, over FM with noise.
#[test]
fn afsk1200_example_decodes_the_aprs_test_frame() {
    use sdr_ch_aprs::synth::{afsk_audio, frame};
    let f = frame("OZ1ABC-9", "APRS", &["WIDE1-1"], "!5540.12N/01234.56E>Driving around");
    let rate = 96_000.0f32;
    let audio = afsk_audio(&f, rate);
    let (mut ph, mut x) = (0f32, 1u32);
    let iq: Vec<Complex32> = std::iter::repeat_n(0.0, 4000)
        .chain(audio.iter().copied())
        .chain(std::iter::repeat_n(0.0, 4000))
        .map(|a| {
            ph += TAU * 3_000.0 * a * 2.0 / rate;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.2;
            Complex32::from_polar(1.0, ph) + Complex32::new(n, -n)
        })
        .collect();
    let settings = serde_json::to_value(example("AFSK1200")).unwrap();
    let mut ch = FlowPlugin.create(settings, rate as f64).unwrap();
    let mut out = ChannelOutput::default();
    for chunk in iq.chunks(4096) {
        ch.process(chunk, &mut out);
    }
    let texts: Vec<&Value> = out.events.iter().filter(|e| e.kind == "flow_text").map(|e| &e.payload["text"]).collect();
    assert_eq!(texts, vec!["OZ1ABC-9>APRS,WIDE1-1:!5540.12N/01234.56E>Driving around"]);
    // The eye and scope probes: at most 15 updates a second each, at most 1024 points.
    let probes: Vec<_> = out.events.iter().filter(|e| e.kind == "flow_probe").collect();
    let secs = iq.len() as f64 / rate as f64;
    for name in ["eye", "scope"] {
        let n = probes.iter().filter(|p| p.payload["probe"] == name).count();
        assert!(n >= 1 && n as f64 <= 15.0 * secs + 1.0, "{name}: {n} in {secs} s");
    }
    assert!(probes.iter().all(|p| p.payload["points"].as_array().unwrap().len() <= 1024));
}

/// The NFM example plays a 1 kHz FM tone and shows it in its probes.
#[test]
fn nfm_example_plays_audio() {
    let rate = 240_000.0;
    let mut ch = FlowPlugin.create(serde_json::to_value(example("NFM")).unwrap(), rate).unwrap();
    let mut ph = 0f32;
    let iq: Vec<Complex32> = (0..240_000)
        .map(|i| {
            ph += TAU * 3_000.0 * (TAU * 1000.0 * i as f32 / rate as f32).sin() / rate as f32;
            Complex32::from_polar(0.5, ph)
        })
        .collect();
    let mut out = ChannelOutput::default();
    for chunk in iq.chunks(8192) {
        ch.process(chunk, &mut out);
    }
    assert_eq!(ch.audio_rate(), Some(AUDIO_RATE));
    assert!((out.audio.len() as f64 - AUDIO_RATE).abs() < 1000.0, "{}", out.audio.len());
    let rms = (out.audio[4800..].iter().map(|s| s * s).sum::<f32>() / (out.audio.len() - 4800) as f32).sqrt();
    // 3 kHz deviation over a 5 kHz scale at volume 0.5: a sine of amplitude 0.3.
    assert!((rms - 0.3 / 2f32.sqrt()).abs() < 0.03, "{rms}");
    for probe in ["spectrum", "scope"] {
        assert!(out.events.iter().any(|e| e.payload["probe"] == probe), "no {probe}");
    }
}

/// Settings are the graph: they round-trip through JSON, and a new parameter takes effect without
/// a rebuild of the rest while a new rate rebuilds the whole graph.
#[test]
fn settings_round_trip_and_live_parameters() {
    for (_, g) in examples() {
        let v = serde_json::to_value(&g).unwrap();
        let ch = FlowPlugin.create(v.clone(), 96_000.0).unwrap();
        assert_eq!(ch.settings(), v);
        let back: Graph = serde_json::from_value(serde_json::from_str::<Value>(&v.to_string()).unwrap()).unwrap();
        assert_eq!(back, g);
    }
    let mut f = Flow::new(example("NFM"), 96_000.0).unwrap();
    let mut g = example("NFM");
    g.blocks[2].params.insert("threshold_db".into(), json!(-20.0));
    g.blocks[0].pos = [5.0, 5.0];
    f.update(g.clone()).unwrap();
    assert_eq!(f.graph, g);
    assert_eq!(f.rates()["iq"], 48_000.0);
    g.blocks[0].params.insert("rate_hz".into(), json!(24_000.0));
    f.update(g).unwrap();
    assert_eq!(f.rates()["audio"], 24_000.0);
    let mut bad = example("NFM");
    bad.edges.pop();
    bad.edges.push(("iq".into(), 0, "scope".into(), 0));
    assert!(f.update(bad).is_err());
}

/// Seeded xorshift.
pub(crate) fn rng(seed: u32) -> impl FnMut() -> u32 {
    let mut x = seed;
    move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    }
}

/// Outputs of block `id` from running `g` over `iq` in chunks, with the channel output.
fn run_and_tap(g: Graph, rate: f64, iq: &[Complex32], id: &str) -> (Vec<Complex32>, Vec<u8>, ChannelOutput) {
    let mut f = Flow::new(g, rate).unwrap();
    let k = f.order.iter().position(|&i| f.flat.blocks[i].id == id).unwrap();
    let (mut c, mut b, mut out) = (Vec::new(), Vec::new(), ChannelOutput::default());
    for chunk in iq.chunks(4096) {
        f.process(chunk, &mut out);
        c.extend_from_slice(&f.nodes[k].outs[0].c);
        b.extend_from_slice(&f.nodes[k].outs[0].b);
    }
    (c, b, out)
}

/// The "QPSK by hand" example locks on a weak RRC-shaped QPSK signal 700 Hz off with noise: the
/// symbols out of the Costas loop sit on the diagonals and the slicer gives back the sent bits
/// (up to the quarter-turn ambiguity every Costas loop has).
#[test]
fn qpsk_example_locks_on_a_synthetic_signal() {
    let (rate, baud) = (96_000.0, 4800.0);
    let sps = (rate / baud) as usize;
    let mut r = rng(7);
    let bits: Vec<(bool, bool)> = (0..4000).map(|_| (r() & 1 == 1, r() & 1 == 1)).collect();
    let mut iq: Vec<Complex32> = bits
        .iter()
        .flat_map(|&(i, q)| {
            let s = Complex32::new(if i { 1.0 } else { -1.0 }, if q { 1.0 } else { -1.0 }) * sps as f32;
            std::iter::once(s).chain(std::iter::repeat_n(Complex32::default(), sps - 1))
        })
        .collect();
    let taps = sdr_dsp::rrc_taps(sps as f32, 0.35, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
    sdr_dsp::Fir::new(taps).process(&mut iq);
    let mut n = rng(3);
    let mut u = move || (n() as f32 / u32::MAX as f32 - 0.5) * 0.01;
    for (k, s) in iq.iter_mut().enumerate() {
        *s = *s * Complex32::from_polar(0.02, TAU * 700.0 * k as f32 / rate as f32 + 1.0) + Complex32::new(u(), u());
    }
    let g = example("QPSK");
    let (syms, _, out) = run_and_tap(g.clone(), rate, &iq, "costas");
    assert!((syms.len() as f64 - bits.len() as f64).abs() < 50.0, "{}", syms.len());
    let tail = &syms[syms.len() - 1000..];
    let off_diagonal = |s: &Complex32| {
        let a = (s.arg() - TAU / 8.0).rem_euclid(TAU / 4.0);
        a.min(TAU / 4.0 - a)
    };
    let on_diagonal = tail.iter().filter(|s| off_diagonal(s) < 0.3).count();
    assert!(on_diagonal >= 995, "{on_diagonal} of 1000 locked");
    // The bits: some lag, and one of the four rotations (each swaps and flips I and Q).
    let (_, got, _) = run_and_tap(g, rate, &iq, "slicer");
    let sent: Vec<u8> = bits.iter().flat_map(|&(i, q)| [u8::from(i), u8::from(q)]).collect();
    let rot = |p: &[u8], k: usize| -> [u8; 2] {
        let (mut i, mut q) = (p[0], p[1]);
        for _ in 0..k {
            (i, q) = (1 - q, i);
        }
        [i, q]
    };
    // The last symbols are cut short by the end of the signal: leave them out.
    let tail = &got[got.len() - 2040..got.len() - 40];
    let found = (0..200).step_by(2).any(|lag| {
        let start = sent.len() - 2040 - lag;
        (0..4).any(|k| tail.chunks(2).zip(sent[start..].chunks(2)).all(|(g, s)| rot(g, k) == [s[0], s[1]]))
    });
    assert!(found, "slicer bits do not match the sent bits");
    for probe in ["constellation", "histogram", "bit_raster", "spectrum"] {
        assert!(out.events.iter().any(|e| e.payload["probe"] == probe), "no {probe}");
    }
    let raster = out.events.iter().rev().find(|e| e.payload["probe"] == "bit_raster").unwrap();
    assert_eq!(raster.payload["points"].as_array().unwrap().len() % 64, 0);
    let hist = out.events.iter().rev().find(|e| e.payload["probe"] == "histogram").unwrap();
    // QPSK's I after the Costas loop: two clear peaks, nothing in the middle.
    let h: Vec<u64> = hist.payload["points"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(h.len(), 64);
    assert!(h[28..36].iter().sum::<u64>() * 50 < h.iter().sum::<u64>(), "{h:?}");
}

/// The blocks lifted out of the decoders: FSK demod gives back the symbols, PSK demod the QPSK
/// soft bits; Hilbert, IQ balance and the FFT low-pass build and run in a chain.
#[test]
fn demod_and_filter_blocks_run_in_a_graph() {
    let rate = 96_000.0;
    let mut r = rng(9);
    let syms: Vec<bool> = (0..800).map(|i| if i < 64 { i % 2 == 0 } else { r() & 1 == 1 }).collect();
    let mut ph = 0f32;
    let iq: Vec<Complex32> = syms
        .iter()
        .flat_map(|&s| std::iter::repeat_n(s, 20))
        .map(|s| {
            ph += TAU * if s { 2400.0 } else { -2400.0 } / rate as f32;
            Complex32::from_polar(1.0, ph)
        })
        .collect();
    let g = graph(json!({
        "blocks": [
            { "id": "iq", "kind": "iq_in", "params": { "rate_hz": 96000 } },
            { "id": "bal", "kind": "iq_balance" },
            { "id": "lp", "kind": "fft_low_pass", "params": { "cutoff_hz": 10000, "taps": 255 } },
            { "id": "fsk", "kind": "fsk_demod", "params": { "baud": 4800, "deviation_hz": 2400 } },
            { "id": "raster", "kind": "bit_raster" },
            { "id": "re", "kind": "complex_to", "params": { "part": "real" } },
            { "id": "hil", "kind": "hilbert" },
            { "id": "c", "kind": "constellation" },
        ],
        "edges": [["iq", 0, "bal", 0], ["bal", 0, "lp", 0], ["lp", 0, "fsk", 0], ["fsk", 0, "raster", 0],
                  ["iq", 0, "re", 0], ["re", 0, "hil", 0], ["hil", 0, "c", 0]]
    }));
    let (_, got, _) = run_and_tap(g.clone(), rate, &iq, "fsk");
    let want = &syms[200..700];
    assert!(got.windows(500).any(|w| w.iter().zip(want).all(|(&a, &b)| (a == 1) == b)), "{} symbols", got.len());
    // The FM tone's real part through Hilbert is the tone again: constant magnitude.
    let (c, _, _) = run_and_tap(g, rate, &iq, "hil");
    assert!(c[2000..].iter().all(|s| (s.norm() - 1.0).abs() < 0.1));

    let mut r = rng(5);
    let bits: Vec<bool> = (0..2000).map(|_| r() & 1 == 1).collect();
    let mut wx = sdr_ch_wxsat_like_qpsk(&bits, rate, 9600.0);
    wx.iter_mut().for_each(|s| *s *= 0.1);
    let g = graph(json!({
        "blocks": [{ "id": "iq", "kind": "iq_in", "params": { "rate_hz": 96000 } }, { "id": "psk", "kind": "psk_demod", "params": { "baud": 9600 } }],
        "edges": [["iq", 0, "psk", 0]]
    }));
    let mut f = Flow::new(g, rate).unwrap();
    let mut soft = Vec::new();
    for chunk in wx.chunks(4096) {
        f.process(chunk, &mut ChannelOutput::default());
        soft.extend_from_slice(&f.nodes[1].outs[0].r);
    }
    assert_eq!(f.rates()["psk"], 19_200.0);
    assert!((soft.len() as f64 - 2.0 * 1000.0).abs() < 20.0, "{}", soft.len());
    // Locked: the soft bits are well away from zero.
    assert!(soft[1000..].iter().all(|v| v.abs() > 0.3), "{:?}", &soft[1000..1010]);
}

/// QPSK at `baud` shaped like Meteor LRPT (RRC, roll-off 0.6), two bits a symbol.
pub(crate) fn sdr_ch_wxsat_like_qpsk(bits: &[bool], rate: f64, baud: f64) -> Vec<Complex32> {
    let sps = (rate / baud) as usize;
    let mut x: Vec<Complex32> = bits
        .chunks(2)
        .flat_map(|p| {
            let s = Complex32::new(if p[0] { 1.0 } else { -1.0 }, if p[1] { 1.0 } else { -1.0 }) * sps as f32;
            std::iter::once(s).chain(std::iter::repeat_n(Complex32::default(), sps - 1))
        })
        .collect();
    let taps = sdr_dsp::rrc_taps(sps as f32, 0.6, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
    sdr_dsp::Fir::new(taps).process(&mut x);
    x
}

pub(crate) fn spec(kind: &str, params: Value) -> BlockSpec {
    BlockSpec { id: "b".into(), kind: kind.into(), params: serde_json::from_value(params).unwrap(), pos: [0.0; 2] }
}

/// One block of `kind` at `rate`, run on `ins` (one buffer per input) in turn; its outputs per run.
pub(crate) fn runs(kind: &str, params: Value, rate: f64, ins: &[&[Buf]]) -> Vec<Vec<Buf>> {
    let (mut b, _) = blocks::make(&spec(kind, params), rate).unwrap();
    ins.iter()
        .map(|ins| {
            let mut outs: Vec<Buf> = (0..kind_of(kind).unwrap().outputs.len()).map(|_| Buf::default()).collect();
            b.work(&[], &ins.iter().collect::<Vec<_>>(), &mut outs, &mut ChannelOutput::default());
            outs
        })
        .collect()
}

/// One run of one block; its first output.
pub(crate) fn one(kind: &str, params: Value, rate: f64, ins: &[Buf]) -> Buf {
    runs(kind, params, rate, &[ins]).remove(0).remove(0)
}

pub(crate) fn bits(b: &[u8]) -> Buf {
    Buf { b: b.to_vec(), ..Buf::default() }
}
pub(crate) fn real(r: &[f32]) -> Buf {
    Buf { r: r.to_vec(), ..Buf::default() }
}
pub(crate) fn cplx(c: &[Complex32]) -> Buf {
    Buf { c: c.to_vec(), ..Buf::default() }
}
pub(crate) fn frames(p: &[&[u8]]) -> Buf {
    Buf { p: p.iter().map(|f| f.to_vec()).collect(), ..Buf::default() }
}
fn to_bits(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|&b| (0..8).rev().map(move |i| b >> i & 1)).collect()
}
fn c(re: f32) -> Complex32 {
    Complex32::new(re, 0.0)
}

#[test]
fn access_code_descrambler_differential_and_packing() {
    // The code with one bit wrong is found; with two it is not.
    let mut code = to_bits(&[0x1A, 0xCF]);
    code[3] ^= 1;
    let stream: Vec<u8> = [&[1, 0, 1, 1, 0][..], &code, &to_bits(&[0xAB, 0xCD]), &[1, 1]].concat();
    let p = json!({ "code": "0x1ACF", "errors": 1, "length": 2 });
    assert_eq!(one("access_code", p.clone(), 1.0, &[bits(&stream)]).p, vec![vec![0xAB, 0xCD]]);
    // The frame may arrive over several blocks.
    let (a, b) = stream.split_at(20);
    let r = runs("access_code", p, 1.0, &[&[bits(a)], &[bits(b)]]);
    assert_eq!(r[1][0].p, vec![vec![0xAB, 0xCD]]);
    code[5] ^= 1;
    let stream: Vec<u8> = [&code[..], &to_bits(&[0xAB, 0xCD])].concat();
    assert!(one("access_code", json!({ "code": "0x1ACF", "errors": 1, "length": 2 }), 1.0, &[bits(&stream)]).p.is_empty());
    // Bits work as well as hex; a code that is neither is refused.
    let got = one("access_code", json!({ "code": "0110", "length": 1 }), 1.0, &[bits(&[0, 1, 1, 0, 1, 1, 1, 1, 0, 0, 0, 0])]);
    assert_eq!(got.p, vec![vec![0xF0]]);
    assert!(blocks::make(&spec("access_code", json!({ "code": "0xZZ" })), 1.0).is_err());

    // G3RUH: an impulse comes out at 0, 12 and 17 bits.
    let mut impulse = vec![0u8; 30];
    impulse[0] = 1;
    let out = one("descrambler", json!({}), 1.0, &[bits(&impulse)]).b;
    assert_eq!(out.iter().enumerate().filter(|(_, b)| **b == 1).map(|(i, _)| i).collect::<Vec<_>>(), vec![0, 12, 17]);

    assert_eq!(one("diff_decode", json!({}), 1.0, &[bits(&[1, 1, 0, 0, 1])]).b, vec![1, 0, 1, 0, 1]);

    let b = to_bits(&[0xA5, 0x3C, 0xFF]);
    assert_eq!(one("pack", json!({ "length": 2 }), 1.0, &[bits(&b)]).p, vec![vec![0xA5, 0x3C]]);
    assert_eq!(one("pack", json!({ "length": 1, "order": "lsb first" }), 1.0, &[bits(&b[..8])]).p, vec![vec![0xA5]]);
    assert_eq!(one("unpack", json!({}), 1.0, &[frames(&[&[0xA5, 0x3C]])]).b, b[..16]);
    assert_eq!(one("unpack", json!({ "order": "lsb first" }), 1.0, &[frames(&[&[0x01]])]).b, vec![1, 0, 0, 0, 0, 0, 0, 0]);
}

/// The CCSDS K=7 code: 400 bits encoded, 12 coded bits flipped, decoded back over two blocks.
#[test]
fn viterbi_corrects_a_known_stream() {
    let data: Vec<u8> = (0..400u32).map(|i| ((i * 7919) >> 3 & 1) as u8).collect();
    let mut sr = 0u8;
    let mut soft: Vec<f32> = data
        .iter()
        .flat_map(|&b| {
            sr = (sr << 1 | b) & 0x7F;
            [0x4F, 0x6D].map(|g: u8| if (sr & g).count_ones() & 1 == 1 { 1.0 } else { -1.0 })
        })
        .collect();
    for k in (0..12).map(|k| 7 + k * 61) {
        soft[k] = -soft[k];
    }
    let (a, b) = soft.split_at(301);
    let r = runs("viterbi", json!({}), 9600.0, &[&[real(a)], &[real(b)]]);
    let got: Vec<u8> = r.iter().flat_map(|o| o[0].b.clone()).collect();
    assert_eq!(got.len(), 400 - 96);
    assert_eq!(got, data[..got.len()]);
    assert_eq!(blocks::make(&spec("viterbi", json!({})), 9600.0).unwrap().1, 4800.0);
}

#[test]
fn reed_solomon_and_crc_check() {
    let data: Vec<u8> = (0..50u8).map(|i| i.wrapping_mul(37)).collect();
    let cw = [data.clone(), sdr_dsp::rs::rs_parity(&data, 16)].concat();
    let mut bad = cw.clone();
    (0..8).for_each(|i| bad[i * 7] ^= 0x5A);
    assert_eq!(one("reed_solomon", json!({ "parity": 16 }), 1.0, &[frames(&[&bad])]).p, vec![data.clone()]);
    bad[60] ^= 1;
    assert!(one("reed_solomon", json!({ "parity": 16 }), 1.0, &[frames(&[&bad])]).p.is_empty());

    // The catalogue check values of "123456789", as each format sends them.
    let checks: [(&str, &[u8]); 5] = [
        ("crc16-x25", &[0x6E, 0x90]),
        ("crc16-ccitt", &[0x29, 0xB1]),
        ("crc16-xmodem", &[0x31, 0xC3]),
        ("crc32", &[0x26, 0x39, 0xF4, 0xCB]),
        ("crc32-mpeg2", &[0x03, 0x76, 0xE6, 0xE7]),
    ];
    for (t, crc) in checks {
        let good = [&b"123456789"[..], crc].concat();
        let mut wrong = good.clone();
        wrong[2] ^= 4;
        let got = one("crc", json!({ "type": t }), 1.0, &[frames(&[&good, &wrong])]).p;
        assert_eq!(got, vec![b"123456789".to_vec()], "{t}");
    }
}

/// The RMS out of a complex filter over a tone of amplitude 1 at `f`, after it settles.
fn gain(kind: &str, p: Value, rate: f64, f: f64) -> f32 {
    let tone: Vec<Complex32> = (0..9600).map(|i| Complex32::from_polar(1.0, (std::f64::consts::TAU * f * i as f64 / rate) as f32)).collect();
    let out = one(kind, p, rate, &[cplx(&tone)]).c;
    let tail = &out[out.len() / 2..];
    (tail.iter().map(|s| s.norm_sqr()).sum::<f32>() / tail.len() as f32).sqrt()
}

#[test]
fn filters_pass_and_stop_where_set() {
    let near = |g: f32, want: f32| (g - want).abs() < 0.02;
    let hp = json!({ "cutoff_hz": 3000, "taps": 255 });
    assert!(near(gain("high_pass", hp.clone(), 48e3, 0.0), 0.0));
    assert!(near(gain("high_pass", hp, 48e3, 12_000.0), 1.0));
    // One-sided: +2 kHz passes, −2 kHz does not.
    let bp = json!({ "low_hz": 1000, "high_hz": 3000, "taps": 255 });
    assert!(near(gain("band_pass", bp.clone(), 48e3, 2000.0), 1.0));
    assert!(near(gain("band_pass", bp.clone(), 48e3, -2000.0), 0.0));
    assert!(near(gain("band_pass", bp, 48e3, 8000.0), 0.0));
    let br = json!({ "low_hz": 1000, "high_hz": -1000, "taps": 255 });
    assert!(near(gain("band_reject", br.clone(), 48e3, 0.0), 0.0));
    assert!(near(gain("band_reject", br, 48e3, 8000.0), 1.0));
    // Frequency-translating: 10 kHz is brought to 0 Hz and kept, 15 kHz is filtered off; a quarter of the samples.
    let x = json!({ "freq_hz": 10_000, "cutoff_hz": 2000, "factor": 4, "taps": 255 });
    assert!(near(gain("xlating_fir", x.clone(), 48e3, 10_000.0), 1.0));
    assert!(near(gain("xlating_fir", x.clone(), 48e3, 15_000.0), 0.0));
    let tone: Vec<Complex32> = (0..4800).map(|i| Complex32::from_polar(1.0, i as f32 * 0.3)).collect();
    assert_eq!(one("xlating_fir", x, 48e3, &[cplx(&tone)]).c.len(), 1200);
    // Interpolating: three times the samples, the tone at the same frequency without images.
    let tone: Vec<Complex32> = (0..4800).map(|i| Complex32::from_polar(1.0, (std::f64::consts::TAU * 2000.0 * i as f64 / 48e3) as f32)).collect();
    let up = one("interp_fir", json!({ "factor": 3, "taps": 255 }), 48e3, &[cplx(&tone)]).c;
    assert_eq!(up.len(), 14_400);
    assert!(up[1000..].iter().all(|s| (s.norm() - 1.0).abs() < 0.02));
    let turn = (up[5001] * up[5000].conj()).arg();
    assert!((turn - (std::f64::consts::TAU * 2000.0 / 144e3) as f32).abs() < 1e-3);

    // IIR: the impulse response of b = 0.1, a = 1, −0.9 is 0.1 · 0.9^n.
    let mut imp = vec![0.0; 20];
    imp[0] = 1.0;
    let y = one("iir", json!({}), 1.0, &[real(&imp)]).r;
    assert!(y.iter().enumerate().all(|(n, v)| (v - 0.1 * 0.9f32.powi(n as i32)).abs() < 1e-6), "{y:?}");
    let fir = one("iir", json!({ "b": "0.5 0.5", "a": "1" }), 1.0, &[real(&[1.0, 3.0, 5.0])]).r;
    assert_eq!(fir, vec![0.5, 2.0, 4.0]);
    for (b, a) in [("0.1", "1, x"), ("0.1", "0, 1"), ("", "1")] {
        assert!(blocks::make(&spec("iir", json!({ "b": b, "a": a })), 1.0).is_err(), "{b} / {a}");
    }
    // Single pole: the step response is 1 − (1 − α)^(n+1).
    let y = one("single_pole_iir", json!({ "alpha": 0.25 }), 1.0, &[real(&[1.0; 10])]).r;
    assert!(y.iter().enumerate().all(|(n, v)| (v - (1.0 - 0.75f32.powi(n as i32 + 1))).abs() < 1e-6));
}

#[test]
fn stream_tools_give_the_expected_samples() {
    let cs = |v: &[f32]| v.iter().map(|&x| c(x)).collect::<Vec<_>>();
    // Two inputs pair one to one; what one has ahead waits for the other.
    let r = runs("add", json!({}), 1.0, &[&[cplx(&cs(&[1.0, 2.0, 3.0])), cplx(&cs(&[10.0, 20.0]))], &[Buf::default(), cplx(&cs(&[30.0]))]]);
    assert_eq!((r[0][0].c.clone(), r[1][0].c.clone()), (cs(&[11.0, 22.0]), cs(&[33.0])));
    let two = [cplx(&[Complex32::new(1.0, 1.0), c(2.0)]), cplx(&[Complex32::new(0.0, 1.0), c(3.0)])];
    assert_eq!(one("multiply", json!({}), 1.0, &two).c, vec![Complex32::new(-1.0, 1.0), c(6.0)]);
    assert_eq!(one("selector", json!({ "input": "second" }), 1.0, &two).c, two[1].c);
    assert_eq!(one("conjugate", json!({}), 1.0, &two[..1]).c[0], Complex32::new(1.0, -1.0));
    assert_eq!(one("float_to_complex", json!({}), 1.0, &[real(&[1.0, 2.0]), real(&[3.0, 4.0])]).c, vec![Complex32::new(1.0, 3.0), Complex32::new(2.0, 4.0)]);
    assert_eq!(one("integrate", json!({ "length": 3 }), 1.0, &[cplx(&cs(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]))]).c, cs(&[6.0, 15.0]));
    assert_eq!(one("threshold", json!({}), 1.0, &[real(&[0.0, 0.8, 0.5, 0.2, 0.9])]).r, vec![0.0, 1.0, 1.0, 0.0, 1.0]);

    // FFT: a tone two bins up lands two bins right of the middle with the whole amplitude.
    let tone: Vec<Complex32> = (0..8).map(|i| Complex32::from_polar(1.0, std::f32::consts::TAU * 2.0 * i as f32 / 8.0)).collect();
    let bins = one("fft", json!({ "size": 8, "window": "none" }), 1.0, &[cplx(&[&tone[..], &tone[..3]].concat())]).c;
    assert_eq!(bins.len(), 8);
    assert!(bins.iter().enumerate().all(|(k, b)| (b.norm() - if k == 6 { 8.0 } else { 0.0 }).abs() < 1e-4), "{bins:?}");
    // Goertzel: a sine of amplitude 0.5 at the frequency gives 0.25, one value per N samples.
    let sine: Vec<f32> = (0..4800).map(|i| 0.5 * (std::f32::consts::TAU * 1000.0 * i as f32 / 48e3).sin()).collect();
    let p = one("goertzel", json!({ "freq_hz": 1000, "length": 480 }), 48e3, &[real(&sine)]).r;
    assert_eq!(p.len(), 10);
    assert!(p.iter().all(|v| (v - 0.25).abs() < 0.005), "{p:?}");

    let r = runs("delay", json!({ "samples": 2 }), 1.0, &[&[cplx(&cs(&[1.0, 2.0, 3.0]))], &[cplx(&cs(&[4.0]))]]);
    assert_eq!((r[0][0].c.clone(), r[1][0].c.clone()), (cs(&[0.0, 0.0, 1.0]), cs(&[2.0])));
    let r = runs("skip_head", json!({ "samples": 2 }), 1.0, &[&[cplx(&cs(&[1.0]))], &[cplx(&cs(&[2.0, 3.0]))]]);
    assert_eq!((r[0][0].c.len(), r[1][0].c.clone()), (0, cs(&[3.0])));
    let r = runs("head", json!({ "samples": 2 }), 1.0, &[&[cplx(&cs(&[1.0]))], &[cplx(&cs(&[2.0, 3.0]))]]);
    assert_eq!((r[0][0].c.clone(), r[1][0].c.clone()), (cs(&[1.0]), cs(&[2.0])));
    let r = runs("keep_1_in_n", json!({ "n": 3 }), 1.0, &[&[cplx(&cs(&[0.0, 1.0, 2.0, 3.0, 4.0]))], &[cplx(&cs(&[5.0, 6.0, 7.0]))]]);
    assert_eq!((r[0][0].c.clone(), r[1][0].c.clone()), (cs(&[0.0, 3.0]), cs(&[6.0])));
    assert_eq!(one("interleave", json!({}), 1.0, &[real(&[1.0, 3.0]), real(&[2.0, 4.0])]).r, vec![1.0, 2.0, 3.0, 4.0]);
    let r = runs("deinterleave", json!({}), 1.0, &[&[real(&[1.0, 2.0, 3.0])], &[real(&[4.0])]]);
    assert_eq!((r[0][0].r.clone(), r[0][1].r.clone(), r[1][1].r.clone()), (vec![1.0, 3.0], vec![2.0], vec![4.0]));
    assert_eq!(one("valve", json!({}), 1.0, &[cplx(&cs(&[1.0]))]).c.len(), 1);
    assert!(one("valve", json!({ "state": "closed" }), 1.0, &[cplx(&cs(&[1.0]))]).c.is_empty());
    assert_eq!(one("sample_and_hold", json!({}), 1.0, &[real(&[1.0, 2.0, 3.0, 4.0]), bits(&[0, 1, 0, 1])]).r, vec![0.0, 2.0, 2.0, 4.0]);
    // Peaks at 1 and 5 above 0.5 (0.3 is too low), marked one sample late.
    let pk = one("peak_detector", json!({}), 1.0, &[real(&[0.0, 1.0, 0.0, 0.3, 0.2, 2.0, 2.0, 1.0])]).b;
    assert_eq!(pk, vec![0, 0, 1, 0, 0, 0, 1, 0]);
}

/// Sources make samples at their own rate, paced by the receiver's IQ.
#[test]
fn signal_noise_and_file_sources() {
    let iq = vec![Complex32::default(); 4800];
    let out = one("signal_source", json!({ "rate_hz": 24_000, "freq_hz": 1000, "amplitude": 0.5 }), 48e3, &[]);
    let (mut src, rate) = blocks::make(&spec("signal_source", json!({ "rate_hz": 24_000, "freq_hz": 1000, "amplitude": 0.5 })), 48e3).unwrap();
    assert!(out.c.is_empty(), "no IQ, no samples");
    assert_eq!(rate, 24_000.0);
    let mut outs = vec![Buf::default()];
    src.work(&iq, &[], &mut outs, &mut ChannelOutput::default());
    let s = &outs[0].c;
    assert_eq!(s.len(), 2400);
    assert!(s.iter().all(|v| (v.norm() - 0.5).abs() < 1e-5));
    assert!(((s[1] * s[0].conj()).arg() - std::f32::consts::TAU / 24.0).abs() < 1e-4);
    let mut sq = blocks::make(&spec("signal_source", json!({ "wave": "square", "freq_hz": 12_000, "rate_hz": 48_000 })), 48e3).unwrap().0;
    let mut outs = vec![Buf::default()];
    sq.work(&iq[..6], &[], &mut outs, &mut ChannelOutput::default());
    assert_eq!(outs[0].c, [1.0, 1.0, -1.0, -1.0, 1.0, 1.0].map(c));

    for (dist, check) in [("gaussian", 0usize), ("uniform", 1)] {
        let mut n = blocks::make(&spec("noise_source", json!({ "dist": dist, "amplitude": 0.1, "rate_hz": 48_000 })), 48e3).unwrap().0;
        let mut outs = vec![Buf::default()];
        n.work(&vec![Complex32::default(); 48_000], &[], &mut outs, &mut ChannelOutput::default());
        let x = &outs[0].c;
        let rms = (x.iter().map(|s| s.norm_sqr()).sum::<f32>() / x.len() as f32).sqrt();
        // Uniform in ±0.1 on each part: RMS 0.1 · √(2/3).
        let want = if check == 0 { 0.1 } else { 0.1 * (2.0f32 / 3.0).sqrt() };
        assert!((rms - want).abs() < 0.003, "{dist}: {rms}");
        assert!(check == 0 || x.iter().all(|s| s.re.abs() <= 0.1 && s.im.abs() <= 0.1));
    }

    // A SigMF recording: its own rate from the metadata, read in turn and looped.
    let dir = std::env::temp_dir().join(format!("rustsdr-flow-sigmf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let samples: Vec<u8> = (0..10).flat_map(|i| [i as f32, -(i as f32)]).flat_map(f32::to_le_bytes).collect();
    std::fs::write(dir.join("rec.sigmf-data"), samples).unwrap();
    std::fs::write(dir.join("rec.sigmf-meta"), r#"{"global": {"core:datatype": "cf32_le", "core:sample_rate": 24000}, "captures": [], "annotations": []}"#).unwrap();
    let path = dir.join("rec.sigmf-meta").to_string_lossy().into_owned();
    let made = blocks::make(&spec("file_source", json!({ "path": path })), 48e3);
    let missing = blocks::make(&spec("file_source", json!({ "path": dir.join("none.sigmf-meta").to_string_lossy() })), 48e3);
    std::fs::remove_dir_all(&dir).unwrap();
    let (mut f, rate) = made.unwrap();
    assert_eq!(rate, 24_000.0);
    let mut outs = vec![Buf::default()];
    f.work(&iq[..30], &[], &mut outs, &mut ChannelOutput::default());
    let want: Vec<Complex32> = (0..15).map(|i| Complex32::new((i % 10) as f32, -((i % 10) as f32))).collect();
    assert_eq!(outs[0].c, want);
    assert!(missing.is_err());
    assert!(blocks::make(&spec("file_source", json!({})), 48e3).err().unwrap().contains("choose a file"));
}

/// A two-input block takes both inputs at one rate; the number probe reports the mean.
#[test]
fn two_inputs_and_the_number_probe() {
    let g = graph(json!({
        "blocks": [
            { "id": "iq", "kind": "iq_in" },
            { "id": "sum", "kind": "add" },
            { "id": "re", "kind": "complex_to", "params": { "part": "real" } },
            { "id": "n", "kind": "number" },
        ],
        "edges": [["iq", 0, "sum", 0], ["iq", 0, "sum", 1], ["sum", 0, "re", 0], ["re", 0, "n", 0]]
    }));
    let mut f = Flow::new(g, 48e3).unwrap();
    let mut out = ChannelOutput::default();
    f.process(&vec![Complex32::new(0.25, 0.0); 9600], &mut out);
    let e = out.events.iter().find(|e| e.payload["probe"] == "number").unwrap();
    assert_eq!(e.payload["points"], json!([0.5]));
    let bad = graph(json!({
        "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "k", "kind": "keep_1_in_n" }, { "id": "sum", "kind": "add" }],
        "edges": [["iq", 0, "k", 0], ["iq", 0, "sum", 0], ["k", 0, "sum", 1]]
    }));
    assert!(Flow::new(bad, 48e3).err().unwrap().contains("different rates"));
}

/// One block of `kind` run over `x` in chunks of `chunk`; all its outputs, concatenated per port.
fn chunked(kind: &str, params: Value, rate: f64, x: Buf, chunk: usize) -> (Vec<Buf>, ChannelOutput) {
    let (mut b, _) = blocks::make(&spec(kind, params), rate).unwrap();
    let ports = kind_of(kind).unwrap().outputs.len();
    let mut all: Vec<Buf> = (0..ports).map(|_| Buf::default()).collect();
    let mut out = ChannelOutput::default();
    let n = x.c.len().max(x.r.len()).max(x.b.len());
    for at in (0..n).step_by(chunk) {
        fn part<T: Clone>(v: &[T], at: usize, chunk: usize) -> Vec<T> {
            v.get(at..(at + chunk).min(v.len())).map(<[T]>::to_vec).unwrap_or_default()
        }
        let i = Buf { c: part(&x.c, at, chunk), r: part(&x.r, at, chunk), b: part(&x.b, at, chunk), ..Buf::default() };
        let mut outs: Vec<Buf> = (0..ports).map(|_| Buf::default()).collect();
        b.work(&[], &[&i], &mut outs, &mut out);
        for (a, o) in all.iter_mut().zip(outs) {
            a.c.extend(o.c);
            a.r.extend(o.r);
            a.b.extend(o.b);
            a.p.extend(o.p);
        }
    }
    (all, out)
}

/// The PLL locks on a carrier 300 Hz off: its frequency output reads 300 Hz and the carrier
/// comes out at 0 Hz, 0 rad.
#[test]
fn pll_locks_on_an_offset_carrier() {
    let rate = 48_000.0;
    let mut n = rng(4);
    let mut u = move || (n() as f32 / u32::MAX as f32 - 0.5) * 0.1;
    let x: Vec<Complex32> = (0..48_000).map(|i| Complex32::from_polar(0.5, TAU * 300.0 * i as f32 / 48_000.0 + 1.0) + Complex32::new(u(), u())).collect();
    let (o, _) = chunked("pll", json!({ "loop_hz": 50, "max_hz": 1000 }), rate, cplx(&x), 4800);
    let f = &o[1].r[38_400..];
    let mean = f.iter().sum::<f32>() / f.len() as f32;
    assert!((mean - 300.0).abs() < 0.5, "{mean} Hz");
    let worst = o[0].c[38_400..].iter().map(|z| z.arg().abs()).fold(0.0, f32::max);
    assert!(worst < 0.25, "{worst} rad");
}

/// CTCSS squelch opens on its own tone (or on any with 0 Hz) and stays shut on another or none.
#[test]
fn ctcss_squelch_opens_on_its_tone() {
    let rate = 48_000.0;
    let audio = |tone: f32| -> Vec<f32> { (0..96_000).map(|i| { let t = i as f32 / 48_000.0; 0.3 * (TAU * 1000.0 * t).sin() + 0.1 * (TAU * tone * t).sin() }).collect() };
    let open = |want: f32, tone: f32| {
        let (o, _) = chunked("ctcss_squelch", json!({ "tone_hz": want }), rate, real(&audio(tone)), 4800);
        o[0].r[72_000..].iter().any(|v| v.abs() > 0.1)
    };
    assert!(open(100.0, 100.0));
    assert!(open(0.0, 123.0));
    assert!(!open(100.0, 123.0));
    assert!(!open(100.0, 0.0));
}

/// Repack 1 → 4 bits, the 16QAM points as a Chunks-to-symbols table, noise at 20 dB, then the
/// constellation decoder: the bits come back, and the soft bits agree with them. The PSK slicer
/// still gives QPSK's I then Q.
#[test]
fn constellation_decoder_round_trip() {
    let mut r = rng(8);
    let sent: Vec<u8> = (0..4000).map(|_| (r() & 1) as u8).collect();
    let (nib, _) = chunked("repack", json!({ "k": 1, "l": 4 }), 1.0, bits(&sent), 333);
    assert_eq!(nib[0].b.len(), 1000);
    let table: Vec<String> = sdr_dsp::constellation::Constellation::new(3).points().iter().map(|p| format!("{}{:+}j", p.re, p.im)).collect();
    let (pts, _) = chunked("chunks_to_symbols", json!({ "table": table.join(", ") }), 1.0, nib.into_iter().next().unwrap(), 100);
    let mut n = rng(6);
    let mut u = move || (n() as f32 / u32::MAX as f32 - 0.5) * 0.17;
    let noisy: Vec<Complex32> = pts[0].c.iter().map(|s| s + Complex32::new(u(), u())).collect();
    let (o, _) = chunked("constellation_decoder", json!({ "type": "16qam" }), 1.0, cplx(&noisy), 100);
    assert_eq!(o[0].b, sent);
    assert!(o[1].r.iter().zip(&sent).all(|(s, &b)| (*s > 0.0) == (b == 1)));
    let q = one("psk_slicer", json!({ "order": "qpsk" }), 1.0, &[cplx(&[Complex32::new(0.7, -0.7), Complex32::new(-0.7, 0.7)])]);
    assert_eq!(q.b, [1, 0, 0, 1]);
    assert!(blocks::make(&spec("chunks_to_symbols", json!({ "table": "1, x" })), 1.0).is_err());
    let m = one("symbol_map", json!({ "table": "0, 1, 3, 2" }), 1.0, &[bits(&[0, 1, 2, 3, 9])]);
    assert_eq!(m.b, [0, 1, 3, 2]);
}

/// GMSK (BT 0.3) and 4-level CPFSK (index 0.25) at 10 samples a symbol, 1 kHz off, with noise:
/// the symbols after the clock settles come back.
#[test]
fn cpm_demod_gmsk_and_four_level() {
    let (rate, baud) = (96_000.0, 9_600.0);
    for (levels, h, bt) in [(2usize, 0.5f32, 0.3f32), (4, 0.25, 0.0)] {
        let mut r = rng(12);
        let syms: Vec<i32> = (0..3000).map(|_| 2 * (r() % levels as u32) as i32 - (levels as i32 - 1)).collect();
        let sps = 10;
        // Frequency pulse: one symbol long, through a Gaussian of this BT (none at 0).
        let mut f: Vec<f32> = syms.iter().flat_map(|&a| std::iter::repeat_n(a as f32, sps)).collect();
        if bt > 0.0 {
            let sigma = (2f32.ln()).sqrt() / (TAU * bt) * sps as f32;
            let g: Vec<f32> = (-30..=30).map(|i| (-(i as f32).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
            let sum: f32 = g.iter().sum();
            f = (0..f.len()).map(|n| g.iter().enumerate().map(|(j, w)| w / sum * f.get((n + j).wrapping_sub(30)).copied().unwrap_or(0.0)).sum()).collect();
        }
        let mut n = rng(2);
        let mut u = move || (n() as f32 / u32::MAX as f32 - 0.5) * 0.1;
        let mut ph = 0f32;
        let x: Vec<Complex32> = f
            .iter()
            .map(|v| {
                ph += TAU * (v * h * baud as f32 / 2.0 + 1000.0) / rate as f32;
                Complex32::from_polar(1.0, ph) + Complex32::new(u(), u())
            })
            .collect();
        let p = json!({ "baud": baud, "index": h, "levels": levels.to_string() });
        let (o, _) = chunked("cpm_demod", p, rate, cplx(&x), 4096);
        let got: Vec<i32> = o[0].r.iter().map(|v| ((v + levels as f32 - 1.0) / 2.0).round().clamp(0.0, levels as f32 - 1.0) as i32 * 2 - (levels as i32 - 1)).collect();
        assert!((got.len() as i64 - 3000).abs() < 20, "{}", got.len());
        let wrong = (0..20).map(|lag| got[300..2900].iter().zip(&syms[300 - lag..]).filter(|(a, b)| a != b).count()).min().unwrap();
        // GMSK: none wrong; 4 levels, whose inner ones the slow offset removal moves a little: under 0.5 %.
        assert!(wrong <= if levels == 2 { 0 } else { 13 }, "{levels} levels: {wrong} of 2600 wrong");
    }
}

/// Header/payload demux: the length field picks the payload; a frame too short is dropped.
#[test]
fn header_payload_demux_splits_frames() {
    let p = json!({ "header": 2, "at": 1, "width": 1, "extra": 1 });
    let o = runs("header_payload", p, 1.0, &[&[frames(&[&[0xAA, 3, 1, 2, 3, 0xCC, 0xFF], &[0xAA, 9, 1, 2]])]]).remove(0);
    assert_eq!(o[0].p, [vec![0xAA, 3]]);
    assert_eq!(o[1].p, [vec![1, 2, 3, 0xCC]]);
}

/// Header/payload demux on samples: a trigger tag starts the header, a length tag (times the
/// scale) or the fixed length sizes the payload, an end tag cuts it; untagged samples go nowhere.
#[test]
fn header_payload_demux_on_tagged_samples() {
    let x: Vec<Complex32> = (0..40).map(|i| Complex32::new(i as f32, 0.0)).collect();
    let tagged = |tags: Vec<Tag>| Buf { c: x.clone(), tags, ..Buf::default() };
    let re = |b: &Buf| b.c.iter().map(|s| s.re as u32).collect::<Vec<_>>();
    let p = json!({ "header": 3, "scale": 2, "payload": 4 });
    // A length of 2 (×2) on the second header sample, then the fixed length; the second header
    // straddles two runs.
    let tags = vec![Tag::new(5, "burst", json!(-40.0)), Tag::new(6, "length", json!(2)), Tag::new(37, "burst", json!(-41.0))];
    let o = runs("header_payload_tags", p.clone(), 1e3, &[&[tagged(tags)], &[tagged(vec![])]]);
    assert_eq!(re(&o[0][0]), [5, 6, 7, 37, 38, 39]);
    assert_eq!(re(&o[0][1]), [8, 9, 10, 11]);
    assert_eq!((o[0][0].tags[0].at, o[0][0].tags[1].at), (0, 3));
    assert_eq!(o[0][1].tags, [Tag::new(0, "packet_len", json!(4))]);
    assert_eq!((re(&o[1][0]), re(&o[1][1])), (vec![], vec![0, 1, 2, 3]));
    assert_eq!(o[1][1].tags, [Tag::new(0, "packet_len", json!(4))]);
    // Payload 0 runs to the end tag.
    let tags = vec![Tag::new(2, "burst", json!(0)), Tag::new(9, "burst_end", json!(0))];
    let o = runs("header_payload_tags", json!({ "header": 2 }), 1e3, &[&[tagged(tags)]]).remove(0);
    assert_eq!((re(&o[0]), re(&o[1])), (vec![2, 3], vec![4, 5, 6, 7, 8]));
    // Bad input: no trigger, or only other tags, gives nothing.
    let o = runs("header_payload_tags", p, 1e3, &[&[tagged(vec![Tag::new(3, "length", json!(5)), Tag::new(4, "sync", json!(0))])]]).remove(0);
    assert!(o[0].c.is_empty() && o[1].c.is_empty());
}

/// The filter designer meets its spec and runs it; it reports the taps and the response once.
#[test]
fn filter_designer_meets_the_spec() {
    let rate = 48_000.0;
    let p = json!({ "band": "low-pass", "method": "equiripple", "f1_hz": 6000, "transition_hz": 2400, "ripple_db": 0.5, "atten_db": 60 });
    let (_, out) = chunked("fir_design", p.clone(), rate, cplx(&[Complex32::default(); 100]), 50);
    assert_eq!(out.events.len(), 1);
    let e = &out.events[0].payload;
    assert_eq!(e["probe"], "filter");
    assert!(e["ripple_db"].as_f64().unwrap() <= 0.5 && e["atten_db"].as_f64().unwrap() >= 60.0, "{e}");
    assert_eq!(e["points"].as_array().unwrap().len(), 512);
    assert!(e["taps"].as_array().unwrap().len() < 80);
    assert!((gain("fir_design", p.clone(), rate, 3000.0) - 1.0).abs() < 0.06);
    assert!(gain("fir_design", p, rate, 10_000.0) < 0.001);
    let bad = json!({ "band": "band-pass", "f1_hz": 9000, "f2_hz": 3000 });
    assert!(blocks::make(&spec("fir_design", bad), rate).is_err());
}

/// The baud estimator finds RRC-shaped QPSK at 4800 Bd within 1 %; x⁴ of it has a line at four
/// times its 500 Hz offset.
#[test]
fn baud_estimator_and_x4() {
    let rate = 48_000.0;
    let mut r = rng(10);
    let bits: Vec<bool> = (0..80_000).map(|_| r() & 1 == 1).collect();
    let x: Vec<Complex32> = sdr_ch_wxsat_like_qpsk(&bits, rate, 4_800.0).iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, TAU * 500.0 * i as f32 / rate as f32)).collect();
    for method in ["fac", "nonlinear"] {
        let (o, _) = chunked("baud_estimator", json!({ "method": method, "size": 65536 }), rate, cplx(&x), 4096);
        let b = *o[0].r.last().unwrap();
        assert!((b / 4800.0 - 1.0).abs() < 0.01, "{method}: {b} Bd");
    }
    let (o, _) = chunked("power", json!({ "power": "x⁴" }), rate, cplx(&x[..48_000]), 4096);
    let mut s = o[0].c.clone();
    rustfft::FftPlanner::new().plan_fft_forward(s.len()).process(&mut s);
    let peak = (0..s.len()).max_by(|&a, &b| s[a].norm().total_cmp(&s[b].norm())).unwrap();
    assert_eq!(peak, 2000, "peak at {peak} Hz");
}

/// SigDigger's inspectors on RRC QPSK at 4800 Bd, 500 Hz off: the cyclostationary product's
/// strongest line (past 0 Hz) is at 4800 Hz, the x⁴ drift inspector reads 500 Hz, the power
/// inspector the signal's power; on noise the drift inspector reads 0 (no line).
#[test]
fn cyclo_drift_and_power_inspectors() {
    let rate = 48_000.0;
    let mut r = rng(12);
    let bits: Vec<bool> = (0..40_000).map(|_| r() & 1 == 1).collect();
    let x: Vec<Complex32> = sdr_ch_wxsat_like_qpsk(&bits, rate, 4_800.0).iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, TAU * 500.0 * i as f32 / rate as f32)).collect();
    let (o, _) = chunked("cyclo", json!({ "lag": 1 }), rate, cplx(&x), 4096);
    assert_eq!(o[0].c.len(), x.len());
    let p = sdr_dsp::cyclo::averaged(o[0].c.iter().copied(), 4096);
    let line = sdr_dsp::cyclo::strongest(&p, rate, 4).unwrap();
    assert!((line.hz.abs() / 4800.0 - 1.0).abs() < 0.01, "cycle line at {} Hz", line.hz);

    let (o, _) = chunked("drift", json!({ "power": "x⁴", "size": 65536 }), rate, cplx(&x[..131_072]), 4096);
    assert_eq!(o[0].r.len(), 2);
    assert!(o[0].r.iter().all(|f| (f - 500.0).abs() < 5.0), "{:?}", o[0].r);

    let power = 10.0 * (x.iter().map(|z| z.norm_sqr()).sum::<f32>() / x.len() as f32).log10();
    let (o, _) = chunked("power_meter", json!({ "size": 48000 }), rate, cplx(&x), 4096);
    assert!(o[0].r.len() == x.len() / 48_000 && o[0].r.iter().all(|d| (d - power).abs() < 0.5), "{:?} vs {power}", o[0].r);

    let mut n = rng(5);
    let mut g = move || (n() as f32 + 1.0) / (u32::MAX as f32 + 2.0);
    let noise: Vec<Complex32> = (0..65_536).map(|_| Complex32::from_polar((-2.0 * g().ln()).sqrt(), TAU * g())).collect();
    let (o, _) = chunked("drift", json!({ "power": "x⁴", "size": 65536 }), rate, cplx(&noise), 4096);
    assert_eq!(o[0].r, [0.0]);
}

/// The rest build at their rates: PLL and AGC keep it, polyphase sync gives the baud, repack k/l.
#[test]
fn new_blocks_rates() {
    let rate = |kind: &str, p: Value| blocks::make(&spec(kind, p), 48_000.0).unwrap().1;
    assert_eq!(rate("ff_agc", json!({})), 48_000.0);
    assert_eq!(rate("pfb_sync", json!({ "baud": 4800 })), 4_800.0);
    assert_eq!(rate("repack", json!({ "k": 1, "l": 2 })), 24_000.0);
    assert_eq!(rate("constellation_decoder", json!({ "type": "8psk" })), 144_000.0);
    assert_eq!(rate("baud_estimator", json!({ "size": 4096 })), 48_000.0 / 4096.0);
    assert_eq!(rate("drift", json!({ "size": 4800 })), 10.0);
    assert_eq!(rate("power_meter", json!({ "size": 480 })), 100.0);
    assert_eq!(rate("cyclo", json!({})), 48_000.0);
}

/// A graph saved before tags, variables and sub-graphs (Access code then had one output) loads,
/// runs, and saves back byte for byte.
#[test]
fn old_saved_graph_loads_unchanged() {
    const OLD: &str = r#"{
  "blocks": [
    {
      "id": "iq",
      "kind": "iq_in",
      "params": {
        "rate_hz": 48000
      },
      "pos": [
        10.0,
        20.0
      ]
    },
    {
      "id": "fsk",
      "kind": "fsk_demod",
      "params": {
        "baud": 1200,
        "deviation_hz": 600
      },
      "pos": [
        160.0,
        20.0
      ]
    },
    {
      "id": "ac",
      "kind": "access_code",
      "params": {
        "code": "0x1ACFFC1D",
        "errors": 1,
        "length": 4
      },
      "pos": [
        310.0,
        20.0
      ]
    },
    {
      "id": "text",
      "kind": "text_out",
      "params": {
        "format": "hex"
      },
      "pos": [
        460.0,
        20.0
      ]
    }
  ],
  "edges": [
    [
      "iq",
      0,
      "fsk",
      0
    ],
    [
      "fsk",
      0,
      "ac",
      0
    ],
    [
      "ac",
      0,
      "text",
      0
    ]
  ]
}"#;
    let g: Graph = serde_json::from_str(OLD).unwrap();
    assert_eq!(serde_json::to_string_pretty(&g).unwrap(), OLD);
    let mut ch = FlowPlugin.create(serde_json::from_str(OLD).unwrap(), 48_000.0).unwrap();
    ch.process(&[Complex32::new(0.5, 0.1); 4096], &mut ChannelOutput::default());
    assert_eq!(serde_json::to_string_pretty(&ch.settings()).unwrap(), OLD);
}

fn tagged(mut buf: Buf, tags: &[(usize, &str, Value)]) -> Buf {
    buf.tags = tags.iter().map(|(at, k, v)| Tag::new(*at, k, v.clone())).collect();
    buf
}

/// Tags move to the same place in proportion, wait on an output that has nothing, and do not
/// go from samples onto frames. The squelch tags a burst's start and end, and the tags reach
/// a block after it; Access code tags the bit after its match.
#[test]
fn tags_travel_with_the_samples() {
    use PortType::{Packets, Real};
    let src = tagged(real(&[0.0; 400]), &[(100, "burst", json!(1)), (399, "end", json!(2))]);
    let (mut outs, mut carry) = (vec![real(&[0.0; 100]), Buf::default()], vec![Vec::new(), Vec::new()]);
    pass_tags(&src, false, &[Real, Packets], &mut outs, &mut carry);
    assert_eq!(outs[0].tags.iter().map(|t| t.at).collect::<Vec<_>>(), vec![25, 99]);
    assert!(outs[1].tags.is_empty() && carry[1].is_empty());
    let mut empty = vec![Buf::default()];
    pass_tags(&src, false, &[Real], &mut empty, &mut carry[..1]);
    assert_eq!(carry[0].len(), 2);
    let mut next = vec![real(&[0.0; 10])];
    pass_tags(&Buf::default(), false, &[Real], &mut next, &mut carry[..1]);
    assert_eq!(next[0].tags.iter().map(|t| (t.at, t.key.as_str())).collect::<Vec<_>>(), vec![(0, "burst"), (0, "end")]);

    let g = graph(json!({
        "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "sq", "kind": "squelch", "params": { "threshold_db": -30 } },
                   { "id": "dec", "kind": "keep_1_in_n", "params": { "n": 4 } }, { "id": "mag", "kind": "complex_to" }],
        "edges": [["iq", 0, "sq", 0], ["sq", 0, "dec", 0], ["dec", 0, "mag", 0]]
    }));
    let mut f = Flow::new(g, 48_000.0).unwrap();
    let mag = f.order.iter().position(|&i| f.flat.blocks[i].id == "mag").unwrap();
    let mut keys = Vec::new();
    for level in [0.0, 1.0, 1.0, 0.0] {
        f.process(&[Complex32::new(level, 0.0); 4096], &mut ChannelOutput::default());
        keys.push(f.nodes[mag].outs[0].tags.iter().map(|t| (t.at, t.key.clone())).collect::<Vec<_>>());
    }
    assert_eq!(keys, vec![vec![], vec![(0, "burst".into())], vec![], vec![(0, "burst_end".into())]]);

    let mut b = vec![1, 1];
    b.extend(to_bits(&[0x1A, 0xCF, 0xFC, 0x1D]));
    b.extend([0, 1, 1]);
    let outs = runs("access_code", json!({ "length": 1 }), 1.0, &[&[bits(&b)]]).remove(0);
    assert_eq!(outs[1].b, b);
    assert_eq!(outs[1].tags, vec![Tag::new(34, "sync", json!(0))]);
}

/// Variables feed parameter expressions and choices; changing one rebuilds only the blocks that
/// use it, so Head keeps its count; an unknown name is an error.
#[test]
fn variables_retune_only_the_blocks_that_use_them() {
    let mut g = graph(json!({
        "variables": [{ "name": "off", "value": 1000, "control": "slider", "min": -5000, "max": 5000 },
                      { "name": "n", "value": "off * 0 + 3000" },
                      { "name": "kind", "value": "qpsk", "control": "choice", "choices": ["bpsk", "qpsk"] }],
        "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "head", "kind": "head", "params": { "samples": "n" } },
                   { "id": "sh", "kind": "shift", "params": { "freq_hz": "off / 2" } },
                   { "id": "costas", "kind": "costas", "params": { "order": "kind" } }],
        "edges": [["iq", 0, "head", 0], ["head", 0, "sh", 0], ["sh", 0, "costas", 0]]
    }));
    let v = serde_json::to_value(&g).unwrap();
    assert_eq!(serde_json::from_value::<Graph>(v).unwrap(), g);
    let mut f = Flow::new(g.clone(), 48_000.0).unwrap();
    assert_eq!(f.flat.blocks[2].params["freq_hz"], json!(500.0));
    assert_eq!(f.flat.blocks[3].params["order"], json!("qpsk"));
    let head = f.order.iter().position(|&i| f.flat.blocks[i].id == "head").unwrap();
    let mut total = 0;
    for step in 0..3 {
        if step == 1 {
            g.variables[0].value = json!(2000);
            f.update(g.clone()).unwrap();
            assert_eq!(f.flat.blocks[2].params["freq_hz"], json!(1000.0));
        }
        f.process(&[Complex32::new(1.0, 0.0); 2000], &mut ChannelOutput::default());
        total += f.nodes[head].outs[0].c.len();
    }
    assert_eq!(total, 3000, "Head was rebuilt");
    g.blocks[2].params.insert("freq_hz".into(), json!("offset * 2"));
    assert!(Flow::new(g, 48_000.0).err().unwrap().contains("offset"));
}

/// A graph with pads used as one block runs exactly like its blocks put in by hand; the block's
/// parameters set the sub-graph's variables; pads alone cannot run.
#[test]
fn sub_graph_runs_like_its_blocks_inline() {
    let inner = json!({
        "variables": [{ "name": "cut", "value": 2000 }],
        "blocks": [{ "id": "in", "kind": "pad_in" }, { "id": "lp", "kind": "low_pass", "params": { "cutoff_hz": "cut" } },
                   { "id": "out", "kind": "pad_out" }],
        "edges": [["in", 0, "lp", 0], ["lp", 0, "out", 0]]
    });
    assert!(check(&graph(inner.clone())).unwrap_err().contains("pads"));
    let hier = graph(json!({
        "variables": [{ "name": "c2", "value": 3000 }],
        "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "h", "kind": "hier", "params": { "graph": inner, "cut": "c2" } },
                   { "id": "mag", "kind": "complex_to" }],
        "edges": [["iq", 0, "h", 0], ["h", 0, "mag", 0]]
    }));
    assert_eq!(ports(&hier.blocks[1]), (vec![PortType::Complex], vec![PortType::Complex]));
    let plain = graph(json!({
        "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "lp", "kind": "low_pass", "params": { "cutoff_hz": 3000 } },
                   { "id": "mag", "kind": "complex_to" }],
        "edges": [["iq", 0, "lp", 0], ["lp", 0, "mag", 0]]
    }));
    let mut r = rng(7);
    let iq: Vec<Complex32> = (0..10_000).map(|_| Complex32::new(r() as f32 / u32::MAX as f32 - 0.5, r() as f32 / u32::MAX as f32 - 0.5)).collect();
    let tap = |g: Graph| {
        let mut f = Flow::new(g, 48_000.0).unwrap();
        let k = f.order.iter().position(|&i| f.flat.blocks[i].id == "mag").unwrap();
        let mut out = Vec::new();
        for c in iq.chunks(4096) {
            f.process(c, &mut ChannelOutput::default());
            out.extend_from_slice(&f.nodes[k].outs[0].r);
        }
        (out, f.rates())
    };
    let ((a, rates), (b, _)) = (tap(hier), tap(plain));
    assert_eq!(a, b);
    assert!(rates.contains_key("h/lp"));
}

/// Burst to PDU: from a start tag to an end tag (not included), or a "length" tag's count, over
/// two runs; the start tag goes with the frame; bits may be packed.
#[test]
fn burst_to_pdu_cuts_tagged_bursts() {
    let items: Vec<u8> = (0..20).collect();
    let first = tagged(bits(&items[..8]), &[(2, "burst", json!("a"))]);
    let second = tagged(bits(&items[8..]), &[(2, "burst_end", json!(0)), (4, "burst", json!("b")), (4, "length", json!(3))]);
    let out = runs("burst_to_pdu", json!({}), 1.0, &[&[first], &[second]]);
    assert!(out[0][0].p.is_empty());
    assert_eq!(out[1][0].p, vec![(2..10).collect::<Vec<u8>>(), vec![12, 13, 14]]);
    assert_eq!(out[1][0].tags, vec![Tag::new(0, "burst", json!("a")), Tag::new(1, "burst", json!("b"))]);
    let b = tagged(bits(&to_bits(&[0xA5, 0x3C])), &[(0, "sync", json!(0))]);
    assert_eq!(one("burst_to_pdu", json!({ "start": "sync", "length": 16, "order": "msb first" }), 1.0, &[b]).p, vec![vec![0xA5, 0x3C]]);
    // No start tag: nothing.
    assert!(one("burst_to_pdu", json!({}), 1.0, &[bits(&items)]).p.is_empty());
}

/// Wpcr gives back the bits of an on-off burst at 9.7 samples a bit, with its baud.
#[test]
fn wpcr_recovers_the_bits_of_a_burst() {
    let mut r = rng(3);
    let mut sent: Vec<u8> = [1, 0].repeat(8);
    sent.extend((0..64).map(|_| (r() & 1) as u8));
    let sps = 9.7;
    let n = (sent.len() as f64 * sps) as usize;
    let a: Vec<f32> = (0..n).map(|i| sent[(i as f64 / sps) as usize] as f32 + (r() as f32 / u32::MAX as f32 - 0.5) * 0.3).collect();
    let rate = 9_700.0;
    let first = tagged(real(&a), &[(0, "burst", json!(-10))]);
    let second = tagged(real(&[0.0; 10]), &[(0, "burst_end", json!(-40))]);
    let out = runs("wpcr", json!({}), rate, &[&[first], &[second]]);
    assert!(out[0][0].b.is_empty());
    assert_eq!(out[1][0].b, sent);
    let baud = out[1][0].tags[0].value.as_f64().unwrap();
    assert!((baud - 1000.0).abs() < 15.0, "{baud}");
    assert_eq!(out[1][0].tags[1], Tag::new(0, "length", json!(sent.len())));
    // Too short or flat: nothing.
    assert_eq!(crate::bursts::wpcr(&[1.0; 50]), None);
}

/// IL2P's scrambler as the transmitter runs it: the inverse of `descramble`.
fn il2p_scramble(d: &[u8]) -> Vec<u8> {
    let mut s: u32 = 0x1F0;
    d.iter()
        .map(|&byte| {
            (0..8).rev().fold(0u8, |o, k| {
                let i = (byte >> k & 1) as u32 ^ (s & 1);
                s = ((s >> 1) | (i << 8)) ^ (i << 3);
                o << 1 | i as u8
            })
        })
        .collect()
}

/// An IL2P type 1 UI frame OZ1ABC-9 > APRS as transmitted bytes: preamble, sync, header, payload.
fn il2p_packet(info: &[u8], max_fec: bool) -> Vec<u8> {
    use crate::bursts::blocks;
    use sdr_dsp::rs::rs_parity;
    let mut h = [0u8; 13];
    for (i, c) in "APRS  OZ1ABC".bytes().enumerate() {
        h[i] = c - 0x20;
    }
    h[12] = 9;
    let mut set = |bit: u8, lsb: usize, width: usize, v: usize| (0..width).filter(|k| v >> k & 1 == 1).for_each(|k| h[lsb - k] |= 1 << bit);
    set(6, 0, 1, 1); // UI
    set(6, 4, 4, 0xF); // no layer 3
    set(7, 0, 1, max_fec as usize);
    set(7, 1, 1, 1); // header type 1
    set(7, 11, 10, info.len());
    let mut out = vec![0x55, 0x55, 0xF1, 0x5E, 0x48];
    let sh = il2p_scramble(&h);
    out.extend(&sh);
    out.extend(rs_parity(&sh, 2));
    let mut at = 0;
    for (data, parity) in blocks(info.len(), max_fec) {
        let s = il2p_scramble(&info[at..at + data]);
        out.extend(&s);
        out.extend(rs_parity(&s, parity));
        at += data;
    }
    out
}

/// IL2P: a frame with byte errors in header and payload, in either polarity, comes out as the
/// AX.25 frame; too many header errors give nothing.
#[test]
fn il2p_decodes_a_frame_with_errors() {
    assert_eq!(crate::bursts::descramble(&il2p_scramble(b"descrambled")), b"descrambled");
    let info: Vec<u8> = format!("!5540.12N/01234.56E>{}", "x".repeat(280)).into_bytes();
    for (max_fec, invert) in [(false, false), (true, true)] {
        let mut p = il2p_packet(&info, max_fec);
        p[6] ^= 0xFF; // a header byte
        p[30] ^= 0x81; // payload bytes
        p[200] ^= 0x10;
        let mut b = to_bits(&p);
        if invert {
            b.iter_mut().for_each(|x| *x ^= 1);
        }
        let out = runs("il2p", json!({}), 1.0, &[&[bits(&b[..500])], &[bits(&b[500..])]]);
        let frames: Vec<_> = out.iter().flat_map(|o| o[0].p.clone()).collect();
        assert_eq!(frames.len(), 1, "max_fec {max_fec}");
        let pkt = sdr_ch_aprs::parse_frame(&frames[0]).unwrap();
        assert_eq!((pkt.from.as_str(), pkt.to.as_str(), pkt.info.as_bytes()), ("OZ1ABC-9", "APRS", &info[..]));
        assert_eq!(out[1][0].tags[0].key, "corrected");
    }
    let mut p = il2p_packet(b"hi", false);
    p[6] ^= 0xFF;
    p[8] ^= 0xFF;
    assert!(one("il2p", json!({}), 1.0, &[bits(&to_bits(&p))]).p.is_empty());
}

const GRC: &str = r#"
options:
  parameters:
    id: test_rx
    title: A test
  states:
    coordinate: [8, 8]
    state: enabled

blocks:
- name: samp_rate
  id: variable
  parameters:
    comment: ''
    value: '48000'
  states:
    coordinate: [200, 12]
    state: enabled
- name: cutoff
  id: variable_qtgui_range
  parameters:
    start: '1000'
    stop: '10000'
    step: '100'
    value: samp_rate / 8
  states: {coordinate: [300, 12], state: enabled}
- name: mode
  id: variable_qtgui_chooser
  parameters:
    num_opts: '0'
    options: '[2, 4]'
    value: '4'
  states: {}
- name: src
  id: osmosdr_source
  parameters:
    sample_rate: samp_rate * 2
  states:
    coordinate: [10, 100]
    state: enabled
- name: thr
  id: blocks_throttle2
  parameters: {type: complex, samples_per_second: samp_rate}
  states: {state: enabled}
- name: lpf
  id: low_pass_filter
  parameters:
    cutoff_freq: cutoff
    decim: '2'
    width: '1000'
    win: window.WIN_HAMMING
  states: {state: enabled}
- name: costas
  id: digital_costas_loop_cc
  parameters: {order: '4', w: '0.05'}
  states: {state: enabled}
- name: mag
  id: blocks_complex_to_mag
  parameters: {}
  states: {state: enabled}
- name: py
  id: epy_block
  parameters:
    _source_code: |-
      import numpy as np
      class blk:
          pass
  states: {state: enabled}
- name: old
  id: qtgui_number_sink
  parameters: {}
  states: {state: disabled}
- name: scope
  id: qtgui_time_sink_x
  parameters: {type: float}
  states: {state: enabled}
connections:
- [src, '0', thr, '0']
- [thr, '0', lpf, '0']
- [lpf, '0', costas, '0']
- [costas, '0', mag, '0']
- [mag, '0', scope, '0']
- [mag, '0', py, '0']
- [mag, '0', old, '0']

metadata:
  file_format: 1
"#;

/// A hand-written .grc: variables with their controls, blocks mapped with live expressions, the
/// throttle wired through, a placeholder and a disabled block reported; it runs once the
/// placeholder is gone. Text that is not a .grc is refused.
#[test]
fn grc_import_maps_blocks_and_reports_the_rest() {
    let (mut g, report) = import_grc(GRC).unwrap();
    let kinds: Vec<(&str, &str)> = g.blocks.iter().map(|b| (b.id.as_str(), b.kind.as_str())).collect();
    assert_eq!(kinds, [("src", "iq_in"), ("lpf", "xlating_fir"), ("costas", "costas"), ("mag", "complex_to"), ("py", "placeholder"), ("scope", "scope")]);
    assert_eq!(g.blocks[0].params["rate_hz"], json!("samp_rate * 2"));
    assert_eq!(g.blocks[0].pos, [10.0, 100.0]);
    assert_eq!(g.blocks[1].params["cutoff_hz"], json!("cutoff"));
    assert_eq!(g.blocks[1].params["factor"], json!(2.0));
    assert_eq!(g.blocks[2].params["order"], json!("qpsk"));
    assert_eq!(g.blocks[3].params["part"], json!("magnitude"));
    let e = |a: &str, b: &str| (a.to_string(), 0, b.to_string(), 0);
    assert_eq!(g.edges, vec![e("lpf", "costas"), e("costas", "mag"), e("mag", "scope"), e("src", "lpf")]);
    let cut = &g.variables[1];
    assert_eq!((cut.control, cut.min, cut.max, &cut.value), (Control::Slider, 1000.0, 10_000.0, &json!("samp_rate / 8")));
    assert_eq!((g.variables[2].control, &g.variables[2].choices), (Control::Choice, &vec![json!(2.0), json!(4.0)]));
    assert_eq!(report.len(), 2, "{report:?}");
    assert!(report.iter().any(|r| r.contains("epy_block")) && report.iter().any(|r| r.contains("disabled")));
    assert!(check(&g).unwrap_err().contains("epy_block"));
    g.blocks.retain(|b| b.kind != "placeholder");
    let f = Flow::new(g, 192_000.0).unwrap();
    assert_eq!(f.flat.blocks[1].params["cutoff_hz"], json!(6000.0));
    assert_eq!(f.rates()["src"], 96_000.0);
    assert!(import_grc("hello: world").unwrap_err().contains("not a GNU Radio"));
    assert!(import_grc("blocks:\n  - a\n - b").is_err());
}

#[test]
fn yaml_reader_reads_grc_shapes() {
    let v = crate::grc::yaml("a:\n  b: 'it''s'\n  c: [1, 'x, y', {}]\nlist:\n- k: 1\n  m: \"q\\n\"\n- plain # note\ntext: |\n  one\n    two\n").unwrap();
    assert_eq!(v, json!({ "a": { "b": "it's", "c": [1.0, "x, y", {}] }, "list": [{ "k": 1.0, "m": "q\n" }, "plain"], "text": "one\n  two" }));
}
