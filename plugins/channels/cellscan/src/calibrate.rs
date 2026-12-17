//! Receiver calibration against base stations, on a device the caller owns: scan a GSM band for
//! the strongest carriers, measure each with the cell scanner and combine their ppm. Used by
//! `rustsdr calibrate` and the assistant (MCP) calibration job.

use crate::{CellScan, gsm};
use sdr_core::{Complex32, Device};
use sdr_dsp::{Nco, Spectrum};
use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

/// (ARFCN, downlink Hz) of a band; E-GSM includes P-GSM.
pub fn band_channels(band: &str) -> Result<Vec<(u16, f64)>, String> {
    let names: &[&str] = match band.to_ascii_uppercase().as_str() {
        "GSM900" | "PGSM" => &["GSM900"],
        "EGSM" => &["EGSM", "GSM900"],
        "GSM850" => &["GSM850"],
        "DCS" | "DCS1800" => &["DCS"],
        "PCS" | "PCS1900" => &["PCS"],
        _ => {
            return Err(format!(
                "unknown band {band}; use GSM900, EGSM, GSM850, DCS, PCS or LTE"
            ));
        }
    };
    let mut v: Vec<(u16, f64)> = gsm::BANDS
        .iter()
        .filter(|b| names.contains(&b.0))
        .flat_map(|b| (b.1..=b.2).map(move |n| (n, gsm::arfcn_hz(b.0, n).unwrap_or_default())))
        .collect();
    v.sort_by(|a, b| a.1.total_cmp(&b.1));
    Ok(v)
}

/// Reads `n` samples (after retuning, the first ones are discarded by the caller).
fn read(dev: &mut dyn Device, n: usize) -> Result<Vec<Complex32>, String> {
    let mut out = vec![Complex32::default(); n];
    let mut got = 0;
    while got < n {
        got += dev.read(&mut out[got..]).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn tune(dev: &mut dyn Device, hz: f64) -> Result<(), String> {
    dev.set_frequency(hz).map_err(|e| e.to_string())?;
    // Let the tuner settle and flush what was buffered at the old frequency.
    let n = (dev.sample_rate() * 0.05) as usize;
    read(dev, n).map(|_| ())
}

/// Power (dBFS) of each channel, strongest first. Windows sit between channels, so the receiver's
/// DC spike never lands on one.
pub fn scan(
    dev: &mut dyn Device,
    channels: &[(u16, f64)],
    stop: &AtomicBool,
) -> Result<Vec<(u16, f64, f64)>, String> {
    let rate = dev.sample_rate();
    let half = (rate * 0.4 / 200e3).floor() * 200e3;
    let mut out = Vec::new();
    let mut i = 0;
    while i < channels.len() && !stop.load(Ordering::Relaxed) {
        let centre = channels[i].1 - 100e3 + half;
        tune(dev, centre)?;
        let mut spec = Spectrum::new(1024, 1024);
        let db = spec
            .push(&read(dev, (rate * 0.1) as usize)?)
            .ok_or("no samples")?;
        let bin = rate / db.len() as f64;
        while i < channels.len() && channels[i].1 < centre + half {
            let k = db.len() as f64 / 2.0 + (channels[i].1 - centre) / bin;
            let span = (80e3 / bin) as isize;
            let lin: Vec<f64> = (-span..=span)
                .filter_map(|j| db.get((k.round() as isize + j) as usize))
                .map(|d| 10f64.powf(*d as f64 / 10.0))
                .collect();
            out.push((
                channels[i].0,
                channels[i].1,
                10.0 * (lin.iter().sum::<f64>() / lin.len().max(1) as f64).log10(),
            ));
            i += 1;
        }
    }
    out.sort_by(|a, b| b.2.total_cmp(&a.2));
    Ok(out)
}

/// Runs the cell scanner on one channel for `seconds`; the last `cell` report with the
/// calibration statistics merged in, if a cell was found.
pub fn measure(
    dev: &mut dyn Device,
    freq: f64,
    lte: bool,
    seconds: f64,
    on_block: &mut dyn FnMut(&Value),
    stop: &AtomicBool,
) -> Result<Option<Value>, String> {
    let rate = dev.sample_rate();
    // GSM: tune beside the channel to keep the DC spike out of it. LTE leaves its centre subcarrier empty.
    let lo = if lte {
        0.0
    } else {
        (rate * 0.25 / 1e3).round() * 1e3
    };
    tune(dev, freq - lo)?;
    let mut ch = CellScan { lte }
        .create(json!({ "freq_hz": freq }), rate)
        .map_err(|e| e.to_string())?;
    let mut nco = Nco::new(lo, rate);
    let (mut cell, mut done) = (None, 0.0);
    while done < seconds && !stop.load(Ordering::Relaxed) {
        let mut buf = read(dev, (rate * 0.05) as usize)?;
        done += 0.05;
        nco.mix(&mut buf);
        let mut out = ChannelOutput::default();
        ch.process(&buf, &mut out);
        let mut cal = Value::Null;
        for e in out.events {
            match e.kind.as_str() {
                "cell" => cell = Some(e.payload),
                "calibration" => cal = e.payload,
                "gsm_block" => on_block(&e.payload),
                _ => {}
            }
        }
        if let (Some(c), Some(o)) = (&mut cell, cal.as_object()) {
            c["samples"] = o["samples"].clone();
            c["stddev"] = o["stddev"].clone();
        }
    }
    Ok(cell)
}

/// How far a measured cell can be trusted: 2 = network identity decoded (CRC-checked system
/// information), 1 = only a base station code (one sync burst; can be a false hit), 0 = tone only
/// (can be an adjacent carrier's FCCH).
pub fn trust(cell: &Value, lte: bool) -> u8 {
    if lte || !cell["mcc"].is_null() {
        2
    } else {
        u8::from(cell["bsic"].is_u64())
    }
}

/// Sample-weighted ppm of `(ppm, samples, trust)` cells, using only the most trusted level that
/// occurs, and that level; `None` without any.
pub fn estimate(found: &[(f64, f64, u8)]) -> Option<(f64, u8)> {
    let best = found.iter().map(|c| c.2).max()?;
    let (sum, weight) = found
        .iter()
        .filter(|c| c.2 == best)
        .fold((0.0, 0.0), |(s, w), c| (s + c.0 * c.1, w + c.1));
    (weight > 0.0).then(|| (sum / weight, best))
}
