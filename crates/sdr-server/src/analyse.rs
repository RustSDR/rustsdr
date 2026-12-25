//! `rustsdr analyse`: find every emission in a recording, classify each one's modulation and
//! group them by emitter. Receive only: it reads the file and prints.

use sdr_ch_analyser::{detect, group, report};
use sdr_core::Complex32;
use sdr_dev_file::view;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct AnalyseArgs {
    /// An IQ recording (WAV, SigMF, cu8, cs8, cs16, cs32, cf32, cf64).
    file: String,
    /// Sample rate of a raw recording, e.g. 2M (not needed for WAV, SigMF or a name with "…sps").
    #[arg(long, value_parser = crate::source::parse_hz)]
    rate: Option<f64>,
    /// Centre frequency, e.g. 868M (otherwise from the file name or metadata).
    #[arg(long, value_parser = crate::source::parse_hz)]
    freq: Option<f64>,
    /// Sample format of a raw recording when the extension does not say: cu8, cs8, cs16, cs32, cf32, cf64.
    #[arg(long)]
    fmt: Option<String>,
    /// Print everything (emissions, reports with their plots, groups) as JSON.
    #[arg(long)]
    json: bool,
}

/// The most emissions analysed (strongest first).
const MAX_EMISSIONS: usize = 500;
/// The most spectrogram columns for the whole file.
const MAX_COLS: u64 = 8192;
/// The most seconds of one emission analysed.
const MAX_SECONDS: f64 = 2.0;

pub fn run(a: &AnalyseArgs, stop: &AtomicBool) -> Result<(), String> {
    lines(a, stop, &mut |l| println!("{l}"))
}

/// Every output line, handed to `out`.
fn lines(a: &AnalyseArgs, stop: &AtomicBool, out: &mut dyn FnMut(String)) -> Result<(), String> {
    let mut q = Vec::new();
    if let Some(r) = a.rate {
        q.push(format!("rate={r}"));
    }
    if let Some(f) = a.freq {
        q.push(format!("freq={f}"));
    }
    if let Some(f) = &a.fmt {
        q.push(format!("fmt={f}"));
    }
    let id = if q.is_empty() { a.file.clone() } else { format!("{}?{}", a.file, q.join("&")) };
    let mut rec = sdr_dev_file::FileDevices::default().recording(&id).map_err(|e| e.to_string())?;
    let (rate, freq) = (rec.rate, rec.freq);
    // Bins of about 2 kHz; every sample in some column, at most MAX_COLS columns.
    let fft = ((rate / 2000.0) as usize).clamp(256, 4096).next_power_of_two();
    let per = rec.len.div_ceil(fft as u64 * MAX_COLS).max(4);
    let step = fft as u64 * per;
    let cols = (rec.len / step) as usize;
    if cols < 3 {
        return Err(format!("{}: too short to analyse", a.file));
    }
    let spec = view::spectrogram_max(&mut rec, 0, step, cols, fft, per).map_err(|e| e.to_string())?;
    let (col_s, bin_hz) = (step as f64 / rate, rate / fft as f64);
    let mut emissions = detect::detect(&spec, col_s, bin_hz, freq - rate / 2.0);
    let dropped = emissions.len().saturating_sub(MAX_EMISSIONS);
    emissions.truncate(MAX_EMISSIONS);
    let mut reports = Vec::with_capacity(emissions.len());
    for e in &emissions {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if e.continuous && e.f_lo_hz <= freq && freq <= e.f_hi_hz && e.f_hi_hz - e.f_lo_hz <= 4.0 * bin_hz {
            reports.push(report::Report {
                centre_hz: freq,
                class: "unknown".into(),
                evidence: vec!["A steady line at the tuned frequency: the receiver's own DC offset, not a signal.".into()],
                ..Default::default()
            });
            continue;
        }
        // A little before and after, at most MAX_SECONDS.
        let pad = (2.0 * col_s).max(0.2 * (e.t1_s - e.t0_s));
        let t0 = (e.t0_s - pad).max(0.0);
        let len = ((e.t1_s + pad - t0).min(MAX_SECONDS) * rate) as usize;
        let mut iq = vec![Complex32::default(); len];
        let got = rec.read_at((t0 * rate) as u64, &mut iq).map_err(|e| e.to_string())?;
        iq.truncate(got);
        let centre = (e.f_lo_hz + e.f_hi_hz) / 2.0;
        let width = (e.f_hi_hz - e.f_lo_hz).max(2.0 * bin_hz);
        let (ch, ch_rate) = view::channel(&iq, rate, view::Channel { offset_hz: centre - freq, bandwidth_hz: 1.5 * width });
        let mut r = report::analyse(&ch, ch_rate, centre);
        // The radio's anti-alias filter cuts a signal at the band's edges: its shape is not its own.
        let edge = 0.02 * rate;
        if e.f_lo_hz < freq - rate / 2.0 + edge || e.f_hi_hz > freq + rate / 2.0 - edge {
            r.confidence = (r.confidence * 0.5 * 100.0).round() / 100.0;
            r.evidence.push("It lies at the edge of the recorded band, partly cut off by the radio's filter: the class is uncertain.".into());
        }
        reports.push(r);
    }
    emissions.truncate(reports.len());
    // A detection the closer look finds nothing in (no signal 6 dB over the noise in its band) goes.
    let keep: Vec<bool> = reports.iter().map(|r| !(r.class == "noise-like" && r.snr_db < 6.0)).collect();
    let weak = keep.iter().filter(|k| !**k).count();
    let mut k = keep.iter();
    emissions.retain(|_| *k.next().unwrap());
    let mut k = keep.iter();
    reports.retain(|_| *k.next().unwrap());
    let groups = group::group(&emissions, &reports);
    if a.json {
        let v = serde_json::json!({ "file": a.file, "rate_hz": rate, "freq_hz": freq, "emissions": emissions, "reports": reports, "groups": groups });
        out(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?);
        return Ok(());
    }
    out(format!("{} · {:.3} MHz · {:.3} MS/s · {:.1} s · {} emissions", rec.name, freq / 1e6, rate / 1e6, rec.len as f64 / rate, emissions.len()));
    if dropped > 0 {
        out(format!("({dropped} weaker emissions left out)"));
    }
    if weak > 0 {
        out(format!("({weak} detections with no signal in their band on a closer look left out)"));
    }
    out(format!("{:>4} {:>9} {:>9} {:>11} {:>8} {:>5}  {:<10} {:>4} {:>9} {:>8}  bits", "#", "start s", "dur ms", "MHz", "bw kHz", "SNR", "class", "conf", "baud", "shift"));
    let mut order: Vec<usize> = (0..emissions.len()).collect();
    order.sort_by(|&x, &y| emissions[x].t0_s.total_cmp(&emissions[y].t0_s));
    for &i in &order {
        out(row(i, &emissions[i], &reports[i]));
    }
    out(String::new());
    out(format!("{} groups", groups.len()));
    for g in &groups {
        let members: Vec<String> = g.members.iter().take(20).map(|m| (m + 1).to_string()).collect();
        out(format!("  {}  [{}{}]", g.label, members.join(" "), if g.members.len() > 20 { " …" } else { "" }));
    }
    Ok(())
}

fn row(i: usize, e: &detect::Emission, r: &report::Report) -> String {
    let dur = if e.continuous { "cont.".to_string() } else { format!("{:.1}", r.duration_s.min(e.t1_s - e.t0_s) * 1e3) };
    let baud = r.symbol_rate.map_or("-".into(), |b| format!("{b:.1}"));
    let shift = r.fsk_shift_hz.map_or("-".into(), |s| format!("{:.1}k", s / 1e3));
    let bits = if r.hex.is_empty() { String::new() } else { format!("0x{}", r.hex.chars().take(24).collect::<String>()) };
    let extra = [r.sync_word.as_ref().map(|s| format!("sync {s}")), r.coding.clone()].into_iter().flatten().collect::<Vec<_>>().join(", ");
    format!(
        "{:>4} {:>9.3} {:>9} {:>11.4} {:>8.1} {:>5.0}  {:<10} {:>4.2} {:>9} {:>8}  {bits}{}",
        i + 1,
        e.t0_s,
        dur,
        r.centre_hz / 1e6,
        r.obw99_hz / 1e3,
        r.snr_db,
        r.class,
        r.confidence,
        baud,
        shift,
        if extra.is_empty() { String::new() } else { format!(" ({extra})") }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// A cf32 file at 1 MS/s, 868 MHz: three 2-FSK bursts from one sender every 0.3 s with the
    /// same bits, and one OOK burst elsewhere, in noise.
    #[test]
    fn finds_classifies_and_groups() {
        let rate = 1e6;
        let mut x = 9u64;
        let mut u = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            ((x >> 11) as f64 + 1.0) / (1u64 << 53) as f64
        };
        let mut iq: Vec<Complex32> = (0..1_000_000).map(|_| Complex32::new((0.02 * (u() - 0.5)) as f32, (0.02 * (u() - 0.5)) as f32)).collect();
        let payload: Vec<bool> = (0..100).map(|_| u() < 0.5).collect();
        let bits: Vec<bool> = (0..32).map(|i| i % 2 == 0).chain((0..16).rev().map(|i| 0x2DD4u16 >> i & 1 == 1)).chain(payload).collect();
        let spb = rate / 20_000.0;
        for start in [0.1, 0.4, 0.7] {
            let (mut ph, s0) = (0.0f64, (start * rate) as usize);
            for k in 0..(bits.len() as f64 * spb) as usize {
                let f = if bits[(k as f64 / spb) as usize] { 120e3 + 20e3 } else { 120e3 - 20e3 };
                ph += TAU * f / rate;
                iq[s0 + k] += Complex32::from_polar(0.5, ph as f32);
            }
        }
        // OOK at -200 kHz: 20 marks of 300 µs every 1 ms.
        for k in 0..(0.02 * rate) as usize {
            if k % 1000 < 300 {
                iq[(0.85 * rate) as usize + k] += Complex32::from_polar(0.5, (TAU * -200e3 * k as f64 / rate) as f32);
            }
        }
        let path = std::env::temp_dir().join(format!("rustsdr-analyse-{}.cf32", std::process::id()));
        std::fs::write(&path, iq.iter().flat_map(|z| [z.re.to_le_bytes(), z.im.to_le_bytes()]).flatten().collect::<Vec<u8>>()).unwrap();
        let a = AnalyseArgs { file: path.to_string_lossy().into(), rate: Some(rate), freq: Some(868e6), fmt: None, json: false };
        let mut text = Vec::new();
        lines(&a, &AtomicBool::new(false), &mut |l| text.push(l)).unwrap();
        let all = text.join("\n");
        assert_eq!(all.matches("2-FSK").count() + all.matches("GFSK").count(), 4, "{all}");
        assert!(all.contains("OOK"), "{all}");
        assert!(all.contains("sync 2DD4"), "{all}");
        assert!(all.contains("868.12 MHz · 2-FSK · 20.0 kBd · 3× every 0.3 s · same bits"), "{all}");
        let a = AnalyseArgs { json: true, ..a };
        let mut json = Vec::new();
        lines(&a, &AtomicBool::new(false), &mut |l| json.push(l)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json.join("\n")).unwrap();
        assert_eq!(v["emissions"].as_array().unwrap().len(), 4);
        assert_eq!(v["groups"][0]["members"].as_array().unwrap().len(), 3);
        std::fs::remove_file(&path).ok();
    }
}
