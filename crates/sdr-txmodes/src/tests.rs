//! Each signal modulated, then decoded by RustSDR's own receiver for it, and its width checked.

use super::*;
use num_complex::Complex32;
use rustfft::FftPlanner;
use serde_json::{Value, json};
use std::f64::consts::TAU;
use std::path::PathBuf;

/// Everything `signal` sends at `rate`, peak 0.5.
fn iq(signal: &str, rate: f64) -> Vec<Complex32> {
    let mut g = Generator::new(parse(signal).unwrap(), rate, 0.5).unwrap();
    let (mut out, mut b): (Vec<Complex32>, _) = (Vec::new(), vec![Complex32::default(); 4096]);
    loop {
        let n = g.fill(&mut b);
        if n == 0 {
            assert!(out.iter().all(|s| s.norm() <= 0.5001), "{signal}: above the level");
            return out;
        }
        out.extend_from_slice(&b[..n]);
    }
}

/// The signal 40 dB down (10 Hz resolution, averaged over the whole signal) lies within the half
/// width the gate is told.
fn check_width(signal: &str, x: &[Complex32], rate: f64) {
    check_half_width(signal, parse(signal).unwrap().half_width_hz(rate), x, rate);
}

fn check_half_width(signal: &str, half: f64, x: &[Complex32], rate: f64) {
    let n = (rate / 10.0) as usize;
    let fft = FftPlanner::new().plan_fft_forward(n);
    let mut psd = vec![0.0f64; n];
    for c in x.chunks_exact(n) {
        let mut b: Vec<Complex32> = c.iter().enumerate().map(|(i, s)| s * (0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()) as f32).collect();
        fft.process(&mut b);
        psd.iter_mut().zip(&b).for_each(|(p, s)| *p += s.norm_sqr() as f64);
    }
    let peak = psd.iter().fold(0.0f64, |a, b| a.max(*b));
    let hz = |k: usize| if k < n / 2 { k as f64 } else { k as f64 - n as f64 } * rate / n as f64;
    let widest = (0..n).filter(|&k| psd[k] >= peak * 1e-4).map(|k| hz(k).abs()).fold(0.0, f64::max);
    assert!(widest <= half, "{signal}: {widest:.0} Hz 40 dB down, the gate is told {half:.0}");
}

/// A temporary file name of this test run.
fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rustsdr_txmodes_{}_{name}", std::process::id()))
}

/// One second of 1 kHz (left) and 2 kHz (right) at 48 kHz, 16 bits, as a WAV.
fn wav_file(name: &str, stereo: bool) -> String {
    let p = temp(name);
    let spec = hound::WavSpec { channels: 1 + stereo as u16, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&p, spec).unwrap();
    for i in 0..48_000 {
        let t = i as f64 / 48_000.0;
        w.write_sample(((TAU * 1000.0 * t).sin() * 16_000.0) as i16).unwrap();
        if stereo {
            w.write_sample(((TAU * 2000.0 * t).sin() * 16_000.0) as i16).unwrap();
        }
    }
    w.finalize().unwrap();
    p.display().to_string()
}

/// Runs channel plugin `id` (registered by `register`) over `x` in 10 ms blocks; its audio (the
/// left channel when stereo) and right channel, and its events.
fn receive(register: fn(&mut sdr_plugin_api::Registry), id: &str, settings: Value, rate: f64, x: &[Complex32]) -> (Vec<f32>, Vec<f32>, Vec<(String, Value)>) {
    let mut reg = sdr_plugin_api::Registry::default();
    register(&mut reg);
    let mut ch = reg.rx_channel(id).unwrap().create(settings, rate).unwrap();
    let pad = vec![Complex32::default(); rate as usize / 2];
    let (mut l, mut r, mut ev) = (Vec::new(), Vec::new(), Vec::new());
    for c in pad.iter().chain(x).chain(&pad).copied().collect::<Vec<_>>().chunks(rate as usize / 100) {
        let mut out = sdr_plugin_api::ChannelOutput::default();
        ch.process(c, &mut out);
        if out.stereo {
            l.extend(out.audio.iter().step_by(2));
            r.extend(out.audio.iter().skip(1).step_by(2));
        } else {
            l.extend(&out.audio);
        }
        ev.extend(out.events.into_iter().map(|e| (e.kind.to_string(), e.payload)));
    }
    (l, r, ev)
}

/// Text of every event of `kind` in `field`, joined.
fn text(ev: &[(String, Value)], kind: &str, field: &str) -> String {
    ev.iter().filter(|e| e.0 == kind).filter_map(|e| e.1[field].as_str()).collect()
}

/// Level of `hz` in the radio's 48 kHz audio (second half), a full-scale sine = 1.
fn tone(audio: &[f32], hz: f64) -> f64 {
    let x = &audio[audio.len() / 2..];
    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, s)| {
        let ph = TAU * hz * i as f64 / sdr_ch_radio::AUDIO_RATE;
        (re + *s as f64 * ph.cos(), im + *s as f64 * ph.sin())
    });
    2.0 * f64::hypot(re, im) / x.len() as f64
}

#[test]
fn voice_tone_in_tone_out() {
    const RATE: f64 = 250_000.0;
    let mono = wav_file("mono.wav", false);
    for (kind, mode) in [("am", "Am"), ("nfm", "Nfm"), ("usb", "Usb"), ("lsb", "Lsb")] {
        let signal = format!("{kind}:{mono}");
        let x = iq(&signal, RATE);
        check_width(&signal, &x, RATE);
        let settings = json!({ "mode": mode, "bandwidth_hz": if kind == "am" { 10_000.0 } else { 12_500.0 }, "nfm_deviation_hz": 2500.0, "deemphasis_us": 750.0 });
        let settings = if kind.ends_with("sb") { json!({ "mode": mode }) } else { settings };
        let (audio, ..) = receive(sdr_ch_radio::register, "radio", settings, RATE, &x[..x.len() * 3 / 4]);
        let (one, three) = (tone(&audio, 1000.0), tone(&audio, 3000.0));
        assert!(one > 0.1 && three < 0.1 * one, "{kind}: 1 kHz {one:.3}, 3 kHz {three:.3}");
    }
    // Nothing in the other sideband: 60 dB down.
    let x = iq(&format!("usb:{mono}"), RATE);
    let at = |f: f64| x.iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, (-TAU * f * i as f64 / RATE) as f32)).sum::<Complex32>().norm();
    assert!(at(-1000.0) < 1e-3 * at(1000.0), "{} {}", at(-1000.0), at(1000.0));
    std::fs::remove_file(mono).unwrap();
}

#[test]
fn wfm_stereo_keeps_left_and_right_apart() {
    const RATE: f64 = 1_000_000.0;
    let stereo = wav_file("stereo.wav", true);
    let signal = format!("wfm:{stereo}");
    let x = iq(&signal, RATE);
    check_width(&signal, &x, RATE);
    let mut narrow = Vec::new();
    sdr_dsp::Decimator::new(4).process(&x, &mut narrow);
    let (l, r, _) = receive(sdr_ch_radio::register, "radio", json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 50.0 }), RATE / 4.0, &narrow[..narrow.len() * 3 / 4]);
    assert!(!r.is_empty(), "no stereo");
    let (l1, l2, r1, r2) = (tone(&l, 1000.0), tone(&l, 2000.0), tone(&r, 1000.0), tone(&r, 2000.0));
    assert!(l1 > 5.0 * l2 && r2 > 5.0 * r1, "left {l1:.3}/{l2:.3}, right {r1:.3}/{r2:.3}");
    std::fs::remove_file(stereo).unwrap();
}

#[test]
fn wfm_rds_names_the_station() {
    const RATE: f64 = 1_000_000.0;
    let mono = wav_file("rds.wav", false);
    let signal = format!("wfm:{mono},ps=RUSTSDR,pi=9201");
    let x = iq(&signal, RATE);
    check_width(&signal, &x, RATE);
    let mut narrow = Vec::new();
    sdr_dsp::Decimator::new(4).process(&x, &mut narrow);
    let (audio, _, ev) = receive(sdr_ch_radio::register, "radio", json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 50.0 }), RATE / 4.0, &narrow);
    let rds = &ev.iter().rev().find(|e| e.0 == "rds").expect("no RDS").1;
    assert_eq!((rds["pi"].as_str(), rds["ps"].as_str()), (Some("9201"), Some("RUSTSDR ")), "{rds}");
    assert!(tone(&audio[..audio.len() * 3 / 4], 1000.0) > 0.05, "the programme is still there");
    for bad in ["ps=TOOLONGNAME,pi=1234", "ps=X", "pi=1234", "ps=X,pi=XYZW"] {
        assert!(parse(&format!("wfm:{mono},{bad}")).is_err(), "{bad}");
    }
    std::fs::remove_file(mono).unwrap();
}

#[test]
fn cw_with_its_speed_decodes() {
    const RATE: f64 = 250_000.0;
    let fast = iq("cw:EEEEE TTTTT PARIS,60", 48_000.0);
    check_width("cw:EEEEE TTTTT PARIS,60", &fast, 48_000.0);
    let x = iq("cw:CQ TEST,25", RATE);
    check_width("cw:CQ TEST,25", &x, RATE);
    let (_, _, ev) = receive(sdr_ch_radio::register, "radio", json!({ "mode": "Cw", "bandwidth_hz": 500.0 }), RATE, &[x.clone(), x].concat());
    assert!(text(&ev, "text", "text").contains("CQ TEST"), "{:?}", text(&ev, "text", "text"));
}

#[test]
fn rtty_and_psk31_decode() {
    const RATE: f64 = 48_000.0;
    for (signal, id, want) in [("rtty:RYRYRY CQ CQ DE OZ1ABC OZ1ABC K", "rtty", "CQ CQ DE OZ1ABC"), ("psk31:CQ CQ DE OZ1ABC PSE K", "psk", "CQ CQ DE OZ1ABC PSE K")] {
        let x = iq(signal, RATE);
        check_width(signal, &x, RATE);
        let register = if id == "rtty" { sdr_ch_fsk::register } else { sdr_ch_psk::register };
        let (_, _, ev) = receive(register, id, Value::Null, RATE, &x);
        assert!(text(&ev, id, "text").contains(want), "{signal}: {:?}", text(&ev, id, "text"));
    }
}

/// USB on a 12 kHz IQ rate is the audio itself in the real part.
fn usb_audio(signal: &str, secs: f64) -> Vec<f32> {
    let x = iq(signal, NARROW_RATE);
    check_width(signal, &x, NARROW_RATE);
    let mut a: Vec<f32> = x.iter().map(|c| c.re).collect();
    a.resize((secs * NARROW_RATE) as usize, 0.0);
    a
}

#[test]
fn ft8_ft4_and_js8_decode() {
    for (kind, mode) in [("ft8", ft8::Mode::Ft8), ("ft4", ft8::Mode::Ft4)] {
        let audio = usb_audio(&format!("{kind}:CQ OZ1ABC JO65"), mode.period_s());
        let d = ft8::decode(&audio, mode, &Default::default());
        let mut h = Default::default();
        let got: Vec<String> = d.iter().filter_map(|d| ft8::unpack(&d.bits.clone().try_into().unwrap(), &mut h)).map(|m| m.text).collect();
        assert_eq!(got, ["CQ OZ1ABC JO65"], "{kind}");
        assert!(d.iter().all(|d| (d.freq_hz - AUDIO_HZ).abs() < 5.0 && d.dt_s.abs() < 0.1), "{kind}");
    }
    let audio = usb_audio("js8:OZ1ABC,HELLO WORLD", 15.0);
    let want = js8::build_frames("HELLO WORLD", "OZ1ABC", "", None, js8::Submode::Normal);
    let got = js8::decode(&audio, js8::Submode::Normal, &Default::default());
    assert!(got.iter().any(|d| d.frame == want[0]), "{} decodes", got.len());
}

#[test]
fn wspr_decodes() {
    let audio = usb_audio("wspr:OZ1ABC,JO65,23", 120.0);
    let got: Vec<_> = wspr::decode::decode(&audio).into_iter().map(|d| (d.message.call, d.message.grid, d.message.dbm)).collect();
    assert_eq!(got, [("OZ1ABC".to_string(), "JO65".to_string(), 23)]);
}

#[test]
fn sstv_picture_decodes() {
    const RATE: f64 = 24_000.0;
    let png = temp("card.png");
    image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 4) as u8, (y * 5) as u8, 128])).save(&png).unwrap();
    let signal = format!("sstv:{},Robot 36", png.display());
    let x = iq(&signal, RATE);
    check_width(&signal, &x, RATE);
    let (_, _, ev) = receive(sdr_ch_sstv::register, "sstv", json!({ "demod": "usb" }), RATE, &x);
    let pics: Vec<&Value> = ev.iter().filter(|e| e.0 == "picture").map(|e| &e.1).collect();
    assert_eq!(pics.first().map(|p| p["mode"].clone()), Some(json!("Robot 36")));
    assert!(ev.iter().filter(|e| e.0 == "sstv_line").count() > 200);
    std::fs::remove_file(png).unwrap();
}

#[test]
fn aprs_and_pocsag_decode() {
    const RATE: f64 = 48_000.0;
    let signal = "aprs:OZ1ABC-9>APRS,WIDE1-1:!5540.12N/01234.56E>Driving around";
    let x = iq(signal, RATE);
    check_width(signal, &x, RATE);
    let (_, _, ev) = receive(sdr_ch_aprs::register, "aprs", Value::Null, RATE, &x);
    let p = &ev.iter().find(|e| e.0 == "aprs").expect("no APRS packet").1;
    assert_eq!((p["from"].as_str(), p["comment"].as_str()), (Some("OZ1ABC-9"), Some("Driving around")));

    let signal = "pocsag:1234567,Hello from RustSDR";
    let x = iq(signal, RATE);
    check_width(signal, &x, RATE);
    let (_, _, ev) = receive(sdr_ch_pager::register, "pager", Value::Null, RATE, &x);
    let p = &ev.iter().find(|e| e.0 == "pager").expect("no page").1;
    assert_eq!((p["address"].as_u64(), p["text"].as_str()), (Some(1_234_567), Some("Hello from RustSDR")));
}

#[test]
fn cw_identification_follows_the_mode() {
    const RATE: f64 = 250_000.0;
    let mono = wav_file("id.wav", false);
    let plain = iq(&format!("nfm:{mono}"), RATE);
    let signal = format!("nfm:{mono},id=OZ1ABC");
    let with = iq(&signal, RATE);
    assert!(with.len() > plain.len() + RATE as usize * 2, "the ID adds a few seconds");
    check_width(&signal, &with, RATE);
    let (audio, ..) = receive(sdr_ch_radio::register, "radio", json!({ "mode": "Nfm", "nfm_deviation_hz": 2500.0 }), RATE, &with[plain.len()..]);
    assert!(tone(&audio, 800.0) > 0.02, "no 800 Hz ID tone");
    // CW itself gets "DE CALL" in its text.
    assert_eq!(parse("cw:TEST,id=OZ1ABC").unwrap().duration_s(), parse("cw:TEST DE OZ1ABC").unwrap().duration_s());
    std::fs::remove_file(mono).unwrap();
}

#[test]
fn bad_signals_are_refused() {
    for bad in ["am:/nonexistent.wav", "nfm:x.wav,abc", "cw:", "cw:HI,200", "rtty:", "ft8:HELLO THERE MY FRIEND", "js8:HELLO", "wspr:OZ1ABC,JO65", "wspr:OZ1ABC,JO65,21", "sstv:/nonexistent.png", "aprs:OZ1ABC", "pocsag:9999999,HI", "pocsag:HI", "tone:1000,id=me", "square"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    assert_eq!(parse("tone:1000"), Ok(Signal::Tone(1000.0)));
    assert!(parse("tone:1000").unwrap().duration_s().is_none());
}

#[test]
fn repeat_sends_the_message_with_silent_gaps() {
    const RATE: f64 = 48_000.0;
    let one = parse("pocsag:1234567,PERTEST packet error rate test").unwrap();
    let msg_s = one.duration_s().unwrap();
    let signal = "repeat:3,0.5,pocsag:1234567,PERTEST packet error rate test";
    let sig = parse(signal).unwrap();
    assert_eq!(sig.half_width_hz(RATE), one.half_width_hz(RATE));
    assert!((sig.duration_s().unwrap() - 3.0 * (msg_s + 0.5)).abs() < 1e-9);
    let x = iq(signal, RATE);
    let period = ((msg_s + 0.5) * RATE).round() as usize;
    assert_eq!(x.len(), 3 * period);
    let msg = iq("pocsag:1234567,PERTEST packet error rate test", RATE);
    let len = (msg_s * RATE) as usize;
    for k in 0..3 {
        let round = &x[k * period..(k + 1) * period];
        assert_eq!(&round[..len], &msg[..len], "round {k} is the message");
        // Past the resampler's tail the transmitter is off.
        assert!(round[len + (0.05 * RATE) as usize..].iter().all(|s| s.norm() == 0.0), "round {k}: a gap that is not silent");
    }
    check_width(signal, &x, RATE);
    let (_, _, ev) = receive(sdr_ch_pager::register, "pager", Value::Null, RATE, &x);
    assert_eq!(ev.iter().filter(|e| e.0 == "pager" && e.1["text"].as_str().is_some_and(|t| t.contains("PERTEST"))).count(), 3, "every packet decodes, its text intact");
}

#[test]
fn repeat_refuses_endless_signals_and_silly_counts() {
    for bad in ["repeat:3,1,carrier", "repeat:3,1,noise", "repeat:3,1,tone:1000", "repeat:3,1,sweep:-1000,1000", "repeat:0,1,carrier", "repeat:1001,1,cw:HI", "repeat:-1,1,cw:HI", "repeat:0,1,repeat:0,1,cw:HI", "repeat:3,-1,cw:HI", "repeat:3,4000,cw:HI", "repeat:3,1", "repeat:3,1,cw:"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    // The inner message keeps its own CW identification.
    let with_id = parse("repeat:2,0,cw:TEST,id=N0CALL").unwrap().duration_s().unwrap();
    assert_eq!(with_id, 2.0 * parse("cw:TEST DE N0CALL").unwrap().duration_s().unwrap());
}

#[test]
fn repeat_until_stopped_goes_on_in_whole_rounds() {
    const RATE: f64 = 48_000.0;
    let one = parse("cw:E").unwrap().duration_s().unwrap();
    let sig = parse("repeat:0,0.5,cw:E").unwrap();
    assert_eq!(sig.duration_s(), None, "no length of its own: the transmission's length bounds it");
    assert_eq!(sig.half_width_hz(RATE), parse("cw:E").unwrap().half_width_hz(RATE));
    let round = one + 0.5;
    // As many whole rounds as fit, never a cut message; none at all is refused.
    assert!((sig.fit_s(10.0).unwrap() - (10.0 / round).floor() * round).abs() < 1e-9);
    assert!(sig.fit_s(0.9 * round).is_err());
    assert_eq!(parse("cw:E").unwrap().fit_s(10.0), Ok(one));
    assert_eq!(parse("carrier").unwrap().fit_s(3.0), Ok(3.0));
    // The generator keeps going past any count: twenty rounds, each the message then silence.
    let mut g = Generator::new(sig, RATE, 0.5).unwrap();
    let period = (round * RATE).round() as usize;
    let mut x = vec![Complex32::default(); 20 * period];
    assert_eq!(g.fill(&mut x), x.len());
    let msg = iq("cw:E", RATE);
    let len = (one * RATE) as usize;
    for k in [0, 7, 19] {
        assert_eq!(&x[k * period..k * period + len], &msg[..len], "round {k}");
        assert!(x[k * period + len + 2400..(k + 1) * period].iter().all(|s| s.norm() == 0.0), "round {k}: the gap");
    }
}

#[test]
fn fixed_code_frames_decode_as_the_ism_channel_reads_them() {
    const RATE: f64 = 1_000_000.0;
    for (signal, protocol, id, channel, cmd) in [
        ("ook:pt2262,01F10FF0110F", "pt2262", "01F10FF0110F", None, None),
        ("ook:ev1527,A5C3E,7,4", "ev1527", "A5C3E", Some("7"), None),
        ("ook:intertechno,C,3,on", "arc", "C", Some("3"), Some("ON")),
        ("ook:intertechno,P,16,off", "arc", "P", Some("16"), Some("OFF")),
    ] {
        let x = iq(signal, RATE);
        check_width(signal, &x, RATE);
        // Received 100 kHz off the radio's centre, clear of the DC removal there, with time after
        // the last frame for the decoder to report its repeats.
        let mut x: Vec<Complex32> = x.iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, (TAU * 100e3 * i as f64 / RATE) as f32)).collect();
        x.resize(x.len() + RATE as usize, Complex32::default());
        let (_, _, ev) = receive(sdr_ch_ism::register, "ism", Value::Null, RATE, &x);
        let d = &ev.iter().find(|e| e.0 == "ism").unwrap_or_else(|| panic!("{signal}: nothing decoded")).1;
        assert_eq!((d["protocol"].as_str(), d["id"].as_str(), d["channel"].as_str(), d["cmd"].as_str()), (Some(protocol), Some(id), channel, cmd), "{signal}: {d}");
        assert_eq!(d["repeats"].as_u64(), Some(if signal.ends_with(",4") { 4 } else { 10 }), "{signal}: every frame of the press");
    }
    // A press sends the frame ten times unless told; each frame lasts 24 × 4T + 32T at T = 350 µs.
    let frame_s = (24.0 * 4.0 + 32.0) * 350e-6;
    assert!((parse("ook:ev1527,A5C3E,7").unwrap().duration_s().unwrap() - 10.0 * frame_s).abs() < 1e-4);
    assert!((parse("ook:ev1527,A5C3E,7,3").unwrap().duration_s().unwrap() - 3.0 * frame_s).abs() < 1e-4);
    for bad in ["ook:pt2262,01F", "ook:pt2262,01F10FF0110X", "ook:ev1527,123456,1", "ook:ev1527,A5C3E,G", "ook:ev1527,A5C3E", "ook:intertechno,Q,1,on", "ook:intertechno,A,17,on", "ook:intertechno,A,1,dim", "ook:pt2262,01F10FF0110F,0", "ook:pt2262,01F10FF0110F,101", "ook:other,1", "ook:ev1527,A5C3E,7,id=N0CALL"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

/// LoRa, Meshtastic and MeshCore frames read back by the LoRa channel with the keys you hold; BLE,
/// ANT+ and nRF24 frames by the packet channels.
#[test]
fn frames_for_your_own_nodes_and_devices_decode() {
    const RATE: f64 = 1e6;
    let lora = |signal: &str, settings: Value| {
        let x = iq(signal, RATE);
        // At least one 10 Hz analysis block, a short frame padded with silence.
        let mut padded = x.clone();
        padded.resize(x.len().max(RATE as usize / 10), Complex32::default());
        check_width(signal, &padded, RATE);
        receive(sdr_ch_lora::register, "lora", settings, RATE, &x).2
    };
    let ev = lora("lora:ShortFast,48 65 6C 6C 6F", json!({ "preset": "ShortFast" }));
    let f = &ev.iter().find(|e| e.0 == "lora").expect("no LoRa frame").1;
    assert_eq!((f["payload_len"].as_u64(), f["crc_ok"].as_bool()), (Some(5), Some(true)), "{f}");
    let key = "c2VjcmV0X2tleV8xMjM0NQ==";
    let ev = lora(&format!("meshtastic:Family,{key},hello, own node,from=!a1b2c3d4,preset=ShortFast"), json!({ "preset": "ShortFast", "meshtastic_keys": [["Family", key]] }));
    let m = &ev.iter().find(|e| e.0 == "mesh").expect("no Meshtastic packet").1;
    assert_eq!((m["kind"].as_str(), m["text"].as_str(), m["channel"].as_str()), (Some("text"), Some("hello, own node"), Some("Family")), "{m}");
    let tag = sdr_ch_lora::meshcore::hashtag_key("#hill");
    let ev = lora(&format!("meshcore:#hill,{tag},on the way,from=base"), json!({ "preset": "MeshCore EU/UK Narrow", "meshcore_keys": [["#hill", tag]] }));
    let m = &ev.iter().find(|e| e.0 == "mesh").expect("no MeshCore packet").1;
    assert_eq!((m["kind"].as_str(), m["from"].as_str(), m["text"].as_str()), (Some("text"), Some("base"), Some("on the way")), "{m}");

    let packets = |signal: &str, id: &str, settings: Value| {
        let rate = parse(signal).unwrap().half_width_hz(0.0) * 2.0;
        // The packet receivers' discriminators want some noise around a burst.
        let x = sdr_ch_packets::phy::synth::noisy(&iq(signal, rate), 2000, 0.05, 1);
        let ev = receive(sdr_ch_packets::register, id, settings, rate, &x).2;
        ev.into_iter().find(|e| e.0 == id).unwrap_or_else(|| panic!("{signal}: nothing decoded")).1
    };
    let p = packets("ble:38,Desk tag,FFFF0102", "ble_adv", Value::Null);
    assert_eq!((p["summary"].as_str(), p["channel"].as_u64()), (Some("ADV_NONCONN_IND · \"Desk tag\" · company 0xFFFF"), Some(38)), "{p}");
    let p = packets("ant:hr,4660,72", "ant", Value::Null);
    assert_eq!((p["model"].as_str(), p["values"]["heart_rate_bpm"].as_f64()), (Some("heart rate monitor"), Some(72.0)), "{p}");
    let p = packets("nrf24:2M,E7D3F03577,0011223344", "nrf24", json!({ "preset": "2M" }));
    assert_eq!((p["address_bytes"].as_u64(), p["payload_bytes"].as_u64()), (Some(5), Some(5)), "{p}");

    for bad in [
        "lora:NoSuchPreset,00", "lora:ShortFast,0G", "lora:ShortFast,", "meshtastic:Family,!!,hi", "meshtastic:Family,AQ==", "meshtastic:Family,AQ==,hi,from=xyz",
        "meshcore:x,AQ==,hi", "ble:40,tag", "ble:37,", "ble:37,a name far too long for one advertising packet", "ant:hr,0,72", "ant:1,120,00",
        "nrf24:3M,E7D3F0,00", "nrf24:1M,E7D3,00", "lora:ShortFast,00,id=N0CALL",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

/// Frames in the ISM channel's own layouts decode as it reads them; security devices are refused.
#[test]
fn ism_layouts_decode_and_security_devices_are_refused() {
    const RATE: f64 = 1_000_000.0;
    for (signal, protocol, id, channel, cmd, value) in [
        ("ism:newkaku,id=123456,unit=5,cmd=on", "newkaku", "0123456", Some("5"), Some("ON"), None),
        ("ism:newkaku,id=3FFFFFF,unit=0,cmd=alloff", "newkaku", "3FFFFFF", Some("0"), Some("ALLOFF"), None),
        ("ism:newkaku,id=ABCDEF,unit=15,cmd=dim,dim=9", "newkaku", "0ABCDEF", Some("15"), Some("DIM"), Some(("dim", 9.0))),
        ("ism:alecto_v3,id=B7,temp=-12.3,hum=56", "alecto_v3", "B7", None, None, Some(("temperature_c", -12.3))),
        ("ism:conrad_pool,id=00AB,temp=25.3", "conrad_pool", "00AB", None, None, Some(("temperature_c", 25.3))),
    ] {
        let x = iq(signal, RATE);
        let mut x: Vec<Complex32> = x.iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, (TAU * 100e3 * i as f64 / RATE) as f32)).collect();
        x.resize(x.len() + RATE as usize, Complex32::default());
        let (_, _, ev) = receive(sdr_ch_ism::register, "ism", Value::Null, RATE, &x);
        let d = &ev.iter().find(|e| e.0 == "ism").unwrap_or_else(|| panic!("{signal}: nothing decoded")).1;
        assert_eq!((d["protocol"].as_str(), d["id"].as_str(), d["channel"].as_str(), d["cmd"].as_str()), (Some(protocol), Some(id), channel, cmd), "{signal}: {d}");
        if let Some((k, v)) = value {
            assert_eq!(d["values"][k].as_f64(), Some(v), "{signal}: {d}");
        }
    }
    assert_eq!(parse("ism:conrad_pool,id=1,temp=20").unwrap().refused(), Refused { srd: false, amateur: true });
    // Every car key, gate and garage remote, alarm, blind and tyre sensor layout by name, and the
    // rolling-code remotes of the main table.
    use sdr_ch_ism::{alarms, blinds, carkeys, decoders, gates, tpms};
    let rolling = decoders::PROTOCOLS.iter().map(|p| p.name).filter(|n| carkeys::rolling(n));
    let never = [carkeys::PROTOCOLS, gates::PROTOCOLS, alarms::PROTOCOLS, blinds::PROTOCOLS, tpms::PROTOCOLS];
    assert!(rolling.clone().count() > 0);
    for name in never.iter().flat_map(|p| p.iter().map(|p| p.name)).chain(rolling).chain(["dooya_v4", "car_alarm_remote", "CAR_ALARM_REMOTE"]) {
        let e = parse(&format!("ism:{name},id=1")).unwrap_err();
        assert!(e.contains("never sent"), "{name}: {e}");
    }
    for bad in [
        "ism:newkaku,id=4000000,unit=1,cmd=on", "ism:newkaku,id=1,unit=16,cmd=on", "ism:newkaku,id=1,unit=1,cmd=dim", "ism:newkaku,id=1,unit=1,cmd=up",
        "ism:alecto_v3,id=100,temp=1,hum=1", "ism:alecto_v3,id=1,temp=1,hum=101", "ism:alecto_v3,id=1,temp=1", "ism:conrad_pool,id=1,temp=60",
        "ism:conrad_pool,id=1,temp=1,colour=red", "ism:conrad_pool,id=1,temp", "ism:nexus,id=1", "ism:", "ism:conrad_pool,id=1,temp=1,id=CALL",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_painted_picture_shows_on_the_waterfall() {
    const RATE: f64 = 400_000.0;
    // Top half: left white, right black; bottom half the other way round.
    let png = temp("paint.png");
    image::GrayImage::from_fn(32, 16, |x, y| image::Luma([if (x < 16) == (y < 8) { 255 } else { 0 }])).save(&png).unwrap();
    let signal = format!("paint:{},2,100000", png.display());
    let x = iq(&signal, RATE);
    check_width(&signal, &x, RATE);
    assert!((x.len() as f64 / RATE - 2.0).abs() < 0.01);
    // One waterfall line: power left and right of the centre, over ±5–45 kHz.
    let n = 4096;
    let fft = FftPlanner::new().plan_fft_forward(n);
    let sides = |at: f64| {
        let start = (at * RATE) as usize;
        let mut b = x[start..start + n].to_vec();
        fft.process(&mut b);
        let hz = |k: usize| if k < n / 2 { k as f64 } else { k as f64 - n as f64 } * RATE / n as f64;
        let band = |lo: f64, hi: f64| (0..n).filter(|&k| (lo..hi).contains(&hz(k))).map(|k| b[k].norm_sqr() as f64).sum::<f64>();
        (band(-45e3, -5e3), band(5e3, 45e3))
    };
    // The bottom line goes first: left dark, right bright; then the top: left bright, right dark.
    let (l, r) = sides(0.3);
    assert!(r > 1000.0 * l, "first half: left {l:.3e}, right {r:.3e}");
    let (l, r) = sides(1.6);
    assert!(l > 1000.0 * r, "second half: left {l:.3e}, right {r:.3e}");
    for bad in [format!("paint:{},0.5", png.display()), format!("paint:{},5,9000000", png.display()), "paint:/nonexistent.png".into()] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
    std::fs::remove_file(png).unwrap();
}

/// Channel `id`'s events over `x` from its first sample: the OFDM receivers acquire as a signal
/// starts, not after the digital silence [`receive`] puts first.
fn events(register: fn(&mut sdr_plugin_api::Registry), id: &str, settings: Value, rate: f64, x: &[Complex32]) -> Vec<(String, Value)> {
    let mut reg = sdr_plugin_api::Registry::default();
    register(&mut reg);
    let mut ch = reg.rx_channel(id).unwrap().create(settings, rate).unwrap();
    let mut out = sdr_plugin_api::ChannelOutput::default();
    for c in x.chunks(rate as usize / 100) {
        ch.process(c, &mut out);
    }
    out.events.into_iter().map(|e| (e.kind.to_string(), e.payload)).collect()
}

/// `secs` of an endless `signal` at `rate`, peak 0.5.
fn take(signal: &str, rate: f64, secs: f64) -> Vec<Complex32> {
    let mut g = Generator::new(parse(signal).unwrap(), rate, 0.5).unwrap();
    let mut x = vec![Complex32::default(); (secs * rate) as usize];
    assert_eq!(g.fill(&mut x), x.len(), "{signal} ended");
    x
}

#[test]
fn dab_test_signal_decodes_and_is_conducted_only() {
    const RATE: f64 = 2.4e6;
    let sig = parse("dab:RustSDR Cable").unwrap();
    assert!(sig.conducted_only() && sig.duration_s().is_none(), "an endless broadcast test signal");
    assert_eq!(sig.fit_s(0.1), Ok(0.1), "a stream runs for the length asked, not in whole periods");
    let x = take("dab:RustSDR Cable", RATE, 3.0);
    check_width("dab:RustSDR Cable", &x, RATE);
    let ev = events(sdr_ch_dab::register, "dab", json!({}), RATE, &x);
    let ens = &ev.iter().rev().find(|e| e.0 == "dab_ensemble").expect("no ensemble").1;
    assert_eq!((ens["label"].as_str(), ens["services"].as_array().map(Vec::len)), (Some("RustSDR Cable"), Some(2)), "{ens}");
    // The dynamic label takes several of the 480 ms periods, so it decodes across their seams.
    let dls = &ev.iter().rev().find(|e| e.0 == "dab_dls").expect("no dynamic label").1;
    assert_eq!(dls["text"], "Now playing: a 1 kHz test tone (MPEG Layer II)");
    let st = &ev.iter().rev().find(|e| e.0 == "dab_status").unwrap().1;
    assert!(st["sync"] == true && st["fic_ok_ratio"].as_f64().unwrap() > 0.9, "{st}");
    assert!(parse("dab:a label far too long for DAB").is_err());
    assert!(parse("dab,id=N0CALL").is_err());
    assert!(!parse("cw:TEST").unwrap().conducted_only() && !parse("carrier").unwrap().conducted_only());
}

#[test]
fn dvbt_test_signal_decodes_across_its_repeats() {
    let rate = 64e6 / 7.0;
    let sig = parse("dvbt").unwrap();
    assert!(sig.conducted_only() && sig.duration_s().is_none());
    // 0.6 s is four of its two-super-frame periods.
    let x = take("dvbt", rate, 0.6);
    let ev = events(sdr_ch_dvbt::register, "dvbt", json!({ "freq_hz": 474e6 }), rate, &x);
    let svc = &ev.iter().rev().find(|e| e.0 == "dvbt_services").expect("a service list").1["services"];
    let names: Vec<&str> = svc.as_array().unwrap().iter().filter_map(|s| s["name"].as_str()).collect();
    assert_eq!(names, ["RustSDR One", "RustSDR Radio"], "{svc}");
    let st = &ev.iter().rev().find(|e| e.0 == "dvbt_status").expect("a status").1;
    assert!(st["packets"].as_u64().unwrap() > 1000 && st["errors"].as_u64() == Some(0), "the period's seams cost no packet: {st}");
}


#[test]
fn microphone_voice_streams_through_each_mode() {
    const RATE: f64 = 250_000.0;
    const MIC: f64 = 48_000.0;
    // A microphone's 1 kHz tone at a fifth of full scale, in the 10 ms blocks a sound card gives.
    let audio: Vec<f32> = (0..2 * MIC as usize).map(|i| 0.2 * (TAU * 1000.0 * i as f64 / MIC).sin() as f32).collect();
    for (signal, mode) in [("am:mic", "Am"), ("nfm:mic", "Nfm"), ("nfm:mic,3000", "Nfm"), ("usb:mic", "Usb"), ("lsb:mic", "Lsb")] {
        assert!(is_live(signal) && parse(signal).unwrap_err().contains("Transmit tab"), "{signal}");
        let mut live = live(signal, MIC, RATE).unwrap();
        let mut x = Vec::new();
        for block in audio.chunks(480) {
            live.push(block, 0.5, &mut x);
        }
        // What the filters hold back is a fraction of a second.
        assert!((x.len() as f64 / RATE - 2.0).abs() < 0.2, "{signal}: {} s of IQ", x.len() as f64 / RATE);
        assert!(x.iter().all(|s| s.norm() <= 0.5001), "{signal}: above the level");
        check_half_width(signal, live.half_width_hz, &x, RATE);
        let settings = json!({ "mode": mode, "bandwidth_hz": if mode == "Am" { 10_000.0 } else { 12_500.0 }, "nfm_deviation_hz": 2500.0, "deemphasis_us": 750.0 });
        let settings = if mode.ends_with("sb") { json!({ "mode": mode }) } else { settings };
        let (out, ..) = receive(sdr_ch_radio::register, "radio", settings, RATE, &x);
        let (one, three) = (tone(&out, 1000.0), tone(&out, 3000.0));
        assert!(one > 0.05 && three < 0.1 * one, "{signal}: 1 kHz {one:.3}, 3 kHz {three:.3}");
    }
    // Wide FM from the microphone: mono, 75 kHz.
    let mut wfm = live("wfm:mic", MIC, 1e6).unwrap();
    assert!(wfm.half_width_hz > 75e3 && wfm.half_width_hz < 500e3);
    let mut x = Vec::new();
    wfm.push(&audio, 0.5, &mut x);
    check_half_width("wfm:mic", wfm.half_width_hz, &x, 1e6);
    for bad in ["cw:mic", "am:mic,3000", "nfm:mic,50", "am:microphone.wav"] {
        assert!(live(bad, MIC, RATE).is_err(), "{bad}");
    }
    assert!(!is_live("am:talk.wav") && !is_live("am:microphone.wav"));
}

/// The transmit gate walks TRANSMISSION.md's table, "What the HackRF can send": a signal of each row
/// in conducted, SRD (433.92 MHz) and amateur mode (70 cm), allowed or refused as the table says.
#[test]
fn the_gate_follows_the_table_per_mode() {
    use sdr_session::transmit::{Mode, Plan, Transmitter};
    let (wav, png) = (wav_file("table.wav", false), temp("table.png"));
    image::GrayImage::from_fn(8, 8, |x, _| image::Luma([x as u8 * 32])).save(&png).unwrap();
    let rows = [
        ("carrier".to_string(), [true, true, true]),
        ("file:own-recording.cs8".into(), [true, true, true]),
        (format!("nfm:{wav}"), [true, true, true]),
        ("usb:mic".into(), [true, true, true]),
        ("wfm:mic".into(), [true, false, true]),
        (format!("wfm:{wav}"), [true, false, true]),
        ("cw:TEST".into(), [true, false, true]),
        ("ft8:CQ N0CALL".into(), [true, false, true]),
        ("aprs:N0CALL>APRS:test".into(), [true, false, true]),
        ("repeat:2,1,pocsag:1234,HI".into(), [true, false, true]),
        (format!("paint:{},1,10000", png.display()), [true, false, true]),
        ("ook:pt2262,01F10FF0110F".into(), [true, true, false]),
        ("ism:conrad_pool,id=1,temp=20".into(), [true, true, false]),
        ("lora:ShortFast,00".into(), [true, true, false]),
        ("ble:37,tag".into(), [true, true, false]),
        ("dab".into(), [true, false, false]),
    ];
    let modes = [(Mode::Conducted, 433.92e6), (Mode::Srd { antenna_dbi: 0.0 }, 433.92e6), (Mode::Amateur { callsign: "N0CALL".into() }, 435e6)];
    for (signal, want) in &rows {
        // The callers' way: the parsed signal's own, else the table's for the kind (a recording, the microphone).
        let refused = if signal.starts_with("file:") || is_live(signal) { refused(signal) } else { parse(signal).unwrap().refused() };
        for ((mode, freq_hz), want) in modes.iter().zip(want) {
            let mut gate = Transmitter::new();
            gate.enable(Some(mode.clone()));
            let plan = Plan { freq_hz: *freq_hz, rate: 2e6, width_hz: 100e3, gain_db: 0, amp: false, seconds: 1.0, refused };
            let got = gate.check(&plan);
            assert_eq!(got.is_ok(), *want, "{signal} in {} mode: {got:?}", mode.name());
            if let Err(e) = got {
                assert!(e.contains("conducted mode"), "{signal}: the refusal names where it may go: {e}");
            }
        }
    }
    std::fs::remove_file(wav).unwrap();
    std::fs::remove_file(png).unwrap();
}
