//! Scanner for any decoder: visit a list of frequencies in turn, dwell briefly on each, and stay
//! while the decoder reports a lock (a call, a sync), plus a hang time after it ends. Locked-out
//! entries are skipped. Pure: the caller tunes and feeds it the decoder's events.
//!
//! [`ChannelNoise`] gives each entry its own threshold, learned from that entry's own noise.

pub struct Scanner {
    /// Seconds on a quiet frequency before moving on.
    pub dwell_s: f64,
    /// Seconds to stay after the last activity.
    pub hang_s: f64,
    pos: Option<usize>,
    since: f64,
    locked: bool,
    last: Option<f64>,
}

impl Scanner {
    pub fn new(dwell_s: f64, hang_s: f64) -> Self {
        Self {
            dwell_s,
            hang_s,
            pos: None,
            since: 0.0,
            locked: false,
            last: None,
        }
    }

    /// Index of the entry tuned now.
    pub fn current(&self) -> Option<usize> {
        self.pos
    }

    /// True while the decoder holds the scanner on the current entry.
    pub fn busy(&self, now: f64) -> bool {
        self.locked || self.last.is_some_and(|t| now - t < self.hang_s)
    }

    /// The decoder heard something on the current entry at `now`: `locked` while it lasts (a call
    /// going on), false when it ends or for a one-off message.
    pub fn heard(&mut self, now: f64, locked: bool) {
        self.locked = locked;
        self.last = Some(now);
    }

    /// Move on at the next `tick`, even if the current entry is busy.
    pub fn skip(&mut self) {
        (self.locked, self.last, self.since) = (false, None, f64::NEG_INFINITY);
    }

    /// Call often. `list` is (Hz, locked out). Returns the entry to tune to when it changes.
    pub fn tick(&mut self, now: f64, list: &[(f64, bool)]) -> Option<(usize, f64)> {
        let current_ok = self.pos.is_some_and(|p| list.get(p).is_some_and(|e| !e.1));
        if current_ok
            && (self.busy(now) || (self.last.is_none() && now - self.since < self.dwell_s))
        {
            return None;
        }
        let n = list.len();
        let start = self.pos.map_or(0, |p| p + 1);
        let next = (0..n).map(|k| (start + k) % n).find(|&i| !list[i].1)?;
        if current_ok && self.pos == Some(next) {
            // The only entry left: start its dwell again.
            self.since = now;
            self.last = None;
            return None;
        }
        (self.pos, self.since, self.locked, self.last) = (Some(next), now, false, None);
        Some((next, list[next].0))
    }
}

/// Where a level counts as a signal: a margin above each channel's own noise floor, which follows
/// the noise, or one level the user dragged it to, which stays there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Threshold {
    Follow { above_db: f32 },
    Fixed { db: f32 },
}

/// How fast a channel's floor creeps up toward a higher noise, dB per second.
const FLOOR_RISE_DB_S: f32 = 0.5;

/// One channel's noise floor, learned only while the scanner is on it: it drops to any lower
/// level at once and creeps up slowly, so it follows a changing noise without climbing onto a
/// signal. On the first visit it only learns, so a channel noisy from the start sets its own high
/// floor instead of stopping the scan.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelNoise {
    pub floor_db: Option<f32>,
    armed: bool,
}

impl ChannelNoise {
    /// The scanner has just tuned to this channel.
    pub fn arrive(&mut self) {
        self.armed = self.floor_db.is_some();
    }

    /// One level reading `dt_s` after the last: true when it is a signal.
    pub fn reading(&mut self, db: f32, dt_s: f32, threshold: Threshold) -> bool {
        let signal = match threshold {
            Threshold::Follow { above_db } => self.armed && self.floor_db.is_some_and(|f| db > f + above_db),
            Threshold::Fixed { db: limit } => db > limit,
        };
        if !signal {
            self.floor_db = Some(match self.floor_db {
                Some(f) if db >= f => (f + FLOOR_RISE_DB_S * dt_s).min(db),
                _ => db,
            });
        }
        signal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dwells_stays_on_calls_hangs_and_skips_lockouts() {
        let list = [(1.0, false), (2.0, true), (3.0, false)];
        let mut s = Scanner::new(2.0, 3.0);
        assert_eq!(s.tick(0.0, &list), Some((0, 1.0)));
        assert_eq!(s.tick(1.9, &list), None, "dwelling");
        // Quiet: on to the next entry that is not locked out.
        assert_eq!(s.tick(2.0, &list), Some((2, 3.0)));
        // A call starts on 3.0 and lasts well past the dwell time.
        s.heard(2.5, true);
        assert_eq!(s.tick(10.0, &list), None, "call going on");
        s.heard(10.0, false);
        assert_eq!(s.tick(12.9, &list), None, "hang time");
        assert_eq!(s.tick(13.0, &list), Some((0, 1.0)), "wraps around");
        // A one-off message holds for the hang time only.
        s.heard(13.5, false);
        assert_eq!(s.tick(16.4, &list), None);
        assert_eq!(s.tick(16.5, &list), Some((2, 3.0)));
        // Locking out the current entry moves on at once.
        let out = [(1.0, false), (2.0, true), (3.0, true)];
        s.heard(16.6, true);
        assert_eq!(s.tick(16.7, &out), Some((0, 1.0)));
        // One entry left: it stays tuned.
        assert_eq!(s.tick(30.0, &out), None);
        assert_eq!(s.current(), Some(0));
        // Everything locked out: nothing to do.
        assert_eq!(Scanner::new(1.0, 1.0).tick(0.0, &[(1.0, true)]), None);
    }

    #[test]
    fn each_channel_learns_its_own_noise() {
        let follow = Threshold::Follow { above_db: 10.0 };
        let (mut quiet, mut noisy) = (ChannelNoise::default(), ChannelNoise::default());
        // First visit: only learning, even on a channel that is loud from the start.
        quiet.arrive();
        assert!(!quiet.reading(-100.0, 0.1, follow));
        noisy.arrive();
        assert!(!noisy.reading(-70.0, 0.1, follow), "noisy from the start does not stop");
        // Next visit: a signal 20 dB over the quiet channel's own floor stops there ...
        quiet.arrive();
        assert!(quiet.reading(-80.0, 0.1, follow));
        assert_eq!(quiet.floor_db, Some(-100.0), "the floor does not climb onto a signal");
        // ... while the noisy channel's own, higher floor keeps the same level from stopping.
        noisy.arrive();
        assert!(!noisy.reading(-72.0, 0.1, follow));
        assert!(noisy.reading(-55.0, 0.1, follow));
        // The floor creeps up with a rising noise and drops at once to a lower one.
        assert!(!quiet.reading(-95.0, 2.0, follow));
        assert_eq!(quiet.floor_db, Some(-99.0));
        assert!(!quiet.reading(-105.0, 0.1, follow));
        assert_eq!(quiet.floor_db, Some(-105.0));
        // A fixed threshold stays where it was dragged, whatever the floor.
        let fixed = Threshold::Fixed { db: -90.0 };
        let mut fresh = ChannelNoise::default();
        fresh.arrive();
        assert!(fresh.reading(-85.0, 0.1, fixed));
        assert!(!quiet.reading(-92.0, 0.1, fixed));
    }
}
