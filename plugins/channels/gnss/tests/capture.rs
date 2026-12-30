//! Runs the receiver on a recorded L1 capture: `GNSS_CAPTURE=<file.cu8> GNSS_RATE=2048000
//! cargo test -p sdr-ch-gnss --test capture -- --ignored --nocapture`. Prints the acquisition of
//! every GPS PRN and the receiver's view every few seconds. `GALILEO_CODES` may name the downloaded
//! code table.

use num_complex::Complex32;
use sdr_ch_gnss::{Gnss, acquire, code};
use sdr_plugin_api::{ChannelOutput, RxChannel};

/// An RTL-SDR `.cu8` file as complex samples.
fn load(path: &str) -> Vec<Complex32> {
    let raw = std::fs::read(path).unwrap();
    raw.as_chunks::<2>().0.iter().map(|[i, q]| Complex32::new((*i as f32 - 127.5) / 128.0, (*q as f32 - 127.5) / 128.0)).collect()
}

#[test]
#[ignore = "needs a capture file"]
fn run_capture() {
    let path = std::env::var("GNSS_CAPTURE").expect("GNSS_CAPTURE");
    let fs: f64 = std::env::var("GNSS_RATE").map_or(2_048_000.0, |r| r.parse().unwrap());
    let iq = load(&path);
    let ms = (fs / 1000.0) as usize;
    println!("{:.1} s", iq.len() as f64 / fs);
    for prn in 1..=32u8 {
        let c = code::ca_code(prn);
        let a: Vec<String> = (0..5)
            .filter_map(|k| acquire::acquire(&iq[k * 1000 * ms..][..ms], fs, &c, 5000.0, 500.0))
            .map(|a| format!("{:5.0}/{:6.0}Hz γ{:.1} {:.0}dB", a.code_phase, a.doppler, a.metric, a.cn0))
            .collect();
        println!("G{prn:02} {}", a.join(" | "));
    }
    let e1: Vec<Vec<f32>> = std::env::var("GALILEO_CODES")
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().filter_map(|l| code::e1_from_hex(l.split_once(';')?.1.trim())).collect())
        .unwrap_or_default();
    let mut rx = Gnss::new(fs, None, false, e1);
    let mut out = ChannelOutput::default();
    for (i, chunk) in iq.chunks(ms * 10).enumerate() {
        rx.process(chunk, &mut out);
        if (i + 1) % 500 == 0 {
            for e in out.events.drain(..) {
                println!("{:.0} s {}", (i + 1) as f64 / 100.0, serde_json::to_string(&e.payload).unwrap());
            }
        }
        out.events.clear();
    }
}

/// Non-coherent acquisition over `k` code periods from `start`: (code phase, Doppler, peak/mean).
fn deep(iq: &[Complex32], fs: f64, c: &code::Code, start: usize, k: usize, span: f64, step: f64) -> (usize, f64, f32) {
    use rustfft::FftPlanner;
    let rep = c.replica(fs);
    let n = rep.len();
    let mut p = FftPlanner::<f32>::new();
    let (fwd, inv) = (p.plan_fft_forward(n), p.plan_fft_inverse(n));
    let mut cf: Vec<Complex32> = rep.iter().map(|&x| Complex32::new(x, 0.0)).collect();
    fwd.process(&mut cf);
    let (mut best, mut sum, mut cnt) = ((0, 0.0, 0.0f32), 0.0f64, 0usize);
    let mut d = -span;
    while d <= span {
        let mut acc = vec![0.0f32; n];
        for j in 0..k {
            let s = start + j * n;
            let mut x: Vec<Complex32> = (0..n)
                .map(|i| {
                    let ph = -std::f64::consts::TAU * d * (s + i) as f64 / fs;
                    iq[s + i] * Complex32::new(ph.cos() as f32, ph.sin() as f32)
                })
                .collect();
            fwd.process(&mut x);
            for (a, b) in x.iter_mut().zip(&cf) {
                *a *= b.conj();
            }
            inv.process(&mut x);
            for (a, v) in acc.iter_mut().zip(&x) {
                *a += v.norm_sqr();
            }
        }
        for (i, &v) in acc.iter().enumerate() {
            sum += v as f64;
            cnt += 1;
            if v > best.2 {
                best = (i, d, v);
            }
        }
        d += step;
    }
    (best.0, best.1, best.2 / (sum / cnt as f64) as f32)
}

#[test]
#[ignore = "needs a capture file"]
fn deep_search() {
    let path = std::env::var("GNSS_CAPTURE").expect("GNSS_CAPTURE");
    let fs: f64 = std::env::var("GNSS_RATE").map_or(2_048_000.0, |r| r.parse().unwrap());
    let span: f64 = std::env::var("GNSS_SPAN").map_or(10_000.0, |r| r.parse().unwrap());
    let iq = load(&path);
    let mut rows: Vec<(f32, String)> = (1..=32u8)
        .map(|prn| {
            let c = code::ca_code(prn);
            let a = deep(&iq, fs, &c, 0, 10, span, 250.0);
            let b = deep(&iq, fs, &c, (20.0 * fs) as usize, 10, span, 250.0);
            (a.2.min(b.2), format!("G{prn:02} t0: {:5} {:7.0} Hz {:5.1}x   t20: {:5} {:7.0} Hz {:5.1}x", a.0, a.1, a.2, b.0, b.1, b.2))
        })
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    for r in rows {
        println!("{}", r.1);
    }
}
