//! Per-receiver decode health: how many decodes landed in the last 10 s and how far the signal
//! sits above the noise. Shown on each row of the Receivers list, so a weak or mistuned receiver
//! reads low on both at a glance.

use std::collections::VecDeque;

/// How long a decode counts toward a channel's rate.
const WINDOW_S: f64 = 10.0;

/// Timestamps (seconds, monotonic) of a channel's recent decodes, for a rolling count over the
/// last [`WINDOW_S`]. Pure and testable: feed it events, ask the count at a time.
#[derive(Default)]
pub(crate) struct DecodeRate {
    times: VecDeque<f64>,
}

impl DecodeRate {
    /// A decode happened at `now`; drops anything that has aged past the window.
    pub(crate) fn record(&mut self, now: f64) {
        self.times.push_back(now);
        while self.times.front().is_some_and(|&t| now - t > WINDOW_S) {
            self.times.pop_front();
        }
    }

    /// Decodes within the last [`WINDOW_S`] at `now`. An untouched or long-quiet channel reads zero.
    pub(crate) fn count(&self, now: f64) -> usize {
        self.times.iter().filter(|&&t| now - t <= WINDOW_S).count()
    }
}

/// What to count as a decode: a decoded message, not a meter, status line or audio stream.
pub(crate) fn counts_as_decode(kind: &str) -> bool {
    sdr_dev_node::proto::is_message(kind) && !matches!(kind, "audio" | "mpx" | "rds")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_window_counts_and_ages_out() {
        let mut r = DecodeRate::default();
        assert_eq!(r.count(0.0), 0, "an untouched channel reads zero");
        r.record(100.0);
        r.record(105.0);
        r.record(108.0);
        assert_eq!(r.count(109.0), 3);
        // The decode at 100.0 is more than 10 s before 111.0, so it ages out.
        assert_eq!(r.count(111.0), 2);
        assert_eq!(r.count(120.0), 0, "every decode is older than the window");
    }

    #[test]
    fn only_decoded_messages_count() {
        assert!(counts_as_decode("text") && counts_as_decode("ft8"));
        assert!(!counts_as_decode("level") && !counts_as_decode("audio") && !counts_as_decode("rds"));
    }
}
