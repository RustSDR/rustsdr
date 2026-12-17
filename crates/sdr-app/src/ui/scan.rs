//! One shared band-scan engine for the discovery scans (DAB, DVB-T, …): borrow the radio, sweep
//! each band once, and on every channel whose spectrum has the flat top of a multiplex, retune and
//! let a decoder-specific detector look. The radio's frequency is restored and it is handed back.
//!
//! A decoder supplies a channel plan (bands of channels) and a `Detect` closure; this module runs
//! the sweep/dwell loop on a worker thread and reports progress over a channel, so every discovery
//! scan behaves the same (and there is one copy of the flat-top test and the retune/settle timing).

use eframe::egui;
use sdr_core::{Complex32, Device};
use sdr_session::sweep::{Integration, Row, SweepConfig, Sweeper};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

/// One channel to look at: a label for the progress note, its centre and its width.
pub(crate) struct Channel {
    pub label: String,
    pub fc: f64,
    pub bw: f64,
}

/// A band swept in one pass, so a radio that cannot reach it skips just that band.
pub(crate) struct Segment {
    pub note: String,
    pub channels: Vec<Channel>,
}

/// Looks at the IQ captured on a flat channel (at the radio's rate) and returns the event to list,
/// or `None` to skip it. The engine fills in `freq_hz` and `power_db`.
pub(crate) type Detect = Box<dyn Fn(&[Complex32], f64, &Channel) -> Option<Value> + Send>;

pub(crate) enum Msg {
    Note(String),
    Found(Value),
    Done(Option<Box<dyn Device>>, Option<String>),
}

pub(crate) struct Run {
    pub stop: Arc<AtomicBool>,
    pub rx: Receiver<Msg>,
}

/// Start a scan on a borrowed radio. `dwell_s` is how long to capture on each flat channel.
pub(crate) fn start(
    lent: Receiver<Box<dyn Device>>,
    ctx: egui::Context,
    plan: Vec<Segment>,
    dwell_s: f64,
    detect: Detect,
) -> Run {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel();
    let flag = stop.clone();
    crate::engine::spawn_worker("band scan", tx, ctx, |e| Msg::Done(None, Some(e)), move |tx, ctx| worker(lent, plan, dwell_s, detect, flag, tx, ctx));
    Run { stop, rx }
}

/// (power dBFS, flat) of the channel at `fc`, `bw` wide: its middle 90 % must sit 6 dB above the
/// sweep's noise floor and vary by less than 8 dB (10th to 90th percentile).
pub(crate) fn flat_top(rows: &[Row], fc: f64, bw: f64, floor: f32) -> (f64, bool) {
    let mut v: Vec<f32> = rows
        .iter()
        .flat_map(|r| {
            r.values
                .iter()
                .enumerate()
                .map(move |(k, &d)| (r.start_hz + k as f64 * r.step_hz, d))
        })
        .filter(|(f, _)| (f - fc).abs() < 0.45 * bw)
        .map(|x| x.1)
        .collect();
    if v.len() < 8 {
        return (f64::NEG_INFINITY, false);
    }
    let mean =
        10.0 * (v.iter().map(|d| 10f64.powf(*d as f64 / 10.0)).sum::<f64>() / v.len() as f64).log10();
    v.sort_by(f32::total_cmp);
    let (p10, p90) = (v[v.len() / 10], v[v.len() * 9 / 10]);
    (mean, p10 > floor + 6.0 && p90 - p10 < 8.0)
}

fn read(dev: &mut dyn Device, n: usize) -> sdr_core::Result<Vec<Complex32>> {
    let mut out = vec![Complex32::default(); n];
    let mut got = 0;
    while got < n {
        // A network radio whose link is down reads 0 forever.
        match dev.read(&mut out[got..])? {
            0 => return Err(sdr_core::Error::Device("the device returned no samples".into())),
            k => got += k,
        }
    }
    Ok(out)
}

fn worker(
    lent: Receiver<Box<dyn Device>>,
    plan: Vec<Segment>,
    dwell_s: f64,
    detect: Detect,
    stop: Arc<AtomicBool>,
    tx: Sender<Msg>,
    ctx: egui::Context,
) {
    let Ok(mut dev) = lent.recv() else {
        _ = tx.send(Msg::Done(None, Some("No radio is open.".into())));
        return;
    };
    let tuned = dev.frequency();
    let send = |m: Msg| {
        _ = tx.send(m);
        ctx.request_repaint();
    };
    let mut go = || -> sdr_core::Result<()> {
        let rate = dev.sample_rate();
        for seg in &plan {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let (Some(first), Some(last)) = (seg.channels.first(), seg.channels.last()) else {
                continue;
            };
            send(Msg::Note(seg.note.clone()));
            let mut cfg = SweepConfig::new(first.fc - first.bw / 2.0, last.fc + last.bw / 2.0, 512);
            (cfg.crop, cfg.integration) = (0.25, Integration::Spectra(20));
            // A radio that cannot tune to this band skips it rather than failing the whole scan.
            let Ok(rows) = Sweeper::new(cfg, rate)?.sweep(dev.as_mut()) else {
                continue;
            };
            let mut all: Vec<f32> = rows.iter().flat_map(|r| r.values.iter().copied()).collect();
            all.sort_by(f32::total_cmp);
            // The 5th percentile: still the noise in a band that is ~90 % full (DAB blocks have 176 kHz
            // gaps between them).
            let floor = all.get(all.len() / 20).copied().unwrap_or(-200.0);
            for ch in &seg.channels {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let (power, flat) = flat_top(&rows, ch.fc, ch.bw, floor);
                if !flat {
                    continue;
                }
                send(Msg::Note(format!("Listening on {}…", ch.label)));
                dev.set_frequency(ch.fc)?;
                read(dev.as_mut(), (rate * 0.05) as usize)?; // settle after retune
                let iq = read(dev.as_mut(), (rate * dwell_s) as usize)?;
                if let Some(mut e) = detect(&iq, rate, ch) {
                    e["freq_hz"] = ch.fc.into();
                    e["power_db"] = ((power * 10.0).round() / 10.0).into();
                    send(Msg::Found(e));
                }
            }
        }
        Ok(())
    };
    let err = go().err().map(|e| e.to_string());
    _ = dev.set_frequency(tuned);
    send(Msg::Done(Some(dev), err));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn row(start_hz: f64, step_hz: f64, values: Vec<f32>) -> Row {
        Row { start_hz, step_hz, values, samples: 1, started: SystemTime::now(), ended: SystemTime::now() }
    }

    #[test]
    fn flat_top_finds_a_multiplex_and_rejects_a_spiky_channel() {
        let (fc, bw) = (10.0e6, 1.0e6);
        // 40 bins across 2 MHz on fc, all near -50 dB, well above a -100 dB floor → flat.
        let flat = row(fc - 1.0e6, 50_000.0, vec![-50.0; 40]);
        assert!(flat_top(&[flat], fc, bw, -100.0).1);
        // A channel that swings 60 dB bin to bin → not a flat multiplex.
        let spiky: Vec<f32> = (0..40).map(|i| if i % 2 == 0 { -40.0 } else { -100.0 }).collect();
        assert!(!flat_top(&[row(fc - 1.0e6, 50_000.0, spiky)], fc, bw, -100.0).1);
        // Too few bins in range → not flat.
        assert!(!flat_top(&[row(fc, 50_000.0, vec![-50.0; 3])], fc, bw, -100.0).1);
    }
}
