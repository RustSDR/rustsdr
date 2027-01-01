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
//!
//! [`detect`] checks that a beacon is really sending, not just any signal that keys on and off in
//! the slot: its level over the slot is correlated with the expected keying (callsign in Morse at
//! 54 ms a dot and 100 W, a 7-dot gap, the first 1 s dash) over a −0.4 to +1 s offset, and a beacon
//! counts at a correlation of 0.55 only when its callsign fits better than every other beacon's.
//! The four dashes that follow (100, 10, 1 and 0.1 W) then tell which power steps were heard.
//! Ported from Hesperos DX `bin/ncdxf.py` (GPL-3.0).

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

/// One Morse dot of the beacon keying, seconds.
pub const DOT_S: f64 = 0.054;
/// The level track's step and the smoothing window (one dot, Hann), seconds.
pub const HOP_S: f64 = 0.009;
const FRAME_HOPS: usize = 6;
/// The track starts this long before the 10 s slot.
pub const LEAD_S: f64 = 0.6;
/// The offset searched (s, positive = later): the wave's travel time up to 0.14 s, plus sound-card
/// and receiver delay, and a clock a little off.
const DT_MIN: f64 = -0.4;
const DT_MAX: f64 = 1.0;
/// A beacon counts from this correlation (4000 synthetic other signals reached at most 0.51).
pub const SCORE_MIN: f64 = 0.55;
/// A dash counts as heard when its mean level (log over the noise) stands this far over the quiet
/// after the dashes: about double the power, 3 dB.
const STEP_RISE: f64 = 0.4;
/// The power steps of the four dashes, watts.
pub const STEPS_W: [f64; 4] = [100.0, 10.0, 1.0, 0.1];

/// A beacon's keying from the start of its slot: (start s, end s, power step 0..4 = 100 W..0.1 W).
pub fn pattern(call: &str) -> Vec<(f64, f64, usize)> {
    let mut out = Vec::new();
    let mut t = 0.0;
    for (i, c) in call.chars().filter_map(crate::cw::code).enumerate() {
        if i > 0 {
            t += 3.0 * DOT_S;
        }
        for (j, e) in c.chars().enumerate() {
            if j > 0 {
                t += DOT_S;
            }
            let d = if e == '-' { 3.0 } else { 1.0 } * DOT_S;
            out.push((t, t + d, 0));
            t += d;
        }
    }
    t += 7.0 * DOT_S;
    for step in 0..4 {
        out.push((t, t + 1.0, step));
        t += 1.0 + 3.0 * DOT_S;
    }
    out
}

/// The expected level track of the callsign, the gap and the first dash, one value per hop,
/// smoothed as the track is, with mean 0 and length 1.
fn template(call: &str) -> Vec<f64> {
    let on: Vec<(f64, f64)> = pattern(call).into_iter().take_while(|p| p.2 == 0).map(|p| (p.0, p.1)).collect();
    let n = ((on.last().map_or(0.0, |p| p.1) + 0.1) / HOP_S) as usize;
    let keyed: Vec<f64> = (0..n).map(|k| on.iter().any(|&(a, b)| (a..b).contains(&(k as f64 * HOP_S))) as u8 as f64).collect();
    let mut t = smooth(&keyed);
    let mean = t.iter().sum::<f64>() / t.len() as f64;
    t.iter_mut().for_each(|v| *v -= mean);
    let norm = t.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
    t.iter_mut().for_each(|v| *v /= norm);
    t
}

/// A centred one-dot Hann moving average.
fn smooth(x: &[f64]) -> Vec<f64> {
    let w: Vec<f64> = crate::hann(FRAME_HOPS + 2)[1..=FRAME_HOPS].iter().map(|&v| v as f64).collect();
    let sum: f64 = w.iter().sum();
    let half = FRAME_HOPS / 2;
    (0..x.len()).map(|k| w.iter().enumerate().map(|(j, wj)| wj * x.get((k + j).wrapping_sub(half)).copied().unwrap_or(0.0)).sum::<f64>() / sum).collect()
}

/// The best correlation of `tmpl` with `y` over start rows `k0..=k1`, and that row.
fn similar(y: &[f64], tmpl: &[f64], k0: usize, k1: usize) -> Option<(f64, usize)> {
    let l = tmpl.len();
    let k1 = k1.min(y.len().checked_sub(l)?);
    (k0..=k1)
        .map(|k| {
            let seg = &y[k..k + l];
            let num: f64 = seg.iter().zip(tmpl).map(|(a, b)| a * b).sum();
            let (s1, s2) = seg.iter().fold((0.0, 0.0), |(a, b), v| (a + v, b + v * v));
            (num / (s2 - s1 * s1 / l as f64).max(1e-12).sqrt(), k)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
}

/// A beacon found in one slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    pub call: &'static str,
    /// Correlation with its keying, 0..1.
    pub score: f64,
    /// The best other beacon and its correlation.
    pub rival: &'static str,
    pub rival_score: f64,
    /// When its keying started, seconds after the slot start.
    pub dt: f64,
    /// Which of the four dashes (100, 10, 1, 0.1 W) stood over the noise.
    pub steps: [bool; 4],
}

impl Detection {
    /// The weakest power step heard (0 = 100 W … 3 = 0.1 W), counting only an unbroken run from 100 W.
    pub fn weakest(&self) -> Option<usize> {
        self.steps.iter().take_while(|&&s| s).count().checked_sub(1)
    }
}

/// Which beacon, if any, keyed this slot. `power` is the signal's power once per [`HOP_S`], the
/// first value [`LEAD_S`] before the slot starts, covering at least the callsign and first dash
/// (best the whole slot, whose quiet tail sets the noise). A beacon is found at [`SCORE_MIN`] and
/// only when it fits better than every other beacon.
pub fn detect(power: &[f64]) -> Option<Detection> {
    let smoothed = smooth(power);
    // The noise: a low percentile, as the slot ends quiet and the callsign has gaps.
    let mut sorted = smoothed.clone();
    sorted.sort_by(f64::total_cmp);
    let noise = sorted.get(sorted.len() / 5)?.max(1e-30);
    // The log makes fading small: a beacon swinging 10 dB through its callsign keeps its shape.
    let y: Vec<f64> = smoothed.iter().map(|p| (p / noise).ln_1p()).collect();
    let t0 = -LEAD_S;
    let k0 = ((DT_MIN - t0) / HOP_S).ceil().max(0.0) as usize;
    let k1 = ((DT_MAX - t0) / HOP_S) as usize;
    let mut scored: Vec<(f64, usize, &'static str)> = BEACONS.iter().filter_map(|&c| similar(&y, &template(c), k0, k1).map(|(s, k)| (s, k, c))).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (&(score, k, call), &(rival_score, _, rival)) = (scored.first()?, scored.get(1)?);
    if score < SCORE_MIN || score <= rival_score {
        return None;
    }
    let dt = t0 + k as f64 * HOP_S;
    // A stretch's mean level, from `a` to `b` seconds after the slot start, if the track holds it.
    let mean = |a: f64, b: f64| {
        let (i, j) = (((a - t0) / HOP_S).max(0.0) as usize, (((b - t0) / HOP_S) as usize).min(y.len()));
        (j > i + 20).then(|| y[i..j].iter().sum::<f64>() / (j - i) as f64)
    };
    let dashes: Vec<(f64, f64, usize)> = pattern(call).into_iter().filter(|p| p.1 - p.0 > 0.5).collect();
    let end = dashes.last().map_or(0.0, |d| d.1) + dt;
    // The quiet after the last dash, else a low percentile.
    let mut ys = y.clone();
    ys.sort_by(f64::total_cmp);
    let quiet = mean(end + 0.15, (end + 1.5).min(SLOT_SECS as f64 + dt - 0.05)).unwrap_or(ys[ys.len() / 5]);
    let mut steps = [false; 4];
    for (a, b, step) in dashes {
        // The dash's middle, clear of the smoothing at its edges.
        steps[step] = mean(a + dt + 0.1, b + dt - 0.1).is_some_and(|m| m >= quiet + STEP_RISE);
    }
    Some(Detection { call, score, rival, rival_score, dt, steps })
}

/// The band index (0..5) a frequency is on, within 1 kHz of a beacon frequency.
pub fn band_of(hz: f64) -> Option<usize> {
    BANDS_HZ.iter().position(|&b| (b as f64 - hz).abs() <= 1_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slot's power track: the beacon keyed as scheduled, `dt` late, with 100 W at `snr` (power
    /// ratio) over unit noise, exponential noise samples as a detector's power has.
    fn track(call: Option<&str>, snr: f64, dt: f64, seed: u32) -> Vec<f64> {
        let mut x = seed;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f64 / u32::MAX as f64).max(1e-9)
        };
        let p = call.map(pattern).unwrap_or_default();
        (0..((10.0 + LEAD_S) / HOP_S) as usize)
            .map(|k| {
                let t = -LEAD_S + k as f64 * HOP_S - dt;
                let level = p.iter().find(|q| (q.0..q.1).contains(&t)).map_or(0.0, |q| snr / 10f64.powi(q.2 as i32));
                (level + 1.0) * -rnd().ln()
            })
            .collect()
    }

    #[test]
    fn the_keying_follows_the_beacon_timing() {
        let p = pattern("4X6TU");
        // 4 = ....- : the first dot at 0, the dash ending after 4 dots, 4 gaps and 3 dots.
        assert_eq!(p[0], (0.0, DOT_S, 0));
        assert!((p[4].1 - 11.0 * DOT_S).abs() < 1e-9);
        let dashes: Vec<_> = p.iter().filter(|q| q.1 - q.0 > 0.5).collect();
        assert_eq!(dashes.iter().map(|q| q.2).collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert!(dashes[3].1 < SLOT_SECS as f64);
    }

    #[test]
    fn finds_the_beacon_its_offset_and_the_power_steps_heard() {
        // 100 W at 15 dB over the noise: 100 W and 10 W (5 dB) stand out, 1 W (−5 dB) and 0.1 W do not.
        for (i, &call) in BEACONS.iter().enumerate() {
            let dt = [-0.3, 0.0, 0.14, 0.7][i % 4];
            let d = detect(&track(Some(call), 30.0, dt, 7 + i as u32)).unwrap_or_else(|| panic!("{call} not found"));
            assert_eq!(d.call, call);
            assert!(d.score >= SCORE_MIN && d.score > d.rival_score, "{d:?}");
            assert!((d.dt - dt).abs() < 0.03, "{call}: {} vs {dt}", d.dt);
            assert_eq!(d.steps, [true, true, false, false], "{call}");
            assert_eq!(d.weakest(), Some(1));
        }
        // 10 dB stronger, the 1 W dash (5 dB) is heard too.
        let d = detect(&track(Some("OH2B"), 300.0, 0.1, 3)).unwrap();
        assert_eq!((d.call, d.steps), ("OH2B", [true, true, true, false]));
    }

    #[test]
    fn noise_and_other_keying_are_not_a_beacon() {
        for seed in 1..40 {
            assert_eq!(detect(&track(None, 0.0, 0.0, seed)), None, "noise {seed}");
        }
        // Another station's Morse is not a beacon's keying.
        for (i, text) in ["CQ CQ DE DL2XYZ DL2XYZ K", "TEST OZ1ABC TEST", "UR 599 599 BK"].iter().enumerate() {
            let on = crate::cw::keying(text, 22.0, 1.0 / HOP_S);
            let noise = track(None, 0.0, 0.0, 50 + i as u32);
            let p: Vec<f64> = noise.iter().enumerate().map(|(k, n)| n + if on.get(k).copied().unwrap_or(false) { 30.0 } else { 0.0 }).collect();
            assert_eq!(detect(&p), None, "{text}");
        }
        // A carrier steady through the slot is not keying either.
        assert_eq!(detect(&vec![50.0; 1200]), None);
        // Too short a track to hold a callsign.
        assert_eq!(detect(&[1.0; 100]), None);
    }

    #[test]
    fn a_band_is_named_from_its_frequency() {
        assert_eq!(band_of(14_100_300.0), Some(0));
        assert_eq!(band_of(28_199_500.0), Some(4));
        assert_eq!(band_of(14_074_000.0), None);
    }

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
