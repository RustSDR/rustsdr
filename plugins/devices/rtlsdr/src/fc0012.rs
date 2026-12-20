//! Pure register calculations for the Fitipower FC0012 tuner.
//! Ported from osmocom rtl-sdr `src/tuner_fc0012.c`, `include/tuner_fc0012.h` (GPL-2.0-or-later,
//! © Hans-Frieder Vogt, Steve Markgraf) and the FC0012 hooks and gain list of `src/librtlsdr.c`
//! (GPL-2.0-or-later, © Steve Markgraf, Dimitri Stolnikov).

/// Registers 0x01..=0x15 in order: `fc0012_init`'s table with the 28.8 MHz crystal bit (0x07
/// bit 5) and the dual-master bit (0x0C bit 1) set.
pub const INIT: [u8; 21] = [
    0x05, 0x10, 0x00, 0x00, 0x0F, 0x00, 0x20, 0xFF, 0x6E, 0xB8, 0x82, 0xFE, 0x02, 0x00, 0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x04,
];

/// librtlsdr's gain list, tenths of dB.
pub const GAINS: [i32; 5] = [-99, -40, 71, 179, 192];

/// LNA gain code (register 0x13 bits 4:0) for `g` tenths of dB (`fc0012_set_gain`).
pub fn lna_code(g: i32) -> u8 {
    match g {
        g if g < -40 => 0x02,
        g if g < 71 => 0x00,
        g if g < 179 => 0x08,
        g if g < 192 => 0x17,
        _ => 0x10,
    }
}

/// The PLL part of one tune.
#[derive(Debug, PartialEq)]
pub struct Pll {
    /// Registers 0x01..=0x06, written in that order.
    pub regs: [u8; 6],
    /// The VCO's high range was picked (Fvco ≥ 3.06 GHz).
    pub high_vco: bool,
}

/// `fc0012_set_params` for LO `f` (Hz) and crystal `xtal` (Hz, ppm applied), 6 MHz bandwidth as
/// librtlsdr always asks for.
pub fn pll(f: u64, xtal: u64) -> Result<Pll, String> {
    const ROWS: [(u64, u64, u8, u8); 9] = [
        (37_084_000, 96, 0x82, 0x00),
        (55_625_000, 64, 0x82, 0x02),
        (74_167_000, 48, 0x42, 0x00),
        (111_250_000, 32, 0x42, 0x02),
        (148_334_000, 24, 0x22, 0x00),
        (222_500_000, 16, 0x22, 0x02),
        (296_667_000, 12, 0x12, 0x00),
        (445_000_000, 8, 0x12, 0x02),
        (593_334_000, 6, 0x0A, 0x00),
    ];
    let (multi, r5, mut r6) = ROWS.iter().find(|r| f < r.0).map_or((4, 0x0A, 0x02), |r| (r.1, r.2, r.3));
    let vco = f * multi;
    let high_vco = vco >= 3_060_000_000;
    if high_vco {
        r6 |= 0x08;
    }
    let h = xtal / 2;
    let mut xdiv = (vco / h) as u16;
    if vco - xdiv as u64 * h >= h / 2 {
        xdiv += 1;
    }
    let (mut pm, mut am) = (xdiv / 8, xdiv % 8);
    if am < 2 {
        am += 8;
        pm -= 1;
    }
    let (r1, r2) = if pm > 31 { (am + 8 * (pm - 31), 31) } else { (am, pm) };
    if r1 > 15 || r2 < 0x0B {
        return Err(format!("{:.3} MHz is out of the FC0012's range (about 13.5–948.6 MHz)", f as f64 / 1e6));
    }
    // Fractional part, as the reference computes it: 15 bits of the remainder in kHz, and the
    // upper half moved up by 32768.
    let mut xin = (((vco % h) / 1000) << 15) / (h / 1000);
    if xin >= 16_384 {
        xin += 32_768;
    }
    // Clock out fixed (0x20), 6 MHz bandwidth (0x80), Realtek demod (0x07).
    Ok(Pll { regs: [r1 as u8, r2 as u8, (xin >> 8) as u8, xin as u8, r5 | 0x07, (r6 | 0x20) & 0x3F | 0x80], high_vco })
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: u64 = 28_800_000;

    /// Register writes printed by `fc0012_set_params` itself (the C file compiled with I2C stubs).
    #[test]
    fn pll_matches_the_c_code() {
        for (f, want) in [
            (13_500_000, [0x02, 0x0B, 0x00, 0x00, 0x87, 0xA0]),
            (24_000_000, [0x08, 0x13, 0x00, 0x00, 0x87, 0xA0]),
            (50_000_000, [0x06, 0x1B, 0x1C, 0x71, 0x87, 0xAA]),
            (100_000_000, [0x06, 0x1B, 0x1C, 0x71, 0x47, 0xAA]),
            (145_000_000, [0x02, 0x1E, 0xD5, 0x55, 0x27, 0xA8]),
            (162_025_000, [0x04, 0x16, 0x03, 0x8E, 0x27, 0xA2]),
            (433_920_000, [0x09, 0x1D, 0x08, 0x88, 0x17, 0xAA]),
            (868_000_000, [0x09, 0x1D, 0x0E, 0x38, 0x0F, 0xAA]),
            (948_000_000, [0x0F, 0x1F, 0x2A, 0xAA, 0x0F, 0xAA]),
        ] {
            assert_eq!(pll(f, X).unwrap().regs, want, "{f}");
        }
        assert!(pll(13_400_000, X).is_err());
        assert!(pll(949_000_000, X).is_err());
        assert!(pll(100_000_000, X).unwrap().high_vco);
        assert!(!pll(24_000_000, X).unwrap().high_vco);
    }

    #[test]
    fn gain_codes_match_the_c_code() {
        let got: Vec<u8> = [-99, -41, -40, 70, 71, 178, 179, 191, 192, 300].iter().map(|g| lna_code(*g)).collect();
        assert_eq!(got, [0x02, 0x02, 0x00, 0x00, 0x08, 0x08, 0x17, 0x17, 0x10, 0x10]);
    }
}
