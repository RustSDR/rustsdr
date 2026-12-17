//! `rustsdr survey`: find the digital-voice carriers in a band and name their protocol (DSD+-style survey).

use crate::source::{SourceArgs, open_device, parse_hz};
use sdr_session::survey::{Found, csv, pass};
use std::sync::atomic::AtomicBool;

#[derive(clap::Args, Clone)]
pub struct SurveyArgs {
    /// Lowest frequency, e.g. 438M.
    #[arg(value_parser = parse_hz)]
    pub from: f64,
    /// Highest frequency, e.g. 439M.
    #[arg(value_parser = parse_hz)]
    pub to: f64,
    /// rtlsdr, hackrf, msi2500 (or `driver:ID`), `rtltcp://HOST:PORT` or `demo`.
    #[arg(long, short, default_value = "rtlsdr")]
    pub device: String,
    /// Sample rate, e.g. 2.048M.
    #[arg(long, short, value_parser = parse_hz)]
    pub rate: Option<f64>,
    /// Tuner gain in dB, or `auto`.
    #[arg(long, short)]
    pub gain: Option<String>,
    /// Any device setting as key=value.
    #[arg(long = "set", value_name = "KEY=VALUE")]
    pub sets: Vec<String>,
    /// Sweeps of the band; a carrier that talks now and then needs a few.
    #[arg(long, short, default_value_t = 3)]
    pub passes: u32,
    /// CSV (`mhz,protocol,code,peak_db,seen`) instead of a table.
    #[arg(long)]
    pub csv: bool,
}

fn table(found: &[Found]) -> String {
    let mut s = format!("{:>12}  {:<16} {:<8} {:>7}  {:>4}\n", "MHz", "protocol", "code", "level", "seen");
    for f in found {
        let what = if f.what.is_empty() { "no digital sync" } else { &f.what };
        s += &format!("{:>12.5}  {:<16} {:<8} {:>4.0} dB  {:>3}×\n", f.hz / 1e6, what, f.code, f.peak_db, f.seen);
    }
    s
}

pub fn run(a: &SurveyArgs, stop: &AtomicBool) -> Result<(), String> {
    let mut dev = open_device(&SourceArgs { device: a.device.clone(), freq: None, rate: a.rate, gain: a.gain.clone(), sets: a.sets.clone() })?;
    let (from, to) = (a.from.min(a.to), a.from.max(a.to));
    eprintln!("Surveying {:.4}–{:.4} MHz, {} pass(es). Receive only. Ctrl-C stops after the current carrier.", from / 1e6, to / 1e6, a.passes);
    let mut found = Vec::new();
    for _ in 0..a.passes {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let identify = |iq: &[_], rate| sdr_ch_dmr::identify(iq, rate).map(|i| (i.protocol.to_string(), i.code()));
        pass(dev.as_mut(), from, to, &mut found, stop, |n| eprintln!("{n}"), identify).map_err(|e| e.to_string())?;
    }
    print!("{}", if a.csv { csv(&found) } else { table(&found) });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One aligned line per carrier; an unnamed carrier says so.
    #[test]
    fn demo_survey_table() {
        let f = |hz: f64, what: &str, code: &str| Found { hz, what: what.into(), code: code.into(), peak_db: -20.4, seen: 2 };
        let t = table(&[f(438.6125e6, "DMR", "CC 1"), f(438.8e6, "", "")]);
        assert!(t.contains("   438.61250  DMR              CC 1      -20 dB    2×"), "{t}");
        assert!(t.contains("no digital sync"), "{t}");
    }
}
