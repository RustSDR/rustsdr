//! Band opening alert: a single notice (and MQTT message) when FT8/FT4 stations are heard on a
//! band again after a quiet spell, but only when the band was genuinely being listened to right
//! through that spell. A band nobody was listening on is not "quiet", so its first decode is not a
//! reopening. Desktop only (it leans on the notice and MQTT plumbing).
//!
//! The open/quiet decision is the pure [`opening`] function: given the stations heard on one band
//! and the intervals the band was actually listened to, it says whether the latest decode completes
//! a reopening. The surrounding [`BandOpen`] state only records those two streams per band.

#[cfg(not(target_arch = "wasm32"))]
use crate::app::App;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;
use std::collections::HashMap;
use std::collections::VecDeque;

const HOUR: f64 = 3600.0;
/// A reopening counts only after this much quiet (no stations heard on the band).
const MIN_QUIET: f64 = HOUR;
/// … and no more than this: a day-long silence is not a band "opening".
const MAX_QUIET: f64 = 6.0 * HOUR;
/// Distinct stations that make a reopening unmistakable on their own.
const MIN_STATIONS: usize = 3;
/// A single station this far away (km) is enough to call it a DX opening.
// shortcut: a fixed distance, not a per-user setting; thread it through `Cfg` to the UI if asked.
const FAR_KM: f64 = 5000.0;
/// Heard events and listen samples older than this are forgotten (covers a full quiet plus the era
/// before it).
const KEEP_S: f64 = 2.0 * MAX_QUIET;
/// A new listen sample within this of the open interval's end just extends it; a longer gap starts a
/// fresh interval (the decoder was off the band in between).
const LISTEN_GAP: f64 = 90.0;
/// Per-band caps, so a long run cannot grow the lists without bound.
const MAX_HEARD: usize = 400;
const MAX_LISTEN: usize = 64;

/// One station heard on a band.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Heard {
    /// App time, seconds.
    pub t: f64,
    /// The sender's callsign (the station key).
    pub call: String,
    /// Distance from the listener, km, when the station's grid was known.
    pub dist_km: Option<f64>,
}

/// Thresholds for [`opening`], so the rule can be tested at any scale.
pub(crate) struct Cfg {
    pub min_quiet: f64,
    pub max_quiet: f64,
    pub min_stations: usize,
    pub far_km: Option<f64>,
}

impl Default for Cfg {
    fn default() -> Self {
        Self { min_quiet: MIN_QUIET, max_quiet: MAX_QUIET, min_stations: MIN_STATIONS, far_km: Some(FAR_KM) }
    }
}

/// Whether the latest heard event completes a band reopening, and if so the quiet window's start.
///
/// The trailing run of events whose gaps stay under `min_quiet` is the current activity; the event
/// just before it ended the previous activity and so marks the start of the quiet window. A
/// reopening fires when that window lasted between `min_quiet` and `max_quiet`, the band was
/// listened to in both halves of it, and the current run holds `min_stations` distinct stations or
/// one beyond `far_km`.
pub(crate) fn opening(events: &[Heard], listen: &[(f64, f64)], cfg: &Cfg) -> Option<f64> {
    // The current activity run and the event that ended the one before it.
    let mut reopen_i = events.len().checked_sub(1)?;
    while reopen_i > 0 && events[reopen_i].t - events[reopen_i - 1].t < cfg.min_quiet {
        reopen_i -= 1;
    }
    let prev = reopen_i.checked_sub(1)?; // no earlier activity: nothing has reopened
    let (quiet_start, reopen) = (events[prev].t, events[reopen_i].t);
    let quiet = reopen - quiet_start;
    if !(cfg.min_quiet..=cfg.max_quiet).contains(&quiet) {
        return None;
    }
    // A band not listened to in both halves of the quiet window was never really quiet.
    let mid = quiet_start + quiet / 2.0;
    let listened = |lo: f64, hi: f64| listen.iter().any(|&(a, b)| a < hi && b > lo);
    if !listened(quiet_start, mid) || !listened(mid, reopen) {
        return None;
    }
    let burst = &events[reopen_i..];
    let mut calls: Vec<&str> = burst.iter().map(|h| h.call.as_str()).collect();
    calls.sort_unstable();
    calls.dedup();
    let far = cfg.far_km.is_some_and(|km| burst.iter().any(|h| h.dist_km.is_some_and(|d| d >= km)));
    (calls.len() >= cfg.min_stations || far).then_some(quiet_start)
}

/// What one band remembers: the stations heard and when it was listened to, plus the last quiet
/// window already alerted on (so each reopening is reported once).
#[derive(Default)]
struct Band {
    heard: VecDeque<Heard>,
    listen: VecDeque<(f64, f64)>,
    alerted: Option<f64>,
}

impl Band {
    fn trim(&mut self, now: f64) {
        let cutoff = now - KEEP_S;
        while self.heard.len() > MAX_HEARD || self.heard.front().is_some_and(|h| h.t < cutoff) {
            self.heard.pop_front();
        }
        while self.listen.len() > MAX_LISTEN || self.listen.front().is_some_and(|&(_, end)| end < cutoff) {
            self.listen.pop_front();
        }
    }
}

/// Per-band tracking for every amateur band seen this session.
#[derive(Default)]
pub(crate) struct BandOpen {
    bands: HashMap<&'static str, Band>,
}

#[cfg(not(target_arch = "wasm32"))]
impl App {
    /// Called each frame: while the FT8/FT4 decoder is tuned to an amateur band, record that the
    /// band is being listened to right now.
    pub(crate) fn bandopen_listen(&mut self) {
        if self.rig.dec.running != Some("ft8") {
            return;
        }
        let Some(band) = self.decoder_dial().and_then(super::js8log::band) else { return };
        let now = self.now;
        let b = self.bandopen.bands.entry(band).or_default();
        match b.listen.back_mut() {
            Some((_, end)) if now - *end <= LISTEN_GAP => *end = now,
            _ => b.listen.push_back((now, now)),
        }
        b.trim(now);
    }

    /// An FT8/FT4 decode (`kind == "ft8"`): note the station and, when it completes a reopening,
    /// raise the one alert for it.
    pub(crate) fn bandopen_heard(&mut self, p: &Value) {
        let Some(dial) = self.decoder_dial() else { return };
        let Some(band) = super::js8log::band(dial) else { return };
        let Some(call) = p["call_de"].as_str().map(str::trim).filter(|c| c.len() >= 3) else { return };
        let dist_km = self.station_position().and_then(|home| {
            super::location::maidenhead_parse(p["grid"].as_str()?).map(|pos| super::decoders::distance_km(home, pos))
        });
        let now = self.now;
        let mode = p["mode"].as_str().unwrap_or("FT8").to_string();
        let b = self.bandopen.bands.entry(band).or_default();
        b.heard.push_back(Heard { t: now, call: call.to_uppercase(), dist_km });
        b.trim(now);

        let Some(quiet_start) = opening(b.heard.make_contiguous(), b.listen.make_contiguous(), &Cfg::default()) else { return };
        if b.alerted == Some(quiet_start) {
            return;
        }
        b.alerted = Some(quiet_start);
        // Snapshot what to report before borrowing self again for the notice and MQTT.
        let burst: Vec<&Heard> = b.heard.iter().filter(|h| h.t > quiet_start).collect();
        let mut calls: Vec<&str> = burst.iter().map(|h| h.call.as_str()).collect();
        calls.sort_unstable();
        calls.dedup();
        let stations = calls.len();
        let quiet_h = (now - quiet_start) / HOUR;
        let far = burst
            .iter()
            .filter_map(|h| h.dist_km.map(|d| (h.call.clone(), d)))
            .filter(|(_, d)| *d >= FAR_KM)
            .max_by(|a, b| a.1.total_cmp(&b.1));

        let how = match &far {
            Some((c, km)) if stations < MIN_STATIONS => format!("{c} at {km:.0} km"),
            _ => format!("{stations} stations"),
        };
        self.toast(format!("\u{1F4FB}  {band} open on {mode}: {how} after {quiet_h:.1} h quiet"), false);
        let msg = sdr_mqtt::ha::band_open(&self.prefs.mqtt.ha.prefix, band, &mode, stations, quiet_h, far.as_ref().map(|(c, km)| (c.as_str(), *km)));
        self.mqtt_send(vec![msg]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(t: f64, call: &str, dist_km: Option<f64>) -> Heard {
        Heard { t, call: call.into(), dist_km }
    }

    /// A 2 h quiet window, listened to in both halves, then three fresh stations.
    fn good_events() -> Vec<Heard> {
        vec![
            h(0.0, "OZ1OLD", None),
            h(2.0 * HOUR, "DL1AAA", None),
            h(2.0 * HOUR + 15.0, "DL2BBB", None),
            h(2.0 * HOUR + 30.0, "DL3CCC", None),
        ]
    }
    fn both_halves() -> Vec<(f64, f64)> {
        vec![(0.0, 0.5 * HOUR), (1.2 * HOUR, 2.0 * HOUR)]
    }

    #[test]
    fn reopens_on_station_count() {
        assert_eq!(opening(&good_events(), &both_halves(), &Cfg::default()), Some(0.0));
    }

    #[test]
    fn a_band_not_listened_to_is_not_quiet() {
        // Listened to only in the first half: the band was off air across the second, so not quiet.
        let listen = vec![(0.0, 0.9 * HOUR)];
        assert_eq!(opening(&good_events(), &listen, &Cfg::default()), None);
        // Both halves must be covered.
        assert_eq!(opening(&good_events(), &vec![(1.1 * HOUR, 2.0 * HOUR)], &Cfg::default()), None);
    }

    #[test]
    fn quiet_must_be_one_to_six_hours() {
        let cfg = Cfg::default();
        // Half an hour of quiet: too short.
        let short = vec![h(0.0, "A", None), h(0.5 * HOUR, "B", None), h(0.5 * HOUR + 15.0, "C", None), h(0.5 * HOUR + 30.0, "D", None)];
        assert_eq!(opening(&short, &vec![(0.0, 0.6 * HOUR)], &cfg), None);
        // Seven hours of quiet: too long.
        let long = vec![h(0.0, "A", None), h(7.0 * HOUR, "B", None), h(7.0 * HOUR + 15.0, "C", None), h(7.0 * HOUR + 30.0, "D", None)];
        let listen = vec![(0.0, 3.5 * HOUR), (3.6 * HOUR, 7.0 * HOUR)];
        assert_eq!(opening(&long, &listen, &cfg), None);
    }

    #[test]
    fn count_and_distance_triggers() {
        let cfg = Cfg::default();
        // Only two stations and both near: not enough.
        let two = vec![h(0.0, "OLD", None), h(2.0 * HOUR, "DL1AAA", Some(500.0)), h(2.0 * HOUR + 15.0, "DL2BBB", Some(500.0))];
        assert_eq!(opening(&two, &both_halves(), &cfg), None);
        // One station, but far away: a DX opening.
        let one_far = vec![h(0.0, "OLD", None), h(2.0 * HOUR, "VK9DX", Some(16000.0))];
        assert_eq!(opening(&one_far, &both_halves(), &cfg), Some(0.0));
    }

    #[test]
    fn never_heard_before_does_not_reopen() {
        // A single first-ever decode cannot reopen anything.
        assert_eq!(opening(&[h(2.0 * HOUR, "DL1AAA", None)], &both_halves(), &Cfg::default()), None);
    }
}
