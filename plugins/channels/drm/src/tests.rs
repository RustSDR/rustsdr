use super::*;
use crate::fec::{self, Qam};
use crate::frame::{self, Codec, Fac, Service, Station};
use crate::modes::{Grid, Mode};
use num_complex::Complex32;

/// A small xorshift PRNG for test noise.
struct Rng(u32);
impl Rng {
    fn next_f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 - 0.5
    }
}

fn demo_station() -> Station {
    Station {
        label: String::new(),
        language: "en".into(),
        country: "DK".into(),
        services: vec![Service {
            id: 0x1A01,
            label: "RustSDR DRM".into(),
            audio: true,
            codec: Codec::HeAac,
            dac_rate: 24_000,
            sbr: true,
            stereo: false,
            stream_bytes: 0,
        }],
    }
}

/// A demo audio super frame (5 AAC access units). The bytes are placeholders: faad2 has no encoder
/// in the tree, so the synthetic audio decodes as concealed silence; the framing round-trips.
fn demo_super_frame() -> Vec<u8> {
    let aus: Vec<Vec<u8>> = (0..5).map(|k| vec![0x21, k as u8, 0xAB, 0xCD, 0xEF, 0x10, 0x20]).collect();
    frame::super_frame(&aus)
}

#[test]
fn fac_crc8_round_trip() {
    let fac = Fac {
        frame_index: 2,
        so: 3,
        interleaver_long: true,
        msc_qam: Qam::Q16,
        sdc_qam: Qam::Q4,
        service_ids: vec![0x1A01, 0x1A02],
    };
    let bits = fac.to_bits();
    let got = Fac::parse(&bits).expect("FAC parses");
    assert_eq!(got, fac);
    // A single flipped bit must fail the CRC-8.
    let mut bad = bits.clone();
    bad[5] ^= 1;
    assert!(Fac::parse(&bad).is_none(), "corrupt FAC rejected");
}

#[test]
fn sdc_crc16_round_trip() {
    let st = demo_station();
    let bits = frame::sdc_to_bits(&st);
    let got = frame::sdc_parse(&bits).expect("SDC parses");
    assert_eq!(got.services[0].label, "RustSDR DRM");
    assert_eq!(got.services[0].codec, Codec::HeAac);
    assert_eq!(got.country, "DK");
    // A flipped payload bit must fail the CRC-16.
    let mut bad = bits.clone();
    bad[10] ^= 1;
    assert!(frame::sdc_parse(&bad).is_none(), "corrupt SDC rejected");
}

#[test]
fn super_frame_round_trip() {
    let aus: Vec<Vec<u8>> = vec![vec![1, 2, 3], vec![4, 5], vec![6, 7, 8, 9]];
    let sf = frame::super_frame(&aus);
    assert_eq!(frame::super_frame_aus(&sf), Some(aus));
    assert!(frame::super_frame_aus(&[]).is_none());
}

#[test]
fn viterbi_decodes_coded_block() {
    let mut rng = Rng(0x1234_5678);
    let info: Vec<u8> = (0..300).map(|_| (rng.next_f() > 0.0) as u8).collect();
    for keep in [2usize, 3, 4, 6] {
        let coded = fec::encode(&info, keep);
        // Soft bits with noise (positive = bit 0); high SNR, so the BER goes to zero.
        let soft: Vec<f32> = coded.iter().map(|&b| (if b == 0 { 1.0 } else { -1.0 }) + 0.25 * rng.next_f()).collect();
        let dec = fec::viterbi(&soft, keep, info.len());
        assert_eq!(dec, info, "keep={keep}");
    }
}

#[test]
fn qam_demap_recovers_bits() {
    for q in [Qam::Q4, Qam::Q16, Qam::Q64] {
        let mut rng = Rng(42);
        for _ in 0..200 {
            let bits: Vec<u8> = (0..q.bits()).map(|_| (rng.next_f() > 0.0) as u8).collect();
            let cell = fec::map(&bits, q);
            let mut soft = Vec::new();
            fec::demap(cell, q, 1.0, &mut soft);
            let hard: Vec<u8> = soft.iter().map(|&s| (s < 0.0) as u8).collect();
            assert_eq!(hard, bits, "{q:?}");
        }
    }
}

#[test]
fn grid_partitions_all_carriers() {
    for mode in Mode::ALL {
        let grid = Grid::new(mode);
        // Every active carrier is a pilot, FAC, SDC or MSC cell in every symbol.
        for s in 0..mode.symbols_per_frame() {
            for i in 0..grid.carriers.len() {
                let _ = grid.cell(s, i, true);
            }
        }
    }
}

/// OFDM sync + full FAC→SDC→MSC recovery on a clean synthetic mode-B super frame.
#[test]
fn ofdm_sync_mode_b() {
    let station = demo_station();
    let streams = vec![demo_super_frame()];
    let iq = synth(Mode::B, &station, &streams, 4);
    let mut d = ofdm::Demod::default();
    let mut got = None;
    for ch in iq.chunks(4096) {
        d.push(ch);
        if let Some(dec) = d.decoded.take() {
            got = Some(dec);
        }
    }
    assert_eq!(d.mode(), Some(Mode::B), "mode B detected");
    let dec = got.expect("recovered a super frame");
    assert_eq!(dec.station.services[0].label, "RustSDR DRM");
    assert_eq!(dec.station.country, "DK");
    assert_eq!(dec.streams[0], streams[0], "MSC stream recovered");
    assert!(dec.mer_db > 15.0, "clean MER, got {}", dec.mer_db);
}

/// Every robustness mode round-trips through the synth and receiver.
#[test]
fn ofdm_all_modes() {
    for mode in Mode::ALL {
        let station = demo_station();
        let streams = vec![demo_super_frame()];
        let iq = synth(mode, &station, &streams, 4);
        let mut d = ofdm::Demod::default();
        let mut got = None;
        for ch in iq.chunks(4096) {
            d.push(ch);
            if let Some(dec) = d.decoded.take() {
                got = Some(dec);
            }
        }
        let dec = got.unwrap_or_else(|| panic!("{mode:?}: no super frame"));
        assert_eq!(dec.station.services[0].label, "RustSDR DRM", "{mode:?}");
    }
}

/// Sync survives a small frequency offset and additive noise (the demo/HF path).
#[test]
fn ofdm_with_offset_and_noise() {
    let station = demo_station();
    let streams = vec![demo_super_frame()];
    let clean = synth(Mode::B, &station, &streams, 5);
    let mut rng = Rng(0xBEEF);
    let foff = 7.0; // Hz, within half a carrier spacing
    let iq: Vec<Complex32> = clean
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let rot = Complex32::from_polar(1.0, (std::f64::consts::TAU * foff * n as f64 / modes::RATE) as f32);
            s * rot + Complex32::new(0.02 * rng.next_f(), 0.02 * rng.next_f())
        })
        .collect();
    let mut d = ofdm::Demod::default();
    let mut got = None;
    for ch in iq.chunks(2048) {
        d.push(ch);
        if let Some(dec) = d.decoded.take() {
            got = Some(dec);
        }
    }
    let dec = got.expect("recovered despite offset + noise");
    assert_eq!(dec.station.services[0].label, "RustSDR DRM");
}

/// xHE-AAC is detected from the SDC and reported, not decoded as noise.
#[test]
fn xhe_aac_detected_not_decoded() {
    let mut station = demo_station();
    station.services[0].codec = Codec::XHeAac;
    let bits = frame::sdc_to_bits(&station);
    let got = frame::sdc_parse(&bits).unwrap();
    assert_eq!(got.services[0].codec, Codec::XHeAac);
}

/// The whole plugin, fed IQ at a non-12 kHz rate (as the host hands it): it resamples, decodes and
/// emits a `drm_station` event. Mirrors the demo path (decimated HF IQ → internal resample).
#[test]
fn plugin_decodes_resampled() {
    use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
    let station = demo_station();
    let streams = vec![demo_super_frame()];
    let iq12 = synth(Mode::B, &station, &streams, 6);
    // Upsample 12 kHz → 12.5 kHz, the rate the host delivers after decimating 250 kS/s by 20.
    let (re, im): (Vec<f32>, Vec<f32>) = iq12.iter().map(|c| (c.re, c.im)).unzip();
    let mut rr = sdr_dsp::Resampler::new(12_000.0, 12_500.0);
    let mut ri = sdr_dsp::Resampler::new(12_000.0, 12_500.0);
    let (mut ro, mut io) = (Vec::new(), Vec::new());
    rr.process(&re, &mut ro);
    ri.process(&im, &mut io);
    let iq: Vec<Complex32> = ro.iter().zip(&io).map(|(&a, &b)| Complex32::new(a, b)).collect();

    let mut ch = DrmPlugin.create(serde_json::Value::Null, 12_500.0).unwrap();
    let mut found = false;
    for c in iq.chunks(2048) {
        let mut out = ChannelOutput::default();
        ch.process(c, &mut out);
        if out.events.iter().any(|e| e.kind == "drm_station" && e.payload["services"][0]["label"] == "RustSDR DRM") {
            found = true;
        }
    }
    assert!(found, "plugin emitted a drm_station for the demo station");
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&DrmPlugin);
}
