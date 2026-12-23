//! One shared band-scan engine for the discovery scans (DAB, DVB-T, cells): borrow the radio,
//! sweep each band once, and on every channel whose spectrum has the flat top of a multiplex,
//! retune and let a decoder-specific detector look. The radio's frequency is restored and it is
//! handed back.
//!
//! A decoder supplies a channel plan (bands of channels) and a `Detect` closure; this module runs
//! the sweep/dwell loop as a job the engine steps with the radio (on the desktop's radio thread,
//! or each frame in the browser) and reports progress over a channel, so every discovery scan
//! behaves the same (and there is one copy of the flat-top test and the retune/settle timing).

use crate::engine::RadioJob;
use eframe::egui;
use sdr_core::{Complex32, Device};
use sdr_session::classify::Capture;
use sdr_session::sweep::{Integration, Row, SweepConfig, Sweeper};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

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
    /// Finished; why, if it failed.
    Done(Option<String>),
}

pub(crate) struct Run {
    pub stop: Arc<AtomicBool>,
    pub rx: Receiver<Msg>,
}

/// A scan and the job that runs it (give it to the engine). `dwell_s` is how long to capture on
/// each flat channel.
pub(crate) fn start(ctx: egui::Context, plan: Vec<Segment>, dwell_s: f64, detect: Detect) -> (Run, Box<dyn RadioJob>) {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let mut scan = Scan { plan, dwell_s, detect, seg: 0, sweeper: None, swept: None, ch: 0, capture: None };
    let (rx, job) = crate::engine::tool(ctx, |e| Msg::Done(Some(e)), move |dev, budget, send| match scan.poll(dev, budget, &flag, send) {
        Ok(false) => None,
        Ok(true) => Some(Msg::Done(None)),
        Err(e) => Some(Msg::Done(Some(e.to_string()))),
    });
    (Run { stop, rx }, job)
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

struct Scan {
    plan: Vec<Segment>,
    dwell_s: f64,
    detect: Detect,
    /// The segment being swept or looked at.
    seg: usize,
    sweeper: Option<Sweeper>,
    /// The segment's sweep and its noise floor, once swept.
    swept: Option<(Vec<Row>, f32)>,
    /// The next channel of the segment to look at.
    ch: usize,
    /// The capture on channel `ch`, and its power.
    capture: Option<(Capture, f64)>,
}

impl Scan {
    /// Goes on with about `budget` samples; true once done.
    fn poll(&mut self, dev: &mut dyn Device, budget: usize, stop: &AtomicBool, send: &dyn Fn(Msg)) -> sdr_core::Result<bool> {
        let rate = dev.sample_rate();
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(true);
            }
            let Some(seg) = self.plan.get(self.seg) else { return Ok(true) };
            if let Some((rows, floor)) = &self.swept {
                if let Some((c, power)) = &mut self.capture {
                    let Some(iq) = c.poll(dev, budget)? else { return Ok(false) };
                    let ch = &seg.channels[self.ch];
                    if let Some(mut e) = (self.detect)(&iq, rate, ch) {
                        e["freq_hz"] = ch.fc.into();
                        e["power_db"] = ((*power * 10.0).round() / 10.0).into();
                        send(Msg::Found(e));
                    }
                    (self.capture, self.ch) = (None, self.ch + 1);
                    continue;
                }
                let Some(ch) = seg.channels.get(self.ch) else {
                    (self.swept, self.seg) = (None, self.seg + 1);
                    continue;
                };
                let (power, flat) = flat_top(rows, ch.fc, ch.bw, *floor);
                if flat {
                    send(Msg::Note(format!("Listening on {}…", ch.label)));
                    // 50 ms to settle after the retune.
                    self.capture = Some((Capture::new(ch.fc, (rate * self.dwell_s) as usize).settle(0.05), power));
                } else {
                    self.ch += 1;
                }
                continue;
            }
            let (Some(first), Some(last)) = (seg.channels.first(), seg.channels.last()) else {
                self.seg += 1;
                continue;
            };
            let sw = match &mut self.sweeper {
                Some(sw) => sw,
                None => {
                    send(Msg::Note(seg.note.clone()));
                    let mut cfg = SweepConfig::new(first.fc - first.bw / 2.0, last.fc + last.bw / 2.0, 512);
                    (cfg.crop, cfg.integration) = (0.25, Integration::Spectra(20));
                    self.sweeper.insert(Sweeper::new(cfg, rate)?)
                }
            };
            match sw.poll(dev, budget) {
                Ok(None) => return Ok(false),
                Ok(Some(rows)) => {
                    let mut all: Vec<f32> = rows.iter().flat_map(|r| r.values.iter().copied()).collect();
                    all.sort_by(f32::total_cmp);
                    // The 5th percentile: still the noise in a band that is ~90 % full (DAB blocks
                    // have 176 kHz gaps between them).
                    let floor = all.get(all.len() / 20).copied().unwrap_or(-200.0);
                    (self.swept, self.ch) = (Some((rows, floor)), 0);
                }
                // A radio that cannot tune to this band skips it rather than failing the whole scan.
                Err(_) => self.seg += 1,
            }
            self.sweeper = None;
        }
    }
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
