//! Speech over NFM → file device → radio channel → channel tap → Whisper → recording.
//! Needs macOS `say`/`afconvert` and a model: $WHISPER_MODEL or the downloaded tiny model.
//! Run with `cargo test -p sdr-app --test transcribe_e2e -- --ignored --nocapture`.
#![cfg(not(target_arch = "wasm32"))]

use sdr_ch_radio::{Mode, Settings};
use sdr_core::Command;
use sdr_dev_file::FileDevices;
use sdr_plugin_api::Registry;
use sdr_session::{Engine, Session};
use sdr_stt::{Config, Input, Transcriber, record};
use std::f64::consts::TAU;
use std::path::PathBuf;

const RATE: u32 = 250_000;

/// macOS speech at 16 kHz, or None.
fn speech(dir: &std::path::Path, text: &str) -> Option<Vec<f32>> {
    let (aiff, wav) = (dir.join("say.aiff"), dir.join("say.wav"));
    let run = |c: &mut std::process::Command| c.status().is_ok_and(|s| s.success());
    let ok = run(std::process::Command::new("say")
        .arg("-o")
        .arg(&aiff)
        .arg(text))
        && run(std::process::Command::new("afconvert")
            .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
            .arg(&aiff)
            .arg(&wav));
    ok.then(|| {
        hound::WavReader::open(&wav)
            .unwrap()
            .into_samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect()
    })
}

/// 1 s of noise, the speech as NFM (2.5 kHz deviation), 2 s of noise: 16-bit IQ WAV at 250 kS/s.
fn recording(voice: &[f32]) -> (Vec<u8>, f64) {
    let mut bytes = std::io::Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
    let voice_s = voice.len() as f64 / 16_000.0;
    let total_s = 1.0 + voice_s + 2.0;
    let (mut phase, mut seed) = (0.0f64, 1u32);
    for i in 0..(total_s * RATE as f64) as usize {
        let t = i as f64 / RATE as f64 - 1.0;
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = 0.002 * ((seed >> 16) as f64 / 32768.0 - 1.0);
        let (re, im) = if (0.0..voice_s).contains(&t) {
            let x = t * 16_000.0;
            let k = x as usize;
            let f = x - k as f64;
            let a =
                voice[k] as f64 * (1.0 - f) + voice.get(k + 1).copied().unwrap_or(0.0) as f64 * f;
            phase = (phase + TAU * 2_500.0 * a / RATE as f64) % TAU;
            (0.5 * phase.cos(), 0.5 * phase.sin())
        } else {
            (0.0, 0.0)
        };
        w.write_sample(((re + noise) * 32767.0) as i16).unwrap();
        w.write_sample(((im + noise) * 32767.0) as i16).unwrap();
    }
    w.finalize().unwrap();
    (bytes.into_inner(), total_s)
}

#[test]
#[ignore]
fn nfm_speech_is_transcribed_and_recorded() {
    let model = std::env::var_os("WHISPER_MODEL")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::home_dir()
                .unwrap()
                .join("Library/Application Support/rustsdr/whisper/ggml-tiny.bin")
        });
    let dir = std::env::temp_dir().join(format!("rustsdr-stt-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said = "Coast guard, coast guard, this is sailing yacht Freya on channel sixteen.";
    let (Some(voice), true) = (speech(&dir, said), model.exists()) else {
        eprintln!(
            "skipped: needs macOS say/afconvert and a model at {}",
            model.display()
        );
        return;
    };
    let (iq, secs) = recording(&voice);
    let files = FileDevices::default();
    files.add_bytes("marine_156800000Hz.wav", iq);
    let mut reg = Registry::default();
    sdr_dev_file::register(&mut reg, files);
    sdr_ch_radio::register(&mut reg);
    let mut s = Session::new(reg);
    s.handle(Command::OpenDevice {
        driver: "file".into(),
        id: "marine_156800000Hz.wav".into(),
    });
    let settings = Settings {
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
        squelch_db: Some(-30.0),
        ..Default::default()
    };
    s.handle(Command::AddChannel {
        plugin: "radio".into(),
        offset_hz: 0.0,
        settings: serde_json::to_value(settings).unwrap(),
    });
    s.handle(Command::SetRunning(true));
    let mut engine = Engine::from_session(s);

    // tiny with "auto" hears this band-limited NFM audio as German; the Language setting fixes that.
    let t = Transcriber::spawn(
        Config {
            model_path: model,
            language: "en".into(),
            threads: 4,
        },
        || {},
    );
    let input = t.input();
    let mut heard = 0.0;
    engine.set_channel_tap(
        1,
        Some(Box::new(move |a| {
            heard += a.samples.len() as f64 / a.rate;
            _ = input.send(Input::Audio {
                samples: a.samples,
                rate: a.rate,
                stereo: a.stereo,
                end_unix: 1e9 + heard,
            });
        })),
    );
    // One pass through the file (it loops), faster than real time.
    for _ in 0..(secs * 100.0) as usize {
        engine.step(0.01);
    }
    let start = std::time::Instant::now();
    let mut got = Vec::new();
    while got.is_empty() && start.elapsed().as_secs() < 60 {
        got.extend(t.poll());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let seg = got.remove(0).expect("transcribed");
    eprintln!(
        "said:  {said}\nheard: {} ({}, {:.1} s)",
        seg.text,
        seg.language,
        seg.end_unix - seg.start_unix
    );
    let lower = seg.text.to_lowercase();
    assert!(
        lower.contains("coast guard") && lower.contains("channel"),
        "{}",
        seg.text
    );
    assert!(
        (seg.start_unix - (1e9 + 0.7)).abs() < 0.3,
        "starts {}",
        seg.start_unix - 1e9
    );

    let wav = record::save(&dir, &seg, 156.8e6, "NFM", true)
        .unwrap()
        .unwrap();
    assert!(wav.to_string_lossy().ends_with("_156.8000_NFM.wav"));
    assert!(
        wav.with_extension("srt").exists()
            && wav.parent().unwrap().join("transcript.jsonl").exists()
    );
    _ = std::fs::remove_dir_all(dir);
}
