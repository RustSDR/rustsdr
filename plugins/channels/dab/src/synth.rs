//! A DAB transmitter written from the same specifications, for tests and the demo radio: an
//! ensemble of MPEG Layer II and DAB+ services carrying a tone and a dynamic label, and an SPI
//! programme guide and Journaline news in a packet-mode sub-channel, as complex baseband at 2.048 MS/s.

use crate::dabplus;
use crate::fec::{Protection, conv_encode, prbs, unpack};
use crate::fic::{Subchannel, build};
use crate::mp2;
use crate::msc::Encoder;
use crate::ofdm::{CIF_BITS, K, Modulator, SYMBOL_BITS, T_F, T_NULL, T_U, prs};
use crate::pad::{dls_groups, mot_pad_fields, pad_fields};
use crate::tables::UEP_INDEX;
use num_complex::Complex32;
use rustfft::FftPlanner;
use sdr_aac::Config;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audio {
    /// MPEG-1 Layer II, 48 kHz mono, UEP protection level 3.
    Mp2,
    /// DAB+ AAC-LC 48 kHz mono (no SBR), EEP 3-A.
    DabPlus,
}

#[derive(Clone, Debug)]
pub struct Service {
    pub sid: u16,
    pub label: &'static str,
    pub audio: Audio,
    pub kbps: u16,
    pub dls: &'static str,
    /// MP2: tone frequency. DAB+: the tone is a single spectral line near 512 Hz.
    pub tone_hz: f64,
}

/// The demo ensemble: one MP2 and one DAB+ service.
pub fn demo_services() -> Vec<Service> {
    vec![
        Service {
            sid: 0xD201,
            label: "RustSDR Tone",
            audio: Audio::Mp2,
            kbps: 64,
            dls: "Now playing: a 1 kHz test tone (MPEG Layer II)",
            tone_hz: 1000.0,
        },
        Service {
            sid: 0xD202,
            label: "RustSDR Plus",
            audio: Audio::DabPlus,
            kbps: 48,
            dls: "DAB+ test service: HE-AAC v2 decoding",
            tone_hz: 512.5,
        },
    ]
}

/// A 32 × 24 checkerboard PNG every demo service sends as its slideshow picture.
pub const DEMO_SLIDE: &[u8] = include_bytes!("demo_slide.png");

const DAB_PLUS: Config = Config {
    dac_rate: 48_000,
    sbr: false,
    ps: false,
    stereo: false,
};

/// The ensemble time the test transmitter sends (FIG 0/10): MJD 60000, 12:34 UTC.
pub const DEMO_TIME: i64 = 1_677_328_440;
/// SId, SCId, packet address and bit rate of the SPI data service.
const SPI_SID: u16 = 0xD2E0;
const SPI_SCID: u16 = 1;
const SPI_ADDRESS: u16 = 0x101;
const SPI_KBPS: u16 = 16;
/// SId, SCId and packet address of the Journaline data service, in the SPI sub-channel.
const JNL_SID: u16 = 0xD2E1;
const JNL_SCID: u16 = 2;
const JNL_ADDRESS: u16 = 0x102;

/// The Journaline news the demo ensemble sends: a root menu and the message it links to.
pub fn demo_journaline() -> Vec<crate::journaline::Object> {
    use crate::journaline::{Kind, Link, Object};
    vec![
        Object { id: 0, kind: Kind::Menu, still: false, title: "RustSDR News".into(), items: vec![Link { target: 1, label: "Test".into() }], text: String::new() },
        Object { id: 1, kind: Kind::PlainText, still: false, title: "Test".into(), items: vec![], text: "Journaline in packet mode.".into() },
    ]
}

/// The SPI carousel: an MOT directory with one programme information object per service (a
/// programme on now and the news after it), as packets, one logical frame per CIF.
fn spi_stream(services: &[Service], cifs: usize) -> Vec<u8> {
    let start = DEMO_TIME - DEMO_TIME % 3600;
    let pis: Vec<Vec<u8>> = services
        .iter()
        .map(|s| {
            let now = format!("{} test programme", s.label);
            crate::spi::build_pi(s.sid, &[(&now, start, 3600), ("RustSDR News", start + 3600, 600)])
        })
        .collect();
    let names: Vec<String> = services.iter().map(|s| format!("pi{:04X}.bin", s.sid)).collect();
    let files: Vec<crate::mot::DirFile> =
        names.iter().zip(&pis).map(|(n, pi)| (n.as_str(), (7, 1), vec![], &pi[..])).collect();
    let mut cont = 0;
    let mut out: Vec<u8> = crate::mot::directory_groups(&files, 120)
        .iter()
        .flat_map(|g| crate::msc::packets(SPI_ADDRESS, g, 24, &mut cont))
        .collect();
    let mut cont = 0;
    out.extend(
        demo_journaline()
            .iter()
            .flat_map(|o| crate::msc::packets(JNL_ADDRESS, &crate::journaline::group_bytes(o), 24, &mut cont)),
    );
    let lf = SPI_KBPS as usize * 3;
    assert!(out.len() <= cifs * lf, "SPI carousel too long for the period");
    while out.len() < cifs * lf {
        out.extend(crate::msc::packets(0, &[0], 24, &mut 0)); // padding packets
    }
    out
}

/// `frames` transmission frames (a multiple of 5, i.e. of 480 ms) that repeat seamlessly: the
/// content is periodic and the interleavers and encoders run one period ahead.
pub fn ensemble(eid: u16, label: &str, services: &[Service], frames: usize) -> Vec<Complex32> {
    assert!(frames > 0 && frames.is_multiple_of(5));
    let mut start = 0u16;
    let subs: Vec<Subchannel> = services
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let prot = match s.audio {
                Audio::Mp2 => Protection::Uep(
                    UEP_INDEX
                        .iter()
                        .position(|u| u.2 == s.kbps && u.1 == 3)
                        .expect("UEP level 3 bit rate") as u8,
                ),
                Audio::DabPlus => Protection::Eep {
                    set_b: false,
                    level: 3,
                    size: 6 * (s.kbps / 8),
                },
            };
            let sub = Subchannel {
                id: i as u8 + 1,
                start,
                prot,
            };
            start += prot.size_cu();
            sub
        })
        .collect();
    let mut subs = subs;
    let spi_sub = Subchannel {
        id: services.len() as u8 + 1,
        start,
        prot: Protection::Eep { set_b: false, level: 3, size: 6 * (SPI_KBPS / 8) },
    };
    subs.push(spi_sub);
    let spi = spi_stream(services, 4 * frames);
    let spi_figs = build::fib(&[
        build::packet_service(SPI_SID, SPI_SCID),
        build::packet_component(SPI_SCID, spi_sub.id, SPI_ADDRESS),
        build::user_app(SPI_SID, crate::fic::UA_SPI),
        build::time(DEMO_TIME),
    ]);
    let jnl_figs = build::fib(&[
        build::packet_service(JNL_SID, JNL_SCID),
        build::packet_component(JNL_SCID, spi_sub.id, JNL_ADDRESS),
        build::user_app(JNL_SID, crate::fic::UA_JOURNALINE),
    ]);
    let mut encoders: Vec<Encoder> = subs.iter().map(Encoder::new).collect();
    let mut mp2: Vec<mp2::Encoder> = services
        .iter()
        .map(|s| mp2::Encoder::new(s.kbps as u32))
        .collect();
    let pads: Vec<Vec<Vec<u8>>> = services
        .iter()
        .map(|s| {
            let slide = crate::mot::groups(s.sid, "rustsdr.png", true, DEMO_SLIDE, 128);
            [pad_fields(&dls_groups(s.dls, false)), mot_pad_fields(&slide)].concat()
        })
        .collect();
    let info = [
        build::fib(&[build::ensemble_info(eid), build::label(0, eid, label)]),
        build::fib(&[
            build::subchannels(&subs),
            build::services(
                &services
                    .iter()
                    .zip(&subs)
                    .map(|(s, sub)| (s.sid, sub.id, if s.audio == Audio::Mp2 { 0 } else { 63 }))
                    .collect::<Vec<_>>(),
            ),
        ]),
    ];
    let fill = prbs(CIF_BITS);
    let fic_prbs = prbs(768);
    let fic_profile = crate::fec::Profile::fic();
    let modulator = Modulator::default();
    let cifs = 4 * frames;
    let mut out = Vec::new();
    let mut aac_frames: Vec<std::collections::VecDeque<Vec<u8>>> =
        services.iter().map(|_| Default::default()).collect();
    for f in 0..2 * frames {
        let mut fic = Vec::with_capacity(4 * 2304);
        let mut msc = Vec::with_capacity(4 * CIF_BITS);
        for c in 0..4 {
            let cif = (4 * f + c) % cifs;
            // FIC: ensemble and service organisation, and one service label or data service per CIF.
            let k = cif % (services.len() + 2);
            let fibs = [
                info[0],
                info[1],
                match services.get(k) {
                    Some(s) => build::fib(&[build::label(1, s.sid, s.label)]),
                    None if k == services.len() => spi_figs,
                    None => jnl_figs,
                },
            ];
            let mut bits = unpack(&fibs.concat());
            for (b, p) in bits.iter_mut().zip(&fic_prbs) {
                *b ^= p;
            }
            fic.extend(fic_profile.puncture(&conv_encode(&bits)));
            // MSC.
            let mut bits = fill.clone();
            for (i, s) in services.iter().enumerate() {
                let pad = pads[i].get(cif).cloned().unwrap_or_else(|| vec![0, 0]);
                let lf = match s.audio {
                    Audio::Mp2 => {
                        let pcm: Vec<f32> = (0..1152)
                            .map(|n| {
                                (0.4 * (std::f64::consts::TAU
                                    * s.tone_hz
                                    * (cif * 1152 + n) as f64
                                    / 48_000.0)
                                    .sin()) as f32
                            })
                            .collect();
                        let mut fr = mp2[i].frame(&pcm, pad.len() + 4);
                        let len = fr.len();
                        // X-PAD and F-PAD at the end, the 4 ScF-CRC bytes (left zero) in between.
                        let (x, fp) = pad.split_at(pad.len() - 2);
                        fr[len - 6 - x.len()..len - 6].copy_from_slice(x);
                        fr[len - 2..].copy_from_slice(fp);
                        fr
                    }
                    Audio::DabPlus => {
                        let q = &mut aac_frames[i];
                        if cif.is_multiple_of(5) {
                            // Six AUs per super frame; DLS PAD fields go out one per AU.
                            let aus: Vec<Vec<u8>> = (0..6)
                                .map(|k| {
                                    aac_au(
                                        &pads[i]
                                            .get((cif / 5) * 6 + k)
                                            .cloned()
                                            .unwrap_or_default(),
                                        true,
                                    )
                                })
                                .collect();
                            q.extend(dabplus::build(&DAB_PLUS, s.kbps, &aus));
                        }
                        q.pop_front().expect("super frame queued")
                    }
                };
                let cbits = encoders[i].frame(&lf);
                let a = subs[i].start as usize * 64;
                bits[a..a + cbits.len()].copy_from_slice(&cbits);
            }
            let n = services.len();
            let lf = &spi[cif * SPI_KBPS as usize * 3..][..SPI_KBPS as usize * 3];
            let cbits = encoders[n].frame(lf);
            let a = subs[n].start as usize * 64;
            bits[a..a + cbits.len()].copy_from_slice(&cbits);
            msc.extend(bits);
        }
        if f >= frames {
            let mut all = fic;
            all.extend(msc);
            let blocks: Vec<Vec<u8>> = all.chunks(SYMBOL_BITS).map(<[u8]>::to_vec).collect();
            out.extend(modulator.frame(&blocks));
        }
    }
    out
}

/// A null symbol with the TII carriers of `tx` (main, sub, amplitude) at the level of the other
/// symbols' carriers (EN 300 401 §14.8): both carriers of a pair take the phase reference symbol's
/// phase of the first, referenced to the last `T_U` samples (the rest is a cyclic prefix).
pub fn tii_null(tx: &[(u8, u8, f32)]) -> Vec<Complex32> {
    let (mut z, p) = (vec![Complex32::default(); T_U], prs());
    let bin = |k: i32| k.rem_euclid(T_U as i32) as usize;
    for &(main, sub, a) in tx {
        for k in crate::tii::carriers(main, sub) {
            z[bin(k)] = p[bin(k)] * a;
            z[bin(k + 1)] = p[bin(k)] * a;
        }
    }
    FftPlanner::new().plan_fft_inverse(T_U).process(&mut z);
    let scale = 1.0 / (K as f32).sqrt();
    (0..T_NULL).map(|n| z[(n + 2 * T_U - T_NULL) % T_U] * scale).collect()
}

/// A single-frequency network: the frames `iq` (an even number, repeating seamlessly) as received
/// from each transmitter `(main, sub, amplitude, delay in samples)`, each with its TII in the null
/// symbol of the odd frames (a main ID of 70 or more sends none: an echo). The delays are circular, so the result repeats seamlessly too.
pub fn sfn(iq: &[Complex32], tx: &[(u8, u8, f32, f64)]) -> Vec<Complex32> {
    let n = iq.len();
    assert!(n.is_multiple_of(2 * T_F));
    let mut planner = FftPlanner::new();
    let (fft, ifft) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let mut out = vec![Complex32::default(); n];
    for &(main, sub, a, delay) in tx {
        let mut x = iq.to_vec();
        let null = tii_null(&[(main, sub, 1.0)]);
        for f in (T_F..n).step_by(2 * T_F) {
            x[f..f + T_NULL].copy_from_slice(&null);
        }
        fft.process(&mut x);
        for (i, v) in x.iter_mut().enumerate() {
            let f = if i < n / 2 { i as f64 } else { i as f64 - n as f64 };
            *v *= Complex32::from_polar(a / n as f32, (-std::f64::consts::TAU * f * delay / n as f64) as f32);
        }
        ifft.process(&mut x);
        for (o, v) in out.iter_mut().zip(x) {
            *o += v;
        }
    }
    out
}

/// An AAC-LC access unit (one single_channel_element): PAD in a leading data_stream_element, then
/// either silence or one spectral line (the pulse tool on bin 20 ≈ 512 Hz at 48 kHz/960).
pub fn aac_au(pad: &[u8], tone: bool) -> Vec<u8> {
    let mut w = Bits::default();
    if !pad.is_empty() {
        // data_stream_element: id 4, tag 0, byte-align flag 0, count.
        w.put(4, 3);
        w.put(0, 4);
        w.put(0, 1);
        w.put(pad.len() as u32, 8);
        for &b in pad {
            w.put(b as u32, 8);
        }
    }
    // single_channel_element, tag 0, global gain.
    w.put(0, 3);
    w.put(0, 4);
    w.put(if tone { 140 } else { 100 }, 8);
    // ics_info: reserved, ONLY_LONG_SEQUENCE, sine window, max_sfb, no prediction.
    let max_sfb = if tone { 8 } else { 0 };
    w.put(0, 1);
    w.put(0, 2);
    w.put(0, 1);
    w.put(max_sfb, 6);
    w.put(0, 1);
    if tone {
        // section_data: one section of codebook 1 over all bands.
        w.put(1, 4);
        w.put(max_sfb, 5);
        // scale_factor_data: every band at the global gain (Huffman code "0" = difference 0).
        w.put(0, max_sfb as usize);
        // pulse_data: one pulse in band 0 at offset 20, amplitude 15.
        w.put(1, 1);
        w.put(0, 2);
        w.put(0, 6);
        w.put(20, 5);
        w.put(15, 4);
    } else {
        w.put(0, 1);
    }
    // No TNS, no gain control.
    w.put(0, 2);
    if tone {
        // spectral_data: one all-zero quad per 4-line band (codebook 1 code "0").
        w.put(0, max_sfb as usize);
    }
    // END element, byte alignment.
    w.put(7, 3);
    w.out
}

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, v: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.n.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().unwrap() |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
    }
}
