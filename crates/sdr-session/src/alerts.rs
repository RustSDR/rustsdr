//! Alerts for the attack watches (Bluetooth popup spam and floods, later Wi-Fi): five levels, a
//! cooldown per alert and level so a running attack is not a flood of notices, a higher level
//! breaking through the cooldown, and acknowledging that marks alerts read without deleting them.
//! Levels and cooldowns follow Air Watch (MIT, `docs/DETECTIONS.md`): info 300 s, low 120 s,
//! medium 60 s, high 30 s, critical 15 s.

/// How serious an alert is, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Level {
    /// Seconds before the same alert at this level may be raised again.
    pub fn cooldown_s(self) -> f64 {
        match self {
            Level::Info => 300.0,
            Level::Low => 120.0,
            Level::Medium => 60.0,
            Level::High => 30.0,
            Level::Critical => 15.0,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
            Level::Critical => "critical",
        }
    }
}

/// One alert raised.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    /// What fired, and on what (`ble_apple_spam apple_airdrop`): the cooldown is kept per key.
    pub key: String,
    pub level: Level,
    pub text: String,
    /// When it was raised, in the caller's clock (seconds).
    pub at: f64,
    pub acked: bool,
}

/// The alerts raised so far, newest last, and the cooldown state.
#[derive(Default)]
pub struct Alerts {
    pub list: Vec<Alert>,
    /// Per key: the last raised level and time.
    last: std::collections::HashMap<String, (Level, f64)>,
}

/// Alerts kept in memory; the oldest go first.
const KEEP: usize = 500;

impl Alerts {
    /// Raises `text` under `key` at `level` unless the same key was raised within the cooldown of
    /// its last level at that level or higher. True when it was raised (send it on then).
    pub fn raise(&mut self, key: &str, level: Level, text: String, now: f64) -> bool {
        if let Some(&(was, t)) = self.last.get(key)
            && level <= was
            && now - t < was.cooldown_s()
        {
            return false;
        }
        self.last.insert(key.to_string(), (level, now));
        self.list.push(Alert { key: key.to_string(), level, text, at: now, acked: false });
        if self.list.len() > KEEP {
            self.list.drain(..self.list.len() - KEEP);
        }
        true
    }

    /// Marks every alert read; they stay listed.
    pub fn ack_all(&mut self) {
        self.list.iter_mut().for_each(|a| a.acked = true);
    }

    /// Unread alerts of medium level or above (info and low do not count as an attack).
    pub fn unacked(&self) -> usize {
        self.list.iter().filter(|a| !a.acked && a.level >= Level::Medium).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_per_key_and_level() {
        let mut a = Alerts::default();
        assert!(a.raise("spam apple", Level::Medium, "burst".into(), 0.0));
        // Same key and level inside 60 s: held back; another key is not.
        assert!(!a.raise("spam apple", Level::Medium, "again".into(), 59.0));
        assert!(a.raise("spam samsung", Level::Medium, "other".into(), 10.0));
        // A lower level inside the cooldown is held back too.
        assert!(!a.raise("spam apple", Level::Low, "lower".into(), 20.0));
        // After the cooldown it comes again.
        assert!(a.raise("spam apple", Level::Medium, "later".into(), 60.0));
        // A higher level breaks through at once, and then its own (shorter) cooldown runs.
        assert!(a.raise("spam apple", Level::High, "worse".into(), 61.0));
        assert!(!a.raise("spam apple", Level::High, "worse".into(), 90.0));
        assert!(!a.raise("spam apple", Level::Medium, "back down".into(), 90.0));
        assert!(a.raise("spam apple", Level::High, "still".into(), 91.0));
        assert!(a.raise("spam apple", Level::Critical, "worst".into(), 92.0));
        assert!(a.raise("spam apple", Level::Critical, "worst".into(), 107.0));
        assert_eq!(Level::Info.cooldown_s(), 300.0);
        assert_eq!(a.list.len(), 7);
    }

    #[test]
    fn acknowledge_keeps_alerts() {
        let mut a = Alerts::default();
        a.raise("x", Level::Info, "note".into(), 0.0);
        a.raise("y", Level::High, "attack".into(), 0.0);
        a.raise("z", Level::Medium, "check".into(), 0.0);
        assert_eq!(a.unacked(), 2, "info does not count");
        a.ack_all();
        assert_eq!((a.unacked(), a.list.len()), (0, 3));
        assert!(a.list.iter().all(|x| x.acked));
        a.raise("y", Level::Critical, "worse".into(), 1.0);
        assert_eq!(a.unacked(), 1);
    }
}
