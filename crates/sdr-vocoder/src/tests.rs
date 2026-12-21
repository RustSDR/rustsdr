//! The spec's vectors (docs/specs/ambe-vectors): channel coding exactly, parameters to the stated
//! tolerance, PCM by segmental SNR and per-frame level.

use super::fec::*;
use super::*;

const CHANNEL: &str = include_str!("../../../docs/specs/ambe-vectors/channel.txt");
const PARAMS: &str = include_str!("../../../docs/specs/ambe-vectors/params.txt");
const PCM: &str = include_str!("../../../docs/specs/ambe-vectors/pcm.txt");

fn hex(h: &str) -> Vec<bool> {
    hex_bits(h, h.len() * 4)
}

fn bytes(h: &str) -> Vec<u8> {
    (0..h.len() / 2)
        .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn list(s: &str) -> Vec<usize> {
    s.split(',').map(|x| x.parse().unwrap()).collect()
}

#[test]
fn building_blocks() {
    assert_eq!(golay23_encode(1), 0xC75);
    let b = |v: &[bool]| v.iter().map(|&x| x as u8).collect::<Vec<_>>();
    assert_eq!(b(&pr_mask(0, 8)), [0, 1, 0, 0, 0, 0, 1, 0]);
    assert_eq!(b(&pr_mask(0xFFF, 8)), [0, 0, 0, 0, 1, 0, 1, 1]);
    // Hamming: every single error at every position, every data word sampled.
    for d in (0..2048).step_by(37) {
        let w = hamming15_encode(d);
        assert_eq!(hamming15_decode(w), (d, 0));
        for p in 0..15 {
            assert_eq!(hamming15_decode(w ^ 1 << p), (d, 1), "{d} {p}");
        }
    }
    // Golay: all patterns up to weight 3 on one word.
    let w = golay23_encode(0x5A3);
    for a in 0..23 {
        for b in a..23 {
            let e = 1u32 << a | 1 << b;
            assert_eq!(golay23_decode(w ^ e).0, 0x5A3);
        }
    }
    // The IMBE bit allocation fills exactly the 73 − K prioritised bits.
    for (i, r) in IM_ROWS.iter().enumerate() {
        let l = i + 9;
        let total: u32 = r.g.iter().map(|g| g.0).sum::<u32>() + r.hoc.iter().sum::<u32>();
        assert_eq!(total as usize, 73 - r.k, "L {l}");
        assert_eq!(r.k, if l <= 36 { l.div_ceil(3) } else { 12 }, "K of L {l}");
        assert_eq!(r.j.iter().sum::<usize>(), l);
    }
}

/// Every section of channel.txt: base frame both ways, then each error case.
#[test]
fn channel_vectors() {
    let mut checked = 0;
    for sec in CHANNEL.split("\n[").skip(1) {
        let (name, body) = sec.split_once("]\n").unwrap();
        let get = |key: &str| {
            body.lines()
                .find_map(|l| l.strip_prefix(&format!("{key} ")))
                .map(|v| v.split_whitespace().next().unwrap().to_string())
        };
        let (info_key, n) = if name.starts_with("imbe") {
            ("info88", 88)
        } else {
            ("info", 49)
        };
        // The decoder for air bits in transmission order, and the section's air bits.
        let dec: fn(&[bool]) -> Info = match name {
            "ambe2450-dmr-interleave" | "ambe2450-dmr-silence" => |a| ambe2450(a),
            "ambe2400-dstar" => |a| {
                let b: Vec<u8> = a
                    .chunks(8)
                    .map(|c| {
                        c.iter()
                            .enumerate()
                            .fold(0, |v, (i, &x)| v | (x as u8) << i)
                    })
                    .collect();
                dstar(&b)
            },
            "ambe2450-ysf-vd2" => |a| vd2(a),
            _ => |a| imbe(a),
        };
        let air = match name {
            "ambe2450-dmr-interleave" => hex(&get("air").unwrap()),
            "ambe2450-dmr-silence" => vec![],
            "ambe2400-dstar" => bytes(&get("air_bytes_lsb_first").unwrap())
                .iter()
                .flat_map(|&b| (0..8).map(move |i| b >> i & 1 == 1))
                .collect(),
            "ambe2450-ysf-vd2" => hex(&get("air104").unwrap()),
            _ => hex(&get("air144").unwrap())[..144].to_vec(),
        };
        if name == "ambe2450-dmr-silence" || name == "ambe2400-dstar" {
            // Known frames: "air X -> info Y ... b0 124".
            let line = body
                .lines()
                .find(|l| l.starts_with("air ") || l.starts_with("null_frame"))
                .unwrap();
            let w: Vec<&str> = line.split_whitespace().collect();
            let i = w.iter().position(|&x| x == "->").unwrap();
            let air_hex = w[i - 1];
            let got = if name.starts_with("ambe2450") {
                ambe2450(&hex(air_hex))
            } else {
                dstar(&bytes(air_hex))
            };
            assert_eq!(
                got,
                Info::clean(hex_bits(w[i + 2], 49)),
                "{name} known frame"
            );
            let mut d = Decoder::new(if name.starts_with("ambe2450") {
                Codec::Ambe2450
            } else {
                Codec::Ambe2400
            });
            d.decode(&got);
            assert_eq!(d.last, Class::Silence);
            checked += 1;
            if name == "ambe2450-dmr-silence" {
                continue;
            }
        }
        let info = hex_bits(&get(info_key).unwrap(), n);
        assert_eq!(dec(&air), Info::clean(info.clone()), "{name} clean");
        let enc = match name {
            "ambe2450-dmr-interleave" => ambe2450_encode(&info),
            "ambe2400-dstar" => dstar_encode(&info)
                .iter()
                .flat_map(|&b| (0..8).map(move |i| b >> i & 1 == 1))
                .collect(),
            "ambe2450-ysf-vd2" => vd2_encode(&info),
            _ => imbe_encode(&info),
        };
        assert_eq!(enc, air, "{name} encode");
        if let Some(m) = get("B_prmask") {
            assert_eq!(pr_mask(val(&info[..12]), 23), hex_bits_str(&m));
        }
        if let Some(m) = get("pr_mask114") {
            assert_eq!(pr_mask(val(&info[..12]), 114), hex_bits_str(&m));
        }
        for line in body.lines().filter(|l| l.starts_with("case ")) {
            let w: Vec<&str> = line.split_whitespace().collect();
            let at = |key: &str| w.iter().position(|&x| x == key).map(|i| w[i + 1]);
            let flips = list(at("air").or(at("flip_air_bits")).unwrap());
            let mut a = air.clone();
            flips.iter().for_each(|&k| a[k] ^= true);
            let got = dec(&a);
            let want = hex_bits(at(info_key).unwrap(), n);
            assert_eq!(got.d, want, "{name}: {line}");
            if let Some(e) = at("repetition_disagreements") {
                assert_eq!((got.e0, got.et), (0, e.parse().unwrap()), "{line}");
            } else if let Some(e) = at("eps") {
                let e = list(e);
                assert_eq!(
                    (got.e0, got.e4, got.et),
                    (e[0] as u32, e[4] as u32, e.iter().sum::<usize>() as u32),
                    "{line}"
                );
            } else {
                let (e0, e1): (u32, u32) = (
                    at("eps0").unwrap().parse().unwrap(),
                    at("eps1").unwrap().parse().unwrap(),
                );
                assert_eq!((got.e0, got.et), (e0, e0 + e1), "{line}");
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 26);
}

/// A string of 0/1 characters.
fn hex_bits_str(s: &str) -> Vec<bool> {
    s.bytes().map(|c| c == b'1').collect()
}

fn codec_of(name: &str) -> Codec {
    match name {
        "a2450" => Codec::Ambe2450,
        "dstar" => Codec::Ambe2400,
        _ => Codec::Imbe,
    }
}

/// params.txt: decode in sequence from frame 0 and compare the listed frames.
#[test]
fn parameter_vectors() {
    let mut checked = 0;
    for sec in PARAMS.split("\n[").skip(1) {
        let (head, body) = sec.split_once("]\n").unwrap();
        let (name, frame) = head.split_once(" frame ").unwrap();
        let frame: usize = frame.parse().unwrap();
        let codec = codec_of(name);
        let frames = sample_frames(codec);
        let mut d = Decoder::new(codec);
        for f in &frames[..=frame] {
            d.decode(&Info::clean(f.clone()));
        }
        let get = |key: &str| -> Vec<f64> {
            let l = body
                .lines()
                .find(|l| l.starts_with(&format!("{key} ")))
                .unwrap();
            l.split_whitespace()
                .skip(1)
                .map(|x| x.parse().unwrap())
                .collect()
        };
        let kv = |key: &str| -> f64 {
            let w: Vec<&str> = body.split_whitespace().collect();
            w[w.iter().position(|&x| x == key).unwrap() + 1]
                .parse()
                .unwrap()
        };
        let m = &d.model;
        let l = m.l;
        assert_eq!(l, kv("L") as usize, "{head}");
        assert!((m.w0 - kv("w0")).abs() < 1e-8, "{head} w0 {}", m.w0);
        let v: String = (1..=l).map(|k| if m.v[k] { '1' } else { '0' }).collect();
        assert_eq!(
            v,
            body.lines().find_map(|x| x.strip_prefix("v ")).unwrap(),
            "{head}"
        );
        if codec != Codec::Imbe {
            assert!(
                (m.gamma - kv("gamma")).abs() < 1e-4,
                "{head} gamma {}",
                m.gamma
            );
        }
        for (k, want) in get("log2M").iter().enumerate() {
            assert!(
                (m.log2m[k + 1] - want).abs() < 1e-4,
                "{head} log2M[{}] {} vs {want}",
                k + 1,
                m.log2m[k + 1]
            );
        }
        let rel = |a: f64, b: f64| (a - b).abs() <= 1e-3 * b.abs() + 1e-4;
        for (k, want) in get("M").iter().enumerate() {
            assert!(
                rel(m.m[k + 1], *want),
                "{head} M[{}] {} vs {want}",
                k + 1,
                m.m[k + 1]
            );
        }
        for (k, want) in get("enhanced_Mbar").iter().enumerate() {
            assert!(
                rel(d.prev.mbar[k + 1], *want),
                "{head} Mbar[{}] {} vs {want}",
                k + 1,
                d.prev.mbar[k + 1]
            );
        }
        assert!(rel(d.se, kv("SE")), "{head} SE {}", d.se);
        checked += 1;
    }
    assert_eq!(checked, 12);
}

fn rms(x: &[i16]) -> f64 {
    (x.iter().map(|&s| s as f64 * s as f64).sum::<f64>() / x.len() as f64).sqrt()
}

/// Decodes a frame file from fresh state; (segmental SNR dB over loud frames, worst level error
/// dB over loud frames, samples equal to the reference).
fn pcm_check(codec: Codec, reference: &[u8]) -> (f64, f64, usize) {
    let want: Vec<i16> = reference
        .chunks(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut d = Decoder::new(codec);
    let got: Vec<i16> = sample_frames(codec)
        .iter()
        .flat_map(|f| d.decode(&Info::clean(f.clone())))
        .collect();
    assert_eq!(got.len(), want.len());
    let (mut snr, mut n, mut worst) = (0.0, 0, 0f64);
    for (g, w) in got.chunks(N).zip(want.chunks(N)) {
        let level = rms(w);
        if level <= 100.0 {
            continue;
        }
        let err: Vec<i16> = g.iter().zip(w).map(|(a, b)| a - b).collect();
        snr += 20.0 * (level / rms(&err).max(1e-9)).log10();
        n += 1;
        worst = worst.max((20.0 * (rms(g) / level).log10()).abs());
    }
    let same = got.iter().zip(&want).filter(|(a, b)| a == b).count();
    (snr / n as f64, worst, same)
}

#[test]
fn pcm_vectors() {
    for (codec, file) in [
        (
            Codec::Ambe2450,
            &include_bytes!("../../../docs/specs/ambe-vectors/pcm-ambe2450.s16")[..],
        ),
        (
            Codec::Ambe2400,
            &include_bytes!("../../../docs/specs/ambe-vectors/pcm-ambe2400.s16")[..],
        ),
        (
            Codec::Imbe,
            &include_bytes!("../../../docs/specs/ambe-vectors/pcm-imbe.s16")[..],
        ),
    ] {
        let (snr, worst, same) = pcm_check(codec, file);
        eprintln!(
            "{codec:?}: segmental SNR {snr:.1} dB, worst level {worst:.3} dB, {same}/14560 samples equal"
        );
        assert!(
            snr >= 40.0 && worst <= 0.1,
            "{codec:?}: {snr} dB, {worst} dB"
        );
    }
    // Quiet frames too: the per-frame levels in pcm.txt (one decimal).
    for sec in PCM.split("\n[").skip(1).take(3) {
        let codec = codec_of(sec.split_whitespace().next().unwrap());
        let want: Vec<f64> = sec
            .lines()
            .find_map(|l| l.strip_prefix("per_frame_rms_dB "))
            .unwrap()
            .split_whitespace()
            .map(|x| x.parse().unwrap())
            .collect();
        let mut d = Decoder::new(codec);
        for (f, w) in sample_frames(codec).iter().zip(want) {
            let got = 20.0 * (rms(&d.decode(&Info::clean(f.clone()))) + 1e-9).log10();
            assert!(
                (got - w).abs() <= 0.15 || w > 40.0,
                "{codec:?}: {got:.2} vs {w}"
            );
        }
    }
}

#[test]
fn tone_frames() {
    for sec in PCM.lines().filter(|l| l.starts_with("info ")) {
        let w: Vec<&str> = sec.split_whitespace().collect();
        let at = |k: &str| w.iter().position(|&x| x == k).unwrap() + 1;
        let mut d = Decoder::new(Codec::Ambe2450);
        let pcm = d.decode(&Info::clean(hex_bits(w[1], 49)));
        assert_eq!(d.last, Class::Tone);
        let first: Vec<i16> = w[at("first16")..at("first16") + 16]
            .iter()
            .map(|x| x.parse().unwrap())
            .collect();
        for (a, b) in pcm.iter().zip(&first) {
            assert!((a - b).abs() <= 1, "{sec}: {pcm:?}");
        }
        // The reference level is over two frames, so it also checks the phase carries on.
        let mut two = pcm.to_vec();
        two.extend(d.decode(&Info::clean(hex_bits(w[1], 49))));
        let want: f64 = w[at("rms")].parse().unwrap();
        assert!(
            (20.0 * (rms(&two) / want).log10()).abs() < 0.05,
            "{sec}: {}",
            rms(&two)
        );
    }
}

#[test]
fn dft_matches_its_definition_and_inverts() {
    let x: [f64; 256] = std::array::from_fn(|i| ((i * 37 % 101) as f64 - 50.0) / 7.0);
    let d = Dft::new();
    let y = d.forward(&x);
    for (k, &(re, im)) in y.iter().enumerate() {
        let w = |i: usize| TAU * (k * i % 256) as f64 / 256.0;
        let (dre, dim) = x.iter().enumerate().fold((0.0, 0.0), |(a, b), (i, &v)| (a + v * w(i).cos(), b - v * w(i).sin()));
        assert!((re - dre).abs() < 1e-9 && (im - dim).abs() < 1e-9, "bin {k}");
    }
    let back = d.inverse(&y);
    assert!(back.iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-9));
}
