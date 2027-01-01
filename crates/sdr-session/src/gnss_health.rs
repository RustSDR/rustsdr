//! GNSS jamming warning from the receiver's own sky (item: GNSS interference, the receiver side).
//! Jamming raises the noise floor, so the carrier-to-noise ratio (C/N0) of every satellite falls
//! together and satellites drop out at once. This keeps a slow baseline of a healthy sky — the
//! recent peak, decaying slowly — and warns when the live sky collapses far below it.
//!
//! shortcut: it catches the onset of a collapse; if jamming is held for a long time the baseline
//! decays to the new low and the warning clears (sustained loss then looks the same as no antenna).

/// The baseline forgets its peak slowly, so a brief good moment keeps setting the bar.
const DECAY: f64 = 0.98;
/// Below this fraction of the baseline satellite count is a collapse.
const COLLAPSE: f64 = 0.4;
/// A mean-C/N0 drop of more than this many dB below the baseline is a collapse.
const CN0_DROP_DB: f64 = 8.0;
/// Need a real sky this many satellites strong before a collapse means anything.
const MIN_BASE_SATS: f64 = 4.0;
/// Faster than this between two fixes (metres a second) is not real motion but a position teleport,
/// the clearest sign the receiver is being spoofed. ~900 m/s is past any airliner.
const MAX_SPEED_MS: f64 = 900.0;
/// The satellite clock and real time should advance together; a gap this wide between two updates
/// (seconds) is a discontinuity, another spoofing sign. Two seconds is far past normal jitter.
const CLOCK_JUMP_S: f64 = 2.0;

#[derive(Default)]
pub struct Health {
    base_sats: f64,
    base_cn0: f64,
    jammed: bool,
    last_fix: Option<(f64, f64, f64)>,
    teleported: bool,
    last_clock: Option<(f64, f64)>,
    clock_jumped: bool,
}

impl Health {
    /// Feed the latest snapshot: how many satellites are tracked and their mean C/N0 (dB-Hz).
    /// Returns whether the sky looks jammed now.
    pub fn update(&mut self, sats: usize, mean_cn0: f64) -> bool {
        let s = sats as f64;
        self.base_sats = (self.base_sats * DECAY).max(s);
        if mean_cn0 > 0.0 {
            self.base_cn0 = (self.base_cn0 * DECAY).max(mean_cn0);
        }
        self.jammed = self.base_sats >= MIN_BASE_SATS
            && (s < self.base_sats * COLLAPSE
                || (self.base_cn0 > 0.0 && mean_cn0 > 0.0 && mean_cn0 < self.base_cn0 - CN0_DROP_DB));
        self.jammed
    }

    pub fn jammed(&self) -> bool {
        self.jammed
    }

    /// Feed the receiver's own fix (degrees) at app time `now` (seconds). Returns whether the
    /// position just jumped faster than any real vehicle could move — a spoofing sign.
    pub fn fix(&mut self, lat: f64, lon: f64, now: f64) -> bool {
        if let Some((plat, plon, pt)) = self.last_fix {
            let dt = now - pt;
            if dt > 0.0 {
                self.teleported = haversine_m(plat, plon, lat, lon) / dt > MAX_SPEED_MS;
            }
        }
        self.last_fix = Some((lat, lon, now));
        self.teleported
    }

    pub fn teleported(&self) -> bool {
        self.teleported
    }

    /// Feed the GNSS clock as full GPS seconds (week × 604800 + time-of-week) at app time `now`.
    /// Returns whether the clock jumped — advanced by far more or less than the real time elapsed.
    pub fn clock(&mut self, gps_seconds: f64, now: f64) -> bool {
        if let Some((pg, pn)) = self.last_clock {
            let dwall = now - pn;
            if dwall > 0.0 {
                self.clock_jumped = ((gps_seconds - pg) - dwall).abs() > CLOCK_JUMP_S;
            }
        }
        self.last_clock = Some((gps_seconds, now));
        self.clock_jumped
    }

    pub fn clock_jumped(&self) -> bool {
        self.clock_jumped
    }

    /// Any of the three signs now: jammed, a position teleport or a clock jump.
    pub fn degraded(&self) -> bool {
        self.jammed || self.teleported || self.clock_jumped
    }
}

/// Great-circle distance in metres.
fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let (dp, dl) = ((lat2 - lat1).to_radians(), (lon2 - lon1).to_radians());
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sudden_collapse_is_flagged_then_clears() {
        let mut h = Health::default();
        // A healthy sky for a while sets the baseline.
        for _ in 0..20 {
            assert!(!h.update(10, 42.0));
        }
        // The sky collapses — nearly all satellites lost, C/N0 down.
        assert!(h.update(1, 22.0), "a collapse is jamming");
        // It recovers.
        assert!(!h.update(10, 42.0));
    }

    #[test]
    fn a_mean_cn0_drop_alone_is_flagged() {
        let mut h = Health::default();
        for _ in 0..20 {
            h.update(9, 45.0);
        }
        // Same satellites, but every one much weaker: the noise floor rose.
        assert!(h.update(9, 33.0));
    }

    #[test]
    fn an_impossible_position_jump_is_flagged() {
        let mut h = Health::default();
        assert!(!h.fix(40.0, 10.0, 0.0), "the first fix has nothing to compare");
        assert!(!h.fix(40.0001, 10.0001, 1.0), "about 14 m in a second is real motion");
        assert!(h.fix(41.0, 11.0, 2.0), "about 140 km in a second is a teleport");
    }

    #[test]
    fn a_clock_discontinuity_is_flagged() {
        let mut h = Health::default();
        assert!(!h.clock(604_800.0, 0.0), "the first clock has nothing to compare");
        assert!(!h.clock(604_801.0, 1.0), "one GPS second in one real second is fine");
        assert!(h.clock(605_000.0, 2.0), "199 GPS seconds in one real second is a jump");
    }

    #[test]
    fn a_weak_sky_from_the_start_is_not_a_false_alarm() {
        let mut h = Health::default();
        // Only ever one or two satellites (indoors): no baseline, so no cry of jamming.
        for _ in 0..10 {
            assert!(!h.update(1, 20.0));
            assert!(!h.update(0, 0.0));
        }
    }
}
