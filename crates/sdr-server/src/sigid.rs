//! `rustsdr sigid`: download the Signal Identification Wiki database, then look signals up.

use crate::source::parse_hz;
use sdr_sigid::{Filter, fetch};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct SigidArgs {
    /// `download` (about 300 MB from GitHub, once), or a frequency like 4625k or 433.92M.
    #[arg(required_unless_present = "search")]
    what: Option<String>,
    /// Signal bandwidth, e.g. 12.5k (matches ±50 %).
    #[arg(long, value_parser = parse_hz)]
    bandwidth: Option<f64>,
    /// Autocorrelation peak in ms, e.g. 106.66 (matches ±5 %).
    #[arg(long)]
    acf: Option<f64>,
    /// Only these modulations, e.g. --modulation FSK --modulation PSK.
    #[arg(long)]
    modulation: Vec<String>,
    /// Find by name, description, mode or category instead.
    #[arg(long)]
    search: Option<String>,
}

pub fn run(a: &SigidArgs, stop: &AtomicBool) -> Result<(), String> {
    let config = sdr_mcp::net::config_dir().ok_or("no home folder for the settings")?;
    if a.what.as_deref() == Some("download") {
        let started = std::time::Instant::now();
        let tag = fetch::latest()?;
        if sdr_sigid::installed(&config).as_deref() == Some(&tag) {
            eprintln!("Signal database {tag} is already installed (newest).");
            return Ok(());
        }
        eprintln!("Downloading signal database {tag} (about {} MB) from GitHub…", fetch::APPROX_BYTES / 1_000_000);
        let mut shown = 0;
        let n = fetch::download(&config, &tag, |done| {
            if done >> 24 != shown {
                shown = done >> 24;
                eprint!("\r{} MB", done / 1_000_000);
            }
        }, || stop.load(Ordering::Relaxed))?;
        eprintln!("\rInstalled {tag}: {n} signals in {} ({:.0} s).", sdr_sigid::dir(&config).display(), started.elapsed().as_secs_f64());
        eprintln!("{}", sdr_sigid::ATTRIBUTION);
        return Ok(());
    }
    let all = sdr_sigid::load_all(&config);
    if all.is_empty() {
        return Err("no signal database yet: run `rustsdr sigid download` first (about 300 MB from GitHub)".into());
    }
    let mut f = match &a.what {
        Some(hz) => Filter::measured(parse_hz(hz)?, a.bandwidth, a.acf),
        None => Filter::default(),
    };
    f.text = a.search.clone().unwrap_or_default();
    f.modulation = a.modulation.clone();
    let hits = sdr_sigid::find(&all, &f);
    if hits.is_empty() {
        println!("No matches.");
    }
    for h in hits.iter().take(10) {
        let s = h.signal;
        println!("{}{}", s.title, if s.mine { "  (yours)" } else { "" });
        let mods = s.modulation.iter().chain(&s.mode).map(|m| m.value.as_str()).collect::<Vec<_>>().join(", ");
        let bw = sdr_sigid::list(&s.bandwidth, sdr_sigid::format_hz);
        let bw = if bw.is_empty() { bw } else { format!("bandwidth {bw}") };
        println!("    {}  {bw}  {mods}", s.frequency_text());
        let why = h.why.iter().cloned().chain(s.wiki_url()).collect::<Vec<_>>().join("; ");
        println!("    {why}");
    }
    if hits.len() > 10 {
        println!("… and {} more.", hits.len() - 10);
    }
    println!("{}", sdr_sigid::ATTRIBUTION);
    Ok(())
}
