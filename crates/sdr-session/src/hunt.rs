//! Conversation hunter: a sweep of a wide span finds bursts ([`crate::activity::Tracker`]); a
//! receiver jumps to each new one and stays while its squelch is open, plus a hang time, then the
//! sweep goes on. Signals on air when the hunt starts are constant carriers and never jumped to;
//! nor is one found to keep the squelch open longer than `carrier_s`. Locked-out frequencies are
//! skipped. Pure: the caller sweeps, tunes and reports the squelch.

use crate::activity::Signal;

/// A frequency the hunter jumped to.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub hz: f64,
    pub first_s: f64,
    pub last_s: f64,
    pub times: u32,
    /// Seconds spent listening there.
    pub listened_s: f64,
}

/// A signal on air from one sweep to the next.
struct Run {
    lo: f64,
    hi: f64,
    /// Jumped to already, or on air when the hunt started.
    done: bool,
}

struct Listen {
    hz: f64,
    /// Last report, last time open, and since when open without a break.
    last_s: Option<f64>,
    open_s: f64,
    open_since: Option<f64>,
}

pub struct Hunter {
    /// Seconds to stay after the squelch closes.
    pub hang_s: f64,
    /// Seconds the squelch stays open after which a signal is a constant carrier.
    pub carrier_s: f64,
    /// Frequencies within this many Hz count as the same one (lockouts, hits, carriers).
    pub near_hz: f64,
    /// Locked out by the user (Hz).
    pub lockouts: Vec<f64>,
    /// Found to be constant carriers while listening (Hz).
    pub carriers: Vec<f64>,
    /// Every frequency jumped to, first heard first.
    pub hits: Vec<Hit>,
    runs: Vec<Run>,
    started: bool,
    listening: Option<Listen>,
}

impl Hunter {
    pub fn new(hang_s: f64, carrier_s: f64, near_hz: f64) -> Self {
        Self { hang_s, carrier_s, near_hz, lockouts: Vec::new(), carriers: Vec::new(), hits: Vec::new(), runs: Vec::new(), started: false, listening: None }
    }

    fn near(&self, list: &[f64], hz: f64) -> bool {
        list.iter().any(|l| (l - hz).abs() <= self.near_hz)
    }

    pub fn locked_out(&self, hz: f64) -> bool {
        self.near(&self.lockouts, hz)
    }

    /// Locks `hz` out, or lets it back in; leaves it if listening there.
    pub fn toggle_lockout(&mut self, hz: f64) {
        let near = self.near_hz;
        let before = self.lockouts.len();
        self.lockouts.retain(|l| (l - hz).abs() > near);
        if self.lockouts.len() == before {
            self.lockouts.push(hz);
            if self.listening.as_ref().is_some_and(|l| (l.hz - hz).abs() <= near) {
                self.leave();
            }
        }
    }

    /// After each sweep, the tracker's signals going on: the frequency to jump to, if any (the
    /// strongest new burst in the latest sweep). It is listening there from now on.
    pub fn pick(&mut self, active: &[Signal]) -> Option<f64> {
        let t = active.iter().map(|s| s.last_s).reduce(f64::max)?;
        let first = !std::mem::replace(&mut self.started, true);
        // Runs no longer on air end.
        self.runs.retain(|r| active.iter().any(|s| s.lo_hz < r.hi && s.hi_hz > r.lo));
        let mut best: Option<(usize, f32)> = None;
        for s in active.iter().filter(|s| s.last_s == t) {
            let k = match self.runs.iter().position(|r| s.lo_hz < r.hi && s.hi_hz > r.lo) {
                Some(k) => {
                    let r = &mut self.runs[k];
                    (r.lo, r.hi) = (r.lo.min(s.lo_hz), r.hi.max(s.hi_hz));
                    k
                }
                None => {
                    self.runs.push(Run { lo: s.lo_hz, hi: s.hi_hz, done: first });
                    self.runs.len() - 1
                }
            };
            let r = &self.runs[k];
            let hz = s.center_hz();
            let wanted = !r.done && !self.near(&self.lockouts, hz) && !self.near(&self.carriers, hz);
            if wanted && self.listening.is_none() && best.is_none_or(|b| s.peak_db > b.1) {
                best = Some((k, s.peak_db));
            }
        }
        let (k, _) = best?;
        self.runs[k].done = true;
        let hz = (self.runs[k].lo + self.runs[k].hi) / 2.0;
        match self.hits.iter_mut().find(|h| (h.hz - hz).abs() <= self.near_hz) {
            Some(h) => (h.times, h.last_s) = (h.times + 1, t),
            None => self.hits.push(Hit { hz, first_s: t, last_s: t, times: 1, listened_s: 0.0 }),
        }
        self.listening = Some(Listen { hz, last_s: None, open_s: 0.0, open_since: None });
        Some(hz)
    }

    /// A new start: what is on air at the next sweep counts as there from the start.
    pub fn restart(&mut self) {
        (self.started, self.listening) = (false, None);
        self.runs.clear();
    }

    /// Where it is listening.
    pub fn listening(&self) -> Option<f64> {
        self.listening.as_ref().map(|l| l.hz)
    }

    /// While listening (once tuned there): whether the squelch is open at `t_s`. True when it is
    /// time to sweep again: closed for `hang_s`, or open so long it is a constant carrier.
    pub fn listen(&mut self, t_s: f64, open: bool) -> bool {
        let Some(l) = &mut self.listening else { return true };
        let prev = *l.last_s.get_or_insert(t_s);
        if let Some(h) = self.hits.iter_mut().find(|h| (h.hz - l.hz).abs() <= self.near_hz) {
            h.listened_s += t_s - prev;
        }
        if open || l.open_s == 0.0 {
            l.open_s = t_s;
        }
        l.last_s = Some(t_s);
        l.open_since = if open { Some(l.open_since.unwrap_or(t_s)) } else { None };
        if l.open_since.is_some_and(|s| t_s - s >= self.carrier_s) {
            self.carriers.push(l.hz);
            self.leave();
            return true;
        }
        if t_s - l.open_s > self.hang_s {
            self.leave();
            return true;
        }
        false
    }

    /// Stops listening (skipped, locked out or the hunt stopped); true if it was listening.
    pub fn leave(&mut self) -> bool {
        self.listening.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(mhz: f64, db: f32, start_s: f64, last_s: f64) -> Signal {
        Signal { lo_hz: mhz * 1e6 - 5e3, hi_hz: mhz * 1e6 + 5e3, peak_db: db, start_s, last_s, hint: None }
    }

    /// A scripted evening: a carrier on air from the start, bursts that come and go, a lockout,
    /// and a carrier that keys up later and holds the squelch open.
    #[test]
    fn jumps_to_new_bursts_and_stays_while_open() {
        let mut h = Hunter::new(3.0, 20.0, 6.25e3);
        // Sweep 0: the 127.825 carrier was already on: never a target. Sweep 1: nothing new.
        assert_eq!(h.pick(&[sig(127.825, -40.0, 0.0, 0.0)]), None);
        assert_eq!(h.pick(&[sig(127.825, -40.0, 0.0, 1.0)]), None);
        // Sweep 2: two bursts start; the stronger one wins.
        let at2 = [sig(127.825, -40.0, 0.0, 2.0), sig(118.105, -60.0, 2.0, 2.0), sig(119.905, -50.0, 2.0, 2.0)];
        assert_eq!(h.pick(&at2), Some(119.905e6));
        assert_eq!(h.listening(), Some(119.905e6));
        // Listening: open 3–6 s, then closed; it stays 3 s more (the hang) and only then leaves.
        for (t, open, done) in [(3.0, true, false), (6.0, true, false), (7.0, false, false), (9.0, false, false), (9.5, false, true)] {
            assert_eq!(h.listen(t, open), done, "at {t}");
        }
        assert_eq!(h.listening(), None);
        // Sweeping again: 118.105 is still on air and was never heard: now it is the target.
        // 119.905 is over; the carrier still is not a target.
        assert_eq!(h.pick(&[sig(127.825, -40.0, 10.0, 10.0), sig(118.105, -60.0, 10.0, 10.0)]), Some(118.105e6));
        // Closed from the start: it leaves after the hang.
        assert!(!h.listen(11.0, false));
        assert!(h.listen(14.5, false));
        // 119.905 comes back (a reply): a new burst, jumped to again. Then locked out while there.
        assert_eq!(h.pick(&[sig(127.825, -40.0, 15.0, 15.0), sig(119.905, -55.0, 15.0, 15.0)]), Some(119.905e6));
        h.toggle_lockout(119.905e6);
        assert_eq!(h.listening(), None, "a lockout leaves");
        assert_eq!(h.pick(&[sig(127.825, -40.0, 15.0, 16.0)]), None);
        assert_eq!(h.pick(&[sig(127.825, -40.0, 15.0, 17.0), sig(119.905, -55.0, 17.0, 17.0)]), None, "locked out");
        // A new carrier keys up: jumped to, but it holds the squelch open 20 s, so it is marked and left.
        assert_eq!(h.pick(&[sig(127.825, -40.0, 15.0, 18.0), sig(121.5, -45.0, 18.0, 18.0)]), Some(121.5e6));
        assert!(!h.listen(19.0, true));
        assert!(!h.listen(38.0, true));
        assert!(h.listen(39.0, true));
        assert_eq!(h.carriers, [121.5e6]);
        assert_eq!(h.pick(&[sig(121.5, -45.0, 40.0, 40.0)]), None, "a known carrier");
        let heard: Vec<(f64, u32)> = h.hits.iter().map(|x| (x.hz, x.times)).collect();
        assert_eq!(heard, [(119.905e6, 2), (118.105e6, 1), (121.5e6, 1)]);
        assert_eq!(h.hits[0].listened_s, 6.5);
    }

    #[test]
    fn nothing_before_the_first_sweep_and_one_at_a_time() {
        let mut h = Hunter::new(3.0, 20.0, 6.25e3);
        assert_eq!(h.pick(&[]), None);
        assert_eq!(h.pick(&[sig(100.0, -40.0, 0.0, 0.0)]), None);
        assert_eq!(h.pick(&[sig(150.0, -40.0, 1.0, 1.0)]), Some(150e6));
        // While listening, nothing else is a target; a signal still fading (seen in an earlier sweep) never is.
        assert_eq!(h.pick(&[sig(160.0, -30.0, 2.0, 2.0)]), None);
        h.leave();
        assert_eq!(h.pick(&[sig(160.0, -30.0, 2.0, 2.0), sig(170.0, -20.0, 3.0, 3.0)]), Some(170e6));
        // Leaving with nothing to leave: true is only for a real stop.
        assert!(h.leave());
        assert!(!h.leave());
        assert!(h.listen(5.0, true), "not listening: sweep");
    }
}
