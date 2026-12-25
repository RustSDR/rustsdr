//! `rustsdr position`: runs decoders on a radio or an IQ file for a while, collects their VOR
//! radials, DAB TII delays and cell timings and levels, and prints the receiver's own position by
//! each method and combined (`sdr-position`). The transmitter list and the cell calibrations are
//! the app's (`<config>/position/`), or a file given with --db. The position is only printed.

use crate::source::{RadioArgs, SourceArgs, open, registry, run_engine};
use sdr_core::Event;
use sdr_position::{Calibration, Collector, Options, Report, Transmitter};
use sdr_dev_file::FileDevices;
use sdr_session::{Engine, Session};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

#[derive(clap::Args)]
pub struct PositionArgs {
    #[command(flatten)]
    pub source: SourceArgs,
    /// Give the decoders with --decode: vor, dab, cellscan or gsm (repeatable).
    #[command(flatten)]
    pub radio: RadioArgs,
    /// How long to listen.
    #[arg(long, default_value_t = 30.0)]
    pub seconds: f64,
    /// The transmitter list: the app's transmitters.json, OurAirports' navaids.csv, an OpenCellID
    /// export or your own CSV (default: the app's list).
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// You are at this known position (LAT,LON): store the cells' frame timing for later runs.
    #[arg(long, value_name = "LAT,LON")]
    pub calibrate: Option<String>,
    /// Print JSON instead of text.
    #[arg(long)]
    pub json: bool,
    /// Also from the Wi-Fi networks around (scanned here), with --wifi-list and/or --beacondb.
    #[arg(long)]
    pub wifi: bool,
    /// Your own access points, a CSV of bssid,lat,lon: solved here, nothing is sent.
    #[arg(long, value_name = "CSV", requires = "wifi")]
    pub wifi_list: Option<PathBuf>,
    /// Ask BeaconDB (beacondb.net), an outside service: sends the networks' addresses (BSSID),
    /// signal, frequency and age, never their names.
    #[arg(long, requires = "wifi")]
    pub beacondb: bool,
}

fn parse_lat_lon(s: &str) -> Result<(f64, f64), String> {
    let (a, b) = s.split_once(',').ok_or_else(|| format!("{s}: give LAT,LON, e.g. 55.676,12.568"))?;
    let (lat, lon) = (a.trim().parse::<f64>(), b.trim().parse::<f64>());
    match (lat, lon) {
        (Ok(lat), Ok(lon)) if lat.abs() <= 90.0 && lon.abs() <= 180.0 => Ok((lat, lon)),
        _ => Err(format!("{s}: not a position")),
    }
}

/// The transmitters in `path`: the app's JSON list or any CSV `sdr_position::db::parse_csv` reads.
pub fn load_db(path: &Path) -> Result<Vec<Transmitter>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    } else {
        sdr_position::db::parse_csv(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// Scans Wi-Fi (with --wifi), listens (with decoders), then solves; `dir` is where the app keeps
/// its position files (None: nowhere).
pub fn measure(a: &PositionArgs, dir: Option<&Path>, stop: &AtomicBool) -> Result<Report, String> {
    if a.radio.decode.is_empty() && !a.wifi {
        return Err("give the decoders to run: --decode vor, --decode dab, --decode cellscan or --decode gsm (or --wifi)".into());
    }
    let wifi = match a.wifi.then(|| crate::wifi_fix::fix(a.wifi_list.as_deref(), a.beacondb)) {
        Some(Err(e)) if a.radio.decode.is_empty() => return Err(e),
        Some(Err(e)) => {
            eprintln!("Wi-Fi: {e}");
            None
        }
        Some(Ok(f)) => f,
        None => None,
    };
    let mut r = if a.radio.decode.is_empty() { sdr_position::solve(&Collector::default(), &[], &[], &Options::default(), None, crate::radar::now_unix()) } else { listen(a, dir, stop)? };
    if let Some((f, n)) = wifi {
        r.add(sdr_position::Method::Wifi, f, n);
    }
    Ok(r)
}

fn listen(a: &PositionArgs, dir: Option<&Path>, stop: &AtomicBool) -> Result<Report, String> {
    let known = a.calibrate.as_deref().map(parse_lat_lon).transpose()?;
    let db = match (&a.db, dir.map(|d| d.join("transmitters.json"))) {
        (Some(p), _) => load_db(p)?,
        (None, Some(p)) if p.exists() => load_db(&p)?,
        _ => {
            eprintln!("No transmitter list yet: download one in the app's Position tab, or give --db.");
            Vec::new()
        }
    };
    let cal_path = dir.map(|d| d.join("calibration.json"));
    let mut cal: Vec<Calibration> = cal_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut session = Session::new(registry(FileDevices::default()));
    let seen = open(&mut session, &a.source, Some(&a.radio))?;
    let mut center = seen.iter().rev().find_map(|e| if let Event::FrequencyChanged { hz } = e { Some(*hz) } else { None }).or(a.source.freq).unwrap_or(0.0);
    let offset = a.radio.offset.unwrap_or(0.0);
    let (_tx, rx) = mpsc::channel();
    let mut col = Collector::default();
    eprintln!("Listening for {} s…", a.seconds);
    run_engine(Engine::from_session(session), &rx, Some(a.seconds), stop, |e| match e {
        Event::FrequencyChanged { hz } => center = *hz,
        Event::Plugin(p) => _ = col.observe_from(p.source, &p.kind, &p.payload, Some(center + offset), crate::radar::now_unix()),
        _ => {}
    })?;
    let now = crate::radar::now_unix();
    if let Some(at) = known {
        let n = sdr_position::calibrate(&col, &db, at, &mut cal, now);
        eprintln!("{n} cells calibrated at {:.5}, {:.5}.", at.0, at.1);
        if let Some(p) = &cal_path {
            _ = std::fs::create_dir_all(p.parent().unwrap_or(p));
            std::fs::write(p, serde_json::to_string(&cal).unwrap_or_default()).map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    Ok(sdr_position::solve(&col, &db, &cal, &Options::default(), known, now))
}

fn fix_text(f: &sdr_position::Fix) -> String {
    let r = sdr_position::solve::K95 * f.ellipse.major_m;
    format!("{:.5}, {:.5}  within {:.0} m (95 %){}", f.lat, f.lon, r, if f.coarse { ", coarse" } else { "" })
}

pub fn run(a: &PositionArgs, stop: &AtomicBool) -> Result<(), String> {
    let dir = sdr_mcp::net::config_dir().map(|d| d.join("position"));
    let r = measure(a, dir.as_deref(), stop)?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?);
        return Ok(());
    }
    println!("Measurements:");
    if r.rows.is_empty() {
        println!("  none heard");
    }
    for w in &r.rows {
        println!("  {:<34} {:<28} {}", w.label, w.value, w.transmitter.as_deref().unwrap_or("(not in the transmitter list)"));
    }
    println!("Fixes:");
    for m in &r.methods {
        let what = m.fix.as_ref().map_or_else(|| if m.degenerate { format!("no fix: {}", m.note) } else { m.note.clone() }, fix_text);
        println!("  {:<34} {what}", m.method.name());
    }
    match &r.combined {
        Some(c) => println!("  {:<34} {}", format!("Combined ({})", c.methods.iter().map(|m| format!("{m:?}").to_lowercase()).collect::<Vec<_>>().join(", ")), fix_text(&c.fix)),
        None => println!("  Combined                           no fix yet"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_parse() {
        assert_eq!(parse_lat_lon("55.5, 12.25").unwrap(), (55.5, 12.25));
        assert!(parse_lat_lon("55.5").is_err() && parse_lat_lon("95,12").is_err());
    }

    /// A generated VOR recording (radial 123°, 114.5 MHz) through the real decoder: the radial is
    /// read and matched to the listed VOR; one station alone is not a fix, and says so.
    #[test]
    fn vor_recording_gives_a_bearing() {
        let dir = std::env::temp_dir().join(format!("rustsdr_position_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (rate, off) = (48_000.0, 5_000.0);
        let data = dir.join("vor.sigmf-data");
        let env = sdr_ch_vor::synth::vor(123.0, "RSD", 8.0, rate);
        let bytes: Vec<u8> = env
            .iter()
            .enumerate()
            .flat_map(|(i, &a)| {
                let ph = std::f64::consts::TAU * off * i as f64 / rate;
                [a * ph.cos() as f32, a * ph.sin() as f32].into_iter().flat_map(f32::to_le_bytes)
            })
            .collect();
        std::fs::write(&data, bytes).unwrap();
        sdr_dev_file::write_sigmf_meta(&data, rate, 114.5e6 - off, "VOR test").unwrap();
        let db = dir.join("tx.csv");
        std::fs::write(&db, "kind,id,name,lat,lon,freq_hz,mag_var_deg\nvor,RSD,Roskilde,55.585,12.13,114500000,4\n").unwrap();
        let args = PositionArgs {
            source: SourceArgs { device: data.display().to_string(), freq: None, rate: None, gain: None, sets: vec![] },
            radio: RadioArgs { mode: None, bandwidth: None, offset: Some(off), squelch: None, volume: 1.0, decode: vec!["vor".into()] },
            seconds: 6.0,
            db: Some(db),
            calibrate: None,
            json: true,
            wifi: false,
            wifi_list: None,
            beacondb: false,
        };
        let r = measure(&args, Some(&dir), &AtomicBool::new(false)).unwrap();
        _ = std::fs::remove_dir_all(&dir);
        let row = r.rows.iter().find(|w| w.method == sdr_position::Method::Bearings).unwrap_or_else(|| panic!("no VOR reading: {r:?}"));
        assert_eq!(row.transmitter.as_deref(), Some("Roskilde"), "{r:?}");
        let radial: f64 = row.value.trim_start_matches("radial ").trim_end_matches("° magnetic").parse().unwrap();
        assert!((radial - 123.0).abs() < 2.0, "{row:?}");
        let b = &r.methods[0];
        assert!(b.fix.is_none() && b.used == 1 && b.note.contains("2 stations"), "{b:?}");
        assert!(r.combined.is_none());
        assert!(measure(&PositionArgs { radio: RadioArgs { decode: vec![], ..args.radio }, ..args }, None, &AtomicBool::new(false)).is_err());
    }
}
