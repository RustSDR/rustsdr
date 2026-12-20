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
    assert_eq!(examples().len(), 2);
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
