//! Pure register calculations for the FCI FC2580 tuner, from docs/specs/rtlsdr.md §12.
//! The PLL maths runs in Hz rather than the spec's kHz: identical registers for whole-kHz
//! frequencies (the §12.11 vectors), but ~1 Hz resolution and a usable ppm correction.

/// §12.3: the tuner's own crystal.
pub const XTAL: f64 = 16_384_000.0;

/// §12.4 init writes, in order; then channel filter mode 8.
pub const INIT: [(u8, u8); 16] = [
    (0x00, 0x00),
    (0x12, 0x86),
    (0x14, 0x5C),
    (0x16, 0x3C),
    (0x1F, 0xD2),
    (0x09, 0xD7),
    (0x0B, 0xD5),
    (0x0C, 0x32),
    (0x0E, 0x43),
    (0x21, 0x0A),
    (0x22, 0x82),
    // Spec open question 16: the vendor's "internal AGC" (0x45 10, 0x4C 00), not the reference's
    // voltage mode (20/02), which on a real 1d19:1102 left the tuner ~39 dB quieter than the ADC floor.
    (0x45, 0x10),
    (0x4C, 0x00),
    (0x3F, 0x88),
    (0x02, 0x0E),
    (0x58, 0x14),
];

/// §12.5: T0x36, T0x37, T0x39 for filter mode 1, 6, 7 or 8 at crystal `xtal` (Hz).
pub fn filter(mode: u8, xtal: f64) -> [(u8, u8); 3] {
    let (r36, c, r39) = match mode {
        1 => (0x1C, 4151, 0x00),
        6 => (0x18, 4400, 0x00),
        7 => (0x18, 3910, 0x80),
        _ => (0x18, 3300, 0x80),
    };
    let xk = (xtal as u64 + 500) / 1000;
    [(0x36, r36), (0x37, (c * xk / 1_000_000) as u8), (0x39, r39)]
}

const VHF: [(u8, u8); 19] = [
    (0x27, 0x77),
    (0x28, 0x33),
    (0x29, 0x40),
    (0x30, 0x09),
    (0x50, 0x8C),
    (0x53, 0x50),
    (0x5F, 0x0F),
    (0x61, 0x07),
    (0x62, 0x00),
    (0x63, 0x15),
    (0x67, 0x03),
    (0x68, 0x05),
    (0x69, 0x10),
    (0x6A, 0x12),
    (0x6B, 0x08),
    (0x6C, 0x0A),
    (0x6D, 0x78),
    (0x6E, 0x32),
    (0x6F, 0x54),
];

const UHF_REGS: [u8; 20] = [
    0x25, 0x27, 0x28, 0x29, 0x30, 0x50, 0x53, 0x5F, 0x61, 0x62, 0x67, 0x68, 0x69, 0x6A, 0x63, 0x6B,
    0x6C, 0x6D, 0x6E, 0x6F,
];
const UHF_LOW: [u8; 20] = [
    0xF0, 0x77, 0x53, 0x60, 0x09, 0x8C, 0x50, 0x13, 0x07, 0x06, 0x06, 0x08, 0x10, 0x12, 0x15, 0x0B,
    0x0C, 0x78, 0x32, 0x14,
];
const UHF_MID: [u8; 20] = [
    0xF0, 0x77, 0x53, 0x60, 0x09, 0x8C, 0x50, 0x15, 0x03, 0x03, 0x03, 0x05, 0x0C, 0x0E, 0x15, 0x0B,
    0x0C, 0x78, 0x32, 0x14,
];
const UHF_HIGH: [u8; 20] = [
    0xF0, 0x77, 0x53, 0x60, 0x09, 0x8C, 0x50, 0x15, 0x07, 0x06, 0x07, 0x09, 0x10, 0x12, 0x15, 0x0B,
    0x0C, 0x78, 0x32, 0x14,
];

const L_REGS: [u8; 20] = [
    0x2B, 0x2C, 0x2D, 0x30, 0x44, 0x50, 0x53, 0x5F, 0x61, 0x62, 0x63, 0x67, 0x68, 0x69, 0x6A, 0x6B,
    0x6C, 0x6D, 0x6E, 0x6F,
];
const L_VALS: [u8; 20] = [
    0x70, 0x37, 0xE7, 0x09, 0x20, 0x8C, 0x50, 0x0F, 0x0F, 0x00, 0x13, 0x00, 0x02, 0x0C, 0x0E, 0x08,
    0x0A, 0xA0, 0x50, 0x14,
];

/// Everything one tune writes (§12.6), in order: `band`, then channel filter `filter_mode`, then `pll`.
#[derive(Debug, PartialEq)]
pub struct Tune {
    pub band: Vec<(u8, u8)>,
    pub filter_mode: u8,
    pub pll: Vec<(u8, u8)>,
}

/// §12.6 for LO `f` (Hz) with tuner crystal `xtal` (Hz, ppm already applied).
pub fn tune(f: f64, xtal: f64) -> Result<Tune, String> {
    // §12.10 recommendation: no lock indicator, so accept what the formulas give up to 1.85 GHz.
    if !(1e6..=1.85e9).contains(&f) {
        return Err(format!(
            "{:.3} MHz is out of the FC2580's range (1–1850 MHz)",
            f / 1e6
        ));
    }
    let f = f.round() as u64;
    let x = xtal as u64;
    // Step 1: band and VCO multiplier.
    let (m, band_bits, band, filter_mode): (u64, u8, Vec<(u8, u8)>, u8) = if f <= 400_000_000 {
        (12, 0x80, VHF.to_vec(), 7)
    } else if f <= 1_000_000_000 {
        let row = if f < 538_000_000 {
            UHF_LOW
        } else if f < 794_000_000 {
            UHF_MID
        } else {
            UHF_HIGH
        };
        (4, 0x00, UHF_REGS.into_iter().zip(row).collect(), 8)
    } else {
        (2, 0x40, L_REGS.into_iter().zip(L_VALS).collect(), 1)
    };
    let fv = m * f;
    // Step 2: reference divider.
    let (r, r_code) = if fv >= 152 * x {
        (1, 0x00)
    } else if fv >= 76 * x {
        (2, 0x10)
    } else {
        (4, 0x20)
    };
    let fc = x / r;
    // Step 3: integer and 20-bit fraction, rounded half-up.
    let n = fv / (2 * fc);
    if n > 255 {
        return Err(format!(
            "{:.3} MHz is out of the FC2580's range",
            f as f64 / 1e6
        ));
    }
    let fd = fv - 2 * fc * n;
    let (d, h) = (2 * fc / 16, fc / 16);
    let mut k = fd * 65_536 / d;
    if fd * 65_536 - k * d >= h {
        k += 1;
    }
    // Step 4: VCO band bit.
    let r02 = if fv >= 2_600_000_000 { 0x0E } else { 0x06 } | band_bits;
    // Step 6.
    let mut pll = Vec::with_capacity(7);
    if x >= 28_000_000 {
        pll.push((0x4B, 0x22));
    }
    pll.extend([
        (0x02, r02),
        (0x18, r_code | (k >> 16) as u8),
        (0x1A, (k >> 8) as u8),
        (0x1B, k as u8),
        (0x1C, n as u8),
    ]);
    if m == 4 {
        pll.push((0x2D, if f <= 794_000_000 { 0x9F } else { 0x8F }));
    }
    Ok(Tune {
        band,
        filter_mode,
        pll,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pll(f: f64, xtal: f64) -> Vec<u8> {
        tune(f, xtal)
            .unwrap()
            .pll
            .iter()
            .filter(|(r, _)| [0x02, 0x18, 0x1A, 0x1B, 0x1C].contains(r))
            .map(|p| p.1)
            .collect()
    }

    #[test]
    fn spec_12_11_vectors() {
        for (f, want, mode) in [
            (88.0e6, [0x86, 0x2E, 0x80, 0x00, 0x80], 7),
            (100.0e6, [0x86, 0x27, 0xC0, 0x00, 0x92], 7),
            (145.0e6, [0x86, 0x13, 0x38, 0x00, 0x6A], 7),
            (162.025e6, [0x86, 0x1A, 0xBB, 0x00, 0x76], 7),
            (433.92e6, [0x06, 0x1F, 0x00, 0x00, 0x69], 8),
            (600.0e6, [0x06, 0x17, 0xC0, 0x00, 0x92], 8),
            (868.0e6, [0x0E, 0x0F, 0x50, 0x00, 0x69], 8),
            (869.525e6, [0x0E, 0x02, 0x4A, 0x80, 0x6A], 8),
            (1090.0e6, [0x46, 0x10, 0xE8, 0x00, 0x85], 1),
        ] {
            assert_eq!(pll(f, XTAL), want, "{f}");
            assert_eq!(tune(f, XTAL).unwrap().filter_mode, mode, "{f}");
        }
        // UHF extras and the 433.92 MHz "low" row (0x5F 13, 0x63 after 0x6A).
        let t = tune(433.92e6, XTAL).unwrap();
        assert_eq!(t.pll.last(), Some(&(0x2D, 0x9F)));
        assert_eq!(&t.band[7], &(0x5F, 0x13));
        assert_eq!(&t.band[14], &(0x63, 0x15));
        assert_eq!(tune(868e6, XTAL).unwrap().pll.last(), Some(&(0x2D, 0x8F)));
    }

    #[test]
    fn crystal_28_8_and_filter_bytes() {
        let t = tune(100e6, 28_800_000.0).unwrap();
        assert_eq!(t.pll[0], (0x4B, 0x22));
        assert_eq!(pll(100e6, 28_800_000.0), [0x86, 0x25, 0x55, 0x55, 0x53]);
        assert_eq!(filter(7, 28_800_000.0)[1], (0x37, 0x70));
        assert_eq!(filter(1, XTAL), [(0x36, 0x1C), (0x37, 0x44), (0x39, 0x00)]);
        assert_eq!(filter(6, XTAL), [(0x36, 0x18), (0x37, 0x48), (0x39, 0x00)]);
        assert_eq!(filter(8, XTAL), [(0x36, 0x18), (0x37, 0x36), (0x39, 0x80)]);
    }

    #[test]
    fn hz_resolution_and_range() {
        // LO from the registers lands within 1 Hz of an off-grid request.
        let f = 100_000_400.0;
        let p = pll(f, XTAL);
        let (fc2, n, k) = (
            8_192_000.0,
            p[4] as f64,
            (((p[1] & 0x0F) as u32) << 16 | (p[2] as u32) << 8 | p[3] as u32) as f64,
        );
        assert!(((n + k / 1_048_576.0) * fc2 / 12.0 - f).abs() < 1.0);
        assert!(tune(1_900e6, XTAL).is_err());
    }
}
