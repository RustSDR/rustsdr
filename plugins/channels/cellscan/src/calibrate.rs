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

/// Reads blocks of `n` samples a step at a time; after a retune, the first 50 ms are dropped
/// (the tuner settles, and what was buffered at the old frequency goes).
struct Reader {
    buf: Vec<Complex32>,
    got: usize,
    settle: usize,
}

impl Reader {
    fn tune(dev: &mut dyn Device, hz: f64, n: usize) -> Result<Self, String> {
        dev.set_frequency(hz).map_err(|e| e.to_string())?;
        let settle = (dev.sample_rate() * 0.05) as usize;
        Ok(Self { buf: vec![Complex32::default(); n.max(1)], got: 0, settle })
    }

    /// The next block once full; `None` when `budget` (samples, counted down) runs out or the
    /// radio has nothing waiting.
    fn poll(&mut self, dev: &mut dyn Device, budget: &mut usize) -> Result<Option<Vec<Complex32>>, String> {
        while self.settle > 0 || self.got < self.buf.len() {
            let (at, k) = if self.settle > 0 { (0, self.settle.min(self.buf.len())) } else { (self.got, self.buf.len() - self.got) };
            let k = k.min(*budget);
            let r = if k == 0 { 0 } else { dev.read(&mut self.buf[at..at + k]).map_err(|e| e.to_string())? };
            if r == 0 {
                return Ok(None);
            }
            *budget -= r.min(*budget);
            if self.settle > 0 {
                self.settle -= r.min(self.settle);
            } else {
                self.got += r;
            }
        }
        self.got = 0;
        Ok(Some(self.buf.clone()))
    }
}

/// Power (dBFS) of each channel, strongest first. Windows sit between channels, so the receiver's
/// DC spike never lands on one.
pub fn scan(dev: &mut dyn Device, channels: &[(u16, f64)], stop: &AtomicBool) -> Result<Vec<(u16, f64, f64)>, String> {
    let mut s = Scan::new(channels.to_vec());
    loop {
        if let Some(out) = s.poll(dev, usize::MAX, stop)? {
            return Ok(out);
        }
    }
}

/// (ARFCN, Hz, dBFS) of each channel.
type Powers = Vec<(u16, f64, f64)>;

/// [`scan`] a step at a time, for a host that lends the radio in steps.
pub struct Scan {
    channels: Vec<(u16, f64)>,
    i: usize,
    /// The window being read, and its centre.
    reader: Option<(Reader, f64)>,
    out: Powers,
}

impl Scan {
    pub fn new(channels: Vec<(u16, f64)>) -> Self {
        Self { channels, i: 0, reader: None, out: Vec::new() }
    }

    /// Goes on with about `budget` samples; the powers, strongest first, once done.
    pub fn poll(&mut self, dev: &mut dyn Device, mut budget: usize, stop: &AtomicBool) -> Result<Option<Powers>, String> {
        let rate = dev.sample_rate();
        let half = (rate * 0.4 / 200e3).floor() * 200e3;
        let channels = &self.channels;
        loop {
            if self.i >= channels.len() || stop.load(Ordering::Relaxed) {
                let mut out = std::mem::take(&mut self.out);
                out.sort_by(|a, b| b.2.total_cmp(&a.2));
                return Ok(Some(out));
            }
            let (r, centre) = match &mut self.reader {
                Some(r) => r,
                None => {
                    let centre = channels[self.i].1 - 100e3 + half;
                    self.reader.insert((Reader::tune(dev, centre, (rate * 0.1) as usize)?, centre))
                }
            };
            let Some(iq) = r.poll(dev, &mut budget)? else { return Ok(None) };
            let centre = *centre;
            self.reader = None;
            let mut spec = Spectrum::new(1024, 1024);
            let db = spec.push(&iq).ok_or("no samples")?;
            let bin = rate / db.len() as f64;
            while self.i < channels.len() && channels[self.i].1 < centre + half {
                let k = db.len() as f64 / 2.0 + (channels[self.i].1 - centre) / bin;
                let span = (80e3 / bin) as isize;
                let lin: Vec<f64> = (-span..=span)
                    .filter_map(|j| db.get((k.round() as isize + j) as usize))
                    .map(|d| 10f64.powf(*d as f64 / 10.0))
                    .collect();
                self.out.push((channels[self.i].0, channels[self.i].1, 10.0 * (lin.iter().sum::<f64>() / lin.len().max(1) as f64).log10()));
                self.i += 1;
            }
        }
    }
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
    let mut m = Measure::new(dev, freq, lte, seconds)?;
    while !m.poll(dev, usize::MAX, on_block, stop)? {}
    Ok(m.cell)
}

/// [`measure`] a step at a time, for a host that lends the radio in steps.
pub struct Measure {
    seconds: f64,
    done: f64,
    ch: Box<dyn sdr_plugin_api::RxChannel>,
    nco: Nco,
    reader: Reader,
    cell: Option<Value>,
}

impl Measure {
    /// Tunes to `freq` and sets up the cell scanner.
    pub fn new(dev: &mut dyn Device, freq: f64, lte: bool, seconds: f64) -> Result<Self, String> {
        let rate = dev.sample_rate();
        // GSM: tune beside the channel to keep the DC spike out of it. LTE leaves its centre subcarrier empty.
        let lo = if lte { 0.0 } else { (rate * 0.25 / 1e3).round() * 1e3 };
        let reader = Reader::tune(dev, freq - lo, (rate * 0.05) as usize)?;
        let ch = CellScan { kind: if lte { "lte" } else { "gsm" } }.create(json!({ "freq_hz": freq }), rate).map_err(|e| e.to_string())?;
        Ok(Self { seconds, done: 0.0, ch, nco: Nco::new(lo, rate), reader, cell: None })
    }

    /// Goes on with about `budget` samples; true once done (see [`Measure::cell`]).
    pub fn poll(&mut self, dev: &mut dyn Device, mut budget: usize, on_block: &mut dyn FnMut(&Value), stop: &AtomicBool) -> Result<bool, String> {
        while self.done < self.seconds && !stop.load(Ordering::Relaxed) {
            let Some(mut buf) = self.reader.poll(dev, &mut budget)? else { return Ok(false) };
            self.done += 0.05;
            self.nco.mix(&mut buf);
            let mut out = ChannelOutput::default();
            self.ch.process(&buf, &mut out);
            let mut cal = Value::Null;
            for e in out.events {
                match e.kind.as_str() {
                    "cell" => self.cell = Some(e.payload),
                    "calibration" => cal = e.payload,
                    "gsm_block" => on_block(&e.payload),
                    _ => {}
                }
            }
            if let (Some(c), Some(o)) = (&mut self.cell, cal.as_object()) {
                c["samples"] = o["samples"].clone();
                c["stddev"] = o["stddev"].clone();
            }
        }
        Ok(true)
    }

    /// The last `cell` report with the calibration statistics merged in, if a cell was found.
    pub fn cell(self) -> Option<Value> {
        self.cell
    }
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
