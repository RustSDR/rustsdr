//! The last minute of raw IQ, kept compact (8 bits per I and Q with one scale per block), so a
//! signal seen in the waterfall can be pulled out after it was sent.

use sdr_core::Complex32;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

pub struct Block {
    /// When its last sample was read.
    at: Instant,
    centre_hz: f64,
    rate: f64,
    scale: f32,
    iq: Vec<i8>,
}

impl Block {
    fn start(&self) -> Instant {
        self.at - Duration::from_secs_f64(self.iq.len() as f64 / 2.0 / self.rate)
    }
}

/// Raw IQ of the last `max_secs`, at most `max_bytes`.
pub struct IqHistory {
    blocks: VecDeque<Arc<Block>>,
    bytes: usize,
    max_secs: f64,
    max_bytes: usize,
}

/// A stretch of history from one tuning.
pub struct Slice {
    pub centre_hz: f64,
    pub rate: f64,
    pub iq: Vec<Complex32>,
}

/// Blocks taken out under the lock; turned into samples after it is released.
pub struct Taken(Vec<Arc<Block>>);

impl IqHistory {
    pub fn new(max_secs: f64, max_bytes: usize) -> Self {
        Self { blocks: VecDeque::new(), bytes: 0, max_secs, max_bytes }
    }

    /// How many seconds are kept at `rate` (less than `max_secs` at high sample rates).
    pub fn capacity_secs(&self, rate: f64) -> f64 {
        self.max_secs.min(self.max_bytes as f64 / 2.0 / rate.max(1.0))
    }

    pub fn push(&mut self, centre_hz: f64, rate: f64, block: &[Complex32]) {
        self.push_at(Instant::now(), centre_hz, rate, block);
    }

    fn push_at(&mut self, at: Instant, centre_hz: f64, rate: f64, block: &[Complex32]) {
        if block.is_empty() {
            return;
        }
        let peak = block.iter().map(|z| z.re.abs().max(z.im.abs())).fold(0.0f32, f32::max);
        let scale = if peak > 0.0 { peak / 127.0 } else { 1.0 };
        let iq: Vec<i8> = block.iter().flat_map(|z| [(z.re / scale).round() as i8, (z.im / scale).round() as i8]).collect();
        self.bytes += iq.len();
        self.blocks.push_back(Arc::new(Block { at, centre_hz, rate, scale, iq }));
        let keep = Duration::from_secs_f64(self.max_secs);
        while let Some(f) = self.blocks.front() {
            if self.bytes > self.max_bytes || at.duration_since(f.at) > keep {
                self.bytes -= f.iq.len();
                self.blocks.pop_front();
            } else {
                break;
            }
        }
    }

    /// The blocks heard between `from` and `to`. Cheap: the samples are unpacked by [`Taken::slice`].
    pub fn take(&self, from: Instant, to: Instant) -> Taken {
        Taken(self.blocks.iter().filter(|b| b.at >= from && b.start() <= to).cloned().collect())
    }
}

impl Taken {
    /// The samples, at most `max` of them, from the tuning heard last in the stretch (blocks from
    /// another frequency or rate are left out). None when nothing was kept.
    pub fn slice(self, max: usize) -> Option<Slice> {
        let last = self.0.last()?;
        let (centre_hz, rate) = (last.centre_hz, last.rate);
        let mut iq = Vec::new();
        for b in self.0.iter().filter(|b| b.centre_hz == centre_hz && b.rate == rate) {
            iq.extend(b.iq.as_chunks::<2>().0.iter().map(|[i, q]| Complex32::new(*i as f32 * b.scale, *q as f32 * b.scale)));
            if iq.len() >= max {
                iq.truncate(max);
                break;
            }
        }
        Some(Slice { centre_hz, rate, iq })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(v: f32, n: usize) -> Vec<Complex32> {
        (0..n).map(|i| Complex32::new(v, -v * (i % 3) as f32 / 2.0)).collect()
    }

    #[test]
    fn keeps_the_last_minute_and_slices_by_time() {
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let mut h = IqHistory::new(60.0, usize::MAX);
        // 100 blocks of 10 ms at 1 kS/s, one per 0.7 s (70 s): the first 10 s fall out.
        for i in 0..100 {
            h.push_at(at(i as f64 * 0.7), 1e8, 1000.0, &block(0.001 * (i + 1) as f32, 10));
        }
        assert!(h.blocks.front().unwrap().at >= at(9.0), "kept more than a minute");
        let s = h.take(at(34.9), at(35.75)).slice(usize::MAX).unwrap();
        // Blocks 50 (35.0 s) and 51 (35.7 s).
        assert_eq!((s.centre_hz, s.rate, s.iq.len()), (1e8, 1000.0, 20));
        // 8 bits with a scale per block: well within 1 %.
        assert!((s.iq[0].re - 0.051).abs() < 0.051 * 0.01, "{}", s.iq[0].re);
        assert!((s.iq[12].im - -0.052).abs() < 0.052 * 0.01, "{}", s.iq[12].im);
        assert_eq!(h.take(at(34.9), at(35.75)).slice(5).unwrap().iq.len(), 5);
        assert!(h.take(at(0.0), at(5.0)).slice(usize::MAX).is_none(), "older than kept");
    }

    #[test]
    fn a_byte_budget_and_one_tuning_per_slice() {
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let mut h = IqHistory::new(60.0, 100);
        for i in 0..10 {
            h.push_at(at(i as f64 * 0.01), if i < 8 { 1e8 } else { 2e8 }, 1000.0, &block(1.0, 10));
        }
        assert!(h.bytes <= 100 && h.blocks.len() == 5);
        assert_eq!(h.capacity_secs(1000.0), 0.05);
        // Retuned at block 8: the slice holds only the new tuning.
        let s = h.take(at(0.0), at(1.0)).slice(usize::MAX).unwrap();
        assert_eq!((s.centre_hz, s.iq.len()), (2e8, 20));
    }
}
