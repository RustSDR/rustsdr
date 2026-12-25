//! Soak test: the Band monitor and several decoders take turns on the demo radio, through the real
//! app, for `RUSTSDR_SOAK_MINUTES` (it does nothing without it, so a run of every ignored test
//! skips it). Memory (RSS, and on macOS the physical footprint) and CPU are sampled every minute
//! into `soak.csv` in a temp folder, which also stands in for the user's config folder. It fails when memory grows steadily: a straight-line fit over the second
//! half rises faster than `RUSTSDR_SOAK_MAX_MB_PER_H` (default 10 MB an hour). macOS compresses
//! idle pages, so RSS there can fall by half while nothing is freed; the footprint, which counts
//! compressed pages, is what the fit uses there.
//! `RUSTSDR_SOAK_MINUTES=480 cargo test --release -p sdr-app --test soak -- --ignored --nocapture`

/// What takes turns with the radio, and how long each has it.
#[cfg(unix)]
const TURNS: &[&str] = &["monitor", "js8", "ft8", "ism", "adsb", "pager", "lora", "acars", "digital"];
#[cfg(unix)]
const TURN_S: u64 = 30;

/// Least-squares slope of `y` over `x`.
fn slope(pts: &[(f64, f64)]) -> f64 {
    let n = pts.len() as f64;
    let (mx, my) = pts.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
    let (sxy, sxx) = pts.iter().fold((0.0, 0.0), |a, p| (a.0 + (p.0 - mx) * (p.1 - my), a.1 + (p.0 - mx).powi(2)));
    if sxx > 0.0 { sxy / sxx } else { 0.0 }
}

/// `ps` CPU time (`[[dd-]hh:]mm:ss[.ss]`) in seconds.
fn cpu_seconds(t: &str) -> Option<f64> {
    let (days, rest) = t.split_once('-').map_or(Some((0.0, t)), |(d, r)| d.parse::<f64>().ok().map(|d| (d, r)))?;
    let s = rest.split(':').try_fold(0.0, |acc, f| f.parse::<f64>().ok().map(|v| acc * 60.0 + v))?;
    Some(days * 86_400.0 + s)
}

/// A size such as `1968K`, `151.2M` or `1.1G`, in MB.
fn megabytes(s: &str) -> Option<f64> {
    let (n, unit) = s.split_at(s.len().checked_sub(1)?);
    let scale = match unit {
        "K" => 1.0 / 1024.0,
        "M" => 1.0,
        "G" => 1024.0,
        _ => return None,
    };
    Some(n.parse::<f64>().ok()? * scale)
}

/// This process's resident memory (MB) and CPU time used so far (s).
#[cfg(unix)]
fn usage() -> Option<(f64, f64)> {
    let out = std::process::Command::new("ps").args(["-o", "rss=,time=", "-p", &std::process::id().to_string()]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let mut f = s.split_whitespace();
    let rss_kb: f64 = f.next()?.parse().ok()?;
    Some((rss_kb / 1024.0, cpu_seconds(f.next()?)?))
}

/// macOS: this process's physical footprint (MB), compressed pages included.
#[cfg(unix)]
fn footprint() -> Option<f64> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("vmmap").args(["--summary", &std::process::id().to_string()]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let line = s.lines().find(|l| l.starts_with("Physical footprint:"))?;
    megabytes(line.split_whitespace().last()?)
}

#[test]
fn slope_and_cpu_time() {
    assert!(slope(&[(0.0, 100.0), (1.0, 100.0), (2.0, 100.0)]).abs() < 1e-9);
    assert!((slope(&[(0.0, 100.0), (1.0, 112.0), (2.0, 118.0)]) - 9.0).abs() < 1e-9);
    assert_eq!(cpu_seconds("1:02.50"), Some(62.5));
    assert_eq!(cpu_seconds("01:00:03"), Some(3603.0));
    assert_eq!(cpu_seconds("2-00:00:01"), Some(172_801.0));
    assert_eq!(cpu_seconds("abc"), None);
    assert_eq!(megabytes("1536K"), Some(1.5));
    assert_eq!(megabytes("151.5M"), Some(151.5));
    assert_eq!(megabytes("2G"), Some(2048.0));
    assert_eq!(megabytes("12"), None);
}

#[cfg(unix)]
#[test]
#[ignore]
fn soak_monitor_and_decoders_on_the_demo() {
    use egui_kittest::Harness;
    use sdr_app::app::{App, Options};
    use std::io::Write;
    use std::time::{Duration, Instant};

    let Some(minutes) = std::env::var("RUSTSDR_SOAK_MINUTES").ok().and_then(|m| m.parse::<u64>().ok()) else {
        println!("soak: skipped, set RUSTSDR_SOAK_MINUTES");
        return;
    };
    let limit: f64 = std::env::var("RUSTSDR_SOAK_MAX_MB_PER_H").ok().and_then(|m| m.parse().ok()).unwrap_or(10.0);
    let dir = std::env::temp_dir().join(format!("rustsdr-soak-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: set before the app or any other thread of this test starts; the user's own settings,
    // logs and stores stay untouched.
    unsafe {
        std::env::set_var("HOME", &dir);
        std::env::set_var("XDG_CONFIG_HOME", dir.join(".config"));
    }
    let csv_path = dir.join("soak.csv");
    let mut csv = std::fs::File::create(&csv_path).unwrap();
    writeln!(csv, "minute,rss_mb,footprint_mb,cpu_percent,turn").unwrap();
    println!("soak: {minutes} min, CSV in {}", csv_path.display());

    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_size(eframe::egui::Vec2::new(1440.0, 900.0))
        .build_eframe(|cc| App::new(cc, Options { open: Some("demo".into()), audio: false }));
    // About the frame rate of the app while the spectrum runs.
    let frames = |h: &mut Harness<'static, App>, d: Duration| {
        let end = Instant::now() + d;
        while Instant::now() < end {
            h.step();
            std::thread::sleep(Duration::from_millis(33));
        }
    };
    frames(&mut h, Duration::from_secs(5));

    let start = Instant::now();
    let total = Duration::from_secs(minutes * 60);
    let (mut samples, mut last_cpu, mut next_sample, mut turn) = (Vec::new(), usage().unwrap().1, start + Duration::from_secs(60), 0);
    while start.elapsed() < total {
        let name = TURNS[turn % TURNS.len()];
        if name == "monitor" {
            h.state_mut().run_decoder(None);
            frames(&mut h, Duration::from_secs(1));
            if !h.state().radio_in_use().iter().any(|u| u == "Band monitor") {
                h.state_mut().watch_band(None);
            }
        } else {
            h.state_mut().run_decoder(Some(name));
            frames(&mut h, Duration::from_secs(1));
            // With no receiver yet the first press only adds one.
            if h.state().radio_in_use().is_empty() {
                h.state_mut().run_decoder(Some(name));
            }
        }
        let end = Instant::now() + Duration::from_secs(TURN_S);
        while Instant::now() < end {
            frames(&mut h, Duration::from_secs(1));
            if Instant::now() >= next_sample {
                let ((rss, cpu), foot) = (usage().unwrap(), footprint());
                let minute = samples.len() + 1;
                let pct = (cpu - last_cpu) / 60.0 * 100.0;
                last_cpu = cpu;
                next_sample += Duration::from_secs(60);
                let foot_s = foot.map_or(String::new(), |f| format!("{f:.1}"));
                writeln!(csv, "{minute},{rss:.1},{foot_s},{pct:.0},{name}").unwrap();
                println!("soak: minute {minute}: RSS {rss:.1} MB, footprint {foot_s} MB, CPU {pct:.0} %, {name}");
                samples.push((minute as f64 / 60.0, foot.unwrap_or(rss)));
            }
        }
        turn += 1;
    }
    let kinds = h.state().event_kinds();
    println!("soak: events by kind: {:?}", kinds.iter().map(|(k, v)| (k.as_str(), v.0)).collect::<Vec<_>>());
    let second_half = &samples[samples.len() / 2..];
    let growth = slope(second_half);
    let rss: Vec<f64> = samples.iter().map(|s| s.1).collect();
    println!(
        "soak: memory first {:.1} MB, last {:.1} MB, peak {:.1} MB; second-half trend {growth:+.1} MB/h (limit {limit})",
        rss[0],
        rss[rss.len() - 1],
        rss.iter().copied().fold(0.0, f64::max)
    );
    assert!(kinds.len() >= 3, "too few decoders heard anything: {:?}", kinds.keys());
    assert!(growth <= limit, "memory grows {growth:+.1} MB/h over the second half (limit {limit}); see {}", csv_path.display());
}
