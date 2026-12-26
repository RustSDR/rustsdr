//! Track plausibility: each fix is checked against the last accepted fix of the same sonde, so a
//! frame that passed its CRC or checksum with a wrong position (or a bit error that made a new
//! serial) cannot throw a balloon across the map.
//!
//! A fix is accepted when it is within `speed × 2 × dt + 500 m` horizontally and
//! `ascent × 2 × dt + 150 m` vertically of the last accepted one. The speeds come from the accepted
//! fix (a corrupt new frame cannot vouch for itself), floored at 10 and 8 m/s, or 100 and 60 m/s
//! when it carried no velocity. A rejected fix never becomes the reference, but three rejects that
//! agree with each other do (the sonde really is there, the old reference was the bad one). A sonde
//! not heard for 6 hours is forgotten. A new M10/M20 serial must look like one and be heard twice
//! within 60 s, since a single bit error there invents a sonde.

use crate::Telemetry;
use sdr_dsp::geo::geodetic_to_ecef;
use std::collections::HashMap;

const FORGET_S: f64 = 6.0 * 3600.0;
const CONFIRM_S: f64 = 60.0;
const AGREEING_REJECTS: usize = 3;

#[derive(Clone, Copy)]
struct Fix {
    t: f64,
    lat: f64,
    lon: f64,
    alt: f64,
    speed: Option<f64>,
    climb: Option<f64>,
}

#[derive(Default)]
struct Track {
    last_seen: f64,
    /// When an unconfirmed M10/M20 serial was first heard; `None` once confirmed (or not needed).
    first_seen: Option<f64>,
    confirmed: bool,
    reference: Option<Fix>,
    rejects: Vec<Fix>,
}

#[derive(Default)]
pub(crate) struct Tracks {
    by: HashMap<(String, String), Track>,
}

impl Tracks {
    /// Checks one frame received at `now` (seconds). Returns `false` when the whole frame should be
    /// dropped (an M10/M20 serial not yet confirmed); a rejected fix is cleared from `t` and the rest
    /// of the frame kept.
    pub(crate) fn check(&mut self, t: &mut Telemetry, now: f64) -> bool {
        self.by.retain(|_, tr| now - tr.last_seen <= FORGET_S);
        let needs_confirm = matches!(t.model.as_str(), "M10" | "M20");
        let key = (t.model.clone(), t.serial.clone());
        if needs_confirm && !self.by.get(&key).is_some_and(|tr| tr.confirmed) {
            if !mxx_serial_ok(&t.serial) {
                return false;
            }
            let tr = self.by.entry(key.clone()).or_default();
            tr.last_seen = now;
            match tr.first_seen {
                Some(first) if now - first <= CONFIRM_S => {
                    tr.confirmed = true;
                    tr.first_seen = None;
                }
                _ => {
                    tr.first_seen = Some(now);
                    return false;
                }
            }
        }
        let tr = self.by.entry(key).or_default();
        tr.last_seen = now;
        let (Some(lat), Some(lon), Some(alt)) = (t.lat, t.lon, t.alt_m) else {
            return true; // no fix to judge
        };
        let fix = Fix { t: now, lat, lon, alt, speed: t.speed_ms, climb: t.climb_ms };
        let accept = match &tr.reference {
            None => true,
            Some(r) if plausible(r, &fix) => true,
            Some(_) => {
                // Rejects build up only while they agree with each other.
                if !tr.rejects.last().is_some_and(|last| plausible(last, &fix)) {
                    tr.rejects.clear();
                }
                tr.rejects.push(fix);
                tr.rejects.len() >= AGREEING_REJECTS
            }
        };
        if accept {
            tr.reference = Some(fix);
            tr.rejects.clear();
        } else {
            (t.lat, t.lon, t.alt_m, t.speed_ms, t.climb_ms) = (None, None, None, None, None);
        }
        true
    }
}

/// Whether `b` could follow the accepted fix `a`.
fn plausible(a: &Fix, b: &Fix) -> bool {
    let dt = (b.t - a.t).max(0.0);
    let vh = a.speed.map_or(100.0, |s| s.max(10.0));
    let vv = a.climb.map_or(60.0, |c| c.abs().max(8.0));
    let (p, q) = (geodetic_to_ecef(a.lat, a.lon, 0.0), geodetic_to_ecef(b.lat, b.lon, 0.0));
    let dist = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
    dist <= vh * 2.0 * dt + 500.0 && (b.alt - a.alt).abs() <= vv * 2.0 * dt + 150.0
}

/// An M10/M20 serial as `m10.rs` prints it: `YMM-P-SNNNN`, all digits, month 01–12. A bit error
/// shows as a hex letter or a month out of range.
fn mxx_serial_ok(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 11
        && b[3] == b'-'
        && b[5] == b'-'
        && [0, 1, 2, 4, 6, 7, 8, 9, 10].iter().all(|&i| b[i].is_ascii_digit())
        && matches!(s[1..3].parse::<u8>(), Ok(1..=12))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(model: &str, serial: &str, lat: f64, lon: f64, alt: f64, speed: Option<f64>, climb: Option<f64>) -> Telemetry {
        Telemetry {
            model: model.into(),
            serial: serial.into(),
            lat: Some(lat),
            lon: Some(lon),
            alt_m: Some(alt),
            speed_ms: speed,
            climb_ms: climb,
            ..Default::default()
        }
    }

    #[test]
    fn a_jump_is_rejected_and_three_agreeing_rejects_take_over() {
        let mut tr = Tracks::default();
        // 0.001° of latitude is about 111 m: a balloon drifting 111 m a second at 5 m/s ascent.
        let mut ok = at("RS41", "S1", 55.0, 12.0, 10_000.0, Some(15.0), Some(5.0));
        assert!(tr.check(&mut ok, 0.0) && ok.lat.is_some(), "first fix is the reference");
        let mut next = at("RS41", "S1", 55.001, 12.0, 10_005.0, Some(15.0), Some(5.0));
        assert!(tr.check(&mut next, 1.0) && next.lat.is_some(), "a plausible step is kept");
        // One frame 1° away (about 111 km) a second later: dropped, frame kept.
        let mut jump = at("RS41", "S1", 56.0, 12.0, 10_010.0, Some(15.0), Some(5.0));
        jump.temperature_c = Some(-40.0);
        assert!(tr.check(&mut jump, 2.0));
        assert_eq!((jump.lat, jump.alt_m, jump.temperature_c), (None, None, Some(-40.0)), "fix cleared, PTU kept");
        // The reference did not move: the next good fix near the old track is still accepted.
        let mut back = at("RS41", "S1", 55.002, 12.0, 10_010.0, Some(15.0), Some(5.0));
        assert!(tr.check(&mut back, 3.0) && back.lat.is_some());
        // Three rejects that agree with each other (the sonde really moved, e.g. after a gap) win.
        let far = |lat| at("RS41", "S1", lat, 13.0, 10_020.0, Some(15.0), Some(5.0));
        let (mut a, mut b, mut c) = (far(56.0), far(56.0005), far(56.001));
        tr.check(&mut a, 4.0);
        tr.check(&mut b, 5.0);
        tr.check(&mut c, 6.0);
        assert!(a.lat.is_none() && b.lat.is_none(), "the first two are still rejects");
        assert!(c.lat.is_some(), "the third agreeing reject becomes the reference");
    }

    #[test]
    fn floors_and_no_velocity_limits() {
        let mut tr = Tracks::default();
        // No velocity: 100 m/s horizontally, so 10 s allows 2 km + 500 m.
        tr.check(&mut at("DFM", "D1", 55.0, 12.0, 1_000.0, None, None), 0.0);
        let mut near = at("DFM", "D1", 55.02, 12.0, 1_000.0, None, None); // about 2.2 km
        assert!(tr.check(&mut near, 10.0) && near.lat.is_some());
        // A sonde reporting 1 m/s still gets the 10 m/s floor: 20 m/s × 2 s + 500 m = 540 m allowed.
        let mut tr = Tracks::default();
        tr.check(&mut at("DFM", "D2", 55.0, 12.0, 1_000.0, Some(1.0), Some(1.0)), 0.0);
        let mut step = at("DFM", "D2", 55.0045, 12.0, 1_020.0, Some(1.0), Some(1.0)); // about 500 m, +20 m
        assert!(tr.check(&mut step, 2.0) && step.lat.is_some());
        // Height: 8 m/s floor, 2 s → 32 m + 150 m = 182 m allowed; 300 m is too much.
        let mut climb = at("DFM", "D2", 55.0045, 12.0, 1_320.0, Some(1.0), Some(1.0));
        assert!(tr.check(&mut climb, 4.0) && climb.lat.is_none());
    }

    #[test]
    fn new_m10_serials_need_their_pattern_and_a_second_frame() {
        let mut tr = Tracks::default();
        let m10 = |serial: &str| at("M10", serial, 55.0, 12.0, 5_000.0, Some(10.0), Some(5.0));
        assert!(!tr.check(&mut m10("9A3-2-12034"), 0.0), "a hex letter: a bit error");
        assert!(!tr.check(&mut m10("913-2-12034"), 0.0), "month 13");
        assert!(!tr.check(&mut m10("903-2-12034"), 0.0), "first sighting is held back");
        assert!(tr.check(&mut m10("903-2-12034"), 1.0), "second within 60 s confirms");
        assert!(tr.check(&mut m10("903-2-12034"), 2.0), "and stays confirmed");
        // A second serial heard twice but 61 s apart is not confirmed by the second frame.
        assert!(!tr.check(&mut m10("701-2-10345"), 10.0));
        assert!(!tr.check(&mut m10("701-2-10345"), 71.0));
        assert!(tr.check(&mut m10("701-2-10345"), 72.0));
        // Other types need no confirmation.
        assert!(tr.check(&mut at("RS41", "S2", 55.0, 12.0, 1_000.0, None, None), 0.0));
    }

    #[test]
    fn a_silent_sonde_is_forgotten_after_six_hours() {
        let mut tr = Tracks::default();
        tr.check(&mut at("RS41", "S3", 55.0, 12.0, 1_000.0, Some(10.0), Some(5.0)), 0.0);
        tr.check(&mut at("RS41", "S4", 55.0, 12.0, 1_000.0, Some(10.0), Some(5.0)), 5.0 * 3600.0);
        // Another sonde heard seven hours on: S3 (silent since 0 h) is dropped, S4 (5 h) is kept.
        tr.check(&mut at("RS41", "S5", 55.0, 12.0, 1_000.0, None, None), 7.0 * 3600.0);
        let has = |s: &str| tr.by.contains_key(&("RS41".to_string(), s.to_string()));
        assert!(!has("S3") && has("S4") && has("S5"));
    }
}
