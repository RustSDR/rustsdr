//! Survey: sweep a band again and again, visit each narrow carrier briefly and let the caller name
//! what it is (for digital voice, `sdr_ch_dmr::identify`). One table row per frequency, with how
//! many passes heard it. Receive only.

use crate::activity::detect;
use crate::classify::Capture;
use crate::sweep::{Row, SweepConfig, Sweeper};
use sdr_core::{Complex32, Device, Result};
use sdr_dsp::Nco;
use std::sync::atomic::{AtomicBool, Ordering};

/// Seconds captured at each carrier.
pub const LISTEN_S: f64 = 1.5;

/// A carrier heard by the survey.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// On the 3.125 kHz raster that all the narrowband digital channel plans share.
    pub hz: f64,
    /// What the identifier said (e.g. "DMR"); empty when it named nothing yet.
    pub what: String,
    /// Colour code, NAC or RAN as text, when heard.
    pub code: String,
    /// Strongest sweep bin, dB.
    pub peak_db: f32,
    /// Passes it was heard in.
    pub seen: u32,
}

/// Sweeps `from..to` once, then captures [`LISTEN_S`] at each carrier 3–25 kHz wide (the radio
/// tuned a quarter of its rate beside it, so a zero-IF DC spike stays out) and hands it to
/// `identify` at the radio's rate, centred on the carrier. Merges what it heard into `table`.
pub fn pass(
    dev: &mut dyn Device,
    from: f64,
    to: f64,
    table: &mut Vec<Found>,
    stop: &AtomicBool,
    mut note: impl FnMut(String),
    mut identify: impl FnMut(&[Complex32], f64) -> Option<(String, String)>,
) -> Result<()> {
    let mut p = Pass::new(from, to);
    loop {
        if p.poll(dev, table, stop, usize::MAX, &mut note, &mut identify)? {
            return Ok(());
        }
        if p.stalled {
            return Err(sdr_core::Error::Device("the device returned no samples".into()));
        }
    }
}

/// [`pass`] a piece at a time, for a host that steps it with the radio. Once a pass is done, the
/// next poll starts another.
pub struct Pass {
    from: f64,
    to: f64,
    sweeper: Option<Sweeper>,
    /// Carriers still to visit, once swept: (Hz on the raster, peak dB).
    todo: Option<Vec<(f64, f32)>>,
    capture: Option<Capture>,
    /// The last poll ended because the radio had no samples waiting.
    stalled: bool,
}

impl Pass {
    pub fn new(from: f64, to: f64) -> Self {
        Self { from, to, sweeper: None, todo: None, capture: None, stalled: false }
    }

    /// Goes on with at most about `budget` samples per step; true once the pass is done (the
    /// table is sorted then).
    pub fn poll(
        &mut self,
        dev: &mut dyn Device,
        table: &mut Vec<Found>,
        stop: &AtomicBool,
        budget: usize,
        note: &mut impl FnMut(String),
        identify: &mut impl FnMut(&[Complex32], f64) -> Option<(String, String)>,
    ) -> Result<bool> {
        let rate = dev.sample_rate();
        let off = rate / 4.0;
        self.stalled = false;
        loop {
            if self.todo.is_none() {
                let sw = match &mut self.sweeper {
                    Some(sw) => sw,
                    None => {
                        note(format!("Sweeping {:.3}–{:.3} MHz…", self.from / 1e6, self.to / 1e6));
                        self.sweeper.insert(Sweeper::new(sweep_config(self.from, self.to, rate), rate)?)
                    }
                };
                let Some(rows) = sw.poll(dev, budget)? else {
                    self.stalled = true;
                    return Ok(false);
                };
                self.sweeper = None;
                self.todo = Some(carriers(&rows));
            }
            let todo = self.todo.as_mut().expect("swept above");
            if let Some(c) = &mut self.capture {
                let Some(mut iq) = c.poll(dev, budget)? else {
                    self.stalled = true;
                    return Ok(false);
                };
                self.capture = None;
                let (hz, peak_db) = todo.remove(0);
                Nco::new(-off, rate).mix(&mut iq);
                let (what, code) = identify(&iq, rate).unwrap_or_default();
                merge(table, hz, peak_db, what, code);
                continue;
            }
            match todo.first() {
                Some(&(hz, _)) if !stop.load(Ordering::Relaxed) => {
                    note(format!("Listening on {:.5} MHz…", hz / 1e6));
                    self.capture = Some(Capture::new(hz + off, (LISTEN_S * rate) as usize));
                }
                _ => {
                    self.todo = None;
                    table.sort_by(|a, b| a.hz.total_cmp(&b.hz));
                    return Ok(true);
                }
            }
        }
    }
}

/// The narrow carriers (3–25 kHz) of a sweep: (Hz on the 3.125 kHz raster, peak dB).
pub fn carriers(rows: &[Row]) -> Vec<(f64, f32)> {
    // shortcut: the sweep centre is good to about a bin; snapping to 3.125 kHz assumes a channel plan on that raster (all the usual ones).
    detect(rows, 10.0, 0.0)
        .into_iter()
        .filter(|s| (3e3..=25e3).contains(&s.width_hz()))
        .map(|s| ((s.center_hz() / 3125.0).round() * 3125.0, s.peak_db))
        .collect()
}

/// The sweep for a pass from `from` to `to`: about 1 kHz bins, so carriers 12.5 kHz apart come out apart.
pub fn sweep_config(from: f64, to: f64, rate: f64) -> SweepConfig {
    let bins = ((rate / 1e3) as usize).next_power_of_two().clamp(256, 1 << 14);
    SweepConfig::new(from, to, bins)
}

/// Adds what a visit heard to the table: a new row, or one more pass on the row there.
pub fn merge(table: &mut Vec<Found>, hz: f64, peak_db: f32, what: String, code: String) {
    match table.iter_mut().find(|f| f.hz == hz) {
        Some(f) => {
            f.seen += 1;
            f.peak_db = f.peak_db.max(peak_db);
            if !what.is_empty() {
                (f.what, f.code) = (what, if code.is_empty() { std::mem::take(&mut f.code) } else { code });
            }
        }
        None => table.push(Found { hz, what, code, peak_db, seen: 1 }),
    }
}

/// The table as CSV: `mhz,protocol,code,peak_db,seen`.
pub fn csv(table: &[Found]) -> String {
    let mut s = String::from("mhz,protocol,code,peak_db,seen\n");
    for f in table {
        s += &format!(
            "{:.5},{},{},{:.1},{}\n",
            f.hz / 1e6,
            f.what,
            f.code,
            f.peak_db,
            f.seen
        );
    }
    s
}
