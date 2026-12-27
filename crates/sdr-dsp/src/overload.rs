//! Marks a decode run "overloaded" when the input clipped often enough to stripe pictures and
//! lose frames: a second "clips" when more than 0.2 % of its samples sat at the limit, and a run
//! is overloaded when a tenth or more of its seconds clipped.

/// A second clips when its clipped-sample share passes this (0.2 %).
const CLIP_SHARE: f32 = 0.002;

/// From the per-second clipped-sample shares of a run: whether it overloaded, and the peak share.
/// Overloaded means 10 % or more of the seconds clipped (integer-exact, so the boundary is right).
pub fn overloaded(per_second: &[f32]) -> (bool, f32) {
    let peak = per_second.iter().copied().fold(0.0, f32::max);
    let clipping = per_second.iter().filter(|&&s| s > CLIP_SHARE).count();
    let over = !per_second.is_empty() && clipping * 10 >= per_second.len();
    (over, peak)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_and_peak() {
        // Empty: never overloaded, no peak.
        assert_eq!(overloaded(&[]), (false, 0.0));

        // One second just under vs just over the 0.2 % limit: neither is 10 % of a longer run,
        // but the peak is reported either way.
        assert_eq!(overloaded(&[0.0019]).0, false);
        assert_eq!(overloaded(&[0.0019]).1, 0.0019);
        assert_eq!(overloaded(&[0.0021]).0, true); // 1 of 1 clips
        assert_eq!(overloaded(&[0.0021]).1, 0.0021);

        // Exactly 0.2 % does not clip (strictly greater).
        assert_eq!(overloaded(&[CLIP_SHARE]), (false, CLIP_SHARE));

        // 9 of 100 seconds clipping is under the tenth; 10 of 100 reaches it.
        let mut nine = vec![0.0f32; 100];
        nine[..9].fill(0.5);
        assert_eq!(overloaded(&nine), (false, 0.5));
        let mut ten = vec![0.0f32; 100];
        ten[..10].fill(0.5);
        assert_eq!(overloaded(&ten), (true, 0.5));
    }
}
