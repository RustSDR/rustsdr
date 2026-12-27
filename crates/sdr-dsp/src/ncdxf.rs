//! NCDXF/IARU International Beacon Project schedule and pattern matcher.
//!
//! Eighteen beacons share five frequencies (14.100, 18.110, 21.150, 24.930, 28.200 MHz) in a
//! strict round-robin: each sends its callsign plus four one-second tones in a ten-second slot,
//! stepping up one band every slot, and the whole cycle of 18 slots repeats every three minutes.
//! At 00:00:00 UTC 4U1UN is on 14.100; the beacon on a higher band is the one that was a band
//! lower one slot earlier, so band `b` at cycle slot `t` carries `BEACONS[(t - b) mod 18]`.
//!
//! The clock alone names a beacon only while it is right. [`match_offset`] instead takes the
//! callsigns actually heard in their wall-clock slots and finds the whole-slot clock error that
//! best explains them, so a station is named even when the clock is off — accepting the answer
//! only when one offset fits strictly better than every other.

/// The 18 beacons in transmission order: slot 0 is the one on 14.100 MHz at the top of the cycle.
pub const BEACONS: [&str; 18] = [
    "4U1UN", "VE8AT", "W6WX", "KH6RS", "ZL6B", "VK6RBP", "JA2IGY", "RR9O", "VR2B", "4S7B", "ZS6DN",
    "5Z4B", "4X6TU", "OH2B", "CS3B", "LU4AA", "OA4B", "YV5B",
];

/// Beacon frequencies in Hz, lowest band first (index 0..5).
pub const BANDS_HZ: [u64; 5] = [14_100_000, 18_110_000, 21_150_000, 24_930_000, 28_200_000];

/// Length of one beacon slot.
pub const SLOT_SECS: u64 = 10;
/// Slots in a full cycle (also the beacon count).
pub const SLOTS: i64 = 18;
/// One full cycle, `SLOTS * SLOT_SECS`.
pub const CYCLE_SECS: u64 = 180;

/// Callsign transmitting on band index `band` (0..5) during cycle slot `slot`.
pub fn scheduled(band: usize, slot: i64) -> &'static str {
    BEACONS[(slot - band as i64).rem_euclid(SLOTS) as usize]
}

/// Cycle slot (0..18) for a UTC time, trusting the clock.
pub fn slot_at(unix_secs: u64) -> i64 {
    ((unix_secs % CYCLE_SECS) / SLOT_SECS) as i64
}

/// One heard callsign and the band and wall-clock slot it was heard in.
#[derive(Clone, Debug)]
pub struct Heard {
    /// Band index 0..5 (see [`BANDS_HZ`]).
    pub band: usize,
    /// Cycle slot the clock put the signal in ([`slot_at`]).
    pub clock_slot: i64,
    pub callsign: String,
}

/// The clock error that best explains the heard callsigns.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    /// Slots to add to a clock slot to get the true slot: `true = clock + offset_slots`.
    pub offset_slots: i64,
    /// How many observations the offset explained.
    pub hits: usize,
    /// How many observations were tested.
    pub total: usize,
}

/// Find the whole-slot clock offset that names the most heard beacons, searching
/// `-max_slip..=max_slip` slots. Returns `None` when nothing matches or no single offset wins.
pub fn match_offset(heard: &[Heard], max_slip: i64) -> Option<Match> {
    if heard.is_empty() {
        return None;
    }
    let score = |k: i64| {
        heard
            .iter()
            .filter(|h| scheduled(h.band, h.clock_slot + k) == h.callsign)
            .count()
    };
    let (best_k, best) = (-max_slip..=max_slip)
        .map(|k| (k, score(k)))
        .max_by_key(|&(_, n)| n)?;
    if best == 0 {
        return None;
    }
    // Ambiguous unless this offset fits strictly better than every other.
    if (-max_slip..=max_slip).any(|k| k != best_k && score(k) == best) {
        return None;
    }
    Some(Match {
        offset_slots: best_k,
        hits: best,
        total: heard.len(),
    })
}

/// The beacon on `band` at wall-clock slot `clock_slot` once a [`Match`] has fixed the clock.
pub fn named(band: usize, clock_slot: i64, m: &Match) -> &'static str {
    scheduled(band, clock_slot + m.offset_slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_steps_up_one_band_per_slot() {
        // 4U1UN opens the cycle on 14.100; it is a band higher one slot later.
        assert_eq!(scheduled(0, 0), "4U1UN");
        assert_eq!(scheduled(1, 1), "4U1UN");
        assert_eq!(scheduled(4, 4), "4U1UN");
        // The band above 14.100 at slot 0 carries the previous slot's 14.100 beacon.
        assert_eq!(scheduled(1, 0), scheduled(0, -1));
        assert_eq!(scheduled(1, 0), "YV5B");
    }

    #[test]
    fn identifies_despite_clock_offset() {
        // The clock is three slots fast: every heard callsign sits three slots earlier.
        let off = -3;
        let heard: Vec<Heard> = [(0, 5), (1, 9), (3, 12), (4, 2)]
            .iter()
            .map(|&(band, true_slot)| Heard {
                band,
                clock_slot: true_slot - off, // what the wrong clock reported
                callsign: scheduled(band, true_slot).to_string(),
            })
            .collect();
        let m = match_offset(&heard, 4).expect("one offset must win");
        assert_eq!(m.offset_slots, off);
        assert_eq!(m.hits, heard.len());
        assert_eq!(named(0, heard[0].clock_slot, &m), scheduled(0, 5));
    }

    #[test]
    fn rejects_when_nothing_fits() {
        let heard = [Heard {
            band: 0,
            clock_slot: 0,
            callsign: "NOTABEACON".into(),
        }];
        assert!(match_offset(&heard, 4).is_none());
    }
}
