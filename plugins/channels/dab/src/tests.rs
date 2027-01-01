//! The whole receiver against the synthetic transmitter, through an RF channel.

use super::*;
use serde_json::json;

/// Noise of standard deviation `sigma` per component and a carrier offset of `hz`, at `rate`.
fn channel(iq: &[Complex32], hz: f64, sigma: f32, rate: f64) -> Vec<Complex32> {
    let mut seed = 0x1234_5678_u32;
    let mut gauss = move || {
        let mut s = 0.0;
        for _ in 0..12 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            s += seed as f32 / u32::MAX as f32;
        }
        s - 6.0
    };
    iq.iter()
        .enumerate()
        .map(|(n, &c)| {
            let ph = std::f64::consts::TAU * hz * n as f64 / rate;
            c * Complex32::new(ph.cos() as f32, ph.sin() as f32)
                + Complex32::new(gauss(), gauss()) * sigma
        })
        .collect()
}

fn run(settings: Value, iq: &[Complex32], rate: f64) -> ChannelOutput {
    let mut ch = DabPlugin.create(settings, rate).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks((rate / 100.0) as usize) {
        ch.process(c, &mut out);
    }
    out
}

fn last<'a>(out: &'a ChannelOutput, kind: &str) -> Option<&'a Value> {
    out.events
        .iter()
        .rev()
        .find(|e| e.kind == kind)
        .map(|e| &e.payload)
}

fn signal(seconds: usize) -> Vec<Complex32> {
    let one = synth::ensemble(0xC0DE, "RustSDR DAB", &synth::demo_services(), 5);
    let mut iq = Vec::new();
    while iq.len() < (seconds as f64 * ofdm::RATE) as usize {
        iq.extend_from_slice(&one);
    }
    iq
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&DabPlugin);
}

#[test]
fn mp2_service_through_noise_and_frequency_offset() {
    // About 12 dB SNR (the receiver measures it) and a 3.3 kHz carrier offset.
    let iq = channel(&signal(3), 3_300.0, 0.25, ofdm::RATE);
    let out = run(json!({}), &iq, ofdm::RATE);
    let ens = last(&out, "dab_ensemble").expect("ensemble");
    assert_eq!(ens["label"], "RustSDR DAB");
    assert_eq!(ens["eid"], 0xC0DE);
    let services = ens["services"].as_array().unwrap();
    assert_eq!(services.len(), 2);
    assert_eq!(
        (
            &services[0]["label"],
            &services[0]["kind"],
            &services[0]["bitrate"]
        ),
        (&json!("RustSDR Tone"), &json!("DAB"), &json!(64))
    );
    assert_eq!(
        (
            &services[1]["label"],
            &services[1]["kind"],
            &services[1]["bitrate"]
        ),
        (&json!("RustSDR Plus"), &json!("DAB+"), &json!(48))
    );
    let st = last(&out, "dab_status").unwrap();
    assert!(
        st["sync"] == true && st["fic_ok_ratio"].as_f64().unwrap() > 0.9,
        "{st}"
    );
    assert!(
        (st["freq_offset_hz"].as_f64().unwrap() - 3_300.0).abs() < 50.0,
        "{st}"
    );
    assert_eq!(
        last(&out, "dab_dls").unwrap()["text"],
        "Now playing: a 1 kHz test tone (MPEG Layer II)"
    );
    let slide = last(&out, "dab_slide").expect("a slideshow picture");
    assert_eq!((&slide["name"], &slide["mime"]), (&json!("rustsdr.png"), &json!("image/png")));
    // The programme guide from the SPI service in its packet-mode sub-channel.
    let epg = last(&out, "dab_epg").expect("a programme guide");
    assert_eq!(epg["sid"], 0xD201);
    assert_eq!(epg["now"]["name"], "RustSDR Tone test programme");
    assert_eq!(epg["next"]["name"], "RustSDR News");
    assert_eq!(epg["next"]["start"], synth::DEMO_TIME - synth::DEMO_TIME % 3600 + 3600);
    // Journaline from its own data service, in packets sharing the SPI sub-channel.
    let jnl: Vec<&Value> = out.events.iter().filter(|e| e.kind == "dab_journaline").map(|e| &e.payload).collect();
    let root = jnl.iter().find(|o| o["id"] == 0).expect("the Journaline root menu");
    assert_eq!((&root["kind"], &root["title"], &root["items"][0]["target"]), (&json!("menu"), &json!("RustSDR News"), &json!(1)));
    let msg = jnl.iter().find(|o| o["id"] == 1).expect("the message it links to");
    assert_eq!(msg["text"], "Journaline in packet mode.");
    assert_eq!(jnl.len(), 2, "a carousel repeat is not sent again");
    assert!(ens["services"][0]["apps"].as_array().unwrap().is_empty());
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.decode(slide["data_b64"].as_str().unwrap()).unwrap();
    assert_eq!(data, crate::synth::DEMO_SLIDE);
    // The last second of audio is the 1 kHz tone.
    let a = &out.audio[out.audio.len() - 96_000..];
    let left: Vec<f32> = a.iter().step_by(2).copied().collect();
    let power = left.iter().map(|x| x * x).sum::<f32>() / left.len() as f32;
    let (c, s) = left.iter().enumerate().fold((0.0, 0.0), |(c, s), (n, &x)| {
        let ph = std::f32::consts::TAU * 1000.0 * n as f32 / 48_000.0;
        (c + x * ph.cos(), s + x * ph.sin())
    });
    let tone = 2.0 * (c * c + s * s) / (left.len() as f32).powi(2);
    assert!(
        power > 0.02 && tone > 0.9 * power,
        "power {power}, tone {tone}"
    );
}

#[test]
fn dab_plus_service_at_another_sample_rate() {
    let rate = 2.4e6;
    let mut re = Resampler::new(ofdm::RATE, rate);
    let mut im = Resampler::new(ofdm::RATE, rate);
    let iq = signal(3);
    let (mut r, mut i) = (Vec::new(), Vec::new());
    re.process(&iq.iter().map(|c| c.re).collect::<Vec<_>>(), &mut r);
    im.process(&iq.iter().map(|c| c.im).collect::<Vec<_>>(), &mut i);
    let iq: Vec<Complex32> = r
        .into_iter()
        .zip(i)
        .map(|(a, b)| Complex32::new(a, b))
        .collect();
    let iq = channel(&iq, -2_100.0, 0.2, rate);
    let out = run(json!({ "sid": 0xD202 }), &iq, rate);
    let st = last(&out, "dab_status").unwrap();
    assert_eq!(st["playing"], 0xD202, "{st}");
    assert_eq!(st["superframe_sync"], true, "{st}");
    assert_eq!(
        last(&out, "dab_dls").unwrap()["text"],
        "DAB+ test service: HE-AAC v2 decoding"
    );
    let slide = last(&out, "dab_slide").expect("a slideshow picture");
    assert_eq!((&slide["name"], &slide["mime"]), (&json!("rustsdr.png"), &json!("image/png")));
    let epg = last(&out, "dab_epg").expect("a programme guide");
    assert_eq!((&epg["sid"], &epg["now"]["name"]), (&json!(0xD202), &json!("RustSDR Plus test programme")));
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.decode(slide["data_b64"].as_str().unwrap()).unwrap();
    assert_eq!(data, crate::synth::DEMO_SLIDE);
    // Audio length follows the input: 48 kHz stereo.
    let want = iq.len() as f64 / rate * 96_000.0;
    assert!(
        (out.audio.len() as f64 - want).abs() < 4.0,
        "{} {want}",
        out.audio.len()
    );
    #[cfg(not(target_arch = "wasm32"))]
    {
        assert!(st["error"].is_null(), "{st}");
        assert!(
            out.audio.iter().any(|&x| x.abs() > 1e-3),
            "AAC produced no sound"
        );
    }
}

/// A real Band III capture at 2.048 MS/s: unsigned 8-bit IQ (rtl_sdr / welle.io raw), a HackRF's
/// signed 8-bit IQ when the name ends in `.cs8`, or little-endian float pairs for `.cf32`; path in
/// `RUSTSDR_DAB_RAW`, the service in `RUSTSDR_DAB_SID` (default the first). Run with
/// `cargo test --release -p sdr-ch-dab real_capture -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_capture() {
    let path = std::env::var("RUSTSDR_DAB_RAW").expect("RUSTSDR_DAB_RAW");
    let raw = std::fs::read(&path).unwrap();
    let signed = path.ends_with(".cs8");
    let level = |b: u8| if signed { b as i8 as f32 / 128.0 } else { (b as f32 - 127.5) / 128.0 };
    let iq: Vec<Complex32> = if path.ends_with(".cf32") {
        raw.as_chunks::<8>().0.iter().map(|c| Complex32::new(f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]]))).collect()
    } else {
        raw.as_chunks::<2>().0.iter().map(|c| Complex32::new(level(c[0]), level(c[1]))).collect()
    };
    let sid: Option<u32> = std::env::var("RUSTSDR_DAB_SID").ok().and_then(|s| s.parse().ok());
    let out = run(json!({ "sid": sid }), &iq, ofdm::RATE);
    // Damaged DAB+ access units play as silence: this is the share of sound really decoded.
    let blocks: Vec<bool> = out.audio.chunks(9_600).map(|b| b.iter().any(|x| x.abs() > 1e-3)).collect();
    eprintln!("audio: {} of {} tenths of a second decoded", blocks.iter().filter(|&&b| b).count(), blocks.len());
    let count = |k: &str| out.events.iter().filter(|e| e.kind == k).count();
    for k in ["dab_ensemble", "dab_status", "dab_dls", "dab_epg", "dab_slide"] {
        eprintln!("{k}: {} events, last {}", count(k), last(&out, k).map(|v| v.to_string().chars().take(600).collect::<String>()).unwrap_or_default());
    }
    if let Some(e) = last(&out, "dab_ensemble") {
        eprintln!("tii {} services {}", e["tii"], e["services"].as_array().unwrap().iter().map(|s| format!("{} {} {}", s["label"], s["apps"], s["announcements"])).collect::<Vec<_>>().join(" | "));
    }
    for e in out.events.iter().filter(|e| e.kind == "dab_tii") {
        eprintln!("dab_tii {}", e.payload);
    }
    assert!(last(&out, "dab_ensemble").is_some(), "no ensemble");
}

/// The symbol probe: the DQPSK symbols at the four diagonals while it is on, nothing while off;
/// turning it on keeps the sound playing.
#[test]
fn symbol_probe_shows_dqpsk_only_when_on() {
    let iq = channel(&signal(1), 300.0, 0.05, ofdm::RATE);
    let probes = |out: &ChannelOutput| out.events.iter().filter(|e| e.kind == "decoder_probe").count();
    assert_eq!(probes(&run(Value::Null, &iq, ofdm::RATE)), 0);
    let out = run(json!({ "probes": true }), &iq, ofdm::RATE);
    let p = last(&out, "decoder_probe").expect("symbols");
    assert_eq!((p["block"].as_str(), p["probe"].as_str()), (Some("symbols"), Some("constellation")));
    let pts = p["points"].as_array().unwrap();
    let diagonal = pts.iter().filter(|z| (z[0].as_f64().unwrap().abs() - z[1].as_f64().unwrap().abs()).abs() < 0.5).count();
    assert!(diagonal * 10 > pts.len() * 9, "{diagonal} of {} on a diagonal", pts.len());
    let mut ch = DabPlugin.create(Value::Null, ofdm::RATE).unwrap();
    assert!(ch.set_settings(json!({ "probes": true })).is_ok());
    assert_eq!(ch.settings()["probes"], true);
}

/// Two transmitters of a single-frequency network heard almost equally strong, 300 samples apart:
/// the receiver still decodes the ensemble and keeps moving (on air it once re-aligned back and forth
/// between two timing peaks on the same frame for ever).
#[test]
fn equal_echoes_still_decode_and_do_not_stall() {
    let s = signal(3);
    let two: Vec<Complex32> = (0..s.len()).map(|i| s[i] + if i >= 300 { s[i - 300] * 0.98 } else { Complex32::default() }).collect();
    let iq = channel(&two, 0.0, 0.3, ofdm::RATE);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(last(&run(json!({}), &iq, ofdm::RATE), "dab_ensemble").cloned()).unwrap());
    let ens = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the receiver stalled").expect("ensemble");
    assert_eq!(ens["label"], "RustSDR DAB");
}

/// A strong interferer over a quarter of the carriers, 1.5 dB above the ensemble there, on top of
/// noise: weighing each carrier's soft bits by its own noise keeps the DAB+ service playing, plain
/// soft bits lose nearly every access unit.
#[test]
fn narrowband_interferer_is_weighed_down() {
    let mut iq = channel(&signal(4), 0.0, 0.2, ofdm::RATE);
    let jam = interferer(iq.len(), 0.35);
    iq.iter_mut().zip(jam).for_each(|(a, b)| *a += b);
    let sound = |weigh: bool| {
        let mut d = Dab::new(Settings { sid: Some(0xD202), ..Default::default() }, ofdm::RATE);
        d.demod.weigh = weigh;
        let mut out = ChannelOutput::default();
        for c in iq.chunks((ofdm::RATE / 100.0) as usize) {
            d.process(c, &mut out);
        }
        out.audio.chunks(9_600).filter(|b| b.iter().any(|x| x.abs() > 1e-3)).count()
    };
    let (with, without) = (sound(true), sound(false));
    assert!(with >= 25 && without * 4 < with, "tenths of a second with sound: {with} weighed, {without} plain");
}

/// Gaussian noise of total power `power` on carriers +128 … +511 (a quarter of the ensemble).
fn interferer(len: usize, power: f32) -> Vec<Complex32> {
    let n = len.next_power_of_two();
    let mut z = channel(&vec![Complex32::default(); n], 0.0, 1.0, ofdm::RATE);
    // Reversed: independent of the channel's own noise, which has the same seed.
    z.reverse();
    let mut p = rustfft::FftPlanner::new();
    p.plan_fft_forward(n).process(&mut z);
    let bin = |khz: usize| khz * n / 2048;
    for (i, c) in z.iter_mut().enumerate() {
        if !(bin(128)..bin(512)).contains(&i) {
            *c = Complex32::default();
        }
    }
    p.plan_fft_inverse(n).process(&mut z);
    z.truncate(len);
    let have = z.iter().map(|c| c.norm_sqr()).sum::<f32>() / len as f32;
    let k = (power / have).sqrt();
    z.iter().map(|c| c * k).collect()
}

/// Three transmitters of a single-frequency network, the earliest not the strongest, at about
/// 11 dB SNR, and an echo without TII 62.5 µs (three repeats of the TII comb) after one of them:
/// each one's delay after the earliest from its TII and the impulse response.
#[test]
fn tii_delays_of_three_transmitters() {
    let tx = [(5u8, 7u8, 0.7f32, 0.0f64), (12, 20, 1.0, 12.3), (40, 2, 0.5, 31.7)];
    let echo = (70, 0, 0.15, 12.3 + 62.5);
    let one = synth::ensemble(0xC0DE, "RustSDR DAB", &synth::demo_services(), 10);
    let all = [tx[0], tx[1], tx[2], echo].map(|(m, s, a, us)| (m, s, a, us * ofdm::RATE / 1e6));
    let one = synth::sfn(&one, &all);
    let iq: Vec<Complex32> = one.iter().cycle().take(4 * one.len()).copied().collect();
    let out = run(json!({}), &channel(&iq, 1_000.0, 0.25, ofdm::RATE), ofdm::RATE);
    for (main, sub, _, us) in tx {
        let t = out
            .events
            .iter()
            .rev()
            .find(|e| e.kind == "dab_tii" && e.payload["main"] == main && e.payload["sub"] == sub)
            .unwrap_or_else(|| panic!("TII {main}/{sub} not heard"));
        let p = &t.payload;
        assert_eq!((p["eid"].as_u64(), p["delay_ok"].as_bool()), (Some(0xC0DE), Some(true)), "{p}");
        let got = p["delay_us"].as_f64().unwrap();
        assert!((got - us).abs() < 0.3, "TII {main}/{sub}: {got} µs, want {us}");
    }
}
