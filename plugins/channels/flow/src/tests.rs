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

#[test]
fn examples_load_and_check() {
    assert_eq!(examples().len(), 3);
    for (name, g) in examples() {
        check(&g).unwrap_or_else(|e| panic!("{name}: {e}"));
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
    let e = err(json!({ "blocks": [{ "id": "fm", "kind": "fm_demod" }] }));
    assert!(e.contains("not connected"), "{e}");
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
fn rng(seed: u32) -> impl FnMut() -> u32 {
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
    let k = f.order.iter().position(|&i| f.graph.blocks[i].id == id).unwrap();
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
fn sdr_ch_wxsat_like_qpsk(bits: &[bool], rate: f64, baud: f64) -> Vec<Complex32> {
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
