//! Tells data from speech in an SSB audio passband by the shape of its power spectrum.
//!
//! A data modem fills a flat-topped, steep-edged block of spectrum; speech is a ragged
//! comb of formants that drifts and pauses. Narrow peaks that stand out are tones: one is
//! FSK/MFSK (a picture if it sits in the SSTV/fax band), several at once are multicarrier.
//! The caller supplies a spectrum already in dB (e.g. the one "What is this signal?" shows);
//! this module adds no FFT of its own.
//!
//! shortcut: a single spectrum carries no time, so the "nearly no pauses, no syllable rhythm"
//! half of the rule is not tested here; feed averaged spectra if false speech hits appear.

/// What a block of audio looks like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Ragged, no steady block or tone — voice, or nothing recognisable.
    Speech,
    /// A wide flat-topped block with no separable tones: a data modem.
    Data,
    /// One tone at a time: frequency-shift keying (FSK or MFSK).
    Fsk,
    /// Several tones at once; the carrier spacing in Hz when it is regular.
    Multicarrier { spacing_hz: Option<f32> },
    /// One tone between 1.35 and 2.45 kHz: a picture (SSTV or fax).
    Picture,
}

/// A contiguous run of bins that stands above the noise floor.
struct Segment {
    start: usize,
    end: usize,
    peak_db: f32,
    peak_bin: usize,
}

const SNR_DB: f32 = 6.0; // a block must stand this far over the floor
const MIN_WIDTH_HZ: f64 = 300.0; // and be at least this wide to be data
const FLAT_DB: f32 = 3.0; // "flat top": within this of the block's peak
const FLAT_FRAC: f32 = 0.60; // over this share of the block's width
const EDGE_HZ: f64 = 350.0; // the rise to the top must complete within this
const TONE_MAX_HZ: f64 = 250.0; // a run narrower than this is a tone, not a block
const PIC_LO_HZ: f64 = 1350.0; // a lone tone in this band is a picture
const PIC_HI_HZ: f64 = 2450.0;

/// Classifies one audio block from its power spectrum in dB. `hz_per_bin` is the bin spacing;
/// `bin0_hz` is the frequency of `spectrum_db[0]` (0.0 for a 0..Nyquist baseband spectrum,
/// or -span/2 for one centred on the carrier). Tone/picture frequencies use the distance from
/// the carrier (`|bin0_hz + k·hz_per_bin|`), so both conventions work.
pub fn classify(spectrum_db: &[f32], hz_per_bin: f64, bin0_hz: f64) -> Verdict {
    if spectrum_db.len() < 4 || hz_per_bin <= 0.0 {
        return Verdict::Speech;
    }
    let floor = percentile(spectrum_db, 0.25);
    let segments = segments_above(spectrum_db, floor + SNR_DB);
    let audio_hz = |bin: usize| (bin0_hz + bin as f64 * hz_per_bin).abs();

    // Narrow standout runs are tones; a wide one is a candidate data block.
    let tones: Vec<&Segment> = segments.iter().filter(|s| width_hz(s, hz_per_bin) <= TONE_MAX_HZ).collect();

    if tones.len() >= 2 {
        return Verdict::Multicarrier { spacing_hz: regular_spacing(&tones, hz_per_bin) };
    }
    if tones.len() == 1 {
        let f = audio_hz(tones[0].peak_bin);
        return if (PIC_LO_HZ..=PIC_HI_HZ).contains(&f) { Verdict::Picture } else { Verdict::Fsk };
    }
    // No tones: the widest run is a data block if it is wide, flat-topped and steep-edged.
    if let Some(block) = segments.iter().max_by_key(|s| s.end - s.start)
        && is_data_block(spectrum_db, block, floor, hz_per_bin)
    {
        return Verdict::Data;
    }
    Verdict::Speech
}

/// Runs of consecutive bins at or above `threshold` dB.
fn segments_above(db: &[f32], threshold: f32) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < db.len() {
        if db[i] < threshold {
            i += 1;
            continue;
        }
        let start = i;
        let (mut peak_db, mut peak_bin) = (db[i], i);
        while i < db.len() && db[i] >= threshold {
            if db[i] > peak_db {
                peak_db = db[i];
                peak_bin = i;
            }
            i += 1;
        }
        out.push(Segment { start, end: i - 1, peak_db, peak_bin });
    }
    out
}

fn width_hz(s: &Segment, hz_per_bin: f64) -> f64 {
    (s.end - s.start + 1) as f64 * hz_per_bin
}

/// A wide, flat-topped, steep-edged block standing well over the floor: a data modem.
fn is_data_block(db: &[f32], s: &Segment, floor: f32, hz_per_bin: f64) -> bool {
    if width_hz(s, hz_per_bin) < MIN_WIDTH_HZ || s.peak_db - floor < SNR_DB {
        return false;
    }
    let near_top = s.peak_db - FLAT_DB;
    let flat = (s.start..=s.end).filter(|&k| db[k] >= near_top).count() as f32;
    if flat / ((s.end - s.start + 1) as f32) < FLAT_FRAC {
        return false;
    }
    // From each edge inward, the climb to within FLAT_DB of the top must finish within EDGE_HZ.
    let edge_bins = (EDGE_HZ / hz_per_bin).ceil() as usize;
    let left = (s.start..=s.end).take_while(|&k| db[k] < near_top).count();
    let right = (s.start..=s.end).rev().take_while(|&k| db[k] < near_top).count();
    left <= edge_bins && right <= edge_bins
}

/// The one spacing (two tones) or the median gap when the tones are evenly spaced, else None.
fn regular_spacing(tones: &[&Segment], hz_per_bin: f64) -> Option<f32> {
    let mut centres: Vec<f64> = tones.iter().map(|t| t.peak_bin as f64 * hz_per_bin).collect();
    centres.sort_by(f64::total_cmp);
    let mut gaps: Vec<f64> = centres.windows(2).map(|w| w[1] - w[0]).collect();
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_by(f64::total_cmp);
    let median = gaps[gaps.len() / 2];
    if median <= 0.0 {
        return None;
    }
    // Only report when the gaps agree (within 25 % of the median).
    gaps.iter().all(|g| (g - median).abs() <= 0.25 * median).then_some(median as f32)
}

/// The value at `q` (0..1) through the sorted spectrum: a floor robust to a few loud bins.
fn percentile(db: &[f32], q: f32) -> f32 {
    let mut v = db.to_vec();
    v.sort_by(f32::total_cmp);
    v[((q * (v.len() - 1) as f32).round() as usize).min(v.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a dB spectrum: a floor with blocks `(start_hz, end_hz, level_db)` painted on top.
    fn spectrum(n: usize, hz_per_bin: f64, floor: f32, blocks: &[(f64, f64, f32)]) -> Vec<f32> {
        (0..n)
            .map(|k| {
                let f = k as f64 * hz_per_bin;
                blocks.iter().filter(|(lo, hi, _)| (*lo..=*hi).contains(&f)).map(|&(_, _, db)| db).fold(floor, f32::max)
            })
            .collect()
    }

    #[test]
    fn flat_top_wideband_block_is_data() {
        // A 1500 Hz plateau, 40 dB over the floor, sharp sides: a data modem.
        let s = spectrum(256, 15.625, -60.0, &[(1000.0, 2500.0, -20.0)]);
        assert_eq!(classify(&s, 15.625, 0.0), Verdict::Data);
    }

    #[test]
    fn single_tone_is_fsk() {
        // One narrow tone at 800 Hz (outside the picture band).
        let s = spectrum(256, 15.625, -60.0, &[(780.0, 820.0, -15.0)]);
        assert_eq!(classify(&s, 15.625, 0.0), Verdict::Fsk);
    }

    #[test]
    fn two_tones_are_multicarrier_with_spacing() {
        let s = spectrum(256, 15.625, -60.0, &[(780.0, 820.0, -15.0), (1280.0, 1320.0, -15.0)]);
        match classify(&s, 15.625, 0.0) {
            Verdict::Multicarrier { spacing_hz: Some(sp) } => assert!((sp - 500.0).abs() < 40.0, "spacing {sp}"),
            v => panic!("expected multicarrier with spacing, got {v:?}"),
        }
    }

    #[test]
    fn single_two_khz_tone_is_a_picture() {
        let s = spectrum(256, 15.625, -60.0, &[(1950.0, 2050.0, -15.0)]);
        assert_eq!(classify(&s, 15.625, 0.0), Verdict::Picture);
    }

    #[test]
    fn ragged_spectrum_is_speech() {
        // One broad voiced region (never reaching the floor between formants, so it stays a single
        // run) with peaked, not flat, formants: no flat top, no isolated tone.
        let n = 256;
        let hz = 15.625;
        let hump = |f: f64, c: f64, w: f64, h: f32| {
            let d = (f - c) / w;
            if d.abs() < 1.0 { h * (1.0 - d.abs()) as f32 } else { 0.0 }
        };
        let s: Vec<f32> = (0..n)
            .map(|k| {
                let f = k as f64 * hz;
                if (300.0..=2700.0).contains(&f) {
                    -48.0 + hump(f, 600.0, 300.0, 18.0) + hump(f, 1300.0, 350.0, 15.0) + hump(f, 2100.0, 300.0, 12.0)
                } else {
                    -60.0
                }
            })
            .collect();
        assert_eq!(classify(&s, hz, 0.0), Verdict::Speech);
    }

    #[test]
    fn centred_spectrum_uses_distance_from_carrier() {
        // A single picture tone 2 kHz above the carrier, in a spectrum centred on the carrier.
        let n = 256;
        let hz = 31.25;
        let bin0 = -(n as f64 / 2.0) * hz; // -4000 Hz
        let s: Vec<f32> = (0..n)
            .map(|k| {
                let f = bin0 + k as f64 * hz; // signed offset from the carrier
                if (1950.0..=2050.0).contains(&f) { -15.0 } else { -60.0 }
            })
            .collect();
        assert_eq!(classify(&s, hz, bin0), Verdict::Picture);
    }

    #[test]
    fn empty_or_flat_is_speech() {
        assert_eq!(classify(&[], 15.625, 0.0), Verdict::Speech);
        assert_eq!(classify(&[-60.0; 128], 15.625, 0.0), Verdict::Speech);
    }
}
