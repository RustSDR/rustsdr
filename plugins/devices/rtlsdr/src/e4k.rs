//! Pure register calculations for the Elonics E4000 tuner.
//! Ported from osmocom rtl-sdr `src/tuner_e4k.c`, `include/tuner_e4k.h` (GPL-2.0-or-later,
//! © Harald Welte, Sylvain Munaut, Hoernchen) and the E4000 hooks and gain list of
//! `src/librtlsdr.c` (GPL-2.0-or-later, © Steve Markgraf, Dimitri Stolnikov).

pub const ADDR: u8 = 0xC8;

pub const MASTER1: u8 = 0x00;
pub const SYNTH1: u8 = 0x07;
pub const SYNTH3: u8 = 0x09;
pub const SYNTH4: u8 = 0x0A;
pub const SYNTH5: u8 = 0x0B;
pub const SYNTH7: u8 = 0x0D;
pub const FILT1: u8 = 0x10;
pub const FILT2: u8 = 0x11;
pub const FILT3: u8 = 0x12;
pub const GAIN1: u8 = 0x14;
pub const GAIN2: u8 = 0x15;
pub const GAIN3: u8 = 0x16;
pub const GAIN4: u8 = 0x17;
pub const AGC1: u8 = 0x1A;
pub const AGC7: u8 = 0x20;
pub const AGC11: u8 = 0x24;
pub const DC5: u8 = 0x2D;
pub const DCTIME1: u8 = 0x70;
pub const DCTIME2: u8 = 0x71;
pub const BIAS: u8 = 0x78;

/// `e4k_init` up to the gain setup, after a dummy read of register 0: reset (clearing the
/// power-on flag), crystal input, clock output off, the "magic" values, LNA AGC thresholds.
pub const INIT: [(u8, u8); 15] = [
    (MASTER1, 0x07),
    (0x05, 0x00),
    (0x06, 0x00),
    (0x7A, 0x96),
    (0x7E, 0x01),
    (0x7F, 0xFE),
    (0x82, 0x00),
    (0x86, 0x50),
    (0x87, 0x20),
    (0x88, 0x01),
    (0x9F, 0x7F),
    (0xA0, 0x07),
    (0x1D, 0x10),
    (0x1E, 0x04),
    (0x1F, 0x1A),
];

/// Then, as (register, mask, value): [`gain_mode`] manual, then automatic; these IF stage gains
/// (6/0/0/0/9/9 dB); [`filters`] at 1.9, 1.0 and 2.15 MHz; [`INIT_END`]: the channel filter on and
/// time-variant DC correction off.
pub const INIT_IF: [(u8, u8, u8); 6] = [
    (GAIN3, 0x01, 0x01),
    (GAIN3, 0x06, 0x00),
    (GAIN3, 0x18, 0x00),
    (GAIN3, 0x60, 0x00),
    (GAIN4, 0x07, 0x02),
    (GAIN4, 0x38, 0x10),
];

pub const INIT_END: [(u8, u8, u8); 4] = [(FILT3, 0x20, 0x00), (DC5, 0x03, 0x00), (DCTIME1, 0x03, 0x00), (DCTIME2, 0x03, 0x00)];

/// librtlsdr's gain list, tenths of dB.
pub const GAINS: [i32; 14] = [-10, 15, 40, 65, 90, 115, 140, 165, 190, 215, 240, 290, 340, 420];

/// Masked writes for automatic (`false`) or manual gain (`e4k_enable_manual_gain`).
pub fn gain_mode(manual: bool) -> Vec<(u8, u8, u8)> {
    if manual {
        vec![(AGC1, 0x0F, 0x00), (AGC7, 0x01, 0x00)]
    } else {
        vec![(AGC1, 0x0F, 0x09), (AGC7, 0x01, 0x01), (AGC11, 0x07, 0x00)]
    }
}

/// Masked writes for `g` tenths of dB, first moved to the nearest listed gain: the mixer at 12 dB
/// above 34 dB (else 4 dB), the rest on the LNA, at most 30 dB (librtlsdr `e4000_set_gain`).
pub fn gain(g: i32) -> [(u8, u8, u8); 2] {
    const LNA: [(i32, u8); 13] =
        [(-50, 0), (-25, 1), (0, 4), (25, 5), (50, 6), (75, 7), (100, 8), (125, 9), (150, 10), (175, 11), (200, 12), (250, 13), (300, 14)];
    let g = *GAINS.iter().min_by_key(|v| (*v - g).abs()).expect("gains");
    let mix = if g > 340 { 12 } else { 4 };
    let lna = (g - mix * 10).min(300);
    let code = LNA.iter().find(|r| r.0 == lna).expect("every listed gain has an LNA step").1;
    [(GAIN1, 0x0F, code), (GAIN2, 0x01, (mix == 12) as u8)]
}

/// Index of the value nearest `f` (the first one on a tie).
fn closest(table: &[u32], f: u32) -> u8 {
    let mut best = 0;
    for (i, v) in table.iter().enumerate() {
        if v.abs_diff(f) < table[best].abs_diff(f) {
            best = i;
        }
    }
    best as u8
}

/// Masked writes setting the mixer, IF RC and IF channel filters to the widths nearest these, Hz.
pub fn filters(mix: u32, rc: u32, chan: u32) -> [(u8, u8, u8); 3] {
    const MIX: [u32; 16] = [27000, 27000, 27000, 27000, 27000, 27000, 27000, 27000, 4600, 4200, 3800, 3400, 3300, 2700, 2300, 1900];
    const RC: [u32; 16] = [21400, 21000, 17600, 14700, 12400, 10600, 9000, 7700, 6400, 5300, 4400, 3400, 2600, 1800, 1200, 1000];
    const CHAN: [u32; 32] = [
        5500, 5300, 5000, 4800, 4600, 4400, 4300, 4100, 3900, 3800, 3700, 3600, 3400, 3300, 3200, 3100, 3000, 2950, 2900, 2800, 2750, 2700, 2600, 2550,
        2500, 2450, 2400, 2300, 2280, 2240, 2200, 2150,
    ];
    let k = |t: &[u32], f: u32| closest(&t.iter().map(|v| v * 1000).collect::<Vec<_>>(), f);
    [(FILT2, 0xF0, k(&MIX, mix) << 4), (FILT2, 0x0F, k(&RC, rc)), (FILT3, 0x1F, k(&CHAN, chan))]
}

/// PLL settings for one tune.
#[derive(Debug, PartialEq)]
pub struct Pll {
    /// SYNTH7: divider R and 3-phase mixing (bit 3).
    pub synth7: u8,
    pub z: u8,
    pub x: u16,
    /// The LO the settings give, Hz.
    pub flo: u64,
}

/// `e4k_compute_pll_params` for LO `flo` with crystal `fosc` (Hz, ppm applied): divider R from the
/// table, then Fvco = flo·R = fosc·(Z + X/65536).
pub fn pll(flo: u64, fosc: u64) -> Result<Pll, String> {
    const ROWS: [(u64, u8, u64); 10] = [
        (72_400_000, 0x0F, 48),
        (81_200_000, 0x0E, 40),
        (108_300_000, 0x0D, 32),
        (162_500_000, 0x0C, 24),
        (216_600_000, 0x0B, 16),
        (325_000_000, 0x0A, 12),
        (350_000_000, 0x09, 8),
        (432_000_000, 0x03, 8),
        (667_000_000, 0x02, 6),
        (1_200_000_000, 0x01, 4),
    ];
    if !(16_000_000..=30_000_000).contains(&fosc) {
        return Err(format!("E4000 crystal {fosc} Hz is outside 16–30 MHz"));
    }
    let (synth7, r) = ROWS.iter().find(|row| flo < row.0).map_or((0x00, 2), |row| (row.1, row.2));
    let fvco = flo * r;
    let z = fvco / fosc;
    let x = (fvco - fosc * z) * 65_536 / fosc;
    // The reference writes Z as a byte without checking it; above 255 the LO would be wrong.
    let z = u8::try_from(z).map_err(|_| format!("{:.3} MHz is out of the E4000's range", flo as f64 / 1e6))?;
    Ok(Pll { synth7, z, x: x as u16, flo: (fosc * z as u64 + fosc * x / 65_536) / r })
}

/// Band (SYNTH1 bits 2:1) and bias (register 0x78) for the LO the PLL gives.
pub fn band(flo: u64) -> (u8, u8) {
    match flo {
        f if f < 140_000_000 => (0, 3),
        f if f < 350_000_000 => (1, 3),
        f if f < 1_135_000_000 => (2, 3),
        _ => (3, 0),
    }
}

/// RF filter (FILT1 bits 3:0): none for VHF, else the centre nearest the LO.
pub fn rf_filter(flo: u64) -> u8 {
    const UHF: [u32; 16] = [360, 380, 405, 425, 450, 475, 505, 540, 575, 615, 670, 720, 760, 840, 890, 970];
    const L: [u32; 16] = [1300, 1320, 1360, 1410, 1445, 1460, 1490, 1530, 1560, 1590, 1640, 1660, 1680, 1700, 1720, 1750];
    let mhz = |t: &[u32]| t.iter().map(|v| v * 1_000_000).collect::<Vec<_>>();
    match band(flo).0 {
        2 => closest(&mhz(&UHF), flo as u32),
        3 => closest(&mhz(&L), flo as u32),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: u64 = 28_800_000;

    /// Values printed by `e4k_compute_pll_params` itself (the C file compiled with I2C stubs).
    #[test]
    fn pll_matches_the_c_code() {
        for (f, synth7, z, x, flo) in [
            (52_000_000, 0x0F, 86, 43690, 51_999_993),
            (72_399_999, 0x0F, 120, 43690, 72_399_993),
            (100_000_000, 0x0D, 111, 7281, 99_999_989),
            (145_000_000, 0x0C, 120, 54613, 144_999_993),
            (330_000_000, 0x09, 91, 43690, 329_999_963),
            (433_920_000, 0x02, 90, 26214, 433_919_970),
            (868_000_000, 0x01, 120, 36408, 867_999_902),
            (1_090_000_000, 0x01, 151, 25486, 1_089_999_975),
            (1_200_000_000, 0x00, 83, 21845, 1_199_999_926),
            (1_575_420_000, 0x00, 109, 26487, 1_575_419_897),
            (2_200_000_000, 0x00, 152, 50972, 2_199_999_902),
        ] {
            assert_eq!(pll(f, X).unwrap(), Pll { synth7, z, x, flo }, "{f}");
        }
        let p = pll(100_000_000, 28_801_440).unwrap(); // +50 ppm
        assert_eq!((p.z, p.x, p.flo), (111, 6917, 99_999_990));
        assert!(pll(100_000_000, 12_000_000).is_err());
        assert!(pll(5_000_000_000, X).is_err());
    }

    #[test]
    fn band_and_rf_filter() {
        assert_eq!((band(100e6 as u64), band(433_919_970), band(1_575_419_897)), ((0, 3), (2, 3), (3, 0)));
        assert_eq!((rf_filter(100_000_000), rf_filter(433_919_970), rf_filter(1_575_419_897)), (0, 3, 9));
    }

    /// The register values the C code leaves for these bandwidths (mixer, RC and channel filters
    /// set to the same width, as librtlsdr's `e4000_set_bw` does).
    #[test]
    fn filters_match_the_c_code() {
        let regs = |bw| {
            let f = filters(bw, bw, bw);
            (f[0].2 | f[1].2, f[2].2)
        };
        assert_eq!(regs(1_024_000), (0xFF, 0x1F));
        assert_eq!(regs(2_048_000), (0xFD, 0x1F));
        assert_eq!(regs(2_400_000), (0xEC, 0x1A));
        assert_eq!(regs(3_200_000), (0xCB, 0x0E));
        assert_eq!(filters(1_900_000, 1_000_000, 2_150_000).map(|f| f.2), [0xF0, 0x0F, 0x1F]);
    }

    #[test]
    fn gains_match_the_c_code() {
        let lna = [0, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 14];
        for (g, code) in GAINS.iter().zip(lna) {
            assert_eq!(gain(*g), [(GAIN1, 0x0F, code), (GAIN2, 0x01, (*g == 420) as u8)], "{g}");
        }
        assert_eq!(gain(400), gain(420));
        assert_eq!(gain(-500), gain(-10));
    }
}
