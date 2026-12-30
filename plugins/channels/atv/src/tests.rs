//! Synthetic test card → composite video with full sync (BT.470 timing) → FM / AM → IQ + noise → decode.

use super::*;
use synth::{Image, Pattern, Rng};

/// EBU 75 % colour bars (top), grey ramp (middle), white box on black (bottom). `u`, `v` in 0..1.
fn card(u: f64, v: f64) -> [f64; 3] {
    if v < 0.4 {
        let i = ((u * 8.0) as usize).min(7);
        let on = |set: &[usize]| if set.contains(&i) { 0.75 } else { 0.0 };
        [on(&[0, 1, 4, 5]), on(&[0, 1, 2, 3]), on(&[0, 2, 4, 6])]
    } else if v < 0.6 {
        [u; 3]
    } else if (0.35..0.65).contains(&u) && (0.7..0.9).contains(&v) {
        [1.0; 3]
    } else {
        [0.0; 3]
    }
}

fn luma([r, g, b]: [f64; 3]) -> f64 {
    0.299 * r + 0.587 * g + 0.114 * b
}

/// The test card as an image the size of the decoded frame.
fn card_image(std: &Std) -> Image {
    let (w, h) = (MAX_W, 2 * std.rows_per_field);
    let px = (0..w * h)
        .map(|i| {
            card(
                ((i % w) as f64 + 0.5) / w as f64,
                ((i / w) as f64 + 0.5) / h as f64,
            )
            .map(|c| c as f32)
        })
        .collect();
    Image { w, h, px }
}

fn standard(std: &Std) -> Standard {
    if std.pal {
        Standard::S625
    } else {
        Standard::S525
    }
}

/// `seconds` of `img` as IQ at `fs`: FM (sync tip at -dev, white at +dev) or negative AM-VSB on a
/// carrier 3 kHz off, with complex noise at `cnr_db`.
#[allow(clippy::too_many_arguments)]
fn signal(
    img: &Image,
    std: &Std,
    fs: f64,
    seconds: f64,
    am: bool,
    dev: f64,
    colour: bool,
    cnr_db: f64,
) -> Vec<Complex32> {
    let video = synth::composite(img, standard(std), colour, fs, seconds);
    let mut iq: Vec<Complex32> = if am {
        synth::am_vsb(&video, fs)
            .into_iter()
            .enumerate()
            .map(|(n, x)| {
                0.75 * x * Complex32::from_polar(1.0, (TAU * 3_000.0 * n as f64 / fs + 0.7) as f32)
            })
            .collect()
    } else {
        synth::fm(&video, fs, dev)
    };
    synth::add_noise(&mut iq, cnr_db, &mut Rng(0x9E37_79B9_7F4A_7C15));
    iq
}

fn decode(settings: Settings, fs: f64, iq: &[Complex32]) -> (Vec<Value>, Value) {
    let mut ch = Atv::new(settings, fs);
    let mut out = ChannelOutput::default();
    for c in iq.chunks(50_000) {
        ch.process(c, &mut out);
    }
    let of = |k: &str| {
        out.events
            .iter()
            .filter(|e| e.kind == k)
            .map(|e| e.payload.clone())
            .collect::<Vec<_>>()
    };
    (of("video"), of("atv_status").pop().expect("status"))
}

fn unbase64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    } as u32;
    let mut out = Vec::new();
    for ch in s.as_bytes().chunks(4) {
        let n = ch
            .iter()
            .take_while(|&&c| c != b'=')
            .fold(0, |acc, &c| acc << 6 | val(c))
            << (6 * ch.iter().filter(|&&c| c == b'=').count());
        let k = ch.iter().filter(|&&c| c != b'=').count() - 1;
        out.extend((0..k).map(|i| (n >> (16 - 8 * i)) as u8));
    }
    out
}

struct Frame {
    w: usize,
    h: usize,
    rgb: bool,
    px: Vec<u8>,
}

fn frame(v: &Value) -> Frame {
    let f = Frame {
        w: v["width"].as_u64().unwrap() as usize,
        h: v["height"].as_u64().unwrap() as usize,
        rgb: v["format"] == "rgb8",
        px: unbase64(v["pixels_b64"].as_str().unwrap()),
    };
    assert_eq!(f.px.len(), f.w * f.h * if f.rgb { 3 } else { 1 });
    f
}

impl Frame {
    fn at(&self, x: usize, y: usize) -> [f64; 3] {
        let i = y * self.w + x;
        if self.rgb {
            [0, 1, 2].map(|c| self.px[3 * i + c] as f64 / 255.0)
        } else {
            [self.px[i] as f64 / 255.0; 3]
        }
    }

    /// Mean absolute luma error against the card, ignoring a thin border.
    fn mae(&self) -> f64 {
        let (mut sum, mut n) = (0.0, 0);
        for y in 8..self.h - 8 {
            for x in self.w / 20..self.w - self.w / 20 {
                let want = luma(card(
                    (x as f64 + 0.5) / self.w as f64,
                    (y as f64 + 0.5) / self.h as f64,
                ));
                sum += (luma(self.at(x, y)) - want).abs();
                n += 1;
            }
        }
        sum / n as f64
    }
}

fn check(std: &Std, fs: f64, am: bool, max_mae: f64) {
    let dev = (0.35 * fs).min(3e6);
    let iq = signal(
        &card_image(std),
        std,
        fs,
        0.4,
        am,
        dev,
        false,
        if am { 30.0 } else { 20.0 },
    );
    let settings = Settings {
        demod: if am { Demod::Am } else { Demod::Fm },
        fm_deviation_hz: dev,
        ..Default::default()
    };
    let (videos, status) = decode(settings, fs, &iq);
    let label = format!(
        "{} at {} MS/s {}",
        std.name,
        fs / 1e6,
        if am { "AM" } else { "FM" }
    );
    assert_eq!(status["standard"], std.name, "{label}: {status}");
    assert_eq!(status["h_locked"], true, "{label}: {status}");
    assert_eq!(status["v_locked"], true, "{label}: {status}");
    let line_hz = 1e6 / std.line_us;
    assert!(
        (status["line_hz"].as_f64().unwrap() - line_hz).abs() < 5.0,
        "{label}: {status}"
    );
    assert!(videos.len() >= 2, "{label}: {} frames", videos.len());
    let f = frame(videos.last().unwrap());
    assert_eq!(f.h, 2 * std.rows_per_field);
    assert_eq!(
        f.w,
        ((std.active_us * fs / 1e6).round() as usize).min(MAX_W)
    );
    let mae = f.mae();
    eprintln!("{label}: {}x{} MAE {mae:.4} status {status}", f.w, f.h);
    assert!(mae < max_mae, "{label}: MAE {mae}");
}

#[test]
fn decodes_625_fm_and_am_at_8_msps() {
    check(&S625, 8e6, false, 0.04);
    check(&S625, 8e6, true, 0.04);
}

#[test]
fn decodes_525_fm_and_am_at_8_msps() {
    check(&S525, 8e6, false, 0.04);
    check(&S525, 8e6, true, 0.04);
}

#[test]
fn decodes_low_resolution_at_2_4_msps() {
    for std in [&S625, &S525] {
        check(std, 2.4e6, false, 0.06);
        check(std, 2.4e6, true, 0.06);
    }
}

/// Round trip: EBU bars → composite → FM → decoder; each bar's mean colour comes back.
fn check_colour(std: &Std) {
    let fs = 20e6;
    let bars = Image::pattern(Pattern::Bars, 720, 576);
    let iq = signal(&bars, std, fs, 0.3, false, 6e6, true, 25.0);
    let (videos, status) = decode(Settings::default(), fs, &iq);
    assert_eq!(status["colour"], true, "{status}");
    assert_eq!(status["standard"], std.name, "{status}");
    let f = frame(videos.last().unwrap());
    assert!(f.rgb && f.w == MAX_W);
    for bar in 0..8 {
        let want = bars.px[bar * 90 + 45].map(|c| c as f64);
        let (mut got, mut n) = ([0.0; 3], 0.0);
        for y in (f.h / 10)..(f.h * 9 / 10) {
            for x in (f.w * (4 * bar + 1) / 32)..(f.w * (4 * bar + 3) / 32) {
                let p = f.at(x, y);
                (0..3).for_each(|c| got[c] += p[c]);
                n += 1.0;
            }
        }
        let got = got.map(|g| g / n);
        let err = (0..3).map(|c| (got[c] - want[c]).abs()).fold(0.0, f64::max);
        eprintln!("{} bar {bar}: want {want:.2?} got {got:.2?}", std.name);
        assert!(
            err < 0.08,
            "{} bar {bar}: want {want:?} got {got:?}",
            std.name
        );
    }
}

#[test]
fn decodes_pal_colour_at_20_msps() {
    check_colour(&S625);
}

#[test]
fn decodes_ntsc_colour_at_20_msps() {
    check_colour(&S525);
}

/// SECAM bars: on a D'R line and the D'B line after it, each bar's subcarrier sits at its rest
/// frequency plus the nominal deviation times D' (the pre-emphasis has settled mid-bar), and the back
/// porch carries the rest frequency that identifies the line.
#[test]
fn secam_bars_frequency_per_line() {
    let fs = 20e6;
    let bars = Image::pattern(Pattern::Bars, 720, 576);
    let (l, us) = (64e-6, 1e-6);
    let video = synth::secam(&bars, fs, 0.01);
    let mono = synth::composite(&bars, Standard::S625, false, fs, 0.01);
    let chroma: Vec<f64> = video.iter().zip(&mono).map(|(a, b)| (a - b) as f64).collect();
    // Peak of the Hann-windowed spectrum between `a` and `b` µs into line `k`, on a 1 kHz grid.
    let freq = |k: usize, a: f64, b: f64| {
        let (n0, n1) = (((k as f64 * l + a * us) * fs) as usize, ((k as f64 * l + b * us) * fs) as usize);
        let m = (n1 - n0) as f64;
        (3_700..5_000)
            .map(|khz| {
                let f = khz as f64 * 1e3;
                let z: Complex32 = (n0..n1)
                    .map(|n| {
                        let w = 0.5 - 0.5 * (TAU * (n - n0) as f64 / m).cos();
                        Complex32::from_polar((w * chroma[n]) as f32, (-TAU * f * n as f64 / fs) as f32)
                    })
                    .sum();
                (z.norm(), f)
            })
            .fold((0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a })
            .1
    };
    for k in [100, 101] {
        let r = k % 2;
        let back = freq(k, 5.8, 10.3);
        assert!((back - synth::SECAM_F0[r]).abs() < 15e3, "line {k}: back porch {back}");
        for bar in 0..8 {
            let [cr, cg, cb] = bars.px[bar * 90 + 45].map(|c| c as f64);
            let y = 0.299 * cr + 0.587 * cg + 0.114 * cb;
            let want = if r == 0 { 4_406_250.0 - 280e3 * 1.902 * (cr - y) } else { 4.25e6 + 230e3 * 1.505 * (cb - y) };
            let a = 10.5 + 6.5 * bar as f64;
            let got = freq(k, a + 2.5, a + 6.0);
            assert!((got - want).abs() < 20e3, "line {k} bar {bar}: {got} vs {want}");
        }
    }
    // Nothing during sync and the front porch.
    assert!(chroma[(100.0 * l * fs) as usize..][..(4.7 * us * fs) as usize].iter().all(|c| c.abs() < 1e-6));
}

/// A SECAM picture through the receiver: no PAL burst is taken from its back porch, so it shows in
/// black and white with each bar's luma.
#[test]
fn secam_shows_in_black_and_white() {
    let fs = 20e6;
    let bars = Image::pattern(Pattern::Bars, 720, 576);
    let mut iq = synth::fm(&synth::secam(&bars, fs, 0.3), fs, 6e6);
    synth::add_noise(&mut iq, 25.0, &mut Rng(3));
    let (videos, status) = decode(Settings::default(), fs, &iq);
    assert_eq!((&status["standard"], &status["colour"]), (&"625/50".into(), &false.into()), "{status}");
    let f = frame(videos.last().unwrap());
    assert!(!f.rgb);
    for bar in 0..8 {
        let want = luma(bars.px[bar * 90 + 45].map(|c| c as f64));
        let (mut got, mut n) = (0.0, 0.0);
        for y in (f.h / 10)..(f.h * 9 / 10) {
            for x in (f.w * (4 * bar + 1) / 32)..(f.w * (4 * bar + 3) / 32) {
                got += f.at(x, y)[0];
                n += 1.0;
            }
        }
        assert!((got / n - want).abs() < 0.05, "bar {bar}: {} vs {want}", got / n);
    }
}

#[test]
fn colour_off_gives_gray_and_forced_standard_holds() {
    // Monochrome card with colour off: gray8 even though the decoder could do colour at this rate.
    let fs = 8e6;
    let iq = signal(&card_image(&S625), &S625, fs, 0.3, false, 3e6, false, 30.0);
    let s = Settings {
        standard: Standard::S625,
        colour: false,
        fm_deviation_hz: 3e6,
        ..Default::default()
    };
    let (videos, status) = decode(s, fs, &iq);
    assert_eq!(status["standard"], "625/50");
    assert!(!frame(videos.last().unwrap()).rgb);
    assert!(base64(b"ab") == "YWI=" && base64(b"abc") == "YWJj" && unbase64("YWI=") == b"ab");
}

#[test]
fn noise_alone_does_not_lock() {
    let mut rng = Rng(7);
    let iq: Vec<Complex32> = (0..2_400_000)
        .map(|_| Complex32::new(rng.gauss() as f32, rng.gauss() as f32))
        .collect();
    let (_, status) = decode(Settings::default(), 8e6, &iq);
    assert_eq!(status["h_locked"], false, "{status}");
    assert_eq!(status["standard"], Value::Null);
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&AtvPlugin);
}

/// Throughput with the defaults (matched filter, noise reduction, 6.5 MHz sound from 14 MS/s up):
/// `cargo test --release -p sdr-ch-atv -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_realtime() {
    for (fs, colour) in [(8e6, false), (14e6, true), (20e6, true)] {
        let iq = signal(
            &card_image(&S625),
            &S625,
            fs,
            1.0,
            false,
            (0.35 * fs).min(6e6),
            colour,
            25.0,
        );
        // Best of three: other work on the machine only ever slows a run down.
        let el = (0..3)
            .map(|_| {
                let mut ch = Atv::new(Settings::default(), fs);
                let mut out = ChannelOutput::default();
                let t0 = std::time::Instant::now();
                for c in iq.chunks(65_536) {
                    ch.process(c, &mut out);
                }
                t0.elapsed().as_secs_f64()
            })
            .fold(f64::MAX, f64::min);
        eprintln!(
            "1 s of {} MS/s (colour {colour}) decoded in {el:.3} s",
            fs / 1e6
        );
        assert!(el < 1.0, "not real time at {} MS/s: {el} s", fs / 1e6);
    }
}

#[test]
fn patterns_and_composite_levels() {
    let bars = Image::pattern(Pattern::Bars, 80, 10);
    assert_eq!(bars.px[5], [1.0; 3]);
    assert_eq!(bars.px[15], [0.75, 0.75, 0.0]); // yellow
    assert_eq!(bars.px[65], [0.0, 0.0, 0.75]); // blue
    // The name shows up as white letters in the card's black box, and only when there is one.
    let lit = |name| {
        let c = Image::pattern(Pattern::Card(name), 400, 300);
        (92..136)
            .flat_map(|y| (100..300).map(move |x| (x, y)))
            .filter(|&(x, y)| c.px[y * 400 + x] == [1.0; 3])
            .count()
    };
    assert!(lit("RUSTSDR") > 1000 && lit("") == 0, "{}", lit("RUSTSDR"));
    let white = |p| {
        let im = Image::pattern(p, 320, 240);
        im.px.iter().filter(|c| c[0] > 0.99).count() as f64 / im.px.len() as f64
    };
    assert!((0.05..0.3).contains(&white(Pattern::Crosshatch)));
    let mb = Image::pattern(Pattern::Multiburst, 720, 4);
    assert!(mb.px.iter().any(|c| c[0] > 0.85) && mb.px.iter().any(|c| c[0] < 0.15));
    let grey = Image::pattern(Pattern::Grey, 110, 2);
    assert_eq!(grey.px[110 + 105], [1.0; 3]);
    // Line 100 of 625 at 10 MS/s: sync tip, blanking, then picture.
    let v = synth::composite(&bars, Standard::S625, false, 10e6, 0.02);
    let at = |us: f64| v[(99.0 * 640.0 + us * 10.0) as usize];
    assert!(at(2.0).abs() < 1e-6, "{}", at(2.0));
    assert!((at(7.0) - 0.3).abs() < 0.01 && (at(15.0) - 1.0).abs() < 1e-6);
    // FM: blanking sits at 0.3 of the way from -dev to +dev.
    let iq = synth::fm(&v, 10e6, 1e6);
    let f = (iq[99 * 640 + 71] * iq[99 * 640 + 70].conj()).arg() as f64 * 10e6 / TAU;
    assert!((f + 0.4e6).abs() < 1e3, "{f}");
}

/// FPV-like FM at 20 MS/s, 5 MHz deviation: `good_s` at 25 dB CNR to lock, then `weak_s` at `cnr_db`.
fn fading(fs: f64, cnr_db: f64, good_s: f64, weak_s: f64) -> Vec<Complex32> {
    let video = synth::composite(
        &card_image(&S625),
        Standard::S625,
        false,
        fs,
        good_s + weak_s,
    );
    let mut iq = synth::fm(&video, fs, 5e6);
    let n = (good_s * fs) as usize;
    let mut rng = Rng(11);
    synth::add_noise(&mut iq[..n], 25.0, &mut rng);
    synth::add_noise(&mut iq[n..], cnr_db, &mut rng);
    iq
}

/// (h and v locked at the end, MAE of the last frame) with the weak-signal path on or off.
fn run(s: Settings, fs: f64, iq: &[Complex32], mf: bool) -> (bool, f64) {
    let mut ch = Atv::new(s, fs);
    ch.mf = mf;
    let mut out = ChannelOutput::default();
    for c in iq.chunks(65_536) {
        ch.process(c, &mut out);
    }
    let st = ch.status();
    let video = out.events.iter().rev().find(|e| e.kind == "video").unwrap();
    (
        st["h_locked"] == true && st["v_locked"] == true,
        frame(&video.payload).mae(),
    )
}

/// Locks at 25 dB, then the signal fades to 2 dB CNR (over 20 MHz): the plain slicer loses lock
/// below about 5 dB, the matched filter keeps it down to about 0 dB.
#[test]
fn matched_filter_holds_lock_at_low_snr() {
    let fs = 20e6;
    let iq = fading(fs, 2.0, 0.15, 0.4);
    let s = Settings {
        nr_frames: 1,
        ..Default::default()
    };
    let (classic, mae_c) = run(s.clone(), fs, &iq, false);
    let (matched, mae_m) = run(s, fs, &iq, true);
    eprintln!("2 dB: slicer locked {classic} MAE {mae_c:.3}, matched {matched} MAE {mae_m:.3}");
    assert!(!classic && matched && mae_m < 0.25 && mae_m < mae_c);
}

/// At 3 dB a static picture is mostly noise; averaging 4 frames takes a good part of it away.
#[test]
fn temporal_noise_reduction() {
    let fs = 20e6;
    let iq = fading(fs, 3.0, 0.15, 0.4);
    let mae = |n| {
        run(
            Settings {
                nr_frames: n,
                ..Default::default()
            },
            fs,
            &iq,
            true,
        )
        .1
    };
    let (m1, m4) = (mae(1), mae(4));
    eprintln!("3 dB: MAE {m1:.3} without, {m4:.3} over 4 frames");
    assert!(m4 < 0.7 * m1, "{m1} {m4}");
}

/// The carrier vanishes for 0.3 ms (about 5 lines) every 3.1 ms: concealed lines repeat the last
/// frame, so the picture stays close to the card; the plain decoder draws noise there.
#[test]
fn dropouts_are_concealed() {
    let fs = 20e6;
    let video = synth::composite(&card_image(&S625), Standard::S625, false, fs, 0.6);
    let mut iq = synth::fm(&video, fs, 5e6);
    synth::dropouts(
        &mut iq[(0.1 * fs) as usize..],
        (3.1e-3 * fs) as usize,
        (0.3e-3 * fs) as usize,
    );
    synth::add_noise(&mut iq, 20.0, &mut Rng(5));
    let s = Settings {
        nr_frames: 1,
        ..Default::default()
    };
    let (locked_c, mae_c) = run(s.clone(), fs, &iq, false);
    let (locked_m, mae_m) = run(s, fs, &iq, true);
    eprintln!(
        "dropouts: plain locked {locked_c} MAE {mae_c:.3}, concealed {locked_m} MAE {mae_m:.3}"
    );
    assert!(
        locked_m && mae_m < 0.06 && mae_m < 0.6 * mae_c,
        "{mae_c} {mae_m}"
    );
}

/// A pre-emphasised transmitter: with de-emphasis on, edges and levels come back.
#[test]
fn deemphasis_restores_preemphasised_video() {
    assert_eq!(Settings::default().fm_deviation_hz, 5e6);
    let fs = 20e6;
    let mut video = synth::composite(&card_image(&S625), Standard::S625, false, fs, 0.4);
    synth::pre_emphasis(&mut video, fs);
    let mut iq = synth::fm(&video, fs, 2e6);
    synth::add_noise(&mut iq, 15.0, &mut Rng(3));
    let mae = |deemphasis| {
        let s = Settings {
            deemphasis,
            ..Default::default()
        };
        let (locked, mae) = run(s, fs, &iq, true);
        assert!(locked);
        mae
    };
    let (off, on) = (mae(false), mae(true));
    eprintln!("pre-emphasised: MAE {off:.3} plain, {on:.3} de-emphasised");
    assert!(on < 0.04 && on < 0.7 * off, "{off} {on}");
}

/// FM sound on a subcarrier at `fsc` carrying 1 kHz at ±50 kHz (or none): the audio's 1 kHz
/// amplitude and the RMS of what is left.
fn sound(fs: f64, fsc: f64, present: bool) -> Option<(f64, f64, f64)> {
    let mut video = synth::composite(&card_image(&S625), Standard::S625, false, fs, 0.5);
    if present {
        synth::sound_subcarrier(&mut video, fs, fsc, 0.1, 50e3, 1e3);
    }
    let mut iq = synth::fm(&video, fs, 5e6);
    synth::add_noise(&mut iq, 15.0, &mut Rng(9));
    let s = Settings {
        audio_subcarrier_hz: fsc,
        ..Default::default()
    };
    let mut ch = Atv::new(s, fs);
    let mut out = ChannelOutput::default();
    for c in iq.chunks(65_536) {
        ch.process(c, &mut out);
    }
    ch.audio_rate()?;
    let st = ch.status();
    assert_eq!(st["h_locked"], true);
    let video = out.events.iter().rev().find(|e| e.kind == "video").unwrap();
    let mae = frame(&video.payload).mae();
    let a = &out.audio[out.audio.len() / 2..];
    let (mut zs, mut zc) = (0.0, 0.0);
    for (n, &x) in a.iter().enumerate() {
        let ph = TAU * 1e3 * n as f64 / AUDIO_RATE;
        zs += x as f64 * ph.sin();
        zc += x as f64 * ph.cos();
    }
    let (zs, zc) = (2.0 * zs / a.len() as f64, 2.0 * zc / a.len() as f64);
    let rest = a
        .iter()
        .enumerate()
        .map(|(n, &x)| {
            let ph = TAU * 1e3 * n as f64 / AUDIO_RATE;
            (x as f64 - zs * ph.sin() - zc * ph.cos()).powi(2)
        })
        .sum::<f64>()
        / a.len() as f64;
    Some((zs.hypot(zc), rest.sqrt(), mae))
}

#[test]
fn sound_subcarrier_to_audio() {
    for (fs, fsc) in [(20e6, 6.5e6), (14e6, 6.0e6), (14e6, 5.5e6)] {
        let (amp, rest, mae) = sound(fs, fsc, true).unwrap();
        eprintln!(
            "{fsc} Hz at {fs}: 1 kHz amplitude {amp:.3}, rest {rest:.4}, picture MAE {mae:.3}"
        );
        assert!((0.4..0.55).contains(&amp) && rest < 0.05, "{amp} {rest}");
        assert!(mae < 0.035, "{mae}");
        // No subcarrier: silence.
        let (amp, rest, _) = sound(fs, fsc, false).unwrap();
        assert!(amp == 0.0 && rest == 0.0, "{amp} {rest}");
    }
    // 8 MS/s cannot carry 6.5 MHz: no audio.
    assert!(sound(8e6, 6.5e6, true).is_none());
}
