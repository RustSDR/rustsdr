//! Pure register calculations for the RTL2832U and R82xx tuner, implemented from
//! docs/specs/rtlsdr.md (clean-room spec). Section numbers refer to that spec.

pub const XTAL: f64 = 28_800_000.0;

/// §4.1: default decimation FIR taps.
pub const FIR_TAPS: [i16; 16] = [
    -54, -36, -41, -40, -32, -14, 14, 53, 101, 156, 215, 273, 327, 372, 404, 421,
];

/// §4.1: pack 8 eight-bit taps and 8 twelve-bit taps into 20 register bytes.
pub fn fir_bytes(taps: &[i16; 16]) -> Option<[u8; 20]> {
    let mut out = [0u8; 20];
    for (i, &t) in taps[..8].iter().enumerate() {
        out[i] = i8::try_from(t).ok()? as u8;
    }
    for p in 0..4 {
        let (a, b) = (taps[8 + 2 * p], taps[9 + 2 * p]);
        if !(-2048..=2047).contains(&a) || !(-2048..=2047).contains(&b) {
            return None;
        }
        let (a, b) = (a as u16 & 0xFFF, b as u16 & 0xFFF);
        out[8 + 3 * p] = (a >> 4) as u8;
        out[9 + 3 * p] = (((a & 0xF) << 4) | (b >> 8)) as u8;
        out[10 + 3 * p] = (b & 0xFF) as u8;
    }
    Some(out)
}

/// ppm-corrected crystal (§6.1, §7.3b).
pub fn corrected_xtal(xtal: f64, ppm: i32) -> f64 {
    (xtal * (1.0 + ppm as f64 / 1e6)).trunc()
}

/// §6.1: demod IF (DDC) registers p1 0x19..0x1b for `f_if` with corrected crystal `xtal`.
pub fn if_regs(f_if: f64, xtal: f64) -> [u8; 3] {
    let v = -((f_if * (1u64 << 22) as f64 / xtal).trunc() as i64);
    [
        ((v >> 16) & 0x3F) as u8,
        ((v >> 8) & 0xFF) as u8,
        (v & 0xFF) as u8,
    ]
}

/// §7.1: allowed sample rates.
pub fn rate_allowed(rate: f64) -> bool {
    (225_001.0..=300_000.0).contains(&rate) || (900_001.0..=3_200_000.0).contains(&rate)
}

/// §7.2: resampler ratio register value and the actual resulting rate.
pub fn resampler_ratio(rate: f64, xtal: f64) -> (u32, f64) {
    let ratio = ((xtal * (1u64 << 22) as f64 / rate).floor() as u32) & 0x0FFF_FFFC;
    let hw = ratio | ((ratio & 0x0800_0000) << 1);
    (ratio, xtal * (1u64 << 22) as f64 / hw as f64)
}

/// §7.3a: sample-clock correction registers (p1 0x3e, p1 0x3f).
pub fn ppm_regs(ppm: i32) -> (u8, u8) {
    let offs = (-(ppm as f64) * (1u64 << 24) as f64 / 1e6).trunc() as i16;
    (((offs >> 8) & 0x3F) as u8, (offs & 0xFF) as u8)
}

/// §8.2: initial R82xx register table for registers 0x05..=0x1f.
pub const R82XX_INIT: [u8; 27] = [
    0x83, 0x32, 0x75, 0xC0, 0x40, 0xD6, 0x6C, 0xF5, 0x63, 0x75, 0x68, 0x6C, 0x83, 0x80, //
    0x00, 0x0F, 0x00, 0xC0, 0x30, 0x48, 0xCC, 0x60, 0x00, 0x54, 0xAE, 0x4A, 0xC0,
];

/// §8.4: front-end settings by LO MHz: (start MHz, open drain bit, R0x1a mux, R0x1b tracking filter).
const MUX: [(u32, u8, u8, u8); 21] = [
    (0, 0x08, 0x02, 0xDF),
    (50, 0x08, 0x02, 0xBE),
    (55, 0x08, 0x02, 0x8B),
    (60, 0x08, 0x02, 0x7B),
    (65, 0x08, 0x02, 0x69),
    (70, 0x08, 0x02, 0x58),
    (75, 0x00, 0x02, 0x44),
    (80, 0x00, 0x02, 0x44),
    (90, 0x00, 0x02, 0x34),
    (100, 0x00, 0x02, 0x34),
    (110, 0x00, 0x02, 0x24),
    (120, 0x00, 0x02, 0x24),
    (140, 0x00, 0x02, 0x14),
    (180, 0x00, 0x02, 0x13),
    (220, 0x00, 0x02, 0x13),
    (250, 0x00, 0x02, 0x11),
    (280, 0x00, 0x02, 0x00),
    (310, 0x00, 0x41, 0x00),
    (450, 0x00, 0x41, 0x00),
    (588, 0x00, 0x40, 0x00),
    (650, 0x00, 0x40, 0x00),
];

/// §8.4: (open drain, mux, tracking filter) for an LO frequency.
pub fn mux_for(lo_hz: f64) -> (u8, u8, u8) {
    let mhz = (lo_hz / 1e6).trunc() as u32;
    let row = MUX
        .iter()
        .rev()
        .find(|r| r.0 <= mhz)
        .expect("row 0 matches everything");
    (row.1, row.2, row.3)
}

/// Result of the PLL computation (§8.5 steps 1–6), before the VCO fine-tune adjustment of D.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pll {
    pub m: u32,
    pub d: u8,
    pub n: u32,
    pub f: u16,
}

impl Pll {
    /// §8.5 step 6: register 0x14.
    pub fn reg14(&self) -> u8 {
        let ni = (self.n - 13) / 4;
        let si = self.n - 4 * ni - 13;
        (ni + (si << 6)) as u8
    }
}

/// §8.5: divider and fractional-N values. `p` = 2 for R820T, 1 for R828D / Blog V4L.
pub fn pll(lo_hz: f64, xr: f64, p: u32) -> Result<Pll, String> {
    let f_khz = ((lo_hz as u64) + 500) / 1000;
    let (m, d) = [2u32, 4, 8, 16, 32, 64]
        .iter()
        .zip(0u8..)
        .find(|(m, _)| (1_770_000..3_540_000).contains(&(f_khz * **m as u64)))
        .map(|(m, d)| (*m, d))
        .ok_or_else(|| {
            // The VCO spans 1.77–3.54 GHz and the divider is 2..64, so the LO spans 27.66–1770 MHz.
            let side = if f_khz * 2 >= 3_540_000 { "above" } else { "below" };
            format!(
                "{:.3} MHz is {side} the tuner's range (LO 27.66–1770 MHz)",
                lo_hz / 1e6
            )
        })?;
    let f_vco = lo_hz as u64 * m as u64;
    let xr = xr as u64;
    let w = (xr + 65536 * f_vco) / (2 * xr);
    let (n, f) = ((w / 65536) as u32, (w % 65536) as u16);
    if n > 128 / p - 1 || n < 13 {
        return Err(format!("no valid PLL values for {:.3} MHz", lo_hz / 1e6));
    }
    Ok(Pll { m, d, n, f })
}

pub const LPF_BW: [u32; 10] = [
    1_700_000, 1_600_000, 1_550_000, 1_450_000, 1_200_000, 900_000, 700_000, 550_000, 450_000,
    350_000,
];

/// §8.8: (R0x0a bit 4, R0x0b value, new IF Hz) for a bandwidth.
pub fn bandwidth(b: u32) -> (u8, u8, u32) {
    match b {
        b if b > 7_000_000 => (0x10, 0x0B, 4_570_000),
        b if b > 6_000_000 => (0x10, 0x2A, 4_570_000),
        b if b > 2_430_000 => (0x10, 0x6B, 3_570_000),
        mut b => {
            let (mut reg, mut f_if, mut used) = (0x80u8, 2_300_000u32, 0u32);
            if b > 2_050_000 {
                b -= 380_000;
                f_if += 380_000;
                used += 380_000;
            } else {
                reg |= 0x20;
            }
            if b > 1_700_000 {
                b -= 350_000;
                f_if += 350_000;
                used += 350_000;
            } else {
                reg |= 0x40;
            }
            let i = LPF_BW.iter().position(|&lpf| b > lpf).unwrap_or(10);
            let idx = i.saturating_sub(1).min(9);
            reg |= 15 - idx as u8;
            used += LPF_BW[idx];
            (0x00, reg, f_if - used / 2)
        }
    }
}

/// §9.1/9.2: LNA and mixer gain steps (tenths of dB).
const LNA_STEP: [i32; 16] = [0, 9, 13, 40, 38, 13, 31, 22, 26, 31, 26, 14, 19, 5, 35, 13];
const MIX_STEP: [i32; 16] = [0, 5, 10, 10, 19, 9, 10, 25, 17, 10, 8, 16, 13, 6, 3, -8];

/// §9.1: gains the tuner advertises, in tenths of dB.
pub const GAINS: [i32; 29] = [
    0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229, 254, 280, 297, 328, 338, 364, 372,
    386, 402, 421, 434, 439, 445, 480, 496,
];

/// §9.3: LNA and mixer indices for gain `g` (tenths of dB).
pub fn gain_indices(g: i32) -> (u8, u8) {
    let (mut lna, mut mix, mut total) = (0usize, 0usize, 0);
    for _ in 0..15 {
        if total >= g {
            break;
        }
        lna += 1;
        total += LNA_STEP[lna];
        if total >= g {
            break;
        }
        mix += 1;
        total += MIX_STEP[mix];
    }
    (lna as u8, mix as u8)
}

/// R82xx I2C reads arrive bit-reversed (§3.4).
pub fn bitrev(b: u8) -> u8 {
    b.reverse_bits()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fir_matches_spec() {
        let want = [
            0xca, 0xdc, 0xd7, 0xd8, 0xe0, 0xf2, 0x0e, 0x35, 0x06, 0x50, 0x9c, 0x0d, 0x71, 0x11,
            0x14, 0x71, 0x74, 0x19, 0x41, 0xa5,
        ];
        assert_eq!(fir_bytes(&FIR_TAPS).unwrap(), want);
    }

    #[test]
    fn if_registers_match_spec() {
        for (f, want) in [
            (0.0, [0, 0, 0]),
            (1_625_000.0, [0x3C, 0x63, 0x8F]),
            (2_300_000.0, [0x3A, 0xE3, 0x8F]),
            (3_570_000.0, [0x38, 0x11, 0x12]),
            (4_570_000.0, [0x35, 0xD8, 0x2E]),
        ] {
            assert_eq!(if_regs(f, XTAL), want, "{f}");
        }
    }

    #[test]
    fn resampler_matches_spec() {
        for (rate, ratio) in [
            (250_000.0, 0x0CCC_CCCC),
            (960_000.0, 0x0780_0000),
            (1_000_000.0, 0x0733_3330),
            (2_048_000.0, 0x0384_0000),
            (2_400_000.0, 0x0300_0000),
            (3_200_000.0, 0x0240_0000),
        ] {
            let (r, real) = resampler_ratio(rate, XTAL);
            assert_eq!(r, ratio, "{rate}");
            assert!((real - rate).abs() < 0.1, "{rate}: {real}");
        }
        assert!(
            rate_allowed(2_048_000.0) && !rate_allowed(500_000.0) && !rate_allowed(3_300_000.0)
        );
    }

    #[test]
    fn ppm_matches_spec() {
        for (ppm, want) in [
            (0, (0x00, 0x00)),
            (1, (0x3F, 0xF0)),
            (-1, (0x00, 0x10)),
            (50, (0x3C, 0xBA)),
            (-50, (0x03, 0x46)),
        ] {
            assert_eq!(ppm_regs(ppm), want, "{ppm}");
        }
    }

    #[test]
    fn pll_matches_worked_examples() {
        // (LO, D, N, F, reg 0x14) from §8.6 and §8.12 A–E.
        for (lo, d, n, f, r14) in [
            (56_000_000.0, 4, 31, 7282, 0x84),
            (103_570_000.0, 4, 57, 35317, 0x0B),
            (437_490_000.0, 2, 60, 49971, 0xCB),
            (101_625_000.0, 4, 56, 30037, 0xCA),
            (435_545_000.0, 2, 60, 32267, 0xCB),
            (1_091_625_000.0, 0, 37, 59221, 0x06),
        ] {
            let p = pll(lo, XTAL, 2).unwrap();
            assert_eq!((p.d, p.n, p.f, p.reg14()), (d, n, f, r14), "{lo}");
        }
        assert!(pll(20e6, XTAL, 2).is_err());
    }

    #[test]
    fn mux_rows() {
        assert_eq!(mux_for(103_570_000.0), (0x00, 0x02, 0x34));
        assert_eq!(mux_for(437_490_000.0), (0x00, 0x41, 0x00));
        assert_eq!(mux_for(1_091_625_000.0), (0x00, 0x40, 0x00));
        assert_eq!(mux_for(60_000_000.0).0, 0x08);
    }

    #[test]
    fn bandwidth_matches_spec() {
        for (b, want) in [
            (250_000, (0, 0xE6, 2_125_000)),
            (1_024_000, (0, 0xEB, 1_700_000)),
            (1_400_000, (0, 0xEC, 1_575_000)),
            (1_800_000, (0, 0xAC, 1_750_000)),
            (2_048_000, (0, 0xAF, 1_625_000)),
            (2_400_000, (0, 0x8F, 1_815_000)),
            (2_560_000, (0x10, 0x6B, 3_570_000)),
            (6_500_000, (0x10, 0x2A, 4_570_000)),
            (8_000_000, (0x10, 0x0B, 4_570_000)),
        ] {
            assert_eq!(bandwidth(b), want, "{b}");
        }
    }

    #[test]
    fn gains_match_spec() {
        assert_eq!(gain_indices(0), (0, 0));
        assert_eq!(gain_indices(200), (6, 6));
        assert_eq!(gain_indices(300), (9, 8));
        // Spec §9.3 (corrected): indices may reach 15.
        assert_eq!(gain_indices(480), (14, 13));
        assert_eq!(gain_indices(496), (15, 14));
        assert_eq!(bitrev(0x96), 0x69);
    }
}
