//! Coherent multi-channel receivers (`record --coherent`, `test --coherent`) and offline passive
//! radar (`rustsdr radar`). Processing lives in `sdr-radar`; alignment in `sdr-dev-coherent`.

use crate::source::{SourceArgs, parse_hz};
use sdr_core::{Complex32, MultiDevice};
use sdr_dev_coherent::{Coherent, Config, Estimate};
use sdr_radar::geometry::Geo;
#[cfg(test)]
use sdr_radar::{C, geometry::expected};
use sdr_radar::pipeline::Waterfall;
use sdr_radar::recording::{self, Sidecar};
use sdr_radar::{Params, Pipeline};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(clap::Args, Clone, Default)]
pub struct CoherentArgs {
    /// Use several clock-shared RTL-SDRs as one receiver: `kraken` (the five KrakenSDR tuners) or
    /// device ids from `rustsdr devices`, comma-separated, channel 0 first. --gain may then list one gain per channel.
    #[arg(long)]
    pub coherent: Option<String>,
    /// Synchronised mode: one centre frequency per channel, comma-separated (instead of --freq).
    #[arg(long, value_delimiter = ',', value_parser = parse_hz)]
    pub freqs: Vec<f64>,
    /// Align the channels on this frequency first, then retune: a strong DVB-T, DAB or GSM downlink (FM only as a last resort; its correlation depends on the programme).
    #[arg(long, value_parser = parse_hz)]
    pub sync_freq: Option<f64>,
    /// Tuner (id) whose GPIO 0 switches a noise source; `none` to align on the on-air signal. Default: 1000 with `kraken`, none otherwise. On an ordinary RTL-SDR that pin is the bias tee: it puts about 4.5 V on the antenna.
    #[arg(long)]
    pub noise: Option<String>,
}

pub fn now_unix() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn open(src: &SourceArgs, c: &CoherentArgs) -> Result<Coherent, String> {
    let spec = c.coherent.as_deref().ok_or("--coherent is missing")?;
    let (ids, kraken_noise) = Config::parse_ids(spec);
    let freqs = if c.freqs.is_empty() { vec![src.freq.ok_or("give --freq (coherent) or --freqs (synchronised, one per channel)")?] } else { c.freqs.clone() };
    let gains = match src.gain.as_deref() {
        None => vec![None],
        Some(g) => g.split(',').map(|g| if g.trim() == "auto" { Ok(None) } else { g.trim().parse().map(Some).map_err(|_| format!("not a gain: {g}")) }).collect::<Result<_, _>>()?,
    };
    let noise = match c.noise.as_deref() {
        Some("none") => None,
        Some(id) => Some(id.to_string()),
        None => kraken_noise,
    };
    let cfg = Config { ids, rate: src.rate.unwrap_or(2_400_000.0), freqs, gains, sync_hz: c.sync_freq, noise };
    eprintln!("Opening {} RTL-SDRs and aligning them…", cfg.ids.len());
    let dev = sdr_dev_coherent::open(&cfg).map_err(|e| e.to_string())?;
    report_calibration(&dev);
    Ok(dev)
}

fn report_calibration(dev: &Coherent) {
    for ch in dev.calibration_state() {
        eprintln!(
            "  {:>8}  {:.3} MHz  skipped {:>6}  residual {:+} {:+.2} samples  phase {:+7.1}°  coherence {:.3}{}",
            ch.id, ch.frequency / 1e6, ch.skipped, ch.check.delay, ch.check.frac, ch.check.phase_rad.to_degrees(), ch.check.coherence,
            if ch.check.coherence < 0.5 { "  (low: no shared clock, no common signal, or the wrong noise-source tuner)" } else { "" }
        );
    }
}

/// Writes interleaved cf32 + the JSON sidecar from any multi-channel device.
pub fn record(dev: &mut dyn MultiDevice, out: &Path, seconds: f64, stop: &AtomicBool) -> Result<(), String> {
    let (n, rate) = (dev.channels(), dev.sample_rate());
    let cal = dev.calibration();
    let frequencies = match cal["channels"].as_array() {
        Some(chs) => chs.iter().map(|c| c["frequency"].as_f64().unwrap_or(dev.frequency())).collect(),
        None => vec![dev.frequency(); n],
    };
    let meta = Sidecar { format: recording::FORMAT.into(), sample_rate: rate, frequencies, channels: n, mode: cal["mode"].as_str().unwrap_or("coherent").into(), start_unix_s: now_unix(), calibration: cal };
    let side = recording::sidecar_path(out);
    std::fs::write(&side, serde_json::to_string_pretty(&meta).expect("sidecar serializes")).map_err(|e| format!("cannot write {}: {e}", side.display()))?;
    let mut f = BufWriter::new(std::fs::File::create(out).map_err(|e| format!("cannot write {}: {e}", out.display()))?);
    eprintln!("Recording {n} channels at {:.3} MS/s for {seconds} s → {} (+ {})", rate / 1e6, out.display(), side.display());
    let block = (rate / 20.0) as usize;
    let mut bufs = vec![vec![Complex32::default(); block]; n];
    let (total, mut done) = ((seconds * rate) as usize, 0);
    while done < total && !stop.load(Ordering::Relaxed) {
        let want = block.min(total - done);
        let mut refs: Vec<&mut [Complex32]> = bufs.iter_mut().map(|b| &mut b[..want]).collect();
        let got = dev.read(&mut refs).map_err(|e| e.to_string())?;
        let views: Vec<&[Complex32]> = bufs.iter().map(|b| &b[..got]).collect();
        recording::write_block(&mut f, &views, got).map_err(|e| e.to_string())?;
        done += got;
        eprint!("\r{:.1} / {seconds} s", done as f64 / rate);
    }
    f.flush().map_err(|e| e.to_string())?;
    eprintln!("\nAnalyse it with: rustsdr radar {}", out.display());
    Ok(())
}

/// `rustsdr test --coherent`: residual delay, phase spread and drift per channel over time.
pub fn test(src: &SourceArgs, c: &CoherentArgs, seconds: f64, stop: &AtomicBool) -> Result<(), String> {
    let mut dev = open(src, c)?;
    let n = dev.channels();
    let interval = (seconds / 12.0).clamp(1.0, 10.0);
    let mut series: Vec<Vec<(f64, Estimate)>> = vec![Vec::new(); n];
    let block = (dev.sample_rate() / 20.0) as usize;
    let mut bufs = vec![vec![Complex32::default(); block]; n];
    let start = Instant::now();
    let mut next = 0.0;
    eprintln!("Measuring every {interval:.0} s for {seconds} s (JSON lines on stdout)…");
    while start.elapsed().as_secs_f64() < seconds && !stop.load(Ordering::Relaxed) {
        let t = start.elapsed().as_secs_f64();
        if t >= next {
            let est = dev.measure().map_err(|e| e.to_string())?;
            println!("{}", serde_json::json!({ "t": t, "channels": est, "resyncs": dev.resyncs }));
            est.into_iter().enumerate().for_each(|(k, e)| series[k].push((t, e)));
            next += interval;
        }
        // Keep the streams flowing between measurements so the USB queues never overflow.
        let mut refs: Vec<&mut [Complex32]> = bufs.iter_mut().map(|b| b.as_mut_slice()).collect();
        dev.read(&mut refs).map_err(|e| e.to_string())?;
    }
    println!("Channel  residual delay  phase spread  drift        min coherence");
    for (k, s) in series.iter().enumerate().skip(1) {
        let st = sdr_dev_coherent::stability(s);
        println!("{k:>7}  {:>9.2} smp  {:>9.1}°  {:>+7.2}°/min  {:.3}", st.max_residual_delay, st.phase_spread_deg, st.drift_deg_per_min, st.min_coherence);
    }
    println!("Resyncs after read stalls: {}", dev.resyncs);
    Ok(())
}

#[derive(clap::Args)]
pub struct RadarArgs {
    /// A `rustsdr record --coherent` file; its sidecar (<file>.json) must sit next to it.
    pub file: PathBuf,
    /// Illuminator: fm, dab or dvbt. All use the raw reference channel for now.
    #[arg(long, default_value = "fm")]
    pub illuminator: String,
    /// Coherent processing interval, seconds.
    #[arg(long, default_value_t = 1.0)]
    pub cpi: f64,
    /// Directory for the delay-Doppler PNGs (one per CPI). None: no images.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Reference channel (pointing at the transmitter).
    #[arg(long, default_value_t = 0)]
    pub reference: usize,
    /// Surveillance channel (pointing at the area to watch).
    #[arg(long, default_value_t = 1)]
    pub surveillance: usize,
    /// Largest bistatic range to search, km.
    #[arg(long, default_value_t = 100.0)]
    pub max_range: f64,
    /// Largest |Doppler| to search, Hz. Default: what 350 m/s gives at the recording's frequency.
    #[arg(long)]
    pub max_doppler: Option<f64>,
    /// Clutter-cancellation taps (removes echoes out to taps · c / rate).
    #[arg(long, default_value_t = 32)]
    pub taps: usize,
    /// Cancel with NLMS at this step size (e.g. 0.05) instead of ECA.
    #[arg(long)]
    pub nlms: Option<f32>,
    /// CFAR detection threshold above the local noise, dB.
    #[arg(long, default_value_t = 13.0)]
    pub threshold: f32,
    /// ADS-B log to compare with: JSON lines as printed by `rustsdr listen --decode adsb` (needs --tx and --rx).
    #[arg(long)]
    pub adsb: Option<PathBuf>,
    /// Transmitter position, "lat,lon[,alt_m]".
    #[arg(long, value_parser = parse_geo)]
    pub tx: Option<Geo>,
    /// Receiver position, "lat,lon[,alt_m]".
    #[arg(long, value_parser = parse_geo)]
    pub rx: Option<Geo>,
    /// Doppler only, for close-range movers (cars, people, drones) inside the first range bin: per
    /// CPI the spectrum of surveillance · reference* after cancellation. Prints its peaks and,
    /// with --out, saves doppler.png (Doppler across, time upwards).
    #[arg(long)]
    pub doppler_only: bool,
}

fn parse_geo(s: &str) -> Result<Geo, String> {
    Geo::parse(s).ok_or(format!("not a position: {s} (use lat,lon or lat,lon,alt_m)"))
}

/// ADS-B log: (unix time if logged, aircraft) per line. Accepts `rustsdr listen` lines
/// (`{"kind":"aircraft","t":…,"data":{…}}`) or bare aircraft objects.
fn read_adsb(path: &Path) -> Result<Vec<(Option<f64>, sdr_ch_adsb::Aircraft)>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let (t, data) = match v.get("data") {
            Some(d) if v["kind"] == "aircraft" => (v["t"].as_f64(), d.clone()),
            Some(_) => continue,
            None => (v["t"].as_f64(), v),
        };
        if let Ok(a) = serde_json::from_value::<sdr_ch_adsb::Aircraft>(data) {
            out.push((t, a));
        }
    }
    // In time order (untimed lines first, in file order), for `Truth` to walk once.
    out.sort_by(|a, b| a.0.unwrap_or(f64::NEG_INFINITY).total_cmp(&b.0.unwrap_or(f64::NEG_INFINITY)));
    Ok(out)
}

/// Walks the ADS-B log once while the radar's time moves forward.
struct Truth<'a> {
    log: &'a [(Option<f64>, sdr_ch_adsb::Aircraft)],
    next: usize,
    latest: std::collections::BTreeMap<&'a str, &'a sdr_ch_adsb::Aircraft>,
}

impl<'a> Truth<'a> {
    fn new(log: &'a [(Option<f64>, sdr_ch_adsb::Aircraft)]) -> Self {
        Self { log, next: 0, latest: Default::default() }
    }

    /// Each aircraft's latest state at time `t` (or its last state in an untimed log), by ICAO
    /// address; `t` must not go back.
    fn at(&mut self, t: f64) -> Vec<&'a sdr_ch_adsb::Aircraft> {
        while let Some((_, a)) = self.log.get(self.next).filter(|(lt, _)| lt.is_none_or(|lt| lt <= t)) {
            if !a.gone {
                self.latest.insert(&a.icao, a);
            }
            self.next += 1;
        }
        self.latest.values().copied().collect()
    }
}

pub fn radar(a: &RadarArgs, stop: &AtomicBool) -> Result<(), String> {
    run(a, stop, &mut |v| println!("{v}"))
}

/// The radar loop; every detection, track and truth line goes to `emit`.
fn run(a: &RadarArgs, stop: &AtomicBool, emit: &mut dyn FnMut(serde_json::Value)) -> Result<(), String> {
    let side = recording::sidecar_path(&a.file);
    let meta: Sidecar = serde_json::from_slice(&std::fs::read(&side).map_err(|e| format!("{}: {e}", side.display()))?).map_err(|e| format!("{}: {e}", side.display()))?;
    if meta.format != recording::FORMAT {
        return Err(format!("{}: unsupported format {}", side.display(), meta.format));
    }
    if a.reference.max(a.surveillance) >= meta.channels || a.reference == a.surveillance {
        return Err(format!("the recording has {} channels; pick two different ones with --reference/--surveillance", meta.channels));
    }
    match a.illuminator.as_str() {
        "fm" => {}
        // shortcut: DAB/DVB-T reference regeneration (demodulate, re-modulate, drop pilots) is not wired in; the raw reference keeps pilot ghosts in the map. Add it from sdr-ch-dab/sdr-ch-dvbt when real recordings show the ghosts matter.
        "dab" | "dvbt" => eprintln!("note: {} reference regeneration is not implemented yet; using the raw reference channel", a.illuminator),
        o => return Err(format!("unknown illuminator {o}; use fm, dab or dvbt")),
    }
    let (fs, freq) = (meta.sample_rate, meta.frequencies[a.surveillance]);
    // Doppler only needs the first range bins (8, the least the map takes).
    let max_range_m = if a.doppler_only { 0.0 } else { a.max_range * 1e3 };
    let params = Params { cpi_s: a.cpi, max_range_m, max_doppler_hz: a.max_doppler, taps: a.taps, nlms: a.nlms, threshold_db: a.threshold };
    let mut pipe = Pipeline::new(fs, freq, params);
    eprintln!("{}", pipe.describe());
    let adsb = match &a.adsb {
        Some(p) => {
            if a.tx.is_none() || a.rx.is_none() {
                return Err("--adsb needs --tx and --rx positions".into());
            }
            read_adsb(p)?
        }
        None => Vec::new(),
    };
    let mut truth_at = Truth::new(&adsb);
    if let Some(dir) = &a.out {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut file = BufReader::new(std::fs::File::open(&a.file).map_err(|e| format!("{}: {e}", a.file.display()))?);
    let (cpi_n, cpi_s) = (pipe.cpi_n, pipe.cpi_s());
    let mut waterfall = Waterfall::default();
    for cpi in 0.. {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut block = recording::read_block(&mut file, meta.channels, cpi_n).map_err(|e| e.to_string())?;
        if block[0].len() < cpi_n {
            break;
        }
        sdr_radar::gmsk::clean_reference(&mut block, meta.sample_rate, meta.frequencies[0]);
        let t = meta.start_unix_s + (cpi as f64 + 0.5) * cpi_s;
        let out = pipe.process(&block[a.reference], &block[a.surveillance]);
        if a.doppler_only {
            for d in &out.doppler_peaks {
                emit(serde_json::json!({ "kind": "doppler", "cpi": cpi, "t": t, "doppler_hz": out.doppler.doppler_hz(d.doppler as f64), "snr_db": d.snr_db }));
            }
            waterfall.push(&out.doppler, usize::MAX);
            eprintln!("CPI {cpi}: {} Doppler peaks", out.doppler_peaks.len());
            continue;
        }
        for d in &out.detections {
            emit(serde_json::json!({ "kind": "detection", "cpi": cpi, "t": t, "range_m": out.range_m(d), "doppler_hz": out.map.doppler_hz(d.doppler as f64), "snr_db": d.snr_db }));
        }
        for tr in &out.tracks {
            emit(serde_json::json!({ "kind": "track", "cpi": cpi, "t": t, "track": tr }));
        }
        let truth = match (a.tx, a.rx) {
            (Some(tx), Some(rx)) => out.truth(tx, rx, truth_at.at(t)),
            _ => Vec::new(),
        };
        for tr in &truth {
            emit(serde_json::json!({ "kind": "truth", "cpi": cpi, "t": t, "icao": tr.icao, "callsign": tr.callsign, "range_m": tr.range_m, "doppler_hz": tr.doppler_hz, "matched": tr.matched }));
        }
        if let Some(dir) = &a.out {
            let mut img = sdr_radar::render::render(&out.map, 30.0);
            for d in &out.detections {
                img.mark(d.delay as f64, d.doppler as f64, [0, 255, 255]);
            }
            for tr in &truth {
                img.mark(tr.cell.0, tr.cell.1, [0, 255, 0]);
            }
            save_png(&img, &dir.join(format!("cpi_{cpi:04}.png")))?;
        }
        eprintln!("CPI {cpi}: {} detections", out.detections.len());
    }
    if let (true, Some(dir)) = (a.doppler_only, &a.out) {
        save_png(&sdr_radar::render::render(&waterfall.map(), 30.0), &dir.join("doppler.png"))?;
    }
    Ok(())
}

fn save_png(img: &sdr_radar::render::Image, path: &Path) -> Result<(), String> {
    image::save_buffer(path, &img.rgb, img.width as u32, img.height as u32, image::ColorType::Rgb8).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_dev_coherent::synth::Scene;

    #[test]
    fn coherent_recording_round_trip() {
        let scene = Scene::new(3);
        let devs = (0..3).map(|c| scene.device(c, [200, 211, 190][c], c as f32)).collect();
        let mut dev = Coherent::new(devs, vec![100e6], None, Some(0)).unwrap();
        dev.cal_len = 1 << 12;
        dev.calibrate().unwrap();
        let dir = std::env::temp_dir().join(format!("rustsdr-coherent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("rec.cf32");
        record(&mut dev, &out, 0.12, &AtomicBool::new(false)).unwrap();
        let meta: Sidecar = serde_json::from_slice(&std::fs::read(recording::sidecar_path(&out)).unwrap()).unwrap();
        assert_eq!((meta.channels, meta.sample_rate, meta.mode.as_str()), (3, 1e6, "coherent"));
        assert_eq!(meta.frequencies, [100e6; 3]);
        assert_eq!(meta.calibration["channels"][1]["skipped"], 0);
        assert_eq!(meta.calibration["channels"][2]["skipped"], 21);
        let mut f = BufReader::new(std::fs::File::open(&out).unwrap());
        let block = recording::read_block(&mut f, 3, 1 << 20).unwrap();
        assert_eq!(block[0].len(), 120_000);
        // Aligned and phase-corrected on disk: the channels' common part lines up at lag 0, phase 0.
        for ch in &block[1..] {
            let e = sdr_dev_coherent::estimate(&block[0][..1 << 14], &ch[..1 << 14]);
            assert_eq!(e.delay, 0);
            assert!(e.phase_rad.abs() < 0.1, "{e:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn radar_finds_a_synthetic_aircraft_where_adsb_says() {
        use sdr_dev_coherent::synth::gauss;
        let (fs, freq) = (1e6, 100e6);
        let (tx, rx) = (Geo { lat: 55.0, lon: 12.3, alt_m: 0.0 }, Geo { lat: 55.0, lon: 12.0, alt_m: 0.0 });
        let ac = sdr_ch_adsb::Aircraft { icao: "4B1805".into(), lat: Some(55.05), lon: Some(12.15), altitude_ft: Some(10_000), speed_kt: Some(300.0), track_deg: Some(0.0), ..Default::default() };
        let (range, dop) = expected(tx, rx, &ac, freq).unwrap();
        let delay = (range / (C / fs)).round() as usize;
        // Reference: noise-like illuminator. Surveillance: direct path + the aircraft's echo (-45 dB) + noise (-25 dB).
        let n = 1_000_000;
        let x: Vec<Complex32> = (0..n as u64).map(|i| gauss(1, i)).collect();
        let s: Vec<Complex32> = (0..n)
            .map(|i| {
                let echo = if i >= delay { x[i - delay] * Complex32::from_polar(0.0056, (std::f64::consts::TAU * dop * i as f64 / fs) as f32) } else { Complex32::default() };
                x[i] * 0.9 + echo + gauss(2, i as u64) * 0.056
            })
            .collect();
        let dir = std::env::temp_dir().join(format!("rustsdr-radar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("scene.cf32");
        let start = 1.8e9;
        let meta = Sidecar { format: recording::FORMAT.into(), sample_rate: fs, frequencies: vec![freq; 2], channels: 2, mode: "coherent".into(), start_unix_s: start, calibration: serde_json::Value::Null };
        std::fs::write(recording::sidecar_path(&file), serde_json::to_string(&meta).unwrap()).unwrap();
        let mut w = BufWriter::new(std::fs::File::create(&file).unwrap());
        recording::write_block(&mut w, &[&x, &s], n).unwrap();
        drop(w);
        let log = dir.join("adsb.jsonl");
        std::fs::write(&log, format!("{}\n", serde_json::json!({ "kind": "aircraft", "t": start - 1.0, "data": ac }))).unwrap();
        let args = RadarArgs { file, illuminator: "fm".into(), cpi: 0.25, out: Some(dir.join("png")), reference: 0, surveillance: 1, max_range: 30.0, max_doppler: None, taps: 8, nlms: None, threshold: 13.0, adsb: Some(log), tx: Some(tx), rx: Some(rx), doppler_only: false };
        let mut lines = Vec::new();
        run(&args, &AtomicBool::new(false), &mut |v| lines.push(v)).unwrap();
        let kind = |k: &str| lines.iter().filter(|l| l["kind"] == k).collect::<Vec<_>>();
        eprintln!("expected {range:.0} m {dop:.1} Hz; {:?}", kind("detection"));
        assert_eq!(kind("detection").len(), 4, "one per CPI: {lines:?}");
        for d in kind("detection") {
            assert!((d["range_m"].as_f64().unwrap() - range).abs() < C / fs, "{d}");
            assert!((d["doppler_hz"].as_f64().unwrap() - dop).abs() < 5.0, "{d}");
        }
        let truth = kind("truth");
        assert_eq!(truth.len(), 4);
        assert!(truth.iter().all(|t| t["matched"] == true && t["icao"] == "4B1805"), "{truth:?}");
        assert!(!kind("track").is_empty(), "a confirmed track by the third CPI");
        assert!(dir.join("png/cpi_0003.png").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn doppler_only_waterfall() {
        let (fs, n) = (1e6, 1_000_000);
        let (x, s) = sdr_radar::synth::scene(n, fs, 0, -25.0, 11);
        let dir = std::env::temp_dir().join(format!("rustsdr-doppler-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("close.cf32");
        let meta = Sidecar { format: recording::FORMAT.into(), sample_rate: fs, frequencies: vec![600e6; 2], channels: 2, mode: "coherent".into(), start_unix_s: 0.0, calibration: serde_json::Value::Null };
        std::fs::write(recording::sidecar_path(&file), serde_json::to_string(&meta).unwrap()).unwrap();
        let mut w = BufWriter::new(std::fs::File::create(&file).unwrap());
        recording::write_block(&mut w, &[&x, &s], n).unwrap();
        drop(w);
        let args = RadarArgs { file, illuminator: "dvbt".into(), cpi: 0.25, out: Some(dir.join("png")), reference: 0, surveillance: 1, max_range: 30.0, max_doppler: Some(100.0), taps: 8, nlms: None, threshold: 13.0, adsb: None, tx: None, rx: None, doppler_only: true };
        let mut lines = Vec::new();
        run(&args, &AtomicBool::new(false), &mut |v| lines.push(v)).unwrap();
        assert_eq!(lines.len(), 4, "one peak per CPI: {lines:?}");
        assert!(lines.iter().all(|l| l["kind"] == "doppler" && (l["doppler_hz"].as_f64().unwrap() + 25.0).abs() <= 4.0), "{lines:?}");
        assert!(dir.join("png/doppler.png").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn adsb_log_lines() {
        let dir = std::env::temp_dir().join(format!("rustsdr-adsb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("adsb.jsonl");
        std::fs::write(&p, "{\"kind\":\"aircraft\",\"t\":10.0,\"data\":{\"icao\":\"4B1805\",\"lat\":55.0,\"lon\":12.0,\"altitude_ft\":30000,\"messages\":1,\"age_s\":0,\"gone\":false}}\n\
            {\"kind\":\"aircraft\",\"t\":20.0,\"data\":{\"icao\":\"4B1805\",\"lat\":55.1,\"lon\":12.0,\"altitude_ft\":30000,\"messages\":2,\"age_s\":0,\"gone\":false}}\n\
            {\"kind\":\"level\",\"data\":{}}\nnot json\n").unwrap();
        let log = read_adsb(&p).unwrap();
        assert_eq!(log.len(), 2);
        let mut truth = Truth::new(&log);
        assert!(truth.at(5.0).is_empty());
        assert_eq!(truth.at(15.0)[0].lat, Some(55.0));
        assert_eq!(truth.at(25.0)[0].lat, Some(55.1));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
