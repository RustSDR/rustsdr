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

#[derive(Default)]
pub struct Health {
    base_sats: f64,
    base_cn0: f64,
    jammed: bool,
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
    fn a_weak_sky_from_the_start_is_not_a_false_alarm() {
        let mut h = Health::default();
        // Only ever one or two satellites (indoors): no baseline, so no cry of jamming.
        for _ in 0..10 {
            assert!(!h.update(1, 20.0));
            assert!(!h.update(0, 0.0));
        }
    }
}
