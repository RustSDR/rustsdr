//! Spreading codes: GPS L1 C/A Gold codes (real IS-GPS-200 taps), the GLONASS L1OF m-sequence
//! (GLONASS ICD) and the Galileo E1-B codes.
//!
//! The C/A generator is the standard two-LFSR Gold-code construction from the signal standard; its
//! first ten chips are checked against the published value in the tests. The Galileo E1-B primary
//! codes are 4092-chip *memory* codes tabulated in the OS SIS ICD, which are not reproduced here:
//! the user downloads them (the `sdr-galileo` adapter) and they arrive in the channel settings.
//! Without them a deterministic stand-in code per PRN keeps the demo's acquisition and tracking
//! working.

/// Which navigation system a PRN belongs to. Kept tiny; only what the views need to distinguish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sys {
    Gps,
    Galileo,
    Glonass,
}

impl Sys {
    pub fn as_str(self) -> &'static str {
        match self {
            Sys::Gps => "GPS",
            Sys::Galileo => "GAL",
            Sys::Glonass => "GLO",
        }
    }
}

/// A spreading code as a `±1` sequence plus the geometry needed to resample it.
pub struct Code {
    pub sys: Sys,
    pub prn: u8,
    /// Chips as `±1` (0 → +1, 1 → −1), length [`Code::len`].
    pub chips: Vec<f32>,
    /// Chip rate, chips per second.
    pub chip_rate: f64,
    /// Whether a BOC(1,1) square subcarrier multiplies the code (Galileo E1).
    pub boc: bool,
}

impl Code {
    pub fn len(&self) -> usize {
        self.chips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chips.is_empty()
    }

    /// One full code period in seconds (the subcarrier does not change this).
    pub fn period_s(&self) -> f64 {
        self.len() as f64 / self.chip_rate
    }

    /// The code chip (`±1`, with its BOC subcarrier if any) at a code phase in chips.
    pub fn at(&self, chip_phase: f64) -> f32 {
        let idx = (chip_phase.floor() as isize).rem_euclid(self.len() as isize) as usize;
        let chip = self.chips[idx];
        if self.boc {
            // BOC(1,1): a square subcarrier at the chip rate, two half-chips per chip.
            let sub = if (chip_phase * 2.0).floor() as i64 & 1 == 0 { 1.0 } else { -1.0 };
            chip * sub
        } else {
            chip
        }
    }

    /// The code resampled to one code period at `fs` samples/s, as `±1` (spec §2).
    pub fn replica(&self, fs: f64) -> Vec<f32> {
        let n = (fs * self.period_s()).round() as usize;
        (0..n).map(|i| self.at(i as f64 / fs * self.chip_rate)).collect()
    }
}

/// Per-PRN G2 phase-selector taps (stage pair), IS-GPS-200 Gold-code assignment. Index = PRN−1.
/// shortcut: transcribed from the standard; the PRN-1 first-ten-chips self-check (tests) guards it,
/// verify the full table against the current IS-GPS-200 revision before trusting an off-air fix.
const G2_TAPS: [(usize, usize); 32] = [
    (2, 6), (3, 7), (4, 8), (5, 9), (1, 9), (2, 10), (1, 8), (2, 9),
    (3, 10), (2, 3), (3, 4), (5, 6), (6, 7), (7, 8), (8, 9), (9, 10),
    (1, 4), (2, 5), (3, 6), (4, 7), (5, 8), (6, 9), (1, 3), (4, 6),
    (5, 7), (6, 8), (7, 9), (8, 10), (1, 6), (2, 7), (3, 8), (4, 9),
];

/// The 1023-chip GPS L1 C/A Gold code for `prn` (1..=32), as `±1`.
pub fn ca_code(prn: u8) -> Code {
    let (s1, s2) = G2_TAPS[prn as usize - 1];
    // Stages 1..=10 held in indices 1..=10 (index 0 unused), preloaded to all ones.
    let mut g1 = [1u8; 11];
    let mut g2 = [1u8; 11];
    let mut chips = Vec::with_capacity(1023);
    for _ in 0..1023 {
        let bit = g1[10] ^ (g2[s1] ^ g2[s2]);
        chips.push(if bit == 0 { 1.0 } else { -1.0 });
        let fb1 = g1[3] ^ g1[10];
        let fb2 = g2[2] ^ g2[3] ^ g2[6] ^ g2[8] ^ g2[9] ^ g2[10];
        for i in (2..=10).rev() {
            g1[i] = g1[i - 1];
            g2[i] = g2[i - 1];
        }
        g1[1] = fb1;
        g2[1] = fb2;
    }
    Code { sys: Sys::Gps, prn, chips, chip_rate: 1_023_000.0, boc: false }
}

/// The 511-chip GLONASS L1OF ranging code, as `±1`, shared by every satellite (FDMA separates
/// them). GLONASS ICD: 9-stage LFSR `1 + x⁵ + x⁹` preloaded to all ones, output from stage 7,
/// 0.511 Mchip/s, so one period is 1 ms; it begins `111111100`.
pub fn glo_code() -> Code {
    let mut r = [1u8; 10]; // stages 1..=9 in indices 1..=9
    let chips = (0..511)
        .map(|_| {
            let out = r[7];
            let fb = r[5] ^ r[9];
            r.copy_within(1..9, 2);
            r[1] = fb;
            if out == 0 { 1.0 } else { -1.0 }
        })
        .collect();
    Code { sys: Sys::Glonass, prn: 0, chips, chip_rate: 511_000.0, boc: false }
}

/// A Galileo E1-B primary code from its ICD hex form (Annex C.2: four chips per digit, first chip
/// in the most significant bit), as `±1` chips; `None` unless it is 4092 chips.
pub fn e1_from_hex(hex: &str) -> Option<Vec<f32>> {
    let mut chips = Vec::with_capacity(4092);
    for c in hex.chars() {
        let v = c.to_digit(16)?;
        chips.extend((0..4).rev().map(|i| if v >> i & 1 == 0 { 1.0 } else { -1.0 }));
    }
    (chips.len() == 4092).then_some(chips)
}

/// A 4092-chip Galileo E1 code for `prn` with the ICD's chips (from [`e1_from_hex`]), BOC(1,1)
/// when resampled.
pub fn e1_code_from(prn: u8, chips: Vec<f32>) -> Code {
    Code { sys: Sys::Galileo, prn, chips, chip_rate: 1_023_000.0, boc: true }
}

/// A 4092-chip stand-in Galileo E1 code for `prn`, as `±1`, BOC(1,1)-modulated when resampled.
/// The ICD's memory codes cannot be shipped (its terms do not allow passing them on); the user
/// downloads them, and without them this deterministic per-PRN sequence keeps the demo working.
/// Real Galileo satellites are only found with the downloaded codes.
pub fn e1_code(prn: u8) -> Code {
    // xorshift64 seeded per PRN gives a reproducible, well-balanced pseudo-random code.
    let mut s = 0x9E37_79B9_7F4A_7C15u64 ^ (prn as u64).wrapping_mul(0x0100_0000_01B3);
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let chips = (0..4092).map(|_| if next() & 1 == 0 { 1.0 } else { -1.0 }).collect();
    e1_code_from(prn, chips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ca_prn1_first_ten_chips() {
        // IS-GPS-200 published start of PRN 1: chip pattern 1100100000 (spec §2 self-check).
        let code = ca_code(1);
        let bits: String = code.chips[..10]
            .iter()
            .map(|&c| if c < 0.0 { '1' } else { '0' })
            .collect();
        assert_eq!(bits, "1100100000");
        assert_eq!(code.len(), 1023);
    }

    #[test]
    fn ca_balance_and_autocorrelation() {
        for prn in [1u8, 5, 19, 32] {
            let c = ca_code(prn);
            // A Gold code of length 1023 has 512 ones and 511 zeros (or vice-versa): sum = ±1.
            let sum: f32 = c.chips.iter().sum();
            assert!(sum.abs() <= 1.0, "prn {prn} not balanced: {sum}");
            // Autocorrelation peaks sharply at zero lag.
            let n = c.len();
            let peak: f32 = c.chips.iter().map(|x| x * x).sum();
            for lag in [1usize, 100, 511] {
                let r: f32 = (0..n).map(|i| c.chips[i] * c.chips[(i + lag) % n]).sum();
                assert!(r.abs() < peak / 10.0, "prn {prn} lag {lag}: {r} vs {peak}");
            }
        }
    }

    #[test]
    fn glo_code_start_and_m_sequence() {
        let c = glo_code();
        let bits: String = c.chips[..9].iter().map(|&x| if x < 0.0 { '1' } else { '0' }).collect();
        assert_eq!(bits, "111111100"); // GLONASS ICD: the code starts with this group
        assert_eq!(c.len(), 511);
        assert!((c.period_s() - 1e-3).abs() < 1e-12);
        // An m-sequence has 256 ones and 255 zeros, and a two-valued autocorrelation (511 / −1).
        assert_eq!(c.chips.iter().sum::<f32>(), -1.0);
        for lag in [1usize, 7, 255] {
            let r: f32 = (0..511).map(|i| c.chips[i] * c.chips[(i + lag) % 511]).sum();
            assert_eq!(r, -1.0, "lag {lag}");
        }
    }

    /// ICD Annex C.2's example: hex E C 4 for chips 1110 1100 01(00), first chip in the MSB.
    #[test]
    fn e1_hex_is_msb_first() {
        let hex = "EC4".repeat(341);
        let chips = e1_from_hex(&hex).expect("4092 chips");
        let bits: Vec<u8> = chips[..12].iter().map(|&c| (c < 0.0) as u8).collect();
        assert_eq!(bits, [1, 1, 1, 0, 1, 1, 0, 0, 0, 1, 0, 0]);
        assert!(e1_from_hex("EC4").is_none());
        assert!(e1_from_hex(&"G".repeat(1023)).is_none());
    }

    #[test]
    fn e1_length_and_distinct() {
        let a = e1_code(1);
        let b = e1_code(2);
        assert_eq!(a.len(), 4092);
        assert!(a.boc);
        let same = a.chips.iter().zip(&b.chips).filter(|(x, y)| x == y).count();
        // Two independent codes agree on about half the chips, never all of them.
        assert!((1500..2600).contains(&same), "codes too similar: {same}");
    }

    #[test]
    fn replica_resamples_to_period() {
        let c = ca_code(3);
        let fs = 2_046_000.0;
        let r = c.replica(fs);
        assert_eq!(r.len(), 2046); // 1 ms at 2.046 MS/s
        assert!(r.iter().all(|&v| v == 1.0 || v == -1.0));
    }
}
