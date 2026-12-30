//! End-to-end: the transmitters' signals through a channel (frequency offset, noise) into the
//! plugin, and straight into the DVB-S2 receiver for normal frames.

use crate::pl::Pls;
use crate::{DatvPlugin, pl, s2, synth};
use num_complex::Complex32;
use sdr_ch_dvbt::ofdm::CodeRate;
use sdr_ch_dvbt::synth::test_packet;
use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
use serde_json::{Value, json};
use std::f64::consts::TAU;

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

/// Offset by `offset` (fraction of the sample rate) and noise for `esn0_db` at `sps`.
fn channel(x: &[Complex32], sps: usize, offset: f64, esn0_db: f64, seed: u64) -> Vec<Complex32> {
    let p = x.iter().map(|s| s.norm_sqr()).sum::<f32>() / x.len() as f32;
    let sd = (p * sps as f32 / 10f32.powf(esn0_db as f32 / 10.0)).sqrt();
    let mut n = Noise(seed);
    x.iter().enumerate().map(|(i, &s)| s * Complex32::from_polar(1.0, (TAU * offset * i as f64) as f32 + 0.6) + n.gauss(sd)).collect()
}

/// The plugin on `iq` in blocks of 8192: its events.
fn run(settings: Value, rate: f64, iq: &[Complex32]) -> Vec<(String, Value)> {
    let mut ch = DatvPlugin.create(settings, rate).unwrap();
    let mut out = ChannelOutput::default();
    for b in iq.chunks(8192) {
        ch.process(b, &mut out);
    }
    out.events.into_iter().map(|e| (e.kind, e.payload)).collect()
}

fn last(ev: &[(String, Value)], kind: &str) -> Value {
    ev.iter().rev().find(|e| e.0 == kind).map(|e| e.1.clone()).unwrap_or_default()
}

fn names(ev: &[(String, Value)]) -> Vec<String> {
    last(ev, "datv_services")["services"].as_array().into_iter().flatten().filter_map(|s| s["name"].as_str().map(String::from)).collect()
}

#[test]
fn plugin_contract() {
    sdr_plugin_api::test_rx_channel(&DatvPlugin);
}

#[test]
fn dvbs_round_trip_finds_rate_phase_and_services() {
    // 250k symbols/s at 1 MS/s, 3/4, 2.5 kHz off, Es/N0 10 dB.
    let sym = synth::dvbs(CodeRate::R34, 90_000);
    let iq = channel(&synth::shape(&sym, 4, false), 4, 0.0025, 10.0, 1);
    let ev = run(json!({ "symbol_rate": 250_000.0 }), 1e6, &iq);
    let st = last(&ev, "datv_status");
    assert_eq!((st["standard"].as_str(), st["modulation"].as_str()), (Some("DVB-S"), Some("QPSK 3/4")), "{st}");
    assert!(st["packets"].as_u64().unwrap() > 30 && st["errors"].as_u64().unwrap() < 3, "{st}");
    assert!((st["offset_hz"].as_f64().unwrap() - 2500.0).abs() < 300.0, "{st}");
    assert_eq!(names(&ev), ["RustSDR One", "RustSDR Radio"]);
}

#[test]
fn dvbs_every_rate_at_symbol_level() {
    for rate in crate::dvbs::RATES {
        let sym = synth::dvbs(rate, 60_000);
        // A quarter turn: the receiver must find the phase too.
        let sym: Vec<Complex32> = sym.iter().map(|s| s * Complex32::new(0.0, 1.0)).collect();
        let mut rx = crate::dvbs::Rx::new(1e5, None);
        let mut got = Vec::new();
        rx.push(&sym, &mut |p, ok| got.push((*p, ok)));
        assert_eq!(rx.code_rate(), Some(rate.name()));
        assert!(got.len() > 12, "{rate:?}: {}", got.len());
        let first = (0..2000).find(|&i| test_packet(i) == got[0].0).expect("a sent packet");
        assert!(got.iter().enumerate().all(|(n, (p, ok))| *ok && *p == test_packet(first + n as u64)), "{rate:?}");
    }
}

/// The plugin on a DVB-S2 signal: (status, services, packets in order).
fn s2_round_trip(pls: Pls, frames: usize, esn0_db: f64) -> (Value, Vec<String>) {
    let sym = synth::dvbs2(pls, frames);
    let iq = channel(&synth::shape(&sym, 4, false), 4, 0.002, esn0_db, 7);
    let ev = run(json!({ "symbol_rate": 500_000.0 }), 2e6, &iq);
    (last(&ev, "datv_status"), names(&ev))
}

#[test]
fn dvbs2_short_qpsk_round_trip() {
    let (st, names) = s2_round_trip(Pls { modcod: 6, short: true, pilots: false }, 24, 6.0);
    assert_eq!((st["standard"].as_str(), st["modulation"].as_str(), st["frame"].as_str()), (Some("DVB-S2"), Some("QPSK 2/3"), Some("short")), "{st}");
    assert!(st["packets"].as_u64().unwrap() > 60 && st["errors"] == 0 && st["bad_frames"] == 0, "{st}");
    assert!(st["mer_db"].as_f64().unwrap() > 4.0, "{st}");
    assert_eq!(names, ["RustSDR One", "RustSDR Radio"]);
}

#[test]
fn dvbs2_short_8psk_with_pilots_round_trip() {
    let (st, names) = s2_round_trip(Pls { modcod: 13, short: true, pilots: true }, 30, 11.0);
    assert_eq!((st["modulation"].as_str(), st["frame"].as_str()), (Some("8PSK 2/3"), Some("short, pilots")), "{st}");
    assert!(st["packets"].as_u64().unwrap() > 60 && st["errors"] == 0 && st["bad_frames"] == 0, "{st}");
    assert_eq!(names, ["RustSDR One", "RustSDR Radio"]);
}

#[test]
fn dvbs2_normal_frames_bit_exact() {
    // Symbol level, a turned phase and a slow drift: QPSK 9/10 and 8PSK 3/5 (its reversed columns).
    for pls in [Pls { modcod: 11, short: false, pilots: true }, Pls { modcod: 12, short: false, pilots: false }] {
        let sym = synth::dvbs2(pls, 4);
        let mut n = Noise(3);
        let sym: Vec<Complex32> = sym.iter().enumerate().map(|(i, s)| s * Complex32::from_polar(1.0, 2.0 + 2e-4 * i as f32) + n.gauss(0.1)).collect();
        let mut rx = s2::Rx::default();
        let mut got = Vec::new();
        rx.push(&sym, &mut |p, ok| got.push((*p, ok)));
        assert_eq!((rx.stats.pls, rx.stats.bad_frames), (Some(pls), 0), "{:?}", rx.stats);
        assert!(got.len() > 40, "{pls:?}: {}", got.len());
        let first = (0..2000).find(|&i| test_packet(i) == got[0].0).expect("a sent packet");
        assert!(got.iter().enumerate().all(|(k, (p, ok))| *ok && *p == test_packet(first + k as u64)), "{pls:?}");
    }
}

#[test]
fn noise_alone_or_too_much_noise_gives_nothing() {
    let mut n = Noise(9);
    let iq: Vec<Complex32> = (0..400_000).map(|_| n.gauss(1.0)).collect();
    let ev = run(Value::Null, 1e6, &iq);
    let st = last(&ev, "datv_status");
    assert_eq!((st["locked"].as_bool(), st["packets"].as_u64()), (Some(false), Some(0)), "{st}");
    assert!(names(&ev).is_empty());
    // QPSK 2/3 at −2 dB: headers are found, but LDPC cannot correct the frames.
    let (st, names) = s2_round_trip(Pls { modcod: 6, short: true, pilots: false }, 16, -2.0);
    assert!(st["packets"].as_u64().unwrap_or(0) == 0 && names.is_empty(), "{st}");
}

#[test]
fn demo_beacon_decodes() {
    let (rate, x) = synth::demo_beacon();
    let iq: Vec<Complex32> = x.iter().cycle().take(3 * x.len()).copied().collect();
    let ev = run(json!({ "symbol_rate": 1_500_000.0 }), rate, &iq);
    let st = last(&ev, "datv_status");
    assert_eq!(st["modulation"].as_str(), Some("QPSK 4/5"), "{st}");
    assert_eq!(names(&ev), ["RustSDR One", "RustSDR Radio"]);
}


#[test]
fn dvbs2_apsk_round_trip_with_noise() {
    // 16APSK 3/4 and 32APSK 4/5, short frames with pilots, through the whole receiver.
    for (pls, esn0, name) in [(Pls { modcod: 19, short: true, pilots: true }, 14.0, "16APSK 3/4"), (Pls { modcod: 25, short: true, pilots: true }, 18.0, "32APSK 4/5")] {
        let (st, names) = s2_round_trip(pls, 40, esn0);
        assert_eq!(st["modulation"].as_str(), Some(name), "{st}");
        assert!(st["packets"].as_u64().unwrap() > 60 && st["errors"] == 0 && st["bad_frames"] == 0, "{st}");
        assert_eq!(names, ["RustSDR One", "RustSDR Radio"]);
    }
}

#[test]
fn dvbs2_apsk_normal_frames_with_other_ring_scale() {
    // Symbol level, normal frames, the data scaled 0.8 against the header (a transmitter that
    // puts the outer ring at 1): the receiver measures the rings itself.
    for pls in [Pls { modcod: 22, short: false, pilots: true }, Pls { modcod: 26, short: false, pilots: false }] {
        let sym = synth::dvbs2(pls, 6);
        let len = pls.symbols().unwrap();
        let mut n = Noise(5);
        let sym: Vec<Complex32> = sym.iter().enumerate().map(|(i, s)| {
            let k = i % len;
            let s = if k >= pl::SLOT && !pl::is_pilot(pls, k - pl::SLOT) { s * 0.8 } else { *s };
            s * Complex32::from_polar(1.0, 1.0 + 1e-4 * i as f32) + n.gauss(0.03)
        }).collect();
        let mut rx = s2::Rx::default();
        let mut got = Vec::new();
        rx.push(&sym, &mut |p, ok| got.push((*p, ok)));
        assert_eq!((rx.stats.pls, rx.stats.bad_frames), (Some(pls), 0), "{:?}", rx.stats);
        assert!(got.len() > 40, "{pls:?}: {}", got.len());
        let first = (0..2000).find(|&i| test_packet(i) == got[0].0).expect("a sent packet");
        assert!(got.iter().enumerate().all(|(k, (p, ok))| *ok && *p == test_packet(first + k as u64)), "{pls:?}");
    }
}

#[test]
fn dvbs2_two_streams_one_of_them_gse() {
    // ISI 5: the test transport stream; ISI 9: GSE carrying IPv4 PDUs, in turn, QPSK 2/3 short.
    let pls = Pls { modcod: 6, short: true, pilots: false };
    let mut tx = s2::Tx::new(pls);
    let len = tx.kbch() / 8;
    let mut framer = crate::bb::Framer::default();
    let mut next = synth::packets();
    let pdu = |n: u8| crate::gse::Pdu { protocol: 0x0800, label: vec![0xA, 0xB, 0xC], data: [vec![0x45, 0, 0, 0, 0, 0, 0, 0, 0, 17, 0, 0, 10, 1, 1, n, 224, 0, 0, 9], vec![n; 200]].concat() };
    let mut sym = Vec::new();
    for n in 0..24u8 {
        let mut f = framer.frame(len * 8, &mut next);
        f[0] &= !0x20;
        f[1] = 5;
        f[9] = crate::bb::crc8(&f[..9]);
        sym.extend(tx.encode(f));
        let data = crate::gse::encapsulate(&pdu(n), 0, 4096).concat();
        let mut f = crate::bb::header([0x40, 9], 0, (data.len() * 8) as u16, 0, 0);
        f.extend(data);
        f.resize(len, 0);
        sym.extend(tx.encode(f));
    }
    let iq = channel(&synth::shape(&sym, 4, false), 4, 0.002, 8.0, 3);
    let ev = run(json!({ "symbol_rate": 500_000.0, "isi": 9 }), 2e6, &iq);
    let st = last(&ev, "datv_status");
    assert_eq!((st["isi"].as_u64(), st["stream"].as_str(), &st["isis"]), (Some(9), Some("GSE"), &json!([5, 9])), "{st}");
    let gse: Vec<&Value> = ev.iter().filter(|e| e.0 == "datv_gse").map(|e| &e.1).collect();
    assert!(gse.len() > 10, "{}", gse.len());
    let g = gse.last().unwrap();
    assert_eq!((g["protocol"].as_str(), g["label"].as_str(), g["length"].as_u64(), g["dst"].as_str(), g["isi"].as_u64()), (Some("IPv4"), Some("0a0b0c"), Some(220), Some("224.0.0.9"), Some(9)), "{g}");
    assert!(g["src"].as_str().unwrap().starts_with("10.1.1."));
    // Only the GSE stream is followed: no transport stream packets, no services.
    assert!(names(&ev).is_empty());
}
