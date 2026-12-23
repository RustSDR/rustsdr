//! Airspy R2 / Mini USB protocol. Request numbers, payload layouts, the linearity and sensitivity
//! gain tables, the bias-tee GPIO and the 12-bit packing follow libairspy `airspy.c` and
//! `airspy_commands.h` (BSD-3-Clause, Copyright (c) 2013 Michael Ossmann, (c) 2012 Jared Boone,
//! (c) 2014 Youssef Touil, (c) 2014 Benjamin Vernoux).
//!
//! The radio sends real ADC samples at twice the IQ rate. [`Converter`] turns them into IQ with a
//! textbook fs/4 shift and half-band filter of our own: libairspy's `iqconverter_*.c` carries a
//! licence for the Airspy ecosystem only and was not used.

use sdr_core::Complex32;
use sdr_usb::Control;

pub type Result<T> = std::result::Result<T, String>;

const RECEIVER_MODE: u8 = 1;
const BOARD_ID_READ: u8 = 9;
const VERSION_STRING_READ: u8 = 10;
const SET_SAMPLERATE: u8 = 12;
const SET_FREQ: u8 = 13;
const SET_LNA_GAIN: u8 = 14;
const SET_MIXER_GAIN: u8 = 15;
const SET_VGA_GAIN: u8 = 16;
const SET_LNA_AGC: u8 = 17;
const SET_MIXER_AGC: u8 = 18;
const GPIO_WRITE: u8 = 21;
const GET_SAMPLERATES: u8 = 25;
const SET_PACKING: u8 = 26;

pub const MODE_OFF: u16 = 0;
pub const MODE_RX: u16 = 1;

/// Bias tee: GPIO port 1, pin 13, sent as `port << 5 | pin`.
const BIAS_TEE_PIN: u16 = (1 << 5) | 13;

/// libairspy's combined gain tables, index 0 = most gain: (VGA, mixer, LNA).
const LINEARITY: [[u8; 22]; 3] = [
    [13, 12, 11, 11, 11, 11, 11, 10, 10, 10, 10, 10, 10, 10, 10, 10, 9, 8, 7, 6, 5, 4],
    [12, 12, 11, 9, 8, 7, 6, 6, 5, 0, 0, 1, 0, 0, 2, 2, 1, 1, 1, 1, 0, 0],
    [14, 14, 14, 13, 12, 10, 9, 9, 8, 9, 8, 6, 5, 3, 1, 0, 0, 0, 0, 0, 0, 0],
];
const SENSITIVITY: [[u8; 22]; 3] = [
    [13, 12, 11, 10, 9, 8, 7, 6, 5, 5, 5, 5, 5, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [12, 12, 12, 12, 11, 10, 10, 9, 9, 8, 7, 4, 4, 4, 3, 2, 2, 1, 0, 0, 0, 0],
    [14, 14, 14, 14, 14, 14, 14, 14, 14, 13, 12, 12, 9, 9, 8, 7, 6, 5, 3, 2, 1, 0],
];

/// Gain steps of the combined tables: 0 (least) to 21 (most).
pub const GAIN_STEPS: u8 = 22;

/// (VGA, mixer, LNA) for a linearity (or sensitivity) step 0–21, as `airspy_set_linearity_gain`.
pub fn gain_stages(step: u8, sensitivity: bool) -> (u8, u8, u8) {
    let i = (GAIN_STEPS - 1 - step.min(GAIN_STEPS - 1)) as usize;
    let t = if sensitivity { &SENSITIVITY } else { &LINEARITY };
    (t[0][i], t[1][i], t[2][i])
}

/// Where the R820T tunes, Hz.
pub const RANGE: (f64, f64) = (24e6, 1.8e9);

pub fn check_frequency(hz: f64) -> Result<()> {
    if !(RANGE.0..=RANGE.1).contains(&hz) {
        return Err(format!("{:.3} MHz is outside the Airspy's 24–1800 MHz", hz / 1e6));
    }
    Ok(())
}

pub struct Airspy<U> {
    usb: U,
    pub version: String,
    /// IQ rates the firmware offers, in its order (the request takes the index).
    pub rates: Vec<f64>,
    pub rate: f64,
    pub freq: f64,
    pub packed: bool,
}

impl<U: Control> Airspy<U> {
    /// Reads the firmware's rates (10 and 2.5 MS/s if it cannot list them), packing off, receiver off.
    pub async fn open(mut usb: U) -> Result<Self> {
        usb.control_in(BOARD_ID_READ, 0, 0, 1).await?;
        let v = usb.control_in(VERSION_STRING_READ, 0, 0, 127).await?;
        let version = String::from_utf8_lossy(&v).trim_end_matches('\0').trim().to_string();
        let rates = match read_rates(&mut usb).await {
            Some(r) if !r.is_empty() => r,
            _ => vec![10e6, 2.5e6],
        };
        let mut a = Airspy { usb, version, rate: rates[0], rates, freq: 0.0, packed: false };
        a.set_mode(MODE_OFF).await?;
        a.set_packing(false).await?;
        Ok(a)
    }

    pub async fn set_mode(&mut self, mode: u16) -> Result<()> {
        self.usb.control_out(RECEIVER_MODE, mode, 0, &[]).await
    }

    /// The rate's index in the firmware's list, or why it is not offered.
    pub fn rate_index(&self, rate: f64) -> Result<u16> {
        let list = || self.rates.iter().map(|r| format!("{}", r / 1e6)).collect::<Vec<_>>().join(", ");
        self.rates.iter().position(|r| (r - rate).abs() < 1.0).map(|i| i as u16).ok_or_else(|| format!("this Airspy runs at {} MS/s", list()))
    }

    /// Call with the receiver off.
    pub async fn set_sample_rate(&mut self, rate: f64) -> Result<()> {
        let i = self.rate_index(rate)?;
        self.usb.control_in(SET_SAMPLERATE, 0, i, 1).await?;
        self.rate = self.rates[i as usize];
        Ok(())
    }

    pub async fn set_frequency(&mut self, hz: f64) -> Result<()> {
        check_frequency(hz)?;
        self.usb.control_out(SET_FREQ, 0, 0, &(hz.round() as u32).to_le_bytes()).await?;
        self.freq = hz;
        Ok(())
    }

    /// The LNA and mixer AGCs of the R820T.
    pub async fn set_agc(&mut self, on: bool) -> Result<()> {
        self.usb.control_in(SET_LNA_AGC, 0, on as u16, 1).await?;
        self.usb.control_in(SET_MIXER_AGC, 0, on as u16, 1).await?;
        Ok(())
    }

    /// One of the 22 combined steps (AGCs off), as `airspy_set_linearity_gain`.
    pub async fn set_gain_step(&mut self, step: u8, sensitivity: bool) -> Result<()> {
        let (vga, mixer, lna) = gain_stages(step, sensitivity);
        self.set_agc(false).await?;
        self.set_vga(vga).await?;
        self.usb.control_in(SET_MIXER_GAIN, 0, mixer.min(15) as u16, 1).await?;
        self.usb.control_in(SET_LNA_GAIN, 0, lna.min(14) as u16, 1).await?;
        Ok(())
    }

    /// IF gain 0–15.
    pub async fn set_vga(&mut self, v: u8) -> Result<()> {
        self.usb.control_in(SET_VGA_GAIN, 0, v.min(15) as u16, 1).await.map(drop)
    }

    /// 4.5 V on the antenna port.
    pub async fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        self.usb.control_out(GPIO_WRITE, on as u16, BIAS_TEE_PIN, &[]).await
    }

    /// 12-bit packed samples (3 bytes for 2) instead of 16-bit ones. Call with the receiver off.
    pub async fn set_packing(&mut self, on: bool) -> Result<()> {
        self.usb.control_in(SET_PACKING, 0, on as u16, 1).await?;
        self.packed = on;
        Ok(())
    }

    pub async fn close(&mut self) -> Result<()> {
        self.set_mode(MODE_OFF).await?;
        self.set_bias_tee(false).await
    }
}

/// `GET_SAMPLERATES`: first the count (index 0), then that many u32 LE rates.
async fn read_rates<U: Control>(usb: &mut U) -> Option<Vec<f64>> {
    let n = u32::from_le_bytes(usb.control_in(GET_SAMPLERATES, 0, 0, 4).await.ok()?.get(..4)?.try_into().ok()?);
    if !(1..=16).contains(&n) {
        return None;
    }
    let d = usb.control_in(GET_SAMPLERATES, 0, n as u16, n as u16 * 4).await.ok()?;
    Some(d.as_chunks::<4>().0.iter().take(n as usize).map(|b| u32::from_le_bytes(*b) as f64).collect())
}

/// 12 bytes (three u32 LE words) hold 8 samples of 12 bits, as libairspy's `unpack_samples`.
pub fn unpack12(words: &[u8; 12]) -> [u16; 8] {
    let w = |i: usize| u32::from_le_bytes(words[i * 4..i * 4 + 4].try_into().unwrap());
    let (a, b, c) = (w(0), w(1), w(2));
    [
        (a >> 20) as u16 & 0xfff,
        (a >> 8) as u16 & 0xfff,
        (((a & 0xff) << 4) | ((b >> 28) & 0xf)) as u16,
        ((b & 0xfff_0000) >> 16) as u16,
        ((b & 0xfff0) >> 4) as u16,
        (((b & 0xf) << 8) | ((c & 0xff00_0000) >> 24)) as u16,
        ((c >> 12) & 0xfff) as u16,
        (c & 0xfff) as u16,
    ]
}

/// Half-band filter: even taps of a Blackman-windowed sinc cut at a quarter of the ADC rate
/// (the odd ones are zero apart from the centre, 0.5).
const HALF: usize = 12;

/// Real ADC samples (offset 2048) to IQ at half their rate: DC removal, a shift by a quarter of the
/// rate, half-band low-pass and decimation by two. The R820T's IF is inverted, so the shift is
/// upwards: the band below fs/4 lands above 0 Hz.
pub struct Converter {
    packed: bool,
    /// Bytes of an unfinished sample group.
    rest: Vec<u8>,
    taps: [f32; 2 * HALF],
    /// Shifted even samples (real parts), oldest first.
    even: Vec<f32>,
    /// Shifted odd samples (imaginary parts).
    odd: Vec<f32>,
    /// An even sample waiting for its odd one.
    first: Option<f32>,
    flip: bool,
    dc: f32,
}

impl Converter {
    pub fn new(packed: bool) -> Self {
        let n = 4 * HALF - 1;
        let c = (n / 2) as f64;
        let mut taps = [0f32; 2 * HALF];
        for (j, t) in taps.iter_mut().enumerate() {
            let k = 2 * j;
            let x = (k as f64 - c) / 2.0;
            let sinc = (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x);
            let p = 2.0 * std::f64::consts::PI * k as f64 / (n - 1) as f64;
            *t = (sinc * (0.42 - 0.5 * p.cos() + 0.08 * (2.0 * p).cos())) as f32;
        }
        // The even taps carry half the DC gain, as the centre tap does.
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t *= 0.5 / sum);
        Self { packed, rest: Vec::new(), taps, even: vec![0.0; 2 * HALF - 1], odd: vec![0.0; HALF], first: None, flip: false, dc: 0.0 }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.packed);
    }

    /// Converts `bytes` (16-bit LE or 12-bit packed samples) and appends the IQ samples to `out`.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Complex32>) {
        let mut data = std::mem::take(&mut self.rest);
        data.extend_from_slice(bytes);
        if self.packed {
            let (groups, rest) = data.as_chunks::<12>();
            for g in groups {
                for s in unpack12(g) {
                    self.sample(s, out);
                }
            }
            self.rest = rest.to_vec();
        } else {
            let (words, rest) = data.as_chunks::<2>();
            for w in words {
                self.sample(u16::from_le_bytes(*w) & 0xfff, out);
            }
            self.rest = rest.to_vec();
        }
        // Keep only the history the filter needs.
        if self.even.len() > 8192 {
            self.even.drain(..self.even.len() - (2 * HALF - 1));
            self.odd.drain(..self.odd.len() - HALF);
        }
    }

    fn sample(&mut self, raw: u16, out: &mut Vec<Complex32>) {
        // Twice full scale so that a full-scale real tone comes out at magnitude 1.
        let x = (raw as f32 - 2048.0) / 1024.0;
        let x = x - self.dc;
        self.dc += 0.01 * x;
        let Some(e) = self.first.take() else {
            self.first = Some(x);
            return;
        };
        // e^{jπn/2}: even samples alternate +1/−1 (real), odd ones +j/−j (imaginary).
        let s = if self.flip { -1.0 } else { 1.0 };
        self.flip = !self.flip;
        self.even.push(e * s);
        self.odd.push(x * s);
        let n = self.even.len();
        let i: f32 = self.taps.iter().zip(self.even[n - 2 * HALF..].iter().rev()).map(|(h, v)| h * v).sum();
        let q = 0.5 * self.odd[self.odd.len() - 1 - HALF];
        out.push(Complex32::new(i, q));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Answers reads like an Airspy R2 and records every request.
    #[derive(Default)]
    pub struct Fake(pub Vec<(u8, u16, u16, Vec<u8>)>);

    impl Control for Fake {
        async fn control_in(&mut self, req: u8, v: u16, i: u16, len: u16) -> Result<Vec<u8>> {
            self.0.push((req, v, i, vec![]));
            Ok(match (req, i) {
                (VERSION_STRING_READ, _) => b"AirSpy NOS v1.0.0-rc10\0".to_vec(),
                (GET_SAMPLERATES, 0) => 2u32.to_le_bytes().to_vec(),
                (GET_SAMPLERATES, _) => [10_000_000u32.to_le_bytes(), 2_500_000u32.to_le_bytes()].concat(),
                _ => vec![1; len as usize],
            })
        }
        async fn control_out(&mut self, req: u8, v: u16, i: u16, data: &[u8]) -> Result<()> {
            self.0.push((req, v, i, data.to_vec()));
            Ok(())
        }
    }

    impl<U> Airspy<U> {
        pub fn usb_mut(&mut self) -> &mut U {
            &mut self.usb
        }
    }

    /// Requests as libairspy sends them: rate by index, frequency as u32 LE, bias tee on GPIO 1/13,
    /// gains as index, packing as index.
    #[test]
    fn requests_match_libairspy() {
        let mut a = pollster::block_on(Airspy::open(Fake::default())).unwrap();
        assert_eq!(a.rates, [10e6, 2.5e6]);
        assert!(a.usb.0.contains(&(GET_SAMPLERATES, 0, 2, vec![])));
        assert!(a.usb.0.contains(&(SET_PACKING, 0, 0, vec![])));
        a.usb.0.clear();
        pollster::block_on(a.set_sample_rate(2.5e6)).unwrap();
        pollster::block_on(a.set_frequency(433_920_000.0)).unwrap();
        pollster::block_on(a.set_bias_tee(true)).unwrap();
        pollster::block_on(a.set_packing(true)).unwrap();
        assert_eq!(
            a.usb.0,
            [
                (SET_SAMPLERATE, 0, 1, vec![]),
                (SET_FREQ, 0, 0, vec![0x00, 0x18, 0xDD, 0x19]), // 433 920 000 = 0x19DD1800
                (GPIO_WRITE, 1, 0x2D, vec![]),
                (SET_PACKING, 0, 1, vec![]),
            ]
        );
        assert!(pollster::block_on(a.set_sample_rate(6e6)).unwrap_err().contains("10, 2.5"));
        assert!(pollster::block_on(a.set_frequency(10e6)).is_err());
    }

    /// The ends of libairspy's tables: step 21 is index 0, step 0 index 21.
    #[test]
    fn gain_tables() {
        assert_eq!(gain_stages(21, false), (13, 12, 14));
        assert_eq!(gain_stages(0, false), (4, 0, 0));
        assert_eq!(gain_stages(12, false), (10, 0, 9)); // index 9
        assert_eq!(gain_stages(0, true), (4, 0, 0));
        assert_eq!(gain_stages(11, true), (5, 7, 12)); // index 10
        assert_eq!(gain_stages(99, true), (13, 12, 14));
        let mut a = pollster::block_on(Airspy::open(Fake::default())).unwrap();
        a.usb.0.clear();
        pollster::block_on(a.set_gain_step(21, false)).unwrap();
        let sent: Vec<(u8, u16)> = a.usb.0.iter().map(|r| (r.0, r.2)).collect();
        assert_eq!(sent, [(SET_LNA_AGC, 0), (SET_MIXER_AGC, 0), (SET_VGA_GAIN, 13), (SET_MIXER_GAIN, 12), (SET_LNA_GAIN, 14)]);
    }

    /// Three words of the packed stream, worked by hand through libairspy's shifts and masks.
    #[test]
    fn twelve_bit_unpacking() {
        let mut b = [0u8; 12];
        b[..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        b[4..8].copy_from_slice(&0x9ABC_DEF0u32.to_le_bytes());
        b[8..].copy_from_slice(&0x0FED_CBA9u32.to_le_bytes());
        assert_eq!(unpack12(&b), [0x123, 0x456, 0x789, 0xABC, 0xDEF, 0x00F, 0xEDC, 0xBA9]);
        // Packed and 16-bit input give the same IQ, also when split mid-group.
        let samples: Vec<u16> = (0..96).map(|i| ((i * 37 + 1000) % 4096) as u16).collect();
        let mut packed = Vec::new();
        for g in samples.as_chunks::<8>().0 {
            let s = |i: usize| g[i] as u32;
            let (a, b, c) = (s(0) << 20 | s(1) << 8 | s(2) >> 4, (s(2) & 0xf) << 28 | s(3) << 16 | s(4) << 4 | s(5) >> 8, (s(5) & 0xff) << 24 | s(6) << 12 | s(7));
            for w in [a, b, c] {
                packed.extend_from_slice(&w.to_le_bytes());
            }
        }
        let plain: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let (mut p, mut u) = (Vec::new(), Vec::new());
        let mut cp = Converter::new(true);
        cp.push(&packed[..17], &mut p);
        cp.push(&packed[17..], &mut p);
        Converter::new(false).push(&plain, &mut u);
        assert_eq!((p.len(), p), (48, u));
    }

    /// A real tone just below a quarter of the ADC rate comes out just above 0 Hz at the level a
    /// full-scale tone would have at 1.0, its mirror image more than 50 dB down.
    #[test]
    fn real_to_iq_shift_and_image() {
        let fs = 20e6;
        let f = fs / 4.0 - 1e6;
        let raw: Vec<u8> = (0..40_000).flat_map(|n| ((2048.0 + 1000.0 * (2.0 * std::f64::consts::PI * f * n as f64 / fs).cos()).round() as u16).to_le_bytes()).collect();
        let mut iq = Vec::new();
        Converter::new(false).push(&raw, &mut iq);
        assert_eq!(iq.len(), 20_000);
        let tone = |hz: f64| {
            let s: Complex32 = iq[1000..].iter().enumerate().map(|(n, x)| x * Complex32::from_polar(1.0, (-2.0 * std::f64::consts::PI * hz * n as f64 / (fs / 2.0)) as f32)).sum();
            s.norm() / (iq.len() - 1000) as f32
        };
        let (want, image) = (tone(1e6), tone(-1e6));
        assert!((want - 1000.0 / 2048.0).abs() < 0.01, "{want}");
        assert!(20.0 * (image / want).log10() < -50.0, "{want} {image}");
    }
}
