//! Bit-level look at bursts no protocol decoder accepted: NRZ frames at a fixed bit rate (most
//! 868 MHz FSK sensors, and ASK devices that key data bits rather than pulse widths). Finds the bit
//! clock from the run lengths, Manchester coding, the preamble, and gives the sync word and the
//! payload as hex. Also tells regular pulse trains from noise.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Frame {
    /// Data bits per second (after Manchester decoding, if used).
    pub bitrate: u32,
    pub manchester: bool,
    /// Preamble length in line bits (alternating 1010…).
    pub preamble_bits: usize,
    /// First 16 data bits after the preamble, hex.
    pub sync: String,
    /// Data after the preamble, hex (the last partial byte dropped).
    pub hex: String,
    pub bits: usize,
}

/// Fewest line bits for a frame worth reporting.
const MIN_BITS: usize = 32;
/// Largest mean distance of the run lengths from whole bit counts, in bits.
const MAX_FIT: f64 = 0.12;

/// `pulses_us`: alternating mark/gap widths, first a mark, the last entry the closing gap.
pub fn analyse(pulses_us: &[u32]) -> Option<Frame> {
    let runs = &pulses_us[..pulses_us.len().saturating_sub(1)];
    if runs.len() < 8 {
        return None;
    }
    let unit = bit_unit(runs)?;
    let mut line = Vec::new();
    for (i, &r) in runs.iter().enumerate() {
        let k = (r as f64 / unit).round().max(1.0) as usize;
        line.extend(std::iter::repeat_n(i % 2 == 0, k.min(64)));
    }
    if line.len() < MIN_BITS {
        return None;
    }
    // Preamble: the longest alternating stretch that starts in the first 16 bits.
    let (mut pre_start, mut pre_len) = (0, 0);
    for s in 0..16.min(line.len()) {
        let n = line[s..].windows(2).take_while(|w| w[0] != w[1]).count() + 1;
        if n > pre_len {
            (pre_start, pre_len) = (s, n);
        }
    }
    let pre_len = if pre_len >= 12 { pre_len } else { 0 };
    let body = &line[if pre_len > 0 { pre_start + pre_len } else { 0 }..];
    // Manchester: line bits pair up as 10 / 01 throughout, at one of the two phases. The data is
    // the longest stretch between violations (a short preamble may end in a sync violation).
    let manchester_bits = [0, 1].into_iter().find_map(|phase| {
        let pairs: Vec<&[bool; 2]> = body.get(phase..)?.as_chunks::<2>().0.iter().collect();
        let ok = pairs.iter().filter(|p| p[0] != p[1]).count();
        (pairs.len() >= 16 && ok * 100 >= pairs.len() * 95).then(|| {
            pairs
                .split(|p| p[0] == p[1])
                .max_by_key(|s| s.len())
                .unwrap_or_default()
                .iter()
                .map(|p| p[0])
                .collect::<Vec<bool>>()
        })
    });
    let manchester = manchester_bits.is_some();
    let data = manchester_bits.unwrap_or_else(|| body.to_vec());
    let bytes: Vec<u8> = data
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8))
        .collect();
    if bytes.len() < 2 {
        return None;
    }
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
    Some(Frame {
        bitrate: (1e6 / unit / if manchester { 2.0 } else { 1.0 }).round() as u32,
        manchester,
        preamble_bits: pre_len,
        sync: hex(&bytes[..2]),
        hex: hex(&bytes),
        bits: line.len(),
    })
}

/// The bit period (µs) that makes the run lengths closest to whole bit counts, if one fits.
pub(crate) fn bit_unit(runs: &[u32]) -> Option<f64> {
    let mut sorted: Vec<u32> = runs.to_vec();
    sorted.sort_unstable();
    let short = sorted[sorted.len() / 10].max(1) as f64;
    let fit = |u: f64| {
        runs.iter()
            .map(|&r| (r as f64 / u - (r as f64 / u).round()).abs())
            .sum::<f64>()
            / runs.len() as f64
    };
    // The shortest runs are one bit long (a fraction of a bit would fit any train).
    let best = (0..=100)
        .map(|i| short * (0.75 + i as f64 * 0.005))
        .filter(|&u| u >= 2.0)
        .min_by(|a, b| fit(*a).total_cmp(&fit(*b)))?;
    (fit(best) <= MAX_FIT).then_some(best)
}

/// Pulse trains from real transmitters use a few distinct widths; noise does not. True if the
/// five most common widths (each a ±20 % cluster) cover at least 85 % of marks and gaps.
pub fn regular(pulses_us: &[u32]) -> bool {
    let mut w: Vec<u32> = pulses_us[..pulses_us.len().saturating_sub(1)].to_vec();
    if w.is_empty() {
        return false;
    }
    w.sort_unstable();
    let mut clusters: Vec<usize> = Vec::new();
    let mut start = w[0];
    let mut n = 0;
    for &x in &w {
        if x as f64 > start as f64 * 1.4 {
            clusters.push(n);
            (start, n) = (x, 0);
        }
        n += 1;
    }
    clusters.push(n);
    clusters.sort_unstable_by(|a, b| b.cmp(a));
    clusters.iter().take(5).sum::<usize>() * 100 >= w.len() * 85
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Line bits → pulse widths (µs) at `us` per bit, with the closing gap.
    fn pulses(bits: &[bool], us: f64) -> Vec<u32> {
        let mut p = Vec::new();
        let mut run = 0.0;
        let mut level = true;
        // Pulse trains start with a mark.
        let start = bits.iter().position(|&b| b).unwrap();
        for &b in &bits[start..] {
            if b != level {
                p.push(run as u32);
                (run, level) = (0.0, b);
            }
            run += us;
        }
        p.push(run as u32);
        if p.len() % 2 == 1 {
            p.push(7000);
        } else {
            *p.last_mut().unwrap() = 7000;
        }
        p
    }

    fn bits_of(bytes: &[u8]) -> Vec<bool> {
        bytes
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1))
            .collect()
    }

    #[test]
    fn nrz_frame_at_38k4() {
        let mut line = [true, false].repeat(16);
        line.extend(bits_of(&[0x2D, 0xD4, 0x12, 0x34, 0x56, 0x78, 0x00]));
        let f = analyse(&pulses(&line, 1e6 / 38_400.0)).unwrap();
        assert!((f.bitrate as i32 - 38_400).abs() < 400, "{f:?}");
        assert!(!f.manchester);
        assert_eq!(f.sync, "2DD4");
        // The trailing zero bits merge into the closing gap.
        assert!(f.hex.starts_with("2DD4123456"), "{f:?}");
    }

    #[test]
    fn manchester_frame() {
        let data = bits_of(&[0x96, 0xA5, 0xC3, 0x3C, 0x0F]);
        let mut line = [true, false].repeat(20);
        line.extend([true, true, false, false]); // a sync violation ends the preamble
        line.extend(data.iter().flat_map(|&b| [b, !b]));
        let f = analyse(&pulses(&line, 1e6 / 76_800.0)).unwrap();
        assert!(f.manchester, "{f:?}");
        assert!((f.bitrate as i32 - 38_400).abs() < 600, "{f:?}");
    }

    #[test]
    fn manchester_after_a_short_preamble_and_sync_violation() {
        // A room thermostat on 868.4 MHz: 4 preamble bits, a violation, the data, another violation.
        let data = bits_of(&[0x4F, 0xA4, 0xA6, 0x0A, 0x5C, 0x40, 0x39]);
        let mut line = Vec::new();
        for _ in 0..3 {
            line.extend([true, false].repeat(4));
            line.extend([true, true]);
            line.extend(data.iter().flat_map(|&b| [b, !b]));
            line.extend([false, false]);
        }
        let f = analyse(&pulses(&line, 1e6 / 9_600.0)).unwrap();
        assert!(f.manchester && (f.bitrate as i32 - 4_800).abs() < 100, "{f:?}");
        assert_eq!(f.hex, "4FA4A60A5C4039");
    }

    #[test]
    fn noise_is_not_a_frame() {
        let mut s = 12345u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        };
        let p: Vec<u32> = (0..80).map(|_| 20 + rnd() % 3000).collect();
        assert!(analyse(&p).is_none());
        assert!(!regular(&p));
        // A plain PWM remote is regular.
        let pwm: Vec<u32> = (0..48)
            .flat_map(|i| if i % 3 == 0 { [1050, 350] } else { [350, 1050] })
            .chain([7000])
            .collect();
        assert!(regular(&pwm));
    }
}
