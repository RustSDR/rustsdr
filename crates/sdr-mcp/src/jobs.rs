//! Long-running tools: each borrows the device from the host on its own thread, reports progress
//! into a shared state that `job_status` reads, and gives the device back (retuned as before) when
//! it ends or `stop_job` stops it. One at a time, since there is one device.

use crate::Host;
use crate::live::unix_now;
use sdr_ch_cellscan::calibrate as cal;
use sdr_core::iq::{IqFormat, encode};
use sdr_core::{Complex32, Device};
use sdr_session::activity::{Tracker, detect};
use sdr_session::sweep::{Row, SweepConfig, Sweeper};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

type Progress<'a> = &'a dyn Fn(Value);
type Work = Box<dyn FnOnce(&mut dyn Device, &AtomicBool, Progress) -> Result<Value, String> + Send>;

struct Job {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<Value>>,
}

#[derive(Default)]
pub(crate) struct Jobs {
    map: Mutex<BTreeMap<u32, Job>>,
}

/// Finished jobs kept for job_status; older ones are dropped as new ones start.
const JOBS_KEPT: usize = 50;
/// Largest recording start_recording will write.
const RECORDING_MAX_BYTES: f64 = 4.0 * (1u64 << 30) as f64;

fn num(a: &Value, k: &str, default: f64) -> f64 {
    a.get(k).and_then(Value::as_f64).unwrap_or(default)
}

/// Where `start_recording` writes: ~/RustSDR/Recordings.
pub fn recordings_dir() -> Option<std::path::PathBuf> {
    Some(std::env::home_dir()?.join("RustSDR").join("Recordings"))
}

impl Jobs {
    pub(crate) fn list(&self) -> Value {
        // Results can be large; job_status has them.
        let brief = |mut s: Value| {
            s.as_object_mut().map(|o| o.remove("result"));
            s
        };
        Value::Array(
            self.map
                .lock()
                .unwrap()
                .values()
                .map(|j| brief(j.state.lock().unwrap().clone()))
                .collect(),
        )
    }

    pub(crate) fn status(&self, id: u32) -> Result<Value, String> {
        self.map
            .lock()
            .unwrap()
            .get(&id)
            .map(|j| j.state.lock().unwrap().clone())
            .ok_or(format!("no job {id}"))
    }

    pub(crate) fn stop(&self, id: u32) -> Result<Value, String> {
        let job = self
            .map
            .lock()
            .unwrap()
            .get(&id)
            .map(|j| (j.stop.clone(), j.state.clone()))
            .ok_or(format!("no job {id}"))?;
        job.0.store(true, Ordering::Relaxed);
        let t = Instant::now();
        while job.1.lock().unwrap()["state"] == "running" && t.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        self.status(id)
    }

    pub(crate) fn start(
        &self,
        host: &Arc<dyn Host>,
        tool: &str,
        a: &Value,
    ) -> Result<Value, String> {
        if let Some(busy) = self
            .map
            .lock()
            .unwrap()
            .iter()
            .find(|(_, j)| j.state.lock().unwrap()["state"] == "running")
        {
            return Err(format!(
                "job {} is using the radio; wait for it or stop_job it first",
                busy.0
            ));
        }
        let rate = host.live().lock().unwrap().rate;
        let (kind, work) = work(tool, a, rate)?;
        let (mut dev, give_back) = host.lend_device()?;
        let mut map = self.map.lock().unwrap();
        let id = map.keys().last().map_or(1, |k| k + 1);
        let state = Arc::new(Mutex::new(
            json!({ "job": id, "kind": kind, "state": "running", "started": unix_now(), "progress": null }),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, flag) = (state.clone(), stop.clone());
        std::thread::Builder::new()
            .name(format!("mcp-{kind}"))
            .spawn(move || {
                let (freq, rate) = (dev.frequency(), dev.sample_rate());
                let progress = |p: Value| st.lock().unwrap()["progress"] = p;
                let r = work(dev.as_mut(), &flag, &progress);
                // Back as it was, so the receivers carry on where they were.
                if dev.sample_rate() != rate {
                    _ = dev.set_sample_rate(rate);
                }
                _ = dev.set_frequency(freq);
                give_back(dev);
                let mut s = st.lock().unwrap();
                match r {
                    Ok(v) => {
                        (s["state"], s["result"]) = (
                            json!(if flag.load(Ordering::Relaxed) {
                                "stopped"
                            } else {
                                "done"
                            }),
                            v,
                        )
                    }
                    Err(e) => (s["state"], s["error"]) = (json!("failed"), json!(e)),
                }
            })
            .map_err(|e| e.to_string())?;
        map.insert(id, Job { stop, state });
        prune(&mut map);
        Ok(
            json!({ "job": id, "kind": kind, "state": "running", "hint": "poll job_status with this job id" }),
        )
    }
}

/// Drops the oldest finished jobs beyond `JOBS_KEPT` (results can be large).
fn prune(map: &mut BTreeMap<u32, Job>) {
    let finished: Vec<u32> = map
        .iter()
        .filter(|(_, j)| j.state.lock().unwrap()["state"] != "running")
        .map(|(k, _)| *k)
        .collect();
    for k in &finished[..finished.len().saturating_sub(JOBS_KEPT)] {
        map.remove(k);
    }
}

/// Validates a start_* call and returns what its thread does.
/// `rate`: the session's sample rate, to refuse a recording that is too big before the radio is lent.
fn work(tool: &str, a: &Value, rate: f64) -> Result<(&'static str, Work), String> {
    let range = || -> Result<(f64, f64), String> {
        let (f, t) = (
            a.get("from_hz").and_then(Value::as_f64),
            a.get("to_hz").and_then(Value::as_f64),
        );
        let (f, t) = f.zip(t).ok_or("from_hz and to_hz are required")?;
        if f <= 0.0 || t <= f || t - f > 2e9 {
            return Err("need 0 < from_hz < to_hz, at most 2 GHz apart".into());
        }
        Ok((f, t))
    };
    Ok(match tool {
        "start_recording" => {
            let seconds = num(a, "seconds", 10.0).clamp(0.1, 3600.0);
            let fmt = a["format"].as_str().unwrap_or("cu8").to_ascii_lowercase();
            let Some(iq) = IqFormat::parse(&fmt) else {
                return Err("format must be cu8, cs8, cs16 or cf32".into());
            };
            size_ok(seconds, rate, iq, &fmt)?;
            // A bare file name only: assistants must not write anywhere else.
            let name = a["name"].as_str().unwrap_or("");
            if name.contains(['/', '\\'])
                || name.starts_with('.')
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            {
                return Err("name may only contain letters, digits, - _ and . (no folders)".into());
            }
            let name = name.to_string();
            (
                "recording",
                Box::new(move |dev, stop, progress| {
                    let dir = recordings_dir().ok_or("no home folder")?;
                    record(dev, &dir, seconds, &fmt, &name, stop, progress)
                }),
            )
        }
        "start_sweep" => {
            let ((from, to), bins) = (
                range()?,
                (num(a, "bins", 256.0) as usize)
                    .clamp(16, 8192)
                    .next_power_of_two(),
            );
            (
                "sweep",
                Box::new(move |dev, _, _| sweep(dev, from, to, bins)),
            )
        }
        "start_survey" => {
            let (from, to) = range()?;
            let passes = num(a, "passes", 1.0).clamp(1.0, 10.0) as u32;
            (
                "survey",
                Box::new(move |dev, stop, progress| survey(dev, from, to, passes, stop, progress)),
            )
        }
        "start_activity_monitor" => {
            let ((from, to), seconds, threshold) = (
                range()?,
                num(a, "seconds", 60.0).clamp(1.0, 3600.0),
                num(a, "threshold_db", 10.0) as f32,
            );
            let rollup = match a["rollup"].as_str() {
                None => None,
                Some(p) => Some(
                    ["1s", "1m", "1h"]
                        .iter()
                        .position(|x| *x == p)
                        .ok_or("rollup is 1s, 1m or 1h")?,
                ),
            };
            (
                "activity",
                Box::new(move |dev, stop, progress| {
                    activity(dev, from, to, (seconds, threshold, rollup), stop, progress)
                }),
            )
        }
        "start_calibration" => {
            let band = a["band"].as_str().unwrap_or("EGSM").to_string();
            let freq = a.get("frequency_hz").and_then(Value::as_f64);
            let lte = band.eq_ignore_ascii_case("LTE");
            if lte && freq.is_none() {
                return Err(
                    "LTE has no band scan: give the carrier's centre as frequency_hz".into(),
                );
            }
            if !lte {
                cal::band_channels(&band)?;
            }
            let (seconds, top) = (
                num(a, "seconds", 4.0).clamp(0.5, 30.0),
                num(a, "top", 5.0).clamp(1.0, 20.0) as usize,
            );
            (
                "calibration",
                Box::new(move |dev, stop, progress| {
                    calibrate(dev, &band, freq, seconds, top, stop, progress)
                }),
            )
        }
        _ => unreachable!("start_* tools only"),
    })
}

fn size_ok(seconds: f64, rate: f64, iq: IqFormat, fmt: &str) -> Result<(), String> {
    let size = seconds * rate * iq.bytes_per_sample() as f64;
    if size > RECORDING_MAX_BYTES {
        return Err(format!(
            "{seconds} s at {rate} S/s in {fmt} would be {:.1} GB; the limit is 4 GiB: record fewer seconds, at a lower sample rate or as cu8",
            size / 1e9
        ));
    }
    Ok(())
}

fn record(
    dev: &mut dyn Device,
    dir: &std::path::Path,
    seconds: f64,
    fmt: &str,
    name: &str,
    stop: &AtomicBool,
    progress: Progress,
) -> Result<Value, String> {
    let (rate, freq) = (dev.sample_rate(), dev.frequency());
    let iq = IqFormat::parse(fmt).ok_or("format must be cu8, cs8, cs16 or cf32")?;
    // Checked again here: the radio's own rate is the one that counts.
    size_ok(seconds, rate, iq, fmt)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = if name.is_empty() {
        format!("rustsdr-{:.0}Hz-{:.0}", freq, unix_now())
    } else {
        name.trim_end_matches(&format!(".{fmt}")).to_string()
    };
    let path = dir.join(format!("{stem}.{fmt}"));
    // Never overwrite an earlier recording.
    let file = std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!("{} already exists; choose another name", path.display())
            }
            _ => format!("{}: {e}", path.display()),
        })?;
    let mut out = std::io::BufWriter::new(file);
    let mut buf = vec![Complex32::default(); (rate / 20.0) as usize];
    let (total, mut done, mut bytes) = ((seconds * rate) as usize, 0, Vec::new());
    while done < total && !stop.load(Ordering::Relaxed) {
        let n = dev
            .read(&mut buf)
            .map_err(|e| e.to_string())?
            .min(total - done);
        bytes.clear();
        encode(iq, &buf[..n], &mut bytes);
        out.write_all(&bytes).map_err(|e| e.to_string())?;
        done += n;
        progress(json!({ "seconds_done": done as f64 / rate }));
    }
    out.flush().map_err(|e| e.to_string())?;
    let dev = format!("{}?rate={rate}&freq={freq}&fmt={fmt}", path.display());
    Ok(
        json!({ "path": path, "seconds": done as f64 / rate, "sample_rate_hz": rate, "frequency_hz": freq, "format": fmt,
        "play_back": format!("replay over MCP with open_device driver=file id=\"{dev}\", open it in RustSDR, or: rustsdr listen --device \"{dev}\"") }),
    )
}

/// Rows of one sweep as one array, max-pooled to at most 4096 values.
fn joined(rows: &[Row]) -> Value {
    let Some(first) = rows.first() else {
        return Value::Null;
    };
    let values: Vec<f32> = rows.iter().flat_map(|r| r.values.iter().copied()).collect();
    let group = values.len().div_ceil(4096).max(1);
    let db: Vec<f32> = values
        .chunks(group)
        .map(|c| (c.iter().copied().fold(f32::MIN, f32::max) * 10.0).round() / 10.0)
        .collect();
    json!({ "start_hz": first.start_hz, "step_hz": first.step_hz * group as f64, "db": db })
}

fn signal(s: &sdr_session::activity::Signal) -> Value {
    json!({ "frequency_hz": s.center_hz().round(), "width_hz": s.width_hz().round(), "peak_db": (s.peak_db * 10.0).round() / 10.0, "start_unix": s.start_s, "last_unix": s.last_s, "duration_s": s.duration_s() })
}

fn sweep(dev: &mut dyn Device, from: f64, to: f64, bins: usize) -> Result<Value, String> {
    let rows = Sweeper::new(SweepConfig::new(from, to, bins), dev.sample_rate())
        .and_then(|mut s| s.sweep(dev))
        .map_err(|e| e.to_string())?;
    let mut out = joined(&rows);
    out["signals"] = detect(&rows, 10.0, unix_now()).iter().map(signal).collect();
    Ok(out)
}

/// Find digital-voice carriers in a band and name their protocol (DSD+-style survey).
fn survey(
    dev: &mut dyn Device,
    from: f64,
    to: f64,
    passes: u32,
    stop: &AtomicBool,
    progress: Progress,
) -> Result<Value, String> {
    let mut found = Vec::new();
    for _ in 0..passes {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let identify = |iq: &[Complex32], rate: f64| {
            sdr_ch_dmr::identify(iq, rate).map(|i| (i.protocol.to_string(), i.code()))
        };
        sdr_session::survey::pass(
            dev,
            from,
            to,
            &mut found,
            stop,
            |n| progress(json!({ "note": n })),
            identify,
        )
        .map_err(|e| e.to_string())?;
    }
    let carriers: Vec<Value> = found
        .iter()
        .map(|f| {
            json!({ "frequency_hz": f.hz, "protocol": f.what, "code": f.code,
                    "peak_db": f.peak_db, "seen": f.seen })
        })
        .collect();
    Ok(json!({ "carriers": carriers }))
}

fn activity(
    dev: &mut dyn Device,
    from: f64,
    to: f64,
    (seconds, threshold, rollup): (f64, f32, Option<usize>),
    stop: &AtomicBool,
    progress: Progress,
) -> Result<Value, String> {
    let mut history = sdr_session::watch::History::default();
    let mut cfg = SweepConfig::new(from, to, 512);
    cfg.integration = sdr_session::sweep::Integration::Spectra(100);
    let mut sweeper = Sweeper::new(cfg, dev.sample_rate()).map_err(|e| e.to_string())?;
    let (mut tracker, mut ended, start) =
        (Tracker::new(threshold, 3.0), Vec::new(), Instant::now());
    while start.elapsed().as_secs_f64() < seconds && !stop.load(Ordering::Relaxed) {
        let rows = sweeper.sweep(dev).map_err(|e| e.to_string())?;
        let now = unix_now();
        ended.extend(tracker.update(&rows, now));
        if let Some((level, active)) =
            sdr_session::watch::measure(&rows, &[(from, to)], threshold)[0]
        {
            history.add(now, level, active);
        }
        progress(
            json!({ "elapsed_s": start.elapsed().as_secs_f64(), "ended": ended.len(), "active": tracker.active().iter().map(signal).collect::<Vec<_>>() }),
        );
    }
    ended.extend(tracker.finish());
    let mut out = json!({ "signals": ended.iter().map(signal).collect::<Vec<_>>() });
    if let Some(l) = rollup {
        out["rollups"] = history.levels[l]
            .iter()
            .map(|r| json!({ "start_unix": r.start_s, "busy_pct": (1000.0 * r.busy_share()).round() / 10.0, "peak_db": (r.peak_db * 10.0).round() / 10.0, "mean_db": (r.mean_db() * 10.0).round() / 10.0, "transmissions": r.transmissions }))
            .collect();
    }
    Ok(out)
}

fn calibrate(
    dev: &mut dyn Device,
    band: &str,
    freq: Option<f64>,
    seconds: f64,
    top: usize,
    stop: &AtomicBool,
    progress: Progress,
) -> Result<Value, String> {
    let lte = band.eq_ignore_ascii_case("LTE");
    if dev.sample_rate() < sdr_ch_cellscan::lte::RATE {
        dev.set_sample_rate(sdr_ch_cellscan::lte::RATE)
            .map_err(|e| e.to_string())?;
    }
    let carriers: Vec<f64> = match freq {
        Some(f) => vec![f],
        None => {
            progress(json!({ "step": format!("scanning {band}") }));
            cal::scan(dev, &cal::band_channels(band)?, stop)?
                .into_iter()
                .take(top)
                .map(|c| c.1)
                .collect()
        }
    };
    let (mut cells, mut found) = (Vec::new(), Vec::new());
    for (i, f) in carriers.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        progress(
            json!({ "step": format!("measuring carrier {} of {} at {f} Hz", i + 1, carriers.len()) }),
        );
        if let Some(c) = cal::measure(dev, *f, lte, seconds, &mut |_| {}, stop)? {
            if let (Some(p), Some(n)) = (c["ppm"].as_f64(), c["samples"].as_f64()) {
                found.push((p, n, cal::trust(&c, lte)));
            }
            cells.push(c);
        }
    }
    let (ppm, _) = cal::estimate(&found)
        .ok_or("no cell found; try another band, more gain, or frequency_hz on a known carrier")?;
    let current = dev.settings()["ppm"].as_i64();
    Ok(json!({
        "cells": cells,
        "cells_appear_off_ppm": ppm,
        "receiver_clock_error_ppm": -ppm,
        "recommended_ppm_setting": current.map(|c| c - ppm.round() as i64),
        "hint": "apply with set_device_settings {\"ppm\": recommended_ppm_setting}",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_are_capped_and_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("sdrmcp-jobs-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut dev = sdr_dev_demo::DemoDevice::new(None);
        let (stop, progress) = (AtomicBool::new(false), |_| {});
        // 3600 s at 2.048 MS/s cf32 is 59 GB.
        let e = record(&mut dev, &dir, 3600.0, "cf32", "big", &stop, &progress).unwrap_err();
        assert!(e.contains("4 GiB"), "{e}");
        assert!(!dir.join("big.cf32").exists());
        // Refused before the radio is lent, from the session's rate.
        let a = json!({ "seconds": 3600, "format": "cf32" });
        assert!(work("start_recording", &a, 2_048_000.0).err().unwrap().contains("4 GiB"));
        assert!(work("start_recording", &a, 0.0).is_ok(), "rate unknown: left to the radio's own");
        let v = record(&mut dev, &dir, 0.01, "cu8", "take", &stop, &progress).unwrap();
        assert_eq!(std::fs::metadata(dir.join("take.cu8")).unwrap().len(), 2 * 20_480, "{v}");
        let e = record(&mut dev, &dir, 0.01, "cu8", "take", &stop, &progress).unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_newest_finished_jobs_are_kept() {
        let job = |state: &str| Job {
            stop: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(json!({ "state": state }))),
        };
        let mut map: BTreeMap<u32, Job> = (1..=60).map(|i| (i, job("done"))).collect();
        map.insert(61, job("running"));
        prune(&mut map);
        assert_eq!(map.len(), JOBS_KEPT + 1);
        assert_eq!(map.keys().next(), Some(&11));
        assert!(map.contains_key(&61));
    }
}
