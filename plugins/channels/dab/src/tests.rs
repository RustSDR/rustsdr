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
