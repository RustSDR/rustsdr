//! `rustsdr activity`: sweep a range again and again and log each signal once, when it ends.

use crate::power::{parse_duration, parse_range, utc};
use crate::source::{SourceArgs, open_device, parse_hz};
use sdr_session::activity::{drone_bands, Signal, Tracker, drone_band_warning};
use sdr_session::classify::Links;
use sdr_session::sweep::{Integration, SweepConfig, Sweeper};
use sdr_session::watch::{CSV_HEADER, History, PERIODS, Rollup, measure};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Debug)]
pub enum Format {
    /// `start UTC  MHz  width kHz  peak dB  duration s`, aligned.
    Text,
    /// Header line, then `start_utc,mhz,width_khz,peak_db,duration_s`.
    Csv,
}

#[derive(clap::Args, Clone)]
pub struct ActivityArgs {
    /// rtlsdr, hackrf, msi2500 (or `driver:ID`), `rtltcp://HOST:PORT` or `demo`.
    #[arg(long, short, default_value = "rtlsdr")]
    pub device: String,
    /// Range to watch, e.g. `430M:440M`. Not needed with `--band`.
    #[arg(long, short, required_unless_present = "band")]
    pub freq: Option<String>,
    /// Drone-links mode on a band preset: 433, 868, 915, 1.2G, 2.4G, 5.8G or 5.8G-low. Implies `--drone-links`.
    #[arg(long, conflicts_with = "freq")]
    pub band: Option<String>,
    /// Drone-links mode: take a short IQ snippet at each new signal and label it (FHSS, LoRa,
    /// OFDM, analog FPV video, Wi-Fi or unknown, with a confidence). Labels are hints, not proof.
    /// Receive only. Adds a `hint` column.
    #[arg(long)]
    pub drone_links: bool,
    /// Drone links: stay this many seconds (0.1–0.5) on each new narrow signal to measure its
    /// packet and hop rate, which also firms up the label. Slows the sweep.
    #[arg(long)]
    pub dwell: Option<f64>,
    /// Sample rate, e.g. 2.4M.
    #[arg(long, short, value_parser = parse_hz)]
    pub rate: Option<f64>,
    /// Tuner gain in dB, or `auto`.
    #[arg(long, short)]
    pub gain: Option<String>,
    /// Frequency correction in ppm (devices with a `ppm` setting).
    #[arg(long, short, allow_negative_numbers = true)]
    pub ppm: Option<f64>,
    /// Any device setting as key=value.
    #[arg(long = "set", value_name = "KEY=VALUE")]
    pub sets: Vec<String>,
    /// FFT size per hop; each bin is rate/bins wide.
    #[arg(long, short, default_value_t = 512)]
    pub bins: usize,
    /// dB above the noise floor that counts as a signal.
    #[arg(long, default_value_t = 10.0)]
    pub threshold: f32,
    /// Seconds a signal may be absent before it counts as ended.
    #[arg(long, default_value_t = 3.0)]
    pub gap: f64,
    /// Stop after this long, e.g. 90s, 5m, 2h, 1d. Default: until Ctrl-C.
    #[arg(long, short, value_parser = parse_duration)]
    pub elapsed: Option<f64>,
    /// How each signal is written: text lines, CSV or JSON lines.
    #[arg(long, value_enum, default_value = "text")]
    pub format: Format,
    /// Instead of signals, write the whole range's activity per period: 1s, 1m or 1h (busy %,
    /// peak and mean level, transmissions). CSV columns: item,period_s,start_unix,sweeps,busy_sweeps,busy_pct,peak_db,mean_db,transmissions.
    #[arg(long, value_parser = ["1s", "1m", "1h"])]
    pub rollup: Option<String>,
    /// Output file. Default: stdout.
    #[arg(long, short)]
    pub out: Option<PathBuf>,
}

fn rollup_line(r: &Rollup, item: &str, period: f64, format: Format) -> String {
    match format {
        Format::Csv => r.csv(item, period),
        Format::Text => {
            let (d, t) = utc(SystemTime::UNIX_EPOCH + Duration::from_secs_f64(r.start_s.max(0.0)));
            format!("{d} {t} UTC  busy {:5.1} %  peak {:6.1} dB  mean {:6.1} dB  {} tx", 100.0 * r.busy_share(), r.peak_db, r.mean_db(), r.transmissions)
        }
    }
}

fn line(s: &Signal, format: Format, links: bool) -> String {
    let (d, t) = utc(SystemTime::UNIX_EPOCH + Duration::from_secs_f64(s.start_s.max(0.0)));
    let (mhz, khz, db, dur) = (s.center_hz() / 1e6, s.width_hz() / 1e3, s.peak_db, s.duration_s());
    let hint = s.hint.as_ref().map_or("not classified".into(), |h| h.text());
    match (format, links) {
        (Format::Text, false) => format!("{d} {t} UTC  {mhz:11.6} MHz  {khz:7.1} kHz  {db:6.1} dB  {dur:7.1} s"),
        (Format::Csv, false) => format!("{d} {t},{mhz:.6},{khz:.1},{db:.1},{dur:.1}"),
        (Format::Text, true) => format!("{d} {t} UTC  {mhz:11.6} MHz  {khz:7.1} kHz  {db:6.1} dB  {dur:7.1} s  {hint}"),
        (Format::Csv, true) => format!("{d} {t},{mhz:.6},{khz:.1},{db:.1},{dur:.1},{hint}"),
    }
}

pub fn run(a: &ActivityArgs, stop: &AtomicBool) -> Result<(), String> {
    let mut sets = a.sets.clone();
    sets.extend(a.ppm.map(|p| format!("ppm={p}")));
    let mut dev = open_device(&SourceArgs { device: a.device.clone(), freq: None, rate: a.rate, gain: a.gain.clone(), sets })?;
    let links = a.drone_links || a.band.is_some();
    let (from, to) = match (&a.band, &a.freq) {
        (Some(b), _) => drone_bands()
            .iter()
            .find(|p| p.0.eq_ignore_ascii_case(b))
            .map(|p| (p.2, p.3))
            .ok_or_else(|| format!("unknown band {b}; use one of {}", drone_bands().iter().map(|p| p.0).collect::<Vec<_>>().join(", ")))?,
        (None, Some(f)) => parse_range(f)?,
        (None, None) => return Err("give --freq or --band".into()),
    };
    if links {
        eprintln!("Drone links: receive only; labels are hints, not proof.");
        let driver = a.device.split([':', '/']).next().unwrap_or("");
        if let Some(w) = drone_band_warning(driver, dev.sample_rate(), to) {
            eprintln!("{w}");
        }
    }
    let mut cfg = SweepConfig::new(from, to, a.bins);
    cfg.integration = Integration::Spectra(100);
    let mut sweeper = Sweeper::new(cfg, dev.sample_rate()).map_err(|e| e.to_string())?;
    let mut out: Box<dyn Write> = match &a.out {
        Some(p) => Box::new(BufWriter::new(std::fs::File::create(p).map_err(|e| format!("cannot write {}: {e}", p.display()))?)),
        None => Box::new(BufWriter::new(std::io::stdout())),
    };
    let io = |e: std::io::Error| format!("writing output: {e}");
    let level = a.rollup.as_deref().map(|p| ["1s", "1m", "1h"].iter().position(|x| *x == p).unwrap_or(0));
    let (item, mut history) = (format!("{:.6}-{:.6} MHz", from / 1e6, to / 1e6), History::default());
    if level.is_some() && a.format == Format::Csv {
        writeln!(out, "{CSV_HEADER}").map_err(io)?;
    } else if a.format == Format::Csv {
        let head = if links { "start_utc,mhz,width_khz,peak_db,duration_s,hint" } else { "start_utc,mhz,width_khz,peak_db,duration_s" };
        writeln!(out, "{head}").and_then(|_| out.flush()).map_err(io)?;
    }
    eprintln!(
        "Watching {:.6}–{:.6} MHz in {} hop(s): a signal is {} dB above the noise floor and ends after {} s without it. Ctrl-C stops (ongoing signals are logged then).",
        from / 1e6,
        to / 1e6,
        sweeper.hops().len(),
        a.threshold,
        a.gap
    );
    let mut tracker = Tracker::new(a.threshold, a.gap);
    tracker.sweep_floor = links;
    let mut labeller = Links::new();
    labeller.dwell_s = a.dwell.unwrap_or(0.0);
    let (begun, mut sweeps, mut logged) = (Instant::now(), 0u64, 0usize);
    loop {
        let rows = sweeper.sweep(dev.as_mut()).map_err(|e| e.to_string())?;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        sweeps += 1;
        let done = stop.load(Ordering::Relaxed) || a.elapsed.is_some_and(|s| begun.elapsed().as_secs_f64() >= s);
        let mut ended = tracker.update(&rows, now);
        if links {
            labeller.label(dev.as_mut(), &mut tracker, now).map_err(|e| e.to_string())?;
        }
        if done {
            ended.extend(tracker.finish());
        }
        if let Some(l) = level {
            if let Some((level_db, active)) = measure(&rows, &[(from, to)], a.threshold)[0]
                && let Some(r) = history.add(now, level_db, active)[l]
            {
                writeln!(out, "{}", rollup_line(&r, &item, PERIODS[l].0, a.format)).map_err(io)?;
            }
            if done && let Some(r) = history.levels[l].back() {
                writeln!(out, "{}", rollup_line(r, &item, PERIODS[l].0, a.format)).map_err(io)?;
            }
            ended.clear();
        }
        for s in &ended {
            writeln!(out, "{}", line(s, a.format, links)).map_err(io)?;
        }
        out.flush().map_err(io)?;
        logged += ended.len();
        if done {
            break;
        }
    }
    eprintln!("{logged} signal(s) in {sweeps} sweep(s), {:.1} s.", begun.elapsed().as_secs_f64());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_formats() {
        let s = Signal { lo_hz: 433.91e6, hi_hz: 433.93e6, peak_db: -23.44, start_s: 1_709_210_096.0, last_s: 1_709_210_101.25, hint: None };
        assert_eq!(line(&s, Format::Csv, false), "2024-02-29 12:34:56,433.920000,20.0,-23.4,5.2");
        assert_eq!(line(&s, Format::Text, false), "2024-02-29 12:34:56 UTC   433.920000 MHz     20.0 kHz   -23.4 dB      5.2 s");
        let s = Signal { hint: Some(sdr_session::classify::Hint { label: sdr_session::classify::Label::Lora, confidence: 0.8, dwell: None, name: None }), ..s };
        assert_eq!(line(&s, Format::Csv, true), "2024-02-29 12:34:56,433.920000,20.0,-23.4,5.2,LoRa control link (ELRS/Crossfire-like) · 80 %");
    }

    /// The demo's 93.1 MHz FM station is always on, so stopping logs it once.
    #[test]
    fn demo_fm_station_is_logged_at_the_end() {
        let out = std::env::temp_dir().join("rustsdr_activity_test.csv");
        let a = ActivityArgs {
            device: "demo".into(),
            freq: Some("92.9M:93.3M".into()),
            band: None,
            drone_links: false,
            dwell: None,
            rate: None,
            gain: None,
            ppm: None,
            sets: vec![],
            bins: 512,
            threshold: 10.0,
            gap: 3.0,
            elapsed: Some(0.2),
            format: Format::Csv,
            rollup: None,
            out: Some(out.clone()),
        };
        run(&a, &AtomicBool::new(false)).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "start_utc,mhz,width_khz,peak_db,duration_s");
        assert!(lines[1..].iter().any(|l| (l.split(',').nth(1).unwrap().parse::<f64>().unwrap() - 93.1).abs() < 0.1), "{text}");
    }
}

#[cfg(test)]
mod rollup_tests {
    use super::*;

    /// `--rollup 1s` on the demo's always-on 93.1 MHz station: every second is fully busy.
    #[test]
    fn demo_fm_station_rollups() {
        let out = std::env::temp_dir().join("rustsdr_activity_rollup_test.csv");
        let a = ActivityArgs {
            device: "demo".into(),
            freq: Some("92.9M:93.3M".into()),
            band: None,
            drone_links: false,
            dwell: None,
            rate: None,
            gain: None,
            ppm: None,
            sets: vec![],
            bins: 512,
            threshold: 10.0,
            gap: 3.0,
            elapsed: Some(1.5),
            format: Format::Csv,
            rollup: Some("1s".into()),
            out: Some(out.clone()),
        };
        run(&a, &AtomicBool::new(false)).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], CSV_HEADER);
        assert!(lines.len() >= 2, "{text}");
        for l in &lines[1..] {
            let (item, period, r) = Rollup::parse_csv(l).unwrap();
            assert_eq!((item.as_str(), period, r.busy_share()), ("92.900000-93.300000 MHz", 1.0, 1.0), "{text}");
        }
    }
}

#[cfg(test)]
mod drone_tests {
    use super::*;

    /// Drone-links mode on the demo's LoRa control link (867.5 MHz) labels it.
    #[test]
    fn demo_lora_link_is_labelled() {
        let out = std::env::temp_dir().join("rustsdr_activity_drone_test.csv");
        let a = ActivityArgs {
            device: "demo".into(),
            freq: Some("867M:868M".into()),
            band: None,
            drone_links: true,
            dwell: Some(0.2),
            rate: None,
            gain: None,
            ppm: None,
            sets: vec![],
            bins: 512,
            threshold: 10.0,
            gap: 3.0,
            elapsed: Some(0.2),
            format: Format::Csv,
            rollup: None,
            out: Some(out.clone()),
        };
        run(&a, &AtomicBool::new(false)).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("start_utc,mhz,width_khz,peak_db,duration_s,hint\n"), "{text}");
        assert!(text.lines().skip(1).any(|l| (l.split(',').nth(1).unwrap().parse::<f64>().unwrap() - 867.5).abs() < 0.05 && l.contains("LoRa control link") && l.contains(" packets/s")), "{text}");
    }
}
