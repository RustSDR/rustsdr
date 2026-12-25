//! `rustsdr satfix`: the receiver's position from satellite Doppler, from `sat_doppler` events
//! (JSON lines) or from an IQ recording of a pass (the carrier tracker first), with element sets.

use sdr_core::{Complex32, DeviceInfo};
use sdr_plugin_api::{ChannelOutput, DevicePlugin, RxChannelPlugin};
use sdr_sat::doppler_fix::{self, SatDoppler};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct SatfixArgs {
    /// `sat_doppler` events as JSON lines (.jsonl or .json; bare or as `{ kind, payload }`), or an
    /// IQ recording of a pass (WAV, SigMF, cu8, cs8, cs16, cf32, …).
    file: String,
    /// Element sets of the satellites heard (TLE text, downloaded from CelesTrak or Space-Track).
    #[arg(long)]
    tle: PathBuf,
    /// Receiver height above the ellipsoid in metres.
    #[arg(long, default_value_t = 0.0)]
    alt: f64,
    /// Print the fixes as JSON.
    #[arg(long)]
    json: bool,
    /// Recording: the satellite heard (its NORAD number).
    #[arg(long)]
    norad: Option<u64>,
    /// Recording: its centre frequency (read from a rustsdr_<unix>_<Hz>Hz_… name when left out).
    #[arg(long, value_parser = crate::source::parse_hz)]
    freq: Option<f64>,
    /// Recording: Unix time of its first sample (read from the name when left out).
    #[arg(long)]
    start: Option<f64>,
    /// Recording: the satellite's downlink, when it is not at the centre (e.g. 137.9M).
    #[arg(long, value_parser = crate::source::parse_hz)]
    downlink: Option<f64>,
    /// Recording: how the carrier shows: carrier (NOAA's beacon, CW), bpsk (Orbcomm), qpsk (Meteor
    /// LRPT) or fm (NOAA APT, ISS APRS).
    #[arg(long, default_value = "carrier")]
    mode: String,
    /// Recording: how far the carrier may be from the downlink (Hz); for fm also half the signal's width.
    #[arg(long, value_parser = crate::source::parse_hz, default_value = "5k")]
    span: f64,
    /// Recording: sample rate of a raw file.
    #[arg(long, value_parser = crate::source::parse_hz)]
    rate: Option<f64>,
    /// Recording: sample format of a raw file when the extension does not say.
    #[arg(long)]
    fmt: Option<String>,
    /// Recording: write the measured Doppler track here (sat_doppler JSON lines, for later runs).
    #[arg(long)]
    track: Option<PathBuf>,
}

pub fn run(a: &SatfixArgs, stop: &AtomicBool) -> Result<(), String> {
    lines(a, stop, &mut |l| println!("{l}"))
}

/// The start time and centre frequency in a `rustsdr_<unix>_<Hz>Hz_<rate>sps.<ext>` file name.
fn name_hints(path: &str) -> (Option<f64>, Option<f64>) {
    let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or("");
    let parts: Vec<&str> = name.split('_').collect();
    match parts.as_slice() {
        ["rustsdr", t, f, ..] => (t.parse().ok(), f.strip_suffix("Hz").and_then(|f| f.parse().ok())),
        _ => (None, None),
    }
}

fn read_events(text: &str) -> Vec<SatDoppler> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| serde_json::from_value(if v["kind"] == "sat_doppler" { v["payload"].clone() } else { v }).ok())
        .collect()
}

/// Runs the carrier tracker over a recording.
fn track(a: &SatfixArgs, sats: &[sdr_sat::Satellite], stop: &AtomicBool) -> Result<Vec<SatDoppler>, String> {
    let (hint_t, hint_f) = name_hints(&a.file);
    let norad = a.norad.ok_or("a recording needs --norad")?;
    let start = a.start.or(hint_t).ok_or("a recording needs --start (Unix time of its first sample)")?;
    let centre = a.freq.or(hint_f).ok_or("a recording needs --freq (its centre frequency)")?;
    let downlink = a.downlink.unwrap_or(centre);
    let name = sats.iter().find(|s| s.norad_id == norad).map(|s| s.name.clone()).unwrap_or_default();
    let mut id = a.file.clone();
    let q: Vec<String> = a.rate.map(|r| format!("rate={r}")).into_iter().chain(a.fmt.as_ref().map(|f| format!("fmt={f}"))).collect();
    if !q.is_empty() {
        id = format!("{id}?{}", q.join("&"));
    }
    let mut dev = sdr_dev_file::FileDevices::default().open(&DeviceInfo { driver: "file".into(), id, label: String::new() }).map_err(|e| e.to_string())?;
    let rate = dev.sample_rate();
    let settings = serde_json::json!({ "norad": norad, "name": name, "rf_hz": downlink, "unix": start, "mode": a.mode, "span_hz": a.span });
    let mut ch = sdr_ch_satdoppler::SatDopplerPlugin.create(settings, rate).map_err(|e| e.to_string())?;
    // The device loops; read the file once.
    let total = (dev.settings()["length_s"].as_f64().unwrap_or(0.0) * rate).round() as u64;
    let step = sdr_dsp::cis(-std::f64::consts::TAU * (downlink - centre) / rate);
    let mut phasor = Complex32::new(1.0, 0.0);
    let mut buf = vec![Complex32::default(); 65_536];
    let mut out = ChannelOutput::default();
    let mut done = 0u64;
    while done < total && !stop.load(Ordering::Relaxed) {
        let want = buf.len().min((total - done) as usize);
        let got = dev.read(&mut buf[..want]).map_err(|e| e.to_string())?;
        if got == 0 {
            break;
        }
        for z in &mut buf[..got] {
            *z *= phasor;
            phasor *= step;
        }
        phasor /= phasor.norm();
        ch.process(&buf[..got], &mut out);
        done += got as u64;
    }
    Ok(out.events.into_iter().filter_map(|e| serde_json::from_value(e.payload).ok()).collect())
}

fn lines(a: &SatfixArgs, stop: &AtomicBool, out: &mut dyn FnMut(String)) -> Result<(), String> {
    let tle = std::fs::read_to_string(&a.tle).map_err(|e| format!("{}: {e}", a.tle.display()))?;
    let sats = sdr_sat::parse_tle(&tle);
    if sats.is_empty() {
        return Err(format!("{}: no element sets", a.tle.display()));
    }
    let lower = a.file.to_lowercase();
    let obs = if lower.ends_with(".jsonl") || lower.ends_with(".json") {
        read_events(&std::fs::read_to_string(&a.file).map_err(|e| format!("{}: {e}", a.file))?)
    } else {
        let obs = track(a, &sats, stop)?;
        if let Some(p) = &a.track {
            let text: String = obs.iter().map(|o| serde_json::to_string(o).unwrap_or_default() + "\n").collect();
            std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        obs
    };
    let fixes = doppler_fix::solve(&obs, &sats, a.alt / 1e3);
    if a.json {
        out(serde_json::to_string(&fixes).unwrap_or_default());
        return Ok(());
    }
    let heard = obs.iter().map(|o| o.norad).collect::<std::collections::BTreeSet<_>>().len();
    out(format!("{} measurements of {heard} satellite(s)", obs.len()));
    if fixes.is_empty() {
        out("No fix: too few measurements match an element set.".into());
    }
    for (i, f) in fixes.iter().enumerate() {
        let e = &f.ellipse;
        out(format!(
            "fix {}: {:.5}, {:.5}  ellipse {:.0} x {:.0} m at {:.0}°  misfit {:.2} Hz rms  ({})",
            i + 1,
            f.lat,
            f.lon,
            e.semi_major_m,
            e.semi_minor_m,
            e.angle_deg,
            f.residual_hz,
            f.sats.join(", ")
        ));
    }
    if fixes.len() > 1 {
        out("More than one place fits (either side of the ground track): add a pass of another satellite.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TLE: &str = "METEOR-M2 3
1 57166U 23091A   26358.78947544  .00000001  00000+0  19342-4 0  9995
2 57166  98.5839  49.6075 0003580 352.4995   7.6130 14.24059011181647
METEOR-M2 4
1 59051U 24039A   26357.19117347 -.00000032  00000+0  53053-5 0  9990
2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135
";

    fn args(file: &std::path::Path, tle: &std::path::Path) -> SatfixArgs {
        SatfixArgs { file: file.display().to_string(), tle: tle.into(), alt: 0.0, json: false, norad: None, freq: None, start: None, downlink: None, mode: "carrier".into(), span: 5e3, rate: None, fmt: None, track: None }
    }

    #[test]
    fn file_names_carry_the_start_and_the_frequency() {
        assert_eq!(name_hints("/x/rustsdr_1797980791_137100000Hz_250000sps.wav"), (Some(1_797_980_791.0), Some(137.1e6)));
        assert_eq!(name_hints("pass.cu8"), (None, None));
        let line = r#"{"kind":"sat_doppler","payload":{"norad":1,"name":"","unix_s":2.0,"freq_hz":3.0,"snr_db":20.0}}"#;
        assert_eq!(read_events(&format!("{line}\nnot json\n{{\"norad\":1}}")).len(), 1);
    }

    #[test]
    fn events_give_a_fix_and_a_recording_gives_a_track() {
        let dir = std::env::temp_dir().join(format!("rustsdr-satfix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tle = dir.join("tle.txt");
        std::fs::write(&tle, TLE).unwrap();
        // Two passes heard at a made-up place, without noise.
        let home = sdr_sat::Geo { lat: 52.1, lon: -1.3, alt_km: 0.0 };
        let mut text = String::new();
        for (s, f) in sdr_sat::parse_tle(TLE).iter().zip([137.9e6, 137.1e6]) {
            let p = s.passes(home, s.epoch_unix(), 48.0).into_iter().find(|p| p.max_elevation > 20.0).unwrap();
            for k in 0..((p.set - p.rise) as usize) {
                let t = p.rise + k as f64;
                let l = s.look(home, t).unwrap();
                if l.elevation > 5.0 {
                    let o = SatDoppler { norad: s.norad_id, name: s.name.clone(), unix_s: t, freq_hz: l.doppler(f), snr_db: 30.0 };
                    text += &(serde_json::to_string(&o).unwrap() + "\n");
                }
            }
        }
        let events = dir.join("track.jsonl");
        std::fs::write(&events, text).unwrap();
        let stop = AtomicBool::new(false);
        let mut got = Vec::new();
        lines(&args(&events, &tle), &stop, &mut |l| got.push(l)).unwrap();
        // The light-time left out here moves it some tens of metres.
        let ll: Vec<f64> = got[1].trim_start_matches("fix 1: ").split([',', ' ']).filter_map(|x| x.parse().ok()).take(2).collect();
        assert!(got.len() == 2 && doppler_fix::distance_m((ll[0], ll[1]), (52.1, -1.3)) < 100.0, "{got:?}");

        // Six seconds of a carrier 1 kHz above a 137.9 MHz centre, 20 kS/s cf32.
        let rate = 20_000.0;
        let bytes: Vec<u8> = (0..(6.0 * rate) as usize)
            .flat_map(|i| {
                let z = sdr_dsp::cis(std::f64::consts::TAU * 1000.0 * i as f64 / rate) * 0.5;
                [z.re.to_le_bytes(), z.im.to_le_bytes()].concat()
            })
            .collect();
        let rec = dir.join("rustsdr_1000_137900000Hz_20000sps.cf32");
        std::fs::write(&rec, bytes).unwrap();
        let out = dir.join("track-out.jsonl");
        let a = SatfixArgs { norad: Some(57166), rate: Some(rate), track: Some(out.clone()), ..args(&rec, &tle) };
        let mut got = Vec::new();
        lines(&a, &stop, &mut |l| got.push(l)).unwrap();
        let track = read_events(&std::fs::read_to_string(&out).unwrap());
        assert_eq!(track.len(), 6, "{got:?}");
        assert!(track.iter().all(|o| (o.freq_hz - 137.901e6).abs() < 0.1 && o.name == "METEOR-M2 3" && o.unix_s > 1000.0), "{track:?}");
        assert!(lines(&SatfixArgs { norad: None, ..args(&rec, &tle) }, &stop, &mut |_| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
