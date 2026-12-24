//! Recording → file device → session → radio channels → audio, using the real plugins.

use sdr_ch_radio::{AUDIO_RATE, Mode, Settings};
use sdr_core::{Command, Event};
use sdr_dev_file::FileDevices;
use sdr_plugin_api::Registry;
use sdr_session::Session;
use std::f64::consts::TAU;

const RATE: u32 = 1_000_000;

/// 1 s of IQ at 1 MS/s, 16-bit WAV, SDR++-style name, holding:
/// a WFM station at +200 kHz (1 kHz tone, 50 kHz deviation) and an NFM station at -300 kHz (2 kHz tone, 3 kHz deviation).
fn recording() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
    for i in 0..RATE {
        let t = i as f64 / RATE as f64;
        let wfm = TAU * 200e3 * t + 50.0 * (TAU * 1e3 * t).sin();
        let nfm = -TAU * 300e3 * t + 1.5 * (TAU * 2e3 * t).sin();
        let (re, im) = (0.4 * (wfm.cos() + nfm.cos()), 0.4 * (wfm.sin() + nfm.sin()));
        w.write_sample((re * 32767.0) as i16).unwrap();
        w.write_sample((im * 32767.0) as i16).unwrap();
    }
    w.finalize().unwrap();
    bytes.into_inner()
}

fn tone_level(audio: &[f32], freq: f64) -> f64 {
    let x = &audio[audio.len() / 4..];
    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, s)| {
        let ph = TAU * freq * i as f64 / AUDIO_RATE;
        (re + *s as f64 * ph.cos(), im + *s as f64 * ph.sin())
    });
    2.0 * (re * re + im * im).sqrt() / x.len() as f64
}

#[test]
fn two_stations_demodulate_from_a_wav_recording() {
    let files = FileDevices::default();
    files.add_bytes("baseband_98000000Hz.wav", recording());
    let mut reg = Registry::default();
    sdr_dev_file::register(&mut reg, files);
    sdr_ch_radio::register(&mut reg);
    let mut s = Session::new(reg);

    s.handle(Command::OpenDevice {
        driver: "file".into(),
        id: "baseband_98000000Hz.wav".into(),
    });
    for (offset_hz, mode) in [(200e3, Mode::Wfm), (-300e3, Mode::Nfm)] {
        let settings = Settings {
            mode,
            bandwidth_hz: mode.default_bandwidth(),
            deemphasis_us: 0.0,
            ..Default::default()
        };
        s.handle(Command::AddChannel {
            plugin: "radio".into(),
            offset_hz,
            settings: serde_json::to_value(settings).unwrap(),
        });
    }
    s.handle(Command::SetRunning(true));

    let mut audio = [Vec::new(), Vec::new()];
    for _ in 0..100 {
        for ch in s.pump(10_000) {
            audio[ch.id as usize - 1].extend(ch.samples);
        }
    }
    let ev = s.drain_events();
    assert!(!ev.iter().any(|e| matches!(e, Event::Error(_))), "{ev:?}");
    assert!(ev.contains(&Event::FrequencyChanged { hz: 98e6 }));

    for (a, want, other) in [(&audio[0], 1e3, 2e3), (&audio[1], 2e3, 1e3)] {
        assert!(
            (a.len() as f64 - AUDIO_RATE).abs() < 1000.0,
            "audio len {}",
            a.len()
        );
        let (hit, leak) = (tone_level(a, want), tone_level(a, other));
        assert!(
            hit > 0.2 && leak < 0.1 * hit,
            "want {want} Hz: {hit}, other {other} Hz: {leak}"
        );
    }
}

/// Run with `cargo test --release -p sdr-app -- --ignored --nocapture realtime`.
#[test]
#[ignore]
fn realtime_budget_at_2_4_msps() {
    let rate = 2_400_000u32;
    let bytes: Vec<u8> = (0..rate as usize * 2)
        .map(|i| (i * 7 % 255) as u8)
        .collect();
    let files = FileDevices::default();
    files.add_bytes("noise.cu8", bytes);
    let mut reg = Registry::default();
    sdr_dev_file::register(&mut reg, files);
    sdr_ch_radio::register(&mut reg);
    let mut s = Session::new(reg);
    s.handle(Command::OpenDevice {
        driver: "file".into(),
        id: format!("noise.cu8?rate={rate}"),
    });
    let wfm = serde_json::to_value(Settings {
        mode: Mode::Wfm,
        bandwidth_hz: 200e3,
        ..Default::default()
    })
    .unwrap();
    s.handle(Command::AddChannel {
        plugin: "radio".into(),
        offset_hz: 0.0,
        settings: wfm,
    });
    s.handle(Command::AddChannel {
        plugin: "radio".into(),
        offset_hz: 500e3,
        settings: serde_json::Value::Null,
    });
    s.handle(Command::SetRunning(true));
    let t = std::time::Instant::now();
    for _ in 0..100 {
        s.pump(rate as usize / 100);
    }
    let load = t.elapsed().as_secs_f64();
    println!(
        "1 s of 2.4 MS/s with WFM + NFM + FFT took {load:.3} s ({:.0}% of real time)",
        load * 100.0
    );
    assert!(load < 1.0);
}

/// Live: RTL-SDR → session → WFM. Finds the strongest FM broadcast station and checks it demodulates
/// to audio well above the noise. `cargo test --release -p sdr-app --test end_to_end -- --ignored live --nocapture`
#[test]
#[ignore]
fn live_rtlsdr_receives_fm_broadcast() {
    // RUSTSDR_DRIVER=msi2500 (or hackrf) to test another device.
    let driver = std::env::var("RUSTSDR_DRIVER").unwrap_or("rtlsdr".into());
    let mut reg = Registry::default();
    sdr_dev_rtlsdr::register(&mut reg);
    sdr_dev_hackrf::register(&mut reg);
    sdr_dev_msi2500::register(&mut reg);
    sdr_ch_radio::register(&mut reg);
    let mut s = Session::new(reg);
    s.handle(Command::OpenDevice {
        driver,
        id: String::new(),
    });
    s.handle(Command::SetSampleRate { hz: 2_400_000.0 });
    s.handle(Command::SetFftSize(8192));
    s.handle(Command::SetRunning(true));
    for e in s.drain_events() {
        if let Event::Error(e) = e {
            panic!("{e}");
        }
    }
    // Sweep 88–108 MHz in 2 MHz steps; keep the strongest bin away from DC.
    let mut best = (f32::MIN, 0.0);
    for step in 0..10 {
        let center = 89e6 + step as f64 * 2e6;
        s.handle(Command::SetFrequency { hz: center });
        s.drain_events();
        let mut spectrum = None;
        for _ in 0..40 {
            s.pump(16_384);
            for e in s.drain_events() {
                match e {
                    Event::Spectrum {
                        db, sample_rate, ..
                    } => spectrum = Some((db, sample_rate)),
                    Event::Error(e) => panic!("{e}"),
                    _ => {}
                }
            }
        }
        let (db, rate) = spectrum.expect("spectrum");
        let n = db.len();
        for (i, v) in db.iter().enumerate() {
            let off = (i as f64 / n as f64 - 0.5) * rate;
            if off.abs() > 100e3 && off.abs() < 1e6 && *v > best.0 {
                best = (*v, center + off);
            }
        }
    }
    // Stations sit on a 100 kHz raster.
    let station = (best.1 / 100e3).round() * 100e3;
    println!(
        "strongest station: {:.1} MHz at {:.1} dB",
        station / 1e6,
        best.0
    );
    s.handle(Command::SetFrequency {
        hz: station - 400e3,
    });
    let settings = Settings {
        mode: Mode::Wfm,
        bandwidth_hz: 180e3,
        ..Default::default()
    };
    s.handle(Command::AddChannel {
        plugin: "radio".into(),
        offset_hz: 400e3,
        settings: serde_json::to_value(settings).unwrap(),
    });
    let (mut audio, mut level) = (Vec::new(), -200.0);
    for _ in 0..300 {
        for a in s.pump(16_384) {
            audio.extend(a.samples);
        }
        for e in s.drain_events() {
            match e {
                Event::Plugin(p) if p.kind == "level" => level = p.payload["db"].as_f64().unwrap(),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    let rms = (audio.iter().map(|x| x * x).sum::<f32>() / audio.len() as f32).sqrt();
    println!(
        "channel level {level:.1} dBFS, {} audio samples, audio RMS {rms:.3}",
        audio.len()
    );
    let wav = std::env::temp_dir().join(format!(
        "rustsdr_live_fm_{}.wav",
        std::env::var("RUSTSDR_DRIVER").unwrap_or("rtlsdr".into())
    ));
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: AUDIO_RATE as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for x in &audio {
        w.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16)
            .unwrap();
    }
    w.finalize().unwrap();
    println!("audio saved to {}", wav.display());
    assert!(audio.len() > AUDIO_RATE as usize, "too little audio");
    assert!(rms > 0.01, "silent audio");
}

/// Live: two devices at once, each in its own session thread (what the app's tabs do). The second
/// is a Mini SDR unless `RUSTSDR_DRIVER2` names another (e.g. hackrf).
/// `cargo test --release -p sdr-app --test end_to_end -- --ignored two_devices --nocapture`
#[test]
#[ignore]
fn live_two_devices_at_once() {
    let run = |driver: String| {
        std::thread::spawn(move || {
            let mut reg = Registry::default();
            sdr_dev_rtlsdr::register(&mut reg);
            sdr_dev_msi2500::register(&mut reg);
            sdr_dev_hackrf::register(&mut reg);
            let mut s = Session::new(reg);
            s.handle(Command::OpenDevice {
                driver: driver.clone(),
                id: String::new(),
            });
            s.handle(Command::SetFrequency { hz: 98.3e6 });
            s.handle(Command::SetRunning(true));
            let (t, mut samples, mut spectra) = (std::time::Instant::now(), 0usize, 0);
            while t.elapsed().as_secs_f64() < 3.0 {
                s.pump(16_384);
                samples += 16_384;
                for e in s.drain_events() {
                    match e {
                        Event::Spectrum { .. } => spectra += 1,
                        Event::Error(e) => panic!("{driver}: {e}"),
                        _ => {}
                    }
                }
            }
            let rate = s.sample_rate().unwrap();
            let got = samples as f64 / t.elapsed().as_secs_f64();
            println!("{driver}: {got:.0} of {rate:.0} S/s, {spectra} spectra");
            assert!(got > rate * 0.95 && spectra > 30, "{driver} fell behind");
        })
    };
    let (a, b) = (run("rtlsdr".into()), run(std::env::var("RUSTSDR_DRIVER2").unwrap_or("msi2500".into())));
    a.join().unwrap();
    b.join().unwrap();
}
