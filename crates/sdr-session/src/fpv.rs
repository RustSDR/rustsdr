//! FPV band scan: the analog video channel table (5.8 GHz bands R, A, B, E, F, L and the
//! 1.2/1.3 GHz channels), and a scan that sweeps those bands and marks each signal on a channel
//! analog or digital. Frequencies from Oscar Liang's published charts (see
//! `docs/specs/drone-links.md`). Receive only.

use crate::activity::detect_with;
use crate::classify::{Capture, Label, classify, features};
use crate::sweep::{Integration, SweepConfig, Sweeper};
use sdr_core::{Device, Result};
use std::sync::atomic::{AtomicBool, Ordering};

/// (name, MHz).
#[rustfmt::skip]
pub const CHANNELS: [(&str, f64); 61] = [
    ("R1", 5658.0), ("R2", 5695.0), ("R3", 5732.0), ("R4", 5769.0), ("R5", 5806.0), ("R6", 5843.0), ("R7", 5880.0), ("R8", 5917.0),
    ("A1", 5865.0), ("A2", 5845.0), ("A3", 5825.0), ("A4", 5805.0), ("A5", 5785.0), ("A6", 5765.0), ("A7", 5745.0), ("A8", 5725.0),
    ("B1", 5733.0), ("B2", 5752.0), ("B3", 5771.0), ("B4", 5790.0), ("B5", 5809.0), ("B6", 5828.0), ("B7", 5847.0), ("B8", 5866.0),
    ("E1", 5705.0), ("E2", 5685.0), ("E3", 5665.0), ("E4", 5645.0), ("E5", 5885.0), ("E6", 5905.0), ("E7", 5925.0), ("E8", 5945.0),
    ("F1", 5740.0), ("F2", 5760.0), ("F3", 5780.0), ("F4", 5800.0), ("F5", 5820.0), ("F6", 5840.0), ("F7", 5860.0), ("F8", 5880.0),
    ("L1", 5333.0), ("L2", 5373.0), ("L3", 5413.0), ("L4", 5453.0), ("L5", 5493.0), ("L6", 5533.0), ("L7", 5573.0), ("L8", 5613.0),
    ("1.2G 1010", 1010.0), ("1.2G 1040", 1040.0), ("1.2G 1080", 1080.0), ("1.2G 1100", 1100.0), ("1.2G 1120", 1120.0),
    ("1.2G 1140", 1140.0), ("1.2G 1160", 1160.0), ("1.2G 1200", 1200.0), ("1.2G 1240", 1240.0), ("1.3G 1258", 1258.0),
    ("1.3G 1280", 1280.0), ("1.3G 1320", 1320.0), ("1.3G 1360", 1360.0),
];

/// Ranges the scan sweeps: the 5.8 GHz bands (L to E8) and 1.2/1.3 GHz, with half a channel spare.
pub const RANGES: [(f64, f64); 2] = [(1.0e9, 1.37e9), (5.32e9, 5.96e9)];

/// A signal 1 MHz wide or more found on (or within 10 MHz of) a channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Nearest channel(s), e.g. "R1" or "F8/R7" when two bands share a frequency.
    pub channel: String,
    /// The channel's frequency (where to tune the video decoder), Hz.
    pub hz: f64,
    pub peak_db: f32,
    pub width_hz: f64,
    /// "analog", "digital" or the classifier's label.
    pub kind: &'static str,
    pub confidence: f32,
}

/// Channels nearest to `hz` within 10 MHz.
fn nearest(hz: f64) -> Option<(String, f64)> {
    let d = |c: &(&str, f64)| (c.1 * 1e6 - hz).abs();
    let best = CHANNELS.iter().map(d).fold(f64::INFINITY, f64::min);
    if best > 10e6 {
        return None;
    }
    let names: Vec<&str> = CHANNELS
        .iter()
        .filter(|c| d(c) == best)
        .map(|c| c.0)
        .collect();
    let mhz = CHANNELS.iter().find(|c| d(c) == best)?.1;
    Some((names.join("/"), mhz * 1e6))
}

/// Sweeps [`RANGES`] once (a range the radio cannot tune to is skipped) and classifies every
/// signal near a channel from a snippet at its centre. `note` gets progress lines.
pub fn scan(dev: &mut dyn Device, stop: &AtomicBool, mut note: impl FnMut(String)) -> Result<Vec<Found>> {
    let mut s = Scan::default();
    loop {
        if let Some(found) = s.poll(dev, stop, usize::MAX, &mut note)? {
            return Ok(found);
        }
        if s.stalled {
            return Err(sdr_core::Error::Device("the device returned no samples".into()));
        }
    }
}

/// [`scan`] a piece at a time, for a radio that delivers samples between frames (browser).
#[derive(Default)]
pub struct Scan {
    range: usize,
    sweeper: Option<Sweeper>,
    /// Signals on a channel still to look at: (channel, its Hz, peak dB, width Hz, centre Hz).
    todo: Vec<(String, f64, f32, f64, f64)>,
    capture: Option<Capture>,
    found: Vec<Found>,
    /// The last poll ended because the radio had no samples waiting.
    stalled: bool,
}

impl Scan {
    /// Goes on with at most about `budget` samples per step; the channels found once done.
    /// `None`: not done yet (call again).
    pub fn poll(&mut self, dev: &mut dyn Device, stop: &AtomicBool, budget: usize, note: &mut impl FnMut(String)) -> Result<Option<Vec<Found>>> {
        let rate = dev.sample_rate();
        self.stalled = false;
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if let Some(c) = &mut self.capture {
                let Some(iq) = c.poll(dev, budget)? else {
                    self.stalled = true;
                    return Ok(None);
                };
                self.capture = None;
                let (channel, hz, peak_db, width_hz, _) = self.todo.remove(0);
                let h = classify(&features(&iq, rate, width_hz), width_hz, 0);
                let kind = match h.label {
                    Label::AnalogFpv => "analog",
                    Label::Ofdm | Label::Wifi => "digital",
                    l => l.text(),
                };
                let f = Found { channel, hz, peak_db, width_hz, kind, confidence: h.confidence };
                // One line per channel: the strongest signal on it.
                match self.found.iter_mut().find(|o| o.hz == f.hz) {
                    Some(o) if o.peak_db < f.peak_db => *o = f,
                    Some(_) => {}
                    None => self.found.push(f),
                }
                continue;
            }
            if let Some(t) = self.todo.first() {
                note(format!("Looking at {}…", t.0));
                self.capture = Some(Capture::snippet(dev, t.4));
                continue;
            }
            if let Some(sw) = &mut self.sweeper {
                match sw.poll(dev, budget) {
                    Ok(None) => {
                        self.stalled = true;
                        return Ok(None);
                    }
                    Ok(Some(rows)) => {
                        // Video links are megahertz wide; narrower signals are something else.
                        self.todo = detect_with(&rows, 10.0, 0.0, true)
                            .into_iter()
                            .filter(|s| s.width_hz() >= 1e6)
                            .filter_map(|s| nearest(s.center_hz()).map(|(c, hz)| (c, hz, s.peak_db, s.width_hz(), s.center_hz())))
                            .collect();
                    }
                    Err(_) => {} // a range this radio cannot tune to
                }
                self.sweeper = None;
                self.range += 1;
                continue;
            }
            let Some(&(from, to)) = RANGES.get(self.range) else { break };
            note(format!("Sweeping {:.2}–{:.2} GHz…", from / 1e9, to / 1e9));
            let mut cfg = SweepConfig::new(from, to, 512);
            // A video field (20 ms) per hop: a few milliseconds can catch an even stretch of
            // picture, where FM video is far narrower than its full swing and is not recognised.
            cfg.integration = Integration::Seconds(0.02);
            self.sweeper = Some(Sweeper::new(cfg, rate)?);
        }
        let mut found = std::mem::take(&mut self.found);
        found.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        Ok(Some(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_every_band_and_known_channels() {
        for band in ["R", "A", "B", "E", "F", "L"] {
            assert_eq!(
                CHANNELS
                    .iter()
                    .filter(|c| c.0.starts_with(band) && c.0.len() == 2)
                    .count(),
                8,
                "{band}"
            );
        }
        assert_eq!(nearest(5658.3e6), Some(("R1".into(), 5658e6)));
        assert_eq!(nearest(5880e6), Some(("R7/F8".into(), 5880e6)));
        assert_eq!(nearest(1255e6), Some(("1.3G 1258".into(), 1258e6)));
        assert_eq!(nearest(3e9), None);
        for c in CHANNELS {
            assert!(
                RANGES.iter().any(|r| (r.0..=r.1).contains(&(c.1 * 1e6))),
                "{c:?}"
            );
        }
    }
}
