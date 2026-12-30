//! The decoder blocks, the decoders opened as flowgraphs (each decodes what the decoder itself
//! decodes from the same synthetic signal), the file sinks and the time probe.

use super::*;
use crate::decoders::DECODERS;
use serde_json::json;
use std::f32::consts::TAU;

fn init() {
    DECODERS.get_or_init(|| {
        let mut r = Registry::default();
        sdr_ch_radio::register(&mut r);
        sdr_ch_aprs::register(&mut r);
        sdr_ch_ais::register(&mut r);
        sdr_ch_pager::register(&mut r);
        sdr_ch_fsk::register(&mut r);
        sdr_ch_adsb::register(&mut r);
        sdr_ch_ism::register(&mut r);
        sdr_ch_wxsat::register(&mut r);
        sdr_ch_tones::register(&mut r);
        r
    });
}

fn graph(v: Value) -> Graph {
    serde_json::from_value(v).unwrap()
}

fn opened(name: &str) -> Graph {
    decoder_graphs().into_iter().find(|g| g.1.starts_with(name)).unwrap_or_else(|| panic!("no {name}")).2
}

fn chunks(ch: &mut dyn RxChannel, iq: &[Complex32]) -> ChannelOutput {
    let mut out = ChannelOutput::default();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
    }
    out
}

fn run_graph(g: Graph, rate: f64, iq: &[Complex32]) -> ChannelOutput {
    init();
    let mut ch = FlowPlugin.create(serde_json::to_value(g).unwrap(), rate).unwrap();
    chunks(ch.as_mut(), iq)
}

fn run_decoder(id: &str, settings: Value, rate: f64, iq: &[Complex32]) -> ChannelOutput {
    init();
    let mut ch = DECODERS.get().unwrap().rx_channel(id).unwrap().create(settings, rate).unwrap();
    chunks(ch.as_mut(), iq)
}

fn payloads(out: &ChannelOutput, kind: &str) -> Vec<Value> {
    out.events.iter().filter(|e| e.kind == kind).map(|e| e.payload.clone()).collect()
}

/// These fields of each payload.
fn fields(v: &[Value], keys: &[&str]) -> Vec<Vec<Value>> {
    v.iter().map(|p| keys.iter().map(|k| p[*k].clone()).collect()).collect()
}

/// FM of a frequency track (Hz) at `rate`, with silence of `pad` samples around it and seeded noise.
fn fm(freq: &[f32], rate: f64, pad: usize, noise: f32) -> Vec<Complex32> {
    let (mut ph, mut x) = (0f64, 0x2468_ACE1u32);
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * noise
    };
    let quiet = std::iter::repeat_n(None, pad);
    quiet
        .clone()
        .chain(freq.iter().map(|&f| Some(f)))
        .chain(quiet)
        .map(|f| {
            let n = Complex32::new(rnd(), rnd());
            match f {
                Some(f) => {
                    ph = (ph + std::f64::consts::TAU * f as f64 / rate) % std::f64::consts::TAU;
                    Complex32::from_polar(0.5, ph as f32) + n
                }
                None => n,
            }
        })
        .collect()
}

/// The audio's frequency from its zero crossings, after the first 0.2 s.
fn tone_hz(audio: &[f32]) -> f64 {
    let a = &audio[(AUDIO_RATE * 0.2) as usize..];
    let crossings = a.windows(2).filter(|w| (w[0] > 0.0) != (w[1] > 0.0)).count();
    crossings as f64 / 2.0 / (a.len() as f64 / AUDIO_RATE)
}

#[test]
fn decoder_block_feeds_two_decoders_from_one_receiver() {
    use sdr_ch_aprs::synth::{afsk_audio, frame};
    let rate = 48_000.0;
    let f = frame("OZ1ABC-9", "APRS", &["WIDE1-1"], "!5540.12N/01234.56E>Driving around");
    // One receiver, a gain stage in front, two decoders behind it.
    let g = graph(json!({
        "blocks": [
            { "id": "iq", "kind": "iq_in", "params": { "rate_hz": 48000 } },
            { "id": "agc", "kind": "complex_agc" },
            { "id": "aprs", "kind": "decoder", "params": { "plugin": "aprs" } },
            { "id": "radio", "kind": "decoder", "params": { "plugin": "radio", "settings": "{\"mode\": \"Nfm\"}" } },
            { "id": "audio", "kind": "audio_out" },
        ],
        "edges": [["iq", 0, "agc", 0], ["agc", 0, "aprs", 0], ["iq", 0, "radio", 0], ["radio", 0, "audio", 0]]
    }));
    // The radio needs 250 kS/s: the build says so at 48 kS/s.
    init();
    let e = Flow::new(g.clone(), rate).err().unwrap();
    assert!(e.contains("needs at least 250000"), "{e}");
    let mut wide = g;
    wide.blocks[0].params.insert("rate_hz".into(), json!(250_000));
    let wide_rate = 288_000.0;
    let up = fm(&afsk_audio(&f, wide_rate as f32).iter().map(|a| a * 3_000.0).collect::<Vec<_>>(), wide_rate, 24_000, 0.05);
    let out = run_graph(wide, wide_rate, &up);
    let aprs = payloads(&out, "aprs");
    assert_eq!(aprs.len(), 1, "{:?}", out.events);
    assert_eq!(aprs[0]["from"], "OZ1ABC-9");
    assert!(!out.audio.is_empty(), "the radio's sound comes out");
    // Errors name the block.
    let bad = |params: Value| {
        let g = graph(json!({ "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "d", "kind": "decoder", "params": params }], "edges": [["iq", 0, "d", 0]] }));
        Flow::new(g, 48e3).err().unwrap()
    };
    assert!(bad(json!({ "plugin": "warp" })).contains("no decoder called"));
    assert!(bad(json!({ "plugin": "flow" })).contains("no decoder called"));
    assert!(bad(json!({ "plugin": "aprs", "settings": "{" })).contains("settings"));
}

#[test]
fn opened_aprs_decodes_as_the_decoder() {
    use sdr_ch_aprs::synth::{afsk_audio, frame};
    let rate = 48_000.0;
    let f = frame("OZ1ABC-9", "APRS", &["WIDE1-1"], "!5540.12N/01234.56E>Driving around");
    let iq = fm(&afsk_audio(&f, rate as f32).iter().map(|a| a * 3_000.0).collect::<Vec<_>>(), rate, 4_000, 0.1);
    let want = payloads(&run_decoder("aprs", Value::Null, rate, &iq), "aprs");
    assert_eq!(want.len(), 1);
    assert_eq!(payloads(&run_graph(opened("APRS"), rate, &iq), "aprs"), want);
}

/// EV1527 frames (24 bits: 1 = 3t on, t off; 0 = t, 3t; then t, 31t) as on/off keying.
fn ook(rate: f64) -> Vec<Complex32> {
    let t = 320u32;
    let frame: Vec<u32> = (0..24).rev().flat_map(|i| if (0xA5C3E7u32 >> i) & 1 == 1 { [3 * t, t] } else { [t, 3 * t] }).chain([t, 31 * t]).collect();
    let us = |n: u32| (n as f64 * rate / 1e6) as usize;
    let mut iq = vec![Complex32::default(); us(20_000)];
    for (k, &d) in frame.iter().cycle().take(3 * frame.len()).enumerate() {
        let on = if k % 2 == 0 { 0.5 } else { 0.0 };
        iq.extend((0..us(d)).map(|i| Complex32::from_polar(on, 0.3 * i as f32)));
    }
    iq.extend(vec![Complex32::default(); (rate * 0.8) as usize]);
    iq
}

#[test]
fn opened_ism_front_end_decodes_as_the_decoder() {
    let rate = 250_000.0;
    let iq = ook(rate);
    let keys = ["protocol", "id", "channel", "values"];
    let want = fields(&payloads(&run_decoder("ism", Value::Null, rate, &iq), "ism"), &keys);
    assert_eq!(want, vec![vec![json!("ev1527"), json!("A5C3E"), json!("7"), want[0][3].clone()]]);
    let out = run_graph(opened("ISM"), rate, &iq);
    assert_eq!(fields(&payloads(&out, "ism"), &keys), want);
    // Its time probe triggered on the rising edge: the trigger sits after the 10 % before it.
    let time = out.events.iter().find(|e| e.payload["probe"] == "time").expect("time probe");
    let tr = time.payload["points"][1].as_array().unwrap();
    assert_eq!(tr.len(), 1024);
    let pre = time.payload["pre"].as_u64().unwrap() as usize;
    assert_eq!((tr[pre - 1].as_f64(), tr[pre].as_f64()), (Some(0.0), Some(1.0)));
}

/// The radio's own NFM, AM and USB and the opened graphs play the same 1 kHz tone.
#[test]
fn opened_receivers_play_as_the_radio() {
    let rate = 250_000.0;
    let n = rate as usize;
    let tone = |i: usize| (TAU * 1000.0 * i as f32 / rate as f32).sin();
    let fm_iq = fm(&(0..n).map(|i| 3_000.0 * tone(i)).collect::<Vec<_>>(), rate, 0, 0.0);
    let am_iq: Vec<Complex32> = (0..n).map(|i| Complex32::new(0.5 * (1.0 + 0.5 * tone(i)), 0.0)).collect();
    let usb_iq: Vec<Complex32> = (0..n).map(|i| Complex32::from_polar(0.5, TAU * 1000.0 * i as f32 / rate as f32)).collect();
    for (name, mode, iq) in [("NFM", "Nfm", fm_iq), ("AM", "Am", am_iq), ("SSB", "Usb", usb_iq)] {
        let plain = tone_hz(&run_decoder("radio", json!({ "mode": mode }), rate, &iq).audio);
        let ours = tone_hz(&run_graph(opened(name), rate, &iq).audio);
        assert!((plain - 1000.0).abs() < 20.0 && (ours - 1000.0).abs() < 20.0, "{name}: radio {plain} Hz, graph {ours} Hz");
    }
}

#[test]
fn opened_pocsag_decodes_as_the_decoder() {
    use sdr_ch_pager::synth::{message, transmission};
    let rate = 48_000.0;
    let msgs = [(1_234_567, message(1_234_567, 3, "Flowgraph test page", false)), (8_001, message(8_001, 0, "0123456789", true))];
    let bits = transmission(&msgs, &|_| 0);
    // 1 is the lower tone.
    let freq: Vec<f32> = bits.iter().flat_map(|&b| std::iter::repeat_n(if b { -4_500.0 } else { 4_500.0 }, 40)).collect();
    let iq = fm(&freq, rate, 10_000, 0.1);
    let keys = ["protocol", "address", "function", "kind", "text"];
    let want = fields(&payloads(&run_decoder("pager", json!({ "baud": 1200 }), rate, &iq), "pager"), &keys);
    assert_eq!(want.len(), 2, "{want:?}");
    assert_eq!(fields(&payloads(&run_graph(opened("POCSAG"), rate, &iq), "pager"), &keys), want);
}

#[test]
fn opened_rtty_decodes_as_the_decoder() {
    let rate = 48_000.0;
    let text = "RYRYRY THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG 0123456789";
    let freq = sdr_ch_fsk::synth::rtty(text, 45.45, 170.0, false, rate);
    let iq = fm(&freq, rate, 0, 0.05);
    let join = |out: &ChannelOutput| payloads(out, "rtty").iter().map(|p| p["text"].as_str().unwrap_or("").to_string()).collect::<String>();
    let plain = join(&run_decoder("rtty", Value::Null, rate, &iq));
    let ours = join(&run_graph(opened("RTTY"), rate, &iq));
    assert!(plain.contains("LAZY DOG"), "{plain:?}");
    assert!(ours.contains("THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG"), "{ours:?}");
}

/// MDC1200, FleetSync and end-of-train bursts as FFSK audio at 48 kHz (peak 0.7 of the deviation).
fn ffsk_audio() -> Vec<f32> {
    use sdr_ch_tones::{eot, fleetsync, mdc1200};
    let mut bits = mdc1200::burst(&[(0x35, 0x89, 0x5678), (0x83, 0x0D, 0x1234)]);
    bits.extend(vec![true; 240]);
    bits.extend(fleetsync::burst(&[0xFE80_0830_5305_9B6C]));
    bits.extend(eot::burst(&eot::packet(1234, 90, false, true)));
    sdr_dsp::ffsk::modulate(bits, 48_000.0)
}

#[test]
fn opened_ffsk_decodes_as_the_decoder() {
    let rate = 48_000.0;
    let freq: Vec<f32> = ffsk_audio().iter().map(|a| 0.7 * 5_000.0 * a + 300.0).collect();
    let iq = fm(&freq, rate, 4_800, 0.1);
    let keys = ["unit", "from", "meaning", "ptt", "pressure_psi"];
    let kinds = |out: &ChannelOutput| out.events.iter().filter(|e| e.kind != "flow_probe").map(|e| (e.kind.clone(), keys.iter().map(|k| e.payload[*k].clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
    let plain = run_decoder("tones", json!({ "dtmf": false, "selcall": "off", "twotone": false, "selcal_aero": false }), rate, &iq);
    let want = kinds(&plain);
    assert_eq!(want.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(), ["mdc1200", "fleetsync", "eot"], "{want:?}");
    assert_eq!(kinds(&run_graph(opened("FFSK"), rate, &iq)), want);
}

#[test]
fn opened_ais_decodes_as_the_decoder() {
    use sdr_ch_ais::synth::{gmsk, on_air_levels, position};
    let rate = 96_000.0;
    let gap = vec![Complex32::default(); 2_000];
    let mut iq = gap.clone();
    iq.extend(gmsk(&on_air_levels(&position(219_000_123, -55.7, 12.5, 12.3, 234.5, 233)), rate, -25_000.0));
    iq.extend(&gap);
    let keys = ["mmsi", "lat", "lon", "channel", "nmea"];
    let want = fields(&payloads(&run_decoder("ais", Value::Null, rate, &iq), "ais"), &keys);
    assert_eq!(want.len(), 1);
    assert_eq!(fields(&payloads(&run_graph(opened("AIS"), rate, &iq), "ais"), &keys), want);
}

#[test]
fn opened_adsb_decodes_as_the_decoder() {
    use sdr_ch_adsb::synth::{identification, pulses};
    let rate = 2_400_000.0;
    let mut iq = vec![Complex32::default(); 10_000];
    for _ in 0..3 {
        iq.extend(pulses(&identification(0x4CA2D5, "RSDR42"), rate).iter().map(|&p| Complex32::from_polar(0.5 * p, 1.0)));
        iq.extend(vec![Complex32::default(); 5_000]);
    }
    iq.extend(vec![Complex32::default(); (rate * 0.3) as usize]);
    let keys = ["icao", "callsign"];
    let want = fields(&payloads(&run_decoder("adsb", Value::Null, rate, &iq), "aircraft"), &keys);
    assert!(!want.is_empty() && want[0][1] == "RSDR42", "{want:?}");
    assert_eq!(fields(&payloads(&run_graph(opened("ADS-B"), rate, &iq), "aircraft"), &keys), want);
}

#[test]
fn opened_apt_decodes_as_the_decoder() {
    use sdr_ch_wxsat::apt_synth::{freq, line_words};
    let rate = 250_000.0;
    let img = |y: usize, k: usize| (0..909).map(|x| ((x * k + y * 7) % 256) as u8).collect::<Vec<_>>();
    let words: Vec<u8> = (0..8).flat_map(|y| line_words(&img(y, 1), &img(y, 3))).collect();
    let iq = fm(&freq(&words, rate), rate, 0, 0.05);
    let lines = |out: &ChannelOutput| payloads(out, "wxsat_line").iter().map(|p| p["pixels_b64"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let plain = lines(&run_decoder("wxsat", json!({ "mode": "apt" }), rate, &iq));
    let ours = lines(&run_graph(opened("NOAA APT"), rate, &iq));
    assert!(plain.len() >= 5, "{}", plain.len());
    assert!(ours.len() >= plain.len() - 1 && ours.len() <= plain.len() + 1, "{} against {}", ours.len(), plain.len());
}

/// Each protocol block on its own input: what the decoder makes of the same frames or bits.
#[test]
fn protocol_blocks_decode_their_input() {
    init();
    let one = |kind: &str, params: Value, rate: f64, input: Buf| {
        let spec = BlockSpec { id: "b".into(), kind: kind.into(), params: serde_json::from_value(params).unwrap(), pos: [0.0; 2] };
        let (mut b, _) = blocks::make(&spec, rate).unwrap();
        let mut out = ChannelOutput::default();
        b.work(&[], &[&input], &mut [], &mut out);
        out
    };
    let f = sdr_ch_aprs::synth::frame("OZ1ABC", "APRS", &[], ">hello");
    let out = one("aprs_frames", json!({}), 1200.0, Buf { p: vec![f, vec![1, 2, 3]], ..Default::default() });
    assert_eq!(payloads(&out, "aprs").len(), 1);
    assert_eq!(payloads(&out, "aprs")[0]["from"], "OZ1ABC");

    let msg = sdr_ch_ais::synth::position(219_000_123, -55.7, 12.5, 12.3, 234.5, 233);
    let bytes: Vec<u8> = msg.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8)).collect();
    let out = one("ais_frames", json!({ "channel": "B" }), 9600.0, Buf { p: vec![bytes], ..Default::default() });
    let ais = payloads(&out, "ais");
    assert_eq!((ais[0]["mmsi"].as_u64(), ais[0]["channel"].as_str()), (Some(219_000_123), Some("B")));

    let bits: Vec<u8> = sdr_ch_pager::synth::transmission(&[(42, sdr_ch_pager::synth::message(42, 3, "HI", false))], &|_| 0).iter().map(|&b| u8::from(!b)).collect();
    let out = one("pocsag_bits", json!({ "baud": "512" }), 512.0, Buf { b: bits, ..Default::default() });
    let p = payloads(&out, "pager");
    assert_eq!((p[0]["address"].as_u64(), p[0]["text"].as_str(), p[0]["baud"].as_u64()), (Some(42), Some("HI"), Some(512)));
    assert!(payloads(&one("pocsag_bits", json!({}), 512.0, Buf { b: vec![1, 0, 1, 1, 0, 0, 1, 0], ..Default::default() }), "pager").is_empty());

    // RTTY: 8 samples a bit, mark idle, then "RY" (letters shift first) and stop bits.
    let mut levels = vec![1.0f32; 80];
    for code in [0x1F_u8, 0x0A, 0x15] {
        let bits = std::iter::once(false).chain((0..5).map(|k| code >> k & 1 == 1)).chain([true, true]);
        levels.extend(bits.flat_map(|b| [if b { 1.0 } else { -1.0 }; 8]));
    }
    levels.extend([1.0; 40]);
    let out = one("rtty_levels", json!({ "baud": 100 }), 800.0, Buf { r: levels.clone(), ..Default::default() });
    assert_eq!(payloads(&out, "rtty")[0]["text"], "RY");
    let inverted: Vec<f32> = levels.iter().map(|l| -l).collect();
    let out = one("rtty_levels", json!({ "baud": 100, "polarity": "inverted" }), 800.0, Buf { r: inverted, ..Default::default() });
    assert_eq!(payloads(&out, "rtty")[0]["text"], "RY");

    // FFSK: soft bits straight from the bursts; a run of random bits gives nothing.
    let (mut audio, mut soft) = (Vec::new(), Vec::new());
    sdr_dsp::Resampler::new(48_000.0, 8_000.0).process(&ffsk_audio(), &mut audio);
    sdr_dsp::ffsk::FfskDemod::new(8_000.0).process(&audio, &mut soft);
    let out = one("ffsk_bits", json!({}), 1200.0, Buf { r: soft, ..Default::default() });
    assert_eq!(out.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["mdc1200", "fleetsync", "eot"]);
    let mut r = rnd(11);
    let noise: Vec<f32> = (0..4_000).map(|_| r() - 0.5).collect();
    assert!(one("ffsk_bits", json!({}), 1200.0, Buf { r: noise, ..Default::default() }).events.is_empty());

    // ISM: the same frames as levels, at 250 kS/s.
    let lv: Vec<f32> = ook(250_000.0).iter().map(|z| if z.norm() > 0.25 { 1.0 } else { 0.0 }).collect();
    let out = one("ism_levels", json!({}), 250_000.0, Buf { r: lv, ..Default::default() });
    assert_eq!(payloads(&out, "ism")[0]["id"], "A5C3E");

    // ADS-B and APT refuse rates they cannot use.
    let spec = |kind: &str| BlockSpec { id: "b".into(), kind: kind.into(), ..Default::default() };
    assert!(blocks::make(&spec("adsb_magnitude"), 1e6).err().unwrap().contains("2 MS/s"));
    assert!(blocks::make(&spec("apt_words"), 48e3).err().unwrap().contains("4160"));
    let mag = sdr_ch_adsb::synth::pulses(&sdr_ch_adsb::synth::identification(0x4CA2D5, "RSDR42"), 2e6);
    let mut input = vec![0.0f32; 1000];
    input.extend(&mag);
    input.extend(vec![0.0; 600_000]);
    let out = one("adsb_magnitude", json!({}), 2e6, Buf { r: input, ..Default::default() });
    assert_eq!(payloads(&out, "aircraft")[0]["callsign"], "RSDR42");
}

fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rustsdr-flow-{}-{name}", std::process::id()))
}

#[test]
fn file_sinks_write_raw_and_wav() {
    let iq: Vec<Complex32> = (0..1000).map(|i| Complex32::new(i as f32 / 1000.0, -0.5)).collect();
    for (kind, format, ext) in [("file_sink", "raw", "cf32"), ("file_sink", "wav", "wav"), ("file_sink_real", "raw", "f32"), ("file_sink_real", "wav", "wav")] {
        let path = temp(&format!("{kind}.{ext}"));
        let spec = BlockSpec { id: "f".into(), kind: kind.into(), params: serde_json::from_value(json!({ "path": path.to_str().unwrap(), "format": format })).unwrap(), pos: [0.0; 2] };
        let (mut b, rate) = blocks::make(&spec, 48_000.0).unwrap();
        assert_eq!(rate, 48_000.0);
        let input = if kind == "file_sink" { Buf { c: iq.clone(), ..Default::default() } } else { Buf { r: iq.iter().map(|z| z.re).collect(), ..Default::default() } };
        let mut out = ChannelOutput::default();
        for _ in 0..2 {
            b.work(&[], &[&input], &mut [], &mut out);
        }
        drop(b);
        let want: Vec<f32> = (0..2).flat_map(|_| if kind == "file_sink" { iq.iter().flat_map(|z| [z.re, z.im]).collect::<Vec<_>>() } else { iq.iter().map(|z| z.re).collect() }).collect();
        let got: Vec<f32> = if format == "wav" {
            let r = hound::WavReader::open(&path).unwrap();
            assert_eq!((r.spec().channels, r.spec().sample_rate), (if kind == "file_sink" { 2 } else { 1 }, 48_000));
            r.into_samples::<f32>().map(|s| s.unwrap()).collect()
        } else {
            std::fs::read(&path).unwrap().as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
        };
        _ = std::fs::remove_file(&path);
        assert_eq!(got, want, "{kind} {format}");
        assert!(out.events.is_empty());
    }
    // No path, or one that cannot be written, stops the build with the block's name.
    let spec = |path: &str| BlockSpec { id: "f".into(), kind: "file_sink".into(), params: [("path".to_string(), json!(path))].into(), pos: [0.0; 2] };
    assert!(blocks::make(&spec(""), 48e3).err().unwrap().contains("choose a file"));
    let missing = temp("no-such-dir").join("x.cf32");
    assert!(blocks::make(&spec(missing.to_str().unwrap()), 48e3).err().unwrap().contains("cannot write"));
}

#[test]
fn time_probe_triggers_on_level_edge_and_tag() {
    let rate = 1_500.0; // 100 samples between updates
    let run = |params: Value, a: &[f32], tags: &[(usize, &str)]| {
        let mut spec = BlockSpec { id: "t".into(), kind: "time_probe".into(), params: serde_json::from_value(params).unwrap(), pos: [0.0; 2] };
        spec.params.insert("length".into(), json!(16));
        spec.params.insert("pre".into(), json!(25));
        assert_eq!(ports(&spec).0.len(), sinks::traces(&spec));
        let (mut b, _) = blocks::make(&spec, rate).unwrap();
        let first = Buf { r: a.to_vec(), tags: tags.iter().map(|&(at, k)| Tag::new(at, k, json!(1))).collect(), ..Default::default() };
        let second = Buf { r: a.iter().map(|v| -v).collect(), ..Default::default() };
        let mut out = ChannelOutput::default();
        b.work(&[], &[&first, &second], &mut [], &mut out);
        out.events.into_iter().map(|e| e.payload).collect::<Vec<_>>()
    };
    // A ramp from -1 up to 1 and back down, twice.
    let wave: Vec<f32> = (0..400).map(|i| 1.0 - ((i % 200) as f32 / 50.0 - 2.0).abs()).collect();
    let trace = |p: &Value, k: usize| p["points"][k].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect::<Vec<_>>();
    let rising = run(json!({ "trigger": "level", "level": 0.5, "edge": "rising" }), &wave, &[]);
    assert_eq!(rising.len(), 2, "one per 200 samples, at most 15 a second");
    let t = trace(&rising[0], 0);
    // 4 samples before the trigger, the trigger the first at or above the level.
    assert_eq!(t.len(), 16);
    assert!(t[3] < 0.5 && t[4] >= 0.5 && t[5] > t[4], "{t:?}");
    assert_eq!(trace(&rising[0], 1), t.iter().map(|v| -v).collect::<Vec<_>>(), "the second trace at the same time");
    let falling = run(json!({ "trigger": "level", "level": 0.5, "edge": "falling" }), &wave, &[]);
    let t = trace(&falling[0], 0);
    assert!(t[3] > 0.5 && t[4] <= 0.5 && t[5] < t[4], "{t:?}");
    let tagged = run(json!({ "trigger": "tag", "tag": "sync", "traces": 1 }), &wave, &[(150, "other"), (170, "sync")]);
    assert_eq!(tagged.len(), 1);
    assert!((trace(&tagged[0], 0)[4] - wave[170]).abs() < 1e-3);
    assert_eq!(tagged[0]["points"].as_array().unwrap().len(), 1);
    // Never above the level: nothing; free: about 15 a second.
    assert!(run(json!({ "trigger": "level", "level": 2.0 }), &wave, &[]).is_empty());
    assert_eq!(run(json!({ "trigger": "free" }), &wave, &[]).len(), 4);
}


#[test]
fn opened_graphs_check_and_name_real_decoders() {
    init();
    let graphs = decoder_graphs();
    assert_eq!(graphs.len(), 11);
    for (id, name, g) in graphs {
        check(&g).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(DECODERS.get().unwrap().rx_channel(id).is_some(), "{name}: {id}");
    }
}

/// One block run over `input` in chunks; its first output, all runs joined.
fn chunked(kind: &str, params: Value, rate: f64, input: &[f32], chunk: usize) -> (Buf, f64) {
    let spec = BlockSpec { id: "b".into(), kind: kind.into(), params: serde_json::from_value(params).unwrap(), pos: [0.0; 2] };
    let (mut b, out_rate) = blocks::make(&spec, rate).unwrap();
    let mut all = Buf::default();
    for c in input.chunks(chunk) {
        let mut outs = vec![Buf::default()];
        b.work(&[], &[&Buf { r: c.to_vec(), ..Default::default() }], &mut outs, &mut ChannelOutput::default());
        all.b.extend(&outs[0].b);
        all.r.extend(&outs[0].r);
    }
    (all, out_rate)
}

/// Seeded bits and Gaussian-ish noise.
fn rnd(seed: u32) -> impl FnMut() -> f32 {
    let mut x = seed;
    move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32
    }
}

/// The K = 3 (7, 5) code through the default trellis: Viterbi gives back the bits through noise
/// and wrong coded bits, BCJR's soft bits have their signs; bad tables are refused.
#[test]
fn trellis_decoders_on_the_7_5_code() {
    let mut r = rnd(7);
    let bits: Vec<u8> = (0..400).map(|_| u8::from(r() > 0.5)).collect();
    let (mut s1, mut s0) = (0u8, 0u8);
    let mut soft = Vec::new();
    for (n, &u) in bits.iter().enumerate() {
        for (k, c) in [u ^ s1 ^ s0, u ^ s0].into_iter().enumerate() {
            let noise = (r() + r() + r() - 1.5) * 0.6;
            // Every 37th coded bit arrives wrong.
            let wrong = (2 * n + k) % 37 == 5;
            soft.push(if (c == 1) != wrong { 1.0 } else { -1.0 } + noise);
        }
        (s1, s0) = (u, s1);
    }
    let (v, rate) = chunked("trellis_viterbi", json!({}), 9600.0, &soft, 50);
    assert_eq!(rate, 4800.0);
    assert_eq!(v.b.len(), 400 - 64, "all but the traceback depth");
    assert_eq!(v.b[..], bits[..v.b.len()]);
    let (b, _) = chunked("trellis_bcjr", json!({ "block": 100 }), 9600.0, &soft, 64);
    assert_eq!(b.r.len(), 400);
    let wrong = b.r.iter().zip(&bits).filter(|(l, x)| (**l > 0.0) != (**x == 1)).count();
    assert!(wrong <= 2, "{wrong} of 400 wrong");
    let bad = |p: Value| blocks::make(&BlockSpec { id: "t".into(), kind: "trellis_viterbi".into(), params: serde_json::from_value(p).unwrap(), pos: [0.0; 2] }, 48e3).err().unwrap();
    assert!(bad(json!({ "inputs": 3 })).contains("inputs per step"));
    assert!(bad(json!({ "next": "0, 2, 0" })).contains("one entry per state"));
    assert!(bad(json!({ "next": "0, 4, 0, 2, 1, 3, 1, 3" })).contains("not one of the 4 states"));
    assert!(bad(json!({ "outputs": "0, 3, 3, 0, 2, 1, 1, 4" })).contains("does not fit"));
    assert!(bad(json!({ "next": "0, x, 0, 2, 1, 3, 1, 3" })).contains("not a whole number"));
}

/// Hamming (7, 4) as LDPC checks: a weak wrong bit is corrected and the 4 data bits come out.
#[test]
fn ldpc_corrects_a_wrong_bit() {
    // 1011 → parity 001.
    let cw = [1u8, 0, 1, 1, 0, 0, 1];
    let mut soft: Vec<f32> = cw.iter().map(|&b| if b == 1 { 1.0 } else { -1.0 }).collect();
    soft[2] = -0.4;
    let clean: Vec<f32> = [0u8, 1, 1, 0, 0, 1, 1].iter().map(|&b| if b == 1 { 0.9 } else { -0.9 }).collect();
    soft.extend(clean);
    let (out, rate) = chunked("ldpc", json!({}), 7000.0, &soft, 5);
    assert_eq!(rate, 4000.0);
    assert_eq!(out.b, vec![1, 0, 1, 1, 0, 1, 1, 0]);
    let (all, _) = chunked("ldpc", json!({ "keep": 0 }), 7000.0, &soft[..7], 7);
    assert_eq!(all.b, cw);
    let bad = |c: &str| blocks::make(&BlockSpec { id: "l".into(), kind: "ldpc".into(), params: [("checks".to_string(), json!(c))].into(), pos: [0.0; 2] }, 48e3).err().unwrap();
    assert!(bad("0 1 9").contains("past the codeword"));
    assert!(bad("0; 1 2").contains("two bit positions"));
    assert!(bad("0 a").contains("not a bit position"));
}

/// The PBCH's polar code (K 56 with CRC-24C, E 864) decodes through noise; an unsupported size
/// is refused.
#[test]
fn polar_decodes_the_pbch_code() {
    let mut r = rnd(11);
    let mut c: Vec<u8> = (0..32).map(|_| u8::from(r() > 0.5)).collect();
    let crc = sdr_dsp::crc::crc24_bits(c.iter().map(|&b| b == 1), 0xB2_B117, 0);
    c.extend((0..24).map(|i| (crc >> (23 - i) & 1) as u8));
    assert!(codes::crc24c_ok(&c));
    let coded = sdr_dsp::polar::Polar::new(56, 864, 9, true).encode(&c);
    let soft: Vec<f32> = coded.iter().map(|&b| if b == 1 { 1.0 } else { -1.0 } + (r() + r() + r() - 1.5) * 1.5).collect();
    let (out, _) = chunked("polar", json!({}), 864.0, &soft, 300);
    assert_eq!(out.b, c);
    // Noise alone passes no CRC.
    let noise: Vec<f32> = (0..864).map(|_| r() - 0.5).collect();
    assert!(chunked("polar", json!({}), 864.0, &noise, 864).0.b.is_empty());
    let spec = BlockSpec { id: "p".into(), kind: "polar".into(), params: [("k".to_string(), json!(200))].into(), pos: [0.0; 2] };
    assert!(blocks::make(&spec, 48e3).err().unwrap().contains("no polar code"));
}

// The opened graphs on real recordings (testdata/golden.sh downloads them; `--ignored` runs them).

/// A 16-bit mono WAV's rate and samples (±1), from the path in `var`.
fn wav_audio(var: &str) -> (f64, Vec<f32>) {
    let wav = std::fs::read(std::env::var(var).unwrap_or_else(|_| panic!("{var}"))).unwrap();
    let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
    let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
    (rate, data.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect())
}

/// `RUSTSDR_FLOW_MIN`, else 1.
fn least() -> usize {
    std::env::var("RUSTSDR_FLOW_MIN").map_or(1, |v| v.parse().unwrap())
}

/// Frames whose CRC checks that the APRS decoder's demodulator reads from audio at `rate`.
fn afsk_frames(audio: &[f32], rate: f64) -> usize {
    let mut d = sdr_ch_aprs::Afsk::new(rate);
    audio.chunks(4096).map(|c| d.process(c).len()).sum()
}

/// handiko/gr-APRS's FM-demodulated audio (`RUSTSDR_APRS_WAV`), FM-modulated again at 48 kS/s
/// with 3 kHz deviation at full scale. The opened APRS graph decodes at least `RUSTSDR_FLOW_MIN`
/// packets and within 5 % of what the APRS decoder decodes from the same IQ. The NFM, AM and USB
/// receiver graphs, each given the audio its way, play it at a sane level (RMS −30 to −3 dBFS,
/// under 0.1 % of samples past full scale), and the APRS demodulator reads within 5 % as many
/// frames from what they play as from the recording itself.
/// `RUSTSDR_APRS_WAV=path cargo test -p sdr-ch-flow real_aprs_recording -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_aprs_recording_through_opened_graphs() {
    let (wav_rate, audio) = wav_audio("RUSTSDR_APRS_WAV");
    let rate = 48_000.0;
    let audio = sdr_dsp::modulate::resample(&audio, wav_rate, rate);
    let reference = afsk_frames(&audio, rate);
    let fm_iq = fm(&audio.iter().map(|a| a * 3_000.0).collect::<Vec<_>>(), rate, 0, 0.0);
    let native = payloads(&run_decoder("aprs", Value::Null, rate, &fm_iq), "aprs").len();
    let ours = payloads(&run_graph(opened("APRS"), rate, &fm_iq), "aprs").len();
    println!("APRS: graph {ours} packets, decoder {native}; {reference} frames in the recording's audio");
    assert!(ours >= least() && ours * 20 >= native * 19, "graph {ours}, decoder {native}");

    let am_iq: Vec<Complex32> = audio.iter().map(|a| Complex32::new(0.5 * (1.0 + 0.8 * a.clamp(-1.0, 1.0)), 0.0)).collect();
    // The analytic signal: the audio's spectrum above the carrier only, as USB sends it.
    let mut usb_iq = Vec::new();
    sdr_dsp::filter::Hilbert::new(255).process(&audio, &mut usb_iq);
    for (name, iq) in [("NFM", fm_iq), ("AM", am_iq), ("SSB", usb_iq)] {
        let played = run_graph(opened(name), rate, &iq).audio;
        let rms = (played.iter().map(|a| a * a).sum::<f32>() / played.len() as f32).sqrt();
        let over = played.iter().filter(|a| a.abs() > 1.0).count() as f64 / played.len() as f64;
        let frames = afsk_frames(&played, AUDIO_RATE);
        println!("{name}: RMS {:.1} dBFS, {:.3} % past full scale, {frames} frames of {reference}", 20.0 * rms.log10(), over * 100.0);
        assert!((-30.0..=-3.0).contains(&(20.0 * rms.log10())) && over < 1e-3, "{name}: RMS {rms}, {over} past full scale");
        assert!(frames * 20 >= reference * 19, "{name}: {frames} frames of {reference}");
    }
}

/// jopohl/urh's `ook_overshoot.complex16s` (`RUSTSDR_ISM_IQ`, i8 pairs at 1 MS/s): the opened ISM
/// front end, its pulse level slider at half the bursts' peak (the capture's noise sits near 0.2,
/// above the slider's default), finds `RUSTSDR_ISM_EXPECT`, and nothing the ISM decoder does not
/// find (the decoder also reads a Bosch 7FFF, which no reference confirms; the graph does not).
/// `RUSTSDR_ISM_IQ=path cargo test -p sdr-ch-flow real_ism_recording -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_ism_recording_through_opened_graph() {
    let raw = std::fs::read(std::env::var("RUSTSDR_ISM_IQ").expect("RUSTSDR_ISM_IQ")).unwrap();
    let rate = 1e6;
    let mut iq: Vec<Complex32> = raw.as_chunks::<2>().0.iter().map(|c| Complex32::new(c[0] as i8 as f32, c[1] as i8 as f32) / 128.0).collect();
    iq.extend(vec![Complex32::default(); rate as usize]);
    let keys = ["protocol", "id"];
    let native = fields(&payloads(&run_decoder("ism", Value::Null, rate, &iq), "ism"), &keys);
    let mut g = opened("ISM");
    g.variables[0].value = json!(0.7);
    let ours = payloads(&run_graph(g, rate, &iq), "ism");
    println!("ISM: graph {:?}, decoder {native:?}", fields(&ours, &keys));
    assert!(!ours.is_empty() && fields(&ours, &keys).iter().all(|d| native.contains(d)));
    if let Ok(want) = std::env::var("RUSTSDR_ISM_EXPECT") {
        assert!(ours.iter().any(|p| p.to_string().contains(&want)), "no device with {want}");
    }
}

/// antirez/dump1090's `modes1.bin` (`RUSTSDR_MODES1_BIN`, u8 pairs at 2 MS/s): the opened ADS-B
/// graph reads at least `RUSTSDR_FLOW_MIN` messages, within 5 % of the decoder's on the same IQ,
/// and its one aircraft is 4D2023 (AMC421).
/// `RUSTSDR_MODES1_BIN=path cargo test -p sdr-ch-flow real_adsb_recording -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_adsb_recording_through_opened_graph() {
    let raw = std::fs::read(std::env::var("RUSTSDR_MODES1_BIN").expect("RUSTSDR_MODES1_BIN")).unwrap();
    let rate = 2e6;
    let mut iq: Vec<Complex32> = raw.as_chunks::<2>().0.iter().map(|&[i, q]| Complex32::new(i as f32 - 127.5, q as f32 - 127.5) / 128.0).collect();
    iq.extend(vec![Complex32::default(); 600_000]);
    // The decoder's running count of messages whose CRC checks.
    let messages = |out: &ChannelOutput| payloads(out, "adsb").last().map_or(0, |p| p["messages"].as_u64().unwrap());
    let native = messages(&run_decoder("adsb", Value::Null, rate, &iq));
    let out = run_graph(opened("ADS-B"), rate, &iq);
    let ours = messages(&out);
    println!("ADS-B: graph {ours} messages, decoder {native}");
    assert!(ours >= least() as u64 && ours * 20 >= native * 19, "graph {ours}, decoder {native}");
    let planes: std::collections::BTreeSet<(String, String)> = payloads(&out, "aircraft").iter().map(|p| (p["icao"].to_string(), p["callsign"].to_string())).collect();
    assert!(planes.contains(&("\"4D2023\"".into(), "\"AMC421\"".into())) && planes.iter().all(|p| p.0 == "\"4D2023\""), "{planes:?}");
}

/// martinber/noaa-apt's FM-demodulated pass (`RUSTSDR_APT_WAV`, 11025 Hz), resampled to 50 kS/s and
/// FM-modulated again with 17 kHz deviation at full scale: the opened APT graph gives at least
/// `RUSTSDR_FLOW_MIN` locked lines, within 1 % of the APT decoder's on the same IQ.
/// `RUSTSDR_APT_WAV=path cargo test -p sdr-ch-flow real_apt_recording -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_apt_recording_through_opened_graph() {
    let (wav_rate, audio) = wav_audio("RUSTSDR_APT_WAV");
    let rate = 50_000.0;
    init();
    let mut graph = FlowPlugin.create(serde_json::to_value(opened("NOAA APT")).unwrap(), rate).unwrap();
    let mut apt = sdr_ch_wxsat::Apt::new(rate);
    let (mut up, mut ph) = (sdr_dsp::Resampler::new(wav_rate, rate), 0f64);
    let (mut out, mut lines, mut a, mut iq) = (ChannelOutput::default(), Vec::new(), Vec::new(), Vec::new());
    // A block at a time: the whole pass at 50 kS/s would take a third of a gigabyte.
    for c in audio.chunks(8192) {
        a.clear();
        up.process(c, &mut a);
        iq.clear();
        iq.extend(a.iter().map(|&x| {
            ph = (ph + std::f64::consts::TAU * 17_000.0 * x.clamp(-1.0, 1.0) as f64 / rate) % std::f64::consts::TAU;
            Complex32::from_polar(0.5, ph as f32)
        }));
        graph.process(&iq, &mut out);
        apt.process(&iq, &mut lines);
        out.events.retain(|e| e.kind == "wxsat_line");
    }
    let (ours, native) = (out.events.len(), lines.iter().filter(|l| l.locked).count());
    println!("APT: graph {ours} locked lines, decoder {native} of {}", lines.len());
    assert!(ours >= least() && ours * 100 >= native * 99, "graph {ours}, decoder {native}");
}
