//! `rustsdr power`: wideband spectrum sweep to text, CSV or a matrix file; `rustsdr test`: check a
//! device delivers its nominal sample rate. Output formats follow the published rtl_power and
//! rtl-power-fftw tools so their plotting scripts can read ours.

use crate::source::{SourceArgs, open_device, parse_hz};
use sdr_core::Complex32;
use sdr_session::sweep::{Integration, Row, SweepConfig, Sweeper};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Debug)]
pub enum Format {
    /// `frequency power` pairs, `#` metadata per hop (rtl-power-fftw style).
    Text,
    /// One line per hop: date, time, Hz low, Hz high, Hz step, samples, values (rtl_power style).
    Csv,
    /// `<out>.bin` (f32 little-endian, one row per sweep) plus `<out>.met` metadata.
    Matrix,
}

#[derive(clap::Args, Clone)]
pub struct PowerArgs {
    /// rtlsdr, hackrf, msi2500 (or `driver:ID`), `rtltcp://HOST:PORT`, `demo`, or an IQ file path.
    #[arg(long, short, default_value = "rtlsdr")]
    pub device: String,
    /// Range `88M:108M`, or one centre frequency (a single hop). Default: where the device is tuned.
    #[arg(long, short)]
    pub freq: Option<String>,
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
    /// Integration time per hop in seconds.
    #[arg(long, short, conflicts_with = "repeats")]
    pub time: Option<f64>,
    /// Spectra averaged per hop (default 100).
    #[arg(long, short = 'n')]
    pub repeats: Option<usize>,
    /// Minimum overlap between neighbouring hops, percent.
    #[arg(long, default_value_t = 0.0)]
    pub overlap: f64,
    /// Percent of each hop's edges to discard (hops then overlap at least that much).
    #[arg(long, short, default_value_t = 0.0)]
    pub crop: f64,
    /// Linear power instead of dB.
    #[arg(long)]
    pub linear: bool,
    /// dB to subtract per output bin: a file (or `-` for stdin) with one value per line, `#` comments.
    #[arg(long)]
    pub baseline: Option<String>,
    /// Custom window: a file (or `-`) with one value per bin. Default: Hann.
    #[arg(long)]
    pub window: Option<String>,
    /// Keep sweeping for this long, e.g. 90s, 5m, 2h, 1d.
    #[arg(long, short, value_parser = parse_duration)]
    pub elapsed: Option<f64>,
    /// Keep sweeping until Ctrl-C (or --elapsed).
    #[arg(long = "continue", short = 'C')]
    pub cont: bool,
    /// One sweep, then exit (the default).
    #[arg(long, short = '1', conflicts_with_all = ["cont", "elapsed"])]
    pub single: bool,
    /// Text, rtl_power-style CSV, or a matrix file (.bin and .met) for plotting.
    #[arg(long, value_enum, default_value = "text")]
    pub format: Format,
    /// Output file (matrix: base name for .bin and .met). Default: stdout.
    #[arg(long, short)]
    pub out: Option<PathBuf>,
}

/// "90s", "5m", "2h", "1d" or plain seconds.
pub(crate) fn parse_duration(s: &str) -> Result<f64, String> {
    let (num, mult) = match s.trim().chars().last() {
        Some('s') => (&s[..s.len() - 1], 1.0),
        Some('m') => (&s[..s.len() - 1], 60.0),
        Some('h') => (&s[..s.len() - 1], 3600.0),
        Some('d') => (&s[..s.len() - 1], 86400.0),
        _ => (s, 1.0),
    };
    num.trim().parse::<f64>().ok().filter(|v| *v >= 0.0).map(|v| v * mult).ok_or(format!("not a duration: {s} (try 90s, 5m, 2h)"))
}

/// `88M:108M` → (88e6, 108e6); `100M` → (100e6, 100e6).
pub(crate) fn parse_range(s: &str) -> Result<(f64, f64), String> {
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let (a, b) = (parse_hz(a)?, parse_hz(b)?);
    if b < a {
        return Err(format!("range {s} ends below its start"));
    }
    Ok((a, b))
}

/// Numbers, one per line; blank lines and `#` comments skipped. `-` reads stdin.
fn read_values(path: &str) -> Result<Vec<f32>, String> {
    let mut text = String::new();
    if path == "-" {
        std::io::stdin().read_to_string(&mut text).map_err(|e| format!("stdin: {e}"))?;
    } else {
        text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    }
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.parse::<f32>().map_err(|_| format!("{path}: not a number: {l}")))
        .collect()
}

/// UTC date and time of day, e.g. ("2026-12-12", "10:04:05").
pub(crate) fn utc(t: SystemTime) -> (String, String) {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, sod) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Days since 1970-01-01 to a proleptic Gregorian date (era-based conversion).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (format!("{y:04}-{m:02}-{d:02}"), format!("{:02}:{:02}:{:02}", sod / 3600, sod / 60 % 60, sod % 60))
}

fn stamp(t: SystemTime) -> String {
    let (d, h) = utc(t);
    format!("{d} {h} UTC")
}

/// The matrix metadata file: what each column and row of the .bin means.
#[derive(Debug, Default, PartialEq)]
struct Met {
    columns: usize,
    rows: usize,
    start_hz: f64,
    end_hz: f64,
    step_hz: f64,
    integration_s: f64,
    avg_scan_s: f64,
    first: String,
    last: String,
}

impl Met {
    fn text(&self) -> String {
        format!(
            "{} # frequency bins (columns)\n{} # scans (rows)\n{} # startFreq (Hz)\n{} # endFreq (Hz)\n{} # stepFreq (Hz)\n{} # effective integration time secs\n{} # avgScanDur (sec)\n{} # firstAcqTimestamp UTC\n{} # lastAcqTimestamp UTC\n",
            self.columns, self.rows, self.start_hz, self.end_hz, self.step_hz, self.integration_s, self.avg_scan_s, self.first, self.last
        )
    }
}

struct Writer {
    format: Format,
    out: Box<dyn Write>,
    /// Matrix only: where the .met goes and what it says so far.
    met: Option<(PathBuf, Met)>,
    sweeps: usize,
    started: Option<SystemTime>,
    linear: bool,
}

impl Writer {
    fn new(format: Format, out: Option<&Path>, linear: bool) -> Result<Self, String> {
        let create = |p: &Path| std::fs::File::create(p).map(|f| Box::new(BufWriter::new(f)) as Box<dyn Write>).map_err(|e| format!("cannot write {}: {e}", p.display()));
        let (out, met) = match (format, out) {
            (Format::Matrix, None) => return Err("--format matrix needs --out NAME (writes NAME.bin and NAME.met)".into()),
            (Format::Matrix, Some(p)) => {
                let base = if p.extension().is_some_and(|e| e == "bin") { p.with_extension("") } else { p.to_path_buf() };
                let file = |ext: &str| PathBuf::from(format!("{}.{ext}", base.display()));
                (create(&file("bin"))?, Some((file("met"), Met::default())))
            }
            (_, Some(p)) => (create(p)?, None),
            (_, None) => (Box::new(BufWriter::new(std::io::stdout())) as Box<dyn Write>, None),
        };
        Ok(Self { format, out, met, sweeps: 0, started: None, linear })
    }

    fn sweep(&mut self, rows: &[Row], rate: f64) -> std::io::Result<()> {
        let unit = if self.linear { "linear" } else { "dB" };
        let value = |v: f32| if self.linear { format!("{v:e}") } else { format!("{v:.2}") };
        match self.format {
            Format::Text => {
                for (i, r) in rows.iter().enumerate() {
                    if self.sweeps > 0 || i > 0 {
                        writeln!(self.out, "{}", if i == 0 { "\n" } else { "" })?;
                    }
                    writeln!(self.out, "# rustsdr power, sweep {} hop {}/{}", self.sweeps + 1, i + 1, rows.len())?;
                    writeln!(self.out, "# Acquisition start: {}", stamp(r.started))?;
                    writeln!(self.out, "# Acquisition end: {}", stamp(r.ended))?;
                    writeln!(self.out, "#\n# frequency [Hz] power [{unit}]")?;
                    for (k, &v) in r.values.iter().enumerate() {
                        writeln!(self.out, "{:.2} {}", r.start_hz + k as f64 * r.step_hz, value(v))?;
                    }
                }
            }
            Format::Csv => {
                for r in rows {
                    let (date, time) = utc(r.started);
                    let low = r.start_hz - r.step_hz / 2.0;
                    write!(self.out, "{date}, {time}, {:.0}, {:.0}, {:.2}, {}", low, low + r.values.len() as f64 * r.step_hz, r.step_hz, r.samples)?;
                    r.values.iter().try_for_each(|&v| write!(self.out, ", {}", value(v)))?;
                    writeln!(self.out)?;
                }
            }
            Format::Matrix => {
                rows.iter().flat_map(|r| &r.values).try_for_each(|v| self.out.write_all(&v.to_le_bytes()))?;
                let (Some(first), Some(last)) = (rows.first(), rows.last()) else { return Ok(()) };
                let started = *self.started.get_or_insert(first.started);
                let (path, met) = self.met.as_mut().expect("matrix has a .met");
                met.columns = rows.iter().map(|r| r.values.len()).sum();
                met.rows = self.sweeps + 1;
                met.start_hz = first.start_hz;
                met.end_hz = last.start_hz + (last.values.len() - 1) as f64 * last.step_hz;
                met.step_hz = first.step_hz;
                met.integration_s = first.samples as f64 / rate;
                met.avg_scan_s = last.ended.duration_since(started).unwrap_or_default().as_secs_f64() / met.rows as f64;
                met.first = stamp(started);
                met.last = stamp(last.ended);
                // Rewritten after every sweep, so a crash still leaves a matching .met.
                std::fs::write(path, met.text())?;
            }
        }
        self.sweeps += 1;
        self.out.flush()
    }
}

pub fn power(a: &PowerArgs, stop: &AtomicBool) -> Result<(), String> {
    let mut sets = a.sets.clone();
    sets.extend(a.ppm.map(|p| format!("ppm={p}")));
    let mut dev = open_device(&SourceArgs { device: a.device.clone(), freq: None, rate: a.rate, gain: a.gain.clone(), sets })?;
    let rate = dev.sample_rate();
    let (from, to) = match &a.freq {
        Some(f) => parse_range(f)?,
        None => (dev.frequency(), dev.frequency()),
    };
    let mut cfg = SweepConfig::new(from, to, a.bins);
    cfg.overlap = a.overlap / 100.0;
    cfg.crop = a.crop / 100.0;
    cfg.integration = a.time.map_or(Integration::Spectra(a.repeats.unwrap_or(100)), Integration::Seconds);
    cfg.linear = a.linear;
    cfg.window = a.window.as_deref().map(read_values).transpose()?;
    cfg.baseline = a.baseline.as_deref().map(read_values).transpose()?;
    let mut sweeper = Sweeper::new(cfg, rate).map_err(|e| e.to_string())?;
    let hops = sweeper.hops();
    let last = hops.last().expect("at least one hop");
    eprintln!(
        "Sweeping {:.6}–{:.6} MHz: {} hop(s) × {} bins of {:.1} Hz, {} spectra per hop at {:.3} MS/s{}",
        hops[0].start_hz / 1e6,
        (last.start_hz + (last.count - 1) as f64 * sweeper.step_hz()) / 1e6,
        hops.len(),
        sweeper.bins_per_sweep(),
        sweeper.step_hz(),
        sweeper.spectra_per_hop(),
        rate / 1e6,
        if a.cont || a.elapsed.is_some() { ". Ctrl-C ends after the current sweep." } else { "" }
    );
    let mut w = Writer::new(a.format, a.out.as_deref(), a.linear)?;
    let begun = Instant::now();
    loop {
        let rows = sweeper.sweep(dev.as_mut()).map_err(|e| e.to_string())?;
        w.sweep(&rows, rate).map_err(|e| format!("writing output: {e}"))?;
        let more = (a.cont || a.elapsed.is_some()) && a.elapsed.is_none_or(|s| begun.elapsed().as_secs_f64() < s);
        if !more || stop.load(Ordering::Relaxed) {
            break;
        }
    }
    eprintln!("{} sweep(s) in {:.1} s; {} short read(s) (device returned fewer samples than asked).", w.sweeps, begun.elapsed().as_secs_f64(), sweeper.short_reads());
    Ok(())
}

#[derive(clap::Args, Clone)]
pub struct TestArgs {
    #[command(flatten)]
    pub source: SourceArgs,
    /// With --coherent: residual delay, phase spread and drift between the channels instead.
    #[command(flatten)]
    pub coherent: crate::radar::CoherentArgs,
    /// How long to stream.
    #[arg(long, default_value_t = 10.0)]
    pub seconds: f64,
}

/// What `rustsdr test` measured.
#[derive(Debug)]
pub struct RateReport {
    pub nominal: f64,
    pub measured: f64,
    pub samples: u64,
    pub reads: u64,
    pub short_reads: u64,
    pub slowest_read: Duration,
}

impl RateReport {
    pub fn ppm(&self) -> f64 {
        (self.measured - self.nominal) / self.nominal * 1e6
    }
}

/// Streams for `seconds` and compares samples received with the nominal rate.
// shortcut: wall clock over one run, so USB buffering shows up as error on short runs; run 30 s+ for a few-ppm estimate, or fit a slope over time if finer is needed.
pub fn measure(dev: &mut dyn sdr_core::Device, seconds: f64, stop: &AtomicBool) -> Result<RateReport, String> {
    let nominal = dev.sample_rate();
    let mut buf = vec![Complex32::default(); ((nominal / 100.0) as usize).max(256)];
    // The first read includes stream start-up; time from after it.
    dev.read(&mut buf).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let (mut samples, mut reads, mut short_reads, mut slowest_read) = (0u64, 0u64, 0u64, Duration::ZERO);
    while start.elapsed().as_secs_f64() < seconds && !stop.load(Ordering::Relaxed) {
        let t = Instant::now();
        let n = dev.read(&mut buf).map_err(|e| e.to_string())?;
        slowest_read = slowest_read.max(t.elapsed());
        reads += 1;
        short_reads += u64::from(n < buf.len());
        samples += n as u64;
    }
    let secs = start.elapsed().as_secs_f64().max(1e-9);
    Ok(RateReport { nominal, measured: samples as f64 / secs, samples, reads, short_reads, slowest_read })
}

pub fn test(a: &TestArgs, stop: &AtomicBool) -> Result<(), String> {
    if a.coherent.coherent.is_some() {
        return crate::radar::test(&a.source, &a.coherent, a.seconds, stop);
    }
    let mut dev = open_device(&a.source)?;
    eprintln!("Streaming {} at {:.3} MS/s for {} s…", dev.info().label, dev.sample_rate() / 1e6, a.seconds);
    let r = measure(dev.as_mut(), a.seconds, stop)?;
    println!("Nominal rate:   {:.0} S/s", r.nominal);
    println!("Measured rate:  {:.0} S/s ({:+.1} ppm)", r.measured, r.ppm());
    println!("Samples:        {} in {} reads", r.samples, r.reads);
    println!("Short reads:    {}", r.short_reads);
    println!("Slowest read:   {:.1} ms", r.slowest_read.as_secs_f64() * 1e3);
    if r.ppm() > 10_000.0 {
        println!("This source is not paced in real time (a file or the demo radio): it delivers samples as fast as they are read.");
    } else if r.ppm() < -1_000.0 {
        println!("Samples are being lost (host too slow, USB bandwidth, or the rate is above what the device sustains).");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(freq: &str, format: Format, out: Option<PathBuf>) -> PowerArgs {
        PowerArgs {
            device: "demo".into(),
            freq: Some(freq.into()),
            rate: Some(2.048e6),
            gain: None,
            ppm: None,
            sets: vec![],
            bins: 32,
            time: None,
            repeats: Some(50),
            overlap: 0.0,
            crop: 20.0,
            linear: false,
            baseline: None,
            window: None,
            elapsed: None,
            cont: false,
            single: false,
            format,
            out,
        }
    }

    #[test]
    fn parsers() {
        assert_eq!(parse_range("88M:108M"), Ok((88e6, 108e6)));
        assert_eq!(parse_range("100.2M"), Ok((100.2e6, 100.2e6)));
        assert!(parse_range("108M:88M").is_err());
        assert_eq!(parse_duration("5m"), Ok(300.0));
        assert_eq!(parse_duration("1.5h"), Ok(5400.0));
        assert_eq!(parse_duration("90"), Ok(90.0));
        assert!(parse_duration("soon").is_err());
        assert_eq!(utc(SystemTime::UNIX_EPOCH), ("1970-01-01".into(), "00:00:00".into()));
        assert_eq!(utc(SystemTime::UNIX_EPOCH + Duration::from_secs(1_709_210_096)), ("2024-02-29".into(), "12:34:56".into()));
        let f = std::env::temp_dir().join("rustsdr_values_test.txt");
        std::fs::write(&f, "# baseline\n1.5\n\n-2 # comment\n").unwrap();
        assert_eq!(read_values(f.to_str().unwrap()), Ok(vec![1.5, -2.0]));
    }

    /// CSV sweep of the demo radio's 92–95 MHz: the strongest bin holds the 93.1 MHz FM station.
    #[test]
    fn demo_sweep_finds_fm_station() {
        let out = std::env::temp_dir().join("rustsdr_power_test.csv");
        let mut a = args("92M:95M", Format::Csv, Some(out.clone()));
        a.repeats = Some(2000); // ~30 ms per hop, so the FM station's average sits on its carrier
        power(&a, &AtomicBool::new(false)).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let mut best = (0.0, f64::MIN);
        let mut covered = (f64::MAX, f64::MIN);
        for line in text.lines() {
            let f: Vec<&str> = line.split(", ").collect();
            let (low, high, step): (f64, f64, f64) = (f[2].parse().unwrap(), f[3].parse().unwrap(), f[4].parse().unwrap());
            covered = (covered.0.min(low), covered.1.max(high));
            assert_eq!(f.len() - 6, ((high - low) / step).round() as usize);
            for (k, v) in f[6..].iter().enumerate() {
                let v: f64 = v.parse().unwrap();
                if v > best.1 {
                    best = (low + (k as f64 + 0.5) * step, v);
                }
            }
        }
        assert!(covered.0 <= 92e6 + 1.0 && covered.1 >= 95e6 - 1.0, "{covered:?}");
        // FM wanders ±60 kHz around its carrier; a bin is 64 kHz.
        assert!((best.0 - 93.1e6).abs() <= 64e3, "peak at {} Hz", best.0);
    }

    /// Two matrix sweeps: the .bin holds rows × columns floats and the .met describes them.
    #[test]
    fn matrix_met_round_trip() {
        let base = std::env::temp_dir().join("rustsdr_power_matrix");
        let mut a = args("99M:101M", Format::Matrix, Some(base.clone()));
        a.repeats = Some(4);
        a.cont = true;
        a.elapsed = Some(0.0);
        let mut w = Writer::new(Format::Matrix, Some(&base), false).unwrap();
        let mut dev = open_device(&SourceArgs { device: "demo".into(), freq: None, rate: a.rate, gain: None, sets: vec![] }).unwrap();
        let mut cfg = SweepConfig::new(99e6, 101e6, 32);
        cfg.integration = Integration::Spectra(4);
        let mut sw = Sweeper::new(cfg, 2.048e6).unwrap();
        for _ in 0..2 {
            let rows = sw.sweep(dev.as_mut()).unwrap();
            w.sweep(&rows, 2.048e6).unwrap();
        }
        drop(w);
        let met = std::fs::read_to_string(base.with_extension("met")).unwrap();
        let v: Vec<&str> = met.lines().map(|l| l.split(" # ").next().unwrap()).collect();
        let cols: usize = v[0].parse().unwrap();
        assert_eq!(cols, sw.bins_per_sweep());
        assert_eq!(v[1], "2");
        let (start, end, step): (f64, f64, f64) = (v[2].parse().unwrap(), v[3].parse().unwrap(), v[4].parse().unwrap());
        assert!((end - start - (cols - 1) as f64 * step).abs() < 1e-3);
        assert_eq!(step, 64e3);
        assert!((v[5].parse::<f64>().unwrap() - 4.0 * 32.0 / 2.048e6).abs() < 1e-12);
        assert!(v[7].ends_with(" UTC") && met.contains("# lastAcqTimestamp UTC"));
        let bin = std::fs::read(base.with_extension("bin")).unwrap();
        assert_eq!(bin.len(), 2 * cols * 4);
        let first = f32::from_le_bytes(bin[..4].try_into().unwrap());
        assert!(first.is_finite() && first < 0.0);
        // The CLI path writes the same pair (one sweep, --elapsed 0).
        power(&a, &AtomicBool::new(false)).unwrap();
        assert!(std::fs::read_to_string(base.with_extension("met")).unwrap().contains("1 # scans (rows)"));
    }

    #[test]
    fn text_format_separates_hops_and_sweeps() {
        let path = std::env::temp_dir().join("rustsdr_power_test.txt");
        let mut w = Writer::new(Format::Text, Some(&path), false).unwrap();
        let now = SystemTime::now();
        let row = |start| Row { start_hz: start, step_hz: 10.0, values: vec![-1.0, -2.0], samples: 64, started: now, ended: now };
        w.sweep(&[row(100.0), row(120.0)], 1e3).unwrap();
        w.sweep(&[row(100.0), row(120.0)], 1e3).unwrap();
        drop(w);
        let text = std::fs::read_to_string(&path).unwrap();
        let blocks: Vec<&str> = text.split("\n\n").collect();
        // hop, hop, (empty: second blank line), hop, hop
        assert_eq!(blocks.len(), 4, "{text}");
        assert!(blocks[2].starts_with("\n# rustsdr power, sweep 2 hop 1/2"), "{text}");
        assert!(blocks[0].starts_with("# rustsdr power, sweep 1 hop 1/2\n# Acquisition start: "));
        assert!(blocks[1].ends_with("# frequency [Hz] power [dB]\n120.00 -1.00\n130.00 -2.00"), "{}", blocks[1]);
    }

    #[test]
    fn test_command_measures_demo_and_file() {
        let stop = AtomicBool::new(false);
        let mut demo = open_device(&SourceArgs { device: "demo".into(), freq: None, rate: None, gain: None, sets: vec![] }).unwrap();
        let r = measure(demo.as_mut(), 0.2, &stop).unwrap();
        assert!(r.samples > 0 && r.short_reads == 0 && r.measured > 0.0, "{r:?}");
        let file = std::env::temp_dir().join("rustsdr_test_cmd.cu8");
        std::fs::write(&file, vec![127u8; 2 * 50_000]).unwrap();
        let mut dev = open_device(&SourceArgs { device: format!("{}?rate=1000000", file.display()), freq: None, rate: None, gain: None, sets: vec![] }).unwrap();
        let r = measure(dev.as_mut(), 0.1, &stop).unwrap();
        assert_eq!(r.nominal, 1e6);
        assert!(r.samples > 0, "{r:?}");
    }
}
