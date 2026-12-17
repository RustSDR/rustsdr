//! `rustsdr licences`: download a country's licence register, or look up who holds a frequency.

use crate::source::parse_hz;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct LicencesArgs {
    /// A frequency (e.g. 462.5625M), or `download <country>` (us, ca, fi).
    #[arg(required = true, num_args = 1..=2)]
    args: Vec<String>,
    /// Only show this country (us, ca, fi).
    #[arg(long)]
    country: Option<String>,
    /// Match licences this close to the frequency.
    #[arg(long, default_value = "12.5k")]
    tolerance: String,
    /// Rank stations nearer to this place first: lat,lon.
    #[arg(long)]
    near: Option<String>,
    /// Show at most this many.
    #[arg(long, default_value_t = 10)]
    limit: usize,
}

/// The same folder the desktop app keeps its settings and downloads in.
fn config_dir() -> Result<PathBuf, String> {
    let home = std::env::home_dir().ok_or("no home folder")?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(Into::into).unwrap_or(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(Into::into).unwrap_or(home.join(".config"))
    };
    Ok(base.join("rustsdr"))
}

fn countries() -> String {
    sdr_licences::SOURCES.iter().map(|s| format!("{} ({})", s.id, s.country)).collect::<Vec<_>>().join(", ")
}

pub fn run(a: &LicencesArgs, stop: &AtomicBool) -> Result<(), String> {
    let cfg = config_dir()?;
    if a.args[0] == "download" {
        let id = a.args.get(1).ok_or_else(|| format!("which country? {}", countries()))?;
        let src = sdr_licences::find(id).ok_or_else(|| format!("unknown country {id}; known: {}", countries()))?;
        eprintln!("{}: {} (~{} MB), {}", src.country, src.publisher, src.mb, src.licence);
        let t = std::time::Instant::now();
        let n = sdr_licences::download(&cfg, src, |s| eprint!("\r{s:<50}"), || stop.load(Ordering::Relaxed))?;
        eprintln!("\r{n} frequencies imported in {:.0} s into {}", t.elapsed().as_secs_f64(), sdr_licences::dir(&cfg, src).display());
        eprintln!("{}", src.credit);
        return Ok(());
    }
    let hz = parse_hz(&a.args[0])?;
    let tol = parse_hz(&a.tolerance)?;
    let near = match &a.near {
        Some(s) => {
            let (lat, lon) = s.split_once(',').ok_or("--near wants lat,lon")?;
            Some((lat.trim().parse().map_err(|_| "bad latitude")?, lon.trim().parse().map_err(|_| "bad longitude")?))
        }
        None => None,
    };
    if !sdr_licences::SOURCES.iter().any(|s| sdr_licences::updated(&cfg, s).is_some()) {
        return Err(format!("no licence register downloaded yet; run `rustsdr licences download <country>` ({})", countries()));
    }
    let mut found = sdr_licences::lookup(&cfg, hz as u64, tol as u64, near, usize::MAX);
    if let Some(c) = &a.country {
        found.retain(|l| l.country.eq_ignore_ascii_case(c));
    }
    if found.is_empty() {
        eprintln!("No licences within {} Hz of {} Hz.", tol, hz);
    }
    for l in found.iter().take(a.limit) {
        let dist = l.distance_km.map(|d| format!("  {d:.0} km")).unwrap_or_default();
        println!("{:.4} MHz  [{}] {}  ({}{}){dist}", l.freq_hz as f64 / 1e6, l.country, l.summary(), l.id, if l.expiry.is_empty() { String::new() } else { format!(", until {}", l.expiry) });
    }
    Ok(())
}
