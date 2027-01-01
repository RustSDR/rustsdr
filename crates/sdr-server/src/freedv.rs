//! `rustsdr freedv`: build the FreeDV decoder (librade) on this computer, download the Mondrian
//! voice weights, or say whether they are there.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct FreedvArgs {
    /// `install` (downloads the FreeDV project's rade_c source, about 46 MB, and builds it: needs
    /// CMake and a C compiler), `mondrian` or `mondrian-lite` (downloads the Mondrian voice weights,
    /// 15 MB or 3.2 MB) or `status`.
    #[arg(default_value = "status")]
    what: String,
}

pub fn run(a: &FreedvArgs, stop: &AtomicBool) -> Result<(), String> {
    let config = sdr_core::config_dir(None).ok_or("no home folder for the settings")?;
    match a.what.as_str() {
        "install" => {
            let started = std::time::Instant::now();
            let lib = sdr_freedv::install::install(&config, |line| eprintln!("{line}"), || stop.load(Ordering::Relaxed))?;
            eprintln!("Installed the FreeDV decoder {} in {} ({:.0} s).", sdr_freedv::install::VERSION, lib.display(), started.elapsed().as_secs_f64());
            eprintln!("Listen with: rustsdr listen --device rtlsdr --freq 14.236M --decode freedv");
            Ok(())
        }
        "mondrian" | "mondrian-lite" => {
            let path = sdr_freedv::mondrian::install(&config, a.what == "mondrian-lite", |line| eprintln!("{line}"), || stop.load(Ordering::Relaxed))?;
            eprintln!("Installed the Mondrian voice in {}.", path.display());
            eprintln!(r#"Listen with: rustsdr listen --device rtlsdr --freq 14.236M --decode 'freedv:{{"mode":"mondrian"}}'"#);
            Ok(())
        }
        "status" => {
            match sdr_freedv::mondrian::weights() {
                Some(p) => println!("Mondrian voice: {}", p.display()),
                None => println!("Mondrian voice not installed: run `rustsdr freedv mondrian` (or `mondrian-lite`)."),
            }
            match (sdr_freedv::install::installed(&config), sdr_freedv::library()) {
                (_, Some(lib)) if std::env::var_os("RUSTSDR_RADE_LIB").is_some() => println!("Using {} (RUSTSDR_RADE_LIB).", lib.display()),
                (Some(v), Some(lib)) => println!("FreeDV decoder {v} installed: {}", lib.display()),
                _ => {
                    println!("Not installed: run `rustsdr freedv install`.");
                    if let Some(m) = sdr_freedv::install::missing_tools() {
                        println!("First: {m}.");
                    }
                }
            }
            Ok(())
        }
        other => Err(format!("unknown `{other}`: use `rustsdr freedv install`, `rustsdr freedv mondrian`, `rustsdr freedv mondrian-lite` or `rustsdr freedv status`")),
    }
}
