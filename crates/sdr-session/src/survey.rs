//! Survey: sweep a band again and again, visit each narrow carrier briefly and let the caller name
//! what it is (for digital voice, `sdr_ch_dmr::identify`). One table row per frequency, with how
//! many passes heard it. Receive only.

use crate::activity::detect;
use crate::classify::capture;
use crate::sweep::{SweepConfig, Sweeper};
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
    let rate = dev.sample_rate();
    // About 1 kHz bins: carriers 12.5 kHz apart come out apart.
    let bins = ((rate / 1e3) as usize)
        .next_power_of_two()
        .clamp(256, 1 << 14);
    note(format!("Sweeping {:.3}–{:.3} MHz…", from / 1e6, to / 1e6));
    let rows = Sweeper::new(SweepConfig::new(from, to, bins), rate)?.sweep(dev)?;
    let carriers: Vec<_> = detect(&rows, 10.0, 0.0)
        .into_iter()
        .filter(|s| (3e3..=25e3).contains(&s.width_hz()))
        .collect();
    let off = rate / 4.0;
    for s in carriers {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // shortcut: the sweep centre is good to about a bin; snapping to 3.125 kHz assumes a channel plan on that raster (all the usual ones).
        let hz = (s.center_hz() / 3125.0).round() * 3125.0;
        note(format!("Listening on {:.5} MHz…", hz / 1e6));
        let mut iq = capture(dev, hz + off, (LISTEN_S * rate) as usize)?;
        Nco::new(-off, rate).mix(&mut iq);
        let (what, code) = identify(&iq, rate).unwrap_or_default();
        match table.iter_mut().find(|f| f.hz == hz) {
            Some(f) => {
                f.seen += 1;
                f.peak_db = f.peak_db.max(s.peak_db);
                if !what.is_empty() {
                    (f.what, f.code) = (
                        what,
                        if code.is_empty() {
                            std::mem::take(&mut f.code)
                        } else {
                            code
                        },
                    );
                }
            }
            None => table.push(Found {
                hz,
                what,
                code,
                peak_db: s.peak_db,
                seen: 1,
            }),
        }
    }
    table.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    Ok(())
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
