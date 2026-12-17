//! Pure register calculations for the Fitipower FC0013 tuner, from docs/specs/rtlsdr.md §13.

/// §13.4: registers 0x01..=0x15 in order.
pub const INIT: [u8; 21] = [
    0x09, 0x16, 0x00, 0x00, 0x17, 0x02, 0x2A, 0xFF, 0x6E, 0xB8, 0x82, 0xFE, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x50, 0x01,
];

/// §13.7: advertised gains, tenths of dB.
pub const GAINS: [i32; 23] = [
    -99, -73, -65, -63, -60, -58, -54, 58, 61, 63, 65, 67, 68, 70, 71, 179, 181, 182, 184, 186,
    188, 191, 197,
];

const LNA: [(i32, u8); 24] = [
    (-99, 0x02),
    (-73, 0x03),
    (-65, 0x05),
    (-63, 0x04),
    (-63, 0x00),
    (-60, 0x07),
    (-58, 0x01),
    (-54, 0x06),
    (58, 0x0F),
    (61, 0x0E),
    (63, 0x0D),
    (65, 0x0C),
    (67, 0x0B),
    (68, 0x0A),
    (70, 0x09),
    (71, 0x08),
    (179, 0x17),
    (181, 0x16),
    (182, 0x15),
    (184, 0x14),
    (186, 0x13),
    (188, 0x12),
    (191, 0x11),
    (197, 0x10),
];

/// §13.7: LNA code (T0x14 bits 4:0) for `g` tenths of dB, rounded up to the next table gain.
pub fn lna_code(g: i32) -> u8 {
    LNA.iter().find(|(db, _)| *db >= g).map_or(0x10, |r| r.1)
}

/// §13.5 Step 1: the OR value for T0x1D bits 4:2 (VHF tracking filter).
pub fn tracking(f: u64) -> u8 {
    const UPTO: [(u64, u8); 6] = [
        (177_500_000, 0x1C),
        (184_500_000, 0x18),
        (191_500_000, 0x14),
        (198_500_000, 0x10),
        (205_500_000, 0x0C),
        (219_500_000, 0x08),
    ];
    match UPTO.iter().find(|(hi, _)| f <= *hi) {
        Some((_, v)) => *v,
        None if f < 300_000_000 => 0x04,
        None => 0x1C,
    }
}

/// The PLL part of one tune (§13.5 Steps 3–8).
#[derive(Debug, PartialEq)]
pub struct Pll {
    /// T0x01..=T0x06, written in that order.
    pub regs: [u8; 6],
    pub multiplier: u32,
    pub high_vco: bool,
}

/// §13.5 for LO `f` (Hz) with tuner crystal `xtal` (Hz, ppm already applied).
pub fn pll(f: u64, xtal: u64) -> Result<Pll, String> {
    const ROWS: [(u64, u32, u8, u8); 10] = [
        (37_084_000, 96, 0x82, 0x00),
        (55_625_000, 64, 0x02, 0x02),
        (74_167_000, 48, 0x42, 0x00),
        (111_250_000, 32, 0x82, 0x02),
        (148_334_000, 24, 0x22, 0x00),
        (222_500_000, 16, 0x42, 0x02),
        (296_667_000, 12, 0x12, 0x00),
        (445_000_000, 8, 0x22, 0x02),
        (593_334_000, 6, 0x0A, 0x00),
        (950_000_000, 4, 0x12, 0x02),
    ];
    let (mut m, mut r05, mut r06) = ROWS
        .iter()
        .find(|r| f < r.0)
        .map_or((2, 0x0A, 0x02), |r| (r.1, r.2, r.3));
    // The ×4 row ends at 950 MHz, but from 948.6 MHz its divider exceeds 263 (spec §13.11 gap,
    // open question 27: a table artefact). Use the ×2 row there, as from 950 MHz.
    if m == 4 && f * 4 >= 263 * (xtal / 2) + xtal / 4 {
        (m, r05, r06) = (2, 0x0A, 0x02);
    }
    let v = f * m as u64;
    let high_vco = v >= 3_060_000_000;
    if high_vco {
        r06 |= 0x08;
    }
    let h = xtal / 2;
    let hk = h / 1000;
    let mut x = v / h;
    let r = v - x * h;
    let rounded_up = r >= h / 2;
    if rounded_up {
        x += 1;
    }
    // Recommended range check on X (also rejects the reference's wrap below ~225 kHz).
    if !(90..=263).contains(&x) {
        return Err(format!(
            "{:.3} MHz is out of the FC0013's range (about 13.4–1897 MHz)",
            f as f64 / 1e6
        ));
    }
    let (mut p, mut a) = (x / 8, x % 8);
    if a < 2 {
        a += 8;
        p -= 1;
    }
    let (r01, r02) = if p > 31 {
        (a + 8 * (p - 31), 31)
    } else {
        (a, p)
    };
    // Step 7 with the spec's recommended rule: the negative fraction exactly when X was rounded up.
    let mut fr = (r / 1000) * 32_768 / hk;
    if rounded_up {
        fr += 32_768;
    }
    Ok(Pll {
        regs: [
            r01 as u8,
            r02 as u8,
            (fr >> 8) as u8,
            fr as u8,
            r05 | 0x07,
            0x80 | 0x20 | r06,
        ],
        multiplier: m,
        high_vco,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: u64 = 28_800_000;

    #[test]
    fn spec_13_12_vectors() {
        for (f, want) in [
            (24_000_000, [0x08, 0x13, 0x00, 0x00, 0x87, 0xA0]),
            (100_000_000, [0x06, 0x1B, 0x1C, 0x71, 0x87, 0xAA]),
            (145_000_000, [0x02, 0x1E, 0xD5, 0x55, 0x27, 0xA8]),
            (162_025_000, [0x04, 0x16, 0x03, 0x8E, 0x47, 0xA2]),
            (433_920_000, [0x09, 0x1D, 0x08, 0x88, 0x27, 0xAA]),
            (868_000_000, [0x09, 0x1D, 0x0E, 0x38, 0x17, 0xAA]),
            (1_090_000_000, [0x07, 0x12, 0x31, 0xC7, 0x0F, 0xA2]),
            (13_425_000, [0x02, 0x0B, 0xC0, 0x00, 0x87, 0xA0]),
        ] {
            assert_eq!(pll(f, X).unwrap().regs, want, "{f}");
        }
        // +50 ppm example.
        assert_eq!(
            pll(100_000_000, 28_801_440).unwrap().regs,
            [0x06, 0x1B, 0x1B, 0x05, 0x87, 0xAA]
        );
        assert_eq!(pll(50_000_000, X).unwrap().multiplier, 64);
    }

    #[test]
    fn range_edges_and_gap() {
        assert!(pll(13_424_999, X).is_err());
        assert!(pll(1_897_199_999, X).is_ok());
        assert!(pll(1_897_200_000, X).is_err());
        // The 948.6–950 MHz gap of the reference's table is covered with the ×2 row.
        let p = pll(949_000_000, X).unwrap();
        assert_eq!((p.multiplier, p.regs[4], p.regs[5]), (2, 0x0F, 0xA2));
        assert!(pll(948_500_000, X).unwrap().multiplier == 4);
        assert!(pll(100_000, X).is_err());
    }

    #[test]
    fn tracking_and_gain() {
        assert_eq!(
            (
                tracking(100_000_000),
                tracking(180_000_000),
                tracking(200_000_000),
                tracking(250_000_000),
                tracking(433_920_000)
            ),
            (0x1C, 0x18, 0x0C, 0x04, 0x1C)
        );
        assert_eq!(
            (
                lna_code(-100),
                lna_code(-64),
                lna_code(0),
                lna_code(100),
                lna_code(197),
                lna_code(500)
            ),
            (0x02, 0x04, 0x0F, 0x17, 0x10, 0x10)
        );
    }
}
