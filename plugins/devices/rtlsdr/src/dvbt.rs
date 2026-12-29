//! RTL2832U **hardware DVB-T mode**: the built-in demodulator's register program.
//!
//! An RTL2832U dongle can run its own DVB-T demodulator and stream the resulting MPEG-TS over the
//! bulk endpoint, instead of raw IQ. This is the only way to receive broadcast TV on an RTL stick:
//! the software DVB-T receiver in `sdr-ch-dvbt` needs the full channel bandwidth (~9 MS/s), far
//! above the ~3.2 MS/s an RTL-SDR delivers. The demodulator produces 188-byte transport-stream
//! packets that the `sdr-ch-dvbt` transport-stream engine (`ts.rs`) already parses into a service
//! list, which a player can show.
//!
//! This module is **pure sequence generation**: each function returns the ordered register
//! operations to apply, with no USB or I2C. The driver that executes them over the bulk endpoint,
//! the FC0013 tuner tuning (which needs live register reads, so it lives with the driver), the
//! transport-stream capture and the playback are the caller's, and are **not yet wired or tested on
//! real hardware** — only this register generation is covered by tests.
//!
//! Ported from the Linux kernel (GPL-2.0-or-later, see THIRD_PARTY.md):
//! `drivers/media/dvb-frontends/rtl2832.c` and `rtl2832_priv.h` (the `DVBT_*` bitfield map, the
//! `rtl2832_init` table, `rtl2832_tuner_init_fc0012` for FC0012/FC0013, and `rtl2832_set_frontend`).

/// The RTL2832U ADC / reference clock the USB bridge runs the chip at (rtl28xxu platform data).
pub const CLK_HZ: u64 = 28_800_000;

/// DVB-T channel bandwidth. Terrestrial broadcast uses 7 or 8 MHz; 6 MHz is kept for completeness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bandwidth {
    B6,
    B7,
    B8,
}

impl Bandwidth {
    /// FC0013 register 6 bits [7:6] for this bandwidth (fc0013.c `fc0013_set_params`): 6 MHz `0x80`,
    /// 7 MHz `0x40`, 8 MHz none.
    pub fn fc0013_reg6_bits(self) -> u8 {
        match self {
            Bandwidth::B6 => 0x80,
            Bandwidth::B7 => 0x40,
            Bandwidth::B8 => 0x00,
        }
    }

    /// The demodulator's bandwidth-mode constant (Hz) and its 32-byte coefficient block.
    fn params(self) -> (u64, &'static [u8; 32]) {
        match self {
            Bandwidth::B6 => (48_000_000, &BW6),
            Bandwidth::B7 => (56_000_000, &BW7),
            Bandwidth::B8 => (64_000_000, &BW8),
        }
    }
}

/// One demodulator register operation. The chip addresses registers as `page << 8 | addr`.
#[derive(Clone, Debug, PartialEq)]
pub enum Demod {
    /// A big-endian field of `len` bytes based at (`page`, `addr`), occupying bits
    /// `[lsb, lsb + width)` of that value; the rest are preserved (read-modify-write). A plain byte
    /// write is `len == 1, lsb == 0, width == 8`.
    Field { page: u8, addr: u8, len: u8, lsb: u8, width: u8, val: u32 },
    /// Raw bytes written from (`page`, `addr`) upward.
    Bytes { page: u8, addr: u8, data: Vec<u8> },
}

/// A field from the kernel `DVBT_*` map: `reg = page << 8 | addr`, bits `[msb:lsb]` big-endian. Mirrors
/// `rtl2832_priv.h` so the port can be checked line for line against it.
fn f(reg: u16, msb: u8, lsb: u8, val: u32) -> Demod {
    Demod::Field {
        page: (reg >> 8) as u8,
        addr: (reg & 0xff) as u8,
        len: (msb >> 3) + 1,
        lsb,
        width: msb - lsb + 1,
        val,
    }
}

/// `rtl2832_init`: the demodulator reset and base configuration, in order. The caller applies this,
/// then [`fc0013_demod_agc`], then (per channel) [`set_frontend`].
pub fn demod_init() -> Vec<Demod> {
    vec![
        f(0x101, 2, 2, 0x0),      // SOFT_RST off
        f(0x008, 7, 7, 0x1),      // AD_EN_REG
        f(0x008, 6, 6, 0x1),      // AD_EN_REG1
        f(0x18f, 15, 0, 0x2800),  // RSD_BER_FAIL_VAL
        f(0x195, 7, 0, 0x10),     // MGD_THD0
        f(0x196, 7, 0, 0x20),     // MGD_THD1
        f(0x197, 7, 0, 0x20),     // MGD_THD2
        f(0x198, 7, 0, 0x40),     // MGD_THD3
        f(0x199, 7, 0, 0x22),     // MGD_THD4
        f(0x19a, 7, 0, 0x32),     // MGD_THD5
        f(0x19b, 7, 0, 0x37),     // MGD_THD6
        f(0x19c, 7, 0, 0x39),     // MGD_THD7
        f(0x1a6, 7, 7, 0x0),      // EN_BK_TRK
        f(0x161, 4, 4, 0x0),      // EN_CACQ_NOTCH
        f(0x009, 6, 0, 0x2a),     // AD_AV_REF
        f(0x00a, 2, 0, 0x6),      // REG_PI
        f(0x021, 3, 3, 0x0),      // PIP_ON
        f(0x17d, 3, 0, 0x8),      // CDIV_PH0
        f(0x17d, 7, 4, 0x8),      // CDIV_PH1
        f(0x292, 7, 0, 0x4),      // SCALE1_B92
        f(0x293, 7, 0, 0xb0),     // SCALE1_B93
        f(0x2a7, 7, 0, 0x78),     // SCALE1_BA7
        f(0x2a9, 7, 0, 0x28),     // SCALE1_BA9
        f(0x2aa, 7, 0, 0x59),     // SCALE1_BAA
        f(0x2ab, 7, 0, 0x83),     // SCALE1_BAB
        f(0x2ac, 7, 0, 0xd4),     // SCALE1_BAC
        f(0x2b0, 7, 0, 0x65),     // SCALE1_BB0
        f(0x2b1, 7, 0, 0x43),     // SCALE1_BB1
        f(0x164, 3, 1, 0x1),      // KB_P1
        f(0x164, 6, 4, 0x4),      // KB_P2
        f(0x165, 2, 0, 0x7),      // KB_P3
        f(0x2ad, 9, 4, 0xa),      // K1_CR_STEP12
        f(0x00d, 7, 7, 0x1),      // REG_GPE
        f(0x17c, 4, 4, 0x0),      // SERIAL (parallel TS output)
        f(0x17d, 3, 0, 0x9),      // CDIV_PH0 (final)
        f(0x17d, 7, 4, 0x9),      // CDIV_PH1 (final)
        f(0x006, 7, 7, 0x0),      // MPEG_IO_OPT_2_2
        f(0x007, 7, 6, 0x0),      // MPEG_IO_OPT_1_0
        f(0x16f, 2, 0, 0x4),      // TRK_KS_P2
        f(0x170, 5, 3, 0x7),      // TRK_KS_I2
        f(0x172, 3, 0, 0x6),      // TR_THD_SET2
        f(0x175, 2, 0, 0x5),      // TRK_KC_I2
        f(0x176, 7, 6, 0x1),      // CR_THD_SET2
    ]
}

/// `rtl2832_tuner_init_fc0012`, the demodulator AGC and loop settings for an FC0012/FC0013 tuner.
/// Applied after [`demod_init`].
pub fn fc0013_demod_agc() -> Vec<Demod> {
    vec![
        f(0x112, 7, 0, 0x5a),     // DAGC_TRG_VAL
        f(0x102, 0, 0, 0x0),      // AGC_TARG_VAL_0
        f(0x103, 7, 0, 0x5a),     // AGC_TARG_VAL_8_1
        f(0x1c7, 5, 1, 0x16),     // AAGC_LOOP_GAIN
        f(0x104, 4, 1, 0x6),      // LOOP_GAIN2_3_0
        f(0x105, 7, 7, 0x1),      // LOOP_GAIN2_4
        f(0x1c8, 4, 0, 0x16),     // LOOP_GAIN3
        f(0x106, 5, 0, 0x35),     // VTOP1
        f(0x1c9, 5, 0, 0x21),     // VTOP2
        f(0x1ca, 5, 0, 0x21),     // VTOP3
        f(0x1cb, 7, 0, 0x0),      // KRF1
        f(0x107, 7, 0, 0x40),     // KRF2
        f(0x1cd, 7, 0, 0x10),     // KRF3
        f(0x1ce, 7, 0, 0x10),     // KRF4
        f(0x108, 7, 0, 0x80),     // IF_AGC_MIN
        f(0x109, 7, 0, 0x7f),     // IF_AGC_MAX
        f(0x10a, 7, 0, 0x80),     // RF_AGC_MIN
        f(0x10b, 7, 0, 0x7f),     // RF_AGC_MAX
        f(0x00e, 1, 1, 0x0),      // POLAR_RF_AGC
        f(0x00e, 0, 0, 0x0),      // POLAR_IF_AGC
        f(0x011, 15, 0, 0xe9bf),  // AD7_SETTING
        f(0x1e5, 0, 0, 0x0),      // EN_GI_PGA
        f(0x1d9, 8, 0, 0x0),      // THD_LOCK_UP
        f(0x1db, 8, 0, 0x0),      // THD_LOCK_DW
        f(0x1dd, 7, 0, 0x11),     // THD_UP1
        f(0x1de, 7, 0, 0xef),     // THD_DW1
        f(0x1d8, 3, 0, 0xc),      // INTER_CNT_LEN
        f(0x1e6, 3, 3, 0x0),      // GI_PGA_STATE
        f(0x1d7, 0, 0, 0x1),      // EN_AGC_PGA
        f(0x10c, 6, 6, 0x0),      // IF_AGC_MAN
        f(0x115, 0, 0, 0x0),      // SPEC_INV
    ]
}

/// `rtl2832_set_frontend` for a zero-IF tuner (FC0013): select the bandwidth, program the resampler
/// and carrier-offset ratios from [`CLK_HZ`], and soft-reset. The tuner must already be tuned.
pub fn set_frontend(bw: Bandwidth) -> Vec<Demod> {
    let (bw_mode, coeffs) = bw.params();
    // floor(clk * 7 * 2^22 / bw_mode), 26-bit.
    let rsamp = ((CLK_HZ * 7 * (1 << 22) / bw_mode) & 0x3ff_ffff) as u32;
    // -floor(bw_mode * 2^20 / (clk * 7)), 20-bit two's complement.
    let cfreq_mag = (bw_mode * (1 << 20) / (CLK_HZ * 7)) as u32;
    let cfreq = cfreq_mag.wrapping_neg() & 0xf_ffff;
    vec![
        f(0x1b1, 0, 0, 0x1),                                       // EN_BBIN (zero-IF)
        f(0x119, 21, 0, 0x0),                                      // PSET_IFFREQ = 0
        Demod::Bytes { page: 1, addr: 0x1c, data: coeffs.to_vec() }, // bw coefficients 0x11c..0x13b
        f(0x19f, 27, 2, rsamp),                                    // RSAMP_RATIO
        f(0x19d, 23, 4, cfreq),                                    // CFREQ_OFF_RATIO
        f(0x101, 2, 2, 0x1),                                       // SOFT_RST on
        f(0x101, 2, 2, 0x0),                                       // SOFT_RST off
    ]
}

// Bandwidth coefficient blocks written to 0x11c..0x13b (rtl2832.c `rtl2832_set_frontend`).
#[rustfmt::skip]
const BW6: [u8; 32] = [
    0xf5, 0xff, 0x15, 0x38, 0x5d, 0x6d, 0x52, 0x07, 0xfa, 0x2f, 0x53, 0xf5, 0x3f, 0xca, 0x0b, 0x91,
    0xea, 0x30, 0x63, 0xb2, 0x13, 0xda, 0x0b, 0xc4, 0x18, 0x7e, 0x16, 0x66, 0x08, 0x67, 0x19, 0xe0,
];
#[rustfmt::skip]
const BW7: [u8; 32] = [
    0xe7, 0xcc, 0xb5, 0xba, 0xe8, 0x2f, 0x67, 0x61, 0x00, 0xaf, 0x86, 0xf2, 0xbf, 0x59, 0x04, 0x11,
    0xb6, 0x33, 0xa4, 0x30, 0x15, 0x10, 0x0a, 0x42, 0x18, 0xf8, 0x17, 0xd9, 0x07, 0x22, 0x19, 0x10,
];
#[rustfmt::skip]
const BW8: [u8; 32] = [
    0x09, 0xf6, 0xd2, 0xa7, 0x9a, 0xc9, 0x27, 0x77, 0x06, 0xbf, 0xec, 0xf4, 0x4f, 0x0b, 0xfc, 0x01,
    0x63, 0x35, 0x54, 0xa7, 0x16, 0x66, 0x08, 0xb4, 0x19, 0x6e, 0x19, 0x65, 0x05, 0xc8, 0x19, 0xe0,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_decomposes_like_the_kernel_map() {
        // A 1-bit field inside a byte.
        assert_eq!(f(0x101, 2, 2, 0), Demod::Field { page: 1, addr: 0x01, len: 1, lsb: 2, width: 1, val: 0 });
        // A full byte.
        assert_eq!(f(0x195, 7, 0, 0x10), Demod::Field { page: 1, addr: 0x95, len: 1, lsb: 0, width: 8, val: 0x10 });
        // A 16-bit field spanning two bytes.
        assert_eq!(f(0x18f, 15, 0, 0x2800), Demod::Field { page: 1, addr: 0x8f, len: 2, lsb: 0, width: 16, val: 0x2800 });
        // A 22-bit field spanning three bytes (PSET_IFFREQ).
        assert_eq!(f(0x119, 21, 0, 0), Demod::Field { page: 1, addr: 0x19, len: 3, lsb: 0, width: 22, val: 0 });
    }

    #[test]
    fn init_tables_are_complete() {
        assert_eq!(demod_init().len(), 43); // SOFT_RST + 42 entries
        assert_eq!(fc0013_demod_agc().len(), 31);
    }

    #[test]
    fn set_frontend_resampler_math() {
        // Integer floor arithmetic from CLK_HZ = 28.8 MHz, pinned against the kernel formula.
        let rsamp = |bw: Bandwidth| {
            let Demod::Field { val, .. } = set_frontend(bw)[3] else { panic!() };
            val
        };
        let cfreq = |bw: Bandwidth| {
            let Demod::Field { val, .. } = set_frontend(bw)[4] else { panic!() };
            val
        };
        assert_eq!(rsamp(Bandwidth::B8), 0xC9_9999);
        assert_eq!(rsamp(Bandwidth::B7), 0xE6_6666);
        assert_eq!(rsamp(Bandwidth::B6), 0x10C_CCCC);
        assert_eq!(cfreq(Bandwidth::B8), 0xA_EBAF);
        assert_eq!(cfreq(Bandwidth::B7), 0xB_8E39);
        assert_eq!(cfreq(Bandwidth::B6), 0xC_30C4);
        // The coefficient block is 32 bytes, at 0x11c, and differs per bandwidth.
        let Demod::Bytes { page, addr, data } = &set_frontend(Bandwidth::B8)[2] else { panic!() };
        assert_eq!((*page, *addr, data.len(), data[0]), (1, 0x1c, 32, 0x09));
    }
}
