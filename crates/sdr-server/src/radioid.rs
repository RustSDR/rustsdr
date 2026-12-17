//! `rustsdr radioid`: download RadioID.net's amateur lists (DMR and NXDN IDs, DMR repeaters) and
//! look up a radio ID offline. The lists are also used to name callers in `--decode digital`.

use sdr_radioid::{Fetched, LISTS, Names};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct RadioidArgs {
    /// `download` (or update: only changed lists are fetched again) or a radio ID to look up.
    what: String,
}

fn config() -> Result<PathBuf, String> {
    sdr_mcp::net::config_dir().ok_or_else(|| "no home folder for the settings".to_string())
}

pub fn run(a: &RadioidArgs) -> Result<(), String> {
    let cfg = config()?;
    if a.what == "download" {
        for (file, what) in LISTS {
            let t = std::time::Instant::now();
            let r = sdr_radioid::download(&cfg, file, |_, _| (), || false)?;
            let how = match r {
                Fetched::Updated(n) => format!("{:.1} MB downloaded", n as f64 / 1e6),
                Fetched::Unchanged => "unchanged".into(),
            };
            eprintln!("{what} ({file}): {how} in {:.1} s", t.elapsed().as_secs_f64());
        }
        eprintln!("{} → {}", sdr_radioid::CREDIT, sdr_radioid::dir(&cfg).display());
        return Ok(());
    }
    let id: u32 = a.what.parse().map_err(|_| format!("{}: give `download` or a numeric radio ID", a.what))?;
    let names = Names::new(&cfg);
    let mut found = false;
    for proto in ["DMR", "NXDN"] {
        if let Some(p) = names.get(proto, id) {
            println!("{proto} {id}: {} {}, {}, {}", p.callsign, p.first_name, p.city, p.country);
            found = true;
        }
    }
    if !found {
        let have = sdr_radioid::meta(&cfg, "user.csv").is_some();
        return Err(if have { format!("{id} is not in the lists") } else { "no lists yet: run `rustsdr radioid download` first".into() });
    }
    Ok(())
}

/// Names for `digital` events from the downloaded lists (read on first use), if there are any.
pub fn annotator() -> Option<impl Fn(&mut serde_json::Value) + Send + 'static> {
    let cfg = config().ok()?;
    sdr_radioid::meta(&cfg, "user.csv").or(sdr_radioid::meta(&cfg, "nxdn.csv"))?;
    let names = Names::new(&cfg);
    Some(move |p: &mut serde_json::Value| sdr_radioid::annotate(p, |proto, group, id| sdr_radioid::radio_name(&names, proto, group, id)))
}
