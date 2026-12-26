//! A frame that came without its own time takes the sonde's last time plus the frame difference
//! times its frame period, which is learned from the sonde's own timed frames (so the iMet-1-RS's
//! two frames a second and the Meisei's half-second numbering need no table). Such a frame is
//! marked `extra.time_estimated`.

use crate::{Telemetry, days, stamp};
use std::collections::HashMap;

/// A gap of more frames than this is not bridged.
const MAX_GAP: u32 = 60;
/// Frames between the first and last timed frame before the period is trusted.
const MIN_SPAN: u32 = 10;
const FORGET_S: f64 = 6.0 * 3600.0;

struct Seen {
    first: (u32, i64),
    last: (u32, i64),
    dated: bool,
    at: f64,
}

#[derive(Default)]
pub(crate) struct FrameTime {
    sondes: HashMap<String, Seen>,
}

/// The frame's own time as seconds since the GPS epoch (or of the day, undated).
fn read(t: &Telemetry) -> Option<(i64, bool)> {
    let hms: Vec<i64> = t.extra.get("time_utc")?.as_str()?.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let sod = hms.first()? * 3600 + hms.get(1)? * 60 + hms.get(2)?;
    let date = t.extra.get("date_utc").and_then(|d| d.as_str()).and_then(|d| {
        let ymd: Vec<i64> = d.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        Some(days(*ymd.first()?, *ymd.get(1)?, *ymd.get(2)?) - days(1980, 1, 6))
    });
    Some(date.map_or((sod, false), |d| (d * 86_400 + sod, true)))
}

impl FrameTime {
    pub(crate) fn fill(&mut self, t: &mut Telemetry, now: f64) {
        self.sondes.retain(|_, s| now - s.at < FORGET_S);
        let key = format!("{} {}", t.model, t.serial);
        if let Some((secs, dated)) = read(t) {
            match self.sondes.get_mut(&key) {
                Some(s) if t.frame == s.last.0 => s.at = now,
                // Same flight, counting on: extend the baseline.
                Some(s) if t.frame > s.last.0 && t.frame - s.last.0 <= MAX_GAP && s.dated == dated => (s.last, s.at) = ((t.frame, secs), now),
                _ => _ = self.sondes.insert(key, Seen { first: (t.frame, secs), last: (t.frame, secs), dated, at: now }),
            }
            return;
        }
        let Some(s) = self.sondes.get(&key) else { return };
        let (span, gap) = (s.last.0 - s.first.0, t.frame.wrapping_sub(s.last.0));
        if span < MIN_SPAN || gap == 0 || gap > MAX_GAP {
            return;
        }
        let period = (s.last.1 - s.first.1) as f64 / span as f64;
        if !(0.2..=2.5).contains(&period) {
            return;
        }
        stamp(t, s.last.1 + (gap as f64 * period).round() as i64, s.dated);
        t.extra.insert("time_estimated".into(), true.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(n: u32, time: Option<&str>) -> Telemetry {
        let mut t = Telemetry { model: "RS41".into(), serial: "S1".into(), frame: n, ..Default::default() };
        if let Some(x) = time {
            t.extra.insert("time_utc".into(), x.into());
            t.extra.insert("date_utc".into(), "2024-01-01".into());
        }
        t
    }

    #[test]
    fn fills_from_the_learned_period() {
        let mut ft = FrameTime::default();
        // Two frames a second (an iMet-1-RS): frames 100..=120 over 10 s.
        for n in (100..=120).step_by(2) {
            let s = 30 + (n - 100) / 2;
            ft.fill(&mut frame(n, Some(&format!("11:30:{s:02}"))), 1.0);
        }
        let mut t = frame(126, None);
        ft.fill(&mut t, 2.0);
        assert_eq!((&t.extra["time_utc"], &t.extra["date_utc"], &t.extra["time_estimated"]), (&"11:30:43".into(), &"2024-01-01".into(), &true.into()));
        // Too far past the last timed frame, or a sonde never timed: nothing.
        let mut far = frame(500, None);
        ft.fill(&mut far, 3.0);
        assert!(!far.extra.contains_key("time_utc"));
        let mut other = Telemetry { serial: "S2".into(), ..frame(126, None) };
        ft.fill(&mut other, 3.0);
        assert!(other.extra.is_empty());
        // Too short a baseline: nothing yet.
        let mut fresh = FrameTime::default();
        fresh.fill(&mut frame(1, Some("11:30:00")), 1.0);
        fresh.fill(&mut frame(3, Some("11:30:02")), 1.0);
        let mut t = frame(4, None);
        fresh.fill(&mut t, 1.0);
        assert!(!t.extra.contains_key("time_utc"));
    }
}
