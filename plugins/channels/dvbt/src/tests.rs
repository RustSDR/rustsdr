//! End-to-end: the synthesiser's signal through a channel (noise, frequency offset, sample-clock
//! error, a narrow receiver) into the finder and the receiver.

use crate::ofdm::{self, CodeRate, Constellation, Guard, Mode};
use crate::synth::{self, Params, Tx};
use crate::{DvbtPlugin, finder, rx};
use num_complex::Complex32;
use sdr_dsp::Resampler;
use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
use serde_json::{Value, json};
use std::f64::consts::TAU;

const ELEM: f64 = 64e6 / 7.0;

struct Noise(u64);
impl Noise {
    fn gauss(&mut self, sd: f32) -> Complex32 {
        let mut u = || {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 11) as f64 / (1u64 << 53) as f64).max(1e-12)
        };
        let (a, b) = (u(), u());
        let r = (-2.0 * a.ln()).sqrt() * sd as f64 / 2f64.sqrt();
        Complex32::new((r * (TAU * b).cos()) as f32, (r * (TAU * b).sin()) as f32)
    }
}

/// `secs` of a multiplex at the elementary rate, starting at a super-frame, from packet 0.
fn transmit(p: Params, secs: f64) -> Vec<Complex32> {
    let mut tx = Tx::new(p);
    let mut i = 0u64;
    let mut next = || {
        i += 1;
        synth::test_packet(i - 1)
    };
    let mut out = Vec::new();
    while (out.len() as f64) < secs * ELEM {
        out.extend(tx.symbol(&mut next));
    }
    out
}

/// Frequency offset, white noise at `snr_db`, then resampled to `rate`.
fn channel(x: &[Complex32], offset_hz: f64, snr_db: f64, rate: f64, seed: u64) -> Vec<Complex32> {
    let mut n = Noise(seed);
    let sd = 10f32.powf(-snr_db as f32 / 20.0);
    let y: Vec<Complex32> = x.iter().enumerate().map(|(i, &s)| s * Complex32::from_polar(1.0, (TAU * offset_hz * i as f64 / ELEM) as f32) + n.gauss(sd)).collect();
    if rate == ELEM {
        return y;
    }
    let (mut re, mut im) = (Resampler::new(ELEM, rate), Resampler::new(ELEM, rate));
    let (mut ro, mut io) = (Vec::new(), Vec::new());
    re.process(&y.iter().map(|s| s.re).collect::<Vec<_>>(), &mut ro);
    im.process(&y.iter().map(|s| s.im).collect::<Vec<_>>(), &mut io);
    ro.into_iter().zip(io).map(|(a, b)| Complex32::new(a, b)).collect()
}

fn run(settings: Value, rate: f64, iq: &[Complex32]) -> Vec<(String, Value)> {
    let mut ch = DvbtPlugin.create(settings, rate).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks(65_536) {
        ch.process(c, &mut out);
    }
    out.events.into_iter().map(|e| (e.kind, e.payload)).collect()
}

fn found(ev: &[(String, Value)]) -> &Value {
    &ev.iter().rev().find(|e| e.0 == "dvbt_channel").expect("a dvbt_channel event").1
}

#[test]
fn finder_reads_tps_through_an_rtl_sdr_view() {
    let p = Params { mode: Mode::K8, guard: Guard(3), constellation: Constellation::Qam64, rate: CodeRate::R23, cell_id: Some(0x4D2A) };
    let iq = channel(&transmit(p, 0.33), 37_400.0, 18.0, 2.4e6, 1);
    let ev = run(json!({ "freq_hz": 546e6 }), 2.4e6, &iq);
    let c = found(&ev);
    assert_eq!((c["kind"].as_str(), c["mode"].as_str(), c["guard"].as_str()), (Some("DVB-T"), Some("8k"), Some("1/4")), "{c}");
    assert_eq!((c["constellation"].as_str(), c["code_rate"].as_str(), c["channel"].as_u64()), (Some("64-QAM"), Some("2/3"), Some(30)), "{c}");
    assert_eq!(c["cell_id"], 0x4D2A, "{c}");
    assert!((c["offset_hz"].as_f64().unwrap() - 37_400.0).abs() < 50.0, "{c}");
    let snr = c["snr_db"].as_f64().unwrap();
    assert!((12.0..24.0).contains(&snr), "{c}");
}

#[test]
fn finder_2k_at_2_048_ms_and_noise_only() {
    let p = Params { mode: Mode::K2, guard: Guard(0), constellation: Constellation::Qpsk, rate: CodeRate::R12, cell_id: None };
    let iq = channel(&transmit(p, 0.32), -12_000.0, 12.0, 2.048e6, 2);
    let c = found(&run(json!({ "freq_hz": 177.5e6, "bw_hz": 8e6 }), 2.048e6, &iq)).clone();
    assert_eq!((c["kind"].as_str(), c["mode"].as_str(), c["guard"].as_str(), c["constellation"].as_str()), (Some("DVB-T"), Some("2k"), Some("1/32"), Some("QPSK")), "{c}");
    assert_eq!((c["cell_id"].is_null(), c["channel"].as_u64()), (true, Some(5)));
    let mut n = Noise(9);
    let noise: Vec<Complex32> = (0..(0.31 * 2.4e6) as usize).map(|_| n.gauss(0.1)).collect();
    assert_eq!(found(&run(Value::Null, 2.4e6, &noise))["kind"], "none");
}

#[test]
fn finder_tells_dvb_t2_by_its_p1() {
    // A T2 frame: P1, then 32K symbols with guard 1/128 (27 265 carriers), repeated.
    let mut frame = crate::p1::symbol();
    frame.extend(synth::ofdm_filler(32768, 27265, 256, 15, 5));
    let one: Vec<Complex32> = frame.iter().cycle().take((0.33 * ELEM) as usize).copied().collect();
    let iq = channel(&one, 5_000.0, 15.0, 2.4e6, 3);
    let c = found(&run(json!({ "freq_hz": 610e6 }), 2.4e6, &iq)).clone();
    assert_eq!((c["kind"].as_str(), c["mode"].as_str(), c["guard"].as_str()), (Some("DVB-T2"), Some("32k"), Some("1/128")), "{c}");
}

/// Sends the multiplex through noise and an offset and checks every packet after acquisition.
fn round_trip(p: Params, secs: f64, offset_hz: f64, clock_ppm: f64, snr_db: f64) -> usize {
    let sent = transmit(p, secs);
    let rate = ELEM * (1.0 + clock_ppm * 1e-6);
    // The receiver believes it samples at ELEM: a clock error shows as a stretched signal.
    let iq = channel(&sent, offset_hz, snr_db, rate, 4);
    let block = (crate::BLOCK_S * ELEM) as usize;
    let f = finder::analyse(&iq[..block], ELEM, 8e6);
    let mut r = rx::Rx::new(&f, ELEM).unwrap_or_else(|| panic!("no receiver from {f:?}"));
    let mut got = Vec::new();
    r.push(&iq, &mut |pk, ok| got.push((*pk, ok)));
    assert!(got.len() > 20, "{} packets, {:?}", got.len(), r.stats);
    let first = (0..20_000).find(|&i| synth::test_packet(i) == got[0].0).expect("first packet is one that was sent");
    for (n, (pk, ok)) in got.iter().enumerate() {
        assert!(*ok, "packet {n} uncorrectable");
        assert_eq!(*pk, synth::test_packet(first + n as u64), "packet {n}");
    }
    got.len()
}

#[test]
fn receiver_round_trip_2k_16qam_bit_exact() {
    let p = Params { mode: Mode::K2, guard: Guard(2), constellation: Constellation::Qam16, rate: CodeRate::R34, cell_id: Some(7) };
    // 12.3 kHz is 2.75 carriers: an integer and a fractional part.
    let n = round_trip(p, 0.5, 12_300.0, 0.0, 22.0);
    assert!(n > 1500, "{n}");
}

#[test]
fn receiver_round_trip_8k_64qam_with_clock_error() {
    let p = Params { mode: Mode::K8, guard: Guard(1), constellation: Constellation::Qam64, rate: CodeRate::R23, cell_id: None };
    let n = round_trip(p, 0.5, -3_100.0, 25.0, 28.0);
    assert!(n > 1500, "{n}");
}

#[test]
fn receiver_lists_services() {
    let p = Params { mode: Mode::K2, guard: Guard(3), constellation: Constellation::Qpsk, rate: CodeRate::R12, cell_id: None };
    let iq = channel(&transmit(p, 0.45), 1_000.0, 20.0, ELEM, 6);
    let ev = run(json!({ "freq_hz": 474e6 }), ELEM, &iq);
    let svc = &ev.iter().rev().find(|e| e.0 == "dvbt_services").expect("a service list").1["services"];
    let names: Vec<&str> = svc.as_array().unwrap().iter().filter_map(|s| s["name"].as_str()).collect();
    assert_eq!(names, ["RustSDR One", "RustSDR Radio"], "{svc}");
    assert_eq!(svc[0]["streams"][0]["codec"], "H.264");
    let st = &ev.iter().rev().find(|e| e.0 == "dvbt_status").unwrap().1;
    assert_eq!(st["full"], true);
}

/// A single-frequency network: the same multiplex from two transmitters, the second 16.4 µs later
/// and 6 dB weaker, shows as two paths that far apart in the `dvbt_sfn` event.
#[test]
fn two_transmitters_show_as_two_paths() {
    let p = Params { mode: Mode::K2, guard: Guard(3), constellation: Constellation::Qpsk, rate: CodeRate::R12, cell_id: Some(0x1234) };
    let x = transmit(p, 0.45);
    let d = 150; // samples at the elementary rate
    let sfn: Vec<Complex32> = (0..x.len()).map(|i| x[i] + if i >= d { x[i - d] * 0.5 } else { Complex32::default() }).collect();
    let iq = channel(&sfn, 2_000.0, 25.0, ELEM, 7);
    let ev = run(json!({ "freq_hz": 474e6 }), ELEM, &iq);
    let e = &ev.iter().find(|e| e.0 == "dvbt_sfn").expect("a dvbt_sfn event").1;
    let paths = e["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2, "{e}");
    assert_eq!(paths[0]["delay_us"], 0.0);
    assert!((paths[1]["delay_us"].as_f64().unwrap() - d as f64 / ELEM * 1e6).abs() < 0.1, "{e}");
    assert!((paths[1]["level_db"].as_f64().unwrap() + 6.0).abs() < 1.5, "{e}");
    assert_eq!((e["channel"].as_u64(), e["cell_id"].as_u64()), (Some(21), Some(0x1234)), "{e}");
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&DvbtPlugin);
    assert!(crate::full_capable(10e6, 8e6) && !crate::full_capable(3.2e6, 8e6));
    assert_eq!(ofdm::channel_hz(48).map(|c| c.0), Some(690e6));
    assert_eq!(crate::best_rate(&[2e6, 4e6, 8e6, 10e6, 20e6], 8e6), Some(10e6));
    assert_eq!(crate::best_rate(&[1.024e6, 2.048e6, 2.4e6, 3.2e6], 8e6), Some(2.4e6));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn records_the_selected_service() {
    let p = Params { mode: Mode::K2, guard: Guard(3), constellation: Constellation::Qpsk, rate: CodeRate::R12, cell_id: None };
    let iq = channel(&transmit(p, 0.45), 0.0, 25.0, ELEM, 8);
    let path = std::env::temp_dir().join(format!("rustsdr-dvbt-{}.ts", std::process::id()));
    let ev = run(json!({ "freq_hz": 474e6, "service": 0x0102, "record": path.to_string_lossy() }), ELEM, &iq);
    let st = &ev.iter().rev().find(|e| e.0 == "dvbt_status").unwrap().1;
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(data.len() > 10 * 188 && data.len().is_multiple_of(188), "{} bytes, {st}", data.len());
    // Only the radio service: its PMT (0x202), the SDT and a PAT listing only it; no video of service 1.
    let pids: std::collections::BTreeSet<u16> = data.chunks(188).map(crate::ts::pid).collect();
    assert!(pids.iter().all(|p| [0, 0x11, 0x202, 0x301, 0x302].contains(p)), "{pids:?}");
    let mut d = crate::ts::Demux::default();
    data.chunks(188).for_each(|c| d.push(c));
    // (The SDT still names both services; the PAT, which players follow, lists one.)
    assert_eq!(d.services.values().filter(|s| s.pmt_pid != 0).map(|s| s.id).collect::<Vec<_>>(), [0x0102]);
}

/// The constellation probe: the equalised 16-QAM cells while it is on (four levels on each
/// axis), nothing while it is off.
#[test]
fn cell_probe_shows_the_constellation_only_when_on() {
    let p = Params { mode: Mode::K2, guard: Guard(2), constellation: Constellation::Qam16, rate: CodeRate::R12, cell_id: None };
    let iq = channel(&transmit(p, 0.45), 1_000.0, 25.0, ELEM, 8);
    let probes = |ev: Vec<(String, Value)>| ev.into_iter().filter(|e| e.0 == "decoder_probe").map(|e| e.1).collect::<Vec<_>>();
    assert!(probes(run(json!({ "freq_hz": 474e6 }), ELEM, &iq)).is_empty());
    let on = probes(run(json!({ "freq_hz": 474e6, "probes": true }), ELEM, &iq));
    let last = on.last().expect("a constellation");
    assert_eq!((last["block"].as_str(), last["probe"].as_str()), (Some("cells"), Some("constellation")));
    let pts: Vec<(f64, f64)> = last["points"].as_array().unwrap().iter().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap())).collect();
    assert_eq!(pts.len(), 512);
    // Each axis has four levels: the points sit near ±1 and ±3 (whose mean size is 2).
    let scale = 2.0 * pts.len() as f64 / pts.iter().map(|p| p.0.abs()).sum::<f64>();
    let near = pts.iter().filter(|p| [-3.0, -1.0, 1.0, 3.0].iter().any(|l| (p.0 * scale - l).abs() < 0.5)).count();
    assert!(near > 480, "{near} of 512 near a level");
}
