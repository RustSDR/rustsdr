//! Scanner for any decoder: visit a list of frequencies in turn, dwell briefly on each, and stay
//! while the decoder reports a lock (a call, a sync), plus a hang time after it ends. Locked-out
//! entries are skipped. Pure: the caller tunes and feeds it the decoder's events.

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
}
