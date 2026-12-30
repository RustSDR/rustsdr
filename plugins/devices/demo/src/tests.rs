//! Each scene through its real decoder: tune the demo radio there and feed the samples in.

use super::*;
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::Value;

/// Samples of the demo radio tuned to `hz` at `rate`, from UTC `start` for `secs` seconds.
fn tuned(hz: f64, rate: f64, start: f64, secs: f64) -> Vec<Complex32> {
    let mut d = DemoDevice::at(start);
    d.set_sample_rate(rate).unwrap();
    d.set_frequency(hz).unwrap();
    let mut out = vec![Complex32::default(); (secs * rate) as usize];
    for c in out.chunks_mut((rate / 100.0) as usize) {
        assert_eq!(d.read(c).unwrap(), c.len());
    }
    out
}

/// Runs channel plugin `id` (registered by `register`) over `iq`; events as `{kind, p}`.
fn decode(
    register: fn(&mut Registry),
    id: &str,
    settings: Value,
    rate: f64,
    iq: &[Complex32],
) -> Vec<Value> {
    let mut reg = Registry::default();
    register(&mut reg);
    let mut ch = reg.rx_channel(id).unwrap().create(settings, rate).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks((rate / 100.0) as usize) {
        ch.process(c, &mut out);
    }
    out.events
        .into_iter()
        .map(|e| serde_json::json!({ "kind": e.kind, "p": e.payload }))
        .collect()
}

fn of_kind<'a>(ev: &'a [Value], kind: &str) -> Vec<&'a Value> {
    ev.iter()
        .filter(|e| e["kind"] == kind)
        .map(|e| &e["p"])
        .collect()
}

#[test]
fn every_scene_builds_and_fits_its_period() {
    // The copies in `everywhere::all` are these scenes again.
    for e in scenes::all().into_iter().chain(scenes::everywhere::extra()) {
        let (period, bursts) = (e.build)();
        assert!(period > 0.0 && !bursts.is_empty(), "{}", e.hz);
        for (start, t) in &bursts {
            assert!(
                *start >= 0.0 && *start < period && t.samples() > 1,
                "{}: {start}",
                e.hz
            );
            assert!(
                t.freq.is_empty() || t.amp.is_empty() || t.freq.len() == t.amp.len(),
                "{}",
                e.hz
            );
        }
    }
}

#[test]
fn tunes_and_reports_rates() {
    let mut d = DemoDevice::at(0.0);
    assert_eq!((d.frequency(), d.sample_rate()), (START_HZ, 2_048_000.0));
    assert!(d.set_frequency(50e3).is_err() && d.set_frequency(7e9).is_err());
    assert!(d.set_frequency(1090e6).is_ok() && d.set_sample_rate(2.4e6).is_ok());
    assert_eq!(d.sample_rates(), RATES);
    assert_eq!(DemoDevices.enumerate(), vec![info()]);
}

/// A quiet band is noise only; the FM band has stations.
#[test]
fn noise_floor_and_stations() {
    let power = |hz: f64| {
        let iq = tuned(hz, 250e3, 0.0, 0.1);
        iq.iter().map(|s| s.norm_sqr()).sum::<f32>() / iq.len() as f32
    };
    let (quiet, fm) = (power(50e6), power(100.2e6));
    assert!((quiet / (2.0 * NOISE * NOISE) - 1.0).abs() < 0.1, "{quiet}");
    assert!(fm > 100.0 * quiet, "{fm} vs {quiet}");
}

#[test]
fn fm_stereo_and_rds() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_radio::register,
        "radio",
        serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200e3 }),
        rate,
        &tuned(100.2e6, rate, 0.0, 5.5),
    );
    assert!(
        of_kind(&ev, "rds")
            .iter()
            .any(|r| r["ps"].as_str().map(str::trim) == Some("RUSTSDR")),
        "{:?}",
        of_kind(&ev, "rds")
    );
    assert!(of_kind(&ev, "level").iter().any(|l| l["stereo"] == true));
    let tmc = of_kind(&ev, "rds").last().map(|r| r["tmc"].clone()).unwrap_or_default();
    assert_eq!(tmc[0]["text"], "Stationary traffic.", "{tmc}");
    assert_eq!((tmc[0]["location"].as_u64(), tmc[0]["extent"].as_i64()), (Some(12345), Some(2)));
    assert_eq!(tmc[1]["text"], "Queuing traffic (up to 20 km/h). Drive carefully.", "{tmc}");
}

#[test]
fn aprs_packets() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_aprs::register,
        "aprs",
        Value::Null,
        rate,
        &tuned(144.8e6, rate, 0.0, 11.0),
    );
    let p = of_kind(&ev, "aprs");
    assert!(p.len() >= 2, "{ev:?}");
    assert_eq!(p[0]["from"], "OZ1RST-9");
    assert!(
        (p[0]["position"]["lat"].as_f64().unwrap() - 55.68).abs() < 0.01,
        "{}",
        p[0]
    );
}

#[test]
fn cubesat_passes() {
    let rate = 250e3;
    let ev = decode(sdr_ch_cubesat::register, "cubesat", Value::Null, rate, &tuned(145.9e6, rate, 0.0, 4.0));
    assert!(of_kind(&ev, "cubesat").iter().any(|p| p["from"] == "RS0SAT" && p["mode"] == "AFSK 1200"), "{ev:?}");
    let ev = decode(sdr_ch_cubesat::register, "cubesat", Value::Null, rate, &tuned(436.5e6, rate, 0.0, 26.0));
    let modes: Vec<_> = of_kind(&ev, "cubesat").iter().map(|p| p["mode"].clone()).collect();
    assert!(modes.contains(&"G3RUH 9600".into()) && modes.contains(&"AX100 9600".into()), "{ev:?}");
    assert!(modes.contains(&"BPSK 9600 CCSDS".into()), "{ev:?}");
    let ev = decode(sdr_ch_cubesat::register, "cubesat", Value::Null, rate, &tuned(145.935e6, rate, 0.0, 14.0));
    let p = of_kind(&ev, "cubesat");
    assert!(p.iter().any(|p| p["mode"] == "BPSK 1200 AO-40" && p["text"].as_str().unwrap().starts_with("RustSDR demo FUNcube")), "{ev:?}");
    let ev = decode(sdr_ch_cubesat::register, "cubesat", Value::Null, rate, &tuned(437.15e6, rate, 0.0, 28.0));
    let modes: Vec<_> = of_kind(&ev, "cubesat").iter().map(|p| p["mode"].clone()).collect();
    for m in ["USP 9600 AX.25", "GEOSCAN 9600", "Mobitex 4800", "AO-40 2500", "SMOG signalling 1250", "BEESAT-1 4800", "AO-40 12500"] {
        assert!(modes.contains(&m.into()), "{m}: {modes:?}");
    }
}

#[test]
fn pager_pages() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_pager::register,
        "pager",
        Value::Null,
        rate,
        &tuned(439.9875e6, rate, 0.0, 6.5),
    );
    let p = of_kind(&ev, "pager");
    assert!(
        p.iter()
            .any(|p| p["text"] == "RustSDR demo: welcome to POCSAG paging!"),
        "{ev:?}"
    );
    assert!(p.iter().any(|p| p["text"] == "0123 456 789"), "{ev:?}");
    // Every third burst is a FLEX frame.
    let ev = decode(
        sdr_ch_pager::register,
        "pager",
        Value::Null,
        rate,
        &tuned(439.9875e6, rate, 23.0, 3.5),
    );
    let p = of_kind(&ev, "pager");
    assert!(
        p.iter().any(|p| p["protocol"] == "FLEX"
            && p["address"] == 1_100_001
            && p["text"] == "RustSDR demo: this page came over FLEX"),
        "{ev:?}"
    );
    assert!(p.iter().any(|p| p["text"] == "5551234"), "{ev:?}");
    // The fourth is GSC: a data page and a tone-only page in one batch.
    let settings = serde_json::json!({"show_tone_only": true});
    let ev = decode(sdr_ch_pager::register, "pager", settings, rate, &tuned(439.9875e6, rate, 33.0, 6.0));
    let p = of_kind(&ev, "pager");
    assert!(p.iter().any(|p| p["protocol"] == "GSC" && p["address"] == 1_234_565 && p["text"] == "RUSTSDR DEMO: GSC PAGING"), "{ev:?}");
    assert!(p.iter().any(|p| p["protocol"] == "GSC" && p["address"] == 1_234_669 && p["kind"] == "tone"), "{ev:?}");
}

#[test]
fn end_of_train() {
    let rate = 250e3;
    let ev = decode(sdr_ch_tones::register, "tones", Value::Null, rate, &tuned(457.9375e6, rate, 0.0, 2.0));
    let p = of_kind(&ev, "eot");
    assert!(p.iter().any(|p| p["unit"] == 41_273 && p["pressure_psi"] == 90 && p["motion"] == true), "{ev:?}");
}

#[test]
fn skimmers() {
    let rate = 250e3;
    let calls = |ev: &[Value]| of_kind(ev, "skimmer").iter().map(|p| p["call"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
    let ev = decode(sdr_ch_fsk::register, "skimmer", Value::Null, rate, &tuned(7.02e6, rate, 0.0, 16.0));
    let got = calls(&ev);
    assert!(["OZ1RST", "DL5ABC", "SM5AAA"].iter().all(|c| got.iter().any(|g| g == c)), "{got:?}");
    let ev = decode(sdr_ch_fsk::register, "skimmer", serde_json::json!({"mode": "rtty"}), rate, &tuned(14.085e6, rate, 0.0, 14.0));
    let got = calls(&ev);
    assert!(["OZ1RST", "W1AW"].iter().all(|c| got.iter().any(|g| g == c)), "{got:?}");
}

#[test]
fn tone_calls() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_tones::register,
        "tones",
        Value::Null,
        rate,
        &tuned(446.00625e6, rate, 7.0, 5.0),
    );
    assert!(
        of_kind(&ev, "dtmf").iter().any(|p| p["digits"] == "4711#"),
        "{ev:?}"
    );
    let calls: Vec<_> = of_kind(&ev, "selcall")
        .iter()
        .map(|p| (p["standard"].clone(), p["code"].clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("ZVEI1".into(), "12345".into()),
            ("CCIR".into(), "90210".into())
        ],
        "{ev:?}"
    );
}

#[test]
fn digital_voice() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_dmr::register,
        "digital",
        Value::Null,
        rate,
        &tuned(438.6125e6, rate, 0.0, 20.0),
    );
    let d = of_kind(&ev, "digital");
    assert!(
        d.iter()
            .any(|p| p["kind"] == "voice" && p["alias"] == "OZ1RST Demo" && p["gps"].is_object()),
        "{ev:?}"
    );
    assert!(
        d.iter().any(|p| p["text"] == "RustSDR demo: QSY 145.500?"),
        "{ev:?}"
    );
    assert!(
        d.iter()
            .any(|p| p["kind"] == "voice_start" && p["slot"] == 2 && p["encrypted"] == true),
        "{ev:?}"
    );
    let ev = decode(
        sdr_ch_dmr::register,
        "digital",
        Value::Null,
        rate,
        &tuned(446.103125e6, rate, 0.0, 9.5),
    );
    let d = of_kind(&ev, "digital");
    assert!(
        d.iter()
            .any(|p| p["protocol"] == "dPMR" && p["kind"] == "voice_end" && p["src"] == 4_711),
        "{ev:?}"
    );
}

/// The trunked sites: each control channel grants a call, and the call is on the granted channel.
#[test]
fn trunked_sites() {
    let rate = 250e3;
    let dig = |hz: f64| {
        let ev = decode(sdr_ch_dmr::register, "digital", Value::Null, rate, &tuned(hz, rate, 0.0, 14.0));
        of_kind(&ev, "digital").into_iter().cloned().collect::<Vec<_>>()
    };
    let has = |d: &[Value], f: &dyn Fn(&Value) -> bool| d.iter().any(f);
    let t3 = dig(438.6375e6);
    assert!(has(&t3, &|p| p["kind"] == "grant" && p["freq_hz"] == 438_662_500.0 && p["slot"] == 2 && p["dst"] == 9), "{t3:?}");
    assert!(has(&t3, &|p| p["kind"] == "data" && p["src"] == 2_380_101 && p["gps"].is_object()), "{t3:?}");
    let v = dig(438.6625e6);
    assert!(has(&v, &|p| p["kind"] == "voice_start" && p["slot"] == 2 && p["dst"] == 9), "{v:?}");
    assert!(has(&v, &|p| p["kind"] == "release"), "{v:?}");
    let cap = dig(455.0125e6);
    assert!(has(&cap, &|p| p["kind"] == "grant" && p["channel"] == 2 && p["slot"] == 1 && p["dst"] == 11), "{cap:?}");
    assert!(has(&dig(455.0375e6), &|p| p["kind"] == "voice_start" && p["dst"] == 11));
    let p25 = dig(851.03125e6);
    assert!(has(&p25, &|p| p["kind"] == "grant" && p["freq_hz"] == 851_131_250.0 && p["dst"] == 1001), "{p25:?}");
    assert!(has(&dig(851.13125e6), &|p| p["kind"] == "voice_start" && p["dst"] == 1001));
    // The same site also grants a Phase 2 (TDMA) call on slot 2, decoded on its traffic channel.
    assert!(has(&p25, &|p| p["kind"] == "grant" && p["freq_hz"] == 851_100_000.0 && p["slot"] == 2 && p["dst"] == 2002), "{p25:?}");
    assert!(has(&dig(851.1e6), &|p| p["kind"] == "voice_start" && p["slot"] == 2 && p["dst"] == 2002 && p["info"] == "Phase 2"), "{:?}", dig(851.1e6));
}

/// The digital-voice channel's audio RMS on `hz` (its calls carry real vocoder frames).
fn speech_rms(hz: f64, secs: f64) -> f32 {
    let rate = 250e3;
    let mut reg = Registry::default();
    sdr_ch_dmr::register(&mut reg);
    let mut ch = reg
        .rx_channel("digital")
        .unwrap()
        .create(Value::Null, rate)
        .unwrap();
    let mut out = ChannelOutput::default();
    for c in tuned(hz, rate, 0.0, secs).chunks((rate / 100.0) as usize) {
        ch.process(c, &mut out);
    }
    (out.audio.iter().map(|x| x * x).sum::<f32>() / out.audio.len().max(1) as f32).sqrt()
}

#[test]
fn digital_voice_speech() {
    // RF → protocol decoder → vocoder → audio: the test signal is about −22 dBFS when it talks.
    for (name, hz, secs) in [("DMR", 438.6125e6, 8.0), ("dPMR", 446.103125e6, 9.5)] {
        let r = speech_rms(hz, secs);
        assert!(r > 0.01, "{name}: speech RMS {r}");
    }
}

#[test]
fn aircraft_messages() {
    let rate = 250e3;
    let acars = decode(
        sdr_ch_acars::register,
        "acars",
        Value::Null,
        rate,
        &tuned(131.725e6, rate, 0.0, 13.0),
    );
    let flights: Vec<_> = of_kind(&acars, "acars")
        .iter()
        .map(|p| (p["flight"].clone(), p["crc_ok"].clone()))
        .collect();
    assert_eq!(
        flights,
        [
            ("SK1234".into(), true.into()),
            ("LH8VX".into(), true.into()),
            ("FR42KD".into(), true.into())
        ],
        "{acars:?}"
    );
    let vdl2 = decode(
        sdr_ch_acars::register,
        "acars",
        serde_json::json!({ "mode": "vdl2" }),
        rate,
        &tuned(136.975e6, rate, 0.0, 10.0),
    );
    let icao: Vec<_> = of_kind(&vdl2, "acars")
        .iter()
        .map(|p| (p["icao"].clone(), p["reg"].clone()))
        .collect();
    assert_eq!(
        icao,
        [
            ("45AC2D".into(), "OY-RSD".into()),
            ("47A1B2".into(), "LN-RSD".into()),
            ("3C6589".into(), "D-ARSD".into())
        ],
        "{vdl2:?}"
    );
    let aero = decode(
        sdr_ch_acars::register,
        "acars",
        serde_json::json!({ "mode": "aero1200" }),
        rate,
        &tuned(1545.035e6, rate, 0.0, 12.0),
    );
    let up: Vec<_> = of_kind(&aero, "acars")
        .iter()
        .map(|p| (p["icao"].clone(), p["reg"].clone(), p["source"].clone()))
        .collect();
    assert_eq!(
        up.first(),
        Some(&("45AC2D".into(), "OY-RSD".into(), "aero".into())),
        "{aero:?}"
    );
}

#[test]
fn hfdl_on_8977_khz() {
    let rate = 250e3;
    let ev = decode(sdr_ch_acars::register, "hfdl", Value::Null, rate, &tuned(8.977e6, rate, 0.0, 12.0));
    let kinds: Vec<_> = of_kind(&ev, "hfdl").iter().map(|p| p["type"].clone()).collect();
    assert_eq!(kinds, ["squitter", "performance"], "{ev:?}");
    let acars = of_kind(&ev, "acars");
    assert_eq!((acars[0]["source"].as_str(), acars[0]["flight"].as_str()), (Some("hfdl"), Some("FR42KD")), "{ev:?}");
}

/// The HFDL card's "all at once" band: one capture at 8901 kHz decodes Reykjavik on 8977 and
/// Shannon on 8942 kHz together.
#[test]
fn hfdl_8_mhz_band_at_once() {
    let rate = 250e3;
    let settings = serde_json::json!({ "channels_hz": [41_000.0, 76_000.0, -76_000.0] });
    let ev = decode(sdr_ch_acars::register, "hfdl", settings, rate, &tuned(8.901e6, rate, 0.0, 12.0));
    let mut heard: Vec<_> = of_kind(&ev, "hfdl").iter().filter(|p| p["type"] == "squitter").map(|p| (p["gs_id"].as_u64().unwrap(), p["channel_hz"].as_f64().unwrap())).collect();
    heard.sort_by_key(|h| h.0);
    assert_eq!(heard, [(3, 76_000.0), (7, 41_000.0)], "{ev:?}");
}

/// The NAVTEX and DSC cards' presets: 518 kHz tuned USB 1.7 kHz below, and VHF channel 70.
#[test]
fn navtex_warning() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_fsk::register,
        "navtex",
        Value::Null,
        rate,
        &tuned(516.3e3, rate, 0.0, 32.0),
    );
    let m = of_kind(&ev, "navtex");
    assert_eq!(m.len(), 1, "{ev:?}");
    assert_eq!(
        (
            m[0]["station"].as_str(),
            m[0]["type"].as_str(),
            m[0]["number"].as_u64()
        ),
        (Some("D"), Some("A"), Some(7))
    );
    assert!(
        m[0]["text"]
            .as_str()
            .unwrap()
            .contains("BUOY 55-58.2N 012-38.4E OFF STATION."),
        "{}",
        m[0]
    );
    assert_eq!(m[0]["complete"], true);
}

#[test]
fn dsc_calls() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_fsk::register,
        "dsc",
        Value::Null,
        rate,
        &tuned(156.525e6, rate, 0.0, 14.0),
    );
    let c = of_kind(&ev, "dsc");
    assert_eq!(c.len(), 2, "{ev:?}");
    assert_eq!(
        (c[0]["format"].as_str(), c[0]["to"].as_str()),
        (Some("individual"), Some("219123450"))
    );
    assert_eq!(
        (c[1]["format"].as_str(), c[1]["nature"].as_str()),
        (Some("distress"), Some("undesignated distress"))
    );
    assert_eq!(
        (c[1]["lat"].as_f64(), c[1]["lon"].as_f64()),
        (Some(55.75), Some(12.75))
    );
}

#[test]
fn psk_band() {
    let rate = 250e3;
    let ev = decode(sdr_ch_psk::register, "psk", Value::Null, rate, &tuned(14.07e6, rate, 0.0, 12.0));
    let line = |mode: &str| -> String {
        of_kind(&ev, "psk").iter().filter(|p| p["mode"] == mode).map(|p| p["text"].as_str().unwrap()).collect()
    };
    assert!(line("BPSK31").contains("CQ CQ de OZ1RST OZ1RST pse k"), "{ev:?}");
    assert!(line("BPSK63").contains("OZ7PSK de DL2ABC: tnx for the QSO, 73"), "{ev:?}");
    assert!(line("QPSK31").contains("QPSK31 test de OZ9QPK OZ9QPK k"), "{ev:?}");
    assert!(line("PSK125R").contains("PSKR test de OZ2PSR OZ2PSR k"), "{ev:?}");
}

#[test]
fn tdf_time_signal() {
    let rate = 250e3;
    let mut reg = Registry::default();
    sdr_ch_timesig::register(&mut reg);
    let mut ch = reg.rx_channel("timesig").unwrap().create(Value::Null, rate).unwrap();
    let (mut d, mut out) = (DemoDevice::at(119.0), ChannelOutput::default());
    d.set_sample_rate(rate).unwrap();
    d.set_frequency(162e3).unwrap();
    // The loop's first minute runs from 120 to 180 s; read in blocks so 62 s of IQ is never held at once.
    let mut c = vec![Complex32::default(); (rate / 10.0) as usize];
    for _ in 0..620 {
        d.read(&mut c).unwrap();
        ch.process(&c, &mut out);
    }
    let texts: Vec<_> = out.events.iter().filter(|e| e.kind == "timesig").map(|e| e.payload["text"].clone()).collect();
    assert_eq!(texts, ["TDF   Fri 2030-06-21 12:00 CEST"], "{:?}", out.events);
}

#[test]
fn selcal_on_hf() {
    let rate = 250e3;
    let ev = decode(sdr_ch_tones::register, "tones", serde_json::json!({ "demod": "usb" }), rate, &tuned(8.891e6, rate, 2.5, 3.2));
    let calls = of_kind(&ev, "selcall");
    assert_eq!(calls.len(), 1, "{ev:?}");
    assert_eq!((calls[0]["standard"].as_str(), calls[0]["code"].as_str()), (Some("SELCAL"), Some("JM-AS")));
}

#[test]
fn rtty_cq() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_fsk::register,
        "rtty",
        Value::Null,
        rate,
        &tuned(14.08e6, rate, 0.0, 12.0),
    );
    let text: String = of_kind(&ev, "rtty")
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert!(text.contains("CQ CQ CQ DE OZ1RST OZ1RST PSE K"), "{text:?}");
    assert_eq!(
        (ev[0]["p"]["baud"].as_f64(), ev[0]["p"]["shift"].as_f64()),
        (Some(45.45), Some(170.0))
    );
}

#[test]
fn digital_voice_p25_ysf_dstar_m17() {
    let rate = 250e3;
    let run = |hz: f64, secs: f64| {
        let ev = decode(
            sdr_ch_dmr::register,
            "digital",
            Value::Null,
            rate,
            &tuned(hz, rate, 0.0, secs),
        );
        of_kind(&ev, "digital")
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    let d = run(769.24375e6, 5.0);
    assert!(
        d.iter()
            .any(|p| p["protocol"] == "P25" && p["kind"] == "voice_end" && p["dst"] == 1),
        "{d:?}"
    );
    let d = run(439.35e6, 4.5);
    assert!(
        d.iter().any(|p| p["protocol"] == "YSF"
            && p["kind"] == "voice_end"
            && p["src_call"] == "OZ9TST"),
        "{d:?}"
    );
    let d = run(145.6625e6, 5.0);
    assert!(
        d.iter()
            .any(|p| p["protocol"] == "D-Star" && p["text"] == "RustSDR D-Star demo"),
        "{d:?}"
    );
    let d = run(433.7e6, 9.0);
    assert!(
        d.iter()
            .any(|p| p["protocol"] == "M17" && p["text"] == "RustSDR M17 demo"),
        "{d:?}"
    );
    assert!(
        d.iter()
            .any(|p| p["kind"] == "data" && p["text"] == "Hej fra RustSDR via M17"),
        "{d:?}"
    );
}

#[test]
fn ais_ships() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_ais::register,
        "ais",
        Value::Null,
        rate,
        &tuned(162e6, rate, 0.0, 15.0),
    );
    let m = of_kind(&ev, "ais");
    assert!(
        m.iter().any(|m| m["channel"] == "A") && m.iter().any(|m| m["channel"] == "B"),
        "{ev:?}"
    );
    assert!(m.iter().any(|m| m["name"] == "OERESUND FERRY"), "{ev:?}");
    let pos = m
        .iter()
        .find(|m| m["mmsi"] == 265_123_456 && m["lat"].is_number())
        .expect("NORDIC TRADER position");
    assert!((pos["lat"].as_f64().unwrap() - 55.8).abs() < 0.01, "{pos}");
}

#[test]
fn distress_beacon_self_test() {
    let rate = 2_048_000.0;
    let ev = decode(sdr_ch_sarsat::register, "sarsat", Value::Null, rate, &tuned(406.031e6, rate, 0.0, 4.0));
    let b = of_kind(&ev, "sarsat");
    assert!(!b.is_empty(), "no beacon decoded: {ev:?}");
    assert_eq!((b[0]["self_test"].as_bool(), b[0]["country"].as_u64()), (Some(true), Some(219)), "{b:?}");
    assert_eq!((b[0]["lat"].as_f64(), b[0]["lon"].as_f64()), (Some(55.68), Some(12.57)), "{b:?}");
}

#[test]
fn second_generation_beacon_self_test() {
    let rate = 250e3;
    let ev = decode(sdr_ch_sarsat::register, "sarsat", Value::Null, rate, &tuned(406.031e6, rate, 4.0, 2.5));
    let b = of_kind(&ev, "sarsat");
    assert_eq!(b.len(), 1, "{ev:?}");
    assert_eq!((b[0]["protocol"].as_str(), b[0]["self_test"].as_bool(), b[0]["country"].as_u64()), (Some("second-generation EPIRB"), Some(true), Some(219)), "{b:?}");
    assert_eq!((b[0]["lat"].as_f64(), b[0]["lon"].as_f64()), (Some(55.7), Some(12.6)), "{b:?}");
}

#[test]
fn iridium_ring_alerts() {
    let rate = 250e3;
    let ev = decode(sdr_ch_iridium::register, "iridium", Value::Null, rate, &tuned(sdr_ch_iridium::RA_HZ, rate, 0.0, 2.2));
    let r = of_kind(&ev, "iridium");
    assert!(r.iter().any(|p| p["satellite"] == true && (p["lat"].as_f64().unwrap() - 56.4).abs() < 0.1), "{ev:?}");
    assert!(r.iter().any(|p| p["satellite"] == false && p["pages"] == 1 && p["beam"] == 37), "{ev:?}");
}

#[test]
fn vor_and_localizer() {
    let rate = 250e3;
    let ev = decode(sdr_ch_vor::register, "vor", Value::Null, rate, &tuned(114.5e6, rate, 0.0, 6.0));
    let r = of_kind(&ev, "vor");
    let last = r.last().expect("a VOR reading");
    assert!((last["radial"].as_f64().unwrap() - 123.0).abs() < 1.0, "{last}");
    let ev = decode(sdr_ch_vor::register, "vor", Value::Null, rate, &tuned(110.3e6, rate, 0.0, 4.0));
    let last = *of_kind(&ev, "vor").last().expect("a localizer reading");
    assert_eq!(last["type"], "localizer", "{last}");
    assert!((last["ddm"].as_f64().unwrap() - 0.05).abs() < 0.005, "{last}");
}

#[test]
fn sonde_balloon() {
    let rate = 2_048_000.0;
    let ev = decode(
        sdr_ch_sonde::register,
        "sonde",
        Value::Null,
        rate,
        // 26 s: the humidity needs 23 calibration fragments, one a second.
        &tuned(405.1e6, rate, 0.0, 26.0),
    );
    let s = of_kind(&ev, "sonde");
    assert!(!s.is_empty(), "no sonde decoded: {ev:?}");
    assert!(s.iter().all(|m| m["serial"] == "V3920848"), "{s:?}");
    let pos = s
        .iter()
        .find(|m| m["lat"].is_number())
        .expect("a GPS position");
    assert!((pos["lat"].as_f64().unwrap() - 55.68).abs() < 0.1, "{pos}");
    assert!(pos["alt_m"].as_f64().unwrap() > 900.0, "{pos}");
    // Once the humidity fragments are in: 600 000 between 100 000 and 900 000 is 55 %.
    let rh = s.iter().rev().find_map(|m| m["humidity_pct"].as_f64()).expect("a calibrated humidity");
    assert!((rh - 55.0).abs() < 0.5, "{rh}");
}

#[test]
fn adsb_aircraft() {
    let rate = 2.048e6;
    let ev = decode(
        sdr_ch_adsb::register,
        "adsb",
        Value::Null,
        rate,
        &tuned(1090e6, rate, 0.0, 2.0),
    );
    let a = of_kind(&ev, "aircraft");
    let sas = a
        .iter()
        .rev()
        .find(|a| a["icao"] == "45AC2D")
        .expect("SAS1234");
    assert_eq!(sas["callsign"], "SAS1234");
    assert!(
        (sas["lat"].as_f64().unwrap() - 55.4).abs() < 0.05
            && (sas["lon"].as_f64().unwrap() - 12.25).abs() < 0.05,
        "{sas}"
    );
    assert!(
        (sas["speed_kt"].as_f64().unwrap() - 220.0).abs() < 2.0,
        "{sas}"
    );
    for icao in ["47A1B2", "3C6589", "4CA7B5"] {
        assert!(a.iter().any(|a| a["icao"] == icao), "{icao}");
    }
}

#[test]
fn uat_aircraft() {
    let rate = 2.4e6;
    let ev = decode(sdr_ch_adsb::register, "uat", Value::Null, rate, &tuned(978e6, rate, 0.0, 2.5));
    let a = of_kind(&ev, "aircraft");
    let n = a.iter().rev().find(|a| a["icao"] == "A1B2C3").expect("N978RS");
    assert_eq!(n["callsign"], "N978RS", "{n}");
    assert!((n["lat"].as_f64().unwrap() - 55.70).abs() < 0.05 && n["altitude_ft"] == 4_500, "{n}");
    assert!(a.iter().any(|a| a["icao"] == "A4D5E6"));
    let fisb: Vec<_> = ev.iter().filter(|e| e["kind"] == "fisb").collect();
    assert!(fisb.iter().any(|e| e["p"]["type"] == "METAR" && e["p"]["location"] == "EKRS"), "{fisb:?}");
    let gfx: Vec<_> = ev.iter().filter(|e| e["kind"] == "fisb_graphic").collect();
    assert_eq!(gfx.iter().filter(|e| e["p"]["nexrad"]["bins"].as_array().is_some_and(|b| b.len() == 128)).count(), 6, "{gfx:?}");
    assert!(gfx.iter().any(|e| e["p"]["shape"]["number"] == 4321 && e["p"]["shape"]["shape"] == "polygon"), "{gfx:?}");
}

#[test]
fn ism_devices() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_ism::register,
        "ism",
        Value::Null,
        rate,
        &tuned(433.92e6, rate, 0.0, 8.0),
    );
    let d = of_kind(&ev, "ism");
    for proto in ["alecto_v3", "newkaku", "car_alarm_remote"] {
        assert!(d.iter().any(|d| d["protocol"] == proto), "{proto}: {ev:?}");
    }
    let ev = decode(
        sdr_ch_ism::register,
        "ism",
        Value::Null,
        rate,
        &tuned(868.3e6, rate, 0.0, 6.0),
    );
    assert!(
        of_kind(&ev, "ism")
            .iter()
            .any(|d| d["protocol"] == "dooya_v4"),
        "{ev:?}"
    );
}

/// Z-Wave on 868.40/868.42 MHz and the meters on 868.95 MHz, through their decoders.
#[test]
fn smart_home_packets() {
    let rate = 409.6e3;
    let ev = decode(sdr_ch_packets::register, "zwave", Value::Null, rate, &tuned(868.4e6, rate, 0.0, 10.0));
    let z = of_kind(&ev, "zwave");
    assert!(z.iter().any(|p| p["summary"] == "singlecast › node 1 · Switch Binary Report · on" && p["rate"] == "R2 40 kbit/s"), "{ev:?}");
    assert!(z.iter().any(|p| p["id"] == "home E7A12C04 · node 9" && p["rate"] == "R1 9.6 kbit/s"), "{ev:?}");
    assert!(z.iter().any(|p| p["summary"] == "singlecast › node 1 · Sensor Multilevel Report · air temperature 21.5 °C"), "{ev:?}");
    assert!(z.iter().any(|p| p["value"] == "electric 1234.56 kWh (import) · was 1231.00, 60 s ago"), "{ev:?}");
    assert!(z.iter().any(|p| p["encrypted"] == true && p["home_id"] == "E7A12C04" && p["src"] == 1), "{ev:?}");
    // With the user's key the secured command decrypts.
    let keys = serde_json::json!({ "keys": { "E7A12C04": { "s0": "000102030405060708090A0B0C0D0E0F" } } });
    let ev = decode(sdr_ch_packets::register, "zwave", keys, rate, &tuned(868.4e6, rate, 0.0, 10.0));
    assert!(of_kind(&ev, "zwave").iter().any(|p| p["summary"] == "singlecast › node 2 · S0 · Switch Binary Set · on" && p["decrypted"] == true), "{ev:?}");
    // With the demo heat meter's key (in scenes.rs) entered, as the owner would.
    let keys = serde_json::json!({ "keys": { "DEM 27182818": "52757374 53445220 64656D6F 206B6579" } });
    let ev = decode(sdr_ch_packets::register, "wmbus", keys, rate, &tuned(868.95e6, rate, 0.0, 12.0));
    let m = of_kind(&ev, "wmbus");
    assert!(m.iter().any(|p| p["protocol"] == "wM-Bus T1" && p["summary"] == "Water meter · Volume 1234.567 m³ · Flow temperature 11.5 °C"), "{ev:?}");
    assert!(
        m.iter().any(|p| p["protocol"] == "wM-Bus C1"
            && p["encrypted"] == true
            && p["id"] == "DEM 27182818"
            && p["summary"] == "Heat meter · decrypted · Energy 4.567 MWh · Volume 1234.56 m³ · Flow temperature 55.3 °C · Return temperature 31.2 °C"),
        "{ev:?}"
    );
    // The gas meter in mode N on 169.40625 MHz.
    let ev = decode(sdr_ch_packets::register, "wmbus", Value::Null, rate, &tuned(169.40625e6, rate, 0.0, 6.0));
    assert!(of_kind(&ev, "wmbus").iter().any(|p| p["protocol"] == "wM-Bus N" && p["id"] == "DEM 16180339" && p["summary"] == "Gas meter · Volume 1234.567 m³"), "{ev:?}");
    // The water meter on channel g (169.4375 MHz, 4-GFSK).
    let ev = decode(sdr_ch_packets::register, "wmbus", Value::Null, rate, &tuned(169.4375e6, rate, 0.0, 15.0));
    assert!(of_kind(&ev, "wmbus").iter().any(|p| p["channel"] == "g" && p["id"] == "DEM 14142135" && p["summary"] == "Water meter · Volume 1234.567 m³"), "{ev:?}");
}

/// The Wi-SUN meter on 866.3 MHz: its PAN advertisement and an encrypted data frame.
#[test]
fn wisun_meter() {
    let rate = 819.2e3;
    let ev = decode(sdr_ch_packets::register, "wisun", Value::Null, rate, &tuned(866.3e6, rate, 0.0, 9.0));
    let w = of_kind(&ev, "wisun");
    assert!(w.iter().any(|p| p["summary"] == "PAN advertisement" && p["id"] == "PAN 5A17 · device #1"), "{ev:?}");
    assert!(w.iter().any(|p| p["summary"] == "data › device #2 · encrypted" && p["rate"] == "100 kbit/s"), "{ev:?}");
}

/// The Zigbee switch on 906 MHz (40 kbit/s) and on 868.3 MHz (20 kbit/s), BPSK, through the
/// 802.15.4 MAC decoder.
#[test]
fn zigbee_bpsk_switches() {
    let rate = 2.4e6;
    for (hz, kbits) in [(906e6, "40 kbit/s"), (868.3e6, "20 kbit/s")] {
        let ev = decode(sdr_ch_packets::register, "zigbee_subghz", Value::Null, rate, &tuned(hz, rate, 0.0, 5.0));
        let z = of_kind(&ev, "zigbee_subghz");
        assert!(z.iter().any(|p| p["id"] == "PAN 1A62 · 0x4F21" && p["summary"] == "data › 0x0000 · NWK 0x4F21 › 0x0000 · On/Off" && p["rate"] == kbits), "{hz}: {ev:?}");
    }
}

/// The Z-Wave Long Range sensor on both LR channels.
#[test]
fn zwave_long_range_sensor() {
    let rate = 1.6e6;
    for hz in [912e6, 920e6] {
        let ev = decode(sdr_ch_packets::register, "zwave_lr", Value::Null, rate, &tuned(hz, rate, 0.0, 5.0));
        let z = of_kind(&ev, "zwave_lr");
        assert!(z.iter().any(|p| p["id"] == "home C0FFEE01 · node 1234" && p["summary"] == "singlecast › node 1 · TX 14 dBm · Basic Set · 99 %"), "{hz}: {ev:?}");
    }
}

/// The Sigfox sensor's three copies on 868.13 MHz, read as one message.
#[test]
fn sigfox_sensor() {
    let rate = 250e3;
    let ev = decode(sdr_ch_packets::register, "sigfox", Value::Null, rate, &tuned(868.13e6, rate, 0.0, 7.0));
    let s = of_kind(&ev, "sigfox");
    assert_eq!(s.len(), 1, "{ev:?}");
    assert!(s[0]["id"] == "002BEEF1" && s[0]["seq"] == 1234 && s[0]["payload"] == "DEADBEEF", "{s:?}");
}

/// The Wi-Fi access points' beacons on channels 1 and 11, at the demo's fastest rate.
#[test]
fn wifi_beacons() {
    let rate = 15.36e6;
    for (ch, hz) in [(1, 2412e6), (11, 2462e6)] {
        let ev = decode(sdr_ch_packets::register, "wifi_beacon", Value::Null, rate, &tuned(hz, rate, 0.0, 0.12));
        let b = of_kind(&ev, "wifi_beacon");
        assert!(b.len() >= 3 && b.iter().all(|p| p["ssid"] == format!("RustSDR demo ch {ch}") && p["channel"] == ch), "{ch}: {} of 3, {ev:?}", b.len());
    }
}

/// The MAX! thermostat and the Homematic weather sensor on 868.3 MHz, addresses as device numbers.
#[test]
fn home_automation_868() {
    let rate = 409.6e3;
    let ev = decode(sdr_ch_packets::register, "homeauto", Value::Null, rate, &tuned(868.3e6, rate, 0.0, 10.0));
    let h = of_kind(&ev, "homeauto");
    assert!(
        h.iter().any(|p| p["protocol"] == "MAX!" && p["temperature_c"] == 20.5 && p["valve_pct"] == 30 && p["id"].as_str().is_some_and(|i| i.starts_with("device #"))),
        "{ev:?}"
    );
    assert!(h.iter().any(|p| p["protocol"] == "Homematic" && p["temperature_c"] == 21.0 && p["humidity_pct"] == 48), "{ev:?}");
}

/// The Badger ORION Endpoint water meter on 904.56 MHz.
#[test]
fn orion_water_meter() {
    let rate = 1.6e6;
    let ev = decode(sdr_ch_packets::register, "badger_orion", Value::Null, rate, &tuned(904.56e6, rate, 0.0, 2.5));
    let m = of_kind(&ev, "badger_orion");
    assert!(m.iter().any(|p| p["model"] == "ME or SE" && p["volume_gal"] == 123_460 && p["day_start_gal"] == 123_200 && p["leak"] == false), "{ev:?}");
}

/// The presence counter sees the five 433.92 MHz devices once each: two sensors, three remotes.
#[test]
fn presence_counts_ism_devices() {
    use sdr_session::presence::{Kind, Presence};
    let rate = 250e3;
    // Every device sends at least once in the first 18 s (the last at 17 s), several twice.
    let ev = decode(
        sdr_ch_ism::register,
        "ism",
        Value::Null,
        rate,
        &tuned(433.92e6, rate, 0.0, 18.5),
    );
    let mut p = Presence::new(0, Box::new(|| [7; 32]));
    for e in &ev {
        p.observe(10, e["kind"].as_str().unwrap(), &e["p"]);
    }
    let c = p.counts(10);
    assert_eq!(c.hour[Kind::Weather as usize], 2, "{ev:?}");
    assert_eq!(c.hour[Kind::OtherIsm as usize], 3, "{ev:?}");
    assert_eq!(c.hour[Kind::Tpms as usize], 0);
}

#[test]
fn unknown_fsk_is_raw() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_ism::register,
        "ism",
        Value::Null,
        rate,
        &tuned(315e6, rate, 0.0, 3.0),
    );
    assert!(!of_kind(&ev, "ism_raw").is_empty(), "{ev:?}");
}

#[test]
fn noaa_apt_lines() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_wxsat::register,
        "wxsat",
        serde_json::json!({ "mode": "apt" }),
        rate,
        &tuned(137.1e6, rate, 0.0, 4.0),
    );
    assert!(
        of_kind(&ev, "wxsat_line").len() >= 4,
        "{:?}",
        of_kind(&ev, "wxsat_status")
    );
}

#[test]
fn sstv_picture() {
    let rate = 250e3;
    let ev = decode(
        sdr_ch_sstv::register,
        "sstv",
        serde_json::json!({ "demod": "usb" }),
        rate,
        &tuned(14.230e6, rate, 0.0, 3.0),
    );
    let p = of_kind(&ev, "picture");
    assert_eq!(
        p.first().map(|p| p["mode"].clone()),
        Some("Martin M1".into()),
        "{p:?}"
    );
    assert!(of_kind(&ev, "sstv_line").len() >= 3);
}

#[test]
fn weather_fax_chart() {
    // The fax card's preset: 1.9 kHz below the 7.880 MHz carrier, USB.
    let rate = 250e3;
    let ev = decode(
        sdr_ch_sstv::register,
        "sstv",
        serde_json::Value::Null,
        rate,
        &tuned(7.8781e6, rate, 0.0, 18.0),
    );
    let p = of_kind(&ev, "picture");
    assert_eq!(
        p.first().map(|p| p["mode"].clone()),
        Some("Fax IOC 576".into()),
        "{p:?}"
    );
    assert!(of_kind(&ev, "fax_line").len() >= 2);
}

#[test]
fn amateur_tv_test_card() {
    // What the ATV card's "Amateur TV 23 cm" preset does on the demo: 1255 MHz at its widest rate.
    let rate = 2.4e6;
    let ev = decode(
        sdr_ch_atv::register,
        "atv",
        serde_json::json!({ "demod": "fm" }),
        rate,
        &tuned(1255e6, rate, 0.0, 0.3),
    );
    let status = of_kind(&ev, "atv_status")
        .pop()
        .cloned()
        .unwrap_or_default();
    assert!(
        status["standard"] == "625/50" && status["v_locked"] == true,
        "{status}"
    );
    let v = of_kind(&ev, "video").pop().cloned().expect("a picture");
    assert_eq!(
        (v["width"].as_u64(), v["height"].as_u64()),
        (Some(125), Some(576))
    );
}

#[test]
fn meshtastic_longfast() {
    let rate = 1e6;
    let ev = decode(
        sdr_ch_lora::register,
        "lora",
        serde_json::json!({ "meshtastic_keys": [["LongFast", "AQ=="]] }),
        rate,
        &tuned(869.525e6, rate, 0.0, 4.0),
    );
    assert!(
        ev.iter()
            .any(|e| e["p"]["kind"] == "nodeinfo" || e["p"]["meshtastic"]["kind"] == "nodeinfo"),
        "{ev:?}"
    );
}

/// `secs` from UTC `start` at `hz` through a channel with an injected clock that follows the
/// samples; waits for at least `want` events from its background decoder.
fn one_period(
    hz: f64,
    start: f64,
    secs: f64,
    want: usize,
    make: impl FnOnce(Box<dyn Fn() -> f64 + Send>) -> Box<dyn RxChannel>,
) -> Vec<sdr_core::PluginEvent> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    let rate = 250e3;
    let iq = tuned(hz, rate, start, secs);
    let now = Arc::new(AtomicU64::new(start.to_bits()));
    let clock = now.clone();
    let mut ch = make(Box::new(move || {
        f64::from_bits(clock.load(Ordering::Relaxed))
    }));
    let mut out = ChannelOutput::default();
    let block = (rate / 100.0) as usize;
    for (i, c) in iq.chunks(block).enumerate() {
        now.store(
            (start + ((i * block + c.len()) as f64 / rate)).to_bits(),
            Ordering::Relaxed,
        );
        ch.process(c, &mut out);
    }
    for _ in 0..600 {
        if out.events.len() >= want {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        ch.process(&[], &mut out);
    }
    out.events
}

/// A whole minute.
const MINUTE: f64 = 1_700_000_100.0;

#[test]
#[ignore = "slow in debug builds: a whole JS8 period"]
fn js8_frames() {
    let ev = one_period(7.078e6, MINUTE, 16.0, 2, |clock| {
        Box::new(sdr_ch_js8::Js8::new(Default::default(), 250e3, clock).unwrap())
    });
    assert!(
        ev.iter()
            .any(|e| e.payload["from"] == "OZ1RST" && e.payload["cmd"] == "CQ CQ CQ"),
        "{ev:?}"
    );
    // The first frame of DL2XYZ's three-frame message.
    assert!(
        ev.iter().any(|e| e.payload["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("DL2XYZ:"))),
        "{ev:?}"
    );
}

#[test]
#[ignore = "slow in debug builds: a whole FT8 period"]
fn ft8_cqs() {
    let ev = one_period(14.074e6, MINUTE, 16.0, 2, |clock| {
        Box::new(sdr_ch_ft8::Ft8::new(Default::default(), 250e3, clock).unwrap())
    });
    let texts: Vec<&str> = ev
        .iter()
        .filter_map(|e| e.payload["text"].as_str())
        .collect();
    assert!(
        texts.contains(&"CQ OZ1RST JO65") && texts.contains(&"CQ SM5XYZ JO89"),
        "{ev:?}"
    );
}

#[test]
fn wspr_spots() {
    // A multiple of 240 s: the first slot of the demo's 4-minute WSPR cycle.
    let ev = one_period(14.0956e6, 1_700_000_160.0, 121.0, 3, |clock| {
        Box::new(sdr_ch_wspr::Wspr::new(250e3, clock).unwrap())
    });
    let calls: Vec<&str> = ev
        .iter()
        .filter_map(|e| e.payload["call"].as_str())
        .collect();
    for call in ["DL1ABC", "G4XYZ", "SM6DEF"] {
        assert!(calls.contains(&call), "{ev:?}");
    }
}

/// `cargo test --release -p sdr-dev-demo -- --ignored --nocapture realtime`
#[test]
#[ignore = "timing: run in release"]
fn realtime_at_2048k() {
    for hz in [100e6, 1090e6, 433.92e6, 7.05e6, 1255e6] {
        let mut d = DemoDevice::at(0.0);
        d.set_frequency(hz).unwrap();
        let mut buf = vec![Complex32::default(); 20_480];
        d.read(&mut buf).unwrap(); // builds the scene
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            d.read(&mut buf).unwrap();
        }
        let speed = 10.0 / t.elapsed().as_secs_f64();
        println!("{:.3} MHz: {speed:.1}x real time", hz / 1e6);
        assert!(speed > 1.0, "{hz}: {speed}");
    }
}

/// The activity monitor over PMR446 channels 1–3: channel 3 talks 8–11.5 s of every 14 s, channel
/// 1 from 3 s to about 11 s of every 12 s (voice, then DTMF and selective calls).
#[test]
fn activity_monitor_logs_pmr446_bursts() {
    use sdr_session::{activity::Tracker, sweep::*};
    let mut d = DemoDevice::at(0.0);
    d.set_sample_rate(250e3).unwrap();
    let mut sw = Sweeper::new(SweepConfig::new(446.0e6, 446.05e6, 128), 250e3).unwrap();
    let mut tr = Tracker::new(10.0, 3.0);
    let mut log = Vec::new();
    while d.time() < 30.0 {
        let rows = sw.sweep(&mut d).unwrap();
        log.extend(tr.update(&rows, d.time()));
    }
    log.extend(tr.finish());
    let near =
        |s: &sdr_session::activity::Signal, mhz: f64| (s.center_hz() - mhz * 1e6).abs() < 5e3;
    assert!(
        log.iter().all(|s| near(s, 446.00625) || near(s, 446.03125)),
        "{log:?}"
    );
    let ch3: Vec<_> = log.iter().filter(|s| near(s, 446.03125)).collect();
    assert_eq!(ch3.len(), 2, "{log:?}");
    for (s, start) in ch3.iter().zip([8.0, 22.0]) {
        assert!(
            (s.start_s - start).abs() < 0.2 && (s.duration_s() - 3.5).abs() < 0.2,
            "{s:?}"
        );
    }
    let ch1: Vec<_> = log.iter().filter(|s| near(s, 446.00625)).collect();
    assert!(
        ch1.len() >= 2 && (ch1[0].start_s - 3.0).abs() < 0.2,
        "{log:?}"
    );
}

#[test]
fn dab_ensemble_on_5a() {
    // What the DAB card does: block 5A at 2.048 MS/s; also through the receiver's resampler.
    for rate in [2.048e6, 2.4e6] {
        let ev = decode(
            sdr_ch_dab::register,
            "dab",
            serde_json::json!({}),
            rate,
            &tuned(174.928e6, rate, 0.37, 1.5),
        );
        let ens = of_kind(&ev, "dab_ensemble")
            .pop()
            .cloned()
            .expect("ensemble");
        assert_eq!(ens["label"], "RustSDR DAB", "{rate}");
        assert_eq!(ens["services"].as_array().map(Vec::len), Some(2), "{ens}");
        let dls = of_kind(&ev, "dab_dls").pop().cloned().unwrap_or_default();
        assert_eq!(
            dls["text"], "Now playing: a 1 kHz test tone (MPEG Layer II)",
            "{rate}"
        );
    }
}

#[test]
fn dvbt_multiplexes() {
    // What the DVB-T card's finder sees with the demo at 2.4 MS/s on channels 30 and 38.
    let rate = 2.4e6;
    let ev = decode(sdr_ch_dvbt::register, "dvbt", serde_json::json!({ "freq_hz": 546e6 }), rate, &tuned(546e6, rate, 0.0, 0.32));
    let c = of_kind(&ev, "dvbt_channel").pop().cloned().unwrap_or_default();
    assert_eq!(
        (c["kind"].as_str(), c["mode"].as_str(), c["guard"].as_str(), c["constellation"].as_str(), c["code_rate"].as_str(), c["cell_id"].as_u64()),
        (Some("DVB-T"), Some("2k"), Some("1/8"), Some("16-QAM"), Some("2/3"), Some(0x2A01)),
        "{c}"
    );
    assert!(c["snr_db"].as_f64().unwrap() > 15.0, "{c}");
    let ev = decode(sdr_ch_dvbt::register, "dvbt", serde_json::json!({ "freq_hz": 610e6 }), rate, &tuned(610e6, rate, 0.0, 0.32));
    let c = of_kind(&ev, "dvbt_channel").pop().cloned().unwrap_or_default();
    assert_eq!((c["kind"].as_str(), c["mode"].as_str()), (Some("DVB-T2"), Some("32k")), "{c}");
    // Between them: nothing.
    let ev = decode(sdr_ch_dvbt::register, "dvbt", serde_json::Value::Null, rate, &tuned(578e6, rate, 0.0, 0.32));
    assert_eq!(of_kind(&ev, "dvbt_channel").pop().map(|c| c["kind"].clone()), Some("none".into()));
}

/// The QO-100 beacon through the LNB stand-in on 741.5 MHz, at the 2.4 MS/s the band asks for.
#[test]
fn datv_beacon() {
    let rate = 2.4e6;
    let ev = decode(sdr_ch_datv::register, "datv", serde_json::json!({ "symbol_rate": 1.5e6 }), rate, &tuned(741.5e6, rate, 0.0, 0.5));
    let st = of_kind(&ev, "datv_status").pop().cloned().unwrap_or_default();
    assert_eq!((st["standard"].as_str(), st["modulation"].as_str()), (Some("DVB-S2"), Some("QPSK 4/5")), "{st}");
    assert!(st["packets"].as_u64().unwrap() > 100, "{st}");
    let s = of_kind(&ev, "datv_services").pop().cloned().unwrap_or_default();
    let names: Vec<&str> = s["services"].as_array().into_iter().flatten().filter_map(|v| v["name"].as_str()).collect();
    assert_eq!(names, ["RustSDR One", "RustSDR Radio"]);
}

/// The Remote ID drone on 2.402 GHz through the BLE receiver: its serial, the operator's
/// position, and a position that moves.
#[test]
fn remote_id_drone_flies() {
    let rate = 4e6;
    let iq = tuned(2402e6, rate, 0.0, 4.2);
    let ev = decode(sdr_ch_packets::register, "remote_id", Value::Null, rate, &iq);
    let r = of_kind(&ev, "remote_id");
    assert!(r.iter().any(|p| p["id"] == "1596DEMODRONE01"), "{r:?}");
    assert!(r.iter().any(|p| p["operator_lat"].is_f64()), "{r:?}");
    let fixes: Vec<(f64, f64)> = r
        .iter()
        .filter_map(|p| Some((p["lat"].as_f64()?, p["lon"].as_f64()?)))
        .collect();
    assert_eq!(fixes.len(), 5, "one a second: {r:?}");
    assert!(fixes.windows(2).all(|w| w[0] != w[1]), "it moves: {fixes:?}");
    assert!(fixes.iter().all(|(la, lo)| (la - 55.68).abs() < 0.01 && (lo - 12.57).abs() < 0.01));
}

/// The DJI drone through the DroneID card's presets at 15.36 MS/s: a burst every 0.2 s on both
/// channels, its position over Copenhagen, the serial replaced by a label.
#[test]
fn dji_droneid_drone() {
    let rate = sdr_ch_packets::droneid::RATE;
    for hz in [2414.5e6, 5741.5e6] {
        let iq = tuned(hz, rate, 0.0, 0.5);
        let ev = decode(sdr_ch_packets::register, "droneid", serde_json::json!({ "opt_in": true }), rate, &iq);
        let r = of_kind(&ev, "remote_id");
        assert!(r.len() >= 2, "{hz}: {r:?}");
        assert!(r.iter().all(|p| p["device"].as_str().is_some_and(|d| d.starts_with("DJI"))), "{r:?}");
        let (lat, lon) = (r[0]["lat"].as_f64().unwrap(), r[0]["lon"].as_f64().unwrap());
        assert!((lat - 55.6761).abs() < 1e-3 && (lon - 12.5683).abs() < 1e-3, "{}", r[0]);
    }
}

/// The two DECT bases through the band preset at 4 MS/s (carriers 4 and 5 in turn): the one in a
/// call announces GAP, has one handset and switched encryption on; the other is idle.
#[test]
fn dect_bases_in_the_band() {
    let rate = 4e6;
    let iq = tuned(sdr_ch_dect::BAND_CENTRE, rate, 0.0, 2.1);
    let ev = decode(sdr_ch_dect::register, "dect", serde_json::json!({ "preset": "band" }), rate, &iq);
    let bases = of_kind(&ev, "dect_base");
    let last = |c: u64| bases.iter().rev().find(|p| p["carrier"] == c).unwrap_or_else(|| panic!("no base on {c}: {bases:?}"));
    let (busy, idle) = (last(5), last(4));
    assert_eq!((&busy["gap"], &busy["encrypted"], &busy["handsets"]), (&Value::Bool(true), &Value::Bool(true), &1.into()), "{busy}");
    assert_eq!((&idle["gap"], &idle["encrypted"], &idle["handsets"]), (&Value::Bool(true), &Value::Null, &0.into()), "{idle}");
    assert_ne!(busy["id_hash"], idle["id_hash"]);
    let occ = of_kind(&ev, "dect_occupancy");
    let slots = |c: u64| -> Vec<usize> {
        let o = occ.iter().rev().find(|p| p["carrier"] == c).unwrap();
        (0..24).filter(|&k| o["busy"][k] == true).collect()
    };
    assert_eq!((slots(5), slots(4)), (vec![2, 14], vec![7]));
}

/// The activity monitor's drone-links mode labels the demo's drone links: the FHSS train near
/// 2.44 GHz, the LoRa control link on 867.5 MHz, the OFDM block on 5.8 GHz and FPV video on R1.
#[test]
fn drone_links_are_labelled() {
    use sdr_session::activity::Tracker;
    use sdr_session::classify::{Label, Links};
    use sdr_session::sweep::*;
    let rate = 2.4e6;
    for (from, to, want) in [
        (2.4345e9, 2.4455e9, Label::Fhss),
        (867.0e6, 868.0e6, Label::Lora),
        (5.792e9, 5.808e9, Label::Ofdm),
        (5.652e9, 5.664e9, Label::AnalogFpv),
    ] {
        let mut d = DemoDevice::at(0.0);
        d.set_sample_rate(rate).unwrap();
        let mut cfg = SweepConfig::new(from, to, 512);
        cfg.integration = Integration::Spectra(100);
        let mut sw = Sweeper::new(cfg, rate).unwrap();
        let mut tr = Tracker::new(10.0, 3.0);
        tr.sweep_floor = true;
        let mut links = Links::new();
        for _ in 0..3 {
            let rows = sw.sweep(&mut d).unwrap();
            let t = d.time();
            tr.update(&rows, t);
            links.label(&mut d, &mut tr, t).unwrap();
        }
        let got: Vec<_> = tr.active().iter().map(|s| (s.center_hz() / 1e6, s.width_hz() / 1e3, s.hint.clone())).collect();
        let hits = got.iter().filter(|g| g.2.as_ref().is_some_and(|h| h.label == want)).count();
        assert!(hits > 0 && hits * 2 >= got.len(), "{want:?}: {got:?}");
    }
}

/// Dwell mode times the demo's control links: the LoRa link sends 50 packets/s on one channel; the
/// FHSS link bursts every 2 ms over 16 channels, about a third of which fall in the 2.4 MHz span.
#[test]
fn dwell_times_the_demo_control_links() {
    use sdr_session::activity::Tracker;
    use sdr_session::classify::{Label, Links};
    use sdr_session::sweep::*;
    let rate = 2.4e6;
    for (from, to, want) in [(2.4345e9, 2.4455e9, Label::Fhss), (867.0e6, 868.0e6, Label::Lora)] {
        let mut d = DemoDevice::at(0.0);
        d.set_sample_rate(rate).unwrap();
        let mut cfg = SweepConfig::new(from, to, 512);
        cfg.integration = Integration::Spectra(100);
        let mut sw = Sweeper::new(cfg, rate).unwrap();
        let mut tr = Tracker::new(10.0, 3.0);
        tr.sweep_floor = true;
        let mut links = Links::new();
        links.dwell_s = 0.2;
        for _ in 0..2 {
            let rows = sw.sweep(&mut d).unwrap();
            let t = d.time();
            tr.update(&rows, t);
            links.label(&mut d, &mut tr, t).unwrap();
        }
        let hints: Vec<_> = tr.active().iter().filter_map(|s| s.hint.clone()).filter(|h| h.label == want).collect();
        let ok = |h: &sdr_session::classify::Hint| {
            let d = h.dwell.as_ref().unwrap();
            match want {
                Label::Lora => (40.0..=60.0).contains(&d.packets_per_s) && d.hops_per_s < 5.0,
                _ => d.channels >= 3 && d.hops_per_s > 50.0,
            }
        };
        eprintln!("{hints:?}");
        assert!(hints.iter().any(ok), "{want:?}: {hints:?}");
    }
}

/// The FPV band scan finds the demo's analog video on Raceband 1, with its full swing whatever part
/// of the picture the sweep passes it in, and the OFDM block on F4.
#[test]
fn fpv_scan_finds_the_demo_carriers() {
    for start in [0.0, 2.22, 3.7, 5.18] {
        let mut d = DemoDevice::at(start);
        d.set_sample_rate(2.4e6).unwrap();
        let found = sdr_session::fpv::scan(&mut d, &std::sync::atomic::AtomicBool::new(false), |_| {}).unwrap();
        let on = |name: &str| found.iter().find(|f| f.channel.split('/').any(|c| c == name));
        assert!(on("R1").is_some_and(|f| f.kind == "analog" && f.width_hz > 3e6), "{start}: {found:#?}");
        assert_eq!(on("F4").map(|f| f.kind), Some("digital"), "{start}: {found:#?}");
    }
}

/// The survey of 438–439 MHz while the demo DMR repeater talks: one carrier, named DMR colour
/// code 1; and of 446.0–446.2 MHz during a dPMR446 call.
#[test]
fn survey_names_dmr_and_dpmr() {
    use sdr_session::survey::pass;
    let stop = std::sync::atomic::AtomicBool::new(false);
    let identify = |iq: &[Complex32], rate: f64| {
        sdr_ch_dmr::identify(iq, rate).map(|i| (i.protocol.to_string(), i.code()))
    };
    for (start, from, to, hz, what, code) in [
        (2.5, 438.0e6, 439.0e6, 438.6125e6, "DMR", "CC 1"),
        (6.5, 446.0e6, 446.2e6, 446.103125e6, "dPMR", "CC 5"),
    ] {
        let mut d = DemoDevice::at(start);
        d.set_sample_rate(1.024e6).unwrap();
        let mut table = Vec::new();
        pass(&mut d, from, to, &mut table, &stop, |_| {}, identify).unwrap();
        let f = table.iter().find(|f| f.hz == hz).unwrap_or_else(|| panic!("{table:?}"));
        assert_eq!((f.what.as_str(), f.code.as_str(), f.seen), (what, code, 1), "{table:?}");
    }
}

/// The GSM beacon scene decodes end to end: the gsm plugin locks the C0 carrier and reads the
/// broadcast cell identity (network, area, cell, neighbours) — and nothing subscriber-specific.
#[test]
fn gsm_cell_broadcast() {
    let rate = 1.0e6;
    let ev = decode(
        sdr_ch_gsm::register,
        "gsm",
        serde_json::json!({ "freq_hz": 947.0e6 }),
        rate,
        &tuned(947.0e6, rate, 0.0, 2.2),
    );
    let cells = of_kind(&ev, "gsm");
    let c = cells.last().unwrap_or_else(|| panic!("no gsm cell: {ev:?}"));
    assert_eq!(c["arfcn"], 60);
    assert_eq!((c["mcc"].as_str(), c["mnc"].as_str()), (Some("238"), Some("20")));
    assert_eq!((c["lac"].as_u64(), c["cid"].as_u64()), (Some(0x0A2C), Some(0x1D4C)));
    assert_eq!(c["bsic"], 0x2D);
    assert!(c["neighbours"].as_array().is_some_and(|n| n.contains(&serde_json::json!(60))), "{c}");
    // A decoded BCCH block is available for GSMTAP export.
    assert!(!of_kind(&ev, "gsm_block").is_empty(), "no exportable block");
    // Privacy: no cleartext subscriber identity anywhere in the output.
    for e in &ev {
        assert!(!sdr_ch_gsm::privacy::leaks_identity(&e["p"]), "{e}");
    }
}

/// The Buzzer (UVB-76) on 4625 kHz: the shortwave-utility radio preset hears a tone buzzing well
/// above the noise floor in upper sideband.
#[test]
fn the_buzzer_on_4625_khz() {
    let rate = 250e3;
    let ev = decode(sdr_ch_radio::register, "radio", serde_json::json!({ "mode": "Usb", "bandwidth_hz": 2800.0 }), rate, &tuned(4.625e6, rate, 0.0, 3.0));
    // The buzz turns on and off, so the channel power swings between the tone and silence.
    let dbs: Vec<f64> = of_kind(&ev, "level").iter().filter_map(|l| l["db"].as_f64()).collect();
    let (lo, hi) = dbs.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &d| (lo.min(d), hi.max(d)));
    assert!(hi - lo > 12.0, "no buzz gating in channel power: {lo}..{hi} dB over {} levels", dbs.len());
}

/// The NOAA Weather Radio SAME scene decodes: a Required Weekly Test header on 162.550 MHz (WX1).
#[test]
fn weather_radio_same_alert() {
    let rate = 250e3;
    let ev = decode(sdr_ch_same::register, "same", Value::Null, rate, &tuned(162.55e6, rate, 1.8, 6.0));
    let a = of_kind(&ev, "same").into_iter().find(|p| p["type"] == "alert").cloned().unwrap_or_default();
    assert_eq!((a["event"].as_str(), a["event_name"].as_str()), (Some("RWT"), Some("Required Weekly Test")), "{ev:?}");
}

/// The calibration cell scanner locks the demo GSM C0 carrier on one of its channels (935.2 MHz).
#[test]
fn cell_scanner_sees_the_gsm_cell() {
    let rate = 1.0e6;
    let ev = decode(sdr_ch_cellscan::register, "cellscan", serde_json::json!({ "freq_hz": 935.2e6 }), rate, &tuned(935.2e6, rate, 0.0, 2.2));
    let c = of_kind(&ev, "cell").pop().cloned().unwrap_or_else(|| panic!("no cell: {ev:?}"));
    assert_eq!(c["tech"], "gsm", "{c}");
    assert!(c["ppm"].as_f64().is_some(), "{c}");
}

/// The DRM station on 3.965 MHz decodes end to end: the plugin resamples to 12 kHz, syncs the OFDM
/// and reads the station's service label.
#[test]
fn drm_station_decodes() {
    let rate = 250e3;
    let ev = decode(sdr_ch_drm::register, "drm", Value::Null, rate, &tuned(3.965e6, rate, 0.0, 4.0));
    let s = of_kind(&ev, "drm_station").pop().cloned().unwrap_or_else(|| panic!("no station: {ev:?}"));
    let label = s["services"].as_array().and_then(|a| a.first()).and_then(|v| v["label"].as_str());
    assert_eq!(label, Some("RustSDR DRM"), "{s}");
}

/// The Mondrian station on the 20 m FreeDV dial names itself: lock, station ID and the end marker.
#[test]
fn mondrian_station_names_itself() {
    let rate = 250e3;
    let ev = decode(sdr_ch_freedv::register, "freedv", serde_json::json!({ "mode": "mondrian" }), rate, &tuned(14.236e6, rate, 0.0, 14.0));
    let s = of_kind(&ev, "freedv_station").pop().cloned().unwrap_or_else(|| panic!("no station: {ev:?}"));
    assert_eq!((s["callsign"].as_str(), s["grid"].as_str()), (Some("W1MDR"), Some("FN31")), "{s}");
    assert!(s["freq_offset_hz"].as_f64().unwrap().abs() < 5.0, "{s}");
}

/// The Inmarsat STD-C EGC scene decodes: one full 8.64 s frame on 1537.70 MHz carries a NAVAREA
/// warning. Slow (a whole frame), so run it on demand.
#[test]
#[ignore = "slow: one full 8.64 s STD-C frame"]
fn stdc_egc_message() {
    let rate = 240e3;
    let ev = decode(sdr_ch_stdc::register, "stdc", Value::Null, rate, &tuned(1537.70e6, rate, 0.0, 11.0));
    let m = of_kind(&ev, "stdc").into_iter().find(|p| p["type"] == "message").cloned().unwrap_or_else(|| panic!("no message: {ev:?}"));
    assert_eq!(m["text"], "NAVAREA I 001/26 NORTH SEA GALE WARNING", "{m}");
}

/// The TETRA cell decodes through the real session pipeline: device IQ → NCO (cell at band centre)
/// → integer decimation to the channel input rate → the plugin. Cell info, the unencrypted SDS text
/// and the encrypted-and-flagged call all come through.
#[test]
fn tetra_cell_sds_and_encrypted() {
    use sdr_dsp::{Decimator, Nco};
    let dev_rate = 240_000.0;
    let factor = (dev_rate / 54_000.0_f64).floor() as usize;
    let input_rate = dev_rate / factor as f64;
    let mut iq = tuned(390.0e6, dev_rate, 0.0, 1.5);
    Nco::new(0.0, dev_rate).mix(&mut iq);
    let mut narrow = Vec::new();
    Decimator::new(factor).process(&iq, &mut narrow);
    let mut reg = Registry::default();
    sdr_ch_tetra::register(&mut reg);
    let mut ch = reg.rx_channel("tetra").unwrap().create(Value::Null, input_rate).unwrap();
    let mut out = ChannelOutput::default();
    for c in narrow.chunks((input_rate / 100.0) as usize) {
        ch.process(c, &mut out);
    }
    let ev: Vec<Value> =
        out.events.iter().map(|e| serde_json::json!({ "kind": e.kind, "p": e.payload })).collect();
    let cells = of_kind(&ev, "tetra_cell");
    assert!(!cells.is_empty() && cells[0]["mcc"] == 238, "cell decoded: {ev:?}");
    assert!(
        of_kind(&ev, "tetra_sds").iter().any(|s| s["text"] == "RustSDR TETRA OK"),
        "SDS text decoded"
    );
    assert!(
        of_kind(&ev, "tetra_call").iter().any(|c| c["encrypted"] == true),
        "encrypted call flagged"
    );
    // The encrypted call's speech is kept silent (muted frames); the clear call produced audio.
    assert!(out.audio.iter().any(|&s| s != 0.0), "clear call produced speech");
}

/// The Sweep tab's scenes: a steady room bug on 142.35 MHz (and its 2nd harmonic), and a TETRA handset on 382.3125 MHz whose
/// bursts get 40 dB stronger over each minute.
#[test]
fn room_bug_and_tetra_handset() {
    let power = |hz: f64, start: f64| {
        let iq = tuned(hz, 250e3, start, 0.2);
        iq.iter().map(|s| s.norm_sqr()).sum::<f32>() / iq.len() as f32
    };
    let quiet = power(50e6, 0.0);
    assert!(power(142.35e6, 0.0) > 10.0 * quiet && power(142.35e6, 37.0) > 10.0 * quiet);
    // Its 2nd harmonic on 284.7 MHz, 12 dB weaker: faint across 250 kHz, clear in a sweep's narrow bins.
    assert!(power(284.7e6, 0.0) > 1.15 * quiet, "{} {quiet}", power(284.7e6, 0.0));
    let (far, near) = (power(382.3125e6, 120.5), power(382.3125e6, 179.5));
    assert!(near > 30.0 * quiet && near > 30.0 * far, "{far} {near} {quiet}");
}

/// What a receiver `off` Hz from the centre of the demo tuned to `hz` at `rate` gets: mixed down and
/// decimated by `factor`, as the session does.
fn channel(hz: f64, rate: f64, off: f64, factor: usize, start: f64, secs: f64) -> Vec<Complex32> {
    let mut iq = tuned(hz, rate, start, secs);
    sdr_dsp::Nco::new(off, rate).mix(&mut iq);
    let mut out = Vec::new();
    sdr_dsp::Decimator::new(factor).process(&iq, &mut out);
    out
}

/// The AM test card on 434.25 MHz locks, and the 433 MHz devices beside it still decode: the ISM
/// card's receiver at 433.92 MHz with 434.25 MHz in its 2.048 MS/s span, and the remote on 434.42.
#[test]
fn amateur_tv_on_70cm() {
    let rate = 4e6;
    let ev = decode(sdr_ch_atv::register, "atv", serde_json::json!({ "demod": "am" }), rate, &tuned(434.25e6, rate, 0.0, 0.3));
    let status = of_kind(&ev, "atv_status").pop().cloned().unwrap_or_default();
    assert!(status["standard"] == "625/50" && status["v_locked"] == true, "{status}");
    let protocols = |ev: &[Value]| of_kind(ev, "ism").iter().map(|d| d["protocol"].clone()).collect::<Vec<_>>();
    let ev = decode(sdr_ch_ism::register, "ism", Value::Null, 256e3, &channel(433.408e6, 2.048e6, 512e3, 8, 0.0, 8.0));
    assert!(["alecto_v3", "newkaku"].iter().all(|p| protocols(&ev).contains(&(*p).into())), "{ev:?}");
    // Its sidebands stay below the pulse detector: no flood of undecodable bursts.
    assert!(of_kind(&ev, "ism_raw").len() < 10, "{ev:?}");
    let ev = decode(sdr_ch_ism::register, "ism", Value::Null, 250e3, &tuned(434.42e6, 250e3, 6.5, 1.5));
    assert!(protocols(&ev).contains(&"newkaku".into()), "{ev:?}");
}

/// The kinds only [`scenes::everywhere`] makes, each through its decoder.
#[test]
fn everywhere_kinds_decode() {
    let first = |register: fn(&mut Registry), id: &str, settings: Value, rate: f64, iq: &[Complex32], kind: &str| {
        of_kind(&decode(register, id, settings, rate, iq), kind).first().map(|p| (*p).clone()).unwrap_or_default()
    };
    let z = first(sdr_ch_packets::register, "zigbee", Value::Null, 4e6, &tuned(2480e6, 4e6, 0.2, 0.2), "zigbee");
    assert_eq!(z["id"], "PAN 1A62 · 0x0001", "{z}");
    let b = first(sdr_ch_packets::register, "ble_adv", Value::Null, 4e6, &tuned(2426e6, 4e6, 0.0, 0.1), "ble_adv");
    assert_eq!(b["channel"], 38, "{b}");
    let n = first(sdr_ch_packets::register, "nrf24", serde_json::json!({ "preset": "250k" }), 4e6, &tuned(2476e6, 4e6, 1.0, 1.0), "nrf24");
    assert_eq!((n["protocol"].as_str(), n["values"]["temperature_c"].as_f64()), (Some("MySensors"), Some(21.5)), "{n}");
    let a = first(sdr_ch_packets::register, "ant", Value::Null, 4e6, &tuned(2457e6, 4e6, 0.0, 0.5), "ant");
    assert_eq!((a["protocol"].as_str(), a["values"]["heart_rate_bpm"].as_f64()), (Some("ANT+"), Some(72.0)), "{a}");
    let m = first(sdr_ch_packets::register, "wmbus", Value::Null, 409.6e3, &tuned(868.3e6, 409.6e3, 9.8, 0.5), "wmbus");
    assert_eq!((m["protocol"].as_str(), m["id"].as_str()), (Some("wM-Bus S1"), Some("DEM 16180339")), "{m}");
    let mc = first(sdr_ch_lora::register, "lora", serde_json::json!({ "preset": "MeshCore EU/UK Narrow" }), 1e6, &tuned(869.618e6, 1e6, 7.9, 1.4), "mesh");
    assert_eq!((mc["kind"].as_str(), mc["name"].as_str()), (Some("advert"), Some("RustSDR demo")), "{mc}");
    let d = first(sdr_ch_fsk::register, "dsc", serde_json::json!({ "preset": "MF/HF" }), 250e3, &tuned(2185.8e3, 250e3, 1.5, 9.0), "dsc");
    assert_eq!(d["from_mmsi"], 219_876_540, "{d}");
    let ev = decode(sdr_ch_fsk::register, "rtty", serde_json::json!({ "preset": "DWD" }), 250e3, &tuned(10.099e6, 250e3, 0.0, 6.0));
    let text: String = of_kind(&ev, "rtty").iter().filter_map(|p| p["text"].as_str()).collect();
    assert!(text.contains("DEMO WEATHER"), "{text:?}");
    let ens = first(sdr_ch_dab::register, "dab", serde_json::json!({}), 2.048e6, &tuned(239.2e6, 2.048e6, 0.37, 1.5), "dab_ensemble");
    assert_eq!(ens["label"], "RustSDR DAB", "{ens}");
}

/// FM SSTV on 145.800 MHz, and on 145.500 MHz the picture and then the tone calls.
#[test]
fn two_metre_sstv_and_tone_calls() {
    let rate = 250e3;
    let ev = decode(sdr_ch_sstv::register, "sstv", serde_json::json!({ "demod": "fm" }), rate, &tuned(145.8e6, rate, 0.0, 3.0));
    assert_eq!(of_kind(&ev, "picture").first().map(|p| p["mode"].clone()), Some("Robot 36".into()), "{ev:?}");
    let e = scenes::everywhere::all().into_iter().find(|e| e.hz == 145.5e6).expect("2 m calling channel");
    let picture_s = (e.build)().0 - 8.0;
    let ev = decode(sdr_ch_tones::register, "tones", Value::Null, rate, &tuned(145.5e6, rate, picture_s + 2.0, 5.0));
    assert!(of_kind(&ev, "dtmf").iter().any(|p| p["digits"] == "4711#"), "{ev:?}");
}

#[test]
#[ignore = "slow in debug builds: a whole FT4 cycle"]
fn ft4_on_20m() {
    let ev = one_period(14.08e6, MINUTE, 16.0, 2, |clock| {
        Box::new(sdr_ch_ft8::Ft8::new(sdr_ch_ft8::Settings { mode: ft8::Mode::Ft4.into(), ..Default::default() }, 250e3, clock).unwrap())
    });
    let texts: Vec<&str> = ev.iter().filter_map(|e| e.payload["text"].as_str()).collect();
    assert!(texts.contains(&"CQ OZ1RST JO65"), "{ev:?}");
}

#[test]
#[ignore = "slow in debug builds: whole FST4-60 and FST4W-120 cycles"]
fn fst4_and_fst4w_on_136_khz() {
    for (mode, want) in [(ft8::Mode::Fst4(60), "CQ OZ1RST JO65"), (ft8::Mode::Fst4w(120), "OZ1RST JO65 30")] {
        let start = (MINUTE / 240.0).ceil() * 240.0 - 1.0;
        let ev = one_period(136e3, start, mode.period_s() + 2.0, 1, |clock| {
            Box::new(sdr_ch_ft8::Ft8::new(sdr_ch_ft8::Settings { mode: mode.into(), ..Default::default() }, 250e3, clock).unwrap())
        });
        let texts: Vec<&str> = ev.iter().filter_map(|e| e.payload["text"].as_str()).collect();
        assert!(texts.contains(&want), "{mode:?}: {ev:?}");
    }
}

#[test]
#[ignore = "slow in debug builds: a whole MSK144 period"]
fn msk144_ping_on_6m() {
    let start = (MINUTE / 30.0).ceil() * 30.0 - 1.0;
    let ev = one_period(50.38e6, start, 17.0, 1, |clock| {
        Box::new(sdr_ch_ft8::Ft8::new(sdr_ch_ft8::Settings { mode: sdr_ch_ft8::Mode::Msk144, ..Default::default() }, 250e3, clock).unwrap())
    });
    let texts: Vec<&str> = ev.iter().filter_map(|e| e.payload["text"].as_str()).collect();
    assert!(texts.contains(&"CQ OZ1RST JO65"), "{ev:?}");
}

#[test]
#[ignore = "slow in debug builds: a whole JT65 and JT9 minute"]
fn jt65_and_jt9_on_20m() {
    let start = (MINUTE / 120.0).ceil() * 120.0 - 1.0;
    for (dial, mode) in [(14.076e6, jt::Mode::Jt65A), (14.078e6, jt::Mode::Jt9)] {
        let ev = one_period(dial, start, 62.0, 1, |clock| {
            Box::new(sdr_ch_ft8::Ft8::new(sdr_ch_ft8::Settings { mode: mode.into(), ..Default::default() }, 250e3, clock).unwrap())
        });
        let texts: Vec<&str> = ev.iter().filter_map(|e| e.payload["text"].as_str()).collect();
        assert!(texts.contains(&"CQ OZ1RST JO65"), "{mode:?}: {ev:?}");
    }
}

#[test]
#[ignore = "slow in debug builds: GLONASS acquisition"]
fn glonass_satellites() {
    let ev = decode(sdr_ch_gnss::register, "gnss", serde_json::json!({ "preset": "glonass" }), 4e6, &tuned(1602e6, 4e6, 0.0, 1.0));
    let g = of_kind(&ev, "gnss").pop().cloned().unwrap_or_default();
    assert_eq!(g["clock"]["n_tracked"], 3, "{g}");
}

#[test]
#[ignore = "slow in debug builds: BeiDou acquisition"]
fn beidou_satellites() {
    let ev = decode(sdr_ch_gnss::register, "gnss", serde_json::json!({ "preset": "beidou" }), 4e6, &tuned(1561.098e6, 4e6, 0.0, 1.0));
    let g = of_kind(&ev, "gnss").pop().cloned().unwrap_or_default();
    assert_eq!(g["clock"]["n_tracked"], 3, "{g}");
}

#[test]
fn the_test_screen_is_rebuilt_on_300_mhz() {
    use sdr_dsp::tempest::{DEMO_SCREEN, Screen};
    let rate = 2_048_000.0;
    let mut s = Screen::new(DEMO_SCREEN, rate);
    for c in tuned(300.2e6, rate, 0.0, 0.6).chunks(20_000) {
        s.feed(c);
    }
    assert!(s.found(), "lock {}", s.lock());
    assert!((s.refresh_hz().unwrap() - 50.0).abs() < 0.01);
    let ((w, h, grey), _) = s.picture().expect("a picture");
    assert_eq!((*w, *h), (100, 60));
    // The top border row is white, a blanking row is dark.
    let row = |y: usize| grey[y * w..y * w + 80].iter().map(|&v| v as f32).sum::<f32>() / 80.0;
    assert!(row(0) > 150.0 && row(55) < 60.0, "{} {}", row(0), row(55));
    // Elsewhere on the dial nothing repeats.
    let mut quiet = Screen::new(DEMO_SCREEN, rate);
    quiet.feed(&tuned(310e6, rate, 0.0, 0.1));
    assert!(!quiet.found(), "lock {}", quiet.lock());
}

/// Tuned to any of its signals the demo radio stays below full scale, so the Radio tab's
/// "radio overloaded" warning never shows on the demo.
#[test]
fn never_overloaded() {
    let mut centres: Vec<f64> = signals().iter().map(|s| s.0).filter(|hz| (100e3..=6e9).contains(hz)).collect();
    centres.push(START_HZ);
    centres.sort_by(f64::total_cmp);
    centres.dedup();
    for hz in centres {
        let peak = tuned(hz, 2.048e6, 0.0, 1.0).iter().map(|z| z.re.abs().max(z.im.abs())).fold(0.0f32, f32::max);
        assert!(20.0 * peak.log10() < -1.0, "{:.4} MHz peaks at {:.1} dBFS", hz / 1e6, 20.0 * peak.log10());
    }
}
