//! MSi2500 bridge + MSi001 tuner: register math, protocol and sample decoding.
//! Implemented from docs/specs/msi2500.md; section numbers refer to that spec.

use sdr_core::Complex32;
use sdr_usb::Control;

pub type Result<T> = std::result::Result<T, String>;

const WREG: u8 = 0x41;
const START: u8 = 0x43;
const STOP: u8 = 0x45;
pub const BLOCK: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    S14 = 252,
    S12 = 336,
    S10 = 384,
    S8 = 504,
}

impl Format {
    /// §3.4.
    pub fn for_rate(r: f64) -> Self {
        match r {
            r if r <= 6_048_000.0 => Format::S14,
            r if r <= 8_064_000.0 => Format::S12,
            r if r <= 9_216_000.0 => Format::S10,
            _ => Format::S8,
        }
    }

    pub fn pairs(self) -> u32 {
        self as u32
    }

    /// §3.2 register 7 word.
    fn reg7(self) -> u32 {
        match self {
            Format::S8 => 0x000c_9407,
            Format::S10 => 0x0000_a507,
            Format::S12 => 0x0000_8507,
            Format::S14 => 0x0000_9407,
        }
    }

    /// §4.3 nibble F.
    fn f_nibble(self) -> u32 {
        match self {
            Format::S14 => 0x1,
            Format::S12 => 0x5,
            Format::S10 => 0x9,
            Format::S8 => 0xd,
        }
    }
}

/// §4.3: (reg4 word, reg3 word, actual rate).
pub fn rate_regs(r: f64, fmt: Format) -> (u32, u32, f64) {
    let r = r.round() as u64;
    let div_out = [4u64, 6, 8, 10, 12, 14].into_iter().find(|d| r * d * 12 >= 202_000_000).unwrap_or(14);
    let f_vco = r * div_out * 12;
    let (n, rem) = (f_vco / 48_000_000, f_vco % 48_000_000);
    let frac = rem * (1 << 21) / 48_000_000;
    let reg3 = 0x0100_0303 | fmt.f_nibble() << 20 | (n as u32) << 16 | ((div_out / 2 - 1) as u32) << 10 | (((frac >> 20) & 1) as u32) << 15;
    let reg4 = 0x0000_0004 | ((frac as u32) & 0xF_FFFF) << 8;
    let actual = (n as f64 + frac as f64 / (1u64 << 21) as f64) * 48e6 / (div_out * 12) as f64;
    (reg4, reg3, actual)
}

/// §5.2 band row: (mode bits, AM, lo_div, f_if1, GPIO word).
fn band(f: u64) -> (u32, bool, u64, u64, u32) {
    const ROWS: [(u64, u32, bool, u64, u64, u32); 9] = [
        (0, 0x01, true, 16, 120_000_000, 0xf780),
        (12_000_000, 0x01, true, 16, 120_000_000, 0xff80),
        (30_000_000, 0x01, true, 16, 120_000_000, 0xf280),
        (50_000_000, 0x02, false, 32, 0, 0xf380),
        (108_000_000, 0x04, false, 16, 0, 0xfa80),
        (250_000_000, 0x04, false, 16, 0, 0xf680),
        (259_000_000, 0x06, false, 8, 0, 0xf680),
        (330_000_000, 0x08, false, 4, 0, 0xf380),
        (960_000_000, 0x10, false, 2, 0, 0xfa80),
    ];
    let r = ROWS.iter().rev().find(|r| r.0 <= f).expect("row 0");
    (r.1, r.2, r.3, r.4, r.5)
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// §5.4 IF bandwidth code for a sample rate.
pub fn bw_code(rate: f64) -> u32 {
    const BW: [f64; 8] = [200e3, 300e3, 600e3, 1.536e6, 5e6, 6e6, 7e6, 8e6];
    let want = rate.clamp(200e3, 8e6);
    BW.iter().position(|b| *b >= want).unwrap_or(7) as u32
}

/// Tuner words for a frequency (§5.2, §5.3, §5.4): (GPIO word, reg0, reg3, reg5, reg2, is AM).
/// Where the tuner tunes, Hz (the low end as `tune_words` accepts it).
pub const RANGE: (f64, f64) = (0.0, 2.4e9);

pub fn tune_words(f_rf: f64, bw: u32) -> Result<(u32, u32, u32, u32, u32, bool)> {
    if !(RANGE.0..=RANGE.1).contains(&f_rf) {
        return Err(format!("{:.3} MHz is outside the tuner's range (up to 2.4 GHz)", f_rf / 1e6));
    }
    let f = f_rf.round() as u64;
    let (mode, am, lo_div, f_if1, gpio) = band(f);
    let f_vco = (f + f_if1) * lo_div;
    let n = f_vco / 96_000_000;
    let mut thresh = 96_000_000 / lo_div;
    let mut frac = (f_vco % 96_000_000) / lo_div;
    let g = gcd(thresh, frac);
    thresh /= g;
    frac /= g;
    let a = thresh.div_ceil(4095);
    thresh = (thresh + a / 2) / a;
    frac = (frac + a / 2) / a;
    let got = |frac: u64| 96_000_000 * (n * thresh * 4096 + frac * 4096) / (thresh * 4096 * lo_div);
    let mut f_got = got(frac);
    if f + f_if1 < f_got && frac > 0 {
        frac -= 1;
        f_got = got(frac);
    }
    let afc = ((f + f_if1).saturating_sub(f_got) * thresh * 4096 * lo_div / 96_000_000) & 0xfff;
    let reg0 = mode << 4 | (am as u32) << 9 | 1 << 10 | (am as u32) << 11 | 3 << 12 | bw << 14 | 2 << 17;
    let reg3 = 0x3 | (afc as u32) << 4;
    let reg5 = 0x5 | ((thresh as u32) & 0xfff) << 4 | 0x28 << 16;
    let reg2 = 0x2 | ((frac as u32) & 0xfff) << 4 | ((n as u32) & 0x3f) << 16;
    Ok((gpio, reg0, reg3, reg5, reg2, am))
}

/// §5.5: reg1 for gain G (dB, 0..102).
pub fn gain_word(g: u32, am: bool) -> u32 {
    let g = g.min(102);
    let (lna, mixbuf, mixer, bb) = match g {
        43.. => (0, 0, 0, 102 - g),
        19..=42 => (1, 3, 0, 78 - g),
        _ => (1, 3, 1, 59 - g),
    };
    let (lna, mixbuf) = if am { (0, mixbuf) } else { (lna, 0) };
    0x1 | bb << 4 | mixbuf << 10 | mixer << 12 | lna << 13 | 2 << 14
}

/// §3.3: decode one 1024-byte block into `out`. Returns the block's sample counter.
pub fn decode_block(fmt: Format, b: &[u8], out: &mut Vec<Complex32>) -> u32 {
    let counter = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let p = &b[16..];
    match fmt {
        Format::S8 => out.extend(p[..1008].as_chunks::<2>().0.iter().map(|iq| Complex32::new(iq[0] as i8 as f32 / 128.0, iq[1] as i8 as f32 / 128.0))),
        Format::S12 => out.extend(p[..1008].as_chunks::<3>().0.iter().map(|g| {
            let w = g[0] as i32 | (g[1] as i32) << 8 | (g[2] as i32) << 16;
            let s = |v: i32| ((v << 20) >> 20) as f32 / 2048.0;
            Complex32::new(s(w & 0xfff), s((w >> 12) & 0xfff))
        })),
        Format::S14 => out.extend(p[..1008].as_chunks::<4>().0.iter().map(|w| {
            let s = |lo: u8, hi: u8| (((u16::from_le_bytes([lo, hi]) << 2) as i16) >> 2) as f32 / 8192.0;
            Complex32::new(s(w[0], w[1]), s(w[2], w[3]))
        })),
        Format::S10 => {
            for sub in p[..6 * 164].as_chunks::<164>().0 {
                let e = u32::from_le_bytes([sub[160], sub[161], sub[162], sub[163]]);
                for (j, g) in sub[..160].as_chunks::<10>().0.iter().enumerate() {
                    let scale = match (e >> (2 * j)) & 3 {
                        0 => 16.0,
                        1 => 32.0,
                        _ => 64.0,
                    } / 32768.0;
                    let mut bits = 0u128;
                    for (k, byte) in g.iter().enumerate() {
                        bits |= (*byte as u128) << (8 * k);
                    }
                    let v = |k: usize| ((((bits >> (10 * k)) & 0x3ff) as i32) << 22 >> 22) as f32 * scale;
                    out.extend((0..4).map(|k| Complex32::new(v(2 * k), v(2 * k + 1))));
                }
            }
        }
    }
    counter
}

pub struct Msi<U> {
    usb: U,
    pub rate: f64,
    pub freq: f64,
    pub format: Format,
    /// Always 8-bit samples (half the USB data at 2 MS/s), for a link that cannot carry 14-bit ones.
    pub eight_bit: bool,
    pub gain: u32,
    pub bias_tee: bool,
    am: bool,
}

impl<U: Control> Msi<U> {
    async fn wreg(&mut self, w: u32) -> Result<()> {
        self.usb.control_out(WREG, (w & 0xffff) as u16, (w >> 16) as u16, &[]).await
    }

    async fn spi(&mut self, s: u32) -> Result<()> {
        self.wreg(s << 8 | 0x09).await
    }

    pub fn usb(&self) -> &U {
        &self.usb
    }

    /// §6 steps 3, 5, 6 (reset, claim and alt setting are the caller's job).
    pub async fn open(usb: U) -> Result<Self> {
        let mut m = Msi { usb, rate: 0.0, freq: 0.0, format: Format::S14, eight_bit: false, gain: 43, bias_tee: false, am: false };
        let _ = m.usb.control_out(STOP, 0, 0, &[]).await;
        let _ = m.wreg(0x0100_0003).await;
        // 2 MS/s, not 2.048: a whole multiple of 48 MHz, so no fractional-synthesiser spurs.
        m.set_sample_rate(2_000_000.0).await?;
        m.set_frequency(100e6).await?;
        Ok(m)
    }

    /// §4.1–4.3. Caller must stop streaming first (§4.4).
    pub async fn set_sample_rate(&mut self, r: f64) -> Result<()> {
        if !(1.3e6..=10e6).contains(&r) {
            return Err(format!("{:.3} MS/s is outside 1.3–10 MS/s", r / 1e6));
        }
        let fmt = if self.eight_bit { Format::S8 } else { Format::for_rate(r) };
        for w in [0x0060_8008, 0x0000_0c05, 0x0002_0000, 0x0048_0102, 0x00f3_8008, fmt.reg7()] {
            self.wreg(w).await?;
        }
        let (reg4, reg3, actual) = rate_regs(r, fmt);
        self.wreg(reg4).await?;
        self.wreg(reg3).await?;
        self.format = fmt;
        self.rate = actual;
        if self.freq > 0.0 {
            // The IF filter follows the rate.
            self.set_frequency(self.freq).await?;
        }
        Ok(())
    }

    /// §5.7.
    pub async fn set_frequency(&mut self, f: f64) -> Result<()> {
        let (gpio, reg0, reg3, reg5, reg2, am) = tune_words(f, bw_code(self.rate))?;
        let gpio = if self.bias_tee { gpio | 0x0800 } else { gpio };
        self.wreg(gpio << 8 | 0x08).await?;
        for s in [0x00000e, reg3, reg0, reg5, reg2] {
            self.spi(s).await?;
        }
        self.am = am;
        self.freq = f;
        self.set_gain(self.gain).await
    }

    /// §5.5.
    pub async fn set_gain(&mut self, g: u32) -> Result<()> {
        self.gain = g.min(102);
        self.spi(gain_word(self.gain, self.am)).await?;
        self.spi(0x2001f6).await
    }

    pub async fn start(&mut self) -> Result<()> {
        self.usb.control_out(START, 0, 0, &[]).await
    }

    /// §4.4 after transfers are cancelled.
    pub async fn stop(&mut self) -> Result<()> {
        self.usb.control_out(STOP, 0, 0, &[]).await?;
        self.wreg(0x0100_0003).await
    }

    /// §5.8.
    pub async fn close(&mut self) -> Result<()> {
        self.spi(0).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every offered rate's sample clock is a whole or half multiple of the 48 MHz reference: no
    /// finer fraction, which leaves spurs (recorded: none at 2, 3, 4, 6 and 8 MS/s, a pair at 2.048).
    #[test]
    fn offered_rates_have_no_fine_fraction() {
        // The 21-bit fraction: bits 19:0 in reg4 8:27, bit 20 in reg3 bit 15.
        let frac = |r: f64| {
            let (reg4, reg3, _) = rate_regs(r, Format::for_rate(r));
            (reg3 >> 15 & 1) << 20 | reg4 >> 8
        };
        for r in crate::SAMPLE_RATES {
            assert_eq!(frac(r) % (1 << 20), 0, "{r}: fractional clock");
            assert_eq!(rate_regs(r, Format::for_rate(r)).2, r);
        }
        assert_ne!(frac(2.048e6) % (1 << 20), 0, "2.048 MS/s is fractional");
    }

    #[test]
    fn rates_match_tv2() {
        for (r, reg4, reg3) in [
            (1_300_000.0, 0x0199_9904, 0x0114_9b03),
            (2_000_000.0, 0x0000_0004, 0x0115_1303),
            (2_048_000.0, 0x03d7_0a04, 0x0115_1303),
            (6_000_000.0, 0x0000_0004, 0x0116_0703),
            (8_000_000.0, 0x0000_0004, 0x0158_0703),
            (10_000_000.0, 0x0000_0004, 0x01da_0703),
        ] {
            let (a, b, actual) = rate_regs(r, Format::for_rate(r));
            assert_eq!((a, b), (reg4, reg3), "{r}");
            assert!((actual - r).abs() < 0.1, "{r}: {actual}");
        }
        assert_eq!(Format::for_rate(8e6).reg7(), 0x8507);
    }

    #[test]
    fn tuning_matches_tv3() {
        for (f, gpio, reg0, reg5, reg2) in [
            (7_100_000.0, 0xf780, 0x05fe10, 0x2803c5, 0x1500b2),
            (100e6, 0xf380, 0x05f420, 0x280035, 0x210012),
            (256e6, 0xf680, 0x05f440, 0x280035, 0x2a0022),
            (300e6, 0xf680, 0x05f460, 0x280015, 0x190002),
            (433_920_000.0, 0xf380, 0x05f480, 0x280195, 0x120022),
            (1_090e6, 0xfa80, 0x05f500, 0x280185, 0x160112),
        ] {
            let w = tune_words(f, 7).unwrap();
            assert_eq!((w.0, w.1, w.2, w.3, w.4), (gpio, reg0, 0x000003, reg5, reg2), "{f}");
        }
        assert_eq!(tune_words(100e6, bw_code(2.048e6)).unwrap().1, 0x053420);
    }

    #[test]
    fn gain_matches_tv4() {
        for (g, am, w) in [(0, false, 0x00b3b1), (10, false, 0x00b311), (30, false, 0x00a301), (43, false, 0x0083b1), (60, false, 0x0082a1), (102, false, 0x008001), (43, true, 0x0083b1), (30, true, 0x008f01)] {
            assert_eq!(gain_word(g, am), w, "{g} {am}");
        }
    }

    fn block(payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; BLOCK];
        b[..4].copy_from_slice(&504u32.to_le_bytes());
        b[16..16 + payload.len()].copy_from_slice(payload);
        b
    }

    #[test]
    fn decoding_matches_tv5() {
        let first = |fmt, p: &[u8]| {
            let mut out = Vec::new();
            assert_eq!(decode_block(fmt, &block(p), &mut out), 504);
            assert_eq!(out.len(), fmt as usize);
            out[0]
        };
        assert_eq!(first(Format::S8, &[0x7f, 0x80]), Complex32::new(0.9921875, -1.0));
        assert_eq!(first(Format::S12, &[0xff, 0x07, 0x80]), Complex32::new(2047.0 / 2048.0, -1.0));
        assert_eq!(first(Format::S12, &[0x01, 0xf0, 0xff]), Complex32::new(1.0 / 2048.0, -1.0 / 2048.0));
        assert_eq!(first(Format::S14, &[0xff, 0x1f, 0x00, 0xe0]), Complex32::new(8191.0 / 8192.0, -1.0));
        assert_eq!(first(Format::S14, &[0xff, 0xff, 0x01, 0xc0]), Complex32::new(-1.0 / 8192.0, 1.0 / 8192.0));
        // Format 384: exponent word after 160 bytes; code 3 → ×64, code 0 → ×16.
        let mut p = vec![0u8; 164];
        p[1] = 0x02;
        p[160] = 3;
        assert_eq!(first(Format::S10, &p).re, -1.0);
        p[160] = 0;
        assert_eq!(first(Format::S10, &p).re, -0.25);
    }
}
