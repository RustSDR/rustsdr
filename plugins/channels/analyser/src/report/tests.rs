//! Each class made synthetically, put 50 kHz off in a 1 MS/s stream with white noise for the
//! given SNR in its band, cut out at 1.5 times its width as the command line does, then analysed.

use super::*;
use sdr_dev_file::view::{Channel, channel};
use sdr_dsp::siggen::{Baseband, Generator, Signal};
use std::f64::consts::PI;

const RATE: f64 = 1e6;
const OFF: f64 = 50e3;

struct Rng(u64);

impl Rng {
    fn u(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 1.0) / (1u64 << 53) as f64
    }
    fn bit(&mut self) -> bool {
        self.u() < 0.5
    }
    fn gauss(&mut self) -> f64 {
        (-2.0 * self.u().ln()).sqrt() * (TAU * self.u()).cos()
    }
}

/// CPFSK: each symbol a frequency (Hz) from `levels`, optionally Gaussian-filtered (BT).
fn fsk(rate: f64, baud: f64, levels: &[f64], syms: &[usize], bt: Option<f64>) -> Vec<Complex32> {
    let n = (syms.len() as f64 * rate / baud) as usize;
    let mut f: Vec<f64> = (0..n)
        .map(|i| levels[syms[((i as f64 * baud / rate) as usize).min(syms.len() - 1)]])
        .collect();
    if let Some(bt) = bt {
        let sps = rate / baud;
        let sigma = (2f64.ln()).sqrt() / (TAU * bt) * sps;
        let half = (3.0 * sigma).ceil() as i64;
        let g: Vec<f64> = (-half..=half)
            .map(|k| (-(k as f64).powi(2) / (2.0 * sigma * sigma)).exp())
            .collect();
        let sum: f64 = g.iter().sum();
        f = (0..n as i64)
            .map(|i| {
                g.iter()
                    .enumerate()
                    .map(|(j, w)| w * f[(i + j as i64 - half).clamp(0, n as i64 - 1) as usize])
                    .sum::<f64>()
                    / sum
            })
            .collect();
    }
    let mut ph = 0.0;
    f.iter()
        .map(|&v| {
            ph = (ph + TAU * v / rate) % TAU;
            Complex32::from_polar(1.0, ph as f32)
        })
        .collect()
}

/// RRC-shaped (roll-off 0.35) symbols at any number of samples a symbol.
fn linear(rate: f64, baud: f64, syms: &[Complex32]) -> Vec<Complex32> {
    let n = (syms.len() as f64 * rate / baud) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 * baud / rate;
            let k0 = (t - 6.0).ceil().max(0.0) as usize;
            let k1 = ((t + 6.0).floor() as usize).min(syms.len() - 1);
            (k0..=k1)
                .map(|k| syms[k] * sdr_dsp::rrc((t - k as f64) as f32, 0.35))
                .sum()
        })
        .collect()
}

fn mpsk(rng: &mut Rng, m: usize, n: usize) -> Vec<Complex32> {
    (0..n)
        .map(|_| {
            Complex32::from_polar(
                1.0,
                (TAU * ((rng.u() * m as f64) as usize % m) as f64 / m as f64 + 0.2) as f32,
            )
        })
        .collect()
}

fn qam16(rng: &mut Rng, n: usize) -> Vec<Complex32> {
    let l = |r: &mut Rng| [-3.0, -1.0, 1.0, 3.0][(r.u() * 4.0) as usize % 4];
    (0..n)
        .map(|_| Complex32::new(l(rng), l(rng)) / 10f32.sqrt())
        .collect()
}

/// On-off keying: (mark, gap) in µs.
fn ook(rate: f64, pulses: &[(f64, f64)]) -> Vec<Complex32> {
    let mut v = Vec::new();
    for &(m, g) in pulses {
        v.extend(std::iter::repeat_n(
            Complex32::new(1.0, 0.0),
            (m * rate / 1e6) as usize,
        ));
        v.extend(std::iter::repeat_n(
            Complex32::default(),
            (g * rate / 1e6) as usize,
        ));
    }
    v
}

/// Speech-like audio at `rate`: 200 tones from 300 Hz to 3 kHz, power falling as 1/f, syllables at ~3 Hz.
fn speech(rate: f64, secs: f64, rng: &mut Rng) -> Vec<f32> {
    let tones: Vec<(f64, f64, f64)> = (0..200)
        .map(|k| 300.0 * 10f64.powf(k as f64 / 200.0))
        .map(|f| (f, (300.0 / f).sqrt(), TAU * rng.u()))
        .collect();
    (0..(rate * secs) as usize)
        .map(|i| {
            let t = i as f64 / rate;
            let syl = 0.3 + 0.7 * (PI * 3.1 * t).sin().abs();
            (syl * tones
                .iter()
                .map(|(f, a, p)| a * (TAU * f * t + p).sin())
                .sum::<f64>()) as f32
        })
        .collect()
}

fn generate(sig: Signal, secs: f64) -> Vec<Complex32> {
    let mut g = Generator::new(sig, RATE, 1.0).unwrap();
    let mut v = vec![Complex32::default(); (secs * RATE) as usize];
    let n = g.fill(&mut v);
    v.truncate(n);
    v
}

/// OFDM: `n`-point symbols with a `cp` sample prefix, QPSK on ±`used` carriers (not DC).
fn ofdm(rng: &mut Rng, n: usize, cp: usize, used: usize, symbols: usize) -> Vec<Complex32> {
    let ifft = FftPlanner::<f32>::new().plan_fft_inverse(n);
    let mut out = Vec::new();
    for _ in 0..symbols {
        let mut b = vec![Complex32::default(); n];
        for k in 1..=used {
            for idx in [k, n - k] {
                b[idx] = Complex32::new(
                    if rng.bit() { 1.0 } else { -1.0 },
                    if rng.bit() { 1.0 } else { -1.0 },
                );
            }
        }
        ifft.process(&mut b);
        out.extend_from_slice(&b[n - cp..]);
        out.extend_from_slice(&b);
    }
    out
}

/// `sig` (baseband at RATE) moved `OFF` up with noise for `snr_db` in `band_hz`, then cut out at
/// 1.5 × `width_hz` and analysed.
fn run(sig: &[Complex32], snr_db: f64, band_hz: f64, width_hz: f64, seed: u64) -> Report {
    let peak = sig.iter().map(|z| z.norm()).fold(0.0, f32::max);
    let on: Vec<f32> = sig
        .iter()
        .map(|z| z.norm_sqr())
        .filter(|&p| p > 0.01 * peak * peak)
        .collect();
    let p = on.iter().sum::<f32>() as f64 / on.len().max(1) as f64;
    let sigma = (p / 10f64.powf(snr_db / 10.0) * RATE / band_hz / 2.0).sqrt();
    let mut rng = Rng(seed);
    let iq: Vec<Complex32> = sig
        .iter()
        .enumerate()
        .map(|(i, z)| {
            z * Complex32::from_polar(1.0, (TAU * OFF * i as f64 / RATE) as f32)
                + Complex32::new((sigma * rng.gauss()) as f32, (sigma * rng.gauss()) as f32)
        })
        .collect();
    let (ch, rate) = channel(
        &iq,
        RATE,
        Channel {
            offset_hz: OFF,
            bandwidth_hz: 1.5 * width_hz,
        },
    );
    analyse(&ch, rate, 868e6 + OFF)
}

/// (name, expected class, signal, band for the SNR, width to cut, symbol rate, FSK shift).
type Case = (
    &'static str,
    &'static str,
    Vec<Complex32>,
    f64,
    f64,
    Option<f64>,
    Option<f64>,
);

fn cases(seed: u64) -> Vec<Case> {
    let mut rng = Rng(seed);
    let syms = |rng: &mut Rng, m: usize, n: usize| -> Vec<usize> {
        (0..n).map(|_| (rng.u() * m as f64) as usize % m).collect()
    };
    let s2 = syms(&mut rng, 2, 2000);
    let s4 = syms(&mut rng, 4, 1000);
    let sg = syms(&mut rng, 2, 6000);
    let sm = syms(&mut rng, 2, 2000);
    let pwm: Vec<(f64, f64)> = (0..6)
        .flat_map(|_| {
            let mut v: Vec<(f64, f64)> = [
                1, 0, 1, 1, 0, 0, 1, 0, 1, 1, 1, 0, 0, 1, 0, 1, 0, 0, 1, 1, 0, 1, 0, 1,
            ]
            .iter()
            .map(|&b| {
                if b == 1 {
                    (350.0, 1050.0)
                } else {
                    (1050.0, 350.0)
                }
            })
            .collect();
            v.last_mut().unwrap().1 = 10_000.0;
            v
        })
        .collect();
    let mut audio_rng = Rng(seed ^ 77);
    let voice12 = speech(12_000.0, 0.6, &mut audio_rng);
    let voice48 = speech(48_000.0, 0.6, &mut audio_rng);
    vec![
        (
            "OOK PWM",
            "OOK",
            ook(RATE, &pwm),
            16e3,
            20e3,
            Some(1e6 / 1400.0),
            None,
        ),
        (
            "2-FSK 9.6k ±9.6k",
            "2-FSK",
            fsk(RATE, 9600.0, &[-9600.0, 9600.0], &s2, None),
            40e3,
            40e3,
            Some(9600.0),
            Some(19_200.0),
        ),
        (
            "4-FSK 4.8k",
            "4-FSK",
            fsk(RATE, 4800.0, &[-7200.0, -2400.0, 2400.0, 7200.0], &s4, None),
            25e3,
            25e3,
            Some(4800.0),
            Some(4800.0),
        ),
        (
            "GFSK 38.4k h0.8",
            "GFSK",
            fsk(RATE, 38_400.0, &[-15_360.0, 15_360.0], &sg, Some(0.5)),
            60e3,
            60e3,
            Some(38_400.0),
            Some(30_720.0),
        ),
        (
            "MSK 9.6k",
            "MSK",
            fsk(RATE, 9600.0, &[-2400.0, 2400.0], &sm, None),
            12e3,
            15e3,
            Some(9600.0),
            Some(4800.0),
        ),
        (
            "BPSK 9.6k",
            "BPSK",
            linear(RATE, 9600.0, &mpsk(&mut rng, 2, 3000)),
            13e3,
            13e3,
            Some(9600.0),
            None,
        ),
        (
            "QPSK 9.6k",
            "QPSK",
            linear(RATE, 9600.0, &mpsk(&mut rng, 4, 3000)),
            13e3,
            13e3,
            Some(9600.0),
            None,
        ),
        (
            "8PSK 9.6k",
            "8PSK",
            linear(RATE, 9600.0, &mpsk(&mut rng, 8, 3000)),
            13e3,
            13e3,
            Some(9600.0),
            None,
        ),
        (
            "16QAM 9.6k",
            "16QAM",
            linear(RATE, 9600.0, &qam16(&mut rng, 3000)),
            13e3,
            13e3,
            Some(9600.0),
            None,
        ),
        (
            "AM voice",
            "AM",
            generate(Signal::Baseband(Baseband::am("am", &voice12, 3000.0)), 0.5),
            6e3,
            8e3,
            None,
            None,
        ),
        (
            "FM voice",
            "FM",
            generate(
                Signal::Baseband(Baseband::fm("fm", &voice48, 48_000.0, 5000.0, 3000.0, 0.0)),
                0.5,
            ),
            16e3,
            18e3,
            None,
            None,
        ),
        (
            "USB voice",
            "SSB",
            generate(
                Signal::Baseband(Baseband::ssb("usb", &voice12, 300.0, 3000.0, true)),
                0.5,
            ),
            3e3,
            4e3,
            None,
            None,
        ),
        (
            "OFDM 128/32",
            "OFDM",
            ofdm(&mut rng, 128, 32, 26, 1200),
            410e3,
            410e3,
            None,
            None,
        ),
        (
            "chirp 125k/1ms",
            "chirp",
            generate(
                Signal::Sweep {
                    from_hz: -62_500.0,
                    to_hz: 62_500.0,
                    period_s: 1e-3,
                },
                0.2,
            ),
            125e3,
            125e3,
            None,
            None,
        ),
        (
            "carrier",
            "CW carrier",
            generate(Signal::Carrier, 0.3),
            2e3,
            2e3,
            None,
            None,
        ),
    ]
}

#[test]
fn every_class_at_15_db() {
    let mut fails = Vec::new();
    for (name, want, sig, band, width, baud, shift) in cases(1) {
        let r = run(&sig, 15.0, band, width, 3);
        let mut why = Vec::new();
        if r.class != want {
            why.push(format!("class {} ({:.2})", r.class, r.confidence));
        }
        if let Some(b) = baud {
            match r.symbol_rate {
                Some(got) if (got / b - 1.0).abs() < 0.005 => {}
                got => why.push(format!("rate {got:?} not {b:.1}")),
            }
        }
        if let Some(s) = shift {
            match r.fsk_shift_hz {
                Some(got) if (got / s - 1.0).abs() < 0.03 => {}
                got => why.push(format!("shift {got:?} not {s:.0}")),
            }
        }
        if !why.is_empty() {
            fails.push(format!(
                "{name}: {}\n  {:?}\n  {:?}\n  methods {:?}",
                why.join(", "),
                r.evidence,
                r.alternatives,
                r.symbol_rate_methods
            ));
        }
    }
    assert!(fails.is_empty(), "\n{}", fails.join("\n"));
}

#[test]
fn ook_pwm_gives_its_bits_and_coding() {
    let (_, _, sig, band, width, ..) = cases(5).remove(0);
    let r = run(&sig, 15.0, band, width, 9);
    assert_eq!(r.class, "OOK");
    assert_eq!(r.coding.as_deref(), Some("PWM"), "{r:?}");
    // A short mark is 1 (the workbench's convention), as the pattern was made.
    assert_eq!(r.bits, "101100101110010100110101", "{:?}", r.evidence);
    assert_eq!(r.hex, "B2E535");
    assert!(
        r.burst_on_us.iter().any(|&u| (u - 350.0).abs() < 30.0)
            && r.burst_on_us.iter().any(|&u| (u - 1050.0).abs() < 50.0),
        "{:?}",
        r.burst_on_us
    );
}

#[test]
fn fsk_preamble_and_sync_word() {
    // 32 bits of 1010…, sync 0x2DD4, then a payload; 5 ms of silence either side.
    let mut bits: Vec<bool> = (0..32).map(|i| i % 2 == 0).collect();
    bits.extend((0..16).rev().map(|i| 0x2DD4u16 >> i & 1 == 1));
    let mut rng = Rng(42);
    bits.extend((0..200).map(|_| rng.bit()));
    let syms: Vec<usize> = bits.iter().map(|&b| usize::from(b)).collect();
    let mut sig = vec![Complex32::default(); 5000];
    sig.extend(fsk(
        RATE,
        38_400.0,
        &[-20_000.0, 20_000.0],
        &syms,
        Some(0.5),
    ));
    sig.extend(vec![Complex32::default(); 5000]);
    let r = run(&sig, 15.0, 80e3, 90e3, 4);
    assert!(r.class.contains("FSK"), "{} {:?}", r.class, r.evidence);
    assert_eq!(
        r.sync_word.as_deref(),
        Some("2DD4"),
        "{:?} {}",
        r.evidence,
        r.bits
    );
    assert!(
        r.preamble
            .as_deref()
            .is_some_and(|p| p.starts_with("1010… ×") || p.starts_with("0101… ×")),
        "{:?}",
        r.preamble
    );
    assert!(
        (r.duration_s - 250.0 / 38_400.0).abs() < 0.001,
        "{}",
        r.duration_s
    );
}

#[test]
fn noise_is_noise_like_or_unknown() {
    let mut rng = Rng(8);
    let iq: Vec<Complex32> = (0..200_000)
        .map(|_| Complex32::new(rng.gauss() as f32, rng.gauss() as f32))
        .collect();
    let r = analyse(&iq, 200_000.0, 433.92e6);
    assert!(r.class == "noise-like" || r.class == "unknown", "{r:?}");
    assert!(r.confidence <= 0.3, "{}", r.confidence);
    // Too short or empty never panics.
    assert_eq!(analyse(&iq[..10], 1e6, 0.0).class, "unknown");
    assert_eq!(analyse(&[], 1e6, 0.0).class, "unknown");
    let nan = vec![Complex32::new(f32::NAN, 0.0); 5000];
    let _ = analyse(&nan, 1e6, 0.0);
}

#[test]
fn plots_stay_within_their_limits() {
    let (_, _, sig, band, width, ..) = cases(2).remove(6);
    let r = run(&sig, 15.0, band, width, 3);
    let p = &r.plots;
    assert!(
        p.envelope.len() <= PLOT && p.inst_freq_hz.len() <= PLOT && p.inst_phase.len() <= PLOT + 1
    );
    assert!(!p.constellation.is_empty() && p.constellation.len() <= MAX_SYMBOLS);
    assert!(!p.eye.is_empty() && p.eye.iter().all(|t| t.len() == 64));
    assert_eq!(
        p.xn_spectra.iter().map(|x| x.0).collect::<Vec<_>>(),
        [1, 2, 4, 8]
    );
    assert!(!p.spectrum_db.is_empty() && p.spectrum_db.len() <= PLOT_SPECTRUM);
    assert!(
        !p.cyclo.is_empty()
            && !p.acf_ms.is_empty()
            && !p.freq_hist.is_empty()
            && !p.amp_hist.is_empty()
    );
    assert!(r.bits.len() <= MAX_SYMBOLS && !r.bits.is_empty());
    assert!(r.evm_pct.unwrap() < 20.0, "{r:?}");
    assert!(
        (r.centre_hz - (868e6 + OFF)).abs() < 300.0,
        "{}",
        r.centre_hz
    );
}

/// One second at 2 MS/s: a narrow GFSK signal and a wide OFDM one.
#[test]
fn fast_enough() {
    let mut rng = Rng(3);
    let s: Vec<usize> = (0..50_000).map(|_| usize::from(rng.bit())).collect();
    let narrow = fsk(2e6, 50_000.0, &[-25_000.0, 25_000.0], &s, Some(0.5));
    let wide = ofdm(&mut rng, 256, 64, 96, 6250);
    for (name, x) in [("narrow", narrow), ("wide", wide)] {
        let x: Vec<Complex32> = x
            .iter()
            .take(2_000_000)
            .map(|z| z + Complex32::new(0.05 * rng.gauss() as f32, 0.05 * rng.gauss() as f32))
            .collect();
        let t = std::time::Instant::now();
        let r = analyse(&x, 2e6, 0.0);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        eprintln!("{name}: {} in {ms:.0} ms", r.class);
        if !cfg!(debug_assertions) {
            assert!(ms < 300.0, "{name}: {ms:.0} ms");
        }
    }
}

/// The confusion matrix over SNRs and seeds: `cargo test --release -p sdr-ch-analyser confusion -- --ignored --nocapture`.
#[test]
#[ignore]
fn confusion() {
    let classes: Vec<&str> = cases(1).iter().map(|c| c.1).collect();
    for snr in [10.0, 15.0, 20.0] {
        let mut m: std::collections::BTreeMap<(String, String), usize> = Default::default();
        let mut got_classes: Vec<String> = Vec::new();
        for seed in 1..=5 {
            for (_, want, sig, band, width, ..) in cases(seed) {
                let r = run(&sig, snr, band, width, seed * 7);
                if !got_classes.contains(&r.class) {
                    got_classes.push(r.class.clone());
                }
                *m.entry((want.to_string(), r.class)).or_default() += 1;
            }
        }
        println!("\nSNR {snr} dB (rows: sent, columns: found; 5 each)");
        print!("{:>11}", "");
        for g in &got_classes {
            print!("{g:>11}");
        }
        println!();
        for c in &classes {
            print!("{c:>11}");
            for g in &got_classes {
                print!(
                    "{:>11}",
                    m.get(&(c.to_string(), g.clone())).copied().unwrap_or(0)
                );
            }
            println!();
        }
    }
}
