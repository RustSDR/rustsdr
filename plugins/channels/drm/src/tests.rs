use super::*;
use crate::fec::{self, Level, Punct, Qam, Rate};
use crate::frame::{self, Codec, Fac, FacService, Sdc, Service, Station};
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
    fn bits(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next_f() > 0.0) as u8).collect()
    }
}

fn demo_station() -> Station {
    Station {
        language: "eng".into(),
        country: "DK".into(),
        services: vec![Service {
            id: 0x1A01,
            label: "RustSDR DRM".into(),
            audio: true,
            codec: Codec::HeAac,
            dac_rate: 24_000,
            sbr: true,
            stereo: false,
            ps: false,
            text: false,
            stream: 0,
        }],
        ..Default::default()
    }
}

/// A demo audio super frame (5 AAC access units). The bytes are placeholders: faad2 has no encoder
/// in the tree, so the synthetic audio decodes as concealed silence; the framing round-trips.
fn demo_super_frame() -> Vec<u8> {
    let aus: Vec<Vec<u8>> = (0..5).map(|k| vec![0x21, k as u8, 0xAB, 0xCD, 0xEF, 0x10, 0x20]).collect();
    frame::super_frame(&aus)
}

fn run(iq: &[Complex32], chunk: usize) -> (ofdm::Demod, Option<ofdm::Decoded>) {
    let mut d = ofdm::Demod::default();
    let mut got = None;
    for ch in iq.chunks(chunk) {
        d.push(ch);
        if let Some(dec) = d.decoded.pop() {
            got = Some(dec);
        }
    }
    (d, got)
}

#[test]
fn fac_crc8_round_trip() {
    let fac = Fac {
        identity: 2,
        so: 3,
        short_interleave: false,
        msc_mode: 0,
        sdc_mode: 1,
        services_code: 4,
        service: FacService { id: 0xE1C234, short_id: 1, data: false, language: 5 },
    };
    let bits = fac.to_bits();
    assert_eq!(bits.len(), frame::FAC_BITS);
    assert_eq!(Fac::parse(&bits), Some(fac));
    assert_eq!(fac.services(), 1);
    // A single flipped bit must fail the CRC-8.
    let mut bad = bits.clone();
    bad[5] ^= 1;
    assert!(Fac::parse(&bad).is_none(), "corrupt FAC rejected");
}

#[test]
fn sdc_crc16_round_trip() {
    let mut st = demo_station();
    st.mux.streams = vec![(0, 46)];
    st.mux.prot_b = 1;
    let bits = frame::sdc_bits(&st, 76, 700);
    let mut sdc = Sdc::default();
    assert!(sdc.merge(&bits, 76));
    let fac = [Some(FacService { id: 0x1A01, short_id: 0, data: false, language: 0 }), None, None, None];
    let got = sdc.station(&fac, 1);
    assert_eq!(got.services[0].label, "RustSDR DRM");
    assert_eq!(got.services[0].codec, Codec::HeAac);
    assert_eq!(got.services[0].dac_rate, 24_000);
    assert_eq!((got.language.as_str(), got.country.as_str()), ("eng", "DK"));
    assert_eq!(got.mux, st.mux);
    // A flipped payload bit must fail the CRC-16.
    let mut bad = bits.clone();
    bad[10] ^= 1;
    assert!(!Sdc::default().merge(&bad, 76), "corrupt SDC rejected");
}

#[test]
fn super_frame_round_trip() {
    for n in [5, 10] {
        let aus: Vec<Vec<u8>> = (0..n).map(|k| vec![k as u8; 3 + k]).collect();
        let sf = frame::super_frame(&aus);
        let got = frame::super_frame_aus(&sf, n, 0).expect("parses");
        let want: Vec<Vec<u8>> = aus.iter().map(|a| [&[0u8][..], a].concat()).collect();
        assert_eq!(got, want);
    }
    assert!(frame::super_frame_aus(&[1, 2], 5, 0).is_none());
}

#[test]
fn viterbi_decodes_punctured_blocks() {
    let mut rng = Rng(0x1234_5678);
    use Rate::*;
    for (p, n) in [
        (Punct::eep(R3_5, 72, None), 72),
        (Punct::eep(R1_2, 300, Some(0)), 300),
        (Punct::eep(R4_7, 400, Some(5)), 400),
        (Punct { hi: R1_3, n_hi: 120, lo: R7_8, n_lo: 350, tail: Some(11) }, 470),
        (Punct::eep(R8_9, 512, Some(9)), 512),
    ] {
        let info = rng.bits(n);
        let coded = fec::encode(&info, &p);
        assert_eq!(coded.len(), p.coded_len());
        let soft: Vec<f32> = coded.iter().map(|&b| (if b == 0 { 1.0 } else { -1.0 }) + 0.5 * rng.next_f()).collect();
        assert_eq!(fec::viterbi(&soft, &p).as_deref(), Some(&info[..]), "{p:?}");
    }
}

/// FAC: 72 bits at rate 3/5 fill exactly the 65 FAC cells of every mode.
#[test]
fn fac_fills_its_cells() {
    for mode in Mode::ALL {
        let grid = Grid::new(mode, 3).unwrap();
        assert_eq!(2 * grid.fac.len(), Punct::eep(Rate::R3_5, frame::FAC_BITS, None).coded_len(), "{mode:?}");
    }
}

/// The cell map matches the standard's MSC capacities (Tables 41–45), SDC cell counts and SDC
/// lengths (Table 21).
#[test]
fn grid_matches_capacity_tables() {
    const SDC_CELLS: [[usize; 6]; 4] =
        [[167, 190, 359, 405, 754, 846], [130, 150, 282, 322, 588, 662], [0, 0, 0, 288, 0, 607], [0, 0, 0, 152, 0, 332]];
    for mode in Mode::ALL {
        for so in 0..6 {
            let Some(grid) = Grid::new(mode, so) else { continue };
            assert_eq!(grid.sdc.len(), SDC_CELLS[mode.index()][so as usize], "{mode:?} SO{so} SDC cells");
            let (nsfa, nmux) = modes::msc_capacity(mode, so).unwrap();
            let cells: usize = grid.msc.iter().map(Vec::len).sum();
            assert_eq!(cells, nsfa, "{mode:?} SO{so}");
            assert!(3 * nmux <= nsfa);
            for sdc_mode in 0..2 {
                let len = modes::sdc_data_bytes(mode, so, sdc_mode).unwrap();
                let avail = 2 * grid.sdc.len() - 12;
                let info = if sdc_mode == 1 { avail / 2 } else { avail / 3 * 3 };
                assert!(4 + 8 * len + 16 <= info, "{mode:?} SO{so} SDC{sdc_mode}");
                assert!(4 + 8 * (len + 1) + 16 > info, "{mode:?} SO{so} SDC{sdc_mode}: table length is the largest that fits");
            }
        }
    }
}

/// 64-QAM with unequal protection through multilevel coding, with noise.
#[test]
fn mlc_round_trip() {
    let mut rng = Rng(42);
    let mux = frame::Mux { prot_a: 0, prot_b: 1, streams: vec![(40, 200)] };
    let (levels, n) = ofdm::test_layouts(Mode::B, &mux);
    assert_eq!(levels.len(), 3);
    for l in &levels {
        assert_eq!(fec::encode(&vec![0; l.punct.info_len()], &l.punct).len(), 2 * n);
    }
    let info: Vec<Vec<u8>> = levels.iter().map(|l| rng.bits(l.punct.info_len())).collect();
    let cells: Vec<Complex32> = fec::mlc_encode(Qam::Q64, &levels, &info)
        .iter()
        .map(|c| c + Complex32::new(0.05 * rng.next_f(), 0.05 * rng.next_f()))
        .collect();
    let got = fec::mlc_decode(Qam::Q64, &levels, &cells, &vec![1.0; n], true, 4).unwrap();
    assert_eq!(got, info);
    // 16-QAM SDC levels.
    let levels = [Level::eep(Rate::R1_3, 100, Some(2), 13), Level::eep(Rate::R2_3, 200, Some(2), 21)];
    let info: Vec<Vec<u8>> = levels.iter().map(|l| rng.bits(l.punct.info_len())).collect();
    let cells = fec::mlc_encode(Qam::Q16, &levels, &info);
    assert_eq!(fec::mlc_decode(Qam::Q16, &levels, &cells, &vec![1.0; cells.len()], false, 0).unwrap(), info);
}

#[test]
fn interleaver_is_a_permutation() {
    for (n, t0) in [(130, 21), (1000, 13), (2337, 5)] {
        let mut p = fec::permutation(n, t0);
        p.sort_unstable();
        assert!(p.iter().enumerate().all(|(i, &v)| i == v), "{n} {t0}");
    }
    let x: Vec<f32> = (0..100).map(|i| i as f32).collect();
    assert_eq!(fec::deinterleave(&fec::interleave(&x, 13), 13), x);
}

/// OFDM sync + full FAC→SDC→MSC recovery on a clean synthetic mode-B super frame.
#[test]
fn ofdm_sync_mode_b() {
    let station = demo_station();
    let streams = vec![demo_super_frame()];
    let (d, got) = run(&synth(Mode::B, &station, &streams, 4), 4096);
    assert_eq!(d.mode(), Some(Mode::B), "mode B detected");
    let dec = got.expect("recovered a super frame");
    assert_eq!(dec.station.services[0].label, "RustSDR DRM");
    assert_eq!(dec.station.services[0].id, 0x1A01);
    assert_eq!(dec.station.country, "DK");
    assert_eq!(dec.frames.len(), 3);
    assert_eq!(dec.frames[0][0], streams[0], "MSC stream recovered");
    assert!(dec.mer_db > 15.0, "clean MER, got {}", dec.mer_db);
}

/// Every robustness mode round-trips through the synth and receiver.
#[test]
fn ofdm_all_modes() {
    for mode in Mode::ALL {
        let streams = vec![demo_super_frame()];
        let (_, got) = run(&synth(mode, &demo_station(), &streams, 4), 4096);
        let dec = got.unwrap_or_else(|| panic!("{mode:?}: no super frame"));
        assert_eq!(dec.station.services[0].label, "RustSDR DRM", "{mode:?}");
        assert_eq!(dec.frames[2][0], streams[0], "{mode:?}");
    }
}

/// Sync survives a frequency offset of a few carriers plus a fraction, and noise (the HF path).
#[test]
fn ofdm_with_offset_and_noise() {
    let streams = vec![demo_super_frame()];
    let clean = synth(Mode::B, &demo_station(), &streams, 5);
    let rms = (clean.iter().map(|c| c.norm_sqr()).sum::<f32>() / clean.len() as f32).sqrt();
    let mut rng = Rng(0xBEEF);
    let foff = 3.0 * Mode::B.spacing_hz() + 7.0;
    let iq: Vec<Complex32> = clean
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let rot = Complex32::from_polar(1.0, (std::f64::consts::TAU * foff * n as f64 / modes::RATE) as f32);
            // About 20 dB SNR.
            s * rot + Complex32::new(rng.next_f(), rng.next_f()) * (0.35 * rms)
        })
        .collect();
    let (d, got) = run(&iq, 2048);
    let dec = got.expect("recovered despite offset + noise");
    assert_eq!(dec.station.services[0].label, "RustSDR DRM");
    assert_eq!(dec.frames[0][0], streams[0]);
    assert!((d.freq_hz - foff).abs() < 2.0, "offset {} Hz, want {foff}", d.freq_hz);
}

/// A strong steady tone beside the signal (an AM carrier) correlates at every guard lag; it is
/// notched out, so the mode, the timing and the frequency still come out right.
#[test]
fn ofdm_with_strong_tone() {
    let streams = vec![demo_super_frame()];
    let clean = synth(Mode::B, &demo_station(), &streams, 5);
    let rms = (clean.iter().map(|c| c.norm_sqr()).sum::<f32>() / clean.len() as f32).sqrt();
    let mut rng = Rng(0x5EED);
    let tone = 1234.5;
    let iq: Vec<Complex32> = clean
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            // A tone 26 dB above the DRM signal, and noise 20 dB below it.
            let t = Complex32::from_polar(20.0 * rms, (std::f64::consts::TAU * tone * n as f64 / modes::RATE) as f32);
            s + t + Complex32::new(rng.next_f(), rng.next_f()) * (0.35 * rms)
        })
        .collect();
    let (d, got) = run(&iq, 2048);
    assert_eq!(d.mode(), Some(Mode::B), "mode B detected");
    let dec = got.expect("recovered beside a strong tone");
    assert_eq!(dec.frames[0][0], streams[0]);
}

/// xHE-AAC is detected from the SDC and reported, not decoded as noise.
#[test]
fn xhe_aac_detected_not_decoded() {
    let mut station = demo_station();
    station.services[0].codec = Codec::XHeAac;
    station.services[0].sbr = false;
    let mut sdc = Sdc::default();
    assert!(sdc.merge(&frame::sdc_bits(&station, 76, 700), 76));
    assert_eq!(sdc.station(&[None; 4], 1).services[0].codec, Codec::XHeAac);
}

/// The whole plugin, fed IQ at a non-12 kHz rate (as the host hands it): it resamples, decodes and
/// emits a `drm_station` event. Mirrors the demo path (decimated HF IQ → internal resample).
#[test]
fn plugin_decodes_resampled() {
    use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
    let streams = vec![demo_super_frame()];
    let iq12 = synth(Mode::B, &demo_station(), &streams, 6);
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

/// A real recording: Dream's on-air samples (SourceForge project "drm", `samples/DRM sample
/// recordings`) are 48 kHz real audio-IF FLAC with the DRM signal centred on 12 kHz; convert to WAV
/// first (`ffmpeg -i x.flac x.wav`). A 2-channel 16-bit WAV is taken as I/Q.
/// `RUSTSDR_DRM_FILE=x.wav [RUSTSDR_DRM_IF=12000] cargo test --release -p sdr-ch-drm real_drm_recording -- --ignored --nocapture`.
/// `RUSTSDR_DRM_IF` is the signal's centre in Hz; a negative value reads a flipped spectrum.
#[test]
#[ignore]
fn real_drm_recording() {
    let wav = std::fs::read(std::env::var("RUSTSDR_DRM_FILE").expect("RUSTSDR_DRM_FILE")).unwrap();
    let if_hz: f64 = std::env::var("RUSTSDR_DRM_IF").ok().and_then(|v| v.parse().ok()).unwrap_or(12_000.0);
    let channels = u16::from_le_bytes([wav[22], wav[23]]) as usize;
    let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
    let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
    let x: Vec<f32> = wav[data..].as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect();
    let iq: Vec<Complex32> = if channels == 2 {
        x.as_chunks::<2>().0.iter().map(|&[i, q]| Complex32::new(i, q)).collect()
    } else {
        let w = std::f64::consts::TAU * if_hz / rate;
        x.iter().enumerate().map(|(n, &v)| v * Complex32::from_polar(1.0, (-w * n as f64) as f32)).collect()
    };
    let mut ch = Drm::new(Settings::default(), rate);
    let mut out = sdr_plugin_api::ChannelOutput::default();
    let (mut sum, mut peak, mut count) = (0f64, 0f32, 0usize);
    for c in iq.chunks(4800) {
        out.events.clear();
        out.audio.clear();
        ch.process(c, &mut out);
        sum += out.audio.iter().map(|&v| (v * v) as f64).sum::<f64>();
        peak = out.audio.iter().fold(peak, |p, v| p.max(v.abs()));
        count += out.audio.len();
    }
    let s = ch.demod.stats;
    println!(
        "{:.1} s: mode {:?}, FAC {} blocks, SDC {} blocks, MSC {} multiplex frames, {} AAC frames decoded; offset {:.1} Hz, SNR {:.1} dB, MER {:.1} dB",
        iq.len() as f64 / rate,
        ch.demod.mode(),
        s.fac,
        s.sdc,
        s.mux,
        ch.aus,
        ch.demod.freq_hz,
        ch.demod.snr_db,
        ch.mer_db
    );
    println!("station: {}", ch.station_json());
    if let (Some(f), Some(st)) = (ch.demod.fac, &ch.station) {
        println!("FAC: SO {} MSC mode {} SDC mode {} short interleaving {}; multiplex {:?}", f.so, f.msc_mode, f.sdc_mode, f.short_interleave, st.mux);
    }
    println!("audio: {} {:?}, RMS {:.3}, peak {:.3}", ch.audio_desc, ch.error, (sum / count.max(1) as f64).sqrt(), peak);
    assert!(s.fac > 0, "no FAC decoded");
}
